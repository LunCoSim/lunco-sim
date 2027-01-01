//! Live participation of rigid bodies, their joints and their collision shapes.
//!
//! Bodies that joints tie together take part together: a request that switches a
//! body names every movable body jointed to it, and the joints follow. A static
//! body is an anchor and keeps its own state.
use avian3d::prelude::*;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

#[derive(Component)]
pub(crate) struct InactiveBody;

#[derive(Component)]
pub(crate) struct InactiveBodyCollider;

/// A joint kept out of the solver because a body it ties is inactive.
#[derive(Component)]
pub(crate) struct InactiveBodyJoint;

/// Initialize an independent newly constructed body whose sole collider is on
/// the body entity. The constructing owner has validated its physical facts.
pub fn initialize_inactive_body(world: &mut World, entity: Entity) {
    world.entity_mut(entity).insert((
        InactiveBody,
        InactiveBodyCollider,
        RigidBodyDisabled,
        ColliderDisabled,
    ));
}

/// A validated transition consumed in the same exclusive World command.
pub struct PhysicsParticipation {
    bodies: Vec<(Entity, bool, Vec<Entity>)>,
    joints: Vec<(Entity, bool)>,
    colliders: Vec<(Entity, bool)>,
}

pub fn prepare(
    world: &mut World,
    bodies: &[(Entity, bool)],
    colliders: &[(Entity, bool)],
) -> Result<PhysicsParticipation, String> {
    use super::readiness::{RuntimeColliderDisabled, validate_participation_owner};
    let mut targets = HashMap::new();
    let mut body_colliders = HashSet::new();
    let mut plan = PhysicsParticipation {
        bodies: Vec::new(),
        joints: Vec::new(),
        colliders: Vec::new(),
    };
    for &(body, active) in bodies {
        if targets.insert(body, active).is_some() {
            return Err(format!("Repeated body {body:?}"));
        }
        if world.get::<RigidBody>(body).is_none() {
            return Err(format!("{body:?} has no admitted rigid body"));
        }
        validate_participation_owner(world, body)?;
        let inactive = world.get::<InactiveBody>(body).is_some();
        if world.get::<RigidBodyDisabled>(body).is_some() != inactive {
            return Err(format!("{body:?} is disabled by another physics owner"));
        }
        let colliders: Vec<_> = super::collider_entities(world, body).collect();
        for &collider in &colliders {
            validate_participation_owner(world, collider)?;
            body_colliders.insert(collider);
        }
        if active == inactive {
            plan.bodies.push((body, active, colliders));
        }
    }
    plan.joints = prepare_joints(world, &targets)?;
    let mut seen = HashSet::new();
    for &(shape, enabled) in colliders {
        if !seen.insert(shape) {
            return Err(format!("Repeated collider {shape:?}"));
        }
        if body_colliders.contains(&shape) {
            return Err(format!(
                "Collider {shape:?} is also controlled by a body in this transition"
            ));
        }
        if world.get::<Collider>(shape).is_none() {
            return Err(format!("{shape:?} has no admitted native collider"));
        }
        validate_participation_owner(world, shape)?;
        let body = world
            .get::<ColliderOf>(shape)
            .map_or(shape, |owner| owner.body);
        if world.get::<InactiveBody>(body).is_some() {
            return Err(format!("{body:?} is inactive"));
        }
        let owned = world.get::<RuntimeColliderDisabled>(shape).is_some();
        if world.get::<ColliderDisabled>(shape).is_some() != owned {
            return Err(format!("{shape:?} is controlled by another physics owner"));
        }
        if enabled == owned {
            plan.colliders.push((shape, enabled));
        }
    }
    Ok(plan)
}

/// The joints that change with `targets`, once every movable body they tie is
/// named with the same state.
fn prepare_joints(
    world: &mut World,
    targets: &HashMap<Entity, bool>,
) -> Result<Vec<(Entity, bool)>, String> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    // A joint that another owner disabled for good, such as a broken one, ties
    // nothing. One that is only held still does.
    let mut links = Vec::new();
    let mut query = world.query::<(
        Entity,
        &crate::PhysicsJointLink,
        Has<JointDisabled>,
        Has<InactiveBodyJoint>,
        Has<crate::JointBroken>,
    )>();
    for (joint, link, disabled, inactive, broken) in query.iter(world) {
        if !broken {
            links.push((joint, *link, disabled, inactive));
        }
    }
    links.sort_unstable_by_key(|(joint, ..)| joint.to_bits());
    let movable = |body: Entity| {
        world
            .get::<RigidBody>(body)
            .is_none_or(|kind| *kind != RigidBody::Static)
    };
    let mut group: Vec<Entity> = targets
        .keys()
        .copied()
        .filter(|body| movable(*body))
        .collect();
    group.sort_unstable_by_key(|body| body.to_bits());
    let mut reached: HashSet<Entity> = group.iter().copied().collect();
    let mut missing = Vec::new();
    let mut index = 0;
    while index < group.len() {
        for (_, link, ..) in &links {
            let next = if link.body0 == group[index] {
                link.body1
            } else if link.body1 == group[index] {
                link.body0
            } else {
                continue;
            };
            if movable(next) && reached.insert(next) {
                group.push(next);
                missing.push(name_of(world, next));
            }
        }
        index += 1;
    }
    if !missing.is_empty() {
        missing.sort();
        return Err(format!(
            "Bodies tied by joints change participation together; the request leaves out {}",
            missing.join(", ")
        ));
    }
    let mut plan = Vec::new();
    for (joint, link, disabled, inactive) in links {
        let states: Vec<bool> = [link.body0, link.body1]
            .into_iter()
            .filter_map(|body| targets.get(&body).copied())
            .collect();
        let Some(&active) = states.first() else {
            continue;
        };
        if states.iter().any(|state| *state != active) {
            return Err(format!(
                "{} and {} are tied by a joint and cannot get different states",
                name_of(world, link.body0),
                name_of(world, link.body1)
            ));
        }
        super::readiness::validate_participation_owner(world, joint)?;
        if world
            .get::<super::readiness::FrozenJointForReadiness>(joint)
            .is_some()
            || world.get::<crate::PhysicsJointPending>(joint).is_some()
            || world.get::<crate::PhysicsJointPrepared>(joint).is_some()
        {
            return Err(format!("{} is not ready yet", name_of(world, joint)));
        }
        // A joint disabled by its author stays disabled either way.
        if active == inactive && (active || !disabled) {
            plan.push((joint, active));
        }
    }
    Ok(plan)
}

fn name_of(world: &World, entity: Entity) -> String {
    world
        .get::<Name>(entity)
        .map_or_else(|| format!("{entity:?}"), |name| name.as_str().to_owned())
}

/// Recompute the bounds of a shape that returns to contact detection. Avian
/// leaves a disabled shape alone, so its stored bounds are those of the place
/// where it was switched off.
fn refresh_bounds(world: &mut World, collider: Entity) {
    if let Some(mut position) = world.get_mut::<Position>(collider) {
        position.set_changed();
    }
}

impl PhysicsParticipation {
    /// Take out what leaves, run `place`, and let in what returns.
    ///
    /// A pose written by `place` therefore belongs to a body that is in no
    /// island and touches nothing, for every body the transition names.
    pub fn apply(self, world: &mut World, place: impl FnOnce(&mut World)) {
        use super::readiness::RuntimeColliderDisabled;
        // A joint leaves the solver before the bodies it ties and returns after
        // them, so Avian's islands never hold a joint without its bodies.
        for (joint, _) in self.joints.iter().filter(|(_, active)| !active) {
            world
                .entity_mut(*joint)
                .insert((InactiveBodyJoint, JointDisabled));
        }
        for (body, _, colliders) in self.bodies.iter().filter(|(_, active, _)| !active) {
            for &collider in colliders {
                if world.get::<ColliderDisabled>(collider).is_none() {
                    world
                        .entity_mut(collider)
                        .insert((InactiveBodyCollider, ColliderDisabled));
                }
            }
            world
                .entity_mut(*body)
                .insert((InactiveBody, RigidBodyDisabled));
        }
        for (shape, _) in self.colliders.iter().filter(|(_, enabled)| !enabled) {
            world
                .entity_mut(*shape)
                .insert((RuntimeColliderDisabled, ColliderDisabled));
        }
        place(world);
        for (body, _, colliders) in self.bodies.iter().filter(|(_, active, _)| *active) {
            world
                .entity_mut(*body)
                .remove::<(InactiveBody, RigidBodyDisabled)>();
            for &collider in colliders {
                if world.get::<InactiveBodyCollider>(collider).is_some() {
                    world
                        .entity_mut(collider)
                        .remove::<(InactiveBodyCollider, ColliderDisabled)>();
                    refresh_bounds(world, collider);
                }
            }
        }
        for (joint, _) in self.joints.iter().filter(|(_, active)| *active) {
            world
                .entity_mut(*joint)
                .remove::<(InactiveBodyJoint, JointDisabled)>();
        }
        for (shape, _) in self.colliders.iter().filter(|(_, enabled)| *enabled) {
            world
                .entity_mut(*shape)
                .remove::<(RuntimeColliderDisabled, ColliderDisabled)>();
            refresh_bounds(world, *shape);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PhysicsJointLink;

    fn body(world: &mut World, name: &str, kind: RigidBody) -> Entity {
        world.spawn((Name::new(name.to_owned()), kind)).id()
    }

    fn is_out(world: &World, entity: Entity) -> bool {
        world.get::<RigidBodyDisabled>(entity).is_some()
            || world.get::<JointDisabled>(entity).is_some()
    }

    #[test]
    fn a_whole_jointed_assembly_switches_with_its_joints() {
        let mut world = World::new();
        let base = body(&mut world, "Base", RigidBody::Static);
        let [lower, upper] = ["Lower", "Upper"].map(|n| body(&mut world, n, RigidBody::Dynamic));
        let foot = world
            .spawn(PhysicsJointLink {
                body0: base,
                body1: lower,
            })
            .id();
        let hinge = world
            .spawn(PhysicsJointLink {
                body0: lower,
                body1: upper,
            })
            .id();
        let authored_off = world
            .spawn((
                PhysicsJointLink {
                    body0: lower,
                    body1: upper,
                },
                JointDisabled,
            ))
            .id();
        for active in [false, true] {
            prepare(&mut world, &[(lower, active), (upper, active)], &[])
                .unwrap()
                .apply(&mut world, |_| {});
            for entity in [lower, upper, foot, hinge] {
                assert_eq!(is_out(&world, entity), !active, "{entity:?}");
            }
            assert!(!is_out(&world, base) && is_out(&world, authored_off));
        }
    }

    #[test]
    fn a_part_of_an_assembly_is_refused_and_the_rest_is_named() {
        let mut world = World::new();
        let [lower, middle, upper] =
            ["Lower", "Middle", "Upper"].map(|n| body(&mut world, n, RigidBody::Dynamic));
        let hinge = world
            .spawn(PhysicsJointLink {
                body0: lower,
                body1: middle,
            })
            .id();
        world.spawn(PhysicsJointLink {
            body0: middle,
            body1: upper,
        });
        let error = prepare(&mut world, &[(lower, false)], &[]).err().unwrap();
        assert!(error.contains("leaves out Middle, Upper"), "{error}");
        let error = prepare(
            &mut world,
            &[(lower, false), (middle, true), (upper, true)],
            &[],
        )
        .err()
        .unwrap();
        assert!(error.contains("Lower and Middle"), "{error}");
        assert!(!is_out(&world, lower) && !is_out(&world, hinge));
        // A broken joint no longer ties its bodies.
        world
            .entity_mut(hinge)
            .insert((JointDisabled, crate::JointBroken));
        assert!(prepare(&mut world, &[(lower, false)], &[]).is_ok());
    }

    #[test]
    fn a_pose_is_written_while_the_body_is_out() {
        let mut world = World::new();
        let hull = body(&mut world, "Hull", RigidBody::Dynamic);
        for active in [false, true] {
            let plan = prepare(&mut world, &[(hull, active)], &[]).unwrap();
            let mut placed_out = false;
            plan.apply(&mut world, |world| placed_out = is_out(world, hull));
            assert!(placed_out, "active={active}");
            assert_eq!(is_out(&world, hull), !active);
        }
    }

    /// Avian recomputes the bounds of a static shape only when its `Position`
    /// changed since the last step, and it skips disabled shapes.
    #[test]
    fn a_returning_shape_gets_new_bounds() {
        let mut world = World::new();
        let shape = world
            .spawn((Collider::sphere(1.0), Position::default()))
            .id();
        let changed = |world: &World| {
            let entity = world.entity(shape);
            entity.get_ref::<Position>().unwrap().last_changed()
        };
        let before = changed(&world);
        for enabled in [false, true] {
            world.increment_change_tick();
            prepare(&mut world, &[], &[(shape, enabled)])
                .unwrap()
                .apply(&mut world, |_| {});
            assert_eq!(changed(&world) != before, enabled);
        }
    }
}
