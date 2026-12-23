//! Rows the window holds for the simulation.
//!
//! The simulation sends a row when its own state changes. The window binds an
//! identity to an entity later than that, and may build the entity again on
//! its own (a stage edit the simulation applies in place). A row is therefore
//! held for as long as the simulation has it, and is presented each time one
//! of the identities it names binds.

use bevy::platform::collections::{HashMap, HashSet};
use lunco_core::GlobalEntityId;
use std::hash::Hash;

/// The newest row under each key, found by the identities it names.
pub(super) struct HeldRows<K, R> {
    rows: HashMap<K, (R, Vec<GlobalEntityId>)>,
    by_id: HashMap<GlobalEntityId, HashSet<K>>,
}

impl<K, R> Default for HeldRows<K, R> {
    fn default() -> Self {
        Self {
            rows: HashMap::default(),
            by_id: HashMap::default(),
        }
    }
}

impl<K: Copy + Eq + Hash, R> HeldRows<K, R> {
    /// Hold `row`, which waits for and follows `ids`, in place of the row
    /// under `key`.
    pub(super) fn hold(&mut self, key: K, row: R, ids: impl IntoIterator<Item = GlobalEntityId>) {
        self.release(&key);
        let ids: Vec<GlobalEntityId> = ids.into_iter().collect();
        for id in &ids {
            self.by_id.entry(*id).or_default().insert(key);
        }
        self.rows.insert(key, (row, ids));
    }

    /// Drop the row the simulation removed.
    pub(super) fn release(&mut self, key: &K) {
        let Some((_, ids)) = self.rows.remove(key) else {
            return;
        };
        for id in ids {
            if let Some(keys) = self.by_id.get_mut(&id) {
                keys.remove(key);
                if keys.is_empty() {
                    self.by_id.remove(&id);
                }
            }
        }
    }

    pub(super) fn get(&self, key: &K) -> Option<&R> {
        self.rows.get(key).map(|(row, _)| row)
    }

    pub(super) fn get_mut(&mut self, key: &K) -> Option<&mut R> {
        self.rows.get_mut(key).map(|(row, _)| row)
    }

    /// The keys of the rows that name `id`.
    pub(super) fn naming(&self, id: GlobalEntityId) -> Vec<K> {
        self.by_id
            .get(&id)
            .map(|keys| keys.iter().copied().collect())
            .unwrap_or_default()
    }
}
