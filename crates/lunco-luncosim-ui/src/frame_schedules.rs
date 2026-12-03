//! Run the windowed application's frame schedules on their invoking thread.
//!
//! These schedules hold many systems that mostly finish within a few
//! microseconds, so handing each one to a worker costs more than running it.
//! Systems keep their declared order, and parallel queries inside a system still
//! use the Compute pool. Render, extraction and fixed-step schedules keep the
//! executors chosen by their own owners.

use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
use bevy_egui::EguiPrimaryContextPass;
use lunco_time::InteractionSchedule;

pub(super) fn install(app: &mut App) {
    for label in [
        First.intern(),
        PreUpdate.intern(),
        Update.intern(),
        PostUpdate.intern(),
        Last.intern(),
        InteractionSchedule.intern(),
        EguiPrimaryContextPass.intern(),
    ] {
        app.edit_schedule(label, |schedule| {
            schedule.set_executor(SingleThreadedExecutor::new());
        });
    }
}
