//! The scene's site for shaders, via WESL import. The site's axes are X east, Y up and
//! Z south. In a scene without a site they are the scene's own axes, Y up.
//!
//! A shader declares the engine inputs it needs in its `Material` struct and passes them:
//!   `site_frame_rotation`  vec4, the rotation from render axes to the site's axes
//!   `site_frame_origin`    vec3, the site's origin in render axes, metres
//!   `site_datum_m`         vec2, that origin's distance from the body's centre and its
//!                          height above the body's mean sphere; zero without a site
//! They are the same for every object, so objects that share a material keep sharing it.
//! What differs by object comes from the object's own placement.

/// `v` turned by the unit quaternion `q`.
fn rotate_by_quaternion(v: vec3<f32>, q: vec4<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

/// The site's up as a unit vector in an object's own axes. `local_from_world` is the
/// inverse of the object's placement.
fn site_up_in_object(site_frame_rotation: vec4<f32>, local_from_world: mat4x4<f32>) -> vec3<f32> {
    let back = vec4<f32>(-site_frame_rotation.xyz, site_frame_rotation.w);
    let up = rotate_by_quaternion(vec3<f32>(0.0, 1.0, 0.0), back);
    return normalize((local_from_world*vec4<f32>(up, 0.0)).xyz);
}

/// Height in metres of a point in render axes: above the body's mean sphere at a site,
/// above the scene's origin without one. Terrain is not part of it. The curvature is a
/// small term added to the height at the site, because the difference of two distances
/// from the body's centre would be good to half a metre only.
fn height_above_datum(world: vec3<f32>, site_frame_origin: vec3<f32>,
    site_frame_rotation: vec4<f32>, site_datum_m: vec2<f32>) -> f32 {
    let at = rotate_by_quaternion(world - site_frame_origin, site_frame_rotation);
    if site_datum_m.x <= 0.0 { return at.y; }
    let across = dot(at.xz, at.xz);
    let from_centre = length(vec2<f32>(site_datum_m.x + at.y, sqrt(across)));
    return site_datum_m.y
        + (at.y*(2.0*site_datum_m.x + at.y) + across)/(from_centre + site_datum_m.x);
}
