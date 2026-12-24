//! How components, their ports, diagram texts and the class's own drawing look
//! in the HTML diagram. A picture starts at its node's corner and is in diagram
//! units.

use std::collections::HashMap;

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_canvas::{Node as SceneNode, PortDir, port_edge_dir};
use lunco_modelica_ast::annotations::{CoordinateSystem, Extent, GraphicItem, Icon};
use lunco_modelica_icon_ui::{IconInstance, IconOrientation, TextSubstitution, icon_picture};
use lunco_modelica_index::index::ClassResolutionState;
use lunco_theme::{ModelicaIconPalette, Theme};
use lunco_ui::{
    DiagramOutline, DiagramShape, DiagramStroke, RuntimeUiPicture, RuntimeUiPictureText,
};

use super::node::IconNodeData;
use crate::ui::text_node::TextNodeData;

/// Opacity of a component that is only there under a condition.
const CONDITIONAL_OPACITY: f32 = 0.4;
/// Corner radius of the cards and dashed frames, relative to their height.
const CORNER: f32 = 0.08;
/// Half the size of the mark of a port whose connector has no icon.
const PORT_MARK: f32 = 0.6;
/// Dashes of the frame around a partial or expandable class, in logical pixels.
const FRAME_DASH: Vec2 = Vec2::new(5.0, 3.0);

/// What every picture of one publication is made with.
pub(super) struct Look<'a> {
    pub theme: &'a Theme,
    pub palette: ModelicaIconPalette,
    /// Values of the shown run, by their path from the shown class.
    pub values: &'a HashMap<String, f64>,
    /// Logical pixels per diagram unit, where components large enough on screen
    /// show their own diagram.
    pub zoom: Option<f32>,
}

impl Look<'_> {
    pub(super) fn at_zoom(&self, zoom: f32) -> Self {
        Self {
            theme: self.theme,
            palette: self.palette.clone(),
            values: self.values,
            zoom: Some(zoom),
        }
    }
}

pub(super) fn color(color: egui::Color32) -> Color {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    Color::srgba_u8(r, g, b, a)
}

pub(super) fn shape(
    outline: DiagramOutline,
    points: Vec<Vec2>,
    stroke: Color,
    px: f32,
) -> DiagramShape {
    DiagramShape {
        outline,
        points,
        fill: Color::NONE,
        stroke,
        width: DiagramStroke::Pixels(px),
        dash: None,
        speed: 0.0,
    }
}

/// A box over the whole node.
pub(super) fn card(size: Vec2, radius: f32, fill: Color, stroke: Color, px: f32) -> DiagramShape {
    let half = size * 0.5;
    let radius = Vec2::splat(radius);
    let mut card = shape(
        DiagramOutline::Box,
        vec![half, half, Vec2::X, radius],
        stroke,
        px,
    );
    card.fill = fill;
    card
}

fn dashed_frame(size: Vec2, stroke: Color, px: f32) -> DiagramShape {
    let corners = [
        Vec2::ZERO,
        vec2(size.x, 0.0),
        size,
        vec2(0.0, size.y),
        Vec2::ZERO,
    ];
    let mut frame = shape(DiagramOutline::Line, corners.to_vec(), stroke, px);
    frame.dash = Some(FRAME_DASH);
    frame
}

/// Two lines of text in a card.
fn labelled(
    size: Vec2,
    [title, detail]: [&str; 2],
    [accent, fill, text]: [Color; 3],
) -> RuntimeUiPicture {
    let line = |words: &str, color, at: f32, font: f32| RuntimeUiPictureText {
        text: words.to_owned(),
        color,
        center: vec2(size.x * 0.5, size.y * at),
        justify: Justify::Center,
        axis: Vec2::X,
        font: size.y * font,
        width: Some(size.x * 0.9),
    };
    let texts = [
        line(title, accent, 0.36, 0.2),
        line(detail, text, 0.66, 0.15),
    ];
    RuntimeUiPicture {
        size,
        shapes: vec![card(size, size.y * CORNER, fill, accent, 1.5)],
        texts: texts
            .into_iter()
            .filter(|line| !line.text.is_empty())
            .collect(),
        images: Vec::new(),
    }
}

pub(super) fn add(picture: &mut RuntimeUiPicture, part: RuntimeUiPicture) {
    picture.shapes.extend(part.shapes);
    picture.texts.extend(part.texts);
    picture.images.extend(part.images);
}

/// Whether the icon follows the values of a run.
pub(super) fn follows_values(graphics: &[GraphicItem]) -> bool {
    graphics.iter().any(|item| match item {
        GraphicItem::Rectangle(rectangle) => rectangle.extent_dynamic.is_some(),
        GraphicItem::Text(text) => text.text_string_dynamic.is_some(),
        _ => false,
    })
}

pub(super) fn is_live(data: &IconNodeData) -> bool {
    let icon = data.icon_graphics.as_ref();
    icon.is_some_and(|icon| follows_values(&icon.graphics))
}

/// What the parts of an icon that follow values show.
#[derive(PartialEq)]
pub(super) struct LiveParts {
    texts: Vec<Option<String>>,
    extents: Vec<Option<Extent>>,
}

/// `None` for a component that shows more than its icon.
pub(super) fn live_parts(data: &IconNodeData, look: &Look) -> Option<LiveParts> {
    if data.semantic.is_some() {
        return None;
    }
    let icon = data.icon_graphics.as_ref()?;
    let value = |name: &str| scoped_value(look.values, &data.value_instance, name);
    let (mut texts, mut extents) = (Vec::new(), Vec::new());
    for item in &icon.graphics {
        match item {
            GraphicItem::Rectangle(rectangle) => {
                let extent = rectangle.extent_dynamic.as_ref();
                extents.extend(extent.map(|extent| extent.eval(&value)));
            }
            GraphicItem::Text(text) => {
                let text = text.text_string_dynamic.as_ref();
                texts.extend(text.map(|text| Some(text.eval(&value)?.to_display())));
            }
            _ => {}
        }
    }
    Some(LiveParts { texts, extents })
}

/// A component's icon with the connectors at its ports.
pub(super) fn component(node: &SceneNode, data: &IconNodeData, look: &Look) -> RuntimeUiPicture {
    let tokens = &look.theme.tokens;
    let size = vec2(node.rect.width(), node.rect.height());
    let fill = color(look.theme.schematic.canvas_card);
    let subdued = color(tokens.text_subdued);
    if let Some(inside) = data
        .semantic
        .as_ref()
        .and_then(|own| own.picture(node, data, look))
    {
        return inside;
    }
    let trouble = match data.resolution {
        ClassResolutionState::Resolved => None,
        ClassResolutionState::Loading => Some(("Loading class", tokens.warning)),
        ClassResolutionState::Missing => Some(("Missing class", tokens.error)),
    };
    if let Some((title, accent)) = trouble {
        let detail = data.resolution_message.as_deref().unwrap_or_default();
        return labelled(size, [title, detail], [color(accent), fill, subdued]);
    }
    let class = lunco_modelica_ast::modelica_last_segment(&data.qualified_type);
    let opacity = if data.is_conditional {
        CONDITIONAL_OPACITY
    } else {
        1.0
    };
    let mut picture = match &data.icon_graphics {
        Some(icon) => own_icon(icon, class, size, data, opacity, look),
        None => {
            let accent = color(look.theme.colors.overlay0);
            labelled(size, [&data.instance_name, class], [accent, fill, subdued])
        }
    };
    if data.partial {
        let frame = dashed_frame(size, color(tokens.warning), 1.0);
        picture.shapes.push(frame);
    } else if data.expandable_connector {
        let frame = dashed_frame(size, color(tokens.accent), 1.5);
        picture.shapes.push(frame);
    }
    for port in &node.ports {
        let at = vec2(port.local_offset.x, port.local_offset.y);
        let known = data.port_connector_paths.iter();
        let index = known
            .clone()
            .position(|(name, ..)| name == port.id.as_str());
        let icon = index.and_then(|index| data.port_connector_icons.get(index)?.as_ref());
        let Some((icon, index)) = icon.zip(index) else {
            let mark = port_mark(at, size, port.kind.as_str(), look.theme);
            picture.shapes.push(mark);
            continue;
        };
        let (_, _, width, height, rotation_deg) = data.port_connector_paths[index];
        let instance = IconInstance {
            orientation: IconOrientation {
                // Together with the component; a port is turned the other way.
                rotation_deg: data.rotation_deg - rotation_deg,
                mirror_x: data.mirror_x,
                mirror_y: data.mirror_y,
            },
            opacity,
            ..default()
        };
        // The placement is in the 200 units across the component's icon.
        let place = Rect::from_center_size(at, vec2(width, height) * size / 200.0);
        let connector = icon_picture(icon, &look.palette, &instance);
        if let Some(connector) = connector.fitted(place) {
            add(&mut picture, connector);
        }
    }
    picture
}

fn own_icon(
    icon: &Icon,
    class: &str,
    size: Vec2,
    data: &IconNodeData,
    opacity: f32,
    look: &Look,
) -> RuntimeUiPicture {
    let value = |name: &str| scoped_value(look.values, &data.value_instance, name);
    let instance = IconInstance {
        orientation: IconOrientation {
            rotation_deg: data.rotation_deg,
            mirror_x: data.mirror_x,
            mirror_y: data.mirror_y,
        },
        // Many icons fill only the middle of their coordinate system.
        extent: icon.graphics_bbox(),
        words: Some(TextSubstitution {
            name: Some(&data.instance_name)
                .filter(|name| !name.is_empty())
                .map(String::as_str),
            class_name: Some(class),
            parameters: Some(&data.parameters),
        }),
        value: Some(&value),
        opacity,
    };
    let picture = icon_picture(icon, &look.palette, &instance);
    let mut picture = picture
        .fitted(Rect::from_corners(Vec2::ZERO, size))
        .unwrap_or_default();
    picture.size = size;
    picture
}

/// `time` is the run's clock; every other name belongs to the component.
fn scoped_value(values: &HashMap<String, f64>, instance: &str, name: &str) -> Option<f64> {
    if name == "time" || instance.is_empty() {
        return values.get(name).copied();
    }
    values.get(&format!("{instance}.{name}")).copied()
}

/// The way a port faces out of its component.
fn outward(at: Vec2, size: Vec2) -> Vec2 {
    let from_middle = at - size * 0.5;
    match port_edge_dir(from_middle.x, from_middle.y) {
        PortDir::Left => Vec2::NEG_X,
        PortDir::Up => Vec2::NEG_Y,
        PortDir::Down => Vec2::Y,
        PortDir::Right | PortDir::None => Vec2::X,
    }
}

/// A square takes a signal, a triangle gives one, and a circle is physical.
fn port_mark(at: Vec2, size: Vec2, kind: &str, theme: &Theme) -> DiagramShape {
    let half = Vec2::splat(PORT_MARK);
    let (outline, points) = match kind {
        "input" => (DiagramOutline::Box, vec![at, half, Vec2::X, Vec2::ZERO]),
        "output" => {
            let along = outward(at, size) * PORT_MARK;
            let side = along.perp();
            (
                DiagramOutline::Polygon,
                vec![at + along, at - along + side, at - along - side],
            )
        }
        _ => (DiagramOutline::Ellipse, vec![at, half, Vec2::X]),
    };
    let mut mark = shape(outline, points, color(theme.colors.surface2), 0.6);
    mark.fill = color(theme.colors.overlay1);
    mark
}

/// A text of the diagram, which the user can move and size.
pub(super) fn text(node: &SceneNode, data: &TextNodeData, look: &Look) -> RuntimeUiPicture {
    let size = vec2(node.rect.width(), node.rect.height());
    // Rendering precision: pictures are drawn in `f32`.
    let given = Some(data.font_size as f32).filter(|size| *size > 0.0);
    let ink = data.color.map_or(look.theme.tokens.text, |[r, g, b]| {
        look.palette.remap(egui::Color32::from_rgb(r, g, b))
    });
    RuntimeUiPicture {
        size,
        texts: vec![RuntimeUiPictureText {
            text: data.text.clone(),
            color: color(ink),
            center: size * 0.5,
            justify: Justify::Center,
            axis: Vec2::X,
            font: given.unwrap_or(size.y),
            width: given.is_none().then_some(size.x),
        }],
        ..default()
    }
}

/// Where the drawing of the class itself starts.
pub(super) fn backdrop_corner(coordinate_system: &CoordinateSystem) -> Vec2 {
    let extent = coordinate_system.extent;
    vec2(
        extent.p1.x.min(extent.p2.x) as f32,
        -extent.p1.y.max(extent.p2.y) as f32,
    )
}

/// The drawing of the class itself, without the texts that are nodes.
pub(super) fn backdrop(
    coordinate_system: CoordinateSystem,
    graphics: &[GraphicItem],
    look: &Look,
) -> RuntimeUiPicture {
    let drawn = graphics.iter().filter(
        |item| !matches!(item, GraphicItem::Text(text) if text.text_string_dynamic.is_none()),
    );
    let icon = Icon {
        coordinate_system,
        graphics: drawn.cloned().collect(),
    };
    let value = |name: &str| look.values.get(name).copied();
    let instance = IconInstance {
        words: Some(TextSubstitution::default()),
        value: Some(&value),
        ..default()
    };
    icon_picture(&icon, &look.palette, &instance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_belongs_to_its_component_and_time_to_the_run() {
        let values = [("time", 3.0), ("tank.level", 2.0), ("level", 9.0)];
        let values = values.map(|(name, value)| (name.to_owned(), value));
        let values = HashMap::from(values);
        assert_eq!(scoped_value(&values, "tank", "level"), Some(2.0));
        assert_eq!(scoped_value(&values, "tank", "time"), Some(3.0));
        assert_eq!(scoped_value(&values, "pump", "level"), None);
        assert_eq!(scoped_value(&values, "", "level"), Some(9.0));
    }

    #[test]
    fn an_output_points_out_of_its_component() {
        let size = vec2(20.0, 20.0);
        let theme = Theme::default();
        let mark = port_mark(vec2(0.0, 10.0), size, "output", &theme);
        assert_eq!(mark.points[0], vec2(-PORT_MARK, 10.0));
        let mark = port_mark(vec2(10.0, 20.0), size, "output", &theme);
        assert_eq!(mark.points[0], vec2(10.0, 20.0 + PORT_MARK));
    }
}
