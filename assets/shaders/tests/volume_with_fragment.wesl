//! TEST-ONLY. Draws a surface; on `outputs:volume` it is refused for its own `@fragment`.
struct Material { level: f32 }
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;
@fragment
fn fragment() -> @location(0) vec4<f32> { return vec4<f32>(mat.level); }
