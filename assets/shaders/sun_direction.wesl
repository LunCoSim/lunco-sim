import bevy_pbr::render::mesh_view_bindings::lights;
import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;
import bevy_pbr::render::shadows::fetch_directional_shadow;
import bevy_pbr::render::view_transformations::position_world_to_view;
import super::site_frame::rotate_by_quaternion;

// The scene's Sun for shaders that light a volume, via WESL import. The engine
// names the Sun among the directional lights, so a fill light is never taken for it.

struct SceneSun {
    /// Unit vector to the Sun in render axes; zero in a scene without a Sun.
    direction: vec3<f32>,
    /// Light on a surface that faces the Sun, in lux, by colour.
    illuminance: vec3<f32>,
    /// Its place in the view's directional lights.
    light: u32,
}

/// The Sun's place in the view's directional lights. Ask only in a view that has a
/// Sun: `lights.material_response_light_mask` is then not zero. WebGL has no
/// `firstTrailingBit`, so the lights are looked through.
fn scene_sun_light() -> u32 {
    var light = 0u;
    while light + 1u < lights.n_directional_lights
        && (lights.material_response_light_mask & (1u << light)) == 0u {
        light += 1u;
    }
    return light;
}

fn scene_sun() -> SceneSun {
    if lights.material_response_light_mask == 0u {
        return SceneSun(vec3<f32>(0.0), vec3<f32>(0.0), 0u);
    }
    let light = scene_sun_light();
    return SceneSun(normalize(lights.directional_lights[light].direction_to_light),
        lights.directional_lights[light].color.rgb, light);
}

/// Unit vector to the Sun in an object's own axes. `local_from_world` is the
/// inverse of the object's placement. Render axes say nothing about which way is
/// up at a site on a turning planet, so a volume compares the Sun with its own axes.
fn sun_in_object(sun: SceneSun, local_from_world: mat4x4<f32>) -> vec3<f32> {
    let local = (local_from_world*vec4<f32>(sun.direction, 0.0)).xyz;
    return local/max(length(local), 1.0e-9);
}

/// Unit vector to the Sun in the site's axes, X east, Y up, Z south, so `y` is the sine of
/// its elevation. `site_frame_rotation` is the engine input of that name; see
/// `site_frame.wesl`.
fn sun_in_site(sun: SceneSun, site_frame_rotation: vec4<f32>) -> vec3<f32> {
    return rotate_by_quaternion(sun.direction, site_frame_rotation);
}

/// Share of the sunlight that opaque objects let through to a point in render axes.
fn sun_past_objects(sun: SceneSun, world: vec3<f32>, frag_coord: vec2<f32>) -> f32 {
    if lights.material_response_light_mask == 0u
        || (lights.directional_lights[sun.light].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u {
        return 1.0;
    }
    return fetch_directional_shadow(sun.light, vec4<f32>(world, 1.0), sun.direction,
        position_world_to_view(world).z, frag_coord);
}
