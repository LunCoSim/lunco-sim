//! UI-facing bridges from simulator state to the LunCoSim presentation layer.
//!
//! The application presentation owner keeps status, camera, terrain-shadow,
//! and environment integration outside the headless composition root.

use crate::terrain_horizon;
use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset};

pub(crate) fn register(app: &mut App) {
    app.add_observer(report_simulation_lifecycle);
    app.init_scene_resource::<RuntimeFaultStatus>().add_systems(
        Update,
        report_runtime_fault_status.run_if(fault_reports_changed),
    );
    app.init_resource::<TerrainStatusMirrorState>().add_systems(
        lunco_core::SceneTeardown,
        reset_terrain_status_mirror_on_scene_teardown,
    );
    app.init_resource::<ModelicaStatusMirrorState>()
        .add_systems(
            lunco_core::SceneTeardown,
            reset_modelica_status_mirror_on_scene_teardown,
        );
    app.add_systems(
        Update,
        report_terrain_generation_status
            .run_if(resource_exists::<lunco_status_core::status_bus::StatusBus>),
    );
    app.add_systems(
        PostUpdate,
        report_terrain_stream_status
            .after(lunco_terrain_surface::stream_viz::TerrainPresentationSet::PublishDemands)
            // What a recording could not complete in this frame holds its picture.
            .after(lunco_core_runtime::PresentationSettleSet)
            .run_if(resource_exists::<lunco_status_core::status_bus::StatusBus>),
    );
    app.add_systems(
        Update,
        report_scene_spawn_status
            .after(lunco_usd_bevy_scene::UsdVisualProjectionSet)
            .before(lunco_capture::screenshot::OfflineRecordingReadinessSet)
            .run_if(resource_exists::<lunco_status_core::status_bus::StatusBus>),
    );
    app.add_systems(
        PostUpdate,
        report_dome_environment_status
            .after(lunco_usd_bevy_light::dome::SkyPresentationSet)
            .run_if(resource_exists::<lunco_status_core::status_bus::StatusBus>),
    );
    app.add_systems(
        Update,
        report_modelica_status.run_if(resource_exists::<lunco_status_core::status_bus::StatusBus>),
    );
    app.add_systems(
        Update,
        start_camera_paths_when_recording_starts
            .run_if(resource_exists::<lunco_capture::screenshot::OfflineRecordingState>),
    );
    app.add_systems(
        Update,
        mirror_recording_to_terrain_frame_driven
            // The frame that starts a take can already be its first picture.
            .after(lunco_capture::screenshot::OfflineRecordingReadinessSet)
            .before(lunco_terrain_surface::stream_viz::update_lod_tiles)
            .run_if(resource_exists::<lunco_capture::screenshot::OfflineRecordingState>),
    );
    terrain_horizon::register(app);
    install_environment_projection_state(app);
    app.add_systems(
        Update,
        project_env_settings.in_set(lunco_core::RuntimeCycleSet::Visualization),
    );
    app.add_systems(
        Update,
        apply_authored_env
            .in_set(lunco_core::RuntimeCycleSet::Visualization)
            .run_if(authored_env_apply_due),
    );
}

/// Discrete time-owner facts feed the same history as all other status sources.
fn report_simulation_lifecycle(
    trigger: On<lunco_time::SimulationLifecycleChanged>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    use lunco_time::SimulationLifecycleTransition as T;
    let Some(mut bus) = bus else { return };
    let message = match trigger.event().transition {
        T::Started => "Simulation initialized",
        T::Paused => "Simulation paused",
        T::Unpaused => "Simulation unpaused",
        T::Stopped => "Simulation stopped",
    };
    bus.push(
        "Simulation",
        lunco_status_core::status_bus::StatusLevel::Info,
        message,
    );
}

/// First-fault publication is scene scoped, like its authoritative owner.
#[derive(Resource, Default)]
struct RuntimeFaultStatus {
    reported: bool,
    presentation_reported: bool,
}
impl SceneResource for RuntimeFaultStatus {}

fn fault_reports_changed(
    faults: Res<lunco_core::RuntimeFaults>,
    presentation: Res<lunco_core::PresentationFaults>,
) -> bool {
    faults.is_changed() || presentation.is_changed()
}

/// Publish the first simulation fault and the first presentation fault of the
/// scene once each.
fn report_runtime_fault_status(
    faults: Res<lunco_core::RuntimeFaults>,
    presentation: Res<lunco_core::PresentationFaults>,
    mut status: ResMut<RuntimeFaultStatus>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let Some(mut bus) = bus else { return };
    let status = &mut *status;
    for (fault, reported, source) in [
        (faults.first.as_ref(), &mut status.reported, "Simulation"),
        (
            presentation.first.as_ref(),
            &mut status.presentation_reported,
            "Presentation",
        ),
    ] {
        let Some(fault) = fault else { continue };
        if *reported {
            continue;
        }
        bus.push(
            source,
            lunco_status_core::status_bus::StatusLevel::Error,
            format!(
                "{source} stopped: {} [{}]: {}",
                fault.subject, fault.kind, fault.detail
            ),
        );
        *reported = true;
    }
}

/// Scene-derived environment facts retained independently of camera targets.
/// Projection reads authored settings when the source changes; added cameras
/// consume the retained exposure without requiring another USD edit. Teardown
/// resets these facts together with the source snapshots so surviving sources
/// can publish again after reload.
#[derive(Resource, Default, Clone, Copy)]
pub(crate) struct AuthoredEnv {
    pub exposure_ev100: Option<f32>,
}

impl SceneResource for AuthoredEnv {}

fn install_environment_projection_state(app: &mut App) {
    app.init_scene_resource::<AuthoredEnv>()
        .init_scene_resource::<EnvironmentProjectionCache>();
}

#[derive(Default)]
struct CachedEnvironmentProjection {
    namespace: String,
    projection_plan: Option<std::sync::Arc<lunco_usd_bevy_stage::UsdStageProjectionPlan>>,
    observed_generation: u64,
    valid: bool,
    environment_paths: std::collections::HashSet<String>,
    exposure_ev100: Option<f32>,
    bloom_intensity: Option<f32>,
}

#[derive(Resource, Default)]
struct EnvironmentProjectionCache {
    cached:
        std::collections::HashMap<bevy::asset::AssetId<UsdStageAsset>, CachedEnvironmentProjection>,
    last: Option<Vec<(bevy::asset::AssetId<UsdStageAsset>, Option<usize>, u64)>>,
}

impl SceneResource for EnvironmentProjectionCache {}

#[cfg(test)]
mod environment_lifecycle_tests {
    use super::*;

    #[test]
    fn scene_lifecycle_releases_environment_snapshots_and_rearms_projection() {
        let mut app = App::new();
        install_environment_projection_state(&mut app);
        for _ in 0..3 {
            let plan = std::sync::Arc::new(lunco_usd_bevy_stage::UsdStageProjectionPlan::default());
            let lease = std::sync::Arc::downgrade(&plan);
            let stage_id = bevy::asset::AssetId::default();
            let mut cache = app.world_mut().resource_mut::<EnvironmentProjectionCache>();
            cache.cached.insert(
                stage_id,
                CachedEnvironmentProjection {
                    projection_plan: Some(plan),
                    valid: true,
                    exposure_ev100: Some(12.0),
                    ..Default::default()
                },
            );
            cache.last = Some(vec![(stage_id, None, 0)]);
            app.world_mut().resource_mut::<AuthoredEnv>().exposure_ev100 = Some(12.0);
            lunco_core::run_scene_teardown(app.world_mut());
            let cache = app.world().resource::<EnvironmentProjectionCache>();
            assert!(cache.cached.is_empty());
            assert!(
                cache.last.is_none(),
                "an identical surviving source must project again"
            );
            assert!(
                lease.upgrade().is_none(),
                "retired plans must be released without another frame"
            );
            assert!(
                app.world()
                    .resource::<AuthoredEnv>()
                    .exposure_ev100
                    .is_none()
            );
        }
    }
}

fn usd_paths_overlap(left: &str, right: &str) -> bool {
    fn is_at_or_below(path: &str, ancestor: &str) -> bool {
        path == ancestor
            || ancestor == "/"
            || path
                .strip_prefix(ancestor)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }

    is_at_or_below(left, right) || is_at_or_below(right, left)
}

/// Apply the authored environment exposure when the authored value or a camera
/// exposure target appears. This is a visualization event consumer, not a
/// per-frame UI/render scan.
fn authored_env_apply_due(
    authored: Option<Res<AuthoredEnv>>,
    added_camera: Query<(), Added<bevy::camera::Camera>>,
    added_exposure: Query<(), Added<bevy::camera::Exposure>>,
) -> bool {
    authored.is_some_and(|value| value.is_changed())
        || !added_camera.is_empty()
        || !added_exposure.is_empty()
}

fn apply_authored_env(
    authored: Option<Res<AuthoredEnv>>,
    mut q_exposure: Query<&mut bevy::camera::Exposure>,
) {
    let Some(authored) = authored else { return };
    if let Some(ev) = authored.exposure_ev100 {
        for mut e in &mut q_exposure {
            if e.ev100 != ev {
                e.ev100 = ev;
            }
        }
    }
}

fn project_env_settings(
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    mount: Res<lunco_core::SceneMountState>,
    scene_roots: Query<
        &lunco_usd_bevy_scene::UsdPrimPath,
        With<lunco_usd_bevy_scene::UsdSceneRoot>,
    >,
    mut authored: ResMut<AuthoredEnv>,
    bloom_override: Option<ResMut<lunco_render::SceneBloomOverride>>,
    // Ambient is NOT projected here any more — it is composed from authored
    // `DomeLight` prims by `light.rs::on_usd_light_added`. See the note below.
    _ambient: Option<ResMut<bevy::light::GlobalAmbientLight>>,
    // Earthshine is likewise NOT projected here any more — it is an authored
    // light prim, loaded like every other. See the note below.
    mut scene_changes: Option<MessageReader<lunco_usd_bevy_scene::UsdSceneChangeBatch>>,
    mut cache: ResMut<EnvironmentProjectionCache>,
) {
    let roots = mount
        .active_root()
        .and_then(|entity| scene_roots.get(entity).ok());
    let EnvironmentProjectionCache { cached, last } = &mut *cache;
    if let Some(changes) = scene_changes.as_mut() {
        for change in changes.read() {
            let Some(snapshot) = cached.get_mut(&change.stage_id) else {
                continue;
            };
            if change.stage_generation == snapshot.observed_generation {
                continue;
            }
            if snapshot.observed_generation.checked_add(1) != Some(change.stage_generation)
                || !change.resynced_prim_paths.is_empty()
                || change.info_paths.iter().any(|path| !path.contains('.'))
                || change
                    .info_prim_paths
                    .iter()
                    .filter(|path| !change.transform_only_prim_paths.contains(path))
                    .any(|changed_path| {
                        snapshot.environment_paths.iter().any(|environment_path| {
                            usd_paths_overlap(changed_path, environment_path)
                        })
                    })
            {
                snapshot.valid = false;
            }
            snapshot.observed_generation = change.stage_generation;
        }
    }

    let previous_signal = last.as_ref();
    let mut signal_matches = previous_signal.is_some();
    let mut cache_needs_refresh = false;
    let mut root_count = 0;
    for prim in roots.iter().copied() {
        let stage_id = prim.stage_handle.id();
        let plan_identity = stages
            .get(stage_id)
            .map(|asset| std::sync::Arc::as_ptr(&asset.projection_plan) as usize);
        let generation = canonical.generation_for(stage_id);
        let signal_entry = (stage_id, plan_identity, generation);
        if previous_signal.and_then(|signal| signal.get(root_count)) != Some(&signal_entry) {
            signal_matches = false;
        }
        root_count += 1;

        let Some(plan_identity) = plan_identity else {
            continue;
        };
        cache_needs_refresh |= cached.get(&stage_id).is_none_or(|snapshot| {
            !snapshot.valid
                || snapshot.namespace != prim.path
                || snapshot
                    .projection_plan
                    .as_ref()
                    .is_none_or(|plan| std::sync::Arc::as_ptr(plan) as usize != plan_identity)
                || snapshot.observed_generation != generation
        });
    }
    if previous_signal.is_some_and(|signal| signal.len() != root_count) {
        signal_matches = false;
    }
    if !signal_matches {
        *last = Some(
            roots
                .into_iter()
                .map(|prim| {
                    let stage_id = prim.stage_handle.id();
                    let plan_identity = stages
                        .get(stage_id)
                        .map(|asset| std::sync::Arc::as_ptr(&asset.projection_plan) as usize);
                    (stage_id, plan_identity, canonical.generation_for(stage_id))
                })
                .collect(),
        );
        cached.retain(|stage_id, _| {
            roots
                .into_iter()
                .any(|prim| prim.stage_handle.id() == *stage_id)
        });
    }
    if signal_matches && !cache_needs_refresh {
        return;
    }

    let mut scene_bloom = None;
    for prim in roots.iter().copied() {
        let stage_id = prim.stage_handle.id();
        let Some(stage_asset) = stages.get(stage_id) else {
            continue;
        };
        let plan_identity = std::sync::Arc::as_ptr(&stage_asset.projection_plan) as usize;
        let generation = canonical.generation_for(stage_id);
        let reusable = cached.get(&stage_id).and_then(|snapshot| {
            (snapshot.valid
                && snapshot.namespace == prim.path
                && snapshot
                    .projection_plan
                    .as_ref()
                    .is_some_and(|plan| std::sync::Arc::as_ptr(plan) as usize == plan_identity)
                && snapshot.observed_generation == generation)
                .then_some((snapshot.exposure_ev100, snapshot.bloom_intensity))
        });
        if let Some((exposure_ev100, bloom_intensity)) = reusable {
            let _span =
                bevy::log::info_span!("usd_environment_cached_facts_reuse", generation).entered();
            if let Some(ev) = exposure_ev100 {
                authored.exposure_ev100 = Some(ev);
            }
            if bloom_intensity.is_some() {
                scene_bloom = bloom_intensity;
            }
            continue;
        }

        let (reader, _generation) =
            if canonical.projection_plan_is_current(stage_id, &stage_asset.projection_plan) {
                let _span = bevy::log::info_span!("usd_environment_prepared_plan_reuse").entered();
                (
                    lunco_usd_bevy_stage::read::UsdReadSource::Prepared(
                        stage_asset.projection_plan.as_ref(),
                    ),
                    canonical.generation_for(stage_id),
                )
            } else {
                canonical.reader_for(stage_id, stage_asset)
            };
        let mut snapshot = CachedEnvironmentProjection {
            namespace: prim.path.clone(),
            projection_plan: Some(stage_asset.projection_plan.clone()),
            observed_generation: generation,
            valid: true,
            ..Default::default()
        };
        if !canonical.type_paths_ready(stage_id) {
            return;
        }
        let environment_prims = {
            let _span = bevy::log::info_span!("usd_environment_type_lookup").entered();
            match canonical.paths_of_type(
                stage_id,
                stage_asset,
                &prim.path,
                lunco_environment::LUNCO_ENVIRONMENT_PRIM_TYPE,
            ) {
                Ok(paths) => paths,
                Err(message) => {
                    warn!("Cannot project mounted environment settings: {message}");
                    return;
                }
            }
        };
        for prim in environment_prims {
            snapshot.environment_paths.insert(prim.to_string());
            if reader.has_authored_attribute(&prim, "lunco:env:exposureEv100") {
                if let Some(ev) = reader
                    .real_f32(&prim, "lunco:env:exposureEv100")
                    .filter(|ev| ev.is_finite())
                {
                    // RECORD it — `apply_authored_env` owns getting it onto cameras,
                    // including cameras that do not exist yet.
                    authored.exposure_ev100 = Some(ev);
                    snapshot.exposure_ev100 = Some(ev);
                } else {
                    warn!("ignoring invalid authored lunco:env:exposureEv100 on {prim}");
                }
            }
            if let Some(bi) = reader.real_f32(&prim, "lunco:env:bloomIntensity") {
                if reader.has_authored_attribute(&prim, "lunco:env:bloomIntensity")
                    && bi.is_finite()
                    && bi >= 0.0
                {
                    scene_bloom = Some(bi);
                    snapshot.bloom_intensity = Some(bi);
                } else if reader.has_authored_attribute(&prim, "lunco:env:bloomIntensity") {
                    warn!("ignoring invalid authored lunco:env:bloomIntensity on {prim}");
                }
            }
            // `lunco:env:ambientBrightness` is DELETED, not deprecated. Uniform
            // environment illumination is already standard USD — an untextured
            // `UsdLuxDomeLight` — and `light.rs::on_usd_light_added` composes the
            // scene ambient as the sum over authored domes, which is what UsdLux
            // semantics require (lights add).
            //
            // Scenes author the bounce as a `DomeLight` prim now. There is
            // deliberately no fallback read.
            // Earthshine is not projected here either. It is an authored
            // `DistantLight` under the body it reflects from, so its brightness
            // and tint are `inputs:intensity` / `inputs:color` on that prim,
            // read by the standard light loader.
        }
        cached.insert(stage_id, snapshot);
    }
    if let Some(mut override_value) = bloom_override {
        if override_value.intensity != scene_bloom {
            override_value.intensity = scene_bloom;
        }
    }
}

/// **Start each camera path when the RECORDER starts.** A shot begins when the
/// camera rolls.
///
/// This replaced `start_camera_paths_when_terrain_ready`, which released on
/// "terrain resident" — an asset event on the wall clock. That was wrong twice
/// over, and the second one was expensive:
///
/// 1. **It made offline recording irreproducible.** MEASURED: two runs of
///    `episode_02_rover.usda` differed at EVERY frame of EVERY shot, starting at
///    frame 0 (viewport-crop RMSE 0.019-0.61, far above the perf-HUD text burnt
///    into each frame). A path released on a wall-clock event has already advanced
///    by an unknown amount of real time when capture begins, so the domain clock's
///    value at frame 0 was accumulated real time, not a constant. `camera_path.rs`
///    samples the curve as a pure function of that clock — pure of a floating
///    origin is still floating. Pinning the per-frame delta downstream (which the
///    recorder does) cannot fix an origin that moves.
/// 2. **It mis-framed shots.** One measured run opened on the camera pitched up at
///    empty starfield: the path had begun *before* the recorder and the opening
///    beat was simply gone. The hold existed to prevent exactly that.
///
/// Releasing from the recorder's start edge makes the gate's own time 0 at frame 0
/// by construction, after which it advances `1/fps` per captured frame — so the
/// pose at frame N is `f(N/fps)`, identical across runs and machines.
///
/// **Continuation across shots is the idempotence.** `release_camera_path_gate` is
/// a no-op on an already-running gate, and `Playback::head` keeps advancing between
/// shots, so the campaign's single 58 s curve spanning six shots stays ONE
/// continuous move — the release fires for real only on the first shot. It is not
/// rewound per shot, which would give six identical stutters instead.
///
/// **Now possible: per-shot camera paths.** Every gate used to release
/// simultaneously on one global terrain event, which is why the campaign is
/// authored as a single continuous curve. With release owned by the recorder, a
/// path could instead be bound to a specific shot and released only when that shot
/// starts. Nothing here does that yet — noted so whoever authors shots next knows
/// the constraint has lifted.
///
/// **Consequence — live preview.** Terrain-ready was also what started paths in an
/// ordinary interactive session, where no recorder ever runs; those paths would
/// otherwise stay held forever. That is now served by an EXPLICIT transport verb,
/// the `CameraPath` command
/// ([`camera_path_transport`](lunco_usd_bevy_camera::camera_path::camera_path_transport)),
/// addressed by the path prim's USD path. Still deliberately not a second
/// *automatic* release: two things racing to start the same shot is the bug this
/// replaced. One automatic start (the recorder, for capture) and one manual verb
/// (the command, for preview and scrubbing), never a fallback chain between them.
fn start_camera_paths_when_recording_starts(
    recording: Res<lunco_capture::screenshot::OfflineRecordingState>,
    resolved: Res<lunco_time::ResolvedDomains>,
    q_paths: Query<&lunco_usd_bevy_camera::camera_path::CameraPath>,
    q_driven: Query<&lunco_usd_bevy_camera::camera_path::CameraPathDriven>,
    mut gates: Query<(
        &lunco_usd_bevy_camera::camera_path::CameraPathGate,
        &mut lunco_time::TimeDomain,
    )>,
    // Level-trigger until every authored camera path has produced a valid frame.
    // Recording and USD composition are independent lifecycles; consuming the
    // recording edge before a path has a live grid/target would permanently leave
    // that path held or capture its spawn pose.
    mut was_active: Local<bool>,
) {
    if !recording.active {
        *was_active = false;
        return;
    }
    if *was_active || gates.is_empty() {
        return;
    }

    if q_paths.iter().any(|path| {
        q_driven
            .get(path.camera)
            .map_or(true, |driven| !driven.primed)
    }) {
        return;
    }

    // Resolve every parent before releasing any gate. A partial release would
    // give paths different time origins in the same take.
    let parent_times: Vec<(Entity, f64)> = gates
        .iter()
        .map(|(gate, _)| (gate.parent, resolved.get(gate.parent)))
        .filter_map(|(parent, time)| time.map(|time| (parent, time)))
        .collect();
    if parent_times.len() != gates.iter().count() {
        return;
    }
    for (gate, mut domain) in &mut gates {
        let Some((_, parent_t)) = parent_times
            .iter()
            .find(|(parent, _)| *parent == gate.parent)
        else {
            return;
        };
        // Change-detection: `Query::iter_mut` hands out `Mut`, so touching an
        // already-running gate would mark it changed every frame. The release is
        // idempotent, but do not pay for it on a running shot.
        if domain.scale == 0.0 {
            lunco_usd_bevy_camera::camera_path::release_camera_path_gate(&mut domain, *parent_t);
            info!("[camera-path] recording started — rolling shot from its first frame");
        }
    }
    *was_active = true;
}

/// Keep terrain cover selection aligned to every logical capture frame, except in
/// a broadcast: there the ground is refined beside the pictures, as in a window,
/// because a picture that waits for its ground is missing on the screens. Workers
/// remain bounded and nonblocking; `report_terrain_stream_status` publishes
/// readiness to the shared status bus, which the recorder waits on before it
/// captures an advanced frame.
fn mirror_recording_to_terrain_frame_driven(
    recording: Res<lunco_capture::screenshot::OfflineRecordingState>,
    sampling: Res<lunco_render::OfflineImageSampling>,
    mut frame_driven: ResMut<lunco_terrain_surface::TerrainStreamFrameDriven>,
) {
    let wanted = recording.active && !sampling.broadcast;
    if frame_driven.0 != wanted {
        frame_driven.0 = wanted;
        info!(
            "[terrain] frame-driven selection {} (offline recording {}{})",
            if wanted { "ON" } else { "OFF" },
            if recording.active { "runs" } else { "ended" },
            if sampling.broadcast { ", a broadcast" } else { "" },
        );
    }
}

/// Mirror [`lunco_terrain_surface::TerrainStreamStatus`] into the workbench
/// [`StatusBus`](lunco_status_core::status_bus::StatusBus) so scene-open tile
/// baking is visible ("streaming terrain N/M" + progress bar) instead of an
/// unexplained black viewport. The active progress entry is the sole live
/// streaming state; terminal counts are retained only when the user opts in.
fn report_terrain_stream_status(
    status: Res<lunco_terrain_surface::TerrainStreamStatus>,
    derived: Res<lunco_terrain_surface::TerrainDerivedStatus>,
    settings: Option<Res<lunco_settings::TerrainSettings>>,
    // `Option`: the `ui` FEATURE is compile-time, but `--no-ui` headless is a
    // RUNTIME choice on the same binary — the workbench (and its `StatusBus`)
    // is simply not added there, and a bare `ResMut` panics the whole app.
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
    mut mirror: ResMut<TerrainStatusMirrorState>,
) {
    let Some(mut bus) = bus else { return };
    const STREAM_SOURCE: &str = lunco_status_core::status_bus::TERRAIN_SOURCE;
    const DERIVED_SOURCE: &str = lunco_status_core::status_bus::TERRAIN_DERIVED_SOURCE;
    let streaming = status.is_streaming();
    let completed = mirror.streaming
        && status.failed == 0
        && status.wanted > 0
        && status.resident >= status.wanted
        && status.pending == 0;
    if streaming {
        let fully_selected = status.resident >= status.wanted;
        let message = if fully_selected {
            format!(
                "Preparing terrain visuals {}/{} ({} pending)",
                status.resident, status.wanted, status.pending
            )
        } else {
            format!(
                "Streaming terrain tiles {}/{}",
                status.resident, status.wanted
            )
        };
        // Do not show a completed progress bar while render readiness is still
        // pending. Once all selected tiles are resident, the remaining work is
        // not another selected tile count, so an indeterminate indicator is the
        // truthful presentation until `pending == 0`.
        let (done, total) = if fully_selected {
            (0, 0)
        } else {
            (status.resident as u64, status.wanted as u64)
        };
        bus.set_progress(STREAM_SOURCE, message, done, total);
    } else {
        bus.remove_progress(STREAM_SOURCE);
    }
    if completed
        && settings
            .as_deref()
            .is_some_and(|settings| settings.show_streaming_events)
    {
        bus.push(
            STREAM_SOURCE,
            lunco_status_core::status_bus::StatusLevel::Info,
            format!(
                "Terrain streaming ready ({}/{})",
                status.resident, status.wanted
            ),
        );
    }
    mirror.streaming = streaming;

    if derived.active && !mirror.deriving {
        bus.push(
            DERIVED_SOURCE,
            lunco_status_core::status_bus::StatusLevel::Info,
            format!(
                "Terrain visual preparation started ({}/{})",
                derived.ready, derived.total
            ),
        );
    }
    if derived.active {
        bus.set_progress(
            DERIVED_SOURCE,
            format!(
                "Preparing terrain visuals {}/{}",
                derived.ready, derived.total
            ),
            derived.ready as u64,
            derived.total as u64,
        );
    } else {
        bus.remove_progress(DERIVED_SOURCE);
    }
    mirror.deriving = derived.active;
}

#[cfg(test)]
mod scene_status_tests {
    use super::*;
    use lunco_status_core::status_bus::{SCENE_DATA_SOURCE, SCENE_SOURCE, StatusBus};
    use lunco_usd_bevy_runtime_core::scene::ScenePreparation;

    /// The scene load cannot end before its data is available, so its own
    /// progress would show "loading" for ever.
    #[test]
    fn missing_scene_data_is_shown_instead_of_the_load_it_holds() {
        let mut app = App::new();
        app.insert_resource(ScenePreparation {
            loading_path: Some("scene.usda".to_owned()),
            data: Some("Scene data required: Terrain".to_owned()),
            ..default()
        })
        .init_resource::<lunco_core::SceneTransitionCoordinator>()
        .insert_resource(StatusBus::default())
        .add_systems(Update, report_scene_spawn_status);
        let shown = |app: &App| {
            app.world()
                .resource::<StatusBus>()
                .active_progress()
                .map(|event| (event.source, event.message.clone(), event.at))
                .collect::<Vec<_>>()
        };

        app.update();
        let first = shown(&app);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, SCENE_DATA_SOURCE);
        assert_eq!(first[0].1, "Scene data required: Terrain");
        app.update();
        assert_eq!(shown(&app), first, "the wait keeps its start time");

        app.world_mut().resource_mut::<ScenePreparation>().data = None;
        app.update();
        let loading = shown(&app);
        assert_eq!(loading.len(), 1);
        assert_eq!(loading[0].0, SCENE_SOURCE);
    }
}

#[cfg(test)]
mod terrain_status_tests {
    use super::*;

    #[test]
    fn terrain_progress_ends_with_current_terminal_status() {
        let mut app = App::new();
        app.insert_resource(lunco_terrain_surface::TerrainStreamStatus {
            wanted: 2,
            resident: 0,
            pending: 2,
            ..Default::default()
        })
        .insert_resource(lunco_terrain_surface::TerrainDerivedStatus::default())
        .insert_resource(lunco_settings::TerrainSettings::default())
        .insert_resource(lunco_status_core::status_bus::StatusBus::default())
        .insert_resource(TerrainStatusMirrorState::default())
        .add_systems(Update, report_terrain_stream_status);

        app.update();
        {
            let bus = app
                .world()
                .resource::<lunco_status_core::status_bus::StatusBus>();
            let progress = bus
                .active_progress()
                .find(|event| event.source == lunco_status_core::status_bus::TERRAIN_SOURCE)
                .expect("terrain streaming must expose live progress");
            assert_eq!(progress.message, "Streaming terrain tiles 0/2");
            assert!(bus.history().next().is_none());
        }

        *app.world_mut()
            .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>() =
            lunco_terrain_surface::TerrainStreamStatus {
                wanted: 2,
                resident: 1,
                pending: 1,
                ..Default::default()
            };
        app.update();
        {
            let bus = app
                .world()
                .resource::<lunco_status_core::status_bus::StatusBus>();
            let progress: Vec<_> = bus
                .active_progress()
                .filter(|event| event.source == lunco_status_core::status_bus::TERRAIN_SOURCE)
                .collect();
            assert_eq!(
                progress.len(),
                1,
                "stream ticks must replace one live status"
            );
            assert_eq!(progress[0].message, "Streaming terrain tiles 1/2");
            assert!(bus.history().next().is_none());
        }

        *app.world_mut()
            .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>() =
            lunco_terrain_surface::TerrainStreamStatus {
                wanted: 2,
                resident: 2,
                pending: 1,
                ..Default::default()
            };
        app.update();
        {
            let bus = app
                .world()
                .resource::<lunco_status_core::status_bus::StatusBus>();
            let progress = bus
                .active_progress()
                .find(|event| event.source == lunco_status_core::status_bus::TERRAIN_SOURCE)
                .expect("render-pending terrain must keep live progress");
            assert_eq!(
                progress.message,
                "Preparing terrain visuals 2/2 (1 pending)"
            );
            assert_eq!(progress.progress, Some((0, 0)));
            assert!(bus.history().next().is_none());

            *app.world_mut()
                .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>() =
                lunco_terrain_surface::TerrainStreamStatus {
                    wanted: 2,
                    resident: 2,
                    ..Default::default()
                };
        }
        app.update();
        {
            let bus = app
                .world()
                .resource::<lunco_status_core::status_bus::StatusBus>();
            assert!(
                bus.active_progress()
                    .all(|event| event.source != lunco_status_core::status_bus::TERRAIN_SOURCE)
            );
            assert!(
                bus.history().next().is_none(),
                "streaming updates are off by default"
            );
        }

        app.world_mut()
            .resource_mut::<lunco_settings::TerrainSettings>()
            .show_streaming_events = true;
        app.world_mut()
            .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>()
            .pending = 1;
        app.update();
        app.world_mut()
            .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>()
            .pending = 0;
        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .history()
                .next()
                .unwrap()
                .message,
            "Terrain streaming ready (2/2)"
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .history()
                .count(),
            1,
            "a settled terrain must not publish duplicate terminal events"
        );
        app.world_mut()
            .resource_mut::<lunco_settings::TerrainSettings>()
            .show_streaming_events = false;
        app.world_mut()
            .resource_mut::<lunco_status_core::status_bus::StatusBus>()
            .push(
                lunco_status_core::status_bus::TERRAIN_SOURCE,
                lunco_status_core::status_bus::StatusLevel::Warn,
                "Terrain warning",
            );
        assert!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .history()
                .any(|event| event.message == "Terrain warning")
        );
        *app.world_mut()
            .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>() =
            lunco_terrain_surface::TerrainStreamStatus {
                pending: 1,
                selection_pending: 1,
                ..Default::default()
            };
        app.update();
        assert!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .active_progress()
                .any(|event| event.source == lunco_status_core::status_bus::TERRAIN_SOURCE),
            "a newly consumed output blocks capture before its first cover is selected"
        );
        *app.world_mut()
            .resource_mut::<lunco_terrain_surface::TerrainStreamStatus>() = Default::default();
        app.update();
        assert!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .active_progress()
                .all(|event| event.source != lunco_status_core::status_bus::TERRAIN_SOURCE)
        );
    }
}

#[derive(Resource, Default)]
struct TerrainStatusMirrorState {
    streaming: bool,
    deriving: bool,
    generation: Option<(String, lunco_terrain_surface::TerrainGenPhase)>,
}

fn reset_terrain_status_mirror_on_scene_teardown(
    mut mirror: ResMut<TerrainStatusMirrorState>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    *mirror = TerrainStatusMirrorState::default();
    let Some(mut bus) = bus else { return };
    bus.remove_progress(lunco_status_core::status_bus::TERRAIN_SOURCE);
    bus.remove_progress(lunco_status_core::status_bus::TERRAIN_DERIVED_SOURCE);
}

/// Mirror the DEM build lifecycle into the workbench status bus. Dataset
/// provisioning is a separate, user-controlled lifecycle; once the declared
/// source is available, this entry reports the actual local generation phase
/// rather than leaving the old indeterminate preparation card as the only
/// feedback.
fn report_terrain_generation_status(
    status: Res<lunco_terrain_surface::TerrainGenStatus>,
    terrains: Query<(), With<lunco_terrain_surface::DemHeightField>>,
    faults: Option<Res<lunco_core::RuntimeFaults>>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
    mut mirror: ResMut<TerrainStatusMirrorState>,
) {
    let Some(mut bus) = bus else { return };
    const SOURCE: &str = lunco_status_core::status_bus::TERRAIN_BUILD_SOURCE;
    if !status.active {
        bus.remove_progress(SOURCE);
        if mirror.generation.take().is_some()
            && !faults.as_deref().is_some_and(|fault| {
                fault
                    .first
                    .as_ref()
                    .is_some_and(|f| f.kind == lunco_terrain_surface::TERRAIN_BUILD_FAULT_KIND)
            })
            && !terrains.is_empty()
        {
            bus.push(
                SOURCE,
                lunco_status_core::status_bus::StatusLevel::Info,
                "Terrain ground ready",
            );
        }
        return;
    }

    let site = if status.site.is_empty() {
        String::new()
    } else {
        format!(" — {}", status.site)
    };
    let (done, total) = status
        .fraction
        .filter(|fraction| fraction.is_finite())
        .map(|fraction| {
            let total = 1_000_u64;
            (
                ((fraction.clamp(0.0, 1.0) * total as f32).round()) as u64,
                total,
            )
        })
        .unwrap_or((0, 0));
    let key = (status.site.clone(), status.phase);
    if mirror.generation.as_ref() != Some(&key) {
        let site = if status.site.is_empty() {
            String::new()
        } else {
            format!(" — {}", status.site)
        };
        bus.push(
            SOURCE,
            lunco_status_core::status_bus::StatusLevel::Info,
            format!("{}{}", status.phase.label(), site),
        );
        mirror.generation = Some(key);
    }
    bus.set_progress(
        SOURCE,
        format!("{}{}", status.phase.label(), site),
        done,
        total,
    );
}

/// Mirror structural USD scene-spawn progress under
/// [`SCENE_SOURCE`](lunco_status_core::status_bus::SCENE_SOURCE) and post-
/// projection mesh work under
/// [`SCENE_VISUAL_SOURCE`](lunco_status_core::status_bus::SCENE_VISUAL_SOURCE).
///
/// These signals cover different windows and none subsumes the others:
///
/// * [`ScenePreparation`](lunco_usd_bevy_runtime_core::scene::ScenePreparation) — the
///   simulation's scene load in flight (from `LoadScene` until the stage and its
///   structural projection have drained) and its progress holds. The World that
///   loads the scene publishes it; a split window reads its mirror. The load in
///   flight covers the gap BEFORE any prim entity exists, which an entity count
///   alone reads as "nothing to wait for". Missing scene data keeps that load in
///   flight, so its hold is shown instead, under
///   [`SCENE_DATA_SOURCE`](lunco_status_core::status_bus::SCENE_DATA_SOURCE).
/// * `UsdSceneAwaitingStage` entities — prims queued on a stage that has not resolved.
///   This covers spawns with no `LoadScene` guard behind them (deferred instance
///   and reference spawns), which the resource alone would miss.
/// * `UsdSceneGeometryPending` entities — structural projection is complete, but
///   CPU-generated geometry is still being committed from the async mesh pool.
///   This is a separate visual-streaming phase, not a second scene load.
///
/// The offline recorder reads these shared progress entries as readiness
/// blockers. The workbench uses transition state to decide whether terrain or
/// post-projection visual streaming belongs in its scene-loading notice; keeping
/// both consumers on this shared mirror avoids dropping readiness signals.
fn report_scene_spawn_status(
    preparation: Option<Res<lunco_usd_bevy_runtime_core::scene::ScenePreparation>>,
    visuals: Option<Res<lunco_usd_bevy_runtime_core::UsdProjectionVisuals>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    awaiting: Query<(), With<lunco_usd_bevy_scene::UsdSceneAwaitingStage>>,
    projecting: Query<(), With<lunco_usd_bevy_scene::UsdSceneProjectionQueued>>,
    pending_meshes: Query<(), With<lunco_usd_bevy_scene::UsdSceneGeometryPending>>,
    globes: Query<
        Option<&lunco_celestial_spatial::GlobeVisualReadiness>,
        With<lunco_celestial_spatial::GlobeLod>,
    >,
    coordinator: Res<lunco_core::SceneTransitionCoordinator>,
    globe_budget: Option<Res<lunco_celestial_spatial::GlobeLodBudget>>,
    mut globe_limited: Local<bool>,
    // `Option` for the same reason as the terrain mirror: `--no-ui` is a RUNTIME
    // choice on a binary that still has the `ui` feature compiled in.
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let Some(mut bus) = bus else { return };
    const SOURCE: &str = lunco_status_core::status_bus::SCENE_SOURCE;
    const VISUAL_SOURCE: &str = lunco_status_core::status_bus::SCENE_VISUAL_SOURCE;
    const PROJECTION_SOURCE: &str = lunco_status_core::status_bus::USD_PROJECTION_SOURCE;
    const PREPARATION_SOURCE: &str = lunco_status_core::status_bus::SIMULATION_PREPARATION_SOURCE;
    const DATA_SOURCE: &str = lunco_status_core::status_bus::SCENE_DATA_SOURCE;
    let preparation = preparation.as_deref();
    let in_flight = preparation.and_then(|preparation| preparation.loading_path.as_deref());
    let projection = preparation.and_then(|preparation| preparation.projection.as_deref());
    let projection = visuals
        .as_deref()
        .and_then(|visuals| visuals.progress())
        .or(projection);
    if projection.is_none() || in_flight.is_some() {
        bus.remove_progress(PROJECTION_SOURCE);
    }
    let pending = awaiting.iter().count();
    let projecting = projecting.iter().count();
    let pending_meshes = pending_meshes.iter().count();
    let pending_globes = globes
        .iter()
        .filter(|ready| ready.is_none_or(|ready| !ready.complete_cover))
        .count();
    let clearing = matches!(
        coordinator.active(),
        Some(lunco_core::SceneTransition::Clear)
    );
    // Reported once per scene: a moving view can cross the limit many times.
    if globes.is_empty() {
        *globe_limited = false;
    } else if !*globe_limited
        && !clearing
        && let Some(budget) = globe_budget
        && globes.iter().flatten().any(|ready| ready.limited_by_memory)
    {
        *globe_limited = true;
        bus.push(
            VISUAL_SOURCE,
            lunco_status_core::status_bus::StatusLevel::Warn,
            format!(
                "Globe detail is reduced to fit {} MiB; a Twin can raise `celestial.globe_lod.max_resident_mesh_bytes`",
                budget.max_resident_mesh_bytes / (1024 * 1024)
            ),
        );
    }
    // The scene load stays in flight for as long as its data is missing, so the
    // hold for that data is the progress to show.
    if let Some(data) = preparation
        .and_then(|preparation| preparation.data.as_deref())
        .filter(|_| !clearing)
    {
        for source in [SOURCE, VISUAL_SOURCE, PROJECTION_SOURCE, PREPARATION_SOURCE] {
            bus.remove_progress(source);
        }
        bus.set_progress(DATA_SOURCE, data, 0, 0);
        return;
    }
    bus.remove_progress(DATA_SOURCE);
    if clearing
        || in_flight.is_some()
        || projection.is_some()
        || pending > 0
        || projecting > 0
        || pending_meshes > 0
        || pending_globes > 0
    {
        bus.remove_progress(PREPARATION_SOURCE);
    }
    if clearing {
        bus.remove_progress(VISUAL_SOURCE);
        bus.remove_progress(PROJECTION_SOURCE);
        bus.set_progress(SOURCE, "unloading current scene", 0, 0);
        return;
    }
    if let Some(loading_path) = in_flight {
        let source =
            lunco_assets_core::asset_path::source_uri_for_address(loading_path, roots.as_deref());
        let path = match source {
            Ok(path) => path,
            Err(error) => {
                warn!("[scene-status] cannot resolve the public scene source URI: {error}");
                bus.remove_progress(VISUAL_SOURCE);
                bus.set_progress(SOURCE, "scene source unavailable", 0, 0);
                return;
            }
        };
        let message = if projecting > 0 {
            format!("projecting scene {path} ({projecting} prims queued)")
        } else if pending_meshes > 0 {
            format!("loading scene {path} (streaming {pending_meshes} meshes)")
        } else {
            format!("loading scene {path}")
        };
        // `total = 0` is the bus's "indeterminate" encoding — the number of
        // descendants can grow as each projected prim exposes its children.
        bus.remove_progress(VISUAL_SOURCE);
        bus.set_progress(SOURCE, message, 0, 0);
    } else if let Some(projection) = projection {
        bus.remove_progress(SOURCE);
        bus.remove_progress(VISUAL_SOURCE);
        bus.set_progress(PROJECTION_SOURCE, projection, 0, 0);
    } else if pending > 0 || projecting > 0 {
        bus.remove_progress(SOURCE);
        bus.set_progress(
            VISUAL_SOURCE,
            format!("preparing live objects ({projecting} queued, {pending} pending)"),
            0,
            0,
        );
    } else if pending_meshes > 0 || pending_globes > 0 {
        bus.set_progress(
            VISUAL_SOURCE,
            format!("streaming scene visuals ({pending_meshes} meshes, {pending_globes} planetary surfaces pending)"),
            0,
            0,
        );
        bus.remove_progress(SOURCE);
    } else {
        bus.remove_progress(VISUAL_SOURCE);
        bus.remove_progress(SOURCE);
        let Some((first, count)) = preparation.and_then(|preparation| {
            Some((preparation.first_blocker.as_deref()?, preparation.blockers))
        }) else {
            bus.remove_progress(PREPARATION_SOURCE);
            return;
        };
        let message = if count == 1 {
            first.to_owned()
        } else {
            format!("{first} ({count} operations pending)")
        };
        bus.set_progress(PREPARATION_SOURCE, message, 0, 0);
    }
}

/// Mirror the making of the scene's sky into the workbench status bus: the picture
/// of a DomeLight, or the computed sky of the site. A missing source image remains
/// pending here and therefore causes the recorder to hit its loud readiness timeout
/// instead of accepting a black environment as a valid render. The sky of a site is
/// pending whenever the cameras do not show the one of the present moment, so each
/// recorded picture has its own.
fn report_dome_environment_status(
    domes: Query<
        (
            Option<&lunco_usd_bevy_light::dome::DomeCubemap>,
            Option<&lunco_usd_bevy_light::dome::DomeProjection>,
        ),
        With<lunco_usd_bevy_light::dome::UsdDomeEnvironment>,
    >,
    sky: Option<Res<lunco_environment::sky::SkyState>>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let Some(mut bus) = bus else { return };
    const SOURCE: &str = lunco_status_core::status_bus::DOME_SOURCE;
    let pending = sky.is_some_and(|sky| sky.air && !sky.settled)
        || domes.iter().any(|(cubemap, projection)| {
            projection.is_some() || cubemap.is_none_or(|cubemap| cubemap.0 == Handle::default())
        });
    if pending {
        bus.set_progress(SOURCE, "making the picture of the sky", 0, 0);
    } else {
        bus.remove_progress(SOURCE);
    }
}

/// Mirror the aggregate USD-driven Modelica lifecycle into the same status
/// channel consumed by offline recording readiness. One scene can create many
/// participants; the bridge waits for the current participant set to settle,
/// then publishes one aggregate event for that set. The set is the lifecycle
/// owner here, not the status-bar text: formatting changes cannot accidentally
/// hide a new participant, a participant removal, or recovery from failure.
fn report_modelica_status(
    pending_sources: Query<(), With<lunco_usd_sim_cosim::PendingModelicaSource>>,
    models: Query<
        (
            Entity,
            &lunco_modelica_runtime::ModelicaModel,
            Option<&lunco_cosim_core::initialization::CoupledInitializationPending>,
        ),
        With<lunco_cosim_core::UsdSourcedCosim>,
    >,
    initialization: Option<Res<lunco_usd_sim_cosim::CoupledInitialization>>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
    mut mirror: ResMut<ModelicaStatusMirrorState>,
) {
    let Some(mut bus) = bus else { return };
    const SOURCE: &str = lunco_status_core::status_bus::MODELICA_SOURCE;

    let pending = pending_sources.iter().count();
    // A successfully compiled model whose initial algebraic snapshot has not
    // received its first solver tick is deliberately NOT included here.
    // Offline recording freezes the simulation while it waits for this visual
    // status, so treating that state as source compilation deadlocks the gate:
    // the first tick that would make the participant Running can never happen.
    // The authoritative source lifecycle is the Modelica model itself; the
    // solver's first-step hold remains owned by the readiness subsystem.
    let mut participants = models
        .iter()
        .map(|(entity, _, _)| entity)
        .collect::<Vec<_>>();
    participants.sort_unstable();
    let mut preparing = 0;
    let mut started = 0;
    let mut failed = 0;
    for (_, model, hold) in &models {
        let ready = model.is_compiled && !model.is_compiling && model.last_error.is_none();
        if ready && hold.and_then(|hold| hold.expected_session) == Some(model.session_id) {
            started += 1;
        }
        if !ready && model.last_error.is_none() {
            preparing += 1;
        } else if model.last_error.is_some() {
            failed += 1;
        }
    }
    use lunco_usd_sim_cosim::CoupledInitializationPhase;
    let phase = initialization.as_deref().and_then(|state| state.phase());
    let active = pending > 0 || preparing > 0 || phase.is_some();

    match phase {
        Some(CoupledInitializationPhase::Solving(total)) => bus.set_progress(
            SOURCE,
            format!("solving shared initial conditions for {total} Modelica participants"),
            0,
            0,
        ),
        Some(CoupledInitializationPhase::StartingSessions(total)) => bus.set_progress(
            SOURCE,
            format!("starting Modelica sessions ({started} of {total} ready)"),
            started as u64,
            total as u64,
        ),
        None if pending > 0 => bus.set_progress(
            SOURCE,
            format!("loading Modelica sources ({pending} remaining)"),
            0,
            0,
        ),
        None if preparing > 0 => {
            let total = participants.len();
            let ready = total - preparing - failed;
            bus.set_progress(
                SOURCE,
                format!("preparing Modelica participants ({ready} of {total} ready)"),
                ready as u64,
                total as u64,
            );
        }
        None => bus.remove_progress(SOURCE),
    }

    if participants.is_empty() || failed > 0 {
        mirror.ready_after_interruption = true;
    }
    if !active
        && failed == 0
        && !participants.is_empty()
        && (mirror.ready_after_interruption || mirror.participants != participants)
    {
        bus.push(
            SOURCE,
            lunco_status_core::status_bus::StatusLevel::Info,
            format!("Modelica ready — {} participant(s)", participants.len()),
        );
        mirror.participants = participants;
        mirror.ready_after_interruption = false;
    }
}

#[derive(Resource, Default)]
struct ModelicaStatusMirrorState {
    participants: Vec<Entity>,
    ready_after_interruption: bool,
}

fn reset_modelica_status_mirror_on_scene_teardown(
    mut mirror: ResMut<ModelicaStatusMirrorState>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    *mirror = ModelicaStatusMirrorState::default();
    if let Some(mut bus) = bus {
        bus.remove_progress(lunco_status_core::status_bus::MODELICA_SOURCE);
    }
}

#[cfg(test)]
mod modelica_status_tests {
    use super::*;

    fn ready_model(name: &str) -> lunco_modelica_runtime::ModelicaModel {
        lunco_modelica_runtime::ModelicaModel {
            model_name: name.to_owned(),
            is_compiled: true,
            ..default()
        }
    }

    #[test]
    fn modelica_readiness_is_one_stable_lifecycle_event() {
        let mut app = App::new();
        app.insert_resource(lunco_status_core::status_bus::StatusBus::default())
            .init_resource::<ModelicaStatusMirrorState>()
            .add_systems(Update, report_modelica_status);
        let first = app
            .world_mut()
            .spawn((lunco_cosim_core::UsdSourcedCosim, ready_model("First")))
            .id();
        app.world_mut()
            .spawn((lunco_cosim_core::UsdSourcedCosim, ready_model("Second")));

        app.update();
        app.update();
        let bus = app
            .world()
            .resource::<lunco_status_core::status_bus::StatusBus>();
        assert_eq!(bus.history().count(), 1);
        assert_eq!(
            bus.history().next().map(|event| event.message.as_str()),
            Some("Modelica ready — 2 participant(s)")
        );

        app.world_mut()
            .entity_mut(first)
            .get_mut::<lunco_modelica_runtime::ModelicaModel>()
            .expect("Modelica model")
            .is_compiling = true;
        app.update();
        assert!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .active_progress()
                .any(|event| event.source == lunco_status_core::status_bus::MODELICA_SOURCE)
        );

        app.world_mut()
            .entity_mut(first)
            .get_mut::<lunco_modelica_runtime::ModelicaModel>()
            .expect("Modelica model")
            .is_compiling = false;
        app.update();
        let bus = app
            .world()
            .resource::<lunco_status_core::status_bus::StatusBus>();
        // Returning to the same ready snapshot after a compile transition
        // must remain one stable lifecycle event. StatusBus coalesces
        // consecutive identical discrete snapshots by contract.
        assert_eq!(bus.history().count(), 1);
        assert_eq!(bus.history_total(), 1);
        assert!(
            bus.active_progress()
                .all(|event| { event.source != lunco_status_core::status_bus::MODELICA_SOURCE })
        );
    }

    #[test]
    fn modelica_readiness_waits_for_the_settled_participant_set() {
        let mut app = App::new();
        app.insert_resource(lunco_status_core::status_bus::StatusBus::default())
            .init_resource::<ModelicaStatusMirrorState>()
            .add_systems(Update, report_modelica_status);
        app.world_mut()
            .spawn((lunco_cosim_core::UsdSourcedCosim, ready_model("First")));
        let second = app
            .world_mut()
            .spawn((lunco_cosim_core::UsdSourcedCosim, ready_model("Second")))
            .id();
        app.world_mut()
            .entity_mut(second)
            .get_mut::<lunco_modelica_runtime::ModelicaModel>()
            .expect("second Modelica model")
            .is_compiled = false;

        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_status_core::status_bus::StatusBus>()
                .history_total(),
            0,
            "the bridge must not announce a partial participant set"
        );

        app.world_mut()
            .entity_mut(second)
            .get_mut::<lunco_modelica_runtime::ModelicaModel>()
            .expect("second Modelica model")
            .is_compiled = true;
        app.update();
        let bus = app
            .world()
            .resource::<lunco_status_core::status_bus::StatusBus>();
        assert_eq!(bus.history_total(), 1);
        assert_eq!(
            bus.history().next().map(|event| event.message.as_str()),
            Some("Modelica ready — 2 participant(s)")
        );
    }
}

#[cfg(test)]
mod simulation_lifecycle_status_tests {
    use super::*;

    #[test]
    fn terminal_fault_status_publishes_once_and_rearms_after_scene_retirement() {
        use lunco_status_core::status_bus::{StatusBus, StatusLevel};
        let mut app = App::new();
        app.init_scene_resource::<StatusBus>()
            .init_scene_resource::<RuntimeFaultStatus>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<lunco_core::PresentationFaults>()
            .add_systems(
                Update,
                report_runtime_fault_status.run_if(fault_reports_changed),
            );
        app.update();
        assert_eq!(app.world().resource::<StatusBus>().history_total(), 0);
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .raise(
                "contact-invalid",
                None,
                "continuous contact solve",
                "native geometry unavailable",
            );
        app.update();
        app.world_mut().resource_mut::<StatusBus>().push(
            "Other",
            StatusLevel::Info,
            "another source",
        );
        assert!(
            !app.world_mut()
                .resource_mut::<lunco_core::RuntimeFaults>()
                .raise("downstream", None, "later owner", "not the first cause")
        );
        app.update();
        let events = app
            .world()
            .resource::<StatusBus>()
            .history()
            .filter(|event| event.level == StatusLevel::Error)
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].message,
            "Simulation stopped: continuous contact solve [contact-invalid]: native geometry unavailable"
        );
        lunco_core::run_scene_teardown(app.world_mut());
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .clear();
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .raise(
                "joint-invalid",
                None,
                "joint admission",
                "invalid endpoints",
            );
        app.update();
        let bus = app.world().resource::<StatusBus>();
        assert_eq!(bus.history().count(), 1);
        assert_eq!(
            bus.history().next().unwrap().message,
            "Simulation stopped: joint admission [joint-invalid]: invalid endpoints"
        );

        // A presentation fault is reported once under its own source.
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<lunco_core::PresentationFaults>()
                .raise("camera-path-invalid-curve", None, "camera path", "no curve");
            app.update();
        }
        let messages: Vec<_> = app
            .world()
            .resource::<StatusBus>()
            .history()
            .map(|event| event.message.clone())
            .collect();
        assert_eq!(
            messages,
            [
                "Simulation stopped: joint admission [joint-invalid]: invalid endpoints",
                "Presentation stopped: camera path [camera-path-invalid-curve]: no curve",
            ]
        );
    }

    #[test]
    fn simulation_edges_reach_recent_events_after_history_retirement() {
        use lunco_status_core::status_bus::StatusBus;
        use lunco_time::{SimulationLifecycleChanged, SimulationLifecycleTransition as T};
        let mut app = App::new();
        app.init_scene_resource::<StatusBus>()
            .add_observer(report_simulation_lifecycle);
        for transition in [T::Started, T::Paused, T::Unpaused] {
            app.world_mut()
                .trigger(SimulationLifecycleChanged { transition });
        }
        let messages = app
            .world()
            .resource::<StatusBus>()
            .history()
            .map(|event| (event.source, event.message.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            [
                ("Simulation", "Simulation initialized"),
                ("Simulation", "Simulation paused"),
                ("Simulation", "Simulation unpaused")
            ]
        );
        lunco_core::run_scene_teardown(app.world_mut());
        app.world_mut().trigger(SimulationLifecycleChanged {
            transition: T::Stopped,
        });
        let bus = app.world().resource::<StatusBus>();
        assert_eq!(bus.history().count(), 1);
        assert_eq!(bus.history().next().unwrap().message, "Simulation stopped");
    }
}
