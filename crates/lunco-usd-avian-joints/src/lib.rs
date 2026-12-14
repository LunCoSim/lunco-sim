//! Generic Avian joint admission and lifecycle.
//!
//! This package owns the native constraint boundary shared by authored USD
//! joints and synthesized mechanisms. A caller supplies bodies and a typed
//! joint plan; the package filters the pair immediately, seats and constructs a
//! disabled definition from validated initial poses, and activates the constraint
//! only after Avian has created the corresponding solver nodes.
//! The USD projector remains responsible for reading and validating authored
//! relationships, frames, limits, and drives.

use avian3d::dynamics::joints::joint_graph::JointGraph;
use avian3d::dynamics::solver::islands::PhysicsIslands;
use avian3d::physics_transform::{Position, Rotation};
use avian3d::prelude::*;
#[cfg(test)]
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::schedule::common_conditions::any_with_component;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_usd_avian_contracts::{InitialPhysicsVelocity, PendingJointAdmission, PendingUsdJoint};
use lunco_usd_avian_filters::filtered_pairs as collision_filters;
use lunco_usd_bevy_scene::{
    UsdPrimPath, UsdSceneAwaitingStage, UsdSceneProjectionQueued, UsdSceneRoot, scene_root_ancestor,
};

const JOINT_SEAT_EPS: f64 = 1.0e-3;
const JOINT_SEAT_ANGLE_EPS: f64 = 1.0e-3;
const JOINT_SEAT_ERROR_THRESHOLD: f64 = 0.1;

/// Retire native definitions and parked admission plans without despawning
/// their owning entities. Avian's hooks own graph removal and island updates;
/// the collision-pair owner retires its suppression lease at this boundary.
pub fn retire_native_joints(world: &mut World, entities: &[Entity]) -> Result<(), String> {
    // Validate native component identities before changing any graph edge.
    let definitions = entities
        .iter()
        .filter_map(|entity| {
            world
                .get::<avian3d::dynamics::joints::joint_graph::JointComponentId>(*entity)
                .map(|identity| {
                    identity.id().map(|id| (*entity, id)).ok_or_else(|| {
                        format!("native joint {entity:?} has no registered component identity")
                    })
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (entity, component_id) in definitions {
        world.entity_mut(entity).remove_by_id(component_id);
    }
    for entity in entities {
        if let Ok(mut joint) = world.get_entity_mut(*entity) {
            joint
                .remove::<PendingJoint<RevoluteJoint>>()
                .remove::<PendingJoint<PrismaticJoint>>()
                .remove::<PendingJoint<FixedJoint>>()
                .remove::<PendingJoint<SphericalJoint>>()
                .remove::<PendingJoint<DistanceJoint>>()
                .remove::<PendingJointAdmission>()
                .remove::<lunco_physics::PhysicsJointPrepared>()
                .remove::<lunco_physics::PhysicsJointPending>()
                .remove::<collision_filters::JointCollisionPair>();
        }
    }
    Ok(())
}

/// A constructed native constraint that has not yet become an ECS component.
///
/// The inner value is private so callers can only hand a plan to
/// [`attach_joint`]. This keeps collision filtering and solver-island
/// admission coupled to every supported construction path.
pub struct JointSpec<J: Component + Clone> {
    joint: J,
    seat: Option<JointSeat>,
}

impl<J: Component + Clone> JointSpec<J> {
    fn new(joint: J) -> Self {
        Self { joint, seat: None }
    }

    fn with_seat(mut self, seat: JointSeat) -> Self {
        self.seat = Some(seat);
        self
    }
}

/// A native joint definition awaiting validated initial body poses.
#[derive(Component, Clone, Debug)]
pub struct PendingJoint<J: Component + Clone> {
    /// Stable owner-supplied identity used to commit all ready constraints in a
    /// deterministic order before Avian's first solve.
    pub order_key: String,
    /// First jointed body.
    pub body0: Entity,
    /// Second jointed body.
    pub body1: Entity,
    /// Native constraint definition to publish after seating.
    pub joint: J,
    seat: Option<JointSeat>,
}

/// The schedule set that installs parked native constraints.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct JointAdmission;

/// Schedule boundary for producing typed pending-joint plans before admission.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct JointPreparation;

#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
struct JointPreparationCommit;

/// Whether every authored and native pending constraint has validated body poses.
#[derive(Resource, Default)]
struct JointPreparationBatch {
    ready: bool,
}

/// Whether the readiness scan can affect a joint admission decision.
///
/// The shared admission marker covers every native joint type; authored joints
/// waiting for resolution use `PendingUsdJoint`. When neither exists, there is
/// no candidate to admit, so per-update scene-projection and endpoint checks
/// can sleep until a candidate arrives.
fn joint_admission_work_pending(
    pending: Query<
        (),
        (
            Or<(With<PendingUsdJoint>, With<PendingJointAdmission>)>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
) -> bool {
    !pending.is_empty()
}

fn active_pending_joint_work<J: Component + Clone>(
    pending: Query<
        (),
        (
            With<PendingJoint<J>>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
) -> bool {
    !pending.is_empty()
}

/// Plugin that owns native joint admission and solver-safe detach.
pub struct JointAttachPlugin;

impl Plugin for JointAttachPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<JointPreparationBatch>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .configure_sets(Update, JointPreparation.before(JointAdmission))
            .add_observer(collision_filters::on_remove_joint_collision_pair);
        // Both boundaries are outside native physics execution. PreUpdate
        // services paused/preparation-time commands; FixedPreUpdate guarantees
        // that a request from one simulation tick is retired before the next,
        // including multiple fixed cycles within a single presentation frame.
        app.add_systems(
            PreUpdate,
            retire_requested_joints
                .run_if(any_with_component::<lunco_physics::PhysicsJointDetachRequested>),
        );
        app.add_systems(
            FixedPreUpdate,
            retire_requested_joints
                .run_if(any_with_component::<lunco_physics::PhysicsJointDetachRequested>),
        );
        app.add_systems(
            Update,
            synchronize_joint_preparation_batch
                .run_if(joint_admission_work_pending)
                .in_set(JointAdmission)
                .before(JointPreparationCommit),
        );
        app.add_systems(
            Update,
            activate_prepared_joints
                .run_if(any_with_component::<lunco_physics::PhysicsJointPrepared>)
                .in_set(JointAdmission)
                .after(JointPreparationCommit),
        );
        app.add_systems(
            Update,
            (
                prepare_pending_joints::<RevoluteJoint>
                    .run_if(active_pending_joint_work::<RevoluteJoint>),
                prepare_pending_joints::<PrismaticJoint>
                    .run_if(active_pending_joint_work::<PrismaticJoint>),
                prepare_pending_joints::<FixedJoint>
                    .run_if(active_pending_joint_work::<FixedJoint>),
                prepare_pending_joints::<SphericalJoint>
                    .run_if(active_pending_joint_work::<SphericalJoint>),
                prepare_pending_joints::<DistanceJoint>
                    .run_if(active_pending_joint_work::<DistanceJoint>),
            )
                .in_set(JointPreparationCommit)
                .in_set(JointAdmission),
        );
    }
}

/// Put a native joint behind the common collision-filter and admission gate.
pub fn attach_joint<J: Component + Clone>(
    commands: &mut Commands,
    joint_entity: Entity,
    order_key: String,
    body0: Entity,
    body1: Entity,
    joint: JointSpec<J>,
) {
    if body0 == body1 {
        commands.queue(move |world: &mut World| {
            world
                .resource_mut::<lunco_physics::PhysicsHolds>()
                .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
            world.resource_mut::<lunco_core::RuntimeFaults>().raise(
                "physics-joint-endpoints-invalid",
                Some(joint_entity),
                order_key,
                "joint endpoints resolve to the same body",
            );
        });
        return;
    }
    let JointSpec { joint, seat } = joint;
    collision_filters::filter_pair(commands, joint_entity, body0, body1);
    commands.entity(joint_entity).try_insert((
        collision_filters::JointCollisionPair { body0, body1 },
        PendingJoint {
            order_key,
            body0,
            body1,
            joint,
            seat,
        },
        PendingJointAdmission { body0, body1 },
        lunco_physics::PhysicsJointLink { body0, body1 },
        lunco_physics::PhysicsJointPending,
    ));
}

/// Seat and publish native joint definitions from validated initial body poses.
/// Solver activation stays disabled until both endpoint graphs are admitted.
fn prepare_pending_joints<J: Component + Clone>(
    pending: Query<(Entity, &PendingJoint<J>), Without<lunco_physics::PhysicsObjectPaused>>,
    disabled: Query<(), With<JointDisabled>>,
    batch: Res<JointPreparationBatch>,
    mut q_pose: Query<(&mut Position, &mut Rotation)>,
    mut q_vel: Query<(&mut LinearVelocity, &mut AngularVelocity)>,
    q_initial_velocity: Query<&InitialPhysicsVelocity>,
    q_mobility: Query<(
        &RigidBody,
        Option<&lunco_core::Mobility>,
        Has<lunco_usd_avian_contracts::ShouldBeDynamic>,
    )>,
    mut commands: Commands,
) {
    if !batch.ready {
        return;
    }
    let mut pending = pending.iter().collect::<Vec<_>>();
    pending.sort_by(|left, right| left.1.order_key.cmp(&right.1.order_key));
    for (entity, p) in pending {
        if let Some(seat) = p.seat {
            if let Err(detail) = seat_joint_bodies(
                &p.order_key,
                p.body0,
                p.body1,
                seat,
                &mut q_pose,
                &mut q_vel,
                &q_initial_velocity,
                &q_mobility,
                &mut commands,
            ) {
                let detail = format!("joint {}: {detail}", p.order_key);
                let path = p.order_key.clone();
                commands.entity(entity).try_remove::<PendingJoint<J>>();
                commands.queue(move |world: &mut World| {
                    world
                        .resource_mut::<lunco_physics::PhysicsHolds>()
                        .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                    world.resource_mut::<lunco_core::RuntimeFaults>().raise(
                        "physics-joint-seating-invalid",
                        Some(entity),
                        path,
                        detail.clone(),
                    );
                    world.trigger(lunco_core::RuntimeError {
                        name: "physics-joint-seating-invalid".into(),
                        message: detail,
                    });
                });
                continue;
            }
        }
        let both_static = [p.body0, p.body1].iter().all(|body| {
            q_mobility
                .get(*body)
                .is_ok_and(|(mode, _, _)| mode.is_static())
        });
        let release_disabled = !disabled.contains(entity) && !both_static;
        let mut joint = commands.entity(entity);
        joint.try_insert(JointDisabled);
        joint
            .try_insert((
                p.joint.clone(),
                lunco_physics::PhysicsJointPrepared {
                    activate: release_disabled,
                },
                JointCollisionDisabled,
                lunco_physics::PhysicsOrderKey(p.order_key.clone()),
            ))
            .try_remove::<PendingJoint<J>>();
    }
}

fn pending_joint_has_initial_pose<J: Component + Clone>(
    pending: &PendingJoint<J>,
    admitted: &Query<(), With<avian3d::dynamics::solver::islands::BodyIslandNode>>,
    bodies: &Query<&RigidBody>,
    prepared_poses: &Query<(), PreparedInitialPose>,
) -> bool {
    let body_ready = |entity| {
        admitted.contains(entity)
            || bodies.get(entity).is_ok_and(|body| body.is_static())
            || prepared_poses.contains(entity)
    };
    body_ready(pending.body0) && body_ready(pending.body1)
}

type PreparedInitialPose = (
    With<lunco_physics::PhysicsPoseSeeded>,
    With<Position>,
    With<Rotation>,
    Without<lunco_physics::PhysicsInitializationPending>,
    Without<lunco_physics::PhysicsInitializationInvalid>,
);

/// Activate the prepared constraints only after endpoint solver nodes exist.
/// Initialization can read the seated native definition during this hold.
fn activate_prepared_joints(
    pending: Query<
        (
            Entity,
            &PendingJointAdmission,
            &lunco_physics::PhysicsJointPrepared,
            &lunco_physics::PhysicsOrderKey,
        ),
        Without<lunco_physics::PhysicsObjectPaused>,
    >,
    admitted: Query<(), With<avian3d::dynamics::solver::islands::BodyIslandNode>>,
    bodies: Query<&RigidBody>,
    mut commands: Commands,
) {
    let mut candidates = pending.iter().collect::<Vec<_>>();
    candidates.sort_by(|(_, _, _, a), (_, _, _, b)| a.0.cmp(&b.0));
    for (entity, endpoints, activation, _) in candidates {
        let ready =
            |body| admitted.contains(body) || bodies.get(body).is_ok_and(|value| value.is_static());
        if !ready(endpoints.body0) || !ready(endpoints.body1) {
            continue;
        }
        let both_static = [endpoints.body0, endpoints.body1]
            .iter()
            .all(|body| bodies.get(*body).is_ok_and(RigidBody::is_static));
        if !both_static
            && !admitted.contains(endpoints.body0)
            && !admitted.contains(endpoints.body1)
        {
            continue;
        }
        let mut joint = commands.entity(entity);
        if activation.activate {
            joint.try_remove::<JointDisabled>();
        }
        joint
            .try_remove::<lunco_physics::PhysicsJointPrepared>()
            .try_remove::<PendingJointAdmission>()
            .try_remove::<lunco_physics::PhysicsJointPending>();
    }
}

/// Keep native constraints out of Avian until the authored resolver has
/// exposed every joint and every currently pending native endpoint is admitted.
/// This closes the whole solver batch before any joint component enters an
/// archetype, so asynchronous stage readiness cannot choose row order.
fn synchronize_joint_preparation_batch(
    unresolved_usd: Query<
        (),
        (
            With<PendingUsdJoint>,
            Without<lunco_physics::PhysicsJointDetachRequested>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    fixed: Query<
        &PendingJoint<FixedJoint>,
        (
            Without<lunco_physics::PhysicsJointDetachRequested>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    revolute: Query<
        &PendingJoint<RevoluteJoint>,
        (
            Without<lunco_physics::PhysicsJointDetachRequested>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    spherical: Query<
        &PendingJoint<SphericalJoint>,
        (
            Without<lunco_physics::PhysicsJointDetachRequested>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    prismatic: Query<
        &PendingJoint<PrismaticJoint>,
        (
            Without<lunco_physics::PhysicsJointDetachRequested>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    distance: Query<
        &PendingJoint<DistanceJoint>,
        (
            Without<lunco_physics::PhysicsJointDetachRequested>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    admitted: Query<(), With<avian3d::dynamics::solver::islands::BodyIslandNode>>,
    bodies: Query<&RigidBody>,
    prepared_poses: Query<(), PreparedInitialPose>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    primary_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    projection_pending: Query<
        Entity,
        Or<(With<UsdSceneAwaitingStage>, With<UsdSceneProjectionQueued>)>,
    >,
    scene_roots: Query<(), With<UsdSceneRoot>>,
    parents: Query<&ChildOf>,
    entities: lunco_usd_bevy_scene::SceneMembers,
    mut batch: ResMut<JointPreparationBatch>,
) {
    let primary_projection_pending = mount
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
        .is_some_and(|root| {
            if primary_roots.get(root).is_err() {
                return true;
            }
            projection_pending.iter().any(|entity| {
                scene_root_ancestor(entity, &scene_roots, &parents, &entities)
                    .is_ok_and(|ancestor| ancestor == Some(root))
            })
        });

    batch.ready = !primary_projection_pending
        && unresolved_usd.is_empty()
        && fixed.iter().all(|pending| {
            pending_joint_has_initial_pose(pending, &admitted, &bodies, &prepared_poses)
        })
        && revolute.iter().all(|pending| {
            pending_joint_has_initial_pose(pending, &admitted, &bodies, &prepared_poses)
        })
        && spherical.iter().all(|pending| {
            pending_joint_has_initial_pose(pending, &admitted, &bodies, &prepared_poses)
        })
        && prismatic.iter().all(|pending| {
            pending_joint_has_initial_pose(pending, &admitted, &bodies, &prepared_poses)
        })
        && distance.iter().all(|pending| {
            pending_joint_has_initial_pose(pending, &admitted, &bodies, &prepared_poses)
        });
}

/// Retire a requested joint before removing its native components and entity.
fn retire_requested_joints(world: &mut World) {
    let requested: Vec<Entity> = {
        let mut query =
            world.query_filtered::<Entity, With<lunco_physics::PhysicsJointDetachRequested>>();
        query.iter(world).collect()
    };
    if requested.is_empty() {
        return;
    }

    if world.get_resource::<PhysicsIslands>().is_none()
        || world.get_resource::<JointGraph>().is_none()
        || world.get_resource::<ContactGraph>().is_none()
    {
        error!(
            "DETACH_JOINT blocked: Avian physics resources are not installed; add PhysicsPlugins before JointAttachPlugin"
        );
        return;
    }

    if let Err(error) = retire_native_joints(world, &requested) {
        world
            .get_resource_or_insert_with(lunco_core::RuntimeFaults::default)
            .raise(
                "physics-joint-retirement-invalid",
                requested.first().copied(),
                "joint retirement",
                error.clone(),
            );
        world
            .get_resource_or_insert_with(lunco_physics::PhysicsHolds::default)
            .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
        error!("joint detach blocked: {error}");
        return;
    }

    for entity in requested {
        let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
            continue;
        };
        entity_mut.remove::<lunco_physics::PhysicsJointDetachRequested>();
        entity_mut.despawn();
        info!(
            "DETACH_JOINT: retired solver edge and despawned {:?}",
            entity
        );
    }
}

/// A plain weld between two bodies at their origins.
pub fn fixed_joint(body0: Entity, body1: Entity) -> JointSpec<FixedJoint> {
    JointSpec::new(FixedJoint::new(body0, body1))
}

/// Attach a USD-authored fixed joint after its body endpoints have resolved.
pub fn attach_fixed_joint(
    commands: &mut Commands,
    joint_entity: Entity,
    order_key: String,
    body0: Entity,
    body1: Entity,
    local_pos0: DVec3,
    local_pos1: DVec3,
    local_rot0: DQuat,
    local_rot1: DQuat,
) {
    let joint = FixedJoint::new(body0, body1)
        .with_local_anchor1(local_pos0.as_vec3())
        .with_local_anchor2(local_pos1.as_vec3())
        .with_local_basis1(local_rot0.as_quat())
        .with_local_basis2(local_rot1.as_quat());
    attach_joint(
        commands,
        joint_entity,
        order_key,
        body0,
        body1,
        JointSpec::new(joint).with_seat(JointSeat::new(
            JointSeatKind::Fixed,
            local_pos0,
            local_pos1,
            local_rot0,
            local_rot1,
            DVec3::ZERO,
        )),
    );
}

/// Attach a USD-authored prismatic joint after its body endpoints resolve.
pub fn attach_prismatic_joint(
    commands: &mut Commands,
    joint_entity: Entity,
    order_key: String,
    body0: Entity,
    body1: Entity,
    local_pos0: DVec3,
    local_pos1: DVec3,
    local_rot0: DQuat,
    local_rot1: DQuat,
    axis: DVec3,
    lower: f64,
    upper: f64,
    motor: Option<LinearMotor>,
) {
    let mut joint = PrismaticJoint::new(body0, body1)
        .with_local_anchor1(local_pos0.as_vec3())
        .with_local_anchor2(local_pos1.as_vec3())
        .with_local_basis1(local_rot0.as_quat())
        .with_local_basis2(local_rot1.as_quat())
        .with_slider_axis(axis.as_vec3())
        .with_limits(lower as f32, upper as f32);
    if let Some(motor) = motor {
        joint.motor = motor;
    }
    attach_joint(
        commands,
        joint_entity,
        order_key,
        body0,
        body1,
        JointSpec::new(joint).with_seat(
            JointSeat::new(
                JointSeatKind::Prismatic,
                local_pos0,
                local_pos1,
                local_rot0,
                local_rot1,
                axis,
            )
            .with_limits(lower, upper),
        ),
    );
}

/// Attach a USD-authored revolute joint after its body endpoints resolve.
pub fn attach_revolute_joint(
    commands: &mut Commands,
    joint_entity: Entity,
    order_key: String,
    body0: Entity,
    body1: Entity,
    local_pos0: DVec3,
    local_pos1: DVec3,
    local_rot0: DQuat,
    local_rot1: DQuat,
    axis: DVec3,
    lower: f64,
    upper: f64,
    motor: Option<AngularMotor>,
    armature: f32,
) {
    let mut joint = RevoluteJoint::new(body0, body1)
        .with_local_anchor1(local_pos0.as_vec3())
        .with_local_anchor2(local_pos1.as_vec3())
        .with_local_basis1(local_rot0.as_quat())
        .with_local_basis2(local_rot1.as_quat())
        .with_hinge_axis(axis.as_vec3())
        .with_angle_limits(lower as f32, upper as f32)
        .with_armature(armature);
    if let Some(motor) = motor {
        joint.motor = motor;
    }
    attach_joint(
        commands,
        joint_entity,
        order_key,
        body0,
        body1,
        JointSpec::new(joint).with_seat(JointSeat::new(
            JointSeatKind::Revolute,
            local_pos0,
            local_pos1,
            local_rot0,
            local_rot1,
            axis,
        )),
    );
}

/// Attach a USD-authored spherical joint after its body endpoints resolve.
pub fn attach_spherical_joint(
    commands: &mut Commands,
    joint_entity: Entity,
    order_key: String,
    body0: Entity,
    body1: Entity,
    local_pos0: DVec3,
    local_pos1: DVec3,
    local_rot0: DQuat,
    local_rot1: DQuat,
    axis: DVec3,
    swing_limit: Option<(f64, f64)>,
    twist_lower: f64,
    twist_upper: f64,
) {
    let mut joint = SphericalJoint::new(body0, body1)
        .with_local_anchor1(local_pos0.as_vec3())
        .with_local_anchor2(local_pos1.as_vec3())
        .with_local_basis1(local_rot0.as_quat())
        .with_local_basis2(local_rot1.as_quat())
        .with_twist_axis(axis.as_vec3());
    if let Some((a0, a1)) = swing_limit {
        let s = a0.abs().max(a1.abs());
        joint = joint.with_swing_limits(-s as f32, s as f32);
    }
    if twist_lower.is_finite() && twist_upper.is_finite() {
        joint = joint.with_twist_limits(twist_lower as f32, twist_upper as f32);
    }
    attach_joint(
        commands,
        joint_entity,
        order_key,
        body0,
        body1,
        JointSpec::new(joint).with_seat(JointSeat::new(
            JointSeatKind::Spherical,
            local_pos0,
            local_pos1,
            local_rot0,
            local_rot1,
            axis,
        )),
    );
}

/// Attach a USD-authored distance joint after its body endpoints resolve.
pub fn attach_distance_joint(
    commands: &mut Commands,
    joint_entity: Entity,
    order_key: String,
    body0: Entity,
    body1: Entity,
    local_pos0: DVec3,
    local_pos1: DVec3,
    lower: f64,
    upper: f64,
) {
    let min = if lower.is_finite() {
        lower.max(0.0)
    } else {
        0.0
    };
    let max = if upper.is_finite() && upper >= 0.0 {
        upper.max(min)
    } else {
        f64::INFINITY
    };
    let joint = DistanceJoint::new(body0, body1)
        .with_local_anchor1(local_pos0.as_vec3())
        .with_local_anchor2(local_pos1.as_vec3())
        .with_limits(min as f32, max as f32);
    attach_joint(
        commands,
        joint_entity,
        order_key,
        body0,
        body1,
        JointSpec::new(joint).with_seat(
            JointSeat::new(
                JointSeatKind::Distance,
                local_pos0,
                local_pos1,
                DQuat::IDENTITY,
                DQuat::IDENTITY,
                DVec3::ZERO,
            )
            .with_limits(min, max),
        ),
    );
}

#[derive(Clone, Copy, Debug)]
enum JointSeatKind {
    Fixed,
    Prismatic,
    Revolute,
    Spherical,
    Distance,
}

#[derive(Clone, Copy, Debug)]
struct JointSeat {
    local_pos0: DVec3,
    local_pos1: DVec3,
    local_rot0: DQuat,
    local_rot1: DQuat,
    axis: DVec3,
    kind: JointSeatKind,
    limits: Option<(f64, f64)>,
}

impl JointSeat {
    fn new(
        kind: JointSeatKind,
        local_pos0: DVec3,
        local_pos1: DVec3,
        local_rot0: DQuat,
        local_rot1: DQuat,
        axis: DVec3,
    ) -> Self {
        Self {
            local_pos0,
            local_pos1,
            local_rot0,
            local_rot1,
            axis,
            kind,
            limits: None,
        }
    }

    fn with_limits(mut self, lower: f64, upper: f64) -> Self {
        self.limits = Some((lower, upper));
        self
    }

    fn reversed(self) -> Self {
        Self {
            local_pos0: self.local_pos1,
            local_pos1: self.local_pos0,
            local_rot0: self.local_rot1,
            local_rot1: self.local_rot0,
            limits: self.limits.map(|(lower, upper)| {
                if matches!(self.kind, JointSeatKind::Prismatic) {
                    (-upper, -lower)
                } else {
                    (lower, upper)
                }
            }),
            ..self
        }
    }
}

fn seated_body1_velocity(
    body0_position: DVec3,
    body1_position: DVec3,
    anchor_world: DVec3,
    body0_linear: DVec3,
    body0_angular: DVec3,
    body1_linear: DVec3,
    body1_angular: DVec3,
    free_linear_axis_world: Option<DVec3>,
    free_angular_axes_world: Option<(DVec3, DVec3)>,
    all_angular_free: bool,
    preserve_free_rates: bool,
) -> (DVec3, DVec3) {
    let body0_anchor_offset = anchor_world - body0_position;
    let body1_anchor_offset = anchor_world - body1_position;
    let body0_anchor_velocity = body0_linear + body0_angular.cross(body0_anchor_offset);
    let free_linear_rate = free_linear_axis_world
        .filter(|_| preserve_free_rates)
        .map(|axis| {
            let body1_anchor_velocity = body1_linear + body1_angular.cross(body1_anchor_offset);
            (body1_anchor_velocity - body0_anchor_velocity).dot(axis)
        })
        .unwrap_or(0.0);
    let target_angular = if !preserve_free_rates {
        body0_angular
    } else if all_angular_free {
        body1_angular
    } else if let Some((reference_axis, moving_axis)) = free_angular_axes_world {
        body0_angular + reference_axis * (body1_angular - body0_angular).dot(moving_axis)
    } else {
        body0_angular
    };
    let target_anchor_velocity = free_linear_axis_world
        .map(|axis| body0_anchor_velocity + axis * free_linear_rate)
        .unwrap_or(body0_anchor_velocity);
    let target_linear = target_anchor_velocity - target_angular.cross(body1_anchor_offset);
    (target_linear, target_angular)
}

fn seat_joint_bodies(
    joint_path: &str,
    body0: Entity,
    body1: Entity,
    seat: JointSeat,
    q_pose: &mut Query<(&mut Position, &mut Rotation)>,
    q_vel: &mut Query<(&mut LinearVelocity, &mut AngularVelocity)>,
    q_initial_velocity: &Query<&InitialPhysicsVelocity>,
    q_mobility: &Query<(
        &RigidBody,
        Option<&lunco_core::Mobility>,
        Has<lunco_usd_avian_contracts::ShouldBeDynamic>,
    )>,
    commands: &mut Commands,
) -> Result<(), String> {
    let movable = |body| -> Result<bool, String> {
        let (native, declared, _) = q_mobility
            .get(body)
            .map_err(|_| format!("endpoint {body:?} has no rigid-body mobility"))?;
        Ok(declared.map_or_else(
            || native.is_dynamic(),
            |mode| matches!(mode, lunco_core::Mobility::Dynamic),
        ))
    };
    let movable0 = movable(body0)?;
    let movable1 = movable(body1)?;
    // Keep the reference endpoint prescribed. Reversing a slider also reverses
    // its signed coordinate and bounds, while radial distance is symmetric.
    let (body0, body1, seat) = if !movable1 && movable0 {
        (body1, body0, seat.reversed())
    } else {
        (body0, body1, seat)
    };
    let can_seat = movable0 || movable1;
    let pose = |body| {
        q_pose
            .get(body)
            .map(|(position, rotation)| (position.0, rotation.0.as_dquat()))
            .map_err(|_| format!("endpoint {body:?} has no prepared native pose"))
    };
    let (p0, r0) = pose(body0)?;
    let (p1, r1) = pose(body1)?;
    if !p0.is_finite() || !p1.is_finite() || !r0.is_finite() || !r1.is_finite() {
        return Err("endpoint poses must be finite".into());
    }

    let locks_rotation = matches!(seat.kind, JointSeatKind::Fixed | JointSeatKind::Prismatic);
    let joint_axis_world = (r0 * seat.local_rot0 * seat.axis).normalize_or_zero();
    let moving_axis_world = (r1 * seat.local_rot1 * seat.axis).normalize_or_zero();
    let (r1_target, angle) = match seat.kind {
        JointSeatKind::Fixed | JointSeatKind::Prismatic => {
            let target = r0 * seat.local_rot0 * seat.local_rot1.inverse();
            (target, r1.angle_between(target))
        }
        JointSeatKind::Revolute => {
            if joint_axis_world == DVec3::ZERO || moving_axis_world == DVec3::ZERO {
                return Err("revolute hinge-axis frames require finite nonzero axes".into());
            }
            let swing = DQuat::from_rotation_arc(moving_axis_world, joint_axis_world);
            (
                swing * r1,
                moving_axis_world.angle_between(joint_axis_world),
            )
        }
        _ => (r1, 0.0),
    };
    // Equivalent quaternion signs must give Avian the same locked-frame feedback.
    let opposite_hemisphere = locks_rotation && r1.dot(r1_target) < 0.0;
    let r1_seated = if angle > JOINT_SEAT_ANGLE_EPS {
        r1_target
    } else if can_seat && opposite_hemisphere {
        -r1
    } else {
        r1
    };
    let anchor0_world = p0 + r0 * seat.local_pos0;
    let anchor1_world = p1 + r1_seated * seat.local_pos1;
    let separation = anchor1_world - anchor0_world;
    let target_separation = match seat.kind {
        JointSeatKind::Prismatic => {
            if joint_axis_world == DVec3::ZERO {
                return Err("prismatic axis must be finite and nonzero".into());
            }
            let (lower, upper) = seat
                .limits
                .ok_or("prismatic seating has no travel bounds")?;
            joint_axis_world * separation.dot(joint_axis_world).clamp(lower, upper)
        }
        JointSeatKind::Distance => {
            let (lower, upper) = seat.limits.ok_or("distance seating has no radial bounds")?;
            let distance = separation.length();
            let target = distance.clamp(lower, upper);
            if distance == 0.0 && target > 0.0 {
                return Err(format!(
                    "coincident distance anchors cannot establish the required minimum separation {lower} m"
                ));
            }
            if distance == 0.0 {
                DVec3::ZERO
            } else {
                separation * (target / distance)
            }
        }
        _ => DVec3::ZERO,
    };
    let delta = target_separation - separation;
    let p1_seated = p1 + delta;
    let seat_pos = delta.length() > JOINT_SEAT_EPS;
    let seat_rot = angle > JOINT_SEAT_ANGLE_EPS || (can_seat && opposite_hemisphere);
    if !can_seat {
        if seat_pos || angle > JOINT_SEAT_ANGLE_EPS {
            let angular_constraint = if matches!(seat.kind, JointSeatKind::Revolute) {
                "hinge-axis alignment"
            } else {
                "locked-frame orientation"
            };
            return Err(format!(
                "prescribed endpoints {body0:?} and {body1:?} violate {:?} constraints by {} m; {angular_constraint} error={angle} rad; static and kinematic poses cannot be seated",
                seat.kind,
                delta.length()
            ));
        }
        return Ok(());
    }
    if !p1_seated.is_finite() || !r1_seated.as_quat().is_finite() {
        return Err("seated endpoint pose exceeds the finite native range".into());
    }

    let seats_anchor_velocity = !matches!(seat.kind, JointSeatKind::Distance);
    let velocity = if seats_anchor_velocity {
        let initial0 = q_initial_velocity.get(body0).ok().copied();
        let initial1 = q_initial_velocity.get(body1).ok().copied();
        let read_velocity = |body, initial: Option<InitialPhysicsVelocity>| {
            q_vel
                .get(body)
                .map(|(linear, angular)| {
                    (
                        initial
                            .and_then(|v| v.linear)
                            .unwrap_or(linear.0.as_dvec3()),
                        initial
                            .and_then(|v| v.angular)
                            .unwrap_or(angular.0.as_dvec3()),
                    )
                })
                .map_err(|_| format!("endpoint {body:?} has no prepared native velocity"))
        };
        let (lin0, ang0) = read_velocity(body0, initial0)?;
        let (lin1, ang1) = read_velocity(body1, initial1)?;
        let already_dynamic = q_mobility
            .get(body1)
            .is_ok_and(|(body, _, _)| body.is_dynamic());
        let preserve_free_rates =
            already_dynamic || initial1.is_some_and(|v| v.linear.is_some() || v.angular.is_some());
        // A slider's anchors can be separated along its free axis. The moving
        // reference frame carries that separation with its angular velocity.
        let moving_anchor = p1_seated + r1_seated * seat.local_pos1;
        let (target_lin, target_ang) = seated_body1_velocity(
            p0,
            p1_seated,
            moving_anchor,
            lin0,
            ang0,
            lin1,
            ang1,
            matches!(seat.kind, JointSeatKind::Prismatic).then_some(joint_axis_world),
            matches!(seat.kind, JointSeatKind::Revolute)
                .then_some((joint_axis_world, moving_axis_world)),
            matches!(seat.kind, JointSeatKind::Spherical),
            preserve_free_rates,
        );
        if !lunco_physics::avian_backend_vector_is_valid(target_lin)
            || !lunco_physics::avian_backend_vector_is_valid(target_ang)
        {
            return Err(
                "constraint-compatible endpoint velocity exceeds the finite native range".into(),
            );
        }
        Some((
            target_lin,
            target_ang,
            lin1,
            ang1,
            q_mobility.get(body1).is_ok_and(|(_, _, pending)| pending),
        ))
    } else {
        None
    };

    // Publish only after the full pose and velocity candidate is valid.
    if seat_pos || seat_rot {
        let detail = format!(
            "joint {joint_path} seats dynamic endpoint {body1:?}: constrained error {} m / {angle} rad",
            delta.length()
        );
        if delta.length().max(angle) > JOINT_SEAT_ERROR_THRESHOLD {
            warn!("{detail}");
        }
        let (mut position, mut rotation) = q_pose
            .get_mut(body1)
            .map_err(|_| "moving endpoint pose disappeared".to_owned())?;
        if seat_rot {
            rotation.0 = r1_seated.as_quat();
        }
        if seat_pos {
            position.0 = p1_seated;
        }
    }
    if let Some((target_lin, target_ang, lin1, ang1, initial_admission)) = velocity {
        if (lin1 - target_lin).length() > JOINT_SEAT_EPS
            || (ang1 - target_ang).length() > JOINT_SEAT_ANGLE_EPS
        {
            let (mut linear, mut angular) = q_vel
                .get_mut(body1)
                .map_err(|_| "moving endpoint velocity disappeared".to_owned())?;
            linear.0 = target_lin.as_vec3();
            angular.0 = target_ang.as_vec3();
        }
        if initial_admission {
            commands.entity(body1).try_insert(InitialPhysicsVelocity {
                linear: Some(target_lin),
                angular: Some(target_ang),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod native_retirement_tests {
    use super::*;

    #[test]
    fn definition_retirement_cancels_parked_admission_without_despawning_owners() {
        let mut world = World::new();
        let first = world.spawn_empty().id();
        let second = world.spawn_empty().id();
        let entity = world
            .spawn((
                PendingJoint {
                    order_key: "inline/parked-joint".to_owned(),
                    body0: first,
                    body1: second,
                    joint: RevoluteJoint::new(first, second),
                    seat: None,
                },
                PendingJointAdmission {
                    body0: first,
                    body1: second,
                },
                lunco_physics::PhysicsJointPending,
                lunco_physics::PhysicsJointPrepared { activate: true },
                collision_filters::JointCollisionPair {
                    body0: first,
                    body1: second,
                },
            ))
            .id();
        retire_native_joints(&mut world, &[entity]).unwrap();
        assert!(world.get_entity(entity).is_ok());
        assert!(world.get_entity(first).is_ok() && world.get_entity(second).is_ok());
        assert!(world.get::<PendingJoint<RevoluteJoint>>(entity).is_none());
        assert!(world.get::<PendingJointAdmission>(entity).is_none());
        assert!(
            world
                .get::<lunco_physics::PhysicsJointPrepared>(entity)
                .is_none()
        );
        assert!(
            world
                .get::<lunco_physics::PhysicsJointPending>(entity)
                .is_none()
        );
        assert!(
            world
                .get::<collision_filters::JointCollisionPair>(entity)
                .is_none()
        );
    }

    #[test]
    fn disabled_joint_retirement_never_readmits_a_retired_constraint() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .add_message::<AssetEvent<Mesh>>();
        app.add_plugins((MinimalPlugins, PhysicsPlugins::default()));
        app.finish();
        app.cleanup();
        let first = app
            .world_mut()
            .spawn((RigidBody::Dynamic, RigidBodyDisabled))
            .id();
        let second = app
            .world_mut()
            .spawn((RigidBody::Dynamic, RigidBodyDisabled))
            .id();
        for mode in 0..3 {
            let mut entity = app.world_mut().spawn_empty();
            match mode {
                0 => {
                    entity.insert((RevoluteJoint::new(first, second), JointDisabled));
                }
                1 => {
                    entity.insert((RevoluteJoint::new(first, second), Disabled));
                }
                _ => {
                    entity.insert((RevoluteJoint::new(first, second), JointDisabled, Disabled));
                }
            }
            let joint = entity.id();
            let disabled = app.world().get::<JointDisabled>(joint).is_some();
            assert!(app.world().resource::<JointGraph>().get(joint).is_none());
            app.world_mut().flush();
            retire_native_joints(app.world_mut(), &[joint]).unwrap();
            assert!(app.world().get::<RevoluteJoint>(joint).is_none());
            assert_eq!(app.world().get::<JointDisabled>(joint).is_some(), disabled);
            app.world_mut().despawn(joint);
            app.world_mut().flush();
            assert!(app.world().resource::<JointGraph>().get(joint).is_none());
        }
        let first = app.world_mut().spawn(RigidBody::Dynamic).id();
        let second = app.world_mut().spawn(RigidBody::Dynamic).id();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_secs_f64(1.0 / 60.0),
        ));
        app.update();
        app.update();
        let joint = app
            .world_mut()
            .spawn(RevoluteJoint::new(first, second))
            .id();
        app.world_mut().flush();
        assert!(app.world().resource::<JointGraph>().get(joint).is_some());
        let invalid = app
            .world_mut()
            .spawn(avian3d::dynamics::joints::joint_graph::JointComponentId::new())
            .id();
        assert!(retire_native_joints(app.world_mut(), &[joint, invalid]).is_err());
        assert!(app.world().get::<RevoluteJoint>(joint).is_some());
        assert!(app.world().resource::<JointGraph>().get(joint).is_some());
        retire_native_joints(app.world_mut(), &[joint]).unwrap();
        assert!(app.world().get::<RevoluteJoint>(joint).is_none());
        assert!(app.world().resource::<JointGraph>().get(joint).is_none());
    }
}

#[cfg(test)]
mod joint_pose_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn equivalent_locked_body_quaternions_prepare_the_same_native_feedback() {
        let target = DQuat::from_rotation_y(-135.0_f64.to_radians());
        let basis = DQuat::from_rotation_x(0.4);
        // A tiny perturbation below seating tolerance must survive unchanged
        // for both quaternion signs, while native feedback has the same sign.
        let authored = DQuat::from_rotation_y(1.0e-8) * target;
        let authored_native = authored.as_quat();
        let mut results = Vec::new();
        for kind in [JointSeatKind::Fixed, JointSeatKind::Prismatic] {
            for sign in [1.0, -1.0] {
                let mut world = World::new();
                let parent = world
                    .spawn((
                        RigidBody::Static,
                        Position(DVec3::ZERO),
                        Rotation::IDENTITY,
                        LinearVelocity::ZERO,
                        AngularVelocity::ZERO,
                    ))
                    .id();
                let child = world
                    .spawn((
                        RigidBody::Dynamic,
                        Position(DVec3::ZERO),
                        Rotation(authored_native * sign),
                        LinearVelocity::ZERO,
                        AngularVelocity::ZERO,
                    ))
                    .id();
                let seat = JointSeat::new(
                    kind,
                    DVec3::ZERO,
                    DVec3::ZERO,
                    target * basis,
                    basis,
                    DVec3::Y,
                )
                .with_limits(f64::NEG_INFINITY, f64::INFINITY);
                world
                    .run_system_once(
                        move |mut poses: Query<(&mut Position, &mut Rotation)>,
                              mut velocities: Query<(
                            &mut LinearVelocity,
                            &mut AngularVelocity,
                        )>,
                              initial_velocity: Query<&InitialPhysicsVelocity>,
                              mobility: Query<(
                            &RigidBody,
                            Option<&lunco_core::Mobility>,
                            Has<lunco_usd_avian_contracts::ShouldBeDynamic>,
                        )>,
                              mut commands: Commands| {
                            seat_joint_bodies(
                                "test/locked",
                                parent,
                                child,
                                seat,
                                &mut poses,
                                &mut velocities,
                                &initial_velocity,
                                &mobility,
                                &mut commands,
                            )
                            .unwrap();
                        },
                    )
                    .unwrap();
                let rotation = world.get::<Rotation>(child).unwrap();
                assert!((rotation.0 - authored_native).length() < 1.0e-6);
                let mut native =
                    avian3d::dynamics::solver::xpbd::joints::FixedAngleConstraintShared::default();
                native.prepare(
                    Quat::IDENTITY,
                    rotation.0,
                    (target * basis).as_quat(),
                    basis.as_quat(),
                );
                assert!(native.rotation_difference.w > 0.0);
                results.push(native.rotation_difference);
            }
        }
        for result in &results[1..] {
            assert!((*result - results[0]).length() < 1.0e-6);
        }
    }
}

#[cfg(test)]
mod joint_velocity_tests {
    use super::seated_body1_velocity;
    use bevy::math::DVec3;

    #[test]
    fn prismatic_child_inherits_parent_motion_but_keeps_slider_rate_free() {
        let parent_velocity = DVec3::new(0.6, -0.25, 0.3);
        let slider_axis = DVec3::new(0.34202014, -0.93969262, 0.0);
        let (linear, angular) = seated_body1_velocity(
            DVec3::ZERO,
            DVec3::new(2.5, -4.0, 0.0),
            DVec3::new(2.5, 0.0, 0.0),
            parent_velocity,
            DVec3::ZERO,
            DVec3::ZERO,
            DVec3::ZERO,
            Some(slider_axis),
            None,
            false,
            false,
        );

        assert!((linear - parent_velocity).length() < 1.0e-6);
        assert_eq!(angular, DVec3::ZERO);
    }

    #[test]
    fn prismatic_child_preserves_only_an_authored_slider_rate() {
        let parent_velocity = DVec3::new(0.6, -0.25, 0.3);
        let slider_axis = DVec3::new(0.34202014, -0.93969262, 0.0);
        let child_velocity = parent_velocity + slider_axis * 1.75;
        let (linear, angular) = seated_body1_velocity(
            DVec3::ZERO,
            DVec3::new(2.5, -4.0, 0.0),
            DVec3::new(2.5, 0.0, 0.0),
            parent_velocity,
            DVec3::ZERO,
            child_velocity,
            DVec3::ZERO,
            Some(slider_axis),
            None,
            false,
            true,
        );

        assert!((linear - child_velocity).length() < 1.0e-6);
        assert_eq!(angular, DVec3::ZERO);
    }

    #[test]
    fn spherical_child_inherits_rigid_motion_when_rates_are_unauthored() {
        let parent_linear = DVec3::new(0.8, -2.6, 1.5);
        let parent_angular = DVec3::new(0.1, -0.2, 0.3);
        let child_position = DVec3::new(2.5, -5.0, 0.0);
        let anchor = DVec3::new(2.5, -4.9, 0.0);
        let (linear, angular) = seated_body1_velocity(
            DVec3::ZERO,
            child_position,
            anchor,
            parent_linear,
            parent_angular,
            DVec3::ZERO,
            DVec3::ZERO,
            None,
            None,
            true,
            false,
        );

        let expected_anchor_velocity = parent_linear + parent_angular.cross(anchor);
        let actual_anchor_velocity = linear + angular.cross(anchor - child_position);
        assert!((actual_anchor_velocity - expected_anchor_velocity).length() < 1.0e-6);
        assert_eq!(angular, parent_angular);
    }

    #[test]
    fn revolute_child_preserves_only_authored_hinge_rate() {
        let hinge = DVec3::Y;
        let parent_angular = DVec3::new(0.1, -0.2, 0.3);
        let child_angular = parent_angular + hinge * 1.75 + DVec3::X * 4.0;
        let (linear, angular) = seated_body1_velocity(
            DVec3::ZERO,
            DVec3::new(1.0, 0.0, 0.0),
            DVec3::new(0.5, 0.0, 0.0),
            DVec3::ZERO,
            parent_angular,
            DVec3::ZERO,
            child_angular,
            None,
            Some((hinge, hinge)),
            false,
            true,
        );

        assert!(((angular - parent_angular).dot(hinge) - 1.75).abs() < 1.0e-6);
        assert!((angular.x - parent_angular.x).abs() < 1.0e-6);
        let body0_anchor_velocity = parent_angular.cross(DVec3::new(0.5, 0.0, 0.0));
        let body1_anchor_velocity = linear + angular.cross(DVec3::new(-0.5, 0.0, 0.0));
        assert!((body1_anchor_velocity - body0_anchor_velocity).length() < 1.0e-6);
    }
}
