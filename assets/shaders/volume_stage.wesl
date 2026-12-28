import bevy_pbr::air::haze::premultiplied_through_air;
import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput, mesh_view_bindings::view};
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::volume::{VolumeLight, VolumeRay, solid_distance};
import super::volume_resolution::volume_frag_coord;
@if(DEPTH_PREPASS || WEBGL2)
import super::volume_resolution::volume_scene_depth;

//! What the engine does for every volume shader, before and after its `light_along`. The
//! fragment that calls these is written by `volume_stage.rs` of `lunco-render-bevy`.

@if(DEPTH_PREPASS || WEBGL2)
fn volume_ray(input: VertexOutput, coverage: u32) -> VolumeRay {
    let ndc = frag_coord_to_ndc(volume_frag_coord(input.position)).xy;
    let world_start = position_ndc_to_world(vec3<f32>(ndc, 1.0));
    // Orthographic rays are parallel; the others part at the camera. The direction is taken in
    // the view: the near plane is so close that two places in the world differ by rounding
    // alone when the camera is far from the origin.
    let orthographic = view.clip_from_view[3].w == 1.0;
    let near = view.view_from_clip*vec4<f32>(ndc, 1.0, 1.0);
    let view_direction = select(near.xyz/near.w, vec3<f32>(0.0, 0.0, -1.0), orthographic);
    let world_direction = normalize((view.world_from_view*vec4<f32>(view_direction, 0.0)).xyz);
    let local_from_world = mesh_functions::get_local_from_world(input.instance_index);
    return VolumeRay(
        (local_from_world*vec4<f32>(world_start, 1.0)).xyz,
        (local_from_world*vec4<f32>(world_direction, 0.0)).xyz,
        world_start,
        world_direction,
        solid_distance(ndc, volume_scene_depth(input.position, 0u), world_start, world_direction),
        local_from_world,
        input.position.xy,
        coverage,
    );
}

/// The picture of the light: exposed, seen through the air, and multiplied by its cover already.
fn volume_picture(ray: VolumeRay, light: VolumeLight) -> vec4<f32> {
    if light.cover <= 0.0 && all(light.luminance <= vec3<f32>(0.0)) { return vec4<f32>(0.0); }
    return premultiplied_through_air(vec4<f32>(light.luminance*view.exposure, light.cover),
        ray.world_start + light.distance_m*ray.world_direction);
}
