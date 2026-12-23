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
use super::popup::PopupHost;
use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::input_focus::InputFocus;
use bevy::input_focus::tab_navigation::TabIndex;
use bevy::ui::InteractionDisabled;
use bevy_ui_widgets::{Activate, MenuButton, MenuEvent};

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlMenu;

/// The label node of a drawn menu.
#[derive(Component)]
struct MenuShown(Entity);

/// One row of a popup list.
#[derive(Debug, PartialEq)]
pub(super) struct MenuRow {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) enabled: bool,
}

/// The classes of a popup row; `focused` joins them while the keyboard is on it.
#[derive(Component)]
struct MenuRowClasses(String);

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
        ),
    );
}

/// The rows with a key and a label, in published order. With a `list`, only
/// those whose `list` field names it, so the controls of a row list share one
/// source.
pub(super) fn menu_rows(rows: Option<&[ExposureValue]>, list: Option<&str>) -> Vec<MenuRow> {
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
            if list.is_some() && field("list").as_deref() != list {
                return None;
            }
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

/// Open and close the menu as its button, popup and items ask.
pub(super) fn drive_menu(
    mut event: On<MenuEvent>,
    mut commands: Commands,
    menus: Query<&Tags, With<RuntimeUiHtmlMenu>>,
    mut host: PopupHost,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    sources: SurfaceRows,
) {
    let menu = event.source;
    let Ok(tags) = menus.get(menu) else {
        return;
    };
    event.propagate(false);
    let Some(popup) = host.drive(menu, event.action, "menu-popup") else {
        return;
    };
    let popup = commands.spawn(popup).id();
    for row in popup_rows(menu, tags, &roots, &parents, &sources) {
        let classes = if row.enabled {
            "menu-item"
        } else {
            "menu-item disabled"
        };
        let key = row.key.clone();
        let enabled = row.enabled;
        let mut item = spawn_item(&mut commands, popup, row, classes, "menu-item-label");
        if enabled {
            item.observe(move |_: On<Activate>, mut writer: FieldWriter| {
                writer.report(menu, "key", HookValue::str(key.clone()));
            });
        }
    }
}

/// The rows a control's popup lists, or its `ui_empty` text.
pub(super) fn popup_rows(
    control: Entity,
    tags: &Tags,
    roots: &Query<(Entity, &RuntimeUiSurface)>,
    parents: &Query<&ChildOf>,
    sources: &SurfaceRows,
) -> Vec<MenuRow> {
    let rows = runtime_ui_surface_ancestor(control, roots, parents)
        .and_then(|root| roots.get(root).ok())
        .and_then(|(_, surface)| sources.get(&surface.namespace, tags.tags().get("ui_source")?));
    let mut rows = menu_rows(rows, tags.tags().get("ui_list").map(String::as_str));
    if rows.is_empty() {
        let label = tags.tags().get("ui_empty").cloned();
        rows.push(MenuRow {
            key: String::new(),
            label: label.unwrap_or_else(|| "Nothing to choose yet".to_owned()),
            enabled: false,
        });
    }
    rows
}

/// Draw one row of a popup; a disabled one cannot be chosen.
pub(super) fn spawn_item<'a>(
    commands: &'a mut Commands,
    popup: Entity,
    row: MenuRow,
    classes: &str,
    label_class: &str,
) -> EntityCommands<'a> {
    let mut node = accesskit::Node::new(accesskit::Role::MenuItem);
    node.set_label(row.label.clone());
    let mut item = commands.spawn((
        Node {
            align_items: AlignItems::Center,
            flex_shrink: 0.0,
            padding: UiRect::axes(px(12), px(6)),
            ..default()
        },
        (ClassList::new(classes), MenuRowClasses(classes.to_owned())),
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
        ClassList::new(label_class),
        Pickable::IGNORE,
    ));
    if !row.enabled {
        item.insert(InteractionDisabled);
    }
    item
}

fn mark_focused_item(
    mut commands: Commands,
    focus: Res<InputFocus>,
    items: Query<(Entity, &MenuRowClasses)>,
) {
    if !focus.is_changed() {
        return;
    }
    for (entity, MenuRowClasses(classes)) in &items {
        let shown = if focus.get() == Some(entity) {
            ClassList::new(&format!("{classes} focused"))
        } else {
            ClassList::new(classes)
        };
        commands.entity(entity).try_insert(shown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let rows = menu_rows(
            Some(&[
                row(&[("key", "pump"), ("label", "Pump")]),
                row(&[("key", "well"), ("label", "Well"), ("disabled", "true")]),
                row(&[("key", "nameless")]),
            ]),
            None,
        );
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.enabled))
            .collect();
        assert_eq!(shown, [("pump", true), ("well", false)]);

        let shared = [
            row(&[("list", "axis"), ("key", "X"), ("label", "X")]),
            row(&[("list", "body"), ("key", "/Hull"), ("label", "Hull")]),
            row(&[("key", "free"), ("label", "Free")]),
        ];
        let listed = |list| {
            let rows = menu_rows(Some(&shared), Some(list));
            rows.into_iter().map(|row| row.key).collect::<Vec<_>>()
        };
        assert_eq!(listed("axis"), ["X"]);
        assert!(listed("wheel").is_empty());
    }
}
