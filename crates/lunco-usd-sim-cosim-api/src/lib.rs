//! Typed API query providers for the USD co-simulation runtime.
//
//! The co-simulation crate owns projection, wiring, and lifecycle state. This
//! package owns only the transport-facing read projections so API serialization
//! changes do not rebuild that runtime.

use avian3d::schedule::PhysicsTime;
use bevy::ecs::query::QueryState;
use bevy::prelude::*;
use lunco_api::queries::{
    ApiQueryError, ApiQueryResult, port_direction_to_api_value, port_info_to_api_value,
    port_metadata_to_api_value,
};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_cosim_core::{
    BindingEpochDirty, BoundConnection, ConnectionBinding, SimComponent, SimConnection, SimStatus,
    UsdSourcedCosim,
};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_modelica_runtime::{ModelicaModel, ModelicaStepDiagnostics, ModelicaVariables};
use lunco_render::SceneCamera;
use lunco_spatial::MountFollower;
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneAwaitingStage};
use lunco_usd_bevy_stage::UsdInstanceRoot;
use lunco_usd_sim_core::PendingDifferential;
use lunco_usd_sim_cosim::{BindingEpochWait, modelica_models_terminal};

mod broken_connections;
mod program_models;
mod shadow_inputs;

fn api_ok(value: ApiValue) -> ApiQueryResult {
    Ok(Some(value))
}

fn construction_profile_to_api_value(
    profile: lunco_modelica_runtime::ModelicaConstructionProfile,
) -> ApiValue {
    api_value!({
        "queue_wait_ns": profile.queue_wait_ns,
        "session_ns": profile.session_ns,
        "metadata_ns": profile.metadata_ns,
        "initial_observation_ns": profile.initial_observation_ns,
    })
}

fn api_error(code: ApiErrorCode, message: impl Into<String>) -> ApiQueryResult {
    Err(ApiQueryError::new(code, message))
}

fn api_u64(value: &ApiValue) -> Option<u64> {
    match value {
        ApiValue::Int(value) => u64::try_from(*value).ok(),
        ApiValue::UInt(value) => Some(*value),
        _ => None,
    }
}

fn causal_origin_value(
    origin: Option<lunco_core::CommandOrigin>,
    producer_id: Option<u64>,
) -> ApiValue {
    use lunco_core::{CommandOrigin, RuntimeCycle, RuntimePhase, RuntimeScope};

    let Some(origin) = origin else {
        return producer_id.map_or(
            ApiValue::Unit,
            |producer_id| api_value!({ "kind": "direct_command", "producer_id": producer_id }),
        );
    };
    let fields = match origin {
        CommandOrigin::ApiTransport => {
            vec![("kind".to_owned(), ApiValue::Str("api_transport".to_owned()))]
        }
        CommandOrigin::LocalUser { session_id } => vec![
            ("kind".to_owned(), ApiValue::Str("local_user".to_owned())),
            ("session_id".to_owned(), ApiValue::UInt(session_id.0)),
        ],
        CommandOrigin::Network { session_id } => vec![
            ("kind".to_owned(), ApiValue::Str("network".to_owned())),
            ("session_id".to_owned(), ApiValue::UInt(session_id.0)),
        ],
        CommandOrigin::Rhai { context, actor, .. } => {
            let mut fields = vec![("kind".to_owned(), ApiValue::Str("rhai".to_owned()))];
            if let Some(actor) = actor {
                fields.push(("actor_id".to_owned(), ApiValue::UInt(actor.get())));
            }
            fields.push((
                "phase".to_owned(),
                ApiValue::Str(
                    match context.phase {
                        RuntimePhase::Unclassified => "unclassified",
                        RuntimePhase::Preparation => "preparation",
                        RuntimePhase::DependencyPlan => "dependency_plan",
                        RuntimePhase::Initialization => "initialization",
                        RuntimePhase::Start => "start",
                        RuntimePhase::Event => "event",
                        RuntimePhase::Behavior => "behavior",
                        RuntimePhase::Visualization => "visualization",
                        RuntimePhase::Stop => "stop",
                        RuntimePhase::Evaluation => "evaluation",
                        RuntimePhase::Command => "command",
                    }
                    .to_owned(),
                ),
            ));
            if let Some(route) = context.route {
                fields.push((
                    "scope".to_owned(),
                    ApiValue::Str(
                        match route.scope {
                            RuntimeScope::Core => "core",
                            RuntimeScope::Application => "application",
                            RuntimeScope::Twin => "twin",
                            RuntimeScope::Scene => "scene",
                        }
                        .to_owned(),
                    ),
                ));
                fields.push((
                    "cycle".to_owned(),
                    ApiValue::Str(
                        match route.cycle {
                            RuntimeCycle::Lifecycle => "lifecycle",
                            RuntimeCycle::Simulation => "simulation",
                            RuntimeCycle::Interaction => "interaction",
                            RuntimeCycle::Command => "command",
                            RuntimeCycle::Repl => "repl",
                            RuntimeCycle::Telemetry => "telemetry",
                            RuntimeCycle::Ui => "ui",
                            RuntimeCycle::Presentation => "presentation",
                            RuntimeCycle::Visualization => "visualization",
                        }
                        .to_owned(),
                    ),
                ));
                fields.push(("generation".to_owned(), ApiValue::UInt(route.generation)));
            }
            if let Some(sequence) = context.sequence {
                fields.push(("sequence".to_owned(), ApiValue::UInt(sequence)));
            }
            fields
        }
    };
    let mut fields = fields;
    if let Some(producer_id) = producer_id {
        fields.push(("producer_id".to_owned(), ApiValue::UInt(producer_id)));
    }
    ApiValue::Map(fields)
}

fn causal_admission_value(admission: Option<lunco_control_core::SimulationInputOrder>) -> ApiValue {
    let Some(admission) = admission else {
        return ApiValue::Unit;
    };
    api_value!({
        "scene_generation": admission.scene_generation,
        "effective_tick": admission.effective_tick,
        "sequence": admission.sequence,
    })
}

/// Registers all co-simulation API query providers when an API registry exists.
pub struct UsdSimCosimApiPlugin;

impl Plugin for UsdSimCosimApiPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_embodiment_core::roles::EmbodimentCorePlugin>() {
            app.add_plugins(lunco_embodiment_core::roles::EmbodimentCorePlugin);
        }
        app.add_systems(
            Startup,
            |registry: Option<ResMut<lunco_api::ApiQueryRegistry>>| {
                if let Some(mut registry) = registry {
                    registry.register(ListPortsProvider);
                    registry.register(GetPortProvider);
                    registry.register(program_models::ProgramModelsProvider);
                    registry.register(CausalTraceProvider);
                    registry.register(CosimStatusProvider);
                    registry.register(BindingStatusProvider);
                    registry.register(SceneCameraAuditProvider);
                    registry.register(broken_connections::BrokenConnectionsProvider);
                }
            },
        );
    }
}

// ── Uniform port reads (ListPorts / GetPort) ────────────────────────────────
//
// The single API surface over the cosim **port table** (`lunco_cosim::ports`).
// Every exposed value — Modelica var, Avian force/state, joint angle, env
// signal — is read/written/listed here uniformly, regardless of which backend
// owns it. These are the canonical port verbs; they are not aliases of
// `CosimStatus` (which stays as richer per-entity cosim introspection).

/// Resolve the optional `api_id` / `entity` field of a params object to an ECS
/// `Entity` via the `ApiEntityRegistry`. Returns `None` when absent (the
/// caller lists all) or when the id doesn't resolve.
fn resolve_param_entity(world: &World, params: &ApiValue) -> Result<Option<Entity>, ApiQueryError> {
    let raw = match params.get("api_id").or_else(|| params.get("entity")) {
        None => return Ok(None),
        Some(ApiValue::Int(value)) => u64::try_from(*value).ok(),
        Some(ApiValue::UInt(value)) => Some(*value),
        Some(_) => None,
    }
    .ok_or_else(|| {
        ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            "ListPorts: `api_id` must be an unsigned integer",
        )
    })?;
    let reg = world
        .get_resource::<lunco_api::ApiEntityRegistry>()
        .ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ListPorts: API entity registry is not installed",
            )
        })?;
    let entity = reg
        .resolve(&lunco_core::GlobalEntityId::from_raw(raw))
        .ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("ListPorts: API entity {raw} is not registered"),
            )
        })?;
    Ok(Some(entity))
}

/// `ListPorts` — enumerate exposed ports. With `{"api_id": N}`, lists that
/// entity's ports; without, lists every registered entity that has any port.
///
/// `curl … {"type":"ExecuteCommand","command":"ListPorts","params":{"api_id":12345}}`
pub struct ListPortsProvider;

impl lunco_api::ApiQueryProvider for ListPortsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ListPorts"
    }

    fn simulation_read_scope(&self, params: &ApiValue) -> lunco_api::SimulationQueryReadScope {
        if params
            .get("api_id")
            .or_else(|| params.get("entity"))
            .is_some()
        {
            lunco_api::SimulationQueryReadScope::EntityTargets
        } else {
            lunco_api::SimulationQueryReadScope::ScenarioDeclared
        }
    }

    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<lunco_core::GlobalEntityId> {
        params
            .get("api_id")
            .or_else(|| params.get("entity"))
            .and_then(api_u64)
            .map(lunco_core::GlobalEntityId::from_raw)
            .into_iter()
            .collect()
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let ports_reg = world
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        // Single-entity form.
        if let Some(e) = resolve_param_entity(world, params)? {
            let ports: Vec<_> = ports_reg
                .entity_port_infos(world, e)
                .iter()
                .map(port_info_to_api_value)
                .collect::<Vec<_>>();
            return api_ok(api_value!({ "ports": ports }));
        }
        // All-entities form: snapshot the registry list first (owned), then
        // read each owner's declarations, metadata, and live samples.
        let reg = world
            .get_resource::<lunco_api::ApiEntityRegistry>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "ListPorts: API entity registry is not installed",
                )
            })?;
        let entries = reg.entities_by_identity();
        let mut rows = Vec::new();
        for (api_id, e) in entries {
            let ports = ports_reg.entity_port_infos(world, e);
            if ports.is_empty() {
                continue;
            }
            let ports = ports.iter().map(port_info_to_api_value).collect::<Vec<_>>();
            rows.push(api_value!({
                "api_id": api_id.get(),
                "name": world.get::<Name>(e).map(|n| n.as_str().to_string()).unwrap_or_default(),
                "ports": ports,
            }));
        }
        api_ok(api_value!({ "entities": rows }))
    }
}

/// `GetPort` — read one port value.
///
/// `curl … {"type":"ExecuteCommand","command":"GetPort","params":{"api_id":N,"name":"yaw"}}`
pub struct GetPortProvider;

impl lunco_api::ApiQueryProvider for GetPortProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "GetPort"
    }

    fn simulation_read_scope(&self, _params: &ApiValue) -> lunco_api::SimulationQueryReadScope {
        lunco_api::SimulationQueryReadScope::EntityTargets
    }

    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<lunco_core::GlobalEntityId> {
        match params.get("api_id").and_then(api_u64) {
            Some(raw) => vec![lunco_core::GlobalEntityId::from_raw(raw)],
            None => Vec::new(),
        }
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(e) = resolve_param_entity(world, params)? else {
            return api_error(
                lunco_api_core::ApiErrorCode::EntityNotFound,
                "GetPort requires a resolvable `api_id`",
            );
        };
        let Some(name) = params.get("name").and_then(ApiValue::as_str) else {
            return api_error(
                lunco_api_core::ApiErrorCode::DeserializationError,
                "GetPort requires a `name`",
            );
        };
        let ports_reg = world
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        match ports_reg.read_port(world, e, name) {
            Some(value) => api_ok(api_value!({ "name": name, "value": value })),
            None => api_error(
                lunco_api_core::ApiErrorCode::DeserializationError,
                format!("no port `{}` on entity", name),
            ),
        }
    }
}

fn causal_binding_status(binding: Option<&ConnectionBinding>) -> &'static str {
    match binding {
        None => "unobserved",
        Some(ConnectionBinding::Pending) => "pending",
        Some(ConnectionBinding::Bound) => "bound",
        Some(ConnectionBinding::Failed) => "failed",
    }
}

fn causal_port_owner_api_value(owner: &lunco_port_core::ports::PortOwnerInfo) -> ApiValue {
    api_value!({
        "precedence": owner.precedence,
        "direction": port_direction_to_api_value(owner.direction),
        "metadata": port_metadata_to_api_value(&owner.metadata),
    })
}

fn causal_endpoint_api_value(world: &World, entity: Entity) -> ApiValue {
    api_value!({
        "entity": entity.to_bits(),
        "api_id": world.get::<lunco_core::GlobalEntityId>(entity).map(|gid| gid.get()),
        "name": world.get::<Name>(entity).map(|name| name.as_str()),
        "usd_path": world.get::<UsdPrimPath>(entity).map(|path| path.path.as_str()),
    })
}

/// Read-only causal explanation for one semantic action.
///
/// The semantic edge is the bounded record keyed by `target` and
/// `correlation_id`. Every downstream field is a live composition of the
/// existing binding, port, USD/Avian admission, and signal registries. A
/// missing field is therefore a real incomplete path, not a synthetic success.
///
/// `target` accepts the stable API id. `correlation_id` selects one recorded
/// edge; when omitted, the newest edge for the target is selected for a useful
/// operator default. The response includes the selected `correlation_id` so a
/// caller can repeat the exact inspection, plus API/Rhai producer origin when
/// the edge came through the typed command dispatcher.
pub struct CausalTraceProvider;

impl lunco_api::ApiQueryProvider for CausalTraceProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "CausalTrace"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(raw_target) = params
            .get("target")
            .or_else(|| params.get("api_id"))
            .and_then(api_u64)
        else {
            return api_error(
                lunco_api_core::ApiErrorCode::DeserializationError,
                "CausalTrace requires a numeric `target` API id",
            );
        };
        let target_gid = lunco_core::GlobalEntityId::from_raw(raw_target);
        let Some(trace) = world.get_resource::<lunco_control_core::CausalTrace>() else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "CausalTrace ledger is unavailable",
            );
        };
        let record = match params.get("correlation_id").and_then(api_u64) {
            Some(correlation_id) => trace.find(target_gid, correlation_id),
            None => trace.latest_for_target(target_gid),
        };
        let Some(record) = record else {
            return api_error(
                lunco_api_core::ApiErrorCode::EntityNotFound,
                format!(
                    "no semantic edge trace for target {}{}",
                    raw_target,
                    params
                        .get("correlation_id")
                        .and_then(api_u64)
                        .map(|id| format!(" and correlation_id {}", id))
                        .unwrap_or_default()
                ),
            );
        };

        let target = world
            .get::<lunco_core::GlobalEntityId>(record.target)
            .is_some()
            .then_some(record.target);
        let target_value = target
            .map(|entity| causal_endpoint_api_value(world, entity))
            .unwrap_or_else(|| {
                api_value!({
                    "api_id": raw_target,
                    "lifecycle": "despawned",
                })
            });

        let (binding_entries, port_surface) = if let Some(entity) = target {
            let binding = world.get::<lunco_control_core::ControlBinding>(entity);
            let binding_entries = binding
                .map(|binding| {
                    binding
                        .binds
                        .iter()
                        .filter(|(intent, _, _)| *intent == record.intent)
                        .map(|(_, port, scale)| api_value!({ "port": port, "scale": *scale }))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let ports = world
                .resource::<lunco_port_core::ports::PortRegistry>()
                .clone();
            let owners = ports.entity_port_owners(world, entity);
            let mut names = binding_entries
                .iter()
                .filter_map(|entry| entry.get("port").and_then(ApiValue::as_str))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            names.sort();
            names.dedup();
            let port_surface = names
                .into_iter()
                .map(|name| {
                    let candidates = owners
                        .iter()
                        .filter(|owner| owner.name == name)
                        .collect::<Vec<_>>();
                    let selected = candidates
                        .iter()
                        .find(|owner| {
                            matches!(
                                owner.direction,
                                lunco_port_core::ports::PortDirection::In
                                    | lunco_port_core::ports::PortDirection::InOut
                            )
                        })
                        .map(|owner| causal_port_owner_api_value(owner));
                    let owner_values = candidates
                        .into_iter()
                        .map(causal_port_owner_api_value)
                        .collect::<Vec<_>>();
                    api_value!({
                        "name": name.clone(),
                        "current_input": ports.read_input_port(world, entity, &name),
                        "selected_owner": selected,
                        "owners": owner_values,
                    })
                })
                .collect::<Vec<_>>();
            (binding_entries, port_surface)
        } else {
            (Vec::new(), Vec::new())
        };

        let connection_edges = if let Some(entity) = target {
            let Some(mut query) = QueryState::<
                (
                    Entity,
                    &SimConnection,
                    Option<&ConnectionBinding>,
                    Has<BoundConnection>,
                ),
                With<SimConnection>,
            >::try_new(world) else {
                return api_error(
                    lunco_api_core::ApiErrorCode::InternalError,
                    "CausalTrace: connection query is unavailable",
                );
            };
            query
                .iter(world)
                .filter(|(_, connection, _, _)| {
                    connection.start_element == entity || connection.end_element == entity
                })
                .map(|(edge, connection, binding, bound)| {
                    api_value!({
                        "edge": edge.to_bits(),
                        "source": causal_endpoint_api_value(world, connection.start_element),
                        "source_port": connection.start_connector.clone(),
                        "source_is_input": connection.start_is_input,
                        "sink": causal_endpoint_api_value(world, connection.end_element),
                        "sink_port": connection.end_connector.clone(),
                        "scale": connection.scale,
                        "offset": connection.offset,
                        "binding": causal_binding_status(binding),
                        "bound": bound,
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let joint_admission = if let Some(entity) = target {
            let Some(mut query) = QueryState::<(
                Entity,
                Option<&UsdPrimPath>,
                Option<&lunco_physics::PhysicsJointLink>,
                Option<&lunco_usd_avian_contracts::PendingJointAdmission>,
                Has<avian3d::prelude::RevoluteJoint>,
                Has<avian3d::prelude::PrismaticJoint>,
                Has<avian3d::prelude::FixedJoint>,
                Has<avian3d::prelude::SphericalJoint>,
                Has<avian3d::prelude::DistanceJoint>,
            )>::try_new(world) else {
                return api_error(
                    lunco_api_core::ApiErrorCode::InternalError,
                    "CausalTrace: joint admission query is unavailable",
                );
            };
            query
                .iter(world)
                .filter_map(
                    |(
                        joint,
                        path,
                        link,
                        pending,
                        revolute,
                        prismatic,
                        fixed,
                        spherical,
                        distance,
                    )| {
                        let link = link?;
                        if link.body0 != entity && link.body1 != entity {
                            return None;
                        }
                        let native_type = revolute
                            .then_some("revolute")
                            .or_else(|| prismatic.then_some("prismatic"))
                            .or_else(|| fixed.then_some("fixed"))
                            .or_else(|| spherical.then_some("spherical"))
                            .or_else(|| distance.then_some("distance"));
                        Some(api_value!({
                            "joint": joint.to_bits(),
                            "path": path.map(|path| path.path.as_str()),
                            "body0": link.body0.to_bits(),
                            "body1": link.body1.to_bits(),
                            "state": if pending.is_some() {
                                "pending"
                            } else if native_type.is_some() {
                                "admitted"
                            } else {
                                "not_admitted"
                            },
                            "native_type": native_type,
                        }))
                    },
                )
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let measured_channels =
            if let Some(signals) = world.get_resource::<lunco_signal::SignalRegistry>() {
                signals
                    .iter_signals()
                    .filter(|(signal, _)| {
                        signal.entity == record.target
                            || signals.global_owner(signal) == Some(target_gid)
                    })
                    .filter_map(|(signal, _)| {
                        let history = signals.scalar_history(signal)?;
                        let latest = history.back()?;
                        Some((signal, latest, signals.meta(signal)))
                    })
                    .map(|(signal, latest, meta)| {
                        let metadata = meta
                            .map(lunco_api_core::api_value_from_serializable)
                            .transpose()
                            .map_err(|error| {
                                ApiQueryError::new(ApiErrorCode::InternalError, error.to_string())
                            })?;
                        Ok(api_value!({
                            "channel": signal.path.clone(),
                            "owner_entity": signal.entity.to_bits(),
                            "active": signals.is_active(signal),
                            "latest": {
                                "time": latest.time,
                                "value": latest.value,
                            },
                            "metadata": metadata,
                        }))
                    })
                    .collect::<Result<Vec<_>, ApiQueryError>>()?
            } else {
                Vec::new()
            };

        api_ok(api_value!({
            "target": target_value,
            "correlation_id": record.correlation_id,
            "intent": record.intent.canonical_name(),
            "edge": record.kind.as_str(),
            "origin": causal_origin_value(record.origin, record.producer_id),
            "admission": causal_admission_value(record.admission),
            "control_binding": {
                "matched_intent": !binding_entries.is_empty(),
                "ports": binding_entries,
            },
            "port_surface": port_surface,
            "connection_edges": connection_edges,
            "joint_admission": joint_admission,
            "measured_channels": measured_channels,
        }))
    }
}

/// API query provider: `curl … {"type":"ExecuteCommand","command":"CosimStatus","params":{}}`
/// returns one row per USD-driven cosim entity with position, model
/// state, and propagated cosim values. Set `include_values` to `false` for a
/// bounded fleet view with status, counts, timing, and diagnostics; it omits
/// input/output maps and verbose model/error details. The default is `true`.
/// Set `include_entities` to `false` to return only participant counts and an
/// aggregate Modelica step profile for workloads too large for script values.
/// The response also includes the
/// authoritative synchronization projection so a rate/worker diagnosis can
/// distinguish a causal barrier from an unrelated model still running on its
/// worker. Per-participant step diagnostics separate solver service duration
/// from end-to-end response latency and report available worker backlog samples.
/// This allows live profiling without polling logs or collecting per-frame traces.
pub struct CosimStatusProvider;

impl lunco_api::ApiQueryProvider for CosimStatusProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "CosimStatus"
    }
    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let include_values = match params.get("include_values") {
            None => true,
            Some(ApiValue::Bool(include_values)) => *include_values,
            Some(_) => {
                return api_error(
                    lunco_api_core::ApiErrorCode::DeserializationError,
                    "CosimStatus: include_values must be a boolean",
                );
            }
        };
        let include_entities = match params.get("include_entities") {
            None => true,
            Some(ApiValue::Bool(include_entities)) => *include_entities,
            Some(_) => {
                return api_error(
                    lunco_api_core::ApiErrorCode::DeserializationError,
                    "CosimStatus: include_entities must be a boolean",
                );
            }
        };
        let Some(mut q) = QueryState::<
            (
                Entity,
                &Name,
                &Transform,
                Option<&SimComponent>,
                Option<&ModelicaModel>,
                Option<&ModelicaVariables>,
                Option<&avian3d::prelude::LinearVelocity>,
            ),
            With<UsdSourcedCosim>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "CosimStatus: ECS query is unavailable",
            );
        };

        let entity_count = q.iter(world).count();
        for (entity, _, _, _, model, variables, _) in q.iter(world) {
            if model.is_some() && variables.is_none() {
                return api_error(
                    ApiErrorCode::InternalError,
                    format!("Modelica participant {entity:?} has no required variable state"),
                );
            }
        }
        let entities: Vec<ApiValue> = if include_entities {
            q.iter(world)
                .map(|(entity, name, tf, comp, model, variables, lv)| {
                let status = comp
                    .map(|c| match &c.status {
                        SimStatus::Idle => "Idle".to_string(),
                        SimStatus::Compiling => "Compiling".to_string(),
                        SimStatus::Running => "Running".to_string(),
                        SimStatus::Paused => "Paused".to_string(),
                        SimStatus::Error(reason) if include_values => {
                            format!("Error: {reason}")
                        }
                        SimStatus::Error(_) => "Error".to_string(),
                    })
                    .unwrap_or_else(|| "Unbound".to_string());
                // Include every input/output signal when requested, without
                // hardcoding signal names. Compact status consumers can omit
                // these potentially large maps.
                let outputs = if include_values {
                    comp.map(|c| {
                        c.outputs
                            .iter()
                            .map(|(k, v)| (k.to_owned(), api_value!(*v)))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let inputs = if include_values {
                    comp.map(|c| {
                        c.inputs
                            .iter()
                            .map(|(k, v)| (k.to_owned(), api_value!(*v)))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let step_diagnostics = world
                    .get_resource::<ModelicaStepDiagnostics>()
                    .and_then(|diagnostics| diagnostics.participant(entity))
                    .map(|diagnostics| {
                        api_value!({
                            "samples": diagnostics.samples,
                            "worker_step_last_ns": diagnostics.last_worker_step_duration_ns,
                            "worker_step_mean_ns": diagnostics.total_worker_step_duration_ns as f64
                                / diagnostics.samples.max(1) as f64,
                            "worker_step_max_ns": diagnostics.max_worker_step_duration_ns,
                            "response_latency_last_ns": diagnostics.last_response_latency_ns,
                            "response_latency_max_ns": diagnostics.max_response_latency_ns,
                            "worker_backlog_count_last": diagnostics.last_worker_backlog_count,
                            "worker_backlog_count_max": diagnostics.max_worker_backlog_count,
                        })
                    })
                    .unwrap_or(ApiValue::Unit);
                let construction_profile = model
                    .filter(|model| model.is_compiled)
                    .and_then(|model| model.construction_profile)
                    .map(construction_profile_to_api_value)
                    .unwrap_or(ApiValue::Unit);
                if include_values {
                    let pending_initial_inputs = world
                        .get::<lunco_cosim_core::initialization::PendingInputConnections>(entity)
                        .map(|pending| pending.0.iter().cloned().collect::<Vec<_>>())
                        .unwrap_or_default();
                    let mut initial_sources = Vec::new();
                    if model.is_some_and(|model| !model.is_compiled) {
                        if let Some(mut query) = QueryState::<&SimConnection>::try_new(world) {
                            let mut wires: Vec<_> = query.iter(world)
                                .filter(|wire| wire.end_element == entity).collect();
                            wires.sort_by(|a, b| a.compare_authoritative(b, world));
                            for wire in wires {
                                let sample = world.get_resource::<lunco_port_core::ports::PortRegistry>()
                                    .and_then(|registry| lunco_cosim_core::initialization::read_causal_sample(
                                        registry, world, wire.start_element, &wire.start_connector,
                                        wire.start_is_input));
                                initial_sources.push(api_value!({
                                    "input": wire.end_connector.clone(),
                                    "source": world.get::<Name>(wire.start_element).map(|name| name.as_str().to_owned()),
                                    "source_port": wire.start_connector.clone(),
                                    "source_is_input": wire.start_is_input,
                                    "declaration_pending": world.get::<lunco_port_core::PortSurfacePending>(wire.start_element).is_some(),
                                    "sample_available": sample.is_some(),
                                }));
                            }
                        }
                    }
                    api_value!({
                    "name": name.as_str(),
                    "y": tf.translation.y,
                    "yaw": tf.rotation.to_euler(EulerRot::YXZ).0,
                    "vy": lv.map(|v| v.0.y).unwrap_or(0.0),
                    "has_simcomponent": comp.is_some(),
                    "model": comp.map(|c| c.model_name.clone()).unwrap_or_default(),
                    "status": status,
                    "modelica_var_count": model.zip(variables).map(|(_, v)| v.values().len()).unwrap_or(0),
                    "input_count": comp.map(|c| c.inputs.len()).unwrap_or(0),
                    "output_count": comp.map(|c| c.outputs.len()).unwrap_or(0),
                    "modelica_parameter_count": model.map(|m| m.parameters.len()).unwrap_or(0),
                    "modelica_paused": model.map(|m| m.paused).unwrap_or(false),
                    "modelica_current_time": model.map(|m| m.current_time).unwrap_or(0.0),
                    "modelica_target_time": model.map(|m| m.target_time).unwrap_or(0.0),
                    "modelica_communication_period_secs": model.and_then(|m| m.communication_period_secs.filter(|period| period.is_finite())),
                    "modelica_schedule_error": model.and_then(|m| {
                        m.validated_communication_period_secs().err()
                    }),
                    "modelica_next_communication_time": model
                        .map(|m| m.next_communication_time)
                        .unwrap_or(0.0),
                    "modelica_is_stepping": model.is_some_and(|m| m.is_stepping),
                    "pending_initial_inputs": pending_initial_inputs,
                    "initial_input_sources": initial_sources,
                    "modelica_step_diagnostics": step_diagnostics,
                    "modelica_construction_profile": construction_profile,
                    // The Modelica worker's durable failure verdict is the
                    // reason readiness may be holding the world. Surface it
                    // here beside timing/ports so live API diagnosis does not
                    // require access to the process log.
                    "modelica_error": model.and_then(|m| m.last_error.clone()),
                    "pending_initial_connections": world
                        .get::<lunco_cosim_core::initialization::PendingInputConnections>(entity)
                        .map(|pending| pending.0.iter().cloned().collect::<Vec<_>>()),
                    "outputs": ApiValue::Map(outputs),
                    "inputs": ApiValue::Map(inputs),
                    })
                } else {
                    api_value!({
                        "name": name.as_str(),
                        "y": tf.translation.y,
                        "yaw": tf.rotation.to_euler(EulerRot::YXZ).0,
                        "vy": lv.map(|v| v.0.y).unwrap_or(0.0),
                        "has_simcomponent": comp.is_some(),
                        "status": status,
                        "modelica_var_count": model.zip(variables).map(|(_, v)| v.values().len()).unwrap_or(0),
                    "input_count": comp.map(|c| c.inputs.len()).unwrap_or(0),
                    "output_count": comp.map(|c| c.outputs.len()).unwrap_or(0),
                    "modelica_parameter_count": model.map(|m| m.parameters.len()).unwrap_or(0),
                        "modelica_paused": model.map(|m| m.paused).unwrap_or(false),
                        "modelica_current_time": model.map(|m| m.current_time).unwrap_or(0.0),
                        "modelica_target_time": model.map(|m| m.target_time).unwrap_or(0.0),
                        "modelica_communication_period_secs": model.and_then(|m| m.communication_period_secs.filter(|period| period.is_finite())),
                        "modelica_next_communication_time": model
                            .map(|m| m.next_communication_time)
                            .unwrap_or(0.0),
                        "modelica_is_stepping": model.is_some_and(|m| m.is_stepping),
                        "modelica_step_diagnostics": step_diagnostics,
                        "modelica_construction_profile": construction_profile,
                        "modelica_error_present": model.is_some_and(|m| m.last_error.is_some()),
                        "outputs": ApiValue::Map(Vec::new()),
                        "inputs": ApiValue::Map(Vec::new()),
                    })
                }
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut diagnostic_participants = 0u64;
        let mut diagnostic_samples = 0u64;
        let mut total_worker_step_duration_ns = 0u128;
        let mut max_worker_step_duration_ns = 0u64;
        let mut max_response_latency_ns = 0u64;
        let mut max_worker_backlog_count = None;
        if let Some(diagnostics) = world.get_resource::<ModelicaStepDiagnostics>() {
            for (entity, participant) in diagnostics.participants() {
                if world.get::<UsdSourcedCosim>(entity).is_none() || participant.samples == 0 {
                    continue;
                }
                diagnostic_participants = diagnostic_participants.saturating_add(1);
                diagnostic_samples = diagnostic_samples.saturating_add(participant.samples);
                total_worker_step_duration_ns = total_worker_step_duration_ns
                    .saturating_add(participant.total_worker_step_duration_ns as u128);
                max_worker_step_duration_ns =
                    max_worker_step_duration_ns.max(participant.max_worker_step_duration_ns);
                max_response_latency_ns =
                    max_response_latency_ns.max(participant.max_response_latency_ns);
                if let Some(count) = participant.max_worker_backlog_count {
                    max_worker_backlog_count = Some(
                        max_worker_backlog_count.map_or(count, |current: u64| current.max(count)),
                    );
                }
            }
        }
        let modelica_step_profile = api_value!({
            "participants": diagnostic_participants,
            "samples": diagnostic_samples,
            "worker_step_mean_ns": if diagnostic_samples > 0 {
                total_worker_step_duration_ns as f64 / diagnostic_samples as f64
            } else {
                0.0
            },
            "worker_step_max_ns": max_worker_step_duration_ns,
            "response_latency_max_ns": max_response_latency_ns,
            "worker_backlog_count_max": max_worker_backlog_count,
        });
        let barrier = world
            .get_resource::<lunco_core_runtime::SimulationBarrier>()
            .copied()
            .unwrap_or_default();
        let (topology_ready, causal_participant_count) = world
            .get_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
            .map(|participants| (participants.topology_ready, participants.entities.len()))
            .unwrap_or((false, 0));
        let causal_participants = if include_entities {
            world
                .get_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
                .map(|participants| {
                    participants
                        .entities
                        .iter()
                        .map(|entity| {
                            api_value!({
                                "entity": entity.to_bits(),
                                "name": world.get::<Name>(*entity).map(Name::as_str),
                                "usd_path": world
                                    .get::<UsdPrimPath>(*entity)
                                    .map(|path| path.path.as_str()),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let Some(mut causal_sinks) =
            QueryState::<(), With<lunco_port_core::CausalStateSink>>::try_new(world)
        else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "CosimStatus: causal sink query is unavailable",
            );
        };
        let causal_sink_count = causal_sinks.iter(world).count();
        let synchronization = api_value!({
            "barrier_held": barrier.held,
            "active_participants": barrier.active_participants,
            "shared_clock_participants": barrier.shared_clock_participants,
            "worst_lag_secs": barrier.worst_lag_secs,
            "worst_entity": barrier.worst_entity.map(Entity::to_bits),
            "topology_ready": topology_ready,
            "causal_participant_count": causal_participant_count,
            "causal_participants": causal_participants,
            "causal_sink_count": causal_sink_count,
        });
        let initialization = lunco_usd_sim_cosim::last_coupled_initialization(world)
            .map(|receipt| api_value!({
                "scene_generation": receipt.scene_generation,
                "solver_id": receipt.solver.solver_id.as_str(),
                "construction_profile": construction_profile_to_api_value(receipt.construction_profile),
            })).unwrap_or(ApiValue::Unit);
        api_ok(api_value!({
            "entities": entities,
            "entity_count": entity_count,
            "synchronization": synchronization,
            "modelica_step_profile": modelica_step_profile,
            "last_coupled_initialization": initialization,
            "values_included": include_values,
            "entities_included": include_entities,
        }))
    }
}

/// API query provider for the native binding transaction. `CosimStatus` only
/// covers solver participants; this query exposes the other admission gates
/// that can legitimately keep the world ticket open (deferred USD stages,
/// joints, wheels, and differentials).
pub struct BindingStatusProvider;

impl lunco_api::ApiQueryProvider for BindingStatusProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "BindingStatus"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let Some(mut awaiting_query) =
            QueryState::<&UsdPrimPath, With<UsdSceneAwaitingStage>>::try_new(world)
        else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: awaiting-stage query is unavailable",
            );
        };
        let awaiting = awaiting_query
            .iter(world)
            .map(|path| path.path.clone())
            .collect::<Vec<_>>();
        let Some(mut pending_joints_query) = QueryState::<
            (
                Entity,
                &UsdPrimPath,
                &lunco_usd_avian_contracts::PendingUsdJoint,
                Option<&lunco_core::Provenance>,
                Option<&lunco_core::GlobalEntityId>,
                Has<UsdInstanceRoot>,
            ),
            With<lunco_usd_avian_contracts::PendingUsdJoint>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: pending-joint query is unavailable",
            );
        };
        let pending_joints = pending_joints_query
            .iter(world)
            .map(|(entity, path, joint, provenance, gid, is_instance_root)| {
                api_value!({
                    "entity": entity.to_bits(),
                    "path": path.path.clone(),
                    "stage": format!("{:?}", path.stage_handle),
                    "joint_type": joint.joint_type.clone(),
                    "body0": joint.body0_path.clone(),
                    "body1": joint.body1_path.clone(),
                    "provenance": provenance.map(|value| format!("{value:?}")),
                    "gid": gid.map(|value| value.get()),
                    "instance_root": is_instance_root,
                })
            })
            .collect::<Vec<_>>();
        let Some(mut pending_differentials_query) =
            QueryState::<&UsdPrimPath, With<PendingDifferential>>::try_new(world)
        else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: pending-differential query is unavailable",
            );
        };
        let pending_differentials = pending_differentials_query
            .iter(world)
            .map(|path| path.path.clone())
            .collect::<Vec<_>>();

        let pending_body_paths = pending_joints
            .iter()
            .filter_map(|joint| {
                Some([
                    joint.get("body0")?.as_str()?.to_owned(),
                    joint.get("body1")?.as_str()?.to_owned(),
                ])
            })
            .flatten()
            .collect::<std::collections::BTreeSet<_>>();
        let Some(mut bodies_query) = QueryState::<(
            Entity,
            &UsdPrimPath,
            Option<&avian3d::prelude::RigidBody>,
            Option<&avian3d::prelude::Position>,
            Option<&avian3d::prelude::RigidBodyDisabled>,
            Option<&lunco_usd_avian_core::BridgeShadow>,
            Option<&lunco_core::Provenance>,
            Option<&lunco_core::GlobalEntityId>,
            Has<UsdInstanceRoot>,
        )>::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: body query is unavailable",
            );
        };
        let bodies = bodies_query
            .iter(world)
            .filter(|(_, path, _, _, _, _, _, _, _)| pending_body_paths.contains(&path.path))
            .map(
                |(
                    entity,
                    path,
                    body,
                    position,
                    disabled,
                    shadow,
                    provenance,
                    gid,
                    is_instance_root,
                )| {
                    api_value!({
                        "entity": entity.to_bits(),
                        "path": path.path.clone(),
                        "stage": format!("{:?}", path.stage_handle),
                        "rigid_body": body.map(|body| format!("{body:?}")),
                        "has_position": position.is_some(),
                        "disabled": disabled.is_some(),
                        "shadow_seeded": shadow.map(|shadow| shadow.is_seeded()),
                        "provenance": provenance.map(|value| format!("{value:?}")),
                        "gid": gid.map(|value| value.get()),
                        "instance_root": is_instance_root,
                    })
                },
            )
            .collect::<Vec<_>>();

        let mut non_terminal_models = Vec::new();
        let Some(mut models) = QueryState::<
            (&Name, Option<&ModelicaModel>, Option<&SimComponent>),
            With<UsdSourcedCosim>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: model query is unavailable",
            );
        };
        for (name, model, component) in models.iter(world) {
            if !modelica_models_terminal(std::iter::once((model, component))) {
                non_terminal_models.push(api_value!({
                    "name": name.as_str(),
                    "has_model": model.is_some(),
                    "has_simcomponent": component.is_some(),
                    "status": component.map(|c| format!("{:?}", c.status)),
                }));
            }
        }

        let Some(mut connections_count_query) =
            QueryState::<(), With<SimConnection>>::try_new(world)
        else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: connection query is unavailable",
            );
        };
        let connection_count = connections_count_query.iter(world).count();
        // `connection_count` alone cannot distinguish a correctly derived wire
        // from a wire that is still pending or bound to the wrong endpoint. Keep
        // the complete, generic edge inventory behind the same read-only API so
        // callers can diagnose authored USD topology without log scraping or
        // campaign-specific probes.
        let Some(mut connection_specs_query) = QueryState::<
            (
                Entity,
                &SimConnection,
                Option<&ConnectionBinding>,
                Has<BoundConnection>,
            ),
            With<SimConnection>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: connection detail query is unavailable",
            );
        };
        let connection_specs = connection_specs_query
            .iter(world)
            .map(|(edge, spec, binding, bound)| {
                let endpoint = |entity: Entity| {
                    api_value!({
                        "entity": entity.to_bits(),
                        "name": world.get::<Name>(entity).map(|name| name.as_str()),
                        "usd_path": world
                            .get::<UsdPrimPath>(entity)
                            .map(|path| path.path.as_str()),
                    })
                };
                api_value!({
                    "edge": edge.to_bits(),
                    "source": endpoint(spec.start_element),
                    "source_port": spec.start_connector.clone(),
                    "source_is_input": spec.start_is_input,
                    "sink": endpoint(spec.end_element),
                    "sink_port": spec.end_connector.clone(),
                    "scale": spec.scale,
                    "offset": spec.offset,
                    "binding": binding.map(|value| format!("{value:?}")),
                    "bound": bound,
                })
            })
            .collect::<Vec<_>>();
        let Some(mut pending_revolute_query) = QueryState::<
            (),
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::RevoluteJoint>>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: pending revolute-joint query is unavailable",
            );
        };
        let Some(mut pending_prismatic_query) = QueryState::<
            (),
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::PrismaticJoint>>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: pending prismatic-joint query is unavailable",
            );
        };
        let Some(mut pending_fixed_query) = QueryState::<
            (),
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::FixedJoint>>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: pending fixed-joint query is unavailable",
            );
        };
        let pending_avian_joints = api_value!({
            "revolute": pending_revolute_query.iter(world).count(),
            "prismatic": pending_prismatic_query.iter(world).count(),
            "fixed": pending_fixed_query.iter(world).count(),
        });
        let Some(mut pending_admission_query) = QueryState::<
            (
                Entity,
                &lunco_usd_avian_contracts::PendingJointAdmission,
                Option<&UsdPrimPath>,
            ),
            With<lunco_usd_avian_contracts::PendingJointAdmission>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: joint-admission query is unavailable",
            );
        };
        let pending_admission_details = pending_admission_query
            .iter(world)
            .map(|(joint_entity, pending, path)| {
                let body = |entity: Entity| {
                    let rb = world.get::<avian3d::prelude::RigidBody>(entity);
                    let body_path = world.get::<UsdPrimPath>(entity);
                    api_value!({
                        "entity": entity.to_bits(),
                        "path": body_path.map(|value| value.path.clone()),
                        "rigid_body": rb.map(|value| format!("{value:?}")),
                        "has_solver_body": world
                            .get::<avian3d::dynamics::solver::solver_body::SolverBodyIndex>(entity)
                            .is_some_and(|index| world.get_resource::<avian3d::dynamics::solver::solver_body::SolverBodies>()
                                .is_some_and(|bodies| bodies.get_entity(*index) == Some(entity))),
                        "has_island_node": world
                            .get::<avian3d::dynamics::solver::islands::BodyIslandNode>(entity)
                            .is_some(),
                        "disabled": world
                            .get::<avian3d::prelude::RigidBodyDisabled>(entity)
                            .is_some(),
                        "ecs_disabled": world
                            .get::<bevy::ecs::entity_disabling::Disabled>(entity)
                            .is_some(),
                    })
                };
                api_value!({
                    "joint_entity": joint_entity.to_bits(),
                    "joint_path": path.map(|value| value.path.clone()),
                    "body0": body(pending.body0),
                    "body1": body(pending.body1),
                })
            })
            .collect::<Vec<_>>();
        let Some(mut admitted_revolute_query) = QueryState::<
            (),
            (
                With<avian3d::prelude::RevoluteJoint>,
                Without<avian3d::prelude::JointDisabled>,
            ),
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: admitted revolute-joint query is unavailable",
            );
        };
        let Some(mut admitted_prismatic_query) = QueryState::<
            (),
            (
                With<avian3d::prelude::PrismaticJoint>,
                Without<avian3d::prelude::JointDisabled>,
            ),
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: admitted prismatic-joint query is unavailable",
            );
        };
        let Some(mut admitted_fixed_query) = QueryState::<
            (),
            (
                With<avian3d::prelude::FixedJoint>,
                Without<avian3d::prelude::JointDisabled>,
            ),
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "BindingStatus: admitted fixed-joint query is unavailable",
            );
        };
        let admitted_avian_joints = api_value!({
            "revolute": admitted_revolute_query.iter(world).count(),
            "prismatic": admitted_prismatic_query.iter(world).count(),
            "fixed": admitted_fixed_query.iter(world).count(),
        });
        let wait_open = world.get_resource::<BindingEpochWait>().is_some();
        let dirty = world
            .get_resource::<BindingEpochDirty>()
            .is_some_and(|dirty| dirty.0);
        let physics_paused = world
            .get_resource::<Time<avian3d::prelude::Physics>>()
            .is_some_and(|time| time.is_paused());
        let physics_holds = world
            .get_resource::<lunco_physics::PhysicsHolds>()
            .map(|holds| holds.reasons().collect::<Vec<_>>())
            .unwrap_or_default();
        let runtime_fault = world
            .get_resource::<lunco_core::RuntimeFaults>()
            .and_then(|faults| faults.first.as_ref())
            .map(|fault| {
                api_value!({
                    "kind": fault.kind,
                    "entity": fault.entity.map(Entity::to_bits),
                    "subject": fault.subject.clone(),
                    "detail": fault.detail.clone(),
                })
            });

        api_ok(api_value!({
            "wait_open": wait_open,
            "dirty": dirty,
            "connection_count": connection_count,
            "connections": connection_specs,
            "pending_avian_joints": pending_avian_joints,
            "admitted_avian_joints": admitted_avian_joints,
            "physics_paused": physics_paused,
            "physics_holds": physics_holds,
            "runtime_fault": runtime_fault,
            "pending_admission_details": pending_admission_details,
            "awaiting": awaiting,
            "pending_joints": pending_joints,
            "bodies": bodies,
            "pending_differentials": pending_differentials,
            "non_terminal_models": non_terminal_models,
        }))
    }
}

/// Read-only camera/avatar inventory for diagnosing scene lifecycle failures.
///
/// [`lunco_api::ApiEntityRegistry`] is intentionally keyed by stable USD identity,
/// so two accidental ECS projections of the same prim collapse to one row in
/// `ListEntities`. This query instead enumerates the live ECS candidates by their
/// transient entity id and reports the roles that can make a duplicate visible.
/// It intentionally includes every `SceneCamera` intent, whether or not the
/// render host has attached Bevy's `Camera` component; unrelated render-only
/// cameras are not viewport candidates and are excluded.
pub struct SceneCameraAuditProvider;

impl lunco_api::ApiQueryProvider for SceneCameraAuditProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "SceneCameraAudit"
    }

    fn schema(&self) -> lunco_api_core::ApiQuerySchema {
        lunco_api_core::ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some("Read scene-camera identities and optional native directional-shadow inputs.".to_owned()),
            parameters: Some(vec![lunco_api_core::ApiQueryParameterSchema {
                name: "shadow_inputs".to_owned(),
                type_name: "bool".to_owned(),
                required: false,
                description: "Include exact native f32 cascade matrices and candidate caster fingerprints. Omitted means false. This is diagnostic candidacy, not render-cache admission.".to_owned(),
                allowed_values: None,
            }, lunco_api_core::ApiQueryParameterSchema {
                name: "shadow_caster_offset".to_owned(), type_name: "usize".to_owned(), required: false,
                description: "First candidate in each map's sorted raw-pose page. Omitted means zero; requires shadow_inputs: true.".to_owned(), allowed_values: None,
            }, lunco_api_core::ApiQueryParameterSchema {
                name: "shadow_caster_limit".to_owned(), type_name: "usize".to_owned(), required: false,
                description: "Raw candidate poses per map, 0 through 64. Omitted means zero (fingerprints only); requires shadow_inputs: true.".to_owned(), allowed_values: None,
            }]),
            exactly_one_of: Vec::new(),
            response: Some("{ count, candidates, shadow_inputs?: { host_frame, native_types_registered, lights } }. host_frame is the optional native main-loop frame counter, not an FPS sample. Native entity and asset identities are process-scoped; missing native data is unit, never an invented identity or empty caster list.".to_owned()),
        }
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let include_shadow_inputs = match params.get("shadow_inputs") {
            None => false,
            Some(ApiValue::Bool(value)) => *value,
            Some(_) => {
                return api_error(
                    ApiErrorCode::DeserializationError,
                    "SceneCameraAudit: shadow_inputs must be a boolean",
                );
            }
        };
        let caster_page = shadow_inputs::page_options(params, include_shadow_inputs)?;
        let Some(mut query) = QueryState::<
            (
                Entity,
                Option<&Name>,
                Option<&UsdPrimPath>,
                Option<&bevy::camera::Camera>,
                Option<&bevy::camera::RenderTarget>,
                Has<SceneCamera>,
                Has<MountFollower>,
                Has<Embodiment>,
                Has<LocalEmbodiment>,
                Option<&GlobalTransform>,
                Option<&bevy::camera::Projection>,
            ),
            With<SceneCamera>,
        >::try_new(world) else {
            return api_error(
                lunco_api_core::ApiErrorCode::InternalError,
                "SceneCameraAudit: ECS query is unavailable",
            );
        };
        let mut candidates: Vec<_> = query
            .iter(world)
            .map(
                |(entity, name, prim, camera, target, scene_camera, mounted, avatar, local, transform, projection)| {
                    api_value!({
                        "entity": entity.to_bits(),
                        "name": name.map(|n| n.as_str()).unwrap_or_default(),
                        "usd_path": prim.map(|p| p.path.as_str()),
                        "stage": prim.map(|p| format!("{:?}", p.stage_handle.id())),
                        "scene_camera": scene_camera,
                        "mounted_camera": mounted,
                        "avatar": avatar,
                        "local_avatar": local,
                        "world_translation": transform.map(|transform| transform.translation().to_array()),
                        "world_forward": transform.map(|transform| transform.forward().to_array()),
                        "projection": projection.map(|projection| format!("{projection:?}")),
                        // Headless production runs intentionally omit Bevy's
                        // render `Camera` component, but the render-free
                        // `SceneCamera` intent is still the authoritative
                        // viewport candidate. Keep the audit useful in both
                        // worlds instead of making headless diagnostics report
                        // an empty candidate set.
                        "render_camera": camera.is_some(),
                        "camera_active": camera.is_some_and(|camera| camera.is_active),
                        "camera_output_mode": camera.map(|camera| match camera.output_mode {
                            bevy::camera::CameraOutputMode::Write { .. } => "write",
                            bevy::camera::CameraOutputMode::Skip => "skip",
                        }),
                        "render_target": target.map(|target| match target {
                            bevy::camera::RenderTarget::Window(_) => "window",
                            bevy::camera::RenderTarget::Image(_) => "image",
                            bevy::camera::RenderTarget::TextureView(_) => "texture_view",
                            bevy::camera::RenderTarget::None { .. } => "none",
                        }),
                        "physical_target_size": camera
                            .and_then(|camera| camera.physical_target_size())
                            .map(|size| [size.x, size.y]),
                        "physical_viewport_size": camera
                            .and_then(|camera| camera.physical_viewport_size())
                            .map(|size| [size.x, size.y]),
                    })
                },
            )
            .collect();
        candidates.sort_by_key(|row| row.get("entity").and_then(api_u64));
        let mut result = vec![
            ("count".to_owned(), api_value!(candidates.len())),
            ("candidates".to_owned(), api_value!(candidates)),
        ];
        if include_shadow_inputs {
            result.push((
                "shadow_inputs".to_owned(),
                shadow_inputs::snapshot(world, &caster_page),
            ));
        }
        api_ok(ApiValue::Map(result))
    }
}
