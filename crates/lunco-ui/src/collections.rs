//! Repeated rows built from a data source and reconciled by row key.

use super::*;

pub(crate) fn load_runtime_ui_collections(
    definitions: &[RuntimeUiCollectionDefinition],
    server: Option<&AssetServer>,
) -> Result<Vec<RuntimeUiCollection>, String> {
    definitions
        .iter()
        .map(|collection| {
            let load = |path: &str| match server {
                Some(server) => {
                    lunco_assets_core::asset_path::load_asset_path(path, None, None, None)
                        .map(|path| server.load(path))
                        .map_err(|error| error.to_string())
                }
                None => Ok(Handle::default()),
            };
            Ok(RuntimeUiCollection {
                source: collection.source.clone(),
                container: collection.container.clone(),
                template: load(&collection.template)?,
                template_field: collection.template_field.clone(),
                row_templates: collection
                    .row_templates
                    .iter()
                    .map(|(value, path)| Ok((value.clone(), load(path)?)))
                    .collect::<Result<_, String>>()?,
                key: collection.key.clone(),
                css: collection.css.clone(),
                scrollbar: collection.scrollbar.clone(),
                row_height: collection.row_height,
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
pub(crate) struct RuntimeUiCollection {
    pub(crate) source: String,
    pub(crate) container: String,
    pub(crate) template: Handle<HtmlTemplate>,
    pub(crate) template_field: Option<String>,
    pub(crate) row_templates: BTreeMap<String, Handle<HtmlTemplate>>,
    pub(crate) key: String,
    pub(crate) css: Vec<String>,
    pub(crate) scrollbar: Option<String>,
    pub(crate) row_height: Option<f32>,
}

impl RuntimeUiCollection {
    /// The template that draws a row with these fields.
    fn template_for(&self, fields: &[(String, String)]) -> &Handle<HtmlTemplate> {
        self.template_field
            .as_ref()
            .and_then(|name| fields.iter().find(|(field, _)| field == name))
            .and_then(|(_, value)| self.row_templates.get(value))
            .unwrap_or(&self.template)
    }
}

#[derive(Component, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeUiCollectionRow {
    pub(crate) host: Entity,
    pub(crate) key: String,
    pub(crate) template: Handle<HtmlTemplate>,
    pub(crate) property_names: Vec<String>,
}

#[derive(Component)]
pub(crate) struct RuntimeUiCollectionHost;

/// The first published snapshot establishes the authored collection's initial
/// contents. It may arrive after the HUI host mounts, so host mount alone is
/// not enough to distinguish startup rows from a user-added row.
#[derive(Component)]
pub(crate) struct RuntimeUiCollectionInitialSnapshotApplied;

/// The publication a collection host shows. The host has nothing to reconcile
/// while its data source stays at this revision.
#[derive(Component, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeUiCollectionShown {
    surface: Entity,
    container: String,
    revision: u64,
}

/// Reconcile every authored collection host against its Twin-scoped published
/// snapshot, with typed exposures as the fallback for non-form producers. This
/// is the only collection mechanic: it knows neither programs nor cameras,
/// and it never serializes rows through JSON. Rhai supplies ordered records
/// and semantic action strings; HUI supplies the row template.
pub(crate) fn reconcile_runtime_ui_collections(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    forms: Res<RuntimeUiForms>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    ids: Query<(Entity, &UiId), With<Node>>,
    parents: Query<&ChildOf>,
    rows: Query<(Entity, &RuntimeUiCollectionRow)>,
    hosts: Query<(Entity, Option<&RuntimeUiCollectionShown>), With<RuntimeUiCollectionHost>>,
    (initial_snapshots, lazy_hosts, placeholders): (
        Query<(), With<RuntimeUiCollectionInitialSnapshotApplied>>,
        Query<&LazyRows>,
        Query<(), With<RowPlaceholder>>,
    ),
    mut properties: Query<&mut TemplateProperties>,
    styles: Query<&InlineStyle>,
    scrollbars: Query<(), With<bevy_ui_widgets::Scrollbar>>,
    host_children: Query<&Children>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
) {
    let collections_belong_to_active_twin = forms.owner_twin_id
        == workspace
            .as_deref()
            .and_then(|workspace| workspace.active_twin)
            .map(TwinId::raw);
    for (surface_entity, surface, visibility) in &roots {
        if !surface.mounted || !matches!(*visibility, Visibility::Visible) {
            continue;
        }
        let Some(exposure) = exposures.surfaces.get(&surface.namespace) else {
            continue;
        };
        for collection in &surface.collections {
            let cached_values = collections_belong_to_active_twin
                .then(|| {
                    forms
                        .published_data_sources
                        .get(&(surface.namespace.clone(), collection.source.clone()))
                        .map(Vec::as_slice)
                })
                .flatten();
            // A Twin's publications are odd and the engine's even, so one never
            // passes for the other.
            let revision = if cached_values.is_some() {
                2 * forms.data_source_revision(&surface.namespace, &collection.source) + 1
            } else {
                2 * exposures.property_revision(&surface.namespace, &collection.source)
            };
            let known = hosts
                .iter()
                .filter_map(|(host, shown)| Some((host, shown?)))
                .find(|(_, shown)| {
                    shown.surface == surface_entity && shown.container == collection.container
                });
            if known.is_some_and(|(_, shown)| shown.revision == revision) {
                continue;
            }
            let Some(host) = known.map(|(host, _)| host).or_else(|| {
                ids.iter().find_map(|(entity, id)| {
                    (id.id() == &collection.container
                        && is_descendant_of_runtime_surface(
                            entity,
                            &HashSet::from([surface_entity]),
                            &parents,
                        ))
                    .then_some(entity)
                })
            }) else {
                continue;
            };
            // A host with a problem stays unsettled, so its report outlives a
            // cleared diagnostics list.
            let mut settled = true;
            let host_was_reconciled = hosts.get(host).is_ok();
            if !host_was_reconciled {
                // The host is layout: only its rows, or a scroll area on it, take the
                // pointer. An empty list leaves the scene behind it clickable.
                commands.entity(host).insert(RuntimeUiCollectionHost);
                if collection.row_height.is_some() {
                    commands.entity(host).insert(LazyRows::default());
                }
            }

            if let Some(track_id) = &collection.scrollbar {
                let track = ids.iter().find_map(|(entity, id)| {
                    (id.id() == track_id
                        && is_descendant_of_runtime_surface(
                            entity,
                            &HashSet::from([surface_entity]),
                            &parents,
                        ))
                    .then_some(entity)
                });
                settled &= track.is_some();
                if let Some(track) = track
                    && scrollbars.get(track).is_err()
                {
                    let default_theme;
                    let theme = match theme.as_deref() {
                        Some(theme) => theme,
                        None => {
                            default_theme = lunco_theme::Theme::default();
                            &default_theme
                        }
                    };
                    let color = theme.tokens.accent;
                    commands.entity(track).try_insert((
                        bevy_ui_widgets::Scrollbar {
                            target: host,
                            orientation: bevy_ui_widgets::ControlOrientation::Vertical,
                            min_thumb_length: theme.spacing.titlebar_control_size.y,
                        },
                        Pickable::default(),
                    ));
                    commands.spawn((
                        RuntimeUiScrollbarThumb,
                        bevy_ui_widgets::ScrollbarThumb {
                            border_radius: BorderRadius::all(px(theme.rounding.button)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba_u8(
                            color.r(),
                            color.g(),
                            color.b(),
                            color.a(),
                        )),
                        Pickable::default(),
                        ChildOf(track),
                    ));
                }
            }

            let exposed_values = match exposure.properties.get(&collection.source) {
                Some(lunco_exposure_core::ExposureValue::Array(values)) => Some(values.as_slice()),
                Some(value) => {
                    settled = false;
                    diagnostics.report(RuntimeUiDiagnostic {
                        surface: surface.layout_id.clone(),
                        kind: RuntimeUiDiagnosticKind::ValueDropped,
                        file: surface.source.clone(),
                        subject: format!("collection:{}", collection.source),
                        reason: format!(
                            "collection `{}` reads a {}, not a list of rows",
                            collection.source,
                            diagnostics::value_shape(value)
                        ),
                    });
                    None
                }
                None => None,
            };
            // Twin form policy can publish rows before the retained HUI surface
            // mounts. Keep that Twin-owned collection snapshot authoritative
            // across scene/exposure rebuilds so the first mount sees the same
            // rows as a later edit action.
            let has_snapshot = cached_values.is_some() || exposed_values.is_some();
            let values = cached_values.or(exposed_values).unwrap_or(&[]);
            let initial_snapshot_applied = initial_snapshots.get(host).is_ok();

            let mut existing = HashMap::new();
            for (entity, row) in &rows {
                if row.host == host {
                    existing.insert(row.key.clone(), entity);
                }
            }

            let mut builder = RowBuilder::new(collection.row_height, lazy_hosts.get(host).ok());
            let mut ordered = Vec::with_capacity(values.len());
            let mut seen = HashSet::new();
            // Whether the list kept a row, and the first of the new rows that end it.
            let mut kept_row = false;
            let mut first_appended = None;
            let mut dropped = Vec::new();
            for value in values {
                if let ExposureValue::Map(fields) = value {
                    dropped.extend(
                        fields
                            .iter()
                            .filter(|(_, field)| field.scalar_render().is_none())
                            .map(|(name, field)| {
                                format!("`{name}` ({})", diagnostics::value_shape(field))
                            }),
                    );
                }
                let Some(fields) = collection_item_fields(value, &collection.key) else {
                    dropped.push(format!(
                        "a {} row without a non-empty `{}` key",
                        diagnostics::value_shape(value),
                        collection.key
                    ));
                    continue;
                };
                let Some(key) = fields
                    .iter()
                    .find(|(name, _)| name == &collection.key)
                    .map(|(_, value)| value.clone())
                else {
                    continue;
                };
                if !seen.insert(key.clone()) {
                    warn!(
                        surface = surface.namespace,
                        source = collection.source,
                        key,
                        "[runtime-ui] collection contains a duplicate key; skipped"
                    );
                    continue;
                }

                let template = collection.template_for(&fields);
                let placeholder = builder.placeholder(&key);
                // A row drawn by another template is replaced with those left over.
                let drawn = existing.get(&key).copied().filter(|entity| {
                    rows.get(*entity)
                        .is_ok_and(|(_, row)| &row.template == template)
                });
                let entity = if let Some(entity) = drawn {
                    existing.remove(&key);
                    kept_row = true;
                    first_appended = None;
                    if let Ok(mut state) = properties.get_mut(entity) {
                        let previous = rows
                            .get(entity)
                            .ok()
                            .map(|(_, row)| row.property_names.clone())
                            .unwrap_or_default();
                        let mut changed = false;
                        for name in previous {
                            if !fields.iter().any(|(field, _)| field == &name) {
                                changed |= state.remove(&name).is_some();
                            }
                        }
                        for (name, value) in &fields {
                            if state.get(name).map(String::as_str) != Some(value.as_str()) {
                                state.set(name, value);
                                changed = true;
                            }
                        }
                        if changed && !placeholders.contains(entity) {
                            commands.queue(move |world: &mut World| {
                                compile_runtime_ui_context(world, entity)
                            });
                        }
                    }
                    // Rewriting an identical row marks it changed every frame and
                    // reopens every change-driven UI consumer downstream.
                    let row = RuntimeUiCollectionRow {
                        host,
                        key: key.clone(),
                        template: template.clone(),
                        property_names: fields.iter().map(|(name, _)| name.clone()).collect(),
                    };
                    if rows.get(entity).ok().map(|(_, current)| current) != Some(&row) {
                        commands.entity(entity).insert(row);
                    }
                    entity
                } else {
                    let redrawn = existing.contains_key(&key);
                    let mut state = TemplateProperties::default();
                    for (name, value) in &fields {
                        state.set(name, value);
                    }
                    let mut row = commands.spawn((
                        state,
                        RuntimeUiCollectionRow {
                            host,
                            key: key.clone(),
                            template: template.clone(),
                            property_names: fields.iter().map(|(name, _)| name.clone()).collect(),
                        },
                    ));
                    match placeholder {
                        Some(height) => row.insert((placeholder_node(height), RowPlaceholder)),
                        None => row.insert((Node::default(), HtmlNode(template.clone()))),
                    };
                    let row = row.id();
                    if redrawn {
                        first_appended = None;
                    } else {
                        first_appended = first_appended.or(Some(row));
                    }
                    row
                };
                let field = |name: &str| {
                    let (_, value) = fields.iter().find(|(field, _)| field == name)?;
                    Some(value.as_str())
                };
                if let Some(style) = row_style(styles.get(entity).ok(), &collection.css, field) {
                    commands.entity(entity).try_insert(style);
                }
                ordered.push(entity);
            }
            let subject = format!("collection:{}", collection.source);
            if dropped.is_empty() {
                diagnostics.resolve(
                    &surface.layout_id,
                    RuntimeUiDiagnosticKind::ValueDropped,
                    &subject,
                );
            } else {
                settled = false;
                dropped.sort();
                dropped.dedup();
                diagnostics.report(RuntimeUiDiagnostic {
                    surface: surface.layout_id.clone(),
                    kind: RuntimeUiDiagnosticKind::ValueDropped,
                    file: surface.source.clone(),
                    subject,
                    reason: format!(
                        "collection `{}` rows dropped non-scalar values: {}",
                        collection.source,
                        dropped.join(", ")
                    ),
                });
            }

            if has_snapshot && !initial_snapshot_applied {
                commands
                    .entity(host)
                    .try_insert(RuntimeUiCollectionInitialSnapshotApplied);
            }

            if host_was_reconciled
                && initial_snapshot_applied
                && kept_row
                && let Some(target) = first_appended
            {
                commands
                    .entity(host)
                    .try_insert(RuntimeUiScrollIntoViewPending::new(target));
            }

            for (_, entity) in existing {
                commands
                    .entity(entity)
                    .despawn_related::<Children>()
                    .try_despawn();
            }
            // Replacing an unchanged child list still marks `Children` changed,
            // which reopens hierarchy validation, transform propagation and UI
            // layout for the whole tree on every frame.
            let current_children = host_children
                .get(host)
                .map(|children| &children[..])
                .unwrap_or(&[]);
            if current_children != ordered.as_slice() {
                commands.entity(host).replace_children(&ordered);
            }
            if settled {
                commands.entity(host).try_insert(RuntimeUiCollectionShown {
                    surface: surface_entity,
                    container: collection.container.clone(),
                    revision,
                });
            }
        }
    }
}

pub fn collection_item_fields(
    value: &lunco_exposure_core::ExposureValue,
    key: &str,
) -> Option<Vec<(String, String)>> {
    let lunco_exposure_core::ExposureValue::Map(fields) = value else {
        return None;
    };
    let fields = fields
        .iter()
        .filter_map(|(name, value)| value.scalar_render().map(|value| (name.clone(), value)))
        .collect::<Vec<_>>();
    fields
        .iter()
        .any(|(name, value)| name == key && !value.is_empty())
        .then_some(fields)
}

/// The style of a row with its `css` fields as `--ui-<field>` variables, or
/// `None` while `current` has them already.
pub(crate) fn row_style<'a>(
    current: Option<&InlineStyle>,
    css: &[String],
    field: impl Fn(&str) -> Option<&'a str>,
) -> Option<InlineStyle> {
    let mut style = current.cloned().unwrap_or_default();
    let mut changed = false;
    for name in css {
        let variable = format!("--ui-{}", name.replace('_', "-"));
        match field(name).filter(|value| !value.trim().is_empty()) {
            Some(value) if style.get(&variable) != Some(value) => {
                style.set(variable, value.to_owned());
                changed = true;
            }
            None if style.get(&variable).is_some() => {
                style.remove(&variable);
                changed = true;
            }
            _ => {}
        }
    }
    changed.then_some(style)
}
