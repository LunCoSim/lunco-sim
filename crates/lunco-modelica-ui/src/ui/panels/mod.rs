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

pub mod canvas_diagram;
pub mod canvas_projection;
pub mod code_editor;
pub mod console;
pub mod csv_export;
pub mod diagnostics;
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
