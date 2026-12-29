//! Scoped settings shared by workspace opens and the settings UI.

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use lunco_settings::SettingsSection;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Twin manifest key for the automatic-loading override.
pub const SCENE_LOAD_DEFAULT_KEY: &str = "scene.load_default";
lunco_twin::declare_twin_setting! {
    key: SCENE_LOAD_DEFAULT_KEY,
    kind: Bool,
    owner: "lunco-workspace",
    description: "Load the Twin's default scene when the Twin opens.",
}
const SCENE_SECTION: &str = "scene";
const LOAD_DEFAULT_FIELD: &str = "load_default";

/// Global preference for automatic Twin scene loading.
#[derive(Resource, Reflect, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[reflect(Resource)]
#[serde(default)]
pub struct SceneLoadingSettings {
    /// Load the authored default when opening a Twin without an explicit scene.
    pub load_default: bool,
}

impl Default for SceneLoadingSettings {
    fn default() -> Self {
        Self { load_default: true }
    }
}

impl SettingsSection for SceneLoadingSettings {
    const KEY: &'static str = SCENE_SECTION;
}

/// Project-local overrides; absent fields inherit the global value.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSceneSettings {
    /// Override the automatic loading preference for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_default: Option<bool>,
}

impl SettingsSection for ProjectSceneSettings {
    const KEY: &'static str = SCENE_SECTION;
}

/// Process-wide command-line override. It is never persisted.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneLoadingCli(pub Option<bool>);

/// Parse the scene-loading flags, rejecting contradictory choices.
pub fn parse_scene_loading_cli(args: &[String]) -> Result<SceneLoadingCli, String> {
    let mut value = None;
    for arg in args {
        let next = match arg.as_str() {
            "--load-default-scene" => true,
            "--no-load-default-scene" => false,
            _ => continue,
        };
        if value.is_some_and(|previous| previous != next) {
            return Err(
                "--load-default-scene and --no-load-default-scene cannot be combined".into(),
            );
        }
        value = Some(next);
    }
    Ok(SceneLoadingCli(value))
}

/// The scene-loading decision for the next or admitted Twin open.
pub type SceneLoadingDecision = lunco_settings::scoped::Scoped<bool>;

/// Resolve the persisted scopes, then the process flag.
pub fn resolve_scene_loading(
    system: bool,
    project: Option<bool>,
    twin: Option<bool>,
    cli: Option<bool>,
) -> SceneLoadingDecision {
    lunco_settings::scoped::resolve(system, project, twin)
        .overridden_by(lunco_settings::scoped::SettingScope::Cli, cli)
}

/// Validate and read the Twin's optional automatic-loading override.
pub fn twin_scene_loading_setting(
    manifest: Option<&lunco_twin::TwinManifest>,
) -> Result<Option<bool>, String> {
    match manifest.and_then(|manifest| manifest.setting(SCENE_LOAD_DEFAULT_KEY)) {
        None => Ok(None),
        Some(lunco_twin::TwinSettingValue::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{SCENE_LOAD_DEFAULT_KEY} must be a boolean")),
    }
}

pub use lunco_twin::project_settings_path;

/// Keep the project settings out of version control: `.lunco/` holds what
/// belongs to one computer. A `.gitignore` that is there already is left alone.
/// Every writer of the project settings calls it first.
pub(crate) fn keep_project_settings_local(root: &Path) -> Result<(), String> {
    let path = root.join(".lunco").join(".gitignore");
    match lunco_storage::entry_kind_file_sync(&path) {
        Ok(_) => return Ok(()),
        Err(lunco_storage::StorageError::NotFound) => {}
        Err(error) => return Err(format!("{}: {error}", path.display())),
    }
    lunco_storage::write_file_sync(
        &path,
        b"# Written by LunCoSim: this folder belongs to one computer.\n*\n",
    )
    .map_err(|error| format!("{}: {error}", path.display()))
}

/// Read project overrides. Must run on a worker.
pub fn read_project_scene_settings(root: &Path) -> Result<ProjectSceneSettings, String> {
    lunco_settings::read_optional_section::<ProjectSceneSettings>(&project_settings_path(root))
        .map(|section| section.unwrap_or_default())
}

/// Request a local project override; `None` restores inheritance.
#[lunco_core::Command(default, simulation)]
pub struct SetProjectSceneLoading {
    /// Twin whose project settings are being edited.
    pub twin: u64,
    /// Explicit override or inheritance.
    pub value: Option<bool>,
}

/// Request a local finite-world escape override; `None` restores inheritance.
#[lunco_core::Command(default, simulation)]
pub struct SetProjectPhysicsEscapeGuard {
    /// Twin whose project settings are being edited.
    pub twin: u64,
    /// Explicit override or inheritance.
    pub value: Option<bool>,
}

/// Request a local project override for saving and restoring the View layout.
#[lunco_core::Command(default, window)]
pub struct SetProjectViewStateRestoration {
    /// Twin whose project settings are being edited.
    pub twin: u64,
    /// Explicit override or the default-enabled behavior.
    pub value: Option<bool>,
}

/// Request a local project telemetry channel limit; `None` restores inheritance.
#[lunco_core::Command(default, simulation)]
pub struct SetProjectTelemetryChannelLimit {
    /// Twin whose project settings are being edited.
    pub twin: u64,
    /// Positive channel limit, or inheritance from the system setting.
    pub value: Option<u64>,
}

#[derive(Clone, Copy)]
enum ProjectSettingField {
    SceneLoadDefault,
    FiniteWorldEscapeGuard,
    ViewStateRestoration,
    TelemetryMaxChannels,
}

/// A typed project override; `None` restores inheritance.
#[derive(Clone, Copy)]
enum ProjectSettingValue {
    Bool(Option<bool>),
    Count(Option<usize>),
}

impl ProjectSettingField {
    fn section(self) -> &'static str {
        match self {
            Self::SceneLoadDefault => SCENE_SECTION,
            Self::FiniteWorldEscapeGuard => crate::physics_escape_settings::PHYSICS_SECTION,
            Self::ViewStateRestoration => crate::ui_settings::UI_SECTION,
            Self::TelemetryMaxChannels => crate::telemetry_settings::TELEMETRY_SECTION,
        }
    }

    fn field(self) -> &'static str {
        match self {
            Self::SceneLoadDefault => LOAD_DEFAULT_FIELD,
            Self::FiniteWorldEscapeGuard => {
                crate::physics_escape_settings::FINITE_WORLD_ESCAPE_GUARD_FIELD
            }
            Self::ViewStateRestoration => crate::ui_settings::RESTORE_VIEW_STATE_FIELD,
            Self::TelemetryMaxChannels => crate::telemetry_settings::MAX_CHANNELS_FIELD,
        }
    }
}

struct ProjectWrite {
    twin: crate::TwinId,
    root: PathBuf,
    field: ProjectSettingField,
    value: ProjectSettingValue,
    task: Task<Result<(), String>>,
    revision: std::sync::Arc<std::sync::atomic::AtomicU64>,
    command_id: Option<u64>,
}

/// Outstanding project settings writes. Each root permits one write at a time.
#[derive(Resource, Default)]
pub struct PendingProjectSettingsWrites {
    writes: Vec<ProjectWrite>,
    admitted_commands: std::collections::BTreeSet<u64>,
}

impl PendingProjectSettingsWrites {
    pub(crate) fn has_pending(&self) -> bool {
        !self.writes.is_empty()
    }

    /// Whether a reflected command entered the asynchronous write boundary.
    pub fn was_admitted(&self, id: u64) -> bool {
        self.admitted_commands.contains(&id)
    }

    /// Retire the API adapter's completed command identity.
    pub fn forget_admitted(&mut self, id: u64) {
        self.admitted_commands.remove(&id);
    }
}

#[lunco_core::on_command(SetProjectSceneLoading)]
fn set_project_scene_loading(
    trigger: On<SetProjectSceneLoading>,
    mut workspace: ResMut<crate::WorkspaceResource>,
    mut pending: ResMut<PendingProjectSettingsWrites>,
    opens: Res<crate::open::PendingTwinOpens>,
    active: Res<lunco_core::ActiveCommandId>,
) -> lunco_core::CommandOutcome {
    start_project_write(
        trigger.event().twin,
        ProjectSettingField::SceneLoadDefault,
        ProjectSettingValue::Bool(trigger.event().value),
        &mut workspace,
        &mut pending,
        opens.settings_revision.clone(),
        active.get(),
    )
}

#[lunco_core::on_command(SetProjectPhysicsEscapeGuard)]
fn set_project_physics_escape_guard(
    trigger: On<SetProjectPhysicsEscapeGuard>,
    mut workspace: ResMut<crate::WorkspaceResource>,
    mut pending: ResMut<PendingProjectSettingsWrites>,
    opens: Res<crate::open::PendingTwinOpens>,
    active: Res<lunco_core::ActiveCommandId>,
) -> lunco_core::CommandOutcome {
    start_project_write(
        trigger.event().twin,
        ProjectSettingField::FiniteWorldEscapeGuard,
        ProjectSettingValue::Bool(trigger.event().value),
        &mut workspace,
        &mut pending,
        opens.settings_revision.clone(),
        active.get(),
    )
}

#[lunco_core::on_command(SetProjectViewStateRestoration)]
fn set_project_view_state_restoration(
    trigger: On<SetProjectViewStateRestoration>,
    mut workspace: ResMut<crate::WorkspaceResource>,
    mut pending: ResMut<PendingProjectSettingsWrites>,
    opens: Res<crate::open::PendingTwinOpens>,
    active: Res<lunco_core::ActiveCommandId>,
) -> lunco_core::CommandOutcome {
    start_project_write(
        trigger.event().twin,
        ProjectSettingField::ViewStateRestoration,
        ProjectSettingValue::Bool(trigger.event().value),
        &mut workspace,
        &mut pending,
        opens.settings_revision.clone(),
        active.get(),
    )
}

#[lunco_core::on_command(SetProjectTelemetryChannelLimit)]
fn set_project_telemetry_channel_limit(
    trigger: On<SetProjectTelemetryChannelLimit>,
    mut workspace: ResMut<crate::WorkspaceResource>,
    mut pending: ResMut<PendingProjectSettingsWrites>,
    opens: Res<crate::open::PendingTwinOpens>,
    active: Res<lunco_core::ActiveCommandId>,
) -> lunco_core::CommandOutcome {
    let value = match trigger.event().value.map(usize::try_from).transpose() {
        Ok(value) => crate::telemetry_settings::validate_channel_limit(value).map(|()| value),
        Err(_) => Err(format!(
            "{} is out of range",
            crate::TELEMETRY_MAX_CHANNELS_KEY
        )),
    };
    let value = match value {
        Ok(value) => value,
        Err(error) => {
            warn!("SetProjectTelemetryChannelLimit rejected: {error}");
            return lunco_core::CommandOutcome::Rejected(
                lunco_command_contracts::Reject::InvalidOp(error),
            );
        }
    };
    start_project_write(
        trigger.event().twin,
        ProjectSettingField::TelemetryMaxChannels,
        ProjectSettingValue::Count(value),
        &mut workspace,
        &mut pending,
        opens.settings_revision.clone(),
        active.get(),
    )
}

fn start_project_write(
    twin_raw: u64,
    field: ProjectSettingField,
    value: ProjectSettingValue,
    workspace: &mut crate::WorkspaceResource,
    pending: &mut PendingProjectSettingsWrites,
    revision: std::sync::Arc<std::sync::atomic::AtomicU64>,
    command_id: Option<u64>,
) -> lunco_core::CommandOutcome {
    let id = crate::TwinId::new(twin_raw);
    let Some(twin) = workspace.twin(id) else {
        let error = format!(
            "Cannot update project settings: Twin {} is no longer open",
            id.raw()
        );
        warn!("{error}");
        return lunco_core::CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(
            error,
        ));
    };
    if twin.manifest.is_none() {
        let error = "Cannot update project settings: no authored Twin is open".to_owned();
        warn!("{error}");
        return lunco_core::CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(
            error,
        ));
    }
    let root = twin.root.clone();
    if pending.writes.iter().any(|write| write.root == root) {
        workspace.project_settings_errors.insert(
            id,
            "A project settings update is already in progress".into(),
        );
        warn!(
            "A project settings update is already in progress for {}",
            root.display()
        );
        return lunco_core::CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(
            format!(
                "A project settings update is already in progress for {}",
                root.display()
            ),
        ));
    }
    let path = project_settings_path(&root);
    let project = root.clone();
    revision.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let task = AsyncComputeTaskPool::get().spawn(async move {
        match field {
            ProjectSettingField::SceneLoadDefault => {
                lunco_settings::read_optional_section::<ProjectSceneSettings>(&path)?;
            }
            ProjectSettingField::FiniteWorldEscapeGuard => {
                lunco_settings::read_optional_section::<crate::ProjectPhysicsEscapeSettings>(
                    &path,
                )?;
            }
            ProjectSettingField::ViewStateRestoration => {
                // The typed UI preference reader already defaults malformed
                // optional values during Twin open. The field writer can
                // replace an invalid value without disturbing sibling fields.
            }
            ProjectSettingField::TelemetryMaxChannels => {
                lunco_settings::read_optional_section::<crate::ProjectTelemetrySettings>(&path)?;
            }
        }
        keep_project_settings_local(&project)?;
        match value {
            ProjectSettingValue::Bool(value) => lunco_settings::write_optional_field(
                &path,
                field.section(),
                field.field(),
                value.as_ref(),
            ),
            ProjectSettingValue::Count(value) => lunco_settings::write_optional_field(
                &path,
                field.section(),
                field.field(),
                value.as_ref(),
            ),
        }
    });
    workspace.project_settings_errors.remove(&id);
    workspace.project_settings_pending.insert(id);
    if let Some(command_id) = command_id {
        pending.admitted_commands.insert(command_id);
        while pending.admitted_commands.len() > 1024 {
            pending.admitted_commands.pop_first();
        }
    }
    pending.writes.push(ProjectWrite {
        twin: id,
        root,
        field,
        value,
        task,
        revision,
        command_id,
    });
    lunco_core::CommandOutcome::Pending
}

fn poll_project_settings_writes(
    mut pending: ResMut<PendingProjectSettingsWrites>,
    mut workspace: ResMut<crate::WorkspaceResource>,
    mut results: ResMut<lunco_core::CommandResults>,
) {
    use bevy::tasks::futures_lite::future;
    pending.writes.retain_mut(|write| {
        let Some(result) = future::block_on(future::poll_once(&mut write.task)) else {
            return true;
        };
        write
            .revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Some(id) = write.command_id {
            results.record(
                id,
                result
                    .as_ref()
                    .map(|()| lunco_command_contracts::Ack::default())
                    .map_err(Clone::clone),
            );
        }
        if result.is_ok() {
            let ids: Vec<_> = workspace
                .twins()
                .filter(|(_, twin)| twin.root == write.root)
                .map(|(id, _)| id)
                .collect();
            for id in ids {
                match (write.field, write.value) {
                    (ProjectSettingField::SceneLoadDefault, ProjectSettingValue::Bool(value)) => {
                        if let Some(project) = workspace.project_scene_settings.get_mut(&id) {
                            project.load_default = value;
                        }
                    }
                    (
                        ProjectSettingField::FiniteWorldEscapeGuard,
                        ProjectSettingValue::Bool(value),
                    ) => {
                        if let Some(project) =
                            workspace.project_physics_escape_settings.get_mut(&id)
                        {
                            project.finite_world_escape_guard = value;
                        }
                    }
                    (
                        ProjectSettingField::ViewStateRestoration,
                        ProjectSettingValue::Bool(value),
                    ) => {
                        if let Some(project) = workspace.project_ui_settings.get_mut(&id) {
                            project.restore_view_state = value;
                        }
                    }
                    (
                        ProjectSettingField::TelemetryMaxChannels,
                        ProjectSettingValue::Count(value),
                    ) => {
                        if let Some(project) = workspace.project_telemetry_settings.get_mut(&id) {
                            project.max_channels = value;
                        }
                    }
                    _ => unreachable!("project setting writes pair each field with its value type"),
                }
            }
        }
        if workspace
            .twin(write.twin)
            .is_some_and(|twin| twin.root == write.root)
        {
            workspace.project_settings_pending.remove(&write.twin);
            match result {
                Ok(()) => {
                    workspace.project_settings_errors.remove(&write.twin);
                }
                Err(error) => {
                    warn!("Project settings write failed: {error}");
                    workspace.project_settings_errors.insert(write.twin, error);
                }
            }
        } else if let Err(error) = result {
            warn!("Project settings write failed after Twin closed: {error}");
        }
        false
    });
}

fn finish_project_writes_before_exit(world: &mut World) {
    let exiting = world
        .get_resource::<bevy::ecs::message::Messages<bevy::app::AppExit>>()
        .is_some_and(|messages| !messages.is_empty());
    if !exiting {
        return;
    }
    let writes = std::mem::take(&mut world.resource_mut::<PendingProjectSettingsWrites>().writes);
    for write in writes {
        if let Err(error) = bevy::tasks::block_on(write.task) {
            warn!("Project settings write failed during exit: {error}");
        }
        write
            .revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

fn project_settings_writes_pending(pending: Res<PendingProjectSettingsWrites>) -> bool {
    pending.has_pending()
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<PendingProjectSettingsWrites>()
        .add_systems(
            Update,
            poll_project_settings_writes.run_if(project_settings_writes_pending),
        )
        .add_systems(Last, finish_project_writes_before_exit);
    register_all_commands(app);
}

lunco_core::register_commands!(
    set_project_scene_loading,
    set_project_physics_escape_guard,
    set_project_view_state_restoration,
    set_project_telemetry_channel_limit
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_loading_values_preserve_inheritance_and_unrelated_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = project_settings_path(dir.path());
        assert_eq!(
            read_project_scene_settings(dir.path())
                .unwrap()
                .load_default,
            None
        );
        lunco_storage::write_file_sync(
            &path,
            br#"{"scene":{"other":7},"unrelated":{"keep":true}}"#,
        )
        .unwrap();
        lunco_settings::write_optional_field(&path, "scene", "load_default", Some(&false)).unwrap();
        assert_eq!(
            read_project_scene_settings(dir.path())
                .unwrap()
                .load_default,
            Some(false)
        );
        let stored: serde_json::Value =
            serde_json::from_slice(&lunco_storage::read_file_sync(&path).unwrap()).unwrap();
        assert_eq!(stored["scene"]["other"], 7);
        assert_eq!(stored["unrelated"]["keep"], true);
        let project = Some(false);
        assert_eq!(
            resolve_scene_loading(true, project, None, None),
            SceneLoadingDecision {
                value: false,
                source: lunco_settings::scoped::SettingScope::Project
            }
        );
        assert_eq!(
            resolve_scene_loading(true, project, Some(true), None).source,
            lunco_settings::scoped::SettingScope::Twin
        );
        assert_eq!(
            resolve_scene_loading(true, project, Some(true), Some(false)),
            SceneLoadingDecision {
                value: false,
                source: lunco_settings::scoped::SettingScope::Cli
            }
        );
        lunco_settings::write_optional_field::<bool>(&path, "scene", "load_default", None).unwrap();
        assert_eq!(
            read_project_scene_settings(dir.path())
                .unwrap()
                .load_default,
            None
        );
        let invalid = br#"{"scene":{"load_default":"wrong"}}"#;
        lunco_storage::write_file_sync(&path, invalid).unwrap();
        assert!(
            read_project_scene_settings(dir.path())
                .unwrap_err()
                .contains("expected a boolean")
        );
        assert_eq!(lunco_storage::read_file_sync(&path).unwrap(), invalid);
        assert!(
            parse_scene_loading_cli(&[
                "--load-default-scene".into(),
                "--no-load-default-scene".into()
            ])
            .is_err()
        );
    }
}
