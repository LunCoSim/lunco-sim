//! Interactive UI shell for the LunCoSim application.
//!
//! This crate owns application-specific presentation and editor composition:
//! egui workbench panels, the interactive USD viewport, Rhai-contributed
//! application menus, and windowed-only update surface. The simulator core does not depend on these
//! modules, so editing the UI does not rebuild the headless application runtime.

mod application;
mod camera;
#[cfg(not(target_family = "wasm"))]
mod debug_console;
#[cfg(all(feature = "package-icons", any(target_os = "linux", test)))]
mod desktop_launcher;
mod frame_schedules;
#[cfg(not(target_arch = "wasm32"))]
mod native_simulation_host;
#[cfg(feature = "api-transport")]
mod offscreen;
mod render_settings;
mod render_shutdown;
mod save_scenario;
mod ui;
#[cfg(all(feature = "networking", not(target_family = "wasm")))]
mod url_scheme;
mod viewport_readiness;

pub use application::run_gui;
#[cfg(windows)]
pub use debug_console::initialize_windows_console;
#[cfg(feature = "api-transport")]
pub use offscreen::LunCoSimOffscreenPlugin;
pub(crate) use save_scenario::SaveScenario;
#[cfg(feature = "package-icons")]
pub use ui::WindowIconBytes;
pub use ui::{InitialScenePath, LunCoSimUiConfig, LunCoSimUiPlugin, add_runtime_ui_layer};

/// Rasterized 64x64 RGBA bytes for the packaged native LunCoSim window icon.
#[cfg(feature = "package-icons")]
pub fn window_icon_bytes() -> &'static [u8] {
    include_bytes!(concat!(env!("OUT_DIR"), "/luncosim-icon.rgba"))
}

pub(crate) fn register_save_scenario_command(app: &mut bevy::prelude::App) {
    use lunco_api::executor::DeferredCommandAppExt;
    save_scenario::register_all_commands(app);
    app.register_deferred_command::<SaveScenario>();
}
