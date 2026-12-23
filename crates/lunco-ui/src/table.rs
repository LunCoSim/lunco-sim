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
//! rows already shown stay.
//!
//! Rows are kept by key, so a republication updates cells in place and keeps
//! keyboard focus. Every row is a control: it takes focus from Tab, the
//! pointer and the View → HUD controls menu, Up and Down move between rows, the focused
//! row scrolls into view, and Enter, Space or a press emits `row_action` with
//! the row's `key` and the table id. Classes for the stylesheet: `table-header`,
//! `table-heading`, `table-body`, `table-row` (with `table-row-odd` on every
//! second row), `table-cell` and `table-empty`. The stylesheet lays out the
//! table itself, normally `flex-direction: column` with a size, so the body
//! fills the space below the header and scrolls.

use super::*;
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::{FocusedInput, InputFocus, InputFocusVisible};

const MAX_COLUMNS: usize = 12;

#[derive(Component)]
struct TableElement;

/// The nodes a table owns once attached.
#[derive(Component)]
struct TableParts {
    header: Entity,
    body: Entity,
    empty: Entity,
    /// The definition the header was built for.
    built_for: Option<RuntimeUiTableDefinition>,
    /// Row entity and cell entities by row key.
    rows: HashMap<String, (Entity, Vec<Entity>)>,
    /// Row keys in shown order.
    order: Vec<String>,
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

fn justify(align: Option<&str>) -> Justify {
    match align {
        Some("center") => Justify::Center,
        Some("end") => Justify::Right,
        _ => Justify::Left,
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
        for column in &table.columns {
            if column.field.trim().is_empty() || !fields.insert(column.field.as_str()) {
                return Err(format!(
                    "{at}: every column needs a unique, non-empty field"
                ));
            }
            if let Some(width) = &column.width
                && parse_width(width).is_none()
            {
                return Err(format!(
                    "{at}: column `{}` width `{width}` must be a positive px, rem or % length",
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
            .row_action
            .as_ref()
            .is_some_and(|action| action.trim().is_empty())
        {
            return Err(format!("{at}: `row_action` must not be empty"));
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
    match column.width.as_deref().and_then(parse_width) {
        Some(width) => Node {
            width,
            flex_shrink: 0.0,
            ..default()
        },
        None => Node {
            flex_grow: 1.0,
            flex_basis: Val::Px(0.0),
            ..default()
        },
    }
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
                    flex_direction: FlexDirection::Row,
                    flex_shrink: 0.0,
                    ..default()
                },
                ClassList::new("table-header"),
                Pickable::IGNORE,
                ChildOf(entity),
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
        commands.entity(entity).insert(TableParts {
            header,
            body,
            empty,
            built_for: None,
            rows: HashMap::new(),
            order: Vec::new(),
        });
    }
}

/// Fill each table from its data source: the header when the definition
/// changes, and rows by key when the published rows change.
#[allow(clippy::too_many_arguments)]
fn sync_tables(
    mut commands: Commands,
    manifest_state: Res<RuntimeUiManifestState>,
    forms: Res<RuntimeUiForms>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    mut tables: Query<(Entity, &Tags, &mut TableParts)>,
    mut texts: Query<&mut Text>,
    mut nodes: Query<&mut Node>,
) {
    let manifest = manifest_state.manifest();
    let changed = manifest_state.is_changed() || forms.is_changed();
    for (entity, tags, mut parts) in &mut tables {
        let fresh = parts.built_for.is_none();
        if !changed && !fresh {
            continue;
        }
        let Some(id) = tags.tags().get("ui_table") else {
            continue;
        };
        let Some(root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        let Ok((_, surface)) = roots.get(root) else {
            continue;
        };
        let Some((definition, table)) = tables_of(manifest)
            .find(|(definition, table)| definition.id == surface.layout_id && table.id == *id)
            .map(|(definition, table)| (definition.clone(), table.clone()))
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

        if parts.built_for.as_ref() != Some(&table) {
            commands.entity(parts.header).despawn_children();
            for column in &table.columns {
                commands.spawn((
                    cell_node(column),
                    Text::new(column.header.clone()),
                    TextLayout::justify(justify(column.align.as_deref())),
                    ClassList::new("table-heading"),
                    Pickable::IGNORE,
                    ChildOf(parts.header),
                ));
            }
            // Columns changed: rebuild every row.
            for (_, (row, _)) in parts.rows.drain() {
                commands.entity(row).try_despawn();
            }
            parts.order.clear();
            if let Ok(mut text) = texts.get_mut(parts.empty) {
                text.0 = table.empty.clone();
            }
            parts.built_for = Some(table.clone());
        }

        let rows: Vec<(String, Vec<(String, String)>)> = forms
            .published_rows(&surface.namespace, &table.source)
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                let fields = collection_item_fields(row, &key_field)?;
                let key = fields
                    .iter()
                    .find(|(name, _)| *name == key_field)
                    .map(|(_, value)| value.clone())?;
                Some((key, fields))
            })
            .collect();

        let keep: HashSet<&str> = rows.iter().map(|(key, _)| key.as_str()).collect();
        let retired: Vec<String> = parts
            .rows
            .keys()
            .filter(|key| !keep.contains(key.as_str()))
            .cloned()
            .collect();
        for key in retired {
            if let Some((row, _)) = parts.rows.remove(&key) {
                commands.entity(row).try_despawn();
            }
        }
        let mut order = Vec::with_capacity(rows.len());
        for (index, (key, fields)) in rows.iter().enumerate() {
            let value = |field: &str| {
                fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default()
            };
            let classes = if index % 2 == 1 {
                "table-row table-row-odd"
            } else {
                "table-row"
            };
            match parts.rows.get(key) {
                Some((row, cells)) => {
                    for (cell, column) in cells.iter().zip(&table.columns) {
                        let shown = value(&column.field);
                        if let Ok(mut text) = texts.get_mut(*cell)
                            && text.0 != shown
                        {
                            text.0 = shown;
                        }
                    }
                    // A row keeps its classes for as long as it keeps its place.
                    if parts.order.get(index) != Some(key) {
                        commands.entity(*row).try_insert(ClassList::new(classes));
                    }
                    order.push(*row);
                }
                None => {
                    let mut row_tags = Tags::default();
                    row_tags.insert("key".to_owned(), key.clone());
                    row_tags.insert("table".to_owned(), table.id.clone());
                    let callbacks = match &table.row_action {
                        Some(action) => {
                            row_tags.insert("action".to_owned(), action.clone());
                            vec![DYNAMIC_ACTION_CALLBACK.to_owned()]
                        }
                        None => Vec::new(),
                    };
                    let row = commands
                        .spawn((
                            Node {
                                flex_direction: FlexDirection::Row,
                                flex_shrink: 0.0,
                                ..default()
                            },
                            ClassList::new(classes),
                            row_tags,
                            RuntimeUiPressCallbacks(callbacks),
                            TableRow {
                                table: entity,
                                key: key.clone(),
                            },
                            Pickable::default(),
                            ChildOf(parts.body),
                        ))
                        .id();
                    let cells = table
                        .columns
                        .iter()
                        .map(|column| {
                            commands
                                .spawn((
                                    cell_node(column),
                                    Text::new(value(&column.field)),
                                    TextLayout::justify(justify(column.align.as_deref())),
                                    ClassList::new("table-cell"),
                                    Pickable::IGNORE,
                                    ChildOf(row),
                                ))
                                .id()
                        })
                        .collect();
                    parts.rows.insert(key.clone(), (row, cells));
                    order.push(row);
                }
            }
        }
        let keys: Vec<String> = rows.into_iter().map(|(key, _)| key).collect();
        if keys != parts.order {
            commands.entity(parts.body).replace_children(&order);
            parts.order = keys;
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

/// Up and Down move focus between the rows of one table.
fn step_table_rows(
    mut event: On<FocusedInput<KeyboardInput>>,
    rows: Query<&TableRow>,
    tables: Query<&TableParts>,
    mut focus: ResMut<InputFocus>,
    mut visible: ResMut<InputFocusVisible>,
) {
    let input = &event.input;
    if input.state != ButtonState::Pressed {
        return;
    }
    let step: isize = match input.key_code {
        KeyCode::ArrowDown => 1,
        KeyCode::ArrowUp => -1,
        _ => return,
    };
    let Ok(row) = rows.get(event.focused_entity) else {
        return;
    };
    let Ok(parts) = tables.get(row.table) else {
        return;
    };
    let Some(index) = parts.order.iter().position(|key| *key == row.key) else {
        return;
    };
    event.propagate(false);
    let next = index as isize + step;
    if next < 0 || next as usize >= parts.order.len() {
        return;
    }
    if let Some((target, _)) = parts.rows.get(&parts.order[next as usize]) {
        focus.set(*target, bevy::input_focus::FocusCause::Navigated);
        visible.0 = true;
    }
}

/// Keep the focused row in view.
fn reveal_focused_row(
    mut commands: Commands,
    focus: Res<InputFocus>,
    rows: Query<(), With<TableRow>>,
) {
    if !focus.is_changed() {
        return;
    }
    if let Some(entity) = focus.get()
        && rows.contains(entity)
    {
        commands.trigger(bevy_ui_widgets::ScrollIntoView { entity });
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
        let (scroll, scroll_max) = nodes
            .get(parts.body)
            .map(|(_, computed, _, position)| {
                let scale = computed.inverse_scale_factor();
                let max = (computed.content_size().y - computed.size().y).max(0.0) * scale;
                (position.map_or(0.0, |position| position.y), max)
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
        let first_cells = parts
            .order
            .first()
            .and_then(|key| parts.rows.get(key))
            .map(|(_, cells)| {
                cells
                    .iter()
                    .map(|cell| {
                        HookValue::str(
                            texts
                                .get(*cell)
                                .map(|text| text.0.clone())
                                .unwrap_or_default(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let visible_rows = parts
            .order
            .iter()
            .filter(|key| {
                let (Some((row, _)), Ok((_, body, body_at, _))) =
                    (parts.rows.get(*key), nodes.get(parts.body))
                else {
                    return false;
                };
                let Ok((_, computed, at, _)) = nodes.get(*row) else {
                    return false;
                };
                let top = at.translation.y - computed.size().y / 2.0;
                let bottom = at.translation.y + computed.size().y / 2.0;
                let body_top = body_at.translation.y - body.size().y / 2.0;
                let body_bottom = body_at.translation.y + body.size().y / 2.0;
                top >= body_top - 1.0 && bottom <= body_bottom + 1.0
            })
            .map(|key| HookValue::str(key.clone()))
            .collect();
        out.push(HookValue::map([
            ("surface", HookValue::str(surface)),
            ("table", HookValue::str(id.clone())),
            ("headings", HookValue::Array(headings)),
            (
                "rows",
                HookValue::Array(
                    parts
                        .order
                        .iter()
                        .map(|key| HookValue::str(key.clone()))
                        .collect(),
                ),
            ),
            ("first_row_cells", HookValue::Array(first_cells)),
            ("visible_rows", HookValue::Array(visible_rows)),
            ("empty_shown", HookValue::Bool(empty_shown)),
            ("scroll", HookValue::Float(f64::from(scroll))),
            ("scroll_max", HookValue::Float(f64::from(scroll_max))),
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
    app.add_observer(step_table_rows).add_systems(
        Update,
        (
            attach_tables
                .after(resolve_runtime_ui_html_input_attributes)
                .before(bevy_hui::HuiSystems::Style),
            sync_tables.after(attach_tables),
            reveal_focused_row,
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
        for bad in [
            good.replace("\"crops\",\"empty\"", "\"other\",\"empty\""),
            good.replace("\"empty\":\"None\"", "\"empty\":\" \""),
            good.replace("10rem", "10em"),
            good.replace("\"end\"", "\"right\""),
            good.replace("\"field\":\"yield\"", "\"field\":\"name\""),
            r#"[{"id":"t","source":"crops","empty":"None","columns":[]}]"#.to_owned(),
        ] {
            assert!(validate_tables(&surface(&bad)).is_err(), "{bad}");
        }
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
