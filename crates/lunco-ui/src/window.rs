//! Dragging, resizing and resetting window surfaces.

use super::*;

#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct RuntimeUiSurfaceDragged {
    pub(crate) entity: Entity,
    pub(crate) delta: Vec2,
}

#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct RuntimeUiSurfaceReset {
    pub(crate) entity: Entity,
}

#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct RuntimeUiSurfaceResized {
    pub(crate) entity: Entity,
    pub(crate) delta: Vec2,
}

pub(crate) fn emit_runtime_ui_surface_drag(
    mut trigger: On<PointerDrag>,
    mut drags: MessageWriter<RuntimeUiSurfaceDragged>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    tags: Query<&Tags>,
) {
    if trigger.button != PointerButton::Primary {
        return;
    }
    // This observer is scoped to the surface root. During event bubbling,
    // `trigger.entity` is that root; preserve the original HUI hit target to
    // determine whether the drag began on the authored handle.
    let root = trigger.entity;
    let hit = trigger.trigger().original_event_target;
    if !roots.get(root).is_ok_and(|(_, surface)| surface.draggable)
        || !is_runtime_ui_drag_handle(hit, root, &parents, &tags)
    {
        return;
    }
    drags.write(RuntimeUiSurfaceDragged {
        entity: root,
        delta: trigger.delta,
    });
    trigger.propagate(false);
}

pub(crate) fn emit_runtime_ui_surface_resize(
    mut trigger: On<PointerDrag>,
    mut resizes: MessageWriter<RuntimeUiSurfaceResized>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    tags: Query<&Tags>,
) {
    if trigger.button != PointerButton::Primary {
        return;
    }
    let root = trigger.entity;
    let hit = trigger.trigger().original_event_target;
    if !roots.get(root).is_ok_and(|(_, surface)| surface.resizable)
        || !is_runtime_ui_handle(hit, root, "ui_resize_handle", &parents, &tags)
    {
        return;
    }
    resizes.write(RuntimeUiSurfaceResized {
        entity: root,
        delta: trigger.delta,
    });
    trigger.propagate(false);
}

/// Only authored drag handles move a window surface. Without this boundary,
/// pointer drags bubble from every HUI child and make ordinary form controls
/// move the entire panel while the user tries to edit or activate them.
pub(crate) fn is_runtime_ui_drag_handle(
    hit: Entity,
    root: Entity,
    parents: &Query<&ChildOf>,
    tags: &Query<&Tags>,
) -> bool {
    is_runtime_ui_handle(hit, root, "ui_drag_handle", parents, tags)
}

pub(crate) fn is_runtime_ui_handle(
    hit: Entity,
    root: Entity,
    tag: &str,
    parents: &Query<&ChildOf>,
    tags: &Query<&Tags>,
) -> bool {
    let mut current = hit;
    for _ in 0..64 {
        if current == root {
            return false;
        }
        if tags
            .get(current)
            .ok()
            .and_then(|tags| tags.tags().get(tag))
            .is_some_and(|value| value == "true")
        {
            return true;
        }
        let Ok(parent) = parents.get(current) else {
            return false;
        };
        current = parent.parent();
    }
    false
}

/// Reset a draggable or resizable runtime surface from a primary-button double click.
///
/// This is global because the picked entity is usually a retained HUI child.
/// Other global click observers may intentionally stop propagation at that leaf,
/// so a root-scoped observer cannot reliably receive the event. The authored
/// surface root remains the only entity that owns the reset message; this
/// traversal only resolves that owner from the picked child.
pub(crate) fn emit_runtime_ui_surface_reset(
    mut trigger: On<PointerClick>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    tags: Query<&Tags>,
    mut resets: MessageWriter<RuntimeUiSurfaceReset>,
) {
    if trigger.button != PointerButton::Primary || trigger.count < 2 {
        return;
    }
    let hit = trigger.trigger().original_event_target;
    let Some(entity) = runtime_ui_surface_ancestor(hit, &roots, &parents) else {
        return;
    };
    let Ok((_, surface)) = roots.get(entity) else {
        return;
    };
    let drag_handle = surface.draggable && is_runtime_ui_drag_handle(hit, entity, &parents, &tags);
    let resize_handle =
        surface.resizable && is_runtime_ui_handle(hit, entity, "ui_resize_handle", &parents, &tags);
    if !drag_handle && !resize_handle {
        return;
    }
    resets.write(RuntimeUiSurfaceReset { entity });
    trigger.propagate(false);
}

/// Apply pointer-driven movement and resizing to authored window surfaces.
///
/// Picking events bubble from any HUI child to the surface root, so templates
/// remain data-only. The persisted position is logical, clamped to the live
/// target, and written through Workbench's per-Twin workspace state. A
/// primary-button double click removes the override and restores the authored
/// anchor/default.
pub(crate) fn apply_runtime_ui_surface_interactions(
    mut drags: MessageReader<RuntimeUiSurfaceDragged>,
    mut resizes: MessageReader<RuntimeUiSurfaceResized>,
    mut resets: MessageReader<RuntimeUiSurfaceReset>,
    mut layouts: ResMut<RuntimeSurfaceLayouts>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    mut roots: Query<(
        &mut RuntimeUiSurface,
        &mut Node,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) {
    let window = windows.iter().next();
    let ui_scale = live_ui_scale(ui_scale.as_deref());
    for drag in drags.read() {
        let Ok((mut surface, mut node, target)) = roots.get_mut(drag.entity) else {
            continue;
        };
        if !surface.draggable {
            continue;
        }
        let Some(current) = surface.applied_placement else {
            continue;
        };
        let Some((_, target_size)) = logical_target_dimensions(target, window, ui_scale) else {
            continue;
        };
        let rect = resolve_dragged_surface_rect(
            current.rect,
            pointer_delta_in_ui_points(drag.delta, ui_scale),
            target_size,
        );
        layouts.set(
            surface.layout_id.clone(),
            RuntimeSurfaceLayout {
                left: rect.min.x,
                top: rect.min.y,
                size: surface.resizable.then_some([rect.width(), rect.height()]),
            },
        );
        apply_placement(&mut node, rect);
        surface.applied_placement = Some(ResolvedRuntimeUiPlacement { rect });
    }

    for resize in resizes.read() {
        let Ok((mut surface, mut node, target)) = roots.get_mut(resize.entity) else {
            continue;
        };
        if !surface.resizable {
            continue;
        }
        let Some(current) = surface.applied_placement else {
            continue;
        };
        let Some((_, target_size)) = logical_target_dimensions(target, window, ui_scale) else {
            continue;
        };
        let rect = resolve_resized_surface_rect(
            current.rect,
            pointer_delta_in_ui_points(resize.delta, ui_scale),
            surface.resize_min_size,
            target_size,
        );
        layouts.set(
            surface.layout_id.clone(),
            RuntimeSurfaceLayout {
                left: rect.min.x,
                top: rect.min.y,
                size: Some([rect.width(), rect.height()]),
            },
        );
        apply_placement(&mut node, rect);
        surface.applied_placement = Some(ResolvedRuntimeUiPlacement { rect });
    }

    for reset in resets.read() {
        let Ok((mut surface, mut node, target)) = roots.get_mut(reset.entity) else {
            continue;
        };
        if !surface.draggable && !surface.resizable {
            continue;
        }
        layouts.reset(&surface.layout_id);
        let Some(placement) =
            resolve_surface_placement(&surface, &layouts, None, target, window, ui_scale)
        else {
            continue;
        };
        apply_placement(&mut node, placement.rect);
        surface.applied_placement = Some(placement);
    }
}

/// Resolve one pointer drag in the surface's logical coordinate space.
///
/// `delta` is already in retained-UI points (see
/// [`pointer_delta_in_ui_points`]), the space of the authored placement.
pub(crate) fn resolve_dragged_surface_rect(
    current: egui::Rect,
    delta: Vec2,
    target_size: Vec2,
) -> egui::Rect {
    let size = Vec2::new(current.width(), current.height()).min(target_size);
    let max_origin = (target_size - size).max(Vec2::ZERO);
    let current_origin = Vec2::new(current.min.x, current.min.y);
    let origin = (current_origin + delta).clamp(Vec2::ZERO, max_origin);
    egui::Rect::from_min_size(egui::pos2(origin.x, origin.y), egui::vec2(size.x, size.y))
}

/// Resize from the authored bottom-right grip while keeping the top-left
/// corner stable. Both the minimum and live-target bounds are applied on every
/// pointer delta, so an overshoot cannot strand part of the surface offscreen.
pub(crate) fn resolve_resized_surface_rect(
    current: egui::Rect,
    delta: Vec2,
    minimum_size: Vec2,
    target_size: Vec2,
) -> egui::Rect {
    let target_size = target_size.max(Vec2::ZERO);
    let minimum_size = minimum_size.max(Vec2::ONE).min(target_size);
    let origin = Vec2::new(current.min.x, current.min.y)
        .clamp(Vec2::ZERO, (target_size - minimum_size).max(Vec2::ZERO));
    let maximum_size = (target_size - origin).max(Vec2::ZERO);
    let current_size = Vec2::new(current.width(), current.height());
    let size = (current_size + delta).max(minimum_size).min(maximum_size);
    egui::Rect::from_min_size(egui::pos2(origin.x, origin.y), egui::vec2(size.x, size.y))
}
