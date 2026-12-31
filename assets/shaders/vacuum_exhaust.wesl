//!@capability lunco.medium.v1
import bevy_pbr::render::mesh_view_bindings::globals;
import lunco::shaders::lunco_noise::vnoise;
import lunco::shaders::medium::MediumSample;
import lunco::shaders::volume::{VolumeLight, VolumeRay, no_light};

//! Exhaust in vacuum. Nothing holds the gas together, so it opens at once into a wide, thin bell: a bright root
//! at each nozzle and a pale blue fan that fades with the square of the distance. No shock diamonds, no smoke.
//! The jets leave a ring of `count` nozzles of radius `ring_m` round Y, at the top of a Cylinder `length_m` high
//! and `bound_m` in radius, down and `cant` outwards (tangent of the angle). `count` 1 with `ring_m` 0 is one
//! engine on the axis. How the gas spreads is computed: source flow, its density falling as cos^spread of the angle
//! and the square of the distance (Roberts 1963). Inside it burns a flame that wavers, tears into tongues and runs
//! down with the gas; a real flame in vacuum is fainter and steadier: `luminance_cd_m2` and `core_m` are by eye. `level` is thrust against full thrust; `spread` is k = g(g-1)M^2
//! from the gas's ratio of specific heats g and the Mach number M at the exit. Over ground
//! `ground_m` below the nozzles the gas piles up in a thin shock layer. Brightness and colour are by eye.

//!@default bound_m   30.0
//!@default length_m  70.0
//!@default count     1.0
//!@default ring_m    0.0
//!@default cant      0.0
//!@default nozzle_m  0.65
//!@default spread    3.0
//!@default ground_m  1000.0
//!@default level     0.0
//!@ui      luminance_cd_m2 0 2000000 "Luminance at the nozzle at full thrust"
//!@default luminance_cd_m2 400000.0
//!@default core_m    7.0
//!@default steps     72.0
struct Material {
    bound_m: f32,
    length_m: f32,
    count: f32,
    ring_m: f32,
    cant: f32,
    nozzle_m: f32,
    spread: f32,
    ground_m: f32,
    level: f32,
    luminance_cd_m2: f32,
    core_m: f32,
    steps: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

const TURN = 6.28318530718;
const FAN = vec3<f32>(0.34, 0.5, 1.0);
const ROOT = vec3<f32>(1.0, 0.90, 0.78);
const FIRE = vec3<f32>(1.0, 0.46, 0.13);
const EDGE = vec3<f32>(0.55, 0.30, 1.0);
/// The fire ends 2.4 of its widths from its axis, exp(-1.7*2.4^2); its axis sways by at most half a unit each way.
const FAINT = 5.6e-5;
const SWAY = 0.7071068;

fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }

/// Density of one jet against that at its nozzle; `q` across and `s` along the jet's axis.
fn jet(q: vec2<f32>, s: f32, m: Material) -> f32 {
    // The source lies inside the nozzle, one exit radius up: there the flow leaves the lip as a cone.
    let along = s + m.nozzle_m; let r2 = dot(q, q) + along*along;
    return m.nozzle_m*m.nozzle_m/r2*pow(along/sqrt(r2), m.spread);
}
/// How far a jet burns: the tip licks up and down.
fn fire_reach(seed: f32, m: Material, t: f32) -> f32 { return m.core_m*(1.5 + 0.9*vnoise(vec3<f32>(t*5.0, seed, 3.0))); }
/// The burning middle of one jet: `q` across, `s` along, `seed` tells the jets apart. The pattern runs down with the gas.
fn fire(at: vec2<f32>, s: f32, seed: f32, m: Material, t: f32) -> vec3<f32> {
    let w = m.nozzle_m; let x = s/w;                                        // everything in nozzle radii, so that small jets have small flames
    let wide = 0.85 + 0.075*x; let reach = fire_reach(seed, m, t); let down = s/reach; let torn = 0.62*smoothstep(0.05, 1.0, down);
    // Where no pattern can leave any heat, the flame costs no noise: `rest` is the least that tearing takes away.
    let rest = max(0.15*torn, FAINT); let off = max(length(at)/w - SWAY*min(0.055*x, 1.6), 0.0)/wide;
    if down > 5.0 || exp(-1.7*off*off) <= rest { return vec3<f32>(0.0); }
    let sway = vec2<f32>(vnoise(vec3<f32>(x*0.11 - t*6.0, seed, t*1.7)), vnoise(vec3<f32>(x*0.13 - t*6.7, seed + 9.0, 5.0 + t*1.5))) - 0.5;
    let q = at/w - sway*min(0.055*x, 1.6);
    let c = length(q)/wide; let middle = exp(-1.7*c*c); if middle <= rest { return vec3<f32>(0.0); }
    let big = vnoise(vec3<f32>(q*0.9/wide + seed, x*0.16 - t*8.0)); let small = vnoise(vec3<f32>(q*2.6/wide + seed, x*0.42 - t*19.0)); let hair = vnoise(vec3<f32>(q*6.0/wide + seed, x*0.25 - t*15.0));
    let tear = 0.5*big + 0.32*small + 0.18*hair;                            // 0..1, about 0.5
    let body = middle - torn*(1.15 - tear);
    let heat = clamp(body*(0.55 + 0.95*tear)*1.5, 0.0, 1.6); if heat <= 0.0 { return vec3<f32>(0.0); }
    // Pressure waves behind the nozzle: a few brighter knots, fading.
    let knots = 1.0 + 0.7*exp(-x*0.09)*pow(0.5 + 0.5*cos(x*0.95 - 1.2), 4.0);
    let hue = mix(mix(EDGE, FIRE, smoothstep(0.05, 0.40, heat)), ROOT, smoothstep(0.35, 0.95, heat));
    return hue*heat*heat*knots*exp(-0.55*down*down);
}
/// The jet nearest to a point: its place across that jet's axis and the jet's number.
struct Nearest { q: vec2<f32>, seed: f32 }
fn nearest_jet(p: vec3<f32>, m: Material) -> Nearest {
    if m.ring_m <= 0.01 { return Nearest(p.xz, 0.0); }
    let slice = TURN/m.count; let first = round(atan2(p.z, p.x)/slice); let c = cos(first*slice); let s = sin(first*slice);
    return Nearest(vec2<f32>(p.x*c + p.z*s, p.z*c - p.x*s), 3.7*(first + m.count));
}
/// What both lights share: the flicker, the ends of the bounds, and the thrust.
fn strength(p: vec3<f32>, m: Material, t: f32) -> f32 {
    let s = -p.y; let flutter = 0.92 + 0.16*vnoise(vec3<f32>(p.x*0.4, s*0.35 - t*26.0, p.z*0.4 + t*9.0));
    let side = 1.0 - smoothstep(0.55*m.bound_m, m.bound_m, length(p.xz)); let fade = (1.0 - smoothstep(0.6*m.length_m, m.length_m, s))*side;
    let over = select(fade, max(fade, 0.6*side), m.ground_m < m.length_m);
    return flutter*over*m.level*smoothstep(0.003, 0.08, m.level)*m.luminance_cd_m2;   // a dying jet fades out; it does not vanish
}
/// Light of the thin gas per metre at a point; `p.y` is 0 at the nozzles and negative below. It has no fine detail.
fn gas_light(p: vec3<f32>, m: Material, t: f32) -> vec3<f32> {
    let s = -p.y; if s < 0.0 { return vec3<f32>(0.0); }
    var gas = 0.0; let near = nearest_jet(p, m);
    if m.ring_m > 0.01 {
        // The nearest jet and its neighbours, each turned onto the X axis; the others add little here.
        let slice = TURN/m.count; let axis = vec2<f32>(m.ring_m + m.cant*s, 0.0);
        for (var i = -2.0; i <= 2.0; i += 1.0) {
            let c = cos(i*slice); let d = sin(i*slice);
            gas += jet(vec2<f32>(near.q.x*c + near.q.y*d, near.q.y*c - near.q.x*d) - axis, s, m);
        }
    } else { gas = jet(near.q, s, m); }
    // Hypersonic gas is stopped by the ground in a layer about a tenth of the distance thick, up to 12 times as dense.
    let shock = 1.0 + 11.0*smoothstep(0.86*m.ground_m, 0.99*m.ground_m, s);
    // Molecules shine when they collide, and the gas cools as it opens: its light falls faster than its density.
    return FAN*pow(gas, 1.45)*3.0*sqrt(shock)*strength(p, m, t);
}
/// Light of the burning middles per metre at a point.
fn fire_light(p: vec3<f32>, m: Material, t: f32) -> vec3<f32> {
    let s = -p.y; if s < 0.0 { return vec3<f32>(0.0); }
    let near = nearest_jet(p, m); let flame = fire(near.q - vec2<f32>(select(0.0, m.ring_m + m.cant*s, m.ring_m > 0.01), 0.0), s, near.seed, m, t);
    if all(flame <= vec3<f32>(0.0)) { return flame; }
    return flame*0.95*strength(p, m, t);
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    let at = position - vec3<f32>(0.0, 0.5*m.length_m, 0.0);
    return MediumSample(0.0, 0.0, vec3<f32>(0.0), gas_light(at, m, 0.0) + fire_light(at, m, 0.0));
}
fn medium_majorant(m: Material) -> f32 { return 0.0; }

/// The part of a ray, between two distances, inside the cone round the axis that holds every burning middle. Empty: y <= x.
fn fire_part(eye: vec3<f32>, toward: vec3<f32>, from_m: f32, to_m: f32, m: Material) -> vec2<f32> {
    // 2.4 widths and the sway, at the nozzles and per metre below them, round the ring of the nozzles.
    let ring = select(0.0, 1.0, m.ring_m > 0.01); let top = 2.04*m.nozzle_m + ring*m.ring_m; let grow = 0.219 + ring*max(m.cant, 0.0);
    let r0 = top - grow*eye.y; let r1 = -grow*toward.y;   // the cone's radius along the ray
    let a = dot(toward.xz, toward.xz) - r1*r1; let b = dot(eye.xz, toward.xz) - r0*r1; let c = dot(eye.xz, eye.xz) - r0*r0;
    // Steeper than the cone's side: the whole ray.
    if a <= 1.0e-6 { return vec2<f32>(from_m, to_m); }
    let h = b*b - a*c; if h <= 0.0 { return vec2<f32>(0.0); }
    return vec2<f32>(max(from_m, (-b - sqrt(h))/a), min(to_m, (-b + sqrt(h))/a));
}

fn light_along(ray: VolumeRay) -> VolumeLight {
    if mat.level < 0.003 { return no_light(); }
    let eye = ray.start - vec3<f32>(0.0, 0.5*mat.length_m, 0.0); let toward = ray.direction;
    let a = max(dot(toward.xz, toward.xz), 1.0e-9); let b = dot(eye.xz, toward.xz); let c = dot(eye.xz, eye.xz) - mat.bound_m*mat.bound_m;
    let h = b*b - a*c; if h <= 0.0 { return no_light(); }
    let y = select(-1.0, 1.0, toward.y >= 0.0)*max(abs(toward.y), 1.0e-6);
    let y0 = (-mat.length_m - eye.y)/y; let y1 = -eye.y/y;
    let from_m = max(0.0, max((-b - sqrt(h))/a, min(y0, y1))); let to_m = min(ray.solid_m, min((-b + sqrt(h))/a, max(y0, y1)));
    if to_m <= from_m { return no_light(); }
    // Short steps where the ray passes nearest to the axis, long ones far from it: x = near + scale*sinh(u).
    let near = clamp(-b/a, from_m, to_m); let scale = 0.8 + 0.5*mat.ring_m;
    let u0 = asinh((from_m - near)/scale); let u1 = asinh((to_m - near)/scale);
    let steps = clamp(mat.steps, 16.0, 128.0); let j = jitter(ray.pixel); var light = vec3<f32>(0.0);
    // The gas is smooth: a fifth of the steps shows it.
    let n = ceil(steps/5.0); let du = (u1 - u0)/n;
    for (var i = 0.0; i < n; i += 1.0) {
        let u = u0 + (i + j)*du;
        light += gas_light(eye + toward*(near + scale*sinh(u)), mat, globals.time)*scale*cosh(u)*du;
    }
    // The fire has fine tongues: full steps, but only through the cone that it burns in.
    let part = fire_part(eye, toward, from_m, to_m, mat); if part.y <= part.x { return VolumeLight(light, 0.0, near); }
    let v0 = asinh((part.x - near)/scale); let v1 = asinh((part.y - near)/scale);
    let k = max(ceil(steps*(v1 - v0)/(u1 - u0)), 4.0); let dv = (v1 - v0)/k;
    for (var i = 0.0; i < k; i += 1.0) {
        let v = v0 + (i + j)*dv;
        light += fire_light(eye + toward*(near + scale*sinh(v)), mat, globals.time)*scale*cosh(v)*dv;
    }
    return VolumeLight(light, 0.0, near);
}
