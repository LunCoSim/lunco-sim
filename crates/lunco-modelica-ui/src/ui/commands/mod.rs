//! Command bus for Modelica documents.

use bevy::prelude::*;
use lunco_core::register_commands;
use lunco_doc::DocumentId;

pub mod compile;
pub mod diagram;
pub mod doc;
pub mod inspect;
pub mod intent;
pub mod lifecycle;
pub mod nav;
pub mod plot;
pub mod sim;
pub mod status;
// The `Exit` COMMAND lives in `lunco_api::session`, so this module can only
// compile when that dependency is in the build. Without the gate, any consumer
// that selects `ui` WITHOUT `lunco-api` (e.g. `cargo test -p lunco-luncosim-edit-ui`,
// which reaches this crate through the dependency graph) failed to compile on an
// unresolved `lunco_api` import.
#[cfg(all(feature = "api", feature = "ui"))]
pub mod util;

// Re-export Command structs for easy access
pub use compile::{
    CompileClassPickerEntry, CompileClassPickerState, CompileModel, FastRunActiveModel,
    FastRunInput, FastRunSetupEntry, FastRunSetupState, PauseActiveModel, PickerPurpose,
    ResetActiveModel, RestartActiveModel, ResumeActiveModel, RunActiveModel,
};
pub use diagram::{AddCanvasPlot, MoveComponent};
pub use doc::{FormatDocument, Redo, SaveActiveDocument, SaveActiveDocumentAs, Undo};
pub use inspect::InspectActiveDoc;
pub use lifecycle::drain_open_file_results;
pub use lifecycle::{
    CloseDialogState, CreateNewScratchModel, DuplicateModelFromReadOnly, GetFile, Open,
    OpenInNewView, PendingCloseAfterSave, PendingTabCloseScopes, TabCloseScope,
};
pub use nav::{AutoArrangeDiagram, FitCanvas, FocusComponent, PanCanvas, SetViewMode, SetZoom};
pub use plot::{AddSignalToPlot, NewPlotPanel, SetPlotScrubTime, SetPlotSignals};
// `Exit` now lives in `lunco_api::session` — see `util`.

pub struct ModelicaCommandsPlugin;

impl Plugin for ModelicaCommandsPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(target_arch = "wasm32")]
        app.add_observer(lifecycle::on_browser_modelica_file);
        app.add_plugins(compile::CompileCommandsPlugin)
            .init_resource::<CloseDialogState>()
            .init_resource::<PendingCloseAfterSave>()
            .init_resource::<PendingTabCloseScopes>()
            .init_resource::<lifecycle::AppCloseFlow>()
            .init_resource::<lunco_workbench_core::app_close::AppCloseGuards>()
            .add_observer(lifecycle::finish_close_after_save)
            .add_observer(lifecycle::on_close_save_failed)
            .add_observer(lifecycle::on_close_picker_cancelled)
            .add_observer(lifecycle::on_close_picker_unsupported)
            .add_observer(lifecycle::on_document_closed_cleanup)
            .add_observer(lifecycle::retire_closed_document_views)
            .add_observer(super::panels::canvas_diagram::loads::retire_twin_duplicates)
            .add_observer(super::panels::canvas_diagram::loads::retire_remote_duplicates)
            .add_observer(lifecycle::retire_twin_file_diagnostics)
            .add_observer(lifecycle::retire_remote_file_diagnostics)
            .add_observer(crate::ui::uri_handler::on_modelica_uri_clicked)
            .add_observer(intent::resolve_editor_intent)
            .add_observer(intent::resolve_new_document_intent)
            .add_systems(Startup, register_modelica_uri_handler)
            .add_systems(
                Update,
                (
                    (
                        lifecycle::resolve_tab_close_scopes,
                        lifecycle::drain_pending_tab_closes,
                    )
                        .chain(),
                    status::update_status_bar,
                    lifecycle::on_window_close_requested,
                    lifecycle::finalize_app_close,
                    lifecycle::drain_file_diagnostics,
                ),
            )
            .add_systems(
                bevy_egui::EguiPrimaryContextPass,
                lifecycle::render_close_dialogs
                    .in_set(lunco_workbench_core::ApplicationOverlayRenderSet),
            );
        app.world_mut()
            .resource_mut::<lunco_workbench_core::app_close::AppCloseGuards>()
            .register("workspace-documents", lifecycle::workspace_close_guard);

        #[cfg(all(feature = "api", feature = "ui"))]
        {
            app.init_resource::<lunco_api::session::InteractiveExitHandler>();
            app.world_mut()
                .resource_mut::<lunco_api::session::InteractiveExitHandler>()
                .installed = true;
            util::register_all_commands(app);
        }

        // All typed commands, collected by the `register_commands!`
        // invocation below (path form supports the split submodules).
        register_all_commands(app);
        #[cfg(feature = "api")]
        {
            use lunco_core::DeferredCommandAppExt;
            app.register_deferred_command::<SaveActiveDocument>()
                .register_deferred_command::<SaveActiveDocumentAs>();
        }
    }
}

// Generates `register_all_commands(app)` at module scope. Observers live
// in split submodules, so each entry uses the `module::fn` path form.
register_commands!(
    diagram::on_add_canvas_plot,
    plot::on_add_signal_to_plot,
    plot::on_set_plot_signals,
    plot::on_set_plot_scrub_time,
    crate::ui::panels::canvas_diagram::on_auto_arrange_diagram,
    lifecycle::on_create_new_scratch_model,
    lifecycle::on_duplicate_model_from_read_only,
    nav::on_fit_canvas,
    nav::on_focus_component,
    nav::on_focus_document_by_name,
    doc::on_format_document,
    lifecycle::on_get_file,
    inspect::on_inspect_active_doc,
    diagram::on_move_component,
    lifecycle::on_new_modelica_document,
    plot::on_new_plot_panel,
    lifecycle::on_open,
    lifecycle::on_open_class,
    lifecycle::on_open_file,
    lifecycle::on_open_modelica_source,
    lifecycle::on_open_in_new_view,
    nav::on_pan_canvas,
    doc::on_redo,
    doc::on_redo_document,
    doc::on_save_active_document,
    doc::on_save_active_document_as,
    doc::on_save_as_document,
    doc::on_save_document,
    nav::on_set_view_mode,
    nav::on_set_zoom,
    doc::on_undo,
    doc::on_undo_document,
);

// ─── Helpers ─────────────────────────────────────────────────────────────────

pub(super) fn resolve_active_doc(world: &World) -> Option<DocumentId> {
    world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|ws| ws.active_document)
}

/// CQ-111: resolve a command's target document. An unassigned id means
/// "act on the active document"; an explicit id is honored as-is. Returns
/// `None` when unassigned and there is no active document.
pub(super) fn resolve_doc_or_active(world: &World, raw: DocumentId) -> Option<DocumentId> {
    if raw.is_unassigned() {
        resolve_active_doc(world)
    } else {
        Some(raw)
    }
}

pub(super) fn entity_for_doc(world: &World, doc: DocumentId) -> Option<Entity> {
    world
        .get_resource::<crate::ui::document_context::ModelicaDocuments>()
        .and_then(|r| r.entities_linked_to(doc).into_iter().next())
}

pub(super) fn approx_screen_rect() -> lunco_canvas::Rect {
    lunco_canvas::Rect::from_min_max(
        lunco_canvas::Pos::new(0.0, 0.0),
        lunco_canvas::Pos::new(800.0, 600.0),
    )
}

fn register_modelica_uri_handler(mut registry: ResMut<lunco_workbench_core::uri::UriRegistry>) {
    registry.register(std::sync::Arc::new(
        crate::ui::uri_handler::ModelicaUriHandler,
    ));
    bevy::log::info!("[Modelica] registered modelica:// URI handler");
}
