//! Avian revolute + prismatic joints exposed as co-simulation ports (the
//! **joint** half of the avian backend; [`crate::avian`] is the body half).
//!
//! Each single-DOF joint exposes one port in **both** directions, named for its
//! DOF — `angle` (revolute, rad) or `displacement` (prismatic, m).
//! Commandable prismatic joints are realized by Avian's native joint and their
//! authored `PhysicsDriveAPI:linear` drive. The same native path is used for
//! physical landing members: USD owns the joint geometry and drive law, while
//! Avian owns the constraint solve.
//!
//! | Joint     | Port           | `In` (commanded → motor) | `Out` (measured)        |
//! |-----------|----------------|--------------------------|-------------------------|
//! | revolute  | `angle`        | target angle (rad)       | current twist (rad)     |
//! | prismatic | `displacement` | target offset (m)        | current slider offset(m)|
//!
//! A revolute joint additionally exposes `angular_velocity` (rad/s) and the
//! completed hinge reaction `torque` (N m); a prismatic
//! joint exposes `velocity` (m/s) and `force` (N), the rate it is sliding at and
//! the axial reaction from the completed native joint solve. A physical part reads the
//! latter to know its load — a landing-leg strut's load is that number, and a
//! shader takes its glow straight off it.
//!
//! `gravity_torque` (N m) on a revolute joint and `gravity_force` (N) on a
//! prismatic joint are the effort of gravity along the coordinate from every
//! body the joint carries, at the current pose. A controller that applies the
//! opposite effort compensates gravity. A joint in a closed loop has no such
//! value, so its port has no sample.
//!
//! ## USD / Omniverse mapping
//!
//! These ports are the runtime face of the standard UsdPhysics joint-drive and
//! joint-state schemas, so an Omniverse-authored mechanism round-trips:
//! - **`In`** ⇔ `UsdPhysicsDriveAPI:{angular,linear}` `physics:targetPosition`
//!   (and the drive's `physics:maxForce` saturation, read at load — see
//!   `lunco-usd-avian`).
//! - **`Out`** ⇔ `PhysxJointStateAPI:{angular,linear}` `physics:position` and,
//!   for the prismatic rate, `physics:velocity`.
//! - `force` has no standard spelling — see [`JOINT_FORCE_PORT`].
//!
//! ## Realization
//!
//! The joint is the connector. The `In` port's write **drives the joint's own
//! [`avian3d::prelude::AngularMotor`]** (`target_position`, position control), so
//! avian's solver rotates the bodies about the hinge — not a `Transform` write,
//! and it works for dynamic bodies. The `Out` port **measures** the current
//! relative angle about the hinge axis on demand (the twist of `body2` relative
//! to `body1`), so the realized DOF flows back through wires like any other
//! output.
//!
//! ## Effort ownership
//!
//! The registry admits angle commands only while the native motor owns the
//! joint. With `JointTorqueActuator` present, angle metadata is read-only, so
//! both authored wires and direct commands reject competing native actuation.
//! The external effort consumer validates that the native motor stays disabled.

use avian3d::prelude::{
    AngularVelocity, ComputedCenterOfMass, JointForces, LinearVelocity, Position, PrismaticJoint,
    RevoluteJoint, RigidBody, Rotation,
};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use std::hash::{Hash, Hasher};

use crate::ports::{AvianGroup, AvianPort, AvianPortContract};
use lunco_physics::joint::{
    JOINT_ANGLE_PORT, JOINT_ANGULAR_VELOCITY_PORT, JOINT_DISPLACEMENT_PORT, JOINT_FORCE_PORT,
    JOINT_GRAVITY_FORCE_PORT, JOINT_GRAVITY_TORQUE_PORT, JOINT_TORQUE_PORT, JOINT_VELOCITY_PORT,
    wake_sleeping_joint_bodies,
};
use lunco_port_core::ports::PortDirection;

/// The revolute-joint port group: measured/commanded `angle` in radians.
/// Authored joint limits are published as metadata on that same port.
///
/// Gated on [`RevoluteJoint`] presence. The `Out` port reads the measured twist;
/// the `In` port reads the current motor setpoint and writes drive the motor.
pub const REVOLUTE_JOINT_GROUP: AvianGroup = AvianGroup {
    source: "Avian revolute joint",
    present: |w, e| w.get::<RevoluteJoint>(e).is_some(),
    entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<RevoluteJoint>>()
                .iter(world),
        );
    },
    topology_key: revolute_joint_topology_key,
    ports: &[
        AvianPort {
            name: JOINT_ANGLE_PORT,
            contract: AvianPortContract::JOINT_ANGLE,
            dir: PortDirection::Out,
            read: Some(read_measured_angle),
            write: None,
        },
        AvianPort {
            name: JOINT_ANGLE_PORT,
            contract: AvianPortContract::JOINT_ANGLE,
            dir: PortDirection::In,
            read: Some(|w, e| {
                w.get::<RevoluteJoint>(e)
                    .map(|j| f64::from(j.motor.target_position))
            }),
            write: Some(write_motor_angle),
        },
        AvianPort {
            name: JOINT_ANGULAR_VELOCITY_PORT,
            contract: AvianPortContract::JOINT_ANGULAR_SPEED,
            dir: PortDirection::Out,
            read: Some(read_measured_angular_velocity),
            write: None,
        },
        AvianPort {
            name: JOINT_TORQUE_PORT,
            contract: AvianPortContract::JOINT_TORQUE,
            dir: PortDirection::Out,
            read: Some(joint_reaction_torque),
            write: None,
        },
        AvianPort {
            name: JOINT_GRAVITY_TORQUE_PORT,
            contract: AvianPortContract::JOINT_TORQUE,
            dir: PortDirection::Out,
            read: Some(joint_gravity_effort),
            write: None,
        },
    ],
    install_topology: register_revolute_joint_topology,
};

fn register_revolute_joint_topology(app: &mut App) {
    // Native reaction writeback is opt-in. The measured port must have a
    // producer even when no motor is installed and only passive damping acts.
    app.register_required_components::<RevoluteJoint, JointForces>();
    app.add_observer(
        lunco_port_core::ports::bump_port_topology_on_add::<
            lunco_physics::joint::JointTorqueActuator,
        >,
    )
    .add_observer(
        lunco_port_core::ports::bump_port_topology_on_remove::<
            lunco_physics::joint::JointTorqueActuator,
        >,
    )
    .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<RevoluteJoint>)
    .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<RevoluteJoint>)
    .add_systems(PostUpdate, check_revolute_joint_structure);
}

fn revolute_joint_topology_key(world: &World, entity: Entity) -> u64 {
    let Some(joint) = world.get::<RevoluteJoint>(entity) else {
        return 0;
    };
    let measured = world.get::<Rotation>(joint.body1).is_some()
        && world.get::<Rotation>(joint.body2).is_some()
        && joint.local_hinge_axis1().is_some();
    revolute_joint_identity_key(
        joint,
        measured,
        world.get::<JointForces>(entity).is_some(),
        world
            .get::<lunco_physics::joint::JointTorqueActuator>(entity)
            .is_some(),
    )
}

fn revolute_joint_identity_key(
    joint: &RevoluteJoint,
    measured: bool,
    reaction: bool,
    external_effort: bool,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    measured.hash(&mut hasher);
    reaction.hash(&mut hasher);
    external_effort.hash(&mut hasher);
    joint
        .angle_limit
        .map(|limit| (limit.min.to_bits(), limit.max.to_bits()))
        .hash(&mut hasher);
    hasher.finish()
}

fn check_revolute_joint_structure(
    changed: Query<(Entity, &RevoluteJoint), Or<(Changed<RevoluteJoint>, Added<JointForces>)>>,
    rotations: Query<(), With<Rotation>>,
    forces: Query<(), With<JointForces>>,
    external_effort: Query<(), With<lunco_physics::joint::JointTorqueActuator>>,
    mut state: ResMut<lunco_port_core::ports::PortTopologyState>,
    mut revision: ResMut<lunco_port_core::ports::PortTopologyRevision>,
) {
    for (entity, joint) in &changed {
        let measured = rotations.get(joint.body1).is_ok()
            && rotations.get(joint.body2).is_ok()
            && joint.local_hinge_axis1().is_some();
        let key = revolute_joint_identity_key(
            joint,
            measured,
            forces.contains(entity),
            external_effort.contains(entity),
        );
        if state.changed::<RevoluteJoint>(entity, key) {
            revision.bump();
        }
    }
}

/// Measured angle (`Out`): the twist between the two joint frames about the
/// authored hinge axis. The shared physics coordinate owner applies both local
/// bases using Avian's motor convention. Reads Avian's
/// authoritative [`Rotation`] (populated by `Writeback`), so during the next
/// tick's propagation it reflects the physics step that just completed.
fn read_measured_angle(world: &World, entity: Entity) -> Option<f64> {
    let j = world.get::<RevoluteJoint>(entity)?;
    let r1 = world.get::<Rotation>(j.body1)?;
    let r2 = world.get::<Rotation>(j.body2)?;
    lunco_physics::joint::revolute_coordinate(j, r1.0.as_dquat(), r2.0.as_dquat())
        .map(|(angle, _)| angle)
}

/// Measured revolute-coordinate rate (rad/s), projected onto the joint's
/// positive world-space hinge axis. Static endpoints contribute zero angular
/// rate; a dynamic or kinematic endpoint without a velocity sample makes the
/// output unavailable instead of pretending it is stationary.
fn read_measured_angular_velocity(world: &World, entity: Entity) -> Option<f64> {
    let joint = world.get::<RevoluteJoint>(entity)?;
    let body1_rotation = world.get::<Rotation>(joint.body1)?.0.as_dquat();
    let axis = lunco_physics::joint::revolute_hinge_axis_world(joint, body1_rotation)?;
    let angular_rate = |body| {
        world
            .get::<AngularVelocity>(body)
            .map(|velocity| velocity.0.as_dvec3())
            .or_else(|| {
                world
                    .get::<RigidBody>(body)
                    .is_some_and(RigidBody::is_static)
                    .then_some(DVec3::ZERO)
            })
    };
    let body1_rate = angular_rate(joint.body1)?;
    let body2_rate = angular_rate(joint.body2)?;
    Some((body2_rate - body1_rate).dot(axis))
}

/// Completed pure-couple reaction on body2 along the positive hinge axis.
/// Avian publishes completed linear and angular reactions on body2; this
/// projection uses the same sign for damping, motor and constraint torques.
fn joint_reaction_torque(world: &World, entity: Entity) -> Option<f64> {
    let joint = world.get::<RevoluteJoint>(entity)?;
    let rotation = world.get::<Rotation>(joint.body1)?.0.as_dquat();
    let axis = lunco_physics::joint::revolute_hinge_axis_world(joint, rotation)?;
    let torque = world
        .get::<JointForces>(entity)?
        .torque()
        .as_dvec3()
        .dot(axis);
    torque.is_finite().then_some(torque)
}

/// Effort of gravity along the joint's positive coordinate at the current pose.
fn joint_gravity_effort(world: &World, entity: Entity) -> Option<f64> {
    lunco_physics::articulation::joint_gravity_effort(world, entity).ok()
}

/// Commit a metadata-validated angle without changing the configured drive law or limit.
fn write_motor_angle(world: &mut World, entity: Entity, value: f64) {
    let mut j = world
        .get_mut::<RevoluteJoint>(entity)
        .expect("prepared revolute angle input retains its joint");
    let wake_bodies = !j.motor.enabled || j.motor.target_position != value as f32;
    j.motor.enabled = true;
    j.motor.target_position = value as f32;
    j.motor.target_velocity = 0.0;
    let bodies = [j.body1, j.body2];
    drop(j);
    if wake_bodies {
        wake_sleeping_joint_bodies(world, bodies);
    }
}

const PRISMATIC_STATE_PORTS: &[AvianPort] = &[
    AvianPort {
        name: JOINT_DISPLACEMENT_PORT,
        contract: AvianPortContract::DISPLACEMENT,
        dir: PortDirection::Out,
        read: Some(read_measured_displacement),
        write: None,
    },
    AvianPort {
        name: JOINT_VELOCITY_PORT,
        contract: AvianPortContract::JOINT_SPEED,
        dir: PortDirection::Out,
        read: Some(read_measured_slide_rate),
        write: None,
    },
    AvianPort {
        name: JOINT_FORCE_PORT,
        contract: AvianPortContract::JOINT_FORCE,
        dir: PortDirection::Out,
        read: Some(joint_reaction_force),
        write: None,
    },
    AvianPort {
        name: JOINT_GRAVITY_FORCE_PORT,
        contract: AvianPortContract::JOINT_FORCE,
        dir: PortDirection::Out,
        read: Some(joint_gravity_effort),
        write: None,
    },
];

/// The standard prismatic-joint port group. The native joint and its authored
/// `PhysicsDriveAPI:linear` drive are the only owners of this degree of freedom.
pub const PRISMATIC_JOINT_GROUP: AvianGroup = AvianGroup {
    source: "Avian prismatic joint",
    present: |w, e| w.get::<PrismaticJoint>(e).is_some(),
    entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<PrismaticJoint>>()
                .iter(world),
        );
    },
    topology_key: prismatic_joint_topology_key,
    ports: &[
        AvianPort {
            name: JOINT_DISPLACEMENT_PORT,
            contract: AvianPortContract::DISPLACEMENT,
            dir: PortDirection::Out,
            read: Some(read_measured_displacement),
            write: None,
        },
        AvianPort {
            name: JOINT_DISPLACEMENT_PORT,
            contract: AvianPortContract::DISPLACEMENT,
            dir: PortDirection::In,
            read: Some(|w, e| {
                w.get::<PrismaticJoint>(e)
                    .map(|j| f64::from(j.motor.target_position))
            }),
            write: Some(write_motor_displacement),
        },
        PRISMATIC_STATE_PORTS[1],
        PRISMATIC_STATE_PORTS[2],
        PRISMATIC_STATE_PORTS[3],
    ],
    install_topology: register_prismatic_joint_topology,
};

fn register_prismatic_joint_topology(app: &mut App) {
    // The measured force port consumes native force writeback, which is opt-in
    // in Avian. Admit its producer with the joint before publishing this port.
    app.register_required_components::<PrismaticJoint, JointForces>();
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<PrismaticJoint>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<PrismaticJoint>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<JointForces>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<JointForces>)
        .add_systems(PostUpdate, check_prismatic_joint_structure);
}

fn prismatic_joint_topology_key(world: &World, entity: Entity) -> u64 {
    let Some(joint) = world.get::<PrismaticJoint>(entity) else {
        return 0;
    };
    let displacement = world.get::<Position>(joint.body1).is_some()
        && world.get::<Position>(joint.body2).is_some()
        && world.get::<Rotation>(joint.body1).is_some()
        && world.get::<Rotation>(joint.body2).is_some();
    let velocity = world.get::<Rotation>(joint.body1).is_some();
    let force = displacement && world.get::<JointForces>(entity).is_some();
    prismatic_joint_identity_key(joint, displacement, velocity, force)
}

fn check_prismatic_joint_structure(
    joints: Query<(Entity, &PrismaticJoint), Or<(Changed<PrismaticJoint>, Added<JointForces>)>>,
    rotations: Query<(), With<Rotation>>,
    positions: Query<(), With<Position>>,
    forces: Query<(), With<JointForces>>,
    mut state: ResMut<lunco_port_core::ports::PortTopologyState>,
    mut revision: ResMut<lunco_port_core::ports::PortTopologyRevision>,
) {
    for (entity, joint) in &joints {
        let displacement = positions.contains(joint.body1)
            && positions.contains(joint.body2)
            && rotations.contains(joint.body1)
            && rotations.contains(joint.body2);
        let velocity = rotations.contains(joint.body1);
        let force = displacement && forces.contains(entity);
        if state.changed::<PrismaticJoint>(
            entity,
            prismatic_joint_identity_key(joint, displacement, velocity, force),
        ) {
            revision.bump();
        }
    }
}

fn prismatic_joint_identity_key(
    joint: &PrismaticJoint,
    displacement: bool,
    velocity: bool,
    force: bool,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    displacement.hash(&mut hasher);
    velocity.hash(&mut hasher);
    force.hash(&mut hasher);
    joint
        .limits
        .map(|limit| (limit.min.to_bits(), limit.max.to_bits()))
        .hash(&mut hasher);
    hasher.finish()
}

/// Measured displacement (`Out`): the signed offset (m) of `body2` relative to
/// `body1` along the slider axis, projecting both anchors' world positions onto
/// the world-space axis (`PhysxJointStateAPI:linear physics:position`).
fn read_measured_displacement(world: &World, entity: Entity) -> Option<f64> {
    let j = world.get::<PrismaticJoint>(entity)?;
    let p1 = world.get::<Position>(j.body1)?;
    let p2 = world.get::<Position>(j.body2)?;
    let r1 = world.get::<Rotation>(j.body1)?;
    let r2 = world.get::<Rotation>(j.body2)?;
    Some(displacement_along_axis(
        p1.0,
        r1.0.as_dquat(),
        j.local_anchor1().unwrap_or(Vec3::ZERO).as_dvec3(),
        p2.0,
        r2.0.as_dquat(),
        j.local_anchor2().unwrap_or(Vec3::ZERO).as_dvec3(),
        slider_axis_world(world, j)?,
    ))
}

/// The slider axis in world space.
///
/// `slider_axis` is body1-local (its joint basis is identity for USD-built
/// joints); carry it into world by body1's current orientation. Both the
/// displacement read and the velocity projection derive their axis here so the
/// two can never disagree about which way the joint slides.
fn slider_axis_world(world: &World, j: &PrismaticJoint) -> Option<DVec3> {
    let r1 = world.get::<Rotation>(j.body1)?;
    Some(slider_axis_world_from_rotation(r1.0.as_dquat(), j))
}

/// Convert the joint's body-1-local slider axis into world space.
///
/// Every public state port uses this conversion. In particular, a joint axis
/// must never be projected in an unrotated frame: doing so changes the measured
/// displacement as the whole vehicle yaws.
fn slider_axis_world_from_rotation(rotation1: DQuat, j: &PrismaticJoint) -> DVec3 {
    rotation1 * j.local_slider_axis1().unwrap_or(j.slider_axis).as_dvec3()
}

/// Measured slide rate (m/s): the relative velocity of the two anchor points,
/// projected onto the world slider axis. Sign convention matches
/// [`read_measured_displacement`] — positive means the anchors are separating
/// along the axis.
fn read_measured_slide_rate(world: &World, entity: Entity) -> Option<f64> {
    let j = world.get::<PrismaticJoint>(entity)?;
    let axis = slider_axis_world(world, j)?.normalize_or_zero();
    if axis == DVec3::ZERO {
        return Some(0.0);
    }
    // Velocity of a point rigidly attached to a body: v + ω × r, where `r` is
    // measured from the body's *global centre of mass*. `Position` is the body
    // frame origin, not the COM; using `rotation * local_anchor` here silently
    // adds `ω × COM` for any body with an authored centre-of-mass offset. The
    // landing-leg case has a large COM offset, so using the body-centre rate
    // would report false slider motion and feed the wrong load into the drive.
    //
    // A static body carries no velocity components, so a missing one reads as
    // zero rather than failing the whole port — a strut hung off the world
    // frame still has a rate.
    let anchor_vel = |body: Entity, local_anchor: DVec3| -> DVec3 {
        let lin = world
            .get::<LinearVelocity>(body)
            .map_or(DVec3::ZERO, |v| v.0.as_dvec3());
        let ang = world
            .get::<AngularVelocity>(body)
            .map_or(DVec3::ZERO, |v| v.0.as_dvec3());
        let rot = world
            .get::<Rotation>(body)
            .map_or(DQuat::IDENTITY, |r| r.0.as_dquat());
        let com = world
            .get::<ComputedCenterOfMass>(body)
            .map_or(DVec3::ZERO, |com| com.0.as_dvec3());
        lin + ang.cross(rot * (local_anchor - com))
    };
    let v1 = anchor_vel(j.body1, j.local_anchor1().unwrap_or(Vec3::ZERO).as_dvec3());
    let v2 = anchor_vel(j.body2, j.local_anchor2().unwrap_or(Vec3::ZERO).as_dvec3());
    Some(relative_anchor_velocity_along_axis(axis, v1, v2))
}

/// Relative rate of the two joint anchors along the native slider axis.
///
/// Keeping this projection in one helper is important: the native joint and
/// its public `velocity` port must observe the same scalar DOF. The input
/// velocities already include each body's angular contribution at its anchor.
fn relative_anchor_velocity_along_axis(axis: DVec3, body1: DVec3, body2: DVec3) -> f64 {
    (body2 - body1).dot(axis.normalize_or_zero())
}

/// Signed axial reaction in newtons from the native solver's completed tick.
/// Includes the drive and travel-stop response; frequency/acceleration drives
/// also produce a physical reaction. The coordinate sign is force on body2 along the slider axis.
/// The published native impulse accumulation
/// is authoritative, rather than a reconstructed unsolved spring force.
pub fn joint_reaction_force(world: &World, entity: Entity) -> Option<f64> {
    let joint = world.get::<PrismaticJoint>(entity)?;
    let rotation = world.get::<Rotation>(joint.body1)?;
    let axis = rotation.0 * joint.local_basis1()? * joint.slider_axis;
    let force = world.get::<JointForces>(entity)?.force().dot(axis);
    force.is_finite().then_some(f64::from(force))
}

/// Commit a metadata-validated displacement without changing the configured drive law or limit.
fn write_motor_displacement(world: &mut World, entity: Entity, value: f64) {
    let mut j = world
        .get_mut::<PrismaticJoint>(entity)
        .expect("prepared prismatic displacement input retains its joint");
    let wake_bodies = !j.motor.enabled || j.motor.target_position != value as f32;
    j.motor.enabled = true;
    j.motor.target_position = value as f32;
    j.motor.target_velocity = 0.0;
    let bodies = [j.body1, j.body2];
    drop(j);
    if wake_bodies {
        wake_sleeping_joint_bodies(world, bodies);
    }
}

/// Signed displacement (m) of `body2` relative to `body1` along `axis_world`,
/// from the two anchors' world positions. Pure (no `World`) so it is
/// unit-testable; shared convention with the motor's `target_position` (zero
/// when the anchors coincide along the axis).
fn displacement_along_axis(
    p1: DVec3,
    r1: DQuat,
    anchor1: DVec3,
    p2: DVec3,
    r2: DQuat,
    anchor2: DVec3,
    axis_world: DVec3,
) -> f64 {
    let axis = axis_world.normalize_or_zero();
    if axis == DVec3::ZERO {
        return 0.0;
    }
    let a1 = p1 + r1 * anchor1;
    let a2 = p2 + r2 * anchor2;
    (a2 - a1).dot(axis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use avian3d::prelude::MotorModel;

    #[test]
    fn position_commands_preserve_configured_motor_models_and_limits() {
        let mut world = World::new();
        let body1 = world.spawn(RigidBody::Static).id();
        let body2 = world.spawn(RigidBody::Dynamic).id();
        let model = MotorModel::SpringDamper {
            frequency: 7.0,
            damping_ratio: 0.8,
        };
        for limit in [0.0, 123.0] {
            let mut revolute = RevoluteJoint::new(body1, body2);
            revolute.motor.motor_model = model;
            revolute.motor.max_torque = limit;
            let angle = world.spawn(revolute).id();
            write_motor_angle(&mut world, angle, 0.4);
            let motor = &world.get::<RevoluteJoint>(angle).unwrap().motor;
            assert_eq!(motor.motor_model, model);
            assert_eq!(motor.max_torque, limit);
            assert_eq!(motor.target_position, 0.4);
            assert_eq!(motor.target_velocity, 0.0);
            assert!(motor.enabled);

            let mut prismatic = PrismaticJoint::new(body1, body2);
            prismatic.motor.motor_model = model;
            prismatic.motor.max_force = limit;
            let displacement = world.spawn(prismatic).id();
            write_motor_displacement(&mut world, displacement, 0.2);
            let motor = &world.get::<PrismaticJoint>(displacement).unwrap().motor;
            assert_eq!(motor.motor_model, model);
            assert_eq!(motor.max_force, limit);
            assert_eq!(motor.target_position, 0.2);
            assert_eq!(motor.target_velocity, 0.0);
            assert!(motor.enabled);
        }
    }

    #[test]
    fn displacement_projects_onto_slider_axis() {
        // body2 sits 0.30 m along +Y from body1; a Y slider reads +0.30 m.
        let d = displacement_along_axis(
            DVec3::ZERO,
            DQuat::IDENTITY,
            DVec3::ZERO,
            DVec3::new(0.0, 0.30, 0.0),
            DQuat::IDENTITY,
            DVec3::ZERO,
            DVec3::Y,
        );
        assert!((d - 0.30).abs() < 1e-9, "expected 0.30, got {d}");
    }

    #[test]
    fn displacement_ignores_off_axis_translation() {
        // An X offset does not register on a Y slider (orthogonal projection).
        let d = displacement_along_axis(
            DVec3::ZERO,
            DQuat::IDENTITY,
            DVec3::ZERO,
            DVec3::new(0.5, 0.0, 0.0),
            DQuat::IDENTITY,
            DVec3::ZERO,
            DVec3::Y,
        );
        assert!(d.abs() < 1e-9, "expected 0, got {d}");
    }

    #[test]
    fn displacement_is_invariant_under_a_rigid_vehicle_rotation() {
        let joint =
            PrismaticJoint::new(Entity::PLACEHOLDER, Entity::PLACEHOLDER).with_slider_axis(Vec3::X);
        let local_offset = DVec3::new(-0.30, 0.0, 0.0);
        let unrotated = displacement_along_axis(
            DVec3::ZERO,
            DQuat::IDENTITY,
            DVec3::ZERO,
            local_offset,
            DQuat::IDENTITY,
            DVec3::ZERO,
            slider_axis_world_from_rotation(DQuat::IDENTITY, &joint),
        );

        let vehicle_rotation = DQuat::from_rotation_z(0.73);
        let world_offset = DVec3::new(8.0, 12.0, -4.0);
        let rotated = displacement_along_axis(
            world_offset,
            vehicle_rotation,
            DVec3::ZERO,
            world_offset + vehicle_rotation * local_offset,
            vehicle_rotation,
            DVec3::ZERO,
            slider_axis_world_from_rotation(vehicle_rotation, &joint),
        );

        assert!((unrotated + 0.30).abs() < 1.0e-12);
        assert!(
            (rotated - unrotated).abs() < 1.0e-12,
            "a rigid vehicle rotation changed joint displacement from \
             {unrotated} m to {rotated} m"
        );
    }

    #[test]
    fn displacement_uses_anchor_offsets() {
        // Coincident body centres, but body2's anchor is +0.2 m along Y → +0.2.
        let d = displacement_along_axis(
            DVec3::ZERO,
            DQuat::IDENTITY,
            DVec3::ZERO,
            DVec3::ZERO,
            DQuat::IDENTITY,
            DVec3::new(0.0, 0.2, 0.0),
            DVec3::Y,
        );
        assert!((d - 0.2).abs() < 1e-9, "expected 0.2, got {d}");
    }

    #[test]
    fn rate_uses_anchor_velocity_not_body_center_velocity() {
        // A rotating leg can have zero centre velocity while its joint anchor
        // moves. This is the contribution the native joint state must see.
        let axis = DVec3::Y;
        let body1_anchor_velocity = DVec3::ZERO;
        let body2_anchor_velocity = DVec3::new(0.0, 0.35, 0.0);
        let rate =
            relative_anchor_velocity_along_axis(axis, body1_anchor_velocity, body2_anchor_velocity);
        assert!(
            (rate - 0.35).abs() < 1e-12,
            "expected anchor rate 0.35, got {rate}"
        );
    }
}
