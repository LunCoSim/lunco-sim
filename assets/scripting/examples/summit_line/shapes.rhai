// Shapes that the parts of the summit line are made of. Each adds to a mesh.

/// A square bar from a to b with sharp edges: each side has corners of its own,
/// so a smooth mesh can hold it beside round bodies.
fn sharp_bar(m, a, b, width, depth) {
    let bar = usd_mesh();
    bar.beam(a, b, width, depth);
    let corners = bar.points;
    let points = [];
    let faces = [];
    for face in bar.faces {
        let first = points.len;
        for corner in face { points.push(corners[corner]); }
        faces.push([first, first + 1, first + 2, first + 3]);
    }
    m.add(points, faces);
}

/// An upright box with sharp edges around `center`; `size` is its x, y and z.
fn sharp_box(m, center, size) {
    let half = size[1] / 2.0;
    sharp_bar(m, [center[0], center[1] - half, center[2]], [center[0], center[1] + half, center[2]], size[2], size[0]);
}

/// Each corner of a profile twice, so that the edge stays sharp.
fn edges(points) {
    let all = [];
    let last = points.len - 1;
    for (point, i) in points {
        all.push(point);
        if i != 0 && i != last { all.push(point); }
    }
    all
}

/// A turned body on the line from a to b: [way from a towards b, radius].
fn turned(m, a, b, profile, sides) {
    let way = vec3_from(b) - vec3_from(a);
    let axis = way * (1.0 / vlen(way));
    let side = if abs(axis.y) < 0.9 { vec3(0.0, 1.0, 0.0) } else { vec3(1.0, 0.0, 0.0) };
    let u = vnorm(vcross(axis, side));
    let v = vcross(axis, u);
    let points = [];
    for ring in profile {
        let middle = vec3_from(a) + axis * f64_from(ring[0]);
        for j in 0..sides {
            let angle = 2.0 * PI() * j / sides;
            points.push(middle + (u * cos(angle) + v * sin(angle)) * f64_from(ring[1]));
        }
    }
    let faces = [];
    for j in 0..profile.len - 1 {
        for i in 0..sides {
            let next = (i + 1) % sides;
            faces.push([j * sides + i, j * sides + next, (j + 1) * sides + next, (j + 1) * sides + i]);
        }
    }
    m.add(points, faces);
}

/// A rod with closed ends.
fn rod(m, a, b, radius, sides) {
    let long = vlen(vec3_from(b) - vec3_from(a));
    turned(m, a, b, edges([[0.0, 0.005], [0.0, radius], [long, radius], [long, 0.005]]), sides);
}
