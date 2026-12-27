//! Shared telemetry contracts and the typed event bus for LunCoSim.
//!
//! This crate owns the data and lifecycle seam used by producers, API/status
//! consumers, scripting, and the sampling engine. Sampling policy and retained
//! history remain in `lunco-telemetry`.

use bevy::prelude::{App, Commands, On, Plugin, warn_once};

pub mod telemetry;
pub use telemetry::*;
mod log;
pub use log::LunCoLogPlugin;

/// Installs the shared telemetry reflection and black-box logging boundary.
///
/// Domain crates may emit typed telemetry without depending on the sampler or
/// UI. Applications install this plugin alongside their core runtime.
pub struct LunCoTelemetryCorePlugin;

impl Plugin for LunCoTelemetryCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(stamp_telemetry_event)
            .add_observer(stamp_ordered_event)
            .add_observer(project_simulation_lifecycle)
            .add_plugins(LunCoLogPlugin)
            .add_observer(project_command_occurrence)
            .add_observer(project_runtime_error)
            .add_observer(project_subsystem_state)
            .register_type::<telemetry::Severity>()
            .register_type::<TelemetryValue>()
            .register_type::<TelemetryEvent>()
            .register_type::<Parameter>()
            .register_type::<SampledParameter>();
    }
}

/// Subscriber event. Only the telemetry boundary can construct it, so no
/// consumer can observe a producer's placeholder timestamps.
#[derive(bevy::prelude::Event, Debug)]
pub struct StampedTelemetryEvent(TelemetryEvent, EventOrdering);

/// The producer declares whether order is authoritative or canonically sorted
/// at the simulation boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventOrdering {
    Simulation,
    Causal,
}

/// Ordered facts emitted by a serial interaction, command, or scripting owner.
#[derive(bevy::prelude::Event, Debug)]
pub struct OrderedTelemetryEvent(pub TelemetryEvent);

impl StampedTelemetryEvent {
    pub fn ordering(&self) -> EventOrdering {
        self.1
    }
}

impl std::ops::Deref for StampedTelemetryEvent {
    type Target = TelemetryEvent;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn stamp_telemetry_event(
    trigger: On<TelemetryEvent>,
    tick: Option<bevy::prelude::Res<lunco_core_runtime::SimTick>>,
    clock: Option<bevy::prelude::Res<lunco_time::MissionClock>>,
    timeline: Option<bevy::prelude::Res<lunco_core_runtime::SimulationTimeline>>,
    mut commands: Commands,
) {
    stamp_event(
        trigger.event().clone(),
        EventOrdering::Simulation,
        tick.as_deref(),
        clock.as_deref(),
        timeline.as_deref(),
        &mut commands,
    );
}

fn stamp_ordered_event(
    trigger: On<OrderedTelemetryEvent>,
    tick: Option<bevy::prelude::Res<lunco_core_runtime::SimTick>>,
    clock: Option<bevy::prelude::Res<lunco_time::MissionClock>>,
    timeline: Option<bevy::prelude::Res<lunco_core_runtime::SimulationTimeline>>,
    mut commands: Commands,
) {
    stamp_event(
        trigger.event().0.clone(),
        EventOrdering::Causal,
        tick.as_deref(),
        clock.as_deref(),
        timeline.as_deref(),
        &mut commands,
    );
}

fn stamp_event(
    mut event: TelemetryEvent,
    ordering: EventOrdering,
    tick: Option<&lunco_core_runtime::SimTick>,
    clock: Option<&lunco_time::MissionClock>,
    timeline: Option<&lunco_core_runtime::SimulationTimeline>,
    commands: &mut Commands,
) {
    if let (Some(tick), Some(clock), Some(timeline)) = (tick, clock, timeline) {
        let epoch = clock.epoch_jd(tick.0, timeline);
        let seconds = clock.sim_secs(tick.0, timeline);
        if !epoch.is_finite() || !seconds.is_finite() {
            warn_once!("telemetry: event clock is non-finite; event rejected");
            return;
        }
        event.timestamp = epoch;
        event.sim_secs = seconds;
        event.sim_tick = tick.0;
    }
    commands.trigger(StampedTelemetryEvent(event, ordering));
}

fn project_command_occurrence(trigger: On<lunco_core::CommandOccurred>, mut commands: Commands) {
    let event = trigger.event();
    let peer = match event.origin {
        Some(lunco_core::CommandOrigin::Network { session_id }) => Some(session_id.0),
        _ => None,
    };
    commands.trigger(OrderedTelemetryEvent(telemetry::command_telemetry_event(
        &event.name,
        peer,
    )));
}

fn project_runtime_error(trigger: On<lunco_core::RuntimeError>, mut commands: Commands) {
    let event = trigger.event();
    telemetry::emit_status_telemetry_event(
        &mut commands,
        event.name.clone(),
        telemetry::Severity::Error,
        event.message.clone(),
    );
}

fn project_subsystem_state(trigger: On<lunco_core::SubsystemStateChanged>, mut commands: Commands) {
    let event = trigger.event();
    commands.trigger(telemetry::TelemetryEvent {
        name: format!("subsystem:{}", event.name),
        source: 0,
        severity: telemetry::Severity::Info,
        data: telemetry::TelemetryValue::Bool(event.on),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{ResMut, Resource};

    #[derive(Resource, Default)]
    struct Seen(Vec<TelemetryEvent>);

    fn capture_event(trigger: On<StampedTelemetryEvent>, mut seen: ResMut<Seen>) {
        seen.0.push((**trigger.event()).clone());
    }

    #[test]
    fn projects_generic_core_facts_without_core_telemetry_types() {
        let mut app = App::new();
        app.add_plugins(LunCoTelemetryCorePlugin)
            .init_resource::<Seen>()
            .add_observer(capture_event);

        app.world_mut().trigger(lunco_core::CommandOccurred {
            name: "SetValue".into(),
            origin: Some(lunco_core::CommandOrigin::Network {
                session_id: lunco_command_contracts::SessionId(7),
            }),
        });
        app.world_mut().trigger(lunco_core::RuntimeError {
            name: "load-failed".into(),
            message: "fixture missing".into(),
        });
        app.world_mut().trigger(lunco_core::SubsystemStateChanged {
            name: "thermal".into(),
            on: true,
        });
        app.world_mut().flush();

        let events = &app.world().resource::<Seen>().0;
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].name, "cmd:SetValue");
        assert_eq!(
            events[0].data,
            TelemetryValue::Map(
                [
                    ("command".into(), TelemetryValue::String("SetValue".into())),
                    ("peer".into(), TelemetryValue::U64(7)),
                ]
                .into()
            )
        );
        assert_eq!(events[1].name, "load-failed");
        assert_eq!(events[2].name, "subsystem:thermal");
    }

    #[test]
    fn stamps_events_from_the_authoritative_simulation_clock() {
        let mut app = App::new();
        app.insert_resource(lunco_core_runtime::SimTick(17))
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .insert_resource(lunco_time::MissionClock::anchored(2_451_545.25, 0))
            .init_resource::<Seen>()
            .add_observer(capture_event)
            .add_plugins(LunCoTelemetryCorePlugin);

        app.world_mut().trigger(TelemetryEvent {
            name: "sim.edge".into(),
            source: 7,
            severity: telemetry::Severity::Info,
            data: telemetry::TelemetryValue::Bool(true),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
        app.world_mut().flush();

        let event = &app.world().resource::<Seen>().0[0];
        assert_eq!(
            event.timestamp,
            2_451_545.25 + (17.0 / 60.0) / lunco_time::SECS_PER_DAY
        );
        assert_eq!(event.sim_secs, 17.0 / 60.0);
        assert_eq!(event.sim_tick, 17);
    }
}

fn project_simulation_lifecycle(
    trigger: On<lunco_time::SimulationLifecycleChanged>,
    mut commands: Commands,
) {
    let transition = trigger.event().transition;
    commands.trigger(TelemetryEvent {
        name: transition.telemetry_name().into(),
        source: 0,
        severity: telemetry::Severity::Info,
        data: telemetry::TelemetryValue::String(format!("{transition:?}")),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}
