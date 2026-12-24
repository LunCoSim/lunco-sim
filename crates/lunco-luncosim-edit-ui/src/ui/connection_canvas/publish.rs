//! Shows the connection graph in the `<diagram>` of the Connections panel.
//!
//! The graph, the view and the selection belong to [`UsdCanvasSessionState`].
//! Rows are published when the graph changes; the texts on wires follow the
//! live values. The view the user moved is read back, so navigation and
//! `InspectConnectionDiagram` know what is on screen.

use super::projection::{BoundaryRole, DiagramAccent, UsdPrimNodeData, UsdWireData, WireKind};
use super::*;
use bevy::ecs::change_detection::Tick;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::{RuntimeUiDiagramRequest, RuntimeUiDiagrams, RuntimeUiPictures};

/// The diagram of the panel's manifest entry.
pub(super) const DIAGRAM: &str = "connections";
/// Kept free around a framed system or card, in logical pixels.
const FRAME_MARGIN: f32 = 48.0;
/// Height of a group frame's title band, and the frame's distance to its
/// members on the other sides, in diagram units.
pub(super) const GROUP_HEADER: f32 = 48.0;
pub(super) const GROUP_MARGIN: f32 = 24.0;
/// Largest group summary row spacing that still separates the port texts.
const PORT_TEXT_ROW: f32 = 1.25;

/// What the diagram was last given.
#[derive(Default, PartialEq, Clone)]
struct Shown {
    view_id: u64,
    generation: u64,
    edition: u64,
    theme: Option<Tick>,
    links: Option<Option<u64>>,
}

/// The selection by row key.
#[derive(Default, PartialEq, Clone, Debug)]
pub(super) struct Selected {
    pub nodes: Vec<String>,
    pub wires: Vec<String>,
    pub port: Option<String>,
}

#[derive(Resource, Default)]
pub(super) struct DiagramFeed {
    shown: Option<Shown>,
    selected: Selected,
    /// Raised to show the rows again after a refused edit.
    pub edition: u64,
}

impl lunco_core::SceneResource for DiagramFeed {}

type Row = Vec<(String, ExposureValue)>;

fn row<const N: usize>(fields: [(&str, String); N]) -> Row {
    fields
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.into()))
        .collect()
}

fn css(color: egui::Color32) -> String {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

/// Rows keep their key while the connection exists, whatever else changes.
pub(super) fn wire_keys(scene: &Scene) -> Vec<(EdgeId, String)> {
    let end = |port: &PortRef| {
        let node = scene.node(port.node)?;
        Some(format!(
            "{}.{}",
            projection::diagram_key(node)?,
            port.port.as_str()
        ))
    };
    let mut wires: Vec<_> = scene
        .edges()
        .filter_map(|(id, edge)| Some((format!("{} > {}", end(&edge.from)?, end(&edge.to)?), *id)))
        .collect();
    wires.sort();
    let mut keys: Vec<(EdgeId, String)> = Vec::with_capacity(wires.len());
    let mut repeated = 0;
    let mut previous = String::new();
    for (key, id) in wires {
        repeated = if key == previous { repeated + 1 } else { 0 };
        previous.clone_from(&key);
        keys.push((
            id,
            if repeated == 0 {
                key
            } else {
                format!("{key} #{repeated}")
            },
        ));
    }
    keys
}

pub(super) fn selected(state: &UsdCanvasSessionState) -> Selected {
    let scene = &state.canvas.scene;
    let key = |id: NodeId| {
        scene
            .node(id)
            .and_then(projection::diagram_key)
            .map(str::to_owned)
    };
    let edges = state.canvas.selection.edges();
    let mut nodes: Vec<_> = state
        .canvas
        .selection
        .nodes()
        .into_iter()
        .filter_map(key)
        .collect();
    nodes.sort();
    let wires = if edges.is_empty() {
        Vec::new()
    } else {
        wire_keys(scene)
            .into_iter()
            .filter(|(id, _)| edges.contains(id))
            .map(|(_, key)| key)
            .collect()
    };
    let port = state.canvas.selection.port();
    let port = port.and_then(|port| Some(format!("{}.{}", key(port.node)?, port.port.as_str())));
    Selected { nodes, wires, port }
}

/// The words two ports share when `connection_endpoints` accepts them.
fn words(port: &Port, data: &UsdPrimNodeData) -> [String; 2] {
    let kind = port.kind.as_str();
    let Some(of) = data.port_types.get(port.id.as_str()) else {
        return Default::default();
    };
    let of = openusd::sdf::ValueTypeName::from(of.as_str());
    let base = of
        .kind()
        .map_or_else(|| of.as_str().to_owned(), |kind| format!("{kind:?}"));
    let base = format!(
        "{}:{base}",
        if kind == "acausal" {
            "physical"
        } else {
            "signal"
        }
    );
    let (gives, takes) = match of.role() {
        Some(role) => (
            format!("{base}:{role:?} {base}:+"),
            format!("{base}:{role:?} {base}:-"),
        ),
        None => (format!("{base}:- {base}:+"), format!("{base}:+ {base}:-")),
    };
    let give = matches!(
        (kind, data.boundary),
        ("output" | "acausal", _) | ("input", Some(BoundaryRole::Inputs))
    );
    let take = matches!(
        (kind, data.boundary),
        ("input" | "acausal", _) | ("output", Some(BoundaryRole::Outputs))
    );
    [
        if give { gives } else { String::new() },
        if take { takes } else { String::new() },
    ]
}

fn accent(theme: &lunco_theme::Theme, accent: Option<DiagramAccent>) -> egui::Color32 {
    match accent {
        Some(DiagramAccent::Model) => theme.schematic.class_model_badge,
        Some(DiagramAccent::Block) => theme.schematic.class_block_badge,
        Some(DiagramAccent::Record) => theme.schematic.class_record_badge,
        Some(DiagramAccent::Package) => theme.schematic.class_package_badge,
        Some(DiagramAccent::Class) => theme.schematic.class_class_badge,
        Some(DiagramAccent::Warning) => theme.tokens.warning,
        None => theme.tokens.node_border,
    }
}

/// Starts the name of every picture of this panel.
const PICTURE: &str = "connections:";

/// The Modelica icon a card shows, by name; a small card has no room for one.
fn picture(node: &lunco_canvas::Node, data: &UsdPrimNodeData) -> String {
    let named = data.icon_program.as_deref().or(node.origin.as_deref());
    let shown =
        data.modelica_icon.is_some() && node.rect.width() > 140.0 && node.rect.height() > 55.0;
    let name = named.filter(|_| shown);
    name.map_or_else(String::new, |name| format!("{PICTURE}{name}"))
}

/// Give the pictures the cards name, and forget the others of this panel.
fn show_pictures(world: &mut World, state: &UsdCanvasSessionState, theme: &lunco_theme::Theme) {
    let settings = world.get_resource::<lunco_theme::DiagramPresentationSettings>();
    let palette = settings.cloned().unwrap_or_default().icon_palette(theme);
    let mut pictures = world.resource_mut::<RuntimeUiPictures>();
    let mut used = HashSet::new();
    for (_, node) in state.canvas.scene.nodes() {
        let Some(data) = node.data.downcast_ref::<UsdPrimNodeData>() else {
            continue;
        };
        let name = picture(node, data);
        if let (false, Some(icon)) = (name.is_empty(), &data.modelica_icon) {
            // A card shows the name itself.
            let shown = lunco_modelica_icon_ui::IconInstance::default();
            let icon = lunco_modelica_icon_ui::icon_picture(icon, &palette, &shown);
            pictures.set(&name, icon);
            used.insert(name);
        }
    }
    pictures.retain(|name| !name.starts_with(PICTURE) || used.contains(name));
}

/// The rows of the cards, group frames and ports.
fn node_rows(
    state: &UsdCanvasSessionState,
    theme: &lunco_theme::Theme,
    edition: u64,
) -> [Vec<ExposureValue>; 2] {
    let mut nodes = Vec::new();
    let mut ports = Vec::new();
    let mut frames = HashMap::new();
    for group in state.group_plan.iter().filter(|group| !group.collapsed) {
        let Some(rect) = group.rect else { continue };
        for member in &group.members {
            frames.insert(member.as_str(), group.key());
        }
        nodes.push(ExposureValue::Map(row([
            ("key", group.key()),
            ("kind", "frame".to_owned()),
            ("x", (rect.min.x - GROUP_MARGIN).to_string()),
            ("y", (rect.min.y - GROUP_HEADER).to_string()),
            ("width", (rect.width() + 2.0 * GROUP_MARGIN).to_string()),
            ("height", GROUP_HEADER.to_string()),
            (
                "label",
                format!("{} · {} members", group.label, group.members.len()),
            ),
            ("tint", css(theme.tokens.accent.gamma_multiply(0.03))),
            (
                "frame_height",
                format!("{}px", rect.height() + GROUP_HEADER + GROUP_MARGIN),
            ),
            ("edition", edition.to_string()),
        ])));
    }
    for (_, node) in state.canvas.scene.nodes() {
        let Some(data) = node.data.downcast_ref::<UsdPrimNodeData>() else {
            continue;
        };
        let picture = picture(node, data);
        let has = |kind: &str| node.ports.iter().any(|port| port.kind.as_str() == kind);
        let caption = |kind: &str, text: &str| {
            if picture.is_empty() && has(kind) {
                text.to_owned()
            } else {
                String::new()
            }
        };
        let mut captions = [
            (caption("input", "IN"), css(theme.tokens.port_input)),
            (caption("output", "OUT"), css(theme.tokens.port_output)),
        ];
        if data.boundary.is_some() {
            captions.reverse();
        }
        let [(left, left_color), (right, right_color)] = captions;
        let backends: BTreeSet<_> = data
            .programs
            .iter()
            .map(|program| program.backend.as_str())
            .collect();
        let badge = backends.into_iter().collect::<Vec<_>>().join(" · ");
        let color = accent(theme, data.accent);
        let marked = !badge.is_empty();
        let bindings = match data.local_binding_count {
            0 => String::new(),
            1 => "1 local binding".to_owned(),
            count => format!("{count} local bindings"),
        };
        let fill = if data.is_body {
            theme.tokens.node_card_body
        } else {
            theme.tokens.node_card
        };
        nodes.push(ExposureValue::Map(row([
            ("key", data.view_key.clone()),
            ("kind", "card".to_owned()),
            ("x", node.rect.min.x.to_string()),
            ("y", node.rect.min.y.to_string()),
            ("width", node.rect.width().to_string()),
            ("height", node.rect.height().to_string()),
            (
                "carried_by",
                frames
                    .get(data.view_key.as_str())
                    .cloned()
                    .unwrap_or_default(),
            ),
            (
                "inset",
                if picture.is_empty() { "6px" } else { "48px" }.to_owned(),
            ),
            ("picture", picture),
            ("label", node.label.clone()),
            (
                "badge",
                if marked {
                    badge
                } else {
                    data.type_name.clone()
                },
            ),
            (
                "badge_color",
                css(if marked {
                    color
                } else {
                    theme.tokens.text_subdued
                }),
            ),
            (
                "accent",
                css(if marked {
                    color
                } else {
                    egui::Color32::TRANSPARENT
                }),
            ),
            (
                "tint",
                css(color.gamma_multiply(if marked { 0.08 } else { 0.0 })),
            ),
            ("fill", css(fill)),
            ("left", left),
            ("left_color", left_color),
            ("right", right),
            ("right_color", right_color),
            ("bindings", bindings),
            ("edition", edition.to_string()),
        ])));
        let outputs = node
            .ports
            .iter()
            .filter(|port| port.kind.as_str() == "output")
            .count();
        let most = outputs.max(node.ports.len() - outputs).max(1);
        // A summary card squeezes its rows; the texts then would overlap.
        let readable = data.group_id.is_none()
            || (node.rect.height() - 70.0) / most as f32
                >= theme.typography.dense_data * PORT_TEXT_ROW;
        for port in &node.ports {
            let name = port.id.as_str();
            let kind = port.kind.as_str();
            let hidden = name.starts_with('~');
            let [gives, takes] = words(port, data);
            ports.push(ExposureValue::Map(row([
                ("key", format!("{}.{name}", data.view_key)),
                ("node", data.view_key.clone()),
                ("port", name.to_owned()),
                ("x", port.local_offset.x.to_string()),
                ("y", port.local_offset.y.to_string()),
                (
                    "label",
                    if hidden || !readable {
                        String::new()
                    } else {
                        captions::port(node, port)
                    },
                ),
                (
                    "color",
                    match kind {
                        "input" => "input",
                        "output" => "output",
                        "acausal" => "physical",
                        _ => "muted",
                    }
                    .to_owned(),
                ),
                (
                    "shape",
                    match kind {
                        _ if hidden => "none",
                        "acausal" => "diamond",
                        _ => "dot",
                    }
                    .to_owned(),
                ),
                ("gives", gives),
                ("takes", takes),
            ])));
        }
    }
    [nodes, ports]
}

fn wire_rows(state: &UsdCanvasSessionState) -> Vec<ExposureValue> {
    let scene = &state.canvas.scene;
    let mut rows = Vec::new();
    for (id, key) in wire_keys(scene) {
        let Some((edge, kind)) = scene
            .edge(id)
            .and_then(|edge| Some((edge, edge.data.downcast_ref::<UsdWireData>()?.kind)))
        else {
            continue;
        };
        let end = |port: &PortRef| {
            let key = scene
                .node(port.node)
                .and_then(projection::diagram_key)
                .unwrap_or_default();
            format!("{key}.{}", port.port.as_str())
        };
        let (color, arrow, route) = match kind {
            WireKind::Dataflow => ("signal", "true", ""),
            WireKind::Acausal => ("physical", "", ""),
            WireKind::Joint => ("mechanical", "", "direct"),
        };
        rows.push(ExposureValue::Map(row([
            ("key", key),
            ("from", end(&edge.from)),
            ("to", end(&edge.to)),
            ("color", color.to_owned()),
            ("arrow", arrow.to_owned()),
            ("route", route.to_owned()),
        ])));
    }
    if state.runtime_interactions.enabled {
        for link in &state.runtime_interactions.displayed_links {
            use runtime_interactions::Access;
            let key = |id| {
                scene
                    .node(id)
                    .and_then(projection::diagram_key)
                    .map(str::to_owned)
            };
            let (Some(scenario), Some(target)) = (key(link.scenario), key(link.target)) else {
                continue;
            };
            let (from, to, color) = match link.access {
                Access::Read => (target, scenario, "input"),
                Access::Write => (scenario, target, "output"),
            };
            rows.push(ExposureValue::Map(row([
                ("key", format!("{} {from} > {to}", link.access.name())),
                ("from", from),
                ("to", to),
                ("color", color.to_owned()),
                ("arrow", "true".to_owned()),
                ("label", link.label.clone()),
            ])));
        }
    }
    rows
}

/// The values on the wires that are traced, and what to sample for them.
fn label_rows(state: &mut UsdCanvasSessionState, now: f64) -> Vec<ExposureValue> {
    if !state.workspace.live_values || state.doc.is_some() {
        return Vec::new();
    }
    let trace = workspace::SelectionTrace::new(state);
    let traced: HashMap<_, _> = state
        .workspace
        .rows
        .iter()
        .filter(|row| trace.matches(row))
        .map(|row| (row.id, row))
        .collect();
    let mut wanted = Vec::new();
    let mut rows = Vec::new();
    for (id, key) in wire_keys(&state.canvas.scene) {
        let Some(binding) = traced.get(&id) else {
            continue;
        };
        if let Some(sample) = state.activity.ports.get(&binding.source) {
            let changing = state
                .activity
                .animating(binding, now, state.workspace.animate_changes);
            rows.push(ExposureValue::Map(row([
                ("key", key),
                ("text", sample.display()),
                ("active", changing.to_string()),
            ])));
        }
    }
    for binding in traced.values() {
        wanted.extend([binding.source.clone(), binding.target.clone()]);
    }
    state.activity.requested.extend(wanted);
    rows
}

/// Serve a frame request, or take over the view the user moved.
fn follow_view(state: &mut UsdCanvasSessionState, diagrams: &mut RuntimeUiDiagrams, other: bool) {
    let panel = USD_CANVAS_PANEL_ID.0;
    let Some(view) = diagrams.view(panel, DIAGRAM) else {
        return;
    };
    let corner = view.corner.map(|value| value as f32);
    let size = view.size.map(|value| (value as f32).max(1.0));
    let place = |min: [f32; 2]| Rect::from_min_size(Pos::new(min[0], min[1]), size[0], size[1]);
    state.canvas_rect = Some(place(corner));
    let framed = state.frame_request.take();
    let system = matches!(framed, Some(navigation::FrameTarget::System));
    let target = match &framed {
        // The other source's view: look where this one was left.
        None if other => {
            let viewport = &state.canvas.viewport;
            Some((viewport.center, viewport.zoom))
        }
        None => None,
        Some(navigation::FrameTarget::Viewport(center, zoom)) => Some((*center, *zoom)),
        Some(navigation::FrameTarget::System) => system_bounds(state).map(|bounds| {
            state
                .canvas
                .viewport
                .fit_values(bounds, place([0.0; 2]), FRAME_MARGIN)
        }),
        Some(navigation::FrameTarget::Node(key)) => state.bounds_of(key).map(|bounds| {
            let place = place([0.0; 2]);
            let (center, zoom) = state
                .canvas
                .viewport
                .fit_values(bounds, place, FRAME_MARGIN);
            // One diagram unit per pixel is a card's natural size.
            (center, zoom.min(1.0))
        }),
    };
    if let Some((center, zoom)) = target {
        state.canvas.viewport.snap_to(center, zoom);
        let center = [f64::from(center.x), f64::from(center.y)];
        let zoom = f64::from(zoom);
        diagrams.ask(
            panel,
            DIAGRAM,
            RuntimeUiDiagramRequest::View { center, zoom },
        );
        if framed.is_some() {
            state.system_fit =
                system.then_some((state.canvas.viewport.center, state.canvas.viewport.zoom));
        }
    } else if diagrams.settled(panel, DIAGRAM) {
        // Rendering precision: the diagram draws in `f32`.
        let center = Pos::new(view.center[0] as f32, view.center[1] as f32);
        state.canvas.viewport.snap_to(center, view.zoom as f32);
    }
}

fn system_bounds(state: &UsdCanvasSessionState) -> Option<Rect> {
    let frames = state.group_plan.iter().filter(|group| !group.collapsed);
    let frames = frames.filter_map(|group| group.rect).map(|rect| {
        Rect::from_min_max(
            Pos::new(rect.min.x - GROUP_MARGIN, rect.min.y - GROUP_HEADER),
            Pos::new(rect.max.x + GROUP_MARGIN, rect.max.y + GROUP_MARGIN),
        )
    });
    state
        .canvas
        .scene
        .bounds()
        .into_iter()
        .chain(frames)
        .reduce(|a, b| {
            Rect::from_min_max(
                Pos::new(a.min.x.min(b.min.x), a.min.y.min(b.min.y)),
                Pos::new(a.max.x.max(b.max.x), a.max.y.max(b.max.y)),
            )
        })
}

/// Publish what changed of the diagram, or empty it while there is no graph.
pub(super) fn publish(world: &mut World, state: Option<&mut UsdCanvasSessionState>, now: f64) {
    let theme_tick = world
        .get_resource_ref::<lunco_theme::Theme>()
        .map(|theme| theme.last_changed());
    world.resource_scope(|world, mut feed: Mut<DiagramFeed>| {
        world.resource_scope(|world, mut exposures: Mut<EngineExposures>| {
            let mut surface = exposures.writer(USD_CANVAS_PANEL_ID.0);
            let Some(state) = state else {
                if feed.shown.take().is_some() {
                    for name in ["nodes", "ports", "wires", "wire_values"] {
                        surface.property(name, ExposureValue::Array(Vec::new()));
                    }
                    feed.selected = Selected::default();
                }
                return;
            };
            let links = &state.runtime_interactions;
            let shown = Shown {
                view_id: state
                    .view_document
                    .as_ref()
                    .map_or(0, |host| host.document().id().raw()),
                generation: state.canvas.scene.generation(),
                edition: feed.edition,
                theme: theme_tick,
                links: links.enabled.then_some(links.revision),
            };
            let other = feed.shown.as_ref().map(|last| last.view_id) != Some(shown.view_id);
            if feed.shown.as_ref() != Some(&shown) {
                let theme = world
                    .get_resource::<lunco_theme::Theme>()
                    .cloned()
                    .unwrap_or_default();
                show_pictures(world, state, &theme);
                let [nodes, ports] = node_rows(state, &theme, feed.edition);
                surface.property("nodes", ExposureValue::Array(nodes));
                surface.property("ports", ExposureValue::Array(ports));
                surface.property("wires", ExposureValue::Array(wire_rows(state)));
                feed.shown = Some(shown);
            }
            surface.property("wire_values", ExposureValue::Array(label_rows(state, now)));
            let mut diagrams = world.resource_mut::<RuntimeUiDiagrams>();
            follow_view(state, &mut diagrams, other);
            let selected = selected(state);
            if other || feed.selected != selected {
                let request = RuntimeUiDiagramRequest::Select {
                    nodes: selected.nodes.clone(),
                    wires: selected.wires.clone(),
                    port: selected.port.clone(),
                };
                diagrams.ask(USD_CANVAS_PANEL_ID.0, DIAGRAM, request);
                feed.selected = selected;
            }
        });
    });
}

impl DiagramFeed {
    /// The diagram reported this selection itself.
    pub(super) fn reported(&mut self, selected: Selected) {
        self.selected = selected;
    }
}
