//! Entity selection via semantic mouse intents.
//!
//! A plain left click replaces the selection, Shift+left click extends it, and
//! Ctrl+left click removes only the clicked entity. The viewport, API, and
//! editor panels all route through the same selection mutation owner.

use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;

use bevy::camera::primitives::Aabb;

use lunco_control_core::ControlLink;
use lunco_core::{Command, on_command, register_commands};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_luncosim_edit_gizmo_ui::GizmoSelected;
use lunco_scene_selection::{
    SelectEntityTarget, SelectedEntities, SelectionIntent, SelectionTarget,
};
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_viewport_core::{UsdPreviewId, UsdViewportState};

/// Component marking an entity as currently selected.
#[derive(Component)]
pub struct Selected;

/// Decode the viewport modifier chord. Ctrl wins when both modifiers are held,
/// making Ctrl+Shift a deterministic remove operation rather than an accidental
/// extend-and-remove combination.
pub(crate) fn selection_intent(shift_held: bool, ctrl_held: bool) -> SelectionIntent {
    if ctrl_held {
        SelectionIntent::Remove
    } else if shift_held {
        SelectionIntent::Extend
    } else {
        SelectionIntent::Replace
    }
}

fn command_selection_intent(extend: bool, toggle: bool, remove_only: bool) -> SelectionIntent {
    if remove_only {
        SelectionIntent::Remove
    } else if toggle {
        SelectionIntent::Toggle
    } else if extend {
        SelectionIntent::Extend
    } else {
        SelectionIntent::Replace
    }
}

fn usd_selection_intent(extend: bool, toggle: bool) -> SelectionIntent {
    if toggle {
        SelectionIntent::Toggle
    } else if extend {
        SelectionIntent::Extend
    } else {
        SelectionIntent::Replace
    }
}

pub(crate) fn on_select_entity_target(
    trigger: On<SelectEntityTarget>,
    mut selected: ResMut<SelectedEntities>,
    mut inspector_target: ResMut<SelectionTarget>,
    q_old: Query<Entity, With<Selected>>,
    mut commands: Commands,
) {
    let request = trigger.event();
    apply_selection(
        &mut commands,
        &mut selected,
        q_old.iter(),
        request.target,
        request.intent,
    );
    inspector_target.part = None;
    commands.trigger(lunco_core::CommandOccurred {
        name: "SelectEntity".to_string(),
        origin: None,
    });
}

/// Select a prim under the pointer in the isolated USD preview.
///
/// A preview is rendered into an egui image, so its meshes do not participate
/// in the window's normal picking ray. The USD panel supplies image-local
/// coordinates; this observer maps them into the preview camera's viewport and
/// uses Bevy's mesh ray caster against only that preview's composed hierarchy.
/// The nearest prim-backed ancestor is the selection target, which keeps a
/// generated visual mesh attached to the authored USD prim it represents.
pub(crate) fn on_usd_viewport_click(
    trigger: On<lunco_usd_viewport_core::UsdViewportClick>,
    viewport: Res<UsdViewportState>,
    q_cameras: Query<(&Camera, &GlobalTransform)>,
    q_paths: Query<&UsdPrimPath>,
    q_parents: Query<&ChildOf>,
    mut ray_cast: MeshRayCast,
    mut commands: Commands,
) {
    let click = trigger.event();
    let Some(view) = viewport.view(click.view) else {
        return;
    };
    let Some(session) = viewport.session(view.preview()) else {
        return;
    };
    let Some(_image_rect) = view.interactive_rect() else {
        // The event is emitted by the same paint pass that records this rect,
        // but reject a stale or synthetic event if the view is not visible.
        return;
    };
    let Ok((camera, camera_transform)) = q_cameras.get(view.camera()) else {
        return;
    };
    let Some(camera_viewport) = camera.logical_viewport_rect() else {
        return;
    };
    let Some(pointer) =
        preview_click_position(click.position, click.viewport_size, camera_viewport)
    else {
        return;
    };
    let Ok(ray) = camera.viewport_to_world(camera_transform, pointer) else {
        return;
    };

    let root = session.scene_root();
    let Some(stage) = session.stage_handle() else {
        return;
    };
    let stage_id = stage.id();
    let filter = |entity: Entity| lunco_usd_bevy_scene::is_preview_entity(entity, root, &q_parents);
    let settings = MeshRayCastSettings {
        // Preview projection visibility can lag the egui paint by one schedule;
        // the explicit stage/root filter is the authoritative scope here.
        visibility: RayCastVisibility::Any,
        filter: &filter,
        early_exit_test: &|_| false,
    };
    let target = ray_cast
        .cast_ray(ray, &settings)
        .iter()
        .find_map(|(hit, _)| find_preview_prim(*hit, root, stage_id, &q_paths, &q_parents));
    let Some(target) = target else {
        return;
    };

    commands.trigger(SelectEntityTarget {
        target,
        intent: selection_intent(click.shift, click.ctrl),
    });
}

/// Map an image-local click into the preview camera's logical viewport.
///
/// The render target may be capped by the preview budget, so this uses the
/// camera's actual viewport size instead of assuming it equals the egui image.
fn preview_click_position(position: Vec2, image_size: Vec2, camera_viewport: Rect) -> Option<Vec2> {
    if !position.is_finite()
        || !image_size.is_finite()
        || image_size.x <= 0.0
        || image_size.y <= 0.0
        || !camera_viewport.min.is_finite()
        || !camera_viewport.size().is_finite()
        || camera_viewport.size().x <= 0.0
        || camera_viewport.size().y <= 0.0
        || position.x < 0.0
        || position.y < 0.0
        || position.x > image_size.x
        || position.y > image_size.y
    {
        return None;
    }
    Some(camera_viewport.min + position / image_size * camera_viewport.size())
}

/// Resolve the nearest authored USD prim on a preview mesh's hierarchy.
fn find_preview_prim(
    hit: Entity,
    root: Entity,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    q_paths: &Query<&UsdPrimPath>,
    q_parents: &Query<&ChildOf>,
) -> Option<Entity> {
    const MAX_DEPTH: usize = 32;
    let mut entity = hit;
    for _ in 0..MAX_DEPTH {
        if entity != root
            && q_paths
                .get(entity)
                .is_ok_and(|path| path.stage_handle.id() == stage_id && !path.path.is_empty())
        {
            return Some(entity);
        }
        if entity == root {
            return None;
        }
        entity = q_parents.get(entity).ok()?.parent();
    }
    None
}

/// Select an entity by API id — the headless/scriptable equivalent of a
/// viewport selection gesture. Drives the same [`SelectedEntities`]
/// resource and [`Selected`] highlight the mouse path uses, so the Inspector
/// immediately shows that entity's components (Transform, Physics, Shader
/// Parameters, …). Pass `entity_id == 0` to clear the selection.
///
/// Selection is an editor concept (it targets the Inspector/gizmo), so this
/// command lives in the `ui`-gated selection module — a headless server exposes
/// no selection.
#[Command(default, window)]
pub struct SelectEntity {
    /// API-stable global entity ID from `ListEntities`, resolved to the live
    /// Bevy entity by `ApiEntityRegistry`. `0` clears the selection.
    pub entity_id: u64,
    /// If true, maintains the previous selection and adds this entity to it (like Shift-click)
    pub extend: bool,
    /// If true, toggles the selection state of the entity (like Cmd/Ctrl-click)
    pub toggle: bool,
    /// If true, removes this entity without adding it when it is not selected
    /// (the Ctrl+Left-click viewport intent).
    pub remove_only: bool,
    /// Optional child entity to focus in the Inspector without changing the
    /// already-selected root. The handler validates that it is a descendant.
    #[serde(default)]
    pub inspector_part_entity_id: u64,
}

/// Select a composed USD prim in one explicit open and focused preview.
///
/// The preview lease is part of the identity. A path is not globally unique:
/// the running scene and every open editor document can contain the same
/// authored path. Resolving only by path can therefore select an entity from
/// the wrong document. The handler first validates the lease and then scopes
/// the projection lookup to its stage handle and preview root.
#[Command(default, window)]
pub struct SelectUsdPrim {
    /// The isolated USD preview that owns the selection.
    pub preview: UsdPreviewId,
    /// Absolute composed USD prim path within that preview's stage.
    pub path: String,
    pub extend: bool,
    pub toggle: bool,
}

/// THE single selection-mutation, shared by every selection surface: the
/// Rhai scene-interaction policy, the `SelectEntity` API command
/// ([`on_select_entity`]), and the Explorer list (`ui::entity_list`).
///
/// Keyed by `Entity`, **never** by api_id — multiple instances of one USD asset
/// can share an api_id, so resolving id→entity returns the wrong instance.
/// Highlights with `Selected` + `GizmoSelected` (so the sibling gizmo package
/// can maintain its render proxy) and maintains [`SelectedEntities`].
///
/// It deliberately does **not** touch [`lunco_interaction_core::DragModeActive`]: selecting
/// only highlights. The shared scene-interaction mode reserves plain clicks
/// for selection in Editor and modifier clicks for selection/removal in View;
/// possession is independently gated by that same mode and key intent.
///
/// - [`SelectionIntent::Replace`] → replace the selection with `target`.
/// - [`SelectionIntent::Extend`] → add `target` while retaining the old set.
/// - [`SelectionIntent::Toggle`] → add or remove `target`.
/// - [`SelectionIntent::Remove`] → remove `target`, never add it.
pub(crate) fn apply_selection(
    commands: &mut Commands,
    selected: &mut SelectedEntities,
    old_selected: impl IntoIterator<Item = Entity>,
    target: Entity,
    intent: SelectionIntent,
) {
    // A direct editor gesture supersedes a command-owned stable path request.
    // The live entity selection remains the single UI focus after this point.
    selected.stable_paths.clear();
    if intent == SelectionIntent::Replace {
        for e in old_selected {
            if e != target {
                commands
                    .entity(e)
                    .remove::<Selected>()
                    .remove::<GizmoSelected>();
            }
        }
        selected.entities.clear();
    }

    match intent {
        SelectionIntent::Remove => {
            commands
                .entity(target)
                .remove::<Selected>()
                .remove::<GizmoSelected>();
            selected.entities.retain(|e| *e != target);
        }
        SelectionIntent::Toggle if selected.entities.contains(&target) => {
            commands
                .entity(target)
                .remove::<Selected>()
                .remove::<GizmoSelected>();
            selected.entities.retain(|e| *e != target);
        }
        SelectionIntent::Replace | SelectionIntent::Extend | SelectionIntent::Toggle => {
            commands
                .entity(target)
                .try_insert((Selected, GizmoSelected));
            if !selected.entities.contains(&target) {
                selected.entities.push(target);
            }
        }
    }
}

/// Replaces the Inspector/command focus without enabling edit manipulation.
///
/// `SelectedEntities` and `Selected` are the established focus source for the
/// Inspector, Explorer, and Command Deck. `GizmoSelected` is deliberately not
/// part of that contract: only an explicit editor selection may enable a
/// transform handle. Possession uses this path.
fn apply_focus(
    commands: &mut Commands,
    selected: &mut SelectedEntities,
    old_selected: impl IntoIterator<Item = Entity>,
    target: Entity,
) {
    for entity in old_selected {
        if entity != target {
            commands
                .entity(entity)
                .remove::<Selected>()
                .remove::<GizmoSelected>();
        }
    }
    selected.entities.clear();
    commands
        .entity(target)
        .try_insert(Selected)
        .remove::<GizmoSelected>();
    selected.entities.push(target);
}

/// Clears the whole selection (highlight + gizmo + resource). Shared by the
/// id-0 `SelectEntity` and the Escape/Backspace path.
pub(crate) fn clear_selection(
    commands: &mut Commands,
    selected: &mut SelectedEntities,
    old_selected: impl IntoIterator<Item = Entity>,
) {
    selected.stable_paths.clear();
    for e in old_selected {
        commands
            .entity(e)
            .remove::<Selected>()
            .remove::<GizmoSelected>();
    }
    selected.entities.clear();
}

/// Makes the controlled vessel the existing Inspector/command focus.
///
/// Possession is the user's active vehicle context, so leaving the Inspector on
/// a previously selected object is surprising. This deliberately keeps focus
/// state as the sole source used by the Inspector, Explorer, and
/// Command Deck. It intentionally does not activate the separate editor gizmo.
/// Releasing control leaves the last vessel focused, just as it leaves the
/// camera at its current view.
pub fn select_possessed_vessel(
    q_avatar: Query<Ref<ControlLink>, (With<Embodiment>, With<LocalEmbodiment>)>,
    q_old: Query<Entity, With<Selected>>,
    mut selected: ResMut<SelectedEntities>,
    mut inspector_target: ResMut<SelectionTarget>,
    mut commands: Commands,
) {
    for link in q_avatar.iter() {
        if !link.is_changed() || selected.primary() == Some(link.target) {
            continue;
        }
        apply_focus(&mut commands, &mut selected, q_old.iter(), link.target);
        inspector_target.part = None;
    }
}

// Resolves the api_id and routes through the shared `apply_selection` (or
// `clear_selection` on id 0).
// `SelectEntity` is editor-only (Inspector highlight + gizmo), so it is registered
// by `SceneEditPlugin` rather than the headless `SpawnCommandPlugin` — but it goes
// through the SAME type+observer registration as every other verb.
register_commands!(on_select_entity, on_select_usd_prim);

#[on_command(SelectEntity)]
pub fn on_select_entity(
    trigger: On<SelectEntity>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    mut selected: ResMut<SelectedEntities>,
    mut inspector_target: ResMut<SelectionTarget>,
    q_old: Query<Entity, With<Selected>>,
    q_parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    let cmd = trigger.event();

    if cmd.entity_id == 0 {
        clear_selection(&mut commands, &mut selected, q_old.iter());
        inspector_target.part = None;
        info!("SELECT_ENTITY: cleared selection");
        return;
    }

    let global_id = lunco_core::GlobalEntityId::from_raw(cmd.entity_id);
    let Some(target) = registry.resolve(&global_id) else {
        warn!("SELECT_ENTITY: no api_id={} in registry", cmd.entity_id);
        if command_selection_intent(cmd.extend, cmd.toggle, cmd.remove_only)
            == SelectionIntent::Replace
        {
            clear_selection(&mut commands, &mut selected, q_old.iter());
            inspector_target.part = None;
        }
        return;
    };

    if cmd.inspector_part_entity_id != 0 {
        if selected.primary() != Some(target) {
            warn!(
                "SELECT_ENTITY: inspector part requires selected root api_id={}",
                cmd.entity_id
            );
            return;
        }
        let part_id = lunco_core::GlobalEntityId::from_raw(cmd.inspector_part_entity_id);
        let Some(part) = registry.resolve(&part_id) else {
            warn!(
                "SELECT_ENTITY: no inspector part api_id={}",
                cmd.inspector_part_entity_id
            );
            return;
        };
        let mut current = part;
        let mut is_descendant = false;
        for _ in 0..32 {
            let Ok(parent) = q_parents.get(current) else {
                break;
            };
            current = parent.parent();
            if current == target {
                is_descendant = true;
                break;
            }
        }
        if !is_descendant {
            warn!(
                "SELECT_ENTITY: inspector part api_id={} is not below selected root api_id={}",
                cmd.inspector_part_entity_id, cmd.entity_id
            );
            return;
        }
        inspector_target.part = Some(part);
        return;
    }

    apply_selection(
        &mut commands,
        &mut selected,
        q_old.iter(),
        target,
        command_selection_intent(cmd.extend, cmd.toggle, cmd.remove_only),
    );
    inspector_target.part = None;
    info!(
        "SELECT_ENTITY: selected api_id={} ({target:?})",
        cmd.entity_id
    );
}

#[on_command(SelectUsdPrim)]
pub(crate) fn on_select_usd_prim(
    trigger: On<SelectUsdPrim>,
    viewport: Option<Res<UsdViewportState>>,
    q_paths: Query<(Entity, &UsdPrimPath)>,
    q_parents: Query<&ChildOf>,
    mut selected: ResMut<SelectedEntities>,
    mut inspector_target: ResMut<SelectionTarget>,
    q_old: Query<Entity, With<Selected>>,
    mut sessions: ResMut<crate::ui::EditorSessionSelections>,
    mut commands: Commands,
) {
    let cmd = trigger.event();
    let Some(viewport) = viewport.as_deref() else {
        warn!(
            "SELECT_USD_PRIM: preview {} is unavailable because USD previews are not installed",
            cmd.preview.0
        );
        return;
    };
    let Some(session) = viewport.session(cmd.preview) else {
        warn!("SELECT_USD_PRIM: preview {} is not open", cmd.preview.0);
        return;
    };
    if viewport.focused_preview_id() != Some(cmd.preview) {
        warn!(
            "SELECT_USD_PRIM: preview {} must be focused before selecting `{}`",
            cmd.preview.0, cmd.path
        );
        return;
    }
    let Some(stage) = session.stage_handle() else {
        warn!(
            "SELECT_USD_PRIM: preview {} has no projected stage",
            cmd.preview.0
        );
        return;
    };
    if !session.projection_ready() {
        warn!(
            "SELECT_USD_PRIM: preview {} is preparing its selection surface",
            cmd.preview.0
        );
        return;
    }
    let Some(target) = resolve_usd_prim_in_preview(
        session.scene_root(),
        stage.id(),
        &cmd.path,
        &q_paths,
        &q_parents,
    ) else {
        warn!(
            "SELECT_USD_PRIM: preview {} has no unique projected prim at `{}`",
            cmd.preview.0, cmd.path
        );
        if usd_selection_intent(cmd.extend, cmd.toggle) == SelectionIntent::Replace {
            clear_selection(&mut commands, &mut selected, q_old.iter());
            inspector_target.part = None;
            sessions.record_command(session, &selected, &inspector_target, &q_paths, &q_parents);
        }
        return;
    };

    apply_selection(
        &mut commands,
        &mut selected,
        q_old.iter(),
        target,
        usd_selection_intent(cmd.extend, cmd.toggle),
    );
    inspector_target.part = None;
    sessions.record_command(session, &selected, &inspector_target, &q_paths, &q_parents);
    info!(
        "SELECT_USD_PRIM: preview {} selected {}",
        cmd.preview.0, cmd.path
    );
}

/// Resolve one authored path against the stage and hierarchy of one preview.
///
/// The stage check prevents collisions between separately projected documents;
/// the hierarchy check prevents a live-scene entity that happens to share the
/// stage handle from entering the editor selection. The preview session owns
/// both inputs, so callers never need a second identity map.
pub(crate) fn resolve_usd_prim_in_preview(
    preview_root: Entity,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    path: &str,
    q_paths: &Query<(Entity, &UsdPrimPath)>,
    q_parents: &Query<&ChildOf>,
) -> Option<Entity> {
    let mut matches = q_paths.iter().filter_map(|(entity, prim)| {
        (prim.stage_handle.id() == stage_id
            && prim.path == path
            && lunco_usd_bevy_scene::is_preview_entity(entity, preview_root, q_parents))
        .then_some(entity)
    });
    let entity = matches.next()?;
    matches.next().is_none().then_some(entity)
}

/// Finds the most appropriate entity to select from a hit entity.
///
/// Walks up the parent chain (up to `MAX_DEPTH`, matching the avatar
/// possession resolver). A mobility root is the semantic owner of a vehicle
/// assembly, so it wins over nested spawnable component markers. If the hit is
/// not inside a mobility realization, the nearest `SelectableRoot` owns the
/// selection.
///
/// If neither marker exists in the chain, it falls back to the clicked entity,
/// so ground, terrain and plain USD visual props remain selectable.
pub(crate) fn find_selectable(
    hit: Entity,
    q_selectable: &Query<Entity, With<lunco_core::SelectableRoot>>,
    q_mobility: &Query<Entity, With<lunco_core::MobilityRoot>>,
    q_parents: &Query<&ChildOf>,
) -> Entity {
    // Deep enough to climb an imported glTF node tree (scene→node→…→mesh) up to
    // the SelectableRoot prim that wraps it — an 8-level cap left tall glb
    // hierarchies resolving to the clicked leaf instead of the model root.
    const MAX_DEPTH: usize = 32;
    let mut entity = hit;
    let mut depth = 0;
    let mut selectable = None;

    loop {
        // `MobilityRoot` is stamped from the authored vehicle schema and owns
        // the complete assembly. It must be considered before a nested
        // spawnable component's `SelectableRoot`.
        if q_mobility.get(entity).is_ok() {
            return entity;
        }
        if selectable.is_none() && q_selectable.get(entity).is_ok() {
            selectable = Some(entity);
        }

        // Walk up one parent level
        if let Ok(parent) = q_parents.get(entity) {
            entity = parent.parent();
        } else {
            break;
        }

        depth += 1;
        if depth >= MAX_DEPTH {
            break;
        }
    }

    selectable.unwrap_or(hit)
}

/// The `Cancel` intent clears the selection and gizmo. Split out of the click
/// path because it's keyboard-driven, not a pointer pick. Deselects through the same
/// `SelectEntity` mutation path.
///
/// Reads [`lunco_control_core::CancelIntent`] rather than raw `Escape`/`Backspace`: the
/// bindings live in `assets/config/keybindings.json`, so one rebind moves every
/// "back out" at once, and the intent already stands down while an Inspector field has
/// keyboard focus (so Backspace there edits text).
///
/// Gated on [`lunco_interaction_core::CursorModeActive`] so Cancel unwinds the INNERMOST mode
/// first: while a waypoint placement/menu, the spawn ghost or the terrain brush is up,
/// that Cancel belongs to the mode — clearing the selection as a side effect would be
/// two undos for one keypress.
pub fn handle_deselect_keys(
    cancel: lunco_control_core::CancelIntent,
    cursor_mode: lunco_interaction_core::CursorModeActive,
    q_selected_old: Query<Entity, With<Selected>>,
    mut selected: ResMut<SelectedEntities>,
    mut inspector_target: ResMut<SelectionTarget>,
    mut commands: Commands,
) {
    if cursor_mode.any() || !cancel.just_pressed() {
        return;
    }
    clear_selection(&mut commands, &mut selected, q_selected_old.iter());
    inspector_target.part = None;
    // `DragModeActive` is driven by the sibling gizmo package from the gizmo's
    // active state; removing `GizmoSelected` above clears it next tick.
}

/// Draws an AABB highlight for selected objects using Bevy Gizmos.
///
/// **Subtree Filtering**:
/// To prevent non-body utility subtrees (such as RF link beams or nested
/// spatial grids) from corrupting the selection box, the `q_aabb` query filters
/// program-driven beam markers (`ProgramDriverId`) and the `q_skip_tree` query
/// stops traversal at child grids and program drivers.
/// Computes the body-frame bounding box (min, max) for an editable entity tree,
/// excluding non-body subtrees (link beams, sub-grids, program drivers).
///
/// The returned points are in `body_transform`'s local frame.  This matters for
/// a rotated rover: a world-axis AABB is visually misleading and grows/shrinks
/// as the body turns.  Gizmos instead receive the body's orientation and this
/// stable, body-frame extent.
pub fn compute_selection_aabb(
    selected_ent: Entity,
    body_transform: &GlobalTransform,
    q_aabb: &Query<
        (&GlobalTransform, &Aabb),
        (
            With<Mesh3d>,
            Without<lunco_core::programs::ProgramDriverId>,
            Without<lunco_core::NoSelectionBounds>,
        ),
    >,
    q_children: &Query<&Children>,
    q_skip_tree: &Query<
        (),
        Or<(
            With<big_space::prelude::Grid>,
            With<big_space::prelude::CellCoord>,
            With<lunco_core::programs::ProgramDriverId>,
            With<lunco_core::NoSelectionBounds>,
        )>,
    >,
    queue: &mut Vec<Entity>,
) -> Option<(Vec3, Vec3)> {
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    let mut has_aabb = false;
    let body_from_world = body_transform.affine().inverse();

    queue.clear();
    queue.push(selected_ent);
    while let Some(e) = queue.pop() {
        if let Ok((gtf, aabb)) = q_aabb.get(e) {
            let ext = Vec3::from(aabb.half_extents);
            let center = Vec3::from(aabb.center);
            for x in [-ext.x, ext.x] {
                for y in [-ext.y, ext.y] {
                    for z in [-ext.z, ext.z] {
                        let local_p = center + Vec3::new(x, y, z);
                        let world_p = gtf.transform_point(local_p);
                        let body_p = body_from_world.transform_point3(world_p);
                        min = min.min(body_p);
                        max = max.max(body_p);
                    }
                }
            }
            has_aabb = true;
        }
        if let Ok(children) = q_children.get(e) {
            for child in children.iter() {
                if !q_skip_tree.contains(child) {
                    queue.push(child);
                }
            }
        }
    }

    if has_aabb { Some((min, max)) } else { None }
}

/// Render an authored scene selection independently of edit handles or possession.
/// Rhai selects the subject through SelectSceneEntity; the existing scene owner
/// resolves it again if USD replaces its rendered entity.
pub(crate) fn draw_selection_bounds(
    selected: Option<Res<SelectedEntities>>,
    edit_targets: Query<Entity, With<GizmoSelected>>,
    transforms: Query<&GlobalTransform>,
    q_aabb: Query<
        (&GlobalTransform, &Aabb),
        (
            With<Mesh3d>,
            Without<lunco_core::programs::ProgramDriverId>,
            Without<lunco_core::NoSelectionBounds>,
        ),
    >,
    q_children: Query<&Children>,
    q_skip_tree: Query<
        (),
        Or<(
            With<big_space::prelude::Grid>,
            With<big_space::prelude::CellCoord>,
            With<lunco_core::programs::ProgramDriverId>,
            With<lunco_core::NoSelectionBounds>,
        )>,
    >,
    mut gizmos: Gizmos,
    theme: Res<lunco_theme::Theme>,
    mut queue: Local<Vec<Entity>>,
) {
    let color32 = theme.tokens.accent;
    let [r, g, b, a] = color32.to_srgba_unmultiplied();
    let color = Color::srgba(
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    );

    let authored = selected
        .as_deref()
        .filter(|selection| !selection.stable_paths.is_empty())
        .into_iter()
        .flat_map(|selection| selection.entities.iter().copied())
        .filter(|entity| !edit_targets.contains(*entity));
    for selected_ent in edit_targets.iter().chain(authored) {
        let Ok(body_transform) = transforms.get(selected_ent) else {
            continue;
        };
        if let Some((min, max)) = compute_selection_aabb(
            selected_ent,
            body_transform,
            &q_aabb,
            &q_children,
            &q_skip_tree,
            &mut queue,
        ) {
            let bounds = bevy::shape::Aabb3d {
                min: min.into(),
                max: max.into(),
            };
            gizmos.aabb_3d(bounds, *body_transform, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::primitives::Aabb;

    const MINIMAL_USD: &str =
        "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\ndef Xform \"World\" {}\n";

    #[test]
    fn viewport_modifier_chord_maps_to_replace_extend_and_remove() {
        assert_eq!(selection_intent(false, false), SelectionIntent::Replace);
        assert_eq!(selection_intent(true, false), SelectionIntent::Extend);
        assert_eq!(selection_intent(false, true), SelectionIntent::Remove);
        assert_eq!(selection_intent(true, true), SelectionIntent::Remove);
    }

    #[test]
    fn preview_click_maps_image_coordinates_to_camera_viewport() {
        let camera_viewport = Rect::from_corners(Vec2::ZERO, Vec2::new(800.0, 600.0));

        assert_eq!(
            preview_click_position(
                Vec2::new(150.0, 75.0),
                Vec2::new(300.0, 150.0),
                camera_viewport,
            ),
            Some(Vec2::new(400.0, 300.0))
        );
        assert_eq!(
            preview_click_position(
                Vec2::new(-1.0, 75.0),
                Vec2::new(300.0, 150.0),
                camera_viewport,
            ),
            None
        );
    }

    #[test]
    fn preview_mesh_hit_resolves_to_nearest_authored_prim() {
        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>();
        let stage = app.world_mut().resource_mut::<Assets<UsdStageAsset>>().add(
            UsdStageAsset::from_recipe(lunco_usd_compose::recipe::StageRecipe::from_source(
                "preview-hit.usda",
                MINIMAL_USD,
            ))
            .expect("preview hit stage"),
        );
        let stage_id = stage.id();
        let root = app.world_mut().spawn_empty().id();
        let part = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage,
                    path: "/World/Chassis".into(),
                },
                ChildOf(root),
            ))
            .id();
        let visual = app.world_mut().spawn(ChildOf(part)).id();
        let mut q_paths = app.world_mut().query::<&UsdPrimPath>();
        let mut q_parents = app.world_mut().query::<&ChildOf>();

        assert_eq!(
            find_preview_prim(
                visual,
                root,
                stage_id,
                &q_paths.query(app.world()),
                &q_parents.query(app.world()),
            ),
            Some(part)
        );
    }

    #[test]
    fn extend_adds_and_remove_only_never_adds() {
        let mut app = App::new();
        app.init_resource::<SelectedEntities>()
            .init_resource::<SelectionTarget>()
            .add_observer(on_select_entity_target);

        let first = app.world_mut().spawn_empty().id();
        let second = app.world_mut().spawn_empty().id();
        let unselected = app.world_mut().spawn_empty().id();

        for (target, intent) in [
            (first, SelectionIntent::Replace),
            (second, SelectionIntent::Extend),
            (first, SelectionIntent::Remove),
            (unselected, SelectionIntent::Remove),
        ] {
            app.world_mut()
                .trigger(SelectEntityTarget { target, intent });
            app.world_mut().flush();
        }

        assert_eq!(
            app.world().resource::<SelectedEntities>().entities,
            vec![second]
        );
        assert!(app.world().get::<Selected>(first).is_none());
        assert!(app.world().get::<Selected>(second).is_some());
        assert!(app.world().get::<Selected>(unselected).is_none());
    }

    #[test]
    fn public_select_entity_command_exposes_remove_only_semantics() {
        let mut app = App::new();
        app.init_resource::<lunco_api::registry::ApiEntityRegistry>()
            .init_resource::<SelectedEntities>()
            .init_resource::<SelectionTarget>()
            .add_observer(on_select_entity);

        let first = app.world_mut().spawn_empty().id();
        let second = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<lunco_api::registry::ApiEntityRegistry>()
            .assign(first, lunco_core::GlobalEntityId::from_raw(41));
        app.world_mut()
            .resource_mut::<lunco_api::registry::ApiEntityRegistry>()
            .assign(second, lunco_core::GlobalEntityId::from_raw(42));

        for command in [
            SelectEntity {
                entity_id: 41,
                ..default()
            },
            SelectEntity {
                entity_id: 42,
                extend: true,
                ..default()
            },
            SelectEntity {
                entity_id: 41,
                remove_only: true,
                ..default()
            },
            SelectEntity {
                entity_id: 41,
                remove_only: true,
                ..default()
            },
        ] {
            app.world_mut().trigger(command);
            app.world_mut().flush();
        }

        assert_eq!(
            app.world().resource::<SelectedEntities>().entities,
            vec![second]
        );
        assert!(app.world().get::<Selected>(first).is_none());
        assert!(app.world().get::<Selected>(second).is_some());
    }

    #[test]
    fn usd_prim_resolution_requires_the_requested_preview_scope() {
        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>();

        let stage_a = app.world_mut().resource_mut::<Assets<UsdStageAsset>>().add(
            UsdStageAsset::from_recipe(lunco_usd_compose::recipe::StageRecipe::from_source(
                "preview-a.usda",
                MINIMAL_USD,
            ))
            .expect("preview A stage asset"),
        );
        let stage_b = app.world_mut().resource_mut::<Assets<UsdStageAsset>>().add(
            UsdStageAsset::from_recipe(lunco_usd_compose::recipe::StageRecipe::from_source(
                "preview-b.usda",
                MINIMAL_USD,
            ))
            .expect("preview B stage asset"),
        );

        let root_a = app.world_mut().spawn_empty().id();
        let root_b = app.world_mut().spawn_empty().id();
        let prim_a = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage_a,
                    path: "/World/Chassis".into(),
                },
                ChildOf(root_a),
            ))
            .id();
        // Put the same-stage collision before the valid preview entity so the
        // resolver must enforce the preview-root boundary instead of passing
        // because the entity iteration happened to find the right row first.
        let live_collision = app
            .world_mut()
            .spawn(UsdPrimPath {
                stage_handle: stage_b.clone(),
                path: "/World/Chassis".into(),
            })
            .id();
        let prim_b = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage_b.clone(),
                    path: "/World/Chassis".into(),
                },
                ChildOf(root_b),
            ))
            .id();

        let mut q_paths = app.world_mut().query::<(Entity, &UsdPrimPath)>();
        let mut q_parents = app.world_mut().query::<&ChildOf>();

        assert_eq!(
            resolve_usd_prim_in_preview(
                root_b,
                stage_b.id(),
                "/World/Chassis",
                &q_paths.query(app.world()),
                &q_parents.query(app.world()),
            ),
            Some(prim_b)
        );
        assert_ne!(
            resolve_usd_prim_in_preview(
                root_b,
                stage_b.id(),
                "/World/Chassis",
                &q_paths.query(app.world()),
                &q_parents.query(app.world()),
            ),
            Some(live_collision)
        );
        assert_ne!(
            resolve_usd_prim_in_preview(
                root_b,
                stage_b.id(),
                "/World/Chassis",
                &q_paths.query(app.world()),
                &q_parents.query(app.world()),
            ),
            Some(prim_a)
        );
    }

    #[test]
    fn mobility_root_owns_nested_spawnable_component_selection() {
        let mut app = App::new();
        let rover = app
            .world_mut()
            .spawn((lunco_core::MobilityRoot, lunco_core::SelectableRoot))
            .id();
        let battery = app
            .world_mut()
            .spawn((lunco_core::SelectableRoot, ChildOf(rover)))
            .id();
        let hit = app.world_mut().spawn(ChildOf(battery)).id();

        let mut q_selectable = app
            .world_mut()
            .query_filtered::<Entity, With<lunco_core::SelectableRoot>>();
        let mut q_mobility = app
            .world_mut()
            .query_filtered::<Entity, With<lunco_core::MobilityRoot>>();
        let mut q_parents = app.world_mut().query::<&ChildOf>();

        assert_eq!(
            find_selectable(
                hit,
                &q_selectable.query(app.world()),
                &q_mobility.query(app.world()),
                &q_parents.query(app.world()),
            ),
            rover
        );
    }

    #[test]
    fn standalone_spawnable_component_remains_selectable() {
        let mut app = App::new();
        let component = app.world_mut().spawn(lunco_core::SelectableRoot).id();
        let hit = app.world_mut().spawn(ChildOf(component)).id();

        let mut q_selectable = app
            .world_mut()
            .query_filtered::<Entity, With<lunco_core::SelectableRoot>>();
        let mut q_mobility = app
            .world_mut()
            .query_filtered::<Entity, With<lunco_core::MobilityRoot>>();
        let mut q_parents = app.world_mut().query::<&ChildOf>();

        assert_eq!(
            find_selectable(
                hit,
                &q_selectable.query(app.world()),
                &q_mobility.query(app.world()),
                &q_parents.query(app.world()),
            ),
            component
        );
    }

    #[test]
    fn possession_selects_the_controlled_vessel_for_the_inspector() {
        let mut app = App::new();
        app.init_resource::<SelectedEntities>()
            .init_resource::<SelectionTarget>()
            .add_systems(Update, select_possessed_vessel);

        let previously_selected = app.world_mut().spawn(Selected).id();
        app.world_mut()
            .resource_mut::<SelectedEntities>()
            .entities
            .push(previously_selected);
        let vessel = app.world_mut().spawn_empty().id();
        app.world_mut()
            .spawn((Embodiment, LocalEmbodiment, ControlLink { target: vessel }));

        app.update();

        let selected = app.world().resource::<SelectedEntities>();
        assert_eq!(selected.primary(), Some(vessel));
        assert!(app.world().get::<Selected>(vessel).is_some());
        assert!(
            app.world().get::<GizmoSelected>(vessel).is_none(),
            "possession focus must not activate an edit gizmo"
        );
        assert!(app.world().get::<Selected>(previously_selected).is_none());
    }

    #[test]
    fn toggled_selection_updates_highlights_without_starting_drag() {
        let mut app = App::new();
        app.init_resource::<SelectedEntities>()
            .init_resource::<SelectionTarget>()
            .insert_resource(lunco_interaction_core::DragModeActive::default())
            .add_observer(on_select_entity_target);

        let first = app.world_mut().spawn_empty().id();
        let second = app.world_mut().spawn_empty().id();

        app.world_mut().trigger(SelectEntityTarget {
            target: first,
            intent: SelectionIntent::Toggle,
        });
        app.world_mut().flush();
        assert_eq!(
            app.world().resource::<SelectedEntities>().entities,
            vec![first]
        );
        assert!(app.world().get::<Selected>(first).is_some());
        assert!(app.world().get::<GizmoSelected>(first).is_some());

        app.world_mut().resource_mut::<SelectionTarget>().part = Some(first);

        app.world_mut().trigger(SelectEntityTarget {
            target: second,
            intent: SelectionIntent::Toggle,
        });
        app.world_mut().flush();
        assert_eq!(
            app.world().resource::<SelectedEntities>().entities,
            vec![first, second]
        );
        assert!(app.world().get::<Selected>(second).is_some());
        assert!(app.world().resource::<SelectionTarget>().part.is_none());

        app.world_mut().trigger(SelectEntityTarget {
            target: first,
            intent: SelectionIntent::Toggle,
        });
        app.world_mut().flush();
        assert_eq!(
            app.world().resource::<SelectedEntities>().entities,
            vec![second]
        );
        assert!(app.world().get::<Selected>(first).is_none());
        assert!(app.world().get::<GizmoSelected>(first).is_none());
        assert!(
            !app.world()
                .resource::<lunco_interaction_core::DragModeActive>()
                .active
        );
    }

    #[test]
    fn test_draw_selection_bounds_excludes_link_beams() {
        let mut app = App::new();

        let rover = app
            .world_mut()
            .spawn((Selected, Transform::IDENTITY, GlobalTransform::IDENTITY))
            .id();
        let chassis = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::new(1.0, 0.5, 1.5),
                },
                Transform::IDENTITY,
                GlobalTransform::IDENTITY,
                ChildOf(rover),
            ))
            .id();

        let beam = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::new(10.0, 10.0, 50000.0),
                },
                Transform::IDENTITY,
                GlobalTransform::IDENTITY,
                lunco_core::NoSelectionBounds,
                ChildOf(rover),
            ))
            .id();

        let mut q = app.world_mut().query_filtered::<Entity, (
            With<Mesh3d>,
            Without<lunco_core::programs::ProgramDriverId>,
            Without<lunco_core::NoSelectionBounds>,
        )>();

        let matched: Vec<Entity> = q.iter(app.world()).collect();
        assert_eq!(matched, vec![chassis]);
        assert!(!matched.contains(&beam));
    }

    #[test]
    fn test_compute_selection_aabb_returns_tight_vehicle_bounds() {
        let mut app = App::new();

        let rover = app
            .world_mut()
            .spawn((Selected, Transform::IDENTITY, GlobalTransform::IDENTITY))
            .id();
        let _chassis = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::new(1.0, 0.5, 1.5),
                },
                Transform::IDENTITY,
                GlobalTransform::IDENTITY,
                ChildOf(rover),
            ))
            .id();

        let _beam = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::new(10.0, 10.0, 50000.0),
                },
                Transform::IDENTITY,
                GlobalTransform::IDENTITY,
                lunco_core::NoSelectionBounds,
                ChildOf(rover),
            ))
            .id();

        let mut state_aabb = app
            .world_mut()
            .query_filtered::<(&GlobalTransform, &Aabb), (
                With<Mesh3d>,
                Without<lunco_core::programs::ProgramDriverId>,
                Without<lunco_core::NoSelectionBounds>,
            )>();
        let mut state_children = app.world_mut().query::<&Children>();
        let mut state_skip = app.world_mut().query_filtered::<(), Or<(
            With<big_space::prelude::Grid>,
            With<big_space::prelude::CellCoord>,
            With<lunco_core::programs::ProgramDriverId>,
            With<lunco_core::NoSelectionBounds>,
        )>>();

        let mut queue = Vec::new();
        let (min, max) = compute_selection_aabb(
            rover,
            &GlobalTransform::IDENTITY,
            &state_aabb.query(app.world()),
            &state_children.query(app.world()),
            &state_skip.query(app.world()),
            &mut queue,
        )
        .expect("Selection AABB should exist for rover chassis");

        let size = max - min;
        assert!((size.x - 2.0).abs() < 1e-4);
        assert!((size.y - 1.0).abs() < 1e-4);
        assert!((size.z - 3.0).abs() < 1e-4);
        assert!(
            size.max_element() < 5.0,
            "Selection AABB must be tight (< 5m), got {size}"
        );
    }

    #[test]
    fn selection_bounds_stay_in_the_rotated_body_frame() {
        let mut app = App::new();
        let body_rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let body_global = GlobalTransform::from(Transform::from_rotation(body_rotation));
        let rover = app.world_mut().spawn((Selected, body_global)).id();

        // The mesh is two metres along the body's local +X.  Its render-world
        // position is therefore along -Z after the body rotation.
        let _chassis = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::new(1.0, 0.5, 1.5),
                },
                GlobalTransform::from(
                    Transform::from_translation(Vec3::new(0.0, 0.0, -2.0))
                        .with_rotation(body_rotation),
                ),
                ChildOf(rover),
            ))
            .id();
        let mut state_aabb = app
            .world_mut()
            .query_filtered::<(&GlobalTransform, &Aabb), (
                With<Mesh3d>,
                Without<lunco_core::programs::ProgramDriverId>,
                Without<lunco_core::NoSelectionBounds>,
            )>();
        let mut state_children = app.world_mut().query::<&Children>();
        let mut state_skip = app.world_mut().query_filtered::<(), Or<(
            With<big_space::prelude::Grid>,
            With<big_space::prelude::CellCoord>,
            With<lunco_core::programs::ProgramDriverId>,
            With<lunco_core::NoSelectionBounds>,
        )>>();

        let mut queue = Vec::new();
        let (min, max) = compute_selection_aabb(
            rover,
            &body_global,
            &state_aabb.query(app.world()),
            &state_children.query(app.world()),
            &state_skip.query(app.world()),
            &mut queue,
        )
        .expect("Selection AABB should exist for rover chassis");

        assert!((min.x - 1.0).abs() < 1e-4, "min={min}");
        assert!((max.x - 3.0).abs() < 1e-4, "max={max}");
        assert!(((max - min).z - 3.0).abs() < 1e-4);
    }
}
