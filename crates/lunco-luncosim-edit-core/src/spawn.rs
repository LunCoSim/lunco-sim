//! Spawn system — click-to-place with ghost preview.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_command_contracts::OpId;
use lunco_core::{Command, on_command, register_commands};
use lunco_interaction_core::PrimaryMousePointer;
use lunco_render::SceneCamera;
use lunco_spatial::coords::GridPos;
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_bevy_stage::{canonical::CanonicalStages, stage_default_prim};
use lunco_viewport_core::SceneViewport;
use std::collections::HashMap;

use crate::SpawnState;
use crate::surface_pick::{
    EDITOR_PLACEMENT_RAY_MAX_DISTANCE, SurfacePickPolicy, cursor_surface_hit,
};
use lunco_scene_catalog::catalog::{SpawnCatalog, SpawnSource};

/// Stable producer identity for the local spawn palette during this session.
#[derive(Resource, Clone, Copy, Debug)]
pub struct SpawnProducerIdentity(u64);

impl FromWorld for SpawnProducerIdentity {
    fn from_world(_: &mut World) -> Self {
        Self(OpId::new().0)
    }
}

/// Ghost entity shown at the spawn placement point.
#[derive(Component)]
pub struct SpawnGhost;

fn hide_spawn_ghost(commands: &mut Commands, ghosts: &Query<Entity, With<SpawnGhost>>) {
    for ghost in ghosts.iter() {
        commands.entity(ghost).try_insert(Visibility::Hidden);
    }
}

fn despawn_spawn_ghost(commands: &mut Commands, ghosts: &Query<Entity, With<SpawnGhost>>) {
    for ghost in ghosts.iter() {
        commands.entity(ghost).try_despawn();
    }
}

/// The sole camera-input bundle for spawn preview and commit. The viewport
/// chooses the camera; the query only realizes and validates that choice.
#[derive(bevy::ecs::system::SystemParam)]
pub struct SpawnCameraFrame<'w, 's> {
    pub cameras: Query<
        'w,
        's,
        (
            &'static Camera,
            &'static GlobalTransform,
            &'static bevy::camera::RenderTarget,
        ),
        (With<Camera3d>, With<SceneCamera>),
    >,
    pub viewport: Res<'w, SceneViewport>,
}

/// Opt-in cursor-to-spawn trace. Enable with the typed command
/// `cmd("SetSpawnDiagnostics", #{enabled: true})` in the LunCo REPL (or the
/// equivalent API command). It logs each material cursor move and every click
/// decision, including render ray, chosen surface, canonical-world conversion,
/// grid cell/local placement, and the final [`lunco_core::SpawnEntity`].
///
/// The trace deliberately has no production fallback or parallel coordinate
/// calculation: it observes the exact path that creates the ghost and command.
#[derive(Resource)]
pub struct SpawnDiagnostics {
    /// Whether production placement systems emit their pipeline trace.
    pub enabled: bool,
    last_cursor: Option<Vec2>,
}

impl Default for SpawnDiagnostics {
    fn default() -> Self {
        Self {
            // Useful for automated/runtime diagnosis before the REPL is ready.
            // The typed command remains the normal live control surface.
            enabled: std::env::var_os("LUNCO_SPAWN_TRACE").is_some_and(|value| value == "1"),
            last_cursor: None,
        }
    }
}

impl SpawnDiagnostics {
    fn cursor_moved(&mut self, cursor: Vec2) -> bool {
        let moved = self
            .last_cursor
            .is_none_or(|previous| previous.distance_squared(cursor) > 0.25);
        if moved {
            self.last_cursor = Some(cursor);
        }
        moved
    }
}

/// Enable or disable the Spawn Ghost pipeline trace.
#[Command(default, window)]
pub struct SetSpawnDiagnostics {
    pub enabled: bool,
}

#[on_command(SetSpawnDiagnostics)]
fn on_set_spawn_diagnostics(
    trigger: On<SetSpawnDiagnostics>,
    mut diagnostics: ResMut<SpawnDiagnostics>,
) {
    diagnostics.enabled = trigger.event().enabled;
    diagnostics.last_cursor = None;
    info!(
        enabled = diagnostics.enabled,
        "[spawn-trace] diagnostics updated"
    );
}

register_commands!(on_set_spawn_diagnostics,);

use lunco_usd_bevy_scene::collision::{ObjectAabb, SPAWN_GROUND_CLEARANCE, collision_aabb};

/// Cached, real-time-derived spawn footprints per catalog entry.
///
/// The footprint is computed once — when the entry's USD stage finishes loading
/// during `SpawnState::Selecting` — by taking the asset's whole-assembly collision
/// envelope in its own frame (see [`lunco_usd_bevy_scene::collision::collision_aabb`]). It
/// reads the same composed data that `sync_usd_visuals` instantiates and that the
/// physics bodies are built from, so the placement solver accounts for nested
/// articulated parts instead of burying them below the terrain. Cached so the
/// per-frame ghost and the click observer read a pre-computed value
/// (frame-discipline: never recomputed every frame). The strong `Handle` keeps the
/// stage resident while the entry is selected so the asset doesn't unload between
/// the ghost poll and the click.
#[derive(Resource, Default)]
pub struct FootprintCache {
    map: HashMap<String, CachedFootprint>,
}

impl lunco_core::SceneResource for FootprintCache {}

struct CachedFootprint {
    handle: Handle<UsdStageAsset>,
    root_prim: String,
    /// Explicit load state: an asset that has not composed yet is not equivalent
    /// to a composed pure-visual asset with no collision geometry.
    footprint: FootprintState,
}

enum FootprintState {
    Pending,
    Ready(ObjectAabb),
    Invalid,
}

/// Placement data after resolving derived-vs-authored: the footprint half-
/// extents and the root→ground rest height to lift the spawn along the normal.
#[derive(Clone, Copy)]
struct ResolvedFootprint {
    half_w: f64,
    half_l: f64,
    lift: f64,
}

fn placement_root_pose(
    fit: lunco_terrain_surface::SurfaceFit,
    footprint: ResolvedFootprint,
) -> (GridPos, Quat) {
    (
        GridPos(fit.point.0 + fit.normal * footprint.lift),
        fit.rotation,
    )
}

impl FootprintCache {
    /// Resolve `entry_id`'s placement data from its composed collision AABB.
    /// Returns `None` until the canonical stage is ready or when the asset has
    /// no authored placement collision geometry. A pure-visual asset is not
    /// silently assigned invented dimensions or a guessed drop height.
    fn resolve(&self, entry_id: &str) -> Option<ResolvedFootprint> {
        let c = self.map.get(entry_id)?;
        match c.footprint {
            // Rest on the lowest collision point (+ a small skin gap), with the
            // footprint box from the collider extents — general across landers,
            // rovers and props, no wheel-specific path.
            FootprintState::Ready(aabb) => Some(ResolvedFootprint {
                half_w: aabb.half_w().max(0.1),
                half_l: aabb.half_l().max(0.1),
                lift: aabb.rest_depth() + SPAWN_GROUND_CLEARANCE,
            }),
            FootprintState::Pending | FootprintState::Invalid => None,
        }
    }
}

/// Ensure `entry_id`'s footprint is loaded into `cache` (loading the USD stage
/// on first sight, computing the footprint once the composed data is ready),
/// then return the resolved placement data. Idempotent: a no-op once cached.
/// Called from the ghost system every frame during selection — cheap because
/// the `HashMap` lookup hits after the first frame and the asset server
/// deduplicates `load`.
fn ensure_footprint(
    cache: &mut FootprintCache,
    catalog: &SpawnCatalog,
    asset_server: &AssetServer,
    stages: &Assets<UsdStageAsset>,
    canonical: &mut CanonicalStages,
    entry_id: &str,
) -> Option<ResolvedFootprint> {
    let Some(entry) = catalog.get(entry_id) else {
        return cache.resolve(entry_id);
    };
    let SpawnSource::UsdFile {
        load_address: path, ..
    } = &entry.source;
    let path = match lunco_assets_core::asset_path::load_asset_path(path, None, None, None) {
        Ok(path) => path,
        Err(error) => {
            warn!("invalid footprint asset: {error}");
            return None;
        }
    };
    {
        let cached = cache
            .map
            .entry(entry_id.to_string())
            .or_insert_with(|| CachedFootprint {
                handle: asset_server.load(path.clone()),
                // The root is resolved from the stage's defaultPrim once the
                // canonical stage is available. Catalog ids are identity, not
                // USD prim paths.
                root_prim: String::new(),
                footprint: FootprintState::Pending,
            });
        if matches!(cached.footprint, FootprintState::Pending) {
            // Ph0′ canonical-only: derive the footprint off the LIVE canonical
            // stage (the source of truth), built on demand from the asset's
            // recipe.
            let id = cached.handle.id();
            if canonical.get(id).is_none() {
                if let Some(stage_asset) = stages.get(&cached.handle) {
                    canonical.get_or_build(id, stage_asset);
                }
            }
            if let Some(stage) = canonical.get(id) {
                if cached.root_prim.is_empty() {
                    let Some(name) = stage_default_prim(&stage.view()) else {
                        error!(
                            entry_id,
                            "[spawn] rejected asset without authored defaultPrim"
                        );
                        cached.footprint = FootprintState::Invalid;
                        return cache.resolve(entry_id);
                    };
                    cached.root_prim = format!("/{name}");
                }
                match collision_aabb(&stage.view(), &cached.root_prim) {
                    Ok(Some(aabb)) => {
                        info!(
                            "[spawn] derived footprint for {}: half_w={:.3} half_l={:.3} rest_depth={:.3}",
                            entry_id,
                            aabb.half_w(),
                            aabb.half_l(),
                            aabb.rest_depth()
                        );
                        cached.footprint = FootprintState::Ready(aabb);
                    }
                    Ok(None) => {
                        error!(
                            entry_id,
                            "[spawn] rejected asset without authored collision placement geometry"
                        );
                        cached.footprint = FootprintState::Invalid;
                    }
                    Err(error) => {
                        error!(
                            entry_id,
                            "[spawn] rejected malformed collision placement data: {error}"
                        );
                        cached.footprint = FootprintState::Invalid;
                    }
                }
            }
        }
    }
    cache.resolve(entry_id)
}

/// Computes a world-space ray from the camera through the cursor position.
fn cursor_ray(camera: &Camera, cam_tf: &GlobalTransform, cursor: Vec2) -> Option<(DVec3, Dir3)> {
    let ray = camera.viewport_to_world(cam_tf, cursor).ok()?;
    Some((ray.origin.as_dvec3(), ray.direction))
}

/// Corner-height sampler for the footprint fit: the analytic surface over open
/// ground (exact where the collider ring is band-limited or absent), the physics
/// down-ray over a structure. Ordered by whatever the primary pick hit, so the
/// preview and the commit resolve identically.
fn corner_height(
    surface: &lunco_terrain_surface::GridSurfaceQuery,
    raycaster: Option<&lunco_physics::GridSpatialQuery<'_, '_>>,
    terrain_primary: bool,
    corner: DVec3,
) -> Option<f64> {
    let phys_y = || {
        let ray_origin = GridPos(corner + DVec3::Y * 50.0);
        raycaster?
            .cast_ray_grid(
                ray_origin,
                Dir3::NEG_Y,
                100.0,
                false,
                &avian3d::prelude::SpatialQueryFilter::default(),
            )
            .map(|h| (ray_origin.0 + DVec3::NEG_Y * f64::from(h.distance)).y)
    };
    let terr_y = || surface.height_at(GridPos(corner));
    if terrain_primary {
        terr_y().or_else(phys_y)
    } else {
        phys_y().or_else(terr_y)
    }
}

/// Updates the spawn ghost position to follow the mouse raycast hit.
pub fn update_spawn_ghost(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    spawn_state: Res<SpawnState>,
    catalog: Res<SpawnCatalog>,
    asset_server: Res<AssetServer>,
    stages: Res<Assets<UsdStageAsset>>,
    mut canonical: NonSendMut<CanonicalStages>,
    mut footprint_cache: ResMut<FootprintCache>,
    camera_frame: SpawnCameraFrame,
    pointer: PrimaryMousePointer,
    q_ghost: Query<Entity, With<SpawnGhost>>,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    // Diagnostics only: names the collider a placement ray actually landed on.
    q_names: Query<&Name>,
    mut diagnostics: ResMut<SpawnDiagnostics>,
    // The cursor ray is born in the camera-relative render frame and is
    // converted ONCE, here, into the grid frame; everything downstream —
    // analytic surface, colliders, footprint fit, the placed ghost — is
    // grid-absolute. Mixing the two is what put the ghost a cell underground.
    raycaster: Option<lunco_physics::GridSpatialQuery>,
    surface: lunco_terrain_surface::GridSurfaceQuery,
) {
    let SpawnState::Selecting { entry_id } = spawn_state.as_ref() else {
        despawn_spawn_ghost(&mut commands, &q_ghost);
        return;
    };
    // The palette and other workbench panels own the pointer while the cursor is
    // over them.  Do not raycast through the panel into the scene: that produces
    // a ghost on terrain the user cannot see and makes the spawn tool appear to
    // stick in a canyon or behind the palette.  The committed click path uses
    // the same scene gate via `scene_click_ray`.
    if egui_focus.wants_pointer {
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    }
    // Derive the footprint from the live composed USD geometry (cached). Until
    // the stage is ready there is no authoritative footprint, so no ghost is
    // shown and a click cannot commit a different pose.
    let Some(fp) = ensure_footprint(
        footprint_cache.as_mut(),
        &catalog,
        &asset_server,
        &stages,
        &mut canonical,
        entry_id,
    ) else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    };

    // Ray through the viewport's explicitly resolved window camera. Query order
    // is not presentation ownership, and sensor/RTT cameras may also be active.
    let Some(camera_entity) = camera_frame.viewport.exposed_camera() else {
        if diagnostics.enabled {
            info!("[spawn-trace] ghost rejected: no active window Camera3d");
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    };
    let Ok((camera, cam_tf, target)) = camera_frame.cameras.get(camera_entity) else {
        if diagnostics.enabled {
            info!("[spawn-trace] ghost rejected: viewport camera is not realized");
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    };
    if !camera.is_active || !matches!(target, bevy::camera::RenderTarget::Window(_)) {
        if diagnostics.enabled {
            info!("[spawn-trace] ghost rejected: viewport camera is not an active window camera");
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    }
    let Some(cursor) = pointer.position() else {
        if diagnostics.enabled {
            info!("[spawn-trace] ghost rejected: primary mouse has no pointer location");
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    };
    let Some((origin, direction)) = cursor_ray(camera, cam_tf, cursor) else {
        if diagnostics.enabled {
            info!(cursor = ?cursor, "[spawn-trace] ghost rejected: viewport_to_world failed");
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    };
    let trace_cursor = diagnostics.enabled && diagnostics.cursor_moved(cursor);

    // ONE complete ray crossing, at the top. The site grid may be rotated, so
    // origin and direction must cross the frame boundary together.
    let Some((origin_grid, direction_grid)) =
        surface.ray_to_grid(lunco_spatial::coords::RenderPos(origin), direction)
    else {
        if diagnostics.enabled {
            info!(cursor = ?cursor, "[spawn-trace] ghost rejected: active physics frame unavailable");
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
        return;
    };

    let hit = match cursor_surface_hit(
        &surface,
        raycaster.as_ref(),
        origin_grid,
        direction_grid,
        EDITOR_PLACEMENT_RAY_MAX_DISTANCE,
        SurfacePickPolicy::Nearest,
        |_| true,
    ) {
        Ok(hit) => hit,
        Err(error) => {
            warn_once!("[spawn] terrain pick could not be certified: {error}");
            hide_spawn_ghost(&mut commands, &q_ghost);
            return;
        }
    };
    let terrain_trace = hit.and_then(|h| h.terrain);
    let phys = hit.and_then(|h| h.physics_distance);
    let phys_name = hit
        .and_then(|h| h.physics_entity)
        .and_then(|e| q_names.get(e).ok())
        .map(|n| n.as_str().to_string());
    let terrain_primary = hit.is_some_and(|h| h.terrain_primary);

    if let Some(point) = hit.map(|h| h.point) {
        // --- Terrain-conforming placement (footprint derived in real time) ---
        // ONE slope-fit implementation, shared with the committed placement
        // below (`lunco_terrain_surface::fit_footprint`). These were two copies
        // that had to be kept in step by hand; the preview and the commit can no
        // longer disagree about where an asset rests.
        let Some(fit) = lunco_terrain_surface::fit_footprint(
            point,
            cam_tf.forward().as_dvec3(),
            fp.half_w,
            fp.half_l,
            |corner| corner_height(&surface, raycaster.as_ref(), terrain_primary, corner),
        ) else {
            if diagnostics.enabled {
                info!(
                    cursor = ?cursor,
                    grid_hit = ?point,
                    "[spawn-trace] ghost rejected: footprint corner has no surface sample"
                );
            }
            hide_spawn_ghost(&mut commands, &q_ghost);
            return;
        };
        // The preview marks the exact asset-root pose that commit will use. A
        // terrain-contact marker was a different location for every asset whose
        // root is above its wheels/pads, which made correct spawns look displaced.
        let (ghost_grid, rotation) = placement_root_pose(fit, fp);

        // Place the ghost CELL-GRID AWARE: split the grid-absolute point into
        // the world grid's own (cell, local) pair. A cell-less ghost
        // `ChildOf(grid)` composes off cell (0,0,0), so on an elevated site it
        // rendered ~one whole cell (~2 km) underground.
        let Some((grid_ent, ghost_cell, ghost_local)) = surface.grid_local(ghost_grid) else {
            if diagnostics.enabled {
                info!(cursor = ?cursor, grid_hit = ?point, "[spawn-trace] ghost rejected: WorldGrid unavailable");
            }
            hide_spawn_ghost(&mut commands, &q_ghost);
            return;
        };
        if trace_cursor {
            info!(
                cursor = ?cursor,
                camera_render = ?cam_tf.translation(),
                ray_origin_render = ?origin,
                ray_origin_grid = ?origin_grid,
                ray_direction = ?direction_grid,
                terrain_hit = ?terrain_trace,
                physics_distance = ?phys,
                chosen_grid_hit = ?point,
                terrain_primary,
                ghost_world = ?ghost_grid,
                world_grid = ?grid_ent,
                ghost_cell = ?ghost_cell,
                ghost_local = ?ghost_local,
                physics_hit_name = ?phys_name,
                "[spawn-trace] cursor pipeline"
            );
        }
        if let Some(ghost) = q_ghost.iter().next() {
            lunco_spatial::attach::migrate_to_grid(
                &mut commands,
                ghost,
                grid_ent,
                ghost_cell,
                Transform {
                    translation: ghost_local,
                    rotation,
                    ..default()
                },
            );
            commands.entity(ghost).try_insert(Visibility::Visible);
        } else {
            commands.spawn((
                Name::new("SpawnGhost"),
                SpawnGhost,
                ghost_cell,
                Transform {
                    translation: ghost_local,
                    rotation,
                    ..default()
                },
                Mesh3d(meshes.add(Sphere::new(0.5).mesh().ico(8).unwrap())),
                // Appearance INTENT — the render binder turns this into a
                // `StandardMaterial`. `perceptual_roughness: 0.5` reproduces
                // bevy's `StandardMaterial::default()` exactly (PbrLook defaults
                // to 1.0, the regolith value), so the ghost looks unchanged.
                lunco_render::PbrLook {
                    base_color: Color::srgba(0.5, 1.0, 0.5, 0.4).to_linear(),
                    perceptual_roughness: 0.5,
                    ..default()
                },
                ChildOf(grid_ent),
                Visibility::Visible,
                InheritedVisibility::default(),
                ViewVisibility::default(),
            ));
        }
    } else {
        if trace_cursor {
            info!(
                cursor = ?cursor,
                ray_origin_grid = ?origin_grid,
                ray_direction = ?direction_grid,
                terrain_hit = ?terrain_trace,
                physics_distance = ?phys,
                physics_hit_name = ?phys_name,
                has_terrain = surface.has_terrain(),
                "[spawn-trace] ghost has no surface hit"
            );
        }
        hide_spawn_ghost(&mut commands, &q_ghost);
    }
}

/// Keeps `SpawnToolActive` in sync with spawn mode and disarms on Cancel.
///
/// `SpawnToolActive` is read by possession to stay out of the way while the
/// spawn tool is armed; it used to be set as a side effect of the old click
/// system, so it now lives in its own Update system. Cancel is keyboard-driven,
/// not a pointer pick, so it stays a system too.
///
/// Reads the [`lunco_control_core::CancelIntent`], NOT a raw `KeyCode::Escape`: the bindings
/// are data (`assets/config/keybindings.json`), so backing out of the spawn ghost uses
/// the same vocabulary as backing out of everything else and follows a rebind.
pub fn spawn_tool_state_system(
    mut commands: Commands,
    mut spawn_state: ResMut<SpawnState>,
    mut tool_active: ResMut<lunco_interaction_core::SpawnToolActive>,
    cancel: lunco_control_core::CancelIntent,
    q_ghost: Query<Entity, With<SpawnGhost>>,
) {
    tool_active.0 = matches!(spawn_state.as_ref(), SpawnState::Selecting { .. });

    if tool_active.0 && cancel.just_pressed() {
        for ghost in q_ghost.iter() {
            commands.entity(ghost).try_despawn();
        }
        *spawn_state = SpawnState::Idle;
    }
}

/// Places the selected asset where the user clicks, driven by **bevy_picking**.
///
/// Registered as a global `On<PointerClick>` observer. It resolves the active
/// viewport camera ray through the same analytic terrain and physics query as
/// the preview, so placement does not depend on a rendered LOD tile being
/// pickable. egui occlusion and query failures reject the click and hide any
/// stale preview. Triggers `SpawnEntity` so the path matches the CLI.
pub fn on_scene_click_spawn(
    mut click: On<bevy::picking::events::PointerClick>,
    mut commands: Commands,
    mut spawn_state: ResMut<SpawnState>,
    footprint_cache: Res<FootprintCache>,
    keys: Res<ButtonInput<KeyCode>>,
    diagnostics: Res<SpawnDiagnostics>,
    producer: Res<SpawnProducerIdentity>,
    q_ghost: Query<Entity, With<SpawnGhost>>,
    camera_frame: SpawnCameraFrame,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    // `GridSpatialQuery`, not raw `SpatialQuery` — same choke point the ghost preview
    // (and wheels / altimeter) use: the click ray + corner probes originate in the
    // render frame, so they must be shifted into avian's grid-absolute frame or they
    // miss every collider at an elevated site. See `lunco_physics::spatial`.
    raycaster: Option<lunco_physics::GridSpatialQuery>,
    surface: lunco_terrain_surface::GridSurfaceQuery,
) {
    use bevy::picking::pointer::PointerButton;
    if click.button != PointerButton::Primary {
        return;
    }
    let SpawnState::Selecting { entry_id } = spawn_state.as_ref() else {
        if diagnostics.enabled {
            info!(entity = ?click.entity, "[spawn-trace] click ignored: SpawnState is Idle");
        }
        return;
    };
    // Stop the click bubbling to ancestors (global observer re-fires up the tree).
    click.propagate(false);
    let entry_id = entry_id.clone();
    // Shared egui-vs-scene guard + camera ray (same path as possession/selection),
    // then resolve the world point from the shared analytic terrain and physics
    // queries. Placement remains independent of rendered tile residency.
    let Some(camera_entity) = camera_frame.viewport.exposed_camera() else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!("[spawn-trace] click rejected: no active window Camera3d");
        }
        return;
    };
    let Ok((camera, cam_gtf, target)) = camera_frame.cameras.get(camera_entity) else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!("[spawn-trace] click rejected: viewport camera is not realized");
        }
        return;
    };
    if !camera.is_active || !matches!(target, bevy::camera::RenderTarget::Window(_)) {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!("[spawn-trace] click rejected: viewport camera is not an active window camera");
        }
        return;
    }
    let Some(ray) = lunco_viewport_core::scene_click_ray(
        egui_focus.wants_pointer,
        camera,
        cam_gtf,
        click.pointer.position,
    ) else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!(
                pointer = ?click.pointer.position,
                egui_wants_pointer = egui_focus.wants_pointer,
                "[spawn-trace] click rejected: no scene ray"
            );
        }
        return;
    };
    // The preview and the commit call the SAME resolver and the SAME footprint
    // fit, in the SAME frame, so an asset always lands where its ghost was shown.
    let origin = ray.origin.as_dvec3();
    let Some((origin_grid, direction_grid)) =
        surface.ray_to_grid(lunco_spatial::coords::RenderPos(origin), ray.direction)
    else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!("[spawn-trace] click rejected: active physics frame unavailable");
        }
        return;
    };
    let hit = match cursor_surface_hit(
        &surface,
        raycaster.as_ref(),
        origin_grid,
        direction_grid,
        EDITOR_PLACEMENT_RAY_MAX_DISTANCE,
        SurfacePickPolicy::Nearest,
        |_| true,
    ) {
        Ok(Some(hit)) => hit,
        Ok(None) => {
            hide_spawn_ghost(&mut commands, &q_ghost);
            if diagnostics.enabled {
                info!(
                    pointer = ?click.pointer.position,
                    ray_origin_grid = ?origin_grid,
                    ray_direction = ?direction_grid,
                    has_terrain = surface.has_terrain(),
                    "[spawn-trace] click rejected: no terrain or physics hit"
                );
            }
            return;
        }
        Err(error) => {
            hide_spawn_ghost(&mut commands, &q_ghost);
            let message =
                format!("Cannot place '{entry_id}': terrain pick could not be certified: {error}");
            warn!("{message}");
            lunco_core::trigger_runtime_error(&mut commands, "spawn-placement-failed", message);
            return;
        }
    };
    let Some((grid, _, _)) = surface.grid_local(hit.point) else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!("[spawn-trace] click rejected: canonical WorldGrid unavailable");
        }
        return;
    };

    // The footprint comes from the same USD geometry that gets instantiated
    // (cached by the ghost system during selection), so the wheels' real contact
    // patch — not a hand-tuned table — drives the slope fit.
    //
    // Camera forward orients the rover: the ACTIVE camera (the one the ray came
    // through), not `cameras.iter().next()` (which can be an inactive scene
    // camera pointing elsewhere → rover spawned facing a random direction).
    // Rotation is frame-free — big_space translates the render frame, never
    // rotates it — so the camera's render-frame forward is usable as-is.
    let Some(fp) = footprint_cache.resolve(&entry_id) else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        if diagnostics.enabled {
            info!(
                entry_id,
                "[spawn-trace] click rejected: canonical footprint still loading"
            );
        }
        return;
    };
    let Some(fit) = lunco_terrain_surface::fit_footprint(
        hit.point,
        cam_gtf.forward().as_dvec3(),
        fp.half_w,
        fp.half_l,
        |corner| corner_height(&surface, raycaster.as_ref(), hit.terrain_primary, corner),
    ) else {
        hide_spawn_ghost(&mut commands, &q_ghost);
        warn!(
            entry_id,
            "[spawn] click rejected: footprint corner has no surface sample"
        );
        lunco_core::trigger_runtime_error(
            &mut commands,
            "spawn-placement-failed",
            format!("Cannot place '{entry_id}': footprint is outside the available surface"),
        );
        return;
    };

    // This is exactly the pose shown by the ghost. Clearance is part of the
    // canonical USD-derived footprint; no second embed/lift policy is applied.
    let (spawn_world, spawn_rotation) = placement_root_pose(fit, fp);

    commands.trigger(lunco_core::SpawnEntity {
        intent: lunco_core::EditIntent::Persistent,
        entry_id: entry_id.clone(),
        position: spawn_world.0.to_array(),
        rotation: Some(spawn_rotation.as_dquat().to_array()),
        producer_id: Some(producer.0),
    });
    info!(
        entry_id,
        pointer = ?click.pointer.position,
        ray_origin_grid = ?origin_grid,
        ray_direction = ?ray.direction,
        terrain_hit = ?hit.terrain,
        physics_distance = ?hit.physics_distance,
        chosen_grid_hit = ?hit.point,
        terrain_primary = hit.terrain_primary,
        spawn_world = ?spawn_world,
        world_grid = ?grid,
        "[spawn-trace] SpawnEntity triggered"
    );

    let sticky = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    if !sticky {
        for ghost in q_ghost.iter() {
            commands.entity(ghost).try_despawn();
        }
        *spawn_state = SpawnState::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface_pick::resolve_cursor_surface;

    #[test]
    fn test_spawn_state_transitions() {
        let mut state = SpawnState::Idle;
        assert!(matches!(state, SpawnState::Idle));

        state = SpawnState::Selecting {
            entry_id: "ball_dynamic".into(),
        };
        assert!(matches!(state, SpawnState::Selecting { .. }));

        state = SpawnState::Idle;
        assert!(matches!(state, SpawnState::Idle));
    }

    #[test]
    fn preview_and_commit_share_the_exact_asset_root_pose() {
        let fit = lunco_terrain_surface::SurfaceFit {
            point: GridPos(DVec3::new(12.0, -3.0, 45.0)),
            normal: DVec3::new(0.2, 0.95, -0.1).normalize(),
            rotation: Quat::from_rotation_y(0.4),
        };
        let footprint = ResolvedFootprint {
            half_w: 1.0,
            half_l: 2.0,
            lift: 0.89,
        };

        let preview = placement_root_pose(fit, footprint);
        let commit = placement_root_pose(fit, footprint);
        assert_eq!(preview, commit);
        assert!((preview.0.0 - (fit.point.0 + fit.normal * footprint.lift)).length() < 1e-12);
    }

    #[test]
    fn physics_surface_is_valid_when_no_dem_is_loaded() {
        let origin = GridPos(DVec3::new(10.0, 20.0, 30.0));
        let hit = resolve_cursor_surface(
            origin,
            DVec3::NEG_Y,
            None,
            Some(7.5),
            None,
            SurfacePickPolicy::Nearest,
        )
        .expect("a collider hit must place without terrain");

        assert_eq!(hit.point.0, DVec3::new(10.0, 12.5, 30.0));
        assert!(!hit.terrain_primary);
        assert_eq!(hit.physics_distance, Some(7.5));
    }

    #[test]
    fn nearer_physics_surface_beats_terrain() {
        let origin = GridPos(DVec3::ZERO);
        let terrain = lunco_terrain_surface::SurfaceHit {
            point: GridPos(DVec3::new(0.0, -12.0, 0.0)),
            frame: Entity::PLACEHOLDER,
            distance: 12.0,
            terrain: Entity::PLACEHOLDER,
        };
        let hit = resolve_cursor_surface(
            origin,
            DVec3::NEG_Y,
            Some(terrain),
            Some(3.0),
            None,
            SurfacePickPolicy::Nearest,
        )
        .expect("one of the surfaces must win");

        assert_eq!(hit.point.0, DVec3::new(0.0, -3.0, 0.0));
        assert!(!hit.terrain_primary);
    }

    /// Placement at a REAL site elevation: the surface is ~1.9 km below the body
    /// datum, and the resolved point must be the terrain's own grid-absolute
    /// point — not a value derived by pushing it through any entity transform.
    #[test]
    fn terrain_surface_at_site_elevation_is_grid_absolute() {
        const SITE: f64 = -1931.0;
        let origin = GridPos(DVec3::new(-380.0, SITE + 60.0, -380.0));
        let terrain = lunco_terrain_surface::SurfaceHit {
            point: GridPos(DVec3::new(-380.0, SITE, -380.0)),
            frame: Entity::PLACEHOLDER,
            distance: 60.0,
            terrain: Entity::PLACEHOLDER,
        };
        let hit = resolve_cursor_surface(
            origin,
            DVec3::NEG_Y,
            Some(terrain),
            None,
            None,
            SurfacePickPolicy::Nearest,
        )
        .expect("the analytic surface must place with no collider present");

        assert!(hit.terrain_primary);
        assert_eq!(hit.point.0.y, SITE);
    }
}
