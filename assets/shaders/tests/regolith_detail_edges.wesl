import bevy_pbr::render::forward_io::VertexOutput;
import super::super::regolith_detail::sample_regolith_detail;

// GPU regression for the hex tiling of the ground detail. Neighbouring
// triangles of the lattice share an edge and the two cells at its ends, so the
// detail must have one value on that edge whichever triangle evaluates it.
// Green is the numerical contract; red is a visible straight cut.
struct Material { unused: f32, }
@group(constants::MATERIAL_BIND_GROUP) @binding(17) var detail_albedo_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(18) var detail_sampler: sampler;

fn detail(uv: vec2<f32>) -> vec3<f32> {
    return sample_regolith_detail(detail_albedo_tex, detail_albedo_tex, detail_albedo_tex,
        detail_sampler, uv, vec2(0.0), vec2(0.0), false, false, false).albedo;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    // Cells of a site hundreds of metres from its origin, on both sides of zero.
    let cell = floor((in.uv - vec2(0.5)) * 512.0);
    let along = fract(in.uv.x * 512.0) * 0.8 + 0.1;
    var valid = true;
    // The texture is not constant, so a wrong cell cannot pass unnoticed.
    valid = valid && abs(textureLoad(detail_albedo_tex, vec2(0, 0), 0).r
        - textureLoad(detail_albedo_tex, vec2(3, 0), 0).r) > 0.5;
    // Lattice edges in skewed cell coordinates: row, column and diagonal.
    let starts = array<vec2<f32>, 3>(vec2(0.0, 0.0), vec2(0.0, 0.0), vec2(1.0, 0.0));
    let steps = array<vec2<f32>, 3>(vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(-1.0, 1.0));
    for (var edge = 0u; edge < 3u; edge++) {
        let skewed = cell + starts[edge] + steps[edge] * along;
        let direction = vec2(steps[edge].x + 0.5 * steps[edge].y, 0.8660254 * steps[edge].y);
        let uv = vec2(skewed.x + 0.5 * skewed.y, 0.8660254 * skewed.y) / 3.4641016;
        let across = vec2(-direction.y, direction.x) * 0.0001;
        // The sharpened blend is steep and the probes are 0.0002 tiles apart,
        // so equal cells still differ slightly; other cells differ by far more.
        valid = valid && length(detail(uv - across) - detail(uv + across)) < 0.12;
    }
    return select(vec4(1.0, 0.0, 0.0, 1.0), vec4(0.0, 1.0, 0.0, 1.0), valid);
}
