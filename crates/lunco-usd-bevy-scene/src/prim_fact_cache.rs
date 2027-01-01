//! One fact read from each projected prim, kept between passes so an edit rereads
//! only the prims it changed.
//!
//! Systems that scan every projected prim for an authored opinion (a surface id,
//! a telemetry declaration) pay for the whole scene on every edit unless they
//! keep what they read. [`PrimFactCache`] keeps one value per entity and trusts it
//! only while the stage's live generation is the one its recorded
//! [`UsdSceneChangeBatch`]es last described: a prim those batches name (an edited
//! prim, or anything under a resynced one) is read again, and any other
//! generation (a change no batch named) rereads every prim of that stage. Before
//! the first edit every read comes from the immutable plan a stage loaded with,
//! so those facts hold for as long as the stage has that plan.

use std::sync::{Arc, Weak};

use bevy::asset::AssetId;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::Entity;
use lunco_usd_bevy_stage::{UsdStageAsset, UsdStageProjectionPlan};

use crate::UsdSceneChangeBatch;

/// Facts of type `T`, one per projected entity. See the module documentation.
pub struct PrimFactCache<T> {
    by_entity: EntityHashMap<Entry<T>>,
    described: HashMap<AssetId<UsdStageAsset>, u64>,
    /// The plan every kept fact of an unedited stage was read from.
    plans: HashMap<AssetId<UsdStageAsset>, Weak<UsdStageProjectionPlan>>,
    changed: HashMap<AssetId<UsdStageAsset>, ChangedPrims>,
    pass: HashMap<AssetId<UsdStageAsset>, u64>,
    seen: EntityHashSet,
}

impl<T> Default for PrimFactCache<T> {
    fn default() -> Self {
        Self {
            by_entity: EntityHashMap::default(),
            described: HashMap::new(),
            plans: HashMap::new(),
            changed: HashMap::new(),
            pass: HashMap::new(),
            seen: EntityHashSet::default(),
        }
    }
}

struct Entry<T> {
    stage: AssetId<UsdStageAsset>,
    path: String,
    fact: T,
}

#[derive(Default)]
struct ChangedPrims {
    resynced: Vec<String>,
    edited: HashSet<String>,
}

impl ChangedPrims {
    fn touches(&self, path: &str) -> bool {
        self.edited.contains(path)
            || self.resynced.iter().any(|root| {
                root == "/"
                    || path == root
                    || path
                        .strip_prefix(root.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
    }
}

impl<T: Clone> PrimFactCache<T> {
    /// Note what one projected batch changed. Call for every batch, every frame,
    /// whether or not a pass runs then.
    pub fn record(&mut self, batch: &UsdSceneChangeBatch) {
        self.described
            .insert(batch.stage_id, batch.stage_generation);
        let changed = self.changed.entry(batch.stage_id).or_default();
        changed
            .resynced
            .extend(batch.resynced_prim_paths.iter().cloned());
        changed.edited.extend(batch.info_prim_paths.iter().cloned());
    }

    /// The fact of `entity`, projected from `path` on `stage` at the live
    /// `generation`, which is zero while the stage reads from `plan`: kept from
    /// an earlier pass when nothing has changed it since, else `read` again.
    pub fn fact(
        &mut self,
        entity: Entity,
        stage: AssetId<UsdStageAsset>,
        generation: u64,
        plan: &Arc<UsdStageProjectionPlan>,
        path: &str,
        read: impl FnOnce() -> T,
    ) -> T {
        self.pass.insert(stage, generation);
        self.seen.insert(entity);
        let current = if generation > 0 {
            self.plans.remove(&stage);
            self.described.get(&stage) == Some(&generation)
        } else {
            if !self
                .plans
                .get(&stage)
                .is_some_and(|known| std::ptr::eq(known.as_ptr(), Arc::as_ptr(plan)))
            {
                self.by_entity.retain(|_, entry| entry.stage != stage);
                self.plans.insert(stage, Arc::downgrade(plan));
            }
            true
        };
        if let Some(entry) = self.by_entity.get(&entity)
            && current
            && entry.stage == stage
            && entry.path == path
            && !self
                .changed
                .get(&stage)
                .is_some_and(|changed| changed.touches(path))
        {
            return entry.fact.clone();
        }
        let fact = read();
        self.by_entity.insert(
            entity,
            Entry {
                stage,
                path: path.to_owned(),
                fact: fact.clone(),
            },
        );
        fact
    }

    /// End a pass that asked for the fact of every projected entity: the facts it
    /// read are current for the generations they were read at, and entities it
    /// did not ask about are gone. A pass over only some entities must not call
    /// this, or the changes it did not visit would be forgotten.
    pub fn finish_full_pass(&mut self) {
        // Every entity seen has a fact, so equal counts mean none is gone.
        if self.seen.len() != self.by_entity.len() {
            self.by_entity
                .retain(|entity, _| self.seen.contains(entity));
        }
        self.seen.clear();
        for (stage, generation) in self.pass.drain() {
            self.described.insert(stage, generation);
            self.changed.remove(&stage);
        }
    }

    /// End a pass over only some entities (new projections): keep every recorded
    /// change for the next full pass.
    pub fn finish_partial_pass(&mut self) {
        self.seen.clear();
        self.pass.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(
        stage: AssetId<UsdStageAsset>,
        generation: u64,
        resynced: &[&str],
        edited: &[&str],
    ) -> UsdSceneChangeBatch {
        UsdSceneChangeBatch {
            stage_id: stage,
            stage_generation: generation,
            resynced_prim_paths: resynced.iter().map(|p| (*p).to_owned()).collect(),
            connection_paths: Default::default(),
            sample_paths: Default::default(),
            info_paths: Vec::new(),
            info_prim_paths: edited.iter().map(|p| (*p).to_owned()).collect(),
            transform_only_prim_paths: Vec::new(),
        }
    }

    #[test]
    fn rereads_only_changed_prims_while_batches_describe_the_stage() {
        let stage = AssetId::<UsdStageAsset>::default();
        let (a, b, c) = (
            Entity::from_raw_u32(1).unwrap(),
            Entity::from_raw_u32(2).unwrap(),
            Entity::from_raw_u32(3).unwrap(),
        );
        let plan = Arc::default();
        let mut cache = PrimFactCache::<u32>::default();
        let mut reads = 0;
        for (entity, path) in [(a, "/World/A"), (b, "/World/B/Child"), (c, "/World/C")] {
            cache.fact(entity, stage, 5, &plan, path, || {
                reads += 1;
                1
            });
        }
        cache.finish_full_pass();
        assert_eq!(reads, 3);

        cache.record(&batch(stage, 6, &["/World/B"], &["/World/C"]));
        let mut reread = Vec::new();
        for (entity, path) in [(a, "/World/A"), (b, "/World/B/Child"), (c, "/World/C")] {
            cache.fact(entity, stage, 6, &plan, path, || {
                reread.push(path);
                2
            });
        }
        cache.finish_full_pass();
        assert_eq!(reread, ["/World/B/Child", "/World/C"]);
    }

    #[test]
    fn an_undescribed_generation_rereads_everything() {
        let stage = AssetId::<UsdStageAsset>::default();
        let a = Entity::from_raw_u32(1).unwrap();
        let plan = Arc::default();
        let mut cache = PrimFactCache::<u32>::default();
        cache.fact(a, stage, 5, &plan, "/World/A", || 1);
        cache.finish_full_pass();
        assert_eq!(cache.fact(a, stage, 5, &plan, "/World/A", || 9), 1);
        assert_eq!(cache.fact(a, stage, 7, &plan, "/World/A", || 9), 9);
    }

    #[test]
    fn an_unedited_stage_is_read_once_per_plan() {
        let stage = AssetId::<UsdStageAsset>::default();
        let (a, b) = (
            Entity::from_raw_u32(1).unwrap(),
            Entity::from_raw_u32(2).unwrap(),
        );
        let (plan, reloaded) = (Arc::default(), Arc::default());
        let mut cache = PrimFactCache::<u32>::default();
        cache.fact(a, stage, 0, &plan, "/World/A", || 1);
        cache.fact(b, stage, 0, &plan, "/World/B", || 1);
        // A pass that is still open, and one after it, keep what was read.
        assert_eq!(cache.fact(a, stage, 0, &plan, "/World/A", || 9), 1);
        cache.finish_full_pass();
        assert_eq!(cache.fact(a, stage, 0, &plan, "/World/A", || 9), 1);
        // The same entity on another path, and a reloaded stage, are read again.
        assert_eq!(cache.fact(a, stage, 0, &plan, "/World/C", || 2), 2);
        assert_eq!(cache.fact(b, stage, 0, &reloaded, "/World/B", || 3), 3);

        // The first edit rereads only what it names.
        cache.record(&batch(stage, 1, &[], &["/World/A"]));
        assert_eq!(cache.fact(a, stage, 1, &plan, "/World/A", || 4), 4);
        assert_eq!(cache.fact(b, stage, 1, &plan, "/World/B", || 9), 3);
        cache.finish_full_pass();
        // A stage replaced by an unedited one starts over, even with an old plan.
        assert_eq!(cache.fact(b, stage, 0, &reloaded, "/World/B", || 5), 5);
    }
}
