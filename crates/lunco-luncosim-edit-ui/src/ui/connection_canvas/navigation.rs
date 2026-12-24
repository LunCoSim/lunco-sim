//! Policy-driven navigation reuses USD scope and existing source document owners.
use super::{UsdCanvasState, projection::UsdPrimNodeData, view_files::state_for};
use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::{Ack, OpId};
use lunco_hooks::{
    HookValue, RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeRoute,
};
use lunco_usd_bevy_stage::{UsdStageAsset, canonical::CanonicalStages};

const OPEN_HOOK: &str = "diagram.open.plan";
/// Pending framing resolves against the current graph once the diagram's size is known.
pub(super) enum FrameTarget {
    System,
    Node(String),
    Viewport(lunco_canvas::Pos, f32),
}

/// Transient navigation keeps view identity and viewport separate from authored USD.
pub(super) struct NavigationEntry {
    scope: String,
    view: String,
    descendants: bool,
    center: lunco_canvas::Pos,
    zoom: f32,
}

impl super::UsdCanvasSessionState {
    /// The area of a card, or of the members of an expanded group.
    pub(super) fn bounds_of(&self, key: &str) -> Option<lunco_canvas::Rect> {
        let mut nodes = self.canvas.scene.nodes();
        nodes
            .find(|(_, node)| super::projection::diagram_key(node) == Some(key))
            .map(|(_, node)| node.rect)
            .or_else(|| {
                self.group_plan
                    .iter()
                    .find(|group| group.key() == key)?
                    .rect
            })
    }

    pub(super) fn navigate(&mut self, scope: String) {
        if self.diagram_root == scope {
            return;
        }
        self.navigation_history.push(NavigationEntry {
            scope: self.diagram_root.clone(),
            view: self.selected_view.clone(),
            descendants: self.include_descendants,
            center: self.canvas.viewport.center,
            zoom: self.canvas.viewport.zoom,
        });
        self.navigation_restore = None;
        self.diagram_root = scope;
        self.rebuild_view();
    }
}

/// Navigate to a composed USD scope, or restore the previous view and viewport.
#[Command(default, window)]
pub struct NavigateConnectionDiagram {
    pub view_id: u64,
    pub scope: Option<String>,
    pub back: bool,
}

#[on_command(NavigateConnectionDiagram)]
fn navigate_diagram(
    trigger: On<NavigateConnectionDiagram>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let state = state_for(&mut views, cmd.view_id)?;
    if cmd.back {
        if cmd.scope.is_some() {
            return Err("Back cannot also specify a scope".into());
        }
        let entry = state.navigation_history.pop().ok_or("No previous system")?;
        state.diagram_root = entry.scope;
        state.selected_view = entry.view;
        state.include_descendants = entry.descendants;
        state.rebuild_view();
        state.navigation_restore = Some((entry.center, entry.zoom));
        state.frame_request = Some(FrameTarget::Viewport(entry.center, entry.zoom));
    } else {
        let scope = cmd.scope.as_ref().ok_or("Navigation needs a USD scope")?;
        if !state.diagram_roots.contains(scope) {
            return Err("Requested USD scope does not exist".into());
        }
        state.navigate(scope.clone());
    }
    state.last_error = None;
    Ok(Ack::new(OpId::new()))
}

/// Select an exact card or authored port; reveal can navigate to a hidden prim's parent.
#[Command(default, window)]
pub struct SelectConnectionElement {
    pub view_id: u64,
    pub key: String,
    pub port: Option<String>,
    pub reveal: bool,
}

#[on_command(SelectConnectionElement)]
fn select_element(
    trigger: On<SelectConnectionElement>,
    mut views: ResMut<UsdCanvasState>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let preview = views.preview_of(cmd.view_id);
    let state = state_for(&mut views, cmd.view_id)?;
    if cmd.reveal {
        if let Some(id) = state
            .group_plan
            .iter()
            .find(|g| g.collapsed && g.members.contains(&cmd.key))
            .map(|g| g.id.clone())
        {
            super::groups::edit(state, |view| {
                view.collapsed_groups.remove(&id);
                Ok(())
            })?;
        }
    }
    let source = state.source_nodes.iter().find(|node| node.path == cmd.key);
    let visible = state
        .canvas
        .scene
        .nodes()
        .any(|(_, node)| super::projection::diagram_key(node) == Some(cmd.key.as_str()));
    if !visible {
        if !cmd.reveal {
            return Err("Diagram card is absent from the current view".into());
        }
        let node = source.ok_or("USD prim is absent from the source")?;
        if let Some(port) = &cmd.port {
            if !node.port_types.contains_key(port) && !node.referenced_ports.contains(port) {
                return Err("USD port is absent from the source".into());
            }
        }
        let parent = cmd
            .key
            .rsplit_once('/')
            .map(|(parent, _)| if parent.is_empty() { "/" } else { parent })
            .ok_or("USD prim lacks a parent")?;
        state.navigate(parent.into());
    }
    let (id, node) = state
        .canvas
        .scene
        .nodes()
        .find(|(_, node)| super::projection::diagram_key(node) == Some(cmd.key.as_str()))
        .ok_or("Diagram card is absent from the current view")?;
    let id = *id;
    let origin = node.origin.clone();
    if let Some(port) = &cmd.port {
        if !node
            .ports
            .iter()
            .any(|candidate| candidate.id.as_str() == port)
        {
            return Err("USD port is absent from the diagram card".into());
        }
        let endpoint = lunco_canvas::PortRef {
            node: id,
            port: lunco_canvas::PortId::new(port),
        };
        state.canvas.selection.set_port(endpoint);
    } else {
        state
            .canvas
            .selection
            .set(lunco_canvas::SelectItem::Node(id));
    }
    if let Some(path) = origin {
        state.select_prim(preview, path, &mut commands);
    }
    if cmd.reveal {
        state.frame_request = Some(FrameTarget::Node(cmd.key.clone()));
    }
    state.last_error = None;
    Ok(Ack::new(OpId::new()))
}

/// Lay the current system out again by policy; saved positions stay.
#[Command(default, window)]
pub struct ArrangeConnectionDiagram {
    pub view_id: u64,
}

#[on_command(ArrangeConnectionDiagram)]
fn arrange_diagram(
    trigger: On<ArrangeConnectionDiagram>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    state_for(&mut views, trigger.view_id)?.rebuild_view();
    Ok(Ack::new(OpId::new()))
}

/// Frame the complete Connections system, or center a card at its natural scale.
#[Command(default, window)]
pub struct FrameConnectionDiagram {
    pub view_id: u64,
    /// Exact current view key; omitted fits the complete system.
    pub key: Option<String>,
}

#[on_command(FrameConnectionDiagram)]
fn frame_diagram(
    trigger: On<FrameConnectionDiagram>,
    mut views: ResMut<UsdCanvasState>,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let state = state_for(&mut views, cmd.view_id)?;
    if let Some(key) = &cmd.key {
        if state.bounds_of(key).is_none() {
            let error = "Diagram card is absent from the current view";
            state.last_error = Some(error.into());
            return Err(error.into());
        }
        state.frame_request = Some(FrameTarget::Node(key.clone()));
    } else {
        state.frame_request = Some(FrameTarget::System);
    }
    state.last_error = None;
    Ok(Ack::new(OpId::new()))
}
lunco_hooks::declare_hook! {
    id: OPEN_HOOK,
    owner: "lunco-luncosim-edit-ui",
    description: "Choose USD scope or attached source navigation from immutable diagram facts.",
    signature: [facts: Map], output: Map, deterministic: true, required: false, installable: true,
}

/// Open a diagram card's USD internals or attached source according to authored policy;
/// a group's key expands the group, or folds it when it is expanded.
#[Command(default, window)]
pub struct OpenConnectionNode {
    pub view_id: u64,
    /// Stable node key returned by InspectConnectionDiagram.
    pub key: String,
    /// Exact attached program prim to open; omitted opens the card's topology or own model.
    pub program_path: Option<String>,
}

#[on_command(OpenConnectionNode)]
fn open_node(
    trigger: On<OpenConnectionNode>,
    mut views: ResMut<UsdCanvasState>,
    asset_server: Res<AssetServer>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    hooks: Res<lunco_hooks::HookRegistry>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    let state = state_for(&mut views, cmd.view_id)?;
    let group = state.group_plan.iter().find(|group| group.key() == cmd.key);
    if let Some((id, collapsed)) = group.map(|group| (group.id.clone(), group.collapsed)) {
        return super::groups::edit(state, |view| {
            if collapsed {
                view.collapsed_groups.remove(&id);
            } else {
                view.collapsed_groups.insert(id);
            }
            Ok(())
        });
    }
    let result = (|| -> Result<Ack, String> {
        let node = state
            .canvas
            .scene
            .nodes()
            .find(|(_, node)| super::projection::diagram_key(node) == Some(cmd.key.as_str()))
            .map(|(_, node)| node)
            .ok_or("Diagram card is absent from the current view")?;
        let path = node
            .origin
            .clone()
            .ok_or("Diagram card has no USD origin")?;
        let data = node
            .data
            .downcast_ref::<UsdPrimNodeData>()
            .ok_or("Diagram card has no typed USD facts")?;
        let selected_path = cmd.program_path.as_deref().unwrap_or(&path);
        if cmd.program_path.is_some()
            && !data
                .programs
                .iter()
                .any(|program| program.path == selected_path)
        {
            return Err("Selected program is absent from the diagram card".into());
        }
        let programs: Vec<_> = data
            .programs
            .iter()
            .filter(|program| program.path == selected_path)
            .cloned()
            .collect();
        let has_children = state.has_children(&path);
        let facts = HookValue::map([
            (
                "intent",
                HookValue::str(if cmd.program_path.is_some() {
                    "program"
                } else {
                    "node"
                }),
            ),
            ("path", HookValue::str(&path)),
            ("has_children", HookValue::Bool(has_children)),
            (
                "programs",
                HookValue::Array(
                    programs
                        .iter()
                        .map(|program| {
                            HookValue::map([
                                ("source", HookValue::str(&program.source)),
                                ("backend", HookValue::str(&program.backend)),
                                ("valid", HookValue::Bool(program.issue.is_none())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]);
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::application(RuntimeCycle::Visualization)),
            phase: RuntimePhase::Preparation,
            clock: RuntimeClock::None,
            time_seconds: None,
            delta_seconds: None,
            sequence: None,
            producer: None,
        };
        let plan = hooks
            .invoke_with_context(OPEN_HOOK, &[facts], context)
            .ok_or("Diagram navigation policy is unavailable")?
            .map_err(|error| error.to_string())?;
        if let Some(error) = plan.get("error").and_then(HookValue::as_str) {
            return Err(error.into());
        }
        match plan.get("action").and_then(HookValue::as_str) {
            Some("scope") => {
                if path != state.diagram_root {
                    state.navigate(path);
                }
            }
            Some(action @ ("modelica" | "source")) => {
                let source = plan
                    .get("source")
                    .and_then(HookValue::as_str)
                    .ok_or("Navigation plan lacks source")?;
                let program = programs
                    .iter()
                    .find(|program| program.source == source && program.issue.is_none())
                    .ok_or("Navigation plan selected an unavailable attached source")?;
                if action == "modelica" {
                    if program.backend != "Modelica" {
                        return Err(
                            "Navigation plan selected a non-Modelica program for its schema editor"
                                .into(),
                        );
                    }
                    let stage = state
                        .stage_id
                        .ok_or("The program's USD stage is unavailable")?;
                    let prepared = stages
                        .get(stage)
                        .and_then(|asset| canonical.native_asset_paths_for(stage, asset));
                    let asset = lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                        &asset_server,
                        stage,
                        source,
                        roots.as_deref(),
                        prepared,
                    )
                    .map_err(|error| {
                        format!("Cannot resolve Modelica source `{source}`: {error}")
                    })?;
                    let source =
                        lunco_assets_core::asset_path::source_uri(&asset, roots.as_deref())
                            .map_err(|error| {
                                format!("Cannot open Modelica source `{source}`: {error}")
                            })?;
                    commands.trigger(lunco_modelica_ui_core::OpenModelicaSource {
                        source,
                        class: program.modelica_class.clone(),
                    });
                } else {
                    commands.trigger(lunco_workbench_core::source::OpenSourceView {
                        asset_path: source.into(),
                    });
                }
            }
            _ => return Err("Navigation policy returned an invalid action".into()),
        }
        Ok(Ack::new(OpId::new()))
    })();
    match &result {
        Ok(_) => state.last_error = None,
        Err(error) => {
            warn!("[diagram-open] {error}");
            state.last_error = Some(error.clone());
        }
    }
    result
}
register_commands!(
    open_node,
    frame_diagram,
    arrange_diagram,
    navigate_diagram,
    select_element
);
pub(super) fn init(app: &mut App) {
    register_all_commands(app);
}
