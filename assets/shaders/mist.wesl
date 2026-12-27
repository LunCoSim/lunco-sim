//!@capability lunco.volume-depth.v1
//!@capability lunco.volume-resolution.v1
import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput, mesh_view_bindings::view};
@if((DEPTH_PREPASS))
import super::volume_resolution::volume_scene_depth;
import super::volume_resolution::{volume_frag_coord, volume_march_start};
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::plume_field::periodic_noise;
import super::sun_direction::{scene_sun, sun_in_object, sun_in_site, sun_past_objects};

//! Fog off a hull with cold propellant behind its wall, drawn by marching each pixel's ray
//! through a Cylinder on Y round the hull, in metres and without scale: radius `bound_m`,
//! height `wall_m` + `below_m`. Its upper face is the top of the cold wall; the wall ends
//! `below_m` above its lower face. The hull's axis is the Cylinder's, nose up.
//!
//! LunCo.Effects.ColdWallFog says what there is: `fog_per_m`, the light lost in each metre
//! of the thickest fog; `layer_m`, the thickness of the layer of cooled air at the wall's
//! lower end; `stream_mps`, its speed towards the tail; `edge`, the share of the layer that
//! holds fog; `trail_m`, how far the fog lasts past the wall; the breeze across the hull,
//! and the way of both as angles. Here the layer starts at the top of the wall and thickens
//! down it (power 0.7 of the distance, between a falling layer's 0.7 and a swept one's 0.8).
//! Past the wall it widens by a tenth of a metre for each metre and thins. The breeze
//! presses it flat on the side it blows on and carries fog off the other side, falling as it
//! goes. The billows and wisps move with the fog; their size, `billow_m`, is set by eye.
//!
//! Light: the scene's Sun, less what opaque objects take of it, and the sky as `sky_share`
//! of the Sun while it is up at the site. Output is luminance in cd/m2 times the camera's
//! exposure, with the light from behind that the fog stops in alpha.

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
//!@ui      fog_color color "Fog"
//!@default fog_color       0.92,0.9,0.87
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
    fog_color: vec3<f32>,
    sky_color: vec3<f32>,
    /// The rotation from render axes to the site's, for the height of the Sun.
    site_frame_rotation: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

/// The thinnest layer the samples can show.
const LEAST_DRAWN_M = 0.7;

fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }
/// Metres that a pattern has moved, from the angle that turns once in 1024 m.
fn way(sine: f32, cosine: f32) -> f32 { return atan2(sine, cosine)*1024.0/6.283185307179586; }

/// Fog in a layer `thick` metres thick at `off` metres from the wall, as a share of the
/// thickest: most at the wall, none at `edge` of the layer. A layer thinner than the
/// samples can show is drawn wider and as much fainter.
fn layer(off: f32, thick: f32) -> f32 {
    let drawn = max(thick, LEAST_DRAWN_M);
    return pow(max(0.0, 1.0 - off/(drawn*max(mat.edge, 0.05))), 1.3)*thick/drawn;
}

/// Light lost in each metre at a point; `y` is counted from the lower end of the wall.
fn fog(p: vec3<f32>) -> f32 {
    let wall = max(mat.wall_m, 1.0); let down = wall - p.y;
    let r = length(p.xz); let off = r - mat.radius_m;
    if off < 0.0 || down <= 0.0 || p.y < -mat.below_m { return 0.0; }
    let fall = max(mat.stream_mps, 0.5);
    let wind = vec2<f32>(mat.breeze_x_mps, mat.breeze_z_mps); let breeze = length(wind);
    let lee = wind/max(breeze, 1.0e-3); let blown = breeze/(breeze + fall);
    let around = p.xz/max(r, 1.0e-3); let size = max(mat.billow_m, 0.05);
    let fallen = p.y + way(mat.fall_phase_sin, mat.fall_phase_cos);
    // Billows and finer wisps, both carried down the hull with the fog.
    let billow = 0.65*periodic_noise(vec3<f32>(around*(2.44*mat.radius_m + 5.6*off), fallen), 0.144/size, 3.0)
        + 0.35*periodic_noise(vec3<f32>(around*(2.33*mat.radius_m + 4.0*off), fallen), 0.48/size, 9.0);
    // On the wall, and below it.
    let past = max(down - wall, 0.0);
    let grown = mat.layer_m*pow(min(down, wall)/wall, 0.7);
    let facing = dot(around, lee);
    let thick = (grown*(1.0 - 0.7*max(0.0, -facing)*blown) + 0.1*past)*(0.35 + 1.5*billow);
    let lasts = 1.0 - smoothstep(0.35, 1.0, past/max(mat.trail_m, 0.5));
    var sum = layer(off, thick)*grown/max(grown + 0.1*past, 1.0e-3)*lasts;
    // Off the side that the breeze leaves: a point there got its fog from the wall, higher up
    // by the fall on the way.
    let along = dot(p.xz, lee); let beside = p.x*lee.y - p.z*lee.x; let r2 = mat.radius_m*mat.radius_m;
    if breeze > 0.2 && along > 0.0 && beside*beside < r2 {
        let gone = along - sqrt(r2 - beside*beside);
        let from_down = down - gone*fall/breeze;
        if gone > 0.0 && from_down > 0.0 && from_down < wall {
            let source = mat.layer_m*pow(from_down/wall, 0.7); let wide = source + 0.25*gone;
            let drifted = along - way(mat.drift_phase_sin, mat.drift_phase_cos);
            let wisp = 0.6*periodic_noise(vec3<f32>(beside, 0.36*p.y, drifted), 0.45/size, 17.0)
                + 0.4*periodic_noise(vec3<f32>(2.6*beside, 2.6*along, fallen), 0.5/size, 5.0);
            let side = 1.0 - smoothstep(0.55, 1.0, beside*beside/r2);
            sum += 0.4*source/wide*side*(1.0 - smoothstep(0.3, 1.0, gone/max(0.4*mat.trail_m, 0.5)))
                *smoothstep(0.36, 0.7, wisp)*smoothstep(0.0, 0.6, gone);
        }
    }
    return mat.fog_per_m*sum;
}

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Without the scene's depth the fog would cover what stands in front of it.
    @if((!DEPTH_PREPASS)) return vec4<f32>(0.0);
    @if((DEPTH_PREPASS)) return shade(input, front, volume_scene_depth(input.position, 0u));
}

fn shade(input: VertexOutput, front: bool, depth: f32) -> vec4<f32> {
    if mat.fog_per_m < 0.003 || mat.layer_m <= 0.0 { return vec4<f32>(0.0); }
    let inverse = mesh_functions::get_local_from_world(input.instance_index);
    let ndc = frag_coord_to_ndc(volume_frag_coord(input.position));
    let near_world = position_ndc_to_world(vec3<f32>(ndc.xy, 1.0));
    let orthographic = view.clip_from_view[3].w == 1.0;
    let direction = normalize(select(near_world - view.world_position, -view.world_from_view[2].xyz, orthographic));
    // Heights are counted from the lower end of the wall.
    let raise = vec3<f32>(0.0, 0.5*(mat.wall_m - mat.below_m), 0.0);
    let eye = (inverse*vec4<f32>(near_world, 1.0)).xyz + raise;
    let ray = normalize((inverse*vec4<f32>(direction, 0.0)).xyz);
    // Reverse Z: zero is clear sky.
    var solid = 1.0e30;
    if depth > 0.0 { solid = dot((inverse*vec4<f32>(position_ndc_to_world(vec3<f32>(ndc.xy, depth)), 1.0)).xyz + raise - eye, ray); }
    // One face of the bound draws the volume: the far one while the camera is inside it.
    let within = dot(eye.xz, eye.xz) < mat.bound_m*mat.bound_m && eye.y > -mat.below_m && eye.y < mat.wall_m;
    if front == within { return vec4<f32>(0.0); }
    // The samples are spent where there can be fog: the layer with its billows, and what the
    // breeze carries off.
    let breeze = length(vec2<f32>(mat.breeze_x_mps, mat.breeze_z_mps));
    let outer = min(mat.bound_m, mat.radius_m + 1.0 + 2.0*max(mat.layer_m, LEAST_DRAWN_M)
        + 0.4*mat.trail_m*breeze/(breeze + max(mat.stream_mps, 0.5)) + 0.1*min(mat.trail_m, mat.below_m));
    let a = max(dot(ray.xz, ray.xz), 1.0e-9); let b = dot(eye.xz, ray.xz); let c = dot(eye.xz, eye.xz) - outer*outer;
    let h = b*b - a*c;
    if h <= 0.0 { return vec4<f32>(0.0); }
    let y = select(-1.0, 1.0, ray.y >= 0.0)*max(abs(ray.y), 1.0e-6);
    let y0 = (-mat.below_m - eye.y)/y; let y1 = (mat.wall_m - eye.y)/y;
    let from_m = max(0.0, max((-b - sqrt(h))/a, min(y0, y1)));
    let to_m = min(solid, min((-b + sqrt(h))/a, max(y0, y1)));
    if to_m <= from_m { return vec4<f32>(0.0); }

    let sun = scene_sun(); let to_sun = sun_in_object(sun, inverse);
    // A white surface that faces the Sun has a luminance of its illuminance over pi.
    let sunlight = sun.illuminance/3.14159265359;
    let up = clamp(3.0*sun_in_site(sun, mat.site_frame_rotation).y + 0.25, 0.0, 1.0);
    let n = clamp(mat.steps, 8.0, 128.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(input.position, jitter(input.position.xy),
        way(mat.fall_phase_sin, mat.fall_phase_cos)); var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = eye + ray*at; let g = fog(p);
        if g > 0.0 {
            // Brighter on the side that faces the Sun: the fog shades itself.
            let side = dot(vec3<f32>(p.x, 0.0, p.z)/max(length(p.xz), 1.0e-3), to_sun);
            let direct = up*(0.5 + 0.5*smoothstep(-0.5, 0.6, side))*sun_past_objects(sun, near_world + direction*at, input.position.xy);
            let part = 1.0 - exp(-g*d);
            light += mat.fog_color*sunlight*(direct + mat.sky_color*mat.sky_share*up)*part*clear;
            clear *= 1.0 - part;
            if clear < 0.02 { break; }
        }
        at += d;
    }
    return vec4<f32>(light*view.exposure, 1.0 - clear);
}
