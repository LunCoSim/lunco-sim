//! Orbits owned by a connected model.
//!
//! An [`OrbitState`] prim publishes the celestial clock and receives a state
//! vector: position and velocity in the central body's inertial equatorial frame
//! and the celestial time they belong to. The state becomes the prim's
//! [`KeplerOrbit`], so placement, solar poses, links and cameras treat a modelled
//! orbit and an authored one alike.
//!
//! The model is stepped on the simulation tick while celestial time may run
//! 100 000 times faster. Because each state carries its own time, the orbit is
//! continued from it to whatever epoch a reader needs. Neither the age of a
//! state nor a communication period longer than one tick shifts the body.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_celestial::CelestialBodyRegistry;
use lunco_celestial::kepler::{KeplerOrbit, KeplerianElements};
use lunco_celestial_spatial_core::OrbitState;
use lunco_core_runtime::SimTick;
use lunco_cosim_core::{
    ORBIT_CELESTIAL_RATE_OUTPUT, ORBIT_CELESTIAL_TIME_OUTPUT, ORBIT_POSITION_INPUTS,
    ORBIT_STATE_INPUTS, ORBIT_STATE_TIME_INPUT, ORBIT_VELOCITY_INPUTS, SimComponent,
};

use crate::cadence::{CelestialInputsRevision, CelestialMotionBound, kepler_max_rate_rad_per_day};

const PRODUCER: &str = "orbit-state";

/// A model's state became `entity`'s orbit. A split host forwards it to the
/// World that presents the scene, which places the body on the same orbit from
/// the clock it follows.
#[derive(Event, Clone, Copy, Debug)]
pub struct ModelledOrbitChanged {
    pub entity: Entity,
    pub orbit: KeplerOrbit,
}

/// Put `entity` on a modelled orbit, as [`apply_orbit_states`] does in the
/// World that steps the model.
pub fn present_modelled_orbit(world: &mut World, change: ModelledOrbitChanged) {
    if let Ok(mut entity) = world.get_entity_mut(change.entity) {
        entity.insert(change.orbit);
    }
}

/// Growth of an orbit's angular rate, against the bound the solve cadence was
/// sized for, that resizes the cadence. Smaller changes stay within the error
/// budget, and a model's ripple in the elements must not force a solve per tick.
const MOTION_BOUND_GROWTH: f64 = 1.25;

/// Publish the celestial time at the end of the interval being admitted, which
/// is the time a model's next outputs belong to, and the clock's rate.
pub(crate) fn publish_orbit_clock(
    tick: Res<SimTick>,
    clock: lunco_time::domain::CelestialClock,
    mut orbits: Query<(Entity, &mut SimComponent), With<OrbitState>>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    if orbits.is_empty() {
        return;
    }
    let sample = clock
        .j2000_seconds_at_tick(*tick)
        .and_then(|time| Ok((time, clock.rate()?)));
    for (entity, mut sim) in &mut orbits {
        let outputs = &mut sim.bypass_change_detection().outputs;
        let changed = match sample {
            Ok((time, rate)) => {
                let mut changed = outputs.set(ORBIT_CELESTIAL_TIME_OUTPUT, time);
                changed |= outputs.set(ORBIT_CELESTIAL_RATE_OUTPUT, rate);
                changed
            }
            Err(error) => {
                faults.raise("orbit-clock-invalid", Some(entity), PRODUCER, error);
                let mut changed = outputs.remove(ORBIT_CELESTIAL_TIME_OUTPUT).is_some();
                changed |= outputs.remove(ORBIT_CELESTIAL_RATE_OUTPUT).is_some();
                changed
            }
        };
        if changed {
            sim.set_changed();
        }
    }
}

/// Turn each newly propagated state vector into the body's orbit.
pub(crate) fn apply_orbit_states(
    tick: Res<SimTick>,
    clock: lunco_time::domain::CelestialClock,
    registry: Res<CelestialBodyRegistry>,
    bound: Res<CelestialMotionBound>,
    mut revision: ResMut<CelestialInputsRevision>,
    mut orbits: Query<(Entity, &OrbitState, &SimComponent, Option<&mut KeplerOrbit>)>,
    mut commands: Commands,
    mut diagnostics: ResMut<lunco_core::RuntimeDiagnostics>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    let mut findings = Vec::new();
    let now = clock.j2000_seconds_at_tick(*tick).ok();
    for (entity, state, sim, orbit) in &mut orbits {
        let mut report = |code: &str, severity, message: String| {
            findings.push(lunco_core::RuntimeDiagnostic {
                code: code.to_owned(),
                severity,
                producer: PRODUCER.to_owned(),
                subject: format!("{entity:?}"),
                message,
            });
        };
        let input = |name: &str| sim.inputs.get(name).copied().unwrap_or(0.0);
        let vector = |names: [&str; 3]| DVec3::from_array(names.map(input));
        // No state can be at the centre of a body, so zeros in every input mean
        // that no model has published yet.
        if ORBIT_STATE_INPUTS.iter().all(|name| input(name) == 0.0) {
            report(
                "orbit-state-missing",
                lunco_core::DiagnosticSeverity::Warning,
                "no model has supplied a state to the orbit ports".to_owned(),
            );
            continue;
        }
        let time = input(ORBIT_STATE_TIME_INPUT);
        let central = registry.get(state.body).map(|body| body.central_gravity());
        let elements = central
            .ok_or_else(|| format!("central body {} is not in the catalog", state.body))
            .and_then(|central| {
                KeplerianElements::from_state(
                    vector(ORBIT_POSITION_INPUTS),
                    vector(ORBIT_VELOCITY_INPUTS),
                    time,
                    &central,
                )
                .map(|elements| (elements, central))
                .map_err(|error| error.to_string())
            });
        let (elements, central) = match elements {
            Ok(valid) => valid,
            Err(error) => {
                report(
                    "orbit-state-invalid",
                    lunco_core::DiagnosticSeverity::Error,
                    error.clone(),
                );
                faults.raise("orbit-state-invalid", Some(entity), "OrbitState", error);
                continue;
            }
        };
        let period = elements.period_s(central.gm);
        if let Some(age) = now.map(|now| (now - time).abs())
            && age > period
        {
            report(
                "orbit-state-stale",
                lunco_core::DiagnosticSeverity::Warning,
                format!(
                    "the model's state is {age:.0} s of celestial time away from the clock, more \
                     than one orbit; pass celestial_time_s through the model as orbit_time_s"
                ),
            );
        }
        let next = KeplerOrbit {
            body: state.body,
            elements,
        };
        match orbit {
            Some(current) if current.body == next.body && current.elements == next.elements => {
                continue;
            }
            Some(mut current) => {
                let rate = kepler_max_rate_rad_per_day(&next, &central);
                if rate > bound.maximum_rate_rad_per_day * MOTION_BOUND_GROWTH {
                    revision.0 = revision.0.wrapping_add(1);
                }
                *current = next;
            }
            None => {
                commands.entity(entity).try_insert(next);
            }
        }
        commands.trigger(ModelledOrbitChanged {
            entity,
            orbit: next,
        });
    }
    diagnostics.replace_producer(PRODUCER, findings);
}
