//!@capability lunco.volume-depth.v1
//!@capability lunco.volume-resolution.v1
import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput, mesh_view_bindings::view};
@if((DEPTH_PREPASS))
import super::volume_resolution::volume_scene_depth;
import super::volume_resolution::{volume_frag_coord, volume_march_start};
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::lunco_noise::vnoise;
import super::plume_field::periodic_noise;
import super::sun_direction::{scene_sun, sun_in_object, sun_in_site, sun_past_objects};

//! Dust, steam or vapour that swells out of one place on a surface, drawn by marching
//! each pixel's ray through a Cylinder on Y of radius `bound_m` and height `top_m`, in
//! metres and without scale. The source is the middle of the Cylinder's lower face, and
//! that face lies on the surface: the ground under a jet, or the hull round a vent.
//!
//! LunCo.Effects.GroundCloud or VentPuff says how much cloud there is (`level`), where
//! the wind has taken it and how old its pattern is, and for a jet how wide it is
//! (`jet_m`), how far its flame spreads over the ground (`splash_m`) and how bright that
//! is. The cloud spreads along the surface and billows up at its edge; the jet keeps a
//! shaft through it clear. Near the source it has `near_color`, further out `far_color`
//! by `far_share`. Its shape, speed and colours are set by eye from films of launches.
//!
//! Light: the scene's Sun, less what the cloud, the surface and opaque objects take of
//! it; the sky, as `sky_share` of the Sun while it is up at the site; and the flame.
//! Output is luminance in cd/m2 times the camera's exposure, with the light from behind
//! that the cloud stops in alpha.

//!@ui      level 0 1 "Amount of cloud (driven)"
//!@default level           0.0
//!@default bound_m         420.0
//!@default top_m           150.0
//!@ui      thickness 0 0.5 "Light lost in each metre of a cloud with a bound of 420 m"
//!@default thickness       0.09
//!@default steps           64.0
//!@default drift_x_m       0.0
//!@default drift_z_m       0.0
//!@default clock_sin       0.0
//!@default clock_cos       1.0
//!@default jet_m           0.0
//!@default splash_m        0.0
//!@default fire_luminance_cd_m2 0.0
//!@ui      far_share 0 1 "Share of the far colour at the cloud's edge"
//!@default far_share       0.0
//!@default sky_share       0.2
//!@ui      near_color color "Cloud at the source"
//!@default near_color      0.86,0.83,0.8
//!@ui      far_color color "Cloud at its edge"
//!@default far_color       0.72,0.57,0.4
//!@ui      sky_color color "Light of the sky"
//!@default sky_color       0.5,0.58,0.72
//!@ui      fire_color color "Light of the flame"
//!@default fire_color      1.0,0.5,0.17
//!@engine  site_frame_rotation
//!@default site_frame_rotation 0,0,0,1
struct Material {
    level: f32,
    bound_m: f32,
    top_m: f32,
    thickness: f32,
    steps: f32,
    drift_x_m: f32,
    drift_z_m: f32,
    clock_sin: f32,
    clock_cos: f32,
    jet_m: f32,
    splash_m: f32,
    fire_luminance_cd_m2: f32,
    far_share: f32,
    sky_share: f32,
    near_color: vec3<f32>,
    far_color: vec3<f32>,
    sky_color: vec3<f32>,
    fire_color: vec3<f32>,
    /// The rotation from render axes to the site's, for the height of the Sun.
    site_frame_rotation: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

const PERIOD_S = 7.0;
const CLOCK_S = 448.0;

/// Plain grain: a pattern with a direction would show as hatching on the cloud's edge.
fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }
/// Turns of the pattern's clock, 0 to 1.
fn turns() -> f32 { return fract(atan2(mat.clock_sin, mat.clock_cos)/6.283185307179586 + 1.0); }
/// How many times smaller this cloud is than one with a bound of 420 m.
fn shrink() -> f32 { return 420.0/mat.bound_m; }

/// The lumps of the cloud at a point (already to scale), `age` seconds into one swelling;
/// `seed` tells one swelling from the next. The whole pattern grows outwards from the
/// source and rises, so a lump keeps its round shape as it goes. Each layer of noise is
/// folded about its middle, which gives round lumps with sharp folds between them.
fn puffs(p: vec3<f32>, age: f32, seed: f32) -> f32 {
    let s = exp(-(age - 3.5)*0.13);
    let q = vec3<f32>(p.x*s, p.y*s - age*3.0, p.z*s) + seed*17.3;
    // A slow noise pushes the point about and each layer is turned its own way, so that the
    // square cells of the noise line up neither with each other nor with the ground.
    let w = q + 70.0*(vec3<f32>(vnoise(q*0.019 + 3.1), vnoise(q*0.019 + 11.7), vnoise(q*0.019 + 23.3)) - 0.5);
    let a = vec3<f32>(0.866*w.x - 0.5*w.z, w.y, 0.5*w.x + 0.866*w.z);
    let q1 = vec3<f32>(a.x, 0.94*a.y - 0.342*a.z, 0.342*a.y + 0.94*a.z);
    let q2 = turned(w); let q3 = turned(q2); let q4 = turned(q3);
    return abs(2.0*vnoise(q1*0.011) - 1.0)*0.48 + abs(2.0*vnoise(q2*0.027 + 7.0) - 1.0)*0.28
        + abs(2.0*vnoise(q3*0.068 + 19.0) - 1.0)*0.16 + abs(2.0*vnoise(q4*0.17 + 5.0) - 1.0)*0.08;
}
fn turned(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(0.8*p.y + 0.6*p.z, -0.8*p.x + 0.36*p.y - 0.48*p.z, -0.6*p.x - 0.48*p.y + 0.64*p.z);
}

/// Radius and height of the cloud as it is now.
fn reach_now() -> f32 { return mat.bound_m*(0.12 + 0.6*mat.level); }
fn swelling() -> f32 { return (0.35 + 0.65*mat.level)/shrink(); }

/// At a point over the surface: light lost in each metre, how high the point is in the
/// cloud (0 to 1), and how far out (0 at its middle, 1 at its edge).
fn cloud(p: vec3<f32>) -> vec3<f32> {
    let from_middle = p.xz - vec2<f32>(mat.drift_x_m, mat.drift_z_m);
    let r = length(from_middle); let reach = reach_now();
    if r > reach || p.y < 0.0 { return vec3<f32>(0.0); }
    let k = shrink(); let out = r/reach;
    let roof = (50.0 + 230.0*out*(1.0 - out*out))*swelling();
    if p.y > roof { return vec3<f32>(0.0); }
    // The pattern swells for one period at a time, in two copies half a period apart that
    // fade into each other. Each turn of the clock holds a whole number of periods.
    let t = turns()*CLOCK_S/PERIOD_S; let count = CLOCK_S/PERIOD_S;
    let one = fract(t); let two = fract(t + 0.5); let second = floor(t + 0.5);
    let q = vec3<f32>(from_middle.x, p.y, from_middle.y)*k;
    let lump = mix(puffs(q, one*PERIOD_S, floor(t)),
        puffs(q, two*PERIOD_S, select(second, second - count, second >= count) + 71.0), abs(1.0 - 2.0*one));
    // Full at the source, nothing at the edge and at the top. The lumps decide where it
    // ends, so its surface is lumps and folds and not a smooth dome.
    let high = p.y/roof; let full = 1.0 - max(out*out, high);
    var shaft = 1.0;
    if mat.jet_m > 0.0 { shaft = smoothstep(1.2, 3.0, length(p.xz)/mat.jet_m); }
    // A cloud that the wind takes to the side of the bound fades out there.
    let inside = 1.0 - smoothstep(0.85, 1.0, length(p.xz)/mat.bound_m);
    return vec3<f32>(mat.thickness*k*mat.level*shaft*inside*smoothstep(0.0, 0.22, full + 0.95*lump - 0.74),
        clamp(2.0*high, 0.0, 1.0), out);
}

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Without the scene's depth the cloud would cover what stands in front of it.
    @if((!DEPTH_PREPASS)) return vec4<f32>(0.0);
    @if((DEPTH_PREPASS)) return shade(input, front, volume_scene_depth(input.position, 0u));
}

fn shade(input: VertexOutput, front: bool, depth: f32) -> vec4<f32> {
    if mat.level < 0.01 || mat.bound_m <= 0.0 { return vec4<f32>(0.0); }
    let inverse = mesh_functions::get_local_from_world(input.instance_index);
    let ndc = frag_coord_to_ndc(volume_frag_coord(input.position));
    let near_world = position_ndc_to_world(vec3<f32>(ndc.xy, 1.0));
    let orthographic = view.clip_from_view[3].w == 1.0;
    let direction = normalize(select(near_world - view.world_position, -view.world_from_view[2].xyz, orthographic));
    // Heights are counted from the Cylinder's lower face.
    let raise = vec3<f32>(0.0, 0.5*mat.top_m, 0.0);
    let eye = (inverse*vec4<f32>(near_world, 1.0)).xyz + raise;
    let ray = normalize((inverse*vec4<f32>(direction, 0.0)).xyz);
    // Reverse Z: zero is clear sky.
    var solid = 1.0e30;
    if depth > 0.0 { solid = dot((inverse*vec4<f32>(position_ndc_to_world(vec3<f32>(ndc.xy, depth)), 1.0)).xyz + raise - eye, ray); }
    // One face of the bound draws the volume: the far one while the camera is inside it.
    let within = dot(eye.xz, eye.xz) < mat.bound_m*mat.bound_m && eye.y > 0.0 && eye.y < mat.top_m;
    if front == within { return vec4<f32>(0.0); }
    // The samples are spent on the cylinder that holds the cloud as it is now.
    let reach = reach_now(); let top = min(mat.top_m, 140.0*swelling());
    let start = eye.xz - vec2<f32>(mat.drift_x_m, mat.drift_z_m);
    let a = max(dot(ray.xz, ray.xz), 1.0e-9); let b = dot(start, ray.xz); let c = dot(start, start) - reach*reach;
    let h = b*b - a*c;
    if h <= 0.0 { return vec4<f32>(0.0); }
    let y = select(-1.0, 1.0, ray.y >= 0.0)*max(abs(ray.y), 1.0e-6);
    let y0 = -eye.y/y; let y1 = (top - eye.y)/y;
    let from_m = max(0.0, max((-b - sqrt(h))/a, min(y0, y1)));
    let to_m = min(solid, min((-b + sqrt(h))/a, max(y0, y1)));
    if to_m <= from_m { return vec4<f32>(0.0); }

    let sun = scene_sun(); let to_sun = sun_in_object(sun, inverse);
    // A white surface that faces the Sun has a luminance of its illuminance over pi. The
    // surface under the cloud stops the Sun once it is behind it.
    let sunlight = sun.illuminance/3.14159265359;
    let open = smoothstep(-0.02, 0.05, to_sun.y);
    let sky = sunlight*mat.sky_color*mat.sky_share*clamp(3.0*sun_in_site(sun, mat.site_frame_rotation).y + 0.25, 0.0, 1.0);
    let fire = mat.fire_color*mat.fire_luminance_cd_m2;
    let n = clamp(mat.steps, 8.0, 128.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(input.position, jitter(input.position.xy), turns()*CLOCK_S); var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = eye + ray*at; let g = cloud(p);
        if g.x > 0.0 {
            // Cloud between the point and the Sun, over three looks, each twice as long as the
            // one before: one look alone gives shade with hard, straight edges. Deep in the
            // cloud, where little of this light gets out, the looks are skipped.
            var direct = 0.0;
            if clear > 0.2 && open > 0.0 {
                var shaded = 0.0; var away = 0.0; var stretch = 8.0/shrink();
                for (var j = 0; j < 3; j += 1) { away += stretch; shaded += cloud(p + to_sun*away).x*stretch; stretch *= 2.0; }
                direct = open*exp(-1.7*shaded)*sun_past_objects(sun, near_world + direction*at, input.position.xy);
            }
            let color = mix(mat.near_color, mat.far_color, mat.far_share*smoothstep(0.08, 0.5, g.z));
            // The flame lights the cloud as far as it reaches; one that ends above the ground lights nothing.
            let lit = mat.level*smoothstep(0.0, 10.0/shrink(), mat.splash_m)*exp(-length(p)/max(0.75*mat.splash_m, 8.0/shrink()));
            let part = 1.0 - exp(-g.x*d);
            light += (color*(sunlight*direct + sky*(0.6 + 0.4*g.y)) + fire*lit)*part*clear;
            clear *= 1.0 - part;
            if clear < 0.03 { break; }
        }
        at += d;
    }
    // The flame that spreads over the ground, seen through what cloud lies in front of it: a
    // sheet a tenth as thick as its distance from the jet, as a jet along a wall widens.
    if mat.splash_m > 1.0 && ray.y < -0.01 && clear > 0.03 {
        let to_ground = (0.6 - eye.y)/ray.y; let g = eye + ray*to_ground; let r = length(g.xz);
        if to_ground > 0.0 && solid > to_ground - 4.0 && r < mat.splash_m {
            // Streaks run outwards at some 150 and 220 m/s and break up further out. The way of
            // each is a whole number of the noise's periods in one turn of the clock.
            let out = r/mat.splash_m; let around = g.xz/max(r, 1.0e-3); let turn = 1024.0*turns();
            let streak = 0.6*periodic_noise(vec3<f32>(around*2.134, 0.01524*r - turn), 3.28, 1.0)
                + 0.4*periodic_noise(vec3<f32>(around*1.794, 0.01039*r - turn), 10.59, 5.0);
            let sheet = (2.0 + 0.1*r)/max(-ray.y, 0.25);
            let glow = (1.0 - smoothstep(0.25, 1.0, out + 0.5*(streak - 0.5)*out))*(0.35 + 1.3*streak*streak)*sheet;
            // The middle, where the jet lands, is paler.
            light += mix(fire*vec3<f32>(1.0, 0.72, 0.53), mix(fire, vec3<f32>(mat.fire_luminance_cd_m2), 0.6),
                clamp(1.0 - 1.6*out, 0.0, 1.0))*0.065*glow*clear;
            clear *= 1.0 - clamp(0.13*glow, 0.0, 0.9);
        }
    }
    return vec4<f32>(light*view.exposure, 1.0 - clear);
}
