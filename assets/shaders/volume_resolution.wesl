import bevy_pbr::render::mesh_view_bindings::view;
@if((DEPTH_PREPASS && !WEBGL2))
import bevy_pbr::prepass::utils::prepass_depth;
@if((DEPTH_PREPASS && VOLUME_BLOCK))
import super::volume_block::{volume_block_corner, volume_block_depth};

//! What a marched volume needs to be drawn at a lower resolution than the picture.
//! `lunco:surface:volumeResolution` on the geometry chooses the resolution, and at full
//! resolution each function gives back what it got. `volume_stage.wesl` takes the pixel and the
//! depth from here; a shader that marches takes the start of its steps.
//!
//! `position` is always the fragment's own `@builtin(position)`. In the small image it
//! counts texels, so it must not reach Bevy's view functions directly.

/// The fragment's place in the picture, for `frag_coord_to_ndc` and other view functions.
@if((!VOLUME_BLOCK))
fn volume_frag_coord(position: vec4<f32>) -> vec4<f32> { return position; }
@if((VOLUME_BLOCK))
fn volume_frag_coord(position: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(view.viewport.xy + position.xy*view.viewport.zw/volume_reduced_size(), position.zw);
}

/// Texels of the small image across and down, as the renderer allocates it.
@if((VOLUME_BLOCK))
fn volume_reduced_size() -> vec2<f32> {
    return ceil(view.viewport.zw/f32(constants::VOLUME_BLOCK));
}

/// Depth of the opaque scene at the fragment; zero is clear sky. WebGL cannot load it:
/// there every volume has a clear sky behind it, and the depth test hides a covered one.
@if((DEPTH_PREPASS && WEBGL2))
fn volume_scene_depth(position: vec4<f32>, sample_index: u32) -> f32 { return 0.0; }
@if((DEPTH_PREPASS && !VOLUME_BLOCK && !WEBGL2))
fn volume_scene_depth(position: vec4<f32>, sample_index: u32) -> f32 {
    return prepass_depth(position, sample_index);
}
@if((DEPTH_PREPASS && VOLUME_BLOCK && !WEBGL2))
fn volume_scene_depth(position: vec4<f32>, sample_index: u32) -> f32 {
    let texel = floor(position.xy); let block = f32(constants::VOLUME_BLOCK);
    let size = view.viewport.zw; let reduced = volume_reduced_size();
    var corners: array<f32, 4>;
    for (var corner = 0u; corner < 4u; corner += 1u) {
        let pixel = view.viewport.xy + volume_block_corner(texel, corner, size, reduced, block);
        corners[corner] = prepass_depth(vec4<f32>(pixel, 0.0, 1.0), 0u);
    }
    return volume_block_depth(texel, vec4<f32>(corners[0], corners[1], corners[2], corners[3]));
}

/// Where in a step the march starts, 0 to 1. `full` is the shader's own choice at full
/// resolution. In the small image the starts of any 3 by 3 texels are spread evenly over the
/// step, and the composite blends 3 by 3 texels. The pattern moves with `moment`, seconds
/// or another measure that a model gives, and never with the computer's clock: a pause holds
/// it, and a recording repeats it. `pixel` is `VolumeRay::pixel`.
@if((!VOLUME_BLOCK))
fn volume_march_start(pixel: vec2<f32>, full: f32, moment: f32) -> f32 { return full; }
@if((VOLUME_BLOCK))
fn volume_march_start(pixel: vec2<f32>, full: f32, moment: f32) -> f32 {
    let turn = floor(abs(moment)*60.0) % 64.0;
    let p = floor(pixel) + 5.588238*turn;
    return fract(52.9829189*fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}
