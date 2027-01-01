//! The live lookup between stable identities and entities.
//!
//! [`GlobalEntityId`] keeps the index itself, through its component hooks: an id
//! that is inserted, replaced, removed or despawned with its entity is indexed in
//! the same step. There is no other way to write to the index, and a new one is
//! built from the World it goes into, so a reader never needs to search entities
//! for an id.

use crate::GlobalEntityId;
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::query::Allow;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use std::collections::HashMap;

/// Which entity holds each [`GlobalEntityId`] of one World.
#[derive(Resource)]
pub struct GlobalEntityIndex {
    /// The holders of an id, the latest last. A scene reload gives the id of a
    /// despawned entity to its replacement, and may insert it there first.
    holders: HashMap<GlobalEntityId, Vec<Entity>>,
    ids: HashMap<Entity, GlobalEntityId>,
}

/// More than one live entity holds the same [`GlobalEntityId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedEntityId;

impl GlobalEntityIndex {
    /// The entity that holds `id`, the latest one while a reload hands it over.
    pub fn resolve(&self, id: &GlobalEntityId) -> Option<Entity> {
        self.holders.get(id)?.last().copied()
    }

    /// The only entity that holds `id`.
    pub fn resolve_unique(&self, id: &GlobalEntityId) -> Result<Option<Entity>, SharedEntityId> {
        match self.holders.get(id).map(Vec::as_slice) {
            None | Some([]) => Ok(None),
            Some([entity]) => Ok(Some(*entity)),
            Some(_) => Err(SharedEntityId),
        }
    }

    /// Whether `entity` is the only holder of `id`.
    pub fn is_unique_holder(&self, entity: Entity, id: &GlobalEntityId) -> bool {
        self.resolve_unique(id) == Ok(Some(entity))
    }

    /// The id that `entity` holds.
    pub fn id_of(&self, entity: Entity) -> Option<GlobalEntityId> {
        self.ids.get(&entity).copied()
    }

    /// Every identified entity, in no stable order. A caller that exposes a batch
    /// or chooses a first match uses [`Self::entities_by_identity`].
    pub fn entities_unordered(
        &self,
    ) -> impl ExactSizeIterator<Item = (GlobalEntityId, Entity)> + '_ {
        self.holders
            .iter()
            .map(|(&id, holders)| (id, holders[holders.len() - 1]))
    }

    /// Every identified entity in ascending [`GlobalEntityId`] order, for
    /// observable batches and deterministic first-match selection.
    pub fn entities_by_identity(&self) -> Vec<(GlobalEntityId, Entity)> {
        let mut entities: Vec<_> = self.entities_unordered().collect();
        entities.sort_unstable_by_key(|(id, _)| id.get());
        entities
    }

    fn insert(&mut self, entity: Entity, id: GlobalEntityId) {
        self.remove(entity);
        self.holders.entry(id).or_default().push(entity);
        self.ids.insert(entity, id);
    }

    fn remove(&mut self, entity: Entity) {
        let Some(id) = self.ids.remove(&entity) else {
            return;
        };
        if let Some(holders) = self.holders.get_mut(&id) {
            holders.retain(|holder| *holder != entity);
            if holders.is_empty() {
                self.holders.remove(&id);
            }
        }
    }
}

impl FromWorld for GlobalEntityIndex {
    fn from_world(world: &mut World) -> Self {
        let mut index = Self {
            holders: HashMap::new(),
            ids: HashMap::new(),
        };
        let mut identified = world.query_filtered::<(Entity, &GlobalEntityId), Allow<Disabled>>();
        for (entity, id) in identified.iter(world) {
            index.insert(entity, *id);
        }
        index
    }
}

pub(crate) fn index_id(mut world: DeferredWorld, context: HookContext) {
    let Some(id) = world.get::<GlobalEntityId>(context.entity).copied() else {
        return;
    };
    if let Some(mut index) = world.get_resource_mut::<GlobalEntityIndex>() {
        index.insert(context.entity, id);
    }
}

pub(crate) fn unindex_id(mut world: DeferredWorld, context: HookContext) {
    if let Some(mut index) = world.get_resource_mut::<GlobalEntityIndex>() {
        index.remove(context.entity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: u64) -> GlobalEntityId {
        GlobalEntityId::from_raw(raw)
    }

    #[test]
    fn the_component_keeps_the_index_through_insert_replace_and_despawn() {
        let mut world = World::new();
        let early = world.spawn(id(50)).id();
        world.init_resource::<GlobalEntityIndex>();
        let entity = world.spawn(id(51)).id();
        let index = world.resource::<GlobalEntityIndex>();
        assert_eq!(index.resolve(&id(50)), Some(early));
        assert_eq!(index.resolve(&id(51)), Some(entity));

        world.entity_mut(entity).insert(id(52));
        let index = world.resource::<GlobalEntityIndex>();
        assert_eq!(index.resolve(&id(51)), None);
        assert_eq!(index.resolve(&id(52)), Some(entity));
        assert_eq!(index.id_of(entity), Some(id(52)));

        world.despawn(entity);
        world.entity_mut(early).remove::<GlobalEntityId>();
        let index = world.resource::<GlobalEntityIndex>();
        assert_eq!(index.resolve(&id(52)), None);
        assert_eq!(index.id_of(entity), None);
        assert_eq!(index.entities_unordered().len(), 0);
    }

    #[test]
    fn a_reload_hands_an_id_to_the_replacement() {
        let mut world = World::new();
        world.init_resource::<GlobalEntityIndex>();
        let old = world.spawn(id(44)).id();
        let new = world.spawn(id(44)).id();
        let index = world.resource::<GlobalEntityIndex>();
        assert_eq!(index.resolve(&id(44)), Some(new));
        assert_eq!(index.resolve_unique(&id(44)), Err(SharedEntityId));
        assert!(!index.is_unique_holder(new, &id(44)));

        world.despawn(old);
        let index = world.resource::<GlobalEntityIndex>();
        assert_eq!(index.resolve_unique(&id(44)), Ok(Some(new)));
        assert_eq!(index.resolve_unique(&id(45)), Ok(None));
        assert!(index.is_unique_holder(new, &id(44)));
    }

    #[test]
    fn a_snapshot_is_in_identity_order() {
        let mut world = World::new();
        let high = world.spawn(id(33)).id();
        let low = world.spawn(id(11)).id();
        let index = GlobalEntityIndex::from_world(&mut world);
        assert_eq!(
            index.entities_by_identity(),
            vec![(id(11), low), (id(33), high)]
        );
    }
}
