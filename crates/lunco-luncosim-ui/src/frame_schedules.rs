//! Run the windowed application's frame schedules on their invoking thread.
//!
//! The frame schedules shared with every simulation host use the executor that
//! `lunco_luncosim_simulation::install_frame_schedule_executors` selects; the
//! window adds its egui primary context pass, whose systems are equally short.

use bevy::ecs::schedule::SingleThreadedExecutor;
use bevy::prelude::*;
use bevy_egui::EguiPrimaryContextPass;

pub(super) fn install(app: &mut App) {
    lunco_luncosim_simulation::install_frame_schedule_executors(app);
    app.edit_schedule(EguiPrimaryContextPass, |schedule| {
        schedule.set_executor(SingleThreadedExecutor::new());
    });
}
