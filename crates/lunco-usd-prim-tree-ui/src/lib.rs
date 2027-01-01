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
//! typed selection path used by the viewport; intermediate nodes only open and
//! close. The live simulation projection is never selected by this tree. The menu
//! of a row shows, hides or outlines the prim in its preview.
//!
//! # Reactive shape (WP-8)
//!
//! [`produce_usd_prim_tree`] is the view-model producer: it runs on the main
//! thread (the stage is `!Send`), reads the composed stage for each prim's type,
//! and builds only while the prim-tree panel is visible and the preview is fully
//! projected. Stage identity and change batches keep unrelated viewport and
//! Twin changes from rebuilding the tree. [`publish_prims`] hands the tree of the
//! focused preview to [`TreePanels`], which draws it as `ui/tree_panel.html`.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};

use bevy::prelude::*;
use lunco_camera_core::camera_display_labels;
use lunco_doc::DocumentId;
use lunco_render::SceneCamera;
use lunco_scene_selection::{SelectEntityTarget, SelectionIntent};
use lunco_ui::{TreeAct, TreeMenuItem, TreePanels, TreeRow, TreeText};
use lunco_usd_bevy_scene::{
    UsdPrimDisplayMode, UsdPrimPath, UsdSceneChangeBatch, is_preview_entity,
};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, canonical::CanonicalStages};
use lunco_usd_viewport_core::{
    SetUsdPrimDisplayMode, UsdPreviewId, UsdPrimDisplayModes, UsdViewportState,
};
use lunco_workbench_core::view_model::ViewModelAppExt;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};
use openusd::sdf::Path as SdfPath;

/// Installs the reusable composed-USD prim hierarchy panel.
pub struct UsdPrimTreeUiPlugin;

impl Plugin for UsdPrimTreeUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UsdPrimTreeView>()
            .add_view_model(produce_usd_prim_tree, editor_prim_tree_changed)
            .add_systems(Update, publish_prims.before(lunco_ui::TreePanelSet));
        lunco_ui::add_tree_panel(app, USD_PRIM_TREE_PANEL_ID.as_str(), MENU, act_on_prim);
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
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    cameras: Query<(), With<SceneCamera>>,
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
        for (path, entity) in prims.stage_prims(stage_id) {
            if is_preview_entity(entity, preview_root, &q_parents) {
                entity_of.insert(path.to_owned(), entity);
                if cameras.contains(entity) {
                    camera_names.push(path.to_owned());
                    camera_entities.push((entity, path.to_owned()));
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

/// How a prim can be drawn: the key and label of its menu item, what its row says
/// while it is drawn so, and the mode.
const DISPLAY_MODES: [(&str, &str, &str, UsdPrimDisplayMode); 3] = [
    ("visible", "Show", "", UsdPrimDisplayMode::Visible),
    ("invisible", "Hide", "hidden", UsdPrimDisplayMode::Invisible),
    (
        "contour",
        "Show only the outline",
        "outline",
        UsdPrimDisplayMode::Contour,
    ),
];

const MENU: &[TreeMenuItem] = &[menu_item(0), menu_item(1), menu_item(2)];

const fn menu_item(mode: usize) -> TreeMenuItem {
    TreeMenuItem {
        list: "prim",
        key: DISPLAY_MODES[mode].0,
        label: DISPLAY_MODES[mode].1,
    }
}

/// The key of a row. Each preview folds its own tree, also where paths are equal.
fn row_key(preview: UsdPreviewId, path: &str) -> String {
    format!("{}{path}", preview.0)
}

/// The preview and the prim path of a row's key.
fn read_row_key(key: &str) -> Option<(UsdPreviewId, &str)> {
    let at = key.find('/')?;
    Some((UsdPreviewId(key[..at].parse().ok()?), &key[at..]))
}

/// The rows of the prims `keys` and all below them, in the order they show.
fn add_rows(
    view: &UsdPrimTreeSessionView,
    preview: UsdPreviewId,
    modes: Option<&UsdPrimDisplayModes>,
    keys: &[NodeKey],
    depth: usize,
    rows: &mut Vec<TreeRow>,
) {
    for path in keys {
        let Some(node) = view.nodes.get(path) else {
            continue;
        };
        let key = row_key(preview, path);
        let label = strip_tree_marker_prefix(&node.display_name);
        let mut row = if node.children.is_empty() {
            TreeRow::leaf(key, depth, label)
        } else {
            TreeRow::branch(key, depth, label)
        };
        let mode = modes.and_then(|modes| modes.effective(preview, path));
        if let Some((.., said, _)) = DISPLAY_MODES.iter().find(|(.., of)| Some(*of) == mode) {
            row.note = (*said).to_owned();
        }
        row.menu = "prim";
        row.search = format!("{path} {}", node.type_name);
        row.hint = std::iter::once(node.camera_identity.as_deref().unwrap_or(path))
            .chain([node.type_name.as_str()])
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        if node.entity.is_none() {
            row.class = "muted";
        }
        rows.push(row);
        add_rows(view, preview, modes, &node.children, depth + 1, rows);
    }
}

/// Give the Prims panel the tree of the focused preview and the selection.
fn publish_prims(
    view: Res<UsdPrimTreeView>,
    viewport: Option<Res<UsdViewportState>>,
    modes: Option<Res<UsdPrimDisplayModes>>,
    selected: Option<Res<lunco_scene_selection::SelectedEntities>>,
    prims: Query<&UsdPrimPath>,
    mut trees: ResMut<TreePanels>,
    mut shown: Local<Option<UsdPreviewId>>,
) {
    let panel = USD_PRIM_TREE_PANEL_ID.as_str();
    if !trees.is_shown(panel) {
        return;
    }
    let preview = viewport
        .as_ref()
        .and_then(|state| state.focused_preview_id());
    let rows_changed = trees.wants_rows(panel)
        || view.is_changed()
        || *shown != preview
        || modes.as_ref().is_some_and(|modes| modes.is_changed());
    let selection_changed = selected
        .as_ref()
        .is_some_and(|selected| selected.is_changed());
    if !rows_changed && !selection_changed {
        return;
    }
    let session = preview.and_then(|preview| Some((preview, view.sessions.get(&preview)?)));
    if rows_changed {
        *shown = preview;
        let mut rows = Vec::new();
        if let Some((preview, session)) = session {
            add_rows(
                session,
                preview,
                modes.as_deref(),
                &session.roots,
                0,
                &mut rows,
            );
        }
        let reading = session.is_some_and(|(_, session)| !session.built);
        let (title, note) = if reading {
            ("Reading the file…", "")
        } else {
            (
                "No USD scene loaded",
                "Open a Twin or a USD file from File; its prims appear here.",
            )
        };
        let text = TreeText {
            empty_title: title.to_owned(),
            empty_note: note.to_owned(),
            ..default()
        };
        trees.show(panel, rows, text);
    }
    let mut keys = Vec::new();
    if let (Some((preview, session)), Some(selected)) = (session, &selected) {
        for entity in &selected.entities {
            if let Ok(prim) = prims.get(*entity)
                && session
                    .nodes
                    .get(&prim.path)
                    .is_some_and(|node| node.entity == Some(*entity))
            {
                keys.push(row_key(preview, &prim.path));
            }
        }
    }
    trees.select(panel, keys);
}

/// Select a prim through the shared selection, or choose how its preview draws it.
fn act_on_prim(world: &mut World, key: &str, act: TreeAct) {
    let Some((preview, path)) = read_row_key(key) else {
        return;
    };
    let intent = match act {
        TreeAct::Press | TreeAct::Open => SelectionIntent::Replace,
        TreeAct::Add => SelectionIntent::Toggle,
        TreeAct::Menu(item) => {
            if let Some((.., mode)) = DISPLAY_MODES.iter().find(|(key, ..)| *key == item) {
                world.trigger(SetUsdPrimDisplayMode {
                    preview,
                    path: path.to_owned(),
                    mode: *mode,
                });
            }
            return;
        }
        TreeAct::Rename(_) | TreeAct::Drag => return,
    };
    let target = world
        .resource::<UsdPrimTreeView>()
        .sessions
        .get(&preview)
        .and_then(|session| session.nodes.get(path)?.entity);
    if let Some(target) = target {
        world.trigger(SelectEntityTarget { target, intent });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, children: &[&str]) -> PrimTreeNode {
        PrimTreeNode {
            display_name: name.into(),
            camera_identity: None,
            type_name: "Xform".into(),
            entity: None,
            children: children.iter().map(|child| (*child).to_owned()).collect(),
        }
    }

    #[test]
    fn rows_follow_the_hierarchy_and_say_how_a_prim_is_drawn() {
        let view = UsdPrimTreeSessionView {
            nodes: HashMap::from([
                ("/Rover".to_owned(), node("Rover", &["/Rover/Body"])),
                ("/Rover/Body".to_owned(), node("Body", &[])),
            ]),
            roots: vec!["/Rover".to_owned()],
            ..Default::default()
        };
        let preview = UsdPreviewId(2);
        let mut modes = UsdPrimDisplayModes::default();
        modes.set(preview, "/Rover".to_owned(), UsdPrimDisplayMode::Invisible);
        let mut rows = Vec::new();
        add_rows(&view, preview, Some(&modes), &view.roots, 0, &mut rows);
        let said: Vec<_> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.depth, row.note.as_str()))
            .collect();
        assert_eq!(
            said,
            [("2/Rover", 0, "hidden"), ("2/Rover/Body", 1, "hidden")]
        );
        assert!(rows[0].branch.is_some() && rows[1].branch.is_none());
    }

    #[test]
    fn a_row_key_names_its_preview_and_prim() {
        let key = row_key(UsdPreviewId(12), "/Rover/Body");
        assert_eq!(read_row_key(&key), Some((UsdPreviewId(12), "/Rover/Body")));
        assert_eq!(read_row_key("Rover"), None);
    }
}
