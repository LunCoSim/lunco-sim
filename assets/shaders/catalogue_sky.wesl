//!@capability lunco.shadow-receiver.surface.v1
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import super::sky_view::{background_ray, solar_disc};

//!@engine sun_dir_world
//!@default sun_dir_world 0,0,-1
//!@engine sun_tan_radius
//!@default sun_tan_radius 0
//!@ui brightness 0 8 "Star brightness"
//!@default brightness 2
//!@ui meridian 0 360 "Right ascension at -Z (degrees)"
//!@default meridian 0
struct Material {
    sun_dir_world: vec3<f32>,
    sun_tan_radius: f32,
    brightness: f32,
    meridian: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var albedo_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var globe_sampler: sampler;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let d = background_ray(in.position.xy);
    let px = max(length(fwidth(d)), 1.0e-7);
    // NASA SVS Deep Star Maps. North up, RA increasing to the left.
    // Ignore camera translation. Wrap only longitude at the map cut so
    // derivatives never select a whole-sky mip across adjacent pixels.
    let longitude = atan2(d.x, -d.z);
    let uv = vec2(0.5 + longitude / 6.28318530718 - mat.meridian / 360.0,
                  0.5 - asin(clamp(d.y, -1.0, 1.0)) / 3.14159265359);
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    let stars = textureSampleGrad(albedo_tex, globe_sampler, uv,
        dx - vec2(round(dx.x), 0.0), dy - vec2(round(dy.x), 0.0)).rgb;
    let sun = solar_disc(d, px, mat.sun_dir_world, mat.sun_tan_radius);
    return vec4(stars * mat.brightness + sun, 1.0);
}
