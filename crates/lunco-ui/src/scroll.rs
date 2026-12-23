//! Scroll areas, wheel handling and bringing new rows into view.

use super::*;

#[derive(Component)]
pub(crate) struct RuntimeUiScrollArea {
    pub(crate) horizontal: bool,
    pub(crate) vertical: bool,
}

pub(crate) fn runtime_ui_scroll_axes(value: &str) -> Option<(bool, bool)> {
    match value {
        "vertical" => Some((false, true)),
        "horizontal" => Some((true, false)),
        "both" => Some((true, true)),
        _ => None,
    }
}

#[cfg(test)]
mod runtime_ui_scroll_axis_tests {
    use super::runtime_ui_scroll_axes;
    use super::{RuntimeUiScrollArea, scroll_runtime_ui_horizontal_area_with_vertical_wheel};
    use bevy::camera::NormalizedRenderTarget;
    use bevy::input::mouse::{MouseScrollPixelsPerLine, MouseScrollUnit};
    use bevy::input::touch::TouchPhase;
    use bevy::picking::backend::HitData;
    use bevy::picking::events::{Pointer, PointerScroll};
    use bevy::picking::pointer::{Location, PointerId};
    use bevy::prelude::*;

    #[test]
    fn authored_scroll_area_declares_its_supported_axes() {
        assert_eq!(runtime_ui_scroll_axes("vertical"), Some((false, true)));
        assert_eq!(runtime_ui_scroll_axes("horizontal"), Some((true, false)));
        assert_eq!(runtime_ui_scroll_axes("both"), Some((true, true)));
        assert_eq!(runtime_ui_scroll_axes("diagonal"), None);
    }

    #[test]
    fn horizontal_area_maps_vertical_wheel_to_clamped_x_scroll() {
        let mut app = App::new();
        app.insert_resource(MouseScrollPixelsPerLine::default())
            .add_observer(scroll_runtime_ui_horizontal_area_with_vertical_wheel);
        let area = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow {
                        x: OverflowAxis::Scroll,
                        y: OverflowAxis::Visible,
                    },
                    ..default()
                },
                ComputedNode {
                    size: Vec2::new(100.0, 40.0),
                    content_size: Vec2::new(300.0, 40.0),
                    inverse_scale_factor: 1.0,
                    ..default()
                },
                ScrollPosition::default(),
                RuntimeUiScrollArea {
                    horizontal: true,
                    vertical: false,
                },
            ))
            .id();
        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 0,
                    height: 0,
                },
                position: Vec2::ZERO,
            },
        );
        let wheel = |y| PointerScroll {
            entity: area,
            pointer: pointer.clone(),
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y,
            hit: HitData {
                camera: Entity::PLACEHOLDER,
                depth: 0.0,
                position: None,
                normal: None,
                extra: None,
            },
            phase: TouchPhase::Moved,
        };

        app.world_mut().trigger(wheel(-3.0));
        assert_eq!(app.world().get::<ScrollPosition>(area).unwrap().x, 200.0);
        app.world_mut().trigger(wheel(3.0));
        assert_eq!(app.world().get::<ScrollPosition>(area).unwrap().x, 0.0);
    }
}

pub(crate) fn attach_runtime_ui_scroll_areas(
    mut commands: Commands,
    candidates: Query<(Entity, &Tags), (With<Node>, Without<RuntimeUiScrollArea>)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
) {
    for (entity, tags) in &candidates {
        let Some((horizontal, vertical)) = tags
            .tags()
            .get("ui_scroll_area")
            .and_then(|axis| runtime_ui_scroll_axes(axis))
        else {
            continue;
        };
        let Some(surface_root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        if !roots
            .get(surface_root)
            .is_ok_and(|(_, surface)| surface.mounted)
        {
            continue;
        }
        commands.entity(entity).insert((
            RuntimeUiScrollArea {
                horizontal,
                vertical,
            },
            bevy_ui_widgets::ScrollArea,
            Pickable::default(),
        ));
    }
}

pub(crate) fn enable_runtime_ui_scroll_area_overflow(
    mut areas: Query<(&RuntimeUiScrollArea, &mut Node)>,
) {
    for (area, mut node) in &mut areas {
        let axis = |scrolls| {
            if scrolls {
                bevy::ui::OverflowAxis::Scroll
            } else {
                bevy::ui::OverflowAxis::Visible
            }
        };
        let overflow = Overflow {
            x: axis(area.horizontal),
            y: axis(area.vertical),
        };
        // Writing the node marks it changed, which costs a layout pass.
        if node.overflow != overflow {
            node.overflow = overflow;
        }
    }
}

/// A horizontal-only surface should remain usable with a conventional vertical
/// mouse wheel as well as with horizontal trackpad gestures. Shift-wheel and
/// trackpad X deltas continue through Bevy's shared ScrollArea observer.
pub(crate) fn scroll_runtime_ui_horizontal_area_with_vertical_wheel(
    mut scroll: On<PointerScroll>,
    mut areas: Query<(&Node, &ComputedNode, &mut ScrollPosition), With<RuntimeUiScrollArea>>,
    pixels_per_line: Res<MouseScrollPixelsPerLine>,
) {
    let Ok((node, computed, mut position)) = areas.get_mut(scroll.entity) else {
        return;
    };
    if node.overflow.x != bevy::ui::OverflowAxis::Scroll
        || node.overflow.y == bevy::ui::OverflowAxis::Scroll
        || scroll.x.abs() > f32::EPSILON
        || scroll.y.abs() <= f32::EPSILON
    {
        return;
    }

    scroll.propagate(false);
    let delta = scroll.to_pixels(&pixels_per_line).y;
    let visible = computed.size() * computed.inverse_scale_factor;
    let content = computed.content_size() * computed.inverse_scale_factor;
    let max_range = (content - visible).max(Vec2::ZERO);
    position.x = (position.x - delta).clamp(0.0, max_range.x);
}

/// Collection hosts may clip and scroll themselves when their authored CSS
/// declares overflow. A non-scrolling collection host must not claim wheel
/// events; they need to reach an enclosing authored scroll area instead.
pub(crate) fn sync_runtime_ui_collection_scroll_areas(
    mut commands: Commands,
    hosts: Query<(Entity, &Node, Has<bevy_ui_widgets::ScrollArea>), With<RuntimeUiCollectionHost>>,
) {
    for (entity, node, has_scroll_area) in &hosts {
        let should_scroll = node.overflow.x == bevy::ui::OverflowAxis::Scroll
            || node.overflow.y == bevy::ui::OverflowAxis::Scroll;
        match (should_scroll, has_scroll_area) {
            (true, false) => {
                commands
                    .entity(entity)
                    .try_insert(bevy_ui_widgets::ScrollArea);
            }
            (false, true) => {
                commands
                    .entity(entity)
                    .try_remove::<bevy_ui_widgets::ScrollArea>();
            }
            _ => {}
        }
    }
}

/// Reveal the last row after HUI and Bevy have computed its layout. The
/// ScrollIntoView widget event finds the nearest real scroll area, so a list
/// host without its own overflow correctly scrolls its containing form.
pub(crate) fn scroll_runtime_ui_new_collection_rows_into_view(
    mut commands: Commands,
    mut hosts: Query<(
        Entity,
        &mut RuntimeUiScrollIntoViewPending,
        Option<&LazyRows>,
    )>,
    rows: Query<(&RuntimeUiCollectionRow, Option<&ComputedNode>)>,
) {
    for (host, mut pending, lazy) in &mut hosts {
        match rows.get(pending.target) {
            Ok((row, Some(computed))) if row.host == host && !computed.is_empty() => {
                commands.trigger(bevy_ui_widgets::ScrollIntoView {
                    entity: pending.target,
                });
                // Rows built around the target can push it out of view again.
                pending.settled = match lazy {
                    Some(lazy) if !lazy.settled => 0,
                    _ => pending.settled + 1,
                };
                if lazy.is_none() || pending.settled >= REVEAL_SETTLED_FRAMES {
                    commands
                        .entity(host)
                        .try_remove::<RuntimeUiScrollIntoViewPending>();
                }
            }
            Ok((row, _)) if row.host == host => {}
            _ => {
                commands
                    .entity(host)
                    .try_remove::<RuntimeUiScrollIntoViewPending>();
            }
        }
    }
}

/// Keep the control the keyboard moved to in view.
pub(crate) fn scroll_runtime_ui_focus_into_view(
    mut commands: Commands,
    focus: Res<bevy::input_focus::InputFocus>,
    visible: Res<bevy::input_focus::InputFocusVisible>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
) {
    if !focus.is_changed() || !visible.0 {
        return;
    }
    if let Some(entity) = focus.get()
        && runtime_ui_surface_ancestor(entity, &roots, &parents).is_some()
    {
        commands.trigger(bevy_ui_widgets::ScrollIntoView { entity });
    }
}

#[derive(Component)]
pub(crate) struct RuntimeUiScrollbarThumb;

#[derive(Component)]
pub(crate) struct RuntimeUiScrollIntoViewPending {
    pub(crate) target: Entity,
    /// Frames the target was shown without a row being built.
    settled: u8,
}

/// A scroll shows in the layout one frame later and builds rows the frame after.
const REVEAL_SETTLED_FRAMES: u8 = 4;

impl RuntimeUiScrollIntoViewPending {
    pub(crate) fn new(target: Entity) -> Self {
        Self { target, settled: 0 }
    }
}
