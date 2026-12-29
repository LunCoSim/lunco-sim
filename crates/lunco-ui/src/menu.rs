//! `<menu>`: a button that opens a popup of commands for Twin-authored
//! surfaces.
//!
//! ```html
//! <menu tag:ui_label="Add" tag:ui_source="parts" tag:ui_action="part.add"/>
//! ```
//!
//! Source rows carry `key` and `label`; a row whose `disabled` is `true` is
//! shown but cannot be chosen. A row with `opens` shows the rows whose `list`
//! is that name instead, below a row that leads back. A row may also have
//!
//! * `hint`: text for when the pointer or the keyboard rests on it;
//! * `shortcut`: the keys that do the same;
//! * `mark`: `check`, `checked`, `radio` or `chosen`;
//! * `stays`: `true` keeps the menu open after a choice;
//! * `kind`: `note` for text that cannot be chosen, `separator` for a line;
//! * `anchor`: the landmark it is while it shows, as in `tag:ui_anchor`.
//!
//! An open menu shows the changes of its rows. Choosing an item emits
//! `ui_action` with the menu's tags, the item's `key` and its fields as `choice`, or
//! runs `ui_command` with them, and stores nothing.
//! The keyboard opens the menu with Enter, Space or an arrow, moves with Up,
//! Down, Home and End, goes into a list with Right and back with Left, chooses
//! with Enter or Space and closes with Escape.
//!
//! Menus with the same `tag:ui_menu_group` are a menu bar: while one is open, the
//! pointer opens another by resting on it, and Left and Right go to the next.
//! With `tag:ui_rows="on_open"` the engine builds the rows only when the menu is
//! about to open: it answers [`MenuOpening`] with [`ShowMenu`].
//!
//! Classes: `menu`, `menu-label`, `menu-popup`, `menu-item`, `menu-item-label`,
//! `menu-shortcut`, `menu-opens`, `menu-mark`, `menu-mark-on`, `menu-note`,
//! `menu-separator`, `focused` on the item the keyboard is on, and `disabled`.

use super::controls::*;
use super::popup::PopupHost;
use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::ecs::system::SystemParam;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::tab_navigation::{NavAction, TabIndex};
use bevy::input_focus::{FocusCause, FocusedInput, InputFocus};
use bevy::ui::InteractionDisabled;
use bevy_ui_widgets::{Activate, MenuAction, MenuButton, MenuEvent, MenuFocusState, MenuPopup};

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlMenu;

/// The label node of a drawn menu.
#[derive(Component)]
struct MenuShown(Entity);

/// What a row of a popup list is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MenuRowKind {
    #[default]
    Choice,
    Note,
    Separator,
}

/// What a row shows before its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MenuMark {
    /// One of several, instead of on or off.
    radio: bool,
    on: bool,
}

/// One row of a popup list.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct MenuRow {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) enabled: bool,
    /// The list this row leads to.
    pub(super) opens: Option<String>,
    pub(super) kind: MenuRowKind,
    pub(super) hint: String,
    pub(super) shortcut: String,
    pub(super) mark: Option<MenuMark>,
    pub(super) stays: bool,
    pub(super) anchor: String,
}

impl MenuRow {
    fn is_choice(&self) -> bool {
        self.kind == MenuRowKind::Choice
    }

    fn classes(&self) -> &'static str {
        match (self.kind, self.enabled) {
            (MenuRowKind::Separator, _) => "menu-separator",
            (MenuRowKind::Note, _) => "menu-item menu-note",
            (MenuRowKind::Choice, true) => "menu-item",
            (MenuRowKind::Choice, false) => "menu-item disabled",
        }
    }
}

/// The lists the user went through in an open menu.
#[derive(Component, Default)]
struct MenuPath {
    lists: Vec<String>,
    /// The list the user came back from. The row that leads there gets the focus.
    left: Option<String>,
    /// The popup still shows another list.
    changed: bool,
}

/// A row that a popup shows, and the menu it belongs to.
#[derive(Component)]
struct ShownRow {
    menu: Entity,
    row: MenuRow,
    /// The row that leads back to the list before.
    back: bool,
}

/// A menu with `tag:ui_rows="on_open"` is about to open. The owner of its rows
/// publishes them and triggers [`ShowMenu`].
#[derive(Event, Clone, Debug)]
pub struct MenuOpening {
    pub menu: Entity,
    /// The namespace of its surface.
    pub namespace: String,
    /// The menu's own `ui_list`.
    pub list: String,
}

/// Open the menu whose rows are published now.
#[derive(Event, Clone, Copy, Debug)]
pub struct ShowMenu(pub Entity);

/// The menus that are open now, for an owner that keeps their rows current.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenMenus(pub Vec<OpenMenu>);

/// One open menu: the namespace of its surface and its own `ui_list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenMenu {
    pub namespace: String,
    pub list: String,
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
            (refresh_rows, change_lists, list_open_menus).chain(),
            drive_context_menu,
        ),
    )
    .init_resource::<ContextMenu>()
    .init_resource::<OpenMenus>()
    .add_observer(request_context_menu)
    .add_observer(show_menu)
    .add_observer(open_hovered_menu)
    .add_observer(steer_menu);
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
            let kind = match field("kind").as_deref() {
                Some("note") => MenuRowKind::Note,
                Some("separator") => MenuRowKind::Separator,
                _ => MenuRowKind::Choice,
            };
            let mark = |radio, on| Some(MenuMark { radio, on });
            Some(MenuRow {
                key: field("key")?,
                label: field("label")?,
                enabled: kind == MenuRowKind::Choice
                    && field("disabled").as_deref() != Some("true"),
                opens: field("opens").filter(|list| !list.is_empty()),
                kind,
                hint: field("hint").unwrap_or_default(),
                shortcut: field("shortcut").unwrap_or_default(),
                mark: match field("mark").as_deref() {
                    Some("check") => mark(false, false),
                    Some("checked") => mark(false, true),
                    Some("radio") => mark(true, false),
                    Some("chosen") => mark(true, true),
                    _ => None,
                },
                stays: field("stays").as_deref() == Some("true"),
                anchor: field("anchor").unwrap_or_default(),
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

/// Reads the rows of a menu.
#[derive(SystemParam)]
pub(super) struct MenuRows<'w, 's> {
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface)>,
    parents: Query<'w, 's, &'static ChildOf>,
    sources: SurfaceRows<'w>,
}

impl MenuRows<'_, '_> {
    fn of(&self, menu: Entity, tags: &Tags, list: Option<&str>) -> Vec<MenuRow> {
        popup_rows(menu, tags, list, &self.roots, &self.parents, &self.sources)
    }

    fn namespace(&self, menu: Entity) -> Option<&str> {
        let root = runtime_ui_surface_ancestor(menu, &self.roots, &self.parents)?;
        self.roots
            .get(root)
            .ok()
            .map(|(_, surface)| surface.namespace.as_str())
    }
}

fn own_list(tags: &Tags) -> String {
    tags.tags().get("ui_list").cloned().unwrap_or_default()
}

/// Open and close the menu as its button, popup and items ask.
pub(super) fn drive_menu(
    mut event: On<MenuEvent>,
    mut commands: Commands,
    menus: Query<&Tags, With<RuntimeUiHtmlMenu>>,
    mut host: PopupHost,
    rows: MenuRows,
) {
    let menu = event.source;
    let Ok(tags) = menus.get(menu) else {
        return;
    };
    event.propagate(false);
    let Some(popup) = host.drive(menu, event.action, "menu-popup") else {
        return;
    };
    if tags.tags().get("ui_rows").map(String::as_str) == Some("on_open") {
        if let Some(namespace) = rows.namespace(menu) {
            commands.trigger(MenuOpening {
                menu,
                namespace: namespace.to_owned(),
                list: own_list(tags),
            });
        }
        return;
    }
    let popup = commands.spawn(popup).id();
    commands.entity(menu).insert(MenuPath::default());
    fill_popup(
        &mut commands,
        popup,
        menu,
        &[],
        None,
        rows.of(menu, tags, None),
    );
}

fn show_menu(
    event: On<ShowMenu>,
    mut commands: Commands,
    menus: Query<&Tags, With<RuntimeUiHtmlMenu>>,
    mut host: PopupHost,
    rows: MenuRows,
) {
    let menu = event.0;
    let Ok(tags) = menus.get(menu) else {
        return;
    };
    let open = MenuAction::Open(NavAction::First);
    let Some(popup) = host.drive(menu, open, "menu-popup") else {
        return;
    };
    let popup = commands.spawn(popup).id();
    commands.entity(menu).insert(MenuPath::default());
    fill_popup(
        &mut commands,
        popup,
        menu,
        &[],
        None,
        rows.of(menu, tags, None),
    );
}

/// Put the rows of the last of `lists` in a popup. Returns the row that leads to
/// the list `left`.
fn fill_popup(
    commands: &mut Commands,
    popup: Entity,
    menu: Entity,
    lists: &[String],
    left: Option<&str>,
    rows: Vec<MenuRow>,
) -> Option<Entity> {
    let back = (!lists.is_empty()).then(|| MenuRow {
        label: "Back".to_owned(),
        enabled: true,
        stays: true,
        ..default()
    });
    // A popup without anything to focus would close at once.
    let mut leads_back = None;
    let mut focusable = back.is_some() || rows.iter().any(MenuRow::is_choice);
    let rows = back
        .into_iter()
        .map(|row| (row, true))
        .chain(rows.into_iter().map(|row| (row, false)));
    for (row, back) in rows {
        if row.kind == MenuRowKind::Separator {
            commands.spawn((
                Node {
                    height: px(1),
                    flex_shrink: 0.0,
                    margin: UiRect::vertical(px(4)),
                    ..default()
                },
                ClassList::new(row.classes()),
                Pickable::IGNORE,
                ChildOf(popup),
            ));
            continue;
        }
        let mut item = spawn_item(commands, popup, &row, row.classes(), "menu-item-label");
        if !row.is_choice() && focusable {
            item.remove::<TabIndex>();
        }
        focusable = true;
        if left.is_some() && row.opens.as_deref() == left {
            leads_back = Some(item.id());
        }
        item.insert(ShownRow { menu, row, back })
            .observe(choose_row)
            .observe(stay_open);
    }
    leads_back
}

fn choose_row(
    event: On<Activate>,
    rows: Query<&ShownRow>,
    mut paths: Query<&mut MenuPath>,
    mut writer: FieldWriter,
) {
    let Ok(shown) = rows.get(event.entity) else {
        return;
    };
    if shown.back || shown.row.opens.is_some() {
        go_to_list(shown, &mut paths);
    } else {
        writer.report_chosen(shown.menu, &shown.row.key);
    }
}

/// Show the list a row leads to, or the one before.
fn go_to_list(shown: &ShownRow, paths: &mut Query<&mut MenuPath>) {
    let Ok(mut path) = paths.get_mut(shown.menu) else {
        return;
    };
    if shown.back {
        path.left = path.lists.pop();
    } else if let Some(list) = &shown.row.opens {
        path.left = None;
        path.lists.push(list.clone());
    }
    path.changed = true;
}

/// An item closes its menu when it is chosen, except where the menu goes on.
fn stay_open(mut event: On<MenuEvent>, rows: Query<&ShownRow>) {
    let stays = rows
        .get(event.source)
        .is_ok_and(|shown| shown.row.stays || shown.row.opens.is_some());
    if stays {
        event.propagate(false);
    }
}

/// Replace the rows of a popup after the user went to another list.
fn change_lists(
    mut commands: Commands,
    mut menus: Query<(Entity, &Tags, &mut MenuPath, &Children), Changed<MenuPath>>,
    mut popups: Query<(&mut MenuFocusState, &mut ScrollPosition), With<MenuPopup>>,
    mut focus: ResMut<InputFocus>,
    rows: MenuRows,
) {
    for (menu, tags, mut path, children) in &mut menus {
        if !path.changed {
            continue;
        }
        path.changed = false;
        for popup in children.iter() {
            let Ok((mut state, mut scroll)) = popups.get_mut(popup) else {
                continue;
            };
            if *state == MenuFocusState::Closed {
                continue;
            }
            *scroll = ScrollPosition::default();
            commands.entity(popup).despawn_related::<Children>();
            let list = path.lists.last().map(String::as_str);
            let shown = rows.of(menu, tags, list);
            let left = path.left.take();
            let row = fill_popup(
                &mut commands,
                popup,
                menu,
                &path.lists,
                left.as_deref(),
                shown,
            );
            // The popup stays open while the focus is inside it.
            focus.set(row.unwrap_or(popup), FocusCause::Navigated);
            *state = match row {
                Some(_) => MenuFocusState::Open,
                None => MenuFocusState::Opening(NavAction::First),
            };
        }
    }
}

/// Show what changed in the rows of an open menu. A menu whose rows come and go
/// shows them when it opens again.
fn refresh_rows(
    mut commands: Commands,
    mut items: Query<(Entity, &mut ShownRow)>,
    menus: Query<(&Tags, &MenuPath)>,
    rows: MenuRows,
) {
    if items.is_empty() || !rows.sources.is_changed() {
        return;
    }
    let mut current: Option<(Entity, Vec<MenuRow>)> = None;
    for (item, mut shown) in &mut items {
        if shown.back {
            continue;
        }
        if current.as_ref().is_none_or(|(menu, _)| *menu != shown.menu) {
            let Ok((tags, path)) = menus.get(shown.menu) else {
                continue;
            };
            let list = path.lists.last().map(String::as_str);
            current = Some((shown.menu, rows.of(shown.menu, tags, list)));
        }
        let row = current
            .iter()
            .flat_map(|(_, rows)| rows)
            .find(|row| row.key == shown.row.key);
        if let Some(row) = row
            && *row != shown.row
        {
            commands.entity(item).despawn_related::<Children>();
            describe_item(
                &mut commands.entity(item),
                row,
                row.classes(),
                "menu-item-label",
            );
            shown.row = row.clone();
        }
    }
}

fn list_open_menus(
    popups: Query<(&ChildOf, &MenuFocusState), With<MenuPopup>>,
    menus: Query<&Tags, With<RuntimeUiHtmlMenu>>,
    rows: MenuRows,
    mut open: ResMut<OpenMenus>,
) {
    if popups.is_empty() && open.0.is_empty() {
        return;
    }
    let now = popups.iter().filter_map(|(owner, state)| {
        let menu = owner.parent();
        let tags = menus.get(menu).ok()?;
        (*state != MenuFocusState::Closed).then_some(())?;
        Some(OpenMenu {
            namespace: rows.namespace(menu)?.to_owned(),
            list: own_list(tags),
        })
    });
    open.set_if_neq(OpenMenus(now.collect()));
}

/// The menus of a bar, from left to right.
#[derive(SystemParam)]
struct MenuBars<'w, 's> {
    menus: Query<
        'w,
        's,
        (
            Entity,
            &'static Tags,
            &'static UiGlobalTransform,
            &'static InheritedVisibility,
        ),
        With<RuntimeUiHtmlMenu>,
    >,
    popups: Query<'w, 's, (&'static ChildOf, &'static MenuFocusState), With<MenuPopup>>,
}

impl MenuBars<'_, '_> {
    /// The menus of the bar that `menu` is part of.
    fn of(&self, menu: Entity) -> Vec<Entity> {
        let group = |tags: &Tags| tags.tags().get("ui_menu_group").cloned();
        let Some(bar) = self
            .menus
            .get(menu)
            .ok()
            .and_then(|(_, tags, ..)| group(tags))
        else {
            return Vec::new();
        };
        let mut menus: Vec<_> = self
            .menus
            .iter()
            .filter(|(_, tags, _, visible)| visible.get() && group(tags).as_ref() == Some(&bar))
            .map(|(entity, _, transform, _)| (transform.translation.x, entity))
            .collect();
        menus.sort_by(|(left, _), (right, _)| left.total_cmp(right));
        menus.into_iter().map(|(_, entity)| entity).collect()
    }

    fn is_open(&self, menu: Entity) -> bool {
        self.popups
            .iter()
            .any(|(owner, state)| owner.parent() == menu && *state != MenuFocusState::Closed)
    }
}

/// While a menu of a bar is open, the pointer opens another by resting on it.
fn open_hovered_menu(over: On<PointerOver>, bars: MenuBars, mut commands: Commands) {
    let menu = over.entity;
    if bars.menus.contains(menu)
        && bars
            .of(menu)
            .into_iter()
            .any(|other| other != menu && bars.is_open(other))
    {
        commands.trigger(MenuEvent {
            source: menu,
            action: MenuAction::Open(NavAction::First),
        });
    }
}

/// Right goes into the list of a row and Left leads back. On a row that leads
/// nowhere they go to the next menu of the bar.
fn steer_menu(
    mut event: On<FocusedInput<KeyboardInput>>,
    rows: Query<&ShownRow>,
    mut paths: Query<&mut MenuPath>,
    bars: MenuBars,
    mut commands: Commands,
) {
    let Ok(shown) = rows.get(event.focused_entity) else {
        return;
    };
    if event.input.state != bevy::input::ButtonState::Pressed {
        return;
    }
    let step = match event.input.key_code {
        KeyCode::ArrowRight => 1,
        KeyCode::ArrowLeft => -1,
        _ => return,
    };
    event.propagate(false);
    let inside = paths
        .get(shown.menu)
        .is_ok_and(|path| !path.lists.is_empty());
    if step > 0 && shown.row.enabled && shown.row.opens.is_some() {
        go_to_list(shown, &mut paths);
    } else if step < 0 && inside {
        if let Ok(mut path) = paths.get_mut(shown.menu) {
            path.left = path.lists.pop();
            path.changed = true;
        }
    } else {
        let bar = bars.of(shown.menu);
        let Some(at) = bar.iter().position(|menu| *menu == shown.menu) else {
            return;
        };
        let next = (at as isize + step).rem_euclid(bar.len() as isize) as usize;
        if bar[next] != shown.menu {
            commands.trigger(MenuEvent {
                source: bar[next],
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
            ..default()
        });
    }
    rows
}

/// Draw one row of a popup; a disabled one cannot be chosen.
pub(super) fn spawn_item<'a>(
    commands: &'a mut Commands,
    popup: Entity,
    row: &MenuRow,
    classes: &str,
    label_class: &str,
) -> EntityCommands<'a> {
    let mut item = commands.spawn((
        Node {
            align_items: AlignItems::Center,
            column_gap: px(8),
            flex_shrink: 0.0,
            padding: UiRect::axes(px(12), px(6)),
            ..default()
        },
        Pickable::default(),
        bevy_ui_widgets::MenuItem,
        TabIndex(0),
        ChildOf(popup),
    ));
    describe_item(&mut item, row, classes, label_class);
    item
}

/// Give a popup item the content and the state of its row.
fn describe_item(item: &mut EntityCommands, row: &MenuRow, classes: &str, label_class: &str) {
    let mut node = accesskit::Node::new(accesskit::Role::MenuItem);
    node.set_label(row.label.clone());
    if let Some(mark) = row.mark {
        node.set_toggled(mark.on.into());
    }
    item.insert((
        ClassList::new(classes),
        MenuRowClasses(classes.to_owned()),
        AccessibilityNode(node),
        RuntimeUiControl {
            kind: ControlKind::MenuItem,
            label: row.label.clone(),
            text: row.label.clone(),
        },
    ));
    if row.enabled {
        item.remove::<InteractionDisabled>();
    } else {
        item.insert(InteractionDisabled);
    }
    if row.hint.is_empty() {
        item.remove::<Tags>();
    } else {
        let mut tags = Tags::default();
        tags.insert("ui_tooltip".to_owned(), row.hint.clone());
        item.insert(tags);
    }
    if !row.anchor.is_empty() {
        item.insert(anchors::Anchor(row.anchor.clone()));
    }
    let text = |text: &str, class: &str| {
        (
            Node::default(),
            Text::new(text),
            TextLayout::no_wrap(),
            ClassList::new(class),
            Pickable::IGNORE,
        )
    };
    item.with_children(|item| {
        if let Some(mark) = row.mark {
            let radius = BorderRadius::all(if mark.radio { percent(50) } else { px(2) });
            let mut frame = item.spawn((
                Node {
                    width: px(14),
                    height: px(14),
                    padding: UiRect::all(px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: radius,
                    ..default()
                },
                ClassList::new("menu-mark"),
                Pickable::IGNORE,
            ));
            if mark.on {
                frame.with_child((
                    Node {
                        flex_grow: 1.0,
                        border_radius: radius,
                        ..default()
                    },
                    ClassList::new("menu-mark-on"),
                    Pickable::IGNORE,
                ));
            }
        }
        item.spawn(text(&row.label, label_class));
        for (value, class) in [
            (row.shortcut.as_str(), "menu-shortcut"),
            (if row.opens.is_some() { "›" } else { "" }, "menu-opens"),
        ] {
            if !value.is_empty() {
                item.spawn(Node {
                    flex_grow: 1.0,
                    justify_content: JustifyContent::FlexEnd,
                    padding: UiRect::left(px(16)),
                    ..default()
                })
                .insert(Pickable::IGNORE)
                .with_child(text(value, class));
            }
        }
    });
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

        let kinds = menu_rows(
            Some(&[
                row(&[("key", "a"), ("label", "Sky"), ("kind", "note")]),
                row(&[("key", "b"), ("label", ""), ("kind", "separator")]),
                row(&[
                    ("key", "c"),
                    ("label", "Grid"),
                    ("mark", "checked"),
                    ("stays", "true"),
                    ("opens", ""),
                ]),
            ]),
            None,
        );
        assert_eq!(kinds[0].kind, MenuRowKind::Note);
        assert!(!kinds[0].enabled, "a note cannot be chosen");
        assert_eq!(kinds[1].kind, MenuRowKind::Separator);
        assert!(kinds[2].enabled && kinds[2].stays && kinds[2].opens.is_none());
        assert!(kinds[2].mark.is_some_and(|mark| mark.on && !mark.radio));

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
