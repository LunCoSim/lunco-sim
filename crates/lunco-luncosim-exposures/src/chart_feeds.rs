//! Feeds runtime UI charts from the signal registry; see
//! [`lunco_exposure_core::chart_feed`].
//!
//! When the requests, the mounted scene or the recorded signals change, the
//! feeder resolves each requested prim, takes a snapshot of its signal history
//! (sharing completed chunks, copying only the open tail) and decimates the
//! snapshots on the async compute pool. At most one decimation runs at a time
//! and new ones start no faster than the exposure cadence, so a busy recorder
//! never makes presentation work on the UI thread. Requested telemetry events
//! are recorded as markers at their simulation time.
//!
//! Recorders publish a prim's signals from its first admitted sample, so a
//! prim that has recorded nothing yet is pending, not missing, for
//! [`RECORDER_GRACE_S`] of simulation after the scene mounts. A signal is
//! reported missing once its prim records other signals, or once that grace
//! has passed with nothing recorded.

use bevy::ecs::change_detection::Tick;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures_lite::future};
use lunco_exposure_core::{
    ChartFeeds, ChartSeries, ChartSeriesRequest, EXPOSURE_UPDATE_HZ, decimate_chart_samples,
};
use lunco_signal::{SignalRef, SignalRegistry};
use std::collections::BTreeMap;

use crate::port_readouts::resolve_live_prim;

/// Simulated seconds a mounted prim may take to record its first sample.
const RECORDER_GRACE_S: f64 = 1.0;

type FeedResult = BTreeMap<ChartSeriesRequest, Result<Option<ChartSeries>, String>>;

#[derive(Default)]
pub(crate) struct FeedState {
    revision: Option<u64>,
    root: Option<Entity>,
    signals_changed: Option<Tick>,
    started: Option<f64>,
    task: Option<Task<FeedResult>>,
    /// Simulation tick at which the mounted scene was first seen.
    mounted_at: Option<u64>,
    /// Re-read once this tick is reached: a pending prim's grace ends there.
    pending_until: Option<u64>,
}

pub(crate) fn feed_charts(world: &mut World, mut state: Local<FeedState>) {
    if let Some(task) = state.task.as_mut()
        && let Some(result) = future::block_on(future::poll_once(task))
    {
        state.task = None;
        publish(world, result);
    }
    let Some(feeds) = world.get_resource::<ChartFeeds>() else {
        return;
    };
    let revision = feeds.revision();
    let root = world
        .get_resource::<lunco_core::SceneMountState>()
        .and_then(|mount| mount.active_root());
    let signals_changed = world
        .get_resource_ref::<SignalRegistry>()
        .map(|signals| signals.last_changed());
    let tick = world
        .get_resource::<lunco_core_runtime::SimTick>()
        .map_or(0, |tick| tick.0);
    if state.root != root {
        state.root = root;
        state.mounted_at = root.map(|_| tick);
        state.pending_until = None;
        world.resource_mut::<ChartFeeds>().clear_data();
        state.revision = None;
    }
    let grace_ticks = world
        .get_resource::<Time<Fixed>>()
        .map(|fixed| fixed.timestep().as_secs_f64())
        .filter(|step| *step > 0.0)
        .map_or(0, |step| (RECORDER_GRACE_S / step).ceil() as u64);
    let grace_over = state
        .mounted_at
        .is_some_and(|mounted| tick >= mounted + grace_ticks);
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let due = state
        .started
        .is_none_or(|started| now - started >= 1.0 / f64::from(EXPOSURE_UPDATE_HZ));
    let stale = state.revision != Some(revision)
        || state.signals_changed != signals_changed
        || state.pending_until.is_some_and(|until| tick >= until);
    if state.task.is_some() || !stale || !due {
        return;
    }
    state.revision = Some(revision);
    state.signals_changed = signals_changed;
    state.started = Some(now);
    state.pending_until = None;

    let feeds = world.resource::<ChartFeeds>();
    if feeds.requests().is_empty() {
        return;
    }
    let signals = world.get_resource::<SignalRegistry>();
    let mut work = Vec::new();
    let mut result = FeedResult::new();
    for request in feeds.requests() {
        let entity = match resolve_live_prim(world, root, &request.prim) {
            Ok(entity) => entity,
            Err(reason) => {
                result.insert(request.clone(), Err(reason));
                continue;
            }
        };
        let Some(signals) = signals else {
            result.insert(
                request.clone(),
                Err("no signal registry is installed".into()),
            );
            continue;
        };
        let signal = SignalRef::new(entity, request.signal.clone());
        match signals.scalar_history(&signal) {
            Some(history) => {
                let unit = signals.meta(&signal).and_then(|meta| meta.unit.clone());
                work.push((request.clone(), unit, history.snapshot()));
            }
            None => {
                let records_others = signals
                    .iter_scalar()
                    .any(|(other, _)| other.entity == entity);
                if records_others {
                    result.insert(
                        request.clone(),
                        Err(format!("the prim records no signal `{}`", request.signal)),
                    );
                } else if grace_over {
                    result.insert(
                        request.clone(),
                        Err(format!(
                            "the prim has recorded no signals, so no `{}`",
                            request.signal
                        )),
                    );
                } else {
                    // Pending: the prim's recorder has not admitted a sample yet.
                    state.pending_until = state.mounted_at.map(|mounted| mounted + grace_ticks);
                }
            }
        }
    }
    state.task = Some(AsyncComputeTaskPool::get().spawn(async move {
        for (request, unit, snapshot) in work {
            let samples: Vec<(f64, f64)> = snapshot
                .into_samples()
                .into_iter()
                .map(|sample| (sample.time, sample.value))
                .collect();
            let series = samples
                .first()
                .zip(samples.last())
                .map(|(first, last)| ChartSeries {
                    unit,
                    history: (first.0, last.0),
                    points: decimate_chart_samples(&samples, request.span).into(),
                });
            result.insert(request, Ok(series));
        }
        result
    }));
}

fn publish(world: &mut World, result: FeedResult) {
    let mut feeds = world.resource_mut::<ChartFeeds>();
    let mut series = BTreeMap::new();
    let mut missing = BTreeMap::new();
    for (request, outcome) in result {
        if !feeds.requests().contains(&request) {
            continue;
        }
        match outcome {
            Ok(Some(data)) => {
                series.insert(request, data);
            }
            Ok(None) => {}
            Err(reason) => {
                missing.insert(request, reason);
            }
        }
    }
    if feeds.series != series || feeds.missing != missing {
        feeds.series = series;
        feeds.missing = missing;
        feeds.data_revision = feeds.data_revision.wrapping_add(1);
    }
}

pub(crate) fn record_chart_markers(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    feeds: Option<ResMut<ChartFeeds>>,
) {
    let event = trigger.event();
    if let Some(mut feeds) = feeds
        && feeds.wants_marker(&event.name)
    {
        feeds.record_marker(&event.name, event.sim_secs);
    }
}
