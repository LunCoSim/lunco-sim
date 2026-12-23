//! USD **connection canvas** — a node-graph view of a scene's wiring.
//!
//! A second projector over the generic `lunco-canvas` substrate (the Modelica
//! diagram is the first). It reads the live composed USD stage and renders each
//! wiring-relevant prim as a node and each co-sim connection / physics joint as
//! an edge; dragging port-to-port authors a `SetConnection`, and Delete clears
//! a wire or removes a prim — all through the journaled USD command path.
//!
//! # Pipeline
//!
//! ```text
//!   CanonicalStage (composed USD)
//!         │  collect_graph()          (read complete authored topology)
//!         ▼
//!   Vec<PrimNode> + Vec<Wire>
//!         │  project_schema()         (explicit authored schema view)
//!         │  build_scene()            (pure: relevance filter + layering)
//!         ▼
//!   lunco_canvas::Scene → Canvas → egui
//!         ▲                 │
//!         └── SceneEvent ───┘  → UsdOp (SetConnection / RemovePrim) → ApplyUsdOps
//! ```
//!
//! The producer runs on the **main thread** (the stage is `!Send`) only while
//! its workbench panel is visible. Initial admission reads the complete
//! scene or document; later typed scene-change batches
//! refresh only affected prim subtrees. A layout is rebuilt only when the
//! projected graph changes, so unrelated edits, pan / zoom / drag, and
//! selection preserve the current canvas. Rhai chooses automatic placement on
//! bounded workers; named view documents retain independent manual placements. The Diagram mode inspects
//! full USD topology with cached hierarchy navigation; Authored schema mode
//! edits explicitly marked boundaries through the document command owner.

mod activity;
mod authoring;
mod drop_assets;
mod groups;
mod icons;
mod inspection;
mod layout;
mod navigation;
mod projection;
mod runtime_interactions;
mod toolbar;
mod view_files;
mod visuals;
mod workspace;
pub use activity::{sample as sample_activity, sample_due as activity_due};
pub use authoring::{ApplyConnectionBinding, BindingEndpoint, BindingPair};
pub use layout::{LayoutJobs, update_layouts};
pub(super) fn init_workspace(app: &mut App) {
    workspace::init(app);
    authoring::init(app);
    // Component icons are read from Modelica sources.
    if !app.is_plugin_added::<lunco_modelica_runtime::ModelicaSourceAssetPlugin>() {
        app.add_plugins(lunco_modelica_runtime::ModelicaSourceAssetPlugin);
    }
    app.add_systems(Update, icons::refresh);
}
pub use view_files::{init_view_commands, poll_view_files, view_files_pending};

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_canvas::{Canvas, EdgeId, NodeId, PortRef, Scene, SceneEvent, VisualRegistry};
use lunco_workbench_core::{
    Panel, PanelCtx, PanelId, PanelScrollPolicy, PanelSlot, WorkbenchSnapshot,
};

use lunco_doc::diagram_view::DiagramViewDocument;
use lunco_doc::{Document, DocumentHost, DocumentId};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneChangeBatch};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, canonical::CanonicalStages};
use lunco_usd_document::document::{LayerId, UsdOp};
use lunco_usd_viewport_core::{UsdPreviewId, UsdPreviewSession, UsdViewportState};

use projection::{
    EDGE_KIND, NODE_KIND, PrimNode, UsdPrimNodeData, UsdWireData, Wire, WireKind, build_scene,
    collect_graph, collect_prim, project_diagram, project_schema, replace_affected_projection,
    schema_roots, wire_owners_affected_by_paths,
};

pub use lunco_usd_ui::USD_CONNECTION_CANVAS_PANEL_ID as USD_CANVAS_PANEL_ID;

/// Build the visual registry for the USD canvas — one node kind, one edge kind.
fn build_registry() -> VisualRegistry {
    let mut reg = VisualRegistry::new();
    reg.register_node_kind(NODE_KIND, |data: &lunco_canvas::NodeData| match data
        .downcast_ref::<UsdPrimNodeData>()
    {
        Some(d) => visuals::node_visual(d),
        None => visuals::UsdPrimNodeVisual {
            local_binding_count: 0,
            icon: None,
            type_name: String::new(),
            programs: String::new(),
            accent: None,
            is_body: false,
            is_boundary: false,
        },
    });
    reg.register_edge_kind(EDGE_KIND, |data: &lunco_canvas::NodeData| match data
        .downcast_ref::<UsdWireData>()
    {
        Some(d) => visuals::edge_visual(d),
        None => visuals::UsdWireVisual {
            kind: WireKind::Dataflow,
        },
    });
    reg
}

/// One scene mount or preview lease canvas plus its resolved bindings so the
/// write-back path knows which document and authored layer to use.
pub struct UsdCanvasSessionState {
    canvas: Canvas,
    canvas_rect: Option<lunco_canvas::Rect>,
    source_root: Option<Entity>,
    source_uri: Option<String>,
    entities: HashMap<String, Entity>,
    view_document: Option<DocumentHost<DiagramViewDocument>>,
    selected_view: String,
    new_view_name: String,
    view_file_path: String,
    saved_view_generation: u64,
    /// Stage currently projected — used to detect a scene swap.
    stage_id: Option<AssetId<UsdStageAsset>>,
    /// Editable document backing `stage_id`, if resolvable. A preview lease is
    /// created only for an open document, so edits are never kept as a local
    /// canvas-only mutation.
    doc: Option<DocumentId>,
    /// Authored layer selected by this preview lease.
    edit_target: Option<LayerId>,
    /// Document generation captured with the preview projection.
    generation: u64,
    /// Canonical stage generation represented by the cached path and graph data.
    canonical_generation: Option<u64>,
    /// Hash of the last projected topology; a rebuild is skipped while it holds
    /// so interaction (pan/zoom/drag/select) isn't stomped every frame.
    topo_hash: u64,
    built: bool,
    /// Frame-to-fit request. Set by the producer on a stage swap; consumed by
    /// the panel's first render, which alone knows the real widget size (the
    /// producer only has a nominal guess).
    frame_request: Option<navigation::FrameTarget>,
    /// Viewport produced by the last automatic system fit. A completed layout
    /// refits only while the viewport still equals it, so an explicit frame,
    /// pan or zoom made before the layout lands is never overwritten.
    system_fit: Option<(lunco_canvas::Pos, f32)>,
    layout_revision: u64,
    layout_request: Option<lunco_hooks::HookValue>,
    /// True from a layout request until its result (or failure) is applied;
    /// card positions are provisional while it is set.
    layout_pending: bool,
    navigation_history: Vec<navigation::NavigationEntry>,
    navigation_restore: Option<(lunco_canvas::Pos, f32)>,
    details_open: bool,
    inspection: inspection::ConnectionIndex,
    expanded_scene: Option<Scene>,
    group_plan: Vec<groups::Group>,
    scope_search: String,
    /// Complete collected topology retained so changing the active authored
    /// schema root is a presentation operation, not a stage reload.
    source_nodes: Vec<PrimNode>,
    source_wires: Vec<Wire>,
    runtime_interactions: runtime_interactions::RuntimeInteractions,
    workspace: workspace::Workspace,
    activity: activity::Activity,
    icons: icons::Icons,
    /// All composed prim paths, including prims without ECS projections.
    /// Structural deltas use this index to re-read only the affected subtree.
    source_prim_paths: BTreeSet<String>,
    /// Changes received while the preview projection is settling.
    pending_changes: CanvasStageChanges,
    schema_roots: Vec<String>,
    active_schema_root: Option<String>,
    /// Explicit full-topology inspection versus authored schema editing.
    diagram_mode: bool,
    diagram_root: String,
    include_descendants: bool,
    /// Cached hierarchy choices, derived only when source topology changes.
    diagram_roots: BTreeSet<String>,
    /// Projected links that cannot resolve against authored node interfaces.
    unresolved_links: Vec<String>,
    published_diagnostic: String,
    published_layout_revision: u64,
    published_error: Option<String>,
    /// Last rejected graph edit. Keep it next to the graph so an invalid drag
    /// cannot disappear as a no-op between frames.
    last_error: Option<String>,
}

impl Default for UsdCanvasSessionState {
    fn default() -> Self {
        let mut canvas = Canvas::new(build_registry());
        // USD scenes can contain many composed participants.  The generic
        // canvas minimum (0.25) is intentionally comfortable for hand-built
        // diagrams, but it prevents a composed flight stack from ever fitting
        // in one frame.  The connection view owns this scale policy because
        // it knows the scene is a document-sized graph, not a small sketch.
        canvas.viewport.config.zoom_min = 0.001;
        canvas.tool = Box::new(
            lunco_canvas::DefaultTool::with_validator(validate_connection)
                .with_geometry_refresh(projection::route_edges)
                .without_waypoint_editing(),
        );
        let mut edges = lunco_canvas::EdgesLayer::new(canvas.registry.clone());
        edges.trace_selection = true;
        canvas.layers[1] = Box::new(edges);
        Self {
            canvas,
            canvas_rect: None,
            source_root: None,
            source_uri: None,
            entities: HashMap::new(),
            view_document: None,
            selected_view: "Overview".into(),
            new_view_name: String::new(),
            view_file_path: String::new(),
            saved_view_generation: 0,
            stage_id: None,
            doc: None,
            edit_target: None,
            generation: 0,
            canonical_generation: None,
            topo_hash: 0,
            built: false,
            frame_request: None,
            system_fit: None,
            layout_revision: 0,
            layout_request: None,
            layout_pending: false,
            navigation_history: Vec::new(),
            navigation_restore: None,
            details_open: false,
            inspection: Default::default(),
            expanded_scene: None,
            group_plan: Vec::new(),
            scope_search: String::new(),
            source_nodes: Vec::new(),
            source_wires: Vec::new(),
            runtime_interactions: Default::default(),
            workspace: Default::default(),
            activity: Default::default(),
            icons: Default::default(),
            source_prim_paths: BTreeSet::new(),
            pending_changes: CanvasStageChanges::default(),
            schema_roots: Vec::new(),
            active_schema_root: None,
            diagram_mode: true,
            diagram_root: "/".into(),
            include_descendants: false,
            diagram_roots: BTreeSet::new(),
            unresolved_links: Vec::new(),
            published_diagnostic: String::new(),
            published_layout_revision: 0,
            published_error: None,
            last_error: None,
        }
    }
}

impl UsdCanvasSessionState {
    fn clear(&mut self) {
        *self = Self {
            layout_revision: self.layout_revision.wrapping_add(1),
            details_open: self.details_open,
            ..Default::default()
        };
    }

    fn source_lease(&self) -> Option<CanvasSourceLease> {
        Some(CanvasSourceLease {
            root: self.source_root?,
            stage: self.stage_id?,
            document: self.doc,
        })
    }

    /// Reproject cached facts after explicit navigation; never reread USD in paint.
    fn rebuild_view(&mut self) {
        self.expanded_scene = None;
        self.group_plan.clear();
        let (nodes, wires) = self.project_view();
        self.topo_hash = topology_hash(&nodes, &wires);
        self.unresolved_links = projection::unresolved_links(&nodes, &wires);
        self.canvas.scene = build_scene(nodes, wires);
        layout::request(self);
        self.restore_placements();
        self.canvas.selection.clear();
        self.inspection = Default::default();
        self.frame_request = self
            .canvas
            .scene
            .bounds()
            .map(|_| navigation::FrameTarget::System);
    }

    /// True while the viewport is still the last automatic system fit.
    fn viewport_is_system_fit(&self) -> bool {
        self.system_fit == Some((self.canvas.viewport.center, self.canvas.viewport.zoom))
    }

    fn restore_placements(&mut self) {
        if let Some(full) = self.expanded_scene.take() {
            self.canvas.scene = full;
        }
        let Some(definition) = self
            .view_document
            .as_ref()
            .and_then(|host| host.document().data().views.get(&self.selected_view))
        else {
            return;
        };
        let placements = &definition.positions;
        let ids: Vec<_> = self.canvas.scene.nodes().map(|(id, _)| *id).collect();
        for id in ids {
            let Some(node) = self.canvas.scene.node_mut(id) else {
                continue;
            };
            if let Some(path) = projection::diagram_key(node) {
                if let Some(pos) = placements.get(path) {
                    if pos.x.abs() > f64::from(f32::MAX) || pos.y.abs() > f64::from(f32::MAX) {
                        self.last_error = Some(format!(
                            "View position for {path} exceeds the canvas rendering range"
                        ));
                        continue;
                    }
                    // Explicit validated f64 -> f32 canvas rendering boundary.
                    let canvas_position = lunco_canvas::Pos::new(pos.x as f32, pos.y as f32);
                    node.rect = lunco_canvas::Rect::from_min_size(
                        canvas_position,
                        node.rect.width(),
                        node.rect.height(),
                    );
                }
            }
        }
        projection::route_edges(&mut self.canvas.scene);
        groups::project(self);
        workspace::refresh(self);
        icons::apply(self);
        runtime_interactions::bind(self);
    }

    fn project_view(&self) -> (Vec<PrimNode>, Vec<Wire>) {
        if self.diagram_mode {
            project_diagram(
                &self.source_nodes,
                &self.source_wires,
                &self.diagram_root,
                self.include_descendants,
            )
        } else {
            self.active_schema_root
                .as_deref()
                .map(|root| project_schema(&self.source_nodes, &self.source_wires, root))
                .unwrap_or_default()
        }
    }
}

/// Active scene and session-keyed connection canvases. Interaction state (pan, zoom,
/// graph selection, and chosen schema root) belongs to its preview lease.
#[derive(Resource)]
pub struct UsdCanvasState {
    scene: UsdCanvasSessionState,
    show_scene: bool,
    sessions: HashMap<UsdPreviewId, UsdCanvasSessionState>,
    placements: Vec<drop_assets::PendingPlacement>,
}

impl Default for UsdCanvasState {
    fn default() -> Self {
        Self {
            scene: Default::default(),
            show_scene: true,
            sessions: Default::default(),
            placements: Default::default(),
        }
    }
}

/// Exact structural source admitted by an asynchronous diagram operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CanvasSourceLease {
    root: Entity,
    stage: AssetId<UsdStageAsset>,
    document: Option<DocumentId>,
}

impl lunco_core::SceneResource for UsdCanvasState {
    fn clear_scene(&mut self) {
        *self = Self {
            show_scene: self.show_scene,
            // Isolated editor previews have document lifetime.
            sessions: std::mem::take(&mut self.sessions),
            ..Default::default()
        };
    }
}

fn retire_closed_diagram_document(
    event: On<lunco_doc_bevy::DocumentClosed>,
    mut views: ResMut<UsdCanvasState>,
    mut layouts: ResMut<LayoutJobs>,
    mut files: ResMut<view_files::PendingViewFiles>,
    mut results: ResMut<lunco_core::CommandResults>,
) {
    views
        .sessions
        .retain(|_, state| state.doc != Some(event.doc));
    layouts.retire_document(event.doc);
    files.retire_document(event.doc, &mut results);
}

/// Order-stable hash of the projected topology (paths + connectors + wires).
/// Node positions and selection are intentionally excluded so a drag doesn't
/// trigger a re-layout.
fn topology_hash(nodes: &[projection::PrimNode], wires: &[projection::Wire]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for n in nodes {
        n.path.hash(&mut h);
        n.type_name.hash(&mut h);
        n.is_body.hash(&mut h);
        n.schema_root.hash(&mut h);
        n.schema_node.hash(&mut h);
        n.display_name.hash(&mut h);
        n.schema_column.hash(&mut h);
        n.schema_row.hash(&mut h);
        n.inputs.hash(&mut h);
        n.outputs.hash(&mut h);
        n.connectors.hash(&mut h);
        n.port_types.hash(&mut h);

        n.port_sources.hash(&mut h);
        n.programs.hash(&mut h);
        n.collections.hash(&mut h);
        n.variants.hash(&mut h);
        n.usd_origin.hash(&mut h);
        n.boundary.hash(&mut h);
        n.referenced_ports.hash(&mut h);
    }
    for w in wires {
        w.kind.hash(&mut h);
        w.source_path.hash(&mut h);
        w.source_conn.hash(&mut h);
        w.target_path.hash(&mut h);
        w.target_conn.hash(&mut h);
    }
    h.finish()
}

#[derive(Clone, Default)]
struct CanvasStageChanges {
    stage_generation: Option<u64>,
    resynced_roots: Vec<String>,
    info_paths: Vec<String>,
}

impl CanvasStageChanges {
    fn merge(&mut self, changes: &Self) {
        if changes.stage_generation.is_some() {
            self.stage_generation = changes.stage_generation;
        }
        self.resynced_roots
            .extend(changes.resynced_roots.iter().cloned());
        self.info_paths.extend(changes.info_paths.iter().cloned());
        self.resynced_roots.sort_unstable();
        self.resynced_roots.dedup();
        self.info_paths.sort_unstable();
        self.info_paths.dedup();
    }

    fn has_paths(&self) -> bool {
        !self.resynced_roots.is_empty() || !self.info_paths.is_empty()
    }
}

fn path_is_within(path: &str, root: &str) -> bool {
    path == root
        || (root == "/" && path.starts_with('/'))
        || path
            .strip_prefix(root)
            .is_some_and(|remainder| remainder.starts_with('/'))
}

/// Build subsystem choices from graph participants and their USD ancestry.
/// Every composed prim can expose its own interface schema or child topology.
fn diagram_roots(nodes: &[PrimNode]) -> BTreeSet<String> {
    let mut roots = BTreeSet::from(["/".to_string()]);
    for node in nodes {
        roots.insert(node.path.clone());
        let mut path = node.path.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            roots.insert(parent.to_string());
            path = parent;
        }
    }
    roots
}

fn indexed_subtree(paths: &BTreeSet<String>, root: &str) -> Vec<String> {
    // USD child paths form a contiguous lexical range after their exact root.
    paths
        .range(root.to_string()..)
        .take_while(|path| path_is_within(path, root))
        .cloned()
        .collect()
}

fn sort_graph(nodes: &mut [PrimNode], wires: &mut [Wire]) {
    nodes.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    wires.sort_unstable_by(|a, b| {
        (
            a.owner_path.as_str(),
            a.source_path.as_str(),
            a.source_conn.as_str(),
            a.target_path.as_str(),
            a.target_conn.as_str(),
            matches!(a.kind, WireKind::Joint),
        )
            .cmp(&(
                b.owner_path.as_str(),
                b.source_path.as_str(),
                b.source_conn.as_str(),
                b.target_path.as_str(),
                b.target_conn.as_str(),
                matches!(b.kind, WireKind::Joint),
            ))
    });
}

/// View-model producer (WP-8): reads active scene and open preview composed stages and
/// rebuilds its canvas scene when the topology changes. Runs on the main thread
/// because `StageView` is `!Send`.
pub fn produce_usd_canvas(
    server: Res<AssetServer>,
    asset_roots: Option<Res<lunco_assets_core::TwinRoots>>,
    q: Query<(Entity, &UsdPrimPath)>,
    path_changes: Query<(Entity, &UsdPrimPath), Changed<UsdPrimPath>>,
    q_parents: Query<&ChildOf>,
    stages: Res<Assets<UsdStageAsset>>,
    mut canonical: NonSendMut<CanonicalStages>,
    viewport_state: Option<Res<UsdViewportState>>,
    mounts: Res<lunco_core::SceneMountState>,
    workbench: Option<Res<WorkbenchSnapshot>>,
    mut views: ResMut<UsdCanvasState>,
    mut scene_change_reader: MessageReader<UsdSceneChangeBatch>,
    participants: Option<Res<lunco_core_runtime::SimulationBarrierParticipants>>,
) {
    let viewport = viewport_state.as_deref();
    let open: HashSet<_> = viewport
        .into_iter()
        .flat_map(|v| v.sessions())
        .map(|s| s.id())
        .collect();
    views.sessions.retain(|preview, _| open.contains(preview));
    let live = mounts
        .active_root()
        .and_then(|root| q.get(root).ok().map(|(_, path)| (root, path)));
    if live.is_none() && views.scene.source_root.is_some() {
        views.scene.clear();
    }
    if !workbench
        .as_deref()
        .is_some_and(|snapshot| snapshot.is_panel_visible(USD_CANVAS_PANEL_ID))
    {
        return;
    }
    let mut changes_by_stage: HashMap<AssetId<UsdStageAsset>, CanvasStageChanges> = HashMap::new();
    for change in scene_change_reader.read() {
        let changes = changes_by_stage.entry(change.stage_id).or_default();
        changes.stage_generation = Some(change.stage_generation);
        changes
            .resynced_roots
            .extend(change.resynced_prim_paths.iter().cloned());
        changes
            .info_paths
            .extend(change.info_prim_paths.iter().cloned());
    }
    if let Some((root, path)) = live {
        produce_usd_canvas_session(
            None,
            path.stage_handle.clone(),
            root,
            None,
            0,
            true,
            &q,
            &path_changes,
            &q_parents,
            &stages,
            asset_roots.as_deref(),
            &mut canonical,
            &mut views.scene,
            changes_by_stage.get(&path.stage_handle.id()),
            &server,
        );
        runtime_interactions::refresh(
            &mut views.scene,
            participants.as_deref(),
            &q,
            &q_parents,
            !path_changes.is_empty(),
        );
    }
    for session in viewport.into_iter().flat_map(|v| v.sessions()) {
        let Some(handle) = session.stage_handle() else {
            views.sessions.remove(&session.id());
            continue;
        };
        let state = views.sessions.entry(session.id()).or_default();
        produce_usd_canvas_session(
            Some(session.doc()),
            handle.clone(),
            session.scene_root(),
            Some(session.edit_target().clone()),
            session.projected_generation(),
            session.projection_ready(),
            &q,
            &path_changes,
            &q_parents,
            &stages,
            asset_roots.as_deref(),
            &mut canonical,
            state,
            changes_by_stage.get(&handle.id()),
            &server,
        );
    }
}

fn produce_usd_canvas_session(
    doc: Option<DocumentId>,
    handle: Handle<UsdStageAsset>,
    preview_root: Entity,
    edit_target: Option<LayerId>,
    generation: u64,
    ready: bool,
    q: &Query<(Entity, &UsdPrimPath)>,
    path_changes: &Query<(Entity, &UsdPrimPath), Changed<UsdPrimPath>>,
    q_parents: &Query<&ChildOf>,
    stages: &Assets<UsdStageAsset>,
    asset_roots: Option<&lunco_assets_core::TwinRoots>,
    canonical: &mut CanonicalStages,
    state: &mut UsdCanvasSessionState,
    changes: Option<&CanvasStageChanges>,
    server: &AssetServer,
) {
    let stage_id = handle.id();

    // A lease replacement invalidates the complete interaction model before a
    // new stage becomes available; a loading document cannot show or edit the
    // previous document's graph.
    let identity_changed = state.doc != doc
        || state.stage_id != Some(stage_id)
        || state.source_root != Some(preview_root);
    if identity_changed {
        state.clear();
    }
    let mut accumulated_changes = std::mem::take(&mut state.pending_changes);
    if let Some(changes) = changes {
        accumulated_changes.merge(changes);
    }
    if !ready {
        state.pending_changes = accumulated_changes;
        return;
    }
    // The mount publishes its root entity before USD projection assigns the
    // root path. Admit the view only after that authoritative identity exists.
    let Ok((_, root_prim)) = q.get(preview_root) else {
        state.pending_changes = accumulated_changes;
        return;
    };
    if root_prim.path.is_empty() {
        state.pending_changes = accumulated_changes;
        return;
    }
    let source_uri = stages
        .get(&handle)
        .and_then(|asset| asset.recipe.as_ref())
        .map(|recipe| {
            lunco_assets_core::asset_path::source_uri_for_address(&recipe.root_id, asset_roots)
        });
    state.source_uri = match source_uri.transpose() {
        Ok(uri) => uri,
        Err(error) => {
            state.last_error = Some(format!("Diagram source identity: {error}"));
            return;
        }
    };
    if state.view_document.is_none() {
        if let Some(uri) = state.source_uri.as_ref() {
            state.diagram_root = root_prim.path.clone();
            let mut host = DocumentHost::new(DiagramViewDocument::new(uri.clone()));
            let definition = lunco_doc::diagram_view::DiagramView {
                scope: state.diagram_root.clone(),
                include_descendants: false,
                positions: Default::default(),
                ..Default::default()
            };
            if let Err(error) = host.apply(lunco_doc::Mutation::local(
                lunco_doc::diagram_view::DiagramViewOp::SetView {
                    name: "Overview".into(),
                    view: Some(definition),
                },
            )) {
                state.last_error = Some(error.to_string());
            }
            state.saved_view_generation = host.document().generation();
            state.view_document = Some(host);
        }
    }
    state.edit_target = edit_target;
    state.source_root = Some(preview_root);
    let is_preview_entity =
        |entity: Entity| lunco_usd_bevy_scene::is_preview_entity(entity, preview_root, q_parents);
    if canonical.get(stage_id).is_none() {
        if let Some(stage_asset) = stages.get(&handle) {
            canonical.get_or_build(stage_id, stage_asset);
        }
    }
    let Some(cs) = canonical.get(stage_id) else {
        return;
    };
    let canonical_generation = cs.generation();
    let has_path_changes = accumulated_changes.has_paths();
    let changes = accumulated_changes
        .stage_generation
        .is_some()
        .then_some(&accumulated_changes);
    let delta_is_current = changes.is_some_and(|changes| {
        changes.stage_generation == Some(canonical_generation)
            && state.canonical_generation
                == changes
                    .stage_generation
                    .map(|generation| generation.wrapping_sub(1))
    });
    let full_rebuild = identity_changed
        || !state.built
        || (has_path_changes && !delta_is_current)
        || (!has_path_changes
            && (state.generation != generation
                || state.canonical_generation != Some(canonical_generation)));
    if !full_rebuild && !has_path_changes {
        return;
    }

    let view = cs.view();
    let prim_paths_for_log;
    if full_rebuild {
        state.entities = q
            .iter()
            .filter(|(entity, p)| p.stage_handle.id() == stage_id && is_preview_entity(*entity))
            .map(|(entity, p)| (p.path.clone(), entity))
            .collect();
        let prim_paths: Vec<String> = view
            .prim_paths()
            .into_iter()
            .map(|path| path.to_string())
            .collect();
        let (mut source_nodes, mut source_wires) = collect_graph(&view, &prim_paths);
        sort_graph(&mut source_nodes, &mut source_wires);
        state.source_nodes = source_nodes;
        state.source_wires = source_wires;
        state.source_prim_paths = prim_paths.iter().cloned().collect();
        prim_paths_for_log = prim_paths.len();
    } else {
        let changes = changes.expect("incremental projection has a path change");
        let mut affected_paths: HashSet<String> = HashSet::new();
        for root in &changes.resynced_roots {
            let subtree = indexed_subtree(&state.source_prim_paths, root);
            for path in subtree {
                state.source_prim_paths.remove(&path);
                state.entities.remove(&path);
                affected_paths.insert(path);
            }
        }
        let mut pending = changes.resynced_roots.clone();
        while let Some(path) = pending.pop() {
            let Ok(prim) = openusd::sdf::Path::new(&path) else {
                state.last_error = Some(format!("Invalid USD change path: {path}"));
                bevy::log::warn!("[usd-canvas] invalid USD change path: {path}");
                return;
            };
            pending.extend(
                view.children(&prim)
                    .into_iter()
                    .map(|child| child.to_string()),
            );
            affected_paths.insert(path);
        }
        affected_paths.extend(changes.info_paths.iter().cloned());

        for (entity, path) in path_changes.iter() {
            if path.stage_handle.id() == stage_id
                && is_preview_entity(entity)
                && changes
                    .resynced_roots
                    .iter()
                    .any(|root| path_is_within(&path.path, root))
            {
                state.entities.insert(path.path.clone(), entity);
                affected_paths.insert(path.path.clone());
            }
        }

        let affected_wire_owners = wire_owners_affected_by_paths(
            &state.source_wires,
            &changes.resynced_roots,
            &changes.info_paths,
        );
        let mut paths_to_read: HashSet<String> = affected_paths.clone();
        paths_to_read.extend(affected_wire_owners.iter().cloned());
        let mut paths_to_read: Vec<String> = paths_to_read.into_iter().collect();
        paths_to_read.sort_unstable();

        let mut replacement_nodes = Vec::with_capacity(affected_paths.len());
        let mut replacement_wires = Vec::new();
        for path in &paths_to_read {
            if let Some(mut projection) = collect_prim(&view, path) {
                if affected_paths.contains(path) {
                    state.source_prim_paths.insert(path.clone());
                    if let Some(node) = projection.node {
                        replacement_nodes.push(node);
                    }
                }
                replacement_wires.append(&mut projection.wires);
            }
        }
        replace_affected_projection(
            &mut state.source_nodes,
            &mut state.source_wires,
            &changes.resynced_roots,
            &changes.info_paths,
            &affected_wire_owners,
            replacement_nodes,
            replacement_wires,
        );
        sort_graph(&mut state.source_nodes, &mut state.source_wires);
        prim_paths_for_log = state.source_prim_paths.len();
    }

    projection::resolve_referenced_interfaces(&view, &mut state.source_nodes, &state.source_wires);
    let roots = schema_roots(&state.source_nodes);
    state.diagram_roots = diagram_roots(&state.source_nodes);
    if !state.diagram_roots.contains(&state.diagram_root) {
        state.last_error = Some(format!(
            "USD scope {} is unavailable; showing the source with automatic layout",
            state.diagram_root
        ));
        state.diagram_root = "/".into();
    }
    let active_root = state
        .active_schema_root
        .as_ref()
        .filter(|root| roots.contains(root))
        .cloned();
    state.active_schema_root = active_root.clone();
    let (nodes, wires) = state.project_view();
    let hash = topology_hash(&nodes, &wires);

    if state.built && state.stage_id == Some(stage_id) && state.topo_hash == hash {
        state.schema_roots = roots;
        state.active_schema_root = active_root;
        state.generation = generation;
        state.canonical_generation = Some(canonical_generation);
        return;
    }

    state.unresolved_links = projection::unresolved_links(&nodes, &wires);
    let scene = build_scene(nodes, wires);
    let bounds = scene.bounds();
    bevy::log::debug!(
        "[usd-canvas] root {:?} rebuilt: {} prim entities -> {} nodes, {} edges",
        preview_root,
        prim_paths_for_log,
        scene.node_count(),
        scene.edge_count()
    );
    if state.built {
        state.navigation_restore = Some((state.canvas.viewport.center, state.canvas.viewport.zoom));
    }
    state.expanded_scene = None;
    state.group_plan.clear();
    state.canvas.scene = scene;
    layout::request(state);
    state.restore_placements();
    state.canvas.selection.clear();
    state.schema_roots = roots;
    state.active_schema_root = active_root;
    state.topo_hash = hash;
    state.stage_id = Some(stage_id);
    state.built = true;
    state.doc = doc;
    state.generation = generation;
    state.canonical_generation = Some(canonical_generation);
    icons::prepare(
        state,
        server,
        asset_roots,
        stages
            .get(&handle)
            .and_then(|asset| canonical.native_asset_paths_for(stage_id, asset)),
    );
    if bounds.is_some() {
        state.frame_request = Some(
            state
                .navigation_restore
                .map(|(center, zoom)| navigation::FrameTarget::Viewport(center, zoom))
                .unwrap_or(navigation::FrameTarget::System),
        );
    }
}

/// Wake the connection graph for visible-panel changes and authored stage
/// updates. Preview lifecycle changes still wake the producer while hidden so
/// closed preview state is retired without reading the composed stage.
pub fn editor_canvas_changed(
    viewport: Option<Res<UsdViewportState>>,
    mounts: Res<lunco_core::SceneMountState>,
    revision: Res<lunco_usd_bevy_scene::UsdStageRevision>,
    workbench: Option<Res<WorkbenchSnapshot>>,
    participants: Option<Res<lunco_core_runtime::SimulationBarrierParticipants>>,
    views: Res<UsdCanvasState>,
) -> bool {
    let access_revision = participants
        .as_deref()
        .map(|owner| owner.scenario_plan_revision());
    let access_changed = views.scene.built
        && mounts.active_root().is_some()
        && views.scene.runtime_interactions.revision != access_revision;
    let viewport_changed = viewport.is_some_and(|state| state.is_changed());
    let visible = workbench
        .as_deref()
        .is_some_and(|snapshot| snapshot.is_panel_visible(USD_CANVAS_PANEL_ID));
    viewport_changed
        || mounts.is_changed()
        || (visible
            && (revision.is_changed()
                || access_changed
                || workbench.is_some_and(|snapshot| snapshot.is_changed())))
}

// ─── Write-back: SceneEvent → UsdOp ─────────────────────────────────────────

/// Authored endpoint lists captured before a canvas event removes its edge.
struct EdgeSink {
    endpoints: Vec<(String, String, String, Vec<String>, String)>,
}

fn edge_sink(scene: &Scene, id: EdgeId) -> Option<EdgeSink> {
    let edge = scene.edge(id)?;
    let kind = edge.data.downcast_ref::<UsdWireData>()?.kind;
    if kind == WireKind::Joint {
        return None;
    }
    let mut endpoints = Vec::new();
    for (sink, source) in [(&edge.to, &edge.from), (&edge.from, &edge.to)] {
        let (sink_node, sink_port) = groups::endpoint(scene, sink).ok()?;
        let (source_node, source_port) = groups::endpoint(scene, source).ok()?;
        let data = sink_node.data.downcast_ref::<UsdPrimNodeData>()?;
        let source_path = format!("{}.{}", source_node.origin.as_deref()?, source_port);
        let sources = data
            .port_sources
            .get(sink_port)
            .cloned()
            .unwrap_or_default();
        if sources.contains(&source_path) {
            endpoints.push((
                sink_node.origin.clone()?,
                sink_port.into(),
                data.port_types.get(sink_port)?.clone(),
                sources,
                source_path,
            ));
        }
    }
    Some(EdgeSink { endpoints })
}

/// Resolve causal direction or selected-system interface forwarding and author
/// the exact sink property. Presentation identities never enter USD edits.
fn connection_endpoints<'a>(
    scene: &Scene,
    from: &'a PortRef,
    to: &'a PortRef,
) -> Result<(&'a PortRef, &'a PortRef), String> {
    if from == to {
        return Err("A port cannot connect to itself".into());
    }
    let kind = |pr: &PortRef| -> Result<String, String> {
        let (node, name) = groups::endpoint(scene, pr)?;
        node.ports
            .iter()
            .find(|p| p.id.as_str() == name)
            .map(|p| p.kind.as_str().to_string())
            .ok_or_else(|| format!("Connection port {name} is absent"))
    };
    let from_kind = kind(from)?;
    let to_kind = kind(to)?;
    let boundary = |pr: &PortRef| {
        scene
            .node(pr.node)
            .and_then(|node| node.data.downcast_ref::<UsdPrimNodeData>())
            .and_then(|data| data.boundary)
    };
    let (source, sink) = match (from_kind.as_str(), to_kind.as_str()) {
        ("output", "input") => (from, to),
        ("input", "output") => (to, from),
        ("acausal", "acausal") => (from, to),
        ("input", "input") if boundary(from) == Some(projection::BoundaryRole::Inputs) => {
            (from, to)
        }
        ("input", "input") if boundary(to) == Some(projection::BoundaryRole::Inputs) => (to, from),
        ("output", "output") if boundary(to) == Some(projection::BoundaryRole::Outputs) => {
            (from, to)
        }
        ("output", "output") if boundary(from) == Some(projection::BoundaryRole::Outputs) => {
            (to, from)
        }
        _ => {
            return Err(format!(
                "cannot connect `{from_kind}` to `{to_kind}`; use an output/input pair or two acausal connectors"
            ));
        }
    };
    let property_type = |endpoint: &PortRef| -> Result<String, String> {
        let (node, port) = groups::endpoint(scene, endpoint)?;
        node.data
            .downcast_ref::<UsdPrimNodeData>()
            .and_then(|data| data.port_types.get(port))
            .cloned()
            .ok_or_else(|| format!("USD port {port} has no declared property type"))
    };
    let source_type = property_type(source)?;
    let sink_type = property_type(sink)?;
    if !openusd::sdf::ValueTypeName::from(source_type.as_str())
        .agrees_with(&openusd::sdf::ValueTypeName::from(sink_type.as_str()))
    {
        return Err(format!("cannot connect USD {source_type} to {sink_type}"));
    }
    Ok((source, sink))
}

fn validate_connection(scene: &Scene, from: &PortRef, to: &PortRef) -> Result<(), String> {
    connection_endpoints(scene, from, to).map(|_| ())
}

fn connect_op(
    scene: &Scene,
    from: &PortRef,
    to: &PortRef,
    edit_target: &LayerId,
) -> Result<UsdOp, String> {
    let (source, sink) = connection_endpoints(scene, from, to)?;
    let (source_node, source_conn) = groups::endpoint(scene, source)?;
    let (sink_node, sink_conn) = groups::endpoint(scene, sink)?;
    let source_prim = source_node
        .origin
        .as_ref()
        .ok_or("Source card has no USD origin")?;
    let sink_prim = sink_node
        .origin
        .clone()
        .ok_or("Sink card has no USD origin")?;
    let data = sink_node
        .data
        .downcast_ref::<UsdPrimNodeData>()
        .ok_or("Sink has no typed USD facts")?;
    let sink_type = data
        .port_types
        .get(sink_conn)
        .ok_or("USD sink has no declared property type")?;
    let mut sources = data
        .port_sources
        .get(sink_conn)
        .cloned()
        .unwrap_or_default();
    let source = format!("{source_prim}.{source_conn}");
    if !sources.contains(&source) {
        sources.push(source);
    }
    Ok(UsdOp::SetConnection {
        edit_target: edit_target.clone(),
        path: sink_prim,
        name: sink_conn.to_string(),
        type_name: sink_type.clone(),
        sources,
    })
}

/// Turn one frame's scene events into USD ops. `node_origin` / `edge_sinks` are
/// snapshotted before `Canvas::ui` mutates the scene (deleted nodes/edges are
/// gone from `scene` by the time this runs); `EdgeCreated` reads the still-valid
/// post-`ui` scene for port kinds.
fn build_ops(
    scene: &Scene,
    node_origin: &HashMap<NodeId, String>,
    edge_sinks: &HashMap<EdgeId, EdgeSink>,
    events: &[SceneEvent],
    edit_target: &LayerId,
) -> Result<Vec<UsdOp>, String> {
    let mut ops = Vec::new();
    let mut removals: std::collections::BTreeMap<(String, String), (String, Vec<String>)> =
        Default::default();
    let mut remove = |sink: &EdgeSink| {
        for (prim, connector, type_name, sources, source) in &sink.endpoints {
            let entry = removals
                .entry((prim.clone(), connector.clone()))
                .or_insert_with(|| (type_name.clone(), sources.clone()));
            entry.1.retain(|path| path != source);
        }
    };
    for ev in events {
        match ev {
            SceneEvent::EdgeCreated { from, to, .. } => {
                ops.push(connect_op(scene, from, to, edit_target)?);
            }
            SceneEvent::EdgeDeleted { id } => {
                if let Some(sink) = edge_sinks.get(id) {
                    remove(sink);
                } else {
                    return Err("this link has no editable USD property connection; edit physics joints in the joint editor".into());
                }
            }
            SceneEvent::NodeDeleted { id, orphaned_edges } => {
                // Clear any dataflow wire that fed this prim, then remove it.
                for eid in orphaned_edges {
                    if let Some(sink) = edge_sinks.get(eid) {
                        remove(sink);
                    }
                }
                if let Some(path) = node_origin.get(id) {
                    ops.push(UsdOp::RemovePrim {
                        edit_target: edit_target.clone(),
                        path: path.clone(),
                    });
                } else {
                    return Err("System interface terminals cannot be deleted; edit the USD properties instead".into());
                }
            }
            _ => {}
        }
    }
    let mut clear_ops = Vec::new();
    for ((path, name), (type_name, sources)) in removals {
        clear_ops.push(UsdOp::SetConnection {
            edit_target: edit_target.clone(),
            path,
            name,
            type_name,
            sources,
        });
    }
    clear_ops.extend(ops);
    Ok(clear_ops)
}

// ─── Panel ──────────────────────────────────────────────────────────────────

pub struct UsdCanvasPanel;

impl Panel for UsdCanvasPanel {
    fn id(&self) -> PanelId {
        USD_CANVAS_PANEL_ID
    }
    fn title(&self) -> String {
        "Connections".into()
    }
    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Editor
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Center
    }
    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::SelfManaged
    }
    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        let viewport = ctx.resource::<UsdViewportState>();
        let focused_preview = viewport.and_then(UsdViewportState::focused_preview_id);
        let projection_ready = focused_preview
            .and_then(|preview| viewport.and_then(|state| state.session(preview)))
            .is_some_and(UsdPreviewSession::projection_ready);
        ctx.resource_scope::<UsdCanvasState, ()>(|ctx, views| {
            let show_scene = views.show_scene;
            let preview = focused_preview;
            let state = if show_scene {
                &mut views.scene
            } else {
                let Some(preview) = preview else { toolbar::source_picker(ui, ctx, views.show_scene); ui.label("Choose a USD document in the Twin Browser."); return; };
                if !projection_ready { ui.label("The selected USD preview is settling."); return; }
                let Some(state) = views.sessions.get_mut(&preview) else { ui.label("The document is being projected."); return; };
                state
            };
            if !state.built {
                toolbar::source_picker(ui, ctx, views.show_scene);
                if ctx.resource::<lunco_core::SceneMountState>().and_then(|scene| scene.active_root()).is_none() {
                    ui.label("No scene is open. Open a USD document or load a scene to inspect connections.");
                } else {
                    ui.label("The loaded USD scene is being projected.");
                }
                return;
            }
            let show_controls = ctx.resource::<lunco_theme::DiagramPresentationSettings>()
                .is_none_or(|settings| settings.show_controls);
            if show_controls { toolbar::render(ui, ctx, state, show_scene); }
            state.activity.requested.clear();
            if show_controls { workspace::controls(ui, ctx, state); }
            if state.workspace.mode != workspace::Presentation::Topology {
                workspace::render(ui, ctx, state);
                return;
            }
            if !state.diagram_mode && state.active_schema_root.is_none() {
                ui.label("Select an authored schema to inspect its connections.");
                return;
            }

            if state.canvas.scene.node_count() == 0 {
                ui.centered_and_justified(|ui| {
                    ui.label("This system has no visible models. Use the breadcrumbs to return to its parent.");
                });
                return;
            }

            // Snapshot origins + sinks BEFORE `ui` mutates the scene, so deleted
            // nodes/edges can still be resolved for their write-back op.
            state.canvas.read_only = show_scene;
            state.canvas.show_controls = show_controls;
            state.canvas.movable_layout = true;
            let node_origin: HashMap<NodeId, String> = if show_scene { HashMap::new() } else { state
                .canvas
                .scene
                .nodes()
                .filter_map(|(id, n)| n.data.downcast_ref::<UsdPrimNodeData>().filter(|data| data.boundary.is_none()).and_then(|_| n.origin.clone()).map(|o| (*id, o)))
                .collect() };
            let edge_sinks: HashMap<EdgeId, EdgeSink> = if show_scene { HashMap::new() } else { state
                .canvas
                .scene
                .edges()
                .filter_map(|(id, _)| edge_sink(&state.canvas.scene, *id).map(|s| (*id, s)))
                .collect() };
            let full = ui.available_rect_before_wrap();
            let gap = ui.spacing().item_spacing.x;
            let side_width = ui.spacing().interact_size.x * 12.0;
            let show_details = show_controls && state.details_open && full.width() > side_width * 2.2;
            let graph_rect = if show_details { egui::Rect::from_min_max(full.min, egui::pos2(full.max.x - side_width - gap, full.max.y)) } else { full };
            // Consume a pending frame-to-fit now that the real widget size is
            // known (the producer can only guess it).
            if let Some(target) = state.frame_request.take() {
                let system = matches!(target, navigation::FrameTarget::System);
                let (bounds, natural_scale) = match target {
                    navigation::FrameTarget::Viewport(center, zoom) => { state.canvas.viewport.snap_to(center, zoom); (None, false) },
                    navigation::FrameTarget::System => (state.canvas.scene.bounds(), false),
                    navigation::FrameTarget::Node(key) => (state.canvas.scene.nodes().find(|(_, node)| projection::diagram_key(node) == Some(key.as_str())).map(|(_, node)| node.rect), true),
                };
                if let Some(bounds) = bounds {
                    let rect = lunco_canvas::Rect::from_min_max(lunco_canvas::Pos::new(0.0, 0.0), lunco_canvas::Pos::new(graph_rect.width().max(1.0), graph_rect.height().max(1.0)));
                    let (center, zoom) = state.canvas.viewport.fit_values(bounds, rect, 48.0);
                    // One diagram unit per UI point is the natural card scale.
                    state.canvas.viewport.snap_to(center, if natural_scale { zoom.min(1.0) } else { zoom });
                }
                state.system_fit = system.then(|| (state.canvas.viewport.center, state.canvas.viewport.zoom));
            }

            state.inspection.refresh(&state.canvas.scene);
            if show_details {
                let side = egui::Rect::from_min_max(egui::pos2(graph_rect.max.x + gap, full.min.y), full.max);
                ui.scope_builder(egui::UiBuilder::new().max_rect(side), |ui| inspection::render(ui, ctx, state));
            }
            if show_controls && state.details_open && !show_details {
                let mut open = state.details_open;
                egui::Window::new("Connection details").open(&mut open).default_width(side_width).show(ui.ctx(), |ui| inspection::render(ui, ctx, state));
                state.details_open = open;
            }
            let (response, events) = ui.scope_builder(egui::UiBuilder::new().max_rect(graph_rect), |ui| state.canvas.ui(ui)).inner;
            state.canvas_rect = Some(lunco_canvas::Rect::from_min_max(lunco_canvas::Pos::new(response.rect.min.x, response.rect.min.y), lunco_canvas::Pos::new(response.rect.max.x, response.rect.max.y)));
            groups::frames(ui, ctx, state, graph_rect);
            runtime_interactions::paint(ui, state, graph_rect);
            let activity_time=ctx.resource::<Time<Real>>().map(|time|time.elapsed_secs_f64()).unwrap_or_default();
            activity::paint(ui, state, graph_rect,activity_time);
            drop_assets::drop_ui(ui, &response, state, ctx);
            if show_controls { inspection::connection_guidance(ui, &response, state); }
            response.context_menu(|ui| inspection::context_menu(ui, ctx, state));
            if events.is_empty() {
                return;
            }

            for event in &events {
                match event {
                    SceneEvent::NodeMoved { id, new_min, .. } => {
                        if let Some(group_id) = state.canvas.scene.node(*id).and_then(|n| n.data.downcast_ref::<UsdPrimNodeData>()).and_then(|data| data.group_id.as_ref()) {
                            if let (Some(group), Some(host)) = (state.group_plan.iter().find(|g| &g.id == group_id), state.view_document.as_ref()) {
                                if let Some(rect) = group.rect { ctx.trigger(groups::MoveConnectionGroup { view_id:host.document().id().raw(),group_id:group_id.clone(),dx:f64::from(new_min.x-rect.min.x),dy:f64::from(new_min.y-rect.min.y) }); }
                            }
                            continue;
                        }
                        if let Some(path) = state.canvas.scene.node(*id).and_then(projection::diagram_key).map(str::to_string) {
                            if let Some(host) = state.view_document.as_ref() {
                                ctx.trigger(view_files::MoveConnectionViewNode { view_id: host.document().id().raw(), view: state.selected_view.clone(), path, x: f64::from(new_min.x), y: f64::from(new_min.y) });
                            }
                        }
                    }
                    SceneEvent::NodeDoubleClicked { id } if state.diagram_mode => {
                        if let (Some(key), Some(host)) = (state.canvas.scene.node(*id).and_then(projection::diagram_key), state.view_document.as_ref()) {
                            ctx.trigger(navigation::OpenConnectionNode { view_id: host.document().id().raw(), key: key.into(), program_path: None });
                        }
                    }
                    SceneEvent::ConnectionRejected { reason } => { state.last_error = Some(reason.clone()); }
                    SceneEvent::PortActivated { port } => {
                        if let (Some(host), Some(key)) = (&state.view_document, state.canvas.scene.node(port.node).and_then(projection::diagram_key)) {
                            ctx.trigger(navigation::SelectConnectionElement { view_id: host.document().id().raw(), key: key.into(), port: Some(port.port.as_str().to_string()), reveal: false });
                        }
                    }
                    SceneEvent::SelectionChanged(selection) => {
                        if let Some(path) = selection.nodes().iter().next()
                            .and_then(|id| state.canvas.scene.node(*id))
                            .and_then(|node| node.origin.clone()) {
                            if show_scene {
                                if let Some(target) = state.entities.get(&path) {
                                    ctx.trigger(lunco_scene_selection::SelectEntityTarget { target: *target, intent: lunco_scene_selection::SelectionIntent::Replace });
                                }
                            } else if let Some(preview) = preview {
                                ctx.trigger(crate::selection::SelectUsdPrim { preview, path, extend: false, toggle: false });
                            }
                        }
                    }
                    _ => {}
                }
            }
            if show_scene || events.iter().any(|event| matches!(event, SceneEvent::ConnectionRejected { .. })) {
                return;
            }
            let (Some(doc), Some(edit_target)) = (state.doc, state.edit_target.clone()) else {
                state.rebuild_view();
                state.last_error = Some("No writable USD document target".into());
                return;
            };
            let ops = match build_ops(
                &state.canvas.scene,
                &node_origin,
                &edge_sinks,
                &events,
                &edit_target,
            ) {
                Ok(ops) => {
                    state.last_error = None;
                    ops
                }
                Err(error) => {
                    state.rebuild_view();
                    state.last_error = Some(error);
                    return;
                }
            };
            if ops.is_empty() {
                return;
            }
            ctx.trigger(lunco_usd_core::commands::ApplyUsdOps {
                doc_id: doc,
                parent_gen: Some(state.generation),
                label: "Edit USD connections".to_string(),
                ops,
            });
        });
    }
}
