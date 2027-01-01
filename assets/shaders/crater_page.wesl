//! Small craters of the ground around the camera, kept in a texture.
//!
//! `fill` works them out with `fine_craters` for blocks of texels, `stored_craters` reads them back. A texel of
//! layer L covers 0.02*2^L metres and its address repeats over the ground, so a block that stays in reach of the
//! camera stays in the texture. The number of blocks, the texel and `SHARPER` are those of `crates/lunco-render/src/crater_pages.rs`.
import super::fine_craters::{fine_craters, FineCraters};

const TEXEL_M: f32 = 0.02;
const BLOCKS: i32 = 16;
/// Layers finer than the pixel that a pixel reads. Mixing texels softens them: without this thin rims disappear.
const SHARPER: f32 = 0.5;
/// Added to the stored sunlight: an empty texel has less.
const FILLED: f32 = 4.0;

struct Fill {
    population: vec4<f32>,
    shape: vec4<f32>,
    reach: vec4<f32>,
    clear_a: vec4<f32>,
    clear_b: vec4<f32>,
    clear_rule: vec4<f32>,
    /// Direction to the Sun; w = half extent of the terrain (m).
    sun: vec4<f32>,
}

@group(0) @binding(0) var<uniform> craters: Fill;
/// Block on the ground (x, z), layer, and 1 to fill it or 0 to empty it.
@group(0) @binding(1) var<storage, read> blocks: array<vec4<i32>>;
@group(0) @binding(2) var page: texture_storage_2d_array<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn fill(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let block = blocks[group.z];
    let size = i32(textureDimensions(page).x) / BLOCKS;
    let inside = vec2<i32>(group.xy * 8u + local.xy);
    let texel = ((block.xy % BLOCKS + BLOCKS) % BLOCKS) * size + inside;
    var stored = vec4<f32>(0.0);
    if (block.w != 0) {
        let texel_m = TEXEL_M * exp2(f32(block.z));
        let p = (vec2<f32>(block.xy * size + inside) + 0.5) * texel_m;
        let off = max(abs(p.x), abs(p.y)) / (2.0 * craters.sun.w);
        let c = fine_craters(p, craters.population, craters.shape, craters.reach, craters.clear_a, craters.clear_b,
            craters.clear_rule, craters.sun.xyz, texel_m, smoothstep(0.47, 0.52, off));
        stored = vec4<f32>(c.slope, FILLED + c.sun, c.tone);
    }
    textureStore(page, texel, block.z, stored);
}

/// The craters at `p` for a pixel of `pixel` metres, `to_camera` away from the camera over the ground. Negative
/// sunlight says that the texture does not have them: the pixel is too fine, too far, or its block is empty.
fn stored_craters(page: texture_2d_array<f32>, repeating: sampler, p: vec2<f32>, to_camera: vec2<f32>, pixel: f32) -> FineCraters {
    let none = FineCraters(vec2<f32>(0.0), -1.0, 0.0);
    let side = f32(textureDimensions(page).x);
    let level = log2(pixel / TEXEL_M) - SHARPER;
    let finer = floor(level);
    if (side < 64.0 || level < 0.0 || finer + 1.0 >= f32(textureNumLayers(page))) { return none; }
    let span = side * TEXEL_M * exp2(finer);
    // The blocks reach 7.5 of 16 from the camera at least.
    if (max(abs(to_camera.x), abs(to_camera.y)) > 0.46 * span) { return none; }
    let a = textureSampleLevel(page, repeating, p / span, i32(finer), 0.0);
    let b = textureSampleLevel(page, repeating, p / (2.0 * span), i32(finer) + 1, 0.0);
    if (min(a.z, b.z) < FILLED) { return none; }
    let c = mix(a, b, level - finer);
    return FineCraters(c.xy, min(c.z - FILLED, 1.0), c.w);
}
