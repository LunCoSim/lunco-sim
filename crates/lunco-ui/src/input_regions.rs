//! Screen areas where a surface takes the pointer instead of the scene.

use super::*;

/// Bevy UI reads Window cursor state during focus. Keep this transient mirror
/// within that phase so winit's Last-stage synchronization sees native state.
#[derive(Resource, Default)]
pub(crate) struct RuntimeUiCursorMirror(pub(crate) Option<(Entity, Option<bevy::math::DVec2>)>);

pub(crate) fn mirror_runtime_ui_cursor(
    mut events: MessageReader<bevy::window::CursorMoved>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut mirror: ResMut<RuntimeUiCursorMirror>,
) {
    let Ok((entity, mut window)) = windows.single_mut() else {
        return;
    };
    let Some(event) = events.read().filter(|event| event.window == entity).last() else {
        return;
    };
    mirror.0 = Some((
        entity,
        window
            .physical_cursor_position()
            .map(|position| position.as_dvec2()),
    ));
    window.set_cursor_position(Some(event.position));
}

pub(crate) fn restore_runtime_ui_cursor(
    mut windows: Query<&mut Window>,
    mut mirror: ResMut<RuntimeUiCursorMirror>,
) {
    if let Some((entity, position)) = mirror.0.take() {
        if let Ok(mut window) = windows.get_mut(entity) {
            window.set_physical_cursor_position(position);
        }
    }
}

pub(crate) fn runtime_ui_surface_ancestor(
    hit: Entity,
    roots: &Query<(Entity, &RuntimeUiSurface)>,
    parents: &Query<&ChildOf>,
) -> Option<Entity> {
    let mut current = hit;
    for _ in 0..64 {
        if roots.get(current).is_ok() {
            return Some(current);
        }
        current = parents.get(current).ok()?.parent();
    }
    None
}

/// Add the visible interactive runtime controls to the existing workbench
/// scene/chrome gate. This is intentionally a bridge into `ScenePickGate`, not
/// a second hit-test implementation: egui dock cards and runtime UI controls
/// are resolved by the same press latch and pointer ownership state machine.
/// Native controls block the scene without asking egui's capture backend to
/// intercept the Bevy UI hit that must deliver their press.
///
/// The surface root is a layout container, not an input target. In particular,
/// a `viewport` surface is intentionally full-window, so registering its
/// placement rectangle would make the complete 3D scene non-interactive. HUI's
/// explicit `OnUiPress` marker is the input contract; Bevy's computed node
/// geometry supplies the actual child hit rectangle. These controls also
/// receive `Pickable` so Bevy's marker-filtered UI backend can ignore layout
/// nodes that do not own pointer input.
pub(crate) fn register_runtime_ui_input_regions(
    mut commands: Commands,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    controls: Query<(
        Entity,
        &ComputedNode,
        &UiGlobalTransform,
        Option<&InheritedVisibility>,
        Option<&OnUiPress>,
        Has<RuntimeUiPressCallbacks>,
        Option<&Pickable>,
        Has<bevy_ui_widgets::ScrollArea>,
        Has<bevy_ui_widgets::Scrollbar>,
        Has<RuntimeUiScrollbarThumb>,
    )>,
    parents: Query<&ChildOf>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut gate: ResMut<ScenePickGate>,
    ui_scale: Option<Res<UiScale>>,
) {
    let interactive_roots: HashSet<Entity> = roots
        .iter()
        .filter_map(|(entity, surface, visibility)| {
            (surface.interactive && matches!(*visibility, Visibility::Visible)).then_some(entity)
        })
        .collect();
    let surface_gesture_roots: HashSet<Entity> = roots
        .iter()
        .filter_map(|(entity, surface, visibility)| {
            ((surface.draggable || surface.resizable) && matches!(*visibility, Visibility::Visible))
                .then_some(entity)
        })
        .collect();
    let overlay_roots: HashSet<Entity> = roots
        .iter()
        .filter_map(|(entity, surface, visibility)| {
            (surface.overlay && surface.interactive && *visibility == Visibility::Visible)
                .then_some(entity)
        })
        .collect();

    if interactive_roots.is_empty() && surface_gesture_roots.is_empty() {
        return;
    }

    if let Some(window) = windows.iter().next() {
        // The pick gate measures in the primary egui context's points, which
        // include the interface scale exactly as retained-UI points do.
        let ui_scale = live_ui_scale(ui_scale.as_deref());
        let size = Vec2::new(window.width(), window.height()) / ui_scale;
        for (entity, surface, visibility) in &roots {
            if !surface.modal || *visibility != Visibility::Visible {
                continue;
            }
            let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(size.x, size.y));
            if surface.overlay {
                gate.record_overlay_region(entity, rect);
            } else {
                gate.record_chrome_panel(rect, rect);
            }
        }
    }

    for (
        entity,
        node,
        transform,
        inherited_visibility,
        press,
        callbacks,
        pickable,
        scroll_area,
        scrollbar,
        thumb,
    ) in &controls
    {
        if !inherited_visibility.is_some_and(|visibility| visibility.get()) {
            continue;
        }

        let control = press.is_some()
            || callbacks
            || scroll_area
            || scrollbar
            || thumb
            || pickable.is_some_and(|pickable| pickable.should_block_lower);
        // Most nodes are labels and boxes that already have their `Pickable`.
        if !control && pickable.is_some() {
            continue;
        }
        let explicit_control =
            control && is_descendant_of_runtime_surface(entity, &interactive_roots, &parents);
        if explicit_control && let Some(press) = press {
            // Transfer callback ownership, so HUI's state-sampling callback
            // cannot dispatch a second invocation for a held press.
            commands
                .entity(entity)
                .try_insert(RuntimeUiPressCallbacks(press.0.clone()))
                .try_remove::<OnUiPress>();
        }
        if pickable.is_none()
            && (explicit_control
                || is_descendant_of_runtime_surface(entity, &surface_gesture_roots, &parents))
        {
            // Scene teardown may retire the surface before this queue applies.
            commands.entity(entity).try_insert(Pickable::default());
        }

        if !explicit_control {
            continue;
        }
        if let Some(rect) = runtime_ui_input_rect(node, transform) {
            if is_descendant_of_runtime_surface(entity, &overlay_roots, &parents) {
                gate.record_overlay_region(entity, rect);
            } else {
                gate.record_native_ui_region(rect);
            }
        }
    }
}

pub(crate) fn is_descendant_of_runtime_surface(
    entity: Entity,
    roots: &HashSet<Entity>,
    parents: &Query<&ChildOf>,
) -> bool {
    if roots.is_empty() {
        return false;
    }
    let mut current = entity;
    loop {
        if roots.contains(&current) {
            return true;
        }
        let Ok(child_of) = parents.get(current) else {
            return false;
        };
        current = child_of.parent();
    }
}

/// Computed node bounds in retained-UI logical points, shared by input and
/// scene-label occlusion so DPI and retained layout use the same geometry.
///
/// A point is `window scale factor × UiScale` physical pixels — the same unit
/// as the primary egui context, whose zoom is the interface scale. Convert
/// with [`runtime_ui_rect_in_window_points`] for a context without that zoom.
pub fn runtime_ui_input_rect(
    node: &ComputedNode,
    transform: &UiGlobalTransform,
) -> Option<egui::Rect> {
    if node.is_empty() || !node.inverse_scale_factor.is_finite() || node.inverse_scale_factor <= 0.0
    {
        return None;
    }

    let local = node.border_box();
    let corners = [
        local.min,
        Vec2::new(local.max.x, local.min.y),
        local.max,
        Vec2::new(local.min.x, local.max.y),
    ];
    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    for corner in corners {
        let point = transform.affine().transform_point2(corner) * node.inverse_scale_factor;
        if !point.is_finite() {
            return None;
        }
        min = min.min(point);
        max = max.max(point);
    }
    (max.x > min.x && max.y > min.y)
        .then(|| egui::Rect::from_min_max(egui::pos2(min.x, min.y), egui::pos2(max.x, max.y)))
}
