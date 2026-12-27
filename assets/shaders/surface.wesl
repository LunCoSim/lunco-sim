//! What an opaque surface shader tells both renderers about its surface.
//!
//! A shader with `//!@capability lunco.surface.v1` on `outputs:surface` declares, beside its
//! `struct Material`:
//!
//!     fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample
//!
//! Its fragment stage calls the same function and lights the result:
//!
//!     return lit_surface(in, is_front, surface_at(surface_point(in), mat));
//!
//! with `surface_point` and `lit_surface` of `pbr_lit.wesl`. The path tracer calls `surface_at`
//! where a ray meets the geometry. The function reads nothing but its arguments: no texture and no
//! buffer. A ray has no neighbouring pixels, so there is no `dpdx`, `dpdy` or `fwidth`; a pattern
//! that must be averaged over a pixel reads the footprints. There is no clock: what changes with
//! time is an input of the material. Every loop has a constant limit.

struct SurfacePoint {
    /// Metres along the render axes. Their origin moves with the camera, so a pattern that stays on
    /// the object reads `position`.
    world_position: vec3<f32>,
    /// In the axes and units of the geometry, without its scale.
    position: vec3<f32>,
    /// The axes of the geometry in the world, one in each column, of length 1.
    rotation: mat3x3<f32>,
    /// Metres per unit of `position`, along each axis of the geometry.
    scale: vec3<f32>,
    /// The normal of the geometry in the world, on its front, of length 1.
    normal: vec3<f32>,
    /// Zero for a geometry without texture coordinates.
    uv: vec2<f32>,
    /// The width of a pixel on the surface, in metres. Zero for a ray: many of them average the
    /// pattern.
    footprint_m: f32,
    /// The same in texture coordinates.
    uv_footprint: vec2<f32>,
}

struct SurfaceSample {
    /// There is a hole here, and the rest does not count.
    cut: bool,
    /// Linear, zero or more.
    base_color: vec3<f32>,
    /// Perceptual, 0 to 1.
    roughness: f32,
    /// 0 to 1.
    metallic: f32,
    /// As for a standard material: 0.5 is 4 % of the light straight on.
    reflectance: f32,
    /// In the world and on the front, like `SurfacePoint::normal`. Any length but zero.
    normal: vec3<f32>,
    /// cd/m2, zero or more.
    emission: vec3<f32>,
}
