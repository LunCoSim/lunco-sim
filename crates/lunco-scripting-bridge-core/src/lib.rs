//! Language-neutral world bridge — the runtime-agnostic core that lets *any*
//! scripting backend read ECS state and drive the simulation.
//!
//! # Why this exists
//!
//! The generic verbs a script gets (`cmd` / `get` / `query` / hierarchy /
//! `emit`) are identical regardless of language. This module owns that
//! mechanism *once*, free of any interpreter type or domain projection, so
//! Rhai and Python are thin bindings over it rather than parallel
//! reimplementations.
//!
//! # Typed values, not JSON in the bridge
//!
//! Reads and command/query calls use typed values throughout this crate:
//!
//! - **Reads** ([`get_field`], resource fields, and hierarchy) read live reflect
//!   data. Ordinary reads build the native value in one hop. Twin-scoped
//!   compound reads pass through the typed `HookValue` ABI so the owner can
//!   remove application-owned Twin selectors before constructing the backend
//!   value; they never pass through JSON.
//! - **`cmd` / `query`** route through typed [`lunco_hooks::HookValue`] values.
//!   The API crate owns the one explicit adapter to external JSON/reflection
//!   contracts; this bridge never depends on or constructs JSON.
//!
//! # Execution context
//!
//! Reads are synchronous, so the bridge runs inside a `&mut World`. Registered
//! verbs reach it through a scoped thread-local pointer ([`WorldScope`]), valid
//! only for the duration of one evaluation. Single-threaded (FixedUpdate / wasm)
//! and never re-entrant while a borrow is outstanding, so no aliasing occurs.

mod tool_binding;
pub use tool_binding::{ToolHookBinding, ToolHookBindingRetention};

use bevy::ecs::reflect::{ReflectComponent, ReflectResource};
use bevy::math::DVec3;
use bevy::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

use lunco_api::discovery::{ApiCommandLookupError, find_api_command};
use lunco_api::executor::{
    ApiCommandEvent, authz_target_gids_value, command_result_value, validate_command_params_value,
};
use lunco_api::queries::{
    ApiQueryRegistry, ApiVisibility, SimulationQueryReadScope, execute_query_value,
};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value_from_u64};
use lunco_command_contracts::{OpId, SessionId};
use lunco_core::GlobalEntityIndex;
use lunco_core::{CommandResults, DTransform, GlobalEntityId};
use lunco_core_session::{CommandPolicyRegistry, SessionRbac, SessionRegistry, authorize};
use lunco_hooks::HookValue;
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

// ── Native value construction ──────────────────────────────────────────────

/// How a scripting backend constructs its native values. Implemented once per
/// language (`RhaiBuilder` → `Dynamic`, `PyBuilder` → `PyObject`); the shared
/// reflect/value walkers below are generic over it, so each backend builds
/// natives directly with no intermediate value type.
pub trait ValueBuilder {
    /// The backend's native value type.
    type Value;
    /// The "nothing"/unit value (rhai `()`, Python `None`).
    fn unit(&self) -> Self::Value;
    /// A floating-point number.
    fn float(&self, f: f64) -> Self::Value;
    /// An integer.
    fn int(&self, i: i64) -> Self::Value;
    /// An unsigned 64-bit integer.
    fn uint(&self, value: u64) -> Self::Value;
    /// A boolean.
    fn bool(&self, b: bool) -> Self::Value;
    /// A string.
    fn string(&self, s: &str) -> Self::Value;
    /// An ordered array.
    fn array(&self, items: Vec<Self::Value>) -> Self::Value;
    /// A string-keyed map (object).
    fn map(&self, entries: Vec<(String, Self::Value)>) -> Self::Value;
    /// A native semantic two-vector when the backend supports one. The default
    /// keeps wire/serialization builders compatible without forcing them to
    /// know the scripting backend's concrete vector type.
    fn vec2(&self, x: f64, y: f64) -> Self::Value {
        self.array(vec![self.float(x), self.float(y)])
    }

    /// A native semantic three-vector when the backend supports one. The
    /// default keeps wire/serialization builders compatible without forcing
    /// them to know the scripting backend's concrete vector type.
    fn vec3(&self, x: f64, y: f64, z: f64) -> Self::Value {
        self.array(vec![self.float(x), self.float(y), self.float(z)])
    }

    /// A native semantic quaternion when the backend supports one.
    fn quat(&self, x: f64, y: f64, z: f64, w: f64) -> Self::Value {
        self.array(vec![
            self.float(x),
            self.float(y),
            self.float(z),
            self.float(w),
        ])
    }

    /// A native semantic transform when the backend supports one.
    fn transform(&self, transform: DTransform) -> Self::Value {
        self.map(vec![
            (
                "translation".into(),
                self.vec3(
                    transform.translation.x,
                    transform.translation.y,
                    transform.translation.z,
                ),
            ),
            (
                "rotation".into(),
                self.quat(
                    transform.rotation.x,
                    transform.rotation.y,
                    transform.rotation.z,
                    transform.rotation.w,
                ),
            ),
            (
                "scale".into(),
                self.vec3(transform.scale.x, transform.scale.y, transform.scale.z),
            ),
        ])
    }
    /// An owned byte buffer.
    fn bytes(&self, bytes: &[u8]) -> Self::Value;
}

/// Whether a person can interact with the current scripted run.
///
/// The scenario host resolves this resource from its window/input boundary;
/// the language-neutral bridge only exposes the resolved fact to backends.
#[derive(bevy::prelude::Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScenarioAudience {
    /// No window is available, so an authored program may drive itself.
    #[default]
    Unattended,
    /// A window is available and a person may control the run.
    Attended,
}

impl ScenarioAudience {
    /// Whether the current run has no interactive audience.
    pub fn is_unattended(self) -> bool {
        self == Self::Unattended
    }
}

/// Commands a particular host intentionally accepts from scenarios without
/// executing. This is for presentation intents on a windowless host: the same
/// scenario can update a GUI HUD when one exists, while a headless acceptance
/// run acknowledges the intent without inventing UI state or warning that a
/// command is misspelled.
///
/// The host owns the explicit list. Unknown commands remain real failures.
#[derive(Resource, Default, Clone, Debug)]
pub struct IgnoredScenarioCommands(HashSet<String>);

impl IgnoredScenarioCommands {
    /// Build a policy from the presentation command names that this host omits.
    pub fn new(names: impl IntoIterator<Item = &'static str>) -> Self {
        Self(names.into_iter().map(str::to_owned).collect())
    }

    /// Whether this host intentionally ignores this scenario command.
    pub fn accepts(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

/// Convert a reflected value to a backend-native value in one pass.
///
/// glam vectors/quaternions and transforms use the backend's semantic builder
/// methods. Rhai maps them to the shared f64 math types; transport builders
/// retain arrays/maps at their serialization boundary. Newtype components
/// (e.g. `LinearVelocity(Vec3)`) unwrap to their inner value; structs become
/// maps; lists/arrays/tuples become arrays. Anything still unconvertible
/// (enums, opaque) falls back to its `Debug` string.
pub fn build_from_reflect<B: ValueBuilder>(
    b: &B,
    value: &dyn bevy::reflect::PartialReflect,
) -> Option<B::Value> {
    use bevy::math::{DQuat, DVec2, Quat, Vec2, Vec3};
    use bevy::reflect::ReflectRef;

    if let Some(reflected) = value.try_as_reflect() {
        let any = reflected.as_any();
        // Bevy f32 values widen into the same f64 semantic types used by core
        // calculations; the backend chooses whether that representation is
        // native (Rhai) or lowered (transport).
        if let Some(v) = any.downcast_ref::<Vec3>() {
            return Some(vec3_value(b, v.x as f64, v.y as f64, v.z as f64));
        }
        if let Some(v) = any.downcast_ref::<DVec3>() {
            return Some(b.vec3(v.x, v.y, v.z));
        }
        if let Some(v) = any.downcast_ref::<Vec2>() {
            return Some(vec2_value(b, v.x as f64, v.y as f64));
        }
        if let Some(v) = any.downcast_ref::<DVec2>() {
            return Some(vec2_value(b, v.x, v.y));
        }
        if let Some(v) = any.downcast_ref::<Quat>() {
            return Some(b.quat(v.x as f64, v.y as f64, v.z as f64, v.w as f64));
        }
        if let Some(v) = any.downcast_ref::<DQuat>() {
            return Some(b.quat(v.x, v.y, v.z, v.w));
        }
        if let Some(v) = any.downcast_ref::<DTransform>() {
            return Some(b.transform(*v));
        }
        // scalars
        if let Some(v) = any.downcast_ref::<f64>() {
            return Some(b.float(*v));
        }
        if let Some(v) = any.downcast_ref::<f32>() {
            return Some(b.float(*v as f64));
        }
        if let Some(v) = any.downcast_ref::<i64>() {
            return Some(b.int(*v));
        }
        if let Some(v) = any.downcast_ref::<i32>() {
            return Some(b.int(*v as i64));
        }
        if let Some(v) = any.downcast_ref::<u32>() {
            return Some(b.int(*v as i64));
        }
        if let Some(v) = any.downcast_ref::<u64>() {
            return Some(b.uint(*v));
        }
        if let Some(v) = any.downcast_ref::<usize>() {
            return Some(b.uint(*v as u64));
        }
        if let Some(v) = any.downcast_ref::<bool>() {
            return Some(b.bool(*v));
        }
        if let Some(v) = any.downcast_ref::<String>() {
            return Some(b.string(v));
        }
    }

    // Structural fallback: containers → arrays, newtypes unwrap, structs → maps.
    match value.reflect_ref() {
        ReflectRef::List(l) => {
            Some(b.array(l.iter().filter_map(|x| build_from_reflect(b, x)).collect()))
        }
        ReflectRef::Array(a) => {
            Some(b.array(a.iter().filter_map(|x| build_from_reflect(b, x)).collect()))
        }
        ReflectRef::Map(m) => {
            // The bridge's native map contract is string-keyed. Preserve that
            // contract for reflected maps and reject non-string keys visibly
            // at the value boundary instead of stringifying an arbitrary key.
            Some(
                b.map(
                    m.iter()
                        .filter_map(|(key, value)| {
                            let key = key
                                .try_as_reflect()
                                .and_then(|key| key.as_any().downcast_ref::<String>())?;
                            Some((key.clone(), build_from_reflect(b, value)?))
                        })
                        .collect(),
                ),
            )
        }
        ReflectRef::Tuple(t) => Some(
            b.array(
                t.iter_fields()
                    .filter_map(|x| build_from_reflect(b, x))
                    .collect(),
            ),
        ),
        ReflectRef::TupleStruct(ts) if ts.field_len() == 1 => {
            ts.field(0).and_then(|f| build_from_reflect(b, f))
        }
        ReflectRef::TupleStruct(ts) => Some(
            b.array(
                ts.iter_fields()
                    .filter_map(|x| build_from_reflect(b, x))
                    .collect(),
            ),
        ),
        ReflectRef::Struct(s) => {
            let mut entries = Vec::new();
            for i in 0..s.field_len() {
                if let (Some(name), Some(field)) = (s.name_at(i), s.field_at(i)) {
                    if let Some(v) = build_from_reflect(b, field) {
                        entries.push((name.to_string(), v));
                    }
                }
            }
            Some(b.map(entries))
        }
        _ => Some(b.string(&format!("{value:?}"))),
    }
}

/// Convert a typed in-process value into a backend-native value in one pass.
pub fn build_from_value<B: ValueBuilder>(b: &B, value: ApiValue) -> B::Value {
    match value {
        HookValue::Unit => b.unit(),
        HookValue::Int(value) => b.int(value),
        HookValue::UInt(value) => b.uint(value),
        HookValue::Float(value) => b.float(value),
        HookValue::Bool(value) => b.bool(value),
        HookValue::Str(value) => b.string(&value),
        HookValue::Array(values) => b.array(
            values
                .into_iter()
                .map(|value| build_from_value(b, value))
                .collect(),
        ),
        HookValue::Map(values) => b.map(
            values
                .into_iter()
                .map(|(key, value)| (key, build_from_value(b, value)))
                .collect(),
        ),
        HookValue::Bytes(value) => b.bytes(&value),
    }
}

/// Build the backend's semantic two-vector value.
pub fn vec2_value<B: ValueBuilder>(b: &B, x: f64, y: f64) -> B::Value {
    b.vec2(x, y)
}

/// Build the backend's semantic three-vector value.
pub fn vec3_value<B: ValueBuilder>(b: &B, x: f64, y: f64, z: f64) -> B::Value {
    b.vec3(x, y, z)
}

/// Builder for the API-owned typed value used by generic introspection.
pub struct ApiValueBuilder;

impl ValueBuilder for ApiValueBuilder {
    type Value = ApiValue;

    fn unit(&self) -> Self::Value {
        HookValue::Unit
    }
    fn float(&self, value: f64) -> Self::Value {
        HookValue::Float(value)
    }
    fn int(&self, value: i64) -> Self::Value {
        HookValue::Int(value)
    }
    fn uint(&self, value: u64) -> Self::Value {
        lunco_api_core::api_value_from_u64(value)
    }
    fn bool(&self, value: bool) -> Self::Value {
        HookValue::Bool(value)
    }
    fn string(&self, value: &str) -> Self::Value {
        HookValue::Str(value.to_owned())
    }
    fn array(&self, values: Vec<Self::Value>) -> Self::Value {
        HookValue::Array(values)
    }
    fn map(&self, values: Vec<(String, Self::Value)>) -> Self::Value {
        HookValue::Map(values)
    }
    fn bytes(&self, bytes: &[u8]) -> Self::Value {
        HookValue::Bytes(bytes.to_vec())
    }
}

// ── Scoped World access ─────────────────────────────────────────────────────

thread_local! {
    /// Raw pointer to the World currently being scripted. Non-null only while a
    /// [`WorldScope`] guard is alive.
    static WORLD_PTR: Cell<*mut World> = const { Cell::new(std::ptr::null_mut()) };

    /// Typed owner context for synchronous script calls. The context is copied
    /// into each nested call and is never inferred from whichever clock happens
    /// to be installed in the World.
    static EXECUTION_CONTEXT: Cell<lunco_core::RuntimeExecutionContext> =
        const { Cell::new(lunco_core::RuntimeExecutionContext::unclassified()) };

    /// The session a running script acts on behalf of — the authority its
    /// [`cmd`] calls are gated against (design §3.4). `Some` only for a script
    /// launched by a *remote* networked session (captured at launch from the
    /// wire origin); `None` for a local / host-trusted launch (single-player,
    /// standalone, USD-embedded), where `cmd` stays ungated. Set per-entity by
    /// the scenario driver and per-eval by the `RunRhai` drain; reset to `None`
    /// whenever a [`WorldScope`] enters or drops, so it never leaks across evals.
    static SCRIPT_AUTHORITY: Cell<Option<SessionId>> = const { Cell::new(None) };

    /// True while a scenario program runs on a network client. Its [`cmd`]
    /// calls are then restricted to the user it serves: that user's window,
    /// requests for control, and the endpoints the session owns. Set per-pass by
    /// the scenario driver; reset with the [`WorldScope`] so it never leaks
    /// across evals.
    static SCRIPT_CLIENT_LOCAL: Cell<bool> = const { Cell::new(false) };

    /// Names of authoritative commands a client-targeted scenario tried to issue
    /// and were dropped this hook (see [`cmd_value`]). The scenario driver drains
    /// this per-entity via [`take_script_rejects`] and folds it into that
    /// scenario's *diagnostics* — the drop surfaces once in the editor as an
    /// authoring warning, not as a per-tick server log line. Deduped; reset with
    /// the [`WorldScope`].
    static SCRIPT_REJECTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// RAII guard that publishes a `&mut World` to the thread-local for the lifetime
/// of a script evaluation, restoring the caller on drop (even on panic).
pub struct WorldScope {
    previous_world: *mut World,
    previous_context: lunco_core::RuntimeExecutionContext,
    previous_authority: Option<SessionId>,
    previous_client_local: bool,
    previous_actor: ScriptActor,
    previous_rejects: Vec<String>,
}

impl WorldScope {
    /// Publish `world` and its owning cycle context for the guard's lifetime.
    pub fn enter(world: &mut World, context: lunco_core::RuntimeExecutionContext) -> Self {
        Self {
            previous_world: WORLD_PTR.with(|p| p.replace(world as *mut World)),
            previous_context: EXECUTION_CONTEXT.with(|c| c.replace(context)),
            previous_authority: SCRIPT_AUTHORITY.with(|a| a.replace(None)),
            previous_client_local: SCRIPT_CLIENT_LOCAL.with(|c| c.replace(false)),
            previous_actor: CURRENT_SELF.with(|c| c.replace(ScriptActor::Caller(0))),
            previous_rejects: SCRIPT_REJECTS.with(|r| std::mem::take(&mut *r.borrow_mut())),
        }
    }
}

impl Drop for WorldScope {
    fn drop(&mut self) {
        WORLD_PTR.with(|p| p.set(self.previous_world));
        EXECUTION_CONTEXT.with(|c| c.set(self.previous_context));
        SCRIPT_AUTHORITY.with(|a| a.set(self.previous_authority));
        SCRIPT_CLIENT_LOCAL.with(|c| c.set(self.previous_client_local));
        CURRENT_SELF.with(|c| c.set(self.previous_actor));
        SCRIPT_REJECTS.with(|r| *r.borrow_mut() = std::mem::take(&mut self.previous_rejects));
    }
}

/// Temporarily set the phase or event origin for one synchronous script call.
/// Dropping the guard restores its caller's context, including on an error.
pub struct ExecutionContextScope {
    previous: lunco_core::RuntimeExecutionContext,
}

impl ExecutionContextScope {
    /// Set a more specific context for a nested call in the current cycle.
    pub fn enter(context: lunco_core::RuntimeExecutionContext) -> Self {
        let previous = EXECUTION_CONTEXT.with(|current| {
            let previous = current.get();
            current.set(context);
            previous
        });
        Self { previous }
    }
}

impl Drop for ExecutionContextScope {
    fn drop(&mut self) {
        EXECUTION_CONTEXT.with(|current| current.set(self.previous));
    }
}

/// Read the immutable context supplied by the active invocation owner.
pub fn execution_context() -> lunco_core::RuntimeExecutionContext {
    EXECUTION_CONTEXT.with(Cell::get)
}

/// Set the session the current script acts on behalf of, for [`cmd`]
/// authorization. `None` = host-trusted (no gate). The scenario driver sets this
/// per-entity from its `ScriptAuthority`; the `RunRhai` drain sets it per-eval.
pub fn set_script_authority(session: Option<SessionId>) {
    SCRIPT_AUTHORITY.with(|a| a.set(session));
}

/// The session the current [`cmd`] is authorized against, if any.
pub fn script_authority() -> Option<SessionId> {
    SCRIPT_AUTHORITY.with(|a| a.get())
}

/// Mark the current script pass as a client-targeted scenario on a predicting
/// client, so [`cmd`] restricts it to the client-local command surface. Set by
/// the scenario driver; reset with the [`WorldScope`].
pub fn set_script_client_local(on: bool) {
    SCRIPT_CLIENT_LOCAL.with(|c| c.set(on));
}

/// Whether the current script is a scenario program on a network client, whose
/// `cmd()`s are restricted to the user it serves.
pub fn script_is_client_local() -> bool {
    SCRIPT_CLIENT_LOCAL.with(|c| c.get())
}

/// Take (and clear) the authoritative commands a client-targeted scenario tried to
/// issue and were dropped since the last drain. The scenario driver calls this
/// once per entity, right after its hooks, and turns any names into a single
/// per-scenario diagnostic — so the drop is surfaced once in the editor instead
/// of spamming the server log every tick.
pub fn take_script_rejects() -> Vec<String> {
    SCRIPT_REJECTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

/// Well-known capability keys for script operations that are NOT a reflected
/// command but are still authorized through the same [`CommandPolicyRegistry`]
/// gate as commands — structural mutation and reflected field/resource writes.
/// These operations mutate ECS directly rather than dispatching a command, so
/// they name their capability explicitly at the owning reflection seam.
pub mod capability {
    /// Structurally mutate a target entity from a script (`add` / `remove` a
    /// component, `despawn`). Registered `OWNED_CONTROL` (see
    /// `commands::register_command_policies`) so a remote script may only
    /// restructure entities its launching session owns.
    pub const STRUCTURAL_MUTATE: &str = "ScriptStructuralMutate";
    /// Mutate a reflected component field from a remote script. Ownership is
    /// required for the target entity, just like structural mutation.
    pub const FIELD_MUTATE: &str = "ScriptFieldMutate";
    /// Mutate a reflected global resource field from a remote script. There is
    /// no entity to own, so this is an Operator-floor capability.
    pub const SETTING_MUTATE: &str = "ScriptSettingMutate";
    /// Replace or remove an installed policy hook from a script. Hook changes
    /// alter authorization globally, so remote scripts need Operator authority.
    pub const POLICY_MUTATE: &str = "ScriptPolicyMutate";
}

/// Gate direct script mutations that do not pass through a reflected command.
///
/// A client-targeted script is allowed to issue an explicitly client-local
/// command through `cmd()`, or an ownership-gated predictive command such as
/// `SetPorts`. Direct reflection has no forwarding or
/// prediction path, so they are denied for client-local execution. This keeps
/// `set`, structural verbs, and raw port writes from silently changing
/// only one peer.
pub fn enforce_script_mutation(
    world: &World,
    capability: &str,
    target_gid: Option<u64>,
) -> Result<(), String> {
    ensure_script_mutation_allowed()?;
    validate_simulation_entity_access(world, target_gid, capability, ScriptEntityAccess::Write)?;
    // The host owns the world of a client, whoever the script serves.
    if script_is_client_local()
        || matches!(
            world.get_resource::<lunco_core_session::NetworkRole>(),
            Some(lunco_core_session::NetworkRole::Client)
        )
    {
        return Err(format!(
            "'{capability}' denied: a script on a network client cannot change the world directly; use a typed command"
        ));
    }
    enforce_script_authority(world, capability, target_gid)
}

/// Direction of direct scenario access to a live entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptEntityAccess {
    Read,
    Write,
}

/// Enforce the scenario's committed entity access plan for simulation-clock
/// world reads and direct writes. Modelica access stays represented by the
/// Modelica participant set because those entities also join the fixed-step
/// causal barrier.
pub fn validate_simulation_entity_access(
    world: &World,
    target_gid: Option<u64>,
    operation: &str,
    access: ScriptEntityAccess,
) -> Result<(), String> {
    if execution_context().clock != lunco_core::RuntimeClock::Simulation {
        return Ok(());
    }
    if execution_context().phase == lunco_core::RuntimePhase::DependencyPlan {
        return Err(format!(
            "simulation_dependencies may resolve entity ids but cannot access live entity state through {operation}"
        ));
    }
    let Some(gid) = target_gid else {
        return Ok(());
    };
    let Some(entity) = resolve_entity(world, gid) else {
        return Ok(());
    };
    let participants = world
        .get_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
        .ok_or_else(|| {
            format!("{operation} denied: SimulationBarrierParticipants is unavailable")
        })?;
    let scenario = resolve_entity(world, current_self()).ok_or_else(|| {
        format!("{operation} denied: no live scenario owns this simulation access")
    })?;
    let declared_access = match access {
        ScriptEntityAccess::Read => participants.scenario_declares_read(scenario, entity),
        ScriptEntityAccess::Write => participants.scenario_declares_write(scenario, entity),
    };
    let declared = declared_access
        || (participants.is_modelica_participant(entity)
            && participants.scenario_declares_modelica_dependency(scenario, entity));
    if declared {
        return Ok(());
    };
    let access_name = match access {
        ScriptEntityAccess::Read => "read",
        ScriptEntityAccess::Write => "write",
    };
    Err(format!(
        "{operation} targets entity {gid} without this scenario's declared dependency for {access_name}; include it in simulation_dependencies(me, ctx)"
    ))
}

/// Add an entity discovered during simulation execution to the calling
/// scenario's directional access plan.
///
/// The entity must already be live. Tracking grants access without changing
/// the participant's shared-clock membership.
fn track_simulation_entity_access(gid: i64, access: ScriptEntityAccess) -> Result<(), String> {
    if execution_context().clock != lunco_core::RuntimeClock::Simulation {
        return Err("dynamic entity access declarations require the Simulation clock".into());
    }
    if execution_context().phase == lunco_core::RuntimePhase::DependencyPlan {
        return Err("simulation_dependencies cannot add runtime entity access".into());
    }
    let gid = u64::try_from(gid).map_err(|_| format!("invalid entity id {gid}"))?;
    with_world(|world| {
        let entity = resolve_entity(world, gid).ok_or_else(|| format!("unknown entity {gid}"))?;
        let scenario = resolve_entity(world, current_self())
            .ok_or_else(|| "no live scenario owns this simulation access".to_string())?;
        let mut participants = world
            .get_resource_mut::<lunco_core_runtime::SimulationBarrierParticipants>()
            .ok_or_else(|| "SimulationBarrierParticipants is unavailable".to_string())?;
        let added = match access {
            ScriptEntityAccess::Read => participants.add_scenario_read(scenario, entity),
            ScriptEntityAccess::Write => participants.add_scenario_write(scenario, entity),
        };
        added
            .map(|_| ())
            .ok_or_else(|| "the scenario access plan is not committed".to_string())
    })
    .ok_or_else(|| "no world in scope".to_string())?
}

/// Declare a live entity read discovered during simulation execution.
pub fn track_simulation_entity_read(gid: i64) -> Result<(), String> {
    track_simulation_entity_access(gid, ScriptEntityAccess::Read)
}

/// Declare a live entity write discovered during simulation execution.
pub fn track_simulation_entity_write(gid: i64) -> Result<(), String> {
    track_simulation_entity_access(gid, ScriptEntityAccess::Write)
}

fn validate_simulation_target_dependency(
    world: &World,
    target_gids: &[u64],
    operation: &str,
) -> Result<(), String> {
    if execution_context().clock != lunco_core::RuntimeClock::Simulation {
        return Ok(());
    }
    let Some(participants) =
        world.get_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
    else {
        return Ok(());
    };
    let scenario = resolve_entity(world, current_self());
    for gid in target_gids {
        let Some(entity) = resolve_entity(world, *gid) else {
            continue;
        };
        if participants.is_modelica_participant(entity)
            && !scenario.is_some_and(|scenario| {
                participants.scenario_declares_modelica_dependency(scenario, entity)
                    || participants.scenario_declares_write(scenario, entity)
            })
        {
            return Err(format!(
                "{operation} targets Modelica entity {gid} without this scenario's declared dependency; include it in simulation_dependencies(me, ctx)"
            ));
        }
    }
    Ok(())
}

/// Read-only lifecycle phases cannot issue effects, independent of cadence.
pub fn ensure_script_effect_allowed() -> Result<(), String> {
    match execution_context().phase {
        lunco_core::RuntimePhase::DependencyPlan => Err(
            "simulation_dependencies is read-only; it may resolve dependency identities but cannot mutate the world".into(),
        ),
        lunco_core::RuntimePhase::Visualization => Err(
            "on_visualization accepts presentation commands such as SetSceneView; simulation writes require a simulation or interaction hook".into(),
        ),
        _ => Ok(()),
    }
}

/// Direct world writes require a mutable phase and a non-presentation caller.
pub fn ensure_script_mutation_allowed() -> Result<(), String> {
    ensure_script_effect_allowed()?;
    if execution_context().clock == lunco_core::RuntimeClock::Presentation {
        return Err("presentation programs must dispatch typed commands instead of mutating simulation state directly".into());
    }
    Ok(())
}

/// Typed commands retain their owner validation and authority at both cadences.
pub fn ensure_script_command_allowed(name: &str) -> Result<(), String> {
    // Visualization preparation can update only disposable owner-managed views.
    if execution_context().phase == lunco_core::RuntimePhase::Visualization
        && matches!(
            name,
            "SetSceneView"
                | "SetSceneViewObject"
                | "SetSceneViewObjectPosition"
                | "UpdateUsdCurveView"
        )
    {
        Ok(())
    } else {
        ensure_script_effect_allowed()
    }
}

/// The §3.4 authority gate, shared by [`cmd`] and the structural verbs so every
/// authoritative script mutation flows through ONE path: authorize operation
/// `op` on `target_gid` against the current [`script_authority`], exactly as the
/// networked command gate does ([`authorize`]: role lattice + ownership, policy
/// from [`CommandPolicyRegistry`]).
///
/// Returns `Ok` immediately when no authority is set (a local / host-trusted
/// launch → ungated). Fails CLOSED if the session resources are absent: an
/// authority is only ever set under active networking (a remote launch), so
/// their absence is a misconfiguration we must not silently wave through.
pub fn enforce_script_authority(
    world: &World,
    op: &str,
    target_gid: Option<u64>,
) -> Result<(), String> {
    // Remote script authority is bound to the launching session and uses the
    // same role/ownership/policy lattice as networked command dispatch. Local
    // host launches intentionally have no remote session to authorize.
    let Some(session) = script_authority() else {
        return Ok(());
    };
    let (Some(hooks), Some(reg), Some(rbac), Some(pol)) = (
        world.get_resource::<lunco_hooks::HookRegistry>(),
        world.get_resource::<SessionRegistry>(),
        world.get_resource::<SessionRbac>(),
        world.get_resource::<CommandPolicyRegistry>(),
    ) else {
        return Err(format!(
            "'{op}' denied: script authority set but session registries are unavailable"
        ));
    };
    // `ControlPathRegistry` is a plain default when absent: an app that never
    // declares a blackout has none down, so the gate is unchanged.
    let paths = world
        .get_resource::<lunco_core_session::ControlPathRegistry>()
        .cloned()
        .unwrap_or_default();
    authorize(hooks, reg, rbac, pol, &paths, session, op, target_gid).map_err(|r| r.to_string())
}

/// Distinct reflected authorization identities for this script command.
fn command_target_gids(world: &World, name: &str, params: &ApiValue) -> Result<Vec<u64>, String> {
    let app_reg = world.resource::<AppTypeRegistry>();
    let type_reg = app_reg.read();
    type_reg
        .get_with_short_type_path(name)
        .map(|registration| authz_target_gids_value(params, registration.type_id(), &type_reg))
        .unwrap_or_else(|| Ok(Vec::new()))
}

/// Run `f` with the scoped World, or return `None` outside a script evaluation.
///
/// SAFETY: the pointer is only ever set to a live `&mut World` borrow held by an
/// evaluation for the duration of the call, and it is TAKEN out of the slot while
/// `f` runs — a nested `with_world` sees null and returns `None` instead of
/// reconstructing a second live `&mut` — so the reconstructed `&mut` is unique.
pub fn with_world<R>(f: impl FnOnce(&mut World) -> R) -> Option<R> {
    WORLD_PTR.with(|p| {
        let ptr = p.replace(std::ptr::null_mut());
        if ptr.is_null() {
            return None;
        }
        let result = f(unsafe { &mut *ptr });
        p.set(ptr);
        Some(result)
    })
}

/// Resolve a reflected global entity id through the authoritative API registry.
pub fn resolve_entity(world: &World, gid: u64) -> Option<Entity> {
    world
        .get_resource::<GlobalEntityIndex>()?
        .resolve(&GlobalEntityId::from_raw(gid))
}

/// The session id currently controlling `gid`, or `None` if nobody owns it. Reads the same
/// [`SessionRegistry`] ownership the possession arbiter uses, so a scenario can
/// answer "is this rover controlled, and by whom?" **uniformly across human and AI**
/// drivers — the observability the audit flagged as missing.
pub fn owner_of(gid: u64) -> Option<u64> {
    with_world(|world| Some(world.get_resource::<SessionRegistry>()?.owner_of(gid)?.0)).flatten()
}

/// The session id used by commands emitted on this peer. Authored policy uses
/// this only to compare generic authority ownership; it does not encode a
/// vehicle, controller, or product-specific role in the engine.
pub fn local_session_id() -> Option<u64> {
    with_world(|world| {
        world
            .get_resource::<lunco_core_session::LocalSession>()
            .map(|session| session.0.0)
    })
    .flatten()
}

/// The role of `gid`'s controlling session — or `None` if unowned. Falls back to
/// `"Owner"` for an owned-but-unregistered (local) session. The human-vs-AI test.
pub fn controller_role(gid: u64) -> Option<String> {
    with_world(|world| {
        let owner = world.get_resource::<SessionRegistry>()?.owner_of(gid)?;
        let role = world
            .get_resource::<SessionRbac>()
            .and_then(|rbac| rbac.sessions.get(&owner.0).map(|s| format!("{:?}", s.role)))
            .unwrap_or_else(|| "Owner".to_string());
        Some(role)
    })
    .flatten()
}

// ── Verbs: write (cmd) ──────────────────────────────────────────────────────

fn command_result_error(id: u64, status: &str, error: impl Into<String>) -> ApiValue {
    HookValue::map([
        ("id", api_value_from_u64(id)),
        ("ok", HookValue::Bool(false)),
        ("status", HookValue::Str(status.to_owned())),
        ("error", HookValue::Str(error.into())),
    ])
}

/// Whether a reflected field or API parameter names application-owned Twin
/// routing state. This contract is shared by runtime projection and authoring
/// catalog filtering.
pub fn is_workspace_twin_selector_name(name: &str) -> bool {
    matches!(
        name,
        "twin_id"
            | "owner_twin_id"
            | "target_twin_id"
            | "workspace_twin_id"
            | "workspace_twin"
            | "active_twin_id"
            | "scope_id"
            | "active_twin"
            | "host_twin"
            | "mount_authority"
            | "asset_authority"
    )
}

/// A selector may be named `twin` when its reflected type carries an
/// application-owned Twin identity.
pub fn is_workspace_twin_selector(name: &str, type_name: &str) -> bool {
    is_workspace_twin_selector_name(name)
        || (name == "twin" && (type_name.contains("u64") || type_name.contains("TwinId")))
}

/// Remove application-owned workspace Twin selectors from values returned to
/// Twin-scoped scripts. The typed Rust execution context remains the authority
/// used to bind command targets; authored Twin code does not need these ids.
fn hide_workspace_twin_identity(value: &mut ApiValue, parent: Option<&str>) {
    match value {
        HookValue::Array(values) => {
            for value in values {
                hide_workspace_twin_identity(value, parent);
            }
        }
        HookValue::Map(fields) => {
            let scope_is_twin = fields.iter().any(|(name, value)| {
                name == "kind" && matches!(value, HookValue::Str(kind) if kind == "twin")
            });
            fields.retain(|(name, value)| {
                let named_identity = is_workspace_twin_selector_name(name);
                let twin_scalar =
                    name == "twin" && matches!(value, HookValue::Int(_) | HookValue::UInt(_));
                let nested_twin_id = parent == Some("workspace_twin") && name == "id";
                !(named_identity || twin_scalar || nested_twin_id)
            });
            for (name, value) in fields {
                let nested_parent =
                    matches!(name.as_str(), "twin" | "active_twin" | "workspace_twin")
                        .then_some("workspace_twin")
                        .or_else(|| (name == "scope" && scope_is_twin).then_some("workspace_twin"));
                hide_workspace_twin_identity(value, nested_parent);
            }
        }
        _ => {}
    }
}

#[cfg(feature = "workspace")]
use lunco_assets_core::redact_opaque_twin_authorities as redact_opaque_authority_tokens;

#[cfg(not(feature = "workspace"))]
fn redact_opaque_authority_tokens(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut run_start = None;
    for (index, character) in text.char_indices() {
        if character.is_ascii_hexdigit() {
            run_start.get_or_insert(index);
        } else if let Some(start) = run_start.take() {
            let run = &text[start..index];
            if run.len() == MOUNT_AUTHORITY_LEN && text[..start].ends_with("twin://") {
                output.push_str("[Twin source]");
            } else {
                output.push_str(run);
            }
            output.push(character);
        } else {
            output.push(character);
        }
    }
    if let Some(start) = run_start {
        let run = &text[start..];
        if run.len() == MOUNT_AUTHORITY_LEN && text[..start].ends_with("twin://") {
            output.push_str("[Twin source]");
        } else {
            output.push_str(run);
        }
    }
    output
}

/// Characters in a mount authority: a UUID in simple hexadecimal form.
const MOUNT_AUTHORITY_LEN: usize = 32;

fn sanitize_mount_authority_text(text: String, world: Option<&World>) -> String {
    // Field names and labels are too short to hold an authority, and they are
    // nearly every string of an answer.
    if text.len() < MOUNT_AUTHORITY_LEN {
        return text;
    }
    #[cfg(feature = "workspace")]
    if let Some(roots) =
        world.and_then(|world| world.get_resource::<lunco_assets_core::TwinRoots>())
    {
        return roots
            .stable_source_text(&text)
            .unwrap_or_else(|_| redact_opaque_authority_tokens(&text));
    }
    #[cfg(not(feature = "workspace"))]
    let _ = world;
    redact_opaque_authority_tokens(&text)
}

fn sanitize_mount_authorities(value: &mut ApiValue, world: Option<&World>) {
    match value {
        HookValue::Array(values) => {
            for value in values {
                sanitize_mount_authorities(value, world);
            }
        }
        HookValue::Map(fields) => {
            for (name, value) in fields {
                *name = sanitize_mount_authority_text(std::mem::take(name), world);
                sanitize_mount_authorities(value, world);
            }
        }
        HookValue::Str(value) => {
            *value = sanitize_mount_authority_text(std::mem::take(value), world);
        }
        _ => {}
    }
}

/// Project a standalone script-facing diagnostic through the same private
/// mount-authority boundary used for typed script values.
pub fn project_script_text(mut text: String) -> String {
    if with_world(|world| {
        text = sanitize_mount_authority_text(std::mem::take(&mut text), Some(world));
    })
    .is_none()
    {
        text = sanitize_mount_authority_text(text, None);
    }
    text
}

/// Project one typed script result. Mount authorities are always translated to
/// stable source identities; Twin-scoped scripts also lose app-owned Twin
/// selectors. The owned value is projected in place, retaining its containers.
pub fn project_script_value(mut value: ApiValue) -> ApiValue {
    if execution_context()
        .route
        .is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin)
    {
        hide_workspace_twin_identity(&mut value, None);
    }
    if with_world(|world| sanitize_mount_authorities(&mut value, Some(world))).is_none() {
        sanitize_mount_authorities(&mut value, None);
    }
    value
}

fn twin_scope_identity_path(path: &str) -> bool {
    let segments = path.split('.').collect::<Vec<_>>();
    segments.iter().any(|name| {
        is_workspace_twin_selector_name(name) || matches!(*name, "twin" | "workspace_twin")
    }) || segments.windows(2).any(|pair| pair == ["scope", "id"])
}

fn project_reflected_script_read<B: ValueBuilder>(
    world: &World,
    builder: &B,
    path: &str,
    value: &dyn bevy::reflect::PartialReflect,
) -> Option<B::Value> {
    let twin_scope = execution_context()
        .route
        .is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin);
    if !twin_scope {
        return build_from_reflect(builder, value);
    }
    if twin_scope_identity_path(path) {
        return None;
    }
    let compound = matches!(
        value.reflect_ref(),
        bevy::reflect::ReflectRef::List(_)
            | bevy::reflect::ReflectRef::Array(_)
            | bevy::reflect::ReflectRef::Map(_)
            | bevy::reflect::ReflectRef::Tuple(_)
            | bevy::reflect::ReflectRef::TupleStruct(_)
            | bevy::reflect::ReflectRef::Struct(_)
    );
    if !compound {
        if let Some(text) = value
            .try_as_reflect()
            .and_then(|value| value.as_any().downcast_ref::<String>())
        {
            let text = sanitize_mount_authority_text(text.clone(), Some(world));
            return Some(builder.string(&text));
        }
        return build_from_reflect(builder, value);
    }
    let mut typed = build_from_reflect(&ApiValueBuilder, value)?;
    hide_workspace_twin_identity(&mut typed, None);
    sanitize_mount_authorities(&mut typed, Some(world));
    Some(build_from_value(builder, typed))
}

/// Bind command identity fields from the active execution owner. The identity
/// stays in the typed runtime context and reflected command boundary; Rhai
/// receives no workspace Twin ID from a Twin-scoped callback.
fn bind_execution_twin_identity(
    params: ApiValue,
    registration: &bevy::reflect::TypeRegistration,
) -> Result<ApiValue, String> {
    let bevy::reflect::TypeInfo::Struct(info) = registration.type_info() else {
        return Ok(params);
    };
    let identity_fields: Vec<String> = (0..info.field_len())
        .filter_map(|index| info.field_at(index))
        .filter_map(|field| {
            (field.name() == "twin_id"
                || field.name() == "owner_twin_id"
                || (field.name() == "twin" && field.type_id() == std::any::TypeId::of::<u64>()))
            .then(|| field.name().to_owned())
        })
        .collect();
    if identity_fields.is_empty() {
        return Ok(params);
    }

    let context = execution_context();
    let twin_route = context
        .route
        .filter(|route| route.scope == lunco_core::RuntimeScope::Twin);
    let target = if let Some(route) = twin_route {
        route.owner_id.ok_or_else(|| {
            "Twin-scoped command cannot resolve its application-owned Twin target".to_owned()
        })?
    } else if let Some(target) = context.target_twin_id {
        target
    } else {
        return Ok(params);
    };

    let ApiValue::Map(mut fields) = params else {
        return Ok(params);
    };
    for name in identity_fields {
        let index = fields.iter().position(|(field, _)| field == &name);
        match index {
            Some(index) if matches!(&fields[index].1, HookValue::Unit) => {
                fields[index].1 = HookValue::UInt(target);
            }
            Some(_) if twin_route.is_some() => {
                return Err(
                    "Twin-scoped commands cannot supply application-owned Twin identity".into(),
                );
            }
            Some(index) => match &fields[index].1 {
                HookValue::UInt(value) if *value == target => {}
                HookValue::Int(value) if u64::try_from(*value).ok() == Some(target) => {}
                _ => return Err("command Twin target does not match its execution owner".into()),
            },
            None => fields.push((name, HookValue::UInt(target))),
        }
    }
    Ok(HookValue::Map(fields))
}

/// Whether this host exposes an unambiguous public command with this name.
/// Execution-time authority and target validation still belong to dispatch.
pub fn command_available(name: &str) -> Result<bool, String> {
    with_world(|world| {
        let registry = world
            .get_resource::<AppTypeRegistry>()
            .ok_or("Command discovery requires the host type registry")?
            .read();
        // A window-owned command this World forwards is available here.
        let routed = world
            .get_resource::<lunco_api::route::CommandRoute>()
            .is_some_and(|route| route.routes_window_command(name));
        match find_api_command(&registry, name, world.get_resource::<ApiVisibility>()) {
            Ok(_) => Ok(true),
            Err(error @ lunco_api::discovery::ApiCommandLookupError::Ambiguous) => {
                Err(error.message(name))
            }
            Err(_) => Ok(routed),
        }
    })
    .ok_or("Command discovery requires a script world")?
}

/// Fire a typed command through `ApiCommandEvent` (the same entry point the
/// HTTP API / MCP use) and return its typed `{ id, ok, status, data?, error? }`
/// result. The bridge drains a bounded number of command queues; genuinely
/// asynchronous work returns `status = "pending"` and can be checked with
/// [`command_result`].
pub fn cmd_value(name: &str, params: ApiValue) -> ApiValue {
    let id = OpId::new().0;
    let result = with_world(|world| {
        if let Err(error) = ensure_script_command_allowed(name) {
            return command_result_error(id, "rejected", error);
        }
        if world
            .get_resource::<IgnoredScenarioCommands>()
            .is_some_and(|commands| commands.accepts(name))
        {
            return HookValue::map([
                ("id", api_value_from_u64(id)),
                ("ok", HookValue::Bool(true)),
                ("status", HookValue::Str("applied".into())),
            ]);
        }

        // Rhai is an in-process transport, but it still uses the same public
        // typed-command contract as HTTP/MCP. Resolve the marker, visibility,
        // ambiguity, and reflected parameter schema before any client or RBAC
        // policy can run. The dispatcher repeats the marker check because
        // `ApiCommandEvent` is also an internal event that callers can trigger
        // directly.
        let type_registry = world.resource::<AppTypeRegistry>().clone();
        let type_reg = type_registry.read();
        let visibility = world.get_resource::<ApiVisibility>();
        // A window-owned command this World has no type for is dispatched to
        // the window World that serves it, which validates its parameters.
        let routed = world
            .get_resource::<lunco_api::route::CommandRoute>()
            .is_some_and(|route| route.routes_window_command(name));
        let mut window_owned = routed;
        let (params, target_gids) = match find_api_command(&type_reg, name, visibility) {
            Ok(registration) => {
                window_owned |= lunco_api::route::command_owner(registration)
                    == Some(lunco_core::WorldOwner::Window);
                let params = match bind_execution_twin_identity(params, registration) {
                    Ok(params) => params,
                    Err(error) => return command_result_error(id, "rejected", error),
                };
                let Some(entity_registry) = world.get_resource::<GlobalEntityIndex>() else {
                    return command_result_error(
                        id,
                        "failed",
                        "API entity registry is unavailable",
                    );
                };
                if let Err(error) = validate_command_params_value(
                    name,
                    &params,
                    registration,
                    &type_reg,
                    entity_registry,
                ) {
                    return command_result_error(id, "rejected", error);
                }
                drop(type_reg);
                let target_gids = match command_target_gids(world, name, &params) {
                    Ok(target_gids) => target_gids,
                    Err(error) => return command_result_error(id, "rejected", error),
                };
                if let Err(error) = validate_simulation_target_dependency(world, &target_gids, name)
                {
                    return command_result_error(id, "rejected", error);
                }
                (params, target_gids)
            }
            Err(ApiCommandLookupError::NotFound | ApiCommandLookupError::NotApiCommand)
                if routed =>
            {
                (params, Vec::new())
            }
            Err(error) => {
                return command_result_error(id, "rejected", error.message(name));
            }
        };

        // A program on a client serves that peer's user. It may:
        // 1. change the user's own window (a window-owned command);
        // 2. ask the host for control of an endpoint, give it back, ask the
        //    host's programs for something, or draw markers on this computer;
        // 3. drive what its session owns: an ownership-gated command (such as
        //    `SetPorts`) applies here at once as a prediction and is
        //    re-authorized by the host under the same gate.
        // Anything else changes shared state, which the host's own copy of the
        // scene decides.
        if script_is_client_local() {
            let policies = world.get_resource::<CommandPolicyRegistry>();
            let allowed =
                window_owned || policies.is_some_and(|registry| registry.serves_client_user(name));
            let owns_target = !allowed
                && policies.is_some_and(|reg| reg.policy_for(name).ownership_gated)
                && !target_gids.is_empty()
                && match (
                    world.get_resource::<lunco_core_session::LocalSession>(),
                    world.get_resource::<SessionRegistry>(),
                ) {
                    (Some(local), Some(reg)) => {
                        target_gids.iter().all(|gid| reg.owns(local.0, *gid))
                    }
                    _ => false,
                };
            if !allowed && !owns_target {
                // Record the dropped command name for the driver to surface as a
                // per-scenario diagnostic (once, located to the script) rather
                // than logging it every tick. Dedup within the pass.
                SCRIPT_REJECTS.with(|r| {
                    let mut v = r.borrow_mut();
                    if !v.iter().any(|n| n == name) {
                        v.push(name.to_string());
                    }
                });
                return command_result_error(
                    id,
                    "rejected",
                    format!("`{name}` is not permitted from a client-targeted script"),
                );
            }
        }
        // §3.4: a script launched by a remote session must not exceed that
        // session's authority. When an authority is set (remote launch),
        // re-authorize through the SAME gate the networked command path uses; an
        // unset authority (local / host-trusted launch) stays ungated after the
        // shared public-command schema gate above.
        if script_authority().is_some() {
            let authorization_targets = if target_gids.is_empty() {
                vec![None]
            } else {
                target_gids.iter().copied().map(Some).collect()
            };
            for target_gid in authorization_targets {
                if let Err(error) = enforce_script_authority(world, name, target_gid) {
                    return command_result_error(id, "rejected", error);
                }
            }
        }
        world.trigger(ApiCommandEvent {
            command: name.to_string(),
            params,
            id,
            correlation_id: None,
            origin: Some(lunco_core::CommandOrigin::Rhai {
                context: execution_context(),
                actor: (current_self() != 0)
                    .then(|| lunco_core::GlobalEntityId::from_raw(current_self())),
                authority: script_authority(),
                client_local: script_is_client_local(),
            }),
        });
        // The dispatcher and the typed handler both use `commands.queue`: the
        // first flush runs the reflected command, while the handler's queued
        // work is a second queue generation. Drain a small bounded number of
        // generations so Rhai receives the terminal validation error instead
        // of mistaking a queued-but-rejected edit for success. Truly async
        // commands still return their id without blocking the simulation.
        for _ in 0..4 {
            world.flush();
            if world
                .get_resource::<CommandResults>()
                .is_some_and(|results| results.get(id).is_some())
            {
                break;
            }
        }
        let outcome = world
            .get_resource::<CommandResults>()
            .and_then(|r| r.get(id).cloned());
        command_result_value(id, outcome.as_ref())
    })
    .unwrap_or_else(|| command_result_error(id, "failed", "no world in scope"));
    project_script_value(result)
}

/// `cmd` as a native value: fire a typed command and lower the typed result.
pub fn cmd<B: ValueBuilder>(b: &B, name: &str, params: ApiValue) -> B::Value {
    build_from_value(b, cmd_value(name, params))
}

/// Read the terminal state of a command issued by `cmd()`. Deferred handlers
/// may finish on a later world flush; exposing the shared command-result store
/// lets Rhai tests and tools wait for that result without treating acceptance
/// as success.
pub fn command_result_value_for_id(id: u64) -> ApiValue {
    let result = with_world(|world| {
        let outcome = world
            .get_resource::<CommandResults>()
            .and_then(|results| results.get(id));
        command_result_value(id, outcome)
    })
    .unwrap_or_else(|| command_result_error(id, "failed", "no world in scope"));
    project_script_value(result)
}

/// Native-value wrapper for [`command_result_value_for_id`].
pub fn command_result<B: ValueBuilder>(b: &B, id: u64) -> B::Value {
    build_from_value(b, command_result_value_for_id(id))
}

// ── Verbs: query ────────────────────────────────────────────────────────────

/// Invoke a registered query by name using typed in-process values.
///
/// `Ok(None)` is a successful provider response with no data. Missing providers
/// and provider errors are `Err`, so callers can distinguish an empty answer
/// from a broken or unavailable query surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptQueryError {
    /// Canonical API category for the failure.
    pub code: ApiErrorCode,
    /// Owner-provided diagnostic.
    pub message: String,
}

/// Code [`ApiErrorCode::Unauthorized`] is a read that the calling program does
/// not declare in `simulation_dependencies`; nothing else has it.
///
/// A query the other World serves is rejected here: its answer arrives on a
/// later update, so it is requested with [`request_query_id`] instead.
pub fn query_value(name: &str, params: ApiValue) -> Result<Option<ApiValue>, ScriptQueryError> {
    let routed = with_world(|world| {
        lunco_api::query_routed(world, name)
            .map(|routed| routed && !lunco_api::scripts_read_own_world(world, name))
    });
    match routed {
        Some(Ok(true)) => {
            return Err(ScriptQueryError {
                code: ApiErrorCode::CommandRejected,
                message: format!(
                    "query '{name}' is served by the other World; request it with \
                     request_query(name, params) and read query_answer(id)"
                ),
            });
        }
        Some(Err(message)) => {
            return Err(ScriptQueryError {
                code: ApiErrorCode::CommandRejected,
                message,
            });
        }
        Some(Ok(false)) | None => {}
    }
    let access = with_world(|world| -> Result<(), ScriptQueryError> {
        if execution_context().clock != lunco_core::RuntimeClock::Simulation {
            return Ok(());
        }
        let Some(provider) = world
            .get_resource::<ApiQueryRegistry>()
            .and_then(|registry| registry.get(name))
        else {
            return Ok(());
        };
        match provider.simulation_read_scope(&params) {
            SimulationQueryReadScope::EntityTargets => {}
            SimulationQueryReadScope::SceneGeneration => {
                // A scene between two generations is a state that passes, not
                // a fault of the program.
                validate_simulation_scene_query_access(world, name).map_err(|message| {
                    ScriptQueryError {
                        code: ApiErrorCode::CommandRejected,
                        message,
                    }
                })?;
            }
            SimulationQueryReadScope::ScenarioDeclared => {
                validate_simulation_query_read(world, name).map_err(|message| {
                    ScriptQueryError {
                        code: ApiErrorCode::Unauthorized,
                        message,
                    }
                })?;
            }
        }
        for target in provider.simulation_entity_reads(&params) {
            validate_simulation_entity_access(
                world,
                Some(target.get()),
                name,
                ScriptEntityAccess::Read,
            )
            .map_err(|message| ScriptQueryError {
                code: ApiErrorCode::Unauthorized,
                message,
            })?;
        }
        Ok(())
    });
    if let Some(Err(error)) = access {
        return Err(ScriptQueryError {
            code: error.code,
            message: format!("query refused: {}", error.message),
        });
    }
    with_world(|world| execute_query_value(world, name, &params))
        .ok_or_else(|| ScriptQueryError {
            code: ApiErrorCode::InternalError,
            message: "no world in scope".to_owned(),
        })?
        .map(|value| value.map(project_script_value))
        .map_err(|error| ScriptQueryError {
            code: error.code,
            message: format!("query '{name}' failed: {}", error.message),
        })
}

fn script_query_error_status(code: ApiErrorCode) -> &'static str {
    match code {
        ApiErrorCode::Unauthorized => "unauthorized",
        ApiErrorCode::DeserializationError => "invalid",
        ApiErrorCode::EntityNotFound | ApiErrorCode::CommandNotFound => "not_found",
        ApiErrorCode::CommandRejected => "rejected",
        ApiErrorCode::InternalError => "failed",
    }
}

fn script_query_error_value(error: &ScriptQueryError) -> ApiValue {
    ApiValue::map([
        ("ok", ApiValue::Bool(false)),
        (
            "status",
            ApiValue::str(script_query_error_status(error.code)),
        ),
        ("code", ApiValue::Int(error.code as u16 as i64)),
        ("error", ApiValue::str(error.message.clone())),
    ])
}

/// `query` as a native value. Successful data remains the provider's native
/// value; a successful no-data response is unit. Errors of the provider become
/// an explicit `#{ ok: false, status, code, error }` value so a script can branch
/// on the typed failure category without parsing the provider's diagnostic.
///
/// A read that the program's `simulation_dependencies` does not declare is `Err`
/// with the message: it fails the same way on every call, and as a value a script
/// that reads one field of the answer would take it for "no data".
pub fn query<B: ValueBuilder>(b: &B, name: &str, params: ApiValue) -> Result<B::Value, String> {
    match query_value(name, params) {
        Ok(Some(data)) => Ok(build_from_value(b, data)),
        Ok(None) => Ok(b.unit()),
        Err(error) if error.code == ApiErrorCode::Unauthorized => Err(error.message),
        Err(error) => Ok(build_from_value(
            b,
            project_script_value(script_query_error_value(&error)),
        )),
    }
}

/// Request query `name` and return the id its answer is read under with
/// [`query_answer_value`]. A query this World serves is answered at once,
/// with the access checks of [`query_value`]; one the other World serves is
/// pending until that World answers. A read that the program does not declare is
/// `Err`, as in [`query`].
pub fn request_query_id(name: &str, params: ApiValue) -> Result<u64, String> {
    let id = OpId::new().0;
    let answer = |result: lunco_api::ApiQueryResult| {
        with_world(|world| {
            world
                .get_resource_or_init::<lunco_api::QueryAnswers>()
                .insert(id, lunco_api::QueryAnswer::Answered(result));
        });
    };
    match with_world(|world| lunco_api::query_routed(world, name)) {
        Some(Ok(true)) => {
            with_world(|world| {
                lunco_api::route_query(world, name, params, lunco_api::QueryCaller::InProcess(id))
            });
        }
        Some(Ok(false)) => match query_value(name, params) {
            Err(error) if error.code == ApiErrorCode::Unauthorized => return Err(error.message),
            result => answer(
                result.map_err(|error| lunco_api::ApiQueryError::new(error.code, error.message)),
            ),
        },
        Some(Err(message)) => answer(Err(lunco_api::ApiQueryError::new(
            ApiErrorCode::CommandRejected,
            message,
        ))),
        None => {}
    }
    Ok(id)
}

/// The answer of a [`request_query_id`] request: `#{ ok: false, status:
/// "pending" }` until it arrives, `#{ ok: true, status: "ok", data }` for a
/// provider result, and the `query` error value for a failure or an unknown id.
pub fn query_answer_value(id: u64) -> ApiValue {
    let answer = with_world(|world| {
        world
            .get_resource::<lunco_api::QueryAnswers>()
            .and_then(|answers| answers.get(id).cloned())
    })
    .flatten();
    let value = match answer {
        Some(lunco_api::QueryAnswer::Pending) => ApiValue::map([
            ("ok", ApiValue::Bool(false)),
            ("status", ApiValue::str("pending")),
        ]),
        Some(lunco_api::QueryAnswer::Answered(Ok(data))) => ApiValue::map([
            ("ok", ApiValue::Bool(true)),
            ("status", ApiValue::str("ok")),
            ("data", data.unwrap_or(ApiValue::Unit)),
        ]),
        Some(lunco_api::QueryAnswer::Answered(Err(error))) => {
            script_query_error_value(&ScriptQueryError {
                code: error.code,
                message: error.message,
            })
        }
        None => script_query_error_value(&ScriptQueryError {
            code: ApiErrorCode::CommandNotFound,
            message: format!("no query was requested under id {id}"),
        }),
    };
    project_script_value(value)
}

/// Native-value wrapper for [`query_answer_value`].
pub fn query_answer<B: ValueBuilder>(b: &B, id: u64) -> B::Value {
    build_from_value(b, query_answer_value(id))
}

// ── Verbs: ports ──────────────────────────────────────────────────────────────
//
// The co-sim **port registry** ([`lunco_port_core::ports::PortRegistry`]) is the one
// surface every participant exchanges scalars through — the wire engine, the API
// (`GetPort`/`SetPorts`), the inspector, and (here) scripts. A script reaches
// Modelica variables, avian rigid-body state (`mass`, `inertia_*`, `com_*`,
// `force_*`, `quat_*`, …), joint angles, and hardware ports by the SAME path the
// simulation uses — language-neutral, so rhai and python share it.

/// Read a co-sim port value on entity `gid`. `None` means the canonical
/// co-simulation namespace has no port with that name. A name that is both an
/// input and an output gives the output. The scripting `get` verb
/// consults it after the generic reflected component namespace.
pub fn read_port(gid: u64, name: &str) -> Option<f64> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        let registry = world.get_resource::<lunco_port_core::ports::PortRegistry>()?;
        registry.read_port(world, entity, name)
    })
    .flatten()
}

/// Read the ports `names` of entity `gid`, each as [`read_port`] does, in the
/// order asked. The outer `None` means there is no such entity, the calling
/// scenario may not read it, or one of the names is no port of it; an inner
/// `None` is a declared port that has no sample yet.
pub fn read_port_values<'n>(
    gid: u64,
    names: impl IntoIterator<Item = &'n str>,
) -> Option<Vec<Option<f64>>> {
    with_world(|world| {
        validate_simulation_entity_access(world, Some(gid), "port_map", ScriptEntityAccess::Read)
            .ok()?;
        let entity = resolve_entity(world, gid)?;
        let registry = world.get_resource::<lunco_port_core::ports::PortRegistry>()?;
        names
            .into_iter()
            .map(|name| registry.read_declared_port(world, entity, name))
            .collect()
    })
    .flatten()
}

/// Read the **input** named `name` on entity `gid`, also where an output has the
/// same name. `None` means the entity has no such input.
pub fn read_input_port(gid: u64, name: &str) -> Option<f64> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        let registry = world.get_resource::<lunco_port_core::ports::PortRegistry>()?;
        registry.read_input_port(world, entity, name)
    })
    .flatten()
}

fn validate_simulation_scene_query_access(world: &World, operation: &str) -> Result<(), String> {
    let context = execution_context();
    let Some(route) = context.route else {
        return Err(format!(
            "{operation} denied: Simulation query requires a loaded scene"
        ));
    };
    if !route.scope.owns_scene() || route.cycle != lunco_core::RuntimeCycle::Simulation {
        return Err(format!(
            "{operation} denied: Simulation query requires the simulation cycle of a scene script"
        ));
    }
    let coordinator = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .ok_or_else(|| {
            format!("{operation} denied: scene transition coordinator is unavailable")
        })?;
    if coordinator.active_id().is_some()
        || coordinator.completed_generation() != Some(route.generation)
    {
        return Err(format!(
            "{operation} denied: query route generation {} is not the committed scene generation",
            route.generation
        ));
    }
    Ok(())
}

fn validate_simulation_query_read(world: &World, operation: &str) -> Result<(), String> {
    if execution_context().phase == lunco_core::RuntimePhase::DependencyPlan {
        return Err(format!(
            "{operation} denied: broad API queries cannot run while simulation_dependencies is being resolved"
        ));
    }
    let participants = world
        .get_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
        .ok_or_else(|| {
            format!("{operation} denied: SimulationBarrierParticipants is unavailable")
        })?;
    let scenario = resolve_entity(world, current_self()).ok_or_else(|| {
        format!("{operation} denied: no live scenario owns this simulation query")
    })?;
    if participants.scenario_declares_query_read(scenario, operation) {
        return Ok(());
    }
    Err(format!(
        "the program did not declare the query '{operation}'; add \"{operation}\" to `query_reads` of simulation_dependencies"
    ))
}

/// Reject live-port access during dependency planning and require the calling
/// scenario's Modelica or generic entity access declaration at simulation time.
///
/// Modelica declarations authorize access on the shared clock. Generic entity
/// declarations authorize access independently of clock membership. Port access from
/// application/presentation cycles observes committed state without joining
/// the authoritative simulation barrier.
pub fn validate_simulation_port_read_access(gid: u64, name: &str) -> Result<(), String> {
    if execution_context().clock != lunco_core::RuntimeClock::Simulation {
        return Ok(());
    }
    let phase = execution_context().phase;
    with_world(|world| {
        let Some(entity) = resolve_entity(world, gid) else {
            return Ok(());
        };
        let registry = world
            .get_resource::<lunco_port_core::ports::PortRegistry>()
            .ok_or_else(|| "PortRegistry resource is not present".to_owned())?;
        let is_port = registry.has_output_port(world, entity, name)
            || registry.has_input_port(world, entity, name);
        if !is_port {
            return Ok(());
        }
        if phase == lunco_core::RuntimePhase::DependencyPlan {
            return Err(format!(
                "simulation_dependencies may resolve entity ids but cannot read live port {name:?} on entity {gid}"
            ));
        }
        validate_simulation_entity_access(
            world,
            Some(gid),
            &format!("Modelica port {name:?}"),
            ScriptEntityAccess::Read,
        )
    })
    .ok_or_else(|| "no active world is available to the script bridge".to_owned())?
}

// ── Verbs: reads ────────────────────────────────────────────────────────────

/// Split `"Type.field.sub"` into the type's short name and a reflect sub-path
/// (`".field.sub"`). A bare `"Type"` yields an empty sub-path (the whole value).
fn split_type_path(path: &str) -> (&str, String) {
    match path.split_once('.') {
        Some((ty, rest)) => (ty, format!(".{rest}")),
        None => (path, String::new()),
    }
}

/// `get(id, "Component.field")` — generic reflection read as a native value.
pub fn get_field<B: ValueBuilder>(b: &B, gid: u64, path: &str) -> Option<B::Value> {
    let (comp, sub) = split_type_path(path);

    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let registration = reg.get_with_short_type_path(comp)?;
        let reflect_component = registration.data::<ReflectComponent>()?;
        let entity_ref = world.get_entity(entity).ok()?;
        let reflected = reflect_component.reflect(entity_ref)?;

        let field: &dyn bevy::reflect::PartialReflect = if sub.is_empty() {
            reflected.as_partial_reflect()
        } else {
            reflected.reflect_path(sub.as_str()).ok()?
        };
        project_reflected_script_read(world, b, path, field)
    })
    .flatten()
}

/// `param(gid, key)` — read a per-prim numeric script parameter from the
/// entity's [`lunco_core::ScriptParams`] (authored in USD as `lunco:param:<key>`). A
/// HashMap lookup — the typed, fast way for a reusable script to get per-instance
/// config, vs scanning `name(me)`. `None` if the entity/component/key is absent.
pub fn script_param(gid: u64, key: &str) -> Option<f64> {
    with_world(|world| {
        let e = resolve_entity(world, gid)?;
        let p = world.get::<lunco_core::ScriptParams>(e)?;
        p.0.get(key).copied()
    })
    .flatten()
}

/// `get_setting("Resource.field")` — generic reflection read of a global
/// `Resource` field (the resource twin of [`get_field`]). Settings/config live in
/// resources, not components, so this is how a script reaches them. `None` if the
/// type isn't a registered reflect `Resource`, isn't present, or the path misses.
pub fn get_resource_field<B: ValueBuilder>(b: &B, path: &str) -> Option<B::Value> {
    let (res, sub) = split_type_path(path);

    with_world(|world| {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let registration = reg.get_with_short_type_path(res)?;
        // bevy 0.19: resources live on dedicated entities and `ReflectResource`
        // is a functionless marker — its presence certifies "is a Resource",
        // the actual access goes through `ReflectComponent` on that entity.
        registration.data::<ReflectResource>()?;
        let reflect_component = registration.data::<ReflectComponent>()?;
        let component_id = world
            .components()
            .get_valid_id(registration.type_info().type_id())?;
        let entity = world.resource_entities().get(component_id)?;
        let reflected = reflect_component.reflect(world.get_entity(entity).ok()?)?;

        let field: &dyn bevy::reflect::PartialReflect = if sub.is_empty() {
            reflected.as_partial_reflect()
        } else {
            reflected.reflect_path(sub.as_str()).ok()?
        };
        project_reflected_script_read(world, b, path, field)
    })
    .flatten()
}

/// `set(id, "Component.field", value)` — generic reflection WRITE, the mirror of
/// [`get_field`]. Navigates to the live reflected field and hands a `&mut` to
/// `apply`, which writes the backend-native value straight in (`native → reflect`,
/// no JSON). Mutable components use change detection. Immutable components that
/// opt into field replacement publish the edited clone through ECS insertion.
/// Host-side scripts may write when authorized. Client-targeted scripts have no
/// prediction or forwarding contract for this operation.
pub fn set_component_field(
    gid: u64,
    path: &str,
    apply: impl FnOnce(&mut dyn bevy::reflect::PartialReflect) -> Result<(), String>,
) -> Result<(), String> {
    let (comp, sub) = split_type_path(path);

    with_world(|world| -> Result<(), String> {
        let entity = resolve_entity(world, gid).ok_or_else(|| format!("unknown entity {gid}"))?;
        enforce_script_mutation(world, capability::FIELD_MUTATE, Some(gid))?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let registration = reg
            .get_with_short_type_path(comp)
            .ok_or_else(|| format!("unknown type '{comp}'"))?;
        lunco_core::ReflectReadOnly::check_write(registration, &sub)?;
        let reflect_component = registration
            .data::<ReflectComponent>()
            .ok_or_else(|| format!("'{comp}' is not a Component"))?;
        let update = |reflected: &mut dyn bevy::reflect::Reflect| {
            let field = if sub.is_empty() {
                reflected.as_partial_reflect_mut()
            } else {
                reflected
                    .reflect_path_mut(sub.as_str())
                    .map_err(|e| format!("no field '{comp}{sub}': {e}"))?
            };
            apply(field)
        };
        let mutable = world
            .components()
            .get_valid_id(registration.type_info().type_id())
            .and_then(|id| world.components().get_info(id))
            .ok_or_else(|| format!("entity {gid} has no {comp}"))?
            .mutable();
        let mut entity_mut = world
            .get_entity_mut(entity)
            .map_err(|_| format!("entity {gid} despawned"))?;
        if mutable {
            let mut reflected = reflect_component
                .reflect_mut(entity_mut)
                .ok_or_else(|| format!("entity {gid} has no {comp}"))?;
            return update(&mut *reflected);
        }
        if registration
            .data::<lunco_core::ReflectReplaceOnWrite>()
            .is_none()
        {
            return Err(format!("component '{comp}' is immutable"));
        }
        // An immutable component's insert observers consume its complete identity.
        // Apply the field edit to an owned value before publishing the replacement.
        let mut replacement = reflect_component
            .reflect(entity_mut.as_readonly())
            .ok_or_else(|| format!("entity {gid} has no {comp}"))?
            .reflect_clone()
            .map_err(|error| format!("cannot clone {comp} for field edit: {error}"))?;
        update(&mut *replacement)?;
        reflect_component.insert(&mut entity_mut, replacement.as_partial_reflect(), &reg);
        Ok(())
    })
    .unwrap_or_else(|| Err("no world in scope".into()))
}

/// `set_setting("Resource.field", value)` — generic reflection WRITE to a global
/// `Resource` field (the resource twin of [`set_component_field`]). Same native →
/// reflect application; makes every reflect-registered setting tunable from a
/// script with no per-setting command.
pub fn set_resource_field(
    path: &str,
    apply: impl FnOnce(&mut dyn bevy::reflect::PartialReflect) -> Result<(), String>,
) -> Result<(), String> {
    let (res, sub) = split_type_path(path);

    with_world(|world| -> Result<(), String> {
        enforce_script_mutation(world, capability::SETTING_MUTATE, None)?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let registration = reg
            .get_with_short_type_path(res)
            .ok_or_else(|| format!("unknown type '{res}'"))?;
        lunco_core::ReflectReadOnly::check_write(registration, &sub)?;
        // `ReflectResource` is a marker; mutate via the resource's dedicated
        // entity and `ReflectComponent` (see `get_resource_field`).
        registration
            .data::<ReflectResource>()
            .ok_or_else(|| format!("'{res}' is not a Resource"))?;
        let reflect_component = registration
            .data::<ReflectComponent>()
            .ok_or_else(|| format!("'{res}' has no reflected Component data"))?;
        let component_id = world
            .components()
            .get_valid_id(registration.type_info().type_id())
            .ok_or_else(|| format!("resource '{res}' not present"))?;
        let entity = world
            .resource_entities()
            .get(component_id)
            .ok_or_else(|| format!("resource '{res}' not present"))?;
        let entity_mut = world
            .get_entity_mut(entity)
            .map_err(|_| format!("resource '{res}' not present"))?;
        let mut reflected = reflect_component
            .reflect_mut(entity_mut)
            .ok_or_else(|| format!("resource '{res}' not present"))?;
        let field: &mut dyn bevy::reflect::PartialReflect = if sub.is_empty() {
            reflected.as_partial_reflect_mut()
        } else {
            reflected
                .reflect_path_mut(sub.as_str())
                .map_err(|e| format!("no field '{res}{sub}': {e}"))?
        };
        apply(field)
    })
    .unwrap_or_else(|| Err("no world in scope".into()))
}

// ── Verbs: structural mutation ──────────────────────────────────────────────
//
// The C/D of CRUD: `set`/`get` are the R/U of *fields*; these change an entity's
// *structure* — add/remove a component, despawn an entity. Host-side scripts may
// use it when authorized. Replication follows the same rule as `set`: a change
// reaches clients only if the affected component is in the replicated set, so
// `ApiVisibility` curates what is safe to expose. NOTE: there is deliberately no
// generic `spawn(components)` — runtime spawns replicate by catalog `entry_id`
// (`NetSpawn`), so clients reconstruct from the catalog, not an arbitrary
// component bag; use `cmd("SpawnEntity", …)` for a replicable spawn.

/// `add(id, "Comp", #{fields})` — insert (or replace) a reflected component,
/// constructed from its `ReflectDefault` then patched field-by-field by `build`
/// (`native → reflect`, no JSON), the structural twin of [`set_component_field`].
/// Requires the type to register `ReflectDefault` (`#[reflect(Component, Default)]`).
pub fn add_component(
    gid: u64,
    comp: &str,
    build: impl FnOnce(&mut dyn bevy::reflect::Reflect) -> Result<(), String>,
) -> Result<(), String> {
    use bevy::reflect::std_traits::ReflectDefault;

    with_world(|world| -> Result<(), String> {
        let entity = resolve_entity(world, gid).ok_or_else(|| format!("unknown entity {gid}"))?;
        // §3.4: same authority gate as `cmd()` — a remote script may restructure
        // only entities its launching session owns (ungated for local launches).
        enforce_script_mutation(world, capability::STRUCTURAL_MUTATE, Some(gid))?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let registration = reg
            .get_with_short_type_path(comp)
            .ok_or_else(|| format!("unknown type '{comp}'"))?;
        let reflect_component = registration
            .data::<ReflectComponent>()
            .ok_or_else(|| format!("'{comp}' is not a Component"))?;
        let reflect_default = registration
            .data::<ReflectDefault>()
            .ok_or_else(|| format!("'{comp}' has no ReflectDefault (add #[reflect(Default)])"))?;
        lunco_core::ReflectReadOnly::check_write(registration, "")?;
        let mut value = reflect_default.default();
        build(&mut *value)?;
        let mut entity_mut = world
            .get_entity_mut(entity)
            .map_err(|_| format!("entity {gid} despawned"))?;
        reflect_component.insert(&mut entity_mut, value.as_partial_reflect(), &reg);
        Ok(())
    })
    .unwrap_or_else(|| Err("no world in scope".into()))
}

/// `remove(id, "Comp")` — strip a reflected component from an entity.
pub fn remove_component(gid: u64, comp: &str) -> Result<(), String> {
    with_world(|world| -> Result<(), String> {
        let entity = resolve_entity(world, gid).ok_or_else(|| format!("unknown entity {gid}"))?;
        enforce_script_mutation(world, capability::STRUCTURAL_MUTATE, Some(gid))?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let registration = reg
            .get_with_short_type_path(comp)
            .ok_or_else(|| format!("unknown type '{comp}'"))?;
        let reflect_component = registration
            .data::<ReflectComponent>()
            .ok_or_else(|| format!("'{comp}' is not a Component"))?;
        let mut entity_mut = world
            .get_entity_mut(entity)
            .map_err(|_| format!("entity {gid} despawned"))?;
        reflect_component.remove(&mut entity_mut);
        Ok(())
    })
    .unwrap_or_else(|| Err("no world in scope".into()))
}

/// `despawn(id)` — despawn an entity (and its children). On a networked host the
/// removal replicates via `broadcast_despawns` (off `RemovedComponents<
/// GlobalEntityId>`), so clients drop their proxy instead of leaving a ghost.
pub fn despawn_entity(gid: u64) -> Result<(), String> {
    with_world(|world| -> Result<(), String> {
        let entity = resolve_entity(world, gid).ok_or_else(|| format!("unknown entity {gid}"))?;
        enforce_script_mutation(world, capability::STRUCTURAL_MUTATE, Some(gid))?;
        world.despawn(entity);
        Ok(())
    })
    .unwrap_or_else(|| Err("no world in scope".into()))
}

/// `find(name)` — first entity gid with that canonical `Name`, or `-1`.
pub fn find(name: &str) -> i64 {
    with_world(|world| {
        let Some(registry) = world.get_resource::<GlobalEntityIndex>() else {
            return -1;
        };
        registry
            .entities_unordered()
            .filter(|(_, entity)| world.get::<Name>(*entity).map(|n| n.as_str()) == Some(name))
            .map(|(gid, _)| gid.get())
            .min()
            .map(|id| id as i64)
            .unwrap_or(-1)
    })
    .unwrap_or(-1)
}

/// `name(id)` — the entity's shared human-readable label, or `None`.
pub fn name_of(gid: u64) -> Option<String> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        Some(lunco_core::entity_display_name(
            world.get::<Name>(entity),
            world.get::<lunco_core::markers::Callsign>(entity),
            world.get::<lunco_core::CatalogEntryId>(entity),
        ))
    })
    .flatten()
}

/// `parent(id)` — the parent's gid, or `None` if no parent / parent unregistered.
pub fn parent_of(gid: u64) -> Option<i64> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        let parent = world.get::<ChildOf>(entity)?.parent();
        world
            .get_resource::<GlobalEntityIndex>()?
            .id_of(parent)
            .map(|g| g.get() as i64)
    })
    .flatten()
}

/// `children(id)` — gids of the entity's direct, registered children.
pub fn children_of(gid: u64) -> Vec<i64> {
    with_world(|world| {
        let Some(entity) = resolve_entity(world, gid) else {
            return Vec::new();
        };
        let Some(children) = world.get::<Children>(entity) else {
            return Vec::new();
        };
        let reg = world.resource::<GlobalEntityIndex>();
        children
            .iter()
            .filter_map(|child| reg.id_of(child))
            .map(|g| g.get() as i64)
            .collect()
    })
    .unwrap_or_default()
}

/// `twin_root()` — absolute path of the ACTIVE twin's folder, or `""` if none.
///
/// The twin is how a scene reaches files that ship beside it rather than inside the
/// engine: `load_startup_scene` resolves the scene's root with `lunco_twin::root_for_file`
/// and registers it via `Workspace::add_twin`, which sets `active_twin` when nothing else
/// has claimed it. So for a scene loaded by path, this is the directory containing that
/// scene.
///
/// It exists so a scenario can name a sibling file WITHOUT hardcoding an absolute path.
/// The campaign recording scripts previously spelled their output directory in full,
/// which meant a checkout on any other machine silently wrote to a path that did not
/// exist. `twin_root() + "/shots"` is the same string, derived.
///
/// Returns `""` rather than an error when no twin is active (a bare test world, or a
/// scene loaded from the engine's own `assets/`): a script concatenating onto it then
/// produces a relative path, which fails visibly at the write rather than silently
/// targeting `/`.
#[cfg(feature = "workspace")]
pub fn twin_root() -> String {
    with_world(|w| {
        let ws = w.get_resource::<lunco_workspace::WorkspaceResource>()?;
        let id = ws.0.active_twin?;
        Some(ws.0.twin(id)?.root.to_string_lossy().into_owned())
    })
    .flatten()
    .unwrap_or_default()
}

/// Stable logical source identity of the active Twin, or `""`.
///
/// Mount authorities are retained by the asset owner and never cross into
/// scripting. Rhai source queries use this stable identity; Rust resolves it
/// to the current mount at the owning operation boundary.
#[cfg(feature = "workspace")]
pub fn twin_source_identity() -> String {
    with_world(|world| {
        let Some(workspace) = world.get_resource::<lunco_workspace::WorkspaceResource>() else {
            return String::new();
        };
        let Some(id) = workspace.active_twin else {
            return String::new();
        };
        workspace
            .twin(id)
            .map(lunco_assets_core::logical_twin_source_identity)
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

/// `twin_display_name()` — human-readable name of the active Twin, or `""`.
#[cfg(feature = "workspace")]
pub fn twin_display_name() -> String {
    with_world(|world| {
        let workspace = world.get_resource::<lunco_workspace::WorkspaceResource>()?;
        let id = workspace.active_twin?;
        Some(workspace.twin(id)?.display_name())
    })
    .flatten()
    .unwrap_or_default()
}

/// `get_twin_setting("ui.camera_status")` — read a scalar setting from the
/// active Twin manifest. Missing keys, plain folders, and no active Twin are
/// represented as the backend's unit value by the caller.
#[cfg(feature = "workspace")]
pub fn get_twin_setting<B: ValueBuilder>(b: &B, key: &str) -> Option<B::Value> {
    if execution_context()
        .route
        .is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin)
        && twin_scope_identity_path(key)
    {
        return None;
    }
    let value = with_world(|world| {
        let workspace = world.get_resource::<lunco_workspace::WorkspaceResource>()?;
        let twin_id = workspace.active_twin?;
        let value = workspace.twin(twin_id)?.manifest.as_ref()?.setting(key)?;
        Some(match value {
            lunco_workspace::TwinSettingValue::Bool(value) => HookValue::Bool(*value),
            lunco_workspace::TwinSettingValue::Integer(value) => HookValue::Int(*value),
            lunco_workspace::TwinSettingValue::Number(value) => HookValue::Float(*value),
            lunco_workspace::TwinSettingValue::Text(value) => HookValue::Str(value.clone()),
        })
    })
    .flatten()?;
    Some(build_from_value(b, project_script_value(value)))
}

/// Read one scalar from the generic engine exposure registry. This is the
/// language-neutral bridge for authored presentation policy: an engine
/// producer publishes facts, and a script can consume them without importing
/// the producer's domain crate.
pub fn get_exposure<B: ValueBuilder>(b: &B, namespace: &str, property: &str) -> Option<B::Value> {
    let value = with_world(|world| {
        let exposures = world.get_resource::<lunco_exposure_core::EngineExposures>()?;
        let value = exposures
            .surfaces
            .get(namespace)?
            .properties
            .get(property)?;
        Some(exposure_value_to_native(&ApiValueBuilder, value))
    })
    .flatten()?;
    Some(build_from_value(b, project_script_value(value)))
}

fn exposure_value_to_native<B: ValueBuilder>(
    b: &B,
    value: &lunco_exposure_core::ExposureValue,
) -> B::Value {
    match value {
        lunco_exposure_core::ExposureValue::Text(value) => b.string(value),
        lunco_exposure_core::ExposureValue::Bool(value) => b.bool(*value),
        lunco_exposure_core::ExposureValue::Number(value) => b.float(*value),
        lunco_exposure_core::ExposureValue::Array(values) => b.array(
            values
                .iter()
                .map(|value| exposure_value_to_native(b, value))
                .collect(),
        ),
        lunco_exposure_core::ExposureValue::Map(values) => b.map(
            values
                .iter()
                .map(|(key, value)| (key.clone(), exposure_value_to_native(b, value)))
                .collect(),
        ),
    }
}

/// `is_unattended()` — whether NOTHING can take user input this run, so an
/// authored task program may drive itself. See
/// [`ScenarioAudience`] for how it's resolved
/// and why it is not the build profile.
///
/// Unresolvable (no such resource — a bare `World`) ⇒ `true`: a world with no
/// scripting plugin has no window either, and an authored program that runs when it
/// should not is visible, whereas a scenario that silently refuses to run in CI is
/// a green test that tested nothing.
pub fn is_unattended() -> bool {
    with_world(|w| w.get_resource::<ScenarioAudience>().copied())
        .flatten()
        .unwrap_or_default()
        .is_unattended()
}

// ── Deterministic RNG ───────────────────────────────────────────────────────
//
// Scripts WILL want randomness (scatter, jitter, exploration, retry backoff). A
// wall-clock / OS source would diverge across host and clients and break replay,
// so the bridge gives them a stream that is a pure function of stable inputs:
// the entity's networked `GlobalEntityId`, the producer/owner sequence (or a
// discrete lifecycle seed), and the call order within the evaluation. Same
// inputs produce the same number on every peer and every re-run. The runtime
// calls `rng_begin` before each scenario evaluation. Script identity is scoped
// separately from the random stream. Each `rng_next_*` advances the per-thread
// stream. Execution is single-threaded (FixedUpdate / wasm), so the thread-local
// is sound and order is deterministic.

thread_local! {
    static RNG_STATE: Cell<u64> = const { Cell::new(0) };
    /// The gid of the entity whose script evaluation is currently running.
    /// ScriptEntityScope binds it so access checks and `emit` use that actor.
    static CURRENT_SELF: Cell<ScriptActor> = const { Cell::new(ScriptActor::Caller(0)) };
}

/// The gid of the script entity whose evaluation is currently executing (`0`
/// if none).
pub fn current_self() -> u64 {
    CURRENT_SELF.with(|current| match current.get() {
        ScriptActor::Instance(gid) | ScriptActor::Caller(gid) => gid,
    })
}

/// Host of the scenario instance currently on the evaluator stack. A queued
/// command retains its caller's authority but cannot publish for that instance.
pub fn executing_scenario() -> Option<u64> {
    CURRENT_SELF.with(|current| match current.get() {
        ScriptActor::Instance(gid) if gid != 0 => Some(gid),
        _ => None,
    })
}

#[derive(Clone, Copy)]
enum ScriptActor {
    Instance(u64),
    Caller(u64),
}

/// Published by the script lifecycle owner after an instance is stopped or
/// invalidated for recompilation. Presentation consumers retire instance leases.
#[derive(bevy::prelude::Event, Clone, Copy, Debug)]
pub struct ScriptInstanceRetired {
    /// Stable identity of the outgoing script instance's host.
    pub script: lunco_core::GlobalEntityId,
}

/// Temporarily bind bridge operations to one executing script entity.
///
/// The scenario owner enters this around each backend evaluation so access
/// checks can resolve the actor during initialization and lifecycle hooks. A
/// nested evaluation restores its caller's identity on every exit path.
pub struct ScriptEntityScope {
    previous: ScriptActor,
}

impl ScriptEntityScope {
    /// Bind a directly executing scenario instance.
    pub fn enter(gid: u64) -> Self {
        Self {
            previous: CURRENT_SELF.with(|current| current.replace(ScriptActor::Instance(gid))),
        }
    }

    /// Restore a queued caller's logical identity without re-entering its instance.
    pub fn enter_caller(gid: u64) -> Self {
        Self {
            previous: CURRENT_SELF.with(|current| current.replace(ScriptActor::Caller(gid))),
        }
    }
}

impl Drop for ScriptEntityScope {
    fn drop(&mut self) {
        CURRENT_SELF.with(|current| current.set(self.previous));
    }
}

/// SplitMix64 — advance `state`, return a well-diffused 64-bit value. Tiny,
/// stateless-modulo-`state`, and identical on every platform.
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Seed the per-evaluation RNG stream from `(gid, optional sequence, salt)`.
/// Event evaluations use their producer sequence; initialization and other
/// discrete lifecycle evaluations use a separately tagged deterministic
/// stream. `salt` decorrelates phases and events on the same entity.
pub fn rng_begin(gid: u64, sequence: Option<u64>, salt: u64) {
    let sequence_seed = sequence
        .map(|sequence| sequence.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ 1)
        .unwrap_or(0xE703_7ED1_A0B4_28DB);
    let seed = gid.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ sequence_seed
        ^ salt.wrapping_mul(0xA076_1D64_78BD_642F);
    RNG_STATE.with(|c| c.set(seed));
}

/// Next uniform `f64` in `[0, 1)` from the seeded stream (53-bit mantissa).
pub fn rng_next_f64() -> f64 {
    RNG_STATE.with(|c| {
        let mut s = c.get();
        let r = splitmix64(&mut s);
        c.set(s);
        (r >> 11) as f64 / (1u64 << 53) as f64
    })
}

/// A stable 64-bit hash of a string, for salting the RNG by event name. FNV-1a.
pub fn hash_str(s: &str) -> u64 {
    lunco_hash::fnv1a64(s.as_bytes())
}

// ── Verbs: events ───────────────────────────────────────────────────────────

/// `emit(name, value)` — fire a `TelemetryEvent` on the shared bus. The
/// payload preserves scalar, array, and map structure. Returns whether a World
/// was in scope.
pub fn emit(name: &str, value: TelemetryValue) -> bool {
    with_world(|world| {
        if ensure_script_effect_allowed().is_err() {
            return false;
        }
        world.trigger(lunco_telemetry_core::OrderedTelemetryEvent(
            TelemetryEvent {
                name: name.to_string(),
                // The emitter is the script bound by `ScriptEntityScope`.
                source: current_self(),
                severity: Severity::Info,
                data: value,
                // The telemetry core stamps this event from MissionClock at the
                // current SimTick before any subscriber observes it.
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            },
        ));
        true
    })
    .unwrap_or(false)
}

/// Build the `{ name, value, severity, timestamp, sim_secs, sim_tick }` event
/// value passed to an `on_event` hook, native to the backend.
pub fn build_event<B: ValueBuilder>(b: &B, ev: &TelemetryEvent) -> B::Value {
    b.map(vec![
        ("name".to_string(), b.string(&ev.name)),
        // The emitter's gid — branch on `evt.source` to tell WHICH sensor/script
        // fired (independent of the name). `0` = global/no entity.
        ("source".to_string(), b.int(ev.source as i64)),
        ("value".to_string(), telemetry_value(b, &ev.data)),
        (
            "severity".to_string(),
            b.string(&format!("{:?}", ev.severity)),
        ),
        ("timestamp".to_string(), b.float(ev.timestamp)),
        ("sim_secs".to_string(), b.float(ev.sim_secs)),
        ("sim_tick".to_string(), b.int(ev.sim_tick as i64)),
    ])
}

/// A `TelemetryValue` as a backend-native scalar value.
pub fn telemetry_value<B: ValueBuilder>(b: &B, v: &TelemetryValue) -> B::Value {
    match v {
        TelemetryValue::F64(x) => b.float(*x),
        TelemetryValue::I64(x) => b.int(*x),
        TelemetryValue::U64(x) => b.uint(*x),
        TelemetryValue::Bool(x) => b.bool(*x),
        TelemetryValue::String(x) => b.string(x),
        TelemetryValue::Array(items) => {
            b.array(items.iter().map(|item| telemetry_value(b, item)).collect())
        }
        TelemetryValue::Map(entries) => b.map(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), telemetry_value(b, value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_entity_scope_restores_nested_identity_independently_of_rng() {
        assert_eq!(current_self(), 0);
        rng_begin(99, None, 0);
        assert_eq!(current_self(), 0);
        let outer = ScriptEntityScope::enter(41);
        assert_eq!(executing_scenario(), Some(41));
        {
            let _caller = ScriptEntityScope::enter_caller(41);
            assert_eq!(current_self(), 41);
            assert_eq!(executing_scenario(), None);
        }
        assert_eq!(executing_scenario(), Some(41));
        rng_begin(99, None, 0);
        assert_eq!(current_self(), 41);
        {
            let inner = ScriptEntityScope::enter(73);
            rng_begin(99, None, 0);
            assert_eq!(current_self(), 73);
            drop(inner);
        }
        assert_eq!(current_self(), 41);
        drop(outer);
        assert_eq!(current_self(), 0);
    }

    #[test]
    fn query_errors_have_machine_readable_status_and_api_code() {
        let value = script_query_error_value(&ScriptQueryError {
            code: ApiErrorCode::Unauthorized,
            message: "query target is outside the simulation access plan".to_owned(),
        });
        assert_eq!(value.get("ok"), Some(&ApiValue::Bool(false)));
        assert_eq!(value.get("status"), Some(&ApiValue::str("unauthorized")));
        assert_eq!(value.get("code"), Some(&ApiValue::Int(403)));
        assert_eq!(
            value.get("error"),
            Some(&ApiValue::str(
                "query target is outside the simulation access plan"
            ))
        );
    }

    #[derive(Reflect)]
    struct WorkspaceTwinProbe {
        id: u64,
    }

    #[derive(Reflect)]
    struct TwinIdentityProbe {
        twin_id: u64,
        workspace_twin: WorkspaceTwinProbe,
        twin: WorkspaceTwinProbe,
        label: String,
    }

    #[test]
    fn twin_scoped_reflection_hides_identity_fields_and_keeps_app_scope_access() {
        let mut world = World::new();
        let context = lunco_core::RuntimeExecutionContext {
            route: Some(lunco_core::RuntimeRoute::twin(
                lunco_core::RuntimeCycle::Simulation,
                7,
            )),
            ..lunco_core::RuntimeExecutionContext::unclassified()
        };
        let _world = WorldScope::enter(&mut world, context);
        let probe = TwinIdentityProbe {
            twin_id: 17,
            workspace_twin: WorkspaceTwinProbe { id: 18 },
            twin: WorkspaceTwinProbe { id: 19 },
            label: "visible".into(),
        };

        let whole =
            project_reflected_script_read(&world, &ApiValueBuilder, "TwinIdentityProbe", &probe)
                .expect("compound reflected value");
        assert_eq!(whole.get("twin_id"), None);
        assert_eq!(
            whole
                .get("workspace_twin")
                .and_then(|value| value.get("id")),
            None
        );
        assert_eq!(whole.get("twin").and_then(|value| value.get("id")), None);
        assert_eq!(whole.get("label"), Some(&HookValue::Str("visible".into())));
        assert!(
            project_reflected_script_read(
                &world,
                &ApiValueBuilder,
                "TwinIdentityProbe.twin_id",
                &probe.twin_id,
            )
            .is_none()
        );
        assert!(
            project_reflected_script_read(
                &world,
                &ApiValueBuilder,
                "TwinIdentityProbe.workspace_twin.id",
                &probe.workspace_twin.id,
            )
            .is_none()
        );
        assert!(
            project_reflected_script_read(
                &world,
                &ApiValueBuilder,
                "TwinIdentityProbe.twin.id",
                &probe.twin.id,
            )
            .is_none()
        );

        let _app =
            ExecutionContextScope::enter(lunco_core::RuntimeExecutionContext::unclassified());
        let whole =
            project_reflected_script_read(&world, &ApiValueBuilder, "TwinIdentityProbe", &probe)
                .expect("application-scoped reflected value");
        assert_eq!(whole.get("twin_id"), Some(&HookValue::UInt(17)));
        assert_eq!(
            whole
                .get("workspace_twin")
                .and_then(|value| value.get("id")),
            Some(&HookValue::UInt(18))
        );
    }

    #[test]
    fn twin_scoped_engine_exposure_cannot_reintroduce_workspace_identity() {
        let mut surface = lunco_exposure_core::ExposureSurface::default();
        surface.set_property(
            "identity",
            lunco_exposure_core::ExposureValue::Map(vec![
                (
                    "twin_id".into(),
                    lunco_exposure_core::ExposureValue::Number(17.0),
                ),
                (
                    "workspace_twin".into(),
                    lunco_exposure_core::ExposureValue::Map(vec![(
                        "id".into(),
                        lunco_exposure_core::ExposureValue::Number(18.0),
                    )]),
                ),
                (
                    "label".into(),
                    lunco_exposure_core::ExposureValue::Text("visible".into()),
                ),
            ]),
        );
        let mut exposures = lunco_exposure_core::EngineExposures::default();
        exposures.replace_surface("test", surface);
        let mut world = World::new();
        world.insert_resource(exposures);
        let context = lunco_core::RuntimeExecutionContext {
            route: Some(lunco_core::RuntimeRoute::twin(
                lunco_core::RuntimeCycle::Simulation,
                7,
            )),
            ..lunco_core::RuntimeExecutionContext::unclassified()
        };
        let _world = WorldScope::enter(&mut world, context);

        let value = get_exposure(&ApiValueBuilder, "test", "identity").unwrap();
        assert_eq!(value.get("twin_id"), None);
        assert_eq!(
            value.get("workspace_twin").and_then(|twin| twin.get("id")),
            None
        );
        assert_eq!(value.get("label"), Some(&HookValue::Str("visible".into())));
        #[cfg(feature = "workspace")]
        assert!(get_twin_setting(&ApiValueBuilder, "workspace_twin.id").is_none());

        let _app =
            ExecutionContextScope::enter(lunco_core::RuntimeExecutionContext::unclassified());
        let value = get_exposure(&ApiValueBuilder, "test", "identity").unwrap();
        assert_eq!(value.get("twin_id"), Some(&HookValue::Float(17.0)));
        assert_eq!(
            value.get("workspace_twin").and_then(|twin| twin.get("id")),
            Some(&HookValue::Float(18.0))
        );
    }

    #[cfg(feature = "workspace")]
    #[test]
    fn script_values_translate_mount_authorities_to_stable_source_identity() {
        let roots = lunco_assets_core::TwinRoots::default();
        let authority = roots
            .register_authority("mission", std::env::current_dir().expect("current dir"))
            .expect("mount source");
        let retired_authority = roots
            .register_authority(
                "retired-mission",
                std::env::current_dir().expect("current dir"),
            )
            .expect("mount retired source");
        roots
            .unregister_authority(&retired_authority)
            .expect("retire source");
        let mut world = World::new();
        world.insert_resource(roots);
        let context = lunco_core::RuntimeExecutionContext {
            route: Some(lunco_core::RuntimeRoute::twin(
                lunco_core::RuntimeCycle::Simulation,
                7,
            )),
            ..lunco_core::RuntimeExecutionContext::unclassified()
        };
        let _world = WorldScope::enter(&mut world, context);
        let value = project_script_value(HookValue::map([
            (
                "source",
                HookValue::Str(format!("twin://{authority}/scenes/main.usda")),
            ),
            (
                "late_error",
                HookValue::Str(format!(
                    "failed twin://{retired_authority}/scenes/main.usda"
                )),
            ),
            ("twin_id", HookValue::UInt(7)),
            (
                "detail",
                HookValue::Str(format!("source {authority} failed")),
            ),
            (
                "workspace_twin",
                HookValue::map([
                    ("id", HookValue::UInt(7)),
                    ("name", HookValue::Str("Mission".into())),
                ]),
            ),
        ]));

        assert_eq!(
            value.get("source"),
            Some(&HookValue::Str("twin://mission/scenes/main.usda".into()))
        );
        assert_eq!(
            value.get("detail"),
            Some(&HookValue::Str("source mission failed".into()))
        );
        assert_eq!(
            value.get("late_error"),
            Some(&HookValue::Str(
                "failed twin://retired-mission/scenes/main.usda".into()
            ))
        );
        assert_eq!(
            value.get("workspace_twin").and_then(|twin| twin.get("id")),
            None
        );
        assert_eq!(value.get("twin_id"), None);
        assert_eq!(
            project_script_text(format!(
                "failed twin://{retired_authority}/scenes/main.usda"
            )),
            "failed twin://retired-mission/scenes/main.usda"
        );
        assert_eq!(
            project_script_text(format!("failed twin://{authority}/scenes/main.usda")),
            "failed twin://mission/scenes/main.usda"
        );
        assert_eq!(
            project_script_text(format!("failed twin://{}/scenes/main.usda", "c".repeat(32))),
            "failed twin://[Twin source]/scenes/main.usda"
        );
    }

    use lunco_core_session::{AuthorityRole, CommandPolicy, UserSession};

    #[test]
    fn visualization_commands_are_limited_to_disposable_presentation_updates() {
        let mut world = World::new();
        let mut context = lunco_core::RuntimeExecutionContext::unclassified();
        context.phase = lunco_core::RuntimePhase::Visualization;
        let _scope = WorldScope::enter(&mut world, context);

        assert!(ensure_script_mutation_allowed().is_err());
        assert!(ensure_script_command_allowed("SetPorts").is_err());
        assert!(ensure_script_command_allowed("ApplyUsdOp").is_err());
        assert!(ensure_script_command_allowed("SpawnEntity").is_err());
        assert!(ensure_script_command_allowed("ApplyUsdTransientOps").is_err());
        assert!(ensure_script_command_allowed("ReplaceRuntimeObjects").is_err());
        assert!(ensure_script_command_allowed("SetSceneViewObject").is_ok());
        assert!(ensure_script_command_allowed("SetSceneViewObjectPosition").is_ok());
        assert!(ensure_script_command_allowed("UpdateUsdCurveView").is_ok());
        assert!(ensure_script_command_allowed("SetSceneView").is_ok());
    }

    #[test]
    fn telemetry_unsigned_values_keep_their_unsigned_type() {
        let value = telemetry_value(&ApiValueBuilder, &TelemetryValue::U64(u64::MAX));
        assert_eq!(value, HookValue::UInt(u64::MAX));
    }

    #[test]
    fn api_value_boundary_lowers_reflected_geometry_to_ordered_arrays() {
        use bevy::math::{Quat, Vec2, Vec3};

        let vector2 = build_from_reflect(&ApiValueBuilder, &Vec2::new(1.0, -2.0)).unwrap();
        assert_eq!(
            vector2,
            HookValue::Array(vec![HookValue::Float(1.0), HookValue::Float(-2.0)])
        );

        let vector3 = build_from_reflect(&ApiValueBuilder, &Vec3::new(1.0, -2.0, 3.5)).unwrap();
        assert_eq!(
            vector3,
            HookValue::Array(vec![
                HookValue::Float(1.0),
                HookValue::Float(-2.0),
                HookValue::Float(3.5),
            ])
        );

        let quaternion =
            build_from_reflect(&ApiValueBuilder, &Quat::from_xyzw(0.0, 0.0, 0.0, 1.0)).unwrap();
        assert_eq!(
            quaternion,
            HookValue::Array(vec![
                HookValue::Float(0.0),
                HookValue::Float(0.0),
                HookValue::Float(0.0),
                HookValue::Float(1.0),
            ])
        );

        assert_eq!(
            build_from_reflect(&ApiValueBuilder, &u64::MAX),
            Some(HookValue::UInt(u64::MAX))
        );
        assert_eq!(
            build_from_reflect(&ApiValueBuilder, &usize::MAX),
            Some(HookValue::UInt(usize::MAX as u64))
        );
    }

    fn map_value<'a>(value: &'a ApiValue, key: &str) -> Option<&'a HookValue> {
        match value {
            HookValue::Map(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// §3.4: a `cmd()` from a script launched by a remote session is
    /// re-authorized against that session (same gate as the networked path);
    /// a local/host launch (`None` authority) stays ungated.
    #[test]
    fn scripted_cmd_gated_by_authority() {
        use std::sync::{Arc, Mutex};

        #[lunco_core::Command(default, simulation)]
        struct ScriptOpenCommand {}

        #[lunco_core::Command(default, simulation)]
        struct ScriptOwnedCommand {
            #[authz_target]
            target: u64,
        }

        let mut world = World::new();
        let type_registry = AppTypeRegistry::default();
        type_registry.write().register::<ScriptOpenCommand>();
        type_registry.write().register::<ScriptOwnedCommand>();
        world.insert_resource(type_registry);
        world.init_resource::<GlobalEntityIndex>();
        world.init_resource::<lunco_hooks::HookRegistry>();
        world.init_resource::<SessionRegistry>();
        world.init_resource::<SessionRbac>();
        world.init_resource::<CommandPolicyRegistry>();
        world.init_resource::<CommandResults>();
        let observed_origins = Arc::new(Mutex::new(Vec::new()));
        let origin_sink = Arc::clone(&observed_origins);
        world.add_observer(move |trigger: On<ApiCommandEvent>| {
            origin_sink.lock().unwrap().push(trigger.event().origin);
        });

        // An authenticated Observer (server-issued token) that owns nothing.
        world.resource_mut::<SessionRbac>().sessions.insert(
            7,
            UserSession {
                session_id: SessionId(7),
                username: "tester".into(),
                role: AuthorityRole::Observer,
                authenticated: true,
                token: Some("server-token".into()),
            },
        );

        let _scope = WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        let _actor = ScriptEntityScope::enter(77);
        rng_begin(77, None, 0);

        // (1) Local/host launch → ungated. No observer is registered for the
        // valid command, so it dispatches as a fire-and-forget no-op and reports
        // ok; command resolution itself still succeeds.
        set_script_authority(None);
        let r = cmd_value(
            "ScriptOwnedCommand",
            HookValue::map([("target", HookValue::Int(1))]),
        );
        assert_eq!(map_value(&r, "ok"), Some(&HookValue::Bool(true)));

        // (2) Authenticated Observer + an OPEN command (not in the policy base)
        // → allowed.
        set_script_authority(Some(SessionId(7)));
        let r = cmd_value("ScriptOpenCommand", HookValue::Map(Vec::new()));
        assert_eq!(map_value(&r, "ok"), Some(&HookValue::Bool(true)));

        // (3) Same Observer + an OWNED_CONTROL command on a target it does NOT
        // own → demands Operator → rejected BEFORE dispatch.
        set_script_authority(Some(SessionId(7)));
        world
            .resource_mut::<CommandPolicyRegistry>()
            .register("ScriptOwnedCommand", CommandPolicy::OWNED_CONTROL);
        let r = cmd_value(
            "ScriptOwnedCommand",
            HookValue::map([("target", HookValue::Int(1))]),
        );
        assert_eq!(map_value(&r, "ok"), Some(&HookValue::Bool(false)));
        assert!(matches!(map_value(&r, "error"), Some(HookValue::Str(_))));

        // (4) Unknown / unauthenticated session → denied even for an OPEN command.
        set_script_authority(Some(SessionId(999)));
        let r = cmd_value("ScriptOpenCommand", HookValue::Map(Vec::new()));
        assert_eq!(map_value(&r, "ok"), Some(&HookValue::Bool(false)));

        assert!(observed_origins.lock().unwrap().contains(&Some(
            lunco_core::CommandOrigin::Rhai {
                context: lunco_core::RuntimeExecutionContext::unclassified(),
                actor: Some(lunco_core::GlobalEntityId::from_raw(77)),
                authority: None,
                client_local: false,
            }
        )));
    }

    #[test]
    fn scripted_cmd_rejects_unknown_internal_and_hidden_events() {
        #[lunco_core::Command(default, simulation)]
        struct HiddenCommand {}

        #[derive(Event, Reflect, Clone, Debug)]
        #[reflect(Event)]
        struct InternalEvent;

        let mut world = World::new();
        let type_registry = AppTypeRegistry::default();
        type_registry.write().register::<HiddenCommand>();
        type_registry.write().register::<InternalEvent>();
        world.insert_resource(type_registry);
        world.init_resource::<GlobalEntityIndex>();
        world.init_resource::<ApiVisibility>();
        world.init_resource::<CommandResults>();
        world.resource_mut::<ApiVisibility>().hide("HiddenCommand");

        let _scope = WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        set_script_authority(None);

        for name in ["MissingCommand", "InternalEvent", "HiddenCommand"] {
            let result = cmd_value(name, HookValue::Map(Vec::new()));
            assert_eq!(
                map_value(&result, "ok"),
                Some(&HookValue::Bool(false)),
                "{name}"
            );
            assert!(
                matches!(map_value(&result, "error"), Some(HookValue::Str(_))),
                "{name}"
            );
        }
    }

    /// The structural verbs (`add`/`remove`/`despawn`) route through the SAME
    /// gate via [`enforce_script_authority`] under the `STRUCTURAL_MUTATE`
    /// capability: ungated locally, ownership-gated for a remote session.
    #[test]
    fn structural_verbs_share_the_authority_gate() {
        let mut world = World::new();
        world.init_resource::<lunco_hooks::HookRegistry>();
        world.init_resource::<SessionRegistry>();
        world.init_resource::<SessionRbac>();
        // OWNED_CONTROL for the structural capability, as the plugin registers it.
        let mut policies = CommandPolicyRegistry::default();
        policies.register(capability::STRUCTURAL_MUTATE, CommandPolicy::OWNED_CONTROL);
        world.insert_resource(policies);

        // An authenticated Observer that owns entity gid 1 (but not gid 2).
        world.resource_mut::<SessionRbac>().sessions.insert(
            7,
            UserSession {
                session_id: SessionId(7),
                username: "tester".into(),
                role: AuthorityRole::Observer,
                authenticated: true,
                token: Some("server-token".into()),
            },
        );
        let _ = world
            .resource_mut::<SessionRegistry>()
            .claim(SessionId(7), 1);

        let _scope = WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );

        // Local launch → ungated for any target.
        set_script_authority(None);
        assert!(enforce_script_authority(&world, capability::STRUCTURAL_MUTATE, Some(2)).is_ok());

        // Remote owner may restructure the entity it owns (gid 1)…
        set_script_authority(Some(SessionId(7)));
        assert!(enforce_script_authority(&world, capability::STRUCTURAL_MUTATE, Some(1)).is_ok());
        // …but NOT an entity it does not own (gid 2).
        assert!(enforce_script_authority(&world, capability::STRUCTURAL_MUTATE, Some(2)).is_err());
    }

    /// A program on a client may change its user's window and ask for control;
    /// a command that changes shared state is the host's.
    #[test]
    fn a_client_program_commands_its_users_window_and_control_requests_only() {
        #[lunco_core::Command(default, window)]
        struct ViewCommand {}
        #[lunco_core::Command(default, simulation)]
        struct ClaimControl {}
        #[lunco_core::Command(default, simulation)]
        struct SharedStateCommand {}

        let mut world = World::new();
        let type_registry = AppTypeRegistry::default();
        {
            let mut types = type_registry.write();
            types.register::<ViewCommand>();
            types.register::<ClaimControl>();
            types.register::<SharedStateCommand>();
        }
        world.insert_resource(type_registry);
        world.init_resource::<GlobalEntityIndex>();
        world.init_resource::<CommandResults>();
        world.init_resource::<CommandPolicyRegistry>();
        let _scope = WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        let status = |name: &str| {
            let result = cmd_value(name, HookValue::Map(Vec::new()));
            map_value(&result, "status").cloned()
        };
        let rejected = Some(HookValue::Str("rejected".into()));

        assert_ne!(status("SharedStateCommand"), rejected);
        set_script_client_local(true);
        assert_ne!(status("ViewCommand"), rejected);
        assert_ne!(status("ClaimControl"), rejected);
        assert_eq!(status("SharedStateCommand"), rejected);
        assert_eq!(take_script_rejects(), ["SharedStateCommand"]);
    }

    #[test]
    fn any_script_on_a_network_client_cannot_change_the_world_directly() {
        let mut world = World::new();
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        let _scope = WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        assert!(!script_is_client_local());
        assert!(enforce_script_mutation(&world, capability::FIELD_MUTATE, Some(1)).is_err());
    }

    #[test]
    fn client_targeted_scripts_cannot_use_direct_mutation_paths() {
        let mut world = World::new();
        let _scope = WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        set_script_client_local(true);

        for capability in [
            capability::FIELD_MUTATE,
            capability::STRUCTURAL_MUTATE,
            capability::SETTING_MUTATE,
        ] {
            let error = enforce_script_mutation(&world, capability, Some(1))
                .expect_err("client-targeted direct mutation must be rejected");
            assert!(error.contains("network client"), "{error}");
        }

        assert!(script_is_client_local());
    }

    #[test]
    fn discrete_rng_seed_is_repeatable_and_distinct_from_sequence_zero() {
        rng_begin(42, None, 1);
        let first = rng_next_f64();
        rng_begin(42, None, 1);
        assert_eq!(rng_next_f64(), first);

        rng_begin(42, Some(0), 1);
        assert_ne!(rng_next_f64(), first);
    }

    #[test]
    fn nested_script_phase_restores_its_callers_context() {
        let simulation = lunco_core::RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(lunco_core::RuntimeRoute::twin(
                lunco_core::RuntimeCycle::Simulation,
                7,
            )),
            phase: lunco_core::RuntimePhase::Behavior,
            clock: lunco_core::RuntimeClock::Simulation,
            time_seconds: Some(1.5),
            delta_seconds: Some(1.0 / 60.0),
            sequence: Some(90),
            producer: None,
        };
        let event = simulation
            .with_phase(lunco_core::RuntimePhase::Event)
            .with_producer(lunco_core::RuntimeProducerStamp::simulation(7, 89));
        {
            let _scope = ExecutionContextScope::enter(simulation);
            assert_eq!(execution_context(), simulation);
            {
                let _nested = ExecutionContextScope::enter(event);
                assert_eq!(execution_context(), event);
            }
            assert_eq!(execution_context(), simulation);
        }
        assert_eq!(
            execution_context(),
            lunco_core::RuntimeExecutionContext::unclassified()
        );
    }
}
