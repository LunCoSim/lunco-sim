//! Reusable performance diagnostics and status-bar HUD state.
//!
//! The capability is separate from the concrete Workbench shell so physics
//! bridges, status renderers, and other hosts can consume the same resources
//! and command without depending on the shell implementation.

//! Performance HUD for the status bar.
//!
//! Off by default. Persisted via `lunco-settings` (one shared
//! shared LunCoSim settings file so the user's choice survives restarts.
//! Three ways to flip it:
//!
//! - **HUD menu** — `View ▸ HUDs ▸ Built-in HUDs`.
//! - **Typed command** — [`TogglePerfHud`] over the API/script bus.
//! - **Direct mutation** — write to [`PerfHudSettings::enabled`].
//!
//! Live render, physics and Modelica samples live on a separate
//! [`PerfStats`] resource — those don't belong in persistable
//! settings. The status bar reads from `PerfStats` for the numbers
//! and from `PerfHudSettings.enabled` for visibility.
//!
//! The domain owners publish typed health snapshots through the shared
//! `engine-health` exposure. This adapter copies those measurements; the
//! workbench renders them without depending on solver implementations.

use bevy::diagnostic::{FrameTimeDiagnosticsPlugin, SystemInformationDiagnosticsPlugin};
use bevy::prelude::*;
use lunco_core::{AppSceneExt, Command, SceneResource, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_settings::{AppSettingsExt, SettingsSection};
use serde::{Deserialize, Serialize};

/// Persisted user preference for the perf HUD. Stored under the
/// `"perf_hud"` key of `settings.json`.
#[derive(Resource, Serialize, Deserialize, Default, Clone, Copy, PartialEq, Debug)]
pub struct PerfHudSettings {
    /// Whether the HUD shows in the status bar.
    #[serde(default)]
    pub enabled: Option<bool>,
}

impl SettingsSection for PerfHudSettings {
    const KEY: &'static str = "perf_hud";
}

/// Live, per-frame perf samples. Not persisted — these are reset
/// when the HUD is disabled and resampled while it's on.
#[derive(Resource, Default, Debug, Clone)]
pub struct PerfStats {
    /// Smoothed FPS from Bevy's `FrameTimeDiagnosticsPlugin`.
    pub fps: f32,
    /// Smoothed frame time in milliseconds.
    pub frame_ms: f32,
    /// Achieved physics step rate: completed steps per wall-clock second.
    /// `None` when no physics-aware plugin is publishing.
    pub physics_hz: Option<f32>,
    /// Wall-clock cost of the avian physics step, ms. `None` when no
    /// physics-aware plugin is publishing.
    pub physics_ms: Option<f32>,
    /// Total Modelica worker service time per physics tick, averaged over the health window.
    pub modelica_ms_per_physics_step: Option<f64>,
    /// Largest per-instance mean worker service time in the same wall-clock window.
    pub modelica_worker_step_ms: Option<f64>,
    /// Resident process memory in GiB; `None` where it cannot be measured.
    pub process_memory_gib: Option<f64>,
    /// GPU memory reserved by the renderer in GiB; `None` where the graphics
    /// backend reports no allocator data.
    pub gpu_memory_gib: Option<f64>,
}

impl SceneResource for PerfStats {
    fn clear_scene(&mut self) {
        // Render/physics health belongs to the application; Modelica samples
        // belong to the retired scene's participant cohort.
        self.modelica_ms_per_physics_step = None;
        self.modelica_worker_step_ms = None;
    }
}

/// Flip the perf HUD on/off. Persisted via `lunco-settings`.
#[Command(default, window)]
pub struct TogglePerfHud {
    /// `true` enables the HUD; `false` hides it.
    pub enabled: bool,
}

#[on_command(TogglePerfHud)]
fn on_toggle_perf_hud(trigger: On<TogglePerfHud>, mut settings: ResMut<PerfHudSettings>) {
    let new = Some(trigger.event().enabled);
    if settings.enabled != new {
        settings.enabled = new;
    }
}

register_commands!(on_toggle_perf_hud,);

fn exposure_number(exposures: Option<&EngineExposures>, property: &str) -> Option<f64> {
    exposures?
        .surfaces
        .get("engine-health")?
        .properties
        .get(property)
        .and_then(|value| match value {
            ExposureValue::Number(value) => Some(*value),
            _ => None,
        })
}

/// Copy the common engine-health publication into the UI-facing view model.
///
/// The UI owns this small adapter, but it is not a second producer: the
/// runtime publishes typed snapshots once, the exposure layer commits the
/// `engine-health` capability, and every HUD surface reads that boundary.
fn sync_perf_stats(
    exposures: Option<Res<EngineExposures>>,
    settings: Res<PerfHudSettings>,
    mut stats: ResMut<PerfStats>,
) {
    if !settings.enabled.unwrap_or(false) {
        if stats.fps != 0.0
            || stats.frame_ms != 0.0
            || stats.physics_hz.is_some()
            || stats.physics_ms.is_some()
            || stats.modelica_ms_per_physics_step.is_some()
            || stats.modelica_worker_step_ms.is_some()
            || stats.process_memory_gib.is_some()
            || stats.gpu_memory_gib.is_some()
        {
            *stats = PerfStats::default();
        }
        return;
    }
    stats.fps = exposure_number(exposures.as_deref(), "fps").unwrap_or_default() as f32;
    stats.frame_ms =
        exposure_number(exposures.as_deref(), "frame_time_ms").unwrap_or_default() as f32;
    stats.physics_hz =
        exposure_number(exposures.as_deref(), "physics_fps").map(|value| value as f32);
    stats.physics_ms =
        exposure_number(exposures.as_deref(), "physics_step_ms").map(|value| value as f32);
    stats.modelica_ms_per_physics_step =
        exposure_number(exposures.as_deref(), "modelica_worker_ms_per_physics_step");
    stats.modelica_worker_step_ms =
        exposure_number(exposures.as_deref(), "modelica_worker_step_ms");
    stats.process_memory_gib = exposure_number(exposures.as_deref(), "process_memory_gib");
    stats.gpu_memory_gib = exposure_number(exposures.as_deref(), "gpu_memory_gib");
}

/// Register the HUD at its preference owner.
fn register_hud_menu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<lunco_workbench_core::WorkbenchMenuRegistry>()
    else {
        return;
    };
    menus.register_hud_menu(lunco_workbench_core::HudMenuGroup::BuiltIn, |menu, ctx| {
        let Some(settings) = ctx.resource::<PerfHudSettings>().copied() else {
            return;
        };
        let visibility = lunco_workbench_core::HudVisibility {
            enabled: settings.enabled.unwrap_or(false),
            available: true,
        };
        menu.hud(
            "performance",
            "Performance HUD",
            visibility,
            settings.enabled,
            move |ctx, enabled| {
                ctx.set_resource(PerfHudSettings {
                    enabled,
                    ..settings
                });
            },
        );
    });
}

fn set_all_visibility(
    event: On<lunco_workbench_core::SetAllHudVisibility>,
    mut settings: ResMut<PerfHudSettings>,
) {
    if settings.enabled != Some(event.0) {
        settings.enabled = Some(event.0);
    }
}

/// Adds [`PerfStats`] (live view samples), [`PerfHudSettings`] (persisted
/// pref via `lunco-settings`), the [`TogglePerfHud`] command, Bevy's
/// frame-time and system-information diagnostics, and the HUD-menu row.
/// Idempotent.
///
/// `FrameTimeDiagnosticsPlugin` is registered unconditionally so toggling the
/// HUD works immediately. The HUD does not independently sample or publish
/// diagnostics; it only copies the shared `engine-health` exposure.
pub struct PerfHudPlugin;

impl Plugin for PerfHudPlugin {
    fn build(&self, app: &mut App) {
        app.register_settings_section::<PerfHudSettings>();
        app.init_scene_resource::<PerfStats>();
        // Frame diagnostics are the raw source retained by Bevy. The runtime
        // snapshot publisher consumes them once for all application surfaces.
        if !app.is_plugin_added::<FrameTimeDiagnosticsPlugin>() {
            // Deep enough for the sparkline — this IS the sparkline's buffer now.
            app.add_plugins(FrameTimeDiagnosticsPlugin::new(
                lunco_core_runtime::ENGINE_HEALTH_HISTORY_LEN,
            ));
        }
        // Process memory for the same snapshot. Bevy samples it on a background
        // task; targets without sysinfo support publish nothing.
        if !app.is_plugin_added::<SystemInformationDiagnosticsPlugin>() {
            app.add_plugins(SystemInformationDiagnosticsPlugin);
        }
        app.add_systems(
            PostUpdate,
            sync_perf_stats.in_set(lunco_core::RuntimeCycleSet::Ui),
        );
        app.add_systems(Startup, register_hud_menu)
            .add_observer(set_all_visibility);
        register_all_commands(app);
    }
}
