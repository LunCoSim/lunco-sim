//! The simulation's ports and connections, replicated for the window's panels.
//!
//! The window runs no co-simulation, so its [`PortRegistry`] holds one replica
//! backend over [`PresentedPorts`]. Window consumers read it as they read the
//! simulation's registry. The simulation sends every identified entity's port
//! declarations when its port topology changes, and samples and holds only for
//! the entities the window demands: reading a replica value demands its entity
//! until it goes unread for [`SignalDemandSettings::release_after`]. A value
//! not sampled yet reads as absent.
//!
//! [`SimConnection`]s cross as inert copies with their binding, authored
//! endpoints and terminal failure. Writes are not replicated: panels send
//! commands to the simulation.

use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bevy::ecs::query::QueryState;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use crossbeam_queue::ArrayQueue;
use lunco_core::GlobalEntityId;
use lunco_cosim_core::{
    BrokenConnection, ConnectionBinding, CosimDiagnostics, PortHolds, SimConnection,
};
use lunco_port_core::ports::{
    PortBackend, PortDirection, PortMetadata, PortRegistry, PortTopologyRevision,
};
use lunco_usd_sim_core::UsdWiredConnection;

use super::{
    FeedApply, FeedMessage, MirroredRow, PresentationFeed, SignalDemandSettings,
    apply_mirrored_rows, held_rows::HeldRows, publish_presentation_feed,
};

/// The entities whose port values the window reads. The newest set wins.
pub(super) type PortDemandCell = Arc<ArrayQueue<Arc<[GlobalEntityId]>>>;

pub(super) fn port_demand_cell() -> PortDemandCell {
    Arc::new(ArrayQueue::new(1))
}

/// One declared port as the window holds it.
#[derive(Clone, PartialEq)]
struct PortRow {
    name: String,
    direction: PortDirection,
    metadata: PortMetadata,
    value: Option<f64>,
    held: Option<f64>,
}

/// The replica of one simulation entity's ports.
#[derive(Component)]
struct PresentedPorts {
    rows: Vec<PortRow>,
    /// Identity of the declarations, without the samples.
    key: u64,
    /// A consumer read a value since the last demand pass.
    read: AtomicBool,
}

fn declaration_key(rows: &[PortRow]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for row in rows {
        (&row.name, row.direction).hash(&mut hasher);
        format!("{:?}", row.metadata).hash(&mut hasher);
    }
    hasher.finish()
}

fn read_replica(world: &World, entity: Entity, name: &str, side: PortDirection) -> Option<f64> {
    let ports = world.get::<PresentedPorts>(entity)?;
    ports.read.store(true, Ordering::Relaxed);
    ports
        .rows
        .iter()
        .find(|row| {
            row.name == name && (row.direction == side || row.direction == PortDirection::InOut)
        })?
        .value
}

const PRESENTED_PORTS_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<PresentedPorts>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        world
            .get::<PresentedPorts>(entity)
            .map_or(0, |ports| ports.key)
    },
    declare_ports: |world, entity, out| {
        if let Some(ports) = world.get::<PresentedPorts>(entity) {
            for row in &ports.rows {
                out.declare(&row.name, row.direction, None);
            }
        }
    },
    metadata: |world, entity, name, direction, _| {
        world
            .get::<PresentedPorts>(entity)
            .and_then(|ports| {
                ports
                    .rows
                    .iter()
                    .find(|row| row.name == name && row.direction == direction)
                    .or_else(|| ports.rows.iter().find(|row| row.name == name))
            })
            .map(|row| row.metadata.clone())
            .expect("the registry asks metadata only of a declared port")
    },
    read_output: |world, entity, name| read_replica(world, entity, name, PortDirection::Out),
    read_input: |world, entity, name| read_replica(world, entity, name, PortDirection::In),
    initial_expression: None,
    read_slot: None,
    read_input_slot: None,
    write_slot: None,
};

/// The window's demand for port values.
#[derive(Resource)]
struct PortDemand {
    cell: PortDemandCell,
    last_read: HashMap<GlobalEntityId, Duration>,
    published: Arc<[GlobalEntityId]>,
}

/// Install the window end: the replica registry, the state the panels read
/// beside it, and the demand publication.
pub(super) fn install_port_replicas(app: &mut App, cell: PortDemandCell) {
    app.insert_resource(PortRegistry::replica(PRESENTED_PORTS_BACKEND))
        .init_resource::<PortTopologyRevision>()
        .init_resource::<PortHolds>()
        .init_resource::<CosimDiagnostics>()
        .init_resource::<SignalDemandSettings>()
        .insert_resource(PortDemand {
            cell,
            last_read: HashMap::default(),
            published: Arc::from([]),
        })
        .add_systems(Last, publish_port_demand);
}

fn publish_port_demand(
    ports: Query<(&GlobalEntityId, &PresentedPorts)>,
    time: Res<Time<Real>>,
    settings: Res<SignalDemandSettings>,
    mut demand: ResMut<PortDemand>,
) {
    let now = time.elapsed();
    for (id, ports) in &ports {
        if ports.read.swap(false, Ordering::Relaxed) {
            demand.last_read.insert(*id, now);
        }
    }
    demand
        .last_read
        .retain(|_, read| now.saturating_sub(*read) < settings.release_after);
    let mut set: Vec<GlobalEntityId> = demand.last_read.keys().copied().collect();
    set.sort_unstable_by_key(|id| id.get());
    if *demand.published != *set {
        let set: Arc<[GlobalEntityId]> = set.into();
        demand.cell.force_push(Arc::clone(&set));
        demand.published = set;
    }
}

fn apply_ports(entity: &mut EntityWorldMut, rows: Option<Vec<PortRow>>) {
    let id = entity.id();
    let held = rows.clone().unwrap_or_default();
    entity.world_scope(|world| {
        let mut holds = world.get_resource_or_init::<PortHolds>();
        holds.clear_entity(id);
        for row in held {
            if let Some(value) = row.held {
                holds.hold_program(id, row.name, value);
            }
        }
    });
    let changed = match rows {
        Some(rows) => {
            let key = declaration_key(&rows);
            let previous = entity.get::<PresentedPorts>();
            let changed = previous.is_none_or(|ports| ports.key != key);
            // A sample update keeps the read flag a consumer may just have set.
            let read = previous.is_some_and(|ports| ports.read.load(Ordering::Relaxed));
            entity.insert(PresentedPorts {
                rows,
                key,
                read: AtomicBool::new(read),
            });
            changed
        }
        None => entity.take::<PresentedPorts>().is_some(),
    };
    if changed {
        entity.world_scope(|world| {
            world.get_resource_or_init::<PortTopologyRevision>().bump();
        });
    }
}

/// Mirror the simulation's ports and connections to the window's replicas.
pub fn mirror_ports_to_presentation(app: &mut App) {
    app.add_systems(
        Last,
        (send_mirrored_ports, send_mirrored_connections).before(publish_presentation_feed),
    );
}

#[derive(Default)]
struct SentPorts {
    revision: Option<u64>,
    rows: HashMap<Entity, (GlobalEntityId, Vec<PortRow>)>,
    demanded: HashSet<GlobalEntityId>,
}

fn port_rows(
    registry: &PortRegistry,
    world: &World,
    entity: Entity,
    demanded: bool,
) -> Vec<PortRow> {
    let holds = world.get_resource::<PortHolds>().filter(|_| demanded);
    registry
        .entity_port_infos(world, entity)
        .into_iter()
        .map(|info| PortRow {
            held: holds.and_then(|holds| holds.get(entity, &info.name)),
            value: info.value.filter(|_| demanded),
            name: info.name,
            direction: info.direction,
            metadata: info.metadata,
        })
        .collect()
}

fn send_mirrored_ports(
    world: &mut World,
    identified: &mut QueryState<(), Changed<GlobalEntityId>>,
    mut sent: Local<SentPorts>,
) {
    let Some(registry) = world.get_resource::<PortRegistry>().cloned() else {
        return;
    };
    let demand = world.resource::<PresentationFeed>().port_demand.pop();
    let revision = world
        .get_resource::<PortTopologyRevision>()
        .map(|revision| revision.0);
    let catalogue = sent.revision != revision || identified.iter(world).next().is_some();
    sent.revision = revision;

    // Entities to sample now: the demanded ones, and those just released,
    // whose replicas drop their samples.
    let previous = sent.demanded.clone();
    if let Some(demand) = demand {
        sent.demanded = demand.iter().copied().collect();
    }
    let targets: Vec<(Entity, GlobalEntityId)> = if catalogue {
        registry
            .port_entities(world)
            .into_iter()
            .filter_map(|entity| Some((entity, *world.get::<GlobalEntityId>(entity)?)))
            .collect()
    } else {
        sent.rows
            .iter()
            .filter(|(_, (id, _))| sent.demanded.contains(id) || previous.contains(id))
            .map(|(entity, (id, _))| (*entity, *id))
            .collect()
    };

    let mut rows = Vec::new();
    if catalogue {
        let live: HashSet<Entity> = targets.iter().map(|(entity, _)| *entity).collect();
        sent.rows.retain(|entity, (id, _)| {
            let keep = live.contains(entity);
            if !keep {
                let lives = world.get_entity(*entity).is_ok();
                rows.push((*id, MirroredRow::removed(lives)));
            }
            keep
        });
    }
    for (entity, id) in targets {
        let next = port_rows(&registry, world, entity, sent.demanded.contains(&id));
        if sent
            .rows
            .get(&entity)
            .is_some_and(|(sent_id, sent_rows)| *sent_id == id && *sent_rows == next)
        {
            continue;
        }
        sent.rows.insert(entity, (id, next.clone()));
        rows.push((id, MirroredRow::Present(next)));
    }
    if rows.is_empty() {
        return;
    }
    world
        .resource_mut::<PresentationFeed>()
        .send(FeedMessage::Apply(FeedApply(Box::new(
            move |world: &mut World| apply_mirrored_rows(world, rows, apply_ports),
        ))));
}

/// One connection, its ends named by identity.
#[derive(Clone, PartialEq)]
struct ConnectionLink {
    start: GlobalEntityId,
    start_connector: String,
    start_is_input: bool,
    end: GlobalEntityId,
    end_connector: String,
    scale: f64,
    offset: f64,
    binding: Option<ConnectionBinding>,
    /// Authored owner, source property and target property.
    authored: Option<(GlobalEntityId, String, String)>,
    failure: Option<String>,
}

impl ConnectionLink {
    fn ids(&self) -> impl Iterator<Item = GlobalEntityId> {
        [self.start, self.end]
            .into_iter()
            .chain(self.authored.as_ref().map(|(owner, _, _)| *owner))
    }
}

#[allow(clippy::type_complexity)]
fn send_mirrored_connections(
    connections: Query<(
        Entity,
        Ref<SimConnection>,
        Option<Ref<ConnectionBinding>>,
        Option<Ref<UsdWiredConnection>>,
    )>,
    ids: Query<&GlobalEntityId>,
    diagnostics: Option<Res<CosimDiagnostics>>,
    mut sent: Local<HashMap<Entity, ConnectionLink>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let mut rows: Vec<(Entity, Option<ConnectionLink>)> = Vec::new();
    let mut live = HashSet::new();
    for (entity, connection, binding, authored) in &connections {
        // An end the window cannot name has no replica to connect.
        let (Ok(start), Ok(end)) = (
            ids.get(connection.start_element),
            ids.get(connection.end_element),
        ) else {
            continue;
        };
        let failure = diagnostics
            .as_ref()
            .and_then(|diagnostics| diagnostics.faults.get(&connection.end_element))
            .and_then(|ports| ports.get(connection.end_connector.as_str()))
            .and_then(|fault| fault.failure.as_deref());
        live.insert(entity);
        // Unchanged connections are not copied: this runs every update.
        if !connection.is_changed()
            && !binding.as_ref().is_some_and(|binding| binding.is_changed())
            && !authored
                .as_ref()
                .is_some_and(|authored| authored.is_changed())
            && sent.get(&entity).is_some_and(|link| {
                link.start == *start && link.end == *end && link.failure.as_deref() == failure
            })
        {
            continue;
        }
        let link = ConnectionLink {
            start: *start,
            start_connector: connection.start_connector.clone(),
            start_is_input: connection.start_is_input,
            end: *end,
            end_connector: connection.end_connector.clone(),
            scale: connection.scale,
            offset: connection.offset,
            binding: binding.as_deref().cloned(),
            authored: authored.and_then(|authored| {
                Some((
                    *ids.get(authored.owner).ok()?,
                    authored.source.clone(),
                    authored.target.clone(),
                ))
            }),
            failure: failure.map(str::to_owned),
        };
        if sent.get(&entity) != Some(&link) {
            sent.insert(entity, link.clone());
            rows.push((entity, Some(link)));
        }
    }
    sent.retain(|entity, _| {
        let keep = live.contains(entity);
        if !keep {
            rows.push((*entity, None));
        }
        keep
    });
    if rows.is_empty() {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| apply_connections(world, rows),
    ))));
}

/// The simulation's connections and the window's copy of each one whose ends
/// are bound. Keys are the simulation's connection entities, used only as
/// opaque row names.
#[derive(Resource, Default)]
struct ConnectionReplicas {
    links: HeldRows<Entity, ConnectionLink>,
    presented: HashMap<Entity, PresentedConnection>,
}

struct PresentedConnection {
    entity: Entity,
    /// The window entities it names: its start, its end and its authored owner.
    names: [Option<Entity>; 3],
    end_connector: String,
}

fn apply_connections(world: &mut World, rows: Vec<(Entity, Option<ConnectionLink>)>) {
    if !world.contains_resource::<ConnectionReplicas>() {
        world.init_resource::<ConnectionReplicas>();
        world.add_observer(apply_connections_on_bind);
    }
    for (key, link) in rows {
        let mut replicas = world.resource_mut::<ConnectionReplicas>();
        match link {
            Some(link) => {
                let ids: Vec<GlobalEntityId> = link.ids().collect();
                replicas.links.hold(key, link, ids);
            }
            None => replicas.links.release(&key),
        }
        retire_connection(world, key);
        present_connection(world, key);
    }
}

fn resolve(world: &World, id: GlobalEntityId) -> Option<Entity> {
    world
        .resource::<lunco_api::ApiEntityRegistry>()
        .resolve(&id)
        .filter(|entity| world.get_entity(*entity).is_ok())
}

/// Copy the connection held under `key`, once every entity it names is bound.
fn present_connection(world: &mut World, key: Entity) {
    let Some(link) = world
        .resource::<ConnectionReplicas>()
        .links
        .get(&key)
        .cloned()
    else {
        return;
    };
    let ends = (resolve(world, link.start), resolve(world, link.end));
    let authored = link.authored.as_ref().map(|(owner, source, target)| {
        resolve(world, *owner).map(|owner| UsdWiredConnection {
            owner,
            source: source.clone(),
            target: target.clone(),
        })
    });
    let (Some(start), Some(end)) = ends else {
        return;
    };
    if matches!(authored, Some(None)) {
        return;
    }
    let owner = authored
        .iter()
        .flatten()
        .map(|authored| authored.owner)
        .next();
    let end_connector = link.end_connector.clone();
    if let Some(failure) = link.failure {
        let fault = BrokenConnection {
            entity: end,
            global_id: Some(link.end),
            port: Arc::from(link.end_connector.as_str()),
            has_port_surface: true,
            dropped_value: None,
            failure: Some(failure),
        };
        world
            .get_resource_or_init::<CosimDiagnostics>()
            .record_fault(fault);
    }
    let mut entity = world.spawn((
        Name::new("Presented connection"),
        // Retires with the scene that owns its target.
        ChildOf(end),
        SimConnection {
            start_element: start,
            start_connector: link.start_connector,
            start_is_input: link.start_is_input,
            end_element: end,
            end_connector: link.end_connector,
            scale: link.scale,
            offset: link.offset,
        },
    ));
    if let Some(binding) = link.binding {
        entity.insert(binding);
    }
    if let Some(Some(authored)) = authored {
        entity.insert(authored);
    }
    let entity = entity.id();
    world.resource_mut::<ConnectionReplicas>().presented.insert(
        key,
        PresentedConnection {
            entity,
            names: [Some(start), Some(end), owner],
            end_connector,
        },
    );
}

fn retire_connection(world: &mut World, key: Entity) {
    let Some(presented) = world
        .resource_mut::<ConnectionReplicas>()
        .presented
        .remove(&key)
    else {
        return;
    };
    if let [_, Some(end), _] = presented.names
        && let Some(mut diagnostics) = world.get_resource_mut::<CosimDiagnostics>()
    {
        diagnostics.remove_fault(end, &presented.end_connector);
    }
    // It may have retired with the end it hung under.
    if let Ok(entity) = world.get_entity_mut(presented.entity) {
        entity.despawn();
    }
}

/// Present the connections that name this identity on the entity it binds to.
fn apply_connections_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        for key in world.resource::<ConnectionReplicas>().links.naming(id) {
            let current = world
                .resource::<ConnectionReplicas>()
                .presented
                .get(&key)
                .is_some_and(|presented| presented.names.contains(&Some(entity)));
            if !current {
                retire_connection(world, key);
                present_connection(world, key);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_port_core::InputPorts;

    #[test]
    fn a_window_reads_demanded_ports_from_its_replica() {
        let (end, link) = super::super::presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .insert_resource(PortRegistry::default())
            .init_resource::<PortTopologyRevision>()
            .add_systems(Update, send_mirrored_ports);
        let mut window = App::new();
        window.add_plugins(lunco_api::ApiEntityRegistryPlugin);
        window.init_resource::<Time<Real>>();
        install_port_replicas(&mut window, Arc::clone(&link.port_demand));

        let inputs = InputPorts::with_defaults([("throttle".to_owned(), 0.75)]);
        simulation
            .world_mut()
            .spawn((GlobalEntityId::from_raw(1), inputs));
        let replica = window.world_mut().spawn(GlobalEntityId::from_raw(1)).id();
        window.world_mut().flush();

        let mut step = |window: &mut App| {
            simulation.update();
            while let Ok(message) = link.receiver.try_recv() {
                if let FeedMessage::Apply(apply) = message {
                    (apply.0)(window.world_mut());
                }
            }
            window.update();
        };
        let read = |window: &App| {
            let world = window.world();
            world
                .resource::<PortRegistry>()
                .read_input_port(world, replica, "throttle")
        };

        step(&mut window);
        // Declared, but not sampled before a consumer reads it.
        assert_eq!(read(&window), None);
        step(&mut window);
        step(&mut window);
        assert_eq!(read(&window), Some(0.75));
    }

    #[test]
    fn a_connection_follows_an_end_the_window_builds_again() {
        let (end, link) = super::super::presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .add_systems(Update, send_mirrored_connections);
        let mut window = App::new();
        window.add_plugins(lunco_api::ApiEntityRegistryPlugin);
        let [start, end] = [1, 2].map(GlobalEntityId::from_raw);
        let world = simulation.world_mut();
        let (start_element, end_element) = (world.spawn(start).id(), world.spawn(end).id());
        world.spawn(SimConnection {
            start_element,
            start_connector: "out".into(),
            start_is_input: false,
            end_element,
            end_connector: "in".into(),
            scale: 2.0,
            offset: 0.0,
        });
        window.world_mut().spawn(start);
        window.world_mut().spawn(end);
        window.world_mut().flush();
        simulation.update();
        while let Ok(message) = link.receiver.try_recv() {
            if let FeedMessage::Apply(apply) = message {
                (apply.0)(window.world_mut());
            }
        }

        for id in [start, end] {
            let old = resolve(window.world(), id).unwrap();
            window.world_mut().despawn(old);
            window.world_mut().spawn(id);
            window.world_mut().flush();
            let ends = [start, end].map(|id| resolve(window.world(), id).unwrap());
            let world = window.world_mut();
            let mut connections = world.query::<&SimConnection>();
            let connection = connections.single(world).expect("one copy");
            assert_eq!([connection.start_element, connection.end_element], ends);
            assert_eq!(connection.scale, 2.0);
        }
    }
}
