//! `<diagram>` for runtime UI surfaces: nodes and wires the user can select,
//! move, connect and delete.
//!
//! ```html
//! <diagram id="network" tag:ui_diagram="cooling" tag:aria_label="Cooling loop" />
//! ```
//!
//! The surface's manifest declares the diagram `cooling`: the data sources of
//! its nodes and wires, the kinds of node, and the actions and context menus.
//! A kind gives the node's size, its ports, an HTML template filled with the
//! row's fields, and vector shapes drawn over it. The Twin publishes the rows
//! with `SetRuntimeUiDataSource`; publishing changed fields updates the HTML in
//! place and leaves the view and the selection alone.
//!
//! The rows belong to the Twin. An edit shows at once and emits `edit_action`
//! with `edit` = `move`, `connect` or `delete`; the Twin publishes the source
//! again to confirm or refuse it. A row that cannot be shown raises a
//! `value-dropped` diagnostic and the rest of the diagram is drawn.
//!
//! The left button selects, drags nodes, draws a wire from a port and spans a
//! selection box; the middle or right button pans, the wheel zooms, and a right
//! click opens the context menu. With the keyboard focus, Delete removes the
//! selection, Escape ends the gesture and Home fits the diagram to its node.
//! The gestures are `lunco-canvas`'s. Classes for the stylesheet:
//! `diagram-node` with `diagram-node-<kind>`, and `menu-popup` with the menu
//! items' classes. Text in a node is drawn above every node and wire. Give the
//! element a size and `overflow: clip`.

use super::chart::{COLOR_NAMES, theme_color};
use super::diagram_draw::{
    self as draw, DiagramOutline, DiagramPicture, DiagramShape, DiagramStroke, Drawing,
};
use super::menu::{RuntimeUiHtmlMenu, drive_menu};
use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::tab_navigation::{NavAction, TabIndex};
use bevy::input_focus::{FocusCause, FocusedInput, InputFocus};
use bevy::ui::{ComputedUiRenderTargetInfo, UiGlobalTransform};
use bevy_ui_widgets::{MenuAction, MenuEvent};
use lunco_canvas::{
    CanvasOps, DefaultTool, Edge, EdgeId, InputEvent, Modifiers, MouseButton, Node as CanvasNode,
    NodeId, Port, PortDir, PortId, PortRef, Pos, Rect as WorldRect, Scene, SceneEvent, SelectItem,
    Selection, Tool, ToolOutcome, Viewport, ViewportConfig, port_edge_dir, route_orthogonal,
    scene::empty_node_data,
};
use std::sync::Arc;

const ZOOM_PER_LINE: f32 = 1.15;
const PIXELS_PER_LINE: f32 = 40.0;
/// Length of a wire's first and last piece, in diagram units.
const WIRE_STUB: f32 = 18.0;
const PORT_RADIUS: f32 = 4.0;
/// Reach of a right click around a port, in diagram units, and a wire, in
/// logical pixels.
const PORT_REACH: f32 = 6.0;
const WIRE_REACH_PX: f32 = 4.0;
/// A right press that moves further than this pans and opens no menu.
const CLICK_TRAVEL_PX: f32 = 4.0;
/// Frames a menu waits for the layout to place its anchor.
const MENU_DELAY: u8 = 2;

#[derive(Component)]
struct DiagramElement;

/// A kind of node with its colours and assets resolved.
struct Look {
    icon: Arc<DiagramPicture>,
    template: Option<Handle<HtmlTemplate>>,
}

pub(super) struct ShownNode {
    key: String,
    kind: String,
    pub(super) icon: Arc<DiagramPicture>,
    /// The box holding the node's HTML, and the HTML itself.
    pub(super) body: Option<Entity>,
    content: Option<Entity>,
    fields: Row,
}

pub(super) struct ShownWire {
    key: String,
    directions: [PortDir; 2],
    pub(super) color: Color,
}

type Row = BTreeMap<String, String>;

/// Rows of one source by key.
type Rows = Vec<(String, Row)>;

#[derive(Component)]
pub(super) struct Diagram {
    pub(super) scene: Scene,
    pub(super) viewport: Viewport,
    pub(super) selection: Selection,
    pub(super) tool: DefaultTool,
    pub(super) nodes: HashMap<NodeId, ShownNode>,
    pub(super) wires: HashMap<EdgeId, ShownWire>,
    pub(super) drawing: Drawing,
    definition: Option<RuntimeUiDiagramDefinition>,
    looks: HashMap<String, Look>,
    /// Publications of the node and wire sources: newest, and shown.
    newest: [u64; 2],
    shown: Option<[u64; 2]>,
    /// Edited rows by source and key, with the publication they were edited
    /// after. Only a later one replaces the edit.
    held: HashMap<(Source, String), u64>,
    /// Edits to report.
    edits: Vec<HookValue>,
    /// Node and wire keys last reported as selected.
    reported: [Vec<String>; 2],
    menu_anchor: Entity,
    menu_delay: u8,
    right_travel: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    Nodes,
    Wires,
}

/// List the diagrams of mounted surfaces with what each one shows: node and
/// wire positions in window pixels, the zoom, the selection and the text sizes.
/// `surface` limits the list to one surface id; empty lists every diagram.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiDiagrams {
    pub surface: String,
}

fn shape_points(outline: &RuntimeUiDiagramOutline) -> Vec<f64> {
    match outline {
        RuntimeUiDiagramOutline::Line(points) | RuntimeUiDiagramOutline::Polygon(points) => {
            points.iter().flatten().copied().collect()
        }
        RuntimeUiDiagramOutline::Box(area) | RuntimeUiDiagramOutline::Ellipse(area) => {
            area.to_vec()
        }
    }
}

/// Validate a surface's diagram declarations against its data sources.
pub(super) fn validate_diagrams(surface: &RuntimeUiSurfaceDefinition) -> Result<(), String> {
    let mut ids = HashSet::new();
    for diagram in &surface.diagrams {
        let at = format!("diagram `{}` on `{}`", diagram.id, surface.id);
        if diagram.id.trim().is_empty() || !ids.insert(diagram.id.as_str()) {
            return Err(format!("{at}: a diagram needs a unique, non-empty id"));
        }
        if !surface.interactive {
            return Err(format!("{at}: a diagram needs an interactive surface"));
        }
        let menu = diagram.menu.as_ref();
        let menus = menu
            .into_iter()
            .flat_map(|menu| [&menu.node, &menu.wire, &menu.canvas])
            .flatten();
        for name in [&diagram.nodes, &diagram.wires].into_iter().chain(menus) {
            if !surface
                .data_sources
                .iter()
                .any(|source| source.source == *name)
            {
                return Err(format!(
                    "{at}: `{name}` is not one of the surface's data_sources"
                ));
            }
        }
        for action in [&diagram.edit_action, &diagram.select_action]
            .into_iter()
            .flatten()
            .chain(menu.map(|menu| &menu.action))
        {
            if action.trim().is_empty() {
                return Err(format!("{at}: an action must not be empty"));
            }
        }
        if diagram.kinds.is_empty() {
            return Err(format!("{at}: a diagram needs at least one kind of node"));
        }
        for (name, kind) in &diagram.kinds {
            let at = format!("{at}: kind `{name}`");
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(format!(
                    "{at}: a kind's name has only letters, digits, `-` and `_`"
                ));
            }
            if ![kind.width, kind.height]
                .iter()
                .all(|size| size.is_finite() && *size > 0.0)
            {
                return Err(format!("{at}: width and height must be positive"));
            }
            let mut ports = HashSet::new();
            for port in &kind.ports {
                if port.id.is_empty() || port.id.contains('.') || !ports.insert(port.id.as_str()) {
                    return Err(format!("{at}: every port needs a unique id without a dot"));
                }
                if !(port.x.is_finite() && port.y.is_finite()) {
                    return Err(format!("{at}: port `{}` needs a finite place", port.id));
                }
            }
            for shape in &kind.icon {
                let points = shape_points(&shape.outline);
                if points.is_empty()
                    || points.len() > draw::MAX_POINTS * 2
                    || !points.iter().all(|value| value.is_finite())
                    || !(shape.stroke_width.is_finite() && shape.stroke_width > 0.0)
                {
                    return Err(format!(
                        "{at}: an icon shape has 1 to {} finite points and a positive stroke_width",
                        draw::MAX_POINTS
                    ));
                }
                for color in [&shape.fill, &shape.stroke].into_iter().flatten() {
                    if !COLOR_NAMES.contains(&color.as_str()) {
                        return Err(format!(
                            "{at}: colour `{color}` is not one of {}",
                            COLOR_NAMES.join(", ")
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// A kind's icon and port dots for the shader, which works in `f32`.
fn picture(kind: &RuntimeUiDiagramKind, theme: &lunco_theme::Theme) -> DiagramPicture {
    let color = |name: &Option<String>| {
        name.as_deref()
            .map_or(Color::NONE, |name| bevy_color(theme_color(theme, name)))
    };
    let point = |x: f64, y: f64| vec2(x as f32, y as f32);
    let around = |[x, y, width, height]: [f64; 4]| {
        vec![
            point(x + width / 2.0, y + height / 2.0),
            point(width / 2.0, height / 2.0),
            Vec2::X,
        ]
    };
    let shapes = kind.icon.iter().map(|shape| {
        let list = |points: &[[f64; 2]]| points.iter().map(|[x, y]| point(*x, *y)).collect();
        let (outline, points) = match &shape.outline {
            RuntimeUiDiagramOutline::Line(points) => (DiagramOutline::Line, list(points)),
            RuntimeUiDiagramOutline::Polygon(points) => (DiagramOutline::Polygon, list(points)),
            RuntimeUiDiagramOutline::Box(area) => (DiagramOutline::Box, around(*area)),
            RuntimeUiDiagramOutline::Ellipse(area) => (DiagramOutline::Ellipse, around(*area)),
        };
        DiagramShape {
            outline,
            points,
            fill: color(&shape.fill),
            stroke: color(&shape.stroke),
            width: DiagramStroke::World(shape.stroke_width as f32),
        }
    });
    let ports = kind.ports.iter().map(|port| DiagramShape {
        outline: DiagramOutline::Ellipse,
        points: vec![point(port.x, port.y), Vec2::splat(PORT_RADIUS), Vec2::X],
        fill: bevy_color(theme.tokens.surface_raised),
        stroke: bevy_color(theme.tokens.text_subdued),
        width: DiagramStroke::World(1.5),
    });
    shapes.chain(ports).collect()
}

fn attach_diagrams(
    mut commands: Commands,
    elements: Query<(Entity, &Tags), (With<DiagramElement>, Without<Diagram>)>,
) {
    for (entity, tags) in &elements {
        if !tags.tags().contains_key("ui_diagram") {
            continue;
        }
        let menu_anchor = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    width: px(1.0),
                    height: px(1.0),
                    ..default()
                },
                RuntimeUiHtmlMenu,
                Tags::default(),
                ZIndex(3),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .observe(drive_menu)
            // What happens in the menu is not a gesture on the diagram.
            .observe(|mut event: On<PointerPress>| event.propagate(false))
            .observe(|mut event: On<PointerRelease>| event.propagate(false))
            .observe(|mut event: On<PointerClick>| event.propagate(false))
            .observe(|mut event: On<PointerDragStart>| event.propagate(false))
            .observe(|mut event: On<PointerDrag>| event.propagate(false))
            .observe(|mut event: On<PointerDragEnd>| event.propagate(false))
            .observe(|mut event: On<PointerScroll>| event.propagate(false))
            .id();
        let mut node = accesskit::Node::new(accesskit::Role::GraphicsDocument);
        if let Some(label) = tags.tags().get("aria_label") {
            node.set_label(label.clone());
        }
        let drawing = Drawing::spawn(&mut commands, entity);
        commands
            .entity(entity)
            .insert((
                Diagram::new(drawing, menu_anchor),
                Pickable::default(),
                AccessibilityNode(node),
                TabIndex(0),
            ))
            .observe(press)
            .observe(move_pointer)
            .observe(release)
            .observe(click)
            .observe(begin_drag)
            .observe(drag)
            .observe(end_drag)
            .observe(wheel)
            .observe(key);
    }
}

fn number(row: &Row, field: &str) -> Option<f32> {
    let value: f64 = row.get(field)?.trim().parse().ok()?;
    value.is_finite().then_some(value as f32)
}

fn keys(list: impl IntoIterator<Item = String>) -> HookValue {
    HookValue::Array(list.into_iter().map(HookValue::str).collect())
}

impl Diagram {
    fn new(drawing: Drawing, menu_anchor: Entity) -> Self {
        Self {
            scene: Scene::new(),
            viewport: Viewport {
                config: ViewportConfig {
                    zoom_min: 0.05,
                    zoom_max: 20.0,
                    ..default()
                },
                ..default()
            },
            selection: Selection::default(),
            tool: DefaultTool::new().without_waypoint_editing(),
            nodes: default(),
            wires: default(),
            drawing,
            definition: None,
            looks: default(),
            newest: [0; 2],
            shown: None,
            held: default(),
            edits: default(),
            reported: default(),
            menu_anchor,
            menu_delay: 0,
            right_travel: 0.0,
        }
    }

    pub(super) fn screen(&self) -> WorldRect {
        let size = self.drawing.size;
        WorldRect::from_min_size(Pos::new(0.0, 0.0), size.x, size.y)
    }

    fn node_id(&self, key: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .find_map(|(id, node)| (node.key == key).then_some(*id))
    }

    /// Bring nodes and wires in line with the published rows. Returns what
    /// could not be shown.
    fn apply(&mut self, nodes: &Rows, wires: &Rows) -> Vec<String> {
        let Some(definition) = self.definition.clone() else {
            return Vec::new();
        };
        let mut problems = Vec::new();
        self.held.retain(|(source, _), since| {
            let newest = self.newest[*source as usize];
            *since >= newest
        });
        let mut ids: HashMap<String, NodeId> = self
            .nodes
            .iter()
            .map(|(id, node)| (node.key.clone(), *id))
            .collect();
        let mut stay = HashSet::new();
        for (key, row) in nodes {
            let kind = row.get("kind").map(String::as_str).unwrap_or_default();
            let (Some(look), Some(shape)) = (self.looks.get(kind), definition.kinds.get(kind))
            else {
                problems.push(format!("node `{key}` has the unknown kind `{kind}`"));
                continue;
            };
            let (Some(x), Some(y)) = (number(row, "x"), number(row, "y")) else {
                problems.push(format!("node `{key}` needs the numbers `x` and `y`"));
                continue;
            };
            let known = ids.get(key).copied();
            let held = self.held.contains_key(&(Source::Nodes, key.clone()));
            let at = match known.and_then(|id| self.scene.node(id)) {
                Some(node) if held => node.rect.min,
                // Deleted here, and not yet confirmed or refused.
                None if held => continue,
                _ => Pos::new(x, y),
            };
            let id = known.unwrap_or_else(|| self.scene.alloc_node_id());
            ids.insert(key.clone(), id);
            stay.insert(id);
            self.scene.insert_node(CanvasNode {
                id,
                rect: WorldRect::from_min_size(at, shape.width as f32, shape.height as f32),
                kind: kind.into(),
                data: empty_node_data(),
                ports: shape
                    .ports
                    .iter()
                    .map(|port| Port {
                        id: PortId::new(port.id.as_str()),
                        local_offset: Pos::new(port.x as f32, port.y as f32),
                        kind: default(),
                    })
                    .collect(),
                label: String::new(),
                origin: Some(key.clone()),
                resizable: false,
                visual_rect: None,
            });
            let shown = self.nodes.entry(id).or_insert_with(|| ShownNode {
                key: key.clone(),
                kind: String::new(),
                icon: default(),
                body: None,
                content: None,
                fields: default(),
            });
            shown.icon = look.icon.clone();
            shown.kind = kind.to_owned();
        }
        let gone: Vec<NodeId> = self
            .scene
            .nodes()
            .map(|(id, _)| *id)
            .filter(|id| !stay.contains(id))
            .collect();
        for id in gone {
            self.scene.remove_node(id);
        }

        let mut wire_ids: HashMap<String, EdgeId> = self
            .wires
            .iter()
            .map(|(id, wire)| (wire.key.clone(), *id))
            .collect();
        let mut stay = HashSet::new();
        for (key, row) in wires {
            if self.held.contains_key(&(Source::Wires, key.clone())) {
                continue;
            }
            let end = |field: &str| {
                let text = row.get(field).map(String::as_str).unwrap_or_default();
                let found = text.rsplit_once('.').and_then(|(node, port)| {
                    let id = *ids.get(node)?;
                    let node = self.scene.node(id)?;
                    let place = node.ports.iter().find(|p| p.id.as_str() == port)?;
                    let half = [node.rect.width() * 0.5, node.rect.height() * 0.5];
                    let direction = port_edge_dir(
                        place.local_offset.x / half[0] - 1.0,
                        place.local_offset.y / half[1] - 1.0,
                    );
                    Some((
                        PortRef {
                            node: id,
                            port: place.id.clone(),
                        },
                        direction,
                    ))
                });
                found.ok_or_else(|| text.to_owned())
            };
            let ((from, out), (to, into)) = match (end("from"), end("to")) {
                (Ok(from), Ok(to)) => (from, to),
                (Err(end), _) | (_, Err(end)) => {
                    // A node deleted here takes its wires along.
                    let deleted = end.rsplit_once('.').is_some_and(|(node, _)| {
                        self.held.contains_key(&(Source::Nodes, node.to_owned()))
                    });
                    if !deleted {
                        problems.push(format!("wire `{key}` ends at the unknown port `{end}`"));
                    }
                    continue;
                }
            };
            let id = *wire_ids
                .entry(key.clone())
                .or_insert_with(|| self.scene.alloc_edge_id());
            stay.insert(id);
            self.scene.insert_edge(Edge {
                id,
                from,
                to,
                kind: default(),
                data: empty_node_data(),
                origin: Some(key.clone()),
                waypoints: Vec::new(),
                waypoints_authored: false,
            });
            self.wires.insert(
                id,
                ShownWire {
                    key: key.clone(),
                    directions: [out, into],
                    color: Color::NONE,
                },
            );
        }
        let gone: Vec<EdgeId> = self
            .scene
            .edges()
            .map(|(id, _)| *id)
            .filter(|id| !stay.contains(id))
            .collect();
        for id in gone {
            self.scene.remove_edge(id);
        }
        self.route();
        self.prune();
        problems
    }

    /// Lay every wire along the axes between its ports.
    fn route(&mut self) {
        let routes: Vec<(EdgeId, Vec<Pos>)> = self
            .scene
            .edges()
            .filter_map(|(id, edge)| {
                let (from, to) = self.scene.edge_endpoint_positions(edge)?;
                let [out, into] = self.wires.get(id)?.directions;
                let points = route_orthogonal(from, out, to, into, WIRE_STUB);
                let inner = points.len().saturating_sub(1).max(1);
                Some((*id, points.get(1..inner).unwrap_or_default().to_vec()))
            })
            .collect();
        for (id, points) in routes {
            if let Some(edge) = self.scene.edge_mut(id) {
                edge.waypoints = points;
            }
        }
    }

    /// Forget the selection of what left the scene.
    fn prune(&mut self) {
        let gone: Vec<SelectItem> = self
            .selection
            .iter()
            .filter(|item| match item {
                SelectItem::Node(id) => self.scene.node(*id).is_none(),
                SelectItem::Edge(id) => self.scene.edge(*id).is_none(),
            })
            .copied()
            .collect();
        for item in gone {
            self.selection.remove(item);
        }
        self.drawing.stale = true;
    }

    fn input(&mut self, event: InputEvent) -> ToolOutcome {
        let read_only = self
            .definition
            .as_ref()
            .is_none_or(|definition| definition.edit_action.is_none());
        let mut events = Vec::new();
        let outcome = self.tool.handle(
            &event,
            &mut CanvasOps {
                scene: &mut self.scene,
                selection: &mut self.selection,
                viewport: &mut self.viewport,
                events: &mut events,
                read_only,
                movable_layout: false,
                snap: None,
                show_edges: true,
            },
        );
        if outcome == ToolOutcome::Consumed {
            self.drawing.stale = true;
            self.route();
        }
        self.note_edits(events);
        outcome
    }

    /// Turn what the tool did into the edits to report.
    fn note_edits(&mut self, events: Vec<SceneEvent>) {
        let (mut moved, mut nodes, mut wires) = (Vec::new(), Vec::new(), Vec::new());
        for event in events {
            match event {
                SceneEvent::NodeMoved { id, new_min, .. } => {
                    if let Some(node) = self.nodes.get(&id) {
                        self.held
                            .insert((Source::Nodes, node.key.clone()), self.newest[0]);
                        moved.push(HookValue::map([
                            ("key", HookValue::str(node.key.clone())),
                            ("x", HookValue::Float(f64::from(new_min.x))),
                            ("y", HookValue::Float(f64::from(new_min.y))),
                        ]));
                    }
                }
                SceneEvent::EdgeCreated { from, to, .. } => {
                    let end = |port: &PortRef| {
                        let node = self.nodes.get(&port.node)?;
                        Some(HookValue::str(format!(
                            "{}.{}",
                            node.key,
                            port.port.as_str()
                        )))
                    };
                    if let (Some(from), Some(to)) = (end(&from), end(&to)) {
                        self.edits.push(HookValue::map([
                            ("edit", HookValue::str("connect")),
                            ("from", from),
                            ("to", to),
                        ]));
                    }
                }
                SceneEvent::NodeDeleted { id, .. } => {
                    if let Some(node) = self.nodes.get(&id) {
                        self.held
                            .insert((Source::Nodes, node.key.clone()), self.newest[0]);
                        nodes.push(node.key.clone());
                    }
                }
                SceneEvent::EdgeDeleted { id } => {
                    if let Some(wire) = self.wires.get(&id) {
                        self.held
                            .insert((Source::Wires, wire.key.clone()), self.newest[1]);
                        wires.push(wire.key.clone());
                    }
                }
                _ => {}
            }
        }
        if !moved.is_empty() {
            self.edits.push(HookValue::map([
                ("edit", HookValue::str("move")),
                ("nodes", HookValue::Array(moved)),
            ]));
        }
        if !nodes.is_empty() || !wires.is_empty() {
            self.edits.push(HookValue::map([
                ("edit", HookValue::str("delete")),
                ("nodes", keys(nodes)),
                ("wires", keys(wires)),
            ]));
        }
    }

    /// Selected node and wire keys, sorted.
    fn selected(&self) -> [Vec<String>; 2] {
        let mut nodes: Vec<String> = self
            .selection
            .nodes()
            .iter()
            .filter_map(|id| Some(self.nodes.get(id)?.key.clone()))
            .collect();
        let mut wires: Vec<String> = self
            .selection
            .edges()
            .iter()
            .filter_map(|id| Some(self.wires.get(id)?.key.clone()))
            .collect();
        nodes.sort();
        wires.sort();
        [nodes, wires]
    }
}

fn rows_of(forms: &RuntimeUiForms, surface: &RuntimeUiSurfaceDefinition, source: &str) -> Rows {
    let key = surface
        .data_sources
        .iter()
        .find(|declared| declared.source == source)
        .map(|declared| declared.key.as_str())
        .unwrap_or_default();
    forms
        .published_rows(&surface.namespace, source)
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let fields: Row = collection_item_fields(row, key)?.into_iter().collect();
            Some((fields.get(key)?.clone(), fields))
        })
        .collect()
}

#[derive(SystemParam)]
struct DiagramFeeds<'w, 's> {
    manifest: Res<'w, RuntimeUiManifestState>,
    forms: Res<'w, RuntimeUiForms>,
    server: Res<'w, AssetServer>,
    theme: Option<Res<'w, lunco_theme::Theme>>,
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface)>,
    parents: Query<'w, 's, &'static ChildOf>,
}

/// Fill each diagram from its definition and data sources.
fn sync_diagrams(
    mut commands: Commands,
    feeds: DiagramFeeds,
    mut diagrams: Query<(Entity, &Tags, &mut Diagram)>,
    mut properties: Query<&mut TemplateProperties>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
) {
    let themed = feeds.theme.as_ref().is_some_and(|theme| theme.is_changed());
    for (entity, tags, mut diagram) in &mut diagrams {
        if !feeds.manifest.is_changed()
            && !feeds.forms.is_changed()
            && !themed
            && diagram.shown == Some(diagram.newest)
        {
            continue;
        }
        let Some(id) = tags.tags().get("ui_diagram") else {
            continue;
        };
        let Some((_, surface)) = runtime_ui_surface_ancestor(entity, &feeds.roots, &feeds.parents)
            .and_then(|root| feeds.roots.get(root).ok())
        else {
            continue;
        };
        let declared = feeds
            .manifest
            .manifest()
            .into_iter()
            .flat_map(|manifest| &manifest.surfaces)
            .find(|definition| definition.id == surface.layout_id)
            .and_then(|definition| {
                let diagram = definition
                    .diagrams
                    .iter()
                    .find(|diagram| diagram.id == *id)?;
                Some((definition, diagram))
            });
        let Some((definition, declared)) = declared else {
            warn_once!(
                "[runtime-ui] `<diagram tag:ui_diagram=\"{id}\">` on surface `{}` names no diagram its manifest declares",
                surface.layout_id
            );
            continue;
        };
        let diagram = &mut *diagram;
        let default_theme;
        let theme = match feeds.theme.as_deref() {
            Some(theme) => theme,
            None => {
                default_theme = lunco_theme::Theme::default();
                &default_theme
            }
        };
        let redefined = diagram.definition.as_ref() != Some(declared);
        if redefined || themed {
            diagram.looks = declared
                .kinds
                .iter()
                .map(|(name, kind)| {
                    let template = kind.template.as_ref().and_then(|path| {
                        lunco_assets_core::asset_path::load_asset_path(path, None, None, None)
                            .map(|path| feeds.server.load(path))
                            .map_err(|error| warn!("[runtime-ui] node template: {error}"))
                            .ok()
                    });
                    let look = Look {
                        icon: Arc::new(picture(kind, theme)),
                        template,
                    };
                    (name.clone(), look)
                })
                .collect();
            diagram.shown = None;
        }
        if redefined {
            diagram.definition = Some(declared.clone());
            for (_, node) in diagram.nodes.drain() {
                if let Some(body) = node.body {
                    commands.entity(body).try_despawn();
                }
            }
            diagram.tool.cancel_in_flight();
        }
        diagram.newest = [&declared.nodes, &declared.wires].map(|source| {
            feeds
                .forms
                .data_source_revision(&definition.namespace, source)
        });
        // A gesture works on the scene it started with.
        if diagram.shown == Some(diagram.newest) || diagram.tool.is_active() {
            continue;
        }
        diagram.shown = Some(diagram.newest);
        let nodes = rows_of(&feeds.forms, definition, &declared.nodes);
        let wires = rows_of(&feeds.forms, definition, &declared.wires);
        let mut problems = diagram.apply(&nodes, &wires);

        for (key, row) in &wires {
            let color = match row.get("color").map(String::as_str) {
                None | Some("") => "muted",
                Some(name) if COLOR_NAMES.contains(&name) => name,
                Some(name) => {
                    problems.push(format!("wire `{key}` has the unknown colour `{name}`"));
                    "muted"
                }
            };
            if let Some(wire) = diagram.wires.values_mut().find(|wire| wire.key == *key) {
                wire.color = bevy_color(theme_color(theme, color));
            }
        }
        let scene = &diagram.scene;
        diagram.wires.retain(|id, _| scene.edge(*id).is_some());
        diagram.nodes.retain(|id, node| {
            let stays = scene.node(*id).is_some();
            if !stays && let Some(body) = node.body {
                commands.entity(body).try_despawn();
            }
            stays
        });
        for (key, row) in nodes {
            let Some(id) = diagram.node_id(&key) else {
                continue;
            };
            let Some((corner, size)) = diagram
                .scene
                .node(id)
                .map(|node| (node.rect.min, [node.rect.width(), node.rect.height()]))
            else {
                continue;
            };
            let Some(node) = diagram.nodes.get_mut(&id) else {
                continue;
            };
            if node.fields == row {
                continue;
            }
            let same_kind = node.fields.get("kind") == row.get("kind");
            if same_kind && let Some(content) = node.content {
                if let Ok(mut state) = properties.get_mut(content) {
                    for name in node.fields.keys().filter(|name| !row.contains_key(*name)) {
                        state.remove(name);
                    }
                    for (name, value) in &row {
                        state.set(name, value);
                    }
                    commands.queue(move |world: &mut World| {
                        compile_runtime_ui_context(world, content);
                    });
                }
            } else {
                if let Some(body) = node.body.take() {
                    commands.entity(body).try_despawn();
                }
                node.content = None;
                if let Some(template) = diagram
                    .looks
                    .get(&node.kind)
                    .and_then(|look| look.template.clone())
                {
                    let mut state = TemplateProperties::default();
                    for (name, value) in &row {
                        state.set(name, value);
                    }
                    let body = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(corner.x),
                                top: px(corner.y),
                                width: px(size[0]),
                                height: px(size[1]),
                                ..default()
                            },
                            ClassList::new(&format!("diagram-node diagram-node-{}", node.kind)),
                            ZIndex(2),
                            Pickable::IGNORE,
                            ChildOf(diagram.drawing.pictures),
                        ))
                        .id();
                    let content = commands
                        .spawn((Node::default(), HtmlNode(template), state, ChildOf(body)))
                        .id();
                    (node.body, node.content) = (Some(body), Some(content));
                }
            }
            node.fields = row;
        }

        let subject = format!("diagram:{id}");
        if problems.is_empty() {
            diagnostics.resolve(
                &surface.layout_id,
                RuntimeUiDiagnosticKind::ValueDropped,
                &subject,
            );
        } else {
            diagnostics.report(RuntimeUiDiagnostic {
                surface: surface.layout_id.clone(),
                kind: RuntimeUiDiagnosticKind::ValueDropped,
                file: surface.source.clone(),
                subject,
                reason: format!("diagram `{id}` does not show: {}", problems.join("; ")),
            });
        }
    }
}

/// Emit what the user did, and open the context menu once it is placed.
fn report_diagrams(
    mut commands: Commands,
    mut diagrams: Query<(Entity, &mut Diagram)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    workspace: Option<Res<WorkspaceResource>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    exposures: Option<Res<EngineExposures>>,
) {
    for (entity, mut diagram) in &mut diagrams {
        if diagram.menu_delay > 0 {
            diagram.menu_delay -= 1;
            if diagram.menu_delay == 0 {
                commands.trigger(MenuEvent {
                    source: diagram.menu_anchor,
                    action: MenuAction::Open(NavAction::First),
                });
            }
        }
        if !diagram.is_changed() {
            continue;
        }
        let selected = diagram.selected();
        if diagram.edits.is_empty() && diagram.reported == selected {
            continue;
        }
        let edits = std::mem::take(&mut diagram.edits);
        let selection = (!diagram.tool.is_active() && diagram.reported != selected).then(|| {
            diagram.reported = selected.clone();
            let [nodes, wires] = selected;
            HookValue::map([("nodes", keys(nodes)), ("wires", keys(wires))])
        });
        let Some((_, surface)) = runtime_ui_surface_ancestor(entity, &roots, &parents)
            .and_then(|root| roots.get(root).ok())
        else {
            continue;
        };
        let Some(definition) = &diagram.definition else {
            continue;
        };
        let scope =
            surface.action_scope(workspace.as_deref(), scene.as_deref(), exposures.as_deref());
        let edits = edits
            .into_iter()
            .map(|edit| (&definition.edit_action, edit));
        let selection = selection
            .into_iter()
            .map(|selection| (&definition.select_action, selection));
        for (action, mut parameters) in edits.chain(selection) {
            let Some(action) = action.clone() else {
                continue;
            };
            if let HookValue::Map(fields) = &mut parameters {
                fields.push(("diagram".to_owned(), HookValue::str(definition.id.clone())));
            }
            commands.trigger(RuntimeUiAction {
                scope,
                action,
                parameters,
                source: entity,
            });
        }
    }
}

#[derive(SystemParam)]
struct DiagramPointer<'w, 's> {
    diagrams: Query<
        'w,
        's,
        (
            &'static mut Diagram,
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static ComputedUiRenderTargetInfo,
        ),
    >,
    keys: Res<'w, ButtonInput<KeyCode>>,
    ui_scale: Res<'w, UiScale>,
}

impl DiagramPointer<'_, '_> {
    /// Run `act` with the diagram and the pointer in its logical pixels.
    fn with(
        &mut self,
        entity: Entity,
        pointer: Vec2,
        act: impl FnOnce(&mut Diagram, Pos, Modifiers),
    ) {
        let Ok((mut diagram, node, transform, target)) = self.diagrams.get_mut(entity) else {
            return;
        };
        let at = pointer * target.scale_factor() / self.ui_scale.0;
        let Some(at) = node.normalize_point(*transform, at) else {
            return;
        };
        let at = (at + 0.5).clamp(Vec2::ZERO, Vec2::ONE) * diagram.drawing.size;
        let pressed = |keys: [KeyCode; 2]| self.keys.any_pressed(keys);
        let modifiers = Modifiers {
            shift: pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
            ctrl: pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
            alt: pressed([KeyCode::AltLeft, KeyCode::AltRight]),
        };
        act(&mut diagram, Pos::new(at.x, at.y), modifiers);
    }
}

fn press(
    mut event: On<PointerPress>,
    mut commands: Commands,
    mut pointer: DiagramPointer,
    mut focus: ResMut<InputFocus>,
) {
    event.propagate(false);
    // Delete and Escape go to the diagram the pointer was last used on.
    focus.set(event.entity, FocusCause::Pressed);
    let button = event.button;
    pointer.with(
        event.entity,
        event.pointer.position,
        |diagram, screen, modifiers| {
            commands.trigger(MenuEvent {
                source: diagram.menu_anchor,
                action: MenuAction::CloseAll,
            });
            diagram.right_travel = 0.0;
            if button == PointerButton::Primary {
                let world = diagram.viewport.screen_to_world(screen, diagram.screen());
                diagram.input(InputEvent::PointerDown {
                    button: MouseButton::Primary,
                    world,
                    screen,
                    modifiers,
                });
            }
        },
    );
}

fn move_pointer(event: On<PointerMove>, mut pointer: DiagramPointer) {
    pointer.with(
        event.entity,
        event.pointer.position,
        |diagram, screen, modifiers| {
            if diagram.tool.is_active() {
                let world = diagram.viewport.screen_to_world(screen, diagram.screen());
                diagram.input(InputEvent::PointerMove {
                    world,
                    screen,
                    modifiers,
                });
            }
        },
    );
}

fn finish(diagram: &mut Diagram, screen: Pos, modifiers: Modifiers) {
    if diagram.tool.is_active() {
        let world = diagram.viewport.screen_to_world(screen, diagram.screen());
        diagram.input(InputEvent::PointerUp {
            button: MouseButton::Primary,
            world,
            screen,
            modifiers,
        });
    }
}

fn release(event: On<PointerRelease>, mut pointer: DiagramPointer) {
    if event.button == PointerButton::Primary {
        pointer.with(event.entity, event.pointer.position, finish);
    }
}

/// A right click opens the menu of the node, wire or canvas under it.
fn click(
    mut event: On<PointerClick>,
    mut pointer: DiagramPointer,
    mut anchors: Query<(&mut Node, &mut Tags), With<RuntimeUiHtmlMenu>>,
) {
    event.propagate(false);
    if event.button != PointerButton::Secondary {
        return;
    }
    pointer.with(
        event.entity,
        event.pointer.position,
        |diagram, screen, _| {
            let Some((id, menu)) = diagram
                .definition
                .as_ref()
                .and_then(|definition| Some((definition.id.clone(), definition.menu.clone()?)))
            else {
                return;
            };
            if diagram.right_travel > CLICK_TRAVEL_PX || diagram.tool.is_active() {
                return;
            }
            let world = diagram.viewport.screen_to_world(screen, diagram.screen());
            let node = diagram.scene.hit_node(world, PORT_REACH).map(|(id, _)| id);
            let reach = WIRE_REACH_PX / diagram.viewport.zoom;
            let wire = match node {
                Some(_) => None,
                None => diagram.scene.hit_edge(world, reach),
            };
            let (source, target) = if let Some(node) = node.and_then(|id| diagram.nodes.get(&id)) {
                (menu.node, Some(("node", node.key.clone())))
            } else if let Some(wire) = wire.and_then(|id| diagram.wires.get(&id)) {
                (menu.wire, Some(("wire", wire.key.clone())))
            } else {
                (menu.canvas, None)
            };
            if let Some(item) = node.map(SelectItem::Node).or(wire.map(SelectItem::Edge))
                && !diagram.selection.contains(item)
            {
                diagram.selection.set(item);
                diagram.drawing.stale = true;
            }
            let Some(source) = source else {
                return;
            };
            let Ok((mut node, mut tags)) = anchors.get_mut(diagram.menu_anchor) else {
                return;
            };
            (node.left, node.top) = (px(screen.x), px(screen.y));
            *tags = Tags::default();
            for (name, value) in [
                ("ui_source", source),
                ("ui_action", menu.action),
                ("diagram", id),
                ("x", world.x.to_string()),
                ("y", world.y.to_string()),
            ]
            .into_iter()
            .chain(target)
            {
                tags.insert(name.to_owned(), value);
            }
            diagram.menu_delay = MENU_DELAY;
        },
    );
}

fn begin_drag(mut event: On<PointerDragStart>) {
    event.propagate(false);
}

fn drag(mut event: On<PointerDrag>, mut pointer: DiagramPointer) {
    event.propagate(false);
    if event.button == PointerButton::Primary {
        return;
    }
    let (delta, travel) = (event.delta, event.distance.length());
    pointer.with(event.entity, event.pointer.position, |diagram, _, _| {
        diagram.right_travel = diagram.right_travel.max(travel);
        let zoom = diagram.viewport.zoom;
        diagram
            .viewport
            .pan_by_world(-delta.x / zoom, -delta.y / zoom);
        diagram.drawing.stale = true;
    });
}

/// A release outside the diagram ends the gesture too.
fn end_drag(mut event: On<PointerDragEnd>, mut pointer: DiagramPointer) {
    event.propagate(false);
    if event.button == PointerButton::Primary {
        pointer.with(event.entity, event.pointer.position, finish);
    }
}

fn wheel(mut event: On<PointerScroll>, mut pointer: DiagramPointer) {
    event.propagate(false);
    let lines = match event.unit {
        bevy::input::mouse::MouseScrollUnit::Line => event.y,
        bevy::input::mouse::MouseScrollUnit::Pixel => event.y / PIXELS_PER_LINE,
    };
    pointer.with(
        event.entity,
        event.pointer.position,
        |diagram, screen, _| {
            let rect = diagram.screen();
            diagram
                .viewport
                .zoom_at(screen, ZOOM_PER_LINE.powf(lines), rect);
            diagram.drawing.stale = true;
        },
    );
}

fn key(mut event: On<FocusedInput<KeyboardInput>>, mut diagrams: Query<&mut Diagram>) {
    let (entity, focused) = (event.event_target(), event.original_event_target());
    let Ok(mut diagram) = diagrams.get_mut(entity) else {
        return;
    };
    // Keys typed into a control inside a node are its own.
    if event.input.state != ButtonState::Pressed
        || (focused != entity && focused != diagram.menu_anchor)
    {
        return;
    }
    let name = match event.input.logical_key {
        Key::Delete => "Delete",
        Key::Backspace => "Backspace",
        // An idle diagram leaves Escape to its surface.
        Key::Escape if diagram.tool.is_active() => "Escape",
        Key::Home => {
            event.propagate(false);
            diagram.drawing.refit();
            return;
        }
        _ => return,
    };
    event.propagate(false);
    diagram.input(InputEvent::Key {
        name,
        modifiers: Modifiers::default(),
    });
}

#[lunco_core::on_command(InspectRuntimeUiDiagrams)]
fn on_inspect_runtime_ui_diagrams(
    trigger: On<InspectRuntimeUiDiagrams>,
    diagrams: Query<(Entity, &Diagram, &ComputedNode, &UiGlobalTransform)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    labels: Query<&Text>,
) -> Result<Ack, String> {
    let wanted = &trigger.event().surface;
    let mut out = Vec::new();
    for (entity, diagram, computed, transform) in &diagrams {
        let Some(definition) = &diagram.definition else {
            continue;
        };
        let Some((_, surface)) = runtime_ui_surface_ancestor(entity, &roots, &parents)
            .and_then(|root| roots.get(root).ok())
        else {
            continue;
        };
        if !wanted.is_empty() && surface.layout_id != *wanted {
            continue;
        }
        let scale = computed.inverse_scale_factor();
        let corner = (transform.translation - computed.size() / 2.0) * scale;
        let place = |at: Pos| {
            let at = diagram.viewport.world_to_screen(at, diagram.screen());
            HookValue::Array(vec![
                HookValue::Float(f64::from(corner.x + at.x)),
                HookValue::Float(f64::from(corner.y + at.y)),
            ])
        };
        let nodes = diagram.scene.nodes().filter_map(|(id, node)| {
            let shown = diagram.nodes.get(id)?;
            let ports = node.ports.iter().map(|port| {
                (
                    port.id.as_str().to_owned(),
                    place(port.world_pos(node.rect)),
                )
            });
            let value = HookValue::map([
                ("center", place(node.rect.center())),
                ("x", HookValue::Float(f64::from(node.rect.min.x))),
                ("y", HookValue::Float(f64::from(node.rect.min.y))),
                ("ports", HookValue::map(ports)),
            ]);
            Some((shown.key.clone(), value))
        });
        let wires = diagram.scene.edges().filter_map(|(id, edge)| {
            let shown = diagram.wires.get(id)?;
            let (from, to) = diagram.scene.edge_endpoint_positions(edge)?;
            let points: Vec<Pos> = std::iter::once(from)
                .chain(edge.waypoints.iter().copied())
                .chain([to])
                .collect();
            let (a, b) =
                points
                    .windows(2)
                    .map(|pair| (pair[0], pair[1]))
                    .max_by(|(a, b), (c, d)| {
                        let length = |a: &Pos, b: &Pos| (a.x - b.x).abs() + (a.y - b.y).abs();
                        length(a, b).total_cmp(&length(c, d))
                    })?;
            let middle = Pos::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
            Some((shown.key.clone(), place(middle)))
        });
        let texts = diagram.drawing.labels().map(|(label, id, font_px, scale)| {
            HookValue::map([
                (
                    "node",
                    diagram
                        .nodes
                        .get(&id)
                        .map_or(HookValue::Unit, |node| HookValue::str(node.key.clone())),
                ),
                (
                    "text",
                    HookValue::str(labels.get(label).map_or("", |text| text.0.as_str())),
                ),
                ("font_px", HookValue::Float(f64::from(font_px))),
                ("scale", HookValue::Float(f64::from(scale))),
            ])
        });
        let [selected_nodes, selected_wires] = diagram.selected();
        out.push(HookValue::map([
            ("surface", HookValue::str(surface.layout_id.clone())),
            ("diagram", HookValue::str(definition.id.clone())),
            ("zoom", HookValue::Float(f64::from(diagram.viewport.zoom))),
            ("nodes", HookValue::map(nodes)),
            ("wires", HookValue::map(wires)),
            ("texts", HookValue::Array(texts.collect())),
            ("selected_nodes", keys(selected_nodes)),
            ("selected_wires", keys(selected_wires)),
        ]));
    }
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("diagrams", HookValue::Array(out))]),
    ))
}

lunco_core::register_commands!(on_inspect_runtime_ui_diagrams);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    draw::install(app);
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register("diagram", |mut entity| {
            entity.insert((
                Node::default(),
                HtmlStyle::default(),
                // Diagrams compile their tags the way inputs do.
                RuntimeUiHtmlInput,
                DiagramElement,
            ));
        });
    app.add_systems(
        Update,
        (
            attach_diagrams.after(resolve_runtime_ui_html_input_attributes),
            sync_diagrams,
            report_diagrams,
            draw::draw_diagrams,
            draw::copy_node_texts,
        )
            .chain()
            .before(bevy_hui::HuiSystems::Style),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(kinds: &str) -> RuntimeUiDiagramDefinition {
        serde_json::from_str(&format!(
            r#"{{"id":"loop","nodes":"parts","wires":"pipes","edit_action":"edit","kinds":{kinds}}}"#
        ))
        .unwrap()
    }

    const TANK: &str = r#"{"tank":{"width":100,"height":50,"ports":[{"id":"in","x":0,"y":25},{"id":"out","x":100,"y":25}]}}"#;

    fn diagram() -> Diagram {
        let mut world = World::new();
        let element = world.spawn_empty().id();
        let drawing = Drawing::spawn(&mut world.commands(), element);
        let mut diagram = Diagram::new(drawing, element);
        let definition = definition(TANK);
        let look = Look {
            icon: default(),
            template: None,
        };
        diagram.looks.insert("tank".into(), look);
        diagram.definition = Some(definition);
        diagram
    }

    fn row(fields: &[(&str, &str)]) -> Row {
        fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn rows() -> (Rows, Rows) {
        let tank = |x: &str| row(&[("kind", "tank"), ("x", x), ("y", "0")]);
        let pipe = row(&[("from", "a.out"), ("to", "b.in")]);
        (
            vec![("a".into(), tank("0")), ("b".into(), tank("300"))],
            vec![("p".into(), pipe)],
        )
    }

    #[test]
    fn an_edit_stays_until_the_rows_are_published_again() {
        let mut diagram = diagram();
        let (nodes, wires) = rows();
        diagram.newest = [1, 1];
        assert!(diagram.apply(&nodes, &wires).is_empty());
        let (a, b) = (diagram.node_id("a").unwrap(), diagram.node_id("b").unwrap());
        diagram.note_edits(vec![SceneEvent::NodeMoved {
            id: a,
            old_min: Pos::new(0.0, 0.0),
            new_min: Pos::new(40.0, 0.0),
        }]);
        diagram.scene.node_mut(a).unwrap().rect =
            WorldRect::from_min_size(Pos::new(40.0, 0.0), 100.0, 50.0);
        diagram.selection.set(SelectItem::Node(b));
        diagram.input(InputEvent::Key {
            name: "Delete",
            modifiers: Modifiers::default(),
        });
        assert_eq!(diagram.edits.len(), 2);

        // The wires alone are published: both node edits stay.
        diagram.newest = [1, 2];
        assert!(diagram.apply(&nodes, &wires).is_empty());
        assert_eq!(diagram.scene.node(a).unwrap().rect.min, Pos::new(40.0, 0.0));
        assert!(diagram.scene.node(b).is_none());

        // The owner refuses both by publishing the nodes as they were.
        diagram.newest = [2, 2];
        assert!(diagram.apply(&nodes, &wires).is_empty());
        assert_eq!(diagram.scene.node(a).unwrap().rect.min, Pos::new(0.0, 0.0));
        assert_eq!(
            (diagram.scene.node_count(), diagram.scene.edge_count()),
            (2, 1)
        );
    }

    #[test]
    fn rows_that_cannot_be_shown_are_named_and_the_rest_is_kept() {
        let mut diagram = diagram();
        let (mut nodes, mut wires) = rows();
        nodes.push(("c".into(), row(&[("kind", "pump"), ("x", "0"), ("y", "0")])));
        nodes.push((
            "d".into(),
            row(&[("kind", "tank"), ("x", "NaN"), ("y", "0")]),
        ));
        wires.push(("q".into(), row(&[("from", "a.drain"), ("to", "b.in")])));
        let problems = diagram.apply(&nodes, &wires);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[2].contains("`a.drain`"));
        assert_eq!(
            (diagram.scene.node_count(), diagram.scene.edge_count()),
            (2, 1)
        );
    }

    #[test]
    fn a_declaration_needs_its_sources_and_theme_colours() {
        let surface = |sources: &str, icon: &str| -> Result<(), String> {
            let surface = serde_json::from_str::<RuntimeUiSurfaceDefinition>(&format!(
                r#"{{"id":"s","namespace":"s","template":"s.html","stylesheet":"s.css","interactive":true,
                "bindings":{{}},"placement":{{"mode":"panel","slot":"center"}},"data_sources":[{sources}],
                "diagrams":[{{"id":"loop","nodes":"parts","wires":"pipes",
                "kinds":{{"tank":{{"width":10,"height":10,"icon":[{icon}]}}}}}}]}}"#
            ))
            .map_err(|error| error.to_string())?;
            validate_diagrams(&surface)
        };
        let both = r#"{"source":"parts","key":"key"},{"source":"pipes","key":"key"}"#;
        surface(both, r#"{"outline":{"box":[0,0,4,4]},"fill":"accent"}"#).unwrap();
        assert!(
            surface(r#"{"source":"parts","key":"key"}"#, "")
                .unwrap_err()
                .contains("`pipes`")
        );
        let red = surface(both, r#"{"outline":{"line":[[0,0],[4,4]]},"stroke":"red"}"#);
        assert!(red.unwrap_err().contains("`red`"));
    }
}
