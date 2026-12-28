//! The window's part of `ExportScene`: its File-menu entry and the save dialog
//! an empty `path` asks for. `lunco-usd-commands` packs the archive.

use bevy::prelude::*;
use lunco_usd_core::commands::ExportScene;
use lunco_workbench_core::WorkbenchMenuRegistry;
use lunco_workbench_file_dialog::{
    PickFollowUp, PickInFlight, PickMode, PickResolved, PickedPath, SaveHint, request_pick,
};
use lunco_workspace::WorkspaceResource;

pub(super) fn install(app: &mut App) {
    app.add_systems(Startup, register_file_menu)
        .add_observer(on_export_scene_pick)
        .add_observer(on_export_scene_picked);
}

fn register_file_menu(menus: Option<ResMut<WorkbenchMenuRegistry>>) {
    let Some(mut menus) = menus else {
        return;
    };
    menus.register_file_menu(|ui, ctx| {
        let twin_open = ctx
            .resource::<WorkspaceResource>()
            .is_some_and(|workspace| workspace.active_twin.is_some());
        ui.add_enabled_ui(twin_open, |ui| {
            if ui
                .button("Export Scene for USD Tools…")
                .on_hover_text("The Twin's default scene with everything it refers to, for usdview and other USD programs")
                .on_disabled_hover_text("No Twin open")
                .clicked()
            {
                ctx.trigger(ExportScene::default());
                ui.close();
            }
        });
    });
}

/// Empty path means "ask where to save the archive", offering the scene's name.
fn on_export_scene_pick(
    trigger: On<ExportScene>,
    workspace: Option<Res<WorkspaceResource>>,
    mut commands: Commands,
) {
    let event = trigger.event();
    // Without a Twin the command's owner rejects it.
    if !event.path.is_empty() || workspace.is_none_or(|workspace| workspace.active_twin.is_none()) {
        return;
    }
    let name = std::path::Path::new(&event.scene)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("scene");
    request_pick(
        &mut commands,
        PickMode::SaveFile(SaveHint::zip_archive(name)),
        PickFollowUp::ExportScene {
            scene: event.scene.clone(),
        },
        (),
    );
}

/// Send the command again with the chosen path. The save dialog has already
/// confirmed any overwrite.
fn on_export_scene_picked(
    trigger: On<PickResolved>,
    requests: Query<&PickInFlight>,
    mut commands: Commands,
) {
    let event = trigger.event();
    let PickFollowUp::ExportScene { scene } = &event.follow_up else {
        return;
    };
    let admitted = requests
        .get(event.request)
        .is_ok_and(|request| request.follow_up == event.follow_up);
    let path = match &event.result {
        PickedPath::Path(handle) => handle.as_file_path().and_then(|path| path.to_str()),
        PickedPath::BrowserFile { .. } => None,
    };
    let rejection = match path {
        _ if !admitted => "the scene export dialog's request has retired",
        None => "the chosen archive is not a usable file path",
        Some(path) => {
            commands.trigger(ExportScene {
                scene: scene.clone(),
                path: path.to_owned(),
                replace: true,
            });
            return;
        }
    };
    warn!("[UsdExportScene] {rejection}");
    lunco_core::trigger_runtime_error(&mut commands, "usd-export-picker-rejected", rejection);
}
