//! Draws a [`Diagram`](super::diagram::Diagram): boxes, icons and wires from
//! their geometry by one shader.
//!
//! Two layers follow the view. `pictures` is scaled with the zoom and holds
//! the shapes and the HTML that stays mounted; the other is only moved and holds
//! the text, so panning and zooming rebuild nothing. The shapes of neighbours
//! share a sheet, which is one element of the interface and is made again only
//! when one of its pictures changes or moves.

use super::diagram::{DETAIL_ZOOM, Diagram, ShownLink};
use super::diagram_owner::{RuntimeUiPictureImage, turned};
use super::diagram_text::Texts;
use super::images::ImageAddress;
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use bevy::ui::{ComputedUiRenderTargetInfo, LayoutConfig, UiTransform, Val2};
use bevy::ui_render::prelude::{MaterialNode, UiMaterial, UiMaterialPlugin};
use lunco_canvas::{
    Edge, EdgeId, NodeId, Pos, Rect as WorldRect, Scene, SelectItem, Tool, tool::ToolPreview,
};
use std::sync::Arc;

const SHADER: &str = "shaders/runtime_ui_diagram.wesl";
const MAX_SHAPES: usize = 64;
pub(super) const MAX_POINTS: usize = 256;
/// Corner radius of the plain box of a node, in diagram units.
const BOX_RADIUS: f32 = 6.0;
/// Logical pixels kept free around a picture for its strokes.
const MARGIN_PX: f32 = 4.0;
/// Seconds the zoom rests before text is rasterized at its new size.
const ZOOM_REST_S: f32 = 0.12;
/// Zoom change beyond which text and margins follow at once.
const ZOOM_DRIFT: f32 = 1.5;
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
/// Length and distance of the marks that move along a wire, in logical pixels,
/// their speed in logical pixels per second, and their width beside the wire's.
const FLOW_DASH: Vec2 = vec2(5.0, 11.0);
const FLOW_SPEED: f32 = 36.0;
const FLOW_WIDTH: f32 = 2.5;
/// Straight pieces for each piece of a smooth wire, and at most for all.
const SMOOTH_PIECES: usize = 16;
const SMOOTH_POINTS: usize = 240;
/// Side of the handles of a selected wire, in logical pixels.
const HANDLE_PX: f32 = 7.0;
/// Radius of the ring around a port that a new wire may end at.
const MATCH_RADIUS: f32 = 8.0;

/// The order in which a diagram is drawn. Sheets of a layer are numbered on.
const SHEETS: i32 = 100_000;
const Z_PLAIN: i32 = 0;
const Z_BEHIND: i32 = SHEETS;
pub(super) const Z_BODY_BEHIND: i32 = 2 * SHEETS;
const Z_BEHIND_ICONS: i32 = 3 * SHEETS;
const Z_WIRES: i32 = 4 * SHEETS;
const Z_NODES: i32 = 5 * SHEETS;
pub(super) const Z_BODY: i32 = 6 * SHEETS;
const Z_ICONS: i32 = 7 * SHEETS;
const Z_MARKS: i32 = 8 * SHEETS;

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
    /// How fast the dashes move along the line, in logical pixels per second.
    pub speed: f32,
}

impl DiagramShape {
    fn moved(&self, by: Vec2) -> Self {
        let mut shape = self.clone();
        let places = match shape.outline {
            DiagramOutline::Line | DiagramOutline::Polygon => shape.points.len(),
            DiagramOutline::Box | DiagramOutline::Ellipse => 1,
        };
        for point in &mut shape.points[..places] {
            *point += by;
        }
        shape
    }

    pub(super) fn bounds(&self) -> Rect {
        match self.outline {
            DiagramOutline::Line | DiagramOutline::Polygon => self
                .points
                .iter()
                .fold(Rect::EMPTY, |rect, p| rect.union_point(*p)),
            DiagramOutline::Box | DiagramOutline::Ellipse => {
                let half = turned(self.points[1], self.points[2]);
                Rect::from_center_half_size(self.points[0], half)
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
                (DiagramOutline::Line, dash) => {
                    dash.unwrap_or_default().extend(shape.speed).extend(0.0)
                }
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

type Made = (Rect, DiagramMaterial);

#[derive(Clone, Copy, PartialEq)]
struct WireLook {
    color: Color,
    width_px: f32,
    arrow: bool,
    dash: Option<Vec2>,
    smooth: bool,
    /// Something moves along it, or back.
    flow: Option<bool>,
}

/// A wire's path, look and picture.
struct Wire {
    points: Vec<Vec2>,
    look: WireLook,
    picture: Arc<DiagramPicture>,
    /// It is on screen or close to it.
    near: bool,
}

impl Wire {
    fn new(points: Vec<Vec2>, look: WireLook) -> Self {
        let picture = Arc::new(wire_picture(&points, look));
        Self {
            points,
            look,
            picture,
            near: false,
        }
    }

    fn placed(&self) -> Placed {
        Placed {
            picture: self.picture.clone(),
            corner: Vec2::ZERO,
        }
    }
}

/// A picture somewhere in the diagram.
#[derive(Clone)]
struct Placed {
    picture: Arc<DiagramPicture>,
    corner: Vec2,
}

impl PartialEq for Placed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.picture, &other.picture) && self.corner == other.corner
    }
}

/// An element with a material, and the part of the diagram it covers.
struct Quad {
    entity: Entity,
    area: Rect,
    material: Handle<DiagramMaterial>,
}

/// Pictures of neighbours drawn together, in their order.
struct Sheet {
    parts: Vec<Placed>,
    quads: Vec<Quad>,
}

/// What a diagram has drawn.
pub(super) struct Drawing {
    /// Layer scaled with the zoom.
    pub(super) pictures: Entity,
    /// Layer only moved.
    labels: Entity,
    pub(super) texts: Texts,
    band: Entity,
    wires: HashMap<EdgeId, Wire>,
    links: Vec<Wire>,
    /// The sheets of each layer, by its place in the drawing order.
    sheets: BTreeMap<i32, Vec<Sheet>>,
    /// The nodes, neighbours together. Empty when to be found.
    pub(super) order: Vec<NodeId>,
    ghost: Vec<Quad>,
    /// Frames around the selected nodes.
    marks: Vec<(Entity, WorldRect, f32)>,
    pub(super) size: Vec2,
    pixel_ratio: f32,
    /// The zoom that text sizes and margins were made for.
    zoom_made: f32,
    zoom_seen: f32,
    zoom_rest: f32,
    fitted: bool,
    /// Something other than the view changed.
    pub(super) stale: bool,
    /// Nodes wait for their HTML to be mounted.
    pub(super) mounting: bool,
    /// Nodes have elements.
    pub(super) mounted: bool,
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
            texts: Texts::new(labels),
            band,
            wires: default(),
            links: default(),
            sheets: default(),
            order: default(),
            ghost: default(),
            marks: default(),
            size: Vec2::ZERO,
            pixel_ratio: 1.0,
            zoom_made: 0.0,
            zoom_seen: 0.0,
            zoom_rest: 0.0,
            fitted: false,
            stale: true,
            mounting: false,
            mounted: false,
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

    /// The zoom that texts are rasterized for.
    pub(super) fn zoom_made(&self) -> f32 {
        self.zoom_made
    }

    /// Physical pixels per logical pixel.
    pub(super) fn pixel_ratio(&self) -> f32 {
        self.pixel_ratio
    }
}

#[derive(SystemParam)]
pub(super) struct DiagramPainter<'w, 's> {
    commands: Commands<'w, 's>,
    materials: ResMut<'w, Assets<DiagramMaterial>>,
}

fn quad_node(area: Rect) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(area.min.x),
        top: px(area.min.y),
        width: px(area.width()),
        height: px(area.height()),
        ..default()
    }
}

impl DiagramPainter<'_, '_> {
    fn spawn(&mut self, packed: Vec<Made>, parent: Entity, order: i32) -> Vec<Quad> {
        let quads = packed.into_iter().map(|(area, material)| {
            let material = self.materials.add(material);
            let quad = self.commands.spawn((
                quad_node(area),
                MaterialNode(material.clone()),
                ZIndex(order),
                Pickable::IGNORE,
                Styled::Block,
                ChildOf(parent),
            ));
            Quad {
                entity: quad.id(),
                area,
                material,
            }
        });
        quads.collect()
    }

    fn image(
        &mut self,
        image: &RuntimeUiPictureImage,
        corner: Vec2,
        order: i32,
        parent: Entity,
    ) -> Entity {
        let start = corner + image.center - image.half;
        let element = self.commands.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(start.x),
                top: px(start.y),
                width: px(image.half.x * 2.0),
                height: px(image.half.y * 2.0),
                ..default()
            },
            UiTransform::from_rotation(Rot2::from_sin_cos(image.axis.y, image.axis.x)),
            ImageNode::default(),
            ImageAddress(image.address.clone()),
            Styled::Block,
            ZIndex(order),
            Pickable::IGNORE,
            ChildOf(parent),
        ));
        element.id()
    }

    fn clear(&mut self, quads: impl IntoIterator<Item = Quad>) {
        for quad in quads {
            self.commands.entity(quad.entity).try_despawn();
        }
    }

    /// Materials for a picture, with `margin` world units around it.
    fn make(picture: &[DiagramShape], margin: f32, pixel_ratio: f32) -> Vec<Made> {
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
                (area, DiagramMaterial { picture })
            })
            .collect()
    }

    /// Draw the pictures in sheets, changing only those that differ. The elements
    /// of a changed sheet stay: a new one costs a layout of the whole surface.
    fn sheets(
        &mut self,
        sheets: &mut Vec<Sheet>,
        parts: &[Placed],
        margin: f32,
        pixel_ratio: f32,
        parent: Entity,
        order: i32,
    ) {
        let mut count = 0;
        for parts in sheet_parts(parts) {
            let index = count;
            count += 1;
            if sheets.get(index).is_some_and(|sheet| sheet.parts == parts) {
                continue;
            }
            let shapes: DiagramPicture = parts
                .iter()
                .flat_map(|part| part.picture.iter().map(|shape| shape.moved(part.corner)))
                .collect();
            let mut made = Self::make(&shapes, margin, pixel_ratio);
            if index == sheets.len() {
                sheets.push(Sheet {
                    parts: Vec::new(),
                    quads: Vec::new(),
                });
            }
            let sheet = &mut sheets[index];
            sheet.parts = parts.to_vec();
            let surplus = made.len().min(sheet.quads.len());
            self.clear(sheet.quads.drain(surplus..));
            let new = made.split_off(surplus);
            for (quad, (area, material)) in sheet.quads.iter_mut().zip(made) {
                if quad.area != area {
                    quad.area = area;
                    let node = quad_node(area);
                    self.commands.entity(quad.entity).insert(node);
                }
                if let Some(mut known) = self.materials.get_mut(&quad.material) {
                    *known = material;
                }
            }
            let new = self.spawn(new, parent, order + index as i32);
            sheet.quads.extend(new);
        }
        for sheet in sheets.drain(count.min(sheets.len())..) {
            self.clear(sheet.quads);
        }
    }
}

/// Split pictures into runs that fit one material each. A picture stays whole,
/// so what it covers is drawn before it.
fn sheet_parts(parts: &[Placed]) -> Vec<&[Placed]> {
    let mut sheets = Vec::new();
    let (mut start, mut shapes, mut points) = (0, 0, 0);
    for (index, part) in parts.iter().enumerate() {
        let more = part
            .picture
            .iter()
            .map(|shape| shape.points.len())
            .sum::<usize>();
        if index > start && (shapes + part.picture.len() > MAX_SHAPES || points + more > MAX_POINTS)
        {
            sheets.push(&parts[start..index]);
            (start, shapes, points) = (index, 0, 0);
        }
        shapes += part.picture.len();
        points += more;
    }
    if start < parts.len() {
        sheets.push(&parts[start..]);
    }
    sheets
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

/// The box that stands for a node of this size.
pub(super) fn plain_box(size: Vec2, color: Color) -> DiagramPicture {
    vec![DiagramShape {
        outline: DiagramOutline::Box,
        points: vec![size * 0.5, size * 0.5, Vec2::X, Vec2::splat(BOX_RADIUS)],
        fill: color,
        stroke: Color::NONE,
        width: DiagramStroke::World(0.0),
        dash: None,
        speed: 0.0,
    }]
}

/// A curve through the points, in short straight pieces.
fn smooth(points: &[Vec2]) -> Vec<Vec2> {
    let pieces = points.len().saturating_sub(1);
    if !(2..=SMOOTH_POINTS / 2).contains(&pieces) {
        return points.to_vec();
    }
    let steps = SMOOTH_PIECES.min(SMOOTH_POINTS / pieces);
    let at = |index: isize| points[index.clamp(0, pieces as isize) as usize];
    let mut curve = vec![points[0]];
    for piece in 0..pieces as isize {
        // A Catmull-Rom spline.
        let [before, from, to, after] = [-1, 0, 1, 2].map(|step| at(piece + step));
        curve.extend((1..=steps).map(|step| {
            let t = step as f32 / steps as f32;
            0.5 * (2.0 * from
                + (to - before) * t
                + (2.0 * before - 5.0 * from + 4.0 * to - after) * t * t
                + (3.0 * from - before - 3.0 * to + after) * t * t * t)
        }));
    }
    curve
}

fn wire_picture(points: &[Vec2], look: WireLook) -> DiagramPicture {
    let path = if look.smooth {
        smooth(points)
    } else {
        points.to_vec()
    };
    let mut picture = line(path, look.color, look.width_px);
    picture[0].dash = look.dash;
    if let Some(forward) = look.flow {
        let mut marks = picture[0].clone();
        marks.width = DiagramStroke::Pixels(look.width_px * FLOW_WIDTH);
        marks.dash = Some(FLOW_DASH);
        marks.speed = if forward { FLOW_SPEED } else { -FLOW_SPEED };
        picture.push(marks);
    }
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
            speed: 0.0,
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
        speed: 0.0,
    }]
}

/// A place the user can drag, full or hollow.
fn handle(at: Vec2, color: Color, full: bool, zoom: f32) -> DiagramShape {
    DiagramShape {
        outline: DiagramOutline::Box,
        points: vec![at, Vec2::splat(HANDLE_PX / zoom * 0.5), Vec2::X, Vec2::ZERO],
        fill: if full { color } else { Color::NONE },
        stroke: color,
        width: DiagramStroke::Pixels(1.5),
        dash: None,
        speed: 0.0,
    }
}

/// The handles of a selected wire: full where it bends, and hollow in the middle
/// of the pieces between.
fn wire_handles(points: &[Vec2], color: Color, zoom: f32) -> DiagramPicture {
    let bends = points.iter().skip(1).rev().skip(1);
    let pieces = points.windows(2).filter(|piece| {
        // The tool takes no shorter one either.
        piece[0].distance(piece[1]) > HANDLE_PX * 1.5 / zoom
    });
    let middles = pieces.map(|piece| handle((piece[0] + piece[1]) * 0.5, color, false, zoom));
    let bends = bends.map(|at| handle(*at, color, true, zoom));
    bends.chain(middles).collect()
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
        let screen = diagram.screen();
        if !diagram.drawing.fitted
            && let Some(bounds) = diagram.bounds()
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
            let sheets = std::mem::take(&mut drawing.sheets).into_values().flatten();
            painter.clear(sheets.flat_map(|sheet| sheet.quads));
        }
        let margin = MARGIN_PX * ZOOM_DRIFT / drawing.zoom_made;

        let mut layers: BTreeMap<i32, Vec<Placed>> = default();
        if drawing.order.is_empty() {
            let placed = diagram.scene.nodes();
            let placed = placed.map(|(id, node)| (vec(node.rect.center()), *id));
            drawing.order = neighbours_together(placed.collect());
        }
        for id in &drawing.order {
            let (Some(rect), Some(shown)) = (
                diagram.scene.node(*id).map(|node| node.rect),
                diagram.nodes.get_mut(id),
            ) else {
                continue;
            };
            let corner = vec(rect.min);
            if shown.corner != corner {
                shown.corner = corner;
                shown.images.stale = true;
                drawing.texts.stale = true;
                if let Some(body) = shown.html.body
                    && let Ok(mut node) = nodes.get_mut(body)
                {
                    (node.left, node.top) = (px(corner.x), px(corner.y));
                }
            }
            shown.near = near(shown.around(rect), view, shown.near);
            let pictured = shown.near && shown.html.ready;
            if !pictured && !shown.images.elements.is_empty() {
                shown.images.clear(&mut painter.commands);
            }
            if pictured && shown.images.stale {
                shown.images.clear(&mut painter.commands);
                shown.images.stale = false;
                let layer = if shown.behind { Z_BODY_BEHIND } else { Z_BODY };
                let wanted = shown.images.wanted.iter();
                let elements =
                    wanted.map(|image| painter.image(image, corner, layer, drawing.pictures));
                shown.images.elements = elements.collect();
            }
            if !shown.near {
                continue;
            }
            let mut place = |layer: i32, picture: &Arc<DiagramPicture>| {
                let picture = picture.clone();
                layers
                    .entry(layer)
                    .or_default()
                    .push(Placed { picture, corner });
            };
            if let Some(plain) = &shown.plain {
                place(Z_PLAIN, plain);
            }
            if !shown.html.ready {
                continue;
            }
            let layer = match (shown.behind, shown.html.live) {
                (true, false) => Z_BEHIND,
                (true, true) => Z_BEHIND_ICONS,
                (false, false) => Z_NODES,
                (false, true) => Z_ICONS,
            };
            place(layer, shown.picture());
        }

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
        let look = |color: Color, emphasized: bool, arrow: bool| WireLook {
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
            dash: None,
            smooth: false,
            flow: None,
        };
        let mut known = std::mem::take(&mut drawing.wires);
        let mut placed = Vec::new();
        let mut on_top = Vec::new();
        // Where the selection can be dragged.
        let selected = diagram.selection.nodes().into_iter();
        let sized = selected.filter_map(|id| diagram.scene.node(id));
        let sized = sized.filter(|node| node.resizable);
        let mut handles: DiagramPicture = sized
            .map(|node| handle(vec(node.rect.max), highlight, true, zoom))
            .collect();
        let far = zoom < DETAIL_ZOOM && diagram.scene.edge_count() > MAX_SHAPES;
        for (id, edge) in diagram.scene.edges() {
            let (Some(shown), Some(points)) =
                (diagram.wires.get(id), edge_points(&diagram.scene, edge))
            else {
                continue;
            };
            let emphasized =
                diagram.selection.contains(SelectItem::Edge(*id)) || (tracing && traced(edge));
            let look = look(shown.color, emphasized, shown.arrow && !far);
            let look = WireLook {
                width_px: look.width_px * shown.width,
                smooth: shown.smooth,
                flow: diagram.flows.get(&shown.key).copied().filter(|_| !far),
                ..look
            };
            let points: Vec<_> = points.into_iter().map(vec).collect();
            if diagram.bends && diagram.selection.contains(SelectItem::Edge(*id)) {
                handles.extend(wire_handles(&points, highlight, zoom));
            }
            let mut wire = match known.remove(id) {
                Some(wire) if wire.points == points && wire.look == look => wire,
                old => {
                    drawing.texts.wires_stale |= old.is_none_or(|old| old.points != points);
                    Wire::new(points, look)
                }
            };
            let around = Rect::from_corners(wire.points[0], wire.points[0]);
            let around = wire
                .points
                .iter()
                .fold(around, |all, point| all.union_point(*point));
            let around = WorldRect::from_min_max(
                Pos::new(around.min.x, around.min.y),
                Pos::new(around.max.x, around.max.y),
            );
            wire.near = near(around, view, wire.near);
            if wire.near && emphasized {
                on_top.push(wire.placed());
            } else if wire.near {
                let middle = wire.points.iter().sum::<Vec2>() / wire.points.len() as f32;
                placed.push((middle, wire.placed()));
            }
            drawing.wires.insert(*id, wire);
        }
        drawing.texts.wires_stale |= !known.is_empty();
        let mut wires = neighbours_together(placed);
        wires.extend(on_top);

        let mut known = std::mem::take(&mut drawing.links).into_iter();
        for link in &diagram.links {
            let Some(points) = link_points(&diagram.scene, link) else {
                continue;
            };
            let look = WireLook {
                dash: Some(LINK_DASH),
                ..look(link.color, false, link.arrow)
            };
            let points = points.map(vec).to_vec();
            let wire = match known.next() {
                Some(wire) if wire.points == points && wire.look == look => wire,
                _ => {
                    drawing.texts.wires_stale = true;
                    Wire::new(points, look)
                }
            };
            wires.push(wire.placed());
            drawing.links.push(wire);
        }
        drawing.texts.wires_stale |= known.next().is_some();
        layers.insert(Z_WIRES, wires);
        for layer in drawing.sheets.keys() {
            layers.entry(*layer).or_default();
        }
        for (layer, parts) in &layers {
            let sheets = drawing.sheets.entry(*layer).or_default();
            painter.sheets(sheets, parts, margin, ratio, drawing.pictures, *layer);
        }

        // The wire being drawn, selection frames and the rubber band.
        painter.clear(drawing.ghost.drain(..));
        if !handles.is_empty() {
            let made = DiagramPainter::make(&handles, margin, ratio);
            let handles = painter.spawn(made, drawing.pictures, Z_MARKS);
            drawing.ghost.extend(handles);
        }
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
            let made = DiagramPainter::make(&line(points, highlight, WIRE_PX), margin, ratio);
            let wire = painter.spawn(made, drawing.pictures, Z_MARKS);
            drawing.ghost.extend(wire);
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
                    speed: 0.0,
                })
                .collect();
            let made = DiagramPainter::make(&rings, margin, ratio);
            let rings = painter.spawn(made, drawing.pictures, Z_MARKS);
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
                    ZIndex(Z_MARKS),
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

pub(super) fn snap(at: Vec2, ratio: f32) -> Vec2 {
    (at * ratio).round() / ratio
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
    fn a_sheet_holds_whole_pictures() {
        let shape = line(vec![vec2(0.0, 0.0), vec2(10.0, 0.0)], Color::WHITE, 1.0).remove(0);
        let part = |shapes: usize| Placed {
            picture: Arc::new(vec![shape.clone(); shapes]),
            corner: vec2(5.0, 0.0),
        };
        let parts = [part(40), part(20), part(10), part(MAX_SHAPES + 1), part(1)];
        let sheets = sheet_parts(&parts);
        let counts: Vec<usize> = sheets.iter().map(|sheet| sheet.len()).collect();
        assert_eq!(counts, [2, 1, 1, 1]);
        assert!(sheet_parts(&[]).is_empty());
        assert_eq!(
            shape.moved(vec2(5.0, 1.0)).points,
            [vec2(5.0, 1.0), vec2(15.0, 1.0)]
        );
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
