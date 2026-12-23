//! Rigid-body dynamics of a jointed chain in its joint coordinates.
//!
//! Avian solves every body in world coordinates. Inverse kinematics and gravity
//! compensation need the same mechanism in joint coordinates, so this module
//! reads the live bodies and joints and derives the Jacobian of a point, the
//! mass matrix and the effort of gravity on each joint. It never writes physics
//! state, and it ignores contacts, motors, limits and damping.

use std::collections::HashMap;
use std::fmt;

use avian3d::dynamics::joints::joint_graph::JointGraph;
use avian3d::prelude::{
    ComputedAngularInertia, ComputedCenterOfMass, ComputedMass, FixedJoint, JointDisabled,
    Position, PrismaticJoint, RevoluteJoint, RigidBody, Rotation,
};
use bevy::math::{DMat3, DQuat, DVec3};
use bevy::prelude::*;

use crate::kinematics::LocalGravity;
use crate::order::PhysicsOrderKey;

/// Why a chain has no joint-coordinate dynamics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArticulationError {
    /// The entity is not a dynamic body with a solved pose and mass.
    NotDynamicBody(Entity),
    /// The chain reaches no static or kinematic body and no base was named.
    NoBase,
    /// The named base is not joined to the body.
    BaseNotJoined,
    /// Two joint paths meet, at this body, so the coordinates are dependent.
    ClosedLoop(Entity),
    /// The joint is not fixed, revolute or prismatic.
    UnsupportedJoint(Entity),
    /// The joint's frames or its base-side pose are not resolved yet.
    UnresolvedJoint(Entity),
    /// No gravity has been sampled at this body.
    NoGravity(Entity),
}

impl fmt::Display for ArticulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDynamicBody(_) => {
                f.write_str("the chain needs a dynamic body with a solved pose and mass")
            }
            Self::NoBase => f.write_str(
                "the chain reaches no static or kinematic body; name the body it is mounted on as `base`",
            ),
            Self::BaseNotJoined => f.write_str("the named base is not joined to the body"),
            Self::ClosedLoop(_) => {
                f.write_str("the joints form a closed loop, so their coordinates are not independent")
            }
            Self::UnsupportedJoint(_) => {
                f.write_str("the chain has a joint that is not fixed, revolute or prismatic")
            }
            Self::UnresolvedJoint(_) => f.write_str("a joint of the chain is not resolved yet"),
            Self::NoGravity(_) => f.write_str("no gravity has been sampled at a body of the chain"),
        }
    }
}

impl std::error::Error for ArticulationError {}

impl ArticulationError {
    /// The body or joint that the error is about.
    pub fn subject(&self) -> Option<Entity> {
        match *self {
            Self::NoBase | Self::BaseNotJoined => None,
            Self::NotDynamicBody(entity)
            | Self::ClosedLoop(entity)
            | Self::UnsupportedJoint(entity)
            | Self::UnresolvedJoint(entity)
            | Self::NoGravity(entity) => Some(entity),
        }
    }
}

/// How a joint coordinate moves the bodies it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JointMotion {
    /// Radians; its effort is a torque in N m.
    Revolute,
    /// Metres; its effort is a force in N.
    Prismatic,
}

/// One joint coordinate, positive in the direction of the joint's own port.
#[derive(Debug, Clone, Copy)]
pub struct ArticulationJoint {
    pub entity: Entity,
    pub motion: JointMotion,
    /// World axis along which the carried bodies move for a positive rate.
    axis: DVec3,
    anchor: DVec3,
    armature: f64,
}

impl ArticulationJoint {
    /// Linear and angular velocity of a carried point per unit joint rate.
    fn twist_at(&self, point: DVec3) -> (DVec3, DVec3) {
        match self.motion {
            JointMotion::Revolute => (self.axis.cross(point - self.anchor), self.axis),
            JointMotion::Prismatic => (self.axis, DVec3::ZERO),
        }
    }
}

struct Link {
    entity: Entity,
    position: DVec3,
    rotation: DQuat,
    center_of_mass: DVec3,
    mass: f64,
    /// About the centre of mass, in world axes.
    inertia: DMat3,
    /// Indices of the joint coordinates that move this body.
    carried_by: Vec<usize>,
}

/// The tree of bodies that one side of a held base carries.
///
/// Joints are ordered outwards from the base, siblings by their physics
/// identity. World vectors use the physics frame of the bodies' poses.
pub struct Articulation {
    pub base: Entity,
    pub joints: Vec<ArticulationJoint>,
    links: Vec<Link>,
    tip: usize,
}

impl Articulation {
    /// Read the tree that carries `body`, as it stands now.
    ///
    /// The tree is held at `base`, or at the one static or kinematic body it
    /// reaches when no base is given. It includes the branches beside the path
    /// to `body`, because their weight and inertia load the same joints.
    pub fn read(
        world: &World,
        body: Entity,
        base: Option<Entity>,
    ) -> Result<Self, ArticulationError> {
        let is_dynamic = |entity| {
            world
                .get::<RigidBody>(entity)
                .is_some_and(RigidBody::is_dynamic)
        };
        if !is_dynamic(body) || base == Some(body) {
            return Err(ArticulationError::NotDynamicBody(body));
        }

        // Walk out from the body. A tree meets every other body and its base
        // exactly once.
        let mut reached: HashMap<Entity, Vec<(Entity, Entity)>> = HashMap::new();
        let mut ground = None;
        let mut stack = vec![(body, None)];
        reached.insert(body, Vec::new());
        while let Some((from, arrived_by)) = stack.pop() {
            for (joint, to) in joints_of(world, from) {
                if Some(joint) == arrived_by {
                    continue;
                }
                let held = base == Some(to) || !is_dynamic(to);
                if held {
                    if ground.replace(to).is_some() {
                        return Err(ArticulationError::ClosedLoop(to));
                    }
                } else if reached.contains_key(&to) {
                    return Err(ArticulationError::ClosedLoop(to));
                }
                reached.entry(to).or_default().push((joint, from));
                reached.entry(from).or_default().push((joint, to));
                if !held {
                    stack.push((to, Some(joint)));
                }
            }
        }
        let ground = match (ground, base) {
            (Some(ground), None) => ground,
            (Some(ground), Some(base)) if ground == base => ground,
            (_, Some(_)) => return Err(ArticulationError::BaseNotJoined),
            (None, None) => return Err(ArticulationError::NoBase),
        };

        // Read it again from the base, so that each joint precedes what it carries.
        let mut joints = Vec::new();
        let mut links = Vec::new();
        let mut queue = std::collections::VecDeque::from([(ground, None, Vec::new())]);
        while let Some((parent, arrived_by, carried_by)) = queue.pop_front() {
            let mut edges = reached.remove(&parent).unwrap_or_default();
            edges.sort_by_key(|(joint, _)| {
                (
                    world.get::<PhysicsOrderKey>(*joint).map(|key| &key.0),
                    *joint,
                )
            });
            for (joint, child) in edges {
                if Some(joint) == arrived_by {
                    continue;
                }
                let mut carried_by = carried_by.clone();
                if let Some(coordinate) = read_joint(world, joint, parent)? {
                    carried_by.push(joints.len());
                    joints.push(coordinate);
                }
                links.push(read_link(world, child, carried_by.clone())?);
                queue.push_back((child, Some(joint), carried_by));
            }
        }
        let tip = links
            .iter()
            .position(|link| link.entity == body)
            .ok_or(ArticulationError::BaseNotJoined)?;
        Ok(Self {
            base: ground,
            joints,
            links,
            tip,
        })
    }

    /// World position of a point given in the body's own frame, in metres.
    pub fn point_world(&self, point_local: DVec3) -> DVec3 {
        let tip = &self.links[self.tip];
        tip.position + tip.rotation * point_local
    }

    /// Linear and angular velocity of a point of the body per unit rate of each
    /// joint, in world axes. A joint beside the path to the body moves neither.
    pub fn jacobian(&self, point_local: DVec3) -> Vec<(DVec3, DVec3)> {
        let point = self.point_world(point_local);
        let mut columns = vec![(DVec3::ZERO, DVec3::ZERO); self.joints.len()];
        for &joint in &self.links[self.tip].carried_by {
            columns[joint] = self.joints[joint].twist_at(point);
        }
        columns
    }

    /// Symmetric inertia of the tree in joint coordinates, armature included.
    pub fn mass_matrix(&self) -> Vec<Vec<f64>> {
        let mut matrix = vec![vec![0.0; self.joints.len()]; self.joints.len()];
        for link in &self.links {
            for &row in &link.carried_by {
                let (linear, angular) = self.joints[row].twist_at(link.center_of_mass);
                let momentum = (link.mass * linear, link.inertia * angular);
                for &column in &link.carried_by {
                    let (linear, angular) = self.joints[column].twist_at(link.center_of_mass);
                    matrix[row][column] += momentum.0.dot(linear) + momentum.1.dot(angular);
                }
            }
        }
        for (index, joint) in self.joints.iter().enumerate() {
            matrix[index][index] += joint.armature;
        }
        matrix
    }

    /// Effort that gravity applies along each joint coordinate. A joint holds
    /// the tree still with the opposite effort.
    pub fn gravity_effort(&self, world: &World) -> Result<Vec<f64>, ArticulationError> {
        let mut effort = vec![0.0; self.joints.len()];
        for link in &self.links {
            let gravity = world
                .get::<LocalGravity>(link.entity)
                .ok_or(ArticulationError::NoGravity(link.entity))?;
            let weight = link.mass * gravity.acceleration();
            for &joint in &link.carried_by {
                effort[joint] += weight.dot(self.joints[joint].twist_at(link.center_of_mass).0);
            }
        }
        Ok(effort)
    }
}

/// Effort of gravity on one joint, along its positive coordinate, from every
/// body that its second body carries. Its first body carries the load instead
/// when the second one is static or kinematic.
pub fn joint_gravity_effort(world: &World, joint: Entity) -> Result<f64, ArticulationError> {
    let [first, second] = world
        .get_resource::<JointGraph>()
        .and_then(|graph| graph.bodies_of(joint))
        .ok_or(ArticulationError::UnresolvedJoint(joint))?;
    let (base, carried) = match world.get::<RigidBody>(second) {
        Some(body) if body.is_dynamic() => (first, second),
        _ => (second, first),
    };
    let tree = Articulation::read(world, carried, Some(base))?;
    let effort = tree.gravity_effort(world)?;
    tree.joints
        .iter()
        .position(|coordinate| coordinate.entity == joint)
        .map(|index| effort[index])
        .ok_or(ArticulationError::UnsupportedJoint(joint))
}

/// The enabled joints at a body, each with the body at its other end.
fn joints_of(world: &World, body: Entity) -> Vec<(Entity, Entity)> {
    world
        .get_resource::<JointGraph>()
        .map_or_else(Vec::new, |graph| {
            graph
                .joints_of(body)
                .filter(|edge| world.get::<JointDisabled>(edge.entity).is_none())
                .map(|edge| {
                    let other = if edge.body1 == body {
                        edge.body2
                    } else {
                        edge.body1
                    };
                    (edge.entity, other)
                })
                .collect()
        })
}

fn pose(world: &World, body: Entity) -> Option<(DVec3, DQuat)> {
    let position = world.get::<Position>(body)?.0;
    let rotation = world.get::<Rotation>(body)?.0.as_dquat().normalize();
    (position.is_finite() && rotation.is_finite()).then_some((position, rotation))
}

/// The coordinate of a joint whose `parent` side is nearer the base, or `None`
/// for a fixed joint.
fn read_joint(
    world: &World,
    entity: Entity,
    parent: Entity,
) -> Result<Option<ArticulationJoint>, ArticulationError> {
    let unresolved = ArticulationError::UnresolvedJoint(entity);
    let (body1, axis, anchor, motion, armature) =
        if let Some(joint) = world.get::<RevoluteJoint>(entity) {
            (
                joint.body1,
                joint.local_hinge_axis1().map(|axis| axis.as_dvec3()),
                joint.local_anchor1(),
                JointMotion::Revolute,
                f64::from(joint.armature),
            )
        } else if let Some(joint) = world.get::<PrismaticJoint>(entity) {
            (
                joint.body1,
                joint.local_slider_axis1().map(|axis| axis.as_dvec3()),
                joint.local_anchor1(),
                JointMotion::Prismatic,
                0.0,
            )
        } else if world.get::<FixedJoint>(entity).is_some() {
            return Ok(None);
        } else {
            return Err(ArticulationError::UnsupportedJoint(entity));
        };
    let (position, rotation) = pose(world, body1).ok_or(unresolved)?;
    let axis = axis
        .and_then(|axis| (rotation * axis).try_normalize())
        .ok_or(unresolved)?;
    let anchor = position + rotation * anchor.ok_or(unresolved)?.as_dvec3();
    // The coordinate measures body 2 against body 1. A base on body 2's side
    // makes body 1 the moving one, which then moves the opposite way.
    let direction = if parent == body1 { 1.0 } else { -1.0 };
    Ok(Some(ArticulationJoint {
        entity,
        motion,
        axis: axis * direction,
        anchor,
        armature,
    }))
}

fn read_link(
    world: &World,
    entity: Entity,
    carried_by: Vec<usize>,
) -> Result<Link, ArticulationError> {
    let missing = ArticulationError::NotDynamicBody(entity);
    let (position, rotation) = pose(world, entity).ok_or(missing)?;
    let mass = f64::from(world.get::<ComputedMass>(entity).ok_or(missing)?.value());
    let center = world.get::<ComputedCenterOfMass>(entity).ok_or(missing)?;
    let inertia = world
        .get::<ComputedAngularInertia>(entity)
        .and_then(|inertia| crate::body_mass::computed_inertia_tensor_d(inertia).ok())
        .ok_or(missing)?;
    if !mass.is_finite() || mass <= 0.0 || !center.0.is_finite() {
        return Err(missing);
    }
    let to_world = DMat3::from_quat(rotation);
    Ok(Link {
        entity,
        position,
        rotation,
        center_of_mass: position + rotation * center.0.as_dvec3(),
        mass,
        inertia: to_world * inertia * to_world.transpose(),
        carried_by,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use avian3d::dynamics::joints::joint_graph::JointGraphEdge;

    const GRAVITY: DVec3 = DVec3::new(0.0, -1.62, 0.0);
    const INERTIA: f32 = 0.3;

    fn body(world: &mut World, kind: RigidBody, at: DVec3, turn: f64, mass: f32) -> Entity {
        world
            .spawn((
                kind,
                Position(at),
                Rotation(DQuat::from_rotation_z(turn).as_quat()),
                ComputedMass::new(mass),
                ComputedCenterOfMass(Vec3::ZERO),
                ComputedAngularInertia::new(Vec3::splat(INERTIA)),
                LocalGravity::new(GRAVITY),
            ))
            .id()
    }

    fn join(world: &mut World, joint: impl Component, ends: [Entity; 2]) -> Entity {
        let entity = world.spawn(joint).id();
        world
            .resource_mut::<JointGraph>()
            .add_joint(JointGraphEdge::new(entity, ends[0], ends[1], false));
        entity
    }

    fn hinge(world: &mut World, ends: [Entity; 2], anchors: [Vec3; 2]) -> Entity {
        let joint = RevoluteJoint::new(ends[0], ends[1])
            .with_hinge_axis(Vec3::Z)
            .with_local_anchor1(anchors[0])
            .with_local_anchor2(anchors[1]);
        join(world, joint, ends)
    }

    fn close(left: f64, right: f64) {
        assert!((left - right).abs() < 1e-5, "{left} is not {right}");
    }

    /// Two hinged links of length 2 and 1, swinging in the XY plane, with their
    /// centres of mass halfway. Returns the ground, links and hinges.
    fn double_pendulum(world: &mut World, q1: f64, q2: f64) -> [Entity; 5] {
        world.init_resource::<JointGraph>();
        let along = |angle: f64| DVec3::new(angle.cos(), angle.sin(), 0.0);
        let elbow = 2.0 * along(q1);
        let ground = body(world, RigidBody::Static, DVec3::ZERO, 0.0, 1.0);
        let upper = body(world, RigidBody::Dynamic, along(q1), q1, 3.0);
        let lower = body(
            world,
            RigidBody::Dynamic,
            elbow + 0.5 * along(q1 + q2),
            q1 + q2,
            2.0,
        );
        let shoulder = hinge(world, [ground, upper], [Vec3::ZERO, -Vec3::X]);
        let elbow = hinge(world, [upper, lower], [Vec3::X, -0.5 * Vec3::X]);
        [ground, upper, lower, shoulder, elbow]
    }

    #[test]
    fn a_double_pendulum_matches_its_textbook_equations() {
        let (q1, q2) = (0.4_f64, -0.9_f64);
        let mut world = World::new();
        let [ground, _, lower, shoulder, elbow] = double_pendulum(&mut world, q1, q2);
        world.get_mut::<RevoluteJoint>(elbow).unwrap().armature = 0.25;
        let arm = Articulation::read(&world, lower, None).unwrap();
        assert_eq!(arm.base, ground);
        assert_eq!(
            arm.joints.iter().map(|j| j.entity).collect::<Vec<_>>(),
            [shoulder, elbow]
        );

        let (l1, l2, c1, c2, m1, m2) = (2.0, 1.0, 1.0, 0.5, 3.0, 2.0);
        let i = f64::from(INERTIA);
        let m22 = m2 * c2 * c2 + i;
        let m12 = m22 + m2 * l1 * c2 * q2.cos();
        let m11 = m1 * c1 * c1 + i + m22 + m2 * (l1 * l1 + 2.0 * l1 * c2 * q2.cos());
        let mass = arm.mass_matrix();
        close(mass[0][0], m11);
        close(mass[0][1], m12);
        close(mass[1][0], m12);
        close(mass[1][1], m22 + 0.25);

        let g = -GRAVITY.y;
        let load2 = -m2 * g * c2 * (q1 + q2).cos();
        let load1 = load2 - (m1 * c1 + m2 * l1) * g * q1.cos();
        let effort = arm.gravity_effort(&world).unwrap();
        close(effort[0], load1);
        close(effort[1], load2);
        close(joint_gravity_effort(&world, shoulder).unwrap(), load1);
        close(joint_gravity_effort(&world, elbow).unwrap(), load2);

        let tip = arm.jacobian(DVec3::X * 0.5);
        let end = (q1 + q2).sin_cos();
        close(tip[0].0.x, -l1 * q1.sin() - l2 * end.0);
        close(tip[0].0.y, l1 * q1.cos() + l2 * end.1);
        close(tip[1].0.x, -l2 * end.0);
        close(tip[1].0.y, l2 * end.1);
        close(tip[1].1.z, 1.0);
    }

    #[test]
    fn a_joint_authored_from_the_carried_side_keeps_its_own_sign() {
        let mut world = World::new();
        world.init_resource::<JointGraph>();
        let ground = body(&mut world, RigidBody::Static, DVec3::ZERO, 0.0, 1.0);
        let link = body(&mut world, RigidBody::Dynamic, DVec3::X, 0.0, 2.0);
        let joint = hinge(&mut world, [link, ground], [-Vec3::X, Vec3::ZERO]);
        // Raising the link lowers this joint's coordinate, so gravity raises it.
        close(joint_gravity_effort(&world, joint).unwrap(), 2.0 * 1.62);
        let arm = Articulation::read(&world, link, None).unwrap();
        close(arm.jacobian(DVec3::ZERO)[0].0.y, -1.0);
        close(arm.jacobian(DVec3::ZERO)[0].1.z, -1.0);
    }

    #[test]
    fn sliders_welds_and_side_branches_load_the_joints_that_carry_them() {
        let mut world = World::new();
        let [_, _, lower, shoulder, elbow] = double_pendulum(&mut world, 0.0, 0.0);
        let tool = body(&mut world, RigidBody::Dynamic, DVec3::X * 3.0, 0.0, 1.0);
        let ends = [lower, tool];
        join(
            &mut world,
            FixedJoint::new(lower, tool).with_local_anchor1(Vec3::X * 0.5),
            ends,
        );
        let finger = body(&mut world, RigidBody::Dynamic, DVec3::X * 3.0, 0.0, 0.5);
        let slider = PrismaticJoint::new(tool, finger)
            .with_slider_axis(DVec3::Y.as_vec3().into())
            .with_local_anchor1(Vec3::ZERO)
            .with_local_anchor2(Vec3::ZERO);
        let slider = join(&mut world, slider, [tool, finger]);
        let arm = Articulation::read(&world, tool, None).unwrap();
        assert_eq!(
            arm.joints.iter().map(|j| j.entity).collect::<Vec<_>>(),
            [shoulder, elbow, slider]
        );
        // The finger is beside the path to the tool: it cannot move it.
        assert_eq!(arm.jacobian(DVec3::ZERO)[2], (DVec3::ZERO, DVec3::ZERO));
        let mass = arm.mass_matrix();
        close(mass[2][2], 0.5);
        close(mass[0][2], 0.5 * 3.0);
        let effort = arm.gravity_effort(&world).unwrap();
        close(effort[2], -0.5 * 1.62);
        close(effort[0], -1.62 * (3.0 * 1.0 + 2.0 * 2.5 + 1.5 * 3.0));
    }

    #[test]
    fn chains_without_independent_coordinates_are_refused() {
        let read = |world: &World, body, base| Articulation::read(world, body, base).err();
        let mut world = World::new();
        let [ground, upper, lower, shoulder, elbow] = double_pendulum(&mut world, 0.4, 0.2);
        assert_eq!(
            read(&world, ground, None),
            Some(ArticulationError::NotDynamicBody(ground))
        );
        // Holding the upper link leaves the elbow alone.
        let arm = Articulation::read(&world, lower, Some(upper)).unwrap();
        assert_eq!(arm.joints.len(), 1);
        assert_eq!(arm.joints[0].entity, elbow);
        world.entity_mut(lower).remove::<LocalGravity>();
        assert_eq!(
            arm.gravity_effort(&world),
            Err(ArticulationError::NoGravity(lower))
        );

        world.entity_mut(shoulder).insert(JointDisabled);
        assert_eq!(read(&world, lower, None), Some(ArticulationError::NoBase));
        assert_eq!(
            read(&world, lower, Some(ground)),
            Some(ArticulationError::BaseNotJoined)
        );
        world.entity_mut(shoulder).remove::<JointDisabled>();

        let brace = hinge(&mut world, [ground, lower], [Vec3::X, Vec3::X]);
        assert_eq!(
            read(&world, lower, None),
            Some(ArticulationError::ClosedLoop(ground))
        );
        assert!(matches!(
            joint_gravity_effort(&world, elbow),
            Err(ArticulationError::ClosedLoop(_))
        ));
        world.entity_mut(brace).insert(JointDisabled);

        let ball = body(&mut world, RigidBody::Dynamic, DVec3::ZERO, 0.0, 1.0);
        let socket = avian3d::prelude::SphericalJoint::new(lower, ball);
        let socket = join(&mut world, socket, [lower, ball]);
        assert_eq!(
            read(&world, lower, None),
            Some(ArticulationError::UnsupportedJoint(socket))
        );
    }
}
