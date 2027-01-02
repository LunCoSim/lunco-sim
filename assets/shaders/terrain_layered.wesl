//!@capability lunco.ground.shade-once.v1
//!@capability lunco.shadow-receiver.surface.v1
import bevy_pbr::render::{
    forward_io::VertexOutput,
    pbr_types,
    pbr_functions,
    mesh_functions,
    mesh_bindings::mesh,
    mesh_view_bindings::view,
    mesh_view_bindings::lights,
};
@if(GROUND_RESOLVE)
import super::ground_pass::load_ground;
import super::fine_craters::fine_craters;
import super::horizon_march::terrain_horizon_visibility;
import super::lunar_brdf::regolith_factor;
import super::regolith_detail::{apply_regolith_detail_normal, regolith_detail_sun_visibility, regolith_detail_tone, sample_regolith_detail};
import super::terrain_surface::{decode_dem_normal, dem_normal_to_world, terrain_set_sun_response, terrain_detail_normal_to_world, terrain_detail_position, terrain_continuation_gradients, terrain_continuation_weight, terrain_local_overlap_weight, terrain_finite_detail_weight, terrain_map_weights, terrain_authored_normal_weight, terrain_relief_residual, terrain_surface_occlusion, surface_annotation_tints, SurfaceAnnotationTints};

//!@capability lunco.surface-annotations.v1
//! Layered lunar terrain material — `regolith.wesl` + non-destructive map layers.
//!
//!@interface lunco.lunar-surface-continuation.v1
//!
//! The ground floor is the lunar BRDF, the heightfield shadow march and a
//! repeatable regolith detail surface (detail bindings 17–22): either an
//! authored scan or the engine's statistically synthesized regolith (fractal
//! roughness, an equilibrium small-crater population and clods). Its mipmaps
//! filter every sub-DEM band continuously, so the rover camera sees close
//! detail and distant ground without separately faded noise bands. Measured DEM
//! geometry owns landform normals. On top ride UV-registered raster **layers**
//! (design `terrain-layered-pipeline-design.md`
//! Part C.2), each blended by a reflected `weight_*` knob:
//!
//!   * albedo  (binding 2/3) — real colour raster (e.g. the NASA lunar mosaic
//!     downloaded via `Assets.toml`); it owns the colour frequencies it resolves.
//!     The detail surface adds close tone around that colour's mean.
//!   * mineral (binding 4/5) — classification/analysis OVERLAY (e.g. the LROC
//!     slope map): composited UNLIT after lighting/shadowing, so it stays
//!     readable in shadow (doc 18 §4 — overlays are data, not material).
//!   * surface (binding 6/7) — packed R=roughness G=AO B=rockDens A=hazard.
//!   * normal  (binding 8/9) — meso-scale normal (DEM-derived Sobel) perturbing
//!     the procedural bump normal.
//!
//! A `weight_* = 0` layer contributes nothing. Maps are sampled by the planar
//! UV the horizon bake establishes, under `@if(VERTEX_UVS_A)` (the shadow
//! march uses the same guard); without UVs the material is procedural.
//!
//! Self-describing: the engine reflects `struct Material` (field → std140 offset)
//! and the `//!@` annotations, so every `weight_*` is a free Inspector slider /
//! `SetObjectProperty` target and the layout hot-reloads on shader edit.


//!@ui      albedo            color       "Albedo"
//!@default albedo            0.13,0.13,0.13
//!@ui      roughness         0 1         "Base regolith roughness"
//!@default roughness         0.88
// --- layer blend weights (0 = layer off → pure procedural) -----------------
//!@ui      weight_albedo     0 1         "Albedo map weight"
//!@default weight_albedo     0
//!@ui      weight_mineral    0 1         "Overlay drape weight (unlit)"
//!@default weight_mineral    0
//!@ui      weight_rough      0 1         "Surface roughness weight"
//!@default weight_rough      0
//!@ui      weight_ao         0 1         "Surface AO weight"
//!@default weight_ao         0
//!@ui      weight_normal     0 1         "Normal map weight"
//!@default weight_normal     0
// Derived-map weights are resolved from the screen-space surface footprint and
// explicit CPU source bits. The same contract is used by streamed geomorph
// tiles, so static and streamed terrain cannot shade the same site differently.
//!@default map_texel_size_m 1.0
//!@default derived_surface_on 0
//!@default derived_normal_on  0
//!@default authored_surface_on 0
//!@default authored_normal_on  0
// --- lunar photometry (lunco::shaders::lunar_brdf) ---------------------------------------
// Fitted lunar values (Chrono/UW-Madison, arxiv 2410.04371 Table 1), not taste.
// `terrain_geomorph.wesl` is only the optional vertex stage for this fragment;
// it must share this Material ABI but does not define another appearance path.
//!@ui      surge_amp         0 3         "Opposition surge amplitude (Hapke Bs0)"
//!@default surge_amp         1.80
//!@ui      surge_width       0.01 0.3    "Opposition surge width, rad (Hapke hs)"
//!@default surge_width       0.0715
//!@ui      photometry_gain   0.2 2       "Photometry gain (1 = Lambert parity at mu0==mu)"
//!@default photometry_gain   1.0
//!@engine  sun_dir
//!@engine  sun_dir_world
//!@engine  sun_tan_radius
//!@engine  hf_size
//!@engine  hf_res
//!@engine  csm_far
//!@engine  shadow_cache_on
//!@engine  horizon_march
//!@default map_texel_size_m 1.0
//!@default derived_surface_on 0
//!@default derived_normal_on  0
//!@default authored_surface_on 0
//!@default authored_normal_on  0
//!@default terrain_half_extent 1.0
//!@engine  site_blend_widths_m
//!@engine site_photometry
//!@default site_photometry 0,1,1,0
//!@engine  site_base_color
//!@default site_base_color 0,0,0,0
//!@engine  site_weight_albedo
//!@engine  site_weight_rough
//!@engine  site_weight_ao
//!@engine  site_authored_surface_on
//!@engine  regional_uv_scale
//!@engine  regional_albedo_on
//!@default site_blend_widths_m 1.0,1.0,1.0,1.0
//!@default site_weight_albedo 0.0
//!@default site_weight_rough 0.0
//!@default site_weight_ao 0.0
//!@default site_authored_surface_on 0.0
//!@default regional_uv_scale 0.0
//!@default regional_albedo_on 0.0
//!@default relief_page 0,0,0,0
//!@default relief_phase 0,0
//!@default morph_start  1.0e20
//!@default morph_end    1.0e21
//!@default morph_floor 0
// Small craters and hummocks shaded for every pixel (`lunco:layer = "fine_craters"`): off without that layer.
//!@default fine_craters 0,0,0,0
//!@default fine_craters_shape 0,0,0,0
//!@default fine_craters_reach 0,0,0,0
//!@default fine_craters_clear_a 0,0,0,0
//!@default fine_craters_clear_b 0,0,0,0
//!@default fine_craters_clear 0,0,0,0
//!@default stitch_edges 0,0,0,0
// `info:wesl:vertexAsset` can pair this fragment with `terrain_geomorph.wesl`.
// Both stages therefore declare this exact uniform ABI; the cross-file contract
// test in `lunco-materials` prevents either stage from silently drifting.
//!@ui detail_tile_size_m 0.01 100.0 "Detail texture width (m)"
//!@default detail_tile_size_m 1.0
//!@ui detail_albedo_weight 0.0 1.0 "Detail color weight"
//!@default detail_albedo_weight 0.0
//!@ui detail_albedo_mean 0.001 1.0 "Detail linear luminance mean"
//!@default detail_albedo_mean 0.18
//!@ui detail_normal_strength 0.0 2.0 "Detail tangent normal strength"
//!@default detail_normal_strength 0.0
//!@ui detail_rough_weight 0.0 1.0 "Detail roughness weight"
//!@default detail_rough_weight 0.0
//!@ui detail_ao_weight 0.0 1.0 "Detail ambient occlusion weight"
//!@default detail_ao_weight 0.0
// Engine-synthesized regolith detail (lunco-terrain-surface `regolith_detail`)
// occupies the detail roles when USD binds no scan. Its rasters are one
// physical surface, so `regolith_detail_strength` scales its colour, normal,
// roughness, occlusion and clod shadows together: 1 is the synthesized
// surface, 0 is ground without detail. An authored scan keeps its own weights.
//!@engine  regolith_detail_on
//!@default regolith_detail_on 0
//!@ui regolith_detail_strength 0.0 1.0 "Synthesized regolith detail strength"
//!@default regolith_detail_strength 1.0

struct Material {
    albedo:            vec3<f32>,
    roughness:         f32,
    regolith_detail_on: f32, // engine-filled: synthesized regolith occupies the detail roles
    weight_albedo:     f32,
    weight_mineral:    f32,
    weight_rough:      f32,
    weight_ao:         f32,
    weight_normal:     f32,
    surge_amp:         f32,  // Hapke Bs0 — opposition surge amplitude
    surge_width:       f32,  // Hapke hs (rad) — opposition surge angular width
    photometry_gain:   f32,  // trim on the Lommel-Seeliger x surge multiplier
    sun_tan_radius:    f32,  // engine-filled: tan(sun angular radius)
    sun_dir:           vec3<f32>,  // engine-filled: terrain-local to-sun dir
    morph_start:      f32,  // engine-filled: CDLOD morph start distance
    sun_dir_world:     vec3<f32>,  // engine-filled: world-space to-sun (lunar BRDF)
    morph_end:        f32,  // engine-filled: CDLOD morph end distance
    hf_size:           vec2<f32>,  // engine-filled: heightfield extent (m)
    hf_res:            f32,  // engine-filled: heightfield resolution
    terrain_geometry_on: f32, // engine-filled: measured DEM owns relief
    csm_far:           f32,  // engine-filled: native terrain shadow range; 0 = heightfield everywhere
    shadow_cache_on:   f32,  // engine-filled: 1 = sample the shadow cache, 0 = ray-march
    horizon_march: vec4<f32>, // engine-filled: configured live ray-march iterations
    map_texel_size_m:  f32,  // engine-filled: level-zero map spacing (m)
    derived_surface_on: f32, // engine-filled: derived surface is active
    derived_normal_on:  f32, // engine-filled: derived normal is active
    authored_surface_on: f32, // engine-filled: authored surface is active
    authored_normal_on:  f32, // engine-filled: authored normal is active
    terrain_half_extent: f32, // engine-filled: streamed DEM half extent (m)
    site_weight_albedo: f32, // engine-filled: site-local albedo contribution
    site_weight_rough: f32, // engine-filled: site-local roughness contribution
    site_weight_ao: f32, // engine-filled: site-local ambient-occlusion contribution
    site_authored_surface_on: f32,
    regional_uv_scale: f32,
    regional_albedo_on: f32,
    site_blend_widths_m: vec4<f32>, // engine-filled: visual-only site-to-globe material blend
    stitch_edges:     vec4<f32>, // engine-filled: coarser-neighbour edge mask
    site_base_color: vec4<f32>,
    site_photometry: vec4<f32>,
    detail_tile_size_m: f32,
    detail_albedo_weight: f32,
    detail_albedo_mean: f32,
    detail_normal_strength: f32,
    detail_rough_weight: f32,
    detail_ao_weight: f32,
    regolith_detail_strength: f32,
    relief_page: vec4<f32>, // centre XZ, half extent, texel spacing in metres
    relief_phase: vec2<f32>, // exact wrapped chunk origin, supplied by atlas owner
    morph_floor: f32, // terrain publication handoff on the parent lattice
    fine_craters: vec4<f32>, // engine-filled by the fine_craters layer: seed, density, largest and smallest radius
    fine_craters_shape: vec4<f32>,
    fine_craters_reach: vec4<f32>,
    fine_craters_clear_a: vec4<f32>,
    fine_craters_clear_b: vec4<f32>,
    fine_craters_clear: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(16)
var surface_annotations: texture_2d<f32>;

// Physical-scale detail textures repeat independently of site raster UVs.
@group(constants::MATERIAL_BIND_GROUP) @binding(17)
var detail_albedo_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(18)
var detail_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(19)
var detail_normal_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(21)
var detail_surface_tex: texture_2d<f32>;
// Regional reference-geometry reflectance: RGB is coverage-premultiplied in
// linear light and alpha carries the measured-coverage fraction.
@if(!WEBGL2) @group(constants::MATERIAL_BIND_GROUP) @binding(25)
var regional_albedo_tex: texture_2d<f32>;
@if(!WEBGL2) @group(constants::MATERIAL_BIND_GROUP) @binding(27)
var terrain_relief_tex: texture_2d<f32>;

@group(constants::MATERIAL_BIND_GROUP) @binding(0)
var<uniform> mat: Material;

// Terrain heightfield (R32Float, world-space heights) for the sun-shadow march.
@group(constants::MATERIAL_BIND_GROUP) @binding(1)
var height_map: texture_2d<f32>;

// Horizon shadow cache (R8Unorm, 0..1 sun visibility) — sampled
// with a single `textureSampleLevel` when `mat.shadow_cache_on > 0.5` instead
// of the configured heightfield ray-march. Filterable (GPU bilinear interp).
@group(constants::MATERIAL_BIND_GROUP) @binding(10)
var shadow_cache: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(11)
var shadow_sampler: sampler;

// Layer maps (filterable; `None` → Bevy fallback white, gated by weight_*).
@group(constants::MATERIAL_BIND_GROUP) @binding(2)
var albedo_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(3)
var layer_sampler: sampler;
@if(!WEBGL2) @group(constants::MATERIAL_BIND_GROUP) @binding(4)
var mineral_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(6)
var surface_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(8)
var normal_tex: texture_2d<f32>;
// Site maps are independent from the body-wide Albedo/Surface layers. The
// collar blends these local DEM inputs into the material selected for the body.
@if(!WEBGL2) @group(constants::MATERIAL_BIND_GROUP) @binding(12)
var continuation_albedo_tex: texture_2d<f32>;
@if(!WEBGL2) @group(constants::MATERIAL_BIND_GROUP) @binding(14)
var continuation_surface_tex: texture_2d<f32>;

@if(!GROUND_RESOLVE) @fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    var uv_gradients = mat2x2<f32>(vec2<f32>(0.0), vec2<f32>(0.0));
    @if((VERTEX_UVS_A)) uv_gradients = mat2x2<f32>(dpdx(in.uv), dpdy(in.uv));
    return shade_ground(in, is_front, uv_gradients);
}

/// One triangle that covers the view: each pixel shades the ground that the deferred prepass recorded for it.
@if(GROUND_RESOLVE) @fragment
fn fragment(at: VertexOutput) -> GroundOutput {
    let ground = load_ground(at, mat.terrain_half_extent);
    var out: GroundOutput;
    out.color = shade_ground(ground.surface, true, ground.uv_gradients);
    @if(MULTISAMPLED) out.samples = ground.samples;
    return out;
}

@if(GROUND_RESOLVE) struct GroundOutput {
    @location(0) color: vec4<f32>,
    @if(MULTISAMPLED) @builtin(sample_mask) samples: u32,
}

/// `uv_gradients`: the change of `in.uv` to the next pixel in x and in y.
fn shade_ground(in: VertexOutput, is_front: bool, uv_gradients: mat2x2<f32>) -> vec4<f32> {
    // Local maps have no observations outside their crop. Fade their influence
    // across the registered transition instead of extending edge texels over
    // the regional surface.
    var local_map_weight = 1.0;
    @if((VERTEX_UVS_A)) local_map_weight = terrain_continuation_weight(
        in.uv, mat.terrain_half_extent, mat.site_blend_widths_m);
    // A local normal map and a regional mesh encode different resolutions of
    // the same relief. Blend to the mesh within their overlap so the normal
    // raster does not end at a visible square around the local crop.
    var local_overlap_weight = local_map_weight;
    @if((VERTEX_UVS_A)) local_overlap_weight = terrain_local_overlap_weight(
        in.uv, mat.terrain_half_extent, mat.site_blend_widths_m, mat.regional_uv_scale);
    var finite_detail_weight = 1.0;
    @if((VERTEX_UVS_A)) if (mat.terrain_geometry_on > 0.5 && mat.regional_uv_scale <= 0.0) {
        finite_detail_weight = terrain_finite_detail_weight(in.uv);
    }
    var regional_sample = vec4(0.0);
    @if((VERTEX_UVS_A && !WEBGL2)) if (mat.regional_albedo_on > 0.5) {
        let regional_uv = (in.uv - vec2(0.5)) * mat.regional_uv_scale + vec2(0.5);
        regional_sample = textureSampleGrad(regional_albedo_tex, layer_sampler, regional_uv,
            uv_gradients[0] * mat.regional_uv_scale, uv_gradients[1] * mat.regional_uv_scale);
    }
    var local_color_weight = local_map_weight;
    @if((VERTEX_UVS_A)) if (mat.regional_albedo_on > 0.5) {
        local_color_weight = mix(local_map_weight, local_overlap_weight, clamp(regional_sample.a, 0.0, 1.0));
    }
    let authored_albedo_weight = clamp(mat.weight_albedo, 0.0, 1.0) * local_color_weight;
    var albedo = mat.albedo;
    var site_material_weight = 0.0;

    let world_p = in.world_position.xyz;
    var detail_p = world_p;
    @if((VERTEX_UVS_A)) detail_p = terrain_detail_position(in.uv, mat.terrain_half_extent);
    var detail_dx = dpdx(world_p); var detail_dy = dpdy(world_p);
    @if((VERTEX_UVS_A)) detail_dx = vec3(uv_gradients[0].x, 0.0, uv_gradients[0].y) * (2.0 * mat.terrain_half_extent);
    @if((VERTEX_UVS_A)) detail_dy = vec3(uv_gradients[1].x, 0.0, uv_gradients[1].y) * (2.0 * mat.terrain_half_extent);
    let pw = length(abs(detail_dx) + abs(detail_dy));

    // Sub-DEM relief comes from the repeatable detail maps below; the mesh
    // normal carries the measured landform.
    var n = normalize(in.world_normal);
    var roughness = clamp(mat.roughness, 0.05, 1.0);

    @if((VERTEX_UVS_A)) if (mat.regional_albedo_on > 0.5) {
        if (regional_sample.a > 1e-5) {
            let reflectance = clamp(regional_sample.rgb / regional_sample.a, vec3(0.0), vec3(1.0));
            albedo = mix(albedo, reflectance, clamp(regional_sample.a, 0.0, 1.0));
        }
    }

    // ── Non-destructive raster layers (planar UV; weight 0 = no contribution).
    // Guarded by VERTEX_UVS_A: with no UVs we stay pure procedural.
    @if((VERTEX_UVS_A)) let uv = in.uv;
    @if((VERTEX_UVS_A)) let site_grad = terrain_continuation_gradients(uv, uv_gradients[0], uv_gradients[1]);
    @if((VERTEX_UVS_A)) let local_uv = clamp(uv, vec2(0.0), vec2(1.0));
    @if((VERTEX_UVS_A)) var map_n = textureSampleGrad(normal_tex, layer_sampler, local_uv, site_grad[0], site_grad[1]);
    @if((VERTEX_UVS_A)) var map_s = textureSampleGrad(surface_tex, layer_sampler, local_uv, site_grad[0], site_grad[1]);
    @if((VERTEX_UVS_A)) let map_footprint = pw / mat.map_texel_size_m;
    @if((VERTEX_UVS_A)) site_material_weight = terrain_continuation_weight(
        uv, mat.terrain_half_extent, mat.site_blend_widths_m);
    @if((VERTEX_UVS_A)) let map_weights = terrain_map_weights(
        map_footprint,
        mat.derived_surface_on,
        mat.derived_normal_on,
        mat.authored_surface_on,
        mat.authored_normal_on,
        authored_albedo_weight,
        mat.weight_rough,
        mat.weight_ao,
        mat.weight_normal,
    );
    @if((VERTEX_UVS_A)) let relief_weight = local_overlap_weight * finite_detail_weight;
    @if((VERTEX_UVS_A)) let map_weight_normal = map_weights.x * relief_weight;
    @if((VERTEX_UVS_A)) let map_weight_rough = map_weights.y * local_map_weight;
    @if((VERTEX_UVS_A)) let map_weight_ao = map_weights.z * local_map_weight;
    @if((VERTEX_UVS_A)) let map_weight_tone = map_weights.w * local_map_weight * finite_detail_weight;
    @if((VERTEX_UVS_A)) var map_ao = 1.0;
    // Albedo is already a linear material colour. The asset pipeline separates
    // source-image illumination from local surface detail before writing this
    // sRGB-authored texture; this shader must not relight the source image.
    @if((VERTEX_UVS_A)) if (authored_albedo_weight > 0.0) {
        let a = textureSampleGrad(albedo_tex, layer_sampler, local_uv, site_grad[0], site_grad[1]).rgb;
        albedo = mix(albedo, a, authored_albedo_weight);
    }
    @if((VERTEX_UVS_A)) var continuation_color = mat.site_base_color.rgb;
    @if((VERTEX_UVS_A && !WEBGL2)) if (mat.site_weight_albedo > 0.0) {
        let site_uv = clamp(uv, vec2(0.0), vec2(1.0));
        let site_albedo = textureSampleGrad(
            continuation_albedo_tex, layer_sampler, site_uv, site_grad[0], site_grad[1]).rgb;
        continuation_color = mix(continuation_color, site_albedo, clamp(mat.site_weight_albedo, 0.0, 1.0));
    }
    @if((VERTEX_UVS_A)) albedo = mix(albedo, continuation_color, mat.site_base_color.a * site_material_weight);
    // (Mineral/classification is NOT applied here: it is an OVERLAY — data
    // visualization, not material — and composites after lighting below, so a
    // slope-class drape stays readable inside the crater's shadow. Tinting the
    // albedo here would multiply it through sun, CSM and the shadow march —
    // the exact bug doc 18 §4 removes.)
    // Surface pack: R=roughness, G=AO (B=rockDens, A=hazard consumed elsewhere).
    @if((VERTEX_UVS_A)) if (map_weight_rough > 0.0 || map_weight_ao > 0.0) {
        roughness = clamp(mix(roughness, map_s.r, map_weight_rough), 0.05, 1.0);
        map_ao = terrain_surface_occlusion(
            map_s, map_weight_ao, mat.authored_surface_on);
    }
    @if((VERTEX_UVS_A && !WEBGL2)) if (mat.site_weight_rough > 0.0 || mat.site_weight_ao > 0.0) {
        let site_uv = clamp(uv, vec2(0.0), vec2(1.0));
        let site_surface = textureSampleGrad(
            continuation_surface_tex, layer_sampler, site_uv, site_grad[0], site_grad[1]);
        roughness = clamp(mix(
            roughness,
            site_surface.r,
            clamp(mat.site_weight_rough, 0.0, 1.0) * site_material_weight,
        ), 0.05, 1.0);
        map_ao = mix(
            map_ao,
            terrain_surface_occlusion(site_surface, 1.0, mat.site_authored_surface_on),
            clamp(mat.site_weight_ao, 0.0, 1.0) * site_material_weight,
        );
    }
    // Select the landform normal. Mesh relief finer than an authored normal
    // raster's texels stays with the geometric normal, and the repeatable
    // detail normal is applied on top of the result below.
    let geometric_n = normalize(in.world_normal);
    let normal_variation = length(fwidth(geometric_n));
    @if((VERTEX_UVS_A)) {
        let n_baked = dem_normal_to_world(map_n.xyz, in.instance_index);
        let normal_size = textureDimensions(normal_tex);
        let normal_texel_m = 2.0 * mat.terrain_half_extent
            / f32(min(normal_size.x, normal_size.y));
        let authored_weight = terrain_authored_normal_weight(
            map_weight_normal, mat.terrain_geometry_on, pw / normal_texel_m, normal_variation);
        let landform_weight = select(map_weight_normal, authored_weight, mat.authored_normal_on > 0.5);
        // Fine craters are shaded below. The mesh carries them too, as far as its tile resolves them, so its own
        // normal would count them twice and change with the tile: the maps leave them out and rule everywhere.
        let fine = mat.fine_craters.z > 0.0;
        let maps_rule = fine && map_weights.x > 0.0;
        var landform_n = normalize(mix(geometric_n, n_baked, select(landform_weight, relief_weight, maps_rule)));
        // The common normal window comes from the finer band of the SAME
        // terrain oracle. Replace the unresolved landform normal rather than
        // adding the fine slopes twice. All tiles sample the same world lattice.
        let page_half = max(mat.relief_page.z, 1e-6);
        let page_uv = (detail_p.xz - mat.relief_page.xy) / (2.0 * page_half) + vec2(0.5);
        // World-aligned toroidal addressing: each chunk retains the same
        // physical texture slot as the camera window translates. Derivatives
        // must precede wrapping, otherwise the wrap seam selects a coarse mip.
        let atlas_uv = page_uv + mat.relief_phase;
        let page_dx = detail_dx.xz / (2.0 * page_half);
        let page_dy = detail_dy.xz / (2.0 * page_half);
        @if(!WEBGL2) if (mat.relief_page.z > 0.0) {
            let distance_from_center = max(abs(page_uv.x - 0.5), abs(page_uv.y - 0.5));
            let edge_weight = 1.0 - smoothstep(0.375, 0.5, distance_from_center);
            let texel = max(mat.relief_page.w, 1e-6);
            // The blend uses physical pixel footprint, not the mesh tile's
            // current level. Adjacent tiles shade the same world point alike.
            let raster_weight = select(smoothstep(0.45, 1.0, pw / texel), 1.0, maps_rule);
            // Chunk mips stop at one texel per chunk; larger footprints use
            // the coarser site map instead of filtering unresident atlas edges.
            let chunk_span = page_half * 0.25;
            let coarse_fade = 1.0 - smoothstep(chunk_span * 0.25, chunk_span * 0.5, pw);
            let page_weight = raster_weight * edge_weight * relief_weight * coarse_fade;
            if (page_weight > 0.0) {
                let encoded = textureSampleGrad(terrain_relief_tex, detail_sampler, atlas_uv, page_dx, page_dy).xyz;
                var page_n = dem_normal_to_world(encoded, in.instance_index);
                if (mat.authored_normal_on > 0.5) {
                    // Keep the authored normal's resolved band. Subtract the
                    // page's own authored-scale low pass before adding the
                    // fine slope, so measured relief is not counted twice.
                    // At subpixel footprints both page samples converge.
                    let coarse_gradient = max(1.0, normal_texel_m / max(pw, 1e-6));
                    let coarse_encoded = textureSampleGrad(terrain_relief_tex, detail_sampler, atlas_uv, page_dx * coarse_gradient, page_dy * coarse_gradient).xyz;
                    let fine_local = decode_dem_normal(encoded);
                    let coarse_local = decode_dem_normal(coarse_encoded);
                    let authored_local = decode_dem_normal(map_n.xyz);
                    let combined = terrain_detail_normal_to_world(
                        terrain_relief_residual(authored_local, fine_local, coarse_local), in.instance_index);
                    page_n = normalize(mix(page_n, combined, clamp(mat.weight_normal, 0.0, 1.0)));
                }
                landform_n = normalize(mix(landform_n, page_n, page_weight));
            }
        }
        n = landform_n;
    }
    // The derived normal's alpha carries the same DEM-anchored relief tone as
    // the streamed path. Authored normal maps intentionally do not supply it.
    @if((VERTEX_UVS_A)) albedo *= 1.0 + (map_n.a - 0.5) * (0.6 * map_weight_tone);

    // Site imagery owns broad color and the DEM owns landform normals. The
    // repeatable detail maps carry every sub-DEM scale of the ground as one
    // surface: mip filtering removes each band continuously as it drops below a
    // pixel, so near and far ground share one appearance without band fades.
    let regolith = mat.regolith_detail_on > 0.5;
    let regolith_strength = clamp(mat.regolith_detail_strength, 0.0, 1.0);
    let detail_albedo_weight = select(clamp(mat.detail_albedo_weight, 0.0, 1.0), regolith_strength, regolith) * finite_detail_weight;
    let detail_normal_strength = select(mat.detail_normal_strength, regolith_strength, regolith) * finite_detail_weight;
    let detail_rough_weight = select(clamp(mat.detail_rough_weight, 0.0, 1.0), regolith_strength, regolith) * finite_detail_weight;
    let detail_ao_weight = select(clamp(mat.detail_ao_weight, 0.0, 1.0), regolith_strength, regolith) * finite_detail_weight;
    let with_normal = detail_normal_strength > 0.0;
    let with_surface = detail_rough_weight > 0.0 || detail_ao_weight > 0.0;
    let sw = mat.sun_dir_world;
    var detail_sun_vis = 1.0;
    if (detail_albedo_weight > 0.0 || with_normal || with_surface) {
        let detail_span = max(mat.detail_tile_size_m, 0.001);
        let detail_uv = vec2(detail_p.x, -detail_p.z) / detail_span;
        let detail = sample_regolith_detail(detail_albedo_tex, detail_normal_tex,
            detail_surface_tex, detail_sampler, detail_uv,
            vec2(detail_dx.x, -detail_dx.z) / detail_span, vec2(detail_dy.x, -detail_dy.z) / detail_span,
            with_normal, with_surface, regolith);
        albedo *= regolith_detail_tone(detail, mat.detail_albedo_mean, detail_albedo_weight);
        var axis_x = vec3(1.0, 0.0, 0.0);
        @if((VERTEX_UVS_A)) axis_x = normalize(mesh_functions::get_world_from_local(in.instance_index)[0].xyz);
        if (with_surface) {
            roughness = clamp(mix(roughness, detail.surface.r, detail_rough_weight), 0.05, 1.0);
            @if((VERTEX_UVS_A)) map_ao *= mix(1.0, detail.surface.g, detail_ao_weight);
            // The horizon test thresholds filtered slopes. Fade its contrast
            // once a pixel spans several clods to avoid speckling distant ground.
            let horizon_weight = regolith_strength * finite_detail_weight
                * (1.0 - smoothstep(0.1, 0.5, pw / detail_span));
            if (regolith && horizon_weight > 0.0 && dot(sw, sw) > 0.25) {
                detail_sun_vis = mix(1.0,
                    regolith_detail_sun_visibility(detail, n, axis_x, normalize(sw)), horizon_weight);
            }
        }
        if (with_normal) {
            n = apply_regolith_detail_normal(n, axis_x, detail.normal, detail_normal_strength);
        }
    }

    @if((VERTEX_UVS_A)) if (mat.fine_craters.z > 0.0) {
        let off = max(abs(in.uv.x - 0.5), abs(in.uv.y - 0.5));
        let craters = fine_craters(detail_p.xz, mat.fine_craters, mat.fine_craters_shape, mat.fine_craters_reach,
            mat.fine_craters_clear_a, mat.fine_craters_clear_b, mat.fine_craters_clear, mat.sun_dir, max(pw, 1.0e-4),
            smoothstep(0.47, 0.52, off));
        let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
        n = normalize(n - normalize(world_from_local[0].xyz) * craters.slope.x
            - normalize(world_from_local[2].xyz) * craters.slope.y);
        detail_sun_vis *= craters.sun;
        albedo *= 1.0 + craters.tone;
    }

    // The mesh shows ground whose own slope, finer than the mesh, would face away from the camera: near a far rim.
    // Real relief would hide it; black slivers would be the result here. Tip such a normal back to just visible.
    let to_eye = normalize(view.world_position.xyz - in.world_position.xyz);
    let hidden = 0.03 - dot(n, to_eye);
    if (hidden > 0.0 && dot(in.world_normal, to_eye) > 0.0) { n = normalize(n + to_eye * hidden); }

    var pbr_input = pbr_types::pbr_input_new();
    pbr_input.flags = mesh[in.instance_index].flags;
    pbr_input.frag_coord = in.position;
    pbr_input.world_position = in.world_position;
    pbr_input.world_normal = pbr_functions::prepare_world_normal(
        normalize(in.world_normal), false, is_front);
    pbr_input.is_orthographic = view.clip_from_view[3].w == 1.0;
    pbr_input.N = n;
    pbr_input.V = pbr_functions::calculate_view(in.world_position, pbr_input.is_orthographic);
    // AO belongs to indirect diffuse light. Keeping it out of base colour
    // preserves the authored orthophoto and prevents the derived low-frequency
    // field from becoming broad albedo patches or suppressing direct sunlight.
    pbr_input.diffuse_occlusion = vec3(map_ao);
    var lunar_k = 1.0;
    if (dot(sw, sw) > 0.25) {
        lunar_k = detail_sun_vis * regolith_factor(
            pbr_input.N, normalize(sw), pbr_input.V,
            mix(mat.surge_amp, mat.site_photometry.x, mat.site_base_color.a * site_material_weight),
            mix(mat.surge_width, mat.site_photometry.y, mat.site_base_color.a * site_material_weight),
            mix(mat.photometry_gain, mat.site_photometry.z, mat.site_base_color.a * site_material_weight));
    }
    // Wheel marks change the ground reflectance and receive the same shadows.
    var annotations = SurfaceAnnotationTints(vec4<f32>(0.0), vec4<f32>(0.0));
    @if((VERTEX_UVS_A)) annotations = surface_annotation_tints(surface_annotations, terrain_detail_position(in.uv, mat.terrain_half_extent).xz,
        abs(detail_dx.xz) + abs(detail_dy.xz), false);
    @if((VERTEX_UVS_A)) albedo = mix(albedo, annotations.material.rgb, annotations.material.a);
    pbr_input.material.base_color = vec4(albedo, 1.0);
    pbr_input.material.perceptual_roughness = roughness;
    pbr_input.material.metallic = 0.0;
    // The lunar scattering response owns the powder's reflection. A separate
    // smooth dielectric GGX lobe washes out raster contrast at grazing angles.
    pbr_input.material.reflectance = vec3(0.0);

    var sun_vis = 1.0;
    @if((VERTEX_UVS_A)) sun_vis = terrain_horizon_visibility(in.world_position.xyz, mat.csm_far,
        shadow_cache, shadow_sampler, mat.shadow_cache_on, height_map, in.uv, mat.sun_dir,
        mat.sun_tan_radius, mat.horizon_march, mat.hf_size, mat.hf_res);
    terrain_set_sun_response(
        &pbr_input, mat.sun_dir_world, lunar_k, sun_vis, local_map_weight * finite_detail_weight);
    var color = pbr_functions::apply_pbr_lighting(pbr_input);

    // ── Overlay plane (UNLIT, doc 18 §4): the mineral/classification drape
    // composites over the LIT result — after PBR, after the sun march, after
    // shadow fill — and is never multiplied by any of them. Same composite
    // point as the separate terrain diagnostic material, so texture overlays
    // and the diagnostic view use the same transfer definition. The drape is the
    // map's own colour (e.g. the LROC slope classes), not an albedo tint:
    // its whole job is to stay readable where the light does not reach. The
    // drape's alpha is coverage: transparent texels (masked or outside the
    // source) leave the lit terrain visible.
    @if((VERTEX_UVS_A && !WEBGL2)) if (mat.weight_mineral > 0.0) {
        let m = textureSampleGrad(mineral_tex, layer_sampler, uv, uv_gradients[0], uv_gradients[1]);
        color = vec4(mix(color.rgb, m.rgb, mat.weight_mineral * m.a * local_map_weight), color.a);
    }

    @if((VERTEX_UVS_A)) color = vec4(mix(color.rgb, annotations.overlay.rgb, annotations.overlay.a), color.a);
    color = pbr_functions::main_pass_post_lighting_processing(pbr_input, color);
    return color;
}
