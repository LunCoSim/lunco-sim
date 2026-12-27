//! Ordered control actions at the co-simulation input owner.

use super::*;
use lunco_command_contracts::SessionId;
use lunco_core_session::{InputFrame, PortControlAction, PortControlCommitted};

/// The entity of every stable identity; `None` for one that several entities carry.
#[derive(Resource, Default)]
pub(super) struct ControlTargetIdentities {
    valid: bool,
    identities: std::collections::HashMap<GlobalEntityId, Option<Entity>>,
}
impl lunco_core::SceneResource for ControlTargetIdentities {}

pub(super) fn invalidate_control_targets<E: bevy::ecs::event::EventPattern>(
    _trigger: On<E>,
    mut cache: ResMut<ControlTargetIdentities>,
) {
    cache.valid = false;
}

fn stable_target_id(
    world: &mut World,
    target: Entity,
    operation: &str,
) -> Result<GlobalEntityId, String> {
    world.resource_scope(|world, mut cache: Mut<ControlTargetIdentities>| {
        if !cache.valid {
            cache.identities.clear();
            for entity in world.iter_entities() {
                if let Some(&gid) = entity.get::<GlobalEntityId>() {
                    cache
                        .identities
                        .entry(gid)
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some(entity.id()));
                }
            }
            cache.valid = true;
        }
        let gid = world
            .get::<GlobalEntityId>(target)
            .copied()
            .filter(|gid| gid.get() != 0)
            .ok_or_else(|| format!("{operation} requires a stable nonzero target identity"))?;
        if cache.identities.get(&gid) != Some(&Some(target)) {
            return Err(format!(
                "{operation} target identity {gid} does not resolve uniquely"
            ));
        }
        Ok(gid)
    })
}

enum PreparedControlAction {
    Writes(Vec<lunco_port_core::ports::PreparedPortWrite>),
    ReleasePort(String),
    ReleaseControl,
}

fn prepare_action(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    target: Entity,
    action: &PortControlAction,
) -> Result<PreparedControlAction, String> {
    match action {
        PortControlAction::Writes(writes) => {
            super::validate_port_input_target_state(world, target)
                .map_err(|(message, _)| message)?;
            super::validate_port_input_writes(world, registry, target, writes)
                .map(PreparedControlAction::Writes)
        }
        PortControlAction::ReleasePort(name) => {
            stable_target_id(world, target, "ReleasePort")?;
            if name.trim().is_empty() {
                return Err("ReleasePort input name must not be empty".into());
            }
            Ok(PreparedControlAction::ReleasePort(name.clone()))
        }
        PortControlAction::ReleaseControl => {
            stable_target_id(world, target, "ReleaseControl")?;
            Ok(PreparedControlAction::ReleaseControl)
        }
    }
}

fn commit_action(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    target: Entity,
    action: PreparedControlAction,
    program: bool,
) -> Result<(), String> {
    match action {
        PreparedControlAction::Writes(writes) => {
            super::apply_validated_port_input_writes(world, registry, writes, program)
                .map_err(|(message, _)| message)
        }
        PreparedControlAction::ReleasePort(name) => {
            world.resource_mut::<PortHolds>().release(target, &name);
            Ok(())
        }
        PreparedControlAction::ReleaseControl => {
            world.resource_mut::<PortHolds>().clear_entity(target);
            Ok(())
        }
    }
}

/// The session of this client, which must control `gid`: the host confirms a
/// request for control, so a client does not have it in the moment it asks.
pub(super) fn require_local_control(
    world: &World,
    gid: GlobalEntityId,
) -> Result<SessionId, String> {
    let session = world
        .get_resource::<lunco_core_session::LocalSession>()
        .ok_or("client control requires its session owner")?
        .0;
    if world
        .get_resource::<lunco_core_session::SessionRegistry>()
        .is_some_and(|sessions| sessions.owns(session, gid.get()))
    {
        Ok(session)
    } else {
        Err(format!(
            "this session does not control {gid}: the host has not confirmed it"
        ))
    }
}

/// Apply an admitted local action. Prediction and the wire observe only its
/// successfully committed receipt; requested input cannot advance their logs.
pub(super) fn commit_local_action(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    target: Entity,
    action: PortControlAction,
    seq: u32,
    tick: u64,
    program: bool,
) -> Result<(), String> {
    let predicted = !program
        && world.get_resource::<lunco_core_session::NetworkRole>()
            == Some(&lunco_core_session::NetworkRole::Client)
        && world
            .get::<lunco_embodiment_core::roles::LocalEmbodiment>(target)
            .is_none();
    let prepared_action = prepare_action(world, registry, target, &action)?;
    let prepared_frame = if predicted {
        let gid = stable_target_id(world, target, "client control frame")?;
        let producer = require_local_control(world, gid)?;
        let log = world
            .get_resource::<lunco_core_session::OwnedInputLog>()
            .ok_or("client control frame requires its input log")?;
        let entry = log.0.get(&gid.get());
        let previous = entry.map_or(0, |entry| entry.next_seq);
        let seq = if seq == 0 {
            entry
                .map_or(0, |entry| entry.next_seq)
                .checked_add(1)
                .filter(|seq| *seq != u32::MAX)
                .ok_or("client control sequence exhausted")?
        } else {
            seq
        };
        if seq <= previous {
            return Err("client control sequence must increase".into());
        }
        lunco_core_session::admit_input_sequence(previous, seq)?;
        let tick = if tick == 0 {
            world
                .get_resource::<lunco_core_runtime::SimTick>()
                .ok_or("client control frame requires SimTick")?
                .0
        } else {
            tick
        };
        Some((gid.get(), producer, seq, tick))
    } else {
        None
    };
    commit_action(world, registry, target, prepared_action, program)?;
    if let Some((gid, producer, seq, tick)) = prepared_frame {
        let frame = InputFrame {
            seq,
            tick,
            producer,
            action,
            control_levels: world.resource::<PortHolds>().control_levels(target),
        };
        let mut log = world.resource_mut::<lunco_core_session::OwnedInputLog>();
        let entry = log.0.entry(gid).or_default();
        entry.next_seq = entry.next_seq.max(seq);
        if matches!(&frame.action, PortControlAction::Writes(writes) if writes.iter().any(|(_, value)| value.abs() > lunco_core_session::PREDICTION_INPUT_ACTIVITY_EPS))
        {
            entry.last_active_tick = tick;
        }
        entry.frames.push_back(frame.clone());
        while entry.frames.len() > lunco_core_session::MAX_PREDICTED_INPUT_FRAMES {
            entry.frames.pop_front();
        }
        drop(log);
        world.trigger(PortControlCommitted { target, frame });
    }
    Ok(())
}

/// Buffer an authenticated network action without changing endpoint values or
/// holds. The per-vessel consumer commits the earliest action at a fixed tick.
pub(super) fn buffer_network_action(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    target: Entity,
    action: PortControlAction,
    seq: u32,
    tick: u64,
    producer: SessionId,
) -> Result<(), String> {
    let gid = stable_target_id(world, target, "network control frame")?;
    if !world
        .resource::<lunco_core_session::SessionRegistry>()
        .owns(producer, gid.get())
    {
        return Err("network control frame is not owned by its authenticated producer".into());
    }
    match &action {
        PortControlAction::Writes(writes) => {
            super::validate_port_input_writes(world, registry, target, writes)?;
        }
        PortControlAction::ReleasePort(name) if name.trim().is_empty() => {
            return Err("ReleasePort input name must not be empty".into());
        }
        _ => {}
    }
    world
        .resource_mut::<lunco_core_session::BufferedClientInputs>()
        .push(
            gid.get(),
            InputFrame {
                seq,
                tick,
                producer,
                action,
                control_levels: Vec::new(),
            },
        )
}

/// Commit exactly one authenticated network action through the same atomic
/// backend/hold owner used by local control commands. A committed action
/// enters the session-input capture; a refused one does not.
pub fn apply_network_control_frame(
    world: &mut World,
    target: Entity,
    frame: &InputFrame,
) -> Result<(), String> {
    let gid = stable_target_id(world, target, "network control frame")?;
    if !world
        .resource::<lunco_core_session::SessionRegistry>()
        .owns(frame.producer, gid.get())
    {
        return Err("network input producer no longer controls this endpoint".into());
    }
    let registry = world
        .resource::<lunco_port_core::ports::PortRegistry>()
        .clone();
    let prepared = prepare_action(world, &registry, target, &frame.action)?;
    commit_action(world, &registry, target, prepared, false)?;
    capture_network_action(world, gid, frame);
    Ok(())
}

/// Append one committed network action to a recording session-input capture,
/// at the fixed tick that consumed it and in the order every producer of that
/// tick shares. Its sequence in the producer's stream is its correlation id.
fn capture_network_action(world: &mut World, target: GlobalEntityId, frame: &InputFrame) {
    use lunco_core_session::{SessionInputPayload, SessionInputProducer, SessionInputRecord};
    if !world
        .get_resource::<lunco_core_session::SessionInputStream>()
        .is_some_and(lunco_core_session::SessionInputStream::is_recording)
    {
        return;
    }
    let correlation_id = u64::from(frame.seq);
    let payload = match &frame.action {
        PortControlAction::Writes(writes) => SessionInputPayload::PortInputWrites {
            writes: writes.clone(),
            correlation_id,
        },
        PortControlAction::ReleasePort(name) => SessionInputPayload::PortInputRelease {
            name: name.clone(),
            correlation_id,
        },
        PortControlAction::ReleaseControl => {
            SessionInputPayload::ControlInputRelease { correlation_id }
        }
    };
    let record = (|| {
        let scene_generation = world
            .get_resource::<lunco_core::SceneTransitionCoordinator>()
            .and_then(lunco_core::SceneTransitionCoordinator::completed_generation)
            .ok_or("a committed network action has no committed scene generation")?;
        let effective_tick = world
            .get_resource::<lunco_core_runtime::SimTick>()
            .ok_or("a committed network action has no SimTick")?
            .0;
        let order = world
            .get_resource_mut::<lunco_control_core::SimulationInputOrderAllocator>()
            .ok_or("a committed network action has no shared input-order allocator")?
            .assign_order(scene_generation, effective_tick)?;
        Ok::<_, String>(SessionInputRecord {
            producer: SessionInputProducer::Network {
                session_id: frame.producer,
            },
            target,
            scene_generation,
            effective_tick,
            sequence: order.sequence,
            payload,
        })
    })();
    let appended = record.and_then(|record| {
        world
            .resource_mut::<lunco_core_session::SessionInputStream>()
            .append(record)
    });
    if let Err(message) = appended {
        super::fail_session_input_capture(world, message.clone());
        world.trigger(lunco_core::RuntimeError {
            name: "session-input-recording".to_owned(),
            message,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledged_control_frames_keep_their_sequence_fence() {
        let mut world = World::new();
        world.init_resource::<PortHolds>();
        world.init_resource::<CosimDiagnostics>();
        world.init_resource::<ControlTargetIdentities>();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        world.init_resource::<lunco_core_session::OwnedInputLog>();
        world.init_resource::<lunco_core_session::SessionRegistry>();
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        world.insert_resource(lunco_core_session::LocalSession(SessionId(7)));
        world.insert_resource(lunco_core_runtime::SimTick(10));
        let target = world
            .spawn((
                GlobalEntityId::from_raw(20),
                lunco_port_core::InputPorts::new(&["throttle"]),
            ))
            .id();
        world
            .resource_mut::<lunco_core_session::SessionRegistry>()
            .claim(SessionId(7), 20)
            .unwrap();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        world.insert_resource(registry.clone());
        commit_local_action(
            &mut world,
            &registry,
            target,
            PortControlAction::Writes(vec![("throttle".into(), 0.25)]),
            0,
            0,
            false,
        )
        .unwrap();
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .get_mut(&20)
            .unwrap()
            .frames
            .clear();
        let holds = world.resource::<PortHolds>().snapshot();
        for action in [
            PortControlAction::Writes(vec![("throttle".into(), 0.9)]),
            PortControlAction::ReleasePort("throttle".into()),
            PortControlAction::ReleaseControl,
        ] {
            let error = commit_local_action(&mut world, &registry, target, action, 1, 0, false)
                .unwrap_err();
            assert!(error.contains("sequence must increase"), "{error}");
            assert_eq!(world.resource::<PortHolds>().snapshot(), holds);
            assert_eq!(
                world
                    .get::<lunco_port_core::InputPorts>(target)
                    .unwrap()
                    .cmd("throttle"),
                0.25
            );
            let log = &world.resource::<lunco_core_session::OwnedInputLog>().0[&20];
            assert!(log.frames.is_empty());
            assert_eq!(log.next_seq, 1);
        }
        commit_local_action(
            &mut world,
            &registry,
            target,
            PortControlAction::Writes(vec![("throttle".into(), 0.5)]),
            0,
            0,
            false,
        )
        .unwrap();
        let log = &world.resource::<lunco_core_session::OwnedInputLog>().0[&20];
        assert_eq!(log.next_seq, 2);
        assert_eq!(log.frames.len(), 1);
        assert_eq!(log.frames[0].seq, 2);
        assert_eq!(
            world
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("throttle"),
            0.5
        );
    }

    #[test]
    fn committed_control_frames_restore_partial_inputs_and_release_atomically() {
        let mut world = World::new();
        world.init_resource::<PortHolds>();
        world.init_resource::<CosimDiagnostics>();
        world.init_resource::<ControlTargetIdentities>();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        world.init_resource::<lunco_core_session::OwnedInputLog>();
        world.init_resource::<lunco_core_session::SessionRegistry>();
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        world.insert_resource(lunco_core_session::LocalSession(SessionId(7)));
        world.insert_resource(lunco_core_runtime::SimTick(10));
        let target = world
            .spawn((
                GlobalEntityId::from_raw(20),
                lunco_port_core::InputPorts::new(&["throttle", "steer"]),
                avian3d::prelude::RigidBody::Kinematic,
                avian3d::prelude::Position(bevy::math::DVec3::new(1.0, 2.0, 3.0)),
                avian3d::prelude::LinearVelocity(Vec3::new(4.0, 5.0, 6.0)),
            ))
            .id();
        world
            .resource_mut::<lunco_core_session::SessionRegistry>()
            .claim(SessionId(7), 20)
            .unwrap();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        world.insert_resource(registry.clone());
        commit_local_action(
            &mut world,
            &registry,
            target,
            PortControlAction::Writes(vec![("throttle".into(), 0.25)]),
            0,
            0,
            false,
        )
        .unwrap();
        commit_local_action(
            &mut world,
            &registry,
            target,
            PortControlAction::Writes(vec![("steer".into(), 0.5)]),
            0,
            0,
            false,
        )
        .unwrap();
        assert!(
            commit_local_action(
                &mut world,
                &registry,
                target,
                PortControlAction::Writes(vec![("throttle".into(), 0.9), ("missing".into(), 1.0)]),
                0,
                0,
                false
            )
            .is_err()
        );
        assert_eq!(
            world.resource::<lunco_core_session::OwnedInputLog>().0[&20]
                .frames
                .len(),
            2
        );
        assert_eq!(
            world
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("throttle"),
            0.25
        );
        commit_local_action(
            &mut world,
            &registry,
            target,
            PortControlAction::ReleasePort("throttle".into()),
            0,
            0,
            false,
        )
        .unwrap();
        let frames = world.resource::<lunco_core_session::OwnedInputLog>().0[&20]
            .frames
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            frames.iter().map(|frame| frame.seq).collect::<Vec<_>>(),
            [1, 2, 3]
        );
    }
}
