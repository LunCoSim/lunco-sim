//! The simulation clock held for a deterministic recording.
//!
//! A recorder captures one image per logical frame. While it holds this clock,
//! virtual time advances only by the durations it grants, one per update, and
//! the clock publishes when each grant has settled: no grant queued, every
//! admitted fixed cycle run and every causal participant released. The
//! recorder captures only a settled clock.
//!
//! The recorder and the simulation may live in different Worlds. The commands
//! are simulation-owned, so a window recorder's trigger crosses to the
//! simulation. A World that routes simulation-owned commands owns no clock:
//! it follows the published state it receives, advancing its own virtual time
//! by exactly the seconds the simulation's grants advanced and presenting the
//! completed tick while the clock is held.
//!
//! A client that waits for its host's scene has nothing to record yet. Until
//! the scene is there its held clock runs on the computer's time, because the
//! connection that brings the scene does.

use std::collections::VecDeque;
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};

/// The held clock: the strategy and host policy it replaced and the grants it
/// has not applied yet.
#[derive(Resource, Default)]
pub struct RecordingClock {
    held: bool,
    previous_strategy: Option<TimeUpdateStrategy>,
    previous_mode: Option<lunco_core_runtime::SimulationExecutionMode>,
    queued: VecDeque<Duration>,
    advances: u64,
    advanced_secs: f64,
    host_scene_awaited: bool,
    /// The replaced strategy runs again, for the host's scene to arrive.
    runs: bool,
}

impl RecordingClock {
    /// The network client says whether its host's scene is still to come.
    pub fn await_host_scene(&mut self, awaited: bool) {
        self.host_scene_awaited = awaited;
    }

    /// A take has nothing to hold before the host's scene arrives. Its first
    /// grant ends that: from then on only grants move the clock.
    fn waits_for_host_scene(&self) -> bool {
        self.host_scene_awaited && !(self.held && self.advances > 0)
    }

    /// A recorder holds the clock.
    pub fn held(&self) -> bool {
        self.held
    }

    /// Grants applied since the clock was held. The recorder grants one per
    /// landed image, and the grant reaches the simulation update that applies
    /// it before the clock can settle on the next image, so a simulation
    /// reader that acts on a new count in that update is ordered before the
    /// next capture.
    pub fn advances(&self) -> u64 {
        self.advances
    }

    /// Seconds the applied grants advanced virtual time.
    pub fn advanced_secs(&self) -> f64 {
        self.advanced_secs
    }
}

/// What the held clock has applied, and whether its last grant settled.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct RecordingClockState {
    /// A recorder holds the clock.
    pub held: bool,
    /// Grants applied since the clock was held.
    pub advances: u64,
    /// Seconds those grants advanced virtual time.
    pub advanced_secs: f64,
    /// No grant is queued and the fixed cycles it admitted have run.
    pub settled: bool,
    /// The latest completed simulation tick.
    pub tick: u64,
    /// What an unsettled clock waits for.
    pub waits_for: Option<RecordingClockWait>,
}

/// What keeps a held clock from settling, the first that applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingClockWait {
    /// The scene of the host that this client joined or is joining. Also a held
    /// clock runs on the computer's time until it is there.
    HostScene,
    /// A grant the clock has not applied yet.
    Grant,
    /// A fixed cycle the grant admitted and that has not run yet.
    FixedCycle,
    /// A co-simulated model that has not returned its step.
    Participant,
    /// Simulation progress that its owner holds, such as a scene that loads.
    Progress,
}

/// Present the latest completed tick instead of easing toward it. A
/// presentation World that follows a held clock sets this, so each recorded
/// image shows exactly the settled state.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentCompletedTick(pub bool);

/// Where Bevy's clock source is set for a recording: the owner applies its
/// next grant, a following World the seconds its owner advanced. A follower
/// receives the owner's state before this set.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RecordingClockSet;

/// Hold the simulation clock for a recording, or release it. Holding freezes
/// virtual time and runs the host at maximum speed; releasing restores both.
#[Command(default, simulation)]
pub struct HoldRecordingClock {
    pub held: bool,
}

/// Advance the held clock by one recorded frame.
#[Command(default, simulation)]
pub struct AdvanceRecordingClock {
    /// Frame duration in seconds; positive and finite.
    pub seconds: f64,
}

#[on_command(HoldRecordingClock)]
fn on_hold_recording_clock(
    trigger: On<HoldRecordingClock>,
    mut clock: ResMut<RecordingClock>,
    strategy: Res<TimeUpdateStrategy>,
    mut mode: ResMut<lunco_core_runtime::SimulationExecutionMode>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let held = trigger.event().held;
    if held == clock.held {
        return Ok(Ack::new(OpId::new()));
    }
    if held {
        clock.held = true;
        clock.runs = false;
        clock.previous_strategy = Some(copy_strategy(&strategy));
        if *mode != lunco_core_runtime::SimulationExecutionMode::MaxSpeed {
            clock.previous_mode = Some(*mode);
            *mode = lunco_core_runtime::SimulationExecutionMode::MaxSpeed;
        }
        clock.queued.clear();
        clock.advances = 0;
        clock.advanced_secs = 0.0;
        commands.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
    } else {
        clock.held = false;
        clock.queued.clear();
        if let Some(previous) = clock.previous_mode.take() {
            *mode = previous;
        }
        if let Some(previous) = clock.previous_strategy.take() {
            commands.queue(move |world: &mut World| {
                crate::set_time_update_strategy(world, previous);
            });
        }
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(AdvanceRecordingClock)]
fn on_advance_recording_clock(
    trigger: On<AdvanceRecordingClock>,
    mut clock: ResMut<RecordingClock>,
) -> Result<Ack, String> {
    let seconds = trigger.event().seconds;
    if !clock.held {
        return Err("the recording clock is not held".into());
    }
    if !(seconds.is_finite() && seconds > 0.0) {
        return Err(format!(
            "a recording frame must be a positive duration, not {seconds}"
        ));
    }
    clock.queued.push_back(Duration::from_secs_f64(seconds));
    Ok(Ack::new(OpId::new()))
}

fn copy_strategy(strategy: &TimeUpdateStrategy) -> TimeUpdateStrategy {
    match *strategy {
        TimeUpdateStrategy::Automatic => TimeUpdateStrategy::Automatic,
        TimeUpdateStrategy::ManualInstant(instant) => TimeUpdateStrategy::ManualInstant(instant),
        TimeUpdateStrategy::ManualDuration(duration) => {
            TimeUpdateStrategy::ManualDuration(duration)
        }
        TimeUpdateStrategy::FixedTimesteps(count) => TimeUpdateStrategy::FixedTimesteps(count),
    }
}

/// Feed the held clock's next grant to Bevy's clock, or nothing. While the
/// host's scene is awaited, the strategy that the hold replaced runs.
fn apply_recording_clock(mut clock: ResMut<RecordingClock>, mut commands: Commands) {
    if !clock.held {
        return;
    }
    let runs = clock.waits_for_host_scene();
    let ran = std::mem::replace(&mut clock.runs, runs);
    if runs {
        if !ran && let Some(previous) = clock.previous_strategy.as_ref().map(copy_strategy) {
            commands.queue(move |world: &mut World| {
                crate::set_time_update_strategy(world, previous);
            });
        }
        return;
    }
    let step = clock.queued.pop_front();
    if let Some(step) = step {
        clock.advances += 1;
        clock.advanced_secs += step.as_secs_f64();
    }
    commands.insert_resource(TimeUpdateStrategy::ManualDuration(
        step.unwrap_or(Duration::ZERO),
    ));
}

/// Follow a held clock in a World that routes simulation-owned commands: its
/// own virtual time advances by the seconds the simulation's grants advanced
/// since the last update, and it presents the completed tick.
fn follow_recording_clock(
    state: Res<RecordingClockState>,
    mut followed: Local<Option<(f64, TimeUpdateStrategy)>>,
    strategy: Res<TimeUpdateStrategy>,
    mut completed: ResMut<PresentCompletedTick>,
    mut commands: Commands,
) {
    if completed.0 != state.held {
        completed.0 = state.held;
    }
    match (state.held, followed.as_mut()) {
        (true, None) => {
            *followed = Some((state.advanced_secs, copy_strategy(&strategy)));
            commands.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        }
        (true, Some((secs, _))) => {
            let step = (state.advanced_secs - *secs).max(0.0);
            *secs = state.advanced_secs;
            commands.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
                step,
            )));
        }
        (false, Some(_)) => {
            if let Some((_, previous)) = followed.take() {
                commands.queue(move |world: &mut World| {
                    crate::set_time_update_strategy(world, previous);
                });
            }
        }
        (false, None) => {}
    }
}

/// Whether this World executes simulation-owned commands and so owns the
/// recording clock.
fn owns_simulation_clock(route: Option<Res<lunco_core::LocalCommandRoute>>) -> bool {
    route.is_none()
}

/// Reads the recording clock as it stands at this point of the frame.
/// [`RecordingClockState`] is what the frame before ended with.
#[derive(bevy::ecs::system::SystemParam)]
pub struct RecordingClockNow<'w> {
    route: Option<Res<'w, lunco_core::LocalCommandRoute>>,
    published: Option<Res<'w, RecordingClockState>>,
    owned: OwnedRecordingClock<'w>,
}

impl RecordingClockNow<'_> {
    /// The state of the clock now. A World that follows another World's clock
    /// knows the state it received.
    pub fn state(&self) -> Option<RecordingClockState> {
        if self.route.is_some() {
            self.published.as_deref().cloned()
        } else {
            self.owned.state()
        }
    }
}

/// The clock of the World that owns it, with everything that keeps it from
/// settling.
#[derive(bevy::ecs::system::SystemParam)]
struct OwnedRecordingClock<'w> {
    clock: Option<Res<'w, RecordingClock>>,
    fixed: Option<Res<'w, Time<Fixed>>>,
    transport: Option<Res<'w, crate::TimeTransport>>,
    steps: Option<Res<'w, crate::SimulationStepControl>>,
    progress: Option<Res<'w, lunco_core_runtime::SimulationProgress>>,
    barrier: Option<Res<'w, lunco_core_runtime::SimulationBarrier>>,
    tick: Option<Res<'w, lunco_core_runtime::SimTick>>,
}

impl OwnedRecordingClock<'_> {
    fn state(&self) -> Option<RecordingClockState> {
        let clock = self.clock.as_deref()?;
        let fixed = self.fixed.as_deref()?;
        let steps = self.steps.as_deref()?;
        // Admitted fixed cycles drain within the updates that follow a grant;
        // budget and causal holds keep that duration in the time owner's
        // accumulator, and a held participant keeps the interval open.
        let cycles_pending = steps.remaining() > 0
            || (self.transport.as_deref()?.is_running()
                && !steps.is_held()
                && fixed.overstep() >= fixed.timestep());
        let participants_pending = self
            .barrier
            .as_deref()
            .is_some_and(|barrier| barrier.held && barrier.active_participants > 0);
        let progress_held = self
            .progress
            .as_deref()
            .is_some_and(lunco_core_runtime::SimulationProgress::is_held);
        let waits_for = if clock.waits_for_host_scene() {
            Some(RecordingClockWait::HostScene)
        } else if !clock.queued.is_empty() {
            Some(RecordingClockWait::Grant)
        } else if participants_pending {
            Some(RecordingClockWait::Participant)
        } else if progress_held {
            Some(RecordingClockWait::Progress)
        } else if cycles_pending {
            Some(RecordingClockWait::FixedCycle)
        } else {
            None
        };
        Some(RecordingClockState {
            held: clock.held,
            advances: clock.advances,
            advanced_secs: clock.advanced_secs,
            settled: waits_for.is_none(),
            tick: self.tick.as_deref()?.0,
            waits_for,
        })
    }
}

/// Publish what the held clock applied and whether its last grant settled.
fn publish_recording_clock_state(
    clock: OwnedRecordingClock,
    mut state: ResMut<RecordingClockState>,
) {
    if let Some(next) = clock.state() {
        state.set_if_neq(next);
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<RecordingClock>()
        .init_resource::<RecordingClockState>()
        .init_resource::<PresentCompletedTick>()
        .add_systems(
            First,
            (
                apply_recording_clock.run_if(owns_simulation_clock),
                follow_recording_clock.run_if(not(owns_simulation_clock)),
            )
                .in_set(RecordingClockSet),
        )
        .configure_sets(
            First,
            RecordingClockSet
                .after(crate::ClockProjectionSet)
                .before(bevy::time::TimeSystems),
        )
        .add_systems(
            Last,
            publish_recording_clock_state.run_if(owns_simulation_clock),
        );
    register_all_commands(app);
}

register_commands!(on_hold_recording_clock, on_advance_recording_clock);

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> App {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin)
            .init_resource::<lunco_core_runtime::SimulationExecutionMode>()
            .init_resource::<crate::TimeTransport>()
            .init_resource::<crate::SimulationStepControl>()
            .init_resource::<lunco_core_runtime::SimTick>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>();
        app.configure_sets(
            First,
            crate::ClockProjectionSet.before(bevy::time::TimeSystems),
        );
        install(&mut app);
        app
    }

    fn virtual_elapsed(app: &App) -> Duration {
        app.world().resource::<Time<Virtual>>().elapsed()
    }

    #[derive(Resource, Default)]
    struct Read {
        now: Vec<(u64, bool)>,
        published: Vec<u64>,
    }

    #[test]
    fn the_frame_that_applies_a_grant_reads_it_before_it_is_published() {
        let mut app = clock();
        app.init_resource::<Read>().add_systems(
            PostUpdate,
            |now: RecordingClockNow,
             published: Res<RecordingClockState>,
             mut read: ResMut<Read>| {
                let state = now.state().expect("this World owns the clock");
                read.now.push((state.advances, state.settled));
                read.published.push(published.advances);
            },
        );
        app.update();
        app.world_mut().trigger(HoldRecordingClock { held: true });
        app.update();
        *app.world_mut().resource_mut::<Read>() = Read::default();
        for _ in 0..2 {
            app.world_mut()
                .trigger(AdvanceRecordingClock { seconds: 0.25 });
        }
        app.update();
        app.update();
        let read = app.world().resource::<Read>();
        assert_eq!(read.now, [(1, false), (2, true)]);
        assert_eq!(read.published, [0, 1]);
    }

    #[test]
    fn a_held_clock_advances_only_by_its_grants_and_restores_on_release() {
        let mut app = clock();
        app.update();
        app.world_mut().trigger(HoldRecordingClock { held: true });
        app.update();
        let held_at = virtual_elapsed(&app);
        app.update();
        assert_eq!(virtual_elapsed(&app), held_at, "a held clock is frozen");
        assert_eq!(
            *app.world()
                .resource::<lunco_core_runtime::SimulationExecutionMode>(),
            lunco_core_runtime::SimulationExecutionMode::MaxSpeed
        );

        app.world_mut()
            .trigger(AdvanceRecordingClock { seconds: 0.25 });
        app.world_mut()
            .trigger(AdvanceRecordingClock { seconds: 0.25 });
        app.update();
        assert_eq!(virtual_elapsed(&app), held_at + Duration::from_millis(250));
        assert!(!app.world().resource::<RecordingClockState>().settled);
        app.update();
        app.update();
        assert_eq!(virtual_elapsed(&app), held_at + Duration::from_millis(500));
        let state = app.world().resource::<RecordingClockState>().clone();
        assert!(state.held && state.settled);
        assert_eq!(state.advances, 2);

        app.world_mut().trigger(HoldRecordingClock { held: false });
        app.update();
        assert!(matches!(
            app.world().resource::<TimeUpdateStrategy>(),
            TimeUpdateStrategy::Automatic
        ));
        assert_eq!(
            *app.world()
                .resource::<lunco_core_runtime::SimulationExecutionMode>(),
            lunco_core_runtime::SimulationExecutionMode::Realtime
        );
        assert!(!app.world().resource::<RecordingClockState>().held);
    }

    #[test]
    fn a_held_clock_runs_until_the_hosts_scene_is_there_and_never_after_a_grant() {
        let mut app = clock();
        app.update();
        let real = |app: &App| app.world().resource::<Time<Real>>().elapsed();
        let wait = || std::thread::sleep(Duration::from_millis(5));
        app.world_mut()
            .resource_mut::<RecordingClock>()
            .await_host_scene(true);
        app.world_mut().trigger(HoldRecordingClock { held: true });
        app.update();
        let before = real(&app);
        wait();
        app.update();
        assert!(
            real(&app) >= before + Duration::from_millis(5),
            "the connection needs the computer's clock"
        );
        let state = app.world().resource::<RecordingClockState>().clone();
        assert!(state.held && !state.settled);
        assert_eq!(state.waits_for, Some(RecordingClockWait::HostScene));

        app.world_mut()
            .resource_mut::<RecordingClock>()
            .await_host_scene(false);
        app.update();
        let held_at = (real(&app), virtual_elapsed(&app));
        wait();
        app.update();
        assert_eq!((real(&app), virtual_elapsed(&app)), held_at);
        assert!(app.world().resource::<RecordingClockState>().settled);

        // A host that replaces its scene during a take does not free the clock.
        app.world_mut()
            .trigger(AdvanceRecordingClock { seconds: 0.25 });
        app.update();
        app.world_mut()
            .resource_mut::<RecordingClock>()
            .await_host_scene(true);
        wait();
        app.update();
        assert_eq!(real(&app), held_at.0 + Duration::from_millis(250));
    }

    /// Whether the held clock reports settled for one fixed cycle of pending
    /// overstep under the given transport and controls.
    fn settled_with(
        mode: crate::TransportMode,
        rate: f64,
        step_held: bool,
        progress_held: bool,
    ) -> bool {
        state_with(mode, rate, step_held, progress_held, false, false).settled
    }

    /// The same, with a grant still queued or a co-simulated step awaited.
    fn state_with(
        mode: crate::TransportMode,
        rate: f64,
        step_held: bool,
        progress_held: bool,
        grant_queued: bool,
        participant_awaited: bool,
    ) -> RecordingClockState {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let mut clock = RecordingClock {
            held: true,
            ..Default::default()
        };
        if grant_queued {
            clock
                .queued
                .push_back(std::time::Duration::from_millis(100));
        }
        world.insert_resource(clock);
        world.insert_resource(lunco_core_runtime::SimulationBarrier {
            held: participant_awaited,
            active_participants: usize::from(participant_awaited),
            ..Default::default()
        });
        world.init_resource::<RecordingClockState>();
        world.init_resource::<lunco_core_runtime::SimTick>();
        world.init_resource::<Time<Fixed>>();
        world.insert_resource(crate::TimeTransport { mode, rate });
        let mut steps = crate::SimulationStepControl::default();
        steps
            .request(Some(step_held), None, false, crate::StepReply::default())
            .unwrap();
        world.insert_resource(steps);
        let mut progress = lunco_core_runtime::SimulationProgress::default();
        if progress_held {
            progress.acquire(
                lunco_core_runtime::SimulationProgressKey::physics_integration(),
                "terrain support pending",
            );
        }
        world.insert_resource(progress);
        let quantum = world.resource::<Time<Fixed>>().timestep();
        world
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(quantum);
        world
            .run_system_once(publish_recording_clock_state)
            .unwrap();
        world.resource::<RecordingClockState>().clone()
    }

    #[test]
    fn an_unsettled_clock_names_what_it_waits_for() {
        use crate::TransportMode::{Paused, Playing};
        let waits = |mode, step_held, progress_held, grant_queued, participant_awaited| {
            let state = state_with(
                mode,
                1.0,
                step_held,
                progress_held,
                grant_queued,
                participant_awaited,
            );
            assert_eq!(state.settled, state.waits_for.is_none());
            state.waits_for
        };
        assert_eq!(waits(Paused, false, false, false, false), None);
        assert_eq!(
            waits(Playing, false, false, false, false),
            Some(RecordingClockWait::FixedCycle)
        );
        assert_eq!(
            waits(Paused, false, true, false, false),
            Some(RecordingClockWait::Progress)
        );
        // The earliest cause is named: a model's step before held progress,
        // a grant not yet applied before either.
        assert_eq!(
            waits(Playing, false, true, false, true),
            Some(RecordingClockWait::Participant)
        );
        assert_eq!(
            waits(Playing, false, true, true, true),
            Some(RecordingClockWait::Grant)
        );
    }

    #[test]
    fn a_grant_settles_only_after_its_admitted_cycles_and_causal_holds() {
        use crate::TransportMode::{Paused, Playing};
        assert!(
            !settled_with(Playing, 1.0, false, false),
            "a running clock with a whole cycle pending has not settled"
        );
        assert!(
            !settled_with(Paused, 1.0, false, true),
            "a causal hold keeps the interval open"
        );
        // An explicit pause, a zero rate or a manual hold admits no automatic
        // cycle: a stationary shot is settled.
        assert!(settled_with(Paused, 1.0, false, false));
        assert!(settled_with(Playing, 0.0, false, false));
        assert!(settled_with(Playing, 1.0, true, false));
    }

    #[test]
    fn a_grant_needs_a_held_clock_and_a_positive_duration() {
        let mut app = clock();
        app.world_mut()
            .trigger(AdvanceRecordingClock { seconds: 0.1 });
        app.world_mut().trigger(HoldRecordingClock { held: true });
        app.world_mut()
            .trigger(AdvanceRecordingClock { seconds: 0.0 });
        app.world_mut()
            .trigger(AdvanceRecordingClock { seconds: f64::NAN });
        app.update();
        app.update();
        assert_eq!(app.world().resource::<RecordingClockState>().advances, 0);
    }
}
