//! What the user does in the diagram, as commands on the rows' keys.
use super::publish::{DiagramFeed, GROUP_HEADER, GROUP_MARGIN, Selected, wire_keys};
use super::view_files::state_for;
use super::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::diagram_view::DiagramPosition;
use lunco_doc::{Ack, OpId};

/// Where one card or group frame of the diagram was moved.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovedConnectionNode {
    /// Node key returned by InspectConnectionDiagram, or a group's key.
    pub key: String,
    /// New top left corner, in diagram units.
    pub x: f64,
    pub y: f64,
}

/// Move cards and groups of the selected named view in one layout undo step.
#[Command(default, window)]
pub struct MoveConnectionNodes {
    /// Exact view identity returned by InspectConnectionDiagram.
    pub view_id: u64,
    /// A group takes its members along; they need no entry of their own.
    pub nodes: Vec<MovedConnectionNode>,
}

/// Connect two ports of the diagram in the edited USD document.
#[Command(default, window)]
pub struct ConnectConnectionPorts {
    pub view_id: u64,
    /// `<node key>.<port name>`; the USD validator resolves the direction.
    pub from: String,
    pub to: String,
}

/// Remove connections, and prims with what feeds them, from the edited USD document.
#[Command(default, window)]
pub struct DeleteConnectionElements {
    pub view_id: u64,
    /// Node keys returned by InspectConnectionDiagram.
    pub nodes: Vec<String>,
    /// Connections as `<source key>.<port> > <target key>.<port>`.
    pub wires: Vec<String>,
}

/// Select cards, connections or one port of the diagram, and nothing else.
#[Command(default, window)]
pub struct SelectConnectionElements {
    pub view_id: u64,
    pub nodes: Vec<String>,
    /// Connections as `<source key>.<port> > <target key>.<port>`.
    pub wires: Vec<String>,
    /// `<node key>.<port name>`.
    pub port: Option<String>,
}

fn node_id(scene: &Scene, key: &str) -> Option<NodeId> {
    let mut nodes = scene.nodes();
    nodes
        .find(|(_, node)| projection::diagram_key(node) == Some(key))
        .map(|(id, _)| *id)
}

fn port_ref(scene: &Scene, text: &str) -> Result<PortRef, String> {
    scene
        .nodes()
        .find_map(|(id, node)| {
            let name = text
                .strip_prefix(projection::diagram_key(node)?)?
                .strip_prefix('.')?;
            let port = node.ports.iter().find(|port| port.id.as_str() == name)?;
            Some(PortRef {
                node: *id,
                port: port.id.clone(),
            })
        })
        .ok_or_else(|| format!("Port `{text}` is absent from the current view"))
}

/// The moved cards by key. A group frame is drawn around its members, so its
/// corner is not theirs.
fn positions(
    state: &UsdCanvasSessionState,
    moved: &[MovedConnectionNode],
) -> Result<Vec<(String, DiagramPosition)>, String> {
    let full = workspace::full_scene(state);
    let mut positions = std::collections::BTreeMap::new();
    let mut in_groups = BTreeSet::new();
    for node in moved {
        let Some(group) = state
            .group_plan
            .iter()
            .find(|group| group.key() == node.key)
        else {
            continue;
        };
        let rect = group.rect.ok_or("The group is not shown")?;
        let [left, top] = if group.collapsed {
            [0.0; 2]
        } else {
            [GROUP_MARGIN, GROUP_HEADER]
        };
        let dx = node.x + f64::from(left) - f64::from(rect.min.x);
        let dy = node.y + f64::from(top) - f64::from(rect.min.y);
        in_groups.extend(&group.members);
        positions.extend(groups::displaced(state, group, dx, dy)?);
    }
    for node in moved {
        if state.group_plan.iter().any(|group| group.key() == node.key)
            || in_groups.contains(&node.key)
        {
            continue;
        }
        node_id(full, &node.key).ok_or_else(|| {
            format!(
                "Diagram card `{}` is absent from the current view",
                node.key
            )
        })?;
        positions.insert(
            node.key.clone(),
            DiagramPosition {
                x: node.x,
                y: node.y,
            },
        );
    }
    let limit = f64::from(f32::MAX);
    for (key, at) in &positions {
        if !(at.x.abs() <= limit && at.y.abs() <= limit) {
            return Err(format!(
                "The position of `{key}` exceeds the rendering range"
            ));
        }
    }
    Ok(positions.into_iter().collect())
}

/// Report the result where the user made the edit, and take a refused one back.
fn settle(state: &mut UsdCanvasSessionState, feed: &mut DiagramFeed, result: &Result<Ack, String>) {
    state.last_error = result.as_ref().err().cloned();
    if result.is_err() {
        feed.edition = feed.edition.wrapping_add(1);
    }
}

#[on_command(MoveConnectionNodes)]
fn move_nodes(
    trigger: On<MoveConnectionNodes>,
    mut views: ResMut<UsdCanvasState>,
    mut feed: ResMut<DiagramFeed>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let state = state_for(&mut views, request.view_id)?;
    let result = positions(state, &request.nodes).and_then(|positions| {
        // Only places change, so the layout policy is not asked again.
        let ack = groups::store(state, |view| {
            view.positions.extend(positions);
            Ok(())
        })?;
        state.restore_placements();
        Ok(ack)
    });
    settle(state, &mut feed, &result);
    result
}

/// The USD edit for what the user did, if the source can be edited.
pub(super) fn plan(
    state: &UsdCanvasSessionState,
    scene: &Scene,
    label: &str,
    events: impl FnOnce(&Scene) -> Result<Vec<SceneEvent>, String>,
) -> Result<lunco_usd_core::commands::ApplyUsdOps, String> {
    let doc_id = state
        .doc
        .ok_or("Choose Edit connections before changing a connection")?;
    let target = state
        .edit_target
        .as_ref()
        .ok_or("No writable USD document target")?;
    let events = events(scene)?;
    let origins = scene
        .nodes()
        .filter(|(_, node)| {
            let data = node.data.downcast_ref::<UsdPrimNodeData>();
            data.is_some_and(|data| data.boundary.is_none())
        })
        .filter_map(|(id, node)| Some((*id, node.origin.clone()?)))
        .collect();
    let sinks = scene
        .edges()
        .filter_map(|(id, _)| Some((*id, edge_sink(scene, *id)?)))
        .collect();
    Ok(lunco_usd_core::commands::ApplyUsdOps {
        doc_id,
        parent_gen: Some(state.generation),
        label: label.to_owned(),
        ops: build_ops(scene, &origins, &sinks, &events, target)?,
    })
}

#[on_command(ConnectConnectionPorts)]
fn connect_ports(
    trigger: On<ConnectConnectionPorts>,
    mut views: ResMut<UsdCanvasState>,
    mut feed: ResMut<DiagramFeed>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let request = trigger.event();
    let state = state_for(&mut views, request.view_id)?;
    let result = plan(state, &state.canvas.scene, "Connect USD ports", |scene| {
        let from = port_ref(scene, &request.from)?;
        let to = port_ref(scene, &request.to)?;
        Ok(vec![SceneEvent::EdgeCreated {
            from,
            to,
            points: Vec::new(),
        }])
    })
    .map(|edit| {
        commands.trigger(edit);
        Ack::new(OpId::new())
    });
    settle(state, &mut feed, &result);
    result
}

#[on_command(DeleteConnectionElements)]
fn delete_elements(
    trigger: On<DeleteConnectionElements>,
    mut views: ResMut<UsdCanvasState>,
    mut feed: ResMut<DiagramFeed>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let request = trigger.event();
    let state = state_for(&mut views, request.view_id)?;
    let result = plan(
        state,
        &state.canvas.scene,
        "Delete USD connections",
        |scene| {
            let mut events = Vec::new();
            let mut removed = BTreeSet::new();
            for key in &request.nodes {
                let id = node_id(scene, key).ok_or_else(|| {
                    format!("Diagram card `{key}` is absent from the current view")
                })?;
                let orphaned_edges: Vec<_> = scene
                    .edges()
                    .filter(|(_, edge)| edge.from.node == id || edge.to.node == id)
                    .map(|(edge, _)| *edge)
                    .collect();
                removed.extend(orphaned_edges.iter().copied());
                events.push(SceneEvent::NodeDeleted { id, orphaned_edges });
            }
            let wires = wire_keys(scene);
            for key in &request.wires {
                let (id, _) = wires
                    .iter()
                    .find(|(_, wire)| wire == key)
                    .ok_or_else(|| format!("Connection `{key}` is absent from the current view"))?;
                if !removed.contains(id) {
                    events.push(SceneEvent::EdgeDeleted { id: *id });
                }
            }
            Ok(events)
        },
    )
    .map(|edit| {
        commands.trigger(edit);
        Ack::new(OpId::new())
    });
    settle(state, &mut feed, &result);
    result
}

#[on_command(SelectConnectionElements)]
fn select_elements(
    trigger: On<SelectConnectionElements>,
    mut views: ResMut<UsdCanvasState>,
    mut feed: ResMut<DiagramFeed>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let request = trigger.event();
    let preview = views.preview_of(request.view_id);
    let state = state_for(&mut views, request.view_id)?;
    let scene = &state.canvas.scene;
    let port = request
        .port
        .as_deref()
        .map(|port| port_ref(scene, port))
        .transpose()?;
    let wires = if request.wires.is_empty() {
        Vec::new()
    } else {
        wire_keys(scene)
    };
    let mut selection = Selection::default();
    // A group frame is no card of the graph; what it holds stays unselected.
    for id in request.nodes.iter().filter_map(|key| node_id(scene, key)) {
        selection.add(SelectItem::Node(id));
    }
    for (id, _) in wires.iter().filter(|(_, key)| request.wires.contains(key)) {
        selection.add(SelectItem::Edge(*id));
    }
    if let Some(port) = port {
        selection.set_port(port);
    }
    let first = selection.nodes().into_iter().next();
    let path = first
        .and_then(|id| scene.node(id))
        .and_then(|node| node.origin.clone());
    state.canvas.selection = selection;
    feed.reported(Selected {
        nodes: request.nodes.clone(),
        wires: request.wires.clone(),
        port: request.port.clone(),
    });
    if let Some(path) = path {
        state.select_prim(preview, path, &mut commands);
    }
    Ok(Ack::new(OpId::new()))
}

register_commands!(move_nodes, connect_ports, delete_elements, select_elements);
pub(super) fn init(app: &mut App) {
    register_all_commands(app);
}
