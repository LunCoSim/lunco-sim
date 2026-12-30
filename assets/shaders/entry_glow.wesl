//!@capability lunco.medium.v1
import super::blackbody_radiance::blackbody_radiance;
import super::medium::MediumSample;
import super::plume_field::periodic_noise;
import super::volume::{VolumeLight, VolumeRay, no_light};
import super::volume_resolution::volume_march_start;

//! Hot air round a vehicle that enters an atmosphere, drawn by marching each pixel's
//! ray through a Sphere of radius `bound_m` round it. Local frame: the vehicle's, in
//! metres and without scale, its middle at the origin and its long axis on Y.
//!
//! The vehicle is a cylinder with rounded rims: `radius_m`, `length_m` over all and
//! `rim_m`, the radius of the rims. A capsule is a short one, a stage a long one. With `nose_m`
//! its +Y end draws in to a point over that length, as the nose of a rocket does.
//! Three parts give light: a layer on the side that meets the air, a wake of hot gas
//! that streams off the edges, and the hull itself where a ray ends on it.
//!
//! LunCo.Effects.EntryShockLayer gives the luminance of the layer and its thickness,
//! the length of the wake, the way of the pattern and the direction of the stream;
//! LunCo.Effects.HeatShieldTile the temperature of the hull where the stream meets it
//! head-on. The colours, the three depths of the layer and the wake's strength are
//! set by eye.
//!
//! The path tracer reads the layer and the wake through `medium_at`: gas that emits and
//! stops no light. The glow of the hull is not in it, because it belongs to a surface and
//! not to a place in the gas. A hull that glows in a traced picture has a material that emits.

//!@ui      layer_luminance_cd_m2 0 50000 "Luminance of the layer head-on (driven)"
//!@default layer_luminance_cd_m2 0.0
//!@default layer_m         0.0
//!@default wake_m          0.0
//!@default surface_k       0.0
//!@default emissivity      0.88
//!@default stream_x        0.0
//!@default stream_y        0.0
//!@default stream_z        0.0
//!@default flow_phase_sin  0.0
//!@default flow_phase_cos  1.0
//!@default radius_m        4.5
//!@default length_m        50.0
//!@default rim_m           2.0
//!@default nose_m          0.0
//!@default skin_m          0.4
//!@default bound_m         80.0
//!@default steps           40.0
//!@default wake_strength   1.35
//!@ui      inner_color color "Layer at the hull"
//!@default inner_color     1.0,0.62,0.36
//!@ui      middle_color color "Middle of the layer, and the wake near the hull"
//!@default middle_color    1.0,0.3,0.15
//!@ui      outer_color color "Outer edge of the layer, and the wake far behind"
//!@default outer_color     0.78,0.18,0.36
struct Material {
    layer_luminance_cd_m2: f32,
    layer_m: f32,
    wake_m: f32,
    surface_k: f32,
    emissivity: f32,
    stream_x: f32,
    stream_y: f32,
    stream_z: f32,
    flow_phase_sin: f32,
    flow_phase_cos: f32,
    radius_m: f32,
    length_m: f32,
    rim_m: f32,
    nose_m: f32,
    skin_m: f32,
    bound_m: f32,
    steps: f32,
    wake_strength: f32,
    inner_color: vec3<f32>,
    middle_color: vec3<f32>,
    outer_color: vec3<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

/// The layer ends this many shock distances from the hull.
const LAYER_REACH = 10.0;

/// The stream and the two directions across it: `along` is the vehicle's long axis as
/// the stream sees it, `side` is square to both.
struct Frame { side: vec3<f32>, along: vec3<f32>, stream: vec3<f32>, across: f32 }

fn stream_frame(stream: vec3<f32>) -> Frame {
    let tilted = vec3<f32>(0.0, 1.0, 0.0) - stream*stream.y;
    let across = length(tilted);
    var along = vec3<f32>(1.0, 0.0, 0.0);
    if across > 1.0e-3 { along = tilted/across; }
    else { along = normalize(along - stream*stream.x); }
    return Frame(cross(stream, along), along, stream, across);
}
fn in_frame(f: Frame, p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(p, f.side), dot(p, f.along), dot(p, f.stream));
}

/// A colour with a luminance of one.
fn tint(color: vec3<f32>) -> vec3<f32> {
    return color/max(dot(color, vec3<f32>(0.2126, 0.7152, 0.0722)), 1.0e-4);
}
/// Moves the first sample of each pixel, so few samples do not show as bands.
fn jitter(p: vec2<f32>) -> f32 { return fract(52.9829189*fract(dot(p, vec2<f32>(0.06711056, 0.00583715)))); }
fn phase(m: Material) -> f32 { return atan2(m.flow_phase_sin, m.flow_phase_cos)*1024.0/6.283185307179586; }
fn rim(m: Material) -> f32 { return clamp(m.rim_m, 0.0, min(m.radius_m, 0.5*m.length_m)); }

/// How far into the nose a height is: 0 below it, 1 at the tip.
fn into_nose(y: f32, m: Material) -> f32 {
    if m.nose_m <= 0.0 { return 0.0; }
    let long = min(m.nose_m, m.length_m);
    return clamp((y - 0.5*m.length_m + long)/long, 0.0, 1.0);
}
/// Radius of the hull that far into the nose, over that of the vehicle: a rounded ogive.
fn taper(k: f32) -> f32 { return sqrt(max(4.0e-4, 1.0 - pow(k, 2.2))); }

/// Distance to the vehicle, negative inside. Beside the nose it is measured square to the axis,
/// which is near enough for a glow.
fn body(p: vec3<f32>, m: Material) -> f32 {
    let k = into_nose(p.y, m);
    if k > 0.0 {
        let gap = length(p.xz) - m.radius_m*taper(k); let above = max(p.y - 0.5*m.length_m, 0.0);
        return select(gap, length(vec2<f32>(max(gap, 0.0), above)), gap > 0.0 || above > 0.0);
    }
    let q = vec2<f32>(length(p.xz) - m.radius_m, abs(p.y) - 0.5*m.length_m) + rim(m);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rim(m);
}
/// Which way the hull faces at the place nearest to a point.
fn outward(p: vec3<f32>, m: Material) -> vec3<f32> {
    let r = length(p.xz); let k = into_nose(p.y, m);
    let q = vec2<f32>(r - m.radius_m, abs(p.y) - 0.5*m.length_m) + rim(m);
    var n = max(q, vec2<f32>(0.0));
    // The slope of `taper`.
    if k > 0.0 { n = vec2<f32>(1.0, m.radius_m*1.1*pow(k, 1.2)/(min(m.nose_m, m.length_m)*taper(k))); }
    if n.x + n.y < 1.0e-5 { n = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), q.x > q.y); }
    n = normalize(n);
    let out = p.xz/max(r, 1.0e-5);
    return vec3<f32>(out.x*n.x, select(-1.0, 1.0, p.y >= 0.0)*n.y, out.y*n.x);
}

/// Light in each metre of the layer, for a luminance of one seen head-on.
fn layer(p: vec3<f32>, d: f32, f: Frame, m: Material) -> vec3<f32> {
    let reach = LAYER_REACH*m.layer_m;
    let facing = smoothstep(-0.25, 0.75, -dot(outward(p, m), f.stream));
    if d > reach || facing < 0.01 { return vec3<f32>(0.0); }
    let q = in_frame(f, p)/m.radius_m - vec3<f32>(0.0, 0.0, phase(m));
    let thick = 0.7 + 0.5*periodic_noise(q, 2.25, 0.0);
    let depth = vec3<f32>(0.62, 2.0, 4.7)*m.layer_m;
    let part = vec3<f32>(0.49, 0.39, 0.12)/depth*exp(-max(d, 0.0)/(depth*thick));
    return (tint(m.inner_color)*part.x + tint(m.middle_color)*part.y + tint(m.outer_color)*part.z)
        *facing*(1.0 - smoothstep(0.4*reach, reach, d));
}

/// Light in each metre of the wake, for a layer with a luminance of one. `q` is a point as
/// (sideways, along, way down the stream since its air passed the vehicle). Detail finer
/// than `step` fades out: sampled too thinly it shows as ripples.
fn wake(q: vec3<f32>, f: Frame, step: f32, m: Material) -> vec3<f32> {
    let run = q.z; let r = m.radius_m;
    if run <= 0.0 || m.wake_m <= 0.0 { return vec3<f32>(0.0); }
    // Outline of the vehicle as the stream sees it: a round disc along its axis, a long
    // rounded rectangle across it.
    // The nose shows in it only from the side: head-on the hull behind it hides its shape.
    let from_side = smoothstep(0.3, 0.8, f.across)*select(0.0, 1.0, q.y > 0.0 && m.nose_m > 0.0);
    let half = r*mix(1.0, taper(into_nose(q.y/max(f.across, 0.3), m)), from_side);
    let high = 0.5*m.length_m*f.across + r*abs(f.stream.y)*(1.0 - from_side);
    let corner = min(clamp(r*abs(f.stream.y), rim(m), r), min(half, high));
    let c = abs(q.xy) - vec2<f32>(half, high) + corner;
    let outline = length(max(c, vec2<f32>(0.0))) + min(max(c.x, c.y), 0.0) - corner;
    let edge = outline - 0.05*run; let width = 0.18*r + 0.055*run;
    if edge > 2.2*width { return vec3<f32>(0.0); }
    let grain = vec3<f32>(7.0*q.xy/r, run/r - phase(m));
    let fine = mix(0.5, periodic_noise(grain, 0.72, 11.0), 1.0 - smoothstep(0.08, 0.22, step/r));
    let coarse = mix(0.5, periodic_noise(grain, 0.32, 29.0), 1.0 - smoothstep(0.2, 0.55, step/r));
    let streak = smoothstep(0.2, 0.85, 0.65*coarse + 0.35*fine);
    let sheet = exp(-edge*edge/(width*width)); let fill = 1.0 - smoothstep(-0.8*r, 0.1*r, edge);
    let cooled = run/m.wake_m;
    let left = exp(-cooled)*(1.0 - smoothstep(3.0, 4.5, cooled))*smoothstep(0.2, 1.5, run/r)*streak;
    return (tint(mix(m.middle_color, m.outer_color, clamp(0.4*cooled, 0.0, 1.0)))*sheet
        + tint(m.outer_color)*0.1*fill)*m.wake_strength/r*left;
}

/// How far down the stream the air that passes the vehicle at a place along it leaves it, for
/// each metre along the vehicle.
fn lean(f: Frame, m: Material) -> f32 {
    let slim = 2.0*m.radius_m/m.length_m;
    return f.stream.y*f.across/(f.across*f.across + slim*slim);
}
/// The wake's light ends inside the bound, or the bound would show as an edge.
fn inside_bound(p: vec3<f32>, m: Material) -> f32 { return 1.0 - smoothstep(0.7, 1.0, length(p)/m.bound_m); }

fn stream_of(m: Material) -> vec3<f32> { return vec3<f32>(m.stream_x, m.stream_y, m.stream_z); }
/// Whether the air gives light.
fn air_glows(m: Material) -> bool {
    return dot(stream_of(m), stream_of(m)) >= 0.25 && m.radius_m > 0.0 && m.layer_luminance_cd_m2 > 0.0 && m.layer_m > 0.0;
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    var light = vec3<f32>(0.0);
    if air_glows(m) {
        let f = stream_frame(normalize(stream_of(m)));
        var q = in_frame(f, position); q.z -= lean(f, m)*q.y;
        light = m.layer_luminance_cd_m2*(layer(position, body(position, m), f, m)
            + wake(q, f, 0.0, m)*inside_bound(position, m));
    }
    return MediumSample(0.0, 0.0, vec3<f32>(0.0), light);
}

fn medium_majorant(m: Material) -> f32 { return 0.0; }

/// Where a ray enters and leaves a sphere round the origin; leaves before it enters when it misses.
fn sphere(eye: vec3<f32>, ray: vec3<f32>, radius: f32) -> vec2<f32> {
    let b = dot(eye, ray); let miss = eye - ray*b; let h = radius*radius - dot(miss, miss);
    if h <= 0.0 { return vec2<f32>(1.0, 0.0); }
    return vec2<f32>(-b - sqrt(h), -b + sqrt(h));
}

fn light_along(ray: VolumeRay) -> VolumeLight {
    let flow = stream_of(mat); let bright = air_glows(mat);
    // Nothing to see: no air stream, or no light in the air and a hull below a dull red.
    if dot(flow, flow) < 0.25 || mat.radius_m <= 0.0 || (!bright && mat.surface_k < 700.0) { return no_light(); }
    let eye = ray.start; let toward = ray.direction; let solid = ray.solid_m;
    let bound = sphere(eye, toward, mat.bound_m);
    let from_m = max(0.0, bound.x); let to_m = min(solid, bound.y);
    if to_m <= from_m { return no_light(); }
    let f = stream_frame(normalize(flow));
    let start = volume_march_start(ray.pixel, jitter(ray.pixel), phase(mat));
    var light = vec3<f32>(0.0);
    if bright {
        // The layer: long steps far from the hull, short ones close to it.
        let reach = LAYER_REACH*mat.layer_m;
        let near_hull = sphere(eye, toward, length(vec2<f32>(mat.radius_m, 0.5*mat.length_m)) + reach);
        let last = min(to_m, near_hull.y);
        var at = max(from_m, near_hull.x) + start*0.47*mat.layer_m;
        let count = clamp(mat.steps, 12.0, 128.0);
        for (var i = 0.0; i < count; i += 1.0) {
            if at >= last { break; }
            let p = eye + toward*at; let d = body(p, mat);
            let step = min(max(d - reach, clamp(0.4*d, 0.47*mat.layer_m, 3.1*mat.layer_m)), last - at);
            light += layer(p, d, f, mat)*step; at += step;
        }
        // The wake: even steps through the slanted box that holds it. Steps that followed the
        // hull's distance would show its contours in the gas.
        let run_m = 4.5*mat.wake_m; let wide = 0.17*run_m + 0.4*mat.radius_m;
        let slant = lean(f, mat);
        var e = in_frame(f, eye); e.z -= slant*e.y;
        var w = in_frame(f, toward); w.z -= slant*w.y;
        let high = 0.5*mat.length_m*f.across + mat.radius_m*abs(f.stream.y);
        let low_corner = vec3<f32>(-mat.radius_m - wide, -high - wide, 0.0);
        let high_corner = vec3<f32>(mat.radius_m + wide, high + wide, run_m);
        let safe = select(vec3<f32>(-1.0), vec3<f32>(1.0), w >= vec3<f32>(0.0))*max(abs(w), vec3<f32>(1.0e-6));
        let a = (low_corner - e)/safe; let b = (high_corner - e)/safe;
        let first = min(a, b); let final_m = max(a, b);
        let in_m = max(from_m, max(first.x, max(first.y, first.z)));
        let out_m = min(to_m, min(final_m.x, min(final_m.y, final_m.z)));
        if out_m > in_m {
            let n = clamp(ceil((out_m - in_m)/(0.18*mat.radius_m)), 4.0, 0.7*count); let step = (out_m - in_m)/n;
            for (var i = 0.0; i < n; i += 1.0) {
                let at_m = in_m + (i + start)*step;
                light += wake(e + w*at_m, f, step, mat)*step*inside_bound(eye + toward*at_m, mat);
            }
        }
        light *= mat.layer_luminance_cd_m2;
    }
    if solid <= to_m {
        let p = eye + toward*solid;
        if abs(body(p, mat)) < mat.skin_m {
            // Heating falls with the angle to the stream, and a face that radiates its heat
            // away has a temperature of the fourth root of it.
            let facing = max(-dot(outward(p, mat), f.stream), 0.0);
            light += blackbody_radiance(mat.surface_k*sqrt(sqrt(facing)))*clamp(mat.emissivity, 0.0, 1.0);
        }
    }
    // The near side of the bound stands for all of the glow.
    return VolumeLight(light, 0.0, from_m);
}
