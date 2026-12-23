//! Runtime projection for the generic exposure registry.
//!
//! This module has no HTML, egui, or Flair dependency. It resolves generic
//! runtime state and authored telemetry, then publishes named capability
//! snapshots through [`lunco_exposure_core::EngineExposures`]. Any consumer can
//! read that snapshot: runtime HTML, egui, API, telemetry, or a remote client.
//! Domain values and transformations remain in their authored owners.
//!
//! Continuous sources are invalidated by Bevy change ticks and coalesced to the
//! bounded real-time exposure cadence. Unchanged snapshots do not repeat the
//! expensive resolution work; simulation pause does not pause UI refresh.

use avian3d::prelude::{AngularVelocity, ComputedCenterOfMass, LinearVelocity, Rotation};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_celestial::CelestialBody;
use lunco_celestial_spatial_core::LinkState;
use lunco_celestial_spatial_core::OrbitalViewPin;
use lunco_control_core::ControlLink;
use lunco_core::GlobalEntityId;
use lunco_core::SceneMountState;
use lunco_core::{AppSceneExt, SceneResource};
use lunco_core_runtime::{
    ApplicationCadence, EngineHealthSnapshot, ModelicaHealthSnapshot, PhysicsHealthSnapshot,
};
use lunco_cosim_core::{SimComponent, SimStatus};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment, TheLocalEmbodiment};
use lunco_exposure_core::{
    EXPOSURE_UPDATE_HZ, EngineExposures, ExposureRefresh, ExposureSurface, ExposureValue,
};
use lunco_hooks::HookValue;
use lunco_mobility::WheelRaycast;
use lunco_port_core::{InputPorts, ScalarPortMap};
use lunco_scene_selection::SelectedEntities;
use lunco_signal::{SignalRef, SignalRegistry, SignalType};
use lunco_usd_bevy_scene::prim_index::{UsdPrimIndex, UsdPrimIndexPlugin};
use lunco_usd_bevy_scene::scene_root_ancestor;
use lunco_usd_bevy_stage::read::UsdReadObject;
use lunco_usd_bevy_stage::{UsdStageAsset, canonical::CanonicalStages};
use openusd::sdf::Path as SdfPath;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

mod chart_feeds;
mod policy_projection;
mod port_readouts;
use policy_projection::{
    InputIdentity, ProjectionInput, RuntimeExposurePreparation, begin_preparation, on_twin_closed,
    refresh_camera_exposure, submit_preparation,
};

/// Registers the renderer-independent runtime exposure projection.
///
/// The application owns composition policy, while this crate owns the one
/// production projection from authoritative ECS/domain state to the shared
/// [`lunco_exposure_core::EngineExposures`] registry. Keeping that projection
/// behind a plugin prevents the application composition root from recompiling
/// when exposure logic changes and keeps the headless server on the same path.
///
/// It includes [`PresentationExposuresPlugin`], which publishes the
/// presentation facts (`engine-health`, `camera-status`) unless the World
/// carries [`PresentationExposuresDelegated`]: a host that presents in a
/// separate World marks its simulation with it and installs
/// [`PresentationExposuresPlugin`] in the presenting World.
pub struct RuntimeExposuresPlugin;

impl Plugin for RuntimeExposuresPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_embodiment_core::roles::EmbodimentCorePlugin>() {
            app.add_plugins(lunco_embodiment_core::roles::EmbodimentCorePlugin);
        }
        if !app.is_plugin_added::<UsdPrimIndexPlugin>() {
            app.add_plugins(UsdPrimIndexPlugin);
        }
        if !app.is_plugin_added::<ExposurePreparationPlugin>() {
            app.add_plugins(ExposurePreparationPlugin);
        }
        if !app.is_plugin_added::<PresentationExposuresPlugin>() {
            app.add_plugins(PresentationExposuresPlugin);
        }
        app.init_resource::<lunco_exposure_core::PortReadouts>()
            .add_systems(Update, port_readouts::publish_port_readouts)
            .init_resource::<lunco_exposure_core::ChartFeeds>()
            .add_systems(Update, chart_feeds::feed_charts)
            .add_observer(chart_feeds::record_chart_markers);
        app.add_message::<lunco_usd_bevy_scene::UsdSceneChangeBatch>();
        app.add_systems(
            Update,
            (
                mark_exposure_dirty,
                collect_surface_id_changes,
                publish_exposure.run_if(exposure_publish_due),
            )
                .chain()
                .in_set(ExposurePreparationSet::Produce),
        )
        .add_systems(
            PostUpdate,
            publish_application_cadence_exposure.in_set(lunco_core::RuntimeCycleSet::Presentation),
        );
    }
}

/// Marks a simulation World whose presentation facts are published by a
/// separate presentation World; this World's presentation producers stand
/// down while it is present.
#[derive(Resource, Debug, Default)]
pub struct PresentationExposuresDelegated;

/// Publishes the facts of the World that presents frames: its own frame
/// health, with the physics and Modelica health it holds, as `engine-health`,
/// and its viewport camera selection as `camera-status`.
pub struct PresentationExposuresPlugin;

impl Plugin for PresentationExposuresPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<ExposurePreparationPlugin>() {
            app.add_plugins(ExposurePreparationPlugin);
        }
        app.add_systems(
            Startup,
            publish_initial_camera_exposure.run_if(presents_here),
        )
        .add_observer(on_camera_selection_status_changed)
        .add_systems(
            Update,
            refresh_camera_exposure
                .run_if(presents_here)
                .in_set(ExposurePreparationSet::Produce),
        )
        .add_systems(
            PostUpdate,
            publish_engine_health_exposure
                .run_if(presents_here)
                .after(lunco_core_runtime::health::publish_engine_health)
                .in_set(lunco_core::RuntimeCycleSet::Presentation),
        );
    }
}

/// Whether this World publishes its own presentation facts.
fn presents_here(delegated: Option<Res<PresentationExposuresDelegated>>) -> bool {
    delegated.is_none()
}

/// Phases of one exposure preparation cycle: collect finished policy work,
/// let producers queue inputs, then submit the coalesced inputs.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ExposurePreparationSet {
    Collect,
    Produce,
    Submit,
}

/// The exposure registry and its bounded policy-preparation pipeline, shared
/// by every exposure producer in a World.
struct ExposurePreparationPlugin;

impl Plugin for ExposurePreparationPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
            app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
        }
        install_exposure_state(app);
        app.configure_sets(
            Update,
            (
                ExposurePreparationSet::Collect,
                ExposurePreparationSet::Produce,
                ExposurePreparationSet::Submit,
            )
                .chain()
                .in_set(lunco_core::RuntimeCycleSet::Ui),
        )
        .add_observer(on_twin_closed)
        .add_systems(
            lunco_core::SceneTeardown,
            retire_runtime_exposure_preparation,
        )
        .add_systems(
            Update,
            (
                begin_preparation.in_set(ExposurePreparationSet::Collect),
                submit_preparation.in_set(ExposurePreparationSet::Submit),
            ),
        );
    }
}

fn install_exposure_state(app: &mut App) {
    app.init_scene_resource::<EngineExposures>()
        .init_scene_resource::<ExposureRefresh>()
        .init_scene_resource::<RuntimeExposurePreparation>()
        .init_scene_resource::<RuntimeSurfaceRootCache>()
        .init_scene_resource::<SeminarExposureTrace>();
}

/// Publish engine health through the same generic retained exposure boundary
/// used by authored HUDs and remote presentation clients.
///
/// The status-bar performance widget is only one consumer. Twin-authored HUI,
/// egui panels, API queries, and recorders can bind to the `engine-health`
/// namespace without adding another diagnostics reader or a product-specific
/// HUD bridge. Missing measurements stay absent; no fake zero is exposed.
fn publish_engine_health_exposure(
    engine: Res<EngineHealthSnapshot>,
    physics: Option<Res<PhysicsHealthSnapshot>>,
    modelica: Option<Res<ModelicaHealthSnapshot>>,
    mut exposures: ResMut<EngineExposures>,
) {
    if !engine.is_changed()
        && !physics.as_ref().is_some_and(|sample| sample.is_changed())
        && !modelica.as_ref().is_some_and(|sample| sample.is_changed())
    {
        return;
    }

    exposures.retain_across_scenes("engine-health");
    let mut surface = exposures.writer("engine-health");
    surface.clear_properties();
    if let Some(fps) = engine.fps {
        surface.property("fps", fps);
    }
    if let Some(frame_time_ms) = engine.frame_time_ms {
        surface.property("frame_time_ms", frame_time_ms);
    }
    if let Some(raw_frame_time_ms) = engine.raw_frame_time_ms {
        surface.property("frame_time_raw_ms", raw_frame_time_ms);
    }
    // Unmeasurable memory stays absent, never 0.
    if let Some(gib) = engine.process_memory_gib {
        surface.property("process_memory_gib", gib);
    }
    if let Some(gib) = engine.gpu_memory_gib {
        surface.property("gpu_memory_gib", gib);
    }
    let physics_available = physics
        .as_ref()
        .is_some_and(|sample| sample.step_time_ms.is_some());
    if let Some(physics) = &physics {
        if let Some(step_time_ms) = physics.step_time_ms {
            surface.property("physics_step_ms", step_time_ms);
            surface.property("physics_step_number", physics.step_number as f64);
        }
        if let Some(fps) = physics.fps {
            surface.property("physics_fps", fps);
        }
        surface.property("physics_revision", physics.revision.to_string());
    }
    let modelica_available = modelica.as_ref().is_some_and(|sample| sample.fps.is_some());
    if let Some(modelica) = modelica {
        if let Some(fps) = modelica.fps {
            surface.property("modelica_fps", fps);
        }
        if let Some(ms) = modelica.worker_ms_per_physics_step {
            surface.property("modelica_worker_ms_per_physics_step", ms);
        }
        if let Some(steps) = modelica.sample_physics_steps {
            surface.property("modelica_sample_physics_steps", steps.to_string());
        }
        if let Some(ms) = modelica.worker_step_ms {
            surface.property("modelica_worker_step_ms", ms);
        }
        if let Some(seconds) = modelica.sample_wall_secs {
            surface.property("modelica_sample_wall_secs", seconds);
        }
        surface.property("modelica_participants", modelica.participants.to_string());
    }
    // Revisions are diagnostic identity, not measurements. Keep them typed as
    // strings so a large u64 can never be narrowed through a presentation
    // value just to make it fit a numeric HUD property.
    surface.property("engine_revision", engine.revision.to_string());
    surface.visible(
        engine.fps.is_some()
            || engine.frame_time_ms.is_some()
            || physics_available
            || modelica_available,
    );
}

/// Publish command and REPL timing through the same generic application
/// namespace as other presentation-ready facts. The two clocks are kept
/// separate: command admission/dispatch is not script evaluation, and neither
/// is allowed to borrow simulation time.
fn publish_application_cadence_exposure(
    cadence: Option<Res<ApplicationCadence>>,
    mut exposures: ResMut<EngineExposures>,
) {
    let Some(cadence) = cadence else {
        return;
    };
    if !cadence.is_changed() {
        return;
    }

    exposures.retain_across_scenes("application-cadence");
    let mut surface = exposures.writer("application-cadence");
    surface.clear_properties();
    surface.property("command_sequence", cadence.command.sequence.to_string());
    surface.property("command_elapsed_s", cadence.command.elapsed_secs);
    surface.property("repl_sequence", cadence.repl.sequence.to_string());
    surface.property("repl_elapsed_s", cadence.repl.elapsed_secs);
    if let Some(interval) = cadence.command.interval_secs {
        surface.property("command_interval_ms", interval * 1000.0);
    }
    if let Some(rate) = cadence.command.rate_hz {
        surface.property("command_rate_hz", rate);
    }
    if let Some(interval) = cadence.repl.interval_secs {
        surface.property("repl_interval_ms", interval * 1000.0);
    }
    if let Some(rate) = cadence.repl.rate_hz {
        surface.property("repl_rate_hz", rate);
    }
    surface.visible(cadence.command.sequence > 0 || cadence.repl.sequence > 0);
}

const LUNAR_MAP_SETTING_KEY: &str = "ui.lunar_map";
lunco_twin::declare_twin_setting! {
    key: LUNAR_MAP_SETTING_KEY,
    kind: Bool,
    owner: "lunco-luncosim-exposures",
    description: "Publish the lunar map surface.",
}
const RUNTIME_UI_SURFACE_HOOK: &str = "runtime.ui.surface";

fn runtime_ui_execution_context(time: &Time<Real>) -> lunco_core::RuntimeExecutionContext {
    lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::application(
            lunco_core::RuntimeCycle::Ui,
        )),
        phase: lunco_core::RuntimePhase::Preparation,
        clock: lunco_core::RuntimeClock::Application,
        time_seconds: Some(time.elapsed_secs_f64()),
        delta_seconds: Some(time.delta_secs_f64()),
        sequence: None,
        producer: None,
    }
}

fn presentation_execution_context(
    time: &Time<Real>,
    phase: lunco_core::RuntimePhase,
) -> lunco_core::RuntimeExecutionContext {
    lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::application(
            lunco_core::RuntimeCycle::Presentation,
        )),
        phase,
        clock: lunco_core::RuntimeClock::Presentation,
        time_seconds: Some(time.elapsed_secs_f64()),
        delta_seconds: Some(time.delta_secs_f64()),
        sequence: None,
        producer: None,
    }
}

lunco_hooks::declare_hook! {
    id: RUNTIME_UI_SURFACE_HOOK,
    owner: "lunco-luncosim-exposures",
    description: "Project one fact snapshot to an atomic surface: boolean visible and typed properties map.",
    signature: [facts: Map],
    output: Map,
    deterministic: false,
    required: false,
    installable: true,
}

/// Convert a complete policy view model; invalid leaves fail the transaction.
fn hook_value_to_exposure(
    value: HookValue,
    surface_id: &str,
    property: &str,
) -> Result<ExposureValue, String> {
    match value {
        HookValue::Unit => Ok(ExposureValue::Text(String::new())),
        HookValue::Str(value) => Ok(ExposureValue::Text(value)),
        HookValue::Bool(value) => Ok(ExposureValue::Bool(value)),
        HookValue::Int(value) => {
            let number = value as f64;
            if number as i128 != value as i128 {
                return Err(format!(
                    "surface {surface_id} property {property} exceeds exact f64 integer range"
                ));
            }
            Ok(ExposureValue::Number(number))
        }
        HookValue::UInt(value) => {
            let number = value as f64;
            if number as u128 != value as u128 {
                return Err(format!(
                    "surface {surface_id} property {property} exceeds exact f64 integer range"
                ));
            }
            Ok(ExposureValue::Number(number))
        }
        HookValue::Float(value) if value.is_finite() => Ok(ExposureValue::Number(value)),
        HookValue::Float(_) => Err(format!(
            "surface {surface_id} property {property} is non-finite"
        )),
        HookValue::Bytes(_) => Err(format!(
            "surface {surface_id} property {property} is binary"
        )),
        HookValue::Array(values) => values
            .into_iter()
            .map(|value| hook_value_to_exposure(value, surface_id, property))
            .collect::<Result<Vec<_>, _>>()
            .map(ExposureValue::Array),
        HookValue::Map(values) => values
            .into_iter()
            .map(|(key, value)| {
                hook_value_to_exposure(value, surface_id, property).map(|value| (key, value))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(ExposureValue::Map),
    }
}

/// Coordinates share the site/body-fixed resolver used by navigation and maps.
/// A missing frame in a site scene remains unavailable, never world metres.
fn surface_coordinate_facts(
    root: Option<Entity>,
    query: &lunco_celestial_spatial_core::SurfacePoseQuery,
) -> HookValue {
    match query.site_count() {
        0 => HookValue::map([("system", HookValue::str("world"))]),
        1 => root.and_then(|entity| query.get(entity)).map_or_else(
            || HookValue::Unit,
            |pose| {
                HookValue::map([
                    ("system", HookValue::str("IAU/WGCCRE")),
                    ("body", HookValue::Int(i64::from(pose.body))),
                    ("latitude_deg", HookValue::Float(pose.geodetic.lat_deg)),
                    ("longitude_deg", HookValue::Float(pose.geodetic.lon_deg)),
                    ("height_m", HookValue::Float(pose.geodetic.height_m)),
                ])
            },
        ),
        _ => HookValue::Unit,
    }
}

fn runtime_ui_facts(
    surface_id: &str,
    root: Option<Entity>,
    subject: Option<GlobalEntityId>,
    control_owner: &str,
    control_claimed: bool,
    visibility_mode: &str,
    authored_programs: &[AuthoredRuntimeProgram],
    public_output_names: &mut HashMap<Entity, Option<Arc<HashSet<String>>>>,
    participant_ids: &[Entity],
    participant_snapshots: &mut HashMap<Entity, (u32, Arc<ParticipantFacts>)>,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&lunco_core::CatalogEntryId>,
    q_gid: &Query<&GlobalEntityId>,
    q_sim: &Query<(Entity, Ref<SimComponent>)>,
    q_paused: &Query<&lunco_core::SimulationObjectPaused>,
    q_inputs: &Query<&InputPorts>,
    q_parents: &Query<&ChildOf>,
    q_vel: &Query<&LinearVelocity>,
    q_angvel: &Query<&AngularVelocity>,
    q_rotation: &Query<&Rotation>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
    q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
    telemetry: &[PublicTelemetryValue],
    surface_pose: &lunco_celestial_spatial_core::SurfacePoseQuery,
    progress: Option<&lunco_core_runtime::SimulationProgress>,
) -> ProjectionFacts {
    let label = root
        .map(|root| {
            lunco_core::entity_display_name(
                q_name.get(root).ok(),
                q_callsign.get(root).ok(),
                q_catalog_id.get(root).ok(),
            )
        })
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| "selected".to_owned());

    let root_path = root
        .and_then(|root| q_paths.get(root).ok())
        .map(|(_, path)| path.path.clone());
    let programs = runtime_program_facts(authored_programs, q_sim);
    // A generic subject may expose command inputs through the map-backed
    // `InputPorts` surface, a simulation participant's `SimComponent`, or
    // both. Present one merged typed input fact to Rhai so a policy does not
    // have to know which backend owns a declared input. The simulation
    // participant wins on a duplicate name because it is the backend that
    // consumes the value during its continuous step.
    let mut input_values = root
        .and_then(|entity| q_inputs.get(entity).ok())
        .map(|ports| ports.values.clone())
        .unwrap_or_default();
    if let Some(entity) = root {
        if let Ok((_, sim)) = q_sim.get(entity) {
            input_values.extend(
                sim.inputs
                    .iter()
                    .map(|(name, value)| (name.to_string(), *value)),
            );
        }
    }
    let inputs = scalar_hook_map(&input_values);

    let status = root
        .and_then(|root| q_sim.get(root).ok())
        .map(|(_, sim)| sim_status_facts(&sim.status))
        .unwrap_or_else(|| ("unavailable".to_owned(), None));

    let position = root
        .and_then(|root| {
            lunco_spatial::coords::world_position(root, q_parents, q_grids, q_spatial).ok()
        })
        .map(|position| {
            HookValue::Array(
                [position.0.x, position.0.y, position.0.z]
                    .into_iter()
                    .map(|value| HookValue::Float(f64::from(value)))
                    .collect(),
            )
        })
        .unwrap_or_else(|| HookValue::Array(Vec::new()));
    let velocity = root
        .and_then(|root| q_vel.get(root).ok())
        .map(|velocity| {
            HookValue::Array(
                [velocity.0.x, velocity.0.y, velocity.0.z]
                    .into_iter()
                    .map(|value| HookValue::Float(f64::from(value)))
                    .collect(),
            )
        })
        .unwrap_or_else(|| HookValue::Array(Vec::new()));
    let angular_velocity = root
        .and_then(|root| q_angvel.get(root).ok())
        .map(|velocity| {
            HookValue::Array(
                [velocity.0.x, velocity.0.y, velocity.0.z]
                    .into_iter()
                    .map(|value| HookValue::Float(f64::from(value)))
                    .collect(),
            )
        })
        .unwrap_or_else(|| HookValue::Array(Vec::new()));
    let rotation = root
        .and_then(|root| q_rotation.get(root).ok())
        .map(|rotation| {
            HookValue::Array(
                [rotation.0.x, rotation.0.y, rotation.0.z, rotation.0.w]
                    .into_iter()
                    .map(|value| HookValue::Float(f64::from(value)))
                    .collect(),
            )
        })
        .unwrap_or_else(|| HookValue::Array(Vec::new()));

    let mut participants = Vec::with_capacity(participant_ids.len());
    for &entity in participant_ids {
        let Ok((_, sim)) = q_sim.get(entity) else {
            continue;
        };
        let tick = sim.last_changed().get();
        if let Some((cached_tick, cached)) = participant_snapshots.get(&entity) {
            if *cached_tick == tick && !sim.is_changed() {
                participants.push(Arc::clone(cached));
                continue;
            }
        }
        let path = q_paths
            .get(entity)
            .map(|(_, path)| path.path.clone())
            .unwrap_or_default();
        let public_names = cached_public_output_names(public_output_names, entity, || {
            authored_output_names(entity, q_paths, stages, canonical)
        });
        let outputs = OutputSamples::capture(&sim.outputs, public_names);
        let (status, error) = sim_status_facts(&sim.status);
        let gid = q_gid
            .get(entity)
            .ok()
            .map(|gid| HookValue::Int(gid.get() as i64))
            .unwrap_or(HookValue::Unit);
        let facts = Arc::new(ParticipantFacts {
            fields: [
                ("entity_gid", gid),
                ("path", HookValue::str(path)),
                ("model", HookValue::str(sim.model_name.clone())),
                ("error", error.map_or(HookValue::Unit, HookValue::str)),
                ("inputs", scalar_hook_map(&sim.inputs)),
            ],
            status,
            outputs,
        });
        participant_snapshots.insert(entity, (tick, Arc::clone(&facts)));
        participants.push(facts);
    }

    let telemetry = telemetry
        .iter()
        .map(|value| {
            HookValue::map([
                ("label", HookValue::str(value.label.clone())),
                ("value", HookValue::Float(value.value)),
                (
                    "unit",
                    value
                        .unit
                        .as_ref()
                        .map_or(HookValue::Unit, |unit| HookValue::str(unit.clone())),
                ),
            ])
        })
        .collect();

    ProjectionFacts::Runtime {
        fields: vec![
            ("surface_id", HookValue::str(surface_id)),
            (
                "subject_gid",
                subject
                    .map(|gid| HookValue::Int(gid.get() as i64))
                    .unwrap_or(HookValue::Unit),
            ),
            ("control_owner", HookValue::str(control_owner)),
            ("control_claimed", HookValue::Bool(control_claimed)),
            ("visibility_mode", HookValue::str(visibility_mode)),
            ("available", HookValue::Bool(root.is_some())),
            ("label", HookValue::str(label)),
            (
                "scope",
                root_path
                    .map(HookValue::str)
                    .unwrap_or_else(|| HookValue::str("")),
            ),
            ("status", HookValue::str(status.0)),
            ("error", status.1.map_or(HookValue::Unit, HookValue::str)),
            ("position", position),
            ("coordinates", surface_coordinate_facts(root, surface_pose)),
            ("velocity", velocity),
            ("angular_velocity", angular_velocity),
            ("rotation", rotation),
            ("telemetry", HookValue::Array(telemetry)),
            ("simulation_progress", simulation_progress_facts(progress)),
            (
                "pause",
                root.and_then(|entity| q_paused.get(entity).ok()).map_or(
                    HookValue::Unit,
                    |pause| {
                        HookValue::map([
                            ("condition", HookValue::str(pause.condition.clone())),
                            ("detail", HookValue::str(pause.detail.clone())),
                        ])
                    },
                ),
            ),
        ],
        participants,
        programs,
        inputs,
    }
}

/// Project cached authored program metadata together with the program's live
/// simulation status. USD reads happen only when the active-stage revision
/// refreshes the owning runtime-surface cache.
fn runtime_program_facts(
    authored_programs: &[AuthoredRuntimeProgram],
    q_sim: &Query<(Entity, Ref<SimComponent>)>,
) -> Vec<HookValue> {
    authored_programs
        .iter()
        .map(|program| {
            let status = program
                .entity
                .and_then(|entity| q_sim.get(entity).ok())
                .map(|(_, sim)| sim_status_facts(&sim.status).0)
                .unwrap_or_else(|| "authored".to_owned());
            HookValue::map([
                ("path", HookValue::str(program.path.clone())),
                (
                    "implementation_source",
                    HookValue::str(program.implementation_source.clone()),
                ),
                ("source", HookValue::str(program.source.clone())),
                ("status", HookValue::str(status)),
            ])
        })
        .collect()
}

#[derive(Clone, PartialEq)]
struct OutputSamples {
    samples: lunco_port_core::ports::PortSampleSnapshot<f64>,
    public_names: Option<Arc<HashSet<String>>>,
}

impl OutputSamples {
    fn capture(outputs: &ScalarPortMap, public_names: Option<Arc<HashSet<String>>>) -> Self {
        Self {
            samples: outputs.snapshot_samples(),
            public_names,
        }
    }

    fn hook_maps(&self) -> (HookValue, HookValue) {
        let samples = self.samples.iter();
        let mut all = Vec::with_capacity(samples.len());
        let mut public = Vec::new();
        for (name, value) in samples {
            if self
                .public_names
                .as_ref()
                .is_some_and(|names| names.contains(name))
            {
                public.push((name.to_string(), HookValue::Float(*value)));
            }
            all.push((name.to_string(), HookValue::Float(*value)));
        }
        (HookValue::Map(all), HookValue::Map(public))
    }
}

#[derive(Clone, PartialEq)]
struct ParticipantFacts {
    fields: [(&'static str, HookValue); 5],
    status: String,
    outputs: OutputSamples,
}

impl ParticipantFacts {
    fn hook_value(&self) -> HookValue {
        let (outputs, public_outputs) = self.outputs.hook_maps();
        HookValue::map(self.fields.iter().cloned().chain([
            ("status", HookValue::str(self.status.clone())),
            ("outputs", outputs),
            ("public_outputs", public_outputs),
        ]))
    }
}

/// Facts retained across bounded worker admission. Participant output names are
/// expanded into the hook ABI only while invoking the presentation policy.
#[derive(Clone, PartialEq)]
enum ProjectionFacts {
    Ready(HookValue),
    Runtime {
        fields: Vec<(&'static str, HookValue)>,
        participants: Vec<Arc<ParticipantFacts>>,
        programs: Vec<HookValue>,
        inputs: HookValue,
    },
}

impl ProjectionFacts {
    fn hook_value(&self) -> std::borrow::Cow<'_, HookValue> {
        match self {
            Self::Ready(value) => std::borrow::Cow::Borrowed(value),
            Self::Runtime {
                fields,
                participants,
                programs,
                inputs,
            } => {
                // The generic summary is derived from the same immutable
                // participant facts; authored policies still receive all ports.
                let mut statuses = std::collections::BTreeMap::new();
                for participant in participants {
                    let status = participant.status.as_str();
                    *statuses.entry(status).or_insert(0i64) += 1;
                }
                let status_counts = HookValue::map(
                    statuses
                        .into_iter()
                        .map(|(status, count)| (status, HookValue::Int(count))),
                );
                let participants = participants
                    .iter()
                    .map(|facts| facts.hook_value())
                    .collect();
                std::borrow::Cow::Owned(HookValue::map(fields.iter().cloned().chain([
                    ("participants", HookValue::Array(participants)),
                    ("participant_status_counts", status_counts),
                    ("programs", HookValue::Array(programs.clone())),
                    ("inputs", inputs.clone()),
                ])))
            }
        }
    }
}

fn scalar_hook_map<'a, I, N>(values: I) -> HookValue
where
    I: IntoIterator<Item = (&'a N, &'a f64)>,
    N: AsRef<str> + ?Sized + 'a,
{
    let mut values = values
        .into_iter()
        .map(|(name, value)| (name.as_ref().to_string(), HookValue::Float(*value)))
        .collect::<Vec<_>>();
    values.sort_by(|(a, _), (b, _)| a.cmp(b));
    HookValue::Map(values)
}

fn sim_status_facts(status: &SimStatus) -> (String, Option<String>) {
    match status {
        SimStatus::Idle => ("idle".to_owned(), None),
        SimStatus::Compiling => ("compiling".to_owned(), None),
        SimStatus::Running => ("running".to_owned(), None),
        SimStatus::Paused => ("paused".to_owned(), None),
        SimStatus::Error(error) => ("error".to_owned(), Some(error.clone())),
    }
}

fn simulation_progress_facts(
    progress: Option<&lunco_core_runtime::SimulationProgress>,
) -> HookValue {
    let Some(progress) = progress else {
        return HookValue::Array(Vec::new());
    };
    HookValue::Array(
        progress
            .blockers()
            .map(|blocker| {
                let owner = match blocker.key.owner {
                    lunco_core_runtime::SimulationProgressOwner::FmiExecution => "FmiExecution",
                    lunco_core_runtime::SimulationProgressOwner::SceneLifecycle => "SceneLifecycle",
                    lunco_core_runtime::SimulationProgressOwner::PhysicsIntegration => {
                        "PhysicsIntegration"
                    }
                    lunco_core_runtime::SimulationProgressOwner::SceneInteraction => {
                        "SceneInteraction"
                    }
                    lunco_core_runtime::SimulationProgressOwner::SceneReferences => {
                        "SceneReferences"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdDocumentProjection => {
                        "UsdDocumentProjection"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdDocumentAuthoring => {
                        "UsdDocumentAuthoring"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdDependentStageProjection => {
                        "UsdDependentStageProjection"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdNativeAssetPreparation => {
                        "UsdNativeAssetPreparation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdDomainProjection => {
                        "UsdDomainProjection"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdDomainDiscovery => {
                        "UsdDomainDiscovery"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdSimulationTopology => {
                        "UsdSimulationTopology"
                    }
                    lunco_core_runtime::SimulationProgressOwner::UsdPhysicsAdmission => {
                        "UsdPhysicsAdmission"
                    }
                    lunco_core_runtime::SimulationProgressOwner::SceneDatasets => "SceneDatasets",
                    lunco_core_runtime::SimulationProgressOwner::ScenePresentation => {
                        "ScenePresentation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::TerrainPreparation => {
                        "TerrainPreparation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::TerrainColliderAdmission => {
                        "TerrainColliderAdmission"
                    }
                    lunco_core_runtime::SimulationProgressOwner::GlobeColliderAdmission => {
                        "GlobeColliderAdmission"
                    }
                    lunco_core_runtime::SimulationProgressOwner::DocumentPreparation => {
                        "DocumentPreparation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::ModelicaPreparation => {
                        "ModelicaPreparation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::ScriptPreparation => {
                        "ScriptPreparation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::ScriptSourcePreparation => {
                        "ScriptSourcePreparation"
                    }
                    lunco_core_runtime::SimulationProgressOwner::TwinPolicyPreparation => {
                        "TwinPolicyPreparation"
                    }
                };
                HookValue::map([
                    ("owner", HookValue::str(owner)),
                    ("reason", HookValue::str(blocker.reason.clone())),
                ])
            })
            .collect(),
    )
}

/// Optional progress resources projected into generic runtime surfaces.
///
/// The values stay domain-neutral after this boundary: HUI and egui consumers
/// receive the same named snapshot, while the terrain/networking crates retain
/// ownership of how progress is calculated.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct RuntimeOverlayInputs<'w> {
    terrain: Option<Res<'w, lunco_terrain_surface::TerrainGenStatus>>,
    overlay: Option<Res<'w, lunco_terrain_surface::overlay::TerrainOverlayParams>>,
    simulation_progress: Option<Res<'w, lunco_core_runtime::SimulationProgress>>,
    #[cfg(feature = "networking")]
    scenario: Option<Res<'w, lunco_networking_sync::scenario_sync::ScenarioDownloadStatus>>,
}

/// The small amount of edge state needed for seminar-grade runtime evidence.
///
/// These are event logs, not a second domain state store: the authoritative
/// vessel pose, terrain oracle, battery outputs, and overlay resource remain
/// owned by their existing systems.
#[derive(Resource, Default)]
pub(crate) struct SeminarExposureTrace {
    current_vessel: Option<Entity>,
    last_label: Option<String>,
    tipped: bool,
    max_slope_deg: Option<f32>,
    overlay: Option<lunco_terrain_surface::overlay::TerrainOverlayParams>,
}

impl SceneResource for SeminarExposureTrace {}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SeminarTraceInputs<'w, 's> {
    surface: lunco_terrain_surface::GridSurfaceQuery<'w, 's>,
    prims: Query<'w, 's, &'static lunco_usd_bevy_scene::UsdPrimPath>,
    provenance: Query<'w, 's, &'static lunco_core::Provenance>,
}

/// Fallback amber threshold for a body whose limits cannot be derived.
///
/// GENERIC on purpose: the real roll-over angle is `atan(half_track / com_height)`
/// and the real slip limit is `atan(μ)`, both properties of the AUTHORED vehicle.
/// A driven rover publishes exactly those through the generic exposure registry,
/// and a Twin policy may prefer them — see
/// `docs/architecture/58-vessel-envelope-and-routes.md`. These remain for the
/// unknown-body case (a wheel-less body), where they are
/// honest "meaningful slope" / "slope that rolls things" bands spanning the range
/// real lunar rovers cared about (Lunokhod-1 drove to ~32° operationally, with a
/// 45° auto-brake cut-out).
///
/// They must NOT be used for a wheeled rover. Against the Summer Space School
/// ladder these generic bands are *inverted*: the awful tier slips at 21.8° (only
/// just amber) while the easy tier screams red at 30° with 22° of margin left —
/// the driver most at risk got the mildest warning.
const FALLBACK_CAUTION_TILT_DEG: f32 = 20.0;
/// Fallback red threshold. See [`FALLBACK_CAUTION_TILT_DEG`].
const FALLBACK_DANGER_TILT_DEG: f32 = 30.0;

/// One authored operator channel retained by the shared telemetry registry.
///
/// The producer intentionally carries no electrical, thermal, hydraulic, or
/// other domain vocabulary. A declaration participates in this compact surface
/// only when its authored USD prim has the standard `ui:displayName`; that
/// existing authoring field is the explicit operator-view membership and label.
/// The full public telemetry catalog remains available to the telemetry browser
/// and API whether or not a channel is promoted to this surface.
#[derive(Debug, Clone, PartialEq)]
struct PublicTelemetryValue {
    label: String,
    value: f64,
    unit: Option<String>,
}

/// What a generic driven-body surface needs, resolved at the bounded exposure
/// cadence after authoritative inputs change.
#[derive(Clone, PartialEq)]
struct DrivenVessel {
    entity: Entity,
    label: String,
    /// Explicit coordinate mode. A site scene never falls back to root-world
    /// coordinates when its frame is missing or ambiguous.
    pose: DrivenVesselPose,
    /// Degrees from local up. The tip-over-relevant number.
    tilt_deg: f32,
    roll_deg: f32,
    pitch_deg: f32,
    /// Compass degrees, 0 = North (−Z), clockwise through East (+X).
    heading_deg: f32,
    /// Metres/second, or `None` for a body avian is not integrating.
    speed: Option<f32>,
    /// Live comms link, or `None` for a vessel carrying no link node at all.
    link: Option<LinkInfo>,
    /// Amber threshold — this vessel's own slip limit when derivable, else the
    /// generic fallback. See [`FALLBACK_CAUTION_TILT_DEG`].
    caution_deg: f32,
    /// Red threshold — this vessel's own tip limit when derivable.
    danger_deg: f32,
    /// True when the bands above came from the vessel rather than the fallback,
    /// so the gauge can say which it is showing. A driver reading a limit needs to
    /// know whether it is *their* limit.
    limits_derived: bool,
}

/// Coordinate ownership for one driven vessel.
#[derive(Debug, Clone, Copy, PartialEq)]
enum DrivenVesselPose {
    /// Canonical site/body-fixed coordinates in a site-anchored scene.
    Surface(lunco_celestial_spatial_core::SurfacePose),
    /// Explicit non-celestial sandbox coordinates.
    World {
        position: lunco_spatial::coords::GridPos,
        rotation: lunco_spatial::coords::GridRot,
    },
}

impl DrivenVesselPose {
    fn display_position(self) -> DVec3 {
        match self {
            Self::Surface(pose) => pose.site_position.0,
            Self::World { position, .. } => position.0,
        }
    }

    fn display_rotation(self) -> DQuat {
        match self {
            Self::Surface(pose) => pose.site_rotation,
            Self::World { rotation, .. } => rotation.0,
        }
    }

    fn geodetic(self) -> Option<lunco_celestial::Geodetic> {
        match self {
            Self::Surface(pose) => Some(pose.geodetic),
            Self::World { .. } => None,
        }
    }
}

/// The optional geographic datum is one system parameter so the HUD remains
/// below Bevy's flat system-parameter limit while retaining the authored site
/// coordinate readout.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct GeodeticHud<'w, 's> {
    surface_pose: lunco_celestial_spatial_core::SurfacePoseQuery<'w, 's>,
}

/// The tilt bands to paint, in degrees: (amber, red).
///
/// Pure arithmetic over the vessel's authored parts, kept as a free function so the
/// derivation can be tested without a World — and so it stays obviously cheap.
/// It is NOT cached anywhere: `atan` of a min is not worth a stored component, and
/// a stored copy could go stale against the tire it derives from, which is the
/// exact failure this is meant to remove.
///
/// * amber = slip limit = `atan(min μ)`. **min, not mean** — a vehicle slips at its
///   weakest contact, and averaging would flatter a rover with one bald tire.
/// * red = tip limit = `atan(half_track / CoM-height-above-contact)`.
///
/// `com_above_contact <= 0` has no finite tip angle (CoM at or below the contact
/// plane), so red falls back rather than reporting ~90°, which would read as
/// "extremely stable" when the truth is "this model does not apply".
///
/// See `docs/architecture/58-vessel-envelope-and-routes.md`.
fn tilt_bands(min_mu: f64, half_track: f64, com_above_contact: f64) -> (f32, f32) {
    let caution = min_mu.max(0.0).atan().to_degrees() as f32;
    let danger = if com_above_contact > 1e-3 && half_track > 1e-3 {
        (half_track / com_above_contact).atan().to_degrees() as f32
    } else {
        FALLBACK_DANGER_TILT_DEG
    };
    // Never let amber sit above red: the easy tier slips at 52.4°, past its own
    // fallback red, and a gauge whose bands cross is worse than a generic one.
    (caution, danger.max(caution))
}

/// The one link the driver actually cares about: can I be commanded right now,
/// and by whom.
///
/// A node may have many peers; the HUD shows ONE. Choosing the nearest CONNECTED
/// peer (falling back to the nearest severed one) matches how
/// `inject_link_state_into_cosim` reduces a class to a single set of ports, so the
/// HUD and the cosim ports never disagree about which peer is "the" link.
#[derive(Clone, PartialEq)]
struct LinkInfo {
    connected: bool,
    /// Peer prim name, or a GID fallback if the peer has no `Name`.
    peer_label: String,
    range_m: f64,
    /// `None` when the peer has no horizon to be measured against (an orbiting
    /// relay). The row shows an em dash — a driver reading "+0°" would believe the
    /// dish is on the horizon.
    elevation_deg: Option<f64>,
    /// True when the node has no peers at all — a different failure from "severed":
    /// nothing to talk to, rather than something in the way.
    no_peers: bool,
}

/// Find the driven vessel's link node and reduce it to one headline peer.
///
/// The link node is usually NOT the vessel entity: scenes author the radio as a
/// CHILD prim (`/Traverse/Rover/Comms` in the school twin), because the antenna has
/// its own pose and the vessel is the thing commands address. So walk descendants
/// rather than reading `LinkState` off the vessel and concluding "no comms".
fn resolve_link(
    vessel: Entity,
    q_links: &Query<(Entity, &LinkState)>,
    q_parents: &Query<&ChildOf>,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&lunco_core::CatalogEntryId>,
    q_ids: &Query<(Entity, &GlobalEntityId)>,
) -> Option<LinkInfo> {
    // Depth cap: a radio hangs a hop or two under its vessel. This also makes the
    // walk terminate on a malformed hierarchy instead of spinning.
    const MAX_DEPTH: usize = 8;
    let owned_by_vessel = |mut e: Entity| {
        if e == vessel {
            return true;
        }
        for _ in 0..MAX_DEPTH {
            let Ok(parent) = q_parents.get(e) else {
                return false;
            };
            e = parent.parent();
            if e == vessel {
                return true;
            }
        }
        false
    };

    let (_, state) = q_links.iter().find(|(e, _)| owned_by_vessel(*e))?;

    if state.peers.is_empty() {
        return Some(LinkInfo {
            connected: false,
            peer_label: "—".into(),
            range_m: 0.0,
            elevation_deg: None,
            no_peers: true,
        });
    }

    // Nearest connected peer, else nearest peer at all.
    let pick = state
        .peers
        .iter()
        .filter(|p| p.connected)
        .min_by(|a, b| a.range_m.total_cmp(&b.range_m))
        .or_else(|| {
            state
                .peers
                .iter()
                .min_by(|a, b| a.range_m.total_cmp(&b.range_m))
        })?;

    // `LinkPeer` names its peer by GID (identity survives despawn/reload; an Entity
    // would not), so resolve GID → entity → `Name` for a label the driver can read.
    // Same GID→entity resolution `link_beams` does to aim a beam at its peer.
    //
    // Prefer the peer's PARENT name when the peer is an antenna child: the driver
    // thinks in terms of "Base", not "Antenna".
    //
    // Resolve both candidates through the shared entity label contract. The
    // source `Name` remains a full USD path, but it is never shown as the label.
    let peer_ent = q_ids
        .iter()
        .find(|(_, g)| g.get() == pick.peer)
        .map(|(e, _)| e);
    let peer_label = match peer_ent {
        Some(e) => {
            let own = q_name.get(e).ok().map(|n| {
                lunco_core::entity_display_name(
                    Some(n),
                    q_callsign.get(e).ok(),
                    q_catalog_id.get(e).ok(),
                )
            });
            let parent = q_parents.get(e).ok().and_then(|p| {
                let parent_entity = p.parent();
                let name = q_name.get(parent_entity).ok()?;
                Some(lunco_core::entity_display_name(
                    Some(name),
                    q_callsign.get(parent_entity).ok(),
                    q_catalog_id.get(parent_entity).ok(),
                ))
            });
            match (own, parent) {
                // An "Antenna"/"Comms" node under a named structure reads better as
                // its owner; anything else keeps its own name.
                (Some(o), Some(p)) if o == "Antenna" || o == "Comms" => p,
                (Some(o), _) => o,
                (None, Some(p)) => p,
                (None, None) => format!("#{}", pick.peer),
            }
        }
        None => format!("#{}", pick.peer),
    };

    Some(LinkInfo {
        connected: pick.connected,
        peer_label,
        range_m: pick.range_m,
        elevation_deg: pick.elevation_deg,
        no_peers: false,
    })
}

fn is_owned_by_vessel(entity: Entity, vessel: Entity, q_parents: &Query<&ChildOf>) -> bool {
    if entity == vessel {
        return true;
    }
    let mut curr = entity;
    for _ in 0..8 {
        let Ok(parent) = q_parents.get(curr) else {
            break;
        };
        curr = parent.parent();
        if curr == vessel {
            return true;
        }
    }
    false
}

struct AuthoredTelemetryChannel {
    signal: SignalRef,
    label: String,
    unit: Option<String>,
}

fn authored_telemetry_channels(
    vessel: Entity,
    q_parents: &Query<&ChildOf>,
    q_channels: &Query<(
        Entity,
        &lunco_telemetry_core::Parameter,
        Option<&lunco_core::markers::Callsign>,
    )>,
) -> Vec<AuthoredTelemetryChannel> {
    let mut seen = HashSet::new();
    let mut channels = q_channels
        .iter()
        .filter_map(|(channel_entity, parameter, callsign)| {
            let callsign = callsign?;
            if !parameter.enabled || parameter.name.is_empty() {
                return None;
            }
            let measured = parameter.target.unwrap_or(channel_entity);
            if !is_owned_by_vessel(measured, vessel, q_parents)
                || !seen.insert((measured, parameter.name.clone()))
            {
                return None;
            }
            Some(AuthoredTelemetryChannel {
                signal: SignalRef::new(measured, parameter.name.clone()),
                label: callsign.0.clone(),
                unit: (!parameter.unit.is_empty()).then_some(parameter.unit.clone()),
            })
        })
        .collect::<Vec<_>>();
    channels.sort_by(|a, b| a.label.cmp(&b.label));
    channels
}

fn resolve_authored_telemetry(
    channels: &[AuthoredTelemetryChannel],
    signals: &SignalRegistry,
) -> Vec<PublicTelemetryValue> {
    // Parameter owns membership; the registry remains the only live value,
    // availability and fallback unit source, including after pause or reload.
    channels
        .iter()
        .filter_map(|channel| {
            if signals.signal_type(&channel.signal) != Some(SignalType::Scalar)
                || !signals.is_active(&channel.signal)
            {
                return None;
            }
            let value = signals
                .scalar_history(&channel.signal)
                .and_then(lunco_signal::ScalarHistory::back)?
                .value;
            let unit = channel.unit.clone().or_else(|| {
                signals
                    .meta(&channel.signal)
                    .and_then(|meta| meta.unit.clone())
            });
            Some(PublicTelemetryValue {
                label: channel.label.clone(),
                value,
                unit,
            })
        })
        .collect()
}

/// Resolve the vessel the local avatar is driving, or `None` in free flight.
fn resolve_driven(
    local_avatar: &TheLocalEmbodiment,
    q_avatar: &Query<&ControlLink, (With<Embodiment>, With<LocalEmbodiment>)>,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&lunco_core::CatalogEntryId>,
    q_gid: &Query<&GlobalEntityId>,
    q_vel: &Query<&LinearVelocity>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
    q_links: &Query<(Entity, &LinkState)>,
    q_ids: &Query<(Entity, &GlobalEntityId)>,
    q_wheels: &Query<(Entity, &WheelRaycast, &Transform)>,
    q_com: &Query<&ComputedCenterOfMass>,
    surface_pose: &lunco_celestial_spatial_core::SurfacePoseQuery,
) -> Option<DrivenVessel> {
    let vessel = q_avatar.get(local_avatar.0?).ok()?.target;
    let pose = match surface_pose.site_count() {
        0 => {
            let (position, rotation) =
                lunco_spatial::coords::world_pose(vessel, q_parents, q_grids, q_spatial).ok()?;
            DrivenVesselPose::World { position, rotation }
        }
        1 => DrivenVesselPose::Surface(surface_pose.get(vessel)?),
        _ => return None,
    };
    let rot = pose.display_rotation().as_quat();

    // Local up = world up. Over a 1 km site the body's curvature contributes
    // d²/2R ≈ 0.3 m of sag, i.e. ~0.03° of tilt — far below the gauge's
    // resolution. A multi-km traverse would need the real local up (away from
    // the body centre), which is what `mode_exposure` computes.
    let up = rot * Vec3::Y;
    let tilt_deg = up.dot(Vec3::Y).clamp(-1.0, 1.0).acos().to_degrees();

    // Bevy convention: forward is −Z, right is +X.
    let forward = rot * Vec3::NEG_Z;
    let right = rot * Vec3::X;
    let pitch_deg = forward.y.clamp(-1.0, 1.0).asin().to_degrees();
    let roll_deg = right.y.clamp(-1.0, 1.0).asin().to_degrees();

    // Compass heading: North is −Z, East is +X.
    let heading_deg = forward.x.atan2(-forward.z).to_degrees().rem_euclid(360.0);

    // The HUD title is the ship's NAME, not its address: prefer the USD
    // `ui:displayName` (ingested as `Callsign`) over the `Name` component,
    // which carries the prim path and reads as plumbing on camera.
    let label = lunco_core::entity_display_name(
        q_name.get(vessel).ok(),
        q_callsign.get(vessel).ok(),
        q_catalog_id.get(vessel).ok(),
    );
    let label = if label.is_empty() {
        q_gid
            .get(vessel)
            .map(|g| format!("vessel #{}", g.get()))
            .unwrap_or_else(|_| "vessel".to_string())
    } else {
        label
    };

    // Derive this vessel's own bands from its wheels, at the point of use. Six
    // wheels, a min and an atan — cheaper per frame than the layout of the panel
    // it labels, and with no cached copy that could disagree with the tire.
    //
    // Wheels hang under the chassis (often via a suspension link), so match by
    // ancestry rather than by direct parentage — the same walk `resolve_link` uses
    // to find a radio.
    let mut min_mu = f64::MAX;
    let mut half_track: f64 = 0.0;
    // Contact plane: the lowest point any tire touches, in chassis-local space.
    let mut contact_y = f64::MAX;
    let mut wheels = 0usize;
    for (wheel, w, t) in q_wheels.iter() {
        // Wheel pose in CHASSIS space: the wheel's own `Transform` is local to
        // its PARENT, which for a suspension-linked wheel is the link, not the
        // chassis — so compose each intermediate link's transform on the way up.
        let mut e = wheel;
        let mut owned = false;
        let mut p = t.translation;
        for _ in 0..8 {
            let Ok(parent) = q_parents.get(e) else { break };
            e = parent.parent();
            if e == vessel {
                owned = true;
                break;
            }
            let Ok((_, link_t)) = q_spatial.get(e) else {
                break;
            };
            p = link_t.transform_point(p);
        }
        if !owned {
            continue;
        }
        wheels += 1;
        min_mu = min_mu.min(w.friction_mu);
        half_track = half_track.max((p.x as f64).abs());
        contact_y = contact_y.min(p.y as f64 - w.wheel_radius);
    }

    // No wheels ⇒ not a ground vehicle (a lander, a free camera): keep the honest
    // generic bands rather than inventing limits for a vehicle model that does not
    // apply.
    let (caution_deg, danger_deg, limits_derived) = if wheels > 0 {
        let com_above_contact = q_com
            .get(vessel)
            .map(|c| f64::from(c.0.y) - contact_y)
            .unwrap_or(f64::NAN);
        let (c, d) = tilt_bands(min_mu, half_track, com_above_contact);
        (c, d, true)
    } else {
        (FALLBACK_CAUTION_TILT_DEG, FALLBACK_DANGER_TILT_DEG, false)
    };

    Some(DrivenVessel {
        entity: vessel,
        label,
        pose,
        tilt_deg,
        roll_deg,
        pitch_deg,
        heading_deg,
        speed: q_vel.get(vessel).ok().map(|v| v.length() as f32),
        link: resolve_link(
            vessel,
            q_links,
            q_parents,
            q_name,
            q_callsign,
            q_catalog_id,
            q_ids,
        ),
        caution_deg,
        danger_deg,
        limits_derived,
    })
}

#[cfg(test)]
mod tilt_band_tests {
    use super::*;

    /// The three tiers from the Summer Space School twin's `SURVEY.md` ladder,
    /// with the shipped `six_wheel_rover.usda` geometry: wheels at x = ±1.0,
    /// y = −0.15, radius 0.4, so the contact plane sits at y = −0.55.
    ///
    /// Pinned deliberately. If these drift, either the derivation broke or the
    /// survey needs re-checking, and both want a human to look.
    #[test]
    fn bands_reproduce_the_surveyed_rover_ladder() {
        // easy: cleated μ=1.3, CoM −0.25 ⇒ 0.30 m above contact
        let (slip, tip) = tilt_bands(1.3, 1.0, -0.25 - -0.55);
        assert!((slip - 52.4).abs() < 0.1, "easy slip {slip}");
        assert!((tip - 73.3).abs() < 0.1, "easy tip {tip}");

        // medium: worn μ=0.5, CoM −0.05 ⇒ 0.50 m above contact
        let (slip, tip) = tilt_bands(0.5, 1.0, -0.05 - -0.55);
        assert!((slip - 26.6).abs() < 0.1, "medium slip {slip}");
        assert!((tip - 63.4).abs() < 0.1, "medium tip {tip}");

        // awful: bald μ=0.4, CoM +0.45 ⇒ 1.00 m above contact
        let (slip, tip) = tilt_bands(0.4, 1.0, 0.45 - -0.55);
        assert!((slip - 21.8).abs() < 0.1, "awful slip {slip}");
        assert!((tip - 45.0).abs() < 0.1, "awful tip {tip}");
    }

    /// The generic bands are *inverted* against this ladder — the awful tier slips
    /// at 21.8°, only just past a 20° amber, while the easy tier would scream red
    /// at 30° with 22° of margin left. This test states the defect the derivation
    /// exists to fix, so nobody restores the constants thinking they were fine.
    #[test]
    fn generic_bands_would_mislead_both_extremes() {
        let (awful_slip, _) = tilt_bands(0.4, 1.0, 1.0);
        assert!(
            awful_slip > FALLBACK_CAUTION_TILT_DEG,
            "awful rover slips at {awful_slip}, generic amber is {FALLBACK_CAUTION_TILT_DEG} — \
             it would still read 'caution' while already sliding"
        );
        let (easy_slip, _) = tilt_bands(1.3, 1.0, 0.30);
        assert!(
            easy_slip > FALLBACK_DANGER_TILT_DEG,
            "easy rover slips at {easy_slip}, generic red is {FALLBACK_DANGER_TILT_DEG} — \
             it would read 'danger' with {} deg of real margin left",
            easy_slip - FALLBACK_DANGER_TILT_DEG
        );
    }

    /// CoM at or below the contact plane: fall back rather than report ~90°.
    #[test]
    fn tip_band_falls_back_when_com_is_at_the_contact_plane() {
        let (_, tip) = tilt_bands(0.5, 1.0, 0.0);
        assert_eq!(tip, FALLBACK_DANGER_TILT_DEG);
    }

    /// Amber must never sit above red, or the gauge draws crossed bands.
    #[test]
    fn amber_never_exceeds_red() {
        // Easy tier on a very stable chassis: slip 52.4° vs a tip of ~45°.
        let (slip, tip) = tilt_bands(1.3, 1.0, 1.0);
        assert!(tip >= slip, "bands crossed: slip {slip}, tip {tip}");
    }
}

#[cfg(test)]
mod exposure_schedule_tests {
    use super::*;

    #[test]
    fn publisher_cadence_uses_real_time_during_simulation_pause_and_warp() {
        let mut world = World::new();
        world.insert_resource(Time::<Real>::default());
        world.insert_resource(Time::<Virtual>::default());
        world.insert_resource(Time::<()>::default());
        world.insert_resource(ExposureRefresh {
            first_update: false,
            driven_vessel_dirty: true,
            ..Default::default()
        });
        world.resource_mut::<Time<Virtual>>().pause();
        let mut condition = IntoSystem::into_system(exposure_publish_due);
        condition.initialize(&mut world);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(49));
        assert!(!condition.run((), &mut world).unwrap());
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(2));
        assert!(condition.run((), &mut world).unwrap());
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(1));
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(1));
        assert!(!condition.run((), &mut world).unwrap());
    }
}

#[cfg(test)]
mod public_output_cache_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    #[ignore = "manual participant output snapshot measurement"]
    fn runtime_output_facts_diagnostic() {
        let mut outputs = ScalarPortMap::default();
        for index in 0..8192 {
            outputs.insert(format!("output{index:05}"), index as f64 * 0.25);
        }
        outputs.declare("unsampled".into());
        let mut public_names: HashSet<_> = (0..32)
            .map(|index| format!("output{:05}", index * 251))
            .collect();
        public_names.extend(["missing".to_owned(), "unsampled".to_owned()]);
        let public_names = Arc::new(public_names);
        let capture = OutputSamples::capture(&outputs, Some(public_names.clone()));
        let old = outputs.remove("output00000").unwrap();
        outputs.insert("unsampled".into(), 97.0);
        let (all, public) = capture.hook_maps();
        let HookValue::Map(all) = all else {
            panic!("complete output map")
        };
        let HookValue::Map(public) = public else {
            panic!("public output map")
        };
        assert_eq!(all.len(), 8192);
        assert_eq!(public.len(), 32);
        for (index, (name, value)) in public.iter().enumerate() {
            assert_eq!(name, &format!("output{:05}", index * 251));
            let HookValue::Float(value) = value else {
                panic!("scalar output")
            };
            assert_eq!(value.to_bits(), (index as f64 * 251.0 * 0.25).to_bits());
        }
        assert_eq!(all[0], ("output00000".to_owned(), HookValue::Float(old)));
        assert!(all.iter().all(|(name, _)| name != "unsampled"));
        let (_, absent) = OutputSamples::capture(&outputs, None).hook_maps();
        assert!(matches!(absent, HookValue::Map(values) if values.is_empty()));
        let started = std::time::Instant::now();
        for _ in 0..512 {
            std::hint::black_box(OutputSamples::capture(
                std::hint::black_box(&outputs),
                Some(Arc::clone(&public_names)),
            ));
        }
        println!(
            "RUNTIME_OUTPUT_CAPTURE outputs=8192 public=32 iterations=512 elapsed_ns={}",
            started.elapsed().as_nanos()
        );
    }

    #[test]
    fn caches_authored_names_and_missing_authored_names() {
        let mut cache = HashMap::new();
        let authored_entity = Entity::from_bits(1);
        let missing_entity = Entity::from_bits(2);
        let authored_reads = Cell::new(0);
        let missing_reads = Cell::new(0);

        let names = cached_public_output_names(&mut cache, authored_entity, || {
            authored_reads.set(authored_reads.get() + 1);
            Some(HashSet::from(["position".to_owned()]))
        });
        assert!(names.is_some_and(|names| names.contains("position")));
        let names = cached_public_output_names(&mut cache, authored_entity, || {
            authored_reads.set(authored_reads.get() + 1);
            None
        });
        assert!(names.is_some_and(|names| names.contains("position")));
        assert_eq!(authored_reads.get(), 1);

        assert!(
            cached_public_output_names(&mut cache, missing_entity, || {
                missing_reads.set(missing_reads.get() + 1);
                None
            })
            .is_none()
        );
        assert!(
            cached_public_output_names(&mut cache, missing_entity, || {
                missing_reads.set(missing_reads.get() + 1);
                Some(HashSet::from(["stale".to_owned()]))
            })
            .is_none()
        );
        assert_eq!(missing_reads.get(), 1);
    }
}

#[cfg(test)]
mod engine_health_exposure_tests {
    use super::*;

    #[test]
    fn engine_health_is_a_generic_typed_exposure() {
        let mut app = App::new();
        app.insert_resource(EngineHealthSnapshot {
            fps: Some(60.0),
            frame_time_ms: Some(16.666),
            raw_frame_time_ms: Some(20.0),
            revision: 7,
            ..Default::default()
        })
        .insert_resource(PhysicsHealthSnapshot {
            fps: Some(60.0),
            step_time_ms: Some(0.5),
            step_number: 42,
            revision: 9,
        })
        .init_resource::<EngineExposures>()
        .add_systems(PostUpdate, publish_engine_health_exposure);

        app.update();

        let exposures = app.world().resource::<EngineExposures>();
        let surface = exposures
            .surfaces
            .get("engine-health")
            .expect("engine health exposure");
        assert!(surface.visible);
        assert_eq!(surface.properties["fps"].render(), "60");
        assert_eq!(surface.properties["physics_step_ms"].render(), "0.5");
        assert_eq!(surface.properties["frame_time_raw_ms"].render(), "20");
        assert_eq!(surface.properties["physics_step_number"].render(), "42");
        assert_eq!(surface.properties["engine_revision"].render(), "7");
        assert_eq!(surface.properties["physics_revision"].render(), "9");
    }
}

#[cfg(test)]
mod application_cadence_exposure_tests {
    use super::*;

    #[test]
    fn application_cadence_is_a_separate_generic_exposure() {
        let mut command = lunco_core_runtime::CadenceClock::default();
        command.sequence = 4;
        command.elapsed_secs = 1.5;
        command.interval_secs = Some(0.25);
        command.rate_hz = Some(4.0);
        let mut repl = lunco_core_runtime::CadenceClock::default();
        repl.sequence = 2;
        repl.elapsed_secs = 0.5;
        repl.interval_secs = Some(0.5);
        repl.rate_hz = Some(2.0);
        let mut app = App::new();
        app.insert_resource(ApplicationCadence { command, repl })
            .init_resource::<EngineExposures>()
            .add_systems(PostUpdate, publish_application_cadence_exposure);

        app.update();

        let surface = &app.world().resource::<EngineExposures>().surfaces["application-cadence"];
        assert!(surface.visible);
        assert_eq!(surface.properties["command_sequence"].render(), "4");
        assert_eq!(surface.properties["repl_sequence"].render(), "2");
        assert_eq!(surface.properties["command_interval_ms"].render(), "250");
        assert_eq!(surface.properties["repl_rate_hz"].render(), "2");
    }
}

#[cfg(test)]
mod exposure_tests {
    use super::*;

    fn lunar_surface_pose(
        geo: lunco_celestial::Geodetic,
    ) -> lunco_celestial_spatial_core::SurfacePose {
        lunco_celestial_spatial_core::SurfacePose {
            site: Entity::from_bits(1),
            body: 301,
            site_position: lunco_celestial_spatial_core::SitePosition(DVec3::ZERO),
            site_rotation: DQuat::IDENTITY,
            body_fixed_position: lunco_celestial_spatial_core::BodyFixedPosition(DVec3::ZERO),
            body_fixed_rotation: DQuat::IDENTITY,
            geodetic: geo,
        }
    }

    #[test]
    fn lunar_map_projection_wraps_longitude_and_places_lunar_marker() {
        let projection = project_lunar_map(
            true,
            true,
            Some(301),
            Some(lunar_surface_pose(lunco_celestial::Geodetic::new(
                45.0, 180.0, 12.0,
            ))),
        );

        assert_eq!(projection.display, "flex");
        assert_eq!(projection.status, "SURFACE FIX");
        assert_eq!(projection.coordinates, "LAT +45.00° · LON +180.00°");
        assert_eq!(projection.altitude, "ALT +12 m");
        assert_eq!(projection.marker_display, "flex");
        assert_eq!(projection.marker_left, "0.00%");
        assert_eq!(projection.marker_top, "25.00%");
    }

    #[test]
    fn lunar_map_projection_hides_marker_without_a_valid_lunar_surface_pose() {
        let orbit = project_lunar_map(true, true, Some(301), None);
        assert_eq!(orbit.display, "flex");
        assert_eq!(orbit.status, "AWAITING LUNAR FIX");
        assert_eq!(orbit.marker_display, "none");

        let hidden = project_lunar_map(
            false,
            true,
            Some(301),
            Some(lunar_surface_pose(lunco_celestial::Geodetic::new(
                45.0, 180.0, 12.0,
            ))),
        );
        assert_eq!(hidden.display, "none");
        assert_eq!(hidden.status, "MOON UNAVAILABLE");
        assert_eq!(hidden.marker_display, "none");
    }

    #[test]
    fn link_snapshot_publishes_explicit_unavailable_state() {
        let values = link_snapshot(None, "muted", "ok", "danger");
        assert_eq!(values.0, "none");
        assert_eq!(values.1, "NO LINK");
        assert!(!values.2.is_empty());
        assert!(!values.3.is_empty());
        assert_eq!(values.4, "—");
        assert_eq!(values.5, "none");
        assert_eq!(values.6, "muted");

        let no_peers = LinkInfo {
            connected: false,
            peer_label: String::new(),
            range_m: 0.0,
            elevation_deg: None,
            no_peers: true,
        };
        let values = link_snapshot(Some(&no_peers), "muted", "ok", "danger");
        assert_eq!(values.1, "NO PEERS");
        assert!(!values.2.is_empty());
        assert!(!values.3.is_empty());
        assert_eq!(values.4, "—");
        assert_eq!(values.5, "none");
    }

    #[test]
    fn telemetry_summary_preserves_authored_labels_units_and_values() {
        let values = [
            PublicTelemetryValue {
                label: "power.battery_soc".into(),
                value: 100.0,
                unit: Some("%".into()),
            },
            PublicTelemetryValue {
                label: "power.battery_discharge".into(),
                value: 327.5,
                unit: Some("W".into()),
            },
        ];

        assert_eq!(
            format_telemetry_summary(&values),
            "power.battery_soc 100.0 % | power.battery_discharge 327.5 W"
        );
    }

    #[test]
    fn scene_lifecycle_releases_authored_projection_caches() {
        let mut app = App::new();
        install_exposure_state(&mut app);
        let entity = app.world_mut().spawn_empty().id();
        {
            let mut cache = app.world_mut().resource_mut::<RuntimeSurfaceRootCache>();
            cache.initialized = true;
            cache.active_root = Some(entity);
            cache.revision = Some(42);
            cache.roots.push(AuthoredRuntimeSurface {
                entity,
                surface_id: "retired".into(),
                visibility_mode: "always".into(),
                programs: vec![AuthoredRuntimeProgram {
                    path: "/Old/Program".into(),
                    entity: Some(entity),
                    implementation_source: "sourceCode".into(),
                    source: "old authored source".into(),
                }],
            });
            cache
                .public_output_names
                .insert(entity, Some(Arc::new(HashSet::from(["old-output".into()]))));
            cache.retired_surface_ids.push("older".into());
        }
        {
            let mut trace = app.world_mut().resource_mut::<SeminarExposureTrace>();
            trace.current_vessel = Some(entity);
            trace.last_label = Some("old vessel".into());
            trace.tipped = true;
            trace.max_slope_deg = Some(45.0);
        }
        lunco_core::run_scene_teardown(app.world_mut());
        let cache = app.world().resource::<RuntimeSurfaceRootCache>();
        assert!(!cache.initialized);
        assert!(cache.active_root.is_none() && cache.revision.is_none());
        assert!(
            cache.roots.is_empty()
                && cache.public_output_names.is_empty()
                && cache.retired_surface_ids.is_empty()
        );
        let trace = app.world().resource::<SeminarExposureTrace>();
        assert!(
            trace.current_vessel.is_none()
                && trace.last_label.is_none()
                && trace.max_slope_deg.is_none()
        );
        assert!(!trace.tipped);
        assert!(trace.overlay.is_none());
    }
}

/// Cheap reactive invalidation in front of the expensive vessel resolver.
///
/// The queries only inspect Bevy change ticks. Continuous motion still marks the
/// HUD dirty, but the publisher below coalesces those changes to the presentation
/// cadence. Static scenes, paused simulations, and idle frames do not rebuild the
/// view model.
type DrivenExposureChanges = Or<(
    (
        With<LocalEmbodiment>,
        Or<(
            Changed<ControlLink>,
            Changed<Embodiment>,
            Changed<LocalEmbodiment>,
        )>,
    ),
    Changed<LinearVelocity>,
    Or<(Changed<CellCoord>, Changed<Transform>, Changed<ChildOf>)>,
    Changed<LinkState>,
    Changed<WheelRaycast>,
    Changed<ComputedCenterOfMass>,
    Changed<SimComponent>,
    Changed<lunco_core::SimulationObjectPaused>,
    Changed<InputPorts>,
)>;

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SurfaceInventoryChanges<'w, 's> {
    changed: Query<
        'w,
        's,
        (),
        Or<(
            Changed<ChildOf>,
            Added<SimComponent>,
            Changed<GlobalEntityId>,
            Changed<lunco_usd_bevy_scene::UsdPrimPath>,
            Changed<lunco_telemetry_core::Parameter>,
            Changed<lunco_core::markers::Callsign>,
        )>,
    >,
    parents: RemovedComponents<'w, 's, ChildOf>,
    participants: RemovedComponents<'w, 's, SimComponent>,
    ids: RemovedComponents<'w, 's, GlobalEntityId>,
    paths: RemovedComponents<'w, 's, lunco_usd_bevy_scene::UsdPrimPath>,
    parameters: RemovedComponents<'w, 's, lunco_telemetry_core::Parameter>,
    callsigns: RemovedComponents<'w, 's, lunco_core::markers::Callsign>,
}

impl SurfaceInventoryChanges<'_, '_> {
    fn changed(&mut self) -> bool {
        let removals = self.parents.read().count()
            + self.participants.read().count()
            + self.ids.read().count()
            + self.paths.read().count()
            + self.parameters.read().count()
            + self.callsigns.read().count();
        removals != 0 || !self.changed.is_empty()
    }
}

pub(crate) fn mark_exposure_dirty(
    driven_changes: Query<(), DrivenExposureChanges>,
    q_bodies: Query<(), Or<(Added<CelestialBody>, Changed<CelestialBody>)>>,
    selected: Res<SelectedEntities>,
    orbital_pin: Option<Res<OrbitalViewPin>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    stage_revision: Option<Res<lunco_usd_bevy_scene::UsdStageRevision>>,
    scene_mount: Res<SceneMountState>,
    overlays: RuntimeOverlayInputs,
    mut refresh: ResMut<ExposureRefresh>,
    mut inventory: ResMut<RuntimeSurfaceRootCache>,
    mut inventory_changes: SurfaceInventoryChanges,
) {
    if inventory_changes.changed() {
        inventory.invalidate_inventory();
        refresh.control_dirty = true;
    }
    let driven_changed = !driven_changes.is_empty();

    let schema_changed = selected.is_changed();
    let celestial_changed = !q_bodies.is_empty()
        || orbital_pin.is_some_and(|pin| pin.is_changed())
        || workspace
            .as_ref()
            .is_some_and(|workspace| workspace.is_changed());
    let authored_changed = stage_revision.is_some_and(|revision| revision.is_changed());
    let scene_mount_changed = scene_mount.is_changed();
    let simulation_progress_changed = overlays
        .simulation_progress
        .as_ref()
        .is_some_and(|progress| progress.is_changed());

    let overlay_changed = overlays
        .terrain
        .as_ref()
        .is_some_and(|status| status.is_changed());
    let overlay_changed = overlay_changed
        || overlays
            .overlay
            .as_ref()
            .is_some_and(|params| params.is_changed());
    #[cfg(feature = "networking")]
    let overlay_changed = overlay_changed
        || overlays
            .scenario
            .as_ref()
            .is_some_and(|status| status.is_changed());

    if driven_changed {
        refresh.driven_vessel_dirty = true;
        refresh.control_dirty = true;
        // The map is a projection of the same driven vessel pose. Keep its
        // snapshot on the shared bounded cadence so possession, scene handoff,
        // and continuous surface motion cannot leave a stale marker behind.
        refresh.celestial_dirty = true;
    }
    if schema_changed || authored_changed {
        refresh.schema_dirty = true;
    }
    if authored_changed || scene_mount_changed || simulation_progress_changed {
        refresh.control_dirty = true;
    }
    if celestial_changed {
        refresh.celestial_dirty = true;
    }
    if overlay_changed {
        refresh.overlay_dirty = true;
    }
}

/// Cancel the scene's policy jobs before the final registered resource reset.
fn retire_runtime_exposure_preparation(
    mut preparation: ResMut<RuntimeExposurePreparation>,
    mut admission: ResMut<lunco_core_runtime::AsyncWorkAdmission>,
) {
    preparation.invalidate(&mut admission);
}

/// Run the exposure publisher on its existing bounded cadence while preserving
/// the first publication at startup. The condition owns only scheduling; the
/// publisher still uses [`ExposureRefresh`] to decide whether its snapshot
/// actually needs rebuilding.
pub(crate) fn exposure_publish_due(
    time: Res<Time<Real>>,
    refresh: Res<ExposureRefresh>,
    mut timer: Local<Option<Timer>>,
) -> bool {
    if refresh.first_update {
        return true;
    }
    exposure_publish_due_at(&mut timer, time.delta()) && refresh.any_dirty()
}

fn exposure_publish_due_at(timer: &mut Option<Timer>, delta: Duration) -> bool {
    timer
        .get_or_insert_with(|| Timer::from_seconds(1.0 / EXPOSURE_UPDATE_HZ, TimerMode::Repeating))
        .tick(delta)
        .just_finished()
}

/// Publish a vessel exposure namespace. The engine resolves its authoritative
/// state here, then writes only generic named values; the runtime UI layer owns
/// all template and style mechanics.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ExposureRuntime<'w, 's> {
    refresh: ResMut<'w, ExposureRefresh>,
    exposures: ResMut<'w, EngineExposures>,
    preparation: ResMut<'w, RuntimeExposurePreparation>,
    signals: Res<'w, SignalRegistry>,
    selected: Res<'w, SelectedEntities>,
    scene_mount: Res<'w, SceneMountState>,
    prim_index: Res<'w, UsdPrimIndex>,
    local_avatar: Res<'w, TheLocalEmbodiment>,
    sessions: Res<'w, lunco_core_session::SessionRegistry>,
    local_session: Res<'w, lunco_core_session::LocalSession>,
    bodies: Query<'w, 's, &'static CelestialBody>,
    angular_velocity: Query<'w, 's, &'static AngularVelocity>,
    rotation: Query<'w, 's, &'static Rotation>,
    orbital_pin: Option<Res<'w, OrbitalViewPin>>,
    frame_index: Option<Res<'w, lunco_celestial_spatial_core::ReferenceFrameIndex>>,
    stages: Res<'w, Assets<UsdStageAsset>>,
    canonical: NonSend<'w, CanonicalStages>,
}

/// Authoritative inputs for the driven-body projection.
///
/// Bevy's function-system adapter has a bounded number of direct system
/// parameters. Keeping these queries in one `SystemParam` preserves the
/// ownership boundary without making the publisher an unregistered plain
/// function when seminar tracing adds another input.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ExposureQueries<'w, 's> {
    avatar: Query<'w, 's, &'static ControlLink, (With<Embodiment>, With<LocalEmbodiment>)>,
    site_anchors: Query<'w, 's, Entity, With<lunco_celestial::geo::SiteAnchor>>,
    name: Query<'w, 's, &'static Name>,
    callsign: Query<'w, 's, &'static lunco_core::markers::Callsign>,
    catalog_id: Query<'w, 's, &'static lunco_core::CatalogEntryId>,
    gid: Query<'w, 's, &'static GlobalEntityId>,
    velocity: Query<'w, 's, &'static LinearVelocity>,
    parents: Query<'w, 's, &'static ChildOf>,
    grids: Query<'w, 's, &'static Grid>,
    spatial: Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>,
    links: Query<'w, 's, (Entity, &'static LinkState)>,
    ids: Query<'w, 's, (Entity, &'static GlobalEntityId)>,
    wheels: Query<'w, 's, (Entity, &'static WheelRaycast, &'static Transform)>,
    com: Query<'w, 's, &'static ComputedCenterOfMass>,
    sim: Query<'w, 's, (Entity, Ref<'static, SimComponent>)>,
    object_pause: Query<'w, 's, &'static lunco_core::SimulationObjectPaused>,
    inputs: Query<'w, 's, &'static InputPorts>,
    channels: Query<
        'w,
        's,
        (
            Entity,
            &'static lunco_telemetry_core::Parameter,
            Option<&'static lunco_core::markers::Callsign>,
        ),
    >,
    usd_paths: Query<'w, 's, (Entity, &'static lunco_usd_bevy_scene::UsdPrimPath)>,
    entities: lunco_usd_bevy_scene::SceneMembers<'w, 's>,
    /// Preview descendants also carry `UsdPrimPath`, but are render-only
    /// projections and must never populate live operator exposures.
    scene_roots: Query<'w, 's, (), With<lunco_usd_bevy_scene::UsdSceneRoot>>,
}

pub(crate) fn publish_exposure(
    time: Res<Time<Real>>,
    queries: ExposureQueries,
    geo: GeodeticHud,
    mut runtime: ExposureRuntime,
    overlays: RuntimeOverlayInputs,
    trace_inputs: SeminarTraceInputs,
    mut seminar: ResMut<SeminarExposureTrace>,
    mut runtime_surface_roots: ResMut<RuntimeSurfaceRootCache>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    stage_revision: Option<Res<lunco_usd_bevy_scene::UsdStageRevision>>,
) {
    let runtime_context = runtime_ui_execution_context(&time);
    if let Some(overlay) = overlays.overlay.as_deref() {
        if seminar.overlay != Some(*overlay) {
            info!(
                "[seminar] terrain diagnostic: enabled={} mode={} safe={:.1}° cliff={:.1}° opacity={:.2}",
                overlay.enabled,
                if overlay.lod_depth { "lod" } else { "slope" },
                overlay.safe_deg,
                overlay.cliff_deg,
                overlay.opacity,
            );
            seminar.overlay = Some(*overlay);
        }
    }

    if !runtime.refresh.any_dirty() && !runtime.refresh.first_update {
        return;
    }
    let first_update = runtime.refresh.first_update;
    // Authored surface metadata is part of the driven-body projection. A USD
    // edit can change its identity or visibility mode without changing pose,
    // so refresh the driven projection with the same invalidation boundary.
    let update_control =
        first_update || runtime.refresh.driven_vessel_dirty || runtime.refresh.control_dirty;
    let update_schema = first_update || runtime.refresh.schema_dirty;
    let update_celestial = first_update || runtime.refresh.celestial_dirty;
    let update_overlay = first_update || runtime.refresh.overlay_dirty;
    runtime.refresh.clear_dirty();
    runtime.refresh.first_update = false;

    if update_control {
        let _control_span = bevy::log::info_span!("exposure_publish_control").entered();
        let revision = stage_revision.as_deref().map(|revision| revision.0);
        {
            let _span = bevy::log::info_span!("exposure_refresh_runtime_surface_roots").entered();
            runtime_surface_roots.refresh(
                revision,
                &runtime.scene_mount,
                &runtime.prim_index,
                &queries.usd_paths,
                &queries.parents,
                &queries.scene_roots,
                &queries.entities,
                &runtime.stages,
                &runtime.canonical,
            );
        }
        let RuntimeSurfaceRootCache {
            roots,
            public_output_names,
            participant_inventory,
            participant_snapshots,
            telemetry_inventory,
            retired_surface_ids,
            ..
        } = &mut *runtime_surface_roots;
        {
            let _span = bevy::log::info_span!("exposure_publish_runtime_surfaces").entered();
            queue_runtime_surfaces(
                &mut runtime.exposures,
                &mut runtime.preparation,
                &queries.name,
                &queries.callsign,
                &queries.catalog_id,
                &queries.gid,
                &queries.sim,
                &queries.object_pause,
                &runtime.signals,
                &queries.channels,
                &queries.parents,
                &queries.grids,
                &queries.velocity,
                &runtime.angular_velocity,
                &runtime.rotation,
                &queries.spatial,
                &queries.usd_paths,
                &runtime.stages,
                &runtime.canonical,
                roots,
                public_output_names,
                participant_inventory,
                participant_snapshots,
                telemetry_inventory,
                retired_surface_ids,
                &runtime.sessions,
                runtime.local_session.0,
                &queries.inputs,
                &geo.surface_pose,
                overlays.simulation_progress.as_deref(),
                runtime_context,
            );
        }
        retired_surface_ids.clear();
    }

    if update_control {
        let _driven_span = bevy::log::info_span!("exposure_publish_driven").entered();
        let vessel = {
            let _span = bevy::log::info_span!("exposure_resolve_driven_vessel").entered();
            resolve_driven(
                &runtime.local_avatar,
                &queries.avatar,
                &queries.name,
                &queries.callsign,
                &queries.catalog_id,
                &queries.gid,
                &queries.velocity,
                &queries.parents,
                &queries.grids,
                &queries.spatial,
                &queries.links,
                &queries.ids,
                &queries.wheels,
                &queries.com,
                &geo.surface_pose,
            )
        };

        if let Some(vessel) = vessel {
            if seminar.current_vessel != Some(vessel.entity) {
                seminar.current_vessel = Some(vessel.entity);
                seminar.last_label = Some(vessel.label.clone());
                seminar.tipped = false;
                seminar.max_slope_deg = None;
                let prim = trace_inputs
                    .prims
                    .get(vessel.entity)
                    .map(|prim| prim.path.as_str())
                    .unwrap_or("<no USD prim>");
                let provenance = trace_inputs
                    .provenance
                    .get(vessel.entity)
                    .map(|value| format!("{value:?}"))
                    .unwrap_or_else(|_| "<no provenance>".to_owned());
                info!(
                    "[seminar] driven vessel resolved: label={} prim={} provenance={}",
                    vessel.label, prim, provenance
                );
            }

            let tip_over = vessel.tilt_deg >= vessel.danger_deg;
            if tip_over != seminar.tipped {
                if tip_over {
                    warn!(
                        "[seminar] tip-over threshold crossed: vessel={} tilt={:.1}° limit={:.1}°",
                        vessel.label, vessel.tilt_deg, vessel.danger_deg
                    );
                } else {
                    info!(
                        "[seminar] tip-over threshold cleared: vessel={} tilt={:.1}° limit={:.1}°",
                        vessel.label, vessel.tilt_deg, vessel.danger_deg
                    );
                }
                seminar.tipped = tip_over;
            }

            if let Some(slope_deg) = trace_inputs
                .surface
                .slope_at(
                    lunco_spatial::coords::GridPos(vessel.pose.display_position()),
                    1.0,
                )
                .map(|slope| slope.to_degrees() as f32)
            {
                let new_max = seminar
                    .max_slope_deg
                    .is_none_or(|previous| slope_deg > previous + 0.5);
                if new_max {
                    seminar.max_slope_deg = Some(slope_deg);
                    info!(
                        "[seminar] terrain slope: vessel={} instantaneous={:.1}° maximum={:.1}°",
                        vessel.label, slope_deg, slope_deg
                    );
                }
            }

            let RuntimeSurfaceRootCache { roots, .. } = &mut *runtime_surface_roots;
            if let Some(surface) = roots.iter().find(|surface| surface.entity == vessel.entity) {
                runtime
                    .preparation
                    .attach_driven(&surface.surface_id, vessel);
            }
        } else {
            seminar.current_vessel = None;
            seminar.last_label = None;
            seminar.tipped = false;
            seminar.max_slope_deg = None;
        }
    }

    if update_schema {
        let _span = bevy::log::info_span!("exposure_publish_schema").entered();
        publish_lunica_schema_exposure(
            &mut runtime.exposures,
            &runtime.selected,
            &queries.usd_paths,
            &runtime.stages,
            &runtime.canonical,
        );
    }
    if update_celestial {
        let _span = bevy::log::info_span!("exposure_publish_celestial").entered();
        publish_celestial_capability(
            &mut runtime.exposures,
            &runtime.bodies,
            runtime.orbital_pin.as_deref(),
            &runtime.local_avatar,
            &queries.avatar,
            &geo.surface_pose,
            &queries.site_anchors,
            runtime.frame_index.as_deref(),
            &queries.parents,
            &queries.grids,
            &queries.spatial,
            workspace.as_deref(),
        );
    }
    if update_overlay {
        let _span = bevy::log::info_span!("exposure_publish_overlay").entered();
        publish_runtime_overlay_exposures(&mut runtime.exposures, &overlays);
    }
}

fn publish_celestial_capability(
    exposures: &mut EngineExposures,
    bodies: &Query<&CelestialBody>,
    orbital_pin: Option<&OrbitalViewPin>,
    local_avatar: &TheLocalEmbodiment,
    avatars: &Query<&ControlLink, (With<Embodiment>, With<LocalEmbodiment>)>,
    surface_pose: &lunco_celestial_spatial_core::SurfacePoseQuery,
    site_anchors: &Query<Entity, With<lunco_celestial::geo::SiteAnchor>>,
    frame_index: Option<&lunco_celestial_spatial_core::ReferenceFrameIndex>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
) {
    let mut moon = false;
    let mut earth = false;
    for body in bodies.iter() {
        match body.ephemeris_id {
            301 => moon = true,
            399 => earth = true,
            _ => {}
        }
    }

    let active_body = orbital_pin.filter(|pin| pin.active).map(|pin| pin.body);
    let local_target = local_avatar
        .0
        .and_then(|avatar| avatars.get(avatar).ok())
        .map(|controller| controller.target);
    let local_surface_pose = local_target.and_then(|target| surface_pose.get(target));
    let site_surface_pose = site_anchors
        .single()
        .ok()
        .and_then(|site| surface_pose.get(site));
    let site_orbit_position = site_surface_pose
        .filter(|pose| pose.body == lunco_celestial::ephemeris_id::MOON)
        .and_then(|pose| {
            let index = frame_index?;
            lunco_celestial_spatial_core::transform_pose_between_reference_frames(
                pose.body_fixed_position.0,
                DQuat::IDENTITY,
                lunco_celestial::ReferenceFrame::BodyFixed { body: pose.body },
                lunco_celestial::ReferenceFrame::EclipticJ2000 { center: pose.body },
                index,
                q_parents,
                q_grids,
                q_spatial,
            )
            .map(|(position, _)| position)
        })
        .filter(|position| position.is_finite());
    let lunar_map = project_lunar_map(
        twin_setting_is_enabled(workspace, LUNAR_MAP_SETTING_KEY),
        moon,
        active_body,
        local_surface_pose,
    );
    let mut ui = exposures.writer("celestial-view");
    ui.visible(moon || earth);
    ui.property("body_moon_present", moon);
    ui.property("body_earth_present", earth);
    ui.property("active_body_id", f64::from(active_body.unwrap_or_default()));
    ui.property(
        "mission_view_available",
        active_body == Some(lunco_celestial::ephemeris_id::MOON) && site_orbit_position.is_some(),
    );
    if let Some(position) = site_orbit_position {
        ui.property(
            "site_orbit_position_m",
            ExposureValue::Array(vec![
                ExposureValue::Number(position.x),
                ExposureValue::Number(position.y),
                ExposureValue::Number(position.z),
            ]),
        );
    } else {
        ui.remove_property("site_orbit_position_m");
    }
    ui.property("map_display", lunar_map.display);
    ui.property("map_status", lunar_map.status);
    ui.property("map_coordinates", lunar_map.coordinates);
    ui.property("map_altitude", lunar_map.altitude);
    ui.property("map_marker_display", lunar_map.marker_display);
    ui.property("map_marker_left", lunar_map.marker_left);
    ui.property("map_marker_top", lunar_map.marker_top);
}

/// The domain-neutral snapshot required by the authored lunar map.
///
/// The map is an equirectangular presentation of the canonical body-fixed
/// geodetic pose. Longitude wraps at the authored atlas seam (-180/180°),
/// while latitude is clamped only at the physical poles. Invalid or
/// non-lunar poses never produce a marker, so the UI cannot display a stale or
/// fabricated location.
#[derive(Debug, PartialEq)]
struct LunarMapProjection {
    display: &'static str,
    status: &'static str,
    coordinates: String,
    altitude: String,
    marker_display: &'static str,
    marker_left: String,
    marker_top: String,
}

impl LunarMapProjection {
    fn hidden() -> Self {
        Self {
            display: "none",
            status: "MOON UNAVAILABLE",
            coordinates: "—".into(),
            altitude: "—".into(),
            marker_display: "none",
            marker_left: "0%".into(),
            marker_top: "0%".into(),
        }
    }
}

fn twin_setting_is_enabled(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    key: &str,
) -> bool {
    let Some(workspace) = workspace else {
        return false;
    };
    let Some(twin_id) = workspace.active_twin else {
        return false;
    };
    matches!(
        workspace
            .twin(twin_id)
            .and_then(|twin| twin.manifest.as_ref())
            .and_then(|manifest| manifest.setting(key)),
        Some(lunco_twin::TwinSettingValue::Bool(true))
    )
}

fn project_lunar_map(
    map_visible: bool,
    moon_present: bool,
    active_body: Option<i32>,
    pose: Option<lunco_celestial_spatial_core::SurfacePose>,
) -> LunarMapProjection {
    if !map_visible || !moon_present {
        return LunarMapProjection::hidden();
    }

    let Some(pose) = pose else {
        return LunarMapProjection {
            display: "flex",
            status: if active_body == Some(301) {
                "AWAITING LUNAR FIX"
            } else {
                "NO LUNAR FIX"
            },
            coordinates: "LAT — · LON —".into(),
            altitude: "ALT —".into(),
            marker_display: "none",
            marker_left: "0%".into(),
            marker_top: "0%".into(),
        };
    };

    let geo = pose.geodetic;
    if pose.body != 301
        || !geo.lat_deg.is_finite()
        || !geo.lon_deg.is_finite()
        || !geo.height_m.is_finite()
    {
        return LunarMapProjection {
            display: "flex",
            status: "NO LUNAR FIX",
            coordinates: "LAT — · LON —".into(),
            altitude: "ALT —".into(),
            marker_display: "none",
            marker_left: "0%".into(),
            marker_top: "0%".into(),
        };
    }

    let left = ((geo.lon_deg + 180.0).rem_euclid(360.0) / 360.0 * 100.0).clamp(0.0, 100.0);
    let top = ((90.0 - geo.lat_deg.clamp(-90.0, 90.0)) / 180.0 * 100.0).clamp(0.0, 100.0);
    LunarMapProjection {
        display: "flex",
        status: "SURFACE FIX",
        coordinates: format!("LAT {:+.2}° · LON {:+.2}°", geo.lat_deg, geo.lon_deg),
        altitude: format!("ALT {:+.0} m", geo.height_m),
        marker_display: "flex",
        marker_left: format!("{left:.2}%"),
        marker_top: format!("{top:.2}%"),
    }
}

/// Publish the authored flight-control summary for a selected schema root.
///
/// This is the recorder-safe counterpart of the workbench connection canvas.
/// It reads the composed stage, honours only typed schemaNode/schemaColumn/
/// schemaRow/schemaRole properties, and derives the signal list from real USD
/// attribute connections. The surface is deliberately presentation-only: it
/// cannot affect simulation state and it does not classify prims from paths.
fn publish_lunica_schema_exposure(
    exposures: &mut EngineExposures,
    selected: &SelectedEntities,
    q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
) -> bool {
    let mut ui = exposures.writer("lunica-schema");
    ui.visible(false);
    ui.property("title", "FLIGHT CONTROL / CONNECTIONS");
    ui.property("scope", "Select an authored schema root");
    ui.property("count", "0 authored blocks");
    ui.property("note", "Typed USD nodes and their authored connections");
    for column in 0..4 {
        for row in 0..2 {
            ui.property(format!("slot_{column}_{row}_title"), "");
            ui.property(format!("slot_{column}_{row}_role"), "");
            ui.property(format!("slot_{column}_{row}_visible"), false);
        }
    }
    for index in 0..8 {
        ui.property(format!("wire_{index}"), "");
        ui.property(format!("wire_{index}_visible"), false);
    }

    let Some(root) = selected.primary() else {
        return false;
    };
    let Ok((_, root_path)) = q_paths.get(root) else {
        return false;
    };
    let Some(stage_asset) = stages.get(&root_path.stage_handle) else {
        return false;
    };
    let (reader, _generation) = canonical.reader_for(root_path.stage_handle.id(), stage_asset);
    let reader: &dyn UsdReadObject = &reader;
    let Ok(root_sdf) = SdfPath::new(&root_path.path) else {
        return false;
    };
    if reader.boolean(&root_sdf, "lunco:ui:schemaRoot") != Some(true) {
        return false;
    }

    #[derive(Clone)]
    struct SchemaCard {
        path: String,
        title: String,
        role: String,
        column: i32,
        row: i32,
    }

    let root_prefix = format!("{}/", root_path.path.trim_end_matches('/'));
    let mut cards = Vec::new();
    for path in reader.prim_paths() {
        let path_text = path.to_string();
        if path_text != root_path.path && !path_text.starts_with(&root_prefix) {
            continue;
        }
        let active = match reader.is_active(&path) {
            Ok(active) => active,
            Err(error) => {
                error!("schema projection cannot read native activity for {path}: {error}");
                return false;
            }
        };
        if !active || reader.boolean(&path, "lunco:ui:schemaNode") != Some(true) {
            continue;
        }
        let title = reader
            .text(&path, "ui:displayName")
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| {
                path_text
                    .rsplit('/')
                    .next()
                    .filter(|leaf| !leaf.is_empty())
                    .unwrap_or("USD block")
                    .to_owned()
            });
        cards.push(SchemaCard {
            path: path_text,
            title,
            role: reader
                .text(&path, "lunco:ui:schemaRole")
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| "Connected USD block".to_owned()),
            column: reader.integer(&path, "lunco:ui:schemaColumn").unwrap_or(0),
            row: reader.integer(&path, "lunco:ui:schemaRow").unwrap_or(0),
        });
    }
    cards.sort_by_key(|card| (card.column, card.row, card.path.clone()));
    if cards.is_empty() {
        return false;
    }

    let card_names: HashMap<String, String> = cards
        .iter()
        .map(|card| (card.path.clone(), card.title.clone()))
        .collect();
    for card in &cards {
        if (0..4).contains(&card.column) && (0..2).contains(&card.row) {
            ui.property(
                format!("slot_{}_{}_title", card.column, card.row),
                card.title.clone(),
            );
            ui.property(
                format!("slot_{}_{}_role", card.column, card.row),
                card.role.clone(),
            );
            ui.property(format!("slot_{}_{}_visible", card.column, card.row), true);
        }
    }

    let mut wires = BTreeSet::new();
    for card in &cards {
        let Ok(target) = SdfPath::new(&card.path) else {
            continue;
        };
        for attr in reader.attr_names(&target) {
            if !attr.starts_with("inputs:") {
                continue;
            }
            for source in reader.connections(&target, &attr) {
                let Some((source_prim, _)) = source.rsplit_once('.') else {
                    continue;
                };
                let Some(source_name) = card_names.get(source_prim) else {
                    continue;
                };
                wires.insert(format!("{source_name}  →  {}", card.title));
            }
        }
    }

    ui.visible(true);
    ui.property(
        "scope",
        root_path.path.rsplit('/').next().unwrap_or("schema"),
    );
    ui.property("count", format!("{} authored blocks", cards.len()));
    ui.property(
        "note",
        "Signals are the live USD connections between these blocks",
    );
    for (index, wire) in wires.into_iter().take(8).enumerate() {
        ui.property(format!("wire_{index}"), wire);
        ui.property(format!("wire_{index}_visible"), true);
    }
    true
}

/// Cached authored runtime-surface topology. The USD revision is the authoritative
/// invalidation boundary; entity IDs remain valid until that same projection
/// changes, so a motion-only publication never scans every USD prim again.
#[derive(Resource, Default)]
pub(crate) struct RuntimeSurfaceRootCache {
    revision: Option<u64>,
    active_root: Option<Entity>,
    initialized: bool,
    roots: Vec<AuthoredRuntimeSurface>,
    public_output_names: HashMap<Entity, Option<Arc<HashSet<String>>>>,
    participant_inventory: HashMap<Entity, Vec<Entity>>,
    participant_snapshots: HashMap<Entity, (u32, Arc<ParticipantFacts>)>,
    telemetry_inventory: HashMap<Entity, Vec<AuthoredTelemetryChannel>>,
    retired_surface_ids: Vec<String>,
    surface_ids: SurfaceIdIndex,
}

impl SceneResource for RuntimeSurfaceRootCache {}

/// Each projected prim's authored `lunco:ui:surfaceId`, kept between refreshes so an edit rereads only the prims
/// it changed instead of every prim of the scene.
type SurfaceIdIndex = lunco_usd_bevy_scene::prim_fact_cache::PrimFactCache<Option<String>>;

/// Record what each projected change batch changed, for the next surface refresh.
fn collect_surface_id_changes(
    mut batches: MessageReader<lunco_usd_bevy_scene::UsdSceneChangeBatch>,
    mut cache: ResMut<RuntimeSurfaceRootCache>,
) {
    for batch in batches.read() {
        cache.surface_ids.record(batch);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AuthoredRuntimeSurface {
    entity: Entity,
    surface_id: String,
    visibility_mode: String,
    programs: Vec<AuthoredRuntimeProgram>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AuthoredRuntimeProgram {
    path: String,
    entity: Option<Entity>,
    implementation_source: String,
    source: String,
}

impl RuntimeSurfaceRootCache {
    fn invalidate_inventory(&mut self) {
        self.participant_inventory.clear();
        self.participant_snapshots.clear();
        self.telemetry_inventory.clear();
        self.public_output_names.clear();
    }

    fn refresh(
        &mut self,
        revision: Option<u64>,
        scene_mount: &SceneMountState,
        prim_index: &UsdPrimIndex,
        q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
        q_parents: &Query<&ChildOf>,
        q_scene_roots: &Query<(), With<lunco_usd_bevy_scene::UsdSceneRoot>>,
        q_entities: &lunco_usd_bevy_scene::SceneMembers,
        stages: &Assets<UsdStageAsset>,
        canonical: &CanonicalStages,
    ) {
        let active_root = scene_mount.active_root();
        if self.initialized && self.revision == revision && self.active_root == active_root {
            return;
        }
        let previous = self
            .roots
            .iter()
            .map(|root| root.surface_id.clone())
            .collect::<HashSet<_>>();
        self.roots = authored_runtime_surfaces(
            &mut self.surface_ids,
            scene_mount,
            prim_index,
            q_paths,
            q_parents,
            q_scene_roots,
            q_entities,
            stages,
            canonical,
        );
        self.roots
            .sort_by(|left, right| left.surface_id.cmp(&right.surface_id));
        self.invalidate_inventory();
        let current = self
            .roots
            .iter()
            .map(|root| root.surface_id.clone())
            .collect::<HashSet<_>>();
        self.retired_surface_ids = previous.difference(&current).cloned().collect();
        self.revision = revision;
        self.active_root = active_root;
        self.initialized = true;
    }
}

/// Publish responses for explicitly authored runtime surfaces.
///
/// Surface identity and visibility mode come from composed USD. This keeps the
/// engine independent of a fixed set of product models, surface names, or
/// surface slots.
fn queue_runtime_surfaces(
    exposures: &mut EngineExposures,
    preparation: &mut RuntimeExposurePreparation,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&lunco_core::CatalogEntryId>,
    q_gid: &Query<&GlobalEntityId>,
    q_sim: &Query<(Entity, Ref<SimComponent>)>,
    q_paused: &Query<&lunco_core::SimulationObjectPaused>,
    signals: &SignalRegistry,
    q_channels: &Query<(
        Entity,
        &lunco_telemetry_core::Parameter,
        Option<&lunco_core::markers::Callsign>,
    )>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_vel: &Query<&LinearVelocity>,
    q_angvel: &Query<&AngularVelocity>,
    q_rotation: &Query<&Rotation>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
    q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
    roots: &[AuthoredRuntimeSurface],
    public_output_names: &mut HashMap<Entity, Option<Arc<HashSet<String>>>>,
    participant_inventory: &mut HashMap<Entity, Vec<Entity>>,
    participant_snapshots: &mut HashMap<Entity, (u32, Arc<ParticipantFacts>)>,
    telemetry_inventory: &mut HashMap<Entity, Vec<AuthoredTelemetryChannel>>,
    retired_surface_ids: &[String],
    sessions: &lunco_core_session::SessionRegistry,
    local_session: lunco_command_contracts::SessionId,
    q_inputs: &Query<&InputPorts>,
    surface_pose: &lunco_celestial_spatial_core::SurfacePoseQuery,
    progress: Option<&lunco_core_runtime::SimulationProgress>,
    runtime_context: lunco_core::RuntimeExecutionContext,
) {
    for surface_id in retired_surface_ids {
        preparation.retire(surface_id, exposures);
    }

    for root in roots {
        let subject = q_gid.get(root.entity).ok().copied();
        // A surface authored under a vessel, such as its instrument display,
        // follows that vessel: the nearest controlled ancestor decides.
        let owner = std::iter::successors(Some(root.entity), |&entity| {
            q_parents.get(entity).ok().map(ChildOf::parent)
        })
        .filter_map(|entity| q_gid.get(entity).ok())
        .find_map(|gid| sessions.owner_of(gid.get()));
        let control_claimed = owner.is_some();
        let control_owner = owner
            .map(|owner| {
                if owner == local_session {
                    "local"
                } else {
                    "remote"
                }
            })
            .unwrap_or("none");
        let telemetry = {
            let _span = bevy::log::info_span!("exposure_runtime_surface_telemetry").entered();
            let channels = telemetry_inventory
                .entry(root.entity)
                .or_insert_with(|| authored_telemetry_channels(root.entity, q_parents, q_channels));
            resolve_authored_telemetry(channels, signals)
        };
        let participant_ids = participant_inventory.entry(root.entity).or_insert_with(|| {
            let mut ids = q_sim
                .iter()
                .filter_map(|(entity, _)| {
                    is_owned_by_vessel(entity, root.entity, q_parents).then_some(entity)
                })
                .collect::<Vec<_>>();
            ids.sort_by_key(|&entity| {
                q_paths
                    .get(entity)
                    .map(|(_, path)| path.path.clone())
                    .unwrap_or_default()
            });
            ids
        });
        queue_runtime_surface(
            exposures,
            preparation,
            &root.surface_id,
            root.entity,
            subject,
            control_owner,
            control_claimed,
            &root.visibility_mode,
            &root.programs,
            public_output_names,
            participant_ids,
            participant_snapshots,
            telemetry,
            q_name,
            q_callsign,
            q_catalog_id,
            q_gid,
            q_sim,
            q_paused,
            q_inputs,
            q_parents,
            q_grids,
            q_vel,
            q_angvel,
            q_rotation,
            q_spatial,
            q_paths,
            stages,
            canonical,
            surface_pose,
            progress,
            runtime_context,
        );
    }
}

fn queue_runtime_surface(
    exposures: &mut EngineExposures,
    preparation: &mut RuntimeExposurePreparation,
    namespace: &str,
    root: Entity,
    subject: Option<GlobalEntityId>,
    control_owner: &str,
    control_claimed: bool,
    visibility_mode: &str,
    authored_programs: &[AuthoredRuntimeProgram],
    public_output_names: &mut HashMap<Entity, Option<Arc<HashSet<String>>>>,
    participant_ids: &[Entity],
    participant_snapshots: &mut HashMap<Entity, (u32, Arc<ParticipantFacts>)>,
    telemetry: Vec<PublicTelemetryValue>,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&lunco_core::CatalogEntryId>,
    q_gid: &Query<&GlobalEntityId>,
    q_sim: &Query<(Entity, Ref<SimComponent>)>,
    q_paused: &Query<&lunco_core::SimulationObjectPaused>,
    q_inputs: &Query<&InputPorts>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_vel: &Query<&LinearVelocity>,
    q_angvel: &Query<&AngularVelocity>,
    q_rotation: &Query<&Rotation>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
    q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
    surface_pose: &lunco_celestial_spatial_core::SurfacePoseQuery,
    progress: Option<&lunco_core_runtime::SimulationProgress>,
    runtime_context: lunco_core::RuntimeExecutionContext,
) {
    let facts = {
        let _span = bevy::log::info_span!("exposure_runtime_surface_facts").entered();
        runtime_ui_facts(
            namespace,
            Some(root),
            subject,
            control_owner,
            control_claimed,
            visibility_mode,
            authored_programs,
            public_output_names,
            participant_ids,
            participant_snapshots,
            q_name,
            q_callsign,
            q_catalog_id,
            q_gid,
            q_sim,
            q_paused,
            q_inputs,
            q_parents,
            q_vel,
            q_angvel,
            q_rotation,
            q_grids,
            q_spatial,
            q_paths,
            stages,
            canonical,
            &telemetry,
            surface_pose,
            progress,
        )
    };
    preparation.queue(
        ProjectionInput {
            namespace: namespace.to_owned(),
            identity: InputIdentity::Runtime {
                entity: root,
                subject,
                control_owner: control_owner.to_owned(),
            },
            facts,
            context: runtime_context,
            telemetry,
            driven: None,
        },
        exposures,
    );
}

/// Discover roots that explicitly opt into a runtime surface.
///
/// The surface ID and visibility mode are authored USD data, not a list of
/// vehicle paths or a slot convention in Rust. A Twin can bind any model to any
/// registered runtime surface without an engine change.
fn authored_runtime_surfaces(
    index: &mut SurfaceIdIndex,
    scene_mount: &SceneMountState,
    prim_index: &UsdPrimIndex,
    q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
    q_parents: &Query<&ChildOf>,
    q_scene_roots: &Query<(), With<lunco_usd_bevy_scene::UsdSceneRoot>>,
    q_entities: &lunco_usd_bevy_scene::SceneMembers,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
) -> Vec<AuthoredRuntimeSurface> {
    let mut roots = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut seen_surface_ids = HashSet::new();
    for (entity, prim_path) in q_paths.iter() {
        let stage = prim_path.stage_handle.id();
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            continue;
        };
        let (reader, generation) = canonical.reader_for(stage, stage_asset);
        let reader: &dyn UsdReadObject = &reader;
        let surface_id = index.fact(entity, stage, generation, &prim_path.path, || {
            SdfPath::new(&prim_path.path).ok().and_then(|path| {
                reader
                    .text(&path, "lunco:ui:surfaceId")
                    .filter(|surface_id| !surface_id.trim().is_empty())
            })
        });
        let Some(surface_id) = surface_id else {
            continue;
        };
        let Ok(path) = SdfPath::new(&prim_path.path) else {
            continue;
        };
        if !is_active_scene_entity(entity, scene_mount, q_parents, q_scene_roots, q_entities) {
            continue;
        }
        if !accept_runtime_surface_identity(
            &mut seen_paths,
            prim_path.stage_handle.id(),
            &prim_path.path,
        ) {
            warn!(
                "[runtime-ui] duplicate ECS projection for authored surface root {}; keeping one active projection",
                prim_path.path
            );
            continue;
        }
        if !seen_surface_ids.insert(surface_id.clone()) {
            warn!(
                surface_id,
                "[runtime-ui] duplicate active surface identity; keeping the first authored root"
            );
            continue;
        }
        roots.push(AuthoredRuntimeSurface {
            entity,
            surface_id,
            visibility_mode: reader
                .text(&path, "lunco:ui:visibilityMode")
                .unwrap_or_else(|| "possessed".to_owned()),
            programs: authored_runtime_programs(
                prim_path.stage_handle.id(),
                reader,
                &path,
                prim_index,
                scene_mount,
                q_parents,
                q_scene_roots,
                q_entities,
            ),
        });
    }
    index.finish_full_pass();
    roots
}

/// Return true only for an entity owned by the active scene mount.
///
/// Preview prims intentionally retain ordinary USD components so they render,
/// but their root carries `UsdPreviewOnly` rather than `UsdSceneRoot`. The
/// mount state additionally invalidates outgoing roots before deferred despawn
/// and excludes additive document roots from operator-facing exposures.
fn is_active_scene_entity(
    entity: Entity,
    scene_mount: &SceneMountState,
    q_parents: &Query<&ChildOf>,
    q_scene_roots: &Query<(), With<lunco_usd_bevy_scene::UsdSceneRoot>>,
    q_entities: &lunco_usd_bevy_scene::SceneMembers,
) -> bool {
    scene_root_ancestor(entity, q_scene_roots, q_parents, q_entities)
        .is_ok_and(|root| is_active_scene_root(scene_mount, root))
}

fn is_active_scene_root(scene_mount: &SceneMountState, root: Option<Entity>) -> bool {
    root.is_some_and(|root| scene_mount.active_root() == Some(root))
}

fn accept_runtime_surface_identity(
    seen: &mut HashSet<(AssetId<UsdStageAsset>, String)>,
    stage_id: AssetId<UsdStageAsset>,
    path: &str,
) -> bool {
    seen.insert((stage_id, path.to_owned()))
}

fn authored_output_names(
    entity: Entity,
    q_paths: &Query<(Entity, &lunco_usd_bevy_scene::UsdPrimPath)>,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
) -> Option<std::collections::HashSet<String>> {
    let (_, prim_path) = q_paths.get(entity).ok()?;
    let stage_asset = stages.get(&prim_path.stage_handle)?;
    let (reader, _generation) = canonical.reader_for(prim_path.stage_handle.id(), stage_asset);
    let reader: &dyn UsdReadObject = &reader;
    let path = SdfPath::new(&prim_path.path).ok()?;
    let names = reader
        .attr_names(&path)
        .into_iter()
        .filter_map(|name| name.strip_prefix("outputs:").map(str::to_owned))
        .collect::<std::collections::HashSet<_>>();
    (!names.is_empty()).then_some(names)
}

fn cached_public_output_names(
    cache: &mut HashMap<Entity, Option<Arc<HashSet<String>>>>,
    entity: Entity,
    load: impl FnOnce() -> Option<HashSet<String>>,
) -> Option<Arc<HashSet<String>>> {
    cache
        .entry(entity)
        .or_insert_with(|| load().map(Arc::new))
        .clone()
}

fn authored_runtime_programs(
    stage_id: AssetId<UsdStageAsset>,
    reader: &dyn UsdReadObject,
    root: &SdfPath,
    prim_index: &UsdPrimIndex,
    scene_mount: &SceneMountState,
    q_parents: &Query<&ChildOf>,
    q_scene_roots: &Query<(), With<lunco_usd_bevy_scene::UsdSceneRoot>>,
    q_entities: &lunco_usd_bevy_scene::SceneMembers,
) -> Vec<AuthoredRuntimeProgram> {
    // A surface may own programs directly, or bind them through the generic
    // USD `programs` relationship. The latter keeps programs in a separate
    // authored route/program asset while preserving a dynamic HUD.
    let mut program_paths = reader
        .children(root)
        .into_iter()
        .filter(|path| reader.has_api_schema(path, "LunCoProgramAPI"))
        .collect::<Vec<_>>();
    for path in reader.rel_targets(root, "programs") {
        if !program_paths.iter().any(|candidate| candidate == &path)
            && reader.has_api_schema(&path, "LunCoProgramAPI")
        {
            program_paths.push(path);
        }
    }

    let mut programs = program_paths
        .into_iter()
        .map(|path| {
            let path_text = path.as_str().to_owned();
            let implementation_source = reader
                .text(&path, "info:implementationSource")
                .unwrap_or_default();
            let source = reader
                .asset(&path, "info:sourceAsset")
                .or_else(|| reader.text(&path, "info:id"))
                .or_else(|| reader.text(&path, "info:sourceCode"))
                .unwrap_or_default();
            let entity = prim_index
                .in_stage(stage_id, &path_text)
                .iter()
                .copied()
                .find(|&candidate| {
                    is_active_scene_entity(
                        candidate,
                        scene_mount,
                        q_parents,
                        q_scene_roots,
                        q_entities,
                    )
                });
            AuthoredRuntimeProgram {
                path: path_text,
                entity,
                implementation_source,
                source,
            }
        })
        .collect::<Vec<_>>();
    programs.sort_by(|left, right| left.path.cmp(&right.path));
    programs
}

fn publish_runtime_overlay_exposures(
    exposures: &mut EngineExposures,
    overlays: &RuntimeOverlayInputs,
) {
    {
        let mut terrain = exposures.writer("terrain-progress");
        let terrain_active = overlays
            .terrain
            .as_deref()
            .is_some_and(|status| status.active && !status.user_dismissed);
        terrain.visible(terrain_active);
        if let Some(status) = overlays.terrain.as_deref() {
            let title = if status.site.is_empty() {
                status.phase.label().to_owned()
            } else {
                format!("{} — {}", status.phase.label(), status.site)
            };
            terrain.property("title", title);
            terrain.property("caption", status.phase.caption());
            terrain.property(
                "progress_width",
                status.fraction.map_or_else(
                    || "0%".to_owned(),
                    |fraction| format!("{:.1}%", fraction * 100.0),
                ),
            );
            terrain.property(
                "progress_text",
                status.fraction.map_or_else(
                    || "working…".to_owned(),
                    |fraction| format!("{:.0}%", fraction * 100.0),
                ),
            );
        }
    }

    #[cfg(feature = "networking")]
    {
        let mut scenario = exposures.writer("scenario-download");
        let active = overlays
            .scenario
            .as_deref()
            .is_some_and(|status| status.active);
        scenario.visible(active);
        if let Some(status) = overlays.scenario.as_deref() {
            scenario.property(
                "title",
                if status.name.is_empty() {
                    "Downloading scenario".to_owned()
                } else {
                    format!("Downloading {}", status.name)
                },
            );
            scenario.property(
                "asset_count",
                format!("{} / {} assets", status.assets_done, status.assets_total),
            );
            scenario.property(
                "progress_width",
                status.fraction().map_or_else(
                    || "0%".to_owned(),
                    |fraction| format!("{:.1}%", fraction * 100.0),
                ),
            );
            scenario.property(
                "progress_text",
                format!(
                    "{:.1} / {:.1} MB",
                    status.bytes_done as f64 / (1024.0 * 1024.0),
                    status.bytes_total as f64 / (1024.0 * 1024.0)
                ),
            );
        }
    }
}

/// Publish the current camera fact at the lifecycle boundary that changed it.
/// This observer is deliberately separate from the continuous vessel exposure
/// cadence: a camera switch must not be rediscovered by a per-tick poll.
pub(crate) fn on_camera_selection_status_changed(
    _trigger: On<lunco_usd_bevy_camera::camera_switch::CameraSelectionStatusChanged>,
    delegated: Option<Res<PresentationExposuresDelegated>>,
    presented: Option<Res<lunco_usd_bevy_camera::camera_switch::CameraSelectionPresented>>,
    time: Res<Time<Real>>,
    status: Res<lunco_usd_bevy_camera::camera_switch::CameraSelectionStatus>,
    mut exposures: ResMut<EngineExposures>,
    mut preparation: ResMut<RuntimeExposurePreparation>,
) {
    // A delegated World publishes the camera fact only once the presenting
    // World has sent its selection (PresentCameraSelection): its scripts read
    // the camera the window shows, never one this World guessed.
    if delegated.is_some()
        && presented
            .is_none()
    {
        return;
    }
    queue_camera_exposure(
        &mut preparation,
        &mut exposures,
        &status,
        presentation_execution_context(&time, lunco_core::RuntimePhase::Event),
    );
}

/// Seed the retained camera surface once when the host starts. Subsequent
/// updates arrive only through `CameraSelectionStatusChanged`.
pub(crate) fn publish_initial_camera_exposure(
    time: Res<Time<Real>>,
    status: Res<lunco_usd_bevy_camera::camera_switch::CameraSelectionStatus>,
    mut exposures: ResMut<EngineExposures>,
    mut preparation: ResMut<RuntimeExposurePreparation>,
) {
    queue_camera_exposure(
        &mut preparation,
        &mut exposures,
        &status,
        presentation_execution_context(&time, lunco_core::RuntimePhase::Initialization),
    );
}

fn queue_camera_exposure(
    preparation: &mut RuntimeExposurePreparation,
    exposures: &mut EngineExposures,
    status: &lunco_usd_bevy_camera::camera_switch::CameraSelectionStatus,
    runtime_context: lunco_core::RuntimeExecutionContext,
) {
    // Keep the full path as the authoritative fact for Rhai/diagnostics, and
    // derive one deterministic identity label for compact status surfaces.
    // Selection policy remains in Rhai/the typed camera command path.
    let active_name = status.active_name.as_deref().unwrap_or("");
    let labels = lunco_camera_core::camera_display_labels(&status.cameras);
    let active_label = status
        .active_name
        .as_ref()
        .and_then(|active| status.cameras.iter().position(|name| name == active))
        .and_then(|index| labels.get(index).cloned())
        .unwrap_or_else(|| active_name.to_owned());
    let group_paths: Vec<_> = status
        .camera_group_paths
        .values()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let group_labels: std::collections::BTreeMap<_, _> = group_paths
        .iter()
        .cloned()
        .zip(lunco_camera_core::camera_display_labels(&group_paths))
        .collect();
    let cameras = status
        .cameras
        .iter()
        .zip(labels)
        .map(|(name, label)| {
            HookValue::map([
                ("name", HookValue::str(name.clone())),
                ("label", HookValue::str(label)),
                (
                    "group",
                    HookValue::str(
                        status
                            .camera_group_paths
                            .get(name)
                            .and_then(|path| group_labels.get(path))
                            .cloned()
                            .unwrap_or_else(|| "Scene views".to_owned()),
                    ),
                ),
            ])
        })
        .collect();
    let facts = HookValue::map([
        ("surface_id", HookValue::str("camera-status")),
        ("active_name", HookValue::str(active_name)),
        ("active_label", HookValue::str(active_label.clone())),
        ("driven", HookValue::str(preparation.camera_driven.clone())),
        ("cameras", HookValue::Array(cameras)),
        ("avatar_available", HookValue::Bool(status.avatar_available)),
        (
            "director_available",
            HookValue::Bool(status.director_available),
        ),
        (
            "error",
            status
                .last_error
                .as_ref()
                .map_or(HookValue::Unit, |error| HookValue::str(error.clone())),
        ),
    ]);
    exposures.retain_across_scenes("camera-status");
    preparation.queue(
        ProjectionInput {
            namespace: "camera-status".to_owned(),
            identity: InputIdentity::Camera,
            facts: ProjectionFacts::Ready(facts),
            context: runtime_context,
            telemetry: Vec::new(),
            driven: None,
        },
        exposures,
    );
}

fn percent(value: f32) -> String {
    format!("{:.2}%", value.clamp(0.0, 100.0))
}

fn link_snapshot(
    link: Option<&LinkInfo>,
    muted: &str,
    ok: &str,
    danger: &str,
) -> (&'static str, String, String, String, String, String, String) {
    let Some(link) = link else {
        return (
            "none",
            "NO LINK".into(),
            "—".into(),
            "—".into(),
            "—".into(),
            "none".into(),
            muted.to_string(),
        );
    };

    if link.no_peers {
        return (
            "flex",
            "NO PEERS".into(),
            "—".into(),
            "—".into(),
            "—".into(),
            "none".into(),
            muted.to_string(),
        );
    }

    let range = if link.range_m >= 10_000.0 {
        format!("{:.0} km", link.range_m / 1000.0)
    } else {
        format!("{:.0} m", link.range_m)
    };
    let elevation = link
        .elevation_deg
        .map_or_else(|| "—".to_string(), |e| format!("{e:+.0}°"));
    let los_display = if link.connected { "none" } else { "flex" };
    let color = if link.connected { ok } else { danger };

    (
        "flex",
        if link.connected { "LINK" } else { "NO LINK" }.into(),
        link.peer_label.clone(),
        range,
        elevation,
        los_display.into(),
        color.to_string(),
    )
}

/// Publish the generic derived values for the driven-body surface.
///
/// This is the only domain-specific part of the first producer. It emits generic
/// properties and CSS state variables; no HUI, Flair, egui, or Bevy UI component
/// is touched here.
fn publish_vessel_values(
    ui: &mut ExposureSurface,
    v: &DrivenVessel,
    telemetry: &[PublicTelemetryValue],
) {
    let tilt_color = if v.tilt_deg >= v.danger_deg {
        "var(--danger-color)"
    } else if v.tilt_deg >= v.caution_deg {
        "var(--caution-color)"
    } else {
        "var(--ok-color)"
    };
    let danger_width = (v.danger_deg - v.caution_deg).max(0.0) / 45.0 * 100.0;
    let limits = if v.limits_derived {
        format!("slip {:.0}° · tip {:.0}°", v.caution_deg, v.danger_deg)
    } else {
        "generic limits".into()
    };

    ui.set_property("tilt_color", tilt_color);
    ui.set_property("tilt_marker", percent(v.tilt_deg / 45.0 * 100.0));
    ui.set_property("caution_width", percent(v.caution_deg / 45.0 * 100.0));
    ui.set_property("danger_start", percent(v.caution_deg / 45.0 * 100.0));
    ui.set_property("danger_width", percent(danger_width));
    ui.set_property("label", v.label.clone());
    ui.set_property("tilt", format!("{:.0}°", v.tilt_deg));
    ui.set_property("tilt_limits", limits);
    ui.set_property(
        "tilt_status",
        if v.tilt_deg >= v.danger_deg {
            "DANGER"
        } else if v.tilt_deg >= v.caution_deg {
            "CAUTION"
        } else {
            "STABLE"
        },
    );
    ui.set_property(
        "speed",
        v.speed
            .map_or_else(|| "—".into(), |speed| format!("{speed:.1}")),
    );
    ui.set_property("roll", format!("{:+.0}°", v.roll_deg));
    ui.set_property("pitch", format!("{:+.0}°", v.pitch_deg));
    ui.set_property("heading", format!("{:.0}°", v.heading_deg));

    if let Some(geo) = v.pose.geodetic() {
        ui.set_property("geo_display", "flex");
        ui.set_property("local_display", "none");
        let lat = if geo.lat_deg >= 0.0 { "N" } else { "S" };
        let lon = if geo.lon_deg >= 0.0 { "E" } else { "W" };
        ui.set_property(
            "geographic",
            format!(
                "{:.4}° {lat}  ·  {:.4}° {lon}",
                geo.lat_deg.abs(),
                geo.lon_deg.abs()
            ),
        );
    } else {
        ui.set_property("geo_display", "none");
        ui.set_property("local_display", "flex");
        ui.set_property(
            "local_position",
            format!(
                "E {:+.0}  ·  N {:+.0}",
                v.pose.display_position().x,
                -v.pose.display_position().z
            ),
        );
    }

    let (
        comms_display,
        comms_status,
        comms_peer,
        comms_range,
        comms_elevation,
        comms_los_display,
        comms_color,
    ) = link_snapshot(
        v.link.as_ref(),
        "var(--muted-color)",
        "var(--ok-color)",
        "var(--danger-color)",
    );
    ui.set_property("comms_display", comms_display);
    ui.set_property("comms_status", comms_status);
    ui.set_property("comms_peer", comms_peer);
    ui.set_property("comms_range", comms_range);
    ui.set_property("comms_elevation", comms_elevation);
    ui.set_property("comms_los_display", comms_los_display);
    ui.set_property("comms_color", comms_color);

    if telemetry.is_empty() {
        ui.set_property("telemetry_display", "none");
        ui.set_property("telemetry_summary", "TELEMETRY UNAVAILABLE");
    } else {
        ui.set_property("telemetry_display", "flex");
        ui.set_property("telemetry_summary", format_telemetry_summary(telemetry));
    }
}

fn format_telemetry_summary(values: &[PublicTelemetryValue]) -> String {
    values
        .iter()
        .map(|value| {
            let unit = value
                .unit
                .as_deref()
                .filter(|unit| !unit.is_empty())
                .map_or_else(String::new, |unit| format!(" {unit}"));
            format!("{} {:.1}{}", value.label, value.value, unit)
        })
        .collect::<Vec<_>>()
        .join(" | ")
}
