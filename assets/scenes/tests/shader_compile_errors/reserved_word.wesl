import bevy_pbr::render::forward_io::VertexOutput;

// `patch` is a word that WGSL reserves.
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let patch = 1.0;
    return vec4(patch);
}
