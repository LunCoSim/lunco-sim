//! Routing of commands between the simulation World and the window World.
//!
//! A host that runs one World executes every command there. A host that runs
//! two installs one [`CommandRoute`] end in each ([`command_route`]). The
//! window World runs the window-owned commands the host lists for it; the
//! simulation end routes exactly those, and the window end routes every
//! simulation-owned command. Every other command runs in the World that
//! receives it, so a host whose window World serves only part of the window
//! surface keeps the rest where its handlers are installed. A routed command
//! crosses with its typed params and origin and is validated and executed by
//! the owner; its outcome crosses back under the caller's command id, so
//! `cmd()` callers and transports read it from their own `CommandResults` as
//! they do for a local command.
//!
//! Both directions are unbounded `crossbeam_channel`s drained with
//! `try_recv`: neither World waits for the other. Each World admits routed
//! messages in `First`; in the simulation World that is before its fixed
//! steps, so a routed command lands on a tick boundary.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use lunco_api_core::ApiValue;
use lunco_core::{CommandOrigin, CommandOutcome, CommandResults, WorldOwner};

use crate::discovery::find_api_command;
use crate::executor::{ApiCommandEvent, ApiIdCounter, DeferredCommands, emit_command_response};

enum RouteMessage {
    /// A command the sending World does not own.
    Command {
        command: String,
        params: ApiValue,
        /// The caller's command id in the sending World.
        id: u64,
        origin: Option<CommandOrigin>,
    },
    /// The outcome of a routed command, under the caller's id. `None` means
    /// the command ran and recorded no outcome; the caller keeps it pending,
    /// as a local dispatch would.
    Outcome {
        id: u64,
        outcome: Option<CommandOutcome>,
    },
}

/// One World's end of a command route.
#[derive(Resource)]
pub struct CommandRoute {
    owner: WorldOwner,
    /// Window-owned commands the window World serves. The simulation end
    /// routes these; the window end runs them.
    window_commands: HashSet<String>,
    sender: Sender<RouteMessage>,
    receiver: Receiver<RouteMessage>,
    /// Commands this World routed, by caller id, with the transport request
    /// waiting for each.
    sent: HashMap<u64, Option<u64>>,
    /// Commands this World runs for the other World: local id to caller id.
    running: HashMap<u64, u64>,
    closed: bool,
}

/// Create the simulation end and the window end of one command route.
/// `window_commands` names the window-owned commands the window World serves.
pub fn command_route<'a>(
    window_commands: impl IntoIterator<Item = &'a str>,
) -> (CommandRoute, CommandRoute) {
    let window_commands: HashSet<String> = window_commands.into_iter().map(str::to_owned).collect();
    let (to_window, from_simulation) = crossbeam_channel::unbounded();
    let (to_simulation, from_window) = crossbeam_channel::unbounded();
    let end = |owner, sender, receiver| CommandRoute {
        owner,
        window_commands: window_commands.clone(),
        sender,
        receiver,
        sent: HashMap::new(),
        running: HashMap::new(),
        closed: false,
    };
    (
        end(WorldOwner::Simulation, to_window, from_window),
        end(WorldOwner::Window, to_simulation, from_simulation),
    )
}

impl CommandRoute {
    /// The owner whose commands this World executes.
    pub fn owner(&self) -> WorldOwner {
        self.owner
    }

    /// Whether this World sends `command`, owned by `owner`, to the other
    /// World. A listed window command that is not window-owned is a host
    /// composition error, reported by the dispatcher.
    pub fn routes(&self, command: &str, owner: Option<WorldOwner>) -> Result<bool, String> {
        let listed = self.window_commands.contains(command);
        if listed && owner != Some(WorldOwner::Window) {
            return Err(format!(
                "Command '{command}' is listed for the window World but is owned by {owner:?}"
            ));
        }
        Ok(match self.owner {
            WorldOwner::Simulation => listed,
            WorldOwner::Window => owner == Some(WorldOwner::Simulation),
        })
    }
}

/// Install one end of a command route. The dispatcher of this App then sends
/// the commands [`CommandRoute::routes`] selects to the other World.
pub fn install_command_route(app: &mut App, route: CommandRoute) {
    app.insert_resource(route)
        .add_systems(First, admit_routed_messages)
        .add_systems(Last, return_routed_outcomes);
}

/// The World that owns a registered command.
pub fn command_owner(registration: &bevy::reflect::TypeRegistration) -> Option<WorldOwner> {
    match registration.type_info() {
        bevy::reflect::TypeInfo::Struct(info) => info
            .get_attribute::<lunco_core::ApiCommandMarker>()
            .map(|marker| marker.owner),
        _ => None,
    }
}

/// Send a command this World does not own to the World that does. Its
/// outcome is pending until the other World reports it.
pub(crate) fn route_command(world: &mut World, event: ApiCommandEvent) {
    let id = event.id;
    let correlation_id = event.correlation_id;
    let mut route = world.resource_mut::<CommandRoute>();
    let sent = !route.closed
        && route
            .sender
            .send(RouteMessage::Command {
                command: event.command.clone(),
                params: event.params,
                id,
                origin: event.origin,
            })
            .is_ok();
    if sent {
        route.sent.insert(id, correlation_id);
        world
            .resource_mut::<CommandResults>()
            .insert(id, CommandOutcome::Pending);
        return;
    }
    route.closed = true;
    let message = format!(
        "Command '{}' is owned by the other World, which has closed its command route",
        event.command
    );
    warn!("[lunco-api] {message}");
    world.resource_mut::<CommandResults>().insert(
        id,
        CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(message)),
    );
    emit_command_response(world, correlation_id, id);
}

fn admit_routed_messages(world: &mut World) {
    loop {
        let message = match world.resource::<CommandRoute>().receiver.try_recv() {
            Ok(message) => message,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                close_route(world);
                return;
            }
        };
        match message {
            RouteMessage::Command {
                command,
                params,
                id,
                origin,
            } => run_routed_command(world, command, params, id, origin),
            RouteMessage::Outcome { id, outcome } => {
                let Some(correlation_id) = world.resource_mut::<CommandRoute>().sent.remove(&id)
                else {
                    continue;
                };
                if let Some(outcome) = outcome {
                    world.resource_mut::<CommandResults>().insert(id, outcome);
                }
                emit_command_response(world, correlation_id, id);
            }
        }
    }
}

fn run_routed_command(
    world: &mut World,
    command: String,
    params: ApiValue,
    caller: u64,
    origin: Option<CommandOrigin>,
) {
    let local = world.resource_mut::<ApiIdCounter>().next_id();
    let deferred = {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        find_api_command(&registry, &command, None).is_ok_and(|registration| {
            world
                .get_resource::<DeferredCommands>()
                .is_some_and(|commands| commands.contains(registration.type_id()))
        })
    };
    world.trigger(ApiCommandEvent {
        command,
        params,
        id: local,
        correlation_id: None,
        origin,
    });
    world.flush();
    let outcome = world.resource::<CommandResults>().get(local).cloned();
    let finished = match &outcome {
        Some(CommandOutcome::Pending) => false,
        Some(_) => true,
        None => !deferred,
    };
    if finished {
        send_outcome(world, caller, outcome);
    } else {
        world
            .resource_mut::<CommandRoute>()
            .running
            .insert(local, caller);
    }
}

/// Report routed commands that finished after their admission.
fn return_routed_outcomes(world: &mut World) {
    if world.resource::<CommandRoute>().running.is_empty() {
        return;
    }
    let finished: Vec<(u64, u64, CommandOutcome)> = {
        let route = world.resource::<CommandRoute>();
        let results = world.resource::<CommandResults>();
        route
            .running
            .iter()
            .filter_map(|(&local, &caller)| match results.get(local) {
                Some(CommandOutcome::Pending) | None => None,
                Some(outcome) => Some((local, caller, outcome.clone())),
            })
            .collect()
    };
    for (local, caller, outcome) in finished {
        world.resource_mut::<CommandRoute>().running.remove(&local);
        send_outcome(world, caller, Some(outcome));
    }
}

fn send_outcome(world: &mut World, caller: u64, outcome: Option<CommandOutcome>) {
    let route = world.resource::<CommandRoute>();
    if route.closed {
        return;
    }
    if route
        .sender
        .send(RouteMessage::Outcome {
            id: caller,
            outcome,
        })
        .is_err()
    {
        close_route(world);
    }
}

/// The other World dropped its end: fail every command still waiting on it.
fn close_route(world: &mut World) {
    let mut route = world.resource_mut::<CommandRoute>();
    if route.closed && route.sent.is_empty() {
        return;
    }
    route.closed = true;
    route.running.clear();
    let waiting: Vec<(u64, Option<u64>)> = route.sent.drain().collect();
    warn!("[lunco-api] the other World closed its command route");
    for (id, correlation_id) in waiting {
        world.resource_mut::<CommandResults>().insert(
            id,
            CommandOutcome::Failed("the World that owns this command closed its route".into()),
        );
        emit_command_response(world, correlation_id, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApiEntityRegistry, ApiExecutorPlugin};
    use lunco_api_core::api_value;
    use lunco_command_contracts::{Ack, Reject};
    use lunco_core::{Command, on_command};

    /// Window-owned, served by the window World.
    #[Command(default, window)]
    struct RoutedProbe {
        pub reject: bool,
    }

    /// Window-owned, but its handler is installed in the simulation App.
    #[Command(default, window)]
    struct LocalProbe {}

    /// Simulation-owned.
    #[Command(default, simulation)]
    struct TickProbe {}

    #[on_command(RoutedProbe)]
    fn on_routed_probe(trigger: On<RoutedProbe>) -> Result<CommandOutcome, String> {
        Ok(if cmd.reject {
            CommandOutcome::Rejected(Reject::InvalidOp("probe rejected".into()))
        } else {
            CommandOutcome::Succeeded(Ack::default())
        })
    }

    #[on_command(LocalProbe)]
    fn on_local_probe(trigger: On<LocalProbe>) -> Result<Ack, String> {
        let _ = cmd;
        Ok(Ack::default())
    }

    #[on_command(TickProbe)]
    fn on_tick_probe(trigger: On<TickProbe>) -> Result<Ack, String> {
        let _ = cmd;
        Ok(Ack::default())
    }

    /// An App holding one route end. Each App knows every probe type, as a
    /// host's shared command crates register them, and handles the ones its
    /// World runs.
    fn host(route: CommandRoute) -> App {
        let mut app = App::new();
        app.add_plugins(ApiExecutorPlugin)
            .init_resource::<ApiEntityRegistry>()
            .register_type::<RoutedProbe>()
            .register_type::<LocalProbe>()
            .register_type::<TickProbe>();
        match route.owner() {
            WorldOwner::Simulation => {
                __register_on_local_probe(&mut app);
                __register_on_tick_probe(&mut app);
            }
            WorldOwner::Window => __register_on_routed_probe(&mut app),
        }
        install_command_route(&mut app, route);
        app
    }

    fn send(app: &mut App, command: &str, params: ApiValue, id: u64) {
        app.world_mut().trigger(ApiCommandEvent {
            command: command.into(),
            params,
            id,
            correlation_id: None,
            origin: None,
        });
        app.world_mut().flush();
    }

    fn outcome(app: &App, id: u64) -> Option<CommandOutcome> {
        app.world().resource::<CommandResults>().get(id).cloned()
    }

    #[test]
    fn commands_run_in_their_owner_world_and_answer_the_caller() {
        let (simulation, window) = command_route(["RoutedProbe"]);
        let mut simulation = host(simulation);
        let mut window = host(window);

        send(
            &mut simulation,
            "RoutedProbe",
            api_value!({ "reject": false }),
            7,
        );
        send(
            &mut simulation,
            "RoutedProbe",
            api_value!({ "reject": true }),
            8,
        );
        assert!(matches!(
            outcome(&simulation, 7),
            Some(CommandOutcome::Pending)
        ));
        assert!(matches!(
            outcome(&simulation, 8),
            Some(CommandOutcome::Pending)
        ));
        send(&mut window, "TickProbe", api_value!({}), 20);
        assert!(matches!(
            outcome(&window, 20),
            Some(CommandOutcome::Pending)
        ));

        window.update();
        simulation.update();
        window.update();
        assert!(matches!(
            outcome(&simulation, 7),
            Some(CommandOutcome::Succeeded(_))
        ));
        assert!(matches!(
            outcome(&simulation, 8),
            Some(CommandOutcome::Rejected(_))
        ));
        assert!(matches!(
            outcome(&window, 20),
            Some(CommandOutcome::Succeeded(_))
        ));

        // An unlisted window command stays with the handler the host
        // installed in the simulation App.
        send(&mut simulation, "LocalProbe", api_value!({}), 9);
        assert!(matches!(
            outcome(&simulation, 9),
            Some(CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn listing_a_simulation_command_for_the_window_is_rejected() {
        let (simulation, _window) = command_route(["TickProbe"]);
        let mut simulation = host(simulation);
        send(&mut simulation, "TickProbe", api_value!({}), 3);
        assert!(matches!(
            outcome(&simulation, 3),
            Some(CommandOutcome::Rejected(_))
        ));
    }

    #[test]
    fn a_closed_route_fails_waiting_commands_and_rejects_new_ones() {
        let (simulation, window) = command_route(["RoutedProbe"]);
        let mut simulation = host(simulation);
        let window = host(window);

        send(
            &mut simulation,
            "RoutedProbe",
            api_value!({ "reject": false }),
            1,
        );
        drop(window);
        simulation.update();
        assert!(matches!(
            outcome(&simulation, 1),
            Some(CommandOutcome::Failed(_))
        ));

        send(
            &mut simulation,
            "RoutedProbe",
            api_value!({ "reject": false }),
            2,
        );
        assert!(matches!(
            outcome(&simulation, 2),
            Some(CommandOutcome::Rejected(_))
        ));
    }
}
