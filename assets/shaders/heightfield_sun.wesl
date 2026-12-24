import super::solar_disc::disc_above_skyline;

// Bilinear heightfield fetch via textureLoad (R32Float is non-filterable in
// core WebGPU). `g` is in texel coordinates [0, res-1].
fn hf_height(tex: texture_2d<f32>, g: vec2<f32>, res: i32) -> f32 {
    let gc = clamp(g, vec2(0.0), vec2(f32(res - 1)));
    let i0 = vec2<i32>(floor(gc));
    let i1 = min(i0 + vec2(1, 1), vec2(res - 1, res - 1));
    let f = fract(gc);
    let h00 = textureLoad(tex, i0, 0).r;
    let h10 = textureLoad(tex, vec2(i1.x, i0.y), 0).r;
    let h01 = textureLoad(tex, vec2(i0.x, i1.y), 0).r;
    let h11 = textureLoad(tex, i1, 0).r;
    return mix(mix(h00, h10, f.x), mix(h01, h11, f.x), f.y);
}

// Site coordinates use a horizontal zero skyline. The globe supplies its curved skyline.
fn sun_visibility(tex: texture_2d<f32>, uv: vec2<f32>, sun: vec3<f32>, radius: f32,
    march: vec4<f32>, size: vec2<f32>, res: f32, elevation: f32) -> f32 {
    let horizontal = sun.xz;
    let length_xz = length(horizontal);
    if (length_xz == 0.0) { return disc_above_skyline(elevation, radius, 0.0); }
    let dir = horizontal / length_xz;
    let p0 = uv * size;
    let to_grid = (res - 1.0) / size;
    let receiver = hf_height(tex, p0 * to_grid, i32(res)) + march.y;
    let texel = min(size.x, size.y) / (res - 1.0);
    var t = texel;
    var skyline = 0.0;
    let upper = tan(min(1.5707962, elevation + radius));
    for (var i = 0u; i < u32(march.x); i++) {
        let p = p0 + dir * t;
        if (any(p < vec2(0.0)) || any(p > size)) { break; }
        skyline = max(skyline, (hf_height(tex, p * to_grid, i32(res)) - receiver) / t);
        if (skyline >= upper) { return 0.0; }
        t = t * march.z + texel * march.w;
    }
    return disc_above_skyline(elevation, radius, atan(skyline));
}
