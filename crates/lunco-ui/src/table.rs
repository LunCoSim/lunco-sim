//! `<table>` for runtime UI surfaces: the rows of one published data source
//! under a header, in a scrolling body.
//!
//! ```html
//! <table id="crop-table" tag:ui_table="crops" tag:class="crop-table" />
//! ```
//!
//! The surface's manifest declares the table `crops`: the data source it
//! reads (one of the surface's `data_sources`), its columns (row field,
//! header text, optional width in `px`, `rem` or `%`, and alignment), the text
//! shown while the source has no rows, and an optional `row_action`. The Twin
//! publishes rows with `SetRuntimeUiDataSource`; a publication over the data
//! source limits is rejected and raises a `data-rejected` diagnostic, and the
//! rows already shown stay. An engine producer publishes them as an array
//! property of the surface's namespace.
//!
//! A log sets `follow_end`, so new rows stay in view until the user scrolls
//! away from the last one, and gives its last column the width `fit`, so long
//! texts are read by scrolling sideways instead of being cut. `row_class` names
//! a row field whose value `v` adds the class `table-row-v`.
//!
//! Only the rows in view, a few on either side and the focused row exist as
//! nodes; scrolling moves nodes to the rows that come into view. Every row
//! therefore has the height of one line in the stylesheet's `table-row` and
//! `table-cell`, and cuts a text that is wider than its cell.
//!
//! A table with thousands of rows whose values keep changing names a second
//! data source as `live`. The owner publishes the rows once, and to `live`
//! only the fields that changed of the rows [`RuntimeUiTableViews`] lists as
//! mounted, each under its row's `key`. A field given there replaces the
//! row's own.
//!
//! Focus and selection belong to a row's key, so they stay with it through
//! scrolling and republication until the row is gone. Every row is a control:
//! it takes focus from Tab, the pointer and the View → HUD controls menu; Up,
//! Down, Page Up, Page Down, Home and End move between rows and scroll the
//! focused row into view; Enter, Space or a press selects the row and emits
//! `row_action` with the row's `key` and the table id.
//!
//! A text input of the same surface with `tag:ui_table_keys="crops"` drives the
//! table while it is being typed in: every publication selects the first row, Up,
//! Down, Page Up and Page Down move the selection, and Enter activates the
//! selected row. Classes for the
//! stylesheet: `table-header`, `table-heading`, `table-body`, `table-row` (with
//! `table-row-odd` on every second row and `table-row-selected` on the selected
//! one), `table-cell` and `table-empty`. The stylesheet lays out the table
//! itself, normally `flex-direction: column` with a size, so the body fills the
//! space below the header and scrolls.

mod tree;

use super::*;
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::{FocusedInput, InputFocus, InputFocusVisible};

pub use tree::RenameRuntimeUiRow;
pub(crate) use tree::TreeRow;

const MAX_COLUMNS: usize = 12;

/// Tag of a text input that names the table its keys move through.
const DRIVES: &str = "ui_table_keys";

/// Rows kept mounted above and below the ones in view.
const ROW_MARGIN: usize = 4;

#[derive(Component)]
struct TableElement;

/// The nodes a table owns once attached, and what they show.
#[derive(Component)]
struct TableParts {
    /// The header's cells, which follow the body sideways.
    header_cells: Entity,
    body: Entity,
    /// As tall as all rows together; the mounted rows are placed in it.
    list: Entity,
    /// A hidden row whose laid out height is the height of every row.
    ruler: Entity,
    empty: Entity,
    /// The definition the header was built for.
    built_for: Option<RuntimeUiTableDefinition>,
    /// Namespace and key field of the data source.
    namespace: String,
    key_field: String,
    /// The publication the keys below come from.
    revision: Option<u64>,
    /// Row keys in shown order, and the place of each.
    order: Vec<String>,
    places: HashMap<String, usize>,
    /// The mounted rows by place.
    rows: Vec<MountedRow>,
    row_height: f32,
    /// Whole rows that fit in the body.
    page: usize,
    selected: Option<String>,
    /// The scroll offset that shows the last row.
    end: f32,
    /// Width of the widest row mounted since the table was last empty.
    fit_width: f32,
    /// The place the keyboard moves focus to.
    focus_next: Option<usize>,
    /// A text input moves the selection.
    driven: bool,
    /// The place to scroll into view without taking the focus.
    reveal_next: Option<usize>,
    /// How far the body is scrolled down.
    scrolled: f32,
    /// What only a tree has.
    tree: tree::TreeState,
    /// The publication of `live` the places below come from.
    live_revision: Option<u64>,
    /// The place in `live` of each row it has values for, by key.
    live: HashMap<String, usize>,
    /// The mounted rows no longer show the state above.
    stale: bool,
}

/// The keys of the rows each table has mounted, for an owner that publishes
/// `live` values.
#[derive(Resource, Default)]
pub struct RuntimeUiTableViews(HashMap<(String, String), Vec<String>>);

impl RuntimeUiTableViews {
    /// The rows the table `table` of the surface with `namespace` has mounted.
    pub fn keys(&self, namespace: &str, table: &str) -> &[String] {
        self.0
            .get(&(namespace.to_owned(), table.to_owned()))
            .map_or(&[], Vec::as_slice)
    }
}

/// A table that is gone has no rows in view.
fn forget_table_view(
    removed: On<Remove<TableParts>>,
    tables: Query<&TableParts>,
    mut views: ResMut<RuntimeUiTableViews>,
) {
    if let Ok(parts) = tables.get(removed.entity)
        && let Some(table) = &parts.built_for
    {
        views.0.remove(&(parts.namespace.clone(), table.id.clone()));
    }
}

struct MountedRow {
    entity: Entity,
    /// The sign of a tree's row.
    sign: Option<Entity>,
    hint: String,
    cells: Vec<Entity>,
    place: usize,
    key: String,
    classes: String,
}

/// A row of a table and the table it belongs to.
#[derive(Component)]
struct TableRow {
    table: Entity,
    key: String,
}

/// List the tables of mounted surfaces with what each one shows. `surface`
/// limits the list to one surface id; empty lists every table.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiTables {
    pub surface: String,
}

/// The column width that never cuts a text.
const FIT: &str = "fit";

fn fits(table: &RuntimeUiTableDefinition) -> bool {
    table
        .columns
        .last()
        .is_some_and(|column| column.width.as_deref() == Some(FIT))
}

/// Parse a column width: `px`, `rem` or `%`.
fn parse_width(value: &str) -> Option<Val> {
    let value = value.trim();
    let (number, unit): (&str, fn(f32) -> Val) = if let Some(number) = value.strip_suffix("rem") {
        (number, Val::Rem)
    } else if let Some(number) = value.strip_suffix("px") {
        (number, Val::Px)
    } else if let Some(number) = value.strip_suffix('%') {
        (number, Val::Percent)
    } else {
        return None;
    };
    let number: f32 = number.trim().parse().ok()?;
    (number.is_finite() && number > 0.0).then(|| unit(number))
}

fn justify(align: Option<&str>) -> JustifyContent {
    match align {
        Some("center") => JustifyContent::Center,
        Some("end") => JustifyContent::End,
        _ => JustifyContent::Start,
    }
}

/// Validate a surface's table declarations against its data sources.
pub(super) fn validate_tables(surface: &RuntimeUiSurfaceDefinition) -> Result<(), String> {
    let mut ids = HashSet::new();
    for table in &surface.tables {
        let at = format!("table `{}` on `{}`", table.id, surface.id);
        if table.id.trim().is_empty() || !ids.insert(table.id.as_str()) {
            return Err(format!("{at}: a table needs a unique, non-empty id"));
        }
        if !surface
            .data_sources
            .iter()
            .any(|source| source.source == table.source)
        {
            return Err(format!(
                "{at}: `{}` is not one of the surface's data_sources",
                table.source
            ));
        }
        if table.columns.is_empty() || table.columns.len() > MAX_COLUMNS {
            return Err(format!("{at}: a table has 1 to {MAX_COLUMNS} columns"));
        }
        let mut fields = HashSet::new();
        for (place, column) in table.columns.iter().enumerate() {
            if column.field.trim().is_empty() || !fields.insert(column.field.as_str()) {
                return Err(format!(
                    "{at}: every column needs a unique, non-empty field"
                ));
            }
            if let Some(width) = &column.width
                && parse_width(width).is_none()
                && !(width == FIT && place + 1 == table.columns.len())
            {
                return Err(format!(
                    "{at}: column `{}` width `{width}` must be a positive px, rem or % length, or `fit` for the last column",
                    column.field
                ));
            }
            if let Some(align) = &column.align
                && !["start", "center", "end"].contains(&align.as_str())
            {
                return Err(format!(
                    "{at}: column `{}` align `{align}` must be start, center or end",
                    column.field
                ));
            }
        }
        if table.empty.trim().is_empty() {
            return Err(format!(
                "{at}: `empty` is the text shown while there are no rows"
            ));
        }
        if table
            .row_class
            .as_ref()
            .is_some_and(|field| field.trim().is_empty())
        {
            return Err(format!("{at}: `row_class` must name a row field"));
        }
        if table
            .row_action
            .as_ref()
            .is_some_and(|action| action.trim().is_empty())
        {
            return Err(format!("{at}: `row_action` must not be empty"));
        }
        if table.tree.is_some() && table.row_action.is_none() {
            return Err(format!("{at}: a tree needs a `row_action`"));
        }
        let tree = table.tree.iter();
        let named = tree
            .flat_map(|tree| std::iter::once(&tree.selected).chain(&tree.menus))
            .chain(&table.live);
        for name in named {
            if !surface
                .data_sources
                .iter()
                .any(|source| source.source == *name)
            {
                return Err(format!(
                    "{at}: `{name}` is not one of the surface's data_sources"
                ));
            }
        }
    }
    Ok(())
}

fn tables_of(
    manifest: Option<&RuntimeUiManifest>,
) -> impl Iterator<Item = (&RuntimeUiSurfaceDefinition, &RuntimeUiTableDefinition)> {
    manifest
        .into_iter()
        .flat_map(|manifest| &manifest.surfaces)
        .flat_map(|surface| surface.tables.iter().map(move |table| (surface, table)))
}

fn cell_node(column: &RuntimeUiTableColumn) -> Node {
    if column.width.as_deref() == Some(FIT) {
        return Node {
            flex_grow: 1.0,
            flex_shrink: 0.0,
            ..default()
        };
    }
    match column.width.as_deref().and_then(parse_width) {
        Some(width) => Node {
            width,
            min_width: Val::Px(0.0),
            flex_shrink: 0.0,
            ..default()
        },
        None => Node {
            flex_grow: 1.0,
            flex_basis: Val::Px(0.0),
            min_width: Val::Px(0.0),
            ..default()
        },
    }
}

/// Spawn one cell and return its text. A row is one line high: the text stays
/// on one line, and the cell around it cuts what does not fit, because a node
/// clips its children and not its own text.
fn spawn_cell(
    commands: &mut Commands,
    row: Entity,
    column: &RuntimeUiTableColumn,
    text: &str,
    class: &str,
) -> Entity {
    let cell = commands
        .spawn((
            Node {
                overflow: Overflow::clip(),
                justify_content: justify(column.align.as_deref()),
                ..cell_node(column)
            },
            Pickable::IGNORE,
            ChildOf(row),
        ))
        .id();
    commands
        .spawn((
            Node {
                flex_shrink: 0.0,
                ..default()
            },
            Text::new(text),
            TextLayout::no_wrap(),
            ClassList::new(class),
            Pickable::IGNORE,
            ChildOf(cell),
        ))
        .id()
}

fn row_node() -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: Val::Percent(100.0),
        flex_direction: FlexDirection::Row,
        overflow: Overflow::clip(),
        ..default()
    }
}

fn spawn_cells(
    commands: &mut Commands,
    row: Entity,
    table: &RuntimeUiTableDefinition,
    text: &str,
) -> Vec<Entity> {
    table
        .columns
        .iter()
        .map(|column| spawn_cell(commands, row, column, text, "table-cell"))
        .collect()
}

fn row_classes(place: usize, selected: bool, class: &str) -> String {
    let mut classes = "table-row".to_owned();
    if place % 2 == 1 {
        classes.push_str(" table-row-odd");
    }
    if selected {
        classes.push_str(" table-row-selected");
    }
    if !class.is_empty() {
        classes.push_str(" table-row-");
        classes.push_str(class);
    }
    classes
}

/// The shown text of one field of a published row.
fn field_text(row: &ExposureValue, field: &str) -> String {
    field_value(row, field).unwrap_or_default()
}

/// The shown text of one field of a published row that has the field.
fn field_value(row: &ExposureValue, field: &str) -> Option<String> {
    let ExposureValue::Map(fields) = row else {
        return None;
    };
    let (_, value) = fields.iter().find(|(name, _)| name == field)?;
    value.scalar_render()
}

/// The places to mount: the rows in view with a margin, and the kept rows.
fn mounted_places(
    scroll: f32,
    view: f32,
    row_height: f32,
    count: usize,
    keep: [Option<usize>; 3],
) -> Vec<usize> {
    let first = ((scroll / row_height).floor() as usize).min(count);
    let last = (((scroll + view) / row_height).ceil() as usize).min(count);
    let shown = first.saturating_sub(ROW_MARGIN)..(last + ROW_MARGIN).min(count);
    let mut places: Vec<usize> = shown.clone().collect();
    places.extend(
        keep.into_iter()
            .flatten()
            .filter(|place| *place < count && !shown.contains(place)),
    );
    places.sort_unstable();
    places.dedup();
    places
}

/// The scroll offset nearest to `scroll` that shows the whole row at `place`.
fn reveal(scroll: f32, view: f32, row_height: f32, place: usize) -> f32 {
    let top = place as f32 * row_height;
    scroll.max(top + row_height - view).min(top)
}

fn attach_tables(
    mut commands: Commands,
    tables: Query<(Entity, &Tags), (With<TableElement>, Without<TableParts>)>,
) {
    for (entity, tags) in &tables {
        if !tags.tags().contains_key("ui_table") {
            continue;
        }
        let header = commands
            .spawn((
                Node {
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                    ..default()
                },
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        let header_cells = commands
            .spawn((
                Node {
                    flex_direction: FlexDirection::Row,
                    flex_grow: 1.0,
                    ..default()
                },
                ClassList::new("table-header"),
                Pickable::IGNORE,
                ChildOf(header),
            ))
            .id();
        let empty = commands
            .spawn((
                Node::default(),
                Text::new(""),
                ClassList::new("table-empty"),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        let body = commands
            .spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    min_height: Val::Px(0.0),
                    ..default()
                },
                RuntimeUiScrollArea {
                    horizontal: false,
                    vertical: true,
                },
                bevy_ui_widgets::ScrollArea,
                ScrollPosition::default(),
                Pickable::default(),
                ClassList::new("table-body"),
                ChildOf(entity),
            ))
            .id();
        let list = commands
            .spawn((
                Node {
                    width: Val::Percent(100.0),
                    flex_shrink: 0.0,
                    ..default()
                },
                Pickable::IGNORE,
                ChildOf(body),
            ))
            .id();
        let ruler = commands
            .spawn((
                row_node(),
                Visibility::Hidden,
                ClassList::new("table-row"),
                Pickable::IGNORE,
                ChildOf(list),
            ))
            .id();
        commands.entity(entity).insert(TableParts {
            header_cells,
            body,
            list,
            ruler,
            empty,
            built_for: None,
            namespace: String::new(),
            key_field: String::new(),
            revision: None,
            order: Vec::new(),
            places: HashMap::new(),
            rows: Vec::new(),
            row_height: 0.0,
            page: 1,
            selected: None,
            end: 0.0,
            fit_width: 0.0,
            focus_next: None,
            driven: false,
            reveal_next: None,
            scrolled: 0.0,
            tree: tree::TreeState::default(),
            live_revision: None,
            live: HashMap::new(),
            stale: false,
        });
    }
}

/// Read each table's definition and rows when they change.
fn read_tables(
    mut commands: Commands,
    manifest_state: Res<RuntimeUiManifestState>,
    sources: SurfaceRows,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    mut tables: Query<(Entity, &Tags, &mut TableParts)>,
    drivers: Query<(Entity, &Tags), With<RuntimeUiHtmlInput>>,
    mut texts: Query<&mut Text>,
    mut nodes: Query<&mut Node>,
) {
    for (entity, tags, mut parts) in &mut tables {
        if parts.built_for.is_none() || manifest_state.is_changed() {
            let Some(id) = tags.tags().get("ui_table") else {
                continue;
            };
            let Some((_, surface)) = runtime_ui_surface_ancestor(entity, &roots, &parents)
                .and_then(|root| roots.get(root).ok())
            else {
                continue;
            };
            let Some((definition, table)) = tables_of(manifest_state.manifest())
                .find(|(definition, table)| definition.id == surface.layout_id && table.id == *id)
            else {
                warn_once!(
                    "[runtime-ui] `<table tag:ui_table=\"{id}\">` on surface `{}` names no table its manifest declares",
                    surface.layout_id
                );
                continue;
            };
            let key_field = definition
                .data_sources
                .iter()
                .find(|source| source.source == table.source)
                .map(|source| source.key.clone())
                .unwrap_or_default();
            if parts.built_for.as_ref() != Some(table)
                || parts.namespace != surface.namespace
                || parts.key_field != key_field
            {
                commands.entity(parts.header_cells).despawn_children();
                for column in &table.columns {
                    spawn_cell(
                        &mut commands,
                        parts.header_cells,
                        column,
                        &column.header,
                        "table-heading",
                    );
                }
                commands.entity(parts.body).insert(RuntimeUiScrollArea {
                    horizontal: fits(table),
                    vertical: true,
                });
                if let Ok(mut header) = nodes.get_mut(parts.header_cells) {
                    header.display = if table.columns.iter().all(|c| c.header.is_empty()) {
                        Display::None
                    } else {
                        Display::Flex
                    };
                }
                if table.tree.is_some() {
                    tree::spawn_menu(&mut commands, entity, &mut parts.tree);
                }
                parts.fit_width = 0.0;
                for row in parts.rows.drain(..) {
                    commands.entity(row.entity).try_despawn();
                }
                commands.entity(parts.ruler).despawn_children();
                spawn_cells(&mut commands, parts.ruler, table, "0");
                if let Ok(mut text) = texts.get_mut(parts.empty) {
                    text.0 = table.empty.clone();
                }
                parts.namespace = surface.namespace.clone();
                parts.key_field = key_field;
                parts.revision = None;
                parts.live_revision = None;
                parts.built_for = Some(table.clone());
            }
        }

        if parts.revision.is_some() && !sources.is_changed() {
            continue;
        }
        let Some((id, source)) = parts
            .built_for
            .as_ref()
            .map(|table| (table.id.clone(), table.source.clone()))
        else {
            continue;
        };
        let chosen = parts
            .built_for
            .as_ref()
            .and_then(|table| Some(table.tree.as_ref()?.selected.clone()));
        if let Some(chosen) = chosen {
            let revision = sources.revision(&parts.namespace, &chosen);
            let rows = sources.get(&parts.namespace, &chosen);
            parts.stale |= parts.tree.read_chosen(revision, rows);
        }
        let live = parts
            .built_for
            .as_ref()
            .and_then(|table| table.live.clone());
        if let Some(live) = live {
            let revision = sources.revision(&parts.namespace, &live);
            if parts.live_revision != Some(revision) {
                parts.live_revision = Some(revision);
                let rows = sources.get(&parts.namespace, &live).unwrap_or_default();
                parts.live = rows
                    .iter()
                    .enumerate()
                    .map(|(place, row)| (field_text(row, &parts.key_field), place))
                    .collect();
                parts.stale = true;
            }
        }
        let revision = sources.revision(&parts.namespace, &source);
        if parts.revision == Some(revision) {
            continue;
        }
        // Published rows all have a key of their own.
        let order: Vec<String> = sources
            .get(&parts.namespace, &source)
            .unwrap_or_default()
            .iter()
            .map(|row| field_text(row, &parts.key_field))
            .collect();
        parts.places = order
            .iter()
            .enumerate()
            .map(|(place, key)| (key.clone(), place))
            .collect();
        parts.order = order;
        if let Some(key) = &parts.selected
            && !parts.places.contains_key(key)
        {
            parts.selected = None;
        }
        let root = runtime_ui_surface_ancestor(entity, &roots, &parents);
        parts.driven = drivers.iter().any(|(input, tags)| {
            tags.tags().get(DRIVES) == Some(&id)
                && runtime_ui_surface_ancestor(input, &roots, &parents) == root
        });
        if parts.driven {
            parts.selected = parts.order.first().cloned();
            parts.reveal_next = Some(0);
        }
        parts.revision = Some(revision);
        parts.stale = true;
        if parts.order.is_empty() {
            parts.fit_width = 0.0;
        }
        if let Ok(mut node) = nodes.get_mut(parts.empty) {
            let display = if parts.order.is_empty() {
                Display::Flex
            } else {
                Display::None
            };
            if node.display != display {
                node.display = display;
            }
        }
    }
}

/// Mount the rows in view, moving the nodes of rows that left it.
#[allow(clippy::too_many_arguments)]
fn mount_rows(
    mut commands: Commands,
    sources: SurfaceRows,
    mut tables: Query<(Entity, &mut TableParts)>,
    mut bodies: Query<(&ComputedNode, &mut ScrollPosition), With<RuntimeUiScrollArea>>,
    laid_out: Query<&ComputedNode>,
    mut nodes: Query<&mut Node>,
    mut texts: Query<&mut Text>,
    mut focus: ResMut<InputFocus>,
    mut focus_visible: ResMut<InputFocusVisible>,
    mut views: ResMut<RuntimeUiTableViews>,
) {
    let focus_moved = focus.is_changed();
    for (entity, mut parts) in &mut tables {
        let parts = &mut *parts;
        let Some(table) = parts.built_for.clone() else {
            continue;
        };
        let Ok((body, mut scroll)) = bodies.get_mut(parts.body) else {
            continue;
        };
        // A hidden table has no layout and keeps the height it had.
        if let Ok(ruler) = laid_out.get(parts.ruler) {
            let height = ruler.size().y * ruler.inverse_scale_factor();
            if height > 0.0 && (height - parts.row_height).abs() > 0.01 {
                parts.row_height = height;
                parts.stale = true;
            }
        }
        let row_height = parts.row_height;
        if row_height <= 0.0 {
            continue;
        }
        let view = body.size().y * body.inverse_scale_factor();
        parts.page = ((view / row_height) as usize).max(1);

        let count = parts.order.len();
        let focused = focus.get();
        let focused_place = parts
            .rows
            .iter()
            .find(|row| Some(row.entity) == focused)
            .and_then(|row| parts.places.get(&row.key))
            .copied();
        if let Some(place) = parts
            .tree
            .reveal
            .as_ref()
            .and_then(|key| parts.places.get(key))
        {
            parts.reveal_next = Some(*place);
            parts.tree.reveal = None;
        }
        let focus_next = parts.focus_next.take().filter(|place| *place < count);
        let reveal_next = parts.reveal_next.take().filter(|place| *place < count);
        if let Some(place) = focus_next
            .or(reveal_next)
            .or(focused_place.filter(|_| focus_moved))
        {
            let shown = reveal(scroll.y, view, row_height, place);
            if shown != scroll.y {
                scroll.y = shown;
            }
        }
        parts.scrolled = scroll.y;
        // Fewer rows can leave the offset past the end until the next layout.
        let end = (count as f32 * row_height - view).max(0.0);
        if end != parts.end {
            if table.follow_end && scroll.y >= parts.end - 1.0 {
                scroll.y = end;
            }
            parts.end = end;
        }
        if fits(&table) {
            // A row is as wide as the list, or overflows it while its text is
            // longer than any before it.
            let widest = parts
                .rows
                .iter()
                .filter_map(|row| laid_out.get(row.entity).ok())
                .map(|row| row.content_size().x * row.inverse_scale_factor())
                .fold(parts.fit_width, f32::max);
            parts.fit_width = widest;
            if let Ok(mut list) = nodes.get_mut(parts.list)
                && list.min_width != Val::Px(widest)
            {
                list.min_width = Val::Px(widest);
            }
            if let Ok(mut header) = nodes.get_mut(parts.header_cells)
                && header.left != Val::Px(-scroll.x)
            {
                header.left = Val::Px(-scroll.x);
            }
        }
        // Enter in the input activates the selected row's node.
        let selected_place = parts
            .selected
            .as_ref()
            .filter(|_| parts.driven)
            .and_then(|key| parts.places.get(key))
            .copied();
        let places = mounted_places(
            scroll.y.clamp(0.0, end),
            view,
            row_height,
            count,
            [focused_place, focus_next, selected_place],
        );
        if !parts.stale
            && places
                .iter()
                .copied()
                .eq(parts.rows.iter().map(|row| row.place))
        {
            if let Some(row) =
                focus_next.and_then(|place| parts.rows.iter().find(|row| row.place == place))
            {
                focus.set(row.entity, bevy::input_focus::FocusCause::Navigated);
                focus_visible.0 = true;
            }
            continue;
        }

        if let Ok(mut list) = nodes.get_mut(parts.list) {
            let height = Val::Px(count as f32 * row_height);
            if list.height != height {
                list.height = height;
            }
        }
        let published = sources
            .get(&parts.namespace, &table.source)
            .unwrap_or_default();
        let live = table
            .live
            .as_ref()
            .and_then(|live| sources.get(&parts.namespace, live))
            .unwrap_or_default();
        let before: Vec<Entity> = parts.rows.iter().map(|row| row.entity).collect();
        let mut kept: HashMap<String, MountedRow> = HashMap::new();
        let mut free: Vec<MountedRow> = Vec::new();
        let wanted: HashSet<&str> = places
            .iter()
            .map(|place| parts.order[*place].as_str())
            .collect();
        for row in std::mem::take(&mut parts.rows) {
            if wanted.contains(row.key.as_str()) {
                // Rows should have different keys; a second one of a key is
                // drawn anew.
                free.extend(kept.insert(row.key.clone(), row));
            } else if Some(row.entity) == focused {
                // Its row is gone; focus must not pass to another row.
                commands.entity(row.entity).try_despawn();
            } else {
                free.push(row);
            }
        }
        let mut rows = Vec::with_capacity(places.len());
        for place in places {
            let key = parts.order[place].clone();
            let class = table
                .row_class
                .as_deref()
                .zip(published.get(place))
                .map(|(field, row)| field_text(row, field))
                .unwrap_or_default();
            let shown_row = published.get(place);
            let classes = if table.tree.is_some() {
                // Stripes would run across the levels of a tree.
                row_classes(0, parts.tree.chosen.contains(&key), &class)
            } else {
                row_classes(place, parts.selected.as_ref() == Some(&key), &class)
            };
            let hint = shown_row
                .filter(|_| table.tree.is_some())
                .map(|row| field_text(row, "hint"))
                .unwrap_or_default();
            // A property that no rule sets any more keeps its value, so a node
            // passes only to a row with the same classes.
            let mut reuse = || {
                let at = free.iter().position(|row| row.classes == classes)?;
                Some(free.swap_remove(at))
            };
            let mut row = kept.remove(&key).or_else(&mut reuse).unwrap_or_else(|| {
                let row = commands
                    .spawn((
                        row_node(),
                        RuntimeUiPressCallbacks(
                            table
                                .row_action
                                .iter()
                                .map(|_| match table.tree {
                                    Some(_) => tree::PRESS_CALLBACK.to_owned(),
                                    None => DYNAMIC_ACTION_CALLBACK.to_owned(),
                                })
                                .collect(),
                        ),
                        Pickable::default(),
                        ChildOf(parts.list),
                    ))
                    .id();
                let sign = table.tree.as_ref().map(|_| {
                    commands.entity(row).insert(TreeRow);
                    tree::spawn_sign(&mut commands, row)
                });
                MountedRow {
                    entity: row,
                    sign,
                    hint: String::new(),
                    cells: spawn_cells(&mut commands, row, &table, ""),
                    place,
                    key: String::new(),
                    classes: String::new(),
                }
            });
            row.place = place;
            if row.key != key || row.classes != classes || row.hint != hint {
                let mut tags = Tags::default();
                if table.tree.is_some() {
                    tags.insert("tree".to_owned(), parts.namespace.clone());
                    tags.insert("row".to_owned(), key.clone());
                    tags.insert("ui_tooltip".to_owned(), hint.clone());
                } else {
                    tags.insert("key".to_owned(), key.clone());
                }
                tags.insert("table".to_owned(), table.id.clone());
                tags.insert("class".to_owned(), classes.clone());
                if let Some(action) = &table.row_action {
                    tags.insert("action".to_owned(), action.clone());
                }
                commands.entity(row.entity).try_insert((
                    tags,
                    ClassList::new(&classes),
                    TableRow {
                        table: entity,
                        key: key.clone(),
                    },
                ));
                row.key = key;
                row.classes = classes;
                row.hint = hint;
            }
            if let (Some(sign), Some(shown)) = (row.sign, shown_row) {
                tree::draw_sign(&mut commands, sign, shown, &mut nodes, &mut texts);
            }
            let (top, height) = (Val::Px(place as f32 * row_height), Val::Px(row_height));
            match nodes.get_mut(row.entity) {
                Ok(mut node) => {
                    if node.top != top || node.height != height {
                        node.top = top;
                        node.height = height;
                    }
                }
                Err(_) => {
                    commands.entity(row.entity).try_insert(Node {
                        top,
                        height,
                        ..row_node()
                    });
                }
            }
            let live_row = parts.live.get(&row.key).and_then(|at| live.get(*at));
            for (cell, column) in row.cells.iter().zip(&table.columns) {
                let shown = live_row
                    .and_then(|row| field_value(row, &column.field))
                    .or_else(|| field_value(published.get(place)?, &column.field))
                    .unwrap_or_default();
                match texts.get_mut(*cell) {
                    Ok(mut text) => {
                        if text.0 != shown {
                            text.0 = shown;
                        }
                    }
                    Err(_) => {
                        commands.entity(*cell).try_insert(Text::new(shown));
                    }
                }
            }
            if focus_next == Some(place) {
                focus.set(row.entity, bevy::input_focus::FocusCause::Navigated);
                focus_visible.0 = true;
            }
            rows.push(row);
        }
        for row in free {
            commands.entity(row.entity).try_despawn();
        }
        // Tab follows the order of the nodes.
        if !before.iter().copied().eq(rows.iter().map(|row| row.entity)) {
            let children: Vec<Entity> = std::iter::once(parts.ruler)
                .chain(rows.iter().map(|row| row.entity))
                .collect();
            commands.entity(parts.list).replace_children(&children);
        }
        parts.rows = rows;
        parts.stale = false;
        let view = (parts.namespace.clone(), table.id.clone());
        let mounted = parts.rows.iter().map(|row| &row.key);
        if !views
            .0
            .get(&view)
            .is_some_and(|keys| keys.iter().eq(mounted))
        {
            let keys = parts.rows.iter().map(|row| row.key.clone()).collect();
            views.0.insert(view, keys);
        }
    }
}

/// Up, Down, Page Up, Page Down, Home and End move focus between the rows of
/// one table.
fn step_table_rows(
    mut event: On<FocusedInput<KeyboardInput>>,
    rows: Query<&TableRow>,
    mut tables: Query<&mut TableParts>,
) {
    let input = &event.input;
    if input.state != ButtonState::Pressed {
        return;
    }
    let key = input.key_code;
    let Ok(row) = rows.get(event.focused_entity) else {
        return;
    };
    let Ok(mut parts) = tables.get_mut(row.table) else {
        return;
    };
    let Some(place) = parts
        .focus_next
        .or_else(|| parts.places.get(&row.key).copied())
    else {
        return;
    };
    let next = match key {
        KeyCode::Home => 0,
        KeyCode::End => parts.order.len().saturating_sub(1),
        _ => match parts.step(place, key) {
            Some(next) => next,
            None => return,
        },
    };
    event.propagate(false);
    if next != place {
        parts.focus_next = Some(next);
    }
}

impl TableParts {
    /// The place an arrow or page key leads to from `place`.
    fn step(&self, place: usize, key: KeyCode) -> Option<usize> {
        let next = match key {
            KeyCode::ArrowDown => place + 1,
            KeyCode::ArrowUp => place.saturating_sub(1),
            KeyCode::PageDown => place + self.page,
            KeyCode::PageUp => place.saturating_sub(self.page),
            _ => return None,
        };
        Some(next.min(self.order.len().saturating_sub(1)))
    }
}

/// Keys pressed in an input that drives a table: the arrow and page keys move
/// the selection and Enter activates the selected row.
fn drive_table(
    mut event: On<FocusedInput<KeyboardInput>>,
    inputs: Query<&Tags, With<RuntimeUiTextInput>>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    mut tables: Query<(Entity, &mut TableParts)>,
    mut commands: Commands,
) {
    if event.input.state != ButtonState::Pressed {
        return;
    }
    let input = event.focused_entity;
    let Some(id) = inputs
        .get(input)
        .ok()
        .and_then(|tags| tags.tags().get(DRIVES))
    else {
        return;
    };
    let root = runtime_ui_surface_ancestor(input, &roots, &parents);
    let Some((_, mut parts)) = tables.iter_mut().find(|(table, parts)| {
        parts
            .built_for
            .as_ref()
            .is_some_and(|table| table.id == *id)
            && runtime_ui_surface_ancestor(*table, &roots, &parents) == root
    }) else {
        return;
    };
    let place = parts
        .selected
        .as_ref()
        .and_then(|key| parts.places.get(key))
        .copied();
    let key = event.input.key_code;
    if matches!(key, KeyCode::Enter | KeyCode::NumpadEnter) {
        event.propagate(false);
        let row = parts
            .rows
            .iter()
            .find(|row| Some(&row.key) == parts.selected.as_ref());
        if let Some(row) = row.filter(|_| !event.input.repeat) {
            commands.trigger(accessibility::ActivateControl(row.entity));
        }
    } else if let Some(next) = parts.step(place.unwrap_or(0), key) {
        event.propagate(false);
        let selected = parts.order.get(next).cloned();
        if parts.selected != selected {
            parts.selected = selected;
            parts.reveal_next = Some(next);
            parts.stale = true;
        }
    }
}

/// Activating a row selects it.
fn select_row(
    event: On<accessibility::ActivateControl>,
    rows: Query<&TableRow>,
    mut tables: Query<&mut TableParts>,
) {
    let Ok(row) = rows.get(event.0) else {
        return;
    };
    if let Ok(mut parts) = tables.get_mut(row.table)
        && parts.selected.as_ref() != Some(&row.key)
    {
        parts.selected = Some(row.key.clone());
        parts.stale = true;
    }
}

#[lunco_core::on_command(InspectRuntimeUiTables)]
fn on_inspect_runtime_ui_tables(
    trigger: On<InspectRuntimeUiTables>,
    tables: Query<(Entity, &Tags, &TableParts)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    nodes: Query<(
        &Node,
        &ComputedNode,
        &UiGlobalTransform,
        Option<&ScrollPosition>,
    )>,
    texts: Query<&Text>,
    focus: Res<InputFocus>,
    rows: Query<&TableRow>,
) -> Result<Ack, String> {
    let wanted = &trigger.event().surface;
    let mut out = Vec::new();
    for (entity, tags, parts) in &tables {
        let Some(id) = tags.tags().get("ui_table") else {
            continue;
        };
        let Some(surface) = runtime_ui_surface_ancestor(entity, &roots, &parents)
            .and_then(|root| roots.get(root).ok())
            .map(|(_, surface)| surface.layout_id.clone())
        else {
            continue;
        };
        if !wanted.is_empty() && surface != *wanted {
            continue;
        }
        let headings = parts
            .built_for
            .iter()
            .flat_map(|table| &table.columns)
            .map(|column| HookValue::str(column.header.clone()))
            .collect();
        let rect = |entity: Entity| {
            nodes.get(entity).ok().map(|(_, computed, transform, _)| {
                let scale = computed.inverse_scale_factor();
                let size = computed.size() * scale;
                let center = transform.translation * scale;
                HookValue::Array(
                    [
                        center.x - size.x / 2.0,
                        center.y - size.y / 2.0,
                        size.x,
                        size.y,
                    ]
                    .into_iter()
                    .map(|v| HookValue::Float(f64::from(v)))
                    .collect(),
                )
            })
        };
        let class_of = |row: &MountedRow| HookValue::str(row.classes.clone());
        let (scroll, scroll_max, scroll_x_max) = nodes
            .get(parts.body)
            .map(|(_, computed, _, position)| {
                let scale = computed.inverse_scale_factor();
                let max = (computed.content_size() - computed.size()).max(Vec2::ZERO) * scale;
                (position.map_or(0.0, |position| position.y), max.y, max.x)
            })
            .unwrap_or_default();
        let empty_shown = nodes
            .get(parts.empty)
            .is_ok_and(|(node, ..)| node.display != Display::None);
        let focused = focus
            .get()
            .and_then(|entity| rows.get(entity).ok())
            .filter(|row| row.table == entity)
            .map_or(HookValue::Unit, |row| HookValue::str(row.key.clone()));
        let in_view: Vec<&MountedRow> = parts
            .rows
            .iter()
            .filter(|row| {
                let (Ok((_, computed, at, _)), Ok((_, body, body_at, _))) =
                    (nodes.get(row.entity), nodes.get(parts.body))
                else {
                    return false;
                };
                let top = at.translation.y - computed.size().y / 2.0;
                let bottom = at.translation.y + computed.size().y / 2.0;
                let body_top = body_at.translation.y - body.size().y / 2.0;
                let body_bottom = body_at.translation.y + body.size().y / 2.0;
                top >= body_top - 1.0 && bottom <= body_bottom + 1.0
            })
            .collect();
        let visible_cells = in_view
            .iter()
            .map(|row| {
                HookValue::Array(
                    row.cells
                        .iter()
                        .map(|cell| texts.get(*cell).map_or("", |text| text.0.as_str()))
                        .map(HookValue::str)
                        .collect(),
                )
            })
            .collect();
        let keys = |rows: &mut dyn Iterator<Item = &MountedRow>| {
            HookValue::Array(rows.map(|row| HookValue::str(row.key.clone())).collect())
        };
        out.push(HookValue::map([
            ("surface", HookValue::str(surface)),
            ("table", HookValue::str(id.clone())),
            ("headings", HookValue::Array(headings)),
            ("row_count", HookValue::UInt(parts.order.len() as u64)),
            ("mounted_rows", keys(&mut parts.rows.iter())),
            ("visible_rows", keys(&mut in_view.iter().copied())),
            ("visible_cells", HookValue::Array(visible_cells)),
            (
                "first_visible_classes",
                in_view.first().map_or(HookValue::Unit, |row| class_of(row)),
            ),
            (
                "selected",
                parts
                    .selected
                    .as_ref()
                    .map_or(HookValue::Unit, |key| HookValue::str(key.clone())),
            ),
            (
                "chosen",
                HookValue::Array(parts.tree.chosen.iter().map(HookValue::str).collect()),
            ),
            (
                "renaming",
                parts
                    .tree
                    .renaming()
                    .map_or(HookValue::Unit, HookValue::str),
            ),
            ("empty_shown", HookValue::Bool(empty_shown)),
            ("scroll", HookValue::Float(f64::from(scroll))),
            ("scroll_max", HookValue::Float(f64::from(scroll_max))),
            ("scroll_x_max", HookValue::Float(f64::from(scroll_x_max))),
            ("body_rect", rect(parts.body).unwrap_or(HookValue::Unit)),
            ("focused", focused),
        ]));
    }
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("tables", HookValue::Array(out))]),
    ))
}

lunco_core::register_commands!(on_inspect_runtime_ui_tables);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    tree::install(app);
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register("table", |mut entity| {
            entity.insert((
                Node::default(),
                HtmlStyle::default(),
                // Tables compile their tags the way inputs do.
                RuntimeUiHtmlInput,
                TableElement,
            ));
        });
    app.init_resource::<RuntimeUiTableViews>()
        .add_observer(forget_table_view)
        .add_observer(step_table_rows)
        .add_observer(drive_table)
        .add_observer(select_row)
        .add_systems(
            Update,
            (
                attach_tables
                    .after(resolve_runtime_ui_html_input_attributes)
                    .before(bevy_hui::HuiSystems::Style),
                read_tables.after(attach_tables),
                mount_rows.after(read_tables),
            ),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(tables: &str) -> RuntimeUiSurfaceDefinition {
        serde_json::from_str(&format!(
            r#"{{"id":"s","title":"s","namespace":"s","template":"t.html","stylesheet":"t.css","placement":{{"mode":"viewport"}},
                "data_sources":[{{"source":"crops","key":"key"}}],"tables":{tables}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn table_declarations_are_validated() {
        let good = r#"[{"id":"t","source":"crops","empty":"None",
            "columns":[{"field":"name","header":"Crop","width":"10rem"},{"field":"yield","header":"Yield","align":"end"}]}]"#;
        assert!(validate_tables(&surface(good)).is_ok());
        assert!(
            validate_tables(&surface(
                &good.replace("\"align\":\"end\"", "\"width\":\"fit\"")
            ))
            .is_ok()
        );
        for bad in [
            good.replace("\"crops\",\"empty\"", "\"other\",\"empty\""),
            good.replace("\"empty\":\"None\"", "\"empty\":\" \""),
            good.replace("10rem", "10em"),
            good.replace("10rem", "fit"),
            good.replace("\"end\"", "\"right\""),
            good.replace("\"field\":\"yield\"", "\"field\":\"name\""),
            r#"[{"id":"t","source":"crops","empty":"None","columns":[]}]"#.to_owned(),
        ] {
            assert!(validate_tables(&surface(&bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_rows_near_the_view_are_mounted() {
        // 10 rows fit in the view.
        let places = |scroll, keep| mounted_places(scroll, 200.0, 20.0, 5000, keep);
        assert_eq!(places(0.0, [None; 3]), (0..14).collect::<Vec<_>>());
        assert_eq!(places(2010.0, [None; 3]), (96..115).collect::<Vec<_>>());
        assert_eq!(
            places(99_800.0, [None; 3]),
            (4986..5000).collect::<Vec<_>>()
        );
        let kept = places(2000.0, [Some(3), Some(100), None]);
        assert_eq!((kept[0], kept[1], kept.len()), (3, 96, 19));
        assert!(mounted_places(0.0, 200.0, 20.0, 0, [Some(3), None, None]).is_empty());
    }

    #[test]
    fn revealing_a_row_scrolls_as_little_as_possible() {
        assert_eq!(reveal(100.0, 200.0, 20.0, 7), 100.0);
        assert_eq!(reveal(100.0, 200.0, 20.0, 2), 40.0);
        assert_eq!(reveal(100.0, 200.0, 20.0, 20), 220.0);
    }

    #[test]
    fn widths_accept_px_rem_and_percent() {
        assert_eq!(parse_width("12rem"), Some(Val::Rem(12.0)));
        assert_eq!(parse_width("80px"), Some(Val::Px(80.0)));
        assert_eq!(parse_width("25%"), Some(Val::Percent(25.0)));
        assert_eq!(parse_width("0px"), None);
        assert_eq!(parse_width("auto"), None);
    }
}
