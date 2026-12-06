//! Turning readiness decisions into physics.
//!
//! [`lunco_readiness`] answers *what is pending and what should that freeze*.
//! This module is the half that actually freezes it, and it is the only place
//! that knows a decision has anything to do with rigid bodies.
//!
//! Two effects, matching the two scopes of [`Action`](lunco_readiness::Action):
//!
//! - **World** — [`ReadinessState::world_hold`] raises the
//!   [`PhysicsHolds::READINESS`] hold, projected to shared simulation admission and `Time<Physics>`.
//!   Physics, Modelica and simulation timers wait together. Preparation and
//!   presentation work continue on their owning schedules.
//! - **Entity** — an entity marked [`HeldForReadiness`] has its rigid bodies and
//!   its colliders disabled, itself, throughout its subtree, and across the
//!   dynamic bodies jointed to them.
//!
//! # Why both components
//!
//! `RigidBodyDisabled` alone is not enough, and avian says so: *"this component
//! does not disable collision detection or spatial queries for colliders attached
//! to the rigid body."* A body frozen with only that still pushes its neighbours
//! around — an object that is not ready would shove a rover off a ramp while
//! standing perfectly still itself. `ColliderDisabled` is what makes it
//! non-interacting as well as non-moving.
//!
//! # Why the whole jointed object
//!
//! A USD vehicle is not one entity. Its colliders are child prims and its wheels
//! are separate bodies joined to the hull. Freezing only the root would leave the
//! wheels simulating against a hull that cannot respond. The same holds across
//! subtrees: a rover fixed to a lander deck by a scene-level joint is part of
//! the lander's object, so a held root freezes its subtree and the dynamic joint
//! island of every body in it.
//!
//! # Why a reconcile, not an observer
//!
//! The entities that need holding are the ones that were just spawned, and a
//! spawn is not atomic — colliders, joints and child bodies land over the next
//! several frames. An observer on `Add` would run once, before most of the
//! subtree existed, and freeze a fraction of it. The reconcile runs every frame
//! and is idempotent, so a child that appears three frames late is frozen on the
//! frame it appears.
//!
//! # Forces
//!
//! A frozen body must not accumulate force while disabled. Native integration
//! consumes forces only for admitted active solver bodies; retaining force over
//! a readiness hold would discharge it on release.
//!
//! The rule that prevents it is one line and belongs to every force producer:
//! **apply force only to bodies the solver will integrate.** [`Integrable`] is
//! that filter, and `lunco-environment`, `lunco-cosim` and `lunco-mobility` build
//! their force queries from it.

#[cfg(test)]
use lunco_core::AppSceneExt;

use avian3d::prelude::*;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use lunco_readiness::{HeldForReadiness, ReadinessSet, ReadinessState};

use crate::PhysicsHolds;

/// Query filter for a rigid body the solver will integrate this tick.
///
/// **Every system that applies force, torque, impulse or acceleration must build
/// its query from this.** A body that is disabled — because it is
/// [held for readiness](HeldForReadiness), or for any other reason — never has
/// its accumulators cleared, so force applied to it is stored rather than spent,
/// and lands in full on the one step that eventually runs.
pub type Integrable = (With<RigidBody>, Without<RigidBodyDisabled>);

/// Marks one entity that this module disabled, and what it disabled — so release
/// restores exactly what was taken and nothing else.
///
/// The precision matters: a body may already be disabled for its own reasons
/// (authored that way, disabled by a script). Recording what *we* inserted means
/// releasing a readiness hold never re-enables something somebody else switched
/// off.
#[derive(Component, Debug, Clone, Copy)]
pub struct FrozenForReadiness {
    /// The [`HeldForReadiness`] entity this freeze belongs to. A subtree is
    /// released as a unit, keyed on its root.
    pub owner: Entity,
    /// This module inserted `RigidBodyDisabled` here.
    body: bool,
    /// This module inserted `ColliderDisabled` here.
    collider: bool,
}

/// A native collider disabled by a live control command. This ownership is
/// independent of readiness and escape containment.
#[derive(Component)]
pub struct RuntimeColliderDisabled;

pub(crate) fn validate_participation_owner(world: &World, entity: Entity) -> Result<(), String> {
    let mut ancestor = entity;
    for depth in 0..lunco_spatial::coords::MAX_SPATIAL_HIERARCHY_DEPTH {
        if world.get::<crate::PhysicsObjectPaused>(ancestor).is_some() {
            return Err(format!("{entity:?} is paused by physics containment"));
        }
        if world.get::<HeldForReadiness>(ancestor).is_some()
            || world.get::<FrozenForReadiness>(ancestor).is_some()
        {
            return Err(format!("{entity:?} is held for physics readiness"));
        }
        let Some(parent) = world.get::<ChildOf>(ancestor) else {
            break;
        };
        if depth + 1 == lunco_spatial::coords::MAX_SPATIAL_HIERARCHY_DEPTH {
            return Err(format!(
                "{entity:?} has excessive or cyclic collider ancestry"
            ));
        }
        ancestor = parent.parent();
    }
    Ok(())
}

/// Marks a joint that readiness disabled along with its owning subtree.
///
/// Avian keeps joints in the same simulation-island bookkeeping as bodies. A
/// body cannot be removed from an island while one of its joints is still
/// linked there: the later joint removal would underflow the island's joint
/// count. This marker lets release restore only the joints this module took,
/// and lets release happen after the bodies have been admitted again. Initial
/// joint-island membership retains these readiness-owned mechanical links.
#[derive(Component, Debug, Clone, Copy)]
pub struct FrozenJointForReadiness {
    /// The [`HeldForReadiness`] entity that owns this freeze.
    pub(crate) owner: Entity,
}

/// Project [`ReadinessState::world_hold`] onto [`PhysicsHolds`].
///
/// Change-guarded, so it writes only on an edge and a readiness hold composes
/// with every other hold rather than fighting them: physics runs when the whole
/// set is empty, and readiness is one member of that set.
pub fn apply_world_readiness_hold(state: Res<ReadinessState>, mut holds: ResMut<PhysicsHolds>) {
    if holds.holds(PhysicsHolds::READINESS) != state.world_hold {
        holds.set(PhysicsHolds::READINESS, state.world_hold);
    }
}

/// Disable bodies and colliders under every [`HeldForReadiness`] root, and
/// re-enable them when the mark clears.
///
/// A held root claims its subtree and every dynamic body jointed to a body in
/// that subtree, with the joints between them. A held lander therefore holds the
/// rover fixed to its deck by a scene-level joint: the two stop and resume
/// together instead of the rover moving on while its attachment is suspended.
/// Static and kinematic anchors end the traversal, as for object pauses.
///
/// When roots overlap, the first held root in entity order owns a claimed
/// entity, and a frozen entity stays frozen while any held root still claims it.
///
/// Idempotent — safe (and intended) to run every frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_frozen_subtrees(
    held: Query<Entity, With<HeldForReadiness>>,
    children: Query<&Children>,
    body_modes: Query<(Entity, &RigidBody)>,
    links: Query<(
        Entity,
        &crate::PhysicsJointLink,
        Has<JointDisabled>,
        Option<&FrozenJointForReadiness>,
    )>,
    bodies: Query<(), (With<RigidBody>, Without<RigidBodyDisabled>)>,
    colliders: Query<(), (With<Collider>, Without<ColliderDisabled>)>,
    joints: Query<
        (),
        (
            With<avian3d::dynamics::joints::joint_graph::JointComponentId>,
            Without<JointDisabled>,
        ),
    >,
    frozen: Query<(Entity, &FrozenForReadiness)>,
    object_paused: Query<(), With<crate::escape::PhysicsObjectPaused>>,
    runtime_disabled: Query<(), With<RuntimeColliderDisabled>>,
    mut commands: Commands,
) {
    let mut roots: Vec<Entity> = held.iter().collect();
    roots.sort_unstable_by_key(|entity| entity.to_bits());

    // Claimed entity -> the held root that owns it this frame.
    let mut claimed = EntityHashMap::<Entity>::default();
    let mut claimed_joints = EntityHashMap::<Entity>::default();
    if !roots.is_empty() {
        // Joints this module froze still join their bodies into one object.
        let live_links: Vec<_> = links
            .iter()
            .filter(|(_, _, disabled, readiness)| !disabled || readiness.is_some())
            .map(|(joint, link, _, _)| (joint, link.body0, link.body1))
            .collect();
        let dynamic_bodies = body_modes
            .iter()
            .filter_map(|(entity, mode)| matches!(mode, RigidBody::Dynamic).then_some(entity));
        let islands = crate::dynamic_joint_islands(
            dynamic_bodies,
            live_links.iter().map(|(_, body0, body1)| (*body0, *body1)),
        );
        let mut island_of = EntityHashMap::<usize>::default();
        for (index, island) in islands.iter().enumerate() {
            for body in island {
                island_of.insert(*body, index);
            }
        }

        for root in roots.iter().copied() {
            let mut visited = EntityHashSet::default();
            let mut pending = vec![root];
            let mut members = EntityHashSet::default();
            while let Some(top) = pending.pop() {
                if !visited.insert(top) {
                    continue;
                }
                for entity in std::iter::once(top).chain(children.iter_descendants(top)) {
                    visited.insert(entity);
                    claimed.entry(entity).or_insert(root);
                    let Some(index) = island_of.get(&entity) else {
                        continue;
                    };
                    for member in &islands[*index] {
                        if members.insert(*member) && !visited.contains(member) {
                            pending.push(*member);
                        }
                    }
                }
            }
            for (joint, body0, body1) in &live_links {
                if members.contains(body0) || members.contains(body1) {
                    claimed_joints.entry(*joint).or_insert(root);
                }
            }
            // Joints inside the claimed subtrees, including any without a link.
            for entity in &visited {
                if joints.contains(*entity) {
                    claimed_joints.entry(*entity).or_insert(root);
                }
            }
        }
    }

    // ── Freeze: every claimed joint, body and collider not frozen yet ────────
    // Retire joints BEFORE disabling either endpoint. Avian removes a disabled
    // joint from the island immediately; the body can then leave the island
    // without leaving a dangling joint edge behind. The command order is
    // intentional and the chained systems below provide the matching release
    // boundary.
    let mut joints_to_freeze = Vec::new();
    let mut joint_owners = Vec::new();
    let mut claimed_joint_list: Vec<_> = claimed_joints.iter().map(|(j, r)| (*j, *r)).collect();
    claimed_joint_list.sort_unstable_by_key(|(joint, _)| joint.to_bits());
    for (joint, root) in claimed_joint_list {
        if joints.contains(joint) {
            joints_to_freeze.push((
                joint,
                (JointDisabled, FrozenJointForReadiness { owner: root }),
            ));
        } else if links
            .get(joint)
            .ok()
            .and_then(|(_, _, _, record)| record)
            .is_some_and(|record| record.owner != root)
        {
            joint_owners.push((joint, FrozenJointForReadiness { owner: root }));
        }
    }

    let mut bodies_to_freeze = Vec::new();
    let mut colliders_to_freeze = Vec::new();
    let mut freeze_records = Vec::new();
    let mut claimed_list: Vec<_> = claimed.iter().map(|(e, r)| (*e, *r)).collect();
    claimed_list.sort_unstable_by_key(|(entity, _)| entity.to_bits());
    for (entity, root) in claimed_list {
        let body = bodies.contains(entity);
        let collider = colliders.contains(entity);
        let prior = frozen.get(entity).ok().map(|(_, f)| *f);
        if !body && !collider && prior.is_none_or(|f| f.owner == root) {
            continue;
        }
        if body {
            bodies_to_freeze.push((entity, RigidBodyDisabled));
        }
        if collider {
            colliders_to_freeze.push((entity, ColliderDisabled));
        }
        // Merge rather than overwrite: on a later frame this entity may gain
        // a collider it did not have when its body was first frozen, and the
        // record must remember both so release undoes both.
        freeze_records.push((
            entity,
            FrozenForReadiness {
                owner: root,
                body: body || prior.is_some_and(|f| f.body),
                collider: collider || prior.is_some_and(|f| f.collider),
            },
        ));
    }

    // Preserve joint-before-body ordering, then apply repeated component types
    // through Bevy's fallible batch path in entity order.
    if !joints_to_freeze.is_empty() {
        commands.try_insert_batch(joints_to_freeze);
    }
    if !joint_owners.is_empty() {
        commands.try_insert_batch(joint_owners);
    }
    if !bodies_to_freeze.is_empty() {
        commands.try_insert_batch(bodies_to_freeze);
    }
    if !colliders_to_freeze.is_empty() {
        commands.try_insert_batch(colliders_to_freeze);
    }
    if !freeze_records.is_empty() {
        commands.try_insert_batch(freeze_records);
    }

    // ── Release: anything no held root claims any more ───────────────────────
    for (entity, record) in &frozen {
        if claimed.contains_key(&entity) {
            continue;
        }
        let mut e = commands.entity(entity);
        if record.body && !object_paused.contains(entity) {
            e.try_remove::<RigidBodyDisabled>();
            // A held body was at rest only because it was frozen. Restart its
            // rest timer so the island cannot fall asleep on its first released
            // step with the time it spent frozen; changing the timer also wakes it.
            e.try_insert(avian3d::prelude::SleepTimer(0.0));
        }
        if record.collider && !object_paused.contains(entity) && !runtime_disabled.contains(entity)
        {
            e.try_remove::<ColliderDisabled>();
        }
        e.try_remove::<FrozenForReadiness>();
    }
}

/// Re-enable joints after [`reconcile_frozen_subtrees`] has restored bodies.
///
/// This is a separate chained system rather than another command in the
/// reconcile loop: Avian's `Remove<JointDisabled>` observer immediately adds
/// the edge back to the island, so all endpoint `RigidBodyDisabled` removals
/// must have been applied first.
fn release_frozen_joints(
    held: Query<Entity, With<HeldForReadiness>>,
    frozen: Query<(Entity, &FrozenJointForReadiness)>,
    object_paused: Query<(), With<crate::escape::PhysicsObjectPaused>>,
    mut commands: Commands,
) {
    for (entity, record) in &frozen {
        if held.contains(record.owner) {
            continue;
        }
        let mut joint = commands.entity(entity);
        if !object_paused.contains(entity) {
            joint.try_remove::<JointDisabled>();
        }
        joint.try_remove::<FrozenJointForReadiness>();
    }
}

/// Installs the physics side of readiness. Added by [`crate::PhysicsGatePlugin`],
/// so whoever owns physics owns the enforcement of a readiness decision.
pub struct ReadinessEffectPlugin;

impl Plugin for ReadinessEffectPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_readiness::ReadinessPlugin>() {
            app.add_plugins(lunco_readiness::ReadinessPlugin);
        }
        app.add_systems(
            PreUpdate,
            (
                apply_world_readiness_hold,
                reconcile_frozen_subtrees,
                release_frozen_joints,
            )
                .chain()
                // After the decision they enforce, and before
                // `apply_physics_holds` projects the hold set onto the clock.
                .after(ReadinessSet)
                .before(crate::apply_physics_holds),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_readiness::{ReadinessRegistry, Subject, kinds};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core_runtime::SimTick>()
            .init_scene_resource::<PhysicsHolds>()
            .init_resource::<Time<Physics>>()
            .add_plugins(ReadinessEffectPlugin);
        app
    }

    /// A vehicle is a subtree, so freezing must reach the child collider — the
    /// hull would otherwise stand still while its wheels kept simulating.
    #[test]
    fn a_held_subtree_is_disabled_and_restored_as_a_unit() {
        let mut app = app();
        let hull = app
            .world_mut()
            .spawn((RigidBody::Dynamic, Collider::sphere(1.0)))
            .id();
        let wheel = app
            .world_mut()
            .spawn((RigidBody::Dynamic, Collider::sphere(0.3), ChildOf(hull)))
            .id();

        let ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(hull),
            kinds::PROGRAM_COMPILE,
            "guidance",
        );
        app.update();

        for e in [hull, wheel] {
            assert!(
                app.world().entity(e).contains::<RigidBodyDisabled>(),
                "{e} should not move while its program is compiling"
            );
            assert!(
                app.world().entity(e).contains::<ColliderDisabled>(),
                "{e} should not push anything either"
            );
        }

        // Time spent frozen is not rest.
        for e in [hull, wheel] {
            app.world_mut().entity_mut(e).insert(SleepTimer(1.0));
        }
        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(ticket);
        app.update();

        for e in [hull, wheel] {
            assert!(!app.world().entity(e).contains::<RigidBodyDisabled>());
            assert!(!app.world().entity(e).contains::<ColliderDisabled>());
            assert!(!app.world().entity(e).contains::<FrozenForReadiness>());
            assert_eq!(
                app.world().get::<SleepTimer>(e).map(|timer| timer.0),
                Some(0.0)
            );
        }
    }

    /// A body somebody else disabled must still be disabled after a readiness
    /// hold comes and goes. Release restores what this module took, not whatever
    /// it happens to find.
    #[test]
    fn release_does_not_re_enable_a_body_disabled_by_someone_else() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn((RigidBody::Dynamic, Collider::sphere(1.0), RigidBodyDisabled))
            .id();

        let ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(e),
            kinds::PROGRAM_COMPILE,
            "x",
        );
        app.update();
        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(ticket);
        app.update();

        assert!(
            app.world().entity(e).contains::<RigidBodyDisabled>(),
            "the pre-existing disable is not ours to lift"
        );
        assert!(
            !app.world().entity(e).contains::<ColliderDisabled>(),
            "the collider disable WAS ours, and is lifted"
        );
    }

    /// Part of the subtree can arrive after the freeze — that is the normal
    /// spawn, not an edge case — and must be frozen when it does.
    #[test]
    fn a_child_spawned_after_the_freeze_is_frozen_too() {
        let mut app = app();
        let hull = app.world_mut().spawn(RigidBody::Dynamic).id();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(hull),
            kinds::PROGRAM_COMPILE,
            "x",
        );
        app.update();

        let late = app
            .world_mut()
            .spawn((RigidBody::Dynamic, Collider::sphere(0.2), ChildOf(hull)))
            .id();
        app.update();

        assert!(app.world().entity(late).contains::<RigidBodyDisabled>());
        assert!(app.world().entity(late).contains::<ColliderDisabled>());
    }

    /// A held joint must leave Avian's graph before its body leaves the island,
    /// and must only be re-admitted after the body is restored. This uses the
    /// graph's required marker directly so the test stays focused on the
    /// readiness ordering rather than solver integration.
    #[test]
    fn a_held_joint_is_disabled_and_restored_after_its_body() {
        let mut app = app();
        let body = app
            .world_mut()
            .spawn((RigidBody::Dynamic, Collider::sphere(1.0)))
            .id();
        let other = app.world_mut().spawn(RigidBody::Dynamic).id();
        let joint = app
            .world_mut()
            .spawn((
                RevoluteJoint::new(body, other),
                avian3d::dynamics::joints::joint_graph::JointComponentId::new(),
                ChildOf(body),
            ))
            .id();

        let ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(body),
            kinds::PROGRAM_COMPILE,
            "jointed vehicle",
        );
        app.update();

        assert!(app.world().entity(body).contains::<RigidBodyDisabled>());
        assert!(app.world().entity(joint).contains::<JointDisabled>());
        assert!(
            app.world()
                .entity(joint)
                .contains::<FrozenJointForReadiness>()
        );

        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(ticket);
        app.update();

        assert!(!app.world().entity(body).contains::<RigidBodyDisabled>());
        assert!(!app.world().entity(joint).contains::<JointDisabled>());
        assert!(
            !app.world()
                .entity(joint)
                .contains::<FrozenJointForReadiness>()
        );
    }

    /// A body jointed to a held vehicle from outside its subtree — a rover fixed
    /// to a lander deck by a scene-level joint — is held with it. Otherwise the
    /// rover keeps moving while its attachment is suspended and the joint snaps
    /// it back on release.
    #[test]
    fn a_body_jointed_from_outside_the_subtree_is_held_with_it() {
        let mut app = app();
        let lander = app.world_mut().spawn(RigidBody::Dynamic).id();
        let rover = app.world_mut().spawn(RigidBody::Dynamic).id();
        let rover_collider = app
            .world_mut()
            .spawn((Collider::sphere(0.3), ChildOf(rover)))
            .id();
        let adapter = app
            .world_mut()
            .spawn((
                FixedJoint::new(lander, rover),
                avian3d::dynamics::joints::joint_graph::JointComponentId::new(),
                crate::PhysicsJointLink {
                    body0: lander,
                    body1: rover,
                },
            ))
            .id();

        let lander_ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(lander),
            kinds::PROGRAM_COMPILE,
            "propulsion",
        );
        let rover_ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(rover),
            kinds::PROGRAM_COMPILE,
            "route",
        );
        app.update();

        assert!(app.world().entity(rover).contains::<RigidBodyDisabled>());
        assert!(
            app.world()
                .entity(rover_collider)
                .contains::<ColliderDisabled>()
        );
        assert!(app.world().entity(adapter).contains::<JointDisabled>());

        // Either hold alone still holds the whole object.
        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(rover_ticket);
        app.update();
        for e in [lander, rover] {
            assert!(
                app.world().entity(e).contains::<RigidBodyDisabled>(),
                "{e} is still claimed by the lander's hold"
            );
        }
        assert!(app.world().entity(adapter).contains::<JointDisabled>());

        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(lander_ticket);
        app.update();
        for e in [lander, rover] {
            assert!(!app.world().entity(e).contains::<RigidBodyDisabled>());
            assert!(!app.world().entity(e).contains::<FrozenForReadiness>());
        }
        assert!(
            !app.world()
                .entity(rover_collider)
                .contains::<ColliderDisabled>()
        );
        assert!(!app.world().entity(adapter).contains::<JointDisabled>());
        assert!(
            !app.world()
                .entity(adapter)
                .contains::<FrozenJointForReadiness>()
        );
    }

    /// A world-scoped wait pauses the physics clock through the ordinary hold
    /// set, and releases it without touching anyone else's hold.
    #[test]
    fn a_world_wait_holds_physics_and_composes_with_other_holds() {
        let mut app = app();
        app.world_mut()
            .resource_mut::<PhysicsHolds>()
            .set(PhysicsHolds::TERRAIN_READY, true);

        let ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::World,
            kinds::SCENE_LOAD,
            "scene.usda",
        );
        app.update();
        assert!(
            app.world()
                .resource::<PhysicsHolds>()
                .holds(PhysicsHolds::READINESS)
        );

        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(ticket);
        app.update();
        let holds = app.world().resource::<PhysicsHolds>();
        assert!(!holds.holds(PhysicsHolds::READINESS));
        assert!(
            holds.holds(PhysicsHolds::TERRAIN_READY),
            "releasing readiness must not release the terrain bake"
        );
    }
}
