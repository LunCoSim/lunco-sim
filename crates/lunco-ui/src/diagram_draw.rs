//! Draws a [`Diagram`](super::diagram::Diagram): icons and wires from their
//! geometry by one shader, and the text of the nodes' HTML.
//!
//! Two layers follow the view. `pictures` is scaled with the zoom and holds
//! wires, node HTML and icons; `labels` is only moved and holds the text, so
//! panning and zooming rebuild nothing. Text inside node HTML is laid out
//! there, hidden, and shown by a copy in `labels` whose font is rasterized at
//! its size on screen once the zoom rests.

use super::diagram::{DETAIL_ZOOM, Diagram, ShownLink};
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use bevy::text::{FontSize, RemSize};
use bevy::ui::{ComputedUiRenderTargetInfo, LayoutConfig, UiGlobalTransform, UiTransform, Val2};
use bevy::ui_render::prelude::{MaterialNode, UiMaterial, UiMaterialPlugin};
use lunco_canvas::{
    Edge, EdgeId, HIDE_LABEL_BELOW_PX, MIN_LEGIBLE_TEXT_PX, NodeId, Pos, Rect as WorldRect, Scene,
    SelectItem, Tool, tool::ToolPreview,
};
use std::sync::Arc;

const SHADER: &str = "shaders/runtime_ui_diagram.wesl";
const MAX_SHAPES: usize = 32;
pub(super) const MAX_POINTS: usize = 256;
/// Corner radius of the plain box of a node, in diagram units.
const BOX_RADIUS: f32 = 6.0;
/// Logical pixels kept free around a picture for its strokes.
const MARGIN_PX: f32 = 4.0;
/// Seconds the zoom rests before text is rasterized at its new size.
const ZOOM_REST_S: f32 = 0.12;
/// Zoom change beyond which text and margins follow at once.
const ZOOM_DRIFT: f32 = 1.5;
/// Largest rasterized font size; bigger text is scaled up.
const MAX_FONT_PX: f32 = 160.0;
const FIT_MARGIN_PX: f32 = 30.0;
const WIRE_PX: f32 = 2.0;
const SELECTED_WIRE_PX: f32 = 3.0;
/// Opacity of the wires away from what is traced.
const UNTRACED_ALPHA: f32 = 0.35;
/// Length and half width of a wire's arrow, in diagram units.
const ARROW: [f32; 2] = [9.0, 5.0];
/// Dashes and gaps of a link, in logical pixels.
const LINK_DASH: Vec2 = vec2(8.0, 6.0);
/// Between the lines of links there and back, in diagram units.
const LINK_LANE: f32 = 4.0;
/// Radius of the ring around a port that a new wire may end at.
const MATCH_RADIUS: f32 = 8.0;
/// Zoom below which the texts on wires are not shown.
const WIRE_LABEL_ZOOM: f32 = 0.35;

/// What a shape's points outline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DiagramOutline {
    /// Open line through the points.
    Line,
    /// Closed polygon, filled by the even-odd rule.
    Polygon,
    /// Centre, half size, direction of the first axis, corner radius.
    Box,
    /// Centre, half size, direction of the first axis.
    Ellipse,
}

/// Width of a stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DiagramStroke {
    /// Scales with the diagram, but never thinner than a hairline.
    World(f32),
    /// Logical pixels at every zoom.
    Pixels(f32),
}

/// One shape of a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct DiagramShape {
    pub outline: DiagramOutline,
    pub points: Vec<Vec2>,
    /// Transparent for a line.
    pub fill: Color,
    pub stroke: Color,
    pub width: DiagramStroke,
    /// Length of a line's dashes and of the gaps, in logical pixels.
    pub dash: Option<Vec2>,
}

impl DiagramShape {
    fn bounds(&self) -> Rect {
        match self.outline {
            DiagramOutline::Line | DiagramOutline::Polygon => self
                .points
                .iter()
                .fold(Rect::EMPTY, |rect, p| rect.union_point(*p)),
            DiagramOutline::Box | DiagramOutline::Ellipse => {
                let (half, axis) = (self.points[1], self.points[2].abs());
                Rect::from_center_half_size(
                    self.points[0],
                    vec2(
                        half.x * axis.x + half.y * axis.y,
                        half.x * axis.y + half.y * axis.x,
                    ),
                )
            }
        }
    }
}

/// Shapes in drawing order, in world units from the node's corner.
pub(super) type DiagramPicture = Vec<DiagramShape>;

#[derive(Clone, Debug, ShaderType)]
struct ShapeUniform {
    info: Vec4,
    bounds: Vec4,
    fill: Vec4,
    stroke: Vec4,
}

#[derive(Clone, Debug, ShaderType)]
struct PictureUniform {
    header: Vec4,
    area: Vec4,
    shapes: [ShapeUniform; MAX_SHAPES],
    points: [Vec4; MAX_POINTS / 2],
}

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone)]
pub(super) struct DiagramMaterial {
    #[uniform(0)]
    picture: PictureUniform,
}

impl UiMaterial for DiagramMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
}

/// Pack shapes into as many materials as they need. `None` for a shape that
/// does not fit one.
fn pack(picture: &[DiagramShape]) -> Option<Vec<(Rect, PictureUniform)>> {
    let empty = || PictureUniform {
        header: vec4(0.0, 1.0, 0.0, 0.0),
        area: Vec4::ZERO,
        shapes: std::array::from_fn(|_| ShapeUniform {
            info: Vec4::ZERO,
            bounds: Vec4::ZERO,
            fill: Vec4::ZERO,
            stroke: Vec4::ZERO,
        }),
        points: [Vec4::ZERO; MAX_POINTS / 2],
    };
    let mut packed: Vec<(Rect, PictureUniform)> = Vec::new();
    let (mut shapes, mut points) = (MAX_SHAPES, 0);
    for shape in picture {
        if shape.points.len() > MAX_POINTS {
            return None;
        }
        if shapes == MAX_SHAPES || points + shape.points.len() > MAX_POINTS {
            packed.push((Rect::EMPTY, empty()));
            (shapes, points) = (0, 0);
        }
        let (area, uniform) = packed.last_mut()?;
        let bounds = shape.bounds();
        let (width, reach) = match shape.width {
            DiagramStroke::World(width) => (width, width * 0.5),
            DiagramStroke::Pixels(width) => (-width, 0.0),
        };
        *area = area.union(bounds.inflate(reach));
        uniform.shapes[shapes] = ShapeUniform {
            info: vec4(
                shape.outline as u8 as f32,
                points as f32,
                shape.points.len() as f32,
                width,
            ),
            bounds: vec4(bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y),
            fill: match (shape.outline, shape.dash) {
                (DiagramOutline::Line, dash) => dash.unwrap_or_default().extend(0.0).extend(0.0),
                _ => shape.fill.to_linear().to_vec4(),
            },
            stroke: shape.stroke.to_linear().to_vec4(),
        };
        for point in &shape.points {
            let pair = &mut uniform.points[points / 2];
            if points % 2 == 0 {
                (pair.x, pair.y) = (point.x, point.y);
            } else {
                (pair.z, pair.w) = (point.x, point.y);
            }
            points += 1;
        }
        shapes += 1;
        uniform.header.x = shapes as f32;
    }
    Some(packed)
}

/// One drawn material: a quad over `area`, moved by the node's corner.
pub(super) struct Quad {
    entity: Entity,
    area: Rect,
}

type Made = (Rect, Handle<DiagramMaterial>);

struct Icon {
    corner: Vec2,
    picture: Arc<DiagramPicture>,
    quads: Vec<Quad>,
}

#[derive(Clone, Copy, PartialEq)]
struct WireLook {
    color: Color,
    width_px: f32,
    arrow: bool,
    dash: Option<Vec2>,
}

struct Wire {
    points: Vec<Vec2>,
    look: WireLook,
    quads: Vec<Quad>,
}

/// The text on a wire.
struct WireLabel {
    /// A point in the layer, with the text centred on it.
    anchor: Entity,
    text: Entity,
    shown: (String, Color, bool),
}

/// The copy of one text inside a node's HTML.
struct Label {
    entity: Entity,
    node: NodeId,
    /// Rasterized font size.
    font_px: f32,
    /// Size on screen relative to the rasterized one.
    scale: f32,
}

/// Shapes of many nodes or wires drawn by a few entities.
struct Sheet {
    shapes: DiagramPicture,
    quads: Vec<Quad>,
}

/// What a diagram has drawn.
pub(super) struct Drawing {
    /// Layer scaled with the zoom.
    pub(super) pictures: Entity,
    /// Layer only moved.
    labels: Entity,
    band: Entity,
    icons: HashMap<NodeId, Icon>,
    wires: HashMap<EdgeId, Wire>,
    links: Vec<Wire>,
    /// The plain boxes of nodes, and the wires while zoomed out far.
    boxes: Vec<Sheet>,
    far_wires: Vec<Sheet>,
    /// The nodes with a plain box, neighbours together. Empty when to be found.
    pub(super) box_order: Vec<NodeId>,
    wire_labels: HashMap<String, WireLabel>,
    ghost: Vec<Quad>,
    /// Frames around the selected nodes.
    marks: Vec<(Entity, WorldRect, f32)>,
    /// Labels by the text they copy.
    texts: HashMap<Entity, Label>,
    pub(super) size: Vec2,
    pixel_ratio: f32,
    /// The zoom that text sizes and margins were made for.
    zoom_made: f32,
    zoom_seen: f32,
    zoom_rest: f32,
    fitted: bool,
    /// Something other than the view changed.
    pub(super) stale: bool,
    /// Texts on wires changed, or where they are.
    pub(super) labels_stale: bool,
    /// Runs left of the pass that copies the nodes' texts. A new copy is placed
    /// one run after its layout.
    texts_due: u8,
}

impl Drawing {
    pub(super) fn spawn(commands: &mut Commands, element: Entity) -> Self {
        let absolute = || Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            top: px(0.0),
            width: px(0.0),
            height: px(0.0),
            ..default()
        };
        let mut layer = |order: i32| {
            commands
                .spawn((
                    absolute(),
                    LayoutConfig {
                        use_rounding: false,
                    },
                    UiTransform::IDENTITY,
                    ZIndex(order),
                    Pickable::IGNORE,
                    ChildOf(element),
                ))
                .id()
        };
        let (pictures, labels) = (layer(0), layer(1));
        let band = commands
            .spawn((
                absolute(),
                Visibility::Hidden,
                ZIndex(2),
                Pickable::IGNORE,
                ChildOf(element),
            ))
            .id();
        Self {
            pictures,
            labels,
            band,
            icons: default(),
            wires: default(),
            links: default(),
            boxes: default(),
            far_wires: default(),
            box_order: default(),
            wire_labels: default(),
            ghost: default(),
            marks: default(),
            texts: default(),
            size: Vec2::ZERO,
            pixel_ratio: 1.0,
            zoom_made: 0.0,
            zoom_seen: 0.0,
            zoom_rest: 0.0,
            fitted: false,
            stale: true,
            labels_stale: true,
            texts_due: 0,
        }
    }

    /// Fit the view to the diagram at the next drawing.
    pub(super) fn refit(&mut self) {
        (self.fitted, self.stale) = (false, true);
    }

    /// Whether the diagram has been drawn and looked at as a whole.
    pub(super) fn fitted(&self) -> bool {
        self.fitted && self.size.min_element() > 0.0
    }

    /// Every text in the nodes: its label, node, rasterized font size and
    /// remaining scale.
    pub(super) fn labels(&self) -> impl Iterator<Item = (Entity, NodeId, f32, f32)> {
        self.texts
            .values()
            .map(|label| (label.entity, label.node, label.font_px, label.scale))
    }
}

fn quad_node(quad: &Quad, corner: Vec2) -> Node {
    let (min, size) = (quad.area.min + corner, quad.area.size());
    Node {
        position_type: PositionType::Absolute,
        left: px(min.x),
        top: px(min.y),
        width: px(size.x),
        height: px(size.y),
        ..default()
    }
}

#[derive(SystemParam)]
pub(super) struct DiagramPainter<'w, 's> {
    commands: Commands<'w, 's>,
    materials: ResMut<'w, Assets<DiagramMaterial>>,
}

impl DiagramPainter<'_, '_> {
    fn spawn(&mut self, packed: &[Made], corner: Vec2, parent: Entity, order: i32) -> Vec<Quad> {
        packed
            .iter()
            .map(|(area, material)| {
                let mut quad = Quad {
                    entity: Entity::PLACEHOLDER,
                    area: *area,
                };
                quad.entity = self
                    .commands
                    .spawn((
                        quad_node(&quad, corner),
                        MaterialNode(material.clone()),
                        ZIndex(order),
                        Pickable::IGNORE,
                        ChildOf(parent),
                    ))
                    .id();
                quad
            })
            .collect()
    }

    fn clear(&mut self, quads: impl IntoIterator<Item = Quad>) {
        for quad in quads {
            self.commands.entity(quad.entity).try_despawn();
        }
    }

    /// Materials for a picture, with `margin` world units around it.
    fn make(&mut self, picture: &[DiagramShape], margin: f32, pixel_ratio: f32) -> Vec<Made> {
        let Some(packed) = pack(picture) else {
            warn_once!("diagram shape with more than {MAX_POINTS} points is not drawn");
            return Vec::new();
        };
        packed
            .into_iter()
            .map(|(area, mut picture)| {
                let area = area.inflate(margin);
                picture.header.y = pixel_ratio;
                picture.area = vec4(area.min.x, area.min.y, area.width(), area.height());
                (area, self.materials.add(DiagramMaterial { picture }))
            })
            .collect()
    }

    /// Draw the shapes in sheets, making only those anew that differ.
    fn sheets(
        &mut self,
        sheets: &mut Vec<Sheet>,
        shapes: DiagramPicture,
        margin: f32,
        pixel_ratio: f32,
        parent: Entity,
        order: i32,
    ) {
        let count = shapes.len().div_ceil(MAX_SHAPES);
        for sheet in sheets.drain(count.min(sheets.len())..) {
            self.clear(sheet.quads);
        }
        for (index, shapes) in shapes.chunks(MAX_SHAPES).enumerate() {
            if sheets
                .get(index)
                .is_some_and(|sheet| sheet.shapes == shapes)
            {
                continue;
            }
            let made = self.make(shapes, margin, pixel_ratio);
            let sheet = Sheet {
                shapes: shapes.to_vec(),
                quads: self.spawn(&made, Vec2::ZERO, parent, order),
            };
            match sheets.get_mut(index) {
                Some(known) => {
                    let old = std::mem::replace(known, sheet);
                    self.clear(old.quads);
                }
                None => sheets.push(sheet),
            }
        }
    }

    /// The wire along these points, drawn anew only when it looks different.
    fn wire(
        &mut self,
        kept: Option<Wire>,
        points: Vec<Vec2>,
        look: WireLook,
        margin: f32,
        pixel_ratio: f32,
        parent: Entity,
    ) -> Wire {
        match kept {
            Some(wire) if wire.points == points && wire.look == look => wire,
            replaced => {
                self.clear(replaced.into_iter().flat_map(|wire| wire.quads));
                let made = self.make(&wire_picture(&points, look), margin, pixel_ratio);
                Wire {
                    points,
                    look,
                    quads: self.spawn(&made, Vec2::ZERO, parent, 1),
                }
            }
        }
    }
}

/// Whether something is on screen or close to it. What is `kept` stays longer,
/// so panning back and forth builds nothing.
pub(super) fn near(area: WorldRect, view: WorldRect, kept: bool) -> bool {
    let reach = if kept { 0.5 } else { 0.1 };
    let (x, y) = (view.width() * reach, view.height() * reach);
    area.max.x >= view.min.x - x
        && area.min.x <= view.max.x + x
        && area.max.y >= view.min.y - y
        && area.min.y <= view.max.y + y
}

/// Order things so that those following each other are close to each other
/// (along a Z-order curve): a sheet then covers little more than its shapes.
fn neighbours_together<T>(things: Vec<(Vec2, T)>) -> Vec<T> {
    let Some(first) = things.first().map(|(at, _)| Rect::from_corners(*at, *at)) else {
        return Vec::new();
    };
    let all = things
        .iter()
        .fold(first, |all, (at, _)| all.union_point(*at));
    let side = all.size().max_element().max(1.0);
    let key = |at: Vec2| {
        let cell = ((at - all.min) / side * 1023.0).as_uvec2();
        (0..10).fold(0, |key, bit| {
            key | (((cell.x >> bit) & 1) << (2 * bit)) | (((cell.y >> bit) & 1) << (2 * bit + 1))
        })
    };
    let mut things: Vec<(u32, T)> = things
        .into_iter()
        .map(|(at, thing)| (key(at), thing))
        .collect();
    things.sort_by_key(|(key, _)| *key);
    things.into_iter().map(|(_, thing)| thing).collect()
}

fn wire_picture(points: &[Vec2], look: WireLook) -> DiagramPicture {
    let mut picture = line(points.to_vec(), look.color, look.width_px);
    picture[0].dash = look.dash;
    if look.arrow
        && let [.., before, tip] = points
        && let Some(direction) = (*tip - *before).try_normalize()
    {
        let base = *tip - direction * ARROW[0];
        let side = direction.perp() * ARROW[1];
        picture.push(DiagramShape {
            outline: DiagramOutline::Polygon,
            points: vec![*tip, base + side, base - side],
            fill: look.color,
            stroke: Color::NONE,
            width: DiagramStroke::World(1.0),
            dash: None,
        });
    }
    picture
}

/// The path of a wire from port to port.
pub(super) fn edge_points(scene: &Scene, edge: &Edge) -> Option<Vec<Pos>> {
    let (from, to) = scene.edge_endpoint_positions(edge)?;
    let inner = edge.waypoints.iter().copied();
    Some(std::iter::once(from).chain(inner).chain([to]).collect())
}

pub(super) fn link_points(scene: &Scene, link: &ShownLink) -> Option<[Pos; 2]> {
    let [from, to] = link.ends.map(|id| scene.node(id).map(|node| node.rect));
    between(from?, to?)
}

/// The middle of the longest straight piece of a path.
pub(super) fn middle(points: &[Pos]) -> Option<Pos> {
    let length = |pair: &[Pos]| (pair[0].x - pair[1].x).hypot(pair[0].y - pair[1].y);
    let pair = points
        .windows(2)
        .max_by(|a, b| length(a).total_cmp(&length(b)))?;
    Some(Pos::new(
        (pair[0].x + pair[1].x) / 2.0,
        (pair[0].y + pair[1].y) / 2.0,
    ))
}

/// The line between two boxes, along that between their centres but a little to
/// its side, so a line back does not cover it. `None` when they overlap.
fn between(from: WorldRect, to: WorldRect) -> Option<[Pos; 2]> {
    let (start, end) = (vec(from.center()), vec(to.center()));
    let direction = (end - start).try_normalize()?;
    let edge = |rect: WorldRect| {
        let reach = vec2(rect.width(), rect.height()) * 0.5 / direction.abs();
        reach.min_element()
    };
    let lane = direction.perp() * LINK_LANE;
    let (out, into) = (start + direction * edge(from), end - direction * edge(to));
    ((into - out).dot(direction) > 1.0)
        .then(|| [out + lane, into + lane].map(|at| Pos::new(at.x, at.y)))
}

fn line(points: Vec<Vec2>, color: Color, width_px: f32) -> DiagramPicture {
    vec![DiagramShape {
        outline: DiagramOutline::Line,
        points,
        fill: Color::NONE,
        stroke: color,
        width: DiagramStroke::Pixels(width_px),
        dash: None,
    }]
}

fn vec(p: Pos) -> Vec2 {
    vec2(p.x, p.y)
}

/// Bring the drawn entities in line with the scene, selection and zoom.
pub(super) fn draw_diagrams(
    time: Res<Time<Real>>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut diagrams: Query<(&mut Diagram, &ComputedNode, &ComputedUiRenderTargetInfo)>,
    mut painter: DiagramPainter,
    mut nodes: Query<&mut Node>,
    mut transforms: Query<&mut UiTransform>,
    mut visibilities: Query<&mut Visibility>,
) {
    for (mut diagram, computed, target) in &mut diagrams {
        let ratio = target.scale_factor();
        let size = computed.size() * computed.inverse_scale_factor;
        let zoom = diagram.viewport.zoom;
        let drawing = &diagram.drawing;
        if size.min_element() <= 0.0
            || (!drawing.stale
                && drawing.size == size
                && drawing.pixel_ratio == ratio
                && drawing.zoom_seen == zoom
                && drawing.zoom_made == zoom)
        {
            continue;
        }
        let diagram = &mut *diagram;
        diagram.drawing.size = size;
        diagram.drawing.stale = false;
        diagram.drawing.labels_stale = true;
        diagram.drawing.texts_due = 2;
        let screen = diagram.screen();
        if !diagram.drawing.fitted
            && let Some(bounds) = diagram.scene.bounds()
        {
            let (center, zoom) = diagram.viewport.fit_values(bounds, screen, FIT_MARGIN_PX);
            diagram.viewport.snap_to(center, zoom);
            diagram.drawing.fitted = true;
        }
        let zoom = diagram.viewport.zoom;
        let view = diagram.view_rect();
        let highlight = theme
            .as_deref()
            .map_or(Color::WHITE, |theme| bevy_color(theme.tokens.accent));
        let origin = diagram.tool.connection_origin();
        let matching = origin.map(|origin| diagram.matching_ports(&origin));
        let drawing = &mut diagram.drawing;
        if drawing.zoom_seen != zoom {
            (drawing.zoom_seen, drawing.zoom_rest) = (zoom, 0.0);
        } else {
            drawing.zoom_rest += time.delta_secs();
        }
        let drift = (zoom / drawing.zoom_made).max(drawing.zoom_made / zoom);
        if drawing.pixel_ratio != ratio
            || drawing.zoom_made == 0.0
            || drift > ZOOM_DRIFT
            || (drawing.zoom_made != zoom && drawing.zoom_rest >= ZOOM_REST_S)
        {
            // The margins no longer fit the strokes.
            (drawing.zoom_made, drawing.pixel_ratio) = (zoom, ratio);
            painter.clear(drawing.icons.drain().flat_map(|(_, icon)| icon.quads));
            painter.clear(drawing.wires.drain().flat_map(|(_, wire)| wire.quads));
            painter.clear(drawing.links.drain(..).flat_map(|wire| wire.quads));
            painter.clear(drawing.boxes.drain(..).flat_map(|sheet| sheet.quads));
            painter.clear(drawing.far_wires.drain(..).flat_map(|sheet| sheet.quads));
        }
        let margin = MARGIN_PX * ZOOM_DRIFT / drawing.zoom_made;

        let mut shared: HashMap<*const DiagramPicture, Vec<Made>> = default();
        let mut icons = std::mem::take(&mut drawing.icons);
        for (id, node) in diagram.scene.nodes() {
            let corner = vec(node.rect.min);
            let Some(shown) = diagram.nodes.get(id).filter(|shown| shown.built) else {
                continue;
            };
            let kept = icons.remove(id);
            let moved = kept.as_ref().is_none_or(|icon| icon.corner != corner);
            if moved
                && let Some(body) = shown.body
                && let Ok(mut node) = nodes.get_mut(body)
            {
                (node.left, node.top) = (px(corner.x), px(corner.y));
            }
            let icon = match kept {
                Some(mut icon) if Arc::ptr_eq(&icon.picture, &shown.icon) => {
                    if moved {
                        icon.corner = corner;
                        for quad in &icon.quads {
                            if let Ok(mut node) = nodes.get_mut(quad.entity) {
                                *node = quad_node(quad, corner);
                            }
                        }
                    }
                    icon
                }
                replaced => {
                    painter.clear(replaced.into_iter().flat_map(|icon| icon.quads));
                    let made = shared
                        .entry(Arc::as_ptr(&shown.icon))
                        .or_insert_with(|| painter.make(&shown.icon, margin, ratio));
                    Icon {
                        corner,
                        picture: shown.icon.clone(),
                        quads: painter.spawn(
                            made,
                            corner,
                            drawing.pictures,
                            if shown.behind { 0 } else { 3 },
                        ),
                    }
                }
            };
            drawing.icons.insert(*id, icon);
        }
        painter.clear(icons.into_values().flat_map(|icon| icon.quads));

        let plain =
            |id: &NodeId| Some((diagram.scene.node(*id)?.rect, diagram.nodes.get(id)?.far?));
        if drawing.box_order.is_empty() {
            let ids = diagram.nodes.keys();
            let placed = ids.filter_map(|id| Some((vec(plain(id)?.0.center()), *id)));
            drawing.box_order = neighbours_together(placed.collect());
        }
        let boxes = drawing.box_order.iter().filter_map(plain);
        let boxes = boxes.map(|(rect, color)| DiagramShape {
            outline: DiagramOutline::Box,
            points: vec![
                vec(rect.center()),
                vec2(rect.width(), rect.height()) * 0.5,
                Vec2::X,
                Vec2::splat(BOX_RADIUS),
            ],
            fill: color,
            stroke: Color::NONE,
            width: DiagramStroke::World(0.0),
            dash: None,
        });
        painter.sheets(
            &mut drawing.boxes,
            boxes.collect(),
            margin,
            ratio,
            drawing.pictures,
            0,
        );

        let tracing = diagram
            .definition
            .as_ref()
            .is_some_and(|definition| definition.trace)
            && !diagram.selection.is_empty();
        let traced = |edge: &Edge| match diagram.selection.port() {
            Some(port) => edge.from == *port || edge.to == *port,
            None => [edge.from.node, edge.to.node]
                .iter()
                .any(|node| diagram.selection.contains(SelectItem::Node(*node))),
        };
        let look = |color: Color, emphasized: bool, arrow: bool, dash: Option<Vec2>| WireLook {
            color: match (emphasized, tracing) {
                (true, _) => highlight,
                (false, true) => color.with_alpha(color.alpha() * UNTRACED_ALPHA),
                (false, false) => color,
            },
            width_px: if emphasized {
                SELECTED_WIRE_PX
            } else {
                WIRE_PX
            },
            arrow,
            dash,
        };
        let layer = drawing.pictures;
        let mut kept = std::mem::take(&mut drawing.wires);
        let mut wires = HashMap::default();
        let far = zoom < DETAIL_ZOOM && diagram.scene.edge_count() > MAX_SHAPES;
        let mut far_wires = Vec::new();
        for (id, edge) in diagram.scene.edges() {
            let (Some(shown), Some(points)) =
                (diagram.wires.get(id), edge_points(&diagram.scene, edge))
            else {
                continue;
            };
            let emphasized =
                diagram.selection.contains(SelectItem::Edge(*id)) || (tracing && traced(edge));
            let look = look(shown.color, emphasized, shown.arrow, None);
            let points: Vec<_> = points.into_iter().map(vec).collect();
            if far && !emphasized {
                let middle = points.iter().sum::<Vec2>() / points.len() as f32;
                far_wires.push((middle, line(points, look.color, look.width_px).remove(0)));
                continue;
            }
            let known = kept.remove(id);
            let around = Rect::from_corners(points[0], points[0]);
            let around = points
                .iter()
                .fold(around, |all, point| all.union_point(*point));
            let around = WorldRect::from_min_max(
                Pos::new(around.min.x, around.min.y),
                Pos::new(around.max.x, around.max.y),
            );
            if !near(around, view, known.is_some()) {
                painter.clear(known.into_iter().flat_map(|wire| wire.quads));
                continue;
            }
            let wire = painter.wire(known, points, look, margin, ratio, layer);
            wires.insert(*id, wire);
        }
        painter.clear(kept.into_values().flat_map(|wire| wire.quads));
        drawing.wires = wires;
        let far_wires = neighbours_together(far_wires);
        painter.sheets(&mut drawing.far_wires, far_wires, margin, ratio, layer, 1);

        let mut kept = std::mem::take(&mut drawing.links).into_iter();
        for link in &diagram.links {
            let Some(points) = link_points(&diagram.scene, link) else {
                continue;
            };
            let look = look(link.color, false, link.arrow, Some(LINK_DASH));
            let points = points.map(vec).to_vec();
            let wire = painter.wire(kept.next(), points, look, margin, ratio, layer);
            drawing.links.push(wire);
        }
        painter.clear(kept.flat_map(|wire| wire.quads));

        // The wire being drawn, selection frames and the rubber band.
        painter.clear(drawing.ghost.drain(..));
        let preview = diagram.tool.preview();
        if let Some(ToolPreview::GhostEdgeWithBends {
            from_world,
            bends,
            to_world,
            ..
        }) = &preview
        {
            let points = std::iter::once(*from_world)
                .chain(bends.iter().copied())
                .chain([*to_world])
                .map(vec)
                .collect();
            let made = painter.make(&line(points, highlight, WIRE_PX), margin, ratio);
            drawing.ghost = painter.spawn(&made, Vec2::ZERO, drawing.pictures, 4);
        }
        if let Some(matching) = matching {
            let rings: DiagramPicture = matching
                .into_iter()
                .map(|port| DiagramShape {
                    outline: DiagramOutline::Ellipse,
                    points: vec![vec(port), Vec2::splat(MATCH_RADIUS), Vec2::X],
                    fill: highlight.with_alpha(0.25),
                    stroke: highlight,
                    width: DiagramStroke::Pixels(WIRE_PX),
                    dash: None,
                })
                .collect();
            let made = painter.make(&rings, margin, ratio);
            let rings = painter.spawn(&made, Vec2::ZERO, drawing.pictures, 4);
            drawing.ghost.extend(rings);
        }
        let mut marks = std::mem::take(&mut drawing.marks);
        for id in diagram.selection.nodes() {
            if let Some(node) = diagram.scene.node(id) {
                let gap = 2.0 / zoom;
                let same = |mark: &(Entity, WorldRect, f32)| (mark.1, mark.2) == (node.rect, gap);
                if let Some(index) = marks.iter().position(same) {
                    drawing.marks.push(marks.swap_remove(index));
                    continue;
                }
                let mark = painter.commands.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(node.rect.min.x - 2.0 * gap),
                        top: px(node.rect.min.y - 2.0 * gap),
                        width: px(node.rect.width() + 4.0 * gap),
                        height: px(node.rect.height() + 4.0 * gap),
                        border: UiRect::all(px(gap)),
                        ..default()
                    },
                    BorderColor::all(highlight),
                    ZIndex(4),
                    Pickable::IGNORE,
                    ChildOf(drawing.pictures),
                ));
                drawing.marks.push((mark.id(), node.rect, gap));
            }
        }
        for (mark, ..) in marks {
            painter.commands.entity(mark).try_despawn();
        }
        let band = match preview {
            Some(ToolPreview::RubberBand(band)) => Some(band),
            _ => None,
        };
        if let Some(band) = band
            && let Ok(mut node) = nodes.get_mut(drawing.band)
        {
            let band = diagram.viewport.world_rect_to_screen(band, screen);
            node.left = px(band.min.x);
            node.top = px(band.min.y);
            node.width = px(band.width());
            node.height = px(band.height());
            painter
                .commands
                .entity(drawing.band)
                .insert(BackgroundColor(highlight.with_alpha(0.2)));
        }
        if let Ok(mut visibility) = visibilities.get_mut(drawing.band) {
            visibility.set_if_neq(match band {
                Some(_) => Visibility::Inherited,
                None => Visibility::Hidden,
            });
        }

        // The view. Whole physical pixels keep unscaled text sharp.
        let origin = vec(diagram.viewport.world_to_screen(Pos::new(0.0, 0.0), screen));
        let origin = snap(origin, ratio);
        if let Ok(mut transform) = transforms.get_mut(drawing.pictures) {
            transform.set_if_neq(UiTransform {
                translation: Val2::px(origin.x, origin.y),
                scale: Vec2::splat(zoom),
                rotation: Rot2::IDENTITY,
            });
        }
        if let Ok(mut transform) = transforms.get_mut(drawing.labels) {
            transform.set_if_neq(UiTransform::from_translation(Val2::px(origin.x, origin.y)));
        }
    }
}

fn snap(at: Vec2, ratio: f32) -> Vec2 {
    (at * ratio).round() / ratio
}

#[derive(SystemParam)]
pub(super) struct NodeTexts<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    boxes: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform)>,
    texts: Query<
        'w,
        's,
        (
            Ref<'static, Text>,
            Ref<'static, TextFont>,
            Ref<'static, TextColor>,
            Ref<'static, TextLayout>,
        ),
    >,
}

/// What decides how a text in a node looks and where it is.
type ChangedNodeText = Or<(
    Changed<Text>,
    Changed<TextFont>,
    Changed<TextColor>,
    Changed<TextLayout>,
    Changed<ComputedNode>,
)>;

/// Put the texts on the wires.
pub(super) fn draw_wire_labels(
    mut commands: Commands,
    mut diagrams: Query<&mut Diagram>,
    mut transforms: Query<&mut UiTransform>,
) {
    for mut diagram in &mut diagrams {
        if !diagram.drawing.labels_stale {
            continue;
        }
        let diagram = diagram.bypass_change_detection();
        diagram.drawing.labels_stale = false;
        let zoom = diagram.viewport.zoom;
        let wanted = if zoom >= WIRE_LABEL_ZOOM {
            diagram.wire_labels()
        } else {
            Vec::new()
        };
        let mut known = std::mem::take(&mut diagram.drawing.wire_labels);
        for (key, at, color, text, active) in wanted {
            let place = UiTransform::from_translation(Val2::px(at.x * zoom, at.y * zoom));
            let shown = (text, color, active);
            let label = match known.remove(&key) {
                Some(mut label) => {
                    if let Ok(mut transform) = transforms.get_mut(label.anchor) {
                        transform.set_if_neq(place);
                    }
                    let mut entity = commands.entity(label.text);
                    if label.shown.0 != shown.0 {
                        entity.insert(Text::new(shown.0.clone()));
                    }
                    if (label.shown.1, label.shown.2) != (shown.1, shown.2) {
                        entity.insert(wire_label_look(shown.1, shown.2));
                    }
                    label.shown = shown;
                    label
                }
                None => {
                    let anchor = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                width: px(0.0),
                                height: px(0.0),
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::Center,
                                ..default()
                            },
                            place,
                            ZIndex(1),
                            Pickable::IGNORE,
                            ChildOf(diagram.drawing.labels),
                        ))
                        .id();
                    let text = commands
                        .spawn((
                            Node {
                                flex_shrink: 0.0,
                                ..default()
                            },
                            Text::new(shown.0.clone()),
                            TextLayout::no_wrap(),
                            wire_label_look(shown.1, shown.2),
                            Pickable::IGNORE,
                            ChildOf(anchor),
                        ))
                        .id();
                    WireLabel {
                        anchor,
                        text,
                        shown,
                    }
                }
            };
            diagram.drawing.wire_labels.insert(key, label);
        }
        for label in known.into_values() {
            commands.entity(label.anchor).try_despawn();
        }
    }
}

fn wire_label_look(color: Color, active: bool) -> impl Bundle {
    let color = color.to_srgba().to_u8_array();
    let mut style = InlineStyle::default();
    let color = egui::Color32::from_rgba_unmultiplied(color[0], color[1], color[2], color[3]);
    style.set("--ui-color".to_owned(), css_color(color));
    let active = if active { " active" } else { "" };
    let classes = ClassList::new(&format!("diagram-wire-label{active}"));
    (style, classes)
}

/// Show the text of the nodes' HTML through labels.
pub(super) fn copy_node_texts(
    mut commands: Commands,
    mut diagrams: Query<(&mut Diagram, &ComputedUiRenderTargetInfo)>,
    source: NodeTexts,
    rem: Res<RemSize>,
    mut visibilities: Query<&mut Visibility>,
    mut nodes: Query<&mut Node>,
    mut transforms: Query<&mut UiTransform>,
    changed: Query<Entity, ChangedNodeText>,
    parents: Query<&ChildOf>,
) {
    let mut due = HashSet::new();
    for entity in &changed {
        // The layers of pictures above a node that changed.
        due.extend(parents.iter_ancestors(entity));
    }
    for (mut diagram, target) in &mut diagrams {
        // Copying does not change the diagram, so it must not wake its readers.
        let diagram = diagram.bypass_change_detection();
        if due.contains(&diagram.drawing.pictures) {
            diagram.drawing.texts_due = 2;
        }
        if diagram.drawing.texts_due == 0 {
            continue;
        }
        diagram.drawing.texts_due -= 1;
        let screen = diagram.screen();
        let view = WorldRect::from_min_max(
            diagram.viewport.screen_to_world(screen.min, screen),
            diagram.viewport.screen_to_world(screen.max, screen),
        );
        let (zoom, ratio) = (diagram.viewport.zoom, target.scale_factor());
        let mut known = std::mem::take(&mut diagram.drawing.texts);
        for (id, shown) in &diagram.nodes {
            let (Some(body), Some(node)) = (shown.body, diagram.scene.node(*id)) else {
                continue;
            };
            let Ok((_, body_at)) = source.boxes.get(body) else {
                continue;
            };
            let to_body = body_at.affine().inverse();
            let in_view = node.rect.max.x >= view.min.x
                && node.rect.min.x <= view.max.x
                && node.rect.max.y >= view.min.y
                && node.rect.min.y <= view.max.y;
            for entity in source.children.iter_descendants(body) {
                let (Ok((text, font, color, layout)), Ok((computed, at))) =
                    (source.texts.get(entity), source.boxes.get(entity))
                else {
                    continue;
                };
                let content = computed.content_box();
                let source_px = font.font_size.eval(target.logical_size(), *rem);
                if content.size().min_element() <= 0.0 || source_px <= 0.0 {
                    continue;
                }
                if let Ok(mut visibility) = visibilities.get_mut(entity) {
                    visibility.set_if_neq(Visibility::Hidden);
                }
                let wanted = source_px * zoom;
                let font_px = (source_px * diagram.drawing.zoom_made * ratio)
                    .round()
                    .clamp(1.0, MAX_FONT_PX)
                    / ratio;
                // Whole physical pixels: a slightly wider box keeps the breaks.
                let size = content.size() / ratio * font_px / source_px;
                let width = px(((size.x * ratio).ceil() + 1.0) / ratio);
                let label = known.remove(&entity);
                let fresh = label.is_none();
                let mut label = label.unwrap_or_else(|| Label {
                    entity: commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                width,
                                ..default()
                            },
                            UiTransform::IDENTITY,
                            Visibility::Hidden,
                            Pickable::IGNORE,
                            // Its look is a copy; the page's font must not replace it.
                            Styled::Block,
                            ChildOf(diagram.drawing.labels),
                        ))
                        .id(),
                    node: *id,
                    font_px,
                    scale: 1.0,
                });
                let mut copy = commands.entity(label.entity);
                if fresh || text.is_changed() {
                    copy.insert(Text::new(text.0.clone()));
                }
                if fresh || color.is_changed() {
                    copy.insert(*color);
                }
                if fresh || layout.is_changed() {
                    copy.insert(*layout);
                }
                if fresh || font.is_changed() || label.font_px != font_px {
                    copy.insert(TextFont {
                        font_size: FontSize::Px(font_px),
                        ..(*font).clone()
                    });
                }
                label.font_px = font_px;
                // At rest the text is drawn at the size it was rasterized for.
                let resting = zoom == diagram.drawing.zoom_made && font_px * ratio < MAX_FONT_PX;
                label.scale = if resting { 1.0 } else { wanted / font_px };
                if fresh {
                    diagram.drawing.texts_due = 2;
                } else {
                    let offset =
                        to_body.transform_point2(at.transform_point2(content.center())) / ratio;
                    let center = (vec(node.rect.center()) + offset) * zoom;
                    let corner = snap(center - size * 0.5, ratio);
                    if let Ok(mut node) = nodes.get_mut(label.entity)
                        && node.width != width
                    {
                        node.width = width;
                    }
                    if let Ok(mut transform) = transforms.get_mut(label.entity) {
                        transform.set_if_neq(UiTransform {
                            translation: Val2::px(corner.x, corner.y),
                            scale: Vec2::splat(label.scale),
                            rotation: Rot2::IDENTITY,
                        });
                    }
                    if let Ok(mut visibility) = visibilities.get_mut(label.entity) {
                        let least = if shown.port_labels.contains(&entity) {
                            MIN_LEGIBLE_TEXT_PX
                        } else {
                            HIDE_LABEL_BELOW_PX
                        };
                        visibility.set_if_neq(if in_view && wanted >= least {
                            Visibility::Inherited
                        } else {
                            Visibility::Hidden
                        });
                    }
                }
                diagram.drawing.texts.insert(entity, label);
            }
        }
        for label in known.into_values() {
            commands.entity(label.entity).try_despawn();
        }
    }
}

pub(super) fn install(app: &mut App) {
    if app.get_sub_app(bevy::render::RenderApp).is_some() {
        app.add_plugins(UiMaterialPlugin::<DiagramMaterial>::default());
    } else {
        app.init_asset::<DiagramMaterial>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheets_hold_neighbours() {
        let corners = [(0.0, 0.0), (900.0, 900.0), (10.0, 5.0), (890.0, 905.0)];
        let things = corners
            .iter()
            .enumerate()
            .map(|(i, (x, y))| (vec2(*x, *y), i));
        let order = neighbours_together(things.collect());
        assert_eq!(
            order[..2].iter().sum::<usize>(),
            2,
            "the two at one corner: {order:?}"
        );
        assert!(neighbours_together::<u8>(Vec::new()).is_empty());
    }

    #[test]
    fn a_picture_with_more_shapes_than_a_material_holds_is_split() {
        let shape = line(vec![vec2(0.0, 0.0), vec2(10.0, 0.0)], Color::WHITE, 1.0).remove(0);
        let packed = pack(&vec![shape.clone(); MAX_SHAPES + 1]).unwrap();
        let counts: Vec<f32> = packed.iter().map(|(_, uniform)| uniform.header.x).collect();
        assert_eq!(counts, [MAX_SHAPES as f32, 1.0]);
        let long = DiagramShape {
            points: vec![Vec2::ZERO; MAX_POINTS + 1],
            ..shape
        };
        assert!(pack(&[long]).is_none());
    }
}
