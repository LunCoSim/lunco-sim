//! Per-document record of loads the workbench requested.
//!
//! The workbench reserves a document identity, opens its tab and sends
//! `LoadModelicaDocument` to the engine. It holds one [`OpeningState`] per
//! reserved [`DocumentId`] until the engine announces
//! `ModelicaDocumentLoaded` or `ModelicaDocumentLoadFailed`. Each entry owns a
//! [`lunco_status_core::status_bus::BusyHandle`] that keeps a
//! `(BusyScope::Document, "opening"|"drill-in")` entry on the bus meanwhile.
//!
//! **This is not the loading-state authority.** UI panels query the
//! [`lunco_status_core::status_bus::StatusBus`] directly
//! (`bus.is_busy(BusyScope::Document(d.0))` or
//! `bus.lifecycle(...)`) so a single predicate covers every async
//! stage that contributes to a doc's view (parse, projection,
//! reparse, future fetch/index/etc.). The accessors here (`detail`,
//! `progress`, `drill_in_qualified`) return
//! metadata *about* the in-flight load — display name, drill-in
//! target — used by tab-title / placeholder-snapshot
//! code that needs to know what the doc *will be* before it's
//! installed.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use std::collections::HashMap;

use lunco_modelica_api::load::{ModelicaDocumentLoadFailed, ModelicaDocumentLoaded};

/// One requested document load.
pub enum OpeningState {
    /// A file or bundled model.
    FileLoad {
        display_name: String,
        /// Keeps a `(Document(doc_id), "opening")` entry on the
        /// [`lunco_status_core::status_bus::StatusBus`] until the engine
        /// announces the load. Rendering a diagram is a separate,
        /// demand-driven operation.
        busy: lunco_status_core::status_bus::BusyHandle,
    },
    /// A library class slice, opened by
    /// [`crate::ui::panels::canvas_diagram::drill_into_class`]; keeps a
    /// `(Document(doc_id), "drill-in")` bus entry.
    DrillIn {
        qualified: String,
        busy: lunco_status_core::status_bus::BusyHandle,
    },
}

impl OpeningState {
    fn busy(&mut self) -> &mut lunco_status_core::status_bus::BusyHandle {
        match self {
            OpeningState::FileLoad { busy, .. } | OpeningState::DrillIn { busy, .. } => busy,
        }
    }
}

/// Per-document load record. Panels that need *metadata about*
/// an in-flight open (tab title, placeholder snapshot) read via the
/// accessors below. "Is this doc busy?" queries belong on the
/// [`lunco_status_core::status_bus::StatusBus`], not here.
#[derive(Resource, Default)]
pub struct DocumentOpenings {
    pub in_flight: HashMap<DocumentId, OpeningState>,
}

impl DocumentOpenings {
    /// Qualified class name of an in-flight drill-in for `doc`, if
    /// any. Used by placeholder snapshot code (`model_view/context.rs`)
    /// to construct tab titles + URIs before the doc is installed.
    pub fn drill_in_qualified(&self, doc: DocumentId) -> Option<&str> {
        match self.in_flight.get(&doc)? {
            OpeningState::DrillIn { qualified, .. } => Some(qualified.as_str()),
            _ => None,
        }
    }

    pub fn insert(&mut self, doc: DocumentId, state: OpeningState) {
        self.in_flight.insert(doc, state);
    }

    pub fn remove(&mut self, doc: DocumentId) -> Option<OpeningState> {
        self.in_flight.remove(&doc)
    }

    /// End admitted work and return its owned state for reservation cleanup.
    pub fn cancel(&mut self, doc: DocumentId) -> Option<OpeningState> {
        let mut opening = self.remove(doc)?;
        let busy = opening.busy();
        busy.set_outcome(lunco_status_core::status_bus::BusyOutcome::Cancelled);
        Some(opening)
    }

    pub fn get_mut(&mut self, doc: DocumentId) -> Option<&mut OpeningState> {
        self.in_flight.get_mut(&doc)
    }

    pub fn doc_ids(&self) -> Vec<DocumentId> {
        self.in_flight.keys().copied().collect()
    }
}

/// In-flight per-document `StatusBus` handles for AST reparse —
/// the debounced background parse that runs after a free-form source
/// edit. Distinct from file-load / drill-in openings
/// because reparse doesn't have its own typed `Task<...>` we can
/// hang a handle off (parse is dispatched through
/// `ModelicaEngineHandle::upsert_document_async`, which takes a
/// caller-provided spawn callback, plus a wasm worker fallback —
/// too many paths to thread a handle through individually).
///
/// Instead, [`track_ast_reparse_busy`] derives "is reparse in
/// flight?" from the document's own `ast_is_stale()` predicate each
/// frame: rising edge mints a `Document(d) / "reparse"` entry on the
/// bus; falling edge drops it. Renders see continuous busy across
/// typing-debounce → parse → AST-install without a per-edit gap.
#[derive(Resource, Default)]
pub struct AstReparseBusyHandles {
    handles: HashMap<DocumentId, lunco_status_core::status_bus::BusyHandle>,
}

/// Edge-triggered tracker for AST reparse state. Mints a `StatusBus`
/// handle when `ast_is_stale()` flips from false → true and drops it
/// when it flips back. Lets the canvas overlay rely on
/// `bus.lifecycle(Document(d), ...)` alone without an ast-stale
/// fallback predicate.
pub fn track_ast_reparse_busy(
    registry: Res<crate::ui::document_context::ModelicaDocuments>,
    mut handles: ResMut<AstReparseBusyHandles>,
    mut bus: ResMut<lunco_status_core::status_bus::StatusBus>,
) {
    use lunco_status_core::status_bus::{BusyScope, StatusBus};
    let mut still_stale: std::collections::HashSet<DocumentId> = Default::default();
    for (doc_id, host) in registry.iter() {
        if !host.document().ast_is_stale() {
            continue;
        }
        still_stale.insert(doc_id);
        if handles.handles.contains_key(&doc_id) {
            continue;
        }
        let h = StatusBus::begin(
            &mut bus,
            BusyScope::Document(doc_id.0),
            "reparse",
            "Reparsing…",
        );
        handles.handles.insert(doc_id, h);
    }
    // Drop handles for docs that are no longer stale (or have been
    // closed). `Drop` clears the bus entry on the next
    // `drain_busy_drops` tick.
    handles.handles.retain(|d, _| still_stale.contains(d));
}

/// In-flight per-document `StatusBus` handles for compile work.
/// Same edge-triggered pattern as [`AstReparseBusyHandles`]: minted
/// when [`lunco_doc_bevy::DocumentDiagnostics::is_compiling`] rises, dropped
/// when it falls — with the terminal outcome (`Succeeded` /
/// `Failed(msg)`) recorded for [`lunco_status_core::status_bus::StatusBus::lifecycle`]
/// consumers.
///
/// Compile runs in the off-thread Modelica worker; the dispatch path
/// (`commands/compile.rs::on_compile_model`) is far enough from the
/// completion path (`worker.rs` result handler) that threading a
/// handle through both would be invasive. Derive-from-state covers
/// both paths with a single system.
#[derive(Resource, Default)]
pub struct CompileBusyHandles {
    handles: HashMap<DocumentId, lunco_status_core::status_bus::BusyHandle>,
}

/// Edge-triggered tracker for per-doc compile lifecycle. Mints a
/// `(Document(d), "compile")` bus entry when `CompileState`
/// transitions into `Compiling`, drops it (with `Failed(msg)` if
/// the terminal state is `Error`) when it transitions out.
pub fn track_compile_busy(
    compile_states: Res<lunco_doc_bevy::DocumentDiagnostics>,
    registry: Res<crate::ui::document_context::ModelicaDocuments>,
    mut handles: ResMut<CompileBusyHandles>,
    mut bus: ResMut<lunco_status_core::status_bus::StatusBus>,
) {
    use lunco_status_core::status_bus::{BusyOutcome, BusyScope, StatusBus};
    let mut still_compiling: std::collections::HashSet<DocumentId> = Default::default();
    for (doc_id, _host) in registry.iter() {
        if !compile_states.is_compiling(doc_id) {
            continue;
        }
        still_compiling.insert(doc_id);
        if handles.handles.contains_key(&doc_id) {
            continue;
        }
        let h = StatusBus::begin(
            &mut bus,
            BusyScope::Document(doc_id.0),
            "compile",
            "Compiling…",
        );
        handles.handles.insert(doc_id, h);
    }
    // Compile finished (or doc closed) — drop the handle with the
    // appropriate terminal outcome. The bus's `last_outcome` then
    // surfaces compile errors via `lifecycle()` for any panel that
    // wants them.
    let to_drop: Vec<DocumentId> = handles
        .handles
        .keys()
        .filter(|d| !still_compiling.contains(d))
        .copied()
        .collect();
    for doc_id in to_drop {
        if let Some(mut handle) = handles.handles.remove(&doc_id) {
            if let Some(msg) = compile_states.error_message(doc_id) {
                handle.set_outcome(BusyOutcome::Failed(msg.to_string()));
            }
            // Drop on scope exit clears the bus entry.
            let _ = handle;
        }
    }
}

/// `StatusBus` handle for an in-flight Fast Run.
/// [`lunco_modelica_runner::ModelicaRunner`] is a process-global
/// singleton — only one run at a time — so a single `Option` is
/// sufficient. Scope is `Global` because the runner doesn't track
/// which document owns the active experiment.
#[derive(Resource, Default)]
pub struct SimulateBusyHandle {
    handle: Option<lunco_status_core::status_bus::BusyHandle>,
}

/// Edge-triggered tracker for Fast Run lifecycle. Mints when
/// [`lunco_modelica_runner::ModelicaRunner::is_busy`] rises,
/// drops when it falls.
pub fn track_simulate_busy(
    runner: Option<Res<lunco_modelica_runner::ModelicaRunnerResource>>,
    mut state: ResMut<SimulateBusyHandle>,
    mut bus: ResMut<lunco_status_core::status_bus::StatusBus>,
) {
    use lunco_status_core::status_bus::{BusyScope, StatusBus};
    let Some(runner) = runner else { return };
    let busy = runner.0.is_busy();
    match (busy, state.handle.is_some()) {
        (true, false) => {
            state.handle = Some(StatusBus::begin(
                &mut bus,
                BusyScope::Global,
                "simulate",
                "Running…",
            ));
        }
        (false, true) => {
            state.handle = None;
        }
        _ => {}
    }
}

/// Keep egui painting while loads are in flight, so the loading overlay
/// animates.
pub fn repaint_while_opening(
    openings: Res<DocumentOpenings>,
    mut egui: Query<&mut bevy_egui::EguiContext>,
) {
    if !openings.in_flight.is_empty() {
        for mut context in &mut egui {
            context.get_mut().request_repaint();
        }
    }
}

/// Bind the tabs opened on a reserved identity to the document the engine
/// installed, which is a resident document of the same file when it differs.
/// A load nobody here requested (the engine's `OpenFile`) shows the
/// document's tab in the active perspective, creating it when the document
/// has none; reopening a resident document focuses its existing tab.
pub fn on_modelica_document_loaded(
    trigger: On<ModelicaDocumentLoaded>,
    mut openings: ResMut<DocumentOpenings>,
    mut tabs: ResMut<crate::model_tabs::ModelTabs>,
    mut workspace: ResMut<lunco_workspace::WorkspaceResource>,
    mut commands: Commands,
) {
    let ModelicaDocumentLoaded {
        requested,
        document,
    } = *trigger.event();
    let requested_here = openings.remove(requested).is_some();
    for (_, tab) in tabs.iter_mut_for_doc(requested) {
        tab.doc = document;
    }
    if !requested_here {
        let tab_id = tabs.any_for_doc(document).unwrap_or_else(|| {
            let tab_id = tabs.ensure_for(document, None);
            if let Some(tab) = tabs.get_mut(tab_id) {
                tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
            }
            tab_id
        });
        commands.trigger(lunco_workbench_core::commands::OpenTab {
            kind: crate::ui::MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });
    }
    workspace.active_document = Some(document);
}

/// Report a failed load and close the tabs opened on its reserved identity.
pub fn on_modelica_document_load_failed(
    trigger: On<ModelicaDocumentLoadFailed>,
    mut openings: ResMut<DocumentOpenings>,
    mut tabs: ResMut<crate::model_tabs::ModelTabs>,
    mut bus: ResMut<lunco_status_core::status_bus::StatusBus>,
    mut cache: ResMut<crate::package_tree::PackageTreeCache>,
    mut commands: Commands,
) {
    let failure = trigger.event();
    bus.push(
        "open",
        if failure.cancelled {
            lunco_status_core::status_bus::StatusLevel::Warn
        } else {
            lunco_status_core::status_bus::StatusLevel::Error
        },
        failure.message.clone(),
    );
    if let Some(mut opening) = openings.remove(failure.requested) {
        opening.busy().set_outcome(if failure.cancelled {
            lunco_status_core::status_bus::BusyOutcome::Cancelled
        } else {
            lunco_status_core::status_bus::BusyOutcome::Failed(failure.message.clone())
        });
    }
    cache
        .in_memory_models
        .retain(|entry| entry.doc != failure.requested);
    let tab_ids: Vec<_> = tabs
        .iter_mut_for_doc(failure.requested)
        .map(|(id, _)| id)
        .collect();
    for tab_id in tab_ids {
        commands.trigger(lunco_workbench_core::commands::CloseTab {
            kind: crate::ui::MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });
        tabs.close_tab(tab_id);
    }
}

#[cfg(test)]
mod loaded_document_tests {
    use super::*;

    #[test]
    fn a_loaded_document_finishes_opening_and_binds_its_tabs() {
        use lunco_status_core::status_bus::{BusyScope, StatusBus, drain_busy_drops};

        let mut app = App::new();
        app.init_resource::<DocumentOpenings>()
            .insert_resource(lunco_workspace::WorkspaceResource::new())
            .init_resource::<crate::model_tabs::ModelTabs>()
            .init_resource::<StatusBus>()
            .add_observer(on_modelica_document_loaded)
            .add_systems(Update, drain_busy_drops);
        let requested = DocumentId::new(1);
        let resident = DocumentId::new(2);
        let busy = StatusBus::begin(
            &mut app.world_mut().resource_mut::<StatusBus>(),
            BusyScope::Document(requested.0),
            "opening",
            "Loading hidden document…",
        );
        app.world_mut().resource_mut::<DocumentOpenings>().insert(
            requested,
            OpeningState::FileLoad {
                display_name: "Hidden".into(),
                busy,
            },
        );
        let tab = app
            .world_mut()
            .resource_mut::<crate::model_tabs::ModelTabs>()
            .ensure_for(requested, None);
        app.world_mut().trigger(ModelicaDocumentLoaded {
            requested,
            document: resident,
        });
        app.update();
        assert!(
            !app.world()
                .resource::<StatusBus>()
                .is_busy(BusyScope::Document(requested.0)),
            "a hidden or text-only document must not wait for diagram rendering"
        );
        assert_eq!(
            app.world()
                .resource::<crate::model_tabs::ModelTabs>()
                .get(tab)
                .map(|state| state.doc),
            Some(resident)
        );
        assert_eq!(
            app.world()
                .resource::<lunco_workspace::WorkspaceResource>()
                .active_document,
            Some(resident)
        );
    }
}
