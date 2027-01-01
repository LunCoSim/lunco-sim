//! Production validation for authored assets, loaded USD stages, scene-test
//! discovery, and Twins.
//!
//! This is a separate runtime crate from [`lunco-scene-commands`]. The command
//! layer owns scene mutation and read verbs; this crate owns the comparatively
//! heavy parse, composition, lint-fact, scene-test discovery, and Twin namespace
//! inspection paths.
//! Keeping the boundaries separate means changing a spawn command does not
//! recompile validation code, while the headless application can still install
//! the same validation plugin and CLI entry point.

#[cfg(not(target_arch = "wasm32"))]
pub mod layer_text;
pub mod lint_command;
#[cfg(not(target_arch = "wasm32"))]
mod parallel;
mod physics_lint;
mod preparation;
mod runtime_ui_lint;
pub use preparation::QueryPreparationLimits;
#[cfg(not(target_arch = "wasm32"))]
pub mod script_check;
#[cfg(not(target_arch = "wasm32"))]
pub mod shader_check;
mod shader_wires;
/// Typed, policy-neutral semantic SysML snapshot for authored Rhai tools.
pub mod sysml_analysis;
/// Static discovery of authored scene tests and their execution kind.
/// The scene supplies the USD program binding; the Rhai test source supplies
/// the execution domain and whether a GPU test consumes pixels or diagnostics.
#[cfg(not(target_arch = "wasm32"))]
pub mod test_discovery;
pub mod twin_lint;
pub mod validate;

/// Installs the shared validation queries and the explicit `RunLint` command.
pub struct SceneValidationPlugin;

impl bevy::prelude::Plugin for SceneValidationPlugin {
    fn build(&self, app: &mut bevy::prelude::App) {
        validate::register(app);
        sysml_analysis::register(app);
        #[cfg(feature = "sysml-runtime")]
        if !app.is_plugin_added::<lunco_sysml::SysmlPlugin>() {
            app.add_plugins(lunco_sysml::SysmlPlugin);
        }
        lint_command::register_all_commands(app);
        lint_command::register(app);
        physics_lint::install(app);
    }
}
