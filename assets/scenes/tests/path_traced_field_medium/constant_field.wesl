//!@capability lunco.medium.v1
import lunco::shaders::medium::MediumSample;
import lunco::shaders::volume::{VolumeLight, VolumeRay, no_light};

//! TEST-ONLY. An even medium given as a function, so its picture is known from
//! uniform_medium.wesl. Only the path tracer draws it.

//!@default extinction 0.0
//!@default asymmetry  0.0
//!@default majorant   1.0
//!@default albedo     0.0,0.0,0.0
//!@default emission   0.0,0.0,0.0
struct Material {
    extinction: f32,
    asymmetry: f32,
    /// The stated majorant as a share of the extinction. Below 1 it is wrong.
    majorant: f32,
    albedo: vec3<f32>,
    emission: vec3<f32>,
}

fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    return MediumSample(m.extinction, m.asymmetry, m.albedo, m.emission);
}

fn medium_majorant(m: Material) -> f32 {
    return m.extinction*m.majorant;
}

fn light_along(ray: VolumeRay) -> VolumeLight {
    return no_light();
}
