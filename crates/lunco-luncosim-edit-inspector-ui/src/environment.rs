//! Data of the Environment panel: scene light, animation transport, camera
//! exposure, terrain diagnostic and obstacle field.
//!
//! `assets/ui/environment.html` shows the `sandbox_environment` namespace that
//! [`publish_environment`] fills. Its controls edit the application form of the
//! same name, and the `runtime_ui` action policy turns an edit into
//! `SetEnvironmentLight`, `ControlAnimation`, `SetTerrainOverlay` or
//! `EditObstacleField`. The values are live, so the producer runs at the exposure
//! cadence and only while the panel is visible.

use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_luncosim_edit_inspector_core::InspectorView;
use lunco_obstacle_field::{ObstacleFieldSpec, spec::Pattern};
use lunco_terrain_surface::{TransferFn, overlay::TerrainOverlayParams};
use lunco_time::{AnimationPreview, Playback, TransportMode};
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

/// Panel id, exposure namespace and form id.
const ENVIRONMENT: &str = "sandbox_environment";
/// End of the slope legend, in degrees.
const LEGEND_END_DEG: f32 = 45.0;
/// Colours the slope legend is drawn from.
const LEGEND_STOPS: u8 = 24;
/// Length of the time slider while no animation gives the timeline an end, in
/// seconds.
const OPEN_TIMELINE_SECS: f64 = 120.0;

fn environment_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(ENVIRONMENT)))
}

/// The colours the terrain diagnostic gives slopes, as a CSS gradient. They come
/// from the transfer the shader runs, so the legend and the ground agree.
fn slope_legend(overlay: &TerrainOverlayParams) -> String {
    let hazard = TransferFn::SlopeHazard {
        safe_rad: overlay.safe_deg.to_radians(),
        cliff_rad: overlay.cliff_deg.to_radians(),
    };
    let stops: Vec<String> = (0..=LEGEND_STOPS)
        .map(|stop| {
            let at = f32::from(stop) / f32::from(LEGEND_STOPS);
            let color = hazard.sample((at * LEGEND_END_DEG).to_radians());
            let part = |index: usize| (color[index] * 255.0).round();
            format!(
                "rgb({}, {}, {}) {:.1}%",
                part(0),
                part(1),
                part(2),
                at * 100.0
            )
        })
        .collect();
    format!("linear-gradient(90deg, {})", stops.join(", "))
}

/// A value the engine derived, without the noise of its last `f32` digits.
fn derived(value: f32) -> String {
    ((f64::from(value) * 1000.0).round() / 1000.0 + 0.0).to_string()
}

fn vector(values: [f32; 3]) -> String {
    values.map(|value| value.to_string()).join(" ")
}

fn pattern_options() -> ExposureValue {
    let row = |key: &str, label: &str| {
        ExposureValue::Map(vec![
            ("key".to_owned(), key.into()),
            ("label".to_owned(), label.into()),
        ])
    };
    ExposureValue::Array(vec![
        row("Uniform", "Uniform"),
        row("PoissonDisk", "Poisson disk"),
        row("Clustered", "Clustered"),
    ])
}

fn publish_environment(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    view: Res<InspectorView>,
    preview: Option<Res<AnimationPreview>>,
    playbacks: Query<&Playback>,
    overlay: Option<Res<TerrainOverlayParams>>,
    obstacles: Option<Res<ObstacleFieldSpec>>,
) {
    exposures.retain_across_scenes(ENVIRONMENT);
    let mut surface = exposures.writer(ENVIRONMENT);
    let mut fields: Vec<(&str, String)> = Vec::new();

    surface.property("has_sun", view.sun.is_some());
    surface.property(
        "has_shadow_range",
        view.sun
            .as_ref()
            .is_some_and(|sun| sun.shadow_first.is_some()),
    );
    if let Some(sun) = &view.sun {
        surface.property("sun", sun.name.clone());
        fields.extend([
            ("sun_yaw", derived(sun.yaw_deg)),
            ("sun_pitch", derived(sun.pitch_deg)),
            ("illuminance", sun.illuminance.to_string()),
            ("sun_color", vector(sun.rgb)),
            ("shadow_maps_enabled", sun.shadow_maps_enabled.to_string()),
        ]);
        if let (Some(first), Some(last)) = (sun.shadow_first, sun.shadow_max) {
            fields.push(("shadow_first_cascade_bound", derived(first)));
            fields.push(("shadow_max_distance", derived(last)));
        }
    }
    surface.property("has_ambient", view.ambient_brightness.is_some());
    if let Some(ambient) = view.ambient_brightness {
        // An ambient light of zero may have a sign.
        fields.push(("ambient_brightness", (ambient + 0.0).to_string()));
    }
    surface.property("has_earthshine", view.earthshine_lux.is_some());
    if let Some(lux) = view.earthshine_lux {
        surface.property(
            "earthshine",
            format!(
                "{lux:.1} lx ({:.0}% of full Earth)",
                100.0 * lux / lunco_environment::FULL_EARTH_EARTHSHINE_LUX
            ),
        );
    }
    surface.property("has_exposure", view.exposure_ev100.is_some());
    if let Some(exposure) = view.exposure_ev100 {
        fields.push(("exposure_ev100", exposure.to_string()));
    }
    surface.property("has_bloom", view.bloom_intensity.is_some());
    if let Some(bloom) = view.bloom_intensity {
        fields.push(("bloom_intensity", bloom.to_string()));
    }

    let playback = preview.and_then(|preview| playbacks.get(preview.domain).ok());
    surface.property("has_animation", playback.is_some());
    if let Some(playback) = playback {
        let (start, end) = if playback.bounded() {
            (playback.start, playback.end)
        } else {
            (0.0, OPEN_TIMELINE_SECS)
        };
        surface.property("playing", matches!(playback.mode, TransportMode::Playing));
        surface.property("time_start", start.to_string());
        surface.property("time_end", end.to_string());
        fields.push(("seek_secs", format!("{:.2}", playback.head)));
        fields.push(("rate", playback.rate.to_string()));
    }

    let overlay = overlay.as_deref();
    surface.property("has_overlay", overlay.is_some());
    surface.property(
        "overlay",
        match overlay {
            Some(overlay) if overlay.enabled && overlay.lod_depth => "lod",
            Some(overlay) if overlay.enabled => "slope",
            _ => "off",
        },
    );
    if let Some(overlay) = overlay {
        surface.property("legend", slope_legend(overlay));
        fields.extend([
            ("enabled", overlay.enabled.to_string()),
            ("lod_depth", overlay.lod_depth.to_string()),
            ("opacity", overlay.opacity.to_string()),
            ("safe_deg", overlay.safe_deg.to_string()),
            ("cliff_deg", overlay.cliff_deg.to_string()),
        ]);
    }

    let obstacles = obstacles.as_deref();
    surface.property("has_obstacles", obstacles.is_some());
    if let Some(spec) = obstacles {
        let pattern = match spec.pattern {
            Pattern::Uniform => "Uniform",
            Pattern::PoissonDisk { min_spacing } => {
                fields.push(("pattern.min_spacing", min_spacing.to_string()));
                "PoissonDisk"
            }
            Pattern::Clustered { clusters, spread } => {
                fields.push(("pattern.clusters", clusters.to_string()));
                fields.push(("pattern.spread", spread.to_string()));
                "Clustered"
            }
        };
        surface.property("pattern", pattern);
        surface.property("pattern_options", pattern_options());
        surface.property("seed", spec.seed.to_string());
        let (craters, rocks) = (&spec.craters, &spec.rocks);
        fields.extend([
            ("pattern", pattern.to_owned()),
            ("region_half_extent", spec.region_half_extent.to_string()),
            ("grid_resolution", spec.grid_resolution.to_string()),
            ("craters.enabled", craters.enabled.to_string()),
            ("craters.density", craters.density.to_string()),
            ("craters.depth_ratio", craters.depth_ratio.to_string()),
            (
                "craters.rim_height_ratio",
                craters.rim_height_ratio.to_string(),
            ),
            ("craters.size.min", craters.size.min.to_string()),
            ("craters.size.mode", craters.size.mode.to_string()),
            ("craters.size.max", craters.size.max.to_string()),
            ("rocks.enabled", rocks.enabled.to_string()),
            ("rocks.density", rocks.density.to_string()),
            ("rocks.size.min", rocks.size.min.to_string()),
            ("rocks.size.mode", rocks.size.mode.to_string()),
            ("rocks.size.max", rocks.size.max.to_string()),
            ("rocks.dynamic_fraction", rocks.dynamic_fraction.to_string()),
        ]);
    }
    surface.visible(true);
    forms.follow_application(ENVIRONMENT, fields);
}

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    lunco_ui::RuntimeUiCapabilities::provide(app, "scene-editor");
    app.init_scene_resource::<EngineExposures>();
    app.init_resource::<RuntimeUiForms>();
    let period = std::time::Duration::from_secs_f32(1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ);
    app.add_systems(
        Update,
        publish_environment
            .in_set(lunco_workbench_core::view_model::ViewModelSet)
            .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
            .run_if(environment_visible)
            .run_if(bevy::time::common_conditions::on_real_timer(period)),
    );
}
