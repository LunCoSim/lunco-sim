//! Diagram pictures (`lunco-ui` `diagram.rs`): icons and wires.
//!
//! Draws a list of shapes in order from their exact geometry, so edges stay
//! sharp at every zoom. A shape is a line, an even-odd filled polygon, a
//! rounded box or an ellipse. `area` is the part of the picture its node covers.
import bevy_render::globals::Globals;
import bevy_ui_render::ui_vertex_output::UiVertexOutput;

const POLYGON: u32 = 1u;
const BOX: u32 = 2u;
const ELLIPSE: u32 = 3u;
const HAIRLINE_PX: f32 = 0.75;

struct Shape {
    // Kind, first point, point count, stroke width: picture units, or minus
    // logical pixels.
    info: vec4<f32>,
    bounds: vec4<f32>,
    // A line has no fill: length of its dashes and gaps in logical pixels, or
    // zero for a whole line, and how many pixels the dashes move in a second.
    fill: vec4<f32>,
    stroke: vec4<f32>,
};

struct Picture {
    // Shape count, physical pixels per logical pixel.
    header: vec4<f32>,
    area: vec4<f32>,
    shapes: array<Shape, 64>,
    points: array<vec4<f32>, 128>,
};

@group(0) @binding(1)
var<uniform> globals: Globals;
@group(1) @binding(0)
var<uniform> picture: Picture;

fn point(index: u32) -> vec2<f32> {
    let pair = picture.points[index / 2u];
    return select(pair.zw, pair.xy, index % 2u == 0u);
}

fn over(dst: vec4<f32>, src: vec4<f32>, coverage: f32) -> vec4<f32> {
    let a = src.a * clamp(coverage, 0.0, 1.0);
    let out_a = a + dst.a * (1.0 - a);
    if (out_a <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>((src.rgb * a + dst.rgb * dst.a * (1.0 - a)) / out_a, out_a);
}

// Distance to the path, negative inside a polygon, and the length of the path up
// to the nearest point.
fn path_distance(p: vec2<f32>, first: u32, count: u32, closed: bool) -> vec2<f32> {
    var best = 1e30;
    var along = 0.0;
    var walked = 0.0;
    var inside = false;
    for (var i = 1u; i < count + select(0u, 1u, closed); i++) {
        let a = point(first + i - 1u);
        let b = point(first + i % count);
        let ab = b - a;
        let ap = p - a;
        let t = clamp(dot(ap, ab) / max(dot(ab, ab), 1e-12), 0.0, 1.0);
        let away = ap - ab * t;
        let piece = length(ab);
        if (dot(away, away) < best) {
            best = dot(away, away);
            along = walked + t * piece;
        }
        walked += piece;
        if ((a.y > p.y) != (b.y > p.y) && p.x < ab.x * (p.y - a.y) / ab.y + a.x) {
            inside = !inside;
        }
    }
    let distance = sqrt(best);
    return vec2<f32>(select(distance, -distance, closed && inside), along);
}

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    let p = picture.area.xy + in.uv * picture.area.zw;
    let pixel = max(fwidth(p.x), 1e-9);
    var color = vec4<f32>(0.0);
    for (var i = 0u; i < u32(picture.header.x); i++) {
        let shape = picture.shapes[i];
        let kind = u32(shape.info.x);
        let first = u32(shape.info.y);
        let width = select(
            -shape.info.w * picture.header.y * pixel,
            max(shape.info.w, HAIRLINE_PX * pixel),
            shape.info.w >= 0.0,
        );
        let reach = width * 0.5 + pixel;
        if (any(p < shape.bounds.xy - reach) || any(p > shape.bounds.zw + reach)) {
            continue;
        }
        var d = 0.0;
        if (kind < BOX) {
            let path = path_distance(p, first, u32(shape.info.z), kind == POLYGON);
            d = path.x;
            let dash = shape.fill.x * picture.header.y * pixel;
            let period = dash + shape.fill.y * picture.header.y * pixel;
            if (kind == 0u && dash > 0.0) {
                let moved = globals.time * shape.fill.z * picture.header.y * pixel;
                if (fract((path.y - moved) / period) * period > dash) {
                    continue;
                }
            }
        } else {
            // Points: centre, half size, direction of the first axis, radius.
            let axis = point(first + 2u);
            let from_center = p - point(first);
            let local = vec2<f32>(dot(from_center, axis), dot(from_center, vec2<f32>(-axis.y, axis.x)));
            let half = point(first + 1u);
            if (kind == BOX) {
                let radius = min(point(first + 3u).x, min(half.x, half.y));
                let q = abs(local) - half + radius;
                d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
            } else {
                let scaled = length(local / half);
                let slope = length(local / (half * half));
                d = select(scaled * (scaled - 1.0) / slope, -min(half.x, half.y), slope < 1e-9);
            }
        }
        if (kind != 0u) {
            color = over(color, shape.fill, 0.5 - d / pixel);
        }
        color = over(color, shape.stroke, (width * 0.5 - abs(d)) / pixel + 0.5);
    }
    return color;
}
