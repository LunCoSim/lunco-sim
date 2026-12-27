//!@capability lunco.medium.v1
import lunco::shaders::medium::MediumSample;

//! TEST-ONLY. The picture of the rasterizer compiles, and the function for the path tracer does not.

//!@default extinction 0.1
struct Material {
    extinction: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    let extinction: f32 = position;
    return MediumSample(extinction, 0.0, vec3<f32>(0.5), vec3<f32>(0.0));
}

fn medium_majorant(m: Material) -> f32 {
    return m.extinction;
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0*mat.extinction);
}
