//! Which pixel of the picture gives a texel of the small volume image its depth.
//! The volume that fills the texel and the composite that reads it must agree, so
//! both take the rule from here.
//!
//! A texel stands for a block of pixels. Over the outline of a solid part the block
//! holds two depths, and one texel can be right for only one of them. Neighbouring
//! texels take the nearest and the farthest in turn, like the squares of a chessboard,
//! so that each side of the outline finds texels of its own depth close by.

/// A corner pixel of the texel's block, counted from the viewport's corner. `size` is the
/// viewport in pixels, `reduced` the small image in texels, `corner` goes from 0 to 3.
fn volume_block_corner(texel: vec2<f32>, corner: u32, size: vec2<f32>, reduced: vec2<f32>,
    block: f32) -> vec2<f32> {
    let side = vec2<f32>(f32(corner & 1u), f32(corner >> 1u));
    return min(floor(texel*size/reduced) + side*(block - 1.0), size - 1.0);
}

/// The depth that counts, of the four corners of the texel's block. Reverse Z: the nearest
/// is the greatest.
fn volume_block_depth(texel: vec2<f32>, corners: vec4<f32>) -> f32 {
    let nearest = max(max(corners.x, corners.y), max(corners.z, corners.w));
    let farthest = min(min(corners.x, corners.y), min(corners.z, corners.w));
    return select(farthest, nearest, ((i32(texel.x) + i32(texel.y)) & 1) == 0);
}
