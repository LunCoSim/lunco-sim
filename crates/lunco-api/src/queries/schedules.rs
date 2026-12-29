//! Read-only inventory of the application's built schedules.
//!
//! A schedule's executable form describes how much of its work can run in
//! parallel: exclusive systems and `apply_deferred` sync points act as
//! barriers, non-`Send` systems run only on the main thread, and resources or
//! components written by many systems serialize those writers. The inventory
//! exposes those facts so a frame-time investigation can see the structure of
//! each schedule without instrumenting it.
//!
//! A schedule is removed from [`Schedules`] while it runs, and API queries run
//! inside `Update`. The snapshot is therefore captured in `First` and in `Last`,
//! between which every other main and fixed schedule is present, and an entry
//! is rebuilt only when its schedule's system count changes.

use std::collections::{BTreeMap, HashMap};

use bevy::ecs::component::{ComponentId, Components};
use bevy::ecs::schedule::{InternedScheduleLabel, Schedules};
use bevy::ecs::system::SystemAccess;
use bevy::prelude::*;
use lunco_api_core::{ApiErrorCode, ApiQuerySchema, ApiValue, api_value};

use super::{ApiQueryError, ApiQueryProvider, ApiQueryResult, query_schema};

/// Most-written components and resources reported per schedule.
const HOT_WRITE_LIMIT: usize = 12;

/// Structure of one built schedule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScheduleInventoryEntry {
    /// Systems in the executable schedule, including sync points.
    pub systems: usize,
    /// Systems requiring exclusive world access, in executable order,
    /// excluding sync points.
    pub exclusive: Vec<String>,
    /// Systems that must run on the main thread, in executable order,
    /// excluding sync points.
    pub non_send: Vec<String>,
    /// Systems with deferred buffers (commands).
    pub deferred: usize,
    /// `apply_deferred` sync points.
    pub sync_points: usize,
    /// Components/resources by number of writing systems, then readers.
    pub hot_writes: Vec<(String, usize, usize)>,
}

/// Latest built-schedule inventory, keyed by schedule label.
#[derive(Resource, Default, Debug)]
pub struct ScheduleInventory {
    entries: BTreeMap<String, ScheduleInventoryEntry>,
}

impl ScheduleInventory {
    /// Inventory entries keyed by schedule label.
    pub fn entries(&self) -> &BTreeMap<String, ScheduleInventoryEntry> {
        &self.entries
    }
}

/// Install the snapshot resource and its capture points.
pub(crate) fn install(app: &mut App) {
    app.init_resource::<ScheduleInventory>()
        .add_systems(First, capture_schedule_inventory)
        .add_systems(Last, capture_schedule_inventory);
}

/// Refresh entries for every schedule that is present and built, rebuilding
/// an entry only when its schedule's system count changed.
fn capture_schedule_inventory(
    schedules: Res<Schedules>,
    components: &Components,
    mut captured: Local<HashMap<InternedScheduleLabel, usize>>,
    mut inventory: ResMut<ScheduleInventory>,
) {
    for (label, schedule) in schedules.iter() {
        let count = schedule.systems_len();
        if captured.get(&schedule.label()) == Some(&count) {
            continue;
        }
        let Ok(systems) = schedule.systems_with_access() else {
            continue;
        };
        let entry = inventory_entry(systems.map(|(_, system)| system), components);
        inventory.entries.insert(format!("{label:?}"), entry);
        captured.insert(schedule.label(), count);
    }
}

fn inventory_entry<'a>(
    systems: impl Iterator<Item = &'a bevy::ecs::schedule::SystemWithAccess>,
    components: &Components,
) -> ScheduleInventoryEntry {
    let mut entry = ScheduleInventoryEntry::default();
    let mut writers: BTreeMap<ComponentId, usize> = BTreeMap::new();
    let mut readers: BTreeMap<ComponentId, usize> = BTreeMap::new();
    for system in systems {
        entry.systems += 1;
        let name = system.system().name().to_string();
        // A sync point is itself exclusive and main-thread only; report it
        // once, as a sync point, so `exclusive` lists the authored systems.
        if system.system().system_type()
            == std::any::TypeId::of::<bevy::ecs::schedule::ApplyDeferred>()
        {
            entry.sync_points += 1;
            continue;
        }
        if system.system().has_deferred() {
            entry.deferred += 1;
        }
        if !system.system().is_send() {
            entry.non_send.push(name.clone());
        }
        match system.access() {
            SystemAccess::Exclusive => entry.exclusive.push(name),
            SystemAccess::Shared(access) => {
                let combined = access.combined_access();
                if let Some(writes) = combined.writes().as_finite_set() {
                    for id in writes.iter() {
                        *writers.entry(id).or_default() += 1;
                    }
                }
                if let Some(reads) = combined.reads().as_finite_set() {
                    for id in reads.iter() {
                        *readers.entry(id).or_default() += 1;
                    }
                }
            }
            SystemAccess::None => {}
        }
    }
    let mut hot: Vec<_> = writers
        .into_iter()
        .map(|(id, writes)| (writes, readers.get(&id).copied().unwrap_or(0), id))
        .collect();
    hot.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    entry.hot_writes = hot
        .into_iter()
        .take(HOT_WRITE_LIMIT)
        .map(|(writes, reads, id)| {
            let name = components
                .get_name(id)
                .map(|name| name.to_string())
                .unwrap_or_else(|| format!("{id:?}"));
            (name, writes, reads)
        })
        .collect();
    entry
}

/// `ScheduleInventory`: structure of each built schedule.
pub struct ScheduleInventoryProvider;

impl ApiQueryProvider for ScheduleInventoryProvider {
    fn owner(&self) -> crate::WorldOwner {
        crate::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ScheduleInventory"
    }

    fn schema(&self) -> ApiQuerySchema {
        query_schema(
            self.name(),
            "Read the structure of every built schedule: system count, exclusive and main-thread-only systems, deferred systems, apply_deferred sync points, and the components/resources written by the most systems. Captured in First and Last and rebuilt when a schedule's system count changes.",
            Vec::new(),
            "{ schedules: [{ label: string, systems: usize, exclusive_count: usize, non_send_count: usize, deferred: usize, sync_points: usize, exclusive: string[], non_send: string[], hot_writes: [{ name: string, writers: usize, readers: usize }] }] } in label order.",
        )
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let inventory = world.get_resource::<ScheduleInventory>().ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ScheduleInventory: the schedule inventory is not installed",
            )
        })?;
        let schedules: Vec<ApiValue> = inventory
            .entries
            .iter()
            .map(|(label, entry)| {
                api_value!({
                    "label": label.clone(),
                    "systems": entry.systems,
                    "exclusive_count": entry.exclusive.len(),
                    "non_send_count": entry.non_send.len(),
                    "deferred": entry.deferred,
                    "sync_points": entry.sync_points,
                    "exclusive": entry.exclusive.clone(),
                    "non_send": entry.non_send.clone(),
                    "hot_writes": entry
                        .hot_writes
                        .iter()
                        .map(|(name, writers, readers)| api_value!({
                            "name": name.clone(),
                            "writers": *writers,
                            "readers": *readers,
                        }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(Some(api_value!({ "schedules": schedules })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct Shared(u32);

    fn writes_shared(mut shared: ResMut<Shared>) {
        shared.0 += 1;
    }

    fn also_writes_shared(mut shared: ResMut<Shared>) {
        shared.0 += 1;
    }

    fn exclusive(world: &mut World) {
        world.resource_mut::<Shared>().0 += 1;
    }

    fn spawns(mut commands: Commands) {
        commands.spawn_empty();
    }

    fn after_spawn(shared: Res<Shared>) {
        let _ = shared.0;
    }

    #[test]
    fn inventory_reports_barriers_and_contended_writes() {
        let mut app = App::new();
        app.init_resource::<Shared>().add_systems(
            Update,
            (
                writes_shared,
                also_writes_shared,
                exclusive,
                spawns,
                after_spawn.after(spawns),
            ),
        );
        install(&mut app);
        app.update();
        app.update();

        let inventory = app.world().resource::<ScheduleInventory>();
        let update = inventory
            .entries()
            .get(&format!(
                "{:?}",
                bevy::ecs::schedule::ScheduleLabel::intern(&Update)
            ))
            .expect("Update is captured outside its own run");
        // System names depend on Bevy's `debug` feature; the counts do not.
        assert_eq!(
            update.exclusive.len(),
            1,
            "sync points are not exclusive entries"
        );
        assert!(
            update.sync_points >= 1,
            "a command writer ordered before a reader needs a sync point"
        );
        assert!(update.deferred >= 1);
        let (_, writers, _) = update
            .hot_writes
            .first()
            .expect("the contended resource is reported");
        assert_eq!(
            *writers, 2,
            "exclusive access is reported separately, not per resource"
        );
        assert!(update.systems >= 5);
    }
}
