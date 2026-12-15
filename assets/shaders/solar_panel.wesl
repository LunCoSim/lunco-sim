//!@capability lunco.shadow-receiver.surface.v1
import bevy_pbr::render::{
    forward_io::VertexOutput,
    pbr_types,
    pbr_functions,
    mesh_bindings::mesh,
    mesh_view_bindings::view,
};

//! Solar panel material for the general `ShaderMaterial`.
//!
//! Renders a photovoltaic cell grid procedurally on a panel's UV [0,1] surface:
//! a grid of silicon cells separated by dark gaps, metallic bus lines along the
//! cell boundaries, and a dark frame border around the array.
//!
//! Works purely in UV space (no panel dimensions needed). The procedural grid
//! is the albedo for full scene PBR lighting (real sun, shadow maps), so
//! panels respond to the actual light environment.
//!
//! Dynamic, self-describing parameters: the engine reflects the `Material`
//! struct (field names → offsets) and the `//!@` annotations straight out of
//! this file. Edit live (hot-reload) or via the Inspector / `SetObjectProperty`.


//!@ui      cell_color  color "Cell colour"
//!@default cell_color  0.05,0.05,0.35
//!@ui      bus_color   color "Bus line colour"
//!@default bus_color   0.85,0.85,0.90
//!@ui      frame_color color "Frame border colour"
//!@default frame_color 0.35,0.35,0.38
//!@ui      cell_rows   1 96  "Cell rows (along U)"
//!@default cell_rows   12
//!@ui      cell_cols   1 96  "Cell cols (along V)"
//!@default cell_cols   6
//!@ui      cell_gap    0 0.1 "Cell gap (UV)"
//!@default cell_gap    0.02
//!@ui      bus_width   0 0.02 "Bus width (UV)"
//!@default bus_width   0.004
//!@ui      border      0 0.2 "Frame border (UV)"
//!@default border      0.04
//!@ui      seamless_u  0 1 "Seamless U"
//!@default seamless_u  0
//!@ui      v_scale     0.1 10 "V scale / aspect ratio"
//!@default v_scale     1.0
//!@ui      fingers_per_cell  0 64 "Collector fingers per cell"
//!@default fingers_per_cell  0
struct Material {
    cell_color:  vec3<f32>,
    cell_rows:   f32,
    bus_color:   vec3<f32>,
    cell_cols:   f32,
    frame_color: vec3<f32>,
    cell_gap:    f32,
    bus_width:   f32,
    border:      f32,
    seamless_u:  f32,
    v_scale:     f32,
    fingers_per_cell: f32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0)
var<uniform> mat: Material;

// Integral of a periodic line mask. Averaging over the pixel footprint
// preserves conductor coverage when an entire table projects to a few pixels.
fn stripe_integral(x: f32, duty: f32) -> f32 {
    return floor(x) * duty + min(fract(x), duty);
}

fn line_coverage(uv: f32, count: f32, width: f32, footprint: f32) -> f32 {
    let duty = clamp(width * count, 0.0, 1.0);
    let center = uv * count + 0.5 * duty;
    let span = max(footprint * count, 0.0001);
    return clamp((stripe_integral(center + 0.5 * span, duty)
                - stripe_integral(center - 0.5 * span, duty)) / span, 0.0, 1.0);
}

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    let uv = input.uv;
    let rows   = max(mat.cell_rows, 1.0);
    let cols   = max(mat.cell_cols, 1.0);
    let gap    = mat.cell_gap;
    let bus    = mat.bus_width;
    let border = mat.border;

    let footprint = fwidth(uv);
    let gap_x = line_coverage(uv.x, rows, max(gap,bus), footprint.x);
    let gap_y = line_coverage(uv.y, cols, max(gap,bus) * mat.v_scale, footprint.y);
    let bus_x = line_coverage(uv.x, rows, bus, footprint.x);
    let bus_y = line_coverage(uv.y, cols, bus * mat.v_scale, footprint.y);
    let seam = gap_x + gap_y - gap_x * gap_y;
    let metal = bus_x + bus_y - bus_x * bus_y;
    // The narrow collectors meet a pair of ribbons in each cell. Integrate
    // each pitch independently so subpixel wires keep their mean coverage.
    let fingers = round(mat.fingers_per_cell);
    let fine = line_coverage(uv.y, cols * fingers, bus * mat.v_scale * 0.12, footprint.y);
    let ribbon = line_coverage(uv.x + 0.25 / rows, rows * 2.0, bus * 0.55, footprint.x);
    let conductor = select(0.0, ribbon + (1.0 - ribbon) * fine, fingers > 0.0);
    let cell = floor(uv * vec2(rows, cols));
    let tint = fract(dot(cell, vec2(0.75488, 0.56984))) - 0.5;
    let resolved = 1.0 - smoothstep(0.15, 0.75, max(footprint.x * rows, footprint.y * cols));
    let glass = mat.cell_color * (1.0 + select(0.0, 0.18 * tint * resolved, fingers > 0.0));
    var color = mix(glass, mat.bus_color, conductor) * (1.0 - seam) + vec3<f32>(0.02) * (seam - metal)
              + mix(mat.cell_color, mat.bus_color, 0.9) * metal;

    let border_x = (mat.seamless_u < 0.5) && (uv.x < border || uv.x > 1.0 - border);
    let border_y = uv.y < border || uv.y > 1.0 - border;
    if (border_x || border_y) {
        color = mat.frame_color;                                 // frame border
    }

    // Full scene lighting (real sun direction, shadow maps, ambient) over
    // the procedural cell grid, including the terrain's native shadow maps.
    var pbr_input = pbr_types::pbr_input_new();
    pbr_input.flags = mesh[input.instance_index].flags; // keep SHADOW_RECEIVER
    pbr_input.frag_coord = input.position;
    pbr_input.world_position = input.world_position;
    pbr_input.world_normal = pbr_functions::prepare_world_normal(
        normalize(input.world_normal), false, is_front);
    pbr_input.is_orthographic = view.clip_from_view[3].w == 1.0;
    pbr_input.N = pbr_input.world_normal;
    pbr_input.V = pbr_functions::calculate_view(input.world_position, pbr_input.is_orthographic);
    pbr_input.material.base_color = vec4(color, 1.0);
    // The protective cover is continuous over the cells and conductors.
    pbr_input.material.perceptual_roughness = select(0.3, 0.46, border_x || border_y);
    pbr_input.material.metallic = 0.0;
    pbr_input.material.reflectance = vec3(0.5);

    var out = pbr_functions::apply_pbr_lighting(pbr_input);
    out = pbr_functions::main_pass_post_lighting_processing(pbr_input, out);
    return out;
}
