//! USD **prim tree** panel — the scene's authoring hierarchy.
//!
//! Where the Entity list (`entity_list.rs`) shows the live simulation ECS, this
//! shows the faithful **USD prim hierarchy** of each open Editor preview
//! — `/Assembly → Chassis → Wheel_FL`. It is reconstructed from each
//! document's isolated preview projection; intermediate xforms that carry no
//! entity of their own are synthesized from the path so the structure is complete.
//! That is the structure you navigate when editing an assembly: drill the
//! hierarchy, select a part, tune it in the Inspector.
//!
//! Clicking a node that maps to a preview entity selects it through the same
//! typed selection path used by the viewport; intermediate nodes are pure
//! expanders. The live simulation projection is never selected by this tree.
//!
//! # Reactive shape (WP-8)
//!
//! [`produce_usd_prim_tree`] is the view-model producer: it runs on the main
//! thread (the stage is `!Send`), reads the composed stage for each prim's type,
//! and builds only while the prim-tree panel is visible and the preview is fully
//! projected. Stage identity and change batches keep unrelated viewport and
//! Twin changes from rebuilding the tree. The panel is pure paint over that
//! resource.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};

use bevy::prelude::*;
use egui;
use lunco_camera_core::camera_display_labels;
use lunco_doc::DocumentId;
use lunco_render::SceneCamera;
use lunco_scene_selection::{SelectEntityTarget, SelectionIntent};
use lunco_usd_bevy_scene::{
    UsdPrimDisplayMode, UsdPrimPath, UsdSceneChangeBatch, is_preview_entity,
};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, canonical::CanonicalStages};
use lunco_usd_viewport_core::{
    SetUsdPrimDisplayMode, UsdPreviewId, UsdPrimDisplayModes, UsdViewportState,
};
use lunco_workbench_core::view_model::ViewModelAppExt;
use lunco_workbench_core::{
    Panel, PanelCtx, PanelId, PanelSlot, WorkbenchPanelAppExt, WorkbenchSnapshot,
};
use openusd::sdf::Path as SdfPath;

/// Installs the reusable composed-USD prim hierarchy panel.
pub struct UsdPrimTreeUiPlugin;

impl Plugin for UsdPrimTreeUiPlugin {
    fn build(&self, app: &mut App) {
        app.register_panel(UsdPrimTreePanel::default())
            .init_resource::<UsdPrimTreeView>()
            .add_view_model(produce_usd_prim_tree, editor_prim_tree_changed);
    }
}

const USD_PRIM_TREE_PANEL_ID: PanelId = PanelId("usd_prim_tree");

/// Tree-node identity: the composed USD prim path in one preview lease.
/// Document scope comes from [`UsdViewportState`], so two open files can
/// contain the same paths without colliding.
type NodeKey = String;

/// One node in the prim tree.
struct PrimTreeNode {
    /// Leaf name or readable camera label when this node is a scene camera.
    display_name: String,
    /// Full camera identity retained for the row tooltip, if this is a camera.
    camera_identity: Option<String>,
    /// Composed `typeName`, empty for a synthesized intermediate.
    type_name: String,
    /// The ECS entity for this prim, if one was spawned (selectable).
    entity: Option<Entity>,
    /// Child node keys, sorted by name.
    children: Vec<NodeKey>,
}

/// Render-ready USD prim hierarchy. Derived, never authoritative.
#[derive(Default)]
pub struct UsdPrimTreeSessionView {
    /// Document and stage represented by this cached view.
    doc: Option<DocumentId>,
    stage_id: Option<AssetId<UsdStageAsset>>,
    /// Projected document generation represented by this view.
    generation: u64,
    /// Canonical stage generation represented by this view.
    canonical_generation: Option<u64>,
    nodes: HashMap<NodeKey, PrimTreeNode>,
    /// Top-level node keys, sorted by name.
    roots: Vec<NodeKey>,
    /// Hash of the last projected path set; a rebuild is skipped while it holds.
    hash: u64,
    built: bool,
}

/// Session-keyed USD hierarchy views. Every open preview retains its own
/// composed tree; the panel only paints the focused lease.
#[derive(Resource, Default)]
pub struct UsdPrimTreeView {
    sessions: HashMap<UsdPreviewId, UsdPrimTreeSessionView>,
}

impl UsdPrimTreeView {
    pub(crate) fn focused(&self, viewport: &UsdViewportState) -> Option<&UsdPrimTreeSessionView> {
        viewport
            .focused_preview_id()
            .and_then(|preview| self.sessions.get(&preview))
    }
}

/// Wake the Editor tree for visible-panel changes and explicit preview
/// lifecycle changes. Hidden trees do not traverse the composed stage.
pub fn editor_prim_tree_changed(
    viewport: Option<Res<UsdViewportState>>,
    revision: Res<lunco_usd_bevy_scene::UsdStageRevision>,
    workbench: Option<Res<WorkbenchSnapshot>>,
) -> bool {
    let viewport_changed = viewport.is_some_and(|state| state.is_changed());
    let visible = workbench
        .as_deref()
        .is_some_and(|snapshot| snapshot.is_panel_visible(USD_PRIM_TREE_PANEL_ID));
    viewport_changed
        || (visible
            && (revision.is_changed() || workbench.is_some_and(|snapshot| snapshot.is_changed())))
}

/// View-model producer: rebuild [`UsdPrimTreeView`] from the composed stage when
/// the prim-path set changes.
pub fn produce_usd_prim_tree(
    q: Query<(Entity, &UsdPrimPath, Has<SceneCamera>)>,
    q_parents: Query<&ChildOf>,
    q_callsign: Query<&lunco_core::markers::Callsign>,
    q_catalog_id: Query<&lunco_core::CatalogEntryId>,
    stages: Res<Assets<UsdStageAsset>>,
    mut canonical: NonSendMut<CanonicalStages>,
    mut view: ResMut<UsdPrimTreeView>,
    viewport: Option<Res<UsdViewportState>>,
    workbench: Option<Res<WorkbenchSnapshot>>,
    mut scene_changes: MessageReader<UsdSceneChangeBatch>,
) {
    let Some(viewport) = viewport else {
        view.sessions.clear();
        return;
    };
    let open: std::collections::HashSet<_> = viewport.sessions().map(|s| s.id()).collect();
    view.sessions.retain(|preview, _| open.contains(preview));
    if !workbench
        .as_deref()
        .is_some_and(|snapshot| snapshot.is_panel_visible(USD_PRIM_TREE_PANEL_ID))
    {
        return;
    }
    let scene_changes: Vec<_> = scene_changes.read().collect();

    for session in viewport.sessions() {
        let Some(handle) = session.stage_handle() else {
            view.sessions.remove(&session.id());
            continue;
        };
        let session_view = view.sessions.entry(session.id()).or_default();
        let preview_root = session.scene_root();
        let stage_id = handle.id();
        let doc = session.doc();
        let identity_changed =
            session_view.doc != Some(doc) || session_view.stage_id != Some(stage_id);
        if identity_changed {
            *session_view = UsdPrimTreeSessionView {
                doc: Some(doc),
                stage_id: Some(stage_id),
                generation: session.projected_generation(),
                canonical_generation: None,
                ..Default::default()
            };
        }

        let canonical_generation = canonical.get(stage_id).map(|stage| stage.generation());
        let matching_scene_change = scene_changes.iter().any(|change| {
            change.stage_id == stage_id
                && Some(change.stage_generation) == canonical_generation
                && (!change.resynced_prim_paths.is_empty() || !change.info_prim_paths.is_empty())
        });
        let resynced = scene_changes.iter().any(|change| {
            change.stage_id == stage_id
                && Some(change.stage_generation) == canonical_generation
                && !change.resynced_prim_paths.is_empty()
        });
        let force_tree_rebuild = identity_changed
            || !session_view.built
            || session_view.canonical_generation != canonical_generation
            || resynced
            || session_view.generation != session.projected_generation();
        if !force_tree_rebuild && !matching_scene_change {
            continue;
        }
        // A new preview is projected in bounded lifecycle batches. Do not
        // repeatedly rebuild the complete hierarchy while that admission is
        // still in progress; projection readiness wakes this view once the
        // final batch has committed. An already-visible tree stays available
        // while a later live edit settles.
        if !session.projection_ready() {
            continue;
        }

        // The set of explicit document paths drives the change gate. The
        // preview root is the document scope; the live simulation is absent.
        let mut entity_of: HashMap<NodeKey, Entity> = HashMap::new();
        let mut camera_names = Vec::new();
        let mut camera_entities = Vec::new();
        for (e, p, is_camera) in q.iter() {
            if p.stage_handle.id() == stage_id && is_preview_entity(e, preview_root, &q_parents) {
                entity_of.insert(p.path.clone(), e);
                if is_camera {
                    camera_names.push(p.path.clone());
                    camera_entities.push((e, p.path.clone()));
                }
            }
        }

        let camera_identity_by_entity: HashMap<Entity, String> =
            camera_entities.iter().cloned().collect();
        let camera_labels: HashMap<Entity, String> = camera_entities
            .into_iter()
            .zip(camera_display_labels(&camera_names))
            .map(|((entity, _), label)| (entity, label))
            .collect();

        // Every path plus all ancestor prefixes, so intermediate xforms appear
        // under the correct authored hierarchy.
        let mut all_paths: BTreeSet<NodeKey> = BTreeSet::new();
        for path in entity_of.keys() {
            let mut acc = String::new();
            for seg in path.split('/').filter(|s| !s.is_empty()) {
                acc.push('/');
                acc.push_str(seg);
                all_paths.insert(acc.clone());
            }
        }

        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for key in &all_paths {
                key.hash(&mut h);
                if let Some(entity) = entity_of.get(key) {
                    true.hash(&mut h);
                    q_callsign
                        .get(*entity)
                        .ok()
                        .map(|value| value.0.as_str())
                        .hash(&mut h);
                    q_catalog_id
                        .get(*entity)
                        .ok()
                        .map(|value| value.0.as_str())
                        .hash(&mut h);
                } else {
                    false.hash(&mut h);
                }
            }
            h.finish()
        };
        if session_view.built && session_view.hash == hash && !force_tree_rebuild {
            session_view.generation = session.projected_generation();
            continue;
        }

        // Ensure the canonical stage is built so we can read the type per prim.
        if canonical.get(stage_id).is_none() {
            if let Some(stage_asset) = stages.get(handle) {
                canonical.get_or_build(stage_id, stage_asset);
            }
        }
        let stage_view = canonical.get(stage_id).map(|cs| cs.view());

        let mut nodes: HashMap<NodeKey, PrimTreeNode> = HashMap::new();
        let mut roots: Vec<NodeKey> = Vec::new();

        for key in &all_paths {
            let path = key;
            let name = path.rsplit('/').next().unwrap_or(path);
            let default_display_name = entity_of
                .get(key)
                .map(|entity| {
                    let path_name = Name::new(path.clone());
                    lunco_core::entity_display_name(
                        Some(&path_name),
                        q_callsign.get(*entity).ok(),
                        q_catalog_id.get(*entity).ok(),
                    )
                })
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| lunco_core::humanize_identifier(name));
            let type_name = match &stage_view {
                Some(v) => match SdfPath::new(path) {
                    Ok(sdf) => v.type_name(&sdf).unwrap_or_default(),
                    Err(_) => String::new(),
                },
                None => String::new(),
            };
            let display_name = entity_of
                .get(key)
                .and_then(|entity| camera_labels.get(entity))
                .cloned()
                .unwrap_or(default_display_name);
            nodes.insert(
                key.clone(),
                PrimTreeNode {
                    display_name,
                    camera_identity: entity_of
                        .get(key)
                        .and_then(|entity| camera_identity_by_entity.get(entity))
                        .cloned(),
                    type_name,
                    entity: entity_of.get(key).copied(),
                    children: Vec::new(),
                },
            );
        }

        // Wire parent → children and collect roots from the explicit USD paths.
        for key in &all_paths {
            match key.rsplit_once('/') {
                Some(("", _)) | None => roots.push(key.clone()),
                Some((parent, _)) => {
                    let parent_key = parent.to_string();
                    if let Some(p) = nodes.get_mut(&parent_key) {
                        p.children.push(key.clone());
                    } else {
                        // Parent prefix wasn't itself a prim (shouldn't happen — we
                        // inserted every prefix — but stay total).
                        roots.push(key.clone());
                    }
                }
            }
        }

        // Sort children + roots by leaf name for a stable tree (leaf == node name,
        // so sorting by the path's last segment avoids a borrow of `nodes`).
        for node in nodes.values_mut() {
            node.children
                .sort_by_key(|c| c.rsplit('/').next().unwrap_or(c).to_string());
        }
        roots.sort_by_key(|p| p.rsplit('/').next().unwrap_or(p).to_string());

        session_view.nodes = nodes;
        session_view.roots = roots;
        session_view.hash = hash;
        session_view.built = true;
        session_view.doc = Some(doc);
        session_view.stage_id = Some(stage_id);
        session_view.generation = session.projected_generation();
        session_view.canonical_generation = canonical.get(stage_id).map(|stage| stage.generation());
    }
}

/// USD prim tree panel.
#[derive(Default)]
pub struct UsdPrimTreePanel {
    rows: VisiblePrimRows,
}

#[derive(Default)]
struct VisiblePrimRows {
    revision: Option<(
        UsdPreviewId,
        Option<AssetId<UsdStageAsset>>,
        u64,
        Option<u64>,
        u64,
    )>,
    reveal_path: Option<String>,
    dirty: bool,
    rows: Vec<VisiblePrimRow>,
}

struct VisiblePrimRow {
    key: NodeKey,
    depth: usize,
    branch_id: Option<egui::Id>,
    forced_open: bool,
}

fn collect_visible_prim_rows(
    ctx: &egui::Context,
    preview: UsdPreviewId,
    key: &NodeKey,
    depth: usize,
    view: &UsdPrimTreeSessionView,
    reveal_path: Option<&str>,
    rows: &mut Vec<VisiblePrimRow>,
) {
    let Some(node) = view.nodes.get(key) else {
        return;
    };
    let branch_id =
        (!node.children.is_empty()).then(|| egui::Id::new(("usd_prim_tree", preview.0, key)));
    let forced_open = reveal_path.is_some_and(|path| is_path_or_descendant(path, key));
    rows.push(VisiblePrimRow {
        key: key.clone(),
        depth,
        branch_id,
        forced_open,
    });
    let Some(id) = branch_id else {
        return;
    };
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ctx,
        id,
        lunco_workbench_widgets::tree::default_open_at_depth(depth),
    );
    if forced_open {
        state.set_open(true);
        state.store(ctx);
    }
    if state.is_open() {
        for child in &node.children {
            collect_visible_prim_rows(ctx, preview, child, depth + 1, view, reveal_path, rows);
        }
    }
}

impl Panel for UsdPrimTreePanel {
    fn id(&self) -> PanelId {
        USD_PRIM_TREE_PANEL_ID
    }
    fn title(&self) -> String {
        "Prims".into()
    }
    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Editor
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::SideBrowser
    }
    fn transparent_background(&self) -> bool {
        true
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        ctx.panel_content_frame()
            .show(ui, |ui| prim_tree_content(ui, ctx, &mut self.rows));
    }
}

fn prim_tree_content(ui: &mut egui::Ui, ctx: &mut PanelCtx, rows: &mut VisiblePrimRows) {
    let mut to_select: Option<Entity> = None;
    let mut to_display_mode: Option<(String, UsdPrimDisplayMode)> = None;
    let focused_preview = {
        let empty_selection = lunco_scene_selection::SelectedEntities::default();
        let selected = ctx
            .resource::<lunco_scene_selection::SelectedEntities>()
            .unwrap_or(&empty_selection);
        let primary = selected.primary();
        let Some(viewport) = ctx.resource::<UsdViewportState>() else {
            return;
        };
        let Some(preview) = viewport.focused_preview_id() else {
            return;
        };
        let display_modes = ctx.resource::<UsdPrimDisplayModes>();
        let Some(view) = ctx
            .resource::<UsdPrimTreeView>()
            .and_then(|views| views.focused(viewport))
        else {
            return;
        };
        if !view.built || view.roots.is_empty() {
            lunco_workbench_widgets::empty_state(
                ui,
                lunco_workbench_widgets::UiIcon::Info,
                "No USD scene loaded",
                "Open a Twin or a USD file from File; its prims appear here.",
                &[],
            );
            return;
        }
        let scroll_id = ui.make_persistent_id(("usd_prim_tree_scroll", preview.0));
        let selection_id = ui.make_persistent_id(("usd_prim_tree_selection", preview.0));
        let selection_changed = ui.ctx().data(|data| {
            data.get_temp_raw(egui::util::id_type_map::RawKey::new::<Vec<Entity>>(
                selection_id,
            ))
            .and_then(|value| value.downcast_ref::<Vec<Entity>>())
            .is_none_or(|previous| previous != &selected.entities)
        });
        let reveal_path =
            primary.and_then(|entity| ctx.get::<UsdPrimPath>(entity).map(|path| path.path.clone()));

        let revision = (
            preview,
            view.stage_id,
            view.generation,
            view.canonical_generation,
            view.hash,
        );
        if rows.dirty || rows.revision != Some(revision) || rows.reveal_path != reveal_path {
            rows.rows.clear();
            for root in &view.roots {
                collect_visible_prim_rows(
                    ui.ctx(),
                    preview,
                    root,
                    0,
                    view,
                    reveal_path.as_deref(),
                    &mut rows.rows,
                );
            }
            rows.revision = Some(revision);
            rows.reveal_path = reveal_path;
            rows.dirty = false;
        }
        let row_height = ui.spacing().interact_size.y;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false; 2]);
        if selection_changed
            && let Some(index) = rows.rows.iter().position(|row| {
                primary.is_some()
                    && view
                        .nodes
                        .get(&row.key)
                        .is_some_and(|node| node.entity == primary)
            })
        {
            let row_stride = row_height + ui.spacing().item_spacing.y;
            scroll = scroll.vertical_scroll_offset(
                (index as f32 * row_stride - ui.available_height() * 0.5).max(0.0),
            );
        }
        scroll.show_rows(ui, row_height, rows.rows.len(), |ui, range| {
            for index in range {
                let row = &rows.rows[index];
                ui.push_id(("usd_prim_tree_row", preview.0, &row.key), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(ui.spacing().indent * row.depth as f32);
                        ui.vertical(|ui| {
                            render_prim_node(
                                ui,
                                row,
                                view,
                                selected,
                                primary,
                                selection_changed,
                                &mut to_select,
                                &mut to_display_mode,
                                preview,
                                display_modes,
                                &mut rows.dirty,
                            );
                        });
                    });
                });
            }
        });
        if selection_changed {
            ui.ctx()
                .data_mut(|data| data.insert_temp(selection_id, selected.entities.clone()));
        }
        preview
    };

    // Route selection through the shared `apply_selection` (keyed by Entity).
    if let Some(entity) = to_select {
        ctx.trigger(SelectEntityTarget {
            target: entity,
            intent: SelectionIntent::Replace,
        });
    }
    if let Some((path, mode)) = to_display_mode {
        ctx.trigger(SetUsdPrimDisplayMode {
            preview: focused_preview,
            path,
            mode,
        });
    }
}

/// Paint one visible row using the shared disclosure and selection controls.
fn render_prim_node(
    ui: &mut egui::Ui,
    row: &VisiblePrimRow,
    view: &UsdPrimTreeSessionView,
    selected: &lunco_scene_selection::SelectedEntities,
    primary: Option<Entity>,
    selection_changed: bool,
    to_select: &mut Option<Entity>,
    to_display_mode: &mut Option<(String, UsdPrimDisplayMode)>,
    preview: UsdPreviewId,
    display_modes: Option<&UsdPrimDisplayModes>,
    rows_dirty: &mut bool,
) {
    let key = &row.key;
    let Some(node) = view.nodes.get(key) else {
        return;
    };
    let label = strip_tree_marker_prefix(&node.display_name);

    if node.children.is_empty() {
        let _ = lunco_workbench_widgets::tree::leaf(ui, |ui| {
            prim_select_label(
                ui,
                node,
                label,
                selected,
                primary,
                selection_changed,
                to_select,
                to_display_mode,
                preview,
                display_modes,
                key,
            )
        });
        return;
    }
    let Some(id) = row.branch_id else {
        return;
    };
    let mut header_select = None;
    let mut header_display_mode = None;
    let branch = lunco_workbench_widgets::tree::branch_header(
        ui,
        id,
        lunco_workbench_widgets::tree::default_open_at_depth(row.depth),
        row.forced_open.then_some(true),
        |ui| {
            prim_select_label(
                ui,
                node,
                label,
                selected,
                primary,
                selection_changed,
                &mut header_select,
                &mut header_display_mode,
                preview,
                display_modes,
                key,
            )
        },
    );
    *rows_dirty |= branch.changed;
    if header_select.is_some() {
        *to_select = header_select;
    }
    if let Some(mode) = header_display_mode {
        *to_display_mode = Some(mode);
    }
}

fn strip_tree_marker_prefix(label: &str) -> &str {
    let mut label = label.trim_start();
    loop {
        let stripped = label.trim_start_matches(is_tree_marker).trim_start();
        if stripped.len() == label.len() {
            return label;
        }
        label = stripped;
    }
}

fn is_tree_marker(character: char) -> bool {
    matches!(
        character,
        '•' | '●'
            | '○'
            | '◦'
            | '∙'
            | '⋅'
            | '·'
            | '◉'
            | '▪'
            | '▫'
            | '■'
            | '□'
            | '◾'
            | '◽'
    )
}

/// The row for one prim: selectable when it has an entity, otherwise a dim inert
/// label (an intermediate xform the user can expand but not select).
fn prim_select_label(
    ui: &mut egui::Ui,
    node: &PrimTreeNode,
    label: &str,
    selected: &lunco_scene_selection::SelectedEntities,
    primary: Option<Entity>,
    selection_changed: bool,
    to_select: &mut Option<Entity>,
    to_display_mode: &mut Option<(String, UsdPrimDisplayMode)>,
    preview: UsdPreviewId,
    display_modes: Option<&UsdPrimDisplayModes>,
    path: &str,
) -> bool {
    let mut selected_clicked = false;
    let current_mode = display_modes
        .and_then(|modes| modes.effective(preview, path))
        .unwrap_or(UsdPrimDisplayMode::Visible);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let controls_width = ui.spacing().interact_size.x * 3.0 + ui.spacing().item_spacing.x * 2.0;
        let label_width = (ui.available_width() - controls_width).max(0.0);
        match node.entity {
            Some(entity) => {
                let hint = if node.type_name.is_empty() {
                    "Click to select".to_string()
                } else {
                    format!("{}  ·  click to select", node.type_name)
                };
                let hint = node
                    .camera_identity
                    .as_deref()
                    .map(|identity| format!("{identity}  ·  {hint}"))
                    .unwrap_or(hint);
                let resp = lunco_workbench_widgets::tree::selectable_label(
                    ui,
                    selected.entities.contains(&entity),
                    label,
                    label_width,
                )
                .on_hover_text(hint);
                if selection_changed && primary == Some(entity) {
                    resp.scroll_to_me(Some(egui::Align::Center));
                }
                if resp.clicked() {
                    *to_select = Some(entity);
                    selected_clicked = true;
                }
            }
            None => {
                lunco_workbench_widgets::tree::label(
                    ui,
                    egui::RichText::new(label).weak(),
                    label_width,
                    egui::Sense::hover(),
                );
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for (mode, glyph, description) in [
                (UsdPrimDisplayMode::Contour, "◇", "Only contour visible"),
                (UsdPrimDisplayMode::Invisible, "⊘", "Invisible"),
                (UsdPrimDisplayMode::Visible, "◉", "Visible"),
            ] {
                let response = ui
                    .selectable_label(current_mode == mode, glyph)
                    .on_hover_text(description);
                if response.clicked() {
                    *to_display_mode = Some((path.to_owned(), mode));
                }
            }
        });
    });
    selected_clicked
}

/// Return whether `path` is the node or a descendant of `node`.
fn is_path_or_descendant(path: &str, node: &str) -> bool {
    path == node
        || path
            .strip_prefix(node)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

#[cfg(test)]
mod visible_row_tests {
    use super::*;

    #[test]
    fn visible_prim_rows_preserve_hierarchy_reveal_and_preview_scope() {
        let context = egui::Context::default();
        let mut view = UsdPrimTreeSessionView::default();
        let paths = [
            "/Root",
            "/Root/Branch",
            "/Root/Branch/Deep",
            "/Root/Branch/Deep/Leaf",
        ];
        for (index, path) in paths.iter().enumerate() {
            view.nodes.insert(
                (*path).into(),
                PrimTreeNode {
                    display_name: (*path).into(),
                    camera_identity: None,
                    type_name: String::new(),
                    entity: None,
                    children: paths
                        .get(index + 1)
                        .map(|child| vec![(*child).into()])
                        .unwrap_or_default(),
                },
            );
        }
        let preview = UsdPreviewId(1);
        let root = paths[0].to_owned();
        let mut rows = Vec::new();
        collect_visible_prim_rows(&context, preview, &root, 0, &view, None, &mut rows);
        assert_eq!(
            rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            paths[..3]
        );
        assert_eq!(
            rows.iter().map(|row| row.depth).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        rows.clear();
        collect_visible_prim_rows(
            &context,
            preview,
            &root,
            0,
            &view,
            Some(paths[3]),
            &mut rows,
        );
        assert_eq!(rows.len(), 4);
        assert!(rows[..3].iter().all(|row| row.forced_open));
        let id = rows[0].branch_id.unwrap();
        let mut collapse =
            egui::collapsing_header::CollapsingState::load_with_default_open(&context, id, true);
        collapse.set_open(false);
        collapse.store(&context);
        rows.clear();
        collect_visible_prim_rows(
            &context,
            preview,
            &root,
            0,
            &view,
            Some("/RootOther"),
            &mut rows,
        );
        assert_eq!(
            rows.len(),
            1,
            "an unrelated selection must not force the branch open"
        );
        rows.clear();
        collect_visible_prim_rows(&context, UsdPreviewId(2), &root, 0, &view, None, &mut rows);
        assert_eq!(
            rows.len(),
            3,
            "another preview owns independent disclosure state"
        );
        assert_ne!(rows[0].branch_id, Some(id));
    }
}
