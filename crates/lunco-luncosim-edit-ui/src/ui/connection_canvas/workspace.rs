//! Source-scoped interface and binding views over the existing diagram projection.
use super::authoring::{ApplyConnectionBinding, BindingEndpoint, BindingPair};
use super::{UsdCanvasSessionState, UsdCanvasState, UsdPrimNodeData, navigation, projection};
use bevy::prelude::*;
use lunco_canvas::{EdgeId, NodeId, PortId, PortRef, Scene, SceneEvent};
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::{Ack, OpId};
use lunco_ui::property_panel::Rows;
use lunco_workbench_core::PanelCtx;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Presentation {
    #[default]
    Topology,
    Interface,
    Bindings,
}
impl Workspace {
    /// Limit the binding list to property mappings within one prim.
    pub(super) fn show_only_local(&mut self) {
        self.filter.clear();
        self.local_only = true;
    }
}
impl Presentation {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Topology => "topology",
            Self::Interface => "interface",
            Self::Bindings => "bindings",
        }
    }
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "topology" => Ok(Self::Topology),
            "interface" => Ok(Self::Interface),
            "bindings" => Ok(Self::Bindings),
            _ => Err("Presentation must be topology, interface or bindings".into()),
        }
    }
}

/// Presentation preferences belong to the exact source lease, never to USD.
#[derive(Default)]
pub(super) struct Workspace {
    pub mode: Presentation,
    pub show_local_wires: bool,
    pub live_values: bool,
    pub animate_changes: bool,
    pub local_count: usize,
    pub hidden_local_count: usize,
    pub rows: Vec<BindingRow>,
    ports: Vec<InterfacePort>,
    model_ports: BTreeMap<String, Vec<usize>>,
    peers: HashMap<(NodeId, PortId), Vec<usize>>,
    model: String,
    filter: String,
    local_only: bool,
    draft: Option<BindingDraft>,
}

struct BindingDraft {
    generation: u64,
    from: Option<BindingEndpoint>,
    to: Option<BindingEndpoint>,
    previous: Option<BindingPair>,
    replace_sources: bool,
}

impl BindingDraft {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            from: None,
            to: None,
            previous: None,
            replace_sources: false,
        }
    }

    fn edit(generation: u64, pair: BindingPair) -> Self {
        Self {
            from: Some(pair.from.clone()),
            to: Some(pair.to.clone()),
            previous: Some(pair),
            ..Self::new(generation)
        }
    }
}

#[derive(Clone)]
pub(super) struct BindingRow {
    pub id: EdgeId,
    pub from: PortRef,
    pub to: PortRef,
    pub source: String,
    pub target: String,
    pub kind: projection::WireKind,
    pub local: bool,
}

/// Resolve rendered group portals once before tracing the full source graph.
pub(super) struct SelectionTrace {
    port: Option<String>,
    paths: HashSet<String>,
    edges: HashSet<EdgeId>,
}
impl SelectionTrace {
    pub(super) fn new(state: &UsdCanvasSessionState) -> Self {
        let port = state
            .canvas
            .selection
            .port()
            .and_then(|port| super::groups::endpoint(&state.canvas.scene, port).ok())
            .and_then(|(node, name)| node.origin.as_ref().map(|path| format!("{path}.{name}")));
        let paths = if port.is_some() {
            HashSet::new()
        } else {
            state
                .canvas
                .selection
                .nodes()
                .iter()
                .filter_map(|id| state.canvas.scene.node(*id))
                .flat_map(|node| {
                    let group = node
                        .data
                        .downcast_ref::<UsdPrimNodeData>()
                        .and_then(|data| data.group_id.as_ref())
                        .and_then(|id| state.group_plan.iter().find(|group| &group.id == id));
                    group
                        .map(|group| group.members.iter().cloned().collect::<Vec<_>>())
                        .unwrap_or_else(|| node.origin.iter().cloned().collect())
                })
                .collect()
        };
        Self {
            port,
            paths,
            edges: state.canvas.selection.edges().into_iter().collect(),
        }
    }
    pub(super) fn matches(&self, row: &BindingRow) -> bool {
        if let Some(port) = &self.port {
            return &row.source == port || &row.target == port;
        }
        self.edges.contains(&row.id)
            || [&row.source, &row.target]
                .iter()
                .filter_map(|key| key.rsplit_once('.').map(|(path, _)| path))
                .any(|path| self.paths.contains(path))
    }
}

#[derive(Clone)]
struct InterfacePort {
    endpoint: PortRef,
    key: String,
    path: String,
    name: String,
    kind: String,
    usd_type: Option<String>,
}

impl InterfacePort {
    fn binding_endpoint(&self) -> BindingEndpoint {
        BindingEndpoint {
            key: self.key.clone(),
            port: self.name.clone(),
        }
    }
}

/// Select the live scene or the focused USD document as the Connections source.
#[Command(default, window)]
pub struct SetConnectionSource {
    /// True selects the live scene; false selects the focused USD document.
    pub active_scene: bool,
}
#[on_command(SetConnectionSource)]
fn select_source(
    trigger: On<SetConnectionSource>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    views.show_scene = trigger.active_scene;
    Ok(Ack::new(OpId::new()))
}

/// Configure one exact source-leased view.
#[Command(default, window)]
pub struct SetConnectionWorkspace {
    /// Exact Connections view-document identity returned by InspectConnectionDiagram.
    pub view_id: u64,
    /// Optional presentation: topology, interface or bindings.
    pub presentation: Option<String>,
    /// Reveal same-prim causal wires in the topology presentation.
    pub show_local_wires: Option<bool>,
    /// Request live port values in a scene view; document previews remain inert.
    pub live_values: Option<bool>,
    /// Highlight observed value changes while the simulation advances.
    pub animate_changes: Option<bool>,
    /// Show the selection, search, views, groups and help beside the topology.
    pub inspector: Option<bool>,
}
#[on_command(SetConnectionWorkspace)]
fn configure(
    trigger: On<SetConnectionWorkspace>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let mode = request
        .presentation
        .as_deref()
        .map(Presentation::parse)
        .transpose()?;
    let state = super::view_files::state_for(&mut views, request.view_id)?;
    if let Some(mode) = mode {
        state.workspace.mode = mode;
    }
    if let Some(open) = request.inspector {
        state.details_open = open;
    }
    if let Some(value) = request.live_values {
        state.workspace.live_values = value;
    }
    if let Some(value) = request.animate_changes {
        state.workspace.animate_changes = value;
    }
    if let Some(value) = request.show_local_wires {
        if state.workspace.show_local_wires != value {
            state.workspace.show_local_wires = value;
            state.restore_placements();
        }
    }
    if !state.workspace.live_values {
        state.activity.clear_samples();
    }
    Ok(Ack::new(OpId::new()))
}
register_commands!(configure, select_source);
pub(super) fn init(app: &mut App) {
    register_all_commands(app);
}

pub(super) fn full_scene(state: &UsdCanvasSessionState) -> &Scene {
    state.expanded_scene.as_ref().unwrap_or(&state.canvas.scene)
}

/// Called only at the projection boundary. Hidden wires leave the hit-test scene,
/// while the full graph retains authoring, tracing and table identities.
pub(super) fn refresh(state: &mut UsdCanvasSessionState) {
    let full = full_scene(state);
    let mut ports = Vec::new();
    for (id, node) in full.nodes() {
        let Some(data) = node.data.downcast_ref::<UsdPrimNodeData>() else {
            continue;
        };
        let Some(path) = node.origin.as_ref() else {
            continue;
        };
        for port in node
            .ports
            .iter()
            .filter(|p| !p.id.as_str().starts_with('~'))
        {
            ports.push(InterfacePort {
                endpoint: PortRef {
                    node: *id,
                    port: port.id.clone(),
                },
                key: data.view_key.clone(),
                path: path.clone(),
                name: port.id.as_str().into(),
                kind: port.kind.as_str().into(),
                usd_type: data.port_types.get(port.id.as_str()).cloned(),
            });
        }
    }
    ports.sort_by(|a, b| (&a.path, &a.kind, &a.name).cmp(&(&b.path, &b.kind, &b.name)));
    let rows: Vec<_> = full
        .edges()
        .filter_map(|(id, edge)| {
            let (source, source_port) = super::groups::endpoint(full, &edge.from).ok()?;
            let (target, target_port) = super::groups::endpoint(full, &edge.to).ok()?;
            let source_path = source.origin.as_ref()?.clone();
            let target_path = target.origin.as_ref()?.clone();
            let kind = edge.data.downcast_ref::<super::UsdWireData>()?.kind;
            Some(BindingRow {
                id: *id,
                from: edge.from.clone(),
                to: edge.to.clone(),
                source: format!("{source_path}.{source_port}"),
                target: format!("{target_path}.{target_port}"),
                local: projection::is_local_binding(full, edge),
                kind,
            })
        })
        .collect();
    let hidden: Vec<_> = rows
        .iter()
        .filter(|row| row.local && !state.workspace.show_local_wires)
        .filter(|row| {
            full.node(row.from.node)
                .and_then(|n| n.data.downcast_ref::<UsdPrimNodeData>())
                .is_some_and(|data| data.local_bindings_as_rows)
        })
        .map(|row| row.id)
        .collect();
    state.workspace.local_count = rows.iter().filter(|row| row.local).count();
    state.workspace.hidden_local_count = hidden.len();
    state.workspace.rows = rows;
    state.workspace.ports = ports;
    state.workspace.model_ports.clear();
    for (index, port) in state.workspace.ports.iter().enumerate() {
        state
            .workspace
            .model_ports
            .entry(port.path.clone())
            .or_default()
            .push(index);
    }
    state.workspace.peers.clear();
    for (index, row) in state.workspace.rows.iter().enumerate() {
        state
            .workspace
            .peers
            .entry((row.from.node, row.from.port.clone()))
            .or_default()
            .push(index);
        if row.from != row.to {
            state
                .workspace
                .peers
                .entry((row.to.node, row.to.port.clone()))
                .or_default()
                .push(index);
        }
    }
    for id in hidden {
        state.canvas.scene.remove_edge(id);
        state
            .canvas
            .selection
            .remove(lunco_canvas::SelectItem::Edge(id));
    }
}

/// Most bindings of one list; a longer one asks for a closer text.
const LISTED: usize = 200;

/// Show the model of the selected node, or else the one shown before.
pub(super) fn settle_model(state: &mut UsdCanvasSessionState) {
    let selected = super::inspection::selected_node(state)
        .and_then(|id| state.canvas.scene.node(id))
        .and_then(|node| node.origin.clone());
    let models = &state.workspace.model_ports;
    let known = |path: &String| models.contains_key(path);
    let model = selected
        .filter(known)
        .or_else(|| Some(state.workspace.model.clone()).filter(known))
        .or_else(|| Some(state.diagram_root.clone()).filter(known))
        .or_else(|| models.keys().next().cloned());
    state.workspace.model = model.unwrap_or_default();
}

/// The ports of one model with their values and connections.
pub(super) fn interface_rows(
    rows: &mut Rows,
    state: &UsdCanvasSessionState,
    view_id: u64,
    wanted: &mut Vec<String>,
) {
    let workspace = &state.workspace;
    if !rows.section("model", "Model", true) {
        return;
    }
    if workspace.model_ports.is_empty() {
        rows.note("No prim of this system has ports.");
        return;
    }
    let first_key = |ports: &Vec<usize>| {
        ports
            .first()
            .map(|index| workspace.ports[*index].key.clone())
    };
    let keys: BTreeMap<String, String> = workspace
        .model_ports
        .iter()
        .filter_map(|(path, ports)| Some((path.clone(), first_key(ports)?)))
        .collect();
    let paths: Vec<_> = keys
        .keys()
        .map(|path| (path.clone(), path.clone()))
        .collect();
    rows.choice(
        "model",
        "Model",
        &workspace.model,
        paths,
        move |ctx, path| {
            super::edit_state(ctx, view_id, |state| {
                state.canvas.selection.clear();
                state.workspace.model = path.to_owned();
            });
            if let Some(key) = keys.get(path).cloned() {
                ctx.trigger(navigation::SelectConnectionElement {
                    view_id,
                    key,
                    port: None,
                    reveal: true,
                });
            }
        },
    );
    let shown = full_scene(state).nodes().find_map(|(_, node)| {
        let data = node.data.downcast_ref::<UsdPrimNodeData>()?;
        (node.origin.as_deref() == Some(workspace.model.as_str()) && !data.programs.is_empty())
            .then_some((node, data))
    });
    if let Some((node, data)) = shown {
        rows.heading(&node.label);
        for program in &data.programs {
            if let Some(issue) = &program.issue {
                rows.problem(format!("{}: {issue}", program.backend));
                continue;
            }
            let (key, program_path) = (data.view_key.clone(), program.path.clone());
            rows.hint(&program.source).action(
                &format!("edit {}", program.path),
                &format!("Edit {} model", program.backend),
                move |ctx| {
                    ctx.trigger(navigation::OpenConnectionNode {
                        view_id,
                        key: key.clone(),
                        program_path: Some(program_path.clone()),
                    });
                },
            );
        }
    }
    for (kind, title) in [
        ("input", "Inputs"),
        ("output", "Outputs"),
        ("acausal", "Physical connectors"),
    ] {
        let ports = workspace
            .model_ports
            .get(&workspace.model)
            .into_iter()
            .flatten();
        let ports: Vec<_> = ports
            .map(|index| &workspace.ports[*index])
            .filter(|port| port.kind == kind)
            .collect();
        if ports.is_empty() && kind == "acausal" {
            continue;
        }
        if !rows.section(kind, &format!("{title} ({})", ports.len()), true) {
            continue;
        }
        if ports.is_empty() {
            rows.note("None in this scope");
        }
        for port in ports {
            port_rows(rows, state, view_id, port, wanted);
        }
    }
}

fn port_rows(
    rows: &mut Rows,
    state: &UsdCanvasSessionState,
    view_id: u64,
    port: &InterfacePort,
    wanted: &mut Vec<String>,
) {
    let name = &port.name;
    let identity = format!("{}.{name}", port.path);
    rows.heading(super::captions::endpoint(name, None));
    if let Some(usd_type) = &port.usd_type {
        rows.value(&format!("type {name}"), "USD type", usd_type);
    }
    if state.workspace.live_values {
        wanted.push(identity.clone());
    }
    if let Some(sample) = state.activity.ports.get(&identity) {
        rows.value(&format!("value {name}"), "Value", sample.display());
    }
    let peers = state
        .workspace
        .peers
        .get(&(port.endpoint.node, port.endpoint.port.clone()));
    let peers = peers.map(Vec::as_slice).unwrap_or_default();
    let Some(row) = peers.first().map(|index| &state.workspace.rows[*index]) else {
        rows.note(if port.kind == "input" {
            "No authored connection"
        } else {
            "No authored consumer"
        });
        return connect_row(rows, state, view_id, port, identity);
    };
    let (label, peer) = if row.from == port.endpoint {
        ("To", &row.target)
    } else {
        ("From", &row.source)
    };
    let more = match peers.len() {
        1 => String::new(),
        count => format!(" and {} more", count - 1),
    };
    let local = if row.local { " · same prim" } else { "" };
    rows.value(
        &format!("peer {name}"),
        label,
        format!("{peer}{more}{local}"),
    );
    let filter = identity.clone();
    rows.action(&format!("inspect {name}"), "Inspect bindings", move |ctx| {
        show_bindings(ctx, view_id, &filter, None);
    });
    connect_row(rows, state, view_id, port, identity);
}

fn connect_row(
    rows: &mut Rows,
    state: &UsdCanvasSessionState,
    view_id: u64,
    port: &InterfacePort,
    identity: String,
) {
    if state.doc.is_none() {
        return;
    }
    let from = port.binding_endpoint();
    rows.action(&format!("connect {}", port.name), "Connect…", move |ctx| {
        show_bindings(ctx, view_id, &identity, Some(from.clone()));
    });
}

/// Open the bindings of one port, and a new one that starts there.
fn show_bindings(ctx: &mut PanelCtx, view_id: u64, filter: &str, from: Option<BindingEndpoint>) {
    super::edit_state(ctx, view_id, |state| {
        if from.is_some() {
            state.workspace.draft = Some(BindingDraft {
                from,
                ..BindingDraft::new(state.generation)
            });
        }
        state.workspace.filter = filter.to_owned();
        state.workspace.local_only = false;
        state.workspace.mode = Presentation::Bindings;
    });
}

/// The binding that is being made or changed.
fn draft_rows(rows: &mut Rows, state: &UsdCanvasSessionState, view_id: u64) {
    let editing = state
        .workspace
        .draft
        .as_ref()
        .is_some_and(|draft| draft.previous.is_some());
    if !rows.section(
        "draft",
        if editing {
            "Edit binding"
        } else {
            "Connect ports"
        },
        true,
    ) {
        return;
    }
    if state.doc.is_none() {
        rows.note("Use Edit connections to author this source document.");
        return;
    }
    let edit = move |change: fn(&mut BindingDraft, &str, &[InterfacePort])| {
        move |ctx: &mut PanelCtx, value: &str| {
            super::edit_state(ctx, view_id, |state| {
                let workspace = &mut state.workspace;
                if let Some(draft) = &mut workspace.draft {
                    change(draft, value, &workspace.ports);
                }
            });
        }
    };
    let close = move |ctx: &mut PanelCtx| {
        super::edit_state(ctx, view_id, |state| state.workspace.draft = None);
    };
    let Some(draft) = &state.workspace.draft else {
        rows.action("new", "New connection", move |ctx| {
            super::edit_state(ctx, view_id, |state| {
                state.workspace.draft = Some(BindingDraft::new(state.generation));
            });
        });
        return;
    };
    // The draft keeps the generation it was started on.
    if draft.generation != state.generation {
        rows.problem("The USD source changed. Start a new binding edit to use the current source.");
        rows.action("dismiss", "Dismiss", close);
        return;
    }
    let scene = full_scene(state);
    let key = |endpoint: &BindingEndpoint| format!("{}.{}", endpoint.key, endpoint.port);
    let option = |port: &InterfacePort| {
        (
            key(&port.binding_endpoint()),
            format!("{} · {}", port.path, port.name),
        )
    };
    rows.choice(
        "from",
        "Port",
        &draft.from.as_ref().map(key).unwrap_or_default(),
        state.workspace.ports.iter().map(option),
        edit(|draft, value, ports| {
            draft.from = endpoint_named(ports, value);
            draft.to = None;
        }),
    );
    let source = draft
        .from
        .as_ref()
        .and_then(|from| from.resolve(scene).ok());
    if let Some(source) = &source {
        let fits = |port: &&InterfacePort| {
            super::validate_connection(scene, source, &port.endpoint).is_ok()
        };
        rows.choice(
            "to",
            "Connect to",
            &draft.to.as_ref().map(key).unwrap_or_default(),
            state.workspace.ports.iter().filter(fits).map(option),
            edit(|draft, value, ports| draft.to = endpoint_named(ports, value)),
        );
    }
    rows.flag(
        "replace",
        "Replace existing sources",
        draft.replace_sources,
        move |ctx, value| {
            super::edit_state(ctx, view_id, |state| {
                if let Some(draft) = &mut state.workspace.draft {
                    draft.replace_sources = value;
                }
            });
        },
    );
    match (&draft.from, &draft.to) {
        (Some(from), Some(to)) => {
            let valid = from
                .resolve(scene)
                .and_then(|from| super::validate_connection(scene, &from, &to.resolve(scene)?));
            if let Err(error) = valid {
                rows.problem(error);
            } else {
                let (from, to) = (from.clone(), to.clone());
                let (parent_gen, previous) = (draft.generation, draft.previous.clone());
                let replace_sources = draft.replace_sources;
                let label = if editing { "Apply edit" } else { "Connect" };
                rows.action("apply", label, move |ctx| {
                    ctx.trigger(ApplyConnectionBinding {
                        view_id,
                        parent_gen,
                        from: from.clone(),
                        to: to.clone(),
                        previous: previous.clone(),
                        replace_sources,
                    });
                    close(ctx);
                });
            }
        }
        _ => rows.note("Choose both ports."),
    }
    rows.action("cancel", "Cancel", close);
}

fn endpoint_named(ports: &[InterfacePort], value: &str) -> Option<BindingEndpoint> {
    let mut ports = ports.iter().map(InterfacePort::binding_endpoint);
    ports.find(|end| format!("{}.{}", end.key, end.port) == value)
}

pub(super) fn binding_rows(
    rows: &mut Rows,
    state: &UsdCanvasSessionState,
    view_id: u64,
    now: f64,
    wanted: &mut Vec<String>,
) {
    draft_rows(rows, state, view_id);
    if !rows.section("bindings", "Bindings", true) {
        return;
    }
    let workspace = &state.workspace;
    rows.text(
        "filter",
        "Find endpoint",
        &workspace.filter,
        move |ctx, text| {
            super::edit_state(ctx, view_id, |state| {
                state.workspace.filter = text.to_owned()
            });
        },
    );
    rows.flag(
        "local",
        "Same prim only",
        workspace.local_only,
        move |ctx, value| {
            super::edit_state(ctx, view_id, |state| state.workspace.local_only = value);
        },
    );
    let needle = workspace.filter.to_lowercase();
    let listed: Vec<_> = workspace
        .rows
        .iter()
        .filter(|row| !workspace.local_only || row.local)
        .filter(|row| {
            needle.is_empty()
                || row.source.to_lowercase().contains(&needle)
                || row.target.to_lowercase().contains(&needle)
        })
        .collect();
    if listed.is_empty() {
        rows.note("No binding matches");
    }
    if listed.len() > LISTED {
        rows.note(format!(
            "The first {LISTED} of {}. Type more of the name.",
            listed.len()
        ));
    }
    let mut seen = HashMap::<(&str, &str), usize>::new();
    for row in listed.into_iter().take(LISTED) {
        let repeated = seen.entry((&row.source, &row.target)).or_default();
        *repeated += 1;
        let id = format!("{} > {} #{repeated}", row.source, row.target);
        let status = state.activity.status(state.doc.is_some(), row);
        let kind = match row.kind {
            _ if row.local => "Same prim",
            projection::WireKind::Dataflow => "Signal",
            projection::WireKind::Acausal => "Acausal",
            projection::WireKind::Joint => "Joint",
        };
        let failure = state.activity.failure(row);
        let title = format!("{} → {}", row.source, row.target);
        if !rows.section(&id, &title, failure.is_some()) {
            continue;
        }
        rows.value("kind", kind, lunco_core::humanize_identifier(status));
        if let Some(failure) = failure {
            rows.problem(failure);
        }
        if workspace.live_values && state.doc.is_none() {
            wanted.extend([row.source.clone(), row.target.clone()]);
            let shown = |key| {
                let sample = state.activity.ports.get(key);
                sample.map_or_else(|| "No sample".to_owned(), |sample| sample.display())
            };
            let changing = state
                .activity
                .animating(row, now, workspace.animate_changes);
            rows.value(
                "live",
                if changing {
                    "Value (changing)"
                } else {
                    "Value"
                },
                format!("{} → {}", shown(&row.source), shown(&row.target)),
            );
        }
        if state.doc.is_some() && row.kind != projection::WireKind::Joint {
            edit_rows(rows, view_id, row.id);
        }
    }
}

fn edit_rows(rows: &mut Rows, view_id: u64, id: EdgeId) {
    rows.action("edit", "Edit", move |ctx| {
        super::edit_state(ctx, view_id, |state| {
            let scene = full_scene(state);
            let pair = scene
                .edge(id)
                .ok_or_else(|| "The binding is no longer present".to_owned())
                .and_then(|edge| BindingPair::capture(scene, &edge.from, &edge.to));
            match pair {
                Ok(pair) => {
                    state.workspace.draft = Some(BindingDraft::edit(state.generation, pair));
                }
                Err(error) => state.last_error = Some(error),
            }
        });
    });
    rows.action("disconnect", "Disconnect", move |ctx| {
        let mut planned = None;
        super::edit_state(ctx, view_id, |state| {
            let events = |_: &Scene| Ok(vec![SceneEvent::EdgeDeleted { id }]);
            match super::edits::plan(state, full_scene(state), "Disconnect USD ports", events) {
                Ok(edit) => planned = Some(edit),
                Err(error) => state.last_error = Some(error),
            }
        });
        if let Some(edit) = planned {
            ctx.trigger(edit);
        }
    });
}
