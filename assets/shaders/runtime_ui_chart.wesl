//! Runtime UI chart plot (`lunco-ui` `chart.rs`).
//!
//! Draws up to eight series as anti-aliased polylines, a light grid, dashed
//! reference line and vertical event markers from normalized points. A point is
//! `(x, y, valid, 0)` with `x` across the window and `y` up the axis in 0..1;
//! a segment touching an invalid point is a gap and is not drawn. Each fragment
//! finds its column's segments by binary search, so the cost per pixel does not
//! grow with the number of points.
import bevy_ui_render::ui_vertex_output::UiVertexOutput;

const MAX_SERIES: u32 = 8u;
const POINTS: u32 = 256u;
const LINE_HALF_WIDTH: f32 = 0.9;

struct Chart {
    header: vec4<f32>,
    counts: array<vec4<f32>, 2>,
    colors: array<vec4<f32>, 8>,
    grid: vec4<f32>,
    reference_color: vec4<f32>,
    marker_color: vec4<f32>,
    markers: array<vec4<f32>, 4>,
    points: array<vec4<f32>, 2048>,
};

@group(1) @binding(0)
var<uniform> chart: Chart;

fn segment_distance(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
    return length(p - (a + ab * t));
}

// Straight-alpha "over" compositing of `src` with `coverage` onto `dst`.
fn over(dst: vec4<f32>, src: vec4<f32>, coverage: f32) -> vec4<f32> {
    let a = src.a * clamp(coverage, 0.0, 1.0);
    let out_a = a + dst.a * (1.0 - a);
    if (out_a <= 0.0) {
        return vec4<f32>(0.0);
    }
    let rgb = (src.rgb * a + dst.rgb * dst.a * (1.0 - a)) / out_a;
    return vec4<f32>(rgb, out_a);
}

fn line_coverage(distance: f32) -> f32 {
    return 1.0 - smoothstep(LINE_HALF_WIDTH - 0.5, LINE_HALF_WIDTH + 0.5, distance);
}

fn point_px(point: vec4<f32>, size: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(point.x * size.x, (1.0 - point.y) * size.y);
}

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    let size = in.size;
    let px = in.uv * size;
    var color = vec4<f32>(0.0);

    for (var i = 0u; i <= 4u; i++) {
        let gy = clamp(size.y * f32(i) / 4.0, 0.5, size.y - 0.5);
        color = over(color, chart.grid, line_coverage(abs(px.y - gy) + 0.4));
    }

    let marker_count = u32(chart.header.y);
    for (var m = 0u; m < marker_count; m++) {
        let mx = chart.markers[m / 4u][m % 4u] * size.x;
        color = over(color, chart.marker_color, line_coverage(abs(px.x - mx)));
    }

    if (chart.header.w > 0.5) {
        let ry = (1.0 - chart.header.z) * size.y;
        let dash = step(0.4, fract(px.x / 10.0));
        color = over(color, chart.reference_color, line_coverage(abs(px.y - ry)) * dash);
    }

    let series_count = min(u32(chart.header.x), MAX_SERIES);
    for (var s = 0u; s < series_count; s++) {
        let n = u32(chart.counts[s / 4u][s % 4u]);
        if (n < 2u) {
            continue;
        }
        let base = s * POINTS;
        var lo = 0u;
        var hi = n - 1u;
        loop {
            if (lo >= hi) {
                break;
            }
            let mid = (lo + hi + 1u) / 2u;
            if (chart.points[base + mid].x <= in.uv.x) {
                lo = mid;
            } else {
                hi = mid - 1u;
            }
        }
        let first = max(lo, 4u) - 4u;
        let last = min(lo + 4u, n - 1u);
        var best = 1e9;
        for (var i = first; i < last; i++) {
            let a = chart.points[base + i];
            let b = chart.points[base + i + 1u];
            if (a.z < 0.5 || b.z < 0.5) {
                continue;
            }
            best = min(best, segment_distance(px, point_px(a, size), point_px(b, size)));
        }
        color = over(color, chart.colors[s], line_coverage(best));
    }
    return color;
}
