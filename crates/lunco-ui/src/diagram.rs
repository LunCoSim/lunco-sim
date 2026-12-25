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
//! place and leaves the view and the selection alone. An engine panel publishes
//! them as properties of its namespace, and moves the view and the selection
//! through [`RuntimeUiDiagrams`].
//!
//! The rows belong to the Twin. An edit shows at once and emits `edit_action`
//! with `edit` = `move`, `resize`, `connect`, `bend` or `delete`; the Twin
//! publishes the source again to confirm or refuse it. `tag:ui_editing` limits the edits: `layout`
//! only moves nodes, and `none` only looks. `tag:ui_snap` gives the step
//! of a grid that nodes and bends are placed on, and `tag:ui_zoom_max` another
//! largest zoom than the manifest's. A row that cannot be shown raises a
//! `value-dropped` diagnostic and the rest of the diagram is drawn.
//!
//! The left button selects, drags nodes, draws a wire from a port and spans a
//! selection box; the middle or right button pans, the wheel zooms, a double
//! click emits `open_action` and a right click opens the context menu. What the
//! pointer rests on shows the hint its owner sets. With the keyboard focus,
//! Delete removes the selection, Escape ends the gesture and Home fits the
//! diagram to its node. The gestures are `lunco-canvas`'s. Classes for the stylesheet:
//! `diagram-node` with `diagram-node-<kind>`, `diagram-port-label`,
//! `diagram-picture-text`, `diagram-wire-label` with `active` and the wire's
//! colour as `--ui-color`, and `menu-popup` with the menu items' classes. Text in
//! a node is drawn above every node and wire. Give the element a size and
//! `overflow: clip`.

use super::chart::{COLOR_NAMES, theme_color};
use super::diagram_draw::{
    self as draw, DiagramOutline, DiagramPicture, DiagramShape, DiagramStroke, Drawing,
};
use super::diagram_html::{self as html, NodeHtml, body_place};
use super::diagram_owner::{
    RuntimeUiDiagramRequest, RuntimeUiDiagramView, RuntimeUiDiagrams, RuntimeUiPictureImage,
    RuntimeUiPictureText, RuntimeUiPictures,
};
use super::diagram_text::{self as writing, DrawnText};
use super::menu::{RuntimeUiHtmlMenu, drive_menu};
use super::tooltip::RuntimeUiTooltip;
use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::tab_navigation::{NavAction, TabIndex};
use bevy::input_focus::{FocusCause, FocusedInput, InputFocus};
use bevy::ui::UiGlobalTransform;
use bevy_ui_widgets::{MenuAction, MenuEvent};
use lunco_canvas::{
    CanvasOps, DefaultTool, Edge, EdgeId, InputEvent, Modifiers, MouseButton, Node as CanvasNode,
    NodeId, Port, PortDir, PortId, PortRef, Pos, Rect as WorldRect, Scene, SceneEvent, SelectItem,
    Selection, SnapSettings, Tool, ToolOutcome, Viewport, ViewportConfig, port_edge_dir,
    route_feedback_over_nodes, route_orthogonal, scene::empty_node_data,
};
use std::sync::Arc;

const ZOOM_PER_LINE: f32 = 1.15;
const PIXELS_PER_LINE: f32 = 40.0;
const PORT_RADIUS: f32 = 4.0;
/// From a port to its label, in diagram units.
pub(super) const PORT_LABEL_GAP: f32 = 9.0;
/// Below this zoom nothing in a node with a plain box can be read.
pub(super) const DETAIL_ZOOM: f32 = 0.28;
/// Reach of a right click around a port, in diagram units, and a wire, in
/// logical pixels.
const PORT_REACH: f32 = 6.0;
const WIRE_REACH_PX: f32 = 4.0;
/// A right press that moves further than this pans and opens no menu.
const CLICK_TRAVEL_PX: f32 = 4.0;
/// Side of the square around the pointer that a hint is shown next to.
const HINT_REACH: f32 = 16.0;
/// Frames a menu waits for the layout to place its anchor.
const MENU_DELAY: u8 = 2;

#[derive(Component)]
struct DiagramElement;

/// A kind of node with its colours and assets resolved.
pub(super) struct Look {
    icon: Arc<DiagramPicture>,
    pub(super) template: Option<Handle<HtmlTemplate>>,
}

/// The words of a port: what it gives, and what it takes.
type PortWords = [Vec<String>; 2];

/// The images of a node's picture and their elements.
#[derive(Default)]
pub(super) struct ShownImages {
    pub(super) wanted: Vec<RuntimeUiPictureImage>,
    pub(super) stale: bool,
    pub(super) elements: Vec<Entity>,
}

impl ShownImages {
    pub(super) fn clear(&mut self, commands: &mut Commands) {
        for element in self.elements.drain(..) {
            commands.entity(element).try_despawn();
        }
        self.stale = true;
    }
}

pub(super) struct ShownNode {
    key: String,
    pub(super) kind: String,
    icon: Arc<DiagramPicture>,
    /// The name of its picture, and the marks of its ports over it.
    pictured: Option<String>,
    marks: DiagramPicture,
    /// The texts of its picture, from the node's corner.
    pub(super) icon_texts: Vec<RuntimeUiPictureText>,
    /// What its picture covers; it may be more than the node.
    icon_reach: Rect,
    pub(super) images: ShownImages,
    pub(super) html: NodeHtml,
    /// The boxes of its HTML with the icon over them, once put together.
    picture: Option<Arc<DiagramPicture>>,
    /// Where it was last drawn, and whether that is on screen or close to it.
    pub(super) corner: Vec2,
    pub(super) near: bool,
    pub(super) fields: Row,
    /// The node's own port rows.
    pub(super) ports: Vec<Row>,
    /// The texts of its ports and its picture.
    pub(super) names: Vec<DrawnText>,
    pub(super) names_due: bool,
    /// Whether the node has its HTML and icon, not only its plain box.
    pub(super) built: bool,
    /// The box that stands for the node while it cannot be read.
    pub(super) plain: Option<Arc<DiagramPicture>>,
    words: HashMap<PortId, PortWords>,
    pub(super) behind: bool,
}

impl ShownNode {
    /// The part of the diagram that the node at `rect` covers.
    pub(super) fn around(&self, rect: WorldRect) -> WorldRect {
        let around = self.html.around(rect);
        let reach = self.icon_reach;
        WorldRect::from_min_max(
            Pos::new(
                around.min.x.min(rect.min.x + reach.min.x),
                around.min.y.min(rect.min.y + reach.min.y),
            ),
            Pos::new(
                around.max.x.max(rect.min.x + reach.max.x),
                around.max.y.max(rect.min.y + reach.max.y),
            ),
        )
    }

    /// Put its icon together from the look of its kind, its picture and the
    /// marks of its ports. Returns whether its texts differ.
    fn dress(
        &mut self,
        look: &Look,
        place: Option<[f64; 4]>,
        pictures: &RuntimeUiPictures,
    ) -> bool {
        let picture = self.pictured.as_ref().and_then(|name| match place {
            Some(place) => pictures.fitted(name, place),
            None => pictures.natural(name),
        });
        let picture = picture.unwrap_or_default();
        self.icon_reach = picture.area();
        let icon = if self.marks.is_empty() && picture.shapes.is_empty() {
            look.icon.clone()
        } else {
            let mut icon = (*look.icon).clone();
            icon.extend(picture.shapes);
            icon.extend(self.marks.iter().cloned());
            Arc::new(icon)
        };
        // The same picture is not made again.
        if *self.icon != *icon {
            self.icon = icon;
            self.redraw();
        }
        if self.images.wanted != picture.images {
            self.images.wanted = picture.images;
            self.images.stale = true;
        }
        let differ = self.icon_texts != picture.texts;
        if differ {
            self.icon_texts = picture.texts;
            self.names_due = true;
        }
        differ
    }

    /// Its HTML or icon looks different.
    pub(super) fn redraw(&mut self) {
        self.picture = None;
    }

    pub(super) fn picture(&mut self) -> &Arc<DiagramPicture> {
        self.picture.get_or_insert_with(|| {
            if self.html.boxes.is_empty() {
                return self.icon.clone();
            }
            let shapes = self.html.boxes.iter().chain(self.icon.iter());
            Arc::new(shapes.cloned().collect())
        })
    }

    fn texts(&self) -> impl Iterator<Item = &DrawnText> {
        self.html.texts.iter().chain(&self.names)
    }
}

pub(super) struct ShownWire {
    pub(super) key: String,
    directions: [PortDir; 2],
    pub(super) color: Color,
    pub(super) arrow: bool,
    /// Laid straight between its ports, even when it runs back.
    direct: bool,
    /// Relative to the usual width.
    pub(super) width: f32,
    pub(super) smooth: bool,
    /// Where it bends, if its row or the user says so.
    points: Vec<Pos>,
    /// Its ends when it was laid.
    laid: Option<[Pos; 2]>,
    label: String,
}

/// A dashed line between two nodes.
pub(super) struct ShownLink {
    pub(super) key: String,
    pub(super) ends: [NodeId; 2],
    pub(super) color: Color,
    pub(super) arrow: bool,
    label: String,
}

/// What the user may change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Editing {
    None,
    Layout,
    #[default]
    All,
}

pub(super) type Row = BTreeMap<String, String>;

/// Rows of one source by key.
type Rows = Vec<(String, Row)>;

/// The rows that decide what is laid out.
#[derive(Default)]
struct Graph {
    nodes: Rows,
    wires: Rows,
    /// Ports by their node's key.
    ports: HashMap<String, Vec<Row>>,
}

#[derive(Component)]
pub(super) struct Diagram {
    pub(super) scene: Scene,
    pub(super) viewport: Viewport,
    pub(super) selection: Selection,
    pub(super) tool: DefaultTool,
    pub(super) nodes: HashMap<NodeId, ShownNode>,
    pub(super) wires: HashMap<EdgeId, ShownWire>,
    pub(super) links: Vec<ShownLink>,
    /// Published texts of wires and links, and whether they are active.
    texts: HashMap<String, (String, bool)>,
    /// The wires that something moves along, and whether from their start.
    pub(super) flows: HashMap<String, bool>,
    /// The user can bend wires.
    pub(super) bends: bool,
    /// The nodes that cannot be selected.
    inert: HashSet<NodeId>,
    /// The grid that nodes and bends are placed on.
    snap: Option<SnapSettings>,
    /// Nodes that move others along.
    carriers: Vec<(NodeId, Vec<NodeId>)>,
    pub(super) drawing: Drawing,
    pub(super) definition: Option<RuntimeUiDiagramDefinition>,
    /// The id of the surface it is on.
    pub(super) surface: String,
    editing: Editing,
    pub(super) looks: HashMap<String, Look>,
    /// Publications of the node, wire, port and label sources: newest, and shown.
    newest: [u64; 4],
    shown: Option<[u64; 4]>,
    /// The revision of the pictures it shows.
    pictures_shown: u64,
    /// Edited rows by source and key, with the publication they were edited
    /// after. Only a later one replaces the edit.
    held: HashMap<(Source, String), u64>,
    /// Own tags of the element, which every action carries.
    passed: Vec<(String, String)>,
    /// Edits to report.
    edits: Vec<HookValue>,
    /// Key of the node to open.
    opened: Option<String>,
    /// What was last reported as selected.
    reported: Selected,
    menu_anchor: Entity,
    menu_delay: u8,
    right_travel: f32,
    /// The key of the node or wire under the pointer, where the pointer came to
    /// it, and whether its owner was told.
    hovered: Option<(String, Pos)>,
    hover_told: bool,
    /// Stands for what is hovered; the hint is shown next to it.
    hint_anchor: Entity,
}

/// Sorted keys of the selected nodes and wires, and `<node key>.<port id>` of
/// the port in focus.
#[derive(Clone, Debug, Default, PartialEq)]
struct Selected {
    nodes: Vec<String>,
    wires: Vec<String>,
    port: Option<String>,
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
        let optional = [&diagram.ports, &diagram.labels].into_iter().flatten();
        for name in [&diagram.nodes, &diagram.wires]
            .into_iter()
            .chain(optional)
            .chain(menus)
        {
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
        let actions = [
            &diagram.edit_action,
            &diagram.select_action,
            &diagram.open_action,
        ];
        for action in actions
            .into_iter()
            .flatten()
            .chain(menu.map(|menu| &menu.action))
        {
            if action.trim().is_empty() {
                return Err(format!("{at}: an action must not be empty"));
            }
        }
        if diagram.bends && diagram.feedback_over_nodes {
            return Err(format!("{at}: `bends` excludes `feedback_over_nodes`"));
        }
        if ![diagram.wire_stub, diagram.zoom_max]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0)
        {
            return Err(format!("{at}: wire_stub and zoom_max must be positive"));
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
            if let Some([x, y, width, height]) = kind.picture
                && !([x, y, width, height].iter().all(|value| value.is_finite())
                    && width > 0.0
                    && height > 0.0)
            {
                return Err(format!("{at}: picture needs a place and a positive size"));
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

/// A theme colour by its name, or `#rrggbb`.
fn named_color(theme: &lunco_theme::Theme, name: &str) -> Option<Color> {
    if COLOR_NAMES.contains(&name) {
        return Some(bevy_color(theme_color(theme, name)));
    }
    name.starts_with('#')
        .then(|| Srgba::hex(name).ok())?
        .map(Color::from)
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
            dash: None,
            speed: 0.0,
        }
    });
    let ports = kind
        .ports
        .iter()
        .map(|port| port_shape(point(port.x, port.y), "dot", None, theme));
    shapes.chain(ports.flatten()).collect()
}

/// The mark of a port. `None` for the shape `none`.
fn port_shape(
    at: Vec2,
    shape: &str,
    named: Option<Color>,
    theme: &lunco_theme::Theme,
) -> Option<DiagramShape> {
    let empty = bevy_color(theme.tokens.surface_raised);
    let border = bevy_color(theme.tokens.text_subdued);
    let (outline, points, fill, stroke) = match shape {
        "none" => return None,
        "diamond" => (
            DiagramOutline::Polygon,
            [Vec2::NEG_Y, Vec2::X, Vec2::Y, Vec2::NEG_X]
                .map(|side| at + side * PORT_RADIUS)
                .to_vec(),
            empty,
            named.unwrap_or(border),
        ),
        _ => (
            DiagramOutline::Ellipse,
            vec![at, Vec2::splat(PORT_RADIUS), Vec2::X],
            named.unwrap_or(empty),
            match named {
                Some(_) => bevy_color(theme.tokens.port_outline),
                None => border,
            },
        ),
    };
    Some(DiagramShape {
        outline,
        points,
        fill,
        stroke,
        width: DiagramStroke::World(1.5),
        dash: None,
        speed: 0.0,
    })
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
        let hint_anchor = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    width: px(HINT_REACH),
                    height: px(HINT_REACH),
                    ..default()
                },
                Tags::default(),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        let mut node = accesskit::Node::new(accesskit::Role::GraphicsDocument);
        if let Some(label) = tags.tags().get("aria_label") {
            node.set_label(label.clone());
        }
        let drawing = Drawing::spawn(&mut commands, entity);
        commands
            .entity(entity)
            .insert((
                Diagram::new(drawing, menu_anchor, hint_anchor),
                Pickable::default(),
                AccessibilityNode(node),
                TabIndex(0),
            ))
            .observe(press)
            .observe(move_pointer)
            .observe(leave)
            .observe(release)
            .observe(click)
            .observe(begin_drag)
            .observe(drag)
            .observe(end_drag)
            .observe(wheel)
            .observe(key);
    }
}

pub(super) fn number(row: &Row, field: &str) -> Option<f32> {
    let value: f64 = row.get(field)?.trim().parse().ok()?;
    value.is_finite().then_some(value as f32)
}

pub(super) fn text<'a>(row: &'a Row, field: &str) -> &'a str {
    row.get(field).map(String::as_str).unwrap_or_default()
}

/// Every wire the user draws is reported; its owner takes or refuses it.
fn report_every_wire(_: &Scene, _: &PortRef, _: &PortRef) -> Result<(), String> {
    Ok(())
}

fn tool(bends: bool) -> DefaultTool {
    let tool = DefaultTool::with_validator(report_every_wire);
    if bends {
        tool
    } else {
        tool.without_waypoint_editing()
    }
}

/// The places in `x,y x,y`, or `None` when it is something else.
fn points(list: &str) -> Option<Vec<Pos>> {
    let point = |pair: &str| {
        let (x, y) = pair.split_once(',')?;
        let (x, y) = (x.parse::<f64>().ok()?, y.parse::<f64>().ok()?);
        let at = Pos::new(x as f32, y as f32);
        (at.x.is_finite() && at.y.is_finite()).then_some(at)
    };
    list.split_whitespace().map(point).collect()
}

/// The bends of a wire whose ends moved. The piece at each end keeps its
/// direction.
fn follow(points: &mut [Pos], before: [Pos; 2], now: [Pos; 2]) {
    let last = points.len().wrapping_sub(1);
    let mut end = |index: usize, before: Pos, now: Pos| {
        if let Some(bend) = points.get_mut(index) {
            if bend.x == before.x {
                bend.x = now.x;
            } else if bend.y == before.y {
                bend.y = now.y;
            }
        }
    };
    end(0, before[0], now[0]);
    end(last, before[1], now[1]);
}

fn keys(list: impl IntoIterator<Item = String>) -> HookValue {
    HookValue::Array(list.into_iter().map(HookValue::str).collect())
}

impl Diagram {
    fn new(drawing: Drawing, menu_anchor: Entity, hint_anchor: Entity) -> Self {
        Self {
            scene: Scene::new(),
            viewport: Viewport {
                config: ViewportConfig {
                    zoom_min: 0.001,
                    zoom_max: 20.0,
                    ..default()
                },
                ..default()
            },
            selection: Selection::default(),
            tool: tool(false),
            nodes: default(),
            wires: default(),
            links: default(),
            texts: default(),
            flows: default(),
            bends: false,
            inert: default(),
            snap: None,
            carriers: default(),
            drawing,
            definition: None,
            surface: String::new(),
            editing: default(),
            looks: default(),
            newest: [0; 4],
            shown: None,
            pictures_shown: 0,
            held: default(),
            edits: default(),
            opened: None,
            passed: Vec::new(),
            reported: default(),
            menu_anchor,
            menu_delay: 0,
            right_travel: 0.0,
            hovered: None,
            hover_told: true,
            hint_anchor,
        }
    }

    /// What of the diagram is on screen.
    pub(super) fn view_rect(&self) -> WorldRect {
        let screen = self.screen();
        WorldRect::from_min_max(
            self.viewport.screen_to_world(screen.min, screen),
            self.viewport.screen_to_world(screen.max, screen),
        )
    }

    pub(super) fn screen(&self) -> WorldRect {
        let size = self.drawing.size;
        WorldRect::from_min_size(Pos::new(0.0, 0.0), size.x, size.y)
    }

    /// What the nodes cover, or the pictures when these are all there is.
    pub(super) fn bounds(&self) -> Option<WorldRect> {
        let rects = |inert: bool| {
            let nodes = self.scene.nodes();
            let nodes = nodes.filter(move |(id, _)| self.inert.contains(*id) == inert);
            let rects = nodes.filter_map(move |(id, node)| match inert {
                true => Some(self.nodes.get(id)?.around(node.rect)),
                false => Some(node.rect),
            });
            rects.reduce(WorldRect::union)
        };
        rects(false).or_else(|| rects(true))
    }

    /// The key of the node or wire at a point of the screen.
    fn hit(&self, screen: Pos) -> Option<String> {
        let world = self.viewport.screen_to_world(screen, self.screen());
        if let Some((id, _)) = self.scene.hit_node(world, PORT_REACH) {
            return Some(self.nodes.get(&id)?.key.clone());
        }
        let reach = WIRE_REACH_PX / self.viewport.zoom;
        let wire = self.scene.hit_edge(world, reach)?;
        Some(self.wires.get(&wire)?.key.clone())
    }

    fn hover(&mut self, hovered: Option<(String, Pos)>) {
        let key = |hovered: &Option<(String, Pos)>| hovered.as_ref().map(|(key, _)| key.clone());
        if key(&self.hovered) != key(&hovered) {
            self.hovered = hovered;
            self.hover_told = false;
        }
    }

    /// Show another part. The pointer then rests on something else.
    fn look_at(&mut self, center: Pos, zoom: f32) {
        let viewport = &self.viewport;
        if (viewport.target_center, viewport.target_zoom) != (center, zoom) {
            self.hover(None);
        }
        self.viewport.snap_to(center, zoom);
    }

    fn node_id(&self, key: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .find_map(|(id, node)| (node.key == key).then_some(*id))
    }

    /// Bring nodes and wires in line with the published rows. Returns what
    /// could not be shown.
    fn apply(
        &mut self,
        graph: &Graph,
        pictures: &RuntimeUiPictures,
        theme: &lunco_theme::Theme,
    ) -> Vec<String> {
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
        // Where a wire may end, by `<node key>.<port id>`.
        let mut ends: HashMap<String, (PortRef, PortDir)> = HashMap::default();
        for (key, row) in &graph.nodes {
            let kind = text(row, "kind");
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
            let here = known.and_then(|id| self.scene.node(id));
            // Moved or sized here, or else deleted, and not yet confirmed or refused.
            let kept = here.filter(|_| held).map(|node| node.rect);
            if held && kept.is_none() {
                continue;
            }
            let at = kept.map_or(Pos::new(x, y), |rect| rect.min);
            let own = |field: &str, usual: f64| {
                number(row, field)
                    .filter(|size| *size > 0.0)
                    .unwrap_or(usual as f32)
            };
            // An inert node takes no room, so nothing there is the user's to hit.
            let size = if shape.inert {
                [0.0; 2]
            } else if let Some(rect) = kept {
                [rect.width(), rect.height()]
            } else {
                [own("width", shape.width), own("height", shape.height)]
            };
            let mut ports: Vec<Port> = shape
                .ports
                .iter()
                .map(|port| Port {
                    id: PortId::new(port.id.as_str()),
                    local_offset: Pos::new(port.x as f32, port.y as f32),
                    kind: default(),
                })
                .collect();
            let mut marks = Vec::new();
            let mut words = HashMap::default();
            let rows = graph.ports.get(key).map(Vec::as_slice).unwrap_or_default();
            for port in rows {
                let id = text(port, "port");
                let (Some(x), Some(y)) = (number(port, "x"), number(port, "y")) else {
                    problems.push(format!("port `{key}.{id}` needs the numbers `x` and `y`"));
                    continue;
                };
                if id.is_empty() || ports.iter().any(|port| port.id.as_str() == id) {
                    problems.push(format!("node `{key}` needs a unique port, not `{id}`"));
                    continue;
                }
                let color = port.get("color").map(String::as_str);
                let color = color.and_then(|name| named_color(theme, name));
                marks.extend(port_shape(vec2(x, y), text(port, "shape"), color, theme));
                let list = |field| text(port, field).split_whitespace().map(str::to_owned);
                let [gives, takes] = ["gives", "takes"].map(|field| list(field).collect());
                words.insert(PortId::new(id), [gives, takes]);
                ports.push(Port {
                    id: PortId::new(id),
                    local_offset: Pos::new(x, y),
                    kind: default(),
                });
            }
            let id = known.unwrap_or_else(|| self.scene.alloc_node_id());
            ids.insert(key.clone(), id);
            stay.insert(id);
            if shape.inert {
                self.inert.insert(id);
            } else {
                self.inert.remove(&id);
            }
            for port in &ports {
                let direction = port_edge_dir(
                    port.local_offset.x / (size[0] * 0.5) - 1.0,
                    port.local_offset.y / (size[1] * 0.5) - 1.0,
                );
                let end = PortRef {
                    node: id,
                    port: port.id.clone(),
                };
                ends.insert(format!("{key}.{}", port.id.as_str()), (end, direction));
            }
            self.scene.insert_node(CanvasNode {
                id,
                rect: WorldRect::from_min_size(at, size[0], size[1]),
                kind: kind.into(),
                data: empty_node_data(),
                ports,
                label: String::new(),
                origin: Some(key.clone()),
                resizable: shape.resizable && self.editing == Editing::All,
                visual_rect: None,
            });
            let shown = self.nodes.entry(id).or_insert_with(|| ShownNode {
                key: key.clone(),
                kind: String::new(),
                icon: default(),
                pictured: None,
                marks: default(),
                icon_texts: default(),
                icon_reach: default(),
                images: default(),
                html: default(),
                picture: None,
                corner: Vec2::NAN,
                near: false,
                fields: default(),
                ports: default(),
                names: default(),
                names_due: true,
                built: false,
                plain: None,
                words: default(),
                behind: false,
            });
            shown.pictured = row.get("picture").cloned();
            shown.marks = marks;
            self.drawing.texts.names_due |= shown.dress(look, shape.picture, pictures);
            shown.kind = kind.to_owned();
            shown.words = words;
            shown.behind = shape.behind;
            let far = shape.far.as_ref().and_then(|field| row.get(field));
            let plain = far
                .and_then(|color| Srgba::hex(color).ok())
                .map(|color| draw::plain_box(Vec2::from(size), color.into()));
            if shown.plain.as_deref() != plain.as_ref() {
                shown.plain = plain.map(Arc::new);
            }
        }
        for key in graph.ports.keys().filter(|key| !ids.contains_key(*key)) {
            if !self.held.contains_key(&(Source::Nodes, key.clone())) {
                problems.push(format!("ports of the unknown node `{key}`"));
            }
        }
        let gone: Vec<NodeId> = self
            .scene
            .nodes()
            .map(|(id, _)| *id)
            .filter(|id| !stay.contains(id))
            .collect();
        for id in gone {
            self.scene.remove_node(id);
            self.inert.remove(&id);
        }
        let mut carried: HashMap<NodeId, Vec<NodeId>> = HashMap::default();
        for (key, row) in &graph.nodes {
            if let (Some(carrier), Some(id)) = (ids.get(text(row, "carried_by")), ids.get(key)) {
                carried.entry(*carrier).or_default().push(*id);
            }
        }
        self.carriers = carried.into_iter().collect();

        let mut wire_ids: HashMap<String, EdgeId> = self
            .wires
            .iter()
            .map(|(id, wire)| (wire.key.clone(), *id))
            .collect();
        let mut stay = HashSet::new();
        self.links.clear();
        for (key, row) in &graph.wires {
            if self.held.contains_key(&(Source::Wires, key.clone())) {
                // Bent here, or else deleted, and not yet confirmed or refused.
                let bent = wire_ids.get(key);
                stay.extend(bent.filter(|id| self.scene.edge(**id).is_some()));
                continue;
            }
            let color = match text(row, "color") {
                "" => "muted",
                name => name,
            };
            let color = named_color(theme, color).unwrap_or_else(|| {
                problems.push(format!("wire `{key}` has the unknown colour `{color}`"));
                bevy_color(theme_color(theme, "muted"))
            });
            let bends = points(text(row, "points")).unwrap_or_else(|| {
                problems.push(format!("wire `{key}` needs `points` as `x,y x,y`"));
                Vec::new()
            });
            let arrow = text(row, "arrow") == "true";
            let label = text(row, "label").to_owned();
            let [from, to] = ["from", "to"].map(|field| text(row, field));
            if let (Some(from), Some(to)) = (ids.get(from), ids.get(to)) {
                self.links.push(ShownLink {
                    key: key.clone(),
                    ends: [*from, *to],
                    color,
                    arrow,
                    label,
                });
                continue;
            }
            let ((from, out), (to, into)) = match (ends.get(from), ends.get(to)) {
                (Some(from), Some(to)) => (from.clone(), to.clone()),
                (from_end, _) => {
                    let end = if from_end.is_none() { from } else { to };
                    // A node deleted here takes its wires along.
                    let deleted = self.held.keys().any(|(source, node)| {
                        *source == Source::Nodes
                            && end
                                .strip_prefix(node.as_str())
                                .is_some_and(|port| port.starts_with('.'))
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
                    color,
                    arrow,
                    direct: text(row, "route") == "direct",
                    width: number(row, "width").filter(|w| *w > 0.0).unwrap_or(1.0),
                    smooth: text(row, "smooth") == "true",
                    points: bends,
                    laid: None,
                    label,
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
        let scene = &self.scene;
        self.wires.retain(|id, _| scene.edge(*id).is_some());
        self.route();
        self.prune();
        self.pictures_shown = pictures.revision();
        problems
    }

    /// Draw anew the nodes whose picture is another one.
    fn repicture(&mut self, pictures: &RuntimeUiPictures) {
        let seen = std::mem::replace(&mut self.pictures_shown, pictures.revision());
        let Some(definition) = &self.definition else {
            return;
        };
        for node in self.nodes.values_mut() {
            let changed = |name| pictures.changed_since(name, seen);
            if !node.pictured.as_deref().is_some_and(changed) {
                continue;
            }
            let look = self.looks.get(&node.kind);
            let kind = definition.kinds.get(&node.kind);
            if let (Some(look), Some(kind)) = (look, kind) {
                self.drawing.texts.names_due |= node.dress(look, kind.picture, pictures);
                self.drawing.stale = true;
            }
        }
    }

    /// Lay the wires along the axes between their ports, or where they bend. One
    /// whose ends stay is left as it is: the user may be bending it.
    fn route(&mut self) {
        let over = self
            .definition
            .as_ref()
            .is_some_and(|definition| definition.feedback_over_nodes);
        let stub = self.definition.as_ref();
        let stub = stub.map_or(0.0, |definition| definition.wire_stub as f32);
        let wires = &self.wires;
        let mut routes = if over {
            route_feedback_over_nodes(&self.scene, |id| {
                let wire = wires.get(&id).filter(|wire| !wire.direct)?;
                Some(wire.arrow)
            })
        } else {
            Vec::new()
        };
        for (id, edge) in self.scene.edges() {
            let Some(wire) = self.wires.get_mut(id) else {
                continue;
            };
            let Some((from, to)) = self.scene.edge_endpoint_positions(edge) else {
                continue;
            };
            let before = wire.laid.replace([from, to]);
            if over && !wire.direct || before == wire.laid {
                continue;
            }
            if !wire.points.is_empty() {
                if let Some(before) = before {
                    follow(&mut wire.points, before, [from, to]);
                }
                routes.push((*id, wire.points.clone()));
                continue;
            }
            let [out, into] = wire.directions;
            let points = route_orthogonal(from, out, to, into, stub);
            let inner = points.len().saturating_sub(1).max(1);
            routes.push((*id, points.get(1..inner).unwrap_or_default().to_vec()));
        }
        for (id, points) in routes {
            if let Some(edge) = self.scene.edge_mut(id) {
                edge.waypoints = points;
            }
        }
    }

    /// The text of a wire or link, and whether it is active.
    fn label<'a>(&'a self, key: &str, own: &'a str) -> Option<(&'a str, bool)> {
        self.texts
            .get(key)
            .map(|(text, active)| (text.as_str(), *active))
            .or(Some((own, false)))
            .filter(|(text, _)| !text.is_empty())
    }

    /// Every text on a wire or link: its key, place, colour, words and whether it
    /// is active.
    pub(super) fn wire_labels(&self) -> Vec<(String, Pos, Color, String, bool)> {
        let wires = self.scene.edges().filter_map(|(id, edge)| {
            let wire = self.wires.get(id)?;
            let (text, active) = self.label(&wire.key, &wire.label)?;
            let at = draw::middle(&draw::edge_points(&self.scene, edge)?)?;
            Some((wire.key.clone(), at, wire.color, text.to_owned(), active))
        });
        let links = self.links.iter().filter_map(|link| {
            let (text, active) = self.label(&link.key, &link.label)?;
            let at = draw::middle(&draw::link_points(&self.scene, link)?)?;
            Some((link.key.clone(), at, link.color, text.to_owned(), active))
        });
        wires.chain(links).collect()
    }

    /// The ports a wire from `origin` may end at, going by their words.
    pub(super) fn matching_ports(&self, origin: &PortRef) -> Vec<Pos> {
        let words = |port: &PortRef| self.nodes.get(&port.node)?.words.get(&port.port);
        let Some(own) = words(origin) else {
            return Vec::new();
        };
        let share = |gives: &[String], takes: &[String]| gives.iter().any(|w| takes.contains(w));
        let mut out = Vec::new();
        for (id, node) in self.scene.nodes() {
            for port in &node.ports {
                let end = PortRef {
                    node: *id,
                    port: port.id.clone(),
                };
                if end != *origin
                    && let Some(other) = words(&end)
                    && (share(&own[0], &other[1]) || share(&other[0], &own[1]))
                {
                    out.push(port.world_pos(node.rect));
                }
            }
        }
        out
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
        let corner = |scene: &Scene, id: NodeId| scene.node(id).map(|node| node.rect.min);
        let before: Vec<Option<Pos>> = self
            .carriers
            .iter()
            .map(|(id, _)| corner(&self.scene, *id))
            .collect();
        let mut events = Vec::new();
        let outcome = self.tool.handle(
            &event,
            &mut CanvasOps {
                scene: &mut self.scene,
                selection: &mut self.selection,
                viewport: &mut self.viewport,
                events: &mut events,
                read_only: self.editing != Editing::All,
                movable_layout: self.editing == Editing::Layout,
                snap: self.snap,
                show_edges: true,
            },
        );
        for ((id, members), before) in self.carriers.iter().zip(before) {
            let (Some(before), Some(after)) = (before, corner(&self.scene, *id)) else {
                continue;
            };
            let moved = [after.x - before.x, after.y - before.y];
            for member in members.iter().filter(|_| moved != [0.0; 2]) {
                // The tool itself moves what is selected.
                if !self.selection.contains(SelectItem::Node(*member))
                    && let Some(node) = self.scene.node_mut(*member)
                {
                    let at = Pos::new(node.rect.min.x + moved[0], node.rect.min.y + moved[1]);
                    node.rect = WorldRect::from_min_size(at, node.rect.width(), node.rect.height());
                }
            }
        }
        let inert = self.selection.nodes().into_iter();
        for id in inert.filter(|id| self.inert.contains(id)) {
            self.selection.remove(SelectItem::Node(id));
        }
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
                SceneEvent::NodeResized { id, new_rect, .. } => {
                    if let Some(node) = self.nodes.get(&id) {
                        self.held
                            .insert((Source::Nodes, node.key.clone()), self.newest[0]);
                        let float = |value: f32| HookValue::Float(f64::from(value));
                        self.edits.push(HookValue::map([
                            ("edit", HookValue::str("resize")),
                            ("node", HookValue::str(node.key.clone())),
                            ("x", float(new_rect.min.x)),
                            ("y", float(new_rect.min.y)),
                            ("width", float(new_rect.width())),
                            ("height", float(new_rect.height())),
                        ]));
                    }
                }
                SceneEvent::EdgeWaypointsChanged { id, points } => {
                    if let Some(wire) = self.wires.get_mut(&id) {
                        self.held
                            .insert((Source::Wires, wire.key.clone()), self.newest[1]);
                        self.edits.push(HookValue::map([
                            ("edit", HookValue::str("bend")),
                            ("wire", HookValue::str(wire.key.clone())),
                            ("points", places(&points)),
                        ]));
                        wire.points = points;
                    }
                }
                SceneEvent::EdgeCreated { from, to, points } => {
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
                            ("points", places(&points)),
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
                SceneEvent::NodeDoubleClicked { id } => {
                    self.opened = self.nodes.get(&id).map(|node| node.key.clone());
                }
                SceneEvent::PortActivated { port } => self.selection.set_port(port),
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

    fn selected(&self) -> Selected {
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
        let port = self.selection.port().and_then(|port| {
            let node = self.nodes.get(&port.node)?;
            Some(format!("{}.{}", node.key, port.port.as_str()))
        });
        Selected { nodes, wires, port }
    }

    fn view(&self, corner: Vec2) -> RuntimeUiDiagramView {
        let center = self.viewport.center;
        let size = self.drawing.size;
        RuntimeUiDiagramView {
            center: [center.x, center.y].map(f64::from),
            zoom: f64::from(self.viewport.zoom),
            corner: [corner.x, corner.y].map(f64::from),
            size: [size.x, size.y].map(f64::from),
        }
    }

    /// Do what the diagram's owner asked for. The selection it sets is not
    /// reported back.
    fn serve(&mut self, request: RuntimeUiDiagramRequest) {
        let screen = self.screen();
        match request {
            RuntimeUiDiagramRequest::Fit { margin } => {
                if let Some(bounds) = self.bounds() {
                    let (center, zoom) = self.viewport.fit_values(bounds, screen, margin as f32);
                    self.look_at(center, zoom);
                }
            }
            RuntimeUiDiagramRequest::Show { node, margin } => {
                if let Some(node) = self.node_id(&node).and_then(|id| self.scene.node(id)) {
                    let fitted = self.viewport.fit_values(node.rect, screen, margin as f32);
                    self.look_at(node.rect.center(), fitted.1.min(1.0));
                }
            }
            RuntimeUiDiagramRequest::View {
                center: [x, y],
                zoom,
            } => {
                let center = Pos::new(x as f32, y as f32);
                self.look_at(center, zoom as f32);
            }
            RuntimeUiDiagramRequest::Select { nodes, wires, port } => {
                self.selection.clear();
                for (id, _) in self.nodes.iter().filter(|(_, n)| nodes.contains(&n.key)) {
                    self.selection.add(SelectItem::Node(*id));
                }
                for (id, _) in self.wires.iter().filter(|(_, w)| wires.contains(&w.key)) {
                    self.selection.add(SelectItem::Edge(*id));
                }
                let focused = port.and_then(|wanted| {
                    self.nodes.iter().find_map(|(id, node)| {
                        let port = wanted.strip_prefix(node.key.as_str())?.strip_prefix('.')?;
                        let ports = &self.scene.node(*id)?.ports;
                        let port = ports.iter().find(|shown| shown.id.as_str() == port)?;
                        Some(PortRef {
                            node: *id,
                            port: port.id.clone(),
                        })
                    })
                });
                if let Some(port) = focused {
                    self.selection.set_port(port);
                }
                self.reported = self.selected();
            }
        }
        self.drawing.stale = true;
    }
}

fn places(points: &[Pos]) -> HookValue {
    let place = |at: &Pos| {
        HookValue::map([
            ("x", HookValue::Float(f64::from(at.x))),
            ("y", HookValue::Float(f64::from(at.y))),
        ])
    };
    HookValue::Array(points.iter().map(place).collect())
}

fn rows_of(sources: &SurfaceRows, surface: &RuntimeUiSurfaceDefinition, source: &str) -> Rows {
    let key = surface
        .data_sources
        .iter()
        .find(|declared| declared.source == source)
        .map(|declared| declared.key.as_str())
        .unwrap_or_default();
    sources
        .get(&surface.namespace, source)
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
    sources: SurfaceRows<'w>,
    server: Res<'w, AssetServer>,
    theme: Option<Res<'w, lunco_theme::Theme>>,
    pictures: Res<'w, RuntimeUiPictures>,
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface)>,
    parents: Query<'w, 's, &'static ChildOf>,
}

/// Fill each diagram from its definition and data sources.
/// The tags that are the author's own, as a button passes them on.
fn passed_tags(tags: &Tags) -> Vec<(String, String)> {
    let own =
        |name: &str| name != "class" && !name.starts_with("ui_") && !name.starts_with("aria_");
    let mut passed: Vec<_> = tags
        .tags()
        .iter()
        .filter(|(name, _)| own(name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    passed.sort();
    passed
}

fn sync_diagrams(
    mut commands: Commands,
    feeds: DiagramFeeds,
    mut diagrams: Query<(Entity, Ref<Tags>, &mut Diagram)>,
    mut properties: Query<&mut TemplateProperties>,
    styles: Query<&InlineStyle>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
) {
    let themed = feeds.theme.as_ref().is_some_and(|theme| theme.is_changed());
    for (entity, tags, mut diagram) in &mut diagrams {
        if !feeds.manifest.is_changed()
            && !feeds.sources.is_changed()
            && !feeds.pictures.is_changed()
            && !tags.is_changed()
            && !themed
            && diagram.shown == Some(diagram.newest)
        {
            continue;
        }
        if diagram.pictures_shown != feeds.pictures.revision() {
            diagram.repicture(&feeds.pictures);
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
        let passed = passed_tags(&tags);
        if diagram.passed != passed {
            diagram.passed = passed;
        }
        let editing = match (&declared.edit_action, tags.tags().get("ui_editing")) {
            (None, _) => Editing::None,
            (Some(_), None) => Editing::All,
            (Some(_), Some(value)) => match value.as_str() {
                "all" => Editing::All,
                "layout" => Editing::Layout,
                _ => Editing::None,
            },
        };
        let positive = |tag: &str| {
            let value = tags.tags().get(tag)?.trim().parse::<f64>().ok()?;
            (value.is_finite() && value > 0.0).then_some(value)
        };
        let snap = positive("ui_snap");
        diagram.snap = snap.map(|step| SnapSettings { step: step as f32 });
        let zoom_max = positive("ui_zoom_max");
        diagram.viewport.config.zoom_max = zoom_max.unwrap_or(declared.zoom_max) as f32;
        let newest = [
            Some(&declared.nodes),
            Some(&declared.wires),
            declared.ports.as_ref(),
            declared.labels.as_ref(),
        ]
        .map(|source| {
            source.map_or(0, |source| {
                feeds.sources.revision(&definition.namespace, source)
            })
        });
        let redefined = diagram.definition.as_ref() != Some(declared);
        if diagram.shown == Some(newest)
            && diagram.newest == newest
            && diagram.editing == editing
            && !redefined
            && !themed
        {
            continue;
        }
        let diagram = &mut *diagram;
        if diagram.editing != editing {
            diagram.editing = editing;
            // Its nodes can be sized, or no longer.
            diagram.shown = None;
        }
        diagram.bends = declared.bends && editing == Editing::All;
        diagram.newest = newest;
        diagram.surface.clone_from(&surface.layout_id);
        let default_theme;
        let theme = match feeds.theme.as_deref() {
            Some(theme) => theme,
            None => {
                default_theme = lunco_theme::Theme::default();
                &default_theme
            }
        };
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
            for (_, mut node) in diagram.nodes.drain() {
                node.images.clear(&mut commands);
                node.html.clear(&mut commands);
            }
            diagram.tool = tool(declared.bends);
        }
        // A gesture works on the scene it started with.
        if diagram.shown == Some(diagram.newest) || diagram.tool.is_active() {
            continue;
        }
        let shown = diagram.shown.replace(diagram.newest);
        if let Some(labels) = &declared.labels
            && shown.is_none_or(|shown| shown[3] != newest[3])
        {
            let rows = rows_of(&feeds.sources, definition, labels);
            let flows = rows.iter().filter_map(|(key, row)| {
                let forward = match text(row, "flow") {
                    "forward" => true,
                    "back" => false,
                    _ => return None,
                };
                Some((key.clone(), forward))
            });
            let flows = flows.collect();
            diagram.drawing.stale |= diagram.flows != flows;
            diagram.flows = flows;
            let texts = rows.into_iter().map(|(key, row)| {
                let active = text(&row, "active") == "true";
                (key, (text(&row, "text").to_owned(), active))
            });
            diagram.texts = texts.collect();
            diagram.drawing.texts.wires_stale = true;
        }
        if shown.is_some_and(|shown| shown[..3] == newest[..3]) {
            continue;
        }
        let mut graph = Graph {
            nodes: rows_of(&feeds.sources, definition, &declared.nodes),
            wires: rows_of(&feeds.sources, definition, &declared.wires),
            ports: default(),
        };
        if let Some(ports) = &declared.ports {
            for (_, row) in rows_of(&feeds.sources, definition, ports) {
                let node = text(&row, "node").to_owned();
                graph.ports.entry(node).or_default().push(row);
            }
        }
        let problems = diagram.apply(&graph, &feeds.pictures, theme);
        diagram.drawing.order.clear();
        // The words of a wire are part of its row.
        diagram.drawing.texts.wires_stale = true;

        let scene = &diagram.scene;
        diagram.nodes.retain(|id, node| {
            let stays = scene.node(*id).is_some();
            if !stays {
                node.images.clear(&mut commands);
                node.html.clear(&mut commands);
                diagram.drawing.texts.stale = true;
            }
            stays
        });
        let ids: HashMap<String, NodeId> = diagram
            .nodes
            .iter()
            .map(|(id, node)| (node.key.clone(), *id))
            .collect();
        for (key, row) in graph.nodes {
            let Some(id) = ids.get(&key).copied() else {
                continue;
            };
            let ports = graph.ports.remove(&key).unwrap_or_default();
            let (Some(rect), Some(node)) = (
                diagram.scene.node(id).map(|node| node.rect),
                diagram.nodes.get_mut(&id),
            ) else {
                continue;
            };
            let differs = |name: &str| node.fields.get(name) != row.get(name);
            let resized = differs("width") || differs("height");
            let same_kind = !differs("kind");
            node.names_due |= node.ports != ports || resized || !same_kind;
            diagram.drawing.texts.names_due |= node.names_due;
            node.ports = ports;
            if node.fields == row {
                continue;
            }
            // Its elements follow a move themselves.
            let moved_only = node.fields.len() == row.len()
                && row.iter().all(|(name, value)| {
                    matches!(name.as_str(), "x" | "y") || node.fields.get(name) == Some(value)
                });
            if let (true, Some(body), Some(content)) =
                (same_kind, node.html.body, node.html.content)
            {
                if resized {
                    commands.entity(body).try_insert(body_place(rect));
                }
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
                let css = declared.kinds.get(&node.kind).map(|kind| &kind.css);
                let field = |name: &str| row.get(name).map(String::as_str);
                if let Some(css) = css
                    && let Some(style) = row_style(styles.get(body).ok(), css, field)
                {
                    commands.entity(body).try_insert(style);
                }
            } else if node.built && !moved_only {
                node.html.renew(&mut commands);
            }
            if !moved_only {
                node.html.changed();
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

/// Do what the owners of application panels asked their diagrams for, once these
/// show the rows published with the request.
fn serve_diagrams(mut requests: ResMut<RuntimeUiDiagrams>, mut diagrams: Query<&mut Diagram>) {
    if !requests.has_requests() {
        return;
    }
    for mut diagram in &mut diagrams {
        if diagram.shown != Some(diagram.newest)
            || diagram.tool.is_active()
            || !diagram.drawing.fitted()
        {
            continue;
        }
        let Some(id) = diagram.definition.as_ref().map(|shown| shown.id.clone()) else {
            continue;
        };
        for request in requests.take(&diagram.surface, &id) {
            diagram.serve(request);
        }
    }
}

/// Tell the owners where their diagrams are and what these look at.
fn publish_views(
    mut views: ResMut<RuntimeUiDiagrams>,
    diagrams: Query<(&Diagram, &ComputedNode, &UiGlobalTransform)>,
) {
    let shown = diagrams
        .iter()
        // A hidden diagram has no place on the screen.
        .filter(|(_, computed, _)| !computed.is_empty())
        .filter_map(|(diagram, computed, transform)| {
            let id = diagram.definition.as_ref()?.id.clone();
            let scale = computed.inverse_scale_factor();
            let corner = (transform.translation - computed.size() / 2.0) * scale;
            let view = diagram.drawing.fitted().then(|| diagram.view(corner))?;
            Some(((diagram.surface.clone(), id), view))
        });
    let shown = shown.collect();
    if views.differ(&shown) {
        views.set_views(shown);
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
        if diagram.edits.is_empty() && diagram.opened.is_none() && diagram.reported == selected {
            continue;
        }
        let edits = std::mem::take(&mut diagram.edits);
        let selection = (!diagram.tool.is_active() && diagram.reported != selected).then(|| {
            diagram.reported = selected.clone();
            let mut fields = vec![
                ("nodes", keys(selected.nodes)),
                ("wires", keys(selected.wires)),
            ];
            fields.extend(selected.port.map(|port| ("port", HookValue::str(port))));
            HookValue::map(fields)
        });
        let opened = diagram.opened.take();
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
        let opened = opened.map(|node| {
            let node = HookValue::map([("node", HookValue::str(node))]);
            (&definition.open_action, node)
        });
        for (action, mut parameters) in edits.chain(selection).chain(opened) {
            let Some(action) = action.clone() else {
                continue;
            };
            if let HookValue::Map(fields) = &mut parameters {
                fields.push(("diagram".to_owned(), HookValue::str(definition.id.clone())));
                let passed = diagram.passed.iter();
                fields.extend(
                    passed.map(|(name, value)| (name.clone(), HookValue::str(value.clone()))),
                );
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
                diagram.hover(None);
            } else {
                let hovered = diagram.hit(screen);
                diagram.hover(hovered.map(|key| (key, screen)));
            }
        },
    );
}

fn leave(event: On<PointerOut>, mut diagrams: Query<&mut Diagram>) {
    if let Ok(mut diagram) = diagrams.get_mut(event.entity) {
        diagram.hover(None);
    }
}

/// Tell the owners what the pointer is over, and show what they say about it.
fn show_hints(
    mut diagrams: Query<&mut Diagram>,
    mut anchors: Query<(&mut Node, &mut Tags)>,
    mut owners: ResMut<RuntimeUiDiagrams>,
    mut tooltip: ResMut<RuntimeUiTooltip>,
    time: Res<Time<Real>>,
) {
    for mut diagram in &mut diagrams {
        let Some(id) = diagram.definition.as_ref().map(|shown| shown.id.clone()) else {
            continue;
        };
        if !diagram.hover_told {
            diagram.hover_told = true;
            let key = diagram.hovered.as_ref().map(|(key, _)| key.clone());
            let since = key.as_ref().map(|_| time.elapsed());
            owners.hover(&diagram.surface, &id, key);
            tooltip.hover(diagram.hint_anchor, since);
        }
        let hint = owners.hint(&diagram.surface, &id).unwrap_or_default();
        let Ok((mut node, mut tags)) = anchors.get_mut(diagram.hint_anchor) else {
            continue;
        };
        if let Some((_, at)) = &diagram.hovered {
            let place = (px(at.x), px(at.y));
            if (node.left, node.top) != place {
                (node.left, node.top) = place;
            }
        }
        if tags.tags().get("ui_tooltip").map_or("", String::as_str) != hint {
            tags.insert("ui_tooltip".to_owned(), hint.to_owned());
        }
    }
}

fn finish(diagram: &mut Diagram, screen: Pos, modifiers: Modifiers) {
    if diagram.tool.is_active() {
        let world = diagram.viewport.screen_to_world(screen, diagram.screen());
        // The pointer may have moved on since the last move was seen.
        diagram.input(InputEvent::PointerMove {
            world,
            screen,
            modifiers,
        });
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
    if event.button == PointerButton::Primary && event.count == 2 {
        pointer.with(
            event.entity,
            event.pointer.position,
            |diagram, screen, modifiers| {
                let world = diagram.viewport.screen_to_world(screen, diagram.screen());
                diagram.input(InputEvent::DoubleClick {
                    world,
                    screen,
                    modifiers,
                });
            },
        );
    }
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
            let shown = node.and_then(|id| diagram.nodes.get(&id));
            let list = shown.map(|node| text(&node.fields, "menu").to_owned());
            let list = list.filter(|list| !list.is_empty());
            let (source, target) = if let Some(node) = shown {
                (menu.node, Some(("node", node.key.clone())))
            } else if let Some(wire) = wire.and_then(|id| diagram.wires.get(&id)) {
                (menu.wire, Some(("wire", wire.key.clone())))
            } else {
                (menu.canvas, None)
            };
            let target = target.into_iter().chain(list.map(|list| ("ui_list", list)));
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
            for (name, value) in &diagram.passed {
                tags.insert(name.clone(), value.clone());
            }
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
                ("width", HookValue::Float(f64::from(node.rect.width()))),
                ("height", HookValue::Float(f64::from(node.rect.height()))),
                ("ports", HookValue::map(ports)),
            ]);
            Some((shown.key.clone(), value))
        });
        let wires = diagram.scene.edges().filter_map(|(id, edge)| {
            let shown = diagram.wires.get(id)?;
            let middle = draw::middle(&draw::edge_points(&diagram.scene, edge)?)?;
            Some((shown.key.clone(), place(middle)))
        });
        let links = diagram
            .links
            .iter()
            .map(|link| HookValue::str(link.key.clone()));
        let on_wires = diagram.wire_labels().into_iter();
        let on_wires = on_wires.map(|(key, _, _, text, _)| (key, HookValue::str(text)));
        let drawing = &diagram.drawing;
        let drift = diagram.viewport.zoom / drawing.zoom_made();
        let read = diagram.nodes.values().filter(|node| node.html.ready);
        let texts = read.flat_map(|node| node.texts().map(move |text| (node, text)));
        let texts = texts.map(|(node, text)| {
            let (font_px, scale) =
                text.shown(&drawing.texts, drawing.zoom_made(), drawing.pixel_ratio());
            HookValue::map([
                ("node", HookValue::str(node.key.clone())),
                ("text", HookValue::str(text.text.clone())),
                ("font_px", HookValue::Float(f64::from(font_px))),
                ("scale", HookValue::Float(f64::from(scale * drift))),
            ])
        });
        let selected = diagram.selected();
        out.push(HookValue::map([
            ("surface", HookValue::str(surface.layout_id.clone())),
            ("diagram", HookValue::str(definition.id.clone())),
            ("zoom", HookValue::Float(f64::from(diagram.viewport.zoom))),
            ("nodes", HookValue::map(nodes)),
            ("wires", HookValue::map(wires)),
            ("texts", HookValue::Array(texts.collect())),
            ("links", HookValue::Array(links.collect())),
            ("labels", HookValue::map(on_wires)),
            ("selected_nodes", keys(selected.nodes)),
            ("selected_wires", keys(selected.wires)),
            (
                "selected_port",
                selected.port.map_or(HookValue::Unit, HookValue::str),
            ),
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
    app.init_resource::<RuntimeUiDiagrams>()
        .init_resource::<RuntimeUiPictures>();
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
            serve_diagrams,
            html::renew_nodes,
            html::settle_nodes,
            html::mount_nodes,
            report_diagrams,
            draw::draw_diagrams,
            publish_views,
            show_hints,
            writing::write_texts,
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
        let mut diagram = Diagram::new(drawing, element, element);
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

    fn apply(diagram: &mut Diagram, graph: &Graph) -> Vec<String> {
        diagram.apply(graph, &default(), &lunco_theme::Theme::default())
    }

    fn rows() -> Graph {
        let tank = |x: &str| row(&[("kind", "tank"), ("x", x), ("y", "0")]);
        let pipe = row(&[("from", "a.out"), ("to", "b.in")]);
        Graph {
            nodes: vec![("a".into(), tank("0")), ("b".into(), tank("300"))],
            wires: vec![("p".into(), pipe)],
            ports: default(),
        }
    }

    #[test]
    fn an_edit_stays_until_the_rows_are_published_again() {
        let mut diagram = diagram();
        let graph = rows();
        diagram.newest = [1, 1, 0, 0];
        assert!(apply(&mut diagram, &graph).is_empty());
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
        diagram.newest = [1, 2, 0, 0];
        assert!(apply(&mut diagram, &graph).is_empty());
        assert_eq!(diagram.scene.node(a).unwrap().rect.min, Pos::new(40.0, 0.0));
        assert!(diagram.scene.node(b).is_none());

        // The owner refuses both by publishing the nodes as they were.
        diagram.newest = [2, 2, 0, 0];
        assert!(apply(&mut diagram, &graph).is_empty());
        assert_eq!(diagram.scene.node(a).unwrap().rect.min, Pos::new(0.0, 0.0));
        assert_eq!(
            (diagram.scene.node_count(), diagram.scene.edge_count()),
            (2, 1)
        );
    }

    #[test]
    fn rows_that_cannot_be_shown_are_named_and_the_rest_is_kept() {
        let mut diagram = diagram();
        let mut graph = rows();
        graph
            .nodes
            .push(("c".into(), row(&[("kind", "pump"), ("x", "0"), ("y", "0")])));
        graph.nodes.push((
            "d".into(),
            row(&[("kind", "tank"), ("x", "NaN"), ("y", "0")]),
        ));
        graph
            .wires
            .push(("q".into(), row(&[("from", "a.drain"), ("to", "b.in")])));
        let problems = apply(&mut diagram, &graph);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[2].contains("`a.drain`"));
        assert_eq!(
            (diagram.scene.node_count(), diagram.scene.edge_count()),
            (2, 1)
        );
    }

    #[test]
    fn a_node_has_ports_of_its_own_and_carries_others() {
        let mut diagram = diagram();
        let mut graph = rows();
        // Keys and port ids may have dots.
        graph.nodes[0].0 = "/a.x".into();
        graph.nodes[1].1.insert("carried_by".into(), "/a.x".into());
        let port = |id: &str, x: &str, gives: &str, takes: &str| {
            row(&[
                ("port", id),
                ("x", x),
                ("y", "10"),
                ("gives", gives),
                ("takes", takes),
            ])
        };
        let own = vec![port("m.out", "100", "heat flow", "")];
        graph.ports.insert("/a.x".into(), own);
        let own = vec![port("m.in", "0", "", "heat"), port("e", "0", "", "power")];
        graph.ports.insert("b".into(), own);
        let wire = row(&[("from", "/a.x.m.out"), ("to", "b.m.in")]);
        let link = row(&[("from", "/a.x"), ("to", "b"), ("label", "reads")]);
        graph.wires = vec![("w".into(), wire), ("l".into(), link)];
        assert_eq!(apply(&mut diagram, &graph), Vec::<String>::new());
        assert_eq!((diagram.scene.edge_count(), diagram.links.len()), (1, 1));
        assert_eq!(diagram.wire_labels()[0].3, "reads");
        let [a, b] = ["/a.x", "b"].map(|key| diagram.node_id(key).unwrap());
        let out = PortRef {
            node: a,
            port: PortId::new("m.out"),
        };
        assert_eq!(diagram.matching_ports(&out), [Pos::new(300.0, 10.0)]);

        // In a diagram that is only laid out, a drag of the first takes the second.
        diagram.editing = Editing::Layout;
        let mut drag = |event: fn(Pos) -> InputEvent, x| diagram.input(event(Pos::new(x, 30.0)));
        drag(
            |at| InputEvent::PointerDown {
                button: MouseButton::Primary,
                world: at,
                screen: at,
                modifiers: Modifiers::default(),
            },
            50.0,
        );
        for x in [70.0, 90.0] {
            drag(
                |at| InputEvent::PointerMove {
                    world: at,
                    screen: at,
                    modifiers: Modifiers::default(),
                },
                x,
            );
        }
        assert_eq!(
            diagram.scene.node(b).unwrap().rect.min,
            Pos::new(340.0, 0.0)
        );
    }

    #[test]
    fn a_wire_bends_where_its_row_or_the_user_says() {
        let mut diagram = diagram();
        let mut graph = rows();
        let bends = "150,25 150,90 250,90 250,25";
        graph.wires[0].1.insert("points".into(), bends.into());
        graph.wires[0].1.insert("color".into(), "#00ff00".into());
        diagram.newest = [1, 1, 0, 0];
        assert_eq!(apply(&mut diagram, &graph), Vec::<String>::new());
        let wire = *diagram.scene.edges().next().unwrap().0;
        let shown = |diagram: &Diagram| diagram.scene.edge(wire).unwrap().waypoints.clone();
        assert_eq!(shown(&diagram), points(bends).unwrap());

        // The piece at a moved end keeps its direction.
        let b = diagram.node_id("b").unwrap();
        diagram.scene.node_mut(b).unwrap().rect =
            WorldRect::from_min_size(Pos::new(300.0, 40.0), 100.0, 50.0);
        diagram.route();
        assert_eq!(
            shown(&diagram)[2..],
            [Pos::new(250.0, 90.0), Pos::new(250.0, 65.0)]
        );

        // The user's bends stay until the wires are published again.
        let own = vec![Pos::new(200.0, 0.0)];
        diagram.scene.edge_mut(wire).unwrap().waypoints = own.clone();
        diagram.note_edits(vec![SceneEvent::EdgeWaypointsChanged {
            id: wire,
            points: own.clone(),
        }]);
        assert_eq!(diagram.edits.len(), 1);
        diagram.newest = [2, 1, 0, 0];
        apply(&mut diagram, &graph);
        assert_eq!(shown(&diagram), own);
        diagram.newest = [2, 2, 0, 0];
        apply(&mut diagram, &graph);
        assert_eq!(shown(&diagram), points(bends).unwrap());

        graph.wires[0].1.insert("points".into(), "1;2".into());
        assert_eq!(apply(&mut diagram, &graph).len(), 1);
    }

    #[test]
    fn an_inert_node_is_out_of_the_way() {
        let mut diagram = diagram();
        let definition = diagram.definition.as_mut().unwrap();
        let mut sign = definition.kinds["tank"].clone();
        sign.inert = true;
        definition.kinds.insert("sign".into(), sign);
        let look = Look {
            icon: default(),
            template: None,
        };
        diagram.looks.insert("sign".into(), look);
        let mut graph = rows();
        let sign = row(&[("kind", "sign"), ("x", "-500"), ("y", "0")]);
        graph.nodes.push(("s".into(), sign));
        assert_eq!(apply(&mut diagram, &graph), Vec::<String>::new());
        assert!(
            diagram
                .scene
                .hit_node(Pos::new(-450.0, 20.0), 6.0)
                .is_none()
        );
        assert_eq!(diagram.bounds().unwrap().min, Pos::new(0.0, 0.0));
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
