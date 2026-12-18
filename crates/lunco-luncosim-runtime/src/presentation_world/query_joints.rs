//! The simulation's joints, presented as topology for the window's queries.
//!
//! The window runs no physics, but its camera follow excludes the followed
//! vessel's whole joint island from its casts, and it walks Avian joints to
//! find that island. The simulation sends each joint with its two bodies named
//! by [`GlobalEntityId`]; the window places a copy of the joint component on its
//! own bodies. Without Avian's joint plugin the copy is inert: it is read as
//! connectivity and never solved. The copy is a child of its first body, so it
//! retires with that body's scene; a joint the simulation removes, or whose
//! bodies lose their identity, is removed here as well.

use super::{FeedApply, FeedMessage, PresentationFeed, publish_presentation_feed};
use avian3d::prelude::{DistanceJoint, FixedJoint, PrismaticJoint, RevoluteJoint, SphericalJoint};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use lunco_core::GlobalEntityId;

/// One Avian joint, of whichever type the simulation authored.
#[derive(Clone)]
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
    bodies: [GlobalEntityId; 2],
    joint: MirroredJoint,
}

enum JointRow {
    Link(JointLink),
    Removed,
}

/// What the simulation last sent for one joint entity.
struct SentJoint {
    key: u64,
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
        if let Some(previous) = sent.get(&entity)
            && previous.bodies == bodies
            && !changed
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
        sent.insert(entity, SentJoint { key, bodies });
        rows.push((key, JointRow::Link(JointLink { bodies, joint })));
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

/// The window's joint replicas and the links that wait for their bodies.
#[derive(Resource, Default)]
struct QueryJointReplicas {
    presented: HashMap<u64, Entity>,
    pending: HashMap<u64, JointLink>,
}

fn apply_query_joints(world: &mut World, rows: Vec<(u64, JointRow)>) {
    if !world.contains_resource::<QueryJointReplicas>() {
        world.init_resource::<QueryJointReplicas>();
        world.add_observer(apply_query_joints_on_bind);
    }
    for (key, row) in rows {
        retire_joint(world, key);
        if let JointRow::Link(link) = row {
            present_joint(world, key, link);
        }
    }
}

fn resolve(world: &World, id: &GlobalEntityId) -> Option<Entity> {
    world
        .resource::<lunco_api::ApiEntityRegistry>()
        .resolve(id)
        .filter(|entity| world.get_entity(*entity).is_ok())
}

/// Join the joint's bodies in this World, or hold it until both exist.
fn present_joint(world: &mut World, key: u64, link: JointLink) {
    let [Some(body1), Some(body2)] = link.bodies.map(|id| resolve(world, &id)) else {
        world
            .resource_mut::<QueryJointReplicas>()
            .pending
            .insert(key, link);
        return;
    };
    let mut entity = world.spawn((Name::new("Presented joint"), ChildOf(body1)));
    link.joint.insert_between(&mut entity, [body1, body2]);
    let entity = entity.id();
    world
        .resource_mut::<QueryJointReplicas>()
        .presented
        .insert(key, entity);
}

fn retire_joint(world: &mut World, key: u64) {
    let mut replicas = world.resource_mut::<QueryJointReplicas>();
    replicas.pending.remove(&key);
    if let Some(entity) = replicas.presented.remove(&key)
        && let Ok(entity) = world.get_entity_mut(entity)
    {
        entity.despawn();
    }
}

/// Present the joints that waited for a body bound to this identity.
fn apply_query_joints_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        let ready: Vec<u64> = world
            .resource::<QueryJointReplicas>()
            .pending
            .iter()
            .filter(|(_, link)| link.bodies.contains(&id))
            .map(|(key, _)| *key)
            .collect();
        for key in ready {
            let Some(link) = world
                .resource_mut::<QueryJointReplicas>()
                .pending
                .remove(&key)
            else {
                continue;
            };
            present_joint(world, key, link);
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
        window.add_plugins(lunco_api::ApiEntityRegistryPlugin);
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

        // Released in the simulation, the joint leaves the window too.
        simulation.world_mut().entity_mut(joint).despawn();
        publish(&mut simulation, &mut window, &receiver);
        assert!(presented(&mut window).is_empty());
    }
}
