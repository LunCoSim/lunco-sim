//! Two sizes that depend on a measurement, which a stylesheet cannot state.
//!
//! - A window whose manifest placement has `"fit_content": true` is as tall as
//!   its content, and at most its authored `height`. Its root is a column whose
//!   children have a height of their own; a child that scrolls counts with the
//!   height of what it holds.
//! - An element with `tag:ui_fit="1280/720"` is the largest box of that width
//!   to height that its parent has room for. `tag:ui_fit="fill"` fills the
//!   parent. The stylesheet gives such an element no width or height.

use super::*;
use bevy::ui::UiGlobalTransform;
use controls::ControlFaults;

/// A window that is as tall as its content, at most `max_height` logical pixels.
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct FitsContent {
    pub(crate) max_height: f32,
}

/// An element sized by `tag:ui_fit`: its width to height, or `None` to fill.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub(crate) struct FitBox(Option<f32>);

/// Read `tag:ui_fit`: `fill`, or a width and a height above zero.
fn read_fit(text: &str) -> Result<Option<f32>, String> {
    if text == "fill" {
        return Ok(None);
    }
    let ratio = text.split_once('/').and_then(|(width, height)| {
        let (width, height) = (
            width.trim().parse::<f32>().ok()?,
            height.trim().parse::<f32>().ok()?,
        );
        (width > 0.0 && height > 0.0 && (width / height).is_finite()).then_some(width / height)
    });
    ratio
        .map(Some)
        .ok_or_else(|| format!("`{text}` is not `fill` or a width and a height such as `16/9`"))
}

/// The largest box of `ratio` (width to height) inside `room`, in whole pixels.
fn contained(room: Vec2, ratio: f32) -> Vec2 {
    let width = room.x.min(room.y * ratio).floor();
    Vec2::new(width, (width / ratio).floor())
}

/// Mark the elements that carry `tag:ui_fit`, and report a value that is not a
/// fit.
pub(crate) fn mark_fit_boxes(
    mut commands: Commands,
    changed: Query<(Entity, &Tags, Option<&FitBox>), Changed<Tags>>,
    mut faults: ControlFaults,
) {
    for (entity, tags, marked) in &changed {
        let Some(text) = tags.tags().get("ui_fit") else {
            if marked.is_some() {
                commands.entity(entity).try_remove::<FitBox>();
            }
            continue;
        };
        let fit = read_fit(text);
        faults.set(
            entity,
            tags,
            "ui_fit",
            fit.as_ref().err().map(String::as_str),
        );
        match fit {
            Ok(fit) if marked != Some(&FitBox(fit)) => {
                commands.entity(entity).try_insert(FitBox(fit));
            }
            Ok(_) => {}
            Err(_) => {
                commands.entity(entity).try_remove::<FitBox>();
            }
        }
    }
}

/// Size each marked element to the room its parent has.
pub(crate) fn size_fit_boxes(
    mut boxes: Query<(&FitBox, &mut Node, &ChildOf)>,
    rooms: Query<&ComputedNode>,
) {
    for (fit, mut node, parent) in &mut boxes {
        let Ok(room) = rooms.get(parent.parent()) else {
            continue;
        };
        let inner = (room.size()
            - room.padding.min_inset
            - room.padding.max_inset
            - room.border.min_inset
            - room.border.max_inset)
            * room.inverse_scale_factor();
        let (width, height) = match fit.0 {
            None => (Val::Percent(100.0), Val::Percent(100.0)),
            Some(_) if !(inner.x >= 1.0 && inner.y >= 1.0) => continue,
            Some(ratio) => {
                let size = contained(inner, ratio);
                (Val::Px(size.x), Val::Px(size.y))
            }
        };
        if node.width != width || node.height != height {
            (node.width, node.height) = (width, height);
        }
    }
}

type Placed = (
    &'static Node,
    &'static ComputedNode,
    &'static UiGlobalTransform,
    Option<&'static Children>,
);

/// Where the content of `entity` ends, in physical pixels of the window. A
/// node that scrolls ends where the last thing it holds would end unscrolled.
fn content_bottom(
    entity: Entity,
    placed: &Query<Placed, Without<FitsContent>>,
    depth: u8,
) -> Option<f32> {
    let (node, computed, transform, children) = placed.get(entity).ok()?;
    if node.display == Display::None || node.position_type == PositionType::Absolute {
        return None;
    }
    let own = transform.translation.y + computed.size().y / 2.0;
    if node.overflow.y != OverflowAxis::Scroll || depth == 0 {
        return Some(own);
    }
    let held = children?
        .iter()
        .filter_map(|child| content_bottom(child, placed, depth - 1))
        .reduce(f32::max)?;
    Some(
        held + computed.scroll_position.y
            + computed.padding.max_inset.y
            + computed.border.max_inset.y,
    )
}

/// Give each window that fits its content the height of that content.
pub(crate) fn fit_windows_to_content(
    mut windows: Query<(
        &FitsContent,
        &mut RuntimeUiSurface,
        &Children,
        &ComputedNode,
        &UiGlobalTransform,
        &mut Node,
    )>,
    placed: Query<Placed, Without<FitsContent>>,
) {
    for (fit, mut surface, children, root, transform, mut node) in &mut windows {
        if !surface.mounted || root.is_empty() {
            continue;
        }
        let Some(bottom) = children
            .iter()
            .filter_map(|child| content_bottom(child, &placed, 4))
            .reduce(f32::max)
        else {
            continue;
        };
        let top = transform.translation.y - root.size().y / 2.0;
        let content = (bottom - top + root.padding.max_inset.y + root.border.max_inset.y)
            * root.inverse_scale_factor();
        let wanted = content.ceil().clamp(1.0, fit.max_height);
        let RuntimeUiPlacement::Window { height, .. } = &surface.placement else {
            continue;
        };
        if (*height - wanted).abs() < 0.5 {
            continue;
        }
        if let RuntimeUiPlacement::Window { height, .. } = &mut surface.placement {
            *height = wanted;
            // The placement is applied again when the root's node changes.
            node.set_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fit_is_fill_or_a_ratio() {
        assert_eq!(read_fit("fill"), Ok(None));
        assert_eq!(read_fit("1280/720"), Ok(Some(1280.0 / 720.0)));
        for wrong in ["", "wide", "16/0", "0/9", "16:9"] {
            assert!(read_fit(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_box_is_contained_by_the_shorter_side_of_its_room() {
        assert_eq!(
            contained(Vec2::new(400.0, 300.0), 2.0),
            Vec2::new(400.0, 200.0)
        );
        assert_eq!(
            contained(Vec2::new(400.0, 100.0), 2.0),
            Vec2::new(200.0, 100.0)
        );
    }
}
