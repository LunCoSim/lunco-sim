//! Dependency-light Bevy substrate for LunCoSim hosts.
//!
//! This package owns only the host-neutral ECS substrate: asset source/type
//! registration, the headless Bevy plugin group, task-pool policy, log
//! deduplication, and the list of launch options. Domain composition (physics,
//! USD, terrain, Modelica, celestial, avatar, and scene commands) belongs to
//! `lunco-luncosim-simulation` and is installed by the host that needs it.

use bevy::asset::{AssetMetaCheck, AssetPlugin};
use bevy::prelude::*;

/// Exit status returned by production runners.
pub use bevy::app::AppExit;

/// The console log layer: one line per event.
pub mod console;
/// The launch options of `luncosim` and `luncosim-server`: one list, the check
/// of a command line against it, and the `--help` text made from it.
pub mod launch_options;
/// Collapse repeated WARN/ERROR lines into one line plus a count.
pub mod log_dedup;
/// The WARN/ERROR events of this process, kept for a reader.
pub mod log_record;
/// The log of a browser page.
#[cfg(target_family = "wasm")]
pub mod page_log;

/// SemVer2 product version stamped into this build.
pub const PRODUCT_VERSION: &str = env!("LUNCO_RELEASE_VERSION");
/// Short source revision stamped into this build for diagnostics.
pub const GIT_SHA: &str = env!("LUNCO_GIT_SHA");
/// Public GitHub repository containing the stamped source revision.
pub const REPOSITORY_URL: &str = env!("LUNCO_REPOSITORY_URL");

/// The build identity shared by every production LunCoSim host: product
/// version, source revision, build profile and platform.
pub fn build_identity() -> String {
    format!(
        "luncosim {ver} ({sha}) {profile} {os}/{arch}",
        ver = PRODUCT_VERSION,
        sha = GIT_SHA,
        profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
    )
}

/// Print the build identity and host mode as the first line of a run's log.
pub fn log_build_identity(mode: &str) {
    println!("[lunco] {} {mode}", build_identity());
}

/// Answer `--version`/`-V` with the build identity. Hosts call this before they
/// build an app, so the answer never opens a window, starts the GPU or loads a
/// scene. Returns whether the flag was given.
pub fn print_version_if_requested() -> bool {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!("{}", build_identity());
        return true;
    }
    false
}

/// Product-owned logging defaults for both desktop and headless runtimes.
/// The optional Modelica diagnostic enables Rumoca's structured tracing target;
/// the dependency itself does not read a LunCoSim environment variable.
pub fn default_log_filter() -> String {
    log_filter(std::env::var_os("LUNCOSIM_PROFILE_NATIVE_ENTRIES").is_some())
}

fn log_filter(profile_native_entries: bool) -> String {
    let mut filter = String::from(
        "wgpu=error,naga=warn,cranelift=warn,cranelift_jit=warn,cranelift_codegen=warn,diffsol=warn,info",
    );
    if profile_native_entries {
        filter.push_str(",rumoca_exec_cranelift::native_entry=debug");
    }
    filter
}

struct HeadlessAssetTypePlugin;

impl Plugin for HeadlessAssetTypePlugin {
    fn build(&self, app: &mut App) {
        // Avian's collider cache consumes AssetEvent<Mesh> even in a
        // render-free world. Register data-only stores here; GPU/render
        // plugins remain an application-edge concern.
        app.init_asset::<bevy::mesh::Mesh>();
        app.init_asset::<bevy::shader::Shader>();
        app.init_asset_loader::<bevy::shader::ShaderLoader>();
        app.init_asset::<bevy::image::Image>();
    }
}

fn headless_asset_plugin(watch_for_changes: bool) -> std::io::Result<AssetPlugin> {
    Ok(AssetPlugin {
        file_path: lunco_assets_core::assets_dir_abs()?
            .to_string_lossy()
            .to_string(),
        watch_for_changes_override: Some(watch_for_changes),
        meta_check: AssetMetaCheck::Never,
        ..default()
    })
}

/// Build the headless Bevy substrate shared by servers and scene tests.
///
/// The host owns scheduling. `MinimalPlugins` therefore has its default
/// `ScheduleRunnerPlugin` disabled so deterministic runners can install one
/// explicit cadence policy.
pub fn default_plugins() -> std::io::Result<bevy::app::PluginGroupBuilder> {
    Ok(MinimalPlugins
        .build()
        .disable::<bevy::app::ScheduleRunnerPlugin>()
        .add(bevy::app::PanicHandlerPlugin)
        .add(bevy::log::LogPlugin {
            filter: default_log_filter(),
            custom_layer: |_app| Some(Box::new(log_record::RecordLayer)),
            fmt_layer: |_app| Some(Box::new(console::console_layer())),
            ..default()
        })
        .add(bevy::diagnostic::DiagnosticsPlugin)
        .add(bevy::input::InputPlugin)
        .add(bevy::state::app::StatesPlugin)
        .add(headless_asset_plugin(false)?)
        .add_after::<AssetPlugin>(HeadlessAssetTypePlugin)
        .build())
}

/// Build the host-neutral Bevy substrate with an optional pinned Compute pool.
///
/// `None` keeps Bevy's default task-pool allocation. `Some(n)` pins only the
/// Compute pool to `n` threads; IO and AsyncCompute retain their Bevy defaults.
///
/// Domain plugins and application services are layered by the production host;
/// this function deliberately cannot install them because it has no dependency
/// on those domains.
pub fn build_core_app(compute_threads: Option<usize>) -> std::io::Result<App> {
    let mut app = App::new();
    lunco_assets_runtime::register_lunco_asset_sources(
        &mut app,
        lunco_assets_core::TwinRoots::default(),
    )?;

    let task_pool_options = if let Some(threads) = compute_threads {
        assert!(threads > 0, "compute_threads must be positive");
        bevy::app::TaskPoolOptions {
            compute: bevy::app::TaskPoolThreadAssignmentPolicy {
                min_threads: threads,
                max_threads: threads,
                percent: 1.0,
                on_thread_spawn: None,
                on_thread_destroy: None,
            },
            ..default()
        }
    } else {
        bevy::app::TaskPoolOptions::default()
    };
    let plugins = default_plugins()?.set(bevy::app::TaskPoolPlugin { task_pool_options });
    app.add_plugins(plugins);
    lunco_assets_runtime::register_lunco_asset_types(&mut app);
    app.add_plugins(log_dedup::LogDedupPlugin);
    Ok(app)
}

/// Build the substrate of a second World in a process whose host already
/// built one with [`build_core_app`].
///
/// The process host owns the global logger, the panic hook and the task pools,
/// so this substrate leaves them out and shares the existing pools. The
/// process also has one Twin mount registry and one settings document: pass
/// the host's `twin_roots` and its [`lunco_settings::Settings::shared`] handle.
/// `watch_for_changes` reloads edited source assets, for an interactive host
/// whose scripts run in this World.
pub fn build_secondary_core_app(
    twin_roots: lunco_assets_core::TwinRoots,
    settings: lunco_settings::Settings,
    watch_for_changes: bool,
) -> std::io::Result<App> {
    let mut app = App::new();
    // Before any plugin registers a settings section.
    app.insert_resource(settings);
    lunco_assets_runtime::register_lunco_asset_sources(&mut app, twin_roots)?;
    app.add_plugins(
        default_plugins()?
            .disable::<bevy::app::PanicHandlerPlugin>()
            .disable::<bevy::log::LogPlugin>()
            .set(headless_asset_plugin(watch_for_changes)?),
    );
    lunco_assets_runtime::register_lunco_asset_types(&mut app);
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_entry_diagnostics_extend_only_the_product_log_filter() {
        let normal = log_filter(false);
        let profiling = log_filter(true);
        assert!(!normal.contains("rumoca_exec_cranelift::native_entry"));
        assert_eq!(
            profiling,
            format!("{normal},rumoca_exec_cranelift::native_entry=debug")
        );
    }

    #[test]
    fn headless_substrate_installs_only_data_asset_stores() {
        let mut app = App::new();
        app.add_plugins(default_plugins().unwrap());

        assert!(app.is_plugin_added::<AssetPlugin>());
        assert!(app.world().get_resource::<AssetServer>().is_some());
        assert!(
            app.world()
                .get_resource::<Assets<bevy::shader::Shader>>()
                .is_some()
        );
        assert!(
            app.world()
                .get_resource::<Assets<bevy::image::Image>>()
                .is_some()
        );
    }
}
