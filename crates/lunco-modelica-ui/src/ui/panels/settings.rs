//! Data of the Modelica settings panel: the code editor, the component menu,
//! diagrams and the source library.
//!
//! `assets/ui/modelica_settings.html` shows the `modelica_settings` namespace.
//! Its controls edit the application form of the same name, and each runs
//! [`EditModelicaSetting`], except the folder of the user's own library, which
//! the simulation keeps (`SetModelicaLibraryFolder`).

use bevy::prelude::*;
use lunco_assets_runtime::library::{LibraryLoadPhase, LibraryLoadState};
use lunco_command_contracts::{Ack, OpId};
use lunco_exposure_core::EngineExposures;
use lunco_modelica_library::LibrarySettings;
use lunco_modelica_library::source_library::LibraryEditorIndexState;
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::commands::FocusPanel;
use lunco_workbench_core::{PanelId, WorkbenchMenuRegistry, WorkbenchSnapshot};

use super::canvas_diagram::{CanvasSnapSettings, DiagramProjectionLimits, PaletteSettings};
use super::code_editor::EditorSettings;

/// Panel id, exposure namespace and form id.
const SETTINGS: &str = "modelica_settings";

/// Change one Modelica setting from the text of its control. A value outside
/// the limits of the setting is refused and changes nothing.
#[lunco_core::Command(default, window)]
pub struct EditModelicaSetting {
    /// `word_wrap`, `auto_indent`, `text_percent`, `partial_classes`,
    /// `max_nodes`, `timeout_secs`, `snap` or `grid_step`.
    pub setting: String,
    /// The new value as text: `true`, `12` or `0.5`.
    pub value: String,
}

fn number(text: &str, limits: std::ops::RangeInclusive<f64>) -> Result<f64, String> {
    let value = text.trim().parse::<f64>().ok();
    value.filter(|value| limits.contains(value)).ok_or_else(|| {
        format!(
            "`{text}` is not a number from {} to {}",
            limits.start(),
            limits.end()
        )
    })
}

#[lunco_core::on_command(EditModelicaSetting)]
fn on_edit_modelica_setting(
    trigger: On<EditModelicaSetting>,
    mut editor: ResMut<EditorSettings>,
    mut palette: ResMut<PaletteSettings>,
    mut limits: ResMut<DiagramProjectionLimits>,
    mut snap: ResMut<CanvasSnapSettings>,
) -> Result<Ack, String> {
    let EditModelicaSetting { setting, value } = trigger.event();
    let flag = || {
        let parsed = value.trim().parse::<bool>();
        parsed.map_err(|_| format!("`{value}` is neither true nor false"))
    };
    match setting.as_str() {
        "word_wrap" => editor.word_wrap = flag()?,
        "auto_indent" => editor.auto_indent = flag()?,
        "text_percent" => editor.text_scale = number(value, 50.0..=300.0)? / 100.0,
        "partial_classes" => palette.show_partial_classes = flag()?,
        "max_nodes" => limits.max_nodes = number(value, 10.0..=100_000.0)? as usize,
        "timeout_secs" => {
            let secs = number(value, 1.0..=3600.0)?;
            limits.max_duration = std::time::Duration::from_secs_f64(secs);
        }
        "snap" => snap.enabled = flag()?,
        // Diagram positions are drawn, so the grid is as exact as they are.
        "grid_step" => snap.step = number(value, 0.5..=50.0)? as f32,
        other => return Err(format!("there is no Modelica setting `{other}`")),
    }
    Ok(Ack::new(OpId::new()))
}

/// Fetch the source library of the web build, or fetch it again.
#[cfg(target_arch = "wasm32")]
#[lunco_core::Command(default, window)]
pub struct InstallModelicaLibrary {
    /// Remove what is there first.
    pub again: bool,
}

#[cfg(target_arch = "wasm32")]
#[lunco_core::on_command(InstallModelicaLibrary)]
fn on_install_modelica_library(trigger: On<InstallModelicaLibrary>, mut commands: Commands) {
    use lunco_modelica_library::source_library::LibraryInstallAction;
    commands.trigger(if trigger.event().again {
        LibraryInstallAction::Reinstall
    } else {
        LibraryInstallAction::Install
    });
}

#[cfg(not(target_arch = "wasm32"))]
lunco_core::register_commands!(on_edit_modelica_setting);
#[cfg(target_arch = "wasm32")]
lunco_core::register_commands!(on_edit_modelica_setting, on_install_modelica_library);

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.add_systems(Startup, register_menu_entry).add_systems(
        Update,
        publish_settings
            .in_set(lunco_workbench_core::view_model::ViewModelSet)
            .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
            .run_if(settings_visible)
            .run_if(lunco_exposure_core::publication_due()),
    );
}

fn register_menu_entry(menus: Option<ResMut<WorkbenchMenuRegistry>>) {
    let Some(mut menus) = menus else {
        return;
    };
    menus.register_settings_submenu("Modelica", |ui, ctx| {
        if ui.button("Modelica settings…").clicked() {
            ctx.trigger(FocusPanel {
                id: SETTINGS.into(),
            });
            ui.close();
        }
    });
}

fn settings_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(SETTINGS)))
}

fn library_status(state: Option<&LibraryLoadState>) -> String {
    let megabytes = |bytes: u64| bytes as f64 / 1_048_576.0;
    match state {
        Some(LibraryLoadState::Ready {
            file_count,
            uncompressed_bytes,
            ..
        }) => format!(
            "Ready · {file_count} files · {:.1} MB",
            megabytes(*uncompressed_bytes)
        ),
        Some(LibraryLoadState::Loading {
            phase,
            bytes_done,
            bytes_total,
        }) => {
            let (done, total) = (*bytes_done, *bytes_total);
            let label = match phase {
                LibraryLoadPhase::FetchingManifest => "Fetching the manifest",
                LibraryLoadPhase::FetchingBundle => "Downloading",
                LibraryLoadPhase::LoadingCache => "Loading from the cache",
                LibraryLoadPhase::Decompressing => "Extracting",
                LibraryLoadPhase::Parsing => "Loading",
            };
            // While it parses, the progress counts files.
            match phase {
                _ if total == 0 => label.to_owned(),
                LibraryLoadPhase::Parsing => format!("{label} · {done} / {total} files"),
                _ => format!(
                    "{label} · {:.1} / {:.1} MB",
                    megabytes(done),
                    megabytes(total)
                ),
            }
        }
        Some(LibraryLoadState::Failed(error)) => format!("Failed — {error}"),
        Some(LibraryLoadState::NotStarted) | None => "Not started".to_owned(),
    }
}

fn index_status(state: Option<&LibraryEditorIndexState>) -> String {
    match state {
        Some(LibraryEditorIndexState::Building) => "Building".to_owned(),
        Some(LibraryEditorIndexState::Loading) => "Loading".to_owned(),
        Some(LibraryEditorIndexState::Ready) => "Ready".to_owned(),
        Some(LibraryEditorIndexState::Failed(error)) => format!("Failed — {error}"),
        Some(LibraryEditorIndexState::NotStarted) | None => "Not started".to_owned(),
    }
}

fn publish_settings(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    editor: Res<EditorSettings>,
    palette: Res<PaletteSettings>,
    limits: Res<DiagramProjectionLimits>,
    snap: Res<CanvasSnapSettings>,
    library: Option<Res<LibrarySettings>>,
    loaded: Option<Res<LibraryLoadState>>,
    index: Option<Res<LibraryEditorIndexState>>,
) {
    // The simulation owns this one and sends a copy.
    let library = library.as_deref();
    let local_root = library.and_then(|library| library.local_root_override.as_ref());
    let local_root = local_root.map(|path| path.display().to_string());
    forms.follow_application(
        SETTINGS,
        [
            ("word_wrap", editor.word_wrap.to_string()),
            ("auto_indent", editor.auto_indent.to_string()),
            (
                "text_percent",
                (editor.text_scale * 100.0).round().to_string(),
            ),
            ("partial_classes", palette.show_partial_classes.to_string()),
            ("max_nodes", limits.max_nodes.to_string()),
            (
                "timeout_secs",
                limits.max_duration.as_secs_f64().to_string(),
            ),
            ("snap", snap.enabled.to_string()),
            ("grid_step", snap.step.to_string()),
            ("local_root", local_root.unwrap_or_default()),
        ],
    );
    let loaded = loaded.as_deref();
    let index = index.as_deref();
    let load_failed = matches!(loaded, Some(LibraryLoadState::Failed(_)));
    let index_failed = matches!(index, Some(LibraryEditorIndexState::Failed(_)));
    let root = lunco_assets_runtime::library::primary_filesystem_library_root();
    let native = cfg!(not(target_arch = "wasm32"));
    let idle = matches!(loaded, Some(LibraryLoadState::NotStarted) | None);
    let settled = load_failed || matches!(loaded, Some(LibraryLoadState::Ready { .. }));

    exposures.retain_across_scenes(SETTINGS);
    let mut surface = exposures.writer(SETTINGS);
    surface.visible(true);
    surface.property("library", library_status(loaded));
    surface.property("library_failed", load_failed);
    surface.property("index", index_status(index));
    surface.property("index_failed", index_failed);
    let place = root.as_ref().map(|root| root.display().to_string());
    surface.property("root", place.unwrap_or_else(|| "Not there yet".to_owned()));
    surface.property("native", native);
    surface.property(
        "can_rebuild",
        native && root.is_some() && (load_failed || index_failed),
    );
    surface.property("can_install", !native && idle);
    surface.property("can_reinstall", !native && settled);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_outside_its_limits_is_refused() {
        assert_eq!(number(" 5 ", 1.0..=10.0), Ok(5.0));
        for text in ["", "five", "11", "NaN", "inf"] {
            assert!(number(text, 1.0..=10.0).is_err(), "{text}");
        }
    }
}
