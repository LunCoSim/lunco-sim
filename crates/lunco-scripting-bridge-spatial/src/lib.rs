//! Spatial and physics projections for scripting backends.
//!
//! This package owns the domain-specific pose, navigation, geolocation, and
//! entity-enumeration reads that sit on top of the language-neutral bridge.
//! Keeping these projections separate prevents Python or script-free bridge
//! users from compiling the celestial and physics graph merely to use generic
//! reflection and command/query access.

use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::*;
use lunco_api::registry::ApiEntityRegistry;
use lunco_celestial::CelestialBody;
use lunco_scripting_bridge_core::{ValueBuilder, resolve_entity, vec3_value, with_world};
use lunco_spatial::{
    NavigationCommand, SteeringGeometry,
    coords::{GridPos, VehicleFrame},
};

/// Read current pose through Bevy's World-owned system cache. Only archetype
/// access metadata persists; every invocation samples the live physics frame.
fn read_simulation_pose(
    In(entity): In<Entity>,
    poses: lunco_physics::SimulationPoseQuery,
) -> Option<(
    lunco_spatial::coords::GridPos,
    lunco_spatial::coords::GridRot,
)> {
    poses.pose(entity)
}

fn simulation_pose(
    world: &mut World,
    entity: Entity,
) -> Option<(
    lunco_spatial::coords::GridPos,
    lunco_spatial::coords::GridRot,
)> {
    match world.run_system_cached_with(read_simulation_pose, entity) {
        Ok(pose) => pose,
        Err(error) => {
            warn!("[script-pose] live pose query failed: {error}");
            None
        }
    }
}

/// Read translation and orientation from one authoritative pose sample.
pub fn world_pose(gid: u64) -> Option<(DVec3, DQuat)> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        let (position, rotation) = simulation_pose(world, entity)?;
        let q = rotation.0;
        let norm = q.length_squared();
        (position.0.is_finite() && q.is_finite() && norm.is_finite() && norm >= 1.0e-24)
            .then(|| (position.0, q.normalize()))
    })
    .flatten()
}

/// `world_pos(id)` — f64 position in the active simulation frame, or `None`.
///
/// For a surface scene this is the authored site frame used by Avian, terrain,
/// routes, and spawn commands. Celestial/root transforms are an implementation
/// detail and cannot leak into ordinary script navigation.
pub fn world_pos(gid: u64) -> Option<DVec3> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        simulation_pose(world, entity).map(|(position, _)| position.0)
    })
    .flatten()
}

/// `geolocation(id)` — where on the body an entity actually is, as
/// `(lat_deg, lon_deg, height_m)`. `None` when the scene is not site-anchored
/// (no `SiteAnchor`) or the anchor's body is not present.
///
/// Works for any positioned entity — route point, mast, marker — through
/// the same explicit site/body-fixed frame query used by HUDs and billboards.
/// Root-world position is deliberately not a fallback: celestial ancestors
/// move with ephemeris time and are not site ENU coordinates.
pub fn geolocation(gid: u64) -> Option<lunco_celestial::Geodetic> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        world
            .run_system_cached_with(read_geolocation, entity)
            .ok()
            .flatten()
    })
    .flatten()
}

/// The site frame of a surface scene: the `SiteAnchor` geodetic, its body and
/// that body's radius. Script conversions between site positions and
/// latitude/longitude read it once and convert any number of points in pure
/// math, through the same tangent frame as `geolocation`, so a point and an
/// entity standing on it agree. `None` unless the scene has exactly one
/// `SiteAnchor` on a body in the registry.
#[derive(Clone, Debug)]
pub struct SiteFrame {
    /// NAIF id of the body.
    pub body_id: i32,
    /// The body's name in the registry.
    pub body_name: String,
    /// The body's mean radius, metres.
    pub radius_m: f64,
    /// Where the site origin lies on the body.
    pub anchor: lunco_celestial::Geodetic,
}

impl SiteFrame {
    fn tangent(&self) -> lunco_celestial::LocalTangentFrame {
        lunco_celestial::LocalTangentFrame::body_fixed(&self.anchor, self.radius_m)
    }

    /// Latitude, longitude and height of a site-frame position.
    pub fn geodetic_of(&self, position: DVec3) -> lunco_celestial::Geodetic {
        lunco_celestial::body_fixed_to_geodetic(self.tangent().to_frame(position), self.radius_m)
    }

    /// Site-frame position of a point on the body; the exact inverse of
    /// [`Self::geodetic_of`].
    pub fn position_of(&self, geodetic: &lunco_celestial::Geodetic) -> DVec3 {
        self.tangent()
            .from_frame(lunco_celestial::geodetic_to_body_fixed(
                geodetic,
                self.radius_m,
            ))
    }
}

/// The scene's [`SiteFrame`], read once.
pub fn site_frame() -> Option<SiteFrame> {
    with_world(|world| world.run_system_cached(read_site_frame).ok().flatten()).flatten()
}

fn read_site_frame(
    q_site: Query<&lunco_celestial::GeodeticAnchor, With<lunco_celestial::SiteAnchor>>,
    bodies: Res<lunco_celestial::CelestialBodyRegistry>,
) -> Option<SiteFrame> {
    let anchor = q_site.single().ok()?;
    let body = bodies.get(anchor.body)?;
    Some(SiteFrame {
        body_id: body.ephemeris_id,
        body_name: body.name.clone(),
        radius_m: body.radius_m,
        anchor: anchor.geodetic,
    })
}

/// The bodies of the celestial registry, in registry order.
pub fn celestial_bodies() -> Vec<lunco_celestial::BodyDescriptor> {
    with_world(|world| {
        world
            .get_resource::<lunco_celestial::CelestialBodyRegistry>()
            .map(|registry| registry.bodies.clone())
    })
    .flatten()
    .unwrap_or_default()
}

fn read_geolocation(
    In(entity): In<Entity>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    q_site: Query<(Entity, &lunco_celestial::GeodeticAnchor), With<lunco_celestial::SiteAnchor>>,
    bodies: Res<lunco_celestial::CelestialBodyRegistry>,
    frame_index: Res<lunco_celestial_spatial_core::ReferenceFrameIndex>,
) -> Option<lunco_celestial::Geodetic> {
    lunco_celestial_spatial_core::resolve_surface_pose(
        entity,
        &q_site,
        &bodies,
        &frame_index,
        &q_parents,
        &q_grids,
        &q_spatial,
    )
    .map(|pose| pose.geodetic)
}

/// `world_forward(id)` — unit heading in the active simulation frame, or `None`.
pub fn world_forward(gid: u64) -> Option<DVec3> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        let (_, rotation) = simulation_pose(world, entity)?;
        Some(rotation.0 * DVec3::NEG_Z)
    })
    .flatten()
}

/// Compute one navigation command through the shared core law for a live vessel.
/// This is the language-neutral scripting seam: Rhai and any future backend
/// pass the same target/speed/radius contract and receive the same authored
/// steering-capability result. Missing pose, geometry, or invalid input is a
/// miss; callers must hold the vehicle brake rather than invent a fallback.
pub fn navigation_command(
    vessel_gid: u64,
    target: DVec3,
    speed: f64,
    radius: f64,
) -> Option<NavigationCommand> {
    with_world(|world| {
        let entity = resolve_entity(world, vessel_gid)?;
        let geometry = *world.get::<SteeringGeometry>(entity)?;
        let (pos, rotation) = simulation_pose(world, entity)?;
        let target = GridPos(target);
        let fwd = VehicleFrame::forward(rotation);
        lunco_spatial::nav_setpoint(pos, fwd, target, speed, radius, geometry)
    })
    .flatten()
}

/// `world_rotation(id)` — orientation in the active simulation frame as a
/// quaternion `[x, y, z, w]`, or `None`. The GENERAL orientation accessor: every axis
/// (`up`, `forward`, `right`) is `quat * unit_axis`, derived rhai-side, so this
/// one host fn subsumes `world_forward` and unblocks tilt/tip-over logic (a rover
/// is tipped when its up-vector's `y` drops below `cos(θ)`) without a per-axis
/// Rust fn each. It uses the same active-frame hierarchy sample as
/// `world_forward`, so surface-up remains +Y below a rotated celestial branch.
pub fn world_rotation(gid: u64) -> Option<[f64; 4]> {
    world_rotation_quat(gid).map(|q| [q.x, q.y, q.z, q.w])
}

/// Native counterpart of [`world_rotation`]. Backends that can retain glam
/// values should use this path so the pose query does not lower to an array and
/// immediately reconstruct the same quaternion. Invalid/non-finite samples are
/// unavailable rather than entering a control calculation.
pub fn world_rotation_quat(gid: u64) -> Option<DQuat> {
    world_pose(gid).map(|(_, rotation)| rotation)
}

/// `viewport_position(id)` — project a live render entity into the visible
/// scene viewport's logical pixel coordinates, or `None` when the entity,
/// its render visibility, viewport, camera, or projection is unavailable.
///
/// This is a presentation query, not a simulation-frame conversion. A World
/// that shows the scene uses the entity's propagated `GlobalTransform`, its
/// render visibility and the active `SceneCamera`. A World that shows none
/// projects the entity's physics-frame position through the camera its window
/// presents. So a script that drives typed pointer events can address the
/// same visual object the operator sees after camera motion or floating-origin
/// rebasing. The caller owns the interaction policy; this function only
/// exposes Bevy's canonical world-to-viewport projection.
pub fn viewport_position(gid: u64) -> Option<Vec2> {
    with_world(|world| {
        let entity = resolve_entity(world, gid)?;
        if world.contains_resource::<lunco_camera_core::PresentedSceneCamera>() {
            return world
                .run_system_cached_with(read_presented_position, entity)
                .ok()
                .flatten();
        }
        world
            .run_system_cached_with(read_viewport_position, entity)
            .ok()
            .flatten()
    })
    .flatten()
}

fn read_viewport_position(
    In(entity): In<Entity>,
    q_transforms: Query<(&GlobalTransform, &ViewVisibility)>,
    q_cameras: Query<
        (&Camera, &GlobalTransform),
        (With<Camera3d>, With<lunco_render::SceneCamera>),
    >,
    scene_viewport: Res<lunco_viewport_core::SceneViewport>,
) -> Option<Vec2> {
    let camera_entity = scene_viewport.exposed_camera()?;
    let (camera, camera_transform) = q_cameras.get(camera_entity).ok()?;
    if !camera.is_active {
        return None;
    }
    let (transform, view_visibility) = q_transforms.get(entity).ok()?;
    if !view_visibility.get() {
        return None;
    }
    camera
        .world_to_viewport(camera_transform, transform.translation())
        .ok()
}

fn read_presented_position(
    In(entity): In<Entity>,
    presented: Res<lunco_camera_core::PresentedSceneCamera>,
    poses: lunco_physics::SimulationPoseQuery,
) -> Option<Vec2> {
    let (position, _) = poses.pose(entity)?;
    presented.view?.project(position.0)
}

/// A ray through a point of the visible scene viewport, in the active
/// simulation frame: `(origin, direction)`, or `None` while no scene camera is
/// shown. `position` uses the coordinates of [`viewport_position`] and of the
/// pointer and drag contexts. Scripts intersect it with their own geometry,
/// such as a floor plane.
pub fn viewport_ray(position: Vec2) -> Option<(DVec3, DVec3)> {
    with_world(|world| {
        world
            .run_system_cached_with(read_viewport_ray, position)
            .ok()
            .flatten()
    })
    .flatten()
}

fn read_viewport_ray(
    In(position): In<Vec2>,
    presented: Option<Res<lunco_camera_core::PresentedSceneCamera>>,
    q_cameras: Query<&Camera, (With<Camera3d>, With<lunco_render::SceneCamera>)>,
    scene_viewport: Option<Res<lunco_viewport_core::SceneViewport>>,
    poses: lunco_physics::SimulationPoseQuery,
) -> Option<(DVec3, DVec3)> {
    // A World that shows no scene reads the camera its window presents.
    if let Some(presented) = presented {
        return presented.view?.ray(position);
    }
    let camera_entity = scene_viewport?.exposed_camera()?;
    let camera = q_cameras.get(camera_entity).ok()?;
    if !camera.is_active {
        return None;
    }
    let (eye, rotation) = poses.pose(camera_entity)?;
    lunco_camera_core::SceneCameraView {
        eye: eye.0,
        rotation: rotation.0.normalize(),
        viewport_size: camera.logical_viewport_size()?,
        clip_from_view: camera.clip_from_view(),
    }
    .ray(position)
}

/// The local pivot camera's shown and goal views, or `None` when the local
/// avatar is not in the pivot mode. Angles are radians.
pub fn pivot_camera() -> Option<(
    lunco_camera_core::PivotView,
    lunco_camera_core::PivotView,
    bool,
)> {
    with_world(|world| {
        // A World that shows no scene reads the rig its window presents.
        if let Some(presented) = world.get_resource::<lunco_camera_core::PresentedSceneCamera>() {
            return presented
                .pivot
                .map(|rig| (rig.current, rig.goal, rig.flying));
        }
        let avatar = world
            .get_resource::<lunco_embodiment_core::roles::TheLocalEmbodiment>()?
            .0?;
        let rig = world.get::<lunco_camera_core::PivotCamera>(avatar)?;
        Some((rig.current, rig.goal, rig.flight.is_some()))
    })
    .flatten()
}

/// `list_entities()` — `[{ id, name, type, pos, catalog_id, input_surface,
/// control_bound, celestial_body }]` for every registered entity. `type` comes
/// from the projected USD `kind`; it is never inferred from control or physics
/// components. `catalog_id` is present only for catalog-spawned entities, and
/// `input_surface` is the authoritative `InputPorts` readiness bit. `name` is
/// the shared human-readable label; the full USD path remains available through
/// the USD bridge for callers that need canonical addressing.
pub fn list_entities<B: ValueBuilder>(b: &B) -> B::Value {
    with_world(|world| {
        let rows = match world.run_system_cached(read_entity_rows) {
            Ok(rows) => rows,
            Err(error) => {
                warn!("[script-entities] live entity query failed: {error}");
                return b.array(Vec::new());
            }
        };
        b.array(
            rows.into_iter()
                .map(|row| {
                    let pos = row
                        .position
                        .map(|position| vec3_value(b, position.x, position.y, position.z))
                        .unwrap_or_else(|| b.unit());
                    b.map(vec![
                        ("id".to_string(), b.int(row.id.get() as i64)),
                        ("name".to_string(), b.string(&row.name)),
                        ("type".to_string(), b.string(&row.kind)),
                        ("input_surface".to_string(), b.bool(row.input_surface)),
                        ("control_bound".to_string(), b.bool(row.control_bound)),
                        ("celestial_body".to_string(), b.bool(row.celestial_body)),
                        ("catalog_id".to_string(), b.string(&row.catalog_id)),
                        ("pos".to_string(), pos),
                    ])
                })
                .collect(),
        )
    })
    .unwrap_or_else(|| b.array(Vec::new()))
}

struct EntitySpatialRow {
    id: lunco_core::GlobalEntityId,
    name: String,
    kind: String,
    input_surface: bool,
    control_bound: bool,
    celestial_body: bool,
    catalog_id: String,
    position: Option<DVec3>,
}

fn read_entity_rows(
    registry: Res<ApiEntityRegistry>,
    poses: lunco_physics::SimulationPoseQuery,
    metadata: Query<(
        Option<&Name>,
        Option<&lunco_core::markers::Callsign>,
        Has<lunco_control_core::ControlBinding>,
        Has<lunco_port_core::InputPorts>,
        Option<&CelestialBody>,
        Option<&lunco_core::CatalogEntryId>,
        Option<&lunco_core::UsdPrimKind>,
    )>,
) -> Vec<EntitySpatialRow> {
    registry
        .entities_by_identity()
        .into_iter()
        .filter_map(|(id, entity)| {
            let Ok((name, callsign, control_bound, input_surface, body, catalog_id, usd_kind)) =
                metadata.get(entity)
            else {
                warn!("[script-entities] registered entity {entity:?} is no longer live");
                return None;
            };
            Some(EntitySpatialRow {
                id,
                name: lunco_core::entity_display_name(name, callsign, catalog_id),
                kind: usd_kind
                    .map(|kind| kind.0.as_str())
                    .unwrap_or("untyped")
                    .to_owned(),
                input_surface,
                control_bound,
                celestial_body: body.is_some(),
                catalog_id: catalog_id.map(|id| id.0.as_str()).unwrap_or("").to_owned(),
                position: poses.position(entity).map(|position| position.0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_core::GlobalEntityId;

    #[test]
    fn pose_query_cache_tracks_live_archetypes_values_and_retirement() {
        let mut world = World::new();
        let root = lunco_spatial::ensure_world_root(&mut world);
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(root));
        let entity = world.spawn((Transform::default(), ChildOf(root))).id();
        assert!(simulation_pose(&mut world, entity).is_some());
        world.entity_mut(entity).insert((
            Transform::from_translation(Vec3::new(17.0, -2.0, 3.0)),
            Name::new("new archetype"),
        ));
        assert_eq!(
            simulation_pose(&mut world, entity).unwrap().0.0,
            DVec3::new(17.0, -2.0, 3.0)
        );
        world.despawn(entity);
        assert!(simulation_pose(&mut world, entity).is_none());
        let replacement = world
            .spawn((Transform::from_translation(Vec3::X), ChildOf(root)))
            .id();
        assert_eq!(
            simulation_pose(&mut world, replacement).unwrap().0.0,
            DVec3::X
        );
        world.remove_resource::<lunco_spatial::ActivePhysicsFrame>();
        assert!(simulation_pose(&mut world, replacement).is_none());
    }

    #[test]
    fn script_pose_reads_are_empty_before_a_simulation_frame_exists() {
        let mut world = World::new();
        world.init_resource::<ApiEntityRegistry>();
        let entity = world.spawn_empty().id();
        world
            .resource_mut::<ApiEntityRegistry>()
            .assign(entity, GlobalEntityId::from_raw(42));

        let _scope = lunco_scripting_bridge_core::WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        assert_eq!(world_pos(42), None);
        assert_eq!(world_forward(42), None);
        assert_eq!(world_rotation(42), None);
    }

    #[test]
    fn script_pose_reads_share_the_active_frame_below_rotating_ancestors() {
        let mut world = World::new();
        let world_grid = lunco_spatial::ensure_world_root(&mut world);
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(world_grid));
        world.init_resource::<ApiEntityRegistry>();
        let root = world.resource::<lunco_spatial::ActivePhysicsFrame>().0;
        let body = world
            .spawn((
                lunco_spatial::WorldGridConfig::default().grid(),
                CellCoord::new(100_000, -2_000, 40_000),
                Transform::from_rotation(Quat::from_rotation_x(0.9)),
                ChildOf(root),
            ))
            .id();
        let site = world
            .spawn((
                lunco_spatial::WorldGridConfig::default().grid(),
                CellCoord::new(800, -950, 300),
                Transform::from_rotation(Quat::from_rotation_z(-0.7)),
                ChildOf(body),
            ))
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(site));
        let local_position = DVec3::new(14.0, -1_901.5, -8.0);
        let local_rotation = DQuat::from_rotation_y(0.35);
        let entity = world
            .spawn((
                Transform::from_translation(local_position.as_vec3())
                    .with_rotation(local_rotation.as_quat()),
                ChildOf(site),
            ))
            .id();
        world
            .resource_mut::<ApiEntityRegistry>()
            .assign(entity, GlobalEntityId::from_raw(42));

        let _scope = lunco_scripting_bridge_core::WorldScope::enter(
            &mut world,
            lunco_core::RuntimeExecutionContext::unclassified(),
        );
        let position = world_pos(42).expect("position");
        let forward = world_forward(42).expect("forward");
        let rotation = world_rotation(42).expect("rotation");
        let native_rotation = world_rotation_quat(42).expect("native rotation");

        assert!((position - local_position).length() < 1.0e-4);
        assert!((forward - local_rotation * DVec3::NEG_Z).length() < 1.0e-6);
        let rotation = DQuat::from_array(rotation);
        assert!(rotation.angle_between(local_rotation).abs() < 1.0e-6);
        assert!(native_rotation.angle_between(local_rotation).abs() < 1.0e-6);
    }
}
