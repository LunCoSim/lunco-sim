//! Live ECS candidates for a composed USD prim path.

use crate::UsdPrimPath;
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::query::Allow;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use lunco_usd_bevy_stage::UsdStageAsset;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Exact live USD mount selected by a source entity, independent of whether
/// the mount has acquired an editable document association.
#[derive(Clone, Copy, Debug)]
pub struct MountedUsdScope {
    root: Entity,
    stage: AssetId<UsdStageAsset>,
}

impl MountedUsdScope {
    pub fn from_source(world: &World, source: Entity) -> Result<Self, String> {
        let root = crate::scene_root_in_world(world, source)
            .map_err(|error| format!("cannot resolve source scene: {error:?}"))?
            .ok_or("source entity has no scene root")?;
        if crate::is_preview_only_entity(world, source)
            || !world
                .get_resource::<lunco_core::SceneMountState>()
                .is_some_and(|mounts| mounts.contains_root(root))
        {
            return Err("source entity does not belong to a mounted live scene".into());
        }
        let stage = world
            .get::<UsdPrimPath>(root)
            .ok_or("source scene has no USD stage")?
            .stage_handle
            .id();
        Ok(Self { root, stage })
    }

    pub fn root(self) -> Entity {
        self.root
    }
    pub fn stage(self) -> AssetId<UsdStageAsset> {
        self.stage
    }
}

/// Lookup for every ECS projection of a USD path. [`UsdPrimPath`] keeps it
/// through its component hooks, and a new index is built from the World it goes
/// into; there is no other way to write to it.
/// Live simulation reads exclude preview ancestry; visual and structural edits
/// reconcile every explicit preview lease through the same indexed candidates.
#[derive(Resource)]
pub struct UsdPrimIndex {
    by_stage: HashMap<AssetId<UsdStageAsset>, BTreeMap<Arc<str>, Vec<Entity>>>,
    by_entity: HashMap<Entity, (AssetId<UsdStageAsset>, Arc<str>)>,
}

impl UsdPrimIndex {
    /// Every projection of one composed path on this stage, in stable entity order.
    pub fn in_stage(&self, stage: AssetId<UsdStageAsset>, path: &str) -> &[Entity] {
        self.by_stage
            .get(&stage)
            .and_then(|paths| paths.get(path))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Every projection of one stage with its path, in path order.
    pub fn stage_prims(
        &self,
        stage: AssetId<UsdStageAsset>,
    ) -> impl Iterator<Item = (&str, Entity)> + '_ {
        self.by_stage
            .get(&stage)
            .into_iter()
            .flatten()
            .flat_map(|(path, members)| members.iter().map(move |&entity| (&**path, entity)))
    }

    /// The projection of a path on this stage that `keep` accepts, if it is the
    /// only one.
    pub fn only_in_stage(
        &self,
        stage: AssetId<UsdStageAsset>,
        path: &str,
        keep: impl FnMut(&Entity) -> bool,
    ) -> Option<Entity> {
        only(self.in_stage(stage, path).iter().copied().filter(keep))
    }

    /// The projection of a path on any stage that `keep` accepts, if it is the
    /// only one.
    pub fn only_at_path(&self, path: &str, keep: impl FnMut(&Entity) -> bool) -> Option<Entity> {
        only(self.at_path(path).filter(keep))
    }

    /// Resolve a unique live projection, excluding previews and optionally
    /// restricting the candidate to the exact source mount.
    pub fn unique_live_prim(
        &self,
        world: &World,
        stage: AssetId<UsdStageAsset>,
        root: Option<Entity>,
        path: &str,
    ) -> Result<Option<Entity>, String> {
        let mut found = None;
        for &entity in self.in_stage(stage, path) {
            if crate::is_preview_only_entity(world, entity) {
                continue;
            }
            if let Some(root) = root {
                let owner = crate::scene_root_in_world(world, entity)
                    .map_err(|error| format!("cannot resolve scene for {entity:?}: {error:?}"))?;
                if owner != Some(root) {
                    continue;
                }
            }
            if found.replace(entity).is_some() {
                return Err(format!("multiple live entities are bound to prim {path}"));
            }
        }
        Ok(found)
    }

    /// Indexed candidates beneath one exact composed namespace, including its root.
    /// The separator excludes siblings with a matching name prefix.
    pub fn in_subtree(&self, stage: AssetId<UsdStageAsset>, path: &str) -> Vec<Entity> {
        let Some(paths) = self.by_stage.get(&stage) else {
            return Vec::new();
        };
        let mut entities = self.in_stage(stage, path).to_vec();
        let prefix = format!("{}/", path.trim_end_matches('/'));
        for (candidate, members) in paths.range(Arc::<str>::from(prefix.as_str())..) {
            if !candidate.starts_with(&prefix) {
                break;
            }
            entities.extend(members.iter().copied());
        }
        entities
    }

    /// Candidates across all admitted stages, in stable entity order. The caller
    /// supplies any mount policy.
    pub fn at_path(&self, path: &str) -> impl Iterator<Item = Entity> + use<> {
        let mut entities: Vec<Entity> = self
            .by_stage
            .values()
            .filter_map(|paths| paths.get(path))
            .flatten()
            .copied()
            .collect();
        entities.sort_unstable_by_key(|entity| entity.to_bits());
        entities.into_iter()
    }

    fn insert(&mut self, entity: Entity, stage: AssetId<UsdStageAsset>, path: Arc<str>) {
        let key = (stage, Arc::clone(&path));
        if self.by_entity.get(&entity) == Some(&key) {
            return;
        }
        self.remove(entity);
        let candidates = self
            .by_stage
            .entry(stage)
            .or_default()
            .entry(path)
            .or_default();
        match candidates.binary_search_by_key(&entity.to_bits(), |candidate| candidate.to_bits()) {
            Ok(_) => {}
            Err(index) => candidates.insert(index, entity),
        }
        self.by_entity.insert(entity, key);
    }

    fn remove(&mut self, entity: Entity) {
        let Some((stage, path)) = self.by_entity.remove(&entity) else {
            return;
        };
        let Some(paths) = self.by_stage.get_mut(&stage) else {
            return;
        };
        if let Some(candidates) = paths.get_mut(&path) {
            candidates.retain(|candidate| *candidate != entity);
            if candidates.is_empty() {
                paths.remove(&path);
            }
        }
        if paths.is_empty() {
            self.by_stage.remove(&stage);
        }
    }
}

fn only(mut entities: impl Iterator<Item = Entity>) -> Option<Entity> {
    let entity = entities.next()?;
    entities.next().is_none().then_some(entity)
}

impl FromWorld for UsdPrimIndex {
    fn from_world(world: &mut World) -> Self {
        let mut index = Self {
            by_stage: HashMap::new(),
            by_entity: HashMap::new(),
        };
        let mut prims = world.query_filtered::<(Entity, &UsdPrimPath), Allow<Disabled>>();
        for (entity, prim) in prims.iter(world) {
            index.insert(
                entity,
                prim.stage_handle.id(),
                Arc::from(prim.path.as_str()),
            );
        }
        index
    }
}

pub(crate) fn index_prim(mut world: DeferredWorld, context: HookContext) {
    if !world.contains_resource::<UsdPrimIndex>() {
        return;
    }
    let Some((stage, path)) = world
        .get::<UsdPrimPath>(context.entity)
        .map(|prim| (prim.stage_handle.id(), Arc::from(prim.path.as_str())))
    else {
        return;
    };
    world
        .resource_mut::<UsdPrimIndex>()
        .insert(context.entity, stage, path);
}

pub(crate) fn unindex_prim(mut world: DeferredWorld, context: HookContext) {
    if let Some(mut index) = world.get_resource_mut::<UsdPrimIndex>() {
        index.remove(context.entity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: AssetId<UsdStageAsset> = AssetId::Uuid {
        uuid: AssetId::<UsdStageAsset>::DEFAULT_UUID,
    };

    fn prim(path: &str) -> UsdPrimPath {
        UsdPrimPath {
            stage_handle: Handle::default(),
            path: path.into(),
        }
    }

    #[test]
    fn the_component_keeps_the_index_and_a_late_index_takes_in_earlier_prims() {
        let mut world = World::new();
        let early = world.spawn(prim("/Scene/Early")).id();
        world.init_resource::<UsdPrimIndex>();
        let moved = world.spawn(prim("/Scene/Before")).id();
        world.entity_mut(moved).insert(prim("/Scene/After"));
        let index = world.resource::<UsdPrimIndex>();
        assert_eq!(index.in_stage(STAGE, "/Scene/Before"), &[]);
        assert_eq!(
            index.stage_prims(STAGE).collect::<Vec<_>>(),
            [("/Scene/After", moved), ("/Scene/Early", early)]
        );

        world.despawn(early);
        world.entity_mut(moved).remove::<UsdPrimPath>();
        let index = world.resource::<UsdPrimIndex>();
        assert_eq!(index.stage_prims(STAGE).count(), 0);
    }

    #[test]
    fn a_path_with_two_projections_names_neither() {
        let mut world = World::new();
        world.init_resource::<UsdPrimIndex>();
        let unique = world.spawn(prim("/Scene/Unique")).id();
        let first = world.spawn(prim("/Scene/Repeated")).id();
        world.spawn(prim("/Scene/Repeated"));
        let index = world.resource::<UsdPrimIndex>();
        assert_eq!(index.only_at_path("/Scene/Unique", |_| true), Some(unique));
        assert_eq!(index.only_at_path("/Scene/Repeated", |_| true), None);
        assert_eq!(
            index.only_in_stage(STAGE, "/Scene/Repeated", |entity| *entity == first),
            Some(first)
        );
        assert_eq!(index.only_at_path("/Scene/Missing", |_| true), None);
    }
}
