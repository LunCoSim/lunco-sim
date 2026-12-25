//! Data and command of the Modelica Workspace panel, the start page shown in
//! the center while no Modelica view is open.
//!
//! The panel is `assets/ui/modelica_workspace.html`. [`publish_workspace`]
//! fills its `modelica_workspace` namespace while the panel is visible.

use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::EngineExposures;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use crate::ui::document_context::ModelicaDocuments;

/// Panel id and exposure namespace.
const WORKSPACE: &str = "modelica_workspace";

/// Show the view of the active Modelica model in the current perspective.
///
/// Each perspective has its own dock, so a model opened in another one is still
/// the active document while no view of it is on screen here.
#[Command(default, window)]
pub struct ShowActiveModel {}

#[on_command(ShowActiveModel)]
fn on_show_active_model(
    _trigger: On<ShowActiveModel>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    documents: Res<ModelicaDocuments>,
    mut tabs: ResMut<crate::model_tabs::ModelTabs>,
    mut commands: Commands,
) -> Result<lunco_command_contracts::Ack, String> {
    let document = workspace
        .active_document
        .filter(|document| documents.host(*document).is_some())
        .ok_or_else(|| "no Modelica model is active".to_owned())?;
    let instance = tabs
        .any_for_doc(document)
        .unwrap_or_else(|| tabs.ensure_for(document, None));
    commands.trigger(lunco_workbench_core::commands::OpenTab {
        kind: crate::ui::MODEL_VIEW_KIND.as_str().to_owned(),
        instance,
    });
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

register_commands!(on_show_active_model);

fn workspace_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(WORKSPACE)))
}

fn publish_workspace(
    mut exposures: ResMut<EngineExposures>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    documents: Res<ModelicaDocuments>,
) {
    let model = workspace
        .active_document
        .and_then(|document| documents.host(document))
        .map(|host| host.document().origin().display_name());
    exposures.retain_across_scenes(WORKSPACE);
    let mut surface = exposures.writer(WORKSPACE);
    surface.property("has_model", model.is_some());
    surface.property(
        "show_label",
        model.map_or_else(String::new, |name| format!("Show {name}")),
    );
    surface.visible(true);
}

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.add_systems(
        Update,
        publish_workspace
            .run_if(workspace_visible)
            // Every value is a resource, so the panel costs nothing while idle.
            .run_if(lunco_exposure_core::republish_when!(
                WORKSPACE;
                lunco_workspace::WorkspaceResource,
                ModelicaDocuments,
                WorkbenchSnapshot,
            )),
    );
}
