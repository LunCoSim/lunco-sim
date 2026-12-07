//! Physics step health: Avian's whole-step timing and the measured step rate,
//! published into [`PhysicsHealthSnapshot`] for exposures and telemetry.
//!
//! `UsdAvianPlugin` installs Avian's step diagnostics in every host. Its
//! timing systems bracket the step (`PhysicsStepSystems::First`/`Last`), so
//! the sampled span is the cost of the step itself, not of the measurement.

use avian3d::diagnostics::PhysicsTotalDiagnostics;
use bevy::prelude::*;
use lunco_core_runtime::PhysicsHealthSnapshot;

pub(crate) fn install(app: &mut App) {
    app.add_systems(
        FixedPostUpdate,
        publish_physics_step
            .after(avian3d::schedule::PhysicsSystems::StepSimulation)
            .in_set(lunco_core::RuntimeCycleSet::Simulation),
    );
    app.add_systems(Update, publish_physics_rate);
}

fn publish_physics_rate(
    mut snapshot: ResMut<PhysicsHealthSnapshot>,
    mut window: Local<Option<(bevy::platform::time::Instant, u64)>>,
) {
    if snapshot.step_time_ms.is_none() {
        if snapshot.fps.is_some() {
            snapshot.fps = None;
            snapshot.revision = snapshot.revision.wrapping_add(1);
        }
        *window = None;
        return;
    }
    let now = bevy::platform::time::Instant::now();
    let Some((start, previous)) = *window else {
        *window = Some((now, snapshot.step_number));
        return;
    };
    let elapsed = now.duration_since(start).as_secs_f64();
    if elapsed < 1.0 {
        return;
    }
    let fps = snapshot
        .step_number
        .checked_sub(previous)
        .map(|steps| steps as f64 / elapsed);
    if snapshot.fps != fps {
        snapshot.fps = fps;
        snapshot.revision = snapshot.revision.wrapping_add(1);
    }
    *window = Some((now, snapshot.step_number));
}

fn publish_physics_step(
    diags: Option<Res<PhysicsTotalDiagnostics>>,
    snapshot: Option<ResMut<PhysicsHealthSnapshot>>,
) {
    let Some(mut snapshot) = snapshot else {
        return;
    };
    let Some(d) = diags else {
        snapshot.step_time_ms = None;
        return;
    };
    let step_time_ms = d.step_time.as_secs_f64() * 1000.0;
    if snapshot.step_time_ms != Some(step_time_ms)
        || snapshot.step_number != u64::from(d.step_number)
    {
        snapshot.step_time_ms = Some(step_time_ms);
        snapshot.step_number = u64::from(d.step_number);
        snapshot.revision = snapshot.revision.wrapping_add(1);
    }
}
