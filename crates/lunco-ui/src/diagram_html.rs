//! The HTML of a [`Diagram`](super::diagram::Diagram)'s nodes.
//!
//! An element of the interface costs time on every frame, whether it changes or
//! not. A node's HTML is therefore mounted only to lay it out: its boxes become
//! shapes and its texts [`DrawnText`]s, which the diagram draws together with
//! those of the other nodes, and the elements are removed. They are mounted again
//! when the row, the template or the styles change, and stay while a row keeps
//! changing. A node holding more than boxes and texts (a chart, an image, a
//! control) keeps its elements.

use super::diagram::{DETAIL_ZOOM, Diagram, ShownNode};
use super::diagram_draw::{
    DiagramOutline, DiagramPicture, DiagramShape, DiagramStroke, Z_BODY, Z_BODY_BEHIND, near,
};
use super::diagram_text::DrawnText;
use super::diagram_text::HIDE_LABEL_BELOW_PX;
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::text::RemSize;
use bevy::ui::{ComputedUiRenderTargetInfo, UiGlobalTransform};
use lunco_canvas::{Pos, Rect as WorldRect};

/// Nodes whose HTML is mounted in one frame.
const MOUNTS_PER_FRAME: usize = 8;
/// Frames without a change after which HTML is laid out and styled.
const SETTLED: u8 = 3;
/// Seconds the HTML of a changed row stays, ready for the next change.
const KEEP_S: f32 = 1.0;

/// What a node's HTML looks like, and its elements while it has any.
#[derive(Default)]
pub(super) struct NodeHtml {
    /// The box holding the elements, and the template's root in it.
    pub(super) body: Option<Entity>,
    pub(super) content: Option<Entity>,
    /// The elements shown until those of `body` are laid out.
    retiring: Option<Entity>,
    /// The elements have to be mounted again.
    due: bool,
    /// The elements themselves are on screen, not only their shapes and texts.
    pub(super) live: bool,
    /// It has been laid out, so there is something to show.
    pub(super) ready: bool,
    /// Frames since the elements last changed.
    quiet: u8,
    /// Seconds left to keep the elements.
    keep: f32,
    pub(super) boxes: DiagramPicture,
    pub(super) texts: Vec<DrawnText>,
    /// What the elements cover, from the node's corner; it may be more than the node.
    area: Rect,
}

impl NodeHtml {
    /// The part of the diagram that a node with this HTML covers.
    pub(super) fn around(&self, node: WorldRect) -> WorldRect {
        let area = self.area;
        WorldRect::from_min_max(
            Pos::new(
                node.min.x + area.min.x.min(0.0),
                node.min.y + area.min.y.min(0.0),
            ),
            Pos::new(
                node.max.x.max(node.min.x + area.max.x),
                node.max.y.max(node.min.y + area.max.y),
            ),
        )
    }

    /// Forget everything, for a node that is gone or cannot be read.
    pub(super) fn clear(&mut self, commands: &mut Commands) {
        for body in [self.body, self.retiring].into_iter().flatten() {
            commands.entity(body).try_despawn();
        }
        *self = Self::default();
    }

    /// Lay the HTML out again, showing what there is until then.
    pub(super) fn renew(&mut self, commands: &mut Commands) {
        if let Some(body) = self.body.take() {
            if self.live && self.retiring.is_none() {
                self.retiring = Some(body);
            } else {
                commands.entity(body).try_despawn();
            }
        }
        (self.content, self.due, self.live) = (None, true, false);
    }

    /// The row changed, and may change again soon.
    pub(super) fn changed(&mut self) {
        if self.ready {
            self.keep = KEEP_S;
        }
    }
}

/// Mount the HTML of the nodes that need it, a few at a time.
pub(super) fn mount_nodes(mut commands: Commands, mut diagrams: Query<&mut Diagram>) {
    for mut diagram in &mut diagrams {
        // Its readers see the HTML change, not the diagram.
        let diagram = diagram.bypass_change_detection();
        // Moving the view makes the drawing stale, too.
        if !diagram.drawing.stale && !diagram.drawing.mounting {
            continue;
        }
        diagram.drawing.mounting = false;
        let zoom = diagram.viewport.zoom;
        let view = diagram.view_rect();
        let kinds = diagram.definition.as_ref().map(|shown| &shown.kinds);
        let mut mounts = 0;
        for (id, node) in &mut diagram.nodes {
            let Some(rect) = diagram.scene.node(*id).map(|node| node.rect) else {
                continue;
            };
            let wanted = node.plain.is_none()
                || (zoom >= DETAIL_ZOOM && near(node.around(rect), view, node.built));
            if wanted != node.built {
                node.built = wanted;
                node.html.clear(&mut commands);
                node.html.due = wanted;
                node.redraw();
                diagram.drawing.stale = true;
                diagram.drawing.texts.names_due = true;
            }
            if !node.html.due {
                continue;
            }
            if mounts == MOUNTS_PER_FRAME {
                diagram.drawing.mounting = true;
                continue;
            }
            node.html.due = false;
            let look = diagram.looks.get(&node.kind);
            let Some(template) = look.and_then(|look| look.template.clone()) else {
                node.html.clear(&mut commands);
                node.html.ready = true;
                node.redraw();
                diagram.drawing.stale = true;
                continue;
            };
            mounts += 1;
            diagram.drawing.mounted = true;
            let css = kinds
                .and_then(|kinds| kinds.get(&node.kind))
                .map(|kind| &kind.css);
            let mut body = commands.spawn((
                body_place(rect),
                Visibility::Hidden,
                ClassList::new(&format!("diagram-node diagram-node-{}", node.kind)),
                ZIndex(if node.behind { Z_BODY_BEHIND } else { Z_BODY }),
                Pickable::IGNORE,
                ChildOf(diagram.drawing.pictures),
            ));
            let field = |name: &str| node.fields.get(name).map(String::as_str);
            if let Some(style) = css.and_then(|css| row_style(None, css, field)) {
                body.insert(style);
            }
            let body = body.id();
            let mut state = TemplateProperties::default();
            for (name, value) in &node.fields {
                state.set(name, value);
            }
            let content = (Node::default(), HtmlNode(template), state, ChildOf(body));
            node.html.content = Some(commands.spawn(content).id());
            node.html.body = Some(body);
            node.html.quiet = 0;
        }
    }
}

pub(super) fn body_place(rect: WorldRect) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(rect.min.x),
        top: px(rect.min.y),
        width: px(rect.width()),
        height: px(rect.height()),
        ..default()
    }
}

/// What decides how an element in a node looks and where it is.
type ChangedElement = Or<(
    Changed<Text>,
    Changed<TextFont>,
    Changed<TextColor>,
    Changed<TextLayout>,
    Changed<ComputedNode>,
    Changed<BackgroundColor>,
    Changed<BorderColor>,
)>;

/// What only an element itself can show or do.
type LivePart = Or<(
    With<ImageNode>,
    With<bevy::ui_widgets::Button>,
    With<RuntimeUiHtmlInput>,
    With<BoxShadow>,
    With<BackgroundGradient>,
    With<BorderGradient>,
)>;

type Element = (
    &'static ComputedNode,
    &'static UiGlobalTransform,
    &'static Visibility,
    Option<&'static BackgroundColor>,
    Option<&'static BorderColor>,
);

type ElementText = (
    &'static Text,
    &'static TextFont,
    &'static TextColor,
    &'static TextLayout,
);

#[derive(SystemParam)]
pub(super) struct Elements<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    parts: Query<'w, 's, Element>,
    texts: Query<'w, 's, ElementText>,
    tags: Query<'w, 's, &'static Tags>,
    live: Query<'w, 's, (), LivePart>,
    built: Query<'w, 's, (), Or<(With<TemplateScope>, With<Children>)>>,
    rem: Res<'w, RemSize>,
}

/// Boxes and texts of a node's elements, in diagram units from its corner.
#[derive(Default)]
struct LaidOut {
    boxes: DiagramPicture,
    texts: Vec<DrawnText>,
    /// The elements holding the texts.
    sources: Vec<Entity>,
    area: Rect,
    /// Something is neither a box nor a text.
    live: bool,
}

impl Elements<'_, '_> {
    fn laid_out(&self, body: Entity, target: &ComputedUiRenderTargetInfo) -> Option<LaidOut> {
        let (whole, body_at, ..) = self.parts.get(body).ok()?;
        if whole.is_empty() {
            return None;
        }
        let ratio = target.scale_factor();
        let to_body = body_at.affine().inverse();
        let middle = whole.size() * 0.5;
        let mut out = LaidOut::default();
        let mut open = vec![body];
        while let Some(entity) = open.pop() {
            let Ok((computed, at, visibility, fill, border)) = self.parts.get(entity) else {
                continue;
            };
            let text = self.texts.get(entity).ok();
            // The body and the texts are hidden here, all else by its stylesheet.
            if *visibility == Visibility::Hidden && entity != body && text.is_none() {
                continue;
            }
            if let Ok(children) = self.children.get(entity) {
                open.extend(children.iter().rev());
            }
            let own_tag = |tags: &Tags| tags.tags().keys().any(|name| name != "class");
            out.live |= self.live.contains(entity) || self.tags.get(entity).is_ok_and(own_tag);
            if computed.is_empty() {
                continue;
            }
            let place = to_body * at.affine();
            let center = |local: Vec2| (place.transform_point2(local) + middle) / ratio;
            let half = computed.size() * 0.5;
            for corner in [-half, half, vec2(half.x, -half.y), vec2(-half.x, half.y)] {
                out.area = out.area.union_point(center(corner));
            }
            let fill = fill.map_or(Color::NONE, |fill| fill.0);
            match element_box(
                computed,
                center(Vec2::ZERO),
                place.x_axis,
                ratio,
                fill,
                border,
            ) {
                Some(shapes) => out.boxes.extend(shapes),
                None => out.live = true,
            }
            let Some((text, font, color, layout)) = text else {
                continue;
            };
            let content = computed.content_box();
            let source_px = font.font_size.eval(target.logical_size(), *self.rem);
            if content.size().min_element() <= 0.0 || source_px <= 0.0 || text.0.trim().is_empty() {
                continue;
            }
            out.sources.push(entity);
            out.texts.push(DrawnText {
                text: text.0.clone(),
                font: font.clone(),
                color: color.0,
                layout: *layout,
                at: center(content.center()),
                anchor: Vec2::splat(0.5),
                size: Some(content.size() / ratio),
                source_px,
                fit: None,
                turn: Rot2::IDENTITY,
                least: HIDE_LABEL_BELOW_PX,
            });
        }
        Some(out)
    }
}

/// The background and border of one element. `None` when shapes cannot show it.
fn element_box(
    computed: &ComputedNode,
    center: Vec2,
    axis: Vec2,
    ratio: f32,
    fill: Color,
    border: Option<&BorderColor>,
) -> Option<Vec<DiagramShape>> {
    let scale = axis.length() / ratio;
    let axis = axis.normalize_or(Vec2::X);
    let widths = computed.border;
    let sides = border.map_or([Color::NONE; 4], |color| {
        [color.left, color.top, color.right, color.bottom]
    });
    let edges = [
        (widths.min_inset.x, sides[0]),
        (widths.min_inset.y, sides[1]),
        (widths.max_inset.x, sides[2]),
        (widths.max_inset.y, sides[3]),
    ]
    .map(|(width, color)| {
        if color.is_fully_transparent() {
            (0.0, Color::NONE)
        } else {
            (width, color)
        }
    });
    if fill.is_fully_transparent() && edges.iter().all(|(width, _)| *width <= 0.0) {
        return Some(Vec::new());
    }
    let corners = computed.border_radius;
    let radius = corners.top_left;
    if [corners.top_right, corners.bottom_right, corners.bottom_left] != [radius; 3]
        || radius.x != radius.y
    {
        return None;
    }
    let half = computed.size() * 0.5;
    let shape = |local: Vec2, half: Vec2, radius: f32, fill: Color, stroke: (f32, Color)| {
        let turned = axis * local.x + axis.perp() * local.y;
        DiagramShape {
            outline: DiagramOutline::Box,
            points: vec![
                center + turned * scale,
                half * scale,
                axis,
                Vec2::splat(radius.max(0.0) * scale),
            ],
            fill,
            stroke: stroke.1,
            width: DiagramStroke::World(stroke.0 * scale),
            dash: None,
            speed: 0.0,
        }
    };
    if edges == [edges[0]; 4] {
        // The stroke lies on both sides of the outline, a border inside the box.
        let inset = edges[0].0 * 0.5;
        let half = half - inset;
        return Some(vec![shape(
            Vec2::ZERO,
            half,
            radius.x - inset,
            fill,
            edges[0],
        )]);
    }
    let none = (0.0, Color::NONE);
    let mut shapes = vec![shape(Vec2::ZERO, half, radius.x, fill, none)];
    for (index, (width, color)) in edges.into_iter().enumerate() {
        if width <= 0.0 {
            continue;
        }
        let thin = width * 0.5;
        let (across, size) = if index % 2 == 0 {
            (vec2(half.x - thin, 0.0), vec2(thin, half.y))
        } else {
            (vec2(0.0, half.y - thin), vec2(half.x, thin))
        };
        let local = if index < 2 { -across } else { across };
        shapes.push(shape(local, size, 0.0, color, none));
    }
    Some(shapes)
}

/// Take the look of the mounted HTML once it is laid out, and remove what is not
/// needed any more.
pub(super) fn settle_nodes(
    time: Res<Time<Real>>,
    mut commands: Commands,
    mut diagrams: Query<(&mut Diagram, &ComputedNode, &ComputedUiRenderTargetInfo)>,
    elements: Elements,
    changed: Query<Entity, ChangedElement>,
    parents: Query<&ChildOf>,
    server: Res<AssetServer>,
    templates: Query<&HtmlNode>,
) {
    // Nothing is laid out in a hidden diagram.
    if !diagrams
        .iter()
        .any(|(diagram, computed, _)| !computed.is_empty() && diagram.drawing.mounted)
    {
        return;
    }
    let mut touched = HashSet::new();
    for entity in &changed {
        touched.insert(entity);
        touched.extend(parents.iter_ancestors(entity));
    }
    for (mut diagram, computed, target) in &mut diagrams {
        if computed.is_empty() || !diagram.drawing.mounted {
            continue;
        }
        // Taking the look does not change the diagram.
        let diagram = diagram.bypass_change_detection();
        diagram.drawing.mounted = false;
        for node in diagram.nodes.values_mut() {
            let Some(body) = node.html.body else {
                continue;
            };
            diagram.drawing.mounted = true;
            let html = &mut node.html;
            html.keep -= time.delta_secs();
            html.quiet = if touched.contains(&body) {
                0
            } else {
                html.quiet.saturating_add(1)
            };
            let first = !html.live && html.quiet == SETTLED;
            // Later changes show at once.
            if first || (html.live && html.quiet <= 1) {
                let failed = |content| {
                    let template = templates.get(content);
                    template.is_ok_and(|template| server.load_state(&template.0).is_failed())
                };
                let content = html.content.filter(|content| !failed(*content));
                if first && content.is_some_and(|content| !elements.built.contains(content)) {
                    html.quiet = 0;
                    continue;
                }
                let Some(out) = elements.laid_out(body, target) else {
                    html.quiet = 0;
                    continue;
                };
                show(&mut commands, node, body, out);
                diagram.drawing.stale = true;
                diagram.drawing.texts.stale = true;
            }
            let html = &mut node.html;
            if html.ready && !html.live && html.quiet >= SETTLED && html.keep <= 0.0 {
                commands.entity(body).try_despawn();
                (html.body, html.content) = (None, None);
            }
        }
    }
}

fn show(commands: &mut Commands, node: &mut ShownNode, body: Entity, out: LaidOut) {
    let html = &mut node.html;
    if out.live {
        // Its elements show the boxes. Their texts are drawn at their size on screen.
        for source in &out.sources {
            commands.entity(*source).try_insert(Visibility::Hidden);
        }
        if !html.live {
            commands.entity(body).try_insert(Visibility::Inherited);
        }
    }
    if let Some(old) = html.retiring.take() {
        commands.entity(old).try_despawn();
    }
    (html.live, html.ready) = (out.live, true);
    html.boxes = if out.live { Vec::new() } else { out.boxes };
    (html.texts, html.area) = (out.texts, out.area);
    node.redraw();
}

/// Lay every node out again when a template, stylesheet or font was loaded or
/// changed, or an element around a diagram got other classes or variables.
pub(super) fn renew_nodes(
    mut commands: Commands,
    mut diagrams: Query<(Entity, &mut Diagram)>,
    mut templates: MessageReader<AssetEvent<HtmlTemplate>>,
    mut stylesheets: MessageReader<AssetEvent<StyleSheet>>,
    mut fonts: MessageReader<AssetEvent<Font>>,
    around: Query<(), Or<(Changed<ClassList>, Changed<InlineStyle>)>>,
    parents: Query<&ChildOf>,
) {
    let changed: HashSet<_> = templates
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
            _ => None,
        })
        .collect();
    let styled = stylesheets
        .read()
        .filter(|event| {
            matches!(
                event,
                AssetEvent::Added { .. } | AssetEvent::Modified { .. }
            )
        })
        .count()
        > 0;
    let lettered = fonts
        .read()
        .filter(|event| {
            matches!(
                event,
                AssetEvent::Added { .. } | AssetEvent::Modified { .. }
            )
        })
        .count()
        > 0;
    for (entity, mut diagram) in &mut diagrams {
        let diagram = diagram.bypass_change_detection();
        if lettered {
            diagram.drawing.texts.forget(&mut commands);
        }
        let all = styled
            || lettered
            || parents
                .iter_ancestors(entity)
                .chain([entity])
                .any(|entity| around.contains(entity));
        if !all && changed.is_empty() {
            continue;
        }
        for node in diagram.nodes.values_mut().filter(|node| node.built) {
            let look = diagram.looks.get(&node.kind);
            let template = look.and_then(|look| look.template.as_ref());
            if template.is_some_and(|template| all || changed.contains(&template.id())) {
                node.html.renew(&mut commands);
                diagram.drawing.mounting = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_near_while_html_larger_than_itself_is() {
        let frame = NodeHtml {
            area: Rect::new(0.0, 0.0, 300.0, 500.0),
            ..default()
        };
        let title = WorldRect::from_min_max(Pos::new(100.0, 0.0), Pos::new(400.0, 40.0));
        let view = WorldRect::from_min_max(Pos::new(0.0, 400.0), Pos::new(600.0, 700.0));
        assert!(!near(title, view, true));
        assert!(near(frame.around(title), view, false));
        assert_eq!(NodeHtml::default().around(title), title);
    }
}
