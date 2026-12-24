//! A Modelica icon as the shapes of an HTML diagram.

use crate::instance::IconInstance;
use bevy::prelude::*;
use lunco_modelica_ast::annotations::{
    Arrow, Bitmap, Color as IconColor, Ellipse, EllipseClosure, Extent, FillPattern, FilledShape,
    GraphicItem, Icon, Line, LinePattern, Point, Rectangle, Text as IconText,
};
use lunco_theme::ModelicaIconPalette;
use lunco_ui::{
    DiagramOutline, DiagramShape, DiagramStroke, RuntimeUiPicture, RuntimeUiPictureImage,
    RuntimeUiPictureText,
};

/// Lines of an arc that covers a whole ellipse.
const ARC_LINES: f64 = 64.0;
/// Part of its box that a line of text without a font size fills.
const TEXT_FILL: f64 = 0.95;
/// Colour of a text without one.
const TEXT_COLOR: IconColor = IconColor {
    r: 20,
    g: 20,
    b: 20,
};

/// The icon in units of its coordinate system. Gradient and hatched fills are
/// flat.
pub fn icon_picture(
    icon: &Icon,
    palette: &ModelicaIconPalette,
    instance: &IconInstance,
) -> RuntimeUiPicture {
    let Extent { p1, p2 } = instance.extent.unwrap_or(icon.coordinate_system.extent);
    let (sin, cos) = f64::from(instance.orientation.rotation_deg)
        .to_radians()
        .sin_cos();
    let [width, height] = [(p2.x - p1.x).abs(), (p2.y - p1.y).abs()];
    let place = Place {
        middle: [(p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5],
        half: [width * 0.5, height * 0.5],
        turn: [sin, cos],
        palette,
        instance,
    };
    let mut shapes = Vec::new();
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for item in &icon.graphics {
        match item {
            GraphicItem::Rectangle(rectangle) => shapes.push(place.rectangle(rectangle)),
            GraphicItem::Line(line) => place.line(line, &mut shapes),
            GraphicItem::Polygon(polygon) if polygon.points.len() >= 3 => {
                let points = polygon.points.iter();
                let points = points.map(|p| place.at(*p, polygon.origin, polygon.rotation));
                shapes.push(place.filled(
                    DiagramOutline::Polygon,
                    points.collect(),
                    &polygon.shape,
                ));
            }
            GraphicItem::Ellipse(ellipse) => shapes.extend(place.ellipse(ellipse)),
            GraphicItem::Text(text) => texts.extend(place.text(text)),
            GraphicItem::Bitmap(bitmap) => images.extend(place.image(bitmap)),
            GraphicItem::Polygon(_) => {}
        }
    }
    RuntimeUiPicture {
        // Rendering precision: pictures are drawn in `f32`.
        size: vec2(width as f32, height as f32),
        shapes,
        texts,
        images,
    }
}

/// Turns the icon as its component is and maps Modelica's upward y axis to a
/// picture's downward one.
struct Place<'a> {
    middle: [f64; 2],
    half: [f64; 2],
    /// Sine and cosine of the component's rotation.
    turn: [f64; 2],
    palette: &'a ModelicaIconPalette,
    instance: &'a IconInstance<'a>,
}

impl Place<'_> {
    fn at(&self, point: Point, origin: Point, rotation: f64) -> Vec2 {
        let (sin, cos) = rotation.to_radians().sin_cos();
        let x = origin.x + cos * point.x - sin * point.y;
        let y = origin.y + sin * point.x + cos * point.y;
        let [x, y] = self.turned(x - self.middle[0], y - self.middle[1]);
        vec2((self.half[0] + x) as f32, (self.half[1] - y) as f32)
    }

    fn turned(&self, x: f64, y: f64) -> [f64; 2] {
        let orientation = self.instance.orientation;
        let x = if orientation.mirror_x { -x } else { x };
        let y = if orientation.mirror_y { -y } else { y };
        let [sin, cos] = self.turn;
        [cos * x - sin * y, sin * x + cos * y]
    }

    fn color(&self, color: IconColor) -> Color {
        let (r, g, b, a) = self.palette.remap_rgba(color.r, color.g, color.b, 255);
        let color = Color::srgba_u8(r, g, b, a);
        color.with_alpha(color.alpha() * self.instance.opacity)
    }

    /// A filled shape without a colour is black, a line without one is absent.
    fn filled(
        &self,
        outline: DiagramOutline,
        points: Vec<Vec2>,
        shape: &FilledShape,
    ) -> DiagramShape {
        let black = IconColor { r: 0, g: 0, b: 0 };
        let fill = match shape.fill_pattern {
            FillPattern::None => Color::NONE,
            _ => self.color(shape.fill_color.unwrap_or(black)),
        };
        let mut shape = self.stroked(
            outline,
            points,
            shape.line_color,
            shape.line_pattern,
            shape.line_thickness,
        );
        shape.fill = fill;
        shape
    }

    fn stroked(
        &self,
        outline: DiagramOutline,
        points: Vec<Vec2>,
        color: Option<IconColor>,
        pattern: LinePattern,
        thickness: f64,
    ) -> DiagramShape {
        let color = color.filter(|_| pattern != LinePattern::None);
        DiagramShape {
            outline,
            points,
            fill: Color::NONE,
            stroke: color.map_or(Color::NONE, |color| self.color(color)),
            width: DiagramStroke::World(thickness as f32),
            speed: 0.0,
            dash: match pattern {
                LinePattern::Solid | LinePattern::None => None,
                LinePattern::Dash => Some(vec2(5.0, 3.0)),
                LinePattern::Dot => Some(vec2(1.0, 2.0)),
                LinePattern::DashDot | LinePattern::DashDotDot => Some(vec2(5.0, 2.0)),
            },
        }
    }

    /// Centre, half size and first axis of an extent.
    fn area(&self, extent: Extent, origin: Point, rotation: f64) -> [Vec2; 3] {
        let Extent { p1, p2 } = extent;
        let centre = Point {
            x: (p1.x + p2.x) * 0.5,
            y: (p1.y + p2.y) * 0.5,
        };
        let half = vec2((p2.x - p1.x).abs() as f32, (p2.y - p1.y).abs() as f32) * 0.5;
        let (sin, cos) = rotation.to_radians().sin_cos();
        let [x, y] = self.turned(cos, sin);
        [
            self.at(centre, origin, rotation),
            half,
            vec2(x as f32, -y as f32),
        ]
    }

    /// `None` when nothing is to be written.
    fn text(&self, text: &IconText) -> Option<RuntimeUiPictureText> {
        let words = self.instance.words?;
        let shown = text.text_string_dynamic.as_ref().zip(self.instance.value);
        let shown = shown.and_then(|(shown, value)| Some(shown.eval(value)?.to_display()));
        let shown = words.apply(shown.as_deref().unwrap_or(&text.text_string));
        if shown.trim().is_empty() {
            return None;
        }
        let [center, half, _] = self.area(text.extent, text.origin, text.rotation);
        let size = half * 2.0;
        let (font, width) = if text.font_size > 0.0 {
            (text.font_size as f32, None)
        } else {
            // A box without a height leaves the size to its width.
            let height = if size.y > 0.0 { size.y } else { size.x };
            let width = Some(size.x).filter(|width| *width > 0.0);
            (height * TEXT_FILL as f32, width)
        };
        // A text is turned with its component, but never written in mirror image.
        let turn = text.rotation + f64::from(self.instance.orientation.rotation_deg);
        let (sin, cos) = turn.to_radians().sin_cos();
        Some(RuntimeUiPictureText {
            text: shown,
            color: self.color(text.text_color.unwrap_or(TEXT_COLOR)),
            center,
            justify: Justify::Center,
            axis: vec2(cos as f32, -sin as f32),
            font,
            width,
        })
    }

    fn image(&self, bitmap: &Bitmap) -> Option<RuntimeUiPictureImage> {
        self.instance.words?;
        let [center, half, _] = self.area(bitmap.extent, bitmap.origin, bitmap.rotation);
        let turn = bitmap.rotation + f64::from(self.instance.orientation.rotation_deg);
        let (sin, cos) = turn.to_radians().sin_cos();
        Some(RuntimeUiPictureImage {
            address: bitmap.filename.clone()?,
            center,
            half,
            axis: vec2(cos as f32, -sin as f32),
        })
    }

    fn rectangle(&self, rectangle: &Rectangle) -> DiagramShape {
        let extent = rectangle.extent_dynamic.as_ref().zip(self.instance.value);
        let extent = extent.and_then(|(extent, value)| extent.eval(value));
        let extent = extent.unwrap_or(rectangle.extent);
        let mut points = self
            .area(extent, rectangle.origin, rectangle.rotation)
            .to_vec();
        points.push(Vec2::splat(rectangle.radius.max(0.0) as f32));
        self.filled(DiagramOutline::Box, points, &rectangle.shape)
    }

    fn line(&self, line: &Line, shapes: &mut Vec<DiagramShape>) {
        if line.points.len() < 2 {
            return;
        }
        let points: Vec<_> = line
            .points
            .iter()
            .map(|p| self.at(*p, line.origin, line.rotation))
            .collect();
        let ends = [
            (points[1], points[0], line.arrow[0]),
            (
                points[points.len() - 2],
                points[points.len() - 1],
                line.arrow[1],
            ),
        ];
        let stroked = |outline, points, pattern| {
            self.stroked(outline, points, line.color, pattern, line.thickness)
        };
        shapes.push(stroked(DiagramOutline::Line, points, line.pattern));
        if line.pattern == LinePattern::None {
            return;
        }
        for (from, tip, arrow) in ends {
            let along = (tip - from).normalize_or_zero() * line.arrow_size as f32;
            let (base, side) = (tip - along, along.perp() * 0.5);
            let (outline, points) = match arrow {
                Arrow::None => continue,
                Arrow::Filled => (DiagramOutline::Polygon, vec![tip, base + side, base - side]),
                Arrow::Open => (DiagramOutline::Line, vec![base + side, tip, base - side]),
                Arrow::Half => (DiagramOutline::Line, vec![base + side, tip]),
            };
            let mut head = stroked(outline, points, LinePattern::Solid);
            if arrow == Arrow::Filled {
                head.fill = head.stroke;
            }
            shapes.push(head);
        }
    }

    fn ellipse(&self, ellipse: &Ellipse) -> Option<DiagramShape> {
        let Extent { p1, p2 } = ellipse.extent;
        let [centre_x, centre_y] = [(p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5];
        let [half_x, half_y] = [(p2.x - p1.x).abs() * 0.5, (p2.y - p1.y).abs() * 0.5];
        if half_x <= 0.0 || half_y <= 0.0 {
            return None;
        }
        let turn = ellipse.end_angle - ellipse.start_angle;
        if turn.abs() >= 359.999 || turn.abs() <= 0.001 {
            let points = self
                .area(ellipse.extent, ellipse.origin, ellipse.rotation)
                .to_vec();
            return Some(self.filled(DiagramOutline::Ellipse, points, &ellipse.shape));
        }
        let place = |x, y| self.at(Point { x, y }, ellipse.origin, ellipse.rotation);
        let steps = (ARC_LINES * turn.abs() / 360.0).ceil().max(8.0) as usize;
        let mut points: Vec<_> = (0..=steps)
            .map(|step| {
                let angle = ellipse.start_angle + turn * step as f64 / steps as f64;
                let (sin, cos) = angle.to_radians().sin_cos();
                place(centre_x + half_x * cos, centre_y + half_y * sin)
            })
            .collect();
        let shape = &ellipse.shape;
        Some(match ellipse.closure {
            // An open arc encloses nothing.
            EllipseClosure::None => self.stroked(
                DiagramOutline::Line,
                points,
                shape.line_color,
                shape.line_pattern,
                shape.line_thickness,
            ),
            EllipseClosure::Chord => self.filled(DiagramOutline::Polygon, points, shape),
            EllipseClosure::Radial => {
                points.push(place(centre_x, centre_y));
                self.filled(DiagramOutline::Polygon, points, shape)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::{IconOrientation, TextSubstitution};
    use lunco_modelica_ast::annotations::{CoordinateSystem, DynExpr, DynExtent};

    fn extent(x1: f64, y1: f64, x2: f64, y2: f64) -> Extent {
        Extent {
            p1: Point { x: x1, y: y1 },
            p2: Point { x: x2, y: y2 },
        }
    }

    /// A tank whose level bar and text follow `level`.
    fn tank() -> Icon {
        let shape = FilledShape {
            fill_pattern: FillPattern::Solid,
            ..Default::default()
        };
        let level = || DynExpr::Var("level".to_owned());
        Icon {
            coordinate_system: CoordinateSystem::default(),
            graphics: vec![
                GraphicItem::Rectangle(Rectangle {
                    shape,
                    extent: extent(20.0, 0.0, 60.0, 80.0),
                    origin: Point { x: 0.0, y: 0.0 },
                    rotation: 0.0,
                    radius: 0.0,
                    extent_dynamic: Some(DynExtent {
                        x1: DynExpr::Const(20.0),
                        y1: DynExpr::Const(0.0),
                        x2: DynExpr::Const(60.0),
                        y2: level(),
                    }),
                }),
                GraphicItem::Text(IconText {
                    extent: extent(-100.0, 60.0, 100.0, 100.0),
                    text_string: "%name".to_owned(),
                    font_size: 0.0,
                    text_color: None,
                    origin: Point { x: 0.0, y: 0.0 },
                    rotation: 0.0,
                    text_string_dynamic: Some(level()),
                }),
            ],
        }
    }

    fn close(a: Vec2, b: Vec2) -> bool {
        a.distance(b) < 1e-3
    }

    #[test]
    fn a_component_turns_names_and_drives_its_icon() {
        let palette = ModelicaIconPalette::identity();
        let icon = tank();
        let words = Some(TextSubstitution {
            name: Some("T1"),
            ..Default::default()
        });
        let still = icon_picture(&icon, &palette, &IconInstance::default());
        assert!(still.texts.is_empty(), "no words, no texts");
        assert!(close(still.shapes[0].points[0], vec2(140.0, 60.0)));

        let turned = IconInstance {
            orientation: IconOrientation {
                rotation_deg: 90.0,
                mirror_x: true,
                mirror_y: false,
            },
            words,
            opacity: 0.5,
            ..Default::default()
        };
        let turned = icon_picture(&icon, &palette, &turned);
        // (40, 40) is mirrored to (-40, 40), then turned to (-40, -40).
        assert!(close(turned.shapes[0].points[0], vec2(60.0, 140.0)));
        assert_eq!(turned.shapes[0].fill.alpha(), 0.5);
        let name = &turned.texts[0];
        assert_eq!((name.text.as_str(), name.width), ("T1", Some(200.0)));
        assert!(close(name.center, vec2(20.0, 100.0)));
        assert!(close(name.axis, vec2(0.0, -1.0)), "it reads upwards");

        let value = |name: &str| (name == "level").then_some(20.0);
        let live = IconInstance {
            words,
            value: Some(&value),
            ..Default::default()
        };
        let live = icon_picture(&icon, &palette, &live);
        assert_eq!(live.texts[0].text, "20");
        assert!(close(live.shapes[0].points[1], vec2(20.0, 10.0)));

        let unknown = |_: &str| None;
        let unknown = IconInstance {
            words,
            value: Some(&unknown),
            ..Default::default()
        };
        let unknown = icon_picture(&icon, &palette, &unknown);
        assert_eq!(unknown.texts[0].text, "T1");
        assert!(close(unknown.shapes[0].points[1], vec2(20.0, 40.0)));
    }
}
