//! Modelica workbench panels.

use lunco_workbench_widgets::{EmptyAction, UiIcon};

/// Empty state for a Modelica panel that needs an open model, with the same
/// New Model and Open actions as the workspace start surface.
pub(crate) fn no_model_open(
    ui: &mut bevy_egui::egui::Ui,
    ctx: &mut lunco_workbench_core::PanelCtx,
    guidance: &str,
) {
    match lunco_workbench_widgets::empty_state(
        ui,
        UiIcon::Info,
        "No Modelica model open",
        guidance,
        &[
            EmptyAction::new("New Model", "Create a new untitled Modelica model"),
            EmptyAction::new(
                "Open Modelica File…",
                "Choose a Modelica source file to open",
            ),
        ],
    ) {
        Some(0) => ctx.trigger(crate::ui::commands::CreateNewScratchModel::default()),
        Some(_) => ctx.trigger(lunco_workbench_file_ops::ShowOpenFilePicker {}),
        None => {}
    }
}

/// The rows of a property panel that has no Modelica model to show.
fn no_model_rows(rows: &mut lunco_ui::property_panel::Rows, guidance: &str) {
    rows.heading("No Modelica model open");
    rows.note(guidance);
    rows.action("new", "New Model", |ctx| {
        ctx.trigger(crate::ui::commands::CreateNewScratchModel::default());
    });
    rows.action("open", "Open Modelica File…", |ctx| {
        ctx.trigger(lunco_workbench_file_ops::ShowOpenFilePicker {});
    });
}

fn panel_visible(
    panel: &'static str,
) -> impl FnMut(Option<bevy::prelude::Res<lunco_workbench_core::WorkbenchSnapshot>>) -> bool + Clone
{
    move |workbench| {
        workbench
            .is_some_and(|snapshot| snapshot.is_panel_visible(lunco_workbench_core::PanelId(panel)))
    }
}

/// Whether the logs shown as HTML tables may be published again, at most once
/// per exposure period.
fn log_publication_due()
-> impl FnMut(bevy::prelude::Res<bevy::time::Time<bevy::time::Real>>) -> bool + Clone {
    bevy::time::common_conditions::on_real_timer(std::time::Duration::from_secs_f32(
        1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ,
    ))
}

pub mod canvas_diagram;
pub mod canvas_projection;
pub mod code_editor;
pub mod console;
pub mod csv_export;
pub mod diagnostics;
pub(crate) mod documentation;
pub(crate) mod experiment_setup;
pub mod experiments;
pub mod graphs;
pub mod inspector;
pub mod journal;
pub mod model_view;
pub mod package_browser;
pub mod palette;
pub mod placeholder;
pub mod telemetry;
pub mod welcome;
pub mod workspace;
