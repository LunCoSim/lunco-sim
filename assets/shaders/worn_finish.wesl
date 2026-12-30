//!@capability lunco.shadow-receiver.surface.v1
//!@capability lunco.surface.v1
import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::lunco_noise::{vnoise, vnoise_gradient};
import lunco::shaders::pbr_lit::{lit_surface, surface_point};
import lunco::shaders::surface::{SurfacePoint, SurfaceSample};

//! Paint, bare metal, cloth: one plain colour with the unevenness of a made thing. Geometry in metres;
//! a scale on the prim is allowed for. With `wear`, `grain` and `dust` at 0 it is a plain material.
//! `wear` mottles colour and gloss, `grain` roughens the surface over a few millimetres, and moon dust lies on what is
//! lower than the height `dust_y` of the geometry, thickest on faces that look up its Y axis.
//!@ui      base_color color "Colour of the clean surface"
//!@default base_color 0.5,0.5,0.5
//!@ui      roughness 0 1 "Mean roughness"
//!@default roughness  0.5
//!@ui      metallic 0 1 "Metal under the dust"
//!@default metallic   0.0
//!@ui      wear 0 1 "Mottling of colour and gloss"
//!@default wear       0.5
//!@ui      grain 0 1 "Unevenness over a few millimetres"
//!@default grain      0.15
//!@ui      dust 0 1 "Moon dust on the lower part"
//!@default dust       0.0
//!@default dust_y     0.0
struct Material {
    base_color: vec3<f32>,
    roughness: f32,
    metallic: f32,
    wear: f32,
    grain: f32,
    dust: f32,
    dust_y: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let p = at.position*at.scale; let px = at.footprint_m;
    let broad = vnoise(p*1.9 + 5.0); let mid = mix(0.5, vnoise(p*13.0), 1.0 - smoothstep(0.03, 0.09, px));
    let near = 1.0 - smoothstep(0.003, 0.010, px);
    let rough = vnoise_gradient(p*90.0);
    let mottle = (0.6*broad + 0.4*mid - 0.5)*m.wear;
    var color = m.base_color*(1.0 + 0.30*mottle);
    // Gravity is close to the geometry's Y for everything here that gets dusty.
    let up = max((transpose(at.rotation)*at.normal).y, 0.0);
    let low = smoothstep(m.dust_y + 0.25, m.dust_y - 0.25, p.y + 0.5*(broad - 0.5));
    let dust = clamp(m.dust*low*(0.35 + 0.65*up)*(0.55 + 0.9*mid), 0.0, 0.95);
    color = mix(color, vec3<f32>(0.20, 0.19, 0.18), dust);
    let normal = normalize(at.normal + at.rotation*rough.yzw*m.grain*near*0.10);
    return SurfaceSample(false, color, clamp(m.roughness + 0.25*mottle + 0.4*dust, 0.06, 1.0), m.metallic*(1.0 - dust), 0.5, normal, vec3<f32>(0.0));
}
@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_surface(input, is_front, surface_at(surface_point(input), mat));
}
