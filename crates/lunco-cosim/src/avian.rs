//! Avian rigid bodies exposed as co-simulation ports (the **body** half of the
//! avian backend; [`crate::joint`] is the joint half).
//!
//! Avian's components are foreign types we don't own, so they are exposed
//! through a declarative port spec ([`crate::ports::AvianGroup`]) rather than a
//! mirror component per kind. A rigid body publishes its full kinematic state —
//! position, linear velocity, attitude (`quat_*` + `yaw`/`pitch`/`roll`), and
//! body rates (`angvel_*`) — as read-only outputs, and accepts world/body-frame
//! forces and torques as inputs. Authored kinematic bodies additionally accept
//! position inputs; dynamic bodies never do. All address avian's own `Position` /
//! `Rotation` / `LinearVelocity` / `AngularVelocity` / `Forces` directly, with
//! no `HashMap` mirror and no per-tick sync system to keep a copy in step.
//!
//! Force inputs are an **additive sink**: the wire write lands in
//! [`PendingForces`] (the propagation master has already summed all wires into
//! that one value), and the single generic [`apply_pending_forces`] system
//! applies it through avian's query-shaped `Forces` API and clears it each tick.
//! Physics-owned acceleration measurements are exposed read-only through the
//! same adapter; this module does not maintain a second derivative history.

use avian3d::prelude::{
    AngularDamping, AngularInertia, AngularVelocity, CenterOfMass, Collider,
    ColliderMassProperties, ColliderOf, ComputedAngularInertia, ComputedCenterOfMass, ComputedMass,
    Forces, JointDisabled, LinearDamping, LinearVelocity, Mass, NoAutoAngularInertia,
    NoAutoCenterOfMass, NoAutoMass, Physics, Position, RevoluteJoint, RigidBody, RigidBodyDisabled,
    Rotation, Sleeping,
};
use bevy::math::DVec3;
use bevy::prelude::*;
use std::hash::{Hash, Hasher};

use crate::ports::{AvianGroup, AvianPort, AvianPortContract};
use lunco_cosim_core::{ForceActuator, TorqueActuator};
use lunco_physics::PhysicsWheelContact;
use lunco_physics::joint::{JointTorqueActuator, revolute_hinge_axis_world};
use lunco_physics::kinematics::SolvedBodyAcceleration;
use lunco_port_core::ports::{PortDirection, PortTopologyRevision, PortTopologyState};

/// Per-entity force accumulator written by `force_*` input ports and drained
/// into avian each physics tick by [`apply_pending_forces`].
///
/// Replaces the old `AvianSim.inputs` mirror map. A wire to `force_y` sets `f.y`
/// (already summed across wires by the propagation master); next tick the
/// summed value is rewritten. Inserted lazily on the first force write, so a
/// body that is never force-driven never carries it.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct PendingForces {
    /// World-space linear force (N) to apply this tick.
    pub f: DVec3,
    /// Body-frame linear force (N): rotated into world by avian's
    /// `apply_local_force` at apply time. Use for thrust that follows the
    /// vehicle's attitude (gimbaled engine, RCS, body-fixed thruster).
    pub f_local: DVec3,
    /// World-space torque (N·m) to apply this tick (e.g. reaction wheel,
    /// thrust-vector moment expressed in world frame).
    pub torque: DVec3,
}

/// Apply solved joint torque as equal and opposite body torques.
///
/// The Modelica/network solver determines the scalar.  This system performs
/// only the mechanical boundary projection; it does not derive torque from a
/// command, speed, battery state, motor name, or fixed torque-speed curve.
/// All couplings validate their unique authored physical order keys before
/// any feedback, brake state, or shared-body torque changes.
/// The bodies this peer's solver integrates, and so the only ones that take a
/// locally derived force. A host or a standalone process integrates every body.
/// A client integrates the bodies it simulates by the rule of
/// [`crate::systems::propagate::peer_simulates`]; every other body there is a
/// rendered proxy of the host's solver. A vehicle link follows its vehicle: an
/// unreplicated wheel of a proxy vehicle is placed from its chassis, so a link
/// is integrated only while its vehicle is owned.
#[derive(bevy::ecs::system::SystemParam)]
pub struct LocallySimulatedBodies<'w, 's> {
    role: Option<Res<'w, lunco_core_session::NetworkRole>>,
    markers: Query<
        'w,
        's,
        (
            Has<lunco_core_session::OwnedLocally>,
            Has<lunco_core_session::PredictedDynamic>,
            Has<lunco_core_session::NetReplicate>,
            Has<lunco_core_session::ArticulatedLink>,
        ),
    >,
}

impl LocallySimulatedBodies<'_, '_> {
    fn contains(&self, body: Entity) -> bool {
        if !matches!(
            self.role.as_deref(),
            Some(lunco_core_session::NetworkRole::Client)
        ) {
            return true;
        }
        self.markers
            .get(body)
            .is_ok_and(|(owned, predicted, replicated, link)| {
                crate::systems::propagate::client_simulates(owned, predicted, replicated)
                    && (owned || !link)
            })
    }
}

pub fn apply_joint_torque_actuators(
    mut physics_time: ResMut<Time<Physics>>,
    virtual_time: Res<Time<Virtual>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut q_actuators: Query<
        (
            Entity,
            &JointTorqueActuator,
            Option<&mut RevoluteJoint>,
            &avian3d::prelude::JointForces,
            Has<JointDisabled>,
            Option<&lunco_physics::PhysicsOrderKey>,
        ),
        Without<lunco_physics::PhysicsObjectPaused>,
    >,
    mut q_ports: ParamSet<(
        Query<&lunco_port_core::Port>,
        Query<&mut lunco_port_core::Port>,
    )>,
    q_contracts: Query<&lunco_port_core::ScalarPortContracts>,
    q_sleeping: Query<(), With<Sleeping>>,
    q_inputs: Query<&lunco_port_core::InputPorts>,
    mut published_axle_speeds: Local<std::collections::HashMap<Entity, PublishedAxleSpeeds>>,
    mut bodies: ParamSet<(
        Query<(
            &Rotation,
            &AngularVelocity,
            &RigidBody,
            Has<RigidBodyDisabled>,
        )>,
        Query<Forces, lunco_physics::Integrable>,
        Query<lunco_physics::AvianForceState, lunco_physics::Integrable>,
    )>,
    mut commands: Commands,
    mut pending: Local<Vec<lunco_physics::BodyForce>>,
    mut admission: Local<lunco_physics::ForceBatchScratch>,
    q_names: Query<&Name>,
    locally_simulated: LocallySimulatedBodies,
) {
    if !lunco_physics::physics_is_live_state(&physics_time, &virtual_time, faults.as_deref()) {
        return;
    }

    let ordered = lunco_physics::ordered_physics_entities(
        q_actuators
            .iter()
            .map(|(entity, _, _, _, _, key)| (entity, key)),
        "joint effort application",
    );
    let ordered = match ordered {
        Ok(ordered) => ordered,
        Err(invalid) => {
            lunco_physics::report_invalid_physics_order(
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                Some(&mut physics_time),
                "cosim-joint-effort-order-invalid",
                &invalid,
            );
            return;
        }
    };

    pending.clear();
    published_axle_speeds.retain(|entity, _| q_actuators.contains(*entity));
    for entity in ordered {
        let (entity, actuator, joint, joint_forces, disabled, _) = q_actuators
            .get_mut(entity)
            .expect("ordered joint effort entity remains live during this system");
        if joint.as_deref().is_some_and(|joint| {
            !(locally_simulated.contains(joint.body1) || locally_simulated.contains(joint.body2))
        }) {
            continue;
        }
        let torque_contracts = q_contracts.get(actuator.torque_endpoint()).ok();
        let speed_contracts = q_contracts.get(actuator.speed_endpoint()).ok();
        if let Err(detail) = validate_joint_effort_contract(
            actuator,
            joint.as_deref(),
            disabled,
            torque_contracts,
            speed_contracts,
            [actuator.bearing_heat_port, actuator.brake_heat_port]
                .map(|endpoint| endpoint.and_then(|entity| q_contracts.get(entity).ok())),
        )
        .and_then(|_| {
            validate_local_brake_contract(
                actuator,
                actuator
                    .brake_input
                    .and_then(|endpoint| q_contracts.get(endpoint).ok()),
            )
        }) {
            reject_joint_torque_coupling(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                &detail,
            );
            return;
        }
        let mut joint = joint.expect("validated revolute joint");
        let torque_contracts = torque_contracts.expect("validated endpoint contracts");
        let speed_contracts = speed_contracts.expect("validated endpoint contracts");
        let torque = {
            let q_read_ports = q_ports.p0();
            let Ok(port) = q_read_ports.get(actuator.torque_endpoint()) else {
                reject_joint_torque_coupling(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    "external effort has no admitted torque endpoint",
                );
                return;
            };
            port.value
        };
        let torque_validation = torque_contracts
            .get(lunco_port_core::PORT_NAME)
            .expect("validated torque contract")
            .metadata(PortDirection::In, "joint effort", "external effort owner")
            .validate(torque);
        if let Err(detail) = torque_validation {
            reject_joint_torque_coupling(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                &detail,
            );
            return;
        }
        let (axis, coordinate_speed, dynamic) = {
            let q_bodies = bodies.p0();
            let Ok(
                [
                    (body1_rotation, body1_omega, mode1, disabled1),
                    (_, body2_omega, mode2, disabled2),
                ],
            ) = q_bodies.get_many([joint.body1, joint.body2])
            else {
                reject_joint_torque_coupling(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    "external effort requires both admitted body motion states",
                );
                return;
            };
            if disabled1 || disabled2 || !(mode1.is_dynamic() || mode2.is_dynamic()) {
                reject_joint_torque_coupling(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    "external effort requires enabled rigid bodies with at least one dynamic state owner",
                );
                return;
            }
            let Some(axis) = revolute_hinge_axis_world(&joint, body1_rotation.0.as_dquat()) else {
                reject_joint_torque_coupling(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    "external effort joint coordinate frame is invalid",
                );
                return;
            };
            let dynamic = [mode1.is_dynamic(), mode2.is_dynamic()];
            // Avian keeps the last velocity of a sleeping body. The axle is at
            // rest, so a motor model must not see that residue as shaft speed.
            let asleep = [joint.body1, joint.body2]
                .into_iter()
                .zip(dynamic)
                .all(|(body, dynamic)| !dynamic || q_sleeping.contains(body));
            let coordinate_speed = if asleep {
                0.0
            } else {
                (body2_omega.0.as_dvec3() - body1_omega.0.as_dvec3()).dot(axis)
                    * actuator.coordinate_sign()
            };
            (axis, coordinate_speed, dynamic)
        };
        if let Err(detail) = speed_contracts
            .get(lunco_port_core::PORT_NAME)
            .expect("validated motion contract")
            .metadata(PortDirection::Out, "joint motion", "native physics")
            .validate(coordinate_speed)
        {
            reject_joint_torque_coupling(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                &detail,
            );
            return;
        }
        if actuator.brake_torque > 0.0 && q_inputs.get(actuator.control_entity).is_err() {
            reject_joint_torque_coupling(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                "braking requires a live admitted control surface",
            );
            return;
        }
        let local_brake = actuator
            .brake_input
            .and_then(|endpoint| q_ports.p0().get(endpoint).ok().map(|port| port.value));
        let braking = match actuator.brake_requested(
            q_inputs
                .get(actuator.control_entity)
                .is_ok_and(|inputs| inputs.brake_active),
            local_brake,
        ) {
            Ok(braking) => braking,
            Err(detail) => {
                reject_joint_torque_coupling(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    detail,
                );
                return;
            }
        };
        if let Ok(mut speed_port) = q_ports.p1().get_mut(actuator.speed_endpoint()) {
            speed_port.value = coordinate_speed;
        } else {
            reject_joint_torque_coupling(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                "external effort has no admitted motion-feedback endpoint",
            );
            return;
        }
        let was_braking = actuator.brake_torque > 0.0 && joint.motor.enabled;
        let published = published_axle_speeds.get(&entity).copied();
        let previous = published.map(|speeds| speeds[0]);
        let mut latest = published.unwrap_or([coordinate_speed; EFFORT_REPLY_TICKS]);
        latest.rotate_right(1);
        latest[0] = coordinate_speed;
        published_axle_speeds.insert(entity, latest);
        let brake_heat = if was_braking {
            previous.map_or(0.0, |old| {
                f64::from(joint_forces.motor_force()).abs()
                    * (old.abs() + coordinate_speed.abs())
                    * 0.5
            })
        } else {
            0.0
        };
        // A capped native velocity constraint reacts to the contact load even
        // at zero shaft speed. An explicit spin-down torque cannot do that.
        let mut brake_changed = false;
        if actuator.brake_torque > 0.0 {
            let mut brake = actuator.passive_brake_motor();
            brake.enabled = braking;
            if joint.motor != brake {
                info!(joint = ?entity, command_owner = ?actuator.control_entity,
                    enabled = brake.enabled, limit_nm = brake.max_torque,
                    coordinate_speed_rad_s = coordinate_speed,
                    "native passive joint brake changed");
                joint.motor = brake;
                brake_changed = true;
            }
        }
        // Conjugate torque/speed use the same relative axle coordinate as the
        // delivered motor torque. Housing rotation is not bearing slip.
        let bearing_torque = -actuator.bearing_damping * coordinate_speed;
        {
            let mut ports = q_ports.p1();
            for (endpoint, power) in [
                (
                    actuator.bearing_heat_port,
                    -bearing_torque * coordinate_speed,
                ),
                (actuator.brake_heat_port, brake_heat),
            ] {
                if let Some(endpoint) = endpoint {
                    let Some(contract) = q_contracts
                        .get(endpoint)
                        .ok()
                        .and_then(|contracts| contracts.get(lunco_port_core::PORT_NAME))
                    else {
                        reject_joint_torque_coupling(
                            faults.as_deref_mut(),
                            holds.as_deref_mut(),
                            entity,
                            "heat endpoint is missing its engineering contract",
                        );
                        return;
                    };
                    if let Err(detail) = contract
                        .metadata(PortDirection::Out, "joint heat", "native physics")
                        .validate(power)
                    {
                        reject_joint_torque_coupling(
                            faults.as_deref_mut(),
                            holds.as_deref_mut(),
                            entity,
                            &detail,
                        );
                        return;
                    }
                    if let Ok(mut port) = ports.get_mut(endpoint) {
                        port.value = power;
                    } else {
                        reject_joint_torque_coupling(
                            faults.as_deref_mut(),
                            holds.as_deref_mut(),
                            entity,
                            "external effort has a retired heat endpoint",
                        );
                        return;
                    }
                }
            }
        }
        let coordinate_torque = torque + bearing_torque;
        let world_torque = axis * (coordinate_torque * actuator.coordinate_sign());
        if !lunco_physics::avian_backend_vector_is_valid(world_torque) {
            if let Some(holds) = holds.as_deref_mut() {
                holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
            }
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "cosim-joint-torque-range-invalid",
                    Some(actuator.torque_endpoint()),
                    "joint torque actuator",
                    "delivered torque exceeds the native solver range",
                );
            }
            return;
        }
        let q_forces = bodies.p1();
        let receivers = [
            (joint.body1, dynamic[0], -1.0),
            (joint.body2, dynamic[1], 1.0),
        ];
        if receivers
            .iter()
            .any(|(body, dynamic, _)| *dynamic && !q_forces.contains(*body))
        {
            reject_joint_torque_coupling(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                "an admitted dynamic body is missing its native force receiver",
            );
            return;
        }
        if coordinate_torque == 0.0 && !brake_changed {
            continue;
        }
        // Only a drive effort or a brake transition wakes a resting island.
        // Bearing drag and motor back-EMF oppose a recently published speed, so
        // they cannot hold a settled vehicle awake.
        let wake =
            drives_axle(torque, published.unwrap_or([0.0; EFFORT_REPLY_TICKS])) || brake_changed;
        for (body, dynamic, sign) in receivers {
            if dynamic {
                pending.push(lunco_physics::BodyForce {
                    body,
                    force: DVec3::ZERO,
                    local_force: DVec3::ZERO,
                    point: None,
                    torque: world_torque * sign,
                    wake,
                });
            }
        }
        if wake && q_sleeping.contains(joint.body1) {
            commands.queue(avian3d::dynamics::solver::islands::WakeBody(joint.body1));
        }
        if wake && q_sleeping.contains(joint.body2) {
            commands.queue(avian3d::dynamics::solver::islands::WakeBody(joint.body2));
        }
    }
    let result = lunco_physics::prepare_force_batch(&bodies.p2(), &pending, &mut admission)
        .and_then(|()| lunco_physics::apply_force_batch(&mut bodies.p1(), &pending));
    if let Err(error) = result {
        reject_native_force_batch(
            &mut commands,
            holds.as_deref_mut(),
            faults.as_deref_mut(),
            error,
            &q_names,
        );
    }
}

/// Ticks within which the effort owner answers a published axle speed: one for
/// the speed to reach it, one for its step, and one for the reply to arrive.
const EFFORT_REPLY_TICKS: usize = 3;

/// Axle speeds published on the preceding ticks, newest first.
type PublishedAxleSpeeds = [f64; EFFORT_REPLY_TICKS];

/// Whether a solved axle effort drives the axle rather than resisting a speed its
/// owner may be answering. Any effort on an axle reported at rest drives it.
fn drives_axle(torque: f64, published: PublishedAxleSpeeds) -> bool {
    torque != 0.0 && published.iter().all(|speed| torque * speed >= 0.0)
}

/// Read the same physical contract used by the native effort consumer.
/// A missing external boundary is not a lint candidate.
pub fn joint_effort_contract_error(world: &World, entity: Entity) -> Option<String> {
    let actuator = world.get::<JointTorqueActuator>(entity)?;
    validate_joint_effort_contract(
        actuator,
        world.get::<RevoluteJoint>(entity),
        world.get::<JointDisabled>(entity).is_some(),
        world.get::<lunco_port_core::ScalarPortContracts>(actuator.torque_endpoint()),
        world.get::<lunco_port_core::ScalarPortContracts>(actuator.speed_endpoint()),
        [actuator.bearing_heat_port, actuator.brake_heat_port].map(|endpoint| {
            endpoint.and_then(|entity| world.get::<lunco_port_core::ScalarPortContracts>(entity))
        }),
    )
    .and_then(|_| {
        validate_local_brake_contract(
            actuator,
            actuator
                .brake_input
                .and_then(|endpoint| world.get::<lunco_port_core::ScalarPortContracts>(endpoint)),
        )
    })
    .err()
}

fn validate_local_brake_contract(
    actuator: &JointTorqueActuator,
    contracts: Option<&lunco_port_core::ScalarPortContracts>,
) -> Result<(), String> {
    if actuator.brake_input.is_none() {
        return Ok(());
    }
    let contract = contracts
        .and_then(|contracts| contracts.get(lunco_port_core::PORT_NAME))
        .ok_or("local joint brake requires an explicit scalar contract")?;
    if contract.unit != Some(lunco_port_core::EngineUnit::Dimensionless.reference())
        || contract.min != Some(0.0)
        || contract.max != Some(1.0)
        || contract.frame.is_some()
    {
        return Err(
            "local joint brake requires a dimensionless 0..=1 contract without a spatial frame"
                .into(),
        );
    }
    Ok(())
}

fn validate_joint_effort_contract(
    actuator: &JointTorqueActuator,
    joint: Option<&RevoluteJoint>,
    disabled: bool,
    torque_contracts: Option<&lunco_port_core::ScalarPortContracts>,
    speed_contracts: Option<&lunco_port_core::ScalarPortContracts>,
    heat_contracts: [Option<&lunco_port_core::ScalarPortContracts>; 2],
) -> Result<(), String> {
    actuator.validate_joint(joint, disabled)?;
    let mut frames = [None, None];
    for (index, contracts, unit) in [
        (
            0,
            torque_contracts,
            lunco_port_core::EngineUnit::NewtonMeter,
        ),
        (
            1,
            speed_contracts,
            lunco_port_core::EngineUnit::RadianPerSecond,
        ),
        (2, heat_contracts[0], lunco_port_core::EngineUnit::Watt),
        (3, heat_contracts[1], lunco_port_core::EngineUnit::Watt),
    ] {
        if index >= 2 && [actuator.bearing_heat_port, actuator.brake_heat_port][index - 2].is_none()
        {
            continue;
        }
        let contract = contracts
            .and_then(|contracts| contracts.get(lunco_port_core::PORT_NAME))
            .ok_or(
                "physical effort, motion and heat endpoints require explicit engineering contracts",
            )?;
        let conversion = contract
            .unit
            .as_ref()
            .and_then(|unit| unit.definition())
            .and_then(|actual| {
                actual
                    .conversion_to(unit.reference().definition().expect("engine SI unit"))
                    .ok()
            });
        if conversion != Some((1.0, 0.0)) {
            return Err("native effort, motion and heat endpoints require coherent SI units (N.m, rad/s and W); convert incoming wires through the registry".into());
        }
        contract
            .metadata(
                PortDirection::Out,
                "joint physical boundary",
                "native physics",
            )
            .validate_contract()
            .map_err(|error| error.to_string())?;
        if index < 2 {
            frames[index] = contract.frame.as_ref();
        }
    }
    if frames[0].is_none() || frames[0] != frames[1] {
        return Err(
            "conjugate torque and motion endpoints must declare the same joint coordinate frame"
                .into(),
        );
    }
    Ok(())
}

fn reject_joint_torque_coupling(
    faults: Option<&mut lunco_core::RuntimeFaults>,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    entity: Entity,
    detail: &str,
) {
    error!("[cosim] refusing invalid joint effort coupling {entity:?}: {detail}");
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(faults) = faults {
        faults.raise(
            "cosim-joint-coupling-invalid",
            Some(entity),
            "joint effort coupling",
            detail,
        );
    }
}

/// Independent force and torque commands for one authored actuator prim.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct PendingActuatorCommands {
    /// Commanded force, clamped to its authored limit at native application.
    pub force_n: f64,
    /// Commanded torque, clamped to its authored limit at native application.
    pub torque_nm: f64,
}

/// Reused per-system scratch for the deterministic actuator transaction. The
/// physics boundary must sort commands by authored identity, but allocating a
/// fresh vector and cloning `Name` strings on every fixed step would turn the
/// determinism fence into a frame-time tax.
#[derive(Default)]
pub struct ActuatorCommandScratch {
    force: Vec<(Option<u64>, u64, u64, Entity, ForceActuator, f64)>,
    torque: Vec<(Option<u64>, u64, u64, Entity, TorqueActuator, f64)>,
    batch: Vec<lunco_physics::BodyForce>,
    admission: lunco_physics::ForceBatchScratch,
}

/// Stable, allocation-free FNV-1a hash for a local authored name. Networked
/// USD entities sort by `GlobalEntityId`; this is only the deterministic local
/// fallback for an authored entity that has not entered the identity registry.
fn stable_name_hash(name: Option<&Name>) -> u64 {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    name.map_or(0, |name| {
        name.as_str().bytes().fold(OFFSET, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(PRIME)
        })
    })
}

/// Ensure `entity` carries [`PendingForces`], then mutate it. The `force_*`
/// write closures use this so an un-driven body stays clean until first written.
fn with_pending(world: &mut World, entity: Entity, set: impl FnOnce(&mut PendingForces)) {
    let mut em = world
        .get_entity_mut(entity)
        .expect("prepared Avian force input still has its owning entity");
    if !em.contains::<PendingForces>() {
        em.insert(PendingForces::default());
    }
    let mut pending = em
        .get_mut::<PendingForces>()
        .expect("PendingForces was inserted before applying the port write");
    set(&mut pending);
}

/// Ensure an actuator command exists, then update it from the port write.
fn with_pending_actuator_command(
    world: &mut World,
    entity: Entity,
    set: impl FnOnce(&mut PendingActuatorCommands),
) {
    let mut em = world
        .get_entity_mut(entity)
        .expect("prepared actuator command still has its owning entity");
    if !em.contains::<PendingActuatorCommands>() {
        em.insert(PendingActuatorCommands::default());
    }
    set(&mut em
        .get_mut::<PendingActuatorCommands>()
        .expect("PendingActuatorCommands was inserted before applying the port write"));
}

/// Contact as a PHYSICS fact, on any collider — no instrument required.
///
/// Gated on admitted native colliders for the same reason the rigid-body group is gated on
/// [`RigidBody`]: a collider that is being pushed on has a contact force whether
/// or not anyone authored a sensor to notice, exactly as a body has a velocity
/// whether or not anyone authored a speedometer.
///
/// This is the layer a PHYSICAL PART reads — a structure, a damper, a mount takes
/// the load it is actually carrying from here, because it carries that load
/// whether or not anyone authored an instrument to notice. Gating a part's own
/// behaviour behind an instrument would mean hardware that responds only if
/// someone remembered to install a switch.
///
/// Flight software reads these primitive contact facts through an authored
/// Modelica conversion when it needs a touchdown signal. Both answers come
/// from [`lunco_physics::contact_of`].
///
/// Read on demand from the contact graph — no mirror component, no per-tick sync
/// system, matching every other port in this module.
pub const COLLIDER_CONTACT_GROUP: AvianGroup = AvianGroup {
    source: "Avian contact solver",
    present: |w, e| lunco_physics::collider_entities(w, e).next().is_some(),
    entities: extend_with_collider_entities,
    topology_key: collider_contact_topology_key,
    ports: &[
        AvianPort {
            name: "contact",
            contract: AvianPortContract::DIMENSIONLESS,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                Some(if lunco_physics::contact_from_world(w, e).0 {
                    1.0
                } else {
                    0.0
                })
            }),
            write: None,
        },
        AvianPort {
            name: "contact_force",
            contract: AvianPortContract::FORCE,
            dir: PortDirection::Out,
            read: Some(|w, e| Some(lunco_physics::contact_from_world(w, e).1)),
            write: None,
        },
        AvianPort {
            name: "contact_approach_speed",
            contract: AvianPortContract::SPEED,
            dir: PortDirection::Out,
            read: Some(lunco_physics::contact_approach_speed_from_world),
            write: None,
        },
    ],
    install_topology: register_collider_contact_topology,
};

fn extend_with_collider_entities(world: &mut World, out: &mut Vec<Entity>) {
    out.extend(
        world
            .query_filtered::<Entity, Or<(
                With<Collider>,
                With<avian3d::prelude::RigidBodyColliders>,
                With<lunco_physics::SourceColliders>,
            )>>()
            .iter(world)
            .filter(|entity| {
                lunco_physics::collider_entities(world, *entity)
                    .next()
                    .is_some()
            }),
    );
}

/// The mass of a SHAPE that is not itself a rigid body: `UsdPhysicsMassAPI`'s
/// `physics:mass`, or `physics:density` times the volume of the authored shape.
///
/// A part's model reads its mass here instead of restating it, so a strut's
/// spring-damper follows the geometry it stands for.
///
/// A rigid body has its own `mass` in [`RIGID_BODY_GROUP`], which can differ from
/// the sum of its shapes because it can be authored or wired. The shape sum must
/// not appear beside it: a consumer that looks ports up by name would find two
/// values for `mass`, one of which the solver does not use.
pub const COLLIDER_MASS_GROUP: AvianGroup = AvianGroup {
    source: "Avian collider mass",
    present: is_collider_part,
    entities: |world, out| {
        let mut colliders = Vec::new();
        extend_with_collider_entities(world, &mut colliders);
        out.extend(
            colliders
                .into_iter()
                .filter(|entity| is_collider_part(world, *entity)),
        );
    },
    topology_key: |world, entity| {
        if !is_collider_part(world, entity) {
            return 0;
        }
        1 | (u64::from(collider_mass_sum(world, entity).is_some()) << 1)
    },
    ports: &[AvianPort {
        name: "mass",
        contract: AvianPortContract::MASS,
        dir: PortDirection::Out,
        read: Some(collider_mass_sum),
        write: None,
    }],
    // `COLLIDER_CONTACT_GROUP` and `RIGID_BODY_GROUP` watch shapes and bodies.
    install_topology: |app| {
        app.add_observer(
            lunco_port_core::ports::bump_port_topology_on_add::<ColliderMassProperties>,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<ColliderMassProperties>,
        );
    },
};

/// A wheel that stands on its suspension: how far its spring is pressed and the
/// load it carries, of the last completed step. Both are 0 in the air.
pub const WHEEL_GROUP: AvianGroup = AvianGroup {
    source: "Wheel suspension",
    present: |world, entity| world.get::<PhysicsWheelContact>(entity).is_some(),
    entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<PhysicsWheelContact>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| u64::from(world.get::<PhysicsWheelContact>(entity).is_some()),
    ports: &[
        AvianPort {
            name: "suspension_compression",
            contract: AvianPortContract::LENGTH,
            dir: PortDirection::Out,
            read: Some(|world, entity| {
                wheel_sample(world, entity).map(|wheel| wheel.suspension_compression_m)
            }),
            write: None,
        },
        AvianPort {
            name: "wheel_load",
            contract: AvianPortContract::FORCE,
            dir: PortDirection::Out,
            read: Some(|world, entity| {
                wheel_sample(world, entity).map(|wheel| wheel.normal_force_n)
            }),
            write: None,
        },
    ],
    install_topology: |app| {
        app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<PhysicsWheelContact>)
            .add_observer(
                lunco_port_core::ports::bump_port_topology_on_remove::<PhysicsWheelContact>,
            );
    },
};

/// The wheel's latest sample, once a step has published one.
fn wheel_sample(world: &World, entity: Entity) -> Option<&PhysicsWheelContact> {
    world
        .get::<PhysicsWheelContact>(entity)
        .filter(|wheel| wheel.sample_tick > 0)
}

fn is_collider_part(world: &World, entity: Entity) -> bool {
    world.get::<RigidBody>(entity).is_none()
        && lunco_physics::collider_entities(world, entity)
            .next()
            .is_some()
}

fn collider_mass_sum(world: &World, entity: Entity) -> Option<f64> {
    lunco_physics::collider_entities(world, entity)
        .map(|collider| {
            world
                .get::<ColliderMassProperties>(collider)
                .map(|properties| f64::from(properties.mass))
        })
        .collect::<Option<Vec<_>>>()
        .map(|masses| masses.into_iter().sum())
}

fn register_collider_contact_topology(app: &mut App) {
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<Collider>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<lunco_physics::SourceColliders>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<lunco_physics::SourceColliders>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<lunco_physics::ColliderSourceEntity>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<lunco_physics::ColliderSourceEntity>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<Collider>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<ColliderOf>)
        // Reattachment changes both bodies' contact surfaces. Re-admitting the
        // same owner changes native proxy state without changing the port schema.
        .add_observer(
            |event: On<Insert<ColliderOf>>,
             owners: Query<&ColliderOf>,
             mut state: ResMut<PortTopologyState>,
             mut revision: ResMut<PortTopologyRevision>| {
                if let Ok(owner) = owners.get(event.entity) {
                    if state.changed::<ColliderOf>(event.entity, owner.body.to_bits()) {
                        revision.bump();
                    }
                }
            },
        )
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<ColliderOf>);
}

fn collider_contact_topology_key(world: &World, entity: Entity) -> u64 {
    u64::from(
        lunco_physics::collider_entities(world, entity)
            .next()
            .is_some(),
    )
}

/// A USD-authored force actuator. Its command is scalar force; position and
/// direction are structural facts read from the USD prim.
pub const FORCE_ACTUATOR_GROUP: AvianGroup = AvianGroup {
    source: "Avian force actuator",
    present: |w, e| w.get::<ForceActuator>(e).is_some(),
    entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<ForceActuator>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        world
            .get::<ForceActuator>(entity)
            .map(force_actuator_topology_key)
            .unwrap_or(0)
    },
    ports: &[AvianPort {
        name: "force_command",
        contract: AvianPortContract::FORCE_ACTUATOR,
        dir: PortDirection::In,
        read: Some(|w, e| {
            w.get::<PendingActuatorCommands>(e)
                .map(|command| command.force_n)
        }),
        write: Some(|w, e, v| with_pending_actuator_command(w, e, |command| command.force_n = v)),
    }],
    install_topology: register_force_actuator_topology,
};

fn register_force_actuator_topology(app: &mut App) {
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<ForceActuator>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<ForceActuator>)
        .add_systems(PostUpdate, check_force_actuator_structure);
}

fn force_actuator_topology_key(actuator: &ForceActuator) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    actuator.max_force_n.to_bits().hash(&mut hasher);
    hasher.finish()
}

fn check_force_actuator_structure(
    changed: Query<(Entity, &ForceActuator), Changed<ForceActuator>>,
    mut state: ResMut<lunco_port_core::ports::PortTopologyState>,
    mut revision: ResMut<lunco_port_core::ports::PortTopologyRevision>,
) {
    for (entity, actuator) in &changed {
        if state.changed::<ForceActuator>(entity, force_actuator_topology_key(actuator)) {
            revision.bump();
        }
    }
}

/// A USD-authored torque actuator. Its command is scalar torque; its axis and
/// limit are structural facts read from the USD prim.
pub const TORQUE_ACTUATOR_GROUP: AvianGroup = AvianGroup {
    source: "Avian torque actuator",
    present: |w, e| w.get::<TorqueActuator>(e).is_some(),
    entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<TorqueActuator>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        world
            .get::<TorqueActuator>(entity)
            .map(torque_actuator_topology_key)
            .unwrap_or(0)
    },
    ports: &[AvianPort {
        name: "torque_command",
        contract: AvianPortContract::TORQUE_ACTUATOR,
        dir: PortDirection::In,
        read: Some(|w, e| {
            w.get::<PendingActuatorCommands>(e)
                .map(|command| command.torque_nm)
        }),
        write: Some(|w, e, v| with_pending_actuator_command(w, e, |command| command.torque_nm = v)),
    }],
    install_topology: register_torque_actuator_topology,
};

fn register_torque_actuator_topology(app: &mut App) {
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<TorqueActuator>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<TorqueActuator>)
        .add_systems(PostUpdate, check_torque_actuator_structure);
}

fn torque_actuator_topology_key(actuator: &TorqueActuator) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    actuator.max_torque_nm.to_bits().hash(&mut hasher);
    hasher.finish()
}

fn check_torque_actuator_structure(
    changed: Query<(Entity, &TorqueActuator), Changed<TorqueActuator>>,
    mut state: ResMut<lunco_port_core::ports::PortTopologyState>,
    mut revision: ResMut<lunco_port_core::ports::PortTopologyRevision>,
) {
    for (entity, actuator) in &changed {
        if state.changed::<TorqueActuator>(entity, torque_actuator_topology_key(actuator)) {
            revision.bump();
        }
    }
}

/// The rigid-body port group: position/velocity outputs + force inputs.
///
/// Gated on [`RigidBody`] presence. Position ports resolve from [`Position`]
/// (present on every body); velocity ports from [`LinearVelocity`] (dynamic
/// bodies only — absent on a kinematic body, so those ports simply don't list).
pub const RIGID_BODY_GROUP: AvianGroup = AvianGroup {
    source: "Avian rigid body",
    present: |w, e| w.get::<RigidBody>(e).is_some(),
    entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<RigidBody>>()
                .iter(world),
        );
    },
    topology_key: rigid_body_topology_key,
    ports: &[
        AvianPort {
            name: "position_x",
            contract: AvianPortContract::LENGTH_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Position>(e).map(|p| p.0.x)),
            write: None,
        },
        AvianPort {
            name: "position_y",
            contract: AvianPortContract::LENGTH_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Position>(e).map(|p| p.0.y)),
            write: None,
        },
        AvianPort {
            name: "position_z",
            contract: AvianPortContract::LENGTH_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Position>(e).map(|p| p.0.z)),
            write: None,
        },
        AvianPort {
            name: "velocity_x",
            contract: AvianPortContract::SPEED_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_linear_velocity(w, e).map(|v| f64::from(v.x))),
            write: None,
        },
        AvianPort {
            name: "velocity_y",
            contract: AvianPortContract::SPEED_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_linear_velocity(w, e).map(|v| f64::from(v.y))),
            write: None,
        },
        AvianPort {
            name: "velocity_z",
            contract: AvianPortContract::SPEED_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_linear_velocity(w, e).map(|v| f64::from(v.z))),
            write: None,
        },
        // Solved navigation-frame acceleration for a rigid-body-mounted
        // accelerometer. The sample is captured after physics writeback, so it
        // includes every native force and constraint that changed the body.
        AvianPort {
            name: "acceleration_x",
            contract: AvianPortContract::ACCELERATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e).map(|sample| {
                    if sample.valid {
                        sample.linear_world.x
                    } else {
                        0.0
                    }
                })
            }),
            write: None,
        },
        AvianPort {
            name: "acceleration_y",
            contract: AvianPortContract::ACCELERATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e).map(|sample| {
                    if sample.valid {
                        sample.linear_world.y
                    } else {
                        0.0
                    }
                })
            }),
            write: None,
        },
        AvianPort {
            name: "acceleration_z",
            contract: AvianPortContract::ACCELERATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e).map(|sample| {
                    if sample.valid {
                        sample.linear_world.z
                    } else {
                        0.0
                    }
                })
            }),
            write: None,
        },
        AvianPort {
            name: "acceleration_valid",
            contract: AvianPortContract::DIMENSIONLESS,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                Some(
                    if w.get::<SolvedBodyAcceleration>(e)
                        .is_some_and(|sample| sample.valid)
                    {
                        1.0
                    } else {
                        0.0
                    },
                )
            }),
            write: None,
        },
        AvianPort {
            name: "acceleration_magnitude",
            contract: AvianPortContract::ACCELERATION,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e)
                    .filter(|sample| sample.valid)
                    .map(|sample| sample.linear_world.length())
            }),
            write: None,
        },
        AvianPort {
            name: "specific_force_magnitude",
            contract: AvianPortContract::ACCELERATION,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e)
                    .filter(|sample| sample.valid)
                    .and_then(|sample| sample.specific_force_world)
                    .map(|force| force.length())
            }),
            write: None,
        },
        AvianPort {
            name: "specific_force_body_x",
            contract: AvianPortContract::ACCELERATION_BODY,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e)
                    .filter(|sample| sample.valid)
                    .and_then(|sample| sample.specific_force_body)
                    .map(|force| force.x)
            }),
            write: None,
        },
        AvianPort {
            name: "specific_force_body_y",
            contract: AvianPortContract::ACCELERATION_BODY,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e)
                    .filter(|sample| sample.valid)
                    .and_then(|sample| sample.specific_force_body)
                    .map(|force| force.y)
            }),
            write: None,
        },
        AvianPort {
            name: "specific_force_body_z",
            contract: AvianPortContract::ACCELERATION_BODY,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<SolvedBodyAcceleration>(e)
                    .filter(|sample| sample.valid)
                    .and_then(|sample| sample.specific_force_body)
                    .map(|force| force.z)
            }),
            write: None,
        },
        AvianPort {
            name: "specific_force_valid",
            contract: AvianPortContract::DIMENSIONLESS,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                Some(
                    if w.get::<SolvedBodyAcceleration>(e)
                        .is_some_and(|s| s.valid && s.specific_force_body.is_some())
                    {
                        1.0
                    } else {
                        0.0
                    },
                )
            }),
            write: None,
        },
        // Readiness is a separate causal fact from the existence of the body
        // port. During USD scene admission a dynamic body is intentionally
        // represented as kinematic, so its required velocity component reads
        // zero until its authored release state has been installed.
        AvianPort {
            name: "state_valid",
            contract: AvianPortContract::DIMENSIONLESS,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                Some(if w.get::<lunco_core::PhysicsStateReady>(e).is_some() {
                    1.0
                } else {
                    0.0
                })
            }),
            write: None,
        },
        // Ground speed — the MAGNITUDE of the linear velocity, frame-free.
        //
        // The per-axis ports are world-frame, so "how fast is this rover going"
        // is not any one of them: a vehicle driving north reads its whole speed
        // on `velocity_z` and zero once it turns. Every consumer that wanted a
        // speedometer (telemetry channel, HUD, a model's drag term) was left to
        // recompute the magnitude from three ports it had to wire separately.
        AvianPort {
            name: "speed",
            contract: AvianPortContract::SPEED,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_linear_velocity(w, e).map(|v| f64::from(v.length()))),
            write: None,
        },
        // Attitude as a quaternion (canonical, gimbal-safe). Avian's `Rotation`
        // uses the native quaternion. Read-only — write attitude via torque.
        AvianPort {
            name: "quat_w",
            contract: AvianPortContract::ROTATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Rotation>(e).map(|r| f64::from(r.0.w))),
            write: None,
        },
        AvianPort {
            name: "quat_x",
            contract: AvianPortContract::ROTATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Rotation>(e).map(|r| f64::from(r.0.x))),
            write: None,
        },
        AvianPort {
            name: "quat_y",
            contract: AvianPortContract::ROTATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Rotation>(e).map(|r| f64::from(r.0.y))),
            write: None,
        },
        AvianPort {
            name: "quat_z",
            contract: AvianPortContract::ROTATION_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| w.get::<Rotation>(e).map(|r| f64::from(r.0.z))),
            write: None,
        },
        // Euler convenience (radians). Order `YXZ` → (yaw, pitch, roll) for a
        // Y-up world: yaw about world Y, then pitch about X, then roll about Z.
        // Derived from `Rotation`; control laws that want body rates read `angvel_*`.
        AvianPort {
            name: "yaw",
            contract: AvianPortContract::ANGLE_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<Rotation>(e)
                    .map(|r| f64::from(r.0.to_euler(bevy::math::EulerRot::YXZ).0))
            }),
            write: None,
        },
        AvianPort {
            name: "pitch",
            contract: AvianPortContract::ANGLE_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<Rotation>(e)
                    .map(|r| f64::from(r.0.to_euler(bevy::math::EulerRot::YXZ).1))
            }),
            write: None,
        },
        AvianPort {
            name: "roll",
            contract: AvianPortContract::ANGLE_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| {
                w.get::<Rotation>(e)
                    .map(|r| f64::from(r.0.to_euler(bevy::math::EulerRot::YXZ).2))
            }),
            write: None,
        },
        // Body rates (world-frame angular velocity, rad/s). Pairs with the
        // `torque_*` inputs to close an attitude/spin-damping loop.
        AvianPort {
            name: "angvel_x",
            contract: AvianPortContract::ANGULAR_SPEED_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_angular_velocity(w, e).map(|v| f64::from(v.x))),
            write: None,
        },
        AvianPort {
            name: "angvel_y",
            contract: AvianPortContract::ANGULAR_SPEED_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_angular_velocity(w, e).map(|v| f64::from(v.y))),
            write: None,
        },
        AvianPort {
            name: "angvel_z",
            contract: AvianPortContract::ANGULAR_SPEED_WORLD,
            dir: PortDirection::Out,
            read: Some(|w, e| moving_angular_velocity(w, e).map(|v| f64::from(v.z))),
            write: None,
        },
        // Force inputs: additive sink into `PendingForces`. Reading returns the
        // value pending this tick (0 once applied/cleared).
        AvianPort {
            name: "force_x",
            contract: AvianPortContract::FORCE_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.f.x)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.f.x = v)),
        },
        AvianPort {
            name: "force_y",
            contract: AvianPortContract::FORCE_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.f.y)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.f.y = v)),
        },
        AvianPort {
            name: "force_z",
            contract: AvianPortContract::FORCE_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.f.z)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.f.z = v)),
        },
        // Body-frame force inputs: rotated into world by the body's attitude at
        // apply time (`apply_local_force`). Thrust along the vehicle's own axes.
        AvianPort {
            name: "force_local_x",
            contract: AvianPortContract::FORCE_BODY,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.f_local.x)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.f_local.x = v)),
        },
        AvianPort {
            name: "force_local_y",
            contract: AvianPortContract::FORCE_BODY,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.f_local.y)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.f_local.y = v)),
        },
        AvianPort {
            name: "force_local_z",
            contract: AvianPortContract::FORCE_BODY,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.f_local.z)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.f_local.z = v)),
        },
        // World-space torque inputs (N·m): reaction wheels, thrust-vector moment.
        AvianPort {
            name: "torque_x",
            contract: AvianPortContract::TORQUE_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.torque.x)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.torque.x = v)),
        },
        AvianPort {
            name: "torque_y",
            contract: AvianPortContract::TORQUE_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.torque.y)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.torque.y = v)),
        },
        AvianPort {
            name: "torque_z",
            contract: AvianPortContract::TORQUE_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<PendingForces>(e).map(|forces| forces.torque.z)),
            write: Some(|w, e, v| with_pending(w, e, |pf| pf.torque.z = v)),
        },
        // Mass properties (read+write). The triple moves together — propellant
        // burn lightens mass, shifts COM, and shrinks inertia — so a Modelica
        // tank model (or a script, or a wire) can keep all three consistent
        // through the one port surface. See [`write_mass`] for the avian write
        // contract (native `Computed*` values + `NoAuto*` markers).
        AvianPort {
            name: "mass",
            contract: AvianPortContract::MASS,
            dir: PortDirection::InOut,
            read: Some(read_mass),
            write: Some(write_mass),
        },
        // Damping coefficients. An absent native component is Avian's
        // documented zero damping.
        AvianPort {
            name: "linear_damping",
            contract: AvianPortContract::DAMPING,
            dir: PortDirection::InOut,
            read: Some(|w, e| Some(w.get::<LinearDamping>(e).map_or(0.0, |d| f64::from(d.0)))),
            write: Some(|w, e, v| {
                w.entity_mut(e).insert(LinearDamping(v as f32));
            }),
        },
        AvianPort {
            name: "angular_damping",
            contract: AvianPortContract::DAMPING,
            dir: PortDirection::InOut,
            read: Some(|w, e| Some(w.get::<AngularDamping>(e).map_or(0.0, |d| f64::from(d.0)))),
            write: Some(|w, e, v| {
                w.entity_mut(e).insert(AngularDamping(v as f32));
            }),
        },
        // A controller that commands forces on one rigid-body member of an
        // articulated vehicle must use the total translational mass of the
        // active dynamic joint island. This is a derived read-only fact and
        // never changes the owning body's own `mass` input/output above.
        AvianPort {
            name: "dynamic_joint_island_mass_kg",
            contract: AvianPortContract::MASS,
            dir: PortDirection::Out,
            read: Some(|world, entity| {
                world
                    .get_resource::<lunco_physics::DynamicJointIslandMasses>()
                    .and_then(|masses| masses.get(entity))
                    .and_then(|sample| sample.mass_kg)
            }),
            write: None,
        },
        // Missing/nonfinite member mass invalidates the whole island. Consumers
        // use this explicit status to inhibit control until the exact complete
        // mass sample is available.
        AvianPort {
            name: "dynamic_joint_island_mass_valid",
            contract: AvianPortContract::DIMENSIONLESS,
            dir: PortDirection::Out,
            read: Some(|world, entity| {
                Some(
                    if world
                        .get_resource::<lunco_physics::DynamicJointIslandMasses>()
                        .and_then(|masses| masses.get(entity))
                        .is_some_and(lunco_physics::DynamicJointIslandMass::is_valid)
                    {
                        1.0
                    } else {
                        0.0
                    },
                )
            }),
            write: None,
        },
        AvianPort {
            name: "inertia_xx",
            contract: AvianPortContract::INERTIA_BODY,
            dir: PortDirection::InOut,
            read: Some(|w, e| inertia_diagonal(w, e).map(|d| d.x)),
            write: Some(|w, e, v| write_inertia_axis(w, e, 0, v)),
        },
        AvianPort {
            name: "inertia_yy",
            contract: AvianPortContract::INERTIA_BODY,
            dir: PortDirection::InOut,
            read: Some(|w, e| inertia_diagonal(w, e).map(|d| d.y)),
            write: Some(|w, e, v| write_inertia_axis(w, e, 1, v)),
        },
        AvianPort {
            name: "inertia_zz",
            contract: AvianPortContract::INERTIA_BODY,
            dir: PortDirection::InOut,
            read: Some(|w, e| inertia_diagonal(w, e).map(|d| d.z)),
            write: Some(|w, e, v| write_inertia_axis(w, e, 2, v)),
        },
        AvianPort {
            name: "com_x",
            contract: AvianPortContract::LENGTH_BODY,
            dir: PortDirection::InOut,
            read: Some(|w, e| center_of_mass(w, e).map(|c| c.x)),
            write: Some(|w, e, v| write_com_axis(w, e, 0, v)),
        },
        AvianPort {
            name: "com_y",
            contract: AvianPortContract::LENGTH_BODY,
            dir: PortDirection::InOut,
            read: Some(|w, e| center_of_mass(w, e).map(|c| c.y)),
            write: Some(|w, e, v| write_com_axis(w, e, 1, v)),
        },
        AvianPort {
            name: "com_z",
            contract: AvianPortContract::LENGTH_BODY,
            dir: PortDirection::InOut,
            read: Some(|w, e| center_of_mass(w, e).map(|c| c.z)),
            write: Some(|w, e, v| write_com_axis(w, e, 2, v)),
        },
    ],
    install_topology: register_rigid_body_topology,
};

fn register_rigid_body_topology(app: &mut App) {
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<RigidBody>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<RigidBody>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<Position>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<Position>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<LinearVelocity>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<LinearVelocity>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<Rotation>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<Rotation>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<AngularVelocity>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<AngularVelocity>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<SolvedBodyAcceleration>)
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<SolvedBodyAcceleration>,
        )
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<ComputedMass>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<ComputedMass>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<ComputedAngularInertia>)
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<ComputedAngularInertia>,
        )
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<ComputedCenterOfMass>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<ComputedCenterOfMass>)
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_add::<lunco_core::PhysicsStateReady>,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<lunco_core::PhysicsStateReady>,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_add::<lunco_core::GlobalEntityId>,
        )
        .add_observer(
            lunco_port_core::ports::bump_port_topology_on_remove::<lunco_core::GlobalEntityId>,
        )
        .add_systems(PostUpdate, check_rigid_body_frame_identity);
}

fn rigid_body_topology_key(world: &World, entity: Entity) -> u64 {
    let Some(_) = world.get::<RigidBody>(entity) else {
        return 0;
    };
    let mut key = 1;
    if world.get::<Position>(entity).is_some() {
        key |= 1 << 1;
    }
    if world.get::<LinearVelocity>(entity).is_some() {
        key |= 1 << 2;
    }
    if world.get::<Rotation>(entity).is_some() {
        key |= 1 << 3;
    }
    if world.get::<AngularVelocity>(entity).is_some() {
        key |= 1 << 4;
    }
    if world.get::<ComputedMass>(entity).is_some() {
        key |= 1 << 5;
    }
    if world.get::<ComputedAngularInertia>(entity).is_some() {
        key |= 1 << 6;
    }
    if world.get::<ComputedCenterOfMass>(entity).is_some() {
        key |= 1 << 7;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    world
        .get::<lunco_core::GlobalEntityId>(entity)
        .map(lunco_core::GlobalEntityId::get)
        .hash(&mut hasher);
    hasher.finish()
}

fn check_rigid_body_frame_identity(
    changed_ids: Query<(Entity, &lunco_core::GlobalEntityId), Changed<lunco_core::GlobalEntityId>>,
    rigid_bodies: Query<(), With<RigidBody>>,
    mut state: ResMut<lunco_port_core::ports::PortTopologyState>,
    mut revision: ResMut<lunco_port_core::ports::PortTopologyRevision>,
) {
    for (entity, global_id) in &changed_ids {
        if rigid_bodies.get(entity).is_ok()
            && state.changed::<lunco_core::GlobalEntityId>(entity, global_id.get())
        {
            revision.bump();
        }
    }
}

/// Position inputs for an authored kinematic body.
///
/// The gate uses [`lunco_core::Mobility::Kinematic`], the stable projection of
/// `physics:kinematicEnabled = true`, rather than Avian's transient
/// [`RigidBody::Kinematic`] component. Dynamic USD bodies deliberately wear that
/// Avian variant while their joints are admitted, and must never become
/// position-commandable during that setup phase.
///
/// This gives signal networks a generic way to pose a non-integrated marker or
/// mechanism through ordinary USD connections. It is not a teleport escape hatch
/// for simulated vehicles: a dynamic body's authored mobility does not satisfy
/// this group, so resolving the input fails closed.
pub const KINEMATIC_POSITION_GROUP: AvianGroup = AvianGroup {
    source: "Avian kinematic body",
    present: |w, e| {
        w.get::<lunco_core::Mobility>(e)
            .is_some_and(|mobility| *mobility == lunco_core::Mobility::Kinematic)
    },
    entities: |world, out| {
        out.extend(
            world
                .query::<(Entity, &lunco_core::Mobility)>()
                .iter(world)
                .filter_map(|(entity, mobility)| {
                    (*mobility == lunco_core::Mobility::Kinematic).then_some(entity)
                }),
        );
    },
    topology_key: kinematic_position_topology_key,
    ports: &[
        AvianPort {
            name: "position_x",
            contract: AvianPortContract::LENGTH_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<Position>(e).map(|p| p.0.x)),
            write: Some(|w, e, value| write_kinematic_position_axis(w, e, value, 0)),
        },
        AvianPort {
            name: "position_y",
            contract: AvianPortContract::LENGTH_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<Position>(e).map(|p| p.0.y)),
            write: Some(|w, e, value| write_kinematic_position_axis(w, e, value, 1)),
        },
        AvianPort {
            name: "position_z",
            contract: AvianPortContract::LENGTH_WORLD,
            dir: PortDirection::In,
            read: Some(|w, e| w.get::<Position>(e).map(|p| p.0.z)),
            write: Some(|w, e, value| write_kinematic_position_axis(w, e, value, 2)),
        },
    ],
    install_topology: register_kinematic_position_topology,
};

fn register_kinematic_position_topology(app: &mut App) {
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<lunco_core::Mobility>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<lunco_core::Mobility>)
        .add_systems(PostUpdate, check_kinematic_position_structure);
}

fn kinematic_position_topology_key(world: &World, entity: Entity) -> u64 {
    if !world
        .get::<lunco_core::Mobility>(entity)
        .is_some_and(|mobility| *mobility == lunco_core::Mobility::Kinematic)
    {
        return 0;
    }
    1 | (u64::from(world.get::<Position>(entity).is_some()) << 1)
}

/// A Mobility value is structural for this group: only the `Kinematic` value
/// admits the position-input ports. Dynamic and static values are both absent
/// from the group, so transitions between those two values do not invalidate.
fn check_kinematic_position_structure(
    changed: Query<(Entity, &lunco_core::Mobility), Changed<lunco_core::Mobility>>,
    mut state: ResMut<lunco_port_core::ports::PortTopologyState>,
    mut revision: ResMut<lunco_port_core::ports::PortTopologyRevision>,
) {
    for (entity, mobility) in &changed {
        let key = u64::from(*mobility == lunco_core::Mobility::Kinematic);
        if state.changed::<lunco_core::Mobility>(entity, key) {
            revision.bump();
        }
    }
}

fn write_kinematic_position_axis(world: &mut World, entity: Entity, value: f64, axis: usize) {
    let mobility = world
        .get::<lunco_core::Mobility>(entity)
        .expect("prepared kinematic position input retains its mobility");
    assert_eq!(*mobility, lunco_core::Mobility::Kinematic);
    assert!(axis < 3, "kinematic position axis is declared by its owner");
    let mut position = world
        .get_mut::<Position>(entity)
        .expect("prepared kinematic position input retains Position");
    position.0[axis] = value;
}

// ── Mass-property read/write helpers ────────────────────────────────────────
//
// Native computed properties use the solver's internal precision. Live input
// metadata validates that range before this boundary explicitly converts f64
// values. `NoAuto*` prevents collider recomputation from replacing live inputs.
//
// Scalar inertia inputs require an axis-aligned body tensor. The owner rejects
// them before commit when cross terms are present; authored full tensors retain
// their matrix and remain readable. A scalar cannot express a coupled tensor
// update or validate its positive definiteness.

fn read_mass(w: &World, e: Entity) -> Option<f64> {
    w.get::<ComputedMass>(e).map(|m| f64::from(m.value()))
}

fn write_mass(w: &mut World, e: Entity, v: f64) {
    assert!(
        w.get::<RigidBody>(e).is_some(),
        "prepared mass input retains RigidBody"
    );
    if let Some(mut automatic) = w.get_mut::<lunco_physics::body_mass::BodyMassFromColliders>(e) {
        if automatic.mass {
            automatic.mass = false;
        }
    }
    let mass = ComputedMass::new(v as f32);
    if w.get::<ComputedMass>(e) != Some(&mass)
        || w.get::<NoAutoMass>(e).is_none()
        || w.get::<Mass>(e).is_some()
    {
        w.entity_mut(e).remove::<Mass>().insert((mass, NoAutoMass));
        wake_changed_mass_properties(w, e);
    }
}

fn wake_changed_mass_properties(world: &mut World, entity: Entity) {
    if world
        .get::<RigidBody>(entity)
        .is_some_and(RigidBody::is_dynamic)
        && world.get::<Sleeping>(entity).is_some()
        && let Err(error) = <avian3d::dynamics::solver::islands::WakeBody as Command>::apply(
            avian3d::dynamics::solver::islands::WakeBody(entity),
            world,
        )
    {
        let detail = format!("mass-property update could not wake native body {entity:?}: {error}");
        world.resource_mut::<lunco_core::RuntimeFaults>().raise(
            "cosim-mass-property-wake-failed",
            Some(entity),
            "mass properties",
            detail.clone(),
        );
        world
            .resource_mut::<lunco_physics::PhysicsHolds>()
            .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
        world.commands().trigger(lunco_core::RuntimeError {
            name: "cosim-mass-property-wake-failed".into(),
            message: detail,
        });
    }
}

fn inertia_diagonal(w: &World, e: Entity) -> Option<DVec3> {
    w.get::<ComputedAngularInertia>(e).and_then(|inertia| {
        lunco_physics::body_mass::computed_inertia_tensor_d(inertia)
            .ok()
            .map(|tensor| tensor.diagonal())
    })
}

/// Whether scalar inputs can update the current native body-frame tensor.
///
/// Positive diagonal inputs describe a complete positive-definite tensor only
/// when its cross terms are zero. Coupled tensors need an atomic matrix input;
/// scalar writes must not flatten or reinterpret their local inertial frame.
pub(crate) fn scalar_inertia_writable(w: &World, e: Entity) -> bool {
    w.get::<ComputedAngularInertia>(e).is_some_and(|inertia| {
        let tensor = inertia.inverse_tensor();
        tensor.m01 == 0.0
            && tensor.m02 == 0.0
            && tensor.m12 == 0.0
            && lunco_physics::body_mass::computed_inertia_tensor_d(inertia).is_ok()
    })
}

fn write_inertia_axis(w: &mut World, e: Entity, axis: usize, v: f64) {
    assert!(
        w.get::<RigidBody>(e).is_some(),
        "prepared inertia input retains RigidBody"
    );
    assert!(axis < 3, "inertia axis is declared by its owner");
    assert!(
        scalar_inertia_writable(w, e),
        "prepared scalar inertia input retains an axis-aligned tensor"
    );
    if let Some(mut automatic) = w.get_mut::<lunco_physics::body_mass::BodyMassFromColliders>(e) {
        if automatic.inertia {
            automatic.inertia = false;
        }
    }
    let mut diagonal = inertia_diagonal(w, e)
        .expect("writable inertia ports require an effective native baseline");
    diagonal[axis] = v;
    let inertia = ComputedAngularInertia::new(diagonal.as_vec3());
    if w.get::<ComputedAngularInertia>(e) != Some(&inertia)
        || w.get::<NoAutoAngularInertia>(e).is_none()
        || w.get::<AngularInertia>(e).is_some()
    {
        w.entity_mut(e)
            .remove::<AngularInertia>()
            .insert((inertia, NoAutoAngularInertia));
        wake_changed_mass_properties(w, e);
    }
}

fn center_of_mass(w: &World, e: Entity) -> Option<DVec3> {
    w.get::<ComputedCenterOfMass>(e).map(|c| c.0.as_dvec3())
}

fn write_com_axis(w: &mut World, e: Entity, axis: usize, v: f64) {
    assert!(
        w.get::<RigidBody>(e).is_some(),
        "prepared centre-of-mass input retains RigidBody"
    );
    assert!(axis < 3, "centre-of-mass axis is declared by its owner");
    if let Some(mut automatic) = w.get_mut::<lunco_physics::body_mass::BodyMassFromColliders>(e) {
        if automatic.center {
            automatic.center = false;
        }
    }
    let mut c = center_of_mass(w, e)
        .expect("writable centre-of-mass ports require an effective native baseline");
    c[axis] = v;
    let center = ComputedCenterOfMass(c.as_vec3());
    if w.get::<ComputedCenterOfMass>(e) != Some(&center)
        || w.get::<NoAutoCenterOfMass>(e).is_none()
        || w.get::<CenterOfMass>(e).is_some()
    {
        w.entity_mut(e)
            .remove::<CenterOfMass>()
            .insert((center, NoAutoCenterOfMass));
        wake_changed_mass_properties(w, e);
    }
}

/// Apply each entity's nonzero accumulated [`PendingForces`] into avian, then
/// clear those values. Already-zero accumulators stay unchanged across ticks.
///
/// The single per-tick avian system: it bridges the `force_*` ports (which land
/// in [`PendingForces`]) to avian's query-shaped `Forces` writer. Avian clears
/// non-constant forces each step, so re-applying the freshly summed value every
/// tick is correct. Runs in
/// [`lunco_cosim_core::schedule::CosimApplySet::ApplyForces`]
/// (after propagation).
pub fn apply_pending_forces(
    physics_time: Res<Time<Physics>>,
    virtual_time: Res<Time<Virtual>>,
    mut q_pending: Query<(Entity, &mut PendingForces, Has<RigidBodyDisabled>)>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut scratch: Local<ActuatorCommandScratch>,
    mut commands: Commands,
    // Force must land only on a body the solver will integrate. A disabled body
    // (frozen while its program compiles, say) never has its accumulators
    // cleared, so force applied to it is stored, not spent, and discharges in
    // full on the step that eventually runs — see `lunco_physics::Integrable`.
    mut forces: ParamSet<(
        Query<lunco_physics::AvianForceState, lunco_physics::Integrable>,
        Query<Forces, lunco_physics::Integrable>,
    )>,
    mut actuator_commands: ParamSet<(
        Query<(
            Entity,
            &ForceActuator,
            &mut PendingActuatorCommands,
            Option<&lunco_core::GlobalEntityId>,
            Option<&Name>,
        )>,
        Query<(
            Entity,
            &TorqueActuator,
            &mut PendingActuatorCommands,
            Option<&lunco_core::GlobalEntityId>,
            Option<&Name>,
        )>,
    )>,
    q_parents: Query<&ChildOf>,
    q_poses: Query<(Entity, &Position, &Rotation), lunco_physics::Integrable>,
    q_names: Query<&Name>,
    q_body_owners: Query<(&RigidBody, Has<RigidBodyDisabled>)>,
    locally_simulated: LocallySimulatedBodies,
) {
    let physics_live =
        lunco_physics::physics_is_live_state(&physics_time, &virtual_time, faults.as_deref());
    scratch.batch.clear();
    for (e, mut pf, disabled) in &mut q_pending {
        if ![pf.f, pf.f_local, pf.torque]
            .into_iter()
            .all(lunco_physics::avian_backend_vector_is_valid)
        {
            let detail = format!(
                "force={:?}, force_local={:?}, torque={:?}",
                pf.f, pf.f_local, pf.torque
            );
            pf.f = DVec3::ZERO;
            pf.f_local = DVec3::ZERO;
            pf.torque = DVec3::ZERO;
            reject_native_force_batch(
                &mut commands,
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                lunco_physics::ForceAdmissionError { body: e, detail },
                &q_names,
            );
            return;
        }
        let has_pending_force =
            pf.f != DVec3::ZERO || pf.f_local != DVec3::ZERO || pf.torque != DVec3::ZERO;
        let receiver_prescribed_or_disabled = q_body_owners.get(e).is_ok_and(|(mode, disabled)| {
            !lunco_physics::native_force_receiver_can_integrate(*mode, disabled)
        });
        // A missing native receiver still reaches force-batch admission and
        // reports its invalid topology. Only a known prescribed owner suppresses
        // a valid held level for this interval.
        if physics_live && !disabled && !receiver_prescribed_or_disabled && has_pending_force {
            scratch.batch.push(lunco_physics::BodyForce {
                local_force: pf.f_local,
                body: e,
                force: pf.f,
                point: None,
                torque: pf.torque,
                wake: true,
            });
        }
        if has_pending_force {
            pf.f = DVec3::ZERO;
            pf.f_local = DVec3::ZERO;
            pf.torque = DVec3::ZERO;
        }
    }

    // Copy and clear actuator commands before applying them. The copy is
    // sorted by authored identity rather than ECS/archetype iteration order:
    // USD prims can finish asynchronous projection in different update
    // batches, which must never change the floating-point order in which
    // several thrusters add force/torque to the same rigid body. GID is the
    // network-stable identity; Name is the deterministic local fallback for
    // non-networked authored entities, and entity bits are only a final tie
    // breaker for duplicate names.
    scratch.force.clear();
    for (entity, actuator, mut command, gid, name) in actuator_commands.p0().iter_mut() {
        scratch.force.push((
            gid.map(lunco_core::GlobalEntityId::get),
            stable_name_hash(name),
            entity.to_bits(),
            entity,
            *actuator,
            command.force_n,
        ));
        command.force_n = 0.0;
    }
    scratch
        .force
        .sort_unstable_by_key(|entry| (entry.0, entry.1, entry.2));

    scratch.torque.clear();
    for (entity, actuator, mut command, gid, name) in actuator_commands.p1().iter_mut() {
        scratch.torque.push((
            gid.map(lunco_core::GlobalEntityId::get),
            stable_name_hash(name),
            entity.to_bits(),
            entity,
            *actuator,
            command.torque_nm,
        ));
        command.torque_nm = 0.0;
    }

    scratch
        .torque
        .sort_unstable_by_key(|entry| (entry.0, entry.1, entry.2));

    // A held physics clock does not consume Avian's force accumulator. The
    // commands were cleared above so a command sampled during loading or a
    // readiness hold cannot become a launch impulse when the hold ends.
    if !physics_live {
        return;
    }

    // Generic force-actuator commands are drained only after ordinary body
    // force ports. Each actuator is resolved through the live ECS hierarchy to
    // the nearest rigid body, then Avian receives the actual world-space force
    // and point. Avian owns the resulting r×F torque calculation and the live
    // center of mass.
    for i in 0..scratch.force.len() {
        let (_, _, _, actuator_entity, actuator, force_n) = scratch.force[i];
        if !force_n.is_finite()
            || force_n.abs() > f64::from(f32::MAX)
            || !actuator.local_position.is_finite()
            || !actuator.direction_local.is_finite()
            || !actuator.max_force_n.is_finite()
        {
            reject_native_force_batch(
                &mut commands,
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                lunco_physics::ForceAdmissionError {
                    body: actuator_entity,
                    detail: format!(
                        "command={force_n:?}, position={:?}, direction={:?}, max_force={:?}",
                        actuator.local_position, actuator.direction_local, actuator.max_force_n
                    ),
                },
                &q_names,
            );
            return;
        }
        let Some(body) = nearest_rigid_body(actuator_entity, &q_parents, &q_body_owners, &q_poses)
        else {
            // Only the exact admitted dynamic owner consumes this interval.
            // Input holds remain owned by propagation during prescribed motion.
            continue;
        };
        let Ok((_, position, rotation)) = q_poses.get(body) else {
            continue;
        };

        let direction = actuator.direction_local.normalize_or_zero();
        if direction == DVec3::ZERO || actuator.max_force_n <= 0.0 {
            continue;
        }
        let thrust = force_n.clamp(0.0, actuator.max_force_n);
        if thrust == 0.0 {
            continue;
        }
        let local_position = actuator.local_position;
        let world_point = position.0 + rotation.0.as_dquat() * local_position;
        let world_force = rotation.0.as_dquat() * (direction * thrust);
        scratch.batch.push(lunco_physics::BodyForce {
            local_force: DVec3::ZERO,
            body,
            force: world_force,
            point: Some(lunco_spatial::coords::GridPos(world_point)),
            torque: DVec3::ZERO,
            wake: true,
        });
    }

    // Torque actuators (reaction wheels, CMGs, and future devices) use the
    // same description-driven command path. Avian owns the torque integration;
    // no actuator-specific Rust or Modelica r×F calculation is involved.
    for i in 0..scratch.torque.len() {
        let (_, _, _, actuator_entity, actuator, torque_nm) = scratch.torque[i];
        if !torque_nm.is_finite()
            || torque_nm.abs() > f64::from(f32::MAX)
            || !actuator.axis_local.is_finite()
            || !actuator.max_torque_nm.is_finite()
        {
            reject_native_force_batch(
                &mut commands,
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                lunco_physics::ForceAdmissionError {
                    body: actuator_entity,
                    detail: format!(
                        "command={torque_nm:?}, axis={:?}, max_torque={:?}",
                        actuator.axis_local, actuator.max_torque_nm
                    ),
                },
                &q_names,
            );
            return;
        }
        let Some(body) = nearest_rigid_body(actuator_entity, &q_parents, &q_body_owners, &q_poses)
        else {
            continue;
        };

        let axis = actuator.axis_local.normalize_or_zero();
        if axis == DVec3::ZERO || actuator.max_torque_nm <= 0.0 {
            continue;
        }
        let torque = torque_nm.clamp(-actuator.max_torque_nm, actuator.max_torque_nm);
        if torque != 0.0 {
            let (_, _, rotation) = q_poses.get(body).expect("body found in pose query");
            scratch.batch.push(lunco_physics::BodyForce {
                local_force: DVec3::ZERO,
                body,
                force: DVec3::ZERO,
                point: None,
                torque: rotation.0.as_dquat() * (axis * torque),
                wake: true,
            });
        }
    }
    let scratch = &mut *scratch;
    scratch
        .batch
        .retain(|force| locally_simulated.contains(force.body));
    let result =
        lunco_physics::prepare_force_batch(&forces.p0(), &scratch.batch, &mut scratch.admission)
            .and_then(|()| lunco_physics::apply_force_batch(&mut forces.p1(), &scratch.batch));
    if let Err(error) = result {
        reject_native_force_batch(
            &mut commands,
            holds.as_deref_mut(),
            faults.as_deref_mut(),
            error,
            &q_names,
        );
    }
}

fn reject_native_force_batch(
    commands: &mut Commands,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    faults: Option<&mut lunco_core::RuntimeFaults>,
    error: lunco_physics::ForceAdmissionError,
    names: &Query<&Name>,
) {
    let subject = names.get(error.body).map_or_else(
        |_| format!("entity {:?}", error.body),
        |name| name.as_str().to_owned(),
    );
    let detail = error.detail;
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(faults) = faults {
        faults.raise(
            "cosim-native-force-range",
            Some(error.body),
            subject,
            detail.clone(),
        );
    }
    lunco_core::trigger_runtime_error(commands, "cosim-native-force-range", detail);
}

/// Query and World adapters resolve the same nearest body in the authored tree.
fn rigid_body_owner(
    mut current: Entity,
    parent: impl Fn(Entity) -> Option<Entity>,
    is_body: impl Fn(Entity) -> bool,
) -> Option<Entity> {
    loop {
        if is_body(current) {
            return Some(current);
        }
        current = parent(current)?;
    }
}

/// Resolve the nearest body owner; suspension does not transfer its actuator
/// to an enclosing body.
fn nearest_rigid_body(
    start: Entity,
    parents: &Query<&ChildOf>,
    owners: &Query<(&RigidBody, Has<RigidBodyDisabled>)>,
    bodies: &Query<(Entity, &Position, &Rotation), lunco_physics::Integrable>,
) -> Option<Entity> {
    let owner = rigid_body_owner(
        start,
        |entity| parents.get(entity).ok().map(ChildOf::parent),
        |entity| owners.contains(entity),
    )?;
    let (mode, disabled) = owners.get(owner).ok()?;
    (lunco_physics::native_force_receiver_can_integrate(*mode, disabled) && bodies.contains(owner))
        .then_some(owner)
}

/// A command may change a native force level only while its exact receiver is
/// admitted for integration. Existing held/wired levels retain their ownership
/// across prescribed intervals; their consumer drains those intervals unused.
pub(crate) fn validate_force_command_receiver(
    world: &World,
    write: &lunco_port_core::ports::PreparedPortWrite,
) -> Result<(), String> {
    if !lunco_physics::force_ports::is_physics_force_port(write.name()) {
        return Ok(());
    }
    let backend = world
        .get_resource::<crate::ports::AvianPortBackend>()
        .ok_or("native force command admission requires the registered Avian backend identity")?;
    if write.backend_id() != backend.0 {
        return Ok(());
    }
    let receiver = rigid_body_owner(
        write.entity(),
        |entity| world.get::<ChildOf>(entity).map(ChildOf::parent),
        |entity| world.get::<RigidBody>(entity).is_some(),
    )
    .ok_or_else(|| {
        format!(
            "native force input '{}' has no live rigid-body receiver",
            write.name()
        )
    })?;
    let mode = world
        .get::<RigidBody>(receiver)
        .ok_or("resolved native force receiver retired before validation")?;
    let disabled = world.get::<RigidBodyDisabled>(receiver).is_some();
    if lunco_physics::native_force_receiver_can_integrate(*mode, disabled) {
        Ok(())
    } else {
        let label = world
            .get::<Name>(receiver)
            .map_or_else(|| format!("{receiver:?}"), |name| name.as_str().to_owned());
        Err(format!(
            "native force input '{}' requires an enabled dynamic receiver; {label} is {mode:?} (disabled={disabled})",
            write.name()
        ))
    }
}

/// The linear velocity a body is moving at. A sleeping body is at rest: Avian
/// keeps its last solver velocity only to resume the island on wake, so the
/// observable motion is zero, as for joint motion between sleeping bodies.
fn moving_linear_velocity(world: &World, entity: Entity) -> Option<Vec3> {
    let velocity = world.get::<LinearVelocity>(entity)?;
    Some(if world.get::<Sleeping>(entity).is_some() {
        Vec3::ZERO
    } else {
        velocity.0
    })
}

/// The angular velocity a body is turning at; zero while it sleeps.
fn moving_angular_velocity(world: &World, entity: Entity) -> Option<Vec3> {
    let velocity = world.get::<AngularVelocity>(entity)?;
    Some(if world.get::<Sleeping>(entity).is_some() {
        Vec3::ZERO
    } else {
        velocity.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_native_effort_survives_in_place_prescribed_interval() {
        use crate::systems::propagate::{PropagationCache, propagate_connections};
        use avian3d::dynamics::integrator::VelocityIntegrationData;
        use avian3d::prelude::forces::AccumulatedLocalAcceleration;
        use bevy::ecs::system::RunSystemOnce;
        use lunco_cosim_core::{BindingRevision, CosimDiagnostics, PortHolds};

        let mut world = World::new();
        world.insert_resource(Time::<Physics>::default());
        world.insert_resource(Time::<Virtual>::default());
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        world.init_resource::<PortTopologyRevision>();
        world.init_resource::<CosimDiagnostics>();
        world.init_resource::<PortHolds>();
        world.init_resource::<BindingRevision>();
        world.init_resource::<PropagationCache>();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        let (_, avian_ports) = crate::ports::register_builtin_port_backends(&mut registry);
        world.insert_resource(registry);
        world.insert_resource(avian_ports);
        let body = |world: &mut World, id: u64, name: &'static str| {
            world
                .spawn((
                    lunco_core::GlobalEntityId::from_raw(id),
                    Name::new(name),
                    RigidBody::Dynamic,
                    Position::default(),
                    Rotation::default(),
                    LinearVelocity::default(),
                    AngularVelocity::default(),
                    ComputedMass::new(1.0),
                    ComputedAngularInertia::new(Vec3::ONE),
                    ComputedCenterOfMass::default(),
                    VelocityIntegrationData::default(),
                    AccumulatedLocalAcceleration::default(),
                ))
                .id()
        };
        let ancestor = body(&mut world, 1, "outer dynamic owner");
        let receiver = body(&mut world, 2, "prescribed receiver");
        world.entity_mut(receiver).insert(ChildOf(ancestor));
        let mut carrier = receiver;
        for _ in 0..70 {
            carrier = world.spawn(ChildOf(carrier)).id();
        }
        let mount = world
            .spawn((
                lunco_core::GlobalEntityId::from_raw(3),
                Name::new("mounted force"),
                ChildOf(carrier),
                ForceActuator {
                    local_position: DVec3::X,
                    direction_local: DVec3::Y,
                    max_force_n: 10.0,
                },
            ))
            .id();
        crate::write_layered_inputs(
            &mut world,
            receiver,
            &[
                ("force_x".into(), 6.0),
                ("force_local_z".into(), 4.0),
                ("torque_x".into(), 2.0),
            ],
            None,
        )
        .unwrap();
        crate::write_layered_inputs(&mut world, mount, &[("force_command".into(), 2.0)], None)
            .unwrap();
        let hold_revision = world.resource::<PortHolds>().revision();
        let accumulators = |world: &World, entity| {
            let native = world.get::<VelocityIntegrationData>(entity).unwrap();
            let local = world.get::<AccumulatedLocalAcceleration>(entity).unwrap();
            (
                native.linear_increment,
                native.angular_increment,
                local.linear,
            )
        };

        propagate_connections(&mut world);
        world.run_system_once(apply_pending_forces).unwrap();
        let first_interval = accumulators(&world, receiver);
        assert_eq!(
            first_interval,
            (
                Vec3::new(6.0, 2.0, 0.0),
                Vec3::new(2.0, 0.0, 2.0),
                Vec3::Z * 4.0
            )
        );
        world.entity_mut(receiver).insert(RigidBody::Kinematic);
        for _ in 0..4 {
            propagate_connections(&mut world);
            world.run_system_once(apply_pending_forces).unwrap();
            assert_eq!(accumulators(&world, receiver), first_interval);
            assert_eq!(
                accumulators(&world, ancestor),
                (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO)
            );
            let pending = world.get::<PendingForces>(receiver).unwrap();
            assert_eq!(
                (pending.f, pending.f_local, pending.torque),
                (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO)
            );
            assert_eq!(
                world.get::<PendingActuatorCommands>(mount).unwrap().force_n,
                0.0
            );
            assert_eq!(world.resource::<PortHolds>().revision(), hold_revision);
            assert!(!world.resource::<lunco_core::RuntimeFaults>().active());
        }
        world.entity_mut(receiver).insert(RigidBody::Dynamic);
        propagate_connections(&mut world);
        world.run_system_once(apply_pending_forces).unwrap();
        assert_eq!(
            accumulators(&world, receiver),
            (
                first_interval.0 * 2.0,
                first_interval.1 * 2.0,
                first_interval.2 * 2.0
            )
        );
        assert_eq!(
            accumulators(&world, ancestor),
            (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO)
        );
        assert_eq!(
            world.resource::<PortHolds>().get(receiver, "force_x"),
            Some(6.0)
        );
        assert_eq!(
            world.resource::<PortHolds>().get(mount, "force_command"),
            Some(2.0)
        );
        assert!(!world.resource::<lunco_core::RuntimeFaults>().active());
    }

    #[test]
    fn effort_admission_and_lint_share_units_frame_and_authority_checks() {
        use lunco_engineering_values::CoordinateFrameId;
        use lunco_port_core::{
            EngineUnit, PORT_NAME, Port, ScalarPortContract, ScalarPortContracts,
        };
        let mut world = World::new();
        let contract = |unit: EngineUnit, frame: &str| ScalarPortContract {
            unit: Some(unit.reference()),
            frame: Some(CoordinateFrameId::new(frame).unwrap()),
            ..default()
        };
        let torque = world
            .spawn(Port::with_contract(0.0, contract(EngineUnit::NewtonMeter, "shaft:a")).unwrap())
            .id();
        let speed = world
            .spawn(
                Port::with_contract(0.0, contract(EngineUnit::RadianPerSecond, "shaft:a")).unwrap(),
            )
            .id();
        let first = world.spawn_empty().id();
        let second = world.spawn_empty().id();
        let actuator = JointTorqueActuator::new(
            torque,
            speed,
            first,
            lunco_physics::joint::JointCoordinateSign::Positive,
        )
        .unwrap();
        let joint = world
            .spawn((RevoluteJoint::new(first, second), actuator))
            .id();
        assert!(joint_effort_contract_error(&world, joint).is_none());
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        assert!(matches!(
            registry.write_port(&mut world, joint, "angle", 0.5),
            Err(lunco_port_core::ports::PortWriteError {
                kind: lunco_port_core::ports::PortWriteErrorKind::NotWritable,
                ..
            })
        ));
        assert!(!world.get::<RevoluteJoint>(joint).unwrap().motor.enabled);

        world
            .get_mut::<ScalarPortContracts>(speed)
            .unwrap()
            .set(PORT_NAME.into(), contract(EngineUnit::Newton, "shaft:a"))
            .unwrap();
        assert!(
            joint_effort_contract_error(&world, joint)
                .unwrap()
                .contains("coherent SI")
        );
        world
            .get_mut::<ScalarPortContracts>(speed)
            .unwrap()
            .set(
                PORT_NAME.into(),
                contract(EngineUnit::RadianPerSecond, "shaft:b"),
            )
            .unwrap();
        assert!(
            joint_effort_contract_error(&world, joint)
                .unwrap()
                .contains("coordinate frame")
        );
        world
            .get_mut::<ScalarPortContracts>(speed)
            .unwrap()
            .set(
                PORT_NAME.into(),
                contract(EngineUnit::RadianPerSecond, "shaft:a"),
            )
            .unwrap();
        world.get_mut::<RevoluteJoint>(joint).unwrap().motor.enabled = true;
        assert!(
            joint_effort_contract_error(&world, joint)
                .unwrap()
                .contains("native motor")
        );
        world.get_mut::<RevoluteJoint>(joint).unwrap().motor.enabled = false;
        let heat = world
            .spawn(Port::with_contract(0.0, contract(EngineUnit::Newton, "shaft:a")).unwrap())
            .id();
        world
            .get_mut::<JointTorqueActuator>(joint)
            .unwrap()
            .bearing_heat_port = Some(heat);
        assert!(
            joint_effort_contract_error(&world, joint)
                .unwrap()
                .contains("coherent SI")
        );
        world
            .get_mut::<ScalarPortContracts>(heat)
            .unwrap()
            .set(PORT_NAME.into(), contract(EngineUnit::Watt, "shaft:a"))
            .unwrap();
        assert!(joint_effort_contract_error(&world, joint).is_none());
        world.despawn(heat);
        assert!(
            joint_effort_contract_error(&world, joint)
                .unwrap()
                .contains("engineering contracts")
        );
        world
            .get_mut::<JointTorqueActuator>(joint)
            .unwrap()
            .bearing_heat_port = None;
        world.despawn(speed);
        assert!(
            joint_effort_contract_error(&world, joint)
                .unwrap()
                .contains("engineering contracts")
        );
    }

    #[test]
    fn only_effort_that_drives_the_published_axle_speed_wakes_it() {
        for speed in [-1.0e-9, 1.0e-9, 3.0] {
            let steady = [speed; EFFORT_REPLY_TICKS];
            assert!(
                !drives_axle(-0.01 * speed, steady),
                "back-EMF drag at {speed}"
            );
            assert!(drives_axle(0.01 * speed, steady), "drive effort at {speed}");
            // The reply to an older speed stays passive after the sign flips.
            assert!(!drives_axle(0.01 * speed, [speed, speed, -speed]));
        }
        let rest = [0.0; EFFORT_REPLY_TICKS];
        assert!(!drives_axle(0.0, rest));
        assert!(drives_axle(1.0e-9, rest) && drives_axle(-1.0e-9, rest));
    }

    #[test]
    fn joint_brake_configures_native_constraint_after_zero_delta_hold() {
        use avian3d::dynamics::integrator::VelocityIntegrationData;
        use avian3d::prelude::forces::AccumulatedLocalAcceleration;
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.insert_resource(Time::<Physics>::default());
        world.insert_resource(Time::<Virtual>::default());
        let mut inputs = lunco_port_core::InputPorts::new(&["brake"]);
        inputs.brake_active = true;
        let control = world.spawn(inputs).id();
        let endpoint = |world: &mut World, unit: lunco_port_core::EngineUnit| {
            world
                .spawn(
                    lunco_port_core::Port::with_contract(
                        0.0,
                        lunco_port_core::ScalarPortContract {
                            unit: Some(unit.reference()),
                            frame: Some(
                                lunco_engineering_values::CoordinateFrameId::new("test:shaft")
                                    .unwrap(),
                            ),
                            ..default()
                        },
                    )
                    .unwrap(),
                )
                .id()
        };
        let torque = endpoint(&mut world, lunco_port_core::EngineUnit::NewtonMeter);
        let speed = endpoint(&mut world, lunco_port_core::EngineUnit::RadianPerSecond);
        let brake_heat = endpoint(&mut world, lunco_port_core::EngineUnit::Watt);
        let bodies = [0.0, 1.0].map(|omega| {
            world
                .spawn((
                    RigidBody::Dynamic,
                    Position::default(),
                    Rotation::default(),
                    LinearVelocity::default(),
                    AngularVelocity(Vec3::X * omega),
                    ComputedMass::new(1.0),
                    ComputedAngularInertia::new(Vec3::ONE),
                    ComputedCenterOfMass::default(),
                    VelocityIntegrationData::default(),
                    AccumulatedLocalAcceleration::default(),
                ))
                .id()
        });
        let joint = world
            .spawn((
                RevoluteJoint::new(bodies[0], bodies[1]).with_hinge_axis(Vec3::X),
                avian3d::prelude::JointForces::new(),
                lunco_physics::PhysicsOrderKey("test:joint-brake".into()),
                {
                    let mut coupling = JointTorqueActuator::new(
                        torque,
                        speed,
                        control,
                        lunco_physics::joint::JointCoordinateSign::Positive,
                    )
                    .unwrap();
                    coupling.brake_torque = 4_000.0;
                    coupling.rotational_inertia = 1.0;
                    coupling.brake_heat_port = Some(brake_heat);
                    coupling
                },
            ))
            .id();

        // Admission opens the native clock before it has integrated this cycle.
        assert!(world.resource::<Time<Physics>>().delta().is_zero());
        world.run_system_once(apply_joint_torque_actuators).unwrap();
        assert_eq!(
            world.get::<RevoluteJoint>(joint).unwrap().motor,
            world
                .get::<JointTorqueActuator>(joint)
                .unwrap()
                .passive_brake_motor()
        );
        for body in bodies {
            let acceleration = world
                .get::<VelocityIntegrationData>(body)
                .unwrap()
                .angular_increment;
            assert_eq!(
                acceleration,
                Vec3::ZERO,
                "only the native joint constraint may apply the passive brake reaction"
            );
        }
        assert_eq!(
            world.get::<lunco_port_core::Port>(speed).unwrap().value,
            1.0
        );
        let heat = world
            .get::<lunco_port_core::Port>(brake_heat)
            .unwrap()
            .value;
        assert_eq!(
            heat, 0.0,
            "no native solver interval has delivered brake work yet"
        );
    }

    #[test]
    fn conventionally_named_force_ports_are_all_declared() {
        for group in crate::ports::AVIAN {
            for p in group.ports {
                let looks_like_force =
                    p.name.starts_with("force_") || p.name.starts_with("torque_");
                if looks_like_force {
                    assert!(
                        lunco_physics::force_ports::is_physics_force_port(p.name),
                        "avian port `{}` looks like a body-force port but is not in \
                         lunco_physics::force_ports::BODY_FORCE_PORTS — it would bypass the RealtimeSafe gate",
                        p.name
                    );
                }
            }
        }
    }

    #[test]
    fn joint_island_mass_ports_expose_only_complete_solver_measurements() {
        let mut app = App::new();
        app.add_plugins(lunco_physics::assembly::DynamicJointIslandMassPlugin)
            .add_systems(Update, lunco_physics::refresh_dynamic_joint_island_masses);
        let root = app
            .world_mut()
            .spawn((RigidBody::Dynamic, ComputedMass::new(2_000.0)))
            .id();
        let leg = app
            .world_mut()
            .spawn((RigidBody::Dynamic, ComputedMass::new(180.0)))
            .id();
        let missing_member = app.world_mut().spawn(RigidBody::Dynamic).id();
        let independent = app
            .world_mut()
            .spawn((RigidBody::Dynamic, ComputedMass::new(75.0)))
            .id();
        app.world_mut().spawn(lunco_physics::PhysicsJointLink {
            body0: root,
            body1: leg,
        });
        app.world_mut().spawn(lunco_physics::PhysicsJointLink {
            body0: root,
            body1: missing_member,
        });

        app.update();
        let world = app.world();
        let read = |name: &str, entity| {
            RIGID_BODY_GROUP
                .ports
                .iter()
                .find(|port| port.name == name)
                .and_then(|port| port.read)
                .expect("joint island output is part of the rigid-body port contract")(
                world, entity,
            )
        };

        assert_eq!(read("dynamic_joint_island_mass_kg", root), None);
        assert_eq!(read("dynamic_joint_island_mass_valid", root), Some(0.0));
        assert_eq!(read("dynamic_joint_island_mass_kg", leg), None);
        assert_eq!(
            read("dynamic_joint_island_mass_valid", missing_member),
            Some(0.0)
        );
        assert_eq!(
            read("dynamic_joint_island_mass_kg", independent),
            Some(75.0)
        );
        assert_eq!(
            read("dynamic_joint_island_mass_valid", independent),
            Some(1.0)
        );
    }

    #[test]
    fn native_live_mass_properties_retain_native_values_after_recomputation() {
        let mut world = World::new();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        let body = world
            .spawn((
                RigidBody::Dynamic,
                Mass(4000.0),
                AngularInertia::new(Vec3::new(4625.0, 6250.0, 4625.0)),
                CenterOfMass(Vec3::ZERO),
                ComputedMass::new(4000.0),
                ComputedAngularInertia::new(Vec3::new(4625.0, 6250.0, 4625.0)),
                ComputedCenterOfMass(Vec3::ZERO),
            ))
            .id();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        let values = [
            ("mass", 4000.00000001),
            ("inertia_xx", 4625.00000001),
            ("inertia_yy", 6250.00000001),
            ("inertia_zz", 4625.00000001),
            ("com_x", 0.00000001),
            ("com_y", 0.40000000001),
            ("com_z", -0.00000001),
        ];
        for (name, value) in values {
            registry.write_port(&mut world, body, name, value).unwrap();
        }
        assert!(world.get::<Mass>(body).is_none());
        assert!(world.get::<AngularInertia>(body).is_none());
        assert!(world.get::<CenterOfMass>(body).is_none());
        assert!(world.get::<NoAutoMass>(body).is_some());
        assert!(world.get::<NoAutoAngularInertia>(body).is_some());
        assert!(world.get::<NoAutoCenterOfMass>(body).is_some());

        // Exercise the dependency's real recompute seam: an unrelated collider
        // update must retain the live native values when local overrides are absent.
        let mut state =
            bevy::ecs::system::SystemState::<avian3d::prelude::MassPropertyHelper>::new(&mut world);
        state
            .get_mut(&mut world)
            .expect("mass-property helper query is valid")
            .update_mass_properties(body);
        state.apply(&mut world);
        for (name, expected) in values {
            let actual = registry.read_port(&world, body, name).unwrap();
            assert!(
                (actual - expected).abs() <= expected.abs() * f64::from(f32::EPSILON) * 2.0,
                "{name}: {actual} != {expected}"
            );
        }
        world.clear_trackers();
        for (name, value) in values {
            registry.write_port(&mut world, body, name, value).unwrap();
        }

        let body_ref = world.entity(body);
        assert!(!body_ref.get_ref::<ComputedMass>().unwrap().is_changed());
        assert!(
            !body_ref
                .get_ref::<ComputedAngularInertia>()
                .unwrap()
                .is_changed()
        );
        assert!(
            !body_ref
                .get_ref::<ComputedCenterOfMass>()
                .unwrap()
                .is_changed()
        );

        for name in ["mass", "inertia_xx", "com_y"] {
            let before = registry.read_port(&world, body, name).unwrap();
            assert!(registry.write_port(&mut world, body, name, 1.0e50).is_err());
            assert_eq!(registry.read_port(&world, body, name).unwrap(), before);
        }
    }

    #[test]
    fn a_body_with_shapes_reads_back_its_own_mass_properties() {
        let mut world = World::new();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        let shape_mass = ColliderMassProperties::from_shape(&Collider::cuboid(1.0, 1.0, 1.0), 9.0);
        let body = world
            .spawn((
                RigidBody::Dynamic,
                ComputedMass::new(4.0),
                ComputedAngularInertia::new(Vec3::splat(2.0)),
                ComputedCenterOfMass(Vec3::ZERO),
                GlobalTransform::default(),
            ))
            .id();
        let shape = world
            .spawn((
                Collider::cuboid(1.0, 1.0, 1.0),
                shape_mass,
                ColliderOf { body },
                GlobalTransform::default(),
            ))
            .id();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        assert!(registry.read_port(&world, body, "contact").is_some());
        for (name, value) in [("mass", 5.0), ("inertia_yy", 3.0), ("com_y", 0.5)] {
            registry.write_port(&mut world, body, name, value).unwrap();
            let read = registry.read_port(&world, body, name).unwrap();
            assert!((read - value).abs() < 1.0e-6, "{name}: {read}");
            let rows = registry.entity_port_infos_for_names(&world, body, &[name.to_owned()]);
            assert_eq!(rows.len(), 1, "{name} has one owner");
        }
        assert_eq!(registry.read_port(&world, shape, "mass"), Some(9.0));
    }

    #[test]
    fn native_live_mass_properties_reject_coupled_scalar_inertia_without_mutation() {
        let mut world = World::new();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        let inertia = ComputedAngularInertia::new_with_local_frame(
            Vec3::new(4.0, 6.0, 8.0),
            bevy::math::Quat::from_rotation_z(0.4),
        );
        let body = world.spawn((RigidBody::Dynamic, inertia)).id();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        for name in ["inertia_xx", "inertia_yy", "inertia_zz"] {
            let error = registry
                .write_port(&mut world, body, name, 5.0)
                .unwrap_err();
            assert!(matches!(
                error.kind,
                lunco_port_core::ports::PortWriteErrorKind::NotWritable
            ));
            assert_eq!(world.get::<ComputedAngularInertia>(body), Some(&inertia));
            assert!(registry.read_port(&world, body, name).unwrap() > 0.0);
        }
        assert!(world.get::<NoAutoAngularInertia>(body).is_none());
    }

    #[test]
    fn unavailable_inertia_rejects_scalar_input_before_ownership_or_state_mutation() {
        let mut world = World::new();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        let automatic = lunco_physics::body_mass::BodyMassFromColliders {
            mass: true,
            inertia: true,
            center: true,
        };
        let body = world
            .spawn((
                RigidBody::Static,
                ComputedAngularInertia::INFINITY,
                automatic,
            ))
            .id();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        crate::ports::register_builtin_port_backends(&mut registry);
        for name in ["inertia_xx", "inertia_yy", "inertia_zz"] {
            let error = registry
                .write_port(&mut world, body, name, 1.0)
                .unwrap_err();
            assert!(matches!(
                error.kind,
                lunco_port_core::ports::PortWriteErrorKind::NotWritable
            ));
            assert_eq!(
                world.get::<ComputedAngularInertia>(body),
                Some(&ComputedAngularInertia::INFINITY)
            );
            assert_eq!(
                world.get::<lunco_physics::body_mass::BodyMassFromColliders>(body),
                Some(&automatic)
            );
            assert!(world.get::<NoAutoAngularInertia>(body).is_none());
            assert!(world.get::<AngularInertia>(body).is_none());
        }
    }
}
