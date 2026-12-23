//! Authoritative entity poses in the active simulation frame.
//!
//! A physical body's pose has one owner: Avian's f64 [`Position`] and
//! [`Rotation`]. Its cell-local [`Transform`] is only the render projection and
//! necessarily rounds to f32. Mounted entities compose their local hierarchy
//! with the nearest rigid body's native pose. Analytical providers publish an
//! explicit prescribed pose at communication boundaries. A [`MountFollower`]
//! takes its mount's pose and its fixed offset. Entities without
//! either kind of simulation owner use the composed BigSpace hierarchy.
//!
//! [`SimulationPoseQuery`] is the single read boundary that applies that rule.
//! Callers never "prefer Position when present": an Avian body without
//! [`PhysicsPoseSeeded`] is not ready and returns `None`, rather than silently
//! reporting Avian's required-component default or falling back to rounded
//! presentation state.

use avian3d::prelude::{Position, RigidBody, Rotation};
use bevy::ecs::system::{SystemParam, SystemState};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_api::queries::{ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult};
use lunco_api::registry::ApiEntityRegistry;
use lunco_api::{api_param_array, api_param_f64, api_param_u64};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_spatial::MountFollower;
use lunco_spatial::coords::{
    GridPos, GridRot, MAX_SPATIAL_HIERARCHY_DEPTH, grid_relative_pose, pose_in_grid,
};
use std::sync::{Mutex, MutexGuard};

/// Pose prescribed by a non-integrating simulation provider, such as an
/// ephemeris. The provider installs Pending when it takes ownership and
/// publishes in the admitted physics frame at each communication boundary:
/// interval-start state before integration, endpoint state after writeback.
/// `tick` identifies the admitted cycle, not the source's integration time.
/// Keeping readiness explicit prevents presentation state from standing in for
/// an unavailable or stale analytical result. Entity teardown retires the fact.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub enum PrescribedSimulationPose {
    #[default]
    Pending,
    Sample {
        frame: Entity,
        tick: lunco_core_runtime::SimTick,
        position: GridPos,
        rotation: GridRot,
    },
}

/// Both ECS systems and immutable API readers use the same ownership walk.
/// A body cuts off the presentation hierarchy: mounts inherit its native pose
/// even before writeback, and an unseeded body makes its whole mount unavailable.
/// A follower continues the walk at its mount.
fn simulation_pose<F: bevy::ecs::query::QueryFilter>(
    mut entity: Entity,
    frame: Entity,
    bodies: &Query<(), With<RigidBody>>,
    physics: &Query<(&Position, &Rotation), (With<RigidBody>, With<PhysicsPoseSeeded>)>,
    prescribed: &Query<&PrescribedSimulationPose>,
    followers: &Query<&MountFollower>,
    tick: Option<lunco_core_runtime::SimTick>,
    parents: &Query<&ChildOf>,
    grids: &Query<&Grid>,
    spatial: &Query<(Option<&CellCoord>, &Transform), F>,
) -> Option<(GridPos, GridRot)> {
    // The requested pose in `entity`'s local axes, once the walk has crossed
    // from a follower to its mount. An owner's own pose is returned exactly.
    let mut tail: Option<(DVec3, DQuat)> = None;
    let compose = |position: GridPos, rotation: GridRot, tail: Option<(DVec3, DQuat)>| match tail {
        None => (position, rotation),
        Some((offset, axes)) => (
            GridPos(position.0 + rotation.0 * offset),
            GridRot((rotation.0 * axes).normalize()),
        ),
    };
    // `tail` seen from `ancestor` instead of from `entity`.
    let rebase = |entity: Entity, ancestor: Entity, tail: Option<(DVec3, DQuat)>| {
        if ancestor == entity {
            return Some(tail);
        }
        let (offset, axes) = grid_relative_pose(entity, ancestor, parents, grids, spatial)?;
        Some(Some(match tail {
            None => (offset, axes),
            Some((position, rotation)) => (offset + axes * position, axes * rotation),
        }))
    };
    let mut ancestor = entity;
    for _ in 0..MAX_SPATIAL_HIERARCHY_DEPTH {
        let supplied = prescribed.get(ancestor).ok();
        let native_body = bodies.contains(ancestor);
        if native_body && supplied.is_some() {
            return None;
        }
        let owned = if native_body {
            let (position, rotation) = physics.get(ancestor).ok()?;
            Some((GridPos(position.0), GridRot(rotation.0.as_dquat())))
        } else if let Some(supplied) = supplied {
            match supplied {
                PrescribedSimulationPose::Sample {
                    frame: source_frame,
                    tick: source_tick,
                    position,
                    rotation,
                } if *source_frame == frame
                    && Some(*source_tick) == tick
                    && position.0.is_finite()
                    && rotation.0.is_finite()
                    && rotation.0.is_normalized() =>
                {
                    Some((*position, *rotation))
                }
                _ => return None,
            }
        } else {
            None
        };
        if let Some((position, rotation)) = owned {
            return Some(compose(position, rotation, rebase(entity, ancestor, tail)?));
        }
        if let Ok(follower) = followers.get(ancestor) {
            let offset = follower.offset.translation.as_dvec3();
            let axes = follower.offset.rotation.as_dquat();
            tail = Some(match rebase(entity, ancestor, tail)? {
                None => (offset, axes),
                Some((position, rotation)) => (offset + axes * position, axes * rotation),
            });
            entity = follower.mount;
            ancestor = follower.mount;
            continue;
        }
        match parents.get(ancestor) {
            Ok(parent) if ancestor != frame => ancestor = parent.parent(),
            _ => {
                return pose_in_grid(entity, frame, parents, grids, spatial).map(
                    |(position, rotation)| compose(GridPos(position), GridRot(rotation), tail),
                );
            }
        }
    }
    None
}

/// World-owned access metadata for immutable simulation-pose queries.
/// No scene entity, frame, pose value or tick is retained here.
#[derive(Resource)]
struct SimulationPoseReadCache(Mutex<SystemState<SimulationPoseQuery<'static, 'static>>>);

impl FromWorld for SimulationPoseReadCache {
    fn from_world(world: &mut World) -> Self {
        Self(Mutex::new(SystemState::new(world)))
    }
}

/// Read-only pose access bound to one World and one query-metadata lease.
///
/// The physics gate initializes the same system parameter used by ECS readers.
/// Each lease refreshes its archetype access and samples live component values;
/// retaining metadata never retains scene state. The immutable World borrow
/// prevents mutation while a lease is in use.
pub struct SimulationPoseReadState<'w> {
    world: &'w World,
    state: MutexGuard<'w, SystemState<SimulationPoseQuery<'static, 'static>>>,
}

impl<'w> SimulationPoseReadState<'w> {
    /// Borrow this World's initialized pose reader without constructing queries.
    pub fn try_new(world: &'w World) -> Option<Self> {
        let cache = world.get_resource::<SimulationPoseReadCache>()?;
        let state = match cache.0.try_lock() {
            Ok(state) => state,
            Err(error) => {
                warn!("[physics-pose] query metadata lease failed: {error}");
                return None;
            }
        };
        Some(Self { world, state })
    }

    /// Resolve one entity in this reader's active physics frame.
    pub fn pose(&mut self, entity: Entity) -> Option<(GridPos, GridRot)> {
        let poses = match self.state.get(self.world) {
            Ok(poses) => poses,
            Err(error) => {
                warn!("[physics-pose] live query is unavailable: {error}");
                return None;
            }
        };
        poses.pose(entity)
    }

    /// Resolve only an entity's active-frame position.
    pub fn position(&mut self, entity: Entity) -> Option<GridPos> {
        self.pose(entity).map(|(position, _)| position)
    }
}

/// The BigSpace/Avian bridge has initialized this body's f64 physics pose.
///
/// This is readiness metadata, not another pose store. The bridge inserts it
/// only after writing a real active-frame [`Position`]/[`Rotation`].
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct PhysicsPoseSeeded;

/// Read any entity in the active simulation frame from its authoritative owner.
#[derive(SystemParam)]
pub struct SimulationPoseQuery<'w, 's, F: bevy::ecs::query::QueryFilter + 'static = ()> {
    frame: Option<Res<'w, lunco_spatial::ActivePhysicsFrame>>,
    tick: Option<Res<'w, lunco_core_runtime::SimTick>>,
    prescribed: Query<'w, 's, &'static PrescribedSimulationPose>,
    followers: Query<'w, 's, &'static MountFollower>,
    parents: Query<'w, 's, &'static ChildOf>,
    grids: Query<'w, 's, &'static Grid>,
    spatial: Query<'w, 's, (Option<&'static CellCoord>, &'static Transform), F>,
    bodies: Query<'w, 's, (), With<RigidBody>>,
    physics: Query<
        'w,
        's,
        (&'static Position, &'static Rotation),
        (With<RigidBody>, With<PhysicsPoseSeeded>),
    >,
}

impl<F: bevy::ecs::query::QueryFilter + 'static> SimulationPoseQuery<'_, '_, F> {
    /// Resolve `entity` into the active simulation frame.
    ///
    /// Unseeded native bodies, pending or stale prescribed sources, and their
    /// mounts return `None`; missing simulation state is never replaced by a
    /// rounded render pose.
    pub fn pose(&self, entity: Entity) -> Option<(GridPos, GridRot)> {
        simulation_pose(
            entity,
            self.frame.as_ref()?.0,
            &self.bodies,
            &self.physics,
            &self.prescribed,
            &self.followers,
            self.tick.as_deref().copied(),
            &self.parents,
            &self.grids,
            &self.spatial,
        )
    }

    pub fn position(&self, entity: Entity) -> Option<GridPos> {
        self.pose(entity).map(|(position, _)| position)
    }

    /// Express an active-frame pose in `parent`'s local axes: the write half
    /// of [`Self::pose`].
    ///
    /// A pose command must use this, never the parent's `Transform`. Outside
    /// the fixed step a body's `Transform` is the interpolated render pose,
    /// which trails [`Position`]/[`Rotation`], so converting against it leaves
    /// that difference in the child.
    pub fn to_local(
        &self,
        parent: Entity,
        position: GridPos,
        rotation: GridRot,
    ) -> Option<(DVec3, DQuat)> {
        let (parent_position, parent_rotation) = if parent == self.frame.as_ref()?.0 {
            (DVec3::ZERO, DQuat::IDENTITY)
        } else {
            let (position, rotation) = self.pose(parent)?;
            (position.0, rotation.0)
        };
        let inverse = parent_rotation.normalize().inverse();
        Some((
            inverse * (position.0 - parent_position),
            (inverse * rotation.0).normalize(),
        ))
    }

    /// The representation an active-frame pose takes in `entity`'s own parent:
    /// [`Self::to_local`], split into cell and translation below a [`Grid`].
    pub fn child_storage(
        &self,
        entity: Entity,
        position: GridPos,
        rotation: GridRot,
    ) -> Option<(Option<CellCoord>, Vec3, Quat)> {
        let parent = self.parents.get(entity).ok()?.parent();
        let (local, rotation) = self.to_local(parent, position, rotation)?;
        let (cell, translation) = match self.grids.get(parent) {
            Ok(grid) => {
                let (cell, translation) = grid.translation_to_grid(local);
                (Some(cell), translation)
            }
            Err(_) => (None, local.as_vec3()),
        };
        Some((cell, translation, rotation.as_quat()))
    }

    pub fn rotation(&self, entity: Entity) -> Option<GridRot> {
        self.pose(entity).map(|(_, rotation)| rotation)
    }
}

fn parse_point(params: &ApiValue, key: &str) -> Option<bevy::math::DVec3> {
    let values = api_param_array(params, key)?;
    if values.len() != 3 {
        return None;
    }
    Some(bevy::math::DVec3::new(
        values[0].as_f64()?,
        values[1].as_f64()?,
        values[2].as_f64()?,
    ))
}

fn nearest_candidate_precedes(
    candidate_id: u64,
    candidate_distance: f64,
    current_id: u64,
    current_distance: f64,
) -> bool {
    match candidate_distance.total_cmp(&current_distance) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Equal => candidate_id < current_id,
        std::cmp::Ordering::Greater => false,
    }
}

/// Closest registered entity to an active-frame point.
pub struct NearestProvider;

impl ApiQueryProvider for NearestProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "Nearest"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(point) = parse_point(params, "point") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "Nearest: `point` [x,y,z] required",
            ));
        };
        let max = optional_f64(params, "max", "Nearest")?;
        let exclude = optional_u64(params, "exclude", "Nearest")?;
        let entities = world.resource::<ApiEntityRegistry>().entities_unordered();
        let Some(mut poses) = SimulationPoseReadState::try_new(world) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "Nearest: simulation pose query is unavailable",
            ));
        };
        let mut best: Option<(u64, f64, bevy::math::DVec3)> = None;
        for (gid, entity) in entities {
            if exclude == Some(gid.get()) {
                continue;
            }
            let Some(position) = poses.position(entity) else {
                continue;
            };
            let distance = position.0.distance(point);
            if max.is_some_and(|limit| distance > limit) {
                continue;
            }
            if best.as_ref().is_none_or(|current| {
                nearest_candidate_precedes(gid.get(), distance, current.0, current.1)
            }) {
                best = Some((gid.get(), distance, position.0));
            }
        }
        match best {
            Some((id, distance, position)) => Ok(Some(api_value!({
                "id": id,
                "distance": distance,
                "point": api_value!([position.x, position.y, position.z])
            }))),
            None => Ok(Some(api_value!({ "id": null }))),
        }
    }
}

/// Every registered entity within `radius` of an active-frame point.
pub struct EntitiesInRadiusProvider;

impl ApiQueryProvider for EntitiesInRadiusProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "EntitiesInRadius"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(point) = parse_point(params, "point") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "EntitiesInRadius: `point` [x,y,z] required",
            ));
        };
        let radius = optional_f64(params, "radius", "EntitiesInRadius")?.unwrap_or(0.0);
        let exclude = optional_u64(params, "exclude", "EntitiesInRadius")?;
        let entities = world.resource::<ApiEntityRegistry>().entities_unordered();
        let Some(mut poses) = SimulationPoseReadState::try_new(world) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "EntitiesInRadius: simulation pose query is unavailable",
            ));
        };
        let mut ids: Vec<u64> = entities
            .filter(|(gid, _)| exclude != Some(gid.get()))
            .filter_map(|(gid, entity)| {
                (poses.position(entity)?.0.distance(point) <= radius).then_some(gid.get())
            })
            .collect();
        ids.sort_unstable();
        let count = ids.len();
        Ok(Some(api_value!({ "count": count, "ids": ids })))
    }
}

fn optional_f64(params: &ApiValue, name: &str, query: &str) -> Result<Option<f64>, ApiQueryError> {
    match params.get(name) {
        None => Ok(None),
        Some(_) => api_param_f64(params, name).map(Some).ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query}: `{name}` must be a number"),
            )
        }),
    }
}

fn optional_u64(params: &ApiValue, name: &str, query: &str) -> Result<Option<u64>, ApiQueryError> {
    match params.get(name) {
        None => Ok(None),
        Some(_) => api_param_u64(params, name).map(Some).ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query}: `{name}` must be an unsigned integer"),
            )
        }),
    }
}

/// Let queries that hold only `&World` read poses, through
/// [`SimulationPoseReadState`].
pub fn init_simulation_pose_reads(app: &mut App) {
    app.world_mut()
        .register_component::<PrescribedSimulationPose>();
    app.world_mut().register_component::<MountFollower>();
    app.init_resource::<SimulationPoseReadCache>();
}

/// Register active-frame spatial reads beside the physics gate.
pub fn register_spatial_query_providers(app: &mut App) {
    init_simulation_pose_reads(app);
    app.init_resource::<ApiQueryRegistry>();
    let mut registry = app.world_mut().resource_mut::<ApiQueryRegistry>();
    registry.register(NearestProvider);
    registry.register(EntitiesInRadiusProvider);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::{DQuat, DVec3};

    fn read(world: &mut World, entity: Entity) -> Option<(GridPos, GridRot)> {
        let mut state: SystemState<SimulationPoseQuery> = SystemState::new(world);
        state.get(world).expect("query validates").pose(entity)
    }

    #[test]
    fn physical_body_uses_native_pose_not_presentation_transform() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let exact = DVec3::new(0.123_456_789_012, -1_901.623_456_789, 4.987_654_321_098);
        let exact_rotation = bevy::math::Quat::from_rotation_y(0.123_456_789);
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Position(exact),
                Rotation(exact_rotation),
                PhysicsPoseSeeded,
                Transform::from_translation(exact.as_vec3()),
                ChildOf(frame),
            ))
            .id();

        let (position, rotation) = read(&mut world, body).expect("seeded body pose");
        assert_eq!(position.0, exact);
        assert_eq!(rotation.0, exact_rotation.as_dquat());
        assert_ne!(position.0.y, exact.y as f32 as f64);
    }

    #[test]
    fn cached_api_pose_metadata_tracks_live_values_and_entity_replacement() {
        let mut world = World::new();
        assert!(SimulationPoseReadState::try_new(&world).is_none());
        world.init_resource::<SimulationPoseReadCache>();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let position = DVec3::new(0.123_456_789_012, 2.0, -3.0);
        let body = world
            .spawn((RigidBody::Dynamic, PhysicsPoseSeeded, Position(position)))
            .id();
        {
            let mut state = SimulationPoseReadState::try_new(&world).unwrap();
            assert_eq!(state.position(body), Some(GridPos(position)));
            assert!(SimulationPoseReadState::try_new(&world).is_none());
        }
        let moved = position + DVec3::new(0.000_000_000_123, 4.0, 5.0);
        world
            .entity_mut(body)
            .insert((Position(moved), Name::new("new archetype")));
        assert_eq!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(body),
            Some(GridPos(moved))
        );
        world.despawn(body);
        assert!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(body)
                .is_none()
        );
        let replacement = world
            .spawn((RigidBody::Dynamic, PhysicsPoseSeeded, Position(position)))
            .id();
        assert_eq!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(replacement),
            Some(GridPos(position))
        );
        world.remove_resource::<lunco_spatial::ActivePhysicsFrame>();
        assert!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(replacement)
                .is_none()
        );
    }

    #[test]
    fn mounted_pose_uses_native_ancestor_before_presentation_writeback() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let position = DVec3::new(0.123_456_789_012, 50.123_456_789_012, -7.0);
        let rotation = DQuat::from_rotation_y(0.3).as_quat().as_dquat();
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Position(position),
                Rotation(rotation.as_quat()),
                PhysicsPoseSeeded,
                Transform::from_xyz(100.0, 200.0, 300.0),
                ChildOf(frame),
            ))
            .id();
        let mount = world
            .spawn((Transform::from_xyz(0.25, 0.5, -0.75), ChildOf(body)))
            .id();
        let child = world
            .spawn((Transform::from_xyz(1.0, 0.0, 0.0), ChildOf(mount)))
            .id();
        let expected = position + rotation * DVec3::new(1.25, 0.5, -0.75);
        let (actual, axes) = read(&mut world, child).expect("a mounted native pose");
        assert!((actual.0 - expected).length() < 1.0e-12);
        assert!(axes.0.dot(rotation).abs() > 1.0 - 1.0e-14);
        world.init_resource::<SimulationPoseReadCache>();
        assert_eq!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(child),
            Some(actual)
        );
        world.entity_mut(body).remove::<PhysicsPoseSeeded>();
        assert!(read(&mut world, child).is_none());
        assert!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(child)
                .is_none()
        );
        world.remove_resource::<lunco_spatial::ActivePhysicsFrame>();
        assert!(read(&mut world, child).is_none());
        assert!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .position(child)
                .is_none()
        );
    }

    #[test]
    fn a_follower_reads_its_mounts_native_pose_not_its_own_drawn_one() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let position = DVec3::new(0.123_456_789_012, 50.0, -7.0);
        let rotation = DQuat::from_rotation_y(0.3).as_quat().as_dquat();
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Position(position),
                Rotation(rotation.as_quat()),
                PhysicsPoseSeeded,
                ChildOf(frame),
            ))
            .id();
        let mast = world
            .spawn((Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(body)))
            .id();
        let offset = Transform::from_xyz(0.25, 0.5, -0.75)
            .with_rotation(bevy::math::Quat::from_rotation_x(0.2));
        let camera = world
            .spawn((
                Transform::from_xyz(100.0, 200.0, 300.0),
                MountFollower {
                    mount: mast,
                    offset,
                },
                ChildOf(frame),
            ))
            .id();
        let part = world
            .spawn((Transform::from_xyz(0.0, 0.0, 2.0), ChildOf(camera)))
            .id();

        let tilt = offset.rotation.as_dquat();
        let lens = DVec3::new(0.25, 1.5, -0.75);
        let (seen, axes) = read(&mut world, camera).expect("a follower's pose");
        assert!((seen.0 - (position + rotation * lens)).length() < 1.0e-6);
        assert!(axes.0.dot(rotation * tilt).abs() > 1.0 - 1.0e-12);
        let (seen, _) = read(&mut world, part).expect("the pose of a follower's child");
        let ahead = lens + tilt * DVec3::new(0.0, 0.0, 2.0);
        assert!((seen.0 - (position + rotation * ahead)).length() < 1.0e-6);

        world.entity_mut(body).remove::<PhysicsPoseSeeded>();
        assert!(read(&mut world, camera).is_none());
    }

    #[test]
    fn prescribed_pose_requires_current_tick_frame_and_one_owner() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        world.insert_resource(lunco_core_runtime::SimTick(70));
        let source = world
            .spawn((
                PrescribedSimulationPose::Pending,
                Transform::from_xyz(100.0, 200.0, 300.0),
                ChildOf(frame),
            ))
            .id();
        let mount = world
            .spawn((Transform::from_xyz(0.25, 0.5, -0.75), ChildOf(source)))
            .id();
        assert!(read(&mut world, source).is_none());
        assert!(read(&mut world, mount).is_none());
        let position = GridPos(DVec3::new(0.123_456_789_012, 9.0, -7.0));
        let rotation = GridRot(DQuat::from_rotation_y(0.3));
        world
            .entity_mut(source)
            .insert(PrescribedSimulationPose::Sample {
                frame,
                tick: lunco_core_runtime::SimTick(70),
                position,
                rotation,
            });
        assert_eq!(read(&mut world, source), Some((position, rotation)));
        let mounted = read(&mut world, mount).unwrap();
        assert_eq!(
            mounted.0.0,
            position.0 + rotation.0 * DVec3::new(0.25, 0.5, -0.75)
        );
        world.init_resource::<SimulationPoseReadCache>();
        assert_eq!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .pose(mount),
            Some(mounted)
        );
        world.resource_mut::<lunco_core_runtime::SimTick>().0 = 71;
        assert!(read(&mut world, mount).is_none());
        assert!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .pose(source)
                .is_none()
        );
        world.resource_mut::<lunco_core_runtime::SimTick>().0 = 70;
        let replacement = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(replacement));
        assert!(read(&mut world, source).is_none());
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        world
            .entity_mut(source)
            .insert((RigidBody::Kinematic, PhysicsPoseSeeded));
        assert!(read(&mut world, source).is_none());
        assert!(
            SimulationPoseReadState::try_new(&world)
                .unwrap()
                .pose(mount)
                .is_none()
        );
    }

    #[test]
    fn unseeded_physical_body_has_no_reportable_pose() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Position(DVec3::ZERO),
                Rotation(bevy::math::Quat::IDENTITY),
                Transform::from_xyz(12.0, 34.0, 56.0),
                ChildOf(frame),
            ))
            .id();

        assert!(read(&mut world, body).is_none());
    }

    #[test]
    fn child_storage_uses_the_physics_pose_of_a_moving_parent() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let rotation = bevy::math::Quat::from_rotation_y(0.8);
        let position = DVec3::new(2_500.0, -20.0, 50.0);
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Position(position),
                Rotation(rotation),
                PhysicsPoseSeeded,
                // The drawn pose trails the solved one.
                Transform::from_xyz(499.0, -20.0, 50.0),
                CellCoord::new(1, 0, 0),
                ChildOf(frame),
            ))
            .id();
        let part = world.spawn((Transform::default(), ChildOf(body))).id();
        let root = world.spawn((Transform::default(), ChildOf(frame))).id();

        let mut state: SystemState<SimulationPoseQuery> = SystemState::new(&mut world);
        let poses = state.get(&world).expect("query validates");
        let desired = DQuat::from_rotation_x(-0.4);
        let (cell, local, local_rotation) = poses
            .child_storage(
                part,
                GridPos(position + rotation.as_dquat() * DVec3::X),
                GridRot(desired),
            )
            .expect("a seeded parent has a pose");
        assert!(cell.is_none(), "plain parents do not invent BigSpace cells");
        assert!(local.abs_diff_eq(Vec3::X, 1.0e-5), "local={local:?}");
        let expected = (rotation.as_dquat().inverse() * desired).as_quat();
        assert!(local_rotation.dot(expected).abs() > 1.0 - 1.0e-6);

        let (cell, local, _) = poses
            .child_storage(root, GridPos(position), GridRot(DQuat::IDENTITY))
            .expect("the active frame is a grid");
        assert_eq!(cell, Some(CellCoord::new(1, 0, 0)));
        assert!(local.abs_diff_eq(Vec3::new(500.0, -20.0, 50.0), 1.0e-3));
    }

    #[test]
    fn non_physical_entity_uses_bigspace_hierarchy() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let marker = world
            .spawn((Transform::from_xyz(12.0, -34.0, 56.0), ChildOf(frame)))
            .id();

        let (position, _) = read(&mut world, marker).expect("hierarchy pose");
        assert_eq!(position.0, DVec3::new(12.0, -34.0, 56.0));
    }

    #[test]
    fn proximity_provider_uses_exact_physics_position() {
        let mut world = World::new();
        let frame = world
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        world.register_component::<CellCoord>();
        world.register_component::<PrescribedSimulationPose>();
        world.init_resource::<ApiEntityRegistry>();
        let exact = DVec3::new(12.123_456_789, -1_900.987_654_321, -4.0);
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Position(exact),
                Rotation(bevy::math::Quat::IDENTITY),
                PhysicsPoseSeeded,
                Transform::from_translation(exact.as_vec3()),
                ChildOf(frame),
            ))
            .id();
        world
            .resource_mut::<ApiEntityRegistry>()
            .assign(body, lunco_core::GlobalEntityId::from_raw(42));
        world.init_resource::<SimulationPoseReadCache>();

        let data = NearestProvider
            .execute(&world, &api_value!({ "point": [12.0, -1901.0, -4.0] }))
            .expect("nearest query succeeds")
            .expect("nearest query returns data");
        let point = data.get("point").expect("query point");
        assert_eq!(point, &api_value!([exact.x, exact.y, exact.z]));
    }

    #[test]
    fn nearest_tie_break_is_stable_across_candidate_orders() {
        let candidates = [(42, 3.0), (9, 3.0), (21, 2.0)];
        let winner = |ordered: &[(u64, f64)]| {
            ordered
                .iter()
                .copied()
                .reduce(|current, candidate| {
                    if nearest_candidate_precedes(candidate.0, candidate.1, current.0, current.1) {
                        candidate
                    } else {
                        current
                    }
                })
                .expect("candidate list is non-empty")
        };

        assert_eq!(winner(&candidates), (21, 2.0));
        assert_eq!(
            winner(&candidates.iter().rev().copied().collect::<Vec<_>>()),
            (21, 2.0)
        );
        assert_eq!(
            winner(&[(42, 3.0), (9, 3.0)]),
            (9, 3.0),
            "equal-distance candidates resolve to the lower stable identity"
        );
    }
}
