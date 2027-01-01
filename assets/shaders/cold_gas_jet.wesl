//!@capability lunco.medium.v1
import bevy_pbr::render::mesh_view_bindings::globals;
import super::lunco_noise::vnoise;
import super::cloud_light::{even_phase, phase_function, scattered_light};
import super::medium::MediumSample;
import super::sun_direction::{scene_sun, sun_past_objects};
import super::volume::{VolumeLight, VolumeRay, no_light};
import super::volume_resolution::volume_march_start;

//! Cold gas from a small nozzle where there is no air: a fan of fine frozen grains and larger flakes that give no light
//! of their own and show in sunlight. It leaves the middle of the lower face of a Cylinder on Y, `bound_m` in radius and
//! `length_m` high, upwards. LunCo.Propulsion.ColdGasJet says how much light it stops with the valve open: `veil_m`
//! (grains) and `flake_veil_m` over the square of the distance on the axis, and cos^`spread` of the angle beside it;
//! flakes keep closer to the axis. Next to the nozzle the grains are still growing, and `densest` limits what they
//! stop, which keeps the path tracer fast. The fan fades out towards the bound.
//!
//! The gas moves. What is r away left the nozzle r/`gas_mps` ago, the flakes r/`flake_mps` ago, and there is as much of
//! it as the valve let out then: `before`, and each of the last six moves of the valve, `jump_n` in size and `age_n`
//! seconds ago, with the valve's lag `lag_s`. So a pulse flies off as a puff. Not all of it is equally fast, so a
//! puff's ends blur on the way: by `blur` of the time it has flown, set by eye.
//! `lumps` is how unevenly the gas comes out: denser and thinner portions fly outwards with it. `rays` is how much
//! denser and thinner streaks are along the jet, as photographs of the Shuttle's thrusters show them (NASA
//! S39-27-016); they waver. How large lumps and streaks are is set by eye.
//!
//! With `fine` 1 the grains are some 0.15 um across, and scatter blue light about twice as well as red; with 0 they
//! are larger than the wave and white. Flakes are 0.4 as blue; by eye.
//!
//! Close to a planet its light shines on the grains too; without it a jet before the bright ground would look dark.
//! `planet_share` is that light, taken as coming from everywhere, as a share of the Sun's: four times the planet's
//! reflectance times the part of the view that it fills, so 4*0.3*0.5 low over the Earth. The path tracer finds it itself.

//!@ui      veil_m 0 20 "Light lost per metre on the axis, times distance squared (driven)"
//!@default veil_m    0.0
//!@ui      flake_veil_m 0 20 "The same for the larger flakes (driven)"
//!@default flake_veil_m 0.0
//!@default spread    6.24
//!@default gas_mps   880.0
//!@default flake_mps 176.0
//!@default lag_s     0.03
//!@default clock_s   0.0
//!@default before    0.0
//!@default age_1     1000.0
//!@default jump_1    0.0
//!@default age_2     1000.0
//!@default jump_2    0.0
//!@default age_3     1000.0
//!@default jump_3    0.0
//!@default age_4     1000.0
//!@default jump_4    0.0
//!@default age_5     1000.0
//!@default jump_5    0.0
//!@default age_6     1000.0
//!@default jump_6    0.0
//!@ui      lumps 0 1 "How unevenly the gas comes out"
//!@default lumps     0.8
//!@ui      blur 0 0.5 "How much a puff's ends blur on the way"
//!@default blur      0.12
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
    flake_veil_m: f32,
    spread: f32,
    gas_mps: f32,
    flake_mps: f32,
    lag_s: f32,
    clock_s: f32,
    before: f32,
    age_1: f32,
    jump_1: f32,
    age_2: f32,
    jump_2: f32,
    age_3: f32,
    jump_3: f32,
    age_4: f32,
    jump_4: f32,
    age_5: f32,
    jump_5: f32,
    age_6: f32,
    jump_6: f32,
    lumps: f32,
    blur: f32,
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

/// How much of one move of the valve had come through, `since` seconds after it.
fn came(since: f32, jump: f32, lag: f32) -> f32 { return jump*(1.0 - exp(-max(since, 0.0)/lag)); }

/// How far open the valve was for the gas that has flown for `flown` seconds.
fn let_out(flown: f32, m: Material) -> f32 {
    let lag = max(m.lag_s, 1.0e-3) + m.blur*flown;
    return clamp(m.before + came(m.age_1 - flown, m.jump_1, lag) + came(m.age_2 - flown, m.jump_2, lag) + came(m.age_3 - flown, m.jump_3, lag)
        + came(m.age_4 - flown, m.jump_4, lag) + came(m.age_5 - flown, m.jump_5, lag) + came(m.age_6 - flown, m.jump_6, lag), 0.0, 1.0);
}

/// Light lost per metre at a point, to the grains (x) and to the flakes (y); `p.y` is counted from the nozzle.
fn lost(p: vec3<f32>, m: Material) -> vec2<f32> {
    if p.y <= 0.0 { return vec2<f32>(0.0); }
    let r = max(length(p), 1.0e-3); let way = p/r; let across = length(p.xz);
    let fade = (1.0 - smoothstep(0.25, 1.0, p.y/m.length_m))*(1.0 - smoothstep(0.3, 1.0, across/m.bound_m));
    if fade <= 0.0 { return vec2<f32>(0.0); }
    let flown = vec2<f32>(r/max(m.gas_mps, 1.0), r/max(m.flake_mps, 1.0));
    let out = vec2<f32>(let_out(flown.x, m), let_out(flown.y, m));
    if out.x + out.y < 1.0e-3 { return vec2<f32>(0.0); }
    // Lumps and streaks belong to the gas: they are looked up by its direction and by when it left the nozzle.
    let left = vec2<f32>(m.clock_s) - flown;
    let thin = mix(1.0, 1.0 + 1.6*(vnoise(vec3<f32>(way.xz*9.0, left.x*6.0)) - 0.5) + 1.2*(vnoise(vec3<f32>(way.xz*24.0, left.x*4.0 + 31.0)) - 0.5), m.rays);
    let clump = 0.6*vnoise(vec3<f32>(way.xz*5.0 + 17.0, left.y*8.0)) + 0.4*vnoise(vec3<f32>(way.xz*12.0 + 5.0, left.y*13.0));
    let uneven = mix(1.0, 2.4*smoothstep(0.3, 0.75, clump), m.lumps);
    let shape = vec2<f32>(pow(way.y, m.spread), 1.5*pow(way.y, 1.8*m.spread));
    let d = vec2<f32>(m.veil_m, m.flake_veil_m)*shape*out*vec2<f32>(max(thin, 0.0), uneven)/(r*r)*(r/(r + 2.0));
    return d*min(1.0, m.densest/max(d.x + d.y, 1.0e-6))*fade;
}

/// Colour of grains and flakes together.
fn mixed(here: vec2<f32>, m: Material) -> vec3<f32> { return mix(mix(vec3<f32>(1.0), hue(m), 0.4), hue(m), here.x/max(here.x + here.y, 1.0e-9)); }

/// Light scattered more than once (see cloud_light.wesl). `depth` is how many times light is turned round on its way
/// across the fan at this distance. Of a white layer that deep, depth/(2 + depth) comes back; 3 stands for all of it.
fn scattered_again(here: f32, from_nozzle: f32, m: Material) -> f32 {
    let depth = (1.0 - m.asymmetry)*here*from_nozzle; return 3.0*depth/(2.0 + depth);
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    let here = lost(position + vec3<f32>(0.0, 0.5*m.length_m, 0.0), m);
    return MediumSample(here.x + here.y, m.asymmetry, min(mixed(here, m), vec3<f32>(1.0)), vec3<f32>(0.0));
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
    let n = clamp(mat.steps, 16.0, 128.0); let du = (u1 - u0)/n; let j = volume_march_start(ray.pixel, jitter(ray.pixel), globals.time);
    var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let u = u0 + (i + j)*du; let at = near + scale*sinh(u);
        let both = lost(eye + toward*at, mat); let here = both.x + both.y; let part = 1.0 - exp(-here*scale*cosh(u)*du);
        if part > 1.0e-5 {
            let tint = mixed(both, mat); let direct = sun_past_objects(sun, ray.world_start + ray.world_direction*at, ray.pixel);
            let again = scattered_again(here, length(eye + toward*at), mat);
            light += (scattered_light(tint, mat.asymmetry, sun.illuminance*direct, phase, again)
                + sun.illuminance*tint*mat.planet_share*even_phase())*part*clear;
            clear *= 1.0 - part;
        }
    }
    return VolumeLight(light, 1.0 - clear, near);
}
