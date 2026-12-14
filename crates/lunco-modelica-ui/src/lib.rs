//! Modelica workbench UI and application facade.
//!
//! The document/runtime integration lives in `lunco_modelica_core`; the
//! headless compiler is `lunco_modelica_compiler`, and stateful solver workers
//! live in `lunco_modelica_worker`. This package owns only the egui/workbench
//! integration and application facade.

pub use lunco_modelica_core::*;

#[cfg(feature = "ui")]
pub mod ui;

#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
mod native_library;

#[cfg(feature = "ui")]
use bevy::prelude::*;
#[cfg(feature = "ui")]
use lunco_modelica_ast::pretty;

#[cfg(feature = "ui")]
/// Modelica panels, document presentation, and shared visualization. The host
/// installs ModelicaCorePlugin and ModelicaExecutionPlugin before this plugin.
#[derive(Default)]
pub struct ModelicaPlugin;

#[cfg(feature = "ui")]
impl Plugin for ModelicaPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(target_arch = "wasm32"))]
        if !app.is_plugin_added::<native_library::NativeLibraryIndexerPlugin>() {
            app.add_plugins(native_library::NativeLibraryIndexerPlugin);
        }
        if !app.is_plugin_added::<lunco_modelica_api::edit::ModelicaApiEditPlugin>() {
            app.add_plugins(lunco_modelica_api::edit::ModelicaApiEditPlugin);
        }
        if !app.is_plugin_added::<lunco_modelica_api::ModelicaApiQueriesPlugin>() {
            app.add_plugins(lunco_modelica_api::ModelicaApiQueriesPlugin);
        }
        if !app.is_plugin_added::<lunco_viz::LuncoVizPlugin>() {
            app.add_plugins(lunco_viz::LuncoVizPlugin);
        }
        #[cfg(feature = "scripting")]
        if !app.is_plugin_added::<lunco_scripting_rhai_runtime::LunCoScriptingRhaiRuntimePlugin>() {
            app.add_plugins(lunco_scripting_rhai_runtime::LunCoScriptingRhaiRuntimePlugin);
        }
        #[cfg(feature = "scripting")]
        if !app.is_plugin_added::<lunco_scripting_rhai::LunCoScriptingRhaiPlugin>() {
            app.add_plugins(lunco_scripting_rhai::LunCoScriptingRhaiPlugin);
        }

        app.add_plugins(ui::ModelicaUiPlugin);
        app.add_plugins(lunco_doc_bevy::ViewSyncPlugin);

        app.init_resource::<lunco_twin::DocumentKindRegistry>();
        app.world_mut()
            .resource_mut::<lunco_twin::DocumentKindRegistry>()
            .register(
                lunco_twin::DocumentKindId::new("modelica"),
                lunco_twin::DocumentKindMeta {
                    display_name: "Modelica Model".into(),
                    extensions: vec!["mo"],
                    can_create_new: true,
                    default_filename: Some("NewModel.mo"),
                    uri_scheme: Some("modelica"),
                    manifest_section: Some("modelica"),
                },
            );
        pretty::set_options(pretty::PrettyOptions::tabs());

        // The frame-time probe is an opt-in diagnostic: its schedule-boundary
        // timers exist only when `LUNCO_FRAME_PROBE` is set at startup.
        if std::env::var_os("LUNCO_FRAME_PROBE").is_some() {
            app.init_resource::<FrameTimeProbe>();
            app.add_systems(First, frame_time_probe_start);
            app.add_systems(PreUpdate, frame_time_probe_pre_update_end);
            app.add_systems(Update, frame_time_probe_update_end);
            app.add_systems(PostUpdate, frame_time_probe_post_update_end);
            app.add_systems(Last, frame_time_probe_end.after(sim_focus_pace));
        }
        app.add_systems(Last, sim_focus_pace);
    }
}

#[cfg(feature = "ui")]
/// One-call bundle for standalone lunica and embedded Modelica workspaces.
#[derive(Default)]
pub struct ModelicaWorkbenchPlugin;

#[cfg(feature = "ui")]
impl Plugin for ModelicaWorkbenchPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_workbench::WorkbenchPlugin>() {
            app.add_plugins(lunco_workbench::WorkbenchPlugin);
        }
        if !app.is_plugin_added::<lunco_workbench_guided_ui::GuidedOverlayPlugin>() {
            app.add_plugins(lunco_workbench_guided_ui::GuidedOverlayPlugin);
        }
        if !app.is_plugin_added::<lunco_workbench_browser::TwinBrowserPlugin>() {
            app.add_plugins(lunco_workbench_browser::TwinBrowserPlugin);
        }
        app.add_plugins(ModelicaPlugin);

        #[cfg(target_arch = "wasm32")]
        {
            app.add_plugins(ui::wasm_clipboard::WasmClipboardPlugin);
            app.add_plugins(ui::wasm_autosave::WasmAutosavePlugin);
        }

        app.add_plugins(ui::model_share::ModelSharePlugin);

        #[cfg(target_arch = "wasm32")]
        lunco_modelica_execution::worker_transport::register_worker_url(
            "./worker/worker_bootstrap.js",
        );
    }
}

/// Window cadence of an unfocused workbench with live simulation or
/// preparation: a presentation rate, independent of the simulation step rate.
#[cfg(feature = "ui")]
const UNFOCUSED_REALTIME_PRESENTATION_HZ: f64 = 60.0;

#[cfg(feature = "ui")]
fn sim_focus_pace(
    settings: Option<ResMut<bevy::winit::WinitSettings>>,
    pending: Option<Res<lunco_modelica_runner::PendingHandles>>,
    models: Query<&lunco_modelica_runtime::ModelicaModel>,
    execution_mode: Option<Res<lunco_core_runtime::SimulationExecutionMode>>,
    pacing_demand: Option<Res<lunco_core_runtime::FramePacingDemand>>,
    twin_opens: Option<Res<lunco_workspace::open::PendingTwinOpens>>,
    progress: Option<Res<lunco_core_runtime::SimulationProgress>>,
    faults: Option<Res<lunco_core::RuntimeFaults>>,
    windows: Query<&bevy::window::Window, With<bevy::window::PrimaryWindow>>,
    mut idle: Local<Option<bevy::winit::UpdateMode>>,
    mut reported: Local<
        Option<(
            Option<bool>,
            bevy::winit::UpdateMode,
            bevy::winit::UpdateMode,
        )>,
    >,
) {
    let Some(mut settings) = settings else { return };
    if idle.is_none() {
        *idle = Some(settings.unfocused_mode);
    }
    let sim_active = pending.map(|p| !p.0.is_empty()).unwrap_or(false)
        || models.iter().any(|m| !m.paused && m.is_compiled);
    let max_speed = execution_mode
        .is_some_and(|mode| *mode == lunco_core_runtime::SimulationExecutionMode::MaxSpeed);
    let (realtime_demand, continuous_demand) = pacing_demand.map_or((false, false), |demand| {
        (demand.realtime_wanted(), demand.continuous_wanted())
    });
    let preparation_active = twin_opens.is_some_and(|opens| opens.is_pending())
        || !faults.is_some_and(|faults| faults.active())
            && progress.is_some_and(|progress| progress.is_held());
    let idle_mode = idle.expect("snapshot set above");
    let desired = if max_speed || continuous_demand {
        bevy::winit::UpdateMode::Continuous
    } else if (sim_active || realtime_demand || preparation_active)
        && !matches!(idle_mode, bevy::winit::UpdateMode::Continuous)
    {
        // Unfocused simulation, preparation and animation need a host cadence,
        // but `Continuous` turns them into an unbounded max-speed loop as soon
        // as the compositor stops pacing the window. Keep them at the fixed
        // realtime cadence so one Twin cannot starve the desktop or other
        // Twin windows. Focused rendering follows the focused presentation mode.
        bevy::winit::UpdateMode::reactive(std::time::Duration::from_secs_f64(
            1.0 / UNFOCUSED_REALTIME_PRESENTATION_HZ,
        ))
    } else {
        idle_mode
    };
    if settings.unfocused_mode != desired {
        settings.unfocused_mode = desired;
    }
    let snapshot = (
        windows.single().ok().map(|window| window.focused),
        settings.focused_mode,
        settings.unfocused_mode,
    );
    if reported.as_ref() != Some(&snapshot) {
        bevy::log::info!(focused = ?snapshot.0,
            focused_mode = ?snapshot.1, unfocused_mode = ?snapshot.2,
            "[pacing] host frame policy changed");
        *reported = Some(snapshot);
    }
}

#[cfg(feature = "ui")]
fn frame_time_probe_start(mut probe: ResMut<FrameTimeProbe>) {
    let now = web_time::Instant::now();
    probe.frame_start = Some(now);
    probe.pre_update_start = Some(now);
}

#[cfg(feature = "ui")]
fn frame_time_probe_pre_update_end(mut probe: ResMut<FrameTimeProbe>) {
    let now = web_time::Instant::now();
    probe.pre_update_ms = probe
        .pre_update_start
        .map(|t| now.duration_since(t).as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    probe.update_start = Some(now);
}

#[cfg(feature = "ui")]
fn frame_time_probe_update_end(mut probe: ResMut<FrameTimeProbe>) {
    let now = web_time::Instant::now();
    probe.update_ms = probe
        .update_start
        .map(|t| now.duration_since(t).as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    probe.post_update_start = Some(now);
}

#[cfg(feature = "ui")]
fn frame_time_probe_post_update_end(mut probe: ResMut<FrameTimeProbe>) {
    let now = web_time::Instant::now();
    probe.post_update_ms = probe
        .post_update_start
        .map(|t| now.duration_since(t).as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    probe.last_start = Some(now);
}

#[cfg(feature = "ui")]
fn frame_time_probe_end(mut probe: ResMut<FrameTimeProbe>) {
    let now = web_time::Instant::now();
    let last_ms = probe
        .last_start
        .map(|t| now.duration_since(t).as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let Some(start) = probe.frame_start else {
        return;
    };
    let dt_ms = now.duration_since(start).as_secs_f64() * 1000.0;
    let in_window = probe
        .last_edit
        .map(|t| t.elapsed().as_secs_f64() < 5.0)
        .unwrap_or(false);
    if dt_ms > 30.0 || in_window {
        bevy::log::info!(
            "[FrameTimeProbe] total={dt_ms:.0}ms pre={:.0} update={:.0} post={:.0} last={last_ms:.0}{}",
            probe.pre_update_ms,
            probe.update_ms,
            probe.post_update_ms,
            if in_window { " (post-edit window)" } else { "" }
        );
    }
    probe.frame_start = None;
}

#[cfg(feature = "ui")]
/// Shared frame-time diagnostic used by the Modelica editor to mark edits.
#[derive(Resource, Default)]
pub struct FrameTimeProbe {
    frame_start: Option<web_time::Instant>,
    pre_update_start: Option<web_time::Instant>,
    update_start: Option<web_time::Instant>,
    post_update_start: Option<web_time::Instant>,
    last_start: Option<web_time::Instant>,
    pre_update_ms: f64,
    update_ms: f64,
    post_update_ms: f64,
    last_edit: Option<web_time::Instant>,
}

#[cfg(feature = "ui")]
/// Mark the next few frames as following a document edit.
pub fn frame_time_probe_stamp_edit(world: &mut World) {
    if let Some(mut probe) = world.get_resource_mut::<FrameTimeProbe>() {
        probe.last_edit = Some(web_time::Instant::now());
    }
}
