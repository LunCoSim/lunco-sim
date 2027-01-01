//! The one folder whose files a tool reads and writes.

use std::path::{Component, Path, PathBuf};

use lunco_hooks_rhai::tool_limits::MAX_STRING_BYTES;
use lunco_storage::{StorageEntryKind, StorageError};

/// Folders of a Twin that no tool touches: saves and history of the user.
const PRIVATE_FOLDERS: &[&str] = &[".lunco", ".git"];

/// A folder that no path leads out of.
pub(crate) struct Folder {
    /// Canonical, so that the target of a link can be compared with it.
    root: PathBuf,
}

impl Folder {
    pub(crate) fn open(root: &Path) -> Result<Self, String> {
        let root = lunco_storage::canonicalize_file_path(root)
            .map_err(|error| format!("{}: {error}", root.display()))?;
        Ok(Self { root })
    }

    /// The folder of the tool in `script`: that of the nearest `twin.toml`
    /// above it, else the one the script is in.
    pub(crate) fn of_script(script: &Path) -> Result<Self, String> {
        let own = script
            .parent()
            .ok_or_else(|| format!("{} is in no folder", script.display()))?;
        match lunco_workspace::dependency_edit::find_twin_root(own) {
            Ok(twin) => Self::open(&twin),
            Err(_) => Self::open(own),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The file or folder `path` names. It need not exist. `path` is relative
    /// to this folder; `twin:/…` says the same.
    pub(crate) fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        let refuse = |reason: &str| {
            Err(format!(
                "`{path}` is refused: {reason}. A tool uses only files below {}",
                self.root.display()
            ))
        };
        let relative = lunco_assets_path::twin_root_relative(path).unwrap_or(path);
        if relative.is_empty() {
            return refuse("it names no file");
        }
        if lunco_assets_path::has_scheme(relative) {
            return refuse("it is an address and not a path");
        }
        if relative.contains('\\') {
            return refuse("folders are separated by `/`");
        }
        let mut names = Vec::new();
        for component in Path::new(relative).components() {
            match component {
                Component::Normal(name) => names.push(name),
                Component::CurDir => {}
                Component::ParentDir => return refuse("`..` can lead out of the folder"),
                Component::RootDir | Component::Prefix(_) => return refuse("it is absolute"),
            }
        }
        let mut found = self.root.clone();
        for (index, name) in names.iter().enumerate() {
            let next = found.join(name);
            match lunco_storage::entry_kind_no_follow_file_sync(&next) {
                Ok(StorageEntryKind::Symlink) => {
                    let Ok(target) = lunco_storage::canonicalize_file_path(&next) else {
                        return refuse("it goes through a link that leads nowhere");
                    };
                    if !target.starts_with(&self.root) {
                        return refuse("it goes through a link that leads out of the folder");
                    }
                    found = target;
                }
                Ok(_) => found = next,
                Err(StorageError::NotFound) => {
                    // What does not exist holds no link.
                    found.extend(&names[index..]);
                    break;
                }
                Err(error) => return Err(format!("`{path}`: {error}")),
            }
        }
        let private = found
            .strip_prefix(&self.root)
            .into_iter()
            .flat_map(Path::components)
            .any(|component| {
                PRIVATE_FOLDERS
                    .iter()
                    .any(|folder| component.as_os_str().eq_ignore_ascii_case(folder))
            });
        if private {
            return refuse("saves and history are not for tools");
        }
        Ok(found)
    }

    /// The UTF-8 text of a file.
    pub(crate) fn read_text(&self, path: &str) -> Result<String, String> {
        let file = self.resolve(path)?;
        match lunco_storage::entry_kind_file_sync(&file) {
            Ok(StorageEntryKind::File) => {}
            Ok(_) => return Err(format!("`{path}` is a folder")),
            Err(StorageError::NotFound) => {
                return Err(format!(
                    "there is no file `{path}` in {}",
                    self.root.display()
                ));
            }
            Err(error) => return Err(format!("`{path}`: {error}")),
        }
        let bytes = file
            .metadata()
            .map_err(|error| format!("`{path}`: {error}"))?
            .len();
        if bytes > MAX_STRING_BYTES as u64 {
            return Err(format!(
                "`{path}` has {bytes} bytes; a tool reads at most {MAX_STRING_BYTES}"
            ));
        }
        lunco_storage::read_text_file_sync(&file).map_err(|error| format!("`{path}`: {error}"))
    }

    /// Whether a file or folder exists.
    pub(crate) fn exists(&self, path: &str) -> Result<bool, String> {
        let file = self.resolve(path)?;
        match lunco_storage::entry_kind_file_sync(&file) {
            Ok(_) => Ok(true),
            Err(StorageError::NotFound) => Ok(false),
            Err(error) => Err(format!("`{path}`: {error}")),
        }
    }

    /// The names in a folder, sorted. The name of a folder ends with `/`.
    pub(crate) fn list(&self, path: &str) -> Result<Vec<String>, String> {
        let folder = self.resolve(path)?;
        let entries = lunco_storage::read_directory_sync(&folder)
            .map_err(|error| format!("`{path}`: {error}"))?;
        let mut names = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some(name) = entry.file_name() else {
                continue;
            };
            let name = name
                .to_str()
                .ok_or_else(|| format!("`{path}` has a name that is not Unicode: {name:?}"))?;
            let end = if entry.is_dir() { "/" } else { "" };
            names.push(format!("{name}{end}"));
        }
        names.sort();
        Ok(names)
    }

    /// Write a text file, whole or not at all, and make its folders. A USD
    /// layer is checked first; its warnings are returned.
    pub(crate) fn write_text(
        &self,
        path: &str,
        text: &str,
        check_usd: crate::UsdCheck,
    ) -> Result<Vec<String>, String> {
        let file = self.resolve(path)?;
        if file == self.root || path.ends_with('/') || file.is_dir() {
            return Err(format!("`{path}` is a folder"));
        }
        let extension = file
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let warnings = match extension.as_str() {
            "usda" | "usd" => check_usd(&file, text)
                .map_err(|error| format!("`{path}` is not written: {error}"))?,
            "usdc" | "usdz" => {
                return Err(format!(
                    "`{path}` is not written: a text layer needs a `.usda` or `.usd` file name"
                ));
            }
            _ => Vec::new(),
        };
        // The storage writes a temporary file beside this one and renames it.
        lunco_storage::write_file_sync(&file, text.as_bytes())
            .map_err(|error| format!("`{path}` is not written: {error}"))?;
        Ok(warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept(_: &Path, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn refuse(_: &Path, _: &str) -> Result<Vec<String>, String> {
        Err("line 1: broken".to_owned())
    }

    /// A Twin in `twin`, beside a folder `outside` with one file.
    fn place() -> (tempfile::TempDir, Folder) {
        let place = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            lunco_storage::write_file_sync(&place.path().join(file), text.as_bytes()).unwrap();
        };
        write("twin/twin.toml", "name = \"fixture\"\n");
        write("twin/tools/build/scene.rhai", "");
        write("twin/data/plan.json", "{}");
        write("twin/.lunco/save.json", "{}");
        write("outside/secret.txt", "secret");
        let script = place.path().join("twin/tools/build/scene.rhai");
        let folder = Folder::of_script(&script).unwrap();
        (place, folder)
    }

    #[test]
    fn the_folder_of_a_tool_is_its_twin_or_its_own_folder() {
        let (place, folder) = place();
        let root = place.path().canonicalize().unwrap();
        assert_eq!(folder.root(), root.join("twin"));
        let alone = Folder::of_script(&place.path().join("outside/tool.rhai")).unwrap();
        assert_eq!(alone.root(), root.join("outside"));
    }

    #[test]
    fn files_of_the_twin_are_read_written_and_listed() {
        let (_place, folder) = place();
        assert_eq!(folder.read_text("data/plan.json").unwrap(), "{}");
        assert_eq!(folder.read_text("twin:/data/plan.json").unwrap(), "{}");
        assert_eq!(folder.read_text("./data/plan.json").unwrap(), "{}");
        folder
            .write_text("sim/new/part.usda", "#usda 1.0\n", accept)
            .unwrap();
        folder.write_text("sim/notes.txt", "one", accept).unwrap();
        folder.write_text("sim/notes.txt", "two", accept).unwrap();
        assert_eq!(folder.read_text("sim/notes.txt").unwrap(), "two");
        // A finished write leaves no temporary file behind.
        assert_eq!(folder.list("sim").unwrap(), ["new/", "notes.txt"]);
        assert!(folder.exists("sim/new").unwrap());
        assert!(!folder.exists("sim/absent").unwrap());
        assert!(
            folder
                .read_text("sim/absent")
                .unwrap_err()
                .contains("no file")
        );
    }

    #[test]
    fn a_path_that_leads_out_is_refused_with_its_reason() {
        let (place, folder) = place();
        let absolute = place.path().join("outside/secret.txt");
        for (path, reason) in [
            ("../outside/secret.txt", "`..`"),
            ("data/../../outside/secret.txt", "`..`"),
            ("twin:/../outside/secret.txt", "`..`"),
            (absolute.to_str().unwrap(), "absolute"),
            ("lunco://scripting/lib/shots.rhai", "address"),
            ("twin://other/file.txt", "address"),
            ("data\\plan.json", "`/`"),
            ("", "names no file"),
            (".lunco/save.json", "saves"),
            ("data/../.git/config", "`..`"),
            (".git/hooks/pre-commit", "saves"),
        ] {
            for error in [
                folder.read_text(path).unwrap_err(),
                folder.write_text(path, "x", accept).unwrap_err(),
                folder.list(path).unwrap_err(),
                folder.exists(path).unwrap_err(),
            ] {
                assert!(error.contains(reason), "{path}: {error}");
            }
        }
        assert_eq!(
            lunco_storage::read_text_file_sync(&absolute).unwrap(),
            "secret"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_only_inside_the_folder() {
        let (place, folder) = place();
        let twin = place.path().join("twin");
        let link = |target: &Path, name: &str| {
            lunco_storage::create_file_symlink_sync(target, &twin.join(name)).unwrap();
        };
        link(&twin.join("data"), "inside");
        link(&place.path().join("outside"), "out");
        link(&place.path().join("outside/secret.txt"), "secret.txt");
        link(&place.path().join("outside/new.txt"), "nowhere.txt");
        link(&twin.join(".lunco"), "saves");

        assert_eq!(folder.read_text("inside/plan.json").unwrap(), "{}");
        for (path, reason) in [
            ("out/secret.txt", "leads out"),
            ("out/new.txt", "leads out"),
            ("secret.txt", "leads out"),
            ("nowhere.txt", "leads nowhere"),
            ("saves/save.json", "saves"),
        ] {
            for error in [
                folder.read_text(path).unwrap_err(),
                folder.write_text(path, "changed", accept).unwrap_err(),
            ] {
                assert!(error.contains(reason), "{path}: {error}");
            }
        }
        let outside = place.path().join("outside");
        assert_eq!(
            lunco_storage::read_text_file_sync(&outside.join("secret.txt")).unwrap(),
            "secret"
        );
        assert!(!outside.join("new.txt").exists());
    }

    #[test]
    fn a_layer_that_fails_its_check_leaves_the_old_file() {
        let (_place, folder) = place();
        folder.write_text("sim/a.usda", "old", accept).unwrap();
        for name in ["sim/a.usda", "sim/b.usd", "sim/c.USDA"] {
            let error = folder.write_text(name, "new", refuse).unwrap_err();
            assert!(error.contains("line 1: broken"), "{error}");
        }
        assert_eq!(folder.read_text("sim/a.usda").unwrap(), "old");
        assert_eq!(folder.list("sim").unwrap(), ["a.usda"]);
        assert!(folder.write_text("sim/d.usdc", "x", accept).is_err());
        // Only USD is checked.
        folder.write_text("sim/a.txt", "new", refuse).unwrap();
        for directory in ["sim", "sim/", "."] {
            let error = folder.write_text(directory, "x", accept).unwrap_err();
            assert!(error.contains("is a folder"), "{error}");
        }
    }
}
