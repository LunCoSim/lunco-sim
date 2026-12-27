import super::volume_block::{volume_block_corner, volume_block_depth};

//! Puts a small image of volumes into the picture. Each pixel blends the 3 by 3 texels
//! round it. A texel counts by how close the solid surface it was marched to is to the
//! surface at the pixel, so light in front of the background does not run over the edge of
//! a hull, nor the hull's lesser light into the background.
//!
//! The output is premultiplied: light in RGB and, in alpha, the share of the picture behind
//! that the volumes stop.

struct Composite {
    view_from_clip: mat4x4<f32>,
    /// Corner and size in pixels.
    viewport: vec4<f32>,
    /// Texels of the small image.
    size: vec2<f32>,
    /// Pixels along the side of a texel's block.
    block: f32,
    padding: f32,
}
@group(0) @binding(0) var volumes: texture_2d<f32>;
@group(0) @binding(1) var<uniform> composite: Composite;
@if((MULTISAMPLED)) @group(0) @binding(2) var scene_depth: texture_depth_multisampled_2d;
@if((!MULTISAMPLED)) @group(0) @binding(2) var scene_depth: texture_depth_2d;

const CLEAR_SKY_M = 1.0e12;
/// Relative difference of two distances at which a texel counts half.
const SAME_SURFACE = 0.02;

/// Distance along the view axis of a depth.
fn axial_m(depth: f32) -> f32 {
    let at = composite.view_from_clip*vec4<f32>(0.0, 0.0, depth, 1.0);
    if abs(at.w) < 1.0e-12 { return CLEAR_SKY_M; }
    return clamp(-at.z/at.w, 1.0e-6, CLEAR_SKY_M);
}

fn texel_m(texel: vec2<f32>) -> f32 {
    var corners: array<f32, 4>;
    for (var corner = 0u; corner < 4u; corner += 1u) {
        let pixel = composite.viewport.xy
            + volume_block_corner(texel, corner, composite.viewport.zw, composite.size, composite.block);
        corners[corner] = textureLoad(scene_depth, vec2<i32>(pixel), 0);
    }
    return axial_m(volume_block_depth(texel, vec4<f32>(corners[0], corners[1], corners[2], corners[3])));
}

/// Weights of three texels in a row for a point `f` texels from the middle one's centre.
fn spread(f: f32) -> vec3<f32> {
    return vec3<f32>(0.5*(0.5 - f)*(0.5 - f), 0.75 - f*f, 0.5*(0.5 + f)*(0.5 + f));
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = (position.xy - composite.viewport.xy)*composite.size/composite.viewport.zw;
    let middle = floor(at); let f = at - middle - 0.5;
    let across = spread(f.x); let down = spread(f.y);
    var colors: array<vec4<f32>, 9>;
    var any_light = vec4<f32>(0.0);
    for (var i = 0u; i < 9u; i += 1u) {
        let step = vec2<f32>(f32(i % 3u), f32(i / 3u)) - 1.0;
        let texel = clamp(middle + step, vec2<f32>(0.0), composite.size - 1.0);
        colors[i] = textureLoad(volumes, vec2<i32>(texel), 0);
        any_light += abs(colors[i]);
    }
    if all(any_light == vec4<f32>(0.0)) { return vec4<f32>(0.0); }
    var distances: array<f32, 9>;
    for (var i = 0u; i < 9u; i += 1u) {
        let step = vec2<f32>(f32(i % 3u), f32(i / 3u)) - 1.0;
        distances[i] = texel_m(clamp(middle + step, vec2<f32>(0.0), composite.size - 1.0));
    }
    // A pixel on an outline has samples on both sides; each side has its own blend.
    @if((MULTISAMPLED)) let samples = i32(textureNumSamples(scene_depth));
    @if((!MULTISAMPLED)) let samples = 1;
    var light = vec4<f32>(0.0);
    for (var s = 0; s < samples; s += 1) {
        // For a picture with one sample the last argument is the mip level, which is 0.
        let here = axial_m(textureLoad(scene_depth, vec2<i32>(position.xy), s));
        var sum = vec4<f32>(0.0); var total = 0.0;
        for (var i = 0u; i < 9u; i += 1u) {
            let apart = min(abs(distances[i] - here)/min(distances[i], here), 1.0e3)/SAME_SURFACE;
            // Never zero: where no texel has the pixel's surface, the closest one leads.
            let weight = across[i % 3u]*down[i / 3u]/(1.0 + apart*apart);
            sum += colors[i]*weight; total += weight;
        }
        light += sum/max(total, 1.0e-20);
    }
    return light/f32(samples);
}
