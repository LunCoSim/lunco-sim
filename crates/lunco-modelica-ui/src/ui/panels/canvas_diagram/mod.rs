//! The diagram of a Modelica class, inside its model tab.
//!
//! ```text
//!   ModelicaDocument ── projecting ──▶ Scene ── publish ──▶ surface `modelica_diagram`
//!          ▲                                                        │
//!          └──────── ops ◀── edits (commands) ◀── Rhai policy ◀─────┘
//! ```
//!
//! Each tab owns a [`CanvasDocState`]: the scene, the view and the selection.
//! The shown class is projected into its scene in the background; [`publish`]
//! turns that into rows and pictures of the HTML surface. What the user does
//! comes back as commands ([`edits`]) that change the source, and the scene
//! follows with the next projection.

use bevy::prelude::*;
use lunco_canvas::{Scene, Selection, Viewport};
use lunco_doc::DocumentId;
use lunco_modelica_ast::annotations::{CoordinateSystem, GraphicItem, LunCoPlotNode};

use crate::model_tabs_types::{TabId, TabRenderContext};

mod decorations;
mod drops;
pub mod duplicates;
mod edge;
mod edits;
mod live;
pub mod loads;
mod menus;
mod node;
mod notes;
mod ops;
mod palette;
mod pictures;
mod plots;
mod port;
mod projecting;
mod projection;
mod publish;
mod pulse;
mod rows;
mod semantic;

pub(crate) use loads::{DrillIntoClassRequested, on_drill_into_class_requested};
pub(crate) use ops::{ApplyOpsRequested, apply_ops, on_apply_ops_requested};
// `__register_on_auto_arrange_diagram` is the registrar `#[on_command]` generates
// next to the handler; `register_commands!` in `ui::commands` names the observer by
// path, so the generated helper has to travel with it through this re-export.
pub use crate::doc_ops::{PendingStructuralOps, apply_one_op_as, drain_pending_structural_ops};
pub(crate) use drops::take as take_drops;
pub use duplicates::{DuplicateBinding, PendingDuplicates, drive_duplicate_loads};
pub use edge::ConnectionEdgeData;
pub use loads::drill_into_class;
pub use node::IconNodeData;
pub use ops::{
    __register_on_auto_arrange_diagram, active_class_for_doc, active_class_for_doc_ctx,
    apply_ops_public,
};
pub use palette::{DiagramProjectionLimits, PaletteSettings};
pub use projection::{ProjectionDependencyWait, ProjectionOutcome, ProjectionTask};
pub(crate) use publish::DIAGRAM;
pub use pulse::{Flashing, Pulse, drive_pending_api_connections, drive_pending_api_focus};

pub(crate) fn install(app: &mut App) {
    app.init_resource::<publish::DiagramFeed>().add_systems(
        Update,
        publish::publish.run_if(lunco_exposure_core::publication_due()),
    );
    edits::install(app);
    drops::install(app);
}

/// Width of a component without an authored extent: the usual Modelica icon,
/// `{{-10,-10},{10,10}}`.
pub(super) const ICON_W: f32 = 20.0;

/// Coordinate-system types + the two conversion functions between
/// them. Named wrappers around plain `(f32, f32)` so every place
/// the sign flip happens is explicit and typed.
///
/// Conventions:
///
/// - [`crate::ui::panels::canvas_diagram::ModelicaPos`] — Modelica `.mo` source convention. +Y up.
///   Ranges typically `-100..100` per axis. This is the authored
///   coordinate that lands in `annotation(Placement(...))`.
///
/// - [`lunco_canvas::Pos`] — canvas world coordinate. +Y DOWN
///   (screen convention). This is what the canvas scene / viewport
///   consume and what hit-testing / rendering operates on.
///
/// The two differ only in the sign of Y. Keeping them as separate
/// types makes mis-conversion a type error instead of a silent off-
/// by-flip.
pub mod coords {
    use lunco_canvas::Pos as CanvasPos;

    /// Modelica-convention 2D point (+Y up).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct ModelicaPos {
        pub x: f32,
        pub y: f32,
    }

    impl ModelicaPos {
        pub const fn new(x: f32, y: f32) -> Self {
            Self { x, y }
        }
    }

    /// Canvas world (+Y down) → Modelica (+Y up).
    #[inline]
    pub fn canvas_to_modelica(c: CanvasPos) -> ModelicaPos {
        ModelicaPos { x: c.x, y: -c.y }
    }

    /// Modelica (+Y up) → canvas world (+Y down).
    #[inline]
    pub fn modelica_to_canvas(m: ModelicaPos) -> CanvasPos {
        CanvasPos::new(m.x, -m.y)
    }

    /// Canvas rect-min → Modelica centre. Used when committing a
    /// drag: the user's drag target lands as the icon's top-left in
    /// canvas coordinates, but Modelica placements are centre-
    /// anchored, so we shift by half the icon extent.
    #[inline]
    pub fn canvas_min_to_modelica_center(min: CanvasPos, icon_w: f32, icon_h: f32) -> ModelicaPos {
        canvas_to_modelica(CanvasPos::new(min.x + icon_w * 0.5, min.y + icon_h * 0.5))
    }
}

/// What a class draws in its diagram besides its components: the coordinate
/// system, the graphics and the plots of its `Diagram` annotation.
pub type Backdrop = (CoordinateSystem, Vec<GraphicItem>, Vec<LunCoPlotNode>);

/// The components and wires of a tab's diagram, how it is looked at and what is
/// selected in it.
pub struct DiagramCanvas {
    pub scene: Scene,
    pub viewport: Viewport,
    pub selection: Selection,
    pub show_edges: bool,
}

impl Default for DiagramCanvas {
    fn default() -> Self {
        Self {
            scene: Scene::new(),
            viewport: Viewport::default(),
            selection: Selection::default(),
            show_edges: true,
        }
    }
}

/// The diagram of one tab.
#[derive(Default)]
pub struct CanvasDocState {
    pub canvas: DiagramCanvas,
    /// The document generation the scene was made from; 0 before the first one.
    pub last_seen_gen: u64,
    /// Hash of the part of the source a projection reads. A generation that
    /// changed only comments or spacing needs no projection.
    pub last_seen_source_hash: u64,
    /// That hash of the current source, with the generation it is of.
    pub source_hash: Option<(u64, u64)>,
    /// Show the whole diagram once it is there.
    pub pending_fit: bool,
    /// Instance name, share of the view and whether to select it, for the next
    /// projected scene.
    pub pending_component: Option<(String, f32, bool)>,
    /// The class the scene was made from.
    pub last_seen_target: Option<String>,
    /// The instance of the shown class inside the simulated model. Its values
    /// have names below this one.
    pub target_unit_instance: Option<String>,
    /// Why the last projection failed. It stays visible until the source, the
    /// class or the layout changes.
    pub projection_error: Option<String>,
    /// Source roots the next projection waits for. Its busy handle keeps the
    /// document in Loading until they are there or the wait is over.
    pub projection_wait: Option<ProjectionDependencyWait>,
    pub projection_task: Option<ProjectionTask>,
    pub backdrop: Option<Backdrop>,
    /// What flashes after an API edit.
    pub pulses: Vec<Pulse>,
    /// The view of a restored session, taken by the first projection instead of
    /// fitting the diagram.
    pub pending_view: Option<Viewport>,
    /// Project once more although nothing changed, keeping the view: a library
    /// that is now loaded has the icons that were missing.
    pub force_reproject: bool,
    pub semantic_mode: bool,
    pub semantic_epoch: u64,
}

/// The diagrams of all tabs. Each tab has its own, so two tabs with the same
/// class have separate views and selections.
#[derive(Resource, Default)]
pub struct CanvasDiagramState {
    tabs: std::collections::BTreeMap<TabId, (DocumentId, CanvasDocState)>,
    /// Views of restored documents, for the first tab that shows each.
    pending_view_restore: std::collections::HashMap<DocumentId, Viewport>,
}

impl CanvasDiagramState {
    /// Project every diagram once more in place.
    pub fn request_reproject_all(&mut self) {
        for (_, state) in self.tabs.values_mut() {
            state.force_reproject = true;
        }
    }

    /// End every source-root wait that includes `root`, which has loaded or
    /// failed. The next projection reads the root's new state.
    pub fn end_source_root_waits(&mut self, root: &str) {
        for (_, state) in self.tabs.values_mut() {
            let wait = state.projection_wait.as_ref();
            if wait.is_some_and(|wait| wait.roots.iter().any(|waiting| waiting == root)) {
                state.projection_wait = None;
            }
        }
    }

    /// End every source-root wait of `doc` at `generation` with `error`.
    pub fn reject_source_root_wait(&mut self, doc: DocumentId, generation: u64, error: &str) {
        for (_, state) in self.tabs.values_mut() {
            let wait = state.projection_wait.as_ref();
            if wait.is_some_and(|wait| wait.doc == doc && wait.generation == generation) {
                state.projection_wait = None;
                state.projection_error = Some(format!(
                    "Modelica source dependencies could not be admitted: {error}"
                ));
            }
        }
    }

    pub fn tab(&self, tab: TabId) -> Option<&CanvasDocState> {
        self.tabs.get(&tab).map(|(_, state)| state)
    }

    pub fn tab_mut(&mut self, tab: TabId) -> Option<&mut CanvasDocState> {
        self.tabs.get_mut(&tab).map(|(_, state)| state)
    }

    /// The documents that a tab shows as a diagram.
    pub fn docs(&self) -> std::collections::BTreeSet<DocumentId> {
        self.tabs.values().map(|(doc, _)| *doc).collect()
    }

    pub fn doc_of(&self, tab: TabId) -> Option<DocumentId> {
        self.tabs.get(&tab).map(|(doc, _)| *doc)
    }

    /// The diagram of a tab, new if the tab had none or showed another document.
    pub fn get_mut_for_tab(&mut self, tab: TabId, doc: DocumentId) -> &mut CanvasDocState {
        if self.doc_of(tab) != Some(doc) {
            let pending_view = self.pending_view_restore.remove(&doc);
            let state = CanvasDocState {
                pending_view,
                ..default()
            };
            self.tabs.insert(tab, (doc, state));
        }
        let (_, state) = self.tabs.get_mut(&tab).expect("the tab was just added");
        state
    }

    /// Keep the view of a restored document until a tab shows it.
    pub fn stash_pending_view(&mut self, doc: DocumentId, view: Viewport) {
        self.pending_view_restore.insert(doc, view);
    }

    /// Drop the diagrams of a document that left the registry.
    pub fn drop_doc(&mut self, doc: DocumentId) {
        self.tabs.retain(|_, (of, _)| *of != doc);
        self.pending_view_restore.remove(&doc);
    }

    /// Drop the diagram of a closed tab.
    pub fn drop_tab(&mut self, tab: TabId) {
        self.tabs.remove(&tab);
    }

    /// The diagram of the first tab that shows a document.
    pub fn get_for_doc(&self, doc: DocumentId) -> Option<&CanvasDocState> {
        let mut tabs = self.tabs.values();
        tabs.find(|(of, _)| *of == doc).map(|(_, state)| state)
    }

    pub fn get_mut_for_doc(&mut self, doc: DocumentId) -> Option<&mut CanvasDocState> {
        let mut tabs = self.tabs.values_mut();
        tabs.find(|(of, _)| *of == doc).map(|(_, state)| state)
    }

    pub fn iter_mut(
        &mut self,
    ) -> impl Iterator<Item = (TabId, DocumentId, &mut CanvasDocState)> + '_ {
        let tabs = self.tabs.iter_mut();
        tabs.map(|(tab, (doc, state))| (*tab, *doc, state))
    }
}

/// Cancel any in-flight projection task on a tab that isn't the
/// active tab.
///
/// On wasm, `AsyncComputeTaskPool` runs cooperatively on the main
/// thread. A projection that started for a tab the user has since
/// navigated away from keeps running through every `should_stop()`
/// check (which returns false because nobody flips its `cancel`
/// flag) all the way to completion, burning main-thread cycles the
/// active tab needs. This system flips the flag on every non-active
/// tab each Update tick — the running task short-circuits at its
/// next yield point and returns an empty Scene we'll discard.
///
/// Native: harmless. Real worker threads make the cooperative cancel
/// less critical (the projection still runs to completion off-thread)
/// but throwing away its result earlier saves a tiny amount of work.
pub fn cancel_inactive_projections(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut state: ResMut<CanvasDiagramState>,
) {
    let active = workspace.as_deref().and_then(|ws| ws.active_document);
    for (_tab_id, doc_id, ds) in state.iter_mut() {
        // Cancel projections on any tab whose doc isn't the active
        // doc. We don't have a "currently focused tab" pointer, but
        // doc-level matching is conservative enough: same-doc tabs
        // (splits) keep going so the focused split's neighbours stay
        // current.
        if Some(doc_id) == active {
            continue;
        }
        if let Some(t) = ds.projection_task.as_ref() {
            t.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// The document of the tab that is being rendered, or else the active one.
pub fn active_doc_from_world(world: &World) -> Option<DocumentId> {
    let rendered = world.get_resource::<TabRenderContext>();
    if let Some((doc, _)) = rendered.and_then(|context| context.current()) {
        return Some(doc);
    }
    world
        .resource::<lunco_workspace::WorkspaceResource>()
        .active_document
}

/// [`active_doc_from_world`] for a panel.
pub fn active_doc_from_world_ctx(ctx: &lunco_workbench_core::PanelCtx) -> Option<DocumentId> {
    let rendered = ctx.resource::<TabRenderContext>();
    if let Some((doc, _)) = rendered.and_then(|context| context.current()) {
        return Some(doc);
    }
    ctx.resource::<lunco_workspace::WorkspaceResource>()?
        .active_document
}

/// The grid moved nodes stop at. The Settings menu flips `enabled` and picks
/// the step.
///
/// Step is in Modelica world units (not screen pixels) so the visible
/// grid spacing stays constant across zooms. Typical choices for the
/// standard `{{-100,-100},{100,100}}` diagram coord system:
///   * `2` — fine (matches common source library placement granularity)
///   * `5` — medium
///   * `10` — coarse (matches typical integer placements in source library)
#[derive(bevy::prelude::Resource)]
pub struct CanvasSnapSettings {
    pub enabled: bool,
    pub step: f32,
}

impl Default for CanvasSnapSettings {
    fn default() -> Self {
        // On by default. Step = 5 Modelica units — the OMEdit
        // default and the value most source library example placements are
        // authored to (common placement extents are multiples of 5
        // or 10). Fine enough to reach typical target positions,
        // coarse enough that every drag produces a visibly
        // different "tick" as the icon crosses grid lines.
        Self {
            enabled: true,
            step: 5.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_of_one_document_have_their_own_diagrams() {
        let mut state = CanvasDiagramState::default();
        let doc = DocumentId::new(1);
        assert!(state.tab(17).is_none());
        state.get_mut_for_tab(17, doc).last_seen_gen = 42;
        assert_eq!(state.get_mut_for_tab(18, doc).last_seen_gen, 0);
        assert_eq!(state.tab(17).unwrap().last_seen_gen, 42);
        state.drop_tab(17);
        assert!(state.tab(17).is_none());
        assert!(state.get_for_doc(doc).is_some());
    }

    #[test]
    fn a_tab_that_shows_another_document_starts_anew() {
        let mut state = CanvasDiagramState::default();
        let [first, second] = [1, 2].map(DocumentId::new);
        state.get_mut_for_tab(17, first).last_seen_gen = 42;
        assert_eq!(state.get_mut_for_tab(17, second).last_seen_gen, 0);
        assert!(state.get_for_doc(first).is_none());
    }
}
