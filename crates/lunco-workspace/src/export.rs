//! `ExportTwin`: the active Twin as one zip archive someone else can open.
//!
//! The archive holds the Twin folder under its own name, so unpacking it gives
//! a folder that **File ▸ Open Twin** opens. Dot entries (`.lunco` local state,
//! `.git`, `.env` and similar) and everything the Twin's `.gitignore` lists are
//! left out: that is where a Twin keeps credentials and private data. The
//! archived `twin.toml` is the author's text with any missing `[requires]`
//! versions of the running engine added, so the receiver sees what it needs.
//! Its result is a `twin.exported` event (shown in Recent Events) or a
//! `TWIN_EXPORT_FAILED` warning.
//!
//! [`ExportTasks`] packs archives on the I/O pool and raises the events they
//! finish with. Other exports of a Twin's content run on it too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy::tasks::{IoTaskPool, Task, block_on, poll_once};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

use crate::WorkspaceResource;
use crate::requirements_check::ComponentVersions;

/// Pack the active Twin into the zip archive `path`.
/// Empty `path` asks the windowed workbench where to save it.
#[Command(default, simulation)]
pub struct ExportTwin {
    /// Destination `.zip` file.
    pub path: String,
    /// Overwrite an existing file at `path`.
    pub replace: bool,
}

/// What one finished export packed and left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedTwin {
    pub archive: PathBuf,
    /// Archive entry names, in archive order.
    pub included: Vec<String>,
    /// Twin-relative paths left out; a left-out folder is listed once.
    pub excluded: Vec<String>,
}

/// Exports being packed on the I/O pool.
#[derive(Resource, Default)]
pub struct ExportTasks(Vec<Task<Vec<TelemetryEvent>>>);

impl ExportTasks {
    /// Run `pack` on the I/O pool. The events it returns are triggered when it
    /// is done.
    pub fn spawn(&mut self, pack: impl FnOnce() -> Vec<TelemetryEvent> + Send + 'static) {
        self.0.push(IoTaskPool::get().spawn(async move { pack() }));
    }
}

/// `relative` with `/` separators, as zip entry names and reports use.
#[cfg(not(target_arch = "wasm32"))]
fn slashed(relative: &Path) -> String {
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Left out of every archive: local state and version control.
#[cfg(not(target_arch = "wasm32"))]
fn is_dot_entry(relative: &Path) -> bool {
    relative
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

/// The Twin's `.gitignore`, if it has one.
#[cfg(not(target_arch = "wasm32"))]
fn twin_gitignore(root: &Path) -> Result<ignore::gitignore::Gitignore, String> {
    let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
    let file = root.join(".gitignore");
    if matches!(
        lunco_storage::entry_kind_file_sync(&file),
        Ok(lunco_storage::StorageEntryKind::File)
    ) && let Some(error) = builder.add(&file)
    {
        return Err(format!("{}: {error}", file.display()));
    }
    builder.build().map_err(|error| error.to_string())
}

/// `twin.toml` with each missing `[requires]` entry of `versions` added; the
/// author's text, comments and entries are kept.
#[cfg(not(target_arch = "wasm32"))]
fn with_requires(manifest: &str, versions: &BTreeMap<String, String>) -> Result<String, String> {
    let mut document = manifest
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| format!("twin.toml: {error}"))?;
    let requires = document
        .entry("requires")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
        .ok_or("twin.toml: `requires` is not a table")?;
    for (component, version) in versions {
        if requires.get(component).is_none() {
            requires.insert(component, toml_edit::value(version.as_str()));
        }
    }
    Ok(document.to_string())
}

/// Pack `root` into a zip archive. Entries sit under `folder/`.
#[cfg(not(target_arch = "wasm32"))]
fn pack(
    root: &Path,
    folder: &str,
    archive: &Path,
    versions: &BTreeMap<String, String>,
) -> Result<(Vec<u8>, ExportedTwin), String> {
    use std::io::Write as _;

    let gitignore = twin_gitignore(root)?;
    let archive_identity = lunco_storage::canonicalize_file_path(archive).ok();
    let excluded = std::cell::RefCell::new(Vec::new());
    let (files, diagnostics) = lunco_assets_core::inventory_files_with(root, |relative, kind| {
        let is_dir = kind == Some(lunco_storage::StorageEntryKind::Directory);
        let leave_out = is_dot_entry(relative) || gitignore.matched(relative, is_dir).is_ignore();
        if leave_out {
            excluded.borrow_mut().push(slashed(relative));
        }
        !leave_out
    });
    if !diagnostics.is_empty() {
        return Err(diagnostics.join("; "));
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut included = Vec::new();
    for file in &files {
        if archive_identity.is_some()
            && lunco_storage::canonicalize_file_path(file).ok() == archive_identity
        {
            continue;
        }
        let relative = file
            .strip_prefix(root)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let relative = slashed(relative);
        let bytes = lunco_storage::read_file_sync(file)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let bytes = if relative == lunco_twin::MANIFEST_FILENAME {
            let text = String::from_utf8(bytes).map_err(|error| format!("twin.toml: {error}"))?;
            with_requires(&text, versions)?.into_bytes()
        } else {
            bytes
        };
        let name = format!("{folder}/{relative}");
        zip.start_file(name.as_str(), options)
            .and_then(|()| zip.write_all(&bytes).map_err(Into::into))
            .map_err(|error| format!("{name}: {error}"))?;
        included.push(name);
    }
    let bytes = zip
        .finish()
        .map_err(|error| error.to_string())?
        .into_inner();
    let mut excluded = excluded.into_inner();
    excluded.sort();
    Ok((
        bytes,
        ExportedTwin {
            archive: archive.to_path_buf(),
            included,
            excluded,
        },
    ))
}

/// The browser has no Twin folder to pack.
#[cfg(target_arch = "wasm32")]
fn pack(
    _root: &Path,
    _folder: &str,
    _archive: &Path,
    _versions: &BTreeMap<String, String>,
) -> Result<(Vec<u8>, ExportedTwin), String> {
    Err("exporting a Twin needs the desktop app".to_owned())
}

/// The warning `name` a failed or incomplete export raises.
pub fn export_warning(name: &str, detail: String) -> TelemetryEvent {
    TelemetryEvent {
        name: name.into(),
        source: 0,
        severity: Severity::Warning,
        data: TelemetryValue::String(detail),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

/// `items` as an event payload list.
pub fn strings(items: Vec<String>) -> TelemetryValue {
    TelemetryValue::Array(items.into_iter().map(TelemetryValue::String).collect())
}

/// The event `name` a finished export raises.
pub fn export_finished(name: &str, data: BTreeMap<String, TelemetryValue>) -> TelemetryEvent {
    TelemetryEvent {
        name: name.into(),
        source: 0,
        severity: Severity::Info,
        data: TelemetryValue::Map(data),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

fn exported(twin: &str, export: ExportedTwin) -> TelemetryEvent {
    let skipped = if export.excluded.is_empty() {
        String::new()
    } else {
        format!("; left out: {}", export.excluded.join(", "))
    };
    let notice = format!(
        "Exported Twin `{twin}` to {} ({} files{skipped})",
        export.archive.display(),
        export.included.len()
    );
    export_finished(
        "twin.exported",
        BTreeMap::from([
            ("twin".into(), TelemetryValue::String(twin.to_owned())),
            (
                "path".into(),
                TelemetryValue::String(export.archive.display().to_string()),
            ),
            ("included".into(), strings(export.included)),
            ("excluded".into(), strings(export.excluded)),
            ("notice".into(), TelemetryValue::String(notice)),
        ]),
    )
}

/// The archive a command names, when it may be written.
pub fn export_destination(path: &str, replace: bool) -> Result<PathBuf, String> {
    let archive = PathBuf::from(path);
    if !archive.is_absolute()
        || !archive
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
    {
        return Err(format!(
            "Export path `{path}` must be an absolute path to a .zip file"
        ));
    }
    match lunco_storage::entry_kind_no_follow_file_sync(&archive) {
        Err(lunco_storage::StorageError::NotFound) => {}
        Ok(lunco_storage::StorageEntryKind::File) if replace => {}
        Ok(_) => {
            return Err(format!(
                "{} already exists; export with `replace` to overwrite it",
                archive.display()
            ));
        }
        Err(error) => return Err(format!("{}: {error}", archive.display())),
    }
    Ok(archive)
}

#[on_command(ExportTwin)]
fn on_export_twin(
    trigger: On<ExportTwin>,
    workspace: Res<WorkspaceResource>,
    versions: Option<Res<ComponentVersions>>,
    mut exports: ResMut<ExportTasks>,
) -> Result<Ack, String> {
    let event = trigger.event();
    let twin = workspace
        .active_twin
        .and_then(|id| workspace.twin(id))
        .ok_or("Export needs an open Twin")?;
    if event.path.is_empty() {
        // The windowed workbench asks for a destination and calls again.
        return Ok(Ack::new(OpId::new()));
    }
    let archive = export_destination(&event.path, event.replace)?;
    let name = twin
        .manifest
        .as_ref()
        .ok_or("Export needs a Twin with a twin.toml")?
        .name
        .clone();
    let root = twin.root.clone();
    let folder = root
        .file_name()
        .and_then(|part| part.to_str())
        .filter(|part| !part.is_empty())
        .unwrap_or("twin")
        .to_owned();
    let versions: BTreeMap<String, String> = versions
        .map(|versions| {
            versions
                .versions()
                .iter()
                .map(|(component, version)| (component.clone(), version.to_string()))
                .collect()
        })
        .unwrap_or_default();
    exports.spawn(move || {
        let result = pack(&root, &folder, &archive, &versions).and_then(|(bytes, export)| {
            lunco_storage::write_file_sync(&archive, &bytes)
                .map_err(|error| format!("{}: {error}", archive.display()))?;
            Ok(export)
        });
        vec![match result {
            Ok(export) => exported(&name, export),
            Err(error) => export_warning(
                "TWIN_EXPORT_FAILED",
                format!("Export of Twin `{name}` failed: {error}"),
            ),
        }]
    });
    Ok(Ack::new(OpId::new()))
}

fn drain_exports(mut exports: ResMut<ExportTasks>, mut commands: Commands) {
    exports.0.retain_mut(|task| {
        let Some(finished) = block_on(poll_once(task)) else {
            return true;
        };
        for event in finished {
            commands.trigger(event);
        }
        false
    });
}

register_commands!(on_export_twin);

pub(crate) fn build(app: &mut App) {
    app.init_resource::<ExportTasks>()
        .add_systems(Update, drain_exports);
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        lunco_storage::write_file_sync(path, text.as_bytes()).unwrap();
    }

    #[test]
    fn requires_keeps_the_authors_text_and_adds_only_missing_versions() {
        let manifest = "# my Twin\nname = \"T\"\n\n[requires]\nengine = \"0.5.0\" # pinned\n";
        let versions = BTreeMap::from([
            ("engine".to_owned(), "0.6.0".to_owned()),
            ("modelica.LunCo".to_owned(), "1.0.0".to_owned()),
        ]);
        let text = with_requires(manifest, &versions).unwrap();
        assert!(text.starts_with("# my Twin\n"), "{text}");
        assert!(text.contains("engine = \"0.5.0\" # pinned"), "{text}");
        assert!(text.contains("\"modelica.LunCo\" = \"1.0.0\""), "{text}");
        let added = with_requires("name = \"T\"\n", &versions).unwrap();
        assert!(added.contains("[requires]"), "{added}");
        assert!(with_requires("requires = 3\n", &versions).is_err());
    }

    #[test]
    fn pack_leaves_out_local_state_secrets_and_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("farm");
        write(&root.join("twin.toml"), "name = \"Farm\"\n");
        write(&root.join("scenes/main.usda"), "#usda 1.0\n");
        write(&root.join(".env"), "TOKEN=secret\n");
        write(&root.join(".lunco/data/log.json"), "{}\n");
        write(&root.join(".gitignore"), "private/\n*.key\n");
        write(&root.join("private/notes.txt"), "mine\n");
        write(&root.join("keys/device.key"), "secret\n");
        let archive = root.join("farm.zip");
        let versions = BTreeMap::from([("engine".to_owned(), "0.6.0".to_owned())]);
        let (bytes, export) = pack(&root, "farm", &archive, &versions).unwrap();
        assert_eq!(export.included, ["farm/scenes/main.usda", "farm/twin.toml"]);
        assert_eq!(
            export.excluded,
            [".env", ".gitignore", ".lunco", "keys/device.key", "private"]
        );
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut manifest = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("farm/twin.toml").unwrap(), &mut manifest)
            .unwrap();
        assert!(manifest.contains("engine = \"0.6.0\""), "{manifest}");
    }
}
