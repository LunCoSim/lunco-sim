//!@capability lunco.volume-depth.v1
//!@capability lunco.volume-resolution.v1
//!@capability lunco.medium.v1
import bevy_pbr::air::haze::premultiplied_through_air;
import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput, mesh_view_bindings::view};
@if((DEPTH_PREPASS))
import super::volume_resolution::volume_scene_depth;
import super::volume_resolution::{volume_frag_coord, volume_march_start};
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::cloud_light::{MULTIPLE_SCATTERING_SMOKE, even_phase, phase_function, scattered_light};
import super::medium::MediumSample;
import super::smoke_field::{CLOCK_S, Smoke, SmokePoint, cloud, is_there, reach_now, sheet_glow, sheet_height, shrink, swelling, thickest};
import super::sun_direction::{scene_sun, sun_in_object, sun_in_site, sun_past_objects};

//! Dust, steam or vapour that swells out of one place on a surface, drawn by marching
//! each pixel's ray through a Cylinder on Y of radius `bound_m` and height `top_m`, in
//! metres and without scale. The source is the middle of the Cylinder's lower face, and
//! that face lies on the surface: the ground under a jet, or the hull round a vent.
//!
//! LunCo.Effects.GroundCloud or VentPuff says how much cloud there is (`level`), where
//! the wind has taken it and how old its pattern is, and for a jet how wide it is
//! (`jet_m`), how far its flame spreads over the ground (`splash_m`) and how bright that
//! is. `smoke_field.wesl` makes the cloud of them.
//!
//! What the cloud is made of changes on the way out: near the source it is water, by
//! `far_share` it is dust further out. Droplets take almost nothing of visible light and
//! scatter it mostly onward. Mineral dust takes a few hundredths, more of the blue: its
//! `far_albedo` and `far_asymmetry` are near those measured for desert dust in the air. A
//! deep cloud scatters light many times, so this small loss makes it brown.
//!
//! The path tracer reads the cloud and the sheet of flame on the ground through `medium_at`,
//! and lights the cloud with that flame and with the lights and the sky of the scene. The
//! fragment is the raster picture of the same cloud, lit as `cloud_light.wesl` says: by the
//! scene's Sun, less what the cloud, the surface and opaque objects take of it, and by the
//! sky, as `sky_share` of the Sun while it is up at the site. The flame's light in the cloud
//! is `fire_luminance_cd_m2` as far as the flame reaches. Output is luminance in cd/m2 times
//! the camera's exposure, with the light from behind that the cloud stops in alpha.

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
//!@ui      far_share 0 1 "Share of dust at the cloud's edge"
//!@default far_share       0.0
//!@default sky_share       0.2
//!@ui      near_asymmetry -0.95 0.95 "At the source, where light is scattered: back -, onward +"
//!@default near_asymmetry  0.85
//!@ui      far_asymmetry -0.95 0.95 "The same at the cloud's edge"
//!@default far_asymmetry   0.72
//!@ui      near_albedo color "Share of the lost light that is scattered, at the source"
//!@default near_albedo     1.0,1.0,1.0
//!@ui      far_albedo color "The same at the cloud's edge"
//!@default far_albedo      0.97,0.95,0.92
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
    near_asymmetry: f32,
    far_asymmetry: f32,
    near_albedo: vec3<f32>,
    far_albedo: vec3<f32>,
    sky_color: vec3<f32>,
    fire_color: vec3<f32>,
    /// The rotation from render axes to the site's, for the height of the Sun.
    site_frame_rotation: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

/// Plain grain: a pattern with a direction would show as hatching on the cloud's edge.
fn jitter(p: vec2<f32>) -> f32 { return fract(sin(dot(p, vec2<f32>(12.9898, 78.233)))*43758.547); }

fn smoke_of(m: Material) -> Smoke {
    return Smoke(m.level, m.bound_m, m.thickness, vec2<f32>(m.drift_x_m, m.drift_z_m),
        fract(atan2(m.clock_sin, m.clock_cos)/6.283185307179586 + 1.0),
        m.jet_m, m.splash_m, m.fire_luminance_cd_m2, m.fire_color);
}
/// Share of dust in the cloud at a point.
fn dust(at: SmokePoint, m: Material) -> f32 { return m.far_share*smoothstep(0.08, 0.5, at.out); }

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    let p = position + vec3<f32>(0.0, 0.5*m.top_m, 0.0);
    let smoke = smoke_of(m); let at = cloud(p, smoke); let far = dust(at, m);
    var glow = vec3<f32>(0.0);
    if is_there(smoke) && p.y < sheet_height(length(p.xz)) { glow = sheet_glow(p.xz, smoke); }
    return MediumSample(at.extinction, mix(m.near_asymmetry, m.far_asymmetry, far), mix(m.near_albedo, m.far_albedo, far), glow);
}

fn medium_majorant(m: Material) -> f32 { return thickest(smoke_of(m)); }

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Without the scene's depth the cloud would cover what stands in front of it.
    @if((!DEPTH_PREPASS)) return vec4<f32>(0.0);
    @if((DEPTH_PREPASS)) return shade(input, front, volume_scene_depth(input.position, 0u));
}

fn shade(input: VertexOutput, front: bool, depth: f32) -> vec4<f32> {
    let smoke = smoke_of(mat);
    if !is_there(smoke) { return vec4<f32>(0.0); }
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
    let reach = reach_now(smoke); let top = min(mat.top_m, 140.0*swelling(smoke));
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
    // The surface under the cloud stops the Sun once it is behind it.
    let open = smoothstep(-0.02, 0.05, to_sun.y);
    let sky = sun.illuminance*mat.sky_color*mat.sky_share*clamp(3.0*sun_in_site(sun, mat.site_frame_rotation).y + 0.25, 0.0, 1.0);
    let fire = mat.fire_color*mat.fire_luminance_cd_m2;
    let onward = dot(direction, sun.direction);
    let n = clamp(mat.steps, 8.0, 128.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(input.position, jitter(input.position.xy), smoke.turns*CLOCK_S); var light = vec3<f32>(0.0); var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = eye + ray*at; let g = cloud(p, smoke);
        if g.extinction > 0.0 {
            // Cloud between the point and the Sun, over three looks, each twice as long as the
            // one before: one look alone gives shade with hard, straight edges. Deep in the
            // cloud, where little of this light gets out, the looks are skipped.
            var direct = 0.0;
            if clear > 0.2 && open > 0.0 {
                var shaded = 0.0; var away = 0.0; var stretch = 8.0/shrink(smoke);
                for (var j = 0; j < 3; j += 1) { away += stretch; shaded += cloud(p + to_sun*away, smoke).extinction*stretch; stretch *= 2.0; }
                direct = open*exp(-shaded)*sun_past_objects(sun, near_world + direction*at, input.position.xy);
            }
            let far = dust(g, mat); let albedo = mix(mat.near_albedo, mat.far_albedo, far);
            let spread = clamp(mix(mat.near_asymmetry, mat.far_asymmetry, far), -0.95, 0.95);
            let from_sun = scattered_light(albedo, spread, sun.illuminance*direct, phase_function(spread, onward), MULTIPLE_SCATTERING_SMOKE);
            let from_sky = scattered_light(albedo, spread, sky*(0.6 + 0.4*g.high), even_phase(), MULTIPLE_SCATTERING_SMOKE);
            // The flame lights the cloud as far as it reaches; one that ends above the ground lights nothing.
            let lit = mat.level*smoothstep(0.0, 10.0/shrink(smoke), mat.splash_m)*exp(-length(p)/max(0.75*mat.splash_m, 8.0/shrink(smoke)));
            let part = 1.0 - exp(-g.extinction*d);
            light += (from_sun + from_sky + fire*lit)*part*clear;
            clear *= 1.0 - part;
            if clear < 0.03 { break; }
        }
        at += d;
    }
    // The sheet of flame on the ground, seen through what cloud lies in front of it.
    if mat.splash_m > 1.0 && ray.y < -0.01 && clear > 0.03 {
        let to_ground = (0.6 - eye.y)/ray.y; let ground = eye + ray*to_ground;
        if to_ground > 0.0 && solid > to_ground - 4.0 {
            light += sheet_glow(ground.xz, smoke)*sheet_height(length(ground.xz))/max(-ray.y, 0.25)*clear;
        }
    }
    // The middle of the marched part stands for all of it in the air before it.
    let middle = near_world + 0.5*(from_m + to_m)*direction;
    return premultiplied_through_air(vec4<f32>(light*view.exposure, 1.0 - clear), middle);
}
