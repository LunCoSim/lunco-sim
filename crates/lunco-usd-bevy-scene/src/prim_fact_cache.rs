//! One fact read from each projected prim, kept between passes so an edit rereads
//! only the prims it changed.
//!
//! Systems that scan every projected prim for an authored opinion (a surface id,
//! a telemetry declaration) pay for the whole scene on every edit unless they
//! keep what they read. [`PrimFactCache`] keeps one value per entity and trusts it
//! only while the stage's live generation is the one its recorded
//! [`UsdSceneChangeBatch`]es last described: a prim those batches name (an edited
//! prim, or anything under a resynced one) is read again, and any other
//! generation (a load, a change no batch named) rereads every prim of that stage.

use std::collections::{HashMap, HashSet};

use bevy::asset::AssetId;
use bevy::prelude::Entity;
use lunco_usd_bevy_stage::UsdStageAsset;

use crate::UsdSceneChangeBatch;

/// Facts of type `T`, one per projected entity. See the module documentation.
pub struct PrimFactCache<T> {
    by_entity: HashMap<Entity, Entry<T>>,
    described: HashMap<AssetId<UsdStageAsset>, u64>,
    changed: HashMap<AssetId<UsdStageAsset>, ChangedPrims>,
    pass: HashMap<AssetId<UsdStageAsset>, u64>,
    seen: HashSet<Entity>,
}

impl<T> Default for PrimFactCache<T> {
    fn default() -> Self {
        Self {
            by_entity: HashMap::new(),
            described: HashMap::new(),
            changed: HashMap::new(),
            pass: HashMap::new(),
            seen: HashSet::new(),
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
        self.described.insert(batch.stage_id, batch.stage_generation);
        let changed = self.changed.entry(batch.stage_id).or_default();
        changed
            .resynced
            .extend(batch.resynced_prim_paths.iter().cloned());
        changed.edited.extend(batch.info_prim_paths.iter().cloned());
    }

    /// The fact of `entity`, projected from `path` on `stage` at the live
    /// `generation`: kept from an earlier pass when nothing has changed it since,
    /// else `read` again.
    pub fn fact(
        &mut self,
        entity: Entity,
        stage: AssetId<UsdStageAsset>,
        generation: u64,
        path: &str,
        read: impl FnOnce() -> T,
    ) -> T {
        self.pass.insert(stage, generation);
        self.seen.insert(entity);
        let current = generation > 0 && self.described.get(&stage) == Some(&generation);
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
        let seen = std::mem::take(&mut self.seen);
        self.by_entity.retain(|entity, _| seen.contains(entity));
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

    fn batch(stage: AssetId<UsdStageAsset>, generation: u64, resynced: &[&str], edited: &[&str]) -> UsdSceneChangeBatch {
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
        let (a, b, c) = (Entity::from_raw_u32(1).unwrap(), Entity::from_raw_u32(2).unwrap(), Entity::from_raw_u32(3).unwrap());
        let mut cache = PrimFactCache::<u32>::default();
        let mut reads = 0;
        for (entity, path) in [(a, "/World/A"), (b, "/World/B/Child"), (c, "/World/C")] {
            cache.fact(entity, stage, 5, path, || {
                reads += 1;
                1
            });
        }
        cache.finish_full_pass();
        assert_eq!(reads, 3);

        cache.record(&batch(stage, 6, &["/World/B"], &["/World/C"]));
        let mut reread = Vec::new();
        for (entity, path) in [(a, "/World/A"), (b, "/World/B/Child"), (c, "/World/C")] {
            cache.fact(entity, stage, 6, path, || {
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
        let mut cache = PrimFactCache::<u32>::default();
        cache.fact(a, stage, 5, "/World/A", || 1);
        cache.finish_full_pass();
        assert_eq!(cache.fact(a, stage, 5, "/World/A", || 9), 1);
        assert_eq!(cache.fact(a, stage, 7, "/World/A", || 9), 9);
    }
}
