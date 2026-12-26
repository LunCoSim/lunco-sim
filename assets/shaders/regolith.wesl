//!@capability lunco.shadow-receiver.surface.v1
import bevy_pbr::render::{
    forward_io::VertexOutput,
    pbr_types,
    pbr_functions,
    mesh_functions,
    mesh_bindings::mesh,
    mesh_view_bindings::view,
};
import super::horizon_march::terrain_horizon_visibility;
import super::lunar_brdf::regolith_factor;
import super::regolith_detail::{apply_regolith_detail_normal, regolith_detail_sun_visibility, regolith_detail_tone, sample_regolith_detail};
import super::terrain_surface::{terrain_set_sun_response, terrain_detail_normal_to_local, terrain_detail_normal_to_world, terrain_detail_position};

//! Lunar regolith material for the general `ShaderMaterial`.
//!
//! Ground meshes that are not DEM terrain (crater cups, landing pads, ground
//! plates) use this. Broad reflectance is the authored `albedo`; everything
//! below mesh scale (grain, clods, small craters, their occlusion and the
//! powder/clod roughness contrast) is one surface: the engine's synthesized
//! regolith detail, which the render binder fills into the detail roles and
//! enables with `regolith_detail_on`. An authored detail scan bound to the
//! same roles is used instead, with its own weights. Mip filtering removes
//! each scale continuously as it falls below a pixel, so near and far ground
//! share one appearance without distance bands. Until the detail is bound the
//! surface renders as plain `albedo`/`roughness`.
//!
//! Detail is sampled in the DEM frame when a heightfield is available. A moving
//! mesh can select object space, which needs no UVs; otherwise world space.
//! The heightfield projects the tile from above. Other meshes blend the three
//! axis projections by their normal, so walls carry detail without streaks.
//!
//! This feeds a full `PbrInput` into `apply_pbr_lighting`, so the regolith is
//! lit by the scene sun, with the lunar photometry reshaping only the sun term.
//!
//! Parameters are reflected from the `Material` struct and the `//!@`
//! annotations below. Edit live (hot-reload) or via the Inspector /
//! `SetObjectProperty`.

//!@ui      albedo            color       "Albedo"
//!@default albedo            0.13,0.13,0.13
//!@ui      roughness         0.05 1      "Roughness without detail"
//!@default roughness         0.9
//!@ui      object_space      0 1         "Object-space detail"
//!@default object_space      0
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
// The synthesized regolith is one physical surface, so one strength scales its
// colour, normal, roughness, occlusion and clod shadows together: 1 is the
// synthesized surface, 0 is ground without detail.
//!@ui regolith_detail_strength 0.0 1.0 "Synthesized regolith detail strength"
//!@default regolith_detail_strength 1.0
// --- lunar photometry (lunco::shaders::lunar_brdf) ---------------------------------------
// Fitted lunar values (Chrono/UW-Madison, arxiv 2410.04371 Table 1), not taste.
// Keep the fitted values aligned with the canonical authored terrain fragment;
// `terrain_geomorph.wesl` is only its optional vertex stage.
//!@ui      surge_amp         0 3         "Opposition surge amplitude (Hapke Bs0)"
//!@default surge_amp         1.80
//!@ui      surge_width       0.01 0.3    "Opposition surge width, rad (Hapke hs)"
//!@default surge_width       0.0715
//!@ui      photometry_gain   0.2 2       "Photometry gain (1 = Lambert parity at mu0==mu)"
//!@default photometry_gain   1.0
//!@engine  regolith_detail_on
//!@default regolith_detail_on 0
//!@engine  sun_dir
//!@engine  sun_dir_world
//!@engine  sun_tan_radius
//!@engine  hf_size
//!@engine  hf_res
//!@engine  csm_far
//!@engine  shadow_cache_on
//!@engine  horizon_march
struct Material {
    albedo:            vec3<f32>,
    roughness:         f32,
    object_space:      f32,
    regolith_detail_on: f32, // engine-filled: synthesized regolith occupies the detail roles
    detail_tile_size_m: f32,
    detail_albedo_weight: f32,
    detail_albedo_mean: f32,
    detail_normal_strength: f32,
    detail_rough_weight: f32,
    detail_ao_weight: f32,
    regolith_detail_strength: f32,
    surge_amp:         f32,  // Hapke Bs0 — opposition surge amplitude
    surge_width:       f32,  // Hapke hs (rad) — opposition surge angular width
    photometry_gain:   f32,  // trim on the Lommel-Seeliger x surge multiplier
    sun_tan_radius:    f32,  // engine-filled: tan(sun angular radius)
    sun_dir:           vec3<f32>,  // engine-filled: terrain-local to-sun dir
    sun_dir_world:     vec3<f32>,  // engine-filled: world-space to-sun (lunar BRDF)
    hf_size:           vec2<f32>,  // engine-filled: heightfield extent (m)
    hf_res:            f32,  // engine-filled: heightfield resolution
    csm_far:           f32,  // engine-filled: native CSM reach (m); zero selects site visibility throughout
    shadow_cache_on:   f32,  // engine-filled: 1 = sample the shadow cache, 0 = ray-march
    horizon_march: vec4<f32>, // engine-filled: configured live ray-march iterations
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0)
var<uniform> mat: Material;

// Terrain heightfield (R32Float, world-space heights) written by the
// horizon-shadow system after its bake; sun shadows are ray-marched against
// it per pixel (see horizon_march.wesl). With no heightfield bound the
// march no-ops to fully lit.
@group(constants::MATERIAL_BIND_GROUP) @binding(1)
var height_map: texture_2d<f32>;

// Horizon shadow cache (R8Unorm, 0..1 sun visibility) — sampled
// with a single `textureSampleLevel` when `mat.shadow_cache_on > 0.5` instead
// of the configured heightfield ray-march (see `horizon_march.wesl`). Filterable,
// so the GPU bilinearly interpolates the cache for free.
@group(constants::MATERIAL_BIND_GROUP) @binding(10)
var shadow_cache: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(11)
var shadow_sampler: sampler;

// Repeatable detail roles: synthesized regolith or an authored scan.
@group(constants::MATERIAL_BIND_GROUP) @binding(17)
var detail_albedo_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(18)
var detail_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(19)
var detail_normal_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(21)
var detail_surface_tex: texture_2d<f32>;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    var albedo = mat.albedo;
    var roughness = clamp(mat.roughness, 0.05, 1.0);
    var occlusion = 1.0;

    let world_p = in.world_position.xyz;
    var detail_p = world_p;
    var local_detail = mat.object_space > 0.5;
    if (local_detail) {
        let model = mesh_functions::get_world_from_local(in.instance_index);
        // A fully empty cargo mesh can have a collapsed vertical axis.
        // Such a mesh has no volumetric detail to sample.
        if (dot(model[1].xyz, model[1].xyz) > 1e-12) {
            detail_p = (mesh_functions::get_local_from_world(in.instance_index) * in.world_position).xyz;
        } else {
            detail_p = vec3(0.0);
            local_detail = false;
        }
    }
    var heightfield = false;
    // Ordinary pads and mesh props also have UVs. Only a sampled terrain
    // heightfield gives those UVs an extent in metres.
    @if((VERTEX_UVS_A)) if (mat.hf_res >= 2.0) {
        detail_p = terrain_detail_position(in.uv, mat.hf_size.x * 0.5);
        local_detail = true;
        heightfield = true;
    }
    var detail_n = normalize(in.world_normal);
    if (local_detail) {
        detail_n = terrain_detail_normal_to_local(detail_n, in.instance_index);
    }

    // Derivatives in uniform control flow, before any detail branch.
    let tile_m = max(mat.detail_tile_size_m, 0.001);
    let tile_p = detail_p / tile_m;
    let tile_dx = dpdx(detail_p) / tile_m;
    let tile_dy = dpdy(detail_p) / tile_m;
    let regolith = mat.regolith_detail_on > 0.5;
    let regolith_strength = clamp(mat.regolith_detail_strength, 0.0, 1.0);
    let detail_albedo_weight = select(clamp(mat.detail_albedo_weight, 0.0, 1.0), regolith_strength, regolith);
    let detail_normal_strength = select(mat.detail_normal_strength, regolith_strength, regolith);
    let detail_rough_weight = select(clamp(mat.detail_rough_weight, 0.0, 1.0), regolith_strength, regolith);
    let detail_ao_weight = select(clamp(mat.detail_ao_weight, 0.0, 1.0), regolith_strength, regolith);
    let with_normal = detail_normal_strength > 0.0;
    let with_surface = detail_rough_weight > 0.0 || detail_ao_weight > 0.0;
    let sw = mat.sun_dir_world;
    var detail_sun_vis = 1.0;
    if (detail_albedo_weight > 0.0 || with_normal || with_surface) {
        // The detail frame is metric: local metres for object-space and
        // terrain detail, world metres otherwise.
        var detail_sun = vec3(0.0);
        // Only the synthesized regolith stores a horizon in the surface raster.
        let with_horizon = regolith && dot(sw, sw) > 0.25;
        if (with_horizon) {
            detail_sun = normalize(sw);
            if (local_detail) {
                detail_sun = normalize((mesh_functions::get_local_from_world(in.instance_index)
                    * vec4(detail_sun, 0.0)).xyz);
            }
        }
        // Plane weights: a level face keeps the single top projection, and a
        // plane with a negligible share is not sampled.
        var plane_w = vec3(0.0, 1.0, 0.0);
        if (!heightfield) {
            let share = pow(abs(detail_n), vec3(4.0));
            plane_w = max(share / (share.x + share.y + share.z) - vec3(0.02), vec3(0.0));
            plane_w /= plane_w.x + plane_w.y + plane_w.z;
        }
        let facing = select(vec3(-1.0), vec3(1.0), detail_n >= vec3(0.0));
        var tone = 0.0;
        var surface = vec2(0.0);
        var visibility = 0.0;
        var normal = vec3(0.0);
        for (var plane = 0u; plane < 3u; plane++) {
            let weight = plane_w[plane];
            if (weight <= 0.0) {
                continue;
            }
            // The tile's +U and +V on this plane, with cross(normal, U) = V.
            var axis_u = vec3(1.0, 0.0, 0.0);
            var axis_v = vec3(0.0, 0.0, -facing.y);
            if (plane == 0u) {
                axis_u = vec3(0.0, 0.0, -facing.x);
                axis_v = vec3(0.0, 1.0, 0.0);
            } else if (plane == 2u) {
                axis_u = vec3(facing.z, 0.0, 0.0);
                axis_v = vec3(0.0, 1.0, 0.0);
            }
            let detail = sample_regolith_detail(detail_albedo_tex, detail_normal_tex,
                detail_surface_tex, detail_sampler,
                vec2(dot(tile_p, axis_u), dot(tile_p, axis_v)),
                vec2(dot(tile_dx, axis_u), dot(tile_dx, axis_v)),
                vec2(dot(tile_dy, axis_u), dot(tile_dy, axis_v)),
                with_normal, with_surface, regolith);
            tone += weight * regolith_detail_tone(detail, mat.detail_albedo_mean, detail_albedo_weight);
            surface += weight * detail.surface.rg;
            if (with_horizon) {
                visibility += weight * regolith_detail_sun_visibility(
                    detail, detail_n, axis_u, detail_sun);
            }
            if (with_normal) {
                normal += weight * apply_regolith_detail_normal(
                    detail_n, axis_u, detail.normal, detail_normal_strength);
            }
        }
        albedo *= tone;
        if (with_surface) {
            roughness = clamp(mix(roughness, surface.x, detail_rough_weight), 0.05, 1.0);
            occlusion = mix(1.0, surface.y, detail_ao_weight);
        }
        if (with_horizon) {
            detail_sun_vis = mix(1.0, visibility, regolith_strength);
        }
        if (with_normal) {
            detail_n = normalize(normal);
        }
    }

    var n = detail_n;
    if (local_detail) {
        n = terrain_detail_normal_to_world(detail_n, in.instance_index);
    }

    // Full scene lighting: real sun direction, shadow maps, ambient.
    var pbr_input = pbr_types::pbr_input_new();
    pbr_input.flags = mesh[in.instance_index].flags; // keep SHADOW_RECEIVER
    pbr_input.frag_coord = in.position;
    pbr_input.world_position = in.world_position;
    pbr_input.world_normal = pbr_functions::prepare_world_normal(
        normalize(in.world_normal), false, is_front);
    pbr_input.is_orthographic = view.clip_from_view[3].w == 1.0;
    pbr_input.N = n;
    pbr_input.V = pbr_functions::calculate_view(in.world_position, pbr_input.is_orthographic);
    // Detail occlusion belongs to indirect light only; the sun sees the detail
    // through its normal and its horizon shadow in `lunar_k`.
    pbr_input.diffuse_occlusion = vec3(occlusion);
    // Lunar regolith photometry reshapes only the canonical Sun contribution.
    // Applying it to base colour would also scale earthshine and authored fill.
    //
    // The uniform is engine-filled from the structural scene Sun selection:
    // terrain by `wire_terrain_materials`, other regolith materials by
    // `wire_sun_for_non_terrain_materials`.
    var lunar_k = 1.0;
    if (dot(sw, sw) > 0.25) {
        lunar_k = detail_sun_vis * regolith_factor(
            pbr_input.N, normalize(sw), pbr_input.V,
            mat.surge_amp, mat.surge_width, mat.photometry_gain);
    }
    pbr_input.material.base_color = vec4(albedo, 1.0);
    pbr_input.material.perceptual_roughness = roughness;
    pbr_input.material.metallic = 0.0;
    // Powder reflection is supplied by the lunar scattering response.
    pbr_input.material.reflectance = vec3(0.0);

    // Ray-marched heightfield sun shadow (the mesh gains planar UVs once
    // the horizon bake lands; before that this branch compiles out). The
    // terrain receives native CSM for mesh-accurate near and dynamic-object
    // shadows, so the horizon takes over inside the last cascade rather
    // than multiplying a second terrain-shadow term over the CSM result.
    var sun_vis = 1.0;
    @if((VERTEX_UVS_A)) sun_vis = terrain_horizon_visibility(in.world_position.xyz, mat.csm_far,
        shadow_cache, shadow_sampler, mat.shadow_cache_on, height_map, in.uv, mat.sun_dir,
        mat.sun_tan_radius, mat.horizon_march, mat.hf_size, mat.hf_res);
    terrain_set_sun_response(
        &pbr_input, mat.sun_dir_world, lunar_k, sun_vis, 1.0);
    var color = pbr_functions::apply_pbr_lighting(pbr_input);

    color = pbr_functions::main_pass_post_lighting_processing(pbr_input, color);
    return color;
}
