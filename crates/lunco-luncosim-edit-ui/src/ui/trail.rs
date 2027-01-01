//! Contact-derived, bounded motion history. DEM tracks use the terrain's own
//! fragments; ordinary static supports use solved contact-plane ribbons, and
//! one shared rectangle from the last recorded point to each rolling wheel.
//! The simulation publishes per-tick wheel support contacts
//! ([`WheelSupportContacts`]); trails record those, never chassis intent,
//! render transforms or raw physics state.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::MobilityRoot;
use lunco_mobility::support_contacts::WheelSupportContacts;
use lunco_render::{PbrLook, SharedMeshAsset, SurfaceAlpha};
use lunco_spatial::ActivePhysicsFrame;
use lunco_spatial::coords::GridPos;
use lunco_terrain_surface::annotations::SurfaceCurveAnnotation;
use lunco_usd_geometry::ribbon::{RibbonPoint, build_ribbon_mesh};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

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
/// Recorded contact points per ribbon mesh chunk. A chunk is rebuilt when a
/// point is recorded in it, not while the wheel rolls on to the next one, so
/// ribbon work is bounded by one chunk per recorded point of a wheel.
const TRAIL_CHUNK_POINTS: u64 = 256;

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
    /// The producer validated the point and unit support normal.
    fn new(point: DVec3, normal: DVec3, support: Entity, terrain: Option<Entity>) -> Option<Self> {
        if !point.is_finite() || !normal.is_finite() {
            return None;
        }
        Some(Self {
            point,
            normal,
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

/// The recorded points a chunk was built from. Point ids within a lane are
/// contiguous and a recorded point never changes, so they identify its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrailChunkSource {
    width_bits: u64,
    first: u64,
    last: u64,
}

/// Static-support runs of one chunk.
#[derive(Clone, Debug)]
struct TrailChunk {
    source: TrailChunkSource,
    runs: Vec<TrailLane>,
}

/// The stretch of a lane from its last recorded point to the rolling wheel.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TrailEnd {
    stroke: u64,
    width: f64,
    from: DVec3,
    to: DVec3,
    normal: DVec3,
}

impl TrailEnd {
    /// None when the newest point starts a stroke or lies on terrain, whose
    /// annotation draws it.
    fn of(lane: &WheelTrailHistory) -> Option<Self> {
        let mut newest = lane.points.iter().rev();
        let (to, from) = (newest.next()?, newest.next()?);
        (to.stroke == from.stroke && to.terrain.is_none() && from.terrain.is_none()).then_some(
            Self {
                stroke: to.stroke,
                width: lane.width,
                from: from.point,
                to: to.point,
                normal: from.normal + to.normal,
            },
        )
    }

    /// Where [`trail_end_mesh`] covers this stretch. The translation is left
    /// to the caller, which knows the grid. None for a stretch without extent.
    fn placement(&self) -> Option<(DVec3, Quat, Vec3)> {
        let along = self.to - self.from;
        let length = along.length();
        let forward = along.try_normalize()?;
        let right = self.normal.cross(forward).try_normalize()?;
        let up = forward.cross(right);
        // Explicit rendering boundary: a rectangle of at most a few metres.
        let size = Vec3::new(self.width as f32, 1.0, length as f32);
        (size.is_finite() && size.x > 0.0).then(|| {
            (
                self.from + up * f64::from(TRAIL_SURFACE_CLEARANCE_M),
                Quat::from_mat3(&Mat3::from_cols(
                    right.as_vec3(),
                    up.as_vec3(),
                    forward.as_vec3(),
                )),
                size,
            )
        })
    }
}

/// A rectangle of one by one metre from the origin along +Z, facing +Y.
fn trail_end_mesh() -> Mesh {
    Mesh::new(
        bevy::mesh::PrimitiveTopology::TriangleList,
        bevy::asset::RenderAssetUsages::default(),
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [-0.5, 0.0, 0.0],
            [0.5, 0.0, 0.0],
            [-0.5, 0.0, 1.0],
            [0.5, 0.0, 1.0],
        ],
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 4])
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_UV_0,
        vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
    )
    .with_inserted_indices(bevy::mesh::Indices::U16(vec![0, 2, 1, 1, 2, 3]))
}

/// The drawn [`TrailEnd`] of the lane its [`VehicleTrailVisual`] names.
#[derive(Component)]
pub(crate) struct TrailEndVisual;

#[derive(Resource, Default)]
pub(crate) struct TrailVisualProjection {
    frame: Option<Entity>,
    surface: Option<(Entity, u64)>,
    chunks: HashMap<TrailChunkKey, TrailChunk>,
    /// Chunks added, changed or removed since visuals were last synchronized.
    dirty: BTreeSet<TrailChunkKey>,
    /// The moving end of each lane, by vehicle and wheel.
    ends: BTreeMap<(Entity, Entity), TrailEnd>,
}

#[derive(Clone, Debug)]
struct TrailLane {
    stroke: u64,
    width: f64,
    points: Vec<RibbonPoint>,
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
            .init_resource::<WheelSupportContacts>()
            .add_systems(lunco_core::SceneTeardown, clear_vehicle_trails)
            .add_systems(
                Update,
                (
                    ensure_vehicle_trail_history,
                    record_vehicle_trails,
                    sync_ground_trail_annotations,
                    arm_trail_projection_rebuild,
                    rebuild_vehicle_trail_projection.run_if(trail_projection_rebuild_is_pending),
                    (sync_vehicle_trail_visuals, sync_trail_ends)
                        .chain()
                        .run_if(resource_changed::<TrailVisualProjection>),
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

/// Record the wheel support contacts of every tick presented so far, in order.
pub(crate) fn record_vehicle_trails(
    active_frame: Res<ActivePhysicsFrame>,
    settings: Res<VehicleTrailSettings>,
    mut contacts: ResMut<WheelSupportContacts>,
    presented: Res<lunco_core_runtime::SimTick>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    mut histories: Query<&mut VehicleTrailHistory, With<MobilityRoot>>,
    mut request: ResMut<TrailProjectionRebuildRequested>,
) {
    if !(2..=32768).contains(&settings.max_points_per_wheel) {
        if settings.is_changed() {
            warn!("vehicle trail point budget must be between 2 and 32768; recording stopped");
        }
        contacts.clear();
        for mut history in &mut histories {
            if history.frame.is_some() {
                history.clear();
                request.pending = true;
            }
        }
        return;
    }
    for tick in contacts.drain_through(presented.0) {
        let active_wheels: HashSet<Entity> = tick
            .wheels
            .iter()
            .filter_map(|id| registry.resolve(id))
            .collect();
        let mut contacting = HashSet::new();
        for sample in tick.samples {
            let (Some(vehicle), Some(wheel), Some(support)) = (
                registry.resolve(&sample.vehicle),
                registry.resolve(&sample.wheel),
                registry.resolve(&sample.support),
            ) else {
                continue;
            };
            let terrain = sample.terrain.then_some(support);
            let Some(contact) = TrailContact::new(sample.point, sample.normal, support, terrain)
            else {
                continue;
            };
            contacting.insert(wheel);
            if let Ok(mut history) = histories.get_mut(vehicle) {
                if history.bypass_change_detection().record(
                    active_frame.0,
                    wheel,
                    sample.width,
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

/// Update the ribbon chunks whose recorded points changed, and the lane ends.
///
/// Only the newest point of a lane (the moving endpoint) is rewritten in
/// place. It belongs to no chunk; the lane's [`TrailEnd`] covers it.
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
    let mut ends = BTreeMap::new();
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
            if let Some(end) = TrailEnd::of(lane) {
                ends.insert((vehicle, wheel), end);
            }
            if back.id == front.id {
                continue;
            }
            let (first, last) = (front.id, back.id - 1);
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
                let source = TrailChunkSource {
                    width_bits: lane.width.to_bits(),
                    first: start,
                    last: end,
                };
                if data
                    .chunks
                    .get(&key)
                    .is_some_and(|existing| existing.source == source)
                {
                    continue;
                }
                let window = lane
                    .points
                    .range((start - first) as usize..=(end - first) as usize);
                let runs = static_support_runs(lane.width, window);
                data.chunks.insert(key, TrailChunk { source, runs });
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
    let moved = data.ends != ends;
    data.ends = ends;
    if moved || !data.dirty.is_empty() {
        projection.set_changed();
    }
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
    existing_query: Query<
        (Entity, &VehicleTrailVisual, &ChildOf, Option<&Mesh3d>),
        Without<TrailEndVisual>,
    >,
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

/// Place the shared rectangle under every rolling wheel. A moving wheel
/// changes a pose here and no mesh.
pub(crate) fn sync_trail_ends(
    projection: Res<TrailVisualProjection>,
    settings: Res<VehicleTrailSettings>,
    grids: Query<&big_space::prelude::Grid>,
    mut shown: Query<
        (
            Entity,
            &mut VehicleTrailVisual,
            &ChildOf,
            &mut big_space::prelude::CellCoord,
            &mut Transform,
        ),
        With<TrailEndVisual>,
    >,
    mut shared: Local<Option<Handle<Mesh>>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
) {
    let grid = projection
        .frame
        .and_then(|frame| Some((frame, grids.get(frame).ok()?)));
    let mut wanted = BTreeMap::new();
    if let Some((_, grid)) = grid {
        for (lane, end) in &projection.ends {
            let Some((origin, rotation, scale)) = end.placement() else {
                continue;
            };
            let (cell, translation) = grid.translation_to_grid(origin);
            let transform = Transform {
                translation,
                rotation,
                scale,
            };
            wanted.insert(*lane, (end.stroke, cell, transform));
        }
    }
    for (entity, mut visual, parent, mut cell, mut transform) in &mut shown {
        let lane = (visual.vehicle, visual.wheel);
        let in_frame = grid.is_some_and(|(frame, _)| frame == parent.parent());
        let Some((stroke, new_cell, pose)) = in_frame.then(|| wanted.remove(&lane)).flatten()
        else {
            commands.entity(entity).try_despawn();
            continue;
        };
        visual.stroke = stroke;
        cell.set_if_neq(new_cell);
        transform.set_if_neq(pose);
    }
    let Some((frame, _)) = grid else {
        return;
    };
    for ((vehicle, wheel), (stroke, cell, transform)) in wanted {
        let mesh = shared.get_or_insert_with(|| meshes.add(trail_end_mesh()));
        commands.spawn((
            TrailEndVisual,
            VehicleTrailVisual {
                vehicle,
                wheel,
                stroke,
                terrain: None,
                chunk: 0,
            },
            Mesh3d(mesh.clone()),
            SharedMeshAsset,
            trail_look(&settings),
            cell,
            transform,
            GlobalTransform::default(),
            ChildOf(frame),
        ));
    }
}

pub(crate) fn clear_vehicle_trails(
    mut projection: ResMut<TrailVisualProjection>,
    mut request: ResMut<TrailProjectionRebuildRequested>,
    mut contacts: ResMut<WheelSupportContacts>,
    mut histories: Query<&mut VehicleTrailHistory>,
    trails: Query<Entity, With<VehicleTrailVisual>>,
    mut commands: Commands,
) {
    *projection = TrailVisualProjection::default();
    request.pending = true;
    contacts.clear();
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
    fn the_end_rectangle_reaches_from_the_last_recorded_point_to_the_wheel() {
        let mut history = VehicleTrailHistory::default();
        let wheel = Entity::from_bits(7);
        for x in [0.0, 0.6, 1.3, 1.5] {
            history.record(Entity::PLACEHOLDER, wheel, 0.3, contact(x), 32768);
        }
        let end = TrailEnd::of(&history.lanes[&wheel]).unwrap();
        assert_eq!((end.from.x, end.to.x), (1.3, 1.5));
        let (origin, rotation, scale) = end.placement().unwrap();
        let corner =
            |x: f32, z: f32| origin + (rotation * (Vec3::new(x, 0.0, z) * scale)).as_dvec3();
        let clearance = f64::from(TRAIL_SURFACE_CLEARANCE_M);
        assert!(corner(0.0, 0.0).abs_diff_eq(DVec3::new(1.3, clearance, 0.0), 1e-6));
        assert!(corner(0.0, 1.0).abs_diff_eq(DVec3::new(1.5, clearance, 0.0), 1e-6));
        assert!((corner(0.5, 0.0).distance(corner(-0.5, 0.0)) - 0.3).abs() < 1e-6);
        assert!((rotation * Vec3::Y).abs_diff_eq(Vec3::Y, 1e-6));
        // A new stroke has no stretch to draw until its second point.
        history.lanes.get_mut(&wheel).unwrap().connected = false;
        history.record(Entity::PLACEHOLDER, wheel, 0.3, contact(5.0), 32768);
        assert_eq!(TrailEnd::of(&history.lanes[&wheel]), None);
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
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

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
            response: Some("{ annotation_edits, lanes: [{ wheel_id, width_m, render_width_m, contacting, sample_count, strokes: [{ id, count, start, end }], projection, published_revision, error }] }".into()),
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
            .get_resource::<lunco_core::GlobalEntityIndex>()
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
        let mut trail_visuals = world
            .try_query::<(Entity, &VehicleTrailVisual)>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "vehicle trail visuals are not installed",
                )
            })?;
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
                trail_visuals.iter(world).find_map(|(entity, marker)| {
                    if marker.vehicle != vehicle
                        || marker.wheel != wheel
                        || marker.terrain.is_none()
                    {
                        return None;
                    }
                    published
                        .sources
                        .iter()
                        .find(|(source, _)| *source == entity)
                        .map(|(_, revision)| *revision)
                })
            });
            let render_width = trail_visuals.iter(world).find_map(|(entity, marker)| {
                if marker.vehicle != vehicle || marker.wheel != wheel {
                    return None;
                }
                world
                    .get::<SurfaceCurveAnnotation>(entity)
                    .map(|source| source.width_m)
                    .or_else(|| {
                        let projection = world.get_resource::<TrailVisualProjection>()?;
                        if world.get::<TrailEndVisual>(entity).is_some() {
                            return projection.ends.get(&(vehicle, wheel)).map(|end| end.width);
                        }
                        projection
                            .chunks
                            .get(&TrailChunkKey {
                                vehicle,
                                wheel,
                                chunk: marker.chunk,
                            })
                            .and_then(|chunk| {
                                chunk.runs.iter().find(|run| run.stroke == marker.stroke)
                            })
                            .map(|run| run.width)
                    })
            });
            lanes.push(api_value!({"wheel_id": registry.id_of(wheel).map(|id| id.get()), "width_m": lane.width, "render_width_m": render_width, "contacting": lane.connected, "sample_count": lane.points.len(), "strokes": strokes, "projection": if lane.points.back().is_some_and(|p| p.terrain.is_some()) { "terrain" } else { "contact_mesh" }, "published_revision": published_revision, "error": lane.ground_errors.values().next().cloned().or_else(||publication.and_then(|p| p.error.clone()))}));
        }
        Ok(Some(
            api_value!({"lanes": lanes, "annotation_edits": history.annotation_edits}),
        ))
    }
}
