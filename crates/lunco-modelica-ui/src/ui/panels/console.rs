//! Data and commands of the Console panel.
//!
//! The panel is `assets/ui/console.html`. [`publish_console`] fills its
//! `modelica_console` namespace from the application's [`LogBuffer`] while the
//! panel is visible.

use bevy::clipboard::Clipboard;
use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::log::LogBuffer;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

/// Panel id and exposure namespace.
const CONSOLE: &str = "modelica_console";

/// Remove all messages from the console.
#[Command(default, window)]
pub struct ClearConsole {}

/// Copy all console messages to the clipboard as text.
#[Command(default, window)]
pub struct CopyConsole {}

#[on_command(ClearConsole)]
fn on_clear_console(_trigger: On<ClearConsole>, mut log: ResMut<LogBuffer>) {
    log.clear();
}

#[on_command(CopyConsole)]
fn on_copy_console(
    _trigger: On<CopyConsole>,
    log: Res<LogBuffer>,
    mut clipboard: ResMut<Clipboard>,
) {
    crate::ui::model_share::copy_to_clipboard(&mut clipboard, log.plain_text());
}

register_commands!(on_clear_console, on_copy_console);

fn console_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(CONSOLE)))
}

/// Publish the entries of a log as the rows of the table in `namespace`.
pub(super) fn publish_log(exposures: &mut EngineExposures, namespace: &str, log: &LogBuffer) {
    exposures.retain_across_scenes(namespace);
    let mut surface = exposures.writer(namespace);
    surface.property("messages", ExposureValue::Array(log.rows()));
    surface.property(
        "count",
        match log.entries().len() {
            1 => "1 message".to_owned(),
            count => format!("{count} messages"),
        },
    );
    surface.property("has_messages", !log.entries().is_empty());
    surface.visible(true);
}

fn publish_console(mut exposures: ResMut<EngineExposures>, log: Res<LogBuffer>) {
    if log.is_changed() {
        publish_log(&mut exposures, CONSOLE, &log);
    }
}

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.add_systems(
        Update,
        publish_console
            .run_if(console_visible)
            .run_if(lunco_exposure_core::publication_due()),
    );
}
