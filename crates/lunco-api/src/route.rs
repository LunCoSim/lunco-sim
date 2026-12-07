//! Routing of commands and queries between the simulation World and the
//! window World.
//!
//! A host that runs one World executes every command and query there. A host
//! that runs two installs one [`CommandRoute`] end in each ([`command_route`]).
//! The window World serves the window-owned commands it handles and the
//! window-owned queries it provides, published with [`publish_window_served`];
//! the simulation end routes exactly those. The window end
//! routes every simulation-owned command, and every query it does not serve
//! itself. It installs no handler for a simulation-owned command; a window
//! system that triggers one sends it through the dispatcher
//! ([`lunco_core::LocalCommandRoute`]), so it crosses like an API call. Every
//! other command runs in the World that receives it, so a host
//! whose window World serves only part of the window surface keeps the rest
//! where its handlers are installed.
//!
//! A routed command crosses with its typed params and origin and is validated
//! and executed by the owner; its outcome crosses back under the caller's
//! command id, so `cmd()` callers and transports read it from their own
//! `CommandResults` as they do for a local command. A routed query crosses with
//! its typed params; the owner runs its provider at admission and the
//! provider's result crosses back. A transport caller receives it on its
//! request correlation; an in-process caller reads it from [`QueryAnswers`]
//! under the id it requested with ([`request_query`]).
//!
//! Both directions are unbounded `crossbeam_channel`s drained with
//! `try_recv`: neither World waits for the other. Each World admits routed
//! messages in `First`; in the simulation World that is before its fixed
//! steps, so a routed command or query lands on a tick boundary.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use lunco_api_core::{ApiErrorCode, ApiValue};
use lunco_core::{CommandOrigin, CommandOutcome, CommandResults, WorldOwner};

use crate::discovery::find_api_command;
use crate::executor::{
    ApiCommandEvent, ApiIdCounter, ApiResponseEvent, DeferredCommands, emit_command_response,
};
use crate::queries::{ApiQueryError, ApiQueryRegistry, ApiQueryResult, execute_query_value};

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
    /// A query the sending World does not serve, under a route-local id.
    Query {
        name: String,
        params: ApiValue,
        id: u64,
    },
    /// The provider result of a routed query, under its route-local id.
    Answer { id: u64, result: ApiQueryResult },
}

/// Who waits for the answer of a routed query.
#[derive(Clone, Copy, Debug)]
pub enum QueryCaller {
    /// A transport request, answered on its correlation id.
    Transport(u64),
    /// An in-process caller that reads [`QueryAnswers`] under this id.
    InProcess(u64),
}

/// One World's end of a command route.
#[derive(Resource)]
pub struct CommandRoute {
    owner: WorldOwner,
    /// Window-owned commands and queries the window World serves, published
    /// once by the window end when its App is built. The simulation end
    /// routes these; the window end runs them.
    window_served: Arc<OnceLock<HashSet<String>>>,
    sender: Sender<RouteMessage>,
    receiver: Receiver<RouteMessage>,
    /// Commands this World routed, by caller id, with the transport request
    /// waiting for each.
    sent: HashMap<u64, Option<u64>>,
    /// Commands this World runs for the other World: local id to caller id.
    running: HashMap<u64, u64>,
    /// Queries this World routed, by route-local id.
    asked: HashMap<u64, QueryCaller>,
    next_query: u64,
    closed: bool,
}

/// Create the simulation end and the window end of one command route. The
/// window end names what it serves with [`publish_window_served`].
pub fn command_route() -> (CommandRoute, CommandRoute) {
    let window_served = Arc::new(OnceLock::new());
    let (to_window, from_simulation) = crossbeam_channel::unbounded();
    let (to_simulation, from_window) = crossbeam_channel::unbounded();
    let end = |owner, sender, receiver| CommandRoute {
        owner,
        window_served: Arc::clone(&window_served),
        sender,
        receiver,
        sent: HashMap::new(),
        running: HashMap::new(),
        asked: HashMap::new(),
        next_query: 0,
        closed: false,
    };
    (
        end(WorldOwner::Simulation, to_window, from_window),
        end(WorldOwner::Window, to_simulation, from_simulation),
    )
}

/// Publish what the window World serves: the window-owned commands its App
/// handles and the window-owned query providers it registers. Call it on the
/// window App once its plugins are built and before the simulation dispatches;
/// the simulation end rejects window-owned calls until then.
pub fn publish_window_served(world: &World) -> Result<(), String> {
    let route = world
        .get_resource::<CommandRoute>()
        .ok_or("the window World has no command route")?;
    if route.owner != WorldOwner::Window {
        return Err("only the window end of a route publishes what it serves".into());
    }
    let mut served = HashSet::new();
    if let Some(handled) = world.get_resource::<lunco_core::HandledCommands>() {
        let registry = world.resource::<AppTypeRegistry>().read();
        let mut simulation = Vec::new();
        for name in handled.iter() {
            match registry.get_with_short_type_path(name).and_then(command_owner) {
                Some(WorldOwner::Window) => {
                    served.insert(name.to_owned());
                }
                Some(WorldOwner::Simulation) => simulation.push(name),
                None => {}
            }
        }
        if !simulation.is_empty() {
            simulation.sort_unstable();
            return Err(format!(
                "the window World installed handlers of simulation-owned commands before its route: {}",
                simulation.join(", ")
            ));
        }
    }
    if let Some(queries) = world.get_resource::<ApiQueryRegistry>() {
        served.extend(
            queries
                .names()
                .filter(|name| {
                    queries.get(name).map(|provider| provider.owner()) == Some(WorldOwner::Window)
                })
                .map(str::to_owned),
        );
    }
    route
        .window_served
        .set(served)
        .map_err(|_| "the window World already published what it serves".to_owned())
}

impl CommandRoute {
    /// The owner whose commands this World executes.
    pub fn owner(&self) -> WorldOwner {
        self.owner
    }

    /// The published window-served set, or why a window-owned call cannot be
    /// routed yet.
    fn served(&self, name: &str, owner: Option<WorldOwner>) -> Result<bool, String> {
        match self.window_served.get() {
            Some(served) => Ok(served.contains(name)),
            None if owner == Some(WorldOwner::Window) => Err(format!(
                "'{name}' is window-owned and the window World has not published what it serves"
            )),
            None => Ok(false),
        }
    }

    /// Whether this World sends `command`, owned by `owner`, to the other
    /// World.
    pub fn routes(&self, command: &str, owner: Option<WorldOwner>) -> Result<bool, String> {
        Ok(match self.owner {
            WorldOwner::Simulation => self.served(command, owner)?,
            WorldOwner::Window => owner == Some(WorldOwner::Simulation),
        })
    }

    /// Whether this World sends query `name` to the other World. `provider`
    /// is the owner of this World's registered provider, if it has one. The
    /// window World registers only the providers it serves, so its end routes
    /// any query it has no window-owned provider for.
    pub fn routes_query(&self, name: &str, provider: Option<WorldOwner>) -> Result<bool, String> {
        Ok(match self.owner {
            WorldOwner::Simulation => self.served(name, provider)?,
            WorldOwner::Window => provider != Some(WorldOwner::Window),
        })
    }
}

/// Install one end of a command route. The dispatcher of this App then sends
/// the commands [`CommandRoute::routes`] selects to the other World, and
/// query callers send the queries [`CommandRoute::routes_query`] selects.
pub fn install_command_route(app: &mut App, route: CommandRoute) {
    if route.owner == WorldOwner::Window {
        lunco_core::LocalCommandRoute::install(app, forward_local_command);
    }
    app.insert_resource(route)
        .init_resource::<QueryAnswers>()
        .add_systems(First, admit_routed_messages)
        .add_systems(Last, return_routed_outcomes);
}

/// Whether this World sends query `name` to the other World. A World without
/// a route serves every query itself.
pub fn query_routed(world: &World, name: &str) -> Result<bool, String> {
    let Some(route) = world.get_resource::<CommandRoute>() else {
        return Ok(false);
    };
    let provider = world
        .get_resource::<ApiQueryRegistry>()
        .and_then(|registry| registry.get(name))
        .map(|provider| provider.owner());
    route.routes_query(name, provider)
}

/// The most answers [`QueryAnswers`] keeps; older ones are evicted.
const MAX_QUERY_ANSWERS: usize = 1024;

/// The state of one query an in-process caller requested.
#[derive(Clone, Debug)]
pub enum QueryAnswer {
    /// The World that serves the query has not answered yet.
    Pending,
    /// The provider's result.
    Answered(ApiQueryResult),
}

/// Answers of the queries in-process callers requested with
/// [`request_query`], by request id. Bounded like `CommandResults`.
#[derive(Resource, Default)]
pub struct QueryAnswers {
    map: HashMap<u64, QueryAnswer>,
    order: VecDeque<u64>,
}

impl QueryAnswers {
    /// Record the state of request `id`, evicting the oldest past the cap.
    pub fn insert(&mut self, id: u64, answer: QueryAnswer) {
        if !self.map.contains_key(&id) {
            self.order.push_back(id);
        }
        self.map.insert(id, answer);
        while self.order.len() > MAX_QUERY_ANSWERS {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }

    /// The state of request `id`, if it is known.
    pub fn get(&self, id: u64) -> Option<&QueryAnswer> {
        self.map.get(&id)
    }
}

/// Request query `name` for an in-process caller under `id`. A query this
/// World serves is answered now; a routed one is [`QueryAnswer::Pending`]
/// until the serving World answers. The answer is read from [`QueryAnswers`].
pub fn request_query(world: &mut World, name: &str, params: ApiValue, id: u64) {
    match query_routed(world, name) {
        Ok(true) => route_query(world, name, params, QueryCaller::InProcess(id)),
        Ok(false) => {
            let result = execute_query_value(world, name, &params);
            answer_query(world, QueryCaller::InProcess(id), result);
        }
        Err(message) => answer_query(
            world,
            QueryCaller::InProcess(id),
            Err(ApiQueryError::new(ApiErrorCode::CommandRejected, message)),
        ),
    }
}

/// Send query `name` to the World that serves it. The caller is answered
/// when that World reports the provider's result, or with a failure if the
/// route is closed.
pub fn route_query(world: &mut World, name: &str, params: ApiValue, caller: QueryCaller) {
    let mut route = world.resource_mut::<CommandRoute>();
    let id = route.next_query;
    route.next_query += 1;
    let sent = !route.closed
        && route
            .sender
            .send(RouteMessage::Query {
                name: name.to_owned(),
                params,
                id,
            })
            .is_ok();
    if sent {
        route.asked.insert(id, caller);
        if let QueryCaller::InProcess(id) = caller {
            world
                .get_resource_or_init::<QueryAnswers>()
                .insert(id, QueryAnswer::Pending);
        }
        return;
    }
    route.closed = true;
    let message =
        format!("Query '{name}' is served by the other World, which has closed its route");
    warn!("[lunco-api] {message}");
    answer_query(
        world,
        caller,
        Err(ApiQueryError::new(ApiErrorCode::CommandRejected, message)),
    );
}

fn answer_query(world: &mut World, caller: QueryCaller, result: ApiQueryResult) {
    match caller {
        QueryCaller::Transport(correlation_id) => {
            world.trigger(ApiResponseEvent {
                response: crate::queries::query_result_response(result),
                correlation_id,
            });
        }
        QueryCaller::InProcess(id) => {
            world
                .get_resource_or_init::<QueryAnswers>()
                .insert(id, QueryAnswer::Answered(result));
        }
    }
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

/// Send a simulation-owned command triggered in the window World through the
/// dispatcher, which routes it as it routes an API call of the command.
fn forward_local_command(
    world: &mut World,
    name: &'static str,
    command: Box<dyn bevy::reflect::PartialReflect>,
) {
    let params = {
        let registry = world.resource::<AppTypeRegistry>().read();
        let serializer =
            bevy::reflect::serde::TypedReflectSerializer::new(command.as_ref(), &registry);
        lunco_api_core::api_value_from_serializable(&serializer)
    };
    let params = match params {
        Ok(params) => params,
        Err(error) => {
            error!("[lunco-api] cannot route '{name}' to the simulation: {error}");
            return;
        }
    };
    let id = world.resource_mut::<ApiIdCounter>().next_id();
    let origin = world
        .get_resource::<lunco_core::ActiveCommandId>()
        .and_then(lunco_core::ActiveCommandId::origin);
    world.trigger(ApiCommandEvent {
        command: name.to_owned(),
        params,
        id,
        correlation_id: None,
        origin,
    });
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
            RouteMessage::Query { name, params, id } => {
                let result = execute_query_value(world, &name, &params);
                let route = world.resource::<CommandRoute>();
                if !route.closed
                    && route
                        .sender
                        .send(RouteMessage::Answer { id, result })
                        .is_err()
                {
                    close_route(world);
                }
            }
            RouteMessage::Answer { id, result } => {
                let Some(caller) = world.resource_mut::<CommandRoute>().asked.remove(&id) else {
                    continue;
                };
                answer_query(world, caller, result);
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

/// The other World dropped its end: fail every command and query still
/// waiting on it.
fn close_route(world: &mut World) {
    let mut route = world.resource_mut::<CommandRoute>();
    if route.closed && route.sent.is_empty() && route.asked.is_empty() {
        return;
    }
    route.closed = true;
    route.running.clear();
    let waiting: Vec<(u64, Option<u64>)> = route.sent.drain().collect();
    let asked: Vec<QueryCaller> = route.asked.drain().map(|(_, caller)| caller).collect();
    warn!("[lunco-api] the other World closed its command route");
    for (id, correlation_id) in waiting {
        world.resource_mut::<CommandResults>().insert(
            id,
            CommandOutcome::Failed("the World that owns this command closed its route".into()),
        );
        emit_command_response(world, correlation_id, id);
    }
    for caller in asked {
        answer_query(
            world,
            caller,
            Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "the World that serves this query closed its route",
            )),
        );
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
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();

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

        // A window command the window World does not handle stays with the
        // handler the host installed in the simulation App.
        send(&mut simulation, "LocalProbe", api_value!({}), 9);
        assert!(matches!(
            outcome(&simulation, 9),
            Some(CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn window_owned_calls_wait_for_the_window_to_publish_what_it_serves() {
        let (simulation, _window) = command_route();
        let mut simulation = host(simulation);
        send(&mut simulation, "RoutedProbe", api_value!({ "reject": false }), 3);
        assert!(matches!(
            outcome(&simulation, 3),
            Some(CommandOutcome::Rejected(_))
        ));
    }

    #[test]
    fn a_closed_route_fails_waiting_commands_and_rejects_new_ones() {
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let window = host(window);
        publish_window_served(window.world()).unwrap();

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

    struct WindowQuery;
    struct SimulationQuery;

    impl crate::queries::ApiQueryProvider for WindowQuery {
        fn name(&self) -> &'static str {
            "WindowQuery"
        }
        fn owner(&self) -> WorldOwner {
            WorldOwner::Window
        }
        fn execute(&self, _world: &World, params: &ApiValue) -> ApiQueryResult {
            match params.get("n") {
                Some(value) => Ok(Some(value.clone())),
                None => Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "missing n",
                )),
            }
        }
    }

    impl crate::queries::ApiQueryProvider for SimulationQuery {
        fn name(&self) -> &'static str {
            "SimulationQuery"
        }
        fn owner(&self) -> WorldOwner {
            WorldOwner::Simulation
        }
        fn execute(&self, _world: &World, _params: &ApiValue) -> ApiQueryResult {
            Ok(Some(ApiValue::Int(60)))
        }
    }

    /// A route host that registers only the query provider its World serves.
    fn query_host(route: CommandRoute) -> App {
        let owner = route.owner();
        let mut app = host(route);
        app.init_resource::<ApiQueryRegistry>();
        let mut registry = app.world_mut().resource_mut::<ApiQueryRegistry>();
        match owner {
            WorldOwner::Simulation => registry.register(SimulationQuery),
            WorldOwner::Window => registry.register(WindowQuery),
        }
        app
    }

    fn answer(app: &App, id: u64) -> Option<QueryAnswer> {
        app.world().resource::<QueryAnswers>().get(id).cloned()
    }

    #[test]
    fn queries_run_in_the_world_that_serves_them() {
        let (simulation, window) = command_route();
        let mut simulation = query_host(simulation);
        let mut window = query_host(window);
        publish_window_served(window.world()).unwrap();

        request_query(
            simulation.world_mut(),
            "WindowQuery",
            api_value!({ "n": 5 }),
            1,
        );
        request_query(simulation.world_mut(), "WindowQuery", api_value!({}), 2);
        request_query(simulation.world_mut(), "SimulationQuery", api_value!({}), 3);
        assert!(matches!(answer(&simulation, 1), Some(QueryAnswer::Pending)));
        assert!(matches!(
            answer(&simulation, 3),
            Some(QueryAnswer::Answered(Ok(Some(ApiValue::Int(60)))))
        ));
        request_query(window.world_mut(), "SimulationQuery", api_value!({}), 4);
        request_query(window.world_mut(), "NoSuchQuery", api_value!({}), 5);
        assert!(matches!(answer(&window, 4), Some(QueryAnswer::Pending)));

        window.update();
        simulation.update();
        window.update();
        assert!(matches!(
            answer(&simulation, 1),
            Some(QueryAnswer::Answered(Ok(Some(ApiValue::Int(5)))))
        ));
        assert!(matches!(
            answer(&simulation, 2),
            Some(QueryAnswer::Answered(Err(ApiQueryError {
                code: ApiErrorCode::DeserializationError,
                ..
            })))
        ));
        assert!(matches!(
            answer(&window, 4),
            Some(QueryAnswer::Answered(Ok(Some(ApiValue::Int(60)))))
        ));
        assert!(matches!(
            answer(&window, 5),
            Some(QueryAnswer::Answered(Err(ApiQueryError {
                code: ApiErrorCode::CommandNotFound,
                ..
            })))
        ));
    }

    #[test]
    fn a_closed_route_fails_waiting_queries() {
        let (simulation, window) = command_route();
        let window = query_host(window);
        publish_window_served(window.world()).unwrap();
        let mut simulation = query_host(simulation);
        request_query(
            simulation.world_mut(),
            "WindowQuery",
            api_value!({ "n": 1 }),
            1,
        );
        drop(window);
        simulation.update();
        assert!(matches!(
            answer(&simulation, 1),
            Some(QueryAnswer::Answered(Err(ApiQueryError {
                code: ApiErrorCode::InternalError,
                ..
            })))
        ));
        request_query(
            simulation.world_mut(),
            "WindowQuery",
            api_value!({ "n": 1 }),
            2,
        );
        assert!(matches!(
            answer(&simulation, 2),
            Some(QueryAnswer::Answered(Err(ApiQueryError {
                code: ApiErrorCode::CommandRejected,
                ..
            })))
        ));
    }
}
