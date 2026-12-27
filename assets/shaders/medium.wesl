//! What a volume shader tells the path tracer about its medium.
//!
//! A shader with `//!@capability lunco.medium.v1` on `outputs:volume` declares, beside its
//! `struct Material`:
//!
//!     fn medium_at(position: vec3<f32>, m: Material) -> MediumSample
//!     fn medium_majorant(m: Material) -> f32
//!
//! `position` is in metres of the geometry's local space, from its centre; the scale of the
//! geometry is not in it. `medium_majorant` is a limit that the extinction does not exceed anywhere
//! in the geometry; the closer it is, the faster the picture. Both read nothing but their
//! arguments, and every loop in them has a constant limit.

/// The lengths in the units are metres of the world.
struct MediumSample {
    /// Light lost to scattering and absorption, per metre. Zero or more.
    extinction: f32,
    /// Henyey-Greenstein, -0.95 to 0.95.
    asymmetry: f32,
    /// Share of the lost light that is scattered, 0 to 1.
    albedo: vec3<f32>,
    /// cd/m2 per metre. Zero or more.
    emission: vec3<f32>,
}
