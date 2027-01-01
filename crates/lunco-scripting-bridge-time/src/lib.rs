//! Simulation clock projections for scripting backends.
//!
//! This package owns the authoritative clock snapshot exposed to scripts.
//! Keeping it separate from both the neutral bridge mechanism and spatial
//! pose/navigation projections prevents unrelated hosts from acquiring the
//! physics and time-domain closure.

use bevy::prelude::*;
use lunco_physics::PhysicsTime;
use lunco_scripting_bridge_core::{ValueBuilder, execution_context, with_world};
use lunco_time::{
    CelestialTime, ClockRoot, Clocks, MissionClock, ResolvedDomains, SimulationPresentationTime,
    TimeDomain, TimeTransport, WorldTime,
};

/// `sim_tick()` — current admitted FixedUpdate tick. The caller must be inside
/// the simulation cycle; an out-of-cycle call fails only its current Rhai
/// invocation. A missing core tick remains a terminal clock-contract fault.
pub fn sim_tick() -> Result<i64, String> {
    require_simulation_context("sim_tick()")?;
    with_world(|world| {
        world
            .get_resource::<lunco_core_runtime::SimTick>()
            .map(|tick| Ok(tick.0 as i64))
            .unwrap_or_else(|| {
                report_runtime_contract_fault(world, "sim-tick-missing", "SimTick is absent");
                Err("deterministic simulation clock is missing SimTick".to_owned())
            })
    })
    .ok_or_else(|| "sim_tick() requires an active script WorldScope".to_owned())?
}

/// `dt()` — configured fixed-step integration period in seconds, including
/// lifecycle calls before the first step. The production clock
/// spine is mandatory; absence is a terminal contract fault, never a default.
pub fn dt() -> Result<f64, String> {
    require_simulation_context("dt()")?;
    with_world(simulation_step)
        .ok_or_else(|| "dt() requires an active script WorldScope".to_owned())?
}

/// `elapsed_seconds()` — deterministic simulation seconds derived from the
/// integer [`lunco_core_runtime::SimTick`], not Bevy's accumulated fixed-clock
/// bookkeeping. The core tick and fixed clock are mandatory; absence is a
/// terminal contract fault.
pub fn elapsed_seconds() -> Result<f64, String> {
    require_simulation_context("elapsed_seconds()")?;
    with_world(|world| {
        let Some(tick) = world
            .get_resource::<lunco_core_runtime::SimTick>()
            .map(|tick| tick.0)
        else {
            report_runtime_contract_fault(world, "sim-tick-missing", "SimTick is absent");
            return Err("deterministic simulation clock is missing SimTick".to_owned());
        };
        simulation_step(world)?;
        Ok(world
            .resource::<lunco_core_runtime::SimulationTimeline>()
            .seconds_at(lunco_core_runtime::SimTick(tick)))
    })
    .ok_or_else(|| "elapsed_seconds() requires an active script WorldScope".to_owned())?
}

/// `utc()` - the admitted fixed tick as checked ISO 8601 UTC.
///
/// Derived only from the mission clock, the simulation timeline and the integer
/// tick, so a replay with the same start time produces the same UTC sequence.
/// Leap seconds and scale conversion stay owned by `lunco-time`.
pub fn utc() -> Result<String, String> {
    require_simulation_context("utc()")?;
    with_world(|world| {
        let Some(tick) = world
            .get_resource::<lunco_core_runtime::SimTick>()
            .map(|tick| tick.0)
        else {
            report_runtime_contract_fault(world, "sim-tick-missing", "SimTick is absent");
            return Err("deterministic simulation clock is missing SimTick".to_owned());
        };
        let Some(clock) = world.get_resource::<MissionClock>() else {
            return Err("utc() requires the mission clock".to_owned());
        };
        let Some(timeline) = world.get_resource::<lunco_core_runtime::SimulationTimeline>() else {
            return Err("utc() requires the simulation timeline".to_owned());
        };
        lunco_time::tdb_jd_to_utc_string(clock.epoch_jd(tick, timeline))
            .map_err(|error| format!("utc(): {error}"))
    })
    .ok_or_else(|| "utc() requires an active script WorldScope".to_owned())?
}

/// Time sample supplied by the owner of a native behavior task invocation.
/// The task interpreter consumes this sample for waits; it never selects a clock.
pub fn execution_time_seconds() -> Result<f64, String> {
    let context = execution_context();
    let timed_route = context.route.is_some_and(|route| {
        matches!(
            (route.cycle, context.clock),
            (
                lunco_core::RuntimeCycle::Simulation,
                lunco_core::RuntimeClock::Simulation
            ) | (
                lunco_core::RuntimeCycle::Visualization,
                lunco_core::RuntimeClock::Presentation
            )
        )
    });
    if timed_route && let Some(time) = context.time_seconds.filter(|time| time.is_finite()) {
        return Ok(time);
    }
    Err(
        "native task execution requires its owner's finite simulation or presentation time sample"
            .into(),
    )
}

fn require_simulation_context(function: &str) -> Result<(), String> {
    let context = execution_context();
    if context
        .route
        .is_some_and(|route| route.cycle == lunco_core::RuntimeCycle::Simulation)
        && context.clock == lunco_core::RuntimeClock::Simulation
    {
        return Ok(());
    }
    Err(format!(
        "{function} is available only in the simulation cycle (current route: {:?}, phase: {:?})",
        context.route, context.phase
    ))
}

/// Read the event's producer sequence when a producer stamp is attached;
/// otherwise use the current cycle's sequence. Discrete invocations have none.
pub fn logical_sequence() -> Option<u64> {
    let context = execution_context();
    context
        .producer
        .map(|producer| producer.sequence)
        .or(context.sequence)
}

/// Whether this process can draw the scene. Only a server without pictures says
/// no; outside a script scope the answer is yes, so nothing is left out by mistake.
fn draws_pictures() -> bool {
    with_world(|world| !world.contains_resource::<lunco_core::WithoutPictures>()).unwrap_or(true)
}

/// Project the active typed execution context into a backend-native map.
/// Application selectors remain visible to application-scoped scripts; a
/// Twin-scoped script receives lifecycle facts without the workspace's
/// application-owned Twin identity.
pub fn execution_context_value<B: ValueBuilder>(b: &B) -> B::Value {
    let context = execution_context();
    let route = context.route;
    let mut entries = vec![
        (
            "scope".to_owned(),
            route.map_or_else(
                || b.unit(),
                |route| b.string(&format!("{:?}", route.scope).to_ascii_lowercase()),
            ),
        ),
        (
            "cycle".to_owned(),
            route.map_or_else(
                || b.unit(),
                |route| b.string(&format!("{:?}", route.cycle).to_ascii_lowercase()),
            ),
        ),
        (
            "phase".to_owned(),
            b.string(&format!("{:?}", context.phase).to_ascii_lowercase()),
        ),
        (
            "generation".to_owned(),
            optional_u64(b, route.map(|route| route.generation)),
        ),
        (
            "clock".to_owned(),
            b.string(&format!("{:?}", context.clock).to_ascii_lowercase()),
        ),
        ("sequence".to_owned(), optional_u64(b, context.sequence)),
        (
            "producer".to_owned(),
            context.producer.map_or_else(
                || b.unit(),
                |producer| {
                    b.map(vec![
                        (
                            "scope".to_owned(),
                            b.string(&format!("{:?}", producer.route.scope).to_ascii_lowercase()),
                        ),
                        (
                            "cycle".to_owned(),
                            b.string(&format!("{:?}", producer.route.cycle).to_ascii_lowercase()),
                        ),
                        ("generation".to_owned(), b.uint(producer.route.generation)),
                        ("sequence".to_owned(), b.uint(producer.sequence)),
                    ])
                },
            ),
        ),
        (
            "time_seconds".to_owned(),
            optional_float(b, context.time_seconds),
        ),
        (
            "delta_seconds".to_owned(),
            optional_float(b, context.delta_seconds),
        ),
        ("pictures".to_owned(), b.bool(draws_pictures())),
    ];
    if !route.is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin) {
        entries.push((
            "owner_id".to_owned(),
            optional_u64(b, route.and_then(|route| route.owner_id)),
        ));
        entries.push((
            "target_twin_id".to_owned(),
            optional_u64(b, context.target_twin_id),
        ));
    }
    b.map(entries)
}

fn optional_u64<B: ValueBuilder>(b: &B, value: Option<u64>) -> B::Value {
    value.map(|value| b.uint(value)).unwrap_or_else(|| b.unit())
}

fn optional_float<B: ValueBuilder>(b: &B, value: Option<f64>) -> B::Value {
    value
        .map(|value| b.float(value))
        .unwrap_or_else(|| b.unit())
}

/// Surface a missing/invalid mandatory clock as a terminal simulation fault.
/// The scripting bridge never substitutes wall time or a nominal tick: a
/// production host that omitted the core time spine must stop loudly.
/// The current simulation step, checked against the fixed schedule. A missing
/// or inconsistent clock spine is a terminal contract fault.
fn simulation_step(world: &mut World) -> Result<f64, String> {
    let checked = match (
        world.get_resource::<Time<bevy::time::Fixed>>(),
        world.get_resource::<lunco_core_runtime::SimulationTimeline>(),
    ) {
        (None, _) => Err((
            "fixed-clock-missing",
            "deterministic simulation clock is missing Time<Fixed>".to_owned(),
        )),
        (_, None) => Err((
            "simulation-timeline-missing",
            "deterministic simulation clock is missing SimulationTimeline".to_owned(),
        )),
        (Some(time), Some(timeline)) => {
            lunco_core_runtime::simulation_timestep_seconds(time, timeline)
                .map_err(|error| ("fixed-clock-invalid", error))
        }
    };
    checked.map_err(|(kind, error)| {
        report_runtime_contract_fault(world, kind, error.clone());
        error
    })
}

fn report_runtime_contract_fault(world: &mut World, kind: &'static str, detail: impl Into<String>) {
    let detail = detail.into();
    if let Some(mut faults) = world.get_resource_mut::<lunco_core::RuntimeFaults>() {
        if faults.raise(kind, None, "scripting-clock", detail.clone()) {
            error!("[scripting] runtime contract violated: {detail}");
        }
    } else {
        error!("[scripting] runtime contract violated: {detail} (RuntimeFaults missing)");
    }
}

/// Read the complete simulation clock snapshot exposed to every scripting
/// backend. The integer [`lunco_core_runtime::SimTick`] is the deterministic master;
/// all other simulation-domain values are derived or projected from it.
///
/// The mandatory `SimTick` + `Time<Fixed>` + `Time<Virtual>` spine is never
/// substituted: a missing/invalid spine raises `RuntimeFaults` and sets
/// `clock_contract_ok` false. The physics Compute profile is also mandatory;
/// its known state and optional width are returned separately from simulation
/// time. Optional domain clocks remain explicitly represented in the map.
pub fn clock_snapshot<B: ValueBuilder>(b: &B) -> B::Value {
    with_world(|world| {
        // Copy the mandatory spine before raising a fault. A fault is a
        // mutable resource write; retaining `&SimTick`/`&Time` borrows while
        // reporting it would make the contract checker itself fail to
        // compile. The snapshot below is therefore a value-level view of the
        // clocks, not a set of live ECS references.
        let tick = world
            .get_resource::<lunco_core_runtime::SimTick>()
            .map(|value| value.0);
        let fixed_snapshot = world.get_resource::<Time<bevy::time::Fixed>>().map(|time| {
            (
                time.delta_secs_f64(),
                time.elapsed_secs_f64(),
                time.timestep().as_secs_f64(),
            )
        });
        let virtual_snapshot = world.get_resource::<Time<Virtual>>().map(|time| {
            (
                time.delta_secs_f64(),
                time.elapsed_secs_f64(),
                time.relative_speed_f64(),
                time.is_paused(),
            )
        });
        let timeline_snapshot = world
            .get_resource::<lunco_core_runtime::SimulationTimeline>()
            .map(|timeline| {
                (
                    timeline.seconds_at(lunco_core_runtime::SimTick(tick.unwrap_or(0))),
                    timeline.secs_per_tick(),
                    timeline.hz(),
                )
            });
        let mut clock_contract_error = String::new();
        if tick.is_none() {
            clock_contract_error.push_str("SimTick is absent; ");
        }
        if fixed_snapshot.is_none() {
            clock_contract_error.push_str("Time<Fixed> is absent; ");
        }
        if timeline_snapshot.is_none() {
            clock_contract_error.push_str("SimulationTimeline is absent; ");
        }
        if virtual_snapshot.is_none() {
            clock_contract_error.push_str("Time<Virtual> is absent; ");
        }
        if !clock_contract_error.is_empty() {
            report_runtime_contract_fault(
                world,
                "simulation-clock-missing",
                clock_contract_error.clone(),
            );
        }
        let tick = tick.unwrap_or(0);
        let fixed_dt = fixed_snapshot.map_or(f64::NAN, |(_, _, timestep)| timestep);
        let admitted_sim_elapsed = timeline_snapshot.map_or(f64::NAN, |(elapsed, _, _)| elapsed);
        let real_snapshot = world
            .get_resource::<Time<Real>>()
            .map(|time| (time.delta_secs_f64(), time.elapsed_secs_f64()));
        let physics_snapshot = world
            .get_resource::<Time<lunco_physics::Physics>>()
            .map(|time| {
                (
                    time.delta_secs_f64(),
                    time.elapsed_secs_f64(),
                    time.is_paused(),
                )
            });
        let step_control = world.get_resource::<lunco_time::SimulationStepControl>();
        let manual_hold = step_control.map(lunco_time::SimulationStepControl::is_held);
        let queued_steps = step_control.map(lunco_time::SimulationStepControl::remaining);
        let cycle_active =
            step_control.is_some_and(lunco_time::SimulationStepControl::is_cycle_active);
        let physics_clock_error = world
            .get_resource::<Time<lunco_physics::Physics>>()
            .zip(world.get_resource::<Time<bevy::time::Fixed>>())
            .zip(world.get_resource::<lunco_core_runtime::SimulationTimeline>())
            .and_then(|((physics, fixed), timeline)| {
                lunco_physics::validate_physics_clock(physics, fixed, timeline, cycle_active).err()
            });
        if let Some(error) = physics_clock_error {
            clock_contract_error.push_str(&error);
            report_runtime_contract_fault(world, "simulation-physics-clock-diverged", error);
        }
        let physics_substep_dt = world
            .get_resource::<Time<lunco_physics::Substeps>>()
            .map(|time| time.delta_secs_f64());
        let physics_hold_reasons = world
            .get_resource::<lunco_physics::PhysicsHolds>()
            .map(|holds| holds.reasons().collect::<Vec<_>>());
        let physics_profile = world
            .get_resource::<lunco_physics::PhysicsComputeProfile>()
            .copied();
        let physics_profile_error = match physics_profile {
            None => {
                let error = "PhysicsComputeProfile is absent; physics admission is not enforceable";
                report_runtime_contract_fault(world, "physics-profile-missing", error.to_owned());
                error
            }
            Some(profile) if profile.compute_threads.is_none() => {
                let error = "ComputeTaskPool was unavailable when the physics profile was captured";
                report_runtime_contract_fault(
                    world,
                    "physics-compute-pool-unavailable",
                    error.to_owned(),
                );
                error
            }
            Some(_) => "",
        };
        let world_time = world
            .get_resource::<WorldTime>()
            .copied()
            .unwrap_or_default();
        let presentation_time = world.get_resource::<SimulationPresentationTime>().copied();
        let mission = world
            .get_resource::<MissionClock>()
            .copied()
            .unwrap_or_default();
        let transport = world
            .get_resource::<TimeTransport>()
            .copied()
            .unwrap_or_default();
        let celestial_time = world.get_resource::<CelestialTime>().copied();
        let clocks = world.get_resource::<Clocks>().copied();
        let celestial_domain = clocks.and_then(|clocks| {
            world
                .get::<TimeDomain>(clocks.celestial)
                .copied()
                .map(|domain| (clocks, domain))
        });
        let celestial_parent = celestial_domain.map(|(clocks, domain)| match domain.parent {
            Some(parent) if parent == clocks.sim => "world_time",
            Some(_) => "other",
            None => match world.get::<ClockRoot>(clocks.celestial) {
                Some(ClockRoot::Tick) => "tick_root",
                Some(ClockRoot::Wall) => "real",
                None => "unknown",
            },
        });
        let barrier = world
            .get_resource::<lunco_core_runtime::SimulationBarrier>()
            .copied()
            .unwrap_or_default();

        let running = virtual_snapshot.is_some_and(|(_, _, rate, paused)| !paused && rate > 0.0);
        let mut entries = vec![
            (
                "simulation_progress".to_owned(),
                world
                    .get_resource::<lunco_core_runtime::SimulationProgress>()
                    .map_or_else(
                        || b.unit(),
                        |progress| {
                            b.map(vec![
                                ("held".to_owned(), b.bool(progress.is_held())),
                                (
                                    "blockers".to_owned(),
                                    b.array(
                                        progress
                                            .blockers()
                                            .map(|blocker| {
                                                b.map(vec![
                                                    (
                                                        "owner".to_owned(),
                                                        b.string(&format!(
                                                            "{:?}",
                                                            blocker.key.owner
                                                        )),
                                                    ),
                                                    (
                                                        "operation_id".to_owned(),
                                                        b.uint(blocker.key.operation_id),
                                                    ),
                                                    (
                                                        "reason".to_owned(),
                                                        b.string(&blocker.reason),
                                                    ),
                                                ])
                                            })
                                            .collect(),
                                    ),
                                ),
                            ])
                        },
                    ),
            ),
            ("sim_tick".to_owned(), b.int(tick as i64)),
            (
                "admitted_sim_elapsed_s".to_owned(),
                b.float(admitted_sim_elapsed),
            ),
            // Logical seconds come from the simulation timeline. Native Duration
            // fields below retain their actual rounded values for solver diagnostics.
            (
                "simulation_dt_s".to_owned(),
                b.float(timeline_snapshot.map_or(f64::NAN, |(_, step, _)| step)),
            ),
            (
                "steps_per_second".to_owned(),
                timeline_snapshot.map_or_else(|| b.unit(), |(_, _, hz)| b.uint(hz.round() as u64)),
            ),
            ("fixed_dt_s".to_owned(), b.float(fixed_dt)),
            (
                "fixed_delta_s".to_owned(),
                b.float(fixed_snapshot.map_or(f64::NAN, |(delta, _, _)| delta)),
            ),
            (
                "fixed_elapsed_s".to_owned(),
                b.float(fixed_snapshot.map_or(f64::NAN, |(_, elapsed, _)| elapsed)),
            ),
            (
                "virtual_dt_s".to_owned(),
                b.float(virtual_snapshot.map_or(f64::NAN, |(delta, _, _, _)| delta)),
            ),
            (
                "virtual_elapsed_s".to_owned(),
                b.float(virtual_snapshot.map_or(f64::NAN, |(_, elapsed, _, _)| elapsed)),
            ),
            (
                "virtual_rate".to_owned(),
                b.float(virtual_snapshot.map_or(f64::NAN, |(_, _, rate, _)| rate)),
            ),
            (
                "virtual_paused".to_owned(),
                b.bool(virtual_snapshot.is_some_and(|(_, _, _, paused)| paused)),
            ),
            ("simulation_is_running".to_owned(), b.bool(running)),
            (
                "wall_dt_s".to_owned(),
                b.float(real_snapshot.map_or(0.0, |(delta, _)| delta)),
            ),
            (
                "wall_elapsed_s".to_owned(),
                b.float(real_snapshot.map_or(0.0, |(_, elapsed)| elapsed)),
            ),
            (
                "physics_dt_s".to_owned(),
                b.float(physics_snapshot.map_or(0.0, |(delta, _, _)| delta)),
            ),
            (
                "physics_substep_dt_s".to_owned(),
                physics_substep_dt.map_or_else(|| b.unit(), |delta| b.float(delta)),
            ),
            (
                "physics_elapsed_s".to_owned(),
                b.float(physics_snapshot.map_or(0.0, |(_, elapsed, _)| elapsed)),
            ),
            (
                "physics_paused".to_owned(),
                b.bool(physics_snapshot.is_some_and(|(_, _, paused)| paused)),
            ),
            (
                "physics_holds_available".to_owned(),
                b.bool(physics_hold_reasons.is_some()),
            ),
            (
                "physics_hold_reasons".to_owned(),
                physics_hold_reasons.as_ref().map_or_else(
                    || b.unit(),
                    |reasons| b.array(reasons.iter().map(|reason| b.string(reason)).collect()),
                ),
            ),
            (
                "physics_compute_threads".to_owned(),
                physics_profile
                    .and_then(|profile| profile.compute_threads)
                    .map_or_else(|| b.unit(), |value| b.int(value as i64)),
            ),
            (
                "physics_profile_known".to_owned(),
                b.bool(physics_profile.is_some_and(|profile| profile.compute_threads.is_some())),
            ),
            (
                "physics_profile_error".to_owned(),
                b.string(physics_profile_error),
            ),
            ("world_sim_s".to_owned(), b.float(world_time.sim_secs)),
            ("world_met_s".to_owned(), b.float(world_time.met_secs)),
            ("epoch_jd".to_owned(), b.float(world_time.epoch_jd)),
            (
                "celestial_time_available".to_owned(),
                b.bool(celestial_time.is_some()),
            ),
            (
                "celestial_epoch_jd".to_owned(),
                celestial_time.map_or_else(|| b.unit(), |time| b.float(time.epoch_jd)),
            ),
            (
                "celestial_delta_s".to_owned(),
                celestial_time.map_or_else(|| b.unit(), |time| b.float(time.delta_secs)),
            ),
            (
                "celestial_rate".to_owned(),
                celestial_domain.map_or_else(|| b.unit(), |(_, domain)| b.float(domain.scale)),
            ),
            (
                "celestial_parent".to_owned(),
                celestial_parent.map_or_else(|| b.unit(), |parent| b.string(parent)),
            ),
            (
                "presentation_time_available".to_owned(),
                b.bool(presentation_time.is_some()),
            ),
            (
                "presentation_sim_s".to_owned(),
                presentation_time.map_or_else(|| b.unit(), |time| b.float(time.sim_secs)),
            ),
            (
                "presentation_epoch_jd".to_owned(),
                presentation_time.map_or_else(|| b.unit(), |time| b.float(time.epoch_jd)),
            ),
            (
                "presentation_interpolation".to_owned(),
                presentation_time.map_or_else(|| b.unit(), |time| b.float(time.interpolation)),
            ),
            (
                "mission_tick0".to_owned(),
                b.int(mission.mission_tick0 as i64),
            ),
            (
                "mission_epoch0_jd".to_owned(),
                b.float(mission.mission_epoch0_jd),
            ),
            (
                "transport_playing".to_owned(),
                b.bool(transport.is_running()),
            ),
            ("transport_rate".to_owned(), b.float(transport.rate)),
            (
                "manual_simulation_hold".to_owned(),
                manual_hold.map_or_else(|| b.unit(), |held| b.bool(held)),
            ),
            (
                "queued_simulation_steps".to_owned(),
                queued_steps.map_or_else(|| b.unit(), |count| b.uint(count as u64)),
            ),
            ("simulation_cycle_active".to_owned(), b.bool(cycle_active)),
            ("barrier_held".to_owned(), b.bool(barrier.held)),
            (
                "barrier_active_participants".to_owned(),
                b.int(barrier.active_participants as i64),
            ),
            (
                "barrier_shared_clock_participants".to_owned(),
                b.int(barrier.shared_clock_participants as i64),
            ),
            (
                "barrier_worst_lag_s".to_owned(),
                b.float(barrier.worst_lag_secs),
            ),
            ("wall_time_deterministic".to_owned(), b.bool(false)),
            ("deterministic_master".to_owned(), b.string("sim_tick")),
            (
                "clock_contract_ok".to_owned(),
                b.bool(clock_contract_error.is_empty()),
            ),
            (
                "clock_contract_error".to_owned(),
                b.string(&clock_contract_error),
            ),
        ];

        let mut domains = Vec::new();
        if let (Some(clocks), Some(resolved)) =
            (clocks.as_ref(), world.get_resource::<ResolvedDomains>())
        {
            for (name, entity) in [
                ("real", clocks.real),
                ("sim", clocks.sim),
                ("interaction", clocks.interaction),
                ("celestial", clocks.celestial),
            ] {
                if let Some(sample) = resolved.sample(entity) {
                    domains.push(b.map(vec![
                        ("name".to_owned(), b.string(name)),
                        ("t_s".to_owned(), b.float(sample.t)),
                        ("dt_s".to_owned(), b.float(sample.dt)),
                    ]));
                }
            }
        }
        entries.push(("domains".to_owned(), b.array(domains)));
        b.map(entries)
    })
    .unwrap_or_else(|| b.map(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_core::{
        RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeProducerStamp,
        RuntimeRoute, RuntimeScope,
    };
    use lunco_scripting_bridge_core::ApiValueBuilder;
    use lunco_scripting_bridge_core::WorldScope;

    #[test]
    fn a_server_without_pictures_tells_its_programs() {
        let mut world = World::new();
        let pictures = |world: &mut World| {
            let _scope = WorldScope::enter(world, RuntimeExecutionContext::unclassified());
            draws_pictures()
        };
        assert!(pictures(&mut world));
        world.insert_resource(lunco_core::WithoutPictures);
        assert!(!pictures(&mut world));
    }

    #[test]
    fn clock_snapshot_reports_unknown_compute_profile_and_faults_without_panicking() {
        let mut world = World::new();
        world.insert_resource(lunco_core_runtime::SimTick(0));
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.insert_resource(Time::<bevy::time::Fixed>::default());
        world.insert_resource(Time::<bevy::time::Virtual>::default());
        world.insert_resource(lunco_physics::PhysicsComputeProfile::from_compute_threads(
            None,
        ));
        world.init_resource::<lunco_core::RuntimeFaults>();
        let context = RuntimeExecutionContext::unclassified();
        let _scope = WorldScope::enter(&mut world, context);

        let _snapshot = clock_snapshot(&ApiValueBuilder);
        let fault = world
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("unknown compute profile must fault the runtime");
        assert_eq!(fault.kind, "physics-compute-pool-unavailable");
        assert!(fault.detail.contains("ComputeTaskPool was unavailable"));

        world.resource_mut::<lunco_core::RuntimeFaults>().clear();
        world.remove_resource::<lunco_physics::PhysicsComputeProfile>();
        let _snapshot = clock_snapshot(&ApiValueBuilder);
        let fault = world
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("missing compute profile must fault the runtime");
        assert_eq!(fault.kind, "physics-profile-missing");
        assert!(fault.detail.contains("PhysicsComputeProfile is absent"));
    }

    #[test]
    fn fixed_clock_helpers_reject_application_context_without_faulting_simulation() {
        let mut world = World::new();
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.insert_resource(lunco_core_runtime::SimTick(12));
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute {
                scope: RuntimeScope::Application,
                cycle: RuntimeCycle::Repl,
                generation: 0,
                owner_id: None,
            }),
            phase: RuntimePhase::Evaluation,
            clock: RuntimeClock::Application,
            time_seconds: Some(2.0),
            delta_seconds: Some(0.1),
            sequence: Some(4),
            producer: None,
        };
        let _scope = WorldScope::enter(&mut world, context);

        assert!(
            sim_tick()
                .unwrap_err()
                .contains("only in the simulation cycle")
        );
        assert!(dt().unwrap_err().contains("only in the simulation cycle"));
        assert!(
            elapsed_seconds()
                .unwrap_err()
                .contains("only in the simulation cycle")
        );
        assert!(utc().unwrap_err().contains("only in the simulation cycle"));
        assert!(!world.resource::<lunco_core::RuntimeFaults>().active());
    }

    #[test]
    fn fixed_clock_helpers_read_simulation_context() {
        let mut world = World::new();
        world.insert_resource(lunco_core_runtime::SimTick(12));
        let mut fixed = Time::<bevy::time::Fixed>::default();
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        fixed.set_timestep_seconds(timeline.secs_per_tick());
        fixed.advance_by(fixed.timestep());
        world.insert_resource(fixed);
        world.insert_resource(timeline.clone());
        world.init_resource::<lunco_core::RuntimeFaults>();
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::twin(RuntimeCycle::Simulation, 3)),
            phase: RuntimePhase::Behavior,
            clock: RuntimeClock::Simulation,
            time_seconds: Some(timeline.seconds_at(lunco_core_runtime::SimTick(12))),
            delta_seconds: Some(timeline.secs_per_tick()),
            sequence: Some(12),
            producer: None,
        };
        let _scope = WorldScope::enter(&mut world, context);

        assert_eq!(sim_tick().unwrap(), 12);
        assert_eq!(dt().unwrap(), timeline.secs_per_tick());
        assert_eq!(
            elapsed_seconds().unwrap(),
            timeline.seconds_at(lunco_core_runtime::SimTick(12))
        );
    }

    #[test]
    fn utc_is_deterministic_from_the_mission_start_time() {
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        let clock = MissionClock::anchored(2_451_545.25, 0);
        let expected = lunco_time::tdb_jd_to_utc_string(clock.epoch_jd(3, &timeline)).unwrap();
        assert!(expected.ends_with('Z'), "{expected}");

        // Two fresh worlds with the same start time read the same UTC for the
        // same tick: a replay is reproducible, not wall-clock dependent.
        for _ in 0..2 {
            let mut world = World::new();
            world.insert_resource(lunco_core_runtime::SimTick(3));
            world.insert_resource(timeline.clone());
            world.insert_resource(MissionClock::anchored(2_451_545.25, 0));
            world.init_resource::<lunco_core::RuntimeFaults>();
            let context = RuntimeExecutionContext {
                target_twin_id: None,
                route: Some(RuntimeRoute::twin(RuntimeCycle::Simulation, 3)),
                phase: RuntimePhase::Behavior,
                clock: RuntimeClock::Simulation,
                time_seconds: Some(timeline.seconds_at(lunco_core_runtime::SimTick(3))),
                delta_seconds: Some(timeline.secs_per_tick()),
                sequence: Some(3),
                producer: None,
            };
            let _scope = WorldScope::enter(&mut world, context);
            assert_eq!(utc().unwrap(), expected);
        }
    }

    #[test]
    fn event_producer_sequence_takes_precedence_over_consumer_sequence() {
        let mut world = World::new();
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::application(RuntimeCycle::Repl)),
            phase: RuntimePhase::Event,
            clock: RuntimeClock::Application,
            time_seconds: Some(9.0),
            delta_seconds: Some(0.1),
            sequence: Some(90),
            producer: Some(RuntimeProducerStamp::simulation(3, 89)),
        };
        let _scope = WorldScope::enter(&mut world, context);

        assert_eq!(logical_sequence(), Some(89));
    }
}
