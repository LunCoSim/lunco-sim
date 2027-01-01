//! Production application integration for LunCoSim.
//!
//! [`lunco_luncosim_core`] owns the generic Bevy substrate and
//! [`lunco_luncosim_simulation`] owns renderer-independent domain composition.
//! This package owns the application-level scripting boundary: Rhai plugin
//! installation, USD-authored policy projection, policy authoring, and
//! scripting journal consumers.

use bevy::asset::{AssetLoadFailedEvent, AssetServer};
use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};

use lunco_usd_bevy_core::program::{
    ACTUATOR_WRENCH_DOMAIN_SYNTHESIZER, DEFAULT_DOMAIN_SYNTHESIZER,
};
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_bevy_stage::read::UsdReadObject;

mod logged_warnings;
mod presentation_world;
mod simulation_thread;
pub use simulation_thread::SimulationThread;
mod save_scenario;
#[cfg(not(target_arch = "wasm32"))]
pub use presentation_world::PresentationThread;
pub use presentation_world::{
    InterfaceDrawn, LivePose, MirroredBody, PresentationFeed, PresentationLink, PresentationPlugin,
    PresentationStep, PresentationWorld, PresentationWorldStatus, ProjectedBodyPoses,
    SceneFrameWait, SignalDemandSettings, SimulationEnd, SimulationReady, StallPresentationWorld,
    add_presentation, forward_event_projection_to_presentation, forward_event_to_presentation,
    forward_live_pose_to_presentation, forward_message_to_presentation, install_presentation_feed,
    mirror_component_copy_to_presentation, mirror_component_to_presentation,
    mirror_documents_to_presentation, mirror_exposures_to_presentation,
    mirror_modelica_rows_to_presentation, mirror_ports_to_presentation,
    mirror_query_colliders_to_presentation, mirror_query_joints_to_presentation,
    mirror_resource_to_presentation, mirror_scripts_to_presentation,
    mirror_signals_to_presentation, mirror_status_history_to_presentation,
    mirror_workspace_to_presentation, presentation_channel, receive_window_reports,
};
pub use save_scenario::SaveScenario;

const TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET: &str = "celestial.globe_lod.max_resident_mesh_bytes";
lunco_workspace::declare_twin_setting! {
    key: TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET,
    kind: Integer,
    owner: "lunco-luncosim-runtime",
    description: "Resident globe LOD mesh budget in bytes.",
}

/// How a simulation is presented, as its host composes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimulationPresentation {
    /// No window, with or without rendered pictures (a server, a test, an
    /// offscreen recording): commands for the window's guided panels are
    /// acknowledged without effect, and the run is unattended.
    None,
    /// A window presents it, from this App or from a presentation World:
    /// presentation commands execute, and a person may control the run.
    Window,
}

/// Install the application-level scripting and policy integration.
pub struct LunCoSimRuntimePlugin {
    /// Whether this host owns the headless workspace lifecycle.
    pub headless: bool,
    /// How the host presents this simulation.
    pub presentation: SimulationPresentation,
    /// Explicit startup scene supplied by the application boundary.
    pub startup_scene: Option<String>,
}

impl Plugin for LunCoSimRuntimePlugin {
    fn build(&self, app: &mut App) {
        install_build_identity(app);
        logged_warnings::register(app);
        save_scenario::register(app);
        // `--set` belongs to the World that opens the startup scene. The
        // application boundary has checked its form before building anything.
        let args: Vec<String> = std::env::args().collect();
        match lunco_usd_bevy_runtime_core::LaunchStartAttributes::from_args(&args) {
            Ok(launch) if !launch.0.is_empty() => {
                for attribute in &launch.0 {
                    info!(
                        "[luncosim] --set {}.{} = {} for the startup scene",
                        attribute.path, attribute.name, attribute.value
                    );
                }
                app.insert_resource(launch);
            }
            Ok(_) => {}
            Err(error) => error!("[luncosim] {error}"),
        }
        app.add_plugins(lunco_luncosim_services::LunCoSimServicesPlugin {
            headless: self.headless,
            startup_scene: self.startup_scene.clone(),
        });
        app.add_plugins(lunco_scripting_rhai_runtime::LunCoScriptingRhaiRuntimePlugin)
            .add_plugins(lunco_scripting_rhai::LunCoScriptingRhaiPlugin);

        app.add_systems(
            PreUpdate,
            sync_continuous_collision_defaults
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        lunco_physics::ContinuousCollisionDefaults,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        lunco_workspace::ContinuousCollisionSettings,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_changed::<
                        lunco_workspace::ContinuousCollisionSettings,
                    >,
                ),
        );
        app.add_systems(
            PreUpdate,
            sync_physics_escape_guard
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        lunco_physics::FiniteWorldEscapeGuard,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_changed::<
                        lunco_workspace::WorkspaceResource,
                    >
                        .or_else(
                            bevy::ecs::schedule::common_conditions::resource_changed::<
                                lunco_workspace::PhysicsEscapeGuardSettings,
                            >,
                        )
                        .or_else(
                            bevy::ecs::schedule::common_conditions::resource_changed::<
                                lunco_physics::FiniteWorldEscapeGuard,
                            >,
                        ),
                ),
        );

        app.add_systems(
            PreUpdate,
            sync_telemetry_channel_scope.run_if(
                bevy::ecs::schedule::common_conditions::resource_exists::<
                    lunco_telemetry::TelemetryChannelScope,
                >
                    .and_then(
                        bevy::ecs::schedule::common_conditions::resource_changed::<
                            lunco_workspace::WorkspaceResource,
                        >,
                    ),
            ),
        );

        app.add_systems(
            PreUpdate,
            sync_twin_globe_lod_mesh_budget.run_if(
                bevy::ecs::schedule::common_conditions::resource_exists::<
                    lunco_workspace::WorkspaceResource,
                >
                    .and_then(
                        bevy::ecs::schedule::common_conditions::resource_exists::<
                            lunco_celestial_spatial::GlobeLodBudget,
                        >,
                    )
                    .and_then(
                        bevy::ecs::schedule::common_conditions::resource_changed::<
                            lunco_workspace::WorkspaceResource,
                        >,
                    ),
            ),
        );

        register_all_commands(app);

        let audience = lunco_scripting::scenario::scenario_audience(
            self.presentation == SimulationPresentation::Window,
            std::env::var("LUNCO_SCENARIO_UNATTENDED").ok().as_deref(),
        );
        info!("[scenario] audience: {audience:?}");
        app.insert_resource(audience);
        if self.presentation == SimulationPresentation::None {
            app.insert_resource(lunco_scripting_bridge_core::IgnoredScenarioCommands::new([
                "SetHint",
                "SetObjectives",
                "SetGuidedHudActions",
                "SetGuidedHudPerspectives",
                "SetGuidedHudSignals",
                "Spotlight",
                "ClearSpotlight",
                "FocusPanel",
                "SetTourStep",
                "ClearTour",
                // A take without a window ends when its recorder has drained.
                "CloseWindow",
            ]));
        }

        install_usd_policy_projection(app);

        #[cfg(feature = "networking")]
        app.add_systems(
            Update,
            (
                replay_scenario_journal_script,
                replay_scenario_journal_tools,
                replay_scenario_journal_timeline,
            ),
        );
    }
}

/// Resolve the one active physics guard from system, project and Twin scopes.
/// The simulator's persisted continuous-collision setting is the physics
/// owner's fallback for bodies and scenes that author no choice.
fn sync_continuous_collision_defaults(
    settings: Res<lunco_workspace::ContinuousCollisionSettings>,
    mut defaults: ResMut<lunco_physics::ContinuousCollisionDefaults>,
) {
    let next = lunco_physics::ContinuousCollisionDefaults {
        speculative: settings.speculative_contacts,
        swept: settings.swept_ccd,
    };
    if *defaults != next {
        *defaults = next;
    }
}

/// Scene teardown resets its scene resource, so that change also wakes this
/// synchronization before the next solver boundary.
fn sync_physics_escape_guard(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    settings: Option<Res<lunco_workspace::PhysicsEscapeGuardSettings>>,
    guard: Option<ResMut<lunco_physics::FiniteWorldEscapeGuard>>,
    mut last_invalid: Local<Option<String>>,
) {
    let Some(mut guard) = guard else {
        return;
    };
    let system = settings
        .as_deref()
        .is_some_and(|settings| settings.finite_world_escape_guard);
    let Some(workspace) = workspace else {
        if guard.enabled != system {
            guard.enabled = system;
        }
        *last_invalid = None;
        return;
    };
    let active_id = workspace.active_twin;
    let project = active_id
        .and_then(|id| workspace.project_physics_escape_settings(id))
        .and_then(|settings| settings.finite_world_escape_guard);
    let twin = active_id.and_then(|id| workspace.twin(id)).map(|twin| {
        lunco_workspace::twin_physics_escape_guard_setting(twin.manifest.as_ref()).map_err(
            |error| {
                format!(
                    "Twin '{}' has invalid `{}`: {error}",
                    twin.manifest
                        .as_ref()
                        .map_or("<unnamed>", |manifest| manifest.name.as_str()),
                    lunco_workspace::FINITE_WORLD_ESCAPE_GUARD_KEY
                )
            },
        )
    });
    let twin = match twin {
        None => None,
        Some(Ok(value)) => value,
        Some(Err(message)) => {
            if last_invalid.as_deref() != Some(message.as_str()) {
                bevy::log::error!("{message}; finite-world escape containment is enabled");
                *last_invalid = Some(message);
            }
            if !guard.enabled {
                guard.enabled = true;
            }
            return;
        }
    };
    *last_invalid = None;
    let decision = lunco_settings::scoped::resolve(system, project, twin);
    if guard.enabled != decision.value {
        guard.enabled = decision.value;
    }
}

/// Publish the active Twin's project and Twin channel limits to the telemetry
/// owner, which resolves them against the system setting.
///
/// Twin open and `SetTwinSetting` reject an invalid Twin value, so an invalid
/// value here means the manifest changed outside those owners. It is reported
/// and does not override the lower scopes.
fn sync_telemetry_channel_scope(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut scope: ResMut<lunco_telemetry::TelemetryChannelScope>,
    mut last_invalid: Local<Option<String>>,
) {
    let Some(workspace) = workspace else {
        scope.set_if_neq(Default::default());
        return;
    };
    let active_id = workspace.active_twin;
    let project = active_id
        .and_then(|id| workspace.project_telemetry_settings(id))
        .and_then(|settings| settings.max_channels);
    let twin = active_id.and_then(|id| workspace.twin(id)).and_then(|twin| {
        match lunco_workspace::twin_telemetry_max_channels(twin.manifest.as_ref()) {
            Ok(value) => {
                *last_invalid = None;
                value
            }
            Err(error) => {
                let message = format!(
                    "Twin '{}' has invalid `{}`: {error}; the project or system channel limit applies",
                    twin.manifest
                        .as_ref()
                        .map_or("<unnamed>", |manifest| manifest.name.as_str()),
                    lunco_workspace::TELEMETRY_MAX_CHANNELS_KEY
                );
                if last_invalid.as_deref() != Some(message.as_str()) {
                    bevy::log::error!("{message}");
                    *last_invalid = Some(message);
                }
                None
            }
        }
    });
    scope.set_if_neq(lunco_telemetry::TelemetryChannelScope { project, twin });
}

/// Install the mounted scene's authored policies in this World. A World that
/// presents the scene needs them too: its presentation seams run there.
pub fn install_presentation_policy_projection(app: &mut App) {
    if !app.is_plugin_added::<lunco_scripting_rhai_world::source_asset::RhaiSourceAssetPlugin>() {
        app.add_plugins(lunco_scripting_rhai_world::source_asset::RhaiSourceAssetPlugin);
    }
    app.init_scene_resource::<UsdPolicyProjectionState>()
        .add_systems(
            lunco_core::SceneTeardown,
            retire_usd_policies.after(lunco_scripting_rhai_runtime::stop_scene_owned_scripts),
        )
        .add_systems(
            Update,
            project_usd_policies
                .after(lunco_scripting_rhai_world::source_asset::RhaiSourceAssetSet)
                .before(lunco_scripting_rhai_world::world_bridge::prepare_builtin_rhai_assets)
                .run_if(usd_policy_projection_due),
        );
}

fn install_usd_policy_projection(app: &mut App) {
    app.init_scene_resource::<UsdPolicyProjectionState>()
        .init_resource::<PolicySynthesizerRegistrations>()
        .add_systems(
            lunco_core::SceneTeardown,
            (retire_usd_policies, sync_policy_synthesizers)
                .chain()
                .after(lunco_scripting_rhai_runtime::stop_scene_owned_scripts),
        )
        .add_systems(
            Update,
            project_usd_policies
                .after(lunco_scripting_rhai_world::source_asset::RhaiSourceAssetSet)
                .before(lunco_scripting_rhai_world::world_bridge::prepare_builtin_rhai_assets)
                .run_if(usd_policy_projection_due),
        )
        .add_systems(
            Update,
            sync_policy_synthesizers
                .after(project_usd_policies)
                .before(lunco_scripting_rhai_world::world_bridge::prepare_builtin_rhai_assets)
                .run_if(
                    resource_changed::<lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry>,
                ),
        );
}

fn install_build_identity(app: &mut App) {
    if app
        .world()
        .get_resource::<lunco_core::BuildIdentity>()
        .is_none()
    {
        app.insert_resource(lunco_core::BuildIdentity::new(
            lunco_luncosim_core::PRODUCT_VERSION,
            lunco_luncosim_core::GIT_SHA,
            lunco_luncosim_core::REPOSITORY_URL,
        ));
    }
}

/// Apply the active Twin's globe mesh limit before presentation systems run.
/// Workspace changes are the only trigger; steady frames do no settings work.
fn sync_twin_globe_lod_mesh_budget(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    budget: Option<ResMut<lunco_celestial_spatial::GlobeLodBudget>>,
    mut engine_default: Local<Option<usize>>,
    mut last_error: Local<Option<String>>,
) {
    let (Some(workspace), Some(mut budget)) = (workspace, budget) else {
        return;
    };
    let default = *engine_default.get_or_insert(budget.max_resident_mesh_bytes);
    let active_twin = workspace.active_twin.and_then(|id| workspace.twin(id));
    let setting = active_twin
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET));
    let twin_name = active_twin
        .and_then(|twin| twin.manifest.as_ref())
        .map(|manifest| manifest.name.as_str())
        .unwrap_or("<no active Twin>");

    match parse_twin_globe_lod_mesh_budget(setting, default) {
        Ok(bytes) => {
            if budget.max_resident_mesh_bytes != bytes || !budget.resident_mesh_budget_valid {
                budget.max_resident_mesh_bytes = bytes;
                budget.resident_mesh_budget_valid = true;
            }
            *last_error = None;
        }
        Err(message) => {
            if last_error.as_deref() != Some(message.as_str()) {
                bevy::log::error!(
                    "Twin '{twin_name}' has invalid `{TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET}`: {message}; globe LOD is held until the setting is fixed"
                );
                *last_error = Some(message);
            }
            if budget.resident_mesh_budget_valid {
                budget.resident_mesh_budget_valid = false;
            }
        }
    }
}

fn parse_twin_globe_lod_mesh_budget(
    setting: Option<&lunco_workspace::TwinSettingValue>,
    default: usize,
) -> Result<usize, String> {
    match setting {
        None => Ok(default),
        Some(lunco_workspace::TwinSettingValue::Integer(bytes)) if *bytes > 0 => {
            usize::try_from(*bytes)
                .map_err(|_| format!("value {bytes} does not fit this platform's address size"))
        }
        Some(lunco_workspace::TwinSettingValue::Integer(bytes)) => Err(format!(
            "expected a positive integer number of bytes, got {bytes}"
        )),
        Some(value) => Err(format!(
            "expected a positive integer number of bytes, got {value:?}"
        )),
    }
}

/// Read the explicit startup scene from `--scene <PATH>` and `--twin <DIR>`.
///
/// `--scene` alone is resolved by the startup loader (cwd, then the asset
/// root). `--twin DIR --scene FILE` names a scene inside that Twin folder, and
/// `--twin DIR` alone opens the Twin's `[usd] default_scene`. A flag without a
/// value, an absolute or escaping scene under `--twin`, or a Twin without a
/// default scene is a command-line error.
pub fn startup_scene_arg(args: &[String]) -> Result<Option<String>, String> {
    let value = |flag: &str| -> Result<Option<&String>, String> {
        match args.iter().position(|arg| arg == flag) {
            None => Ok(None),
            Some(index) => args
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .map(Some)
                .ok_or_else(|| format!("`{flag}` needs a value")),
        }
    };
    let scene = value("--scene")?;
    let Some(twin) = value("--twin")? else {
        return Ok(scene.cloned());
    };
    let twin = std::path::Path::new(twin);
    let relative = match scene {
        Some(scene) => scene.clone(),
        None => {
            let manifest_path = twin.join(lunco_twin::MANIFEST_FILENAME);
            let manifest = lunco_twin::TwinManifest::read(&manifest_path)
                .map_err(|error| format!("`--twin {}`: {error}", twin.display()))?;
            manifest
                .usd
                .and_then(|usd| usd.default_scene)
                .ok_or_else(|| {
                    format!(
                        "`--twin {}` has no `[usd] default_scene`; pass `--scene <FILE>`",
                        twin.display()
                    )
                })?
        }
    };
    let relative_path = std::path::Path::new(&relative);
    if relative_path.is_absolute()
        || relative_path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(format!(
            "`--scene {relative}` must be a path inside `--twin {}`",
            twin.display()
        ));
    }
    Ok(Some(
        twin.join(relative_path).to_string_lossy().into_owned(),
    ))
}

/// Apply `--add-twin-uuid` to the `--twin` folder.
pub fn add_startup_twin_uuid(args: &[String]) -> Result<(), String> {
    if !args.iter().any(|arg| arg == "--add-twin-uuid") {
        return Ok(());
    }
    let path = startup_twin_manifest(args)
        .ok_or("`--add-twin-uuid` needs the Twin folder: pass `--twin <DIR>`")?;
    let uuid = lunco_twin::TwinManifest::add_uuid_to_file(&path)
        .map_err(|error| format!("`--add-twin-uuid`: {}: {error}", path.display()))?;
    info!("{} has UUID {uuid}", path.display());
    Ok(())
}

fn startup_twin_manifest(args: &[String]) -> Option<std::path::PathBuf> {
    let index = args.iter().position(|arg| arg == "--twin")?;
    let folder = args
        .get(index + 1)
        .filter(|value| !value.starts_with("--"))?;
    Some(std::path::Path::new(folder).join(lunco_twin::MANIFEST_FILENAME))
}

/// Refuse a headless host whose `--twin` has no UUID: clients would connect
/// and receive no scene. A window starts and offers to add the UUID.
fn require_hosted_twin_uuid(args: &[String]) -> Result<(), String> {
    let hosts = args
        .iter()
        .any(|arg| arg == "--host" || arg.starts_with("--host="));
    let Some(path) = startup_twin_manifest(args).filter(|_| hosts) else {
        return Ok(());
    };
    let manifest = lunco_twin::TwinManifest::read(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if manifest.uuid.is_none() {
        return Err(format!(
            "cannot host this Twin: {} has no UUID. Start once with `--add-twin-uuid` to add one",
            path.display()
        ));
    }
    Ok(())
}

/// Build the production headless simulation app with an optional fixed
/// compute-pool size and an explicit startup scene.
#[cfg(not(target_arch = "wasm32"))]
pub fn build_headless_app_with_scene(
    compute_threads: Option<usize>,
    startup_scene: Option<String>,
) -> std::io::Result<App> {
    let mut app = lunco_luncosim_core::build_core_app(compute_threads)?;
    add_headless_simulation(&mut app, startup_scene, SimulationPresentation::None);
    Ok(app)
}

/// Build the headless simulation app in a process whose window `App` already
/// owns the logger, the panic hook, the task pools and the Twin mount
/// registry `twin_roots`, and presents it. `settings` is the window's
/// [`lunco_settings::Settings::shared`] handle.
pub fn build_secondary_headless_app(
    startup_scene: Option<String>,
    twin_roots: lunco_assets_core::TwinRoots,
    settings: lunco_settings::Settings,
) -> std::io::Result<App> {
    // Scripts run in this World, so it reloads the sources the user edits.
    let mut app = lunco_luncosim_core::build_secondary_core_app(twin_roots, settings, true)?;
    add_headless_simulation(&mut app, startup_scene, SimulationPresentation::Window);
    Ok(app)
}

fn add_headless_simulation(
    app: &mut App,
    startup_scene: Option<String>,
    presentation: SimulationPresentation,
) {
    app.add_plugins(lunco_luncosim_simulation::LunCoSimSimulationPlugin);
    app.add_plugins(LunCoSimRuntimePlugin {
        headless: true,
        presentation,
        startup_scene,
    });
}

/// Build the headless app that the command line asks for, without a schedule runner.
/// It has Bevy's default compute pool, because independent vehicles are solved on
/// separate threads. The width of the pool does not change a result.
#[cfg(not(target_arch = "wasm32"))]
fn build_headless_app_from_args() -> std::io::Result<App> {
    let args: Vec<String> = std::env::args().collect();
    let scene_loading_cli = lunco_workspace::scene_settings::parse_scene_loading_cli(&args)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    add_startup_twin_uuid(&args)
        .and_then(|()| require_hosted_twin_uuid(&args))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let startup_scene = startup_scene_arg(&args)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let mut app = build_headless_app_with_scene(None, startup_scene)?;
    app.insert_resource(scene_loading_cli);
    Ok(app)
}

/// Build the normal headless app with the production schedule runner.
#[cfg(not(target_arch = "wasm32"))]
pub fn build_headless_app() -> std::io::Result<App> {
    let mut app = build_headless_app_from_args()?;
    app.add_plugins(lunco_luncosim_simulation::LunCoSimHeadlessPlugin::default());
    Ok(app)
}

/// Install native dataset provisioning: download, verify and prepare declared
/// engine and Twin datasets through `RequestDataset`, `ProcessDataset` and
/// `CancelDataset`. The GUI always installs it; a headless process opts in
/// with `--datasets`, so a plain server carries no download/processing workers.
#[cfg(feature = "datasets")]
pub fn install_dataset_provisioning(app: &mut App) {
    use lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry;
    app.add_plugins(lunco_assets::datasets::DatasetProvisioningPlugin::default());
    // The application's scripted policies decide what starts by itself and what a
    // request fetches; bind them whenever the policy set changes.
    #[cfg(not(target_arch = "wasm32"))]
    app.add_systems(
        Update,
        bind_dataset_plan_policy
            .run_if(
                bevy::ecs::schedule::common_conditions::resource_changed::<ScriptedPolicyRegistry>,
            )
            .before(lunco_assets::datasets::DatasetPlanAdmission),
    );
}

#[cfg(all(feature = "datasets", not(target_arch = "wasm32")))]
fn bind_dataset_plan_policy(
    policies: Res<lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry>,
    mut policy: ResMut<lunco_assets::datasets::DatasetPlanPolicy>,
) {
    policy.set(
        policies.application_hook_handle(lunco_assets::datasets::DATASET_PLAN_HOOK),
        policies.application_hook_handle(lunco_assets::datasets::ASSET_DOWNLOAD_PREPARE_HOOK),
        policies.application_hook_handle(lunco_assets::datasets::DATASET_START_HOOK),
    );
}

/// Read the flags that replace a used Twin for this run. See
/// [`lunco_twin::overrides`].
#[cfg(not(target_arch = "wasm32"))]
pub fn admit_twin_overrides(args: &[String]) -> Result<(), String> {
    lunco_twin::overrides::admit_run_overrides(args)
}

/// Answer `luncosim twin ARGS…` and return the exit code of the process.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_twin_command(args: &[String]) -> i32 {
    #[cfg(feature = "datasets")]
    let datasets: Option<lunco_workspace::cli_twin::FetchDatasets> =
        Some(lunco_assets::cli_datasets::fetch_all);
    #[cfg(not(feature = "datasets"))]
    let datasets = None;
    lunco_workspace::cli_twin::run(args, datasets)
}

/// What this build of the runtime gives a launch: the compiled features that
/// decide which launch options are available, and the default ports that the
/// help names. A launcher that links the window application sets `ui` and
/// `offscreen` itself.
pub fn launch_build() -> lunco_luncosim_core::launch_options::Build {
    lunco_luncosim_core::launch_options::Build {
        ui: false,
        offscreen: false,
        http_api: cfg!(all(feature = "transport-http", not(target_arch = "wasm32"))),
        networking: cfg!(feature = "networking"),
        datasets: cfg!(feature = "datasets"),
        default_api_port: lunco_api_contracts::DEFAULT_API_PORT,
        default_host_port: lunco_core_session::DEFAULT_HOST_PORT,
    }
}

/// Run the production headless server. The launcher has checked the command
/// line and answered `--help` and `--version` before it calls this.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_headless() -> lunco_luncosim_core::AppExit {
    let args: Vec<String> = std::env::args().collect();
    let mode = if args.iter().any(|arg| arg == "--headless-max-speed") {
        "headless-max-speed"
    } else {
        "headless"
    };
    lunco_luncosim_core::log_build_identity(mode);
    let execution_mode = if args.iter().any(|arg| arg == "--headless-max-speed") {
        lunco_core_runtime::SimulationExecutionMode::MaxSpeed
    } else {
        lunco_core_runtime::SimulationExecutionMode::Realtime
    };
    let mut app = match build_headless_app_from_args() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("luncosim startup failed: {error}");
            return lunco_luncosim_core::AppExit::error();
        }
    };

    #[cfg(all(
        feature = "api-transport",
        feature = "transport-http",
        not(target_arch = "wasm32")
    ))]
    if let Some(error) = app
        .world_mut()
        .remove_resource::<lunco_api_transport::transports::HttpServerStartupError>()
    {
        eprintln!(
            "luncosim-server: cannot start HTTP API on {}:{}: {}",
            std::net::Ipv4Addr::LOCALHOST,
            error.port,
            error.message
        );
        return lunco_luncosim_core::AppExit::error();
    }

    if args.iter().any(|arg| arg == "--datasets") {
        #[cfg(feature = "datasets")]
        install_dataset_provisioning(&mut app);
        #[cfg(not(feature = "datasets"))]
        {
            eprintln!("luncosim: --datasets needs a build with the `datasets` feature");
            return lunco_luncosim_core::AppExit::error();
        }
    }
    app.insert_resource(lunco_core::WithoutPictures);
    app.add_plugins(lunco_luncosim_simulation::LunCoSimHeadlessPlugin { execution_mode });
    lunco_assets_runtime::run_asset_app(&mut app)
}

/// The USD type name of a policy prim.
const LUNCO_POLICY_TYPE: &str = "LunCoPolicy";

/// One authored `LunCoPolicy` prim before its Rhai source is resolved.
#[derive(Clone)]
struct AuthoredPolicy {
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    seam: String,
    entry: String,
    deterministic: bool,
    inline_source: Option<String>,
    source_path: Result<Option<String>, lunco_usd_bevy_stage::read::AssetIdentifierReadError>,
}

fn append_authored_policy(
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    seam: Option<String>,
    entry: Option<String>,
    deterministic: Option<bool>,
    inline_source: Option<String>,
    source_path: Result<Option<String>, lunco_usd_bevy_stage::read::AssetIdentifierReadError>,
    out: &mut Vec<AuthoredPolicy>,
) {
    let seam = seam.unwrap_or_default();
    let inline_source = inline_source.filter(|source| !source.is_empty());
    let source_path = source_path.map(|source| source.filter(|source| !source.is_empty()));
    if seam.is_empty() || (inline_source.is_none() && matches!(&source_path, Ok(None))) {
        return;
    }
    if inline_source.is_none()
        && let Err(error) = &source_path
    {
        warn!(seam, "[policy] file source rejected: {error}");
    }
    out.push(AuthoredPolicy {
        stage_id,
        seam,
        entry: entry.unwrap_or_default(),
        deterministic: deterministic.unwrap_or(true),
        inline_source,
        source_path,
    });
}

fn append_usd_policies(
    reader: &dyn UsdReadObject,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    out: &mut Vec<AuthoredPolicy>,
    policy_prim_paths: &mut std::collections::HashSet<String>,
) {
    for prim in reader.prim_paths_matching(&[LUNCO_POLICY_TYPE], &[]) {
        policy_prim_paths.insert(prim.to_string());
        append_authored_policy(
            stage_id,
            reader.text(&prim, "lunco:policy:seam"),
            reader.text(&prim, "lunco:policy:entry"),
            reader.boolean(&prim, "lunco:policy:deterministic"),
            reader.text(&prim, "info:sourceCode"),
            reader.asset_identifier(&prim, "info:sourceAsset"),
            out,
        );
    }
}

fn extract_usd_policies_for_stage(
    stage_id: AssetId<UsdStageAsset>,
    stage_asset: &UsdStageAsset,
    canonical: &lunco_usd_bevy_stage::canonical::CanonicalStages,
) -> (Vec<AuthoredPolicy>, std::collections::HashSet<String>) {
    let mut out = Vec::new();
    let mut policy_prim_paths = std::collections::HashSet::new();
    let (reader, _generation) = canonical.reader_for(stage_id, stage_asset);
    match reader {
        lunco_usd_bevy_stage::read::UsdReadSource::Prepared(plan) => {
            let _span = bevy::log::info_span!("usd_policy_prepared_plan_lookup").entered();
            append_usd_policies(plan, stage_id, &mut out, &mut policy_prim_paths);
        }
        lunco_usd_bevy_stage::read::UsdReadSource::Live(reader) => {
            let _span = bevy::log::info_span!("usd_policy_live_stage_traversal").entered();
            append_usd_policies(&reader, stage_id, &mut out, &mut policy_prim_paths);
        }
    }
    (out, policy_prim_paths)
}

/// Reuse the worker-prepared policy facts through unrelated live-stage edits.
/// The prepared plan is the generation-zero baseline; every intervening stage
/// batch must be available and prove that no policy prim changed before the
/// baseline can be promoted to the live generation.
fn prepared_policy_baseline_for_current_generation(
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    stage_asset: &UsdStageAsset,
    canonical: &lunco_usd_bevy_stage::canonical::CanonicalStages,
    scene_changes: &[lunco_usd_bevy_scene::UsdSceneChangeBatch],
) -> Option<(Vec<AuthoredPolicy>, std::collections::HashSet<String>)> {
    let mut policies = Vec::new();
    let mut policy_prim_paths = std::collections::HashSet::new();
    append_usd_policies(
        stage_asset.projection_plan.as_ref(),
        stage_id,
        &mut policies,
        &mut policy_prim_paths,
    );

    let generation = canonical.generation_for(stage_id);
    if generation == 0 {
        return Some((policies, policy_prim_paths));
    }
    if canonical.projection_plan_is_current(stage_id, &stage_asset.projection_plan) {
        let _span = bevy::log::info_span!(
            "usd_policy_prepared_plan_generation_reuse",
            generation,
            exact_snapshot = true
        )
        .entered();
        return Some((policies, policy_prim_paths));
    }
    let batches = stage_batches_cover_generations(stage_id, 0, generation, scene_changes)?;
    let (reader, reader_generation) = canonical.reader_for(stage_id, stage_asset);
    if reader_generation != generation {
        return None;
    }
    let lunco_usd_bevy_stage::read::UsdReadSource::Live(reader) = reader else {
        return Some((policies, policy_prim_paths));
    };
    if batches_affect_policy_facts(&reader, &batches, &policy_prim_paths) {
        return None;
    }

    let _span =
        bevy::log::info_span!("usd_policy_prepared_plan_generation_reuse", generation).entered();
    Some((policies, policy_prim_paths))
}

fn extract_usd_policies_after_cache_miss(
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    stage_asset: &UsdStageAsset,
    canonical: &lunco_usd_bevy_stage::canonical::CanonicalStages,
    scene_changes: &[lunco_usd_bevy_scene::UsdSceneChangeBatch],
) -> (Vec<AuthoredPolicy>, std::collections::HashSet<String>) {
    prepared_policy_baseline_for_current_generation(stage_id, stage_asset, canonical, scene_changes)
        .unwrap_or_else(|| extract_usd_policies_for_stage(stage_id, stage_asset, canonical))
}

fn path_is_at_or_below(path: &str, ancestor: &str) -> bool {
    path == ancestor
        || ancestor == "/"
        || path
            .strip_prefix(ancestor)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn subtree_contains_policy(reader: &dyn UsdReadObject, root: &str) -> bool {
    let Ok(root) = openusd::sdf::Path::new(root) else {
        return true;
    };
    let mut stack = vec![root];
    let mut visited = std::collections::HashSet::new();
    while let Some(prim) = stack.pop() {
        if !visited.insert(prim.to_string()) {
            continue;
        }
        if reader.type_name(&prim).as_deref() == Some(LUNCO_POLICY_TYPE) {
            return true;
        }
        stack.extend(reader.children(&prim));
    }
    false
}

fn stage_batches_cover_generations(
    stage_id: AssetId<UsdStageAsset>,
    previous: u64,
    current: u64,
    batches: &[lunco_usd_bevy_scene::UsdSceneChangeBatch],
) -> Option<Vec<&lunco_usd_bevy_scene::UsdSceneChangeBatch>> {
    let count = current.checked_sub(previous)?;
    if count == 0 || count > batches.len() as u64 {
        return None;
    }
    let mut selected = batches
        .iter()
        .filter(|batch| {
            batch.stage_id == stage_id
                && batch.stage_generation > previous
                && batch.stage_generation <= current
        })
        .collect::<Vec<_>>();
    selected.sort_by_key(|batch| batch.stage_generation);
    if selected.len() != count as usize
        || selected
            .iter()
            .enumerate()
            .any(|(index, batch)| batch.stage_generation != previous + index as u64 + 1)
    {
        return None;
    }
    Some(selected)
}

fn batches_affect_policy_facts(
    reader: &dyn UsdReadObject,
    batches: &[&lunco_usd_bevy_scene::UsdSceneChangeBatch],
    policy_prim_paths: &std::collections::HashSet<String>,
) -> bool {
    let mut resynced = batches
        .iter()
        .flat_map(|batch| batch.resynced_prim_paths.iter())
        .collect::<Vec<_>>();
    resynced.sort_by_key(|path| path.matches('/').count());
    let mut scanned_subtrees: Vec<&str> = Vec::new();
    for path in resynced {
        if scanned_subtrees
            .iter()
            .any(|ancestor| path_is_at_or_below(path, ancestor))
        {
            continue;
        }
        if policy_prim_paths
            .iter()
            .any(|policy_path| path_is_at_or_below(policy_path, path))
            || subtree_contains_policy(reader, path)
        {
            return true;
        }
        scanned_subtrees.push(path);
    }
    batches
        .iter()
        .flat_map(|batch| batch.info_prim_paths.iter())
        .any(|path| policy_prim_paths.contains(path))
}

#[derive(Clone)]
struct CachedAuthoredPolicies {
    projection_plan: std::sync::Arc<lunco_usd_bevy_stage::UsdStageProjectionPlan>,
    generation: u64,
    policies: std::sync::Arc<[AuthoredPolicy]>,
    policy_prim_paths: std::sync::Arc<std::collections::HashSet<String>>,
}

#[derive(Resource)]
struct UsdPolicyProjectionState {
    pending: std::collections::HashMap<
        bevy::asset::AssetPath<'static>,
        Handle<lunco_scripting_rhai_world::source_asset::RhaiSource>,
    >,
    authored_cache: std::collections::HashMap<AssetId<UsdStageAsset>, CachedAuthoredPolicies>,
    last: Option<std::collections::HashSet<(AssetId<UsdStageAsset>, Option<(usize, u64)>)>>,
    needs_refresh: bool,
}

impl Default for UsdPolicyProjectionState {
    fn default() -> Self {
        Self {
            pending: Default::default(),
            authored_cache: Default::default(),
            last: None,
            needs_refresh: true,
        }
    }
}

impl SceneResource for UsdPolicyProjectionState {}

fn usd_policy_projection_due(
    state: Res<UsdPolicyProjectionState>,
    stages: Res<lunco_usd_bevy_scene::UsdStageRevision>,
    sources: Res<lunco_scripting_rhai_world::source_asset::RhaiSourceAssetRevision>,
    mut failures: MessageReader<
        AssetLoadFailedEvent<lunco_scripting_rhai_world::source_asset::RhaiSource>,
    >,
) -> bool {
    let failed = failures.read().count() != 0;
    state.needs_refresh || stages.is_changed() || sources.is_changed() || failed
}

fn retire_usd_policies(
    mut registry: ResMut<lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    lunco_scripting_rhai_world::policy::project_policies(
        Vec::new(),
        &mut registry,
        journal.as_deref(),
    );
}

enum PolicySource {
    Ready(String),
    Loading,
    Failed,
}

fn resolve_policy_source_file(
    path: &str,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    asset_server: &AssetServer,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    native_paths: Option<&lunco_assets_core::asset_path::PreparedAssetPaths>,
    live: &mut std::collections::HashSet<bevy::asset::AssetPath<'static>>,
    sources: Option<&Assets<lunco_scripting_rhai_world::source_asset::RhaiSource>>,
    pending: &mut std::collections::HashMap<
        bevy::asset::AssetPath<'static>,
        Handle<lunco_scripting_rhai_world::source_asset::RhaiSource>,
    >,
) -> PolicySource {
    let Some(sources) = sources else {
        warn!("[policy] sourcePath '{path}' authored but the RhaiSource asset loader is absent");
        return PolicySource::Failed;
    };
    let asset_id = match lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
        asset_server,
        stage_id,
        path,
        twin_roots,
        native_paths,
    ) {
        Ok(path) => path,
        Err(error) => {
            warn!("[policy] sourcePath '{path}' rejected: {error}");
            return PolicySource::Failed;
        }
    };
    live.insert(asset_id.clone());
    let handle = pending
        .entry(asset_id.clone())
        .or_insert_with(|| asset_server.load(asset_id.clone()));
    let root_failed = asset_server.load_state(&*handle).is_failed();
    let dependencies_failed = asset_server
        .recursive_dependency_load_state(&*handle)
        .is_failed();
    if root_failed || dependencies_failed {
        warn!(
            "[policy] failed to load sourcePath '{path}' as '{asset_id}' via AssetServer \
             (root_failed={root_failed}, dependencies_failed={dependencies_failed})"
        );
        return PolicySource::Failed;
    }
    if !asset_server.is_loaded_with_dependencies(&*handle) {
        return PolicySource::Loading;
    }
    match sources.get(&*handle) {
        Some(src) => PolicySource::Ready(src.text.clone()),
        None => PolicySource::Loading,
    }
}

#[allow(clippy::type_complexity)]
fn project_usd_policies(
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    roots: Query<&lunco_usd_bevy_scene::UsdPrimPath, With<lunco_usd_bevy_scene::UsdSceneRoot>>,
    mut registry: ResMut<lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    asset_server: Res<AssetServer>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
    stage_revision: Res<lunco_usd_bevy_scene::UsdStageRevision>,
    sources: Option<Res<Assets<lunco_scripting_rhai_world::source_asset::RhaiSource>>>,
    mut state: ResMut<UsdPolicyProjectionState>,
    source_revision: Res<lunco_scripting_rhai_world::source_asset::RhaiSourceAssetRevision>,
    mut scene_changes: Option<MessageReader<lunco_usd_bevy_scene::UsdSceneChangeBatch>>,
    mut source_failures: MessageReader<
        AssetLoadFailedEvent<lunco_scripting_rhai_world::source_asset::RhaiSource>,
    >,
) {
    if roots.iter().any(|prim| {
        canonical
            .get(prim.stage_handle.id())
            .is_some_and(|stage| !stage.native_asset_paths_ready())
    }) {
        return;
    }
    let UsdPolicyProjectionState {
        pending,
        authored_cache,
        last,
        needs_refresh,
    } = &mut *state;
    let failed_policy_source = source_failures.read().fold(false, |failed, event| {
        failed || pending.values().any(|handle| handle.id() == event.id)
    });
    let stage_changed = stage_revision.is_changed();
    let source_changed = source_revision.is_changed();
    if !stage_changed && !source_changed && !failed_policy_source && !*needs_refresh {
        return;
    }
    *needs_refresh = false;
    let (root_ids, signal) = {
        let _span = bevy::log::info_span!("usd_policy_root_generation_scan").entered();
        let root_ids: Vec<_> = roots.iter().map(|prim| prim.stage_handle.id()).collect();
        let signal = root_ids
            .iter()
            .map(|id| {
                let state = stages.get(*id).map(|stage_asset| {
                    (
                        std::sync::Arc::as_ptr(&stage_asset.projection_plan) as usize,
                        canonical.generation_for(*id),
                    )
                });
                (*id, state)
            })
            .collect::<std::collections::HashSet<_>>();
        (root_ids, signal)
    };
    if last.as_ref().is_some_and(|last| *last == signal) && !source_changed && !failed_policy_source
    {
        return;
    }
    let root_plans_changed = last.as_ref().is_none_or(|previous| {
        let previous_roots = previous
            .iter()
            .map(|(id, state)| (*id, state.map(|(plan, _)| plan)))
            .collect::<std::collections::HashSet<_>>();
        let current_roots = signal
            .iter()
            .map(|(id, state)| (*id, state.map(|(plan, _)| plan)))
            .collect::<std::collections::HashSet<_>>();
        previous_roots != current_roots
    });
    *last = Some(signal);
    let scene_changes = scene_changes
        .as_mut()
        .map(|reader| reader.read().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut policy_facts_changed = root_plans_changed;

    let authored_by_stage = {
        let _span = bevy::log::info_span!("usd_policy_extract_authored_facts").entered();
        let loaded_roots = root_ids
            .iter()
            .copied()
            .filter(|id| stages.get(*id).is_some())
            .collect::<std::collections::HashSet<_>>();
        authored_cache.retain(|id, _| loaded_roots.contains(id));

        root_ids
            .iter()
            .filter_map(|stage_id| {
                let stage_asset = stages.get(*stage_id)?;
                let generation = canonical.generation_for(*stage_id);
                let cached = authored_cache.get(stage_id).cloned();
                let policies = if let Some(cached) = cached {
                    if cached.generation == generation
                        && std::sync::Arc::ptr_eq(
                            &cached.projection_plan,
                            &stage_asset.projection_plan,
                        )
                    {
                        let _span =
                            bevy::log::info_span!("usd_policy_authored_facts_cache_hit").entered();
                        std::sync::Arc::clone(&cached.policies)
                    } else if std::sync::Arc::ptr_eq(
                        &cached.projection_plan,
                        &stage_asset.projection_plan,
                    ) && cached.generation < generation
                    {
                        let batches = stage_batches_cover_generations(
                            *stage_id,
                            cached.generation,
                            generation,
                            &scene_changes,
                        );
                        let affects_policy = batches.as_ref().is_none_or(|batches| {
                            let (reader, _) = canonical.reader_for(*stage_id, stage_asset);
                            match reader {
                                lunco_usd_bevy_stage::read::UsdReadSource::Prepared(_) => true,
                                lunco_usd_bevy_stage::read::UsdReadSource::Live(reader) => {
                                    batches_affect_policy_facts(
                                        &reader,
                                        batches,
                                        &cached.policy_prim_paths,
                                    )
                                }
                            }
                        });
                        if affects_policy {
                            policy_facts_changed = true;
                            let _span =
                                bevy::log::info_span!("usd_policy_authored_facts_cache_invalidate")
                                    .entered();
                            let (policies, policy_prim_paths) =
                                extract_usd_policies_for_stage(*stage_id, stage_asset, &canonical);
                            let policies = std::sync::Arc::from(policies);
                            authored_cache.insert(
                                *stage_id,
                                CachedAuthoredPolicies {
                                    projection_plan: std::sync::Arc::clone(
                                        &stage_asset.projection_plan,
                                    ),
                                    generation,
                                    policies: std::sync::Arc::clone(&policies),
                                    policy_prim_paths: std::sync::Arc::new(policy_prim_paths),
                                },
                            );
                            policies
                        } else {
                            let policies = std::sync::Arc::clone(&cached.policies);
                            authored_cache.insert(
                                *stage_id,
                                CachedAuthoredPolicies {
                                    projection_plan: std::sync::Arc::clone(
                                        &stage_asset.projection_plan,
                                    ),
                                    generation,
                                    policies: std::sync::Arc::clone(&policies),
                                    policy_prim_paths: std::sync::Arc::clone(
                                        &cached.policy_prim_paths,
                                    ),
                                },
                            );
                            policies
                        }
                    } else {
                        policy_facts_changed = true;
                        let _span =
                            bevy::log::info_span!("usd_policy_authored_facts_cache_miss").entered();
                        let (policies, policy_prim_paths) = extract_usd_policies_after_cache_miss(
                            *stage_id,
                            stage_asset,
                            &canonical,
                            &scene_changes,
                        );
                        let policies = std::sync::Arc::from(policies);
                        authored_cache.insert(
                            *stage_id,
                            CachedAuthoredPolicies {
                                projection_plan: std::sync::Arc::clone(
                                    &stage_asset.projection_plan,
                                ),
                                generation,
                                policies: std::sync::Arc::clone(&policies),
                                policy_prim_paths: std::sync::Arc::new(policy_prim_paths),
                            },
                        );
                        policies
                    }
                } else {
                    policy_facts_changed = true;
                    let _span =
                        bevy::log::info_span!("usd_policy_authored_facts_cache_miss").entered();
                    let (policies, policy_prim_paths) = extract_usd_policies_after_cache_miss(
                        *stage_id,
                        stage_asset,
                        &canonical,
                        &scene_changes,
                    );
                    let policies = std::sync::Arc::from(policies);
                    authored_cache.insert(
                        *stage_id,
                        CachedAuthoredPolicies {
                            projection_plan: std::sync::Arc::clone(&stage_asset.projection_plan),
                            generation,
                            policies: std::sync::Arc::clone(&policies),
                            policy_prim_paths: std::sync::Arc::new(policy_prim_paths),
                        },
                    );
                    policies
                };
                Some(policies)
            })
            .collect::<Vec<_>>()
    };
    if !policy_facts_changed && !source_changed && !failed_policy_source {
        return;
    }
    let mut live = std::collections::HashSet::new();

    let mut desired = Vec::with_capacity(
        authored_by_stage
            .iter()
            .map(|policies| policies.len())
            .sum(),
    );
    {
        let _span = bevy::log::info_span!("usd_policy_resolve_source_assets").entered();
        for authored in authored_by_stage
            .iter()
            .flat_map(|policies| policies.iter())
        {
            let source = if let Some(source) = &authored.inline_source {
                source.clone()
            } else if let Ok(Some(path)) = &authored.source_path {
                match resolve_policy_source_file(
                    path,
                    authored.stage_id,
                    &asset_server,
                    twin_roots.as_deref(),
                    stages.get(authored.stage_id).and_then(|stage| {
                        canonical.native_asset_paths_for(authored.stage_id, stage)
                    }),
                    &mut live,
                    sources.as_deref(),
                    pending,
                ) {
                    PolicySource::Ready(text) => text,
                    PolicySource::Loading => continue,
                    PolicySource::Failed => continue,
                }
            } else {
                continue;
            };
            desired.push(lunco_scripting_rhai_world::policy::PolicyDef {
                seam: authored.seam.clone(),
                entry: authored.entry.clone(),
                source,
                deterministic: authored.deterministic,
            });
        }
    }
    pending.retain(|path, _| live.contains(path));
    let _span = bevy::log::info_span!("usd_policy_compile_and_install").entered();
    lunco_scripting_rhai_world::policy::project_policies(
        desired,
        &mut registry,
        journal.as_deref(),
    );
}

/// Bookkeeping for the bridge's actual engine registrations. This survives
/// scene reset so retirement still knows names removed earlier by Twin closure.
#[derive(Resource, Default)]
struct PolicySynthesizerRegistrations(std::collections::BTreeSet<String>);

fn sync_policy_synthesizers(
    registry: Res<lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry>,
    mut synthesizers: ResMut<lunco_usd_sim_domain::synthesis::SynthesizerRegistry>,
    mut registered: ResMut<PolicySynthesizerRegistrations>,
) {
    let active_synthesizers: std::collections::BTreeSet<String> = registry
        .policies
        .iter()
        .filter_map(|policy| policy.seam.strip_prefix("synth.").map(str::to_string))
        .collect();
    for name in registered.0.difference(&active_synthesizers) {
        if name == DEFAULT_DOMAIN_SYNTHESIZER || name == ACTUATOR_WRENCH_DOMAIN_SYNTHESIZER {
            continue;
        }
        lunco_usd_sim_domain::synthesis::unregister_hook_synthesizer(&mut synthesizers, name);
    }
    for name in active_synthesizers.difference(&registered.0) {
        lunco_usd_sim_domain::synthesis::register_hook_synthesizer(&mut synthesizers, name.clone());
    }
    registered.0 = active_synthesizers;
}

/// Author or hot-replace a Rhai policy as a `LunCoPolicy` USD prim.
#[lunco_core::Command(default, simulation)]
pub struct SetRhaiPolicy {
    /// Prim name under the mounted scene's `Policies` scope.
    pub name: String,
    /// The hook seam (id).
    pub seam: String,
    /// The Rhai entry function name.
    pub entry: String,
    /// The Rhai source defining `entry` and its helpers.
    pub source: String,
    /// Whether the policy is deterministic.
    pub deterministic: bool,
}

#[lunco_core::on_command(SetRhaiPolicy)]
fn on_set_rhai_policy(
    trigger: On<SetRhaiPolicy>,
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    roots: Query<&lunco_usd_bevy_scene::UsdPrimPath, With<lunco_usd_bevy_scene::UsdSceneRoot>>,
    mut commands: Commands,
) {
    use lunco_usd_core::commands::ApplyUsdOps;
    use lunco_usd_document::document::{LayerId, UsdOp};

    let cmd = trigger.event();
    let roots: Vec<_> = roots.iter().collect();
    let [root] = roots.as_slice() else {
        warn!(
            "[policy] SetRhaiPolicy needs exactly one mounted USD scene (found {})",
            roots.len()
        );
        return;
    };
    let Some(doc) = lunco_usd_bevy_twin::scene_document_for(&backed, root.stage_handle.id()) else {
        warn!(
            "[policy] the mounted scene is not Twin document-backed; open it through a Twin to author a policy"
        );
        return;
    };
    let mounted_root = root.path.trim_end_matches('/');
    let mounted_root = if mounted_root.is_empty() {
        "/"
    } else {
        mounted_root
    };
    let base = if cmd.name.is_empty() {
        &cmd.seam
    } else {
        &cmd.name
    };
    let mut name: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    if name.is_empty() {
        name = "policy".to_string();
    }
    let policies_path = if mounted_root == "/" {
        "/Policies".to_string()
    } else {
        format!("{mounted_root}/Policies")
    };
    let prim = format!("{policies_path}/{name}");
    let root = LayerId::root();
    let ops = vec![
        UsdOp::AddPrim {
            edit_target: root.clone(),
            parent_path: mounted_root.into(),
            name: "Policies".into(),
            type_name: Some("Scope".into()),
            reference: None,
            reference_prim_path: None,
        },
        UsdOp::AddPrim {
            edit_target: root.clone(),
            parent_path: policies_path,
            name,
            type_name: Some("LunCoPolicy".into()),
            reference: None,
            reference_prim_path: None,
        },
        UsdOp::SetAttribute {
            edit_target: root.clone(),
            path: prim.clone(),
            name: "lunco:policy:seam".into(),
            type_name: "string".into(),
            value: cmd.seam.clone(),
        },
        UsdOp::SetAttribute {
            edit_target: root.clone(),
            path: prim.clone(),
            name: "lunco:policy:entry".into(),
            type_name: "string".into(),
            value: cmd.entry.clone(),
        },
        UsdOp::SetAttribute {
            edit_target: root.clone(),
            path: prim.clone(),
            name: "info:sourceCode".into(),
            type_name: "string".into(),
            value: cmd.source.clone(),
        },
        UsdOp::SetAttribute {
            edit_target: root,
            path: prim.clone(),
            name: "lunco:policy:deterministic".into(),
            type_name: "bool".into(),
            value: cmd.deterministic.to_string(),
        },
    ];
    commands.trigger(ApplyUsdOps {
        doc_id: doc,
        parent_gen: None,
        label: format!("Set policy {}", cmd.seam),
        ops,
    });
    info!(
        "[policy] SetRhaiPolicy authored `{prim}` (seam '{}') — journals + projects",
        cmd.seam
    );
}

lunco_core::register_commands!(on_set_rhai_policy);

#[cfg(feature = "networking")]
fn replay_scenario_journal_script(
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    registry: Option<ResMut<lunco_scripting::ScriptRegistry>>,
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
) {
    let (Some(journal), Some(mut registry)) = (journal, registry) else {
        return;
    };
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    let docs: Vec<_> = registry.documents.keys().copied().collect();
    let [doc] = docs.as_slice() else {
        return;
    };
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::Script,
    );
    for (id, op) in pending {
        registry.replay_op(*doc, &op);
        applied.insert(id);
    }
}

#[cfg(feature = "networking")]
fn replay_scenario_journal_tools(
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scoped: Option<ResMut<lunco_scripting_rhai_world::tool_libs::TwinToolLibraries>>,
    pending_files: Option<Res<lunco_scripting_rhai_world::tool_libs::PendingTwinTools>>,
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
    mut replayed_scene: Local<Option<lunco_core_session::ReplicatedSceneOwner>>,
) {
    use lunco_scripting_rhai_world::tool_libs::ToolLibraryOwner;
    let (Some(journal), Some(mut scoped)) = (journal, scoped) else {
        return;
    };
    let owner = if *role == lunco_core_session::NetworkRole::Client {
        // The host's libraries belong to the scene it sent. Its files come
        // first: an entry of the journal is newer than they are.
        let Some(scene) = scene.0.as_ref() else {
            return;
        };
        let owner = ToolLibraryOwner::Scene(scene.clone());
        if !scoped.is_active(&owner)
            || pending_files.is_none_or(|pending| pending.is_loading(&owner))
        {
            return;
        }
        if replayed_scene.as_ref() != Some(scene) {
            *replayed_scene = Some(scene.clone());
            applied.clear();
        }
        owner
    } else {
        let Some(active) = workspace
            .as_deref()
            .and_then(|workspace| workspace.active_twin)
        else {
            return;
        };
        scoped.ensure_active(active);
        ToolLibraryOwner::Twin(active)
    };
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::ToolLibrary,
    );
    for (id, op) in pending {
        if let Some((name, source)) =
            lunco_scripting_rhai_runtime::registration_journal::replay_tool_library(&op)
        {
            if let Err(error) = scoped.register(&owner, &name, &source) {
                warn!("[tool_libs] ignored journal replay outside its active scope: {error}");
            }
        }
        applied.insert(id);
    }
}

#[cfg(feature = "networking")]
fn replay_scenario_journal_timeline(
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    store: Option<ResMut<lunco_scripting_rhai_runtime::timelines::TimelineStore>>,
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
) {
    let (Some(journal), Some(mut store)) = (journal, store) else {
        return;
    };
    let Ok(owner) = lunco_scripting_rhai_runtime::timelines::active_owner(workspace.as_deref())
    else {
        return;
    };
    if !matches!(
        owner,
        lunco_scripting_rhai_runtime::timelines::TimelineOwner::Twin(_)
    ) {
        return;
    }
    store.ensure_scope(owner);
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::Timeline,
    );
    for (id, op) in pending {
        if let Some((name, timeline)) =
            lunco_scripting_rhai_runtime::registration_journal::replay_timeline(&op)
        {
            if let Err(error) = store.insert_for(owner, name, timeline) {
                warn!("[timeline] ignored journal replay outside its active scope: {error:?}");
            }
        }
        applied.insert(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::{AssetId, AssetLoadError, AssetPath};
    use bevy::ecs::message::Messages;

    #[derive(Resource, Default)]
    struct PolicyProjectionRuns(u32);

    fn count_policy_projection(
        mut runs: ResMut<PolicyProjectionRuns>,
        mut state: ResMut<UsdPolicyProjectionState>,
    ) {
        runs.0 += 1;
        state.needs_refresh = false;
    }

    #[test]
    fn scene_lifecycle_releases_policy_sources_and_prepared_facts() {
        let mut app = App::new();
        app.init_resource::<lunco_scripting_rhai_world::policy::ScriptedPolicyRegistry>()
            .init_resource::<lunco_usd_sim_domain::synthesis::SynthesizerRegistry>();
        install_usd_policy_projection(&mut app);
        for _ in 0..3 {
            let plan = std::sync::Arc::new(lunco_usd_bevy_stage::UsdStageProjectionPlan::default());
            let lease = std::sync::Arc::downgrade(&plan);
            let mut state = app.world_mut().resource_mut::<UsdPolicyProjectionState>();
            state.pending.insert(
                AssetPath::parse("source.rhai").into_owned(),
                Handle::default(),
            );
            state.authored_cache.insert(
                AssetId::default(),
                CachedAuthoredPolicies {
                    projection_plan: plan,
                    generation: 0,
                    policies: Default::default(),
                    policy_prim_paths: Default::default(),
                },
            );
            state.last = Some(Default::default());
            state.needs_refresh = false;
            app.world_mut()
                .resource_mut::<PolicySynthesizerRegistrations>()
                .0
                .insert("retired_probe".into());
            lunco_usd_sim_domain::synthesis::register_hook_synthesizer(
                &mut app
                    .world_mut()
                    .resource_mut::<lunco_usd_sim_domain::synthesis::SynthesizerRegistry>(),
                "retired_probe",
            );
            lunco_core::run_scene_teardown(app.world_mut());
            let state = app.world().resource::<UsdPolicyProjectionState>();
            assert!(state.pending.is_empty());
            assert!(state.authored_cache.is_empty());
            assert!(state.last.is_none());
            assert!(state.needs_refresh);
            assert!(
                lease.upgrade().is_none(),
                "retired policy facts must release their plan"
            );
            assert!(
                app.world()
                    .resource::<lunco_usd_sim_domain::synthesis::SynthesizerRegistry>()
                    .get(DEFAULT_DOMAIN_SYNTHESIZER)
                    .is_some()
            );
            assert!(
                app.world()
                    .resource::<lunco_usd_sim_domain::synthesis::SynthesizerRegistry>()
                    .get("retired_probe")
                    .is_none(),
                "registrations retire even after their policy definitions are gone"
            );
        }
    }

    #[test]
    fn runtime_build_identity_stamps_missing_hosts_and_preserves_supplied_identity() {
        let mut app = App::new();
        install_build_identity(&mut app);
        assert_eq!(
            app.world().resource::<lunco_core::BuildIdentity>(),
            &lunco_core::BuildIdentity::new(
                lunco_luncosim_core::PRODUCT_VERSION,
                lunco_luncosim_core::GIT_SHA,
                lunco_luncosim_core::REPOSITORY_URL,
            ),
        );

        let host_identity =
            lunco_core::BuildIdentity::new("host-version", "host-revision", "host-repo");
        app.insert_resource(host_identity.clone());
        install_build_identity(&mut app);
        assert_eq!(
            app.world().resource::<lunco_core::BuildIdentity>(),
            &host_identity,
        );
    }

    #[test]
    fn twin_globe_mesh_budget_uses_positive_integer_bytes() {
        use lunco_workspace::TwinSettingValue;

        let default = 44 * 1024 * 1024;
        assert_eq!(parse_twin_globe_lod_mesh_budget(None, default), Ok(default));
        assert_eq!(
            parse_twin_globe_lod_mesh_budget(
                Some(&TwinSettingValue::Integer(96 * 1024 * 1024)),
                default,
            ),
            Ok(96 * 1024 * 1024),
        );
        assert!(
            parse_twin_globe_lod_mesh_budget(Some(&TwinSettingValue::Integer(0)), default,)
                .is_err()
        );
        assert!(
            parse_twin_globe_lod_mesh_budget(Some(&TwinSettingValue::Integer(-1)), default,)
                .is_err()
        );
        assert!(
            parse_twin_globe_lod_mesh_budget(Some(&TwinSettingValue::Number(96.0)), default,)
                .is_err()
        );
    }

    #[test]
    fn active_twin_globe_mesh_budget_applies_and_invalidates_on_workspace_changes() {
        use lunco_workspace::{TwinMode, WorkspaceResource};

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "luncosim-globe-budget-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create temporary Twin directory");
        std::fs::write(
            root.join("twin.toml"),
            format!(
                "name = \"budget-test\"\nversion = \"0.1.0\"\n\n[settings]\n\"{TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET}\" = {}\n",
                96 * 1024 * 1024,
            ),
        )
        .expect("write temporary Twin manifest");
        let TwinMode::Twin(twin) = TwinMode::open(&root).expect("open temporary Twin") else {
            panic!("manifest should open as a Twin");
        };

        let mut app = App::new();
        app.init_resource::<WorkspaceResource>()
            .init_resource::<lunco_celestial_spatial::GlobeLodBudget>()
            .add_systems(
                PreUpdate,
                sync_twin_globe_lod_mesh_budget.run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<WorkspaceResource>
                        .and_then(
                            bevy::ecs::schedule::common_conditions::resource_exists::<
                                lunco_celestial_spatial::GlobeLodBudget,
                            >,
                        )
                        .and_then(
                            bevy::ecs::schedule::common_conditions::resource_changed::<
                                WorkspaceResource,
                            >,
                        ),
                ),
            );
        app.update();
        let twin_id = app
            .world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(twin);
        app.update();
        {
            let budget = app
                .world()
                .resource::<lunco_celestial_spatial::GlobeLodBudget>();
            assert_eq!(budget.max_resident_mesh_bytes, 96 * 1024 * 1024);
            assert!(budget.resident_mesh_budget_valid);
        }

        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .twin_mut(twin_id)
            .expect("active Twin remains mounted")
            .manifest
            .as_mut()
            .expect("Twin has manifest")
            .set_setting(
                TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET,
                lunco_workspace::TwinSettingValue::Number(128.0),
            )
            .expect("setting key and finite number are valid Twin scalars");
        app.update();
        assert!(
            !app.world()
                .resource::<lunco_celestial_spatial::GlobeLodBudget>()
                .resident_mesh_budget_valid
        );

        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .twin_mut(twin_id)
            .expect("active Twin remains mounted")
            .manifest
            .as_mut()
            .expect("Twin has manifest")
            .set_setting(
                TWIN_GLOBE_LOD_RESIDENT_MESH_BUDGET,
                lunco_workspace::TwinSettingValue::Integer(128 * 1024 * 1024),
            )
            .expect("setting key and integer are valid Twin scalars");
        app.update();
        let budget = app
            .world()
            .resource::<lunco_celestial_spatial::GlobeLodBudget>();
        assert_eq!(budget.max_resident_mesh_bytes, 128 * 1024 * 1024);
        assert!(budget.resident_mesh_budget_valid);

        drop(app);
        std::fs::remove_dir_all(root).expect("remove temporary Twin directory");
    }

    #[test]
    fn scene_lifecycle_policy_projection_wakes_on_reset_owner_revisions_and_source_failure() {
        use lunco_scripting_rhai_world::source_asset::{RhaiSource, RhaiSourceAssetRevision};
        use lunco_usd_bevy_scene::UsdStageRevision;

        let mut app = App::new();
        app.init_resource::<UsdStageRevision>()
            .init_resource::<RhaiSourceAssetRevision>()
            .init_scene_resource::<UsdPolicyProjectionState>()
            .init_resource::<PolicyProjectionRuns>()
            .add_message::<AssetLoadFailedEvent<RhaiSource>>()
            .add_systems(
                Update,
                count_policy_projection.run_if(usd_policy_projection_due),
            );

        app.update();
        app.update();
        let settled = app.world().resource::<PolicyProjectionRuns>().0;
        app.update();
        assert_eq!(app.world().resource::<PolicyProjectionRuns>().0, settled);

        lunco_core::run_scene_teardown(app.world_mut());
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 1
        );
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 1
        );
        let settled = app.world().resource::<PolicyProjectionRuns>().0;

        app.world_mut().resource_mut::<UsdStageRevision>().bump();
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 1
        );
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 1
        );

        *app.world_mut().resource_mut::<RhaiSourceAssetRevision>() =
            RhaiSourceAssetRevision::default();
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 2
        );
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 2
        );

        app.world_mut()
            .resource_mut::<Messages<AssetLoadFailedEvent<RhaiSource>>>()
            .write(AssetLoadFailedEvent {
                id: AssetId::default(),
                path: AssetPath::parse("missing.rhai").into_owned(),
                error: AssetLoadError::AssetMetaReadError,
            });
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 3
        );
        app.update();
        assert_eq!(
            app.world().resource::<PolicyProjectionRuns>().0,
            settled + 3
        );
    }
}
