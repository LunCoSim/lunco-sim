//! Modelica document history and persistence: the Modelica handlers of the
//! generic `UndoDocument`, `RedoDocument`, `SaveDocument` and
//! `SaveAsDocument`, and the API verbs `Undo`, `Redo`, `FormatDocument`,
//! `SaveActiveDocument` and `SaveActiveDocumentAs`, which act on the active
//! document when no document is named.
//!
//! They act on the document registry, so they run in the World that owns it.
//! A view that offers a file picker supplies the Save-As destination: an
//! untitled document's `SaveDocument` and a `SaveAsDocument` without a path
//! are refused here without a save failure, and the view opens its picker.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::DocumentId;
use lunco_doc_bevy::{RedoDocument, SaveAsDocument, SaveDocument, UndoDocument};
use lunco_modelica_runtime::{ModelicaNotice, NoticeLevel};

use crate::ModelicaDocuments;

/// Undo the most recent edit. Unassigned `doc_id` means the active document.
#[Command(default, simulation)]
pub struct Undo {
    pub doc_id: DocumentId,
}

/// Redo the most recently undone edit. Unassigned `doc_id` means the active
/// document.
#[Command(default, simulation)]
pub struct Redo {
    pub doc_id: DocumentId,
}

/// Run rumoca-tool-fmt on a document. Unassigned `doc_id` means the active
/// document.
#[Command(default, simulation)]
pub struct FormatDocument {
    pub doc_id: DocumentId,
}

/// Save the document. Unassigned `doc_id` (`0` over the API) means the active
/// document.
#[Command(default, simulation)]
pub struct SaveActiveDocument {
    pub doc_id: DocumentId,
}

/// Save the document to `path`. Unassigned `doc_id` means the active document.
#[Command(default, simulation)]
pub struct SaveActiveDocumentAs {
    pub doc_id: DocumentId,
    pub path: String,
}

fn active_document(world: &World, raw: DocumentId) -> Option<DocumentId> {
    if raw.is_unassigned() {
        world
            .get_resource::<lunco_workspace::WorkspaceResource>()
            .and_then(|workspace| workspace.active_document)
    } else {
        Some(raw)
    }
}

#[on_command(Undo)]
pub fn on_undo(trigger: On<Undo>, mut commands: Commands) {
    let raw = trigger.event().doc_id;
    commands.queue(move |world: &mut World| match active_document(world, raw) {
        Some(doc) => {
            world.commands().trigger(UndoDocument { doc_id: doc });
        }
        None => warn!("[Undo] no active document"),
    });
}

#[on_command(Redo)]
pub fn on_redo(trigger: On<Redo>, mut commands: Commands) {
    let raw = trigger.event().doc_id;
    commands.queue(move |world: &mut World| match active_document(world, raw) {
        Some(doc) => {
            world.commands().trigger(RedoDocument { doc_id: doc });
        }
        None => warn!("[Redo] no active document"),
    });
}

#[on_command(UndoDocument)]
pub fn on_undo_document(trigger: On<UndoDocument>, mut registry: ResMut<ModelicaDocuments>) {
    apply_history(&mut registry, trigger.event().doc_id, true);
}

#[on_command(RedoDocument)]
pub fn on_redo_document(trigger: On<RedoDocument>, mut registry: ResMut<ModelicaDocuments>) {
    apply_history(&mut registry, trigger.event().doc_id, false);
}

/// Undo or redo one history group of a Modelica document. Views follow the
/// change through `DocumentChanged`.
fn apply_history(registry: &mut ModelicaDocuments, doc: DocumentId, undo: bool) {
    let Some(host) = registry.host_mut(doc) else {
        return;
    };
    if host.document().is_read_only() {
        return;
    }
    let changed = if undo { host.undo() } else { host.redo() };
    match changed {
        Ok(true) => registry.mark_changed(doc),
        Ok(false) => {}
        Err(error) => warn!(
            "[{}] Modelica document {doc}: {error}",
            if undo { "Undo" } else { "Redo" }
        ),
    }
}

#[on_command(FormatDocument)]
pub fn on_format_document(trigger: On<FormatDocument>, mut commands: Commands) {
    let raw = trigger.event().doc_id;
    commands.queue(move |world: &mut World| {
        use lunco_modelica_document::ModelicaOp;
        let Some(doc) = active_document(world, raw) else {
            warn!("[FormatDocument] no active document");
            return;
        };
        let Some(host) = world.resource::<ModelicaDocuments>().host(doc) else {
            return;
        };
        if host.document().is_read_only() {
            info!("[FormatDocument] document is read-only — skipping");
            return;
        }
        let original = host.document().source().to_string();
        let opts = rumoca_tool_fmt::FormatOptions::default();
        let formatted = match rumoca_tool_fmt::format_with_source_name(&original, &opts, "<editor>")
        {
            Ok(formatted) => formatted,
            Err(error) => {
                warn!("[FormatDocument] format failed: {error}");
                return;
            }
        };
        if formatted == original {
            return;
        }
        if let Err(error) = lunco_modelica_core::doc_ops::apply_one_op_as(
            world,
            doc,
            ModelicaOp::ReplaceSource { new: formatted },
            lunco_twin_journal::AuthorTag::for_tool("format-document"),
        ) {
            warn!("[FormatDocument] apply failed: {error:?}");
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
mod save {
    use super::*;
    use lunco_doc_bevy::DocumentSaved;

    /// Write an open Modelica document to its file. An untitled document has
    /// no file yet: the save is refused without a save failure, and a view
    /// asks for a destination with `SaveAsDocument`.
    #[on_command(SaveDocument)]
    pub fn on_save_document(
        trigger: On<SaveDocument>,
        mut registry: ResMut<ModelicaDocuments>,
        mut notices: MessageWriter<ModelicaNotice>,
        mut commands: Commands,
        active: Res<lunco_core::ActiveCommandId>,
        mut results: ResMut<lunco_core::CommandResults>,
    ) {
        let doc = trigger.event().doc_id;
        let Some(host) = registry.host(doc) else {
            return;
        };
        let document = host.document();
        if document.origin().is_untitled() {
            refuse_without_destination(
                doc,
                active.get(),
                format!(
                    "Modelica document '{}' requires Save-As",
                    document.origin().display_name()
                ),
                &mut results,
            );
            return;
        }
        let result = (|| -> Result<String, String> {
            if document.is_read_only() {
                return Err(format!(
                    "Save blocked: '{}' is read-only; use SaveAsDocument",
                    document.origin().display_name()
                ));
            }
            let path = document
                .canonical_path()
                .ok_or("Modelica save source has no canonical file path")?
                .to_path_buf();
            let bytes = write_modelica_source(&registry, doc, &path)?;
            Ok(format!("Saved {bytes} bytes to {}", path.display()))
        })();
        if result.is_ok() {
            registry.mark_document_saved(doc);
        }
        finish_modelica_save(
            doc,
            active.get(),
            result,
            &mut results,
            &mut notices,
            &mut commands,
        );
    }

    /// Write an open Modelica document to `path` and rebind its origin there.
    /// Without a path the save is refused without a save failure, and a view
    /// opens its picker.
    #[on_command(SaveAsDocument)]
    pub fn on_save_as_document(
        trigger: On<SaveAsDocument>,
        mut registry: ResMut<ModelicaDocuments>,
        mut notices: MessageWriter<ModelicaNotice>,
        mut commands: Commands,
        active: Res<lunco_core::ActiveCommandId>,
        mut results: ResMut<lunco_core::CommandResults>,
    ) {
        let doc = trigger.event().doc_id;
        if registry.host(doc).is_none() {
            return;
        }
        let target = trigger.event().path.clone();
        if target.is_empty() {
            refuse_without_destination(
                doc,
                active.get(),
                "Modelica Save-As requires an explicit destination".to_owned(),
                &mut results,
            );
            return;
        }
        let result = (|| -> Result<String, String> {
            let path = std::path::PathBuf::from(&target);
            let bytes = write_modelica_source(&registry, doc, &path)?;
            registry
                .host_mut(doc)
                .ok_or("Modelica save source document is closed")?
                .document_mut()
                .set_origin(lunco_doc::DocumentOrigin::File {
                    path: path.clone(),
                    writable: true,
                });
            Ok(format!("Saved {bytes} bytes to {}", path.display()))
        })();
        if result.is_ok() {
            registry.mark_document_saved(doc);
        }
        finish_modelica_save(
            doc,
            active.get(),
            result,
            &mut results,
            &mut notices,
            &mut commands,
        );
    }

    /// A save that names no destination is the view's cue to ask for one,
    /// not a failed save.
    fn refuse_without_destination(
        doc: DocumentId,
        command_id: Option<u64>,
        message: String,
        results: &mut lunco_core::CommandResults,
    ) {
        warn!("[Modelica save] document {doc}: {message}");
        if let Some(id) = command_id {
            results.record(id, Err(message));
        }
    }

    fn finish_modelica_save(
        doc: DocumentId,
        command_id: Option<u64>,
        result: Result<String, String>,
        results: &mut lunco_core::CommandResults,
        notices: &mut MessageWriter<ModelicaNotice>,
        commands: &mut Commands,
    ) {
        let result = match result {
            Ok(message) => {
                info!("[Modelica save] {message}");
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Info,
                    text: message,
                });
                commands.trigger(DocumentSaved::local(doc));
                Ok(Ack::new(OpId::new()))
            }
            Err(message) => {
                warn!("[Modelica save] {message}");
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Error,
                    text: message.clone(),
                });
                commands.trigger(lunco_doc_bevy::DocumentSaveFailed {
                    doc,
                    message: message.clone(),
                });
                commands.trigger(lunco_core::RuntimeError {
                    name: "modelica-save-failed".into(),
                    message: message.clone(),
                });
                Err(message)
            }
        };
        if let Some(id) = command_id {
            results.record(id, result);
        }
    }

    fn write_modelica_source(
        registry: &ModelicaDocuments,
        doc: DocumentId,
        path: &std::path::Path,
    ) -> Result<usize, String> {
        let source = registry
            .host(doc)
            .ok_or("Modelica save source document is closed")?
            .document()
            .source();
        let storage = lunco_storage::FileStorage::new();
        lunco_storage::Storage::write_sync(
            &storage,
            &lunco_storage::StorageHandle::File(path.to_path_buf()),
            source.as_bytes(),
        )
        .map_err(|error| format!("Save failed: {}: {error}", path.display()))?;
        Ok(source.len())
    }
}

/// Resolve the save target once, at admission, and send `SaveDocument` or
/// `SaveAsDocument` for it with the admitting command's context, so the API
/// result follows the save it started.
fn queue_active_document_save(
    raw: DocumentId,
    path: Option<String>,
    workspace: &lunco_workspace::Workspace,
    context: lunco_core::ActiveCommandId,
    correlation_id: Option<u64>,
    commands: &mut Commands,
) {
    let doc = if raw.is_unassigned() {
        workspace.active_document
    } else {
        Some(raw)
    };
    let source = doc
        .ok_or_else(|| "Save requires a selected document".to_owned())
        .and_then(|doc| {
            lunco_workspace::PinnedDocumentRuntimeOwner::for_document(doc, Some(workspace))
        });
    let modelica = doc
        .and_then(|doc| workspace.document(doc))
        .is_some_and(|entry| entry.kind.as_str() == "modelica");
    commands.queue(move |world: &mut World| {
        let command_id = context.get();
        let admission = source.and_then(|source| {
            let workspace = world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0);
            let replication = lunco_core_session::current_replication_owner_in(world);
            if !source.is_current(workspace, replication.as_ref()) {
                return Err("Save document source owner retired before dispatch".to_owned());
            }
            if modelica
                && !world
                    .get_resource::<ModelicaDocuments>()
                    .is_some_and(|documents| documents.host(source.document).is_some())
            {
                return Err("Save Modelica document closed before dispatch".to_owned());
            }
            Ok(source.document)
        });
        match admission {
            Ok(doc) => {
                match path {
                    Some(path) => lunco_api::executor::trigger_command_with_context(
                        world,
                        SaveAsDocument { doc_id: doc, path },
                        context,
                        None,
                    ),
                    None => lunco_api::executor::trigger_command_with_context(
                        world,
                        SaveDocument { doc_id: doc },
                        context,
                        None,
                    ),
                }
                if let Some(id) = command_id {
                    world.commands().queue(move |world: &mut World| {
                        lunco_api::executor::emit_command_response(world, correlation_id, id);
                    });
                }
            }
            Err(message) => {
                world.commands().trigger(lunco_core::RuntimeError {
                    name: "modelica-save-failed".into(),
                    message: message.clone(),
                });
                warn!("[Modelica save] {message}");
                lunco_api::executor::finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Err(message),
                    lunco_api_core::ApiErrorCode::CommandRejected,
                );
            }
        }
    });
}

/// The API transport correlation of the command being handled, if any.
fn transport_correlation(pending: Option<&lunco_api::executor::PendingApiRequest>) -> Option<u64> {
    pending
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0)
}

#[on_command(SaveActiveDocument)]
pub fn on_save_active_document(
    trigger: On<SaveActiveDocument>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    active: Res<lunco_core::ActiveCommandId>,
    mut commands: Commands,
    pending: Option<Res<lunco_api::executor::PendingApiRequest>>,
) {
    let correlation_id = transport_correlation(pending.as_deref());
    queue_active_document_save(
        trigger.event().doc_id,
        None,
        &workspace.0,
        (*active).clone(),
        correlation_id,
        &mut commands,
    );
}

#[on_command(SaveActiveDocumentAs)]
pub fn on_save_active_document_as(
    trigger: On<SaveActiveDocumentAs>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    active: Res<lunco_core::ActiveCommandId>,
    mut commands: Commands,
    pending: Option<Res<lunco_api::executor::PendingApiRequest>>,
) {
    let correlation_id = transport_correlation(pending.as_deref());
    queue_active_document_save(
        trigger.event().doc_id,
        Some(trigger.event().path.clone()),
        &workspace.0,
        (*active).clone(),
        correlation_id,
        &mut commands,
    );
}

#[cfg(test)]
mod save_context_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn save_app() -> (App, DocumentId, DocumentId) {
        let mut documents = ModelicaDocuments::default();
        let mut workspace = lunco_workspace::Workspace::default();
        let target = lunco_modelica_core::doc_ops::allocate_scratch_document(
            &mut documents,
            Some(&mut workspace),
            None,
            "model Target end Target;".into(),
            "Target".into(),
        );
        let other = lunco_modelica_core::doc_ops::allocate_scratch_document(
            &mut documents,
            Some(&mut workspace),
            None,
            "model Other end Other;".into(),
            "Other".into(),
        );
        workspace.active_document = Some(target);
        let mut app = App::new();
        app.insert_resource(documents)
            .insert_resource(lunco_workspace::WorkspaceResource(workspace))
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_api::executor::PendingApiRequest>()
            .init_resource::<lunco_core::CommandResults>();
        (app, target, other)
    }

    #[test]
    fn active_save_retains_admitted_target_and_command_context() {
        let (mut app, target, other) = save_app();
        let observations = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&observations);
        app.add_observer(
            move |trigger: On<SaveDocument>,
                  active: Res<lunco_core::ActiveCommandId>,
                  mut results: ResMut<lunco_core::CommandResults>| {
                sink.lock()
                    .unwrap()
                    .push((trigger.event().doc_id, active.get(), active.origin()));
                results.record(
                    active.get().expect("retained command identity"),
                    Ok(Ack::new(OpId::new())),
                );
            },
        );
        let mut original = lunco_core::ActiveCommandId::default();
        original.set_with_origin(77, Some(lunco_core::CommandOrigin::ApiTransport));
        app.world_mut().resource_scope(
            |world, workspace: Mut<lunco_workspace::WorkspaceResource>| {
                queue_active_document_save(
                    DocumentId::default(),
                    None,
                    &workspace.0,
                    original,
                    None,
                    &mut world.commands(),
                );
            },
        );
        app.world_mut()
            .resource_mut::<lunco_workspace::WorkspaceResource>()
            .active_document = Some(other);
        app.world_mut()
            .resource_mut::<lunco_core::ActiveCommandId>()
            .set(Some(99));
        app.world_mut().flush();
        assert_eq!(
            observations.lock().unwrap().as_slice(),
            &[(
                target,
                Some(77),
                Some(lunco_core::CommandOrigin::ApiTransport)
            )]
        );
        assert_eq!(
            app.world().resource::<lunco_core::ActiveCommandId>().get(),
            Some(99)
        );
        assert!(matches!(
            app.world().resource::<lunco_core::CommandResults>().get(77),
            Some(lunco_core::CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn active_save_emits_transport_result_after_queued_child_completion() {
        let (mut app, _, _) = save_app();
        app.add_observer(
            |_: On<SaveDocument>,
             active: Res<lunco_core::ActiveCommandId>,
             mut results: ResMut<lunco_core::CommandResults>,
             mut commands: Commands| {
                let id = active.get().expect("retained parent command identity");
                results.insert(id, lunco_core::CommandOutcome::Pending);
                commands.queue(move |world: &mut World| {
                    world.resource_mut::<lunco_core::CommandResults>().record(
                        id,
                        Ok(Ack::with_data(
                            OpId::new(),
                            lunco_hooks::HookValue::map([(
                                "saved",
                                lunco_hooks::HookValue::Bool(true),
                            )]),
                        )),
                    );
                });
            },
        );
        let responses = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&responses);
        app.add_observer(move |trigger: On<lunco_api::executor::ApiResponseEvent>| {
            let terminal = match &trigger.event().response {
                lunco_api_core::ApiResponse::Ok { data: Some(data) } => {
                    data == &lunco_hooks::HookValue::map([(
                        "saved",
                        lunco_hooks::HookValue::Bool(true),
                    )])
                }
                _ => false,
            };
            sink.lock()
                .unwrap()
                .push((trigger.event().correlation_id, terminal));
        });
        let mut original = lunco_core::ActiveCommandId::default();
        original.set_with_origin(77, Some(lunco_core::CommandOrigin::ApiTransport));
        app.world_mut().resource_scope(
            |world, workspace: Mut<lunco_workspace::WorkspaceResource>| {
                queue_active_document_save(
                    DocumentId::default(),
                    None,
                    &workspace.0,
                    original,
                    Some(991),
                    &mut world.commands(),
                );
            },
        );
        app.world_mut().flush();
        assert_eq!(responses.lock().unwrap().as_slice(), &[(991, true)]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
register_commands!(
    on_undo,
    on_redo,
    on_undo_document,
    on_redo_document,
    on_format_document,
    save::on_save_document,
    save::on_save_as_document,
    on_save_active_document,
    on_save_active_document_as,
);

#[cfg(target_arch = "wasm32")]
register_commands!(
    on_undo,
    on_redo,
    on_undo_document,
    on_redo_document,
    on_format_document,
    on_save_active_document,
    on_save_active_document_as,
);

/// Registers the Modelica document history and persistence commands.
pub struct ModelicaDocumentCommandsPlugin;

impl Plugin for ModelicaDocumentCommandsPlugin {
    fn build(&self, app: &mut App) {
        use lunco_api::DeferredCommandAppExt;
        register_all_commands(app);
        app.register_deferred_command::<SaveActiveDocument>()
            .register_deferred_command::<SaveActiveDocumentAs>();
    }
}
