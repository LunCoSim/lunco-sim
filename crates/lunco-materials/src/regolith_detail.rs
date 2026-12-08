//! The engine's synthesized regolith detail, as shared material intent.
//!
//! `lunco-terrain-surface` bakes the rasters (statistics in
//! `lunco_terrain_core::regolith_detail`) and inserts this resource when they
//! are uploaded. The material binder in `lunco-render-bevy` fills the
//! repeatable detail roles of every shader that declares `regolith_detail_on`
//! and binds no authored detail scan. Neither side depends on the other.

use bevy::prelude::*;

/// Uploaded regolith detail rasters and the facts a shader needs to use them.
#[derive(Resource, Clone, PartialEq, Debug)]
pub struct RegolithDetail {
    /// sRGB grey reflectance, bound to the `DetailAlbedo` role.
    pub albedo: Handle<Image>,
    /// Tangent-space normal, bound to the `DetailNormal` role.
    pub normal: Handle<Image>,
    /// R = roughness, G = ambient occlusion, bound to the `DetailSurface` role.
    pub surface: Handle<Image>,
    /// Mean linear luminance of `albedo`. Shaders scale tone relative to it so
    /// the material's broad reflectance is preserved.
    pub albedo_mean_linear: f32,
    /// Physical width of one repeat in metres.
    pub tile_size_m: f32,
}
