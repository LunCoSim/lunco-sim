//! BigSpace projection and runtime integration for celestial mechanics.
//!
//! The sibling `lunco-celestial` package owns headless astronomy and semantic
//! frame values. This package owns the scene/runtime boundary: BigSpace grids,
//! ECS placement, gravity projection, terrain/visual integration, links, and
//! runtime scheduling.
//!
//! [`CelestialScenePlugin`] builds and places the celestial scene from the
//! shared `CelestialTime` sample; every World that presents a scene installs
//! it. [`CelestialPlugin`] adds the simulation side: site physics binding,
//! gravity, physical sampling, globe collision, terrain curvature, solar poses,
//! links and the celestial queries.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_celestial::{CelestialBodyRegistry, ReferenceFrame};
use lunco_celestial_spatial_core::{
    AuthoredBodyAlbedo, CelestialBodyDecl, LocalGravityField, OrbitalViewPin, ReferenceFrameIndex,
    SolarSystemRoot, update_reference_frame_index,
};
// Gravity *types* now live in lunco-environment; celestial owns only the
// gravity systems + `PointMassGravity` model (see `gravity.rs`).
use lunco_environment::{Gravity, GravityBody};

mod big_space_setup;
pub mod cadence;
mod globe_collision;
mod globe_lod;
mod gravity;
mod ground_anchor;
mod imagery;
pub mod link;
pub mod orbit_state;
pub mod placement;
pub mod pose;
pub mod queries;
mod sampling;
mod soi;
mod systems;
pub mod wifi;

pub mod commands;
pub use commands::*;

pub use big_space_setup::*;
pub use globe_collision::GlobeCollisionSettings;
pub use globe_lod::{GlobeLod, GlobeLodBudget, GlobeVisualReadiness};
pub use gravity::*;
pub use link::*;
pub use placement::*;
pub use pose::*;
pub use soi::*;
pub use systems::*;
pub use wifi::*;

#[derive(Event, Debug, Clone, Copy)]
pub struct SurfaceClickEvent {
    pub planet: Entity,
    pub click_pos_local: DVec3, // Relative to planet center (solar/root units)
    pub surface_normal: Vec3,
}

#[derive(Event, Debug, Clone, Copy)]
pub struct RoverClickEvent {
    pub rover: Entity,
}

/// Host configuration for optional observer-camera spawning.
#[derive(Resource, Debug, Clone, Copy)]
pub struct CelestialConfig {
    /// Spawn the celestial Observer Camera. BigSpace origin ownership remains
    /// with the persistent `OriginAnchor`; leave this off in apps that own
    /// their viewport camera (sandbox).
    pub spawn_observer_camera: bool,
}

impl Default for CelestialConfig {
    fn default() -> Self {
        Self {
            spawn_observer_camera: true,
        }
    }
}

/// `PreUpdate` set containing the celestial epoch chain (ephemeris → body
/// rotation → site anchor → bound placement). Systems that READ celestial
/// `Transform`/`CellCoord` state in `PreUpdate` (e.g. the gravity field)
/// must order `.after(CelestialEpochSet)` or they can interleave mid-chain
/// and observe half-updated grids.
#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
pub struct CelestialEpochSet;

/// The celestial scene: the solar-system BigSpace hierarchy that a scene's body
/// declarations build, the site scene's mount on its body's surface grid, the
/// placement of bodies and bound entities and the semantic sun at the shared
/// [`CelestialTime`](lunco_time::CelestialTime) sample, and the body visuals,
/// imagery and camera-driven globe LOD. It reads no simulation input, so a
/// presentation World installs it and places the same scene from the
/// simulation's mirrored clock.
pub struct CelestialScenePlugin;

/// The celestial simulation: [`CelestialScenePlugin`] plus the site physics
/// binding, gravity, physical boundary sampling, globe collision, terrain
/// curvature, solar-frame poses, links and the celestial queries.
pub struct CelestialPlugin;

/// Update phase that publishes the body-curvature input consumed by DEM
/// construction. It is separate from authored celestial projection because
/// terrain georeferencing must exist before the curvature owner can resolve its
/// body, while the DEM build must not capture the previous (flat) value.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CelestialTerrainSet {
    Curvature,
}

/// Give the persistent BigSpace root an explicit semantic frame as soon as it
/// exists. This lets generic camera/network state use the same framed-pose
/// path in non-celestial scenes instead of falling back to an unnamed parent
/// grid convention.
fn tag_world_reference_frame(trigger: On<Add<lunco_spatial::WorldRoot>>, mut commands: Commands) {
    commands
        .entity(trigger.entity)
        .try_insert(ReferenceFrame::World);
}

/// Backfill the semantic tag when a host installed its world shell before the
/// celestial plugin. Normal production startup is handled by the observer;
/// this keeps plugin composition order from changing frame semantics.
fn tag_existing_world_reference_frame(
    mut commands: Commands,
    roots: Query<Entity, (With<lunco_spatial::WorldRoot>, Without<ReferenceFrame>)>,
) {
    for root in &roots {
        commands.entity(root).try_insert(ReferenceFrame::World);
    }
}

impl Plugin for CelestialScenePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_hooks::HookRegistry>();
        if app.world().contains_resource::<AssetServer>()
            && !app.is_plugin_added::<lunco_materials::LuncoImagePlugin>()
        {
            app.add_plugins(lunco_materials::LuncoImagePlugin);
        }
        if !app.is_plugin_added::<lunco_embodiment_core::roles::EmbodimentCorePlugin>() {
            app.add_plugins(lunco_embodiment_core::roles::EmbodimentCorePlugin);
        }
        if !app.is_plugin_added::<lunco_terrain_globe::TerrainPlugin>() {
            app.add_plugins(lunco_terrain_globe::TerrainPlugin);
        }
        // Shared simulation time and its derived `WorldTime` view. Guarded so a
        // context that also adds it through another plugin can compose safely.
        if !app.is_plugin_added::<lunco_time::TimePlugin>() {
            app.add_plugins(lunco_time::TimePlugin);
        }
        app.init_resource::<CelestialConfig>();
        // Globe LOD consumes the shared presentation binding, not Bevy's
        // render activation flag. Keep the binding substrate available in
        // standalone celestial hosts as well as the full USD application.
        app.init_resource::<lunco_viewport_core::SceneViewport>();
        // Celestial shell geometry uses the same authoritative graphics
        // settings as USD projection. Initialise the documented default here
        // so setup does not substitute a private Balanced profile.
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        app.init_resource::<globe_lod::GlobeLodBudget>();
        // Celestial content always lives in the canonical persistent BigSpace
        // shell. Installing the shell here when a host has not already done so
        // keeps headless/test apps on the same hierarchy as production.
        if !app.is_plugin_added::<lunco_spatial::WorldShellPlugin>() {
            app.add_plugins(lunco_spatial::WorldShellPlugin);
        }
        app.register_type::<lunco_celestial::CelestialBody>();
        app.register_type::<ReferenceFrame>();
        app.init_resource::<ReferenceFrameIndex>();
        app.add_observer(tag_world_reference_frame);
        app.add_systems(
            First,
            (
                tag_existing_world_reference_frame,
                update_reference_frame_index,
            )
                .chain(),
        );
        app.insert_resource(CelestialBodyRegistry::default_system());

        // big_space::prelude::BigSpaceDefaultPlugins should be added by the application entry point
        // after disabling TransformPlugin.

        // Hierarchy spawn is gated by what the SCENE declares (`LunCoCelestialBodyAPI`
        // prims → `CelestialBodyDecl`), not by a host boolean, and is idempotent
        // (skipped while a `SolarSystemRoot` exists). In `Update` rather than `Startup`
        // so it fires whenever a scene with bodies loads — including at runtime.
        app.add_systems(
            Update,
            (
                big_space_setup::setup_big_space_hierarchy.run_if(
                    |q_decl: Query<(), With<CelestialBodyDecl>>,
                     q: Query<(), With<SolarSystemRoot>>| {
                        !q_decl.is_empty() && q.is_empty()
                    },
                ),
                big_space_setup::setup_observer_camera
                    .run_if(big_space_setup::observer_camera_needed),
                big_space_setup::link_body_declarations,
            )
                .chain(),
        );

        // Teardown is the first phase of the scene replacement transaction.
        // It cannot be inferred from a frame where declarations happen to be
        // absent: a restart may project the replacement declarations in the
        // same frame, so that state is never observable. Retire the old sky and
        // restore the persistent physics frame exactly once at the lifecycle
        // boundary, before any replacement prim is projected.
        app.add_systems(lunco_core::SceneTeardown, teardown_celestial_scene);

        // --- LEAD-PHASE SYNCHRONIZATION ---
        // Core celestial updates in PreUpdate for Coordinate Stability
        // for Gizmos (Update) and Physics (FixedUpdate).
        //
        // The celestial affine domain supplies exact physical boundary samples
        // and a cadence-gated presentation snapshot. Physical model inputs never
        // read the rendered body transforms or their solve cursor.
        // Orbital view MODE state (scene-hide, gravity hold, camera
        // park/restore) — the camera itself flies to the focused body; the
        // world is never re-posed for viewing (see `OrbitalViewPin`).
        app.init_resource::<OrbitalViewPin>();
        app.init_resource::<lunco_environment::SunState>();
        if !app.is_plugin_added::<lunco_input_core::InputBindingsPlugin>() {
            app.add_plugins(lunco_input_core::InputBindingsPlugin);
        }

        // Celestial cadence: the tree is re-solved on an ANGULAR ERROR BUDGET,
        // not at a fixed wall-clock Hz (the transport rate changes the epoch
        // step, so a fixed rate is wrong at different settings — see `cadence`).
        // When the geometric budget is exceeded, the complete celestial state
        // transaction re-solves from the shared CelestialTime sample.
        //
        // The cadence gate belongs on the systems that solve celestial state.
        // BigSpace propagation is driven by actual CellCoord/Transform and
        // hierarchy changes; no per-frame dirtying is allowed to manufacture a
        // change signal or hide an invalid low-precision subtree.
        app.init_resource::<cadence::CelestialSolvedEpoch>();
        app.init_resource::<cadence::CelestialMotionBound>();
        lunco_settings::AppSettingsExt::register_settings_section::<
            cadence::CelestialCadenceSettings,
        >(app);
        cadence::register_all_commands(app);
        // One writer, in `Last`, commits the CelestialTime sample after every
        // gated consumer has processed it. One epoch/revision pair keeps the
        // complete celestial state transaction together.
        // The structural half of the cluster gate: bumped in `First`, so an edge
        // (scene load, site edit, hierarchy rebuild) is visible to every gated
        // member in the same frame, and committed in `Last` with the epoch.
        app.init_resource::<cadence::CelestialInputsRevision>();
        app.add_systems(
            First,
            (
                cadence::bump_celestial_inputs_revision,
                cadence::refresh_motion_bound.run_if(
                    resource_changed::<cadence::CelestialInputsRevision>
                        .or_else(resource_changed::<CelestialBodyRegistry>)
                        .or_else(resource_changed::<lunco_celestial::EphemerisResource>),
                ),
            )
                .chain(),
        );
        app.add_systems(
            Last,
            cadence::commit_celestial_epoch
                .run_if(cadence::tracked_needs_solve())
                .run_if(lunco_time::scene_time_ready),
        );
        app.add_systems(
            PreUpdate,
            (
                ephemeris_update_system.run_if(cadence::tracked_needs_solve()),
                body_rotation_system.run_if(cadence::tracked_needs_solve()),
                // The solar hierarchy stays inertial. Site content is mounted
                // once beneath its body's rotating surface grid; no ancestor is
                // re-posed to make a site coincide with the world origin.
                placement::attach_site_scene_to_surface_grid.run_if(cadence::tracked_needs_solve()),
                placement::place_celestial_bound_entities.run_if(cadence::tracked_needs_solve()),
                // Every frame: an orbiting vessel moves kilometres per error
                // budget, and cameras follow it frame by frame.
                placement::place_orbiting_entities,
                update_sun_light_system.run_if(cadence::tracked_needs_solve()),
                soi_transition_system,
            )
                .chain()
                .in_set(CelestialEpochSet)
                .run_if(lunco_time::scene_time_ready)
                .after(lunco_time::SimulationAdmissionSet)
                .after(lunco_time::CelestialTimeSet),
        );

        // Prims that stand on the terrain wait for its height field. They are
        // placed in the update that publishes it, before physics judges the
        // initial poses of the bodies they carry.
        app.add_systems(
            Update,
            ground_anchor::place_ground_anchors
                .run_if(lunco_time::scene_time_ready)
                .after(lunco_terrain_surface::TerrainSurfaceSet::Build)
                .before(lunco_physics::PhysicsSupportSet::Consume),
        );

        // The DEM-to-globe handoff is one scene fact with two consumers: the
        // globe tiles cut their cover under the site terrain, and the globe
        // colliders (simulation only) join the same boundary. Every World that
        // places the scene composes it from its own DEM.
        app.add_systems(
            PreUpdate,
            placement::sync_globe_handoffs
                .after(CelestialEpochSet)
                .run_if(lunco_time::scene_time_ready),
        );

        app.add_systems(
            Update,
            celestial_visuals_system.run_if(lunco_time::scene_time_ready),
        );
        // Hide the local scene (its whole subtree) while the orbital world-pin
        // is active — the celestial tree is slid away, so the scene would fill
        // the foreground of the orbital view.
        app.add_systems(Update, placement::orbital_pin_scene_visibility);

        // Camera-driven cube-sphere LOD: streams each body's tiles (replaces the
        // old fixed 24-tile shell). See `crate::globe_lod`.
        //
        // A body's LOOK is content: if the scene bound a Material to the body's
        // prim, the ordinary USD → `ShaderLook` path authored it there and this
        // carries it onto the globe. Ordered before the LOD so an adopted look
        // and the tiles that carry it land in the same frame.
        //
        // Body IMAGERY is a declared dataset, not a path in this crate: the
        // manifest says which body each texture is of, and `imagery` binds
        // whatever is installed (downloaded, cached, or shipped in the
        // package). It runs BEFORE the authored-look adoption so a scene that
        // binds its own Material still wins — content overrules the default.
        app.init_resource::<imagery::BoundBodyImagery>();
        app.init_resource::<imagery::PendingBodyImagery>();
        app.configure_sets(
            Update,
            lunco_core::RuntimeCycleSet::Visualization
                .after(lunco_core::RuntimeCycleSet::Ui)
                .after(lunco_terrain_surface::TerrainSurfaceSet::Build),
        );
        app.add_systems(
            Update,
            (
                // Weakest first, so a stronger statement overwrites it in the
                // same frame: engine-wide dataset default → the map authored on
                // the prim → a full Material bound to the prim.
                imagery::bind_dataset_body_imagery,
                imagery::adopt_authored_body_albedo,
                big_space_setup::adopt_authored_body_look,
                globe_lod::update_globe_lod.run_if(globe_lod::globe_lod_update_due),
            )
                .chain()
                .in_set(lunco_core::RuntimeCycleSet::Visualization),
        );
    }
}

impl Plugin for CelestialPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<CelestialScenePlugin>() {
            app.add_plugins(CelestialScenePlugin);
        }
        app.init_resource::<lunco_port_core::ports::PortTopologyRevision>()
            .init_resource::<lunco_port_core::ports::PortTopologyState>();
        // Generic celestial geometry queries (Occultation / BodyPosition /
        // SolarPose) — the domain-free substrate authored subsystems compose
        // over (docs 10/12) — plus the solar-pose tracking system that feeds
        // the sole `SolarFramePose` reader path, including scene-local prims.
        queries::register_celestial_queries(app);
        globe_collision::install(app);
        app.register_type::<lunco_celestial_spatial_core::SolarTracked>();
        // Generic connectivity kernel: cadence-gated pairwise link solving in
        // Rust, verdict via the language-neutral `link.connected` hook, cadence
        // tunable live via `SetLinkCadence` (docs 10/12). Domain-free.
        app.init_resource::<link::LinkConfig>();
        app.init_resource::<link::LinkSolverState>();
        app.init_resource::<link::LinkClassCatalog>();
        app.register_type::<link::LinkConfig>();
        app.register_type::<lunco_celestial_spatial_core::LinkNode>();
        app.register_type::<lunco_celestial_spatial_core::LinkOccluder>();
        app.register_type::<lunco_celestial_spatial_core::LinkOcclusion>()
            .register_type_data::<lunco_celestial_spatial_core::LinkOcclusion, lunco_core::ReflectReadOnly>();
        app.register_type::<lunco_celestial_spatial_core::LinkState>();
        app.register_type::<lunco_celestial_spatial_core::LinkGeometryState>();
        app.register_type::<lunco_celestial_spatial_core::WifiNode>();
        app.register_type::<lunco_celestial_spatial_core::WifiState>();
        link::register_all_commands(app);
        app.add_observer(
            lunco_port_core::ports::bump_port_topology_on_add::<
                lunco_celestial_spatial_core::LinkNode,
            >,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<
                lunco_celestial_spatial_core::LinkNode,
            >,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_add::<
                lunco_celestial_spatial_core::LinkState,
            >,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<
                lunco_celestial_spatial_core::LinkState,
            >,
        );
        app.add_systems(PreUpdate, link::refresh_link_class_catalog);
        // Source projection can create link nodes later in the frame. Publish
        // their declared class ports before admitting connected Modelica inputs.
        app.init_schedule(lunco_cosim_core::schedule::InitializationSampling);
        app.add_systems(
            lunco_cosim_core::schedule::InitializationSampling,
            link::refresh_link_class_catalog,
        );
        app.add_systems(PostUpdate, link::check_link_state_structure);
        // `update_links` is a REGULAR (non-exclusive) system — it writes through
        // Commands and adds no extra command-flush sync point.
        //
        // Models and scripts read poses and links, so each step solves them at
        // its own start. Updates may run several steps, or none.
        app.init_resource::<pose::SolarPoseEpoch>();
        app.add_systems(
            FixedUpdate,
            (
                pose::update_solar_poses
                    .run_if(pose::solar_poses_due.or_else(link::link_solve_due))
                    .run_if(lunco_time::scene_time_ready),
                link::update_links.run_if(link::link_solve_due),
                wifi::update_wifi_links.run_if(wifi::wifi_links_due),
            )
                .chain()
                .after(lunco_time::StepTimeSet)
                .before(lunco_core::RuntimeCycleSet::Simulation),
        );
        app.add_systems(
            Update,
            (
                link::update_links.run_if(link::link_solve_due),
                wifi::update_wifi_links.run_if(wifi::wifi_links_due),
            )
                .chain()
                .run_if(lunco_time::simulation_is_parked),
        );
        // Expose the working peer's range + verdict as PORTS, so an authored RF model
        // (`assets/models/LunCo/Comms/CommsLink.mo`) can turn metres into bits/s off an ordinary
        // output→input wire.
        //
        // Registered as a backend rather than pushed into `SimComponent.outputs` by a
        // system: ports are read on demand, so there is no publish tick to get wrong.
        //
        // Registration order is resolution precedence, and cosim's builtins (Modelica
        // first) are already in by now, so a model that authors its own `link_*`
        // variable keeps it.
        app.world_mut()
            .get_resource_or_init::<lunco_port_core::ports::PortRegistry>()
            .register(link::LINK_PORT_BACKEND);
        app.add_observer(link::mark_link_port_surface_ready);
        // Keep a host-app gravity choice (e.g. the sandbox's flat gravity);
        // default to surface gravity for the full client.
        if app.world().get_resource::<Gravity>().is_none() {
            app.insert_resource(Gravity::surface());
        }
        app.add_observer(placement::withdraw_site_physics_domain);
        if !app.is_plugin_added::<GravityPlugin>() {
            app.add_plugins(GravityPlugin);
        }
        // A USD PhysicsScene is projected through deferred commands while the
        // scene prims are materialised.  Those commands may land after the
        // ordinary Update systems and restore stage-frame Gravity::Flat.  A
        // site scene has a different live contract: its root is migrated onto
        // a body-fixed tangent frame, so gravity must be derived from the
        // body's frame, not from the pre-migration USD stage axis.  Run this
        // finalisation in PostUpdate, after the USD projection has flushed,
        // before the next FixedUpdate computes LocalGravity and applies force.
        app.add_systems(PostUpdate, big_space_setup::sync_site_gravity);
        app.add_systems(lunco_core::SceneTeardown, link::reset_link_solver_state);

        // The site root is the simulation's physics frame, bound in the same
        // command flush in which the scene plugin makes it the site Grid.
        // Solar-frame poses feed the physical consumers (comms, solar power).
        app.add_systems(
            PreUpdate,
            (
                // A body added between two solves waits for its binding.
                placement::bind_site_physics
                    .run_if(cadence::tracked_needs_solve().or_else(placement::site_gravity_is_held))
                    .after(placement::attach_site_scene_to_surface_grid)
                    .before(placement::place_celestial_bound_entities),
                pose::update_solar_poses
                    .run_if(pose::solar_poses_due)
                    .run_if(lunco_time::simulation_is_parked)
                    .after(placement::place_celestial_bound_entities)
                    .before(update_sun_light_system),
            )
                .in_set(CelestialEpochSet)
                .run_if(lunco_time::scene_time_ready)
                .after(lunco_time::SimulationAdmissionSet)
                .after(lunco_time::CelestialTimeSet),
        );
        // Judged before admission, so a body of the site is never integrated in
        // the update in which it still lacks its gravitational parent.
        app.add_systems(
            PreUpdate,
            placement::hold_site_without_gravity.before(lunco_time::SimulationAdmissionSet),
        );
        app.register_type::<lunco_celestial_spatial_core::OrbitState>();
        app.add_systems(
            FixedUpdate,
            (
                orbit_state::publish_orbit_clock
                    .after(lunco_core_runtime::SimTickSet)
                    .before(lunco_cosim_core::schedule::CosimSet::Propagate),
                orbit_state::apply_orbit_states
                    .after(lunco_cosim_core::schedule::CosimSet::Propagate),
            )
                .run_if(lunco_time::scene_time_ready),
        )
        .add_systems(
            lunco_cosim_core::schedule::InitializationSampling,
            orbit_state::publish_orbit_clock.run_if(lunco_time::scene_time_ready),
        );
        app.add_observer(sampling::claim_body)
            .add_observer(sampling::release_body)
            .add_observer(sampling::claim_orbiter)
            .add_observer(sampling::release_orbiter)
            .add_systems(
                FixedUpdate,
                sampling::publish_inputs
                    .after(lunco_core_runtime::SimTickSet)
                    .before(lunco_environment::EnvironmentSet::Compute)
                    .run_if(lunco_time::scene_time_ready),
            )
            .add_systems(
                FixedPostUpdate,
                sampling::publish_endpoint
                    .after(avian3d::prelude::PhysicsSystems::Writeback)
                    .run_if(lunco_time::scene_time_ready),
            )
            .add_systems(
                PreUpdate,
                sampling::publish_endpoint
                    .after(CelestialEpochSet)
                    .run_if(lunco_time::scene_time_ready),
            )
            .add_systems(
                PostUpdate,
                sampling::publish_adopted_tick
                    .before(lunco_environment::project_environment_sun_to_light)
                    .run_if(lunco_time::scene_time_ready),
            )
            .add_systems(
                lunco_cosim_core::schedule::InitializationSampling,
                sampling::publish_endpoint.before(lunco_environment::EnvironmentSet::Compute),
            );

        // Curvature is consumed by DEM construction and stays on that
        // authoritative boundary.
        app.add_systems(
            Update,
            placement::sync_terrain_body_curvature
                .in_set(CelestialTerrainSet::Curvature)
                .before(lunco_terrain_surface::TerrainSurfaceSet::Build)
                .run_if(lunco_time::scene_time_ready),
        );
    }
}

/// Tear down everything the celestial subsystem spawned at the scene boundary.
///
/// This is the *architecture* that prevents the reload bugs by design, not by a
/// maintained despawn list:
///
/// * **Ownership marker.** Every celestial-owned root carries
///   [`CelestialDerived`](big_space_setup::CelestialDerived) — the solar hierarchy
///   and authored celestial bodies. Despawning those roots recursively removes
///   their grids, bodies, terrain tiles, labels, and other structural descendants.
///   A new ownership root is covered the moment it carries the marker; the invariant
///   lives in one line on the marker's doc.
/// * **Idempotent re-spawn.** The spawners gate on current outputs or stamp the
///   scene's body declarations. Those scene-owned prims and markers are removed
///   together, so a replacement scene can project its own bodies.
/// * **Resource state reset.** Terrain-curvature coupling is a resource rather
///   than an entity, so it is reset here explicitly.
///
/// The time owner installs the selected scene epoch and restores the celestial
/// `TimeDomain` as an identity child of `WorldTime`. It anchors that epoch at
/// the current global `SimTick`, preserving the fixed-cycle history while
/// celestial consumers wait for scene admission.
fn teardown_celestial_scene(
    mut commands: Commands,
    mut active_physics_frame: ResMut<lunco_spatial::ActivePhysicsFrame>,
    q_derived: Query<Entity, With<big_space_setup::CelestialDerived>>,
    q_world_grid: Query<Entity, With<lunco_spatial::WorldGrid>>,
    mut orbital_pin: ResMut<OrbitalViewPin>,
    curvature: Option<Res<lunco_terrain_surface::TerrainBodyCurvature>>,
) {
    // `attach_site_scene_to_surface_grid` selects a celestial surface Grid as
    // Avian's active frame. That Grid is part of the scene-owned hierarchy and
    // is about to be despawned, so restore the persistent shell frame in the
    // same lifecycle operation. Leaving an Entity id to a dead Grid makes the
    // physics bridge's next frame conversion structurally impossible.
    let world_grid = q_world_grid
        .single()
        .expect("WorldShellPlugin must provide exactly one persistent WorldGrid");
    // This assignment is intentionally immediate. `clear_scene_entities` queues
    // this teardown from inside a larger scene-replacement command buffer, and
    // the replacement mount is queued after it. Inserting the resource through
    // `Commands` would append the reset behind the replacement mount and restore
    // the outgoing WorldRoot AFTER the new body-fixed frame had been selected.
    // That made the bridge transport the live bodies into the wrong Avian frame.
    active_physics_frame.0 = world_grid;

    let mut n = 0;
    for e in &q_derived {
        // `try_despawn` (not `despawn`): a marked entity already parented under the
        // hierarchy is removed by its ancestor's recursive despawn, so by the time this
        // command applies it may be gone — `try_` makes that a no-op, not a warning.
        commands.entity(e).try_despawn();
        n += 1;
    }

    // The pin is a scene-scoped presentation fact. The avatar that owned the
    // orbit transaction is about to be retired with the outgoing scene, so
    // retaining the pin would make the replacement scene look orbital without
    // a valid `OrbitViewReturn` to restore its authored surface camera.
    *orbital_pin = OrbitalViewPin::default();
    if curvature.is_some() {
        commands.remove_resource::<lunco_terrain_surface::TerrainBodyCurvature>();
    }

    info!("[celestial] scene teardown retired {n} derived entities");
}

/// Standalone gravity plugin — registers gravity configuration types.
///
/// Provides:
/// - [`Gravity`] resource (Flat or Surface mode)
/// - [`lunco_environment::GravityProvider`] / [`GravityBody`] components
/// - [`LocalGravityField`] resource + `update_local_gravity_field` for the
///   avatar's "up" direction (camera/UI use)
///
/// Does **NOT** apply gravity forces to `RigidBody` entities. For that, also
/// add [`lunco_environment::EnvironmentPlugin`](https://docs.rs/lunco-environment),
/// which computes per-entity `LocalGravity` and applies forces to Avian.
///
/// Use this when you only need gravity configuration without the full
/// `CelestialPlugin`. The full client should use `CelestialPlugin` which
/// includes this.
pub struct GravityPlugin;

impl Plugin for GravityPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LocalGravityField>();
        // `update_local_gravity_field` reads the pin to HOLD the field while an
        // orbital view is active. `CelestialPlugin` also inits it, but this
        // plugin is the documented "gravity without the full CelestialPlugin"
        // entry point, so it must stand alone — otherwise the system panics on
        // a missing `Res` in any app that adds only this. `init_resource` is
        // idempotent, so adding both plugins is still fine.
        app.init_resource::<OrbitalViewPin>();
        app.register_type::<GravityBody>();
        // AFTER the celestial epoch chain: this system reads celestial
        // Transform/CellCoords via `world_position_seeded`; unordered it could
        // interleave mid-chain and compute gravity from half-updated grids
        // (measured: alternating ~1e11 m body offsets → randomly flipping
        // gravity vector → the "surface jitter" in site-anchored scenes).
        // The field follows the configured `Gravity`; an app whose gravity
        // arrives later (a presentation World mirroring the simulation's)
        // keeps the default field until it does.
        app.add_systems(
            PreUpdate,
            update_local_gravity_field
                .after(CelestialEpochSet)
                .run_if(resource_exists::<lunco_environment::Gravity>),
        );
        // NOTE: `gravity_system` (force application to RigidBodies) lives in
        // `lunco-environment`'s `EnvironmentPlugin` and consumes `LocalGravity`.
        // Add EnvironmentPlugin alongside GravityPlugin for full gravity behavior.
    }
}

#[cfg(test)]
mod scene_teardown_tests {
    use super::*;

    fn queue_teardown_then_select_replacement(mut commands: Commands, replacement: Entity) {
        commands.queue(lunco_core::run_scene_teardown);
        commands.queue(move |world: &mut World| {
            world.insert_resource(lunco_spatial::ActivePhysicsFrame(replacement));
        });
    }

    #[test]
    fn replacement_declarations_cannot_suppress_celestial_teardown() {
        let mut app = App::new();
        app.init_resource::<OrbitalViewPin>();
        app.add_systems(lunco_core::SceneTeardown, teardown_celestial_scene);

        let world_grid = app.world_mut().spawn(lunco_spatial::WorldGrid).id();
        let outgoing_frame = app.world_mut().spawn_empty().id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(outgoing_frame));
        let outgoing = app
            .world_mut()
            .spawn(big_space_setup::CelestialDerived)
            .id();
        // This is the restart shape that defeated the former Update/run_if:
        // replacement declarations already exist before the next frame.
        let replacement_decl = app
            .world_mut()
            .spawn(CelestialBodyDecl {
                naif: lunco_celestial::ephemeris_id::MOON,
            })
            .id();

        lunco_core::run_scene_teardown(app.world_mut());

        assert!(app.world().get_entity(outgoing).is_err());
        assert!(app.world().get_entity(replacement_decl).is_ok());
        assert_eq!(
            app.world()
                .resource::<lunco_spatial::ActivePhysicsFrame>()
                .0,
            world_grid
        );
    }

    #[test]
    fn teardown_frame_reset_cannot_overwrite_replacement_frame() {
        let mut app = App::new();
        app.init_resource::<OrbitalViewPin>();
        app.add_systems(lunco_core::SceneTeardown, teardown_celestial_scene);

        let world_grid = app.world_mut().spawn(lunco_spatial::WorldGrid).id();
        let outgoing_frame = app.world_mut().spawn_empty().id();
        let replacement_frame = app.world_mut().spawn_empty().id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(outgoing_frame));
        app.world_mut().spawn(big_space_setup::CelestialDerived);

        app.add_systems(Update, move |commands: Commands| {
            queue_teardown_then_select_replacement(commands, replacement_frame);
        });
        app.update();

        assert_eq!(
            app.world()
                .resource::<lunco_spatial::ActivePhysicsFrame>()
                .0,
            replacement_frame,
            "deferred celestial teardown reset overwrote the replacement physics frame"
        );
        assert_ne!(
            app.world()
                .resource::<lunco_spatial::ActivePhysicsFrame>()
                .0,
            world_grid
        );
    }

    #[test]
    fn scene_teardown_clears_the_outgoing_orbital_presentation_pin() {
        let mut app = App::new();
        app.insert_resource(OrbitalViewPin {
            active: true,
            body: lunco_celestial::ephemeris_id::EARTH,
            dir: DVec3::X,
            distance: 42.0,
        });
        app.add_systems(lunco_core::SceneTeardown, teardown_celestial_scene);

        let world_grid = app.world_mut().spawn(lunco_spatial::WorldGrid).id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(world_grid));

        lunco_core::run_scene_teardown(app.world_mut());

        assert_eq!(
            *app.world().resource::<OrbitalViewPin>(),
            OrbitalViewPin::default()
        );
    }
}
