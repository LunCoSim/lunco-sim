//! The simulation's joints, presented as topology for the window.
//!
//! The window runs no physics, but its camera follow excludes the followed
//! vessel's whole joint island from its casts, and it walks Avian joints to
//! find that island. The simulation sends each joint with its two bodies named
//! by [`GlobalEntityId`]; the window places a copy of the joint component on its
//! own bodies. Without Avian's joint plugin the copy is inert: it is read as
//! connectivity and never solved. As in the simulation, the copy sits on the
//! joint's own prim entity, where the joint's ports are presented; a joint
//! without an identity is a child of its first body, so it retires with that
//! body's scene. A joint the simulation removes, or whose bodies lose their
//! identity, is removed here as well.

use super::{
    FeedApply, FeedMessage, PresentationFeed, held_rows::HeldRows, publish_presentation_feed,
};
use avian3d::prelude::{DistanceJoint, FixedJoint, PrismaticJoint, RevoluteJoint, SphericalJoint};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use lunco_core::GlobalEntityId;

/// One Avian joint, of whichever type the simulation authored.
#[derive(Clone, PartialEq)]
enum MirroredJoint {
    Fixed(FixedJoint),
    Revolute(RevoluteJoint),
    Prismatic(PrismaticJoint),
    Spherical(SphericalJoint),
    Distance(DistanceJoint),
}

impl MirroredJoint {
    fn bodies(&self) -> [Entity; 2] {
        match self {
            Self::Fixed(joint) => [joint.body1, joint.body2],
            Self::Revolute(joint) => [joint.body1, joint.body2],
            Self::Prismatic(joint) => [joint.body1, joint.body2],
            Self::Spherical(joint) => [joint.body1, joint.body2],
            Self::Distance(joint) => [joint.body1, joint.body2],
        }
    }

    /// Remove the joint of this type from `entity`.
    fn remover(&self) -> fn(&mut EntityWorldMut) {
        fn remove<J: Component>(entity: &mut EntityWorldMut) {
            entity.remove::<J>();
        }
        match self {
            Self::Fixed(_) => remove::<FixedJoint>,
            Self::Revolute(_) => remove::<RevoluteJoint>,
            Self::Prismatic(_) => remove::<PrismaticJoint>,
            Self::Spherical(_) => remove::<SphericalJoint>,
            Self::Distance(_) => remove::<DistanceJoint>,
        }
    }

    /// Insert this joint on `entity`, between this World's `bodies`.
    fn insert_between(self, entity: &mut EntityWorldMut, [body1, body2]: [Entity; 2]) {
        macro_rules! place {
            ($joint:ident) => {{
                let mut joint = $joint;
                joint.body1 = body1;
                joint.body2 = body2;
                entity.insert(joint);
            }};
        }
        match self {
            Self::Fixed(joint) => place!(joint),
            Self::Revolute(joint) => place!(joint),
            Self::Prismatic(joint) => place!(joint),
            Self::Spherical(joint) => place!(joint),
            Self::Distance(joint) => place!(joint),
        }
    }
}

#[derive(Clone)]
struct JointLink {
    /// Identity of the entity that carries the joint, when it has one.
    holder: Option<GlobalEntityId>,
    bodies: [GlobalEntityId; 2],
    joint: MirroredJoint,
}

enum JointRow {
    Link(JointLink),
    Removed,
}

/// What the simulation last sent for one joint entity. Its physics step marks
/// joints changed without changing them, so a joint is compared by value: each
/// resend makes the window rebuild the topology its camera reads.
struct SentJoint {
    key: u64,
    joint: MirroredJoint,
    holder: Option<GlobalEntityId>,
    bodies: [GlobalEntityId; 2],
}

/// Present the simulation's joint topology to the window's queries.
pub fn mirror_query_joints_to_presentation(app: &mut App) {
    app.add_systems(Last, send_query_joints.before(publish_presentation_feed));
}

#[allow(clippy::type_complexity)]
fn send_query_joints(
    fixed: Query<(Entity, Ref<FixedJoint>)>,
    revolute: Query<(Entity, Ref<RevoluteJoint>)>,
    prismatic: Query<(Entity, Ref<PrismaticJoint>)>,
    spherical: Query<(Entity, Ref<SphericalJoint>)>,
    distance: Query<(Entity, Ref<DistanceJoint>)>,
    ids: Query<&GlobalEntityId>,
    mut sent: Local<HashMap<Entity, SentJoint>>,
    mut next_key: Local<u64>,
    mut feed: ResMut<PresentationFeed>,
) {
    let mut current: Vec<(Entity, bool, MirroredJoint)> = Vec::new();
    current.extend(
        fixed
            .iter()
            .map(|(e, j)| (e, j.is_changed(), MirroredJoint::Fixed((*j).clone()))),
    );
    current.extend(
        revolute
            .iter()
            .map(|(e, j)| (e, j.is_changed(), MirroredJoint::Revolute((*j).clone()))),
    );
    current.extend(
        prismatic
            .iter()
            .map(|(e, j)| (e, j.is_changed(), MirroredJoint::Prismatic((*j).clone()))),
    );
    current.extend(
        spherical
            .iter()
            .map(|(e, j)| (e, j.is_changed(), MirroredJoint::Spherical((*j).clone()))),
    );
    current.extend(
        distance
            .iter()
            .map(|(e, j)| (e, j.is_changed(), MirroredJoint::Distance((*j).clone()))),
    );

    let mut rows: Vec<(u64, JointRow)> = Vec::new();
    let mut live = bevy::platform::collections::HashSet::new();
    for (entity, changed, joint) in current {
        let [body1, body2] = joint.bodies();
        // A body the window cannot name has no replica to join; the joint
        // is sent once both bodies carry their identity.
        let (Ok(id1), Ok(id2)) = (ids.get(body1), ids.get(body2)) else {
            if let Some(previous) = sent.remove(&entity) {
                rows.push((previous.key, JointRow::Removed));
            }
            continue;
        };
        live.insert(entity);
        let bodies = [*id1, *id2];
        let holder = ids.get(entity).ok().copied();
        if let Some(previous) = sent.get(&entity)
            && previous.bodies == bodies
            && previous.holder == holder
            && (!changed || previous.joint == joint)
        {
            continue;
        }
        let key = match sent.get(&entity) {
            Some(previous) => previous.key,
            None => {
                *next_key += 1;
                *next_key
            }
        };
        sent.insert(
            entity,
            SentJoint {
                key,
                joint: joint.clone(),
                holder,
                bodies,
            },
        );
        rows.push((
            key,
            JointRow::Link(JointLink {
                holder,
                bodies,
                joint,
            }),
        ));
    }
    sent.retain(|entity, previous| {
        let keep = live.contains(entity);
        if !keep {
            rows.push((previous.key, JointRow::Removed));
        }
        keep
    });
    if rows.is_empty() {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| apply_query_joints(world, rows),
    ))));
}

/// One joint copy: the entity that holds it, and how to take it off a prim
/// entity that outlives it. `None` marks an entity spawned for the joint.
struct Presented {
    entity: Entity,
    bodies: [Entity; 2],
    remove: Option<fn(&mut EntityWorldMut)>,
}

/// The simulation's joints and the window's copy of each one whose bodies are
/// bound.
#[derive(Resource, Default)]
struct QueryJointReplicas {
    links: HeldRows<u64, JointLink>,
    presented: HashMap<u64, Presented>,
}

fn apply_query_joints(world: &mut World, rows: Vec<(u64, JointRow)>) {
    if !world.contains_resource::<QueryJointReplicas>() {
        world.init_resource::<QueryJointReplicas>();
        world.add_observer(apply_query_joints_on_bind);
    }
    for (key, row) in rows {
        let mut replicas = world.resource_mut::<QueryJointReplicas>();
        match row {
            JointRow::Link(link) => {
                let ids = link.bodies.into_iter().chain(link.holder);
                replicas.links.hold(key, link, ids);
            }
            JointRow::Removed => replicas.links.release(&key),
        }
        retire_joint(world, key);
        present_joint(world, key);
    }
}

fn resolve(world: &World, id: &GlobalEntityId) -> Option<Entity> {
    world
        .resource::<lunco_core::GlobalEntityIndex>()
        .resolve(id)
        .filter(|entity| world.get_entity(*entity).is_ok())
}

/// Copy the joint held under `key`, once its bodies and its own prim are bound.
fn present_joint(world: &mut World, key: u64) {
    let Some(link) = world
        .resource::<QueryJointReplicas>()
        .links
        .get(&key)
        .cloned()
    else {
        return;
    };
    let [Some(body1), Some(body2)] = link.bodies.map(|id| resolve(world, &id)) else {
        return;
    };
    let presented = match link.holder {
        Some(holder) => {
            let Some(entity) = resolve(world, &holder) else {
                return;
            };
            let remove = link.joint.remover();
            link.joint
                .insert_between(&mut world.entity_mut(entity), [body1, body2]);
            Presented {
                entity,
                bodies: [body1, body2],
                remove: Some(remove),
            }
        }
        None => {
            let mut entity = world.spawn((Name::new("Presented joint"), ChildOf(body1)));
            link.joint.insert_between(&mut entity, [body1, body2]);
            Presented {
                entity: entity.id(),
                bodies: [body1, body2],
                remove: None,
            }
        }
    };
    world
        .resource_mut::<QueryJointReplicas>()
        .presented
        .insert(key, presented);
}

fn retire_joint(world: &mut World, key: u64) {
    let mut replicas = world.resource_mut::<QueryJointReplicas>();
    if let Some(presented) = replicas.presented.remove(&key)
        && let Ok(mut entity) = world.get_entity_mut(presented.entity)
    {
        match presented.remove {
            Some(remove) => remove(&mut entity),
            None => entity.despawn(),
        }
    }
}

/// Present the joints that name this identity on the entity it binds to.
fn apply_query_joints_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        for key in world.resource::<QueryJointReplicas>().links.naming(id) {
            let current = world
                .resource::<QueryJointReplicas>()
                .presented
                .get(&key)
                .is_some_and(|presented| {
                    presented.entity == entity || presented.bodies.contains(&entity)
                });
            if !current {
                retire_joint(world, key);
                present_joint(world, key);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::Receiver;

    fn mirror() -> (App, App, Receiver<FeedMessage>) {
        let (end, link) = super::super::presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .add_systems(Update, send_query_joints);
        let mut window = App::new();
        window.init_resource::<lunco_core::GlobalEntityIndex>();
        (simulation, window, link.receiver)
    }

    fn publish(simulation: &mut App, window: &mut App, receiver: &Receiver<FeedMessage>) {
        simulation.update();
        let world = window.world_mut();
        while let Ok(message) = receiver.try_recv() {
            if let FeedMessage::Apply(apply) = message {
                (apply.0)(world);
            }
        }
        world.flush();
    }

    fn presented(window: &mut App) -> Vec<(Entity, FixedJoint)> {
        let world = window.world_mut();
        let mut joints = world.query::<(&ChildOf, &FixedJoint)>();
        joints
            .iter(world)
            .map(|(parent, joint)| (parent.parent(), joint.clone()))
            .collect()
    }

    #[test]
    fn the_window_joins_its_bodies_as_the_simulation_does() {
        let (mut simulation, mut window, receiver) = mirror();
        let lander = simulation
            .world_mut()
            .spawn(GlobalEntityId::from_raw(1))
            .id();
        let payload = simulation
            .world_mut()
            .spawn(GlobalEntityId::from_raw(2))
            .id();
        let joint = simulation
            .world_mut()
            .spawn(FixedJoint::new(lander, payload))
            .id();
        let window_lander = window.world_mut().spawn(GlobalEntityId::from_raw(1)).id();
        window.world_mut().flush();

        // The payload is not bound in the window yet: the joint waits for it.
        publish(&mut simulation, &mut window, &receiver);
        assert!(presented(&mut window).is_empty());

        let window_payload = window.world_mut().spawn(GlobalEntityId::from_raw(2)).id();
        window.world_mut().flush();
        let joints = presented(&mut window);
        assert_eq!(joints.len(), 1);
        let (parent, presented_joint) = &joints[0];
        assert_eq!(*parent, window_lander);
        assert_eq!(
            [presented_joint.body1, presented_joint.body2],
            [window_lander, window_payload]
        );

        // A physics step touches the joint without changing it: the window
        // keeps the joint entity it has.
        let presented_entity = |window: &mut App| {
            let world = window.world_mut();
            let mut joints = world.query_filtered::<Entity, With<FixedJoint>>();
            joints.single(world).unwrap()
        };
        let before = presented_entity(&mut window);
        simulation
            .world_mut()
            .get_mut::<FixedJoint>(joint)
            .unwrap()
            .set_changed();
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(presented_entity(&mut window), before);

        // Released in the simulation, the joint leaves the window too.
        simulation.world_mut().entity_mut(joint).despawn();
        publish(&mut simulation, &mut window, &receiver);
        assert!(presented(&mut window).is_empty());
    }

    #[test]
    fn an_identified_joint_sits_on_its_prim_and_leaves_it_in_place() {
        let (mut simulation, mut window, receiver) = mirror();
        let world = simulation.world_mut();
        let lander = world.spawn(GlobalEntityId::from_raw(1)).id();
        let payload = world.spawn(GlobalEntityId::from_raw(2)).id();
        let joint = world
            .spawn((
                GlobalEntityId::from_raw(3),
                FixedJoint::new(lander, payload),
            ))
            .id();
        for id in 1..=3 {
            window.world_mut().spawn(GlobalEntityId::from_raw(id));
        }
        window.world_mut().flush();
        let prim = resolve(window.world(), &GlobalEntityId::from_raw(3)).unwrap();

        publish(&mut simulation, &mut window, &receiver);
        assert!(window.world().get::<FixedJoint>(prim).is_some());

        simulation.world_mut().entity_mut(joint).despawn();
        publish(&mut simulation, &mut window, &receiver);
        assert!(window.world().get_entity(prim).is_ok());
        assert!(window.world().get::<FixedJoint>(prim).is_none());
    }

    #[test]
    fn a_joint_follows_a_body_the_window_builds_again() {
        let (mut simulation, mut window, receiver) = mirror();
        let world = simulation.world_mut();
        let lander = world.spawn(GlobalEntityId::from_raw(1)).id();
        let payload = world.spawn(GlobalEntityId::from_raw(2)).id();
        let joint = world.spawn(FixedJoint::new(lander, payload)).id();
        for id in 1..=2 {
            window.world_mut().spawn(GlobalEntityId::from_raw(id));
        }
        window.world_mut().flush();
        publish(&mut simulation, &mut window, &receiver);

        // Either body, including the one the copy hangs under.
        for raw in [2, 1] {
            let id = GlobalEntityId::from_raw(raw);
            let old = resolve(window.world(), &id).unwrap();
            window.world_mut().despawn(old);
            window.world_mut().spawn(id);
            window.world_mut().flush();
            let bodies =
                [1, 2].map(|raw| resolve(window.world(), &GlobalEntityId::from_raw(raw)).unwrap());
            let joints = presented(&mut window);
            assert_eq!(joints.len(), 1);
            assert_eq!([joints[0].1.body1, joints[0].1.body2], bodies);
        }

        simulation.world_mut().despawn(joint);
        publish(&mut simulation, &mut window, &receiver);
        assert!(presented(&mut window).is_empty());
    }
}
