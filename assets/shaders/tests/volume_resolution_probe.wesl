import super::super::volume::{VolumeLight, VolumeRay, no_light};
import super::super::volume_resolution::volume_march_start;

//! A ball of even gas for the test of `lunco:surface:volumeResolution`, marched through a
//! Sphere of radius `bound_m` without scale.

//! Colours are cd/m2.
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

fn light_along(ray: VolumeRay) -> VolumeLight {
    let b = dot(ray.start, ray.direction);
    let h = b*b - dot(ray.start, ray.start) + mat.bound_m*mat.bound_m;
    if h <= 0.0 { return no_light(); }
    let from_m = max(0.0, -b - sqrt(h)); let to_m = min(ray.solid_m, -b + sqrt(h));
    if to_m <= from_m { return no_light(); }
    let n = clamp(mat.steps, 1.0, 1024.0); let d = (to_m - from_m)/n;
    var at = from_m + d*volume_march_start(ray.pixel, 0.5, 0.0);
    var clear = 1.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = ray.start + ray.direction*at;
        if dot(p, p) < mat.bound_m*mat.bound_m*1.0001 { clear *= exp(-mat.loss_per_m*d); }
        at += d;
    }
    var color = mat.gas_color;
    @if(VOLUME_BLOCK) color += mat.small_image_color;
    return VolumeLight(color*(1.0 - clear), 1.0 - clear, 0.5*(from_m + to_m));
}
