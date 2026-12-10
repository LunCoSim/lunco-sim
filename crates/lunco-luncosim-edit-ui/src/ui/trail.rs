//! Contact-derived, bounded motion history. DEM tracks use the terrain's own
//! fragments; ordinary static supports use solved contact-plane ribbons.
//! Physics records wheel contacts, never chassis intent or render transforms.

use avian3d::prelude::{ColliderOf, Collisions, Position, RayHits, RigidBody, Rotation};
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::MobilityRoot;
use lunco_mobility::wheel_kinematics::wheel_hub_pose;
use lunco_mobility::{
    Suspension, WheelBodyMount, WheelRaycast, WheelRaycastResultsSet, raycast_contact_point,
};
use lunco_render::{PbrLook, SurfaceAlpha};
use lunco_spatial::ActivePhysicsFrame;
use lunco_spatial::coords::{GridPos, GridRot};
use lunco_terrain_surface::annotations::SurfaceCurveAnnotation;
use lunco_terrain_surface::{ColliderTileOf, DemHeightField};
use lunco_usd_geometry::ribbon::{RibbonPoint, build_ribbon_mesh};
use lunco_usd_sim_core::PhysicalWheel;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

/// Fixed history spacing; a separate moving endpoint renders sub-spacing motion.
const TRAIL_SAMPLE_SPACING_M: f64 = 0.5;
/// Presentation history budget, without increasing contact sampling density.
#[derive(Resource)]
pub struct VehicleTrailSettings {
    /// Default retains about 16 km at the unchanged half-metre spacing.
    /// Valid range 2..=32768; overflow retires only the oldest recorded points.
    pub max_points_per_wheel: usize,
    /// Reflectance of contact-disturbed soil. RGB is the albedo the mark
    /// tends toward; alpha is how strongly a fully covered fragment takes it.
    /// Terrain stamps blend it into the ground albedo before lighting, so the
    /// mark keeps the scene's sun, shadow and horizon response.
    pub mark_color: LinearRgba,
    /// Inward edge feather as a fraction of the wheel width.
    pub mark_edge_softness: f64,
}
impl Default for VehicleTrailSettings {
    fn default() -> Self {
        Self {
            max_points_per_wheel: 32768,
            mark_color: LinearRgba::new(0.02, 0.02, 0.02, 0.6),
            mark_edge_softness: 0.12,
        }
    }
}
const TRAIL_SURFACE_CLEARANCE_M: f32 = 0.02;
/// Contact points per ribbon mesh chunk. A chunk whose points are all
/// recorded is never rebuilt, so per-update ribbon work is bounded by one
/// chunk regardless of how much history is retained.
const TRAIL_CHUNK_POINTS: u64 = 256;
const TRAIL_MIN_SUPPORT_NORMAL_Y: f64 = 0.2;

#[derive(Component, Clone, Debug, Default)]
pub(crate) struct VehicleTrailHistory {
    frame: Option<Entity>,
    lanes: HashMap<Entity, WheelTrailHistory>,
    annotation_edits: usize,
    /// First point id a newly created lane uses. It never decreases, so a
    /// point id identifies one recorded contact for the history's lifetime.
    next_lane_point: u64,
}

#[derive(Clone, Debug, Default)]
struct WheelTrailHistory {
    points: VecDeque<TrailContact>,
    connected: bool,
    stroke: u64,
    width: f64,
    next_point: u64,
    pending_ground: BTreeMap<(Entity, u64), Option<[DVec3; 2]>>,
    ground_counts: BTreeMap<Entity, usize>,
    static_contacts: usize,
    ground_errors: BTreeMap<Entity, String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TrailContact {
    point: DVec3,
    normal: DVec3,
    support: Entity,
    terrain: Option<Entity>,
    stroke: u64,
    id: u64,
}

impl TrailContact {
    fn new(point: DVec3, normal: DVec3, support: Entity, terrain: Option<Entity>) -> Option<Self> {
        if !point.is_finite() {
            return None;
        }
        Some(Self {
            point,
            normal: support_normal(normal)?,
            support,
            terrain,
            stroke: 0,
            id: 0,
        })
    }
}

impl VehicleTrailHistory {
    fn clear(&mut self) {
        self.frame = None;
        self.lanes.clear();
    }

    fn record(
        &mut self,
        frame: Entity,
        wheel: Entity,
        width: f64,
        mut contact: TrailContact,
        max_points: usize,
    ) -> bool {
        if self.frame != Some(frame) {
            self.clear();
            self.frame = Some(frame);
        }
        let next_lane_point = self.next_lane_point;
        let lane = self
            .lanes
            .entry(wheel)
            .or_insert_with(|| WheelTrailHistory {
                next_point: next_lane_point,
                ..default()
            });
        let mut appended = true;
        let changed_width = lane.width != width;
        lane.width = width;
        let same_support = lane
            .points
            .back()
            .is_some_and(|previous| previous.support == contact.support);
        if !lane.connected || !same_support {
            lane.stroke += 1;
            lane.connected = true;
            contact.stroke = lane.stroke;
            contact.id = lane.next_point;
            lane.next_point += 1;
            if contact.terrain.is_none() {
                lane.static_contacts += 1;
            }
            lane.points.push_back(contact);
        } else {
            contact.stroke = lane.stroke;
            let previous = *lane.points.back().unwrap();
            let delta = contact.point - previous.point;
            let distance = DVec3::new(delta.x, 0.0, delta.z).length();
            if distance < 0.001 {
                return changed_width;
            }
            // Preserve one fixed anchor and move only the live endpoint until
            // another half metre is covered. There is no gap interpolation.
            let anchor = lane
                .points
                .iter()
                .rev()
                .nth(1)
                .filter(|p| p.stroke == lane.stroke);
            if anchor.is_some_and(|p| {
                let delta = contact.point - p.point;
                DVec3::new(delta.x, 0.0, delta.z).length() < TRAIL_SAMPLE_SPACING_M
            }) {
                contact.id = previous.id;
                appended = false;
                *lane.points.back_mut().unwrap() = contact;
            } else {
                contact.id = lane.next_point;
                lane.next_point += 1;
                if contact.terrain.is_none() {
                    lane.static_contacts += 1;
                }
                lane.points.push_back(contact);
            }
        }
        if let Some(previous) = lane.points.iter().rev().nth(1)
            && previous.stroke == contact.stroke
            && let Some(terrain) = contact.terrain
        {
            lane.pending_ground
                .insert((terrain, contact.id), Some([previous.point, contact.point]));
            if appended {
                *lane.ground_counts.entry(terrain).or_default() += 1;
            }
        }
        while lane.points.len() > max_points {
            let old = lane.points.pop_front().unwrap();
            if old.terrain.is_none() {
                lane.static_contacts -= 1;
            }
            if let Some(next) = lane.points.front()
                && next.stroke == old.stroke
                && let Some(terrain) = old.terrain
            {
                lane.pending_ground.insert((terrain, next.id), None);
                let count = lane.ground_counts.get_mut(&terrain).unwrap();
                *count -= 1;
                if *count == 0 {
                    lane.ground_counts.remove(&terrain);
                }
            }
        }
        self.next_lane_point = self.next_lane_point.max(lane.next_point);
        true
    }
}

#[derive(Component)]
pub(crate) struct VehicleTrailVisual {
    vehicle: Entity,
    wheel: Entity,
    stroke: u64,
    terrain: Option<Entity>,
    /// Ribbon chunk index (`point id / TRAIL_CHUNK_POINTS`); 0 for terrain sources.
    chunk: u64,
}

/// One ribbon chunk of one wheel lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct TrailChunkKey {
    vehicle: Entity,
    wheel: Entity,
    chunk: u64,
}

/// Static-support runs of one chunk and the identity of the points they
/// were built from.
#[derive(Clone, Debug)]
struct TrailChunk {
    signature: u64,
    runs: Vec<TrailLane>,
}

#[derive(Resource, Default)]
pub(crate) struct TrailVisualProjection {
    frame: Option<Entity>,
    surface: Option<(Entity, u64)>,
    chunks: HashMap<TrailChunkKey, TrailChunk>,
    /// Chunks added, changed or removed since visuals were last synchronized.
    dirty: BTreeSet<TrailChunkKey>,
}

#[derive(Clone, Debug)]
struct TrailLane {
    stroke: u64,
    width: f64,
    points: Vec<RibbonPoint>,
}

fn mobility_root(
    entity: Entity,
    roots: &Query<(), With<MobilityRoot>>,
    parents: &Query<&ChildOf>,
) -> Option<Entity> {
    let mut current = entity;
    let mut visited = HashSet::new();
    loop {
        if roots.contains(current) {
            return Some(current);
        }
        if !visited.insert(current) {
            return None;
        }
        current = parents.get(current).ok()?.parent();
    }
}

fn support_normal(normal: DVec3) -> Option<DVec3> {
    let normal = normal.normalize_or_zero();
    (normal.is_finite()
        && normal.length_squared() > 1.0e-12
        && normal.y >= TRAIL_MIN_SUPPORT_NORMAL_Y)
        .then_some(normal)
}

fn static_body_for_collider(
    collider: Entity,
    bodies: &Query<&RigidBody>,
    collider_of: &Query<&ColliderOf>,
) -> Option<Entity> {
    let body = collider_of.get(collider).map_or(collider, |c| c.body);
    bodies
        .get(body)
        .is_ok_and(RigidBody::is_static)
        .then_some(body)
}

fn support_owner(
    collider: Entity,
    body: Entity,
    tiles: &Query<&ColliderTileOf>,
    terrains: &Query<(), With<DemHeightField>>,
) -> (Entity, Option<Entity>) {
    let terrain = tiles
        .get(collider)
        .or_else(|_| tiles.get(body))
        .map(|tile| tile.0)
        .ok()
        .or_else(|| terrains.contains(body).then_some(body));
    (terrain.unwrap_or(body), terrain)
}

fn valid_raycast_contact(
    wheel: &WheelRaycast,
    suspension: &Suspension,
    hits: &RayHits,
    mount: &WheelBodyMount,
    bodies: &Query<(&Position, &Rotation)>,
    rigid_bodies: &Query<&RigidBody>,
    collider_of: &Query<&ColliderOf>,
    tiles: &Query<&ColliderTileOf>,
    terrains: &Query<(), With<DemHeightField>>,
) -> Option<TrailContact> {
    if !wheel.last_normal_force.is_finite() || wheel.last_normal_force < 1.0 {
        return None;
    }
    // Select the same first nondegenerate hit as the suspension solver. A
    // rejected foreground hit never gives a farther surface contact authority.
    let hit = hits
        .iter_sorted()
        .find(|h| h.normal.is_finite() && h.normal.length_squared() > 1.0e-12)?;
    if !hit.distance.is_finite() || f64::from(hit.distance) >= suspension.rest_length {
        return None;
    }
    let support_body = static_body_for_collider(hit.entity, rigid_bodies, collider_of)?;
    let normal = support_normal(hit.normal.as_dvec3())?;
    let (position, rotation) = bodies.get(mount.body).ok()?;
    let (hub, heading) = wheel_hub_pose(
        GridPos(position.0),
        GridRot(rotation.0.as_dquat()),
        mount.local.translation,
        mount.local.rotation * wheel.heading_rotation,
    );
    if (heading.0 * DVec3::Y).dot(normal) <= TRAIL_MIN_SUPPORT_NORMAL_Y {
        return None;
    }
    let point = raycast_contact_point(
        hub.0,
        heading.0,
        suspension.rest_length,
        wheel.wheel_radius,
        f64::from(hit.distance),
    );
    let (support, terrain) = support_owner(hit.entity, support_body, tiles, terrains);
    TrailContact::new(point, normal, support, terrain)
}

fn physical_wheel_contact_point(
    collisions: &Collisions,
    wheel: Entity,
    bodies: &Query<&RigidBody>,
    collider_of: &Query<&ColliderOf>,
    tiles: &Query<&ColliderTileOf>,
    terrains: &Query<(), With<DemHeightField>>,
) -> Option<TrailContact> {
    let mut supports: HashMap<Entity, (DVec3, DVec3, f64, Option<Entity>)> = HashMap::new();
    for pair in collisions.collisions_with(wheel) {
        if !pair.is_touching() {
            continue;
        }
        let first = pair.body1 == Some(wheel);
        if !first && pair.body2 != Some(wheel) {
            continue;
        }
        let collider = if first {
            pair.collider2
        } else {
            pair.collider1
        };
        let Some(body) = static_body_for_collider(collider, bodies, collider_of) else {
            continue;
        };
        let (support, terrain) = support_owner(collider, body, tiles, terrains);
        for manifold in &pair.manifolds {
            let Some(normal) = lunco_mobility::contact_normal_for_body(pair, manifold, wheel)
                .and_then(support_normal)
            else {
                continue;
            };
            for point in &manifold.points {
                let impulse = f64::from(point.normal_impulse);
                if impulse.is_finite() && impulse > 0.0 && point.point.is_finite() {
                    let sum =
                        supports
                            .entry(support)
                            .or_insert((DVec3::ZERO, DVec3::ZERO, 0.0, terrain));
                    sum.0 += point.point * impulse;
                    sum.1 += normal * impulse;
                    sum.2 += impulse;
                }
            }
        }
    }
    let (support, (point, normal, impulse, terrain)) =
        supports.into_iter().max_by(|(a, x), (b, y)| {
            x.2.total_cmp(&y.2)
                .then_with(|| a.to_bits().cmp(&b.to_bits()))
        })?;
    TrailContact::new(point / impulse, normal / impulse, support, terrain)
}

#[derive(Resource, Default)]
pub(crate) struct TrailProjectionRebuildRequested {
    pending: bool,
}

pub struct VehicleTrailPlugin;
impl Plugin for VehicleTrailPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_api::queries::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(InspectVehicleTrailProvider);
        app.init_resource::<VehicleTrailSettings>()
            .init_resource::<TrailVisualProjection>()
            .init_resource::<TrailProjectionRebuildRequested>()
            .add_systems(lunco_core::SceneTeardown, clear_vehicle_trails)
            .add_systems(
                FixedPostUpdate,
                sample_vehicle_trails.after(WheelRaycastResultsSet),
            )
            .add_systems(
                Update,
                (
                    ensure_vehicle_trail_history,
                    refresh_vehicle_trail_widths,
                    sync_ground_trail_annotations,
                    arm_trail_projection_rebuild,
                    rebuild_vehicle_trail_projection.run_if(trail_projection_rebuild_is_pending),
                    sync_vehicle_trail_visuals.run_if(resource_changed::<TrailVisualProjection>),
                )
                    .chain()
                    .in_set(lunco_core::RuntimeCycleSet::Visualization)
                    .before(lunco_terrain_surface::annotations::SurfaceAnnotationSet::Prepare),
            );
    }
}

pub(crate) fn ensure_vehicle_trail_history(
    q_vehicles: Query<Entity, (With<MobilityRoot>, Without<VehicleTrailHistory>)>,
    mut commands: Commands,
) {
    for vehicle in &q_vehicles {
        commands
            .entity(vehicle)
            .try_insert(VehicleTrailHistory::default());
    }
}

pub(crate) fn sample_vehicle_trails(
    active_frame: Res<ActivePhysicsFrame>,
    settings: Res<VehicleTrailSettings>,
    mut histories: Query<&mut VehicleTrailHistory, With<MobilityRoot>>,
    mut request: ResMut<TrailProjectionRebuildRequested>,
    roots: Query<(), With<MobilityRoot>>,
    parents: Query<&ChildOf>,
    bodies: Query<(&Position, &Rotation)>,
    rigid_bodies: Query<&RigidBody>,
    collider_of: Query<&ColliderOf>,
    raycast_wheels: Query<(
        Entity,
        &WheelRaycast,
        &Suspension,
        &RayHits,
        &WheelBodyMount,
    )>,
    physical_wheels: Query<(&PhysicalWheel, Entity)>,
    collisions: Collisions,
    tiles: Query<&ColliderTileOf>,
    terrains: Query<(), With<DemHeightField>>,
) {
    if !(2..=32768).contains(&settings.max_points_per_wheel) {
        if settings.is_changed() {
            warn!("vehicle trail point budget must be between 2 and 32768; recording stopped");
        }
        for mut history in &mut histories {
            if history.frame.is_some() {
                history.clear();
                request.pending = true;
            }
        }
        return;
    }
    let mut active_wheels = HashSet::new();
    let mut contacting = HashSet::new();
    let mut samples = Vec::new();
    for (entity, wheel, suspension, hits, mount) in &raycast_wheels {
        active_wheels.insert(entity);
        let Some(vehicle) = mobility_root(entity, &roots, &parents) else {
            continue;
        };
        if let Some(contact) = valid_raycast_contact(
            wheel,
            suspension,
            hits,
            mount,
            &bodies,
            &rigid_bodies,
            &collider_of,
            &tiles,
            &terrains,
        ) {
            samples.push((vehicle, entity, wheel.wheel_width, contact));
        }
    }
    for (wheel, entity) in &physical_wheels {
        active_wheels.insert(entity);
        let Some(vehicle) = mobility_root(entity, &roots, &parents) else {
            continue;
        };
        // The carrier attitude has no wheel-spin term. Reject roof/side contact
        // even when a wheel collider happens to retain an upward manifold.
        let mut parent = parents.get(entity).ok().map(ChildOf::parent);
        let mut upright = false;
        while let Some(entity) = parent {
            if let Ok((_, rotation)) = bodies.get(entity) {
                upright = (rotation.0.as_dquat() * DVec3::Y).y > TRAIL_MIN_SUPPORT_NORMAL_Y;
                break;
            }
            parent = parents.get(entity).ok().map(ChildOf::parent);
        }
        if !upright {
            continue;
        }
        if let Some(contact) = physical_wheel_contact_point(
            &collisions,
            entity,
            &rigid_bodies,
            &collider_of,
            &tiles,
            &terrains,
        ) {
            samples.push((vehicle, entity, f64::from(wheel.wheel_width), contact));
        }
    }
    for (vehicle, wheel, width, contact) in samples {
        if !width.is_finite() || width <= 0.0 {
            continue;
        }
        contacting.insert(wheel);
        if let Ok(mut history) = histories.get_mut(vehicle) {
            if history.bypass_change_detection().record(
                active_frame.0,
                wheel,
                width,
                contact,
                settings.max_points_per_wheel,
            ) {
                history.set_changed();
                request.pending = true;
            }
        }
    }
    for mut history in &mut histories {
        let data = history.bypass_change_detection();
        if data.frame.is_some_and(|frame| frame != active_frame.0) {
            data.clear();
            request.pending = true;
        }
        let old_count = data.lanes.len();
        data.lanes.retain(|wheel, _| active_wheels.contains(wheel));
        if data.lanes.len() != old_count {
            request.pending = true;
        }
        for (&wheel, lane) in &mut data.lanes {
            if !contacting.contains(&wheel) {
                lane.connected = false;
            }
        }
    }
}

/// Width edits and removed wheel realizations are presentation invalidations
/// even while physics is paused. Broad wheel-component changes are not.
fn refresh_vehicle_trail_widths(
    mut histories: Query<&mut VehicleTrailHistory>,
    wheels: Query<&WheelRaycast>,
    physical: Query<&PhysicalWheel>,
    mut request: ResMut<TrailProjectionRebuildRequested>,
) {
    for mut history in &mut histories {
        let data = history.bypass_change_detection();
        let mut changed = false;
        data.lanes.retain(|wheel, lane| {
            let width = wheels
                .get(*wheel)
                .map(|wheel| wheel.wheel_width)
                .ok()
                .or_else(|| {
                    physical
                        .get(*wheel)
                        .ok()
                        .map(|wheel| f64::from(wheel.wheel_width))
                });
            let Some(width) = width.filter(|w| w.is_finite() && *w > 0.0) else {
                changed = true;
                return false;
            };
            if lane.width != width {
                lane.width = width;
                changed = true;
            }
            true
        });
        if changed {
            history.set_changed();
            request.pending = true;
        }
    }
}

pub(crate) fn arm_trail_projection_rebuild(
    mut request: ResMut<TrailProjectionRebuildRequested>,
    mut removed: RemovedComponents<VehicleTrailHistory>,
    active_frame: Res<ActivePhysicsFrame>,
    surface: lunco_terrain_surface::GridSurfaceQuery,
    projection: Res<TrailVisualProjection>,
) {
    if removed.read().count() > 0
        || projection.frame != Some(active_frame.0)
        || projection.surface != surface.surface_key()
    {
        request.pending = true;
    }
}
pub(crate) fn trail_projection_rebuild_is_pending(
    request: Res<TrailProjectionRebuildRequested>,
) -> bool {
    request.pending
}

/// Update the ribbon chunks whose points changed.
///
/// Point ids within a lane are contiguous and identify one recorded contact,
/// and only the newest point (the moving endpoint) is rewritten in place. A
/// chunk is therefore identified by its width, its first and last point ids,
/// and the newest point when it holds it, so recorded chunks are compared in
/// constant time and never rebuilt.
pub(crate) fn rebuild_vehicle_trail_projection(
    active_frame: Res<ActivePhysicsFrame>,
    surface: lunco_terrain_surface::GridSurfaceQuery,
    histories: Query<(Entity, &VehicleTrailHistory), With<MobilityRoot>>,
    mut request: ResMut<TrailProjectionRebuildRequested>,
    mut projection: ResMut<TrailVisualProjection>,
) {
    request.pending = false;
    let data = projection.bypass_change_detection();
    if data.frame != Some(active_frame.0) || data.surface != surface.surface_key() {
        let retired: Vec<_> = data.chunks.drain().map(|(key, _)| key).collect();
        data.dirty.extend(retired);
        data.frame = Some(active_frame.0);
        data.surface = surface.surface_key();
    }
    let mut live = HashSet::new();
    for (vehicle, history) in &histories {
        if history.frame != Some(active_frame.0) {
            continue;
        }
        for (&wheel, lane) in &history.lanes {
            if lane.static_contacts == 0 {
                continue;
            }
            let (Some(front), Some(back)) = (lane.points.front(), lane.points.back()) else {
                continue;
            };
            let (first, last) = (front.id, back.id);
            for chunk in first / TRAIL_CHUNK_POINTS..=last / TRAIL_CHUNK_POINTS {
                // Each chunk starts at the previous chunk's last point so
                // consecutive chunks join without a gap.
                let start = (chunk * TRAIL_CHUNK_POINTS).saturating_sub(1).max(first);
                let end = ((chunk + 1) * TRAIL_CHUNK_POINTS - 1).min(last);
                if end <= start {
                    continue;
                }
                let key = TrailChunkKey {
                    vehicle,
                    wheel,
                    chunk,
                };
                live.insert(key);
                let signature =
                    chunk_signature(lane.width, start, end, (end == last).then_some(back));
                if data
                    .chunks
                    .get(&key)
                    .is_some_and(|existing| existing.signature == signature)
                {
                    continue;
                }
                let window = lane
                    .points
                    .range((start - first) as usize..=(end - first) as usize);
                let runs = static_support_runs(lane.width, window);
                data.chunks.insert(key, TrailChunk { signature, runs });
                data.dirty.insert(key);
            }
        }
    }
    let stale: Vec<_> = data
        .chunks
        .keys()
        .filter(|key| !live.contains(*key))
        .copied()
        .collect();
    for key in stale {
        data.chunks.remove(&key);
        data.dirty.insert(key);
    }
    if !data.dirty.is_empty() {
        projection.set_changed();
    }
}

fn chunk_signature(width: f64, start: u64, end: u64, newest: Option<&TrailContact>) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    width.to_bits().hash(&mut hash);
    start.hash(&mut hash);
    end.hash(&mut hash);
    if let Some(newest) = newest {
        for value in newest
            .point
            .to_array()
            .into_iter()
            .chain(newest.normal.to_array())
        {
            value.to_bits().hash(&mut hash);
        }
    }
    hash.finish()
}

/// Consecutive static-support points of one stroke, as ribbon runs of at
/// least two points. Terrain contacts are drawn by the terrain annotation.
fn static_support_runs<'a>(
    width: f64,
    points: impl Iterator<Item = &'a TrailContact>,
) -> Vec<TrailLane> {
    let mut runs = Vec::new();
    let mut run: Option<TrailLane> = None;
    for point in points {
        if point.terrain.is_some() || run.as_ref().is_some_and(|r| r.stroke != point.stroke) {
            if let Some(previous) = run.take()
                && previous.points.len() >= 2
            {
                runs.push(previous);
            }
            if point.terrain.is_some() {
                continue;
            }
        }
        run.get_or_insert_with(|| TrailLane {
            stroke: point.stroke,
            width,
            points: Vec::new(),
        })
        .points
        .push(RibbonPoint {
            position: point.point,
            normal: point.normal,
        });
    }
    if let Some(run) = run
        && run.points.len() >= 2
    {
        runs.push(run);
    }
    runs
}

fn trail_look(settings: &VehicleTrailSettings) -> PbrLook {
    PbrLook {
        // Contact-disturbed soil is a neutral dark mark, including the live
        // endpoint under a stationary wheel. Both terrain stamps and support
        // ribbons consume this same look.
        base_color: settings.mark_color,
        emissive: LinearRgba::BLACK,
        alpha: SurfaceAlpha::Blend,
        unlit: true,
        double_sided: true,
        no_shadow_cast: true,
        ..default()
    }
}

/// Consume stable contact-segment edits without reconstructing or hashing history.
fn sync_ground_trail_annotations(
    active_frame: Res<ActivePhysicsFrame>,
    settings: Res<VehicleTrailSettings>,
    mut histories: Query<(Entity, &mut VehicleTrailHistory)>,
    existing: Query<(Entity, &VehicleTrailVisual, &ChildOf)>,
    mut annotations: Query<&mut SurfaceCurveAnnotation>,
    surface: lunco_terrain_surface::GridSurfaceQuery,
    mut commands: Commands,
) {
    let mut sources = HashMap::new();
    for (entity, marker, parent) in &existing {
        if let Some(terrain) = marker.terrain {
            if parent.parent() == active_frame.0 {
                sources.insert((marker.vehicle, marker.wheel, terrain), entity);
            } else {
                commands.entity(entity).try_despawn();
            }
        }
    }
    for (vehicle, mut history) in &mut histories {
        let data = history.bypass_change_detection();
        data.annotation_edits = 0;
        if data.frame != Some(active_frame.0) {
            continue;
        }
        for (&wheel, lane) in &mut data.lanes {
            let mut edits: BTreeMap<Entity, Vec<_>> = BTreeMap::new();
            for ((terrain, id), pair) in std::mem::take(&mut lane.pending_ground) {
                edits.entry(terrain).or_default().push((id, pair));
            }
            for &terrain in lane.ground_counts.keys() {
                if lane.ground_errors.contains_key(&terrain) {
                    continue;
                }
                let entity = sources.remove(&(vehicle, wheel, terrain));
                let updates = edits.remove(&terrain).unwrap_or_default();
                data.annotation_edits += updates.len();
                let convert = |pair: [DVec3; 2]| -> Option<[bevy::math::DVec2; 2]> {
                    Some([
                        surface.terrain_local_point(terrain, GridPos(pair[0]))?,
                        surface.terrain_local_point(terrain, GridPos(pair[1]))?,
                    ])
                };
                if let Some(entity) = entity {
                    let Ok(mut annotation) = annotations.get_mut(entity) else {
                        continue;
                    };
                    let edge_softness = lane.width * settings.mark_edge_softness;
                    let changed = !updates.is_empty()
                        || annotation.width_m != lane.width
                        || annotation.color != settings.mark_color
                        || annotation.edge_softness_m != edge_softness;
                    if !changed {
                        continue;
                    }
                    let annotation_data = annotation.bypass_change_detection();
                    annotation_data.width_m = lane.width;
                    annotation_data.color = settings.mark_color;
                    annotation_data.edge_softness_m = edge_softness;
                    let mut valid = true;
                    for (id, pair) in updates {
                        if let Some(pair) = pair {
                            if let Some(pair) = convert(pair) {
                                annotation_data.set_segment(id, pair);
                            } else {
                                valid = false;
                                break;
                            }
                        } else {
                            annotation_data.remove_segment(id);
                        }
                    }
                    if valid {
                        annotation.set_changed();
                    } else {
                        let error =
                            "terrain frame is unavailable; trail source held until frame reset";
                        warn!("[vehicle-trail] {error}");
                        lane.ground_errors.insert(terrain, error.into());
                        commands.entity(entity).try_despawn();
                    }
                } else {
                    let mut annotation =
                        SurfaceCurveAnnotation::new(terrain, true, lane.width, settings.mark_color);
                    annotation.receives_lighting = true;
                    annotation.edge_softness_m = lane.width * settings.mark_edge_softness;
                    let mut valid = true;
                    // A source is created from its first pending contacts. A frame
                    // change resets history, so no historical replay is needed.
                    for (id, pair) in updates {
                        if let Some(pair) = pair {
                            if let Some(pair) = convert(pair) {
                                annotation.set_segment(id, pair);
                            } else {
                                valid = false;
                                break;
                            }
                        }
                    }
                    if valid && !annotation.is_empty() {
                        commands.spawn((
                            VehicleTrailVisual {
                                vehicle,
                                wheel,
                                stroke: 0,
                                terrain: Some(terrain),
                                chunk: 0,
                            },
                            annotation,
                            ChildOf(active_frame.0),
                        ));
                    } else if !valid {
                        let error =
                            "terrain frame is unavailable; trail source held until frame reset";
                        warn!("[vehicle-trail] {error}");
                        lane.ground_errors.insert(terrain, error.into());
                    }
                }
            }
        }
    }
    for entity in sources.into_values() {
        commands.entity(entity).try_despawn();
    }
}

/// Rebuild the ribbon meshes of chunks changed since the last sync.
pub(crate) fn sync_vehicle_trail_visuals(
    mut projection: ResMut<TrailVisualProjection>,
    settings: Res<VehicleTrailSettings>,
    existing_query: Query<(Entity, &VehicleTrailVisual, &ChildOf, Option<&Mesh3d>)>,
    grids: Query<&big_space::prelude::Grid>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
) {
    let data = projection.bypass_change_detection();
    let Some(frame) = data.frame.filter(|f| grids.contains(*f)) else {
        for (entity, trail, ..) in &existing_query {
            if trail.terrain.is_none() {
                commands.entity(entity).try_despawn();
            }
        }
        // Every chunk is rebuilt once a frame grid is available again.
        let all: Vec<_> = data.chunks.keys().copied().collect();
        data.dirty.extend(all);
        return;
    };
    let grid = grids.get(frame).unwrap();
    let dirty = std::mem::take(&mut data.dirty);
    let mut existing = HashMap::new();
    for (entity, trail, parent, mesh) in &existing_query {
        if trail.terrain.is_some() {
            continue;
        }
        let chunk = TrailChunkKey {
            vehicle: trail.vehicle,
            wheel: trail.wheel,
            chunk: trail.chunk,
        };
        if !dirty.contains(&chunk) && parent.parent() == frame {
            continue;
        }
        if let Some((old, ..)) = existing.insert(
            (chunk, trail.stroke),
            (entity, parent.parent(), mesh.map(|m| m.0.clone())),
        ) {
            commands.entity(old).try_despawn();
        }
    }
    for key in &dirty {
        let Some(chunk) = data.chunks.get(key) else {
            continue;
        };
        for run in &chunk.runs {
            let previous = existing.remove(&(*key, run.stroke));
            let marker = VehicleTrailVisual {
                vehicle: key.vehicle,
                wheel: key.wheel,
                stroke: run.stroke,
                terrain: None,
                chunk: key.chunk,
            };
            // Explicit rendering boundary: the ribbon builder consumes f32
            // half-widths, while physics/history retain authored metres.
            let half_width = (run.width * 0.5) as f32;
            let mesh = (half_width.is_finite() && half_width > 0.0)
                .then(|| {
                    build_ribbon_mesh(
                        &run.points,
                        run.points[0].position,
                        &[half_width],
                        TRAIL_SURFACE_CLEARANCE_M,
                        false,
                    )
                })
                .flatten();
            let Some(mesh) = mesh else {
                if let Some((entity, ..)) = previous {
                    commands.entity(entity).try_despawn();
                }
                continue;
            };
            let (cell, local) = grid.translation_to_grid(run.points[0].position);
            if let Some((entity, parent, Some(handle))) = previous.as_ref()
                && *parent == frame
                && let Some(mut old) = meshes.get_mut(handle)
            {
                *old = mesh;
                commands.entity(*entity).try_insert((
                    marker,
                    trail_look(&settings),
                    cell,
                    Transform::from_translation(local),
                ));
                continue;
            }
            if let Some((entity, ..)) = previous {
                commands.entity(entity).try_despawn();
            }
            commands.spawn((
                marker,
                Mesh3d(meshes.add(mesh)),
                trail_look(&settings),
                cell,
                Transform::from_translation(local),
                GlobalTransform::default(),
                ChildOf(frame),
            ));
        }
    }
    for (_, (entity, ..)) in existing {
        commands.entity(entity).try_despawn();
    }
}

pub(crate) fn clear_vehicle_trails(
    mut projection: ResMut<TrailVisualProjection>,
    mut request: ResMut<TrailProjectionRebuildRequested>,
    mut histories: Query<&mut VehicleTrailHistory>,
    trails: Query<Entity, With<VehicleTrailVisual>>,
    mut commands: Commands,
) {
    *projection = TrailVisualProjection::default();
    request.pending = true;
    for mut history in &mut histories {
        history.clear();
    }
    for entity in &trails {
        commands.entity(entity).try_despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn contact(x: f64) -> TrailContact {
        TrailContact::new(DVec3::new(x, 0.0, 0.0), DVec3::Y, Entity::PLACEHOLDER, None).unwrap()
    }
    #[test]
    fn moving_endpoint_preserves_sparse_history_and_contact_breaks() {
        let mut history = VehicleTrailHistory::default();
        let frame = Entity::PLACEHOLDER;
        let wheel = Entity::from_bits(7);
        for x in [0.0, 0.1, 0.2, 0.3] {
            assert!(history.record(frame, wheel, 0.28, contact(x), 32768));
        }
        assert_eq!(history.lanes[&wheel].points.len(), 2);
        assert_eq!(history.lanes[&wheel].points.back().unwrap().point.x, 0.3);
        history.record(frame, wheel, 0.28, contact(0.6), 32768);
        assert_eq!(history.lanes[&wheel].points.len(), 3);
        history.lanes.get_mut(&wheel).unwrap().connected = false;
        history.record(frame, wheel, 0.28, contact(20.0), 32768);
        history.record(frame, wheel, 0.28, contact(20.1), 32768);
        let lane = &history.lanes[&wheel];
        assert_ne!(lane.points[2].stroke, lane.points[3].stroke);
        assert_eq!(lane.points[2].point.x, 0.6);
        assert_eq!(lane.points[3].point.x, 20.0);
        assert_eq!(lane.points[4].point.x, 20.1);
    }
    #[test]
    fn production_history_retains_multiple_kilometres_without_denser_sampling() {
        let mut history = VehicleTrailHistory::default();
        let wheel = Entity::from_bits(7);
        let limit = VehicleTrailSettings::default().max_points_per_wheel;
        for i in 0..=10000 {
            history.record(
                Entity::PLACEHOLDER,
                wheel,
                0.3,
                contact(i as f64 * 0.5),
                limit,
            );
        }
        let lane = &history.lanes[&wheel];
        assert_eq!(lane.points.front().unwrap().point.x, 0.0);
        assert_eq!(lane.points.back().unwrap().point.x, 5000.0);
        assert_eq!(lane.points.len(), 10001);
    }
    #[test]
    fn point_ids_are_contiguous_per_lane_and_never_reused() {
        let mut history = VehicleTrailHistory::default();
        let frame = Entity::PLACEHOLDER;
        let wheel = Entity::from_bits(7);
        for i in 0..40 {
            history.record(frame, wheel, 0.4, contact(i as f64), 16);
        }
        let ids: Vec<_> = history.lanes[&wheel].points.iter().map(|p| p.id).collect();
        assert!(ids.windows(2).all(|pair| pair[1] == pair[0] + 1));
        let newest = *ids.last().unwrap();
        history.lanes.clear();
        history.record(frame, wheel, 0.4, contact(0.0), 16);
        assert!(history.lanes[&wheel].points[0].id > newest);
        history.clear();
        history.record(frame, wheel, 0.4, contact(0.0), 16);
        assert!(history.lanes[&wheel].points[0].id > newest);
    }
    #[test]
    fn static_runs_split_at_strokes_and_terrain_contacts() {
        let terrain = Entity::from_bits(9);
        let mut points = Vec::new();
        for (i, (stroke, on_terrain)) in [
            (1, false),
            (1, false),
            (1, true),
            (1, false),
            (1, false),
            (2, false),
            (2, false),
            (3, false),
        ]
        .into_iter()
        .enumerate()
        {
            let mut point = contact(i as f64);
            point.stroke = stroke;
            point.terrain = on_terrain.then_some(terrain);
            points.push(point);
        }
        let runs = static_support_runs(0.3, points.iter());
        let shape: Vec<_> = runs.iter().map(|r| (r.stroke, r.points.len())).collect();
        assert_eq!(shape, vec![(1, 2), (1, 2), (2, 2)]);
    }
    #[test]
    fn history_is_bounded_and_resets_at_frame_boundary() {
        let mut history = VehicleTrailHistory::default();
        let frame = Entity::PLACEHOLDER;
        let wheel = Entity::from_bits(7);
        for i in 0..110 {
            history.record(frame, wheel, 0.4, contact(i as f64), 100);
        }
        assert_eq!(history.lanes[&wheel].points.len(), 100);
        history.record(Entity::from_bits(8), wheel, 0.4, contact(0.0), 100);
        assert_eq!(history.lanes[&wheel].points.len(), 1);
    }
}

/// Read-only evidence from the same history and publication used by rendering.
/// This is presentation state, not a second wheel-contact or telemetry model.
struct InspectVehicleTrailProvider;
impl lunco_api::queries::ApiQueryProvider for InspectVehicleTrailProvider {
    fn name(&self) -> &'static str {
        "InspectVehicleTrail"
    }
    fn schema(&self) -> lunco_api_core::ApiQuerySchema {
        lunco_api_core::ApiQuerySchema {
            name: "InspectVehicleTrail".into(),
            description: Some("Inspect bounded solved-contact trail history, wheel widths and terrain publication.".into()),
            parameters: Some(vec![lunco_api_core::ApiQueryParameterSchema {
                name: "id".into(), type_name: "u64".into(), required: true,
                description: "Stable identity of the topology-derived vehicle.".into(), allowed_values: None,
            }]), exactly_one_of: Vec::new(),
            response: Some("{ annotation_edits, lanes: [{ wheel_id, width_m, wheel_width_m, render_width_m, contacting, sample_count, strokes: [{ id, count, start, end }], projection, published_revision, error }] }".into()),
        }
    }
    fn simulation_read_scope(
        &self,
        _: &lunco_api_core::ApiValue,
    ) -> lunco_api::queries::SimulationQueryReadScope {
        lunco_api::queries::SimulationQueryReadScope::EntityTargets
    }
    fn simulation_entity_reads(
        &self,
        params: &lunco_api_core::ApiValue,
    ) -> Vec<lunco_core::GlobalEntityId> {
        lunco_api::queries::api_param_u64(params, "id")
            .map(lunco_core::GlobalEntityId::from_raw)
            .into_iter()
            .collect()
    }
    fn execute(
        &self,
        world: &World,
        params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        use lunco_api::ApiQueryError;
        use lunco_api_core::{ApiErrorCode, api_value};
        let id = lunco_api::queries::api_param_u64(params, "id").ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectVehicleTrail requires id",
            )
        })?;
        let registry = world
            .get_resource::<lunco_api::registry::ApiEntityRegistry>()
            .ok_or_else(|| {
                ApiQueryError::new(ApiErrorCode::InternalError, "Entity registry unavailable")
            })?;
        let vehicle = registry
            .resolve(&lunco_core::GlobalEntityId::from_raw(id))
            .ok_or_else(|| {
                ApiQueryError::new(ApiErrorCode::EntityNotFound, "Vehicle identity is not live")
            })?;
        let history = world.get::<VehicleTrailHistory>(vehicle).ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                "Vehicle has no motion trail history",
            )
        })?;
        let mut lanes = Vec::new();
        let mut ordered: Vec<_> = history.lanes.iter().collect();
        ordered.sort_by_key(|(wheel, _)| **wheel);
        for (&wheel, lane) in ordered {
            let mut strokes = Vec::new();
            let mut start = 0;
            let points: Vec<_> = lane.points.iter().collect();
            while start < points.len() {
                let stroke = points[start].stroke;
                let end = (start + 1..points.len())
                    .find(|&i| points[i].stroke != stroke)
                    .unwrap_or(points.len());
                strokes.push(api_value!({"id": stroke, "count": end - start, "start": points[start].point.to_array(), "end": points[end - 1].point.to_array()}));
                start = end;
            }
            let publication = lane.points.back().and_then(|p| p.terrain).and_then(|terrain| world.get_resource::<lunco_terrain_surface::annotations::SurfaceAnnotationImages>().and_then(|images| images.published.get(&terrain)));
            let published_revision = publication.and_then(|published| {
                world.iter_entities().find_map(|entity| {
                    let marker = entity.get::<VehicleTrailVisual>()?;
                    if marker.vehicle != vehicle
                        || marker.wheel != wheel
                        || marker.terrain.is_none()
                    {
                        return None;
                    }
                    published
                        .sources
                        .iter()
                        .find(|(source, _)| *source == entity.id())
                        .map(|(_, revision)| *revision)
                })
            });
            let wheel_width = world
                .get::<WheelRaycast>(wheel)
                .map(|wheel| wheel.wheel_width)
                .or_else(|| {
                    world
                        .get::<PhysicalWheel>(wheel)
                        .map(|wheel| f64::from(wheel.wheel_width))
                });
            let render_width = world.iter_entities().find_map(|entity| {
                let marker = entity.get::<VehicleTrailVisual>()?;
                if marker.vehicle != vehicle || marker.wheel != wheel {
                    return None;
                }
                entity
                    .get::<SurfaceCurveAnnotation>()
                    .map(|source| source.width_m)
                    .or_else(|| {
                        world
                            .get_resource::<TrailVisualProjection>()
                            .and_then(|p| {
                                p.chunks.get(&TrailChunkKey {
                                    vehicle,
                                    wheel,
                                    chunk: marker.chunk,
                                })
                            })
                            .and_then(|chunk| {
                                chunk.runs.iter().find(|run| run.stroke == marker.stroke)
                            })
                            .map(|run| run.width)
                    })
            });
            lanes.push(api_value!({"wheel_id": registry.api_id_for(wheel).map(|id| id.get()), "width_m": lane.width, "wheel_width_m": wheel_width, "render_width_m": render_width, "contacting": lane.connected, "sample_count": lane.points.len(), "strokes": strokes, "projection": if lane.points.back().is_some_and(|p| p.terrain.is_some()) { "terrain" } else { "contact_mesh" }, "published_revision": published_revision, "error": lane.ground_errors.values().next().cloned().or_else(||publication.and_then(|p| p.error.clone()))}));
        }
        Ok(Some(
            api_value!({"lanes": lanes, "annotation_edits": history.annotation_edits}),
        ))
    }
}
