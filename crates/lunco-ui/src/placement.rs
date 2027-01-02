//! Resolution of authored placements to window rectangles, and interface scale.

use super::*;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RuntimeUiPlacement {
    Viewport,
    DockPanel {
        panel: PanelId,
        inset: f32,
    },
    Window {
        anchor: RuntimeUiWindowAnchor,
        region: RuntimeUiWindowRegion,
        offset: Vec2,
        width: f32,
        height: f32,
    },
}

impl RuntimeUiPlacement {
    pub(crate) fn of(surface: &RuntimeUiSurfaceDefinition) -> Self {
        match &surface.placement {
            RuntimeUiPlacementDefinition::Viewport => Self::Viewport,
            RuntimeUiPlacementDefinition::Panel { inset, .. } => Self::DockPanel {
                panel: PanelId::intern(&surface.id),
                inset: *inset,
            },
            RuntimeUiPlacementDefinition::DockPanel { panel, inset } => Self::DockPanel {
                panel: *panel,
                inset: *inset,
            },
            RuntimeUiPlacementDefinition::Window {
                anchor,
                region,
                offset,
                width,
                height,
                ..
            } => Self::Window {
                anchor: *anchor,
                region: *region,
                offset: Vec2::from_array(*offset),
                width: *width,
                height: *height,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ResolvedRuntimeUiPlacement {
    pub(crate) rect: egui::Rect,
}

/// Apply the manifest rectangle after HUI has finished replacing the template
/// root's [`Node`] and Flair has applied authored CSS.
///
/// This is change-detected on the root node. It runs for the initial HUI build
/// (and for an actual resize/style rebuild), then goes dormant; there is no
/// per-frame geometry write. The manifest owns the outer rectangle and the
/// stylesheet owns the contents of that rectangle.
pub(crate) fn apply_runtime_ui_placement_after_style(
    rects: Option<Res<PanelRects>>,
    surface_layouts: Res<RuntimeSurfaceLayouts>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    mut roots: Query<
        (
            &mut RuntimeUiSurface,
            &mut Node,
            Option<&ComputedUiRenderTargetInfo>,
        ),
        Changed<Node>,
    >,
) {
    let window = windows.iter().next();
    let ui_scale = live_ui_scale(ui_scale.as_deref());
    for (mut surface, mut node, target) in &mut roots {
        let placement = resolve_surface_placement(
            &surface,
            &surface_layouts,
            rects.as_deref(),
            target,
            window,
            ui_scale,
        );
        if surface.applied_placement != placement {
            surface.applied_placement = placement;
        }
        let Some(placement) = placement else {
            continue;
        };
        let rect = placement.rect;
        if !placement_is_applied(&node, rect) {
            apply_placement(&mut node, rect);
        }
    }
}

/// Mirror the workbench's interface scale into Bevy's `UiScale`, so CSS
/// pixels, manifest geometry, text and borders scale with the egui chrome.
/// Hosts without the workbench (offscreen recording) keep the system scale.
pub(crate) fn sync_ui_scale_from_interface_scale(
    interface: Option<Res<lunco_workbench_core::presentation::InterfaceScale>>,
    ui_scale: Option<ResMut<UiScale>>,
) {
    let (Some(interface), Some(mut ui_scale)) = (interface, ui_scale) else {
        return;
    };
    let wanted = live_ui_scale(Some(&UiScale(interface.0)));
    if ui_scale.0 != wanted {
        ui_scale.0 = wanted;
    }
}

/// The live `UiScale`, or the system scale when the host has no Bevy UI
/// scale resource. Invalid values never reach layout arithmetic.
pub(crate) fn live_ui_scale(scale: Option<&UiScale>) -> f32 {
    scale
        .map(|scale| scale.0)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0)
}

/// Bevy's pointer events report `Drag::delta` in logical *window* pixels
/// (physical pixels / window scale factor). Retained-UI points additionally
/// include `UiScale`, so divide by it once — and only by it: the window scale
/// factor is already removed, and dividing by the full target scale would
/// apply the DPI conversion twice.
pub(crate) fn pointer_delta_in_ui_points(delta: Vec2, ui_scale: f32) -> Vec2 {
    delta / ui_scale
}

/// Convert a retained-UI rectangle (see [`runtime_ui_input_rect`]) to logical
/// *window* points — the space of an egui context that has no interface zoom,
/// such as the scene-label overlay.
pub fn runtime_ui_rect_in_window_points(rect: egui::Rect, ui_scale: &UiScale) -> egui::Rect {
    let scale = live_ui_scale(Some(ui_scale));
    egui::Rect::from_min_max(
        (rect.min.to_vec2() * scale).to_pos2(),
        (rect.max.to_vec2() * scale).to_pos2(),
    )
}

/// Convert the workbench's physical viewport measurement at the existing
/// logical UI boundary. A scene-only perspective has no explicit dock leaf.
pub(crate) fn runtime_window_region(
    region: RuntimeUiWindowRegion,
    rects: Option<&PanelRects>,
    scale: f32,
    window_size: Vec2,
) -> (Vec2, Vec2) {
    if region == RuntimeUiWindowRegion::SceneViewport
        && let Some(panel) =
            rects.and_then(|rects| rects.get(lunco_workbench_core::viewport::VIEWPORT_PANEL_ID))
    {
        let origin =
            (panel.origin.as_vec2() / scale).min((window_size - Vec2::ONE).max(Vec2::ZERO));
        let size = (panel.size.as_vec2() / scale)
            .min(window_size - origin)
            .max(Vec2::ONE);
        return (origin, size);
    }
    (Vec2::ZERO, window_size)
}

pub(crate) fn resolve_surface_placement(
    surface: &RuntimeUiSurface,
    layouts: &RuntimeSurfaceLayouts,
    rects: Option<&PanelRects>,
    target: Option<&ComputedUiRenderTargetInfo>,
    window: Option<&Window>,
    ui_scale: f32,
) -> Option<ResolvedRuntimeUiPlacement> {
    let placement = resolve_placement(&surface.placement, rects, target, window, ui_scale)?;
    let Some(layout) = layouts.get(&surface.layout_id) else {
        return Some(placement);
    };
    if !surface.draggable && !surface.resizable {
        return Some(placement);
    }
    let (scale, window_size) = logical_target_dimensions(target, window, ui_scale)?;
    let region = match &surface.placement {
        RuntimeUiPlacement::Window { region, .. } => *region,
        _ => RuntimeUiWindowRegion::Application,
    };
    let (target_origin, target_size) = runtime_window_region(region, rects, scale, window_size);
    let authored_size = Vec2::new(placement.rect.width(), placement.rect.height());
    let mut size = if surface.resizable {
        layout
            .size
            .map(Vec2::from_array)
            .unwrap_or(authored_size)
            .min(target_size)
            .max(surface.resize_min_size.min(target_size))
    } else {
        authored_size.min(target_size)
    };
    size = size.min(target_size);
    let max_origin = target_origin + (target_size - size).max(Vec2::ZERO);
    let origin = Vec2::new(layout.left, layout.top).clamp(target_origin, max_origin);
    Some(ResolvedRuntimeUiPlacement {
        rect: egui::Rect::from_min_size(egui::pos2(origin.x, origin.y), egui::vec2(size.x, size.y)),
    })
}

/// The live target in retained-UI logical points, with its physical pixels
/// per point.
///
/// A point is `window scale factor × UiScale` physical pixels: Bevy already
/// folds `UiScale` into `ComputedUiRenderTargetInfo::scale_factor`, and the
/// window fallback applies the same `ui_scale` so both sources agree. The
/// interface scale therefore enlarges CSS pixels and manifest geometry alike
/// while every placement stays clamped to the real window.
pub(crate) fn logical_target_dimensions(
    target: Option<&ComputedUiRenderTargetInfo>,
    window: Option<&Window>,
    ui_scale: f32,
) -> Option<(f32, Vec2)> {
    // The UI target component is propagated before the camera has a live
    // viewport on the first frame, so its default is a valid-looking 1.0 scale
    // paired with a 0x0 physical size. Do not let that placeholder shadow the
    // already-valid window dimensions.
    let target_dimensions = target.and_then(|target| {
        let scale = target.scale_factor();
        let physical_size = target.physical_size();
        (scale.is_finite() && scale > 0.0 && physical_size.x > 0 && physical_size.y > 0)
            .then_some((scale, physical_size))
    });
    let (scale, physical_size) = target_dimensions.or_else(|| {
        window.map(|window| (window.scale_factor() * ui_scale, window.physical_size()))
    })?;
    if !scale.is_finite() || scale <= 0.0 || physical_size.x == 0 || physical_size.y == 0 {
        return None;
    }
    Some((scale, physical_size.as_vec2() / scale))
}

pub(crate) fn resolve_placement(
    placement: &RuntimeUiPlacement,
    rects: Option<&PanelRects>,
    target: Option<&ComputedUiRenderTargetInfo>,
    window: Option<&Window>,
    ui_scale: f32,
) -> Option<ResolvedRuntimeUiPlacement> {
    let (scale, window_size) = logical_target_dimensions(target, window, ui_scale)?;
    let egui_vec2 = |value: Vec2| egui::vec2(value.x, value.y);
    let egui_pos2 = |value: Vec2| egui::pos2(value.x, value.y);

    match placement {
        RuntimeUiPlacement::Viewport => Some(ResolvedRuntimeUiPlacement {
            rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui_vec2(window_size)),
        }),
        RuntimeUiPlacement::DockPanel { panel, inset } => {
            let physical = rects?.get(*panel)?;
            let inset = inset.max(0.0);
            let origin = physical.origin.as_vec2() / scale + Vec2::splat(inset);
            let size = (physical.size.as_vec2() / scale - Vec2::splat(inset * 2.0)).max(Vec2::ONE);
            Some(ResolvedRuntimeUiPlacement {
                rect: egui::Rect::from_min_size(egui_pos2(origin), egui_vec2(size)),
            })
        }
        RuntimeUiPlacement::Window {
            anchor,
            region,
            offset,
            width,
            height,
        } => {
            // A manifest window is a preferred logical size, not permission to
            // escape the render target. Shrink it to the live target and clamp
            // its anchored origin so every authored control remains reachable
            // after a resize, on a small display, or under a larger DPI scale.
            let (region_origin, region_size) =
                runtime_window_region(*region, rects, scale, window_size);
            // The distance from its edge stays, so that it does not slide over
            // what stands at that edge; half of the target is always allowed.
            let inward = match anchor {
                RuntimeUiWindowAnchor::TopLeft => *offset,
                RuntimeUiWindowAnchor::TopRight => Vec2::new(-offset.x, offset.y),
                RuntimeUiWindowAnchor::TopCenter => Vec2::new(0.0, offset.y),
                RuntimeUiWindowAnchor::BottomLeft => Vec2::new(offset.x, -offset.y),
                RuntimeUiWindowAnchor::BottomRight => -*offset,
                RuntimeUiWindowAnchor::BottomCenter => Vec2::new(0.0, -offset.y),
            };
            let room = (region_size - inward.max(Vec2::ZERO)).max(region_size * 0.5);
            let size = Vec2::new(width.max(1.0), height.max(1.0)).min(room);
            let base = match anchor {
                RuntimeUiWindowAnchor::TopLeft => Vec2::ZERO,
                RuntimeUiWindowAnchor::TopCenter => Vec2::new((region_size.x - size.x) * 0.5, 0.0),
                RuntimeUiWindowAnchor::TopRight => Vec2::new(region_size.x - size.x, 0.0),
                RuntimeUiWindowAnchor::BottomLeft => Vec2::new(0.0, region_size.y - size.y),
                RuntimeUiWindowAnchor::BottomCenter => {
                    Vec2::new((region_size.x - size.x) * 0.5, region_size.y - size.y)
                }
                RuntimeUiWindowAnchor::BottomRight => {
                    Vec2::new(region_size.x - size.x, region_size.y - size.y)
                }
            };
            let max_origin = (region_size - size).max(Vec2::ZERO);
            let origin = region_origin + (base + *offset).clamp(Vec2::ZERO, max_origin);
            Some(ResolvedRuntimeUiPlacement {
                rect: egui::Rect::from_min_size(egui_pos2(origin), egui_vec2(size)),
            })
        }
    }
}

/// A placement in retained-UI points as whole physical pixels, rounded
/// outward so a screenshot crop never cuts the surface's edge.
pub(crate) fn placement_physical_rect(rect: egui::Rect, scale: f32) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2((rect.min.x * scale).floor(), (rect.min.y * scale).floor()),
        egui::pos2((rect.max.x * scale).ceil(), (rect.max.y * scale).ceil()),
    )
}

pub(crate) fn apply_placement(node: &mut Node, rect: egui::Rect) {
    let width = rect.width();
    let height = rect.height();
    node.position_type = PositionType::Absolute;
    node.left = Val::Px(rect.min.x);
    node.top = Val::Px(rect.min.y);
    node.width = Val::Px(width);
    node.height = Val::Px(height);
    // HUI and Flair can replace the root node's ideal size while building a
    // template. The manifest rectangle is the outer-surface contract, so its
    // bounds must also override the root's intrinsic min-content size. Clip at
    // this boundary; child controls remain responsible for fitting their
    // authored profile inside the surface.
    node.min_width = Val::Px(width);
    node.max_width = Val::Px(width);
    node.min_height = Val::Px(height);
    node.max_height = Val::Px(height);
    node.overflow = Overflow::hidden();
}

pub(crate) fn placement_is_applied(node: &Node, rect: egui::Rect) -> bool {
    let width = Val::Px(rect.width());
    let height = Val::Px(rect.height());
    node.position_type == PositionType::Absolute
        && node.left == Val::Px(rect.min.x)
        && node.top == Val::Px(rect.min.y)
        && node.width == width
        && node.height == height
        && node.min_width == width
        && node.max_width == width
        && node.min_height == height
        && node.max_height == height
        && node.overflow == Overflow::hidden()
}
