//! API request executor — processes `ApiRequest` and produces `ApiResponse`.
//!
//! Uses Bevy's `AppTypeRegistry` to discover all marked typed commands
//! for schema discovery. Commands are triggered as `ApiCommandEvent` which carries
//! the command name and typed in-process parameters.
//!
//! Domain observers can observe both:
//! - `On<SetPorts>` for internal triggers
//! - `On<ApiCommandEvent>` for API triggers (downcast the command)

use crate::queries::{ApiQueryRegistry, execute_query_response};
use crate::{
    discovery::{
        ApiCommandLookupError, discover_commands, discover_hooks, discover_queries,
        find_api_command,
    },
    queries::ApiVisibility,
    registry::ApiEntityRegistry,
    subscription::TelemetrySubscriptions,
};
use bevy::prelude::*;
use bevy::reflect::TypeRegistry;
use lunco_api_core::{
    ApiErrorCode, ApiRequest, ApiResponse, ApiSchema, ApiValue, ApiValueDeserializer, api_value,
    api_value_from_serializable, api_value_from_u64, validate_reflection_value,
};
use lunco_celestial::CelestialBody;
use lunco_core::{CommandSettled, DeferredCommands, PendingApiRequest};
use std::collections::HashMap;

/// Events that transport adapters send to request API operations.
#[derive(Event, Debug)]
pub struct ApiRequestEvent {
    pub request: ApiRequest,
    pub correlation_id: u64,
}

/// Events that the executor sends back to transports with results.
#[derive(Event, Debug)]
pub struct ApiResponseEvent {
    pub response: ApiResponse,
    pub correlation_id: u64,
}

/// A command ready for in-process dispatch, carrying typed parameters.
///
/// This is used internally by the API layer to bridge requests into simulation events.
#[derive(Event, Debug, Clone, Reflect)]
pub struct ApiCommandEvent {
    pub command: String,
    #[reflect(ignore)]
    pub params: ApiValue,
    /// Internal outcome key used by result-reporting handlers.
    pub id: u64,
    /// The transport request waiting for this command's result, if any.
    /// `None` is used by in-process callers without a transport request. Deferred
    /// commands retain this identity through admission, then their owner completes it.
    #[reflect(ignore)]
    pub correlation_id: Option<u64>,
    /// Trusted in-process producer classification. It is assigned by the
    /// transport adapter or scripting bridge and is not part of command params.
    #[reflect(ignore)]
    pub origin: Option<lunco_core::CommandOrigin>,
}

/// System counter for generating unique IDs.
///
/// Ids start at 1: command owners treat a zero correlation id as absent, so the
/// first command of a session must not receive it.
#[derive(Resource)]
pub struct ApiIdCounter {
    next: u64,
}

impl Default for ApiIdCounter {
    fn default() -> Self {
        Self { next: 1 }
    }
}
impl ApiIdCounter {
    /// Mint the next correlation id.
    ///
    /// Named `next_id`, not `next`: a bare `next(&mut self) -> u64` shadows
    /// `Iterator::next` at every call site. The lint's alternative — actually
    /// implementing `Iterator` — would be wrong here: this is an unbounded id
    /// source that never yields `None`, so advertising it as an iterator makes
    /// it `.collect()`-able into a hang.
    pub fn next_id(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }
}

/// Observer that processes API requests and produces responses.
pub fn api_request_observer(
    trigger: On<ApiRequestEvent>,
    mut commands: Commands,
    mut id_counter: ResMut<ApiIdCounter>,
    registry: Res<ApiEntityRegistry>,
    query_registry: Res<ApiQueryRegistry>,
    visibility: Res<ApiVisibility>,
    hooks: Res<lunco_hooks::HookRegistry>,
    type_registry: Res<AppTypeRegistry>,
    mut subscriptions: ResMut<TelemetrySubscriptions>,
    q_meta: Query<(
        Option<&Name>,
        Option<&lunco_core::markers::Callsign>,
        Option<&lunco_core::CatalogEntryId>,
        Has<lunco_control_core::ControlBinding>,
        Option<&CelestialBody>,
        Option<&lunco_core::UsdPrimKind>,
    )>,
    route: Option<Res<crate::route::CommandRoute>>,
) {
    let req = trigger.event();
    let correlation_id = req.correlation_id;

    let maybe_response = {
        let type_reg = type_registry.read();
        execute_request(
            &req.request,
            &mut commands,
            &mut id_counter,
            &registry,
            &query_registry,
            &visibility,
            &hooks,
            &type_reg,
            &mut subscriptions,
            &q_meta,
            route.as_deref(),
            correlation_id,
        )
    };

    // None means the response is produced by queued work — a command handler,
    // deferred command, or query provider answers on this correlation id later.
    if let Some(response) = maybe_response {
        commands.trigger(ApiResponseEvent {
            response,
            correlation_id,
        });
    }
}

/// Validate typed in-process command parameters at the API reflection edge.
///
/// The registered concrete serde adapter validates supplied fields and semantic
/// defaults before reflection dispatch. Entity IDs resolve through the shared
/// registry, and construction is checked before triggering the command event.
/// This uses the same typed-value path as dispatch without an internal JSON hop.
pub fn validate_command_params_value(
    command: &str,
    params: &ApiValue,
    registration: &bevy::reflect::TypeRegistration,
    type_reg: &TypeRegistry,
    entities: &ApiEntityRegistry,
) -> Result<(), String> {
    let mut resolved = params.clone();
    if matches!(resolved, ApiValue::Unit) {
        resolved = ApiValue::Map(Vec::new());
    }
    validate_reflection_value(&resolved)?;
    resolve_command_ids_value(&mut resolved, registration.type_id(), type_reg, entities)?;

    deserialize_command_params_value(resolved, registration, type_reg)
        .map(|_| ())
        .map_err(|error| format!("Command '{command}': invalid params: {error}"))
}

/// Construct a command from identity-resolved values at the shared API and
/// peer admission boundary. Serde's buffered enum decoding can narrow numbers
/// without calling the input's f32 visitor, so validate its concrete result too.
pub fn deserialize_command_params_value(
    params: ApiValue,
    registration: &bevy::reflect::TypeRegistration,
    type_reg: &TypeRegistry,
) -> Result<Box<dyn bevy::reflect::PartialReflect>, String> {
    use serde::de::DeserializeSeed;
    validate_reflection_value(&params)?;
    let reflected = bevy::reflect::serde::TypedReflectDeserializer::new(registration, type_reg)
        .deserialize(ApiValueDeserializer::new(params))
        .map_err(|error| error.to_string())?;
    let serializer =
        bevy::reflect::serde::TypedReflectSerializer::new(reflected.as_ref(), type_reg);
    let concrete = api_value_from_serializable(&serializer)
        .map_err(|error| format!("could not validate constructed command: {error}"))?;
    validate_reflection_value(&concrete)?;
    let constructible = registration
        .data::<bevy::reflect::ReflectFromReflect>()
        .is_some_and(|from_reflect| from_reflect.from_reflect(reflected.as_ref()).is_some());
    if !constructible {
        return Err("params are not constructible into the command type (a required field is missing or invalid)".into());
    }
    Ok(reflected)
}

fn record_rejected_command(
    world: &mut World,
    id: u64,
    message: String,
    correlation_id: Option<u64>,
) {
    world.resource_mut::<lunco_core::CommandResults>().insert(
        id,
        lunco_core::CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(message)),
    );
    emit_command_response(world, correlation_id, id);
}

struct NormalizedCommandResult {
    data: Option<ApiValue>,
    error: Option<(ApiErrorCode, String)>,
}

fn normalize_command_result(
    outcome: Option<&lunco_core::CommandOutcome>,
) -> NormalizedCommandResult {
    match outcome {
        Some(lunco_core::CommandOutcome::Succeeded(ack)) => NormalizedCommandResult {
            data: ack.data.clone(),
            error: None,
        },
        Some(lunco_core::CommandOutcome::Rejected(reject)) => NormalizedCommandResult {
            data: None,
            error: Some((ApiErrorCode::CommandRejected, reject.to_string())),
        },
        Some(lunco_core::CommandOutcome::Failed(message)) => NormalizedCommandResult {
            data: None,
            error: Some((ApiErrorCode::InternalError, message.clone())),
        },
        Some(lunco_core::CommandOutcome::Pending) | None => NormalizedCommandResult {
            data: None,
            error: None,
        },
    }
}

/// Convert the command-result contract to the typed in-process value used by
/// scripting bridges.
pub fn command_result_value(id: u64, outcome: Option<&lunco_core::CommandOutcome>) -> ApiValue {
    let result = normalize_command_result(outcome);
    let status = match outcome {
        Some(lunco_core::CommandOutcome::Succeeded(_)) => "applied",
        Some(lunco_core::CommandOutcome::Rejected(_)) => "rejected",
        Some(lunco_core::CommandOutcome::Failed(_)) => "failed",
        Some(lunco_core::CommandOutcome::Pending) | None => "pending",
    };
    let mut entries = vec![
        ("id".into(), api_value_from_u64(id)),
        ("ok".into(), ApiValue::Bool(result.error.is_none())),
        ("status".into(), ApiValue::Str(status.into())),
    ];
    if let Some(data) = result.data {
        entries.push(("data".into(), data));
    }
    if let Some((_, error)) = result.error {
        entries.push(("error".into(), ApiValue::Str(error)));
    }
    ApiValue::Map(entries)
}

/// Convert the same normalized result into the transport response envelope.
/// Keeping this beside [`command_result_value`] prevents HTTP and scripting
/// from inventing separate Ack/data handling.
fn command_response(outcome: Option<&lunco_core::CommandOutcome>) -> ApiResponse {
    command_response_from_normalized(normalize_command_result(outcome))
}

fn command_response_from_normalized(result: NormalizedCommandResult) -> ApiResponse {
    match result.error {
        Some((code, message)) => ApiResponse::error(code, message),
        None => match result.data {
            Some(data) => ApiResponse::ok(data),
            None => ApiResponse::accepted(),
        },
    }
}

fn normalize_command_handler_result(
    result: &Result<lunco_command_contracts::Ack, String>,
    error_code: ApiErrorCode,
) -> NormalizedCommandResult {
    match result {
        Ok(ack) => NormalizedCommandResult {
            data: ack.data.clone(),
            error: None,
        },
        Err(message) => NormalizedCommandResult {
            data: None,
            error: Some((error_code, message.clone())),
        },
    }
}

/// Variant for a deferred owner whose failed result is a valid command that
/// the current simulation state rejected rather than an internal failure.
fn command_response_from_result_with_error_code(
    result: &Result<lunco_command_contracts::Ack, String>,
    error_code: ApiErrorCode,
) -> ApiResponse {
    command_response_from_normalized(normalize_command_handler_result(result, error_code))
}

/// Record a deferred command's result and, when a transport is waiting, emit
/// its response through the same mapper used by ordinary command dispatch.
/// `error_code` is supplied by the owning domain because only that owner knows
/// whether an error means a command rejection or an internal failure. A
/// `CommandRejected` error is retained as `CommandOutcome::Rejected` for
/// in-process callers as well as mapped to the transport error response.
pub fn finish_command_result(
    world: &mut World,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    result: Result<lunco_command_contracts::Ack, String>,
    error_code: ApiErrorCode,
) {
    let response = correlation_id.map(|correlation_id| ApiResponseEvent {
        response: command_response_from_result_with_error_code(&result, error_code),
        correlation_id,
    });
    if let Some(command_id) = command_id {
        let outcome = match result {
            Ok(ack) => lunco_core::CommandOutcome::Succeeded(ack),
            Err(message) if matches!(error_code, ApiErrorCode::CommandRejected) => {
                lunco_core::CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(
                    message,
                ))
            }
            Err(message) => lunco_core::CommandOutcome::Failed(message),
        };
        world
            .resource_mut::<lunco_core::CommandResults>()
            .insert(command_id, outcome);
    }
    if let Some(event) = response {
        world.commands().trigger(event);
    }
}

/// Reply context for a deferred command that can finish locally or delegate to another owner.
#[derive(bevy::ecs::system::SystemParam)]
pub struct CommandReply<'w> {
    active: Res<'w, lunco_core::ActiveCommandId>,
    pending: Res<'w, PendingApiRequest>,
}

impl CommandReply<'_> {
    /// Preserve the originating command and transport identities through the nested dispatch.
    pub fn forward<E>(&self, commands: &mut Commands, event: E) -> lunco_core::CommandOutcome
    where
        E: Event,
        for<'a> E::Trigger<'a>: Default,
    {
        let active = self.active.clone();
        let correlation = (self.pending.correlation_id != 0).then_some(self.pending.correlation_id);
        commands.queue(move |world: &mut World| {
            trigger_command_with_context(world, event, active, correlation);
        });
        lunco_core::CommandOutcome::Pending
    }

    /// Run validation and application together on the exclusive world, then deliver its terminal result.
    pub fn queue(
        &self,
        commands: &mut Commands,
        apply: impl FnOnce(&mut World) -> Result<lunco_command_contracts::Ack, String> + Send + 'static,
    ) -> lunco_core::CommandOutcome {
        let reply = self.defer();
        commands.queue(move |world: &mut World| {
            let result = apply(world);
            reply.finish(world, result);
        });
        lunco_core::CommandOutcome::Pending
    }

    /// Keep the reply for a command its owner finishes in a later update.
    pub fn defer(&self) -> DeferredReply {
        DeferredReply {
            command_id: self.active.get(),
            correlation_id: (self.pending.correlation_id != 0)
                .then_some(self.pending.correlation_id),
        }
    }

    /// Return the terminal outcome to the command macro and its waiting transport.
    pub fn complete(
        &self,
        commands: &mut Commands,
        ack: lunco_command_contracts::Ack,
    ) -> lunco_core::CommandOutcome {
        let correlation = self.pending.correlation_id;
        if correlation != 0
            && let Some(id) = self.active.get()
        {
            commands.queue(move |world: &mut World| {
                emit_command_response(world, Some(correlation), id);
            });
        }
        lunco_core::CommandOutcome::Succeeded(ack)
    }
}

/// The reply a deferred command still owes its caller and waiting transport.
#[must_use = "the caller waits until the reply is finished"]
pub struct DeferredReply {
    command_id: Option<u64>,
    correlation_id: Option<u64>,
}

impl DeferredReply {
    /// Deliver the command's terminal result.
    pub fn finish(self, world: &mut World, result: Result<lunco_command_contracts::Ack, String>) {
        if let Err(error) = &result {
            warn!("command rejected: {error}");
        }
        finish_command_result(
            world,
            self.command_id,
            self.correlation_id,
            result,
            ApiErrorCode::CommandRejected,
        );
    }
}

/// Trigger a typed command with the exact captured request context. Deferred
/// observers copy the context before it is restored; nested local commands never
/// inherit an unrelated transport correlation.
/// Requires the command dispatcher's initialized context resources, which stay
/// present throughout nested observer and deferred-command delivery.
pub fn trigger_command_with_context<E>(
    world: &mut World,
    event: E,
    active: lunco_core::ActiveCommandId,
    correlation_id: Option<u64>,
) where
    E: bevy::ecs::event::Event,
    for<'a> E::Trigger<'a>: Default,
{
    with_command_context(world, active, correlation_id, |world| world.trigger(event));
}

/// Run a command for the user of this window and return its id. Its outcome in
/// `CommandResults` is `Pending` until the World that runs it has answered.
pub fn submit_user_command<E>(world: &mut World, command: E) -> u64
where
    E: bevy::ecs::event::Event,
    for<'a> E::Trigger<'a>: Default,
{
    let id = world.resource_mut::<ApiIdCounter>().next_id();
    let mut active = lunco_core::ActiveCommandId::default();
    active.set_with_origin(
        id,
        Some(lunco_core::CommandOrigin::LocalUser {
            session_id: lunco_command_contracts::SessionId::LOCAL,
        }),
    );
    // The handler replaces this when it runs here; the command route settles it
    // when the simulation runs the command.
    world
        .resource_mut::<lunco_core::CommandResults>()
        .insert(id, lunco_core::CommandOutcome::Pending);
    trigger_command_with_context(world, command, active, None);
    id
}

/// Run the command `command` with `params` for the user of this window and
/// return its id. The dispatcher checks the name and the parameters; its
/// outcome in `CommandResults` is `Pending` until then, and until the World
/// that runs the command has answered.
pub fn submit_named_user_command(world: &mut World, command: String, params: ApiValue) -> u64 {
    let id = world.resource_mut::<ApiIdCounter>().next_id();
    world
        .resource_mut::<lunco_core::CommandResults>()
        .insert(id, lunco_core::CommandOutcome::Pending);
    world.trigger(ApiCommandEvent {
        command,
        params,
        id,
        correlation_id: None,
        origin: Some(lunco_core::CommandOrigin::LocalUser {
            session_id: lunco_command_contracts::SessionId::LOCAL,
        }),
    });
    id
}

fn with_command_context(
    world: &mut World,
    active: lunco_core::ActiveCommandId,
    correlation_id: Option<u64>,
    dispatch: impl FnOnce(&mut World),
) {
    let previous_active = std::mem::replace(
        &mut *world.resource_mut::<lunco_core::ActiveCommandId>(),
        active,
    );
    let previous_pending = std::mem::replace(
        &mut *world.resource_mut::<PendingApiRequest>(),
        PendingApiRequest {
            correlation_id: correlation_id.unwrap_or(0),
        },
    );
    dispatch(world);
    *world.resource_mut::<lunco_core::ActiveCommandId>() = previous_active;
    *world.resource_mut::<PendingApiRequest>() = previous_pending;
}

/// Build a successful acknowledgement with a typed string field.
pub fn ack_with_string_field(
    op_id: lunco_command_contracts::OpId,
    field: &str,
    value: impl Into<String>,
) -> lunco_command_contracts::Ack {
    lunco_command_contracts::Ack::with_data(
        op_id,
        ApiValue::map([(field, ApiValue::Str(value.into()))]),
    )
}

/// Publish an already-recorded command outcome to its originating transport.
/// Delegating owners retain the parent identity until their child finishes.
pub fn emit_command_response(world: &mut World, correlation_id: Option<u64>, id: u64) {
    let Some(correlation_id) = correlation_id else {
        return;
    };
    let response = world
        .get_resource::<lunco_core::CommandResults>()
        .and_then(|results| results.get(id))
        .map(|outcome| command_response(Some(outcome)))
        .unwrap_or_else(ApiResponse::accepted);
    world.commands().trigger(ApiResponseEvent {
        response,
        correlation_id,
    });
}

/// Dynamic dispatcher: converts generic [ApiCommandEvent] into pure simulation events.
///
/// This system listens for all API-triggered commands and uses reflection to
/// fire the specific [Event] types (e.g. `SetPorts`).
pub fn api_command_dispatcher(
    trigger: On<ApiCommandEvent>,
    mut commands: Commands,
    type_registry: Res<AppTypeRegistry>,
    registry: Res<ApiEntityRegistry>,
    route: Option<Res<crate::route::CommandRoute>>,
) {
    let event = trigger.event();
    let type_reg = type_registry.read();

    // 1. Resolve through the marker boundary. This observer is also reachable
    // in-process, so it must not turn an arbitrary reflected event into a
    // command merely because a caller constructed `ApiCommandEvent` by hand.
    let registration = match find_api_command(&type_reg, &event.command, None) {
        Ok(registration) => registration,
        Err(error) => {
            if route
                .as_deref()
                .is_some_and(|route| route.routes_window_command(&event.command))
            {
                let event = event.clone();
                commands.queue(move |world: &mut World| crate::route::route_command(world, event));
                return;
            }
            let message = error.message(&event.command);
            warn!("[lunco-api] {message}");
            let id = event.id;
            let correlation_id = event.correlation_id;
            commands.queue(move |world: &mut World| {
                record_rejected_command(world, id, message, correlation_id);
            });
            return;
        }
    };

    // A command the other World runs crosses the route; it is validated there.
    if let Some(route) = route.as_deref() {
        match route.routes(&event.command, crate::route::command_owner(registration)) {
            Ok(false) => {}
            Ok(true) => {
                let event = event.clone();
                commands.queue(move |world: &mut World| crate::route::route_command(world, event));
                return;
            }
            Err(message) => {
                warn!("[lunco-api] {message}");
                let id = event.id;
                let correlation_id = event.correlation_id;
                commands.queue(move |world: &mut World| {
                    record_rejected_command(world, id, message, correlation_id);
                });
                return;
            }
        }
    }

    // 2. Resolve typed entity identities, then deserialize the typed value into
    // the reflected command. Internal command events do not use JSON.
    let mut resolved_params = event.params.clone();
    if matches!(resolved_params, ApiValue::Unit) {
        resolved_params = ApiValue::Map(Vec::new());
    }
    if let Err(error) = validate_reflection_value(&resolved_params) {
        let id = event.id;
        let correlation_id = event.correlation_id;
        let message = format!("Command '{}': invalid typed params: {error}", event.command);
        commands.queue(move |world: &mut World| {
            record_rejected_command(world, id, message, correlation_id);
        });
        return;
    }
    if let Err(error) = resolve_command_ids_value(
        &mut resolved_params,
        registration.type_id(),
        &type_reg,
        &registry,
    ) {
        let id = event.id;
        let correlation_id = event.correlation_id;
        let message = format!("Command '{}': invalid typed params: {error}", event.command);
        commands.queue(move |world: &mut World| {
            record_rejected_command(world, id, message, correlation_id);
        });
        return;
    }

    // 3. Deserialize the typed value into the reflected struct.
    match deserialize_command_params_value(resolved_params.clone(), registration, &type_reg) {
        Ok(_reflected) => {
            // 4. Trigger the event dynamically via commands.queue to access World
            let cmd_name = event.command.clone();
            let cmd_id = event.id;
            let correlation_id = event.correlation_id;
            let origin = event.origin;

            commands.queue(move |world: &mut World| {
                let registry = world.resource::<AppTypeRegistry>().clone();
                let type_reg = registry.read();

                let registration = match find_api_command(&type_reg, &cmd_name, None) {
                    Ok(registration) => registration,
                    Err(error) => {
                        let message = error.message(&cmd_name);
                        warn!("[lunco-api] {message}");
                        record_rejected_command(world, cmd_id, message, correlation_id);
                        return;
                    }
                };
                let Some(reflect_event) = registration.data::<bevy::ecs::reflect::ReflectEvent>()
                else {
                    let message =
                        format!("Command '{cmd_name}' has no reflected event registration");
                    warn!("[lunco-api] {message}");
                    record_rejected_command(world, cmd_id, message, correlation_id);
                    return;
                };

                // Re-deserialize inside the world queue where we have access to everything
                let reflected = match deserialize_command_params_value(
                    resolved_params,
                    registration,
                    &type_reg,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        let msg = format!("command '{cmd_name}': invalid params: {e}");
                        warn!("[lunco-api] {msg}; dropped");
                        record_rejected_command(world, cmd_id, msg, correlation_id);
                        return;
                    }
                };
                {
                    let mut active = lunco_core::ActiveCommandId::default();
                    active.set_with_origin(cmd_id, origin);
                    let deferred = world
                        .get_resource::<DeferredCommands>()
                        .is_some_and(|commands| commands.contains(registration.type_id()));
                    with_command_context(
                        world,
                        active,
                        if deferred { correlation_id } else { None },
                        |world| {
                            reflect_event.trigger(world, reflected.as_ref(), &type_reg);
                        },
                    );
                    let admission_failed = world
                        .get_resource::<lunco_core::CommandResults>()
                        .and_then(|results| results.get(cmd_id))
                        .is_some_and(|outcome| {
                            matches!(
                                outcome,
                                lunco_core::CommandOutcome::Rejected(_)
                                    | lunco_core::CommandOutcome::Failed(_)
                            )
                        });
                    if admission_failed {
                        emit_command_response(world, correlation_id, cmd_id);
                    } else if !deferred {
                        answer_or_hold(world, correlation_id, cmd_id);
                    }
                }
            });
        }
        Err(e) => {
            // Terminal, and RECORDED — see the `!constructible` branch above.
            // An external caller sees this synchronously as a 422 from
            // `execute_request`'s pre-flight validation; an in-process trigger
            // learns about it through the internal command-result substrate.
            let msg = format!("command '{}': invalid params: {e}", event.command);
            warn!("[lunco-api] {msg}; dropped");
            let cmd_id = event.id;
            let correlation_id = event.correlation_id;
            commands.queue(move |world: &mut World| {
                record_rejected_command(world, cmd_id, msg, correlation_id);
            });
        }
    }
}

// ── Entity-id conversion (schema-driven) ──────────────────────────────────
//
// One reflection walk handles local/global conversion in the typed API ABI.
// Network wire encoding is owned by lunco-api-codec at the network boundary.

/// Resolve global entity IDs in typed command parameters before reflection.
///
/// This is the local inbound path (API dispatcher, script commands): every
/// entity field, `#[sync_local]` included, names a local entity by its global ID.
pub fn resolve_command_ids_value(
    value: &mut ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
    entities: &ApiEntityRegistry,
) -> Result<(), String> {
    convert_value_node(
        value,
        type_id,
        reg,
        entities,
        EntityIdDirection::Resolve,
        false,
    )
}

/// Resolve a command received from a peer. A `#[sync_local]` field never carries
/// the sender's local identity over the wire, so it resolves to
/// `Entity::PLACEHOLDER`; its owner handles peer-origin commands without it.
pub fn resolve_peer_command_ids_value(
    value: &mut ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
    entities: &ApiEntityRegistry,
) -> Result<(), String> {
    convert_value_node(
        value,
        type_id,
        reg,
        entities,
        EntityIdDirection::ResolvePeer,
        false,
    )
}

/// Convert local entity identities to global IDs before a command is sent to peers.
pub fn globalize_command_ids_value(
    value: &mut ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
    entities: &ApiEntityRegistry,
) -> Result<(), String> {
    convert_value_node(
        value,
        type_id,
        reg,
        entities,
        EntityIdDirection::Globalize,
        false,
    )
}

/// Return distinct authorization identities in their first reflected occurrence
/// order. The command owner validates individual operations on each identity.
pub fn authz_target_gids_value(
    params: &ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
) -> Result<Vec<u64>, String> {
    let mut targets = Vec::new();
    collect_authz_targets(params, type_id, reg, &mut targets)?;
    let mut unique = std::collections::HashSet::with_capacity(targets.len());
    targets.retain(|target| unique.insert(*target));
    Ok(targets)
}

fn collect_authz_targets(
    value: &ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
    targets: &mut Vec<u64>,
) -> Result<(), String> {
    use bevy::reflect::TypeInfo;

    let Some(type_info) = reg.get_type_info(type_id) else {
        return Ok(());
    };
    match type_info {
        TypeInfo::Struct(info) => {
            for index in 0..info.field_len() {
                let Some(field) = info.field_at(index) else {
                    continue;
                };
                let Some(field_value) = value.get(field.name()) else {
                    if field.has_attribute::<lunco_core::AuthzTarget>() {
                        if matches!(reg.get_type_info(field.type_id()), Some(TypeInfo::Enum(enum_info)) if enum_info.variant("None").is_some())
                        {
                            continue;
                        }
                        return Err(format!(
                            "authorization target field '{}' is missing",
                            field.name()
                        ));
                    }
                    continue;
                };
                if field.has_attribute::<lunco_core::AuthzTarget>() {
                    collect_authz_target_values(
                        field_value,
                        field.type_id(),
                        reg,
                        field.name(),
                        targets,
                    )?;
                } else {
                    collect_authz_targets(field_value, field.type_id(), reg, targets)?;
                }
            }
        }
        TypeInfo::List(info) => {
            let ApiValue::Array(values) = value else {
                return Err("authorization target list must be an array".to_owned());
            };
            let item_type_id = info.item_ty().id();
            for item in values {
                collect_authz_targets(item, item_type_id, reg, targets)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn collect_authz_target_values(
    value: &ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
    field_name: &str,
    targets: &mut Vec<u64>,
) -> Result<(), String> {
    use bevy::reflect::TypeInfo;
    let Some(type_info) = reg.get_type_info(type_id) else {
        return Err(format!(
            "authorization target field '{field_name}' has no reflected type"
        ));
    };
    match type_info {
        TypeInfo::List(_info) => {
            let ApiValue::Array(values) = value else {
                return Err(format!(
                    "authorization target field '{field_name}' must be an array"
                ));
            };
            for value in values {
                targets.push(api_value_u64(value).ok_or_else(|| {
                    format!("authorization target field '{field_name}' must contain unsigned IDs")
                })?);
            }
            if values.is_empty() {
                return Err(format!(
                    "authorization target field '{field_name}' must not be empty"
                ));
            }
        }
        TypeInfo::Enum(info) if info.variant("None").is_some() => {
            if matches!(value, ApiValue::Unit) {
                return Ok(());
            }
            targets.push(api_value_u64(value).ok_or_else(|| {
                format!("authorization target field '{field_name}' must contain an unsigned ID")
            })?);
        }
        _ => targets.push(api_value_u64(value).ok_or_else(|| {
            format!("authorization target field '{field_name}' must be an unsigned ID")
        })?),
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum EntityIdDirection {
    Resolve,
    ResolvePeer,
    Globalize,
}

fn api_value_u64(value: &ApiValue) -> Option<u64> {
    match value {
        ApiValue::Int(value) => u64::try_from(*value).ok(),
        ApiValue::UInt(value) => Some(*value),
        _ => None,
    }
}

fn convert_value_node(
    value: &mut ApiValue,
    type_id: std::any::TypeId,
    reg: &bevy::reflect::TypeRegistry,
    entities: &ApiEntityRegistry,
    direction: EntityIdDirection,
    sync_local: bool,
) -> Result<(), String> {
    use bevy::reflect::{TypeInfo, enums::VariantInfo};
    use std::any::TypeId;

    if type_id == TypeId::of::<Entity>() {
        match direction {
            EntityIdDirection::Resolve | EntityIdDirection::ResolvePeer => {
                let gid = api_value_u64(value)
                    .ok_or_else(|| "entity reference must be an unsigned global ID".to_owned())?;
                if sync_local && matches!(direction, EntityIdDirection::ResolvePeer) {
                    *value = api_value_from_u64(Entity::PLACEHOLDER.to_bits());
                } else {
                    let entity = entities
                        .resolve(&lunco_core::GlobalEntityId::from_raw(gid))
                        .ok_or_else(|| format!("unknown global entity ID {gid}"))?;
                    *value = api_value_from_u64(entity.to_bits());
                }
            }
            EntityIdDirection::Globalize if sync_local => {
                *value = api_value_from_u64(Entity::PLACEHOLDER.to_bits());
            }
            EntityIdDirection::Globalize => {
                let bits = api_value_u64(value).ok_or_else(|| {
                    "entity reference must contain unsigned entity bits".to_owned()
                })?;
                let entity = Entity::try_from_bits(bits)
                    .ok_or_else(|| format!("invalid local entity bits {bits}"))?;
                let gid = entities
                    .api_id_for(entity)
                    .ok_or_else(|| format!("entity {entity:?} has no global identity"))?;
                *value = api_value_from_u64(gid.get());
            }
        }
        return Ok(());
    }

    let Some(info) = reg.get_type_info(type_id) else {
        return Ok(());
    };
    match info {
        TypeInfo::Struct(struct_info) => {
            let ApiValue::Map(entries) = value else {
                return Ok(());
            };
            // A registered serde adapter owns its wire shape. Ordinary
            // reflected structures retain strict field-name validation while
            // the command's serde constructor applies documented defaults.
            if !reg.get(type_id).is_some_and(|registration| {
                registration
                    .data::<bevy::reflect::ReflectDeserialize>()
                    .is_some()
            }) {
                for (name, _) in entries.iter() {
                    if struct_info.field(name).is_none() {
                        return Err(format!(
                            "unknown field '{name}' in {}",
                            struct_info.type_path()
                        ));
                    }
                }
            }
            for index in 0..struct_info.field_len() {
                let Some(field) = struct_info.field_at(index) else {
                    continue;
                };
                if let Some((_, child)) = entries.iter_mut().find(|(name, _)| name == field.name())
                {
                    convert_value_node(
                        child,
                        field.type_id(),
                        reg,
                        entities,
                        direction,
                        field.has_attribute::<lunco_core::SyncLocal>(),
                    )?;
                }
            }
        }
        TypeInfo::TupleStruct(tuple_info) => match value {
            ApiValue::Array(values) => {
                for index in 0..tuple_info.field_len() {
                    if let (Some(field), Some(child)) =
                        (tuple_info.field_at(index), values.get_mut(index))
                    {
                        convert_value_node(
                            child,
                            field.type_id(),
                            reg,
                            entities,
                            direction,
                            false,
                        )?;
                    }
                }
            }
            child if tuple_info.field_len() == 1 => {
                if let Some(field) = tuple_info.field_at(0) {
                    convert_value_node(child, field.type_id(), reg, entities, direction, false)?;
                }
            }
            _ => {}
        },
        TypeInfo::Tuple(tuple_info) => {
            if let ApiValue::Array(values) = value {
                for index in 0..tuple_info.field_len() {
                    if let (Some(field), Some(child)) =
                        (tuple_info.field_at(index), values.get_mut(index))
                    {
                        convert_value_node(
                            child,
                            field.type_id(),
                            reg,
                            entities,
                            direction,
                            false,
                        )?;
                    }
                }
            }
        }
        TypeInfo::List(list_info) => {
            if let ApiValue::Array(values) = value {
                for child in values {
                    convert_value_node(
                        child,
                        list_info.item_ty().id(),
                        reg,
                        entities,
                        direction,
                        false,
                    )?;
                }
            }
        }
        TypeInfo::Array(array_info) => {
            if let ApiValue::Array(values) = value {
                for child in values {
                    convert_value_node(
                        child,
                        array_info.item_ty().id(),
                        reg,
                        entities,
                        direction,
                        false,
                    )?;
                }
            }
        }
        TypeInfo::Map(map_info) => match value {
            ApiValue::Map(entries) => {
                for (_, child) in entries {
                    convert_value_node(
                        child,
                        map_info.value_ty().id(),
                        reg,
                        entities,
                        direction,
                        false,
                    )?;
                }
            }
            ApiValue::Array(entries) => {
                for pair in entries {
                    if let ApiValue::Array(pair) = pair {
                        if let Some(child) = pair.get_mut(1) {
                            convert_value_node(
                                child,
                                map_info.value_ty().id(),
                                reg,
                                entities,
                                direction,
                                false,
                            )?;
                        }
                    }
                }
            }
            _ => {}
        },
        TypeInfo::Enum(enum_info)
            if enum_info.variant("Some").is_some() && enum_info.variant("None").is_some() =>
        {
            if !matches!(value, ApiValue::Unit) {
                if let Some(VariantInfo::Tuple(some)) = enum_info.variant("Some") {
                    if let Some(field) = some.field_at(0) {
                        convert_value_node(
                            value,
                            field.type_id(),
                            reg,
                            entities,
                            direction,
                            sync_local,
                        )?;
                    }
                }
            }
        }
        TypeInfo::Enum(enum_info) => match value {
            ApiValue::Map(entries) if entries.len() == 1 => {
                let (variant_name, payload) = &mut entries[0];
                let Some(variant) = enum_info.variant(variant_name) else {
                    return Ok(());
                };
                match variant {
                    VariantInfo::Struct(struct_info) => {
                        if let ApiValue::Map(fields) = payload {
                            if !reg.get(type_id).is_some_and(|registration| {
                                registration
                                    .data::<bevy::reflect::ReflectDeserialize>()
                                    .is_some()
                            }) {
                                for (name, _) in fields.iter() {
                                    if struct_info.field(name).is_none() {
                                        return Err(format!(
                                            "unknown field '{name}' in variant {variant_name}"
                                        ));
                                    }
                                }
                            }
                            for index in 0..struct_info.field_len() {
                                if let Some(field) = struct_info.field_at(index) {
                                    if let Some((_, child)) =
                                        fields.iter_mut().find(|(name, _)| name == field.name())
                                    {
                                        convert_value_node(
                                            child,
                                            field.type_id(),
                                            reg,
                                            entities,
                                            direction,
                                            field.has_attribute::<lunco_core::SyncLocal>(),
                                        )?;
                                    }
                                }
                            }
                        }
                    }
                    VariantInfo::Tuple(tuple_info) if tuple_info.field_len() == 1 => {
                        if let Some(field) = tuple_info.field_at(0) {
                            convert_value_node(
                                payload,
                                field.type_id(),
                                reg,
                                entities,
                                direction,
                                sync_local,
                            )?;
                        }
                    }
                    VariantInfo::Tuple(tuple_info) => {
                        if let ApiValue::Array(values) = payload {
                            for index in 0..tuple_info.field_len() {
                                if let (Some(field), Some(child)) =
                                    (tuple_info.field_at(index), values.get_mut(index))
                                {
                                    convert_value_node(
                                        child,
                                        field.type_id(),
                                        reg,
                                        entities,
                                        direction,
                                        field.has_attribute::<lunco_core::SyncLocal>(),
                                    )?;
                                }
                            }
                        }
                    }
                    VariantInfo::Unit(_) => {}
                }
            }
            ApiValue::Unit | ApiValue::Str(_) => {}
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

/// Execute a single API request against the ECS world.
/// Returns `None` when the response is deferred — see [`DeferredCommands`].
fn execute_request(
    request: &ApiRequest,
    commands: &mut Commands,
    id_counter: &mut ApiIdCounter,
    registry: &ApiEntityRegistry,
    query_registry: &ApiQueryRegistry,
    visibility: &ApiVisibility,
    hooks: &lunco_hooks::HookRegistry,
    type_registry: &TypeRegistry,
    subscriptions: &mut TelemetrySubscriptions,
    q_meta: &Query<(
        Option<&Name>,
        Option<&lunco_core::markers::Callsign>,
        Option<&lunco_core::CatalogEntryId>,
        Has<lunco_control_core::ControlBinding>,
        Option<&CelestialBody>,
        Option<&lunco_core::UsdPrimKind>,
    )>,
    route: Option<&crate::route::CommandRoute>,
    correlation_id: u64,
) -> Option<ApiResponse> {
    match request {
        ApiRequest::ExecuteCommand { command, params } => {
            // Visibility gate — commands marked hidden in `ApiVisibility`
            // are reachable inside the app (GUI, observers, tests) but
            // invisible to external callers. Reject with the same
            // `CommandNotFound` an unknown name produces, so the
            // external surface looks identical to "this command does
            // not exist on this binary."
            if visibility.is_hidden(command) {
                return Some(ApiResponse::error(
                    ApiErrorCode::CommandNotFound,
                    format!("Command '{}' not found or not API-accessible", command),
                ));
            }

            // Reflected commands own the public mutation namespace. The read
            // provider namespace is consulted only when no reflected command
            // owns the name, so a future command cannot be silently shadowed
            // by a provider registered earlier. Ambiguous reflected names are
            // hard failures, never query fallbacks.
            let registration = match find_api_command(type_registry, command, Some(visibility)) {
                Ok(registration) => Some(registration),
                Err(ApiCommandLookupError::NotFound)
                | Err(ApiCommandLookupError::NotApiCommand) => None,
                Err(error @ ApiCommandLookupError::Ambiguous)
                | Err(error @ ApiCommandLookupError::Hidden) => {
                    return Some(ApiResponse::error(
                        ApiErrorCode::CommandNotFound,
                        error.message(command),
                    ));
                }
            };
            // A window-owned command this World has no type for is still a
            // command: the dispatcher routes it, and the window validates it.
            let is_public_command = registration.is_some()
                || route.is_some_and(|route| route.routes_window_command(command));

            // Query registry — read-only endpoints that return data. Domain
            // crates register providers via `ApiQueryRegistry::register`. The
            // provider runs deferred via `commands.queue`; the response is
            // fired back via `ApiResponseEvent`
            // when the queue flushes.
            if !is_public_command {
                // A query the other World serves crosses the route and is
                // answered on this request's correlation.
                let provider_owner = query_registry.get(command).map(|provider| provider.owner());
                match route.map_or(Ok(false), |route| {
                    route.routes_query(command, provider_owner)
                }) {
                    Err(message) => {
                        return Some(ApiResponse::error(ApiErrorCode::CommandRejected, message));
                    }
                    Ok(true) => {
                        let name = command.clone();
                        let typed_params = params.clone();
                        commands.queue(move |world: &mut World| {
                            crate::route::route_query(
                                world,
                                &name,
                                typed_params,
                                crate::route::QueryCaller::Transport(correlation_id),
                            );
                        });
                        return None;
                    }
                    Ok(false) => {}
                }
                if let Some(provider) = query_registry.get(command) {
                    let typed_params = params.clone();
                    commands.queue(move |world: &mut World| {
                        let response =
                            execute_query_response(provider.as_ref(), world, &typed_params);
                        world.commands().trigger(ApiResponseEvent {
                            response,
                            correlation_id,
                        });
                    });
                    return None; // response deferred
                }
            }

            if !is_public_command {
                return Some(ApiResponse::error(
                    ApiErrorCode::CommandNotFound,
                    format!("Command '{}' not found or not API-accessible", command),
                ));
            }

            let typed_params = params.clone();

            // Validate the params synchronously, here, while the registry is in
            // hand. A typo'd param must be rejected at the request boundary,
            // rather than being dropped later by the reflected dispatcher. This
            // gate also applies to deferred commands: deferral is a response
            // timing policy, not a different command contract.
            //
            // The dispatcher still re-validates (it must: `ApiCommandEvent` can
            // be triggered in-process too), so this is a gate, not the only
            // check.
            if let Some(registration) = registration {
                if let Err(msg) = validate_command_params_value(
                    command,
                    &typed_params,
                    registration,
                    type_registry,
                    registry,
                ) {
                    return Some(ApiResponse::error(ApiErrorCode::DeserializationError, msg));
                }
            }

            // Trigger as ApiCommandEvent — handled by api_command_dispatcher.
            // The dispatcher sends the command's Ack.data after the typed
            // handler runs, so the transport and in-process callers use the
            // same result-producing path.
            let command_id = id_counter.next_id();
            commands.trigger(ApiCommandEvent {
                command: command.clone(),
                params: typed_params,
                id: command_id,
                correlation_id: Some(correlation_id),
                origin: Some(lunco_core::CommandOrigin::ApiTransport),
            });

            None
        }
        ApiRequest::ListEntities => {
            let entities: Vec<ApiValue> = registry
                .entities_by_identity()
                .into_iter()
                .map(|(api_id, entity)| {
                    let (name, callsign, catalog_id, accepts_commands, body, usd_kind) = q_meta
                        .get(entity)
                        .unwrap_or((None, None, None, false, None, None));
                    let kind = usd_kind.map(|kind| kind.0.as_str()).unwrap_or("untyped");
                    ApiValue::map([
                        ("api_id", api_value_from_u64(api_id.get())),
                        (
                            "name",
                            ApiValue::str(lunco_core::entity_display_name(
                                name, callsign, catalog_id,
                            )),
                        ),
                        ("type", ApiValue::str(kind)),
                        ("control_bound", ApiValue::Bool(accepts_commands)),
                        ("celestial_body", ApiValue::Bool(body.is_some())),
                    ])
                })
                .collect();
            let count = api_value_from_u64(entities.len() as u64);
            Some(ApiResponse::ok(ApiValue::map([
                ("entities", ApiValue::Array(entities)),
                ("count", count),
            ])))
        }
        ApiRequest::DiscoverSchema => {
            let mut cmds = discover_commands(type_registry, Some(visibility));
            let mut queries = discover_queries(Some(query_registry));
            // A two-World host lists the window World's contracts too: they
            // are called through this API and routed to it.
            if let Some((window_cmds, window_queries)) =
                route.and_then(crate::route::CommandRoute::window_schema)
            {
                cmds.extend(window_cmds.iter().cloned());
                cmds.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                cmds.dedup_by(|a, b| a.name == b.name);
                queries.extend(window_queries.iter().cloned());
                queries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                queries.dedup_by(|a, b| a.name == b.name);
            }
            match api_value_from_serializable(&ApiSchema {
                commands: cmds,
                queries,
                hooks: discover_hooks(hooks),
            }) {
                Ok(schema) => Some(ApiResponse::ok(schema)),
                Err(error) => Some(ApiResponse::error(
                    ApiErrorCode::InternalError,
                    format!("API schema could not be represented as typed values: {error}"),
                )),
            }
        }
        ApiRequest::SubscribeTelemetry { filter } => {
            // Register the subscription so the telemetry observers actually
            // stream matching events (incl. script `emit()`s) back to this
            // client. Previously a no-op that lied "Subscription created".
            let id = subscriptions.subscribe(filter.clone());
            Some(ApiResponse::ok(api_value!({
                "subscription_id": api_value_from_u64(id)
            })))
        }
        ApiRequest::UnsubscribeTelemetry { id } => {
            // `unsubscribe` has existed since the beginning with NOTHING able to call
            // it — subscriptions leaked for the life of the process, and a client that
            // reconnected piled up a new one every time.
            subscriptions.unsubscribe(*id);
            Some(ApiResponse::ok(api_value!({
                "unsubscribed": api_value_from_u64(*id)
            })))
        }
    }
}

/// Transport requests whose command its owner still finishes: command id to
/// the request's correlation id.
#[derive(Resource, Default)]
struct HeldCommandReplies(HashMap<u64, u64>);

/// Answer a finished command now. A command its owner left
/// [`Pending`](lunco_core::CommandOutcome::Pending) keeps its request until
/// [`answer_held_commands`] sees the terminal outcome.
fn answer_or_hold(world: &mut World, correlation_id: Option<u64>, id: u64) {
    let pending = matches!(
        world.resource::<lunco_core::CommandResults>().get(id),
        Some(lunco_core::CommandOutcome::Pending)
    );
    match correlation_id {
        Some(correlation_id) if pending => {
            world
                .resource_mut::<HeldCommandReplies>()
                .0
                .insert(id, correlation_id);
        }
        _ => emit_command_response(world, correlation_id, id),
    }
}

/// Answer the held requests whose command reached its terminal outcome. An
/// outcome the bounded result store dropped is reported as lost.
fn answer_held_commands(world: &mut World) {
    if world.resource::<HeldCommandReplies>().0.is_empty() {
        return;
    }
    let results = world.resource::<lunco_core::CommandResults>();
    let settled: Vec<(u64, u64, bool)> = world
        .resource::<HeldCommandReplies>()
        .0
        .iter()
        .filter_map(|(&id, &correlation_id)| match results.get(id) {
            Some(lunco_core::CommandOutcome::Pending) => None,
            outcome => Some((id, correlation_id, outcome.is_some())),
        })
        .collect();
    for (id, correlation_id, retained) in settled {
        world.resource_mut::<HeldCommandReplies>().0.remove(&id);
        if retained {
            emit_command_response(world, Some(correlation_id), id);
        } else {
            world.commands().trigger(ApiResponseEvent {
                response: ApiResponse::error(
                    ApiErrorCode::InternalError,
                    "The command's result was dropped before it finished.",
                ),
                correlation_id,
            });
        }
    }
    world.flush();
}

/// Answer a deferred command's waiting request once its owner has recorded
/// the terminal outcome, through the same mapper as ordinary dispatch.
fn answer_settled_command(settled: On<CommandSettled>, mut commands: Commands) {
    let CommandSettled {
        command_id,
        correlation_id,
    } = *settled.event();
    commands.queue(move |world: &mut World| {
        emit_command_response(world, correlation_id, command_id);
    });
}

/// Plugin that registers the API executor observer.
pub struct ApiExecutorPlugin;

impl Plugin for ApiExecutorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_hooks::HookRegistry>();
        // Session commands (`Ping`) — registered with the command CORE, so any
        // host that can receive a command can answer a readiness probe.
        crate::session::register_all_commands(app);
        crate::queries::install_schedule_inventory(app);
        app.init_resource::<crate::session::InteractiveExitHandler>();
        app.init_resource::<ApiIdCounter>()
            // Command-result store + active-id scope. Also init'd by
            // lunco-core; idempotent, kept here so the API plugin is
            // self-contained (the executor reads CommandResults as a Res).
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            // The request observer takes `ResMut<TelemetrySubscriptions>` to
            // wire `SubscribeTelemetry`. Init here too (idempotent with
            // ApiTelemetryPlugin) so the executor is self-contained even when
            // the telemetry plugin isn't added.
            .init_resource::<TelemetrySubscriptions>()
            .add_observer(api_request_observer)
            .add_observer(api_command_dispatcher);

        // Deferred-command plumbing. Which commands are deferred is not decided here — a crate
        // that owns one calls `register_deferred_command::<T>()`.
        app.init_resource::<DeferredCommands>()
            .init_resource::<PendingApiRequest>()
            .init_resource::<HeldCommandReplies>()
            .add_systems(Last, answer_held_commands)
            .add_observer(answer_settled_command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_command_contracts::{Ack, OpId};
    use lunco_core::{
        ActiveCommandId, Command, CommandOrigin, CommandOutcome, CommandResults,
        DeferredCommandAppExt, on_command,
    };

    #[test]
    fn internal_command_id_generation() {
        let mut counter = ApiIdCounter::default();
        assert_eq!(counter.next_id(), 1);
        assert_eq!(counter.next_id(), 2);
        assert_eq!(counter.next_id(), 3);
    }

    #[test]
    fn typed_command_context_isolated_and_restored() {
        #[derive(Event)]
        struct Capture;
        #[derive(Resource, Default)]
        struct Seen(Vec<(Option<u64>, u64)>);
        let mut app = App::new();
        app.init_resource::<Seen>().add_observer(
            |_: On<Capture>,
             active: Res<ActiveCommandId>,
             pending: Res<PendingApiRequest>,
             mut seen: ResMut<Seen>| {
                seen.0.push((active.get(), pending.correlation_id));
            },
        );
        let mut outer = ActiveCommandId::default();
        outer.set(Some(41));
        app.insert_resource(outer)
            .insert_resource(PendingApiRequest { correlation_id: 99 });
        let mut inner = ActiveCommandId::default();
        inner.set(Some(42));
        trigger_command_with_context(app.world_mut(), Capture, inner.clone(), None);
        trigger_command_with_context(app.world_mut(), Capture, inner, Some(100));
        assert_eq!(
            app.world().resource::<Seen>().0,
            [(Some(42), 0), (Some(42), 100)]
        );
        assert_eq!(app.world().resource::<ActiveCommandId>().get(), Some(41));
        assert_eq!(
            app.world().resource::<PendingApiRequest>().correlation_id,
            99
        );
        #[derive(Event)]
        struct QueueCapture;
        app.add_observer(|_: On<QueueCapture>, mut commands: Commands| {
            commands.trigger(Capture);
        });
        trigger_command_with_context(
            app.world_mut(),
            QueueCapture,
            ActiveCommandId::default(),
            None,
        );
        app.world_mut().flush();
        assert_eq!(
            app.world().resource::<Seen>().0.last(),
            Some(&(Some(41), 99)),
            "queued observers retain access to mandatory context resources after scope restoration"
        );
    }

    // A result-reporting command fixture: `Ok` → Succeeded, `Err` → Failed. It is a
    // REAL command (same `#[Command]` + `#[on_command]` + `register_commands!` path
    // as production verbs) rather than a mock, because what it exercises is the
    // executor's own reflection dispatch — a hand-rolled stand-in would prove the
    // stand-in works, not the dispatcher. Confined to `#[cfg(test)]`, so it never
    // reaches a real App's registry.
    #[Command(default, window)]
    struct TestEcho {
        pub fail: bool,
    }

    #[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
    enum NestedCommandOperation {
        Add {
            path: String,
            #[serde(default)]
            reference: Option<String>,
        },
    }

    #[Command(default, window)]
    struct TestNestedCommand {
        pub operations: Vec<NestedCommandOperation>,
    }

    #[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
    #[reflect(Serialize, Deserialize)]
    #[serde(tag = "kind")]
    enum NumericGraphic {
        Text { font_size: f32 },
    }

    #[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
    #[reflect(opaque)]
    struct NumericOpaque {
        value: f32,
    }

    #[Command(window)]
    struct TestNumericCommand {
        pub x: f32,
        pub graphics: Vec<NumericGraphic>,
        pub position: Vec3,
        pub opaque: NumericOpaque,
    }

    #[derive(Reflect)]
    #[reflect(from_reflect = false)]
    struct NoConstructor {
        pub fail: bool,
    }

    #[on_command(TestEcho)]
    fn on_test_echo(trigger: On<TestEcho>) -> Result<Ack, String> {
        if cmd.fail {
            Err("boom".into())
        } else {
            Ok(Ack::with_data(
                OpId::new(),
                lunco_api_core::api_value!({ "answer": 42 }),
            ))
        }
    }

    #[test]
    fn deferred_admission_scopes_correlations_and_answers_failures() {
        use std::sync::{Arc, Mutex};

        let mut app = App::new();
        app.add_plugins(ApiExecutorPlugin)
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<ApiQueryRegistry>()
            .init_resource::<ApiVisibility>()
            .init_resource::<DeferredAdmissions>()
            .register_deferred_command::<TestDeferred>()
            .register_deferred_command::<TestImmediateDeferred>();
        __register_on_test_deferred(&mut app);
        __register_on_test_immediate_deferred(&mut app);
        let responses = Arc::new(Mutex::new(Vec::<(u64, ApiResponse)>::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<ApiResponseEvent>| {
            sink.lock()
                .unwrap()
                .push((trigger.correlation_id, trigger.response.clone()));
        });
        for (correlation_id, fail) in [(41, false), (42, true)] {
            app.world_mut().commands().trigger(ApiRequestEvent {
                request: ApiRequest::ExecuteCommand {
                    command: "TestDeferred".into(),
                    params: api_value!({"fail": fail}),
                },
                correlation_id,
            });
        }
        app.world_mut().flush();
        let admissions = &app.world().resource::<DeferredAdmissions>().0;
        assert_eq!(
            admissions.iter().map(|(_, cid)| *cid).collect::<Vec<_>>(),
            [41, 42]
        );
        let first = admissions[0].0;
        assert_eq!(
            app.world().resource::<PendingApiRequest>().correlation_id,
            0
        );
        assert!(matches!(
            responses.lock().unwrap().as_slice(),
            [(42, ApiResponse::Error { .. })]
        ));
        finish_command_result(
            app.world_mut(),
            Some(first),
            Some(41),
            Ok(Ack::with_data(OpId::new(), api_value!({"answer": 42}))),
            ApiErrorCode::InternalError,
        );
        app.world_mut().flush();
        {
            let collected = responses.lock().unwrap();
            assert!(matches!(
                collected.as_slice(),
                [
                    (42, ApiResponse::Error { .. }),
                    (41, ApiResponse::Ok { .. })
                ]
            ));
        }
        app.world_mut().trigger(ApiRequestEvent {
            request: ApiRequest::ExecuteCommand {
                command: "TestImmediateDeferred".into(),
                params: api_value!({}),
            },
            correlation_id: 43,
        });
        app.world_mut().flush();
        assert_eq!(
            responses
                .lock()
                .unwrap()
                .iter()
                .filter(|(cid, _)| *cid == 43)
                .count(),
            1
        );
    }

    #[derive(Resource, Default)]
    struct DeferredAdmissions(Vec<(u64, u64)>);

    #[Command(default, window)]
    struct TestDeferred {
        fail: bool,
    }

    #[Command(default, window)]
    struct TestImmediateDeferred {}

    #[on_command(TestImmediateDeferred)]
    fn on_test_immediate_deferred(
        _: On<TestImmediateDeferred>,
        active: Res<ActiveCommandId>,
        pending: Res<PendingApiRequest>,
        mut commands: Commands,
    ) {
        let id = active.get();
        let cid = pending.correlation_id;
        commands.queue(move |world: &mut World| {
            finish_command_result(
                world,
                id,
                Some(cid),
                Err("completed immediately".into()),
                ApiErrorCode::CommandRejected,
            );
        });
    }

    #[on_command(TestDeferred)]
    fn on_test_deferred(
        trigger: On<TestDeferred>,
        active: Res<ActiveCommandId>,
        pending: Res<PendingApiRequest>,
        mut admissions: ResMut<DeferredAdmissions>,
    ) -> Result<Ack, String> {
        admissions.0.push((
            active.get().expect("admitted command id"),
            pending.correlation_id,
        ));
        if cmd.fail {
            Err("admission rejected".into())
        } else {
            Ok(Ack::new(OpId::new()))
        }
    }

    #[test]
    fn synchronous_command_data_uses_the_api_response_path() {
        use std::sync::{Arc, Mutex};

        let mut app = App::new();
        app.add_plugins(ApiExecutorPlugin)
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<ApiQueryRegistry>()
            .init_resource::<ApiVisibility>();
        __register_on_test_echo(&mut app);

        let responses = Arc::new(Mutex::new(Vec::<ApiResponse>::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<ApiResponseEvent>| {
            sink.lock().unwrap().push(trigger.event().response.clone());
        });
        let origins = Arc::new(Mutex::new(Vec::<Option<CommandOrigin>>::new()));
        let origin_sink = Arc::clone(&origins);
        app.add_observer(move |trigger: On<lunco_core::CommandOccurred>| {
            origin_sink.lock().unwrap().push(trigger.event().origin);
        });

        app.world_mut().trigger(ApiRequestEvent {
            request: ApiRequest::ExecuteCommand {
                command: "TestEcho".into(),
                params: api_value!({ "fail": false }),
            },
            correlation_id: 42,
        });
        app.world_mut().flush();

        let responses = responses.lock().unwrap();
        assert!(matches!(
            responses.as_slice(),
            [ApiResponse::Ok {
                data: Some(data)
            }] if data.get("answer").and_then(ApiValue::as_i64) == Some(42)
        ));
        assert_eq!(
            origins.lock().unwrap().as_slice(),
            &[Some(CommandOrigin::ApiTransport)]
        );
    }

    #[Command(default, window)]
    struct TestLater {}

    #[on_command(TestLater)]
    fn on_test_later(_: On<TestLater>) -> Result<CommandOutcome, String> {
        Ok(CommandOutcome::Pending)
    }

    #[test]
    fn a_pending_command_answers_with_its_terminal_result() {
        use std::sync::{Arc, Mutex};

        let mut app = App::new();
        app.add_plugins(ApiExecutorPlugin)
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<ApiQueryRegistry>()
            .init_resource::<ApiVisibility>();
        __register_on_test_later(&mut app);
        let responses = Arc::new(Mutex::new(Vec::<(u64, ApiResponse)>::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<ApiResponseEvent>| {
            let event = trigger.event();
            sink.lock()
                .unwrap()
                .push((event.correlation_id, event.response.clone()));
        });
        for correlation_id in [7, 8] {
            app.world_mut().trigger(ApiRequestEvent {
                request: ApiRequest::ExecuteCommand {
                    command: "TestLater".into(),
                    params: api_value!({}),
                },
                correlation_id,
            });
            app.world_mut().flush();
        }
        app.update();
        assert!(responses.lock().unwrap().is_empty());

        let ids: HashMap<u64, u64> = app
            .world()
            .resource::<HeldCommandReplies>()
            .0
            .iter()
            .map(|(&id, &correlation_id)| (correlation_id, id))
            .collect();
        let mut results = app.world_mut().resource_mut::<CommandResults>();
        results.record(
            ids[&7],
            Ok(Ack::with_data(OpId::new(), api_value!({ "answer": 1 }))),
        );
        results.record(ids[&8], Err("disk full".into()));
        app.update();
        app.update();
        let mut responses = responses.lock().unwrap().clone();
        responses.sort_by_key(|(correlation_id, _)| *correlation_id);
        assert!(matches!(
            responses.as_slice(),
            [
                (7, ApiResponse::Ok { data: Some(data) }),
                (8, ApiResponse::Error { message, .. }),
            ] if data.get("answer").and_then(ApiValue::as_i64) == Some(1)
                && message == "disk full"
        ));
    }

    #[test]
    fn execute_command_reads_generation_scoped_document_diagnostics() {
        use std::sync::{Arc, Mutex};

        let mut app = App::new();
        app.add_plugins((ApiExecutorPlugin, crate::queries::ApiQueryRegistryPlugin))
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<ApiVisibility>();
        let doc_id = lunco_doc::DocumentId::new(42);
        app.world_mut()
            .resource_mut::<lunco_doc_bevy::DocumentDiagnostics>()
            .set_error(
                doc_id,
                vec![
                    lunco_doc::Diagnostic::error(
                        "Why simulation did not start: `network.pressure` is unmatched",
                        Some(2),
                        Some(5),
                    )
                    .with_domain("modelica")
                    .with_source("rumoca-compiler")
                    .with_code("underdetermined")
                    .with_uri("untitled://probe.mo")
                    .with_suggestion("Add an independent equation"),
                ],
            );
        app.world_mut()
            .resource_mut::<lunco_doc_bevy::DocumentDiagnostics>()
            .set_source_report(
                doc_id,
                lunco_doc::DiagnosticSourceReport {
                    id: "modelica.rumoca-lint".to_owned(),
                    domain: "modelica".to_owned(),
                    generation: 7,
                    revision: Some(3),
                    state: lunco_doc::DiagnosticSourceState::Ready,
                    message: None,
                    diagnostics: vec![
                        lunco_doc::Diagnostic::warning(
                            "Add an independent equation",
                            Some(4),
                            Some(3),
                        )
                        .with_domain("modelica")
                        .with_source("rumoca-linter")
                        .with_code("naming-convention")
                        .with_uri("untitled://probe.mo")
                        .with_suggestion("Add a constraint for the unmatched unknown"),
                    ],
                },
            );

        let responses = Arc::new(Mutex::new(Vec::<ApiResponse>::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<ApiResponseEvent>| {
            sink.lock().unwrap().push(trigger.event().response.clone());
        });
        app.world_mut().trigger(ApiRequestEvent {
            request: ApiRequest::ExecuteCommand {
                command: "GetDiagnostics".to_owned(),
                params: api_value!({ "doc_id": 42 }),
            },
            correlation_id: 84,
        });
        app.world_mut().flush();

        let responses = responses.lock().unwrap();
        let [ApiResponse::Ok { data: Some(report) }] = responses.as_slice() else {
            panic!("GetDiagnostics did not return one successful query response: {responses:?}");
        };
        assert_eq!(report.get("generation").and_then(ApiValue::as_u64), Some(7));
        assert_eq!(report.get("complete"), Some(&ApiValue::Bool(true)));
        assert_eq!(
            report.get("state").and_then(ApiValue::as_str),
            Some("error")
        );
        assert_eq!(report.get("errors").and_then(ApiValue::as_u64), Some(1));
        assert_eq!(report.get("warnings").and_then(ApiValue::as_u64), Some(1));
        let Some(ApiValue::Array(diagnostics)) = report.get("diagnostics") else {
            panic!("diagnostics field is not an array");
        };
        assert_eq!(diagnostics.len(), 2);
        let compile = diagnostics
            .iter()
            .find(|diagnostic| {
                diagnostic.get("code").and_then(ApiValue::as_str) == Some("underdetermined")
            })
            .expect("compile explanation is retained as a structured diagnostic");
        assert_eq!(
            compile.get("domain").and_then(ApiValue::as_str),
            Some("modelica")
        );
        assert_eq!(
            compile.get("source").and_then(ApiValue::as_str),
            Some("rumoca-compiler")
        );
        assert_eq!(
            compile.get("message").and_then(ApiValue::as_str),
            Some("Why simulation did not start: `network.pressure` is unmatched")
        );
        assert_eq!(compile.get("line").and_then(ApiValue::as_u64), Some(2));
        assert_eq!(
            compile.get("suggestion").and_then(ApiValue::as_str),
            Some("Add an independent equation")
        );
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.get("source").and_then(ApiValue::as_str) == Some("rumoca-linter")
                && diagnostic.get("code").and_then(ApiValue::as_str) == Some("naming-convention")
                && diagnostic.get("suggestion").and_then(ApiValue::as_str)
                    == Some("Add a constraint for the unmatched unknown")
        }));
    }

    #[test]
    fn discover_schema_publishes_the_get_diagnostics_contract() {
        use std::sync::{Arc, Mutex};

        let mut app = App::new();
        app.add_plugins((ApiExecutorPlugin, crate::queries::ApiQueryRegistryPlugin))
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<ApiVisibility>();

        let responses = Arc::new(Mutex::new(Vec::<ApiResponse>::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<ApiResponseEvent>| {
            sink.lock().unwrap().push(trigger.event().response.clone());
        });
        app.world_mut().trigger(ApiRequestEvent {
            request: ApiRequest::DiscoverSchema,
            correlation_id: 85,
        });
        app.world_mut().flush();

        let responses = responses.lock().unwrap();
        let [ApiResponse::Ok { data: Some(schema) }] = responses.as_slice() else {
            panic!("DiscoverSchema did not return one successful response: {responses:?}");
        };
        let Some(ApiValue::Array(queries)) = schema.get("queries") else {
            panic!("DiscoverSchema omitted query contracts");
        };
        let query = queries
            .iter()
            .find(|query| query.get("name").and_then(ApiValue::as_str) == Some("GetDiagnostics"))
            .expect("GetDiagnostics is a discoverable query");
        let Some(ApiValue::Array(parameters)) = query.get("parameters") else {
            panic!("GetDiagnostics omitted its parameter schema");
        };
        assert_eq!(parameters.len(), 2);
        assert_eq!(
            parameters[0].get("name").and_then(ApiValue::as_str),
            Some("doc_id")
        );
        assert_eq!(
            parameters[1].get("name").and_then(ApiValue::as_str),
            Some("scope")
        );
        let Some(ApiValue::Array(alternatives)) = query.get("exactly_one_of") else {
            panic!("GetDiagnostics omitted its exactly-one-of parameter rule");
        };
        assert_eq!(alternatives.len(), 1);
        assert_eq!(
            alternatives[0],
            ApiValue::Array(vec![ApiValue::str("doc_id"), ApiValue::str("scope")])
        );
        assert!(
            query
                .get("response")
                .and_then(ApiValue::as_str)
                .is_some_and(|contract| contract.contains("diagnostics[]")
                    && contract.contains("suggestion"))
        );
    }

    #[test]
    fn deferred_command_result_records_and_emits_once() {
        use std::sync::{Arc, Mutex};

        let mut app = App::new();
        app.init_resource::<CommandResults>();

        let responses = Arc::new(Mutex::new(Vec::<ApiResponse>::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<ApiResponseEvent>| {
            sink.lock().unwrap().push(trigger.event().response.clone());
        });

        finish_command_result(
            app.world_mut(),
            Some(7),
            Some(42),
            Ok(Ack::with_data(
                OpId::new(),
                lunco_api_core::api_value!({ "answer": 42 }),
            )),
            ApiErrorCode::InternalError,
        );
        app.world_mut().flush();

        assert!(matches!(
            app.world().resource::<CommandResults>().get(7),
            Some(CommandOutcome::Succeeded(ack))
                if ack.data.as_ref().and_then(|data| data.get("answer")).and_then(ApiValue::as_i64) == Some(42)
        ));
        let responses = responses.lock().unwrap();
        assert!(matches!(
            responses.as_slice(),
            [ApiResponse::Ok {
                data: Some(data)
            }] if data.get("answer").and_then(ApiValue::as_i64) == Some(42)
        ));
    }

    #[test]
    fn result_handler_records_outcome_under_active_id() {
        let mut app = App::new();
        app.init_resource::<CommandResults>()
            .init_resource::<ActiveCommandId>();
        __register_on_test_echo(&mut app);

        // Success path, id scoped → recorded as Succeeded.
        app.world_mut()
            .resource_mut::<ActiveCommandId>()
            .set(Some(7));
        app.world_mut().trigger(TestEcho { fail: false });
        app.world_mut().resource_mut::<ActiveCommandId>().set(None);
        assert!(matches!(
            app.world().resource::<CommandResults>().get(7),
            Some(CommandOutcome::Succeeded(_))
        ));

        // Failure path → recorded as Failed (ran-and-errored, not Rejected).
        app.world_mut()
            .resource_mut::<ActiveCommandId>()
            .set(Some(8));
        app.world_mut().trigger(TestEcho { fail: true });
        app.world_mut().resource_mut::<ActiveCommandId>().set(None);
        assert!(matches!(
            app.world().resource::<CommandResults>().get(8),
            Some(CommandOutcome::Failed(_))
        ));

        // No active id (in-process trigger) → nothing recorded.
        app.world_mut().trigger(TestEcho { fail: false });
        assert!(app.world().resource::<CommandResults>().get(99).is_none());
    }

    // ── Params validation (a failed command must NOT report success) ──────
    //
    // The bug: the request path used to acknowledge before validating params;
    // the dispatcher then dropped malformed commands. These pin the
    // synchronous validation gate that replaced that ambiguity.

    fn test_registry() -> bevy::reflect::TypeRegistry {
        let mut reg = bevy::reflect::TypeRegistry::new();
        reg.register::<TestEcho>();
        reg
    }

    #[test]
    fn missing_constructor_fails_validation() {
        let mut reg = bevy::reflect::TypeRegistry::new();
        reg.register::<NoConstructor>();
        let registration = reg.get_with_short_type_path("NoConstructor").unwrap();
        let err = validate_command_params_value(
            "NoConstructor",
            &api_value!({ "fail": true }),
            registration,
            &reg,
            &ApiEntityRegistry::default(),
        )
        .expect_err("a reflected command without a constructor must be rejected");
        assert!(err.contains("not constructible"), "unexpected error: {err}");
    }

    #[test]
    fn valid_params_pass_validation() {
        let reg = test_registry();
        let registration = reg.get_with_short_type_path("TestEcho").unwrap();
        assert!(
            validate_command_params_value(
                "TestEcho",
                &api_value!({ "fail": true }),
                registration,
                &reg,
                &ApiEntityRegistry::default(),
            )
            .is_ok()
        );
    }

    #[test]
    fn absent_params_pass_validation() {
        // Unit-ish command with omitted params — no fields at all.
        // All fields default, so this is legitimately valid.
        let reg = test_registry();
        let registration = reg.get_with_short_type_path("TestEcho").unwrap();
        assert!(
            validate_command_params_value(
                "TestEcho",
                &ApiValue::Unit,
                registration,
                &reg,
                &ApiEntityRegistry::default(),
            )
            .is_ok()
        );
    }

    #[test]
    fn wrong_field_type_fails_validation() {
        let reg = test_registry();
        let registration = reg.get_with_short_type_path("TestEcho").unwrap();
        let err = validate_command_params_value(
            "TestEcho",
            &api_value!({ "fail": "not-a-bool" }),
            registration,
            &reg,
            &ApiEntityRegistry::default(),
        )
        .unwrap_err();
        assert!(err.contains("TestEcho"), "error names the command: {err}");
    }

    #[test]
    fn unknown_field_fails_validation() {
        // The headline case: a typo'd param name. This used to return 200 OK.
        let reg = test_registry();
        let registration = reg.get_with_short_type_path("TestEcho").unwrap();
        assert!(
            validate_command_params_value(
                "TestEcho",
                &api_value!({ "nope": true }),
                registration,
                &reg,
                &ApiEntityRegistry::default(),
            )
            .is_err()
        );
    }

    #[test]
    fn nested_command_params_preserve_supplied_values_and_reject_invalid_fields() {
        use serde::de::DeserializeSeed;
        let mut reg = TypeRegistry::new();
        reg.register::<TestNestedCommand>();
        let registration = reg.get_with_short_type_path("TestNestedCommand").unwrap();
        let params = |fields| {
            api_value!({ "operations": ApiValue::Array(vec![
            api_value!({ "Add": fields }),
        ]) })
        };
        let valid = params(api_value!({ "path": "/Probe" }));
        validate_command_params_value(
            "TestNestedCommand",
            &valid,
            registration,
            &reg,
            &ApiEntityRegistry::default(),
        )
        .unwrap();
        let reflected = bevy::reflect::serde::TypedReflectDeserializer::new(registration, &reg)
            .deserialize(ApiValueDeserializer::new(valid))
            .unwrap();
        let concrete = TestNestedCommand::from_reflect(reflected.as_ref()).unwrap();
        assert!(matches!(concrete.operations.as_slice(),
            [NestedCommandOperation::Add { path, reference: None }] if path == "/Probe"));

        for invalid in [
            params(api_value!({ "path": false })),
            params(api_value!({ "reference": "asset" })),
            params(api_value!({ "path": "/Probe", "typo": true })),
            api_value!({ "typo": ApiValue::Array(Vec::new()) }),
        ] {
            assert!(
                validate_command_params_value(
                    "TestNestedCommand",
                    &invalid,
                    registration,
                    &reg,
                    &ApiEntityRegistry::default(),
                )
                .is_err()
            );
        }
    }

    #[test]
    fn concrete_numeric_validation_covers_tagged_serde_and_opaque_vectors() {
        let mut reg = TypeRegistry::new();
        reg.register::<TestNumericCommand>();
        let registration = reg.get_with_short_type_path("TestNumericCommand").unwrap();
        let params = |x, font_size, position| {
            api_value!({
                "x": x,
                "graphics": ApiValue::Array(vec![api_value!({"kind": "Text", "font_size": font_size})]),
                "position": ApiValue::Array(vec![ApiValue::Float(position), ApiValue::Float(0.0), ApiValue::Float(0.0)]),
                "opaque": api_value!({"value": 1.0}),
            })
        };
        for (x, font, position) in [(1.0, 12.0, 0.0), (1e30, 1e30, 1e30)] {
            validate_command_params_value(
                "TestNumericCommand",
                &params(x, font, position),
                registration,
                &reg,
                &ApiEntityRegistry::default(),
            )
            .unwrap();
        }
        for (x, font, position) in [(1e300, 12.0, 0.0), (1.0, 1e300, 0.0), (1.0, 12.0, 1e300)] {
            assert!(
                validate_command_params_value(
                    "TestNumericCommand",
                    &params(x, font, position),
                    registration,
                    &reg,
                    &ApiEntityRegistry::default()
                )
                .is_err()
            );
        }
    }
}

#[cfg(test)]
mod id_codec_tests {
    use super::{
        authz_target_gids_value, globalize_command_ids_value, resolve_command_ids_value,
        resolve_peer_command_ids_value,
    };
    use crate::registry::ApiEntityRegistry;
    use bevy::prelude::*;
    use bevy::reflect::TypeRegistry;
    use lunco_api_core::{ApiValue, api_value_from_u64};
    use lunco_core::GlobalEntityId;
    use std::any::TypeId;

    // Test command shapes. `#[reflect(@..)]` is exactly what the `#[Command]`
    // macro emits for `#[sync_local]` / `#[authz_target]`, so this exercises
    // the same runtime read path without pulling the whole command machinery.
    #[derive(Reflect)]
    struct TDrive {
        target: Entity,
        forward: f64,
    }
    #[derive(Reflect)]
    struct TInner {
        body: Entity,
    }
    #[derive(Reflect)]
    struct TColl {
        many: Vec<Entity>,
        #[reflect(@lunco_core::AuthzTarget)]
        maybe: Option<Entity>,
        inner: TInner,
    }
    #[derive(Reflect)]
    struct TControl {
        #[reflect(@lunco_core::SyncLocal)]
        source: Entity,
        #[reflect(@lunco_core::AuthzTarget)]
        target: Entity,
    }
    fn setup() -> (TypeRegistry, ApiEntityRegistry, Entity, GlobalEntityId) {
        // A real Entity (valid index+generation bits) we control the mapping of.
        let mut world = World::new();
        let e = world.spawn_empty().id();
        let gid = GlobalEntityId::from_raw(7000);
        let mut entities = ApiEntityRegistry::default();
        entities.assign(e, gid);

        let mut reg = TypeRegistry::new();
        reg.register::<TDrive>();
        reg.register::<TColl>();
        reg.register::<TInner>();
        reg.register::<TControl>();
        reg.register::<Entity>();
        reg.register::<Vec<Entity>>();
        reg.register::<Option<Entity>>();
        (reg, entities, e, gid)
    }

    #[test]
    fn typed_resolver_descends_into_vec_option_and_nested_struct() {
        let (reg, ent, e, gid) = setup();
        let gid = api_value_from_u64(gid.get());
        let mut value = ApiValue::map([
            ("many", ApiValue::Array(vec![gid.clone(), gid.clone()])),
            ("maybe", gid.clone()),
            ("inner", ApiValue::map([("body", gid)])),
        ]);

        resolve_command_ids_value(&mut value, TypeId::of::<TColl>(), &reg, &ent)
            .expect("typed entity identities resolve");

        let local = api_value_from_u64(e.to_bits());
        assert_eq!(
            value.get("many"),
            Some(&ApiValue::Array(vec![local.clone(), local.clone()]))
        );
        assert_eq!(value.get("maybe"), Some(&local));
        assert_eq!(value.get("inner"), Some(&ApiValue::map([("body", local)])));
    }

    #[test]
    fn globalize_and_resolve_use_the_same_typed_contract() {
        let (reg, ent, e, gid) = setup();
        let mut value = ApiValue::map([
            ("source", api_value_from_u64(e.to_bits())),
            ("target", api_value_from_u64(e.to_bits())),
        ]);
        globalize_command_ids_value(&mut value, TypeId::of::<TControl>(), &reg, &ent)
            .expect("entity ids globalize");
        assert_eq!(value.get("target"), Some(&api_value_from_u64(gid.get())));
        assert_eq!(
            value.get("source"),
            Some(&api_value_from_u64(Entity::PLACEHOLDER.to_bits()))
        );
        resolve_peer_command_ids_value(&mut value, TypeId::of::<TControl>(), &reg, &ent)
            .expect("peer placeholders do not require a global identity");
        assert_eq!(value.get("target"), Some(&api_value_from_u64(e.to_bits())));
        assert_eq!(
            value.get("source"),
            Some(&api_value_from_u64(Entity::PLACEHOLDER.to_bits()))
        );
    }

    #[test]
    fn local_resolve_keeps_sync_local_entities() {
        let (reg, ent, e, gid) = setup();
        let mut value = ApiValue::map([
            ("source", api_value_from_u64(gid.get())),
            ("target", api_value_from_u64(gid.get())),
        ]);
        resolve_command_ids_value(&mut value, TypeId::of::<TControl>(), &reg, &ent)
            .expect("local entity identities resolve");
        assert_eq!(value.get("source"), Some(&api_value_from_u64(e.to_bits())));
        assert_eq!(value.get("target"), Some(&api_value_from_u64(e.to_bits())));
    }

    #[test]
    fn unknown_identity_never_passes_through_as_local_entity_bits() {
        let (reg, entities, entity, _) = setup();
        let mut value = ApiValue::map([("target", api_value_from_u64(entity.to_bits()))]);
        let error = resolve_command_ids_value(&mut value, TypeId::of::<TDrive>(), &reg, &entities)
            .expect_err("local entity bits are not a global identity");
        assert!(error.contains("unknown global entity ID"), "{error}");
        let mut value = ApiValue::map([("target", api_value_from_u64(entity.to_bits()))]);
        assert!(
            globalize_command_ids_value(
                &mut value,
                TypeId::of::<TDrive>(),
                &reg,
                &ApiEntityRegistry::default()
            )
            .unwrap_err()
            .contains("no global identity")
        );
    }

    #[test]
    fn authz_target_is_reflected_from_typed_parameters() {
        let (reg, _ent, _e, gid) = setup();
        let params = ApiValue::map([("target", api_value_from_u64(gid.get()))]);
        assert_eq!(
            authz_target_gids_value(&params, TypeId::of::<TControl>(), &reg),
            Ok(vec![gid.get()])
        );
        assert_eq!(
            authz_target_gids_value(&params, TypeId::of::<TDrive>(), &reg),
            Ok(Vec::new())
        );

        let optional = ApiValue::map([("maybe", api_value_from_u64(gid.get()))]);
        assert_eq!(
            authz_target_gids_value(&optional, TypeId::of::<TColl>(), &reg),
            Ok(vec![gid.get()])
        );

        let none = ApiValue::map([("maybe", ApiValue::Unit)]);
        assert_eq!(
            authz_target_gids_value(&none, TypeId::of::<TColl>(), &reg),
            Ok(Vec::new())
        );
    }

    #[test]
    fn repeated_roles_authorize_each_identity_once_in_command_order() {
        #[derive(Reflect)]
        struct TRoles {
            primary: TControl,
            related: Vec<TControl>,
        }
        let (mut reg, _, _, _) = setup();
        reg.register::<TRoles>();
        let role = |id| ApiValue::map([("target", api_value_from_u64(id))]);
        let params = ApiValue::map([
            ("primary", role(9000)),
            (
                "related",
                ApiValue::Array(vec![role(8000), role(9000), role(8000)]),
            ),
        ]);
        assert_eq!(
            authz_target_gids_value(&params, TypeId::of::<TRoles>(), &reg),
            Ok(vec![9000, 8000])
        );
    }

    #[test]
    fn malformed_authorization_target_is_reported() {
        let (reg, _entities, _entity, _gid) = setup();
        let missing = ApiValue::Map(Vec::new());
        assert!(
            authz_target_gids_value(&missing, TypeId::of::<TControl>(), &reg)
                .expect_err("required target must not be treated as targetless")
                .contains("target field 'target' is missing")
        );

        let invalid = ApiValue::map([("target", ApiValue::str("not-an-id"))]);
        assert!(
            authz_target_gids_value(&invalid, TypeId::of::<TControl>(), &reg)
                .expect_err("invalid target must not be treated as targetless")
                .contains("target field 'target' must be an unsigned ID")
        );
    }
}
