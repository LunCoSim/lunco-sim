import super::lunco_noise::hash13;
import bevy_render::color_operations::srgb_to_linear;

//! Repeatable regolith detail sampling shared by the regolith surface shaders.
//!
//! The rasters are the engine's synthesized regolith (or an authored detail
//! scan): one periodic tile carrying grain, clods and small craters as a single
//! surface. Mip filtering removes each scale continuously as it falls below a
//! pixel, so no distance bands or fades are needed.
//!
//! The tile is sampled by hex tiling (Mikkelsen 2022, "Practical Real-Time
//! Hex-Tiling"): each point blends three hexagonal cells, and each cell reads the
//! tile at its own random rotation and offset, so the square repeat disappears
//! without seams. Blend weights are sharpened by the albedo contrast of each
//! sample, which keeps the blend from washing grains and crater rims into a flat
//! average. One weight set drives all maps so colour, normal and occlusion stay
//! registered. Explicit rotated derivatives keep native mip and anisotropic
//! filtering across cell boundaries.
//!
//! The synthesized surface raster's B/A channels carry the detail's directional
//! horizon, from which `regolith_detail_sun_visibility` casts the sun shadows of crater
//! walls and clods that a normal map alone cannot show at a low sun. Its normal
//! raster's alpha carries the sRGB grey tone, so it has no albedo raster.

struct DetailSample {
    // Linear luminance of the reflectance.
    luminance: f32,
    // Tangent-space normal in the caller's detail frame.
    normal: vec3<f32>,
    // R = roughness, G = ambient occlusion.
    surface: vec4<f32>,
    // First azimuthal harmonic (a, b) of the horizon sine in the caller's
    // detail frame: h(φ) ≈ h₀ + a·cos φ + b·sin φ. Decoded from surface B/A,
    // and meaningful only for the synthesized regolith.
    horizon: vec2<f32>,
}

// A cell is evaluated by six triangles, each at another call site. The hash is
// exact on the integer cell identity, so all of them read the same rotation and
// offset; a rounded value would cut the detail along the shared edges.
fn hex_cell_random(cell: vec2<i32>) -> vec3<f32> {
    let p = vec2<f32>(cell);
    return vec3(
        hash13(vec3(p.x, 0.0, p.y)),
        hash13(vec3(p.x, 1.0, p.y)),
        hash13(vec3(p.x, 2.0, p.y)),
    );
}

// Rotated, offset coordinates of one hex cell's sample. Returns the rotation as
// (cos, sin) so tangent normals can be turned back into the detail frame.
fn hex_cell_uv(uv: vec2<f32>, cell: vec2<i32>) -> vec4<f32> {
    let centre = vec2(f32(cell.x) + 0.5 * f32(cell.y), 0.8660254 * f32(cell.y)) / 3.4641016;
    let r = hex_cell_random(cell);
    let angle = r.x * 6.2831853;
    let cs = vec2(cos(angle), sin(angle));
    let d = uv - centre;
    let rotated = vec2(cs.x * d.x - cs.y * d.y, cs.y * d.x + cs.x * d.y);
    return vec4(rotated + centre + r.yz, cs);
}

fn rotate_grad(v: vec2<f32>, cs: vec2<f32>) -> vec2<f32> {
    return vec2(cs.x * v.x - cs.y * v.y, cs.y * v.x + cs.x * v.y);
}

/// Sample the detail tile at `uv` (tile units) with screen derivatives `dx`/`dy`.
fn sample_regolith_detail(
    albedo_tex: texture_2d<f32>, normal_tex: texture_2d<f32>, surface_tex: texture_2d<f32>,
    detail_sampler: sampler, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>,
    with_normal: bool, with_surface: bool, synthesized: bool,
) -> DetailSample {
    let st = uv * 3.4641016;
    let skewed = vec2(st.x - 0.57735027 * st.y, 1.15470054 * st.y);
    let base = vec2<i32>(floor(skewed));
    let f = fract(skewed);
    let z = 1.0 - f.x - f.y;
    let s = step(0.0, -z);
    let s2 = 2.0 * s - 1.0;
    let si = i32(s);
    let cells = array(base + vec2(si, si), base + vec2(si, 1 - si), base + vec2(1 - si, si));
    var w = vec3(-z * s2, s - f.y * s2, s - f.x * s2);
    var at = array<vec4<f32>, 3>();
    var normals = array<vec3<f32>, 3>();
    var luminance = vec3(0.0);
    for (var i = 0u; i < 3u; i++) {
        at[i] = hex_cell_uv(uv, cells[i]);
        let gx = rotate_grad(dx, at[i].zw);
        let gy = rotate_grad(dy, at[i].zw);
        if (synthesized) {
            let packed = textureSampleGrad(normal_tex, detail_sampler, at[i].xy, gx, gy);
            normals[i] = packed.xyz;
            luminance[i] = srgb_to_linear(vec3(packed.a)).x;
        } else {
            luminance[i] = dot(textureSampleGrad(albedo_tex, detail_sampler, at[i].xy, gx, gy).rgb,
                vec3(0.2126, 0.7152, 0.0722));
        }
    }
    // The reference brightness weighs each cell by its own share. A cell that
    // has faded out at an edge therefore cannot change the other two there.
    w = w * mix(vec3(1.0), luminance / max(dot(luminance, w), 1e-4), 0.6);
    w = pow(max(w, vec3(0.0)), vec3(7.0));
    // Most points now belong to one cell. The others end smoothly here, which
    // saves their normal and surface samples.
    w = max(w / max(w.x + w.y + w.z, 1e-6) - vec3(0.02), vec3(0.0));
    w = w / (w.x + w.y + w.z);
    var out = DetailSample(dot(w, luminance), vec3(0.0), vec4(0.0), vec2(0.0));
    for (var i = 0u; i < 3u; i++) {
        if (w[i] <= 0.0) { continue; }
        let cs = at[i].zw;
        let gx = rotate_grad(dx, cs);
        let gy = rotate_grad(dy, cs);
        if (with_normal) {
            if (!synthesized) {
                normals[i] = textureSampleGrad(normal_tex, detail_sampler, at[i].xy, gx, gy).xyz;
            }
            let ts = normals[i] * 2.0 - vec3(1.0);
            // Undo the cell rotation: the sampled slope is expressed in rotated axes.
            out.normal += w[i] * vec3(cs.x * ts.x + cs.y * ts.y, -cs.y * ts.x + cs.x * ts.y, ts.z);
        }
        if (with_surface) {
            let surface = textureSampleGrad(surface_tex, detail_sampler, at[i].xy, gx, gy);
            let hz = surface.ba * 2.0 - vec2(1.0);
            out.surface += w[i] * surface;
            out.horizon += w[i] * vec2(cs.x * hz.x + cs.y * hz.y, -cs.y * hz.x + cs.x * hz.y);
        }
    }
    out.normal = select(vec3(0.0, 0.0, 1.0), normalize(out.normal), with_normal);
    out.surface = select(vec4(1.0), out.surface, with_surface);
    // Reuse the baked slope map at a finer pitch where its grains are
    // resolvable. The extra slope fades out before the coarse mip levels.
    // The primary surface owns the horizon, occlusion and mean reflectance.
    let grain_scale = 5.3;
    let footprint = max(length(dx), length(dy)) * grain_scale;
    let grain = 1.0 - smoothstep(0.004, 0.022, footprint);
    if (synthesized && with_normal && grain > 0.0) {
        let fine = textureSampleGrad(normal_tex, detail_sampler,
            uv * grain_scale + vec2(0.37, 0.61), dx * grain_scale, dy * grain_scale);
        let slope = (fine.xy * 2.0 - vec2(1.0)) * (0.46 * grain);
        out.normal = normalize(vec3(out.normal.xy + slope * out.normal.z, out.normal.z));
    }
    return out;
}

// The detail frame's +U projected into the surface. A face whose normal is +U
// itself (the side of a box) has no projection, so another axis stands in.
fn detail_tangent(n: vec3<f32>, axis_x: vec3<f32>) -> vec3<f32> {
    var t = axis_x - n * dot(axis_x, n);
    if (dot(t, t) < 1e-6) {
        let other = select(vec3(0.0, 0.0, -1.0), vec3(0.0, 1.0, 0.0), abs(n.z) > 0.7);
        t = other - n * dot(other, n);
    }
    return normalize(t);
}

/// Fraction of the sun that clears the detail's own horizon: the small-scale
/// cast shadows of crater walls and clods. `n` is the surface normal the detail
/// sits on (before the detail normal), `axis_x` the detail frame's +U and
/// `sun` the unit direction to the sun, all in one space. The isotropic
/// horizon term is recovered from the occlusion, which the bake stores as
/// `mean(1 - h²) = 1 - h₀² - (a² + b²)/2`.
fn regolith_detail_sun_visibility(detail: DetailSample, n: vec3<f32>, axis_x: vec3<f32>, sun: vec3<f32>) -> f32 {
    let tangent = detail_tangent(n, axis_x);
    let bitangent = cross(n, tangent);
    let sun_ts = vec3(dot(sun, tangent), dot(sun, bitangent), dot(sun, n));
    let azimuth = sun_ts.xy / max(length(sun_ts.xy), 1e-4);
    let hv = detail.horizon;
    let h0 = sqrt(max(1.0 - detail.surface.g - 0.5 * dot(hv, hv), 0.0));
    let horizon = h0 + dot(hv, azimuth);
    // The penumbra covers the solar disc plus the spread the mip filter has
    // already folded into the stored horizon.
    return smoothstep(horizon - 0.03, horizon + 0.03, sun_ts.z);
}

/// Albedo multiplier that applies the detail's relative tone around its mean,
/// so the material keeps its own broad reflectance.
fn regolith_detail_tone(detail: DetailSample, albedo_mean: f32, weight: f32) -> f32 {
    let relative_tone = clamp(detail.luminance / max(albedo_mean, 0.001), 0.25, 4.0);
    return mix(1.0, relative_tone, weight);
}

/// Perturb `n` by a tangent-space detail normal. `axis_x` is the detail
/// frame's +U direction in the same space as `n`.
fn apply_regolith_detail_normal(n: vec3<f32>, axis_x: vec3<f32>, ts: vec3<f32>, strength: f32) -> vec3<f32> {
    let tangent = detail_tangent(n, axis_x);
    let bitangent = normalize(cross(n, tangent));
    return normalize(tangent * ts.x * strength + bitangent * ts.y * strength + n * max(ts.z, 0.05));
}
