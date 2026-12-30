//! Headless-safe LunCoSim application runtime.
//!
//! This package owns the simulation composition shared by the GUI shell,
//! headless server, and authored scene-test runner. It has no renderer, egui,
//! workbench, picking, or scenario policy. Those capabilities are layered by
//! the application/UI packages.

mod frame_schedules;
mod physics_presentation;
mod resting_bodies;
pub use frame_schedules::install_frame_schedule_executors;
pub use resting_bodies::rest_unmoved_bodies;
mod wheel_support;

use avian3d::prelude::PhysicsPlugins;
use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
use big_space::prelude::*;

use lunco_avatar::LunCoAvatarPlugin;
use lunco_controller::LunCoControllerPlugin;
use lunco_cosim::CoSimPlugin;
use lunco_cosim_core::schedule::{
    CosimApplySet as ApplyForcesCosimSet, CosimSet as PropagateCosimSet,
};
use lunco_environment::EnvironmentPlugin;
use lunco_hardware::LunCoHardwarePlugin;
use lunco_mobility::LunCoMobilityPlugin;
use lunco_obstacle_field::ObstacleFieldPlugin;
use lunco_terrain_globe::TerrainPlugin;
use lunco_terrain_surface::TerrainSurfacePlugin;
use lunco_usd_avian_core::BigSpacePhysicsBridgePlugin;
use lunco_usd_avian_filters::filtered_pairs::UsdCollisionFilter;
use lunco_usd_bevy_runtime::UsdPlugins;
use std::collections::BTreeSet;

mod eased_recenter;
mod input_profiles;

/// The luncosim's one physics configuration.
fn luncosim_physics_plugins() -> impl PluginGroup {
    lunco_physics::body_mass::with_geometry_preparation(
        PhysicsPlugins::default()
            .with_collision_hooks::<UsdCollisionFilter>()
            .build(),
    )
    .set(avian3d::prelude::PhysicsInterpolationPlugin::interpolate_all())
    .add(physics_presentation::PhysicsPresentationPlugin)
}

/// The luncosim's gravity before any scene is loaded, and the value scene
/// teardown restores when one unloads.
pub const SANDBOX_GRAVITY: lunco_environment::Gravity = lunco_environment::Gravity::flat(
    lunco_environment::MOON_SURFACE_GRAVITY,
    bevy::math::DVec3::NEG_Y,
);

/// The shared, headless-safe simulation substrate: the persistent world shell,
/// physics, cosim, USD scene load, mobility, hardware, controller, avatar,
/// environment, and renderer-independent scene services.
///
/// GPU presentation and recovery are configured by the GUI shell. Shared
/// quality policy and USD visual sync remain device-independent, so scene
/// materialization uses the same authored profile in headless mode.
pub struct LunCoSimSimulationPlugin;

// `set_parent_in_place` is `disallowed_methods`-banned for its atomicity
// hazard (a `GridAnchor`/`RigidBody` parented after spawn can be mis-tagged
// `RigidBody::Static`). `ensure_world_root` may parent the big_space root →
// Grid internally; it is not a rigid body / GridAnchor, so that hazard doesn't
// apply. Locally allowed.
#[allow(clippy::disallowed_methods)]
fn setup_luncosim(world: &mut World) {
    // The persistent world shell (BigSpace root + `WorldGrid` + the single
    // `FloatingOrigin`) is owned by `WorldShellPlugin`. `ensure_world_root` is a
    // defensive create-or-get so the shell exists before any scene loads.
    //
    // The scene's SUN is no longer spawned here. It is a UsdLux `DistantLight`
    // authored in the scene itself (`sandbox_scene.usda`), instantiated by the
    // same USD loader as every other light — so a scene clear despawns it and a
    // scene load recreates it as ordinary scene content. There is no
    // Rust-spawned sun and no restore-on-switch machinery; see
    // `lunco_usd_bevy_light::light` for the single light path and the
    // post-load light-existence check that errors if a scene ships without one.
    let grid = lunco_spatial::ensure_world_root(world);
    // The shell owns topology; the application owns which grid Avian uses.
    // Bind the canonical WorldGrid explicitly for the empty state. Scene
    // mounts replace this binding with their authored site frame when celestial
    // placement completes.
    world.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));
}

#[cfg(test)]
mod physics_configuration_tests {
    use super::*;
    use avian3d::prelude::{
        NoRotationEasing, NoTranslationEasing, RigidBody, RotationInterpolation,
        TranslationInterpolation,
    };

    #[test]
    fn physical_bodies_receive_render_interpolation() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(luncosim_physics_plugins());

        let body = app.world_mut().spawn(RigidBody::Dynamic).id();

        assert!(
            app.world()
                .get::<bevy_transform_interpolation::NonlinearTranslationEasing>(body)
                .is_some()
        );
        assert!(
            app.world()
                .get::<bevy_transform_interpolation::NonlinearRotationEasing>(body)
                .is_some()
        );

        assert!(
            app.world().get::<TranslationInterpolation>(body).is_some(),
            "a physical body's rendered translation must be eased between solved poses"
        );
        assert!(
            app.world().get::<RotationInterpolation>(body).is_some(),
            "a physical body's rendered rotation must be eased between solved poses"
        );
        assert!(
            app.world().get::<NoTranslationEasing>(body).is_none(),
            "the bridge must not disable rendered translation easing"
        );
        assert!(
            app.world().get::<NoRotationEasing>(body).is_none(),
            "the bridge must not disable rendered rotation easing"
        );
    }
}

#[cfg(test)]
mod big_space_propagation_gate_tests {
    use super::*;

    #[derive(Resource, Default)]
    struct GateRuns(u32);

    #[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
    struct BigSpaceGateRuns {
        local_origins: u32,
        high_precision: u32,
    }

    fn count_gate_run(mut runs: ResMut<GateRuns>) {
        runs.0 += 1;
    }

    fn count_local_origin_gate(mut runs: ResMut<BigSpaceGateRuns>) {
        runs.local_origins += 1;
    }

    fn count_high_precision_gate(mut runs: ResMut<BigSpaceGateRuns>) {
        runs.high_precision += 1;
    }

    #[test]
    fn low_precision_gate_ignores_descendant_global_transform_outputs() {
        let mut app = App::new();
        app.init_resource::<GateRuns>()
            .add_systems(Update, count_gate_run.run_if(low_precision_propagation_due));

        let root = app.world_mut().spawn(CellCoord::default()).id();
        let descendant = app.world_mut().spawn(GlobalTransform::IDENTITY).id();

        // The initial root admission opens the gate once.
        app.update();
        assert_eq!(app.world().resource::<GateRuns>().0, 1);

        // A descendant GlobalTransform is BigSpace output, not an input to the
        // low-precision root walk. Mutating it must not reopen the gate.
        app.world_mut()
            .entity_mut(descendant)
            .insert(GlobalTransform::from_translation(Vec3::new(1.0, 0.0, 0.0)));
        app.update();
        assert_eq!(app.world().resource::<GateRuns>().0, 1);

        // An actual local spatial input still opens the gate.
        app.world_mut()
            .get_mut::<Transform>(root)
            .expect("CellCoord requires a local Transform")
            .translation
            .x += 1.0;
        app.update();
        assert_eq!(app.world().resource::<GateRuns>().0, 2);
    }

    #[test]
    fn origin_shift_gets_one_settle_pass_then_high_precision_gate_closes() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, BigSpaceDefaultPlugins))
            .init_resource::<BigSpaceGateRuns>()
            .add_systems(
                PostStartup,
                (
                    count_local_origin_gate.in_set(BigSpaceSystems::LocalFloatingOrigins),
                    count_high_precision_gate.in_set(BigSpaceSystems::PropagateHighPrecision),
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    count_local_origin_gate.in_set(BigSpaceSystems::LocalFloatingOrigins),
                    count_high_precision_gate.in_set(BigSpaceSystems::PropagateHighPrecision),
                ),
            );
        configure_big_space_propagation_gates(&mut app);

        let root = app.world_mut().spawn(BigSpaceRootBundle::default()).id();
        let origin = app
            .world_mut()
            .spawn((
                CellCoord::default(),
                Transform::default(),
                GlobalTransform::default(),
                FloatingOrigin,
            ))
            .set_parent_in_place(root)
            .id();

        // Drain startup and first-frame additions before recording the baseline.
        app.update();
        app.update();
        let baseline = app.world().resource::<BigSpaceGateRuns>();
        let local_origins_before = baseline.local_origins;
        let high_precision_before = baseline.high_precision;

        app.world_mut()
            .get_mut::<CellCoord>(origin)
            .expect("floating origin cell")
            .x = 1;
        app.update();

        let after_shift = app.world().resource::<BigSpaceGateRuns>();
        assert!(after_shift.local_origins > local_origins_before);
        assert!(after_shift.high_precision > high_precision_before);
        assert!(app.world().resource::<BigSpaceOriginSettlePending>().0);
        assert!(
            !app.world()
                .get::<Grid>(root)
                .expect("BigSpace root grid")
                .local_floating_origin()
                .is_local_origin_unchanged(),
            "a changed origin remains unsettled after its first computation"
        );

        let high_precision_after_shift = after_shift.high_precision;
        let local_origins_after_shift = after_shift.local_origins;
        app.update();

        let after_settle = app.world().resource::<BigSpaceGateRuns>();
        assert_eq!(
            after_settle.local_origins,
            local_origins_after_shift + 1,
            "the changed local origin needs one follow-up compute to restore its unchanged flag"
        );
        assert_eq!(
            after_settle.high_precision, high_precision_after_shift,
            "settling the origin flag is not another spatial input change"
        );
        assert!(
            app.world()
                .get::<Grid>(root)
                .expect("BigSpace root grid")
                .local_floating_origin()
                .is_local_origin_unchanged(),
            "the follow-up computation settles the changed origin"
        );
        assert!(!app.world().resource::<BigSpaceOriginSettlePending>().0);

        let settled = *after_settle;
        app.update();
        assert_eq!(
            *app.world().resource::<BigSpaceGateRuns>(),
            settled,
            "stable inputs must close both BigSpace propagation gates after settling"
        );
    }
}

impl Plugin for LunCoSimSimulationPlugin {
    fn build(&self, app: &mut App) {
        // Scene commands (runtime spawn/move/property commands and the
        // `apply_net_replication` system that tags dynamic scene bodies with
        // `NetReplicate`), scene cameras and selection run where the scene is
        // simulated.
        app.add_plugins(lunco_scene_commands::commands::SpawnCommandPlugin);
        app.add_plugins(lunco_scene_camera::SceneCameraCommandPlugin);
        app.add_plugins(lunco_scene_selection::SceneSelectionPlugin);
        // The pre-presentation continuation boundary that the window host
        // uses for render overlap; a host that may wait does so here.
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(
            RunFixedMainLoop,
            service_admitted_simulation.in_set(lunco_core::RuntimeCycleSet::Presentation),
        );
        // Admission, input propagation and physical commit are short, ordered
        // World transactions; their systems are too small to repay worker
        // dispatch. Native parallel queries and the solver pools are unchanged.
        for label in [
            FixedFirst.intern(),
            FixedPreUpdate.intern(),
            FixedUpdate.intern(),
            FixedPostUpdate.intern(),
            FixedLast.intern(),
            lunco_core_runtime::SimulationCompletions.intern(),
        ] {
            app.edit_schedule(label, |schedule| {
                schedule.set_executor(SingleThreadedExecutor::new());
            });
        }
        frame_schedules::install_frame_schedule_executors(app);
        wheel_support::install(app);
        // Publish the observed Compute width for clock_snapshot diagnostics.
        // This describes the pool profile; it is not a determinism verdict.
        if !app
            .world()
            .contains_resource::<lunco_physics::PhysicsComputeProfile>()
        {
            let compute_threads =
                bevy::tasks::ComputeTaskPool::try_get().map(|pool| pool.thread_num());
            app.insert_resource(lunco_physics::PhysicsComputeProfile::from_compute_threads(
                compute_threads,
            ));
        }
        let args: Vec<String> = std::env::args().collect();

        // Dataset state is part of the shared simulation composition. The USD
        // terrain projection consumes this registry in GUI and headless hosts;
        // installing it only in the headless constructor leaves the windowed
        // production app with a missing-resource panic during its first update.
        app.add_plugins(lunco_assets_catalog::registry_plugin());
        app.add_plugins(lunco_assets_runtime::DatasetArtifactPlugin);
        app.add_plugins(input_profiles::InputProfilesPlugin);

        // Asset and loaded-stage validation is a shared headless/UI service;
        // install it once with the simulator core rather than coupling it to
        // the scene mutation command crate.
        app.add_plugins(lunco_scene_validation::SceneValidationPlugin);

        // Quality-dependent mesh and USD visual projection use the same
        // authored profile in every host. Only GPU recovery stays in the GUI.
        if !app.is_plugin_added::<lunco_render::RenderQualityPolicyPlugin>() {
            app.add_plugins(lunco_render::RenderQualityPolicyPlugin);
        }

        app.add_plugins(lunco_core_runtime::gate::GatePlugin);

        app.insert_resource(Time::<Fixed>::from_hz(
            lunco_core_runtime::DEFAULT_SIMULATION_HZ,
        ))
        .insert_resource(avian3d::prelude::Gravity::ZERO)
        // The luncosim's gravity BEFORE any scene loads. Lunar, because every
        // vehicle in it is: the rovers' drivetrains, the lander's struts and
        // its propellant budget are all sized for 1.62. A scene overrides this
        // through its own `UsdPhysicsScene`; this is only what an empty
        // viewport uses, and the value teardown restores when a scene unloads.
        .insert_resource(SANDBOX_GRAVITY)
        // A scene SHOULD override gravity — that is what its `UsdPhysicsScene`
        // is for. What it must not do is leave that override behind: unloading
        // a lunar scene restores the luncosim's own value, so whatever loads
        // next starts from the app's baseline rather than the last scene's.
        .add_systems(lunco_core::SceneTeardown, |mut commands: Commands| {
            commands.insert_resource(SANDBOX_GRAVITY)
        })
        // Studio lighting for the luncosim — a generic editor scene, NOT a
        // calibrated lunar surface (the canonical `LunarSun` defaults
        // crush the dark blueprint ground to black). Inserted BEFORE
        // `EnvironmentPlugin` so its `init_resource` keeps this one
        // authoritative resource. The sun spawn AND every camera's
        // exposure read it, so lux and EV stay matched. Tunable live via
        // `SetEnvironmentLight`.
        .insert_resource(lunco_environment::LunarSun::default());
        // Persistent world shell: one BigSpace root + `WorldGrid` + the
        // persistent `OriginAnchor`/`FloatingOrigin`. The validation plugin (debug builds only, logs
        // errors, never panics) is ENABLED: WorldRoot is Transform-free —
        // big_space-canonical — now that the Phase 5 bridge owns BOTH
        // things the root `Transform` was load-bearing for (avian's GT
        // sync and its root-anchored ColliderTransform propagation). The
        // validator is the guard that keeps new spawn paths canonical.
        add_big_space_plugins(app);
        app
            // EntityCount is cheap and useful any time we look at perf.
            .add_plugins(bevy::diagnostic::EntityCountDiagnosticsPlugin::default())
            // `with_collision_hooks` installs the ONE pair filter avian allows per
            // app: authored `PhysicsFilteredPairsAPI` pairs (`lunco-usd-avian-filters`'s
            // `UsdCollisionFilter`). Anything else that must veto a contact belongs
            // in that hook rather than in a second one — there is no second slot.
            .add_plugins(luncosim_physics_plugins())
            // Whoever installs physics installs its readiness gate: terrain/obstacle
            // subsystems suspend *integration* (avian's `Time<Physics>`) while their
            // colliders bake, instead of pausing the world clock. See `lunco-physics`.
            .add_plugins(lunco_physics::PhysicsGatePlugin)
            // Phase 5: physics stops sharing GlobalTransform with the render
            // world. Disables ALL of avian's f32 transform sync — including
            // `propagate_before_physics`, the third plain-GT whole-tree writer
            // (the measured 1-in-5–9 render strobe; doc 45 addendum) — and owns
            // the Position ↔ (cell, Transform) sync in the f64 cell chain. The
            // 2026-07-09 narrow_phase island panic was the old bridge dirtying
            // every static's Position every tick (whole-world contact churn);
            // this bridge is shadow-gated: a body syncs only when an external
            // writer actually moved it. Must be added AFTER PhysicsPlugins
            // (it overrides PhysicsTransformConfig).
            .add_plugins(BigSpacePhysicsBridgePlugin)
            // `lunco_physics::PhysicsGatePlugin` owns the single solver-resolution
            // contract and installs eight Avian substeps for every host. Keeping
            // this choice at the physics owner prevents the GUI, server, and web
            // application paths from silently simulating different mechanics.
            .add_plugins(CoSimPlugin)
            .add_plugins(lunco_core_runtime::LunCoCoreRuntimePlugin)
            .add_plugins(lunco_telemetry_core::LunCoTelemetryCorePlugin)
            .add_plugins(lunco_core_session::LunCoCoreSessionPlugin)
            // Renderer-independent exposure aggregation is kept in its own
            // production crate. It remains in the shared core path so GUI and
            // headless hosts publish identical facts, while exposure edits no
            // longer recompile this application composition root.
            .add_plugins(lunco_luncosim_exposures::RuntimeExposuresPlugin)
            .add_plugins(lunco_spatial::WorldShellPlugin)
            // Parameter telemetry — the PRODUCER of `SampledParameter`. Its consumer
            // side (`lunco_api`'s `sampled_param_observer`, i.e. `SubscribeTelemetry`,
            // plus `TelemetryResponse::from_sampled` and core's logger) was already
            // shipped and wired; this plugin was the one missing link, so the API
            // advertised parameter telemetry that could never arrive. Costs nothing
            // until someone authors a `Parameter` (the sampler is `run_if`-gated on
            // one existing), and it samples on the FIXED clock, so headless runs get a
            // stable telemetry rate instead of one that tracks the frame rate.
            .add_plugins(lunco_telemetry::LunCoTelemetryPlugin)
            // Canonical Twin change-journal (op log). CORE substrate, not UI:
            // it must exist on the headless server + every client so authored
            // edits are recorded (the domain registries' `wire_*_journal_handle`
            // systems fire on `resource_added::<JournalResource>` and attach a
            // recorder to each DocumentHost). Previously added only by the
            // workbench UI plugin, so a headless networked host journaled
            // nothing — the blocker for journal-on-wire sync. Pure lifecycle
            // observers + resources; no GPU/egui. The workbench add is now
            // guarded to avoid a double-add (double observers).
            .add_plugins(lunco_doc_bevy::TwinJournalPlugin)
            // GravityPlugin now rides in via CelestialPlugin below (guarded).
            .add_plugins(EnvironmentPlugin)
            .add_plugins(TerrainPlugin)
            // Procedural crater + rock field generator. Owns the shared
            // `ObstacleFieldSpec` + `UpdateObstacleFieldSpec` only; the real ground
            // is the USD DEM terrain, which observes that command and stamps
            // craters / scatters rocks into its own grid.
            .add_plugins(ObstacleFieldPlugin)
            // Authoritative DEM terrain, analytic queries, and heightfield
            // colliders. Camera-driven visual LOD is installed by the GUI
            // presentation composition, not by server or scene-test hosts.
            .add_plugins(TerrainSurfacePlugin)
            // Celestial stack (doc 43): dormant unless the SCENE asks for it. Bodies
            // are authored in USD (`LunCoCelestialBodyAPI` — reference
            // `assets/celestial/solar_system.usda`), and every celestial subsystem
            // gates on that authored fact, so the flat luncosim arena gets no sky at
            // all. The luncosim avatar remains independent of BigSpace origin
            // ownership. The
            // generic link kernel (doc 49) is always on — it needs no hierarchy —
            // and publishes `LinkState` + `link.aos`/`link.los`, NOT `comms:*`
            // ports (there is no comms subsystem to own them).
            .insert_resource(lunco_celestial_spatial::CelestialConfig {
                spawn_observer_camera: false,
            })
            .add_plugins(lunco_celestial_spatial::CelestialPlugin)
            // Real VSOP2013/ELP body positions on ALL platforms (wasm too) —
            // this is the explicit provider required by orbital scenes.
            .add_plugins(lunco_celestial_ephemeris::EphemerisPlugin)
            // Connectivity rides on the generic link kernel the CelestialPlugin
            // registers (doc 49): geometry in Rust, verdict via the `link.connected`
            // hook, routing authored in rhai over `query("Links")`. There is no comms
            // Rust plugin. Scene-local endpoints opt into pose tracking via
            // `lunco:solarTracked`.
            .add_plugins(LunCoHardwarePlugin)
            .add_plugins(LunCoMobilityPlugin)
            // USD scene load + avian collider build + cosim wiring —
            // server-authoritative, headless-safe.
            .add_plugins(UsdPlugins)
            // Vessel input + possession command observers. Headless-safe:
            // leafwing's InputManager rides on bevy_input (no winit), so a server
            // just produces no input while the Drive/Brake/Possess command
            // observers + wire-type registrations the host needs stay live.
            .add_plugins(LunCoControllerPlugin)
            .add_plugins(LunCoAvatarPlugin)
            // Camera bindings and focus/return transactions are logical rig
            // state, independent of a render Camera. Keep them available to
            // semantic-control clients and headless production regressions.
            .add_plugins(lunco_avatar_camera::AvatarCelestialCameraPlugin)
            .add_systems(Startup, setup_luncosim)
            // Apply this interval's input snapshot before native integration.
            .configure_sets(
                FixedUpdate,
                (
                    PropagateCosimSet::Propagate,
                    ApplyForcesCosimSet::ApplyForces,
                )
                    .chain(),
            );
        configure_big_space_propagation_gates(app);
        // Every host installs the same Modelica engine from the simulation
        // composition. Presentation plugins do not create solver owners.
        app.add_plugins((
            lunco_modelica_core::ModelicaCorePlugin,
            lunco_modelica_execution::ModelicaExecutionPlugin,
            lunco_fmi::FmiPlugin,
        ));
        // The source library is provisioned beside the engine that compiles
        // from it.
        #[cfg(not(target_arch = "wasm32"))]
        app.add_plugins(lunco_modelica_assets::native_library::NativeLibraryIndexerPlugin);
        #[cfg(target_arch = "wasm32")]
        app.add_plugins(lunco_modelica_assets::web_library::WebLibraryPlugin);
        // Both native hosts service receipt owners in this explicit order.
        // Readiness wakes the host; each owner still validates its transaction.
        #[cfg(not(target_arch = "wasm32"))]
        app.configure_sets(
            lunco_core_runtime::SimulationCompletions,
            lunco_fmi::FmiCompletionSet.after(lunco_modelica_runtime::ModelicaSet::HandleResponses),
        )
        // A Modelica step reads the interval-start input sample and the
        // previous step's outputs feed this tick's physics, so the two are
        // independent within a tick (Jacobi exchange). Dispatch before Avian
        // integrates lets the worker wave run beside the solver. It dispatches
        // exactly when this cycle integrates: the physics clock projected in
        // FixedPreUpdate is live. FMI dispatch stays in FixedLast, after it.
        .configure_sets(
            FixedPostUpdate,
            lunco_modelica_runtime::ModelicaSet::SpawnRequests
                .run_if(lunco_physics::physics_is_live)
                .before(avian3d::schedule::PhysicsSystems::First),
        );
        // Dynamic USD bodies are first promoted in `ActivateDynamicBodies`.
        // The terrain support projection must observe that promotion before it
        // decides whether physics may resume; plugin insertion order is not a
        // valid synchronization contract for a streamed physics world.
        // USD→terrain projection (`lunco-usd-terrain`): an authored terrain prim with
        // `lunco:assetMode="dem"` gets a DEM heightfield built onto it from its child
        // layer prims, and hand edits author back onto the document's runtime layer.
        // Core (not GUI-gated): the headless server needs the collider for
        // deterministic physics, and the crate links no render code.
        app.add_plugins(lunco_usd_terrain::UsdTerrainPlugin);
        // Scene-time selection runs at the settled scene-transition boundary.
        // Until that result resets the time spine, celestial projection and
        // DEM/georeference construction stay gated; the first consumers then
        // share the selected scene epoch.
        app.configure_sets(
            Update,
            (
                lunco_usd_sim_celestial::CelestialProjectionSet::Projection,
                lunco_usd_terrain::UsdTerrainSet::Bridge,
                lunco_celestial_spatial::CelestialTerrainSet::Curvature,
                lunco_terrain_surface::TerrainSurfaceSet::Build,
            )
                .chain(),
        );
        // Curvature is a resource inserted by the celestial coupling system.
        // Apply that deferred insertion before the DEM build set so the first
        // oracle captures the final body radius instead of being restamped from
        // a provisional flat surface one frame later.
        app.add_systems(
            Update,
            ApplyDeferred
                .after(lunco_celestial_spatial::CelestialTerrainSet::Curvature)
                .before(lunco_terrain_surface::TerrainSurfaceSet::Build),
        );
        // The terrain scan is a lifecycle admission phase. It runs after the
        // USD terrain bridge but before the time spine can admit fixed work.
        app.add_systems(
            PreUpdate,
            track_ground_collider_pending
                .after(lunco_usd_terrain::UsdTerrainSet::Bridge)
                .before(lunco_time::SimulationAdmissionSet),
        );
        // LogDiagnosticsPlugin is loud (a multi-line summary every second) — gate
        // it on `--log-diag`.
        if args.iter().any(|a| a == "--log-diag") {
            app.add_plugins(bevy::diagnostic::LogDiagnosticsPlugin::default());
        }
    }
}

/// Hold simulation and dynamic-body activation while a DEM substrate is pending.
///
/// The USD terrain bridge runs before this system in `PreUpdate`, with command
/// application at that boundary, so the query sees the authoritative request
/// before `SimulationAdmissionSet` completes scene-readiness admission. A query over
/// every loaded USD prim is incorrect: most USD prims are not terrain and would
/// block the simulation on data unrelated to ground physics.
///
/// The terrain-surface owner removes the request after committing the built
/// collider and oracle. Its web worker marker remains through coarse preview
/// publication until full refinement reaches a terminal result. A
/// declared-but-uninstalled Twin DEM carries
/// [`lunco_usd_terrain::DemDatasetPending`] instead of a build request; that
/// state is equally not ready for dynamic admission. Each active terrain also
/// owns an exact `SimulationProgress` key so `SimTick`, co-simulation, and
/// physics cannot advance against an incomplete ground artifact. Presentation
/// and UI schedules continue while the key is held.
fn track_ground_collider_pending(
    building: Query<
        (
            Entity,
            Option<Ref<lunco_usd_bevy_scene::UsdPrimPath>>,
            Option<Ref<lunco_usd_terrain::DemDatasetPending>>,
            Option<Ref<lunco_usd_terrain::DemDatasetScanPending>>,
            Option<Ref<lunco_terrain_surface::DemTerrainRequest>>,
            Option<Ref<lunco_terrain_surface::terrain::DemWorkerJob>>,
        ),
        Or<(
            With<lunco_terrain_surface::DemTerrainRequest>,
            With<lunco_terrain_surface::terrain::DemWorkerJob>,
            With<lunco_usd_terrain::DemDatasetPending>,
            With<lunco_usd_terrain::DemDatasetScanPending>,
        )>,
    >,
    parents: Query<&ChildOf>,
    preview_roots: Query<(), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
    datasets: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    mut pending: ResMut<lunco_usd_sim_core::GroundColliderPending>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut active: Local<BTreeSet<lunco_core_runtime::SimulationProgressKey>>,
) {
    active.clear();
    for (entity, prim_path, dataset_pending, scan_pending, request, worker) in &building {
        if lunco_usd_bevy_scene::is_preview_only(entity, &parents, &preview_roots) {
            continue;
        }
        let key = lunco_core_runtime::SimulationProgressKey::terrain_preparation(entity);
        active.insert(key);
        if progress.contains(key)
            && !datasets.as_ref().is_some_and(|value| value.is_changed())
            && !prim_path.as_ref().is_some_and(|value| value.is_changed())
            && !dataset_pending
                .as_ref()
                .is_some_and(|value| value.is_changed())
            && !scan_pending
                .as_ref()
                .is_some_and(|value| value.is_changed())
            && !request.as_ref().is_some_and(|value| value.is_changed())
            && !worker.as_ref().is_some_and(|value| value.is_changed())
        {
            continue;
        }
        let label = prim_path.map_or_else(
            || format!("entity {}", entity.to_bits()),
            |path| path.path.clone(),
        );
        let reason = if let Some(required) = dataset_pending {
            let id = required.dataset_id();
            let detail = match datasets.as_deref() {
                None => "dataset registry unavailable".to_owned(),
                Some(datasets) => match datasets.state(id) {
                    None => "dataset declaration unavailable".to_owned(),
                    Some(lunco_assets_datasets::DatasetState::Failed(error)) => {
                        format!("failed: {error}")
                    }
                    Some(state) => state.kind().to_owned(),
                },
            };
            format!("Simulation waiting for required terrain dataset {id}: {detail} ({label})")
        } else if scan_pending.is_some() {
            format!("Inspecting required terrain datasets for {label}")
        } else {
            format!("Preparing physics terrain for {label}")
        };
        let unchanged = progress
            .blockers()
            .find(|blocker| blocker.key == key)
            .map(|blocker| blocker.reason == reason);
        match unchanged {
            Some(true) => {}
            Some(false) => {
                progress.update_reason(key, reason);
            }
            None => {
                progress.acquire(key, reason);
            }
        }
    }
    pending.0 = !active.is_empty();

    let completed: Vec<_> = progress
        .blockers()
        .filter(|blocker| {
            blocker.key.owner == lunco_core_runtime::SimulationProgressOwner::TerrainPreparation
                && !active.contains(&blocker.key)
        })
        .map(|blocker| blocker.key)
        .collect();
    for key in completed {
        progress.release(key);
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod host_service_tests {
    use super::*;
    use std::time::Duration;

    /// A stand-in for a co-simulated model: every fixed cycle hands a step to
    /// a worker thread and holds the barrier until its answer is admitted.
    #[derive(Resource)]
    struct Worker {
        ask: crossbeam_channel::Sender<()>,
        answers: crossbeam_channel::Receiver<()>,
        asked: u32,
    }

    fn ask(mut worker: ResMut<Worker>, mut barrier: ResMut<lunco_core_runtime::SimulationBarrier>) {
        worker.asked += 1;
        barrier.held = true;
        barrier.active_participants = 1;
        worker.ask.send(()).unwrap();
    }

    fn admit(worker: Res<Worker>, mut barrier: ResMut<lunco_core_runtime::SimulationBarrier>) {
        if worker.answers.try_recv().is_ok() {
            barrier.held = false;
        }
    }

    /// A host whose model answers from a worker thread, with or without the
    /// host's service, and the lease that keeps the worker registered.
    fn host(
        serviced: bool,
    ) -> (
        App,
        lunco_core_runtime::completion_readiness::SimulationCompletionLease,
    ) {
        let (ask_tx, ask_rx) = crossbeam_channel::unbounded::<()>();
        let (answer_tx, answer_rx) = crossbeam_channel::unbounded::<()>();
        std::thread::spawn(move || {
            while ask_rx.recv().is_ok() {
                // Longer than the host takes to reach the cycle boundary.
                std::thread::sleep(Duration::from_millis(3));
                if answer_tx.send(()).is_err() {
                    break;
                }
            }
        });
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, lunco_time::TimePlugin))
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .init_resource::<lunco_core_runtime::SimulationCompletionSources>()
            .init_resource::<lunco_core_runtime::SimulationExecutionMode>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .add_systems(FixedUpdate, ask)
            .add_systems(lunco_core_runtime::SimulationCompletions, admit);
        app.add_systems(
            RunFixedMainLoop,
            service_admitted_simulation.in_set(lunco_core::RuntimeCycleSet::Presentation),
        );
        if serviced {
            app.init_resource::<HostAwaitsReceipts>();
        }
        let lease = app
            .world_mut()
            .resource_mut::<lunco_core_runtime::SimulationCompletionSources>()
            .register(&answer_rx);
        app.insert_resource(Worker {
            ask: ask_tx,
            answers: answer_rx,
            asked: 0,
        });
        (app, lease)
    }

    fn asked(app: &App) -> u32 {
        app.world().resource::<Worker>().asked
    }

    fn awaits_its_model(app: &App) -> bool {
        app.world()
            .resource::<lunco_core_runtime::SimulationBarrier>()
            .held
    }

    /// The cycles one update runs of a grant of three under a held clock.
    fn cycles_in_the_update_after_a_grant(
        serviced: bool,
    ) -> (u32, lunco_time::RecordingClockState) {
        let (mut app, _lease) = host(serviced);
        app.world_mut()
            .trigger(lunco_time::HoldRecordingClock { held: true });
        app.update();
        let before = asked(&app);
        let quantum = app.world().resource::<Time<Fixed>>().timestep();
        app.world_mut().trigger(lunco_time::AdvanceRecordingClock {
            seconds: quantum.as_secs_f64() * 3.0,
        });
        app.update();
        (
            asked(&app) - before,
            app.world()
                .resource::<lunco_time::RecordingClockState>()
                .clone(),
        )
    }

    #[test]
    fn a_granted_interval_is_stepped_and_settled_in_one_update_while_a_model_answers() {
        let (cycles, state) = cycles_in_the_update_after_a_grant(false);
        assert_eq!(
            cycles, 1,
            "the fixed runner stops at the first step that awaits its model"
        );
        assert_eq!(
            state.waits_for,
            Some(lunco_time::RecordingClockWait::Participant)
        );
        let (cycles, state) = cycles_in_the_update_after_a_grant(true);
        assert_eq!(cycles, 3, "the host waits for each answer and runs on");
        assert!(state.settled, "the update ends settled: {state:?}");
    }

    #[test]
    fn a_realtime_host_runs_its_pending_cycles_in_one_update() {
        for (serviced, expected) in [(false, 1), (true, 3)] {
            let (mut app, _lease) = host(serviced);
            app.update();
            // Settle whatever the first update started.
            while awaits_its_model(&app) {
                app.world_mut()
                    .resource_mut::<lunco_core_runtime::SimulationCompletionSources>()
                    .wait_until_ready_or(std::time::Instant::now() + Duration::from_secs(1));
                lunco_core_runtime::admit_simulation_completions(app.world_mut());
            }
            let before = asked(&app);
            let quantum = app.world().resource::<Time<Fixed>>().timestep();
            app.world_mut()
                .resource_mut::<Time<Virtual>>()
                .advance_by(quantum * 3);
            app.world_mut().run_schedule(RunFixedMainLoop);
            assert_eq!(asked(&app) - before, expected, "serviced: {serviced}");
            assert_eq!(
                awaits_its_model(&app),
                !serviced,
                "a host that may wait ends its update settled"
            );
        }
    }
}

#[cfg(test)]
mod ground_collider_gate_tests {
    use super::*;
    use lunco_usd_bevy_scene::UsdPrimPath;
    use lunco_usd_bevy_stage::UsdStageAsset;

    #[test]
    fn terrain_progress_is_applied_before_the_first_fixed_tick() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            lunco_core_runtime::LunCoCoreRuntimePlugin,
            lunco_time::TimePlugin,
        ))
        .insert_resource(lunco_time::SceneTimeState {
            transition_id: None,
            phase: lunco_time::SceneTimePhase::Ready,
            selection: None,
        })
        .insert_resource(lunco_time::TimeTransport::default())
        .init_resource::<lunco_usd_sim_core::GroundColliderPending>()
        .add_systems(
            PreUpdate,
            track_ground_collider_pending
                .after(lunco_usd_terrain::UsdTerrainSet::Bridge)
                .before(lunco_time::SimulationAdmissionSet),
        );
        let terrain = app
            .world_mut()
            .spawn(lunco_terrain_surface::DemTerrainRequest {
                uri: "terrain/site".into(),
                half_window: 1.0,
                target_res: 0,
                lod_viz: false,
                collider_ring: false,
                collider: lunco_terrain_surface::TerrainColliderSettings::default(),
            })
            .id();

        // `PreUpdate` records the terrain work; the next `First` applies it to the clock.
        app.world_mut().run_schedule(PreUpdate);
        app.world_mut().run_schedule(First);
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 0);

        app.world_mut()
            .entity_mut(terrain)
            .remove::<lunco_terrain_surface::DemTerrainRequest>();
        app.world_mut().run_schedule(PreUpdate);
        app.world_mut().run_schedule(First);
        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 1);
    }

    #[test]
    fn authored_dem_preparation_holds_simulation_until_each_terrain_is_committed() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<lunco_usd_sim_core::GroundColliderPending>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .add_systems(PreUpdate, track_ground_collider_pending);

        // A loaded USD stage contains many prims that are not terrain. They do
        // not participate in this gate.
        let stage = Handle::<UsdStageAsset>::default();
        app.world_mut().spawn(UsdPrimPath {
            stage_handle: stage,
            path: "/Rover/Chassis".into(),
        });
        app.update();
        assert!(
            !app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );
        assert!(
            !app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );

        let terrain = app
            .world_mut()
            .spawn(lunco_terrain_surface::DemTerrainRequest {
                uri: "terrain/site".into(),
                half_window: 1.0,
                target_res: 0,
                lod_viz: false,
                collider_ring: false,
                collider: lunco_terrain_surface::TerrainColliderSettings::default(),
            })
            .id();
        let other_terrain = app
            .world_mut()
            .spawn((
                lunco_terrain_surface::DemTerrainRequest {
                    uri: "terrain/other".into(),
                    half_window: 1.0,
                    target_res: 0,
                    lod_viz: false,
                    collider_ring: false,
                    collider: lunco_terrain_surface::TerrainColliderSettings::default(),
                },
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: "/Terrain/other".into(),
                },
            ))
            .id();
        let scan_pending = app
            .world_mut()
            .spawn(lunco_usd_terrain::DemDatasetScanPending::new(
                lunco_assets_datasets::DatasetScope::Twin {
                    source_identity: "scan-fixture".to_owned(),
                    authority: None,
                    display_name: "Scan fixture".to_owned(),
                    root: std::path::PathBuf::new(),
                },
            ))
            .id();
        app.update();
        assert!(
            app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );
        let key = lunco_core_runtime::SimulationProgressKey::terrain_preparation(terrain);
        let other_key =
            lunco_core_runtime::SimulationProgressKey::terrain_preparation(other_terrain);
        let scan_key = lunco_core_runtime::SimulationProgressKey::terrain_preparation(scan_pending);
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .contains(scan_key)
        );

        // The browser publishes a coarse collider before the full worker result.
        // Keep simulation admission held across that staged completion.
        app.world_mut()
            .entity_mut(terrain)
            .remove::<lunco_terrain_surface::DemTerrainRequest>();
        app.world_mut()
            .entity_mut(terrain)
            .insert(lunco_terrain_surface::terrain::DemWorkerJob);
        app.update();
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );

        app.world_mut()
            .entity_mut(terrain)
            .remove::<lunco_terrain_surface::terrain::DemWorkerJob>();
        app.update();
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );
        assert_eq!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .blockers()
                .find(|blocker| blocker.key == key),
            None
        );
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .blockers()
                .any(|blocker| blocker.key == other_key)
        );
        assert!(
            app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );

        app.world_mut()
            .entity_mut(other_terrain)
            .remove::<lunco_terrain_surface::DemTerrainRequest>();
        app.world_mut()
            .entity_mut(scan_pending)
            .remove::<lunco_usd_terrain::DemDatasetScanPending>();
        app.update();
        assert!(
            !app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );
        assert!(
            !app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );

        let preview_root = app
            .world_mut()
            .spawn(lunco_usd_bevy_scene::UsdPreviewOnly)
            .id();
        app.world_mut().spawn((
            lunco_terrain_surface::DemTerrainRequest {
                uri: "terrain/preview".into(),
                half_window: 1.0,
                target_res: 0,
                lod_viz: false,
                collider_ring: false,
                collider: lunco_terrain_surface::TerrainColliderSettings::default(),
            },
            ChildOf(preview_root),
        ));
        app.update();
        assert!(
            !app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );
        assert!(
            !app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );
    }

    #[test]
    fn an_uninstalled_twin_dem_keeps_dynamic_activation_held() {
        let mut app = App::new();
        app.init_resource::<lunco_usd_sim_core::GroundColliderPending>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .add_systems(PreUpdate, track_ground_collider_pending);

        let pending = app
            .world_mut()
            .spawn(lunco_usd_terrain::DemDatasetPending::new(
                "summer-space-school/apollo15",
            ))
            .id();
        app.update();
        assert!(
            app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );

        app.world_mut().entity_mut(pending).despawn();
        app.update();
        assert!(
            !app.world()
                .resource::<lunco_usd_sim_core::GroundColliderPending>()
                .0
        );
        assert!(
            !app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );
    }
}

pub struct LunCoSimHeadlessPlugin {
    /// Host execution policy. Max-speed mode uses an explicit fixed duration
    /// and a zero-wait runner; realtime mode remains wall-clock paced.
    pub execution_mode: lunco_core_runtime::SimulationExecutionMode,
}

/// The wall-clock pacing of a headless host, read after every update.
///
/// The command surface can therefore switch `SimulationExecutionMode` without
/// restarting the host. The runner owns only wall-clock waiting; the time
/// spine and any deterministic recorder still own the duration fed to Bevy's
/// clock. In headless max-speed mode this pacing also installs the fixed
/// duration that the mode promises. Realtime restores automatic wall-clock
/// sampling when a live command switches back.
#[derive(Default)]
struct HeadlessPacing(
    Option<(
        lunco_core_runtime::SimulationExecutionMode,
        std::time::Duration,
    )>,
);

impl HeadlessPacing {
    /// How long after its start an update is followed by the next one.
    fn cadence(&mut self, world: &mut World) -> std::time::Duration {
        use lunco_core_runtime::SimulationExecutionMode::{MaxSpeed, Realtime};
        let mode = world
            .get_resource::<lunco_core_runtime::SimulationExecutionMode>()
            .copied()
            .unwrap_or_default();
        // The tick duration follows `SetSimulationRate`; max-speed steps and
        // the realtime cadence are re-derived whenever it changes.
        let step = std::time::Duration::from_secs_f64(
            world
                .resource::<lunco_core_runtime::SimulationTimeline>()
                .secs_per_tick(),
        );
        if self.0 != Some((mode, step)) {
            match mode {
                Realtime => lunco_time::set_time_update_strategy(
                    world,
                    bevy::time::TimeUpdateStrategy::Automatic,
                ),
                MaxSpeed => {
                    world.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(step));
                }
            }
            self.0 = Some((mode, step));
        }
        match mode {
            Realtime => step,
            MaxSpeed => std::time::Duration::ZERO,
        }
    }
}

/// Install the headless runner of a thread that may wait.
#[cfg(not(target_arch = "wasm32"))]
fn install_dynamic_headless_runner(app: &mut App) {
    // A headless host waits for receipts within the ordinary service deadline
    // (`service_admitted_simulation`), without repeating lifecycle and UI-free
    // application schedules for each coupled interval.
    app.init_resource::<HostAwaitsReceipts>();
    app.set_runner(|mut app| {
        use bevy::app::PluginsState;
        use std::time::Instant;

        let plugins_state = app.plugins_state();
        if plugins_state != PluginsState::Cleaned {
            while app.plugins_state() == PluginsState::Adding {
                std::thread::yield_now();
            }
            app.finish();
            app.cleanup();
        }

        let mut pacing = HeadlessPacing::default();
        loop {
            let started = Instant::now();
            app.update();

            if let Some(exit) = app.should_exit() {
                return exit;
            }

            let cadence = pacing.cadence(app.world_mut());
            if !cadence.is_zero() {
                loop {
                    let deadline = lunco_time::next_fixed_deadline(app.world(), started + cadence);
                    if Instant::now() >= deadline {
                        break;
                    }
                    app.world_mut()
                        .resource_mut::<lunco_core_runtime::SimulationCompletionSources>()
                        .wait_until_ready_or(deadline);
                    // Partial receipts do not need another application update.
                    // The same schedule serves First and native continuation;
                    // its systems retain one state and one validated reader.
                    lunco_core_runtime::admit_simulation_completions(app.world_mut());
                }
            }
        }
    });
}

/// Longest time a browser thread waits before it looks for the receipt of
/// a co-simulated model that holds the next step.
#[cfg(target_arch = "wasm32")]
const RECEIPT_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// Install the headless runner of a browser thread. Receipts, fetches and
/// sockets reach the thread through its event loop, so the runner is a future
/// that serves the events between two updates.
#[cfg(target_arch = "wasm32")]
fn install_dynamic_headless_runner(app: &mut App) {
    app.set_runner(|mut app| {
        use bevy::app::PluginsState;
        use bevy::platform::time::Instant;

        wasm_bindgen_futures::spawn_local(async move {
            while app.plugins_state() == PluginsState::Adding {
                lunco_wasm_thread::pause(Instant::now()).await;
            }
            app.finish();
            app.cleanup();

            let mut pacing = HeadlessPacing::default();
            loop {
                let started = Instant::now();
                app.update();
                if let Some(exit) = app.should_exit() {
                    if exit.is_error() {
                        error!("[luncosim] the headless App exited with {exit:?}");
                    }
                    return;
                }
                let next = started + pacing.cadence(app.world_mut());
                loop {
                    let deadline = lunco_time::next_fixed_deadline(app.world(), next);
                    let held = app
                        .world()
                        .get_resource::<lunco_core_runtime::SimulationBarrier>()
                        .is_some_and(|barrier| barrier.held);
                    let turn = if held {
                        deadline.min(Instant::now() + RECEIPT_POLL)
                    } else {
                        deadline
                    };
                    lunco_wasm_thread::pause(turn).await;
                    if Instant::now() >= deadline {
                        break;
                    }
                    lunco_core_runtime::admit_simulation_completions(app.world_mut());
                }
            }
        });
        AppExit::Success
    });
}

/// This host has no interactive frame to keep: its update may wait, within
/// the service slice, for the receipt of a co-simulated model.
///
/// Set by the native hosts without a window of their own: the headless host,
/// which is also the simulation thread of a windowed run, and the offscreen
/// recorder. A browser thread gets receipts between its updates only. A World
/// that draws an interactive window does not set it; its main thread services
/// ready work only.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource, Default)]
pub struct HostAwaitsReceipts;

/// Service the simulation time this update admitted, within the update.
///
/// A cycle that hands a step to a co-simulated model ends with the barrier
/// held, and the shared fixed runner returns: it never waits. Waiting belongs
/// to the host ([`HostAwaitsReceipts`]), and this is the one place where a
/// native host does it, in every execution mode and for every time source.
/// The host waits for each outstanding receipt and runs the next admitted
/// cycle, until nothing is pending or the update's service deadline. Pending
/// cycles therefore do not each cost an application update with its lifecycle
/// schedules and its publication to the window, and an update ends settled
/// or at its deadline. A recorder's grant of the held clock is stepped and
/// settled in the update that applies it, with no rule of its own.
#[cfg(not(target_arch = "wasm32"))]
fn service_admitted_simulation(world: &mut World) {
    if !world.contains_resource::<HostAwaitsReceipts>() {
        return;
    }
    let Some(deadline) = lunco_time::fixed_service_deadline(world) else {
        return;
    };
    let awaits_participant = |world: &World| {
        world
            .get_resource::<lunco_core_runtime::SimulationBarrier>()
            .is_some_and(|barrier| barrier.held && barrier.active_participants > 0)
    };
    while std::time::Instant::now() < deadline {
        if awaits_participant(world) {
            world
                .resource_mut::<lunco_core_runtime::SimulationCompletionSources>()
                .wait_until_ready_or(deadline);
            // A partial receipt keeps the barrier held; the loop waits again.
            lunco_core_runtime::admit_simulation_completions(world);
            continue;
        }
        if !lunco_time::can_service_pending_simulation(world) {
            return;
        }
        let tick = world.resource::<lunco_core_runtime::SimTick>().0;
        lunco_time::service_pending_simulation(world, || std::time::Instant::now() < deadline);
        if world.resource::<lunco_core_runtime::SimTick>().0 == tick && !awaits_participant(world) {
            // Something other than a participant keeps the cycle from running.
            return;
        }
    }
}

impl Default for LunCoSimHeadlessPlugin {
    fn default() -> Self {
        Self {
            execution_mode: lunco_core_runtime::SimulationExecutionMode::Realtime,
        }
    }
}

impl Plugin for LunCoSimHeadlessPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.execution_mode);

        // No winit event loop drives updates headless. Realtime mode uses the
        // fixed cadence as the server's wall-clock pacing; max-speed mode feeds
        // one fixed duration per update and removes the wait entirely. Both
        // modes still execute the same schedules and the same causal barrier.
        if matches!(
            self.execution_mode,
            lunco_core_runtime::SimulationExecutionMode::MaxSpeed
        ) {
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_secs_f64(1.0 / lunco_core_runtime::DEFAULT_SIMULATION_HZ),
            ));
        }
        install_dynamic_headless_runner(app);

        info!(
            "[luncosim] running HEADLESS (--no-ui), execution={:?}: no window/GPU/egui; local simulation only",
            self.execution_mode
        );
    }
}

#[derive(Resource, Default)]
struct BigSpaceOriginSettlePending(bool);

type HighPrecisionPropagationChanges = Or<(
    (With<FloatingOrigin>, Changed<CellCoord>),
    (
        With<CellCoord>,
        Without<Stationary>,
        Or<(Changed<Transform>, Changed<CellCoord>, Changed<ChildOf>)>,
    ),
    (With<Grid>, Changed<Children>),
    (With<Stationary>, Without<StationaryInitialized>),
)>;

/// Open the high-precision propagation set only when an input can change its output.
///
/// BigSpace's propagation system already prunes clean subtrees, but an active
/// channeled pass still creates a compute scope and walks grids before finding
/// clean work. The application owns the schedule boundary, while BigSpace
/// remains the sole owner of propagation and its per-entity rules. This
/// condition mirrors only authoritative inputs that can invalidate a
/// high-precision global transform; a false positive costs one ordinary pass,
/// while a false negative would leave rendered GlobalTransforms stale. The
/// per-compute local-origin unchanged flag is output, not persistent input.
fn high_precision_propagation_due(changed: Query<(), HighPrecisionPropagationChanges>) -> bool {
    !changed.is_empty()
}

type LocalOriginPropagationChanges = Or<(
    (With<FloatingOrigin>, Changed<CellCoord>),
    // The frame the origin sits in, whose whole pose places it.
    (
        With<lunco_spatial::OriginAnchor>,
        Or<(Changed<CellCoord>, Changed<Transform>)>,
    ),
    Or<(Changed<ChildOf>, Changed<Children>)>,
    Added<FloatingOrigin>,
    Added<Grid>,
    Added<BigSpace>,
)>;

/// Open BigSpace's local-origin walk for changed inputs or one settle pass.
fn local_origin_propagation_due(
    settle_pending: Res<BigSpaceOriginSettlePending>,
    changed: Query<(), LocalOriginPropagationChanges>,
) -> bool {
    !changed.is_empty() || settle_pending.0
}

/// Remember whether BigSpace needs one follow-up local-origin computation.
/// This scan runs only after an admitted propagation pass, not on idle frames.
fn update_big_space_origin_settle_pending(
    mut settle_pending: ResMut<BigSpaceOriginSettlePending>,
    grids: Query<&Grid>,
) {
    settle_pending.0 = grids
        .iter()
        .any(|grid| !grid.local_floating_origin().is_local_origin_unchanged());
}

/// Apply application-owned input admission without replacing BigSpace's systems.
fn configure_big_space_propagation_gates(app: &mut App) {
    app.init_resource::<BigSpaceOriginSettlePending>()
        .add_systems(
            PostStartup,
            update_big_space_origin_settle_pending
                .after(LocalFloatingOrigin::compute_all)
                .in_set(BigSpaceSystems::LocalFloatingOrigins),
        )
        .add_systems(
            PostUpdate,
            update_big_space_origin_settle_pending
                .after(LocalFloatingOrigin::compute_all)
                .in_set(BigSpaceSystems::LocalFloatingOrigins),
        );

    app.configure_sets(
        PostStartup,
        BigSpaceSystems::LocalFloatingOrigins.run_if(local_origin_propagation_due),
    )
    .configure_sets(
        PostUpdate,
        BigSpaceSystems::LocalFloatingOrigins.run_if(local_origin_propagation_due),
    )
    .configure_sets(
        PostStartup,
        BigSpaceSystems::PropagateHighPrecision.run_if(high_precision_propagation_due),
    )
    .configure_sets(
        PostUpdate,
        BigSpaceSystems::PropagateHighPrecision.run_if(high_precision_propagation_due),
    )
    .configure_sets(
        PostStartup,
        BigSpaceSystems::PropagateLowPrecision.run_if(low_precision_propagation_due),
    )
    .configure_sets(
        PostUpdate,
        BigSpaceSystems::PropagateLowPrecision.run_if(low_precision_propagation_due),
    );
}

type LowPrecisionPropagationChanges = Or<(
    Or<(Changed<Transform>, Added<Transform>)>,
    Or<(Changed<ChildOf>, Changed<Children>)>,
    (
        Or<(With<Grid>, With<CellCoord>)>,
        Or<(Changed<GlobalTransform>, Added<GlobalTransform>)>,
    ),
)>;

/// Open BigSpace's low-precision walk only when a local transform hierarchy or
/// an upstream high-precision root changed.
fn low_precision_propagation_due(
    changed: Query<(), LowPrecisionPropagationChanges>,
    // This is deliberately the same root predicate BigSpace uses for its low
    // precision walk. A descendant `GlobalTransform` is an OUTPUT of that walk;
    // treating it as an input makes the application reopen the walk because of
    // BigSpace's own previous-frame writes.
    mut removed_transforms: RemovedComponents<Transform>,
    mut removed_hierarchy: RemovedComponents<ChildOf>,
    mut removed_global_transforms: RemovedComponents<GlobalTransform>,
) -> bool {
    !changed.is_empty()
        || removed_transforms.read().next().is_some()
        || removed_hierarchy.read().next().is_some()
        || removed_global_transforms.read().next().is_some()
}

/// Install BigSpace's plugins, with cell changes that keep eased poses whole
/// and the debug hierarchy validator gated on topology changes. Every World
/// that carries the spatial hierarchy uses this.
pub fn add_big_space_plugins(app: &mut App) {
    app.add_plugins((BigSpaceDefaultPlugins, eased_recenter::EasedRecenterPlugin));
    #[cfg(debug_assertions)]
    gate_big_space_hierarchy_validation(app);
}

/// Keep BigSpace's debug hierarchy validator authoritative while avoiding a
/// full-tree walk on every settled frame. Hierarchy validity can change only
/// when the spatial component set or parent/child topology changes; transform
/// value changes do not alter which node kind an entity is.
#[cfg(debug_assertions)]
fn gate_big_space_hierarchy_validation(app: &mut App) {
    let removed = app
        .remove_systems_in_set(
            PostUpdate,
            big_space::validation::validate_hierarchy::<big_space::validation::SpatialHierarchyRoot>,
            bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly,
        )
        .expect("BigSpace hierarchy validator must be installed by BigSpaceDefaultPlugins");
    assert_eq!(
        removed, 1,
        "BigSpace hierarchy validator must be installed once"
    );
    app.add_systems(
        PostUpdate,
        big_space::validation::validate_hierarchy::<big_space::validation::SpatialHierarchyRoot>
            .run_if(big_space_hierarchy_validation_due)
            .after(TransformSystems::Propagate),
    );
}

#[cfg(debug_assertions)]
fn big_space_hierarchy_validation_due(
    changed_components: Query<
        (),
        Or<(
            Added<CellCoord>,
            Added<Transform>,
            Added<GlobalTransform>,
            Added<BigSpace>,
            Added<Grid>,
            Added<FloatingOrigin>,
            Added<ChildOf>,
            Changed<ChildOf>,
            Changed<Children>,
        )>,
    >,
    mut removed_cell: RemovedComponents<CellCoord>,
    mut removed_transform: RemovedComponents<Transform>,
    mut removed_global_transform: RemovedComponents<GlobalTransform>,
    mut removed_big_space: RemovedComponents<BigSpace>,
    mut removed_grid: RemovedComponents<Grid>,
    mut removed_floating_origin: RemovedComponents<FloatingOrigin>,
    mut removed_child: RemovedComponents<ChildOf>,
) -> bool {
    !changed_components.is_empty()
        || removed_cell.read().next().is_some()
        || removed_transform.read().next().is_some()
        || removed_global_transform.read().next().is_some()
        || removed_big_space.read().next().is_some()
        || removed_grid.read().next().is_some()
        || removed_floating_origin.read().next().is_some()
        || removed_child.read().next().is_some()
}
