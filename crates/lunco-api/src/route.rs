//! Routing of commands and queries between the simulation World and the
//! window World.
//!
//! A host that runs one World executes every command and query there. A host
//! that runs two installs one [`CommandRoute`] end in each ([`command_route`]).
//! The window World serves the window-owned commands it handles and the
//! window-owned queries it provides, published with [`publish_window_served`];
//! the simulation end routes exactly those and lists their contracts in its
//! `DiscoverSchema` ([`CommandRoute::window_schema`]). The window end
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
//! `CommandResults` as they do for a local command. An in-process caller that
//! holds the id is told by the ordered [`COMMAND_SETTLED_EVENT`], and a
//! refusal or failure is reported once in the caller's World, as a warning
//! and a [`lunco_core::RuntimeError`] named [`ROUTED_COMMAND_FAILED`]. Only
//! the route reads the owner's own record of a routed command, and nobody
//! holds the id of a command a window system triggered, so neither stays in
//! `CommandResults`: the window presents its camera on every frame, which
//! would evict the outcomes scripts wait for while the simulation clock is
//! held. A routed query crosses with
//! its typed params; the owner runs its provider at admission and the
//! provider's result crosses back. A transport caller receives it on its
//! request correlation; an in-process caller reads it from [`QueryAnswers`]
//! under the id it requested with ([`request_query`]).
//!
//! Both directions are unbounded `crossbeam_channel`s drained with
//! `try_recv`: neither World waits for the other. Each World admits routed
//! messages in `First`; in the simulation World that is before its fixed
//! steps, so a routed command or query lands on a tick boundary.
//!
//! The window presents state the simulation publishes at the end of its
//! update, and a command names that state. The simulation end therefore marks
//! the end of each update it sent in ([`CommandRouteSet::Publish`]), and the
//! window end admits its messages up to the last mark. A host whose state
//! crosses on another channel publishes it before `Publish` and applies it
//! between [`CommandRouteSet::Receive`] and [`CommandRouteSet::Admit`], so no
//! message is admitted before the state it was sent against.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use lunco_api_core::{ApiErrorCode, ApiResponse, ApiValue};
use lunco_core::{CommandOrigin, CommandOutcome, CommandResults, DeferredCommands, WorldOwner};

use crate::discovery::find_api_command;
use crate::executor::{
    ApiCommandEvent, ApiIdCounter, ApiResponseEvent, command_result_value, emit_command_response,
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
    /// The answer of a routed deferred command, which responds on its
    /// request's correlation rather than through its outcome, under the
    /// caller's id.
    Response { id: u64, response: ApiResponse },
    /// A query the sending World does not serve, under a route-local id.
    Query {
        name: String,
        params: ApiValue,
        id: u64,
    },
    /// The provider result of a routed query, under its route-local id.
    Answer { id: u64, result: ApiQueryResult },
    /// A command the window World ran, raised again in the simulation World,
    /// whose scripts sequence on command occurrences.
    Occurred(lunco_core::CommandOccurred),
    /// The simulation World has published the state every earlier message was
    /// sent against.
    Published,
}

/// The steps of a route end, for a host that orders its state channel with
/// them.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandRouteSet {
    /// Take the messages the other World sent, in `First`.
    Receive,
    /// Run the received messages, in `First` after `Receive`.
    Admit,
    /// Mark the end of the simulation's update, in its `Last`.
    Publish,
}

/// Who waits for the answer of a routed query.
#[derive(Clone, Copy, Debug)]
pub enum QueryCaller {
    /// A transport request, answered on its correlation id.
    Transport(u64),
    /// An in-process caller that reads [`QueryAnswers`] under this id.
    InProcess(u64),
}

/// The window-owned commands and queries the window World serves, with their
/// discoverable contracts.
#[derive(Default)]
struct WindowServed {
    commands: HashSet<String>,
    queries: HashSet<String>,
    command_schemas: Vec<lunco_api_core::CommandSchema>,
    query_schemas: Vec<lunco_api_core::ApiQuerySchema>,
}

/// A command this World routed and whose outcome it awaits.
struct SentCommand {
    name: String,
    /// The transport request waiting for the outcome; `None` for an
    /// in-process caller.
    correlation_id: Option<u64>,
}

/// One World's end of a command route.
#[derive(Resource)]
pub struct CommandRoute {
    owner: WorldOwner,
    /// Window-owned commands and queries the window World serves, published
    /// once by the window end when its App is built. The simulation end
    /// routes these; the window end runs them.
    window_served: Arc<OnceLock<WindowServed>>,
    sender: Sender<RouteMessage>,
    receiver: Receiver<RouteMessage>,
    /// Messages taken from the other World and not admitted yet.
    received: VecDeque<RouteMessage>,
    /// The other World dropped its end; `received` holds its last messages.
    disconnected: bool,
    /// Messages were sent since the last [`RouteMessage::Published`].
    unpublished: bool,
    /// Commands this World routed, by caller id.
    sent: HashMap<u64, SentCommand>,
    /// Commands a local trigger forwarded, by forwarded id, with the command
    /// that was active when it was triggered and awaits the same outcome.
    /// Nothing else holds a forwarded id, so its outcome is not recorded.
    delegating: HashMap<u64, Option<u64>>,
    /// Commands this World runs for the other World: local id to caller id.
    running: HashMap<u64, u64>,
    /// Deferred commands this World runs for the other World: the local
    /// correlation each answers on, to the caller's id.
    answering: HashMap<u64, u64>,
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
        received: VecDeque::new(),
        disconnected: false,
        unpublished: false,
        sent: HashMap::new(),
        delegating: HashMap::new(),
        running: HashMap::new(),
        answering: HashMap::new(),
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
    let mut served = WindowServed::default();
    if let Some(handled) = world.get_resource::<lunco_core::HandledCommands>() {
        let registry = world.resource::<AppTypeRegistry>().read();
        let mut simulation = Vec::new();
        for name in handled.iter() {
            match registry
                .get_with_short_type_path(name)
                .and_then(command_owner)
            {
                Some(WorldOwner::Window) => {
                    served.commands.insert(name.to_owned());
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
        served.queries.extend(
            queries
                .names()
                .filter(|name| {
                    queries.get(name).map(|provider| provider.owner()) == Some(WorldOwner::Window)
                })
                .map(str::to_owned),
        );
    }
    served.command_schemas = crate::discovery::discover_commands(
        &world.resource::<AppTypeRegistry>().read(),
        world.get_resource::<crate::queries::ApiVisibility>(),
    )
    .into_iter()
    .filter(|schema| served.commands.contains(&schema.name))
    .collect();
    served.query_schemas =
        crate::discovery::discover_queries(world.get_resource::<ApiQueryRegistry>())
            .into_iter()
            .filter(|schema| served.queries.contains(&schema.name))
            .collect();
    route
        .window_served
        .set(served)
        .map_err(|_| "the window World already published what it serves".to_owned())
}

impl CommandRoute {
    /// Send `message` and return whether it was sent. A send that finds the
    /// other World gone only stops sending: that World's last messages are
    /// still unread, and `admit_routed_messages` closes the route after them.
    fn send(&mut self, message: RouteMessage) -> bool {
        self.closed = self.closed || self.sender.send(message).is_err();
        self.unpublished |= !self.closed;
        !self.closed
    }

    /// Take the received messages that may run now.
    fn take_admissible(&mut self) -> Vec<RouteMessage> {
        let count = if self.owner == WorldOwner::Simulation || self.disconnected {
            self.received.len()
        } else {
            self.received
                .iter()
                .rposition(|message| matches!(message, RouteMessage::Published))
                .map_or(0, |last| last + 1)
        };
        self.received.drain(..count).collect()
    }

    /// The owner whose commands this World executes.
    pub fn owner(&self) -> WorldOwner {
        self.owner
    }

    /// The published window-served set, or why a window-owned call cannot be
    /// routed yet.
    fn served(
        &self,
        name: &str,
        owner: Option<WorldOwner>,
        set: fn(&WindowServed) -> &HashSet<String>,
    ) -> Result<bool, String> {
        match self.window_served.get() {
            Some(served) => Ok(set(served).contains(name)),
            None if owner == Some(WorldOwner::Window) => Err(format!(
                "'{name}' is window-owned and the window World has not published what it serves"
            )),
            None => Ok(false),
        }
    }

    /// The contracts of the commands and queries the window World serves,
    /// which the simulation end lists alongside its own in `DiscoverSchema`.
    /// `None` at the window end and before the window publishes.
    pub fn window_schema(
        &self,
    ) -> Option<(
        &[lunco_api_core::CommandSchema],
        &[lunco_api_core::ApiQuerySchema],
    )> {
        if self.owner != WorldOwner::Simulation {
            return None;
        }
        self.window_served.get().map(|served| {
            (
                served.command_schemas.as_slice(),
                served.query_schemas.as_slice(),
            )
        })
    }

    /// Whether this World sends `command`, owned by `owner`, to the other
    /// World.
    pub fn routes(&self, command: &str, owner: Option<WorldOwner>) -> Result<bool, String> {
        Ok(match self.owner {
            WorldOwner::Simulation => self.served(command, owner, |served| &served.commands)?,
            WorldOwner::Window => owner == Some(WorldOwner::Simulation),
        })
    }

    /// Whether the simulation end sends `command`, a window-owned command
    /// this World has no type for, to the window World that serves it. The
    /// window validates its parameters.
    pub fn routes_window_command(&self, command: &str) -> bool {
        self.owner == WorldOwner::Simulation
            && self
                .window_served
                .get()
                .is_some_and(|served| served.commands.contains(command))
    }

    /// Whether this World sends query `name` to the other World. `provider`
    /// is the owner of this World's registered provider, if it has one. The
    /// window World registers only the providers it serves, so its end routes
    /// any query it has no window-owned provider for.
    pub fn routes_query(&self, name: &str, provider: Option<WorldOwner>) -> Result<bool, String> {
        Ok(match self.owner {
            WorldOwner::Simulation => self.served(name, provider, |served| &served.queries)?,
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
        app.add_observer(forward_command_occurrence);
    } else {
        app.add_systems(Last, publish_sent_messages.in_set(CommandRouteSet::Publish));
    }
    app.insert_resource(route)
        .init_resource::<QueryAnswers>()
        .configure_sets(
            First,
            (CommandRouteSet::Receive, CommandRouteSet::Admit).chain(),
        )
        .add_systems(
            First,
            (
                receive_routed_messages.in_set(CommandRouteSet::Receive),
                admit_routed_messages.in_set(CommandRouteSet::Admit),
            ),
        )
        .add_systems(
            Last,
            return_routed_outcomes.before(CommandRouteSet::Publish),
        )
        .add_observer(forward_routed_answer);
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

/// Whether a script's synchronous read of `name` is answered by this World
/// even though the other World serves the query to transports.
pub fn scripts_read_own_world(world: &World, name: &str) -> bool {
    world
        .get_resource::<ApiQueryRegistry>()
        .and_then(|registry| registry.get(name))
        .is_some_and(|provider| provider.scripts_read_own_world())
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
    let sent = route.send(RouteMessage::Query {
        name: name.to_owned(),
        params,
        id,
    });
    if sent {
        route.asked.insert(id, caller);
        if let QueryCaller::InProcess(id) = caller {
            world
                .get_resource_or_init::<QueryAnswers>()
                .insert(id, QueryAnswer::Pending);
        }
        return;
    }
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
            // Scripts wait on the `query_answered` event rather than polling.
            world.trigger(lunco_telemetry_core::OrderedTelemetryEvent(
                lunco_telemetry_core::TelemetryEvent {
                    name: QUERY_ANSWERED_EVENT.to_owned(),
                    source: 0,
                    severity: lunco_telemetry_core::Severity::Info,
                    data: lunco_telemetry_core::TelemetryValue::U64(id),
                    timestamp: 0.0,
                    sim_secs: 0.0,
                    sim_tick: 0,
                },
            ));
        }
    }
}

/// The ordered telemetry event raised when an in-process query request is
/// answered; its value is the request id from [`request_query`].
pub const QUERY_ANSWERED_EVENT: &str = "query_answered";

/// The ordered telemetry event raised when a command an in-process caller of
/// this World routed reaches its terminal outcome. Its value is a map: `id`
/// (the caller's command id), `command`, `ok`, `status` and, for a refusal or
/// failure, `error`, as `command_result` reports them. The outcome is in
/// `CommandResults` when the event is raised.
pub const COMMAND_SETTLED_EVENT: &str = "command_settled";

/// The name of the [`lunco_core::RuntimeError`] that reports a command an
/// in-process caller of this World routed and the other World refused or
/// failed.
pub const ROUTED_COMMAND_FAILED: &str = "routed-command-failed";

/// Record the terminal outcome of a command an in-process caller of this World
/// routed, and raise [`COMMAND_SETTLED_EVENT`] for a caller that holds its id.
/// Returns the failure to report, if the other World refused or failed it.
fn settle_in_process_command(
    world: &mut World,
    id: u64,
    name: String,
    outcome: CommandOutcome,
) -> Option<String> {
    let result = command_result_value(id, Some(&outcome));
    let text = |key: &str| {
        result
            .get(key)
            .and_then(ApiValue::as_str)
            .map(str::to_owned)
    };
    let status = text("status");
    let error = text("error");
    // Nobody holds the id of a command a local trigger forwarded.
    let held = !world
        .resource::<CommandRoute>()
        .delegating
        .contains_key(&id);
    record_outcome(world, id, outcome);
    let failure = error
        .as_ref()
        .map(|error| format!("{name} failed: {error}"));
    if held {
        use lunco_telemetry_core::TelemetryValue;
        let mut data = BTreeMap::from([
            ("id".to_owned(), TelemetryValue::U64(id)),
            ("command".to_owned(), TelemetryValue::String(name)),
            ("ok".to_owned(), TelemetryValue::Bool(error.is_none())),
        ]);
        if let Some(status) = status {
            data.insert("status".to_owned(), TelemetryValue::String(status));
        }
        if let Some(error) = error {
            data.insert("error".to_owned(), TelemetryValue::String(error));
        }
        world.trigger(lunco_telemetry_core::OrderedTelemetryEvent(
            lunco_telemetry_core::TelemetryEvent {
                name: COMMAND_SETTLED_EVENT.to_owned(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Info,
                data: TelemetryValue::Map(data),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            },
        ));
    }
    failure
}

/// Report a command an in-process caller of this World routed and the other
/// World refused or failed: the caller got `pending`, so the refusal reaches
/// the log and the user here.
fn report_routed_failure(world: &mut World, message: String) {
    warn!("[lunco-api] routed command {message}");
    world.trigger(lunco_core::RuntimeError {
        name: ROUTED_COMMAND_FAILED.to_owned(),
        message,
    });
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
/// A command runs in one World, and only that World projects its occurrence:
/// the window sends each of its occurrences to the simulation, so the
/// simulation's script bus sees every command once.
fn forward_command_occurrence(
    trigger: On<lunco_core::CommandOccurred>,
    mut route: ResMut<CommandRoute>,
) {
    route.send(RouteMessage::Occurred(trigger.event().clone()));
}

fn forward_local_command(
    world: &mut World,
    name: &'static str,
    command: Box<dyn bevy::reflect::PartialReflect>,
) {
    // A routed command crosses like an API call: its entity fields name
    // entities by their global identity, which the owner resolves.
    let params = {
        let registry = world.resource::<AppTypeRegistry>().read();
        let serializer =
            bevy::reflect::serde::TypedReflectSerializer::new(command.as_ref(), &registry);
        lunco_api_core::api_value_from_serializable(&serializer)
            .map_err(|error| error.to_string())
            .and_then(|mut params| {
                let type_id = command
                    .get_represented_type_info()
                    .ok_or_else(|| "the command has no reflected type".to_owned())?
                    .type_id();
                crate::executor::globalize_command_ids_value(
                    &mut params,
                    type_id,
                    &registry,
                    world.resource::<lunco_core::GlobalEntityIndex>(),
                )?;
                Ok(params)
            })
    };
    let params = match params {
        Ok(params) => params,
        Err(error) => {
            error!("[lunco-api] cannot route '{name}' to the simulation: {error}");
            return;
        }
    };
    let id = world.resource_mut::<ApiIdCounter>().next_id();
    let active = world.get_resource::<lunco_core::ActiveCommandId>();
    let caller = active.and_then(lunco_core::ActiveCommandId::get);
    let origin = active.and_then(lunco_core::ActiveCommandId::origin);
    world
        .resource_mut::<CommandRoute>()
        .delegating
        .insert(id, caller);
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
    let sent = route.send(RouteMessage::Command {
        command: event.command.clone(),
        params: event.params,
        id,
        origin: event.origin,
    });
    if sent {
        route.sent.insert(
            id,
            SentCommand {
                name: event.command.clone(),
                correlation_id,
            },
        );
        let forwarded = route.delegating.contains_key(&id);
        if !forwarded {
            world
                .resource_mut::<CommandResults>()
                .insert(id, CommandOutcome::Pending);
        }
        return;
    }
    let message = format!(
        "Command '{}' is owned by the other World, which has closed its command route",
        event.command
    );
    warn!("[lunco-api] {message}");
    record_outcome(
        world,
        id,
        CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(message)),
    );
    emit_command_response(world, correlation_id, id);
}

/// Record a routed command's outcome for its caller. A command a local trigger
/// forwarded has no caller of its own: its terminal outcome settles the command
/// that was active then, if that one left its own result pending.
fn record_outcome(world: &mut World, id: u64, outcome: CommandOutcome) {
    let pending = matches!(outcome, CommandOutcome::Pending);
    let mut route = world.resource_mut::<CommandRoute>();
    let forwarded = if pending {
        route.delegating.get(&id).copied()
    } else {
        route.delegating.remove(&id)
    };
    let mut results = world.resource_mut::<CommandResults>();
    match forwarded {
        None => results.insert(id, outcome),
        Some(Some(caller))
            if !pending && matches!(results.get(caller), Some(CommandOutcome::Pending)) =>
        {
            results.insert(caller, outcome);
        }
        Some(_) => {}
    }
}

fn receive_routed_messages(mut route: ResMut<CommandRoute>) {
    let route = route.bypass_change_detection();
    loop {
        match route.receiver.try_recv() {
            Ok(message) => route.received.push_back(message),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                route.disconnected = true;
                return;
            }
        }
    }
}

/// Tell the window that the state behind this update's messages is published.
fn publish_sent_messages(mut route: ResMut<CommandRoute>) {
    let route = route.bypass_change_detection();
    if route.unpublished {
        route.send(RouteMessage::Published);
        route.unpublished = false;
    }
}

fn admit_routed_messages(world: &mut World) {
    let messages = world.resource_mut::<CommandRoute>().take_admissible();
    for message in messages {
        match message {
            RouteMessage::Published => {}
            RouteMessage::Command {
                command,
                params,
                id,
                origin,
            } => run_routed_command(world, command, params, id, origin),
            RouteMessage::Outcome { id, outcome } => {
                let Some(sent) = world.resource_mut::<CommandRoute>().sent.remove(&id) else {
                    continue;
                };
                match sent.correlation_id {
                    Some(_) => {
                        if let Some(outcome) = outcome {
                            record_outcome(world, id, outcome);
                        }
                    }
                    None => match outcome {
                        Some(CommandOutcome::Pending) => {
                            record_outcome(world, id, CommandOutcome::Pending);
                        }
                        outcome => {
                            // A command that records no result has run by the
                            // time its owner answers; a script waiting on it
                            // needs a terminal state.
                            let outcome = outcome.unwrap_or_else(|| {
                                CommandOutcome::Succeeded(lunco_command_contracts::Ack::default())
                            });
                            if let Some(failure) =
                                settle_in_process_command(world, id, sent.name, outcome)
                            {
                                report_routed_failure(world, failure);
                            }
                        }
                    },
                }
                emit_command_response(world, sent.correlation_id, id);
            }
            RouteMessage::Query { name, params, id } => {
                let result = execute_query_value(world, &name, &params);
                world
                    .resource_mut::<CommandRoute>()
                    .send(RouteMessage::Answer { id, result });
            }
            RouteMessage::Response { id, response } => {
                let Some(sent) = world.resource_mut::<CommandRoute>().sent.remove(&id) else {
                    continue;
                };
                let outcome = match &response {
                    ApiResponse::Error { message, .. } => CommandOutcome::Failed(message.clone()),
                    // The owner's answer is the command's result data.
                    ApiResponse::Ok { data } => {
                        CommandOutcome::Succeeded(lunco_command_contracts::Ack {
                            data: data.clone(),
                            ..Default::default()
                        })
                    }
                    _ => CommandOutcome::Succeeded(lunco_command_contracts::Ack::default()),
                };
                match sent.correlation_id {
                    Some(correlation_id) => {
                        record_outcome(world, id, outcome);
                        world.commands().trigger(ApiResponseEvent {
                            response,
                            correlation_id,
                        });
                    }
                    None => {
                        if let Some(failure) =
                            settle_in_process_command(world, id, sent.name, outcome)
                        {
                            report_routed_failure(world, failure);
                        }
                    }
                }
            }
            RouteMessage::Answer { id, result } => {
                let Some(caller) = world.resource_mut::<CommandRoute>().asked.remove(&id) else {
                    continue;
                };
                answer_query(world, caller, result);
            }
            RouteMessage::Occurred(occurred) => world.trigger(occurred),
        }
    }
    if world.resource::<CommandRoute>().disconnected {
        close_route(world);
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
    // A deferred command answers on its request's correlation; the answer
    // crosses back through `forward_routed_answer`.
    if deferred {
        world
            .resource_mut::<CommandRoute>()
            .answering
            .insert(local, caller);
    }
    world.trigger(ApiCommandEvent {
        command,
        params,
        id: local,
        correlation_id: deferred.then_some(local),
        origin,
    });
    world.flush();
    if deferred {
        return;
    }
    if matches!(
        world.resource::<CommandResults>().get(local),
        Some(CommandOutcome::Pending)
    ) {
        world
            .resource_mut::<CommandRoute>()
            .running
            .insert(local, caller);
        return;
    }
    let outcome = world.resource_mut::<CommandResults>().take(local);
    send_outcome(world, caller, outcome);
}

/// Send the answer of a deferred command run for the other World.
fn forward_routed_answer(
    trigger: On<ApiResponseEvent>,
    mut route: ResMut<CommandRoute>,
    mut results: ResMut<CommandResults>,
) {
    let event = trigger.event();
    // A routed command answers on its local id.
    let local = event.correlation_id;
    let Some(caller) = route.answering.remove(&local) else {
        return;
    };
    results.take(local);
    route.send(RouteMessage::Response {
        id: caller,
        response: event.response.clone(),
    });
}

/// Report routed commands that finished after their admission.
fn return_routed_outcomes(world: &mut World) {
    if world.resource::<CommandRoute>().running.is_empty() {
        return;
    }
    let finished: Vec<(u64, u64)> = {
        let route = world.resource::<CommandRoute>();
        let results = world.resource::<CommandResults>();
        route
            .running
            .iter()
            .filter(|(local, _)| {
                !matches!(results.get(**local), Some(CommandOutcome::Pending) | None)
            })
            .map(|(&local, &caller)| (local, caller))
            .collect()
    };
    for (local, caller) in finished {
        world.resource_mut::<CommandRoute>().running.remove(&local);
        let outcome = world.resource_mut::<CommandResults>().take(local);
        send_outcome(world, caller, outcome);
    }
}

fn send_outcome(world: &mut World, caller: u64, outcome: Option<CommandOutcome>) {
    world
        .resource_mut::<CommandRoute>()
        .send(RouteMessage::Outcome {
            id: caller,
            outcome,
        });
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
    route.answering.clear();
    // Callers are settled in the order of their ids, whatever the map holds.
    let mut waiting: Vec<(u64, SentCommand)> = route.sent.drain().collect();
    waiting.sort_unstable_by_key(|(id, _)| *id);
    let asked: Vec<QueryCaller> = route.asked.drain().map(|(_, caller)| caller).collect();
    warn!("[lunco-api] the other World closed its command route");
    for (id, sent) in waiting {
        let outcome =
            CommandOutcome::Failed("the World that owns this command closed its route".into());
        match sent.correlation_id {
            Some(_) => record_outcome(world, id, outcome),
            // The closed route is reported once, above.
            None => {
                settle_in_process_command(world, id, sent.name, outcome);
            }
        }
        emit_command_response(world, sent.correlation_id, id);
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
    use crate::ApiExecutorPlugin;
    use lunco_api_core::api_value;
    use lunco_command_contracts::{Ack, Reject};
    use lunco_core::GlobalEntityIndex;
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

    /// Window-owned and deferred: it answers on its request's correlation.
    #[Command(default, window)]
    struct DeferredProbe {}

    #[on_command(DeferredProbe)]
    fn on_deferred_probe(
        trigger: On<DeferredProbe>,
        pending: Res<lunco_core::PendingApiRequest>,
        mut commands: Commands,
    ) {
        let _ = cmd;
        commands.trigger(ApiResponseEvent {
            response: ApiResponse::Ok {
                data: Some(api_value!({ "answered": true })),
            },
            correlation_id: pending.correlation_id,
        });
    }

    /// Window-owned, and its type is known only to the window World.
    #[Command(default, window)]
    struct WindowOnlyProbe {}

    #[on_command(WindowOnlyProbe)]
    fn on_window_only_probe(trigger: On<WindowOnlyProbe>) -> Result<Ack, String> {
        let _ = cmd;
        Ok(Ack::default())
    }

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
            .init_resource::<GlobalEntityIndex>()
            .register_type::<RoutedProbe>()
            .register_type::<LocalProbe>()
            .register_type::<TickProbe>()
            .register_type::<DeferredProbe>();
        match route.owner() {
            WorldOwner::Simulation => {
                __register_on_local_probe(&mut app);
                __register_on_tick_probe(&mut app);
            }
            WorldOwner::Window => {
                __register_on_routed_probe(&mut app);
                app.register_type::<WindowOnlyProbe>();
                __register_on_window_only_probe(&mut app);
                lunco_core::DeferredCommandAppExt::register_deferred_command::<DeferredProbe>(
                    &mut app,
                );
                __register_on_deferred_probe(&mut app);
            }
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

        simulation.update();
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
    fn a_routed_command_announces_its_outcome_and_reports_a_refusal() {
        use lunco_telemetry_core::{OrderedTelemetryEvent, TelemetryValue};
        #[derive(Resource, Default)]
        struct Settled(Vec<BTreeMap<String, TelemetryValue>>);
        #[derive(Resource, Default)]
        struct Reported(Vec<(String, String)>);
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();
        for app in [&mut simulation, &mut window] {
            app.init_resource::<Settled>()
                .init_resource::<Reported>()
                .add_observer(
                    |trigger: On<OrderedTelemetryEvent>, mut settled: ResMut<Settled>| {
                        let event = &trigger.event().0;
                        if event.name == COMMAND_SETTLED_EVENT
                            && let TelemetryValue::Map(data) = &event.data
                        {
                            settled.0.push(data.clone());
                        }
                    },
                )
                .add_observer(
                    |trigger: On<lunco_core::RuntimeError>, mut reported: ResMut<Reported>| {
                        let error = trigger.event();
                        reported.0.push((error.name.clone(), error.message.clone()));
                    },
                );
        }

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
        // A command a window system triggers has no caller that holds its id.
        window.world_mut().trigger(TickProbe {});
        window.world_mut().flush();
        simulation.update();
        window.update();
        simulation.update();
        window.update();

        let text = |value: &str| TelemetryValue::String(value.to_owned());
        assert_eq!(
            simulation.world().resource::<Settled>().0,
            [
                BTreeMap::from([
                    ("command".to_owned(), text("RoutedProbe")),
                    ("id".to_owned(), TelemetryValue::U64(7)),
                    ("ok".to_owned(), TelemetryValue::Bool(true)),
                    ("status".to_owned(), text("applied")),
                ]),
                BTreeMap::from([
                    ("command".to_owned(), text("RoutedProbe")),
                    ("error".to_owned(), text("invalid op: probe rejected")),
                    ("id".to_owned(), TelemetryValue::U64(8)),
                    ("ok".to_owned(), TelemetryValue::Bool(false)),
                    ("status".to_owned(), text("rejected")),
                ]),
            ]
        );
        assert_eq!(
            simulation.world().resource::<Reported>().0,
            [(
                ROUTED_COMMAND_FAILED.to_owned(),
                "RoutedProbe failed: invalid op: probe rejected".to_owned()
            )]
        );
        // The outcome a polling caller reads is the one the event announced.
        assert!(matches!(
            outcome(&simulation, 8),
            Some(CommandOutcome::Rejected(_))
        ));
        assert!(window.world().resource::<Settled>().0.is_empty());
        assert!(window.world().resource::<Reported>().0.is_empty());
    }

    #[test]
    fn commands_a_window_system_triggers_leave_no_outcomes_behind() {
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();

        // A caller in each World reads its outcome only after more triggered
        // commands than `CommandResults` retains. Scripts mint their ids.
        let script = lunco_command_contracts::OpId::new().0;
        let window_caller = lunco_command_contracts::OpId::new().0;
        send(&mut simulation, "TickProbe", api_value!({}), script);
        send(&mut window, "TickProbe", api_value!({}), window_caller);
        for _ in 0..1100 {
            window.world_mut().trigger(TickProbe {});
            window.world_mut().flush();
        }
        simulation.update();
        window.update();
        assert!(matches!(
            outcome(&simulation, script),
            Some(CommandOutcome::Succeeded(_))
        ));
        assert!(matches!(
            outcome(&window, window_caller),
            Some(CommandOutcome::Succeeded(_))
        ));
        assert!(window.world().resource::<CommandRoute>().sent.is_empty());
    }

    #[test]
    fn the_window_runs_a_command_after_the_state_it_was_sent_against() {
        #[derive(Resource)]
        struct Feed(crossbeam_channel::Sender<u32>);
        #[derive(Resource)]
        struct Follower(crossbeam_channel::Receiver<u32>);
        #[derive(Resource, Default)]
        struct Followed(u32);
        #[derive(Resource, Default)]
        struct SeenBy(Vec<u32>);

        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();
        let (feed, follower) = crossbeam_channel::unbounded();
        simulation.insert_resource(Feed(feed)).add_systems(
            Last,
            (|feed: Res<Feed>, mut state: Local<u32>| {
                *state += 1;
                feed.0.send(*state).unwrap();
            })
            .before(CommandRouteSet::Publish),
        );
        window
            .insert_resource(Follower(follower))
            .init_resource::<Followed>()
            .init_resource::<SeenBy>()
            .add_systems(
                First,
                (|follower: Res<Follower>, mut followed: ResMut<Followed>| {
                    if let Some(state) = follower.0.try_iter().last() {
                        followed.0 = state;
                    }
                })
                .after(CommandRouteSet::Receive)
                .before(CommandRouteSet::Admit),
            )
            .add_observer(
                |_: On<WindowOnlyProbe>, followed: Res<Followed>, mut seen: ResMut<SeenBy>| {
                    seen.0.push(followed.0);
                },
            );

        // The simulation is still inside the update that produces state 1.
        send(&mut simulation, "WindowOnlyProbe", api_value!({}), 4);
        window.update();
        assert!(window.world().resource::<SeenBy>().0.is_empty());

        simulation.update();
        window.update();
        assert_eq!(window.world().resource::<SeenBy>().0, [1]);
    }

    #[test]
    fn the_simulation_end_lists_the_contracts_the_window_serves() {
        let (simulation, window) = command_route();
        let simulation = host(simulation);
        let window = host(window);
        let schema_names = |app: &App| {
            app.world()
                .resource::<CommandRoute>()
                .window_schema()
                .map(|(commands, _)| {
                    commands
                        .iter()
                        .map(|schema| schema.name.clone())
                        .collect::<Vec<_>>()
                })
        };
        assert_eq!(schema_names(&simulation), None);
        publish_window_served(window.world()).unwrap();

        let commands = schema_names(&simulation).expect("the window published");
        assert!(commands.iter().any(|name| name == "WindowOnlyProbe"));
        assert!(!commands.iter().any(|name| name == "TickProbe"));
        assert_eq!(schema_names(&window), None);

        let (simulation, window) = command_route();
        let simulation = query_host(simulation);
        let window = query_host(window);
        publish_window_served(window.world()).unwrap();
        let (_, queries) = simulation
            .world()
            .resource::<CommandRoute>()
            .window_schema()
            .expect("the window published");
        let queries: Vec<_> = queries.iter().map(|schema| schema.name.as_str()).collect();
        assert_eq!(queries, ["WindowQuery"]);
    }

    #[test]
    fn a_window_command_occurrence_reaches_the_simulation_once() {
        #[derive(Resource, Default)]
        struct Seen(Vec<String>);
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();
        simulation.init_resource::<Seen>().add_observer(
            |trigger: On<lunco_core::CommandOccurred>, mut seen: ResMut<Seen>| {
                seen.0.push(trigger.event().name.clone());
            },
        );

        // A window command the simulation calls runs, and is projected, in
        // the window only; its occurrence returns with its outcome.
        send(&mut simulation, "WindowOnlyProbe", api_value!({}), 4);
        simulation.update();
        window.update();
        simulation.update();
        assert_eq!(simulation.world().resource::<Seen>().0, ["WindowOnlyProbe"]);
    }

    #[test]
    fn a_reply_queued_before_the_window_closed_is_still_delivered() {
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();

        send(&mut simulation, "WindowOnlyProbe", api_value!({}), 4);
        simulation.update();
        window.update();
        // The window quits with its reply queued, and this World finds that
        // out by sending before it reads.
        drop(window);
        send_outcome(simulation.world_mut(), 99, None);
        simulation.update();
        assert!(matches!(
            outcome(&simulation, 4),
            Some(CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn a_window_command_the_simulation_has_no_type_for_runs_in_the_window() {
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();

        send(&mut simulation, "WindowOnlyProbe", api_value!({}), 4);
        assert!(matches!(
            outcome(&simulation, 4),
            Some(CommandOutcome::Pending)
        ));
        simulation.update();
        window.update();
        simulation.update();
        assert!(matches!(
            outcome(&simulation, 4),
            Some(CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn a_deferred_window_command_answers_the_simulation_caller() {
        #[derive(Resource, Default)]
        struct Answers(Vec<(u64, bool)>);
        let (simulation, window) = command_route();
        let mut simulation = host(simulation);
        let mut window = host(window);
        publish_window_served(window.world()).unwrap();
        simulation.init_resource::<Answers>();
        simulation.add_observer(
            |trigger: On<ApiResponseEvent>, mut answers: ResMut<Answers>| {
                let ok = matches!(trigger.event().response, ApiResponse::Ok { .. });
                answers.0.push((trigger.event().correlation_id, ok));
            },
        );

        simulation.world_mut().trigger(ApiCommandEvent {
            command: "DeferredProbe".into(),
            params: api_value!({}),
            id: 5,
            correlation_id: Some(55),
            origin: None,
        });
        simulation.world_mut().flush();
        simulation.update();
        window.update();
        simulation.update();
        assert_eq!(simulation.world().resource::<Answers>().0, vec![(55, true)]);
        assert!(matches!(
            outcome(&simulation, 5),
            Some(CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn window_owned_calls_wait_for_the_window_to_publish_what_it_serves() {
        let (simulation, _window) = command_route();
        let mut simulation = host(simulation);
        send(
            &mut simulation,
            "RoutedProbe",
            api_value!({ "reject": false }),
            3,
        );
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

        simulation.update();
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
