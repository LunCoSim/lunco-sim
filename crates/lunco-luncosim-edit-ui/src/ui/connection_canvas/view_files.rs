//! Typed view-document gestures and asynchronous project-file persistence.

use super::{UsdCanvasSessionState, UsdCanvasState};
use bevy::prelude::*;
use lunco_core::{ActiveCommandId, Command, CommandResults, on_command, register_commands};
use lunco_doc::diagram_view::{DiagramPosition, DiagramView, DiagramViewOp, DiagramViews};
use lunco_doc::{Ack, Document, DocumentId, Mutation, OpId};
use lunco_status_core::status_bus::{BusyScope, StatusBus};
use lunco_status_core::tracked_task::{TrackedTask, spawn_tracked};

/// Create an independent named scope and layout in the bound diagram view document.
#[Command(default, window)]
pub struct CreateConnectionView {
    pub view_id: u64,
    pub name: String,
    pub scope: String,
}
/// Place a diagram card by its stable view key without modifying USD.
#[Command(default, window)]
pub struct MoveConnectionViewNode {
    pub view_id: u64,
    pub view: String,
    /// InspectConnectionDiagram node key; boundary keys include their interface role.
    pub path: String,
    pub x: f64,
    pub y: f64,
}
/// Undo or redo a view-document edit independently of source-document history.
#[Command(default, window)]
pub struct UndoConnectionView {
    pub view_id: u64,
    pub redo: bool,
}
/// Save or load named views asynchronously; damaged optional layouts recover with warnings.
#[Command(default, window)]
pub struct ConnectionViewFile {
    pub view_id: u64,
    pub path: String,
    pub save: bool,
    pub scope: String,
    pub include_descendants: bool,
}

pub(super) fn state_for(
    views: &mut UsdCanvasState,
    id: u64,
) -> Result<&mut UsdCanvasSessionState, String> {
    std::iter::once(&mut views.scene)
        .chain(views.sessions.values_mut())
        .find(|state| {
            state
                .view_document
                .as_ref()
                .is_some_and(|host| host.document().id() == DocumentId::new(id))
        })
        .ok_or_else(|| "Diagram view document is closed or replaced".into())
}

#[on_command(CreateConnectionView)]
fn create_view(
    trigger: On<CreateConnectionView>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let state = state_for(&mut views, cmd.view_id)?;
    let result = (|| {
        if !state.diagram_roots.contains(&cmd.scope) {
            return Err("Requested USD scope does not exist".into());
        }
        let host = state
            .view_document
            .as_mut()
            .ok_or("View document is unavailable")?;
        if host.document().data().views.contains_key(&cmd.name) {
            return Err("View name already exists".into());
        }
        let ack = host
            .apply(Mutation::local(DiagramViewOp::SetView {
                name: cmd.name.clone(),
                view: Some(DiagramView {
                    scope: cmd.scope.clone(),
                    include_descendants: false,
                    positions: Default::default(),
                    ..Default::default()
                }),
            }))
            .map_err(|error| error.to_string())?;
        state.include_descendants = false;
        state.selected_view = cmd.name.clone();
        state.diagram_root = cmd.scope.clone();
        state.rebuild_view();
        Ok(ack)
    })();
    report(state, &result);
    result
}

#[on_command(MoveConnectionViewNode)]
fn move_node(
    trigger: On<MoveConnectionViewNode>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let state = state_for(&mut views, cmd.view_id)?;
    let result = (|| {
        if !state
            .canvas
            .scene
            .nodes()
            .any(|(_, node)| super::projection::diagram_key(node) == Some(cmd.path.as_str()))
        {
            return Err("Moved node is absent from the current diagram".into());
        }
        if cmd.x.abs() > f64::from(f32::MAX) || cmd.y.abs() > f64::from(f32::MAX) {
            return Err("Position exceeds the canvas rendering range".into());
        }
        state
            .view_document
            .as_mut()
            .ok_or("View document is unavailable")?
            .apply(Mutation::local(DiagramViewOp::SetPosition {
                view: cmd.view.clone(),
                path: cmd.path.clone(),
                position: Some(DiagramPosition { x: cmd.x, y: cmd.y }),
            }))
            .map_err(|error| error.to_string())
    })();
    report(state, &result);
    if result.is_err() {
        state.rebuild_view();
    } else {
        state.restore_placements();
    }
    result
}

#[on_command(UndoConnectionView)]
fn undo_view(
    trigger: On<UndoConnectionView>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let state = state_for(&mut views, cmd.view_id)?;
    let result = (|| {
        let host = state
            .view_document
            .as_mut()
            .ok_or("View document is unavailable")?;
        if cmd.redo { host.redo() } else { host.undo() }.map_err(|error| error.to_string())?;
        if !host
            .document()
            .data()
            .views
            .contains_key(&state.selected_view)
        {
            state.selected_view = host
                .document()
                .data()
                .views
                .keys()
                .next()
                .ok_or("View document has no named view")?
                .clone();
        }
        state.include_descendants =
            host.document().data().views[&state.selected_view].include_descendants;
        state.diagram_root = host.document().data().views[&state.selected_view]
            .scope
            .clone();
        if !state.diagram_roots.contains(&state.diagram_root) {
            state.diagram_root = "/".into();
        }
        state.rebuild_view();
        Ok(Ack::new(OpId::new()))
    })();
    report(state, &result);
    result
}

fn report(state: &mut UsdCanvasSessionState, result: &Result<Ack, String>) {
    state.last_error = result.as_ref().err().cloned();
    if let Err(error) = result {
        warn!("[connection-view] rejected: {error}");
    }
}

/// One external persistence adapter: salvage usable TOML sections, then lower
/// to typed view facts. Corruption never changes the bound topology source.
fn read_views(text: &str, source: &str) -> (DiagramViews, Vec<String>) {
    let automatic = || {
        lunco_doc::diagram_view::DiagramViewDocument::new(source.into())
            .data()
            .clone()
    };
    let mut warnings = Vec::new();
    let table = match toml::from_str::<toml::Table>(text) {
        Ok(table) => table,
        Err(error) => {
            warnings.push(format!(
                "Damaged view file: {error}; recovered valid sections"
            ));
            let mut table = toml::Table::new();
            let mut section = String::new();
            let mut sections = Vec::new();
            for line in text.lines() {
                if line.trim_start().starts_with('[') && !section.trim().is_empty() {
                    sections.push(std::mem::take(&mut section));
                }
                section.push_str(line);
                section.push('\n');
            }
            if !section.trim().is_empty() {
                sections.push(section);
            }
            for section in sections {
                if let Ok(parsed) = toml::from_str::<toml::Table>(&section) {
                    merge_tables(&mut table, parsed);
                } else {
                    let mut header = "";
                    for line in section.lines() {
                        if line.trim_start().starts_with('[') {
                            header = line;
                            continue;
                        }
                        let candidate = if header.is_empty() {
                            line.to_string()
                        } else {
                            format!("{header}\n{line}")
                        };
                        if let Ok(parsed) = toml::from_str::<toml::Table>(&candidate) {
                            merge_tables(&mut table, parsed);
                        }
                    }
                }
            }
            table
        }
    };
    if table.get("version").and_then(toml::Value::as_integer) != Some(1) {
        warnings.push("Missing or unsupported view version; using automatic layout".into());
        return (automatic(), warnings);
    }
    if table.get("source").and_then(toml::Value::as_str) != Some(source) {
        warnings.push(
            "View source is missing or differs from the loaded USD; using automatic layout".into(),
        );
        return (automatic(), warnings);
    }
    let mut data = DiagramViews {
        version: 1,
        source: source.into(),
        views: Default::default(),
    };
    if let Some(views) = table.get("views").and_then(toml::Value::as_table) {
        for (name, value) in views {
            let Some(table) = value.as_table() else {
                warnings.push(format!("Skipped broken view {name}"));
                continue;
            };
            if name.trim().is_empty() {
                warnings.push("Skipped unnamed view".into());
                continue;
            }
            let scope = match table
                .get("scope")
                .and_then(toml::Value::as_str)
                .filter(|value| value.starts_with('/'))
            {
                Some(scope) => scope.to_string(),
                None => {
                    warnings.push(format!(
                        "View {name} has an invalid scope; showing the source root"
                    ));
                    "/".into()
                }
            };
            let mut view = DiagramView {
                scope,
                include_descendants: table
                    .get("include_descendants")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false),
                positions: Default::default(),
                ..Default::default()
            };
            if let Some(positions) = table.get("positions").and_then(toml::Value::as_table) {
                for (path, value) in positions {
                    let coordinate = |name| {
                        value
                            .get(name)
                            .and_then(|value| {
                                value.as_float().or_else(|| {
                                    value
                                        .as_integer()
                                        .filter(|v| v.unsigned_abs() <= (1_u64 << 53))
                                        .map(|v| v as f64)
                                })
                            })
                            .filter(|value| value.is_finite() && value.abs() <= f64::from(f32::MAX))
                    };
                    match (coordinate("x"), coordinate("y")) {
                        (Some(x), Some(y)) if path.starts_with('/') => {
                            view.positions
                                .insert(path.clone(), DiagramPosition { x, y });
                        }
                        _ => warnings.push(format!(
                            "Skipped broken placement {name}:{path}; automatic placement applies"
                        )),
                    }
                }
            } else if table.contains_key("positions") {
                warnings.push(format!(
                    "View {name} has invalid placements; using automatic layout"
                ));
            }
            if let Some(value) = table.get("grouping") {
                if let Some(enabled) = value.as_bool() {
                    view.grouping = enabled;
                } else {
                    warnings.push(format!(
                        "View {name} has invalid grouping; automatic grouping applies"
                    ));
                }
            }
            for (field, target) in [
                ("collapsed_groups", &mut view.collapsed_groups),
                ("excluded_groups", &mut view.excluded_groups),
            ] {
                if let Some(value) = table.get(field) {
                    if let Some(values) = value.as_array() {
                        for value in values {
                            if let Some(id) = value.as_str().filter(|id| !id.trim().is_empty()) {
                                target.insert(id.into());
                            } else {
                                warnings.push(format!("View {name} has invalid {field} entry"));
                            }
                        }
                    } else {
                        warnings.push(format!("View {name} has invalid {field}"));
                    }
                }
            }
            if let Some(value) = table.get("groups") {
                if let Some(groups) = value.as_table() {
                    for (id, value) in groups {
                        match value
                            .clone()
                            .try_into::<lunco_doc::diagram_view::DiagramGroup>()
                        {
                            Ok(group) => {
                                let mut candidate = view.clone();
                                candidate.groups.insert(id.clone(), group);
                                let document = DiagramViews {
                                    version: 1,
                                    source: source.into(),
                                    views: std::collections::BTreeMap::from([(
                                        name.clone(),
                                        candidate.clone(),
                                    )]),
                                };
                                if document.validate().is_ok() {
                                    view = candidate;
                                } else {
                                    warnings.push(format!(
                                        "Skipped invalid or overlapping group {name}:{id}"
                                    ));
                                }
                            }
                            Err(error) => {
                                warnings.push(format!("Skipped damaged group {name}:{id}: {error}"))
                            }
                        }
                    }
                } else {
                    warnings.push(format!("View {name} has invalid groups"));
                }
            }
            data.views.insert(name.clone(), view);
        }
    }
    if data.views.is_empty() {
        warnings.push("No usable named views; using automatic layout".into());
        data = automatic();
    }
    (data, warnings)
}

fn merge_tables(target: &mut toml::Table, source: toml::Table) {
    for (key, value) in source {
        match (target.get_mut(&key), value) {
            (Some(toml::Value::Table(target)), toml::Value::Table(source)) => {
                merge_tables(target, source)
            }
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn damaged_view_sections_keep_usable_layout_and_wrong_sources_use_automatic() {
        let text = "version = 1\nsource = 'scene'\n[views.Power]\nscope = '/Power'\n[views.Power.positions.'/A']\nx = 12.0\ny = 24.0\n[views.Power.positions.'/B']\nx = broken syntax\ny = 1.0\n[views.Other]\nscope = '/Other'\n";
        let (data, warnings) = read_views(text, "scene");
        assert!(!warnings.is_empty());
        assert_eq!(data.views["Power"].positions["/A"].x, 12.0);
        assert!(!data.views["Power"].positions.contains_key("/B"));
        assert_eq!(data.views["Other"].scope, "/Other");
        data.validate().unwrap();
        let (data, warnings) = read_views(text, "different");
        assert!(!warnings.is_empty());
        assert!(data.views["Overview"].positions.is_empty());
        let (data, warnings) = read_views("broken =", "scene");
        assert!(!warnings.is_empty());
        assert_eq!(data.source, "scene");
        let (data, warnings) = read_views(
            "version = 1\nsource = 'scene'\n[views.Main]\nscope = '/'\n[views.Main.positions.'/A']\nx = nan\ny = 1.0\n[views.Main.positions.'/B']\nx = 2.0\ny = 3.0",
            "scene",
        );
        assert!(!warnings.is_empty());
        assert!(!data.views["Main"].positions.contains_key("/A"));
        assert_eq!(data.views["Main"].positions["/B"].y, 3.0);
        let (groups, warnings) = read_views(
            "version=1\nsource='scene'\n[views.Main]\nscope='/'\ngrouping=false\ncollapsed_groups=['valid', 123]\n[views.Main.groups.valid]\nlabel='Motors'\nmembers=['/A','/B']\n[views.Main.groups.broken]\nlabel=42\nmembers=['/C','/D']\n[views.Main.positions.'/A']\nx=1.0\ny=2.0",
            "scene",
        );
        assert!(!warnings.is_empty());
        assert!(!groups.views["Main"].grouping);
        assert_eq!(groups.views["Main"].groups.len(), 1);
        assert!(groups.views["Main"].collapsed_groups.contains("valid"));
        assert_eq!(groups.views["Main"].positions["/A"].y, 2.0);
        groups.validate().unwrap();
        let (roundtrip, warnings) = read_views(&toml::to_string_pretty(&groups).unwrap(), "scene");
        assert!(warnings.is_empty());
        assert_eq!(roundtrip, groups);
        let exported = toml::to_string_pretty(&data).unwrap();
        let (roundtrip, warnings) = read_views(&exported, "scene");
        assert!(warnings.is_empty());
        assert_eq!(data, roundtrip);
    }
}

struct FileResult {
    data: Option<DiagramViews>,
    path: String,
    generation: u64,
    result: Result<(), String>,
    warnings: Vec<String>,
}
struct PendingViewFile {
    lease: super::CanvasSourceLease,
    command_id: Option<u64>,
    task: TrackedTask<FileResult>,
}
#[derive(Resource, Default)]
pub struct PendingViewFiles {
    tasks: std::collections::HashMap<u64, PendingViewFile>,
}

impl lunco_core::SceneResource for PendingViewFiles {
    fn clear_scene(&mut self) {
        let mut outgoing = std::mem::take(self);
        outgoing
            .tasks
            .retain(|_, pending| pending.lease.document.is_some());
        self.tasks = outgoing.tasks;
    }
}

impl PendingViewFiles {
    fn retire_where(
        &mut self,
        results: &mut CommandResults,
        retired: impl Fn(&super::CanvasSourceLease) -> bool,
    ) {
        self.tasks.retain(|_, job| {
            if !retired(&job.lease) {
                return true;
            }
            if let Some(id) = job.command_id {
                results.record(
                    id,
                    Err("Diagram source retired before file operation publication".into()),
                );
            }
            false
        });
    }

    pub(super) fn retire_document(&mut self, document: DocumentId, results: &mut CommandResults) {
        self.retire_where(results, |lease| lease.document == Some(document));
    }
}

fn retire_scene_view_files(
    mut pending: ResMut<PendingViewFiles>,
    mut results: ResMut<CommandResults>,
) {
    pending.retire_where(&mut results, |lease| lease.document.is_none());
}

#[on_command(ConnectionViewFile)]
fn view_file(
    trigger: On<ConnectionViewFile>,
    mut views: ResMut<UsdCanvasState>,
    mut pending: ResMut<PendingViewFiles>,
    mut status: ResMut<StatusBus>,
    command: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
) {
    let cmd = trigger.event();
    let queued = (|| -> Result<(), String> {
        if cmd.path.trim().is_empty() || !cmd.path.ends_with(".lunco-view.toml") {
            return Err("Choose a repository file ending in .lunco-view.toml".into());
        }
        if pending.tasks.contains_key(&cmd.view_id) {
            return Err("A view file operation is already in progress".into());
        }
        if std::iter::once(&views.scene)
            .chain(views.sessions.values())
            .any(|state| {
                (!state.view_file_path.is_empty()
                    && lunco_doc::same_file(
                        std::path::Path::new(&state.view_file_path),
                        std::path::Path::new(&cmd.path),
                    ))
                    && state
                        .view_document
                        .as_ref()
                        .is_some_and(|host| host.document().id().raw() != cmd.view_id)
            })
        {
            return Err("This view file is already bound to another diagram document".into());
        }
        let state = state_for(&mut views, cmd.view_id)?;
        let lease = state
            .source_lease()
            .ok_or("Diagram file operation has no admitted source")?;
        let host = state
            .view_document
            .as_mut()
            .ok_or("View document is unavailable")?;
        if cmd.save {
            let mut definition = host
                .document()
                .data()
                .views
                .get(&state.selected_view)
                .ok_or("Selected view does not exist")?
                .clone();
            definition.scope = cmd.scope.clone();
            definition.include_descendants = cmd.include_descendants;
            if definition != host.document().data().views[&state.selected_view] {
                host.apply(Mutation::local(DiagramViewOp::SetView {
                    name: state.selected_view.clone(),
                    view: Some(definition),
                }))
                .map_err(|error| error.to_string())?;
            }
        }
        let data = host.document().data().clone();
        let generation = host.document().generation();
        let path = cmd.path.clone();
        let save = cmd.save;
        let command_id = command.get();
        let label = format!(
            "{} diagram view {path}",
            if save { "Saving" } else { "Loading" }
        );
        pending.tasks.insert(
            cmd.view_id,
            PendingViewFile {
                lease,
                command_id,
                task: spawn_tracked(
                    &mut status,
                    BusyScope::Global,
                    "connection-view",
                    label,
                    async move {
                        let mut loaded = None;
                        let mut warnings = Vec::new();
                        let result = (|| -> Result<(), String> {
                            let file = std::path::Path::new(&path);
                            if save {
                                data.validate().map_err(|error| error.to_string())?;
                                let bytes = toml::to_string_pretty(&data)
                                    .map_err(|error| error.to_string())?;
                                lunco_storage::write_file_sync(file, bytes.as_bytes())
                                    .map_err(|error| error.to_string())?;
                            } else {
                                match lunco_storage::read_text_file_sync(file) {
                                    Ok(text) => {
                                        let (imported, issues) = read_views(&text, &data.source);
                                        warnings = issues;
                                        loaded = Some(imported);
                                    }
                                    Err(error) => {
                                        warnings.push(format!(
                                            "View file unavailable: {error}; using automatic layout"
                                        ));
                                        loaded = Some(
                                            lunco_doc::diagram_view::DiagramViewDocument::new(
                                                data.source.clone(),
                                            )
                                            .data()
                                            .clone(),
                                        );
                                    }
                                }
                            }
                            Ok(())
                        })();
                        FileResult {
                            data: loaded,
                            path,
                            generation,
                            result,
                            warnings,
                        }
                    },
                ),
            },
        );
        state.last_error = None;
        if let Some(id) = command.get() {
            results.insert(id, lunco_core::CommandOutcome::Pending);
        }
        Ok(())
    })();
    if let Err(error) = queued {
        warn!("[connection-view] file command rejected: {error}");
        if let Ok(state) = state_for(&mut views, cmd.view_id) {
            state.last_error = Some(error.clone());
        }
        if let Some(id) = command.get() {
            results.record(id, Err(error));
        }
    }
}

pub fn view_files_pending(pending: Res<PendingViewFiles>) -> bool {
    !pending.tasks.is_empty()
}
pub fn poll_view_files(
    mut pending: ResMut<PendingViewFiles>,
    mut views: ResMut<UsdCanvasState>,
    mut results: ResMut<CommandResults>,
) {
    pending.retire_where(&mut results, |lease| {
        !std::iter::once(&views.scene)
            .chain(views.sessions.values())
            .any(|state| state.source_lease() == Some(*lease))
    });
    let completed: Vec<_> = pending
        .tasks
        .iter_mut()
        .filter_map(|(id, pending)| {
            pending
                .task
                .poll_once()
                .map(|result| (*id, pending.lease, pending.command_id, result))
        })
        .collect();
    for (id, lease, command_id, mut completed) in completed {
        pending.tasks.remove(&id);
        let result = (|| -> Result<Ack, String> {
            completed.result?;
            let warnings = &mut completed.warnings;
            let state = state_for(&mut views, id)?;
            if state.source_lease() != Some(lease) {
                return Err("Diagram source retired before file operation publication".into());
            }
            let host = state
                .view_document
                .as_mut()
                .ok_or("View document is unavailable")?;
            if let Some(data) = completed.data {
                if host.document().generation() != completed.generation {
                    return Err(
                        "Layout changed while the view file was loading; load was not applied"
                            .into(),
                    );
                }
                host.apply(Mutation::local(DiagramViewOp::Replace(data)))
                    .map_err(|error| error.to_string())?;
                state.selected_view = host
                    .document()
                    .data()
                    .views
                    .keys()
                    .next()
                    .ok_or("View file has no named views")?
                    .clone();
                state.include_descendants =
                    host.document().data().views[&state.selected_view].include_descendants;
                state.diagram_root = host.document().data().views[&state.selected_view]
                    .scope
                    .clone();
                if !state.diagram_roots.contains(&state.diagram_root) {
                    warnings.push(format!(
                        "USD scope {} is unavailable; showing the source root",
                        state.diagram_root
                    ));
                    state.diagram_root = "/".into();
                }
                state.saved_view_generation = if warnings.is_empty() {
                    host.document().generation()
                } else {
                    completed.generation
                };
                state.rebuild_view();
            } else {
                state.saved_view_generation = completed.generation;
            }
            state.view_file_path = completed.path;
            Ok(Ack::new(OpId::new()))
        })();
        if let Ok(state) = state_for(&mut views, id) {
            report(state, &result);
            if result.is_ok() && !completed.warnings.is_empty() {
                let warning = completed.warnings.join("; ");
                warn!("[connection-view] {warning}");
                state.last_error = Some(warning);
            }
        } else if let Err(error) = &result {
            warn!("[connection-view] {error}");
        }
        if let Some(command_id) = command_id {
            results.record(command_id, result);
        }
    }
}

register_commands!(create_view, move_node, undo_view, view_file);
pub fn init_view_commands(app: &mut App) {
    use lunco_core::AppSceneExt;
    super::drop_assets::init(app);
    super::navigation::init(app);
    super::groups::init(app);
    super::runtime_interactions::init(app);
    register_all_commands(app);
    app.init_scene_resource::<PendingViewFiles>()
        .add_systems(lunco_core::SceneTeardown, retire_scene_view_files)
        .add_observer(super::retire_closed_diagram_document);
    app.init_resource::<lunco_api::queries::ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
        .register(InspectConnectionDiagram);
}

struct InspectConnectionDiagram;
impl lunco_api::queries::ApiQueryProvider for InspectConnectionDiagram {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "InspectConnectionDiagram"
    }
    fn schema(&self) -> lunco_api_core::ApiQuerySchema {
        lunco_api_core::ApiQuerySchema { name: self.name().into(), description: Some("Inspect the active Connections source, named views, system interfaces, program facets and rendered node/port coordinates".into()), parameters: Some(Vec::new()), exactly_one_of: Vec::new(), response: Some("{ built, source_generation, presentation, local_connection_count, hidden_local_connection_count, live_values, animate_changes, active_scene, source, view_id, view, scope, viewport:{center_x,center_y,zoom}, variants:[{name,selection}], variant_error, definitions:[{name,scope,include_descendants,positions:[{path,x,y}]}], groups:[{id,label,key,members,collapsed,internal_links,feedback_links}], nodes:[{path,key,role,accent,icon_program,has_modelica_icon,local_binding_count,label,x,y,width,height,screen_x,screen_y,ports:[{name,kind,x,y,screen_x,screen_y}],programs:[{path,backend,source,issue}]}], connections:[{source,source_key,source_port,target,target_key,target_port,kind,emphasized,visible,route:[{x,y}],local,status,source_value,target_value,source_unit,target_unit,failure,animating}], selection:{key,port,connection_count}, editing, edit_target, connection_count, rendered_connection_count, unresolved_links, runtime_interactions_enabled, runtime_interaction_revision, runtime_interactions:[{scenario,target,kind,scenario_key,target_key,visible,semantics}], runtime_interaction_groups:[{scenario_key,target_key,kind,count}], rendered_runtime_interaction_count, runtime_interaction_issues, error }".into()) }
    }
    fn execute(
        &self,
        world: &World,
        _params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        use lunco_api_core::api_value;
        let Some(views) = world.get_resource::<UsdCanvasState>() else {
            return Err(lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::InternalError,
                "Connections producer is unavailable",
            ));
        };
        let state = if views.show_scene {
            Some(&views.scene)
        } else {
            world
                .get_resource::<lunco_usd_viewport_core::UsdViewportState>()
                .and_then(|viewport| viewport.focused_preview_id())
                .and_then(|preview| views.sessions.get(&preview))
        };
        let Some(state) = state else {
            return Ok(Some(api_value!({ "built": false })));
        };
        let full = state.expanded_scene.as_ref().unwrap_or(&state.canvas.scene);
        let selected = super::inspection::selected_node(state);
        let selected_key = selected
            .and_then(|id| state.canvas.scene.node(id))
            .and_then(super::projection::diagram_key);
        let trace = super::workspace::SelectionTrace::new(state);
        let selected_edges: std::collections::HashSet<_> = state
            .workspace
            .rows
            .iter()
            .filter(|row| trace.matches(row))
            .map(|row| row.id)
            .collect();
        let scope = state
            .source_nodes
            .iter()
            .find(|node| node.path == state.diagram_root);
        let variants: Vec<_> = scope
            .and_then(|node| node.variants.as_ref().ok())
            .map(|variants| {
                variants
                    .iter()
                    .map(|(name, selection)| api_value!({ "name": name, "selection": selection }))
                    .collect()
            })
            .unwrap_or_default();
        let variant_error = scope.and_then(|node| node.variants.as_ref().err()).cloned();
        let nodes: Vec<_> = state.canvas.scene.nodes().map(|(_, node)| {
            let ports: Vec<_> = node.ports.iter().map(|port| {
                let pos = port.world_pos(node.rect);
                let screen = state.canvas_rect.map(|rect| state.canvas.viewport.world_to_screen(pos, rect));
                api_value!({ "name": port.id.as_str(), "kind": port.kind.as_str(), "x": pos.x, "y": pos.y, "screen_x": screen.map(|p| p.x), "screen_y": screen.map(|p| p.y) })
            }).collect();
            let screen = state.canvas_rect.map(|rect| state.canvas.viewport.world_to_screen(node.rect.center(), rect));
            let programs: Vec<_> = node.data.downcast_ref::<super::projection::UsdPrimNodeData>()
                .map(|data| data.programs.iter().map(|program| api_value!({ "path": program.path.clone(), "backend": program.backend.clone(), "source": program.source.clone(), "issue": program.issue.clone() })).collect()).unwrap_or_default();
            api_value!({ "path": node.origin.clone(), "label": node.label.clone(), "x": node.rect.min.x, "y": node.rect.min.y, "width": node.rect.width(), "height": node.rect.height(), "screen_x": screen.map(|p| p.x), "screen_y": screen.map(|p| p.y), "ports": ports, "key": super::projection::diagram_key(node), "icon_program":node.data.downcast_ref::<super::projection::UsdPrimNodeData>().and_then(|data|data.icon_program.as_deref()),"local_binding_count":node.data.downcast_ref::<super::projection::UsdPrimNodeData>().map(|data|data.local_binding_count),"has_modelica_icon":node.data.downcast_ref::<super::projection::UsdPrimNodeData>().is_some_and(|data|data.modelica_icon.is_some()),"role": node.data.downcast_ref::<super::projection::UsdPrimNodeData>().and_then(|data| data.boundary).map(|role| role.name()).unwrap_or("prim"), "programs": programs, "accent": node.data.downcast_ref::<super::projection::UsdPrimNodeData>().and_then(|data| data.accent).map(|accent| accent.name()) })
        }).collect();
        let rows: std::collections::HashMap<_, _> = state
            .workspace
            .rows
            .iter()
            .map(|row| (row.id, row))
            .collect();
        let now = world
            .get_resource::<Time<Real>>()
            .map(|time| time.elapsed_secs_f64())
            .unwrap_or_default();
        let groups: Vec<_> = state.group_plan.iter().map(|group| api_value!({"id":group.id.clone(),"label":group.label.clone(),"key":group.key(),"members":group.members.iter().collect::<Vec<_>>(),"collapsed":group.collapsed,"internal_links":group.internal_links,"feedback_links":group.feedback_links})).collect();
        let connections: Vec<_> = full.edges().filter_map(|(id, edge)| {
            let source = full.node(edge.from.node)?;
            let target = full.node(edge.to.node)?;
            let kind = edge.data.downcast_ref::<super::projection::UsdWireData>()?.kind;
            let row=rows.get(id)?;
            let route = state.canvas.scene.edge(*id).and_then(|visible| {
                let (from, to) = state.canvas.scene.edge_endpoint_positions(visible)?;
                Some(std::iter::once(from)
                    .chain(visible.waypoints.iter().copied())
                    .chain(std::iter::once(to))
                    .map(|point| api_value!({ "x":point.x,"y":point.y }))
                    .collect::<Vec<_>>())
            });
            Some(api_value!({ "source": source.origin.clone(), "source_key": super::projection::diagram_key(source), "source_port": edge.from.port.as_str(), "target": target.origin.clone(), "target_key": super::projection::diagram_key(target), "target_port": edge.to.port.as_str(), "kind": format!("{kind:?}"), "emphasized": selected_edges.contains(id), "visible":state.canvas.scene.edge(*id).is_some(), "route":route, "local":row.local,"status":state.activity.status(state.doc.is_some(),row),"source_value":state.activity.ports.get(&row.source).and_then(|sample|sample.value),"target_value":state.activity.ports.get(&row.target).and_then(|sample|sample.value),"source_unit":state.activity.ports.get(&row.source).and_then(|sample|sample.unit.as_deref()),"target_unit":state.activity.ports.get(&row.target).and_then(|sample|sample.unit.as_deref()),"failure":state.activity.failure(row),"animating":state.activity.animating(row,now,state.doc.is_none() && state.workspace.live_values && state.workspace.animate_changes) }))
        }).collect();
        let definitions: Vec<_> = state.view_document.as_ref().map(|host| host.document().data().views.iter().map(|(name, definition)| {
            let positions: Vec<_> = definition.positions.iter().map(|(path, pos)| api_value!({ "path": path, "x": pos.x, "y": pos.y })).collect();
            api_value!({ "name": name, "scope": definition.scope.clone(), "include_descendants": definition.include_descendants, "positions": positions })
        }).collect()).unwrap_or_default();
        let runtime_interactions: Vec<_> = state.runtime_interactions.links.iter().map(|link| {
            let displayed = link.displayed.and_then(|(scenario, target)| {
                let scenario = state.canvas.scene.node(scenario)?;
                let target = state.canvas.scene.node(target)?;
                Some((super::projection::diagram_key(scenario), super::projection::diagram_key(target)))
            });
            api_value!({"scenario":link.scenario.clone(),"target":link.target.clone(),
                "kind":link.access.name(),"scenario_key":displayed.as_ref().and_then(|value|value.0),
                "target_key":displayed.as_ref().and_then(|value|value.1),
                "visible":state.runtime_interactions.enabled && link.displayed.is_some_and(|(scenario,target)|scenario!=target),
                "semantics":"declared_access"})
        }).collect();
        let runtime_interaction_groups: Vec<_> = state.runtime_interactions.displayed_links.iter().map(|link| {
            api_value!({
                "scenario_key": state.canvas.scene.node(link.scenario).and_then(super::projection::diagram_key),
                "target_key": state.canvas.scene.node(link.target).and_then(super::projection::diagram_key),
                "kind": link.access.name(), "count": link.count,
            })
        }).collect();
        Ok(Some(
            api_value!({ "viewport": { "center_x": state.canvas.viewport.center.x, "center_y": state.canvas.viewport.center.y, "zoom": state.canvas.viewport.zoom }, "built": state.built, "layout_pending": state.layout_pending, "source_generation":state.generation,"presentation":state.workspace.mode.name(),"local_connection_count":state.workspace.local_count,"hidden_local_connection_count":state.workspace.hidden_local_count,"live_values":state.workspace.live_values,"animate_changes":state.workspace.animate_changes,"active_scene": views.show_scene, "source": state.source_uri.clone(), "view_id": state.view_document.as_ref().map(|host| host.document().id().raw()), "view": state.selected_view.clone(), "scope": state.diagram_root.clone(), "variants": variants, "variant_error": variant_error, "definitions": definitions, "groups":groups,"nodes": nodes, "connections": connections, "selection": { "key": selected_key, "port": state.canvas.selection.port().map(|port| port.port.as_str()), "connection_count": selected_edges.len() }, "editing": state.doc.is_some(), "edit_target": state.edit_target.as_ref().map(|target| format!("{target:?}")), "connection_count": full.edge_count(),"rendered_connection_count":state.canvas.scene.edge_count(), "unresolved_links": state.unresolved_links.clone(), "runtime_interactions":runtime_interactions,"runtime_interactions_enabled":state.runtime_interactions.enabled,"runtime_interaction_groups":runtime_interaction_groups,"rendered_runtime_interaction_count":if state.runtime_interactions.enabled {state.runtime_interactions.displayed_links.len()}else{0},"runtime_interaction_revision":state.runtime_interactions.revision,"runtime_interaction_issues":state.runtime_interactions.issues.clone(),"error": state.last_error.clone() }),
        ))
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::super::{LayoutJobs, UsdCanvasSessionState};
    use super::*;
    use lunco_core::{AppSceneExt, CommandOutcome};

    #[test]
    fn scene_lifecycle_fences_diagram_work_and_preserves_live_previews() {
        bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let mut app = App::new();
        app.init_scene_resource::<UsdCanvasState>()
            .init_scene_resource::<LayoutJobs>()
            .init_scene_resource::<PendingViewFiles>()
            .init_resource::<CommandResults>()
            .init_resource::<StatusBus>()
            .add_systems(lunco_core::SceneTeardown, retire_scene_view_files)
            .add_systems(Update, poll_view_files)
            .add_observer(super::super::retire_closed_diagram_document);
        let root = app.world_mut().spawn_empty().id();
        let preview_root = app.world_mut().spawn_empty().id();
        let doc = DocumentId::new(42);
        let mut scene = UsdCanvasSessionState::default();
        scene.source_root = Some(root);
        scene.stage_id = Some(Handle::<lunco_usd_bevy_stage::UsdStageAsset>::default().id());
        scene.scope_search = "outgoing".into();
        scene.published_error = Some("outgoing error".into());
        scene.view_document = Some(lunco_doc::DocumentHost::new(
            lunco_doc::diagram_view::DiagramViewDocument::new("memory://scene".into()),
        ));
        let scene_id = scene.view_document.as_ref().unwrap().document().id().raw();
        let scene_lease = scene.source_lease().unwrap();
        let mut preview = UsdCanvasSessionState::default();
        preview.source_root = Some(preview_root);
        preview.stage_id = scene.stage_id;
        preview.doc = Some(doc);
        preview.scope_search = "retained preview".into();
        preview.view_document = Some(lunco_doc::DocumentHost::new(
            lunco_doc::diagram_view::DiagramViewDocument::new("memory://preview".into()),
        ));
        let preview_id = preview
            .view_document
            .as_ref()
            .unwrap()
            .document()
            .id()
            .raw();
        let preview_lease = preview.source_lease().unwrap();
        {
            let mut views = app.world_mut().resource_mut::<UsdCanvasState>();
            views.scene = scene;
            views.sessions.insert(
                lunco_usd_viewport_core::UsdPreviewId::for_document(doc),
                preview,
            );
        }
        for (id, lease, command) in [
            (scene_id, scene_lease, 101),
            (preview_id, preview_lease, 102),
        ] {
            app.world_mut()
                .resource_mut::<CommandResults>()
                .insert(command, CommandOutcome::Pending);
            let task = spawn_tracked(
                &mut app.world_mut().resource_mut::<StatusBus>(),
                BusyScope::Global,
                "connection-view",
                "Loading",
                std::future::pending(),
            );
            app.world_mut()
                .resource_mut::<PendingViewFiles>()
                .tasks
                .insert(
                    id,
                    PendingViewFile {
                        lease,
                        command_id: Some(command),
                        task,
                    },
                );
        }
        lunco_core::run_scene_teardown(app.world_mut());
        let views = app.world().resource::<UsdCanvasState>();
        assert!(views.scene.scope_search.is_empty() && views.scene.published_error.is_none());
        assert_eq!(
            views.sessions.values().next().unwrap().scope_search,
            "retained preview"
        );
        assert_eq!(app.world().resource::<PendingViewFiles>().tasks.len(), 1);
        assert!(matches!(
            app.world().resource::<CommandResults>().get(101),
            Some(CommandOutcome::Failed(_))
        ));
        assert!(matches!(
            app.world().resource::<CommandResults>().get(102),
            Some(CommandOutcome::Pending)
        ));

        // Reusing a document and revision cannot authorize work from an old root.
        let replacement = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<UsdCanvasState>()
            .sessions
            .values_mut()
            .next()
            .unwrap()
            .source_root = Some(replacement);
        app.update();
        assert!(app.world().resource::<PendingViewFiles>().tasks.is_empty());
        assert!(matches!(
            app.world().resource::<CommandResults>().get(102),
            Some(CommandOutcome::Failed(_))
        ));
        app.world_mut()
            .trigger(lunco_doc_bevy::DocumentClosed::local(doc));
        assert!(app.world().resource::<UsdCanvasState>().sessions.is_empty());
    }
}
