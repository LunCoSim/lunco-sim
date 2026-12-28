import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import super::volume_resolution::volume_frag_coord;
@if(DEPTH_PREPASS || WEBGL2)
import super::volume_resolution::volume_scene_depth;
@if(DEPTH_PREPASS && MULTISAMPLED)
import bevy_pbr::render::mesh_view_bindings::depth_prepass_texture;

//! What a volume shader gets from the engine and what it gives back.
//!
//! A shader on `outputs:volume` declares, beside its `struct Material` and its `mat`:
//!
//!     fn light_along(ray: VolumeRay) -> VolumeLight
//!
//! and no `@fragment`. The function marches the shader's own medium along the ray and returns
//! physical light. The engine makes the ray, stops it at solid parts, applies the exposure and
//! the air between the camera and the volume, and draws the result (`volume_stage.wesl`). It
//! draws the geometry's far side, so the function runs once for each pixel, also with the
//! camera inside the geometry.

/// The line of sight through one pixel. The point at `t` metres of the world is
/// `start + t*direction` in the geometry's local axes and `world_start + t*world_direction` in
/// render axes. `direction` has the length one where the geometry has no scale.
struct VolumeRay {
    /// On the camera's near plane.
    start: vec3<f32>,
    direction: vec3<f32>,
    world_start: vec3<f32>,
    /// A unit vector.
    world_direction: vec3<f32>,
    /// Metres to the opaque surface behind the pixel; 1e30 where there is none.
    solid_m: f32,
    local_from_world: mat4x4<f32>,
    /// The pixel's middle in the image that the volume is drawn into, for noise.
    pixel: vec2<f32>,
    /// One bit for each sample of the pixel that the geometry covers.
    coverage: u32,
}

/// What the volume adds to the picture along a ray.
struct VolumeLight {
    /// Light that leaves the volume towards the camera, in cd/m2.
    luminance: vec3<f32>,
    /// Share of the light from behind that the volume stops, 0 to 1.
    cover: f32,
    /// Metres along the ray to the place that stands for the volume in the air before it.
    distance_m: f32,
}

/// The ray meets nothing of the volume.
fn no_light() -> VolumeLight { return VolumeLight(vec3<f32>(0.0), 0.0, 0.0); }

/// `solid_m` for each sample of the pixel that the geometry covers. A thin, bright volume
/// that ends at a solid edge takes the mean over them, or the edge shows steps.
struct SolidSamples {
    count: u32,
    farthest_m: f32,
    /// The first `count` hold values.
    distance_m: array<f32, 8>,
}

@if(!DEPTH_PREPASS && !WEBGL2)
fn solid_samples(ray: VolumeRay) -> SolidSamples { return SolidSamples(0u, 0.0, array<f32, 8>()); }
@if(DEPTH_PREPASS || WEBGL2)
fn solid_samples(ray: VolumeRay) -> SolidSamples {
    @if(MULTISAMPLED) let samples = min(textureNumSamples(depth_prepass_texture), 8u);
    @if(!MULTISAMPLED) let samples = 1u;
    let position = vec4<f32>(ray.pixel, 0.0, 1.0);
    let ndc = frag_coord_to_ndc(volume_frag_coord(position)).xy;
    var solids: SolidSamples;
    for (var sample = 0u; sample < samples; sample += 1u) {
        if (ray.coverage & (1u << sample)) == 0u { continue; }
        let at = solid_distance(ndc, volume_scene_depth(position, sample), ray.world_start, ray.world_direction);
        solids.distance_m[solids.count] = at;
        solids.count += 1u;
        solids.farthest_m = max(solids.farthest_m, at);
    }
    return solids;
}

/// Metres along a ray to the opaque surface at a depth. Reverse Z: zero is clear sky.
fn solid_distance(ndc: vec2<f32>, depth: f32, world_start: vec3<f32>, world_direction: vec3<f32>) -> f32 {
    if depth <= 0.0 { return 1.0e30; }
    return dot(position_ndc_to_world(vec3<f32>(ndc, depth)) - world_start, world_direction);
}
