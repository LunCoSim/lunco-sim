//! Shared tire-contact realization for Avian-backed wheel bodies.
//!
//! A jointed wheel still uses Avian for normal contact, penetration, and the
//! chassis↔wheel revolute constraint.  Its tangential force is calculated here
//! with the same longitudinal and slip-angle laws as a raycast wheel.  The USD
//! Avian bridge removes Avian's generic tangent impulse for bodies carrying the
//! shared-contact marker, so this system is the sole tire-force owner.

use avian3d::prelude::*;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_physics::joint::{JointTorqueActuator, revolute_hinge_axis_world};
use lunco_port_core::InputPorts;
use lunco_port_core::Port;

use crate::wheel_kinematics::body_point_velocity;
use crate::{
    ContactInertia, ParkingAnchor, ParkingContact, ParkingHold, TireLateralStiffnessGraph,
    jointed_contact_plane_basis, parking_brake_force, report_contact_inertia_error,
    solve_axle_step_with_roundoff,
};

/// Authored tire parameters and topology for one Avian-backed wheel body.
///
/// This component is a runtime projection of the composed USD wheel/tire and
/// its authored revolute joint. It contains no alternate coefficients: the
/// same values are fed to [`WheelRaycast`] through `WheelParams` and to this
/// contact realization.
#[derive(Component, Debug, Clone, Reflect)]
#[require(crate::WheelForceSample, ParkingHold)]
#[reflect(Component)]
pub struct JointedWheelTire {
    /// Authored revolute joint entity connecting the wheel to its chassis.
    pub drive_joint: Entity,
    /// Wheel radius, m.
    pub radius: f64,
    pub width: f64,
    pub soil_side_force_curve: crate::SoilSideForceCurve,
    /// Complete authored tire and drivetrain assembly inertia, kg m².
    pub axle_inertia: f64,
    /// Longitudinal force per dimensionless slip, N.
    pub slip_stiffness: f64,
    /// Standard PhysX lateral stiffness graph evaluated at the full wheel load.
    pub lateral_stiffness_graph: TireLateralStiffnessGraph,
    /// Lowest carriage speed at which `soil_side_force_curve` was measured, m/s.
    pub min_validated_speed: f64,
    /// Standard vehicle-level minimum longitudinal slip denominators, m/s.
    pub slip_denominators: crate::TireSlipDenominators,
    /// Authored tire Coulomb coefficient.
    pub friction_mu: f64,
    /// Axle bearing damping, N m s.
    pub bearing_damping: f64,
    /// Wheel heading in the chassis-local joint frame before steering.
    pub heading_local: DVec3,
}

#[derive(Clone, Copy)]
struct BodyState {
    position: DVec3,
    rotation: DQuat,
    linear_velocity: DVec3,
    angular_velocity: DVec3,
    center_of_mass: DVec3,
}

impl BodyState {
    fn velocity_at_point(self, point: DVec3) -> DVec3 {
        body_point_velocity(
            self.linear_velocity,
            self.angular_velocity,
            lunco_spatial::coords::GridPos(point),
            lunco_spatial::coords::GridPos(self.position),
            lunco_spatial::coords::GridRot(self.rotation),
            self.center_of_mass,
        )
    }
}

#[derive(Clone, Copy)]
struct TireContact {
    /// Native rigid-body support; absent for a fixed world collider.
    support: Option<Entity>,
    /// The support is an enabled dynamic body that receives the reaction.
    support_dynamic: bool,
    /// The support is fixed world geometry or an enabled static body.
    fixed_support: bool,
    /// The support belongs to the wheel's own mechanism.
    internal_support: bool,
    point: DVec3,
    normal: DVec3,
    normal_force: f64,
    forward: DVec3,
    right: DVec3,
    v_long: f64,
    v_lat: f64,
    relative_velocity: DVec3,
    /// Pose of the support body; the identity for fixed world geometry.
    support_position: DVec3,
    support_rotation: DQuat,
    /// Inertia of a dynamic support, read only while the wheel is held.
    support_inertia: Option<ContactInertia>,
    soil: Option<lunco_physics::support::WheelSoil>,
}

fn add_external_support_load(
    loads: &mut std::collections::HashMap<Entity, Vec<f64>>,
    island: Entity,
    other_island: Option<Entity>,
    load: f64,
) {
    if other_island != Some(island) && crate::contact_has_positive_load(load) {
        loads.entry(island).or_default().push(load);
    }
}

fn admitted_wheel_mass(
    mass: Option<&ComputedMass>,
    wheel: Entity,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    faults: Option<&mut lunco_core::RuntimeFaults>,
) -> Option<f64> {
    let value = mass.map(|mass| f64::from(mass.value()));
    if let Some(value) = value.filter(|value| value.is_finite() && *value > 0.0) {
        return Some(value);
    }
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(faults) = faults {
        faults.raise(
            "physics-wheel-mass-invalid",
            Some(wheel),
            "wheel contact mass",
            "dynamic wheel mass must be finite and positive",
        );
    }
    None
}

fn body_state(
    q: &Query<(
        &Position,
        &Rotation,
        &LinearVelocity,
        &AngularVelocity,
        &ComputedCenterOfMass,
    )>,
    entity: Entity,
) -> Option<BodyState> {
    let Ok((position, rotation, linear, angular, center_of_mass)) = q.get(entity) else {
        return None;
    };
    Some(BodyState {
        position: position.0,
        rotation: rotation.0.as_dquat(),
        linear_velocity: linear.0.as_dvec3(),
        angular_velocity: angular.0.as_dvec3(),
        center_of_mass: center_of_mass.0.as_dvec3(),
    })
}

/// Read what `body` presents to a contact impulse at its current pose.
fn contact_inertia(
    q_state: &Query<(
        &Position,
        &Rotation,
        &LinearVelocity,
        &AngularVelocity,
        &ComputedCenterOfMass,
    )>,
    q_inertia: &Query<(
        &ComputedMass,
        &ComputedAngularInertia,
        &ComputedCenterOfMass,
    )>,
    body: Entity,
) -> Result<ContactInertia, &'static str> {
    let (Some(state), Ok((mass, inertia, center_of_mass))) =
        (body_state(q_state, body), q_inertia.get(body))
    else {
        return Err("a braked contact requires the native pose and mass properties of its body");
    };
    ContactInertia::read(
        mass,
        inertia,
        center_of_mass,
        state.position,
        state.rotation,
    )
}

/// Apply the shared tire law to touching Avian wheel contacts.
///
/// The normal load and delivered contact geometry come from native Avian contacts.
/// This system runs at the fixed-frame boundary, so impulses are converted with
/// the fixed-frame duration rather than a solver-internal substep divisor. The axle
/// solve runs once per
/// wheel against the aggregate load, then its force is distributed over the
/// contact points by load share.  This avoids solving the motor torque once per
/// manifold point while retaining each point's normal and slip angle.
///
/// This is one master-tick exchange. Avian's `PhysicsSchedule`, which runs
/// after the co-simulation actuation boundary, distributes the resulting force
/// over its internal solver substeps. This system must not run a second
/// substep loop or advance a Modelica participant inside one.
pub fn apply_jointed_tire_forces(
    mut bodies: ParamSet<(
        Query<Forces>,
        Query<(
            &Position,
            &Rotation,
            &LinearVelocity,
            &AngularVelocity,
            &ComputedCenterOfMass,
        )>,
        Query<lunco_physics::AvianForceState>,
    )>,
    mut q_tires: Query<
        (
            Entity,
            Option<&lunco_physics::PhysicsOrderKey>,
            &JointedWheelTire,
            Option<&crate::WheelHeatPorts>,
            Option<&ComputedMass>,
            &mut crate::WheelForceSample,
            &mut ParkingHold,
        ),
        Without<lunco_core::SimulationObjectPaused>,
    >,
    q_joints: Query<(&JointTorqueActuator, &RevoluteJoint)>,
    (q_body_modes, q_inertia, soils): (
        Query<(Entity, &RigidBody, Has<RigidBodyDisabled>)>,
        Query<(
            &ComputedMass,
            &ComputedAngularInertia,
            &ComputedCenterOfMass,
        )>,
        crate::soil_tire::SoilSurfaces,
    ),
    mut q_ports: ParamSet<(Query<&Port>, Query<&mut Port>)>,
    q_inputs: Query<&InputPorts>,
    islands: Res<lunco_physics::DynamicJointIslandMasses>,
    q_gravity: Query<&lunco_physics::kinematics::LocalGravity>,
    collisions: Collisions,
    mut pending: Local<Vec<lunco_physics::BodyForce>>,
    mut scratch: Local<(
        lunco_physics::ForceBatchScratch,
        std::collections::HashMap<Entity, bool>,
    )>,
    mut commands: Commands,
    fixed_time: Res<Time<Fixed>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut physics_time: Option<ResMut<Time<Physics>>>,
) {
    let full_dt = fixed_time.delta_secs_f64();
    if full_dt <= 0.0 {
        return;
    }
    let wheel_order = match lunco_physics::ordered_physics_entities(
        q_tires.iter().map(|(entity, key, ..)| (entity, key)),
        "jointed wheel tire force",
    ) {
        Ok(order) => order,
        Err(invalid) => {
            lunco_physics::report_invalid_physics_order(
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                physics_time.as_deref_mut(),
                "physics-wheel-order-invalid",
                &invalid,
            );
            return;
        }
    };
    if wheel_order.is_empty() {
        return;
    }
    pending.clear();
    let (force_scratch, brake_states) = &mut *scratch;
    brake_states.clear();
    for wheel in &wheel_order {
        let Ok((_, _, tire, ..)) = q_tires.get(*wheel) else {
            continue;
        };
        let Ok((motor, _)) = q_joints.get(tire.drive_joint) else {
            continue;
        };
        let local = motor
            .brake_input
            .and_then(|endpoint| q_ports.p0().get(endpoint).ok().map(|port| port.value));
        let vehicle = q_inputs
            .get(motor.control_entity)
            .is_ok_and(|inputs| inputs.brake_active);
        match motor.brake_requested(vehicle, local) {
            Ok(braking) => {
                brake_states.insert(tire.drive_joint, braking);
            }
            Err(detail) => {
                if let Some(holds) = holds.as_deref_mut() {
                    holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                }
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "physics-wheel-brake-invalid",
                        Some(*wheel),
                        "jointed tire brake",
                        detail,
                    );
                }
                return;
            }
        }
    }

    // Apportion each articulated vehicle's mass across all its loaded external
    // contacts, including native wheels and non-wheel support. Internal
    // contacts cannot support their own mechanism; a deck that a vehicle is
    // strapped to is not a part of it and does.
    let mut tire_islands = std::collections::HashSet::new();
    let mut loads: std::collections::HashMap<Entity, Vec<f64>> = std::collections::HashMap::new();
    for (wheel, _, tire, ..) in &q_tires {
        if !q_body_modes
            .get(wheel)
            .is_ok_and(|(_, body, disabled)| *body == RigidBody::Dynamic && !disabled)
        {
            continue;
        }
        let Ok((motor, _)) = q_joints.get(tire.drive_joint) else {
            continue;
        };
        if motor.brake_torque <= 0.0 || !brake_states[&tire.drive_joint] {
            continue;
        }
        if let Some(island) = islands.mechanism(wheel) {
            tire_islands.insert(island.island);
        }
    }
    if !tire_islands.is_empty() {
        for (body, mode, disabled) in &q_body_modes {
            if *mode != RigidBody::Dynamic || disabled {
                continue;
            }
            let Some(island) = islands.mechanism(body) else {
                continue;
            };
            if !tire_islands.contains(&island.island) {
                continue;
            }
            for pair in collisions.collisions_with(body) {
                let other = if pair.body1 == Some(body) {
                    pair.body2
                } else if pair.body2 == Some(body) {
                    pair.body1
                } else {
                    continue;
                };
                if other.is_some_and(|body| !q_body_modes.contains(body)) {
                    continue;
                }
                let other_island = other
                    .and_then(|body| islands.mechanism(body))
                    .map(|other| other.island);
                for manifold in &pair.manifolds {
                    if crate::contact_normal_for_body(pair, manifold, body).is_none() {
                        continue;
                    }
                    for point in &manifold.points {
                        let load = lunco_physics::contact_force_from_impulse(
                            f64::from(point.normal_impulse),
                            full_dt,
                        );
                        add_external_support_load(&mut loads, island.island, other_island, load);
                    }
                }
            }
        }
    }
    let total_loads: std::collections::HashMap<_, f64> = loads
        .into_iter()
        .map(|(island, mut loads)| {
            loads.sort_by(f64::total_cmp);
            (island, loads.into_iter().sum())
        })
        .collect();

    // Gather every wheel's World inputs in deterministic wheel order. The
    // axle solves below read only these captures, so they can run on the
    // compute pool; their results are committed in the same order.
    let gather_span = bevy::log::info_span!("tire_gather").entered();
    let mut entries = Vec::with_capacity(wheel_order.len());
    {
        let q_state = bodies.p1();
        for wheel in wheel_order {
            if !q_body_modes
                .get(wheel)
                .is_ok_and(|(_, body, disabled)| *body == RigidBody::Dynamic && !disabled)
            {
                continue;
            }
            let Ok((_, _, tire, heat_ports, wheel_mass, _, hold)) = q_tires.get(wheel) else {
                continue;
            };
            if wheel_mass
                .map(|mass| f64::from(mass.value()))
                .is_none_or(|value| !value.is_finite() || value <= 0.0)
            {
                entries.push(WheelEntry::InvalidMass(wheel));
                break;
            }
            let Ok((motor, joint)) = q_joints.get(tire.drive_joint) else {
                entries.push(WheelEntry::Skipped(wheel));
                continue;
            };
            if joint.body2 != wheel {
                // The USD projection's wheel joint contract is chassis=body1,
                // wheel=body2. A malformed or unrelated joint must not receive a
                // guessed force direction.
                entries.push(WheelEntry::Skipped(wheel));
                continue;
            }
            let (Some(wheel_state), Some(chassis_state), Some(frame1)) = (
                body_state(&q_state, wheel),
                body_state(&q_state, joint.body1),
                joint.local_basis1(),
            ) else {
                entries.push(WheelEntry::Skipped(wheel));
                continue;
            };
            let Some(axle_world) = revolute_hinge_axis_world(joint, chassis_state.rotation) else {
                entries.push(WheelEntry::Skipped(wheel));
                continue;
            };
            let heading_world = chassis_state.rotation * frame1.as_dquat() * tire.heading_local;
            let omega = (wheel_state.angular_velocity - chassis_state.angular_velocity)
                .dot(axle_world)
                * motor.coordinate_sign();
            // Motor and brake coordinates are relative to the housing, but
            // contact tread speed is relative to the support/world. A wheel
            // locked to a pitching chassis still rotates at the contact.
            let housing_speed =
                chassis_state.angular_velocity.dot(axle_world) * motor.coordinate_sign();
            let drive_torque = match q_ports.p0().get(motor.torque_endpoint()) {
                Ok(port) => port.value,
                Err(_) => {
                    entries.push(WheelEntry::Skipped(wheel));
                    continue;
                }
            };
            let braking = brake_states[&tire.drive_joint];
            let island = islands.mechanism(wheel);
            // A static hold needs the island's measured support and gravity.
            let support_facts = if braking && motor.brake_torque > drive_torque.abs() {
                island.and_then(|island| {
                    let gravity = q_gravity.get(wheel).ok()?.acceleration();
                    let mass = island.mass_kg?;
                    let total_load = *total_loads.get(&island.island)?;
                    (total_load > 0.0).then_some((gravity, mass, total_load))
                })
            } else {
                None
            };
            let hold_support = if let Some((gravity, island_mass, total_load)) = support_facts {
                // The locked brake welds the wheel to its joint's other body.
                let carrier = joint.body1;
                let carrier_moves = q_body_modes
                    .get(carrier)
                    .is_ok_and(|(_, mode, disabled)| *mode == RigidBody::Dynamic && !disabled);
                let braked = contact_inertia(&q_state, &q_inertia, wheel)
                    .map_err(|detail| (wheel, detail))
                    .and_then(|inertia| {
                        if !carrier_moves {
                            return Ok(inertia);
                        }
                        contact_inertia(&q_state, &q_inertia, carrier)
                            .map(|carrier| inertia.welded(carrier))
                            .map_err(|detail| (carrier, detail))
                    });
                match braked {
                    Ok(inertia) => Some(HoldSupport {
                        gravity,
                        island_mass,
                        total_load,
                        inertia,
                        carrier: if carrier_moves { carrier } else { wheel },
                        carrier_load: 0.0,
                    }),
                    Err((body, detail)) => {
                        report_contact_inertia_error(
                            body,
                            detail,
                            holds.as_deref_mut(),
                            faults.as_deref_mut(),
                        );
                        return;
                    }
                }
            } else {
                None
            };
            let other_velocity_at = |other: Option<Entity>, point: DVec3| {
                other
                    .and_then(|entity| body_state(&q_state, entity))
                    .map(|state| state.velocity_at_point(point))
                    .unwrap_or(DVec3::ZERO)
            };

            let mut contacts = Vec::new();
            for pair in collisions.collisions_with(wheel) {
                let wheel_is_body1 = pair.body1 == Some(wheel);
                let wheel_is_body2 = pair.body2 == Some(wheel);
                if !wheel_is_body1 && !wheel_is_body2 {
                    continue;
                }
                let other = if wheel_is_body1 {
                    pair.body2
                } else {
                    pair.body1
                };
                // A retained contact sample cannot keep a retired rigid-body
                // lease alive until native collision cleanup runs. Bodyless
                // static colliders remain valid fixed-world supports.
                if other.is_some_and(|body| !q_body_modes.contains(body)) {
                    continue;
                }
                let support_mode = other.map(|body| {
                    q_body_modes
                        .get(body)
                        .map(|(_, mode, disabled)| (*mode, disabled))
                });
                let support_dynamic = matches!(support_mode, Some(Ok((RigidBody::Dynamic, false))));
                let fixed_support =
                    support_mode.is_none_or(|mode| matches!(mode, Ok((RigidBody::Static, false))));
                let internal_support = other.is_some_and(|body| {
                    island.is_some_and(|island| {
                        islands
                            .mechanism(body)
                            .is_some_and(|other| other.island == island.island)
                    })
                });
                let (support_position, support_rotation) = other
                    .and_then(|body| body_state(&q_state, body))
                    .map_or((DVec3::ZERO, DQuat::IDENTITY), |state| {
                        (state.position, state.rotation.normalize())
                    });
                let support_inertia = match other {
                    Some(body) if support_dynamic && hold_support.is_some() => {
                        match contact_inertia(&q_state, &q_inertia, body) {
                            Ok(inertia) => Some(inertia),
                            Err(detail) => {
                                report_contact_inertia_error(
                                    body,
                                    detail,
                                    holds.as_deref_mut(),
                                    faults.as_deref_mut(),
                                );
                                return;
                            }
                        }
                    }
                    _ => None,
                };
                for manifold in &pair.manifolds {
                    // The contact normal points from collider1 to collider2. Flip
                    // it when the wheel is collider/body1 so the tire sees the
                    // ground-to-wheel support normal.
                    let Some(normal) = crate::contact_normal_for_body(pair, manifold, wheel) else {
                        continue;
                    };
                    let (forward, right) = jointed_contact_plane_basis(
                        heading_world,
                        axle_world,
                        motor.coordinate_sign(),
                        normal,
                    );
                    for point in &manifold.points {
                        // Native impulse already counts delivered momentum once;
                        // the completed master interval converts it to load.
                        let normal_force = lunco_physics::contact_force_from_impulse(
                            f64::from(point.normal_impulse),
                            full_dt,
                        );
                        if !crate::contact_has_positive_load(normal_force) {
                            continue;
                        }
                        // A jointed tire's translational slip is measured at the
                        // wheel hub. The wheel's axial spin is represented exactly
                        // once by `omega` below; measuring at the contact point
                        // would feed suspension/steering angular motion back into
                        // lateral slip. The resulting force still acts at Avian's
                        // saved contact point, so the lever arm remains physical.
                        let contact_velocity = wheel_state.velocity_at_point(wheel_state.position)
                            - other_velocity_at(other, wheel_state.position);
                        let v_long = contact_velocity.dot(forward);
                        let v_lat = contact_velocity.dot(right);
                        let relative_velocity = wheel_state.velocity_at_point(point.point)
                            - other_velocity_at(other, point.point);
                        contacts.push(TireContact {
                            support: other,
                            support_dynamic,
                            fixed_support,
                            internal_support,
                            point: point.point,
                            normal,
                            normal_force,
                            forward,
                            right,
                            v_long,
                            v_lat,
                            relative_velocity,
                            support_position,
                            support_rotation,
                            support_inertia,
                            soil: soils
                                .get(if wheel_is_body1 {
                                    pair.collider2
                                } else {
                                    pair.collider1
                                })
                                .copied(),
                        });
                    }
                }
            }
            // Collision graph insertion order depends on collider admission.
            // Sort the complete physical contact tuple before summing loads or
            // applying forces to the shared wheel body.
            contacts.sort_by(|a, b| {
                let values = |c: &TireContact| {
                    [
                        c.point.x,
                        c.point.y,
                        c.point.z,
                        c.forward.x,
                        c.forward.y,
                        c.forward.z,
                        c.right.x,
                        c.right.y,
                        c.right.z,
                        c.normal_force,
                        c.v_long,
                        c.v_lat,
                    ]
                };
                values(a)
                    .into_iter()
                    .zip(values(b))
                    .map(|(a, b)| a.total_cmp(&b))
                    .find(|order| !order.is_eq())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let total_normal_force = contacts.iter().map(|c| c.normal_force).sum::<f64>();
            entries.push(WheelEntry::Loaded(WheelJob {
                wheel,
                tire: tire.clone(),
                brake_torque: motor.brake_torque,
                coordinate_sign: motor.coordinate_sign(),
                heat_ports: heat_ports.copied(),
                braking,
                drive_torque,
                omega,
                housing_speed,
                axle_world,
                total_normal_force,
                contacts,
                hold_support,
                wheel_position: wheel_state.position,
                wheel_rotation: wheel_state.rotation.normalize(),
                anchor: hold.anchor,
            }));
        }
    }

    // Held wheels on one carrier share its correction by measured load.
    let mut carrier_loads: std::collections::HashMap<Entity, f64> =
        std::collections::HashMap::new();
    for entry in &entries {
        if let WheelEntry::Loaded(job) = entry
            && let Some(hold) = &job.hold_support
        {
            *carrier_loads.entry(hold.carrier).or_default() += job
                .contacts
                .iter()
                .filter(|contact| !contact.internal_support)
                .map(|contact| contact.normal_force)
                .sum::<f64>();
        }
    }
    for entry in &mut entries {
        if let WheelEntry::Loaded(job) = entry
            && let Some(hold) = &mut job.hold_support
        {
            hold.carrier_load = carrier_loads[&hold.carrier];
        }
    }

    // Each wheel's implicit axle balance is independent of every other
    // wheel's. Solve them on the compute pool; `scope` returns results in
    // spawn order, and each result returns to its own entry, so the commit
    // below stays in deterministic wheel order.
    drop(gather_span);
    let solve_span = bevy::log::info_span!("tire_solve_wave").entered();
    let loaded: Vec<(usize, &WheelJob)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
            WheelEntry::Loaded(job) if job.is_loaded() => Some((index, job)),
            _ => None,
        })
        .collect();
    let solved = match bevy::tasks::ComputeTaskPool::try_get() {
        Some(pool) if loaded.len() > 1 => pool.scope(|scope| {
            for (_, job) in &loaded {
                scope.spawn(async move { solve_wheel(job, full_dt) });
            }
        }),
        _ => loaded
            .iter()
            .map(|(_, job)| solve_wheel(job, full_dt))
            .collect(),
    };
    let mut solves: Vec<Option<Result<WheelSolve, String>>> = std::iter::repeat_with(|| None)
        .take(entries.len())
        .collect();
    for ((index, _), solve) in loaded.into_iter().zip(solved) {
        solves[index] = Some(solve);
    }

    drop(solve_span);
    let _commit_span = bevy::log::info_span!("tire_commit").entered();
    for (entry, solve) in entries.into_iter().zip(solves) {
        let job = match entry {
            WheelEntry::Skipped(wheel) => {
                if let Ok((_, _, _, _, _, mut sample, mut hold)) = q_tires.get_mut(wheel) {
                    *sample = Default::default();
                    *hold = ParkingHold::default();
                }
                continue;
            }
            WheelEntry::InvalidMass(wheel) => {
                if let Ok((_, _, _, _, wheel_mass, mut sample, _)) = q_tires.get_mut(wheel) {
                    *sample = Default::default();
                    admitted_wheel_mass(
                        wheel_mass,
                        wheel,
                        holds.as_deref_mut(),
                        faults.as_deref_mut(),
                    );
                }
                return;
            }
            WheelEntry::Loaded(job) => job,
        };
        let wheel = job.wheel;
        let heat_ports = job.heat_ports;
        if let Some(endpoint) = heat_ports.and_then(|ports| ports.contact) {
            if let Ok(mut port) = q_ports.p1().get_mut(endpoint) {
                port.value = if job.is_loaded() { 1.0 } else { 0.0 };
            }
        }
        if let Some(endpoint) = heat_ports.and_then(|ports| ports.fixed_contact) {
            let fixed = job
                .contacts
                .iter()
                .any(|contact| contact.normal_force > 0.0 && contact.fixed_support);
            if let Ok(mut port) = q_ports.p1().get_mut(endpoint) {
                port.value = if fixed { 1.0 } else { 0.0 };
            }
        }
        let solved = match solve {
            // An unloaded wheel publishes no tire work.
            None => {
                if let Ok((_, _, _, _, _, mut sample, mut hold)) = q_tires.get_mut(wheel) {
                    *sample = Default::default();
                    *hold = ParkingHold::default();
                }
                if let Some(endpoint) = heat_ports.and_then(|ports| ports.tire) {
                    if let Ok(mut port) = q_ports.p1().get_mut(endpoint) {
                        port.value = 0.0;
                    }
                }
                continue;
            }
            Some(Ok(solved)) => solved,
            Some(Err(detail)) => {
                if let Ok((_, _, _, _, _, mut sample, _)) = q_tires.get_mut(wheel) {
                    *sample = Default::default();
                }
                if let Some(holds) = holds.as_deref_mut() {
                    holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                }
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "physics-wheel-step-invalid",
                        Some(wheel),
                        "wheel mechanical step",
                        detail,
                    );
                }
                return;
            }
        };
        if let Ok((_, _, _, _, _, mut sample, mut hold)) = q_tires.get_mut(wheel) {
            *sample = solved.sample;
            if hold.anchor != solved.anchor {
                hold.anchor = solved.anchor;
            }
        }
        pending.extend(solved.forces);
        if let Some(endpoint) = heat_ports.and_then(|heat| heat.tire)
            && let Ok(mut port) = q_ports.p1().get_mut(endpoint)
        {
            port.value = solved.tire_heat;
        }
    }

    if let Err(error) = lunco_physics::prepare_force_batch(&bodies.p2(), &pending, force_scratch) {
        crate::report_wheel_force_error(
            &mut commands,
            error,
            holds.as_deref_mut(),
            faults.as_deref_mut(),
            physics_time.as_deref_mut(),
        );
        return;
    }
    if let Err(error) = lunco_physics::apply_force_batch(&mut bodies.p0(), &pending) {
        crate::report_wheel_force_error(
            &mut commands,
            error,
            holds.as_deref_mut(),
            faults.as_deref_mut(),
            physics_time.as_deref_mut(),
        );
    }
}

/// One wheel visited by the tire owner, in deterministic wheel order.
enum WheelEntry {
    /// Visited, but its topology or state does not admit a tire force.
    Skipped(Entity),
    /// Its mass is not admissible; the tire owner holds physics here.
    InvalidMass(Entity),
    Loaded(WheelJob),
}

/// Island support for a braked wheel's static hold.
#[derive(Clone, Copy)]
struct HoldSupport {
    gravity: DVec3,
    island_mass: f64,
    /// Measured support load of the whole joint island, N.
    total_load: f64,
    /// Wheel and carrier as the one rigid body the locked brake makes of them.
    /// Every other joint of the island only stiffens the contact, so this
    /// inertia never overstates the mass the patch can correct.
    inertia: ContactInertia,
    /// Body shared with the other wheels braked against it.
    carrier: Entity,
    /// Load on every held wheel of that carrier, N.
    carrier_load: f64,
}

/// Everything one wheel's axle solve reads, captured from the World.
struct WheelJob {
    wheel: Entity,
    tire: JointedWheelTire,
    brake_torque: f64,
    coordinate_sign: f64,
    heat_ports: Option<crate::WheelHeatPorts>,
    braking: bool,
    drive_torque: f64,
    omega: f64,
    housing_speed: f64,
    axle_world: DVec3,
    total_normal_force: f64,
    contacts: Vec<TireContact>,
    hold_support: Option<HoldSupport>,
    wheel_position: DVec3,
    wheel_rotation: DQuat,
    /// Hold anchor left by the preceding step.
    anchor: Option<ParkingAnchor>,
}

impl WheelJob {
    fn is_loaded(&self) -> bool {
        self.total_normal_force > 0.0 && !self.contacts.is_empty()
    }

    /// Displacement of the held patch point from its anchor on `contact`'s
    /// support, m.
    fn anchor_offset(&self, contact: &TireContact) -> Option<DVec3> {
        let anchor = self
            .anchor
            .filter(|anchor| anchor.support == contact.support)?;
        let patch = self.wheel_position + self.wheel_rotation * anchor.wheel_point?;
        Some(patch - (contact.support_position + contact.support_rotation * anchor.support_point))
    }

    /// Anchor for the next step of a patch that held through this one: the
    /// present anchor while its support still carries the wheel, otherwise the
    /// load centre of the contacts on the most loaded support.
    fn held_anchor(&self) -> Option<ParkingAnchor> {
        let external = || self.contacts.iter().filter(|c| !c.internal_support);
        if let Some(anchor) = self.anchor
            && external().any(|contact| contact.support == anchor.support)
        {
            return Some(anchor);
        }
        let first = external().reduce(|a, b| {
            if b.normal_force > a.normal_force {
                b
            } else {
                a
            }
        })?;
        let (moment, load) = external()
            .filter(|contact| contact.support == first.support)
            .fold((DVec3::ZERO, 0.0), |(moment, load), contact| {
                (
                    moment + contact.point * contact.normal_force,
                    load + contact.normal_force,
                )
            });
        let point = moment / load;
        Some(ParkingAnchor {
            support: first.support,
            support_point: first.support_rotation.inverse() * (point - first.support_position),
            wheel_point: Some(self.wheel_rotation.inverse() * (point - self.wheel_position)),
        })
    }
}

/// A solved wheel's published sample, tire work and contact reactions.
struct WheelSolve {
    sample: crate::WheelForceSample,
    tire_heat: f64,
    forces: Vec<lunco_physics::BodyForce>,
    /// Hold anchor for the next step; `None` when the patch is not held.
    anchor: Option<ParkingAnchor>,
}

/// Solve one loaded wheel's implicit axle step and distribute its contact
/// reactions. Reads only the captured job, so wheels solve independently.
fn solve_wheel(job: &WheelJob, full_dt: f64) -> Result<WheelSolve, String> {
    let _span = bevy::log::info_span!("tire_solve_wheel").entered();
    let WheelJob {
        wheel,
        ref tire,
        brake_torque,
        coordinate_sign,
        braking,
        drive_torque,
        omega,
        housing_speed,
        axle_world,
        total_normal_force,
        ref contacts,
        hold_support,
        ..
    } = *job;
    // Each compute thread evaluates the contact law on its own prepared
    // kernel; every evaluation re-seeds its algebraic solve.
    let soil_model = (contacts.iter().any(|contact| contact.soil.is_some())
        && !tire.soil_side_force_curve.knots.is_empty())
    .then(crate::soil_modelica::SoilModelica::thread_prepared)
    .flatten();
    let responses: Vec<_> = contacts
        .iter()
        .map(|contact| {
            crate::soil_tire::PatchResponse::new(
                tire.lateral_stiffness_graph,
                &tire.soil_side_force_curve,
                contact.soil.as_ref(),
                contact.normal_force,
                total_normal_force,
                tire.radius,
                tire.width,
                contact.v_long,
                contact.v_lat,
                tire.min_validated_speed,
                tire.friction_mu,
                if contact.soil.is_some() {
                    soil_model
                } else {
                    None
                },
            )
        })
        .collect();
    let angle = |contact: &TireContact, tread: f64| {
        libm::atan2(
            -contact.v_lat,
            contact
                .v_long
                .abs()
                .max(tread.abs())
                .max(tire.slip_denominators.lateral_mps),
        )
    };
    let brake_limit = if braking { brake_torque } else { 0.0 };
    let minimum_slip_speed = tire
        .slip_denominators
        .minimum(drive_torque != 0.0 || brake_limit > 0.0);
    let patch = |i: usize, w: f64| {
        let contact = &contacts[i];
        let tread = (w + housing_speed) * tire.radius;
        let denom = contact
            .v_long
            .abs()
            .max(tread.abs())
            .max(minimum_slip_speed);
        let long = tire.slip_stiffness
            * (contact.normal_force / total_normal_force)
            * ((tread - contact.v_long) / denom);
        responses[i].wrench(tread, long, angle(contact, tread), tire.friction_mu)
    };
    let traction_bound = tire.radius * tire.friction_mu * total_normal_force
        + responses
            .iter()
            .map(|p| p.rolling_moment_limit)
            .sum::<f64>();
    let step = solve_axle_step_with_roundoff(
        omega,
        tire.axle_inertia,
        tire.bearing_damping,
        drive_torque,
        brake_limit,
        traction_bound,
        full_dt,
        |w| {
            contacts
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    let (fx, _, moment) = patch(i, w);
                    fx * tire.radius + moment
                })
                .sum()
        },
        |w| {
            contacts
                .iter()
                .enumerate()
                .map(|(i, contact)| {
                    responses[i].axle_roundoff(
                        w,
                        housing_speed,
                        tire.radius,
                        contact.v_long,
                        contact.v_lat,
                        minimum_slip_speed,
                        tire.slip_denominators.lateral_mps,
                        tire.slip_stiffness * (contact.normal_force / total_normal_force),
                        tire.friction_mu,
                    )
                })
                .sum()
        },
    )
    .map_err(|detail| {
        let contact_inputs = contacts
            .iter()
            .zip(&responses)
            .map(|(contact, response)| {
                (
                    contact.normal_force,
                    contact.v_long,
                    contact.v_lat,
                    response.is_soil(),
                )
            })
            .collect::<Vec<_>>();
        format!(
            "{detail}; speed={omega:e} rad/s, inertia={:e} kg m², bearing={:e}, drive={drive_torque:e} N m, brake_limit={brake_limit:e} N m, traction_bound={traction_bound:e} N m, load={total_normal_force:e} N, radius={:e} m, mu={:e}, slip_stiffness={:e}, min_slip_speed={minimum_slip_speed:e} m/s, min_validated_speed={:e} m/s, lateral_graph={:?}, contacts(load_N,v_long_mps,v_lat_mps,soil)={contact_inputs:?}, housing_speed={housing_speed:e} rad/s, dt={full_dt:e} s",
            tire.axle_inertia,
            tire.bearing_damping,
            tire.radius,
            tire.friction_mu,
            tire.slip_stiffness,
            tire.min_validated_speed,
            tire.lateral_stiffness_graph,
        )
    })?;
    let mut sample = crate::WheelForceSample {
        normal_n: total_normal_force,
        drive_torque_nm: drive_torque,
        ..Default::default()
    };
    let mut forces = Vec::with_capacity(contacts.len() * 2);
    let mut tire_heat = 0.0;
    // The patch holds if the axle ends the step locked and every external
    // contact stayed inside its friction and brake limits. The measured axle
    // speed of a locked wheel is solver residue, which the first interval of
    // the step stops.
    let mut holding = hold_support.is_some()
        && step
            .intervals
            .iter()
            .rfind(|interval| interval.duration > 0.0)
            .is_some_and(|interval| interval.start_speed == 0.0 && interval.speed == 0.0);
    for (i, contact) in contacts.iter().enumerate() {
        let static_hold = if let Some(hold) = hold_support
            && !contact.internal_support
        {
            let parking = parking_brake_force(
                &ParkingContact {
                    gravity: hold.gravity,
                    normal: contact.normal,
                    normal_force: contact.normal_force,
                    supported_mass: hold.island_mass * contact.normal_force / hold.total_load,
                    load_share: contact.normal_force / hold.carrier_load,
                    friction_mu: tire.friction_mu,
                    brake_force: (brake_torque - drive_torque.abs()) / tire.radius
                        * contact.normal_force
                        / total_normal_force,
                    slip_velocity: contact.relative_velocity,
                    anchor_offset: job.anchor_offset(contact),
                },
                |direction| {
                    // Every carrier of the island may push the same support,
                    // so its share is this contact's part of the island load.
                    hold.inertia.compliance(contact.point, direction)
                        + contact.support_inertia.map_or(0.0, |support| {
                            support.compliance(contact.point, direction) * hold.total_load
                                / hold.carrier_load
                        })
                },
                full_dt,
            );
            holding &= parking.holding;
            Some(parking.force)
        } else {
            None
        };
        let share = contact.normal_force / total_normal_force;
        sample.sinkage_m += share * responses[i].sinkage_m;
        sample.lateral_speed_mps += share * contact.v_lat;
        let mut force = DVec3::ZERO;
        let mut rolling_moment = 0.0;
        for interval in step.intervals.iter().filter(|s| s.duration > 0.0) {
            let fraction = interval.duration / full_dt;
            sample.slip_angle_rad += share
                * fraction
                * if responses[i].is_soil() {
                    libm::atan2(-contact.v_lat, contact.v_long.abs())
                } else {
                    angle(contact, (interval.speed + housing_speed) * tire.radius)
                };
            if let Some(hold) = static_hold
                && interval.start_speed == 0.0
                && interval.speed == 0.0
            {
                force += hold * fraction;
                tire_heat -= hold.dot(contact.relative_velocity) * fraction;
            } else {
                let (long, lat, moment) = patch(i, interval.speed);
                rolling_moment += fraction * moment;
                force += (contact.forward * long + contact.right * lat) * fraction;
                tire_heat += fraction
                    * (long * ((interval.speed + housing_speed) * tire.radius - contact.v_long)
                        - lat * contact.v_lat
                        + moment * (interval.speed + housing_speed));
            }
        }
        // The axle owner wakes the island for drive effort and brake
        // changes. The patch is a contact reaction on both bodies.
        sample.rolling_moment_nm += rolling_moment;
        sample.longitudinal_n += force.dot(contact.forward);
        sample.lateral_n += force.dot(contact.right);
        sample.lateral_dissipation_w -= force.dot(contact.right) * contact.v_lat;
        let rolling_torque = -axle_world * coordinate_sign * rolling_moment;
        forces.push(lunco_physics::BodyForce {
            local_force: DVec3::ZERO,
            body: wheel,
            force,
            point: Some(lunco_spatial::coords::GridPos(contact.point)),
            torque: rolling_torque,
            wake: false,
        });
        // A dynamic support receives the opposite tangential force at
        // the identical world point. Static, kinematic and disabled
        // supports prescribe their motion and exchange momentum with
        // that external constraint rather than a native accumulator.
        if let Some(support) = contact.support
            && contact.support_dynamic
        {
            forces.push(lunco_physics::BodyForce {
                local_force: DVec3::ZERO,
                body: support,
                force: -force,
                point: Some(lunco_spatial::coords::GridPos(contact.point)),
                torque: -rolling_torque,
                wake: false,
            });
        }
    }
    Ok(WheelSolve {
        sample,
        tire_heat,
        forces,
        anchor: if holding { job.held_anchor() } else { None },
    })
}

#[cfg(test)]
mod tests {
    use super::{add_external_support_load, admitted_wheel_mass};
    use avian3d::prelude::ComputedMass;
    use bevy::prelude::Entity;
    use std::collections::HashMap;

    #[test]
    fn parking_support_load_includes_native_and_body_contacts_but_excludes_internal_contacts() {
        let rover = Entity::from_raw_u32(1).unwrap();
        let other = Entity::from_raw_u32(2).unwrap();
        let mut loads = HashMap::new();
        // Shared tire, native-material wheel, and chassis support respectively.
        for load in [100.0, 200.0, 100.0] {
            add_external_support_load(&mut loads, rover, None, load);
        }
        // A contact between bodies in one joint island cannot support it.
        add_external_support_load(&mut loads, rover, Some(rover), 500.0);
        add_external_support_load(&mut loads, other, None, 50.0);
        add_external_support_load(&mut loads, rover, None, 0.0);
        assert_eq!(loads[&rover].iter().sum::<f64>(), 400.0);
        assert_eq!(loads[&other].iter().sum::<f64>(), 50.0);
        assert_eq!(100.0 / loads[&rover].iter().sum::<f64>(), 0.25);
    }

    #[test]
    fn parking_invalid_wheel_mass_holds_and_reports_without_panicking() {
        let wheel = Entity::from_raw_u32(3).unwrap();
        let mut holds = lunco_physics::PhysicsHolds::default();
        let mut faults = lunco_core::RuntimeFaults::default();
        assert!(admitted_wheel_mass(None, wheel, Some(&mut holds), Some(&mut faults)).is_none());
        assert!(holds.holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE));
        let fault = faults.first.as_ref().unwrap();
        assert_eq!(fault.kind, "physics-wheel-mass-invalid");
        assert_eq!(fault.entity, Some(wheel));
        assert!(fault.detail.contains("finite and positive"));

        let mass = ComputedMass::new(25.0);
        assert_eq!(
            admitted_wheel_mass(Some(&mass), wheel, None, None),
            Some(25.0)
        );
    }
}
