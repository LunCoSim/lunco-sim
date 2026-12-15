import bevy_pbr::render::utils::coords_to_viewport_uv;
import bevy_render::view::View;

@group(0) @binding(0) var<uniform> view: View;

fn background_ray(position: vec2<f32>) -> vec3<f32> {
    // Reconstruct the ray from a finite near-plane point, matching Bevy's
    // built-in skybox path. Using the view inverse keeps this correct for
    // perspective, orthographic, and custom camera projections without a
    // sphere or far-plane assumption, and transforming a direction avoids
    // precision loss at large world translations.
    // FullscreenVertexOutput.uv is intentionally in [0, 2], not [0, 1]. Use
    // the fragment position and the authoritative viewport so sub-viewports
    // and resolution overrides reconstruct the same ray as Bevy's skybox.
    let viewport_uv = coords_to_viewport_uv(position, view.viewport);
    let view_position_homogeneous = view.view_from_clip * vec4(
        viewport_uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0),
        1.0,
        1.0,
    );
    let view_ray_direction =
        view_position_homogeneous.xyz / view_position_homogeneous.w;
    return normalize((view.world_from_view * vec4(view_ray_direction, 0.0)).xyz);
}

// Keep the analytic solar disc independent of the stellar raster and its filtering.
fn solar_disc(d: vec3<f32>, px: f32, sun_dir: vec3<f32>, radius: f32) -> vec3<f32> {
    if (radius > 0.0) {
        let world_ray = d;
        let sun_ray = normalize(sun_dir);
        // Cross magnitude retains small angular separation at the disc edge.
        let sun_angle = atan2(length(cross(world_ray, sun_ray)), dot(world_ray, sun_ray));
        let sun_radius = atan(radius);
        let edge = max(px * 0.5, 1.0e-6);
        let sun_disc = 1.0 - smoothstep(
            max(sun_radius - edge, 0.0),
            sun_radius + edge,
            sun_angle,
        );
        return vec3(14.0, 12.5, 10.0) * sun_disc;
    }
    return vec3(0.0);
}
