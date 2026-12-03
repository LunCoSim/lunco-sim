//! Document lifecycle commands — creation, opening, duplication, and closing.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_core::{Command, on_command};
use lunco_doc::{DocumentId, DocumentOrigin};
use lunco_doc_bevy::{CloseDocument, DocumentSaved, NewDocument, OpenFile};
use lunco_modelica_ui_core::{ClassAction, OpenClass, OpenModelicaSource};
use std::sync::Arc;

use crate::model_tabs::ModelTabs;
use crate::package_tree::PackageTreeCache;
use crate::ui::MODEL_VIEW_KIND;
use crate::ui::class_source::{ClassSourcePlan, ResolvedClassSource};
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::panels::canvas_diagram::loads::PreparedDuplicate;
use crate::ui::workbench_state::WorkbenchState;

use lunco_command_contracts::{Ack, OpId};
#[cfg(feature = "api")]
use lunco_core::ActiveCommandId;
#[cfg(feature = "api")]
use lunco_hooks::HookValue;

// ─── Command Structs ─────────────────────────────────────────────────────────

/// Request to create a new untitled Modelica model and open its tab.
///
/// Both fields default to `None` for the plain "New model" entry points
/// (File ▸ New, the package browser, the welcome screen). The URL-share
/// loader (`crate::model_share`) fires this with `source`/`name`
/// populated so a shared model reuses this exact creation + tab-open
/// path instead of duplicating it.
/// Programmatic calls receive the allocated `doc_id` in the command result;
/// opening the corresponding workbench tab remains queued on the UI thread.
#[Command(default, simulation)]
pub struct CreateNewScratchModel {
    /// Initial source. `None` → a minimal `model <name> end <name>;` stub.
    pub source: Option<String>,
    /// Display name, deduplicated against existing in-memory models.
    /// `None` → the model name parsed from `source`, else an
    /// auto-incremented "Untitled".
    pub name: Option<String>,
}

/// Duplicate a read-only (library) model into a new editable Untitled
/// document. Unassigned `source_doc_id` (`0` over the API) means the active
/// document.
#[Command(default, simulation)]
pub struct DuplicateModelFromReadOnly {
    pub source_doc_id: DocumentId,
}

/// Open the same document in a new tab (split / sibling view).
#[Command(default, window)]
pub struct OpenInNewView {
    pub doc_id: DocumentId,
}

/// Unified open command — dispatches on the URI scheme.
#[Command(default, window)]
pub struct Open {
    pub uri: String,
}

// ─── Resources ───────────────────────────────────────────────────────────────

#[derive(Resource, Default)]
pub struct CloseDialogState {
    pub pending: Vec<(DocumentId, u64)>,
    pub requested: std::collections::HashMap<(DocumentId, u64), lunco_ui::modal::ModalId>,
}

#[derive(Resource, Default)]
pub struct PendingCloseAfterSave {
    docs: std::collections::HashMap<DocumentId, Vec<u64>>,
}

impl PendingCloseAfterSave {
    pub fn queue(&mut self, doc: DocumentId, tab: u64) {
        self.docs.entry(doc).or_default().push(tab);
    }
    pub fn take(&mut self, doc: DocumentId) -> Vec<u64> {
        self.docs.remove(&doc).unwrap_or_default()
    }
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }
}

/// A VS-Code-style multi-tab close request raised from the model-tab
/// context menu. The anchor is the right-clicked tab; the scope picks
/// which *other* tabs go with it. Resolved by
/// [`resolve_tab_close_scopes`], which expands the scope into concrete
/// instance ids (using dock order from the published workbench snapshot)
/// and feeds them through the existing [`lunco_workbench_core::tabs::PendingTabCloses`]
/// pipeline — so each dirty tab still gets its Save / Don't-save prompt.
#[derive(Clone, Copy, Debug)]
pub enum TabCloseScope {
    /// Close every model tab except the anchor.
    Others,
    /// Close model tabs sitting to the right of the anchor.
    Right,
    /// Close every model tab.
    All,
    /// Close model tabs with no unsaved changes (the anchor included
    /// if it too is clean).
    Saved,
}

#[derive(Resource, Default)]
pub struct PendingTabCloseScopes {
    requests: Vec<(u64, TabCloseScope)>,
}

impl PendingTabCloseScopes {
    /// Queue a multi-close anchored on `instance`.
    pub fn push(&mut self, instance: u64, scope: TabCloseScope) {
        self.requests.push((instance, scope));
    }
}

/// State for the Dymola-style app-close save flow. When the user
/// requests exit (via API `Exit`, menu, window-X), [`request_app_close`]
/// arms this and pushes every dirty doc's tab into the existing
/// [`lunco_workbench_core::tabs::PendingTabCloses`] queue. The per-tab Save/Don't
/// save/Cancel modal infrastructure (`render_close_dialogs`) walks one
/// prompt at a time. The [`finalize_app_close`] system polls the
/// close pipeline and fires `AppExit` once all prompts resolve cleanly,
/// or disarms when the user picks Cancel anywhere.
#[derive(Resource, Default)]
pub struct AppCloseFlow {
    pub armed: bool,
    /// Exact documents whose save/discard decisions belong to this request.
    pub documents: std::collections::BTreeSet<DocumentId>,
    pub cancelled: bool,
}

fn dirty_documents(world: &World) -> Result<Vec<(DocumentId, String)>, String> {
    let workspace = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .ok_or("Workspace document state is unavailable; normal close is held to preserve edits")?;
    Ok(workspace
        .documents()
        .iter()
        .filter(|entry| entry.has_unsaved_changes())
        .map(|entry| (entry.id, entry.origin.display_name()))
        .collect())
}

pub(super) fn workspace_close_guard(
    world: &World,
) -> Option<lunco_workbench_core::app_close::AppCloseBlocker> {
    let tabs = world.get_resource::<ModelTabs>();
    let message = match dirty_documents(world) {
        Err(error) => error,
        Ok(documents) => {
            let (_, title) = documents.iter().find(|(doc, _)| {
                !tabs.is_some_and(|tabs| tabs.iter().any(|(_, view)| view.doc == *doc))
            })?;
            format!(
                "Save or explicitly close unsaved document '{title}' in Twin files before exiting."
            )
        }
    };
    Some(lunco_workbench_core::app_close::AppCloseBlocker {
        message,
        reveal: |world| {
            world.trigger(lunco_workbench_core::commands::FocusPanel {
                id: lunco_workbench_browser::TWIN_BROWSER_PANEL_ID
                    .as_str()
                    .into(),
            })
        },
    })
}

/// Admit normal application close after registered guards, then use the owned
/// model-view close prompts. The final boundary rechecks all document domains.
pub fn request_app_close(world: &mut World) {
    if block_app_close(world) {
        return;
    }
    if world
        .get_resource::<AppCloseFlow>()
        .map(|f| f.armed)
        .unwrap_or(false)
    {
        // Already in progress — re-clicking X just lets the existing
        // sequential prompt continue. Avoid re-queueing tabs.
        return;
    }
    let dirty = match dirty_documents(world) {
        Ok(documents) => documents,
        Err(error) => {
            bevy::log::warn!("[AppClose] {error}");
            return;
        }
    };
    let dirty_tabs: Vec<(DocumentId, u64)> = world
        .get_resource::<ModelTabs>()
        .map(|tabs| {
            dirty
                .iter()
                .filter_map(|(doc, _)| {
                    tabs.iter()
                        .filter(|(_, view)| view.doc == *doc)
                        .min_by_key(|(tab, _)| *tab)
                        .map(|(tab, _)| (*doc, tab))
                })
                .collect()
        })
        .unwrap_or_default();
    if dirty_tabs.is_empty() {
        fire_app_exit(world);
        return;
    }
    bevy::log::info!(
        "[AppClose] {} dirty tab(s) — prompting before exit",
        dirty_tabs.len()
    );
    if let Some(mut flow) = world.get_resource_mut::<AppCloseFlow>() {
        flow.armed = true;
        flow.cancelled = false;
        flow.documents = dirty_tabs.iter().map(|(doc, _)| *doc).collect();
    }
    // Push tabs into the workbench's per-tab close queue. The existing
    // `drain_pending_tab_closes` system will detect dirty docs and
    // enqueue Save/Don't save/Cancel modals through `render_close_dialogs`.
    if let Some(mut pending) =
        world.get_resource_mut::<lunco_workbench_core::tabs::PendingTabCloses>()
    {
        for (_doc, tab) in dirty_tabs {
            pending.push(lunco_workbench_core::TabId::Instance {
                kind: MODEL_VIEW_KIND,
                instance: tab,
            });
        }
    }
}

fn block_app_close(world: &mut World) -> bool {
    if let Some(blocker) = world
        .get_resource::<lunco_workbench_core::app_close::AppCloseGuards>()
        .and_then(|guards| guards.check(world))
    {
        bevy::log::warn!("[AppClose] unapplied editor changes: {}", blocker.message);
        world.trigger(lunco_telemetry_core::TelemetryEvent {
            name: "app-close-draft-blocked".into(),
            source: 0,
            severity: lunco_telemetry_core::Severity::Warning,
            data: lunco_telemetry_core::TelemetryValue::String(blocker.message),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
        (blocker.reveal)(world);
        if let Some(mut flow) = world.get_resource_mut::<AppCloseFlow>()
            && flow.armed
        {
            flow.cancelled = true;
        }
        return true;
    }
    false
}

fn fire_app_exit(world: &mut World) {
    if block_app_close(world) {
        return;
    }
    match dirty_documents(world) {
        Ok(documents) if documents.is_empty() => {}
        Ok(_) => {
            request_app_close(world);
            return;
        }
        Err(error) => {
            bevy::log::warn!("[AppClose] {error}");
            return;
        }
    }
    cancel_inflight_runs(world);
    if let Some(mut messages) =
        world.get_resource_mut::<bevy::ecs::message::Messages<bevy::app::AppExit>>()
    {
        bevy::log::info!("[AppClose] no dirty docs — exiting");
        messages.write(bevy::app::AppExit::Success);
    }
}

/// Signal every in-flight experiment to cancel before the graceful app exit.
/// Workers stop at their next solver-step or compile boundary; the normal
/// lifecycle remains responsible for reporting a worker that does not stop.
pub(crate) fn cancel_inflight_runs(world: &World) {
    if let Some(pending) = world.get_resource::<lunco_modelica_runner::PendingHandles>() {
        if !pending.0.is_empty() {
            bevy::log::info!(
                "[AppClose] cancelling {} in-flight run(s) before exit",
                pending.0.len()
            );
            for handle in &pending.0 {
                handle.cancel();
            }
        }
    }
}

/// Intercept the window's X-button close request. Bevy's default
/// behaviour is "close immediately" when `Window::close_when_requested`
/// is true; we set that to `false` (in `bin/lunica.rs`) so this system
/// runs first and can route through the save-prompt flow.
pub fn on_window_close_requested(
    mut events: bevy::ecs::message::MessageReader<bevy::window::WindowCloseRequested>,
    mut commands: Commands,
) {
    if events.is_empty() {
        return;
    }
    // Drain — we don't need per-window info; one request triggers the
    // app-wide close flow.
    let _ = events.read().count();
    commands.queue(|world: &mut World| {
        request_app_close(world);
    });
}

/// Finalizer: after every captured document's Save/Don't-save decision,
/// wait for exact document retirement before `AppExit`. Explicit cancellation
/// or a failed save disarms the request and keeps its remaining documents open.
pub fn finalize_app_close(
    flow: Option<ResMut<AppCloseFlow>>,
    close_dialogs: Option<ResMut<CloseDialogState>>,
    pending_save_close: Option<ResMut<PendingCloseAfterSave>>,
    modals: Option<ResMut<lunco_ui::modal::ModalQueue>>,
    pending_tab_closes: Option<Res<lunco_workbench_core::tabs::PendingTabCloses>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut commands: Commands,
) {
    let Some(mut flow) = flow else { return };
    if !flow.armed {
        return;
    }
    if flow.cancelled {
        let mut modals = modals;
        if let Some(mut dialogs) = close_dialogs {
            dialogs
                .pending
                .retain(|(doc, _)| !flow.documents.contains(doc));
            let cancelled: Vec<_> = dialogs
                .requested
                .keys()
                .filter(|(doc, _)| flow.documents.contains(doc))
                .copied()
                .collect();
            for key in cancelled {
                if let Some(id) = dialogs.requested.remove(&key)
                    && let Some(modals) = modals.as_mut()
                {
                    modals.cancel(id);
                }
            }
        }
        if let Some(mut pending) = pending_save_close {
            pending.docs.retain(|doc, _| !flow.documents.contains(doc));
        }
        flow.armed = false;
        flow.documents.clear();
        bevy::log::info!("[AppClose] cancelled — staying open");
        return;
    }
    // Wait for the full pipeline to drain:
    //   PendingTabCloses → CloseDialogState.pending → .requested → outcome.
    let tabs_pending = pending_tab_closes
        .as_ref()
        .map(|p| !p.is_empty())
        .unwrap_or(false);
    let modals_settled = close_dialogs
        .as_ref()
        .map(|d| d.pending.is_empty() && d.requested.is_empty())
        .unwrap_or(true);
    let saves_done = pending_save_close
        .as_ref()
        .map(|p| p.is_empty())
        .unwrap_or(true);
    if tabs_pending || !modals_settled || !saves_done {
        return;
    }
    let Some(workspace) = workspace else {
        bevy::log::warn!("[AppClose] workspace document state is unavailable; close held");
        return;
    };
    // A decision is complete only when its document's close has committed.
    // Modal disappearance and a save acknowledgement are not retirement.
    if flow
        .documents
        .iter()
        .any(|doc| workspace.document(*doc).is_some())
    {
        return;
    }
    bevy::log::info!("[AppClose] all prompts resolved — exiting");
    flow.armed = false;
    flow.documents.clear();
    commands.queue(|world: &mut World| fire_app_exit(world));
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Append a suffix inside a quoted Modelica token. The parser validates the
/// resulting class declaration; explicit unquoted input is never normalized.
fn modelica_name_with_suffix(name: &str, suffix: &str) -> String {
    match name
        .strip_prefix('\'')
        .and_then(|_| name.strip_suffix('\''))
    {
        Some(prefix) => format!("{prefix}{suffix}'"),
        None => format!("{name}{suffix}"),
    }
}

/// CQ-111: pick a workspace-unique display name. Starts from `base`; while
/// the name collides with an existing in-memory model it appends a numeric
/// suffix (`Base`, `Base2`, `Base3`, …), matching the historic dedup scheme.
fn unique_in_memory_name(cache: &PackageTreeCache, base: &str) -> String {
    let taken: std::collections::HashSet<&str> = cache
        .in_memory_models
        .iter()
        .map(|e| e.display_name.as_str())
        .collect();
    let mut name = base.to_string();
    let mut n: u32 = 2;
    while taken.contains(name.as_str()) {
        name = modelica_name_with_suffix(base, &n.to_string());
        n += 1;
    }
    name
}

/// CQ-111: tear down a single model tab. Triggers the workbench
/// [`lunco_workbench_core::commands::CloseTab`], drops the tab from [`ModelTabs`] and the
/// canvas diagram state. Caller is responsible for the post-close
/// `count_for_doc` / [`CloseDocument`] check (its placement differs per
/// site). Runs inside a `&mut World` closure.
fn close_model_tab(world: &mut World, tab_id: u64) {
    world
        .commands()
        .trigger(lunco_workbench_core::commands::CloseTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });
    if let Some(mut tabs) = world.get_resource_mut::<ModelTabs>() {
        tabs.close_tab(tab_id);
    }
    if let Some(mut state) =
        world.get_resource_mut::<crate::ui::panels::canvas_diagram::CanvasDiagramState>()
    {
        state.drop_tab(tab_id);
    }
}

// ─── Observers ───────────────────────────────────────────────────────────────

fn create_new_scratch_model(
    request: &CreateNewScratchModel,
    replication: Option<&lunco_workspace::ReplicationOwner>,
    registry: &mut ModelicaDocuments,
    cache: &mut PackageTreeCache,
    model_tabs: &mut ModelTabs,
    workbench: &mut WorkbenchState,
    workspace: &mut lunco_workspace::WorkspaceResource,
    commands: &mut Commands,
) -> DocumentId {
    let req_source = request.source.clone();
    let req_name = request.name.clone();

    // Base name: explicit request name → else the model name parsed from
    // the supplied source → else "Untitled". Then dedup with a numeric
    // suffix ("Untitled", "Untitled2", … — matching the prior scheme).
    let base = req_name
        .or_else(|| {
            req_source
                .as_deref()
                .and_then(lunco_modelica_ast::ast_extract::extract_model_name)
        })
        .unwrap_or_else(|| "Untitled".to_string());
    let name = unique_in_memory_name(&cache, &base);

    let source = req_source.unwrap_or_else(|| format!("model {name}\nend {name};\n"));
    let mem_id = format!("mem://{name}");
    let doc_id = lunco_modelica_core::doc_ops::allocate_scratch_document(
        registry,
        Some(&mut workspace.0),
        replication,
        source.clone(),
        name.clone(),
    );

    cache.in_memory_models.retain(|e| e.id != mem_id);
    cache
        .in_memory_models
        .push(lunco_modelica_index::package_tree::types::InMemoryEntry {
            display_name: name,
            id: mem_id,
            doc: doc_id,
        });

    let source_arc: Arc<str> = source.into();
    workbench.editor_buffer = source_arc.to_string();

    workspace.active_document = Some(doc_id);

    let tab_id = model_tabs.ensure_for(doc_id, None);
    commands.trigger(lunco_workbench_core::commands::OpenTab {
        kind: MODEL_VIEW_KIND.as_str().to_owned(),
        instance: tab_id,
    });
    doc_id
}

#[cfg(feature = "api")]
#[on_command(CreateNewScratchModel)]
pub fn on_create_new_scratch_model(
    trigger: On<CreateNewScratchModel>,
    mut registry: ResMut<ModelicaDocuments>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut cache: ResMut<PackageTreeCache>,
    mut model_tabs: ResMut<ModelTabs>,
    mut workbench: ResMut<WorkbenchState>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    results: Option<ResMut<lunco_core::CommandResults>>,
) {
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let doc_id = create_new_scratch_model(
        trigger.event(),
        replication.as_ref(),
        &mut registry,
        &mut cache,
        &mut model_tabs,
        &mut workbench,
        &mut workspace,
        &mut commands,
    );
    if let (Some(command_id), Some(mut results)) =
        (active_id.as_ref().and_then(|active| active.get()), results)
    {
        results.record(
            command_id,
            Ok(Ack::with_data(
                OpId::new(),
                HookValue::map([("doc_id", HookValue::Int(doc_id.raw() as i64))]),
            )),
        );
    }
}

#[cfg(not(feature = "api"))]
#[on_command(CreateNewScratchModel)]
pub fn on_create_new_scratch_model(
    trigger: On<CreateNewScratchModel>,
    mut registry: ResMut<ModelicaDocuments>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut cache: ResMut<PackageTreeCache>,
    mut model_tabs: ResMut<ModelTabs>,
    mut workbench: ResMut<WorkbenchState>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    mut commands: Commands,
) {
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    create_new_scratch_model(
        trigger.event(),
        replication.as_ref(),
        &mut registry,
        &mut cache,
        &mut model_tabs,
        &mut workbench,
        &mut workspace,
        &mut commands,
    );
}

#[on_command(DuplicateModelFromReadOnly)]
pub fn on_duplicate_model_from_read_only(
    trigger: On<DuplicateModelFromReadOnly>,
    registry: ResMut<ModelicaDocuments>,
    mut cache: ResMut<PackageTreeCache>,
    mut model_tabs: ResMut<ModelTabs>,
    mut openings: ResMut<crate::ui::document_openings::DocumentOpenings>,
    mut bus: ResMut<lunco_status_core::status_bus::StatusBus>,
    mut console: ResMut<lunco_ui::log::LogBuffer>,
    mut commands: Commands,
    mut egui_q: Query<&mut bevy_egui::EguiContext>,
    mut workspace: Option<ResMut<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
) {
    // Unassigned ⇒ the active document, so one verb serves the tab context
    // menu and the API.
    let source_doc = match trigger.event().source_doc_id {
        raw if raw.is_unassigned() => {
            let Some(active) = workspace.as_ref().and_then(|ws| ws.active_document) else {
                console.error("Duplicate failed: no active document");
                commands.trigger(lunco_core::RuntimeError {
                    name: "modelica-duplicate-failed".into(),
                    message: "Duplicate failed: no active document".into(),
                });
                return;
            };
            active
        }
        raw => raw,
    };

    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let source_pin = lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
        source_doc,
        workspace.as_deref().map(|workspace| &workspace.0),
    );
    let source_pin = match source_pin {
        Ok(pin)
            if pin.is_current(
                workspace.as_deref().map(|workspace| &workspace.0),
                replication.as_ref(),
            ) =>
        {
            pin
        }
        _ => {
            commands.trigger(lunco_core::RuntimeError {
                name: "modelica-duplicate-cancelled".into(),
                message: "Duplicate source runtime owner retired".into(),
            });
            return;
        }
    };
    let (source_full, origin_class_short, origin_fqn) = {
        let Some(host) = registry.host(source_doc) else {
            console.error("Duplicate failed: source doc not found in registry");
            commands.trigger(lunco_core::RuntimeError {
                name: "modelica-duplicate-failed".into(),
                message: "Duplicate failed: source document is not resident".into(),
            });
            return;
        };
        let doc = host.document();
        // Duplicate the drilled-in class, or the top-level class when no
        // drill-in is selected, preserving its authored `within` scope.
        let fqn = model_tabs.drilled_class_for_doc(source_doc);
        let top_short = doc
            .strict_ast()
            .as_ref()
            .and_then(|ast| ast.classes.iter().next().map(|(n, _)| n.clone()))
            .or_else(|| {
                fqn.as_ref().and_then(|q| {
                    lunco_modelica_ast::modelica_path_parts(q)
                        .into_iter()
                        .next()
                })
            })
            .unwrap_or_else(|| doc.origin().display_name());
        // Target qualified name = drilled class if drilled, else the
        // top-level class. `build_duplicate_source` pops its last segment
        // for the `within` clause, so a top-level target (no dot) yields
        // no `within` — exactly right for copying a whole package/model.
        let origin_fqn = fqn.unwrap_or_else(|| match doc.index().within_path.as_deref() {
            Some(package) if !package.is_empty() => format!("{package}.{top_short}"),
            _ => top_short.clone(),
        });
        let origin_short = lunco_modelica_ast::modelica_path_parts(&origin_fqn)
            .pop()
            .unwrap_or(top_short);
        (doc.source_arc(), origin_short, origin_fqn)
    };

    let base_name = modelica_name_with_suffix(&origin_class_short, "Copy");
    let name = unique_in_memory_name(&cache, &base_name);

    let target = match workspace.as_deref() {
        Some(workspace) => workspace.new_document_runtime_owner(replication.as_ref()),
        None => match replication.as_ref() {
            Some(owner @ lunco_workspace::ReplicationOwner::Twin { .. }) => {
                lunco_workspace::DocumentRuntimeOwner::Replicated(owner.clone())
            }
            _ => lunco_workspace::DocumentRuntimeOwner::Application,
        },
    };
    let doc_id = registry.reserve_id();
    if let Some(workspace) = workspace.as_deref_mut() {
        lunco_modelica_core::doc_ops::register_document_context(
            &mut workspace.0,
            doc_id,
            DocumentOrigin::untitled(name.clone()),
            target.clone(),
            false,
        );
    }

    let mem_id = format!("mem://{name}");
    cache.in_memory_models.retain(|e| e.id != mem_id);
    cache
        .in_memory_models
        .push(lunco_modelica_index::package_tree::types::InMemoryEntry {
            display_name: name.clone(),
            id: mem_id,
            doc: doc_id,
        });
    let tab_id = model_tabs.ensure_for(doc_id, None);
    if let Some(tab) = model_tabs.get_mut(tab_id) {
        tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
    }
    commands.trigger(lunco_workbench_core::commands::OpenTab {
        kind: MODEL_VIEW_KIND.as_str().to_owned(),
        instance: tab_id,
    });

    let name_for_task = name.clone();
    let origin_fqn_for_task = origin_fqn;
    let source_for_task = ResolvedClassSource::from_resident(source_full, source_pin.clone());
    let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
        PreparedDuplicate::build(doc_id, name_for_task, &origin_fqn_for_task, source_for_task)
    });

    let busy = bus.begin(
        lunco_status_core::status_bus::BusyScope::Document(doc_id.0),
        "duplicate",
        format!("Duplicating {origin_class_short} → {name}"),
    );
    openings.insert(
        doc_id,
        crate::ui::document_openings::OpeningState::Duplicate(
            crate::ui::panels::canvas_diagram::DuplicateBinding {
                display_name: name.clone(),
                origin_short: origin_class_short.clone(),
                task,
                target,
                source_pin: Some(source_pin),
                busy,
            },
        ),
    );
    console.info(format!(
        "Duplicating `{origin_class_short}` -> `{name}` (building...)"
    ));
    for mut ctx in egui_q.iter_mut() {
        ctx.get_mut().request_repaint();
    }
}

#[on_command(OpenClass)]
pub fn on_open_class(
    trigger: On<OpenClass>,
    mut commands: Commands,
    registry: Res<ModelicaDocuments>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
) {
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let workspace = workspace.as_deref().map(|workspace| &workspace.0);
    let qualified = trigger.qualified.clone();
    match &trigger.action {
        ClassAction::View => {
            let admission =
                lunco_workspace::FileDocumentAdmission::capture(workspace, replication.as_ref());
            commands.queue(move |world: &mut World| {
                crate::ui::panels::canvas_diagram::drill_into_class(world, &qualified, admission);
            });
        }
        ClassAction::Duplicate { name } => {
            let plan =
                ClassSourcePlan::capture(&qualified, &registry, workspace, replication.as_ref());
            let target = match workspace {
                Some(workspace) => workspace.new_document_runtime_owner(replication.as_ref()),
                None => match replication {
                    Some(owner @ lunco_workspace::ReplicationOwner::Twin { .. }) => {
                        lunco_workspace::DocumentRuntimeOwner::Replicated(owner)
                    }
                    _ => lunco_workspace::DocumentRuntimeOwner::Application,
                },
            };
            let name = name.clone();
            commands.queue(move |world: &mut World| {
                spawn_duplicate_class_task(world, qualified, name, plan, target)
            });
        }
    }
}

fn spawn_duplicate_class_task(
    world: &mut World,
    qualified: String,
    name_hint: String,
    plan: ClassSourcePlan,
    target: lunco_workspace::DocumentRuntimeOwner,
) {
    let replication = lunco_core_session::current_replication_owner_in(world);
    let workspace = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .map(|workspace| &workspace.0);
    if !target.is_current(workspace, replication.as_ref()) {
        world.commands().trigger(lunco_core::RuntimeError {
            name: "modelica-duplicate-cancelled".into(),
            message: "Duplicate cancelled before dispatch: its originating target owner retired"
                .into(),
        });
        return;
    }
    let origin_short = lunco_modelica_ast::modelica_path_parts(&qualified)
        .pop()
        .unwrap_or_else(|| qualified.clone());

    let base_name = if name_hint.is_empty() {
        modelica_name_with_suffix(&origin_short, "Copy")
    } else {
        name_hint
    };
    let name = unique_in_memory_name(world.resource::<PackageTreeCache>(), &base_name);

    let doc_id = world.resource_mut::<ModelicaDocuments>().reserve_id();
    if let Some(mut workspace) = world.get_resource_mut::<lunco_workspace::WorkspaceResource>() {
        lunco_modelica_core::doc_ops::register_document_context(
            &mut workspace.0,
            doc_id,
            DocumentOrigin::untitled(name.clone()),
            target.clone(),
            false,
        );
    }
    let mem_id = format!("mem://{name}");
    {
        let mut cache = world.resource_mut::<PackageTreeCache>();
        cache.in_memory_models.retain(|e| e.id != mem_id);
        cache
            .in_memory_models
            .push(lunco_modelica_index::package_tree::types::InMemoryEntry {
                display_name: name.clone(),
                id: mem_id,
                doc: doc_id,
            });
    }
    let tab_id = {
        let mut model_tabs = world.resource_mut::<ModelTabs>();
        let tab_id = model_tabs.ensure_for(doc_id, None);
        if let Some(tab) = model_tabs.get_mut(tab_id) {
            tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
        }
        tab_id
    };
    world
        .commands()
        .trigger(lunco_workbench_core::commands::OpenTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });

    let qualified_for_task = qualified.clone();
    let name_for_task = name.clone();
    let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
        let source = plan.resolve().await?;
        PreparedDuplicate::build(doc_id, name_for_task, &qualified_for_task, source)
    });

    let busy = world
        .resource_mut::<lunco_status_core::status_bus::StatusBus>()
        .begin(
            lunco_status_core::status_bus::BusyScope::Document(doc_id.0),
            "duplicate",
            format!("Opening {qualified} → {name}"),
        );
    world
        .resource_mut::<crate::ui::document_openings::DocumentOpenings>()
        .insert(
            doc_id,
            crate::ui::document_openings::OpeningState::Duplicate(
                crate::ui::panels::canvas_diagram::DuplicateBinding {
                    display_name: name.clone(),
                    origin_short,
                    task,
                    target,
                    source_pin: None,
                    busy,
                },
            ),
        );
    world
        .resource_mut::<lunco_ui::log::LogBuffer>()
        .info(format!(
            "Opening class `{qualified}` -> editable `{name}` (building...)"
        ));
}

#[on_command(OpenInNewView)]
pub fn on_open_in_new_view(trigger: On<OpenInNewView>, mut commands: Commands) {
    let doc = trigger.event().doc_id;
    commands.queue(move |world: &mut World| {
        let drilled = world
            .get_resource::<ModelTabs>()
            .and_then(|t| t.drilled_class_for_doc(doc));
        let new_id = world.resource_mut::<ModelTabs>().open_new(doc, drilled);
        world
            .commands()
            .trigger(lunco_workbench_core::commands::OpenTab {
                kind: MODEL_VIEW_KIND.as_str().to_owned(),
                instance: new_id,
            });
    });
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct ModelicaFileOpenContext<'w> {
    registry: Res<'w, ModelicaDocuments>,
    workspace: Option<Res<'w, lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<'w, lunco_core_session::ClientConnection>>,
    replica: Option<Res<'w, lunco_core_session::ReplicatedScene>>,
    schemes: Option<Res<'w, lunco_assets_core::SchemeRegistry>>,
    roots: Option<Res<'w, lunco_assets_core::TwinRoots>>,
}

#[on_command(OpenFile)]
pub(super) fn on_open_file(
    trigger: On<OpenFile>,
    mut commands: Commands,
    context: ModelicaFileOpenContext,
) {
    queue_open_modelica_file(trigger.path.clone(), None, &mut commands, context);
}

#[on_command(OpenModelicaSource)]
pub(super) fn on_open_modelica_source(
    trigger: On<OpenModelicaSource>,
    mut commands: Commands,
    context: ModelicaFileOpenContext,
) {
    queue_open_modelica_file(
        trigger.source.clone(),
        trigger.class.clone(),
        &mut commands,
        context,
    );
}

fn queue_open_modelica_file(
    path: String,
    class: Option<String>,
    commands: &mut Commands,
    context: ModelicaFileOpenContext,
) {
    let schemes = context.schemes.as_deref().cloned();
    let roots = context.roots.as_deref().cloned();
    let replication = lunco_core_session::current_replication_owner(
        context.connection.as_deref(),
        context.replica.as_deref(),
    );
    let admission = crate::ui::document_openings::FileOpenAdmission::capture(
        &context.registry,
        context.workspace.as_deref().map(|workspace| &workspace.0),
        replication.as_ref(),
    );
    commands.queue(move |world: &mut World| {
        // `mem://` lookups need the in-memory cache to resolve a
        // DocumentId; tree-id parser can't see it, so handle here.
        if let Some(name) = path.strip_prefix("mem://") {
            focus_in_memory_doc(world, name);
            return;
        }
        let native_file_path = match lunco_storage::file_uri_to_path(&path) {
            Ok(path) => path,
            Err(error) => {
                let message = format!("Modelica file open refused: {error}");
                bevy::log::warn!("[OpenFile] {message}");
                world.commands().trigger(lunco_core::RuntimeError {
                    name: "modelica-file-open-failed".to_owned(),
                    message,
                });
                return;
            }
        };
        let filesystem_path = native_file_path
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new(&path));
        // A filesystem USD path can look like a Modelica tree id to the
        // permissive ClassRef parser (especially when it contains slashes).
        // Let the USD OpenFile observer own those extensions; otherwise an
        // assembly inspection opens a bogus Modelica document, switches the
        // active editor, and reports a misleading parse/reload failure.
        let is_usd = filesystem_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                ["usda", "usd", "usdc"]
                    .iter()
                    .any(|usd| ext.eq_ignore_ascii_case(usd))
            });
        if is_usd {
            return;
        }

        // Native file URIs and class-tree identities use the class owner.
        // Registered asset references use the admitted file worker below.
        if let Some(native_path) = native_file_path.as_ref().filter(|_| class.is_none()) {
            if !native_path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("mo"))
            {
                return;
            }
            crate::ui::panels::package_browser::open_class(
                world,
                crate::class_ref::ClassRef::user_file(native_path.clone(), Vec::<String>::new()),
                true,
                admission,
            );
            return;
        }
        let registered_asset = match schemes
            .as_ref()
            .map(|registry| registry.recognizes(&path))
            .transpose()
        {
            Ok(registered) => registered.unwrap_or(false),
            Err(error) => {
                world.commands().trigger(lunco_core::RuntimeError {
                    name: "modelica-file-open-failed".into(),
                    message: format!("Modelica source `{path}` could not be admitted: {error}"),
                });
                return;
            }
        } && filesystem_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mo"));
        if class.is_none()
            && !registered_asset
            && let Some(class) = crate::class_ref::ClassRef::parse_tree_id(&path)
        {
            crate::ui::panels::package_browser::open_class(world, class, true, admission);
            return;
        }

        let is_modelica = filesystem_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mo"));
        if !is_modelica {
            return;
        }

        let path_buf = native_file_path.unwrap_or_else(|| std::path::PathBuf::from(&path));
        let asset_address = if registered_asset {
            match lunco_assets_core::asset_path::load_source_uri(&path, roots.as_ref()) {
                Ok(address) => Some(lunco_assets_core::asset_path::anchor_of(&address)),
                Err(error) => {
                    world.commands().trigger(lunco_core::RuntimeError {
                        name: "modelica-file-open-failed".into(),
                        message: format!("Modelica source `{path}` could not be admitted: {error}"),
                    });
                    return;
                }
            }
        } else {
            None
        };

        bevy::tasks::AsyncComputeTaskPool::get()
            .spawn(async move {
                let mut admission = admission;
                admission.resolve_residents();
                let read_result = async {
                    let native = if let Some(address) = asset_address {
                        schemes
                            .ok_or("Modelica asset scheme registry is unavailable")?
                            .local_path(&address)
                            .map_err(|error| error.to_string())?
                            .ok_or_else(|| {
                                format!(
                                    "Modelica source `{path}` has no admitted local asset source"
                                )
                            })?
                    } else {
                        path_buf.clone()
                    };
                    let (resolved, source) =
                        lunco_modelica_runtime::source_asset::read_admitted_file(
                            &native,
                            admission.file.clone(),
                        )
                        .await?;
                    if lunco_assets_core::parse_twin_uri(&path).is_some()
                        && matches!(
                            resolved.runtime,
                            lunco_workspace::DocumentRuntimeOwner::Application
                        )
                    {
                        return Err(
                            "Modelica Twin source no longer belongs to the admitted Twin lifetime"
                                .into(),
                        );
                    }
                    Ok((resolved, source))
                }
                .await;
                let _ = open_file_result_tx().send(OpenFileResult {
                    requested_path: path_buf,
                    class,
                    admission,
                    read_result,
                });
            })
            .detach();
    });
}

/// Admit an exact browser payload through the same per-document preparation
/// pipeline as file loads. The name is display only; every pick gets a fresh
/// pathless Application document and never reopens a filename identity.
#[cfg(target_arch = "wasm32")]
pub fn on_browser_modelica_file(
    trigger: On<lunco_workbench_file_dialog::PickResolved>,
    requests: Query<&lunco_workbench_file_dialog::PickInFlight>,
    mut commands: Commands,
) {
    use lunco_workbench_file_dialog::{PickFollowUp, PickedPath};
    let event = trigger.event();
    let PickedPath::BrowserFile {
        display_name,
        bytes,
    } = &event.result
    else {
        return;
    };
    if !matches!(event.follow_up, PickFollowUp::OpenFile)
        || !requests
            .get(event.request)
            .is_ok_and(|request| request.follow_up == event.follow_up)
        || !std::path::Path::new(display_name)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mo"))
    {
        return;
    }
    let display_name = display_name.clone();
    let bytes = Arc::clone(bytes);
    commands.queue(move |world: &mut World| {
        let base = std::path::Path::new(&display_name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&display_name);
        let name = unique_in_memory_name(world.resource::<PackageTreeCache>(), base);
        let document = world.resource_mut::<ModelicaDocuments>().reserve_id();
        let origin = DocumentOrigin::untitled(name.clone());
        lunco_modelica_core::doc_ops::register_document_context(
            &mut world.resource_mut::<lunco_workspace::WorkspaceResource>(),
            document,
            origin.clone(),
            lunco_workspace::DocumentRuntimeOwner::Application,
            true,
        );
        world
            .resource_mut::<PackageTreeCache>()
            .in_memory_models
            .push(lunco_modelica_index::package_tree::types::InMemoryEntry {
                display_name: name.clone(),
                id: format!("mem://{name}"),
                doc: document,
            });
        let tab = world.resource_mut::<ModelTabs>().ensure_for(document, None);
        world
            .commands()
            .trigger(lunco_workbench_core::commands::OpenTab {
                kind: MODEL_VIEW_KIND.as_str().to_owned(),
                instance: tab,
            });
        let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
            let result = std::str::from_utf8(&bytes)
                .map_err(|error| format!("Modelica file `{display_name}` is not UTF-8: {error}"))
                .map(|source| {
                    (
                        lunco_modelica_document::ModelicaDocument::with_origin(
                            document, source, origin,
                        ),
                        lunco_workspace::DocumentRuntimeOwner::Application,
                    )
                });
            (
                crate::package_tree::cache::FileLoadResult {
                    doc_id: document,
                    result,
                },
                None,
            )
        });
        let busy = world
            .resource_mut::<lunco_status_core::status_bus::StatusBus>()
            .begin(
                lunco_status_core::status_bus::BusyScope::Document(document.0),
                "opening",
                format!("Loading {name}…"),
            );
        world
            .resource_mut::<crate::ui::document_openings::DocumentOpenings>()
            .insert(
                document,
                crate::ui::document_openings::OpeningState::FileLoad {
                    display_name: name,
                    task,
                    busy,
                },
            );
    });
}

/// Lazily-initialised sender for the `OpenFile` read-result channel.
/// Direct path reads funnel results
/// here; [`drain_open_file_results`] consumes them on the Update tick.
fn open_file_result_tx() -> &'static std::sync::mpsc::Sender<OpenFileResult> {
    OPEN_FILE_RESULT_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<OpenFileResult>();
        let _ = OPEN_FILE_RESULT_RX.set(std::sync::Mutex::new(rx));
        tx
    })
}

struct OpenFileResult {
    admission: crate::ui::document_openings::FileOpenAdmission,
    requested_path: std::path::PathBuf,
    class: Option<String>,
    read_result: Result<(lunco_workspace::ResolvedFileDocument, String), String>,
}

static OPEN_FILE_RESULT_TX: std::sync::OnceLock<std::sync::mpsc::Sender<OpenFileResult>> =
    std::sync::OnceLock::new();
static OPEN_FILE_RESULT_RX: std::sync::OnceLock<
    std::sync::Mutex<std::sync::mpsc::Receiver<OpenFileResult>>,
> = std::sync::OnceLock::new();

/// Drain pending `OpenFile` reads and install them as documents.
/// Runs each tick; cheap when the queue is empty.
pub fn drain_open_file_results(world: &mut bevy::prelude::World) {
    let Some(rx_mutex) = OPEN_FILE_RESULT_RX.get() else {
        return;
    };
    let pending: Vec<OpenFileResult> = {
        let Ok(rx) = rx_mutex.lock() else {
            return;
        };
        rx.try_iter().collect()
    };
    for result in pending {
        let (resolved, source) = match result.read_result {
            Ok(result) => result,
            Err(e) => {
                let message = format!("{} read failed: {e}", result.requested_path.display());
                bevy::log::warn!("[OpenFile] {message}");
                world.commands().trigger(lunco_core::RuntimeError {
                    name: "modelica-file-open-failed".to_owned(),
                    message,
                });
                continue;
            }
        };
        let replication = lunco_core_session::current_replication_owner_in(world);
        if !resolved.runtime.is_current(
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
            replication.as_ref(),
        ) {
            let message = format!(
                "{} file open cancelled: its admitted runtime owner retired",
                resolved.path.display()
            );
            bevy::log::warn!("[OpenFile] {message}");
            world.commands().trigger(lunco_core::RuntimeError {
                name: "modelica-file-open-cancelled".to_owned(),
                message,
            });
            continue;
        }
        let path = resolved.path;
        let read_only_library = lunco_assets_runtime::library::owns_filesystem_path(&path);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Opened")
            .to_string();
        let resident = world
            .resource::<ModelicaDocuments>()
            .iter()
            .find_map(|(id, host)| {
                (host.document().origin().canonical_path() == Some(path.as_path())).then_some(id)
            })
            .or_else(|| {
                result
                    .admission
                    .resident_for_path(&path)
                    .filter(|id| world.resource::<ModelicaDocuments>().host(*id).is_some())
            });
        if let Some(document) = resident {
            let Some(host) = world.resource::<ModelicaDocuments>().host(document) else {
                continue;
            };
            let source = host.document();
            let dirty = source.is_dirty();
            let generation = source.generation_owned();
            let resident_path = source
                .origin()
                .canonical_path()
                .map(std::path::Path::to_path_buf);
            let owner = world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .and_then(|workspace| {
                    workspace
                        .document(document)
                        .map(|entry| workspace.runtime_owner_for(entry))
                });
            if let Err(reason) = result.admission.validate_resident(
                document,
                resident_path.as_deref(),
                owner.as_ref(),
                generation,
                dirty,
                &resolved.runtime,
            ) {
                let message = format!("File reopen {document} refused: {reason}");
                bevy::log::warn!("[OpenFile] {message}");
                world.commands().trigger(lunco_core::RuntimeError {
                    name: "modelica-file-open-failed".to_owned(),
                    message,
                });
                continue;
            }
        }
        let mut registry = world.resource_mut::<ModelicaDocuments>();
        // Canonical source identity reuses one document. Same-owner dirty
        // source is preserved; a clean reopen installs the newly read revision.
        let doc_id = match resident {
            Some(doc) => {
                let dirty = registry.host(doc).is_some_and(|h| h.document().is_dirty());
                if dirty {
                    // Unsaved edits outrank disk — reloading would destroy work
                    // undo cannot recover. The user keeps theirs; disk and memory
                    // now disagree and that MUST reach the user, not just a log.
                    bevy::log::warn!(
                        "[OpenFile] {} has unsaved edits — keeping them; disk NOT reloaded",
                        path.display()
                    );
                } else if let Some(host) = registry.host_mut(doc) {
                    // `reload_base`, NOT `checkpoint_source`: a disk re-read is not
                    // a user edit. `checkpoint_source` routes through
                    // `DocumentHost::apply`, which pushes an inverse onto the UNDO
                    // STACK and journals it — so Ctrl+Z after a re-open would
                    // "undo" the reload and hand back pre-reload text that no
                    // longer matches disk, leaving the document dirty with stale
                    // content. `reload_base` uses the document's typed source
                    // lowering without the user-edit origin guard, keeps the
                    // generation/op ring coherent, and does not touch host undo.
                    // Same semantics as USD's re-open.
                    lunco_doc::FileBacked::reload_base(host.document_mut(), &source);
                    if read_only_library {
                        host.document_mut().set_origin(DocumentOrigin::File {
                            path: path.clone(),
                            writable: false,
                        });
                    }
                    registry.mark_changed(doc);
                }
                doc
            }
            None => {
                registry
                    .open_file_with_writable(path.clone(), source, !read_only_library)
                    .0
            }
        };
        let resident_dirty = registry
            .host(doc_id)
            .is_some_and(|host| host.document().is_dirty());
        drop(registry);
        if let Some(mut workspace) = world.get_resource_mut::<lunco_workspace::WorkspaceResource>()
        {
            let origin = DocumentOrigin::File {
                path: path.clone(),
                writable: !read_only_library,
            };
            lunco_modelica_core::doc_ops::register_document_context(
                &mut workspace,
                doc_id,
                origin,
                resolved.runtime,
                resident_dirty,
            );
        }
        let mut tabs = world.resource_mut::<ModelTabs>();
        let tab_id = tabs.ensure_for(doc_id, result.class);
        if let Some(tab) = tabs.get_mut(tab_id) {
            tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
        }
        world
            .commands()
            .trigger(lunco_workbench_core::commands::OpenTab {
                kind: MODEL_VIEW_KIND.as_str().to_owned(),
                instance: tab_id,
            });
        bevy::log::info!("[OpenFile] opened `{}` as `{}`", path.display(), stem);
    }
}

pub fn focus_in_memory_doc(world: &mut World, name: &str) {
    let target_id = format!("mem://{}", name);
    let cache = world.resource::<PackageTreeCache>();
    let entry = cache
        .in_memory_models
        .iter()
        .find(|e| e.id == target_id)
        .map(|e| e.doc);
    let Some(doc_id) = entry else {
        bevy::log::warn!(
            "[OpenFile] no Untitled doc named `{}` (mem:// requires an existing tab)",
            name
        );
        return;
    };
    let tab_id = world.resource_mut::<ModelTabs>().ensure_for(doc_id, None);
    world
        .commands()
        .trigger(lunco_workbench_core::commands::OpenTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });
}

#[on_command(Open)]
pub fn on_open(trigger: On<Open>, mut commands: Commands) {
    let uri = trigger.event().uri.clone();
    if uri.is_empty() {
        bevy::log::warn!("[Open] empty uri");
        return;
    }

    if lunco_assets_core::has_scheme(&uri) {
        commands.trigger(OpenFile { path: uri });
        return;
    }

    let looks_like_qualified_name = uri.contains('.') && !uri.contains('/') && !uri.contains('\\');
    if looks_like_qualified_name {
        // A bare qualified name (e.g. `Library.Examples.Sample`)
        // is an "open as my editable copy" request — dispatch as a duplicate
        // with an empty name so the handler derives the default `<short>Copy`.
        commands.trigger(OpenClass {
            qualified: uri,
            action: ClassAction::Duplicate {
                name: String::new(),
            },
        });
        return;
    }

    commands.trigger(OpenFile { path: uri });
}

pub fn on_document_closed_cleanup(
    trigger: On<CloseDocument>,
    mut openings: ResMut<crate::ui::document_openings::DocumentOpenings>,
    mut dialogs: ResMut<CloseDialogState>,
    mut modals: ResMut<lunco_ui::modal::ModalQueue>,
    mut pending_save_close: ResMut<PendingCloseAfterSave>,
    mut model_tabs: ResMut<ModelTabs>,
    mut cache: ResMut<PackageTreeCache>,
    mut workbench: ResMut<WorkbenchState>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    mut doc_pins: Option<ResMut<crate::ui::doc_pin::DocPinState>>,
    mut drafts: Option<ResMut<lunco_modelica_runner::ExperimentDrafts>>,
    mut canvas_state: Option<ResMut<crate::ui::panels::canvas_diagram::CanvasDiagramState>>,
    mut commands: Commands,
) {
    let doc = trigger.event().doc_id;
    retire_editor_document_work(
        doc,
        &mut openings,
        &mut dialogs,
        &mut modals,
        &mut pending_save_close,
    );
    retire_document_views(
        doc,
        &mut model_tabs,
        canvas_state.as_deref_mut(),
        &mut commands,
    );
    cache.in_memory_models.retain(|e| e.doc != doc);
    // TODO(backlog): this active_document reset is generic workspace behavior that
    // belongs in a lunco-workspace CloseDocument observer (the StatusBus and
    // DocumentDiagnostics halves were already re-homed). Trap for the split:
    // `editor_buffer.clear()` is conditioned on `active_document == Some(doc)`, so
    // a naive observer split races on observer ordering — the workspace observer
    // clearing active_document first would make this condition never fire. See the
    // engineering-backlog doc in docs/architecture (CloseDocument observer re-homing).
    if workspace.active_document == Some(doc) {
        workspace.active_document = None;
        workbench.editor_buffer.clear();
    }
    if let Some(pins) = doc_pins.as_mut() {
        pins.forget(doc);
    }
    // Setup drafts belong to the document; completed runs belong to history.
    if let Some(d) = drafts.as_mut() {
        d.forget_doc(doc);
    }
}

/// A scene projection may retire its generated document without a user close
/// command. The registry lifecycle event closes its editor views as well.
pub fn retire_closed_document_views(
    trigger: On<lunco_doc_bevy::DocumentClosed>,
    mut model_tabs: ResMut<ModelTabs>,
    mut canvas_state: Option<ResMut<crate::ui::panels::canvas_diagram::CanvasDiagramState>>,
    mut commands: Commands,
) {
    retire_document_views(
        trigger.doc,
        &mut model_tabs,
        canvas_state.as_deref_mut(),
        &mut commands,
    );
}

fn retire_document_views(
    document: DocumentId,
    tabs: &mut ModelTabs,
    canvas: Option<&mut crate::ui::panels::canvas_diagram::CanvasDiagramState>,
    commands: &mut Commands,
) {
    for instance in tabs.close_all_for_doc(document) {
        commands.trigger(lunco_workbench_core::commands::CloseTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance,
        });
    }
    if let Some(canvas) = canvas {
        canvas.drop_doc(document);
    }
}

/// Cancel work and prompts before retiring their editor document.
fn retire_editor_document_work(
    doc: DocumentId,
    openings: &mut crate::ui::document_openings::DocumentOpenings,
    dialogs: &mut CloseDialogState,
    modals: &mut lunco_ui::modal::ModalQueue,
    pending_save_close: &mut PendingCloseAfterSave,
) {
    drop(openings.cancel(doc));
    pending_save_close.take(doc);
    dialogs.pending.retain(|(pending, _)| *pending != doc);
    dialogs.requested.retain(|(pending, _), id| {
        if *pending == doc {
            modals.cancel(*id);
            false
        } else {
            true
        }
    });
}

fn cancel_pending_save_close(
    doc: DocumentId,
    pending: &mut PendingCloseAfterSave,
    flow: &mut AppCloseFlow,
) {
    if !pending.take(doc).is_empty() && flow.armed && flow.documents.contains(&doc) {
        flow.cancelled = true;
    }
}

pub(super) fn on_close_save_failed(
    event: On<lunco_doc_bevy::DocumentSaveFailed>,
    mut pending: ResMut<PendingCloseAfterSave>,
    mut flow: ResMut<AppCloseFlow>,
) {
    cancel_pending_save_close(event.doc, &mut pending, &mut flow);
}

pub(super) fn on_close_picker_cancelled(
    event: On<lunco_workbench_file_dialog::PickCancelled>,
    mut pending: ResMut<PendingCloseAfterSave>,
    mut flow: ResMut<AppCloseFlow>,
) {
    if let lunco_workbench_file_dialog::PickFollowUp::SaveAs(doc) = event.follow_up {
        cancel_pending_save_close(doc, &mut pending, &mut flow);
    }
}

pub(super) fn on_close_picker_unsupported(
    event: On<lunco_workbench_file_dialog::PickUnsupported>,
    pickers: Query<&lunco_workbench_file_dialog::PickInFlight>,
    mut pending: ResMut<PendingCloseAfterSave>,
    mut flow: ResMut<AppCloseFlow>,
) {
    if let Ok(picker) = pickers.get(event.request)
        && let lunco_workbench_file_dialog::PickFollowUp::SaveAs(doc) = picker.follow_up
    {
        cancel_pending_save_close(doc, &mut pending, &mut flow);
    }
}

pub fn finish_close_after_save(
    trigger: On<DocumentSaved>,
    pending: Option<ResMut<PendingCloseAfterSave>>,
    flow: Option<Res<AppCloseFlow>>,
    mut commands: Commands,
) {
    let Some(mut pending) = pending else { return };
    let doc = trigger.event().doc;
    let tab_ids = pending.take(doc);
    if tab_ids.is_empty() {
        return;
    }
    if flow
        .as_ref()
        .is_some_and(|flow| flow.cancelled && flow.documents.contains(&doc))
    {
        return;
    }
    if flow
        .as_ref()
        .is_some_and(|flow| flow.armed && flow.documents.contains(&doc))
    {
        commands.trigger(CloseDocument { doc_id: doc });
        return;
    }
    commands.queue(move |world: &mut World| {
        for tab_id in tab_ids {
            close_model_tab(world, tab_id);
        }
        let last_gone = world.resource::<ModelTabs>().count_for_doc(doc) == 0;
        if last_gone {
            world.commands().trigger(CloseDocument { doc_id: doc });
        }
    });
}

/// Expand queued [`PendingTabCloseScopes`] (Close Others / to the
/// Right / All / Saved) into concrete tab ids and hand them to
/// [`lunco_workbench_core::tabs::PendingTabCloses`]. Runs before
/// [`drain_pending_tab_closes`] so the expanded tabs flow through the
/// same dirty-check + Save-prompt pipeline a single × click uses.
pub fn resolve_tab_close_scopes(
    mut scopes: ResMut<PendingTabCloseScopes>,
    layout: Res<lunco_workbench_core::WorkbenchSnapshot>,
    registry: Res<ModelicaDocuments>,
    model_tabs: Res<ModelTabs>,
    mut pending: ResMut<lunco_workbench_core::tabs::PendingTabCloses>,
) {
    if scopes.requests.is_empty() {
        return;
    }
    // Visual left-to-right order of the model tabs, needed for the
    // "Others" / "to the Right" anchor maths.
    let ordered = layout.instances_in_order(MODEL_VIEW_KIND);
    let is_clean = |inst: u64| -> bool {
        let Some(doc) = model_tabs.get(inst).map(|s| s.doc) else {
            return true;
        };
        registry
            .host(doc)
            .map(|h| !h.document().is_dirty())
            .unwrap_or(true)
    };

    for (anchor, scope) in scopes.requests.drain(..) {
        let anchor_pos = ordered.iter().position(|&i| i == anchor);
        let targets: Vec<u64> = match scope {
            TabCloseScope::Others => ordered.iter().copied().filter(|&i| i != anchor).collect(),
            TabCloseScope::Right => match anchor_pos {
                Some(p) => ordered[p + 1..].to_vec(),
                None => Vec::new(),
            },
            TabCloseScope::All => ordered.clone(),
            TabCloseScope::Saved => ordered.iter().copied().filter(|&i| is_clean(i)).collect(),
        };
        for instance in targets {
            pending.push(lunco_workbench_core::TabId::Instance {
                kind: MODEL_VIEW_KIND,
                instance,
            });
        }
    }
}

pub fn drain_pending_tab_closes(
    mut pending: ResMut<lunco_workbench_core::tabs::PendingTabCloses>,
    registry: Res<ModelicaDocuments>,
    mut model_tabs: ResMut<ModelTabs>,
    mut dialogs: ResMut<CloseDialogState>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    mut commands: Commands,
) {
    let mut unclaimed = Vec::new();
    for tab in pending.drain() {
        let lunco_workbench_core::TabId::Instance { kind, instance } = tab else {
            unclaimed.push(tab);
            continue;
        };
        // Viz-backed plot tabs (the generic `lunco_viz` panel AND the Modelica
        // `Graphs`/plot panel, both keyed by `VizId(instance)`): close the tab and
        // drop its visualization. `modelica_plot` was previously unhandled here, so
        // its × click queued a close that this drain silently dropped (`continue`
        // below) — the "couldn't close the Graphs tab" bug.
        if kind == lunco_viz::VIZ_PANEL_KIND
            || kind == crate::ui::panels::graphs::MODELICA_PLOT_KIND
        {
            commands.trigger(lunco_workbench_core::commands::CloseTab {
                kind: kind.as_str().to_owned(),
                instance,
            });
            commands.queue(move |world: &mut World| {
                if let Some(mut reg) = world.get_resource_mut::<lunco_viz::VisualizationRegistry>()
                {
                    reg.remove(lunco_viz::VizId(instance));
                }
            });
            continue;
        }
        if kind != MODEL_VIEW_KIND {
            unclaimed.push(tab);
            continue;
        }
        let Some(doc) = model_tabs.get(instance).map(|s| s.doc) else {
            commands.trigger(lunco_workbench_core::commands::CloseTab {
                kind: kind.as_str().to_owned(),
                instance,
            });
            continue;
        };
        let (is_dirty, is_read_only, is_generated) = registry
            .host(doc)
            .map(|h| {
                let d = h.document();
                (
                    d.is_dirty(),
                    d.is_read_only(),
                    crate::ui::document_context::is_generated_document(d),
                )
            })
            .unwrap_or((false, false, false));
        if is_dirty && !is_read_only {
            if !dialogs
                .pending
                .iter()
                .any(|(d, t)| *d == doc && *t == instance)
            {
                dialogs.pending.push((doc, instance));
            }
        } else {
            commands.trigger(lunco_workbench_core::commands::CloseTab {
                kind: kind.as_str().to_owned(),
                instance,
            });
            model_tabs.close_tab(instance);
            commands.queue(move |world: &mut World| {
                if let Some(mut state) = world
                    .get_resource_mut::<crate::ui::panels::canvas_diagram::CanvasDiagramState>()
                {
                    state.drop_tab(instance);
                }
            });
            // Generated documents are scene-owned; closing their last view must
            // not close the live document or despawn its linked participant.
            if model_tabs.count_for_doc(doc) == 0 {
                if is_generated {
                    if workspace.active_document == Some(doc) {
                        workspace.active_document = None;
                    }
                } else {
                    commands.trigger(CloseDocument { doc_id: doc });
                }
            }
        }
    }
    for tab in unclaimed {
        pending.push(tab);
    }
}

const SAVE_LABEL: &str = "Save";
const DONT_SAVE_LABEL: &str = "Don't save";
const CANCEL_LABEL: &str = "Cancel";

pub fn render_close_dialogs(
    registry: Res<ModelicaDocuments>,
    mut flow: ResMut<AppCloseFlow>,
    mut dialogs: ResMut<CloseDialogState>,
    mut modals: ResMut<lunco_ui::modal::ModalQueue>,
    mut pending_save_close: Option<ResMut<PendingCloseAfterSave>>,
    mut commands: Commands,
) {
    use lunco_ui::modal::{ModalBody, ModalButton, ModalOutcome, ModalRequest};

    let pending = std::mem::take(&mut dialogs.pending);
    let mut survivors = Vec::with_capacity(pending.len());
    for (doc, originating_tab) in pending {
        let Some(host) = registry.host(doc) else {
            if let Some(id) = dialogs.requested.remove(&(doc, originating_tab)) {
                modals.cancel(id);
            }
            continue;
        };

        enum DialogAction {
            None,
            Save,
            DontSave,
            Cancel,
        }

        let key = (doc, originating_tab);
        let modal_id = match dialogs.requested.get(&key).copied() {
            Some(id) => id,
            None => {
                let document = host.document();
                let display_name = document.origin().display_name().to_string();
                let is_untitled = document.origin().is_untitled();
                let is_read_only = document.is_read_only();
                let can_save = !is_read_only;

                let body_text = if is_untitled {
                    "Your changes will be lost if you don't save them.\n\n\
                     This model has never been saved — picking Save will \
                     open a Save-As dialog to bind it to a file."
                        .to_string()
                } else if is_read_only {
                    "Your changes will be lost if you don't save them.\n\n\
                     This is a read-only library class; Save is unavailable. \
                     Use Duplicate to Workspace if you want to keep your edits."
                        .to_string()
                } else {
                    "Your changes will be lost if you don't save them.".to_string()
                };

                let mut buttons = Vec::new();
                if can_save {
                    buttons.push(ModalButton::Confirm(SAVE_LABEL.into()));
                }
                buttons.push(ModalButton::Destructive(DONT_SAVE_LABEL.into()));
                buttons.push(ModalButton::Cancel(CANCEL_LABEL.into()));

                let id = modals.request(ModalRequest {
                    title: format!("Save changes to '{display_name}'?"),
                    body: ModalBody::Custom(Arc::new(move |ui| {
                        ui.label(egui::RichText::new(&body_text));
                    })),
                    buttons,
                    dismiss_on_esc: true,
                });
                dialogs.requested.insert(key, id);
                survivors.push((doc, originating_tab));
                continue;
            }
        };

        let action = match modals.poll(modal_id) {
            None => DialogAction::None,
            Some(ModalOutcome::Confirmed(label)) if label == SAVE_LABEL => DialogAction::Save,
            Some(ModalOutcome::Destructive(label)) if label == DONT_SAVE_LABEL => {
                DialogAction::DontSave
            }
            Some(_) => DialogAction::Cancel,
        };

        if !matches!(action, DialogAction::None) {
            dialogs.requested.remove(&key);
        }
        match action {
            DialogAction::None => {
                survivors.push((doc, originating_tab));
            }
            DialogAction::Save => {
                if let Some(q) = pending_save_close.as_mut() {
                    q.queue(doc, originating_tab);
                }
                commands.trigger(lunco_doc_bevy::SaveDocument { doc_id: doc });
            }
            DialogAction::DontSave => {
                if flow.armed && flow.documents.contains(&doc) {
                    commands.trigger(CloseDocument { doc_id: doc });
                    continue;
                }
                let tab = originating_tab;
                commands.queue(move |world: &mut World| {
                    close_model_tab(world, tab);
                    let last_gone = world.resource::<ModelTabs>().count_for_doc(doc) == 0;
                    if last_gone {
                        world.commands().trigger(CloseDocument { doc_id: doc });
                    }
                });
            }
            DialogAction::Cancel => {
                if flow.armed && flow.documents.contains(&doc) {
                    flow.cancelled = true;
                }
            }
        }
    }
    let alive: std::collections::HashSet<(DocumentId, u64)> = survivors.iter().copied().collect();
    let stale: Vec<((DocumentId, u64), lunco_ui::modal::ModalId)> = dialogs
        .requested
        .iter()
        .filter(|(k, _)| !alive.contains(k))
        .map(|(k, id)| (*k, *id))
        .collect();
    for (key, id) in stale {
        modals.cancel(id);
        dialogs.requested.remove(&key);
    }
    dialogs.pending = survivors;
}

#[on_command(NewDocument)]
pub fn on_new_modelica_document(
    trigger: On<lunco_doc_bevy::NewDocument>,
    mut registry: ResMut<ModelicaDocuments>,
    mut cache: ResMut<PackageTreeCache>,
    mut model_tabs: ResMut<ModelTabs>,
    mut workbench: ResMut<WorkbenchState>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut commands: Commands,
) {
    if trigger.event().kind != "modelica" {
        return;
    }
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    create_new_scratch_model(
        &CreateNewScratchModel::default(),
        replication.as_ref(),
        &mut registry,
        &mut cache,
        &mut model_tabs,
        &mut workbench,
        &mut workspace,
        &mut commands,
    );
}

/// Read a file's text and echo it to the log between `-- BEGIN --` /
/// `-- END --` markers. A diagnostic for API callers that cannot see the host
/// filesystem. The admitted asynchronous read uses the same native/OPFS
/// backend and exact runtime lifetime as document sources.
#[Command(default, window)]
pub struct GetFile {
    /// Path to read, resolved the same way document sources are.
    pub path: String,
}

#[on_command(GetFile)]
pub fn on_get_file(
    trigger: On<GetFile>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let requested = &trigger.event().path;
    let path = match lunco_storage::file_uri_to_path(requested) {
        Ok(Some(path)) => path,
        Ok(None) => std::path::PathBuf::from(requested),
        Err(error) => {
            let error = format!("GetFile rejected: {error}");
            warn!("{error}");
            return Err(error);
        }
    };
    let pool = bevy::tasks::IoTaskPool::try_get().ok_or_else(|| {
        let error = "GetFile requires the application I/O task pool".to_owned();
        warn!("{error}");
        error
    })?;
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let admission = lunco_workspace::FileDocumentAdmission::capture(
        workspace.as_deref().map(|workspace| &workspace.0),
        replication.as_ref(),
    );
    let runtime = workspace.as_deref().map_or(
        lunco_workspace::DocumentRuntimeOwner::Application,
        |workspace| workspace.new_document_runtime_owner(replication.as_ref()),
    );
    let task = pool.spawn(async move {
        lunco_modelica_runtime::source_asset::read_admitted_file(&path, admission).await
    });
    commands.spawn(PendingFileDiagnostic {
        requested: requested.clone(),
        runtime,
        task,
    });
    Ok(Ack::new(OpId::new()))
}

#[derive(Component)]
pub(super) struct PendingFileDiagnostic {
    requested: String,
    runtime: lunco_workspace::DocumentRuntimeOwner,
    task: bevy::tasks::Task<Result<(lunco_workspace::ResolvedFileDocument, String), String>>,
}

pub(super) fn retire_twin_file_diagnostics(
    trigger: On<lunco_workspace::TwinClosed>,
    pending: Query<(Entity, &PendingFileDiagnostic)>,
    mut commands: Commands,
) {
    for (entity, read) in &pending {
        if read.runtime.local_twin() == Some(trigger.event().twin) {
            commands.entity(entity).try_despawn();
        }
    }
}

pub(super) fn retire_remote_file_diagnostics(
    trigger: On<lunco_core_session::ReplicationOwnerRetired>,
    pending: Query<(Entity, &PendingFileDiagnostic)>,
    mut commands: Commands,
) {
    for (entity, read) in &pending {
        if matches!(&read.runtime, lunco_workspace::DocumentRuntimeOwner::Replicated(owner) if owner == &trigger.event().owner)
        {
            commands.entity(entity).try_despawn();
        }
    }
}

/// Publish diagnostics only while the source's admitted runtime still exists.
pub(super) fn drain_file_diagnostics(
    mut pending: Query<(Entity, &mut PendingFileDiagnostic)>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut commands: Commands,
) {
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    for (entity, mut read) in &mut pending {
        if !read.runtime.is_current(
            workspace.as_deref().map(|workspace| &workspace.0),
            replication.as_ref(),
        ) {
            commands.entity(entity).try_despawn();
            continue;
        }
        let Some(outcome) = bevy::tasks::futures_lite::future::block_on(
            bevy::tasks::futures_lite::future::poll_once(&mut read.task),
        ) else {
            continue;
        };
        commands.entity(entity).try_despawn();
        match outcome {
            Ok((resolved, content))
                if resolved.runtime.is_current(
                    workspace.as_deref().map(|workspace| &workspace.0),
                    replication.as_ref(),
                ) =>
            {
                bevy::log::info!(
                    "[GetFile] {} ({} bytes) -- BEGIN --\n{}\n-- END --",
                    resolved.path.display(),
                    content.len(),
                    content,
                )
            }
            Ok(_) => lunco_core::trigger_runtime_error(
                &mut commands,
                "get-file-retired",
                format!("source runtime retired before reading {}", read.requested),
            ),
            Err(error) => lunco_core::trigger_runtime_error(
                &mut commands,
                "get-file-read-failed",
                format!("{}: {error}", read.requested),
            ),
        }
    }
}

#[cfg(test)]
mod file_diagnostic_lifecycle_tests {
    use super::*;

    #[test]
    fn duplicate_generated_name_suffixes_stay_inside_quoted_tokens() {
        let base = modelica_name_with_suffix("'Part Name'", "Copy");
        assert_eq!(base, "'Part NameCopy'");
        let mut cache = PackageTreeCache {
            roots: Vec::new(),
            tasks: Vec::new(),
            scan_errors: std::collections::HashMap::new(),
            in_memory_models: Vec::new(),
            bundled_tree_indexed: false,
            library_roots_synced: false,
        };
        cache
            .in_memory_models
            .push(lunco_modelica_index::package_tree::types::InMemoryEntry {
                display_name: base.clone(),
                id: format!("mem://{base}"),
                doc: DocumentId::new(1),
            });
        let unique = unique_in_memory_name(&cache, &base);
        assert_eq!(unique, "'Part NameCopy2'");
        assert!(
            !rumoca_phase_parse::parse_to_syntax(
                &format!("model {unique} end {unique};"),
                "inline.mo"
            )
            .has_errors()
        );
        assert_eq!(modelica_name_with_suffix("Part", "Copy"), "PartCopy");
    }

    #[test]
    fn diagnostic_carriers_retire_only_their_exact_owner() {
        let pool = bevy::tasks::TaskPoolBuilder::new().num_threads(1).build();
        let mut app = App::new();
        app.add_observer(retire_twin_file_diagnostics)
            .add_observer(retire_remote_file_diagnostics);
        let connection = app.world_mut().spawn_empty().id();
        let replacement = app.world_mut().spawn_empty().id();
        let remote = lunco_workspace::ReplicationOwner::Application { connection };
        let successor = lunco_workspace::ReplicationOwner::Application {
            connection: replacement,
        };
        let owners = [
            lunco_workspace::DocumentRuntimeOwner::LocalTwin(lunco_workspace::TwinId::new(1)),
            lunco_workspace::DocumentRuntimeOwner::LocalTwin(lunco_workspace::TwinId::new(2)),
            lunco_workspace::DocumentRuntimeOwner::Application,
            lunco_workspace::DocumentRuntimeOwner::Replicated(remote.clone()),
            lunco_workspace::DocumentRuntimeOwner::Replicated(successor),
        ];
        let entities: Vec<_> = owners
            .into_iter()
            .map(|runtime| {
                app.world_mut()
                    .spawn(PendingFileDiagnostic {
                        requested: "pending diagnostic".into(),
                        runtime,
                        task: pool.spawn(std::future::pending()),
                    })
                    .id()
            })
            .collect();
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(1),
            root: std::path::PathBuf::new(),
            was_active: true,
        });
        app.world_mut()
            .trigger(lunco_core_session::ReplicationOwnerRetired { owner: remote });
        app.world_mut().flush();
        for index in [0, 3] {
            assert!(app.world().get_entity(entities[index]).is_err());
        }
        for index in [1, 2, 4] {
            assert!(app.world().get_entity(entities[index]).is_ok());
        }
    }
}

#[cfg(test)]
mod lifecycle_retirement_tests {
    use super::*;

    #[test]
    fn save_close_cancellation_is_document_scoped() {
        use lunco_workbench_file_dialog::{
            PickCancelled, PickFollowUp, PickInFlight, PickUnsupported,
        };
        #[derive(Resource, Default)]
        struct Closed(Vec<DocumentId>);
        let mut app = App::new();
        let doc = DocumentId::fresh();
        let other = DocumentId::fresh();
        app.init_resource::<Closed>()
            .init_resource::<PendingCloseAfterSave>()
            .insert_resource(AppCloseFlow {
                armed: true,
                documents: [doc].into(),
                cancelled: false,
            })
            .add_observer(on_close_save_failed)
            .add_observer(on_close_picker_cancelled)
            .add_observer(on_close_picker_unsupported)
            .add_observer(finish_close_after_save)
            .add_observer(|event: On<CloseDocument>, mut closed: ResMut<Closed>| {
                closed.0.push(event.doc_id)
            });
        for action in 0..3 {
            app.world_mut().resource_mut::<AppCloseFlow>().cancelled = false;
            app.world_mut()
                .resource_mut::<PendingCloseAfterSave>()
                .queue(doc, 1);
            app.world_mut()
                .resource_mut::<PendingCloseAfterSave>()
                .queue(other, 2);
            let request = app
                .world_mut()
                .spawn(PickInFlight {
                    follow_up: PickFollowUp::SaveAs(doc),
                })
                .id();
            app.world_mut().trigger(PickCancelled {
                request,
                follow_up: PickFollowUp::SaveAs(other),
            });
            assert!(!app.world().resource::<AppCloseFlow>().cancelled);
            assert!(
                app.world_mut()
                    .resource_mut::<PendingCloseAfterSave>()
                    .take(other)
                    .is_empty()
            );
            app.world_mut()
                .resource_mut::<PendingCloseAfterSave>()
                .queue(other, 2);
            match action {
                0 => app.world_mut().trigger(lunco_doc_bevy::DocumentSaveFailed {
                    doc,
                    message: "write failed".into(),
                }),
                1 => app.world_mut().trigger(PickCancelled {
                    request,
                    follow_up: PickFollowUp::SaveAs(doc),
                }),
                _ => app.world_mut().trigger(PickUnsupported {
                    request,
                    reason: "unavailable".into(),
                }),
            }
            assert!(app.world().resource::<AppCloseFlow>().cancelled);
            assert!(
                app.world_mut()
                    .resource_mut::<PendingCloseAfterSave>()
                    .take(doc)
                    .is_empty()
            );
            assert_eq!(
                app.world_mut()
                    .resource_mut::<PendingCloseAfterSave>()
                    .take(other),
                vec![2]
            );
            app.world_mut().despawn(request);
        }
        app.world_mut()
            .resource_mut::<PendingCloseAfterSave>()
            .queue(doc, 1);
        app.world_mut().trigger(DocumentSaved::local(doc));
        app.world_mut().flush();
        assert!(
            app.world().resource::<Closed>().0.is_empty(),
            "a save completing after Cancel cannot close its document"
        );
        app.world_mut().resource_mut::<AppCloseFlow>().cancelled = false;
        app.world_mut()
            .resource_mut::<PendingCloseAfterSave>()
            .queue(doc, 1);
        app.world_mut().trigger(DocumentSaved::local(doc));
        app.world_mut().flush();
        assert_eq!(app.world().resource::<Closed>().0, vec![doc]);
    }

    #[test]
    fn lifecycle_retirement_cancels_preparation_and_modal_owners() {
        use crate::ui::document_openings::{DocumentOpenings, OpeningState};
        use lunco_status_core::status_bus::{BusyScope, StatusBus};
        use lunco_ui::modal::{ModalBody, ModalButton, ModalQueue, ModalRequest};
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let doc = DocumentId::fresh();
        let foreign = DocumentId::fresh();
        let mut openings = DocumentOpenings::default();
        let mut bus = StatusBus::default();
        let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async {
            std::future::pending::<(
                crate::package_tree::cache::FileLoadResult,
                Option<crate::ui::document_openings::FileOpenAdmission>,
            )>()
            .await
        });
        openings.insert(
            doc,
            OpeningState::FileLoad {
                display_name: "pending".into(),
                task,
                busy: bus.begin(BusyScope::Document(doc.0), "opening", "Opening"),
            },
        );
        let mut dialogs = CloseDialogState::default();
        let mut modals = ModalQueue::default();
        let id = modals.request(ModalRequest {
            title: "pending document".into(),
            body: ModalBody::Text(String::new()),
            buttons: vec![ModalButton::Cancel("Cancel".into())],
            dismiss_on_esc: true,
        });
        dialogs.pending.push((doc, 1));
        dialogs.requested.insert((doc, 1), id);
        let mut saves = PendingCloseAfterSave::default();
        saves.queue(doc, 1);
        saves.queue(foreign, 2);
        retire_editor_document_work(doc, &mut openings, &mut dialogs, &mut modals, &mut saves);
        assert!(openings.doc_ids().is_empty());
        assert!(dialogs.pending.is_empty());
        assert!(dialogs.requested.is_empty());
        assert!(!modals.is_active());
        assert!(saves.take(doc).is_empty());
        assert_eq!(saves.take(foreign), vec![2]);
        let orphan = modals.request(ModalRequest {
            title: "retired document".into(),
            body: ModalBody::Text(String::new()),
            buttons: vec![ModalButton::Cancel("Cancel".into())],
            dismiss_on_esc: true,
        });
        dialogs.pending.push((doc, 1));
        dialogs.requested.insert((doc, 1), orphan);
        app.init_resource::<ModelicaDocuments>()
            .insert_resource(dialogs)
            .insert_resource(modals)
            .init_resource::<AppCloseFlow>()
            .add_systems(Update, render_close_dialogs);
        app.update();
        assert!(!app.world().resource::<ModalQueue>().is_active());
    }
}
