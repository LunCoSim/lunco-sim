import bevy_pbr::render::forward_io::VertexOutput;
@if(DEPTH_PREPASS)
import bevy_pbr::prepass::utils::prepass_depth;

//! TEST-ONLY. A volume written as a surface: on `outputs:surface` it is refused, because it reads
//! the scene's depth.
@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    @if(!DEPTH_PREPASS) return vec4<f32>(0.0);
    @if(DEPTH_PREPASS) return vec4<f32>(prepass_depth(input.position, 0u));
}
