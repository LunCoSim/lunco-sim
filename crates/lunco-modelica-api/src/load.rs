//! Loading Modelica documents into the document registry.
//!
//! `LoadModelicaDocument` reads a `.mo` file, a library class slice or a
//! bundled model on the task pool and installs it under the identity its
//! caller reserved, or reuses the resident document of the same file. The
//! result is announced with [`ModelicaDocumentLoaded`] or
//! [`ModelicaDocumentLoadFailed`], which a workbench answers by binding the
//! tabs it opened on the reserved identity. Every load acts on the document
//! registry, so it runs in the World that owns it.
//!
//! The Modelica `OpenFile` reserves an identity and loads the file; a
//! Modelica tree id or `mem://` name is a view request, sent on as the
//! window's `OpenModelicaSource`.

use bevy::prelude::*;
use bevy::tasks::Task;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{
    ActiveCommandId, Command, CommandOutcome, CommandResults, on_command, register_commands,
};
use lunco_doc::{DocumentId, DocumentOrigin};
use lunco_doc_bevy::OpenFile;
use lunco_modelica_document::ModelicaDocument;
use lunco_workspace::DocumentRuntimeOwner;

use crate::ModelicaDocuments;

/// Where a [`LoadModelicaDocument`] reads its source.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Reflect)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum ModelicaLoadSource {
    /// A source file: a native path, `file://` URI or registered asset URI.
    File { path: String },
    /// One class of a library source file, as a read-only slice that keeps
    /// its `within` scope.
    LibraryClass { path: String, qualified: String },
    /// A model bundled with the application, by file name.
    Bundled { filename: String },
}

/// Load a Modelica document under the reserved identity `doc`.
///
/// A file whose canonical path is already resident reuses that document:
/// a clean one reloads from disk, a dirty one keeps its edits.
#[Command(simulation)]
pub struct LoadModelicaDocument {
    pub doc: DocumentId,
    pub source: ModelicaLoadSource,
}

/// The origin a [`RestoreModelicaDocument`] gives its document.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Reflect)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum RestoredOrigin {
    Untitled { name: String },
    Bundled { filename: String },
    File { path: String, writable: bool },
}

impl RestoredOrigin {
    /// The restorable form of `origin`; `None` for a file path that is not
    /// UTF-8 text.
    pub fn of(origin: &DocumentOrigin) -> Option<Self> {
        Some(match origin {
            DocumentOrigin::Untitled { name } => Self::Untitled { name: name.clone() },
            DocumentOrigin::Bundled { filename } => Self::Bundled {
                filename: filename.clone(),
            },
            DocumentOrigin::File { path, writable } => Self::File {
                path: path.to_str()?.to_owned(),
                writable: *writable,
            },
        })
    }

    fn into_origin(self) -> DocumentOrigin {
        match self {
            Self::Untitled { name } => DocumentOrigin::Untitled { name },
            Self::Bundled { filename } => DocumentOrigin::Bundled { filename },
            Self::File { path, writable } => DocumentOrigin::File {
                path: path.into(),
                writable,
            },
        }
    }
}

/// The lifetime a [`RestoreModelicaDocument`] admits its document under: the
/// owner of the workspace-state file that holds the snapshot.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Reflect)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum RestoredOwner {
    Application,
    Twin { twin: u64 },
}

impl RestoredOwner {
    /// The restorable form of `owner`; `None` for a replicated owner, which
    /// no local state file holds.
    pub fn of(owner: &DocumentRuntimeOwner) -> Option<Self> {
        match owner {
            DocumentRuntimeOwner::Application => Some(Self::Application),
            DocumentRuntimeOwner::LocalTwin(twin) => Some(Self::Twin { twin: twin.raw() }),
            DocumentRuntimeOwner::Replicated(_) => None,
        }
    }

    fn into_owner(self) -> DocumentRuntimeOwner {
        match self {
            Self::Application => DocumentRuntimeOwner::Application,
            Self::Twin { twin } => {
                DocumentRuntimeOwner::LocalTwin(lunco_workspace::TwinId::new(twin))
            }
        }
    }
}

/// Recreate a document from a saved buffer under the reserved identity
/// `doc`, admitted under `owner`. `dirty` records unsaved edits.
#[Command(simulation)]
pub struct RestoreModelicaDocument {
    pub doc: DocumentId,
    pub source: String,
    pub origin: RestoredOrigin,
    pub owner: RestoredOwner,
    pub dirty: bool,
}

/// A [`LoadModelicaDocument`] for `requested` installed `document`, which is
/// a resident document of the same file when it differs.
#[derive(Event, Clone, Debug)]
pub struct ModelicaDocumentLoaded {
    pub requested: DocumentId,
    pub document: DocumentId,
}

/// A [`LoadModelicaDocument`] for `requested` installed nothing. `cancelled`
/// means its admitted runtime owner retired before it finished.
#[derive(Event, Clone, Debug)]
pub struct ModelicaDocumentLoadFailed {
    pub requested: DocumentId,
    pub message: String,
    pub cancelled: bool,
}

/// File-open facts captured before dispatch, without filesystem identity
/// reads. The worker's canonical result uses these pins to tell an explicit
/// resident reload from source that another request installed after
/// admission.
#[derive(Clone, Debug)]
pub struct FileOpenAdmission {
    file: lunco_workspace::FileDocumentAdmission,
    residents: Vec<ResidentFileSource>,
}

#[derive(Clone, Debug)]
struct ResidentFileSource {
    document: DocumentId,
    path: std::path::PathBuf,
    canonical: Option<std::path::PathBuf>,
    runtime: Option<DocumentRuntimeOwner>,
    generation: u64,
}

impl FileOpenAdmission {
    pub fn capture(
        registry: &ModelicaDocuments,
        workspace: Option<&lunco_workspace::Workspace>,
        replication: Option<&lunco_workspace::ReplicationOwner>,
    ) -> Self {
        let residents = registry
            .iter()
            .filter_map(|(document, host)| {
                let source = host.document();
                Some(ResidentFileSource {
                    document,
                    path: source.origin().canonical_path()?.to_path_buf(),
                    canonical: None,
                    runtime: workspace
                        .and_then(|workspace| workspace.document(document))
                        .map(|entry| entry.runtime_context.clone()),
                    generation: source.generation_owned(),
                })
            })
            .collect();
        Self {
            file: lunco_workspace::FileDocumentAdmission::capture(workspace, replication),
            residents,
        }
    }

    /// Resolve captured aliases on the file-loading worker. A vanished
    /// unrelated resident cannot match the successfully read source identity.
    fn resolve_residents(&mut self) {
        for resident in &mut self.residents {
            resident.canonical = lunco_storage::canonicalize_file_path(&resident.path).ok();
        }
    }

    fn resident_for_path(&self, path: &std::path::Path) -> Option<DocumentId> {
        self.residents
            .iter()
            .find(|resident| resident.canonical.as_deref() == Some(path))
            .map(|resident| resident.document)
    }

    fn validate_resident(
        &self,
        document: DocumentId,
        path: Option<&std::path::Path>,
        runtime: Option<&DocumentRuntimeOwner>,
        generation: u64,
        dirty: bool,
        incoming: &DocumentRuntimeOwner,
    ) -> Result<(), String> {
        let admitted = self
            .residents
            .iter()
            .find(|resident| resident.document == document);
        if let Some(admitted) = admitted {
            if Some(admitted.path.as_path()) != path
                || admitted.runtime.as_ref() != runtime
                || admitted.generation != generation
            {
                return Err("resident source changed after file-open admission".into());
            }
        } else if runtime != Some(incoming) {
            return Err(
                "different-owner resident source was installed after file-open admission".into(),
            );
        }
        if dirty && !runtime.is_some_and(|owner| owner.admits_unsaved_rebind(incoming)) {
            return Err("dirty resident source belongs to a different runtime owner".into());
        }
        Ok(())
    }
}

/// A prepared document, its runtime owner and, for a file, the admission
/// whose resident pins decide reuse.
type PreparedLoad = Result<
    (
        ModelicaDocument,
        DocumentRuntimeOwner,
        Option<FileOpenAdmission>,
    ),
    String,
>;

struct PendingLoad {
    requested: DocumentId,
    task: Task<PreparedLoad>,
    /// The `OpenFile` that waits for this load, if one does.
    open_command: Option<u64>,
}

/// Loads running on the task pool, in admission order.
#[derive(Resource, Default)]
pub struct PendingModelicaLoads {
    loads: Vec<PendingLoad>,
}

/// The local file a `.mo` source names, resolved on the worker. A registered
/// asset is admitted by its stable identity before its scheme resolves it.
fn admitted_file_path(
    path: &str,
    schemes: Option<&lunco_assets_core::SchemeRegistry>,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<FilePath, String> {
    if let Some(native) = lunco_storage::file_uri_to_path(path)
        .map_err(|error| format!("Modelica file open refused: {error}"))?
    {
        return Ok(FilePath::Native(native));
    }
    let registered = schemes
        .map(|registry| registry.recognizes(path))
        .transpose()
        .map_err(|error| format!("Modelica source `{path}` could not be admitted: {error}"))?
        .unwrap_or(false);
    if !registered {
        return Ok(FilePath::Native(std::path::PathBuf::from(path)));
    }
    let address = lunco_assets_core::asset_path::load_source_uri(path, roots)
        .map_err(|error| format!("Modelica source `{path}` could not be admitted: {error}"))?;
    Ok(FilePath::Asset {
        address: lunco_assets_core::asset_path::anchor_of(&address),
        schemes: schemes
            .cloned()
            .ok_or("Modelica asset scheme registry is unavailable")?,
    })
}

enum FilePath {
    Native(std::path::PathBuf),
    Asset {
        address: String,
        schemes: lunco_assets_core::SchemeRegistry,
    },
}

fn is_modelica_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mo"))
}

#[on_command(LoadModelicaDocument)]
pub fn on_load_modelica_document(
    trigger: On<LoadModelicaDocument>,
    registry: Res<ModelicaDocuments>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    schemes: Option<Res<lunco_assets_core::SchemeRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut pending: ResMut<PendingModelicaLoads>,
) -> Result<Ack, String> {
    let LoadModelicaDocument { doc, source } = trigger.event().clone();
    if doc.is_unassigned() {
        return Err("LoadModelicaDocument needs a reserved document id".into());
    }
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let workspace = workspace.as_deref().map(|workspace| &workspace.0);
    let pool = bevy::tasks::AsyncComputeTaskPool::get();
    let task = match source {
        ModelicaLoadSource::File { path } => {
            let mut admission =
                FileOpenAdmission::capture(&registry, workspace, replication.as_ref());
            let file = admitted_file_path(&path, schemes.as_deref(), roots.as_deref())?;
            pool.spawn(async move {
                admission.resolve_residents();
                let native = match file {
                    FilePath::Native(native) => native,
                    FilePath::Asset { address, schemes } => schemes
                        .local_path(&address)
                        .map_err(|error| error.to_string())?
                        .ok_or_else(|| {
                            format!("Modelica source `{path}` has no admitted local asset source")
                        })?,
                };
                let (resolved, source) = lunco_modelica_runtime::source_asset::read_admitted_file(
                    &native,
                    admission.file.clone(),
                )
                .await?;
                if lunco_assets_core::parse_twin_uri(&path).is_some()
                    && matches!(resolved.runtime, DocumentRuntimeOwner::Application)
                {
                    return Err(
                        "Modelica Twin source no longer belongs to the admitted Twin lifetime"
                            .into(),
                    );
                }
                let writable = !lunco_assets_runtime::library::owns_filesystem_path(&resolved.path);
                let origin = DocumentOrigin::File {
                    path: resolved.path,
                    writable,
                };
                Ok((
                    ModelicaDocument::with_origin(doc, source, origin),
                    resolved.runtime,
                    Some(admission),
                ))
            })
        }
        ModelicaLoadSource::LibraryClass { path, qualified } => {
            let admission =
                lunco_workspace::FileDocumentAdmission::capture(workspace, replication.as_ref());
            pool.spawn(async move {
                let (document, runtime) =
                    lunco_modelica_core::library_documents::load_library_class(
                        doc,
                        std::path::Path::new(&path),
                        &qualified,
                        admission,
                    )
                    .await?;
                Ok((document, runtime, None))
            })
        }
        ModelicaLoadSource::Bundled { filename } => pool.spawn(async move {
            let source = lunco_modelica_core::models::get_model(&filename)?
                .ok_or_else(|| format!("Bundled model not found: {filename}"))?;
            Ok((
                ModelicaDocument::with_origin(doc, source, DocumentOrigin::Bundled { filename }),
                DocumentRuntimeOwner::Application,
                None,
            ))
        }),
    };
    pending.loads.push(PendingLoad {
        requested: doc,
        task,
        open_command: None,
    });
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "doc_id": doc.raw() }),
    ))
}

#[on_command(RestoreModelicaDocument)]
pub fn on_restore_modelica_document(
    trigger: On<RestoreModelicaDocument>,
    mut registry: ResMut<ModelicaDocuments>,
    mut workspace: Option<ResMut<lunco_workspace::WorkspaceResource>>,
) -> Result<Ack, String> {
    let RestoreModelicaDocument {
        doc,
        source,
        origin,
        owner,
        dirty,
    } = trigger.event().clone();
    let origin = origin.into_origin();
    registry
        .install_prebuilt(
            doc,
            ModelicaDocument::with_origin(doc, source, origin.clone()),
        )
        .map_err(|error| format!("Failed to restore document {doc}: {error}"))?;
    if let Some(workspace) = workspace.as_deref_mut() {
        lunco_modelica_core::doc_ops::register_document_context(
            workspace,
            doc,
            origin,
            owner.into_owner(),
            dirty,
        );
    }
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "doc_id": doc.raw() }),
    ))
}

/// Install each finished load whose runtime owner is still current.
pub fn drive_modelica_loads(
    mut pending: ResMut<PendingModelicaLoads>,
    mut registry: ResMut<ModelicaDocuments>,
    mut workspace: Option<ResMut<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut results: ResMut<CommandResults>,
    mut commands: Commands,
) {
    if pending.loads.is_empty() {
        return;
    }
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let mut index = 0;
    while index < pending.loads.len() {
        let polled = bevy::tasks::futures_lite::future::block_on(
            bevy::tasks::futures_lite::future::poll_once(&mut pending.loads[index].task),
        );
        let Some(result) = polled else {
            index += 1;
            continue;
        };
        let PendingLoad {
            requested,
            open_command,
            ..
        } = pending.loads.remove(index);
        let outcome = match result {
            Err(message) => Err((message, false)),
            Ok((_, runtime, _))
                if !runtime.is_current(
                    workspace.as_deref().map(|workspace| &workspace.0),
                    replication.as_ref(),
                ) =>
            {
                Err((
                    format!(
                        "Modelica load {requested} cancelled: its admitted runtime owner retired"
                    ),
                    true,
                ))
            }
            Ok((document, runtime, admission)) => install(
                &mut registry,
                workspace.as_deref_mut(),
                requested,
                document,
                runtime,
                admission.as_ref(),
            )
            .map_err(|message| (message, false)),
        };
        match outcome {
            Ok(document) => {
                if let Some(id) = open_command {
                    results.record(
                        id,
                        Ok(Ack::with_data(
                            OpId::new(),
                            lunco_api_core::api_value!({ "doc_id": document.raw() }),
                        )),
                    );
                }
                commands.trigger(ModelicaDocumentLoaded {
                    requested,
                    document,
                });
            }
            Err((message, cancelled)) => {
                warn!("[ModelicaLoad] {message}");
                if let Some(id) = open_command {
                    results.record(id, Err(message.clone()));
                }
                commands.trigger(lunco_core::RuntimeError {
                    name: if cancelled {
                        "modelica-file-open-cancelled"
                    } else {
                        "modelica-file-open-failed"
                    }
                    .into(),
                    message: message.clone(),
                });
                commands.trigger(ModelicaDocumentLoadFailed {
                    requested,
                    message,
                    cancelled,
                });
            }
        }
    }
}

/// Install `document`, or reload the resident document of its file. A
/// library class slice (no admission) always installs under `requested`.
fn install(
    registry: &mut ModelicaDocuments,
    workspace: Option<&mut lunco_workspace::WorkspaceResource>,
    requested: DocumentId,
    document: ModelicaDocument,
    runtime: DocumentRuntimeOwner,
    admission: Option<&FileOpenAdmission>,
) -> Result<DocumentId, String> {
    let origin = document.origin().clone();
    let resident = admission.and_then(|admission| {
        let path = origin.canonical_path()?;
        registry
            .ids()
            .find(|id| {
                registry
                    .host(*id)
                    .is_some_and(|host| host.document().origin().canonical_path() == Some(path))
            })
            .or_else(|| {
                admission
                    .resident_for_path(path)
                    .filter(|id| registry.host(*id).is_some())
            })
    });
    let actual = match (resident, admission) {
        (Some(resident), Some(admission)) => {
            let host = registry
                .host(resident)
                .ok_or_else(|| format!("resident document {resident} retired"))?;
            let resident_owner = workspace.as_deref().and_then(|workspace| {
                workspace
                    .document(resident)
                    .map(|entry| workspace.runtime_owner_for(entry))
            });
            admission
                .validate_resident(
                    resident,
                    host.document().origin().canonical_path(),
                    resident_owner.as_ref(),
                    host.document().generation_owned(),
                    host.document().is_dirty(),
                    &runtime,
                )
                .map_err(|reason| format!("File reopen {resident} refused: {reason}"))?;
            let host = registry
                .host_mut(resident)
                .ok_or_else(|| format!("resident document {resident} retired"))?;
            if host.document().is_dirty() {
                // Unsaved edits outrank disk: reloading would destroy work
                // undo cannot recover.
                warn!(
                    "[ModelicaLoad] document {resident} has unsaved edits; file reload kept its resident source"
                );
            } else {
                // A disk re-read is not a user edit: `reload_base` keeps the
                // undo stack and journal untouched.
                lunco_doc::FileBacked::reload_base(host.document_mut(), document.source());
                host.document_mut().set_origin(origin.clone());
                registry.mark_changed(resident);
            }
            resident
        }
        _ => {
            registry
                .install_prebuilt(requested, document)
                .map_err(|error| format!("Failed to install document {requested}: {error}"))?;
            requested
        }
    };
    if let Some(workspace) = workspace {
        let dirty = registry
            .host(actual)
            .is_some_and(|host| host.document().is_dirty());
        lunco_modelica_core::doc_ops::register_document_context(
            workspace, actual, origin, runtime, dirty,
        );
        workspace.active_document = Some(actual);
    }
    Ok(actual)
}

/// The Modelica kind of the generic `OpenFile`: a `.mo` path loads under a
/// fresh identity; a Modelica tree id or `mem://` name opens its view.
#[on_command(OpenFile)]
pub fn on_open_modelica_file(
    trigger: On<OpenFile>,
    registry: Res<ModelicaDocuments>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    mut commands: Commands,
) {
    let path = trigger.event().path.clone();
    if path.is_empty() {
        return;
    }
    let file = lunco_storage::file_uri_to_path(&path).ok().flatten();
    let named = file
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(&path));
    if is_modelica_path(&named) {
        let doc = registry.reserve_id();
        let active = active.clone();
        if let Some(id) = active.get() {
            results.insert(id, CommandOutcome::Pending);
        }
        commands.queue(move |world: &mut World| open_file(world, doc, path, active));
    } else if file.is_none()
        && !named
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                ["usda", "usd", "usdc"]
                    .iter()
                    .any(|usd| extension.eq_ignore_ascii_case(usd))
            })
        && (path.starts_with("mem://")
            || lunco_modelica_core::class_ref::ClassRef::parse_tree_id(&path).is_some())
    {
        commands.trigger(lunco_modelica_ui_core::OpenModelicaSource {
            source: path,
            class: None,
        });
    }
}

/// Load the file `OpenFile` names. The load answers with a reserved identity;
/// the open answers with the document it ended in, or the load's failure.
fn open_file(world: &mut World, doc: DocumentId, path: String, active: ActiveCommandId) {
    let command = active.get();
    lunco_api::executor::trigger_command_with_context(
        world,
        LoadModelicaDocument {
            doc,
            source: ModelicaLoadSource::File { path },
        },
        active,
        None,
    );
    let Some(command) = command else {
        return;
    };
    let mut pending = world.resource_mut::<PendingModelicaLoads>();
    if let Some(load) = pending.loads.iter_mut().find(|load| load.requested == doc) {
        load.open_command = Some(command);
        world
            .resource_mut::<CommandResults>()
            .insert(command, CommandOutcome::Pending);
    }
}

register_commands!(
    on_load_modelica_document,
    on_restore_modelica_document,
    on_open_modelica_file
);

/// Registers [`LoadModelicaDocument`], [`RestoreModelicaDocument`] and the
/// Modelica `OpenFile`.
pub struct ModelicaLoadPlugin;

impl Plugin for ModelicaLoadPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PendingModelicaLoads>()
            .init_resource::<ActiveCommandId>()
            .init_resource::<CommandResults>()
            .add_systems(Update, drive_modelica_loads);
        register_all_commands(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_workspace::TwinId;

    #[test]
    fn canonical_file_reopen_keeps_admitted_source_fences() {
        let old = DocumentRuntimeOwner::LocalTwin(TwinId::new(1));
        let incoming = DocumentRuntimeOwner::LocalTwin(TwinId::new(2));
        let id = DocumentId::new(1);
        let stored = std::path::PathBuf::from("alias/model.mo");
        let canonical = std::path::PathBuf::from("canonical/model.mo");
        let admission = FileOpenAdmission {
            file: lunco_workspace::FileDocumentAdmission::capture(None, None),
            residents: vec![ResidentFileSource {
                document: id,
                path: stored.clone(),
                canonical: Some(canonical.clone()),
                runtime: Some(old.clone()),
                generation: 7,
            }],
        };
        assert_eq!(admission.resident_for_path(&canonical), Some(id));
        let check = |document,
                     path: Option<&std::path::Path>,
                     runtime: &DocumentRuntimeOwner,
                     generation,
                     dirty| {
            admission.validate_resident(document, path, Some(runtime), generation, dirty, &incoming)
        };
        assert!(check(id, Some(&stored), &old, 7, false).is_ok());
        assert!(
            check(id, Some(&stored), &old, 7, true)
                .unwrap_err()
                .contains("dirty resident")
        );
        assert!(
            check(id, Some(&stored), &old, 8, false)
                .unwrap_err()
                .contains("changed after")
        );
        assert!(
            check(id, Some(&stored), &incoming, 7, false)
                .unwrap_err()
                .contains("changed after")
        );
        assert!(
            check(id, None, &old, 7, false)
                .unwrap_err()
                .contains("changed after")
        );
        let other = DocumentId::new(2);
        assert!(
            check(other, Some(&canonical), &old, 0, false)
                .unwrap_err()
                .contains("installed after")
        );
        assert!(check(other, Some(&canonical), &incoming, 0, false).is_ok());
    }
}
