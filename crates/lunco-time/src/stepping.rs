//! Explicit fixed-cycle admission through the shared simulation runner.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::{
    ActiveCommandId, AppSceneExt, Command, CommandOutcome, CommandResults, CommandSettled,
    DeferredCommandAppExt, PendingApiRequest, SceneResource, on_command, register_commands,
};
use lunco_hooks::HookValue;
use std::collections::VecDeque;

/// Manual admission demand. This is a count of fixed cycles, not another clock.
/// Scene preparation and participant barriers remain mandatory for every cycle.
///
/// Each request keeps a receipt. A receipt settles once all of its cycles have
/// completed; a cycle the runner rejects is requested again, so the count is
/// exact. Releasing the hold, a runtime fault or the end of the scene settles
/// every open receipt with the reason its cycles did not run.
#[derive(Resource, Debug, Default)]
pub struct SimulationStepControl {
    held: bool,
    receipts: VecDeque<StepReceipt>,
    settled: Vec<(StepReply, CommandOutcome)>,
    pub(crate) cycle: FixedCycle,
}

/// Where a request's settlement is reported: its command result id and the
/// transport request waiting on it. Both are absent for in-process requests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StepReply {
    /// The request's command result id.
    pub command_id: Option<u64>,
    /// The waiting transport request.
    pub correlation_id: Option<u64>,
}

#[derive(Debug)]
struct StepReceipt {
    reply: StepReply,
    cycles: u32,
    left: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum FixedCycle {
    #[default]
    Idle,
    Running,
    Rejected,
}

impl SceneResource for SimulationStepControl {
    fn clear_scene(&mut self) {
        self.retire(CommandOutcome::Rejected(Reject::InvalidOp(
            "the scene ended before the requested cycles ran".into(),
        )));
        self.held = false;
        self.cycle = FixedCycle::Idle;
    }
}

impl SimulationStepControl {
    /// Whether automatic simulation advancement is held by explicit control.
    pub fn is_held(&self) -> bool {
        self.held
    }

    /// Whether the shared fixed runner is currently applying a complete cycle.
    pub fn is_cycle_active(&self) -> bool {
        self.cycle != FixedCycle::Idle
    }

    /// Reject the prospective interval before any completed-cycle consumers run.
    pub fn reject_cycle(&mut self) {
        if self.is_cycle_active() {
            self.cycle = FixedCycle::Rejected;
        }
    }

    /// Explicit fixed cycles still awaiting admission.
    pub fn remaining(&self) -> u32 {
        self.receipts.iter().map(|receipt| receipt.left).sum()
    }

    /// Validate the complete request before changing hold state or queued demand.
    /// The request's receipt settles through `reply` when its cycles complete.
    pub fn request(
        &mut self,
        hold: Option<bool>,
        steps: Option<u32>,
        transport_running: bool,
        reply: StepReply,
    ) -> Result<(), String> {
        let held = hold.unwrap_or(self.held);
        let kept = if hold == Some(false) {
            0
        } else {
            self.remaining()
        };
        match steps {
            Some(0) => return Err("simulation step count must be positive".into()),
            Some(_) if !held && transport_running => {
                return Err("hold or pause the simulation before requesting fixed cycles".into());
            }
            Some(count) => {
                kept.checked_add(count)
                    .ok_or("simulation step queue is full")?;
            }
            None => {}
        }
        if hold == Some(false) {
            self.retire(CommandOutcome::Rejected(Reject::InvalidOp(
                "the hold was released before the requested cycles ran".into(),
            )));
        }
        self.held = held;
        let cycles = steps.unwrap_or(0);
        let receipt = StepReceipt {
            reply,
            cycles,
            left: cycles,
        };
        if cycles == 0 {
            self.settled.push((reply, settled_ack(0, None)));
        } else {
            self.receipts.push_back(receipt);
        }
        Ok(())
    }

    /// Take the next requested cycle for the runner.
    pub(crate) fn consume(&mut self) {
        if let Some(receipt) = self.receipts.front_mut() {
            receipt.left -= 1;
        }
    }

    /// Account for the cycle taken by [`Self::consume`]: a rejected cycle is
    /// requested again; a completed one may finish its receipt.
    pub(crate) fn finish_cycle(&mut self, completed: bool, end: StepEnd) {
        let Some(receipt) = self.receipts.front_mut() else {
            return;
        };
        if !completed {
            receipt.left += 1;
        } else if receipt.left == 0 {
            let receipt = self.receipts.pop_front().expect("front receipt");
            self.settled
                .push((receipt.reply, settled_ack(receipt.cycles, Some(end))));
        }
    }

    /// A runtime fault stops every requested cycle.
    pub(crate) fn cancel(&mut self) {
        self.retire(CommandOutcome::Failed(
            "a runtime fault stopped the simulation before the requested cycles ran".into(),
        ));
    }

    fn retire(&mut self, outcome: CommandOutcome) {
        for receipt in self.receipts.drain(..) {
            self.settled.push((receipt.reply, outcome.clone()));
        }
    }

    fn take_settled(&mut self) -> Vec<(StepReply, CommandOutcome)> {
        std::mem::take(&mut self.settled)
    }
}

/// The simulation state a completed request leaves behind.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StepEnd {
    pub(crate) sim_tick: u64,
    pub(crate) fixed_elapsed_s: f64,
}

fn settled_ack(cycles: u32, end: Option<StepEnd>) -> CommandOutcome {
    let mut fields = vec![("cycles", HookValue::UInt(u64::from(cycles)))];
    if let Some(end) = end {
        fields.push(("sim_tick", HookValue::UInt(end.sim_tick)));
        fields.push(("fixed_elapsed_s", HookValue::Float(end.fixed_elapsed_s)));
    }
    CommandOutcome::Succeeded(Ack::with_data(OpId::new(), HookValue::map(fields)))
}

/// Record settled step requests and tell their waiting transports.
pub(crate) fn publish_step_settlements(world: &mut World) {
    let settled = world.resource_mut::<SimulationStepControl>().take_settled();
    for (reply, outcome) in settled {
        let Some(command_id) = reply.command_id else {
            continue;
        };
        if let Some(mut results) = world.get_resource_mut::<CommandResults>() {
            results.insert(command_id, outcome);
        }
        world.trigger(CommandSettled {
            command_id,
            correlation_id: reply.correlation_id,
        });
    }
}

/// Gate participant dispatch and numerical sampling after native verification in `FixedLast`.
pub fn fixed_cycle_integrated(control: Res<SimulationStepControl>) -> bool {
    control.cycle == FixedCycle::Running
}

/// Hold/release automatic simulation advancement or request exact fixed cycles.
/// Each requested cycle uses the same physics, Modelica and scenario schedule.
/// The command settles once its cycles have completed, with `cycles`,
/// `sim_tick` and `fixed_elapsed_s`; the simulation state read afterwards is
/// the state at the end of the last cycle.
#[Command(default, simulation)]
pub struct StepSimulation {
    /// Explicit manual hold. Releasing it also retires unspent step requests.
    pub hold: Option<bool>,
    /// Positive number of shared fixed cycles to admit while held or paused.
    pub steps: Option<u32>,
}

#[on_command(StepSimulation)]
fn on_step_simulation(
    trigger: On<StepSimulation>,
    transport: Res<crate::TimeTransport>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut control: ResMut<SimulationStepControl>,
) -> Result<CommandOutcome, String> {
    let command = trigger.event();
    let reply = StepReply {
        command_id: active.get(),
        correlation_id: pending
            .map(|request| request.correlation_id)
            .filter(|id| *id != 0),
    };
    if let Err(error) = control.request(command.hold, command.steps, transport.is_running(), reply)
    {
        warn!("[time] rejected shared simulation step request: {error}");
        return Err(error);
    }
    Ok(CommandOutcome::Pending)
}

pub(crate) fn install(app: &mut App) {
    app.init_scene_resource::<SimulationStepControl>();
    register_all_commands(app);
    app.register_deferred_command::<StepSimulation>();
    app.add_systems(Last, publish_step_settlements);
}

register_commands!(on_step_simulation);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_lifecycle_retires_manual_demand_after_removal_callbacks() {
        #[derive(Component)]
        struct TerminalRequester;
        let mut app = App::new();
        install(&mut app);
        app.add_observer(|_: On<Remove<TerminalRequester>>, mut commands: Commands| {
            commands.queue(|world: &mut World| {
                let mut control = world.resource_mut::<SimulationStepControl>();
                control
                    .request(Some(true), Some(7), true, StepReply::default())
                    .unwrap();
                control.cycle = FixedCycle::Running;
            });
        });
        for _ in 0..3 {
            app.world_mut()
                .resource_mut::<SimulationStepControl>()
                .request(Some(true), Some(4), true, StepReply::default())
                .unwrap();
            app.world_mut()
                .spawn((lunco_core::SceneOwned, TerminalRequester));
            lunco_core::run_scene_teardown(app.world_mut());
            let control = app.world().resource::<SimulationStepControl>();
            assert!(!control.is_held());
            assert!(!control.is_cycle_active());
            assert_eq!(control.remaining(), 0);
        }
    }

    #[test]
    fn a_receipt_settles_after_exactly_its_completed_cycles() {
        let reply = |id| StepReply {
            command_id: Some(id),
            correlation_id: None,
        };
        let end = StepEnd {
            sim_tick: 9,
            fixed_elapsed_s: 0.15,
        };
        let mut control = SimulationStepControl::default();
        control
            .request(Some(true), Some(2), true, reply(1))
            .unwrap();
        control.request(None, Some(1), true, reply(2)).unwrap();
        assert_eq!(control.remaining(), 3);

        control.consume();
        control.finish_cycle(false, end);
        assert_eq!(
            control.remaining(),
            3,
            "a rejected cycle is requested again"
        );
        for _ in 0..2 {
            control.consume();
            control.finish_cycle(true, end);
        }
        let settled = control.take_settled();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].0, reply(1));
        let CommandOutcome::Succeeded(ack) = &settled[0].1 else {
            panic!("completed cycles settle successfully: {:?}", settled[0].1);
        };
        assert_eq!(
            ack.data,
            Some(HookValue::map([
                ("cycles", HookValue::UInt(2)),
                ("sim_tick", HookValue::UInt(9)),
                ("fixed_elapsed_s", HookValue::Float(0.15)),
            ]))
        );

        control.request(Some(false), None, false, reply(3)).unwrap();
        let settled = control.take_settled();
        assert!(
            matches!(&settled[..], [(r2, CommandOutcome::Rejected(_)), (r3, CommandOutcome::Succeeded(_))]
                if *r2 == reply(2) && *r3 == reply(3)),
            "releasing the hold retires the open receipt: {settled:?}"
        );
        assert_eq!(control.remaining(), 0);
        assert_eq!(
            control.request(None, Some(0), false, reply(4)),
            Err("simulation step count must be positive".into())
        );
        assert!(
            control.take_settled().is_empty(),
            "a rejected request leaves no receipt"
        );
    }
}
