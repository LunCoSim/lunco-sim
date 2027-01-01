//! Which bodies and colliders hang below each node of the entity hierarchy.
//!
//! Most nodes that move carry no physics: drawn parts, lights, planets above the
//! physics frame. The bridge asks this index what a moved node carries, so its
//! passes cost what moved and not what the scene contains.
//!
//! The index watches the components that decide the answer. A change only notes
//! its entity, and the next reader places again what hangs below it. There is no
//! other way to write to the index, and a new one starts with every entity noted,
//! so it does not matter whether it is older than the scene.

use super::BridgeShadow;
use avian3d::physics_transform::{Position, Rotation};
use avian3d::prelude::*;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet, EntityIndexSet};
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::lifecycle::{Add, Insert, Remove};
use bevy::ecs::query::Allow;
use bevy::prelude::*;
use lunco_spatial::coords::MAX_SPATIAL_HIERARCHY_DEPTH;

/// The members below each node. A member is also below itself.
#[derive(Default)]
pub(crate) struct Below {
    nodes: EntityHashMap<EntityIndexSet>,
    /// The nodes that each member is listed under.
    chains: EntityHashMap<Vec<Entity>>,
}

impl Below {
    pub(crate) fn of(&self, node: Entity) -> impl Iterator<Item = Entity> + '_ {
        self.nodes.get(&node).into_iter().flatten().copied()
    }

    pub(crate) fn carries(&self, node: Entity) -> bool {
        self.nodes.contains_key(&node)
    }

    fn place(&mut self, member: Entity, chain: &[Entity]) {
        self.remove(member);
        if chain.is_empty() {
            return;
        }
        for node in chain {
            self.nodes.entry(*node).or_default().insert(member);
        }
        self.chains.insert(member, chain.to_vec());
    }

    fn remove(&mut self, member: Entity) {
        for node in self.chains.remove(&member).into_iter().flatten() {
            if let Some(members) = self.nodes.get_mut(&node) {
                members.swap_remove(&member);
                if members.is_empty() {
                    self.nodes.remove(&node);
                }
            }
        }
    }
}

/// The live index of one World.
#[derive(Resource)]
pub(crate) struct PhysicsHierarchy {
    /// Bodies and standalone colliders below each node of the physics frame. The
    /// frame and what is above it are left out: their motion is not a local one.
    bodies: Below,
    frame: Option<Entity>,
    changed_for_bodies: EntityHashSet,
    /// Colliders below each node that is inside their body, or that have no body.
    /// The whole transform of such a node is part of theirs.
    pub(crate) attached: Below,
    /// Colliders below each node from their body upwards. Of these nodes only the
    /// scale reaches the collider.
    pub(crate) scaled: Below,
    /// The scale that each node of `scaled` passed on when it was last looked at.
    scales: EntityHashMap<Vec3>,
    changed_for_colliders: EntityHashSet,
}

/// What decides the place of an entity. A body is disabled until it is admitted, and
/// queries do not see it before.
type Structure = (
    Disabled,
    ChildOf,
    ColliderOf,
    ColliderTransform,
    RigidBody,
    Position,
    Rotation,
    LinearVelocity,
    AngularVelocity,
    BridgeShadow,
);

impl FromWorld for PhysicsHierarchy {
    fn from_world(world: &mut World) -> Self {
        world.add_observer(
            |event: On<Insert<(ChildOf, ColliderOf, ColliderTransform)>>,
             mut hierarchy: ResMut<Self>| {
                hierarchy.note(event.entity);
            },
        );
        world.add_observer(|event: On<Add<Structure>>, mut hierarchy: ResMut<Self>| {
            hierarchy.note(event.entity);
        });
        // A node without a Transform passes its parent's on.
        world.add_observer(
            |event: On<Remove<Structure>>, mut hierarchy: ResMut<Self>| {
                hierarchy.note(event.entity);
            },
        );
        world.add_observer(|event: On<Add<Transform>>, mut hierarchy: ResMut<Self>| {
            hierarchy.note(event.entity);
        });
        world.add_observer(
            |event: On<Remove<Transform>>, mut hierarchy: ResMut<Self>| {
                hierarchy.note(event.entity);
            },
        );
        let all: EntityHashSet = world
            .query_filtered::<Entity, Allow<Disabled>>()
            .iter(world)
            .collect();
        Self {
            bodies: Below::default(),
            frame: None,
            changed_for_bodies: all.clone(),
            attached: Below::default(),
            scaled: Below::default(),
            scales: default(),
            changed_for_colliders: all,
        }
    }
}

impl PhysicsHierarchy {
    fn note(&mut self, entity: Entity) {
        self.changed_for_bodies.insert(entity);
        self.changed_for_colliders.insert(entity);
    }

    /// The bodies below each node, for the given physics frame.
    pub(crate) fn bodies(
        &mut self,
        frame: Entity,
        is_body: impl Fn(Entity) -> bool,
        parents: &Query<&ChildOf>,
    ) -> &Below {
        if self.frame != Some(frame) {
            self.frame = Some(frame);
            self.changed_for_bodies
                .extend(self.bodies.chains.keys().copied());
        }
        let changed = core::mem::take(&mut self.changed_for_bodies);
        let mut members = changed.clone();
        for node in changed {
            members.extend(self.bodies.of(node));
        }
        let mut chain = Vec::new();
        for member in members {
            chain.clear();
            if is_body(member) {
                chain.push(member);
                let above = parents.iter_ancestors(member);
                chain.extend(
                    above
                        .take_while(|node| *node != frame)
                        .take(MAX_SPATIAL_HIERARCHY_DEPTH),
                );
            }
            self.bodies.place(member, &chain);
        }
        &self.bodies
    }

    /// Take the entities whose place may have changed, as colliders. The caller
    /// gives each of them its place again.
    pub(crate) fn take_changed_colliders(&mut self) -> EntityHashSet {
        let changed = core::mem::take(&mut self.changed_for_colliders);
        let mut members = changed.clone();
        for node in changed {
            members.extend(self.attached.of(node));
            members.extend(self.scaled.of(node));
            self.scales.remove(&node);
        }
        members
    }

    /// Place a collider below `inside`, the nodes up to its body, and `outside`, its
    /// body and the nodes above it. Empty slices leave it out of the index.
    pub(crate) fn place_collider(
        &mut self,
        collider: Entity,
        inside: &[Entity],
        outside: &[Entity],
    ) {
        self.attached.place(collider, inside);
        self.scaled.place(collider, outside);
    }

    /// Leave out a collider whose hierarchy is broken, and look at it again in the
    /// next pass.
    pub(crate) fn retry_collider(&mut self, collider: Entity) {
        self.place_collider(collider, &[], &[]);
        self.changed_for_colliders.insert(collider);
    }

    /// Whether a node passes on another scale than when it was last looked at.
    pub(crate) fn scale_changed(&mut self, node: Entity, scale: Vec3) -> bool {
        self.scales.insert(node, scale) != Some(scale)
    }
}
