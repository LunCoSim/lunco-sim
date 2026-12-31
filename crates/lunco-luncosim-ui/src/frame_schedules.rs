//! Run the windowed application's frame schedules on their invoking thread.
//!
//! The frame schedules shared with every simulation host use the executor that
//! `lunco_luncosim_simulation::install_frame_schedule_executors` selects. The
//! window adds its egui primary context pass and the extraction and frame
//! schedules of its render app, whose systems are equally short. The render
//! schedules of a camera keep the parallel executor, because their systems
//! record the draw calls of whole passes.

use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
use bevy::render::{ExtractSchedule, Render, RenderApp};
use bevy_egui::EguiPrimaryContextPass;

pub(super) fn install(app: &mut App) {
    lunco_luncosim_simulation::install_frame_schedule_executors(app);
    app.edit_schedule(EguiPrimaryContextPass, |schedule| {
        schedule.set_executor(SingleThreadedExecutor::new());
    });
    // An application without a renderer has no render app.
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        for label in [ExtractSchedule.intern(), Render.intern()] {
            render_app.edit_schedule(label, |schedule| {
                schedule.set_executor(SingleThreadedExecutor::new());
            });
        }
    }
}
