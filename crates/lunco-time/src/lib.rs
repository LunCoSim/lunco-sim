//! Unified mission-time spine (architecture doc 19 — T1).
//!
//! One stored master — the [`SimTick`](lunco_core_runtime::SimTick) in `lunco-core` (the
//! netcode/integrator substrate) — and **everything calendar/celestial is
//! *derived*, never accumulated**. This crate owns the layer *above* the tick:
//! the conversion anchor (tick ↔ epoch), the transport (play/pause/rate), the
//! derived causal [`WorldTime`] view, and the interpolated
//! [`SimulationPresentationTime`] used by render-only consumers.
//! The celestial domain is one affine child of the tick root. Physical
//! providers evaluate [`CelestialClock`] at their communication boundary;
//! rendering consumes its [`CelestialTime`] frame snapshot. Physics and Modelica
//! retain their shared fixed-step cadence.
//!
//! The load-bearing rule is invariant 1 — **derive, never accumulate**. The
//! calendar epoch is `epoch0 + (tick − tick0)/86400`, a pure function of the
//! integer tick.
//!
//! `sim_secs` / MET and the calendar epoch are both derived from the same fixed
//! tick and mission origin. `project_time_transport` validates and applies the
//! transport before the fixed loop; [`advance_world_clock`] publishes the final
//! completed tick after that loop.

use bevy::app::RunFixedMainLoopSystems;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::time::TimeSystems;
use lunco_core::{AppSceneExt, SceneResource};
use lunco_hooks::HookValue as H;
use std::time::Duration;

use lunco_core_runtime::{SimTick, SimulationTimeline};

mod lifecycle;
pub use lifecycle::{SimulationLifecycleChanged, SimulationLifecycleTransition};

pub mod stepping;
pub use stepping::{SimulationStepControl, StepReply, StepSimulation, fixed_cycle_integrated};

pub mod recording_clock;
pub use recording_clock::{
    AdvanceRecordingClock, HoldRecordingClock, PresentCompletedTick, RecordingClock,
    RecordingClockNow, RecordingClockSet, RecordingClockState, RecordingClockWait,
};

mod realtime;
pub use realtime::set_time_update_strategy;

pub mod domain;
pub use domain::*;

pub mod interaction;
pub use interaction::{
    Interaction, InteractionEased, InteractionRecordSet, InteractionRenderSet,
    InteractionRestoreSet, InteractionSchedule, InteractionStep, InteractionStepSet,
};

pub mod scales;
pub use scales::{
    tdb_jd_to_utc_string, tdb_jd_to_utc_unix_s, utc_now_tdb_jd, utc_string_to_tdb_jd,
};

/// Seconds in one day — the JD/epoch unit conversion.
pub const SECS_PER_DAY: f64 = 86_400.0;

/// Highest supported target for the live fixed-step transport. Requests above
/// it are rejected by [`SetTimeTransport`](crate::SetTimeTransport). Completed
/// throughput is bounded by admission and the available host service.
pub const MAX_REALTIME_RATE: f64 = 64.0;

/// Highest user-selectable rate for the celestial child of `WorldTime`.
/// Scaling this sample does not change physics or co-simulation cadence.
pub const MAX_CELESTIAL_TIME_RATE: f64 = 100_000.0;

/// The slowest selectable live transport rate. Pause is represented by
/// [`TransportMode::Paused`], so an accepted rate is always positive.
pub const MIN_REALTIME_RATE: f64 = 0.1;

/// Number of recent fixed ticks and app-frame fixed loops retained by the
/// non-authoritative timing profile. The fixed-size rings keep recording
/// allocation-free and bound inspection work.
pub const SIMULATION_TIMING_WINDOW: usize = 240;

/// Wall-clock service time and realtime service budget for one completed
/// causal fixed tick. These observations never feed back into simulation state.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FixedTickTimingSample {
    /// Monotonic wall-clock time spent in the complete Bevy `FixedMain` tick.
    pub service_secs: f64,
    /// Service-time budget implied by the fixed timestep and active transport rate.
    pub service_budget_secs: f64,
}

/// Work and time-clamp observations for one rendered app update's fixed loop.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FixedLoopTimingSample {
    /// Monotonic wall-clock service of ordinary and opportunistic fixed work.
    pub service_secs: f64,
    /// Number of causal fixed ticks completed by this app update.
    pub fixed_steps: u64,
    /// Simulation-time demand omitted by `Time<Virtual>::max_delta` this update.
    pub max_delta_limited_simulation_secs: Option<f64>,
    /// Admitted simulation duration still queued in the fixed accumulator,
    /// including whole ticks held by admission or the host service budget.
    pub pending_simulation_secs: f64,
}

/// Bounded wall-clock observations for fixed simulation service.
///
/// This resource is diagnostic-only. It records the full `FixedMain` tick and
/// loop boundary without publishing telemetry events or allocating in either
/// hot path. A consumer can inspect recent data through the shared telemetry
/// query surface.
#[derive(Resource, Debug, Clone)]
pub struct SimulationTimingProfile {
    tick_samples: [FixedTickTimingSample; SIMULATION_TIMING_WINDOW],
    tick_cursor: usize,
    tick_len: usize,
    loop_samples: [FixedLoopTimingSample; SIMULATION_TIMING_WINDOW],
    loop_cursor: usize,
    loop_len: usize,
    total_fixed_ticks: u64,
    total_service_budget_exceedances: u64,
    total_max_delta_limited_simulation_secs: Option<f64>,
    latest_tick: Option<FixedTickTimingSample>,
    latest_loop: Option<FixedLoopTimingSample>,
}

impl Default for SimulationTimingProfile {
    fn default() -> Self {
        Self {
            tick_samples: [FixedTickTimingSample::default(); SIMULATION_TIMING_WINDOW],
            tick_cursor: 0,
            tick_len: 0,
            loop_samples: [FixedLoopTimingSample::default(); SIMULATION_TIMING_WINDOW],
            loop_cursor: 0,
            loop_len: 0,
            total_fixed_ticks: 0,
            total_service_budget_exceedances: 0,
            total_max_delta_limited_simulation_secs: None,
            latest_tick: None,
            latest_loop: None,
        }
    }
}

impl SimulationTimingProfile {
    /// Recent fixed-tick samples in oldest-to-newest order.
    pub fn recent_ticks(&self) -> impl Iterator<Item = FixedTickTimingSample> + '_ {
        (0..self.tick_len).map(|offset| {
            let oldest = (self.tick_cursor + SIMULATION_TIMING_WINDOW - self.tick_len)
                % SIMULATION_TIMING_WINDOW;
            self.tick_samples[(oldest + offset) % SIMULATION_TIMING_WINDOW]
        })
    }

    /// Recent per-app-update fixed-loop samples in oldest-to-newest order.
    pub fn recent_loops(&self) -> impl Iterator<Item = FixedLoopTimingSample> + '_ {
        (0..self.loop_len).map(|offset| {
            let oldest = (self.loop_cursor + SIMULATION_TIMING_WINDOW - self.loop_len)
                % SIMULATION_TIMING_WINDOW;
            self.loop_samples[(oldest + offset) % SIMULATION_TIMING_WINDOW]
        })
    }

    /// Number of causal fixed ticks measured since startup.
    pub fn total_fixed_ticks(&self) -> u64 {
        self.total_fixed_ticks
    }

    /// Number of measured ticks whose service time exceeded the per-tick
    /// realtime budget implied by the rate active for their admitted delta.
    pub fn total_service_budget_exceedances(&self) -> u64 {
        self.total_service_budget_exceedances
    }

    /// Simulation-time demand omitted by the virtual-clock delta limit since
    /// startup. This exposes realtime pacing loss; it is not an authoritative
    /// backlog because Bevy has already clipped that wall-clock demand.
    pub fn total_max_delta_limited_simulation_secs(&self) -> Option<f64> {
        self.total_max_delta_limited_simulation_secs
    }

    /// Most recent completed causal fixed tick, if a tick has run.
    pub fn latest_tick(&self) -> Option<FixedTickTimingSample> {
        self.latest_tick
    }

    /// Most recent app update's fixed loop, if one has run.
    pub fn latest_loop(&self) -> Option<FixedLoopTimingSample> {
        self.latest_loop
    }

    fn record_tick(&mut self, sample: FixedTickTimingSample) {
        self.tick_samples[self.tick_cursor] = sample;
        self.tick_cursor = (self.tick_cursor + 1) % SIMULATION_TIMING_WINDOW;
        self.tick_len = (self.tick_len + 1).min(SIMULATION_TIMING_WINDOW);
        self.total_fixed_ticks = self.total_fixed_ticks.saturating_add(1);
        if sample.service_secs > sample.service_budget_secs {
            self.total_service_budget_exceedances =
                self.total_service_budget_exceedances.saturating_add(1);
        }
        self.latest_tick = Some(sample);
    }

    fn record_loop(&mut self, sample: FixedLoopTimingSample) {
        self.loop_samples[self.loop_cursor] = sample;
        self.loop_cursor = (self.loop_cursor + 1) % SIMULATION_TIMING_WINDOW;
        self.loop_len = (self.loop_len + 1).min(SIMULATION_TIMING_WINDOW);
        if let Some(limited_secs) = sample.max_delta_limited_simulation_secs {
            *self
                .total_max_delta_limited_simulation_secs
                .get_or_insert(0.0) += limited_secs;
        }
        self.latest_loop = Some(sample);
    }
}

#[derive(Resource, Default)]
struct TimeUpdateTimingInput {
    raw_real_delta_secs: Option<f64>,
    virtual_max_delta_secs: f64,
    effective_rate: f64,
    running: bool,
}

#[derive(Resource, Default)]
struct SimulationTimingStart {
    loop_started: u64,
}

/// Authored policy that chooses the mission-calendar epoch for a scene.
pub const SCENE_TIME_SELECTION_HOOK: &str = "scene.time.select";

lunco_hooks::declare_hook! {
    id: SCENE_TIME_SELECTION_HOOK,
    owner: "lunco-time",
    description: "Select a mission epoch from composed scene facts and a current computer-time candidate.",
    signature: [facts: Map],
    output: Map,
    deterministic: true,
    required: true,
    installable: true,
}

/// A validated decision returned by the authored scene-time policy.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneTimeSelection {
    /// Scene transaction that owns this deferred selection.
    pub transition_id: lunco_core::SceneTransitionId,
    /// Selected source: `authored` or `computer_time`.
    pub source: &'static str,
    /// Selected absolute epoch in Julian Date (TDB).
    pub epoch_jd: f64,
    /// Runtime warning returned by policy, when the authored scene needs one.
    pub warning: Option<String>,
    /// The scene's step rate, from its `PhysicsScene`'s
    /// `physxScene:timeStepsPerSecond`, or the default when it authors none.
    pub steps_per_second: u32,
}

/// Readiness of the active scene's authored calendar selection.
///
/// Full USD applications hold time-dependent scene consumers until the stage
/// has completed its load and projection transaction and the installed Rhai
/// policy has selected the scene epoch. The shared fixed simulation is held
/// only while a scene is selecting its epoch; with no scene, application
/// participants such as an open Modelica model still advance. Small hosts that
/// do not install this resource retain the standalone time-spine behavior.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq)]
pub struct SceneTimeState {
    /// Transition whose scene-time decision is being admitted or has committed.
    pub transition_id: Option<lunco_core::SceneTransitionId>,
    /// Current lifecycle phase.
    pub phase: SceneTimePhase,
    /// The selected scene epoch retained for scene installation.
    pub selection: Option<SceneTimeSelectionRecord>,
}

/// Scene-time selection lifecycle phase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SceneTimePhase {
    /// No active scene provides a calendar selection.
    #[default]
    NoScene,
    /// A scene transition is loading or projecting.
    Loading,
    /// Rhai selected an epoch and the scene clock domains are being installed.
    Applying,
    /// The selected epoch is installed and time-dependent consumers may run.
    Ready,
}

/// Scene epoch anchor from the last completed scene-time policy decision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneTimeSelectionRecord {
    /// Selected source: `authored` or `computer_time`.
    pub source: &'static str,
    /// Selected absolute epoch in Julian Date (TDB).
    pub epoch_jd: f64,
}

impl SceneTimeState {
    /// Close the gate while the next scene is loading.
    pub fn begin_scene_load(&mut self, transition_id: lunco_core::SceneTransitionId) {
        self.transition_id = Some(transition_id);
        self.phase = SceneTimePhase::Loading;
        self.selection = None;
    }

    /// Record the policy result while installing the scene epoch.
    pub fn begin_selection_application(&mut self, selection: &SceneTimeSelection) {
        self.phase = SceneTimePhase::Applying;
        self.selection = Some(SceneTimeSelectionRecord {
            source: selection.source,
            epoch_jd: selection.epoch_jd,
        });
    }

    /// Mark the scene calendar ready for time-dependent consumers.
    pub fn finish_selection_application(&mut self) {
        self.phase = SceneTimePhase::Ready;
    }

    /// Leave the gate closed when there is no active scene.
    pub fn clear_scene(&mut self) {
        self.transition_id = None;
        self.phase = SceneTimePhase::NoScene;
        self.selection = None;
    }

    /// Whether scene-time consumers may run.
    pub fn is_ready(&self) -> bool {
        self.phase == SceneTimePhase::Ready
    }

    /// Whether a scene is selecting its epoch, so the shared fixed simulation
    /// must wait for it.
    pub fn holds_simulation(&self) -> bool {
        matches!(
            self.phase,
            SceneTimePhase::Loading | SceneTimePhase::Applying
        )
    }
}

/// Run condition shared by time-dependent scene projections.
pub fn scene_time_ready(state: Option<Res<SceneTimeState>>) -> bool {
    state.is_none_or(|state| state.is_ready())
}

/// Typed handoff from the USD scene owner to the time owner after the Rhai
/// policy has selected a validated epoch from the settled composed stage.
#[derive(Event, Debug, Clone)]
pub struct ApplySceneTimeSelection {
    /// The validated result of `scene.time.select`.
    pub selection: SceneTimeSelection,
}

/// Invoke the one scene-time policy and validate that it selected one of the
/// candidates in `facts`. The policy decides; this function enforces the typed
/// result contract before a clock owner applies it.
pub fn select_scene_time(
    hooks: &lunco_hooks::HookRegistry,
    facts: &H,
    transition_id: lunco_core::SceneTransitionId,
    context: lunco_core::RuntimeExecutionContext,
    steps_per_second: u32,
) -> Result<SceneTimeSelection, String> {
    let expected_route =
        lunco_core::RuntimeRoute::twin(lunco_core::RuntimeCycle::Lifecycle, transition_id.get());
    if context.route != Some(expected_route)
        || context.phase != lunco_core::RuntimePhase::Preparation
        || context.clock != lunco_core::RuntimeClock::None
        || context.time_seconds.is_some()
        || context.delta_seconds.is_some()
        || context.sequence.is_some()
        || context.producer.is_some()
    {
        return Err(
            "scene time selection requires its transition's lifecycle preparation context"
                .to_owned(),
        );
    }

    let current = facts
        .get("computer_time_tdb_jd")
        .and_then(H::as_f64)
        .filter(|value| value.is_finite() && *value != 0.0);
    let decision = hooks
        .invoke_with_context(
            SCENE_TIME_SELECTION_HOOK,
            std::slice::from_ref(facts),
            context,
        )
        .ok_or_else(|| format!("required policy `{SCENE_TIME_SELECTION_HOOK}` is unavailable"))?
        .map_err(|error| format!("scene time policy failed: {error}"))?;
    let source = decision
        .get("source")
        .and_then(H::as_str)
        .ok_or_else(|| "scene time policy result has no string source".to_owned())?;
    let epoch_jd = decision
        .get("epoch_jd")
        .and_then(H::as_f64)
        .filter(|value| value.is_finite() && *value != 0.0)
        .ok_or_else(|| "scene time policy result has no valid numeric epoch_jd".to_owned())?;
    let selected = match source {
        "authored" => {
            facts.get("epoch_api").and_then(H::as_bool) == Some(true)
                && facts.get("epoch_status").and_then(H::as_str) == Some("valid")
                && facts.get("authored_epoch_jd").and_then(H::as_f64) == Some(epoch_jd)
        }
        "computer_time" => {
            current == Some(epoch_jd) && matches!(facts.get("computer_time_error"), Some(H::Unit))
        }
        _ => false,
    };
    if !selected {
        return Err(format!(
            "scene time policy selected `{source}` with an epoch outside the supplied facts"
        ));
    }
    let warning = match decision.get("warning") {
        Some(H::Unit) | None => None,
        Some(H::Str(message)) => Some(message.clone()),
        Some(value) => {
            return Err(format!(
                "scene time policy warning must be string or unit, got {}",
                value.type_name()
            ));
        }
    };
    Ok(SceneTimeSelection {
        transition_id,
        source: if source == "authored" {
            "authored"
        } else {
            "computer_time"
        },
        epoch_jd,
        warning,
        steps_per_second: lunco_core_runtime::validate_simulation_hz(f64::from(steps_per_second))
            .map(|_| steps_per_second)?,
    })
}

/// User-selectable rates for the causal fixed-step transport.
///
/// Every UI that offers simulation rates must use this list. Keeping it beside
/// [`MIN_REALTIME_RATE`] and [`MAX_REALTIME_RATE`] prevents a control surface
/// from advertising a rate that the clock would interpret differently.
pub const REALTIME_RATE_OPTIONS: &[f64] = &[
    MIN_REALTIME_RATE,
    0.25,
    0.5,
    1.0,
    2.0,
    4.0,
    8.0,
    16.0,
    32.0,
    MAX_REALTIME_RATE,
];

/// Format a shared live transport rate for UI labels and command-facing help.
/// Keeping the spelling beside the canonical ladder preserves the fractional
/// slow-rate labels across every control surface.
pub fn realtime_rate_label(rate: f64) -> String {
    format!("{rate}x")
}

/// Maximum number of complete causal fixed cycles one host update may drain.
/// Remaining admitted duration stays queued in `Time<Fixed>::overstep`.
/// Reserve two maximum-rate demand quanta so a 30 Hz host can service 64x
/// without a count-imposed ceiling. Telemetry uses the same admission bound.
pub const MAX_FIXED_STEPS_PER_SERVICE: u32 = 2 * MAX_REALTIME_RATE as u32;

/// Host responsiveness bound, independent of the physical timestep. Ordinary
/// simulation service yields at this wall interval. If a render receipt is
/// still outstanding, the native host can use otherwise blocked time without
/// extending that wait. Neither changes numerical cadence.
#[derive(Resource, Debug, Clone, Copy)]
struct FixedServiceLimits {
    update_wall_service: Duration,
}

impl Default for FixedServiceLimits {
    fn default() -> Self {
        Self {
            update_wall_service: Duration::from_secs_f64(1.0 / 30.0),
        }
    }
}

#[derive(Resource, Clone, Copy, Default)]
struct FixedServiceBudget {
    deadline: Option<Instant>,
    spent: Duration,
    cycles: u32,
}

impl FixedServiceBudget {
    fn has_remaining_cycles(self) -> bool {
        self.cycles < MAX_FIXED_STEPS_PER_SERVICE
    }
}

/// Current scene's observed completion rate. No pacing decision consumes this
/// measurement; it is shared by the UI and timing diagnostics.
#[derive(Resource, Debug, Default)]
pub struct TransportThroughput {
    window: Option<(Instant, u64, f64)>,
    achieved: Option<f64>,
}

impl SceneResource for TransportThroughput {}

impl TransportThroughput {
    pub fn achieved_rate(&self, transport: &TimeTransport) -> Option<f64> {
        self.window
            .filter(|(_, _, rate)| transport.is_running() && *rate == transport.rate)
            .and(self.achieved)
    }

    fn observe(
        &mut self,
        now: Instant,
        tick: u64,
        target: Option<f64>,
        timeline: &SimulationTimeline,
    ) {
        let Some(target) = target else {
            *self = Self::default();
            return;
        };
        if let Some((start, previous_tick, previous_target)) = self.window {
            if previous_target == target && tick >= previous_tick {
                let elapsed = now.saturating_duration_since(start);
                if elapsed >= Duration::from_secs(1) {
                    self.achieved = Some(
                        timeline.rates().seconds_between(previous_tick, tick)
                            / elapsed.as_secs_f64(),
                    );
                    self.window = Some((now, tick, target));
                }
                return;
            }
        }
        self.window = Some((now, tick, target));
        self.achieved = None;
    }
}

/// Run condition for systems that mutate the causal simulation. The virtual
/// clock is mandatory in a composed host; an absent clock fails closed instead
/// of allowing a subsystem to advance outside the shared time spine.
pub fn simulation_is_running(time: Option<Res<Time<Virtual>>>) -> bool {
    time.is_some_and(|time| !time.is_paused() && time.relative_speed_f64() > 0.0)
}

fn capture_time_update_timing(
    real_time: Option<Res<Time<Real>>>,
    virtual_time: Res<Time<Virtual>>,
    mut input: ResMut<TimeUpdateTimingInput>,
) {
    // `Time<Virtual>::delta` has just been derived by `TimeSystems` in `First`.
    // Capture the matching real delta, rate, and cap after the clock admission
    // projection that controlled this sample.
    input.raw_real_delta_secs = real_time.map(|time| time.delta().as_secs_f64());
    input.virtual_max_delta_secs = virtual_time.max_delta().as_secs_f64();
    input.effective_rate = virtual_time.relative_speed_f64();
    input.running =
        !virtual_time.is_paused() && input.effective_rate.is_finite() && input.effective_rate > 0.0;
}

fn record_completed_tick_timing(world: &mut World, started: Instant, timestep: Duration) {
    let rate = world.resource::<TimeUpdateTimingInput>().effective_rate;
    let service_budget_secs = timestep.as_secs_f64() / rate;
    if service_budget_secs.is_finite() && service_budget_secs > 0.0 {
        world
            .resource_mut::<SimulationTimingProfile>()
            .record_tick(FixedTickTimingSample {
                service_secs: started.elapsed().as_secs_f64(),
                service_budget_secs,
            });
    }
}

enum FixedSimulationDemand {
    Manual,
    Automatic,
}

fn fixed_simulation_demand(world: &World) -> Option<FixedSimulationDemand> {
    let control = world.get_resource::<SimulationStepControl>();
    if control.is_some_and(|control| control.remaining() > 0) {
        return Some(FixedSimulationDemand::Manual);
    }
    let transport_running = world
        .get_resource::<TimeTransport>()
        .is_none_or(TimeTransport::is_running);
    let virtual_running = world
        .get_resource::<Time<Virtual>>()
        .is_some_and(|time| !time.is_paused() && time.relative_speed_f64() > 0.0);
    (transport_running && virtual_running && !control.is_some_and(SimulationStepControl::is_held))
        .then_some(FixedSimulationDemand::Automatic)
}

fn fixed_scene_admission_open(world: &World) -> bool {
    let progress_held = world
        .get_resource::<lunco_core_runtime::SimulationProgress>()
        .is_some_and(lunco_core_runtime::SimulationProgress::is_held);
    let scene_time_held = world
        .get_resource::<SceneTimeState>()
        .is_some_and(SceneTimeState::holds_simulation);

    let faulted = world
        .get_resource::<lunco_core::RuntimeFaults>()
        .is_some_and(lunco_core::RuntimeFaults::active);
    !progress_held && !scene_time_held && !faulted
}

fn fixed_simulation_is_admitted(world: &World) -> bool {
    let coupling_held = world
        .get_resource::<lunco_core_runtime::SimulationBarrier>()
        .is_some_and(|state| state.held);
    fixed_simulation_demand(world).is_some() && !coupling_held && fixed_scene_admission_open(world)
}

/// Is a complete fixed cycle requested by the existing transport or manual
/// step queue? A coupling hold can delay this work until a completion lands.
/// The query does not admit cycles or advance any clock.
fn has_queued_fixed_tick(world: &World) -> bool {
    match fixed_simulation_demand(world) {
        Some(FixedSimulationDemand::Manual) => true,
        Some(FixedSimulationDemand::Automatic) => world
            .get_resource::<Time<Fixed>>()
            .is_some_and(|fixed| fixed.overstep() >= fixed.timestep()),
        None => false,
    }
}

/// May this host update service more queued fixed simulation before presentation?
/// The cycle allowance is shared; the host's own deadline bounds wall service.
/// A participant receipt can unhold coupling, but unrelated scene preparation
/// requires an application update rather than waiting on a solver channel.
pub fn can_service_pending_simulation(world: &World) -> bool {
    world
        .resource::<FixedServiceBudget>()
        .has_remaining_cycles()
        && has_queued_fixed_tick(world)
        && fixed_scene_admission_open(world)
}

/// End of the ordinary host service slice. A headless host can wait for a
/// ready worker within this same slice without a second application update.
pub fn fixed_service_deadline(world: &World) -> Option<Instant> {
    world.resource::<FixedServiceBudget>().deadline
}

/// Next wall-clock deadline for servicing the fixed accumulator, bounded by a
/// host lifecycle deadline. The existing time resources remain the only clock
/// owners. A held simulation waits for its completion event or the host bound.
pub fn next_fixed_deadline(world: &World, latest: Instant) -> Instant {
    if !fixed_simulation_is_admitted(world) {
        return latest;
    }
    if world
        .get_resource::<SimulationStepControl>()
        .is_some_and(|control| control.remaining() > 0)
    {
        return Instant::now();
    }
    let fixed = world.resource::<Time<Fixed>>();
    let virtual_time = world.resource::<Time<Virtual>>();
    let remaining = fixed.timestep().saturating_sub(fixed.overstep());
    world
        .resource::<Time<Real>>()
        .last_update()
        .map_or(latest, |sample| {
            latest.min(sample + remaining.div_f64(virtual_time.relative_speed_f64()))
        })
}

/// Run each admitted fixed tick as one complete causal cycle.
///
/// Within a scene, the clock conserves admitted duration across completed and
/// pending time:
/// each fixed cycle transfers one timestep from `overstep` to `elapsed`. A
/// solver or scene admission barrier can arise inside a burst, so the remaining
/// admitted time stays in the shared accumulator until its owner releases the
/// hold. The host service budget also retains time rather than clipping the
/// input delta or discarding pending fixed cycles. Each host update starts
/// with a bounded wall-clock service slice, independent of the fixed quantum.
/// Native render waits may service more work while the renderer is unavailable.
/// A complete causal cycle remains indivisible.
fn run_admitted_fixed_main_schedule(world: &mut World) {
    let service_started = Instant::now();
    let deadline = service_started + world.resource::<FixedServiceLimits>().update_wall_service;
    let budget = FixedServiceBudget {
        deadline: Some(deadline),
        ..Default::default()
    };
    let virtual_delta = world.resource::<Time<Virtual>>().delta();
    world
        .resource_mut::<Time<Fixed>>()
        .accumulate_overstep(virtual_delta);

    let mut first_cycle = true;
    run_pending_fixed_main_schedule(world, service_started, budget, false, || {
        let allowed = first_cycle || Instant::now() < deadline;
        first_cycle = false;
        allowed
    });
}

/// Service already admitted cycles while a native host waits for presentation.
/// No wall time is sampled or accumulated here, and no participant is awaited.
/// The host may end service before admitting completions or before each full
/// fixed cycle. Unconsumed time remains in the shared accumulator.
pub fn service_pending_simulation(world: &mut World, mut continue_service: impl FnMut() -> bool) {
    if !can_service_pending_simulation(world) || !continue_service() {
        return;
    }
    let service_started = Instant::now();
    let budget = *world.resource::<FixedServiceBudget>();
    run_pending_fixed_main_schedule(world, service_started, budget, true, continue_service);
}

fn run_pending_fixed_main_schedule(
    world: &mut World,
    service_started: Instant,
    mut budget: FixedServiceBudget,
    mut admit_on_entry: bool,
    mut continue_service: impl FnMut() -> bool,
) {
    let mut host_service = Duration::ZERO;
    while budget.has_remaining_cycles() {
        let held = world
            .get_resource::<lunco_core_runtime::SimulationBarrier>()
            .is_some_and(|barrier| barrier.held)
            || world
                .get_resource::<lunco_core_runtime::SimulationProgress>()
                .is_some_and(lunco_core_runtime::SimulationProgress::is_held);
        let fixed = world.resource::<Time<Fixed>>();
        let pending = world.resource::<SimulationStepControl>().remaining() > 0
            || fixed.overstep() >= fixed.timestep();
        if !world.resource::<lunco_core::RuntimeFaults>().active()
            && (admit_on_entry || (held && pending))
        {
            // One receipt admission at a cycle boundary, including the host's
            // initial wake. Partial receipts keep the coupling barrier held.
            lunco_core_runtime::admit_simulation_completions(world);
        }
        admit_on_entry = false;
        if !fixed_simulation_is_admitted(world) {
            break;
        }
        let Some(timestep) = world
            .get_resource::<Time<Fixed>>()
            .map(Time::<Fixed>::timestep)
        else {
            break;
        };
        let manual_step = world.resource::<SimulationStepControl>().remaining() > 0;
        if !manual_step && world.resource::<Time<Fixed>>().overstep() < timestep {
            break;
        }
        // The host may pump rendering readiness here. Attribute that work to
        // the host, not to fixed simulation service.
        let checking = Instant::now();
        let allowed = continue_service();
        host_service = host_service.saturating_add(checking.elapsed());
        if !allowed {
            break;
        }
        // Systems inside FixedMain use the prospective endpoint to order controls
        // and exchanges. The host publishes it only after settling the attempt.
        let completed_fixed = *world.resource::<Time<Fixed>>();
        let completed_tick = *world.resource::<SimTick>();
        let manual_virtual = manual_step.then(|| *world.resource::<Time<Virtual>>());
        if manual_step {
            world.resource_mut::<SimulationStepControl>().consume();
            world
                .resource_mut::<Time<Fixed>>()
                .accumulate_overstep(timestep);
            let mut virtual_time = world.resource_mut::<Time<Virtual>>();
            virtual_time.unpause();
            virtual_time.advance_by(timestep);
        }
        if !manual_step {
            lifecycle::start(world);
        }
        let mut fixed = world.resource_mut::<Time<Fixed>>();
        // Bevy represents a completed fixed quantum as a paired accumulator
        // subtraction and elapsed-time advance. Together they conserve the
        // total admitted duration.
        fixed.discard_overstep(timestep);
        fixed.advance_by(timestep);
        drop(fixed);
        *world.resource_mut::<Time>() = world.resource::<Time<Fixed>>().as_generic();
        world.resource_mut::<SimulationStepControl>().cycle = stepping::FixedCycle::Running;
        budget.cycles += 1;
        let started = Instant::now();
        let outcome =
            world.try_schedule_scope(bevy::app::FixedMain, |world, schedule| schedule.run(world));
        let cycle = std::mem::take(&mut world.resource_mut::<SimulationStepControl>().cycle);
        let completed = outcome.is_ok() && cycle != stepping::FixedCycle::Rejected;
        if manual_step {
            let end = stepping::StepEnd {
                sim_tick: world.resource::<SimTick>().0,
                fixed_elapsed_s: world.resource::<Time<Fixed>>().elapsed_secs_f64(),
            };
            world
                .resource_mut::<SimulationStepControl>()
                .finish_cycle(completed, end);
        }
        if !completed {
            *world.resource_mut::<Time<Fixed>>() = completed_fixed;
            *world.resource_mut::<SimTick>() = completed_tick;
            if let Some(before_step) = manual_virtual {
                *world.resource_mut::<Time<Virtual>>() = before_step;
            }
        } else if world.resource::<SimTick>().0.wrapping_sub(completed_tick.0) == 1 {
            record_completed_tick_timing(world, started, timestep);
        }
        if let Err(error) = outcome {
            world.resource_mut::<lunco_core::RuntimeFaults>().raise(
                "simulation-fixed-schedule-missing",
                None,
                "shared simulation step",
                error.to_string(),
            );
        }
        if manual_step {
            project_time_transport(world);
            world
                .resource_mut::<Time<Virtual>>()
                .advance_by(Duration::ZERO);
        }
    }

    if world.resource::<lunco_core::RuntimeFaults>().active() {
        world.resource_mut::<SimulationStepControl>().cancel();
    }
    stepping::publish_step_settlements(world);
    *world.resource_mut::<Time>() = world.resource::<Time<Virtual>>().as_generic();
    budget.spent = budget
        .spent
        .saturating_add(service_started.elapsed().saturating_sub(host_service));
    *world.resource_mut::<FixedServiceBudget>() = budget;
}

fn begin_fixed_loop_timing(tick: Res<SimTick>, mut start: ResMut<SimulationTimingStart>) {
    start.loop_started = tick.0;
}

fn finish_fixed_loop_timing(
    tick: Res<SimTick>,
    fixed_time: Res<Time<Fixed>>,
    input: Res<TimeUpdateTimingInput>,
    start: Res<SimulationTimingStart>,
    budget: Res<FixedServiceBudget>,
    mut profile: ResMut<SimulationTimingProfile>,
    transport: Res<TimeTransport>,
    strategy: Res<bevy::time::TimeUpdateStrategy>,
    execution: Res<lunco_core_runtime::SimulationExecutionMode>,
    mut throughput: ResMut<TransportThroughput>,
    timeline: Res<SimulationTimeline>,
) {
    let automatic = matches!(*strategy, bevy::time::TimeUpdateStrategy::Automatic)
        && *execution == lunco_core_runtime::SimulationExecutionMode::Realtime;
    throughput.observe(
        Instant::now(),
        tick.0,
        (automatic && input.running && transport.is_running()).then_some(transport.rate),
        &timeline,
    );
    let max_delta_limited_simulation_secs = if input.running {
        input.raw_real_delta_secs.map(|raw_delta_secs| {
            (raw_delta_secs - input.virtual_max_delta_secs).max(0.0) * input.effective_rate
        })
    } else {
        input.raw_real_delta_secs.map(|_| 0.0)
    };
    profile.record_loop(FixedLoopTimingSample {
        service_secs: budget.spent.as_secs_f64(),
        fixed_steps: tick.0.wrapping_sub(start.loop_started),
        max_delta_limited_simulation_secs,
        pending_simulation_secs: fixed_time.overstep().as_secs_f64(),
    });
}

/// J2000.0 epoch as a Julian Date (TDB). Default mission epoch.
pub const J2000_JD: f64 = 2_451_545.0;

/// Transport play state. Replaces the scattered `paused` booleans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
pub enum TransportMode {
    /// Time advances at `rate`.
    #[default]
    Playing,
    /// Time is held; tick frozen, epoch frozen.
    Paused,
}

/// The transport authority: the single internal source of truth for play state
/// and rate. UI and input surfaces dispatch [`SetTimeTransport`], which updates
/// this resource — it is the sole play/rate authority.
#[derive(Resource, Debug, Clone, Copy, Reflect)]
#[reflect(Resource)]
pub struct TimeTransport {
    /// Play / pause.
    pub mode: TransportMode,
    /// Speed multiplier relative to real time (1.0 = realtime).
    pub rate: f64,
}

/// A pause explicitly requested while a scene transaction is waiting for its
/// scene-epoch boundary. The transport command is synchronous, but selection is
/// deferred; retaining this intent lets `restart_scene(); pause()` pause the
/// replacement scene.
#[derive(Resource, Debug, Default)]
pub(crate) struct PendingScenePause(pub bool);

impl Default for TimeTransport {
    fn default() -> Self {
        Self {
            mode: TransportMode::Playing,
            rate: 1.0,
        }
    }
}

impl SceneResource for TimeTransport {
    fn clear_scene(&mut self) {
        // The requested rate belongs to the outgoing scene. The scene-time
        // lifecycle owns the play/pause intent of the replacement.
        self.rate = Self::default().rate;
    }
}

impl TimeTransport {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !self.rate.is_finite() || !(MIN_REALTIME_RATE..=MAX_REALTIME_RATE).contains(&self.rate) {
            return Err(format!(
                "live transport rate must be finite and within {}..={}x",
                MIN_REALTIME_RATE, MAX_REALTIME_RATE
            ));
        }
        Ok(())
    }

    /// Is time actually flowing (playing AND rate > 0)?
    #[inline]
    pub fn is_running(&self) -> bool {
        matches!(self.mode, TransportMode::Playing) && self.rate > 0.0
    }
}

/// The calendar conversion mapping — the bridge between the discrete `tick` and
/// the continuous `epoch` (Julian Date). `epoch0_jd` is the calendar instant at
/// `tick0`. It changes only when an authoritative mission epoch is authored.
#[derive(Debug, Clone, Copy, Reflect)]
pub struct TimeAnchor {
    /// Julian Date (TDB) at `tick0`.
    pub epoch0_jd: f64,
    /// The tick that maps to `epoch0_jd`.
    pub tick0: u64,
}

impl Default for TimeAnchor {
    fn default() -> Self {
        Self {
            epoch0_jd: J2000_JD,
            tick0: 0,
        }
    }
}

impl TimeAnchor {
    /// Continuous seconds since this anchor on the simulation timeline.
    /// Wrapping-safe. (For the *integrator* clock / MET use
    /// [`MissionClock::sim_secs`]; this is the calendar mapping's own offset.)
    #[inline]
    pub fn secs_since(&self, tick: u64, timeline: &SimulationTimeline) -> f64 {
        timeline.rates().seconds_between(self.tick0, tick)
    }

    /// Derived epoch (Julian Date, TDB): `epoch0 + secs_since/86400`. **Pure** —
    /// no accumulation, seekable, frame-rate independent.
    #[inline]
    pub fn epoch_jd(&self, tick: u64, timeline: &SimulationTimeline) -> f64 {
        self.epoch0_jd + self.secs_since(tick, timeline) / SECS_PER_DAY
    }
}

/// The mission clock: the fixed mission origin (for the integrator `sim_secs` /
/// MET) and the re-anchorable calendar mapping.
#[derive(Resource, Debug, Clone, Copy, Reflect)]
#[reflect(Resource)]
pub struct MissionClock {
    /// Fixed mission-start tick — defines the integrator clock (`sim_secs`/MET
    /// base). It moves only on an explicit mission reset.
    pub mission_tick0: u64,
    /// Epoch at `mission_tick0` — the MET calendar origin.
    pub mission_epoch0_jd: f64,
    /// Epoch↔tick calendar mapping.
    pub anchor: TimeAnchor,
}

impl Default for MissionClock {
    fn default() -> Self {
        Self {
            mission_tick0: 0,
            mission_epoch0_jd: J2000_JD,
            anchor: TimeAnchor::default(),
        }
    }
}

impl MissionClock {
    /// Construct a clock anchored at `epoch0_jd` for the given starting tick
    /// (sets both the mission origin and the calendar anchor).
    pub fn anchored(epoch0_jd: f64, tick0: u64) -> Self {
        Self {
            mission_tick0: tick0,
            mission_epoch0_jd: epoch0_jd,
            anchor: TimeAnchor { epoch0_jd, tick0 },
        }
    }

    /// The integrator clock: continuous sim seconds since mission start.
    /// Seconds from `mission_tick0` on the simulation timeline. This is the time the USD
    /// animation sampler keys on.
    #[inline]
    pub fn sim_secs(&self, tick: u64, timeline: &SimulationTimeline) -> f64 {
        timeline.rates().seconds_between(self.mission_tick0, tick)
    }

    /// The current derived epoch for the authoritative simulation tick.
    #[inline]
    pub fn epoch_jd(&self, tick: u64, timeline: &SimulationTimeline) -> f64 {
        self.anchor.epoch_jd(tick, timeline)
    }

    /// Mission Elapsed Time, in seconds: calendar elapsed since mission start
    /// (`(epoch − mission_epoch0)·86400`).
    #[inline]
    pub fn met_secs(&self, tick: u64, timeline: &SimulationTimeline) -> f64 {
        (self.epoch_jd(tick, timeline) - self.mission_epoch0_jd) * SECS_PER_DAY
    }
}

/// The derived causal time view every simulation consumer reads. Published after
/// the fixed loop from its latest completed [`SimTick`].
#[derive(Resource, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Resource)]
pub struct WorldTime {
    /// Base epoch (Julian Date, TDB) before the CelestialTime rate and offset.
    pub epoch_jd: f64,
    /// Integrator clock seconds since mission start — the animation sampler key.
    pub sim_secs: f64,
    /// Mission Elapsed Time, seconds.
    pub met_secs: f64,
}

impl WorldTime {
    /// The causal time at the boundary that `tick` ended on.
    fn at_tick(tick: SimTick, clock: &MissionClock, timeline: &SimulationTimeline) -> Self {
        Self {
            epoch_jd: clock.epoch_jd(tick.0, timeline),
            sim_secs: clock.sim_secs(tick.0, timeline),
            met_secs: clock.met_secs(tick.0, timeline),
        }
    }
}

/// The single celestial epoch sample, published from the `CelestialTime`
/// affine child of [`WorldTime`]. Celestial placement, body rotation, the
/// semantic SunState, rendered shadows, and celestial geometry queries read
/// this same sample. Physics and Modelica retain their ordinary cadence; model
/// inputs derived from this sample are read at their existing communication
/// points. Inside a step it is the start of that step ([`StepTimeSet`]); between
/// updates it is the moment to draw.
#[derive(Resource, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Resource)]
pub struct CelestialTime {
    /// Shared celestial epoch (Julian Date, TDB).
    pub epoch_jd: f64,
    /// Seconds the celestial clock advanced to this epoch, in the step before or
    /// since the last frame.
    pub delta_secs: f64,
}

/// Render-time sample interpolated between completed physical ticks.
///
/// `sim_tick` advances monotonically within completed physical intervals,
/// using the retained fixed accumulator. A mission change starts a new sample
/// history. Physics rendering and authored animation consume this same sample.
/// Causal simulation continues to read [`WorldTime`] at integral `SimTick`s.
#[derive(Resource, Debug, Clone, Copy, Default, Reflect, PartialEq)]
#[reflect(Resource)]
pub struct SimulationPresentationTime {
    /// Interpolated physical tick, in fixed-step units.
    pub sim_tick: f64,
    /// TDB epoch corresponding to `sim_tick`.
    pub epoch_jd: f64,
    /// Mission simulation seconds corresponding to `sim_tick`.
    pub sim_secs: f64,
    /// Mission elapsed seconds corresponding to `sim_tick`.
    pub met_secs: f64,
    /// Render-time advance since the previous presentation sample.
    pub delta_secs: f64,
    /// Fixed-step interpolation fraction used to form this sample.
    pub interpolation: f64,
}

/// Publishes the physical-time render sample in `RunFixedMainLoop`, after
/// fixed execution and before physical transform easing.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimulationPresentationTimeSet;

fn interpolated_sim_tick(completed_tick: u64, mission_tick0: u64, alpha: f64) -> f64 {
    if completed_tick <= mission_tick0 {
        completed_tick as f64
    } else {
        completed_tick.saturating_sub(1) as f64 + alpha.clamp(0.0, 1.0)
    }
}

/// Publish one bounded, monotonic sample for every physical presentation reader.
/// Coupling readiness admits fixed steps; it does not select the render phase.
/// Pause, or a presentation World following a held recording clock
/// ([`PresentCompletedTick`]), presents the completed endpoint, which remains
/// displayed on resume until a newer completed interval is available. No
/// pacing demand is consumed.
pub fn update_simulation_presentation_time(
    tick: Res<SimTick>,
    mission: Res<MissionClock>,
    timeline: Res<SimulationTimeline>,
    fixed: Res<Time<Fixed>>,
    virtual_time: Res<Time<Virtual>>,
    completed: Option<Res<PresentCompletedTick>>,
    mut presentation: ResMut<SimulationPresentationTime>,
) {
    let reset = mission.is_changed();
    let requested_alpha =
        if virtual_time.is_paused() || completed.is_some_and(|completed| completed.0) {
            1.0
        } else {
            fixed.overstep_fraction_f64().clamp(0.0, 1.0)
        };
    let interval_start = tick.0.saturating_sub(1) as f64;
    let sim_tick = if reset {
        tick.0 as f64
    } else {
        interpolated_sim_tick(tick.0, mission.mission_tick0, requested_alpha)
            .max(presentation.sim_tick)
            .clamp(interval_start, tick.0 as f64)
    };
    let alpha = if tick.0 <= mission.mission_tick0 {
        1.0
    } else {
        sim_tick - interval_start
    };
    let rates = timeline.rates();
    let sim_secs = rates.seconds_between_fractional(mission.mission_tick0, sim_tick);
    let epoch_jd = mission.anchor.epoch0_jd
        + rates.seconds_between_fractional(mission.anchor.tick0, sim_tick) / SECS_PER_DAY;
    let met_secs = (epoch_jd - mission.mission_epoch0_jd) * SECS_PER_DAY;
    let delta_secs = if reset {
        0.0
    } else {
        sim_secs - presentation.sim_secs
    };
    let next = SimulationPresentationTime {
        sim_tick,
        epoch_jd,
        sim_secs,
        met_secs,
        delta_secs,
        interpolation: alpha,
    };
    if *presentation != next {
        *presentation = next;
    }
}

/// System set projecting causal admission onto Bevy's clock before `TimeSystems`
/// samples the next virtual delta.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClockProjectionSet;

/// PreUpdate boundary after owners have recorded their current lifecycle and
/// simulation-progress admissions, before the fixed loop evaluates them.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimulationAdmissionSet;

/// Native owners settle their integration outcome here before verified-interval
/// work in `FixedLast`: FMI dispatch and completed-interval sampling.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FixedCycleVerificationSet;

/// System set publishing the completed physical tick as [`WorldTime`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorldTimeSet;

/// Publish the causal [`WorldTime`] projection from the latest completed fixed
/// tick. Running after the fixed loop keeps readers from observing a clock that
/// is one rendered frame behind a burst of physical ticks.
pub fn advance_world_clock(
    tick: Res<SimTick>,
    clock: Res<MissionClock>,
    timeline: Res<SimulationTimeline>,
    mut world: ResMut<WorldTime>,
) {
    *world = WorldTime::at_tick(*tick, &clock, &timeline);
}

/// Run condition: the simulation waits for a person, or its scene has not
/// taken a step yet. What a step solves is then solved per update, so that a
/// scene is complete before its first step and follows edits while paused. A
/// step delayed by a slow computer or model does not count.
pub fn simulation_is_parked(
    transport: Option<Res<TimeTransport>>,
    steps: Option<Res<SimulationStepControl>>,
    tick: Option<Res<SimTick>>,
    mission: Option<Res<MissionClock>>,
) -> bool {
    transport.is_some_and(|transport| !transport.is_running())
        || steps.is_some_and(|steps| steps.is_held())
        || tick
            .zip(mission)
            .is_none_or(|(tick, mission)| tick.0 <= mission.mission_tick0)
}

/// Drop the whole steps still owed and keep the started one. A computer that
/// cannot reach the requested rate owes steps; they belong to that rate, and
/// served after it changes they would run the simulation at the old speed.
fn retire_owed_steps(fixed: &mut Time<Fixed>) {
    let started = fixed
        .timestep()
        .mul_f64(fixed.overstep_fraction_f64().fract());
    let owed = fixed.overstep().saturating_sub(started);
    if owed >= fixed.timestep() {
        fixed.discard_overstep(owed);
    }
}

/// The rate a session client steps at to keep pace with its host, instead of
/// the transport's requested rate; `None` steps at the requested one.
///
/// The transport stays what the session asked for. The session layer sets this
/// when the host achieves less than that and clears it on leaving.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct HostPacedRate(pub Option<f64>);

/// Project transport and scene preparation onto the pacing clock. Coupling
/// gates fixed execution while its elapsed demand remains queued. A new rate
/// starts without the steps owed at the old one.
pub fn project_time_transport(world: &mut World) {
    let transport = *world.resource::<TimeTransport>();
    let paced_rate = world.resource::<HostPacedRate>().0;
    let admission_held = world
        .get_resource::<lunco_core_runtime::SimulationProgress>()
        .is_some_and(lunco_core_runtime::SimulationProgress::is_held);
    let scene_time_pending = world
        .get_resource::<SceneTimeState>()
        .is_some_and(SceneTimeState::holds_simulation);
    let held = world.resource::<SimulationStepControl>().is_held();
    let faulted = world.resource::<lunco_core::RuntimeFaults>().active();
    let rate_changed;
    let result = {
        let mut virtual_time = world.resource_mut::<Time<Virtual>>();
        let before = (
            virtual_time.relative_speed_f64().to_bits(),
            virtual_time.is_paused(),
        );
        let result = project_transport_state(
            &transport,
            paced_rate,
            virtual_time.bypass_change_detection(),
            admission_held || scene_time_pending || held || faulted,
        );
        if before
            != (
                virtual_time.relative_speed_f64().to_bits(),
                virtual_time.is_paused(),
            )
        {
            virtual_time.set_changed();
        }
        rate_changed = before.0 != virtual_time.relative_speed_f64().to_bits();
        result
    };
    if rate_changed {
        retire_owed_steps(&mut world.resource_mut::<Time<Fixed>>());
    }
    if let Err(detail) = result {
        world.resource_mut::<lunco_core::RuntimeFaults>().raise(
            "simulation-transport-invalid",
            None,
            "simulation transport",
            detail,
        );
        let mut virtual_time = world.resource_mut::<Time<Virtual>>();
        if !virtual_time.is_paused() {
            virtual_time.pause();
        }
    }
}

/// Apply transport, the pace of a session host and an owner-supplied
/// preparation hold to the pacing clock.
/// Invalid state leaves the clock untouched and returns its owner diagnostic.
pub fn project_transport_state(
    transport: &TimeTransport,
    paced_rate: Option<f64>,
    virtual_time: &mut Time<Virtual>,
    admission_hold: bool,
) -> Result<(), String> {
    transport.validate()?;
    if let Some(rate) = paced_rate
        && !(rate.is_finite() && rate > 0.0)
    {
        return Err(format!(
            "the pace of the session host is not a rate: {rate}"
        ));
    }
    let paused = matches!(transport.mode, TransportMode::Paused) || admission_hold;

    // Frozen transport is projected onto Bevy's `paused` flag, never onto
    // `relative_speed = 0`. Consumers treat relative speed as a divisor, so a
    // positive configured rate is retained while Bevy's pause state supplies
    // the zero effective speed.
    let configured = paced_rate.unwrap_or(transport.rate);

    // Control projection is **change-driven**: only touch `Time<Virtual>` when the
    // rate actually changed. Comparing the value (rather than gating the whole
    // system on `resource_changed`) keeps it self-healing — if anything clobbers
    // `relative_speed` out of band, the mismatch is corrected next frame — while
    // avoiding a redundant per-frame write and the spurious change-detection it
    // would trigger. This runs before `TimeSystems` samples a new virtual delta.
    if virtual_time.relative_speed_f64() != configured {
        virtual_time.set_relative_speed_f64(configured);
    }
    if paused != virtual_time.is_paused() {
        if paused {
            virtual_time.pause();
        } else {
            virtual_time.unpause();
        }
    }
    Ok(())
}

/// Installs the mission-time spine: resources, the `PreUpdate` derivation step,
/// and presentation interpolation. Scene epoch selection belongs to the
/// required `scene.time.select` Rhai policy; the settled USD owner submits its
/// validated decision through [`ApplySceneTimeSelection`]. Add once
/// (guarded callers use [`App::is_plugin_added`]). The celestial sample is a
/// scaled child of [`WorldTime`]; consumers share it without changing the
/// physical fixed-step cadence.
pub struct TimePlugin;

impl Plugin for TimePlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(
            PreUpdate,
            (
                lunco_core_runtime::SimulationProgressAdmissionSet
                    .after(lunco_core::RuntimeCycleSet::EntityIndex),
                SimulationAdmissionSet.after(lunco_core_runtime::SimulationProgressAdmissionSet),
            ),
        )
        .configure_sets(
            First,
            ClockProjectionSet
                .after(lunco_core_runtime::SimulationCompletionSet)
                .before(TimeSystems),
        );
        // `SimTick` lives in `lunco-core`; `init_resource` is idempotent, so this
        // is harmless where another plugin also inserts it and makes the spine
        // self-sufficient where it doesn't.
        // Own admission here as well. The fixed runner bounds work while
        // retaining pending time; consumers must not clip the virtual input.
        app.init_scene_resource_with::<Time<Virtual>>(|clock| {
            // The current frame may already have sampled the outgoing scene's
            // rate before teardown. Do not admit that delta into its successor.
            clock.advance_by(Duration::ZERO);
        })
        .init_scene_resource_with::<Time<Fixed>>(|clock| {
            // Preserve the completed application clock and quantum, but retire
            // all unexecuted demand belonging to the removed causal world.
            clock.discard_overstep(clock.overstep());
        });
        // First runs before scene-transition observers and PreUpdate admission.
        // Keep the virtual clock closed through that first time sample so a
        // startup hold cannot arrive after Bevy has already produced a fixed
        // delta. The time spine opens it only after the startup state is known.
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        // Admit the complete running delta. The fixed runner, not Bevy's
        // input clamp, owns the bounded amount of work performed this update.
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::MAX);

        app.init_schedule(lunco_core_runtime::SimulationCompletions)
            .init_resource::<lunco_core_runtime::SimulationProgress>();
        app.init_resource::<SimTick>()
            .init_resource::<lunco_core_runtime::FramePacingDemand>()
            .init_resource::<SimulationTimingProfile>()
            .init_resource::<TimeUpdateTimingInput>()
            .init_resource::<SimulationTimingStart>()
            .init_resource::<FixedServiceBudget>()
            .init_resource::<FixedServiceLimits>()
            .init_scene_resource::<TransportThroughput>()
            .init_resource::<lunco_core_runtime::SimulationExecutionMode>()
            .init_resource::<MissionClock>()
            .init_resource::<SimulationTimeline>()
            .init_scene_resource::<TimeTransport>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<PendingScenePause>()
            .init_resource::<TransportAuthority>()
            .init_resource::<HostPacedRate>()
            .init_resource::<WorldTime>()
            .init_resource::<CelestialTime>()
            .init_resource::<SimulationPresentationTime>()
            .register_type::<MissionClock>()
            .register_type::<lunco_core_runtime::SimulationExecutionMode>()
            .register_type::<TimeTransport>()
            .register_type::<WorldTime>()
            .register_type::<CelestialTime>()
            .register_type::<SimulationPresentationTime>()
            .add_observer(domain::on_apply_scene_time_selection)
            .add_observer(domain::on_scene_transition_started)
            .add_observer(domain::on_scene_transition_failed)
            .add_observer(domain::on_scene_owner_retired)
            .add_observer(domain::on_scene_transition_completed)
            .add_systems(First, capture_time_update_timing.after(TimeSystems))
            .add_systems(
                RunFixedMainLoop,
                begin_fixed_loop_timing.in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop),
            )
            .add_systems(
                RunFixedMainLoop,
                finish_fixed_loop_timing
                    .after(lunco_core::RuntimeCycleSet::Presentation)
                    .before(RunFixedMainLoopSystems::AfterFixedMainLoop),
            )
            .configure_sets(
                RunFixedMainLoop,
                lunco_core::RuntimeCycleSet::Presentation
                    .after(RunFixedMainLoopSystems::FixedMainLoop)
                    .before(RunFixedMainLoopSystems::AfterFixedMainLoop),
            )
            .add_systems(
                First,
                domain::follow_host_transport
                    .before(ClockProjectionSet)
                    .run_if(
                        resource_changed::<TransportAuthority>
                            .or_eager(resource_changed::<TimeTransport>),
                    ),
            )
            .add_systems(First, project_time_transport.in_set(ClockProjectionSet))
            .add_systems(
                First,
                realtime::sync_simulation_pacing.after(ClockProjectionSet),
            );

        app.remove_systems_in_set(
            RunFixedMainLoop,
            bevy::time::run_fixed_main_schedule,
            bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly,
        )
        .expect("Bevy TimePlugin fixed runner must be installed before LunCo TimePlugin");
        app.add_systems(
            RunFixedMainLoop,
            run_admitted_fixed_main_schedule.in_set(RunFixedMainLoopSystems::FixedMainLoop),
        );

        app.add_systems(PostUpdate, advance_world_clock.in_set(WorldTimeSet));
        app.add_systems(
            RunFixedMainLoop,
            update_simulation_presentation_time
                .in_set(SimulationPresentationTimeSet)
                .in_set(RunFixedMainLoopSystems::AfterFixedMainLoop),
        );

        stepping::install(app);
        recording_clock::install(app);
        lifecycle::install(app);
        // The clock tree (T5): TimeDomain/Playback/TimeBinding + the per-frame
        // resolve into `ResolvedDomains` (in `DomainResolveSet`, `Update`).
        domain::build_domain_tree(app);
        // The constant-rate, never-paused presentation step (doc 19 §11e-bis). Beside
        // `FixedUpdate` (the sim's tick), not instead of it — see `interaction`.
        interaction::build_interaction_cadence(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_core_runtime::DEFAULT_SIMULATION_HZ;

    const EPS: f64 = 1e-9;

    #[test]
    fn render_time_interpolates_only_between_completed_physics_ticks() {
        assert_eq!(interpolated_sim_tick(0, 0, 0.75), 0.0);
        assert_eq!(interpolated_sim_tick(10, 0, 0.0), 9.0);
        assert_eq!(interpolated_sim_tick(10, 0, 0.5), 9.5);
        assert_eq!(interpolated_sim_tick(10, 0, 1.0), 10.0);
        assert_eq!(interpolated_sim_tick(64, 0, 0.5), 63.5);
        assert_eq!(interpolated_sim_tick(64, 0, 1.0), 64.0);
        assert_eq!(interpolated_sim_tick(64, 0, 1.5), 64.0);
        assert!(interpolated_sim_tick(64, 0, 0.5) <= 64.0);
    }

    #[test]
    fn render_time_tracks_physics_fraction_and_holds_at_pause() {
        let mut app = App::new();
        let mut fixed = Time::<Fixed>::default();
        fixed.set_timestep(Duration::from_secs(1));
        app.insert_resource(SimTick(0))
            .insert_resource(MissionClock::anchored(J2000_JD, 0))
            .init_resource::<SimulationTimeline>()
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(fixed)
            .init_resource::<SimulationPresentationTime>()
            .add_systems(PostUpdate, update_simulation_presentation_time);

        app.update();
        app.world_mut().resource_mut::<SimTick>().0 = 10;
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(Duration::from_millis(500));
        app.update();
        let presentation = *app.world().resource::<SimulationPresentationTime>();
        assert_eq!(presentation.sim_tick, 9.5);
        assert_eq!(presentation.sim_secs, 9.5 * (1.0 / DEFAULT_SIMULATION_HZ));

        app.world_mut().resource_mut::<SimTick>().0 = 64;
        app.update();
        assert_eq!(
            app.world()
                .resource::<SimulationPresentationTime>()
                .sim_tick,
            63.5
        );

        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.update();
        assert_eq!(
            app.world()
                .resource::<SimulationPresentationTime>()
                .sim_tick,
            64.0,
            "pause presents the latest completed physics tick"
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<SimulationPresentationTime>()
                .sim_tick,
            64.0,
            "presentation remains fixed while the physical tick is paused"
        );
    }

    #[test]
    fn render_time_never_rewinds_when_a_hold_clears() {
        let mut app = App::new();
        let mut fixed = Time::<Fixed>::from_seconds(1.0);
        fixed.accumulate_overstep(Duration::from_millis(250));
        app.insert_resource(SimTick(0))
            .insert_resource(MissionClock::anchored(J2000_JD, 0))
            .init_resource::<SimulationTimeline>()
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(fixed)
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .init_resource::<SimulationPresentationTime>()
            .add_systems(PostUpdate, update_simulation_presentation_time);
        app.update();

        for paused in [false, true] {
            app.world_mut().resource_mut::<SimTick>().0 += 1;
            app.update();
            if paused {
                app.world_mut().resource_mut::<Time<Virtual>>().pause();
            } else {
                app.world_mut()
                    .resource_mut::<lunco_core_runtime::SimulationBarrier>()
                    .held = true;
            }
            app.update();
            if !paused {
                assert_eq!(
                    app.world()
                        .resource::<SimulationPresentationTime>()
                        .interpolation,
                    0.25,
                    "a pending participant must not select a different render phase"
                );
                app.world_mut()
                    .resource_mut::<Time<Fixed>>()
                    .accumulate_overstep(Duration::from_millis(750));
                app.update();
                app.world_mut()
                    .resource_mut::<Time<Fixed>>()
                    .discard_overstep(Duration::from_millis(750));
            }
            let held = *app.world().resource::<SimulationPresentationTime>();
            assert_eq!(held.interpolation, 1.0);
            app.world_mut().resource_mut::<Time<Virtual>>().unpause();
            app.world_mut()
                .resource_mut::<lunco_core_runtime::SimulationBarrier>()
                .held = false;
            app.update();
            let resumed = *app.world().resource::<SimulationPresentationTime>();
            assert_eq!(
                resumed.sim_tick, held.sim_tick,
                "hold release rewound rendering"
            );
            assert_eq!(resumed.interpolation, 1.0);
            assert_eq!(resumed.delta_secs, 0.0);

            app.world_mut().resource_mut::<SimTick>().0 += 1;
            app.update();
            let advanced = *app.world().resource::<SimulationPresentationTime>();
            assert_eq!(advanced.sim_tick, held.sim_tick + 0.25);
            assert_eq!(advanced.interpolation, 0.25);
        }
    }

    #[test]
    fn epoch_derives_from_tick_no_accumulation() {
        let timeline = SimulationTimeline::default();
        let a = TimeAnchor {
            epoch0_jd: J2000_JD,
            tick0: 0,
        };
        // 60 ticks = 1 second = 1/86400 day.
        assert!((a.epoch_jd(60, &timeline) - (J2000_JD + 1.0 / SECS_PER_DAY)).abs() < EPS);
        // One full day later.
        let day_ticks = (SECS_PER_DAY * DEFAULT_SIMULATION_HZ) as u64;
        assert!((a.epoch_jd(day_ticks, &timeline) - (J2000_JD + 1.0)).abs() < EPS);
        // Deriving twice gives the identical value (no drift).
        assert_eq!(a.epoch_jd(12_345, &timeline), a.epoch_jd(12_345, &timeline));
    }

    #[test]
    fn sim_secs_round_trips_from_mission_origin() {
        let c = MissionClock::anchored(J2000_JD, 1_000);
        let timeline = SimulationTimeline::default();
        assert!(c.sim_secs(1_000, &timeline).abs() < EPS);
        assert!((c.sim_secs(1_060, &timeline) - 1.0).abs() < EPS);
        // Before the origin → negative (wrapping-safe).
        assert!((c.sim_secs(940, &timeline) + 1.0).abs() < EPS);
    }

    #[test]
    fn realtime_rate_options_stay_inside_the_causal_transport() {
        assert!(!REALTIME_RATE_OPTIONS.is_empty());
        assert_eq!(
            REALTIME_RATE_OPTIONS.first().copied(),
            Some(MIN_REALTIME_RATE)
        );
        assert!(
            REALTIME_RATE_OPTIONS
                .windows(2)
                .all(|rates| rates[0] < rates[1])
        );
        assert_eq!(
            REALTIME_RATE_OPTIONS.last().copied(),
            Some(MAX_REALTIME_RATE)
        );
        assert!(REALTIME_RATE_OPTIONS.iter().all(|&rate| {
            TimeTransport {
                mode: TransportMode::Playing,
                rate,
            }
            .validate()
            .is_ok()
        }));
        assert_eq!(realtime_rate_label(0.1), "0.1x");
        assert_eq!(realtime_rate_label(1.0), "1x");
    }

    #[derive(Resource, Default)]
    struct FixedRunCount(u32);

    fn count_fixed_runs(mut count: ResMut<FixedRunCount>) {
        count.0 += 1;
    }

    #[test]
    fn ready_participant_receipts_release_the_next_cycle_in_the_same_update() {
        #[derive(Resource, Default)]
        struct Receipt {
            ready: bool,
            admitted: u32,
            fail: bool,
            progress_hold: bool,
        }
        fn submit(
            mut runs: ResMut<FixedRunCount>,
            mut receipt: ResMut<Receipt>,
            mut barrier: ResMut<lunco_core_runtime::SimulationBarrier>,
            mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
        ) {
            runs.0 += 1;
            receipt.ready = true;
            if receipt.progress_hold {
                progress.acquire(
                    lunco_core_runtime::SimulationProgressKey::scene_interaction(),
                    "test receipt",
                );
            } else {
                barrier.held = true;
            }
        }
        fn complete(
            mut receipt: ResMut<Receipt>,
            mut barrier: ResMut<lunco_core_runtime::SimulationBarrier>,
            mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
            mut faults: ResMut<lunco_core::RuntimeFaults>,
        ) {
            if receipt.ready {
                receipt.ready = false;
                if receipt.fail {
                    faults.raise(
                        "test-receipt-rejected",
                        None,
                        "test participant",
                        "invalid receipt",
                    );
                    return;
                }
                receipt.admitted += 1;
                barrier.held = false;
                progress.release(lunco_core_runtime::SimulationProgressKey::scene_interaction());
            }
        }
        for (manual, progress_hold) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut app = App::new();
            app.add_plugins((bevy::time::TimePlugin, TimePlugin))
                .init_resource::<FixedRunCount>()
                .init_resource::<Receipt>()
                .init_resource::<lunco_core_runtime::SimulationProgress>()
                .init_resource::<lunco_core_runtime::SimulationBarrier>()
                .add_systems(FixedUpdate, submit)
                .add_systems(lunco_core_runtime::SimulationCompletions, complete);
            app.world_mut().resource_mut::<Receipt>().progress_hold = progress_hold;
            app.update();
            let quantum = app.world().resource::<Time<Fixed>>().timestep();
            if manual {
                app.world_mut()
                    .resource_mut::<SimulationStepControl>()
                    .request(Some(true), Some(3), true, crate::StepReply::default())
                    .unwrap();
                app.world_mut()
                    .resource_mut::<Time<Virtual>>()
                    .advance_by(Duration::ZERO);
            } else {
                app.world_mut()
                    .resource_mut::<Time<Virtual>>()
                    .advance_by(quantum * 3);
            }
            app.world_mut().run_schedule(RunFixedMainLoop);
            assert_eq!(
                app.world().resource::<FixedRunCount>().0,
                3,
                "ready receipts must not limit physics to one cycle per application update"
            );
            assert_eq!(app.world().resource::<Receipt>().admitted, 2);
            assert_eq!(app.world().resource::<Time<Fixed>>().elapsed(), quantum * 3);
            assert_eq!(
                app.world().resource::<Time<Fixed>>().overstep(),
                Duration::ZERO
            );
            app.world_mut().resource_mut::<Receipt>().fail = true;
            app.world_mut()
                .resource_mut::<SimulationStepControl>()
                .request(Some(true), Some(2), true, crate::StepReply::default())
                .unwrap();
            app.world_mut()
                .resource_mut::<Time<Virtual>>()
                .advance_by(Duration::ZERO);
            app.world_mut().run_schedule(RunFixedMainLoop);
            assert!(app.world().resource::<lunco_core::RuntimeFaults>().active());
            assert_eq!(
                app.world().resource::<SimulationStepControl>().remaining(),
                0,
                "a rejected boundary receipt cancels pending demand before returning to the host"
            );
            assert_eq!(app.world().resource::<FixedRunCount>().0, 3);
        }
    }

    #[test]
    fn scene_time_holds_the_fixed_simulation_only_while_a_scene_selects_its_epoch() {
        fn cycle(mut count: ResMut<FixedRunCount>) {
            count.0 += 1;
        }
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::ZERO,
            ))
            .init_resource::<FixedRunCount>()
            .init_resource::<SceneTimeState>()
            .add_systems(FixedUpdate, cycle);
        app.update();
        let step = |app: &mut App| {
            app.world_mut()
                .resource_mut::<SimulationStepControl>()
                .request(Some(true), Some(1), true, crate::StepReply::default())
                .unwrap();
            app.update();
            app.world().resource::<FixedRunCount>().0
        };
        assert_eq!(
            step(&mut app),
            1,
            "no scene: application participants advance"
        );
        let load = lunco_core::SceneTransitionCoordinator::default().start(
            lunco_core::SceneTransition::Load {
                path: "scene.usda".to_owned(),
                root_prim: String::new(),
            },
        );
        app.world_mut()
            .resource_mut::<SceneTimeState>()
            .begin_scene_load(load);
        assert_eq!(step(&mut app), 1, "a loading scene holds the simulation");
        app.world_mut()
            .resource_mut::<SceneTimeState>()
            .finish_selection_application();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 1);
        app.update();
        assert_eq!(
            app.world().resource::<FixedRunCount>().0,
            2,
            "the held step runs once the epoch is installed"
        );
    }

    #[test]
    fn manual_cycles_use_the_shared_runner_and_preserve_admission_barriers() {
        fn cycle(
            mut count: ResMut<FixedRunCount>,
            mut tick: ResMut<SimTick>,
            mut barrier: ResMut<lunco_core_runtime::SimulationBarrier>,
            mut control: ResMut<SimulationStepControl>,
        ) {
            assert!(control.is_cycle_active());
            count.0 += 1;
            tick.0 += 1;
            if count.0 == 1 {
                barrier.held = true;
            }
            if count.0 == 5 {
                control
                    .request(Some(false), None, true, crate::StepReply::default())
                    .unwrap();
            }
        }
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::ZERO,
            ))
            .init_resource::<FixedRunCount>()
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .add_systems(FixedUpdate, cycle);
        app.update();
        let quantum = app.world().resource::<Time<Fixed>>().timestep();
        app.world_mut()
            .resource_mut::<SimulationStepControl>()
            .request(Some(true), Some(3), true, crate::StepReply::default())
            .unwrap();
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 1);
        assert_eq!(
            app.world().resource::<SimulationStepControl>().remaining(),
            2
        );
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 1);
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationBarrier>()
            .held = false;
        let hold = lunco_core_runtime::SimulationProgressKey::scene_interaction();
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationProgress>()
            .acquire(hold, "edit");
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 1);
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationProgress>()
            .release(hold);
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 3);
        assert_eq!(app.world().resource::<Time<Fixed>>().elapsed(), quantum * 3);
        assert_eq!(
            app.world().resource::<Time<Virtual>>().elapsed(),
            quantum * 3
        );
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        assert!(
            app.world_mut()
                .resource_mut::<SimulationStepControl>()
                .request(None, Some(0), true, crate::StepReply::default())
                .is_err()
        );
        app.world_mut()
            .resource_mut::<SimulationStepControl>()
            .request(None, Some(2), true, crate::StepReply::default())
            .unwrap();
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .raise("test-stop", None, "step admission", "stop");
        app.update();
        assert_eq!(
            app.world().resource::<SimulationStepControl>().remaining(),
            0
        );
        assert_eq!(app.world().resource::<FixedRunCount>().0, 3);
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .clear();
        app.world_mut()
            .resource_mut::<SimulationStepControl>()
            .request(None, Some(2), true, crate::StepReply::default())
            .unwrap();
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 5);
        assert_eq!(app.world().resource::<Time<Fixed>>().elapsed(), quantum * 5);
        assert_eq!(
            app.world().resource::<SimulationStepControl>().remaining(),
            0
        );
        assert!(
            !app.world()
                .resource::<SimulationStepControl>()
                .is_cycle_active()
        );
    }

    fn fixed_runs_after_manual_frames(rate: f64) -> u32 {
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::from_secs_f64(1.0 / 120.0),
            ))
            .insert_resource(TimeTransport {
                mode: TransportMode::Playing,
                rate,
            })
            .init_resource::<FixedRunCount>()
            .add_systems(FixedUpdate, count_fixed_runs);

        for _ in 0..120 {
            app.update();
        }

        app.world().resource::<FixedRunCount>().0
    }

    #[test]
    fn realtime_transport_rate_scales_the_real_fixed_schedule() {
        let one_x = fixed_runs_after_manual_frames(1.0);
        let slow = fixed_runs_after_manual_frames(MIN_REALTIME_RATE);
        let four_x = fixed_runs_after_manual_frames(4.0);
        let eight_x = fixed_runs_after_manual_frames(8.0);
        let sixteen_x = fixed_runs_after_manual_frames(16.0);
        let thirty_two_x = fixed_runs_after_manual_frames(32.0);
        let sixty_four_x = fixed_runs_after_manual_frames(MAX_REALTIME_RATE);

        assert!(one_x > 0, "1x never entered FixedUpdate");
        assert!(
            slow <= one_x / 5,
            "0.1x fixed schedule ran {slow} ticks versus {one_x} at 1x"
        );
        assert!(
            four_x >= one_x * 3,
            "4x fixed schedule ran {four_x} ticks versus {one_x} at 1x"
        );
        assert!(
            eight_x >= one_x * 7,
            "8x fixed schedule ran {eight_x} ticks versus {one_x} at 1x"
        );
        assert!(
            sixteen_x >= one_x * 14,
            "16x fixed schedule ran {sixteen_x} ticks versus {one_x} at 1x"
        );
        assert!(
            thirty_two_x >= one_x * 28,
            "32x fixed schedule ran {thirty_two_x} ticks versus {one_x} at 1x"
        );
        assert!(
            sixty_four_x >= one_x * 56,
            "64x fixed schedule ran {sixty_four_x} ticks versus {one_x} at 1x"
        );
    }

    #[test]
    fn realtime_fixed_loop_conserves_hitches_and_bounds_bursts() {
        for rate in [MIN_REALTIME_RATE, 1.0, MAX_REALTIME_RATE] {
            let mut app = App::new();
            app.add_plugins((bevy::time::TimePlugin, TimePlugin))
                .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                    Duration::ZERO,
                ))
                .insert_resource(TimeTransport {
                    mode: TransportMode::Playing,
                    rate,
                })
                .init_resource::<FixedRunCount>()
                .add_systems(FixedUpdate, (count_fixed_runs, count_fixed_ticks));
            let timestep = Duration::from_millis(10);
            app.world_mut()
                .resource_mut::<Time<Fixed>>()
                .set_timestep(timestep);
            app.update();

            let raw_delta = Duration::from_millis(100);
            let admitted = raw_delta.mul_f64(rate);
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(raw_delta));
            app.update();
            let fixed = app.world().resource::<Time<Fixed>>();
            assert_eq!(
                fixed.elapsed() + fixed.overstep(),
                admitted,
                "{rate}x must retain all admitted time from a hitched frame"
            );
            let expected_ticks = (admitted.as_nanos() / timestep.as_nanos()) as u32;
            let completed = app.world().resource::<FixedRunCount>().0;
            assert!(completed > 0 && completed <= expected_ticks.min(MAX_FIXED_STEPS_PER_SERVICE));

            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::ZERO,
            ));
            app.world_mut().resource_mut::<TimeTransport>().mode = TransportMode::Paused;
            let completed = app.world().resource::<FixedRunCount>().0;
            app.update();
            assert_eq!(
                app.world().resource::<FixedRunCount>().0,
                completed,
                "pause must not consume pending fixed cycles"
            );
            let fixed = app.world().resource::<Time<Fixed>>();
            assert_eq!(fixed.elapsed() + fixed.overstep(), admitted);

            app.world_mut().resource_mut::<TimeTransport>().mode = TransportMode::Playing;
            while app.world().resource::<Time<Fixed>>().overstep() >= timestep {
                let before = app.world().resource::<FixedRunCount>().0;
                app.update();
                let after = app.world().resource::<FixedRunCount>().0;
                assert!(after > before && after - before <= MAX_FIXED_STEPS_PER_SERVICE);
                let fixed = app.world().resource::<Time<Fixed>>();
                assert_eq!(fixed.elapsed() + fixed.overstep(), admitted);
            }
            assert_eq!(app.world().resource::<FixedRunCount>().0, expected_ticks);
            assert_eq!(
                app.world().resource::<Time<Fixed>>().overstep(),
                Duration::ZERO
            );
        }
    }

    #[test]
    fn realtime_fixed_loop_service_yield_retains_each_complete_cycle() {
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::ZERO,
            ))
            .init_resource::<FixedRunCount>()
            .add_systems(FixedUpdate, (count_fixed_runs, count_fixed_ticks));
        // Native ECS dispatch exceeds this wall allowance without a sleep or a fake
        // clock. Every app update must still admit one complete causal cycle.
        let quantum = Duration::from_millis(10);
        app.insert_resource(FixedServiceLimits {
            update_wall_service: Duration::from_nanos(1),
        });
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(quantum);
        app.update();
        let admitted = quantum * 8;
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(admitted);
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 1);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            quantum * 7
        );
        app.world_mut().resource_mut::<TimeTransport>().mode = TransportMode::Paused;
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 1);
        app.world_mut().resource_mut::<TimeTransport>().mode = TransportMode::Playing;
        for expected in 2..=8 {
            app.update();
            assert_eq!(app.world().resource::<FixedRunCount>().0, expected);
            let fixed = app.world().resource::<Time<Fixed>>();
            assert_eq!(fixed.elapsed() + fixed.overstep(), admitted);
        }
        app.update();
        assert_eq!(app.world().resource::<FixedRunCount>().0, 8);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::ZERO
        );
    }

    #[test]
    fn host_service_yields_between_cycles_without_discarding_admitted_time() {
        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            TimePlugin,
            lunco_core_runtime::SimulationCompletionPlugin,
        ))
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::ZERO,
        ))
        .init_resource::<FixedRunCount>()
        .add_systems(FixedUpdate, (count_fixed_runs, count_fixed_ticks));
        let quantum = Duration::from_secs(1);
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(quantum);
        app.update();

        let world = app.world_mut();
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(quantum * 3);
        service_pending_simulation(world, || false);
        assert_eq!(world.resource::<FixedRunCount>().0, 0);

        let mut checks = 0;
        service_pending_simulation(world, || {
            checks += 1;
            checks <= 2
        });
        assert_eq!(world.resource::<FixedRunCount>().0, 1);
        let fixed = world.resource::<Time<Fixed>>();
        assert_eq!(fixed.elapsed(), quantum);
        assert_eq!(fixed.overstep(), quantum * 2);

        service_pending_simulation(world, || true);
        assert_eq!(world.resource::<FixedRunCount>().0, 3);
        let fixed = world.resource::<Time<Fixed>>();
        assert_eq!(fixed.elapsed(), quantum * 3);
        assert_eq!(fixed.overstep(), Duration::ZERO);
    }

    #[test]
    fn host_service_shares_cycle_allowance_across_completion_wakes() {
        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            TimePlugin,
            lunco_core_runtime::SimulationCompletionPlugin,
        ))
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::ZERO,
        ))
        .init_resource::<FixedRunCount>()
        .add_systems(FixedUpdate, (count_fixed_runs, count_fixed_ticks));
        let quantum = Duration::from_secs(60);
        app.insert_resource(FixedServiceLimits {
            update_wall_service: Duration::from_secs(60),
        });
        let max_cycles = MAX_FIXED_STEPS_PER_SERVICE;
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(quantum);
        app.update();
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(quantum);
        app.update();

        let world = app.world_mut();
        assert_eq!(world.resource::<FixedRunCount>().0, 1);
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(quantum * (max_cycles + 1));
        for completed in 2..=max_cycles {
            let mut checks = 0;
            service_pending_simulation(world, || {
                checks += 1;
                checks <= 2
            });
            assert_eq!(world.resource::<FixedRunCount>().0, completed);
        }
        assert!(!can_service_pending_simulation(world));
        service_pending_simulation(world, || panic!("the update exhausted its cycle allowance"));
        assert_eq!(world.resource::<Time<Fixed>>().overstep(), quantum * 2);
        app.update();
        let world = app.world_mut();
        assert_eq!(world.resource::<FixedRunCount>().0, max_cycles + 2);
        assert_eq!(world.resource::<Time<Fixed>>().overstep(), Duration::ZERO);

        // The ordinary service deadline has expired. A native host can use
        // otherwise blocked render time without refreshing the cycle allowance.
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(quantum);
        world.resource_mut::<FixedServiceBudget>().deadline = Some(Instant::now());
        assert!(can_service_pending_simulation(world));
        service_pending_simulation(world, || false);
        assert_eq!(world.resource::<FixedRunCount>().0, max_cycles + 2);
        service_pending_simulation(world, || true);
        assert_eq!(world.resource::<FixedRunCount>().0, max_cycles + 3);
        assert_eq!(world.resource::<Time<Fixed>>().overstep(), Duration::ZERO);
    }

    /// A computer that reached 6x of a requested 10x owes the rest. Back at 1x
    /// it must run at 1x at once; at an unchanged rate the steps stay owed.
    #[test]
    fn a_new_rate_starts_without_the_steps_owed_at_the_old_one() {
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin));
        let world = app.world_mut();
        let timestep = world.resource::<Time<Fixed>>().timestep();
        world.resource_mut::<TimeTransport>().rate = 10.0;
        project_time_transport(world);
        let owed = timestep * 240 + timestep / 4;
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(owed);

        project_time_transport(world);
        assert_eq!(world.resource::<Time<Fixed>>().overstep(), owed);

        world.resource_mut::<TimeTransport>().rate = 1.0;
        project_time_transport(world);
        let fixed = world.resource::<Time<Fixed>>();
        assert!(fixed.overstep() < timestep, "{:?}", fixed.overstep());
        assert!((fixed.overstep_fraction() - 0.25).abs() < 1e-3);
        assert_eq!(fixed.elapsed(), Duration::ZERO);
    }

    #[test]
    fn scene_teardown_retires_transport_rate_and_pending_pacing_demand() {
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin));
        let world = app.world_mut();
        let timestep = world.resource::<Time<Fixed>>().timestep();
        world.resource_mut::<SimTick>().0 = 12;
        let mut fixed = world.resource_mut::<Time<Fixed>>();
        fixed.advance_by(timestep * 12);
        fixed.accumulate_overstep(timestep * 60);
        world.resource_mut::<TimeTransport>().rate = 64.0;
        let mut pacing = world.resource_mut::<Time<Virtual>>();
        pacing.set_relative_speed_f64(64.0);
        pacing.advance_by(timestep * 64);

        lunco_core::run_scene_teardown(world);

        let fixed = world.resource::<Time<Fixed>>();
        assert_eq!(fixed.overstep(), Duration::ZERO);
        assert_eq!(fixed.elapsed(), timestep * 12);
        assert_eq!(fixed.timestep(), timestep);
        assert_eq!(world.resource::<SimTick>().0, 12);
        assert_eq!(world.resource::<Time<Virtual>>().delta(), Duration::ZERO);
        assert_eq!(world.resource::<TimeTransport>().rate, 1.0);
        project_time_transport(world);
        assert_eq!(world.resource::<Time<Virtual>>().relative_speed_f64(), 1.0);
    }

    #[test]
    fn transport_throughput_reports_completed_ticks_and_retires_old_windows() {
        let mut throughput = TransportThroughput::default();
        let timeline = SimulationTimeline::default();
        let mut transport = TimeTransport {
            mode: TransportMode::Playing,
            rate: 8.0,
        };
        let start = Instant::now();
        throughput.observe(start, 0, Some(transport.rate), &timeline);
        assert_eq!(throughput.achieved_rate(&transport), None);
        throughput.observe(
            start + Duration::from_secs(1),
            180,
            Some(transport.rate),
            &timeline,
        );
        assert_eq!(throughput.achieved_rate(&transport), Some(3.0));
        transport.rate = 2.0;
        assert_eq!(throughput.achieved_rate(&transport), None);
        throughput.observe(
            start + Duration::from_secs(2),
            240,
            Some(transport.rate),
            &timeline,
        );
        throughput.observe(
            start + Duration::from_secs(3),
            360,
            Some(transport.rate),
            &timeline,
        );
        assert_eq!(throughput.achieved_rate(&transport), Some(2.0));
        transport.mode = TransportMode::Paused;
        assert_eq!(throughput.achieved_rate(&transport), None);
        throughput.observe(start + Duration::from_secs(4), 360, None, &timeline);
        transport.mode = TransportMode::Playing;
        assert_eq!(throughput.achieved_rate(&transport), None);
        throughput.clear_scene();
        assert_eq!(throughput.achieved_rate(&transport), None);
    }

    #[test]
    fn blocked_native_continuation_admits_receipts_once_without_advancing() {
        #[derive(Resource, Default)]
        struct Admissions(u32);
        fn count_admission(mut count: ResMut<Admissions>) {
            count.0 += 1;
        }

        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            TimePlugin,
            lunco_core_runtime::SimulationCompletionPlugin,
        ))
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::ZERO,
        ))
        .init_resource::<Admissions>()
        .init_resource::<lunco_core_runtime::SimulationBarrier>()
        .add_systems(lunco_core_runtime::SimulationCompletions, count_admission);
        app.update();
        let world = app.world_mut();
        world.resource_mut::<Admissions>().0 = 0;
        world
            .resource_mut::<lunco_core_runtime::SimulationBarrier>()
            .held = true;
        let timestep = world.resource::<Time<Fixed>>().timestep();
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(timestep);
        let tick = world.resource::<SimTick>().0;
        service_pending_simulation(world, || true);
        assert_eq!(world.resource::<Admissions>().0, 1);
        assert_eq!(world.resource::<SimTick>().0, tick);
        assert_eq!(world.resource::<Time<Fixed>>().overstep(), timestep);
    }

    #[test]
    fn queued_fixed_tick_distinguishes_fractional_time_pause_and_manual_steps() {
        let mut world = World::new();
        let quantum = Duration::from_secs(1);
        world.insert_resource(Time::<Fixed>::from_duration(quantum));
        world.init_resource::<Time<Virtual>>();
        world.init_resource::<SimulationStepControl>();
        world.init_resource::<HostPacedRate>();
        let half = quantum / 2;

        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(half);
        assert!(!has_queued_fixed_tick(&world));
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(half);
        assert!(has_queued_fixed_tick(&world));

        world.resource_mut::<Time<Virtual>>().pause();
        assert!(!has_queued_fixed_tick(&world));
        world
            .resource_mut::<SimulationStepControl>()
            .request(Some(true), Some(1), false, crate::StepReply::default())
            .unwrap();
        assert!(has_queued_fixed_tick(&world));
        assert_eq!(world.resource::<Time<Fixed>>().overstep(), quantum);
        assert_eq!(world.resource::<SimulationStepControl>().remaining(), 1);
    }

    #[derive(Resource, Default)]
    struct FixedBurstCount(u32);

    fn acquire_progress_during_catch_up(
        mut count: ResMut<FixedBurstCount>,
        mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    ) {
        count.0 += 1;
        if count.0 == 2 {
            progress.acquire(
                lunco_core_runtime::SimulationProgressKey {
                    owner: lunco_core_runtime::SimulationProgressOwner::SceneReferences,
                    operation_id: 1,
                },
                "Test causal admission",
            );
        }
    }

    #[test]
    fn progress_admission_preserves_unconsumed_fixed_time_until_release() {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin)
            .add_plugins(TimePlugin)
            .init_resource::<FixedBurstCount>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .add_systems(FixedUpdate, acquire_progress_during_catch_up);
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(Duration::from_secs(1));
        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .advance_by(Duration::from_secs(4));

        app.world_mut().run_schedule(RunFixedMainLoop);

        assert_eq!(
            app.world().resource::<FixedBurstCount>().0,
            2,
            "one admitted fixed cycle completes before the new hold blocks the next cycle"
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::from_secs(2),
            "the remaining fixed time stays queued while the owner resolves its barrier"
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            Duration::from_secs(2)
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed()
                + app.world().resource::<Time<Fixed>>().overstep(),
            Duration::from_secs(4),
            "completed plus pending time equals all admitted fixed time"
        );

        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationProgress>()
            .release(lunco_core_runtime::SimulationProgressKey {
                owner: lunco_core_runtime::SimulationProgressOwner::SceneReferences,
                operation_id: 1,
            });
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .advance_by(Duration::ZERO);
        app.world_mut().run_schedule(RunFixedMainLoop);

        assert_eq!(app.world().resource::<FixedBurstCount>().0, 4);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            Duration::from_secs(4)
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::ZERO
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed()
                + app.world().resource::<Time<Fixed>>().overstep(),
            Duration::from_secs(4),
            "release advances the preserved balance without changing admitted time"
        );
    }

    fn acquire_pre_update_progress(
        mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
        mut admitted: Local<bool>,
    ) {
        if *admitted {
            return;
        }
        *admitted = true;
        progress.acquire(
            lunco_core_runtime::SimulationProgressKey {
                owner: lunco_core_runtime::SimulationProgressOwner::SceneReferences,
                operation_id: 2,
            },
            "Test pre-update causal admission",
        );
    }

    fn acquire_startup_progress(mut progress: ResMut<lunco_core_runtime::SimulationProgress>) {
        progress.acquire(
            lunco_core_runtime::SimulationProgressKey {
                owner: lunco_core_runtime::SimulationProgressOwner::SceneLifecycle,
                operation_id: 3,
            },
            "Test scene startup admission",
        );
    }

    fn count_fixed_ticks(mut ticks: ResMut<lunco_core_runtime::SimTick>) {
        ticks.0 += 1;
    }

    #[test]
    fn startup_hold_is_applied_before_the_first_virtual_delta() {
        let timestep = Duration::from_millis(16);
        let hold = lunco_core_runtime::SimulationProgressKey {
            owner: lunco_core_runtime::SimulationProgressOwner::SceneLifecycle,
            operation_id: 3,
        };
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin))
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(timestep))
            .add_systems(Startup, acquire_startup_progress)
            .add_systems(FixedUpdate, count_fixed_ticks);
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(timestep);

        app.update();

        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        assert_eq!(
            app.world().resource::<Time<Virtual>>().delta(),
            Duration::ZERO
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            Duration::ZERO
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::ZERO
        );
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 0);

        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationProgress>()
            .release(hold);
        app.update();
        assert_eq!(app.world().resource::<Time<Fixed>>().elapsed(), timestep);
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 1);
    }

    #[test]
    fn late_progress_admission_holds_the_sampled_time_without_advancing_fixed_state() {
        let timestep = Duration::from_millis(16);
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, TimePlugin))
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(timestep))
            .add_systems(FixedUpdate, count_fixed_ticks);
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(timestep);
        app.update();
        app.add_systems(
            PreUpdate,
            acquire_pre_update_progress.in_set(lunco_core_runtime::SimulationProgressAdmissionSet),
        );

        app.update();

        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        assert_eq!(app.world().resource::<Time<Virtual>>().delta(), timestep);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            Duration::ZERO
        );
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 0);
        assert_eq!(app.world().resource::<Time<Fixed>>().overstep(), timestep);

        app.update();
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        assert_eq!(app.world().resource::<Time<Fixed>>().overstep(), timestep);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            Duration::ZERO
        );

        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationProgress>()
            .release(lunco_core_runtime::SimulationProgressKey {
                owner: lunco_core_runtime::SimulationProgressOwner::SceneReferences,
                operation_id: 2,
            });
        app.update();
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            timestep * 2
        );
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 2);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::ZERO
        );
    }

    /// Pause uses the native paused flag; cadence consumers retain a positive rate.
    #[test]
    fn frozen_spine_pauses_and_never_zeroes_relative_speed() {
        use bevy::ecs::system::RunSystemOnce;

        for (mode, rate) in [(TransportMode::Paused, 1.0), (TransportMode::Paused, 0.25)] {
            let mut world = bevy::prelude::World::new();
            world.init_resource::<SimulationStepControl>();
            world.init_resource::<HostPacedRate>();
            world.init_resource::<Time<Fixed>>();
            world.init_resource::<lunco_core::RuntimeFaults>();
            world.insert_resource(lunco_core_runtime::SimTick(0));
            world.insert_resource(TimeTransport { mode, rate });
            world.insert_resource(MissionClock::default());
            world.init_resource::<SimulationTimeline>();
            world.insert_resource(WorldTime::default());
            world.insert_resource(Time::<Virtual>::default());

            world.run_system_once(project_time_transport).unwrap();

            let vt = world.resource::<Time<Virtual>>();
            assert!(
                vt.is_paused(),
                "{mode:?}/{rate} should freeze via the paused flag"
            );
            assert!(
                vt.relative_speed_f64() > 0.0,
                "{mode:?}/{rate} left relative_speed at {} — consumers divide by it",
                vt.relative_speed_f64()
            );
        }
    }

    #[test]
    fn invalid_transport_state_faults_and_holds_the_existing_clock() {
        use bevy::ecs::system::RunSystemOnce;

        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY, MAX_REALTIME_RATE + 1.0] {
            let mut world = World::new();
            world.init_resource::<SimulationStepControl>();
            world.init_resource::<HostPacedRate>();
            world.init_resource::<Time<Fixed>>();
            world.init_resource::<lunco_core::RuntimeFaults>();
            world.insert_resource(TimeTransport {
                mode: TransportMode::Playing,
                rate,
            });
            let mut clock = Time::<Virtual>::default();
            clock.set_relative_speed_f64(0.5);
            world.insert_resource(clock);

            world.run_system_once(project_time_transport).unwrap();

            let clock = world.resource::<Time<Virtual>>();
            assert!(clock.is_paused());
            assert_eq!(clock.relative_speed_f64(), 0.5);
            assert_eq!(
                world
                    .resource::<lunco_core::RuntimeFaults>()
                    .first
                    .as_ref()
                    .unwrap()
                    .kind,
                "simulation-transport-invalid"
            );
        }
    }

    #[test]
    fn unchanged_transport_projection_preserves_change_detection() {
        let mut world = World::new();
        world.init_resource::<SimulationStepControl>();
        world.init_resource::<HostPacedRate>();
        world.init_resource::<Time<Fixed>>();
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.init_resource::<TimeTransport>();
        world.init_resource::<Time<Virtual>>();
        world.clear_trackers();

        project_time_transport(&mut world);
        assert!(!world.resource_ref::<Time<Virtual>>().is_changed());

        world.resource_mut::<TimeTransport>().rate = 2.0;
        project_time_transport(&mut world);
        assert!(world.resource_ref::<Time<Virtual>>().is_changed());
        assert_eq!(world.resource::<Time<Virtual>>().relative_speed_f64(), 2.0);
    }

    /// The complement: a running spine is unpaused and carries the rate.
    #[test]
    fn running_spine_projects_rate_and_unpauses() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = bevy::prelude::World::new();
        world.init_resource::<SimulationStepControl>();
        world.init_resource::<HostPacedRate>();
        world.init_resource::<Time<Fixed>>();
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.insert_resource(lunco_core_runtime::SimTick(0));
        world.insert_resource(TimeTransport {
            mode: TransportMode::Playing,
            rate: 2.0,
        });
        world.insert_resource(MissionClock::default());
        world.init_resource::<SimulationTimeline>();
        world.insert_resource(WorldTime::default());
        let mut vt = Time::<Virtual>::default();
        vt.pause(); // start frozen, so we prove the transition back
        world.insert_resource(vt);

        world.run_system_once(project_time_transport).unwrap();

        let vt = world.resource::<Time<Virtual>>();
        assert!(!vt.is_paused());
        assert_eq!(vt.relative_speed_f64(), 2.0);

        // A client keeps its host's pace; the requested rate stays.
        world.insert_resource(HostPacedRate(Some(0.7)));
        world.run_system_once(project_time_transport).unwrap();
        assert_eq!(world.resource::<Time<Virtual>>().relative_speed_f64(), 0.7);
        assert_eq!(world.resource::<TimeTransport>().rate, 2.0);
        world.insert_resource(HostPacedRate(None));
        world.run_system_once(project_time_transport).unwrap();
        assert_eq!(world.resource::<Time<Virtual>>().relative_speed_f64(), 2.0);
    }

    #[test]
    fn fixed_deadline_reads_pacing_without_advancing_clocks() {
        let mut world = World::new();
        let sample = Instant::now();
        let mut real_time = Time::<Real>::default();
        real_time.update_with_instant(sample);
        let mut fixed_time = Time::<Fixed>::from_duration(Duration::from_millis(20));
        fixed_time.accumulate_overstep(Duration::from_millis(5));
        world.insert_resource(real_time);
        world.insert_resource(fixed_time);
        world.insert_resource(Time::<Virtual>::default());
        world.insert_resource(lunco_core_runtime::SimulationBarrier::default());
        let latest = sample + Duration::from_millis(100);
        assert_eq!(
            next_fixed_deadline(&world, latest),
            sample + Duration::from_millis(15)
        );
        assert_eq!(
            world.resource::<Time<Fixed>>().overstep(),
            Duration::from_millis(5)
        );
        assert_eq!(world.resource::<Time<Fixed>>().elapsed(), Duration::ZERO);
        world
            .resource_mut::<lunco_core_runtime::SimulationBarrier>()
            .held = true;
        assert_eq!(next_fixed_deadline(&world, latest), latest);
        world
            .resource_mut::<lunco_core_runtime::SimulationBarrier>()
            .held = false;
        world.resource_mut::<Time<Virtual>>().pause();
        assert_eq!(next_fixed_deadline(&world, latest), latest);
    }

    #[test]
    fn coupling_wait_retains_pacing_demand_without_advancing_fixed_state() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin)
            .add_plugins(TimePlugin)
            .insert_resource(lunco_core_runtime::SimulationBarrier {
                held: true,
                ..Default::default()
            });
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .set_timestep(Duration::from_millis(10));
        for delta in [50, 30] {
            app.world_mut()
                .run_system_once(project_time_transport)
                .unwrap();
            assert!(!app.world().resource::<Time<Virtual>>().is_paused());
            app.world_mut()
                .resource_mut::<Time<Virtual>>()
                .advance_by(Duration::from_millis(delta));
            app.world_mut().run_schedule(RunFixedMainLoop);
            assert_eq!(
                app.world().resource::<Time<Fixed>>().elapsed(),
                Duration::ZERO
            );
        }
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::from_millis(80)
        );
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationBarrier>()
            .held = false;
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .advance_by(Duration::ZERO);
        app.world_mut().run_schedule(RunFixedMainLoop);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            Duration::from_millis(80)
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::ZERO
        );
    }

    #[test]
    fn simulation_progress_hold_pauses_and_restores_transport() {
        use bevy::ecs::system::RunSystemOnce;
        use lunco_core::{SceneTransition, SceneTransitionCoordinator};
        use lunco_core_runtime::{SimulationProgress, SimulationProgressKey};

        let mut world = bevy::prelude::World::new();
        world.init_resource::<SimulationStepControl>();
        world.init_resource::<HostPacedRate>();
        world.init_resource::<Time<Fixed>>();
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.insert_resource(TimeTransport {
            mode: TransportMode::Playing,
            rate: 4.0,
        });
        world.insert_resource(Time::<Virtual>::default());
        let mut coordinator = SceneTransitionCoordinator::default();
        let transition = SceneTransition::load("scene.usda", "/World");
        let transition_id = coordinator.start(transition);
        world.insert_resource(coordinator);
        let mut progress = SimulationProgress::default();
        let key = SimulationProgressKey::scene_transition(transition_id);
        assert!(progress.acquire(key, "Loading scene"));
        world.insert_resource(progress);

        world.run_system_once(project_time_transport).unwrap();
        assert!(
            world.resource::<Time<Virtual>>().is_paused(),
            "an admission hold must not consume causal simulation time"
        );

        world
            .resource_mut::<SceneTransitionCoordinator>()
            .complete(transition_id);
        assert!(world.resource_mut::<SimulationProgress>().release(key));
        world.run_system_once(project_time_transport).unwrap();

        let virtual_time = world.resource::<Time<Virtual>>();
        assert!(!virtual_time.is_paused());
        assert_eq!(virtual_time.relative_speed_f64(), 4.0);
    }
}
