//! Run a host's per-frame schedules on the invoking thread.
//!
//! These schedules hold hundreds of systems that mostly finish within a few
//! microseconds, so handing each one to a worker costs more than running it.
//! Systems keep their declared order, and parallel queries inside a system still
//! use the Compute pool. Render, extraction and fixed-step schedules keep the
//! executors chosen by their own owners.

use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
use lunco_time::InteractionSchedule;

/// Select the single-threaded executor for `First`, `PreUpdate`, `Update`,
/// `PostUpdate`, `Last` and the presentation-clock `InteractionSchedule`.
pub fn install_frame_schedule_executors(app: &mut App) {
    for label in [
        First.intern(),
        PreUpdate.intern(),
        Update.intern(),
        PostUpdate.intern(),
        Last.intern(),
        InteractionSchedule.intern(),
    ] {
        app.edit_schedule(label, |schedule| {
            schedule.set_executor(SingleThreadedExecutor::new());
        });
    }
}
