//! Document lifecycle commands — creation, opening, duplication, and closing.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_core::{Command, on_command};
use lunco_doc::DocumentId;
use lunco_doc_bevy::{CloseDocument, DocumentSaved, OpenFile};
use lunco_modelica_api::untitled::{ScratchModelCreated, modelica_name_with_suffix};
use lunco_modelica_ui_core::{ClassAction, OpenClass, OpenModelicaSource};
use std::sync::Arc;

use crate::model_tabs::ModelTabs;
use crate::package_tree::PackageTreeCache;
use crate::ui::MODEL_VIEW_KIND;
use crate::ui::class_source::{ClassSourcePlan, ResolvedClassSource};
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::panels::canvas_diagram::duplicates::{
    DuplicateBinding, PendingDuplicates, PreparedDuplicate,
};
use crate::ui::workbench_state::WorkbenchState;

use lunco_command_contracts::{Ack, OpId};

// ─── Command Structs ─────────────────────────────────────────────────────────

/// Duplicate a read-only (library) model into a new editable Untitled
/// document. Unassigned `source_doc_id` (`0` over the API) means the active
/// document.
#[Command(default, window)]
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

/// Leave as the interface asked: at once, or through the save prompt.
pub(crate) fn on_close_application(
    trigger: On<lunco_workbench_core::app_close::CloseApplication>,
    mut commands: Commands,
) {
    let discard_changes = trigger.event().discard_changes;
    commands.queue(move |world: &mut World| {
        if discard_changes {
            cancel_inflight_runs(world);
            world.write_message(bevy::app::AppExit::Success);
        } else {
            request_app_close(world);
        }
    });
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

/// List an untitled model the engine created and open its tab.
pub fn open_scratch_model_tab(
    trigger: On<ScratchModelCreated>,
    registry: Res<ModelicaDocuments>,
    mut cache: ResMut<PackageTreeCache>,
    mut model_tabs: ResMut<ModelTabs>,
    mut workbench: ResMut<WorkbenchState>,
    mut pending_duplicates: ResMut<PendingDuplicates>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    mut commands: Commands,
) {
    let ScratchModelCreated {
        doc,
        name,
        requested,
    } = trigger.event().clone();
    let Some(host) = registry.host(doc) else {
        warn!("[CreateNewScratchModel] created document {doc} is not resident");
        return;
    };
    workbench.editor_buffer = host.document().source().to_owned();
    let mem_id = format!("mem://{name}");
    cache.in_memory_models.retain(|e| e.id != mem_id);
    cache
        .in_memory_models
        .push(lunco_modelica_index::package_tree::types::InMemoryEntry {
            display_name: name,
            id: mem_id,
            doc,
        });
    workspace.active_document = Some(doc);
    // A duplicate opens in Canvas view on the class it copied.
    let duplicate_view = requested.and_then(|requested| pending_duplicates.take_view(&requested));
    let tab_id = match duplicate_view {
        Some(drilled) => {
            let tab_id = model_tabs.ensure_for(doc, drilled);
            if let Some(tab) = model_tabs.get_mut(tab_id) {
                tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
            }
            tab_id
        }
        None => model_tabs.ensure_for(doc, None),
    };
    commands.trigger(lunco_workbench_core::commands::OpenTab {
        kind: MODEL_VIEW_KIND.as_str().to_owned(),
        instance: tab_id,
    });
}

#[on_command(DuplicateModelFromReadOnly)]
pub fn on_duplicate_model_from_read_only(
    trigger: On<DuplicateModelFromReadOnly>,
    registry: Res<ModelicaDocuments>,
    cache: Res<PackageTreeCache>,
    model_tabs: Res<ModelTabs>,
    mut pending: ResMut<PendingDuplicates>,
    mut bus: ResMut<lunco_status_core::status_bus::StatusBus>,
    mut console: ResMut<lunco_ui::log::LogBuffer>,
    mut commands: Commands,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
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
        let fqn = model_tabs.shared_drilled_class(source_doc);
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
    let name_for_task = name.clone();
    let source_for_task = ResolvedClassSource::from_resident(source_full, source_pin.clone());
    let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
        PreparedDuplicate::build(&name_for_task, &origin_fqn, source_for_task)
    });
    let busy = bus.begin(
        lunco_status_core::status_bus::BusyScope::Global,
        "duplicate",
        format!("Duplicating {origin_class_short} → {name}"),
    );
    pending.insert(DuplicateBinding {
        display_name: name.clone(),
        origin_short: origin_class_short.clone(),
        task,
        target,
        source_pin: Some(source_pin),
        busy,
    });
    console.info(format!(
        "Duplicating `{origin_class_short}` -> `{name}` (building...)"
    ));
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
            commands.queue(move |world: &mut World| {
                crate::ui::panels::canvas_diagram::drill_into_class(world, &qualified);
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

    let qualified_for_task = qualified.clone();
    let name_for_task = name.clone();
    let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
        let source = plan.resolve().await?;
        PreparedDuplicate::build(&name_for_task, &qualified_for_task, source)
    });

    let busy = world
        .resource_mut::<lunco_status_core::status_bus::StatusBus>()
        .begin(
            lunco_status_core::status_bus::BusyScope::Global,
            "duplicate",
            format!("Opening {qualified} → {name}"),
        );
    world
        .resource_mut::<PendingDuplicates>()
        .insert(DuplicateBinding {
            display_name: name.clone(),
            origin_short,
            task,
            target,
            source_pin: None,
            busy,
        });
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
            .and_then(|t| t.shared_drilled_class(doc));
        let new_id = world.resource_mut::<ModelTabs>().open_new(doc, drilled);
        world
            .commands()
            .trigger(lunco_workbench_core::commands::OpenTab {
                kind: MODEL_VIEW_KIND.as_str().to_owned(),
                instance: new_id,
            });
    });
}

/// Open a Modelica source in the editor: a `mem://` name focuses its
/// Untitled model, a Modelica tree id opens its class, and a source file
/// loads through the engine into a Canvas tab on the selected class.
#[on_command(OpenModelicaSource)]
pub(super) fn on_open_modelica_source(trigger: On<OpenModelicaSource>, mut commands: Commands) {
    let OpenModelicaSource { source, class } = trigger.event().clone();
    commands.queue(move |world: &mut World| open_modelica_source(world, source, class));
}

fn open_modelica_source(world: &mut World, source: String, class: Option<String>) {
    if let Some(name) = source.strip_prefix("mem://") {
        focus_in_memory_doc(world, name);
        return;
    }
    let native = match lunco_storage::file_uri_to_path(&source) {
        Ok(native) => native,
        Err(error) => {
            let message = format!("Modelica file open refused: {error}");
            bevy::log::warn!("[OpenModelicaSource] {message}");
            world.commands().trigger(lunco_core::RuntimeError {
                name: "modelica-file-open-failed".to_owned(),
                message,
            });
            return;
        }
    };
    if native.is_none() && class.is_none() {
        let registered = world
            .get_resource::<lunco_assets_core::SchemeRegistry>()
            .and_then(|schemes| schemes.recognizes(&source).ok())
            .unwrap_or(false);
        if !registered && let Some(class) = crate::class_ref::ClassRef::parse_tree_id(&source) {
            crate::ui::panels::package_browser::open_class(world, class, true);
            return;
        }
    }
    let named = native.unwrap_or_else(|| std::path::PathBuf::from(&source));
    let display_name = named
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Opened")
        .to_owned();
    let doc = world.resource::<ModelicaDocuments>().reserve_id();
    let tab_id = {
        let mut tabs = world.resource_mut::<ModelTabs>();
        let tab_id = tabs.ensure_for(doc, class);
        if let Some(tab) = tabs.get_mut(tab_id) {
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
    crate::ui::panels::package_browser::begin_document_load(
        world,
        doc,
        display_name,
        lunco_modelica_api::load::ModelicaLoadSource::File { path: source },
    );
}

/// Open a browser-picked `.mo` payload as an Untitled model. The file name is
/// display only; every pick gets a fresh pathless document.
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
    let source = match std::str::from_utf8(bytes) {
        Ok(source) => source.to_owned(),
        Err(error) => {
            commands.trigger(lunco_core::RuntimeError {
                name: "modelica-file-open-failed".to_owned(),
                message: format!("Modelica file `{display_name}` is not UTF-8: {error}"),
            });
            return;
        }
    };
    let name = std::path::Path::new(display_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(display_name)
        .to_owned();
    commands.trigger(lunco_modelica_api::untitled::CreateNewScratchModel {
        source: Some(source),
        name: Some(name),
    });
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
        openings.insert(
            doc,
            OpeningState::FileLoad {
                display_name: "pending".into(),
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
