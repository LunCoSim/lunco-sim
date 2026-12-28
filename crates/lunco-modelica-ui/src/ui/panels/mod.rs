//! Modelica workbench panels.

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
mod icon_images;
pub(crate) mod icon_view;
pub mod inspector;
pub mod journal;
pub mod model_view;
pub mod package_browser;
pub mod palette;
pub mod placeholder;
pub(crate) mod settings;
pub(crate) mod tab_page;
pub mod telemetry;
pub mod welcome;
pub mod workspace;
