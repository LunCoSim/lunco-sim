//!@capability lunco.medium.v1
import super::lunco_noise::vnoise;
import super::cloud_light::{even_phase, phase_function, scattered_light};
import super::medium::MediumSample;
import super::sun_direction::{scene_sun, sun_past_objects};
import super::volume::{VolumeLight, VolumeRay, no_light};

//! Cold gas from a small nozzle where there is no air: a fan of fine frozen grains that gives no light of its own
//! and shows in sunlight. It leaves the middle of the lower face of a Cylinder on Y, `bound_m` in radius and
//! `length_m` high, upwards. LunCo.Propulsion.ColdGasJet says how much light it stops: `veil_m` over the square of
//! the distance on the axis, and cos^`spread` of the angle beside it. Next to the nozzle, where the gas is opaque
//! in any case, `densest` limits it, which keeps the path tracer fast. The fan fades out at the bound.
//! `rays` is how much denser and thinner streaks are that keep their direction, as photographs of the Shuttle's
//! thrusters show them (NASA S39-27-016); how fine they are is set by eye.
//!
//! Grains form within milliseconds and stay small. With `fine` 1 they are some 0.15 um across, and scatter blue light
//! about twice as well as red; with 0 they are larger than the wave and white.
//!
//! Close to a planet its light shines on the grains too; without it a jet before the bright ground would look dark.
//! `planet_share` is that light, taken as coming from everywhere, as a share of the Sun's: four times the planet's
//! reflectance times the part of the view that it fills, so 4*0.3*0.5 low over the Earth. The path tracer finds it itself.

//!@ui      veil_m 0 20 "Light lost per metre on the axis, times distance squared (driven)"
//!@default veil_m    0.0
//!@default spread    6.24
//!@default bound_m   14.0
//!@default length_m  30.0
//!@default densest   3.0
//!@ui      asymmetry -0.95 0.95 "Where the grains send light: back -, onward +"
//!@default asymmetry 0.6
//!@ui      planet_share 0 1 "Light of a planet close by, as a share of the Sun's"
//!@default planet_share 0.0
//!@ui      rays 0 1 "Streaks along the jet"
//!@default rays      0.35
//!@ui      fine 0 1 "Grains smaller than the light's wave, which send back more blue"
//!@default fine      0.0
//!@default steps     48.0
struct Material {
    veil_m: f32,
    spread: f32,
    bound_m: f32,
    length_m: f32,
    densest: f32,
    asymmetry: f32,
    planet_share: f32,
    rays: f32,
    fine: f32,
    steps: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }

/// Colour of the light that the grains send on.
fn hue(m: Material) -> vec3<f32> { return mix(vec3<f32>(1.0), vec3<f32>(0.72, 0.98, 1.42), m.fine); }

/// Light lost per metre at a point; `p.y` is counted from the nozzle.
fn lost(p: vec3<f32>, m: Material) -> f32 {
    if p.y <= 0.0 { return 0.0; }
    let r2 = max(dot(p, p), 1.0e-6); let r = sqrt(r2); let across = length(p.xz);
    let fade = (1.0 - smoothstep(0.5*m.length_m, m.length_m, p.y))*(1.0 - smoothstep(0.6*m.bound_m, m.bound_m, across));
    let way = p.xz/p.y; let streak = 0.6*vnoise(vec3<f32>(way*8.0, 2.0)) + 0.4*vnoise(vec3<f32>(way*21.0, 6.0));
    return min(m.densest, m.veil_m/r2*pow(p.y/r, m.spread)*(1.0 + 2.0*m.rays*(streak - 0.5)))*fade;
}

/// Light scattered more than once (see cloud_light.wesl). `depth` is how many times light is turned round on its way
/// across the fan at this distance. Of a white layer that deep, depth/(2 + depth) comes back; 3 stands for all of it.
fn scattered_again(here: f32, from_nozzle: f32, m: Material) -> f32 {
    let depth = (1.0 - m.asymmetry)*here*from_nozzle; return 3.0*depth/(2.0 + depth);
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    return MediumSample(lost(position + vec3<f32>(0.0, 0.5*m.length_m, 0.0), m), m.asymmetry, min(hue(m), vec3<f32>(1.0)), vec3<f32>(0.0));
}
fn medium_majorant(m: Material) -> f32 { return select(0.0, m.densest, m.veil_m > 1.0e-4); }

fn light_along(ray: VolumeRay) -> VolumeLight {
    if mat.veil_m <= 1.0e-4 { return no_light(); }
    let eye = ray.start + vec3<f32>(0.0, 0.5*mat.length_m, 0.0); let toward = ray.direction;
    let a = max(dot(toward.xz, toward.xz), 1.0e-9); let b = dot(eye.xz, toward.xz); let c = dot(eye.xz, eye.xz) - mat.bound_m*mat.bound_m;
    let h = b*b - a*c; if h <= 0.0 { return no_light(); }
    let y = select(-1.0, 1.0, toward.y >= 0.0)*max(abs(toward.y), 1.0e-6);
    let y0 = -eye.y/y; let y1 = (mat.length_m - eye.y)/y;
    let from_m = max(0.0, max((-b - sqrt(h))/a, min(y0, y1))); let to_m = min(ray.solid_m, min((-b + sqrt(h))/a, max(y0, y1)));
    if to_m <= from_m { return no_light(); }
    let sun = scene_sun(); let phase = phase_function(clamp(mat.asymmetry, -0.95, 0.95), dot(ray.world_direction, sun.direction));
    // Short steps where the ray passes nearest to the axis, long ones far from it: x = near + scale*sinh(u).
    let near = clamp(-b/a, from_m, to_m); let scale = 0.5;
    let u0 = asinh((from_m - near)/scale); let u1 = asinh((to_m - near)/scale);
    let n = clamp(mat.steps, 16.0, 128.0); let du = (u1 - u0)/n; let j = jitter(ray.pixel);
    var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let u = u0 + (i + j)*du; let at = near + scale*sinh(u);
        let here = lost(eye + toward*at, mat); let part = 1.0 - exp(-here*scale*cosh(u)*du);
        if part > 1.0e-5 {
            let direct = sun_past_objects(sun, ray.world_start + ray.world_direction*at, ray.pixel);
            let again = scattered_again(here, length(eye + toward*at), mat);
            light += (scattered_light(hue(mat), mat.asymmetry, sun.illuminance*direct, phase, again)
                + sun.illuminance*hue(mat)*mat.planet_share*even_phase())*part*clear;
            clear *= 1.0 - part;
        }
    }
    return VolumeLight(light, 1.0 - clear, near);
}
