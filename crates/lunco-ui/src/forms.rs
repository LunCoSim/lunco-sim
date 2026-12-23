//! Twin-owned form values, operator status and the data sources a Twin publishes.

use super::*;

/// Values and operator status for a Twin-authored form embedded in HUI markup.
/// Forms are keyed by the Twin that published them so a delayed action cannot
/// read values from a different active Twin.
#[derive(Resource, Default)]
pub struct RuntimeUiForms {
    pub(crate) owner_twin_id: Option<u64>,
    pub(crate) forms: BTreeMap<String, RuntimeUiFormState>,
    pub(crate) published_data_sources: HashMap<(String, String), Vec<ExposureValue>>,
    /// How often each data source was published, equal rows included.
    pub(crate) data_source_revisions: HashMap<(String, String), u64>,
}

impl RuntimeUiForms {
    /// The rows last published for one Twin data source. They outlive a surface
    /// policy replacing the surface's exposure properties.
    pub fn published_rows(&self, namespace: &str, source: &str) -> Option<&[ExposureValue]> {
        self.published_data_sources
            .get(&(namespace.to_owned(), source.to_owned()))
            .map(Vec::as_slice)
    }

    /// Counts the publications of a data source; zero before the first.
    pub(crate) fn data_source_revision(&self, namespace: &str, source: &str) -> u64 {
        self.data_source_revisions
            .get(&(namespace.to_owned(), source.to_owned()))
            .copied()
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub(crate) struct RuntimeUiFormState {
    pub(crate) values: BTreeMap<String, String>,
    pub(crate) status: String,
    pub(crate) pending_fields: HashSet<String>,
}

/// Set or patch a Twin-authored HTML form's current values. Values are strings
/// at the form boundary; Twin policy owns domain parsing and validation.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiFormValues {
    pub form_id: String,
    pub values: BTreeMap<String, String>,
}

/// Publish keyed rows from the active Twin's presentation policy. A declared
/// data source can feed a native dropdown without creating a hidden HUI list;
/// collection sources use the same rows for their authored HUI host. The rows
/// replace the published ones, or with `merge` join them: a row whose key is
/// already published takes that row's place and the others follow the last row.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiDataSource {
    pub namespace: String,
    pub source: String,
    pub items: Vec<BTreeMap<String, String>>,
    pub merge: bool,
}

/// Set the inline status text for a Twin-authored HTML form.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiFormStatus {
    pub form_id: String,
    pub status: String,
}

/// Read Twin-scoped form values for runtime integration tests and diagnostics.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiForm {
    pub form_id: String,
}

#[lunco_core::on_command(SetRuntimeUiFormValues)]
pub(crate) fn on_set_runtime_ui_form_values(
    trigger: On<SetRuntimeUiFormValues>,
    workspace: Option<Res<WorkspaceResource>>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: Option<ResMut<EngineExposures>>,
    diagnostics: Option<ResMut<RuntimeUiDiagnostics>>,
) -> Result<Ack, String> {
    let owner = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        .ok_or_else(|| "SetRuntimeUiFormValues requires an active Twin".to_owned())?;
    let event = trigger.event();
    if event.form_id.trim().is_empty() || event.form_id.len() > 64 {
        return Err("form_id must contain 1 to 64 characters".to_owned());
    }
    if event.values.len() > 64 {
        return Err("a runtime HTML form may contain at most 64 values".to_owned());
    }
    for (field, value) in &event.values {
        if field.trim().is_empty() || field.len() > 64 {
            return Err("form field ids must contain 1 to 64 characters".to_owned());
        }
        if value.len() > 2048 {
            return Err(format!("value for `{field}` exceeds 2048 characters"));
        }
    }
    if forms.owner_twin_id != Some(owner) {
        clear_runtime_ui_data_sources(&mut forms, exposures.as_deref_mut());
        forms.forms.clear();
        forms.owner_twin_id = Some(owner);
    }
    let form = forms.forms.entry(event.form_id.clone()).or_default();
    form.pending_fields.extend(event.values.keys().cloned());
    form.values.extend(event.values.clone());
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.resolve_subject(
            RuntimeUiDiagnosticKind::FormMissing,
            &format!("form:{}", event.form_id),
        );
    }
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(SetRuntimeUiDataSource)]
pub(crate) fn on_set_runtime_ui_data_source(
    trigger: On<SetRuntimeUiDataSource>,
    workspace: Option<Res<WorkspaceResource>>,
    surfaces: Query<&RuntimeUiSurface>,
    manifest_state: Option<Res<RuntimeUiManifestState>>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: Option<ResMut<EngineExposures>>,
    diagnostics: Option<ResMut<RuntimeUiDiagnostics>>,
) -> Result<Ack, String> {
    let active_twin = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .ok_or_else(|| "SetRuntimeUiDataSource requires an active Twin".to_owned())?;
    let event = trigger.event();
    let result = publish_runtime_ui_data_source(
        active_twin,
        &event.namespace,
        &event.source,
        &event.items,
        event.merge,
        &surfaces,
        manifest_state.as_deref(),
        &mut forms,
        exposures.as_deref_mut(),
    );
    // A rejected publication is also shown where an author looks: the
    // surface's diagnostics, until the source is published within its limits.
    let surface = manifest_state.as_deref().and_then(|state| {
        state
            .manifest()
            .into_iter()
            .flat_map(|manifest| &manifest.surfaces)
            .find(|surface| {
                surface.namespace == event.namespace
                    && surface
                        .data_sources
                        .iter()
                        .any(|source| source.source == event.source)
            })
            .map(|surface| (surface.id.clone(), surface.source.clone()))
    });
    if let (Some(mut diagnostics), Some((surface, file))) = (diagnostics, surface) {
        let subject = format!("data:{}", event.source);
        match &result {
            Ok(_) => diagnostics.resolve(&surface, RuntimeUiDiagnosticKind::DataRejected, &subject),
            Err(error) => diagnostics.report(RuntimeUiDiagnostic {
                surface,
                kind: RuntimeUiDiagnosticKind::DataRejected,
                file,
                subject,
                reason: format!(
                    "data source `{}` was not published and keeps its previous rows: {error}",
                    event.source
                ),
            }),
        }
    }
    result
}

pub(crate) fn publish_runtime_ui_data_source(
    active_twin: TwinId,
    namespace: &str,
    source: &str,
    items: &[BTreeMap<String, String>],
    merge: bool,
    surfaces: &Query<&RuntimeUiSurface>,
    manifest_state: Option<&RuntimeUiManifestState>,
    forms: &mut RuntimeUiForms,
    mut exposures: Option<&mut EngineExposures>,
) -> Result<Ack, String> {
    let owner = active_twin.raw();
    if namespace.trim().is_empty() || namespace.len() > 96 {
        return Err("namespace must contain 1 to 96 characters".to_owned());
    }
    if source.trim().is_empty() || source.len() > 64 {
        return Err("source must contain 1 to 64 characters".to_owned());
    }
    // Resolve standalone data sources from the active manifest before HUI
    // mounts. The mounted-root fallback only supports collection declarations
    // when a manifest state is not available. A known manifest that omits a
    // source must reject it instead of accepting stale mounted metadata.
    let mounted_collection_source = || {
        surfaces.iter().find_map(|surface| {
            (surface.namespace == namespace && surface.owner == RuntimeUiSurfaceOwner::Workspace)
                .then(|| {
                    surface
                        .collections
                        .iter()
                        .find(|collection| collection.source == source)
                        .map(|collection| collection.key.clone())
                })
                .flatten()
        })
    };
    let source_key = match manifest_state {
        Some(state) => match state.find_data_source(Some(active_twin), namespace, source)? {
            Some(Some(key)) => Some(key),
            Some(None) => None,
            None => mounted_collection_source(),
        },
        None => mounted_collection_source(),
    };
    let Some(source_key) = source_key else {
        return Err(format!(
            "`{source}` is not a declared data source on runtime surface `{namespace}`"
        ));
    };
    let limits = match manifest_state {
        Some(state) => state.data_source_limits(Some(active_twin), namespace, source)?,
        None => DataSourceLimits::MOUNTED,
    };
    let rows = runtime_ui_data_source_value(&source_key, items, limits)?;
    let ExposureValue::Array(rows) = rows else {
        unreachable!("validated runtime UI data source rows are always an array")
    };
    let rows = if merge && forms.owner_twin_id == Some(owner) {
        let published = forms.published_rows(namespace, source).unwrap_or_default();
        merge_data_source_rows(&source_key, published, rows, limits)?
    } else {
        rows
    };
    let Some(exposures) = exposures.as_deref_mut() else {
        return Err("EngineExposures is not available for runtime UI data sources".to_owned());
    };
    if forms.owner_twin_id != Some(owner) {
        clear_runtime_ui_data_sources(forms, Some(exposures));
        forms.forms.clear();
        forms.owner_twin_id = Some(owner);
    }
    exposures
        .writer(namespace)
        .property(source, ExposureValue::Array(rows.clone()));
    forms
        .published_data_sources
        .insert((namespace.to_owned(), source.to_owned()), rows);
    *forms
        .data_source_revisions
        .entry((namespace.to_owned(), source.to_owned()))
        .or_default() += 1;
    Ok(Ack::new(OpId::new()))
}

/// How much one publication of a data source may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DataSourceLimits {
    pub(crate) rows: usize,
    pub(crate) bytes: usize,
}

impl DataSourceLimits {
    fn check_rows(self, rows: usize) -> Result<(), String> {
        if rows > self.rows {
            return Err(format!(
                "this runtime UI data source may contain at most {} rows, not {rows}",
                self.rows
            ));
        }
        Ok(())
    }

    fn check_bytes(self, bytes: usize) -> Result<(), String> {
        if bytes > self.bytes {
            return Err(format!(
                "this runtime UI data source may hold at most {} KiB",
                self.bytes / 1024
            ));
        }
        Ok(())
    }

    /// Every row becomes UI nodes.
    pub(crate) const MOUNTED: Self = Self {
        rows: 128,
        bytes: 256 * 1024,
    };
    /// A table mounts only the rows in view. The row count is the longest array
    /// a script can build.
    pub(crate) const TABLE: Self = Self {
        rows: 10_000,
        bytes: 4 * 1024 * 1024,
    };
}

pub(crate) fn runtime_ui_data_source_value(
    key_field: &str,
    items: &[BTreeMap<String, String>],
    limits: DataSourceLimits,
) -> Result<ExposureValue, String> {
    const MAX_FIELDS_PER_ITEM: usize = 32;
    limits.check_rows(items.len())?;
    let mut seen = HashSet::with_capacity(items.len());
    let mut total_bytes = 0usize;
    let mut rows = Vec::with_capacity(items.len());
    for (row_index, item) in items.iter().enumerate() {
        if item.is_empty() || item.len() > MAX_FIELDS_PER_ITEM {
            return Err(format!(
                "data source row {} must contain 1 to {MAX_FIELDS_PER_ITEM} fields",
                row_index + 1
            ));
        }
        let Some(key) = item.get(key_field).filter(|key| !key.trim().is_empty()) else {
            return Err(format!(
                "data source row {} is missing its non-empty `{key_field}` key",
                row_index + 1
            ));
        };
        if !seen.insert(key.as_str()) {
            return Err(format!("data source key `{key}` appears more than once"));
        }
        let mut fields = Vec::with_capacity(item.len());
        for (name, value) in item {
            if name.trim().is_empty() || name.len() > 64 {
                return Err(format!(
                    "data source row {} contains an invalid field name",
                    row_index + 1
                ));
            }
            if value.len() > 2048 {
                return Err(format!(
                    "data source value `{name}` exceeds 2048 characters"
                ));
            }
            total_bytes = total_bytes
                .saturating_add(name.len())
                .saturating_add(value.len());
            limits.check_bytes(total_bytes)?;
            fields.push((name.clone(), ExposureValue::Text(value.clone())));
        }
        rows.push(ExposureValue::Map(fields));
    }
    Ok(ExposureValue::Array(rows))
}

/// Join validated `rows` to the `published` ones by key.
pub(crate) fn merge_data_source_rows(
    key_field: &str,
    published: &[ExposureValue],
    rows: Vec<ExposureValue>,
    limits: DataSourceLimits,
) -> Result<Vec<ExposureValue>, String> {
    let field = |row: &ExposureValue| match row {
        ExposureValue::Map(fields) => fields
            .iter()
            .find(|(name, _)| name == key_field)
            .and_then(|(_, value)| value.scalar_render()),
        _ => None,
    };
    let places: HashMap<String, usize> = published
        .iter()
        .enumerate()
        .filter_map(|(place, row)| Some((field(row)?, place)))
        .collect();
    let mut merged = published.to_vec();
    for row in rows {
        match field(&row).and_then(|key| places.get(&key)) {
            Some(place) => merged[*place] = row,
            None => merged.push(row),
        }
    }
    limits.check_rows(merged.len())?;
    limits.check_bytes(
        merged
            .iter()
            .filter_map(|row| match row {
                ExposureValue::Map(fields) => Some(fields),
                _ => None,
            })
            .flatten()
            .map(|(name, value)| {
                name.len()
                    + match value {
                        ExposureValue::Text(text) => text.len(),
                        _ => 0,
                    }
            })
            .sum(),
    )?;
    Ok(merged)
}

pub(crate) fn clear_runtime_ui_data_sources(
    forms: &mut RuntimeUiForms,
    exposures: Option<&mut EngineExposures>,
) {
    for revision in forms.data_source_revisions.values_mut() {
        *revision += 1;
    }
    let Some(exposures) = exposures else {
        forms.published_data_sources.clear();
        return;
    };
    for ((namespace, source), _) in forms.published_data_sources.drain() {
        if exposures.surfaces.contains_key(&namespace) {
            exposures.writer(&namespace).remove_property(&source);
        }
    }
}

#[lunco_core::on_command(SetRuntimeUiFormStatus)]
pub(crate) fn on_set_runtime_ui_form_status(
    trigger: On<SetRuntimeUiFormStatus>,
    workspace: Option<Res<WorkspaceResource>>,
    mut forms: ResMut<RuntimeUiForms>,
) -> Result<Ack, String> {
    let owner = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        .ok_or_else(|| "SetRuntimeUiFormStatus requires an active Twin".to_owned())?;
    if forms.owner_twin_id != Some(owner) {
        return Err("SetRuntimeUiFormStatus does not own the active Twin form".to_owned());
    }
    let form = forms
        .forms
        .get_mut(&trigger.event().form_id)
        .ok_or_else(|| "the requested runtime HTML form is not initialized".to_owned())?;
    form.status = trigger.event().status.chars().take(500).collect();
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(InspectRuntimeUiForm)]
pub(crate) fn on_inspect_runtime_ui_form(
    trigger: On<InspectRuntimeUiForm>,
    workspace: Option<Res<WorkspaceResource>>,
    forms: Res<RuntimeUiForms>,
    surfaces: Query<(Entity, &RuntimeUiSurface)>,
    workspace_pages: Query<&RuntimeUiWorkspacePageRoot>,
    rows: Query<&RuntimeUiCollectionRow>,
) -> Result<Ack, String> {
    let owner = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        .ok_or_else(|| "InspectRuntimeUiForm requires an active Twin".to_owned())?;
    if forms.owner_twin_id != Some(owner) {
        return Err("the active Twin has not initialized this HTML form".to_owned());
    }
    let form = forms
        .forms
        .get(&trigger.event().form_id)
        .ok_or_else(|| "the requested runtime HTML form is not initialized".to_owned())?;
    let mounted_workspace_pages = surfaces.iter().filter_map(|(entity, surface)| {
        let active = surface.active_workspace_page.as_ref()?;
        workspace_pages
            .iter()
            .any(|page| page.owner == entity && page.page_id == *active)
            .then(|| (surface.layout_id.clone(), HookValue::str(active.clone())))
    });
    let published_rows = forms
        .published_data_sources
        .iter()
        .map(|((namespace, source), rows)| {
            (
                format!("{namespace}/{source}"),
                HookValue::UInt(rows.len() as u64),
            )
        })
        .collect::<Vec<_>>();
    Ok(Ack::with_data(
        OpId::new(),
        lunco_hooks::HookValue::map([
            ("form_id", HookValue::str(trigger.event().form_id.clone())),
            ("field_count", HookValue::UInt(form.values.len() as u64)),
            ("status", HookValue::str(form.status.clone())),
            ("owner_twin_id", HookValue::UInt(owner)),
            ("data_sources", HookValue::map(published_rows)),
            (
                "surfaces",
                HookValue::map(surfaces.iter().map(|(_, surface)| {
                    (surface.layout_id.clone(), HookValue::Bool(surface.mounted))
                })),
            ),
            (
                "mounted_workspace_pages",
                HookValue::map(mounted_workspace_pages),
            ),
            (
                "rendered_row_count",
                HookValue::UInt(rows.iter().count() as u64),
            ),
            (
                "fields",
                HookValue::map(
                    form.values
                        .iter()
                        .map(|(key, value)| (key.clone(), HookValue::str(value.clone()))),
                ),
            ),
        ]),
    ))
}

pub(crate) fn on_runtime_ui_form_owner_closed(
    trigger: On<TwinClosed>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: Option<ResMut<EngineExposures>>,
) {
    if forms.owner_twin_id == Some(trigger.event().twin.raw()) {
        clear_runtime_ui_data_sources(&mut forms, exposures.as_deref_mut());
        *forms = RuntimeUiForms::default();
    }
}

pub(crate) fn apply_runtime_ui_form_values(
    mut forms: ResMut<RuntimeUiForms>,
    mut inputs: Query<(&RuntimeUiTextInput, &mut EditableText)>,
    workspace: Option<Res<WorkspaceResource>>,
) {
    let Some(owner) = forms.owner_twin_id else {
        return;
    };
    if workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        != Some(owner)
    {
        return;
    }
    // Tables read published rows from this resource and rebuild when it
    // changes, so borrow it mutably only when a value is waiting.
    if forms
        .forms
        .values()
        .all(|form| form.pending_fields.is_empty())
    {
        return;
    }
    for (form_id, form) in &mut forms.forms {
        if form.pending_fields.is_empty() {
            continue;
        }
        for (input, mut editable) in &mut inputs {
            if input.owner_twin_id != owner || &input.form_id != form_id {
                continue;
            }
            if form.pending_fields.contains(&input.field_id)
                && let Some(value) = form.values.get(&input.field_id)
            {
                editable.editor_mut().set_text(value);
            }
        }
        form.pending_fields.clear();
    }
}

pub(crate) fn store_runtime_ui_form_input_changes(
    mut forms: ResMut<RuntimeUiForms>,
    inputs: Query<(&RuntimeUiTextInput, &EditableText), Changed<EditableText>>,
    workspace: Option<Res<WorkspaceResource>>,
) {
    let Some(owner) = forms.owner_twin_id else {
        return;
    };
    if workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        != Some(owner)
    {
        return;
    }
    for (input, editable) in &inputs {
        if input.owner_twin_id != owner {
            continue;
        }
        let Some(form) = forms.forms.get_mut(&input.form_id) else {
            continue;
        };
        // The layout system can mark an editable field changed even when its
        // text is from the prior frame. Preserve the newly authored value
        // until the next Update has projected it into this widget.
        if !form.pending_fields.contains(&input.field_id) {
            form.values
                .insert(input.field_id.clone(), editable.value().to_string());
        }
    }
}

pub(crate) fn update_runtime_ui_form_text(
    forms: Res<RuntimeUiForms>,
    mut texts: Query<(&Tags, &mut Text)>,
    workspace: Option<Res<WorkspaceResource>>,
) {
    let Some(owner) = forms.owner_twin_id else {
        return;
    };
    if workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        != Some(owner)
    {
        return;
    }
    for (tags, mut text) in &mut texts {
        let tags = tags.tags();
        let Some(form) = tags.get("ui_form").and_then(|id| forms.forms.get(id)) else {
            continue;
        };
        if tags.get("ui_status").map(String::as_str) == Some("true") {
            if text.0 != form.status {
                text.0.clone_from(&form.status);
            }
        } else if let Some(field) = tags.get("ui_value") {
            if let Some(value) = form.values.get(field)
                && text.0 != *value
            {
                text.0.clone_from(value);
            }
        }
    }
}

lunco_core::register_commands!(
    on_set_runtime_ui_form_values,
    on_set_runtime_ui_data_source,
    on_set_runtime_ui_form_status,
    on_inspect_runtime_ui_form,
    on_inspect_runtime_huds,
    on_set_runtime_hud_visibility,
);

pub(crate) fn register_runtime_ui_form_commands(app: &mut App) {
    register_all_commands(app);
}
