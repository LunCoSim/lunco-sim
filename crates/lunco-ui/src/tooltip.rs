//! `tag:ui_tooltip="text"`: a short hint for any element of a Twin-authored
//! surface.
//!
//! The hint appears after the pointer has rested on the element, or while the
//! keyboard focus is on it, but not while a menu is open. Class: `tooltip`.

use super::*;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::events::{PointerOut, PointerOver};
use bevy::ui::OverrideClip;
use bevy_ui_widgets::MenuPopup;
use bevy_ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};
use std::time::Duration;

/// How long the pointer rests on an element before its tooltip appears.
const HOVER_DELAY: Duration = Duration::from_millis(500);
const TOOLTIP_Z: i32 = 9100;
const MAX_LINE_CHARS: usize = 48;

/// The element under the pointer, when the pointer came to it, and the tooltip
/// on screen.
#[derive(Resource, Default)]
pub(super) struct RuntimeUiTooltip {
    hovered: Option<(Entity, Duration)>,
    shown: Option<Shown>,
}
impl lunco_core::SceneResource for RuntimeUiTooltip {}

impl RuntimeUiTooltip {
    /// The pointer came to what `element` stands for, or left it.
    pub(super) fn hover(&mut self, element: Entity, since: Option<Duration>) {
        match since {
            Some(since) => self.hovered = Some((element, since)),
            None if self.hovered.is_some_and(|(hovered, _)| hovered == element) => {
                self.hovered = None;
            }
            None => {}
        }
    }
}

struct Shown {
    target: Entity,
    text: String,
    /// Covers the target, so the popover is placed against it even when the
    /// target is a text or input, which cannot have child nodes.
    anchor: Entity,
}

pub(super) fn install(app: &mut App) {
    app.init_scene_resource::<RuntimeUiTooltip>()
        .add_observer(enter)
        .add_observer(leave)
        .add_systems(
            Update,
            (
                hover_tooltip_elements.after(sync_runtime_ui_html_classes),
                show_tooltip.before(bevy_hui::HuiSystems::Style),
            ),
        );
}

fn tooltip_text(tags: &Tags) -> Option<&str> {
    tags.tags()
        .get("ui_tooltip")
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
}

/// Only marked nodes are hit by the pointer. An element that takes no input is
/// marked so that it is hovered without blocking what lies under it.
fn hover_tooltip_elements(
    mut commands: Commands,
    elements: Query<
        (Entity, &Tags),
        (
            Changed<Tags>,
            Without<Pickable>,
            Without<OnUiPress>,
            Without<RuntimeUiPressCallbacks>,
        ),
    >,
) {
    for (entity, tags) in &elements {
        if tooltip_text(tags).is_some() {
            commands.entity(entity).try_insert(Pickable {
                should_block_lower: false,
                is_hoverable: true,
            });
        }
    }
}

fn enter(
    over: On<PointerOver>,
    elements: Query<&Tags>,
    time: Res<Time<Real>>,
    mut tooltip: ResMut<RuntimeUiTooltip>,
) {
    // The event bubbles, so the innermost element with a tooltip comes first.
    let inner = over.entity != over.original_event_target() && tooltip.hovered.is_some();
    if !inner
        && elements
            .get(over.entity)
            .is_ok_and(|tags| tooltip_text(tags).is_some())
    {
        tooltip.hovered = Some((over.entity, time.elapsed()));
    }
}

fn leave(out: On<PointerOut>, mut tooltip: ResMut<RuntimeUiTooltip>) {
    if tooltip
        .hovered
        .is_some_and(|(entity, _)| entity == out.entity)
    {
        tooltip.hovered = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn show_tooltip(
    mut commands: Commands,
    mut tooltip: ResMut<RuntimeUiTooltip>,
    time: Res<Time<Real>>,
    focus: Res<InputFocus>,
    focus_visible: Res<InputFocusVisible>,
    elements: Query<(
        &Tags,
        &ComputedNode,
        &UiGlobalTransform,
        &InheritedVisibility,
    )>,
    boxes: Query<(&ComputedNode, &UiGlobalTransform)>,
    mut anchors: Query<&mut Node>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    menus: Query<(), With<MenuPopup>>,
    menu_items: Query<(), With<bevy_ui_widgets::MenuItem>>,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    let hint = |target: Entity| {
        let (tags, node, _, visible) = elements.get(target).ok()?;
        let text = tooltip_text(tags)?;
        (visible.get() && !node.is_empty()).then(|| (target, text.to_owned()))
    };
    let wanted = focus
        .get()
        .filter(|_| focus_visible.0)
        .and_then(hint)
        .or_else(|| {
            let (target, since) = tooltip.hovered?;
            (time.elapsed().saturating_sub(since) >= HOVER_DELAY)
                .then(|| hint(target))
                .flatten()
        });

    // A menu is opened where the pointer rests, so a hint would cover it. The
    // hint of one of its rows stands beside it.
    let wanted = wanted.filter(|(target, _)| menus.is_empty() || menu_items.contains(*target));

    if let Some(shown) = &tooltip.shown {
        let current = wanted
            .as_ref()
            .is_some_and(|(target, text)| *target == shown.target && *text == shown.text);
        if !current || !anchors.contains(shown.anchor) {
            commands.entity(shown.anchor).try_despawn();
            tooltip.shown = None;
        }
    }
    let Some((target, text)) = wanted else {
        return;
    };
    let Some(root) = runtime_ui_surface_ancestor(target, &roots, &parents) else {
        return;
    };
    let (Ok((_, node, transform, _)), Ok((root_node, root_transform))) =
        (elements.get(target), boxes.get(root))
    else {
        return;
    };
    let scale = node.inverse_scale_factor;
    let corner = (transform.translation - node.size() / 2.0)
        - (root_transform.translation - root_node.size() / 2.0);
    let size = node.size() * scale;
    let place = |anchor: &mut Node| {
        anchor.left = px(corner.x * scale);
        anchor.top = px(corner.y * scale);
        anchor.width = px(size.x);
        anchor.height = px(size.y);
    };
    if let Some(shown) = &tooltip.shown {
        if let Ok(mut anchor) = anchors.get_mut(shown.anchor) {
            let mut moved = anchor.clone();
            place(&mut moved);
            anchor.set_if_neq(moved);
        }
        return;
    }
    let theme = theme.as_deref().cloned().unwrap_or_default();
    let mut node = Node {
        position_type: PositionType::Absolute,
        ..default()
    };
    place(&mut node);
    let anchor = commands
        .spawn((node, OverrideClip, Pickable::IGNORE, ChildOf(root)))
        .id();
    let place = |side, align| PopoverPlacement {
        side,
        align,
        gap: 6.0,
    };
    // A short hint is one line; a long one wraps in a box of fixed width.
    let (width, layout) = if text.chars().count() > MAX_LINE_CHARS {
        (px(320), TextLayout::default())
    } else {
        (Val::Auto, TextLayout::no_wrap())
    };
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            width,
            padding: UiRect::axes(px(8), px(4)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(theme.rounding.button)),
            ..default()
        },
        Text::new(text.clone()),
        layout,
        TextColor(bevy_color(theme.tokens.text)),
        BackgroundColor(bevy_color(theme.tokens.surface_raised)),
        BorderColor::all(bevy_color(theme.tokens.surface_raised_border)),
        ClassList::new("tooltip"),
        GlobalZIndex(TOOLTIP_Z),
        Popover {
            positions: if menu_items.contains(target) {
                vec![
                    place(PopoverSide::Right, PopoverAlign::Start),
                    place(PopoverSide::Left, PopoverAlign::Start),
                ]
            } else {
                vec![
                    place(PopoverSide::Bottom, PopoverAlign::Start),
                    place(PopoverSide::Bottom, PopoverAlign::End),
                    place(PopoverSide::Top, PopoverAlign::Start),
                    place(PopoverSide::Top, PopoverAlign::End),
                ]
            },
            window_margin: 4.0,
        },
        Pickable::IGNORE,
        ChildOf(anchor),
    ));
    tooltip.shown = Some(Shown {
        target,
        text,
        anchor,
    });
}
