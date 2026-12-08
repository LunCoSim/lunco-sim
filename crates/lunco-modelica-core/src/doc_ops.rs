//! Egui-free Modelica document op application.
//!
//! The single-op apply funnel (`apply_one_op_as`) plus its shared,
//! egui-free helper closure: the apply kernel, the deferred-structural-op
//! queue, and journal recording. Lifted out of the (egui-gated)
//! `ui::panels::canvas_diagram::ops` module so the headless / server build
//! and the core `api::*` command observers can apply ops without pulling in
//! egui. The batch `apply_ops` path (egui-using: pins tabs, wakes the canvas
//! panel) stays in `ops.rs` and calls back into these helpers.

use bevy::prelude::*;
use lunco_core::{on_command, register_commands};
use lunco_doc_bevy::CloseDocument;

use lunco_modelica_document::{ModelicaDocument, ModelicaOp};

type ModelicaDocuments = lunco_doc_bevy::DocumentRegistry<ModelicaDocument>;

/// Retire a Modelica document and the participation of its linked entities
/// in every host. Scene-only despawns leave editable sources resident; an
/// explicit document close, including Twin teardown, releases the document
/// here. Document-created actors are despawned; supplied scene actors keep
/// their entities for the scene owner's teardown.
#[on_command(CloseDocument)]
fn close_document(
    trigger: On<CloseDocument>,
    mut registry: ResMut<ModelicaDocuments>,
    actors: Query<Has<lunco_modelica_runtime::EditorModelicaActor>>,
    mut commands: Commands,
) {
    let doc = trigger.event().doc_id;
    for entity in registry.entities_linked_to(doc) {
        let Ok(editor_actor) = actors.get(entity) else {
            continue;
        };
        lunco_modelica_runtime::retire_modelica_participation(&mut commands, entity, editor_actor);
    }
    registry.remove_document(doc);
}

register_commands!(close_document);

/// Allocate an untitled Modelica document through the canonical document
/// registry. UI and headless API hosts share this path; presentation adapters
/// decide whether to open a tab, while the registry owns document identity and
/// lifecycle publication.
pub fn allocate_scratch_document(
    registry: &mut lunco_doc_bevy::DocumentRegistry<ModelicaDocument>,
    workspace: Option<&mut lunco_workspace::Workspace>,
    replication: Option<&lunco_workspace::ReplicationOwner>,
    source: String,
    display_name: String,
) -> lunco_doc::DocumentId {
    let document = registry.allocate(
        source,
        lunco_doc::PathlessOrigin::untitled(display_name.clone()),
    );
    if let Some(workspace) = workspace {
        register_scratch_context(workspace, document, display_name, replication);
    }
    document
}

/// Register an allocated or reserved Untitled document before any async work or
/// deferred lifecycle delivery can change its admitted runtime context.
pub fn register_scratch_context(
    workspace: &mut lunco_workspace::Workspace,
    document: lunco_doc::DocumentId,
    display_name: String,
    replication: Option<&lunco_workspace::ReplicationOwner>,
) {
    let runtime_context = workspace.new_document_runtime_owner(replication);
    register_document_context(
        workspace,
        document,
        lunco_doc::DocumentOrigin::untitled(display_name),
        runtime_context,
        false,
    );
}

/// Register exact source provenance before deferred document lifecycle events.
pub fn register_document_context(
    workspace: &mut lunco_workspace::Workspace,
    document: lunco_doc::DocumentId,
    origin: lunco_doc::DocumentOrigin,
    runtime_context: lunco_workspace::DocumentRuntimeOwner,
    dirty: bool,
) {
    workspace.add_document(lunco_workspace::DocumentEntry {
        id: document,
        kind: lunco_workspace::DocumentKindId::new("modelica"),
        title: origin.display_name(),
        origin,
        runtime_context,
        dirty,
    });
}

/// Drain the registry's pending doc-lifecycle rings into the canonical
/// `lunco_doc_bevy` triggers each frame (Opened → Changed → Closed).
///
/// Lives here (egui-free `doc_ops`), added by `ModelicaCorePlugin`, so the
/// headless server drains the rings too — otherwise a `--no-ui` host that edits
/// Modelica grows the rings unbounded and never fires `DocumentChanged` (which
/// drives engine re-sync + projection). Was UI-only, but names no UI type.
///
/// Fire order per frame: Opened, Changed, Closed. Opened-before-Changed means
/// subscribers that key on "docs I've seen Opened for" can safely skip Changed
/// events for unknown ids.
pub(crate) fn drain_document_changes(
    mut registry: ResMut<ModelicaDocuments>,
    mut commands: Commands,
) {
    if !registry.has_pending_events() {
        return;
    }
    let pending = registry.drain_pending();
    for doc in pending.opened {
        commands.trigger(lunco_doc_bevy::DocumentOpened::local(doc));
    }
    for doc in pending.changed {
        commands.trigger(lunco_doc_bevy::DocumentChanged::local(doc));
    }
    for doc in pending.closed {
        commands.trigger(lunco_doc_bevy::DocumentClosed::local(doc));
    }
}

/// Whether `op` mutates the source in a way that requires the host's
/// AST to be reparsed *before* the op can be applied — `ReplaceSource`
/// is a text-edit op (no inline AST mutation), so the next op needs a
/// fresh parse to look up the class it just renamed/replaced. Same
/// list applies to single-op and batch paths because both are reading
/// the same syntax cache.
pub(crate) fn op_needs_fresh_ast_pre_apply(op: &ModelicaOp) -> bool {
    matches!(
        op,
        ModelicaOp::AddClass { .. }
            | ModelicaOp::RemoveClass { .. }
            | ModelicaOp::AddShortClass { .. }
            | ModelicaOp::AddVariable { .. }
            | ModelicaOp::RemoveVariable { .. }
            | ModelicaOp::AddEquation { .. }
            | ModelicaOp::AddIconGraphic { .. }
            | ModelicaOp::AddDiagramGraphic { .. }
            | ModelicaOp::SetExperimentAnnotation { .. }
            | ModelicaOp::ReplaceSource { .. }
    )
}

/// Single-op kernel: `host.apply(op)` → on success, waive the AST
/// debounce so the async engine sync picks the doc up on the next
/// tick. **No synchronous reparse anywhere.** Both pre- and
/// post-apply sync reparses have been removed from this path so
/// the write side never blocks the UI thread, regardless of op
/// kind or doc size.
///
/// Freshness contract:
///
/// - Pre-apply: kernel assumes the syntax cache is fresh enough
///   for `host.apply` to use. Callers (`apply_one_op_as`,
///   `apply_ops`) enforce this — when the op needs a fresh AST
///   and the cache is stale, they defer the op into
///   [`PendingStructuralOps`] and drain it after the async parse
///   lands. The kernel itself never reparses.
/// - Post-apply: structured ops install `FreshAst::Mutated`
///   inline, so same-frame readers see fresh. Text ops mark the
///   cache stale; `drive_engine_sync` reparses off-thread and
///   fires `DocumentChanged`. UI subscribers react then.
///
/// In debug builds, kernel debug-asserts the pre-apply contract
/// to catch any caller that bypasses the gate and lands a
/// structural op against stale syntax — the apply would mutate a
/// stale tree and emit a wrong patch.
///
/// Both [`apply_one_op_as`] and `apply_ops` funnel through here so the
/// apply behaviour can't drift between single-op and batch paths.
///
/// Journaling is **automatic** (A3): the host carries a
/// [`JournalOpRecorder`](lunco_doc_bevy::JournalOpRecorder) installed by the
/// registry, so `host.apply` records the lossless `(forward, inverse)` pair
/// itself — the kernel and its callers no longer touch the journal. Caller is
/// still responsible for `registry.mark_changed(doc)` (it needs the registry).
pub(crate) fn apply_one_op_kernel(
    host: &mut lunco_doc::DocumentHost<ModelicaDocument>,
    op: ModelicaOp,
    author: &lunco_twin_journal::AuthorTag,
) -> Result<lunco_doc::Ack, lunco_doc::Reject> {
    debug_assert!(
        !op_needs_fresh_ast_pre_apply(&op) || !host.document().syntax_is_stale(),
        "apply_one_op_kernel: op {:?} requires fresh AST but syntax cache is stale — caller must defer through PendingStructuralOps",
        std::mem::discriminant(&op),
    );
    // Attribute this edit to its real origin (API tool, code-editor, reload,
    // …) before the host's recorder journals it — one-shot, consumed on apply.
    host.set_next_edit_author(&author.user, &author.tool);
    let result = host.apply(op);
    if result.is_ok() {
        host.document_mut().waive_ast_debounce();
    }
    result
}

/// Queue of structural ops that arrived while their target doc had
/// a stale syntax cache. Drained by [`drain_pending_structural_ops`]
/// after the async engine sync lands a fresh parse.
///
/// Replaces the old synchronous `refresh_ast_now()` in the kernel
/// pre-apply path: instead of blocking the main thread to reparse
/// before applying, the op waits one async parse cycle (typically
/// hundreds of milliseconds) and lands as soon as the cache is
/// fresh again. The user perceives a normal latency on their click,
/// the UI never freezes.
///
/// Per-doc FIFO order is preserved so dependent ops in the same
/// burst (e.g. AddClass then AddVariable in that class) apply in
/// the order they were issued.
#[derive(bevy::prelude::Resource, Default)]
pub struct PendingStructuralOps {
    pub(crate) queue: std::collections::HashMap<
        lunco_doc::DocumentId,
        std::collections::VecDeque<(ModelicaOp, lunco_twin_journal::AuthorTag)>,
    >,
}

fn deferred_ack() -> lunco_doc::Ack {
    lunco_doc::Ack {
        data: Some(lunco_hooks::HookValue::map([(
            "deferred",
            lunco_hooks::HookValue::Bool(true),
        )])),
        ..Default::default()
    }
}

/// Exclusive system that retries queued structural ops once their
/// target doc's syntax cache catches up. Cheap when the queue is
/// empty (steady state); only does work after a stretch of typing
/// preceded a structural op.
pub fn drain_pending_structural_ops(world: &mut bevy::prelude::World) {
    // Phase 1: identify docs whose cache is fresh and have a non-empty queue.
    let fresh_docs: Vec<lunco_doc::DocumentId> = {
        let Some(registry) = world.get_resource::<ModelicaDocuments>() else {
            return;
        };
        let Some(pending) = world.get_resource::<PendingStructuralOps>() else {
            return;
        };
        pending
            .queue
            .iter()
            .filter(|(_, q)| !q.is_empty())
            .filter_map(|(doc, _)| {
                registry
                    .host(*doc)
                    .map(|h| !h.document().syntax_is_stale())
                    .unwrap_or(false)
                    .then_some(*doc)
            })
            .collect()
    };
    if fresh_docs.is_empty() {
        return;
    }

    // Phase 2: drain queues into a local Vec, dropping the resource borrow.
    let ready: Vec<(
        lunco_doc::DocumentId,
        ModelicaOp,
        lunco_twin_journal::AuthorTag,
    )> = {
        let mut pending = world.resource_mut::<PendingStructuralOps>();
        let mut out = Vec::new();
        for doc in &fresh_docs {
            if let Some(q) = pending.queue.get_mut(doc) {
                while let Some((op, author)) = q.pop_front() {
                    out.push((*doc, op, author));
                }
                if q.is_empty() {
                    pending.queue.remove(doc);
                }
            }
        }
        out
    };

    // Phase 3: re-enter the public apply path. With a fresh cache,
    // the deferred gate will pass and the kernel applies normally.
    for (doc, op, author) in ready {
        if let Err(reject) = apply_one_op_as(world, doc, op, author) {
            // A deferred op that fails on replay used to vanish silently,
            // leaving the document in a half-applied state with no trace.
            warn!("[modelica] deferred op for {doc:?} rejected on replay: {reject:?}");
        }
    }
}

/// A3 auto-bridge: hand the [`JournalResource`](lunco_doc_bevy::JournalResource)
/// to the Modelica registry the moment it appears, so it fits a
/// [`JournalOpRecorder`](lunco_doc_bevy::JournalOpRecorder) onto existing and
/// future hosts. Every apply — and **undo/redo** — then records losslessly
/// with no per-op code in the funnels.
///
/// Reactive, not per-frame: gated by `resource_added`, it runs once. `resource_added`
/// is true on the system's first run even if the journal was inserted earlier,
/// so plugin order doesn't matter.
pub(crate) fn wire_modelica_journal_handle(
    mut registry: ResMut<ModelicaDocuments>,
    journal: Res<lunco_doc_bevy::JournalResource>,
) {
    registry.set_journal(journal.clone());
}

/// Apply a single op through the registry host in one funnel.
///
/// Journaling is automatic (A3 auto-bridge): the host's
/// [`JournalOpRecorder`](lunco_doc_bevy::JournalOpRecorder) records the
/// lossless `(forward, inverse)` pair on every `host.apply` — so this funnel
/// no longer records by hand and `apply_one_op_kernel` no longer returns a
/// pair. Returns the `host.apply` result so callers branch on
/// success/failure exactly as before.
///
/// `author` is still threaded (it rides the deferral queue) but no longer
/// drives journaling — the recorder labels edits as the local user for now;
/// per-author/origin attribution lands with the replication phase.
///
/// Side effects on success — guaranteed by [`apply_one_op_kernel`]:
/// - `waive_ast_debounce()` so `drive_engine_sync` reparses promptly.
/// - `registry.mark_changed(doc)` (queues a `DocumentChanged` event).
/// - One canonical journal entry recorded automatically by the host recorder.
///
/// Deferral: when `op` needs a fresh AST to apply (see
/// [`op_needs_fresh_ast_pre_apply`]) and the doc's syntax cache is
/// stale, the op is pushed into [`PendingStructuralOps`] and a
/// `deferred_ack` is returned immediately. The op then lands on
/// the next [`drain_pending_structural_ops`] tick after the async
/// parse completes. From the caller's perspective the op is
/// accepted; the journal entry, `DocumentChanged`, and any other
/// side-effects fire on actual apply, not on enqueue.
pub fn apply_one_op_as(
    world: &mut World,
    doc_id: lunco_doc::DocumentId,
    op: ModelicaOp,
    author: lunco_twin_journal::AuthorTag,
) -> Result<lunco_doc::Ack, lunco_doc::Reject> {
    if op_needs_fresh_ast_pre_apply(&op) {
        let stale = world
            .get_resource::<ModelicaDocuments>()
            .and_then(|r| r.host(doc_id))
            .map(|h| h.document().syntax_is_stale())
            .unwrap_or(false);
        if stale {
            if let Some(mut registry) = world.get_resource_mut::<ModelicaDocuments>() {
                if let Some(host) = registry.host_mut(doc_id) {
                    host.document_mut().waive_ast_debounce();
                }
            }
            world
                .resource_mut::<PendingStructuralOps>()
                .queue
                .entry(doc_id)
                .or_default()
                .push_back((op, author));
            return Ok(deferred_ack());
        }
    }

    let Some(mut registry) = world.get_resource_mut::<ModelicaDocuments>() else {
        return Err(lunco_doc::Reject::InvalidOp(
            "Modelica document registry resource missing".into(),
        ));
    };
    let Some(host) = registry.host_mut(doc_id) else {
        return Err(lunco_doc::Reject::InvalidOp(format!(
            "doc {doc_id:?} not in registry"
        )));
    };
    // Recording is automatic via the host's recorder (A3); we only mark the
    // registry changed on success.
    let result = apply_one_op_kernel(host, op, &author);
    if result.is_ok() {
        registry.mark_changed(doc_id);
    }
    result
}

/// Apply a **batch** of ops to `doc_id` with the canonical journal +
/// read-only handling. This is the egui-free core of the canvas's
/// `apply_ops`: the UI wrapper layers tab-pinning, timing probes, and the
/// projection/repaint flourishes on top, but the actual mutation funnels
/// through here so the API path (`api::on_apply_modelica_ops`) and a
/// headless server apply ops identically to the editor.
///
/// Batch-atomic deferral: if any op needs a fresh AST (see
/// [`op_needs_fresh_ast_pre_apply`]) and the doc's syntax cache is stale, the
/// WHOLE batch is queued (in order) into [`PendingStructuralOps`] so
/// dependent intra-batch ops (e.g. `AddClass` then `AddVariable` in that
/// class) apply against the same freshly-parsed tree on the next
/// [`drain_pending_structural_ops`] tick.
///
/// Returns whether any op applied synchronously (`false` on full-batch
/// deferral or an all-no-op / registry-missing batch).
pub fn apply_ops_as(
    world: &mut World,
    doc_id: lunco_doc::DocumentId,
    ops: Vec<ModelicaOp>,
    author: lunco_twin_journal::AuthorTag,
) -> bool {
    // Deferral gate: queue the whole batch in order if any op reads the AST
    // and the syntax cache is stale (keeps intra-batch ops on one fresh tree).
    if ops.iter().any(op_needs_fresh_ast_pre_apply) {
        let stale = world
            .get_resource::<ModelicaDocuments>()
            .and_then(|r| r.host(doc_id))
            .map(|h| h.document().syntax_is_stale())
            .unwrap_or(false);
        if stale {
            if let Some(mut registry) = world.get_resource_mut::<ModelicaDocuments>() {
                if let Some(host) = registry.host_mut(doc_id) {
                    host.document_mut().waive_ast_debounce();
                }
            }
            let mut pending = world.resource_mut::<PendingStructuralOps>();
            let queue = pending.queue.entry(doc_id).or_default();
            for op in ops {
                queue.push_back((op, author.clone()));
            }
            return false;
        }
    }

    let n = ops.len();
    let mut any_applied = false;
    let mut hit_read_only = false;
    {
        let Some(mut registry) = world.get_resource_mut::<ModelicaDocuments>() else {
            bevy::log::warn!("[doc_ops] apply_ops: registry missing ({n} op(s))");
            return false;
        };
        let Some(host) = registry.host_mut(doc_id) else {
            bevy::log::warn!("[doc_ops] apply_ops: doc {doc_id:?} not in registry ({n} op(s))");
            return false;
        };
        // Each `host.apply` journals itself via the host recorder (A3), under
        // this batch's author (set one-shot per op inside the kernel).
        for op in ops {
            match apply_one_op_kernel(host, op, &author) {
                Ok(_) => any_applied = true,
                // Document layer rejects mutations on read-only origins (source library
                // drill-in, bundled library) — surface ONE banner per batch.
                Err(lunco_doc::Reject::ReadOnly) => hit_read_only = true,
                Err(e) => bevy::log::warn!("[doc_ops] op failed: {e}"),
            }
        }
        if any_applied {
            registry.mark_changed(doc_id);
        }
    }

    if hit_read_only {
        if let Some(mut cs) = world.get_resource_mut::<lunco_doc_bevy::DocumentDiagnostics>() {
            // Don't clobber a real compile error.
            if cs.error_message(doc_id).is_none() {
                cs.set_error_message(
                    doc_id,
                    "Read-only library tab — edits rejected. \
                     Use File → Duplicate to Workspace to create an \
                     editable copy."
                        .to_string(),
                );
            }
        }
    }

    any_applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_modelica_runtime::{EditorModelicaActor, ModelicaModel};

    #[derive(Component)]
    struct SceneGeometry;

    #[test]
    fn closing_a_document_despawns_only_document_created_actors() {
        let mut app = App::new();
        app.init_resource::<ModelicaDocuments>()
            .add_observer(close_document);
        let doc = app
            .world_mut()
            .resource_mut::<ModelicaDocuments>()
            .allocate(
                "model Probe end Probe;".into(),
                lunco_doc::PathlessOrigin::untitled("Probe"),
            );
        let model = || ModelicaModel {
            document: doc,
            ..Default::default()
        };
        let pin = || lunco_workspace::PinnedDocumentRuntimeOwner {
            document: doc,
            runtime: lunco_workspace::DocumentRuntimeOwner::Application,
        };
        let supplied = app.world_mut().spawn((SceneGeometry, model(), pin())).id();
        let editor = app
            .world_mut()
            .spawn((EditorModelicaActor, model(), pin()))
            .id();
        for entity in [supplied, editor] {
            app.world_mut()
                .resource_mut::<ModelicaDocuments>()
                .link(entity, doc)
                .unwrap();
        }

        app.world_mut().trigger(CloseDocument { doc_id: doc });
        app.world_mut().flush();

        assert!(app.world().get_entity(editor).is_err());
        let supplied = app.world().entity(supplied);
        assert!(supplied.contains::<SceneGeometry>());
        assert!(!supplied.contains::<ModelicaModel>());
        assert!(!supplied.contains::<lunco_workspace::PinnedDocumentRuntimeOwner>());
        let documents = app.world().resource::<ModelicaDocuments>();
        assert!(documents.host(doc).is_none());
        assert!(documents.entities_linked_to(doc).is_empty());
    }
}
