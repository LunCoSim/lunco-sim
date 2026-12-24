//! What the user does in the diagram, as commands on the rows' keys. An edit
//! goes to the source; the diagram follows once that is projected again.

use bevy::prelude::*;
use lunco_canvas::{EdgeId, PortRef, Pos, Rect as CanvasRect, Scene, SceneEvent, SelectItem};
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::{Ack, DocumentId, OpId};
use lunco_modelica_ast::pretty;
use lunco_modelica_document::ModelicaOp;
use lunco_viz::kinds::canvas_plot_node::{PlotBinding, PlotNodeData};

use super::publish::{self, DiagramFeed};
use super::rows::{find_node, wire_keys};
use super::{CanvasDiagramState, CanvasDocState, DrillIntoClassRequested, IconNodeData, live, ops};
use crate::model_tabs_types::TabId;
use crate::ui::text_node::TEXT_NODE_KIND;

/// Size of a new plot, in diagram units.
const PLOT: [f32; 2] = [60.0, 40.0];
/// Thinnest and thickest line of a connection, in millimetres as in the source.
const THICKNESS: std::ops::RangeInclusive<f64> = 0.05..=2.0;

/// Where a component, text or plot of the diagram was moved.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MovedDiagramNode {
    /// The instance name of a component, or the key of a text or plot.
    pub key: String,
    /// New top left corner in the diagram, whose Y axis points down.
    pub x: f64,
    pub y: f64,
}

/// A point of a wire, in the diagram's units; its Y axis points down.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DiagramWirePoint {
    pub x: f64,
    pub y: f64,
}

/// Move components, texts and plots of the shown Modelica diagram.
#[Command(default, window)]
pub struct MoveModelicaDiagramNodes {
    /// The `view_id` of the surface `modelica_diagram`.
    pub view_id: u64,
    pub nodes: Vec<MovedDiagramNode>,
}

/// Give a component, text or plot another place and size.
#[Command(default, window)]
pub struct ResizeModelicaDiagramNode {
    pub view_id: u64,
    pub key: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Connect two ports with a `connect` equation.
#[Command(default, window)]
pub struct ConnectModelicaDiagramPorts {
    pub view_id: u64,
    /// `<instance>.<port>`.
    pub from: String,
    pub to: String,
    /// Where the wire bends; it finds its own way without.
    pub points: Vec<DiagramWirePoint>,
}

/// Bend a wire at these points.
#[Command(default, window)]
pub struct BendModelicaDiagramWire {
    pub view_id: u64,
    /// `<instance>.<port> > <instance>.<port>`.
    pub wire: String,
    pub points: Vec<DiagramWirePoint>,
}

/// Add a bend to a wire at a point, or remove the one that is there.
#[Command(default, window)]
pub struct EditModelicaDiagramBend {
    pub view_id: u64,
    pub wire: String,
    pub x: f64,
    pub y: f64,
    pub remove: bool,
}

/// Swap the ends of a wire.
#[Command(default, window)]
pub struct ReverseModelicaDiagramWire {
    pub view_id: u64,
    pub wire: String,
}

/// Change how a wire is drawn; what is left out stays as it is.
#[Command(default, window)]
pub struct StyleModelicaDiagramWire {
    pub view_id: u64,
    pub wire: String,
    /// `#rrggbb`.
    pub color: Option<String>,
    /// 0.05 to 2; 0.25 is the usual one.
    pub thickness: Option<f64>,
    pub smooth: Option<bool>,
}

/// Remove components with their connections, texts, plots and wires.
#[Command(default, window)]
pub struct DeleteModelicaDiagramElements {
    pub view_id: u64,
    pub nodes: Vec<String>,
    pub wires: Vec<String>,
}

/// Select these elements and nothing else.
#[Command(default, window)]
pub struct SelectModelicaDiagramElements {
    pub view_id: u64,
    pub nodes: Vec<String>,
    pub wires: Vec<String>,
}

/// Open the class of a component.
#[Command(default, window)]
pub struct OpenModelicaDiagramNode {
    pub view_id: u64,
    pub key: String,
}

/// Add a component of a library class.
#[Command(default, window)]
pub struct AddModelicaDiagramNode {
    pub view_id: u64,
    /// Qualified class name.
    pub class: String,
    /// Its middle; the diagram's Y axis points down.
    pub x: f64,
    pub y: f64,
}

/// Put a plot on the diagram. It belongs to the view, not to the source.
#[Command(default, window)]
pub struct AddModelicaDiagramPlot {
    pub view_id: u64,
    /// Empty for a plot that is bound later.
    pub signal: String,
    pub x: f64,
    pub y: f64,
}

/// Show another signal on a plot, or none.
#[Command(default, window)]
pub struct BindModelicaDiagramPlot {
    pub view_id: u64,
    pub key: String,
    pub signal: String,
}

/// Show or hide the wires; the source keeps them.
#[Command(default, window)]
pub struct ShowModelicaDiagramWires {
    pub view_id: u64,
    pub shown: bool,
}

type Tab = (TabId, DocumentId);
type Outcome = Result<Ack, String>;

fn diagram(world: &World, tab: Tab) -> Result<&CanvasDocState, String> {
    let state = world.resource::<CanvasDiagramState>().tab(tab.0);
    state.ok_or_else(|| "the diagram is gone".to_owned())
}

fn done() -> Outcome {
    Ok(Ack::new(OpId::new()))
}

/// Run an edit of the shown diagram after this command, and show the rows again
/// if it is refused.
fn later(
    commands: &mut Commands,
    feed: &DiagramFeed,
    view_id: u64,
    edit: impl FnOnce(&mut World, Tab) -> Result<(), String> + Send + 'static,
) -> Outcome {
    feed.shown_tab(view_id)?;
    commands.queue(move |world: &mut World| {
        let result = publish::shown_tab(world, view_id).and_then(|tab| edit(world, tab));
        if let Err(error) = result {
            warn!("the diagram edit was refused: {error}");
            let mut feed = world.resource_mut::<DiagramFeed>();
            feed.edition = feed.edition.wrapping_add(1);
        }
    });
    done()
}

fn finite<const N: usize>(values: [f64; N]) -> Result<[f32; N], String> {
    let limit = f64::from(f32::MAX);
    if values.iter().all(|value| value.abs() <= limit) {
        // Rendering precision: the scene is drawn in `f32`.
        Ok(values.map(|value| value as f32))
    } else {
        Err("a place exceeds the rendering range".to_owned())
    }
}

fn points(points: &[DiagramWirePoint]) -> Result<Vec<Pos>, String> {
    let points = points.iter().map(|point| finite([point.x, point.y]));
    points.map(|at| at.map(|[x, y]| Pos::new(x, y))).collect()
}

fn port(scene: &Scene, text: &str) -> Result<PortRef, String> {
    let mut nodes = scene.nodes();
    let found = nodes.find_map(|(id, node)| {
        let name = text.strip_prefix(node.origin.as_deref()?)?;
        let name = name.strip_prefix('.')?;
        let port = node.ports.iter().find(|port| port.id.as_str() == name)?;
        Some(PortRef {
            node: *id,
            port: port.id.clone(),
        })
    });
    found.ok_or_else(|| format!("the diagram has no port `{text}`"))
}

fn wire(scene: &Scene, key: &str) -> Result<EdgeId, String> {
    let mut wires = wire_keys(scene).into_iter();
    let found = wires.find(|(_, wire)| wire == key).map(|(id, _)| id);
    found.ok_or_else(|| format!("the diagram has no wire `{key}`"))
}

/// The class the edits go to, if its source may be changed.
fn edited_class(world: &World, (tab, doc): Tab) -> Result<String, String> {
    if publish::is_read_only(world, doc) {
        return Err("the document is read-only".to_owned());
    }
    let class = ops::edited_class(world, tab, doc);
    class.ok_or_else(|| "the document has no class to edit".to_owned())
}

/// Turn what happened in the scene into source edits and apply them.
fn change(
    world: &mut World,
    tab: Tab,
    events: impl FnOnce(&Scene) -> Result<Vec<SceneEvent>, String>,
) -> Result<(), String> {
    edit_source(world, tab, |scene, class| {
        Ok(ops::build_ops(scene, &events(scene)?, class))
    })
}

fn edit_source(
    world: &mut World,
    tab: Tab,
    edits: impl FnOnce(&Scene, &str) -> Result<Vec<ModelicaOp>, String>,
) -> Result<(), String> {
    let class = edited_class(world, tab)?;
    let state = diagram(world, tab)?;
    let edits = edits(&state.canvas.scene, &class)?;
    if !edits.is_empty() {
        ops::apply_ops_public(world, tab.1, edits);
    }
    Ok(())
}

/// Change what belongs to the view and not to the source.
fn with_scene<T>(world: &mut World, tab: Tab, edit: impl FnOnce(&mut Scene) -> T) -> T {
    let mut state = world.resource_mut::<CanvasDiagramState>();
    edit(&mut state.get_mut_for_tab(tab.0, tab.1).canvas.scene)
}

/// Place nodes. Plots that are in no source are placed in the scene.
fn place(world: &mut World, tab: Tab, places: Vec<(String, CanvasRect)>) -> Result<(), String> {
    let mut own = Vec::new();
    let mut events = Vec::new();
    let state = diagram(world, tab)?;
    for (key, rect) in places {
        let found = find_node(&state.canvas.scene, &key);
        let (id, node) = found.ok_or_else(|| format!("the diagram has no `{key}`"))?;
        let same_size = (rect.width() - node.rect.width()).abs() < 1.0e-3
            && (rect.height() - node.rect.height()).abs() < 1.0e-3;
        if node.origin.is_none() {
            own.push((id, rect));
        } else if same_size {
            events.push(SceneEvent::NodeMoved {
                id,
                old_min: node.rect.min,
                new_min: rect.min,
            });
        } else {
            events.push(SceneEvent::NodeResized {
                id,
                old_rect: node.rect,
                new_rect: rect,
            });
        }
    }
    if !events.is_empty() {
        change(world, tab, |_| Ok(events))?;
    }
    if !own.is_empty() {
        with_scene(world, tab, |scene| {
            for (id, rect) in own {
                if let Some(node) = scene.node_mut(id) {
                    node.rect = rect;
                }
            }
        });
    }
    Ok(())
}

#[on_command(MoveModelicaDiagramNodes)]
fn move_nodes(
    trigger: On<MoveModelicaDiagramNodes>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let nodes = trigger.event().nodes.clone();
    later(
        &mut commands,
        &feed,
        trigger.event().view_id,
        move |world, tab| {
            let state = diagram(world, tab)?;
            let places = nodes.iter().map(|moved| {
                let [x, y] = finite([moved.x, moved.y])?;
                let found = find_node(&state.canvas.scene, &moved.key);
                let (_, node) =
                    found.ok_or_else(|| format!("the diagram has no `{}`", moved.key))?;
                let size = (node.rect.width(), node.rect.height());
                let rect = CanvasRect::from_min_size(Pos::new(x, y), size.0, size.1);
                Ok((moved.key.clone(), rect))
            });
            let places = places.collect::<Result<_, String>>()?;
            place(world, tab, places)
        },
    )
}

#[on_command(ResizeModelicaDiagramNode)]
fn resize_node(
    trigger: On<ResizeModelicaDiagramNode>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let size = [request.x, request.y, request.width, request.height];
        let [x, y, width, height] = finite(size)?;
        if !(width > 0.0 && height > 0.0) {
            return Err("a node needs a size".to_owned());
        }
        let rect = CanvasRect::from_min_size(Pos::new(x, y), width, height);
        place(world, tab, vec![(request.key, rect)])
    })
}

#[on_command(ConnectModelicaDiagramPorts)]
fn connect_ports(
    trigger: On<ConnectModelicaDiagramPorts>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let points = points(&request.points)?;
        change(world, tab, |scene| {
            Ok(vec![SceneEvent::EdgeCreated {
                from: port(scene, &request.from)?,
                to: port(scene, &request.to)?,
                points,
            }])
        })
    })
}

#[on_command(BendModelicaDiagramWire)]
fn bend_wire(
    trigger: On<BendModelicaDiagramWire>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let points = points(&request.points)?;
        change(world, tab, |scene| {
            let id = wire(scene, &request.wire)?;
            Ok(vec![SceneEvent::EdgeWaypointsChanged { id, points }])
        })
    })
}

/// The points of a wire with one more or one less at `at`.
fn rebent(ends: (Pos, Pos), bends: &[Pos], at: Pos, remove: bool) -> Vec<Pos> {
    let distance = |a: Pos, b: Pos| (a.x - b.x).hypot(a.y - b.y);
    let nearest = |distances: Vec<f32>| {
        let distances = distances.into_iter().enumerate();
        distances.min_by(|a, b| a.1.total_cmp(&b.1))
    };
    let mut bends = bends.to_vec();
    if remove {
        let nearest = nearest(bends.iter().map(|bend| distance(*bend, at)).collect());
        if let Some((index, _)) = nearest {
            bends.remove(index);
        }
        return bends;
    }
    let line: Vec<Pos> = [&[ends.0], &bends[..], &[ends.1]].concat();
    let pieces = line.windows(2).map(|piece| {
        let [from, to] = [piece[0], piece[1]];
        let along = (to.x - from.x, to.y - from.y);
        let length = (along.0 * along.0 + along.1 * along.1).max(f32::EPSILON);
        let share = ((at.x - from.x) * along.0 + (at.y - from.y) * along.1) / length;
        let share = share.clamp(0.0, 1.0);
        let on = Pos::new(from.x + along.0 * share, from.y + along.1 * share);
        distance(on, at)
    });
    let (piece, _) = nearest(pieces.collect()).unwrap_or_default();
    bends.insert(piece, at);
    bends
}

#[on_command(EditModelicaDiagramBend)]
fn edit_bend(
    trigger: On<EditModelicaDiagramBend>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let [x, y] = finite([request.x, request.y])?;
        change(world, tab, |scene| {
            let id = wire(scene, &request.wire)?;
            let edge = scene.edge(id).ok_or("the wire is gone")?;
            let ends = scene.edge_endpoint_positions(edge);
            let ends = ends.ok_or("the wire has no ends")?;
            let points = rebent(ends, &edge.waypoints, Pos::new(x, y), request.remove);
            Ok(vec![SceneEvent::EdgeWaypointsChanged { id, points }])
        })
    })
}

/// The two ends of a wire as the source names them.
fn ends(scene: &Scene, key: &str) -> Result<[pretty::PortRef; 2], String> {
    let edge = scene.edge(wire(scene, key)?).ok_or("the wire is gone")?;
    let end = |port: &PortRef| {
        let component = scene.node(port.node)?.origin.as_deref()?;
        Some(pretty::PortRef::new(component, port.port.as_str()))
    };
    let ends = end(&edge.from).zip(end(&edge.to));
    let (from, to) = ends.ok_or("the wire connects no components")?;
    Ok([from, to])
}

#[on_command(ReverseModelicaDiagramWire)]
fn reverse_wire(
    trigger: On<ReverseModelicaDiagramWire>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        edit_source(world, tab, |scene, class| {
            let [from, to] = ends(scene, &request.wire)?;
            let class = class.to_owned();
            Ok(vec![ModelicaOp::ReverseConnection { class, from, to }])
        })
    })
}

/// `#rrggbb` as the numbers the source has.
fn rgb(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#').filter(|text| text.len() == 6)?;
    let number = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = number.to_be_bytes();
    Some([r, g, b])
}

#[on_command(StyleModelicaDiagramWire)]
fn style_wire(
    trigger: On<StyleModelicaDiagramWire>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    let color = request.color.as_deref();
    let color = color.map(|text| rgb(text).ok_or_else(|| format!("`{text}` is no colour")));
    let color = color.transpose()?;
    let thickness = request.thickness;
    if thickness.is_some_and(|thickness| !THICKNESS.contains(&thickness)) {
        return Err(format!("a wire's thickness is in {THICKNESS:?}"));
    }
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        edit_source(world, tab, |scene, class| {
            let [from, to] = ends(scene, &request.wire)?;
            Ok(vec![ModelicaOp::SetConnectionLineStyle {
                class: class.to_owned(),
                from,
                to,
                color,
                thickness,
                smooth_bezier: request.smooth,
            }])
        })
    })
}

#[on_command(DeleteModelicaDiagramElements)]
fn delete_elements(
    trigger: On<DeleteModelicaDiagramElements>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let state = diagram(world, tab)?;
        let scene = &state.canvas.scene;
        let mut own = Vec::new();
        let mut events = Vec::new();
        let mut removed = Vec::new();
        for key in &request.nodes {
            let found = find_node(scene, key);
            let (id, node) = found.ok_or_else(|| format!("the diagram has no `{key}`"))?;
            if node.origin.is_none() {
                own.push(id);
                continue;
            }
            let wires = scene.edges();
            let wires = wires.filter(|(wire, edge)| {
                (edge.from.node == id || edge.to.node == id) && !removed.contains(*wire)
            });
            let orphaned_edges: Vec<_> = wires.map(|(wire, _)| *wire).collect();
            removed.extend(&orphaned_edges);
            events.push(SceneEvent::NodeDeleted { id, orphaned_edges });
        }
        for key in &request.wires {
            let id = wire(scene, key)?;
            if !removed.contains(&id) {
                events.push(SceneEvent::EdgeDeleted { id });
            }
        }
        // Each text removed from the source renumbers those after it.
        let number = |event: &SceneEvent| match event {
            SceneEvent::NodeDeleted { id, .. } => {
                let node = scene.node(*id).filter(|node| node.kind == TEXT_NODE_KIND);
                let origin = node.and_then(|node| node.origin.as_deref());
                origin.and_then(|origin| origin.strip_prefix("text:")?.parse::<usize>().ok())
            }
            _ => None,
        };
        events.sort_by_key(|event| std::cmp::Reverse(number(event)));
        if !events.is_empty() {
            change(world, tab, |_| Ok(events))?;
        }
        if !own.is_empty() {
            with_scene(world, tab, |scene| {
                for id in own {
                    scene.remove_node(id);
                }
            });
        }
        Ok(())
    })
}

#[on_command(SelectModelicaDiagramElements)]
fn select_elements(
    trigger: On<SelectModelicaDiagramElements>,
    mut state: ResMut<CanvasDiagramState>,
    mut feed: ResMut<DiagramFeed>,
) -> Outcome {
    let request = trigger.event();
    let tab = feed.shown_tab(request.view_id)?;
    let canvas = &mut state.tab_mut(tab).ok_or("the diagram is gone")?.canvas;
    let nodes = request.nodes.iter();
    let nodes = nodes.filter_map(|key| Some(SelectItem::Node(find_node(&canvas.scene, key)?.0)));
    let wires = request.wires.iter();
    let wires = wires.filter_map(|key| Some(SelectItem::Edge(wire(&canvas.scene, key).ok()?)));
    let mut selection = lunco_canvas::Selection::default();
    for item in nodes.chain(wires) {
        selection.add(item);
    }
    canvas.selection = selection;
    feed.reported(request.nodes.clone(), request.wires.clone());
    done()
}

#[on_command(OpenModelicaDiagramNode)]
fn open_node(
    trigger: On<OpenModelicaDiagramNode>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let state = diagram(world, tab)?;
        let node = find_node(&state.canvas.scene, &request.key);
        let data = node.and_then(|(_, node)| node.data.downcast_ref::<IconNodeData>());
        // A text or plot has no class to open.
        if let Some(data) = data {
            let qualified = data.qualified_type.clone();
            world.trigger(DrillIntoClassRequested { qualified });
        }
        Ok(())
    })
}

#[on_command(AddModelicaDiagramNode)]
fn add_node(
    trigger: On<AddModelicaDiagramNode>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let [x, y] = finite([request.x, request.y])?;
        add_component(world, tab, &request.class, Pos::new(x, y))
    })
}

pub(super) fn add_component(
    world: &mut World,
    tab: Tab,
    class: &str,
    at: Pos,
) -> Result<(), String> {
    let part = lunco_modelica_index::visual_diagram::library_class_by_path(class);
    let part = part.ok_or_else(|| format!("the libraries have no class `{class}`"))?;
    edit_source(world, tab, |scene, into| {
        let name = ops::pick_add_instance_name(&part, scene);
        Ok(vec![ops::op_add_component_with_name(
            &part, &name, at, into,
        )])
    })
}

/// A signal of the shown document, as a plot shows it; empty for none.
fn signal(world: &World, doc: DocumentId, path: &str) -> Result<PlotNodeData, String> {
    if path.is_empty() {
        return Ok(PlotNodeData::default());
    }
    let signals = live::varying_signals(world, doc);
    if !signals.iter().any(|(_, signal)| signal == path) {
        return Err(format!("no run of the model has the signal `{path}`"));
    }
    Ok(PlotNodeData {
        binding: PlotBinding::Doc { doc_id: doc.raw() },
        signal_path: path.to_owned(),
        title: String::new(),
    })
}

#[on_command(AddModelicaDiagramPlot)]
fn add_plot(
    trigger: On<AddModelicaDiagramPlot>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let [x, y] = finite([request.x, request.y])?;
        let data = signal(world, tab.1, &request.signal)?;
        with_scene(world, tab, |scene| {
            let id = scene.alloc_node_id();
            let none = lunco_viz::ChannelDragPayload {
                entity_bits: 0,
                path: "".into(),
            };
            let mut plot = lunco_viz::plot_node_at(id, Pos::new(x, y), &none);
            plot.data = std::sync::Arc::new(data);
            plot.rect = CanvasRect::from_min_size(Pos::new(x, y), PLOT[0], PLOT[1]);
            scene.insert_node(plot);
        });
        Ok(())
    })
}

#[on_command(BindModelicaDiagramPlot)]
fn bind_plot(
    trigger: On<BindModelicaDiagramPlot>,
    feed: Res<DiagramFeed>,
    mut commands: Commands,
) -> Outcome {
    let request = trigger.event().clone();
    later(&mut commands, &feed, request.view_id, move |world, tab| {
        let data = signal(world, tab.1, &request.signal)?;
        with_scene(world, tab, |scene| {
            let found = find_node(scene, &request.key).map(|(id, _)| id);
            let node = found.and_then(|id| scene.node_mut(id));
            let node = node.filter(|node| node.data.downcast_ref::<PlotNodeData>().is_some());
            let node = node.ok_or_else(|| format!("the diagram has no plot `{}`", request.key))?;
            node.data = std::sync::Arc::new(data);
            Ok(())
        })
    })
}

#[on_command(ShowModelicaDiagramWires)]
fn show_wires(
    trigger: On<ShowModelicaDiagramWires>,
    mut state: ResMut<CanvasDiagramState>,
    feed: Res<DiagramFeed>,
) -> Outcome {
    let tab = feed.shown_tab(trigger.event().view_id)?;
    let tab = state.tab_mut(tab).ok_or("the diagram is gone")?;
    tab.canvas.show_edges = trigger.event().shown;
    done()
}

register_commands!(
    move_nodes,
    resize_node,
    connect_ports,
    bend_wire,
    edit_bend,
    reverse_wire,
    style_wire,
    delete_elements,
    select_elements,
    open_node,
    add_node,
    add_plot,
    bind_plot,
    show_wires
);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bend_goes_into_the_piece_under_the_pointer() {
        let at = Pos::new;
        let ends = (at(0.0, 0.0), at(20.0, 10.0));
        let bends = [at(10.0, 0.0), at(10.0, 10.0)];
        let added = rebent(ends, &bends, at(10.5, 4.0), false);
        assert_eq!(added, [bends[0], at(10.5, 4.0), bends[1]]);
        let added = rebent(ends, &[], at(5.0, 5.0), false);
        assert_eq!(added, [at(5.0, 5.0)]);
        assert_eq!(rebent(ends, &bends, at(9.0, 9.0), true), [bends[0]]);
        assert!(rebent(ends, &[], at(9.0, 9.0), true).is_empty());
    }

    #[test]
    fn a_colour_has_six_digits() {
        assert_eq!(rgb("#ff8000"), Some([255, 128, 0]));
        assert_eq!(rgb("#ff80"), None);
        assert_eq!(rgb("red"), None);
    }
}
