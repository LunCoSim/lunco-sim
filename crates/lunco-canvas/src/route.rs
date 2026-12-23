//! Where wires leave a port and how an unrouted wire bends.

use crate::scene::Pos;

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
