//! Shared **port registry** — the FMI/SSP scalar-exchange surface shared
//! by every participant so they all read/write exposed values through ONE path.
//!
//! A *port* is a named scalar (`f64`) on a participant entity. Modelica variables,
//! avian rigid-body state, joint angles, the SysML/hardware "nervous system"
//! ports, and imported FMUs all present as ports, so that wires,
//! the API (`ListPorts` / `GetPort` / `SetPorts`), the UI inspector, and every
//! scripting runtime (rhai/python) treat them uniformly — the FMI/SSP contract.
//!
//! ## Ownership
//!
//! Ports are co-sim *substrate*, not an engine or API concern: the wire engine
//! (`lunco-cosim`) runs ON them, the API and scripts merely consume them. Putting
//! the registry here — below every participant — lets each crate **register** its
//! backends downward and **consume** the registry, with nobody depending "up".
//! This is what lets `lunco-scripting` reach ports even though `lunco-cosim`
//! (which owns the avian/joint/Modelica backends) depends ON scripting: both
//! depend down on this module. FMUs reuse the map-backed backend; a script-defined component can
//! register its owner through the same boundary.
//!
//! ## Value model
//!
//! The wire currency is `f64` (continuous Real — what FMI-CS exchanges almost
//! everywhere), and it is the currency end to end: a [`Port`] holds one `f64`,
//! whatever the signal means. A backend whose own storage is narrower converts at
//! its boundary. We deliberately do **not** model `Bool`/`Enum`/`String` ports
//! until a concrete need appears.
//!
//! [`Port`]: crate::Port
//!
//! ## One registry, one discovery path and four thin access operations
//!
//! Every port-bearing backend is one [`PortBackend`] entry with an entity
//! enumerator and the access operations (declare-ports / read-output / read-input /
//! write-input), registered into the [`PortRegistry`] resource. Discovery and
//! access fold over the registered backends in order, so a new backend is added
//! by **registering** it — no consumer changes. Registration order *is*
//! resolution precedence (first match wins).

use bevy::platform::{
    collections::{HashTable, hash_table::Entry},
    hash::FixedHasher,
};
use bevy::prelude::*;
use std::any::TypeId;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::{Deref, Index, IndexMut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use crate::InputPorts;
use lunco_engineering_values::{CoordinateFrameId, UnitReference};

/// Maximum number of entity targets accepted by one atomic scalar-port batch.
pub const MAX_PORT_BATCH_TARGETS: usize = 256;

/// Incrementally maintained identity for a set of port names.
///
/// The key excludes live values and is order independent, so owners can update
/// samples without rebuilding port metadata. Insert/remove operations update
/// this key at the point where the owner changes its declared shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortNameSetKey {
    sum: u64,
    count: u64,
}

impl Default for PortNameSetKey {
    fn default() -> Self {
        Self {
            sum: 0xcbf29ce484222325,
            count: 0,
        }
    }
}

impl PortNameSetKey {
    /// Add one unique name to this identity.
    #[inline]
    pub fn insert(&mut self, name: &str) {
        self.insert_contribution(port_name_contribution(name));
    }

    #[inline]
    fn insert_contribution(&mut self, contribution: u64) {
        self.sum = self.sum.wrapping_add(contribution);
        self.count = self.count.wrapping_add(1);
    }

    /// Remove one existing name from this identity.
    #[inline]
    pub fn remove(&mut self, name: &str) {
        self.sum = self.sum.wrapping_sub(port_name_contribution(name));
        self.count = self.count.wrapping_sub(1);
    }

    /// Finish the order-independent cache key.
    #[inline]
    pub fn finish(self) -> u64 {
        self.sum ^ self.count.rotate_left(41)
    }
}

#[inline]
fn port_name_contribution(name: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish().rotate_left(17)
}

/// One named value in a dynamic port surface. Retired slots are not reused until
/// compaction changes the map's process-local layout id.
#[derive(Clone, Debug)]
struct PortMapSlot<T: Copy> {
    name: Option<Arc<str>>,
    value: Option<T>,
}

/// Immutable sampled values in declaration order. Captures of the same port
/// layout share their names while retaining their own numerical values.
#[derive(Clone, Debug)]
pub struct PortSampleSnapshot<T> {
    names: Arc<[Arc<str>]>,
    samples: Vec<(usize, T)>,
}

impl<T> PortSampleSnapshot<T> {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &T)> {
        self.samples
            .iter()
            .map(|(index, value)| (self.names[*index].as_ref(), value))
    }
}

impl<T: PartialEq> PartialEq for PortSampleSnapshot<T> {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.names, &other.names) {
            self.samples == other.samples
        } else {
            self.iter().eq(other.iter())
        }
    }
}

static NEXT_PORT_MAP_LAYOUT_ID: AtomicU32 = AtomicU32::new(1);

fn next_port_map_layout_id() -> u32 {
    NEXT_PORT_MAP_LAYOUT_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("process-local port-map layout identifier space exhausted")
}

/// A dynamic name-to-value map with a compact, process-local slot for hot reads.
///
/// Names remain the authored/API identity. Structural edits update the name
/// index and topology key; compiled consumers resolve a name once and exchange
/// values directly through the slot array. Existing slots survive unrelated
/// additions/removals, while retired slots are never reused before compaction.
/// A process-local layout id rejects handles from a clone, clear, or compaction.
#[derive(Debug)]
pub struct PortMap<T: Copy> {
    by_name: HashMap<Arc<str>, usize, FixedHasher>,
    slots: Vec<PortMapSlot<T>>,
    retired_slots: usize,
    names: PortNameSetKey,
    topology_version: u64,
    snapshot_names: OnceLock<Arc<[Arc<str>]>>,
    layout_id: u32,
}

impl<T: Copy> Clone for PortMap<T> {
    fn clone(&self) -> Self {
        Self {
            by_name: self.by_name.clone(),
            slots: self.slots.clone(),
            retired_slots: self.retired_slots,
            names: self.names,
            topology_version: self.topology_version,
            snapshot_names: self.snapshot_names.clone(),
            layout_id: next_port_map_layout_id(),
        }
    }
}

impl<T: Copy> Default for PortMap<T> {
    fn default() -> Self {
        Self {
            by_name: HashMap::default(),
            slots: Vec::new(),
            retired_slots: 0,
            names: PortNameSetKey::default(),
            topology_version: 0,
            snapshot_names: OnceLock::new(),
            layout_id: next_port_map_layout_id(),
        }
    }
}

impl<T: Copy + PartialEq> PartialEq for PortMap<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .keys()
                .all(|name| other.contains_key(name) && self.get(name) == other.get(name))
    }
}

impl<T: Copy> PortMap<T> {
    fn topology_changed(&mut self) {
        self.topology_version = self.topology_version.wrapping_add(1);
        self.snapshot_names.take();
    }

    /// Declare a port without inventing its first sample. A declaration retains
    /// its slot through initial sample publication; reads remain unavailable.
    pub fn declare(&mut self, name: String) -> bool {
        if self.by_name.contains_key(name.as_str()) {
            return false;
        }
        let name: Arc<str> = Arc::from(name);
        self.names.insert(&name);
        let index = self.slots.len();
        self.slots.push(PortMapSlot {
            name: Some(Arc::clone(&name)),
            value: None,
        });
        self.by_name.insert(name, index);
        self.topology_changed();
        true
    }

    /// Insert or replace a named value. Name storage is shared between the
    /// lookup index and its slot, so each declared name has one string buffer.
    pub fn insert(&mut self, name: String, value: T) -> Option<T> {
        if let Some(index) = self.by_name.get(name.as_str()).copied() {
            let slot = self.slots.get_mut(index)?;
            return slot.value.replace(value);
        }

        let name: Arc<str> = Arc::from(name);
        self.names.insert(&name);
        let index = self.allocate_slot(Arc::clone(&name), value);
        self.by_name.insert(name, index);
        self.topology_changed();
        None
    }

    fn allocate_slot(&mut self, name: Arc<str>, value: T) -> usize {
        let index = self.slots.len();
        self.slots.push(PortMapSlot {
            name: Some(name),
            value: Some(value),
        });
        index
    }

    /// Read a value by its authored name.
    #[inline]
    pub fn get(&self, name: &str) -> Option<&T> {
        let index = *self.by_name.get(name)?;
        self.slots.get(index)?.value.as_ref()
    }

    /// Mutably access a value by its authored name.
    #[inline]
    pub fn get_mut(&mut self, name: &str) -> Option<&mut T> {
        let index = *self.by_name.get(name)?;
        self.slots.get_mut(index)?.value.as_mut()
    }

    /// Whether this surface declares `name`.
    #[inline]
    pub fn contains_key(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    /// Resolve a declared name to a process-local slot handle.
    #[inline]
    pub fn resolve_slot(&self, name: &str) -> Option<u64> {
        let index = *self.by_name.get(name)?;
        self.slots.get(index)?.name.as_ref()?;
        encode_port_slot(self.layout_id, index)
    }

    /// Resolve unique requested names in this map's live slot order.
    /// Missing names are omitted; declared, unsampled ports retain their slots.
    /// Selection uses the existing name index without scanning unrelated ports.
    pub fn slots_for_names<'a, 'n>(
        &'a self,
        names: impl IntoIterator<Item = &'n str>,
    ) -> impl Iterator<Item = (&'a str, u64)> {
        let mut selected: Vec<_> = names
            .into_iter()
            .filter_map(|name| self.by_name.get(name).copied())
            .collect();
        selected.sort_unstable();
        selected.dedup();
        selected.into_iter().filter_map(|index| {
            let name = self.slots.get(index)?.name.as_deref()?;
            Some((name, encode_port_slot(self.layout_id, index)?))
        })
    }

    /// Return the process-local layout identity used by resolved slots.
    /// Appending names preserves existing handles; clone, clear, and compaction
    /// replace this identity.
    #[inline]
    pub fn layout_key(&self) -> u32 {
        self.layout_id
    }

    /// Check a declared slot's lifetime independently of numerical availability.
    /// Unsampled declarations are live; removed, cloned and compacted slots are not.
    pub fn contains_slot(&self, handle: u64) -> bool {
        let Some((layout, index)) = decode_port_slot(handle) else {
            return false;
        };
        layout == self.layout_id
            && self
                .slots
                .get(index)
                .is_some_and(|slot| slot.name.is_some())
    }

    /// Withdraw numerical samples while preserving the declared namespace and
    /// its resolved slots. Readers observe unavailable values until publication.
    pub fn invalidate_samples(&mut self) -> bool {
        let mut changed = false;
        for slot in &mut self.slots {
            changed |= slot.value.take().is_some();
        }
        changed
    }

    /// Read by a previously resolved slot. Removing that entry retires its
    /// handle; compaction and map replacement retire the old layout.
    #[inline]
    pub fn get_slot(&self, handle: u64) -> Option<&T> {
        self.get_slot_entry(handle).map(|(_, value)| value)
    }

    /// Read the name and value at a previously resolved slot.
    #[inline]
    pub fn get_slot_entry(&self, handle: u64) -> Option<(&str, &T)> {
        let (layout_id, index) = decode_port_slot(handle)?;
        if layout_id != self.layout_id {
            return None;
        }
        let slot = self.slots.get(index)?;
        Some((slot.name.as_deref()?, slot.value.as_ref()?))
    }

    /// Mutably access a live value by a previously resolved slot.
    #[inline]
    pub fn get_slot_mut(&mut self, handle: u64) -> Option<&mut T> {
        self.get_slot_entry_mut(handle).map(|(_, value)| value)
    }

    /// Borrow a live slot's name and value together for checked sample copies.
    #[inline]
    fn get_slot_entry_mut(&mut self, handle: u64) -> Option<(&str, &mut T)> {
        let (layout_id, index) = decode_port_slot(handle)?;
        if layout_id != self.layout_id {
            return None;
        }
        let slot = self.slots.get_mut(index)?;
        Some((slot.name.as_deref()?, slot.value.as_mut()?))
    }

    /// Remove a declared name and retire its slot without reusing its index.
    pub fn remove(&mut self, name: &str) -> Option<T> {
        let index = self.by_name.remove(name)?;
        let slot = self.slots.get_mut(index)?;
        let removed_name = slot.name.take()?;
        let value = slot.value.take();
        self.names.remove(&removed_name);
        self.retired_slots += 1;
        self.topology_changed();
        if self.retired_slots >= 64 && self.retired_slots > self.by_name.len() {
            self.compact();
        }
        value
    }

    fn compact(&mut self) {
        let mut slots = Vec::with_capacity(self.by_name.len());
        let mut by_name = HashMap::with_capacity_and_hasher(self.by_name.len(), FixedHasher);
        for slot in self.slots.drain(..) {
            if let Some(name) = slot.name {
                let index = slots.len();
                by_name.insert(Arc::clone(&name), index);
                slots.push(PortMapSlot {
                    name: Some(name),
                    value: slot.value,
                });
            }
        }
        self.slots = slots;
        self.by_name = by_name;
        self.retired_slots = 0;
        self.layout_id = next_port_map_layout_id();
    }

    /// Remove every value and release retired storage. Repeated empty clears
    /// are no-ops.
    pub fn clear(&mut self) {
        if self.by_name.is_empty() && self.slots.is_empty() {
            return;
        }
        self.by_name.clear();
        self.names = PortNameSetKey::default();
        self.slots.clear();
        self.retired_slots = 0;
        self.topology_changed();
        self.layout_id = next_port_map_layout_id();
    }

    /// Number of declared names.
    #[inline]
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    /// Whether the map has no declared names.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// Return the incremental topology identity for this map, including
    /// structural edits that restore the same final set of names.
    #[inline]
    pub fn topology_key(&self) -> u64 {
        self.names.finish()
            ^ self.topology_version.rotate_left(23)
            ^ u64::from(self.layout_id).rotate_left(47)
    }

    /// Iterate live names.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().filter_map(|slot| slot.name.as_deref())
    }

    /// Iterate live values.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.slots.iter().filter_map(|slot| slot.value.as_ref())
    }

    /// Iterate live name/value pairs.
    pub fn iter(&self) -> PortMapIter<'_, T> {
        PortMapIter {
            inner: self.slots.iter().filter_map(port_map_slot_ref::<T>),
        }
    }

    /// Capture available samples in slot order for readers outside the world.
    /// The capture owns its values and shares the immutable names with their slots.
    pub fn snapshot_samples(&self) -> PortSampleSnapshot<T> {
        let names = self.snapshot_names.get_or_init(|| {
            self.slots
                .iter()
                .filter_map(|slot| slot.name.clone())
                .collect()
        });
        let mut samples = Vec::with_capacity(self.len());
        for (index, slot) in self
            .slots
            .iter()
            .filter(|slot| slot.name.is_some())
            .enumerate()
        {
            if let Some(value) = slot.value {
                samples.push((index, value));
            }
        }
        PortSampleSnapshot {
            names: Arc::clone(names),
            samples,
        }
    }

    /// Mutably iterate live values.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter_map(|slot| slot.value.as_mut())
    }

    /// Mutably iterate live name/value pairs.
    pub fn iter_mut(&mut self) -> PortMapIterMut<'_, T> {
        PortMapIterMut {
            inner: self.slots.iter_mut().filter_map(port_map_slot_mut::<T>),
        }
    }
}

const PORT_SLOT_INDEX_MASK: u64 = u32::MAX as u64;

#[inline]
fn encode_port_slot(layout_id: u32, index: usize) -> Option<u64> {
    if layout_id == 0 {
        return None;
    }
    let index = u32::try_from(index).ok()?;
    Some((u64::from(layout_id) << 32) | u64::from(index))
}

#[inline]
fn decode_port_slot(handle: u64) -> Option<(u32, usize)> {
    let layout_id = (handle >> 32) as u32;
    (layout_id != 0).then_some((layout_id, (handle & PORT_SLOT_INDEX_MASK) as usize))
}

fn port_map_slot_ref<T: Copy>(slot: &PortMapSlot<T>) -> Option<(&str, &T)> {
    Some((slot.name.as_deref()?, slot.value.as_ref()?))
}

fn port_map_slot_mut<T: Copy>(slot: &mut PortMapSlot<T>) -> Option<(&str, &mut T)> {
    Some((slot.name.as_deref()?, slot.value.as_mut()?))
}

type PortMapIterInner<'a, T> = std::iter::FilterMap<
    std::slice::Iter<'a, PortMapSlot<T>>,
    fn(&'a PortMapSlot<T>) -> Option<(&'a str, &'a T)>,
>;
type PortMapIterMutInner<'a, T> = std::iter::FilterMap<
    std::slice::IterMut<'a, PortMapSlot<T>>,
    fn(&'a mut PortMapSlot<T>) -> Option<(&'a str, &'a mut T)>,
>;

/// Iterator over the public entries of a [`PortMap`].
#[doc(hidden)]
pub struct PortMapIter<'a, T: Copy> {
    inner: PortMapIterInner<'a, T>,
}

impl<'a, T: Copy> Iterator for PortMapIter<'a, T> {
    type Item = (&'a str, &'a T);

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

/// Mutable iterator over the public entries of a [`PortMap`].
#[doc(hidden)]
pub struct PortMapIterMut<'a, T: Copy> {
    inner: PortMapIterMutInner<'a, T>,
}

impl<'a, T: Copy> Iterator for PortMapIterMut<'a, T> {
    type Item = (&'a str, &'a mut T);

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<'a, T: Copy> IntoIterator for &'a PortMap<T> {
    type Item = (&'a str, &'a T);
    type IntoIter = PortMapIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T: Copy> IntoIterator for &'a mut PortMap<T> {
    type Item = (&'a str, &'a mut T);
    type IntoIter = PortMapIterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<T: Copy> From<HashMap<String, T>> for PortMap<T> {
    fn from(values: HashMap<String, T>) -> Self {
        values.into_iter().collect()
    }
}

impl<T: Copy> FromIterator<(String, T)> for PortMap<T> {
    fn from_iter<I: IntoIterator<Item = (String, T)>>(iter: I) -> Self {
        let mut map = Self::default();
        map.extend(iter);
        map
    }
}

impl<T: Copy> Extend<(String, T)> for PortMap<T> {
    fn extend<I: IntoIterator<Item = (String, T)>>(&mut self, iter: I) {
        for (name, value) in iter {
            self.insert(name, value);
        }
    }
}

impl<T: Copy> Index<&str> for PortMap<T> {
    type Output = T;

    fn index(&self, name: &str) -> &Self::Output {
        self.get(name).expect("no entry found for key")
    }
}

impl<T: Copy> IndexMut<&str> for PortMap<T> {
    fn index_mut(&mut self, name: &str) -> &mut Self::Output {
        self.get_mut(name).expect("no entry found for key")
    }
}

/// Scalar specialization used by Modelica and command-value surfaces.
#[derive(Debug, Reflect)]
#[reflect(opaque)]
pub struct ScalarPortMap {
    map: PortMap<f64>,
    /// Destination handles aligned to the last borrowed sample iteration.
    /// Every reuse checks its live name; these hints never establish identity.
    sample_slots: Vec<u64>,
}

impl Clone for ScalarPortMap {
    fn clone(&self) -> Self {
        Self {
            map: self.map.clone(),
            sample_slots: Vec::new(),
        }
    }
}

impl Default for ScalarPortMap {
    fn default() -> Self {
        Self {
            map: PortMap::default(),
            sample_slots: Vec::new(),
        }
    }
}

impl ScalarPortMap {
    /// Copy borrowed named samples, retaining destination slot hints between
    /// snapshots. Stable names avoid hashing and allocation. Source reordering
    /// and destination edits are resolved against each live name and layout;
    /// source cardinality or iteration order alone never validates a hint.
    /// Returns only sample/topology changes, preserving exact `f64` bits.
    pub fn upsert_samples<'a>(
        &mut self,
        samples: impl Iterator<Item = (&'a str, &'a f64)>,
    ) -> bool {
        let mut changed = false;
        let mut count = 0;
        for (index, (name, value)) in samples.enumerate() {
            count = index + 1;
            let retained = self.sample_slots.get(index).copied().and_then(|slot| {
                self.map
                    .get_slot_entry_mut(slot)
                    .filter(|(current_name, _)| *current_name == name)
                    .map(|(_, current)| current)
            });
            match retained {
                Some(current) => {
                    if current.to_bits() != value.to_bits() {
                        *current = *value;
                        changed = true;
                    }
                }
                None => {
                    changed |= self.set(name, *value);
                    let slot = self
                        .resolve_slot(name)
                        .expect("an admitted named sample has a live destination slot");
                    if let Some(retained) = self.sample_slots.get_mut(index) {
                        *retained = slot;
                    } else {
                        self.sample_slots.push(slot);
                    }
                }
            }
        }
        self.sample_slots.truncate(count);
        changed
    }

    /// Set a scalar by borrowed name and report whether its sample or topology
    /// changed. Existing names perform no allocation.
    #[inline]
    pub fn set(&mut self, name: &str, value: f64) -> bool {
        if let Some(current) = self.get_mut(name) {
            if current.to_bits() == value.to_bits() {
                return false;
            }
            *current = value;
            return true;
        }
        self.insert(name.to_owned(), value);
        true
    }

    /// Update a declared scalar without adding a missing name.
    #[inline]
    pub fn set_existing(&mut self, name: &str, value: f64) -> Option<bool> {
        self.set_slot_existing(self.resolve_slot(name)?, value)
    }

    /// Update a declared scalar by its stable slot, including its first sample.
    /// Retired names and replaced layouts cannot receive the write.
    #[inline]
    pub fn set_slot_existing(&mut self, slot: u64, value: f64) -> Option<bool> {
        let (layout_id, index) = decode_port_slot(slot)?;
        if layout_id != self.map.layout_id {
            return None;
        }
        let slot = self.map.slots.get_mut(index)?;
        slot.name.as_ref()?;
        let changed = slot
            .value
            .is_none_or(|current| current.to_bits() != value.to_bits());
        if changed {
            slot.value = Some(value);
        }
        Some(changed)
    }
}

impl Deref for ScalarPortMap {
    type Target = PortMap<f64>;

    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl<'a> IntoIterator for &'a ScalarPortMap {
    type Item = (&'a str, &'a f64);
    type IntoIter = PortMapIter<'a, f64>;

    fn into_iter(self) -> Self::IntoIter {
        self.map.iter()
    }
}

impl<'a> IntoIterator for &'a mut ScalarPortMap {
    type Item = (&'a str, &'a mut f64);
    type IntoIter = PortMapIterMut<'a, f64>;

    fn into_iter(self) -> Self::IntoIter {
        self.map.iter_mut()
    }
}

impl std::ops::DerefMut for ScalarPortMap {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.map
    }
}

impl From<HashMap<String, f64>> for ScalarPortMap {
    fn from(values: HashMap<String, f64>) -> Self {
        Self {
            map: values.into(),
            sample_slots: Vec::new(),
        }
    }
}

impl FromIterator<(String, f64)> for ScalarPortMap {
    fn from_iter<I: IntoIterator<Item = (String, f64)>>(iter: I) -> Self {
        Self {
            map: iter.into_iter().collect(),
            sample_slots: Vec::new(),
        }
    }
}

impl Extend<(String, f64)> for ScalarPortMap {
    fn extend<I: IntoIterator<Item = (String, f64)>>(&mut self, iter: I) {
        self.map.extend(iter);
    }
}

impl Index<&str> for ScalarPortMap {
    type Output = f64;

    fn index(&self, name: &str) -> &Self::Output {
        self.get(name).expect("no entry found for key")
    }
}

impl IndexMut<&str> for ScalarPortMap {
    fn index_mut(&mut self, name: &str) -> &mut Self::Output {
        self.get_mut(name).expect("no entry found for key")
    }
}

/// Durable invalidation generation for the shared runtime port surface.
///
/// Port identity is not a sampled value. A consumer may be hidden when an
/// owner changes its declared contract, so a transient event would be lossy.
/// Owner checks advance this monotonic generation after a component's port
/// surface or published metadata changes; consumers retain the last generation they
/// projected and rebuild only when it differs. Live port values must not advance
/// it.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortTopologyRevision(pub u64);

impl PortTopologyRevision {
    /// Advance the invalidation generation after a port surface or contract change.
    #[inline]
    pub fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

/// Last structural identity observed for each port-owner component and entity.
///
/// A port owner may update one ECS component for both live samples and declared
/// names. The owner-side change check records only the identity key, so a live
/// update still marks the component changed but does not invalidate the port
/// projection. Entity membership is handled by the lifecycle observers below.
#[derive(Resource, Default)]
pub struct PortTopologyState {
    keys: HashMap<(TypeId, Entity), u64>,
}

impl PortTopologyState {
    /// Observe a component-owned structural key, deriving it on first admission
    /// or when that owner changed. The caller must also mark a new containing
    /// owner changed if this component could have been edited outside its scope.
    /// Returns the current key and whether an already-observed key differs.
    pub fn observe_if_changed<T: 'static>(
        &mut self,
        entity: Entity,
        owner_changed: bool,
        derive_key: impl FnOnce() -> u64,
    ) -> (u64, bool) {
        if !owner_changed && let Some(key) = self.keys.get(&(TypeId::of::<T>(), entity)) {
            return (*key, false);
        }
        let key = derive_key();
        (key, self.changed::<T>(entity, key))
    }

    /// Record one structural key and report whether an already-observed key
    /// differs. The first observation seeds the cache; the lifecycle observer
    /// has already published the add as the structural invalidation.
    pub fn changed<T: 'static>(&mut self, entity: Entity, key: u64) -> bool {
        self.keys
            .insert((TypeId::of::<T>(), entity), key)
            .is_some_and(|previous| previous != key)
    }

    /// Forget a removed owner component so an entity id cannot retain a stale
    /// identity if that id is later reused by Bevy.
    pub fn forget<T: 'static>(&mut self, entity: Entity) {
        self.keys.remove(&(TypeId::of::<T>(), entity));
    }
}

/// Advance the port-surface generation when a component-owned backend candidate
/// is added. The owning plugin supplies the observer for the component types it
/// registers in its backend.
pub fn bump_port_topology_on_add<T: Component>(
    _trigger: On<Add<T>>,
    mut revision: ResMut<PortTopologyRevision>,
) {
    revision.bump();
}

/// Advance the port-surface generation when a component-owned backend candidate
/// is removed. `On<Remove<T>>` also covers entity teardown, so a hidden panel
/// cannot retain a despawned candidate until its next full sample.
pub fn bump_port_topology_on_remove<T: Component>(
    trigger: On<Remove<T>>,
    mut revision: ResMut<PortTopologyRevision>,
    mut state: ResMut<PortTopologyState>,
) {
    state.forget::<T>(trigger.entity);
    revision.bump();
}

/// Direction (causality) of a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Reflect)]
pub enum PortDirection {
    /// Port receives values from connections.
    In,
    /// Port provides values to connections.
    Out,
    /// Port can both receive and provide values.
    InOut,
}

/// Runtime value kind carried by a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Reflect)]
pub enum PortValueType {
    /// Continuous engineering scalar exchanged as `f64`.
    Scalar,
}

impl PortValueType {
    /// Stable API/UI spelling for this kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
        }
    }
}

/// Metadata describing the value and control contract of a discovered port.
///
/// The runtime currently exposes scalar `f64` values end to end. Keeping that
/// fact here, beside the registry that owns the port surface, gives native UI
/// and API consumers one authoritative place for units, validation, and
/// control ownership instead of making them infer policy from port names.
#[derive(Debug, Clone, PartialEq)]
pub struct PortMetadata {
    /// Stable value kind shown to generic consumers.
    pub value_type: PortValueType,
    /// Resolved engineering unit, when the owner knows its dimension and scale.
    pub unit: Option<UnitReference>,
    /// Coordinate frame of this scalar, when it represents a frame-bound value.
    pub frame: Option<CoordinateFrameId>,
    /// Inclusive lower validation bound, if one exists.
    pub min: Option<f64>,
    /// Inclusive upper validation bound, if one exists.
    pub max: Option<f64>,
    /// The subsystem that owns the value.
    pub source: Cow<'static, str>,
    /// The authority currently responsible for changing the value.
    pub authority: Cow<'static, str>,
    /// Whether the port owner accepts manual writes through `SetPorts`.
    pub writable: bool,
}

impl PortMetadata {
    /// Build metadata for the scalar port contract. Static owner labels are
    /// borrowed during live validation; dynamic labels retain owned storage.
    pub fn scalar(
        direction: PortDirection,
        unit: Option<UnitReference>,
        min: Option<f64>,
        max: Option<f64>,
        source: impl Into<Cow<'static, str>>,
        authority: impl Into<Cow<'static, str>>,
        writable: bool,
        frame: Option<CoordinateFrameId>,
    ) -> Self {
        Self {
            value_type: PortValueType::Scalar,
            unit,
            frame,
            min,
            max,
            source: source.into(),
            authority: authority.into(),
            writable: writable && matches!(direction, PortDirection::In | PortDirection::InOut),
        }
    }

    /// Validate the owner-declared contract before it is used to admit writes.
    pub fn validate_contract(&self) -> Result<(), PortMetadataError> {
        if self.source.trim().is_empty() {
            return Err(PortMetadataError::EmptySource);
        }
        if self.authority.trim().is_empty() {
            return Err(PortMetadataError::EmptyAuthority);
        }
        if self.min.is_some_and(|min| !min.is_finite()) {
            return Err(PortMetadataError::NonFiniteMinimum);
        }
        if self.max.is_some_and(|max| !max.is_finite()) {
            return Err(PortMetadataError::NonFiniteMaximum);
        }
        if self.min.zip(self.max).is_some_and(|(min, max)| min > max) {
            return Err(PortMetadataError::ReversedRange);
        }
        Ok(())
    }

    /// Validate a value before dispatching it to a writable port, and return the
    /// value to write. See [`Self::admit_value`].
    pub fn validate(&self, value: f64) -> Result<f64, String> {
        self.validate_contract()
            .map_err(|error| error.to_string())?;
        self.admit_value(value)
    }

    /// Admit a value to the declared range.
    ///
    /// A calculation that ends exactly at a limit can miss it by rounding: a
    /// solver answers `-3e-136` where the physics says zero. A value beyond a
    /// limit by no more than [`Self::round_off`] is that limit, and the limit is
    /// what gets written, so no reader ever sees a value outside the range.
    /// Everything further out is refused.
    fn admit_value(&self, value: f64) -> Result<f64, String> {
        if !value.is_finite() {
            return Err("value must be finite".into());
        }
        if let Some(min) = self.min
            && value < min
        {
            return if min - value <= self.round_off() {
                Ok(min)
            } else {
                Err(format!("value must be ≥ {min:?}"))
            };
        }
        if let Some(max) = self.max
            && value > max
        {
            return if value - max <= self.round_off() {
                Ok(max)
            } else {
                Err(format!("value must be ≤ {max:?}"))
            };
        }
        Ok(value)
    }

    /// Largest distance beyond a limit that counts as arithmetic rounding:
    /// `1e-12` of the larger limit, some thousands of `f64` rounding steps. A
    /// limit at the edge of what the `f32` solver can hold says nothing about the
    /// size of the quantity and does not count. A range left with no limit but
    /// zero carries no scale and uses the port's unit.
    fn round_off(&self) -> f64 {
        const RELATIVE: f64 = 1.0e-12;
        const SOLVER_EDGE: f64 = 1.0 / f32::MIN_POSITIVE as f64;
        let scale = [self.min, self.max]
            .into_iter()
            .flatten()
            .map(f64::abs)
            .filter(|limit| *limit < SOLVER_EDGE)
            .fold(0.0, f64::max);
        RELATIVE * if scale > 0.0 { scale } else { 1.0 }
    }
}

/// Invalid owner-provided port contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortMetadataError {
    /// The subsystem that owns the value is missing.
    EmptySource,
    /// The authority responsible for changes is missing.
    EmptyAuthority,
    /// The inclusive lower bound is not finite.
    NonFiniteMinimum,
    /// The inclusive upper bound is not finite.
    NonFiniteMaximum,
    /// The inclusive lower bound exceeds the upper bound.
    ReversedRange,
}

impl fmt::Display for PortMetadataError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::EmptySource => "port metadata source must not be empty",
            Self::EmptyAuthority => "port metadata authority must not be empty",
            Self::NonFiniteMinimum => "port metadata lower bound must be finite",
            Self::NonFiniteMaximum => "port metadata upper bound must be finite",
            Self::ReversedRange => "port metadata lower bound exceeds upper bound",
        })
    }
}

impl std::error::Error for PortMetadataError {}

/// What an owner declares about a port, independent of its live value.
#[derive(Debug, Clone, PartialEq)]
pub struct PortContract {
    /// Port name — the key in the owning backend, or the canonical name for a
    /// single-value backend.
    pub name: String,
    /// Causality.
    pub direction: PortDirection,
    /// Owner-provided type, unit, validation, source, and authority.
    pub metadata: PortMetadata,
}

/// A discovered port with its live value and owner-provided metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct PortInfo {
    /// Port name — the key in the owning backend, or the canonical name for a
    /// single-value backend.
    pub name: String,
    /// Causality.
    pub direction: PortDirection,
    /// Current owner sample. `None` means the port is declared but has not
    /// produced a readable sample; it is never encoded as a numeric zero.
    pub value: Option<f64>,
    /// Owner-provided type, unit, validation, source, and authority.
    pub metadata: PortMetadata,
}

/// A port owner as seen by the registry, including the precedence used when
/// more than one backend exposes the same public name.
#[derive(Debug, Clone, PartialEq)]
pub struct PortOwnerInfo {
    /// Opaque registration identity within this registry and its snapshots.
    pub backend: PortBackendId,
    /// Public port name.
    pub name: String,
    /// Causality declared by the owner.
    pub direction: PortDirection,
    /// Registration order used by [`PortRegistry::write_port`] and the read
    /// methods. Lower values win.
    pub precedence: usize,
    /// Owner-provided domain/backend description.
    pub metadata: PortMetadata,
}

/// Opaque process-local registration identity. It is meaningful only within
/// the registry that issued it and snapshots cloned from that registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PortBackendId(usize);

/// A process-local handle to one registered port backend.
///
/// It is captured by inspection projections so a later live-value read can
/// address the original owner directly instead of folding over every backend
/// again. Like [`ResolvedPort`], it is valid only for the current registry
/// ordering and must not be serialized.
#[derive(Clone, Copy, Debug, Default)]
pub struct PortHandle {
    backend: usize,
    slot: Option<u64>,
    reader: Option<fn(&World, Entity, u64) -> Option<f64>>,
}

impl PartialEq for PortHandle {
    fn eq(&self, other: &Self) -> bool {
        self.backend == other.backend && self.slot == other.slot
    }
}

impl Eq for PortHandle {}

/// The access side on which a duplicate public name collides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PortCollisionDirection {
    /// More than one owner can receive a write.
    Input,
    /// More than one owner can provide a read value.
    Output,
    /// More than one bidirectional owner exposes the same name.
    InOut,
}

/// Multiple runtime owners of one public port name on one entity.
#[derive(Debug, Clone, PartialEq)]
pub struct PortCollision {
    /// Public port name.
    pub name: String,
    /// Access side that is ambiguous.
    pub direction: PortCollisionDirection,
    /// Owners in registry precedence order. The first entry is the owner that
    /// receives the corresponding registry operation.
    pub owners: Vec<PortOwnerInfo>,
}

/// A declared port identity and causality, supplied by its owning backend.
/// A declaration does not imply that the owner has produced a live sample.
#[derive(Debug, Clone)]
pub struct PortDeclaration {
    /// Port name — the key in the owning backend, or the canonical name for a
    /// single-value backend.
    pub name: String,
    /// Causality.
    pub direction: PortDirection,
    slot: Option<u64>,
}

/// One backend declaration query. Inspection collects selected owned rows; a named
/// query borrows its name and records the first matching direction and slot.
/// Both paths consume the same owner declarations, independent of live samples.
pub struct PortDeclarationQuery<'a> {
    target: PortDeclarationTarget<'a>,
}

enum PortDeclarationTarget<'a> {
    All {
        out: &'a mut Vec<PortDeclaration>,
        names: Option<&'a HashSet<&'a str>>,
    },
    Named {
        name: &'a str,
        side: ResolvedPortSide,
        declaration: Option<(PortDirection, Option<u64>)>,
    },
}

impl<'a> PortDeclarationQuery<'a> {
    /// Collect every declaration in the backend's enumeration order.
    pub fn all(out: &'a mut Vec<PortDeclaration>) -> Self {
        Self::matching(out, None)
    }

    fn matching(out: &'a mut Vec<PortDeclaration>, names: Option<&'a HashSet<&'a str>>) -> Self {
        Self {
            target: PortDeclarationTarget::All { out, names },
        }
    }

    fn named(name: &'a str, side: ResolvedPortSide) -> Self {
        Self {
            target: PortDeclarationTarget::Named {
                name,
                side,
                declaration: None,
            },
        }
    }

    /// The exact requested name, when discovery is limited to one port.
    /// Owners with indexed storage can query it without traversing their surface.
    pub fn requested_name(&self) -> Option<&'a str> {
        match &self.target {
            PortDeclarationTarget::All { .. } => None,
            PortDeclarationTarget::Named { name, .. } => Some(name),
        }
    }

    /// Whether this query can consume a declaration with this causality.
    pub fn accepts_direction(&self, direction: PortDirection) -> bool {
        match &self.target {
            PortDeclarationTarget::All { .. } => true,
            PortDeclarationTarget::Named { side, .. } => match side {
                ResolvedPortSide::Input => {
                    matches!(direction, PortDirection::In | PortDirection::InOut)
                }
                ResolvedPortSide::Output => {
                    matches!(direction, PortDirection::Out | PortDirection::InOut)
                }
            },
        }
    }

    /// Publish a borrowed declaration. Only an inspection query copies its name.
    /// `slot` is the owner's process-local value reference, independent of sample
    /// availability. A declaration without a slot still wins name precedence.
    pub fn declare(&mut self, name: &str, direction: PortDirection, slot: Option<u64>) {
        if !self.accepts_direction(direction) {
            return;
        }
        match &mut self.target {
            PortDeclarationTarget::All { out, names } => {
                if names.as_ref().is_none_or(|names| names.contains(name)) {
                    out.push(PortDeclaration {
                        name: name.to_owned(),
                        direction,
                        slot,
                    });
                }
            }
            PortDeclarationTarget::Named {
                name: requested,
                declaration: found,
                ..
            } => {
                if name == *requested && found.is_none() {
                    *found = Some((direction, slot));
                }
            }
        }
    }

    fn declaration(&self) -> Option<(PortDirection, Option<u64>)> {
        match &self.target {
            PortDeclarationTarget::All { .. } => None,
            PortDeclarationTarget::Named { declaration, .. } => *declaration,
        }
    }
}

/// Declare map-backed ports through the owner's indexed name storage.
/// The backend validates each selected entry's optional stored value before
/// publishing it. A scalar declaration can precede its first readable sample.
#[inline]
pub fn declare_map<T: Copy>(
    out: &mut PortDeclarationQuery<'_>,
    map: &PortMap<T>,
    dir: PortDirection,
    mut accept: impl FnMut(Option<T>) -> bool,
) {
    if !out.accepts_direction(dir) {
        return;
    }
    let mut publish = |out: &mut PortDeclarationQuery<'_>, name: &str, slot: Option<u64>| {
        if accept(slot.and_then(|slot| map.get_slot(slot)).copied()) {
            out.declare(name, dir, slot);
        }
    };
    if let Some(name) = out.requested_name() {
        if let Some(slot) = map.resolve_slot(name) {
            publish(out, name, Some(slot));
        }
    } else if let PortDeclarationTarget::All {
        names: Some(names), ..
    } = &out.target
    {
        for (name, slot) in map.slots_for_names(names.iter().copied()) {
            publish(out, name, Some(slot));
        }
    } else {
        for name in map.keys() {
            publish(out, name, map.resolve_slot(name));
        }
    }
}

/// Return an order-independent cache key for a backend's port-name set.
///
/// Values are deliberately excluded: a topology key changes only when port
/// identity changes, so live samples can be refreshed without rebuilding the
/// metadata rows.
pub fn port_name_set_key<'a, I, N>(names: I) -> u64
where
    I: IntoIterator<Item = &'a N>,
    N: AsRef<str> + ?Sized + 'a,
{
    let mut key = PortNameSetKey::default();
    for name in names {
        key.insert(name.as_ref());
    }
    key.finish()
}

/// Return an order-independent cache key for a named port-to-entity map.
///
/// Entity identity is part of a projected surface's structure: replacing the
/// endpoint behind an unchanged name must invalidate consumers just as adding
/// or removing the name does. Values are not part of this key.
pub fn port_entity_map_key<'a, I, N>(entries: I) -> u64
where
    I: IntoIterator<Item = (&'a N, &'a Entity)>,
    N: AsRef<str> + ?Sized + 'a,
{
    let mut key = 0xcbf29ce484222325u64;
    let mut count = 0u64;
    for (name, entity) in entries {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        name.as_ref().hash(&mut hasher);
        entity.hash(&mut hasher);
        key = key.wrapping_add(hasher.finish().rotate_left(17));
        count = count.wrapping_add(1);
    }
    key ^ count.rotate_left(41)
}

/// One port-bearing backend, expressed as an entity enumerator plus operations
/// over `(World, Entity)`.
///
/// Ops are plain `fn` pointers (non-capturing closures), so a backend is `Copy`
/// and the registry is cheap to clone out of the world for `&mut World` access.
/// Each op is causality-correct: `read_output`/`read_input` see only the matching
/// direction. Writable inputs use an owner-resolved slot so validation and
/// application address the same port. A single-value backend is bidirectional —
/// its one scalar *is* both its output and input.
#[derive(Clone, Copy)]
pub struct PortBackend {
    /// Append entities owned by this backend to `out`.
    ///
    /// This is the backend's authoritative discovery boundary. Consumers that
    /// need to inspect all ports must use [`PortRegistry::port_entities`]
    /// instead of scanning every ECS entity and probing every backend.
    pub list_entities: fn(&mut World, &mut Vec<Entity>),
    /// Return a key for this backend's declared contract on `entity`.
    ///
    /// The key must ignore live values and change when port names, directions,
    /// bounds, units, frames, writability, or other published metadata change.
    /// The owning plugin publishes [`PortTopologyRevision`] when this key changes.
    /// Resolved leases also check the complete precedence prefix at exchange;
    /// owners should retain precomputed structural keys rather than scan values.
    /// This validates cached metadata while observing dynamic authored surfaces.
    pub topology_key: fn(&World, Entity) -> u64,
    /// Publish this backend's live declarations (outputs then inputs) through
    /// the query. Use its requested name for indexed discovery; never infer a
    /// declaration from the presence of a numeric sample. Publish direction and
    /// optional slot together; writable inputs require a slot and `write_slot`.
    pub declare_ports: fn(&World, Entity, &mut PortDeclarationQuery<'_>),
    /// Describe every port published by `declare_ports`. This callback is mandatory so
    /// the owning backend, rather than a registry fallback, defines each port's
    /// value, unit, bounds, authority, source, and writability contract.
    /// Receives the live declaration's slot under the same immutable World
    /// borrow. Coalesced inspection directions retain the first declaration's
    /// slot; an owner with distinct input/output slots selects its shared
    /// contract for that merged direction.
    pub metadata: fn(&World, Entity, &str, PortDirection, Option<u64>) -> PortMetadata,
    /// Read the **output** named `name`, or `None`.
    pub read_output: fn(&World, Entity, &str) -> Option<f64>,
    /// Read the **input** named `name`, or `None`.
    pub read_input: fn(&World, Entity, &str) -> Option<f64>,
    /// Algebraic relation active during consistent initialization. The same
    /// declared owner selects this relation; it never supplies a guessed sample.
    pub initial_expression: Option<PortInitialExpressionReader>,
    /// Read the value at a previously-resolved `slot`. `None` if the slot no
    /// longer backs a live value. The shared port-topology revision requires
    /// compiled consumers to rebuild locators at their next deterministic
    /// boundary; a stale locator is not retried as a named read.
    pub read_slot: Option<fn(&World, Entity, u64) -> Option<f64>>,
    /// Read the input-side value at a previously-resolved `slot`. Kept separate
    /// from `read_slot` because one name may expose distinct input and output
    /// values on the same entity.
    pub read_input_slot: Option<fn(&World, Entity, u64) -> Option<f64>>,
    /// Commit `value` to a previously-resolved input slot.
    ///
    /// The registry preflights every write in a batch against the same
    /// exclusive `World` before invoking any writer. This callback is therefore
    /// an infallible commit operation: it must only update the already-resolved
    /// value and must not alter port topology. Aliases of one writable storage
    /// cell must declare the same slot, which is the batch's duplicate identity.
    pub write_slot: Option<fn(&mut World, Entity, u64, f64)>,
}

/// A scalar dependency in an owner's initialization equation.
#[derive(Clone, Debug)]
pub struct PortInitialTerm {
    pub entity: Entity,
    pub name: String,
    pub direction: PortDirection,
    pub coefficient: f64,
}

/// An affine initialization equation over declared scalar ports.
#[derive(Clone, Debug)]
pub struct PortInitialExpression {
    pub constant: f64,
    pub terms: Vec<PortInitialTerm>,
}

/// An owner's initial-coordinate source contract. Pending relations never
/// permit a numerical read of a partially prepared topology.
#[derive(Clone, Debug)]
pub enum PortInitialSource {
    /// The owner supplies an independent current numerical sample.
    Sample,
    /// The owner's initial relation is still being prepared.
    Pending,
    /// The owner supplies an exact affine relation over declared ports.
    Expression(PortInitialExpression),
}

pub type PortInitialExpressionReader =
    fn(&World, Entity, &str, PortDirection) -> Result<PortInitialSource, String>;

/// A process-local resolved locator for one port on one backend — the FMI
/// *valueReference* analogue, including the causality side selected at resolve.
///
/// `slot` is an opaque `u64` the **owning backend** encodes and decodes; it is
/// meaningful only within this process/run and MUST NEVER be serialized or sent
/// on the wire (resolve fresh on every peer — slots are process-local, like FMI
/// value references). Produced by [`PortRegistry::resolve_output`],
/// [`PortRegistry::resolve_input`], or [`PortRegistry::resolve_input_read`], consumed by
/// [`read_resolved`](PortRegistry::read_resolved) /
/// [`write_resolved`](PortRegistry::write_resolved). Reads dispatch by slot;
/// writes preflight the live owner contract once before committing that slot.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPort {
    /// Index of the owning backend in the registry (its registration order).
    backend: usize,
    /// Backend-private opaque locator.
    slot: u64,
    /// Text retained for inspection and terminal diagnostics, not numerical lookup.
    name: Arc<str>,
    /// Declared direction at resolution, preserved for live metadata reads.
    direction: PortDirection,
    /// Required owner contract at resolution time.
    metadata: PortMetadata,
    metadata_validation: Result<(), PortMetadataError>,
    /// Exact registry, entity and complete precedence-prefix contract admitted at resolution.
    lease: PortContractLease,
    /// Causality side used to resolve this locator.
    side: ResolvedPortSide,
}

impl ResolvedPort {
    /// Share identical precedence-key sequences within a collection of resolved
    /// endpoints. Entity, world, registration and revision remain per locator.
    pub fn share_contract_keys<'a>(ports: impl IntoIterator<Item = &'a mut Self>) {
        let mut layouts = HashSet::<Arc<[u64]>>::new();
        for port in ports {
            let keys = &mut port.lease.owner_keys;
            if let Some(shared) = layouts.get(keys.as_ref()) {
                *keys = Arc::clone(shared);
            } else {
                layouts.insert(Arc::clone(keys));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResolvedPortSide {
    Input,
    Output,
}

/// Immutable contract captured at name resolution, shared by its numeric writes.
/// Prefix keys include higher-precedence backends even when they own no endpoint.
#[derive(Clone)]
struct PortContractLease {
    registry: Arc<Vec<PortBackend>>,
    world: bevy::ecs::world::WorldId,
    entity: Entity,
    revision: u64,
    owner_keys: Arc<[u64]>,
}

/// Immutable world provenance sampled once for an uninterrupted port transaction.
#[derive(Clone, Copy)]
struct PortContractContext<'a> {
    registry: &'a PortRegistry,
    world: &'a World,
    revision: Option<u64>,
}

impl<'a> PortContractContext<'a> {
    fn capture(registry: &'a PortRegistry, world: &'a World) -> Self {
        Self {
            registry,
            world,
            revision: world
                .get_resource::<PortTopologyRevision>()
                .map(|revision| revision.0),
        }
    }

    fn matches(self, entity: Entity, lease: &PortContractLease) -> bool {
        Arc::ptr_eq(&self.registry.backends, &lease.registry)
            && self.world.id() == lease.world
            && entity == lease.entity
            && self.revision == Some(lease.revision)
            && lease.owner_keys.len() <= self.registry.backends.len()
    }

    fn is_current(self, entity: Entity, lease: &PortContractLease) -> bool {
        self.matches(entity, lease)
            && self.world.entities().contains(entity)
            && self
                .registry
                .backends
                .iter()
                .zip(lease.owner_keys.iter())
                .all(|(owner, key)| (owner.topology_key)(self.world, entity) == *key)
    }
}

impl fmt::Debug for PortContractLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PortContractLease")
            .field("registry", &Arc::as_ptr(&self.registry))
            .field("world", &self.world)
            .field("entity", &self.entity)
            .field("revision", &self.revision)
            .field("owner_keys", &self.owner_keys)
            .finish()
    }
}

impl PartialEq for PortContractLease {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.registry, &other.registry)
            && self.world == other.world
            && self.entity == other.entity
            && self.revision == other.revision
            && self.owner_keys == other.owner_keys
    }
}

/// Why a value could not be admitted by the owning input port.
#[derive(Clone, Debug, PartialEq)]
pub enum PortWriteErrorKind {
    /// No backend owns this input name on the target.
    UnknownInput,
    /// The owner explicitly marked the input as non-writable.
    NotWritable,
    /// The owner did not provide a resolved slot writer for this input.
    UnsupportedWritePath,
    /// The owner supplied an invalid port contract.
    InvalidMetadata { reason: String },
    /// The proposed value violated the owner-supplied contract.
    InvalidValue {
        value: f64,
        unit: Option<String>,
        min: Option<f64>,
        max: Option<f64>,
        reason: String,
    },
    /// A cached resolved handle no longer identifies this input.
    StaleResolution,
    /// The shared topology revision resource is required for safe write
    /// preparation and resolved-handle validation.
    TopologyRevisionUnavailable,
    /// A batch contains more than one write to the same input.
    DuplicateWrite,
}

/// Structured failure returned by the shared port write boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct PortWriteError {
    /// Target input name.
    pub port: String,
    /// Port owner when resolution found one.
    pub owner: Option<String>,
    /// Rejection category and owner-supplied reason.
    pub kind: PortWriteErrorKind,
}

impl fmt::Display for PortWriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let owner = self
            .owner
            .as_deref()
            .map(|owner| format!(" (owner: {owner})"))
            .unwrap_or_default();
        match &self.kind {
            PortWriteErrorKind::UnknownInput => {
                write!(formatter, "unknown input port `{}`", self.port)
            }
            PortWriteErrorKind::NotWritable => write!(
                formatter,
                "input port `{}` is not writable{owner}",
                self.port
            ),
            PortWriteErrorKind::UnsupportedWritePath => write!(
                formatter,
                "input port `{}` has no resolved slot writer{owner}",
                self.port
            ),
            PortWriteErrorKind::InvalidMetadata { reason } => write!(
                formatter,
                "input port `{}` has invalid owner metadata{owner}: {reason}",
                self.port
            ),
            PortWriteErrorKind::InvalidValue {
                value,
                unit,
                min,
                max,
                reason,
            } => {
                let range = match (min, max) {
                    (Some(min), Some(max)) => format!("; allowed range {min:?}..={max:?}"),
                    (Some(min), None) => format!("; allowed minimum {min:?}"),
                    (None, Some(max)) => format!("; allowed maximum {max:?}"),
                    (None, None) => String::new(),
                };
                write!(
                    formatter,
                    "value {value:?}{} for input port `{}` was rejected{owner}{range}: {reason}",
                    unit.as_deref()
                        .map(|unit| format!(" {unit}"))
                        .unwrap_or_default(),
                    self.port
                )
            }
            PortWriteErrorKind::StaleResolution => {
                write!(formatter, "resolved input port `{}` is stale", self.port)
            }
            PortWriteErrorKind::TopologyRevisionUnavailable => write!(
                formatter,
                "input port `{}` cannot be written without the shared topology revision{owner}",
                self.port
            ),
            PortWriteErrorKind::DuplicateWrite => write!(
                formatter,
                "input port `{}` appears more than once in the write batch{owner}",
                self.port
            ),
        }
    }
}

impl std::error::Error for PortWriteError {}

/// Owner callback that stores an admitted value in its slot.
type PortCommit = fn(&mut World, Entity, u64, f64);

/// A validated input snapshot retained for a later, revalidated batch commit.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedPortWrite {
    backend: usize,
    entity: Entity,
    name: Arc<str>,
    direction: PortDirection,
    metadata: PortMetadata,
    lease: PortContractLease,
    slot: u64,
    value: f64,
}

impl PreparedPortWrite {
    /// Registry-local identity of the precedence-winning input backend.
    pub fn backend_id(&self) -> PortBackendId {
        PortBackendId(self.backend)
    }

    /// Target entity prepared by the owner registry.
    pub fn entity(&self) -> Entity {
        self.entity
    }

    /// Canonical input name prepared by the owner registry.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Finite scalar value validated against the owner contract.
    pub fn value(&self) -> f64 {
        self.value
    }
}

/// Reusable staging storage for one exclusively borrowed input transaction.
/// It retains capacity, not permission to commit a write in a later world state.
#[derive(Default)]
pub struct InputWriteBuffer {
    writes: Vec<StagedInputWrite>,
    /// Indexes into `writes`; duplicate checks borrow its admitted identities.
    unique: HashTable<usize>,
    contracts: ScopedContractProofs,
}

/// Live owner keys sampled only during one uninterrupted immutable World borrow.
/// Storage survives transactions; proofs never do.
#[derive(Default)]
struct ScopedContractProofs {
    entities: HashTable<usize>,
    entries: Vec<EntityContractProof>,
    used: usize,
}

struct EntityContractProof {
    entity: Entity,
    keys: Vec<u64>,
    verified: Option<Arc<[u64]>>,
}

impl ScopedContractProofs {
    fn reset(&mut self) {
        for proof in &mut self.entries[..self.used] {
            proof.verified = None;
        }
        self.entities.clear();
        self.used = 0;
    }

    fn is_current(
        &mut self,
        context: PortContractContext<'_>,
        entity: Entity,
        lease: &PortContractLease,
    ) -> bool {
        if !context.matches(entity, lease) {
            return false;
        }
        let entries = &mut self.entries;
        let hash = FixedHasher.hash_one(entity);
        let index = match self.entities.entry(
            hash,
            |&i| entries[i].entity == entity,
            |&i| FixedHasher.hash_one(entries[i].entity),
        ) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                if !context.world.entities().contains(entity) {
                    return false;
                }
                let index = self.used;
                self.used += 1;
                if index == entries.len() {
                    entries.push(EntityContractProof {
                        entity,
                        keys: Vec::new(),
                        verified: None,
                    });
                }
                entries[index].entity = entity;
                entries[index].keys.clear();
                entry.insert(index);
                index
            }
        };
        let proof = &mut entries[index];
        if proof
            .verified
            .as_ref()
            .is_some_and(|keys| Arc::ptr_eq(keys, &lease.owner_keys))
        {
            return true;
        }
        let count = lease.owner_keys.len();
        if proof.keys.len() < count {
            for owner in &context.registry.backends[proof.keys.len()..count] {
                proof.keys.push((owner.topology_key)(context.world, entity));
            }
        }
        if proof.keys[..count] != *lease.owner_keys {
            return false;
        }
        proof.verified = Some(Arc::clone(&lease.owner_keys));
        true
    }
}

/// Commit data admitted under the transaction's uninterrupted world borrow.
/// Metadata is checked during staging; it cannot change before these writes.
struct StagedInputWrite {
    commit: fn(&mut World, Entity, u64, f64),
    entity: Entity,
    backend: usize,
    slot: u64,
    value: f64,
}

/// Input staging with an immutable view of the transaction's exclusive world.
/// Return an error from the enclosing transaction to reject its entire batch.
/// A failed staging call does not include that target, allowing the caller to
/// exclude explicitly pending endpoints without changing other staged values.
pub struct InputWriteTransaction<'a> {
    context: PortContractContext<'a>,
    buffer: &'a mut InputWriteBuffer,
}

impl InputWriteTransaction<'_> {
    /// Read eligibility facts without permitting mutations before commit.
    pub fn world(&self) -> &World {
        self.context.world
    }

    /// Stage a named input through the live precedence-winning owner.
    pub fn stage_input(
        &mut self,
        entity: Entity,
        name: impl Into<Arc<str>>,
        value: f64,
    ) -> Result<(), PortWriteError> {
        let write =
            self.context
                .registry
                .prepare_input_write(self.context.world, entity, name, value)?;
        self.stage(write)
    }

    /// Stage a cached locator while validating its live owner and metadata.
    pub fn stage_resolved(
        &mut self,
        entity: Entity,
        locator: &ResolvedPort,
        value: f64,
    ) -> Result<(), PortWriteError> {
        let (commit, value) = self.context.registry.preflight_resolved_input_write(
            self.context.revision,
            locator,
            value,
            |lease| {
                self.buffer
                    .contracts
                    .is_current(self.context, entity, lease)
            },
        )?;
        self.stage_slot(
            entity,
            locator.backend,
            locator.slot,
            value,
            &locator.name,
            &locator.metadata,
            commit,
        )
    }

    /// Read the current communication point with the transaction's shared owner
    /// proofs. Staged writes are invisible until the complete batch commits.
    pub fn read_resolved(&mut self, entity: Entity, locator: &ResolvedPort) -> Option<f64> {
        if !self
            .buffer
            .contracts
            .is_current(self.context, entity, &locator.lease)
        {
            return None;
        }
        self.context
            .registry
            .read_current_slot(self.context.world, entity, locator)
    }

    fn stage(&mut self, write: PreparedPortWrite) -> Result<(), PortWriteError> {
        let commit = self.context.registry.backends[write.backend]
            .write_slot
            .expect("prepared input write has an admitted commit callback");
        self.stage_slot(
            write.entity,
            write.backend,
            write.slot,
            write.value,
            &write.name,
            &write.metadata,
            commit,
        )
    }

    fn stage_slot(
        &mut self,
        entity: Entity,
        backend: usize,
        slot: u64,
        value: f64,
        name: &str,
        metadata: &PortMetadata,
        commit: fn(&mut World, Entity, u64, f64),
    ) -> Result<(), PortWriteError> {
        let writes = &self.buffer.writes;
        let identity = (entity, backend, slot);
        let hash = FixedHasher.hash_one(identity);
        match self.buffer.unique.entry(
            hash,
            |&index| {
                (
                    writes[index].entity,
                    writes[index].backend,
                    writes[index].slot,
                ) == identity
            },
            |&index| {
                FixedHasher.hash_one((
                    writes[index].entity,
                    writes[index].backend,
                    writes[index].slot,
                ))
            },
        ) {
            Entry::Occupied(_) => {
                return Err(PortWriteError {
                    port: name.to_string(),
                    owner: Some(metadata.source.to_string()),
                    kind: PortWriteErrorKind::DuplicateWrite,
                });
            }
            Entry::Vacant(entry) => {
                entry.insert(writes.len());
            }
        }
        self.buffer.writes.push(StagedInputWrite {
            commit,
            entity,
            backend,
            slot,
            value,
        });
        Ok(())
    }
}

/// Live precedence winner and the slot already found while selecting it.
struct PortOwner {
    backend: usize,
    slot: Option<u64>,
    direction: PortDirection,
}

/// The single registry of port-bearing backends — **the** read/write/list surface
/// for every exposed simulation value, whichever backend owns it.
///
/// Backends are registered (in dependency-correct order) by their owning crate's
/// plugin; the registry folds their discovery and access operations. Registration order is
/// resolution precedence (first match wins). Clones share an immutable backend
/// table, so a `&mut World` caller can retain a snapshot without allocating.
/// Registration detaches a shared table and preserves each snapshot's order.
#[derive(Resource, Clone)]
pub struct PortRegistry {
    backends: Arc<Vec<PortBackend>>,
}

impl Default for PortRegistry {
    fn default() -> Self {
        // Every entity's declared `inputs:*` values use this substrate backend.
        // It is installed with the registry rather than by mobility, Modelica, or
        // a UI plugin, so physical, scripted and future participants share one
        // command/value spelling.
        Self {
            backends: Arc::new(vec![INPUT_PORTS_BACKEND]),
        }
    }
}

/// The runtime storage behind a participant's declared `inputs:*` ports.
///
/// This is deliberately generic: it contains neither vehicle vocabulary nor
/// control/authority policy. A controller, wire, script, or network peer writes
/// these inputs through [`PortRegistry`] exactly as it writes a Modelica input.
const INPUT_PORTS_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<InputPorts>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        world
            .get::<InputPorts>(entity)
            .map_or(0, |inputs| inputs.values.topology_key())
    },
    declare_ports: |world, entity, out| {
        if let Some(inputs) = world.get::<InputPorts>(entity) {
            declare_map(out, &inputs.values, PortDirection::In, |_| true);
        }
    },
    metadata: |_world, _entity, _name, direction, _slot| {
        PortMetadata::scalar(
            direction,
            None,
            None,
            None,
            "input surface",
            "input owner",
            true,
            None,
        )
    },
    read_output: |_world, _entity, _name| None,
    read_input: |world, entity, name| {
        world
            .get::<InputPorts>(entity)
            .and_then(|inputs| inputs.values.get(name).copied())
    },
    initial_expression: None,

    read_slot: None,
    read_input_slot: Some(|world, entity, slot| {
        world
            .get::<InputPorts>(entity)?
            .values
            .get_slot(slot)
            .copied()
    }),
    write_slot: Some(|world, entity, slot, value| {
        let mut inputs = world
            .get_mut::<InputPorts>(entity)
            .expect("prepared input slot still belongs to its InputPorts component");
        let changed = inputs
            .bypass_change_detection()
            .values
            .set_slot_existing(slot, value)
            .expect("prepared input slot remains live through the exclusive commit");
        if changed {
            inputs.set_changed();
        }
    }),
};

impl PortRegistry {
    /// Whether compiled handles belong to this exact immutable backend table.
    pub fn same_registration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.backends, &other.backends)
    }

    /// Capture name-resolution facts once; samples do not enter this contract.
    fn contract_lease(
        &self,
        world: &World,
        entity: Entity,
        backend: usize,
    ) -> Option<PortContractLease> {
        Some(PortContractLease {
            registry: Arc::clone(&self.backends),
            world: world.id(),
            entity,
            revision: world.get_resource::<PortTopologyRevision>()?.0,
            owner_keys: self.backends[..=backend]
                .iter()
                .map(|owner| (owner.topology_key)(world, entity))
                .collect(),
        })
    }

    fn resolved_port(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
        owner: PortOwner,
        side: ResolvedPortSide,
    ) -> Option<ResolvedPort> {
        let metadata = (self.backends[owner.backend].metadata)(
            world,
            entity,
            name,
            owner.direction,
            owner.slot,
        );
        let lease = self.contract_lease(world, entity, owner.backend)?;
        Some(ResolvedPort {
            backend: owner.backend,
            slot: owner.slot?,
            name: Arc::from(name),
            direction: owner.direction,
            metadata_validation: metadata.validate_contract(),
            metadata,
            lease,
            side,
        })
    }

    /// Register a backend. Later registrations have lower precedence on name
    /// collisions. Call from a plugin `build`.
    ///
    /// Precedence follows plugin add-order, which no plugin controls, so a backend
    /// must claim a name only when it genuinely owns it. One that would otherwise
    /// have to guess needs an authoritative set to answer from instead.
    pub fn register(&mut self, backend: PortBackend) -> PortBackendId {
        let id = PortBackendId(self.backends.len());
        Arc::make_mut(&mut self.backends).push(backend);
        id
    }

    /// A registry over `backend` alone, for a World that presents another
    /// World's ports and stores none of its own.
    pub fn replica(backend: PortBackend) -> Self {
        Self {
            backends: Arc::new(vec![backend]),
        }
    }

    /// The generic authored-input storage installed with every registry that
    /// owns ports.
    pub const fn input_storage_backend(&self) -> PortBackendId {
        PortBackendId(0)
    }

    /// Enumerate every entity owned by at least one registered port backend.
    ///
    /// Entity discovery belongs to each backend because only the backend owner
    /// knows which component or authored surface makes an entity eligible. The
    /// registry only merges and deduplicates those authoritative candidate sets;
    /// it never infers ownership by probing the whole ECS world.
    pub fn port_entities(&self, world: &mut World) -> Vec<Entity> {
        self.port_entities_with_topology_keys(world)
            .into_iter()
            .map(|(entity, _)| entity)
            .collect()
    }

    /// Enumerate every backend-owned entity with its combined port-identity key.
    ///
    /// Each backend's key is evaluated alongside that backend's authoritative
    /// entity list. This avoids probing every registered backend for every
    /// candidate while retaining the same combined key for entities exposed by
    /// multiple owners.
    pub fn port_entities_with_topology_keys(&self, world: &mut World) -> Vec<(Entity, u64)> {
        let mut keys: HashMap<Entity, u64> = HashMap::new();
        for (backend_index, backend) in self.backends.iter().enumerate() {
            let mut owned = Vec::new();
            (backend.list_entities)(world, &mut owned);
            owned.sort_unstable_by_key(|entity| entity.to_bits());
            owned.dedup();
            for entity in owned {
                let owner_key = (backend.topology_key)(world, entity);
                let contribution = owner_key.rotate_left((backend_index % 63) as u32);
                keys.entry(entity)
                    .and_modify(|key| *key = key.wrapping_add(contribution))
                    .or_insert(contribution);
            }
        }
        let mut entities: Vec<_> = keys.into_iter().collect();
        entities.sort_unstable_by_key(|(entity, _)| entity.to_bits());
        entities
    }

    /// Return the combined port-identity key for one entity.
    ///
    /// Each backend owns the identity of its own surface; the registry only
    /// combines those owner keys for cache invalidation. Live port values are
    /// intentionally not part of this key.
    pub fn entity_port_topology_key(&self, world: &World, entity: Entity) -> u64 {
        self.backends
            .iter()
            .enumerate()
            .fold(0u64, |key, (index, backend)| {
                let owner_key = (backend.topology_key)(world, entity);
                key.wrapping_add(owner_key.rotate_left((index % 63) as u32))
            })
    }

    /// Enumerate every exposed port with owner-provided metadata.
    /// The sample comes from the owning backend's live reader, independently
    /// from the stable declaration list.
    pub fn entity_port_infos(&self, world: &World, entity: Entity) -> Vec<PortInfo> {
        self.entity_port_infos_with_handles(world, entity)
            .into_iter()
            .map(|(_, info)| info)
            .collect()
    }

    /// Sample only the exposed ports whose exact names are requested.
    ///
    /// Every declared direction and backend owner row for a selected name is
    /// retained in backend declaration order. The declaration query excludes
    /// unselected identities before allocating names or reading owner metadata
    /// and samples; [`declare_map`] uses the existing name index.
    pub fn entity_port_infos_for_names(
        &self,
        world: &World,
        entity: Entity,
        requested_names: &[String],
    ) -> Vec<PortInfo> {
        let requested_names: HashSet<&str> = requested_names.iter().map(String::as_str).collect();
        self.entity_port_infos_with_handles_matching(world, entity, Some(&requested_names))
            .into_iter()
            .map(|(_, info)| info)
            .collect()
    }

    /// Enumerate every exposed port with its owning backend handle.
    ///
    /// This is the cache-friendly inspection surface. The handle lets a
    /// consumer refresh the value through the same owner without re-running
    /// registry precedence resolution on every sample.
    pub fn entity_port_infos_with_handles(
        &self,
        world: &World,
        entity: Entity,
    ) -> Vec<(PortHandle, PortInfo)> {
        self.entity_port_infos_with_handles_matching(world, entity, None)
    }

    fn entity_port_infos_with_handles_matching(
        &self,
        world: &World,
        entity: Entity,
        requested_names: Option<&HashSet<&str>>,
    ) -> Vec<(PortHandle, PortInfo)> {
        self.entity_port_contracts_matching(world, entity, requested_names)
            .into_iter()
            .map(|(handle, port)| {
                let value =
                    self.read_port_for_handle(world, handle, entity, &port.name, port.direction);
                (
                    handle,
                    PortInfo {
                        name: port.name,
                        direction: port.direction,
                        value,
                        metadata: port.metadata,
                    },
                )
            })
            .collect()
    }

    /// Enumerate every exposed port with its owning backend handle, without
    /// reading a value. Read samples later through the handle with
    /// [`read_port_for_handle`](Self::read_port_for_handle).
    pub fn entity_port_contracts(
        &self,
        world: &World,
        entity: Entity,
    ) -> Vec<(PortHandle, PortContract)> {
        self.entity_port_contracts_matching(world, entity, None)
    }

    fn entity_port_contracts_matching(
        &self,
        world: &World,
        entity: Entity,
        requested_names: Option<&HashSet<&str>>,
    ) -> Vec<(PortHandle, PortContract)> {
        let mut out = Vec::new();
        for (backend_index, backend) in self.backends.iter().enumerate() {
            let mut ports = Vec::new();
            (backend.declare_ports)(
                world,
                entity,
                &mut PortDeclarationQuery::matching(&mut ports, requested_names),
            );
            for port in ports {
                let reader = match port.direction {
                    PortDirection::In => backend.read_input_slot,
                    PortDirection::Out => backend.read_slot,
                    PortDirection::InOut => backend.read_slot.or(backend.read_input_slot),
                };
                let (slot, reader) = port
                    .slot
                    .zip(reader)
                    .map_or((None, None), |(slot, reader)| (Some(slot), Some(reader)));
                let handle = PortHandle {
                    backend: backend_index,
                    slot,
                    reader,
                };
                out.push((
                    handle,
                    PortContract {
                        metadata: (backend.metadata)(
                            world,
                            entity,
                            &port.name,
                            port.direction,
                            port.slot,
                        ),
                        name: port.name,
                        direction: port.direction,
                    },
                ));
            }
        }
        out
    }

    /// Enumerate the distinct runtime owners of every public port on `entity`.
    ///
    /// A backend may expose one port through more than one inspection view. The
    /// registered backend is the owner identity, so repeated views from the
    /// same backend are collapsed while distinct backends remain visible.
    /// The returned precedence is the registry order consumed by the read/write
    /// methods; this is intentionally a diagnostic read and never changes
    /// routing.
    pub fn entity_port_owners(&self, world: &World, entity: Entity) -> Vec<PortOwnerInfo> {
        let mut out = Vec::new();
        for (precedence, backend) in self.backends.iter().enumerate() {
            let mut ports = Vec::new();
            (backend.declare_ports)(world, entity, &mut PortDeclarationQuery::all(&mut ports));
            let mut by_name = BTreeMap::new();
            for port in ports {
                by_name
                    .entry(port.name)
                    .and_modify(|(direction, _)| {
                        *direction = match (*direction, port.direction) {
                            (PortDirection::In, PortDirection::In)
                            | (PortDirection::Out, PortDirection::Out) => *direction,
                            _ => PortDirection::InOut,
                        };
                    })
                    .or_insert((port.direction, port.slot));
            }
            for (name, (direction, slot)) in by_name {
                let metadata = (backend.metadata)(world, entity, &name, direction, slot);
                out.push(PortOwnerInfo {
                    backend: PortBackendId(precedence),
                    name,
                    direction,
                    precedence,
                    metadata,
                });
            }
        }
        out.sort_by(|a, b| {
            a.precedence
                .cmp(&b.precedence)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.direction.cmp(&b.direction))
                .then_with(|| a.metadata.source.cmp(&b.metadata.source))
        });
        out
    }

    /// Enumerate the precedence-winning input owner for each public input name.
    /// Output-only owners do not claim an input name; `InOut` owners do.
    pub fn input_port_owners(&self, world: &World, entity: Entity) -> Vec<PortOwnerInfo> {
        let mut claimed = BTreeSet::new();
        self.entity_port_owners(world, entity)
            .into_iter()
            .filter(|owner| {
                matches!(owner.direction, PortDirection::In | PortDirection::InOut)
                    && claimed.insert(owner.name.clone())
            })
            .collect()
    }

    /// Find public names with more than one runtime owner on `entity`.
    ///
    /// `InOut` owners participate in both the input and output access sides
    /// when mixed with a one-way owner. Two or more `InOut` owners produce one
    /// `InOut` collision, avoiding duplicate findings for the same ambiguity.
    pub fn entity_port_collisions(&self, world: &World, entity: Entity) -> Vec<PortCollision> {
        let mut by_name: BTreeMap<String, Vec<PortOwnerInfo>> = BTreeMap::new();
        for owner in self.entity_port_owners(world, entity) {
            by_name.entry(owner.name.clone()).or_default().push(owner);
        }

        let mut collisions = Vec::new();
        for (name, owners) in by_name {
            if owners.len() < 2 {
                continue;
            }
            let all_inout = owners
                .iter()
                .all(|owner| owner.direction == PortDirection::InOut);
            if all_inout {
                collisions.push(PortCollision {
                    name,
                    direction: PortCollisionDirection::InOut,
                    owners,
                });
                continue;
            }

            let inputs: Vec<_> = owners
                .iter()
                .filter(|owner| matches!(owner.direction, PortDirection::In | PortDirection::InOut))
                .cloned()
                .collect();
            if inputs.len() > 1 {
                collisions.push(PortCollision {
                    name: name.clone(),
                    direction: PortCollisionDirection::Input,
                    owners: inputs,
                });
            }

            let outputs: Vec<_> = owners
                .iter()
                .filter(|owner| {
                    matches!(owner.direction, PortDirection::Out | PortDirection::InOut)
                })
                .cloned()
                .collect();
            if outputs.len() > 1 {
                collisions.push(PortCollision {
                    name,
                    direction: PortCollisionDirection::Output,
                    owners: outputs,
                });
            }
        }
        collisions
    }

    /// Read the **output** named `name` on `entity` — the value a connection reads
    /// from its *source*. Searches the precedence-winning declared output owner
    /// only, even when that owner has not produced a sample yet.
    pub fn read_output_port(&self, world: &World, entity: Entity, name: &str) -> Option<f64> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Output)?;
        (self.backends[owner.backend].read_output)(world, entity, name)
    }

    /// Read the precedence-winning owner's initialization relation.
    pub fn initial_expression(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
        direction: PortDirection,
    ) -> Result<PortInitialSource, String> {
        let side = match direction {
            PortDirection::In => ResolvedPortSide::Input,
            PortDirection::Out => ResolvedPortSide::Output,
            _ => {
                return Err(
                    "an initialization reference must select input or output causality".into(),
                );
            }
        };
        let Some(owner) = self.port_owner(world, entity, name, side) else {
            return Ok(PortInitialSource::Pending);
        };
        match self.backends[owner.backend].initial_expression {
            Some(reader) => reader(world, entity, name, direction),
            None => Ok(PortInitialSource::Sample),
        }
    }

    /// Read the current value of port `name`, preferring an **output**, then
    /// using the input owner only when no output owner declares that name. A
    /// declared but unsampled output remains unsampled instead of exposing a
    /// lower-precedence or opposite-direction value.
    pub fn read_port(&self, world: &World, entity: Entity, name: &str) -> Option<f64> {
        self.read_declared_port(world, entity, name).flatten()
    }

    /// The value [`Self::read_port`] reads, telling a name that is no port of
    /// `entity` (outer `None`) from a declared port without a sample (inner
    /// `None`).
    pub fn read_declared_port(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
    ) -> Option<Option<f64>> {
        if let Some(owner) = self.port_owner(world, entity, name, ResolvedPortSide::Output) {
            return Some((self.backends[owner.backend].read_output)(
                world, entity, name,
            ));
        }
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Input)?;
        Some((self.backends[owner.backend].read_input)(
            world, entity, name,
        ))
    }

    /// Read the **input** value of port `name` — the commanded side, skipping
    /// outputs. Use where the input specifically is wanted (e.g. a joint's
    /// commanded motor setpoint vs its measured angle, both named `angle`).
    pub fn read_input_port(&self, world: &World, entity: Entity, name: &str) -> Option<f64> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Input)?;
        (self.backends[owner.backend].read_input)(world, entity, name)
    }

    /// Read the input value from its precedence-winning owner without falling
    /// through to another backend when that owner's current sample is absent.
    pub fn read_owned_input_port(&self, world: &World, entity: Entity, name: &str) -> Option<f64> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Input)?;
        (self.backends[owner.backend].read_input)(world, entity, name)
    }

    /// Read the output value from its precedence-winning owner without falling
    /// through to another backend when that owner's current sample is absent.
    pub fn read_owned_output_port(&self, world: &World, entity: Entity, name: &str) -> Option<f64> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Output)?;
        (self.backends[owner.backend].read_output)(world, entity, name)
    }

    /// Read a port through the backend that produced its inspection row.
    ///
    /// This preserves per-owner rows when two backends expose the same public
    /// name and avoids a full registry fold in bounded-cadence inspectors.
    pub fn read_port_for_handle(
        &self,
        world: &World,
        handle: PortHandle,
        entity: Entity,
        name: &str,
        direction: PortDirection,
    ) -> Option<f64> {
        if let (Some(slot), Some(read)) = (handle.slot, handle.reader) {
            return read(world, entity, slot);
        }
        let backend = self.backends.get(handle.backend)?;
        match direction {
            PortDirection::In => (backend.read_input)(world, entity, name),
            PortDirection::Out => (backend.read_output)(world, entity, name),
            PortDirection::InOut => (backend.read_output)(world, entity, name)
                .or_else(|| (backend.read_input)(world, entity, name)),
        }
    }

    /// Whether an output port is declared by an owning backend, independently
    /// of whether it has produced a sample yet.
    ///
    /// Port identity and sample availability are different facts. A physics
    /// body owns its velocity port before the first writeback, and a Modelica
    /// participant owns a declared output while it is still compiling. Using
    /// `read_output_port` as an existence test turns both lifecycle states into
    /// a dangling-wire fault. Backends with a resolver (such as Avian) answer
    /// from their component contract; the ordinary list surface covers
    /// map-backed and authored-output participants.
    pub fn has_output_port(&self, world: &World, entity: Entity, name: &str) -> bool {
        self.port_owner(world, entity, name, ResolvedPortSide::Output)
            .is_some()
    }

    /// Whether an input port is declared by an owning backend, independently of
    /// its current value.
    pub fn has_input_port(&self, world: &World, entity: Entity, name: &str) -> bool {
        self.port_owner(world, entity, name, ResolvedPortSide::Input)
            .is_some()
    }

    /// Return metadata for the precedence-winning owner of an input port.
    ///
    /// Input and output ports may share a public name (for example a joint's
    /// commanded and measured `angle`). This resolves the input side and passes
    /// its declared direction to the metadata provider instead of merging the
    /// directions into one diagnostic owner record.
    pub fn input_port_metadata(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
    ) -> Option<PortMetadata> {
        self.port_metadata_for_side(world, entity, name, ResolvedPortSide::Input)
    }

    /// Return metadata for the precedence-winning owner of an output port.
    /// Output samples may share their public name with a distinct commanded
    /// input, so this resolves the output side independently.
    pub fn output_port_metadata(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
    ) -> Option<PortMetadata> {
        self.port_metadata_for_side(world, entity, name, ResolvedPortSide::Output)
    }

    fn port_metadata_for_side(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
        side: ResolvedPortSide,
    ) -> Option<PortMetadata> {
        let owner = self.port_owner(world, entity, name, side)?;
        Some((self.backends[owner.backend].metadata)(
            world,
            entity,
            name,
            owner.direction,
            owner.slot,
        ))
    }

    fn port_owner(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
        side: ResolvedPortSide,
    ) -> Option<PortOwner> {
        for (index, backend) in self.backends.iter().enumerate() {
            let mut query = PortDeclarationQuery::named(name, side);
            (backend.declare_ports)(world, entity, &mut query);
            if let Some((direction, slot)) = query.declaration() {
                return Some(PortOwner {
                    backend: index,
                    slot,
                    direction,
                });
            }
        }
        None
    }

    /// Validate and write one **input** through its precedence-winning owner.
    /// Every producer uses this contract, including wires and resolved-slot
    /// writers. The call owns an exclusive world boundary, so metadata
    /// validation and backend application observe one topology state.
    pub fn write_port(
        &self,
        world: &mut World,
        entity: Entity,
        name: &str,
        value: f64,
    ) -> Result<(), PortWriteError> {
        let prepared = self.prepare_input_write(world, entity, name, value)?;
        self.commit_validated_input_write(world, &prepared);
        Ok(())
    }

    /// Admit a numerical sample to its engineering contract and return the value
    /// to write.
    fn validate_input_sample(
        name: &str,
        metadata: &PortMetadata,
        validation: Result<(), PortMetadataError>,
        value: f64,
    ) -> Result<f64, PortWriteError> {
        validation.map_err(|error| PortWriteError {
            port: name.to_string(),
            owner: Some(metadata.source.to_string()),
            kind: PortWriteErrorKind::InvalidMetadata {
                reason: error.to_string(),
            },
        })?;
        if !metadata.writable {
            return Err(PortWriteError {
                port: name.to_string(),
                owner: Some(metadata.source.to_string()),
                kind: PortWriteErrorKind::NotWritable,
            });
        }
        metadata
            .admit_value(value)
            .map_err(|reason| PortWriteError {
                port: name.to_string(),
                owner: Some(metadata.source.to_string()),
                kind: PortWriteErrorKind::InvalidValue {
                    value,
                    unit: metadata.unit.as_ref().map(|unit| unit.id().to_owned()),
                    min: metadata.min,
                    max: metadata.max,
                    reason,
                },
            })
    }

    /// Validate a write without changing simulation state. Callers that need
    /// an all-or-none multi-port operation prepare every write before applying
    /// any of them. Compiled callers pass their shared name identity so admission
    /// does not allocate another name on every exchange.
    pub fn prepare_input_write(
        &self,
        world: &World,
        entity: Entity,
        name: impl Into<Arc<str>>,
        value: f64,
    ) -> Result<PreparedPortWrite, PortWriteError> {
        let name = name.into();
        let Some(owner) = self.port_owner(world, entity, &name, ResolvedPortSide::Input) else {
            return Err(PortWriteError {
                port: name.to_string(),
                owner: None,
                kind: PortWriteErrorKind::UnknownInput,
            });
        };
        let direction = owner.direction;
        let metadata =
            (self.backends[owner.backend].metadata)(world, entity, &name, direction, owner.slot);
        let value =
            Self::validate_input_sample(&name, &metadata, metadata.validate_contract(), value)?;
        let backend = &self.backends[owner.backend];
        let slot = owner
            .slot
            .filter(|_| backend.write_slot.is_some())
            .ok_or_else(|| PortWriteError {
                port: name.to_string(),
                owner: Some(metadata.source.to_string()),
                kind: PortWriteErrorKind::UnsupportedWritePath,
            })?;
        let lease = self
            .contract_lease(world, entity, owner.backend)
            .ok_or_else(|| PortWriteError {
                port: name.to_string(),
                owner: Some(metadata.source.to_string()),
                kind: PortWriteErrorKind::TopologyRevisionUnavailable,
            })?;
        Ok(PreparedPortWrite {
            backend: owner.backend,
            entity,
            name,
            direction,
            metadata,
            lease,
            slot,
            value,
        })
    }

    /// Stage and commit inputs under one exclusive world borrow.
    ///
    /// The staging callback can only inspect this world. Each accepted target
    /// receives the same live validation as a single write; no mutation can
    /// invalidate it before the infallible commits. Returning `Err` applies
    /// nothing. Unlike independently retained prepared writes, these writes
    /// therefore need no second owner/metadata preflight at commit.
    pub fn input_transaction<T, E>(
        &self,
        world: &mut World,
        buffer: &mut InputWriteBuffer,
        stage: impl FnOnce(&mut InputWriteTransaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        buffer.unique.clear();
        buffer.writes.clear();
        buffer.contracts.reset();
        let result = {
            let _span = bevy::log::debug_span!("port_input_transaction_stage").entered();
            stage(&mut InputWriteTransaction {
                context: PortContractContext::capture(self, world),
                buffer,
            })
        };
        if result.is_ok() {
            let _span = bevy::log::debug_span!("port_input_transaction_commit").entered();
            for write in &buffer.writes {
                (write.commit)(world, write.entity, write.slot, write.value);
            }
        }
        buffer.unique.clear();
        buffer.writes.clear();
        buffer.contracts.reset();
        result
    }

    /// Validate every independently prepared write before committing any of them.
    ///
    /// Commit callbacks are infallible and only mutate already-resolved values.
    /// Since the caller holds the exclusive `World`, no system can observe a
    /// partial batch, and all validation failures leave simulation state intact.
    pub fn apply_prepared_input_writes(
        &self,
        world: &mut World,
        prepared: &[PreparedPortWrite],
    ) -> Result<(), PortWriteError> {
        let mut unique = HashSet::with_capacity_and_hasher(prepared.len(), FixedHasher);
        let mut writers = Vec::with_capacity(prepared.len());
        let context = PortContractContext::capture(self, world);
        for write in prepared {
            if !unique.insert((write.entity, write.backend, write.slot)) {
                return Err(PortWriteError {
                    port: write.name.to_string(),
                    owner: Some(write.metadata.source.to_string()),
                    kind: PortWriteErrorKind::DuplicateWrite,
                });
            }
            writers.push(self.preflight_prepared_input_write(context, write)?);
        }

        for (write, (commit, value)) in prepared.iter().zip(writers) {
            commit(world, write.entity, write.slot, value);
        }
        Ok(())
    }

    /// Single writes and scoped transactions retain the exclusive world borrow
    /// from validation through commit. Independently retained batches instead
    /// revalidate their snapshots before invoking these same owner callbacks.
    fn commit_validated_input_write(&self, world: &mut World, write: &PreparedPortWrite) {
        let commit = self.backends[write.backend]
            .write_slot
            .expect("prepared input write has an admitted commit callback");
        commit(world, write.entity, write.slot, write.value);
    }

    fn preflight_prepared_input_write(
        &self,
        context: PortContractContext<'_>,
        prepared: &PreparedPortWrite,
    ) -> Result<(PortCommit, f64), PortWriteError> {
        self.preflight_input_contract(
            context.revision,
            prepared.backend,
            &prepared.name,
            &prepared.metadata,
            Ok(()),
            &prepared.lease,
            prepared.value,
            |lease| context.is_current(prepared.entity, lease),
        )
    }

    fn preflight_resolved_input_write(
        &self,
        revision: Option<u64>,
        locator: &ResolvedPort,
        value: f64,
        current: impl FnOnce(&PortContractLease) -> bool,
    ) -> Result<(PortCommit, f64), PortWriteError> {
        if locator.side != ResolvedPortSide::Input {
            return Err(PortWriteError {
                port: locator.name.to_string(),
                owner: None,
                kind: PortWriteErrorKind::StaleResolution,
            });
        }
        self.preflight_input_contract(
            revision,
            locator.backend,
            &locator.name,
            &locator.metadata,
            locator.metadata_validation,
            &locator.lease,
            value,
            current,
        )
    }

    fn preflight_input_contract(
        &self,
        revision: Option<u64>,
        backend_index: usize,
        name: &str,
        metadata: &PortMetadata,
        metadata_validation: Result<(), PortMetadataError>,
        lease: &PortContractLease,
        value: f64,
        current: impl FnOnce(&PortContractLease) -> bool,
    ) -> Result<(PortCommit, f64), PortWriteError> {
        let stale = || PortWriteError {
            port: name.to_string(),
            owner: Some(metadata.source.to_string()),
            kind: PortWriteErrorKind::StaleResolution,
        };
        if revision.is_none() {
            return Err(PortWriteError {
                port: name.to_string(),
                owner: Some(metadata.source.to_string()),
                kind: PortWriteErrorKind::TopologyRevisionUnavailable,
            });
        }
        if lease.owner_keys.len() != backend_index + 1 || !current(lease) {
            return Err(stale());
        }
        let value = Self::validate_input_sample(name, metadata, metadata_validation, value)?;
        let backend = self.backends.get(backend_index).ok_or_else(stale)?;
        let commit = backend.write_slot.ok_or_else(|| PortWriteError {
            port: name.to_string(),
            owner: Some(metadata.source.to_string()),
            kind: PortWriteErrorKind::UnsupportedWritePath,
        })?;
        Ok((commit, value))
    }

    // ── Resolve→slot fast path ─────────────────────────────────────────────────

    /// Resolve an **output** endpoint `(entity, name)` to a [`ResolvedPort`] — a
    /// process-local handle a hot consumer caches once and reads by slot every
    /// tick. Returns `None` when the precedence-winning owner has no fast path;
    /// that owner continues to use [`read_output_port`](Self::read_output_port)
    /// as its canonical access path.
    ///
    /// **Precedence-correct:** walks backends in registration order and stops at
    /// the FIRST that declares `name`, independently of its current sample.
    /// A declaration without a slot still stops lookup, so a lower-precedence
    /// slotted owner cannot shadow it.
    pub fn resolve_output(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
    ) -> Option<ResolvedPort> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Output)?;
        self.resolved_port(world, entity, name, owner, ResolvedPortSide::Output)
    }

    /// Resolve the precedence-winning declared input endpoint to a
    /// [`ResolvedPort`] fast-path locator. See
    /// [`resolve_output`](Self::resolve_output).
    ///
    /// Input ownership comes from the same public port list used by
    /// [`write_port`](Self::write_port). If the winning declaration has no slot,
    /// no handle is issued. The registry never selects a shadowed input.
    pub fn resolve_input(&self, world: &World, entity: Entity, name: &str) -> Option<ResolvedPort> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Input)?;
        self.resolved_port(world, entity, name, owner, ResolvedPortSide::Input)
    }

    /// Resolve a readable **input-side** source to a slot. This is distinct
    /// from [`resolve_input`](Self::resolve_input), which resolves write
    /// ownership and may legitimately select a write-only port. Resolution
    /// follows the same declared-owner precedence as
    /// [`read_input_port`](Self::read_input_port).
    pub fn resolve_input_read(
        &self,
        world: &World,
        entity: Entity,
        name: &str,
    ) -> Option<ResolvedPort> {
        let owner = self.port_owner(world, entity, name, ResolvedPortSide::Input)?;
        let backend = &self.backends[owner.backend];
        (backend.read_input)(world, entity, name)?;
        backend.read_input_slot?;
        self.resolved_port(world, entity, name, owner, ResolvedPortSide::Input)
    }

    /// Read the value at a resolved port. `None` if the slot no longer backs a
    /// live value. A compiled consumer rebuilds handles from the shared topology
    /// revision; this operation never retries through name resolution.
    pub fn read_resolved(&self, world: &World, entity: Entity, r: &ResolvedPort) -> Option<f64> {
        if !PortContractContext::capture(self, world).is_current(entity, &r.lease) {
            return None;
        }
        self.read_current_slot(world, entity, r)
    }

    fn read_current_slot(&self, world: &World, entity: Entity, r: &ResolvedPort) -> Option<f64> {
        let backend = self.backends.get(r.backend)?;
        let read = match r.side {
            ResolvedPortSide::Input => backend.read_input_slot?,
            ResolvedPortSide::Output => backend.read_slot?,
        };
        read(world, entity, r.slot)
    }

    /// Validate and write through a previously-resolved input owner. A stale
    /// slot is an explicit failure; it is never rerouted to a lower-precedence
    /// backend by name.
    pub fn write_resolved(
        &self,
        world: &mut World,
        entity: Entity,
        r: &ResolvedPort,
        value: f64,
    ) -> Result<(), PortWriteError> {
        let context = PortContractContext::capture(self, world);
        let (commit, value) =
            self.preflight_resolved_input_write(context.revision, r, value, |lease| {
                context.is_current(entity, lease)
            })?;
        commit(world, entity, r.slot, value);
        Ok(())
    }

    /// Validate a cached input locator without applying its value. Coupled
    /// exchanges prepare every target before committing their shared batch.
    /// Cached locators retain the same live-owner and metadata checks as named
    /// writes; a stale locator is never rerouted to a different owner.
    pub fn prepare_resolved_input_write(
        &self,
        world: &World,
        entity: Entity,
        r: &ResolvedPort,
        value: f64,
    ) -> Result<PreparedPortWrite, PortWriteError> {
        let context = PortContractContext::capture(self, world);
        let (_, value) =
            self.preflight_resolved_input_write(context.revision, r, value, |lease| {
                context.is_current(entity, lease)
            })?;
        let prepared = PreparedPortWrite {
            backend: r.backend,
            entity,
            name: Arc::clone(&r.name),
            direction: r.direction,
            metadata: r.metadata.clone(),
            lease: r.lease.clone(),
            slot: r.slot,
            value,
        };
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    #[test]
    fn scoped_contract_proofs_share_keys_without_surviving_the_world_borrow() {
        use super::INPUT_PORTS_BACKEND;
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Resource, Default)]
        struct Keys(AtomicUsize);
        let mut world = test_world();
        world.init_resource::<Keys>();
        let entity = world.spawn(InputPorts::new(&["a", "b"])).id();
        let registry = PortRegistry {
            backends: Arc::new(vec![PortBackend {
                topology_key: |world, entity| {
                    world.resource::<Keys>().0.fetch_add(1, Ordering::Relaxed);
                    (INPUT_PORTS_BACKEND.topology_key)(world, entity)
                },
                ..INPUT_PORTS_BACKEND
            }]),
        };
        let mut a = registry.resolve_input(&world, entity, "a").unwrap();
        let mut b = registry.resolve_input(&world, entity, "b").unwrap();
        super::ResolvedPort::share_contract_keys([&mut a, &mut b]);
        assert!(Arc::ptr_eq(&a.lease.owner_keys, &b.lease.owner_keys));
        registry
            .write_resolved(&mut world, entity, &a, 1.0)
            .unwrap();
        registry
            .write_resolved(&mut world, entity, &b, 2.0)
            .unwrap();
        world.resource::<Keys>().0.store(0, Ordering::Relaxed);
        let mut buffer = super::InputWriteBuffer::default();
        registry
            .input_transaction(&mut world, &mut buffer, |transaction| {
                assert_eq!(transaction.read_resolved(entity, &a), Some(1.0));
                assert_eq!(transaction.read_resolved(entity, &b), Some(2.0));
                transaction.stage_resolved(entity, &a, 3.0)?;
                transaction.stage_resolved(entity, &b, 4.0)?;
                assert_eq!(transaction.read_resolved(entity, &a), Some(1.0));
                Ok::<_, super::PortWriteError>(())
            })
            .unwrap();
        assert_eq!(world.resource::<Keys>().0.load(Ordering::Relaxed), 1);
        assert_eq!(registry.read_resolved(&world, entity, &a), Some(3.0));
        world
            .get_mut::<InputPorts>(entity)
            .unwrap()
            .values
            .insert("new".into(), 5.0);
        let mut fresh = registry.resolve_input(&world, entity, "a").unwrap();
        super::ResolvedPort::share_contract_keys([&mut a, &mut fresh]);
        assert!(!Arc::ptr_eq(&a.lease.owner_keys, &fresh.lease.owner_keys));
        world.resource::<Keys>().0.store(0, Ordering::Relaxed);
        let rejected = registry.input_transaction(&mut world, &mut buffer, |transaction| {
            assert_eq!(transaction.read_resolved(entity, &fresh), Some(3.0));
            transaction.stage_resolved(entity, &fresh, 7.0)?;
            assert_eq!(transaction.read_resolved(entity, &a), None);
            assert_eq!(transaction.read_resolved(entity, &fresh), Some(3.0));
            transaction.stage_resolved(entity, &a, 6.0)
        });
        assert!(matches!(
            rejected.unwrap_err().kind,
            super::PortWriteErrorKind::StaleResolution
        ));
        assert_eq!(world.resource::<Keys>().0.load(Ordering::Relaxed), 1);
        assert_eq!(
            world.get::<InputPorts>(entity).unwrap().values.get("a"),
            Some(&3.0)
        );
    }

    #[test]
    fn input_transactions_reject_aliases_of_one_storage_slot() {
        #[derive(Component)]
        struct AliasedInput(f64);
        let mut world = test_world();
        let entity = world.spawn(AliasedInput(0.0)).id();
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |world, entity| u64::from(world.get::<AliasedInput>(entity).is_some()),
            declare_ports: |world, entity, ports| {
                if world.get::<AliasedInput>(entity).is_some() {
                    ports.declare("primary", PortDirection::In, Some(0));
                    ports.declare("alias", PortDirection::In, Some(0));
                }
            },
            metadata: |_, _, _, direction, _| {
                PortMetadata::scalar(
                    direction,
                    None,
                    None,
                    None,
                    "alias probe",
                    "probe",
                    true,
                    None,
                )
            },
            read_output: no_read,
            read_input: no_read,
            initial_expression: None,
            read_slot: None,
            read_input_slot: None,
            write_slot: Some(|world, entity, _, value| {
                world.get_mut::<AliasedInput>(entity).unwrap().0 = value;
            }),
        });
        let primary = registry.resolve_input(&world, entity, "primary").unwrap();
        let alias = registry.resolve_input(&world, entity, "alias").unwrap();
        let mut other_world = test_world();
        let other_entity = other_world.spawn(AliasedInput(0.0)).id();
        assert_eq!(entity, other_entity);
        assert!(
            registry
                .write_resolved(&mut other_world, other_entity, &primary, 3.0)
                .is_err()
        );
        assert_eq!(
            other_world.get::<AliasedInput>(other_entity).unwrap().0,
            0.0
        );
        let mut buffer = super::InputWriteBuffer::default();
        let result = registry.input_transaction(&mut world, &mut buffer, |transaction| {
            transaction.stage_input(entity, "primary", 1.0)?;
            transaction.stage_resolved(entity, &alias, 2.0)
        });
        assert!(matches!(
            result.unwrap_err().kind,
            super::PortWriteErrorKind::DuplicateWrite
        ));
        assert_eq!(
            world.get::<AliasedInput>(entity).unwrap().0.to_bits(),
            0.0_f64.to_bits()
        );
        let prepared = [
            registry
                .prepare_resolved_input_write(&world, entity, &primary, 1.0)
                .unwrap(),
            registry
                .prepare_resolved_input_write(&world, entity, &alias, 2.0)
                .unwrap(),
        ];
        assert!(matches!(
            registry
                .apply_prepared_input_writes(&mut world, &prepared)
                .unwrap_err()
                .kind,
            super::PortWriteErrorKind::DuplicateWrite
        ));
        assert_eq!(
            world.get::<AliasedInput>(entity).unwrap().0.to_bits(),
            0.0_f64.to_bits()
        );
    }

    #[test]
    fn resolved_ports_are_bound_to_their_registry_and_entity() {
        let mut world = test_world();
        let first = world.spawn(crate::InputPorts::new(&["command"])).id();
        let second = world.spawn(crate::InputPorts::new(&["command"])).id();
        let registry = PortRegistry::default();
        let locator = registry.resolve_input(&world, first, "command").unwrap();
        assert!(
            registry
                .write_resolved(&mut world, second, &locator, 1.0)
                .is_err()
        );
        let foreign = PortRegistry::default();
        assert!(
            foreign
                .write_resolved(&mut world, first, &locator, 1.0)
                .is_err()
        );
        registry
            .clone()
            .write_resolved(&mut world, first, &locator, 1.0)
            .unwrap();
        assert_eq!(
            registry.read_input_port(&world, first, "command"),
            Some(1.0)
        );
        assert_eq!(
            registry.read_input_port(&world, second, "command"),
            Some(0.0)
        );
    }

    use super::{
        PortBackend, PortCollisionDirection, PortDeclarationQuery, PortDirection, PortMetadata,
        PortNameSetKey, PortRegistry, PortTopologyRevision, PortValueType, ScalarPortMap,
        port_name_set_key,
    };

    #[test]
    fn selected_slots_preserve_live_order_samples_and_layout_identity() {
        let mut ports = ScalarPortMap::default();
        ports.insert("last_requested".into(), -0.0);
        ports.declare("unsampled".into());
        ports.insert("first_requested".into(), 3.25);
        let requested = [
            "first_requested",
            "missing",
            "unsampled",
            "last_requested",
            "first_requested",
        ];
        let selected = ports.slots_for_names(requested).collect::<Vec<_>>();
        assert_eq!(
            selected.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            ["last_requested", "unsampled", "first_requested"]
        );
        for (name, slot) in &selected {
            assert_eq!(ports.resolve_slot(name), Some(*slot));
        }
        let last_slot = selected[0].1;
        let unsampled_slot = selected[1].1;
        assert_eq!(
            ports.get_slot(last_slot).unwrap().to_bits(),
            (-0.0_f64).to_bits()
        );
        assert!(ports.get_slot_entry(unsampled_slot).is_none());
        drop(selected);
        ports.insert("unsampled".into(), 7.5);
        assert_eq!(ports.resolve_slot("unsampled"), Some(unsampled_slot));
        assert_eq!(ports.get_slot(unsampled_slot), Some(&7.5));
        ports.remove("last_requested");
        ports.insert("last_requested".into(), 9.5);
        assert!(ports.get_slot(last_slot).is_none());
        assert_eq!(
            ports
                .slots_for_names(requested)
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            ["unsampled", "first_requested", "last_requested"]
        );
        let clone = ports.clone();
        for (name, slot) in clone.slots_for_names(requested) {
            assert_eq!(clone.get_slot(slot), ports.get(name));
            assert!(ports.get_slot(slot).is_none());
        }
        ports.clear();
        assert_eq!(ports.slots_for_names(requested).count(), 0);
    }

    #[test]
    #[ignore = "manual multi-port atomic transaction measurement"]
    fn multi_port_transaction_diagnostic() {
        use super::*;
        #[derive(Component)]
        struct OtherOwner;
        for width in [1, 8, 32] {
            let mut world = test_world();
            world.register_component::<OtherOwner>();
            let names: Vec<_> = (0..width).map(|i| format!("input{i:03}")).collect();
            let borrowed: Vec<_> = names.iter().map(String::as_str).collect();
            let mut registry = PortRegistry {
                backends: Arc::new(Vec::new()),
            };
            for _ in 0..5 {
                registry.register(PortBackend {
                    list_entities: |_, _| {},
                    topology_key: |_, _| 0,
                    declare_ports: |world, entity, out| {
                        if world.get::<OtherOwner>(entity).is_some() {
                            out.declare("other", PortDirection::In, Some(0));
                        }
                    },
                    metadata: test_metadata,
                    read_output: no_read,
                    read_input: no_read,
                    initial_expression: None,
                    read_slot: None,
                    read_input_slot: None,
                    write_slot: None,
                });
            }
            registry.register(INPUT_PORTS_BACKEND);
            let mut targets = Vec::new();
            for _ in 0..32 {
                let entity = world.spawn(InputPorts::new(&borrowed)).id();
                for name in &names {
                    let locator = registry.resolve_input(&world, entity, name).unwrap();
                    assert_eq!(locator.backend, 5);
                    targets.push((entity, locator));
                }
            }
            let mut buffer = InputWriteBuffer::default();
            let began = std::time::Instant::now();
            for tick in 1..=2048 {
                registry
                    .input_transaction(&mut world, &mut buffer, |transaction| {
                        for (entity, locator) in &targets {
                            transaction.stage_resolved(*entity, locator, f64::from(tick) * 0.25)?;
                        }
                        Ok::<_, PortWriteError>(())
                    })
                    .unwrap();
            }
            let elapsed = began.elapsed().as_nanos();
            for (entity, locator) in &targets {
                assert_eq!(
                    registry
                        .read_resolved(&world, *entity, locator)
                        .unwrap()
                        .to_bits(),
                    512.0_f64.to_bits()
                );
            }
            println!(
                "MULTI_PORT_TRANSACTION preceding=5 entities=32 width={width} iterations=2048 elapsed_ns={elapsed}"
            );
        }
    }

    /// Measure complete staging and commit while reusing the transaction buffer.
    #[test]
    #[ignore = "manual scoped input transaction measurement"]
    fn scoped_input_transaction_benchmark() {
        let mut world = test_world();
        let registry = PortRegistry::default();
        let targets = (0..512)
            .map(|_| {
                let entity = world.spawn(InputPorts::new(&["signal"])).id();
                let locator = registry.resolve_input(&world, entity, "signal").unwrap();
                (entity, locator)
            })
            .collect::<Vec<_>>();
        let mut buffer = super::InputWriteBuffer::default();
        let began = std::time::Instant::now();
        for _ in 0..512 {
            registry
                .input_transaction(&mut world, &mut buffer, |transaction| {
                    for (entity, locator) in &targets {
                        transaction.stage_resolved(*entity, locator, 0.5)?;
                    }
                    Ok::<_, super::PortWriteError>(())
                })
                .unwrap();
        }
        let elapsed = began.elapsed();
        for (entity, _) in targets {
            assert_eq!(
                registry.read_input_port(&world, entity, "signal"),
                Some(0.5)
            );
        }
        println!(
            "SCOPED_INPUT_TRANSACTION writes=262144 elapsed_ns={}",
            elapsed.as_nanos()
        );
    }

    #[test]
    fn live_resolved_input_admission_benchmark() {
        let mut world = test_world();
        let entity = world.spawn(InputPorts::new(&["signal"])).id();
        let mut registry = PortRegistry {
            backends: Arc::new(Vec::new()),
        };
        for _ in 0..16 {
            registry.register(PortBackend {
                list_entities: |_, _| {},
                topology_key: |_, _| 0,
                declare_ports: |_, _, out| out.declare("other", PortDirection::In, Some(0)),
                metadata: test_metadata,
                read_output: no_read,
                read_input: no_read,
                initial_expression: None,

                read_slot: None,
                read_input_slot: None,
                write_slot: None,
            });
        }
        registry.register(super::INPUT_PORTS_BACKEND);
        let locator = registry.resolve_input(&world, entity, "signal").unwrap();
        assert_eq!(locator.backend, 16);
        let start = std::time::Instant::now();
        for _ in 0..131_072 {
            let prepared = registry
                .prepare_resolved_input_write(std::hint::black_box(&world), entity, &locator, 0.5)
                .unwrap();
            std::hint::black_box(prepared);
        }
        println!(
            "LIVE_INPUT_ADMISSION_BENCH elapsed_ns={} writes=131072 preceding_owners=16",
            start.elapsed().as_nanos()
        );
    }

    #[test]
    fn declared_scalar_accepts_first_sample_without_changing_its_slot() {
        let mut ports = ScalarPortMap::default();
        assert!(ports.declare("drive".to_owned()));
        assert!(!ports.declare("drive".to_owned()));
        assert!(ports.contains_key("drive"));
        assert_eq!(ports.get("drive"), None);
        assert_eq!(ports.iter().count(), 0);
        let slot = ports.resolve_slot("drive").unwrap();
        let topology = ports.topology_key();
        assert_eq!(ports.set_slot_existing(slot, 2.5), Some(true));
        assert_eq!(ports.get("drive"), Some(&2.5));
        assert_eq!(ports.topology_key(), topology);
        assert_eq!(ports.set_existing("missing", 0.0), None);
        assert_eq!(ports.set_slot_existing(slot, 2.5), Some(false));
        assert!(ports.declare("pending".to_owned()));
        let mut other = ScalarPortMap::default();
        other.declare("different".to_owned());
        assert_ne!(ports.map, other.map);
        ports.map.compact();
        assert_eq!(ports.set_slot_existing(slot, 4.0), None);
        assert!(ports.contains_key("pending"));
        assert_eq!(ports.get("pending"), None);
        let pending_slot = ports.resolve_slot("pending").unwrap();
        assert_eq!(ports.remove("pending"), None);
        assert!(!ports.contains_key("pending"));
        assert_eq!(ports.set_slot_existing(pending_slot, 4.0), None);
    }

    #[test]
    fn immutable_snapshots_share_names_and_preserve_sample_membership() {
        let mut ports = ScalarPortMap::default();
        ports.declare("pending".into());
        ports.insert("speed".into(), 4.0);
        let first = ports.snapshot_samples();
        ports.insert("pending".into(), -0.0);
        let second = ports.snapshot_samples();
        assert!(Arc::ptr_eq(&first.names, &second.names));
        assert_ne!(first, second);

        ports.remove("speed");
        ports.insert("torque".into(), 6.0);
        let replaced = ports.snapshot_samples();
        assert!(!Arc::ptr_eq(&second.names, &replaced.names));
        assert_eq!(
            replaced.iter().collect::<Vec<_>>(),
            [("pending", &-0.0), ("torque", &6.0)]
        );
        assert_eq!(
            second.iter().next().unwrap().1.to_bits(),
            (-0.0_f64).to_bits()
        );
        assert_eq!(first.iter().collect::<Vec<_>>(), [("speed", &4.0)]);

        ports.clear();
        ports.insert("speed".into(), 4.0);
        assert_eq!(first, ports.snapshot_samples());
        ports.invalidate_samples();
        assert_eq!(ports.snapshot_samples().iter().len(), 0);
    }

    #[test]
    fn cached_structural_observation_derives_only_admitted_or_changed_owners() {
        struct Owner;
        let entity = World::new().spawn_empty().id();
        let mut state = super::PortTopologyState::default();
        let calls = std::cell::Cell::new(0);
        let derive = |key| {
            calls.set(calls.get() + 1);
            key
        };
        assert_eq!(
            state.observe_if_changed::<Owner>(entity, false, || derive(7)),
            (7, false)
        );
        assert_eq!(
            state.observe_if_changed::<Owner>(entity, false, || derive(8)),
            (7, false)
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            state.observe_if_changed::<Owner>(entity, true, || derive(7)),
            (7, false)
        );
        assert_eq!(
            state.observe_if_changed::<Owner>(entity, true, || derive(8)),
            (8, true)
        );
        assert_eq!(calls.get(), 3);
        state.forget::<Owner>(entity);
        assert_eq!(
            state.observe_if_changed::<Owner>(entity, false, || derive(9)),
            (9, false)
        );
        assert_eq!(calls.get(), 4);
    }
    use crate::InputPorts;
    use bevy::prelude::*;

    fn test_metadata(
        _world: &World,
        _entity: Entity,
        _name: &str,
        direction: PortDirection,
        _slot: Option<u64>,
    ) -> PortMetadata {
        PortMetadata::scalar(
            direction,
            None,
            None,
            None,
            "test backend",
            "test owner",
            true,
            None,
        )
    }

    fn read_only_test_metadata(
        _world: &World,
        _entity: Entity,
        _name: &str,
        direction: PortDirection,
        _slot: Option<u64>,
    ) -> PortMetadata {
        PortMetadata::scalar(
            direction,
            None,
            None,
            None,
            "test backend",
            "test observer",
            false,
            None,
        )
    }

    fn test_world() -> World {
        let mut world = World::new();
        world.insert_resource(PortTopologyRevision::default());
        world
    }

    #[test]
    fn selected_port_inspection_benchmark() {
        let mut world = test_world();
        let mut inputs = InputPorts::new(&[]);
        for index in 0..8192 {
            inputs
                .values
                .insert(format!("port{index:05}"), index as f64 * 0.25);
        }
        let entity = world.spawn(inputs).id();
        let registry = PortRegistry::default();
        let names = vec![
            "port08191".to_owned(),
            "missing".to_owned(),
            "port00002".to_owned(),
        ];
        let started = std::time::Instant::now();
        for _ in 0..512 {
            let rows = registry.entity_port_infos_for_names(
                std::hint::black_box(&world),
                entity,
                std::hint::black_box(&names),
            );
            assert_eq!(rows.len(), 2);
            assert_eq!((&*rows[0].name, rows[0].value), ("port00002", Some(0.5)));
            assert_eq!(
                (&*rows[1].name, rows[1].value),
                ("port08191", Some(2047.75))
            );
        }
        println!(
            "selected_port_inspection 512_reads 8192_ports elapsed_ns={}",
            started.elapsed().as_nanos()
        );
    }

    #[test]
    fn declaration_queries_preserve_order_and_require_exact_name_and_side() {
        let publish = |query: &mut PortDeclarationQuery<'_>| {
            query.declare("other", PortDirection::In, None);
            query.declare("signal", PortDirection::Out, Some(7));
            query.declare("signal", PortDirection::InOut, Some(9));
            query.declare("signal", PortDirection::In, Some(11));
        };
        let mut rows = Vec::new();
        publish(&mut PortDeclarationQuery::all(&mut rows));
        assert_eq!(rows.len(), 4);
        let mut input = PortDeclarationQuery::named("signal", super::ResolvedPortSide::Input);
        publish(&mut input);
        assert_eq!(input.declaration(), Some((PortDirection::InOut, Some(9))));
        let mut output = PortDeclarationQuery::named("signal", super::ResolvedPortSide::Output);
        publish(&mut output);
        assert_eq!(output.declaration(), Some((PortDirection::Out, Some(7))));
        assert_eq!(rows[1].slot, Some(7));
        assert_eq!(rows[2].slot, Some(9));
        let selected_names = super::HashSet::from(["signal"]);
        let mut selected = Vec::new();
        publish(&mut PortDeclarationQuery::matching(
            &mut selected,
            Some(&selected_names),
        ));
        assert_eq!(
            selected
                .iter()
                .map(|row| (row.direction, row.slot))
                .collect::<Vec<_>>(),
            [
                (PortDirection::Out, Some(7)),
                (PortDirection::InOut, Some(9)),
                (PortDirection::In, Some(11))
            ]
        );
        let missing_names = super::HashSet::from(["missing"]);
        let mut selected = Vec::new();
        publish(&mut PortDeclarationQuery::matching(
            &mut selected,
            Some(&missing_names),
        ));
        assert!(selected.is_empty());
        let mut absent = PortDeclarationQuery::named("missing", super::ResolvedPortSide::Input);
        publish(&mut absent);
        assert_eq!(absent.declaration(), None);

        let mut ports = ScalarPortMap::default();
        ports.insert("signal".into(), 0.0);
        let mut query = PortDeclarationQuery::named("signal", super::ResolvedPortSide::Input);
        super::declare_map(&mut query, &ports, PortDirection::Out, |_| {
            panic!("wrong-side entries must not be visited")
        });
        assert_eq!(query.declaration(), None);
        super::declare_map(&mut query, &ports, PortDirection::In, |_| true);
        assert_eq!(
            query.declaration().map(|(direction, _)| direction),
            Some(PortDirection::In)
        );
        let mut missing = PortDeclarationQuery::named("missing", super::ResolvedPortSide::Input);
        super::declare_map(&mut missing, &ports, PortDirection::In, |_| true);
        assert_eq!(missing.declaration(), None);

        let mut endpoints = super::PortMap::<usize>::default();
        endpoints.insert("live".into(), 2);
        endpoints.insert("unselected".into(), 3);
        endpoints.declare("pending".into());
        let names = super::HashSet::from(["pending", "live", "absent"]);
        let mut rows = Vec::new();
        let mut visited = Vec::new();
        super::declare_map(
            &mut PortDeclarationQuery::matching(&mut rows, Some(&names)),
            &endpoints,
            PortDirection::Out,
            |value| {
                visited.push(value);
                value == Some(2)
            },
        );
        assert_eq!(visited, [Some(2), None]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "live");
    }

    fn duplicate_input_list(_world: &World, _entity: Entity, out: &mut PortDeclarationQuery<'_>) {
        out.declare("release", PortDirection::In, Some(0));
        out.declare("release", PortDirection::In, Some(0));
    }

    #[test]
    fn scalar_sample_copy_checks_live_names_and_retired_layouts() {
        let precise = f64::from_bits(0x3ff0000000000001);
        let mut ports = ScalarPortMap::default();
        let samples = [("first", precise), ("second", -0.0)];
        let copy = |ports: &mut ScalarPortMap, samples: &[(&str, f64)]| {
            ports.upsert_samples(samples.iter().map(|(name, value)| (*name, value)))
        };
        assert!(copy(&mut ports, &samples));
        let topology = ports.topology_key();
        let storage = ports.sample_slots.as_ptr();
        assert!(!copy(&mut ports, &samples));
        assert_eq!(ports.topology_key(), topology);
        assert_eq!(ports.sample_slots.as_ptr(), storage);
        assert_eq!(ports["first"].to_bits(), precise.to_bits());
        assert_eq!(ports["second"].to_bits(), (-0.0f64).to_bits());

        // Source order can change independently of its cardinality.
        assert!(copy(&mut ports, &[("second", 3.0), ("first", 4.0)]));
        assert_eq!(ports["first"], 4.0);
        assert_eq!(ports["second"], 3.0);
        assert_eq!(ports.topology_key(), topology);
        assert!(copy(&mut ports, &[("third", precise), ("first", -0.0)]));
        assert_eq!(ports["third"].to_bits(), precise.to_bits());
        assert_eq!(ports["first"].to_bits(), (-0.0f64).to_bits());

        // A destination edit must retire the hint even when the name returns.
        let retired = ports.resolve_slot("third").unwrap();
        ports.remove("third");
        ports.insert("third".into(), 8.0);
        assert_eq!(ports.get_slot(retired), None);
        assert!(copy(&mut ports, &[("third", precise)]));
        assert_eq!(ports["third"].to_bits(), precise.to_bits());
        assert_eq!(ports.sample_slots.len(), 1);

        let mut cloned = ports.clone();
        assert!(cloned.sample_slots.is_empty());
        assert!(!copy(&mut cloned, &[("third", precise)]));
        assert_eq!(cloned["third"].to_bits(), precise.to_bits());
        cloned.clear();
        assert!(copy(&mut cloned, &[("third", -0.0)]));
        assert_eq!(cloned["third"].to_bits(), (-0.0f64).to_bits());

        for index in 0..70 {
            ports.insert(format!("temporary_{index}"), 0.0);
        }
        let previous_layout = ports.layout_key();
        for index in 0..70 {
            ports.remove(&format!("temporary_{index}"));
        }
        assert_ne!(ports.layout_key(), previous_layout);
        assert!(!copy(&mut ports, &[("third", precise)]));
        assert_eq!(ports["third"].to_bits(), precise.to_bits());
    }

    #[test]
    fn port_name_set_key_scalar_map_tracks_name_shape_separately_from_values() {
        let mut ports = ScalarPortMap::default();
        let empty_key = ports.topology_key();
        let empty_names_key = port_name_set_key(std::iter::empty::<&String>());

        assert_eq!(ports.insert("thrust".into(), 1.0), None);
        let thrust_key = ports.topology_key();
        assert_ne!(thrust_key, empty_key);
        let thrust_names_key = port_name_set_key(ports.keys());
        assert_ne!(thrust_names_key, empty_names_key);

        assert_eq!(ports.insert("thrust".into(), 2.0), Some(1.0));
        assert_eq!(ports.topology_key(), thrust_key);
        *ports.get_mut("thrust").unwrap() = 3.0;
        assert_eq!(ports.topology_key(), thrust_key);
        assert!(!ports.set("thrust", 3.0));
        assert!(ports.set("thrust", 4.0));
        assert_eq!(ports.set_existing("thrust", 4.0), Some(false));
        assert_eq!(ports.set_existing("thrust", 5.0), Some(true));
        assert_eq!(ports.set_existing("missing", 5.0), None);
        assert_eq!(ports.topology_key(), thrust_key);

        assert!(ports.set("torque", 4.0));
        let both_key = ports.topology_key();
        assert_ne!(both_key, thrust_key);
        assert_eq!(ports.remove("torque"), Some(4.0));
        assert_eq!(port_name_set_key(ports.keys()), thrust_names_key);
        assert_ne!(ports.topology_key(), thrust_key);

        ports.clear();
        assert_ne!(ports.topology_key(), empty_key);
        assert_eq!(port_name_set_key(ports.keys()), empty_names_key);
    }

    #[test]
    fn resolved_scalar_slots_survive_unrelated_edits_and_reject_retired_entries() {
        let mut ports = ScalarPortMap::default();
        ports.insert("thrust".into(), 1.0);
        let initial = ports.resolve_slot("thrust").unwrap();

        *ports.get_slot_mut(initial).unwrap() = 2.0;
        assert_eq!(ports.get("thrust"), Some(&2.0));
        assert_eq!(ports.get_slot(initial), Some(&2.0));

        ports.insert("torque".into(), 3.0);
        assert_eq!(
            ports.get_slot(initial),
            Some(&2.0),
            "other slots stay stable"
        );
        let after_insert = ports.resolve_slot("thrust").unwrap();
        assert_eq!(ports.get_slot(after_insert), Some(&2.0));

        let clone = ports.clone();
        assert_eq!(
            clone.get_slot(after_insert),
            None,
            "clones get distinct layouts"
        );

        assert_eq!(ports.remove("thrust"), Some(2.0));
        assert_eq!(ports.get_slot(after_insert), None);
        ports.insert("replacement".into(), 4.0);
        assert_eq!(
            ports.get_slot(after_insert),
            None,
            "reused slots cannot alias"
        );

        let retained = ports.resolve_slot("torque").unwrap();
        for index in 0..64 {
            let name = format!("transient_{index}");
            ports.insert(name.clone(), index as f64);
            ports.remove(&name);
        }
        assert_eq!(
            ports.get_slot(retained),
            None,
            "compaction retires old layouts"
        );
        let compacted = ports.resolve_slot("torque").unwrap();
        assert_eq!(ports.get_slot(compacted), Some(&3.0));
    }

    #[test]
    fn port_name_set_key_is_order_independent_and_reversible() {
        let mut key = PortNameSetKey::default();
        key.insert("height");
        key.insert("velocity");
        let combined = key.finish();

        let names = ["velocity".to_owned(), "height".to_owned()];
        assert_eq!(combined, port_name_set_key(names.iter()));

        key.remove("height");
        assert_eq!(key.finish(), port_name_set_key(std::iter::once(&names[0])));
    }

    fn duplicate_inout_list(_world: &World, _entity: Entity, out: &mut PortDeclarationQuery<'_>) {
        out.declare("release", PortDirection::InOut, Some(0));
        out.declare("release", PortDirection::InOut, Some(0));
    }

    fn owner_a_metadata(
        _world: &World,
        _entity: Entity,
        _name: &str,
        direction: PortDirection,
        _slot: Option<u64>,
    ) -> PortMetadata {
        PortMetadata::scalar(
            direction,
            None,
            None,
            None,
            "Modelica/OBC",
            "solver",
            false,
            None,
        )
    }

    fn owner_b_metadata(
        _world: &World,
        _entity: Entity,
        _name: &str,
        direction: PortDirection,
        _slot: Option<u64>,
    ) -> PortMetadata {
        PortMetadata::scalar(
            direction,
            None,
            None,
            None,
            "dock/runtime actuator",
            "actuator",
            true,
            None,
        )
    }

    fn accept_release_slot(_world: &mut World, _entity: Entity, slot: u64, _value: f64) {
        assert_eq!(slot, 0, "prepared release slot is valid");
    }

    fn trace_release_slot(world: &mut World, _entity: Entity, slot: u64, _value: f64) {
        assert_eq!(slot, 0, "prepared release slot is valid");
        world.resource_mut::<ShadowWriteTrace>().0 += 1;
    }

    fn no_read(_world: &World, _entity: Entity, _name: &str) -> Option<f64> {
        None
    }

    const OWNER_A_INPUT: PortBackend = PortBackend {
        list_entities: |_world, _out| {},
        topology_key: |_world, _entity| 0,
        declare_ports: duplicate_input_list,
        metadata: owner_a_metadata,
        read_output: no_read,
        read_input: no_read,

        write_slot: Some(accept_release_slot),
        initial_expression: None,

        read_slot: None,
        read_input_slot: None,
    };

    const OWNER_B_INPUT: PortBackend = PortBackend {
        list_entities: |_world, _out| {},
        topology_key: |_world, _entity| 0,
        declare_ports: duplicate_input_list,
        metadata: owner_b_metadata,
        read_output: no_read,
        read_input: no_read,

        write_slot: Some(accept_release_slot),
        initial_expression: None,

        read_slot: None,
        read_input_slot: None,
    };

    const OWNER_A_INOUT: PortBackend = PortBackend {
        list_entities: |_world, _out| {},
        topology_key: |_world, _entity| 0,
        declare_ports: duplicate_inout_list,
        metadata: owner_a_metadata,
        read_output: no_read,
        read_input: no_read,

        write_slot: Some(accept_release_slot),
        initial_expression: None,

        read_slot: None,
        read_input_slot: None,
    };

    const OWNER_B_INOUT: PortBackend = PortBackend {
        list_entities: |_world, _out| {},
        topology_key: |_world, _entity| 0,
        declare_ports: duplicate_inout_list,
        metadata: owner_b_metadata,
        read_output: no_read,
        read_input: no_read,

        write_slot: Some(accept_release_slot),
        initial_expression: None,

        read_slot: None,
        read_input_slot: None,
    };

    #[test]
    fn registry_snapshots_share_storage_and_isolate_registration_precedence() {
        let mut world = test_world();
        let entity = world.spawn_empty().id();
        let mut registry = PortRegistry::default();
        registry.register(OWNER_B_INPUT);
        let snapshot = registry.clone();
        assert!(Arc::ptr_eq(&registry.backends, &snapshot.backends));
        let original = snapshot.resolve_input(&world, entity, "release").unwrap();

        registry.register(OWNER_A_INPUT);
        assert!(!Arc::ptr_eq(&registry.backends, &snapshot.backends));
        assert_eq!(snapshot.entity_port_owners(&world, entity).len(), 1);
        assert_eq!(registry.entity_port_owners(&world, entity).len(), 2);
        let current = registry.resolve_input(&world, entity, "release").unwrap();
        assert_eq!(current.metadata, original.metadata);
        assert_eq!(current.backend, original.backend);
        snapshot
            .write_resolved(&mut world, entity, &original, 0.5)
            .unwrap();
        assert!(
            registry
                .write_resolved(&mut world, entity, &original, 0.5)
                .is_err()
        );
        registry
            .write_resolved(&mut world, entity, &current, 0.5)
            .unwrap();
    }

    #[test]
    fn declared_input_owner_is_never_shadowed_by_a_lower_precedence_slot() {
        #[derive(Component)]
        struct StatePort(f64);

        #[derive(Component)]
        struct ShadowedInput(f64);

        let mut world = test_world();
        let entity = world.spawn((StatePort(0.25), ShadowedInput(0.75))).id();
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |_world, _out| {},
            topology_key: |_world, _entity| 1,
            declare_ports: |world, entity, out| {
                if world.get::<StatePort>(entity).is_some() {
                    out.declare("shared", PortDirection::InOut, None);
                }
            },
            metadata: read_only_test_metadata,
            read_output: |world, entity, name| {
                (name == "shared")
                    .then(|| world.get::<StatePort>(entity).map(|state| state.0))
                    .flatten()
            },
            read_input: |world, entity, name| {
                (name == "shared")
                    .then(|| world.get::<StatePort>(entity).map(|state| state.0))
                    .flatten()
            },
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
            write_slot: None,
        });
        registry.register(PortBackend {
            list_entities: |_world, _out| {},
            topology_key: |_world, _entity| 1,
            declare_ports: |world, entity, out| {
                if world.get::<ShadowedInput>(entity).is_some() {
                    out.declare("shared", PortDirection::In, Some(0));
                }
            },
            metadata: test_metadata,
            read_output: |_, _, _| None,
            read_input: |world, entity, name| {
                (name == "shared")
                    .then(|| world.get::<ShadowedInput>(entity).map(|input| input.0))
                    .flatten()
            },
            initial_expression: None,

            read_slot: None,
            read_input_slot: Some(|world, entity, slot| {
                (slot == 0)
                    .then(|| world.get::<ShadowedInput>(entity).map(|input| input.0))
                    .flatten()
            }),
            write_slot: Some(|world, entity, slot, value| {
                assert_eq!(slot, 0, "prepared shadow slot is valid");
                let mut input = world
                    .get_mut::<ShadowedInput>(entity)
                    .expect("prepared shadow slot still has its input component");
                input.0 = value;
            }),
        });

        let owners = registry.input_port_owners(&world, entity);
        let owner = owners
            .iter()
            .find(|owner| owner.name == "shared")
            .expect("the shared input owner is declared");
        assert_eq!(owner.direction, PortDirection::InOut);
        assert_eq!(owner.precedence, 1);
        assert_eq!(
            registry.resolve_input(&world, entity, "shared"),
            None,
            "the lower In owner's slot cannot bypass the winning InOut owner"
        );
        assert!(matches!(
            registry.write_port(&mut world, entity, "shared", 0.5),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::NotWritable,
                ..
            })
        ));
        assert_eq!(world.get::<StatePort>(entity).unwrap().0, 0.25);
        assert_eq!(world.get::<ShadowedInput>(entity).unwrap().0, 0.75);
    }

    #[test]
    fn generic_input_ports_are_listed_and_written_through_the_registry() {
        let mut world = test_world();
        let entity = world.spawn(InputPorts::new(&["throttle", "arm"])).id();
        let registry = PortRegistry::default();

        assert_eq!(
            registry.read_input_port(&world, entity, "throttle"),
            Some(0.0)
        );
        world.clear_trackers();
        assert!(
            registry
                .write_port(&mut world, entity, "throttle", 0.0)
                .is_ok()
        );
        assert!(
            !world
                .entity(entity)
                .get_ref::<InputPorts>()
                .unwrap()
                .is_changed(),
            "writing an unchanged command must not redirty its endpoint"
        );
        assert!(
            registry
                .write_port(&mut world, entity, "throttle", 0.75)
                .is_ok()
        );
        assert!(
            world
                .entity(entity)
                .get_ref::<InputPorts>()
                .unwrap()
                .is_changed(),
            "a changed command must still publish its new value"
        );
        assert!(
            registry
                .write_port(&mut world, entity, "undeclared", 1.0)
                .is_err()
        );
        assert_eq!(
            registry.read_input_port(&world, entity, "throttle"),
            Some(0.75)
        );

        let ports = registry.entity_port_owners(&world, entity);
        assert!(
            ports
                .iter()
                .any(|port| port.name == "arm" && port.direction == super::PortDirection::In)
        );
    }

    #[test]
    fn resolved_input_write_preflights_once_and_rejects_invalid_or_stale_contracts() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Component)]
        struct Input {
            value: f64,
            writable: bool,
        }
        #[derive(Resource, Default)]
        struct MetadataReads(AtomicUsize);

        #[derive(Resource, Default)]
        struct SlotResolutions(AtomicUsize);
        let mut world = test_world();
        world.init_resource::<MetadataReads>();
        world.init_resource::<SlotResolutions>();
        let entity = world
            .spawn(Input {
                value: 0.0,
                writable: true,
            })
            .id();
        let registry = PortRegistry {
            backends: Arc::new(vec![PortBackend {
                list_entities: |_, _| {},
                topology_key: |world, entity| {
                    world
                        .get::<Input>(entity)
                        .map_or(0, |input| 1 + u64::from(input.writable))
                },
                declare_ports: |world, entity, ports| {
                    if world.get::<Input>(entity).is_some() {
                        world
                            .resource::<SlotResolutions>()
                            .0
                            .fetch_add(1, Ordering::Relaxed);
                        ports.declare("signal", PortDirection::In, Some(7));
                    }
                },
                metadata: |world, entity, _, direction, slot| {
                    assert_eq!(slot, Some(7), "metadata consumes the live declared slot");
                    world
                        .resource::<MetadataReads>()
                        .0
                        .fetch_add(1, Ordering::Relaxed);
                    PortMetadata::scalar(
                        direction,
                        None,
                        Some(0.0),
                        Some(1.0),
                        "probe",
                        "probe",
                        world.get::<Input>(entity).unwrap().writable,
                        None,
                    )
                },
                read_output: no_read,
                read_input: no_read,
                initial_expression: None,

                read_slot: None,
                read_input_slot: None,
                write_slot: Some(|world, entity, slot, value| {
                    assert_eq!(slot, 7);
                    world.get_mut::<Input>(entity).unwrap().value = value;
                }),
            }]),
        };
        let locator = registry.resolve_input(&world, entity, "signal").unwrap();
        assert_eq!(
            world
                .resource::<SlotResolutions>()
                .0
                .load(Ordering::Relaxed),
            1
        );
        world
            .resource::<SlotResolutions>()
            .0
            .store(0, Ordering::Relaxed);
        assert!(matches!(
            &locator.metadata.source,
            std::borrow::Cow::Borrowed("probe")
        ));
        assert!(matches!(
            &locator.metadata.clone().authority,
            std::borrow::Cow::Borrowed("probe")
        ));
        let owned_metadata = PortMetadata::scalar(
            PortDirection::In,
            None,
            Some(0.0),
            Some(1.0),
            "probe".to_owned(),
            "probe".to_owned(),
            true,
            None,
        );
        assert!(matches!(&owned_metadata.source, std::borrow::Cow::Owned(_)));
        assert_eq!(locator.metadata, owned_metadata);
        let prepared = registry
            .prepare_input_write(&world, entity, Arc::clone(&locator.name), 0.5)
            .unwrap();
        assert!(Arc::ptr_eq(&locator.name, &prepared.name));
        assert_eq!(
            world
                .resource::<SlotResolutions>()
                .0
                .load(Ordering::Relaxed),
            1
        );
        world
            .resource::<SlotResolutions>()
            .0
            .store(0, Ordering::Relaxed);
        world
            .resource::<MetadataReads>()
            .0
            .store(0, Ordering::Relaxed);
        registry
            .write_resolved(&mut world, entity, &locator, 0.5)
            .unwrap();
        assert_eq!(
            world.resource::<MetadataReads>().0.load(Ordering::Relaxed),
            0
        );
        assert_eq!(
            world
                .resource::<SlotResolutions>()
                .0
                .load(Ordering::Relaxed),
            0
        );
        for value in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert!(matches!(
                registry.write_resolved(&mut world, entity, &locator, value),
                Err(super::PortWriteError {
                    kind: super::PortWriteErrorKind::InvalidValue { .. },
                    ..
                })
            ));
            assert_eq!(world.get::<Input>(entity).unwrap().value, 0.5);
        }
        let other = world
            .spawn(Input {
                value: 0.0,
                writable: true,
            })
            .id();
        let first = registry
            .prepare_input_write(&world, entity, "signal", 0.75)
            .unwrap();
        let second = registry
            .prepare_input_write(&world, other, "signal", 0.25)
            .unwrap();
        world.get_mut::<Input>(other).unwrap().writable = false;
        assert!(
            registry
                .apply_prepared_input_writes(&mut world, &[first.clone(), second])
                .is_err()
        );
        assert_eq!(world.get::<Input>(entity).unwrap().value, 0.5);
        assert_eq!(world.get::<Input>(other).unwrap().value, 0.0);
        assert!(matches!(
            registry.apply_prepared_input_writes(&mut world, &[first.clone(), first]),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::DuplicateWrite,
                ..
            })
        ));
        assert_eq!(world.get::<Input>(entity).unwrap().value, 0.5);
        world.get_mut::<Input>(other).unwrap().writable = true;
        world
            .resource::<MetadataReads>()
            .0
            .store(0, Ordering::Relaxed);
        let mut buffer = super::InputWriteBuffer::default();
        registry
            .input_transaction(&mut world, &mut buffer, |transaction| {
                transaction.stage_resolved(entity, &locator, 0.5)?;
                transaction.stage_input(other, "signal", 0.0)
            })
            .unwrap();
        assert_eq!(
            world.resource::<MetadataReads>().0.load(Ordering::Relaxed),
            1,
            "only the named target performs discovery; the resolved target validates its lease"
        );
        world.get_mut::<Input>(other).unwrap().writable = false;
        assert!(
            registry
                .input_transaction(&mut world, &mut buffer, |transaction| {
                    transaction.stage_input(entity, "signal", 0.75)?;
                    transaction.stage_input(other, "signal", 0.25)
                })
                .is_err()
        );
        assert_eq!(world.get::<Input>(entity).unwrap().value, 0.5);
        assert_eq!(world.get::<Input>(other).unwrap().value, 0.0);
        assert!(buffer.writes.is_empty() && buffer.unique.is_empty());
        assert!(matches!(
            registry.input_transaction(&mut world, &mut buffer, |transaction| {
                transaction.stage_input(entity, "signal", 0.75)?;
                transaction.stage_input(entity, "signal", 0.25)
            }),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::DuplicateWrite,
                ..
            })
        ));
        assert_eq!(world.get::<Input>(entity).unwrap().value, 0.5);
        registry
            .input_transaction(&mut world, &mut buffer, |transaction| {
                transaction.stage_input(entity, "signal", 0.5)
            })
            .unwrap();
        world.get_mut::<Input>(entity).unwrap().writable = false;
        assert!(matches!(
            registry.write_resolved(&mut world, entity, &locator, 0.75),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::StaleResolution,
                ..
            })
        ));
        let malformed = PortRegistry {
            backends: Arc::new(vec![PortBackend {
                metadata: |_, _, _, direction, _| {
                    PortMetadata::scalar(
                        direction,
                        None,
                        Some(1.0),
                        Some(0.0),
                        "probe",
                        "probe",
                        false,
                        None,
                    )
                },
                ..registry.backends[0]
            }]),
        };
        let invalid = malformed.resolve_input(&world, entity, "signal").unwrap();
        let error = malformed.input_transaction(&mut world, &mut buffer, |transaction| {
            transaction.stage_resolved(entity, &invalid, 0.75)
        });
        assert!(matches!(
            error.unwrap_err().kind,
            super::PortWriteErrorKind::InvalidMetadata { .. }
        ));
        assert_eq!(world.get::<Input>(entity).unwrap().value, 0.5);
        let read_only = registry.resolve_input(&world, entity, "signal").unwrap();
        assert!(matches!(
            registry.write_resolved(&mut world, entity, &read_only, 0.75),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::NotWritable,
                ..
            })
        ));
        world.get_mut::<Input>(entity).unwrap().writable = true;
        let current = registry.resolve_input(&world, entity, "signal").unwrap();
        world.resource_mut::<PortTopologyRevision>().bump();
        assert!(matches!(
            registry.write_resolved(&mut world, entity, &current, 0.75),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::StaleResolution,
                ..
            })
        ));
        let current = registry.resolve_input(&world, entity, "signal").unwrap();
        world.entity_mut(entity).remove::<Input>();
        assert!(
            registry
                .write_resolved(&mut world, entity, &current, 0.75)
                .is_err()
        );
    }

    #[test]
    fn generic_input_resolved_slot_updates_samples_and_rejects_retired_entries() {
        let mut world = test_world();
        let entity = world.spawn(InputPorts::new(&["throttle"])).id();
        let registry = PortRegistry::default();
        let slot = registry.resolve_input(&world, entity, "throttle").unwrap();

        world.clear_trackers();
        assert!(
            registry
                .write_resolved(&mut world, entity, &slot, 0.5)
                .is_ok()
        );
        assert_eq!(
            registry.read_input_port(&world, entity, "throttle"),
            Some(0.5)
        );
        assert!(
            world
                .entity(entity)
                .get_ref::<InputPorts>()
                .unwrap()
                .is_changed()
        );

        world.clear_trackers();
        assert!(
            registry
                .write_resolved(&mut world, entity, &slot, 0.5)
                .is_ok()
        );
        assert!(
            !world
                .entity(entity)
                .get_ref::<InputPorts>()
                .unwrap()
                .is_changed()
        );

        {
            let mut inputs = world.get_mut::<InputPorts>(entity).unwrap();
            inputs.values.remove("throttle");
            inputs.values.insert("throttle".into(), 0.0);
        }
        assert!(
            registry
                .write_resolved(&mut world, entity, &slot, 0.75)
                .is_err(),
            "retired handles must not fall back to a name lookup"
        );
        let current = registry.resolve_input(&world, entity, "throttle").unwrap();
        assert!(
            registry
                .write_resolved(&mut world, entity, &current, 0.75)
                .is_ok()
        );
        assert_eq!(
            registry.read_input_port(&world, entity, "throttle"),
            Some(0.75)
        );
    }

    #[test]
    fn readable_input_sources_resolve_to_input_slots() {
        let mut world = test_world();
        let entity = world.spawn(InputPorts::new(&["throttle"])).id();
        let registry = PortRegistry::default();
        let slot = registry
            .resolve_input_read(&world, entity, "throttle")
            .expect("declared input has a readable slot");

        assert_eq!(registry.read_resolved(&world, entity, &slot), Some(0.0));
        assert!(
            registry
                .write_resolved(&mut world, entity, &slot, 0.75)
                .is_ok()
        );
        assert_eq!(registry.read_resolved(&world, entity, &slot), Some(0.75));

        {
            let mut inputs = world.get_mut::<InputPorts>(entity).unwrap();
            inputs.values.remove("throttle");
            inputs.values.insert("throttle".into(), 0.25);
        }
        assert_eq!(
            registry.read_resolved(&world, entity, &slot),
            None,
            "a retired input slot is rejected without a name lookup"
        );

        let current = registry
            .resolve_input_read(&world, entity, "throttle")
            .expect("the current input surface resolves after its owner rebuilds");
        assert_eq!(registry.read_resolved(&world, entity, &current), Some(0.25));
    }

    #[test]
    fn topology_key_ignores_live_values_but_tracks_port_identity() {
        let mut world = test_world();
        let entity = world.spawn(InputPorts::new(&["throttle"])).id();
        let registry = PortRegistry::default();
        let (handle, info) = registry
            .entity_port_infos_with_handles(&world, entity)
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(info.name, "throttle");
        let initial = registry.entity_port_topology_key(&world, entity);

        assert!(
            registry
                .write_port(&mut world, entity, "throttle", 0.75)
                .is_ok()
        );
        assert_eq!(registry.entity_port_topology_key(&world, entity), initial);
        assert_eq!(
            registry.read_port_for_handle(&world, handle, entity, "throttle", PortDirection::In,),
            Some(0.75)
        );

        world
            .get_mut::<InputPorts>(entity)
            .unwrap()
            .values
            .insert("steer".into(), 0.0);
        assert_ne!(registry.entity_port_topology_key(&world, entity), initial);
    }

    #[test]
    fn input_inspection_handle_uses_the_input_slot_reader() {
        #[derive(Component)]
        struct ProbeInput(f64);

        let mut world = test_world();
        let entity = world.spawn(ProbeInput(0.5)).id();
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |world, out| {
                out.extend(
                    world
                        .query_filtered::<Entity, With<ProbeInput>>()
                        .iter(world),
                );
            },
            topology_key: |world, entity| u64::from(world.get::<ProbeInput>(entity).is_some()),
            declare_ports: |world, entity, out| {
                if world.get::<ProbeInput>(entity).is_some() {
                    out.declare("shared", PortDirection::In, Some(0));
                }
            },
            metadata: read_only_test_metadata,
            read_output: |_, _, _| None,
            read_input: |world, entity, name| {
                (name == "shared")
                    .then(|| world.get::<ProbeInput>(entity).map(|input| input.0))
                    .flatten()
            },
            initial_expression: None,

            read_slot: Some(|_, _, _| Some(-1.0)),
            read_input_slot: Some(|world, entity, slot| {
                (slot == 0)
                    .then(|| world.get::<ProbeInput>(entity).map(|input| input.0))
                    .flatten()
            }),
            write_slot: None,
        });

        let (handle, info) = registry
            .entity_port_infos_with_handles(&world, entity)
            .pop()
            .unwrap();
        assert_eq!(info.name, "shared");
        assert_eq!(
            registry.read_port_for_handle(&world, handle, entity, "shared", PortDirection::In),
            Some(0.5)
        );
    }

    #[test]
    fn resolved_port_presence_skips_full_surface_listing() {
        let mut world = test_world();
        let entity = world.spawn_empty().id();
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |_, _| 0,
            declare_ports: |_, _, out| {
                assert!(
                    out.requested_name().is_some(),
                    "presence uses an indexed named query"
                );
                out.declare("signal", PortDirection::InOut, Some(0));
            },
            metadata: read_only_test_metadata,
            read_output: |_, _, _| None,
            read_input: |_, _, _| None,
            initial_expression: None,

            read_slot: Some(|_, _, _| None),
            read_input_slot: Some(|_, _, _| None),
            write_slot: None,
        });

        assert!(registry.has_output_port(&world, entity, "signal"));
        assert!(registry.has_input_port(&world, entity, "signal"));
    }

    #[test]
    fn declared_output_resolves_before_its_first_sample_and_respects_owner_order() {
        #[derive(Component)]
        struct DeclaredOutput;

        let mut world = test_world();
        let entity = world.spawn(DeclaredOutput).id();
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |_, _| 1,
            declare_ports: |world, entity, out| {
                if world.get::<DeclaredOutput>(entity).is_some() {
                    out.declare("signal", PortDirection::Out, Some(7));
                }
            },
            metadata: test_metadata,
            read_output: |_, _, _| None,
            read_input: |_, _, _| None,
            initial_expression: None,

            read_slot: Some(|world, entity, slot| {
                (slot == 7 && world.get::<DeclaredOutput>(entity).is_some()).then_some(2.5)
            }),
            read_input_slot: None,
            write_slot: None,
        });

        let resolved = registry
            .resolve_output(&world, entity, "signal")
            .expect("the declared source resolves before its first sample");
        assert_eq!(registry.read_resolved(&world, entity, &resolved), Some(2.5));

        let mut precedence = PortRegistry::default();
        precedence.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |_, _| 1,
            declare_ports: |_, _, out| out.declare("signal", PortDirection::Out, None),
            metadata: read_only_test_metadata,
            read_output: |_, _, name| (name == "signal").then_some(1.0),
            read_input: |_, _, _| None,
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
            write_slot: None,
        });
        precedence.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |_, _| 1,
            declare_ports: |_, _, out| out.declare("signal", PortDirection::Out, Some(8)),
            metadata: read_only_test_metadata,
            read_output: |_, _, name| (name == "signal").then_some(2.0),
            read_input: |_, _, _| None,
            initial_expression: None,

            read_slot: Some(|_, _, slot| (slot == 8).then_some(2.0)),
            read_input_slot: None,
            write_slot: None,
        });
        assert_eq!(
            precedence.resolve_output(&world, entity, "signal"),
            None,
            "a lower-priority slot owner must not shadow the readable owner"
        );
    }

    #[test]
    fn registry_discovers_backend_owned_entities_once() {
        let mut world = test_world();
        let first = world.spawn(InputPorts::new(&["first"])).id();
        let second = world.spawn(InputPorts::new(&["second"])).id();
        world.spawn_empty();

        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |world, out| {
                out.extend(
                    world
                        .query_filtered::<Entity, With<InputPorts>>()
                        .iter(world),
                );
            },
            topology_key: |_world, _entity| 0,
            declare_ports: duplicate_input_list,
            metadata: read_only_test_metadata,
            read_output: no_read,
            read_input: no_read,
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
            write_slot: None,
        });

        let entities = registry.port_entities(&mut world);
        assert_eq!(entities.len(), 2);
        assert!(entities.contains(&first));
        assert!(entities.contains(&second));
    }

    #[test]
    fn a_value_that_misses_a_limit_by_rounding_is_the_limit() {
        let range = |min, max| {
            PortMetadata::scalar(
                PortDirection::In,
                None,
                min,
                max,
                "test",
                "test",
                true,
                None,
            )
        };
        let opening = range(Some(0.0), Some(1.0));
        assert_eq!(opening.validate(-3.0e-136), Ok(0.0));
        assert_eq!(opening.validate(1.0 + f64::EPSILON), Ok(1.0));
        assert_eq!(opening.validate(0.25), Ok(0.25));
        assert!(opening.validate(-1.0e-9).is_err());
        assert!(opening.validate(1.0 + 1.0e-9).is_err());
        assert!(opening.validate(f64::NAN).is_err());
        // The allowance follows the range, so a tiny range is not blurred.
        let tiny = range(Some(0.0), Some(1.0e-15));
        assert!(tiny.validate(1.1e-15).is_err());
        assert!(tiny.validate(-1.0e-18).is_err());
        // One zero limit has no scale of its own.
        let pressure = range(Some(0.0), None);
        assert_eq!(pressure.validate(-1.0e-14), Ok(0.0));
        assert!(pressure.validate(-1.0e-9).is_err());
        // The largest number a solver holds is no scale either.
        let smallest = f64::from(f32::MIN_POSITIVE);
        let mass = range(Some(smallest), Some(smallest.recip()));
        assert!(mass.validate(-1.0).is_err());
        assert!(mass.validate(0.0).is_err());
        let damping = range(Some(0.0), Some(f64::from(f32::MAX)));
        assert!(damping.validate(-0.5).is_err());
        assert_eq!(damping.validate(-1.0e-14), Ok(0.0));
    }

    #[test]
    fn generic_input_metadata_declares_only_the_known_scalar_contract() {
        let mut world = test_world();
        let entity = world
            .spawn(InputPorts::new(&["throttle", "arm", "speed_boost"]))
            .id();
        let registry = PortRegistry::default();

        let infos = registry.entity_port_infos(&world, entity);
        let throttle = infos.iter().find(|port| port.name == "throttle").unwrap();
        assert_eq!(throttle.metadata.value_type, PortValueType::Scalar);
        assert_eq!(throttle.metadata.min, None);
        assert_eq!(throttle.metadata.max, None);
        assert_eq!(throttle.metadata.source, "input surface");
        assert!(throttle.metadata.writable);
        assert!(throttle.metadata.validate(1.0).is_ok());
        assert!(throttle.metadata.validate(100.0).is_ok());

        let speed_boost = infos
            .iter()
            .find(|port| port.name == "speed_boost")
            .unwrap();
        assert_eq!(speed_boost.metadata.min, None);
        assert_eq!(speed_boost.metadata.max, None);

        let arm = infos.iter().find(|port| port.name == "arm").unwrap();
        assert_eq!(arm.metadata.min, None);
        assert_eq!(arm.metadata.max, None);
        assert!(arm.metadata.writable);
    }

    #[test]
    fn registry_reports_distinct_input_owners_in_write_precedence_order() {
        let mut world = test_world();
        let entity = world.spawn_empty().id();
        let mut registry = PortRegistry::default();
        registry.register(OWNER_A_INPUT);
        registry.register(OWNER_B_INPUT);

        let collisions = registry.entity_port_collisions(&world, entity);
        assert_eq!(collisions.len(), 1);
        assert_eq!(collisions[0].direction, PortCollisionDirection::Input);
        assert_eq!(collisions[0].name, "release");
        assert_eq!(collisions[0].owners.len(), 2);
        assert_eq!(collisions[0].owners[0].metadata.source, "Modelica/OBC");
        assert_eq!(collisions[0].owners[0].precedence, 1);
        assert_eq!(
            collisions[0].owners[1].metadata.source,
            "dock/runtime actuator"
        );
        assert_eq!(collisions[0].owners[1].precedence, 2);
        assert!(matches!(
            registry.write_port(&mut world, entity, "release", 1.0),
            Err(super::PortWriteError {
                kind: super::PortWriteErrorKind::NotWritable,
                ..
            })
        ));
    }

    #[test]
    fn registry_reports_inout_collision_once_for_both_access_sides() {
        let mut world = test_world();
        let entity = world.spawn_empty().id();
        let mut registry = PortRegistry::default();
        registry.register(OWNER_A_INOUT);
        registry.register(OWNER_B_INOUT);

        let collisions = registry.entity_port_collisions(&world, entity);
        assert_eq!(collisions.len(), 1);
        assert_eq!(collisions[0].direction, PortCollisionDirection::InOut);
        assert_eq!(collisions[0].owners.len(), 2);
    }

    #[test]
    fn metadata_receives_live_slots_for_selected_and_coalesced_directions() {
        let mut world = test_world();
        let entity = world.spawn_empty().id();
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            declare_ports: |_, _, ports| {
                ports.declare("release", PortDirection::Out, Some(3));
                ports.declare("release", PortDirection::In, Some(7));
            },
            metadata: |world, entity, name, direction, slot| {
                assert_eq!(name, "release");
                assert_eq!(
                    slot,
                    Some(if direction == PortDirection::In { 7 } else { 3 })
                );
                owner_a_metadata(world, entity, name, direction, slot)
            },
            ..OWNER_A_INPUT
        });
        assert!(
            registry
                .input_port_metadata(&world, entity, "release")
                .is_some()
        );
        assert!(
            registry
                .output_port_metadata(&world, entity, "release")
                .is_some()
        );
        let infos = registry.entity_port_infos(&world, entity);
        assert_eq!(infos.len(), 2);
        let owners = registry.entity_port_owners(&world, entity);
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].direction, PortDirection::InOut);
    }

    #[derive(Resource, Default)]
    struct ShadowWriteTrace(usize);

    #[test]
    fn metadata_reads_and_writes_stop_at_the_same_input_owner() {
        let mut world = test_world();
        let entity = world.spawn_empty().id();
        world.insert_resource(ShadowWriteTrace::default());
        let mut registry = PortRegistry::default();
        registry.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |_, _| 0,
            declare_ports: duplicate_input_list,
            metadata: owner_a_metadata,
            read_output: no_read,
            read_input: no_read,

            write_slot: None,
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
        });
        registry.register(PortBackend {
            list_entities: |_, _| {},
            topology_key: |_, _| 0,
            declare_ports: duplicate_input_list,
            metadata: owner_b_metadata,
            read_output: no_read,
            read_input: |_, _, name| (name == "release").then_some(0.75),

            write_slot: Some(trace_release_slot),
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
        });

        let metadata = registry
            .input_port_metadata(&world, entity, "release")
            .expect("winning owner metadata exists");
        assert_eq!(metadata.source, "Modelica/OBC");
        assert_eq!(
            registry.read_input_port(&world, entity, "release"),
            None,
            "the declared owner has no sample, so the shadow sample is not exposed"
        );
        assert_eq!(
            registry.read_owned_input_port(&world, entity, "release"),
            None,
            "an absent sample from the authoritative owner must not read a shadow owner"
        );
        assert!(
            registry
                .write_port(&mut world, entity, "release", 0.5)
                .is_err(),
            "a refusing authoritative owner must not fall through to a shadow writer"
        );
        assert_eq!(world.resource::<ShadowWriteTrace>().0, 0);
    }
    #[test]
    fn pending_initial_relation_retains_its_owner_despite_a_current_sample() {
        use super::{INPUT_PORTS_BACKEND, PortInitialSource};
        let mut world = World::new();
        let mut ports = InputPorts::new(&["measurement"]);
        ports.values.insert("measurement".into(), 42.0);
        let entity = world.spawn(ports).id();
        let registry = PortRegistry {
            backends: Arc::new(vec![PortBackend {
                initial_expression: Some(|_, _, _, _| Ok(PortInitialSource::Pending)),
                ..INPUT_PORTS_BACKEND
            }]),
        };
        assert_eq!(
            registry.read_owned_input_port(&world, entity, "measurement"),
            Some(42.0)
        );
        assert!(matches!(
            registry.initial_expression(&world, entity, "measurement", PortDirection::In),
            Ok(PortInitialSource::Pending)
        ));
    }
}
