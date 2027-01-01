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
    PortBackend, PortContract, PortDirection, PortHandle, PortRegistry, PortTopologyRevision,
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

/// The declared ports of one simulation entity. They never change: another
/// declaration has another `key`.
struct PortDeclarations {
    ports: Vec<PortContract>,
    key: u64,
}

/// The live state of one declared port.
#[derive(Clone, Copy, Default)]
struct PortSample {
    value: Option<f64>,
    held: Option<f64>,
}

impl PartialEq for PortSample {
    /// Bitwise, so a port that stays at NaN is unchanged.
    fn eq(&self, other: &Self) -> bool {
        self.value.map(f64::to_bits) == other.value.map(f64::to_bits)
            && self.held.map(f64::to_bits) == other.held.map(f64::to_bits)
    }
}

/// One entity's ports as they cross to the window. Both parts are shared, so
/// sending and applying new samples copies no declaration.
#[derive(Clone)]
struct PortReplica {
    declared: Arc<PortDeclarations>,
    /// One sample per declared port; empty while the entity is not demanded.
    samples: Arc<[PortSample]>,
}

/// The replica of one simulation entity's ports.
#[derive(Component)]
struct PresentedPorts {
    replica: PortReplica,
    /// A consumer read a value since the last demand pass.
    read: AtomicBool,
}

impl PresentedPorts {
    fn ports(&self) -> &[PortContract] {
        &self.replica.declared.ports
    }

    fn sample(&self, index: usize) -> Option<f64> {
        self.read.store(true, Ordering::Relaxed);
        self.replica.samples.get(index)?.value
    }
}

fn read_replica(world: &World, entity: Entity, name: &str, side: PortDirection) -> Option<f64> {
    let ports = world.get::<PresentedPorts>(entity)?;
    let index = ports.ports().iter().position(|port| {
        port.name == name && (port.direction == side || port.direction == PortDirection::InOut)
    });
    // Reading an undeclared port still demands the entity.
    ports.sample(index.unwrap_or(usize::MAX))
}

fn read_replica_slot(world: &World, entity: Entity, slot: u64) -> Option<f64> {
    world
        .get::<PresentedPorts>(entity)?
        .sample(usize::try_from(slot).ok()?)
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
            .map_or(0, |ports| ports.replica.declared.key)
    },
    declare_ports: |world, entity, out| {
        if let Some(ports) = world.get::<PresentedPorts>(entity) {
            for (slot, port) in (0..).zip(ports.ports()) {
                out.declare(&port.name, port.direction, Some(slot));
            }
        }
    },
    metadata: |world, entity, _, _, slot| {
        world
            .get::<PresentedPorts>(entity)
            .and_then(|ports| ports.ports().get(usize::try_from(slot?).ok()?))
            .map(|port| port.metadata.clone())
            .expect("the registry asks metadata only of a declared port")
    },
    read_output: |world, entity, name| read_replica(world, entity, name, PortDirection::Out),
    read_input: |world, entity, name| read_replica(world, entity, name, PortDirection::In),
    initial_expression: None,
    read_slot: Some(read_replica_slot),
    read_input_slot: Some(read_replica_slot),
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
        // Most ports have no reader, and a load is much cheaper than a swap.
        if ports.read.load(Ordering::Relaxed) && ports.read.swap(false, Ordering::Relaxed) {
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

fn has_holds(replica: Option<&PortReplica>) -> bool {
    replica.is_some_and(|replica| replica.samples.iter().any(|sample| sample.held.is_some()))
}

fn apply_ports(entity: &mut EntityWorldMut, replica: Option<PortReplica>) {
    let id = entity.id();
    let previous = entity.get::<PresentedPorts>().map(|ports| &ports.replica);
    let declared = replica.as_ref().map(|replica| replica.declared.key);
    let redeclared = previous.map(|replica| replica.declared.key) != declared;
    if has_holds(previous) || has_holds(replica.as_ref()) {
        let next = replica.clone();
        entity.world_scope(|world| {
            let mut holds = world.get_resource_or_init::<PortHolds>();
            holds.clear_entity(id);
            let Some(next) = next else { return };
            for (port, sample) in next.declared.ports.iter().zip(&*next.samples) {
                if let Some(value) = sample.held {
                    holds.hold_program(id, port.name.clone(), value);
                }
            }
        });
    }
    match replica {
        Some(replica) => {
            // New samples keep the read flag a consumer may just have set.
            if let Some(mut ports) = entity.get_mut::<PresentedPorts>() {
                ports.replica = replica;
            } else {
                entity.insert(PresentedPorts {
                    replica,
                    read: AtomicBool::new(false),
                });
            }
        }
        None => {
            entity.remove::<PresentedPorts>();
        }
    }
    if redeclared {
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

/// What the window last received for one entity.
struct SentEntity {
    id: GlobalEntityId,
    /// The registry's port-identity key these declarations were read at.
    topology_key: u64,
    /// The owner of each declared port, which samples are read through.
    handles: Vec<PortHandle>,
    replica: PortReplica,
}

#[derive(Default)]
struct SentPorts {
    revision: Option<u64>,
    entities: HashMap<Entity, SentEntity>,
    demanded: HashSet<GlobalEntityId>,
    /// Key of the newest [`PortDeclarations`].
    last_key: u64,
}

impl SentPorts {
    /// Read the declarations that are new or changed and drop the entities that
    /// no longer have ports. Returns the entities the window must hear about.
    fn catalogue(
        &mut self,
        registry: &PortRegistry,
        world: &mut World,
    ) -> (HashSet<Entity>, Vec<(GlobalEntityId, bool)>) {
        let live: HashMap<Entity, (GlobalEntityId, u64)> = registry
            .port_entities_with_topology_keys(world)
            .into_iter()
            .filter_map(|(entity, key)| {
                Some((entity, (*world.get::<GlobalEntityId>(entity)?, key)))
            })
            .collect();
        let mut retired = Vec::new();
        self.entities.retain(|entity, sent| {
            let keep = live.get(entity).is_some_and(|(id, _)| *id == sent.id);
            if !keep {
                retired.push((sent.id, world.get_entity(*entity).is_ok()));
            }
            keep
        });
        let mut changed = HashSet::new();
        for (entity, (id, topology_key)) in live {
            let sent = self.entities.get_mut(&entity);
            if sent
                .as_ref()
                .is_some_and(|sent| sent.topology_key == topology_key)
            {
                continue;
            }
            let (handles, ports): (Vec<_>, Vec<_>) = registry
                .entity_port_contracts(world, entity)
                .into_iter()
                .unzip();
            if let Some(sent) = sent {
                sent.topology_key = topology_key;
                sent.handles = handles;
                if sent.replica.declared.ports == ports {
                    continue;
                }
                self.last_key += 1;
                sent.replica = PortReplica {
                    declared: Arc::new(PortDeclarations {
                        ports,
                        key: self.last_key,
                    }),
                    samples: Arc::from([]),
                };
            } else {
                self.last_key += 1;
                let replica = PortReplica {
                    declared: Arc::new(PortDeclarations {
                        ports,
                        key: self.last_key,
                    }),
                    samples: Arc::from([]),
                };
                self.entities.insert(
                    entity,
                    SentEntity {
                        id,
                        topology_key,
                        handles,
                        replica,
                    },
                );
            }
            changed.insert(entity);
        }
        (changed, retired)
    }
}

impl SentEntity {
    fn sample(&self, registry: &PortRegistry, world: &World, entity: Entity) -> Vec<PortSample> {
        let holds = world.get_resource::<PortHolds>();
        self.handles
            .iter()
            .zip(&self.replica.declared.ports)
            .map(|(handle, port)| PortSample {
                value: registry.read_port_for_handle(
                    world,
                    *handle,
                    entity,
                    &port.name,
                    port.direction,
                ),
                held: holds.and_then(|holds| holds.get(entity, &port.name)),
            })
            .collect()
    }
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
    let recatalogue = sent.revision != revision || identified.iter(world).next().is_some();
    sent.revision = revision;
    if let Some(demand) = demand {
        sent.demanded = demand.iter().copied().collect();
    }
    let (changed, retired) = if recatalogue {
        sent.catalogue(&registry, world)
    } else {
        default()
    };

    let mut rows: Vec<(GlobalEntityId, MirroredRow<PortReplica>)> = retired
        .into_iter()
        .map(|(id, lives)| (id, MirroredRow::removed(lives)))
        .collect();
    let SentPorts {
        entities, demanded, ..
    } = &mut *sent;
    for (entity, sent) in entities {
        // A released entity drops its samples.
        let samples = if demanded.contains(&sent.id) {
            sent.sample(&registry, world, *entity)
        } else {
            Vec::new()
        };
        if *sent.replica.samples != *samples {
            sent.replica.samples = samples.into();
        } else if !changed.contains(entity) {
            continue;
        }
        rows.push((sent.id, MirroredRow::Present(sent.replica.clone())));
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
        .resource::<lunco_core::GlobalEntityIndex>()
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
        window.init_resource::<lunco_core::GlobalEntityIndex>();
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
        window.init_resource::<lunco_core::GlobalEntityIndex>();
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

    #[test]
    fn new_samples_cross_without_redeclaring_the_ports() {
        let (end, link) = super::super::presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .insert_resource(PortRegistry::default())
            .init_resource::<PortTopologyRevision>()
            .add_systems(Update, send_mirrored_ports);
        let mut window = App::new();
        window.init_resource::<lunco_core::GlobalEntityIndex>();
        window.init_resource::<Time<Real>>();
        install_port_replicas(&mut window, Arc::clone(&link.port_demand));
        let source = simulation
            .world_mut()
            .spawn((
                GlobalEntityId::from_raw(1),
                InputPorts::with_defaults([("throttle".to_owned(), 0.25)]),
            ))
            .id();
        let replica = window.world_mut().spawn(GlobalEntityId::from_raw(1)).id();
        window.world_mut().flush();

        // Returns the number of port updates the window received.
        let step = |simulation: &mut App, window: &mut App| {
            simulation.update();
            let mut received = 0;
            while let Ok(message) = link.receiver.try_recv() {
                if let FeedMessage::Apply(apply) = message {
                    (apply.0)(window.world_mut());
                    received += 1;
                }
            }
            let world = window.world();
            let value = world
                .resource::<PortRegistry>()
                .read_input_port(world, replica, "throttle");
            window.update();
            (received, value)
        };
        let declared = |window: &App| {
            let world = window.world();
            (
                Arc::as_ptr(
                    &world
                        .get::<PresentedPorts>(replica)
                        .unwrap()
                        .replica
                        .declared,
                ),
                world.resource::<PortTopologyRevision>().0,
            )
        };
        step(&mut simulation, &mut window);
        assert_eq!(step(&mut simulation, &mut window), (1, Some(0.25)));
        let before = declared(&window);

        assert_eq!(
            step(&mut simulation, &mut window),
            (0, Some(0.25)),
            "an unchanged value is not sent"
        );
        simulation
            .world_mut()
            .get_mut::<InputPorts>(source)
            .unwrap()
            .values
            .set("throttle", f64::NAN);
        let (received, value) = step(&mut simulation, &mut window);
        assert_eq!(received, 1);
        assert!(value.unwrap().is_nan());
        assert_eq!(
            step(&mut simulation, &mut window).0,
            0,
            "a port that stays at NaN is unchanged"
        );
        assert_eq!(declared(&window), before, "samples redeclare no port");
    }
}
