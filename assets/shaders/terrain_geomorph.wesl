import bevy_pbr::render::{
    mesh_functions,
    view_transformations::position_world_to_clip,
    mesh_view_bindings::view,
};
import super::terrain_surface::terrain_morph_weight;
@if((PREPASS_PIPELINE))
import bevy_pbr::prepass::io::VertexOutput;
@if((!(PREPASS_PIPELINE)))
import bevy_pbr::render::forward_io::VertexOutput;
@if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS))
import bevy_pbr::prepass::bindings::previous_view_uniforms;

//!@capability lunco.vertex.lod-morph.v1
//! CDLOD geomorph vertex stage for the canonical terrain material.
//!
//! The capability promises the renderer that the place of a vertex depends on
//! nothing but the mesh, the transform, `stitch_edges`, `morph_floor` and the
//! distance to the camera between `morph_start` and `morph_end`. Shadow maps with
//! ground in them are kept on that ground.
//!
//! The fragment/material contract is authored by the USD Shader prim through
//! `info:wesl:sourceAsset` and is normally `terrain_layered.wesl`. This file is
//! only the optional `info:wesl:vertexAsset` stage for streamed CDLOD tiles.
//! Keeping geometry selection here and appearance selection in USD means the
//! static and streamed representations cannot silently acquire different
//! shading laws.
//!
//! Each LOD-tile vertex carries two positions: its own LOD `POSITION` and the
//! `MORPH_TARGET` (the vertex snapped to the parent's coarser even lattice, baked
//! by `bake_tile_mesh`). The vertex shader lerps `POSITION → MORPH_TARGET` by
//! camera distance over the node's CDLOD morph band, so a tile collapses smoothly
//! onto its parent. No texture fetch, no compute → wasm-safe.
//!
//! `ShaderMaterial::specialize` swaps this stage in when the USD projection
//! supplies `vertex_shader` and binds `ATTRIBUTE_MORPH_TARGET` at `@location(8)`,
//! `ATTRIBUTE_MORPH_NORMAL` at `@location(9)`, and `ATTRIBUTE_MORPH_EDGE` at
//! `@location(10)`. Params are reflected from the canonical fragment's
//! `struct Material`; this file repeats that layout only because the vertex
//! stage reads the morph fields from the same uniform block.

// Motion-vector view flags also occur on forward pipelines, whose output and
// view bindings contain no previous-position data.

// Keep this layout byte-for-byte compatible with terrain_layered.wesl. The
// fragment stage owns the reflected UI/default/engine annotations; this stage
// only needs the final morph fields, but the uniform is shared by both stages.
struct Material {
    albedo:            vec3<f32>,
    roughness:         f32,
    regolith_detail_on: f32,
    weight_albedo:     f32,
    weight_mineral:    f32,
    weight_rough:      f32,
    weight_ao:         f32,
    weight_normal:     f32,
    surge_amp:         f32,
    surge_width:       f32,
    photometry_gain:   f32,
    sun_tan_radius:    f32,
    sun_dir:           vec3<f32>,
    morph_start:       f32,
    sun_dir_world:     vec3<f32>,
    morph_end:         f32,
    hf_size:           vec2<f32>,
    hf_res:            f32,
    terrain_geometry_on: f32,
    csm_far:           f32,
    shadow_cache_on:   f32,
    horizon_march: vec4<f32>,
    map_texel_size_m:  f32,
    derived_surface_on: f32,
    derived_normal_on:  f32,
    authored_surface_on: f32,
    authored_normal_on:  f32,
    terrain_half_extent: f32,
    site_weight_albedo: f32,
    site_weight_rough: f32,
    site_weight_ao: f32,
    site_authored_surface_on: f32,
    regional_uv_scale: f32,
    regional_albedo_on: f32,
    site_blend_widths_m: vec4<f32>,
    stitch_edges:      vec4<f32>,
    site_base_color: vec4<f32>,
    site_photometry: vec4<f32>,
    detail_tile_size_m: f32,
    detail_albedo_weight: f32,
    detail_albedo_mean: f32,
    detail_normal_strength: f32,
    detail_rough_weight: f32,
    detail_ao_weight: f32,
    regolith_detail_strength: f32,
    relief_page: vec4<f32>,
    relief_phase: vec2<f32>,
    morph_floor: f32,
    fine_craters: vec4<f32>, // engine-filled by the fine_craters layer: seed, density, largest and smallest radius
    fine_craters_shape: vec4<f32>,
    fine_craters_reach: vec4<f32>,
    fine_craters_clear_a: vec4<f32>,
    fine_craters_clear_b: vec4<f32>,
    fine_craters_clear: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0)
var<uniform> mat: Material;

// Standard mesh attributes plus the morph target at location 8 (added to the
// layout by ShaderMaterial::specialize when vertex_shader is set).
struct GeoVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(8) morph_target: vec3<f32>,
    @location(9) morph_normal: vec3<f32>,
    @location(10) edge_mask: vec4<f32>,
};

// The same morph/stitch law is used by the color, depth, normal, and shadow
// passes. `eye` is the viewing camera, including in Bevy's shadow views.
fn morph_weight(vertex: GeoVertex, world_position: vec3<f32>, eye: vec3<f32>) -> f32 {
    return terrain_morph_weight(world_position, eye, mat.morph_start, mat.morph_end, mat.morph_floor,
        vertex.edge_mask, mat.stitch_edges);
}

@vertex
fn vertex(vertex: GeoVertex) -> VertexOutput {
    var out: VertexOutput;
    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    let base_world = mesh_functions::mesh_position_local_to_world(
        world_from_local, vec4(vertex.position, 1.0));
    // Shadow-view origins are light cameras. Bevy carries the viewing camera's
    // LOD origin separately so every cascade deforms the same visible surface.
    let m = morph_weight(vertex, base_world.xyz, view.lod_view_world_position);
    let local_pos = mix(vertex.position, vertex.morph_target, m);
    // Position and shading normal follow the same parent-lattice interpolation.
    let local_normal = normalize(mix(vertex.normal, vertex.morph_normal, m));

    out.world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(local_pos, 1.0),
    );
    out.position = position_world_to_clip(out.world_position.xyz);
    @if((UNCLIPPED_DEPTH_ORTHO_EMULATION)) out.unclipped_depth = out.position.z;
    @if((UNCLIPPED_DEPTH_ORTHO_EMULATION)) out.position.z = min(out.position.z, 1.0);
    @if((PREPASS_PIPELINE) && (NORMAL_PREPASS_OR_DEFERRED_PREPASS)) out.world_normal = mesh_functions::mesh_normal_local_to_world(local_normal, vertex.instance_index);
    @if((!(PREPASS_PIPELINE))) out.world_normal = mesh_functions::mesh_normal_local_to_world(local_normal, vertex.instance_index);
    // Recover the previous camera origin from its rigid view transform, then
    // evaluate the same morph band in the previous render frame.
    @if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS)) let previous_view = previous_view_uniforms.view_from_world;
    @if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS)) let previous_eye = -vec3(
        dot(previous_view[0].xyz, previous_view[3].xyz),
        dot(previous_view[1].xyz, previous_view[3].xyz),
        dot(previous_view[2].xyz, previous_view[3].xyz));
    @if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS)) let previous_transform = mesh_functions::get_previous_world_from_local(vertex.instance_index);
    @if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS)) let previous_base = mesh_functions::mesh_position_local_to_world(
        previous_transform, vec4(vertex.position, 1.0));
    @if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS)) let previous_m = morph_weight(vertex, previous_base.xyz, previous_eye);
    @if((PREPASS_PIPELINE) && (MOTION_VECTOR_PREPASS)) out.previous_world_position = mesh_functions::mesh_position_local_to_world(
        previous_transform, vec4(mix(vertex.position, vertex.morph_target, previous_m), 1.0));
    @if((VERTEX_UVS_A)) out.uv = vertex.uv;
    @if((VERTEX_OUTPUT_INSTANCE_INDEX)) out.instance_index = vertex.instance_index;
    return out;
}
