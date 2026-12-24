//! A Modelica icon as the shapes of an HTML diagram.

use bevy::prelude::*;
use lunco_modelica_ast::annotations::{
    Arrow, Color as IconColor, Ellipse, EllipseClosure, Extent, FillPattern, FilledShape,
    GraphicItem, Icon, Line, LinePattern, Point, Rectangle,
};
use lunco_theme::ModelicaIconPalette;
use lunco_ui::{DiagramOutline, DiagramShape, DiagramStroke, RuntimeUiPicture};

/// Lines of an arc that covers a whole ellipse.
const ARC_LINES: f64 = 64.0;

/// The icon in units of its coordinate system. Texts and bitmaps are left out:
/// a picture has only shapes. Gradient and hatched fills are flat.
pub fn icon_picture(icon: &Icon, palette: &ModelicaIconPalette) -> RuntimeUiPicture {
    let Extent { p1, p2 } = icon.coordinate_system.extent;
    let place = Place {
        left: p1.x.min(p2.x),
        top: p1.y.max(p2.y),
        palette,
    };
    let mut shapes = Vec::new();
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
            GraphicItem::Polygon(_) | GraphicItem::Text(_) | GraphicItem::Bitmap(_) => {}
        }
    }
    // Rendering precision: pictures are drawn in `f32`.
    let size = vec2((p2.x - p1.x).abs() as f32, (p2.y - p1.y).abs() as f32);
    RuntimeUiPicture { size, shapes }
}

/// Maps Modelica's upward y axis to a picture's downward one.
struct Place<'a> {
    left: f64,
    top: f64,
    palette: &'a ModelicaIconPalette,
}

impl Place<'_> {
    fn at(&self, point: Point, origin: Point, rotation: f64) -> Vec2 {
        let (sin, cos) = rotation.to_radians().sin_cos();
        let x = origin.x + cos * point.x - sin * point.y;
        let y = origin.y + sin * point.x + cos * point.y;
        vec2((x - self.left) as f32, (self.top - y) as f32)
    }

    fn color(&self, color: IconColor) -> Color {
        let (r, g, b, a) = self.palette.remap_rgba(color.r, color.g, color.b, 255);
        Color::srgba_u8(r, g, b, a)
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
        [
            self.at(centre, origin, rotation),
            half,
            vec2(cos as f32, -sin as f32),
        ]
    }

    fn rectangle(&self, rectangle: &Rectangle) -> DiagramShape {
        let mut points = self
            .area(rectangle.extent, rectangle.origin, rectangle.rotation)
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
