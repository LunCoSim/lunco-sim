//! `<menu>`: a button that opens a popup of commands for Twin-authored
//! surfaces.
//!
//! ```html
//! <menu tag:ui_label="Add" tag:ui_source="parts" tag:ui_action="part.add"/>
//! ```
//!
//! Source rows carry `key` and `label`; a row whose `disabled` is `true` is
//! shown but cannot be chosen. A row with `opens` shows the rows whose `list`
//! is that name instead, below a row that leads back. Choosing an item emits
//! `ui_action` with the menu's tags, the item's `key` and its fields as `choice`, or
//! runs `ui_command` with them, and stores nothing.
//! The keyboard opens the menu with Enter, Space or an arrow, moves with Up,
//! Down, Home and End, chooses with Enter or Space and closes with Escape.
//! Classes: `menu`, `menu-label`, `menu-popup`, `menu-item`, `menu-item-label`,
//! `focused` on the item the keyboard is on, and `disabled`.

use super::controls::*;
use super::popup::PopupHost;
use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::input_focus::InputFocus;
use bevy::input_focus::tab_navigation::{NavAction, TabIndex};
use bevy::ui::InteractionDisabled;
use bevy_ui_widgets::{Activate, MenuAction, MenuButton, MenuEvent};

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
    /// The list this row leads to.
    pub(super) opens: Option<String>,
}

/// The lists the user went through in an open menu, and whether its popup is to
/// open again to show the last of them.
#[derive(Component, Default)]
pub(super) struct MenuPath {
    lists: Vec<String>,
    reopen: bool,
}

/// Open a menu at a point of the window, for a right click the engine sees
/// itself. The surface shows while its menu is open.
#[derive(Event, Clone, Debug)]
pub struct OpenContextMenu {
    /// Id and namespace of the surface that holds the menu and its rows.
    pub surface: String,
    /// The point, in logical pixels from the corner of the window.
    pub at: [f32; 2],
    /// The tags of the `<menu>`: `ui_source` and what a choice runs.
    pub tags: Vec<(String, String)>,
}

/// The context menu that was asked for or is open.
#[derive(Resource, Default)]
struct ContextMenu {
    request: Option<OpenContextMenu>,
    /// Frames the request waits for its surface.
    waited: u8,
    open: Option<OpenedMenu>,
}

struct OpenedMenu {
    surface: String,
    /// The place the popup opens at.
    place: Entity,
    /// Frames until the place is laid out.
    delay: u8,
}

/// Frames until the place of a context menu is laid out.
const CONTEXT_MENU_DELAY: u8 = 2;
/// Frames a surface has to appear for its menu.
const CONTEXT_MENU_PATIENCE: u8 = 60;

fn request_context_menu(
    event: On<OpenContextMenu>,
    mut menu: ResMut<ContextMenu>,
    mut exposures: ResMut<EngineExposures>,
    mut commands: Commands,
) {
    let request = event.event().clone();
    if let Some(open) = menu.open.take() {
        commands.entity(open.place).try_despawn();
        exposures.writer(&open.surface).visible(false);
    }
    exposures.writer(&request.surface).visible(true);
    menu.request = Some(request);
    menu.waited = 0;
}

fn drive_context_menu(
    mut menu: ResMut<ContextMenu>,
    mut exposures: ResMut<EngineExposures>,
    roots: Query<(
        Entity,
        &RuntimeUiSurface,
        &InheritedVisibility,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
    popups: Query<&ChildOf, With<bevy_ui_widgets::MenuPopup>>,
    mut commands: Commands,
) {
    if menu.request.is_none() && menu.open.is_none() {
        return;
    }
    let menu = &mut *menu;
    if let Some(open) = &mut menu.open {
        if open.delay > 0 {
            open.delay -= 1;
            if open.delay == 0 {
                commands.trigger(MenuEvent {
                    source: open.place,
                    action: MenuAction::Open(NavAction::First),
                });
            }
        } else if !popups.iter().any(|popup| popup.parent() == open.place) {
            commands.entity(open.place).try_despawn();
            exposures.writer(&open.surface).visible(false);
            menu.open = None;
        }
        return;
    }
    let Some(request) = &menu.request else {
        return;
    };
    let root = roots.iter().find(|(_, surface, visible, node, _)| {
        surface.layout_id == request.surface && visible.get() && !node.is_empty()
    });
    let Some((root, _, _, node, transform)) = root else {
        menu.waited += 1;
        if menu.waited > CONTEXT_MENU_PATIENCE {
            warn!(
                "no menu opens: the surface `{}` is not there",
                request.surface
            );
            exposures.writer(&request.surface).visible(false);
            menu.request = None;
        }
        return;
    };
    let corner = (transform.translation - node.size() / 2.0) * node.inverse_scale_factor;
    let at = Vec2::from(request.at) - corner;
    let mut tags = Tags::default();
    for (name, value) in &request.tags {
        tags.insert(name.clone(), value.clone());
    }
    let place = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(at.x),
                top: px(at.y),
                width: px(1.0),
                height: px(1.0),
                ..default()
            },
            RuntimeUiHtmlMenu,
            tags,
            Pickable::IGNORE,
            ChildOf(root),
        ))
        .observe(drive_menu)
        .id();
    menu.open = Some(OpenedMenu {
        surface: request.surface.clone(),
        place,
        delay: CONTEXT_MENU_DELAY,
    });
    menu.request = None;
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
            reopen_menus,
            drive_context_menu,
        ),
    )
    .init_resource::<ContextMenu>()
    .add_observer(request_context_menu);
}

/// The rows with a key and a label, in published order. Those with a `list`
/// belong to the controls and menu rows that name it, so many share one source.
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
            if field("list").as_deref() != list {
                return None;
            }
            Some(MenuRow {
                key: field("key")?,
                label: field("label")?,
                enabled: field("disabled").as_deref() != Some("true"),
                opens: field("opens"),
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
        let named = tags.tags();
        let fault = if !named.contains_key("ui_source") {
            Some("it needs tag:ui_source")
        } else if !named.contains_key("ui_action") && !named.contains_key("ui_command") {
            Some("it needs tag:ui_action or tag:ui_command")
        } else {
            None
        };
        faults.set(entity, &tags, "menu", fault);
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
    menus: Query<(&Tags, Option<&MenuPath>), With<RuntimeUiHtmlMenu>>,
    mut host: PopupHost,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    sources: SurfaceRows,
) {
    let menu = event.source;
    let Ok((tags, path)) = menus.get(menu) else {
        return;
    };
    event.propagate(false);
    let Some(popup) = host.drive(menu, event.action, "menu-popup") else {
        return;
    };
    let popup = commands.spawn(popup).id();
    let lists = path.filter(|path| path.reopen);
    let lists = lists.map(|path| path.lists.clone()).unwrap_or_default();
    commands.entity(menu).insert(MenuPath {
        lists: lists.clone(),
        reopen: false,
    });
    if !lists.is_empty() {
        let back = MenuRow {
            key: String::new(),
            label: "Back".to_owned(),
            enabled: true,
            opens: None,
        };
        let mut item = spawn_item(&mut commands, popup, back, "menu-item", "menu-item-label");
        item.observe(lead(menu, lists[..lists.len() - 1].to_vec()));
    }
    let list = lists.last().map(String::as_str);
    for row in popup_rows(menu, tags, list, &roots, &parents, &sources) {
        let classes = if row.enabled {
            "menu-item"
        } else {
            "menu-item disabled"
        };
        let key = row.key.clone();
        let enabled = row.enabled;
        let opens = row.opens.clone();
        let mut item = spawn_item(&mut commands, popup, row, classes, "menu-item-label");
        if let Some(list) = opens.filter(|_| enabled) {
            item.observe(lead(menu, [lists.clone(), vec![list]].concat()));
        } else if enabled {
            item.observe(move |_: On<Activate>, mut writer: FieldWriter| {
                writer.report_chosen(menu, &key);
            });
        }
    }
}

/// Show another list of the menu. Choosing a row closes the popup, so it opens
/// again.
fn lead(menu: Entity, lists: Vec<String>) -> impl FnMut(On<Activate>, Commands) {
    move |_, mut commands| {
        commands.entity(menu).insert(MenuPath {
            lists: lists.clone(),
            reopen: true,
        });
    }
}

fn reopen_menus(mut commands: Commands, menus: Query<(Entity, &MenuPath), Changed<MenuPath>>) {
    for (source, path) in &menus {
        if path.reopen {
            commands.trigger(MenuEvent {
                source,
                action: MenuAction::Open(NavAction::First),
            });
        }
    }
}

/// The rows a control's popup lists, or its `ui_empty` text. They are those of
/// `list`, or else of the control's own.
pub(super) fn popup_rows(
    control: Entity,
    tags: &Tags,
    list: Option<&str>,
    roots: &Query<(Entity, &RuntimeUiSurface)>,
    parents: &Query<&ChildOf>,
    sources: &SurfaceRows,
) -> Vec<MenuRow> {
    let rows = runtime_ui_surface_ancestor(control, roots, parents)
        .and_then(|root| roots.get(root).ok())
        .and_then(|(_, surface)| sources.get(&surface.namespace, tags.tags().get("ui_source")?));
    let own = tags.tags().get("ui_list").map(String::as_str);
    let mut rows = menu_rows(rows, list.or(own));
    if rows.is_empty() {
        let label = tags.tags().get("ui_empty").cloned();
        rows.push(MenuRow {
            key: String::new(),
            label: label.unwrap_or_else(|| "Nothing to choose yet".to_owned()),
            enabled: false,
            opens: None,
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
        let own = menu_rows(Some(&shared), None);
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].key, "free");
    }
}
