//!@capability lunco.surface.v1
import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::pbr_lit::{lit_surface, surface_point};
import lunco::shaders::surface::{SurfacePoint, SurfaceSample};

//! TEST-ONLY. A plate with every part of a surface function that a picture can show: two colours
//! with a level between them, a round hole, a normal in the axes of the geometry, and emission.

//!@default base_color 0.5,0.5,0.5
//!@default level_m -100
//!@default frost_color 0.2,0.2,0.2
//!@default hole_radius_m 0
//!@default facing 0,0,0
//!@default emission_cd_m2 0
struct Material {
    base_color: vec3<f32>,
    // Metres along the local Y axis. The frost is below it.
    level_m: f32,
    frost_color: vec3<f32>,
    // Metres around the middle of the geometry.
    hole_radius_m: f32,
    // The front in the axes of the geometry, or zero for the normal of the geometry.
    facing: vec3<f32>,
    emission_cd_m2: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let metres = at.position * at.scale;
    let color = select(m.base_color, m.frost_color, metres.y < m.level_m);
    let cut = length(metres) < m.hole_radius_m;
    let normal = select(at.normal, at.rotation * m.facing, dot(m.facing, m.facing) > 0.0);
    return SurfaceSample(cut, color, 1.0, 0.0, 0.0, normal, vec3<f32>(m.emission_cd_m2));
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_surface(in, is_front, surface_at(surface_point(in), mat));
}
