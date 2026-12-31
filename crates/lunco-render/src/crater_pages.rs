//! Textures that keep the small craters of the ground around a camera.
//!
//! The terrain shader can work the craters out for every pixel. A page keeps the
//! result, so a pixel reads it. Each layer of the texture is a square of ground
//! centred on the camera, with texels twice as large as the layer before. Texel
//! addresses repeat over the ground, so a moving camera adds blocks at the edge
//! and keeps the rest. The terrain owns the texture of each of its views and says
//! here where the camera is; the renderer fills it.

use bevy::image::Image;
use bevy::math::DVec2;
use bevy::prelude::{Handle, Resource};

/// Layers of a page.
pub const CRATER_PAGE_LEVELS: u32 = 8;
/// Size of a texel on the ground in the first layer (m), as in `crater_page.wesl`.
pub const CRATER_PAGE_TEXEL_M: f64 = 0.02;
/// Layers finer than its size that a pixel reads, as in `crater_page.wesl`.
pub const CRATER_PAGE_SHARPER: f64 = 0.5;
/// Blocks along a side, as in `crater_page.wesl`.
pub const CRATER_PAGE_BLOCKS: i32 = 16;

/// A page that a camera needs, in the axes of its terrain.
#[derive(Clone, Debug)]
pub struct CraterPageView {
    pub image: Handle<Image>,
    pub eye: DVec2,
    /// Size on the ground of the camera's smallest pixel (m).
    pub pixel_m: f64,
}

/// The pages of this frame's views.
#[derive(Resource, Clone, Default, Debug)]
pub struct CraterPageViews(pub Vec<CraterPageView>);
