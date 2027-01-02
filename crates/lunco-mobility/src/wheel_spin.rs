//! # Tire Spin Integrator
//!
//! Raycast wheels are kinematic proxies — the chassis dynamics live on the
//! parent rigid body, so the wheel mesh carries no angular velocity of its own.
//! This module gives each tire a real rotational state so the spin you *see*
//! matches the physics the rover is actually experiencing.

use avian3d::prelude::*;
use bevy::prelude::*;
use lunco_port_core::InputPorts;
use lunco_spatial::coords::{GridPos, GridRot, VehicleFrame};

use crate::wheel_kinematics::{body_point_velocity, wheel_heading, wheel_hub_pose};
use crate::{Suspension, WheelBodyMount, WheelRaycast};

/// Integrates realistic tire spin and drives the visual wheel rotation.
///
/// The spin tracks ground speed when rolling, breaks loose into wheelspin when
/// drive torque exceeds traction, locks into a skid under braking, and
/// free-spins from applied torque when the rover is airborne.
///
/// **Model** — per wheel we integrate the axle angular velocity `ω` from a torque
/// balance `I·ω̇ = τ_drive + τ_brake − τ_traction − τ_bearing`. Every coefficient
/// is read from the USD wheel component (mass, friction, and tire) — see
/// `setup_raycast_wheel` — so the spin you see is grounded in the authored data:
/// - `I = ½·m·r²` — solid-disk inertia from USD `physxVehicleWheel:mass` and radius.
/// - `τ_drive` is the solved physical torque published by the authored
///   mechanical network; there is no Rust-side motor curve or command clamp.
/// - **Grounded**: the contact slip `(ω·r − v)` is resisted by tire grip with a
///   stiff longitudinal stiffness, capped by the Coulomb limit `μ·N`. Below the
///   limit the wheel grips (`ω → v/r`, solved implicitly for unconditional
///   stability); above it the tire breaks loose and `ω` runs away from `v/r`
///   (visible wheelspin or lock-up skid). This is the standard slip-ratio model.
/// - **Airborne**: no contact → no traction; `ω` spins up under `τ_drive` and
///   bleeds off through bearing drag.
/// - **Braking**: brake torque opposes the spin and, when it beats the available
///   traction, locks the tire into a skid while the chassis keeps moving.
///
/// The integrated angle is published as the wheel's axle state; see
/// [`crate::wheel_axle`] for how every World poses the mesh from it.
pub(crate) fn update_wheel_spin(
    mut q_wheels: Query<
        (
            Entity,
            &mut WheelRaycast,
            &RayHits,
            &Suspension,
            &WheelBodyMount,
            Option<&crate::WheelHeatPorts>,
        ),
        Without<lunco_core::SimulationObjectPaused>,
    >,
    mut q_ports: ParamSet<(
        Query<&lunco_port_core::Port>,
        Query<&mut lunco_port_core::Port>,
    )>,
    q_chassis: Query<
        (
            &LinearVelocity,
            &AngularVelocity,
            &Position,
            &Rotation,
            &ComputedCenterOfMass,
            Option<&InputPorts>,
            &RigidBody,
            // Client proxies are Kinematic with avian velocity zeroed; their real
            // ground speed arrives via this delivered hint (set by `interpolate_proxies`).
            Option<&lunco_core_session::ReplicatedChassisMotion>,
        ),
        // The wheel body owner is resolved from authored topology and carried by
        // `WheelBodyMount`. A raycast wheel may be nested under a visual or
        // suspension carrier, so its ECS parent is not a physics ownership edge.
        (With<RigidBody>, Without<RigidBodyDisabled>),
    >,
    q_child_of: Query<&ChildOf>,
    q_inputs: Query<&InputPorts>,
    q_collider_owners: Query<&ColliderOf>,
    soils: crate::soil_tire::SoilSurfaces,
    // THE FIXED CLOCK BY TYPE, NOT BY PLACEMENT. This integrator is only correct
    // on a fixed step (the implicit grip solve and the `τ = I·ω/dt` servo/brake
    // targets are all written against a constant `dt`), so it asks for
    // `Time<Fixed>` rather than the ambient generic clock. Registering it into
    // `Update` — where the generic clock is the variable-dt render clock — now
    // fails to compile instead of silently integrating with a frame-rate-dependent
    // step.
    time: Res<Time<Fixed>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
) {
    use std::f64::consts::TAU;

    let dt = time.delta_secs_f64();
    if dt <= 0.0 {
        return;
    }
    for (entity, mut wheel, hits, suspension, mount, heat_ports) in q_wheels.iter_mut() {
        // The axle is an independent mechanical state owned by its carrier's
        // admission. Preserve state and published samples while that owner is
        // disabled, including object suspension and readiness transitions.
        if !q_chassis.contains(mount.body) {
            continue;
        }
        // A ray can report a zero-normal hit when its origin is inside a
        // collider. Suspension rejects that as non-contact; the spin solver
        // must use the same contact selection or it will solve grip against a
        // fabricated flat normal for one tick at the terrain transition.
        let contact = hits.iter_sorted().find(|hit| {
            let support = crate::raycast_travel::support_body(hit.entity, &q_collider_owners);
            hit.normal.is_finite()
                && hit.normal.length_squared() > 1.0e-12
                && support != mount.body
                && q_chassis.contains(support)
        });

        // All dynamics coefficients are USD-derived (stored on the component).
        let Some(r) = (wheel.wheel_radius.is_finite() && wheel.wheel_radius > 0.0)
            .then_some(wheel.wheel_radius)
        else {
            continue;
        };
        // A vehicle that follows the host has no wheel loads, motor torques or
        // contacts of its own here, so there is no axle balance to solve: each
        // wheel rolls with the speed of its own hub. That is the speed at which the
        // vehicle moves on THIS peer: after a late snapshot it catches up with the
        // host, and with the host's speed the wheels would slide meanwhile.
        if let Ok((lin, ang, pos, rot, center_of_mass, _, RigidBody::Kinematic, Some(_))) =
            q_chassis.get(mount.body)
        {
            let wheel_local_rotation = mount.local.rotation * wheel.heading_rotation;
            let chassis_rot = GridRot(rot.0.as_dquat());
            let (hub_pos, _) = wheel_hub_pose(
                GridPos(pos.0),
                chassis_rot,
                mount.local.translation,
                wheel_local_rotation,
            );
            let Some((wheel_forward, _)) = wheel_heading(
                chassis_rot,
                wheel_local_rotation,
                wheel.axle_axis,
                wheel.heading_axis,
            ) else {
                continue;
            };
            let hub_velocity = body_point_velocity(
                lin.0.as_dvec3(),
                ang.0.as_dvec3(),
                hub_pos,
                GridPos(pos.0),
                chassis_rot,
                center_of_mass.0.as_dvec3(),
            );
            let speed = hub_velocity.dot(wheel_forward) / r;
            if speed.is_finite() {
                wheel.spin_velocity = speed;
                wheel.spin_angle = (wheel.spin_angle + speed * dt).rem_euclid(TAU);
                if let Ok(mut speed_port) = q_ports.p1().get_mut(wheel.speed_port) {
                    speed_port.value = speed;
                }
            }
            continue;
        }
        let Some(inertia) = wheel.axle_inertia() else {
            continue;
        };
        let k_slip = wheel.slip_stiffness;
        let c_bearing = wheel.bearing_damping;
        let friction_mu = wheel.friction_mu;

        let Some(tau_drive) = ({
            let q_read_ports = q_ports.p0();
            q_read_ports
                .get(wheel.drive_port)
                .ok()
                .map(|port| port.value)
        }) else {
            continue;
        };

        // Ground speed at the contact patch, split on the wheel's own axes in the
        // ACTUAL contact plane. Both components are needed here now, not just the
        // longitudinal one: this system is where the tire force is decided.
        let mut v_long = 0.0;
        let mut v_lat = 0.0;
        // The contact basis, kept so the force can be rebuilt in world axes below.
        let mut basis = (VehicleFrame::FORWARD_LOCAL, VehicleFrame::RIGHT_LOCAL);
        // The brake is a VESSEL command, so it is resolved by walking to the
        // vessel rather than read off whatever body this wheel hangs from — see
        // `owning_input_ports`. The chassis fetch below stays the carrier's,
        // because that IS the body whose motion sets the contact-patch velocity.
        let braking = lunco_port_core::owning_input_ports(entity, &q_child_of, &q_inputs)
            .map(|c| c.brake_active)
            .unwrap_or(false);
        if let Ok((lin, ang, pos, rot, center_of_mass, _inputs, body, motion)) =
            q_chassis.get(mount.body)
        {
            // Source the chassis velocity from wherever this peer's chassis
            // actually gets its motion: live avian velocity on a Dynamic body
            // (host / the owned rover), or the delivered snapshot hint on a
            // Kinematic proxy (whose avian velocity is force-zeroed). Without the
            // hint branch a replicated rover rolls visibly across the ground with
            // dead, non-spinning wheels.
            let (vlin, vang) = if matches!(body, RigidBody::Kinematic) {
                let Some(motion) = motion else {
                    continue;
                };
                (motion.lin, motion.ang)
            } else {
                (lin.0.as_dvec3(), ang.0.as_dvec3())
            };
            // Reconstruct the hub in the grid-absolute physics frame from the
            // resolved body pose and authored body-local mount —
            // never from `global_tf.translation()`, whose render frame drifted
            // the slip lever once the rover drove off origin (CQ-201).
            let wheel_local_rotation = mount.local.rotation * wheel.heading_rotation;
            let (hub_pos, hub_rot) = wheel_hub_pose(
                GridPos(pos.0),
                GridRot(rot.0.as_dquat()),
                mount.local.translation,
                wheel_local_rotation,
            );
            let Some((wheel_forward, wheel_right)) = wheel_heading(
                GridRot(rot.0.as_dquat()),
                wheel_local_rotation,
                wheel.axle_axis,
                wheel.heading_axis,
            ) else {
                continue;
            };
            // Decompose in the CONTACT plane (the contact normal), not a flat
            // wheel basis — the same basis `apply_wheel_drive` applies the force
            // in, so a leaning or side-sloped wheel splits slip correctly.
            if let Some(hit) = contact {
                let contact_pos =
                    wheel.contact_point(hub_pos.0, hub_rot.0, suspension.rest_length, &hit);
                let carrier_vel = body_point_velocity(
                    vlin,
                    vang,
                    GridPos(contact_pos),
                    GridPos(pos.0),
                    GridRot(rot.0.as_dquat()),
                    center_of_mass.0.as_dvec3(),
                );
                let support = crate::raycast_travel::support_body(hit.entity, &q_collider_owners);
                let (
                    support_lin,
                    support_ang,
                    support_pos,
                    support_rot,
                    support_com,
                    _,
                    support_body,
                    support_motion,
                ) = q_chassis
                    .get(support)
                    .expect("contact support was resolved from this motion query");
                let (support_lin, support_ang) = match (support_body, support_motion) {
                    (RigidBody::Kinematic, Some(motion)) => (motion.lin, motion.ang),
                    _ => (support_lin.0.as_dvec3(), support_ang.0.as_dvec3()),
                };
                let support_vel = body_point_velocity(
                    support_lin,
                    support_ang,
                    GridPos(contact_pos),
                    GridPos(support_pos.0),
                    GridRot(support_rot.0.as_dquat()),
                    support_com.0.as_dvec3(),
                );
                let contact_vel = carrier_vel - support_vel;
                basis =
                    crate::contact_plane_basis(wheel_forward, wheel_right, hit.normal.as_dvec3());
                v_long = contact_vel.dot(basis.0);
                v_lat = contact_vel.dot(basis.1);
            }
        }

        let on_ground =
            crate::contact_has_positive_load(wheel.last_normal_force) && contact.is_some();
        let load = if on_ground {
            wheel.last_normal_force
        } else {
            0.0
        };
        let response = crate::soil_tire::PatchResponse::new(
            wheel.lateral_stiffness_graph,
            &wheel.soil_side_force_curve,
            contact.and_then(|hit| soils.get(hit.entity)),
            load,
            load,
            r,
            wheel.wheel_width,
            v_long,
            v_lat,
            wheel.min_validated_speed,
            friction_mu,
            if !wheel.soil_side_force_curve.knots.is_empty() {
                crate::soil_modelica::SoilModelica::thread_prepared()
            } else {
                None
            },
        );
        let brake_limit = if braking { wheel.brake_torque_max } else { 0.0 };
        let minimum_slip_speed = wheel
            .slip_denominators
            .minimum(tau_drive != 0.0 || brake_limit > 0.0);
        let patch = |omega: f64| {
            let tread = omega * r;
            let denom = v_long.abs().max(tread.abs()).max(minimum_slip_speed);
            let angle = libm::atan2(
                -v_lat,
                v_long
                    .abs()
                    .max(tread.abs())
                    .max(wheel.slip_denominators.lateral_mps),
            );
            response.wrench(
                tread,
                k_slip * ((tread - v_long) / denom),
                angle,
                friction_mu,
            )
        };
        let traction_bound = r * friction_mu * load + response.rolling_moment_limit;
        let step = crate::solve_axle_step_with_roundoff(
            wheel.spin_velocity,
            inertia,
            c_bearing,
            tau_drive,
            brake_limit,
            traction_bound,
            dt,
            |omega| {
                let (fx, _, moment) = patch(omega);
                fx * r + moment
            },
            |omega| {
                response.axle_roundoff(
                    omega,
                    0.0,
                    r,
                    v_long,
                    v_lat,
                    minimum_slip_speed,
                    wheel.slip_denominators.lateral_mps,
                    k_slip,
                    friction_mu,
                )
            },
        );
        let step = match step {
            Ok(step) => step,
            Err(detail) => {
                if let Some(holds) = holds.as_deref_mut() {
                    holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                }
                if let Some(faults) = faults.as_deref_mut() {
                    let detail = format!(
                        "{detail}; speed={:e} rad/s, inertia={inertia:e} kg m², bearing={c_bearing:e}, drive={tau_drive:e} N m, brake_limit={brake_limit:e} N m, traction_bound={traction_bound:e} N m, load={load:e} N, radius={r:e} m, mu={friction_mu:e}, slip_stiffness={k_slip:e}, min_slip_speed={minimum_slip_speed:e} m/s, min_validated_speed={:e} m/s, lateral_graph={:?}, soil={}, v_long={v_long:e} m/s, v_lat={v_lat:e} m/s, dt={dt:e} s",
                        wheel.spin_velocity,
                        wheel.min_validated_speed,
                        wheel.lateral_stiffness_graph,
                        response.is_soil(),
                    );
                    if faults.raise(
                        "physics-wheel-step-invalid",
                        Some(entity),
                        "wheel mechanical step",
                        &detail,
                    ) {
                        error!("[wheel] {detail}");
                    }
                }
                return;
            }
        };
        let w = step.speed;
        let mut f_long = 0.0;
        let mut f_lat = 0.0;
        let mut rolling_moment = 0.0;
        let mut bearing_heat = 0.0;
        let mut brake_heat = 0.0;
        let mut tire_heat = 0.0;
        for interval in step.intervals.into_iter().filter(|s| s.duration > 0.0) {
            let weight = interval.duration / dt;
            let (long, lat, moment) = patch(interval.speed);
            rolling_moment += weight * moment;
            f_long += weight * long;
            f_lat += weight * lat;
            bearing_heat += weight * c_bearing * interval.speed * interval.speed;
            brake_heat -=
                weight * interval.brake_torque * (interval.start_speed + interval.speed) * 0.5;
            tire_heat += weight
                * (long * (interval.speed * r - v_long) - lat * v_lat + moment * interval.speed);
        }
        wheel.spin_velocity = w;
        wheel.spin_angle = (wheel.spin_angle + w * dt).rem_euclid(TAU);
        if let Ok(mut speed_port) = q_ports.p1().get_mut(wheel.speed_port) {
            speed_port.value = w;
        }
        // Powers use the very same implicit stage and force pair as the axle
        // balance. The backward-Euler kinetic-energy residual is numerical and
        // is deliberately excluded from these physical heat rates.
        if let Some(heat) = heat_ports {
            let mut ports = q_ports.p1();
            for (endpoint, value) in [
                (Some(heat.bearing), bearing_heat),
                (Some(heat.brake), brake_heat),
                (heat.tire, tire_heat),
                (heat.contact, if on_ground { 1.0 } else { 0.0 }),
            ] {
                if let Some(endpoint) = endpoint {
                    if let Ok(mut port) = ports.get_mut(endpoint) {
                        port.value = value;
                    }
                }
            }
        }
        wheel.tire_force = basis.0 * f_long + basis.1 * f_lat;
        wheel.tire_rolling_torque = basis.1 * rolling_moment;
    }
}

#[cfg(test)]
mod tests {
    use super::update_wheel_spin;
    use crate::{Suspension, WheelBodyMount, WheelRaycast};
    use avian3d::prelude::*;
    use bevy::math::DVec3;
    use bevy::prelude::*;
    use bevy::time::{Time, TimePlugin, TimeUpdateStrategy};
    use lunco_port_core::OutputPorts;
    use std::time::Duration;

    /// Put a test app on the SAME clock the product runs on: fixed steps of
    /// exactly `dt`.
    ///
    /// ⚠ It does NOT guarantee one tick per `app.update()` — the accumulator is
    /// filled by the frame that just ran, so the first update runs `FixedUpdate`
    /// zero times. A test that asserts on a specific NUMBER of ticks must drive
    /// the schedule itself (see `run_raycast_spin`); a test that only wants a
    /// steady state can loop updates and ignore the off-by-one.
    ///
    /// `update_wheel_spin` reads `Time<Fixed>` and is registered in `FixedUpdate`,
    /// so a test that pokes the generic clock and registers into `Update` exercises
    /// a path the vehicle never takes. `TimeUpdateStrategy::ManualDuration` pins the
    /// real-clock advance and `Time::<Fixed>` is matched to it, so every step that
    /// runs is exactly `dt` — deterministic, and `dt` is explicit at every call
    /// site. This is how every other physics test in the workspace drives the
    /// fixed schedule (see `lunco_physics::joint` tests).
    fn app_on_fixed_clock(dt: f64) -> App {
        let mut app = App::new();
        app.add_plugins(TimePlugin);
        app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f64(dt)));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            dt,
        )));
        app
    }

    #[test]
    fn wheel_inertia_rejects_unprojected_values_instead_of_using_a_floor() {
        assert_eq!(WheelRaycast::default().axle_inertia(), None);

        let wheel = WheelRaycast {
            wheel_radius: 0.5,
            mass: 8.0,
            moment_of_inertia: 0.0,
            ..default()
        };
        assert_eq!(wheel.axle_inertia(), Some(1.0));
    }

    /// Drive `update_wheel_spin` one tick on a single grounded raycast wheel and
    /// return the resulting axle `spin_velocity`.
    ///
    /// The chassis is a Dynamic body at avian `Position`/`Rotation` = origin/identity
    /// with angular velocity `ang`. The wheel is a `ChildOf` the chassis with
    /// chassis-local transform `wheel_local`; its **`GlobalTransform.translation`** is
    /// `wheel_gtf_translation`, which varies independently from the hub's
    /// simulation pose. The spin must depend only on the body pose and mount.
    fn run_raycast_spin(ang: DVec3, wheel_local: Vec3, wheel_gtf_translation: Vec3) -> f64 {
        run_wheel(ang, wheel_local, wheel_gtf_translation, None)
    }

    /// With `followed`, the chassis is a proxy that moves like this on the client
    /// and a wheel without any load. The host reports twice that motion, as while
    /// the client catches up.
    fn run_wheel(
        ang: DVec3,
        wheel_local: Vec3,
        wheel_gtf_translation: Vec3,
        followed: Option<lunco_core_session::ReplicatedChassisMotion>,
    ) -> f64 {
        // dt = 0.1 s, chosen so the expected gripped ω below is exact arithmetic
        // (inertia/dt = 10). One fixed tick per `app.update()`.
        let mut app = app_on_fixed_clock(0.1);

        // A real solved drive endpoint is required even for zero torque. The
        // projection never substitutes a missing endpoint with a Rust default.
        let port = app
            .world_mut()
            .spawn(lunco_port_core::Port { value: 0.0 })
            .id();
        let support = app
            .world_mut()
            .spawn((
                RigidBody::Static,
                Position(DVec3::ZERO),
                Rotation::default(),
                LinearVelocity::ZERO,
                AngularVelocity::ZERO,
                ComputedCenterOfMass::default(),
            ))
            .id();
        let chassis = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position(DVec3::ZERO),
                Rotation::default(),
                ComputedCenterOfMass::default(),
                LinearVelocity(Vec3::ZERO),
                AngularVelocity(ang.as_vec3()),
                OutputPorts::default(),
            ))
            .id();
        if let Some(motion) = followed {
            app.world_mut().entity_mut(chassis).insert((
                RigidBody::Kinematic,
                LinearVelocity(motion.lin.as_vec3()),
                AngularVelocity(motion.ang.as_vec3()),
                lunco_core_session::ReplicatedChassisMotion {
                    lin: motion.lin * 2.0,
                    ang: motion.ang * 2.0,
                },
            ));
        }
        app.world_mut().spawn((
            WheelRaycast {
                suspension_port: port,
                drive_port: port,
                speed_port: port,
                heading_port: port,
                heading_axis: DVec3::Y,
                axle_axis: DVec3::X,
                heading_rotation: bevy::math::DQuat::IDENTITY,
                wheel_radius: 0.5,
                wheel_width: 0.28,
                visual_mount_basis: Some(Quat::from_rotation_arc(Vec3::Y, Vec3::X)),
                // Positive load with a valid native hit; a proxy never has one.
                last_normal_force: if followed.is_some() { 0.0 } else { 100.0 },
                spin_angle: 0.0,
                spin_velocity: 0.0,
                mass: 8.0,
                moment_of_inertia: 1.0, // overrides ½mr² ⇒ inertia = 1.0 (clean)
                bearing_damping: 0.0,
                friction_mu: 1.0,
                slip_stiffness: 1000.0,
                lateral_stiffness_graph: crate::TireLateralStiffnessGraph {
                    minimum_normalized_load: 1.0,
                    max_stiffness: 4_000.0,
                    rest_load: 400.0,
                },
                soil_side_force_curve: Default::default(),
                min_validated_speed: 0.0,
                slip_denominators: crate::TireSlipDenominators::default(),
                brake_torque_max: 0.0,
                tire_force: DVec3::ZERO,
                tire_rolling_torque: DVec3::ZERO,
            },
            Suspension {
                rest_length: 1.0,
                travel_distance: 1.0,
                spring_k: 1000.0,
                damping_c: 100.0,
                local_axis: DVec3::Y,
            },
            Transform::from_translation(wheel_local),
            WheelBodyMount {
                body: chassis,
                local: lunco_core::DTransform {
                    translation: wheel_local.as_dvec3(),
                    ..lunco_core::DTransform::IDENTITY
                },
            },
            GlobalTransform::from(Transform::from_translation(wheel_gtf_translation)),
            // A valid stationary support supplies the relative contact frame.
            RayHits(vec![RayHitData {
                entity: support,
                distance: 0.5,
                normal: Vec3::Y,
            }]),
            ChildOf(chassis),
        ));

        app.add_systems(FixedUpdate, update_wheel_spin);
        // Advance exactly one fixed tick for the implicit-balance assertion.
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .advance_by(Duration::from_secs_f64(0.1));
        app.world_mut().run_schedule(FixedUpdate);

        app.world_mut()
            .query::<&WheelRaycast>()
            .iter(app.world())
            .next()
            .unwrap()
            .spin_velocity
    }

    /// A free wheel follows the physical solved torque and bearing loss. Its
    /// speed is not capped by a duplicated Rust no-load-speed rule.
    #[test]
    fn a_free_spinning_wheel_follows_solved_torque_and_bearing_loss() {
        // The product's step: 60 Hz fixed, one tick per update.
        let mut app = app_on_fixed_clock(1.0 / 60.0);

        let port = app
            .world_mut()
            .spawn(lunco_port_core::Port { value: 1.0 })
            .id();
        let speed_port = app
            .world_mut()
            .spawn(lunco_port_core::Port { value: 0.0 })
            .id();
        let chassis = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position(DVec3::ZERO),
                Rotation::default(),
                ComputedCenterOfMass::default(),
                LinearVelocity(Vec3::ZERO),
                AngularVelocity(Vec3::ZERO),
                OutputPorts::default(),
            ))
            .id();
        let wheel = app
            .world_mut()
            .spawn((
                WheelRaycast {
                    suspension_port: port,
                    drive_port: port,
                    speed_port,
                    heading_port: port,
                    heading_axis: DVec3::Y,
                    axle_axis: DVec3::Z,
                    heading_rotation: bevy::math::DQuat::IDENTITY,
                    wheel_radius: 0.4,
                    wheel_width: 0.28,
                    visual_mount_basis: Some(Quat::from_rotation_arc(Vec3::Y, Vec3::Z)),
                    // AIRBORNE: no normal force, no hit — the solved shaft torque
                    // and authored bearing loss are the only rotational terms.
                    last_normal_force: 0.0,
                    spin_angle: 0.0,
                    spin_velocity: 0.0,
                    mass: 25.0,
                    moment_of_inertia: 0.0,
                    bearing_damping: 0.45,
                    friction_mu: 0.8,
                    slip_stiffness: 8000.0,
                    lateral_stiffness_graph: crate::TireLateralStiffnessGraph {
                        minimum_normalized_load: 1.0,
                        max_stiffness: 4_000.0,
                        rest_load: 400.0,
                    },
                    soil_side_force_curve: Default::default(),
                    min_validated_speed: 0.0,
                    slip_denominators: crate::TireSlipDenominators::default(),
                    brake_torque_max: 1500.0,
                    tire_force: DVec3::ZERO,
                    tire_rolling_torque: DVec3::ZERO,
                },
                Suspension {
                    rest_length: 0.7,
                    travel_distance: 0.7,
                    spring_k: 5000.0,
                    damping_c: 600.0,
                    local_axis: DVec3::Y,
                },
                Transform::default(),
                WheelBodyMount {
                    body: chassis,
                    local: lunco_core::DTransform::IDENTITY,
                },
                GlobalTransform::default(),
                RayHits(vec![]),
                ChildOf(chassis),
            ))
            .id();

        app.add_systems(FixedUpdate, update_wheel_spin);
        // Ten seconds of full throttle with nothing to grip. Drive the fixed
        // schedule explicitly so this test owns the exact number of integration
        // steps rather than depending on the app's outer time accumulator.
        for _ in 0..600 {
            app.world_mut()
                .resource_mut::<Time<Fixed>>()
                .advance_by(Duration::from_secs_f64(1.0 / 60.0));
            app.world_mut().run_schedule(FixedUpdate);
        }
        let w = app
            .world()
            .get::<WheelRaycast>(wheel)
            .unwrap()
            .spin_velocity;
        let dt: f64 = 1.0 / 60.0;
        let inertia: f64 = 0.5 * 25.0 * 0.4 * 0.4;
        let equilibrium: f64 = 1.0 / 0.45;
        let expected = equilibrium * (1.0 - (1.0 - 0.45 * dt / inertia).powi(600));
        assert!(
            (w - expected).abs() < 0.05,
            "free wheel must follow the torque/bearing integration law: {w} vs {expected}"
        );
    }

    /// A wheel of a vehicle that follows the host rolls with the speed at which the
    /// vehicle moves on this peer, although this peer never computes a load for it.
    #[test]
    fn a_wheel_of_a_followed_vehicle_rolls_with_its_hub() {
        let motion =
            |lin: DVec3, ang: DVec3| Some(lunco_core_session::ReplicatedChassisMotion { lin, ang });
        let hub = Vec3::new(2.0, 0.0, 0.0);
        let forward = run_wheel(
            DVec3::ZERO,
            hub,
            hub,
            motion(DVec3::new(0.0, 0.0, -1.0), DVec3::ZERO),
        );
        assert!((forward - 2.0).abs() < 1e-6, "1 m/s on 0.5 m: {forward}");
        // Turning left on the spot, the right wheel goes forward.
        let turning = run_wheel(DVec3::ZERO, hub, hub, motion(DVec3::ZERO, DVec3::Y * 0.5));
        assert!((turning - 2.0).abs() < 1e-6, "{turning}");
        assert_eq!(
            run_wheel(DVec3::ZERO, hub, hub, motion(DVec3::ZERO, DVec3::ZERO)),
            0.0
        );
    }

    #[test]
    fn raycast_spin_is_floating_origin_invariant() {
        // A 1 rad/s chassis yaw gives the offset hub 1 m/s longitudinal speed.
        // Vary only its render-frame translation to model a floating-origin rebase.
        let ang = DVec3::Y;
        let mount = Vec3::new(1.0, 0.0, 0.0);

        let near = run_raycast_spin(ang, mount, mount);
        let far = run_raycast_spin(ang, mount, mount - Vec3::new(1000.0, 0.0, 0.0));

        assert!(
            (near - far).abs() < 1e-6,
            "raycast spin must be floating-origin invariant: near={near} far={far} (Δ={})",
            (near - far).abs()
        );
        // With no drive/brake, the standard passive reference is 4 m/s.
        // K/reference = 250 N/(m/s), r=.5 and I/dt=10, so the balance is
        // (10 + 250*.5²)*omega = 250*.5*1. The force stays below mu*N=100 N.
        let expected = 125.0 / 72.5;
        assert!(
            (near - expected).abs() < 1e-10,
            "passive slip must satisfy the gripped torque balance: {near} vs {expected}"
        );
    }
}
