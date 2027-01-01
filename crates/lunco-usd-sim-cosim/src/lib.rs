//! USD → cosim translator.
//!
//! Reads `LunCoProgramAPI` and native `connectionPaths` from the composed USD
//! stage and drives the participant lifecycle as structural projection admits
//! entities:
//!
//! - **Modelica**: resolves the loaded class interface asynchronously through
//!   the compiler's admitted source set before publishing causal ports. Initial
//!   inputs and authored bindings are admitted against that exact source lease
//!   before the worker constructs a participant (`SimStatus::Compiling` until
//!   `ModelicaVariables.values` populates).
//! - **Python**: opens the script, registers a `ScriptDocument`,
//!   attaches `ScriptedModel`, and creates the matching `SimComponent`.
//! - **Wiring**: [`rewire_usd_connections`] derives one `SimConnection`
//!   per authored `connectionPaths` source on a prim's `inputs:*`
//!   attributes — a consuming input `/B.inputs:force_y` connected to a
//!   producing output `/A.outputs:netForce` (self-loop when `A == B`).
//!   The derived set is a pure cache of USD, rebuilt on stage change.
//!
//! No domain-specific ECS marker is inserted here. The translator is the
//! authoritative path for USD-defined cosim entities.

use bevy::ecs::schedule::common_conditions::{any_with_component, not, resource_exists};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use lunco_core::{DiagnosticSeverity, RuntimeDiagnostic, RuntimeDiagnostics};
use lunco_cosim_core::{
    BindingEpochDirty, ConnectionBinding, DeclaredOutputPorts, SimComponent, SimConnection,
    SimStatus, UsdSourcedCosim,
};
#[cfg(feature = "python")]
use lunco_doc::{DocumentId, DocumentOrigin};
use lunco_modelica_runtime::source_asset::ModelicaSource;
use lunco_modelica_runtime::{
    ModelicaChannels, ModelicaCommand, ModelicaModel, ModelicaSignalLayout, ModelicaVariables,
};
#[cfg(feature = "python")]
use lunco_scripting::doc::{ScriptDocument, ScriptLanguage};
#[cfg(feature = "python")]
use lunco_scripting::source_asset::PythonSource;
#[cfg(feature = "python")]
use lunco_scripting::{SceneOwnedScript, ScriptRegistry, doc::ScriptedModel};
use lunco_telemetry_core::{ChannelSource, Parameter};
use lunco_usd_bevy_runtime_core::scene::SceneLoadInFlight;
use lunco_usd_bevy_scene::{UsdPreviewOnly, UsdPrimPath, UsdSceneProjectionReset};
use lunco_usd_bevy_stage::read::UsdReadObject;
use lunco_usd_bevy_stage::read::read_authored_bool_strict;
use lunco_usd_bevy_stage::{UsdInstanceRoot, UsdStageAsset, canonical::CanonicalStages};
use openusd::sdf::{Path as SdfPath, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

use lunco_usd_sim_core::{PendingDifferential, PendingEntityWork, UsdSimSet, UsdWiredConnection};
use lunco_usd_sim_domain::{GeneratedModelicaSource, UsdModelicaPortContract, UsdModelicaSchedule};

/// Installs USD-authored co-simulation participant and connection projection.
pub struct UsdSimCosimPlugin;

mod datasets;
mod initialization;
mod interfaces;
mod preparations;
pub mod program_models;
mod raster_asset;
pub use initialization::{
    CoupledInitialization, CoupledInitializationPhase, CoupledInitializationReceipt,
    last_coupled_initialization,
};
use interfaces::ResolvedUsdModelicaInterface;
pub mod readiness;
pub mod sync;
mod wiring;

/// Co-simulation wiring must reconcile admitted endpoints on the next update.
#[derive(Resource, Default)]
pub struct UsdWiringDirty(pub bool);

pub use wiring::{BindingEpochWait, install_wiring_system, modelica_models_terminal};
use wiring::{
    BindingModelStatuses, WiringFactsCache, causal_participants_changed,
    derive_causal_barrier_participants, forget_binding_model_status,
    install_wiring_invalidation_observers, request_binding_epoch,
    request_binding_epoch_on_model_change, request_binding_epoch_on_remove,
    reset_wiring_facts_cache, rewire_usd_connections, settle_binding_epoch, wiring_due,
};

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CosimUpdateSet {
    Scene,
    Projection,
    Wiring,
}

/// Runtime channels are projection output, not scene identity. This marker
/// lets a composed-stage revision remove stale sampling channels before the
/// declarations are projected again.
#[derive(Component)]
struct UsdTelemetryChannel;

/// Runtime index for the one-time USD telemetry projection.
///
/// `dirty` admits a projection pass; `invalidation_pending` is the coalesced
/// lifecycle signal that makes the index and its output channels stale. The
/// first pass is also the one-time discovery for entities that predate this
/// plugin. `stale_outputs_cleared` keeps repeated invalidations during staged
/// scene admission from clearing the same derived state more than once. Normal
/// invalidation is fed by component lifecycle observers rather than population
/// queries in Update.
#[derive(Resource)]
struct UsdTelemetryProjectionIndex {
    generated_outputs: HashMap<
        (
            bevy::asset::AssetId<UsdStageAsset>,
            Option<u64>,
            String,
            String,
        ),
        (Entity, String),
    >,
    generated_entities_by_path: HashMap<(bevy::asset::AssetId<UsdStageAsset>, String), Entity>,
    diagnostics: HashMap<(bevy::asset::AssetId<UsdStageAsset>, String), RuntimeDiagnostic>,
    processed_entities: HashSet<Entity>,
    observed_stage_revision: u64,
    invalidation_pending: bool,
    stale_outputs_cleared: bool,
    dirty: bool,
    /// Each prim's `lunco:telemetry` opinion, so a pass after an edit rereads only the prims it changed. Only a
    /// prim that declares telemetry can produce a channel or a diagnostic.
    declares: lunco_usd_bevy_scene::prim_fact_cache::PrimFactCache<Result<Option<bool>, ()>>,
}

impl Default for UsdTelemetryProjectionIndex {
    fn default() -> Self {
        Self {
            generated_outputs: HashMap::new(),
            generated_entities_by_path: HashMap::new(),
            diagnostics: HashMap::new(),
            processed_entities: HashSet::new(),
            observed_stage_revision: 0,
            invalidation_pending: false,
            stale_outputs_cleared: false,
            dirty: true,
            declares: Default::default(),
        }
    }
}

/// Record what each projected change batch changed, for the next telemetry pass.
fn collect_telemetry_prim_changes(
    mut batches: MessageReader<lunco_usd_bevy_scene::UsdSceneChangeBatch>,
    mut index: ResMut<UsdTelemetryProjectionIndex>,
) {
    for batch in batches.read() {
        index.declares.record(batch);
    }
}

/// Only a projected prim can declare telemetry or be measured by it. Other
/// owners come and go while the scene runs: the collision tiles of a terrain are
/// bodies with ports too, and they follow every moving vehicle.
fn invalidate_usd_telemetry_projection_index_on_insert<T: Component>(
    inserted: On<Insert<T>>,
    prims: Query<(), With<UsdPrimPath>>,
    mut index: ResMut<UsdTelemetryProjectionIndex>,
) {
    if prims.contains(inserted.entity) {
        index.invalidation_pending = true;
    }
}

fn invalidate_usd_telemetry_projection_index_on_remove<T: Component>(
    removed: On<Remove<T>>,
    prims: Query<(), With<UsdPrimPath>>,
    mut index: ResMut<UsdTelemetryProjectionIndex>,
) {
    if prims.contains(removed.entity) {
        index.invalidation_pending = true;
    }
}

fn mark_usd_telemetry_projection_index_dirty(
    mut index: ResMut<UsdTelemetryProjectionIndex>,
    stage_revision: Option<Res<lunco_usd_bevy_scene::UsdStageRevision>>,
    channels: Query<Entity, With<UsdTelemetryChannel>>,
    stage_assets: Option<Res<Assets<UsdStageAsset>>>,
    mut commands: Commands,
) {
    let revision_changed = stage_revision
        .as_ref()
        .is_some_and(|revision| revision.0 != index.observed_stage_revision);
    let stage_assets_changed = stage_assets
        .as_ref()
        .is_some_and(|assets| assets.is_changed());
    let lifecycle_changed = std::mem::take(&mut index.invalidation_pending);
    if !lifecycle_changed && !revision_changed && !stage_assets_changed {
        return;
    }

    index.dirty = true;
    if let Some(revision) = stage_revision {
        index.observed_stage_revision = revision.0;
    }
    if index.stale_outputs_cleared {
        return;
    }

    index.stale_outputs_cleared = true;
    index.diagnostics.clear();
    index.processed_entities.clear();
    for entity in &channels {
        commands.entity(entity).try_despawn();
    }
}

fn telemetry_projection_index_invalidation_due(
    index: Res<UsdTelemetryProjectionIndex>,
    stage_revision: Option<Res<lunco_usd_bevy_scene::UsdStageRevision>>,
    stage_assets: Option<Res<Assets<UsdStageAsset>>>,
) -> bool {
    index.invalidation_pending
        || stage_revision
            .as_ref()
            .is_some_and(|revision| revision.0 != index.observed_stage_revision)
        || stage_assets
            .as_ref()
            .is_some_and(|assets| assets.is_changed())
}

fn telemetry_projection_needed(
    index: Res<UsdTelemetryProjectionIndex>,
    projecting: Query<
        (),
        Or<(
            With<lunco_usd_bevy_scene::UsdSceneAwaitingStage>,
            With<lunco_usd_bevy_scene::UsdSceneProjectionQueued>,
        )>,
    >,
) -> bool {
    index.dirty && projecting.is_empty()
}

fn reset_usd_telemetry_projection_index(mut index: ResMut<UsdTelemetryProjectionIndex>) {
    index.generated_outputs.clear();
    index.generated_entities_by_path.clear();
    index.diagnostics.clear();
    index.processed_entities.clear();
    index.observed_stage_revision = 0;
    index.invalidation_pending = false;
    index.stale_outputs_cleared = false;
    index.dirty = true;
}

/// Telemetry event for a Python program this binary cannot run. The program is
/// skipped, not failed; failures are [`readiness::PROGRAM_FAILED_EVENT`].
pub const PYTHON_UNAVAILABLE: &str = "PYTHON_UNAVAILABLE";

/// Scene-scoped diagnostics for Python programs that are authored in USD but
/// cannot run in this binary. The prim itself carries the durable `Error`
/// status; this resource only collects the paths so startup can report one
/// actionable scene-level verdict instead of forcing a tester to find each
/// per-prim warning in a long load log.
#[derive(Resource, Default, Debug)]
pub(crate) struct PythonUnavailablePrograms {
    paths: BTreeSet<String>,
    reported: bool,
}

/// A prim's USD-declared co-sim interface — its `inputs:`/`outputs:` scalar
/// attributes — as value maps seeded at zero.
///
/// USD is the public contract, so this is what every wire resolves against. It is
/// read at BIND time and published into [`SimComponent`] immediately — before the
/// async source load or compile — for EVERY participant kind (Modelica and Python
/// alike). Publishing at bind removes the window in which a wire into a declared
/// port would transiently read as an unknown input; the one shared extraction
/// keeps the two participant paths from drifting (Python used to ship an empty
/// interface, so every wire into it false-warned until — or unless — the port
/// happened to be claimed by another backend).
fn declared_port_name(attr: &str, namespace: &str) -> Option<String> {
    attr.strip_prefix(namespace)
        .map(|name| name.strip_suffix(".connect").unwrap_or(name).to_owned())
}

fn declared_interface(
    reader: &dyn UsdReadObject,
    sdf_path: &SdfPath,
) -> (HashMap<String, f64>, HashMap<String, f64>) {
    let mut inputs = HashMap::new();
    let mut outputs = HashMap::new();
    for attr in reader.attr_names(sdf_path) {
        if let Some(name) = declared_port_name(&attr, "inputs:") {
            inputs.insert(name, 0.0);
        } else if let Some(name) = declared_port_name(&attr, "outputs:") {
            outputs.insert(name, 0.0);
        }
    }
    (inputs, outputs)
}

/// A prim that is both a Modelica program and a rigid body has one authored
/// `inputs:*` and `outputs:*` namespaces, but native physical ports belong to
/// Avian. Project their directions from the native declarations so an unsolved
/// participant cannot claim a physical observation or sink during admission.
fn strip_rigid_body_ports(
    reader: &dyn UsdReadObject,
    sdf_path: &SdfPath,
    inputs: &mut HashMap<String, f64>,
    outputs: &mut HashMap<String, f64>,
) {
    if !reader.has_api_schema(sdf_path, "PhysicsRigidBodyAPI") {
        return;
    }
    for group in [
        lunco_cosim::avian::RIGID_BODY_GROUP,
        lunco_cosim::avian::COLLIDER_CONTACT_GROUP,
    ] {
        for port in group.ports {
            use lunco_port_core::ports::PortDirection;
            if matches!(port.dir, PortDirection::In | PortDirection::InOut) {
                inputs.remove(port.name);
            }
            if matches!(port.dir, PortDirection::Out | PortDirection::InOut) {
                outputs.remove(port.name);
            }
        }
    }
}

/// Publish the statically declared scalar interface of an environment probe.
///
/// `LunCoEnvironmentProbeAPI` declares gravity outputs on the schema class. The
/// live OpenUSD `property_names()` query intentionally reports authored
/// properties, not properties inherited from a codeless API schema, so using
/// [`declared_interface`] alone would create an empty source component for the
/// usual empty `probe.usda` asset. The environment domain owns the gravity
/// outputs; direction outputs are materialized from composed wire demand by
/// the generic direction publisher.
fn environment_probe_interface() -> DeclaredOutputPorts {
    DeclaredOutputPorts::new(
        lunco_cosim_core::ENVIRONMENT_PROBE_BASE_OUTPUTS
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
    )
}

/// Frame of every vector component an environment probe publishes: the probe
/// prim's own composed transform (+X right, +Y up, -Z forward).
const ENVIRONMENT_PROBE_MOUNT_FRAME: &str = "lunco:environment-probe-mount";

/// Engineering contracts for a probe's declared outputs, kept beside the
/// declared names so units, bounds and frames travel with the same surface.
pub(crate) fn environment_probe_port_contracts<'a>(
    names: impl IntoIterator<Item = &'a String>,
) -> lunco_port_core::ScalarPortContracts {
    use lunco_engineering_values::{
        CoordinateFrameId, Dimension, Unit, UnitReference, UnitScaleExactness,
    };
    let unit = |symbol: &str, dimension: [i8; 7]| {
        Some(UnitReference::resolved(
            Unit::new_with_exactness(
                symbol,
                Dimension(dimension),
                1.0,
                0.0,
                UnitScaleExactness::Exact,
            )
            .expect("environment probe unit definition is valid"),
        ))
    };
    let mount = || {
        Some(
            CoordinateFrameId::new(ENVIRONMENT_PROBE_MOUNT_FRAME)
                .expect("static frame id is valid"),
        )
    };
    let acceleration = || unit("m/s2", [1, 0, -2, 0, 0, 0, 0]);
    let mut contracts = lunco_port_core::ScalarPortContracts::default();
    for name in names {
        use lunco_cosim_core::*;
        let contract = match name.as_str() {
            GRAVITY_SOURCE_CONNECTOR => lunco_port_core::ScalarPortContract {
                unit: acceleration(),
                min: Some(0.0),
                ..Default::default()
            },
            GRAVITY_X_SOURCE_CONNECTOR
            | GRAVITY_Y_SOURCE_CONNECTOR
            | GRAVITY_Z_SOURCE_CONNECTOR => lunco_port_core::ScalarPortContract {
                unit: acceleration(),
                frame: mount(),
                ..Default::default()
            },
            SUN_DIRECTION_X_OUTPUT | SUN_DIRECTION_Y_OUTPUT | SUN_DIRECTION_Z_OUTPUT => {
                lunco_port_core::ScalarPortContract {
                    unit: unit("1", [0; 7]),
                    min: Some(-1.0),
                    max: Some(1.0),
                    frame: mount(),
                }
            }
            SUN_ANGULAR_RADIUS_OUTPUT => lunco_port_core::ScalarPortContract {
                unit: unit("rad", [0; 7]).map(|unit| {
                    lunco_engineering_values::UnitReference::resolved(
                        unit.definition()
                            .expect("resolved unit")
                            .clone()
                            .with_angle_power(1),
                    )
                }),
                min: Some(0.0),
                max: Some(std::f64::consts::FRAC_PI_2),
                frame: None,
            },
            SUN_VISIBILITY_OUTPUT => lunco_port_core::ScalarPortContract {
                unit: unit("1", [0; 7]),
                min: Some(0.0),
                max: Some(1.0),
                frame: None,
            },
            SUN_IRRADIANCE_SOURCE_CONNECTOR => lunco_port_core::ScalarPortContract {
                unit: unit("W/m2", [0, 1, -3, 0, 0, 0, 0]),
                min: Some(0.0),
                ..Default::default()
            },
            _ => continue,
        };
        contracts
            .set(name.clone(), contract)
            .expect("environment probe port contract is valid");
    }
    contracts
}

/// Frame of an orbit state's vectors: centred on the orbited body, +Z along its
/// pole, +X where the right ascension of the ascending node is counted from. The
/// axes do not turn with the body.
const ORBIT_STATE_FRAME: &str = "lunco:body-equatorial-inertial";

/// Engineering contracts for the ports of a `LunCoOrbitStateAPI` prim.
fn orbit_state_port_contracts() -> lunco_port_core::ScalarPortContracts {
    use lunco_cosim_core::*;
    use lunco_engineering_values::{
        CoordinateFrameId, Dimension, Unit, UnitReference, UnitScaleExactness,
    };
    let contract =
        |symbol: &str, dimension: [i8; 7], in_frame: bool| lunco_port_core::ScalarPortContract {
            unit: Some(UnitReference::resolved(
                Unit::new_with_exactness(
                    symbol,
                    Dimension(dimension),
                    1.0,
                    0.0,
                    UnitScaleExactness::Exact,
                )
                .expect("orbit state unit definition is valid"),
            )),
            frame: in_frame.then(|| {
                CoordinateFrameId::new(ORBIT_STATE_FRAME).expect("static frame id is valid")
            }),
            ..Default::default()
        };
    let time = || contract("s", [0, 0, 1, 0, 0, 0, 0], false);
    let entries = [
        (ORBIT_CELESTIAL_TIME_OUTPUT, time()),
        (ORBIT_CELESTIAL_RATE_OUTPUT, contract("1", [0; 7], false)),
        (ORBIT_STATE_TIME_INPUT, time()),
    ]
    .into_iter()
    .chain(ORBIT_POSITION_INPUTS.map(|name| (name, contract("m", [1, 0, 0, 0, 0, 0, 0], true))))
    .chain(ORBIT_VELOCITY_INPUTS.map(|name| (name, contract("m/s", [1, 0, -1, 0, 0, 0, 0], true))))
    .map(|(name, contract)| (name.to_owned(), contract));
    lunco_port_core::ScalarPortContracts::new(entries).expect("orbit state contracts are valid")
}

/// The body a `LunCoOrbitStateAPI` prim orbits, or why the prim cannot take its
/// motion from a model.
fn read_orbit_state(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
) -> Result<lunco_celestial_spatial_core::OrbitState, &'static str> {
    if reader.has_api_schema(path, "PhysicsRigidBodyAPI") {
        return Err("is also a physics rigid body; one owner must place it");
    }
    if ["LunCoProgramAPI", "LunCoEnvironmentProbeAPI"]
        .iter()
        .any(|schema| reader.has_api_schema(path, schema))
    {
        return Err("is also a program or a probe; put those on their own prims");
    }
    if !reader.has_authored_attribute(path, "lunco:orbit:body") {
        return Err("names no central body in `lunco:orbit:body`");
    }
    match reader.integer(path, "lunco:orbit:body") {
        Some(body) if body != 0 => Ok(lunco_celestial_spatial_core::OrbitState { body }),
        _ => Err("has an invalid `lunco:orbit:body`"),
    }
}

/// Engineering contracts for a sight line's fixed outputs, mirroring its schema.
fn sight_line_port_contracts<'a>(
    names: impl IntoIterator<Item = &'a String>,
) -> lunco_port_core::ScalarPortContracts {
    use lunco_engineering_values::{
        CoordinateFrameId, Dimension, Unit, UnitReference, UnitScaleExactness,
    };
    let unit = |symbol: &str, dimension: [i8; 7], angle_power: i32| {
        Some(UnitReference::resolved(
            Unit::new_with_exactness(
                symbol,
                Dimension(dimension),
                1.0,
                0.0,
                UnitScaleExactness::Exact,
            )
            .expect("sight line unit definition is valid")
            .with_angle_power(angle_power),
        ))
    };
    let mount = || {
        Some(
            CoordinateFrameId::new(ENVIRONMENT_PROBE_MOUNT_FRAME)
                .expect("static frame id is valid"),
        )
    };
    let mut contracts = lunco_port_core::ScalarPortContracts::default();
    for name in names {
        use lunco_cosim_core::*;
        let contract = match name.as_str() {
            SIGHT_DIRECTION_X_OUTPUT | SIGHT_DIRECTION_Y_OUTPUT | SIGHT_DIRECTION_Z_OUTPUT => {
                lunco_port_core::ScalarPortContract {
                    unit: unit("1", [0; 7], 0),
                    min: Some(-1.0),
                    max: Some(1.0),
                    frame: mount(),
                }
            }
            SIGHT_RANGE_OUTPUT => lunco_port_core::ScalarPortContract {
                unit: unit("m", [1, 0, 0, 0, 0, 0, 0], 0),
                min: Some(0.0),
                ..Default::default()
            },
            SIGHT_ANGULAR_RADIUS_OUTPUT => lunco_port_core::ScalarPortContract {
                unit: unit("rad", [0; 7], 1),
                min: Some(0.0),
                max: Some(std::f64::consts::FRAC_PI_2),
                frame: None,
            },
            SIGHT_VISIBILITY_OUTPUT => lunco_port_core::ScalarPortContract {
                unit: unit("1", [0; 7], 0),
                min: Some(0.0),
                max: Some(1.0),
                frame: None,
            },
            _ => continue,
        };
        contracts
            .set(name.clone(), contract)
            .expect("sight line port contract is valid");
    }
    contracts
}

/// The relationship target a `LunCoSightLine` prim names, in its own stage.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct SightTargetPath {
    stage: bevy::asset::AssetId<UsdStageAsset>,
    target: Result<String, String>,
}

/// Bind each sight line's relationship to live entities: its parent probe and
/// its target prim. A missing or non-probe parent, or a target that is not
/// projected, withdraws the binding and reports a diagnostic.
pub(crate) fn bind_sight_lines(
    mut commands: Commands,
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    sights: Query<(
        Entity,
        &SightTargetPath,
        &UsdPrimPath,
        Option<&ChildOf>,
        Option<&lunco_environment::SightLine>,
    )>,
    probes: Query<(), With<lunco_environment::EnvironmentProbe>>,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    let mut findings = Vec::new();
    for (entity, path, prim, parent, current) in &sights {
        let bound = (|| -> Result<lunco_environment::SightLine, String> {
            let probe = parent
                .map(ChildOf::parent)
                .filter(|parent| probes.contains(*parent))
                .ok_or("parent prim is not an environment probe")?;
            let target_path = path.target.as_ref().map_err(Clone::clone)?;
            let target = match prims.in_stage(path.stage, target_path) {
                [target] => *target,
                [] => return Err(format!("target `{target_path}` is not projected")),
                _ => {
                    return Err(format!(
                        "target `{target_path}` resolves to several entities"
                    ));
                }
            };
            Ok(lunco_environment::SightLine { probe, target })
        })();
        match bound {
            Ok(line) => {
                if current != Some(&line) {
                    commands.entity(entity).try_insert(line);
                }
            }
            Err(message) => {
                if current.is_some() {
                    commands
                        .entity(entity)
                        .try_remove::<lunco_environment::SightLine>();
                }
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "sight-line-unbound".into(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "usd-sight-lines".into(),
                    subject: prim.path.clone(),
                    message: format!("LunCoSightLine {message}"),
                });
            }
        }
    }
    if let Some(diagnostics) = diagnostics.as_deref_mut() {
        diagnostics.replace_producer("usd-sight-lines", findings);
    }
}

/// A compile-specific port-contract verdict already reported to the console.
///
/// Keeping the session id makes validation reactive to a later recompile while
/// ensuring an unchanged bad model produces one actionable diagnostic, not one
/// per fixed tick.
#[derive(Component)]
struct ValidatedUsdModelicaPortContract {
    session_id: u64,
}

/// Queued Modelica source load. Inserted by `process_usd_cosim_prims`;
/// drained by `dispatch_loaded_modelica_sources` once the
/// `Handle<ModelicaSource>` has resolved to bytes.
#[derive(Component)]
pub struct PendingModelicaSource {
    pub handle: Handle<ModelicaSource>,
    /// Asset-relative path, copied into the generated source's stable compiler
    /// URI and diagnostics metadata.
    pub asset_path: String,
    /// Exact class selected by the USD program, with validation from the USD owner.
    class: Result<Option<String>, String>,
    /// Modelica worker session for this source load. Recompile requests carry
    /// a newer session so results from the superseded solver are fenced.
    pub session_id: u64,
    /// Whether a successful compile should resume this live participant.
    pub resume_after_compile: bool,
}

/// Same for Python.
#[derive(Component)]
#[cfg(feature = "python")]
pub struct PendingPythonSource {
    pub handle: Handle<PythonSource>,
    pub asset_path: String,
}

/// Coalesced USD-prim discovery work for the cosimulation projection.
#[derive(Resource)]
struct PendingUsdCosimPrimWork(PendingEntityWork);

impl Default for PendingUsdCosimPrimWork {
    fn default() -> Self {
        Self(PendingEntityWork::with_initial_discovery())
    }
}

/// Keep early Modelica source loads owned by the scene until its teardown.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource, Default)]
struct SceneModelicaSourceLoads(HashMap<bevy::asset::AssetPath<'static>, Handle<ModelicaSource>>);

#[cfg(not(target_arch = "wasm32"))]
impl lunco_core::SceneResource for SceneModelicaSourceLoads {}

/// Start source IO and parsing from the prepared, mounted USD subtree while ECS
/// projection continues. Participant and network owners later use the same
/// typed asset identity and retain all of their normal admission checks.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_scene_modelica_sources(
    mut events: MessageReader<AssetEvent<UsdStageAsset>>,
    in_flight: Option<Res<SceneLoadInFlight>>,
    mounts: Res<lunco_core::SceneMountState>,
    prims: Query<&UsdPrimPath>,
    stages: Res<Assets<UsdStageAsset>>,
    server: Res<AssetServer>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut loads: ResMut<SceneModelicaSourceLoads>,
) {
    let Some(load) = in_flight else {
        events.clear();
        return;
    };
    let mut accepted = false;
    for event in events.read() {
        accepted |=
            matches!(event, AssetEvent::LoadedWithDependencies { id } if *id == load.stage_id);
    }
    if !accepted {
        return;
    }
    let Some(root) = mounts
        .active_root()
        .and_then(|entity| prims.get(entity).ok())
    else {
        return;
    };
    if root.stage_handle.id() != load.stage_id {
        return;
    }
    let Some(stage) = stages.get(load.stage_id) else {
        return;
    };
    let plan = stage.projection_plan.as_ref();
    let Some(root_path) = lunco_usd_bevy_stage::resolve_stage_prim_path(plan, &root.path) else {
        return;
    };
    let paths = plan.native_asset_paths_snapshot();
    let before = loads.0.len();
    for prim in plan.prim_paths_matching(&[], &["LunCoProgramAPI"]) {
        if !lunco_usd_bevy_stage::is_descendant_or_self(&prim, &root_path) {
            continue;
        }
        let Ok(source) = lunco_usd_bevy_core::program::modelica_source_ref(plan, &prim) else {
            continue;
        };
        if let Ok(path) = lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
            &server,
            load.stage_id,
            &source.asset,
            roots.as_deref(),
            paths.as_deref(),
        ) {
            loads
                .0
                .entry(path.clone())
                .or_insert_with(|| server.load(path));
        }
    }
    debug!(
        count = loads.0.len() - before,
        "prepared Modelica scene source loads"
    );
}

/// Lifecycle-queued Modelica owners that still need their shared port surface.
#[derive(Resource)]
struct PendingModelicaWrapWork(PendingEntityWork);

impl Default for PendingModelicaWrapWork {
    fn default() -> Self {
        Self(PendingEntityWork::with_initial_discovery())
    }
}

fn queue_added_usd_cosim_prim(
    trigger: On<Add<UsdPrimPath>>,
    unprocessed: Query<(), Without<UsdSourcedCosim>>,
    mut pending: ResMut<PendingUsdCosimPrimWork>,
) {
    if unprocessed.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

/// Retire standalone Modelica state before its USD projection is rebuilt.
/// Generated networks own their stage reset separately. Model removal delegates
/// solver, signal and variable teardown to the Modelica execution owner.
fn reset_standalone_modelica_projection(
    mut resets: MessageReader<UsdSceneProjectionReset>,
    standalone: Query<
        (),
        (
            With<UsdSourcedCosim>,
            With<DeclaredOutputPorts>,
            Without<GeneratedModelicaSource>,
        ),
    >,
    mut commands: Commands,
) {
    for reset in resets.read() {
        if standalone.contains(reset.entity) {
            commands.entity(reset.entity).remove::<(
                UsdSourcedCosim,
                ModelicaModel,
                PendingModelicaSource,
                interfaces::PendingInterface,
                interfaces::QueuedInterface,
                ResolvedUsdModelicaInterface,
                lunco_modelica_runtime::ModelicaResolvedInterface,
                SimComponent,
                UsdInputDefaults,
                UsdProgramParameters,
                (
                    program_models::ProgramModels,
                    lunco_cosim_core::RunningProgramModel,
                ),
                DeclaredOutputPorts,
                UsdModelicaSchedule,
                ModelicaSignalLayout,
                lunco_port_core::ScalarPortContracts,
            )>();
        }
    }
}

fn forget_removed_usd_cosim_prim(
    trigger: On<Remove<UsdPrimPath>>,
    mut pending: ResMut<PendingUsdCosimPrimWork>,
) {
    pending.0.forget(trigger.entity);
}

fn queue_removed_usd_sourced_cosim(
    trigger: On<Remove<UsdSourcedCosim>>,
    prims: Query<(), With<UsdPrimPath>>,
    mut pending: ResMut<PendingUsdCosimPrimWork>,
) {
    if prims.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

fn queue_modelica_wrap_for_new_model(
    trigger: On<Add<ModelicaModel>>,
    eligible: Query<(), (With<UsdSourcedCosim>, Without<SimComponent>)>,
    mut pending: ResMut<PendingModelicaWrapWork>,
) {
    if eligible.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

fn queue_modelica_wrap_for_new_cosim_owner(
    trigger: On<Add<UsdSourcedCosim>>,
    eligible: Query<(), (With<ModelicaModel>, Without<SimComponent>)>,
    mut pending: ResMut<PendingModelicaWrapWork>,
) {
    if eligible.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

fn queue_modelica_wrap_after_surface_removal(
    trigger: On<Remove<SimComponent>>,
    eligible: Query<(), (With<UsdSourcedCosim>, With<ModelicaModel>)>,
    mut pending: ResMut<PendingModelicaWrapWork>,
) {
    if eligible.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

fn forget_removed_modelica_wrap_source(
    trigger: On<Remove<ModelicaModel>>,
    mut pending: ResMut<PendingModelicaWrapWork>,
) {
    pending.0.forget(trigger.entity);
}

fn forget_removed_modelica_wrap_owner(
    trigger: On<Remove<UsdSourcedCosim>>,
    mut pending: ResMut<PendingModelicaWrapWork>,
) {
    pending.0.forget(trigger.entity);
}

fn reset_usd_cosim_prim_work(mut pending: ResMut<PendingUsdCosimPrimWork>) {
    pending.0.clear();
}

fn reset_modelica_wrap_work(mut pending: ResMut<PendingModelicaWrapWork>) {
    pending.0.clear();
}

/// Admit the authored program and port contracts for queued structural prims.
/// Source reads can proceed while meshes and physics projection finish.
/// Run condition: the initial discovery or a queued prim lifecycle is pending.
fn any_unprocessed_usd_cosim(pending: Res<PendingUsdCosimPrimWork>) -> bool {
    pending.0.has_work()
}

/// Run condition: any `UsdSourcedCosim` modelica model still needs wrapping
/// into a `SimComponent`.
fn any_pending_modelica_wrap(pending: Res<PendingModelicaWrapWork>) -> bool {
    pending.0.has_work()
}

pub(crate) fn process_usd_cosim_prims(
    mut commands: Commands,
    query: Query<(Entity, &UsdPrimPath), Without<UsdSourcedCosim>>,
    mut pending: ResMut<PendingUsdCosimPrimWork>,
    parents: Query<&ChildOf>,
    preview_roots: Query<(), With<UsdPreviewOnly>>,
    mut membership: ResMut<lunco_usd_bevy_core::program::ModelicaNetworkMembershipCache>,
    stages: Res<Assets<UsdStageAsset>>,
    // Initial reads use the worker-produced plan; later authored generations
    // use the live canonical stage selected by the shared reader boundary.
    canonical: NonSend<CanonicalStages>,
    asset_server: Res<AssetServer>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut wiring_dirty: ResMut<UsdWiringDirty>,
    mut python_unavailable: ResMut<PythonUnavailablePrograms>,
) {
    let mut entities = pending.0.take_queued();
    if pending.0.take_initial_discovery() {
        // This single bootstrap pass covers entities that predate plugin
        // installation. Normal scene arrivals are queued by the lifecycle
        // observer and do not need a population scan.
        entities.extend(query.iter().map(|(entity, _)| entity));
    }
    let mut entities: Vec<_> = entities.into_iter().collect();
    entities.sort_unstable();
    for entity in entities {
        let Ok((entity, prim_path)) = query.get(entity) else {
            continue;
        };
        if lunco_usd_bevy_scene::is_preview_only(entity, &parents, &preview_roots) {
            continue;
        }
        let Ok(sdf_path) = SdfPath::new(&prim_path.path) else {
            pending.0.queue(entity);
            continue;
        };

        let id = prim_path.stage_handle.id();
        // Record that this prim's authored cosim surface has been examined,
        // including non-programmable prims, before any early return below.
        // Other cosim consumers also require a model/script participant, so
        // this ownership marker alone does not make a visual prim a solver.
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            pending.0.queue(entity);
            continue;
        };
        let (reader, generation) = canonical.reader_for(id, stage_asset);
        // `try_insert` (not `.insert`): a `LoadScene` cleanup may despawn this
        // prim between this system's iterate and ApplyDeferred — the canonical
        // race is the moonbase autoload vs a first-run scene on web. `.insert`
        // routes through Bevy's panic error handler, which aborts wasm; `try_insert`
        // silently drops the write on a despawned entity. Every entity-tied insert
        // queued by this pipeline uses the same despawn-safe form for the same
        // reason. The visual synchronization boundary owns that policy.
        commands.entity(entity).try_insert(UsdSourcedCosim);
        // A prim that is only drawn takes part in the wiring when something
        // drives its placement: the length of a rope, the stroke of a piston.
        if lunco_port_core::TRANSFORM_INPUTS.iter().any(|name| {
            !reader
                .connections(&sdf_path, &format!("inputs:{name}"))
                .is_empty()
        }) {
            commands
                .entity(entity)
                .try_insert(lunco_port_core::PortSurfaceReady);
        }
        if reader.has_api_schema(&sdf_path, "LunCoOrbitStateAPI") {
            match read_orbit_state(&reader, &sdf_path) {
                Ok(state) => {
                    let names = |names: &[&str]| -> Vec<String> {
                        names.iter().map(|name| (*name).to_owned()).collect()
                    };
                    let outputs = names(lunco_cosim_core::ORBIT_STATE_OUTPUTS);
                    commands.entity(entity).try_insert((
                        state,
                        lunco_cosim_core::RequiredOutputSamples(outputs.clone()),
                        SimComponent {
                            model_name: "OrbitState".into(),
                            inputs: names(lunco_cosim_core::ORBIT_STATE_INPUTS)
                                .into_iter()
                                .map(|name| (name, 0.0))
                                .collect(),
                            ..default()
                        },
                        DeclaredOutputPorts::new(outputs.into_iter().collect()),
                        orbit_state_port_contracts(),
                    ));
                    wiring_dirty.0 = true;
                }
                Err(reason) => {
                    error!("[cosim] orbit state {} {reason}; refused", prim_path.path);
                }
            }
            continue;
        }
        if reader.has_api_schema(&sdf_path, "LunCoDatasetAPI") {
            let locate = |authored: &str| {
                let address = lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                    &asset_server,
                    id,
                    authored,
                    roots.as_deref(),
                    canonical.native_asset_paths_for(id, stage_asset),
                )
                .map_err(|error| format!("has an invalid artifact path: {error}"))?;
                let uri = lunco_assets_core::asset_path::source_uri_for_address(
                    &address.to_string(),
                    roots.as_deref(),
                )
                .map_err(|error| format!("has an artifact without an address: {error}"))?;
                Ok((uri, address))
            };
            let installed = datasets::read(&reader, &sdf_path, &asset_server, locate)
                .and_then(|dataset| dataset.install(&mut commands.entity(entity)));
            if let Err(reason) = installed {
                error!("[cosim] dataset {} {reason}; refused", prim_path.path);
                commands
                    .entity(entity)
                    .try_remove::<(datasets::DatasetParticipant, datasets::DatasetLoading)>()
                    .try_insert(SimComponent {
                        model_name: "Dataset".into(),
                        status: SimStatus::Error(reason),
                        ..default()
                    });
            }
            wiring_dirty.0 = true;
            continue;
        }
        if reader.type_name(&sdf_path).as_deref() == Some("LunCoSightLine") {
            // A sight line's target is a USD relationship; its live entity is
            // bound by `bind_sight_lines` once the target prim is projected.
            let targets = reader.rel_targets(&sdf_path, "lunco:sight:target");
            let target = match targets.as_slice() {
                [target] => Ok(target.to_string()),
                [] => Err("has no `lunco:sight:target`".to_string()),
                _ => Err(format!(
                    "names {} targets; exactly one is required",
                    targets.len()
                )),
            };
            let names: HashSet<String> = lunco_cosim_core::SIGHT_LINE_OUTPUTS
                .iter()
                .map(|name| (*name).to_owned())
                .collect();
            let contracts = sight_line_port_contracts(&names);
            let mut required: Vec<String> = names.iter().cloned().collect();
            required.sort();
            commands.entity(entity).try_insert((
                SightTargetPath { stage: id, target },
                lunco_cosim_core::RequiredOutputSamples(required),
                SimComponent {
                    model_name: "SightLine".into(),
                    ..default()
                },
                DeclaredOutputPorts::new(names),
                contracts,
            ));
            wiring_dirty.0 = true;
            continue;
        }
        if reader.has_api_schema(&sdf_path, "LunCoEnvironmentProbeAPI") {
            let mut sample_points: Vec<bevy::math::DVec3> =
                match reader.attr_value(&sdf_path, "points") {
                    Some(Value::Vec3fVec(values)) => values
                        .into_iter()
                        .map(|p| bevy::math::DVec3::new(p.x as f64, p.y as f64, p.z as f64))
                        .collect(),
                    Some(Value::Vec3dVec(values)) => values
                        .into_iter()
                        .map(|p| bevy::math::DVec3::new(p.x, p.y, p.z))
                        .collect(),
                    None if reader.type_name(&sdf_path).as_deref() == Some("Xform") => {
                        vec![bevy::math::DVec3::ZERO]
                    }
                    None => Vec::new(),
                    _ => Vec::new(),
                };
            // Standard PointBased points inherit the composed USD linear
            // transform. Store metric offsets in the probe's rigid frame;
            // its moving pose remains owned by the spatial/physics bridge.
            let transformed = (|| -> Result<Vec<bevy::math::DVec3>, String> {
                let convention = lunco_usd_bevy_stage::units::stage_convention(&reader)
                    .map_err(|e| e.to_string())?;
                let matrix =
                    lunco_usd_bevy_stage::world_transform_matrix_d_at(&reader, &sdf_path, 0.0)
                        .map_err(|error| error.to_string())?;
                let linear = bevy::math::DMat3::from_mat4(matrix);
                let (_, rotation, _) = matrix.to_scale_rotation_translation();
                if !linear.is_finite() || !rotation.is_finite() {
                    return Err("invalid probe sampling transform".into());
                }
                Ok(sample_points
                    .iter()
                    .map(|point| rotation.inverse() * (linear * convention.point_d(*point)))
                    .collect())
            })();
            match transformed {
                Ok(points) => sample_points = points,
                Err(error) => {
                    warn!(
                        "[cosim] invalid solar probe sampling on {}: {}",
                        prim_path.path, error
                    );
                    sample_points.clear();
                }
            }
            let occluder_paths = if reader
                .api_schemas(&sdf_path)
                .iter()
                .any(|schema| schema == "CollectionAPI:occluders")
            {
                reader
                    .collection_members(&sdf_path, "occluders")
                    .map(|members| members.into_iter().map(|path| path.to_string()).collect())
            } else {
                Ok(Vec::new())
            };
            let occluder_paths = match occluder_paths {
                Ok(paths) => paths,
                Err(error) => {
                    warn!(
                        "[cosim] invalid solar occluder collection on {}: {}",
                        prim_path.path, error
                    );
                    sample_points.clear();
                    Vec::new()
                }
            };
            let declared_outputs = environment_probe_interface();
            let port_contracts = environment_probe_port_contracts(declared_outputs.names());
            // Physical Sun samples must stop a wired exchange when absent
            // rather than contribute a fabricated zero.
            let required_samples = lunco_cosim_core::RequiredOutputSamples(
                lunco_cosim_core::SUN_GEOMETRY_OUTPUTS
                    .iter()
                    .chain([
                        &lunco_cosim_core::SUN_VISIBILITY_OUTPUT,
                        &lunco_cosim_core::SUN_IRRADIANCE_SOURCE_CONNECTOR,
                    ])
                    .map(|name| (*name).to_owned())
                    .collect(),
            );
            commands.entity(entity).try_insert((
                lunco_environment::EnvironmentProbe,
                lunco_environment::ProbeSampling(sample_points),
                lunco_environment::ProbeOccluderPaths(occluder_paths),
                required_samples,
                SimComponent {
                    model_name: "EnvironmentProbe".into(),
                    ..default()
                },
                declared_outputs,
                port_contracts,
            ));
            // A stage may finish composing after the prim's Added event. Force
            // the native USD wiring cache to resolve connections from this
            // newly published source interface in the same update cycle.
            wiring_dirty.0 = true;
            continue;
        }
        // Only a program prim is tested against network membership (see process_usd_cosim_prim_read); any other
        // prim added by an edit (a zone, a mark) must not pay for a whole-stage membership scan.
        let members = if !reader.has_api_schema(&sdf_path, "LunCoProgramAPI") {
            std::sync::Arc::default()
        } else if let Some(members) = membership.get(id, generation) {
            members
        } else {
            let _span = bevy::log::info_span!("usd_cosim_membership_index_build").entered();
            membership.insert(
                id,
                generation,
                lunco_usd_bevy_core::program::modelica_network_member_paths(&reader),
            )
        };
        let _span = bevy::log::info_span!("usd_cosim_process_prim_read").entered();
        process_usd_cosim_prim_read(
            &reader,
            entity,
            prim_path,
            &sdf_path,
            &members,
            &mut commands,
            &asset_server,
            &mut wiring_dirty,
            &mut python_unavailable,
            roots.as_deref(),
            canonical.native_asset_paths_for(id, stage_asset),
        );
    }
}

/// Report Python availability once the scene's USD prims have finished
/// materialising. This is deliberately separate from the per-prim bind
/// diagnostic: the bind owns the precise error and durable component state,
/// while this system gives the scene author one concise verdict.
fn report_python_unavailable(
    mut diagnostics: ResMut<PythonUnavailablePrograms>,
    in_flight: Option<Res<SceneLoadInFlight>>,
    pending: Res<PendingUsdCosimPrimWork>,
) {
    if diagnostics.reported
        || diagnostics.paths.is_empty()
        || in_flight.is_some()
        || pending.0.has_work()
    {
        return;
    }

    diagnostics.reported = true;
    let count = diagnostics.paths.len();
    let examples = diagnostics
        .paths
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    warn!(
        "[usd-cosim] skipping {count} Python program(s): {}; affected prims: {examples}",
        if cfg!(feature = "python") {
            "the Python runtime could not be loaded"
        } else {
            "this build has no Python support (built without the `python` feature)"
        }
    );
}

fn reset_python_unavailable(mut diagnostics: ResMut<PythonUnavailablePrograms>) {
    *diagnostics = PythonUnavailablePrograms::default();
}

fn read_authored_telemetry_string(
    view: &dyn UsdReadObject,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<String>, ()> {
    if !view.has_authored_attribute(path, attribute) {
        return Ok(None);
    }
    // USD `token` and `string` are distinct Value variants, but both are
    // textual authored telemetry metadata.  StageView::text is the shared
    // reader for that contract; matching Value::String here silently rejected
    // every schema-declared token such as lunco:telemetry:port.
    view.text(path, attribute).map(Some).ok_or(())
}

fn read_authored_telemetry_real(
    view: &dyn UsdReadObject,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<f64>, ()> {
    if !view.has_authored_attribute(path, attribute) {
        return Ok(None);
    }
    match view.real(path, attribute) {
        Some(value) if value.is_finite() => Ok(Some(value)),
        _ => Err(()),
    }
}

/// Project the standard LunCo telemetry declaration attributes into the shared
/// telemetry sampler. The declaration stays in USD; this is only the runtime
/// projection, so descriptions and units remain authored data all the way to
/// the signal registry.
fn project_usd_telemetry(
    mut commands: Commands,
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    generated_query: Query<(
        Entity,
        &UsdPrimPath,
        &GeneratedModelicaSource,
        Option<&ModelicaSignalLayout>,
        Option<&lunco_core::Provenance>,
        Option<&lunco_core::GlobalEntityId>,
        Has<UsdInstanceRoot>,
    )>,
    target_surface_query: Query<(
        Has<SimComponent>,
        Has<lunco_port_core::PortSurfaceReady>,
        Has<lunco_port_core::PortSurfacePending>,
    )>,
    pending_interface_query: Query<(), (With<UsdSourcedCosim>, Without<SimComponent>)>,
    pending_query: Query<(
        Entity,
        &UsdPrimPath,
        Option<&lunco_core::Provenance>,
        Option<&lunco_core::GlobalEntityId>,
        Has<UsdInstanceRoot>,
    )>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    mut membership: ResMut<lunco_usd_bevy_core::program::ModelicaNetworkMembershipCache>,
    mut index: ResMut<UsdTelemetryProjectionIndex>,
    diagnostics: Option<ResMut<RuntimeDiagnostics>>,
) {
    // The generated wrapper is the only runtime Modelica participant.  Build
    // the authored-member -> wrapper port map from its projection metadata
    // before projecting declarations, so a member's USD telemetry never
    // creates a second, transform-only channel on the member entity.
    let instance_of = |provenance: Option<&lunco_core::Provenance>,
                       gid: Option<&lunco_core::GlobalEntityId>,
                       is_root: bool| {
        match provenance {
            Some(lunco_core::Provenance::Derived { parent, .. }) => Some(*parent),
            _ if is_root => gid.map(lunco_core::GlobalEntityId::get),
            _ => None,
        }
    };
    if index.dirty {
        index.diagnostics.clear();
        index.generated_outputs.clear();
        index.generated_entities_by_path.clear();
        for (wrapper, prim_path, generated, layout, provenance, gid, is_root) in &generated_query {
            index.generated_entities_by_path.insert(
                (prim_path.stage_handle.id(), prim_path.path.clone()),
                wrapper,
            );
            let Some(layout) = layout else {
                continue;
            };
            let instance = instance_of(provenance, gid, is_root);
            for (member, output, alias) in &generated.member_output_aliases {
                // A boundary output is the canonical runtime address when one
                // exists; otherwise the generated member alias is the public
                // wrapper port.  The same layout used by Modelica telemetry owns
                // this choice, so authored telemetry and solver retention cannot
                // disagree about which value they read.
                let runtime_port = layout
                    .exact_provenance
                    .get(alias)
                    .and_then(|identity| identity.canonical_name.clone())
                    .unwrap_or_else(|| alias.clone());
                index.generated_outputs.insert(
                    (
                        prim_path.stage_handle.id(),
                        instance,
                        member.clone(),
                        output.clone(),
                    ),
                    (wrapper, runtime_port),
                );
            }
        }
        index.dirty = false;
        index.stale_outputs_cleared = false;
    }

    // After an invalidation nothing is processed and this pass visits every projected prim.
    let full_pass = index.processed_entities.is_empty();
    for (entity, prim_path, provenance, gid, is_root) in &pending_query {
        if index.processed_entities.contains(&entity) {
            continue;
        }
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            continue;
        };
        let id = prim_path.stage_handle.id();
        let (reader, generation) = canonical.reader_for(id, stage_asset);
        let Ok(path) = SdfPath::new(&prim_path.path) else {
            index.diagnostics.insert(
                (id, prim_path.path.clone()),
                RuntimeDiagnostic {
                    code: "telemetry-path".to_string(),
                    severity: DiagnosticSeverity::Error,
                    producer: "usd-telemetry".to_string(),
                    subject: prim_path.path.clone(),
                    message: "telemetry declaration has an invalid USD prim path".to_string(),
                },
            );
            index.processed_entities.insert(entity);
            continue;
        };
        let declared = index.declares.fact(
            entity,
            id,
            generation,
            &stage_asset.projection_plan,
            &prim_path.path,
            || read_authored_bool_strict(&reader, &path, "lunco:telemetry").map_err(|_| ()),
        );
        let authored = match declared {
            Ok(Some(value)) => value,
            Ok(None) => false,
            Err(_) => {
                index.diagnostics.insert(
                    (id, path.as_str().to_owned()),
                    RuntimeDiagnostic {
                        code: "telemetry-contract".to_string(),
                        severity: DiagnosticSeverity::Error,
                        producer: "usd-telemetry".to_string(),
                        subject: path.as_str().to_owned(),
                        message:
                            "lunco:telemetry must be a boolean authored on the declaration prim"
                                .to_string(),
                    },
                );
                warn!(
                    "[usd-cosim] {} has malformed `lunco:telemetry`; declaration ignored",
                    path.as_str()
                );
                false
            }
        };
        if authored {
            let target_paths = reader.rel_targets(&path, "lunco:telemetry:target");
            let target_path = match target_paths.as_slice() {
                [] => {
                    let direct_surface = target_surface_query
                        .get(entity)
                        .is_ok_and(|(sim, ready, pending)| !pending && (sim || ready));
                    let network_member = !direct_surface && {
                        membership
                            .get_or_insert_with(id, generation, || {
                                lunco_usd_bevy_core::program::modelica_network_member_paths(&reader)
                            })
                            .contains(&prim_path.path)
                    };
                    if direct_surface || network_member {
                        // A network member's sampled port is published by its
                        // generated wrapper. The shared composed membership
                        // fact admits its declaration while that surface is
                        // pending; the exact alias lookup below owns binding.
                        // A metadata Scope has neither owner and still needs
                        // an explicit measured target.
                        prim_path.path.clone()
                    } else {
                        index.diagnostics.insert(
                            (id, path.as_str().to_owned()),
                            RuntimeDiagnostic {
                                code: "telemetry-target".to_string(),
                                severity: DiagnosticSeverity::Error,
                                producer: "usd-telemetry".to_string(),
                                subject: path.as_str().to_owned(),
                                message: "telemetry declaration has no target relationship and its prim has no runtime port surface; author exactly one lunco:telemetry:target or place the declaration on the measured prim".to_string(),
                            },
                        );
                        index.processed_entities.insert(entity);
                        continue;
                    }
                }
                [target] => target.as_str().to_owned(),
                _ => {
                    index.diagnostics.insert(
                        (id, path.as_str().to_owned()),
                        RuntimeDiagnostic {
                            code: "telemetry-target".to_string(),
                            severity: DiagnosticSeverity::Error,
                            producer: "usd-telemetry".to_string(),
                            subject: path.as_str().to_owned(),
                            message: "telemetry declaration has multiple target relationships; author exactly one lunco:telemetry:target".to_string(),
                        },
                    );
                    warn!(
                        "[usd-cosim] {} has multiple telemetry targets; exactly one is allowed",
                        path.as_str()
                    );
                    String::new()
                }
            };
            if target_path.is_empty() {
                index.processed_entities.insert(entity);
                continue;
            }
            let target_key = (id, target_path.clone());
            let Some(target_entity) = index
                .generated_entities_by_path
                .get(&target_key)
                .copied()
                .or_else(|| prims.in_stage(id, &target_path).first().copied())
            else {
                index.diagnostics.insert(
                    (id, path.as_str().to_owned()),
                    RuntimeDiagnostic {
                        code: "telemetry-target".to_string(),
                        severity: DiagnosticSeverity::Error,
                        producer: "usd-telemetry".to_string(),
                        subject: path.as_str().to_owned(),
                        message: format!(
                            "telemetry target `{target_path}` has no projected runtime entity"
                        ),
                    },
                );
                index.processed_entities.insert(entity);
                continue;
            };
            let declaration = (|| {
                let port = read_authored_telemetry_string(&reader, &path, "lunco:telemetry:port")?
                    .filter(|value| !value.is_empty());
                let reflect =
                    read_authored_telemetry_string(&reader, &path, "lunco:telemetry:reflect")?
                        .filter(|value| !value.is_empty());
                let source = match (port, reflect) {
                    (Some(port), _) => ChannelSource::Port(port),
                    (None, Some(reflect)) => ChannelSource::Reflect(reflect),
                    (None, None) => return Err(()),
                };
                let source_name = match &source {
                    ChannelSource::Port(name) => name.rsplit('.').next().unwrap_or(name.as_str()),
                    ChannelSource::Reflect(path) => {
                        path.rsplit('.').next().unwrap_or(path.as_str())
                    }
                    ChannelSource::Diagnostic(path) => path,
                };
                let name = read_authored_telemetry_string(&reader, &path, "lunco:telemetry:name")?
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| source_name.to_string());
                let display_name = reader
                    .text(&path, "ui:displayName")
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| value.trim().to_owned());
                let unit = read_authored_telemetry_string(&reader, &path, "lunco:telemetry:unit")?
                    .unwrap_or_default();
                let description =
                    read_authored_telemetry_string(&reader, &path, "lunco:telemetry:description")?;
                let rate_hz =
                    match read_authored_telemetry_real(&reader, &path, "lunco:telemetry:rateHz")? {
                        None | Some(0.0) => None,
                        Some(value) if value > 0.0 => Some(value),
                        Some(_) => return Err(()),
                    };
                let enabled =
                    match read_authored_bool_strict(&reader, &path, "lunco:telemetry:enabled") {
                        Ok(Some(value)) => value,
                        Ok(None) => true,
                        Err(_) => return Err(()),
                    };
                let deadband =
                    match read_authored_telemetry_real(&reader, &path, "lunco:telemetry:deadband")?
                    {
                        None | Some(0.0) => None,
                        Some(value) if value > 0.0 => Some(value),
                        Some(_) => return Err(()),
                    };
                let retention = match reader
                    .attr_value(&path, "lunco:telemetry:retention")
                    .and_then(|value| value.get::<i64>())
                {
                    Some(0) | None
                        if !reader.has_authored_attribute(&path, "lunco:telemetry:retention") =>
                    {
                        None
                    }
                    Some(0) => None,
                    Some(value) if value > 0 => Some(usize::try_from(value).map_err(|_| ())?),
                    _ => return Err(()),
                };
                Ok((
                    Parameter {
                        name,
                        unit,
                        description,
                        source,
                        target: Some(target_entity),
                        rate_hz,
                        enabled,
                        deadband,
                        retention,
                    },
                    display_name,
                ))
            })();
            if let Ok((parameter, display_name)) = declaration {
                let (target, source) = match &parameter.source {
                    ChannelSource::Port(port) => {
                        let key = (
                            prim_path.stage_handle.id(),
                            instance_of(provenance, gid, is_root),
                            target_path.clone(),
                            port.clone(),
                        );
                        if let Some((wrapper, runtime_port)) = index.generated_outputs.get(&key) {
                            (Some(*wrapper), ChannelSource::Port(runtime_port.clone()))
                        } else {
                            // A domain member has no standalone port surface.
                            // Leave its declaration unprojected until the
                            // generated wrapper publishes the topology map;
                            // marking it now would permanently cache the wrong
                            // member target and produce a false missing-port
                            // warning during the compile window.
                            // A direct binding is valid only when the target
                            // has published its own port surface. A physical
                            // prim that is still waiting for a generated
                            // Modelica wrapper must remain pending; binding
                            // the authored member name here would create a
                            // channel that can never be read.
                            let direct_surface = target_surface_query
                                .get(target_entity)
                                .is_ok_and(|(sim, ready, pending)| !pending && (sim || ready));
                            // A USD Modelica member has no standalone port
                            // surface. Leave its declaration unprojected until
                            // the generated wrapper publishes the topology map;
                            // otherwise it would bind to the transform/member
                            // entity and emit a false missing-port warning.
                            if pending_interface_query.contains(target_entity) || !direct_surface {
                                continue;
                            }
                            (parameter.target, parameter.source.clone())
                        }
                    }
                    _ => (parameter.target, parameter.source.clone()),
                };
                let parameter = Parameter {
                    target,
                    source,
                    ..parameter
                };
                let mut channel = commands.spawn((
                    Name::new(format!("telemetry:{}", parameter.name)),
                    UsdTelemetryChannel,
                    ChildOf(entity),
                    parameter,
                ));
                if let Some(display_name) = display_name {
                    channel.try_insert(lunco_core::markers::Callsign(display_name));
                }
            } else {
                index.diagnostics.insert(
                    (id, path.as_str().to_owned()),
                    RuntimeDiagnostic {
                        code: "telemetry-contract".to_string(),
                        severity: DiagnosticSeverity::Error,
                        producer: "usd-telemetry".to_string(),
                        subject: path.as_str().to_owned(),
                        message: "telemetry declaration has invalid metadata; provide one non-empty lunco:telemetry:port or lunco:telemetry:reflect and valid numeric sampling settings".to_string(),
                    },
                );
                warn!(
                    "[usd-cosim] {} has invalid telemetry attributes; declaration ignored",
                    path.as_str()
                );
            }
        }
        index.processed_entities.insert(entity);
    }
    if full_pass {
        index.declares.finish_full_pass();
    } else {
        index.declares.finish_partial_pass();
    }

    if let Some(mut diagnostics) = diagnostics {
        diagnostics.replace_producer("usd-telemetry", index.diagnostics.values().cloned());
    }
}

/// Reads one cosim prim's attributes and dispatches its model + wires + events
/// from the live composed [`lunco_usd_bevy_stage::UsdRead`] surface.
fn process_usd_cosim_prim_read(
    reader: &dyn UsdReadObject,
    entity: Entity,
    prim_path: &UsdPrimPath,
    sdf_path: &SdfPath,
    // Every prim some `CollectionAPI:components` scope on this stage owns.
    network_members: &HashSet<String>,
    commands: &mut Commands,
    asset_server: &AssetServer,
    wiring_dirty: &mut UsdWiringDirty,
    python_unavailable: &mut PythonUnavailablePrograms,
    roots: Option<&lunco_assets_core::TwinRoots>,
    prepared: Option<&lunco_assets_core::asset_path::PreparedAssetPaths>,
) {
    if reader.type_name(sdf_path).as_deref() == Some("LunCoEvent") {
        let sources = reader.connections(sdf_path, "inputs:trigger");
        let Some(source) = sources.first() else {
            warn!(
                "[usd-cosim] {}: LunCoEvent has no inputs:trigger connection",
                sdf_path
            );
            return;
        };
        let source = source.to_string();
        let Some((source_path, output)) = source.split_once(".outputs:") else {
            warn!(
                "[usd-cosim] {}: event trigger source `{source}` is not an outputs:* property",
                sdf_path
            );
            return;
        };
        let name = match reader.attr_value(sdf_path, "lunco:event:name") {
            Some(Value::Token(value)) if !value.as_str().is_empty() => value.to_string(),
            _ => {
                warn!(
                    "[usd-cosim] {}: LunCoEvent has no valid lunco:event:name",
                    sdf_path
                );
                return;
            }
        };
        let severity = match reader.attr_value(sdf_path, "lunco:event:severity") {
            Some(Value::Token(value)) => match sync::parse_event_severity(value.as_str()) {
                Some(severity) => severity,
                None => {
                    warn!(
                        "[usd-cosim] {}: LunCoEvent has invalid lunco:event:severity",
                        sdf_path
                    );
                    return;
                }
            },
            _ => {
                warn!(
                    "[usd-cosim] {}: LunCoEvent has invalid lunco:event:severity",
                    sdf_path
                );
                return;
            }
        };
        let latched = match read_authored_bool_strict(reader, sdf_path, "lunco:event:latched") {
            Ok(Some(value)) => value,
            Ok(None) => false,
            Err(_) => {
                warn!(
                    "[usd-cosim] {}: LunCoEvent has malformed lunco:event:latched",
                    sdf_path
                );
                return;
            }
        };
        let qualification_time_s = match reader.real(sdf_path, "lunco:event:qualificationTime") {
            Some(value) if value.is_finite() && value >= 0.0 => value,
            _ => {
                warn!(
                    "[usd-cosim] {}: LunCoEvent has invalid lunco:event:qualificationTime",
                    sdf_path
                );
                return;
            }
        };
        commands.entity(entity).try_insert(sync::EventBinding {
            source_path: source_path.to_string(),
            output: output.to_string(),
            name,
            severity,
            latched,
            qualification_time_s,
            qualified_for_s: 0.0,
            armed: true,
        });
        return;
    }

    if !reader.has_api_schema(sdf_path, "LunCoProgramAPI") {
        return;
    }

    // A member of a component collection is compiled INTO its network's
    // generated model by `lunco-usd-sim-domain`. Compiling it here as well would
    // create a second, physically independent solver for one authored
    // component, whose outputs then feed the wire fabric.
    //
    // MEMBERSHIP is the test, not "declares an acausal connector". The two look
    // alike only because every shipped member happens to have a pin: a
    // causal-only member (a controller, a PDU — which `read_network` accepts and
    // documents) has no `connectors:` at all, so the old gate handed it exactly
    // that second solver.
    if network_members.contains(&prim_path.path) {
        return;
    }
    // …and the converse. A part with an acausal pin that NO network owns cannot
    // be solved at all: its `.mo` is a component class whose pins only mean
    // something inside a `connect()` set, so there is nothing to run standalone.
    // A bare `connectors:p` is only the component's interface declaration. It is
    // valid on a catalogue part such as a motor selected with `power = "infinite"`
    // and makes no topology claim until a `.connect` opinion is authored. Skip
    // both forms here; report only the connected form because that one is an
    // actionable topology error.
    let (has_acausal_connectors, has_connected_acausal_connectors) =
        acausal_connector_state(reader, sdf_path);
    if has_acausal_connectors {
        if has_connected_acausal_connectors {
            warn!(
                "[usd-cosim] {}: declares acausal `connectors:*` but belongs to no \
                 CollectionAPI:components network, so no Modelica model is generated for it and it \
                 does not simulate. Add it to a network root's `collection:components:includes`.",
                prim_path.path
            );
        }
        return;
    }

    // Active-cosim gate: a prim is stepped iff it BOTH binds a behavior model
    // AND declares connectable ports (`inputs:`/`outputs:` attributes). Ports
    // with no model are a pure physics sink driven through its backend (a joint
    // receiving `inputs:angle`, a rigid body receiving `inputs:force_y`). Wiring
    // itself is native `connectionPaths`, derived by `rewire_usd_connections`
    // (the journaled, distributed path), never parsed here. A Modelica/Python
    // source with no declared interface is an authored source-only program; it
    // receives an observable terminal status instead of disappearing from the
    // cosim graph.
    // The shared USD resolver selects the source arm and dispatches by file
    // format. This crate owns only Modelica and Python participants; Rhai and
    // Rhai owns authored behavior; this crate only projects Modelica and Python
    // participants.
    let resolved = match lunco_usd_bevy_core::program::resolve_program(reader, sdf_path) {
        Ok(resolved) => resolved,
        Err(issue) => {
            warn!(
                "[usd-cosim] program {} is unresolved at {}: {}",
                prim_path.path, issue.property, issue.message
            );
            return;
        }
    };
    let (backend, modelica_path, python_path) = match (resolved.backend, resolved.source) {
        (
            lunco_usd_bevy_core::program::ProgramBackend::Modelica,
            lunco_usd_bevy_core::program::ProgramSource::Asset(path),
        ) => (
            lunco_usd_bevy_core::program::ProgramBackend::Modelica,
            Some(path),
            None,
        ),
        (
            lunco_usd_bevy_core::program::ProgramBackend::Python,
            lunco_usd_bevy_core::program::ProgramSource::Asset(path),
        ) => (
            lunco_usd_bevy_core::program::ProgramBackend::Python,
            None,
            Some(path),
        ),
        // A program this crate does not solve (a Rhai script or a built-in
        // driver) is somebody else's to run.
        _ => return,
    };
    // Typed Modelica parameters (`parameters:<name>`) are static modifications
    // of this program's model instance, read with the rule set shared with
    // network members and scene validation. They are compiled into the
    // instance; a later change recompiles the program.
    let program_parameters =
        match lunco_usd_bevy_core::program::authored_modelica_parameters(reader, sdf_path) {
            Ok(values) if python_path.is_some() && !values.is_empty() => Err(format!(
                "{}: parameters:* are Modelica parameters, and a Python program has none",
                prim_path.path
            )),
            Ok(values) => program_parameter_bindings(&values)
                .map(|_| values)
                .map_err(|error| format!("{}: {error}", prim_path.path)),
            Err(issues) => Err(program_parameter_issue_text(&issues)),
        };
    let (mut inputs, mut outputs) = declared_interface(reader, sdf_path);
    if inputs.is_empty() && outputs.is_empty() {
        let model_name = modelica_path.as_deref().map_or_else(
            || format!("Python:{}", python_path.as_deref().unwrap_or("<source>")),
            |path| format!("Modelica:{path}"),
        );
        let reason = format!(
            "program `{}` has no declared inputs or outputs; add an explicit USD scalar interface before it can run",
            prim_path.path
        );
        commands.entity(entity).try_insert((
            lunco_core_session::NotPredictable,
            SimComponent {
                model_name,
                inputs: inputs.into(),
                outputs: outputs.into(),
                status: SimStatus::Error(reason.clone()),
                ..default()
            },
        ));
        wiring_dirty.0 = true;
        warn!("[usd-cosim] {reason}");
        return;
    }

    // Modelica is a continuous-time participant, not a render callback. The
    // communication period is an authored co-simulation policy on the composed
    // program prim. An omitted property exchanges on every simulation tick;
    // an explicit invalid value is a terminal scene error, not
    // an invitation to run under a different schedule.
    let solver_tolerance = match modelica_path.as_ref() {
        None => Ok(None),
        Some(_) => lunco_usd_sim_domain::network::program_solver_tolerance(reader, sdf_path)
            .map_err(|reason| format!("{}: {reason}", prim_path.path)),
    };
    let communication_period_result = match modelica_path.as_ref() {
        None => Ok(None),
        Some(_) => {
            let authored =
                reader.has_authored_attribute(sdf_path, "lunco:program:communicationPeriod");
            lunco_modelica_runtime::resolve_communication_period_secs(
                authored,
                reader.real(sdf_path, "lunco:program:communicationPeriod"),
            )
            .map(Some)
            .map_err(|reason| {
                format!(
                    "{}: lunco:program:communicationPeriod is invalid: {reason}",
                    prim_path.path,
                )
            })
        }
    };
    let source = match backend {
        lunco_usd_bevy_core::program::ProgramBackend::Modelica => modelica_path.as_deref(),
        lunco_usd_bevy_core::program::ProgramBackend::Python => python_path.as_deref(),
        _ => None,
    };
    let admitted_source = source
        .ok_or_else(|| "external program has no selected source".to_owned())
        .and_then(|source| {
            lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                asset_server,
                prim_path.stage_handle.id(),
                source,
                roots,
                prepared,
            )
            .map_err(|error| format!("{}: invalid program source: {error}", prim_path.path))
        })
        .and_then(|path| communication_period_result.map(|period| (path, period)))
        .and_then(|(path, period)| solver_tolerance.map(|tolerance| (path, period, tolerance)))
        .and_then(|(path, period, tolerance)| {
            program_parameters.map(|parameters| (path, period, tolerance, parameters))
        });
    let (source_load_path, communication_period_secs, solver_tolerance, program_parameters) =
        match admitted_source {
            Ok(value) => value,
            Err(reason) => {
                let model_name = modelica_path
                    .as_deref()
                    .map_or_else(|| "Modelica".to_string(), |path| format!("Modelica:{path}"));
                commands.entity(entity).try_insert((
                    lunco_core_session::NotPredictable,
                    SimComponent {
                        model_name,
                        inputs: inputs.into(),
                        outputs: outputs.into(),
                        status: SimStatus::Error(reason.clone()),
                        ..default()
                    },
                ));
                wiring_dirty.0 = true;
                error!("[usd-cosim] {reason}");
                return;
            }
        };

    // A Python source is not a usable cosim participant until its interpreter
    // is available. Check at the authoritative USD bind boundary, before
    // publishing a pending load or claiming the program is bound. This keeps
    // the runtime contract honest on binaries built without the Python feature
    // and on machines whose shared Python library cannot be loaded.
    if let Some(asset_path) = python_path.as_deref() {
        if !lunco_scripting::python_available() {
            let reason =
                format!("Python runtime unavailable; cannot run `{asset_path}` in this binary");
            python_unavailable.paths.insert(prim_path.path.clone());
            commands.entity(entity).try_insert((
                lunco_core_session::NotPredictable,
                readiness::OptionalRuntimeUnavailable,
                SimComponent {
                    model_name: format!("Python:{asset_path}"),
                    inputs: inputs.into(),
                    outputs: outputs.into(),
                    status: SimStatus::Error(reason.clone()),
                    ..default()
                },
            ));
            warn!(
                "[usd-cosim] program {} unavailable ({asset_path}): {reason}",
                prim_path.path
            );
            commands.trigger(lunco_telemetry_core::TelemetryEvent {
                name: PYTHON_UNAVAILABLE.into(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Error,
                data: lunco_telemetry_core::TelemetryValue::String(reason),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
            // The terminal component still participates in topology resolution:
            // declared wires must see its published interface and its Error status
            // must be observable by the binding/readiness projection.
            wiring_dirty.0 = true;
            return;
        }
    }

    // NOTE: there is no possessable/vessel tag to stamp. A prim's command CAPABILITY
    // comes from its `Controls` scope → `ControlBinding` + `InputPorts`, stamped in
    // the general USD translator (`lunco-usd-bevy`), which runs for every prim — not
    // here, which only sees model-bound cosim prims. The avatar domain owns the
    // semantic possession boundary and excludes the `Embodiment` endpoint; authority
    // arbitration remains independent. A lander's actuation backend is its
    // `SimComponent` manual-override ports (written by `SetPorts`).

    // Opaque-body guard, applied HERE (cosim intent is known the instant we
    // read `lunco:modelicaModel`/`lunco:pythonModel`) rather than only later
    // in `tag_cosim_opaque`, which waits for the asynchronously-wrapped
    // `SimComponent`. That async gap was a prediction-takeover race: on a
    // client, `maintain_predicted_dynamic` (scene-edit) could stamp a balloon
    // `PredictedDynamic` during the multi-frame window before `NotPredictable`
    // landed — once b99991dd dropped the `SkipContentStamp` structural guard,
    // `NotPredictable` became the SOLE membership guard, so a late stamp meant
    // the body got predicted (local physics + cosim forces) and diverged.
    // Stamping at prim-read time closes the window. No vessel-kind exception:
    // a body reaching here has connectable ports + a model, so its motion is
    // cosim-driven by definition (a locally-driven rover chassis never gains
    // a `SimComponent` — under the sub-prim-per-model convention its Modelica
    // subsystems live on child prims, not the moving body). Harmless on
    // non-`RigidBody` cosim prims (e.g. a joint-driven solar tracker): the
    // marker is inert where prediction never runs.
    commands
        .entity(entity)
        .try_insert(lunco_core_session::NotPredictable);

    // Source files are loaded through Bevy's `AssetServer`: on native it reads
    // from the workspace `assets/` source, on wasm it issues an HTTP fetch
    // against the same path. Either way the actual Compile dispatch
    // happens later, in `dispatch_loaded_modelica_sources` /
    // `dispatch_loaded_python_sources`, once the asset is ready.
    // See `docs/architecture/40-asset-io.md`.
    // USD is the public contract: publish the declared scalar interface into a
    // `SimComponent` at BIND — before the async source load — so a wire into a
    // declared port never transiently reads as unknown, WHATEVER the solver
    // language. This is the ONE publication path shared by every cosim solver
    // (Modelica, Python); they differ only in the loader they attach and, for
    // Modelica, the `UsdModelicaPortContract` the compiler later checks its DAE
    // interface against. Python used to skip this and ship an EMPTY interface,
    // so every wire into it (e.g. `signal` on an amplifier) false-warned — the
    // shared path is what keeps the languages from drifting again.
    // `dispatch_loaded_{modelica,python}_sources` flips the status live once the
    // source has loaded/compiled; until then `can_step()` holds a `Compiling`
    // component.
    strip_rigid_body_ports(reader, sdf_path, &mut inputs, &mut outputs);
    let model_name = match (&modelica_path, &python_path) {
        (Some(path), _) => {
            commands
                .entity(entity)
                .try_insert(UsdModelicaPortContract::new(
                    inputs.keys().cloned(),
                    outputs.keys().cloned(),
                ));
            path.clone()
        }
        (_, Some(path)) => format!("Python:{path}"),
        // Unreachable after backend classification. Kept total so a new backend
        // cannot silently skip interface publication.
        (None, None) => return,
    };
    let mut shared_inputs: lunco_cosim_core::ScalarPortMap = Default::default();
    if modelica_path.is_some() {
        for name in inputs.keys() {
            shared_inputs.declare(name.clone());
        }
    } else {
        shared_inputs = inputs.into();
    }
    let shared_outputs = if modelica_path.is_some() {
        commands
            .entity(entity)
            .try_insert(DeclaredOutputPorts::new(outputs.keys().cloned().collect()));
        Default::default()
    } else {
        outputs.into()
    };
    commands.entity(entity).try_insert(SimComponent {
        model_name,
        parameters: Default::default(),
        inputs: shared_inputs,
        outputs: shared_outputs,
        status: SimStatus::Compiling,
        is_stepping: false,
    });
    if let Some(communication_period_secs) = communication_period_secs {
        commands.entity(entity).try_insert(UsdModelicaSchedule {
            communication_period_secs,
            solver_tolerance,
        });
    }
    if modelica_path.is_some() {
        commands
            .entity(entity)
            .try_insert(lunco_port_core::PortSurfacePending);
        commands
            .entity(entity)
            .try_insert(UsdProgramParameters(program_parameters));
        let handle: Handle<ModelicaSource> = asset_server.load(source_load_path.clone());
        let asset_path = lunco_assets_core::asset_path::anchor_of(&source_load_path);
        let class = lunco_usd_bevy_core::program::modelica_source_ref(reader, sdf_path)
            .map(|reference| reference.sub_identifier)
            .map_err(|issue| format!("{}: {}", issue.property, issue.message));
        let models = program_models::read(
            reader,
            sdf_path,
            (
                handle.clone(),
                asset_path.clone(),
                class.clone().ok().flatten(),
            ),
            |source| {
                let path = lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                    asset_server,
                    prim_path.stage_handle.id(),
                    source,
                    roots,
                    prepared,
                )
                .map_err(|error| format!("invalid model source: {error}"))?;
                Ok((
                    asset_server.load(path.clone()),
                    lunco_assets_core::asset_path::anchor_of(&path),
                ))
            },
        );
        let class = match models {
            Ok(models) => {
                if let Some(models) = models {
                    commands.entity(entity).try_insert(models);
                }
                class
            }
            Err(error) => class.and(Err(error)),
        };
        commands.entity(entity).try_insert(PendingModelicaSource {
            handle,
            asset_path,
            class,
            session_id: 0,
            resume_after_compile: true,
        });
    }
    #[cfg(feature = "python")]
    if python_path.is_some() {
        commands.entity(entity).try_insert(PendingPythonSource {
            handle: asset_server.load(source_load_path.clone()),
            asset_path: lunco_assets_core::asset_path::anchor_of(&source_load_path),
        });
    }

    // The realtime promise — `lunco:program:realtimeSafe = true`. DECLARED, never
    // inferred: no amount of reading a model's source establishes how long it takes
    // to step. Absent ⇒ not promised, and `rewire_usd_connections` refuses it a
    // force/torque port on a client-predicted body (see
    // `docs/architecture/28-modelica-realtime-physics.md`).
    match read_authored_bool_strict(reader, sdf_path, "lunco:program:realtimeSafe") {
        Ok(Some(true)) => {
            commands
                .entity(entity)
                .try_insert(lunco_cosim_core::RealtimeSafe);
        }
        Ok(Some(false)) | Ok(None) => {}
        Err(_) => warn!(
            "[usd-cosim] program {} has malformed `lunco:program:realtimeSafe`; promise ignored",
            prim_path.path
        ),
    }

    info!("[usd-cosim] program {} bound ({backend:?})", prim_path.path);
}

/// A `connectors:*` property declares an acausal Modelica interface, while its
/// connection list makes the topology claim that warrants an orphan warning.
/// Avoid allocating attribute names for the common connectorless program.
fn acausal_connector_state(reader: &dyn UsdReadObject, sdf_path: &SdfPath) -> (bool, bool) {
    if !reader.any_attr_with_prefix(sdf_path, "connectors:") {
        return (false, false);
    }

    let mut has_connector = false;
    for name in reader.attr_names(sdf_path) {
        if name.starts_with("connectors:") {
            has_connector = true;
            if !reader.connections(sdf_path, &name).is_empty() {
                return (true, true);
            }
        }
    }
    (has_connector, false)
}

/// Return an actionable discrepancy between USD's public causal boundary and
/// the interface actually accepted by the Modelica compiler.
fn modelica_port_contract_error(
    contract: &UsdModelicaPortContract,
    model: &ModelicaModel,
    variables: &ModelicaVariables,
    resolved: Option<&ResolvedUsdModelicaInterface>,
) -> Option<String> {
    let missing_inputs: Vec<_> = contract
        .inputs
        .difference(model.compiled_variables.inputs())
        // An unconnected USD `inputs:` value is also the authored parameter
        // boundary for a Modelica participant. Parameters are compile-time
        // values, not causal solver inputs, so the compiler correctly omits
        // them from the checked input declarations. The checked parameter inventory is
        // independent of the availability of a numeric presentation value.
        .filter(|name| !model.compiled_variables.parameters().contains(*name))
        .filter(|name| !resolved.is_some_and(|surface| surface.native_inputs.contains(*name)))
        .cloned()
        .collect();
    let actual_outputs: BTreeSet<_> = variables.values().keys().cloned().collect();
    let missing_outputs: Vec<_> = contract
        .outputs
        .difference(&actual_outputs)
        .filter(|name| !resolved.is_some_and(|surface| surface.native_outputs.contains(*name)))
        .cloned()
        .collect();
    if missing_inputs.is_empty() && missing_outputs.is_empty() {
        return None;
    }

    let mut parts = Vec::new();
    if !missing_inputs.is_empty() {
        parts.push(format!(
            "USD inputs absent from compiled Modelica model: {}",
            missing_inputs.join(", ")
        ));
    }
    if !missing_outputs.is_empty() {
        parts.push(format!(
            "USD outputs absent from compiled Modelica model: {}",
            missing_outputs.join(", ")
        ));
    }
    Some(parts.join("; "))
}

/// Validate a USD program's declared causal ports once its DAE exists.
///
/// This runs after the Modelica worker response and before it can receive the
/// next step. A failed contract pauses the model and projects as one durable
/// `SimStatus::Error`; a fresh compiler session is checked again.
fn validate_usd_modelica_port_contracts(
    mut commands: Commands,
    mut q: Query<(
        Entity,
        &UsdModelicaPortContract,
        &mut ModelicaModel,
        &ModelicaVariables,
        Option<&ValidatedUsdModelicaPortContract>,
        Option<&ResolvedUsdModelicaInterface>,
    )>,
    mut notices: MessageWriter<lunco_modelica_runtime::ModelicaNotice>,
) {
    for (entity, contract, mut model, variables, validated, resolved) in &mut q {
        // `program_models` checks a model before it takes over.
        if model.is_compiling || !model.is_compiled || model.take_over.is_some() {
            continue;
        }
        if validated.is_some_and(|state| state.session_id == model.session_id) {
            continue;
        }

        if let Some(error) = modelica_port_contract_error(contract, &model, variables, resolved) {
            model.paused = true;
            model.last_error = Some(error.clone());
            notices.write(lunco_modelica_runtime::ModelicaNotice {
                level: lunco_modelica_runtime::NoticeLevel::Error,
                text: format!(
                    "[{}] USD/Modelica port contract error: {error}",
                    model.model_name
                ),
            });
        }
        commands
            .entity(entity)
            .try_insert(ValidatedUsdModelicaPortContract {
                session_id: model.session_id,
            });
    }
}

/// Admit loaded sources from unconnected authored values and current causal
/// producer samples, then dispatch checked solver preparation. Loading remains
/// pending while its source or physical producers are preparing. Native run
/// conditions admit this exclusive boundary only after scene projection settles
/// and while a source remains pending.
struct LoadedModelicaAdmission {
    inputs: Result<Option<lunco_cosim_core::initialization::InitialInputAdmission>, String>,
    external_inputs: BTreeSet<String>,
}

pub(crate) fn dispatch_loaded_modelica_sources(
    world: &mut World,
    mut pending: Local<QueryState<Entity, With<PendingModelicaSource>>>,
) {
    let entities: Vec<_> = pending.iter(world).collect();
    let admissions: HashMap<_, _> = entities
        .into_iter()
        .map(|entity| {
            let inputs = lunco_cosim_core::initialization::initialization_inputs(world, entity);
            let external_inputs = world
                .get::<ResolvedUsdModelicaInterface>(entity)
                .map(|surface| surface.native_inputs.clone())
                .unwrap_or_default();
            (
                entity,
                LoadedModelicaAdmission {
                    inputs,
                    external_inputs,
                },
            )
        })
        .collect();
    if let Err(error) = world.run_system_cached_with(dispatch_admitted_modelica_sources, admissions)
    {
        error!("[usd-cosim] Modelica initialization admission failed: {error}");
    }
}

/// Reject source configuration before worker admission. Removing an installed
/// model invokes the worker's teardown owner; the shared port surface retains
/// the terminal diagnostic.
fn reject_modelica_source(
    commands: &mut Commands,
    notices: &mut MessageWriter<lunco_modelica_runtime::ModelicaNotice>,
    entity: Entity,
    component: &mut SimComponent,
    error: String,
) {
    component.status = SimStatus::Error(error.clone());
    commands
        .entity(entity)
        .try_remove::<(lunco_port_core::ScalarPortContracts, ModelicaSignalLayout)>();
    commands.entity(entity).try_remove::<ModelicaModel>();
    commands
        .entity(entity)
        .try_remove::<PendingModelicaSource>();
    commands
        .entity(entity)
        .try_remove::<lunco_port_core::PortSurfacePending>();
    error!("[usd-cosim] {error}");
    notices.write(lunco_modelica_runtime::ModelicaNotice {
        level: lunco_modelica_runtime::NoticeLevel::Error,
        text: format!("[{}] {error}", component.model_name),
    });
}

fn dispatch_admitted_modelica_sources(
    In(admissions): In<HashMap<Entity, LoadedModelicaAdmission>>,
    mut commands: Commands,
    mut q: Query<(
        Entity,
        &PendingModelicaSource,
        &UsdPrimPath,
        &mut SimComponent,
        Option<&UsdInputDefaults>,
        Option<&UsdModelicaSchedule>,
        Option<&ResolvedUsdModelicaInterface>,
        Option<&UsdProgramParameters>,
    )>,
    sources: Res<Assets<ModelicaSource>>,
    asset_server: Res<AssetServer>,
    channels: Option<Res<ModelicaChannels>>,
    mut source_roots: Option<ResMut<lunco_modelica_source_roots::SourceRootRegistry>>,
    mut notices: MessageWriter<lunco_modelica_runtime::ModelicaNotice>,
    // The solver-selection input only carries the authored prediction contract.
    // Solver capability and Modelica lowering remain owned by the worker's
    // backend registry; they are never inferred from a DAE shape here.
    q_realtime_safe: Query<&lunco_cosim_core::RealtimeSafe>,
) {
    let Some(channels) = channels else { return };

    // ORDER MATTERS, so it must not be luck. The Modelica worker compiles
    // serially, so whichever model is sent first is the first to become usable
    // — and a scene where a plume-photometry model happens to be dispatched
    // ahead of a lander's guidance leaves the vehicle waiting behind a model
    // nothing depends on. Query iteration follows archetype order, which is not
    // stable run to run: MEASURED, two runs of `landing_legs.usda`
    // dispatched the same three models in different orders, and the vehicle was
    // ready at 0.80 s in one and not at all within the test in the other.
    //
    // Sorting by prim path makes the order a property of the SCENE rather than
    // of the ECS, which is what a deterministic runner needs.
    let mut pending: Vec<_> = q.iter_mut().collect();
    pending
        .sort_unstable_by(|(_, _, a, _, _, _, _, _), (_, _, b, _, _, _, _, _)| a.path.cmp(&b.path));

    for (
        entity,
        pending,
        _prim_path,
        mut component,
        usd_defaults,
        schedule,
        resolved,
        parameters,
    ) in pending
    {
        // Bail loud if the asset failed to load — without this the
        // entity stays Pending forever and the user sees nothing.
        if asset_server.load_state(&pending.handle).is_failed() {
            let error = format!(
                "failed to load Modelica source `{}` via AssetServer",
                pending.asset_path
            );
            reject_modelica_source(&mut commands, &mut notices, entity, &mut component, error);
            continue;
        }
        let Some(src) = sources.get(&pending.handle) else {
            continue;
        };

        let Some(resolved) = resolved else {
            continue;
        };
        if !resolved.matches(pending.session_id, &pending.asset_path, &src.text)
            || !resolved.matches_authored(usd_defaults, parameters)
        {
            reject_modelica_source(
                &mut commands,
                &mut notices,
                entity,
                &mut component,
                "Modelica source changed after interface admission".into(),
            );
            continue;
        }
        let model_name = resolved.outcome.interface.model_name.clone();
        let parameter_overrides = match resolved.parameter_overrides() {
            Ok(values) => values,
            Err(error) => {
                reject_modelica_source(&mut commands, &mut notices, entity, &mut component, error);
                continue;
            }
        };

        let (connected_inputs, admission_error) = match admissions.get(&entity).map(|a| &a.inputs) {
            Some(Ok(Some(inputs))) => (inputs.clone(), None),
            Some(Ok(None)) => continue,
            Some(Err(error)) => (Default::default(), Some(error.clone())),
            None => (
                Default::default(),
                Some("missing Modelica initialization admission".to_owned()),
            ),
        };

        // Evaluated defaults are published only by checked worker construction.
        let parameters = HashMap::new();
        let input_names = &resolved.inputs;
        let mut inputs = HashMap::new();
        // DISPATCH FIRST, then stub. NOT `let _ = send(..)`: a closed worker
        // channel means the compile is never attempted, and a `ModelicaModel`
        // with no `last_error` and no `variables` projects `SimStatus::Compiling`
        // through `sync_modelica_outputs`/`modelica_status` — a state nothing
        // can move it out of, so the model silently never steps.
        // The failure therefore has to live on the MODEL (`last_error`), not on
        // the component, or the next tick overwrites it. Closed-channel
        // detection is `send(..).is_err()`, the same test
        // `lunco_modelica_source_roots::ensure_loaded` uses.
        let Some(schedule) = schedule else {
            let error = format!(
                "Modelica source `{}` has no projected co-simulation schedule",
                pending.asset_path
            );
            reject_modelica_source(&mut commands, &mut notices, entity, &mut component, error);
            continue;
        };

        let live_solver = lunco_modelica_runtime::ModelicaLiveSolverRequest {
            // Declared, never inferred. A program without the promise is
            // authoritative live co-simulation, not client prediction.
            realtime_safe: q_realtime_safe.contains(entity),
            tolerance: schedule.solver_tolerance,
        };
        let authored_bindings = lunco_modelica_runtime::ModelicaAuthoredBindings {
            values: usd_defaults
                .map(|defaults| {
                    defaults
                        .0
                        .iter()
                        .map(|(name, value)| (name.clone(), *value))
                        .collect()
                })
                .unwrap_or_default(),
            external_inputs: admissions
                .get(&entity)
                .map(|admission| admission.external_inputs.clone())
                .unwrap_or_default(),
        };
        let initial_state_values = connected_inputs.state_values;
        let initial_inputs = connected_inputs.inputs;
        inputs.extend(initial_inputs.iter().cloned());
        let root_admission = match source_roots.as_deref_mut() {
            Some(source_roots) => lunco_modelica_source_roots::admit_compile_roots(
                source_roots,
                src.interface.required_source_roots.iter().cloned(),
                &channels,
            ),
            None if src.interface.required_source_roots.is_empty() => Ok(Vec::new()),
            None => Err("Modelica source-root registry is not installed".to_owned()),
        };
        let dispatch_error = admission_error
            .or_else(|| {
                root_admission
                    .err()
                    .map(|error| format!("could not admit Modelica source roots: {error}"))
            })
            .or_else(|| {
                channels
                    .tx
                    .send(ModelicaCommand::Compile {
                        execution_domain: lunco_modelica_runtime::ModelicaExecutionDomain::Scene,
                        entity,
                        session_id: pending.session_id,
                        model_name: model_name.clone(),
                        source: src.text.clone(),
                        doc_uri: resolved.outcome.doc_uri.clone(),
                        extra_sources: Vec::new(),
                        expected_library_revision: Some(resolved.outcome.library_revision),
                        // Authored program parameters are instance
                        // modifications, structural ones included.
                        parameter_overrides,
                        authored_bindings,
                        initial_inputs,
                        initial_state_values,
                        take_over_at: None,
                        live_solver,
                    })
                    .err()
                    .map(|_| {
                        format!(
                            "Modelica worker channel closed — `{}` was never compiled \
                             and will never step",
                            pending.asset_path
                        )
                    })
            });

        component.parameters = parameters.clone();
        for name in input_names {
            component.inputs.declare(name.clone());
        }
        for (name, value) in &inputs {
            component.inputs.set(name, *value);
        }
        commands.entity(entity).try_insert(ModelicaModel {
            model_name: model_name.clone(),
            source_uri: pending.asset_path.clone(),
            parameters: parameters.into_iter().collect(),
            inputs: inputs.into_iter().collect(),
            communication_period_secs: schedule.communication_period_secs,
            live_solver,
            // Durable verdict: `modelica_status` reads this first, so the
            // component reports `Error` on every subsequent tick instead of
            // reverting to `Compiling`.
            last_error: dispatch_error.clone(),
            // USD-cosim models are part of the live scene (balloon
            // buoyancy, the solar tracker) — they should simulate as soon
            // as they compile, not land paused. The doc/UI Run path doesn't
            // reach them (they have no DocumentId), so without this they
            // would stay frozen forever. The worker's compile-success
            // handler sets `paused = !resume_after_compile`.
            is_compiling: dispatch_error.is_none(),
            session_id: pending.session_id,
            paused: !pending.resume_after_compile,
            resume_after_compile: pending.resume_after_compile && dispatch_error.is_none(),
            ..default()
        });

        if let Some(error) = dispatch_error {
            error!("[usd-cosim] {error}");
            notices.write(lunco_modelica_runtime::ModelicaNotice {
                level: lunco_modelica_runtime::NoticeLevel::Error,
                text: format!("[{model_name}] {error}"),
            });
            // Immediate verdict for this tick; `modelica_status` keeps it from
            // the following one.
            component.status = SimStatus::Error(error.clone());
        }

        commands
            .entity(entity)
            .try_remove::<PendingModelicaSource>();
    }
}

/// Drain `PendingPythonSource` analogously to the Modelica version.
#[cfg(feature = "python")]
fn python_source_load_error(asset_path: &str) -> String {
    format!("failed to load Python source `{asset_path}` via AssetServer")
}

#[cfg(feature = "python")]
fn mark_python_source_load_failed(sim: &mut SimComponent, error: &str) {
    // The bind-time interface is still valid, but the executable source is not.
    // This terminal state releases the binding epoch and readiness producer;
    // leaving `Compiling` here would wait forever for a source that cannot arrive.
    sim.status = SimStatus::Error(error.to_owned());
}

#[cfg(feature = "python")]
pub fn dispatch_loaded_python_sources(
    mut commands: Commands,
    q: Query<(Entity, &PendingPythonSource)>,
    sources: Res<Assets<PythonSource>>,
    asset_server: Res<AssetServer>,
    mut registry: ResMut<ScriptRegistry>,
    mut notices: MessageWriter<lunco_modelica_runtime::ModelicaNotice>,
    // The `SimComponent` was published at BIND with the USD-declared interface;
    // dispatch reads it to seed the editor document and flips it live.
    mut sims: Query<&mut SimComponent>,
) {
    for (entity, pending) in q.iter() {
        if asset_server.load_state(&pending.handle).is_failed() {
            let error = python_source_load_error(&pending.asset_path);
            let model_name = if let Ok(mut sim) = sims.get_mut(entity) {
                let model_name = sim.model_name.clone();
                mark_python_source_load_failed(&mut sim, &error);
                model_name
            } else {
                format!("Python:{}", pending.asset_path)
            };
            warn!("[usd-cosim] {error}");
            notices.write(lunco_modelica_runtime::ModelicaNotice {
                level: lunco_modelica_runtime::NoticeLevel::Error,
                text: format!("[{model_name}] Asset load error: {error}"),
            });
            commands.entity(entity).try_remove::<PendingPythonSource>();
            continue;
        }
        let Some(src) = sources.get(&pending.handle) else {
            continue;
        };

        // The editor document's declared I/O is the SAME contract already
        // published into `SimComponent` at bind — derive it from there rather than
        // hardcoding one model's ports (was `height`/`velocity`/`netForce`, wrong
        // for every other Python model).
        let (doc_inputs, doc_outputs) = sims
            .get(entity)
            .map(|sim| {
                let mut inputs: Vec<String> =
                    sim.inputs.keys().map(|name| name.to_string()).collect();
                let mut outputs: Vec<String> =
                    sim.outputs.keys().map(|name| name.to_string()).collect();
                inputs.sort();
                outputs.sort();
                (inputs, outputs)
            })
            .unwrap_or_default();

        let doc_id = DocumentId::fresh();
        // Route through the registry funnel so a journal recorder attaches (edits
        // to this cosim script record like any other domain).
        registry.insert_document(
            doc_id,
            ScriptDocument {
                id: doc_id.raw(),
                generation: 0,
                language: ScriptLanguage::Python,
                source: src.text.clone(),
                origin: DocumentOrigin::untitled(format!("Python-{}", doc_id.raw())),
                inputs: doc_inputs,
                outputs: doc_outputs,
                // No asset id: this source is SYNTHESIZED from a USD prim's inline
                // script, so it has no location for a relative `import` to anchor
                // against. `None` is the honest answer — an invented id would let a
                // relative import silently resolve against some unrelated root.
                asset_id: None,
                // Untitled, synthesized from a USD prim's inline source — never
                // on disk, so it is genuinely unsaved.
                last_saved_generation: None,
            },
        );
        commands.entity(entity).try_insert((
            ScriptedModel {
                document_id: Some(doc_id.raw()),
                language: Some(ScriptLanguage::Python),
                reload_policy: Default::default(),
                paused: false,
                parameters: Default::default(),
                parameters_revision: 0,
                inputs: Default::default(),
                outputs: Default::default(),
            },
            // This Python document was synthesized from a USD prim and has
            // the same scene ownership boundary as an embedded Rhai script.
            SceneOwnedScript,
        ));

        // Script loaded: flip the bind-published `SimComponent` live. It was
        // created `Compiling` at bind carrying the USD-declared interface — do NOT
        // re-create it here (that discarded the interface and made every wire into
        // this model false-warn as an unknown input). Python has no separate
        // compile step, so loaded ⇒ `Running`.
        if let Ok(mut sim) = sims.get_mut(entity) {
            sim.status = SimStatus::Running;
        }

        commands.entity(entity).try_remove::<PendingPythonSource>();
    }
}

/// Expose generated or existing Modelica actors through the shared co-simulation
/// surface. Checked interface preparation owns readiness; this wrapper keeps the
/// surface pending and seeds outputs only from accepted worker observations.
pub(crate) fn wrap_modelica_into_simcomponent(
    mut commands: Commands,
    q_new: Query<
        (
            Entity,
            &ModelicaModel,
            &ModelicaVariables,
            Option<&UsdModelicaPortContract>,
        ),
        (With<UsdSourcedCosim>, Without<SimComponent>),
    >,
    mut pending: ResMut<PendingModelicaWrapWork>,
) {
    let mut entities = pending.0.take_queued();
    if pending.0.take_initial_discovery() {
        // Cover unwrapped participants that predate this cosim projector.
        entities.extend(q_new.iter().map(|(entity, ..)| entity));
    }
    let mut candidates: Vec<_> = entities
        .into_iter()
        .filter_map(|entity| q_new.get(entity).ok())
        .collect();
    candidates.sort_unstable_by_key(|(entity, ..)| *entity);

    for (entity, model, variables, contract) in candidates {
        let mut entity_commands = commands.entity(entity);
        let mut shared_inputs: lunco_cosim_core::ScalarPortMap = model
            .inputs
            .iter()
            .map(|(name, value)| (name.clone(), *value))
            .collect();
        if let Some(contract) = contract {
            for name in &contract.inputs {
                shared_inputs.declare(name.clone());
            }
        }
        entity_commands.try_insert(SimComponent {
            model_name: model.model_name.clone(),
            parameters: model
                .parameters
                .iter()
                .map(|(name, value)| (name.clone(), *value))
                .collect(),
            inputs: shared_inputs,
            // Publish the admitted observation; live synchronization owns
            // subsequent snapshots and status transitions.
            outputs: variables
                .values()
                .iter()
                .map(|(name, value)| (name.clone(), *value))
                .collect(),
            status: sync::modelica_status(model),
            is_stepping: model.is_stepping,
        });
        // Generated domain roots publish their ModelicaModel one Update before
        // this wrapper can expose the shared SimComponent port surface. Keep
        // telemetry and connection diagnostics in typed assembly-pending state.
        // Resolved interface preparation owns readiness after this wrapper
        // exposes the participant for the compiler's source lease.
        entity_commands.insert(lunco_port_core::PortSurfacePending);
        if let Some(contract) = contract {
            entity_commands.try_insert(DeclaredOutputPorts::new(
                contract.outputs.iter().cloned().collect(),
            ));
        }
    }
}

/// The authored constants on a prim's unconnected `inputs:` ports — a model's
/// parameters, as USD stated them.
///
/// Kept as its own component rather than written straight into `SimComponent`
/// because the two arrive in either order: the wiring pass reads USD the frame the
/// prim spawns, while the `SimComponent` only exists once the model has been
/// fetched, compiled, and wrapped, which is several frames later on native and an
/// HTTP round-trip later on the web.
#[derive(Component, Debug, Clone, Default)]
pub struct UsdInputDefaults(pub HashMap<String, f64>);

/// Typed `parameters:<name>` authored on a standalone Modelica program prim.
///
/// They are modifications of the model instance, applied by the compiler the
/// way `extends <Class>(name = value, ...)` would apply them, structural
/// (`Evaluate = true`) parameters included. The checked interface verifies
/// every name and type; a changed opinion recompiles the program through
/// [`request_modelica_parameter_recompile`]. Generated network members keep
/// their parameters in the generated source instead.
#[derive(Component, Debug, Clone, Default, PartialEq)]
pub struct UsdProgramParameters(
    pub std::collections::BTreeMap<String, lunco_usd_bevy_core::program::ModelicaParameterValue>,
);

impl UsdProgramParameters {
    /// Numeric compiler bindings of the authored values, in name order.
    pub fn bindings(&self) -> Result<Vec<(String, f64)>, String> {
        program_parameter_bindings(&self.0)
    }
}

/// Convert authored program parameters to the compiler's numeric binding
/// transport. Integer and Boolean keep their exact value; the checked
/// interface later verifies that each one names a parameter of that type.
/// A String parameter cannot travel through the numeric binding and is
/// refused rather than dropped.
pub fn program_parameter_bindings(
    values: &std::collections::BTreeMap<
        String,
        lunco_usd_bevy_core::program::ModelicaParameterValue,
    >,
) -> Result<Vec<(String, f64)>, String> {
    use lunco_usd_bevy_core::program::ModelicaParameterValue as V;
    values
        .iter()
        .map(|(name, value)| match value {
            V::Real(value) => Ok((name.clone(), *value)),
            V::Integer(value) => Ok((name.clone(), f64::from(*value))),
            V::Boolean(value) => Ok((name.clone(), f64::from(u8::from(*value)))),
            V::String(_) => Err(format!(
                "parameters:{name} is a String; a standalone Modelica program takes numeric \
                 (Integer, Real, Boolean) parameters only"
            )),
        })
        .collect()
}

fn program_parameter_issue_text(
    issues: &[lunco_usd_bevy_core::program::ProgramSourceIssue],
) -> String {
    issues
        .iter()
        .map(|issue| format!("{}: {}", issue.property, issue.message))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Check authored program parameters against the checked Modelica interface:
/// each name must be a declared scalar parameter, and the USD type must be its
/// Modelica type (`int` for Integer, `bool` for Boolean, `double`/`float` for
/// Real; an `int` is also accepted for a Real, as in a Modelica modifier).
pub(crate) fn check_program_parameters_against_interface(
    parameters: &UsdProgramParameters,
    interface: &lunco_modelica_ast::resolved_interface::ResolvedModelicaInterface,
) -> Result<(), String> {
    use lunco_modelica_ast::resolved_interface::ModelicaScalarType as T;
    use lunco_usd_bevy_core::program::ModelicaParameterValue as V;
    for (name, value) in &parameters.0 {
        let Some(declaration) = interface.declarations.get(name) else {
            return Err(format!(
                "parameters:{name} names no declaration of `{}`",
                interface.model_name
            ));
        };
        if !declaration.is_parameter {
            return Err(format!(
                "parameters:{name} names `{name}` of `{}`, which is not a parameter",
                interface.model_name
            ));
        }
        let matches = matches!(
            (value, declaration.scalar_type),
            (V::Integer(_), Some(T::Integer | T::Real))
                | (V::Real(_), Some(T::Real))
                | (V::Boolean(_), Some(T::Boolean))
        );
        if !matches {
            let declared = match declaration.scalar_type {
                Some(T::Integer) => "Integer (author `int`)",
                Some(T::Real) => "Real (author `double`)",
                Some(T::Boolean) => "Boolean (author `bool`)",
                Some(T::String) => "String",
                Some(T::Enumeration) => "an enumeration",
                None => "not a scalar",
            };
            return Err(format!(
                "parameters:{name} is authored as {}, but `{}` declares it {declared}",
                value.modelica_type(),
                interface.model_name
            ));
        }
    }
    Ok(())
}

/// Let the Modelica backend react when an authored model state revision changes.
///
/// The authoring layer publishes only the generic revision. This backend then
/// compares its checked parameter inventory and, only when a compile-time value
/// changed, sends the participant through the same pending-source/compile
/// boundary as initial admission. Generated network roots are deliberately
/// excluded because their `GeneratedModelicaSource` projection owns that
/// lifecycle. A changed runtime `input Real` remains a live value. A changed
/// `parameters:*` opinion ([`UsdProgramParameters`]) always recompiles.
pub(crate) fn request_modelica_parameter_recompile(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut q: Query<
        (
            Entity,
            Option<&UsdInputDefaults>,
            Option<Ref<UsdProgramParameters>>,
            &mut ModelicaModel,
            &mut ModelicaVariables,
            &mut SimComponent,
            Option<&mut program_models::ProgramModels>,
        ),
        (
            Changed<lunco_core::ModelStateRevision>,
            With<UsdSourcedCosim>,
            Without<GeneratedModelicaSource>,
            Without<PendingModelicaSource>,
        ),
    >,
) {
    for (entity, defaults, program_parameters, mut model, mut variables, mut component, models) in
        &mut q
    {
        let parameter_changed = defaults
            .into_iter()
            .flat_map(|d| &d.0)
            .any(|(name, value)| {
                model.compiled_variables.parameters().contains(name)
                    && model
                        .parameters
                        .get(name)
                        .is_none_or(|current| current.to_bits() != value.to_bits())
            })
            || program_parameters.is_some_and(|p| p.is_changed() && !p.is_added());
        if !parameter_changed || model.source_uri.is_empty() {
            continue;
        }

        let session_id = model.session_id.checked_add(1).unwrap_or(1);
        let resume_after_compile = !model.paused;
        // A rebuild starts the program from its beginning, on its own model.
        let (asset_path, class) = match models {
            Some(mut models) => {
                model.take_over = None;
                models.restart()
            }
            None => (model.source_uri.clone(), Some(model.model_name.clone())),
        };
        let load_path =
            match lunco_assets_core::asset_path::load_asset_path(&asset_path, None, None, None) {
                Ok(path) => path,
                Err(error) => {
                    let error =
                        format!("invalid Modelica recompile source `{asset_path}`: {error}");
                    model.paused = true;
                    model.is_stepping = false;
                    model.last_error = Some(error.clone());
                    component.status = SimStatus::Error(error.clone());
                    error!("[usd-cosim] {error}");
                    continue;
                }
            };

        model.session_id = session_id;
        model.is_compiling = true;
        model.is_compiled = false;
        model.is_stepping = false;
        model.in_flight_step = None;
        model.next_step_id = 1;
        model.compiled_variables = std::sync::Arc::default();
        model.last_error = None;
        model.paused = true;
        model.resume_after_compile = resume_after_compile;
        model.clear_clock();
        variables.clear();
        component.outputs.invalidate_samples();
        component.status = SimStatus::Compiling;

        commands
            .entity(entity)
            .try_insert(lunco_port_core::PortSurfacePending);
        commands.entity(entity).try_remove::<(
            ResolvedUsdModelicaInterface,
            lunco_modelica_runtime::ModelicaResolvedInterface,
        )>();
        commands.entity(entity).try_insert(PendingModelicaSource {
            handle: asset_server.load(load_path),
            asset_path,
            class: Ok(class),
            session_id,
            resume_after_compile,
        });
    }
}

/// A `parameters:*` edit on a Modelica program prim belongs to the program,
/// not to the generic subtree projection: it changes the compiled instance.
pub(crate) fn claims_program_parameter_edit(
    reader: &dyn UsdReadObject,
    prim: &SdfPath,
    attribute: &str,
) -> bool {
    attribute.starts_with(lunco_usd_bevy_core::program::MODELICA_PARAMETER_PREFIX)
        && reader.has_api_schema(prim, "LunCoProgramAPI")
        && lunco_usd_bevy_core::program::resolve_program(reader, prim).is_ok_and(|program| {
            program.backend == lunco_usd_bevy_core::program::ProgramBackend::Modelica
        })
}

/// Re-read the composed `parameters:*` of every edited standalone Modelica
/// program. A changed, valid set replaces [`UsdProgramParameters`] and
/// advances the model state revision, which recompiles the program through
/// [`request_modelica_parameter_recompile`]. An invalid set stops the program
/// with the authoring error instead of running on the old values. Members of
/// a generated network carry no [`UsdProgramParameters`]; their network
/// projection owns their parameters.
pub(crate) fn refresh_program_parameters(
    world: &mut World,
    stage: AssetId<UsdStageAsset>,
    changes: &lunco_usd_bevy_core::live_edit::UsdPropertyChanges,
) {
    let mut updates = Vec::new();
    {
        let Some(index) = world.get_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
        else {
            return;
        };
        let Some(canonical) = world
            .get_non_send::<CanonicalStages>()
            .and_then(|stages| stages.get(stage))
        else {
            return;
        };
        let view = canonical.view();
        for prim in changes.keys() {
            let read = lunco_usd_bevy_core::program::authored_modelica_parameters(&view, prim)
                .map_err(|issues| program_parameter_issue_text(&issues))
                .and_then(|values| {
                    program_parameter_bindings(&values)
                        .map(|_| values)
                        .map_err(|error| format!("{prim}: {error}"))
                });
            for entity in index.in_stage(stage, prim.as_str()) {
                updates.push((*entity, read.clone()));
            }
        }
    }
    for (entity, read) in updates {
        if lunco_usd_bevy_scene::is_preview_only_entity(world, entity) {
            continue;
        }
        let Ok(mut live) = world.get_entity_mut(entity) else {
            continue;
        };
        if live.contains::<GeneratedModelicaSource>() {
            continue;
        }
        let Some(current) = live.get::<UsdProgramParameters>() else {
            continue;
        };
        match read {
            Ok(values) => {
                if current.0 == values {
                    continue;
                }
                live.insert(UsdProgramParameters(values));
                let mut revision = live
                    .get::<lunco_core::ModelStateRevision>()
                    .copied()
                    .unwrap_or_default();
                revision.advance();
                live.insert(revision);
            }
            Err(error) => {
                if let Some(mut model) = live.get_mut::<ModelicaModel>() {
                    model.last_error = Some(error.clone());
                    model.paused = true;
                    model.is_stepping = false;
                }
                if let Some(mut component) = live.get_mut::<SimComponent>() {
                    component.status = SimStatus::Error(error.clone());
                    component.is_stepping = false;
                }
                error!("[usd-cosim] {error}");
                world.write_message(lunco_modelica_runtime::ModelicaNotice {
                    level: lunco_modelica_runtime::NoticeLevel::Error,
                    text: error,
                });
            }
        }
    }
}

/// Seed a model's inputs from the constants USD authored on its unconnected ports.
///
/// Runs when the model appears (`Added<SimComponent>`) and when authored values
/// change (a live edit re-publishes [`UsdInputDefaults`]) — never on a
/// plain re-derive, so a value written by a script or the network is not undone.
///
/// Modelica input and parameter identities come from checked preparation.
/// An unknown authored name is a terminal error unless a native backend owns it.
pub(crate) fn seed_usd_input_defaults(
    mut q: Query<
        (
            &UsdInputDefaults,
            &mut SimComponent,
            &UsdPrimPath,
            Option<&mut ModelicaModel>,
            Option<&UsdModelicaPortContract>,
            Option<&ResolvedUsdModelicaInterface>,
        ),
        Or<(
            Added<SimComponent>,
            Added<ModelicaModel>,
            Changed<UsdInputDefaults>,
        )>,
    >,
) {
    for (defaults, mut sim, prim_path, model, modelica_contract, resolved) in q.iter_mut() {
        let mut model = model;
        for (port, value) in &defaults.0 {
            if let Some(model) = model.as_deref_mut() {
                // Initial authored values belong to the checked worker
                // transaction. Placeholder USD ports cannot classify them.
                if !model.is_compiled {
                    continue;
                }
                if model.compiled_variables.parameters().contains(port) {
                    // Parameter changes use the recompile admission above;
                    // mutating a display value cannot update the solver.
                    continue;
                } else if model.compiled_variables.inputs().contains(port) {
                    model.inputs.insert(port.clone(), *value);
                    sim.inputs.insert(port.clone(), *value);
                } else if !resolved.is_some_and(|surface| surface.native_inputs.contains(port)) {
                    let error = format!(
                        "{}: authored input `{port}` has no Modelica parameter, input, or registered native owner",
                        prim_path.path
                    );
                    model.last_error = Some(error.clone());
                    model.paused = true;
                    model.is_stepping = false;
                    sim.status = SimStatus::Error(error.clone());
                    warn!("[usd-cosim] {error}");
                }
            } else if modelica_contract.is_some() {
                // The Modelica source has not arrived yet. The USD-declared
                // placeholder interface intentionally does not decide whether
                // a name is a parameter or a runtime input; the worker admits
                // the value against checked compiler declarations.
                continue;
            } else if sim.inputs.contains_key(port) {
                // Non-Modelica solvers retain the generic USD input surface.
                sim.inputs.insert(port.clone(), *value);
            } else {
                warn!(
                    "[usd-cosim] {}: `inputs:{}` is authored but the program ({}) declares no such input — the value is ignored",
                    prim_path.path, port, sim.model_name,
                );
            }
        }
    }
}

// API query providers live in `lunco-usd-sim-cosim-api`, keeping JSON serialization
// and API-facing dependency edges out of this runtime projection crate.

/// Registers translator systems, per-tick sync systems, and the API query
/// provider. This is a separate application plugin so the vehicle projector
/// does not depend on this heavy co-simulation implementation package.
///
/// Opaque-body guard (prediction-membership design in git history): stamp
/// [`lunco_core_session::NotPredictable`] on every cosim-driven physics body — one with a
/// [`SimComponent`] (its motion comes from Modelica/script forces the client does
/// not run) AND a [`RigidBody`]. This is the cosim **takeover** site: the same
/// `SimComponent`-attachment that makes a body server-driven also marks it
/// unpredictable, so the client's prediction systems (`maintain_predicted_dynamic`,
/// and any future contact-island promotion) refuse to ever predict it and keep it
/// on the interpolated proxy path. No vessel-kind exception: a `SimComponent` on
/// a `RigidBody` means the body's motion IS the cosim solver's output, which the
/// client can't reproduce. A locally-driven rover chassis never carries a
/// `SimComponent` (its Modelica subsystems live on child prims under the
/// sub-prim-per-model convention), so it is naturally excluded by topology.
/// Runs on both peers (cheap, idempotent — `Without<NotPredictable>` makes it a
/// one-shot per body); harmless where prediction never runs.
fn tag_cosim_opaque(
    mut commands: Commands,
    q: Query<
        Entity,
        (
            With<SimComponent>,
            With<avian3d::prelude::RigidBody>,
            Without<lunco_core_session::NotPredictable>,
        ),
    >,
) {
    for e in q.iter() {
        commands
            .entity(e)
            .try_insert(lunco_core_session::NotPredictable);
    }
}

/// Committed Modelica output/status publication follows response admission in
/// `SimulationCompletions`, including initialization while time is held.
/// Per-tick ordering inside `FixedUpdate` then follows the cosim master:
///   script/native output sampling →
///    PropagateCosimSet::Propagate → ApplyForcesCosimSet::ApplyForces →
///    sync_*_inputs. Modelica dispatch follows in `FixedPostUpdate`, before Avian.
impl Plugin for UsdSimCosimPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        app.init_scene_resource::<preparations::ModelicaPreparations>();
        #[cfg(not(target_arch = "wasm32"))]
        app.init_scene_resource::<SceneModelicaSourceLoads>();
        program_models::register(app);
        app.add_observer(interfaces::cancel_removed_interface);
        app.add_observer(interfaces::cancel_removed_source::<PendingModelicaSource>);
        app.add_observer(interfaces::cancel_removed_source::<GeneratedModelicaSource>);
        app.add_observer(interfaces::invalidate_inserted_source::<PendingModelicaSource>);
        app.add_observer(interfaces::invalidate_inserted_source::<GeneratedModelicaSource>);
        app.add_observer(interfaces::invalidate_preparing_bindings);
        app.add_systems(lunco_core::SceneTeardown, preparations::retire);
        app.init_schedule(lunco_cosim_core::schedule::InitializationSampling);
        app.init_asset::<lunco_assets_runtime::TimeSeriesAsset>()
            .init_asset::<raster_asset::RasterAsset>()
            .init_asset_loader::<raster_asset::RasterLoader>();
        let datasets_can_publish = || {
            any_with_component::<datasets::DatasetParticipant>
                .and_then(resource_exists::<lunco_time::MissionClock>)
                .and_then(lunco_time::scene_time_ready)
        };
        app.add_systems(
            Update,
            datasets::bind_loaded_datasets
                .run_if(any_with_component::<datasets::DatasetParticipant>)
                .in_set(CosimUpdateSet::Projection),
        )
        .add_systems(
            FixedUpdate,
            (
                datasets::publish_datasets.run_if(datasets_can_publish()),
                datasets::record_dataset_sources
                    .run_if(any_with_component::<datasets::DatasetParticipant>)
                    .run_if(datasets::capture_is_recording),
            )
                .chain()
                .after(lunco_core_runtime::SimTickSet)
                .after(lunco_core_session::SessionInputCommitSet)
                .before(lunco_cosim_core::schedule::CosimSet::Propagate),
        )
        .add_systems(
            lunco_cosim_core::schedule::InitializationSampling,
            datasets::publish_datasets.run_if(datasets_can_publish()),
        );
        if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
            app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
        }
        lunco_usd_bevy_core::program::install_modelica_network_membership_cache(app);
        use lunco_cosim_core::schedule::{
            CosimApplySet as ApplyForcesCosimSet, CosimSet as PropagateCosimSet,
        };

        // Ensure the source asset types this module's systems read/allocate are
        // registered. Idempotent — production registers these via the Modelica /
        // scripting plugins; doing it here lets minimal apps (headless tests using
        // `MinimalPlugins` without those plugins) run the cosim systems without
        // panicking on a missing `Assets<…>` resource.
        app.init_asset::<ModelicaSource>();
        app.add_message::<UsdSceneProjectionReset>();
        app.add_systems(
            PreUpdate,
            reset_standalone_modelica_projection
                .after(lunco_core::RuntimeCycleSet::Lifecycle)
                .run_if(
                    bevy::ecs::schedule::common_conditions::on_message::<UsdSceneProjectionReset>,
                ),
        );
        #[cfg(feature = "python")]
        app.init_asset::<PythonSource>();
        // The USD simulation projection owns these derived registries and
        // writes them even in a headless host.  Production Modelica setup also
        // initializes them, but minimal USD/physics apps intentionally omit
        // that plugin; keeping the resources here makes the projection
        // plugin's system contract complete and idempotent.
        app.init_resource::<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>()
            .init_resource::<lunco_modelica_runtime::generated_source::GeneratedModelicaSources>()
            .init_resource::<lunco_cosim_core::BindingRevision>()
            .init_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .init_resource::<lunco_scripting::ScriptRegistry>()
            .init_resource::<UsdWiringDirty>()
            .init_resource::<BindingEpochDirty>()
            .init_resource::<BindingModelStatuses>()
            .init_resource::<PythonUnavailablePrograms>()
            .init_resource::<lunco_usd_sim_domain::MemberClasses>()
            .init_resource::<lunco_usd_sim_domain::DomainClassUsers>()
            .init_resource::<lunco_usd_sim_domain::PendingDomainProjections>()
            .init_resource::<lunco_usd_sim_domain::DomainProjectionSettings>()
            .init_resource::<lunco_usd_sim_domain::PendingDomainProjectionCandidates>()
            .init_resource::<lunco_usd_sim_domain::AuthoredTelemetryIndexes>()
            .init_resource::<lunco_usd_sim_domain::PendingGeneratedSourceDocuments>()
            .init_resource::<PendingUsdCosimPrimWork>()
            .init_resource::<PendingModelicaWrapWork>()
            .init_resource::<WiringFactsCache>()
            .init_resource::<lunco_usd_sim_domain::synthesis::SynthesizerRegistry>()
            .init_resource::<UsdTelemetryProjectionIndex>();
        app.add_systems(
            PreUpdate,
            lunco_usd_sim_domain::reconcile_domain_projection_progress
                .in_set(lunco_core_runtime::SimulationProgressAdmissionSet),
        );
        app.world_mut().resource_mut::<UsdWiringDirty>().0 = true;
        app.world_mut()
            .resource_mut::<lunco_modelica_runtime::generated_source::GeneratedModelicaSources>()
            .dirty = true;
        app.add_observer(request_binding_epoch::<UsdPrimPath>)
            .add_observer(request_binding_epoch_on_remove::<UsdPrimPath>)
            .add_observer(invalidate_usd_telemetry_projection_index_on_insert::<UsdPrimPath>)
            .add_observer(invalidate_usd_telemetry_projection_index_on_remove::<UsdPrimPath>)
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_insert::<GeneratedModelicaSource>,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_remove::<GeneratedModelicaSource>,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_insert::<ModelicaSignalLayout>,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_remove::<ModelicaSignalLayout>,
            )
            .add_observer(invalidate_usd_telemetry_projection_index_on_insert::<SimComponent>)
            .add_observer(invalidate_usd_telemetry_projection_index_on_remove::<SimComponent>)
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_insert::<lunco_port_core::PortSurface>,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_remove::<lunco_port_core::PortSurface>,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_insert::<
                    lunco_port_core::PortSurfaceReady,
                >,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_remove::<
                    lunco_port_core::PortSurfaceReady,
                >,
            )
            .add_observer(queue_added_usd_cosim_prim)
            .add_observer(forget_removed_usd_cosim_prim)
            .add_observer(queue_removed_usd_sourced_cosim)
            .add_observer(queue_modelica_wrap_for_new_model)
            .add_observer(queue_modelica_wrap_for_new_cosim_owner)
            .add_observer(queue_modelica_wrap_after_surface_removal)
            .add_observer(forget_removed_modelica_wrap_source)
            .add_observer(forget_removed_modelica_wrap_owner)
            .add_observer(lunco_usd_sim_domain::queue_added_domain_prim)
            .add_observer(lunco_usd_sim_domain::queue_added_domain_identity)
            .add_observer(lunco_usd_sim_domain::queue_removed_domain_identity)
            .add_observer(lunco_usd_sim_domain::forget_domain_projection_entity)
            .add_observer(lunco_usd_sim_domain::queue_generated_source_document_sync)
            .add_observer(lunco_usd_sim_domain::queue_model_document_sync_for_generated_source)
            .add_observer(lunco_usd_sim_domain::forget_generated_source_document_sync)
            .add_observer(lunco_usd_sim_domain::mark_generated_sources_dirty_on_insert)
            // Link port names are derived from the classes of the other authored
            // LinkNodes. A node arriving after its wire must therefore reopen the
            // same binding transaction as any other projected endpoint.
            .add_observer(request_binding_epoch::<lunco_celestial_spatial_core::LinkNode>)
            .add_observer(request_binding_epoch_on_remove::<lunco_celestial_spatial_core::LinkNode>)
            .add_observer(request_binding_epoch::<ModelicaModel>)
            .add_observer(request_binding_epoch_on_remove::<ModelicaModel>)
            .add_observer(
                request_binding_epoch::<lunco_usd_sim_domain::DomainNetworkProjectionPending>,
            )
            .add_observer(
                request_binding_epoch_on_remove::<
                    lunco_usd_sim_domain::DomainNetworkProjectionPending,
                >,
            )
            .add_observer(lunco_usd_sim_domain::on_remove_generated_source)
            .add_observer(request_binding_epoch::<SimComponent>)
            .add_observer(forget_binding_model_status)
            .add_observer(request_binding_epoch::<lunco_usd_avian_contracts::PendingUsdJoint>)
            .add_observer(
                request_binding_epoch_on_remove::<lunco_usd_avian_contracts::PendingUsdJoint>,
            )
            .add_observer(request_binding_epoch::<PendingDifferential>)
            .add_observer(request_binding_epoch_on_remove::<PendingDifferential>)
            .add_observer(request_binding_epoch::<SimConnection>)
            .add_observer(request_binding_epoch_on_remove::<SimConnection>);
        install_wiring_invalidation_observers(app);
        app.init_resource::<lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry>();
        app.world_mut()
            .resource_mut::<lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry>()
            .register(lunco_usd_bevy_core::live_edit::UsdLiveEditOwner::new(
                "usd-sim-cosim.program-inputs",
                wiring::claims_program_input_edit,
                None,
                wiring::refresh_program_inputs,
            ));
        app.world_mut()
            .resource_mut::<lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry>()
            .register(lunco_usd_bevy_core::live_edit::UsdLiveEditOwner::new(
                "usd-sim-cosim.program-parameters",
                claims_program_parameter_edit,
                None,
                refresh_program_parameters,
            ));
        // USD source-load and contract failures use the same core notice stream as
        // the Modelica compiler, so the workbench console has one observable error
        // surface. `add_message` is idempotent when the Modelica plugin registered
        // it already.
        app.add_message::<lunco_modelica_runtime::ModelicaNotice>();
        // A scene that is still spawning, and an object whose model has not
        // compiled, are the two things this module knows are not ready. Declaring
        // them is part of driving them — see `crate::readiness`.
        app.add_plugins(crate::readiness::UsdReadinessPlugin);

        app.configure_sets(
            Update,
            (
                // Start off-thread source reads as soon as the prims exist.
                CosimUpdateSet::Scene
                    .after(lunco_usd_bevy_scene::UsdPrimProjectionSet)
                    .before(lunco_usd_bevy_scene::UsdVisualProjectionSet),
                CosimUpdateSet::Projection
                    .after(CosimUpdateSet::Scene)
                    .after(UsdSimSet::Projection),
                // Bind only after the native body/joint/wheel surfaces exist.
                CosimUpdateSet::Wiring.after(CosimUpdateSet::Projection),
            ),
        );

        app.add_systems(
            Update,
            settle_binding_epoch
                .after(CosimUpdateSet::Projection)
                // Dynamic bodies are held kinematic while USD joints and the
                // authored initial velocity are admitted.  The sealed epoch is
                // the initial-sample boundary, so it must be decided after that
                // admission system has published the final physics state; otherwise
                // an already-valid Avian wire can capture zero velocity/identity
                // attitude and never revisit the handoff.
                .after(UsdSimSet::ActivateDynamicBodies)
                .before(CosimUpdateSet::Wiring)
                .run_if(|dirty: Res<BindingEpochDirty>| dirty.0),
        );
        app.add_systems(
            Update,
            request_binding_epoch_on_model_change
                .after(CosimUpdateSet::Wiring)
                .run_if(|changed: Query<(), Changed<SimComponent>>| !changed.is_empty()),
        );

        app.add_systems(
            Update,
            (
                // Gated on `any unprocessed cosim prim`: stay dormant
                // after scene-load is complete. Same archetype-check
                // pattern used for `process_usd_sim_prims`.
                process_usd_cosim_prims.run_if(any_unprocessed_usd_cosim),
                // Project authored `lunco:telemetry:*` declarations once the live
                // composed stage is available. This is independent of co-sim model
                // discovery so physical/avian and Modelica channels use one sampler.
                // Reads the class each member's `.mo` declares, so the projector
                // below instantiates what the file says rather than what its path
                // implies. Before it in the chain: a class landing this frame should
                // project this frame.
                lunco_usd_sim_domain::resolve_member_classes,
                bind_sight_lines,
            )
                .chain()
                .in_set(CosimUpdateSet::Scene),
        );
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(
            Update,
            prepare_scene_modelica_sources
                .run_if(
                    bevy::ecs::schedule::common_conditions::on_message::<AssetEvent<UsdStageAsset>>,
                )
                .after(lunco_usd_bevy_scene::UsdSceneSyncSet)
                .before(lunco_usd_bevy_scene::UsdPrimProjectionSet),
        );

        // Python source-load drain runs every Update only when the Python feature
        // is compiled in; the source asset may take multiple frames to load.
        #[cfg(feature = "python")]
        app.add_systems(
            Update,
            dispatch_loaded_python_sources
                .after(process_usd_cosim_prims)
                .before(lunco_usd_sim_domain::resolve_member_classes)
                .in_set(CosimUpdateSet::Scene),
        );

        app.add_systems(
            Update,
            report_python_unavailable.after(CosimUpdateSet::Scene),
        );
        app.add_systems(lunco_core::SceneTeardown, reset_python_unavailable);
        app.add_systems(lunco_core::SceneTeardown, reset_usd_cosim_prim_work);
        app.add_systems(lunco_core::SceneTeardown, reset_modelica_wrap_work);
        app.add_systems(lunco_core::SceneTeardown, reset_wiring_facts_cache);
        app.add_systems(lunco_core::SceneTeardown, initialization::retire);
        app.add_systems(
            lunco_core::SceneTeardown,
            lunco_usd_sim_domain::reset_scene_projection_work,
        );
        app.add_systems(
            lunco_core::SceneTeardown,
            reset_usd_telemetry_projection_index,
        );

        app.add_systems(
            Update,
            lunco_usd_sim_domain::project_domain_islands
                .run_if(lunco_usd_sim_domain::domain_projection_due)
                .in_set(CosimUpdateSet::Projection),
        );
        app.add_systems(
            Update,
            lunco_usd_sim_domain::poll_domain_projection_tasks
                .after(lunco_usd_sim_domain::project_domain_islands)
                .in_set(CosimUpdateSet::Projection),
        );
        app.add_systems(
            Update,
            lunco_usd_sim_domain::sync_generated_network_documents
                .after(lunco_usd_sim_domain::poll_domain_projection_tasks)
                .run_if(lunco_usd_sim_domain::generated_source_document_sync_due)
                .in_set(CosimUpdateSet::Projection),
        );
        app.add_systems(
            Update,
            lunco_usd_sim_domain::publish_generated_sources
                .after(lunco_usd_sim_domain::sync_generated_network_documents)
                .run_if(lunco_usd_sim_domain::generated_sources_need_publish)
                .in_set(CosimUpdateSet::Projection),
        );

        app.init_schedule(lunco_core_runtime::SimulationCompletions)
            .add_systems(
                lunco_core_runtime::SimulationCompletions,
                (
                    preparations::pump.run_if(preparations::pump_needed),
                    program_models::follow_host,
                    program_models::exchange.run_if(program_models::exchange_needed),
                    program_models::report_running,
                    validate_usd_modelica_port_contracts,
                    sync::sync_modelica_outputs,
                    interfaces::receive_interfaces
                        .run_if(interfaces::interface_completion_needed)
                        .run_if(not(wiring_due)),
                    initialization::complete
                        .run_if(initialization::completion_needed)
                        .run_if(not(resource_exists::<SceneLoadInFlight>))
                        .run_if(not(wiring_due)),
                )
                    .chain()
                    .after(lunco_core::RuntimeCycleSet::Lifecycle),
            );

        // Wiring is derived from native `connectionPaths`: rebuilds the
        // `SimConnection` set whenever prims spawn/despawn (structural) or a
        // `connectionPaths` edit is drained (`UsdWiringDirty`); dormant otherwise.
        // Register the stages separately because `run_if` turns a system into a
        // schedule config and cannot participate in this Bevy version's chained
        // system tuple. The explicit dependencies retain the same ownership order
        // without relying on tuple arity or a second compatibility path.
        // Keep the deferred flushes inside the wiring transaction. Bevy 0.19's
        // native `chain` configuration inserts the required synchronization after
        // each command-producing stage. Registering an explicit `ApplyDeferred`
        // system here is incorrect: the schedule also inserts automatic flush
        // points for other ordered command systems, and the type-based system set
        // then becomes ambiguous during schedule initialization (most visibly in
        // offscreen recording startup).
        //
        // Parameters: the authored constants the wiring pass gathered off the
        // unconnected `inputs:` ports, pushed into the model once it exists. After
        // the wrap, because it needs the `SimComponent` to write into.
        //
        // Modelica compilation consumes compile-time parameter overrides from the
        // composed USD `inputs:` surface. It therefore belongs after the wiring
        // projection, not alongside source discovery in `Scene`: on a fast local
        // asset load, dispatching earlier compiled with the Modelica declaration's
        // zero default before `UsdInputDefaults` existed on the entity. The model
        // then had a truthful-looking solver but the wrong initial state, and no
        // later runtime input could repair that compile-time initialization value.
        //
        // Python has no compile-time parameter phase and remains in `Scene`; its
        // loaded source only installs the already-published generic interface.
        app.add_systems(
            Update,
            (
                wrap_modelica_into_simcomponent.run_if(any_pending_modelica_wrap),
                rewire_usd_connections.run_if(wiring_due),
                request_modelica_parameter_recompile,
                seed_usd_input_defaults,
                interfaces::invalidate_changed_source_assets
                    .run_if(bevy::ecs::schedule::common_conditions::on_message::<AssetEvent<ModelicaSource>>),
                interfaces::submit_interfaces.run_if(interfaces::interface_submission_needed),
                program_models::prepare.run_if(program_models::preparation_needed),
                initialization::dispatch
                    .run_if(initialization::dispatch_needed)
                    .run_if(not(resource_exists::<SceneLoadInFlight>)),
                dispatch_loaded_modelica_sources
                    .run_if(any_with_component::<PendingModelicaSource>)
                    .run_if(not(resource_exists::<SceneLoadInFlight>)),
                // Run the lifecycle trigger after wrapper/source publication,
                // because those systems may add the runtime surface in this
                // same chain after the domain projection pass has completed.
                // Component observers and scalar USD revisions admit this work;
                // the steady state does not query the entity population.
                collect_telemetry_prim_changes,
                mark_usd_telemetry_projection_index_dirty
                    .run_if(telemetry_projection_index_invalidation_due),
                // The wrapper publishes the generic SimComponent surface and the
                // authored output contract in this same lifecycle transaction.
                // Project authored telemetry only after that publication, so the
                // fixed-step sampler never observes a generated endpoint between
                // its Modelica identity and its public port surface.
                project_usd_telemetry
                    .after(wrap_modelica_into_simcomponent)
                    .after(mark_usd_telemetry_projection_index_dirty)
                    .run_if(telemetry_projection_needed),
            )
                // Publish participant surfaces before resolving their authored
                // connections, then commit wiring before input admission.
                // Native deferred synchronization preserves those boundaries.
                .chain()
                .in_set(CosimUpdateSet::Wiring),
        );
        // §6 opaque guard: once a body is cosim-driven, mark it unpredictable after
        // the fresh SimComponent and authored defaults are visible.
        app.add_systems(
            Update,
            tag_cosim_opaque
                .after(seed_usd_input_defaults)
                .in_set(CosimUpdateSet::Wiring),
        );
        // The Modelica worker must know which entities are on the shared causal
        // path before the next FixedUpdate. This is a graph projection, not a
        // per-frame solver heuristic; it stays dormant until topology or endpoint
        // lifecycle changes.
        app.add_systems(
            Update,
            derive_causal_barrier_participants
                .after(CosimUpdateSet::Wiring)
                .run_if(causal_participants_changed),
        );

        app.add_systems(
            FixedUpdate,
            (
                // Script backends consume the input snapshot and publish their
                // output snapshot as one fixed-step transaction. Script outputs
                // are published before the propagation phase, then the backend
                // executes after this tick's propagated inputs. That gives the
                // explicit one-tick causal delay required for a conservative
                // discrete co-simulation exchange and avoids an algebraic
                // same-tick script/physics cycle.
                sync::sync_script_inputs
                    .after(PropagateCosimSet::Propagate)
                    .after(ApplyForcesCosimSet::ApplyForces)
                    .before(lunco_scripting::ScriptingSet),
                sync::sync_script_outputs
                    .before(lunco_scripting::ScriptingSet)
                    .before(PropagateCosimSet::Propagate),
                sync::sync_modelica_inputs
                    .after(ApplyForcesCosimSet::ApplyForces)
                    // Rhai's admitted SetPorts commands belong to this input
                    // snapshot. Copy them after script execution and before
                    // dispatch; an unordered copy can delay them one solver step.
                    .after(lunco_scripting::ScriptingSet),
                // Modelica `when` bridge: edge-detect on fresh outputs, after they sync.
                sync::fire_connected_events
                    .after(lunco_core_runtime::SimTickSet)
                    .after(sync::sync_script_outputs)
                    .after(lunco_scripting::ScriptingSet)
                    .run_if(lunco_time::simulation_is_running),
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_bevy_core::program::ModelicaParameterValue as P;

    fn checked_interface(
        declarations: &[(
            &str,
            Option<lunco_modelica_ast::resolved_interface::ModelicaScalarType>,
            bool,
        )],
    ) -> lunco_modelica_ast::resolved_interface::ResolvedModelicaInterface {
        use lunco_modelica_ast::resolved_interface::*;
        ResolvedModelicaInterface {
            model_name: "HallLines".into(),
            declarations: declarations
                .iter()
                .map(|(name, scalar_type, is_parameter)| {
                    (
                        (*name).to_string(),
                        ModelicaScalarDeclaration {
                            scalar_type: *scalar_type,
                            causality: if *is_parameter {
                                ModelicaCausality::None
                            } else {
                                ModelicaCausality::Input
                            },
                            variability: if *is_parameter {
                                ModelicaVariability::Parameter
                            } else {
                                ModelicaVariability::Continuous
                            },
                            is_parameter: *is_parameter,
                            is_tunable: false,
                            source_edit_error: None,
                            observable: false,
                            description: None,
                            unit: None,
                            display_unit: None,
                            minimum: None,
                            maximum: None,
                        },
                    )
                })
                .collect(),
            input_groups: Vec::new(),
        }
    }

    fn parameters(values: &[(&str, P)]) -> UsdProgramParameters {
        UsdProgramParameters(
            values
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.clone()))
                .collect(),
        )
    }

    #[test]
    fn program_parameters_become_exact_numeric_compiler_bindings() {
        let authored = parameters(&[
            ("binMovers", P::Integer(1)),
            ("cardErrorRate", P::Real(0.02)),
            ("guided", P::Boolean(true)),
        ]);
        assert_eq!(
            authored.bindings().unwrap(),
            vec![
                ("binMovers".to_string(), 1.0),
                ("cardErrorRate".to_string(), 0.02),
                ("guided".to_string(), 1.0),
            ]
        );
        let text = parameters(&[("label", P::String("x".into()))]);
        assert!(
            text.bindings()
                .unwrap_err()
                .contains("numeric (Integer, Real, Boolean) parameters only")
        );
    }

    #[test]
    fn program_parameters_must_match_the_checked_declarations() {
        use lunco_modelica_ast::resolved_interface::ModelicaScalarType as T;
        let interface = checked_interface(&[
            ("binMovers", Some(T::Integer), true),
            ("cardErrorRate", Some(T::Real), true),
            ("guided", Some(T::Boolean), true),
            ("autoDosing", Some(T::Real), false),
        ]);
        let accepted = parameters(&[
            ("binMovers", P::Integer(1)),
            ("cardErrorRate", P::Real(0.02)),
            ("guided", P::Boolean(false)),
        ]);
        check_program_parameters_against_interface(&accepted, &interface).unwrap();
        // An int is a valid Real modifier, as in Modelica.
        check_program_parameters_against_interface(
            &parameters(&[("cardErrorRate", P::Integer(0))]),
            &interface,
        )
        .unwrap();
        let unknown = check_program_parameters_against_interface(
            &parameters(&[("binMover", P::Integer(1))]),
            &interface,
        )
        .unwrap_err();
        assert!(
            unknown.contains("names no declaration of `HallLines`"),
            "{unknown}"
        );
        let input = check_program_parameters_against_interface(
            &parameters(&[("autoDosing", P::Real(1.0))]),
            &interface,
        )
        .unwrap_err();
        assert!(input.contains("which is not a parameter"), "{input}");
        let real_for_integer = check_program_parameters_against_interface(
            &parameters(&[("binMovers", P::Real(1.0))]),
            &interface,
        )
        .unwrap_err();
        assert!(
            real_for_integer.contains("authored as Real")
                && real_for_integer.contains("Integer (author `int`)"),
            "{real_for_integer}"
        );
        let bool_for_real = check_program_parameters_against_interface(
            &parameters(&[("cardErrorRate", P::Boolean(true))]),
            &interface,
        )
        .unwrap_err();
        assert!(
            bool_for_real.contains("Real (author `double`)"),
            "{bool_for_real}"
        );
    }

    #[test]
    fn only_parameter_edits_on_modelica_programs_are_claimed() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "claims.usda",
            "#usda 1.0\n\
def Scope \"Model\" (prepend apiSchemas = [\"LunCoProgramAPI\"])\n{\n\
    uniform token info:implementationSource = \"sourceAsset\"\n\
    uniform asset info:sourceAsset = @Model.mo@\n\
    int parameters:n = 2\n\
}\n\
def Scope \"Script\" (prepend apiSchemas = [\"LunCoProgramAPI\"])\n{\n\
    uniform token info:implementationSource = \"sourceAsset\"\n\
    uniform asset info:sourceAsset = @task.rhai@\n\
}\n",
        );
        let stage = lunco_usd_bevy_stage::compose::build_stage_with_resolver(&recipe)
            .expect("claims stage")
            .0;
        let view = lunco_usd_bevy_stage::view::StageView::new(&stage);
        let model = SdfPath::new("/Model").unwrap();
        let script = SdfPath::new("/Script").unwrap();
        assert!(claims_program_parameter_edit(&view, &model, "parameters:n"));
        assert!(!claims_program_parameter_edit(&view, &model, "inputs:u"));
        assert!(!claims_program_parameter_edit(
            &view,
            &script,
            "parameters:n"
        ));
    }
    use crate::sync::{
        copy_modelica_input_values, event_rising_edge, modelica_status, parse_event_severity,
    };
    #[derive(Resource, Default)]
    struct WiringRuns(usize);

    fn count_wiring_runs(mut runs: ResMut<WiringRuns>, mut dirty: ResMut<UsdWiringDirty>) {
        runs.0 += 1;
        dirty.0 = false;
    }

    #[test]
    fn wiring_gate_is_dormant_until_a_real_trigger() {
        let mut app = App::new();
        app.init_resource::<UsdWiringDirty>()
            .init_resource::<WiringRuns>();
        install_wiring_invalidation_observers(&mut app);
        app.add_systems(Update, count_wiring_runs.run_if(wiring_due));

        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 0);

        let non_usd_model = app
            .world_mut()
            .spawn(lunco_cosim_core::SimComponent::default())
            .id();
        app.update();
        app.world_mut()
            .entity_mut(non_usd_model)
            .remove::<lunco_cosim_core::SimComponent>();
        app.update();
        assert_eq!(
            app.world().resource::<WiringRuns>().0,
            0,
            "a non-USD SimComponent lifecycle cannot dirty the USD wiring projection"
        );

        let visual_only = app.world_mut().spawn(UsdPrimPath::default()).id();
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 0);

        app.world_mut()
            .entity_mut(visual_only)
            .insert(lunco_port_core::PortSurfaceReady);
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 1);

        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 1);

        app.world_mut()
            .entity_mut(visual_only)
            .insert(lunco_core::GlobalEntityId::from_raw(12));
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 2);

        app.world_mut()
            .entity_mut(visual_only)
            .remove::<lunco_core::GlobalEntityId>();
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 3);

        app.world_mut()
            .entity_mut(visual_only)
            .remove::<lunco_port_core::PortSurfaceReady>();
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 4);

        app.world_mut().resource_mut::<UsdWiringDirty>().0 = true;
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 5);

        let endpoint = app
            .world_mut()
            .spawn((UsdPrimPath::default(), lunco_port_core::PortSurfaceReady))
            .id();
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 6);

        app.world_mut().entity_mut(endpoint).remove::<UsdPrimPath>();
        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 7);

        app.update();
        assert_eq!(app.world().resource::<WiringRuns>().0, 7);
    }

    #[test]
    fn cosim_prim_discovery_tracks_only_unprocessed_lifecycles() {
        let mut app = App::new();
        app.init_resource::<PendingUsdCosimPrimWork>();
        app.world_mut()
            .resource_mut::<PendingUsdCosimPrimWork>()
            .0
            .take_initial_discovery();
        app.add_observer(queue_added_usd_cosim_prim)
            .add_observer(forget_removed_usd_cosim_prim)
            .add_observer(queue_removed_usd_sourced_cosim);

        let unprocessed = app.world_mut().spawn(UsdPrimPath::default()).id();
        assert!(
            app.world()
                .resource::<PendingUsdCosimPrimWork>()
                .0
                .contains(unprocessed)
        );

        let already_sourced = app
            .world_mut()
            .spawn((UsdPrimPath::default(), UsdSourcedCosim))
            .id();
        assert!(
            !app.world()
                .resource::<PendingUsdCosimPrimWork>()
                .0
                .contains(already_sourced)
        );

        app.world_mut()
            .entity_mut(unprocessed)
            .remove::<UsdPrimPath>();
        assert!(
            !app.world()
                .resource::<PendingUsdCosimPrimWork>()
                .0
                .contains(unprocessed)
        );

        app.world_mut()
            .entity_mut(already_sourced)
            .remove::<UsdSourcedCosim>();
        assert!(
            app.world()
                .resource::<PendingUsdCosimPrimWork>()
                .0
                .contains(already_sourced)
        );
    }

    #[test]
    fn modelica_wrap_work_tracks_only_unwrapped_participant_lifecycles() {
        let mut app = App::new();
        app.init_resource::<PendingModelicaWrapWork>();
        app.world_mut()
            .resource_mut::<PendingModelicaWrapWork>()
            .0
            .take_initial_discovery();
        app.add_observer(queue_modelica_wrap_for_new_model)
            .add_observer(queue_modelica_wrap_for_new_cosim_owner)
            .add_observer(queue_modelica_wrap_after_surface_removal)
            .add_observer(forget_removed_modelica_wrap_source)
            .add_observer(forget_removed_modelica_wrap_owner);

        let owner = app.world_mut().spawn(UsdSourcedCosim).id();
        app.world_mut()
            .entity_mut(owner)
            .insert(ModelicaModel::default());
        assert!(
            app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .contains(owner)
        );

        let model_first = app.world_mut().spawn(ModelicaModel::default()).id();
        app.world_mut()
            .entity_mut(model_first)
            .insert(UsdSourcedCosim);
        assert!(
            app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .contains(model_first)
        );

        let already_wrapped = app
            .world_mut()
            .spawn((
                UsdSourcedCosim,
                ModelicaModel::default(),
                SimComponent::default(),
            ))
            .id();
        assert!(
            !app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .contains(already_wrapped)
        );

        app.world_mut()
            .entity_mut(already_wrapped)
            .remove::<SimComponent>();
        assert!(
            app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .contains(already_wrapped)
        );

        app.world_mut()
            .entity_mut(already_wrapped)
            .remove::<ModelicaModel>();
        assert!(
            !app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .contains(already_wrapped)
        );

        app.world_mut()
            .entity_mut(owner)
            .remove::<UsdSourcedCosim>();
        assert!(
            !app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .contains(owner)
        );
    }

    #[test]
    fn modelica_wrapper_bootstraps_existing_and_queues_new_participants() {
        let mut app = App::new();
        app.init_resource::<PendingModelicaWrapWork>()
            .add_observer(queue_modelica_wrap_for_new_model)
            .add_observer(queue_modelica_wrap_for_new_cosim_owner)
            .add_observer(queue_modelica_wrap_after_surface_removal)
            .add_observer(forget_removed_modelica_wrap_source)
            .add_observer(forget_removed_modelica_wrap_owner)
            .add_systems(
                Update,
                wrap_modelica_into_simcomponent.run_if(any_pending_modelica_wrap),
            );

        let preexisting = app
            .world_mut()
            .spawn((UsdSourcedCosim, ModelicaModel::default()))
            .id();
        app.update();
        assert!(app.world().get::<SimComponent>(preexisting).is_some());

        let arriving = app.world_mut().spawn(UsdSourcedCosim).id();
        app.world_mut()
            .entity_mut(arriving)
            .insert(ModelicaModel::default());
        app.update();
        assert!(app.world().get::<SimComponent>(arriving).is_some());
    }

    #[test]
    fn scene_teardown_retires_cosim_prim_discovery_work() {
        let mut app = App::new();
        let mut pending = PendingUsdCosimPrimWork::default();
        pending.0.queue(Entity::from_bits(1));
        app.insert_resource(pending)
            .add_systems(lunco_core::SceneTeardown, reset_usd_cosim_prim_work);

        app.world_mut().run_schedule(lunco_core::SceneTeardown);

        let pending = app.world().resource::<PendingUsdCosimPrimWork>();
        assert!(!pending.0.has_work());
    }

    #[test]
    fn scene_teardown_retires_modelica_wrapper_work() {
        let mut app = App::new();
        let mut pending = PendingModelicaWrapWork::default();
        pending.0.queue(Entity::from_bits(1));
        app.insert_resource(pending)
            .add_systems(lunco_core::SceneTeardown, reset_modelica_wrap_work);

        app.world_mut().run_schedule(lunco_core::SceneTeardown);

        assert!(
            !app.world()
                .resource::<PendingModelicaWrapWork>()
                .0
                .has_work()
        );
    }

    #[derive(Resource, Default)]
    struct TelemetryProjectionRuns(usize);

    fn count_telemetry_projection_runs(mut runs: ResMut<TelemetryProjectionRuns>) {
        runs.0 += 1;
    }

    #[test]
    fn telemetry_projection_gate_closes_after_scene_projection() {
        let mut app = App::new();
        app.init_resource::<UsdTelemetryProjectionIndex>()
            .init_resource::<TelemetryProjectionRuns>()
            .add_observer(invalidate_usd_telemetry_projection_index_on_insert::<UsdPrimPath>)
            .add_observer(invalidate_usd_telemetry_projection_index_on_remove::<UsdPrimPath>)
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_insert::<
                    lunco_port_core::PortSurfaceReady,
                >,
            )
            .add_observer(
                invalidate_usd_telemetry_projection_index_on_remove::<
                    lunco_port_core::PortSurfaceReady,
                >,
            )
            .add_systems(
                Update,
                (
                    mark_usd_telemetry_projection_index_dirty
                        .run_if(telemetry_projection_index_invalidation_due),
                    count_telemetry_projection_runs.run_if(telemetry_projection_needed),
                )
                    .chain(),
            );

        // Initial dirty state performs one bootstrap projection for entities
        // that existed before the plugin and its observers were installed.
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 1);
        app.world_mut()
            .resource_mut::<UsdTelemetryProjectionIndex>()
            .dirty = false;

        let entity = app.world_mut().spawn(UsdPrimPath::default()).id();
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 2);

        // The production projector clears the dirty bit after rebuilding its
        // indexes. This focused gate test models that ownership edge without
        // pulling in the composed USD stage.
        app.world_mut()
            .resource_mut::<UsdTelemetryProjectionIndex>()
            .dirty = false;

        app.world_mut()
            .resource_mut::<UsdTelemetryProjectionIndex>()
            .processed_entities
            .insert(entity);
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 2);

        app.world_mut().entity_mut(entity).remove::<UsdPrimPath>();
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 3);
        app.world_mut()
            .resource_mut::<UsdTelemetryProjectionIndex>()
            .dirty = false;

        // A body that no prim authored, such as a terrain collision tile.
        let tile = app
            .world_mut()
            .spawn(lunco_port_core::PortSurfaceReady)
            .id();
        app.update();
        app.world_mut().despawn(tile);
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 3);

        // The surface of a prim admits its declaration.
        app.world_mut()
            .spawn((UsdPrimPath::default(), lunco_port_core::PortSurfaceReady));
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 4);
        app.world_mut()
            .resource_mut::<UsdTelemetryProjectionIndex>()
            .dirty = false;
        let measured = app
            .world_mut()
            .query_filtered::<Entity, With<lunco_port_core::PortSurfaceReady>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(measured)
            .remove::<lunco_port_core::PortSurfaceReady>();
        app.update();
        assert_eq!(app.world().resource::<TelemetryProjectionRuns>().0, 5);
    }

    #[test]
    fn telemetry_stage_revision_clears_projection_progress_and_channels() {
        let mut app = App::new();
        app.init_resource::<UsdTelemetryProjectionIndex>()
            .insert_resource(lunco_usd_bevy_scene::UsdStageRevision(1))
            .add_systems(Update, mark_usd_telemetry_projection_index_dirty);
        let declaration = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<UsdTelemetryProjectionIndex>()
            .processed_entities
            .insert(declaration);
        let channel = app.world_mut().spawn(UsdTelemetryChannel).id();

        app.update();

        assert!(app.world().get_entity(declaration).is_ok());
        assert!(
            app.world()
                .resource::<UsdTelemetryProjectionIndex>()
                .processed_entities
                .is_empty()
        );
        assert!(app.world().get_entity(channel).is_err());
        assert!(app.world().resource::<UsdTelemetryProjectionIndex>().dirty);
    }

    #[test]
    fn causal_diagnostics_do_not_exclude_other_models_from_the_shared_clock() {
        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationBarrierParticipants>();
        let mut revision = lunco_cosim_core::BindingRevision::default();
        revision.sealed = true;
        world.insert_resource(revision);

        let coupled = world.spawn(ModelicaModel::default()).id();
        let intermediate = world.spawn_empty().id();
        let telemetry_only = world.spawn(ModelicaModel::default()).id();
        let body = world
            .spawn((
                avian3d::prelude::RigidBody::Dynamic,
                lunco_port_core::CausalStateSink,
            ))
            .id();

        world.spawn((
            SimConnection {
                start_element: coupled,
                end_element: intermediate,
                end_connector: "input".into(),
                ..Default::default()
            },
            ConnectionBinding::Bound,
        ));
        world.spawn((
            SimConnection {
                start_element: intermediate,
                end_element: body,
                end_connector: "force_y".into(),
                ..Default::default()
            },
            ConnectionBinding::Bound,
        ));

        derive_causal_barrier_participants(&mut world);

        let participants = world.resource::<lunco_core_runtime::SimulationBarrierParticipants>();
        assert!(participants.topology_ready);
        assert!(participants.entities.contains(&coupled));
        assert!(!participants.entities.contains(&telemetry_only));
        assert!(participants.requires_barrier(coupled));
        assert!(participants.requires_barrier(telemetry_only));
    }

    #[test]
    fn unresolved_topology_keeps_the_barrier_fail_closed() {
        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationBarrierParticipants>();
        let mut revision = lunco_cosim_core::BindingRevision::default();
        revision.sealed = true;
        world.insert_resource(revision);

        let model = world.spawn(ModelicaModel::default()).id();
        let body = world
            .spawn((
                avian3d::prelude::RigidBody::Dynamic,
                lunco_port_core::CausalStateSink,
            ))
            .id();
        world.spawn((SimConnection {
            start_element: model,
            end_element: body,
            end_connector: "force_y".into(),
            ..Default::default()
        },));

        derive_causal_barrier_participants(&mut world);

        let participants = world.resource::<lunco_core_runtime::SimulationBarrierParticipants>();
        assert!(!participants.topology_ready);
        assert!(participants.requires_barrier(model));
    }

    #[test]
    fn failed_edge_does_not_remove_model_from_the_shared_clock() {
        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationBarrierParticipants>();
        let mut revision = lunco_cosim_core::BindingRevision::default();
        revision.sealed = true;
        world.insert_resource(revision);

        let model = world.spawn(ModelicaModel::default()).id();
        let body = world
            .spawn((
                avian3d::prelude::RigidBody::Dynamic,
                lunco_port_core::CausalStateSink,
            ))
            .id();
        world.spawn((
            SimConnection {
                start_element: model,
                end_element: body,
                end_connector: "force_y".into(),
                ..Default::default()
            },
            ConnectionBinding::Failed,
        ));

        derive_causal_barrier_participants(&mut world);

        let participants = world.resource::<lunco_core_runtime::SimulationBarrierParticipants>();
        assert!(participants.topology_ready);
        assert!(!participants.entities.contains(&model));
        assert!(participants.requires_barrier(model));
    }

    // ── interface published at parse, not at solve ───────────────────
    //
    // The contract that killed the "dangling wire" false positive: a bound
    // model exposes its declared inputs BEFORE the worker has produced any
    // variables, so a wire into it resolves on the first propagation tick.

    #[test]
    fn usd_connection_properties_are_declared_as_scalar_ports() {
        assert_eq!(
            declared_port_name("inputs:target_mount_x.connect", "inputs:"),
            Some("target_mount_x".to_owned())
        );
        assert_eq!(
            declared_port_name("outputs:spacecraft_mount_z", "outputs:"),
            Some("spacecraft_mount_z".to_owned())
        );
        assert_eq!(declared_port_name("physics:mass", "inputs:"), None);
    }

    #[test]
    fn environment_probe_declares_only_its_fixed_outputs_with_units() {
        let outputs = environment_probe_interface();
        assert_eq!(
            outputs
                .names()
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            lunco_cosim_core::ENVIRONMENT_PROBE_BASE_OUTPUTS
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
        );
        let contracts = environment_probe_port_contracts(outputs.names());
        for name in lunco_cosim_core::ENVIRONMENT_PROBE_BASE_OUTPUTS {
            assert!(
                contracts
                    .get(name)
                    .is_some_and(|contract| contract.unit.is_some()),
                "probe output `{name}` declares its unit"
            );
        }
    }

    #[test]
    fn sight_line_outputs_carry_their_schema_units_and_bounds() {
        let names: HashSet<String> = lunco_cosim_core::SIGHT_LINE_OUTPUTS
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let contracts = sight_line_port_contracts(&names);
        let unit = |name: &str| {
            contracts
                .get(name)
                .and_then(|contract| contract.unit.as_ref())
                .map(|unit| unit.id().to_owned())
        };
        assert_eq!(
            unit(lunco_cosim_core::SIGHT_DIRECTION_X_OUTPUT).as_deref(),
            Some("1")
        );
        assert_eq!(
            unit(lunco_cosim_core::SIGHT_RANGE_OUTPUT).as_deref(),
            Some("m")
        );
        assert_eq!(
            unit(lunco_cosim_core::SIGHT_ANGULAR_RADIUS_OUTPUT).as_deref(),
            Some("rad")
        );
        let visibility = contracts
            .get(lunco_cosim_core::SIGHT_VISIBILITY_OUTPUT)
            .expect("visibility contract");
        assert_eq!((visibility.min, visibility.max), (Some(0.0), Some(1.0)));
        assert!(
            contracts
                .get(lunco_cosim_core::SIGHT_DIRECTION_Z_OUTPUT)
                .is_some_and(|contract| contract.frame.is_some()),
            "direction components name the probe mount frame"
        );
    }

    /// A participant awaiting interface and solver preparation.
    fn dispatched_but_unsolved() -> ModelicaModel {
        let mut m = ModelicaModel {
            model_name: "GeneratedNetwork".into(),
            ..default()
        };
        m.inputs.insert("drive_left".into(), 0.0);
        m.inputs.insert("drive_right".into(), 0.0);
        m
    }

    #[test]
    fn generated_wrapper_keeps_its_surface_pending_for_checked_preparation() {
        let contract = UsdModelicaPortContract::new(
            ["drive_left".to_string(), "drive_right".to_string()],
            ["state".to_string(), "member_output".to_string()],
        );
        let mut app = App::new();
        let entity = app
            .world_mut()
            .spawn((UsdSourcedCosim, dispatched_but_unsolved(), contract))
            .id();
        app.init_resource::<PendingModelicaWrapWork>().add_systems(
            Update,
            wrap_modelica_into_simcomponent.run_if(any_pending_modelica_wrap),
        );
        app.update();

        let component = app
            .world()
            .get::<SimComponent>(entity)
            .expect("the wrapper provides the pending participant identity");
        assert_eq!(component.status, SimStatus::Compiling);
        assert!(
            component.outputs.is_empty(),
            "an unsolved wrapper has no numerical output samples"
        );
        assert!(
            app.world()
                .get::<lunco_port_core::PortSurfacePending>(entity)
                .is_some(),
            "publishing a wrapper cannot authorize unresolved declarations"
        );
        assert!(
            app.world()
                .get::<lunco_modelica_runtime::ModelicaResolvedInterface>(entity)
                .is_none(),
            "only checked preparation may publish an interface receipt"
        );
    }

    #[test]
    fn status_tracks_compile_run_pause_and_failure() {
        let mut model = dispatched_but_unsolved();
        assert_eq!(modelica_status(&model), SimStatus::Compiling);
        model.is_compiled = true;
        assert_eq!(modelica_status(&model), SimStatus::Idle);
        model.current_time = 1.0 / lunco_core_runtime::DEFAULT_SIMULATION_HZ;
        assert_eq!(modelica_status(&model), SimStatus::Running);
        model.paused = true;
        assert_eq!(modelica_status(&model), SimStatus::Paused);
        model.last_error = Some("singular system".into());
        assert_eq!(
            modelica_status(&model),
            SimStatus::Error("singular system".into())
        );
    }

    #[test]
    #[cfg(feature = "python")]
    fn failed_python_source_is_terminal_for_binding_readiness() {
        let mut sim = SimComponent {
            model_name: "Python:models/controller.py".into(),
            status: SimStatus::Compiling,
            ..default()
        };

        let error = python_source_load_error("models/controller.py");
        let model_name = sim.model_name.clone();
        mark_python_source_load_failed(&mut sim, &error);

        assert_eq!(model_name, "Python:models/controller.py");
        assert!(error.contains("models/controller.py"));
        assert_eq!(sim.status, SimStatus::Error(error));
        assert!(
            modelica_models_terminal(std::iter::once((None, Some(&sim)))),
            "a source that failed to load must release the binding epoch as a terminal error"
        );
    }

    #[test]
    fn binding_epoch_does_not_treat_unwrapped_compile_as_terminal() {
        let model = ModelicaModel::default();
        assert!(!modelica_models_terminal(std::iter::once((
            Some(&model),
            None
        ))));

        let compiling = SimComponent {
            status: SimStatus::Compiling,
            ..default()
        };
        assert!(!modelica_models_terminal(std::iter::once((
            None,
            Some(&compiling),
        ))));
        assert!(!modelica_models_terminal(std::iter::once((
            Some(&model),
            Some(&compiling),
        ))));

        let compiled = ModelicaModel {
            is_compiled: true,
            ..default()
        };
        assert!(modelica_models_terminal(std::iter::once((
            Some(&compiled),
            Some(&compiling),
        ))));

        let ready = SimComponent {
            status: SimStatus::Idle,
            ..default()
        };
        let ready_model = ModelicaModel {
            is_compiled: true,
            ..default()
        };
        assert!(modelica_models_terminal(std::iter::once((
            Some(&ready_model),
            Some(&ready),
        ))));
        assert!(modelica_models_terminal(std::iter::once((None, None))));
    }

    #[test]
    fn compiled_interface_rejects_usd_port_not_accepted_by_modelica() {
        let contract = UsdModelicaPortContract {
            inputs: ["throttle".to_string(), "typo".to_string()]
                .into_iter()
                .collect(),
            outputs: ["thrust".to_string()].into_iter().collect(),
        };
        let mut model = dispatched_but_unsolved();
        model.compiled_variables =
            std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                ["throttle".to_string()].into_iter().collect(),
                model.compiled_variables.parameters().clone(),
            ));
        let variables =
            ModelicaVariables::from_values([("mass".to_owned(), 1.0)].into_iter().collect())
                .expect("finite admitted observation");

        let error = modelica_port_contract_error(&contract, &model, &variables, None)
            .expect("a USD port the DAE does not expose must fail projection");
        assert!(error.contains("typo"));
        assert!(error.contains("thrust"));
    }

    #[test]
    fn compiled_interface_accepts_matching_usd_ports() {
        let contract = UsdModelicaPortContract {
            inputs: ["throttle".to_string()].into_iter().collect(),
            outputs: ["thrust".to_string()].into_iter().collect(),
        };
        let mut model = dispatched_but_unsolved();
        model.compiled_variables =
            std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                ["throttle".to_string()].into_iter().collect(),
                model.compiled_variables.parameters().clone(),
            ));
        let variables =
            ModelicaVariables::from_values([("thrust".to_owned(), 42.0)].into_iter().collect())
                .expect("finite admitted observation");

        assert_eq!(
            modelica_port_contract_error(&contract, &model, &variables, None),
            None
        );
    }

    #[test]
    fn compiled_interface_accepts_usd_parameter_defaults() {
        let contract = UsdModelicaPortContract {
            inputs: ["filter_time_constant_s".to_string()].into_iter().collect(),
            outputs: BTreeSet::new(),
        };
        let mut model = dispatched_but_unsolved();
        model.compiled_variables =
            std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                model.compiled_variables.inputs().clone(),
                ["filter_time_constant_s".into()].into(),
            ));
        let variables = ModelicaVariables::default();

        assert_eq!(
            modelica_port_contract_error(&contract, &model, &variables, None),
            None
        );
    }

    #[test]
    fn compiled_output_does_not_prove_a_native_input_owner() {
        let contract = UsdModelicaPortContract {
            inputs: ["force_y".to_string()].into_iter().collect(),
            outputs: BTreeSet::new(),
        };
        let mut model = dispatched_but_unsolved();
        model.compiled_variables =
            std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                Default::default(),
                model.compiled_variables.parameters().clone(),
            ));
        let variables =
            ModelicaVariables::from_values([("force_y".to_owned(), 42.0)].into_iter().collect())
                .expect("finite admitted observation");

        assert!(
            modelica_port_contract_error(&contract, &model, &variables, None).is_some(),
            "a same-named Modelica output does not prove a registered native input owner"
        );
    }

    #[test]
    fn physical_sink_inputs_do_not_hide_same_named_modelica_outputs() {
        let mut model = dispatched_but_unsolved();
        model.inputs.insert("guidance_throttle".into(), 0.0);
        model.compiled_variables =
            std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                ["guidance_throttle".into()].into(),
                model.compiled_variables.parameters().clone(),
            ));
        let mut component = SimComponent::default();
        component.inputs.insert("guidance_throttle".into(), 0.75);
        component.inputs.insert("force_y".into(), 0.0);

        assert!(copy_modelica_input_values(&mut model, &component, None));

        assert_eq!(model.inputs.get("guidance_throttle"), Some(&0.75));
        assert!(
            !model.inputs.contains_key("force_y"),
            "a physical sink must remain outside the Modelica input map"
        );
        assert!(
            !copy_modelica_input_values(&mut model, &component, None),
            "unchanged inputs must not be recopied"
        );
    }

    #[test]
    fn stable_modelica_outputs_do_not_dirty_the_shared_component() {
        let mut world = World::new();
        let model = ModelicaModel {
            is_compiled: true,
            current_time: 1.0,
            ..Default::default()
        };
        let variables = ModelicaVariables::from_values(
            [("force_y".to_owned(), 4.0), ("internal".to_owned(), 7.0)]
                .into_iter()
                .collect(),
        )
        .expect("finite admitted observation");
        let component = SimComponent {
            status: SimStatus::Running,
            ..Default::default()
        };
        let entity = world
            .spawn((
                model,
                variables,
                component,
                UsdSourcedCosim,
                DeclaredOutputPorts::new(["force_y".to_owned()].into_iter().collect()),
            ))
            .id();

        world
            .run_system_cached(sync::sync_modelica_outputs)
            .expect("initial output snapshot sync runs");
        assert_eq!(
            world
                .entity(entity)
                .get::<SimComponent>()
                .unwrap()
                .outputs
                .get("force_y"),
            Some(&4.0)
        );
        assert!(
            world
                .entity(entity)
                .get::<SimComponent>()
                .unwrap()
                .outputs
                .get("internal")
                .is_none(),
            "inspection values must not create undeclared public output ports"
        );

        world.clear_trackers();
        world
            .run_system_cached(sync::sync_modelica_outputs)
            .expect("stable output sync system runs");
        assert!(
            !world
                .entity(entity)
                .get_ref::<SimComponent>()
                .expect("shared component remains present")
                .is_changed(),
            "an identical output snapshot must not publish a false change"
        );

        world
            .entity_mut(entity)
            .get_mut::<ModelicaVariables>()
            .expect("variable state remains present")
            .insert_named("force_y".into(), 5.0)
            .expect("finite admitted observation");
        world
            .run_system_cached(sync::sync_modelica_outputs)
            .expect("changed output snapshot sync runs");
        assert!(
            world
                .entity(entity)
                .get_ref::<SimComponent>()
                .expect("shared component remains present")
                .is_changed(),
            "a changed output sample must still publish a change"
        );
        assert_eq!(
            world
                .entity(entity)
                .get::<SimComponent>()
                .unwrap()
                .outputs
                .get("force_y"),
            Some(&5.0)
        );
    }

    #[test]
    fn authored_command_surface_reaches_shared_modelica_input() {
        let mut model = dispatched_but_unsolved();
        model.inputs.insert("throttle".into(), 0.0);
        model.compiled_variables =
            std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                ["throttle".into()].into(),
                model.compiled_variables.parameters().clone(),
            ));
        let component = SimComponent::default();
        let command_surface = lunco_port_core::InputPorts::with_defaults([
            ("throttle".to_string(), 0.75),
            ("heading".to_string(), -0.2),
        ]);

        assert!(copy_modelica_input_values(
            &mut model,
            &component,
            Some(&command_surface)
        ));

        assert_eq!(model.inputs.get("throttle"), Some(&0.75));
        assert!(!model.inputs.contains_key("heading"));
        assert!(
            !copy_modelica_input_values(&mut model, &component, Some(&command_surface)),
            "unchanged authored command values must not be recopied"
        );
    }

    #[test]
    fn connected_event_fires_once_per_rising_edge_and_rearms_by_default() {
        let mut armed = true;
        let mut qualified = 0.0;
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            false,
            0.0,
            1.0
        ));
        assert!(event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            false,
            0.5,
            1.0
        ));
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            false,
            1.0,
            1.0
        ));
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            false,
            0.49,
            1.0
        ));
        assert!(event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            false,
            1.0,
            1.0
        ));
    }

    #[test]
    fn latched_event_ignores_contact_chatter_after_first_rising_edge() {
        let mut armed = true;
        let mut qualified = 0.0;
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            true,
            0.0,
            1.0
        ));
        assert!(event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            true,
            0.5,
            1.0
        ));
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            true,
            0.49,
            1.0
        ));
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.0,
            true,
            1.0,
            1.0
        ));
    }

    #[test]
    fn event_qualification_requires_contiguous_active_time() {
        let mut armed = true;
        let mut qualified = 0.0;
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.5,
            true,
            1.0,
            0.2
        ));
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.5,
            true,
            0.0,
            0.2
        ));
        assert_eq!(qualified, 0.0);
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.5,
            true,
            1.0,
            0.2
        ));
        assert!(!event_rising_edge(
            &mut armed,
            &mut qualified,
            0.5,
            true,
            1.0,
            0.2
        ));
        assert!(event_rising_edge(
            &mut armed,
            &mut qualified,
            0.5,
            true,
            1.0,
            0.1
        ));
    }

    #[test]
    fn event_severity_rejects_unknown_tokens() {
        assert_eq!(parse_event_severity("not-a-severity"), None);
        assert_eq!(
            parse_event_severity("critical"),
            Some(lunco_telemetry_core::Severity::Critical)
        );
    }
}
