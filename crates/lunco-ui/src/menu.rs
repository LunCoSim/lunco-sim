//! `<menu>`: a button that opens a popup of commands for Twin-authored
//! surfaces.
//!
//! ```html
//! <menu tag:ui_label="Add" tag:ui_source="parts" tag:ui_action="part.add"/>
//! ```
//!
//! Source rows carry `key` and `label`; a row whose `disabled` is `true` is
//! shown but cannot be chosen. Choosing an item emits `ui_action` with the
//! menu's tags and the item's `key`, and stores nothing. The keyboard opens the
//! menu with Enter, Space or an arrow, moves with Up, Down, Home and End,
//! chooses with Enter or Space and closes with Escape. Classes: `menu`,
//! `menu-label`, `menu-popup`, `menu-item`, `menu-item-label`, `focused` on the
//! item the keyboard is on, and `disabled`.

use super::controls::*;
use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::input_focus::tab_navigation::{NavAction, TabIndex};
use bevy::input_focus::{FocusCause, InputFocus, InputFocusVisible};
use bevy::ui::{ComputedUiRenderTargetInfo, InteractionDisabled, OverrideClip};
use bevy_ui_widgets::{Activate, MenuAction, MenuButton, MenuEvent, MenuFocusState, MenuPopup};

const POPUP_Z: i32 = 9000;
/// Space between the popup, its menu and the window edge.
const POPUP_GAP: f32 = 4.0;
/// A popup opens downwards when this much height is free below its menu.
const POPUP_ROOM: f32 = 240.0;

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlMenu;

/// The label node of a drawn menu.
#[derive(Component)]
struct MenuShown(Entity);

#[derive(Debug, PartialEq)]
struct MenuRow {
    key: String,
    label: String,
    enabled: bool,
}

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlMenu>(app, "menu");
    app.add_systems(
        Update,
        (
            draw_menus
                .after(resolve_runtime_ui_html_input_attributes)
                .after(sync_runtime_ui_html_classes)
                .before(bevy_hui::HuiSystems::Style),
            mark_focused_item.before(bevy_hui::HuiSystems::Style),
            // Escape closes the menu before it may dismiss the surface.
            retire_closed_menus.after(dismiss_runtime_ui),
        ),
    );
}

fn menu_rows(rows: Option<&[ExposureValue]>) -> Vec<MenuRow> {
    rows.unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let fields = collection_item_fields(row, "key")?;
            let field = |name: &str| {
                fields
                    .iter()
                    .find(|(field, _)| field == name)
                    .map(|(_, value)| value.clone())
            };
            Some(MenuRow {
                key: field("key")?,
                label: field("label")?,
                enabled: field("disabled").as_deref() != Some("true"),
            })
        })
        .collect()
}

fn draw_menus(
    mut commands: Commands,
    menus: Query<
        (Entity, Ref<Tags>, Option<&MenuShown>),
        (
            With<RuntimeUiHtmlMenu>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    drawn: Query<(), With<Text>>,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown) in &menus {
        let kept = shown.filter(|shown| drawn.contains(shown.0));
        if kept.is_some() && !tags.is_changed() {
            continue;
        }
        let text = tags.tags().get("ui_label").cloned().unwrap_or_default();
        let label = match kept {
            Some(shown) => shown.0,
            None => commands
                .spawn((
                    Node::default(),
                    ClassList::new("menu-label"),
                    Pickable::IGNORE,
                    ChildOf(entity),
                ))
                .id(),
        };
        commands.entity(label).insert(Text::new(text.clone()));
        let missing = ["ui_source", "ui_action"]
            .into_iter()
            .find(|name| !tags.tags().contains_key(*name));
        let fault = missing.map(|name| format!("it needs tag:{name}"));
        faults.set(entity, &tags, "menu", fault.as_deref());
        let name = tags.tags().get("aria_label").unwrap_or(&text).clone();
        let mut control = commands.entity(entity);
        if shown.is_none() {
            control
                .insert((MenuButton, Pickable::default()))
                .observe(drive_menu);
        }
        if fault.is_some() {
            control.insert(InteractionDisabled);
        } else {
            control.remove::<InteractionDisabled>();
        }
        control.insert((
            control_classes(&tags, "menu"),
            control_focus(&tags, accesskit::Node::new(accesskit::Role::Button), &name),
            RuntimeUiControl {
                kind: ControlKind::Menu,
                label: name,
                text,
            },
            MenuShown(label),
        ));
    }
}

/// Open, close and return focus as the menu's button, popup and items ask.
fn drive_menu(
    mut event: On<MenuEvent>,
    mut commands: Commands,
    menus: Query<
        (
            &Tags,
            &ComputedNode,
            &UiGlobalTransform,
            &ComputedUiRenderTargetInfo,
        ),
        With<RuntimeUiHtmlMenu>,
    >,
    children: Query<&Children>,
    mut popups: Query<&mut MenuFocusState, With<MenuPopup>>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    forms: Res<RuntimeUiForms>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
) {
    let menu = event.source;
    let Ok((tags, node, transform, target)) = menus.get(menu) else {
        return;
    };
    event.propagate(false);
    let open: Vec<Entity> = children
        .get(menu)
        .into_iter()
        .flatten()
        .copied()
        .filter(|child| {
            popups
                .get(*child)
                .is_ok_and(|state| *state != MenuFocusState::Closed)
        })
        .collect();
    let first = match event.action {
        MenuAction::FocusRoot => {
            if visible.0 {
                focus.set(menu, FocusCause::Navigated);
            } else {
                focus.clear();
            }
            return;
        }
        MenuAction::Open(first) if open.is_empty() => first,
        MenuAction::Toggle if open.is_empty() => NavAction::First,
        MenuAction::Open(_) => return,
        MenuAction::Toggle | MenuAction::CloseAll => {
            for popup in open {
                if let Ok(mut state) = popups.get_mut(popup) {
                    *state = MenuFocusState::Closed;
                }
            }
            return;
        }
    };
    let rows = runtime_ui_surface_ancestor(menu, &roots, &parents)
        .and_then(|root| roots.get(root).ok())
        .and_then(|(_, surface)| {
            forms.published_rows(&surface.namespace, tags.tags().get("ui_source")?)
        });
    let mut rows = menu_rows(rows);
    if rows.is_empty() {
        let label = tags.tags().get("ui_empty").cloned();
        rows.push(MenuRow {
            key: String::new(),
            label: label.unwrap_or_else(|| "Nothing to choose yet".to_owned()),
            enabled: false,
        });
    }
    let scale = node.inverse_scale_factor;
    let place = popup_node(
        Rect::from_center_size(transform.translation * scale, node.size() * scale),
        target.logical_size(),
    );
    open_menu(&mut commands, menu, place, rows, first, theme.as_deref());
}

/// Place a popup against its menu, a child of the menu's node, on the side of
/// the window with room for it. It scrolls when its rows need more.
fn popup_node(menu: Rect, window: Vec2) -> Node {
    let above = menu.min.y - 2.0 * POPUP_GAP;
    let below = window.y - menu.max.y - 2.0 * POPUP_GAP;
    let opens_down = below >= POPUP_ROOM.min(above);
    let to_right = menu.center().x <= window.x / 2.0;
    let edge = |used: bool, value: Val| if used { value } else { Val::Auto };
    Node {
        position_type: PositionType::Absolute,
        flex_direction: FlexDirection::Column,
        top: edge(opens_down, percent(100)),
        bottom: edge(!opens_down, percent(100)),
        left: edge(to_right, px(0)),
        right: edge(!to_right, px(0)),
        margin: UiRect::vertical(px(POPUP_GAP)),
        max_height: px(if opens_down { below } else { above }.max(0.0)),
        overflow: Overflow::scroll_y(),
        ..default()
    }
}

fn open_menu(
    commands: &mut Commands,
    menu: Entity,
    place: Node,
    rows: Vec<MenuRow>,
    first: NavAction,
    theme: Option<&lunco_theme::Theme>,
) {
    let theme = theme.cloned().unwrap_or_default();
    let popup = commands
        .spawn((
            Node {
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(theme.rounding.button)),
                ..place
            },
            BackgroundColor(bevy_color(theme.tokens.surface_raised)),
            BorderColor::all(bevy_color(theme.tokens.surface_raised_border)),
            ClassList::new("menu-popup"),
            (GlobalZIndex(POPUP_Z), OverrideClip, Pickable::default()),
            (ScrollPosition::default(), bevy_ui_widgets::ScrollArea),
            (MenuPopup::default(), MenuFocusState::Opening(first)),
            ChildOf(menu),
        ))
        .id();
    for row in rows {
        let mut node = accesskit::Node::new(accesskit::Role::MenuItem);
        node.set_label(row.label.clone());
        let mut item = commands.spawn((
            Node {
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
                padding: UiRect::axes(px(12), px(6)),
                ..default()
            },
            ClassList::new(item_classes(row.enabled, false)),
            Pickable::default(),
            bevy_ui_widgets::MenuItem,
            AccessibilityNode(node),
            TabIndex(0),
            RuntimeUiControl {
                kind: ControlKind::MenuItem,
                label: row.label.clone(),
                text: row.label.clone(),
            },
            ChildOf(popup),
        ));
        item.with_child((
            Node::default(),
            Text::new(row.label),
            TextLayout::no_wrap(),
            ClassList::new("menu-item-label"),
            Pickable::IGNORE,
        ));
        if row.enabled {
            let key = row.key;
            item.observe(move |_: On<Activate>, mut writer: FieldWriter| {
                writer.report(menu, "key", HookValue::str(key.clone()));
            });
        } else {
            item.insert(InteractionDisabled);
        }
    }
}

fn item_classes(enabled: bool, focused: bool) -> &'static str {
    match (enabled, focused) {
        (true, false) => "menu-item",
        (true, true) => "menu-item focused",
        (false, false) => "menu-item disabled",
        (false, true) => "menu-item disabled focused",
    }
}

fn mark_focused_item(
    mut commands: Commands,
    focus: Res<InputFocus>,
    items: Query<(Entity, Has<InteractionDisabled>), With<bevy_ui_widgets::MenuItem>>,
) {
    if !focus.is_changed() {
        return;
    }
    for (entity, disabled) in &items {
        let focused = focus.get() == Some(entity);
        commands
            .entity(entity)
            .try_insert(ClassList::new(item_classes(!disabled, focused)));
    }
}

fn retire_closed_menus(
    mut commands: Commands,
    mut popups: Query<(Entity, &mut MenuFocusState, &InheritedVisibility), With<MenuPopup>>,
) {
    for (entity, mut state, visibility) in &mut popups {
        // A popup that has been laid out and is hidden belongs to a hidden
        // surface.
        if *state == MenuFocusState::Open && !visibility.get() {
            *state = MenuFocusState::Closed;
        }
        if *state == MenuFocusState::Closed {
            commands.entity(entity).try_despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_opens_to_the_side_with_room() {
        let window = Vec2::new(1000.0, 800.0);
        let top = popup_node(Rect::new(10.0, 10.0, 110.0, 40.0), window);
        assert_eq!((top.top, top.left), (percent(100), px(0)));
        assert_eq!(top.max_height, px(752));
        let corner = popup_node(Rect::new(890.0, 760.0, 990.0, 790.0), window);
        assert_eq!((corner.bottom, corner.right), (percent(100), px(0)));
        assert_eq!(corner.max_height, px(752));
    }

    #[test]
    fn a_menu_row_needs_a_key_and_label_and_may_be_disabled() {
        let row = |fields: &[(&str, &str)]| {
            ExposureValue::Map(
                fields
                    .iter()
                    .map(|(name, value)| {
                        ((*name).to_owned(), ExposureValue::Text((*value).to_owned()))
                    })
                    .collect(),
            )
        };
        let rows = menu_rows(Some(&[
            row(&[("key", "pump"), ("label", "Pump")]),
            row(&[("key", "well"), ("label", "Well"), ("disabled", "true")]),
            row(&[("key", "nameless")]),
        ]));
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.enabled))
            .collect();
        assert_eq!(shown, [("pump", true), ("well", false)]);
    }
}
