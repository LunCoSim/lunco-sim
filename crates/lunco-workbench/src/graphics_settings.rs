//! The Graphics page of the Settings panel.

use lunco_render::{MsaaLevel, RenderingQualitySettings as Quality, ToneMap};
use lunco_ui::property_panel::{Limits, Rows, change};
use lunco_workbench_core::PanelCtx;

/// A row for one number of the rendering quality.
macro_rules! number {
    ($rows:ident, $settings:ident, $field:ident, $label:literal, $limits:expr) => {
        $rows.number(
            stringify!($field),
            $label,
            $settings.$field,
            $limits,
            change(|settings: &mut Quality, value| settings.$field = value),
        )
    };
}

pub(crate) fn install(app: &mut bevy::prelude::App) {
    lunco_ui::settings_panel::register_settings_page(app, "graphics", "Graphics", |rows, ctx| {
        renderer_rows(rows, ctx);
        quality_rows(rows, ctx);
        viewer_rows(rows, ctx);
    });
}

fn renderer_rows(rows: &mut Rows, ctx: &PanelCtx) {
    use lunco_render::{RendererSettings, RenderingBackend};
    let Some(settings) = ctx.resource::<RendererSettings>() else {
        return;
    };
    rows.pick(
        "backend",
        "Renderer",
        &settings.backend,
        [RenderingBackend::Raster, RenderingBackend::PathTracer]
            .map(|backend| (backend, backend.label().to_owned())),
        change(|settings: &mut RendererSettings, backend| settings.backend = backend),
    );
    rows.number(
        "samples_per_pixel",
        "Samples per video frame",
        settings.samples_per_pixel,
        Limits::free(1.0).within(Some(1.0), None),
        change(|settings: &mut RendererSettings, samples| settings.samples_per_pixel = samples),
    );
    if ctx
        .resource::<lunco_render::TwinRendererOverride>()
        .is_some_and(|twin| twin.backend.is_some() || twin.samples_per_pixel.is_some())
    {
        rows.note("The active Twin overrides renderer preferences.");
    }
    if let Some(error) = ctx
        .resource::<lunco_render::RendererStatus>()
        .and_then(|status| status.error.as_ref())
    {
        rows.problem(error);
    }
}

fn quality_rows(rows: &mut Rows, ctx: &PanelCtx) {
    use lunco_render::{RenderingQuality, RenderingQualityProfiles};
    let Some(settings) = ctx.resource::<Quality>().copied() else {
        return;
    };
    let profiles = ctx
        .resource::<RenderingQualityProfiles>()
        .ok_or("the authored policy is not loaded yet");
    let profiles = match profiles {
        Ok(profiles) if profiles.is_available() => profiles.clone(),
        Ok(profiles) => {
            let reason = profiles
                .error()
                .unwrap_or("the profile catalog is incomplete");
            rows.problem(format!("Rendering profiles are unavailable: {reason}"));
            return;
        }
        Err(reason) => {
            rows.problem(format!("Rendering profiles are unavailable: {reason}"));
            return;
        }
    };
    rows.heading("Rendering");
    if let Some(reason) = rejection(&settings, ctx) {
        rows.problem(format!("Graphics settings rejected: {reason}"));
    }
    let preset = settings.preset(&profiles);
    let custom = preset.is_none().then(|| (None, "Custom".to_owned()));
    let offered = RenderingQuality::all().into_iter();
    rows.pick(
        "preset",
        "Rendering quality",
        &preset,
        offered
            .map(|quality| (Some(quality), quality.label().to_owned()))
            .chain(custom),
        change(
            move |settings: &mut Quality, chosen: Option<RenderingQuality>| {
                if let Some(profile) = chosen.and_then(|quality| profiles.get(quality)) {
                    settings.apply_profile(profile);
                }
            },
        ),
    );
    rows.note("High is the highest shipped visual budget; USD-authored sky and lunar surface shaders remain authoritative.");
    rows.note("Presets only suggest values. The fields below are authoritative and are never silently downgraded to another preset.");
    if rows.section("shadow_edge_filtering", "Shadow edge filtering", false) {
        rows.pick(
            "shadow_filtering_quality",
            "Shadow filter",
            &settings.shadow_filtering_quality,
            lunco_render::ShadowFilteringQuality::all()
                .into_iter()
                .map(|quality| (quality, quality.label().to_owned())),
            change(|settings: &mut Quality, chosen| settings.shadow_filtering_quality = chosen),
        );
        rows.note("Gaussian smooths shadow-map edges with a wider filter; Hardware 2×2 is faster and sharper.");
    }
    if rows.section("shadow_allocation", "Shadow allocation", false) {
        if let Some(sizes) = ctx
            .resource::<lunco_render_recovery::RenderCapabilities>()
            .and_then(|capabilities| capabilities.supported_shadow_map_sizes())
        {
            let sizes = || sizes.iter().map(|size| (*size, format!("{size} px")));
            rows.pick(
                "directional_shadow_map_size",
                "Directional map",
                &settings.directional_shadow_map_size,
                sizes(),
                change(|settings: &mut Quality, chosen| {
                    settings.directional_shadow_map_size = chosen
                }),
            );
            rows.pick(
                "point_shadow_map_size",
                "Point map",
                &settings.point_shadow_map_size,
                sizes(),
                change(|settings: &mut Quality, chosen| settings.point_shadow_map_size = chosen),
            );
        } else {
            rows.note(
                "Shadow-map sizes are unavailable until the render device reports its limits.",
            );
        }
        number!(
            rows,
            settings,
            directional_cascades,
            "Directional cascades",
            Limits::free(1.0).within(Some(1.0), Some(bevy::pbr::MAX_CASCADES_PER_LIGHT as f64))
        );
        number!(
            rows,
            settings,
            max_directional_shadow_casters,
            "Directional shadow casters",
            Limits::free(1.0).within(Some(0.0), Some(bevy::pbr::MAX_DIRECTIONAL_LIGHTS as f64))
        );
        number!(
            rows,
            settings,
            max_point_shadow_casters,
            "Point shadow casters",
            Limits::free(1.0)
        );
        number!(
            rows,
            settings,
            max_spot_shadow_casters,
            "Spot shadow casters",
            Limits::free(1.0)
        );
        number!(
            rows,
            settings,
            shadow_depth_bias,
            "Shadow depth bias",
            Limits::free(0.005)
        );
        number!(
            rows,
            settings,
            shadow_normal_bias,
            "Shadow normal bias",
            Limits::free(0.1)
        );
        number!(
            rows,
            settings,
            shadow_budget_bytes,
            "Logical shadow byte ceiling",
            Limits::free(1024.0 * 1024.0)
                .within(Some(1.0), Some(u64::MAX as f64))
                .unit("bytes")
        );
        rows.note("This explicit Depth32 shadow-storage ceiling must cover the configured caster limits. It never changes map sizes, cascades, or caster limits automatically; adapter limits are reported separately.");
        number!(
            rows,
            settings,
            shadow_minimum_distance,
            "Shadow minimum distance",
            Limits::free(0.1).unit("m")
        );
        number!(
            rows,
            settings,
            shadow_first_cascade_far_bound,
            "First cascade far bound",
            Limits::free(1.0).unit("m")
        );
        number!(
            rows,
            settings,
            shadow_maximum_distance,
            "Maximum shadow distance",
            Limits::free(10.0).unit("m")
        );
        number!(
            rows,
            settings,
            shadow_cascade_overlap,
            "Cascade overlap",
            Limits::free(0.01)
        );
        number!(
            rows,
            settings,
            local_light_default_range,
            "Local-light default range",
            Limits::free(1.0).unit("m")
        );
        number!(
            rows,
            settings,
            local_shadow_map_near_z,
            "Local shadow near Z",
            Limits::free(0.01).unit("m")
        );
    }
    if rows.section("horizon_terrain_shadows", "Horizon terrain shadows", false) {
        rows.flag(
            "horizon_shadow_cache_enabled",
            "Draw terrain shadows into a shared image",
            settings.horizon_shadow_cache_enabled,
            change(|settings: &mut Quality, on| settings.horizon_shadow_cache_enabled = on),
        );
        number!(
            rows,
            settings,
            horizon_shadow_cache_sun_threshold_deg,
            "Redraw when the Sun has turned by",
            Limits::free(0.01)
                .within(Some(0.001), Some(179.0))
                .unit("°")
        );
        number!(
            rows,
            settings,
            horizon_march_steps,
            "Live march steps",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            horizon_cache_samples_per_axis,
            "Cache samples per axis",
            Limits::free(1.0).within(Some(1.0), Some(8.0))
        );
        rows.note("These are explicit terrain-shadow quality controls. Image use and sampling are never changed automatically by the platform or memory budget.");
    }
    if rows.section(
        "preview_lighting_and_dome_resolution",
        "Preview lighting and dome resolution",
        false,
    ) {
        rows.note("Preview illumination applies to editor helper lights. USD light intensity and exposure come from the composed scene.");
        number!(
            rows,
            settings,
            editor_preview_illuminance,
            "Editor preview illumination",
            Limits::free(1000.0).unit("lx")
        );
        number!(
            rows,
            settings,
            dome_cubemap_face_size,
            "Dome cubemap face size (power of two)",
            Limits::free(128.0)
                .within(Some(1.0), Some(4096.0))
                .unit("px")
        );
    }
    if rows.section("parametric_surfaces", "Parametric surfaces", false) {
        rows.note("NURBS tessellation controls mesh detail only; USD control nets, orders, and authored trim data remain authoritative.");
        number!(
            rows,
            settings,
            nurbs_surface_samples_per_control_span,
            "Samples per control span",
            Limits::free(1.0).within(Some(1.0), Some(64.0))
        );
        number!(
            rows,
            settings,
            nurbs_surface_minimum_subdivisions,
            "Surface minimum subdivisions",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            nurbs_surface_maximum_subdivisions,
            "Surface maximum subdivisions",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            nurbs_trim_curve_samples,
            "Trim-curve samples",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            nurbs_trim_minimum_subdivisions,
            "Trim minimum subdivisions",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            nurbs_trim_maximum_subdivisions,
            "Trim maximum subdivisions",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
    }
    if rows.section("primitive_meshes", "Primitive meshes", false) {
        rows.note("These settings control viewer tessellation for USD spheres, cylinders, cones, and capsules; USD dimensions remain authoritative.");
        number!(
            rows,
            settings,
            primitive_sphere_longitudes,
            "Sphere longitudes",
            Limits::free(1.0).within(Some(3.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            primitive_sphere_latitudes,
            "Sphere latitudes",
            Limits::free(1.0).within(Some(2.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            primitive_radial_segments,
            "Cylinder/cone radial segments",
            Limits::free(1.0).within(Some(3.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            primitive_capsule_longitudes,
            "Capsule longitudes",
            Limits::free(1.0).within(Some(3.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            primitive_capsule_latitudes,
            "Capsule latitudes",
            Limits::free(1.0).within(Some(2.0), Some(4096.0))
        );
    }
    if rows.section("curve_tubes", "Curve tubes", false) {
        rows.note("These settings control only the viewer tessellation of USD curve tubes; curve points, widths, and topology remain authored USD data.");
        number!(
            rows,
            settings,
            curve_samples_per_segment,
            "Samples per curve segment",
            Limits::free(1.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            curve_radial_segments,
            "Tube radial segments",
            Limits::free(1.0).within(Some(3.0), Some(4096.0))
        );
    }
    if rows.section("camera_look", "Camera look", false) {
        rows.note("These settings apply to scene cameras when USD does not author an environment bloom override.");
        rows.pick(
            "camera_tone_map",
            "Tone map",
            &settings.camera_tone_map,
            [
                (ToneMap::Linear, "Linear"),
                (ToneMap::TonyMcMapface, "TonyMcMapface"),
                (ToneMap::AgX, "AgX"),
                (ToneMap::AcesFitted, "ACES fitted"),
                (ToneMap::Reinhard, "Reinhard"),
            ]
            .map(|(tone_map, label)| (tone_map, label.to_owned())),
            change(|settings: &mut Quality, chosen| settings.camera_tone_map = chosen),
        );
        rows.pick(
            "camera_msaa",
            "Camera MSAA",
            &settings.camera_msaa,
            [
                (MsaaLevel::Off, "Off"),
                (MsaaLevel::X2, "2x"),
                (MsaaLevel::X4, "4x"),
            ]
            .map(|(msaa, label)| (msaa, label.to_owned())),
            change(|settings: &mut Quality, chosen| settings.camera_msaa = chosen),
        );
        crate::twin_settings::exposure_rows(rows, ctx);
        number!(
            rows,
            settings,
            camera_bloom_intensity,
            "Bloom intensity",
            Limits::free(0.01)
        );
        number!(
            rows,
            settings,
            camera_bloom_low_frequency_boost,
            "Bloom low-frequency boost",
            Limits::free(0.01)
        );
        rows.note("A positive bloom intensity enables HDR. An authored USD environment value wins over this default; no automatic quality downgrade is applied.");
    }
    if rows.section("presentation_recovery", "Presentation recovery", false) {
        rows.note("These are safety timings for render failures, not quality fallbacks. The renderer never changes quality automatically.");
        number!(
            rows,
            settings,
            render_failure_quiet_period_secs,
            "Failure quiet period",
            Limits::free(0.1)
                .within(Some(0.01), Some(settings.render_failure_give_up_after_secs))
                .unit("s")
        );
        number!(
            rows,
            settings,
            render_failure_give_up_after_secs,
            "Stop presentation after",
            Limits::free(0.5)
                .within(
                    Some(settings.render_failure_quiet_period_secs),
                    Some(3600.0)
                )
                .unit("s")
        );
    }
    if rows.section("terrain_mesh_cache", "Terrain mesh cache", false) {
        number!(
            rows,
            settings,
            terrain_mesh_cache_bytes,
            "Mesh-cache byte ceiling",
            Limits::free(16.0 * 1024.0 * 1024.0)
                .within(Some(1.0), Some(u64::MAX as f64))
                .unit("bytes")
        );
        rows.note("The cache evicts least-recently-used meshes at this explicit ceiling; terrain detail is not silently downgraded.");
    }
    if rows.section("terrain_derived_maps", "Terrain derived maps", false) {
        number!(
            rows,
            settings,
            terrain_derived_map_resolution,
            "Map resolution (power of two)",
            Limits::free(128.0)
                .within(Some(1.0), Some(4096.0))
                .unit("px/side")
        );
        number!(
            rows,
            settings,
            terrain_derived_ao_directions,
            "AO directions",
            Limits::free(1.0).within(Some(1.0), Some(64.0))
        );
        number!(
            rows,
            settings,
            terrain_derived_ao_steps,
            "AO steps per direction",
            Limits::free(1.0).within(Some(1.0), Some(64.0))
        );
        number!(
            rows,
            settings,
            terrain_derived_ao_radius_fraction,
            "AO radius fraction",
            Limits::free(0.01).within(Some(0.01), Some(1.0))
        );
        number!(
            rows,
            settings,
            terrain_derived_roughness_base,
            "Flat-ground roughness",
            Limits::free(0.01).within(Some(0.0), Some(1.0))
        );
        number!(
            rows,
            settings,
            terrain_derived_roughness_saturation_radians,
            "Roughness saturation slope",
            Limits::free(0.01)
                .within(Some(0.01), Some(std::f32::consts::FRAC_PI_2 as f64))
                .unit("rad")
        );
        number!(
            rows,
            settings,
            terrain_derived_texture_anisotropy,
            "Derived-texture anisotropy",
            Limits::free(1.0).within(Some(1.0), Some(16.0))
        );
        rows.note("These settings control the baked terrain roughness, ambient-occlusion, normal textures, and filtering. Changes rebake off-thread and keep the previous maps visible until ready.");
    }
    if rows.section("terrain_rocks", "Terrain rocks", false) {
        number!(
            rows,
            settings,
            terrain_rock_max_instances,
            "Maximum rock instances",
            Limits::free(128.0).within(Some(1.0), Some(1_000_000.0))
        );
        number!(
            rows,
            settings,
            terrain_rock_mesh_buckets,
            "Rock size buckets",
            Limits::free(1.0).within(Some(2.0), Some(64.0))
        );
        number!(
            rows,
            settings,
            terrain_rock_mesh_cube_count,
            "Boxes per rock mesh",
            Limits::free(1.0).within(Some(1.0), Some(64.0))
        );
        number!(
            rows,
            settings,
            terrain_rock_lod_start_distance,
            "Rock LOD start",
            Limits::free(10.0)
                .within(Some(0.0), Some(100_000.0))
                .unit("m")
        );
        number!(
            rows,
            settings,
            terrain_rock_lod_fade_distance,
            "Rock LOD fade",
            Limits::free(10.0)
                .within(Some(0.1), Some(100_000.0))
                .unit("m")
        );
        rows.note("The instance limit is explicit: authored density is never silently reduced by a hidden renderer cap. Mesh detail and native visibility distances are Graphics settings.");
    }
    if rows.section("terrain_lod", "Terrain LOD", false) {
        number!(
            rows,
            settings,
            terrain_lod_tile_resolution,
            "Streamed tile resolution",
            Limits::free(2.0).within(Some(3.0), Some(4097.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_cinematic_resolution,
            "Cinematic tile resolution",
            Limits::free(2.0).within(Some(3.0), Some(4097.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_pixel_error,
            "Screen error",
            Limits::free(0.1).within(Some(0.1), Some(32.0)).unit("px")
        );
        number!(
            rows,
            settings,
            terrain_lod_max_depth,
            "Max depth",
            Limits::free(1.0).within(Some(1.0), Some(20.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_probe_resolution,
            "Error probe resolution",
            Limits::free(2.0).within(Some(3.0), Some(257.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_bakes_per_frame,
            "Bakes per frame",
            Limits::free(1.0).within(Some(1.0), Some(256.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_max_inflight_bakes,
            "In-flight bakes",
            Limits::free(1.0).within(Some(1.0), Some(512.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_tile_budget,
            "Selected tile budget",
            Limits::free(16.0).within(Some(1.0), Some(8192.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_cover_edits_per_frame,
            "Cover edits per frame",
            Limits::free(4.0).within(Some(1.0), Some(4096.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_hysteresis_ratio,
            "LOD hysteresis ratio",
            Limits::free(0.01).within(Some(1.01), Some(4.0))
        );
        number!(
            rows,
            settings,
            terrain_lod_morph_start_ratio,
            "Geomorph start ratio",
            Limits::free(0.01).within(Some(0.0), Some(0.99))
        );
        rows.note("These are explicit terrain rendering controls. A custom value is applied as authored; the renderer does not silently choose a lower preset.");
    }
}

/// Why the renderer keeps its last quality. Values that depend on each other are
/// edited one after another, so an unusable combination stays in the panel.
fn rejection(settings: &Quality, ctx: &PanelCtx) -> Option<String> {
    if let Err(reason) = settings.validate() {
        return Some(reason.to_owned());
    }
    let capabilities = ctx
        .resource::<lunco_render_recovery::RenderCapabilities>()
        .filter(|capabilities| capabilities.is_ready())?;
    lunco_render_recovery::validate_profile_for_capabilities(settings.profile(), capabilities).err()
}

fn viewer_rows(rows: &mut Rows, ctx: &PanelCtx) {
    use lunco_render::{CommunicationLineSettings, CommunicationLines, PartMergeSettings};
    use lunco_settings::TerrainSettings;
    if rows.section("viewer", "Scene view", true) {
        if let Some(settings) = ctx.resource::<CommunicationLineSettings>() {
            rows.hint("Beams between connected communication endpoints. The setting affects only this viewer.")
                .pick(
                    "communication_lines",
                    "Communication lines",
                    &settings.lines,
                    [
                        (CommunicationLines::SceneDefault, "As the scene".to_owned()),
                        (CommunicationLines::Shown, "Show".to_owned()),
                        (CommunicationLines::Hidden, "Hide".to_owned()),
                    ],
                    change(|settings: &mut CommunicationLineSettings, lines| settings.lines = lines),
                );
        }
        if let Some(settings) = ctx.resource::<PartMergeSettings>() {
            rows.hint("Parts that do not move against each other are drawn as one piece, which is much faster. Selecting and editing single parts works as before. The setting affects only this viewer.")
                .flag(
                    "merge_parts",
                    "Draw still parts together",
                    settings.enabled,
                    change(|settings: &mut PartMergeSettings, enabled| settings.enabled = enabled),
                );
        }
        let Some(terrain) = ctx.resource::<TerrainSettings>() else {
            return;
        };
        rows.hint("Distance around each active terrain camera that requests the finest available terrain geometry.")
            .number(
                "visual_detail_radius_m",
                "Camera detail radius",
                terrain.visual_detail_radius_m,
                Limits::range(5.0, 200.0).unit("m"),
                change(|terrain: &mut TerrainSettings, value| terrain.visual_detail_radius_m = value),
            );
        rows.hint("Extra distance that keeps already-refined tiles resident while the camera moves away, preventing fine-to-coarse-to-fine flicker.")
            .number(
                "visual_detail_hysteresis_m",
                "Camera detail retention",
                terrain.visual_detail_hysteresis_m,
                Limits::range(0.0, 200.0).unit("m"),
                change(|terrain: &mut TerrainSettings, value| terrain.visual_detail_hysteresis_m = value),
            );
        rows.hint("How far ahead of a moving camera terrain detail is prepared, in seconds of its present motion. Zero prepares only around the camera.")
            .number(
                "visual_lead_time_s",
                "Prepare ahead of moving cameras",
                terrain.visual_lead_time_s,
                Limits::range(0.0, 10.0).unit("s"),
                change(|terrain: &mut TerrainSettings, value| terrain.visual_lead_time_s = value),
            );
        rows.hint("Live progress and warnings remain visible when this is off.")
            .flag(
                "show_streaming_events",
                "Record terrain streaming in Recent Events",
                terrain.show_streaming_events,
                change(|terrain: &mut TerrainSettings, on| terrain.show_streaming_events = on),
            );
    }
}
