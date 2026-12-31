//!@capability lunco.medium.v1
import super::cloud_light::{even_phase, phase_function, scattered_light};
import super::medium::MediumSample;
import super::plume_field::periodic_noise;
import super::sun_direction::{scene_sun, sun_in_object, sun_in_site, sun_past_objects};
import super::volume::{VolumeLight, VolumeRay, no_light};
import super::volume_resolution::volume_march_start;

//! Cold gas from a vent in damp air, drawn by marching each pixel's ray through a Cylinder on Y of radius `bound_m`
//! and height `top_m`, in metres and without scale. The vent is the middle of the Cylinder's lower face, which lies on
//! the hull; the gas leaves it upwards and the passing air bends it towards (`lee_x`, `lee_z`).
//!
//! LunCo.Effects.VentPlume says what there is: `fog_per_m`, the light lost in each metre of the thickest fog; the share
//! of gas on the axis of a plume of radius r, 1/(1 + `push_per_m` r + `sweep_per_m2` r^2); `thin`, the share below which
//! the fog is gone; `bend_m`, the length of the bend; and the way of the pattern as an angle. The plume widens by
//! `widen` of the way along it. Its billows grow with it; their depth is set by eye.
//!
//! The fog is water droplets, white, that scatter light mostly onward. The path tracer reads it through `medium_at`.
//! `light_along` is the raster picture of the same fog, lit as `cloud_light.wesl` says.

//!@ui      fog_per_m 0 10 "Light lost in each metre (driven)"
//!@default fog_per_m    0.0
//!@default thin         0.033
//!@default push_per_m   5.0
//!@default sweep_per_m2 0.0
//!@default bend_m       200.0
//!@default lee_x        1.0
//!@default lee_z        0.0
//!@default way_sin      0.0
//!@default way_cos      1.0
//!@default bound_m      24.0
//!@default top_m        16.0
//!@default vent_m       0.25
//!@default widen        0.15
//!@default steps        72.0
//!@default sky_share    0.2
//!@ui      asymmetry -0.95 0.95 "Where light is scattered: back -, evenly 0, onward +"
//!@default asymmetry    0.85
//!@ui      sky_color color "Light of the sky"
//!@default sky_color    0.5,0.58,0.72
//!@engine  site_frame_rotation
//!@default site_frame_rotation 0,0,0,1
struct Material {
    fog_per_m: f32,
    thin: f32,
    push_per_m: f32,
    sweep_per_m2: f32,
    bend_m: f32,
    lee_x: f32,
    lee_z: f32,
    way_sin: f32,
    way_cos: f32,
    bound_m: f32,
    top_m: f32,
    vent_m: f32,
    widen: f32,
    steps: f32,
    sky_share: f32,
    asymmetry: f32,
    sky_color: vec3<f32>,
    /// The rotation from render axes to the site's, for the height of the Sun.
    site_frame_rotation: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

/// Light scattered more than once, as `cloud_light.wesl` counts it: more than in smoke, for the drops take nothing of
/// it and lie close together. Set by eye between smoke, 1, and a cloud as bright as a white surface, 3.
const MULTIPLE_SCATTERING_VAPOR = 2.0;
/// Share of gas in the mix with the most fog, as in LunCo.Effects.ColdWallFog.
const THICKEST = 0.35;

fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }

/// Light lost in each metre at a point; `p.y` is counted from the vent.
fn fog(p: vec3<f32>, m: Material) -> f32 {
    if p.y <= 0.0 { return 0.0; }
    let lee = vec2<f32>(m.lee_x, m.lee_z); let x = dot(p.xz, lee); let beside = p.x*lee.y - p.z*lee.x;
    // The axis: y = 1.6 bend^(2/3) x^(1/3). Off it by `rise` in height and `late` along the stream; the distance
    // to a line that passes through both points is near enough. Upwind of the vent there is only the way back to it.
    let bend = max(m.bend_m, 0.05); let down = max(x, 0.0);
    let rise = p.y - 1.6*pow(bend*bend*down, 0.33333); let late = x - p.y*p.y*p.y/(4.096*bend*bend);
    let near = rise*late/max(sqrt(rise*rise + late*late), 1.0e-4); let upwind = min(x, 0.0); let off = sqrt(near*near + upwind*upwind);
    let gone = p.y + down; let radius = m.vent_m + m.widen*gone;
    let far2 = (off*off + beside*beside)/(radius*radius);
    if far2 > 4.0 { return 0.0; }
    // Billows as wide as the plume, and finer wisps, carried along it.
    let way = atan2(m.way_sin, m.way_cos)*1024.0/6.283185307179586;
    let side = sign(rise)*off; let along = gone - way;
    let turned = vec3<f32>(beside, side, along);
    let billow = 0.55*periodic_noise(turned, 0.55, 3.0) + 0.3*periodic_noise(turned, 1.45, 11.0) + 0.15*periodic_noise(turned, 3.4, 23.0);
    let torn = mix(0.5, smoothstep(0.28, 0.72, billow), clamp(gone/3.0, 0.3, 1.0));
    let mixed = 1.0/(1.0 + m.push_per_m*(radius - m.vent_m) + m.sweep_per_m2*(radius*radius - m.vent_m*m.vent_m));
    // Tongues of gas reach out between pockets of clear air.
    let share = mixed*(0.3 + 1.4*torn)*exp(-far2*(2.6 - 2.0*torn));
    let edge = (1.0 - smoothstep(0.75*m.bound_m, m.bound_m, length(p.xz)))*(1.0 - smoothstep(0.75*m.top_m, m.top_m, p.y));
    return m.fog_per_m*clamp((share - m.thin)/max(THICKEST - m.thin, 0.01), 0.0, 1.0)*edge;
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    return MediumSample(fog(position + vec3<f32>(0.0, 0.5*m.top_m, 0.0), m), m.asymmetry, vec3<f32>(1.0), vec3<f32>(0.0));
}
fn medium_majorant(m: Material) -> f32 { return max(m.fog_per_m, 0.0); }

fn light_along(ray: VolumeRay) -> VolumeLight {
    if mat.fog_per_m < 0.003 { return no_light(); }
    let eye = ray.start + vec3<f32>(0.0, 0.5*mat.top_m, 0.0); let toward = ray.direction;
    let a = max(dot(toward.xz, toward.xz), 1.0e-9); let b = dot(eye.xz, toward.xz); let c = dot(eye.xz, eye.xz) - mat.bound_m*mat.bound_m;
    let h = b*b - a*c; if h <= 0.0 { return no_light(); }
    let y = select(-1.0, 1.0, toward.y >= 0.0)*max(abs(toward.y), 1.0e-6);
    let y0 = -eye.y/y; let y1 = (mat.top_m - eye.y)/y;
    let from_m = max(0.0, max((-b - sqrt(h))/a, min(y0, y1))); let to_m = min(ray.solid_m, min((-b + sqrt(h))/a, max(y0, y1)));
    if to_m <= from_m { return no_light(); }

    let sun = scene_sun(); let to_sun = sun_in_object(sun, ray.local_from_world);
    let up = clamp(3.0*sun_in_site(sun, mat.site_frame_rotation).y + 0.25, 0.0, 1.0);
    let spread = clamp(mat.asymmetry, -0.95, 0.95); let phase = phase_function(spread, dot(ray.world_direction, sun.direction));
    let sky = scattered_light(vec3<f32>(1.0), spread, sun.illuminance*mat.sky_color*mat.sky_share*up, even_phase(), MULTIPLE_SCATTERING_VAPOR);
    let sunlight = scattered_light(vec3<f32>(1.0), spread, sun.illuminance*up, phase, MULTIPLE_SCATTERING_VAPOR);
    let n = clamp(mat.steps, 16.0, 128.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(ray.pixel, jitter(ray.pixel), atan2(mat.way_sin, mat.way_cos)*163.0); var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = eye + toward*at; let g = fog(p, mat);
        if g > 0.0 {
            // The plume shades itself.
            let shaded = 0.7*fog(p + to_sun*0.5, mat) + 1.2*fog(p + to_sun*1.5, mat);
            let direct = exp(-shaded*(1.0 - spread))*sun_past_objects(sun, ray.world_start + ray.world_direction*at, ray.pixel);
            let part = 1.0 - exp(-g*d);
            light += (sunlight*direct + sky)*part*clear;
            clear *= 1.0 - part;
            if clear < 0.02 { break; }
        }
        at += d;
    }
    return VolumeLight(light, 1.0 - clear, 0.5*(from_m + to_m));
}
