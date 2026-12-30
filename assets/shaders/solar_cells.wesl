//!@capability lunco.shadow-receiver.surface.v1
//!@capability lunco.surface.v1
import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::lunco_noise::hash12;
import lunco::shaders::pbr_lit::{lit_surface, surface_point};
import lunco::shaders::surface::{SurfacePoint, SurfaceSample};

//! Solar cells side by side on a flat sheet, or round a hull on Y when `radius_m` is not 0. Cells keep their size in
//! metres on any sheet; `solar_panel.wesl` divides a sheet with UVs into rows and columns instead. Geometry in metres.
//! Cells lie `cell_m` apart with `gap_m` between them, `per_panel` rows to a panel; panels meet in a wider seam.
//! Two conductors `bus_m` wide cross each cell.
//! Lines are averaged over the pixel: from afar the sheet keeps its mean colour instead of flickering.
//!@ui      cell_color color "Colour of the cells"
//!@default cell_color 0.012,0.022,0.075
//!@ui      line_color color "Colour of the gaps and conductors"
//!@default line_color 0.42,0.40,0.36
//!@default cell_m     0.16
//!@default gap_m      0.007
//!@default per_panel  4.0
//!@default seam_m     0.028
//!@default radius_m   0.0
//!@default bus_m      0.0035
struct Material {
    cell_color: vec3<f32>,
    cell_m: f32,
    line_color: vec3<f32>,
    gap_m: f32,
    per_panel: f32,
    seam_m: f32,
    radius_m: f32,
    bus_m: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

fn filled(x: f32, duty: f32) -> f32 { return floor(x)*duty + min(fract(x), duty); }
/// Mean cover over a pixel `px` wide of lines `width` wide, one every `pitch`, with the middle of one at 0.
fn lines(x: f32, pitch: f32, width: f32, px: f32) -> f32 {
    let duty = width/pitch; let s = max(px/pitch, 1.0e-3); let c = x/pitch + 0.5*duty;
    return clamp((filled(c + 0.5*s, duty) - filled(c - 0.5*s, duty))/s, 0.0, 1.0);
}
fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let local = abs(transpose(at.rotation)*at.normal); let p = at.position; let px = at.footprint_m;
    var uv = p.xy; var wide = px/max(at.scale.xy, vec2<f32>(1.0e-3));
    if m.radius_m > 0.0 { uv = vec2<f32>(atan2(p.z, p.x)*m.radius_m, p.y); }
    else if local.y > 0.7 { uv = p.xz; wide = px/max(at.scale.xz, vec2<f32>(1.0e-3)); }
    let gap = max(lines(uv.x, m.cell_m, m.gap_m, wide.x), lines(uv.y, m.cell_m, m.gap_m, wide.y));
    let bus = 0.5*lines(uv.x + 0.25*m.cell_m, 0.5*m.cell_m, m.bus_m, wide.x);
    let panel = m.cell_m*m.per_panel; let seam = max(lines(uv.x, panel, m.seam_m, wide.x), lines(uv.y, panel, m.seam_m, wide.y));
    let cell = floor(uv/m.cell_m); let seen = 1.0 - smoothstep(0.2, 0.7, max(wide.x, wide.y)/m.cell_m);
    let shade = 1.0 + 0.35*(hash12(cell) - 0.5)*seen;
    var color = mix(m.cell_color*shade, m.line_color, clamp(bus + (1.0 - bus)*0.55*gap, 0.0, 1.0));
    color = mix(color, vec3<f32>(0.05, 0.05, 0.055), seam);
    // Every cell lies a hair off its neighbours, so that they do not all catch the Sun at once.
    let lean = (vec3<f32>(hash12(cell + 7.0), hash12(cell + 19.0), hash12(cell + 31.0)) - 0.5)*0.03*seen;
    return SurfaceSample(false, color, 0.24 + 0.3*max(gap, seam), 0.0, 0.5, normalize(at.normal + lean), vec3<f32>(0.0));
}
@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_surface(input, is_front, surface_at(surface_point(input), mat));
}
