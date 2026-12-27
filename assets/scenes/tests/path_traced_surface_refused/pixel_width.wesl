//!@capability lunco.surface.v1
import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::pbr_lit::{lit_surface, surface_point};
import lunco::shaders::surface::{SurfacePoint, SurfaceSample};

//! TEST-ONLY. The picture of the rasterizer compiles, and the function for the path tracer compares neighbouring pixels.

//!@default shade 0.5
struct Material {
    shade: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let shade = m.shade + fwidth(at.uv.x);
    return SurfaceSample(false, vec3<f32>(shade), 1.0, 0.0, 0.0, at.normal, vec3<f32>(0.0));
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_surface(in, is_front, surface_at(surface_point(in), mat));
}
