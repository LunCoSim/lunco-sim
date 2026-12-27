//! TEST-ONLY. On `outputs:volume` it is refused: the renderer finds no `light_along` to call.
struct Material { level: f32 }
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;
fn glow() -> f32 { return mat.level; }
