//! The Twins a Twin uses, read from `[[dependencies]]` of its `twin.toml`.
//!
//! ```toml
//! [[dependencies]]
//! name = "griffin"
//! uuid = "3b7c1d0e-52a8-4f6c-9e1a-b4d28f60c735"
//! path = "../griffin"
//! ```
//!
//! Files of the declaring Twin address the other one as `twin://griffin/…`. A
//! name belongs to the Twin that declares it, so a dependency uses its own
//! names for its own dependencies. A dependency brings files only: its
//! settings, UI and scripts do not start with the Twin that uses it.
//!
//! [`TwinDependencies::resolve`] reads manifests, never file contents. An
//! entry that cannot be used is left out and reported as a
//! [`TwinDependencyProblem`]; the others still resolve.

use crate::{MANIFEST_FILENAME, TwinManifest};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The resolved dependency graph of one Twin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TwinDependencies {
    names: BTreeMap<String, PathBuf>,
    twins: BTreeMap<PathBuf, DependencyTwin>,
    problems: Vec<TwinDependencyProblem>,
}

/// One Twin of the graph, keyed by its canonical root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyTwin {
    pub manifest: TwinManifest,
    /// The Twin's own dependency names and the roots they stand for.
    pub names: BTreeMap<String, PathBuf>,
}

/// Why a `[[dependencies]]` entry cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwinDependencyProblem {
    /// Name of the Twin whose `twin.toml` declares the entry.
    pub owner: String,
    /// The entry's `name`.
    pub dependency: String,
    pub reason: TwinDependencyReason,
}

/// The reason of a [`TwinDependencyProblem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TwinDependencyReason {
    InvalidName,
    DuplicateName,
    MissingFolder(PathBuf),
    NotATwin(PathBuf),
    Unreadable {
        folder: PathBuf,
        error: String,
    },
    WrongUuid {
        folder: PathBuf,
        expected: Uuid,
        actual: Option<Uuid>,
    },
    /// The entry leads back to a Twin that is using it; the names on the way.
    Cycle(Vec<String>),
    /// The same Twin is already used from another folder.
    OtherFolder {
        folder: PathBuf,
        used: PathBuf,
    },
}

impl TwinDependencyProblem {
    /// Stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self.reason {
            TwinDependencyReason::InvalidName => "twin-dependency-name-invalid",
            TwinDependencyReason::DuplicateName => "twin-dependency-name-duplicate",
            TwinDependencyReason::MissingFolder(_) => "twin-dependency-missing",
            TwinDependencyReason::NotATwin(_) => "twin-dependency-not-a-twin",
            TwinDependencyReason::Unreadable { .. } => "twin-dependency-unreadable",
            TwinDependencyReason::WrongUuid { .. } => "twin-dependency-wrong-uuid",
            TwinDependencyReason::Cycle(_) => "twin-dependency-cycle",
            TwinDependencyReason::OtherFolder { .. } => "twin-dependency-two-folders",
        }
    }

    /// What is wrong and what to change.
    pub fn message(&self) -> String {
        let name = &self.dependency;
        let detail = match &self.reason {
            TwinDependencyReason::InvalidName => {
                "a name has only letters, digits, `-` and `_`, and starts with a letter or digit"
                    .to_owned()
            }
            TwinDependencyReason::DuplicateName => "the name is declared more than once".to_owned(),
            TwinDependencyReason::MissingFolder(folder) => {
                format!("there is no folder {}; correct `path`", folder.display())
            }
            TwinDependencyReason::NotATwin(folder) => {
                format!("{} has no {MANIFEST_FILENAME}", folder.display())
            }
            TwinDependencyReason::Unreadable { folder, error } => {
                format!("cannot read the Twin in {}: {error}", folder.display())
            }
            TwinDependencyReason::WrongUuid {
                folder,
                expected,
                actual,
            } => match actual {
                Some(actual) => format!(
                    "the Twin in {} has uuid {actual}, not {expected}; it is another Twin",
                    folder.display()
                ),
                None => format!(
                    "the Twin in {} has no uuid; {expected} is expected",
                    folder.display()
                ),
            },
            TwinDependencyReason::Cycle(names) => format!(
                "it leads back to a Twin that uses it ({}); Twins cannot depend on each other",
                names.join(" → ")
            ),
            TwinDependencyReason::OtherFolder { folder, used } => format!(
                "the same Twin is used from {} and from {}; use one folder",
                used.display(),
                folder.display()
            ),
        };
        format!(
            "{MANIFEST_FILENAME} [[dependencies]] of `{}`: `{name}`: {detail}.",
            self.owner
        )
    }
}

impl TwinDependencies {
    /// Read the manifests of every Twin that the Twin in `root` uses, directly
    /// or through another one. `root` is canonical.
    pub fn resolve(root: &Path, manifest: &TwinManifest) -> Self {
        let mut graph = Self::default();
        let mut using = vec![(root.to_path_buf(), manifest.name.clone())];
        graph.names = graph.resolve_names(root, manifest, &mut using);
        graph
    }

    /// [`Self::resolve`] for the folder `root`. A folder without `twin.toml`
    /// uses no other Twin.
    pub fn read(root: &Path) -> Result<Self, crate::TwinError> {
        let root = root.canonicalize().map_err(|source| crate::TwinError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let manifest = root.join(MANIFEST_FILENAME);
        if !manifest.is_file() {
            return Ok(Self::default());
        }
        Ok(Self::resolve(&root, &TwinManifest::read(&manifest)?))
    }

    /// The names the Twin itself declares and the roots they stand for.
    pub fn names(&self) -> &BTreeMap<String, PathBuf> {
        &self.names
    }

    /// The folder that a chain of names leads to: the first is one of this
    /// Twin's names, each later one a name of the Twin before it.
    pub fn folder<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Option<&Path> {
        let mut used = &self.names;
        let mut folder = None;
        for name in names {
            let next = used.get(name)?;
            used = &self.twins.get(next)?.names;
            folder = Some(next.as_path());
        }
        folder
    }

    /// Every Twin of the graph except the declaring one, by canonical root.
    pub fn twins(&self) -> &BTreeMap<PathBuf, DependencyTwin> {
        &self.twins
    }

    /// The entries that cannot be used, in the order they were read.
    pub fn problems(&self) -> &[TwinDependencyProblem] {
        &self.problems
    }

    fn resolve_names(
        &mut self,
        root: &Path,
        manifest: &TwinManifest,
        using: &mut Vec<(PathBuf, String)>,
    ) -> BTreeMap<String, PathBuf> {
        let mut names = BTreeMap::new();
        for (index, entry) in manifest.dependencies.iter().enumerate() {
            let result = if !lunco_assets_path::is_twin_dependency_name(&entry.name) {
                Err(TwinDependencyReason::InvalidName)
            } else if manifest.dependencies[..index]
                .iter()
                .any(|earlier| earlier.name == entry.name)
            {
                Err(TwinDependencyReason::DuplicateName)
            } else {
                self.resolve_entry(root, entry, using)
            };
            match result {
                Ok(folder) => {
                    names.insert(entry.name.clone(), folder);
                }
                Err(reason) => self.problems.push(TwinDependencyProblem {
                    owner: manifest.name.clone(),
                    dependency: entry.name.clone(),
                    reason,
                }),
            }
        }
        names
    }

    fn resolve_entry(
        &mut self,
        root: &Path,
        entry: &crate::TwinDependencyRef,
        using: &mut Vec<(PathBuf, String)>,
    ) -> Result<PathBuf, TwinDependencyReason> {
        let written = root.join(&entry.path);
        let folder = match lunco_storage::canonicalize_file_path(&written) {
            Ok(folder) if folder.is_dir() => folder,
            Ok(folder) => return Err(TwinDependencyReason::MissingFolder(folder)),
            Err(lunco_storage::StorageError::Io(error))
                if error.kind() != std::io::ErrorKind::NotFound =>
            {
                return Err(TwinDependencyReason::Unreadable {
                    folder: written,
                    error: error.to_string(),
                });
            }
            Err(_) => return Err(TwinDependencyReason::MissingFolder(written)),
        };
        if let Some(start) = using.iter().position(|(used, _)| *used == folder) {
            let mut names = using[start..]
                .iter()
                .map(|(_, name)| name.clone())
                .collect::<Vec<_>>();
            names.push(using[start].1.clone());
            return Err(TwinDependencyReason::Cycle(names));
        }
        let check_uuid = |actual: Option<Uuid>| match entry.uuid {
            Some(expected) if actual != Some(expected) => Err(TwinDependencyReason::WrongUuid {
                folder: folder.clone(),
                expected,
                actual,
            }),
            _ => Ok(()),
        };
        // A Twin that several others use is read once.
        if let Some(known) = self.twins.get(&folder) {
            check_uuid(known.manifest.uuid)?;
            return Ok(folder);
        }
        let manifest_path = folder.join(MANIFEST_FILENAME);
        if !manifest_path.is_file() {
            return Err(TwinDependencyReason::NotATwin(folder));
        }
        let manifest = TwinManifest::read(&manifest_path).map_err(|error| {
            TwinDependencyReason::Unreadable {
                folder: folder.clone(),
                error: error.to_string(),
            }
        })?;
        check_uuid(manifest.uuid)?;
        // One identity cannot be served from two folders.
        if let Some((used, _)) = self
            .twins
            .iter()
            .find(|(_, twin)| identity(&twin.manifest) == identity(&manifest))
        {
            return Err(TwinDependencyReason::OtherFolder {
                folder,
                used: used.clone(),
            });
        }
        self.twins.insert(
            folder.clone(),
            DependencyTwin {
                manifest: manifest.clone(),
                names: BTreeMap::new(),
            },
        );
        using.push((folder.clone(), manifest.name.clone()));
        let names = self.resolve_names(&folder, &manifest, using);
        using.pop();
        if let Some(twin) = self.twins.get_mut(&folder) {
            twin.names = names;
        }
        Ok(folder)
    }
}

/// What makes two folders the same Twin: the UUID, or the name of a Twin
/// without one.
fn identity(manifest: &TwinManifest) -> (Option<Uuid>, Option<&str>) {
    match manifest.uuid {
        Some(uuid) => (Some(uuid), None),
        None => (None, Some(&manifest.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, folder: &str, toml: &str) {
        std::fs::create_dir_all(root.join(folder)).unwrap();
        std::fs::write(root.join(folder).join(MANIFEST_FILENAME), toml).unwrap();
    }

    fn resolve(root: &Path, folder: &str) -> TwinDependencies {
        let folder = lunco_storage::canonicalize_file_path(&root.join(folder)).unwrap();
        let manifest = TwinManifest::read(&folder.join(MANIFEST_FILENAME)).unwrap();
        TwinDependencies::resolve(&folder, &manifest)
    }

    #[test]
    fn names_belong_to_their_twin_and_shared_twins_are_read_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(
            root,
            "site",
            "name='site'\nversion='1.0.0'\n\
             [[dependencies]]\nname='lander'\npath='../griffin'\n\
             [[dependencies]]\nname='engine'\npath='../motor'\n",
        );
        write(
            root,
            "griffin",
            "name='griffin'\nversion='1.0.0'\n\
             [[dependencies]]\nname='engine'\npath='../other'\n\
             [[dependencies]]\nname='drive'\npath='../motor'\n",
        );
        write(root, "motor", "name='motor'\nversion='1.0.0'\n");
        write(root, "other", "name='other'\nversion='1.0.0'\n");
        let graph = resolve(root, "site");
        assert!(graph.problems().is_empty(), "{:?}", graph.problems());
        assert_eq!(graph.twins().len(), 3);
        let griffin = &graph.twins()[&graph.names()["lander"]];
        assert_eq!(griffin.names["drive"], graph.names()["engine"]);
        assert_ne!(griffin.names["engine"], graph.names()["engine"]);
    }

    #[test]
    fn unusable_entries_are_reported_and_the_rest_resolve() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let uuid = "3b7c1d0e-52a8-4f6c-9e1a-b4d28f60c735";
        write(
            root,
            "site",
            &format!(
                "name='site'\nversion='1.0.0'\n\
                 [[dependencies]]\nname='good'\npath='../good'\n\
                 [[dependencies]]\nname='good'\npath='../good'\n\
                 [[dependencies]]\nname='a b'\npath='../good'\n\
                 [[dependencies]]\nname='gone'\npath='../gone'\n\
                 [[dependencies]]\nname='plain'\npath='../plain'\n\
                 [[dependencies]]\nname='wrong'\nuuid='{uuid}'\npath='../good'\n\
                 [[dependencies]]\nname='copy'\npath='../copy'\n\
                 [[dependencies]]\nname='broken'\npath='../broken'\n\
                 [[dependencies]]\nname='loop'\npath='../loop'\n"
            ),
        );
        write(root, "good", "name='good'\nversion='1.0.0'\n");
        write(root, "copy", "name='good'\nversion='1.0.0'\n");
        write(root, "broken", "name=");
        write(
            root,
            "loop",
            "name='loop'\nversion='1.0.0'\n[[dependencies]]\nname='site'\npath='../site'\n",
        );
        std::fs::create_dir_all(root.join("plain")).unwrap();
        let graph = resolve(root, "site");
        assert_eq!(
            graph.names().keys().collect::<Vec<_>>(),
            ["good", "loop"],
            "a dependency stays usable when one of its own is not"
        );
        assert_eq!(
            graph
                .problems()
                .iter()
                .map(|problem| (problem.dependency.as_str(), problem.code()))
                .collect::<Vec<_>>(),
            [
                ("good", "twin-dependency-name-duplicate"),
                ("a b", "twin-dependency-name-invalid"),
                ("gone", "twin-dependency-missing"),
                ("plain", "twin-dependency-not-a-twin"),
                ("wrong", "twin-dependency-wrong-uuid"),
                ("copy", "twin-dependency-two-folders"),
                ("broken", "twin-dependency-unreadable"),
                ("site", "twin-dependency-cycle"),
            ]
        );
        assert!(
            graph.problems()[7].message().contains("site → loop → site"),
            "{}",
            graph.problems()[7].message()
        );
    }
}
