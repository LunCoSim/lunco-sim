//! A table whose rows form a tree.
//!
//! The manifest's table names, under `tree`, the data source of the selected
//! rows and optionally the one of the menu items. Rows are published in the
//! order they show, a branch before what it holds, and carry these fields next
//! to those of the columns:
//!
//! - `depth`: how many branches the row is inside.
//! - `open`: `true` or `false` for a branch. Only its owner knows what is in a
//!   closed branch, so it may load that when the branch opens.
//! - `hint`: a tooltip.
//! - `menu`: the `list` of the menu items the row has.
//! - `rename`: the text that editing the row's name starts with.
//! - `drag`: `true` when the row can be dragged.
//!
//! Everything the user does to a row emits the table's `row_action` with the
//! surface's namespace as `tree`, the row's key as `row`, and `act`:
//!
//! - `press`: a click or Space. `add` with Shift or Ctrl held.
//! - `open`: a double click or Enter.
//! - `toggle`: a click on the sign, or Left and Right.
//! - `menu`: an item of the row's menu, with its `key`. A right click, the menu
//!   key or Shift+F10 opens the menu.
//! - `rename`: a new name as `value`, after [`RenameRuntimeUiRow`] or F2.
//! - `drag`: the pointer began to drag the row.

use super::*;
use crate::menu::{RuntimeUiHtmlMenu, drive_menu};
use bevy::ecs::world::DeferredWorld;
use bevy::input_focus::tab_navigation::NavAction;
use bevy::picking::events::{PointerClick, PointerDragStart, PointerPress};
use bevy::ui::ComputedUiRenderTargetInfo;
use bevy_ui_widgets::{MenuAction, MenuEvent};

pub(super) const PRESS_CALLBACK: &str = "runtime_ui_tree_row";

/// How far each branch moves its rows to the right.
const INDENT: f32 = 14.0;
const SIGN_WIDTH: f32 = 14.0;

/// The application form of the input a row is renamed in.
const NAME_FORM: &str = "tree-row";
const NAME_FIELD: &str = "name";

/// Frames until the menu's anchor is laid out where the menu opens.
const MENU_DELAY: u8 = 2;

/// Edit the name of a tree's row in place, as F2 does. A row that is not shown
/// or cannot be renamed is refused.
#[lunco_core::Command(default, window)]
pub struct RenameRuntimeUiRow {
    /// Namespace of the surface that shows the tree.
    pub tree: String,
    /// The row's `key`.
    pub row: String,
}

/// A row of a tree. It acts on a click, so that a drag does not press it.
#[derive(Component)]
pub(crate) struct TreeRow;

/// The sign before a row's label opens and closes the row.
#[derive(Component)]
struct TreeSign(Entity);

#[derive(Default)]
pub(super) struct TreeState {
    pub(super) chosen: HashSet<String>,
    chosen_revision: Option<u64>,
    /// The row chosen last, until it was scrolled into view.
    pub(super) reveal: Option<String>,
    /// Where the menu opens, and the row it is about.
    menu: Option<Entity>,
    menu_row: String,
    menu_delay: u8,
    rename: Option<Rename>,
}

struct Rename {
    key: String,
    name: String,
    input: Option<Entity>,
    focused: bool,
    over: bool,
}

impl TreeState {
    pub(super) fn renaming(&self) -> Option<&str> {
        self.rename.as_ref().map(|rename| rename.key.as_str())
    }

    /// Take the selection its owner published last. Returns whether it is new.
    pub(super) fn read_chosen(&mut self, revision: u64, rows: Option<&[ExposureValue]>) -> bool {
        if self.chosen_revision == Some(revision) {
            return false;
        }
        self.chosen_revision = Some(revision);
        let keys: Vec<String> = rows
            .unwrap_or_default()
            .iter()
            .map(|row| field_text(row, "key"))
            .collect();
        self.reveal = keys.last().cloned();
        self.chosen = keys.into_iter().collect();
        true
    }
}

fn is_open(row: &ExposureValue) -> Option<bool> {
    match field_text(row, "open").as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn depth(row: &ExposureValue) -> usize {
    field_text(row, "depth").parse().unwrap_or(0)
}

fn indent(row: &ExposureValue) -> f32 {
    depth(row) as f32 * INDENT
}

pub(super) fn spawn_sign(commands: &mut Commands, row: Entity) -> Entity {
    commands
        .spawn((
            Node {
                width: px(SIGN_WIDTH),
                flex_shrink: 0.0,
                ..default()
            },
            Text::new(""),
            ClassList::new("table-sign"),
            Pickable::default(),
            TreeSign(row),
            ChildOf(row),
        ))
        .id()
}

/// Show in `sign` how deep the row is and whether it is open.
pub(super) fn draw_sign(
    commands: &mut Commands,
    sign: Entity,
    row: &ExposureValue,
    nodes: &mut Query<&mut Node>,
    texts: &mut Query<&mut Text>,
) {
    let shown = match is_open(row) {
        Some(true) => "-",
        Some(false) => "+",
        None => "",
    };
    let left = px(indent(row));
    match (nodes.get_mut(sign), texts.get_mut(sign)) {
        (Ok(mut node), Ok(mut text)) => {
            if node.margin.left != left {
                node.margin.left = left;
            }
            if text.0 != shown {
                text.0 = shown.to_owned();
            }
        }
        _ => {
            commands.entity(sign).try_insert((
                Node {
                    width: px(SIGN_WIDTH),
                    flex_shrink: 0.0,
                    margin: UiRect::left(left),
                    ..default()
                },
                Text::new(shown),
            ));
        }
    }
}

/// Emit what was done to a row.
fn act(world: &mut DeferredWorld, row: Entity, act: &str) {
    let act = ("act".to_owned(), HookValue::str(act));
    emit_authored_action(world, row, "action", vec![act]);
}

fn queue_act(commands: &mut Commands, row: Entity, name: &'static str) {
    commands.queue(move |world: &mut World| act(&mut world.into(), row, name));
}

/// The keys held during a press say what the press does.
fn press_row(In(row): In<Entity>, mut world: DeferredWorld) {
    use KeyCode::*;
    let held = |keys: [KeyCode; 4]| {
        world
            .get_resource::<ButtonInput<KeyCode>>()
            .is_some_and(|input| input.any_pressed(keys))
    };
    let name = if held([ShiftLeft, ShiftRight, ControlLeft, ControlRight]) {
        "add"
    } else if held([Enter, NumpadEnter, Enter, NumpadEnter]) {
        "open"
    } else {
        "press"
    };
    act(&mut world, row, name);
}

fn click_row(
    mut event: On<PointerClick>,
    rows: Query<&super::TableRow, With<TreeRow>>,
    signs: Query<&TreeSign>,
    mut tables: Query<(
        &mut TableParts,
        &ComputedNode,
        &UiGlobalTransform,
        &ComputedUiRenderTargetInfo,
    )>,
    mut anchors: Query<(&mut Node, &mut Tags), With<RuntimeUiHtmlMenu>>,
    sources: SurfaceRows,
    ui_scale: Res<UiScale>,
    mut commands: Commands,
) {
    if let Ok(TreeSign(row)) = signs.get(event.entity) {
        if event.button == PointerButton::Primary {
            event.propagate(false);
            queue_act(&mut commands, *row, "toggle");
        }
        return;
    }
    let Ok(row) = rows.get(event.entity) else {
        return;
    };
    event.propagate(false);
    match (event.button, event.count) {
        (PointerButton::Primary, 2) => queue_act(&mut commands, event.entity, "open"),
        (PointerButton::Primary, _) => {
            commands.trigger(accessibility::ActivateControl(event.entity));
        }
        (PointerButton::Secondary, _) => {
            let Ok((mut parts, node, transform, target)) = tables.get_mut(row.table) else {
                return;
            };
            let at = event.pointer.position * target.scale_factor() / ui_scale.0;
            let Some(at) = node.normalize_point(*transform, at) else {
                return;
            };
            let at = (at + 0.5) * node.size() * node.inverse_scale_factor();
            parts.open_menu(&row.key, at, &sources, &mut anchors);
        }
        _ => {}
    }
}

fn drag_row(
    mut event: On<PointerDragStart>,
    rows: Query<&super::TableRow, With<TreeRow>>,
    tables: Query<&TableParts>,
    sources: SurfaceRows,
    mut commands: Commands,
) {
    let Ok(row) = rows.get(event.entity) else {
        return;
    };
    let draggable = tables.get(row.table).is_ok_and(|parts| {
        parts
            .published(&row.key, &sources)
            .is_some_and(|row| field_text(row, "drag") == "true")
    });
    if draggable && event.button == PointerButton::Primary {
        event.propagate(false);
        queue_act(&mut commands, event.entity, "drag");
    }
}

fn tree_keys(
    mut event: On<FocusedInput<KeyboardInput>>,
    rows: Query<&super::TableRow, With<TreeRow>>,
    mut tables: Query<&mut TableParts>,
    mut anchors: Query<(&mut Node, &mut Tags), With<RuntimeUiHtmlMenu>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    sources: SurfaceRows,
    mut commands: Commands,
) {
    if event.input.state != ButtonState::Pressed {
        return;
    }
    let entity = event.focused_entity;
    let Ok(row) = rows.get(entity) else {
        return;
    };
    let Ok(mut parts) = tables.get_mut(row.table) else {
        return;
    };
    let Some(&place) = parts.places.get(&row.key) else {
        return;
    };
    let shift =
        keys.is_some_and(|keys| keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]));
    let open = parts.published(&row.key, &sources).and_then(is_open);
    match event.input.key_code {
        KeyCode::ArrowRight if open == Some(false) => queue_act(&mut commands, entity, "toggle"),
        KeyCode::ArrowLeft if open == Some(true) => queue_act(&mut commands, entity, "toggle"),
        KeyCode::ArrowRight if open == Some(true) => {
            parts.focus_next = parts.step(place, KeyCode::ArrowDown);
        }
        KeyCode::ArrowRight => {}
        KeyCode::ArrowLeft => parts.focus_next = parts.parent(place, &sources),
        KeyCode::F2 => {
            // A row without a name to edit has nothing to say about F2.
            let _ = parts.rename(&row.key, &sources);
        }
        key if key == KeyCode::ContextMenu || key == KeyCode::F10 && shift => {
            let top = (place + 1) as f32 * parts.row_height;
            let at = Vec2::new(SIGN_WIDTH, (top - parts.scrolled).max(0.0));
            parts.open_menu(&row.key, at, &sources, &mut anchors);
        }
        _ => return,
    }
    event.propagate(false);
}

impl TableParts {
    /// What was published for the row `key`.
    fn published<'a>(&self, key: &str, sources: &'a SurfaceRows) -> Option<&'a ExposureValue> {
        let place = *self.places.get(key)?;
        let table = self.built_for.as_ref()?;
        sources.get(&self.namespace, &table.source)?.get(place)
    }

    /// The branch that holds the row at `place`.
    fn parent(&self, place: usize, sources: &SurfaceRows) -> Option<usize> {
        let table = self.built_for.as_ref()?;
        let rows = sources.get(&self.namespace, &table.source)?;
        let inner = depth(rows.get(place)?);
        (0..place).rev().find(|at| depth(&rows[*at]) < inner)
    }

    fn rename(&mut self, key: &str, sources: &SurfaceRows) -> Result<(), String> {
        let row = self
            .published(key, sources)
            .ok_or_else(|| format!("`{}` shows no row `{key}`", self.namespace))?;
        let name = field_text(row, "rename");
        if name.is_empty() {
            return Err(format!("`{key}` cannot be renamed"));
        }
        if self.tree.renaming() != Some(key) {
            if let Some(rename) = &mut self.tree.rename {
                rename.over = true;
                return Err("another row is being renamed".to_owned());
            }
            self.tree.rename = Some(Rename {
                key: key.to_owned(),
                name,
                input: None,
                focused: false,
                over: false,
            });
            self.reveal_next = self.places.get(key).copied();
        }
        Ok(())
    }

    /// Open the menu of the row `key` at a point of the table.
    fn open_menu(
        &mut self,
        key: &str,
        at: Vec2,
        sources: &SurfaceRows,
        anchors: &mut Query<(&mut Node, &mut Tags), With<RuntimeUiHtmlMenu>>,
    ) {
        let list = self
            .published(key, sources)
            .map(|row| field_text(row, "menu"))
            .unwrap_or_default();
        let Some(table) = &self.built_for else {
            return;
        };
        let source = table.tree.as_ref().and_then(|tree| tree.menus.clone());
        let (Some(source), Some(action), Some(anchor)) =
            (source, table.row_action.clone(), self.tree.menu)
        else {
            return;
        };
        let Ok((mut node, mut tags)) = anchors.get_mut(anchor) else {
            return;
        };
        if list.is_empty() {
            return;
        }
        (node.left, node.top) = (px(at.x), px(at.y));
        *tags = Tags::default();
        for (name, value) in [
            ("ui_source", source),
            ("ui_list", list),
            ("ui_action", action),
            ("tree", self.namespace.clone()),
            ("table", table.id.clone()),
            ("row", key.to_owned()),
            ("act", "menu".to_owned()),
        ] {
            tags.insert(name.to_owned(), value);
        }
        self.tree.menu_row = key.to_owned();
        self.tree.menu_delay = MENU_DELAY;
    }
}

/// Give a tree the place its menu opens at.
pub(super) fn spawn_menu(commands: &mut Commands, table: Entity, state: &mut TreeState) {
    if state.menu.is_some() {
        return;
    }
    let menu = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: px(1.0),
                height: px(1.0),
                ..default()
            },
            RuntimeUiHtmlMenu,
            Tags::default(),
            ZIndex(3),
            Pickable::IGNORE,
            ChildOf(table),
        ))
        .observe(drive_menu)
        .id();
    state.menu = Some(menu);
}

/// Open the menu that was asked for, and give the focus back to its row.
fn open_menus(mut tables: Query<&mut TableParts>, focus: Res<InputFocus>, mut commands: Commands) {
    for mut parts in &mut tables {
        let Some(menu) = parts.tree.menu else {
            continue;
        };
        if parts.tree.menu_delay > 0 {
            parts.tree.menu_delay -= 1;
            if parts.tree.menu_delay == 0 {
                commands.trigger(MenuEvent {
                    source: menu,
                    action: MenuAction::Open(NavAction::First),
                });
            }
        } else if focus.is_changed() && focus.get() == Some(menu) {
            parts.focus_next = parts.places.get(&parts.tree.menu_row).copied();
        }
    }
}

/// Keep the input of the row that is being renamed over its name.
fn draw_rename(
    mut tables: Query<&mut TableParts>,
    inputs: Query<(), With<RuntimeUiTextInput>>,
    sources: SurfaceRows,
    mut nodes: Query<&mut Node>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    for mut parts in &mut tables {
        let Some(key) = parts.tree.renaming().map(str::to_owned) else {
            continue;
        };
        let place = parts.places.get(&key).copied();
        let left = parts
            .published(&key, &sources)
            .map(|row| indent(row) + SIGN_WIDTH);
        let (body, height) = (parts.body, parts.row_height);
        let parts = &mut *parts;
        let Some(rename) = &mut parts.tree.rename else {
            continue;
        };
        let (Some(place), Some(left), false) = (place, left, rename.over) else {
            if let Some(input) = rename.input {
                commands.entity(input).try_despawn();
            }
            parts.tree.rename = None;
            continue;
        };
        if height <= 0.0 {
            continue;
        }
        let top = px(place as f32 * height);
        let Some(input) = rename.input else {
            let Some(table) = &parts.built_for else {
                continue;
            };
            let mut tags = Tags::default();
            for (name, value) in [
                ("ui_form", NAME_FORM.to_owned()),
                ("ui_field", NAME_FIELD.to_owned()),
                ("ui_input", "text".to_owned()),
                ("ui_action", table.row_action.clone().unwrap_or_default()),
                ("aria_label", "New name".to_owned()),
                ("class", "form-input table-rename".to_owned()),
                ("tree", parts.namespace.clone()),
                ("table", table.id.clone()),
                ("row", key.clone()),
                ("act", "rename".to_owned()),
            ] {
                tags.insert(name.to_owned(), value);
            }
            let name = rename.name.clone();
            let input = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left),
                        right: px(0.0),
                        top,
                        ..default()
                    },
                    ZIndex(2),
                    tags,
                    ChildOf(body),
                ))
                .id();
            commands.queue(move |world: &mut World| {
                world
                    .resource_mut::<RuntimeUiForms>()
                    .publish_application(NAME_FORM, [(NAME_FIELD, name)]);
            });
            rename.input = Some(input);
            continue;
        };
        if let Ok(mut node) = nodes.get_mut(input)
            && node.top != top
        {
            node.top = top;
        }
        if !rename.focused && inputs.contains(input) {
            rename.focused = true;
            focus.set(input, bevy::input_focus::FocusCause::Navigated);
        }
    }
}

/// Enter takes the name and Escape leaves it; the focus goes back to the row.
fn leave_rename(event: On<FocusedInput<KeyboardInput>>, mut tables: Query<&mut TableParts>) {
    use KeyCode::*;
    if event.input.state != ButtonState::Pressed
        || !matches!(event.input.key_code, Enter | NumpadEnter | Escape)
    {
        return;
    }
    for mut parts in &mut tables {
        let renamed = parts
            .tree
            .rename
            .as_ref()
            .is_some_and(|rename| rename.input == Some(event.focused_entity));
        if renamed && let Some(key) = parts.tree.renaming() {
            parts.focus_next = parts.places.get(key).copied();
        }
    }
}

/// The input reports its text when it loses the keyboard.
fn end_rename(event: On<bevy::input_focus::FocusLost>, mut tables: Query<&mut TableParts>) {
    for mut parts in &mut tables {
        if let Some(rename) = &mut parts.tree.rename
            && rename.input == Some(event.entity)
        {
            rename.over = true;
        }
    }
}

#[lunco_core::on_command(RenameRuntimeUiRow)]
fn on_rename_runtime_ui_row(
    trigger: On<RenameRuntimeUiRow>,
    mut tables: Query<&mut TableParts>,
    sources: SurfaceRows,
) -> Result<Ack, String> {
    let RenameRuntimeUiRow { tree, row } = trigger.event();
    let mut parts = tables
        .iter_mut()
        .find(|parts| {
            parts.namespace == *tree
                && parts
                    .built_for
                    .as_ref()
                    .is_some_and(|table| table.tree.is_some())
        })
        .ok_or_else(|| format!("no tree `{tree}` is shown"))?;
    parts.rename(row, &sources)?;
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(on_rename_runtime_ui_row);

/// Keep the pointer's press on a row from reaching what lies under the tree.
fn hold_press(mut event: On<PointerPress>, rows: Query<(), With<TreeRow>>) {
    if rows.contains(event.entity) {
        event.propagate(false);
    }
}

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    let press = app.world_mut().register_system(press_row);
    app.world_mut()
        .resource_mut::<FunctionBindings>()
        .register(PRESS_CALLBACK, press);
    app.add_observer(click_row)
        .add_observer(drag_row)
        .add_observer(tree_keys)
        .add_observer(leave_rename)
        .add_observer(end_rename)
        .add_observer(hold_press)
        .add_systems(
            Update,
            (
                draw_rename
                    .after(mount_rows)
                    .before(bevy_hui::HuiSystems::Style),
                open_menus.before(mount_rows),
            ),
        );
}
