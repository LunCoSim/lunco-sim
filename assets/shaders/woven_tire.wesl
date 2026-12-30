//!@capability lunco.shadow-receiver.surface.v1
//!@capability lunco.surface.v1
import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::pbr_lit::{lit_surface, surface_point};
import lunco::shaders::surface::{SurfacePoint, SurfaceSample};

//! Woven wire of an airless tire, after the wheels of Apollo's rover: you see through it. The axle is the geometry's X;
//! metres, without scale. `radius_m` is the tire's outer radius, `pitch_m` the distance between wires, `wire_m` their width.
//! Farther off, where a pixel is wider than the holes, the rasterizer closes them and the wire takes the mean shade of
//! both. The path tracer keeps the holes, because its rays average them.
//!@ui      wire_color color "Colour of the wire"
//!@default wire_color 0.40,0.40,0.42
//!@default pitch_m    0.034
//!@default wire_m     0.011
//!@default radius_m   0.4455
struct Material {
    wire_color: vec3<f32>,
    pitch_m: f32,
    wire_m: f32,
    radius_m: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

const TAU = 6.28318530718;

fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let p = at.position; let r = length(p.yz);
    // A whole number of wires goes round. The sidewalls carry on the pattern inwards.
    let n = round(TAU*m.radius_m/m.pitch_m); let a = atan2(p.y, p.z)/TAU*n;
    let s = (abs(p.x) + (m.radius_m - r))*sign(p.x)/m.pitch_m;
    let u = abs(fract(a + s) - 0.5); let v = abs(fract(a - s) - 0.5);          // 0.5 on a wire, 0 in the middle of a hole
    let blur = at.footprint_m/m.pitch_m; let close = smoothstep(0.05, 0.18, blur);
    let half = mix(0.5*m.wire_m/m.pitch_m, 0.5, close);
    let du = 0.5 - u; let dv = 0.5 - v;
    let hole = du > half && dv > half;
    let over = fract(0.5*(floor(a + s) + floor(a - s))) > 0.25;
    let round_it = select(dv, du, (du < dv) == over || dv > half)/max(half, 1.0e-3);
    let color = m.wire_color*mix(1.0 - 0.45*clamp(round_it, 0.0, 1.0), 0.30, close);
    return SurfaceSample(hole, color, 0.45, 0.65*(1.0 - 0.7*close), 0.5, at.normal, vec3<f32>(0.0));
}
@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_surface(input, is_front, surface_at(surface_point(input), mat));
}
