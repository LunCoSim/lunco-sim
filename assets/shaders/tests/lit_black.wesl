import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::pbr_lit::lit_n_occluded_sun_response;

//! A lit surface that reflects nothing: it shows the air before it and no more.
//!@default roughness 1.0
struct Material { roughness: f32 }
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_n_occluded_sun_response(in, is_front, normalize(in.world_normal), vec3(0.0),
        mat.roughness, 0.0, vec3(0.0), vec3(1.0), vec3(0.0), 1.0, 0.0);
}
