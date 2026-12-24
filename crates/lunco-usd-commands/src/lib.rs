//! `UsdCommandsPlugin` — typed-command surface for USD documents and authoring.
//!
//! Plumbs USD into the shared workbench command bus described in
//! `AGENTS.md` §4.2:
//!
//! - **Open**: observes [`OpenFile`] once for USD and dispatches the host's
//!   USD file-open route. Modelica observes the same
//!   command for `.mo`, and SysML handles `.sysml`/`.kerml`.
//!   Each observer is responsible for its own extension gate so
//!   an `OpenFile { path: "/foo.mo" }` doesn't end up parsed as USD.
//! - **New**: observes [`NewDocument`]
//!   gated on `kind == "usd"`. Lets File→New surface "USD Stage" once
//!   the kind is registered.
//! - **Save**: observes
//!   [`SaveDocument`] gated on
//!   [`DocumentRegistry::<UsdDocument>::contains`].
//! - **Notifications**: each frame drains the registry's pending rings
//!   into [`DocumentOpened`],
//!   [`lunco_doc_bevy::DocumentChanged`], and
//!   [`DocumentClosed`] so views
//!   subscribe through the canonical channels rather than polling the
//!   registry directly.
//!
//! Registers the `usd` document kind in
//! [`DocumentKindRegistry`] on build
//! so File menus, picker dialogs, and `twin.toml` parsers see USD
//! without any central edit.

mod authoring_preparation;
mod camera_prim;
mod write_layer;
pub use camera_prim::AddCameraPrim;

use lunco_usd_document::document::UsdDocument;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bevy::math::{DVec2, DVec3};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use lunco_api::executor::finish_command_result;
use lunco_api_core::ApiErrorCode;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{
    ActiveCommandId, AppSceneExt, Command, CommandResults, on_command, register_commands,
};
use lunco_core::{DeferredCommandAppExt, PendingApiRequest};
use lunco_doc::OpenOutcome;
use lunco_doc::{Document, DocumentId, DocumentOrigin};
use lunco_doc_bevy::DocumentRegistry;
use lunco_doc_bevy::{
    CloseDocument, DiscardDocument, DocumentChanged, DocumentClosed, DocumentOpened, ForkDocument,
    NewDocument, OpenFile, RedoDocument, SaveAsDocument, SaveDocument, UndoDocument,
};
use lunco_storage::Storage; // brings `write_sync` / `read_sync` into scope
use lunco_twin::{DocumentKindId, DocumentKindMeta, DocumentKindRegistry};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneRoot};
use lunco_usd_bevy_stage::{StageView, UsdStageAsset};
use lunco_usd_core::commands::{
    ApplyUsdOp, ApplyUsdOps, ApplyUsdTransientOps, AttachComponent, AttachProgram,
    CommitUsdProposal, CreateUsdProposal, DetachComponent, OpenUsdSourceDocument,
    RestoreUsdDocument, ReviewUsdProposal, USD_DOCUMENT_KIND, UsdDocumentReady,
    UsdProposalReviewAction, is_usd_path,
};
use lunco_usd_core::edit_session::{
    UsdEditSessions, UsdProposalId, UsdProposalState, validate_proposal,
};
use lunco_usd_document::document::{LayerId, PreparedUsdSource, UsdOp};
use lunco_workspace::{
    DocumentRuntimeOwner, FileDocumentAdmission, ResolvedFileDocument, StorageHandle,
    WorkspaceResource,
};
use openusd_schemas::lux::tokens as ltok;

/// Plugin that registers the USD document kind, the typed-command
/// observers, and the pending-event drain system.
///
/// **Layer 2 (domain).** No UI, scene admission, or Bevy renderer touches —
/// added by the application-level USD runtime bundle so any binary that pulls
/// in USD gets the document surface, even headless bins.
pub struct UsdCommandsPlugin;

/// The USD address selected by the shared Open File command.
pub enum UsdOpenFileSource {
    File {
        path: PathBuf,
        admission: FileDocumentAdmission,
    },
    Asset(String),
}

/// The host's USD file-open entry point. Document-only hosts open native
/// documents. The scene runtime installs its exclusive document/scene router.
///
/// The last argument is the `OpenFile` command that waits for the result. The
/// route owns it: it records the document id or the failure in
/// [`CommandResults`], at once or when the open finishes.
#[derive(Resource)]
pub struct UsdFileOpenRoute(pub fn(&mut World, UsdOpenFileSource, Option<u64>));

impl Default for UsdFileOpenRoute {
    fn default() -> Self {
        Self(|world, source, command| match source {
            UsdOpenFileSource::File { path, admission } => {
                spawn_usd_load(world, path, admission, command);
            }
            UsdOpenFileSource::Asset(address) => record_usd_open_error(
                world,
                command,
                format!("`{address}` names a scene, and this host opens no scenes"),
            ),
        })
    }
}

/// Promote an authored document when the live twin projection is installed.
///
/// The grouped document-editing path must also work for callers that only
/// install `DocumentRegistry`; a missing live Twin projection is not an error
/// for a headless document edit.
fn claim_user_document_if_projected(world: &mut World, doc: DocumentId) {
    let claimed = world
        .get_resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        .is_some_and(|mut backed| backed.claim_user(doc));
    if claimed {
        world.trigger(lunco_usd_bevy_twin::UsdDocumentUserOwned { doc });
    }
}

/// Session restore is the one document-open path that does not carry an
/// explicit user-open command. A restored document is therefore promoted to a
/// user lease here, while an automatically opened Twin scene is already linked
/// to a scene lease and remains internal until the user acts on it.
fn claim_user_document_on_opened(
    trigger: On<DocumentOpened>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    mut backed: ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut commands: Commands,
) {
    let doc = trigger.event().doc;
    if !registry.contains(doc) || backed.coords_of(doc).is_some() {
        return;
    }
    if backed.claim_user(doc) {
        commands.trigger(lunco_usd_bevy_twin::UsdDocumentUserOwned { doc });
    }
}

/// Keep the shared Workspace document list in step with the USD registry.
///
/// This belongs to the headless-safe command/lifecycle plugin rather than the
/// editor UI: startup Twin scenes are opened by this plugin even when the
/// simulator runs without `UsdUiPlugin`, and API/Rhai document discovery must
/// see the same USD documents as the desktop shell.
fn sync_workspace_on_doc_opened(
    trigger: On<DocumentOpened>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    workspace: Option<ResMut<WorkspaceResource>>,
) {
    let Some(mut workspace) = workspace else {
        return;
    };
    let doc = trigger.event().doc;
    if !registry.contains(doc) {
        return;
    }
    if workspace.document(doc).is_none() {
        bevy::log::warn!("[usd] document {doc} opened without an admitted runtime owner");
        return;
    }
    workspace.active_document = Some(doc);
}

fn register_usd_document_runtime(
    world: &mut World,
    doc: DocumentId,
    runtime: DocumentRuntimeOwner,
) {
    let Some(host) = world.resource::<DocumentRegistry<UsdDocument>>().host(doc) else {
        return;
    };
    let origin = host.document().origin().clone();
    let dirty = host.document().is_dirty();
    if let Some(mut workspace) = world.get_resource_mut::<WorkspaceResource>() {
        workspace.add_document(lunco_workspace::DocumentEntry {
            id: doc,
            kind: DocumentKindId::new(USD_DOCUMENT_KIND),
            title: origin.display_name(),
            origin,
            runtime_context: runtime,
            dirty,
        });
    }
}

/// Reflect USD edits into the shared Workspace dirty mirror.
fn sync_workspace_on_doc_changed(
    trigger: On<DocumentChanged>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    workspace: Option<ResMut<WorkspaceResource>>,
) {
    let Some(mut workspace) = workspace else {
        return;
    };
    let doc = trigger.event().doc;
    let Some(host) = registry.host(doc) else {
        return;
    };
    if let Some(entry) = workspace.document_mut(doc) {
        entry.dirty = host.document().is_dirty();
    }
}

/// Reflect USD Save and Save-As origin changes into the shared Workspace.
fn sync_workspace_on_doc_saved(
    trigger: On<lunco_doc_bevy::DocumentSaved>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    workspace: Option<ResMut<WorkspaceResource>>,
) {
    let Some(mut workspace) = workspace else {
        return;
    };
    let doc = trigger.event().doc;
    let Some(host) = registry.host(doc) else {
        return;
    };
    let origin = host.document().origin().clone();
    if let Some(path) = origin.canonical_path() {
        workspace.recents.push_loose(path.to_path_buf());
    }
    if let Some(entry) = workspace.document_mut(doc) {
        entry.title = origin.display_name();
        entry.origin = origin;
        entry.dirty = host.document().is_dirty();
    }
}

/// Remove the shared Workspace entry when a USD registry document closes.
fn sync_workspace_on_doc_closed(
    trigger: On<DocumentClosed>,
    workspace: Option<ResMut<WorkspaceResource>>,
) {
    let Some(mut workspace) = workspace else {
        return;
    };
    workspace.close_document(trigger.event().doc);
}

/// Proposal plans are session state, so their lifetime ends with the document
/// that owns their explicit target.  The authored document and its canonical
/// journal remain responsible for all persisted history.
fn clear_usd_edit_session_on_document_closed(
    trigger: On<DocumentClosed>,
    mut sessions: ResMut<UsdEditSessions>,
) {
    let removed = sessions.remove_document(trigger.event().doc);
    if removed != 0 {
        bevy::log::debug!(
            "[usd-editor] removed {removed} review proposal(s) for closed document {}",
            trigger.event().doc
        );
    }
}

/// Registry closure is the final lifetime edge for projection bookkeeping.
/// Remove both scene coordinates and user claims so a closed document cannot
/// be rediscovered by a later stage-path lookup.
fn forget_backed_document_on_closed(
    trigger: On<DocumentClosed>,
    mut backed: ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    twins: Res<lunco_assets_core::twin_source::TwinRoots>,
) {
    let doc = trigger.event().doc;
    let coords = backed.coords_of(doc);
    if let Some(name) = backed.forget_document(doc) {
        if let Err(error) = twins.unregister_authority(&name) {
            warn!("[usd] could not unregister closed preview Twin `{name}`: {error}");
        }
    } else if let Some((name, rel)) = coords {
        if let Err(error) = twins.clear_overlay(&name, &rel) {
            warn!("[usd] could not clear closed document overlay: {error}");
        }
    }
}

impl Plugin for UsdCommandsPlugin {
    fn build(&self, app: &mut App) {
        // Twin authority registration belongs to the asset boundary and is
        // shared by lunica and luncosim. Install it here only for minimal USD
        // hosts/tests that do not compose the normal asset-source root.
        if !app.is_plugin_added::<lunco_assets_runtime::TwinRootsPlugin>() {
            app.add_plugins(lunco_assets_runtime::TwinRootsPlugin);
        }
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdEditSessions>();
        app.init_resource::<UsdFileOpenRoute>();
        app.init_resource::<ActiveCommandId>()
            .init_resource::<CommandResults>();
        authoring_preparation::install(app);
        // Self-register with the workbench's plugin-driven document
        // kind registry. `init_resource` defends against the case where
        // the workbench plugin hasn't been added yet — we still own
        // our entry, the workbench picks it up when it boots.
        app.init_resource::<DocumentKindRegistry>();
        app.world_mut()
            .resource_mut::<DocumentKindRegistry>()
            .register(
                DocumentKindId::new(USD_DOCUMENT_KIND),
                DocumentKindMeta {
                    display_name: "USD Stage".into(),
                    extensions: vec!["usda", "usdc", "usd"],
                    can_create_new: true,
                    default_filename: Some("NewStage.usda"),
                    uri_scheme: Some("usd"),
                    manifest_section: Some("usd"),
                },
            );

        // Document *open/load* pipeline (domain-layer, so it works in
        // headless / sandbox bins that don't add `UsdUiPlugin`). Reads
        // run on the `AsyncComputeTaskPool` through `lunco-storage` and
        // land in the registry via `drain_pending_usd_file_loads`. The
        // UI's `browser_dispatch` only translates browser-panel clicks
        // into calls on this pipeline.
        app.init_resource::<PendingUsdLoads>();
        app.add_observer(on_browser_usd_file);
        app.init_scene_resource::<PendingUsdDiscards>();
        app.add_systems(lunco_core::SceneTeardown, retire_usd_discards_for_scene);
        app.add_systems(
            Update,
            (drain_pending_usd_file_loads, drain_pending_usd_discards),
        );
        camera_prim::register(app);
        write_layer::install(app);
        app.register_deferred_command::<ApplyUsdOp>()
            .register_deferred_command::<ApplyUsdOps>()
            .register_deferred_command::<AttachComponent>()
            .register_deferred_command::<DetachComponent>()
            .register_deferred_command::<AttachProgram>()
            .register_deferred_command::<SetDomeLight>()
            .register_deferred_command::<ApplyUsdTransientOps>()
            .register_deferred_command::<CreateUsdProposal>()
            .register_deferred_command::<ReviewUsdProposal>()
            .register_deferred_command::<CommitUsdProposal>()
            .register_deferred_command::<DiscardDocument>();

        app.add_systems(Update, lunco_doc_bevy::drain_document_events::<UsdDocument>);
        app.add_systems(Last, warm_authoring_stages);
        app.add_observer(sync_workspace_on_doc_opened);
        app.add_observer(sync_workspace_on_doc_changed);
        app.add_observer(sync_workspace_on_doc_saved);
        app.add_observer(retire_usd_discard_on_save);
        app.add_observer(sync_workspace_on_doc_closed);
        app.add_observer(clear_usd_edit_session_on_document_closed);
        // A3 auto-bridge: when the journal appears, hand it to the registry
        // once (reactive — `resource_added`, not per-frame). Headless builds
        // without a journal never run it.
        app.add_systems(
            Update,
            wire_usd_journal_handle.run_if(resource_added::<lunco_doc_bevy::JournalResource>),
        );
        // Document projection claims are part of the document lifecycle. The
        // scene runtime consumes the same resource when it mounts a Twin.
        app.init_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
        app.add_observer(claim_user_document_on_opened);
        app.add_observer(forget_backed_document_on_closed);
        register_all_commands(app);
    }
}

register_commands!(
    on_apply_usd_op,
    on_apply_usd_ops,
    on_apply_usd_transient_ops,
    on_create_usd_proposal,
    on_review_usd_proposal,
    on_commit_usd_proposal,
    // The USD half of the generic `UndoDocument`/`RedoDocument` verbs. Registering the
    // observers here (not in the editor) is what lets a headless binary undo.
    on_undo_usd_document,
    on_redo_usd_document,
    on_fork_usd_document,
    on_close_usd_document,
    on_discard_usd_document,
    on_attach_component,
    on_detach_component,
    on_attach_program,
    on_set_dome_light,
    on_new_document,
    on_open_file_for_usd,
    on_open_usd_source_document,
    on_restore_usd_document,
    on_save_document,
    on_save_as_document,
);

// ─────────────────────────────────────────────────────────────────────
// USD document open/load pipeline (domain layer)
//
// Moved here from `ui/browser_dispatch.rs`: file I/O and the `OpenFile`
// document observer are document-lifecycle concerns, not UI. Living in
// `UsdCommandsPlugin` means HTTP API / MCP / `Open`-URI dispatch register USD
// documents even in headless bins that never add `UsdUiPlugin`. The UI's
// `browser_dispatch` keeps only the browser-panel `BrowserAction` → `OpenFile`
// translation.
// ─────────────────────────────────────────────────────────────────────

/// Pending file read and USD parse kicked off by [`spawn_usd_load`]. Polled by
/// [`drain_pending_usd_file_loads`] until the immutable preparation is ready;
/// only identity and lifecycle state are committed on the owner thread.
#[derive(PartialEq, Eq)]
enum UsdLoadRequest {
    File {
        path: PathBuf,
        admission: FileDocumentAdmission,
    },
    Browser {
        request: Entity,
    },
}

enum PreparedUsdLoad {
    File(ResolvedFileDocument, PreparedUsdSource),
    Browser {
        id: DocumentId,
        document: UsdDocument,
    },
}

struct PendingUsdLoad {
    request: UsdLoadRequest,
    task: Task<Result<PreparedUsdLoad, String>>,
    /// The commands awaiting this open's terminal result.
    commands: Vec<u64>,
}

#[derive(Resource, Default)]
pub(crate) struct PendingUsdLoads {
    tasks: Vec<PendingUsdLoad>,
}

/// A confirmed file reset whose source is being read off the ECS thread.
struct PendingUsdDiscard {
    lease: authoring_preparation::DocumentLease,
    path: PathBuf,
    task: Task<Result<PreparedUsdSource, String>>,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
}

#[derive(Resource, Default)]
struct PendingUsdDiscards {
    tasks: Vec<PendingUsdDiscard>,
}

impl lunco_core::SceneResource for PendingUsdDiscards {
    fn clear_scene(&mut self) {
        self.tasks.retain(|discard| !discard.lease.is_scene_owned());
    }
}

fn retire_pending_usd_discards(world: &mut World, doc: Option<DocumentId>) {
    let pending = std::mem::take(&mut world.resource_mut::<PendingUsdDiscards>().tasks);
    let mut retained = Vec::new();
    for discard in pending {
        let retire = doc.map_or_else(
            || discard.lease.is_scene_owned(),
            |doc| discard.lease.document() == doc,
        );
        if !retire {
            retained.push(discard);
        } else {
            let error = format!(
                "USD discard for {} cancelled because its source lease ended",
                discard.lease.document()
            );
            warn!("[DiscardUsd] {error}");
            finish_command_result(
                world,
                discard.command_id,
                discard.correlation_id,
                Err(error),
                ApiErrorCode::CommandRejected,
            );
        }
    }
    world.resource_mut::<PendingUsdDiscards>().tasks = retained;
}

fn retire_usd_discards_for_scene(world: &mut World) {
    retire_pending_usd_discards(world, None);
}

fn retire_usd_discard_on_save(trigger: On<lunco_doc_bevy::DocumentSaved>, mut commands: Commands) {
    let doc = trigger.event().doc;
    commands.queue(move |world: &mut World| retire_pending_usd_discards(world, Some(doc)));
}

/// Decode the USD address and pass it to the host's single open route.
#[on_command(OpenFile)]
fn on_open_file_for_usd(
    trigger: On<OpenFile>,
    mut commands: Commands,
    workspace: Option<Res<WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    route: Res<UsdFileOpenRoute>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
) {
    let path = &trigger.event().path;
    let file = |path| {
        let replication = lunco_core_session::current_replication_owner(
            connection.as_deref(),
            replica.as_deref(),
        );
        UsdOpenFileSource::File {
            path,
            admission: FileDocumentAdmission::capture(
                workspace.as_deref().map(|workspace| &workspace.0),
                replication.as_ref(),
            ),
        }
    };
    let source = match lunco_storage::file_uri_to_path(path) {
        Ok(Some(path)) if is_usd_path(&path.to_string_lossy()) => file(path),
        Ok(None) if is_usd_path(path) => {
            if lunco_assets_core::has_scheme(path) {
                UsdOpenFileSource::Asset(path.clone())
            } else {
                file(PathBuf::from(path))
            }
        }
        Ok(_) => return,
        Err(error) => {
            // Not an address of any kind, so no other domain opens it either.
            bevy::log::warn!("[UsdOpenFile] {error}");
            if let Some(id) = active.get() {
                results.record(id, Err(error.to_string()));
            }
            return;
        }
    };
    let open = route.0;
    let command = active.get();
    if let Some(id) = command {
        results.insert(id, lunco_core::CommandOutcome::Pending);
    }
    commands.queue(move |world: &mut World| open(world, source, command));
}

#[on_command(RestoreUsdDocument)]
fn on_restore_usd_document(
    trigger: On<RestoreUsdDocument>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    workspace: Option<ResMut<WorkspaceResource>>,
) -> Result<Ack, String> {
    let RestoreUsdDocument {
        doc,
        source,
        origin,
        owner,
        dirty,
    } = trigger.event().clone();
    let origin = origin.into_origin();
    if let lunco_doc::DocumentOrigin::File { path, .. } = &origin
        && let Some(open) = registry.doc_for_file(path)
        && open != doc
    {
        return Err(format!(
            "{} is already open as document {open}; its saved edits stay in the session file",
            path.display()
        ));
    }
    if registry.contains(doc) {
        if let lunco_doc::DocumentOrigin::File { path, writable } = &origin {
            match registry
                .open_file_with_writable(path.clone(), source, *writable)
                .1
            {
                OpenOutcome::KeptDirty => {
                    return Ok(Ack::with_data(
                        OpId::new(),
                        lunco_api_core::api_value!({ "doc_id": doc.raw(), "kept": true }),
                    ));
                }
                OpenOutcome::KeptUnparsable => {
                    return Err(format!(
                        "the saved source of {} is not valid USD; document {doc} is unchanged",
                        path.display()
                    ));
                }
                OpenOutcome::Allocated | OpenOutcome::Refreshed => {}
            }
        }
    } else {
        registry
            .install_prebuilt(doc, UsdDocument::with_origin(doc, source, origin.clone()))
            .map_err(|error| format!("Failed to restore document {doc}: {error}"))?;
        registry.watch_files(doc, []);
    }
    if dirty && let Some(host) = registry.host_mut(doc) {
        host.document_mut().mark_restored_dirty();
        registry.mark_changed(doc);
    }
    if let Some(mut workspace) = workspace {
        workspace.add_document(lunco_workspace::DocumentEntry {
            id: doc,
            kind: DocumentKindId::new(USD_DOCUMENT_KIND),
            title: origin.display_name(),
            origin,
            runtime_context: owner.into_owner(),
            dirty,
        });
    }
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "doc_id": doc.raw() }),
    ))
}

/// Resolve through the shared asset owner on a worker, then use the document
/// owner's single file-preparation and lifecycle path.
#[on_command(OpenUsdSourceDocument)]
fn on_open_usd_source_document(
    trigger: On<OpenUsdSourceDocument>,
    resolver: Res<lunco_assets_core::SchemeRegistry>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    workspace: Option<Res<WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut pending: ResMut<PendingUsdLoads>,
    command: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
) {
    let queued =
        (|| -> Result<(), String> {
            let source = trigger.event().source.clone();
            if !is_usd_path(&source) {
                return Err("Choose an exact USD source".into());
            }
            let load_address = if lunco_assets_core::parse_twin_uri(&source).is_some() {
                lunco_assets_core::asset_path::anchor_of(
                    &lunco_assets_core::asset_path::load_source_uri(&source, roots.as_deref())
                        .map_err(|error| error.to_string())?,
                )
            } else {
                source.clone()
            };
            let key = PathBuf::from(&source);
            if pending.tasks.iter().any(
                |load| matches!(&load.request, UsdLoadRequest::File { path, .. } if path == &key),
            ) {
                return Err("This USD source is already opening".into());
            }
            let replication = lunco_core_session::current_replication_owner(
                connection.as_deref(),
                replica.as_deref(),
            );
            let admission = FileDocumentAdmission::capture(
                workspace.as_deref().map(|workspace| &workspace.0),
                replication.as_ref(),
            );
            let resolver = resolver.clone();
            let task_admission = admission.clone();
            let task = AsyncComputeTaskPool::get().spawn(async move {
                let path = if lunco_assets_core::has_scheme(&load_address) {
                    resolver
                        .local_path(&load_address)
                        .map_err(|error| error.to_string())?
                        .ok_or_else(|| format!("USD source has no editable local file: {source}"))?
                } else {
                    PathBuf::from(source)
                };
                prepare_usd_file(task_admission, path).await
            });
            pending.tasks.push(PendingUsdLoad {
                request: UsdLoadRequest::File {
                    path: key,
                    admission,
                },
                task,
                commands: command.get().into_iter().collect(),
            });
            if let Some(id) = command.get() {
                results.insert(id, lunco_core::CommandOutcome::Pending);
            }
            Ok(())
        })();
    if let Err(error) = queued {
        warn!("[UsdOpenSource] {error}");
        if let Some(id) = command.get() {
            results.record(id, Err(error));
        }
    }
}

/// Read and parse an admitted USD file on a worker.
async fn prepare_usd_file(
    admission: FileDocumentAdmission,
    path: PathBuf,
) -> Result<PreparedUsdLoad, String> {
    let (resolved, bytes) = admission.read(&path).await?;
    Ok(PreparedUsdLoad::File(
        resolved,
        PreparedUsdSource::from_bytes(bytes)?,
    ))
}

/// Spawn the async file-read for `abs_path` and queue the result in
/// [`PendingUsdLoads`]. Callers should have already established that the
/// path looks like a USD file and capture its admission before dispatch.
/// Browser actions reach this pipeline through the [`OpenFile`] observer.
///
/// `command` receives the document id or the failure when the load finishes.
pub fn spawn_usd_load(
    world: &mut World,
    abs_path: PathBuf,
    admission: FileDocumentAdmission,
    command: Option<u64>,
) {
    if let Some(load) = world
        .resource_mut::<PendingUsdLoads>()
        .tasks
        .iter_mut()
        .find(|load| matches!(&load.request, UsdLoadRequest::File { path, admission: captured } if path == &abs_path && captured == &admission))
    {
        load.commands.extend(command);
        return;
    }
    let pool = AsyncComputeTaskPool::get();
    let path_for_task = abs_path.clone();
    let task = pool.spawn(prepare_usd_file(admission.clone(), path_for_task));
    world
        .resource_mut::<PendingUsdLoads>()
        .tasks
        .push(PendingUsdLoad {
            request: UsdLoadRequest::File {
                path: abs_path,
                admission,
            },
            task,
            commands: command.into_iter().collect(),
        });
}

/// Decode and prepare an exact browser payload without assigning a filesystem identity.
fn prepare_browser_usd_document(
    id: DocumentId,
    display_name: String,
    bytes: &[u8],
) -> Result<UsdDocument, String> {
    let prepared = PreparedUsdSource::from_bytes(bytes.to_vec())
        .map_err(|error| format!("browser file `{display_name}`: {error}"))?;
    Ok(
        <UsdDocument as lunco_doc::PreparedFileBacked>::with_prepared_origin(
            id,
            prepared,
            lunco_doc::PathlessOrigin::untitled(display_name).into(),
        ),
    )
}

fn on_browser_usd_file(
    trigger: On<lunco_workbench_file_dialog::PickResolved>,
    requests: Query<&lunco_workbench_file_dialog::PickInFlight>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    mut pending: ResMut<PendingUsdLoads>,
) {
    use lunco_workbench_file_dialog::{PickFollowUp, PickedPath};
    let event = trigger.event();
    let Ok(request) = requests.get(event.request) else {
        return;
    };
    if !matches!(event.follow_up, PickFollowUp::OpenFile)
        || !matches!(request.follow_up, PickFollowUp::OpenFile)
    {
        return;
    }
    let PickedPath::BrowserFile {
        display_name,
        bytes,
    } = &event.result
    else {
        return;
    };
    if !is_usd_path(display_name) {
        return;
    }
    let identity = UsdLoadRequest::Browser {
        request: event.request,
    };
    if pending.tasks.iter().any(|load| load.request == identity) {
        return;
    }
    let id = registry.reserve_id();
    let display_name = display_name.clone();
    let bytes = bytes.clone();
    let task = AsyncComputeTaskPool::get().spawn(async move {
        std::panic::catch_unwind(|| prepare_browser_usd_document(id, display_name, &bytes))
            .unwrap_or_else(|_| Err("browser USD source preparation panicked".to_owned()))
            .map(|document| PreparedUsdLoad::Browser { id, document })
    });
    pending.tasks.push(PendingUsdLoad {
        request: identity,
        task,
        commands: Vec::new(),
    });
}

/// Publish the terminal failure of a requested USD open.
pub fn record_usd_open_error(
    world: &mut World,
    commands: impl IntoIterator<Item = u64>,
    error: String,
) {
    let mut results = world.resource_mut::<CommandResults>();
    for id in commands {
        results.record(id, Err(error.clone()));
    }
}

/// Publish the document a requested USD open ended in.
pub fn record_usd_opened(
    world: &mut World,
    commands: impl IntoIterator<Item = u64>,
    doc: DocumentId,
) {
    let mut results = world.resource_mut::<CommandResults>();
    for id in commands {
        results.record(id, Ok(document_ack(doc)));
    }
}

fn document_ack(doc: DocumentId) -> Ack {
    Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "doc_id": doc.raw() }),
    )
}

/// Poll outstanding [`PendingUsdLoads`] and finish the open once each
/// file's bytes are in hand. Skips and warns on read errors — continuing
/// leaves no half-loaded document behind.
pub(crate) fn drain_pending_usd_file_loads(world: &mut World) {
    if world.resource::<PendingUsdLoads>().tasks.is_empty() {
        return;
    }

    let taken = std::mem::take(&mut world.resource_mut::<PendingUsdLoads>().tasks);
    let mut still_pending: Vec<PendingUsdLoad> = Vec::new();

    for mut load in taken {
        match block_on(future::poll_once(&mut load.task)) {
            None => still_pending.push(load),
            Some(Err(err)) => {
                bevy::log::warn!("[UsdOpenFile] {}", err);
                record_usd_open_error(world, load.commands, err.clone());
                if matches!(load.request, UsdLoadRequest::Browser { .. }) {
                    world.trigger(lunco_core::RuntimeError {
                        name: "usd-browser-open-failed".to_owned(),
                        message: err,
                    });
                }
            }
            Some(Ok(PreparedUsdLoad::File(resolved, prepared))) => {
                let replication = lunco_core_session::current_replication_owner_in(world);
                let workspace = world.get_resource::<WorkspaceResource>();
                if !resolved.runtime.is_current(
                    workspace.map(|workspace| &workspace.0),
                    replication.as_ref(),
                ) {
                    let error = format!(
                        "{} belongs to a retired runtime owner",
                        resolved.path.display()
                    );
                    bevy::log::warn!("[UsdOpenFile] {error}");
                    record_usd_open_error(world, load.commands, error);
                    continue;
                }
                let registry = world.resource::<DocumentRegistry<UsdDocument>>();
                if let Some(doc) = registry.doc_for_file(&resolved.path)
                    && registry
                        .host(doc)
                        .is_some_and(|host| host.document().is_dirty())
                    && workspace.is_some_and(|workspace| {
                        workspace.document(doc).is_none_or(|entry| {
                            !entry
                                .runtime_context
                                .admits_unsaved_rebind(&resolved.runtime)
                        })
                    })
                {
                    let error = format!(
                        "refusing to rebind dirty document {doc} to a different runtime owner"
                    );
                    bevy::log::warn!("[UsdOpenFile] {error}");
                    record_usd_open_error(world, load.commands, error);
                    continue;
                }
                // Idempotent re-open: the registry owns one document per file and
                // decides whether the freshly parsed source can replace its base.
                let (doc, outcome) = world
                    .resource_mut::<DocumentRegistry<UsdDocument>>()
                    .open_prepared_file(resolved.path.clone(), prepared, true);
                if outcome != OpenOutcome::KeptUnparsable {
                    register_usd_document_runtime(world, doc, resolved.runtime);
                }
                claim_user_document_if_projected(world, doc);
                // A re-open that couldn't take the disk bytes is not an error,
                // but it is a surprise the user should see. Keep the warning
                // in the domain log and publish the typed outcome for a UI
                // adapter to present through its own status surface.
                match outcome {
                    OpenOutcome::KeptDirty => {
                        bevy::log::warn!(
                            "[UsdOpenFile] {} has unsaved edits — keeping them; disk NOT reloaded ({doc})",
                            resolved.path.display()
                        );
                    }
                    OpenOutcome::KeptUnparsable => {
                        bevy::log::warn!(
                            "[UsdOpenFile] {} does not parse as USDA — keeping the open document ({doc})",
                            resolved.path.display()
                        );
                    }
                    OpenOutcome::Refreshed => {
                        bevy::log::info!(
                            "[UsdOpenFile] {} already open — refreshed from disk ({doc})",
                            resolved.path.display()
                        );
                    }
                    OpenOutcome::Allocated => {}
                }
                world.trigger(UsdDocumentReady { doc, outcome });
                record_usd_opened(world, load.commands, doc);
            }
            Some(Ok(PreparedUsdLoad::Browser { id, document })) => {
                if let Err(error) = world
                    .resource_mut::<DocumentRegistry<UsdDocument>>()
                    .install_prebuilt(id, document)
                {
                    bevy::log::warn!("[UsdBrowserOpen] {error}");
                    world.trigger(lunco_core::RuntimeError {
                        name: "usd-browser-open-failed".to_owned(),
                        message: error.to_string(),
                    });
                    continue;
                }
                register_usd_document_runtime(world, id, DocumentRuntimeOwner::Application);
                claim_user_document_if_projected(world, id);
                world.trigger(UsdDocumentReady {
                    doc: id,
                    outcome: OpenOutcome::Allocated,
                });
            }
        }
    }

    world.resource_mut::<PendingUsdLoads>().tasks = still_pending;
}

// ─────────────────────────────────────────────────────────────────────
// Fork / close / discard — document lifecycle
// ─────────────────────────────────────────────────────────────────────

/// Fork a USD document through the registry's typed document snapshot seam.
///
/// The returned document is untitled and has an independent id, cache, undo
/// host, and recorder. Lifecycle observers publish the opened/changed events
/// after the command returns, so the normal workspace and journal consumers
/// see the fork without a second editor registry.
#[on_command(ForkDocument)]
fn on_fork_usd_document(
    trigger: On<ForkDocument>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    workspace: Option<ResMut<WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
) -> Result<Ack, String> {
    let command = trigger.event();
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let runtime = match workspace.as_deref() {
        Some(workspace) => workspace
            .document(command.source_doc_id)
            .map(|entry| entry.runtime_context.clone())
            .ok_or_else(|| {
                format!(
                    "source document {} has no admitted runtime owner",
                    command.source_doc_id
                )
            })?,
        None => DocumentRuntimeOwner::Application,
    };
    if !runtime.is_current(
        workspace.as_deref().map(|workspace| &workspace.0),
        replication.as_ref(),
    ) {
        return Err("the source document's runtime owner is retired".to_owned());
    }
    let doc = registry
        .fork(command.source_doc_id, command.name.clone())
        .map_err(|reject| reject.to_string())?;
    let generation = registry
        .host(doc)
        .map(|host| host.generation())
        .ok_or_else(|| format!("forked document {doc} was not installed"))?;
    if let Some(mut workspace) = workspace {
        let host = registry
            .host(doc)
            .ok_or_else(|| format!("forked document {doc} is unavailable"))?;
        let origin = host.document().origin().clone();
        workspace.add_document(lunco_workspace::DocumentEntry {
            id: doc,
            kind: DocumentKindId::new(USD_DOCUMENT_KIND),
            title: origin.display_name(),
            origin,
            runtime_context: runtime,
            dirty: host.document().is_dirty(),
        });
    }
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "source_doc_id": command.source_doc_id.raw(),
            "doc_id": doc.raw(),
            "name": command.name.clone(),
            "generation": generation,
            "target_layer": LayerId::root().as_str(),
            "diagnostics": [],
        }),
    ))
}

/// Close a USD document owned by this registry. Foreign document ids are a
/// no-op by the shared generic-command ownership contract.
#[on_command(CloseDocument)]
fn on_close_usd_document(
    trigger: On<CloseDocument>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
) {
    let doc = trigger.event().doc_id;
    if registry.remove(doc).is_some() {
        bevy::log::info!("[CloseUsd] closed {doc}");
    }
}

/// Begin an explicit discard/revert operation. File bytes are read through
/// the storage abstraction on the async task pool; the registry reset and its
/// history invalidation happen only after the read succeeds on the ECS owner.
#[on_command(DiscardDocument)]
fn on_discard_usd_document(
    trigger: On<DiscardDocument>,
    mut commands: Commands,
    active_id: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let doc = trigger.event().doc_id;
    let command_id = active_id.get();
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let outcome = {
            let origin = world
                .resource::<DocumentRegistry<UsdDocument>>()
                .host(doc)
                .map(|host| host.document().origin().clone());
            let Some(origin) = origin else {
                finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Err(format!("unknown USD document {doc}")),
                    ApiErrorCode::CommandRejected,
                );
                return;
            };
            match origin {
                DocumentOrigin::Untitled { .. } => {
                    let generation = world
                        .resource::<DocumentRegistry<UsdDocument>>()
                        .host(doc)
                        .map(|host| host.generation())
                        .unwrap_or_default();
                    world.resource_mut::<UsdEditSessions>().remove_document(doc);
                    world
                        .resource_mut::<DocumentRegistry<UsdDocument>>()
                        .remove(doc);
                    Ok(Ack::with_data(
                        OpId::new(),
                        lunco_api_core::api_value!({
                            "doc_id": doc.raw(),
                            "action": "closed",
                            "generation": generation,
                            "diagnostics": [],
                        }),
                    ))
                }
                DocumentOrigin::Bundled { .. } => Err(format!(
                    "USD document {doc} is bundled and cannot be discarded"
                )),
                DocumentOrigin::File {
                    writable: false, ..
                } => Err(format!(
                    "USD document {doc} is read-only and cannot be discarded"
                )),
                DocumentOrigin::File {
                    path,
                    writable: true,
                } => {
                    if world
                        .resource::<PendingUsdDiscards>()
                        .tasks
                        .iter()
                        .any(|pending| pending.lease.document() == doc)
                    {
                        Err(format!(
                            "USD document {doc} already has a discard in progress"
                        ))
                    } else {
                        // Discard is an explicit authored-state reset. Invalidate
                        // review plans at admission so none can commit while the
                        // asynchronous source read is in flight.
                        world.resource_mut::<UsdEditSessions>().remove_document(doc);
                        let lease = match authoring_preparation::DocumentLease::capture(world, doc)
                        {
                            Ok(lease) => lease,
                            Err(error) => {
                                warn!("[DiscardUsd] {error}");
                                finish_command_result(
                                    world,
                                    command_id,
                                    correlation_id,
                                    Err(error),
                                    ApiErrorCode::CommandRejected,
                                );
                                return;
                            }
                        };
                        let task_path = path.clone();
                        let task = AsyncComputeTaskPool::get().spawn(async move {
                            let storage = lunco_storage::FileStorage::new();
                            let handle = lunco_storage::StorageHandle::File(task_path.clone());
                            match storage.read(&handle).await {
                                Ok(bytes) => PreparedUsdSource::from_bytes(bytes),
                                Err(error) => Err(format!(
                                    "failed to read {}: {error:?}",
                                    task_path.display()
                                )),
                            }
                        });
                        world
                            .resource_mut::<PendingUsdDiscards>()
                            .tasks
                            .push(PendingUsdDiscard {
                                lease,
                                path,
                                task,
                                command_id,
                                correlation_id,
                            });
                        return;
                    }
                }
            }
        };
        finish_command_result(
            world,
            command_id,
            correlation_id,
            outcome,
            ApiErrorCode::CommandRejected,
        );
    });
}

/// Poll explicit discard reads and commit only against the same resident file
/// document and runtime lease that requested them. Source edits, stage changes,
/// closure and Save-As rebinding reject and retire the pending read.
fn drain_pending_usd_discards(world: &mut World) {
    if world.resource::<PendingUsdDiscards>().tasks.is_empty() {
        return;
    }
    let pending = std::mem::take(&mut world.resource_mut::<PendingUsdDiscards>().tasks);
    let mut still_pending = Vec::new();
    for mut discard in pending {
        if !discard.lease.is_current(world) {
            let error = format!(
                "USD document {} changed its source or runtime lease while discard was reading",
                discard.lease.document()
            );
            warn!("[DiscardUsd] {error}");
            finish_command_result(
                world,
                discard.command_id,
                discard.correlation_id,
                Err(error),
                ApiErrorCode::CommandRejected,
            );
            continue;
        }
        let result = match block_on(future::poll_once(&mut discard.task)) {
            None => {
                still_pending.push(discard);
                continue;
            }
            Some(result) => result,
        };
        let outcome = match result {
            Err(error) => Err(error),
            Ok(source) => {
                let current_path = world
                    .resource::<DocumentRegistry<UsdDocument>>()
                    .host(discard.lease.document())
                    .and_then(|host| host.document().origin().canonical_path())
                    .map(Path::to_path_buf);
                if current_path.as_deref() != Some(discard.path.as_path()) {
                    Err(format!(
                        "USD document {} changed identity while discard was reading",
                        discard.lease.document()
                    ))
                } else {
                    let (doc, outcome) = world
                        .resource_mut::<DocumentRegistry<UsdDocument>>()
                        .reset_prepared_file(discard.path.clone(), source);
                    if doc != discard.lease.document() {
                        Err(format!(
                            "discard source resolved to document {doc}, expected {}",
                            discard.lease.document()
                        ))
                    } else {
                        match outcome {
                            lunco_doc::OpenOutcome::Refreshed => {
                                world.resource_mut::<UsdEditSessions>().remove_document(doc);
                                claim_user_document_if_projected(world, doc);
                                let generation = world
                                    .resource::<DocumentRegistry<UsdDocument>>()
                                    .host(doc)
                                    .map(|host| host.generation())
                                    .unwrap_or_default();
                                Ok(Ack::with_data(
                                    OpId::new(),
                                    lunco_api_core::api_value!({
                                        "doc_id": doc.raw(),
                                        "action": "discarded",
                                        "generation": generation,
                                        "target_layer": LayerId::root().as_str(),
                                        "diagnostics": [],
                                    }),
                                ))
                            }
                            lunco_doc::OpenOutcome::KeptUnparsable => Err(format!(
                                "discard source for {} is not valid USDA",
                                discard.lease.document()
                            )),
                            other => Err(format!(
                                "discard of {} did not reset the resident file ({other:?})",
                                discard.lease.document()
                            )),
                        }
                    }
                }
            }
        };
        finish_command_result(
            world,
            discard.command_id,
            discard.correlation_id,
            outcome,
            ApiErrorCode::CommandRejected,
        );
    }
    world.resource_mut::<PendingUsdDiscards>().tasks = still_pending;
}

// ─────────────────────────────────────────────────────────────────────
// NewDocument — File→New "USD Stage"
// ─────────────────────────────────────────────────────────────────────

#[on_command(NewDocument)]
fn on_new_document(
    trigger: On<NewDocument>,
    mut commands: Commands,
    workspace: Option<Res<WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
) {
    if trigger.event().kind != USD_DOCUMENT_KIND {
        return;
    }
    let command = active.get();
    if let Some(id) = command {
        results.insert(id, lunco_core::CommandOutcome::Pending);
    }
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let runtime = workspace
        .as_deref()
        .map_or(DocumentRuntimeOwner::Application, |workspace| {
            workspace.new_document_runtime_owner(replication.as_ref())
        });
    commands.queue(move |world: &mut World| {
        let current_replication = lunco_core_session::current_replication_owner_in(world);
        if !runtime.is_current(
            world
                .get_resource::<WorkspaceResource>()
                .map(|workspace| &workspace.0),
            current_replication.as_ref(),
        ) {
            let error = "document creation owner retired before allocation".to_owned();
            bevy::log::warn!("[NewUsd] {error}");
            record_usd_open_error(world, command, error);
            return;
        }
        let doc_id = {
            let mut registry = world.resource_mut::<DocumentRegistry<UsdDocument>>();
            let next = registry.ids().count() + 1;
            registry.allocate(
                DEFAULT_USDA_SCAFFOLD.to_string(),
                lunco_doc::PathlessOrigin::untitled(format!("UntitledStage-{}.usda", next)),
            )
        };
        register_usd_document_runtime(world, doc_id, runtime);
        claim_user_document_if_projected(world, doc_id);
        world.trigger(UsdDocumentReady {
            doc: doc_id,
            outcome: OpenOutcome::Allocated,
        });
        record_usd_opened(world, command, doc_id);
        bevy::log::info!("[NewUsd] created untitled USD stage as {}", doc_id);
    });
}

/// Minimal valid `.usda` source for File→New. One empty `World` Xform
/// — enough that the parser is happy and the user has somewhere to
/// add prims.
const DEFAULT_USDA_SCAFFOLD: &str = "#usda 1.0\n(\n    defaultPrim = \"World\"\n    upAxis = \"Y\"\n    metersPerUnit = 1.0\n)\n\ndef Xform \"World\"\n{\n}\n";

// ─────────────────────────────────────────────────────────────────────
// SaveDocument — gated on registry membership
// ─────────────────────────────────────────────────────────────────────

/// Persisted USD references must never capture a private asset-cache lease.
/// Native OpenUSD visits asset attributes, dictionaries, clips and composition arcs.
fn validate_saved_source_references(
    document: &UsdDocument,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<(), String> {
    let references = lunco_usd_compose::layer_dependency_paths(document.data())
        .map_err(|error| error.to_string())?;
    validate_portable_references(&references, roots)
}

/// Refuse asset references that name a temporary Twin mount.
fn validate_portable_references(
    references: &[String],
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<(), String> {
    for reference in references {
        let Some((identity, _)) = lunco_assets_core::parse_twin_uri(reference) else {
            continue;
        };
        let Some(roots) = roots else {
            return Err(
                "Saving Twin asset references requires the source identity registry".into(),
            );
        };
        match roots.logical_identity_for_authority(identity) {
            Ok(logical) => {
                return Err(format!(
                    "An authored asset reference uses a temporary Twin mount. Use stable source identity `{logical}` or a document-relative reference before saving."
                ));
            }
            Err(lunco_assets_core::TwinRootsError::UnknownAuthority(_)) => {
                if roots
                    .stable_source_text(reference)
                    .map_err(|error| error.to_string())?
                    != *reference
                {
                    return Err("An authored asset reference contains an unresolved temporary Twin mount. Use its stable source identity or a document-relative reference before saving.".into());
                }
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// Publish the exact saved base bytes at the document's existing asset identity.
/// Native runtime/view inputs retain their separate projection lease.
fn publish_saved_twin_source(
    doc: DocumentId,
    path: &std::path::Path,
    bytes: Vec<u8>,
    backed: Option<&lunco_usd_bevy_twin::DocBackedTwinScenes>,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<(), String> {
    let Some((name, relative)) = backed.and_then(|backed| backed.coords_of(doc)) else {
        // A file with no projection lease has no in-memory source to update.
        return Ok(());
    };
    let roots = roots.ok_or_else(|| "USD source publication requires TwinRoots".to_owned())?;
    let root = roots
        .root_for(&name)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "USD source mount retired before save publication".to_owned())?;
    if root.join(&relative) != path {
        // Save-As to a different file does not overwrite the original asset.
        return Ok(());
    }
    roots
        .set_overlay(&name, &relative, std::sync::Arc::new(bytes))
        .map_err(|error| format!("publish saved USD source: {error}"))
}

#[on_command(SaveDocument)]
fn on_save_document(
    trigger: On<SaveDocument>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    mut commands: Commands,
) {
    let doc_id = trigger.event().doc_id;
    if registry.host(doc_id).is_none() {
        return;
    }
    let command_id = active.get();
    if let Some(id) = command_id {
        results.insert(id, lunco_core::CommandOutcome::Pending);
    }
    commands.queue(move |world: &mut World| {
        let result = (|| -> Result<Ack, String> {
            let host = world.resource::<DocumentRegistry<UsdDocument>>().host(doc_id)
                .ok_or_else(|| format!("USD document {doc_id} closed before save"))?;
            let doc = host.document();
            let path = match doc.origin() {
                DocumentOrigin::File { path, writable: true } => path.clone(),
                DocumentOrigin::File { writable: false, .. } | DocumentOrigin::Bundled { .. } =>
                    return Err(format!("USD document {doc_id} is read-only")),
                DocumentOrigin::Untitled { .. } => return Err(format!("USD document {doc_id} requires Save-As")),
            };
            let bytes = doc.export_bytes(path.extension().and_then(|ext| ext.to_str()).unwrap_or(""))
                .map_err(|error| error.to_string())?;
            validate_saved_source_references(doc, world.get_resource::<lunco_assets_core::TwinRoots>())?;
            let storage = lunco_storage::FileStorage::new();
            storage.write_sync(&lunco_storage::StorageHandle::File(path.clone()), &bytes)
                .map_err(|error| format!("write USD {}: {error}", path.display()))?;
            publish_saved_twin_source(
                doc_id,
                &path,
                bytes,
                world.get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>(),
                world.get_resource::<lunco_assets_core::TwinRoots>(),
            )?;
            let mut registry = world.resource_mut::<DocumentRegistry<UsdDocument>>();
            registry.host_mut(doc_id).expect("save retains the document owner").document_mut().mark_saved();
            registry.note_saved(doc_id);
            drop(registry);
            world.trigger(lunco_doc_bevy::DocumentSaved::local(doc_id));
            Ok(Ack::with_data(OpId::new(), lunco_api_core::api_value!({ "doc_id": doc_id.raw(), "path": path.display().to_string() })))
        })();
        if let Err(error) = &result { warn!("[SaveUsd] {error}"); }
        if let Some(id) = command_id { world.resource_mut::<CommandResults>().record(id, result); }
    });
}

/// Persist a USD document to a new path and rebind its canonical origin.
///
/// Untitled stages are real documents, so Save-As is the promotion edge that
/// makes their edits visible to the ordinary file/Twin workflow. The domain
/// owns the bytes and origin update; a UI adapter supplies a path when a
/// dialog is needed.
#[on_command(SaveAsDocument)]
fn on_save_as_document(
    trigger: On<SaveAsDocument>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    mut commands: Commands,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    let doc_id = trigger.event().doc_id;
    if registry.host(doc_id).is_none() {
        return;
    }
    let result = (|| -> Result<Ack, String> {
        let host = registry.host(doc_id).expect("admitted USD save owner");
        let target = &trigger.event().path;
        if target.is_empty() {
            return Err("USD Save-As requires an explicit destination".into());
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = host;
            return Err("local USD file saving is unavailable on wasm".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let path = std::path::PathBuf::from(target);
            let bytes = host
                .document()
                .export_bytes(path.extension().and_then(|ext| ext.to_str()).unwrap_or(""))
                .map_err(|error| error.to_string())?;
            validate_saved_source_references(host.document(), roots.as_deref())?;
            let storage = lunco_storage::FileStorage::new();
            storage
                .write_sync(&lunco_storage::StorageHandle::File(path.clone()), &bytes)
                .map_err(|error| format!("write USD {}: {error}", path.display()))?;
            publish_saved_twin_source(doc_id, &path, bytes, backed.as_deref(), roots.as_deref())?;
            let doc = registry
                .host_mut(doc_id)
                .expect("save retains the document owner")
                .document_mut();
            doc.set_origin(DocumentOrigin::File {
                path: path.clone(),
                writable: true,
            });
            doc.mark_saved();
            registry.note_saved(doc_id);
            commands.trigger(lunco_doc_bevy::DocumentSaved::local(doc_id));
            Ok(Ack::with_data(
                OpId::new(),
                lunco_api_core::api_value!({ "doc_id": doc_id.raw(), "path": path.display().to_string() }),
            ))
        }
    })();
    if let Err(error) = &result {
        warn!("[SaveAsUsd] {error}");
    }
    if let Some(id) = active.get() {
        results.record(id, result);
    }
}

fn proposal_ack(
    proposal: UsdProposalId,
    doc: DocumentId,
    action: &str,
    generation: u64,
    state: UsdProposalState,
) -> Ack {
    Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "proposal": proposal.0,
            "doc_id": doc.raw(),
            "action": action,
            "generation": generation,
            "state": state.as_str(),
            "diagnostics": [],
        }),
    )
}

fn proposal_diagnostics(diagnostics: &[String]) -> String {
    diagnostics.join("; ")
}

/// Supply the document owner with its resolver-backed authoring context. A
/// canonical stage's immutable dependency closure is reused by revision.
/// Unmounted files acquire their closure through the preparation worker.
fn refresh_authoring_recipe(world: &mut World, doc: DocumentId) -> Result<(), String> {
    let update = if let Some(stage) = lunco_usd_bevy_twin::canonical_stage_for_document(world, doc)
    {
        let revision = stage.layer_bytes_revision();
        let cached_revision = world
            .get_resource::<DocumentRegistry<UsdDocument>>()
            .and_then(|registry| registry.host(doc))
            .and_then(|host| host.document().authoring_recipe_revision());
        if cached_revision != Some(revision) {
            let recipe = stage
                .admitted_recipe()
                .map_err(|error| format!("cannot capture USD authoring context: {error}"))?;
            Some((Some(revision), Some(recipe)))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((revision, recipe)) = update {
        if let Some(host) = world
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .host_mut(doc)
        {
            host.document_mut().set_authoring_recipe(revision, recipe);
        }
    }
    Ok(())
}

#[on_command(CreateUsdProposal)]
fn on_create_usd_proposal(
    trigger: On<CreateUsdProposal>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let preparation_ops = command.ops.clone();
        authoring_preparation::run(
            world,
            command.doc_id,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let outcome = match world
                    .resource::<DocumentRegistry<UsdDocument>>()
                    .host(command.doc_id)
                    .map(|host| host.document())
                {
                    None => Err(format!("unknown USD document {}", command.doc_id)),
                    Some(document) => {
                        let validation = validate_proposal(
                            document,
                            command.scope,
                            command.parent_gen,
                            &command.ops,
                        );
                        if !validation.is_valid() {
                            Err(format!(
                                "USD proposal validation failed: {}",
                                proposal_diagnostics(&validation.diagnostics)
                            ))
                        } else {
                            let id = world.resource_mut::<UsdEditSessions>().insert(
                                command.doc_id,
                                command.scope,
                                command.label,
                                command.parent_gen,
                                validation,
                                command.ops,
                            );
                            let generation = world
                                .resource::<DocumentRegistry<UsdDocument>>()
                                .host(command.doc_id)
                                .map(|host| host.generation())
                                .unwrap_or_default();
                            Ok(proposal_ack(
                                id,
                                command.doc_id,
                                "created",
                                generation,
                                UsdProposalState::Pending,
                            ))
                        }
                    }
                };
                outcome
            },
        );
    });
}

#[on_command(ReviewUsdProposal)]
fn on_review_usd_proposal(
    trigger: On<ReviewUsdProposal>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let outcome = match world
            .resource::<UsdEditSessions>()
            .proposal(command.proposal)
            .cloned()
        {
            None => Err(format!("unknown USD proposal {}", command.proposal.0)),
            Some(proposal) => match command.action {
                UsdProposalReviewAction::Reject => {
                    let removed = world
                        .resource_mut::<UsdEditSessions>()
                        .remove(command.proposal);
                    if removed.is_none() {
                        Err(format!("unknown USD proposal {}", command.proposal.0))
                    } else {
                        Ok(proposal_ack(
                            proposal.id,
                            proposal.doc,
                            "rejected",
                            proposal.parent_generation,
                            proposal.state,
                        ))
                    }
                }
                UsdProposalReviewAction::Mute => {
                    world
                        .resource_mut::<UsdEditSessions>()
                        .set_state(command.proposal, UsdProposalState::Muted)
                        .map(|_| {
                            proposal_ack(
                                proposal.id,
                                proposal.doc,
                                "muted",
                                proposal.parent_generation,
                                UsdProposalState::Muted,
                            )
                        })
                }
                UsdProposalReviewAction::Unmute => {
                    if proposal.state == UsdProposalState::Conflict {
                        Err(format!(
                            "USD proposal {} is conflicted; create a new proposal from the current generation",
                            proposal.id.0
                        ))
                    } else {
                        world
                            .resource_mut::<UsdEditSessions>()
                            .set_state(command.proposal, UsdProposalState::Pending)
                            .map(|_| {
                                proposal_ack(
                                    proposal.id,
                                    proposal.doc,
                                    "unmuted",
                                    proposal.parent_generation,
                                    UsdProposalState::Pending,
                                )
                            })
                    }
                }
            },
        };
        finish_command_result(
            world,
            command_id,
            correlation_id,
            outcome,
            ApiErrorCode::CommandRejected,
        );
    });
}

#[on_command(CommitUsdProposal)]
fn on_commit_usd_proposal(
    trigger: On<CommitUsdProposal>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let proposal_id = trigger.event().proposal;
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let Some(proposal) = world
            .resource::<UsdEditSessions>()
            .proposal(proposal_id)
            .cloned()
        else {
            finish_command_result(
                world,
                command_id,
                correlation_id,
                Err(format!("unknown USD proposal {}", proposal_id.0)),
                ApiErrorCode::CommandRejected,
            );
            return;
        };
        let preparation_ops = proposal.ops.clone();
        authoring_preparation::run(
            world,
            proposal.doc,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let outcome = match world
                    .resource::<UsdEditSessions>()
                    .proposal(proposal_id)
                    .cloned()
                {
                    None => Err(format!("unknown USD proposal {}", proposal_id.0)),
                    Some(proposal) => {
                        if !is_root_source_replacement(&proposal.ops) {
                            if let Err(error) = refresh_authoring_recipe(world, proposal.doc) {
                                warn!("[CommitUsdProposal] {error}");
                                return Err(error);
                            }
                        }
                        let current = world
                            .resource::<DocumentRegistry<UsdDocument>>()
                            .host(proposal.doc)
                            .map(|host| {
                                (
                                    host.generation(),
                                    host.document().base_revision(),
                                    host.document().origin().session_uri(),
                                    validate_proposal(
                                        host.document(),
                                        proposal.scope,
                                        proposal.parent_generation,
                                        &proposal.ops,
                                    ),
                                )
                            });
                        let Some((generation, base_revision, origin, validation)) = current else {
                            let error = format!("unknown USD document {}", proposal.doc);
                            world.resource_mut::<UsdEditSessions>().remove(proposal.id);
                            return Err(error);
                        };
                        let externally_stale = world
                            .resource::<DocumentRegistry<UsdDocument>>()
                            .stale_docs()
                            .contains(&proposal.doc);
                        let conflict = if proposal.state != UsdProposalState::Pending {
                            Some(format!(
                                "proposal {} is not pending (state={})",
                                proposal.id.0,
                                proposal.state.as_str()
                            ))
                        } else if generation != proposal.parent_generation {
                            Some(format!(
                                "stale document generation: proposal parent {}, current {}",
                                proposal.parent_generation, generation
                            ))
                        } else if base_revision != proposal.base_revision {
                            Some(format!(
                                "stale authored layer revision: proposal {}, current {}",
                                proposal.base_revision, base_revision
                            ))
                        } else if origin != proposal.origin {
                            Some("document origin changed since proposal creation".to_owned())
                        } else if externally_stale {
                            Some(
                                "backing USD file changed on disk since proposal creation"
                                    .to_owned(),
                            )
                        } else if !validation.is_valid() {
                            Some(proposal_diagnostics(&validation.diagnostics))
                        } else {
                            None
                        };
                        if let Some(conflict) = conflict {
                            world
                                .resource_mut::<UsdEditSessions>()
                                .mark_conflict(proposal.id, conflict.clone());
                            Err(format!(
                                "USD proposal {} conflict: {conflict}",
                                proposal.id.0
                            ))
                        } else {
                            match apply_ops_as_change_set_result(
                                world,
                                proposal.doc,
                                proposal.label.clone(),
                                proposal.ops.clone(),
                                Some(proposal.parent_generation),
                            ) {
                                Ok((mut ack, _)) => {
                                    claim_user_document_if_projected(world, proposal.doc);
                                    let edit = ack.data.take().unwrap_or_default();
                                    world.resource_mut::<UsdEditSessions>().remove(proposal.id);
                                    ack.data = Some(lunco_api_core::api_value!({
                                        "proposal": proposal.id.0,
                                        "doc_id": proposal.doc.raw(),
                                        "action": "committed",
                                        "edit": edit,
                                        "diagnostics": [],
                                    }));
                                    Ok(ack)
                                }
                                Err(error) => {
                                    world
                                        .resource_mut::<UsdEditSessions>()
                                        .mark_conflict(proposal.id, error.clone());
                                    Err(format!(
                                        "USD proposal {} could not be committed: {error}",
                                        proposal.id.0
                                    ))
                                }
                            }
                        }
                    }
                };
                outcome
            },
        );
    });
}

#[on_command(ApplyUsdOps)]
fn on_apply_usd_ops(
    trigger: On<ApplyUsdOps>,
    mut commands: Commands,
    active_id: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.get();
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let preparation_ops = command.ops.clone();
        authoring_preparation::run(
            world,
            command.doc_id,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let _span = bevy::log::info_span!(
                    "usd_apply_ops_document",
                    operation_count = command.ops.len(),
                )
                .entered();
                let outcome = match apply_ops_as_change_set_result(
                    world,
                    command.doc_id,
                    command.label,
                    command.ops,
                    command.parent_gen,
                ) {
                    Ok((ack, _)) => {
                        claim_user_document_if_projected(world, command.doc_id);
                        Ok(ack)
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = &outcome {
                    bevy::log::warn!("[ApplyUsdOps] {} rejected: {error}", command.doc_id);
                }
                outcome
            },
        );
    });
}

#[on_command(ApplyUsdTransientOps)]
fn on_apply_usd_transient_ops(
    trigger: On<ApplyUsdTransientOps>,
    mut commands: Commands,
    active_id: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.get();
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let preparation_ops = command.ops.clone();
        authoring_preparation::run(
            world,
            command.doc_id,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let _span = bevy::log::info_span!(
                    "usd_apply_transient_ops",
                    document_id = ?command.doc_id,
                    operation_count = command.ops.len(),
                )
                .entered();
                let total = command.ops.len();
                let outcome = apply_transient_ops_result(
                    world,
                    command.doc_id,
                    command.parent_gen,
                    command.label,
                    command.ops,
                )
                .and_then(|(ack, applied)| {
                    if applied == total {
                        Ok(ack)
                    } else {
                        Err(format!(
                            "USD document {} applied {applied}/{total} transient operations",
                            command.doc_id
                        ))
                    }
                });
                if let Err(error) = &outcome {
                    bevy::log::warn!(
                        "[ApplyUsdTransientOps] {} rejected: {error}",
                        command.doc_id
                    );
                }
                outcome
            },
        );
    });
}

#[on_command(ApplyUsdOp)]
fn on_apply_usd_op(
    trigger: On<ApplyUsdOp>,
    mut commands: Commands,
    active_id: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let doc = trigger.event().doc_id;
    let parent_gen = trigger.event().parent_gen;
    let op = trigger.event().op.clone();
    let target = op.edit_target().clone();
    let target_layers = vec![target.as_str().to_owned()];
    let paths = op.affected_paths();
    let command_id = active_id.get();
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let preparation_ops = vec![op.clone()];
        authoring_preparation::run(
            world,
            doc,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let _span = bevy::log::info_span!(
                    "usd_apply_one_op_document",
                    affected_path_count = paths.len(),
                )
                .entered();
                let paths_for_error = paths.clone();
                let result = match expand_usd_geometry_ops(vec![op]) {
                    Err(error) => Err(lunco_doc::DocumentError::ValidationFailed(error)),
                    Ok(mut expanded) if expanded.len() == 1 => {
                        let expanded_op = expanded.remove(0);
                        let preflight =
                            if is_root_source_replacement(std::slice::from_ref(&expanded_op)) {
                                validate_root_source_replacement(world, doc, &expanded_op)
                            } else {
                                refresh_authoring_recipe(world, doc).and_then(|()| {
                                    validate_live_attribute_types(
                                        world,
                                        doc,
                                        std::slice::from_ref(&expanded_op),
                                    )
                                })
                            };
                        match preflight {
                            Ok(()) => world
                                .resource_mut::<DocumentRegistry<UsdDocument>>()
                                .apply_mutation(
                                    doc,
                                    match parent_gen {
                                        Some(parent) => {
                                            lunco_doc::Mutation::local_against(parent, expanded_op)
                                        }
                                        None => lunco_doc::Mutation::local(expanded_op),
                                    },
                                )
                                .map_err(|reject| {
                                    lunco_doc::DocumentError::Internal(reject.to_string())
                                }),
                            Err(error) => Err(lunco_doc::DocumentError::ValidationFailed(error)),
                        }
                    }
                    Ok(expanded) => apply_ops_as_change_set_result(
                        world,
                        doc,
                        "Apply procedural USD geometry",
                        expanded,
                        parent_gen,
                    )
                    .map(|(ack, _)| ack)
                    .map_err(lunco_doc::DocumentError::Internal),
                };
                let outcome = result
                    .map(|mut ack| {
                        claim_user_document_if_projected(world, doc);
                        ack.data = Some(usd_ack_data(
                            doc,
                            &target_layers,
                            &paths,
                            ack.new_gen.unwrap_or_default(),
                            None,
                            world.get_resource::<lunco_doc_bevy::JournalResource>(),
                        ));
                        bevy::log::debug!(
                            "[ApplyUsdOp] {} → gen {}",
                            doc,
                            ack.new_gen.unwrap_or(0)
                        );
                        ack
                    })
                    .map_err(|reject| {
                        format!(
                            "USD document {doc} edit at {:?} rejected: {reject}",
                            paths_for_error
                        )
                    });
                if let Err(error) = &outcome {
                    bevy::log::warn!("[ApplyUsdOp] {error}");
                }
                outcome
            },
        );
    });
}

// ─────────────────────────────────────────────────────────────────────
// UndoDocument / RedoDocument — the ONE undo, per-domain
// ─────────────────────────────────────────────────────────────────────
//
// The VERB is generic and lives in `lunco-doc-bevy`; each domain observes it and acts
// only on documents its own registry owns (a Modelica document is handled by Modelica's
// observer in `lunco-modelica-api/src/document.rs`). These are USD's half, and they
// live HERE — in the crate that owns `DocumentRegistry<UsdDocument>` — not in the editor, so a
// headless binary with documents but no 3D editor can still undo.
//
// The generic undo verbs are handled by each document-owning domain. USD's
// handlers live here so the document registry remains the single owner.

/// Per-domain [`UndoDocument`] handler for **USD** documents: undo the document's last
/// history group by applying its typed inverses.
///
/// This is the **only** undo. Every authored edit — spawn, move, delete, terrain stroke,
/// waypoint, property — reaches the world as a [`UsdOp`] through [`ApplyUsdOp`], and
/// `UsdDocument::apply` hands back a typed inverse for each. So undo is a document
/// concern, not an editor one: apply the inverse group, and the projection re-derives
/// the ECS ([`crate::live_consume`]). It journals (undo/redo record through the same
/// `OpRecorder` seam) and replicates like any other op.
///
/// An editor-side transform stack cannot do this: it does not know about the
/// document, so an undone spawn could remain in the layer and journal. The
/// document-owned inverse group keeps both representations aligned.
///
/// No-ops for a `doc` this registry doesn't own, per the `UndoDocument` ownership
/// convention.
#[on_command(UndoDocument)]
pub fn on_undo_usd_document(
    trigger: On<UndoDocument>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    mut backed: ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut commands: Commands,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    let doc = trigger.event().doc_id;
    if registry.host(doc).is_none() {
        return;
    }
    let mut apply = || registry.host_mut(doc).map_or(Ok(false), |host| host.undo());
    let outcome = match journal {
        Some(journal) => journal
            .as_ref()
            .change_set(format!("Undo document {doc}"), apply),
        None => apply(),
    };
    match outcome {
        Ok(true) => {
            // `host_mut` bypasses the registry's `apply` funnel, so the Changed
            // notification has to be raised by hand (documented on `host_mut`). The twin
            // projection then re-derives the scene.
            registry.mark_changed(doc);
            if backed.claim_user(doc) {
                commands.trigger(lunco_usd_bevy_twin::UsdDocumentUserOwned { doc });
            }
            bevy::log::info!("[usd] undo applied on {doc}");
        }
        Ok(false) => bevy::log::info!("[usd] nothing to undo on {doc}"),
        Err(e) => bevy::log::warn!("[usd] undo failed on {doc}: {e:?}"),
    }
}

/// Per-domain [`RedoDocument`] handler for **USD** documents. The mirror of
/// [`on_undo_usd_document`]; same ownership rules.
#[on_command(RedoDocument)]
pub fn on_redo_usd_document(
    trigger: On<RedoDocument>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    mut backed: ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut commands: Commands,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    let doc = trigger.event().doc_id;
    if registry.host(doc).is_none() {
        return;
    }
    let mut apply = || registry.host_mut(doc).map_or(Ok(false), |host| host.redo());
    let outcome = match journal {
        Some(journal) => journal
            .as_ref()
            .change_set(format!("Redo document {doc}"), apply),
        None => apply(),
    };
    match outcome {
        Ok(true) => {
            registry.mark_changed(doc);
            if backed.claim_user(doc) {
                commands.trigger(lunco_usd_bevy_twin::UsdDocumentUserOwned { doc });
            }
            bevy::log::info!("[usd] redo applied on {doc}");
        }
        Ok(false) => bevy::log::info!("[usd] nothing to redo on {doc}"),
        Err(e) => bevy::log::warn!("[usd] redo failed on {doc}: {e:?}"),
    }
}

// ─────────────────────────────────────────────────────────────────────
// AttachComponent — build-from-parts (doc 48 §3.1)
// ─────────────────────────────────────────────────────────────────────

/// Shared acknowledgement payload for committed USD document edits.
fn usd_ack_data(
    doc: DocumentId,
    target_layers: &[String],
    paths: &[String],
    generation: u64,
    change_set_id: Option<lunco_twin_journal::ChangeSetId>,
    journal: Option<&lunco_doc_bevy::JournalResource>,
) -> lunco_api_core::ApiValue {
    let journal_cursor = journal.and_then(|journal| {
        journal.with_read(|journal| {
            journal
                .entries_for_doc(doc)
                .last()
                .map(|entry| entry.id.clone())
        })
    });
    let journal_cursor = journal_cursor
        .map(|cursor| {
            lunco_api_core::api_value!({
                "author": cursor.author.0,
                "lamport": cursor.lamport,
            })
        })
        .unwrap_or_default();
    lunco_api_core::api_value!({
        "status": "applied",
        "doc_id": doc.raw(),
        "target_layer": target_layers.first(),
        "target_layers": target_layers.to_vec(),
        "paths": paths.to_vec(),
        "generation": generation,
        "change_set_id": change_set_id.map(|id| id.0),
        "journal_cursor": journal_cursor,
        "diagnostics": [],
    })
}

/// Lower procedural geometry intents to ordinary USD mesh attributes.
///
/// The command boundary is the deliberate place where a compact typed design
/// description becomes a potentially large USDA value. Rhai therefore carries
/// only the profile and policy, while this Rust adapter reuses the shared f64
/// geometry kernel and serializes the result once for USD persistence. Keeping
/// this lowering here also means proposals, direct commands, and Editor batches
/// all use the same tessellation and topology path.
fn expand_usd_geometry_ops(ops: Vec<UsdOp>) -> Result<Vec<UsdOp>, String> {
    let mut expanded = Vec::with_capacity(ops.len());
    for op in ops {
        let (edit_target, path, mesh, display_color, collision_enabled) = match op {
            UsdOp::RevolveProfileMesh {
                edit_target,
                path,
                profile,
                axis,
                angular_segments,
                normal_crease_angle_deg,
                display_color,
                collision_enabled,
            } => {
                let mut mesh = lunco_geometry_core::profile_revolution::revolve_profile(
                    &profile
                        .into_iter()
                        .map(|[radius, height]| DVec2::new(radius, height))
                        .collect::<Vec<_>>(),
                    DVec3::from_array(axis),
                    angular_segments,
                )
                .map_err(|error| {
                    format!("RevolveProfileMesh `{path}` profile is invalid: {error}")
                })?;
                mesh.smooth_normals(normal_crease_angle_deg)
                    .map_err(|error| {
                        format!("RevolveProfileMesh `{path}` normals are invalid: {error}")
                    })?;
                (
                    edit_target,
                    path,
                    MeshGeometry::Revolved(mesh),
                    display_color,
                    collision_enabled,
                )
            }
            UsdOp::ExtrudeProfileMesh {
                edit_target,
                path,
                profile,
                length,
                plane,
                display_color,
                collision_enabled,
            } => {
                let mesh = lunco_geometry_core::profile_extrusion::extrude_profile(
                    &profile
                        .into_iter()
                        .map(|[x, y]| DVec2::new(x, y))
                        .collect::<Vec<_>>(),
                    length,
                    plane,
                )
                .map_err(|error| {
                    format!("ExtrudeProfileMesh `{path}` profile is invalid: {error}")
                })?;
                (
                    edit_target,
                    path,
                    MeshGeometry::Extruded(mesh),
                    display_color,
                    collision_enabled,
                )
            }
            UsdOp::TaperedBeamMesh {
                edit_target,
                path,
                start,
                end,
                width_axis,
                start_half_width,
                end_half_width,
                thickness,
                display_color,
                collision_enabled,
            } => {
                let mesh = lunco_geometry_core::tapered_beam::tapered_beam(
                    DVec3::from_array(start),
                    DVec3::from_array(end),
                    DVec3::from_array(width_axis),
                    start_half_width,
                    end_half_width,
                    thickness,
                )
                .map_err(|error| format!("TaperedBeamMesh `{path}` is invalid: {error}"))?;
                (
                    edit_target,
                    path,
                    MeshGeometry::Tapered(mesh),
                    display_color,
                    collision_enabled,
                )
            }
            other => {
                expanded.push(other);
                continue;
            }
        };

        if display_color.iter().any(|value| !value.is_finite()) {
            return Err(format!(
                "procedural mesh `{path}` display color must be finite"
            ));
        }
        expanded.extend(mesh_attribute_ops(
            edit_target,
            path,
            mesh,
            display_color,
            collision_enabled,
        ));
    }
    Ok(expanded)
}

enum MeshGeometry {
    Revolved(lunco_geometry_core::profile_revolution::RevolvedProfileMeshData),
    Extruded(lunco_geometry_core::profile_extrusion::ProfileMeshData),
    Tapered(lunco_geometry_core::tapered_beam::TaperedBeamMeshData),
}

fn mesh_attribute_ops(
    edit_target: LayerId,
    path: String,
    mesh: MeshGeometry,
    display_color: [f64; 3],
    collision_enabled: bool,
) -> Vec<UsdOp> {
    let (points, counts, indices, normals) = match mesh {
        MeshGeometry::Revolved(mesh) => (
            mesh.points()
                .iter()
                .map(|point| [point.x, point.y, point.z])
                .collect::<Vec<_>>(),
            mesh.face_vertex_counts().to_vec(),
            mesh.face_vertex_indices().to_vec(),
            mesh.face_varying_normals()
                .iter()
                .map(|normal| [normal.x, normal.y, normal.z])
                .collect::<Vec<_>>(),
        ),
        MeshGeometry::Extruded(mesh) => (
            mesh.points()
                .iter()
                .map(|point| [point.x, point.y, point.z])
                .collect::<Vec<_>>(),
            mesh.face_vertex_counts().to_vec(),
            mesh.face_vertex_indices().to_vec(),
            mesh.face_varying_normals()
                .iter()
                .map(|normal| [normal.x, normal.y, normal.z])
                .collect::<Vec<_>>(),
        ),
        MeshGeometry::Tapered(mesh) => (
            mesh.points()
                .iter()
                .map(|point| [point.x, point.y, point.z])
                .collect::<Vec<_>>(),
            mesh.face_vertex_counts().to_vec(),
            mesh.face_vertex_indices().to_vec(),
            mesh.face_varying_normals()
                .iter()
                .map(|normal| [normal.x, normal.y, normal.z])
                .collect::<Vec<_>>(),
        ),
    };
    [
        ("points", "point3f[]", usd_point3_array(points)),
        ("faceVertexCounts", "int[]", usd_int_array(counts)),
        ("faceVertexIndices", "int[]", usd_int_array(indices)),
        ("normals", "normal3f[]", usd_point3_array(normals)),
        ("orientation", "token", "\"rightHanded\"".to_owned()),
        ("subdivisionScheme", "token", "\"none\"".to_owned()),
        ("doubleSided", "bool", "false".to_owned()),
        ("purpose", "token", "\"render\"".to_owned()),
        (
            "physics:collisionEnabled",
            "bool",
            collision_enabled.to_string(),
        ),
        (
            "primvars:displayColor",
            "color3f[]",
            usd_point3_array(std::iter::once(display_color)),
        ),
    ]
    .into_iter()
    .map(|(name, type_name, value)| UsdOp::SetAttribute {
        edit_target: edit_target.clone(),
        path: path.clone(),
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        value,
    })
    .collect()
}

fn usd_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let mut text = format!("{value:.12}");
    if let Some(dot) = text.find('.') {
        let trimmed = text.trim_end_matches('0');
        text = if trimmed.ends_with('.') {
            trimmed[..dot].to_owned()
        } else {
            trimmed.to_owned()
        };
    }
    text
}

fn usd_point3_array(values: impl IntoIterator<Item = [f64; 3]>) -> String {
    let mut result = String::from("[");
    for (index, [x, y, z]) in values.into_iter().enumerate() {
        if index != 0 {
            result.push_str(", ");
        }
        result.push('(');
        result.push_str(&usd_number(x));
        result.push_str(", ");
        result.push_str(&usd_number(y));
        result.push_str(", ");
        result.push_str(&usd_number(z));
        result.push(')');
    }
    result.push(']');
    result
}

fn usd_int_array(values: impl IntoIterator<Item = i32>) -> String {
    let mut result = String::from("[");
    for (index, value) in values.into_iter().enumerate() {
        if index != 0 {
            result.push_str(", ");
        }
        result.push_str(&value.to_string());
    }
    result.push(']');
    result
}

/// Commit the complete lowered sequence as one document history group and
/// journal change set. Validation rejects the entire candidate before mutation.
fn apply_ops_as_change_set_result(
    world: &mut World,
    doc: DocumentId,
    label: impl Into<String>,
    ops: Vec<UsdOp>,
    parent_gen: Option<u64>,
) -> Result<(Ack, usize), String> {
    let ops = expand_usd_geometry_ops(ops)?;
    let _span =
        bevy::log::info_span!("usd_document_apply_change_set", operation_count = ops.len(),)
            .entered();
    if ops.iter().any(|op| op.edit_target().is_view()) {
        return Err("the disposable view layer only accepts ApplyUsdTransientOps".to_string());
    }
    if is_root_source_replacement(&ops) {
        validate_root_source_replacement(world, doc, &ops[0])?;
    } else {
        {
            let _span = bevy::log::info_span!("usd_change_set_refresh_recipe").entered();
            refresh_authoring_recipe(world, doc)?;
        }
        let _span = bevy::log::info_span!("usd_change_set_validate_types").entered();
        validate_live_attribute_types(world, doc, &ops)?;
    }
    let total = ops.len();
    let paths: Vec<String> = ops.iter().flat_map(UsdOp::affected_paths).collect();
    let mut target_layers = Vec::new();
    for target in ops.iter().map(UsdOp::edit_target) {
        if !target_layers.iter().any(|known| known == target.as_str()) {
            target_layers.push(target.as_str().to_owned());
        }
    }
    let journal = world
        .get_resource::<lunco_doc_bevy::JournalResource>()
        .cloned();
    let apply_all = |world: &mut World| {
        let _span = bevy::log::info_span!("usd_change_set_apply_group").entered();
        world
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .apply_group_against(doc, parent_gen, ops)
            .map_err(|reject| {
                format!(
                    "USD document {doc} compound edit at {:?} rejected: {reject}",
                    paths
                )
            })
    };
    let (change_set_id, result) = match journal.as_ref() {
        Some(journal) => {
            let (id, result) = journal.change_set_with_id(label, || apply_all(world));
            (Some(id), result)
        }
        None => (None, apply_all(world)),
    };
    let mut ack = result?;
    ack.data = Some(usd_ack_data(
        doc,
        &target_layers,
        &paths,
        ack.new_gen.unwrap_or_default(),
        change_set_id,
        journal.as_ref(),
    ));
    Ok((ack, total))
}

/// A complete root-source replacement is the recovery boundary for a document
/// whose current source cannot compose. Validate the candidate against its
/// prepared dependency recipe before the registry commits the authored change.
fn is_root_source_replacement(ops: &[UsdOp]) -> bool {
    matches!(
        ops,
        [UsdOp::ReplaceSource { edit_target, .. }] if edit_target.is_root()
    )
}

fn validate_root_source_replacement(
    world: &World,
    doc: DocumentId,
    op: &UsdOp,
) -> Result<(), String> {
    let mut candidate = world
        .get_resource::<DocumentRegistry<UsdDocument>>()
        .and_then(|registry| registry.host(doc))
        .ok_or_else(|| format!("USD document {doc} is not open"))?
        .document()
        .clone();
    candidate
        .apply(op.clone())
        .map_err(|error| format!("replacement USD source is invalid: {error}"))?;
    lunco_usd_compose::validate_layer_structure("<replacement>", candidate.data())
        .map_err(|error| format!("replacement USD source is structurally invalid: {error}"))?;
    candidate
        .open_composed_stage()
        .map_err(|error| format!("replacement USD source cannot compose: {error}"))?;
    Ok(())
}

fn apply_transient_ops_result(
    world: &mut World,
    doc: DocumentId,
    parent_gen: Option<u64>,
    _label: String,
    ops: Vec<UsdOp>,
) -> Result<(Ack, usize), String> {
    let ops = expand_usd_geometry_ops(ops)?
        .into_iter()
        .map(|op| op.with_edit_target(LayerId::view()))
        .collect::<Vec<_>>();
    refresh_authoring_recipe(world, doc)?;
    validate_live_attribute_types(world, doc, &ops)?;
    let total = ops.len();
    let result = {
        let mut registry = world.resource_mut::<DocumentRegistry<UsdDocument>>();
        let Some(host) = registry.host_mut(doc) else {
            return Err(format!("USD document {doc} is not open"));
        };
        if let Some(parent) = parent_gen {
            let current = host.generation();
            if parent != current {
                return Err(format!(
                    "USD document {doc} has stale parent generation {parent}; current is {current}"
                ));
            }
        }
        host.apply_group_transient(ops)
            .map_err(|reject| format!("USD transient edit rejected: {reject}"))?
    };
    world
        .resource_mut::<DocumentRegistry<UsdDocument>>()
        .mark_changed(doc);
    let mut ack = result;
    ack.data = Some(usd_ack_data(
        doc,
        &[],
        &[],
        ack.new_gen.unwrap_or_default(),
        None,
        world.get_resource::<lunco_doc_bevy::JournalResource>(),
    ));
    Ok((ack, total))
}

/// Validate typed attribute operations against the document's composed stage
/// before changing its authored layer. The current document layers compose over
/// their admitted dependency closure, including references, payloads, and
/// variants. The projected stage id supplies live dynamic-port identity.
/// Keeping the check before registry mutation preserves the edit transaction
/// when OpenUSD would reject a role or array-shape mismatch.
fn validate_live_attribute_types(
    world: &World,
    doc: DocumentId,
    ops: &[UsdOp],
) -> Result<(), String> {
    let planned_attributes: HashMap<(String, String), String> = ops
        .iter()
        .filter_map(|op| match op {
            UsdOp::SetAttribute {
                path,
                name,
                type_name,
                ..
            }
            | UsdOp::SetTimeSample {
                path,
                name,
                type_name,
                ..
            }
            | UsdOp::SetConnection {
                path,
                name,
                type_name,
                ..
            } => Some(((path.clone(), name.clone()), type_name.clone())),
            _ => None,
        })
        .collect();

    let Some(document) = world
        .get_resource::<DocumentRegistry<UsdDocument>>()
        .and_then(|registry| registry.host(doc))
        .map(|host| host.document())
    else {
        return Ok(());
    };
    let scenes = world.get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
    let stage_id =
        scenes.and_then(|scenes| lunco_usd_bevy_twin::stage_asset_for_document(scenes, doc));
    // The mounted scene's live stage is this document composed, once it has consumed every generation (persistent
    // and view). Reading it avoids composing the whole document again for each edit, which on a large scene cost
    // a second or more of the frame. A live stage behind the document (an edit not yet projected) is not used.
    let generation = document.generation();
    let live_is_current = scenes.is_some_and(|scenes| {
        scenes
            .entries()
            .any(|(entry, _, _, applied, view_applied, _)| {
                entry == doc && applied == Some(generation) && view_applied == Some(generation)
            })
    });
    if live_is_current
        && let Some(live) = lunco_usd_bevy_twin::canonical_stage_for_document(world, doc)
    {
        return validate_attribute_types_in_stage(
            world,
            ops,
            &planned_attributes,
            live.stage(),
            stage_id,
        );
    }
    // Otherwise the document's authoring stage, kept between edits, without the view layer; view declarations are
    // checked on that layer directly.
    validate_view_attribute_types(document, ops)?;
    document
        .with_authoring_stage(|stage| {
            validate_attribute_types_in_stage(world, ops, &planned_attributes, stage, stage_id)
        })
        .map_err(|error| format!("cannot compose USD document for typed edit preflight: {error}"))?
}

/// A typed edit must match the type its attribute is declared with in the view layer, as in every other layer.
fn validate_view_attribute_types(document: &UsdDocument, ops: &[UsdOp]) -> Result<(), String> {
    for op in ops {
        let (path, name, requested) = match op {
            UsdOp::SetAttribute {
                path,
                name,
                type_name,
                ..
            }
            | UsdOp::SetTimeSample {
                path,
                name,
                type_name,
                ..
            }
            | UsdOp::SetConnection {
                path,
                name,
                type_name,
                ..
            } => (path, name, type_name),
            _ => continue,
        };
        let Ok(attr) = openusd::sdf::Path::new(&format!("{path}.{name}")) else {
            continue;
        };
        let Some(spec) = document.view_data().spec(&attr) else {
            continue;
        };
        if let Some(openusd::sdf::Value::Token(declared)) = spec.get("typeName")
            && declared.as_str() != requested
            && !attribute_type_is_replaced(ops, path, name)
        {
            return Err(format!(
                "typed USD edit `{path}.{name}` requests `{requested}`, but the view layer declares `{declared}`"
            ));
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn document_composition_context(
    world: &World,
    doc: DocumentId,
    path: &Path,
) -> Result<
    (
        String,
        Option<PathBuf>,
        Option<lunco_assets_core::TwinReadScope>,
    ),
    String,
> {
    let absolute_path = lunco_storage::canonicalize_file_path(path).map_err(|error| {
        format!(
            "cannot resolve USD document path {}: {error}",
            path.display()
        )
    })?;
    let twin = world
        .get_resource::<WorkspaceResource>()
        .and_then(|workspace| {
            let entry = workspace.document(doc)?;
            let owner = workspace.twin(workspace.twin_for(entry)?)?;
            owner.find_owning(&StorageHandle::File(absolute_path.clone()))
        });
    file_composition_context(world, twin, absolute_path)
}

/// The identity and asset roots the layer file at `absolute_path` composes
/// with, inside `twin` when that Twin owns the file.
#[cfg(not(target_arch = "wasm32"))]
fn file_composition_context(
    world: &World,
    twin: Option<&lunco_twin::Twin>,
    absolute_path: PathBuf,
) -> Result<
    (
        String,
        Option<PathBuf>,
        Option<lunco_assets_core::TwinReadScope>,
    ),
    String,
> {
    let assets_root = lunco_assets_core::shipped_asset_root(&absolute_path).map(Path::to_path_buf);

    if let Some(twin) = twin {
        let roots = world
            .get_resource::<lunco_assets_core::TwinRoots>()
            .ok_or_else(|| {
                "USD document composition requires its Twin asset registry".to_owned()
            })?;
        let name = roots.register_twin(twin).map_err(|error| {
            format!("cannot admit the USD document's Twin asset authority: {error}")
        })?;
        let twin_root = lunco_storage::canonicalize_file_path(&twin.root).map_err(|error| {
            format!("cannot resolve Twin root {}: {error}", twin.root.display())
        })?;
        let relative = absolute_path.strip_prefix(&twin_root).map_err(|_| {
            format!(
                "USD document {} is not beneath its owning Twin {}",
                absolute_path.display(),
                twin_root.display()
            )
        })?;
        // A Twin's own folder named `assets` is not the engine library: a
        // Twin-owned document's `lunco://` arcs read the runtime library, as
        // they do when the scene loads.
        return Ok((
            lunco_assets_core::twin_uri(&name, relative),
            None,
            Some(roots.read_scope(&name).map_err(|error| error.to_string())?),
        ));
    }

    if let Some(assets_root) = assets_root.as_deref() {
        let relative = absolute_path.strip_prefix(assets_root).map_err(|_| {
            format!(
                "USD document {} is not beneath its shipped asset root {}",
                absolute_path.display(),
                assets_root.display()
            )
        })?;
        return Ok((
            lunco_assets_core::engine_asset_uri(&relative.to_string_lossy()),
            Some(assets_root.to_path_buf()),
            None,
        ));
    }

    let root_id = lunco_storage::file_path_to_uri(&absolute_path).map_err(|error| {
        format!(
            "cannot identify USD document {}: {error}",
            absolute_path.display()
        )
    })?;
    Ok((root_id, None, None))
}

/// Translate only selected variant-owned plans into the composed property namespace.
fn composed_planned_attribute_types(
    planned: &HashMap<(String, String), String>,
    view: &StageView<'_>,
) -> Result<HashMap<(String, String), String>, String> {
    let mut composed = planned.clone();
    for ((owner, name), type_name) in planned {
        let path = openusd::sdf::Path::new(owner).map_err(|error| error.to_string())?;
        if !path.has_variant_selection() {
            continue;
        }
        let mut prim = openusd::sdf::Path::abs_root();
        let mut selected = true;
        for component in path.components() {
            match component {
                openusd::sdf::PathComponent::Prim(name) => {
                    prim = prim
                        .append_path(
                            openusd::sdf::Path::new(name).map_err(|error| error.to_string())?,
                        )
                        .map_err(|error| error.to_string())?;
                }
                openusd::sdf::PathComponent::Variant { set, selection } => {
                    let selections = view
                        .stage()
                        .prim(prim.clone())
                        .expect("validated USD path")
                        .variant_sets()
                        .selections()
                        .map_err(|error| error.to_string())?;
                    selected &= selections
                        .iter()
                        .any(|(active_set, active)| active_set == set && active == selection);
                }
            }
        }
        if selected {
            let key = (prim.to_string(), name.clone());
            if composed
                .get(&key)
                .is_some_and(|existing| existing != type_name)
            {
                return Err(format!(
                    "conflicting planned types for composed property {}.{}",
                    key.0, key.1
                ));
            }
            composed.insert(key, type_name.clone());
        }
    }
    Ok(composed)
}

fn validate_attribute_types_in_stage(
    world: &World,
    ops: &[UsdOp],
    planned_attributes: &HashMap<(String, String), String>,
    stage: &openusd::usd::Stage,
    stage_id: Option<bevy::asset::AssetId<UsdStageAsset>>,
) -> Result<(), String> {
    let view = StageView::new(stage);
    let planned_attributes = composed_planned_attribute_types(planned_attributes, &view)?;
    let attribute_type =
        |path: &openusd::sdf::Path, name: &str| -> Result<Option<String>, String> {
            let prim = stage
                .prim(path.clone())
                .map_err(|error| error.to_string())?;
            prim.attribute(name)
                .type_name()
                .map(|value| value.map(|value| value.to_string()))
                .map_err(|error| error.to_string())
        };
    for op in ops {
        let (path, name, requested) = match op {
            UsdOp::SetAttribute {
                path,
                name,
                type_name,
                ..
            }
            | UsdOp::SetTimeSample {
                path,
                name,
                type_name,
                ..
            }
            | UsdOp::SetConnection {
                path,
                name,
                type_name,
                ..
            } => (path, name, type_name),
            _ => continue,
        };
        let sdf_path = openusd::sdf::Path::new(path).map_err(|error| {
            format!("typed USD edit `{path}.{name}` has an invalid path: {error}")
        })?;
        if let Some(declared) = attribute_type(&sdf_path, name)? {
            if declared != *requested && !attribute_type_is_replaced(ops, path, name) {
                return Err(format!(
                    "typed USD edit `{path}.{name}` requests `{requested}`, but the composed stage declares `{declared}`"
                ));
            }
        }
        let UsdOp::SetConnection {
            sources, type_name, ..
        } = op
        else {
            continue;
        };
        for source in sources {
            let source_path = openusd::sdf::Path::new(source).map_err(|error| {
                format!("USD connection `{path}.{name}` has invalid source `{source}`: {error}")
            })?;
            let Some((source_prim, source_name)) = source_path.split_property() else {
                return Err(format!(
                    "USD connection `{path}.{name}` source `{source}` is not a property path; author a source attribute such as `/Controller.outputs:throttle`"
                ));
            };
            let source_key = (source_prim.to_string(), source_name.to_string());
            let source_type = match planned_attributes.get(&source_key) {
                Some(type_name) => Some(type_name.clone()),
                None => attribute_type(&source_prim, source_name)?,
            };
            let prim = stage
                .prim(source_prim.clone())
                .map_err(|error| error.to_string())?;
            if !prim.is_valid().map_err(|error| error.to_string())?
                && !planned_attributes
                    .keys()
                    .any(|(path, _)| path == &source_prim.to_string())
            {
                return Err(format!(
                    "USD connection `{path}.{name}` source `{source}` references missing prim `{source_prim}`"
                ));
            }
            let Some(source_type) = source_type else {
                if type_name == "double"
                    && let Some(provider) = api_schema_of_output(source_name)
                    && prim
                        .api_schemas()
                        .map_err(|error| error.to_string())?
                        .iter()
                        .any(|schema| schema.as_str() == provider)
                {
                    continue;
                }
                if type_name == "double"
                    && is_sight_line_output(source_name)
                    && prim
                        .type_name()
                        .map_err(|error| error.to_string())?
                        .is_some_and(|type_name| type_name.as_str() == "LunCoSightLine")
                {
                    continue;
                }
                if lunco_usd_bevy_stage::read::has_runtime_port_surface(&view, &source_prim)
                    && stage_id.is_some_and(|stage_id| {
                        live_runtime_port_exists(world, stage_id, &source_prim, source_name)
                    })
                {
                    continue;
                }
                return Err(format!(
                    "USD connection `{path}.{name}` source `{source}` references missing property `{source_name}` on `{source_prim}`"
                ));
            };
            if !openusd::sdf::ValueTypeName::from(source_type.as_str())
                .agrees_with(&openusd::sdf::ValueTypeName::from(type_name.as_str()))
            {
                return Err(format!(
                    "USD connection `{path}.{name}` source `{source}` declares `{source_type}`, but the sink declares `{type_name}`"
                ));
            }
        }
    }
    Ok(())
}

fn attribute_type_is_replaced(ops: &[UsdOp], path: &str, name: &str) -> bool {
    ops.iter().any(|op| {
        matches!(op, UsdOp::RemoveAttribute { path: removed_path, name: removed_name, .. }
            if removed_path == path && removed_name == name)
    })
}

/// The applied schema whose prims expose `name` as a fixed output without a
/// local authored declaration.
fn api_schema_of_output(name: &str) -> Option<&'static str> {
    let connector = name.strip_prefix("outputs:")?;
    [
        (
            lunco_cosim_core::ENVIRONMENT_PROBE_BASE_OUTPUTS,
            "LunCoEnvironmentProbeAPI",
        ),
        (lunco_cosim_core::ORBIT_STATE_OUTPUTS, "LunCoOrbitStateAPI"),
        (lunco_cosim_core::DATASET_OUTPUTS, "LunCoDatasetAPI"),
    ]
    .into_iter()
    .find_map(|(outputs, schema)| outputs.contains(&connector).then_some(schema))
}

/// A `LunCoSightLine` exposes its fixed schema outputs without a local
/// authored declaration.
fn is_sight_line_output(name: &str) -> bool {
    name.strip_prefix("outputs:")
        .is_some_and(|connector| lunco_cosim_core::SIGHT_LINE_OUTPUTS.contains(&connector))
}

/// Check the exact dynamic endpoint against the projected registry. A provider
/// schema only says that a prim can publish runtime ports; it does not make
/// every spelling a valid port. This is intentionally a live-only check: the
/// file validator has no ECS/runtime registry to consult.
fn live_runtime_port_exists(
    world: &World,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    prim: &openusd::sdf::Path,
    property: &str,
) -> bool {
    let Some((direction, name)) = property
        .strip_prefix("outputs:")
        .map(|name| ("output", name))
        .or_else(|| property.strip_prefix("inputs:").map(|name| ("input", name)))
    else {
        return false;
    };
    let Some(registry) = world.get_resource::<lunco_port_core::ports::PortRegistry>() else {
        return false;
    };
    for entity in world.iter_entities() {
        let Some(path) = entity.get::<lunco_usd_bevy_scene::UsdPrimPath>() else {
            continue;
        };
        if path.stage_handle.id() != stage_id
            || path.path != prim.as_str()
            || lunco_usd_bevy_scene::is_preview_only_entity(world, entity.id())
        {
            continue;
        }
        let declared = if direction == "output" {
            registry.has_output_port(world, entity.id(), name)
        } else {
            registry.has_input_port(world, entity.id(), name)
        };
        if declared {
            return true;
        }
    }
    false
}

/// Attach a component asset to a host body as a jointed child, deriving the
/// joint anchor from the placement so it is authored once, not twice. Lowers to
/// the primitive [`UsdOp`]s in [`lunco_usd_core::attach::attach_component_ops`].
///
/// The whole lowering is applied inside **one journal change set**
/// ([`apply_ops_as_change_set_result`]), so the attach is **one undo unit**: undo removes
/// the part, its placement, its joint, and the joint's anchors together.
///
/// The generic compound boundary validates the complete lowered sequence before
/// touching the live document. Socket attaches additionally validate the selected
/// socket, its schema, kind, joint/axis, asset plug, occupancy, and child
/// identity here so a stale or incompatible request cannot author a bad mount.
fn mount_token(
    stage: &openusd::usd::Stage,
    prim: &openusd::sdf::Path,
    name: &str,
) -> Result<Option<String>, String> {
    stage
        .prim(prim.clone())
        .map_err(|error| error.to_string())?
        .attribute(name)
        .get::<openusd::tf::Token>()
        .map(|value| value.map(|token| token.to_string()))
        .map_err(|error| error.to_string())
}

fn relationship_targets(
    stage: &openusd::usd::Stage,
    prim: &openusd::sdf::Path,
    name: &str,
) -> Result<Vec<String>, String> {
    stage
        .prim(prim.clone())
        .map_err(|error| error.to_string())?
        .relationship(name)
        .targets()
        .map(|paths| paths.into_iter().map(|path| path.to_string()).collect())
        .map_err(|error| error.to_string())
}

fn target_layer_authors_prim(
    document: &UsdDocument,
    edit_target: &LayerId,
    path: &openusd::sdf::Path,
) -> bool {
    let data = if edit_target.is_root() {
        document.data()
    } else if edit_target.is_runtime() {
        document.runtime_data()
    } else {
        return false;
    };
    data.spec(path)
        .is_some_and(|spec| spec.ty == openusd::sdf::SpecType::Prim)
}

fn validate_detach_component(
    world: &World,
    doc: DocumentId,
    spec: &lunco_usd_core::attach::DetachSpec,
) -> Result<(), String> {
    let component = openusd::sdf::Path::new(&spec.component_path)
        .map_err(|error| format!("invalid component path {}: {error}", spec.component_path))?;
    let joint = openusd::sdf::Path::new(&spec.joint_path)
        .map_err(|error| format!("invalid joint path {}: {error}", spec.joint_path))?;
    if component.is_property() || joint.is_property() {
        return Err("detach paths must name prims, not properties".into());
    }
    if component == joint
        || lunco_usd_bevy_stage::is_descendant_or_self(&joint, &spec.component_path)
    {
        return Err(format!(
            "joint {} must be separate from component subtree {}",
            spec.joint_path, spec.component_path
        ));
    }

    let registry = world
        .get_resource::<DocumentRegistry<UsdDocument>>()
        .ok_or_else(|| "USD document registry is unavailable".to_string())?;
    let host = registry
        .host(doc)
        .ok_or_else(|| format!("unknown USD document {doc}"))?;
    if !spec.edit_target.is_root() && !spec.edit_target.is_runtime() {
        return Err(format!("unknown edit target {}", spec.edit_target.as_str()));
    }
    if !target_layer_authors_prim(host.document(), &spec.edit_target, &component)
        || !target_layer_authors_prim(host.document(), &spec.edit_target, &joint)
    {
        return Err(format!(
            "component {} and joint {} must both be authored in edit target {}",
            spec.component_path,
            spec.joint_path,
            spec.edit_target.as_str()
        ));
    }

    let composed = host
        .document()
        .open_composed_stage()
        .map_err(|error| error.to_string())?;
    if !composed
        .prim(component.clone())
        .map_err(|error| error.to_string())?
        .is_valid()
        .map_err(|error| error.to_string())?
    {
        return Err(format!("component {} does not exist", spec.component_path));
    }
    if !composed
        .prim(joint.clone())
        .map_err(|error| error.to_string())?
        .is_valid()
        .map_err(|error| error.to_string())?
    {
        return Err(format!("joint {} does not exist", spec.joint_path));
    }
    if !composed
        .prim(component.clone())
        .map_err(|error| error.to_string())?
        .has_api_schema("LunCoMountAttachmentAPI")
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "component {} does not apply LunCoMountAttachmentAPI",
            spec.component_path
        ));
    }
    let attachment_joints =
        relationship_targets(&composed, &component, "lunco:mount:attachmentJoint")?;
    if attachment_joints != [spec.joint_path.clone()] {
        return Err(format!(
            "component {} records attachment joint {:?}, request supplied {}",
            spec.component_path, attachment_joints, spec.joint_path
        ));
    }
    let host_path = component
        .parent()
        .ok_or_else(|| format!("component {} has no host parent", spec.component_path))?;
    if joint.parent().as_ref() != Some(&host_path) {
        return Err(format!(
            "joint {} is not a sibling of component {} under host {}",
            spec.joint_path,
            spec.component_path,
            host_path.as_str()
        ));
    }
    if !composed
        .prim(host_path.clone())
        .map_err(|error| error.to_string())?
        .has_api_schema("PhysicsRigidBodyAPI")
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "host {} does not apply PhysicsRigidBodyAPI",
            host_path
        ));
    }
    let body0 = relationship_targets(&composed, &joint, "physics:body0")?;
    let body1 = relationship_targets(&composed, &joint, "physics:body1")?;
    if body0 != [host_path.as_str().to_string()] || body1 != [spec.component_path.clone()] {
        return Err(format!(
            "joint {} must relate body0={} and body1={}, got body0={body0:?}, body1={body1:?}",
            spec.joint_path, host_path, spec.component_path
        ));
    }

    let advertised_sockets = relationship_targets(&composed, &host_path, "lunco:mount:sockets")?;
    let mut occupied_by_component = Vec::new();
    for socket_target in &advertised_sockets {
        let socket = openusd::sdf::Path::new(socket_target).map_err(|error| {
            format!(
                "host {} advertises invalid socket {}: {error}",
                host_path, socket_target
            )
        })?;
        if !composed
            .prim(socket.clone())
            .map_err(|error| error.to_string())?
            .has_api_schema("LunCoMountSocketAPI")
            .map_err(|error| error.to_string())?
        {
            continue;
        }
        let parts = relationship_targets(&composed, &socket, "lunco:mount:part")?;
        if parts.iter().any(|path| path == &spec.component_path) {
            occupied_by_component.push(socket_target.clone());
        }
    }
    match spec.socket_path.as_deref() {
        Some(socket_path) => {
            let socket = openusd::sdf::Path::new(socket_path)
                .map_err(|error| format!("invalid socket path {socket_path}: {error}"))?;
            if !advertised_sockets.iter().any(|path| path == socket_path) {
                return Err(format!(
                    "socket {socket_path} is not advertised by host {}",
                    host_path
                ));
            }
            let parts = relationship_targets(&composed, &socket, "lunco:mount:part")?;
            if parts != [spec.component_path.clone()] {
                return Err(format!(
                    "socket {socket_path} does not contain component {}",
                    spec.component_path
                ));
            }
            if occupied_by_component != [socket_path.to_string()] {
                return Err(format!(
                    "component {} has inconsistent socket occupancy {:?}",
                    spec.component_path, occupied_by_component
                ));
            }
        }
        None if !occupied_by_component.is_empty() => {
            return Err(format!(
                "component {} is occupied by socket(s) {:?}; detach requires the exact socket path",
                spec.component_path, occupied_by_component
            ));
        }
        None => {}
    }

    // Do not silently delete or rewrite external electrical/data/Modelica
    // relationships. Internal edges and the three known attachment edges are
    // safe; every other incoming edge is a caller-visible blocker.
    let mut prim_paths = Vec::new();
    composed
        .traverse(openusd::usd::PrimPredicate::ALL, |path| {
            prim_paths.push(path.clone())
        })
        .map_err(|error| error.to_string())?;
    for owner in prim_paths {
        let prim = composed
            .prim(owner.clone())
            .map_err(|error| error.to_string())?;
        for property_name in prim.property_names().map_err(|error| error.to_string())? {
            let (targets, property_kind) = match prim
                .prim_index()
                .property_type(property_name.clone())
                .map_err(|error| error.to_string())?
            {
                Some(openusd::sdf::SpecType::Relationship) => (
                    prim.relationship(property_name.clone())
                        .targets()
                        .map_err(|error| error.to_string())?,
                    "relationship",
                ),
                Some(openusd::sdf::SpecType::Attribute) => (
                    prim.attribute(property_name.clone())
                        .connections()
                        .map_err(|error| error.to_string())?,
                    "connection",
                ),
                _ => continue,
            };
            let property_path = owner
                .append_property(property_name.as_str())
                .map_err(|error| error.to_string())?;
            for target_raw in targets {
                let target = target_raw;
                let target_prim = target.prim_path();
                let targets_removed = target_prim == joint
                    || lunco_usd_bevy_stage::is_descendant_or_self(
                        &target_prim,
                        &spec.component_path,
                    );
                if !targets_removed {
                    continue;
                }
                let internal =
                    lunco_usd_bevy_stage::is_descendant_or_self(&owner, &spec.component_path)
                        || (owner == joint
                            && property_name.as_str() == "physics:body1"
                            && target == component)
                        || (owner == component
                            && property_name.as_str() == "lunco:mount:attachmentJoint"
                            && target == joint)
                        || (spec.socket_path.as_deref() == Some(owner.as_str())
                            && property_name.as_str() == "lunco:mount:part"
                            && target == component);
                if !internal {
                    return Err(format!(
                        "{property_kind} {property_path} points into detached component {}; remove that link first",
                        target,
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_attach_component(
    world: &World,
    doc: DocumentId,
    spec: &lunco_usd_core::attach::AttachSpec,
) -> Result<(), String> {
    if spec.placement.iter().any(|value| !value.is_finite())
        || spec.rotate_deg.iter().any(|value| !value.is_finite())
    {
        return Err("attachment transform contains a non-finite value".into());
    }
    let host_root = spec.host_path.trim_end_matches('/');
    let registry = world
        .get_resource::<DocumentRegistry<UsdDocument>>()
        .ok_or_else(|| "USD document registry is unavailable".to_string())?;
    let host = registry
        .host(doc)
        .ok_or_else(|| format!("unknown USD document {doc}"))?;
    if !spec.edit_target.is_root() && !spec.edit_target.is_runtime() {
        return Err(format!("unknown edit target {}", spec.edit_target.as_str()));
    }
    let composed = host
        .document()
        .open_composed_stage()
        .map_err(|error| error.to_string())?;

    let host_path = openusd::sdf::Path::new(host_root)
        .map_err(|error| format!("invalid host path {}: {error}", spec.host_path))?;
    if !composed
        .prim(host_path.clone())
        .map_err(|error| error.to_string())?
        .is_valid()
        .map_err(|error| error.to_string())?
    {
        return Err(format!("host body {} does not exist", spec.host_path));
    }
    if !composed
        .prim(host_path.clone())
        .map_err(|error| error.to_string())?
        .has_api_schema("PhysicsRigidBodyAPI")
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "host {} does not apply PhysicsRigidBodyAPI",
            spec.host_path
        ));
    }

    if spec.name.is_empty()
        || spec.joint_name.is_empty()
        || spec.name.contains('/')
        || spec.joint_name.contains('/')
        || spec.name.contains('.')
        || spec.joint_name.contains('.')
    {
        return Err("component and joint names must be non-empty USD leaf identifiers".into());
    }
    let child = format!("{host_root}/{}", spec.name);
    let child_path = openusd::sdf::Path::new(&child)
        .map_err(|error| format!("invalid attached child path {child}: {error}"))?;
    if composed
        .prim(child_path.clone())
        .map_err(|error| error.to_string())?
        .is_valid()
        .map_err(|error| error.to_string())?
    {
        return Err(format!("attached child {child} already exists"));
    }
    let joint = format!("{host_root}/{}", spec.joint_name);
    let joint_path = openusd::sdf::Path::new(&joint)
        .map_err(|error| format!("invalid generated joint path {joint}: {error}"))?;
    if composed
        .prim(joint_path.clone())
        .map_err(|error| error.to_string())?
        .is_valid()
        .map_err(|error| error.to_string())?
    {
        return Err(format!("generated joint {joint} already exists"));
    }

    let Some(socket_path) = spec.socket_path.as_deref() else {
        return Ok(());
    };
    if !composed
        .prim(host_path.clone())
        .map_err(|error| error.to_string())?
        .has_api_schema("LunCoMountHostAPI")
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "host {} does not apply LunCoMountHostAPI",
            spec.host_path
        ));
    }
    let socket = openusd::sdf::Path::new(socket_path)
        .map_err(|error| format!("invalid socket path {socket_path}: {error}"))?;
    let advertised_sockets = relationship_targets(&composed, &host_path, "lunco:mount:sockets")?;
    if !advertised_sockets.iter().any(|path| path == socket_path) {
        return Err(format!(
            "socket {socket_path} is not advertised by host {}",
            spec.host_path
        ));
    }
    if !composed
        .prim(socket.clone())
        .map_err(|error| error.to_string())?
        .is_valid()
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "socket {socket_path} does not exist in document {doc}"
        ));
    }
    if !composed
        .prim(socket.clone())
        .map_err(|error| error.to_string())?
        .has_api_schema("LunCoMountSocketAPI")
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "socket {socket_path} does not apply LunCoMountSocketAPI"
        ));
    }
    let accepts = mount_token(&composed, &socket, "lunco:mount:socket")?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("socket {socket_path} has no accepted plug kind"))?;
    let expected_joint = match &spec.joint {
        lunco_usd_core::attach::AttachJoint::Fixed => "fixed",
        lunco_usd_core::attach::AttachJoint::Revolute { .. } => "revolute",
        lunco_usd_core::attach::AttachJoint::Prismatic { .. } => "prismatic",
    };
    let actual_joint = mount_token(&composed, &socket, "lunco:mount:joint")?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("socket {socket_path} has no lunco:mount:joint"))?;
    if actual_joint != expected_joint {
        return Err(format!(
            "socket {socket_path} requires joint {actual_joint}, request supplied {expected_joint}"
        ));
    }
    let requested_axis = match &spec.joint {
        lunco_usd_core::attach::AttachJoint::Fixed => None,
        lunco_usd_core::attach::AttachJoint::Revolute { axis }
        | lunco_usd_core::attach::AttachJoint::Prismatic { axis } => Some(match axis {
            lunco_usd_core::attach::Axis::X => "X",
            lunco_usd_core::attach::Axis::Y => "Y",
            lunco_usd_core::attach::Axis::Z => "Z",
        }),
    };
    let authored_axis =
        mount_token(&composed, &socket, "lunco:mount:axis")?.filter(|value| !value.is_empty());
    match (requested_axis, authored_axis.as_deref()) {
        (None, None) => {}
        (None, Some(axis)) => {
            return Err(format!(
                "fixed socket {socket_path} must not author axis {axis}"
            ));
        }
        (Some(expected), Some(actual)) if expected == actual => {}
        (Some(expected), actual) => {
            return Err(format!(
                "socket {socket_path} requires axis {actual:?}, request supplied {expected}"
            ));
        }
    }
    let occupied = relationship_targets(&composed, &socket, "lunco:mount:part")?;
    if occupied.len() > 1 {
        return Err(format!(
            "socket {socket_path} has multiple lunco:mount:part targets"
        ));
    }
    if let Some(existing) = occupied.into_iter().next() {
        let existing_path = openusd::sdf::Path::new(&existing).map_err(|error| {
            format!("socket {socket_path} has invalid lunco:mount:part target {existing}: {error}")
        })?;
        if !lunco_usd_bevy_stage::is_descendant_or_self(&existing_path, host_root) {
            return Err(format!(
                "socket {socket_path} points outside host body {host_root}"
            ));
        }
        return Err(format!(
            "socket {socket_path} is already occupied by {existing}"
        ));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let schemes = world
            .get_resource::<lunco_assets_core::SchemeRegistry>()
            .ok_or_else(|| "asset scheme registry is unavailable".to_string())?;
        let local_asset = schemes
            .local_path(&spec.asset)
            .map_err(|error| format!("could not resolve attachment asset {}: {error}", spec.asset))?
            .ok_or_else(|| format!("attachment asset {} has no local file", spec.asset))?;
        let plug = lunco_usd_bevy_core::mount::read_asset_plug(&local_asset)
            .ok_or_else(|| format!("attachment asset {} has no valid mount plug", spec.asset))?;
        if plug.kind != accepts {
            return Err(format!(
                "attachment asset {} advertises plug {}, socket accepts {}",
                spec.asset, plug.kind, accepts
            ));
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = accepts;
        return Err("socket attachment asset validation is unavailable on wasm".into());
    }
    Ok(())
}

#[on_command(AttachComponent)]
fn on_attach_component(
    trigger: On<AttachComponent>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let ops = lunco_usd_core::attach::attach_component_ops(&command.spec);
        let preparation_ops = ops.clone();
        authoring_preparation::run(world, command.doc_id, &preparation_ops, command_id, correlation_id, move |world| {
            validate_attach_component(world, command.doc_id, &command.spec)?;
            let label = format!("Attach {} to {}", command.spec.name, command.spec.host_path);
            let (mut ack, total) = apply_ops_as_change_set_result(world, command.doc_id, label, ops, None)?;
            claim_user_document_if_projected(world, command.doc_id);
            ack.data = Some(lunco_api_core::api_value!({
                "component_path": format!("{}/{}", command.spec.host_path.trim_end_matches('/'), command.spec.name),
                "joint_path": format!("{}/{}", command.spec.host_path.trim_end_matches('/'), command.spec.joint_name),
            }));
            bevy::log::info!("[AttachComponent] {}: attached `{}` to `{}` ({total} ops, one change set)", command.doc_id, command.spec.name, command.spec.host_path);
            Ok(ack)
        });
    });
}

#[on_command(DetachComponent)]
fn on_detach_component(
    trigger: On<DetachComponent>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let ops = lunco_usd_core::attach::detach_component_ops(&command.spec);
        let preparation_ops = ops.clone();
        authoring_preparation::run(
            world,
            command.doc_id,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                validate_detach_component(world, command.doc_id, &command.spec)?;
                let label = format!("Detach {}", command.spec.component_path);
                let (mut ack, total) =
                    apply_ops_as_change_set_result(world, command.doc_id, label, ops, None)?;
                claim_user_document_if_projected(world, command.doc_id);
                bevy::log::info!(
                    "[DetachComponent] {}: removed `{}` and `{}` ({total} ops, one change set)",
                    command.doc_id,
                    command.spec.component_path,
                    command.spec.joint_path
                );
                ack.data = Some(lunco_api_core::api_value!({
                    "component_path": command.spec.component_path,
                    "joint_path": command.spec.joint_path,
                    "socket_path": command.spec.socket_path,
                }));
                Ok(ack)
            },
        );
    });
}

#[on_command(AttachProgram)]
fn on_attach_program(
    trigger: On<AttachProgram>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        if lunco_assets_core::parse_twin_uri(&command.spec.source_asset).is_some() {
            let source = lunco_assets_core::asset_path::source_uri_for_address(
                &command.spec.source_asset,
                world.get_resource::<lunco_assets_core::TwinRoots>(),
            );
            let error = match source {
                Ok(stable) if stable != command.spec.source_asset => Some(format!(
                    "Program references require a stable source URI: {stable}"
                )),
                Err(error) => Some(format!("Cannot resolve program source identity: {error}")),
                _ => None,
            };
            if let Some(error) = error {
                finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Err(error),
                    ApiErrorCode::CommandRejected,
                );
                return;
            }
        }
        let ops = match lunco_usd_core::program::program_attach_ops(&command.spec) {
            Ok(ops) => ops,
            Err(error) => {
                warn!("[AttachProgram] {}: {error}", command.doc_id);
                finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Err(error),
                    ApiErrorCode::CommandRejected,
                );
                return;
            }
        };
        let preparation_ops = ops.clone();
        authoring_preparation::run(
            world,
            command.doc_id,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let label = format!(
                    "Attach program {} to {}",
                    command.spec.name, command.spec.host_path
                );
                let (ack, total) =
                    apply_ops_as_change_set_result(world, command.doc_id, label, ops, None)?;
                claim_user_document_if_projected(world, command.doc_id);
                bevy::log::info!(
                    "[AttachProgram] {}: attached `{}` to `{}` ({total} ops, one change set)",
                    command.doc_id,
                    command.spec.name,
                    command.spec.host_path
                );
                Ok(ack)
            },
        );
    });
}

// ─────────────────────────────────────────────────────────────────────
// SetDomeLight — HDRI environment, authored as a UsdLuxDomeLight
// ─────────────────────────────────────────────────────────────────────

/// Author the scene's HDRI environment: a `UsdLuxDomeLight` carrying
/// `inputs:texture:file`. Projected by `lunco_usd_bevy_light::dome` into a skybox +
/// image-based lighting.
///
/// **This is the only way to change the environment at runtime.** It lowers to
/// [`UsdOp`]s and goes through [`apply_ops_as_change_set_result`], so the edit saves,
/// journals, undoes as ONE unit, and replicates — exactly like any other USD
/// edit. Writing to the `Skybox`/`GeneratedEnvironmentMapLight` components
/// directly would light the local viewport and be invisible to all four of
/// those, which is the failure mode this command exists to prevent.
///
/// Idempotent: `AddPrim` is a `define_prim`, so re-issuing hot-replaces the
/// dome rather than stacking duplicates. Every field is `Option` — `None`
/// leaves the authored value alone, so a lighting tweak need not restate the
/// texture.
#[Command(default, window)]
pub struct SetDomeLight {
    /// Document to author into. `None` uses the authoritative mounted scene's document.
    pub doc_id: Option<DocumentId>,
    /// Prim path of the dome. `None` selects `Sky` below the authoritative
    /// mounted root. Documents outside that scene require an explicit path.
    pub path: Option<String>,
    /// `inputs:texture:file` — the HDRI, resolved relative to the stage layer
    /// (e.g. `../hdri/lunar_horizon_2k.hdr`). Equirectangular (`.hdr`, `.png`)
    /// or a `.ktx2` cubemap.
    pub texture: Option<String>,
    /// `inputs:intensity` — multiplier on the image (1.0 = as authored).
    pub intensity: Option<f32>,
    /// `inputs:exposure` — stops, applied as intensity × 2^exposure.
    pub exposure: Option<f32>,
    /// `inputs:color` — linear RGB tint multiplied into the image.
    pub color: Option<[f32; 3]>,
    /// `xformOp:rotateXYZ`, **degrees** — spins the environment. The usual case
    /// is yaw only (`[0, heading, 0]`).
    pub rotation: Option<[f64; 3]>,
    /// `lunco:dome:skybox` — `false` lights the scene from the HDRI but leaves
    /// the sky black. The lunar case: real bounce light, no visible sky.
    pub skybox: Option<bool>,
}

#[on_command(SetDomeLight)]
fn on_set_dome_light(
    trigger: On<SetDomeLight>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    mounts: Option<Res<lunco_core::SceneMountState>>,
    roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let cmd = trigger.event();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    let target = (|| -> Result<_, String> {
        let root = mounts
            .as_ref()
            .and_then(|mounts| mounts.active_root())
            .and_then(|root| roots.get(root).ok());
        let scene_doc = root.and_then(|root| {
            backed.as_ref().and_then(|backed| {
                lunco_usd_bevy_twin::scene_document_for(backed, root.stage_handle.id())
            })
        });
        let doc = cmd.doc_id.or(scene_doc).ok_or(
            "SetDomeLight requires an explicit USD document or a document-backed active scene",
        )?;
        let path = match &cmd.path {
            Some(path) => path.clone(),
            None => {
                if scene_doc != Some(doc) {
                    return Err("SetDomeLight requires an explicit path for a document outside the active scene".into());
                }
                let root =
                    root.ok_or("SetDomeLight requires a mounted root for its default path")?;
                format!("{}/Sky", root.path.trim_end_matches('/'))
            }
        };
        let (parent, name) = path
            .rsplit_once('/')
            .ok_or("SetDomeLight requires an absolute prim path")?;
        if !path.starts_with('/') || name.is_empty() {
            return Err("SetDomeLight requires an absolute path with a prim name".into());
        }
        Ok((
            doc,
            if parent.is_empty() { "/" } else { parent }.to_string(),
            name.to_string(),
            path,
        ))
    })();
    let cmd = cmd.clone();
    commands.queue(move |world: &mut World| {
        let (doc, parent, name, path) = match target {
            Ok(target) => target,
            Err(error) => {
                warn!("[SetDomeLight] {error}");
                finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Err(error),
                    ApiErrorCode::CommandRejected,
                );
                return;
            }
        };
        let root = LayerId::root();
        let mut ops = vec![UsdOp::AddPrim {
            edit_target: root.clone(),
            parent_path: parent,
            name,
            type_name: Some(ltok::DOME_LIGHT.into()),
            reference: None,
            reference_prim_path: None,
        }];

        // `SetAttribute`'s non-string branch parses `value` as a USDA literal,
        // so an asset path is spelled with its `@…@` delimiters and a color3f
        // as `(r, g, b)`. See the op's docs — this is the one place the
        // encoding is decided, and no call site hand-escapes.
        let mut attr = |name: &str, ty: &str, value: String| {
            ops.push(UsdOp::SetAttribute {
                edit_target: root.clone(),
                path: path.clone(),
                name: name.into(),
                type_name: ty.into(),
                value,
            });
        };
        if let Some(t) = &cmd.texture {
            attr(ltok::INPUTS_TEXTURE_FILE, "asset", format!("@{t}@"));
            // Be explicit rather than leaning on USD's `automatic`: it makes the
            // authored intent legible in the .usda, and `automatic` is what a
            // reader has to *guess* at.
            attr(ltok::INPUTS_TEXTURE_FORMAT, "token", "\"latlong\"".into());
        }
        if let Some(i) = cmd.intensity {
            attr(ltok::INPUTS_INTENSITY, "float", i.to_string());
        }
        if let Some(e) = cmd.exposure {
            attr(ltok::INPUTS_EXPOSURE, "float", e.to_string());
        }
        if let Some([r, g, b]) = cmd.color {
            attr(ltok::INPUTS_COLOR, "color3f", format!("({r}, {g}, {b})"));
        }
        if let Some(s) = cmd.skybox {
            attr("lunco:dome:skybox", "bool", s.to_string());
        }
        // Rotation is an xformOp, not a plain attribute: `SetRotate` also
        // authors `xformOpOrder` when the prim has none, which a bare
        // `SetAttribute` would not — the sky would then simply not rotate.
        if let Some([x, y, z]) = cmd.rotation {
            ops.push(UsdOp::SetRotate {
                edit_target: root.clone(),
                path: path.clone(),
                value: [x, y, z],
            });
        }

        let preparation_ops = ops.clone();
        authoring_preparation::run(
            world,
            doc,
            &preparation_ops,
            command_id,
            correlation_id,
            move |world| {
                let (ack, total) =
                    apply_ops_as_change_set_result(world, doc, "Set dome light", ops, None)?;
                claim_user_document_if_projected(world, doc);
                bevy::log::info!(
                    "[SetDomeLight] {doc}: authored `{path}` ({total} ops, one change set)"
                );
                Ok(ack)
            },
        );
    });
}

/// A3 auto-bridge: hand the [`JournalResource`](lunco_doc_bevy::JournalResource)
/// to the USD registry the moment it appears, so it fits a
/// [`JournalOpRecorder`](lunco_doc_bevy::JournalOpRecorder) onto existing and
/// future hosts. Edits — **including undo/redo** — then record losslessly with
/// no per-op code.
///
/// Reactive, not per-frame: gated by `resource_added`, so it runs once (the
/// frame the journal is installed) and never again. Headless builds without a
/// journal never run it.
fn wire_usd_journal_handle(
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    journal: Res<lunco_doc_bevy::JournalResource>,
) {
    registry.set_journal(journal.clone());
}

// ─────────────────────────────────────────────────────────────────────
// helpers
// ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod change_set_tests {
    //! **H10** — a multi-op command undoes as ONE unit.
    //!
    //! `AttachComponent` lowers to a compound `UsdOp` sequence. Each operation retains its
    //! lossless `(forward, inverse)` entry, while the change-set ID makes the
    //! complete attach one undo unit.
    use super::*;
    use lunco_doc_bevy::JournalResource;
    use lunco_twin_journal::{AuthorTag, UndoManager, UndoScope};
    use lunco_usd_core::attach::{AttachJoint, AttachSpec, Axis, attach_component_ops};
    use lunco_usd_document::document::LayerId;

    const RIG: &str =
        "#usda 1.0\ndef Xform \"Rig\"\n{\n    def Xform \"Chassis\"\n    {\n    }\n}\n";

    fn wheel_spec() -> AttachSpec {
        AttachSpec::new(
            LayerId::root(),
            "/Rig/Chassis",
            "Wheel",
            "constraint_47",
            "inline-component.usda",
            [0.5, -0.3, 1.2],
            AttachJoint::Revolute { axis: Axis::X },
        )
    }

    /// A journal-wired world holding one open USD document.
    fn world_with_doc() -> (World, DocumentId, JournalResource) {
        let mut world = World::new();
        let journal = JournalResource::default();
        world.insert_resource(journal.clone());

        let mut registry = DocumentRegistry::<UsdDocument>::default();
        // The A3 auto-bridge, done by hand (the system that does this in-app is
        // `wire_usd_journal_handle`): the recorder is what journals each op.
        registry.set_journal(journal.clone());
        let doc = registry.allocate(
            RIG.to_string(),
            lunco_doc::PathlessOrigin::untitled("inline-rig.usda"),
        );
        world.insert_resource(registry);
        (world, doc, journal)
    }

    #[test]
    fn attach_component_journals_one_change_set_and_undoes_as_one_unit() {
        let (mut world, doc, journal) = world_with_doc();
        let spec = wheel_spec();
        let ops = attach_component_ops(&spec);
        let n = ops.len();
        assert!(
            n > 1,
            "the attach lowering is multi-op — that is the whole finding"
        );

        let (_, total) = apply_ops_as_change_set_result(&mut world, doc, "Attach Wheel", ops, None)
            .expect("valid compound edit");
        assert_eq!(total, n, "every op applies onto a valid host");
        assert_eq!(
            world
                .resource::<DocumentRegistry<UsdDocument>>()
                .host(doc)
                .expect("document host")
                .undo_depth(),
            1,
            "the lowered attach must occupy one document history group"
        );

        journal.with_read(|j| {
            let entries: Vec<_> = j.entries_for_doc(doc).collect();
            assert_eq!(entries.len(), n, "one journal entry per op (unchanged)");

            // THE FIX: they all belong to ONE change set.
            let cs = entries[0]
                .change_set
                .expect("the handler must open a change set — this is H10");
            assert!(
                entries.iter().all(|e| e.change_set == Some(cs)),
                "every op of the command must join the SAME change set"
            );
            assert_eq!(
                j.change_set_entries(cs).len(),
                n,
                "the change set groups all {n} ops"
            );

            // And the undo view takes the whole group: one undo, whole attach.
            let mut um = UndoManager::new(AuthorTag::local_user());
            for e in &entries {
                um.record_local(e.id.clone());
            }
            let group = um.take_undo_group(&UndoScope::Document(doc), j);
            assert_eq!(
                group.len(),
                n,
                "one undo must peel off the WHOLE attach, not 1-of-{n}"
            );
            assert!(
                !um.can_undo(),
                "nothing left behind — the attach was one unit"
            );
        });
    }

    #[test]
    fn rejected_compound_operation_does_not_partially_apply() {
        let (mut world, doc, journal) = world_with_doc();
        let ops = vec![
            UsdOp::SetAttribute {
                edit_target: LayerId::runtime(),
                path: "/Rig/Chassis".to_owned(),
                name: "test:compoundValue".to_owned(),
                type_name: "float".to_owned(),
                value: "1.0".to_owned(),
            },
            UsdOp::SetAttribute {
                edit_target: LayerId::runtime(),
                path: "/Rig/Missing".to_owned(),
                name: "test:compoundValue".to_owned(),
                type_name: "float".to_owned(),
                value: "2.0".to_owned(),
            },
        ];

        let error = apply_ops_as_change_set_result(&mut world, doc, "Invalid compound", ops, None)
            .expect_err("the invalid compound edit must reject");
        assert!(error.contains("/Rig/Missing"), "{error}");
        assert_eq!(
            world
                .resource::<DocumentRegistry<UsdDocument>>()
                .host(doc)
                .expect("document host")
                .generation(),
            0,
            "validation must happen before the live host is mutated"
        );
        journal.with_read(|j| {
            assert_eq!(j.entries_for_doc(doc).count(), 0);
        });
    }

    /// No journal (headless) — the ops still apply; there is simply nothing to
    /// group. The helper must not require a `JournalResource`.
    #[test]
    fn applies_without_a_journal() {
        let mut world = World::new();
        let mut registry = DocumentRegistry::<UsdDocument>::default();
        let doc = registry.allocate(
            RIG.to_string(),
            lunco_doc::PathlessOrigin::untitled("inline-rig.usda"),
        );
        world.insert_resource(registry);

        let ops = attach_component_ops(&wheel_spec());
        let n = ops.len();
        let (_, total) = apply_ops_as_change_set_result(&mut world, doc, "Attach Wheel", ops, None)
            .expect("valid compound edit");
        assert_eq!(total, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_doc::Document;

    #[test]
    fn saved_asset_references_require_stable_source_identity() {
        let dir = tempfile::tempdir().unwrap();
        let roots = lunco_assets_core::TwinRoots::default();
        let mount = roots
            .register_authority("stable-fixture", dir.path())
            .unwrap();
        let document = |identity: &str| {
            UsdDocument::new(
                DocumentId::new(701),
                format!(
                    "#usda 1.0\ndef Xform \"World\" {{\n asset script = @twin://{identity}/scripts/probe.rhai@\n}}\n"
                ),
            )
        };
        validate_saved_source_references(&document("stable-fixture"), Some(&roots)).unwrap();
        let error = validate_saved_source_references(&document(&mount), Some(&roots)).unwrap_err();
        assert!(error.contains("stable-fixture"));
        assert!(!error.contains(&mount));
        roots.unregister_authority(&mount).unwrap();
        assert!(validate_saved_source_references(&document(&mount), Some(&roots)).is_err());
        assert!(
            validate_saved_source_references(
                &document("00000000000000000000000000000000"),
                Some(&roots)
            )
            .is_err()
        );
        let hex_name = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let other = tempfile::tempdir().unwrap();
        roots.register_authority(hex_name, other.path()).unwrap();
        validate_saved_source_references(&document(hex_name), Some(&roots)).unwrap();
    }

    #[test]
    fn a_restored_buffer_takes_its_identity_and_never_replaces_unsaved_edits() {
        use lunco_workspace::restored::{RestoredOrigin, RestoredOwner};
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>()
            .init_resource::<CommandResults>()
            .init_resource::<ActiveCommandId>();
        __register_on_restore_usd_document(&mut app);
        let restore = |app: &mut App, id: u64, doc: u64, name: &str| {
            app.world_mut()
                .resource_mut::<ActiveCommandId>()
                .set(Some(id));
            app.world_mut().trigger(RestoreUsdDocument {
                doc: DocumentId::new(doc),
                source: format!("#usda 1.0\ndef Xform \"{name}\" {{}}\n"),
                origin: RestoredOrigin::File {
                    path: "/session/part.usda".into(),
                    writable: true,
                },
                owner: RestoredOwner::Application,
                dirty: true,
            });
            app.world_mut().flush();
            app.world().resource::<CommandResults>().get(id).cloned()
        };
        let source = |app: &App| {
            let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
            let document = registry.host(DocumentId::new(901)).unwrap().document();
            assert!(document.is_dirty());
            document.source().unwrap()
        };
        restore(&mut app, 1, 901, "Saved");
        assert!(source(&app).contains("Saved"));

        // The document has unsaved edits now: they win over an older buffer.
        restore(&mut app, 2, 901, "Older");
        assert!(source(&app).contains("Saved"));

        let refused = restore(&mut app, 3, 902, "Other");
        assert!(
            matches!(&refused, Some(lunco_core::CommandOutcome::Failed(reason)) if reason.contains("already open")),
            "{refused:?}"
        );
        let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
        assert!(!registry.contains(DocumentId::new(902)));
    }

    #[test]
    fn browser_usd_payload_preparation_preserves_pathless_source_identity() {
        let bytes = b"#usda 1.0\ndef Xform \"Fixture\" {}\n";
        let first =
            prepare_browser_usd_document(DocumentId::new(101), "same # %.usda".into(), bytes)
                .unwrap();
        let second =
            prepare_browser_usd_document(DocumentId::new(102), "same # %.usda".into(), bytes)
                .unwrap();
        assert_ne!(first.id(), second.id());
        assert!(first.origin().is_untitled());
        assert!(first.origin().canonical_path().is_none());
        assert_eq!(first.origin().display_name(), "same # %.usda");
        assert!(first.parse_error().is_none());
        assert!(first.is_dirty());
        let error =
            prepare_browser_usd_document(DocumentId::new(103), "invalid.usda".into(), &[0xff])
                .err()
                .expect("invalid bytes must reject at the native source owner");
        assert!(
            error.starts_with("browser file `invalid.usda`: "),
            "{error}"
        );
    }

    #[test]
    fn pending_usd_request_dedup_retains_distinct_admitted_owners() {
        let path = std::env::temp_dir().join("pending-source.usda");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(UsdCommandsPlugin);
        app.update();
        let application = FileDocumentAdmission::capture(None, None);
        let connection = app.world_mut().spawn_empty().id();
        let remote = lunco_workspace::ReplicationOwner::Application { connection };
        let replicated = FileDocumentAdmission::capture(None, Some(&remote));
        spawn_usd_load(app.world_mut(), path.clone(), application.clone(), None);
        spawn_usd_load(app.world_mut(), path.clone(), application.clone(), None);
        spawn_usd_load(app.world_mut(), path.clone(), replicated.clone(), None);
        let pending = app.world().resource::<PendingUsdLoads>();
        assert_eq!(pending.tasks.len(), 2);
        assert!(
            pending.tasks[0].request
                == UsdLoadRequest::File {
                    path: path.clone(),
                    admission: application
                }
        );
        assert!(
            pending.tasks[1].request
                == UsdLoadRequest::File {
                    path,
                    admission: replicated
                }
        );
    }
}

/// Keep each mounted document composed for authoring, so an edit does not pay for composing a large scene (see
/// `UsdDocument::with_authoring_stage`). Edits keep the stage current themselves; it goes cold only when its inputs
/// change outside an edit, for instance while dependency layers are still arriving after a scene loads. A cold
/// document is composed again at most every few seconds, so a source that keeps changing cannot stall every frame.
fn warm_authoring_stages(
    world: &mut World,
    mut attempts: Local<HashMap<DocumentId, std::time::Instant>>,
) {
    const RETRY: std::time::Duration = std::time::Duration::from_secs(5);
    let Some(scenes) = world.get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>() else {
        return;
    };
    let mounted = scenes
        .entries()
        .filter(|(_, _, _, applied, _, _)| applied.is_some())
        .map(|(doc, ..)| doc)
        .collect::<Vec<_>>();
    attempts.retain(|doc, _| mounted.contains(doc));
    for doc in mounted {
        if attempts.get(&doc).is_some_and(|at| at.elapsed() < RETRY) {
            continue;
        }
        if let Err(error) = refresh_authoring_recipe(world, doc) {
            bevy::log::warn!("[usd] document {doc} is not composed ahead of edits: {error}");
            attempts.insert(doc, std::time::Instant::now());
            continue;
        }
        let Some(host) = world.resource::<DocumentRegistry<UsdDocument>>().host(doc) else {
            continue;
        };
        if host.document().authoring_stage_is_warm() {
            continue;
        }
        attempts.insert(doc, std::time::Instant::now());
        let _span = bevy::log::info_span!("usd_warm_authoring_stage").entered();
        if let Err(error) = host.document().with_authoring_stage(|_| ()) {
            bevy::log::warn!("[usd] document {doc} is not composed ahead of edits: {error}");
        }
    }
}
