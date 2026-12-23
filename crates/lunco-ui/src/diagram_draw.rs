//! Draws a [`Diagram`](super::diagram::Diagram): icons and wires from their
//! geometry by one shader, and the text of the nodes' HTML.
//!
//! Two layers follow the view. `pictures` is scaled with the zoom and holds
//! wires, node HTML and icons; `labels` is only moved and holds the text, so
//! panning and zooming rebuild nothing. Text inside node HTML is laid out
//! there, hidden, and shown by a copy in `labels` whose font is rasterized at
//! its size on screen once the zoom rests.

use super::diagram::Diagram;
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use bevy::text::{FontSize, RemSize};
use bevy::ui::{ComputedUiRenderTargetInfo, LayoutConfig, UiGlobalTransform, UiTransform, Val2};
use bevy::ui_render::prelude::{MaterialNode, UiMaterial, UiMaterialPlugin};
use lunco_canvas::{EdgeId, HIDE_LABEL_BELOW_PX, NodeId, Pos, SelectItem, Tool, tool::ToolPreview};
use std::sync::Arc;

const SHADER: &str = "shaders/runtime_ui_diagram.wesl";
const MAX_SHAPES: usize = 32;
pub(super) const MAX_POINTS: usize = 256;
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DiagramOutline {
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
pub(super) enum DiagramStroke {
    /// Scales with the diagram, but never thinner than a hairline.
    World(f32),
    /// Logical pixels at every zoom.
    Pixels(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DiagramShape {
    pub(super) outline: DiagramOutline,
    pub(super) points: Vec<Vec2>,
    pub(super) fill: Color,
    pub(super) stroke: Color,
    pub(super) width: DiagramStroke,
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
            fill: shape.fill.to_linear().to_vec4(),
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

struct Wire {
    points: Vec<Vec2>,
    color: Color,
    width_px: f32,
    quads: Vec<Quad>,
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

/// What a diagram has drawn.
pub(super) struct Drawing {
    /// Layer scaled with the zoom.
    pub(super) pictures: Entity,
    /// Layer only moved.
    labels: Entity,
    band: Entity,
    icons: HashMap<NodeId, Icon>,
    wires: HashMap<EdgeId, Wire>,
    ghost: Vec<Quad>,
    marks: Vec<Entity>,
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
        }
    }

    /// Fit the view to the diagram at the next drawing.
    pub(super) fn refit(&mut self) {
        (self.fitted, self.stale) = (false, true);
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
}

fn line(points: Vec<Vec2>, color: Color, width_px: f32) -> DiagramPicture {
    vec![DiagramShape {
        outline: DiagramOutline::Line,
        points,
        fill: Color::NONE,
        stroke: color,
        width: DiagramStroke::Pixels(width_px),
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
        let screen = diagram.screen();
        if !diagram.drawing.fitted
            && let Some(bounds) = diagram.scene.bounds()
        {
            let (center, zoom) = diagram.viewport.fit_values(bounds, screen, FIT_MARGIN_PX);
            diagram.viewport.snap_to(center, zoom);
            diagram.drawing.fitted = true;
        }
        let zoom = diagram.viewport.zoom;
        let highlight = theme
            .as_deref()
            .map_or(Color::WHITE, |theme| bevy_color(theme.tokens.accent));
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
        }
        let margin = MARGIN_PX * ZOOM_DRIFT / drawing.zoom_made;

        let mut shared: HashMap<*const DiagramPicture, Vec<Made>> = default();
        let mut icons = std::mem::take(&mut drawing.icons);
        for (id, node) in diagram.scene.nodes() {
            let corner = vec(node.rect.min);
            let Some(shown) = diagram.nodes.get(id) else {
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
                        quads: painter.spawn(made, corner, drawing.pictures, 3),
                    }
                }
            };
            drawing.icons.insert(*id, icon);
        }
        painter.clear(icons.into_values().flat_map(|icon| icon.quads));

        let mut wires = std::mem::take(&mut drawing.wires);
        for (id, edge) in diagram.scene.edges() {
            let (Some(shown), Some((from, to))) = (
                diagram.wires.get(id),
                diagram.scene.edge_endpoint_positions(edge),
            ) else {
                continue;
            };
            let points: Vec<Vec2> = std::iter::once(from)
                .chain(edge.waypoints.iter().copied())
                .chain([to])
                .map(vec)
                .collect();
            let (color, width_px) = if diagram.selection.contains(SelectItem::Edge(*id)) {
                (highlight, SELECTED_WIRE_PX)
            } else {
                (shown.color, WIRE_PX)
            };
            let wire = match wires.remove(id) {
                Some(wire)
                    if wire.points == points
                        && wire.color == color
                        && wire.width_px == width_px =>
                {
                    wire
                }
                replaced => {
                    painter.clear(replaced.into_iter().flat_map(|wire| wire.quads));
                    let made = painter.make(&line(points.clone(), color, width_px), margin, ratio);
                    Wire {
                        points,
                        color,
                        width_px,
                        quads: painter.spawn(&made, Vec2::ZERO, drawing.pictures, 1),
                    }
                }
            };
            drawing.wires.insert(*id, wire);
        }
        painter.clear(wires.into_values().flat_map(|wire| wire.quads));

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
        for mark in drawing.marks.drain(..) {
            painter.commands.entity(mark).try_despawn();
        }
        for id in diagram.selection.nodes() {
            if let Some(node) = diagram.scene.node(id) {
                let gap = 2.0 / zoom;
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
                drawing.marks.push(mark.id());
            }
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

/// Show the text of the nodes' HTML through labels.
pub(super) fn copy_node_texts(
    mut commands: Commands,
    mut diagrams: Query<(&mut Diagram, &ComputedUiRenderTargetInfo)>,
    source: NodeTexts,
    rem: Res<RemSize>,
    mut visibilities: Query<&mut Visibility>,
    mut nodes: Query<&mut Node>,
    mut transforms: Query<&mut UiTransform>,
) {
    for (mut diagram, target) in &mut diagrams {
        // Copying does not change the diagram, so it must not wake its readers.
        let diagram = diagram.bypass_change_detection();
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
                if !fresh {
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
                        visibility.set_if_neq(if wanted >= HIDE_LABEL_BELOW_PX {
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
