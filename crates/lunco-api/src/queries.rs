use bevy::prelude::*;
use lunco_api_core::{
    ApiErrorCode, ApiQueryParameterSchema, ApiQuerySchema, ApiResponse, ApiValue, ApiValueError,
    IntoApiValue, api_value_from_serializable, api_value_from_u64,
};
use lunco_core::GlobalEntityIndex;
use lunco_engineering_values::{Unit, UnitReference, UnitScaleExactness};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub use lunco_core::WorldOwner;

pub mod ports;
pub use ports::{ReadActuatorStatusProvider, ReadPortsBatchProvider};
pub mod modelica;
pub use modelica::ReadModelicaStepSamplesProvider;
mod performance;
pub use performance::EnginePerformanceProvider;
mod schedules;
pub(crate) use schedules::install as install_schedule_inventory;
pub use schedules::{ScheduleInventory, ScheduleInventoryEntry, ScheduleInventoryProvider};

pub(crate) fn query_schema(
    name: &'static str,
    description: &'static str,
    parameters: Vec<ApiQueryParameterSchema>,
    response: impl Into<String>,
) -> ApiQuerySchema {
    ApiQuerySchema {
        name: name.to_owned(),
        description: Some(description.to_owned()),
        parameters: Some(parameters),
        exactly_one_of: Vec::new(),
        response: Some(response.into()),
    }
}

pub(crate) fn required_parameter(
    name: &str,
    type_name: &str,
    description: &str,
) -> ApiQueryParameterSchema {
    ApiQueryParameterSchema {
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        required: true,
        description: description.to_owned(),
        allowed_values: None,
    }
}

/// Typed result from a read-only API query provider.
pub type ApiQueryResult = Result<Option<ApiValue>, ApiQueryError>;

/// A provider rejection or failure before external serialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiQueryError {
    pub code: ApiErrorCode,
    pub message: String,
}

impl ApiQueryError {
    /// Create a typed provider error.
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<ApiValueError> for ApiQueryError {
    fn from(error: ApiValueError) -> Self {
        Self::new(ApiErrorCode::InternalError, error.to_string())
    }
}

/// Simulation read footprint declared by an API query owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimulationQueryReadScope {
    /// The provider reads live state belonging to specific stable entities.
    EntityTargets,
    /// The provider reads the committed scene revision bound to the Twin.
    SceneGeneration,
    /// The provider reads a broader owner snapshot named in the scenario plan.
    ScenarioDeclared,
}

/// Read-only structured provider for one named API query.
pub trait ApiQueryProvider: Send + Sync + 'static {
    /// Stable name matched against the command field of `ExecuteCommand`.
    fn name(&self) -> &'static str;

    /// The World that executes this query. Simulation queries read causal
    /// state at a tick boundary; window queries read presentation state.
    fn owner(&self) -> WorldOwner;

    /// Whether each World holds its own copy of what this query reads, so a
    /// script's synchronous read is answered by its own World. Transports and
    /// requested reads still reach [`Self::owner`].
    fn scripts_read_own_world(&self) -> bool {
        false
    }

    /// Machine-readable input and response contract for API schema discovery.
    /// Providers that have not declared one remain discoverable by name, with
    /// `parameters` and `response` unset.
    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: None,
            parameters: None,
            exactly_one_of: Vec::new(),
            response: None,
        }
    }

    /// Return how simulation callers account for this provider's reads.
    ///
    /// Unspecified providers conservatively require their public name in the
    /// scenario's `query_reads` plan. Entity owners may report target ids, and
    /// scene owners may bind reads to the committed Twin generation.
    fn simulation_read_scope(&self, _params: &ApiValue) -> SimulationQueryReadScope {
        SimulationQueryReadScope::ScenarioDeclared
    }

    /// Stable live-entity identities whose state affects this query result.
    ///
    /// Scripting validates these reads against the active scenario's
    /// `simulation_dependencies` plan before calling `execute`, in addition to
    /// enforcing the provider's `simulation_read_scope`. Providers that read
    /// one or more specific entities must report those identities here.
    /// Queries over broader world or document snapshots use `ScenarioDeclared`;
    /// an empty result does not describe those aggregate reads.
    fn simulation_entity_reads(&self, _params: &ApiValue) -> Vec<lunco_core::GlobalEntityId> {
        Vec::new()
    }

    /// Execute against an immutable ECS world using typed parameters.
    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult;
}

/// Registry of named read-only providers.
#[derive(Resource, Default)]
pub struct ApiQueryRegistry {
    providers: HashMap<String, Arc<dyn ApiQueryProvider>>,
}

impl ApiQueryRegistry {
    /// Register a provider; duplicate public names are startup errors.
    pub fn register<P: ApiQueryProvider>(&mut self, provider: P) {
        let name = provider.name();
        assert!(
            !self.providers.contains_key(name),
            "duplicate API query provider registration: {name}"
        );
        self.providers.insert(name.to_owned(), Arc::new(provider));
    }

    /// Look up a provider by its public name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn ApiQueryProvider>> {
        self.providers.get(name).cloned()
    }

    /// Iterate the registered public names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.providers.keys().map(String::as_str)
    }

    /// Return discoverable provider contracts in name order.
    pub fn schemas(&self) -> Vec<ApiQuerySchema> {
        let mut schemas = self
            .providers
            .values()
            .map(|provider| provider.schema())
            .collect::<Vec<_>>();
        schemas.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        schemas
    }
}

/// Execute a provider for an in-process caller.
pub fn execute_query_value(world: &World, name: &str, params: &ApiValue) -> ApiQueryResult {
    let provider = world
        .get_resource::<ApiQueryRegistry>()
        .and_then(|registry| registry.get(name))
        .ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::CommandNotFound,
                format!("query '{name}' is not registered"),
            )
        })?;
    provider.execute(world, params)
}

/// Adapt a provider result to the typed API response channel.
pub fn execute_query_response(
    provider: &dyn ApiQueryProvider,
    world: &World,
    params: &ApiValue,
) -> ApiResponse {
    query_result_response(provider.execute(world, params))
}

/// Adapt a provider result, local or routed, to the typed API response.
pub fn query_result_response(result: ApiQueryResult) -> ApiResponse {
    match result {
        Ok(value) => ApiResponse::Ok { data: value },
        Err(error) => ApiResponse::error(error.code, error.message),
    }
}

/// Read a required unsigned integer parameter.
pub fn api_param_u64(params: &ApiValue, name: &str) -> Option<u64> {
    api_value_u64(params.get(name)?)
}

pub(crate) fn api_value_u64(value: &ApiValue) -> Option<u64> {
    match value {
        ApiValue::Int(value) => u64::try_from(*value).ok(),
        ApiValue::UInt(value) => Some(*value),
        _ => None,
    }
}

/// Read a floating-point parameter from either signed integers or floats.
pub fn api_param_f64(params: &ApiValue, name: &str) -> Option<f64> {
    params.get(name).and_then(ApiValue::as_f64)
}

/// Read a string parameter without coercing another value type.
pub fn api_param_str<'a>(params: &'a ApiValue, name: &str) -> Option<&'a str> {
    params.get(name).and_then(ApiValue::as_str)
}

/// Read a boolean parameter without coercing an integer.
pub fn api_param_bool(params: &ApiValue, name: &str) -> Option<bool> {
    match params.get(name)? {
        ApiValue::Bool(value) => Some(*value),
        _ => None,
    }
}

/// Read an array parameter.
pub fn api_param_array<'a>(params: &'a ApiValue, name: &str) -> Option<&'a [ApiValue]> {
    match params.get(name)? {
        ApiValue::Array(values) => Some(values),
        _ => None,
    }
}

/// Plugin that installs the query registry and generic document-diagnostics
/// query. API-capable composition roots add it explicitly; domain API adapters
/// then register their own providers in the shared registry.
pub struct ApiQueryRegistryPlugin;

impl Plugin for ApiQueryRegistryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ApiQueryRegistry>();
        app.init_resource::<lunco_doc_bevy::DocumentDiagnostics>();
        let mut registry = app.world_mut().resource_mut::<ApiQueryRegistry>();
        if registry.get("GetDiagnostics").is_none() {
            registry.register(crate::diagnostics::GetDiagnosticsProvider);
        }
    }
}

/// `ReadPorts` — selected exposed ports on an entity, by `api_id`. A one-shot
/// read of the same `PortRegistry` backends the telemetry stream samples — the
/// direct alternative to subscribing. Select names discovered through
/// `ListPorts`; this keeps high-cardinality entities bounded in script values.
/// params: `{ api_id: u64, port_names: string[], direction?: "in" | "out" }` ·
/// one row for each name, returns:
/// `{ api_id, ports: [{ name, value, direction, metadata }] }`
pub struct ReadPortsProvider;

/// Maximum number of distinct port names accepted by one port-read target.
pub(crate) const MAX_PORT_READ_NAMES: usize = 128;

/// Maximum number of returned port rows in one single or batch read.
pub(crate) const MAX_PORT_READ_ROWS: usize = 128;

pub(super) fn port_unit_api_schema() -> &'static str {
    "{ id, definition: { symbol, dimension_si: [i8; 7], angle_power: i32, relative_quantity: bool, scale_to_si, offset_to_si, scale_exactness } | () } | ()"
}

pub(super) fn port_metadata_api_schema() -> String {
    format!(
        "{{ type, unit: {}, frame: string | (), range, source, authority, writable }}",
        port_unit_api_schema()
    )
}

pub(super) fn port_info_api_schema() -> String {
    format!(
        "{{ name, value: f64 | (), direction, metadata: {} }}",
        port_metadata_api_schema()
    )
}

/// Convert a resolved unit definition into the stable port-query wire shape.
pub(super) fn unit_definition_to_api_value(unit: &Unit) -> ApiValue {
    let dimension = unit.dimension().0;
    ApiValue::map([
        ("symbol", ApiValue::str(unit.symbol())),
        (
            "dimension_si",
            ApiValue::Array(
                dimension
                    .into_iter()
                    .map(IntoApiValue::into_api_value)
                    .collect(),
            ),
        ),
        ("angle_power", unit.angle_power().into_api_value()),
        (
            "relative_quantity",
            unit.relative_quantity().into_api_value(),
        ),
        ("scale_to_si", unit.scale_to_si().into_api_value()),
        ("offset_to_si", unit.offset_to_si().into_api_value()),
        (
            "scale_exactness",
            ApiValue::str(match unit.scale_exactness() {
                UnitScaleExactness::Exact => "exact",
                UnitScaleExactness::Approximate => "approximate",
                UnitScaleExactness::Unspecified => "unspecified",
            }),
        ),
    ])
}

/// Convert a unit identity into the stable port-query wire shape.
pub(super) fn unit_reference_to_api_value(unit: Option<&UnitReference>) -> ApiValue {
    match unit {
        Some(unit) => ApiValue::map([
            ("id", ApiValue::str(unit.id())),
            (
                "definition",
                unit.definition()
                    .map(unit_definition_to_api_value)
                    .unwrap_or(ApiValue::Unit),
            ),
        ]),
        None => ApiValue::Unit,
    }
}

pub(super) fn coordinate_frame_to_api_value(
    frame: Option<&lunco_engineering_values::CoordinateFrameId>,
) -> ApiValue {
    frame
        .map(|frame| ApiValue::str(frame.as_str()))
        .unwrap_or(ApiValue::Unit)
}

/// Convert owner-provided port metadata to the canonical API representation.
///
/// `ReadPorts`, `ListPorts`, and causal-owner inspection use this projection so
/// units, frames, bounds, and write authority have one wire contract.
pub fn port_metadata_to_api_value(metadata: &lunco_port_core::ports::PortMetadata) -> ApiValue {
    let range = match (metadata.min, metadata.max) {
        (Some(min), Some(max)) => {
            ApiValue::map([("min", ApiValue::Float(min)), ("max", ApiValue::Float(max))])
        }
        (Some(min), None) => ApiValue::map([("min", ApiValue::Float(min))]),
        (None, Some(max)) => ApiValue::map([("max", ApiValue::Float(max))]),
        (None, None) => ApiValue::Unit,
    };

    ApiValue::map([
        ("type", ApiValue::str(metadata.value_type.as_str())),
        ("unit", unit_reference_to_api_value(metadata.unit.as_ref())),
        (
            "frame",
            coordinate_frame_to_api_value(metadata.frame.as_ref()),
        ),
        ("range", range),
        ("source", ApiValue::str(metadata.source.as_ref())),
        ("authority", ApiValue::str(metadata.authority.as_ref())),
        ("writable", ApiValue::Bool(metadata.writable)),
    ])
}

/// Convert a port direction to the stable wire representation used by port APIs.
pub fn port_direction_to_api_value(direction: lunco_port_core::ports::PortDirection) -> ApiValue {
    ApiValue::str(match direction {
        lunco_port_core::ports::PortDirection::In => "in",
        lunco_port_core::ports::PortDirection::Out => "out",
        lunco_port_core::ports::PortDirection::InOut => "inout",
    })
}

/// Convert one port reading and its owner metadata to the canonical API shape.
pub fn port_info_to_api_value(port: &lunco_port_core::ports::PortInfo) -> ApiValue {
    ApiValue::map([
        ("name", ApiValue::str(port.name.clone())),
        (
            "value",
            port.value
                .map(IntoApiValue::into_api_value)
                .unwrap_or(ApiValue::Unit),
        ),
        ("direction", port_direction_to_api_value(port.direction)),
        ("metadata", port_metadata_to_api_value(&port.metadata)),
    ])
}

pub(crate) fn parse_port_names(
    params: &ApiValue,
    query_name: &str,
) -> Result<Vec<String>, ApiQueryError> {
    parse_selected_names(params, "port_names", query_name)
}

/// Read the required parameter `field_name`: at least one and at most
/// `MAX_PORT_READ_NAMES` distinct, non-empty names.
pub fn parse_selected_names(
    params: &ApiValue,
    field_name: &str,
    query_name: &str,
) -> Result<Vec<String>, ApiQueryError> {
    let raw_names = api_param_array(params, field_name).ok_or_else(|| {
        ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            format!("{query_name}: `{field_name}` (string[]) required"),
        )
    })?;
    if raw_names.is_empty() || raw_names.len() > MAX_PORT_READ_NAMES {
        return Err(ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            format!("{query_name}: `{field_name}` must contain 1..={MAX_PORT_READ_NAMES} names"),
        ));
    }

    let mut names = Vec::with_capacity(raw_names.len());
    let mut seen = HashSet::with_capacity(raw_names.len());
    for raw_name in raw_names {
        let Some(name) = raw_name.as_str() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query_name}: every `{field_name}` entry must be a string"),
            ));
        };
        if name.trim().is_empty() {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query_name}: `{field_name}` entries must not be empty"),
            ));
        }
        if !seen.insert(name) {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query_name}: duplicate `{field_name}` value `{name}`"),
            ));
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

/// The side a port read asks for. One name can be an input and an output at
/// once, such as a joint's commanded and measured `angle`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortReadSide {
    /// The output, or the input of a name that has no output.
    Value,
    Input,
    Output,
}

impl PortReadSide {
    fn accepts(self, direction: lunco_port_core::ports::PortDirection) -> bool {
        use lunco_port_core::ports::PortDirection;
        match self {
            Self::Value | Self::Output => direction != PortDirection::In,
            Self::Input => direction != PortDirection::Out,
        }
    }
}

/// Description of the optional `direction` of a port read.
pub(crate) const PORT_READ_DIRECTION: &str = "Side to read of a name that is both an input and an output: `in` or `out`. Omitted, a name gives its output, or its input when it has no output.";

/// Parse the optional `direction` of a port read.
pub(crate) fn parse_port_side(
    params: &ApiValue,
    query_name: &str,
) -> Result<PortReadSide, ApiQueryError> {
    match params.get("direction") {
        None | Some(ApiValue::Unit) => Ok(PortReadSide::Value),
        Some(value) => match value.as_str() {
            Some("in") => Ok(PortReadSide::Input),
            Some("out") => Ok(PortReadSide::Output),
            _ => Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query_name}: `direction` must be \"in\" or \"out\""),
            )),
        },
    }
}

/// Read one row for each requested name, in the requested order: the row of the
/// owner that wires and writes use for that side of the name.
pub(crate) fn read_entity_ports(
    world: &World,
    registry: &lunco_port_core::ports::PortRegistry,
    entity: Entity,
    requested_names: &[String],
    side: PortReadSide,
) -> Result<Vec<ApiValue>, String> {
    // Rows come in owner precedence, so the first of a side is its winner.
    let infos = registry.entity_port_infos_for_names(world, entity, requested_names);
    requested_names
        .iter()
        .map(|requested| {
            let mut rows = infos.iter().filter(|port| port.name == *requested);
            let row = rows.clone().find(|port| side.accepts(port.direction));
            let row = match side {
                PortReadSide::Value => row.or_else(|| rows.next()),
                PortReadSide::Input | PortReadSide::Output => row,
            };
            row.map(port_info_to_api_value).ok_or_else(|| {
                let kind = match side {
                    PortReadSide::Value => "port",
                    PortReadSide::Input => "input",
                    PortReadSide::Output => "output",
                };
                format!("requested {kind} `{requested}` is not declared on the entity")
            })
        })
        .collect()
}

impl ApiQueryProvider for ReadPortsProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ReadPorts"
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some("Read selected declared ports and owner-provided value contracts for one stable entity identity.".to_owned()),
            parameters: Some(vec![
                ApiQueryParameterSchema {
                    name: "api_id".to_owned(),
                    type_name: "u64".to_owned(),
                    required: true,
                    description: "Stable entity identity whose ports are read.".to_owned(),
                    allowed_values: None,
                },
                ApiQueryParameterSchema {
                    name: "port_names".to_owned(),
                    type_name: "string[]".to_owned(),
                    required: true,
                    description: format!("Distinct names discovered with ListPorts; 1..={MAX_PORT_READ_NAMES} entries."),
                    allowed_values: None,
                },
                ApiQueryParameterSchema {
                    name: "direction".to_owned(),
                    type_name: "string".to_owned(),
                    required: false,
                    description: PORT_READ_DIRECTION.to_owned(),
                    allowed_values: Some(vec!["in".to_owned(), "out".to_owned()]),
                },
            ]),
            exactly_one_of: Vec::new(),
            response: Some(format!("{{ api_id, ports: [{}] }}", port_info_api_schema())),
        }
    }

    fn simulation_read_scope(&self, _params: &ApiValue) -> SimulationQueryReadScope {
        SimulationQueryReadScope::EntityTargets
    }

    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<lunco_core::GlobalEntityId> {
        api_param_u64(params, "api_id")
            .map(lunco_core::GlobalEntityId::from_raw)
            .into_iter()
            .collect()
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let port_names = parse_port_names(params, self.name())?;
        let side = parse_port_side(params, self.name())?;
        let Some(api_id) = api_param_u64(params, "api_id") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "ReadPorts: `api_id` (u64) required",
            ));
        };
        let gid = lunco_core::GlobalEntityId::from_raw(api_id);
        let Some(entities) = world.get_resource::<GlobalEntityIndex>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadPorts: GlobalEntityIndex resource is not present",
            ));
        };
        let Some(entity) = entities.resolve(&gid) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("ReadPorts: no entity for api_id {api_id}"),
            ));
        };
        // Share the registry snapshot before collecting owner metadata and
        // live samples from `&World`.
        let Some(registry) = world
            .get_resource::<lunco_port_core::ports::PortRegistry>()
            .cloned()
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadPorts: PortRegistry resource is not present",
            ));
        };
        let ports =
            read_entity_ports(world, &registry, entity, &port_names, side).map_err(|message| {
                ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    format!("ReadPorts: entity {api_id}: {message}"),
                )
            })?;
        Ok(Some(ApiValue::map([
            ("api_id", api_value_from_u64(api_id)),
            ("ports", ApiValue::Array(ports)),
        ])))
    }
}

/// `GetReadiness` — backs `GET /api/ready`. Reports whether simulation is holding
/// on any not-yet-satisfied readiness wait (scene load, program compile,
/// participant init) and enumerates what is still pending.
///
/// Combines the [`ReadinessRegistry`], owner-issued simulation preparation holds,
/// runtime faults, and presentation readiness (runtime UI mounted, the first
/// complete viewport frame, declared datasets). The `readiness.presentation`
/// policy marks each presentation item required or optional: a required item
/// keeps `ready` false and is listed in `presentation`; an optional one is
/// listed in `degraded` and does not. An untracked host reports
/// `ready: false, readiness_tracked: false`.
///
/// params: none · returns:
/// `application_available` is true when this request reaches the application
/// command/query loop, including while simulation is waiting or faulted.
/// `presentation_fault` is the first presentation-owned fault; it never holds
/// readiness or simulation.
/// `{ application_available, ready, world_hold, faulted, fault: {kind, subject, detail} | null,
///    presentation_fault: {kind, subject, detail} | null,
///    preparation_held, preparation: [reason],
///    presentation: [{kind, label, detail}], degraded: [{kind, label, detail}],
///    readiness_tracked, pending_count, pending: [{kind, subject, label, elapsed_s, action}] }`
pub struct ReadinessProvider;
impl ApiQueryProvider for ReadinessProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "GetReadiness"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        use lunco_readiness::{ReadinessRegistry, ReadinessState, Subject};
        let registry = world.get_resource::<ReadinessRegistry>();
        let fault = world
            .get_resource::<lunco_core::RuntimeFaults>()
            .and_then(|faults| faults.first.as_ref());
        let presentation_fault = world
            .get_resource::<lunco_core::PresentationFaults>()
            .and_then(|faults| faults.first.as_ref());
        let world_hold = world
            .get_resource::<ReadinessState>()
            .is_some_and(|s| s.world_hold);
        let pending: Vec<ApiValue> = registry
            .map(|r| {
                r.pending()
                    .map(|item| {
                        let subject = match item.subject {
                            Subject::World => ApiValue::str("world"),
                            // Entity bits are stable within the session; the
                            // richer `api_id` isn't worth a second registry lookup
                            // for a transient wait.
                            Subject::Entity(e) => {
                                ApiValue::map([("entity_bits", api_value_from_u64(e.to_bits()))])
                            }
                        };
                        ApiValue::map([
                            ("kind", ApiValue::str(item.kind)),
                            ("subject", subject),
                            ("label", ApiValue::str(item.label.clone())),
                            ("elapsed_s", ApiValue::Float(item.elapsed_s)),
                            ("action", ApiValue::str(item.action.name())),
                        ])
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut preparation: Vec<_> = world
            .get_resource::<lunco_core_runtime::SimulationProgress>()
            .map(|progress| {
                progress
                    .blockers()
                    .map(|blocker| ApiValue::str(blocker.reason.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(opens) = world.get_resource::<lunco_workspace::open::PendingTwinOpens>()
            && opens.is_replacement_pending()
        {
            preparation.push(ApiValue::str(if opens.is_scene_pending() {
                "Opening Twin for requested scene"
            } else if opens.is_replacement_committed() {
                "Preparing Twin startup"
            } else {
                "Opening Twin workspace"
            }));
        }
        if world
            .get_resource::<lunco_core::SceneTransitionCoordinator>()
            .is_some_and(lunco_core::SceneTransitionCoordinator::has_admitted)
        {
            preparation.push(ApiValue::str("Applying admitted scene transition"));
        }
        let mut presentation = Vec::new();
        let mut degraded = Vec::new();
        for item in world
            .get_resource::<lunco_readiness::presentation::PresentationReadiness>()
            .into_iter()
            .flat_map(|readiness| readiness.items())
        {
            let entry = ApiValue::map([
                ("kind", ApiValue::str(item.kind)),
                ("label", ApiValue::str(item.label.clone())),
                ("detail", ApiValue::str(item.detail.clone())),
            ]);
            match item.need {
                lunco_readiness::presentation::Need::Required => presentation.push(entry),
                lunco_readiness::presentation::Need::Optional => degraded.push(entry),
            }
        }
        let ready = registry.is_some()
            && presentation.is_empty()
            && pending.is_empty()
            && !world_hold
            && preparation.is_empty()
            && fault.is_none();
        let fault_value = |fault: &lunco_core::RuntimeFault| {
            ApiValue::map([
                ("kind", ApiValue::str(fault.kind)),
                ("subject", ApiValue::str(fault.subject.clone())),
                ("detail", ApiValue::str(fault.detail.clone())),
            ])
        };
        let fault = fault.map(fault_value);
        let presentation_fault = presentation_fault.map(fault_value);
        Ok(Some(ApiValue::map([
            ("application_available", ApiValue::Bool(true)),
            ("ready", ApiValue::Bool(ready)),
            ("world_hold", ApiValue::Bool(world_hold)),
            ("faulted", ApiValue::Bool(fault.is_some())),
            ("fault", fault.into_api_value()),
            ("presentation_fault", presentation_fault.into_api_value()),
            ("preparation_held", ApiValue::Bool(!preparation.is_empty())),
            ("preparation", ApiValue::Array(preparation)),
            ("presentation", ApiValue::Array(presentation)),
            ("degraded", ApiValue::Array(degraded)),
            ("readiness_tracked", ApiValue::Bool(registry.is_some())),
            ("pending_count", ApiValue::Int(pending.len() as i64)),
            ("pending", ApiValue::Array(pending)),
        ])))
    }
}

/// `ReadSessionInputStream` exposes the bounded typed input capture to API
/// clients and authored Rhai acceptance tests.
pub struct ReadSessionInputStreamProvider;

impl ApiQueryProvider for ReadSessionInputStreamProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ReadSessionInputStream"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let Some(stream) = world.get_resource::<lunco_core_session::SessionInputStream>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadSessionInputStream: SessionInputStream resource is not present",
            ));
        };
        let record_count = u64::try_from(stream.records().len()).map_err(|_| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadSessionInputStream: record count exceeds the API integer range",
            )
        })?;
        let record_limit = u64::try_from(stream.record_limit()).map_err(|_| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadSessionInputStream: record limit exceeds the API integer range",
            )
        })?;
        let records = stream
            .records()
            .iter()
            .map(api_value_from_serializable)
            .collect::<Result<Vec<_>, _>>()?;
        let state = match stream.state() {
            lunco_core_session::SessionInputStreamState::Idle => "idle",
            lunco_core_session::SessionInputStreamState::Recording => "recording",
            lunco_core_session::SessionInputStreamState::Complete => "complete",
            lunco_core_session::SessionInputStreamState::Failed => "failed",
        };

        Ok(Some(ApiValue::map([
            ("state", ApiValue::str(state)),
            (
                "capture_id",
                stream
                    .capture_id()
                    .map_or(ApiValue::Unit, api_value_from_u64),
            ),
            ("record_count", api_value_from_u64(record_count)),
            ("record_limit", api_value_from_u64(record_limit)),
            (
                "failure",
                stream.failure().map_or(ApiValue::Unit, ApiValue::str),
            ),
            ("records", ApiValue::Array(records)),
        ])))
    }
}

/// `NetworkStatus` reports this process's side of a network session: its role,
/// endpoint, connection state and last connection error, the sessions it knows
/// and which session controls which endpoint. A process without a window reads
/// listener admission and a peer's arrival here.
pub struct NetworkStatusProvider;

impl ApiQueryProvider for NetworkStatusProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "NetworkStatus"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        use lunco_core_session::{AuthorityRole, NetworkRole};
        fn missing(resource: &str) -> ApiQueryError {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                format!("NetworkStatus: {resource} resource is not present"),
            )
        }
        let role = world
            .get_resource::<NetworkRole>()
            .ok_or_else(|| missing("NetworkRole"))?;
        let status = world
            .get_resource::<lunco_core_session::NetStatus>()
            .ok_or_else(|| missing("NetStatus"))?;
        let local = world
            .get_resource::<lunco_core_session::LocalSession>()
            .ok_or_else(|| missing("LocalSession"))?;
        let registry = world
            .get_resource::<lunco_core_session::SessionRegistry>()
            .ok_or_else(|| missing("SessionRegistry"))?;
        let profiles = world
            .get_resource::<lunco_core_session::SessionProfiles>()
            .ok_or_else(|| missing("SessionProfiles"))?;
        let rbac = world
            .get_resource::<lunco_core_session::SessionRbac>()
            .ok_or_else(|| missing("SessionRbac"))?;
        let scene_admitted = world
            .get_resource::<lunco_core_session::ReplicatedScene>()
            .is_some_and(|scene| scene.0.is_some());

        // The host alone knows the wallets of its sessions; a client knows its own.
        let wallets = world
            .get_resource::<lunco_core_session::SessionWallets>()
            .ok_or_else(|| missing("SessionWallets"))?;
        let sign_in = world
            .get_resource::<lunco_core_session::LocalSignIn>()
            .ok_or_else(|| missing("LocalSignIn"))?;
        let text = |value: &Option<String>| value.as_ref().map_or(ApiValue::Unit, ApiValue::str);

        let mut session_ids: Vec<u64> = profiles
            .profiles
            .keys()
            .chain(rbac.sessions.keys())
            .copied()
            .collect();
        session_ids.sort_unstable();
        session_ids.dedup();
        let sessions = session_ids
            .into_iter()
            .map(|session| {
                let authority = rbac.sessions.get(&session).map(|user| match user.role {
                    AuthorityRole::Owner => "owner",
                    AuthorityRole::Operator => "operator",
                    AuthorityRole::Observer => "observer",
                    AuthorityRole::AiAgent => "ai_agent",
                });
                let wallet = wallets.get(lunco_command_contracts::SessionId(session));
                ApiValue::map([
                    ("session", api_value_from_u64(session)),
                    (
                        "wallet",
                        wallet.map_or(ApiValue::Unit, |w| ApiValue::str(&w.address)),
                    ),
                    (
                        "holder",
                        wallet
                            .and_then(|w| w.holder)
                            .map_or(ApiValue::Unit, ApiValue::Bool),
                    ),
                    (
                        "name",
                        profiles
                            .profiles
                            .get(&session)
                            .map_or(ApiValue::Unit, ApiValue::str),
                    ),
                    ("authority", authority.map_or(ApiValue::Unit, ApiValue::str)),
                ])
            })
            .collect();
        let mut owners = registry.snapshot();
        owners.sort_unstable();
        let control = owners
            .into_iter()
            .map(|(gid, session)| {
                ApiValue::map([
                    ("gid", api_value_from_u64(gid)),
                    ("session", api_value_from_u64(session)),
                ])
            })
            .collect();

        let refused = world
            .get_resource::<lunco_core_session::RefusedCommands>()
            .ok_or_else(|| missing("RefusedCommands"))?;
        let refused_commands = refused
            .recent()
            .map(|(command, reason)| {
                ApiValue::map([
                    ("command", ApiValue::str(command)),
                    ("reason", ApiValue::str(reason)),
                ])
            })
            .collect();

        Ok(Some(ApiValue::map([
            (
                "role",
                ApiValue::str(match role {
                    NetworkRole::Standalone => "standalone",
                    NetworkRole::Host => "host",
                    NetworkRole::Client => "client",
                }),
            ),
            ("endpoint", ApiValue::str(&status.endpoint)),
            ("connected", ApiValue::Bool(status.connected)),
            ("peers", api_value_from_u64(u64::from(status.peers))),
            (
                "host_rate_share",
                status
                    .host_rate_share
                    .map_or(ApiValue::Unit, ApiValue::Float),
            ),
            (
                "following",
                world
                    .get_resource::<lunco_core_session::FollowedUser>()
                    .and_then(|followed| followed.session)
                    .map_or(ApiValue::Unit, api_value_from_u64),
            ),
            ("last_error", ApiValue::str(&status.last_error)),
            ("invite_hint", ApiValue::str(&status.invite_hint)),
            (
                "link_request",
                status
                    .link_request
                    .as_ref()
                    .map_or(ApiValue::Unit, |link| ApiValue::str(&link.address)),
            ),
            ("local_session", api_value_from_u64(local.0.0)),
            ("wallet", text(&sign_in.wallet)),
            (
                "holder",
                wallets
                    .get(local.0)
                    .and_then(|w| w.holder)
                    .map_or(ApiValue::Unit, ApiValue::Bool),
            ),
            ("sign_in_page", text(&sign_in.page)),
            ("scene_admitted", ApiValue::Bool(scene_admitted)),
            ("sessions", ApiValue::Array(sessions)),
            ("control", ApiValue::Array(control)),
            ("refused_total", api_value_from_u64(refused.total)),
            ("refused", ApiValue::Array(refused_commands)),
        ])))
    }
}

/// `SessionValue` reads what the host's programs published under a `key` with
/// `PublishSessionValue`, on any peer. A key nobody published has no value.
pub struct SessionValueProvider;

impl ApiQueryProvider for SessionValueProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "SessionValue"
    }

    fn schema(&self) -> lunco_api_core::ApiQuerySchema {
        lunco_api_core::ApiQuerySchema {
            name: self.name().into(),
            description: Some(
                "Read a value the session host's programs published for every peer.".into(),
            ),
            parameters: Some(vec![lunco_api_core::ApiQueryParameterSchema {
                name: "key".into(),
                type_name: "string".into(),
                required: true,
                description: "Key given to PublishSessionValue".into(),
                allowed_values: None,
            }]),
            exactly_one_of: vec![],
            response: Some("{ value: the published value, absent when the key has none }".into()),
        }
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let key = api_param_str(params, "key").ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "SessionValue requires key",
            )
        })?;
        let values = world
            .get_resource::<lunco_core_session::SessionValues>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "SessionValue: SessionValues resource is not present",
                )
            })?;
        Ok(Some(match values.0.get(key) {
            Some(value) => {
                ApiValue::map([("value", lunco_api_core::telemetry_value_to_api_value(value))])
            }
            None => ApiValue::Map(Vec::new()),
        }))
    }
}

/// `ReadSessionInputArchiveExport` exposes the latest durable capture-export
/// status to API clients and authored Rhai acceptance tests.
pub struct ReadSessionInputArchiveExportProvider;

impl ApiQueryProvider for ReadSessionInputArchiveExportProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ReadSessionInputArchiveExport"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let Some(status) =
            world.get_resource::<lunco_core_session::SessionInputArchiveExportStatus>()
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadSessionInputArchiveExport: export status resource is not present",
            ));
        };
        let state = match status.state() {
            lunco_core_session::SessionInputArchiveExportState::Idle => "idle",
            lunco_core_session::SessionInputArchiveExportState::Pending => "pending",
            lunco_core_session::SessionInputArchiveExportState::Complete => "complete",
            lunco_core_session::SessionInputArchiveExportState::Failed => "failed",
        };
        Ok(Some(ApiValue::map([
            ("state", ApiValue::str(state)),
            (
                "capture_id",
                status
                    .capture_id()
                    .map_or(ApiValue::Unit, api_value_from_u64),
            ),
            (
                "export_id",
                status
                    .export_id()
                    .map_or(ApiValue::Unit, api_value_from_u64),
            ),
            (
                "file_name",
                status.file_name().map_or(ApiValue::Unit, ApiValue::str),
            ),
            (
                "record_count",
                status
                    .record_count()
                    .map_or(ApiValue::Unit, api_value_from_u64),
            ),
            (
                "byte_count",
                status
                    .byte_count()
                    .map_or(ApiValue::Unit, api_value_from_u64),
            ),
            (
                "failure",
                status.failure().map_or(ApiValue::Unit, ApiValue::str),
            ),
        ])))
    }
}

/// `ReadExposures` — reads the generic engine capability snapshot consumed by
/// runtime UI surfaces, egui, telemetry tools, and remote clients.
///
/// params: `{ surface?: string }` · returns:
/// `{ revision, surfaces: { <name>: { state, error, visible, properties: { <key>: value } } } }`
///
/// `revision` is the change-detection boundary owned by `EngineExposures`. A
/// client can poll this query and skip rebuilding its view when the revision is
/// unchanged. The optional filter avoids serializing unrelated surfaces for a
/// narrow consumer while retaining one generic API contract.
///
/// The registry is presentation state: a window World that registers this
/// provider serves it with the surfaces it mirrors and those it publishes. A
/// simulation script's synchronous read sees the simulation's own registry.
pub struct ReadExposuresProvider;
impl ApiQueryProvider for ReadExposuresProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Window
    }

    fn scripts_read_own_world(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "ReadExposures"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let surface_filter = match params.get("surface") {
            None | Some(ApiValue::Unit) => None,
            Some(ApiValue::Str(name)) => Some(name.as_str()),
            Some(_) => {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "ReadExposures: `surface` must be a string",
                ));
            }
        };

        let Some(exposures) = world.get_resource::<lunco_exposure_core::EngineExposures>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ReadExposures: EngineExposures resource is not present",
            ));
        };

        let surfaces = exposures
            .surfaces
            .iter()
            .filter(|(name, _)| surface_filter.is_none_or(|filter| (*name).as_str() == filter))
            .map(|(name, surface)| {
                let properties = surface
                    .properties
                    .iter()
                    .map(|(key, value)| (key.clone(), exposure_value_to_api_value(value)))
                    .collect::<Vec<_>>();
                (
                    name.clone(),
                    ApiValue::map([
                        (
                            "state",
                            ApiValue::str(match &surface.state {
                                lunco_exposure_core::ExposureState::Pending => "pending",
                                lunco_exposure_core::ExposureState::Ready => "ready",
                                lunco_exposure_core::ExposureState::Failed(_) => "failed",
                            }),
                        ),
                        (
                            "error",
                            match &surface.state {
                                lunco_exposure_core::ExposureState::Failed(message) => {
                                    ApiValue::str(message.clone())
                                }
                                _ => ApiValue::Unit,
                            },
                        ),
                        ("visible", ApiValue::Bool(surface.visible)),
                        ("properties", ApiValue::Map(properties)),
                    ]),
                )
            })
            .collect::<Vec<_>>();

        Ok(Some(ApiValue::map([
            ("revision", api_value_from_u64(exposures.revision)),
            ("surfaces", ApiValue::Map(surfaces)),
        ])))
    }
}

fn exposure_value_to_api_value(value: &lunco_exposure_core::ExposureValue) -> ApiValue {
    match value {
        lunco_exposure_core::ExposureValue::Text(value) => ApiValue::str(value.clone()),
        lunco_exposure_core::ExposureValue::Bool(value) => ApiValue::Bool(*value),
        lunco_exposure_core::ExposureValue::Number(value) if value.is_finite() => {
            ApiValue::Float(*value)
        }
        lunco_exposure_core::ExposureValue::Number(_) => ApiValue::Unit,
        lunco_exposure_core::ExposureValue::Array(values) => {
            ApiValue::Array(values.iter().map(exposure_value_to_api_value).collect())
        }
        lunco_exposure_core::ExposureValue::Map(values) => ApiValue::Map(
            values
                .iter()
                .map(|(key, value)| (key.clone(), exposure_value_to_api_value(value)))
                .collect(),
        ),
    }
}

pub fn register_builtin_queries(registry: &mut ApiQueryRegistry) {
    // Not spatial, but built-in and transform/physics-agnostic (it only reads the
    // `PortRegistry`), so it registers here with the other always-available queries.
    registry.register(ReadPortsProvider);
    registry.register(ReadPortsBatchProvider);
    registry.register(ReadModelicaStepSamplesProvider);
    registry.register(ReadActuatorStatusProvider);
    // Readiness status — backs `GET /api/ready`. Always available; degrades to
    // `readiness_tracked: false` when the readiness substrate isn't installed.
    registry.register(ReadinessProvider);
    registry.register(ReadSessionInputStreamProvider);
    registry.register(ReadSessionInputArchiveExportProvider);
    registry.register(NetworkStatusProvider);
    registry.register(SessionValueProvider);
    registry.register(ReadExposuresProvider);
    registry.register(EnginePerformanceProvider);
    registry.register(ScheduleInventoryProvider);
}

// ─── ApiVisibility ─────────────────────────────────────────────────────

/// Filter for which Reflect-registered commands are exposed via the
/// external API surface (HTTP transport, MCP `discover_schema`, etc.)
/// while keeping them fully reflectable, observable, and dispatchable
/// **within the app**.
///
/// ## Why a separate filter
///
/// The Bevy `AppTypeRegistry` is the single source of truth for
/// reflected types — every domain plugin's GUI panel, observer, and
/// UI command bindings rely on registration. We
/// can't gate sensitive surfaces by *not registering* them: that breaks
/// the in-app dispatch path the GUI itself uses.
///
/// Instead, registration stays unconditional and domain crates push
/// command names that should be hidden from external callers into
/// [`hidden_commands`]. The discovery and executor layers consult this
/// set:
///
/// - [`crate::discover_commands`] omits hidden names from
///   [`crate::ApiSchema`].
/// - The executor rejects hidden commands with
///   [`crate::ApiErrorCode::CommandNotFound`] — the same error a
///   typo'd command name produces, so the surface looks identical to
///   "the command does not exist" from outside.
///
/// ## Default policy
///
/// Empty by default — every Reflect-registered command is visible.
/// Domain crates that ship internal-by-default mutation surfaces add
/// their command names in their plugin `build`. CLI flags or other
/// runtime knobs can clear entries to opt those surfaces in.
///
/// Mutating this resource **after** the API server has started works —
/// future calls observe the new visibility — so a future
/// "live toggle from a privileged channel" feature is reachable
/// without re-architecting the gate.
#[derive(Resource, Default, Debug)]
pub struct ApiVisibility {
    /// Set of Reflect command short names that should be invisible to
    /// external API consumers. The name is the short type path
    /// (`"SetDocumentSource"`), matching what
    /// [`crate::ApiRequest::ExecuteCommand`]'s `command` field carries.
    pub hidden_commands: std::collections::HashSet<String>,
}

impl ApiVisibility {
    /// Hide a command from external API surface. Idempotent.
    pub fn hide(&mut self, name: impl Into<String>) {
        self.hidden_commands.insert(name.into());
    }

    /// Reveal a previously-hidden command. Idempotent — no-op if the
    /// name was never hidden.
    pub fn reveal(&mut self, name: &str) {
        self.hidden_commands.remove(name);
    }

    /// True when the command is hidden from external callers.
    pub fn is_hidden(&self, name: &str) -> bool {
        self.hidden_commands.contains(name)
    }
}

/// Plugin that adds the [`ApiVisibility`] resource. The API transport plugin
/// installs it.
pub struct ApiVisibilityPlugin;

impl Plugin for ApiVisibilityPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ApiVisibility>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_exposure_core::EngineExposures;

    #[test]
    fn read_exposures_returns_revision_and_typed_properties() {
        let mut world = World::new();
        let mut exposures = EngineExposures::default();
        {
            let mut surface = exposures.writer("hud");
            surface.visible(true);
            surface.property("label", "Rover");
            surface.property("speed", 1.5_f64);
            surface.property("active", true);
        }
        let revision = exposures.revision;
        world.insert_resource(exposures);

        let data = ReadExposuresProvider
            .execute(&world, &ApiValue::Unit)
            .expect("ReadExposures query succeeds")
            .expect("ReadExposures returns data");
        assert_eq!(data.get("revision"), Some(&api_value_from_u64(revision)));
        let surface = data.get("surfaces").and_then(|value| value.get("hud"));
        assert_eq!(
            surface.and_then(|value| value.get("visible")),
            Some(&ApiValue::Bool(true))
        );
        let properties = surface.and_then(|value| value.get("properties"));
        assert_eq!(
            properties.and_then(|value| value.get("label")),
            Some(&ApiValue::str("Rover"))
        );
        assert_eq!(
            properties.and_then(|value| value.get("speed")),
            Some(&ApiValue::Float(1.5))
        );
        assert_eq!(
            properties.and_then(|value| value.get("active")),
            Some(&ApiValue::Bool(true))
        );
    }

    #[test]
    fn read_exposures_can_filter_one_surface() {
        let mut world = World::new();
        let mut exposures = EngineExposures::default();
        exposures.writer("hud").visible(true);
        exposures.writer("telemetry").visible(true);
        world.insert_resource(exposures);

        let params = ApiValue::map([("surface", ApiValue::str("hud"))]);
        let data = ReadExposuresProvider
            .execute(&world, &params)
            .expect("ReadExposures query succeeds")
            .expect("ReadExposures returns data");
        let surfaces = data.get("surfaces").expect("surfaces map is present");
        assert!(surfaces.get("hud").is_some());
        assert!(surfaces.get("telemetry").is_none());
    }

    #[test]
    fn builtin_queries_register_the_exposure_reader() {
        let mut registry = ApiQueryRegistry::default();
        register_builtin_queries(&mut registry);
        assert!(registry.get("ReadExposures").is_some());
        assert!(registry.get("ReadSessionInputStream").is_some());
        assert!(registry.get("ReadSessionInputArchiveExport").is_some());
        assert!(registry.get("NetworkStatus").is_some());
    }

    #[test]
    fn network_status_reports_role_sessions_and_control() {
        use lunco_command_contracts::SessionId;
        let mut world = World::new();
        assert!(
            NetworkStatusProvider
                .execute(&world, &ApiValue::Unit)
                .is_err(),
            "a world without the session substrate is an error, not an empty status"
        );
        world.insert_resource(lunco_core_session::NetworkRole::Host);
        world.insert_resource(lunco_core_session::NetStatus {
            role: lunco_core_session::NetworkRole::Host,
            endpoint: ":5888".into(),
            peers: 1,
            connected: true,
            last_error: "listener rejected".into(),
            ..Default::default()
        });
        world.insert_resource(lunco_core_session::LocalSession::default());
        let mut registry = lunco_core_session::SessionRegistry::default();
        registry.replace_all([(42, SessionId(7))]);
        world.insert_resource(registry);
        let mut profiles = lunco_core_session::SessionProfiles::default();
        profiles.profiles.insert(7, "Guest".into());
        world.insert_resource(profiles);
        let mut rbac = lunco_core_session::SessionRbac::default();
        rbac.sessions.insert(
            7,
            lunco_core_session::UserSession {
                session_id: SessionId(7),
                username: "Guest".into(),
                role: lunco_core_session::AuthorityRole::Observer,
                authenticated: true,
                token: None,
            },
        );
        world.insert_resource(rbac);
        let mut refused = lunco_core_session::RefusedCommands::default();
        refused.record(&lunco_core_session::CommandRefusedByHost {
            command: "AcquireControl".into(),
            reason: "held by another session".into(),
        });
        world.insert_resource(refused);
        let mut wallets = lunco_core_session::SessionWallets::default();
        wallets.set(
            SessionId(7),
            SessionId::LOCAL,
            Some(lunco_core_session::SessionWallet {
                address: "guest-wallet".into(),
                holder: Some(true),
            }),
            &mut world.commands(),
        );
        world.insert_resource(wallets);
        world.insert_resource(lunco_core_session::LocalSignIn::default());

        let data = NetworkStatusProvider
            .execute(&world, &ApiValue::Unit)
            .expect("network status query succeeds")
            .expect("network status query returns data");
        assert_eq!(data.get("role"), Some(&ApiValue::str("host")));
        assert_eq!(data.get("peers"), Some(&api_value_from_u64(1)));
        assert_eq!(data.get("connected"), Some(&ApiValue::Bool(true)));
        assert_eq!(
            data.get("last_error"),
            Some(&ApiValue::str("listener rejected"))
        );
        assert_eq!(data.get("scene_admitted"), Some(&ApiValue::Bool(false)));
        assert_eq!(data.get("wallet"), Some(&ApiValue::Unit));
        let Some(ApiValue::Array(sessions)) = data.get("sessions") else {
            panic!("network status returns the sessions");
        };
        assert_eq!(
            sessions[0].get("wallet"),
            Some(&ApiValue::str("guest-wallet"))
        );
        assert_eq!(sessions[0].get("holder"), Some(&ApiValue::Bool(true)));
        assert_eq!(data.get("refused_total"), Some(&api_value_from_u64(1)));
        let Some(ApiValue::Array(refused)) = data.get("refused") else {
            panic!("network status returns the refused commands");
        };
        assert_eq!(
            refused[0].get("command"),
            Some(&ApiValue::str("AcquireControl"))
        );
        let Some(ApiValue::Array(sessions)) = data.get("sessions") else {
            panic!("network status returns a sessions array");
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].get("session"), Some(&api_value_from_u64(7)));
        assert_eq!(sessions[0].get("name"), Some(&ApiValue::str("Guest")));
        assert_eq!(
            sessions[0].get("authority"),
            Some(&ApiValue::str("observer"))
        );
        let Some(ApiValue::Array(control)) = data.get("control") else {
            panic!("network status returns a control array");
        };
        assert_eq!(control.len(), 1);
        assert_eq!(control[0].get("gid"), Some(&api_value_from_u64(42)));
        assert_eq!(control[0].get("session"), Some(&api_value_from_u64(7)));
    }

    #[test]
    fn session_input_query_returns_the_retained_typed_capture() {
        let mut stream = lunco_core_session::SessionInputStream::default();
        stream.begin(4).expect("bounded capture starts");
        stream
            .append(lunco_core_session::SessionInputRecord {
                producer: lunco_core_session::SessionInputProducer::PhysicalController {
                    session_id: lunco_command_contracts::SessionId(9),
                },
                target: lunco_core::GlobalEntityId::from_raw(42),
                scene_generation: 3,
                effective_tick: 12,
                sequence: 2,
                payload: lunco_core_session::SessionInputPayload::PhysicalIntentFrame {
                    intent_ids: vec!["forward".to_owned()],
                },
            })
            .expect("admitted input is retained");
        stream.finish();

        let mut world = World::new();
        world.insert_resource(stream);
        let data = ReadSessionInputStreamProvider
            .execute(&world, &ApiValue::Unit)
            .expect("session input query succeeds")
            .expect("session input query returns data");

        assert_eq!(data.get("state"), Some(&ApiValue::str("complete")));
        assert_eq!(data.get("capture_id"), Some(&api_value_from_u64(1)));
        assert_eq!(data.get("record_count"), Some(&api_value_from_u64(1)));
        let Some(ApiValue::Array(records)) = data.get("records") else {
            panic!("session input query returns a records array");
        };
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0]
                .get("producer")
                .and_then(|producer| producer.get("kind")),
            Some(&ApiValue::str("physical_controller"))
        );
        assert_eq!(
            records[0].get("effective_tick"),
            Some(&api_value_from_u64(12))
        );
        assert_eq!(
            records[0]
                .get("payload")
                .and_then(|payload| payload.get("kind")),
            Some(&ApiValue::str("physical_intent_frame"))
        );
        let Some(ApiValue::Array(intent_ids)) = records[0]
            .get("payload")
            .and_then(|payload| payload.get("value"))
            .and_then(|value| value.get("intent_ids"))
        else {
            panic!("physical-frame payload retains its canonical intent array");
        };
        assert_eq!(intent_ids.len(), 1);
    }

    #[test]
    fn session_input_archive_query_exposes_typed_completion_status() {
        let mut status = lunco_core_session::SessionInputArchiveExportStatus::default();
        assert_eq!(
            status
                .begin(71, "capture-71.lcsin".to_owned(), 4)
                .expect("export status begins"),
            1
        );
        assert!(status.complete(1, 512));

        let mut world = World::new();
        world.insert_resource(status);
        let data = ReadSessionInputArchiveExportProvider
            .execute(&world, &ApiValue::Unit)
            .expect("archive export query succeeds")
            .expect("archive export query returns data");

        assert_eq!(data.get("state"), Some(&ApiValue::str("complete")));
        assert_eq!(data.get("capture_id"), Some(&api_value_from_u64(71)));
        assert_eq!(data.get("export_id"), Some(&api_value_from_u64(1)));
        assert_eq!(
            data.get("file_name"),
            Some(&ApiValue::str("capture-71.lcsin"))
        );
        assert_eq!(data.get("record_count"), Some(&api_value_from_u64(4)));
        assert_eq!(data.get("byte_count"), Some(&api_value_from_u64(512)));
        assert_eq!(data.get("failure"), Some(&ApiValue::Unit));
    }

    #[test]
    fn port_projection_preserves_owner_metadata_as_typed_values() {
        let port = lunco_port_core::ports::PortInfo {
            name: "throttle".into(),
            direction: lunco_port_core::ports::PortDirection::In,
            value: Some(0.5),
            metadata: lunco_port_core::ports::PortMetadata::scalar(
                lunco_port_core::ports::PortDirection::In,
                Some(lunco_engineering_values::UnitReference::resolved(
                    lunco_engineering_values::Unit::new(
                        "m/s",
                        lunco_engineering_values::Dimension([1, 0, -1, 0, 0, 0, 0]),
                        1.0,
                        0.0,
                    )
                    .expect("valid speed unit"),
                )),
                Some(-1.0),
                Some(1.0),
                "control surface",
                "operator",
                true,
                None,
            ),
        };

        let value = port_info_to_api_value(&port);
        let metadata = value.get("metadata").expect("metadata is present");
        let range = metadata.get("range").expect("range is present");
        assert_eq!(
            value.get("direction").and_then(ApiValue::as_str),
            Some("in")
        );
        assert_eq!(
            metadata.get("type").and_then(ApiValue::as_str),
            Some("scalar")
        );
        assert_eq!(
            metadata
                .get("unit")
                .and_then(|unit| unit.get("id"))
                .and_then(ApiValue::as_str),
            Some("m/s")
        );
        assert_eq!(range.get("min").and_then(ApiValue::as_f64), Some(-1.0));
        assert_eq!(range.get("max").and_then(ApiValue::as_f64), Some(1.0));
        assert_eq!(
            metadata.get("source").and_then(ApiValue::as_str),
            Some("control surface")
        );
        assert_eq!(
            metadata.get("authority").and_then(ApiValue::as_str),
            Some("operator")
        );
        assert_eq!(
            metadata.get("writable").and_then(ApiValue::as_bool),
            Some(true)
        );
    }
}
