import bevy_pbr::render::forward_io::VertexOutput;

// A vector is not a number.
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let level: f32 = in.world_normal;
    return vec4(level);
}
