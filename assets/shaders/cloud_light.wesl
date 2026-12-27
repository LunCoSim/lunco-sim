//! How the rasterizer lights a medium that it marches, via WESL import. The path tracer does
//! not use this: it follows the light through every scattering.

const PI = 3.14159265359;

/// Light scattered more than once, as a multiple of the light that even scattering sends
/// each way once. The march finds the light scattered once; in a dense white cloud most of
/// the light has scattered often. It has lost its direction by then, so it is added evenly.
/// 0 is single scattering alone. At 3, a cloud that scatters evenly is as bright as a white
/// surface that faces the light.
///
/// The deeper a cloud is, the more of its light scatters again, so thin fog and dense smoke
/// have a value each. With this one `raster_mist` shows its fog as bright as the path tracer
/// does in `path_traced_mist`: a reflectance of 0.0132 against 0.0126.
const MULTIPLE_SCATTERING_FOG = 0.04;
/// The same for dense smoke, with `raster_smoke` and `path_traced_smoke`: 0.213 against 0.205.
const MULTIPLE_SCATTERING_SMOKE = 1.0;

/// Henyey-Greenstein, per steradian. `cosine` is between the directions of travel, and `g`
/// is -0.95 to 0.95.
fn phase_function(g: f32, cosine: f32) -> f32 {
    let s = 1.0 + g*g - 2.0*g*cosine;
    return (1.0 - g*g)/(4.0*PI*s*sqrt(s));
}

/// The phase function of light that comes from everywhere, or is scattered evenly.
fn even_phase() -> f32 { return 1.0/(4.0*PI); }

/// Light that a cloud sends to the eye for each unit of light it stops, in cd/m2:
/// `albedo * illuminance * phase`, times the factor for the light scattered again, which is
/// `1 + multiple_scattering * even_phase / phase` where nothing is absorbed.
///
/// A cloud that absorbs takes its share at every scattering, so the light scattered again is
/// less and has more colour. Its orders form a geometric series, in which light that is
/// scattered onward counts as not scattered: `kept` is the albedo in that sense.
fn scattered_light(albedo: vec3<f32>, g: f32, illuminance: vec3<f32>, phase: f32, multiple_scattering: f32) -> vec3<f32> {
    let kept = albedo*(1.0 - g)/(vec3<f32>(1.0) - albedo*g);
    let again = multiple_scattering*kept/(vec3<f32>(1.0) + multiple_scattering*(vec3<f32>(1.0) - kept));
    return albedo*illuminance*(vec3<f32>(phase) + again*even_phase());
}
