//! Reactive connection binding.
//!
//! [`SimConnection`](lunco_cosim_core::SimConnection) is authored topology.  It becomes an
//! executable edge only after both named ports resolve and any asynchronous
//! endpoint lifecycle is terminal. This keeps loading order out of the fixed-step
//! master without making synchronous hardware ports pretend to be async.

use bevy::prelude::*;
use lunco_port_core::ports::PortRegistry;
use std::sync::Arc;

use lunco_cosim_core::{
    BindingRevision, BoundConnection, BrokenConnection, ConnectionBinding, CosimDiagnostics,
    SimComponent, SimConnection, SimStatus,
};

/// Runtime lifecycle of a port-owning endpoint.
#[derive(Component, Debug, Clone, PartialEq, Eq, Default)]
pub enum EndpointLifecycle {
    #[default]
    Pending,
    Ready,
    Failed(String),
}

/// Records the sealed binding epoch in which a connection received its initial
/// source sample.  The marker is runtime state, not authored topology: when a
/// scene epoch reopens, every existing edge becomes eligible for one fresh
/// handoff after the epoch settles.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct InitialSampledEpoch(u64);

/// Cheap run condition for the end-of-frame binding transaction.
pub fn binding_requested(revision: Res<BindingRevision>) -> bool {
    revision.pending()
}

/// A metadata revision can change unit compatibility without changing names.
/// Reconcile it while paused as well as before the next physical exchange.
pub fn observe_port_topology(
    topology: Res<lunco_port_core::ports::PortTopologyRevision>,
    mut revision: ResMut<BindingRevision>,
) {
    if topology.is_changed() {
        revision.request();
    }
}

/// Lifecycle observers call this after publishing a new endpoint state.
pub fn request_binding(mut revision: ResMut<BindingRevision>) {
    revision.request();
}

/// Copy the source's current sample into a target when a connection first
/// becomes live.
///
/// Binding happens in `PostUpdate`, before the first fixed-step exchange.  A
/// connection is therefore more than a topology fact at that boundary: it is
/// also the initial value handoff.  Without this transaction, a newly spawned
/// physical endpoint can expose its real velocity/attitude while a Modelica
/// sensor still sees the default value in its input map for one solver step.
/// The resulting differentiator spike is a real control input, not a harmless
/// startup transient.
///
/// A missing source sample is deliberately a no-op.  Declared output ports are
/// allowed to bind before their first sample; normal propagation will deliver
/// the first value when the producer publishes it.
fn seed_bound_inputs(world: &mut World, registry: &PortRegistry, epoch: u64) {
    let specs: Vec<_> = world
        .query::<(Entity, &SimConnection, &ConnectionBinding)>()
        .iter(world)
        .map(|(edge, spec, state)| (edge, spec.clone(), state.clone()))
        .collect();
    let mut targets = std::collections::BTreeMap::<(Entity, String), Vec<Entity>>::new();
    for (edge, spec, state) in &specs {
        if *state == ConnectionBinding::Bound {
            targets
                .entry((spec.end_element, spec.end_connector.clone()))
                .or_default()
                .push(*edge);
        }
    }
    let mut samples = Vec::new();
    for ((target, name), edges) in targets {
        if !crate::systems::propagate::peer_simulates(world, target)
            || edges.iter().all(|edge| {
                world.get::<InitialSampledEpoch>(*edge).copied() == Some(InitialSampledEpoch(epoch))
            })
        {
            continue;
        }
        if specs.iter().any(|(_, spec, state)| {
            spec.end_element == target
                && spec.end_connector == name
                && *state != ConnectionBinding::Bound
        }) {
            continue;
        }
        let names = [name.clone()].into();
        match lunco_cosim_core::initialization::connected_initial_inputs(world, target, &names) {
            Ok(Some(values)) => samples.push((target, name, edges, values)),
            Ok(None) => {}
            Err(detail) => {
                let edge = edges[0];
                let spec = world
                    .get::<SimConnection>(edge)
                    .expect("admitted edge snapshot")
                    .clone();
                reject_connection_contract(world, edge, &spec, detail, None);
                return;
            }
        }
    }
    // Resolve and validate the complete initial handoff before any target
    // changes. Port owners commit this same batch mechanism during live exchange.
    let mut buffer = lunco_port_core::ports::InputWriteBuffer::default();
    let mut sampled_edges = Vec::new();
    let result = registry.input_transaction(world, &mut buffer, |transaction| {
        for (target, name, edges, values) in samples {
            for (_, value) in values {
                transaction
                    .stage_input(target, name.as_str(), value)
                    .map_err(|error| (edges[0], value, error.to_string()))?;
            }
            sampled_edges.extend(edges);
        }
        Ok(())
    });
    if let Err((edge, value, detail)) = result {
        let spec = world
            .get::<SimConnection>(edge)
            .expect("admitted edge snapshot")
            .clone();
        reject_connection_contract(
            world,
            edge,
            &spec,
            format!("initial connection sample rejected: {detail}"),
            Some(value),
        );
        return;
    }
    for edge in sampled_edges {
        world.entity_mut(edge).insert(InitialSampledEpoch(epoch));
    }
}

/// The authored name of a connection endpoint for a diagnostic.
///
/// A projected USD prim is named by its whole path. An entity that a prim owns,
/// such as a wheel's drive port, has a short name and is placed below the path
/// of its nearest named owner. An entity with no name says so.
pub(crate) fn endpoint_name(world: &World, entity: Entity) -> String {
    let own = world.get::<Name>(entity).map_or_else(
        || format!("unnamed entity {entity}"),
        |name| name.as_str().to_owned(),
    );
    if own.starts_with('/') {
        return own;
    }
    let mut current = entity;
    while let Some(parent) = world.get::<ChildOf>(current) {
        current = parent.parent();
        if let Some(name) = world.get::<Name>(current)
            && name.starts_with('/')
        {
            return format!("{name}/{own}");
        }
    }
    own
}

/// Invalid declared contracts or initial values cannot enter a physical transaction.
/// The binding owner records the endpoint diagnostic and holds the host through
/// the same runtime-fault boundary used for unsafe force-producing topology.
pub(crate) fn reject_connection_contract(
    world: &mut World,
    edge: Entity,
    spec: &SimConnection,
    detail: String,
    dropped_value: Option<f64>,
) {
    let detail = format!(
        "connection {}.{} -> {}.{}: {detail}",
        endpoint_name(world, spec.start_element),
        spec.start_connector,
        endpoint_name(world, spec.end_element),
        spec.end_connector,
    );
    crate::failure::reject_input(
        world,
        "cosim-connection-contract-invalid",
        spec.end_element,
        Arc::from(spec.end_connector.as_str()),
        dropped_value,
        detail,
    );
    world
        .entity_mut(edge)
        .insert(ConnectionBinding::Failed)
        .remove::<BoundConnection>()
        .remove::<InitialSampledEpoch>();
}

/// Every producer, including tests and runtime-created wheel edges, enters the
/// same pending state. There is no direct active-wire construction path.
pub fn on_add_connection(
    trigger: On<Add<SimConnection>>,
    mut commands: Commands,
    mut revision: ResMut<BindingRevision>,
) {
    commands
        .entity(trigger.entity)
        .try_insert(ConnectionBinding::Pending);
    commands
        .entity(trigger.entity)
        .try_remove::<BoundConnection>()
        .try_remove::<InitialSampledEpoch>();
    revision.request();
}

/// Reconcile authored connections when a deferred backend installs or removes
/// its generic named-port surface. The owning endpoint may already have
/// published `PortSurfaceReady`, so that lifecycle marker alone cannot signal
/// this later topology transition.
pub fn on_port_surface_change(
    _trigger: On<Add<lunco_port_core::PortSurface>>,
    mut revision: ResMut<BindingRevision>,
) {
    revision.request();
}

pub fn on_remove_port_surface(
    _trigger: On<Remove<lunco_port_core::PortSurface>>,
    mut revision: ResMut<BindingRevision>,
) {
    revision.request();
}

/// Retire every connection that has lost an endpoint.
///
/// An endpoint leaves with its entity, for example a joint that `DetachJoint`
/// releases while a model drives it. Its wires carry nothing any more, so they go
/// with it: this is a change of the topology, not a broken contract. An input that
/// loses its source keeps the last value it received.
pub(crate) fn retire_orphaned_connections(world: &mut World) {
    let mut connections = world.query::<(Entity, &SimConnection)>();
    let orphaned: Vec<Entity> = connections
        .iter(world)
        .filter(|(_, wire)| {
            [wire.start_element, wire.end_element]
                .into_iter()
                .any(|end| end != Entity::PLACEHOLDER && !world.entities().contains(end))
        })
        .map(|(edge, _)| edge)
        .collect();
    for edge in orphaned {
        world.despawn(edge);
    }
}

/// Bind only after a lifecycle transition requested a new revision.  Missing
/// endpoints remain pending while the epoch is open; after sealing, an exact
/// named-port miss is terminal and recorded once here, never in propagation.
pub fn bind_connections(world: &mut World) {
    let should_bind = {
        let mut revision = world.resource_mut::<BindingRevision>();
        revision.take_request()
    };
    if !should_bind {
        return;
    }
    retire_orphaned_connections(world);
    let (sealed, epoch) = {
        let revision = world.resource::<BindingRevision>();
        (revision.sealed, revision.epoch())
    };
    let registry = world.resource::<PortRegistry>().clone();
    let mut specs: Vec<(Entity, SimConnection)> = world
        .query::<(Entity, &SimConnection)>()
        .iter(world)
        .map(|(e, spec)| (e, spec.clone()))
        .collect();
    specs.sort_by(|a, b| a.1.compare_authoritative(&b.1, world));
    for (edge, spec) in specs {
        let src = world.get::<EndpointLifecycle>(spec.start_element);
        let dst = world.get::<EndpointLifecycle>(spec.end_element);
        // Modelica status is read directly as well as through the mirrored
        // lifecycle component. The component is useful to other consumers, but
        // it is written by a deferred observer/update path; consulting the
        // authoritative solver status closes the one-frame window on first load
        // before that mirror has been installed.
        let model_status = |entity| world.get::<SimComponent>(entity).map(|m| &m.status);
        let endpoints_failed = matches!(src, Some(EndpointLifecycle::Failed(_)))
            || matches!(dst, Some(EndpointLifecycle::Failed(_)))
            || matches!(model_status(spec.start_element), Some(SimStatus::Error(_)))
            || matches!(model_status(spec.end_element), Some(SimStatus::Error(_)));
        let endpoints_pending = matches!(src, Some(EndpointLifecycle::Pending))
            || matches!(dst, Some(EndpointLifecycle::Pending))
            || matches!(model_status(spec.start_element), Some(SimStatus::Compiling))
            || matches!(model_status(spec.end_element), Some(SimStatus::Compiling));
        let surface_pending = world
            .get::<lunco_port_core::PortSurfacePending>(spec.start_element)
            .is_some()
            || world
                .get::<lunco_port_core::PortSurfacePending>(spec.end_element)
                .is_some();
        // A terminal participant failure is already an authoritative runtime
        // fact on the endpoint. Retire the edge without manufacturing a second
        // "missing port" authoring fault: the failed participant must not enter
        // the propagation fabric, and the participant's own diagnostic owns the
        // explanation. This also prevents a failed program from being mistaken
        // for an algebraic-loop participant.
        if endpoints_failed {
            world
                .entity_mut(edge)
                .insert(ConnectionBinding::Failed)
                .remove::<BoundConnection>();
            continue;
        }
        // Binding validates the declared topology, not whether a source has
        // produced a sample yet. Ordinary outputs still use their live value;
        // endpoints with an explicit declared-output contract are also valid
        // before their first sample (the environment probe is the current
        // example).
        let source_ok = if spec.start_is_input {
            registry.has_input_port(world, spec.start_element, &spec.start_connector)
        } else {
            registry.has_output_port(world, spec.start_element, &spec.start_connector)
        };
        let target_ok = registry.has_input_port(world, spec.end_element, &spec.end_connector);
        // `EndpointLifecycle` is an opt-in wait for asynchronous participants
        // (Modelica assets, deferred USD prims). It is deliberately NOT a
        // prerequisite for every port owner: a hardware `Port` is created
        // synchronously with its backing component and has no separate lifecycle
        // marker. Requiring `Ready` here turned a perfectly real actuator-bank
        // port into a terminal "missing value" fault once the scene epoch sealed.
        //
        // The port registry is the authoritative endpoint contract.  Once both
        // named sides resolve and neither endpoint has explicitly failed, bind
        // immediately; unresolved async endpoints still remain pending while the
        // epoch is open below.
        if !endpoints_failed && !endpoints_pending && !surface_pending && source_ok && target_ok {
            match spec.resolved_transform(&registry, world) {
                Ok(_) => {}
                Err(detail) => {
                    reject_connection_contract(world, edge, &spec, detail, None);
                    continue;
                }
            };
            world
                .entity_mut(edge)
                .insert((ConnectionBinding::Bound, BoundConnection));
            continue;
        }
        // A declared async participant remains pending even when the current USD
        // spawn epoch is otherwise sealed: its interface may have arrived before
        // its solver/model is terminal.  A failed participant below is the only
        // terminal async outcome; a timeout belongs to the readiness policy, not
        // a fabricated missing-port diagnostic.
        if !endpoints_failed && (endpoints_pending || surface_pending) {
            world
                .entity_mut(edge)
                .insert(ConnectionBinding::Pending)
                .remove::<BoundConnection>();
            continue;
        }
        // A synchronous endpoint with no matching port can still arrive later
        // while USD is spawning. Only turn that into a durable authoring fault
        // after the projection epoch has closed.
        if !endpoints_failed && !sealed {
            world
                .entity_mut(edge)
                .insert(ConnectionBinding::Pending)
                .remove::<BoundConnection>();
            continue;
        }
        let (entity, port) = if !target_ok {
            (spec.end_element, spec.end_connector.clone())
        } else {
            (spec.start_element, spec.start_connector.clone())
        };
        let failure = BrokenConnection {
            entity,
            global_id: world.get::<lunco_core::GlobalEntityId>(entity).copied(),
            port: Arc::from(port.as_str()),
            has_port_surface: !registry.entity_port_owners(world, entity).is_empty(),
            dropped_value: None,
            failure: Some(if !target_ok {
                format!(
                    "connection target input `{}` is not declared",
                    spec.end_connector
                )
            } else {
                let source_direction = if spec.start_is_input {
                    "readable input"
                } else {
                    "output"
                };
                format!(
                    "connection source `{}` has no matching {source_direction} contract",
                    spec.start_connector
                )
            }),
        };
        let inserted = world
            .resource_mut::<CosimDiagnostics>()
            .record_fault(failure);
        if inserted {
            let authored_edge = world
                .get::<Name>(edge)
                .map(Name::as_str)
                .unwrap_or("runtime-created connection");
            warn!(
                "[cosim] connection binding failed: {authored_edge}; endpoint {:?} has no required port '{}'",
                entity, port,
            );
        }
        world
            .entity_mut(edge)
            .insert(ConnectionBinding::Failed)
            .remove::<BoundConnection>();
    }
    seed_bound_inputs(world, &registry, epoch);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use lunco_port_core::InputPorts;

    fn world_with_ports(target_port: &str) -> (World, Entity, Entity) {
        let mut world = World::new();
        world.init_resource::<PortRegistry>();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        world.init_resource::<BindingRevision>();
        world.init_resource::<CosimDiagnostics>();
        let source = world
            .spawn((InputPorts::new(&["source"]), EndpointLifecycle::Ready))
            .id();
        let target = world
            .spawn((InputPorts::new(&[target_port]), EndpointLifecycle::Ready))
            .id();
        (world, source, target)
    }

    #[test]
    fn pending_connection_binds_only_after_both_endpoints_are_ready() {
        let (mut world, source, target) = world_with_ports("target");
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();
        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();
        assert!(world.get::<BoundConnection>(edge).is_some());
    }

    #[test]
    fn terminal_port_miss_faults_once_at_binding_not_propagation() {
        let (mut world, source, target) = world_with_ports("other");
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();
        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();
        assert_eq!(
            world.get::<ConnectionBinding>(edge),
            Some(&ConnectionBinding::Failed)
        );
        assert_eq!(world.resource::<CosimDiagnostics>().fault_count(), 1);
        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();
        assert_eq!(world.resource::<CosimDiagnostics>().fault_count(), 1);
    }

    #[test]
    fn synchronous_hardware_port_binds_without_lifecycle_marker() {
        let mut world = World::new();
        world.init_resource::<PortRegistry>();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        world.init_resource::<BindingRevision>();
        world.init_resource::<CosimDiagnostics>();
        {
            let mut registry = world.resource_mut::<PortRegistry>();
            crate::ports::register_builtin_port_backends(&mut registry);
        }
        let source = world.spawn(lunco_port_core::Port { value: 0.75 }).id();
        let target = world.spawn(lunco_port_core::Port { value: 0.0 }).id();
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: lunco_port_core::PORT_NAME.into(),
                start_is_input: false,
                end_element: target,
                end_connector: lunco_port_core::PORT_NAME.into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();

        assert!(world.get::<BoundConnection>(edge).is_some());
        assert!(world.resource::<CosimDiagnostics>().faults.is_empty());
        assert_eq!(
            world.get::<lunco_port_core::Port>(target).unwrap().value,
            0.75
        );
    }

    #[test]
    fn declared_output_binds_before_its_first_sample() {
        use lunco_cosim_core::{DeclaredOutputPorts, SimComponent};

        let mut world = World::new();
        world.init_resource::<PortRegistry>();
        world.init_resource::<BindingRevision>();
        world.init_resource::<CosimDiagnostics>();
        {
            let mut registry = world.resource_mut::<PortRegistry>();
            crate::ports::register_builtin_port_backends(&mut registry);
        }
        let source = world
            .spawn((
                SimComponent::default(),
                DeclaredOutputPorts::new(["spacecraft_a_mount_x".to_owned()].into_iter().collect()),
                EndpointLifecycle::Ready,
            ))
            .id();
        let target = world
            .spawn((
                InputPorts::new(&["target_mount_x"]),
                EndpointLifecycle::Ready,
            ))
            .id();
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "spacecraft_a_mount_x".into(),
                end_element: target,
                end_connector: "target_mount_x".into(),
                ..default()
            })
            .id();

        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();

        assert!(world.get::<BoundConnection>(edge).is_some());
        assert!(world.resource::<CosimDiagnostics>().faults.is_empty());
        assert_eq!(
            world.resource::<PortRegistry>().read_output_port(
                &world,
                source,
                "spacecraft_a_mount_x"
            ),
            None
        );
    }

    #[test]
    fn newly_bound_connection_seeds_live_source_with_affine_transform() {
        let (mut world, source, target) = world_with_ports("target");
        world
            .get_mut::<InputPorts>(source)
            .expect("source input surface")
            .values
            .insert("source".into(), 3.5);
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                scale: 2.0,
                offset: -1.0,
            })
            .id();

        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();

        assert!(world.get::<BoundConnection>(edge).is_some());
        assert_eq!(
            world
                .resource::<PortRegistry>()
                .read_input_port(&world, target, "target"),
            Some(6.0)
        );
    }

    #[test]
    fn binding_samples_live_source_and_resamples_when_epoch_seals() {
        let (mut world, source, target) = world_with_ports("target");
        world
            .get_mut::<InputPorts>(source)
            .expect("source input surface")
            .values
            .insert("source".into(), 1.0);
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                ..default()
            })
            .id();

        // Topology may resolve while the USD projection epoch is still open.
        world.resource_mut::<BindingRevision>().request();
        world.run_system_once(bind_connections).unwrap();
        assert!(world.get::<BoundConnection>(edge).is_some());
        assert_eq!(
            world
                .resource::<PortRegistry>()
                .read_input_port(&world, target, "target"),
            Some(1.0)
        );

        // The physical projector has now published the finalized source state.
        world
            .get_mut::<InputPorts>(source)
            .expect("source input surface")
            .values
            .insert("source".into(), 7.0);
        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();

        assert_eq!(
            world
                .resource::<PortRegistry>()
                .read_input_port(&world, target, "target"),
            Some(7.0)
        );
        assert_eq!(
            world.get::<InitialSampledEpoch>(edge),
            Some(&InitialSampledEpoch(1))
        );
    }

    #[test]
    fn an_already_bound_connection_is_not_reseeded_on_unrelated_revision() {
        let (mut world, source, target) = world_with_ports("target");
        world
            .get_mut::<InputPorts>(source)
            .expect("source input surface")
            .values
            .insert("source".into(), 2.0);
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                ..default()
            })
            .id();

        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();
        let registry = world.resource::<PortRegistry>().clone();
        assert!(
            registry
                .write_port(&mut world, target, "target", 9.0)
                .is_ok()
        );

        world
            .get_mut::<InputPorts>(source)
            .expect("source input surface")
            .values
            .insert("source".into(), 4.0);
        world.resource_mut::<BindingRevision>().request();
        world.run_system_once(bind_connections).unwrap();

        assert!(world.get::<BoundConnection>(edge).is_some());
        assert_eq!(
            world
                .resource::<PortRegistry>()
                .read_input_port(&world, target, "target"),
            Some(9.0)
        );
    }

    #[test]
    fn async_endpoint_waits_for_terminal_lifecycle_even_when_port_is_declared() {
        let (mut world, source, target) = world_with_ports("target");
        world.entity_mut(source).insert(EndpointLifecycle::Pending);
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();
        assert!(world.get::<BoundConnection>(edge).is_none());
        assert!(world.resource::<CosimDiagnostics>().faults.is_empty());

        world.entity_mut(source).insert(EndpointLifecycle::Ready);
        world.resource_mut::<BindingRevision>().request();
        world.run_system_once(bind_connections).unwrap();
        assert!(world.get::<BoundConnection>(edge).is_some());

        world.entity_mut(source).insert(EndpointLifecycle::Pending);
        world.resource_mut::<BindingRevision>().request();
        world.run_system_once(bind_connections).unwrap();
        assert!(world.get::<BoundConnection>(edge).is_none());
        assert_eq!(
            world.get::<ConnectionBinding>(edge),
            Some(&ConnectionBinding::Pending)
        );
    }

    #[test]
    fn deferred_scene_surface_stays_pending_across_a_sealed_epoch() {
        let (mut world, source, target) = world_with_ports("target");
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        world
            .entity_mut(target)
            .insert(lunco_port_core::PortSurfacePending);
        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();

        assert_eq!(
            world.get::<ConnectionBinding>(edge),
            Some(&ConnectionBinding::Pending)
        );
        assert!(world.resource::<CosimDiagnostics>().faults.is_empty());

        world
            .entity_mut(target)
            .remove::<lunco_port_core::PortSurfacePending>();
        world.resource_mut::<BindingRevision>().request();
        world.run_system_once(bind_connections).unwrap();
        assert!(world.get::<BoundConnection>(edge).is_some());
    }

    #[test]
    fn a_connection_goes_with_either_of_its_endpoints() {
        for removed in 0..2 {
            let (mut world, source, target) = world_with_ports("target");
            let wire = |start_element, end_element| SimConnection {
                start_element,
                start_connector: "source".into(),
                start_is_input: true,
                end_element,
                end_connector: "target".into(),
                scale: 1.0,
                offset: 0.0,
            };
            let edge = world.spawn(wire(source, target)).id();
            let other_target = world
                .spawn((InputPorts::new(&["target"]), EndpointLifecycle::Ready))
                .id();
            let other_source = world
                .spawn((InputPorts::new(&["source"]), EndpointLifecycle::Ready))
                .id();
            let kept = world.spawn(wire(other_source, other_target)).id();
            world.resource_mut::<BindingRevision>().seal_epoch();
            world.run_system_once(bind_connections).unwrap();
            assert!(world.get::<BoundConnection>(edge).is_some());

            world.despawn([source, target][removed]);
            world.resource_mut::<BindingRevision>().request();
            world.run_system_once(bind_connections).unwrap();

            assert!(!world.entities().contains(edge));
            assert!(world.get::<BoundConnection>(kept).is_some());
            assert!(world.resource::<CosimDiagnostics>().faults.is_empty());
        }
    }

    #[test]
    fn failed_endpoint_retires_edge_without_secondary_port_fault() {
        let (mut world, source, target) = world_with_ports("target");
        world.entity_mut(source).insert(SimComponent {
            status: SimStatus::Error("Python runtime unavailable".into()),
            ..default()
        });
        let edge = world
            .spawn(SimConnection {
                start_element: source,
                start_connector: "source".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        world.resource_mut::<BindingRevision>().seal_epoch();
        world.run_system_once(bind_connections).unwrap();

        assert_eq!(
            world.get::<ConnectionBinding>(edge),
            Some(&ConnectionBinding::Failed)
        );
        assert!(world.get::<BoundConnection>(edge).is_none());
        assert!(world.resource::<CosimDiagnostics>().faults.is_empty());
    }
}
