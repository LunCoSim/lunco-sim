//!@capability lunco.medium.v1
import super::cloud_light::{MULTIPLE_SCATTERING_FOG, even_phase, phase_function, scattered_light};
import super::medium::MediumSample;
import super::mist_field::{Mist, fog, fog_reach};
import super::sun_direction::{scene_sun, sun_in_object, sun_in_site, sun_past_objects};
import super::volume::{VolumeLight, VolumeRay, no_light};
import super::volume_resolution::volume_march_start;

//! Fog off a hull with cold propellant behind its wall, drawn by marching each pixel's ray
//! through a Cylinder on Y round the hull, in metres and without scale: radius `bound_m`,
//! height `wall_m` + `below_m`. Its upper face is the top of the cold wall; the wall ends
//! `below_m` above its lower face. The hull's axis is the Cylinder's, nose up.
//!
//! LunCo.Effects.ColdWallFog says what there is: `fog_per_m`, the light lost in each metre
//! of the thickest fog; `layer_m`, the thickness of the layer of cooled air at the wall's
//! lower end; `stream_mps`, its speed towards the tail; `edge`, the share of the layer that
//! holds fog; `trail_m`, how far the fog lasts past the wall; the breeze across the hull,
//! and the way of both as angles. `mist_field.wesl` makes the fog of them.
//!
//! The fog is water droplets about a hundredth of a millimetre wide. They take almost nothing
//! of visible light, so `albedo` is 1, and scatter it mostly onward: `asymmetry` 0.85.
//!
//! The path tracer reads the fog through `medium_at` and lights it with the lights and the
//! sky of the scene. `light_along` is the raster picture of the same fog, lit as
//! `cloud_light.wesl` says: by the scene's Sun, less what opaque objects take of it, and by
//! the sky, whose light is `sky_share` of the Sun's while the Sun is up at the site.

//!@ui      fog_per_m 0 2 "Light lost in each metre (driven)"
//!@default fog_per_m       0.0
//!@default layer_m         0.0
//!@default stream_mps      0.0
//!@default edge            0.0
//!@default trail_m         0.0
//!@default breeze_x_mps    0.0
//!@default breeze_z_mps    0.0
//!@default fall_phase_sin  0.0
//!@default fall_phase_cos  1.0
//!@default drift_phase_sin 0.0
//!@default drift_phase_cos 1.0
//!@default radius_m        4.5
//!@default bound_m         15.0
//!@default wall_m          61.5
//!@default below_m         30.0
//!@default billow_m        1.0
//!@default steps           40.0
//!@default sky_share       0.17
//!@ui      asymmetry -0.95 0.95 "Where light is scattered: back -, evenly 0, onward +"
//!@default asymmetry       0.85
//!@ui      albedo color "Share of the lost light that is scattered"
//!@default albedo          1.0,1.0,1.0
//!@ui      sky_color color "Light of the sky"
//!@default sky_color       0.5,0.58,0.72
//!@engine  site_frame_rotation
//!@default site_frame_rotation 0,0,0,1
struct Material {
    fog_per_m: f32,
    layer_m: f32,
    stream_mps: f32,
    edge: f32,
    trail_m: f32,
    breeze_x_mps: f32,
    breeze_z_mps: f32,
    fall_phase_sin: f32,
    fall_phase_cos: f32,
    drift_phase_sin: f32,
    drift_phase_cos: f32,
    radius_m: f32,
    bound_m: f32,
    wall_m: f32,
    below_m: f32,
    billow_m: f32,
    steps: f32,
    sky_share: f32,
    asymmetry: f32,
    albedo: vec3<f32>,
    sky_color: vec3<f32>,
    /// The rotation from render axes to the site's, for the height of the Sun.
    site_frame_rotation: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }
/// Metres that a pattern has moved, from the angle that turns once in 1024 m.
fn way(sine: f32, cosine: f32) -> f32 { return atan2(sine, cosine)*1024.0/6.283185307179586; }

fn mist_of(m: Material) -> Mist {
    return Mist(m.fog_per_m, m.layer_m, m.stream_mps, m.edge, m.trail_m, vec2<f32>(m.breeze_x_mps, m.breeze_z_mps),
        way(m.fall_phase_sin, m.fall_phase_cos), way(m.drift_phase_sin, m.drift_phase_cos),
        m.radius_m, m.wall_m, m.below_m, m.billow_m);
}
/// Height of the bound's centre over the lower end of the wall, from where heights count.
fn raise(m: Material) -> vec3<f32> { return vec3<f32>(0.0, 0.5*(m.wall_m - m.below_m), 0.0); }

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    return MediumSample(fog(position + raise(m), mist_of(m)), m.asymmetry, m.albedo, vec3<f32>(0.0));
}

fn medium_majorant(m: Material) -> f32 { return max(m.fog_per_m, 0.0); }

fn light_along(ray: VolumeRay) -> VolumeLight {
    if mat.fog_per_m < 0.003 || mat.layer_m <= 0.0 { return no_light(); }
    // Heights are counted from the lower end of the wall.
    let mist = mist_of(mat); let eye = ray.start + raise(mat); let toward = ray.direction;
    // The samples are spent where there can be fog.
    let outer = min(mat.bound_m, fog_reach(mist));
    let a = max(dot(toward.xz, toward.xz), 1.0e-9); let b = dot(eye.xz, toward.xz); let c = dot(eye.xz, eye.xz) - outer*outer;
    let h = b*b - a*c;
    if h <= 0.0 { return no_light(); }
    let y = select(-1.0, 1.0, toward.y >= 0.0)*max(abs(toward.y), 1.0e-6);
    let y0 = (-mat.below_m - eye.y)/y; let y1 = (mat.wall_m - eye.y)/y;
    let from_m = max(0.0, max((-b - sqrt(h))/a, min(y0, y1)));
    let to_m = min(ray.solid_m, min((-b + sqrt(h))/a, max(y0, y1)));
    if to_m <= from_m { return no_light(); }

    let sun = scene_sun(); let to_sun = sun_in_object(sun, ray.local_from_world);
    let up = clamp(3.0*sun_in_site(sun, mat.site_frame_rotation).y + 0.25, 0.0, 1.0);
    let spread = clamp(mat.asymmetry, -0.95, 0.95);
    let phase = phase_function(spread, dot(ray.world_direction, sun.direction));
    let sky = scattered_light(mat.albedo, spread, sun.illuminance*mat.sky_color*mat.sky_share*up, even_phase(), MULTIPLE_SCATTERING_FOG);
    let sunlight = scattered_light(mat.albedo, spread, sun.illuminance*up, phase, MULTIPLE_SCATTERING_FOG);
    let n = clamp(mat.steps, 8.0, 128.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(ray.pixel, jitter(ray.pixel),
        mist.fallen_m); var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = eye + toward*at; let g = fog(p, mist);
        if g > 0.0 {
            // Brighter on the side that faces the Sun: the fog shades itself.
            let side = dot(vec3<f32>(p.x, 0.0, p.z)/max(length(p.xz), 1.0e-3), to_sun);
            let direct = (0.5 + 0.5*smoothstep(-0.5, 0.6, side))*sun_past_objects(sun, ray.world_start + ray.world_direction*at, ray.pixel);
            let part = 1.0 - exp(-g*d);
            light += (sunlight*direct + sky)*part*clear;
            clear *= 1.0 - part;
            if clear < 0.02 { break; }
        }
        at += d;
    }
    return VolumeLight(light, 1.0 - clear, 0.5*(from_m + to_m));
}
