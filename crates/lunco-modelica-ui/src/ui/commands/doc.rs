//! Window adapters for Modelica document saves. The engine writes files
//! (`lunco_modelica_api::document`); natively this view gives an untitled
//! document, or a Save-As without a path, a destination through the shared
//! file picker. In the browser a save downloads the document's source.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_doc_bevy::{SaveAsDocument, SaveDocument};

use crate::ui::document_context::ModelicaDocuments;

/// Report a save this view could not start the way the engine reports a
/// failed save, so close coordinators release it.
fn report_save_failure(doc: DocumentId, message: String, commands: &mut Commands) {
    warn!("[Modelica save] {message}");
    let line = message.clone();
    commands.queue(move |world: &mut World| {
        if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
            console.error(line);
        }
    });
    commands.trigger(lunco_doc_bevy::DocumentSaveFailed {
        doc,
        message: message.clone(),
    });
    commands.trigger(lunco_core::RuntimeError {
        name: "modelica-save-failed".into(),
        message,
    });
}

#[cfg(not(target_arch = "wasm32"))]
mod picker {
    use super::*;

    /// Saving an untitled Modelica document asks for its destination.
    pub(super) fn pick_destination_on_save(
        trigger: On<SaveDocument>,
        registry: Res<ModelicaDocuments>,
        workspace: Res<lunco_workspace::WorkspaceResource>,
        connection: Option<Res<lunco_core_session::ClientConnection>>,
        replica: Option<Res<lunco_core_session::ReplicatedScene>>,
        mut commands: Commands,
    ) {
        let doc = trigger.event().doc_id;
        let Some(host) = registry.host(doc) else {
            return;
        };
        if !host.document().origin().is_untitled() {
            return;
        }
        let replication = lunco_core_session::current_replication_owner(
            connection.as_deref(),
            replica.as_deref(),
        );
        if let Err(message) = request_save_picker(
            doc,
            host.document(),
            &workspace.0,
            replication.as_ref(),
            &mut commands,
        ) {
            report_save_failure(doc, message, &mut commands);
        }
    }

    /// A Modelica Save-As without a path asks for its destination.
    pub(super) fn pick_destination_on_save_as(
        trigger: On<SaveAsDocument>,
        registry: Res<ModelicaDocuments>,
        workspace: Res<lunco_workspace::WorkspaceResource>,
        connection: Option<Res<lunco_core_session::ClientConnection>>,
        replica: Option<Res<lunco_core_session::ReplicatedScene>>,
        mut commands: Commands,
    ) {
        let doc = trigger.event().doc_id;
        if !trigger.event().path.is_empty() {
            return;
        }
        let Some(host) = registry.host(doc) else {
            return;
        };
        let replication = lunco_core_session::current_replication_owner(
            connection.as_deref(),
            replica.as_deref(),
        );
        if let Err(message) = request_save_picker(
            doc,
            host.document(),
            &workspace.0,
            replication.as_ref(),
            &mut commands,
        ) {
            report_save_failure(doc, message, &mut commands);
        }
    }

    /// Open the shared Save picker for `doc`; the chosen path returns as
    /// `SaveAsDocument` with that path.
    fn request_save_picker(
        doc: DocumentId,
        document: &lunco_modelica_document::ModelicaDocument,
        workspace: &lunco_workspace::Workspace,
        replication: Option<&lunco_workspace::ReplicationOwner>,
        commands: &mut Commands,
    ) -> Result<(), String> {
        let name = document.origin().display_name();
        let suggested_name = if name.ends_with(".mo") {
            name
        } else {
            format!("{name}.mo")
        };
        let start_dir = workspace
            .active_twin
            .and_then(|id| workspace.twin(id))
            .map(|twin| lunco_storage::StorageHandle::File(twin.root.clone()));
        let pin = lunco_workspace::PinnedDocumentRuntimeOwner::for_document(doc, Some(workspace))?;
        if !pin.is_current(Some(workspace), replication) {
            return Err(format!(
                "Save As document {doc} belongs to a retired source owner"
            ));
        }
        lunco_workbench_file_dialog::request_pick(
            commands,
            lunco_workbench_file_dialog::PickMode::SaveFile(
                lunco_workbench_file_dialog::SaveHint {
                    suggested_name: Some(suggested_name),
                    start_dir,
                    filters: vec![lunco_workbench_file_dialog::OpenFilter::new(
                        "Modelica models",
                        &["mo"],
                    )],
                },
            ),
            lunco_workbench_file_dialog::PickFollowUp::SaveAs(doc),
            pin,
        );
        Ok(())
    }

    pub(super) fn install(app: &mut App) {
        app.add_observer(pick_destination_on_save)
            .add_observer(pick_destination_on_save_as);
    }
}

#[cfg(target_arch = "wasm32")]
mod download {
    use super::*;

    /// In the browser, saving a Modelica document downloads its source.
    fn download_on_save(
        trigger: On<SaveDocument>,
        mut registry: ResMut<ModelicaDocuments>,
        picker: Option<NonSend<lunco_workbench_file_dialog::BrowserPicker>>,
        mut commands: Commands,
    ) {
        download(
            trigger.event().doc_id,
            "",
            &mut registry,
            picker.as_deref(),
            &mut commands,
        );
    }

    /// In the browser, Save-As downloads the source under the given name.
    fn download_on_save_as(
        trigger: On<SaveAsDocument>,
        mut registry: ResMut<ModelicaDocuments>,
        picker: Option<NonSend<lunco_workbench_file_dialog::BrowserPicker>>,
        mut commands: Commands,
    ) {
        let name = trigger.event().path.clone();
        download(
            trigger.event().doc_id,
            &name,
            &mut registry,
            picker.as_deref(),
            &mut commands,
        );
    }

    fn download(
        doc: DocumentId,
        requested_name: &str,
        registry: &mut ModelicaDocuments,
        picker: Option<&lunco_workbench_file_dialog::BrowserPicker>,
        commands: &mut Commands,
    ) {
        let Some(host) = registry.host(doc) else {
            return;
        };
        let document = host.document();
        let name = if requested_name.is_empty() {
            let name = document.origin().display_name();
            if name.ends_with(".mo") {
                name
            } else {
                format!("{name}.mo")
            }
        } else {
            requested_name.to_owned()
        };
        let bytes = document.source().len();
        let result = picker
            .ok_or_else(|| "browser download capability is not installed".to_owned())
            .and_then(|picker| {
                lunco_workbench_file_dialog::download_file(picker, &name, document.source())
            });
        match result {
            Ok(()) => {
                registry.mark_document_saved(doc);
                let message = format!("Downloaded {name} ({bytes} bytes)");
                info!("[Modelica save] {message}");
                commands.queue(move |world: &mut World| {
                    if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>()
                    {
                        console.info(message);
                    }
                });
                commands.trigger(lunco_doc_bevy::DocumentSaved::local(doc));
            }
            Err(message) => report_save_failure(doc, message, commands),
        }
    }

    pub(super) fn install(app: &mut App) {
        app.add_observer(download_on_save)
            .add_observer(download_on_save_as);
    }
}

/// Install this view's save adapters.
pub(super) fn install_save_adapters(app: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    picker::install(app);
    #[cfg(target_arch = "wasm32")]
    download::install(app);
}
