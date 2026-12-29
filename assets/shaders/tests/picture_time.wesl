import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::globals};

//! Shows the time that shaders read: a full turn of grey in half a second.
struct Material { unused: f32 }
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(vec3<f32>(fract(globals.time*2.0)), 1.0);
}
