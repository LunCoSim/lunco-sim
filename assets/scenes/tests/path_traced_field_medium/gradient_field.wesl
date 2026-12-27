//!@capability lunco.medium.v1
import lunco::shaders::medium::MediumSample;

//! TEST-ONLY. A Cube of size 1 whose extinction grows evenly along its local Z axis from zero to
//! twice the mean, so a ray along Z crosses the mean times the length. Its parameters differ from
//! those of constant_field.wesl in number, order and type. Only the path tracer draws it.

//!@default tint            0.0,0.0,0.0
//!@default peak            2.0
//!@default mean_extinction 0.0
struct Material {
    tint: vec3<f32>,
    /// The highest extinction as a multiple of the mean.
    peak: f32,
    mean_extinction: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    let share = clamp(position.z + 0.5, 0.0, 1.0);
    return MediumSample(m.mean_extinction*m.peak*share, 0.0, m.tint, vec3<f32>(0.0));
}

fn medium_majorant(m: Material) -> f32 {
    return m.mean_extinction*m.peak;
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return vec4<f32>(mat.tint*0.0, 0.0);
}
