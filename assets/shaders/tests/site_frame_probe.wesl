import bevy_pbr::render::{mesh_functions, forward_io::VertexOutput};
import super::super::site_frame::{site_up_in_object, height_above_datum};
import super::super::sun_direction::{scene_sun, sun_in_object, sun_in_site};

// White where the helper named by `kind` gives the value the scene authors, black where
// it does not: 0 the site's up in the object's axes, 1 the Sun in the object's axes,
// 2 the Sun in the site's axes, 3 the height of the object's origin, 4 the render
// world's Y in the object's axes, which is the site's up in a plain scene only.
//!@default kind 0.0
//!@default expected 0.0,0.0,0.0
//!@default expected_m 0.0
//!@engine  site_frame_origin
//!@default site_frame_origin 0,0,0
//!@engine  site_frame_rotation
//!@default site_frame_rotation 0,0,0,1
//!@engine  site_datum_m
//!@default site_datum_m 0,0
struct Material {
    kind: f32,
    expected_m: f32,
    site_datum_m: vec2<f32>,
    expected: vec3<f32>,
    site_frame_origin: vec3<f32>,
    site_frame_rotation: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let inverse = mesh_functions::get_local_from_world(input.instance_index);
    let sun = scene_sun();
    var error = 1.0e9;
    var allowed = 0.005;
    if mat.kind < 0.5 {
        error = distance(site_up_in_object(mat.site_frame_rotation, inverse), mat.expected);
    } else if mat.kind < 1.5 {
        error = distance(sun_in_object(sun, inverse), mat.expected);
        allowed = 0.03;
    } else if mat.kind < 2.5 {
        error = distance(sun_in_site(sun, mat.site_frame_rotation), mat.expected);
        allowed = 0.03;
    } else if mat.kind < 3.5 {
        let centre = mesh_functions::get_world_from_local(input.instance_index)[3].xyz;
        error = abs(height_above_datum(centre, mat.site_frame_origin,
            mat.site_frame_rotation, mat.site_datum_m) - mat.expected_m);
        allowed = 0.05;
    } else {
        error = distance(normalize((inverse*vec4<f32>(0.0, 1.0, 0.0, 0.0)).xyz), mat.expected);
    }
    return vec4<f32>(select(vec3<f32>(0.0), vec3<f32>(4.0), error < allowed), 1.0);
}
