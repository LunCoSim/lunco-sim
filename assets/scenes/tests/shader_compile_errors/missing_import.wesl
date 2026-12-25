import bevy_pbr::render::forward_io::VertexOutput;
import super::nowhere::level;

// There is no module `nowhere`.
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4(level(in.world_normal));
}
