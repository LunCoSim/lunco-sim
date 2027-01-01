//! Bevy plugin for streamed terrain.
//!
//! Wires the authoritative DEM → oracle → physics pipeline. Camera-driven LOD,
//! derived visual maps, and terrain overlays are installed separately by
//! [`TerrainSurfaceVisualizationPlugin`], so a server does not schedule them.

use bevy::prelude::*;

/// Update phases owned by the terrain substrate.
///
/// The support index is deliberately a named phase rather than relying on
/// plugin insertion order. Physics producers can order their admission phase
/// before this set, so a body promoted during the current update is included in
/// the same support decision that gates its first physics step.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerrainSurfaceSet {
    /// Build or recompose the authoritative DEM/oracle before visual products
    /// consume its surface identity.
    Build,
    /// Project changed Avian bodies/colliders/joints into terrain support data.
    PhysicsSupportCache,
    /// Apply streamed-tile shadow intent after the finalized BigSpace render
    /// frame has been published and any terrain-local cache decision is ready.
    RenderShadowBinding,
}

/// Hold everything this crate computes into the shared cache within one limit.
#[cfg(not(target_arch = "wasm32"))]
fn limit_computed_cache(settings: Res<lunco_settings::CacheSettings>) {
    use lunco_precompute::retention::{CacheLimit, set_cache_limit};
    const MIB: u64 = 1024 * 1024;
    let limit = CacheLimit {
        root: lunco_assets_core::cache_dir(),
        namespaces: vec![
            crate::tile_cache::CACHE_NAMESPACE,
            crate::relief_pages::CACHE_NAMESPACE,
            crate::derived_layers::CACHE_NAMESPACE,
            lunco_terrain_bake::REGOLITH_CACHE_NAMESPACE,
        ],
        max_bytes: settings.computed_terrain_max_mib * MIB,
    };
    set_cache_limit(limit, |outcome| match outcome {
        Ok(report) if report.removed_entries > 0 => info!(
            "[terrain] removed {} unused cache entries ({} MiB) of {} ({} MiB)",
            report.removed_entries,
            report.removed_bytes / MIB,
            report.entries,
            report.bytes / MIB,
        ),
        Ok(_) => {}
        Err(error) => warn!("[terrain] the cache is over its limit and was not reduced: {error}"),
    });
}

/// Authoritative terrain plugin — registers DEM construction, queries, layers,
/// and collider-ring systems. It is suitable for GUI, headless, and server apps.
pub struct TerrainSurfacePlugin;

impl Plugin for TerrainSurfacePlugin {
    fn build(&self, app: &mut App) {
        {
            use lunco_core::AppSceneExt;
            app.init_scene_resource::<crate::stream_viz::TerrainCameraTargets>();
        }
        use lunco_settings::AppSettingsExt;
        app.init_resource::<lunco_physics::PhysicsInitializationExternalValidator>();
        app.world_mut()
            .resource_mut::<lunco_physics::PhysicsInitializationExternalValidator>()
            .0 = true;
        lunco_settings::ensure_download_settings(app);
        app.register_settings_section::<lunco_settings::TerrainSettings>();
        app.register_type::<lunco_settings::TerrainSettings>();
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.register_settings_section::<lunco_settings::CacheSettings>();
            app.add_systems(
                Update,
                limit_computed_cache.run_if(resource_changed::<lunco_settings::CacheSettings>),
            );
        }
        app.register_type::<crate::georef::TerrainGeoref>();
        app.register_type::<crate::georef::FlatSiteSurface>();
        // Terrain layer realization uses this shared quality setting in GUI
        // and headless compositions. Visual LOD resources are installed by
        // `TerrainSurfaceVisualizationPlugin` only.
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        // M3: spawn a static DEM terrain (mesh + heightfield collider) on the
        // `SpawnDemTerrain` command. See `crate::terrain`.
        crate::terrain::register(app);
        crate::collider_ring::register_all_commands(app);
        app.init_resource::<crate::SurfaceOcclusionBudget>();
        crate::solar_visibility::register_solar_membership(app);
        app.add_systems(
            FixedUpdate,
            crate::solar_visibility::publish_probe_visibility
                .in_set(lunco_environment::EnvironmentSet::Apply)
                .after(lunco_environment::resolve_sight_lines)
                .after(lunco_environment::resolve_probe_suns)
                .before(lunco_cosim_core::schedule::CosimSet::Propagate),
        );
        app.add_systems(
            lunco_cosim_core::schedule::InitializationSampling,
            crate::solar_visibility::publish_probe_visibility
                .after(lunco_environment::EnvironmentSet::Apply)
                .run_if(crate::solar_visibility::initialization_sample_ready),
        );
        // The wait above is a held run condition; report its reason while it
        // lasts (frame-rate, since a held scene runs no fixed ticks).
        app.add_systems(
            Update,
            crate::solar_visibility::report_initialization_sample_wait,
        );
        // Expose the DEM height field to the API / scripting surface as
        // `query("TerrainHeight", #{x, z})` — analytic height/normal/slope, no
        // raycast. See `crate::query`.
        crate::query::register_terrain_queries(app);
        if !app.is_plugin_added::<TerrainFramePosePlugin>() {
            app.add_plugins(TerrainFramePosePlugin);
        }
        // Runtime imagery products (`SetTerrainImagery`, `TerrainImagery`)
        // are terrain data with statistics; the visualization plugin only
        // binds their drape to streamed tiles.
        crate::imagery::register(app);
        crate::raster_layers::register(app);
        // The active physics support contract is inspectable at RUNTIME: the ring
        // component is reflected and registered, so the Inspector and reflection
        // API can inspect or retune the authored physics lattice live.
        app.register_type::<crate::collider_ring::TerrainColliderRing>();
        app.register_type::<avian3d::prelude::NarrowPhaseConfig>();
        lunco_physics::MovableBodyPlugin::require(app);
        app.init_resource::<crate::collider_ring::PhysicsSupportCache>();
        app.add_systems(
            lunco_core::SceneTeardown,
            crate::collider_ring::clear_terrain_collider_admission,
        );
        app.configure_sets(Update, TerrainSurfaceSet::PhysicsSupportCache);
        // Physics owns the support contract; this cache turns Avian's change
        // events into a stable assembly projection. Ring selection and the
        // readiness hold both consume that projection instead of rebuilding the
        // physics topology on every render frame.
        app.add_systems(
            Update,
            crate::collider_ring::update_physics_support_cache
                .in_set(TerrainSurfaceSet::PhysicsSupportCache)
                .in_set(lunco_physics::PhysicsSupportSet::Consume),
        );
        // Composable TERRAIN LAYER stack (authored as USD child layer prims; craters
        // stamp into the grid, rocks scatter on the surface). The parser registry maps
        // each `lunco:layer` type → a parser; register more with `App::add_terrain_layer`
        // — no changes to the build/scatter/regen systems. See `crate::terrain_layers`.
        app.init_resource::<crate::terrain_layers::TerrainLayerParserRegistry>();
        app.add_systems(Update, crate::terrain_layers::warn_of_unfelt_relief);
        app.add_plugins(TerrainScatterPlugin {
            products: crate::terrain_layers::TerrainScatterProducts::BodiesAndVisuals,
        });
        app.configure_sets(
            Update,
            TerrainScatterSet
                .after(crate::terrain::start_dem_restamp)
                .after(crate::terrain::finish_dem_restamp),
        );
        // The frame contract the whole analytic surface rests on: a DEM terrain
        // is grid-direct at the origin cell, so oracle coordinates ARE world-grid
        // coordinates (`crate::surface_query`). Checked when a terrain appears,
        // not assumed in a comment — an authored transform on a terrain prim is
        // honoured by no two subsystems the same way.
        app.add_systems(Update, crate::surface_query::report_unreachable_dem_frame);
        // M7 (physics): opt-in canonical-resolution heightfield COLLIDER ring.
        // Inert unless a DEM is built with `collider_ring`; then it replaces the
        // static collider with deterministic per-tile colliders streamed around the
        // dynamic physical bodies and their support footprints. See
        // `crate::collider_ring`.
        app.add_systems(
            Update,
            (
                // AFTER the restamp swap: `finish_dem_restamp` writes the new
                // `DemHeightField` immediately and publishes its shared
                // `TerrainSurfaceChange` via deferred commands. The sync point
                // makes the matching surface key and dirty bounds visible
                // before the ring chooses bounded or full invalidation.
                crate::collider_ring::update_collider_ring
                    .after(crate::terrain::finish_dem_restamp)
                    .after(crate::collider_ring::update_physics_support_cache),
                // Explicit ring edits mark resident tiles stale so the active
                // physics lattice reaches the ground already under the wheels.
                // Change-driven — the query is empty on every frame nobody edits
                // the ring.
                crate::collider_ring::invalidate_ring_on_retune
                    .before(crate::collider_ring::update_collider_ring),
                // Change-driven: early-outs unless a `TerrainColliderRing`
                // removal event fired this frame.
                crate::collider_ring::despawn_orphaned_collider_tiles,
            ),
        );
        // Freeze the sim while a DEM terrain is still building — and, on ring
        // terrains, until the ring tiles under every dynamic body are resident —
        // so dynamic bodies don't fall through the not-yet-ready collider (esp. web,
        // where the DEM load is slow). See `collider_ring::hold_physics_until_dem_ready`.
        // The physics hold and shared causal admission hold leave the user's
        // play state untouched and release together once terrain is safe.
        app.add_systems(
            Update,
            crate::collider_ring::hold_physics_until_dem_ready
                .after(crate::collider_ring::update_collider_ring),
        );
        // One host update can run many fixed ticks; at a high transport rate a
        // rover crosses several ring tiles between two `Update`s. Re-derive the
        // support footprint from the stepped bodies, place the baked tiles it
        // asks for and re-evaluate residency after every physics step, so the next
        // tick is admitted only while the tiles under and around every dynamic
        // assembly are live. A hold raised here ends the current fixed service;
        // `Update` places the tiles whose bakes were missing and releases it.
        app.add_systems(
            FixedPostUpdate,
            (
                crate::collider_ring::update_physics_support_cache,
                crate::collider_ring::update_collider_ring,
                crate::collider_ring::hold_physics_until_dem_ready,
            )
                .chain()
                .after(avian3d::prelude::PhysicsSystems::Last),
        );
        // NOTE: the "tunnel rescue" safety net was DELETED. It masked the real
        // defect — physics resumed one frame before the ring collider was live in
        // avian's broad-phase (`hold_physics_until_dem_ready` gated on queued map
        // membership, now on `ColliderAabb` liveness) AND the Dynamic wheels had no
        // CCD, so they free-fell through the one-sided heightfield. Both are fixed
        // (`SweptCcd` on the wheels + liveness-gated hold), so a body can no longer
        // end up under the terrain and needs no reseat.
        // Validate authored dynamic poses after the terrain collider is live.
        // This is a diagnostic/admission boundary only: it never moves a body
        // or invents a support pose.
        app.add_systems(
            Update,
            crate::collider_ring::validate_initial_physics_poses
                .in_set(lunco_physics::PhysicsSupportSet::Consume),
        );
        // NO automatic overturn recovery. A vessel on its roof stays there until
        // someone recovers it — the Recover tool, or `recover::vessel(id)` from
        // rhai, both landing on the `RecoverVessel` command in `collider_ring`.
        // The old `FixedUpdate` auto-righting hid the terrain/suspension problem
        // that put the rover there in the first place.
    }
}

/// Publish each terrain oracle's complete rigid pose in the active physics
/// frame before any Update-stage input or tool consumer runs. Surface queries
/// read it in every World that holds the terrain.
pub struct TerrainFramePosePlugin;

impl Plugin for TerrainFramePosePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PreUpdate,
            crate::surface_query::update_terrain_physics_frame_poses,
        );
    }
}

/// Scatter layer content (rocks) onto built terrains. [`TerrainSurfacePlugin`]
/// installs it with bodies; a presentation World that mirrors a simulation
/// installs it with [`TerrainScatterProducts::Visuals`](crate::terrain_layers::TerrainScatterProducts).
pub struct TerrainScatterPlugin {
    pub products: crate::terrain_layers::TerrainScatterProducts,
}

/// The scatter and its bounded admission run in this set, after the terrain's
/// height field settles for the frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct TerrainScatterSet;

impl Plugin for TerrainScatterPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        app.insert_resource(self.products);
        // Boulder meshes + the single boulder material, shared by every rock layer
        // (procedural scatter AND `PlaceRock`) so rocks batch instead of each one
        // adding a draw call + a bind group.
        app.init_resource::<crate::terrain_layers::SharedRockAssets>();
        app.init_resource::<crate::terrain_layers::PendingTerrainRockAdmission>()
            .add_systems(
                lunco_core::SceneTeardown,
                crate::terrain_layers::clear_pending_terrain_rocks,
            );
        app.init_resource::<crate::terrain_layers::TerrainScatterQualitySignature>();
        app.add_systems(
            Update,
            (
                crate::terrain_layers::mark_terrain_scatter_quality_changed
                    .run_if(resource_changed::<lunco_render::RenderingQualitySettings>),
                crate::terrain_layers::scatter_terrain_layers,
                crate::terrain_layers::admit_pending_terrain_rocks,
            )
                .chain()
                .in_set(TerrainScatterSet),
        );
    }
}

/// Camera-driven terrain products for applications with a visual surface.
///
/// Keep this plugin out of headless/server compositions. Physics terrain and
/// height queries remain available through [`TerrainSurfacePlugin`].
pub struct TerrainSurfaceVisualizationPlugin;

impl Plugin for TerrainSurfaceVisualizationPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
            app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
        }
        app.register_type::<crate::stream_viz::TerrainVisualFocus>();
        if !app.is_plugin_added::<crate::imagery_prim::PrimImageryPlugin>() {
            app.add_plugins(crate::imagery_prim::PrimImageryPlugin);
        }
        if !app.is_plugin_added::<TerrainFramePosePlugin>() {
            app.add_plugins(TerrainFramePosePlugin);
        }
        // Tile publication certifies the navigating camera against the surface
        // within this work budget, in whichever World presents the terrain.
        app.init_resource::<crate::SurfaceOcclusionBudget>();
        app.init_resource::<lunco_core::RuntimeFaults>();
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        crate::stream_viz::register_all_commands(app);
        // Streaming state exists only where tiles are drawn, so that World
        // serves its status.
        lunco_physics::init_simulation_pose_reads(app);
        app.init_resource::<lunco_api::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::ApiQueryRegistry>()
            .register(crate::query::TerrainLodStatusProvider);
        app.add_observer(crate::stream_viz::invalidate_removed_shader_look_ready);
        app.add_observer(crate::stream_viz::cancel_terrain_view_preparation);
        app.init_resource::<crate::stream_viz::LodMeshCache>();
        {
            use lunco_core::AppSceneExt;
            app.init_scene_resource::<crate::stream_viz::TerrainStreamStatus>();
            app.init_scene_resource::<crate::stream_viz::TerrainDetailDemands>();
        }
        app.init_resource::<lunco_viewport_core::SceneViewport>();
        app.init_resource::<crate::stream_viz::TerrainStreamFrameDriven>();
        app.init_resource::<crate::stream_viz::TerrainStreamCadence>();
        app.init_resource::<crate::stream_viz::TerrainCoverResults>();
        #[cfg(not(target_arch = "wasm32"))]
        app.init_resource::<crate::stream_viz::TerrainTileBakeResults>();
        app.add_systems(PreUpdate, crate::stream_viz::advance_terrain_stream_cadence);
        app.init_resource::<crate::annotations::SurfaceAnnotationSettings>();
        app.init_resource::<crate::annotations::SurfaceAnnotationImages>();
        app.init_resource::<lunco_render::data_texture::DataTextureUpdates>();
        app.add_systems(
            lunco_core::SceneTeardown,
            crate::annotations::clear_surface_annotations,
        );
        app.add_systems(
            Update,
            (
                crate::annotations::prepare_surface_annotations
                    .in_set(crate::annotations::SurfaceAnnotationSet::Prepare),
                crate::annotations::publish_surface_annotations
                    .in_set(crate::annotations::SurfaceAnnotationSet::Publish),
            )
                .chain()
                .in_set(lunco_core::RuntimeCycleSet::Visualization),
        );
        crate::overlay::register(app);
        crate::derived_layers::register(app);
        crate::relief_pages::register(app);
        crate::crater_pages::register(app);
        crate::regolith_detail::register(app);

        app.configure_sets(
            PostUpdate,
            TerrainSurfaceSet::RenderShadowBinding
                .after(big_space::prelude::BigSpaceSystems::PropagateLowPrecision),
        );
        app.add_systems(
            Update,
            (
                (
                    crate::stream_viz::cancel_removed_terrain_preparation,
                    crate::terrain_layers::publish_layer_looks,
                    crate::stream_viz::update_lod_tiles,
                )
                    .chain(),
                crate::stream_viz::bind_terrain_maps_to_materials,
                crate::stream_viz::sync_terrain_visual_continuations,
                crate::stream_viz::sync_removed_terrain_maps_to_materials,
                crate::stream_viz::despawn_orphaned_lod_tiles,
                (
                    crate::terrain::start_static_terrain_visuals,
                    crate::terrain::finish_static_terrain_visuals,
                )
                    .chain(),
            )
                .in_set(lunco_core::RuntimeCycleSet::Visualization),
        );
        app.add_systems(
            PostUpdate,
            crate::stream_viz::collect_terrain_detail_demands
                .in_set(crate::stream_viz::TerrainPresentationSet::PublishDemands)
                .after(lunco_render::camera::SceneViewDemandSet::Publish),
        );
        app.add_systems(
            lunco_core_runtime::PresentationSettle,
            ((
                crate::stream_viz::cancel_removed_terrain_preparation,
                crate::stream_viz::update_lod_tiles,
                crate::stream_viz::bind_terrain_maps_to_materials,
                crate::annotations::publish_surface_annotations,
            )
                .chain(),)
                .before(lunco_materials::ShaderLookApplySet),
        );
        app.configure_sets(
            PostUpdate,
            lunco_core_runtime::PresentationSettleSet
                .after(lunco_render::SceneCameraPoseSet)
                .before(bevy::asset::AssetEventSystems)
                .in_set(bevy::transform::TransformSystems::Propagate)
                .before(big_space::prelude::BigSpaceSystems::RecenterLargeTransforms),
        );
        app.add_systems(
            PostUpdate,
            crate::stream_viz::settle_terrain_views
                .in_set(lunco_core_runtime::PresentationSettleSet),
        );
        // Camera cover selection is presentation work at a wall-clock cadence.
        // Tile completion and residency commits remain in Update so the active
        // view can use completed work without waiting for another selection pass.
        app.add_systems(
            PostUpdate,
            crate::stream_viz::bind_shadow_cache_to_tiles
                .in_set(TerrainSurfaceSet::RenderShadowBinding)
                .in_set(lunco_core::RuntimeCycleSet::Visualization),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_terrain_work_is_opt_in_at_composition() {
        let mut app = App::new();
        app.add_plugins(TerrainSurfacePlugin);
        assert!(
            app.world()
                .get_resource::<crate::stream_viz::TerrainDetailDemands>()
                .is_none()
        );
        assert!(
            app.world()
                .get_resource::<crate::stream_viz::TerrainStreamCadence>()
                .is_none()
        );

        app.add_plugins(TerrainSurfaceVisualizationPlugin);
        assert!(
            app.world()
                .get_resource::<crate::stream_viz::TerrainDetailDemands>()
                .is_some()
        );
        assert!(
            app.world()
                .get_resource::<crate::stream_viz::TerrainStreamCadence>()
                .is_some()
        );
    }
}
