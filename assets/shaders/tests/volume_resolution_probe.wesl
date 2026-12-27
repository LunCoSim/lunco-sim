//!@capability lunco.volume-depth.v1
//!@capability lunco.volume-resolution.v1
import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput, mesh_view_bindings::view};
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::super::volume_resolution::{volume_frag_coord, volume_march_start};
@if((DEPTH_PREPASS))
import super::super::volume_resolution::volume_scene_depth;

//! A ball of even gas for the test of `lunco:surface:volumeResolution`, marched through a
//! Sphere of radius `bound_m` without scale. Its light does not depend on the exposure.

//!@default gas_color       1.0,1.0,1.0
//!@default small_image_color 0.0,0.0,0.0
//!@default bound_m         1.0
//!@default loss_per_m      1.0
//!@default steps           16.0
struct Material {
    gas_color: vec3<f32>,
    /// Added to the colour only where the ball is drawn into a small image.
    small_image_color: vec3<f32>,
    bound_m: f32,
    loss_per_m: f32,
    steps: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    @if((!DEPTH_PREPASS)) return vec4<f32>(0.0);
    @if((DEPTH_PREPASS)) return shade(input, front, volume_scene_depth(input.position, 0u));
}

fn shade(input: VertexOutput, front: bool, depth: f32) -> vec4<f32> {
    let inverse = mesh_functions::get_local_from_world(input.instance_index);
    let ndc = frag_coord_to_ndc(volume_frag_coord(input.position));
    let near_world = position_ndc_to_world(vec3<f32>(ndc.xy, 1.0));
    let eye = (inverse*vec4<f32>(near_world, 1.0)).xyz;
    let ray = normalize((inverse*vec4<f32>(near_world - view.world_position, 0.0)).xyz);
    // One face of the bound draws the volume: the far one while the camera is inside it.
    if front == (dot(eye, eye) < mat.bound_m*mat.bound_m) { return vec4<f32>(0.0); }
    var solid = 1.0e30;
    if depth > 0.0 { solid = dot((inverse*vec4<f32>(position_ndc_to_world(vec3<f32>(ndc.xy, depth)), 1.0)).xyz - eye, ray); }
    let b = dot(eye, ray); let h = b*b - dot(eye, eye) + mat.bound_m*mat.bound_m;
    if h <= 0.0 { return vec4<f32>(0.0); }
    let from_m = max(0.0, -b - sqrt(h)); let to_m = min(solid, -b + sqrt(h));
    if to_m <= from_m { return vec4<f32>(0.0); }
    let n = clamp(mat.steps, 1.0, 1024.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(input.position, 0.5, 0.0);
    var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = eye + ray*at;
        if dot(p, p) < mat.bound_m*mat.bound_m*1.0001 { clear *= exp(-mat.loss_per_m*d); }
        at += d;
    }
    var color = mat.gas_color;
    @if((VOLUME_BLOCK)) color += mat.small_image_color;
    return vec4<f32>(color*(1.0 - clear), 1.0 - clear);
}
