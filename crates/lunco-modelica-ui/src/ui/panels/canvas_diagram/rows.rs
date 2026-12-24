//! The diagram as rows of the surface `modelica_diagram`: its components, texts
//! and plots, their ports, the wires, and what moves along them.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use lunco_canvas::{Edge, EdgeId, Node, NodeId, PortRef, Scene};
use lunco_exposure_core::ExposureValue;
use lunco_modelica_index::visual_diagram::PortKind;
use lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND;

use super::edge::ConnectionEdgeData;
use super::node::IconNodeData;
use super::pictures::Look;
use super::publish::DIAGRAM;
use crate::ui::text_node::TEXT_NODE_KIND;

/// The row of the class's own drawing, under everything else.
pub(super) const BACKDROP: &str = "~backdrop";
/// The row of what flashes after an API edit, over everything else.
pub(super) const GLOW: &str = "~glow";
/// Width of a physical connection, where a signal's is 1.
const PHYSICAL_WIDTH: f32 = 0.7;
/// A smaller flow stands still.
const STILL: f64 = 1.0e-6;

pub(super) fn row<const N: usize>(fields: [(&str, String); N]) -> ExposureValue {
    let fields = fields.into_iter();
    ExposureValue::Map(
        fields
            .map(|(name, value)| (name.to_owned(), value.into()))
            .collect(),
    )
}

pub(super) fn css(color: bevy_egui::egui::Color32) -> String {
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// What a node is called in rows and commands: its place in the source, or its
/// number while it is in none.
pub(super) fn node_key(id: NodeId, node: &Node) -> String {
    let origin = node.origin.clone();
    origin.unwrap_or_else(|| format!("~{}", id.0))
}

pub(super) fn find_node<'a>(scene: &'a Scene, key: &str) -> Option<(NodeId, &'a Node)> {
    let mut nodes = scene.nodes();
    let found = nodes.find(|(id, node)| node_key(**id, node) == key);
    found.map(|(id, node)| (*id, node))
}

/// The picture a node's row names.
pub(super) fn picture_name(key: &str) -> String {
    format!("{DIAGRAM}:{key}")
}

/// The class's own drawing goes first and the glow last, so they are under and
/// over the nodes.
pub(super) fn node_rows(scene: &Scene, corner: Option<[f32; 2]>, edition: u64) -> ExposureValue {
    let mark = |key: &str, x: f32, y: f32| {
        row([
            ("key", key.to_owned()),
            ("kind", key.trim_start_matches('~').to_owned()),
            ("picture", picture_name(key)),
            ("x", x.to_string()),
            ("y", y.to_string()),
        ])
    };
    let mut rows: Vec<_> = corner
        .map(|[x, y]| mark(BACKDROP, x, y))
        .into_iter()
        .collect();
    for (id, node) in scene.nodes() {
        let key = node_key(*id, node);
        let kind = match node.kind.as_str() {
            PLOT_NODE_KIND => "plot",
            TEXT_NODE_KIND => "text",
            _ => "component",
        };
        rows.push(row([
            ("picture", picture_name(&key)),
            ("key", key),
            ("kind", kind.to_owned()),
            ("menu", kind.to_owned()),
            ("x", node.rect.min.x.to_string()),
            ("y", node.rect.min.y.to_string()),
            ("width", node.rect.width().to_string()),
            ("height", node.rect.height().to_string()),
            ("edition", edition.to_string()),
        ]));
    }
    rows.push(mark(GLOW, 0.0, 0.0));
    ExposureValue::Array(rows)
}

/// Any port may be connected to any other; the compiler says what does not fit.
pub(super) fn port_rows(scene: &Scene) -> ExposureValue {
    let ports = scene.nodes().flat_map(|(id, node)| {
        let key = node_key(*id, node);
        node.ports.iter().map(move |port| {
            row([
                ("key", format!("{key}.{}", port.id.as_str())),
                ("node", key.clone()),
                ("port", port.id.as_str().to_owned()),
                ("x", port.local_offset.x.to_string()),
                ("y", port.local_offset.y.to_string()),
                ("shape", "none".to_owned()),
                ("gives", "port".to_owned()),
                ("takes", "port".to_owned()),
            ])
        })
    });
    ExposureValue::Array(ports.collect())
}

pub(super) fn wire_data(edge: &Edge) -> Option<&ConnectionEdgeData> {
    edge.data.downcast_ref::<ConnectionEdgeData>()
}

fn wire_color(data: &ConnectionEdgeData, look: &Look) -> String {
    let authored = data.icon_color.map(|color| look.palette.remap(color));
    css(authored.unwrap_or(look.theme.schematic.wire_unknown))
}

/// A wire and the key of its row, which names what it connects.
pub(super) type WireKeys = Vec<(EdgeId, String)>;

pub(super) fn wire_keys(scene: &Scene) -> WireKeys {
    lunco_canvas::edge_keys(scene, |id, node| Some(node_key(id, node)))
}

pub(super) fn wire_rows(
    scene: &Scene,
    keys: &WireKeys,
    look: &Look,
    edition: u64,
) -> ExposureValue {
    let end = |port: &PortRef| {
        let node = scene.node(port.node)?;
        Some(format!(
            "{}.{}",
            node_key(port.node, node),
            port.port.as_str()
        ))
    };
    let wires = keys.iter().filter_map(|(id, key)| {
        let edge = scene.edge(*id)?;
        let data = wire_data(edge)?;
        let points = edge.waypoints.iter();
        let points: Vec<_> = points.map(|at| format!("{},{}", at.x, at.y)).collect();
        let base = if data.kind == PortKind::Acausal {
            PHYSICAL_WIDTH
        } else {
            1.0
        };
        let width = base * data.thickness_scale.max(0.1);
        Some(row([
            ("key", key.clone()),
            ("from", end(&edge.from)?),
            ("to", end(&edge.to)?),
            ("color", wire_color(data, look)),
            ("points", points.join(" ")),
            ("width", width.to_string()),
            ("smooth", data.smooth_bezier.to_string()),
            ("edition", edition.to_string()),
        ]))
    });
    ExposureValue::Array(wires.collect())
}

/// What flows out of the wire's first end, by the first variable that moves. A
/// connector counts what enters its component. Only variables declared as flows
/// count: any other value would show a stream that is none.
fn flow(data: &ConnectionEdgeData, values: &HashMap<String, f64>) -> Option<f64> {
    data.flow_vars.iter().find_map(|variable| {
        let at = |end: &str| values.get(&format!("{end}.{}", variable.name)).copied();
        let flow = at(&data.source_path).map(|value| -value);
        flow.or_else(|| at(&data.target_path))
            .filter(|flow| flow.abs() > STILL)
    })
}

pub(super) fn has_flows(scene: &Scene) -> bool {
    let mut wires = scene.edges().filter_map(|(_, edge)| wire_data(edge));
    wires.any(|data| !data.flow_vars.is_empty())
}

/// Marks move along the wires something flows through.
pub(super) fn flow_rows(
    scene: &Scene,
    keys: &WireKeys,
    values: &HashMap<String, f64>,
) -> ExposureValue {
    let wires = keys.iter().filter_map(|(id, key)| {
        let flow = flow(wire_data(scene.edge(*id)?)?, values)?;
        let direction = if flow > 0.0 { "forward" } else { "back" };
        Some(row([
            ("key", key.clone()),
            ("text", String::new()),
            ("flow", direction.to_owned()),
        ]))
    });
    ExposureValue::Array(wires.collect())
}

/// The kinds of connection in the diagram and their colours.
pub(super) fn legend_rows(scene: &Scene, look: &Look) -> ExposureValue {
    let mut kinds = BTreeMap::new();
    for data in scene.edges().filter_map(|(_, edge)| wire_data(edge)) {
        let connector = match data.connector_type.as_str() {
            "" => "Unresolved connector",
            connector => connector,
        };
        let kind = super::port::port_kind_str(data.kind);
        let color = wire_color(data, look);
        kinds.insert(format!("{connector} · {kind} {color}"), {
            [format!("{connector} · {kind}"), color]
        });
    }
    let rows = kinds
        .into_iter()
        .map(|(key, [label, color])| row([("key", key), ("label", label), ("color", color)]));
    ExposureValue::Array(rows.collect())
}

/// What the pointer over a component tells: its class and its values.
pub(super) fn component_hint(data: &IconNodeData, values: &HashMap<String, f64>) -> String {
    let prefix = format!("{}.", data.value_instance);
    let own = values.iter().filter_map(|(name, value)| {
        let name = name.strip_prefix(&prefix)?;
        Some(format!("{name}  {value:.4}"))
    });
    let mut lines: Vec<_> = own.collect();
    lines.sort();
    if lines.is_empty() {
        lines.push("(no values yet — run a sim)".to_owned());
    }
    let head = [data.instance_name.clone(), data.qualified_type.clone()];
    [&head[..], &lines].concat().join("\n")
}

/// What the pointer over a wire tells: the connector and what goes through it.
pub(super) fn wire_hint(data: &ConnectionEdgeData, values: &HashMap<String, f64>) -> String {
    let mut hint = lunco_modelica_ast::modelica_last_segment(&data.connector_type).to_owned();
    let shown = |value: Option<f64>| value.map_or("n/a".to_owned(), |value| format!("{value:.3}"));
    if data.flow_vars.is_empty() {
        let source = values.get(&data.source_path);
        let value = source.or_else(|| values.get(&data.target_path)).copied();
        let _ = write!(hint, "\nvalue = {}", shown(value));
    }
    for variable in &data.flow_vars {
        let name = &variable.name;
        let at = |end: &str| values.get(&format!("{end}.{name}")).copied();
        let value = at(&data.source_path).or_else(|| at(&data.target_path));
        let _ = write!(hint, "\nflow {name} = {} {}", shown(value), variable.unit);
    }
    hint.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_modelica_index::visual_diagram::FlowVarMeta;

    fn pipe() -> ConnectionEdgeData {
        ConnectionEdgeData {
            connector_type: "Fluid.Port".to_owned(),
            source_path: "tank.outlet".to_owned(),
            target_path: "pump.inlet".to_owned(),
            flow_vars: vec![FlowVarMeta {
                name: "m_flow".to_owned(),
                unit: "kg/s".to_owned(),
            }],
            ..Default::default()
        }
    }

    fn values<const N: usize>(values: [(&str, f64); N]) -> HashMap<String, f64> {
        values.map(|(name, value)| (name.to_owned(), value)).into()
    }

    #[test]
    fn a_flow_leaves_the_end_it_counts_as_negative() {
        let out = values([("tank.outlet.m_flow", -2.0), ("pump.inlet.m_flow", 2.0)]);
        assert_eq!(flow(&pipe(), &out), Some(2.0));
        assert_eq!(
            flow(&pipe(), &values([("pump.inlet.m_flow", -3.0)])),
            Some(-3.0)
        );
        assert_eq!(flow(&pipe(), &values([("tank.outlet.m_flow", 1e-9)])), None);
        // Not declared as a flow.
        assert_eq!(flow(&pipe(), &values([("tank.outlet.p", 5.0)])), None);
    }

    #[test]
    fn a_wire_tells_its_flow_or_its_value() {
        let known = values([("tank.outlet.m_flow", -2.0)]);
        assert_eq!(
            wire_hint(&pipe(), &known),
            "Port\nflow m_flow = -2.000 kg/s"
        );
        let mut signal = pipe();
        signal.flow_vars.clear();
        assert_eq!(wire_hint(&signal, &known), "Port\nvalue = n/a");
    }
}
