//! Where wires leave a port and how an unrouted wire bends.

use crate::scene::{EdgeId, Node, NodeId, Pos, Scene};
use std::collections::HashMap;
use std::hash::Hash;

/// Which edge of the icon a port sits on. Determines which axis the
/// wire's first segment ("stub") runs along. [`port_edge_dir`] classifies a
/// port by the edge it sits closest to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortDir {
    Left,
    Right,
    Up,
    Down,
    /// Port sits in the interior of the icon (or no info). Routing
    /// degrades to plain Z-bend.
    #[default]
    None,
}

impl PortDir {
    /// Unit vector pointing *outward* from the icon at this edge,
    /// in screen coordinates (+Y down). Used to extend the wire
    /// stub away from the icon body.
    pub fn outward(self) -> (f32, f32) {
        match self {
            PortDir::Left => (-1.0, 0.0),
            PortDir::Right => (1.0, 0.0),
            PortDir::Up => (0.0, -1.0),
            PortDir::Down => (0.0, 1.0),
            PortDir::None => (0.0, 0.0),
        }
    }
}

/// Classify a 2D direction into one of the four cardinal icon edges,
/// in **screen frame** (+X right, +Y down — same convention as
/// [`PortDir::outward`]). Used to decide which way a wire stub
/// should extend out of a port.
///
/// The threshold makes any direction whose components are both close
/// to zero collapse to [`PortDir::None`] — Z-bend routing falls
/// through to the original midpoint logic in that case.
pub fn port_edge_dir(x: f32, y: f32) -> PortDir {
    let threshold = 0.4;
    let ax = x.abs();
    let ay = y.abs();
    if ax < threshold && ay < threshold {
        return PortDir::None;
    }
    if ax >= ay {
        if x >= 0.0 {
            PortDir::Right
        } else {
            PortDir::Left
        }
    } else if y >= 0.0 {
        PortDir::Down
    } else {
        PortDir::Up
    }
}

/// Compute an orthogonal polyline routed between two ports, in
/// **screen coords** (+Y down). The router emits a stub from each
/// port in its outward direction, then connects the stub-ends with
/// either an L-elbow (perpendicular ports) or a Z-bend (parallel /
/// unknown), choosing pivot positions that keep the wire from
/// doubling back across the icon body.
pub fn route_orthogonal(
    from: Pos,
    from_dir: PortDir,
    to: Pos,
    to_dir: PortDir,
    stub: f32,
) -> Vec<Pos> {
    use PortDir::*;
    let f_horiz = matches!(from_dir, Left | Right);
    let f_vert = matches!(from_dir, Up | Down);
    let t_horiz = matches!(to_dir, Left | Right);
    let t_vert = matches!(to_dir, Up | Down);

    let (uxf, uyf) = from_dir.outward();
    let (uxt, uyt) = to_dir.outward();
    let f_stub = if from_dir == None {
        from
    } else {
        Pos::new(from.x + uxf * stub, from.y + uyf * stub)
    };
    let t_stub = if to_dir == None {
        to
    } else {
        Pos::new(to.x + uxt * stub, to.y + uyt * stub)
    };

    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let from_helps = uxf * dx + uyf * dy > 0.0;
    let to_helps = uxt * (-dx) + uyt * (-dy) > 0.0;

    let mut pts: Vec<Pos> = Vec::with_capacity(6);
    pts.push(from);

    if (f_horiz && t_vert) || (f_vert && t_horiz) {
        let corner = if f_horiz {
            Pos::new(to.x, from.y)
        } else {
            Pos::new(from.x, to.y)
        };
        if corner != from && corner != to {
            pts.push(corner);
        }
        pts.push(to);
        pts.dedup_by(|a, b| (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5);
        return pts;
    }
    if from_dir != None {
        pts.push(f_stub);
    }

    if f_horiz && t_horiz {
        let pivot_x = if from_helps && to_helps {
            (f_stub.x + t_stub.x) * 0.5
        } else if !from_helps {
            f_stub.x
        } else {
            t_stub.x
        };
        let pivot_y = (f_stub.y + t_stub.y) * 0.5;
        pts.push(Pos::new(pivot_x, f_stub.y));
        if (pivot_y - f_stub.y).abs() > 0.5 {
            pts.push(Pos::new(pivot_x, pivot_y));
            pts.push(Pos::new(t_stub.x, pivot_y));
        } else {
            pts.push(Pos::new(t_stub.x, f_stub.y));
        }
    } else if f_vert && t_vert {
        let pivot_y = if from_helps && to_helps {
            (f_stub.y + t_stub.y) * 0.5
        } else if !from_helps {
            f_stub.y
        } else {
            t_stub.y
        };
        let pivot_x = (f_stub.x + t_stub.x) * 0.5;
        pts.push(Pos::new(f_stub.x, pivot_y));
        if (pivot_x - f_stub.x).abs() > 0.5 {
            pts.push(Pos::new(pivot_x, pivot_y));
            pts.push(Pos::new(pivot_x, t_stub.y));
        } else {
            pts.push(Pos::new(f_stub.x, t_stub.y));
        }
    } else {
        let horizontal_first = f_horiz || t_horiz || (!f_vert && !t_vert);
        if horizontal_first {
            let midx = (f_stub.x + t_stub.x) * 0.5;
            pts.push(Pos::new(midx, f_stub.y));
            pts.push(Pos::new(midx, t_stub.y));
        } else {
            let midy = (f_stub.y + t_stub.y) * 0.5;
            pts.push(Pos::new(f_stub.x, midy));
            pts.push(Pos::new(t_stub.x, midy));
        }
    }

    if to_dir != None {
        pts.push(t_stub);
    }
    pts.push(to);

    pts.dedup_by(|a, b| (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5);
    pts
}

/// Bends of the wires of a left-to-right graph. A wire to a port on its right
/// has one vertical piece halfway; a wire that runs back, or to its own node,
/// passes above every node in between. Those between the same two nodes with the
/// same `trunk` share one line there. Wires without a trunk are left out.
pub fn route_feedback_over_nodes<K: Eq + Hash>(
    scene: &Scene,
    trunk: impl Fn(EdgeId) -> Option<K>,
) -> Vec<(EdgeId, Vec<Pos>)> {
    /// Free space beside and above the nodes, and between two lines above them.
    const SIDE: f32 = 24.0;
    const ABOVE: f32 = 48.0;
    const LANE: f32 = 12.0;
    let mut lanes: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut trunks: HashMap<(NodeId, NodeId, K), usize> = HashMap::new();
    let mut routes = Vec::new();
    for (id, edge) in scene.edges() {
        let Some(kind) = trunk(*id) else {
            continue;
        };
        let (Some((from, to)), Some(source), Some(target)) = (
            scene.edge_endpoint_positions(edge),
            scene.node(edge.from.node),
            scene.node(edge.to.node),
        ) else {
            continue;
        };
        if to.x > from.x && edge.from.node != edge.to.node {
            let middle = from.x + (to.x - from.x) * 0.5;
            routes.push((*id, vec![Pos::new(middle, from.y), Pos::new(middle, to.y)]));
            continue;
        }
        let span = (
            source.rect.min.x.min(target.rect.min.x) - SIDE,
            source.rect.max.x.max(target.rect.max.x) + SIDE,
        );
        let lane = *trunks
            .entry((edge.from.node, edge.to.node, kind))
            .or_insert_with(|| {
                let free = |taken: &Vec<(f32, f32)>| {
                    taken
                        .iter()
                        .all(|other| span.1 < other.0 || span.0 > other.1)
                };
                let lane = lanes.iter().position(free).unwrap_or(lanes.len());
                if lane == lanes.len() {
                    lanes.push(Vec::new());
                }
                lanes[lane].push(span);
                lane
            });
        let top = scene
            .nodes()
            .filter(|(_, node)| node.rect.max.x >= span.0 && node.rect.min.x <= span.1)
            .map(|(_, node)| node.rect.min.y)
            .fold(source.rect.min.y.min(target.rect.min.y), f32::min);
        let y = top - ABOVE - lane as f32 * LANE;
        let beside = |node: &Node, port: Pos| {
            if port.x < node.rect.center().x {
                node.rect.min.x - SIDE
            } else {
                node.rect.max.x + SIDE
            }
        };
        let (out, into) = (beside(source, from), beside(target, to));
        routes.push((
            *id,
            vec![
                Pos::new(out, from.y),
                Pos::new(out, y),
                Pos::new(into, y),
                Pos::new(into, to.y),
            ],
        ));
    }
    routes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edge, Port, PortId, PortRef, Rect, empty_node_data};

    #[test]
    fn feedback_between_the_same_nodes_shares_one_line_above_them() {
        let mut scene = Scene::new();
        let id = scene.alloc_node_id();
        let port = |name: &str, x, y| Port {
            id: PortId::new(name),
            local_offset: Pos::new(x, y),
            kind: "signal".into(),
        };
        scene.insert_node(Node {
            id,
            rect: Rect::from_min_size(Pos::new(0.0, 0.0), 200.0, 100.0),
            kind: "card".into(),
            data: empty_node_data(),
            ports: vec![
                port("u", 0.0, 40.0),
                port("v", 0.0, 60.0),
                port("x", 200.0, 40.0),
                port("y", 200.0, 60.0),
            ],
            label: String::new(),
            origin: None,
            resizable: false,
            visual_rect: None,
        });
        for (from, to) in [("x", "u"), ("y", "v")] {
            let end = |name| PortRef {
                node: id,
                port: PortId::new(name),
            };
            let edge = scene.alloc_edge_id();
            scene.insert_edge(Edge {
                id: edge,
                from: end(from),
                to: end(to),
                kind: "wire".into(),
                data: empty_node_data(),
                origin: None,
                waypoints: Vec::new(),
                waypoints_authored: false,
            });
        }
        let routes = route_feedback_over_nodes(&scene, |_| Some(()));
        assert_eq!(routes.len(), 2);
        for (_, bends) in &routes {
            assert!(bends[1].y < 0.0 && bends[2].y < 0.0, "above the card");
        }
        assert_eq!(routes[0].1[1].y, routes[1].1[1].y);
        assert_ne!(routes[0].1[0].y, routes[1].1[0].y, "each at its own port");
        assert!(route_feedback_over_nodes(&scene, |_| None::<()>).is_empty());
    }
}
