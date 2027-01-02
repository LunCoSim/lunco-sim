//! What a ground tile records for `ground_pass.wesl` in the deferred prepass.
import bevy_pbr::prepass::{bindings as prepass_bindings, io::{FragmentOutput, VertexOutput}};
import bevy_pbr::render::mesh_view_bindings::view;
import bevy_pbr::render::mesh_functions;
import bevy_render::utils::{octahedral_decode, octahedral_encode};

/// 15 bits for each coordinate. The two bits above them are left for `number`.
fn pack_direction(direction: vec3<f32>, number: u32) -> u32 {
    let place = vec2<u32>(round(saturate(octahedral_encode(normalize(direction))) * 32767.0));
    return place.x | (place.y << 15u) | (number << 30u);
}

fn unpack_direction(packed: u32) -> vec3<f32> {
    return octahedral_decode(vec2<f32>(vec2<u32>(packed, packed >> 15u) & vec2<u32>(32767u)) / 32767.0);
}

/// The number of the ground that a record belongs to. 0: no ground.
fn record_ground(record: vec4<u32>) -> u32 { return (record.z >> 30u) | ((record.w >> 30u) << 2u); }

/// The place on the DEM, the shading normal and the normal of the triangle, with the number of the ground.
@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    var out: FragmentOutput;
    let plane = cross(dpdy(in.world_position.xyz), dpdx(in.world_position.xyz));
    let seen = select(in.world_normal, plane, dot(plane, plane) > 0.0);
    let ground = mesh_functions::get_tag(in.instance_index);
    @if(DEFERRED_PREPASS) out.deferred = vec4<u32>(bitcast<vec2<u32>>(in.uv),
        pack_direction(in.world_normal, ground & 3u), pack_direction(seen, ground >> 2u));
    @if(DEFERRED_PREPASS) out.deferred_lighting_pass_id = 0u;
    @if(NORMAL_PREPASS) out.normal = vec4(in.world_normal * 0.5 + vec3(0.5), 1.0);
    @if(MOTION_VECTOR_PREPASS) {
        let now = view.unjittered_clip_from_world * in.world_position;
        let before = prepass_bindings::previous_view_uniforms.unjittered_clip_from_world * in.previous_world_position;
        out.motion_vector = (now.xy / now.w - before.xy / before.w) * vec2(0.5, -0.5);
    }
    return out;
}
