//! Bevy runtime mechanisms for the LunCo engine.
//!
//! Stable contracts and data components live in [`lunco_core`]. This package
//! owns the resources and schedules that make those contracts live inside a
//! Bevy application: pacing, subsystem toggles, gate instrumentation, fixed
//! simulation ticks, and netcode schedule anchors. Scene-lifecycle
//! and diagnostic contracts remain in `lunco_core` because shared domains use
//! them without requiring this runtime plugin.

pub mod async_work;
pub mod cadence;
#[cfg(not(target_arch = "wasm32"))]
pub mod completion_readiness;
pub mod gate;
pub mod health;
pub mod pacing;
pub mod subsystems;
pub mod sync;
pub mod tick_clock;
pub mod timeline;
pub mod work_signal;

#[cfg(not(target_arch = "wasm32"))]
pub use completion_readiness::SimulationCompletionSources;
pub use tick_clock::{TickClock, simulation_timestep_seconds};
pub use timeline::{
    DEFAULT_SIMULATION_HZ, MAX_SIMULATION_HZ, MIN_SIMULATION_HZ, RateSegment, RateTimeline,
    SimulationTimeline, set_simulation_rate, validate_simulation_hz,
};

pub use async_work::{
    AsyncWorkAdmission, AsyncWorkAdmissionPlugin, AsyncWorkKey, AsyncWorkKind, AsyncWorkLimitError,
    AsyncWorkPriority, AsyncWorkRejection, AsyncWorkSnapshot,
};
pub use cadence::{ApplicationCadence, CadenceClock};
pub use health::{
    ENGINE_HEALTH_HISTORY_LEN, EngineHealthPlugin, EngineHealthSnapshot, GPU_MEMORY_DIAGNOSTIC,
    ModelicaHealthSnapshot, PhysicsHealthSnapshot,
};
pub use pacing::{
    FramePacingDemand, ScenarioAccessPlan, SimulationBarrier, SimulationBarrierParticipants,
    SimulationDependencyKey, SimulationDependencyStates, SimulationDependencyStatus,
    SimulationExecutionMode, SimulationProgress, SimulationProgressAdmissionSet,
    SimulationProgressBlocker, SimulationProgressKey, SimulationProgressOwner,
};
pub use sync::LockExt;
pub use work_signal::{WorkSignal, poll_work, work_signal};

use bevy::ecs::schedule::ScheduleLabel;
use bevy::prelude::*;

/// Monotonic discrete simulation tick.
#[derive(
    Resource,
    Default,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Reflect,
    serde::Serialize,
    serde::Deserialize,
)]
#[reflect(Resource)]
pub struct SimTick(pub u64);

/// Fixed-update ordering anchor for the authoritative simulation tick.
///
/// Consumers that record or publish state keyed by simulation time must run
/// after this set.  That makes the tick boundary explicit instead of relying
/// on incidental system insertion order.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimTickSet;

/// Commit completed simulation work without advancing any clock or executing
/// a tick. Participants retain their validation and deterministic commit order.
#[derive(ScheduleLabel, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimulationCompletions;

/// The steps that make what a view shows complete for its pose: choosing a
/// terrain cover, creating its tiles, binding their materials. Each owner adds
/// its own steps, and they also run once in `Update`. A host that must show the
/// complete view in this very frame, such as an offline recording, runs this
/// schedule again and again within the frame until nothing is left to do.
#[derive(ScheduleLabel, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresentationSettle;

/// Where `PostUpdate` runs [`PresentationSettle`]: after the views have their
/// final pose, and before transforms, bounds, visibility and asset events, so
/// what settles there is part of the same frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresentationSettleSet;

/// Lifecycle ordering anchor before the host samples simulation pacing.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimulationCompletionSet;

/// Run the one completion-admission schedule. Hosts may service it between
/// application updates or at complete fixed-cycle boundaries; this never runs
/// physics, scripts, or presentation.
pub fn admit_simulation_completions(world: &mut World) {
    world.run_schedule(SimulationCompletions);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(mut sources) = world.get_resource_mut::<SimulationCompletionSources>() {
        sources.rearm_waker();
    }
}

/// Shared completion service for simulation and standalone execution hosts.
pub struct SimulationCompletionPlugin;

impl Plugin for SimulationCompletionPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(target_arch = "wasm32"))]
        app.init_resource::<SimulationCompletionSources>();
        app.init_schedule(SimulationCompletions).add_systems(
            First,
            admit_simulation_completions
                .in_set(SimulationCompletionSet)
                .after(bevy::ecs::message::MessageUpdateSystems)
                .before(bevy::time::TimeSystems),
        );
    }
}

impl SimTick {
    /// Signed tick distance `self - other`, wrapping-safe.
    pub fn wrapping_diff(self, other: SimTick) -> i64 {
        self.0.wrapping_sub(other.0) as i64
    }
}

/// Ordering anchor for fixed-step control propagation.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ControlDacSet;

/// Ordering anchor for the client-netcode update pipeline.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetcodeSet {
    /// Instantiate host-replicated spawns.
    InstantiateSpawns,
    /// Run client prediction after replicated spawns exist.
    Predict,
}

/// Bevy plugin that installs the generic runtime substrate.
pub struct LunCoCoreRuntimePlugin;

impl Plugin for LunCoCoreRuntimePlugin {
    fn build(&self, app: &mut App) {
        // One hook and tool registry per App: policies and tools installed into
        // this World never reach another App in the same process.
        app.init_resource::<lunco_hooks::HookRegistry>()
            .init_resource::<lunco_tools::ToolRegistry>();
        if !app.is_plugin_added::<AsyncWorkAdmissionPlugin>() {
            app.add_plugins(AsyncWorkAdmissionPlugin);
        }
        app.register_type::<lunco_core::PhysicsPoseAuthoritative>()
            .register_type::<lunco_core::ModelStateRevision>()
            .register_type::<lunco_core::MobilityRoot>()
            .register_type::<lunco_core::GlobalEntityId>()
            .register_type::<lunco_core::Provenance>()
            .register_type::<SimTick>()
            .register_type::<health::EngineHealthSnapshot>()
            .register_type::<health::PhysicsHealthSnapshot>();

        register_core_resources(app);
        if !app.is_plugin_added::<SimulationCompletionPlugin>() {
            app.add_plugins(SimulationCompletionPlugin);
        }
        app.add_observer(record_command_cadence);
        app.add_observer(acquire_scene_progress_hold)
            .add_observer(release_completed_scene_progress_hold)
            .add_observer(release_failed_scene_progress_hold);
        app.add_plugins(EngineHealthPlugin);
        app.add_systems(
            lunco_core::SceneTeardown,
            (
                lunco_core::faults::clear_runtime_diagnostics,
                reset_core_scene_state,
            ),
        );
        app.configure_sets(
            lunco_core::SceneTeardown,
            lunco_core::RuntimeCycleSet::Lifecycle,
        );
        subsystems::build_subsystems(app);
        app.configure_sets(
            FixedUpdate,
            (SimTickSet, lunco_core::RuntimeCycleSet::Simulation).chain(),
        )
        .add_systems(FixedUpdate, advance_sim_tick.in_set(SimTickSet));
        app.configure_sets(
            PreUpdate,
            (
                lunco_core::RuntimeCycleSet::Lifecycle,
                lunco_core::RuntimeCycleSet::IdentityAdmission,
                lunco_core::RuntimeCycleSet::EntityIndex,
            )
                .chain(),
        );
        app.configure_sets(
            Update,
            (
                lunco_core::RuntimeCycleSet::Lifecycle,
                lunco_core::RuntimeCycleSet::Command,
                lunco_core::RuntimeCycleSet::Repl,
                lunco_core::RuntimeCycleSet::Ui,
            )
                .chain(),
        );
        app.configure_sets(
            PostUpdate,
            (
                lunco_core::RuntimeCycleSet::Presentation,
                lunco_core::RuntimeCycleSet::Ui,
                lunco_core::RuntimeCycleSet::Telemetry,
            )
                .chain(),
        );
    }
}

fn register_core_resources(app: &mut App) {
    app.init_resource::<SimTick>()
        .init_resource::<SimulationTimeline>()
        .init_resource::<lunco_core::SceneMountState>()
        .init_resource::<lunco_core::CommandResults>()
        .init_resource::<lunco_core::ActiveCommandId>()
        .init_resource::<lunco_core::RuntimeFaults>()
        .init_resource::<lunco_core::PresentationFaults>()
        .init_resource::<lunco_core::RuntimeDiagnostics>()
        .init_resource::<SimulationBarrier>()
        .init_resource::<SimulationBarrierParticipants>()
        .init_resource::<SimulationProgress>()
        .init_resource::<SimulationDependencyStates>()
        .init_resource::<health::PhysicsHealthSnapshot>()
        .init_resource::<ApplicationCadence>();
}

fn record_command_cadence(
    _trigger: On<lunco_core::CommandOccurred>,
    time: Option<Res<Time<Real>>>,
    mut cadence: ResMut<ApplicationCadence>,
) {
    let Some(time) = time else {
        return;
    };
    cadence.observe_command(&time);
}

fn acquire_scene_progress_hold(
    trigger: On<lunco_core::SceneTransitionStarted>,
    mut progress: ResMut<SimulationProgress>,
) {
    let event = trigger.event();
    let reason = match &event.transition {
        lunco_core::SceneTransition::Load { .. } => "Loading scene",
        lunco_core::SceneTransition::Clear => "Clearing scene",
        lunco_core::SceneTransition::Restart { .. } => "Restarting scene",
        lunco_core::SceneTransition::RuntimeReset { .. } => "Resetting scene runtime",
    };
    // A load that builds its scene again starts twice and keeps its hold.
    progress.acquire(SimulationProgressKey::scene_transition(event.id), reason);
    progress.release(SimulationProgressKey::start_scene());
}

fn release_completed_scene_progress_hold(
    trigger: On<lunco_core::SceneTransitionCompleted>,
    mut progress: ResMut<SimulationProgress>,
) {
    release_scene_progress_hold(trigger.event().id, &mut progress);
}

fn release_failed_scene_progress_hold(
    trigger: On<lunco_core::SceneTransitionFailed>,
    mut progress: ResMut<SimulationProgress>,
) {
    release_scene_progress_hold(trigger.event().id, &mut progress);
}

fn release_scene_progress_hold(
    id: lunco_core::SceneTransitionId,
    progress: &mut SimulationProgress,
) {
    if !progress.release(SimulationProgressKey::scene_transition(id)) {
        bevy::log::warn!(
            "[simulation-progress] terminal edge has no matching scene hold for transaction {}",
            id.get()
        );
    }
}

fn reset_core_scene_state(
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut presentation_faults: ResMut<lunco_core::PresentationFaults>,
) {
    faults.clear();
    presentation_faults.clear();
}

fn advance_sim_tick(mut tick: ResMut<SimTick>, vtime: Option<Res<Time<Virtual>>>) {
    let running = vtime.is_some_and(|time| !time.is_paused() && time.relative_speed_f64() > 0.0);
    if running {
        tick.0 = tick.0.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_tick_advances_only_while_virtual_time_runs() {
        let mut app = App::new();
        app.init_resource::<SimTick>()
            .add_systems(FixedUpdate, advance_sim_tick)
            .insert_resource(Time::<Virtual>::default());

        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(app.world().resource::<SimTick>().0, 1);
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(app.world().resource::<SimTick>().0, 1);
    }

    #[test]
    fn scene_progress_is_released_only_by_its_matching_transaction_edge() {
        use lunco_core::{
            SceneTransition, SceneTransitionCompleted, SceneTransitionCoordinator,
            SceneTransitionFailed, SceneTransitionStarted,
        };

        let mut app = App::new();
        app.add_plugins(LunCoCoreRuntimePlugin)
            .init_resource::<SceneTransitionCoordinator>();

        let mut coordinator = SceneTransitionCoordinator::default();
        let first = SceneTransition::load("same.usda", "/World");
        let first_id = coordinator.start(first.clone());
        app.world_mut().trigger(SceneTransitionStarted {
            id: first_id,
            transition: first.clone(),
        });
        assert_eq!(
            app.world()
                .resource::<SimulationProgress>()
                .blockers()
                .count(),
            1
        );

        assert!(coordinator.complete(first_id));
        let second = SceneTransition::load("same.usda", "/World");
        let second_id = coordinator.start(second.clone());
        app.world_mut().trigger(SceneTransitionStarted {
            id: second_id,
            transition: second,
        });

        app.world_mut().trigger(SceneTransitionCompleted {
            id: first_id,
            transition: first,
        });
        let progress = app.world().resource::<SimulationProgress>();
        assert!(progress.is_held());
        assert_eq!(progress.blockers().count(), 1);
        assert_eq!(
            progress.blockers().next().unwrap().key,
            SimulationProgressKey::scene_transition(second_id)
        );

        app.world_mut().trigger(SceneTransitionFailed {
            id: second_id,
            transition: SceneTransition::load("same.usda", "/World"),
            kind: lunco_core::SceneTransitionFailureKind::Error,
            error: "asset failed".to_owned(),
        });
        assert!(!app.world().resource::<SimulationProgress>().is_held());
    }

    #[test]
    fn the_first_transition_takes_over_the_hold_of_the_start_scene() {
        use lunco_core::{SceneTransition, SceneTransitionCoordinator, SceneTransitionStarted};

        let mut app = App::new();
        app.add_plugins(LunCoCoreRuntimePlugin);
        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .acquire(SimulationProgressKey::start_scene(), "Finding the scene");

        let transition = SceneTransition::load("start.usda", "/World");
        let id = SceneTransitionCoordinator::default().start(transition.clone());
        app.world_mut()
            .trigger(SceneTransitionStarted { id, transition });

        let progress = app.world().resource::<SimulationProgress>();
        assert!(!progress.contains(SimulationProgressKey::start_scene()));
        assert!(progress.contains(SimulationProgressKey::scene_transition(id)));
    }

    #[test]
    fn command_occurrence_advances_only_the_command_clock() {
        let mut app = App::new();
        app.add_plugins(LunCoCoreRuntimePlugin)
            .insert_resource(Time::<Real>::default());

        app.world_mut().trigger(lunco_core::CommandOccurred {
            name: "First".to_owned(),
            origin: None,
        });
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(250));
        app.world_mut().trigger(lunco_core::CommandOccurred {
            name: "Second".to_owned(),
            origin: None,
        });

        let cadence = app.world().resource::<ApplicationCadence>();
        assert_eq!(cadence.command.sequence, 2);
        assert_eq!(cadence.repl.sequence, 0);
        assert_eq!(cadence.command.interval_secs, Some(0.25));
    }

    #[test]
    fn scene_teardown_clears_the_terminal_runtime_fault() {
        let mut app = App::new();
        app.add_plugins(LunCoCoreRuntimePlugin);
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .raise("runtime-invariant", None, "scene", "invalid state");

        app.world_mut().run_schedule(lunco_core::SceneTeardown);

        assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
    }

    /// Two headless Apps in one process keep separate hook policies, tools,
    /// and active Twin overlays: the per-App registries are the isolation
    /// boundary for running several Worlds concurrently.
    #[test]
    fn two_apps_in_one_process_keep_separate_policies_and_tools() {
        use lunco_hooks::{HookInvocation, HookRegistry, HookResult, HookValue, RegisteredHook};
        use lunco_tools::{Tool, ToolRegistry, ToolScope};
        use std::sync::Arc;

        struct Constant(i64);
        impl lunco_hooks::ScriptHook for Constant {
            fn invoke(&self, _invocation: &HookInvocation<'_>) -> HookResult {
                Ok(HookValue::Int(self.0))
            }
        }

        struct Probe;
        impl Tool for Probe {
            fn name(&self) -> &str {
                "isolation_probe"
            }
            fn backend(&self) -> &str {
                "test"
            }
            fn functions(&self) -> Vec<String> {
                vec!["apply/1".into()]
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let mut first = App::new();
        first.add_plugins(LunCoCoreRuntimePlugin);
        let mut second = App::new();
        second.add_plugins(LunCoCoreRuntimePlugin);
        let first_hooks = first.world().resource::<HookRegistry>().clone();
        let second_hooks = second.world().resource::<HookRegistry>().clone();
        assert!(!first_hooks.same_registry(&second_hooks));

        for (hooks, value) in [(&first_hooks, 1), (&second_hooks, 2)] {
            hooks.register(RegisteredHook {
                id: "isolation.policy".into(),
                backend: "test".into(),
                deterministic: true,
                hook: Arc::new(Constant(value)),
            });
        }
        let answer = |hooks: &HookRegistry| {
            hooks
                .invoke_unclassified("isolation.policy", &[])
                .expect("policy installed")
                .expect("policy result")
        };
        assert_eq!(answer(&first_hooks), HookValue::Int(1));
        assert_eq!(answer(&second_hooks), HookValue::Int(2));
        first_hooks.unregister("isolation.policy");
        assert!(first_hooks.get("isolation.policy").is_none());
        assert_eq!(answer(&second_hooks), HookValue::Int(2));

        let first_tools = first.world().resource::<ToolRegistry>().clone();
        let second_tools = second.world().resource::<ToolRegistry>().clone();
        assert!(!first_tools.same_registry(&second_tools));
        first_tools.register_scoped(ToolScope::Twin("1".into()), Arc::new(Probe));
        first_tools.set_active_twin(Some("1".into()));
        assert_eq!(
            first_tools.active_scope("isolation_probe"),
            Some(ToolScope::Twin("1".into()))
        );
        assert!(second_tools.get("isolation_probe").is_none());
        assert_eq!(second_tools.generation(), 0);
    }
}
