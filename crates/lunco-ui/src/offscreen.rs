//! Leaves interface nodes outside their clip area out of the drawing.
//!
//! Bevy clips every letter and border of a scrolled-away row each frame. It lists
//! the nodes that changed in [`ExtractedUiNodes::changed`] before it extracts them,
//! so those out of view are taken off that list here; scrolling lists them again.
//! Visibility stays as it is: the keyboard, assistive technology and
//! `InspectRuntimeUiNodes` still reach the rows out of view.

use super::*;
use bevy::math::Affine2;
use bevy::render::Extract;
use bevy::render::sync_world::MainEntity;
use bevy::ui::{CalculatedClip, ComputedNode, UiGlobalTransform};
use bevy::ui_render::{ExtractedUiNodes, RenderUiSystems};

/// How far a letter may reach over the edge of its text, in physical pixels.
const OVERHANG: f32 = 4.0;

pub(crate) fn install(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app.add_systems(
        ExtractSchedule,
        drop_nodes_out_of_view
            .after(RenderUiSystems::ExtractChanges)
            .before(RenderUiSystems::ExtractCameraViews),
    );
}

/// The nodes that draw nothing beyond their box and their text.
type DrawsInside = (Without<BoxShadow>, Without<Outline>, Without<TextShadow>);

type Drawn<'w, 's> = Extract<
    'w,
    's,
    Query<
        'static,
        'static,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            Option<&'static CalculatedClip>,
            Option<&'static bevy::text::TextLayoutInfo>,
            Option<&'static EditableText>,
        ),
        DrawsInside,
    >,
>;

fn drop_nodes_out_of_view(mut extracted: ResMut<ExtractedUiNodes>, nodes: Drawn) {
    extracted.changed.retain(|entity: &MainEntity| {
        let Ok((node, transform, Some(clip), text, editable)) = nodes.get(entity.id()) else {
            return true;
        };
        let area = drawn_area(node, transform.affine(), text, editable);
        in_view(area, clip)
    });
}

/// The upright window area a node's box and text are drawn in.
fn drawn_area(
    node: &ComputedNode,
    transform: Affine2,
    text: Option<&bevy::text::TextLayoutInfo>,
    editable: Option<&EditableText>,
) -> Rect {
    let mut area = Rect::from_center_size(Vec2::ZERO, node.size());
    if let Some(text) = text {
        let offset = editable.map_or(Vec2::ZERO, |editable| editable.viewport.offset);
        let start = node.content_box().min - offset;
        area = area.union(Rect::from_corners(start, start + text.size).inflate(OVERHANG));
    }
    bounds(area, transform)
}

/// Whether something in `area` can show through every clip.
fn in_view(area: Rect, clip: &CalculatedClip) -> bool {
    clip.rects().is_some_and(|clips| {
        clips.iter().all(|clip| {
            let area = bounds(area, clip.world_to_clip_local);
            !area.intersect(clip.rect).is_empty()
        })
    })
}

/// The upright rectangle around a transformed one.
fn bounds(rect: Rect, transform: Affine2) -> Rect {
    let half = rect.half_size();
    let matrix = transform.matrix2;
    let half = matrix.x_axis.abs() * half.x + matrix.y_axis.abs() * half.y;
    Rect::from_center_half_size(transform.transform_point2(rect.center()), half)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nodes_outside_a_clip_area_are_left_out() {
        let clip = |area: Rect, turn: f32| {
            let node = UiGlobalTransform::from(Affine2::from_angle(turn));
            CalculatedClip::default().with_rect(area, &node)
        };
        let view = clip(Rect::new(0.0, 0.0, 300.0, 600.0), 0.0);
        let row = |y: f32| Rect::new(10.0, y, 290.0, y + 20.0);
        for (y, shown) in [
            (300.0, true),
            (590.0, true),
            (-10.0, true),
            (640.0, false),
            (-40.0, false),
        ] {
            assert_eq!(in_view(row(y), &view), shown, "row at {y}");
        }
        assert!(!in_view(row(300.0), &CalculatedClip::FullyClipped));
        // An axis that does not clip has an endless area.
        let column = Rect::new(f32::NEG_INFINITY, 0.0, f32::INFINITY, 600.0);
        let far = Rect::new(9000.0, 300.0, 9100.0, 320.0);
        assert!(in_view(far, &clip(column, 0.0)));
        // A turned clip area reaches farther along its diagonal.
        let turned = clip(
            Rect::from_center_size(Vec2::ZERO, Vec2::splat(200.0)),
            0.785,
        );
        assert!(in_view(Rect::new(120.0, -5.0, 130.0, 5.0), &turned));
        assert!(!in_view(Rect::new(120.0, 120.0, 130.0, 130.0), &turned));
    }
}
