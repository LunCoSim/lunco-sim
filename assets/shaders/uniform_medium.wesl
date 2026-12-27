//!@capability lunco.volume-depth.v1
//!@capability lunco.medium.uniform.v1
import bevy_pbr::air::haze::premultiplied_through_air;
import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput, mesh_view_bindings::view};
@if((DEPTH_PREPASS))
import bevy_pbr::prepass::utils::prepass_depth;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::cloud_light::phase_function;
import super::sun_direction::{scene_sun, sun_past_objects};

//! Fog, haze or gas that is the same everywhere in a Sphere, Cylinder or Cube. The
//! material connects it to `outputs:volume`; the geometry gives the bound its shape and size.
//!
//! The path tracer traces the four inputs itself, with every light, shadow and scattering.
//! This shader is the raster picture of the same medium: what it lets through and what it
//! emits are exact, and it scatters the light of the Sun once. The Sun's light is dimmed by
//! this medium and by opaque objects on its way, not by other media.
//!
//! Lengths are metres in the world. Output is luminance in cd/m2 times the camera's
//! exposure, with the light from behind that the medium stops in alpha.

//!@ui      extinction 0 10 "Light lost to scattering and absorption, per metre"
//!@default extinction      0.1
//!@ui      asymmetry -0.95 0.95 "Where light is scattered: back -, evenly 0, onward +"
//!@default asymmetry       0.0
//!@ui      albedo color "Share of the lost light that is scattered"
//!@default albedo          1.0,1.0,1.0
//!@default emission        0.0,0.0,0.0
//!@engine  bound_shape
//!@default bound_shape     0.0
//!@engine  bound_half_m
//!@default bound_half_m    1.0,1.0,1.0
struct Material {
    /// Per metre.
    extinction: f32,
    /// Henyey-Greenstein, -0.95 to 0.95.
    asymmetry: f32,
    /// 0 sphere, 1 cylinder along Y, 2 cube.
    bound_shape: f32,
    /// 0 to 1.
    albedo: vec3<f32>,
    /// cd/m2 per metre.
    emission: vec3<f32>,
    /// Half of the bound's size along the mesh's axes.
    bound_half_m: vec3<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

const SUN_STEPS = 24u;

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Without the scene's depth the medium would cover what stands in front of it.
    @if((!DEPTH_PREPASS)) return vec4<f32>(0.0);
    @if((DEPTH_PREPASS)) return shade(input, front, prepass_depth(input.position, 0u));
}

fn shade(input: VertexOutput, front: bool, depth: f32) -> vec4<f32> {
    let inverse = mesh_functions::get_local_from_world(input.instance_index);
    let ndc = frag_coord_to_ndc(input.position);
    let near_world = position_ndc_to_world(vec3<f32>(ndc.xy, 1.0));
    let orthographic = view.clip_from_view[3].w == 1.0;
    let direction = normalize(select(near_world - view.world_position, -view.world_from_view[2].xyz, orthographic));
    // In the space of the unit shape the direction keeps its length, so distances stay metres.
    let eye = (inverse*vec4<f32>(near_world, 1.0)).xyz/mat.bound_half_m;
    let ray = (inverse*vec4<f32>(direction, 0.0)).xyz/mat.bound_half_m;
    // One face of the bound draws the medium: the far one while the camera is inside it.
    if front == is_inside(eye) { return vec4<f32>(0.0); }
    // Reverse Z: zero is clear sky.
    var solid = 1.0e30;
    if depth > 0.0 { solid = dot(position_ndc_to_world(vec3<f32>(ndc.xy, depth)) - near_world, direction); }
    let inside = crossing(eye, ray, solid);
    let length_m = inside.y - inside.x;
    if !(length_m > 0.0) { return vec4<f32>(0.0); }

    let optical_depth = mat.extinction*length_m;
    let stopped = 1.0 - exp(-optical_depth);
    // The mean over the length of what the medium before a point lets through.
    var seen = 1.0 - 0.5*optical_depth;
    if optical_depth > 1.0e-3 { seen = stopped/optical_depth; }
    var light = mat.emission*length_m*seen;

    let sun = scene_sun();
    if optical_depth > 1.0e-6 && any(sun.illuminance > vec3<f32>(0.0)) {
        let to_sun = (inverse*vec4<f32>(sun.direction, 0.0)).xyz/mat.bound_half_m;
        // Each step stands for the same share of the light that the medium stops.
        var sunlit = 0.0;
        for (var i = 0u; i < SUN_STEPS; i += 1u) {
            let share = (f32(i) + 0.5)/f32(SUN_STEPS);
            let at = inside.x - log(1.0 - share*stopped)/mat.extinction;
            let past = crossing(eye + ray*at, to_sun, 1.0e30);
            sunlit += exp(-mat.extinction*(past.y - past.x))*sun_past_objects(sun, near_world + direction*at, input.position.xy);
        }
        light += mat.albedo*sun.illuminance*phase_function(clamp(mat.asymmetry, -0.95, 0.95), dot(direction, sun.direction))*stopped*sunlit/f32(SUN_STEPS);
    }
    // The middle of the part in the medium stands for all of it in the air before it.
    let middle = near_world + 0.5*(inside.x + inside.y)*direction;
    return premultiplied_through_air(vec4<f32>(light*view.exposure, stopped), middle);
}

fn is_inside(p: vec3<f32>) -> bool {
    if mat.bound_shape < 0.5 { return dot(p, p) < 1.0; }
    if mat.bound_shape < 1.5 { return dot(p.xz, p.xz) < 1.0 && abs(p.y) < 1.0; }
    return all(abs(p) < vec3<f32>(1.0));
}

/// The part of a ray from 0 to `end` in the unit shape, or two equal numbers.
fn crossing(o: vec3<f32>, d: vec3<f32>, end: f32) -> vec2<f32> {
    var part = vec2<f32>(0.0, end);
    if mat.bound_shape < 0.5 {
        part = clip_to_round(o, d, part);
    } else if mat.bound_shape < 1.5 {
        part = clip_to_round(vec3<f32>(o.x, 0.0, o.z), vec3<f32>(d.x, 0.0, d.z), part);
        part = clip_to_slab(o.y, d.y, part);
    } else {
        part = clip_to_slab(o.x, d.x, part);
        part = clip_to_slab(o.y, d.y, part);
        part = clip_to_slab(o.z, d.z, part);
    }
    if !(part.y > part.x) { return vec2<f32>(0.0); }
    return part;
}

/// Clips to |o + t d| < 1, measured from the point nearest to the centre.
fn clip_to_round(o: vec3<f32>, d: vec3<f32>, part: vec2<f32>) -> vec2<f32> {
    let speed_squared = dot(d, d);
    // Along the axis of a cylinder the distance to it does not change.
    if !(speed_squared > 1.0e-30) { return select(vec2<f32>(0.0), part, dot(o, o) < 1.0); }
    let nearest = -dot(o, d)/speed_squared;
    let offset = o + nearest*d;
    let within = 1.0 - dot(offset, offset);
    if !(within > 0.0) { return vec2<f32>(0.0); }
    let half_length = sqrt(within/speed_squared);
    return vec2<f32>(max(part.x, nearest - half_length), min(part.y, nearest + half_length));
}

/// Clips to -1 < o + t d < 1.
fn clip_to_slab(o: f32, d: f32, part: vec2<f32>) -> vec2<f32> {
    if !(abs(d) > 1.0e-20) { return select(vec2<f32>(0.0), part, abs(o) < 1.0); }
    let a = (-1.0 - o)/d;
    let b = (1.0 - o)/d;
    return vec2<f32>(max(part.x, min(a, b)), min(part.y, max(a, b)));
}
