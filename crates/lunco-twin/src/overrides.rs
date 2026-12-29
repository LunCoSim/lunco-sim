//! Local folders used in place of declared dependencies.
//!
//! An override belongs to one computer and one project: it is a line in
//! `.lunco/settings.json` of the Twin that is open, or a flag for one run. It
//! replaces a Twin everywhere in the dependency graph. Only the open Twin's
//! overrides count, never those of a Twin it uses.
//!
//! ```json
//! { "twin_dependencies": { "overrides": { "griffin": "/home/me/griffin" } } }
//! ```

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Section of `.lunco/settings.json` that holds the overrides.
pub const DEPENDENCY_SETTINGS_SECTION: &str = "twin_dependencies";
/// Field of [`DEPENDENCY_SETTINGS_SECTION`]: a folder for each dependency name
/// of the Twin. A Twin used further down has an address (`griffin+engine`); its
/// UUID works too.
pub const DEPENDENCY_OVERRIDES_FIELD: &str = "overrides";

/// `--twin-override NAME=FOLDER`: an override for one run.
pub const OVERRIDE_FLAG: &str = "--twin-override";
/// `--no-twin-overrides`: ignore the overrides in the project settings.
pub const NO_OVERRIDES_FLAG: &str = "--no-twin-overrides";

/// Who asked for an override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverrideSource {
    ProjectSettings,
    CommandLine,
}

impl OverrideSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProjectSettings => ".lunco/settings.json",
            Self::CommandLine => OVERRIDE_FLAG,
        }
    }
}

/// The folder that replaces one dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyOverride {
    pub folder: PathBuf,
    pub source: OverrideSource,
}

/// Overrides by dependency name, address or UUID.
pub type DependencyOverrides = BTreeMap<String, DependencyOverride>;

/// The override flags of this process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOverrides {
    folders: BTreeMap<String, PathBuf>,
    ignore_settings: bool,
}

static RUN: OnceLock<RunOverrides> = OnceLock::new();

/// Read the override flags out of the process arguments and use them for every
/// Twin this process opens. An entry point calls it once, before any Twin is read.
pub fn admit_run_overrides(args: &[String]) -> Result<(), String> {
    let folder = std::env::current_dir().map_err(|error| error.to_string())?;
    RUN.set(parse_run_overrides(args, &folder)?)
        .map_err(|_| "the Twin override flags were already read".to_owned())
}

fn parse_run_overrides(args: &[String], working_folder: &Path) -> Result<RunOverrides, String> {
    let mut run = RunOverrides::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == NO_OVERRIDES_FLAG {
            run.ignore_settings = true;
        } else if arg == OVERRIDE_FLAG {
            let (name, folder) = args
                .next()
                .and_then(|value| value.split_once('='))
                .filter(|(name, folder)| !name.is_empty() && !folder.is_empty())
                .ok_or_else(|| format!("{OVERRIDE_FLAG} needs NAME=FOLDER"))?;
            let folder = working_folder.join(folder);
            if run.folders.insert(name.to_owned(), folder).is_some() {
                return Err(format!("{OVERRIDE_FLAG} names `{name}` twice"));
            }
        }
    }
    Ok(run)
}

#[derive(Default, Deserialize)]
struct Settings {
    #[serde(default)]
    twin_dependencies: Section,
}

#[derive(Default, Deserialize)]
struct Section {
    #[serde(default)]
    overrides: BTreeMap<String, PathBuf>,
}

/// The overrides in the project settings of the Twin in `root`, whether or not
/// this run uses them. A relative folder starts at `root`.
pub fn read_project_overrides(root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let path = crate::project_settings_path(root);
    let bytes = match lunco_storage::read_file_sync(&path) {
        Ok(bytes) => bytes,
        Err(lunco_storage::StorageError::NotFound) => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let settings: Settings =
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(settings.twin_dependencies.overrides)
}

/// The overrides that apply to the Twin in `root` in this process. A flag wins
/// over the project settings.
pub(crate) fn active(root: &Path) -> Result<DependencyOverrides, String> {
    combine(root, RUN.get().unwrap_or(&RunOverrides::default()))
}

fn combine(root: &Path, run: &RunOverrides) -> Result<DependencyOverrides, String> {
    let mut active = DependencyOverrides::new();
    if !run.ignore_settings {
        for (name, folder) in read_project_overrides(root)? {
            active.insert(
                name,
                DependencyOverride {
                    folder: root.join(folder),
                    source: OverrideSource::ProjectSettings,
                },
            );
        }
    }
    for (name, folder) in &run.folders {
        active.insert(
            name.clone(),
            DependencyOverride {
                folder: folder.clone(),
                source: OverrideSource::CommandLine,
            },
        );
    }
    Ok(active)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn a_flag_wins_over_the_project_settings_and_can_switch_them_off() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join(".lunco")).unwrap();
        std::fs::write(
            crate::project_settings_path(root),
            r#"{"scene":{"load_default":true},"twin_dependencies":{"overrides":{"a":"../a","b":"/b"}}}"#,
        )
        .unwrap();
        let run = parse_run_overrides(&args(&["x", OVERRIDE_FLAG, "a=dev/a"]), Path::new("/work"))
            .unwrap();
        let active = combine(root, &run).unwrap();
        assert_eq!(active["a"].folder, Path::new("/work/dev/a"));
        assert_eq!(active["a"].source, OverrideSource::CommandLine);
        assert_eq!(active["b"].source, OverrideSource::ProjectSettings);
        let run = parse_run_overrides(&args(&[NO_OVERRIDES_FLAG]), Path::new("/work")).unwrap();
        assert!(combine(root, &run).unwrap().is_empty());
    }

    #[test]
    fn unusable_overrides_are_errors() {
        for bad in [
            &[OVERRIDE_FLAG][..],
            &[OVERRIDE_FLAG, "a"],
            &[OVERRIDE_FLAG, "=x"],
            &[OVERRIDE_FLAG, "a=x", OVERRIDE_FLAG, "a=y"],
        ] {
            assert!(parse_run_overrides(&args(bad), Path::new("/")).is_err());
        }
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join(".lunco")).unwrap();
        std::fs::write(
            crate::project_settings_path(temp.path()),
            r#"{"twin_dependencies":{"overrides":["a"]}}"#,
        )
        .unwrap();
        assert!(combine(temp.path(), &RunOverrides::default()).is_err());
    }
}
