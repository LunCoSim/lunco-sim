//! Typed API request/response contracts shared by in-process callers.
//!
//! These typed contracts are shared by in-process callers. Each external
//! transport owns its wire envelope and converts only at that boundary.
//!
//! Commands are discovered via reflection. The API scans `AppTypeRegistry` for
//! reflected events carrying the `ApiCommandMarker` emitted by `#[Command]`.
//! This keeps arbitrary internal reflected events off the public API surface.

use crate::{api_value, value::ApiValue};
use serde::{Deserialize, Serialize};

/// Telemetry subscription filter.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TelemetryFilter {
    pub names: Vec<String>,
    pub min_severity: Option<String>,
    /// Cap the delivery rate for *this subscription*, in samples per second of simulation
    /// time. `None` ⇒ every sample the channel produces.
    ///
    /// Independent of the channel's own `rate_hz`: a 60 Hz channel can feed a 1 Hz
    /// dashboard without the dashboard drowning, and without slowing the channel down for
    /// everyone else.
    ///
    /// **Caveat, stated honestly:** telemetry is delivered as ONE shared stream to all
    /// connected clients, not fanned out per subscriber. So the effective decimation is
    /// the *fastest* rate any matching subscriber asked for — a slow subscriber does not
    /// throttle a fast one, and cannot. Per-subscriber fan-out would need a routed
    /// transport; until then this is a stream-level cap, not a private one.
    pub rate_hz: Option<f64>,
}

/// Typed API request. Wire envelopes are decoded by their transport adapter.
#[derive(Debug, Clone)]
pub enum ApiRequest {
    /// Execute a typed command by name.
    /// The `command` field matches the short type name (e.g. "SetPorts").
    /// Typed parameters for the reflected command or query provider.
    /// Entity fields (like `target`) take a numeric `api_id` (as returned by
    /// `ListEntities`) and are resolved to the live entity automatically.
    ExecuteCommand {
        command: String,
        params: ApiValue,
    },
    // There is no generic entity-query variant. Reading an entity's pose requires
    // a coordinate-frame contract owned by the scene-verb crate, not by the
    // transport. `QueryEntity` is an `ApiQueryProvider` there and reports the
    // same active physics frame accepted by `TransformEntity`. Pose/state reads
    // therefore use the `ExecuteCommand` envelope while the provider owns the
    // coordinate-frame semantics.
    ListEntities,
    DiscoverSchema,
    SubscribeTelemetry {
        filter: Option<TelemetryFilter>,
    },
    /// Cancel a subscription created by [`ApiRequest::SubscribeTelemetry`].
    ///
    /// `TelemetrySubscriptions::unsubscribe` existed from the start but **nothing could
    /// reach it** — every subscription leaked for the life of the process, and a client
    /// that reconnected accumulated a new one each time.
    UnsubscribeTelemetry {
        id: u64,
    },
}

/// Response status codes for API errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiErrorCode {
    EntityNotFound = 404,
    /// The caller lacks authority to read or mutate the requested target.
    Unauthorized = 403,
    /// The command is valid, but the current simulation state rejects it.
    CommandRejected = 409,
    CommandNotFound = 400,
    DeserializationError = 422,
    InternalError = 500,
}

/// Typed API response shared by in-process callers.
#[derive(Debug, Clone)]
pub enum ApiResponse {
    Ok {
        data: Option<ApiValue>,
    },
    Error {
        code: u16,
        message: String,
    },
    TelemetryEvent(TelemetryResponse),
    /// Raw screenshot PNG bytes — returned directly by the HTTP transport.
    Screenshot {
        png_bytes: Vec<u8>,
    },
}

impl ApiResponse {
    pub fn ok(data: ApiValue) -> Self {
        Self::Ok { data: Some(data) }
    }

    /// A typed command was validated and dispatched. Deferred commands return
    /// their actual result through the same request/response channel.
    pub fn accepted() -> Self {
        Self::ok(api_value!({ "accepted": true }))
    }
    pub fn error(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code: code as u16,
            message: message.into(),
        }
    }
}

/// A telemetry event pushed to a subscriber.
#[derive(Debug, Clone)]
pub struct TelemetryResponse {
    pub name: String,
    pub value: ApiValue,
    pub unit: String,
    /// Absolute TDB epoch (Julian Date) — for wall-clock labelling and ephemeris
    /// correlation. **Not a Δt timebase**: at JD magnitudes an `f64` has ~86 µs of
    /// resolution left, so differencing two of these destroys the precision. Use
    /// [`sim_secs`](Self::sim_secs).
    pub timestamp: f64,
    /// Seconds on the sample or event's simulation clock — starts near zero, keeps
    /// full `f64` precision. **This is the field to plot against and to difference.**
    pub sim_secs: Option<f64>,
    /// Fixed simulation tick for the produced sample or discrete event.
    pub sim_tick: Option<u64>,
    /// The `api_id` of the entity that owns the channel. Parameter names are **not**
    /// unique — two rovers both report `"motor_current"` — so a subscriber needs this
    /// to tell them apart. `None` when the source entity has no global id.
    pub source: Option<u64>,
}

impl TelemetryResponse {
    /// `source` is the sampling entity's `GlobalEntityId`, resolved by the caller (the
    /// observer has the world; this type does not).
    pub fn from_sampled(
        param: &lunco_telemetry_core::SampledParameter,
        source: Option<u64>,
    ) -> Self {
        Self {
            name: param.name.clone(),
            value: telemetry_value_to_api_value(&param.value),
            unit: param.unit.clone(),
            timestamp: param.timestamp,
            sim_secs: Some(param.sim_secs),
            sim_tick: Some(param.sim_tick),
            source,
        }
    }
    pub fn from_event(event: &lunco_telemetry_core::TelemetryEvent) -> Self {
        Self {
            name: event.name.clone(),
            value: telemetry_value_to_api_value(&event.data),
            unit: String::new(),
            timestamp: event.timestamp,
            sim_secs: Some(event.sim_secs),
            sim_tick: Some(event.sim_tick),
            // `TelemetryEvent` already carries its emitter as a gid; 0 = "no entity".
            source: (event.source != 0).then_some(event.source),
        }
    }
}

/// The owned API form of a telemetry value.
pub fn telemetry_value_to_api_value(value: &lunco_telemetry_core::TelemetryValue) -> ApiValue {
    match value {
        lunco_telemetry_core::TelemetryValue::F64(v) => ApiValue::Float(*v),
        lunco_telemetry_core::TelemetryValue::I64(v) => ApiValue::Int(*v),
        lunco_telemetry_core::TelemetryValue::U64(v) => ApiValue::UInt(*v),
        lunco_telemetry_core::TelemetryValue::Bool(v) => ApiValue::Bool(*v),
        lunco_telemetry_core::TelemetryValue::String(v) => ApiValue::Str(v.clone()),
        lunco_telemetry_core::TelemetryValue::Array(v) => {
            ApiValue::Array(v.iter().map(telemetry_value_to_api_value).collect())
        }
        lunco_telemetry_core::TelemetryValue::Map(v) => ApiValue::Map(
            v.iter()
                .map(|(key, value)| (key.clone(), telemetry_value_to_api_value(value)))
                .collect(),
        ),
    }
}

/// API schema — discovered capabilities.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiSchema {
    pub commands: Vec<CommandSchema>,
    /// Read-only providers accepted by `ExecuteCommand`, including the input
    /// and response contract when the provider publishes one.
    pub queries: Vec<ApiQuerySchema>,
    /// Reflected hook contracts and their current policy implementations.
    pub hooks: Vec<HookSchema>,
}

/// Discoverable contract for a read-only API query provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiQuerySchema {
    /// Stable query name used by `ExecuteCommand` and Rhai `query()`.
    pub name: String,
    /// What the query reads and when its result is current.
    pub description: Option<String>,
    /// Typed input fields. `None` means the provider has not published a
    /// machine-readable parameter contract.
    pub parameters: Option<Vec<ApiQueryParameterSchema>>,
    /// Input fields where exactly one must be present.
    pub exactly_one_of: Vec<Vec<String>>,
    /// Top-level and nested response fields exposed by the query.
    pub response: Option<String>,
}

/// One typed query parameter exposed through schema discovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiQueryParameterSchema {
    pub name: String,
    pub type_name: String,
    pub required: bool,
    pub description: String,
    pub allowed_values: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandSchema {
    pub name: String,
    /// Whether the command registered its Rust type's `ReflectDefault`.
    /// The concrete serde adapter also owns per-field defaults and optional
    /// omission, including commands without a whole-struct default.
    pub defaulted: bool,
    pub fields: Vec<FieldSchema>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSchema {
    pub name: String,
    pub type_name: String,
}

/// One reflected hook contract. `parameters` and `output` describe the typed
/// [`lunco_hooks::HookValue`] ABI used by native Rhai/Python bindings; JSON is
/// only the transport representation of this discovery document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookSchema {
    pub id: String,
    pub owner: String,
    pub description: String,
    pub parameters: Vec<HookParameterSchema>,
    pub output: String,
    pub policy_file: Option<String>,
    pub policy_entry: Option<String>,
    pub deterministic: bool,
    pub required: bool,
    pub installable: bool,
    pub declared: bool,
    pub installed: bool,
    pub backend: Option<String>,
}

/// One named positional hook parameter in the reflected ABI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookParameterSchema {
    pub name: String,
    pub type_name: String,
}

/// Metadata about a spawn catalog entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntryInfo {
    pub id: String,
    pub name: String,
    pub category: String,
}
