//! Changes to the Twins that a Twin uses: a new `[[dependencies]]` entry in
//! `twin.toml`, and the local folders of `.lunco/settings.json`. A change that
//! would leave an unusable dependency is refused and writes nothing.

use lunco_twin::overrides::{
    DEPENDENCY_OVERRIDES_FIELD, DEPENDENCY_SETTINGS_SECTION, DependencyOverride,
    DependencyOverrides, OverrideSource, read_project_overrides,
};
use lunco_twin::{MANIFEST_FILENAME, TwinDependencies, TwinManifest};
use std::path::{Path, PathBuf};

/// Why a change was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyEditError {
    /// Stable code for scripts and agents.
    pub code: &'static str,
    pub message: String,
}

pub(crate) fn refused(code: &'static str, message: impl std::fmt::Display) -> DependencyEditError {
    DependencyEditError {
        code,
        message: message.to_string(),
    }
}

/// A dependency that [`add_dependency`] declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedDependency {
    pub name: String,
    pub path: String,
    pub uuid: Option<uuid::Uuid>,
    /// The entry was there already and got its UUID.
    pub completed: bool,
}

/// The Twin folder at or above `folder`.
pub fn find_twin_root(folder: &Path) -> Result<PathBuf, DependencyEditError> {
    let folder = canonical_folder(folder)?;
    folder
        .ancestors()
        .find(|folder| folder.join(MANIFEST_FILENAME).is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            refused(
                "twin-not-found",
                format!(
                    "there is no {MANIFEST_FILENAME} in {} or a folder above it",
                    folder.display()
                ),
            )
        })
}

pub(crate) fn canonical_folder(folder: &Path) -> Result<PathBuf, DependencyEditError> {
    match lunco_storage::canonicalize_file_path(folder) {
        Ok(folder) if folder.is_dir() => Ok(folder),
        _ => Err(refused(
            "twin-dependency-missing",
            format!("there is no folder {}", folder.display()),
        )),
    }
}

/// Declare the Twin in `folder` as a dependency of the Twin in `root`. The name
/// is `name`, or the used Twin's own name in lower case. `add_uuid` gives a
/// used Twin without a UUID one, in its own `twin.toml`, and completes an entry
/// for that folder which has none.
pub fn add_dependency(
    root: &Path,
    folder: &Path,
    name: Option<&str>,
    add_uuid: bool,
) -> Result<AddedDependency, DependencyEditError> {
    let root = find_twin_root(root)?;
    let folder = canonical_folder(folder)?;
    let used_path = folder.join(MANIFEST_FILENAME);
    if !used_path.is_file() {
        return Err(refused(
            "twin-dependency-not-a-twin",
            format!("{} has no {MANIFEST_FILENAME}", folder.display()),
        ));
    }
    let unreadable = |error: lunco_twin::TwinError| refused("twin-dependency-unreadable", error);
    let used = TwinManifest::read(&used_path).map_err(unreadable)?;
    let manifest_path = root.join(MANIFEST_FILENAME);
    let before = read_text(&manifest_path)?;
    let declared =
        TwinManifest::parse(&before).map_err(|error| refused("twin-unreadable", error))?;
    let completed = declared.dependencies.into_iter().find(|entry| {
        add_uuid
            && entry.uuid.is_none()
            && name.is_none_or(|name| name == entry.name)
            && entry
                .path
                .as_ref()
                .is_some_and(|path| canonical_folder(&root.join(path)).is_ok_and(|p| p == folder))
    });
    if let Some(entry) = completed {
        let uuid = match used.uuid {
            Some(uuid) => uuid,
            None => TwinManifest::add_uuid_to_file(&used_path).map_err(unreadable)?,
        };
        write_text(
            &manifest_path,
            &with_dependency_uuid(&before, &entry.name, uuid)?,
        )?;
        return Ok(AddedDependency {
            path: folder_reference(&root, &folder),
            name: entry.name,
            uuid: Some(uuid),
            completed: true,
        });
    }
    let name = name.map_or_else(|| dependency_name(&used.name), str::to_owned);
    let path = folder_reference(&root, &folder);
    let text = with_dependency(&before, &name, used.uuid, &[("path", &path)])?;
    let manifest = TwinManifest::parse(&text).map_err(|error| refused("twin-unreadable", error))?;
    // Overrides are local; what is declared must work without them.
    let graph = TwinDependencies::resolve_with(&root, &manifest, &DependencyOverrides::new());
    if let Some(problem) = graph.problems().iter().find(|problem| {
        problem.dependency == name && problem.owner == manifest.name
            || problem.code() == "twin-dependency-cycle"
    }) {
        return Err(refused(
            problem.code(),
            format!("`{name}`: {}. Nothing was changed.", problem.detail()),
        ));
    }
    let (uuid, text) = if used.uuid.is_none() && add_uuid {
        let uuid = TwinManifest::add_uuid_to_file(&used_path).map_err(unreadable)?;
        (
            Some(uuid),
            with_dependency(&before, &name, Some(uuid), &[("path", &path)])?,
        )
    } else {
        (used.uuid, text)
    };
    write_text(&manifest_path, &text)?;
    Ok(AddedDependency {
        name,
        path,
        uuid,
        completed: false,
    })
}

/// Use `folder` in place of the dependency `name` on this computer. `name` is a
/// dependency of the Twin in `root`, or the address (`griffin+engine`) or UUID of
/// a Twin used further down.
pub fn set_override(
    root: &Path,
    name: &str,
    folder: &Path,
) -> Result<PathBuf, DependencyEditError> {
    let root = find_twin_root(root)?;
    let folder = canonical_folder(folder)?;
    let manifest = TwinManifest::read(&root.join(MANIFEST_FILENAME))
        .map_err(|error| refused("twin-unreadable", error))?;
    let graph = TwinDependencies::resolve_with(
        &root,
        &manifest,
        &DependencyOverrides::from([(
            name.to_owned(),
            DependencyOverride {
                folder: folder.clone(),
                source: OverrideSource::ProjectSettings,
            },
        )]),
    );
    if let Some(problem) = graph
        .problems()
        .iter()
        .find(|problem| problem.overridden_by.is_some())
    {
        return Err(refused(
            problem.code(),
            format!("`{name}`: {}. Nothing was changed.", problem.detail()),
        ));
    }
    let mut overrides = project_overrides(&root)?;
    overrides.insert(name.to_owned(), folder.clone());
    write_overrides(&root, &overrides)?;
    Ok(folder)
}

/// Remove the override of `name`, or every override. Returns the removed names.
pub fn remove_overrides(
    root: &Path,
    name: Option<&str>,
) -> Result<Vec<String>, DependencyEditError> {
    let root = find_twin_root(root)?;
    let mut overrides = project_overrides(&root)?;
    let removed = match name {
        Some(name) => {
            overrides.remove(name).ok_or_else(|| {
                refused(
                    "twin-override-not-set",
                    format!("`{name}` has no override in this project"),
                )
            })?;
            vec![name.to_owned()]
        }
        None => std::mem::take(&mut overrides).into_keys().collect(),
    };
    if !removed.is_empty() {
        write_overrides(&root, &overrides)?;
    }
    Ok(removed)
}

pub(crate) fn project_overrides(
    root: &Path,
) -> Result<std::collections::BTreeMap<String, PathBuf>, DependencyEditError> {
    read_project_overrides(root)
        .map_err(|error| refused("twin-dependency-overrides-unreadable", error))
}

fn write_overrides(
    root: &Path,
    overrides: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<(), DependencyEditError> {
    let failed = |error: String| refused("project-settings-not-written", error);
    crate::scene_settings::keep_project_settings_local(root).map_err(failed)?;
    lunco_settings::write_optional_field(
        &lunco_twin::project_settings_path(root),
        DEPENDENCY_SETTINGS_SECTION,
        DEPENDENCY_OVERRIDES_FIELD,
        (!overrides.is_empty()).then_some(overrides),
    )
    .map_err(failed)
}

/// `name` in the characters of a dependency name.
pub(crate) fn dependency_name(name: &str) -> String {
    let mut result = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            result.push(character.to_ascii_lowercase());
        } else if matches!(character, '-' | '_') {
            result.push(character);
        } else if !result.ends_with('-') {
            result.push('-');
        }
    }
    result.trim_matches(['-', '_']).to_owned()
}

/// `folder` relative to `root`, or absolute when they share no root folder, as
/// on two Windows drives.
fn folder_reference(root: &Path, folder: &Path) -> String {
    let shared = root
        .components()
        .zip(folder.components())
        .take_while(|(left, right)| left == right)
        .count();
    if shared == 0 {
        return lunco_assets_path::slashed(folder);
    }
    let up = root.components().skip(shared).map(|_| "..".into());
    let down = folder
        .components()
        .skip(shared)
        .map(|part| part.as_os_str().to_owned());
    lunco_assets_path::slashed(up.chain(down).collect::<PathBuf>())
}

/// `manifest` with one more `[[dependencies]]` entry, which takes the Twin from
/// `source`; every other line stays.
pub(crate) fn with_dependency(
    manifest: &str,
    name: &str,
    uuid: Option<uuid::Uuid>,
    source: &[(&str, &str)],
) -> Result<String, DependencyEditError> {
    let mut document = parse_document(manifest)?;
    let entries = dependency_entries(&mut document)?;
    let mut entry = toml_edit::Table::new();
    entry.insert("name", toml_edit::value(name));
    if let Some(uuid) = uuid {
        entry.insert("uuid", toml_edit::value(uuid.to_string()));
    }
    for (key, value) in source {
        entry.insert(key, toml_edit::value(*value));
    }
    entries.push(entry);
    Ok(document.to_string())
}

/// `manifest` with `source` as the only place that the entry `name` takes its
/// Twin from; every other line stays.
pub(crate) fn with_dependency_source(
    manifest: &str,
    name: &str,
    source: &[(&str, &str)],
) -> Result<String, DependencyEditError> {
    let mut document = parse_document(manifest)?;
    if let Some(entry) = dependency_entries(&mut document)?
        .iter_mut()
        .find(|entry| entry.get("name").and_then(|item| item.as_str()) == Some(name))
    {
        for key in ["path", "git", "rev", "version", "branch", "zip", "subdir"] {
            entry.remove(key);
        }
        for (key, value) in source {
            entry.insert(key, toml_edit::value(*value));
        }
    }
    Ok(document.to_string())
}

/// `manifest` with `uuid` in the entry `name`; every other line stays.
fn with_dependency_uuid(
    manifest: &str,
    name: &str,
    uuid: uuid::Uuid,
) -> Result<String, DependencyEditError> {
    let mut document = parse_document(manifest)?;
    if let Some(entry) = dependency_entries(&mut document)?
        .iter_mut()
        .find(|entry| entry.get("name").and_then(|item| item.as_str()) == Some(name))
    {
        entry.insert("uuid", toml_edit::value(uuid.to_string()));
    }
    Ok(document.to_string())
}

fn parse_document(manifest: &str) -> Result<toml_edit::DocumentMut, DependencyEditError> {
    manifest
        .parse()
        .map_err(|error| refused("twin-unreadable", format!("{MANIFEST_FILENAME}: {error}")))
}

fn dependency_entries(
    document: &mut toml_edit::DocumentMut,
) -> Result<&mut toml_edit::ArrayOfTables, DependencyEditError> {
    document
        .entry("dependencies")
        .or_insert_with(|| toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(|| {
            refused(
                "twin-unreadable",
                format!("{MANIFEST_FILENAME}: write `dependencies` as [[dependencies]] entries"),
            )
        })
}

pub(crate) fn read_text(path: &Path) -> Result<String, DependencyEditError> {
    let failed = |error: String| refused("twin-unreadable", format!("{}: {error}", path.display()));
    let bytes = lunco_storage::read_file_sync(path).map_err(|error| failed(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| failed(error.to_string()))
}

pub(crate) fn write_text(path: &Path, text: &str) -> Result<(), DependencyEditError> {
    lunco_storage::write_file_sync(path, text.as_bytes())
        .map_err(|error| refused("twin-not-written", format!("{}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn twin(root: &Path, folder: &str, text: &str) -> PathBuf {
        let folder = root.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(MANIFEST_FILENAME), text).unwrap();
        folder
    }

    #[test]
    fn adding_a_twin_fills_in_its_facts_and_keeps_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let site = twin(
            temp.path(),
            "site",
            "# The site\nname = \"site\"\nversion = \"1.0.0\" # first\n",
        );
        let griffin = twin(
            temp.path(),
            "models/griffin",
            "name = \"Griffin Lander 1\"\nversion = \"1.0.0\"\n",
        );
        let added = add_dependency(&site, &griffin, None, false).unwrap();
        assert_eq!(
            (added.name.as_str(), added.uuid),
            ("griffin-lander-1", None)
        );
        assert_eq!(added.path, "../models/griffin");
        let text = std::fs::read_to_string(site.join(MANIFEST_FILENAME)).unwrap();
        assert!(text.starts_with("# The site\nname = \"site\"\nversion = \"1.0.0\" # first\n"));
        let twice = add_dependency(&site, &griffin, None, false).unwrap_err();
        assert_eq!(twice.code, "twin-dependency-name-duplicate");
        assert_eq!(
            add_dependency(&griffin, &site, None, true)
                .unwrap_err()
                .code,
            "twin-dependency-cycle"
        );
        assert_eq!(
            std::fs::read_to_string(site.join(MANIFEST_FILENAME)).unwrap(),
            text,
            "a refused change writes nothing, also not a UUID"
        );
        let motor = twin(
            temp.path(),
            "motor",
            "name = \"motor\"\nversion = \"1.0.0\"\n",
        );
        let added = add_dependency(&site, &motor, Some("engine"), true).unwrap();
        let manifest = TwinManifest::read(&motor.join(MANIFEST_FILENAME)).unwrap();
        assert!(added.uuid.is_some() && added.uuid == manifest.uuid);
        let manifest = TwinManifest::read(&site.join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(manifest.dependencies[1].uuid, added.uuid);
        let completed = add_dependency(&site, &griffin, None, true).unwrap();
        assert!(completed.completed && completed.uuid.is_some());
        let manifest = TwinManifest::read(&site.join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(manifest.dependencies.len(), 2);
        assert_eq!(manifest.dependencies[0].uuid, completed.uuid);
    }

    #[test]
    fn overrides_change_the_local_settings_only() {
        let temp = tempfile::tempdir().unwrap();
        let motor = "name = \"motor\"\nversion = \"1.0.0\"\n";
        twin(temp.path(), "motor", motor);
        let dev = twin(temp.path(), "motor-dev", motor);
        let declared = "name = \"site\"\nversion = \"1.0.0\"\n\
                        [[dependencies]]\nname = \"engine\"\npath = \"../motor\"\n";
        let site = twin(temp.path(), "site", declared);
        assert_eq!(
            set_override(&site, "wrong", &dev).unwrap_err().code,
            "twin-dependency-override-unused"
        );
        assert!(!site.join(".lunco").exists());
        let folder = set_override(&site, "engine", &dev).unwrap();
        let graph = TwinDependencies::read(&site).unwrap();
        assert_eq!(graph.folder(["engine"]), Some(folder.as_path()));
        let ignored = std::fs::read_to_string(site.join(".lunco/.gitignore")).unwrap();
        assert!(ignored.lines().any(|line| line == "*"));
        assert_eq!(remove_overrides(&site, None).unwrap(), ["engine"]);
        assert_ne!(
            TwinDependencies::read(&site).unwrap().folder(["engine"]),
            Some(folder.as_path())
        );
        assert_eq!(
            remove_overrides(&site, Some("engine")).unwrap_err().code,
            "twin-override-not-set"
        );
        assert_eq!(
            std::fs::read_to_string(site.join(MANIFEST_FILENAME)).unwrap(),
            declared
        );
    }
}
