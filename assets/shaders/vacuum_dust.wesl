//!@capability lunco.medium.v1
import bevy_pbr::render::mesh_view_bindings::globals;
import lunco::shaders::lunco_noise::vnoise;
import lunco::shaders::medium::MediumSample;
import lunco::shaders::sun_direction::{scene_sun, sun_in_object, sun_past_objects};
import lunco::shaders::volume::{VolumeLight, VolumeRay, no_light};
import lunco::shaders::volume_resolution::volume_march_start;

//! Dust that engines blow off ground without air above it: a flat sheet that opens two degrees and leaves in rays. No dust
//! hangs: when the engines stop, the sheet is gone in a second or two. Where a hull stands between a ring of engines and the
//! ground, gas comes down in a ring `ring_m` in radius and parts there, outwards with the sheet and inwards, where it
//! meets under the vehicle, turns up and swirls against the hull's base as a cloud. LunCo.Effects.VacuumDust gives the flows.
//! Shape and thickness are fits to a simulation of gas and grains round a ship with engines 35 m up (lunar Starship
//! twin, tools/dust); `scale` carries them to other vehicles: engine height when dust starts, over 35 m. The rays and
//! billows are by eye, the rays after NASA's film of Blue Ghost's landing (2025).
//! A Cylinder on Y, `bound_m` in radius and `top_m` high, stands with its lower face on the ground under the ship.
//! `sheet_kg_s` and `cloud_kg_s` say how much soil feeds the two; `front_m` and `tail_m` how far the first and the last
//! grains have flown; `base_m` how high the hull's base is.

//!@default bound_m    170.0
//!@default top_m      26.0
//!@default sheet_kg_s 0.0
//!@default cloud_kg_s 0.0
//!@default front_m    0.0
//!@default tail_m     0.0
//!@default ring_m     0.0
//!@default base_m     30.0
//!@default scale      1.0
//!@default grain_mps  200.0
//!@default steps      48.0
struct Material {
    bound_m: f32,
    top_m: f32,
    sheet_kg_s: f32,
    cloud_kg_s: f32,
    front_m: f32,
    tail_m: f32,
    ring_m: f32,
    base_m: f32,
    scale: f32,
    grain_mps: f32,
    steps: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

const PI = 3.14159265359;

fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }

/// The share of the last grains still within `r`: they left at all speeds, the fastest being `tail` metres away by now.
fn left(r: f32, tail: f32) -> f32 { if tail < 0.5 { return 1.0; } let x = min(1.0, (r + 4.0)/tail); return pow(x, 1.3)*(1.0 - smoothstep(500.0, 950.0, tail)); }

/// The ring is not a line: bumps and gusts push it in and out by a sixth or so.
fn ring_at(d: vec2<f32>, m: Material, t: f32) -> f32 { return max(m.ring_m, 0.0)*(0.80 + 0.28*vnoise(vec3<f32>(d*3.1, t*0.9)) + 0.14*vnoise(vec3<f32>(d*11.0, 4.0 + t*1.7))); }
/// Mean height of the sheet's dust (m).
fn sheet_height(r: f32, m: Material) -> f32 { let s = max(m.scale, 0.01); return 0.28*s + 2.3e-4*r*r/s; }
/// Extinction (1/m) of the sheet, `p` counted from the ground under the ship. Where it stays under `least` it is zero: most
/// points of a ray are above the sheet or between its rays, and the noise there would cost as much as the dust itself.
fn sheet(p: vec3<f32>, m: Material, t: f32, least: f32) -> f32 {
    let r = length(p.xz); if r < 0.5 || r > m.bound_m || p.y < 0.0 { return 0.0; }
    let mean = sheet_height(r, m); if p.y > 6.75*mean { return 0.0; }
    let there = (1.0 - smoothstep(0.35*m.front_m, m.front_m + 1.0, r))*left(max(r - m.ring_m, 0.0), m.tail_m);
    let edge = 1.0 - smoothstep(0.3*m.bound_m, m.bound_m, r);
    // As much dust in a smaller sheet, or in a slower one, is thicker.
    let size = max(m.scale, 0.01); let strength = m.sheet_kg_s/size*200.0/max(m.grain_mps, 20.0);
    let far = 5.0e-4*strength*there*edge/(1.0 + pow(r/(95.0*size), 2.2));
    // The most there can be here: clumps, heights and rays at their thickest.
    let most = far*1.2/(0.65*mean)*exp(-p.y/(1.35*mean)); if most*39.0 < least { return 0.0; }
    let d = p.xz/r;
    // The ground's bumps part the gas, so the dust leaves in rays; gusts run out with the grains.
    let fine = vnoise(vec3<f32>(d*21.0, t*0.6)); let few = vnoise(vec3<f32>(d*7.5, 31.0 + t*0.3)); let broad = vnoise(vec3<f32>(d*4.5, 7.0 + t*0.5));
    let many = smoothstep(150.0, 800.0, strength); let fine2 = fine*fine; let few2 = few*few; let broad2 = broad*broad;
    let plain = mix(0.05 + 5.0*fine2*fine2*fine2, 0.16 + 1.8*broad2*broad2, many); let split = mix(22.0*few2*few2*few2*few2, 3.0*fine2*fine2, many);
    if most*(plain + 1.5*split) < least { return 0.0; }
    let high = mean*(0.65 + 0.7*broad); let up = p.y/high; if up > 5.0 { return 0.0; }
    // Seen from above, per kg/s: nothing at the ring, 5e-4 from 15 m outside it on (grains of half the mean size), thinner as 1/r beyond 60 m.
    let from_ring = max(r - 0.8*ring_at(d, m, t), 0.0); if from_ring <= 0.0 { return 0.0; }
    let column = far*(1.0 - exp(-from_ring*from_ring/(60.0*size*size)));
    let hair = vnoise(vec3<f32>(d*52.0, r*0.02 - t*3.0)); let clump = vnoise(vec3<f32>(d*9.0, r*0.05 - t*7.0));
    return column/high*exp(-up)*(plain + split*(0.5 + hair))*(0.8 + 0.4*clump);
}
/// Billows that run in along the ground and up under the ship, 0 to 1. Two copies of the noise move and take turns, so that it never stretches.
fn billows(p: vec3<f32>, d: vec2<f32>, t: f32, seed: f32) -> f32 {
    var sum = 0.0;
    for (var k = 0.0; k < 2.0; k += 1.0) {
        let turn = t*1.1 + 0.5*k; let way = fract(turn) - 0.5; let share = 1.0 - 2.0*abs(way); let move_m = way/1.1;
        let q = vec3<f32>(p.x + d.x*11.0*move_m, p.y - 7.0*move_m, p.z + d.y*11.0*move_m) + 37.0*k + 5.3*floor(turn) + seed;
        sum += share*(0.50*vnoise(q*0.27) + 0.28*vnoise(q*0.71 + 3.0) + 0.15*vnoise(q*1.7 + 9.0) + 0.07*vnoise(q*4.1 + 15.0));
    }
    return sum;
}
/// Extinction (1/m) of the cloud under the ship.
fn cloud(p: vec3<f32>, m: Material, t: f32) -> f32 {
    if m.cloud_kg_s < 0.05 || p.y < 0.0 { return 0.0; }
    let r = length(p.xz);
    // Outside the widest ring, or above the highest roof, there is none.
    let inside = 1.0 - clamp((r - 3.0)/max(1.22*m.ring_m - 3.0, 1.0), 0.0, 1.0); if r > 1.22*m.ring_m || p.y > 1.45*(m.base_m*pow(inside, 1.7) + 0.5) { return 0.0; }
    let d = p.xz/max(r, 0.3); let out = ring_at(d, m, t); if r > out { return 0.0; }
    let puff = billows(p, d, t, 0.0);
    // Under the hull it reaches the base; outside, the falling gas holds it down in a cone that ends at the ring.
    let away = clamp((r - 3.0)/max(out - 3.0, 1.0), 0.0, 1.0); let roof = (m.base_m*pow(1.0 - away, 1.7) + 0.5)*(0.55 + 0.9*puff);
    let up = p.y/roof; if up > 1.0 { return 0.0; }
    let column = m.cloud_kg_s*(2.6e-3*exp(-r*r/12.0) + 1.5e-3*pow(1.0 - away, 1.2));
    let low = 0.8 + 0.15*m.base_m; let edge = (1.0 - up)*(1.0 - up)*2.0;
    return column*(0.7*exp(-p.y/low)/low + 0.3/max(roof, 1.0))*edge*(0.04 + 3.4*smoothstep(0.36, 0.72, puff));
}
fn all_dust(p: vec3<f32>, m: Material, t: f32) -> f32 { return sheet(p, m, t, 0.0) + cloud(p, m, t); }

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    return MediumSample(all_dust(position + vec3<f32>(0.0, 0.5*m.top_m, 0.0), m, 0.0), 0.55, vec3<f32>(0.62, 0.6, 0.57), vec3<f32>(0.0));
}
fn medium_majorant(m: Material) -> f32 { return 0.01*(m.sheet_kg_s + m.cloud_kg_s); }

struct Seen { light: vec3<f32>, clear: f32 }
/// March `ray` from `from_m` to `to_m`; `near_end` puts more steps near the far end, where a thin sheet lies on the ground.
fn march(ray: VolumeRay, eye: vec3<f32>, from_m: f32, to_m: f32, n: f32, near_end: bool, with_cloud: bool, start: f32, phase: f32, to_sun: vec3<f32>, into: Seen) -> Seen {
    var o = into; if to_m <= from_m { return o; }
    let sun = scene_sun(); let long = to_m - from_m; let t = globals.time;
    for (var i = 0.0; i < n; i += 1.0) {
        let s = 1.0 - (i + start)/n; let at = select(from_m + long*(1.0 - s), to_m - long*s*s, near_end); let d = select(long/n, 2.0*s*long/n, near_end);
        let least = 1.5e-4/d; let p = eye + ray.direction*at; let c = select(0.0, cloud(p, mat, t), with_cloud); let e = sheet(p, mat, t, least) + c;
        if e > least {
            let part = 1.0 - exp(-e*d);
            // Dust between here and the Sun, from the thickness at this place; the hull's and the ground's shadow come from the scene.
            let deep = mix(2.0*sheet_height(length(p.xz), mat), 5.0, c/e);
            let shade = exp(-0.5*e*min(9.0, deep/max(to_sun.y, 0.05)));
            let lit = sun_past_objects(sun, ray.world_start + ray.world_direction*at, ray.pixel);
            o.light += sun.illuminance*vec3<f32>(0.62, 0.6, 0.57)*(phase*(0.3 + 0.7*shade)*lit*2.3 + 0.0016)*part*o.clear;
            o.clear *= 1.0 - part; if o.clear < 0.02 { break; }
        }
    }
    return o;
}
/// Where the ray is inside a cylinder of radius `r` between the ground and `top`.
fn within(eye: vec3<f32>, toward: vec3<f32>, solid: f32, r: f32, top: f32) -> vec2<f32> {
    let a = max(dot(toward.xz, toward.xz), 1.0e-9); let b = dot(eye.xz, toward.xz); let h = b*b - a*(dot(eye.xz, eye.xz) - r*r); if h <= 0.0 { return vec2<f32>(1.0, 0.0); }
    let y = select(-1.0, 1.0, toward.y >= 0.0)*max(abs(toward.y), 1.0e-6); let y0 = -eye.y/y; let y1 = (top - eye.y)/y;
    return vec2<f32>(max(0.0, max((-b - sqrt(h))/a, min(y0, y1))), min(solid, min((-b + sqrt(h))/a, max(y0, y1))));
}
fn light_along(ray: VolumeRay) -> VolumeLight {
    if (mat.sheet_kg_s < 0.01 || mat.tail_m > 950.0) && mat.cloud_kg_s < 0.05 { return no_light(); }
    let eye = ray.start + vec3<f32>(0.0, 0.5*mat.top_m, 0.0); let toward = ray.direction;
    let wide = within(eye, toward, ray.solid_m, mat.bound_m, min(mat.top_m, 5.0*sheet_height(mat.bound_m, mat))); if wide.y <= wide.x && mat.cloud_kg_s < 0.05 { return no_light(); }
    let sun = scene_sun(); let to_sun = sun_in_object(sun, ray.local_from_world);
    // Henyey and Greenstein's scattering: grains throw most of the light onwards and some straight back.
    let g = 0.5; let k = dot(toward, to_sun);
    let phase = 0.6*(1.0 - g*g)/(4.0*PI*pow(max(1.0 + g*g - 2.0*g*k, 1.0e-3), 1.5)) + 0.4*0.84/(4.0*PI*pow(1.16 + 0.8*k, 1.5));
    let start = volume_march_start(ray.pixel, jitter(ray.pixel), globals.time); var o = Seen(vec3<f32>(0.0), 1.0); let n = clamp(mat.steps, 8.0, 96.0);
    // The sheet before the cloud, the cloud, the sheet behind it.
    var mid = vec2<f32>(1.0, 0.0); if mat.cloud_kg_s >= 0.05 { mid = within(eye, toward, ray.solid_m, 1.25*max(mat.ring_m, 4.0), min(mat.top_m, 1.1*mat.base_m + 0.7)); }
    if mid.y > mid.x {
        if mat.sheet_kg_s >= 0.01 { o = march(ray, eye, wide.x, min(mid.x, wide.y), n, true, false, start, phase, to_sun, o); }
        o = march(ray, eye, mid.x, mid.y, 40.0, true, true, start, phase, to_sun, o);
        if mat.sheet_kg_s >= 0.01 { o = march(ray, eye, max(mid.y, wide.x), wide.y, 0.5*n, true, false, start, phase, to_sun, o); }
    } else if mat.sheet_kg_s >= 0.01 { o = march(ray, eye, wide.x, wide.y, n, true, false, start, phase, to_sun, o); }
    let where_m = select(0.5*(wide.x + wide.y), 0.5*(mid.x + mid.y), mid.y > mid.x);
    return VolumeLight(o.light, 1.0 - o.clear, where_m);
}
