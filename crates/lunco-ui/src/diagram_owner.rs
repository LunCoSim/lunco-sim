//! What the owner of an application panel does with its diagrams besides
//! publishing their rows: it moves the view and the selection, reads where a
//! diagram is on screen, and gives the vector pictures its rows name.

use super::diagram_draw::{DiagramOutline, DiagramPicture, DiagramShape, DiagramStroke};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

/// Moves the view or the selection of a diagram.
#[derive(Clone, Debug, PartialEq)]
pub enum RuntimeUiDiagramRequest {
    /// Look at the whole diagram, with `margin` logical pixels around it.
    Fit { margin: f64 },
    /// Centre a node, no larger than its natural size.
    Show { node: String, margin: f64 },
    /// Look at a point of the diagram, in diagram units.
    View { center: [f64; 2], zoom: f64 },
    /// Select these keys and nothing else; `port` is `<node key>.<port id>`.
    Select {
        nodes: Vec<String>,
        wires: Vec<String>,
        port: Option<String>,
    },
}

/// What a diagram on screen looks at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeUiDiagramView {
    /// The point in its middle, in diagram units.
    pub center: [f64; 2],
    /// Logical pixels per diagram unit.
    pub zoom: f64,
    /// Its top left corner in the window and its size, in logical pixels.
    pub corner: [f64; 2],
    pub size: [f64; 2],
}

type Id = (String, String);

/// The diagrams on screen, by surface id and diagram id.
#[derive(Resource, Default)]
pub struct RuntimeUiDiagrams {
    requests: HashMap<Id, Vec<RuntimeUiDiagramRequest>>,
    views: HashMap<Id, RuntimeUiDiagramView>,
    /// Asked, and the view after it not reported yet.
    unsettled: HashSet<Id>,
}

impl RuntimeUiDiagrams {
    /// Ask a diagram for something. It answers once it shows the rows that are
    /// published by then and the user has let go of it.
    pub fn ask(&mut self, surface: &str, diagram: &str, request: RuntimeUiDiagramRequest) {
        let id = (surface.to_owned(), diagram.to_owned());
        self.unsettled.insert(id.clone());
        self.requests.entry(id).or_default().push(request);
    }

    /// What the diagram looks at, or `None` while it is not on screen.
    pub fn view(&self, surface: &str, diagram: &str) -> Option<RuntimeUiDiagramView> {
        self.views
            .get(&(surface.to_owned(), diagram.to_owned()))
            .copied()
    }

    /// Whether [`Self::view`] is what the diagram looks at after all it was
    /// asked, so a difference to the last one is the user's.
    pub fn settled(&self, surface: &str, diagram: &str) -> bool {
        !self
            .unsettled
            .contains(&(surface.to_owned(), diagram.to_owned()))
    }

    pub(super) fn has_requests(&self) -> bool {
        !self.requests.is_empty()
    }

    pub(super) fn take(&mut self, surface: &str, diagram: &str) -> Vec<RuntimeUiDiagramRequest> {
        self.requests
            .remove(&(surface.to_owned(), diagram.to_owned()))
            .unwrap_or_default()
    }

    pub(super) fn differ(&self, views: &HashMap<Id, RuntimeUiDiagramView>) -> bool {
        self.views != *views
            || self
                .unsettled
                .iter()
                .any(|id| !self.requests.contains_key(id))
    }

    pub(super) fn set_views(&mut self, views: HashMap<Id, RuntimeUiDiagramView>) {
        self.views = views;
        let requests = &self.requests;
        self.unsettled.retain(|id| requests.contains_key(id));
    }
}

/// A picture of shapes over an area from the origin to `size`.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeUiPicture {
    pub size: Vec2,
    pub shapes: Vec<DiagramShape>,
}

/// The pictures that rows of engine panels name.
#[derive(Resource, Default)]
pub struct RuntimeUiPictures(HashMap<String, RuntimeUiPicture>);

impl RuntimeUiPictures {
    /// Give a picture, and tell whether it is a new one.
    pub fn set(&mut self, name: &str, picture: RuntimeUiPicture) -> bool {
        if self.0.get(name) == Some(&picture) {
            return false;
        }
        self.0.insert(name.to_owned(), picture);
        true
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Forget the pictures whose name is not kept.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.0.retain(|name, _| keep(name));
    }

    /// The picture as large as fits the middle of `[x, y, width, height]`.
    pub(super) fn fitted(&self, name: &str, place: [f64; 4]) -> Option<DiagramPicture> {
        let picture = self.0.get(name)?;
        let [x, y, width, height] = place.map(|value| value as f32);
        let scale = (width / picture.size.x).min(height / picture.size.y);
        if !(scale.is_finite() && scale > 0.0) {
            return None;
        }
        let corner = vec2(x + width * 0.5, y + height * 0.5) - picture.size * scale * 0.5;
        let place = |shape: &DiagramShape| {
            let mut shape = shape.clone();
            match shape.outline {
                DiagramOutline::Line | DiagramOutline::Polygon => {
                    for point in &mut shape.points {
                        *point = corner + *point * scale;
                    }
                }
                // Centre, half size, a direction, and a radius for a box.
                DiagramOutline::Box | DiagramOutline::Ellipse => {
                    for (index, point) in shape.points.iter_mut().enumerate() {
                        match index {
                            0 => *point = corner + *point * scale,
                            2 => {}
                            _ => *point *= scale,
                        }
                    }
                }
            }
            if let DiagramStroke::World(width) = &mut shape.width {
                *width *= scale;
            }
            shape
        };
        Some(picture.shapes.iter().map(place).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fills_the_middle_of_its_place() {
        let mut pictures = RuntimeUiPictures::default();
        let shapes = vec![DiagramShape {
            outline: DiagramOutline::Ellipse,
            points: vec![vec2(100.0, 100.0), vec2(50.0, 25.0), Vec2::X],
            fill: Color::WHITE,
            stroke: Color::NONE,
            width: DiagramStroke::World(4.0),
            dash: None,
        }];
        let size = Vec2::splat(200.0);
        assert!(pictures.set("tank", RuntimeUiPicture { size, shapes }));
        let shape = pictures.fitted("tank", [10.0, 0.0, 40.0, 20.0]).unwrap();
        let expected = [vec2(30.0, 10.0), vec2(5.0, 2.5), Vec2::X];
        assert_eq!(shape[0].points, expected);
        assert_eq!(shape[0].width, DiagramStroke::World(0.4));
        assert!(pictures.fitted("absent", [0.0, 0.0, 1.0, 1.0]).is_none());
    }
}
