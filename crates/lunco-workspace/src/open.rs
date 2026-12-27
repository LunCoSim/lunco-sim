//! Opening a Twin — the command and the scan pipeline behind it.
//!
//! WHY HERE AND NOT IN THE WORKBENCH. Opening a Twin is a WORKSPACE operation:
//! it walks a folder, adds the result to [`WorkspaceResource`] and fires
//! [`TwinAdded`]. None of that needs a window, and a headless host — which never
//! adds the workbench — must be able to mount the twin whose scenarios it runs.
//!
//! WHAT THE WORKBENCH KEEPS. Exactly one thing: choosing a folder when the
//! caller names none. An empty `path` means "ask the human", which is the
//! workbench's job and nobody else's — it keeps picker-only observers for that
//! case, and the picker fires these same commands back with a resolved path. The
//! open pipeline is not duplicated; there is one implementation and one seam.
//!
//! The same split covers [`OpenFolder`], [`AddFolderToWorkspace`] and
//! [`AddTwin`]. The generic [`lunco_doc_bevy::OpenFile`] command is defined by
//! the document layer; the USD adapter resolves scene paths and reaches this
//! module through [`spawn_twin_scan`].

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use lunco_core::{Command, on_command, register_commands};
use lunco_storage::{StorageEntryKind, StorageError};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};
use lunco_twin::{TwinError, TwinManifest, TwinMode, TwinSettingValue, UsdManifest};

use crate::session::{TwinAdded, TwinClosed, WorkspaceResource};

/// Telemetry event name published when an Open (Twin / Folder / Add) that the
/// user actually asked for produces no workspace root.
///
/// Published at [`Severity::Error`] on the shared telemetry bus, so it reaches
/// every consumer: the black-box
/// log, the API telemetry stream (any subscriber, incl. an automated client
/// watching an Open it requested), and any host observer that cares. The scan
/// runs off-thread, so by the time it fails the click is long gone — without
/// this the user is left staring at an unchanged workspace with the reason only
/// in a terminal they are not watching.
///
/// The workbench's `StatusBusPlugin` forwards error/critical events to the
/// status bar when that UI is present; headless hosts still receive the same
/// event on the shared telemetry bus.
///
/// The payload is a human-readable string naming WHICH command, WHICH path, and
/// WHY — that string is what a status bar / diagnostics row shows verbatim.
pub const TWIN_OPEN_FAILED: &str = "TWIN_OPEN_FAILED";

/// Telemetry event published after a Twin opens with unsupported manifest keys.
///
/// The manifest's known fields remain usable; the Warning payload names ignored
/// paths so users can correct or remove configuration this version cannot apply.
pub const TWIN_MANIFEST_UNKNOWN_FIELDS: &str = "TWIN_MANIFEST_UNKNOWN_FIELDS";

/// Telemetry event published after a Twin opens with `[documents]`
/// declarations that cannot be admitted: an unknown or engine-only role, an
/// unsafe or non-JSON path, or a file the Twin does not contain. Each message
/// names `twin.toml`, the role and the path; the declaration is not read.
pub const TWIN_MANIFEST_DOCUMENTS_INVALID: &str = "TWIN_MANIFEST_DOCUMENTS_INVALID";

/// Scalar wire value accepted by [`SetTwinSetting`]. The command uses a
/// generic value enum rather than a field for each preference, so adding a new
/// Twin setting never changes the Rust command surface.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[reflect(Deserialize)]
#[serde(untagged)]
pub enum TwinSettingInput {
    /// Boolean value.
    Bool(bool),
    /// Signed integer value.
    Integer(i64),
    /// Floating-point value.
    Number(f64),
    /// Text value.
    Text(String),
}

/// Persist one generic project-owned setting on the active Twin.
#[Command(simulation)]
pub struct SetTwinSetting {
    /// Namespaced setting key, for example `ui.camera_status`.
    pub key: String,
    /// Scalar value to persist in the Twin manifest.
    pub value: TwinSettingInput,
}

/// Remove one generic project-owned setting from the active Twin.
#[Command(simulation)]
pub struct ResetTwinSetting {
    /// Namespaced setting key to remove.
    pub key: String,
}

fn into_twin_setting(value: TwinSettingInput) -> TwinSettingValue {
    match value {
        TwinSettingInput::Bool(value) => TwinSettingValue::Bool(value),
        TwinSettingInput::Integer(value) => TwinSettingValue::Integer(value),
        TwinSettingInput::Number(value) => TwinSettingValue::Number(value),
        TwinSettingInput::Text(value) => TwinSettingValue::Text(value),
    }
}

#[on_command(SetTwinSetting)]
fn on_set_twin_setting(
    trigger: On<SetTwinSetting>,
    mut workspace: ResMut<WorkspaceResource>,
    pending: Res<PendingTwinOpens>,
) -> Result<lunco_core::CommandOutcome, String> {
    let event = trigger.event();
    // A key an engine owner declared takes only its declared type.
    if let Some(declaration) = lunco_twin::declared_twin_setting(&event.key) {
        let found = lunco_twin::TwinSettingKind::of(&into_twin_setting(event.value.clone()));
        if found != declaration.kind {
            let error = format!(
                "{} must be {}, found {}",
                event.key,
                declaration.kind.name(),
                found.name()
            );
            warn!("SetTwinSetting rejected: {error}");
            return Ok(lunco_core::CommandOutcome::Rejected(
                lunco_command_contracts::Reject::InvalidOp(error),
            ));
        }
    }
    if event.key == crate::TELEMETRY_MAX_CHANNELS_KEY
        && !matches!(&event.value, TwinSettingInput::Integer(value) if *value > 0)
    {
        let error = format!(
            "{} must be a positive integer",
            crate::TELEMETRY_MAX_CHANNELS_KEY
        );
        warn!("SetTwinSetting rejected: {error}");
        return Ok(lunco_core::CommandOutcome::Rejected(
            lunco_command_contracts::Reject::InvalidOp(error),
        ));
    }
    let value = into_twin_setting(event.value.clone());
    let twin_id = workspace.active_twin;
    let Some(twin_id) = twin_id else {
        warn!("SetTwinSetting requires an active Twin");
        return Err("SetTwinSetting requires an active Twin".into());
    };
    let old = workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(&event.key).cloned());
    let changed = match workspace.twin_mut(twin_id) {
        Some(twin) => match twin.manifest.as_mut() {
            Some(manifest) => match manifest.set_setting(event.key.clone(), value) {
                Ok(changed) => changed,
                Err(error) => {
                    warn!("SetTwinSetting rejected: {error}");
                    return Err(format!("SetTwinSetting rejected: {error}"));
                }
            },
            None => {
                warn!("SetTwinSetting requires a Twin manifest");
                return Err("SetTwinSetting requires a Twin manifest".into());
            }
        },
        None => {
            warn!("SetTwinSetting: active Twin no longer exists");
            return Err("SetTwinSetting: active Twin no longer exists".into());
        }
    };
    if !changed {
        return Ok(lunco_core::CommandOutcome::Succeeded(
            lunco_command_contracts::Ack::default(),
        ));
    }

    if let Err(error) = workspace
        .twin(twin_id)
        .expect("active Twin exists after setting mutation")
        .save_manifest()
    {
        if let Some(twin) = workspace.twin_mut(twin_id) {
            if let Some(manifest) = twin.manifest.as_mut() {
                match old {
                    Some(value) => {
                        manifest.settings.insert(event.key.clone(), value);
                    }
                    None => {
                        manifest.settings.remove(&event.key);
                    }
                }
            }
        }
        let message = format!("SetTwinSetting failed to persist `{}`: {error}", event.key);
        warn!("{message}");
        return Err(message);
    }
    pending
        .settings_revision
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    Ok(lunco_core::CommandOutcome::Succeeded(
        lunco_command_contracts::Ack::default(),
    ))
}

#[on_command(ResetTwinSetting)]
fn on_reset_twin_setting(
    trigger: On<ResetTwinSetting>,
    mut workspace: ResMut<WorkspaceResource>,
    pending: Res<PendingTwinOpens>,
) {
    let event = trigger.event();
    if let Err(error) = TwinManifest::validate_setting_key(&event.key) {
        warn!("ResetTwinSetting rejected: {error}");
        return;
    }
    let Some(twin_id) = workspace.active_twin else {
        warn!("ResetTwinSetting ignored: no active Twin");
        return;
    };
    let Some(old) = workspace
        .twin_mut(twin_id)
        .and_then(|twin| twin.manifest.as_mut())
        .and_then(|manifest| manifest.settings.remove(&event.key))
    else {
        return;
    };

    if let Err(error) = workspace
        .twin(twin_id)
        .expect("active Twin exists after setting removal")
        .save_manifest()
    {
        if let Some(twin) = workspace.twin_mut(twin_id) {
            if let Some(manifest) = twin.manifest.as_mut() {
                manifest.settings.insert(event.key.clone(), old);
            }
        }
        warn!(
            "ResetTwinSetting failed to persist `{}`: {error}",
            event.key
        );
    } else {
        pending
            .settings_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// The one shape every [`TWIN_OPEN_FAILED`] publication takes, so the payload
/// convention cannot drift between the failure arms.
fn twin_open_failed(detail: impl Into<String>) -> TelemetryEvent {
    TelemetryEvent {
        name: TWIN_OPEN_FAILED.into(),
        source: 0,
        severity: Severity::Error,
        data: TelemetryValue::String(detail.into()),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

fn twin_manifest_unknown_fields(path: &std::path::Path, fields: &[String]) -> TelemetryEvent {
    TelemetryEvent {
        name: TWIN_MANIFEST_UNKNOWN_FIELDS.into(),
        source: 0,
        severity: Severity::Warning,
        data: TelemetryValue::String(format!(
            "Opened Twin {} with unsupported twin.toml field(s) ignored: {}. They are not applied and will be removed if the manifest is saved.",
            path.display(),
            fields.join(", ")
        )),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

fn twin_manifest_documents_invalid(path: &std::path::Path, problems: &[String]) -> TelemetryEvent {
    TelemetryEvent {
        name: TWIN_MANIFEST_DOCUMENTS_INVALID.into(),
        source: 0,
        severity: Severity::Warning,
        data: TelemetryValue::String(format!(
            "Opened Twin {} with document declarations that are not read: {}",
            path.display(),
            problems.join("; ")
        )),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

fn inspect_path(path: &std::path::Path) -> Result<StorageEntryKind, StorageError> {
    lunco_storage::entry_kind_file_sync(path)
}

fn storage_io(error: StorageError) -> std::io::Error {
    match error {
        StorageError::Io(error) => error,
        other => std::io::Error::other(other.to_string()),
    }
}

/// Write a new Twin manifest at `path` without indexing the folder.
///
/// The write is deliberately separate from [`create_twin`]: command callers
/// can persist the tiny manifest synchronously and hand the potentially large
/// folder scan to [`spawn_twin_from_path`], keeping the UI responsive. The
/// manifest is the commit point; an existing manifest is never overwritten.
fn require_twin_path(path: &std::path::Path) -> Result<(), TwinError> {
    if path.as_os_str().is_empty() {
        return Err(TwinError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Twin path must not be empty",
            ),
        });
    }
    Ok(())
}

/// The new Twin's name: `name`, or the folder name when it is empty.
fn new_twin_name(path: &std::path::Path, name: &str) -> String {
    if !name.trim().is_empty() {
        return name.trim().to_owned();
    }
    path.file_name()
        .and_then(|part| part.to_str())
        .filter(|part| !part.trim().is_empty())
        .unwrap_or("Untitled Twin")
        .to_owned()
}

fn write_new_twin_manifest(
    path: &std::path::Path,
    name: &str,
    default_scene: &str,
    requires: std::collections::BTreeMap<String, String>,
) -> Result<(), TwinError> {
    require_twin_path(path)?;
    let manifest_path = path.join(lunco_twin::MANIFEST_FILENAME);
    match lunco_storage::entry_kind_no_follow_file_sync(&manifest_path) {
        Ok(_) => {
            return Err(TwinError::AlreadyExists(path.to_path_buf()));
        }
        Err(StorageError::NotFound) => {}
        Err(error) => {
            return Err(TwinError::Io {
                path: manifest_path,
                source: storage_io(error),
            });
        }
    }
    match inspect_path(path) {
        Ok(StorageEntryKind::Directory) | Err(StorageError::NotFound) => {}
        Ok(StorageEntryKind::File) | Ok(StorageEntryKind::Symlink) => {
            return Err(TwinError::NotAFileOrFolder(path.to_path_buf()));
        }
        Err(error) => {
            return Err(TwinError::Io {
                path: path.to_path_buf(),
                source: storage_io(error),
            });
        }
    }
    let mut manifest = TwinManifest::new(new_twin_name(path, name));
    manifest.requires = requires;
    if !default_scene.trim().is_empty() {
        manifest.usd = Some(UsdManifest {
            default_scene: Some(default_scene.trim().to_string()),
            scenes: None,
        });
    }
    manifest.write(&manifest_path)
}

/// The engine's starter folders: `assets/starters/`.
#[cfg(not(target_arch = "wasm32"))]
fn starters_root() -> std::io::Result<std::path::PathBuf> {
    Ok(lunco_assets_core::assets_dir_abs()?.join("starters"))
}

/// Names of the starters `CreateTwin` can copy: each folder under
/// `assets/starters/` that holds a `twin.toml`, sorted. Read once at startup.
#[derive(Resource, Default, Debug, Clone)]
pub struct TwinStarters(pub Vec<String>);

#[cfg(not(target_arch = "wasm32"))]
fn list_twin_starters(mut commands: Commands) {
    let found = starters_root().and_then(|root| {
        let entries = match lunco_storage::read_directory_sync(&root) {
            Ok(entries) => entries,
            Err(StorageError::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(storage_io(error)),
        };
        let mut names: Vec<String> = entries
            .iter()
            .filter(|entry| {
                matches!(
                    inspect_path(&entry.join(lunco_twin::MANIFEST_FILENAME)),
                    Ok(StorageEntryKind::File)
                )
            })
            .filter_map(|entry| entry.file_name()?.to_str().map(str::to_owned))
            .collect();
        names.sort();
        Ok(names)
    });
    match found {
        Ok(names) => commands.insert_resource(TwinStarters(names)),
        Err(error) => {
            commands.insert_resource(TwinStarters::default());
            commands.trigger(TelemetryEvent {
                name: "TWIN_STARTERS_UNAVAILABLE".into(),
                source: 0,
                severity: Severity::Warning,
                data: TelemetryValue::String(format!("cannot list the Twin starters: {error}")),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
        }
    }
}

/// Copy the starter `starter` (a folder under the engine's `assets/starters/`)
/// into `path`, then rewrite its `twin.toml` for this Twin. Nothing in the
/// target is overwritten: an existing file there fails the copy before any
/// file is written.
#[cfg(not(target_arch = "wasm32"))]
fn copy_twin_starter(
    path: &std::path::Path,
    starter: &str,
    name: &str,
    default_scene: &str,
    requires: std::collections::BTreeMap<String, String>,
) -> Result<(), TwinError> {
    let invalid = |message: String| TwinError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, message),
    };
    require_twin_path(path)?;
    if !starter
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(invalid(format!(
            "starter `{starter}` must be a folder name of a-z, 0-9, '-' or '_'"
        )));
    }
    let root = starters_root()
        .map_err(|source| TwinError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .join(starter);
    if !matches!(inspect_path(&root), Ok(StorageEntryKind::Directory)) {
        return Err(invalid(format!(
            "there is no starter `{starter}` in {}",
            root.display()
        )));
    }
    copy_starter_tree(path, &root, name, default_scene, requires)
}

/// Copy every file below the starter folder `root`, except dot entries, into
/// `path`, then give the copied `twin.toml` this Twin's name, a new uuid and
/// `requires`.
#[cfg(not(target_arch = "wasm32"))]
fn copy_starter_tree(
    path: &std::path::Path,
    root: &std::path::Path,
    name: &str,
    default_scene: &str,
    requires: std::collections::BTreeMap<String, String>,
) -> Result<(), TwinError> {
    let invalid = |message: String| TwinError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, message),
    };
    // Dot entries are local state or version control (`.lunco`, `.git`), never
    // starter content.
    let (files, diagnostics) = lunco_assets_core::inventory_files_with(root, |relative, _| {
        relative
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| !name.starts_with('.'))
    });
    if !diagnostics.is_empty() {
        return Err(invalid(diagnostics.join("; ")));
    }
    let relatives = files
        .iter()
        .map(|file| {
            file.strip_prefix(root)
                .map(|relative| relative.to_path_buf())
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    if !relatives
        .iter()
        .any(|relative| relative == std::path::Path::new(lunco_twin::MANIFEST_FILENAME))
    {
        return Err(invalid(format!(
            "starter {} has no twin.toml",
            root.display()
        )));
    }
    for relative in &relatives {
        match lunco_storage::entry_kind_no_follow_file_sync(&path.join(relative)) {
            Err(StorageError::NotFound) => {}
            Ok(_) => {
                return Err(TwinError::Io {
                    path: path.join(relative),
                    source: std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "the folder already has this file; a starter is copied only into a \
                         folder that has none of its files",
                    ),
                });
            }
            Err(error) => {
                return Err(TwinError::Io {
                    path: path.join(relative),
                    source: storage_io(error),
                });
            }
        }
    }
    use lunco_storage::{FileStorage, Storage, StorageHandle};
    let storage = FileStorage::new();
    for (file, relative) in files.iter().zip(&relatives) {
        let io = |at: &std::path::Path, error| TwinError::Io {
            path: at.to_path_buf(),
            source: storage_io(error),
        };
        let bytes = storage
            .read_sync(&StorageHandle::File(file.clone()))
            .map_err(|error| io(file, error))?;
        let target = path.join(relative);
        storage
            .write_new_sync(&StorageHandle::File(target.clone()), &bytes)
            .map_err(|error| io(&target, error))?;
    }
    let manifest_path = path.join(lunco_twin::MANIFEST_FILENAME);
    let mut manifest = TwinManifest::read(&manifest_path)?;
    manifest.name = new_twin_name(path, name);
    manifest.uuid = None;
    manifest.ensure_uuid();
    manifest.requires = requires;
    if !default_scene.trim().is_empty() {
        manifest
            .usd
            .get_or_insert_with(|| UsdManifest {
                default_scene: None,
                scenes: None,
            })
            .default_scene = Some(default_scene.trim().to_string());
    }
    manifest.write(&manifest_path)
}

#[cfg(target_arch = "wasm32")]
fn copy_twin_starter(
    path: &std::path::Path,
    starter: &str,
    _name: &str,
    _default_scene: &str,
    _requires: std::collections::BTreeMap<String, String>,
) -> Result<(), TwinError> {
    Err(TwinError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!("starter `{starter}` cannot be copied in the browser"),
        ),
    })
}

/// Create a new on-disk Twin and return its freshly indexed representation.
///
/// This pure helper is used by tests and headless callers; it writes no
/// `[requires]`. The command-side observer uses the manifest-only half above
/// before starting the asynchronous workspace scan.
pub fn create_twin(path: &std::path::Path, name: &str) -> Result<TwinMode, TwinError> {
    write_new_twin_manifest(path, name, "", Default::default())?;
    TwinMode::open(path)
}

/// Create a new Twin folder and asynchronously add it to the workspace.
/// Empty `path` means "ask the windowed workbench for a folder".
/// Manifest creation failures return terminal errors and preserve the active
/// Twin. Success admits the new folder to the asynchronous workspace scan.
#[Command(default, simulation)]
pub struct CreateTwin {
    /// Target Twin folder. The manifest is created here; missing ancestors are
    /// created by the storage-backed manifest writer.
    pub path: String,
    /// Human-readable name. Empty uses the target folder name.
    pub name: String,
    /// Optional Twin-relative USD stage opened when the Twin is admitted.
    pub default_scene: String,
    /// Optional starter to copy into the new folder: the name of a folder
    /// under the engine's `assets/starters/`. Its `twin.toml` is kept, with
    /// this Twin's name, a new uuid and the current `[requires]` versions.
    /// Empty writes only a minimal `twin.toml`.
    pub starter: String,
}

#[on_command(CreateTwin)]
fn on_create_twin(
    trigger: On<CreateTwin>,
    mut pending: ResMut<PendingTwinOpens>,
    versions: Res<crate::requirements_check::ComponentVersions>,
    mut commands: Commands,
) -> Result<lunco_command_contracts::Ack, String> {
    let event = trigger.event();
    if event.path.is_empty() {
        return Ok(lunco_command_contracts::Ack::default());
    }
    let path = std::path::PathBuf::from(&event.path);
    // A new Twin requires the component versions it is created with.
    let requires = versions
        .versions()
        .iter()
        .map(|(component, version)| (component.clone(), version.to_string()))
        .collect();
    let written = if event.starter.is_empty() {
        write_new_twin_manifest(&path, &event.name, &event.default_scene, requires)
    } else {
        copy_twin_starter(
            &path,
            &event.starter,
            &event.name,
            &event.default_scene,
            requires,
        )
    };
    match written {
        Ok(()) => {
            spawn_twin_from_path(&path, &mut pending, "CreateTwin", TwinOpenMode::Replace);
            Ok(lunco_command_contracts::Ack::default())
        }
        Err(error) => {
            let detail = format!("CreateTwin failed at `{}`: {error}", path.display());
            warn!("{detail}");
            commands.trigger(twin_open_failed(detail.clone()));
            Err(detail)
        }
    }
}

/// Open a Twin folder — strict: the folder must contain a `twin.toml`.
///
/// VS Code semantics: this **replaces** the currently open folders. Use
/// [`AddTwin`] to keep them.
///
/// Empty `path` means "ask the user", which only a windowed host can honour —
/// see the module docs.
#[Command(default, simulation)]
pub struct OpenTwin {
    /// Filesystem path of the Twin root (must contain `twin.toml`).
    /// Empty asks a windowed host to show a folder picker.
    pub path: String,
}

#[on_command(OpenTwin)]
fn on_open_twin(
    trigger: On<OpenTwin>,
    mut pending: ResMut<PendingTwinOpens>,
    mut commands: Commands,
) {
    let path = trigger.event().path.clone();
    if path.is_empty() {
        // "Ask the human" — a windowed host answers this with a picker; a
        // headless one has nobody to ask.
        return;
    }
    let folder = std::path::Path::new(&path);
    let manifest = folder.join(lunco_twin::MANIFEST_FILENAME);
    if !matches!(inspect_path(&manifest), Ok(StorageEntryKind::File)) {
        let detail = format!(
            "OpenTwin failed: `{path}` has no {} — use OpenFolder for plain folders",
            lunco_twin::MANIFEST_FILENAME
        );
        warn!("{detail}");
        commands.trigger(twin_open_failed(detail));
        return;
    }
    spawn_twin_from_path(folder, &mut pending, "OpenTwin", TwinOpenMode::Replace);
}

/// Open a folder as the workspace root — a Twin if it has a `twin.toml`,
/// otherwise a plain folder Twin (a first-class mode, no manifest required).
///
/// VS Code semantics: this **replaces** the current workspace folders. Use
/// [`AddFolderToWorkspace`] to keep them.
///
/// Unlike [`OpenTwin`], an empty `path` is an ERROR rather than a picker
/// request — a windowed host dispatches `ShowOpenFolderPicker` for that.
#[Command(default, simulation)]
pub struct OpenFolder {
    /// Filesystem path of the folder to open.
    pub path: String,
}

#[on_command(OpenFolder)]
fn on_open_folder(
    trigger: On<OpenFolder>,
    mut pending: ResMut<PendingTwinOpens>,
    mut commands: Commands,
) {
    let path = trigger.event().path.clone();
    if path.is_empty() {
        warn!(
            "[OpenFolder] fired with empty path — ignoring (use ShowOpenFolderPicker for dialog)"
        );
        return;
    }
    let folder = std::path::Path::new(&path);
    if matches!(
        inspect_path(&folder.join(lunco_twin::MANIFEST_FILENAME)),
        Ok(StorageEntryKind::File)
    ) {
        info!(
            "[OpenFolder] {} contains {} — routing to OpenTwin",
            path,
            lunco_twin::MANIFEST_FILENAME
        );
        commands.trigger(OpenTwin { path });
        return;
    }
    // VS Code semantics: "Open Folder" *replaces* the current workspace
    // folders. The replacement is committed only after the off-thread scan
    // succeeds; callers that want to keep existing roots and add another fire
    // `AddFolderToWorkspace` instead.
    spawn_twin_from_path(folder, &mut pending, "OpenFolder", TwinOpenMode::Replace);
}

/// Add a folder to the workspace **without** closing the open ones —
/// VS Code's "Add Folder to Workspace…". A folder with a `twin.toml` routes to
/// [`AddTwin`].
///
/// Empty `path` asks a windowed host for a picker (see the module docs).
#[Command(default, simulation)]
pub struct AddFolderToWorkspace {
    /// Filesystem path of the folder to add. Empty asks for a picker.
    pub path: String,
}

#[on_command(AddFolderToWorkspace)]
fn on_add_folder_to_workspace(
    trigger: On<AddFolderToWorkspace>,
    mut pending: ResMut<PendingTwinOpens>,
    mut commands: Commands,
) {
    let path = trigger.event().path.clone();
    if path.is_empty() {
        return; // windowed hosts answer this with a picker
    }
    let folder = std::path::Path::new(&path);
    if matches!(
        inspect_path(&folder.join(lunco_twin::MANIFEST_FILENAME)),
        Ok(StorageEntryKind::File)
    ) {
        info!(
            "[AddFolderToWorkspace] {} contains {} — routing to AddTwin",
            path,
            lunco_twin::MANIFEST_FILENAME
        );
        commands.trigger(AddTwin { path });
        return;
    }
    spawn_twin_from_path(
        folder,
        &mut pending,
        "AddFolderToWorkspace",
        TwinOpenMode::Add,
    );
}

/// Strict variant of [`AddFolderToWorkspace`] — requires a `twin.toml`.
///
/// Empty `path` asks a windowed host for a picker (see the module docs).
#[Command(default, simulation)]
pub struct AddTwin {
    /// Filesystem path of the Twin root (must contain `twin.toml`).
    /// Empty asks for a picker.
    pub path: String,
}

#[on_command(AddTwin)]
fn on_add_twin(
    trigger: On<AddTwin>,
    mut pending: ResMut<PendingTwinOpens>,
    mut commands: Commands,
) {
    let path = trigger.event().path.clone();
    if path.is_empty() {
        return; // windowed hosts answer this with a picker
    }
    let folder = std::path::Path::new(&path);
    if !matches!(
        inspect_path(&folder.join(lunco_twin::MANIFEST_FILENAME)),
        Ok(StorageEntryKind::File)
    ) {
        let detail = format!(
            "AddTwin failed: `{path}` has no {} — use AddFolderToWorkspace for plain folders",
            lunco_twin::MANIFEST_FILENAME
        );
        warn!("{detail}");
        commands.trigger(twin_open_failed(detail));
        return;
    }
    spawn_twin_from_path(folder, &mut pending, "AddTwin", TwinOpenMode::Add);
}

/// How a completed asynchronous folder scan is admitted to the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwinOpenMode {
    /// Replace every currently open Twin after the candidate has been scanned.
    Replace,
    /// Add the candidate without closing existing Twins.
    Add,
}

/// Close the active Twin or folder with its documents and scene. Unsaved changes
/// are discarded: the caller asks first.
#[Command(default, simulation)]
pub struct CloseTwin {}

#[on_command(CloseTwin)]
fn on_close_twin(
    _trigger: On<CloseTwin>,
    workspace: Res<WorkspaceResource>,
    mut commands: Commands,
) -> Result<lunco_command_contracts::Ack, String> {
    let id = workspace
        .active_twin
        .ok_or_else(|| "CloseTwin: no Twin is open".to_owned())?;
    commands.queue(move |world: &mut World| close_open_folder(world, id, "CloseTwin"));
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

/// Add a UUID to the active Twin's `twin.toml` and open the Twin again, which
/// closes every other open folder like [`OpenTwin`].
///
/// The UUID is the Twin's identity for network clients, so a host needs one.
/// The Twin is opened again because a mounted source keeps the identity it was
/// opened with. Refused when the Twin has a UUID or a document has unsaved
/// changes.
#[Command(default, simulation)]
pub struct AddTwinUuid {}

#[on_command(AddTwinUuid)]
fn on_add_twin_uuid(
    _trigger: On<AddTwinUuid>,
    workspace: Res<WorkspaceResource>,
    mut pending: ResMut<PendingTwinOpens>,
) -> Result<lunco_command_contracts::Ack, String> {
    let (id, twin) = workspace
        .active_twin
        .and_then(|id| Some((id, workspace.twin(id)?)))
        .ok_or("AddTwinUuid: no Twin is open")?;
    let manifest = twin
        .manifest
        .as_ref()
        .ok_or("AddTwinUuid: the open folder has no twin.toml")?;
    if let Some(uuid) = manifest.uuid {
        return Err(format!("AddTwinUuid: the Twin already has UUID {uuid}"));
    }
    if let Some(entry) = workspace
        .documents()
        .iter()
        .find(|entry| entry.has_unsaved_changes())
    {
        return Err(format!(
            "AddTwinUuid opens the Twin again; save `{}` first",
            entry.title
        ));
    }
    let path = twin.root.join(lunco_twin::MANIFEST_FILENAME);
    let uuid = TwinManifest::add_uuid_to_file(&path)
        .map_err(|error| format!("AddTwinUuid cannot change {}: {error}", path.display()))?;
    info!("[AddTwinUuid] added UUID {uuid} to {}", path.display());
    let scene = workspace.scene_override(id).map(str::to_owned);
    spawn_twin_scan(
        &twin.root,
        &mut pending,
        "AddTwinUuid",
        scene,
        TwinOpenMode::Replace,
    );
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

/// Remove one folder/Twin and fire [`TwinClosed`] for it.
fn close_open_folder(world: &mut World, id: crate::TwinId, log_tag: &str) {
    let workspace = world.resource::<WorkspaceResource>();
    let Some(root) = workspace.twin(id).map(|twin| twin.root.clone()) else {
        return;
    };
    let was_active = workspace.active_twin == Some(id);
    world.resource_mut::<WorkspaceResource>().close_twin(id);
    world.trigger(TwinClosed {
        twin: id,
        root,
        was_active,
    });
    world.flush();
    info!("[{log_tag}] closed Twin {id:?}");
}

/// Close every open folder/Twin, firing [`TwinClosed`] for each.
///
/// Shared by the replace-semantics openers ([`OpenTwin`], [`OpenFolder`], and
/// USD's `OpenFile`-on-a-scene adapter), so "replacing the workspace" means
/// the same thing everywhere.
fn close_all_open_folders(world: &mut World, log_tag: &str) {
    let workspace = world.resource::<WorkspaceResource>();
    let ids: Vec<crate::TwinId> = workspace.twins().map(|(id, _)| id).collect();
    for id in ids {
        close_open_folder(world, id, log_tag);
    }
    // Replacement also retires loose files and shared-library editor sessions.
    // Their source caches are application-owned; their open documents are not.
    // Replicated documents belong to the network session, not the workspace.
    let workspace = world.resource::<WorkspaceResource>();
    let docs = workspace
        .documents()
        .iter()
        .filter(|entry| {
            !matches!(
                workspace.runtime_owner_for(entry),
                crate::DocumentRuntimeOwner::Replicated(_)
            )
        })
        .map(|entry| entry.id)
        .collect();
    crate::session::close_documents(world, docs);
}

/// In-flight folder scans. [`TwinMode::open`] walks the filesystem
/// synchronously — large trees (~/.cargo, node_modules, …) easily take seconds
/// to enumerate, and running that on the UI thread freezes the window long
/// enough for the Wayland/X11 compositor to drop the client. Each open
/// dispatches its scan to [`AsyncComputeTaskPool`] and parks the handle here;
/// [`drain_pending_twin_opens`] polls one frame at a time and registers the Twin
/// once the walker finishes.
#[derive(Resource, Default)]
pub struct PendingTwinOpens {
    tasks: Vec<TwinOpenTask>,
    pub(crate) settings_revision: std::sync::Arc<std::sync::atomic::AtomicU64>,
    replacement_generation: u64,
    replacement: Option<PendingWorkspaceReplacement>,
    commits_held: bool,
}

#[derive(Clone, Copy)]
struct PendingWorkspaceReplacement {
    generation: u64,
    scene_pending: bool,
    twin: Option<crate::TwinId>,
}

impl PendingTwinOpens {
    /// Keep scanned Twins uncommitted until [`Self::release_commits`]. The
    /// open stays pending, so the application reports it as loading.
    pub fn hold_commits(&mut self) {
        self.commits_held = true;
    }

    /// Let scanned Twins commit.
    pub fn release_commits(&mut self) {
        self.commits_held = false;
    }

    /// Whether the workspace still owes an open request a terminal outcome.
    pub fn is_pending(&self) -> bool {
        !self.tasks.is_empty() || self.replacement.is_some()
    }

    /// Whether the replacement requested a specific scene path.
    pub fn is_scene_pending(&self) -> bool {
        self.replacement
            .is_some_and(|replacement| replacement.scene_pending)
    }

    /// Whether a workspace replacement has not yet reached scene admission.
    ///
    /// The operation spans its asynchronous scan, deferred workspace commit,
    /// Twin asset mount, and startup scene-command dispatch. Additive scans do
    /// not affect the currently running scene, so they do not hold readiness.
    pub fn is_replacement_pending(&self) -> bool {
        self.replacement.is_some()
    }

    /// Which replacement was requested last. A caller that starts one compares
    /// this to learn that a newer request took its place.
    pub fn replacement_generation(&self) -> u64 {
        self.replacement_generation
    }

    /// Whether the replacement Twin has been committed to the workspace.
    pub fn is_replacement_committed(&self) -> bool {
        self.replacement
            .is_some_and(|replacement| replacement.twin.is_some())
    }

    fn commit_replacement(&mut self, generation: u64, twin: crate::TwinId) {
        if let Some(replacement) = self
            .replacement
            .as_mut()
            .filter(|replacement| replacement.generation == generation)
        {
            replacement.twin = Some(twin);
        }
    }

    fn finish_replacement_generation(&mut self, generation: Option<u64>) {
        let Some(generation) = generation else {
            return;
        };
        if self
            .replacement
            .is_some_and(|replacement| replacement.generation == generation)
        {
            self.replacement = None;
        }
    }

    /// Finish the accepted replacement after its committed Twin reaches a
    /// terminal workspace or scene-lifecycle edge.
    pub fn finish_replacement_for_twin(&mut self, twin: crate::TwinId) -> bool {
        if self
            .replacement
            .is_some_and(|replacement| replacement.twin == Some(twin))
        {
            self.replacement = None;
            true
        } else {
            false
        }
    }

    /// Cancel scans superseded by a newer replacement request. Dropping the
    /// task handles prevents their results from being observed; the candidate
    /// that completes owns the next workspace commit.
    fn cancel_all(&mut self) {
        self.tasks.clear();
    }
}

struct TwinOpenTask {
    task: Task<(u64, Result<PreparedTwinOpen, TwinError>)>,
    path: std::path::PathBuf,
    log_tag: String,
    /// Scene to select once the scan lands, relative to the scanned folder.
    /// `Some` when the caller opened a *scene file* rather than a folder.
    scene: Option<String>,
    /// Replacement is committed only after this task returns a valid Twin.
    mode: TwinOpenMode,
    replacement_generation: Option<u64>,
}

struct PreparedTwinOpen {
    twin: TwinMode,
    settings: Result<PreparedTwinSettings, TwinError>,
}

struct PreparedTwinSettings {
    project_scene: crate::ProjectSceneSettings,
    twin_load_default: Option<bool>,
    project_physics_escape: crate::ProjectPhysicsEscapeSettings,
    project_ui: crate::ProjectUiSettings,
    project_telemetry: crate::ProjectTelemetrySettings,
}

fn prepare_twin_open(twin: TwinMode) -> PreparedTwinOpen {
    let settings = prepare_twin_settings(&twin);
    PreparedTwinOpen { twin, settings }
}

fn refresh_twin_open(twin: TwinMode) -> Result<PreparedTwinOpen, TwinError> {
    match twin {
        TwinMode::Twin(twin) | TwinMode::Folder(twin) => {
            TwinMode::open(&twin.root).map(prepare_twin_open)
        }
        orphan @ TwinMode::Orphan(_) => Ok(prepare_twin_open(orphan)),
    }
}

fn prepare_twin_settings(twin: &TwinMode) -> Result<PreparedTwinSettings, TwinError> {
    let twin = match twin {
        TwinMode::Twin(twin) => twin,
        TwinMode::Folder(_) | TwinMode::Orphan(_) => {
            return Ok(PreparedTwinSettings {
                project_scene: Default::default(),
                twin_load_default: None,
                project_physics_escape: Default::default(),
                project_ui: Default::default(),
                project_telemetry: Default::default(),
            });
        }
    };
    let root = &twin.root;
    let project = crate::scene_settings::read_project_scene_settings(root).map_err(|error| {
        TwinError::Io {
            path: crate::scene_settings::project_settings_path(root),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        }
    })?;
    let twin_load_default = crate::scene_settings::twin_scene_loading_setting(
        twin.manifest.as_ref(),
    )
    .map_err(|error| TwinError::Io {
        path: root.join(lunco_twin::MANIFEST_FILENAME),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
    })?;
    let project_physics_escape =
        crate::read_project_physics_escape_settings(root).map_err(|error| TwinError::Io {
            path: crate::scene_settings::project_settings_path(root),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        })?;
    let project_ui = crate::ui_settings::read_project_ui_settings(root);
    let project_telemetry =
        crate::read_project_telemetry_settings(root).map_err(|error| TwinError::Io {
            path: crate::scene_settings::project_settings_path(root),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        })?;
    crate::twin_telemetry_max_channels(twin.manifest.as_ref()).map_err(|error| TwinError::Io {
        path: root.join(lunco_twin::MANIFEST_FILENAME),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
    })?;
    crate::twin_physics_escape_guard_setting(twin.manifest.as_ref()).map_err(|error| {
        TwinError::Io {
            path: root.join(lunco_twin::MANIFEST_FILENAME),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        }
    })?;
    Ok(PreparedTwinSettings {
        project_scene: project,
        twin_load_default,
        project_physics_escape,
        project_ui,
        project_telemetry,
    })
}

/// Shared helper for Open Folder / Open Twin / Add Folder / Add Twin.
///
/// Spawns the scan asynchronously and parks the handle in [`PendingTwinOpens`].
/// The actual `add_twin` + [`TwinAdded`] firing happens in
/// [`drain_pending_twin_opens`] once the walker returns.
pub fn spawn_twin_from_path(
    folder: &std::path::Path,
    pending: &mut PendingTwinOpens,
    log_tag: &str,
    mode: TwinOpenMode,
) {
    spawn_twin_scan(folder, pending, log_tag, None, mode);
}

/// As [`spawn_twin_from_path`], but selects `scene` (root-relative) once the
/// scan lands — the "opening a scene file IS opening its root" path.
pub fn spawn_twin_scan(
    folder: &std::path::Path,
    pending: &mut PendingTwinOpens,
    log_tag: &str,
    scene: Option<String>,
    mode: TwinOpenMode,
) {
    let scan_path = folder.to_path_buf();
    enqueue_twin_scan(
        move || TwinMode::open(&scan_path),
        folder.to_path_buf(),
        pending,
        log_tag,
        scene,
        mode,
    );
}

/// Admit a caller-prepared root scan through the workspace's single ordered
/// replacement boundary. Asset-aware adapters may resolve a source on their
/// worker before opening it; native and asset requests supersede each other.
pub fn enqueue_twin_scan(
    scan: impl FnOnce() -> Result<TwinMode, TwinError> + Send + 'static,
    path: std::path::PathBuf,
    pending: &mut PendingTwinOpens,
    log_tag: &str,
    scene: Option<String>,
    mode: TwinOpenMode,
) {
    let replacement_generation = if mode == TwinOpenMode::Replace {
        pending.cancel_all();
        let Some(next) = pending.replacement_generation.checked_add(1) else {
            error!("Twin replacement generation exhausted");
            return;
        };
        pending.replacement_generation = next;
        pending.replacement = Some(PendingWorkspaceReplacement {
            generation: next,
            scene_pending: scene.is_some(),
            twin: None,
        });
        Some(next)
    } else {
        None
    };
    match &scene {
        Some(rel) => info!(
            "[{log_tag}] scanning {} for `{rel}` (off-thread)…",
            path.display()
        ),
        None => info!("[{log_tag}] scanning {} (off-thread)…", path.display()),
    }
    let revision = pending
        .settings_revision
        .load(std::sync::atomic::Ordering::Acquire);
    let task =
        AsyncComputeTaskPool::get().spawn(async move { (revision, scan().map(prepare_twin_open)) });
    pending.tasks.push(TwinOpenTask {
        task,
        path,
        log_tag: log_tag.to_string(),
        scene,
        mode,
        replacement_generation,
    });
}

/// Poll each in-flight folder scan. Ready scans add their Twin to the Workspace
/// and fire [`TwinAdded`]; in-flight ones are kept for the next frame.
pub fn drain_pending_twin_opens(
    mut pending: ResMut<PendingTwinOpens>,
    writes: Option<Res<crate::scene_settings::PendingProjectSettingsWrites>>,
    mut commands: Commands,
) {
    use bevy::tasks::futures_lite::future;
    if pending.commits_held
        || pending.tasks.is_empty()
        || writes.as_deref().is_some_and(|writes| writes.has_pending())
    {
        return;
    }
    let mut still_running = Vec::with_capacity(pending.tasks.len());
    let settings_revision = pending.settings_revision.clone();
    for mut entry in std::mem::take(&mut pending.tasks) {
        match future::block_on(future::poll_once(&mut entry.task)) {
            None => still_running.push(entry),
            Some((revision, Ok(prepared)))
                if revision != settings_revision.load(std::sync::atomic::Ordering::Acquire) =>
            {
                let revision = settings_revision.clone();
                entry.task = AsyncComputeTaskPool::get().spawn(async move {
                    let current = revision.load(std::sync::atomic::Ordering::Acquire);
                    (current, refresh_twin_open(prepared.twin))
                });
                still_running.push(entry);
            }
            Some((
                _,
                Ok(PreparedTwinOpen {
                    settings: Err(e), ..
                }),
            )) => {
                pending.finish_replacement_generation(entry.replacement_generation);
                warn!(
                    "[{}] failed to prepare {}: {e}",
                    entry.log_tag,
                    entry.path.display()
                );
                commands.trigger(twin_open_failed(format!(
                    "{} failed: cannot open {} — {e}",
                    entry.log_tag,
                    entry.path.display()
                )));
            }
            Some((
                read_revision,
                Ok(PreparedTwinOpen {
                    twin: twin_mode @ (TwinMode::Twin(_) | TwinMode::Folder(_)),
                    settings: Ok(settings),
                }),
            )) => {
                let revision = settings_revision.clone();
                commands.queue(move |world: &mut World| {
                    if entry.replacement_generation.is_some_and(|generation| {
                        world.resource::<PendingTwinOpens>().replacement_generation != generation
                    }) {
                        return;
                    }
                    let writing = world
                        .get_resource::<crate::scene_settings::PendingProjectSettingsWrites>()
                        .is_some_and(|writes| writes.has_pending());
                    if writing
                        || read_revision != revision.load(std::sync::atomic::Ordering::Acquire)
                    {
                        let next_revision = revision.clone();
                        entry.task = AsyncComputeTaskPool::get().spawn(async move {
                            let current = next_revision.load(std::sync::atomic::Ordering::Acquire);
                            (current, refresh_twin_open(twin_mode))
                        });
                        world.resource_mut::<PendingTwinOpens>().tasks.push(entry);
                        return;
                    }
                    let Some(global) = world
                        .get_resource::<crate::SceneLoadingSettings>()
                        .map(|value| value.load_default)
                    else {
                        world
                            .resource_mut::<PendingTwinOpens>()
                            .finish_replacement_generation(entry.replacement_generation);
                        let detail =
                            "Cannot open Twin: global scene-loading settings are not installed";
                        warn!("{detail}");
                        world.trigger(twin_open_failed(detail));
                        return;
                    };
                    let Some(cli) = world
                        .get_resource::<crate::SceneLoadingCli>()
                        .map(|value| value.0)
                    else {
                        world
                            .resource_mut::<PendingTwinOpens>()
                            .finish_replacement_generation(entry.replacement_generation);
                        let detail = "Cannot open Twin: scene-loading CLI state is not installed";
                        warn!("{detail}");
                        world.trigger(twin_open_failed(detail));
                        return;
                    };
                    let twin = match twin_mode {
                        TwinMode::Twin(twin) | TwinMode::Folder(twin) => twin,
                        TwinMode::Orphan(path) => {
                            world
                                .resource_mut::<PendingTwinOpens>()
                                .finish_replacement_generation(entry.replacement_generation);
                            let detail =
                                format!("Cannot open {}: expected a Twin folder", path.display());
                            warn!("{detail}");
                            world.trigger(twin_open_failed(detail));
                            return;
                        }
                    };
                    let manifest_warnings: Vec<_> = twin
                        .walk()
                        .flat_map(|opened| {
                            let fields = opened.manifest_unknown_fields();
                            let documents = opened.document_declarations();
                            let unknown = (!fields.is_empty())
                                .then(|| twin_manifest_unknown_fields(&opened.root, fields));
                            let invalid = (!documents.problems.is_empty()).then(|| {
                                twin_manifest_documents_invalid(&opened.root, &documents.problems)
                            });
                            unknown.into_iter().chain(invalid)
                        })
                        .collect();
                    if entry.mode == TwinOpenMode::Replace {
                        close_all_open_folders(world, &entry.log_tag);
                    }
                    let decision = crate::scene_settings::resolve_scene_loading(
                        global,
                        settings.project_scene.load_default,
                        settings.twin_load_default,
                        cli,
                    );
                    let mut workspace = world.resource_mut::<WorkspaceResource>();
                    let twin_id = workspace.add_twin(twin);
                    workspace
                        .project_scene_settings
                        .insert(twin_id, settings.project_scene);
                    workspace
                        .project_physics_escape_settings
                        .insert(twin_id, settings.project_physics_escape);
                    workspace
                        .project_ui_settings
                        .insert(twin_id, settings.project_ui);
                    workspace
                        .project_telemetry_settings
                        .insert(twin_id, settings.project_telemetry);
                    workspace.scene_loading_decisions.insert(twin_id, decision);
                    if let Some(rel) = &entry.scene {
                        workspace.scene_overrides.insert(twin_id, rel.clone());
                    }
                    drop(workspace);
                    if let Some(generation) = entry.replacement_generation {
                        world
                            .resource_mut::<PendingTwinOpens>()
                            .commit_replacement(generation, twin_id);
                    }
                    world.trigger(TwinAdded { twin: twin_id });
                    for warning in manifest_warnings {
                        world.trigger(warning);
                    }
                    match &entry.scene {
                        Some(rel) => info!(
                            "[{}] opened {} @ `{rel}`",
                            entry.log_tag,
                            entry.path.display()
                        ),
                        None => info!("[{}] opened {}", entry.log_tag, entry.path.display()),
                    }
                });
            }
            Some((
                _,
                Ok(PreparedTwinOpen {
                    twin: TwinMode::Orphan(_),
                    settings: Ok(_),
                }),
            )) => {
                pending.finish_replacement_generation(entry.replacement_generation);
                warn!(
                    "[{}] {} resolved to Orphan unexpectedly — ignoring",
                    entry.log_tag,
                    entry.path.display()
                );
                commands.trigger(twin_open_failed(format!(
                    "{} failed: cannot open {} — the folder scan produced no workspace root",
                    entry.log_tag,
                    entry.path.display()
                )));
            }
            Some((_, Err(e))) => {
                pending.finish_replacement_generation(entry.replacement_generation);
                warn!(
                    "[{}] failed to index {}: {e}",
                    entry.log_tag,
                    entry.path.display()
                );
                commands.trigger(twin_open_failed(format!(
                    "{} failed: cannot open {} — {e}",
                    entry.log_tag,
                    entry.path.display()
                )));
            }
        }
    }
    pending.tasks = still_running;
}

/// A replacement Twin open owes the mounted scene its successor from the
/// request on, so scene loading covers its scan, commit and mount.
fn publish_scene_replacement_pending(
    pending: Res<PendingTwinOpens>,
    mut published: ResMut<lunco_core::SceneReplacementPending>,
) {
    published.set_if_neq(lunco_core::SceneReplacementPending(
        pending.is_replacement_pending(),
    ));
}

/// Wire `OpenTwin` + the scan pipeline. Added by
/// [`WorkspacePlugin`](crate::session::WorkspacePlugin), so every host that has
/// a workspace can open a Twin — window or no window.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<PendingTwinOpens>()
        .init_resource::<lunco_core::SceneReplacementPending>()
        .add_systems(
            Update,
            (
                drain_pending_twin_opens,
                publish_scene_replacement_pending.run_if(resource_changed::<PendingTwinOpens>),
            )
                .chain(),
        );
    #[cfg(not(target_arch = "wasm32"))]
    app.add_systems(Startup, list_twin_starters);
    register_all_commands(app);
    crate::twin_data::build(app);
    crate::export::build(app);
}

register_commands!(
    on_create_twin,
    on_close_twin,
    on_add_twin_uuid,
    on_open_twin,
    on_open_folder,
    on_add_folder_to_workspace,
    on_add_twin,
    on_set_twin_setting,
    on_reset_twin_setting,
);

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &std::path::Path, text: &str) {
        lunco_storage::write_file_sync(path, text.as_bytes()).unwrap();
    }

    fn starter() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        write(
            &root.path().join(lunco_twin::MANIFEST_FILENAME),
            "name = \"Starter\"\nversion = \"0.1.0\"\nuuid = \"6f9619ff-8b86-d011-b42d-00c04fc964ff\"\n\n\
             [requires]\nengine = \"0.1.0\"\n\n[usd]\ndefault_scene = \"scenes/main.usda\"\n\n\
             [verification]\n[[verification.cases]]\nname = \"Starter::Case\"\n\
             scene = \"scenes/main.usda\"\nscript = \"scenarios/case.rhai\"\n",
        );
        write(&root.path().join("scenes/main.usda"), "#usda 1.0\n");
        write(
            &root.path().join("scenarios/case.rhai"),
            "fn on_start(me, ctx) {}\n",
        );
        write(&root.path().join(".lunco/workspace.json"), "{}\n");
        root
    }

    #[test]
    fn starter_copy_keeps_the_tree_and_makes_the_manifest_this_twins() {
        let starter = starter();
        let target = tempfile::tempdir().unwrap();
        let twin = target.path().join("mine");
        let requires =
            std::collections::BTreeMap::from([("engine".to_owned(), "9.1.0".to_owned())]);
        copy_starter_tree(&twin, starter.path(), "My tank", "", requires.clone()).unwrap();

        assert_eq!(
            lunco_storage::read_file_sync(&twin.join("scenarios/case.rhai")).unwrap(),
            b"fn on_start(me, ctx) {}\n"
        );
        assert!(matches!(
            lunco_storage::entry_kind_file_sync(&twin.join(".lunco")),
            Err(StorageError::NotFound)
        ));
        let manifest = TwinManifest::read(&twin.join(lunco_twin::MANIFEST_FILENAME)).unwrap();
        assert_eq!(manifest.name, "My tank");
        assert_eq!(manifest.requires, requires);
        let uuid = manifest.uuid.expect("the copy has a uuid");
        assert_ne!(uuid.to_string(), "6f9619ff-8b86-d011-b42d-00c04fc964ff");
        assert_eq!(
            manifest.usd.and_then(|usd| usd.default_scene).as_deref(),
            Some("scenes/main.usda")
        );
        let cases = manifest.verification.expect("verification is kept").cases;
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].name, "Starter::Case");
    }

    #[test]
    fn starter_copy_writes_nothing_when_a_target_file_exists() {
        let starter = starter();
        let target = tempfile::tempdir().unwrap();
        write(&target.path().join("scenes/main.usda"), "mine\n");
        let error = copy_starter_tree(target.path(), starter.path(), "", "", Default::default())
            .unwrap_err();
        assert!(
            matches!(&error, TwinError::Io { path, source }
                if path.ends_with("scenes/main.usda")
                    && source.kind() == std::io::ErrorKind::AlreadyExists),
            "{error}"
        );
        assert!(matches!(
            lunco_storage::entry_kind_file_sync(&target.path().join(lunco_twin::MANIFEST_FILENAME)),
            Err(StorageError::NotFound)
        ));
        assert_eq!(
            lunco_storage::read_file_sync(&target.path().join("scenes/main.usda")).unwrap(),
            b"mine\n"
        );
    }

    #[test]
    fn starter_without_a_manifest_is_rejected() {
        let starter = tempfile::tempdir().unwrap();
        write(&starter.path().join("scenes/main.usda"), "#usda 1.0\n");
        let target = tempfile::tempdir().unwrap();
        let error = copy_starter_tree(
            &target.path().join("t"),
            starter.path(),
            "",
            "",
            Default::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("has no twin.toml"), "{error}");
    }

    #[test]
    fn replacement_remains_pending_through_deferred_commit_until_scene_admission() {
        let root = tempfile::tempdir().unwrap();
        lunco_storage::write_file_sync(
            &root.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"gate\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::WorkspacePlugin);

        let mut replacement = PendingTwinOpens::default();
        spawn_twin_from_path(root.path(), &mut replacement, "test", TwinOpenMode::Replace);
        assert!(replacement.is_pending());
        assert!(replacement.is_replacement_pending());
        assert!(!replacement.is_scene_pending());
        let generation = replacement.replacement.unwrap().generation;
        replacement.tasks.clear();
        assert!(replacement.is_pending());
        assert!(replacement.is_replacement_pending());
        let twin = crate::TwinId::new(7);
        replacement.commit_replacement(generation, twin);
        assert!(replacement.is_replacement_committed());
        assert!(!replacement.finish_replacement_for_twin(crate::TwinId::new(8)));
        assert!(replacement.is_replacement_pending());
        assert!(replacement.finish_replacement_for_twin(twin));
        assert!(!replacement.is_replacement_pending());

        let mut additive = PendingTwinOpens::default();
        spawn_twin_from_path(root.path(), &mut additive, "test", TwinOpenMode::Add);
        assert!(additive.is_pending());
        assert!(!additive.is_replacement_pending());
    }

    #[test]
    fn setting_change_during_scan_refreshes_the_scanned_manifest() {
        let root = tempfile::tempdir().unwrap();
        lunco_storage::write_file_sync(
            &root.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"gate\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let TwinMode::Twin(twin) = TwinMode::open(root.path()).unwrap() else {
            panic!("expected Twin")
        };
        let stale = TwinMode::open(root.path()).unwrap();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::WorkspacePlugin);
        let old = app
            .world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(twin);
        let (send, receive) = std::sync::mpsc::channel();
        enqueue_twin_scan(
            move || {
                receive.recv().unwrap();
                Ok(stale)
            },
            root.path().to_path_buf(),
            &mut app.world_mut().resource_mut::<PendingTwinOpens>(),
            "test",
            None,
            TwinOpenMode::Replace,
        );
        app.world_mut().trigger(SetTwinSetting {
            key: crate::scene_settings::SCENE_LOAD_DEFAULT_KEY.into(),
            value: TwinSettingInput::Bool(false),
        });
        send.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().resource::<WorkspaceResource>().active_twin == Some(old) {
            assert!(
                std::time::Instant::now() < deadline,
                "refreshed scan timed out"
            );
            app.update();
            std::thread::yield_now();
        }
        let workspace = app.world().resource::<WorkspaceResource>();
        assert_eq!(
            workspace.scene_loading_decision(workspace.active_twin.unwrap()),
            Some(crate::SceneLoadingDecision {
                value: false,
                source: lunco_settings::scoped::SettingScope::Twin,
            })
        );
    }

    #[test]
    fn a_held_twin_open_stays_pending_until_its_commit_is_released() {
        let root = tempfile::tempdir().unwrap();
        lunco_storage::write_file_sync(
            &root.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"held\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::WorkspacePlugin);
        let mut pending = app.world_mut().resource_mut::<PendingTwinOpens>();
        pending.hold_commits();
        spawn_twin_from_path(root.path(), &mut pending, "test", TwinOpenMode::Replace);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.world().resource::<PendingTwinOpens>().tasks[0]
            .task
            .is_finished()
        {
            assert!(std::time::Instant::now() < deadline, "scan timed out");
            std::thread::yield_now();
        }
        app.update();
        app.update();
        assert!(
            app.world()
                .resource::<lunco_core::SceneReplacementPending>()
                .0,
            "a held open is reported as loading"
        );
        assert_eq!(
            app.world().resource::<WorkspaceResource>().active_twin,
            None
        );

        app.world_mut()
            .resource_mut::<PendingTwinOpens>()
            .release_commits();
        app.update();
        assert!(
            app.world()
                .resource::<WorkspaceResource>()
                .active_twin
                .is_some()
        );
    }

    #[test]
    fn settings_change_refreshes_an_already_prepared_twin_scan() {
        let root = tempfile::tempdir().unwrap();
        lunco_storage::write_file_sync(
            &root.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"gate\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let TwinMode::Twin(twin) = TwinMode::open(root.path()).unwrap() else {
            panic!("expected Twin")
        };
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::WorkspacePlugin);
        let old = app
            .world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(twin);
        {
            let mut pending = app.world_mut().resource_mut::<PendingTwinOpens>();
            spawn_twin_from_path(root.path(), &mut pending, "test", TwinOpenMode::Replace);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.world().resource::<PendingTwinOpens>().tasks[0]
            .task
            .is_finished()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "prepared scan timed out"
            );
            std::thread::yield_now();
        }
        app.world_mut().trigger(SetTwinSetting {
            key: crate::scene_settings::SCENE_LOAD_DEFAULT_KEY.into(),
            value: TwinSettingInput::Bool(false),
        });
        while app.world().resource::<WorkspaceResource>().active_twin == Some(old) {
            assert!(
                std::time::Instant::now() < deadline,
                "refreshed scan timed out"
            );
            app.update();
            std::thread::yield_now();
        }
        let workspace = app.world().resource::<WorkspaceResource>();
        let new = workspace.active_twin.unwrap();
        assert_eq!(
            workspace.scene_loading_decision(new),
            Some(crate::SceneLoadingDecision {
                value: false,
                source: lunco_settings::scoped::SettingScope::Twin,
            })
        );
    }

    #[test]
    fn replacement_drains_teardown_before_twin_added() {
        #[derive(Resource, Default)]
        struct TeardownFinished(bool);
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let old_twin = match create_twin(old.path(), "old").unwrap() {
            TwinMode::Twin(twin) => twin,
            _ => unreachable!(),
        };
        let new_twin = match create_twin(new.path(), "new").unwrap() {
            TwinMode::Twin(twin) => twin,
            _ => unreachable!(),
        };
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::WorkspacePlugin)
            .init_resource::<TeardownFinished>()
            .add_observer(
                |_: On<TwinClosed>, workspace: Res<WorkspaceResource>, mut commands: Commands| {
                    assert_eq!(workspace.twins().count(), 0);
                    commands.queue(|world: &mut World| {
                        world.resource_mut::<TeardownFinished>().0 = true;
                    });
                },
            )
            .add_observer(
                |_: On<TwinAdded>,
                 workspace: Res<WorkspaceResource>,
                 finished: Res<TeardownFinished>| {
                    assert!(finished.0, "deferred teardown must finish before TwinAdded");
                    assert!(
                        workspace.documents().is_empty(),
                        "old documents must be gone before TwinAdded"
                    );
                },
            );
        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(old_twin);
        let old_id = app
            .world()
            .resource::<WorkspaceResource>()
            .twins()
            .next()
            .unwrap()
            .0;
        for (raw, path, runtime_context) in [
            (
                1,
                old.path().join("model.mo"),
                crate::DocumentRuntimeOwner::LocalTwin(old_id),
            ),
            (
                2,
                std::path::PathBuf::from("library/package.mo"),
                crate::DocumentRuntimeOwner::Application,
            ),
        ] {
            app.world_mut()
                .resource_mut::<WorkspaceResource>()
                .add_document(crate::DocumentEntry {
                    id: crate::DocumentId::new(raw),
                    kind: crate::DocumentKindId::new("test"),
                    origin: crate::DocumentOrigin::writable_file(path),
                    runtime_context,
                    title: "old".into(),
                    dirty: false,
                });
        }
        enqueue_twin_scan(
            move || Ok(TwinMode::Twin(new_twin)),
            new.path().to_path_buf(),
            &mut app.world_mut().resource_mut::<PendingTwinOpens>(),
            "test",
            None,
            TwinOpenMode::Replace,
        );
        for _ in 0..1000 {
            app.update();
            if app.world().resource::<PendingTwinOpens>().tasks.is_empty() {
                break;
            }
            std::thread::yield_now();
        }
        let workspace = app.world().resource::<WorkspaceResource>();
        assert_eq!(workspace.twins().next().unwrap().1.root, new.path());
        assert!(workspace.documents().is_empty());
    }

    #[test]
    fn create_twin_writes_manifest_and_can_be_reopened() {
        let tmp = tempfile::tempdir().expect("parent directory");
        let root = tmp.path().join("created-twin");

        let mode = create_twin(&root, "Created Twin").expect("create Twin");
        let TwinMode::Twin(twin) = mode else {
            panic!("created Twin must open in Twin mode");
        };
        assert_eq!(twin.manifest.as_ref().unwrap().name, "Created Twin");
        assert!(matches!(
            lunco_storage::entry_kind_file_sync(&root.join(lunco_twin::MANIFEST_FILENAME)),
            Ok(StorageEntryKind::File)
        ));

        let reopened = TwinMode::open(&root).expect("reopen created Twin");
        assert!(matches!(reopened, TwinMode::Twin(_)));
    }

    #[test]
    fn create_twin_does_not_overwrite_existing_manifest() {
        let tmp = tempfile::tempdir().expect("parent directory");
        let root = tmp.path().join("existing-twin");
        lunco_storage::ensure_directory_sync(&root).expect("Twin directory");
        lunco_storage::write_file_sync(
            &root.join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"original\"\nversion = \"0.1.0\"\n",
        )
        .expect("existing manifest");

        let error = create_twin(&root, "replacement").expect_err("existing Twin must reject");
        assert!(error.to_string().contains("already contains"));
        assert!(
            lunco_storage::read_text_file_sync(&root.join(lunco_twin::MANIFEST_FILENAME))
                .unwrap()
                .contains("original")
        );
    }

    #[test]
    fn create_twin_command_adds_the_new_root_to_workspace() {
        let tmp = tempfile::tempdir().expect("parent directory");
        let root = tmp.path().join("command-twin");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(crate::session::WorkspacePlugin);
        app.update();

        app.world_mut().trigger(CreateTwin {
            path: root.display().to_string(),
            name: "Command Twin".into(),
            default_scene: String::new(),
            starter: String::new(),
        });
        for _ in 0..60 {
            app.update();
            if app.world().resource::<WorkspaceResource>().twins().count() == 1 {
                break;
            }
        }

        let workspace = app.world().resource::<WorkspaceResource>();
        let twin = workspace
            .twins()
            .next()
            .expect("created Twin is registered");
        assert_eq!(twin.1.root, root);
        assert_eq!(twin.1.manifest.as_ref().unwrap().name, "Command Twin");
    }

    #[test]
    fn unknown_manifest_fields_emit_warning_and_do_not_block_open() {
        #[derive(Resource, Default)]
        struct ManifestWarnings(Vec<(String, Severity, String)>);

        let root = tempfile::tempdir().expect("Twin directory");
        lunco_storage::write_file_sync(
            &root.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"legacy\"\nversion = \"0.1.0\"\n\n[downloads]\nsuppress_missing_prompt = true\n",
        )
        .expect("manifest");

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<WorkspaceResource>()
            .init_resource::<PendingTwinOpens>()
            .init_resource::<crate::SceneLoadingSettings>()
            .init_resource::<crate::SceneLoadingCli>()
            .init_resource::<ManifestWarnings>()
            .add_systems(Update, drain_pending_twin_opens)
            .add_observer(
                |trigger: On<TelemetryEvent>, mut warnings: ResMut<ManifestWarnings>| {
                    let event = trigger.event();
                    if event.name == TWIN_MANIFEST_UNKNOWN_FIELDS {
                        let TelemetryValue::String(message) = &event.data else {
                            panic!("manifest warning must include a readable message");
                        };
                        warnings
                            .0
                            .push((event.name.clone(), event.severity, message.clone()));
                    }
                },
            );

        spawn_twin_from_path(
            root.path(),
            &mut app.world_mut().resource_mut::<PendingTwinOpens>(),
            "OpenTwin",
            TwinOpenMode::Replace,
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().resource::<WorkspaceResource>().twins().count() != 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "Twin open did not complete"
            );
            app.update();
            std::thread::yield_now();
        }

        let warnings = &app.world().resource::<ManifestWarnings>().0;
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].0, TWIN_MANIFEST_UNKNOWN_FIELDS);
        assert_eq!(warnings[0].1, Severity::Warning);
        assert!(warnings[0].2.contains("downloads"));
        assert!(warnings[0].2.contains("not applied"));
    }

    #[test]
    fn adding_a_uuid_waits_for_unsaved_documents_and_opens_the_twin_again() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(lunco_twin::MANIFEST_FILENAME);
        lunco_storage::write_file_sync(&path, b"name = \"old\"\nversion = \"0.1.0\"\n").unwrap();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<WorkspaceResource>()
            .init_resource::<crate::SceneLoadingSettings>()
            .init_resource::<crate::SceneLoadingCli>();
        build(&mut app);
        let TwinMode::Twin(twin) = TwinMode::open(root.path()).unwrap() else {
            panic!("a folder with twin.toml is a Twin");
        };
        let unsaved = lunco_doc::DocumentId::new(7);
        let old = {
            let mut workspace = app.world_mut().resource_mut::<WorkspaceResource>();
            workspace.add_document(crate::DocumentEntry {
                id: unsaved,
                kind: crate::DocumentKindId::new("text"),
                origin: lunco_doc::DocumentOrigin::writable_file(root.path().join("notes.txt")),
                runtime_context: crate::DocumentRuntimeOwner::Application,
                title: "notes.txt".into(),
                dirty: true,
            });
            workspace.add_twin(twin)
        };

        app.world_mut().trigger(AddTwinUuid {});
        app.world_mut().flush();
        assert_eq!(TwinManifest::read(&path).unwrap().uuid, None);

        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .document_mut(unsaved)
            .unwrap()
            .dirty = false;
        app.world_mut().trigger(AddTwinUuid {});
        let uuid = TwinManifest::read(&path).unwrap().uuid;
        assert!(uuid.is_some());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().resource::<WorkspaceResource>().active_twin == Some(old) {
            assert!(std::time::Instant::now() < deadline, "reopening timed out");
            app.update();
            std::thread::yield_now();
        }
        let workspace = app.world().resource::<WorkspaceResource>();
        let twin = workspace.twin(workspace.active_twin.unwrap()).unwrap();
        assert_eq!(twin.manifest.as_ref().unwrap().uuid, uuid);
    }

    #[test]
    fn set_twin_setting_command_persists_generic_value_on_active_twin() {
        let tmp = tempfile::tempdir().expect("Twin directory");
        lunco_storage::write_file_sync(
            &tmp.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"Settings Twin\"\nversion = \"0.1.0\"\n",
        )
        .expect("manifest");
        let twin = match TwinMode::open(tmp.path()).expect("open Twin") {
            TwinMode::Twin(twin) => twin,
            other => panic!("expected Twin, got {other:?}"),
        };

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::session::WorkspacePlugin);
        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(twin);

        app.world_mut().trigger(SetTwinSetting {
            key: "ui.camera_status".into(),
            value: TwinSettingInput::Bool(false),
        });

        let manifest = TwinManifest::read(&tmp.path().join(lunco_twin::MANIFEST_FILENAME))
            .expect("persisted manifest");
        assert_eq!(
            manifest.setting("ui.camera_status"),
            Some(&TwinSettingValue::Bool(false))
        );
    }

    #[test]
    fn reset_twin_setting_command_removes_generic_value() {
        let tmp = tempfile::tempdir().expect("Twin directory");
        lunco_storage::write_file_sync(
            &tmp.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"Settings Twin\"\nversion = \"0.1.0\"\n\n[settings]\n\"ui.camera_status\" = true\n",
        )
        .expect("manifest");
        let twin = match TwinMode::open(tmp.path()).expect("open Twin") {
            TwinMode::Twin(twin) => twin,
            other => panic!("expected Twin, got {other:?}"),
        };

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(crate::session::WorkspacePlugin);
        let twin_id = app
            .world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(twin);

        app.world_mut().trigger(ResetTwinSetting {
            key: "ui.camera_status".into(),
        });

        let workspace = app.world().resource::<WorkspaceResource>();
        assert_eq!(
            workspace
                .twin(twin_id)
                .and_then(|twin| twin.manifest.as_ref())
                .and_then(|manifest| manifest.setting("ui.camera_status")),
            None
        );
        let manifest = TwinManifest::read(&tmp.path().join(lunco_twin::MANIFEST_FILENAME))
            .expect("persisted manifest");
        assert_eq!(manifest.setting("ui.camera_status"), None);
    }

    #[test]
    fn failed_replacement_scan_keeps_the_active_twin() {
        let good = tempfile::tempdir().expect("good Twin directory");
        lunco_storage::write_file_sync(
            &good.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = \"good\"\nversion = \"0.1.0\"\n",
        )
        .expect("good manifest");
        let bad = tempfile::tempdir().expect("bad Twin directory");
        lunco_storage::write_file_sync(
            &bad.path().join(lunco_twin::MANIFEST_FILENAME),
            b"name = [not valid toml",
        )
        .expect("bad manifest");

        let existing = match TwinMode::open(good.path()).expect("good Twin opens") {
            TwinMode::Twin(twin) => twin,
            other => panic!("expected Twin, got {other:?}"),
        };

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<WorkspaceResource>()
            .init_resource::<PendingTwinOpens>()
            .init_resource::<crate::SceneLoadingSettings>()
            .init_resource::<crate::SceneLoadingCli>()
            .add_systems(Update, drain_pending_twin_opens);
        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .add_twin(existing);

        let good_root = good.path().to_path_buf();
        {
            let mut pending = app.world_mut().resource_mut::<PendingTwinOpens>();
            spawn_twin_from_path(bad.path(), &mut pending, "test", TwinOpenMode::Replace);
        }
        for _ in 0..60 {
            app.update();
            if app.world().resource::<PendingTwinOpens>().tasks.is_empty() {
                break;
            }
        }

        let workspace = app.world().resource::<WorkspaceResource>();
        assert_eq!(workspace.twins().count(), 1);
        assert_eq!(
            workspace.twins().next().map(|(_, twin)| &twin.root),
            Some(&good_root)
        );
    }
}
