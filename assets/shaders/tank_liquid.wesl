//!@capability lunco.medium.v1
import super::medium::MediumSample;
import super::sun_direction::{scene_sun, sun_in_object, sun_past_objects};
import super::volume::{VolumeLight, VolumeRay, no_light};

//! The liquid in a round tank, as `LunCo.Storage.TankLiquid` says it lies. The Cylinder on Y is the inside of the tank.
//! The model gives the volumes: a pool at each end, a film on the wall and 16 drops between them. The waves are the
//! modes of a round tank with the model's phases. Where each drop floats is by eye.
//! `cut` 1 shows a tank that is cut open along its axis: only the half with z < 0. Oxygen and methane are nearly
//! clear, so `color` and `light_cd_m2`, the light the liquid gives by itself, are there to tell them apart.

//!@default radius_m 4.4
//!@default height_m 18.0
//!@ui      cut 0 1 "Draw only the half with z < 0"
//!@default cut 0.0
//!@ui      color color "Colour of the liquid"
//!@default color 0.16,0.42,0.95
//!@ui      light_cd_m2 0 30000 "Light the liquid gives by itself"
//!@default light_cd_m2 0.0
//!@default seed 0.0
//!@default lower_m 1.0
//!@default upper_m 0.0
//!@default loose 0.0
//!@default film_m 0.0
//!@default drop_m 0.0
//!@default wave_m 0.0
//!@default tilt_x 0.0
//!@default tilt_z 0.0
//!@default ring_sin 0.0
//!@default ring_cos 1.0
//!@default saddle_sin 0.0
//!@default saddle_cos 1.0
//!@default port_x 0.0
//!@default swell_m 0.0
//!@default current 0.0
//!@default current_m 0.0
struct Material {
    radius_m: f32,
    height_m: f32,
    cut: f32,
    light_cd_m2: f32,
    color: vec3<f32>,
    seed: f32,
    lower_m: f32,
    upper_m: f32,
    loose: f32,
    film_m: f32,
    drop_m: f32,
    wave_m: f32,
    tilt_x: f32,
    tilt_z: f32,
    ring_sin: f32,
    ring_cos: f32,
    saddle_sin: f32,
    saddle_cos: f32,
    /// Where the opening in the lower end is, from the axis.
    port_x: f32,
    swell_m: f32,
    current: f32,
    current_m: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

const DROPS = 16;

fn melt(a: f32, b: f32, k: f32) -> f32 { let h = clamp(0.5 + 0.5*(b - a)/k, 0.0, 1.0); return mix(b, a, h) - k*h*(1.0 - h); }
fn chance(n: f32, seed: f32) -> f32 { return fract(sin(n*91.345 + seed*7.7)*47453.545); }

/// Height of the surface over its mean, for the place `q` = xz/radius: the wave in rings, J0(3.83 r), the one with two
/// crests round the wall, about J2(3.05 r), and the slope.
fn swell(q: vec2<f32>, m: Material) -> f32 {
    let s = min(dot(q, q), 1.0);
    let ring = 1.0 - s*(3.671 - s*(3.369 - s*(1.374 - 0.273*s)));
    let saddle = (q.x*q.x - q.y*q.y)*(1.35 - 0.55*s);
    return m.wave_m*(0.75*ring*m.ring_cos + 0.45*saddle*m.saddle_cos) - m.radius_m*dot(q, vec2<f32>(m.tilt_x, m.tilt_z));
}

/// What the flow does to the surface: a dome over the inlet with ripples that run out from it, or a dip over the outlet.
fn welling(at: vec2<f32>, m: Material) -> f32 {
    if abs(m.swell_m) < 0.002 { return 0.0; }
    let away = length(at - vec2<f32>(m.port_x, 0.0)); let wide = 0.42*m.radius_m;
    return m.swell_m*(1.15*exp(-away*away/(wide*wide)) - 0.10) + 0.11*abs(m.swell_m)*sin(3.4*away - 2.2*sign(m.swell_m)*m.current_m)*exp(-0.35*away);
}

/// Metres to the liquid, below 0 inside it. `p.y` counts from the lower end.
fn liquid(p: vec3<f32>, m: Material) -> f32 {
    let r = length(p.xz); let wave = swell(p.xz/m.radius_m, m) + welling(p.xz, m);
    var d = 1.0e3;
    if m.lower_m > 0.002 { d = (p.y - m.lower_m - wave*min(1.0, m.lower_m))*0.8; }
    if m.upper_m > 0.002 { d = min(d, (m.height_m - p.y - m.upper_m - wave*min(1.0, m.upper_m))*0.8); }
    if m.loose > 0.004 {
        // What is loose fills a shorter part of the gap the more of it has come to rest.
        let gap = max(0.0, m.height_m - m.lower_m - m.upper_m); let lean = (m.upper_m + 1.0e-4)/(m.lower_m + m.upper_m + 2.0e-4);
        let from_y = m.lower_m + gap*(1.0 - m.loose)*lean; let to_y = from_y + gap*m.loose;
        // The film: thicker in slow ridges that run along the wall, thin at its trailing edge.
        let a = atan2(p.z, p.x);
        let ridge = 1.0 + 0.35*sin(3.0*a + 0.5*p.y + m.seed + 0.6*m.saddle_sin) + 0.25*sin(5.0*a - 0.8*p.y + 2.0*m.seed + 0.5*m.ring_sin);
        let ends = smoothstep(from_y - 1.5, from_y + 0.5, p.y)*(1.0 - smoothstep(to_y - 2.5, to_y + 0.3, p.y));
        let film = m.film_m*ridge*ends;
        if m.film_m > 0.01 { d = melt(d, (m.radius_m - film - r)*0.8 + 0.3*(1.0 - ends), 0.35); }
        if m.drop_m > 0.02 && p.y > from_y - 2.0*m.drop_m - 1.0 && p.y < to_y + 2.0*m.drop_m + 1.0 {
            for (var i = 0; i < DROPS; i += 1) {
                let n = f32(i); let size = m.drop_m*(0.72 + 0.5*chance(n + 40.0, m.seed));
                let turn = 6.2832*fract(0.618*n + 0.1*m.seed) + 0.25*m.saddle_cos*sin(n); let out = max(0.0, m.radius_m - size)*0.85*sqrt(chance(n + 20.0, m.seed));
                let c = vec3<f32>(out*cos(turn), mix(from_y, to_y, (n + 0.5)/f32(DROPS)) + 0.4*m.ring_sin*sin(2.0*n), -abs(out*sin(turn)));
                let q = p - select(vec3<f32>(c.x, c.y, c.z*sign(sin(7.0*n))), c, m.cut > 0.5);
                let away = length(q);
                if away > size + 1.5 { d = min(d, away - size - 0.4); continue; }
                let wobble = 0.12*size*(sin(2.6*q.x/size + 2.0*m.ring_sin + n) + sin(2.9*q.y/size + 2.0*m.saddle_cos - n));
                d = melt(d, (away - size + wobble)*0.8, 0.45);
            }
        }
    }
    return max(d, max(r - m.radius_m, max(-p.y, p.y - m.height_m)));
}

fn hash(c: vec3<f32>) -> f32 { let q = fract(c*vec3<f32>(0.1031, 0.1030, 0.0973)); let s = q + dot(q, q.yzx + 33.33); return fract((s.x + s.y)*s.z); }
fn cloud(p: vec3<f32>) -> f32 {
    let i = floor(p); let f = fract(p); let u = f*f*(3.0 - 2.0*f); let e = vec2<f32>(0.0, 1.0);
    return mix(mix(mix(hash(i), hash(i + e.yxx), u.x), mix(hash(i + e.xyx), hash(i + e.yyx), u.x), u.y),
               mix(mix(hash(i + e.xxy), hash(i + e.yxy), u.x), mix(hash(i + e.xyy), hash(i + e.yyy), u.x), u.y), u.z);
}
/// Which way the liquid goes, at most about 1: up over the inlet, out along the surface and down at the wall, or to the outlet.
fn drift(p: vec3<f32>, m: Material) -> vec3<f32> {
    let deep = max(m.lower_m, 0.5); let x = clamp(p.x, -m.radius_m, m.radius_m);
    if m.current < 0.0 { let d = vec3<f32>(m.port_x, 0.0, 0.0) - vec3<f32>(x, p.y, p.z); return d/(length(d) + 1.2); }
    let w = 0.24*m.radius_m; let t = tanh((x - m.port_x)/w); let low = tanh((-m.radius_m - m.port_x)/w); let high = tanh((m.radius_m - m.port_x)/w);
    let turn = t - mix(low, high, (x + m.radius_m)/(2.0*m.radius_m)); let y = 3.1416*clamp(p.y/deep, 0.0, 1.0);
    return vec3<f32>(-turn*3.1416/deep*cos(y)*w, ((1.0 - t*t)/w - (high - low)/(2.0*m.radius_m))*sin(y)*w, 0.0);
}
/// Lighter and darker liquid that the current carries along, 0 to 1. Two patterns take turns, so that none is drawn out for long.
fn veins(p: vec3<f32>, m: Material) -> f32 {
    let way = drift(p, m); let far = 2.4; var sum = 0.0;
    for (var k = 0; k < 2; k += 1) {
        let phase = fract(m.current_m/far + 0.5*f32(k)); let turn = floor(m.current_m/far + 0.5*f32(k));
        let q = p - way*far*(phase - 0.5) + vec3<f32>(17.3*turn + 5.1*f32(k), 3.7*turn, 0.0);
        // Smeared along the current, which makes streaks of it.
        var streak = 0.0; for (var i = 0; i < 11; i += 1) { streak += cloud((q + way*0.36*f32(i - 5))*vec3<f32>(2.4, 2.4, 1.0)); }
        sum += (1.0 - abs(2.0*phase - 1.0))*(0.5 + 2.0*(streak/11.0 - 0.5));
    }
    return sum;
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    let p = position + vec3<f32>(0.0, 0.5*m.height_m, 0.0);
    let inside = (m.cut < 0.5 || p.z < 0.0) && liquid(p, m) < 0.0;
    return MediumSample(select(0.0, 1.5, inside), 0.0, m.color, m.color*m.light_cd_m2*0.4);
}
fn medium_majorant(m: Material) -> f32 { return 1.5; }

fn slope(p: vec3<f32>) -> vec3<f32> {
    let e = vec2<f32>(0.03, -0.03);
    return normalize(e.xyy*liquid(p + e.xyy, mat) + e.yyx*liquid(p + e.yyx, mat) + e.yxy*liquid(p + e.yxy, mat) + e.xxx*liquid(p + e.xxx, mat));
}

fn light_along(ray: VolumeRay) -> VolumeLight {
    let eye = ray.start + vec3<f32>(0.0, 0.5*mat.height_m, 0.0); let v = ray.direction;
    let a = max(dot(v.xz, v.xz), 1.0e-9); let b = dot(eye.xz, v.xz); let h = b*b - a*(dot(eye.xz, eye.xz) - mat.radius_m*mat.radius_m);
    if h <= 0.0 { return no_light(); }
    let flat_y = select(v.y, 1.0e-6, abs(v.y) < 1.0e-6); let y0 = -eye.y/flat_y; let y1 = (mat.height_m - eye.y)/flat_y;
    var from_m = max(max(0.0, (-b - sqrt(h))/a), min(y0, y1)); var to_m = min(min(ray.solid_m, (-b + sqrt(h))/a), max(y0, y1));
    if mat.cut > 0.5 {
        let pane = -eye.z/select(v.z, 1.0e-6, abs(v.z) < 1.0e-6);
        if v.z < 0.0 { from_m = max(from_m, pane); } else { if eye.z >= 0.0 { return no_light(); } to_m = min(to_m, pane); }
    }
    if to_m <= from_m { return no_light(); }
    var at = from_m + 0.001; var hit = false;
    for (var i = 0; i < 72; i += 1) {
        let d = liquid(eye + v*at, mat);
        if d < 0.006 { hit = true; break; }
        at += max(d, 0.012); if at > to_m { break; }
    }
    if !hit { return no_light(); }
    let p = eye + v*at; let pane = at - from_m < 0.05;
    let n = select(slope(p), -v, pane);
    // How much liquid lies behind the point.
    var deep = 0.0; let stride = min(0.7, (to_m - at)/12.0);
    for (var i = 0; i < 12; i += 1) { deep += stride*clamp(0.5 - liquid(eye + v*(at + stride*(f32(i) + 0.5)), mat)/0.2, 0.0, 1.0); }
    let edge = pow(1.0 - abs(dot(n, v)), 4.0);
    let sun = scene_sun(); let toward = sun_in_object(sun, ray.local_from_world);
    let sunlight = sun.illuminance*sun_past_objects(sun, ray.world_start + ray.world_direction*at, ray.pixel);
    let lit = sunlight*(0.25 + 0.75*max(dot(n, toward), 0.0))*0.12/3.1416;
    let clear = exp(-0.35*deep*(1.0 - mat.color)); let tint = mix(mat.color, vec3<f32>(0.9, 0.96, 1.0), 0.12*exp(-0.8*deep));
    var light = tint*(lit + mat.light_cd_m2*(0.40 + 0.60*exp(-0.12*deep)))*(0.6 + 0.4*clear);
    let skin = abs(liquid(p + vec3<f32>(0.0, 0.0, select(0.0, -0.04, pane)), mat));
    if pane { light += mat.light_cd_m2*1.3*exp(-pow(skin/0.06, 2.0))*vec3<f32>(0.8, 0.92, 1.0); }
    else {
        let lamp = normalize(vec3<f32>(-0.35, 0.65, 0.68)); let back = reflect(v, n);
        light += (mat.light_cd_m2*(0.7*edge + 2.5*pow(max(dot(back, lamp), 0.0), 70.0)) + sunlight*(0.05*edge + 0.6*pow(max(dot(back, toward), 0.0), 200.0)))*vec3<f32>(0.9, 0.96, 1.0);
    }
    let strong = min(abs(mat.current), 1.0)*smoothstep(0.0, 0.15, mat.lower_m - p.y + 0.6);
    if strong > 0.01 {
        // Streaks where the liquid moves, calm where it does not, and a lighter stream that rises from the inlet.
        let go = strong*smoothstep(0.05, 0.55, length(drift(p, mat))); let vein = clamp(veins(p, mat), 0.0, 1.0);
        light *= 1.0 + go*1.3*(vein - 0.5);
        light += tint*mat.light_cd_m2*go*1.0*smoothstep(0.55, 0.95, vein);
        if mat.current > 0.0 {
            let wide = 0.35 + 0.16*p.y; let off = length(p.xz - vec2<f32>(mat.port_x, 0.0))/wide;
            light += mix(tint, vec3<f32>(1.0), 0.35)*mat.light_cd_m2*strong*(0.35 + 0.65*vein)*1.1*exp(-off*off)*exp(-0.16*p.y);
        }
    }
    return VolumeLight(light, clamp(0.45 + 0.5*(1.0 - exp(-0.6*deep)) + 0.3*edge, 0.0, 0.96), at);
}
