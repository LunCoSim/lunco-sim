//! The selection, its ports and connections, and the search as rows.
use super::{UsdCanvasSessionState, UsdPrimNodeData, navigation, projection};
use lunco_canvas::{EdgeId, NodeId, PortRef, Scene, SelectItem};
use lunco_ui::property_panel::Rows;
use lunco_workbench_core::PanelCtx;

pub(super) fn selected_node(state: &UsdCanvasSessionState) -> Option<NodeId> {
    let selection = &state.canvas.selection;
    selection
        .port()
        .map(|port| port.node)
        .or(match selection.primary() {
            Some(SelectItem::Node(id)) => Some(id),
            _ => None,
        })
}

/// `path.port` of an end, seen through a collapsed group.
fn endpoint_label(scene: &Scene, port: &PortRef) -> String {
    super::groups::endpoint(scene, port).map_or_else(
        |_| port.port.as_str().to_owned(),
        |(node, name)| format!("{}.{name}", node.origin.as_deref().unwrap_or(&node.label)),
    )
}

/// One connection: its state, its values and the way to both ends.
fn wire_rows(
    rows: &mut Rows,
    state: &UsdCanvasSessionState,
    view_id: u64,
    id: EdgeId,
    index: usize,
) {
    let scene = super::workspace::full_scene(state);
    let Some(edge) = scene.edge(id) else {
        return;
    };
    let kind = edge
        .data
        .downcast_ref::<projection::UsdWireData>()
        .map(|data| data.kind);
    rows.heading(match kind {
        Some(projection::WireKind::Dataflow) => "Causal →",
        Some(projection::WireKind::Acausal) => "Acausal ↔",
        _ => "Joint ↔",
    });
    if let Some(row) = state.workspace.rows.iter().find(|row| row.id == id) {
        let status = state.activity.status(state.doc.is_some(), row);
        rows.value(
            &format!("status {index}"),
            "Status",
            lunco_core::humanize_identifier(status),
        );
        if let Some(failure) = state.activity.failure(row) {
            rows.problem(failure);
        }
        for (label, key) in [("Source", &row.source), ("Target", &row.target)] {
            if let Some(sample) = state.activity.ports.get(key) {
                rows.value(&format!("{label} {index}"), label, sample.display());
            }
        }
    }
    for (end, endpoint) in [("from", &edge.from), ("to", &edge.to)] {
        let Ok((node, name)) = super::groups::endpoint(scene, endpoint) else {
            continue;
        };
        let Some(key) = projection::diagram_key(node) else {
            continue;
        };
        let (key, port) = (key.to_owned(), name.to_owned());
        rows.hint("Go to this port").action(
            &format!("{end} {index}"),
            &endpoint_label(scene, endpoint),
            move |ctx| {
                ctx.trigger(navigation::SelectConnectionElement {
                    view_id,
                    key: key.clone(),
                    port: Some(port.clone()),
                    reveal: true,
                });
            },
        );
    }
}

/// What is selected, with its ports and connections.
pub(super) fn selection_rows(rows: &mut Rows, state: &UsdCanvasSessionState, view_id: u64) {
    if !rows.section("selection", "Selection", true) {
        return;
    }
    if let Some(error) = &state.last_error {
        rows.problem(error);
    }
    match (selected_node(state), state.canvas.selection.primary()) {
        (Some(id), _) => node_rows(rows, state, view_id, id),
        (None, Some(SelectItem::Edge(id))) => wire_rows(rows, state, view_id, id, 0),
        _ => {
            rows.note("Select a prim, port or wire to trace its connections.");
            rows.note("Double-click a system to enter. Back restores your previous view.");
            rows.note(if state.doc.is_some() {
                "Drag ports to connect, or select a port and choose Connect to. Drop USD into \
                 space; drop a model or script onto its host prim."
            } else {
                "Scene browsing: node layout can move. Use Edit connections to author USD."
            });
        }
    }
}

fn node_rows(rows: &mut Rows, state: &UsdCanvasSessionState, view_id: u64, id: NodeId) {
    let Some(node) = state.canvas.scene.node(id) else {
        return;
    };
    let Some(data) = node.data.downcast_ref::<UsdPrimNodeData>() else {
        return;
    };
    rows.heading(&node.label);
    if let Some(group_id) = &data.group_id {
        let group = state.group_plan.iter().find(|group| &group.id == group_id);
        if let Some(group) = group {
            group_rows(rows, state, view_id, node, group);
        }
        return;
    }
    let path = node.origin.clone().unwrap_or_default();
    rows.value("path", "Prim", &path);
    rows.value("type", "Type", &data.type_name);
    let key = data.view_key.clone();
    rows.action("focus", "Focus", move |ctx| {
        let key = Some(key.clone());
        ctx.trigger(navigation::FrameConnectionDiagram { view_id, key });
    });
    let has_children = state.has_children(&path);
    if has_children && data.boundary.is_none() {
        rows.action("enter", "Enter system", move |ctx| {
            ctx.trigger(navigation::NavigateConnectionDiagram {
                view_id,
                scope: Some(path.clone()),
                back: false,
            });
        });
    }
    if !data.programs.is_empty() {
        rows.heading("Attached programs");
        for program in &data.programs {
            if let Some(issue) = &program.issue {
                rows.value(&program.path, &program.backend, &program.source);
                rows.problem(issue);
                continue;
            }
            let (key, program_path) = (data.view_key.clone(), program.path.clone());
            rows.hint(&program.source).action(
                &format!("open {}", program.path),
                &format!("Open {}", program.backend),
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
    rows.heading("Ports");
    let ports = || {
        node.ports
            .iter()
            .filter(|port| !port.id.as_str().starts_with('~'))
    };
    if ports().next().is_none() {
        rows.note("No authored ports");
        rows.note("Hierarchy and mounted geometry do not imply signal connections.");
    }
    let selected = state.canvas.selection.port();
    for port in ports() {
        let endpoint = PortRef {
            node: id,
            port: port.id.clone(),
        };
        let links = state.workspace.rows.iter();
        let count = links
            .filter(|row| row.from == endpoint || row.to == endpoint)
            .count();
        let name = port.id.as_str();
        let (key, chosen) = (data.view_key.clone(), name.to_owned());
        rows.action(
            &format!("port {name}"),
            &format!("{name} · {} · {count} links", port.kind),
            move |ctx| {
                ctx.trigger(navigation::SelectConnectionElement {
                    view_id,
                    key: key.clone(),
                    port: Some(chosen.clone()),
                    reveal: false,
                });
            },
        );
        if selected == Some(&endpoint) {
            if let Some(type_name) = data.port_types.get(name) {
                rows.value("port-type", "USD type", type_name);
            }
            if state.doc.is_some() {
                target_rows(rows, state, view_id, &endpoint);
            }
        }
    }
    rows.heading("Connected endpoints");
    let ends = |row: &&super::workspace::BindingRow| match selected {
        Some(port) => row.from == *port || row.to == *port,
        None => row.from.node == id || row.to.node == id,
    };
    for (index, row) in state.workspace.rows.iter().filter(ends).enumerate() {
        wire_rows(rows, state, view_id, row.id, index);
    }
}

/// A collapsed group: its members and the exact ends of its ports.
fn group_rows(
    rows: &mut Rows,
    state: &UsdCanvasSessionState,
    view_id: u64,
    node: &lunco_canvas::Node,
    group: &super::groups::Group,
) {
    rows.note(format!(
        "{} members · {} internal links · {} same-prim bindings",
        group.members.len(),
        group.internal_links,
        group.feedback_links
    ));
    let group_id = group.id.clone();
    rows.action("expand", "Expand group", move |ctx| {
        ctx.trigger(super::groups::SetConnectionGroupCollapsed {
            view_id,
            group_id: group_id.clone(),
            collapsed: false,
        });
    });
    let group_id = group.id.clone();
    rows.action("ungroup", "Ungroup", move |ctx| {
        ctx.trigger(super::groups::RemoveConnectionGroup {
            view_id,
            group_id: group_id.clone(),
        });
    });
    rows.heading("Members");
    for member in &group.members {
        go_to(rows, view_id, member, None);
    }
    rows.note(
        "External ports keep their exact USD endpoints. Expand to connect other member ports.",
    );
    for port in &node.ports {
        let endpoint = PortRef {
            node: node.id,
            port: port.id.clone(),
        };
        rows.note(endpoint_label(&state.canvas.scene, &endpoint));
    }
}

/// The ports the selected one can be connected to.
fn target_rows(rows: &mut Rows, state: &UsdCanvasSessionState, view_id: u64, from: &PortRef) {
    let scene = &state.canvas.scene;
    let full = |port: &PortRef| {
        let key = scene.node(port.node).and_then(projection::diagram_key)?;
        Some(format!("{key}.{}", port.port.as_str()))
    };
    let Some(source) = full(from) else {
        return;
    };
    let mut targets = Vec::new();
    for (id, node) in scene.nodes() {
        for port in &node.ports {
            let to = PortRef {
                node: *id,
                port: port.id.clone(),
            };
            if super::validate_connection(scene, from, &to).is_ok() {
                let label = format!("{} · {}", node.label, port.id.as_str());
                targets.extend(full(&to).map(|key| (key, label)));
            }
        }
    }
    rows.choice("connect", "Connect to", "", targets, move |ctx, to| {
        ctx.trigger(super::edits::ConnectConnectionPorts {
            view_id,
            from: source.clone(),
            to: to.to_owned(),
        });
    });
}

/// A button that selects a prim or its port wherever it is.
fn go_to(rows: &mut Rows, view_id: u64, path: &str, port: Option<&str>) {
    let label = port.map_or_else(|| path.to_owned(), |port| format!("{path}.{port}"));
    let (key, port) = (path.to_owned(), port.map(str::to_owned));
    rows.action(&format!("go {label}"), &label, move |ctx| {
        ctx.trigger(navigation::SelectConnectionElement {
            view_id,
            key: key.clone(),
            port: port.clone(),
            reveal: true,
        });
    });
}

/// Most rows of a search; a longer result asks for a closer text.
const FOUND: usize = 100;

pub(super) fn find_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    state: &UsdCanvasSessionState,
    view_id: u64,
) {
    if !rows.section("find", "Find", false) {
        return;
    }
    let needle = rows
        .search(ctx, "text", "Prim, port or program")
        .to_lowercase();
    let mut found = Vec::new();
    for node in &state.source_nodes {
        if node.path.to_lowercase().contains(&needle) {
            found.push((node.path.as_str(), None));
        }
        if needle.is_empty() {
            continue;
        }
        let ports: std::collections::BTreeSet<_> = node
            .port_types
            .keys()
            .chain(&node.referenced_ports)
            .collect();
        for port in ports {
            if port.to_lowercase().contains(&needle) {
                found.push((node.path.as_str(), Some(port.as_str())));
            }
        }
        let programs = node.programs.iter().any(|program| {
            program.source.to_lowercase().contains(&needle)
                || program.backend.to_lowercase().contains(&needle)
        });
        if programs && !found.contains(&(node.path.as_str(), None)) {
            found.push((node.path.as_str(), None));
        }
    }
    if found.is_empty() {
        rows.note("Nothing matches");
    }
    for (path, port) in found.iter().take(FOUND) {
        go_to(rows, view_id, path, *port);
    }
    if found.len() > FOUND {
        rows.note(format!(
            "{} more. Type more of the name.",
            found.len() - FOUND
        ));
    }
}
