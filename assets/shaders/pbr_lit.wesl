import super::surface::{SurfacePoint, SurfaceSample};
import super::terrain_surface::terrain_set_sun_response;
import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_functions,
    pbr_types,
    pbr_functions,
    mesh_bindings::mesh,
    mesh_view_bindings::view,
};

// Shared **PBR-lit mode** for the dynamic `ShaderMaterial`.
//
// A plain `ShaderMaterial` is unlit by default — its `.wesl` returns a flat
// colour. Importing this module lets a *self-describing* shader get bevy's full
// PBR lighting (directional/point lights, shadows, ambient, fog, tonemapping)
// in one call, while staying dynamic (params reflected from its own `Material`
// struct — no per-shader Rust). It is the reusable version of the PbrInput
// boilerplate the terrain/prop shaders used to hand-copy.
//
//   import lunco::shaders::pbr_lit::lit;
//   @fragment
//   fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
//       // ... compute albedo/roughness procedurally from `mat` ...
//       return lit(in, is_front, albedo, roughness, metallic, emissive);
//   }
//
// For shaders that perturb the normal (bump/detail mapping) pass it explicitly
// with `lit_n`. For shaders that need to modify the colour *between* lighting
// and post-processing (e.g. the terrain ray-marched shadow), keep doing that
// inline — this module is the common all-in-one path.
//
// A shader that the path tracer draws too gives its surface as a function
// (`surface.wesl`) and lights it with `surface_point` and `lit_surface`.




// Full PBR lighting using the mesh's geometric normal. `base_color`/`emissive`
// are linear RGB; `perceptual_roughness`/`metallic` are 0..1.
fn lit(
    in: VertexOutput,
    is_front: bool,
    base_color: vec3<f32>,
    perceptual_roughness: f32,
    metallic: f32,
    emissive: vec3<f32>,
) -> vec4<f32> {
    return lit_n(in, is_front, normalize(in.world_normal), base_color, perceptual_roughness, metallic, emissive);
}

// As `lit`, but with a caller-supplied shading normal `n` (world space,
// normalized) — e.g. after procedural bump mapping. The geometric normal is
// still used for the front-facing flip and shadow-receiver flags. Indirect
// diffuse occlusion is explicit so a material can use baked AO without
// incorrectly multiplying it into base colour or direct sunlight.
fn lit_n(
    in: VertexOutput,
    is_front: bool,
    n: vec3<f32>,
    base_color: vec3<f32>,
    perceptual_roughness: f32,
    metallic: f32,
    emissive: vec3<f32>,
) -> vec4<f32> {
    return lit_n_occluded(
        in, is_front, n, base_color, perceptual_roughness, metallic, emissive,
        vec3(1.0),
    );
}

/// `lit_n` with a caller-supplied Bevy diffuse-occlusion factor. This remains a
/// small extension of the shared PBR owner rather than a terrain-specific
/// lighting implementation.
fn lit_n_occluded(
    in: VertexOutput,
    is_front: bool,
    n: vec3<f32>,
    base_color: vec3<f32>,
    perceptual_roughness: f32,
    metallic: f32,
    emissive: vec3<f32>,
    diffuse_occlusion: vec3<f32>,
) -> vec4<f32> {
    return lit_n_occluded_sun_response(in, is_front, n, base_color,
        perceptual_roughness, metallic, emissive, diffuse_occlusion,
        vec3(0.0), 1.0, 0.5);
}

// Shared direct-sun response; indirect light remains under Bevy's PBR owner.
fn lit_n_occluded_sun_response(
    in: VertexOutput, is_front: bool, n: vec3<f32>, base_color: vec3<f32>,
    perceptual_roughness: f32, metallic: f32, emissive: vec3<f32>,
    diffuse_occlusion: vec3<f32>, sun_dir_world: vec3<f32>, sun_factor: f32,
    reflectance: f32,
) -> vec4<f32> {
    var pbr_input = pbr_types::pbr_input_new();
    pbr_input.flags = mesh[in.instance_index].flags; // keep SHADOW_RECEIVER etc.
    pbr_input.frag_coord = in.position;
    pbr_input.world_position = in.world_position;
    pbr_input.world_normal = pbr_functions::prepare_world_normal(
        normalize(in.world_normal), false, is_front);
    pbr_input.is_orthographic = view.clip_from_view[3].w == 1.0;
    // Custom shading normals must follow the rendered face as well. This is
    // essential for the double-sided seam walls on streamed terrain: their
    // geometric normal is intentionally authored once, while the fragment may
    // arrive through either winding. Without this flip the reverse face is lit
    // with an inward normal and becomes a black strip.
    pbr_input.N = select(-n, n, is_front);
    pbr_input.V = pbr_functions::calculate_view(in.world_position, pbr_input.is_orthographic);
    pbr_input.material.base_color = vec4(base_color, 1.0);
    pbr_input.material.perceptual_roughness = perceptual_roughness;
    pbr_input.material.metallic = metallic;
    pbr_input.material.emissive = vec4(emissive, 1.0);
    pbr_input.material.reflectance = vec3(reflectance);
    pbr_input.diffuse_occlusion = diffuse_occlusion;
    terrain_set_sun_response(&pbr_input, sun_dir_world, sun_factor, 1.0, 0.0);
    let color = pbr_functions::apply_pbr_lighting(pbr_input);
    return pbr_functions::main_pass_post_lighting_processing(pbr_input, color);
}

/// Where this fragment is on its geometry. It takes screen-space derivatives,
/// so it is called outside every branch.
fn surface_point(in: VertexOutput) -> SurfacePoint {
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    let axes = mat3x3(world_from_local[0].xyz, world_from_local[1].xyz, world_from_local[2].xyz);
    let scale = vec3(length(axes[0]), length(axes[1]), length(axes[2]));
    let position = mesh_functions::get_local_from_world(in.instance_index) * in.world_position;
    let world = in.world_position.xyz;
    var uv = vec2<f32>(0.0);
    @if(VERTEX_UVS_A) uv = in.uv;
    return SurfacePoint(
        world,
        position.xyz,
        mat3x3(axes[0] / scale.x, axes[1] / scale.y, axes[2] / scale.z),
        scale,
        normalize(in.world_normal),
        uv,
        max(length(dpdx(world)), length(dpdy(world))),
        fwidth(uv),
    );
}

/// Full PBR lighting of a surface that is given as a function.
fn lit_surface(in: VertexOutput, is_front: bool, surface: SurfaceSample) -> vec4<f32> {
    if surface.cut { discard; }
    return lit_n_occluded_sun_response(in, is_front, normalize(surface.normal), surface.base_color,
        surface.roughness, surface.metallic, surface.emission, vec3(1.0),
        vec3(0.0), 1.0, surface.reflectance);
}
