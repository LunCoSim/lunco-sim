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
//! An entry with `git` or `zip` in place of `path` takes the Twin from a
//! repository or an archive, see [`crate::downloads`]. `twin.lock` of the opened
//! Twin says which files those are; the lock files of the Twins it uses do not
//! count.
//!
//! [`TwinDependencies::resolve`] reads manifests, never file contents. An
//! entry that cannot be used is left out and reported as a
//! [`TwinDependencyProblem`]; the others still resolve.

use crate::downloads::{self, LOCK_FILENAME, SourceRequest, TwinLock};
use crate::manifest::TwinDependencySource;
use crate::overrides::{self, DependencyOverride, DependencyOverrides, OverrideSource};
use crate::{MANIFEST_FILENAME, TwinManifest};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The resolved dependency graph of one Twin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TwinDependencies {
    /// The declaring Twin's own name; `None` for a folder without a manifest.
    name: Option<String>,
    names: BTreeMap<String, PathBuf>,
    twins: BTreeMap<PathBuf, DependencyTwin>,
    problems: Vec<TwinDependencyProblem>,
    /// The entries whose folder comes from an override, by the root of the Twin
    /// that declares them and their name.
    overridden: BTreeMap<(PathBuf, String), OverrideSource>,
    /// Every download that the graph asks for.
    requests: BTreeSet<SourceRequest>,
    /// The entries that take their Twin from a download, keyed as `overridden`.
    from_source: BTreeMap<(PathBuf, String), SourceRequest>,
    root: PathBuf,
}

/// One `[[dependencies]]` entry of the graph and what became of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DependencyStatus {
    /// Names that lead to the entry from the Twin itself, joined by `+`.
    pub address: String,
    /// The entry's name in the Twin that declares it.
    pub name: String,
    /// `name` of the Twin whose `twin.toml` declares the entry.
    pub owner: String,
    /// Name, version and UUID of the Twin in the folder.
    pub twin: Option<String>,
    pub version: Option<String>,
    pub uuid: Option<Uuid>,
    /// The folder in use.
    pub folder: Option<PathBuf>,
    /// Where an override of the folder comes from.
    pub overridden_by: Option<&'static str>,
    /// The repository or archive and what is wanted from it.
    pub source: Option<String>,
    /// The commit in use, or the SHA-256 of the archive.
    pub revision: Option<String>,
    /// Code and message of what makes the entry unusable.
    pub problem: Option<&'static str>,
    pub message: Option<String>,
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
    /// Set when the folder comes from an override.
    pub overridden_by: Option<UsedOverride>,
}

/// An override as its author wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsedOverride {
    pub key: String,
    pub source: OverrideSource,
}

/// The reason of a [`TwinDependencyProblem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TwinDependencyReason {
    InvalidName,
    DuplicateName,
    /// The entry does not say clearly where the Twin is.
    InvalidSource(String),
    /// `twin.lock` does not have the request.
    NotLocked(SourceRequest),
    /// The files are not in the cache of this computer.
    NotDownloaded(SourceRequest),
    /// The Twin cannot be found in its repository or archive.
    NotInDownload {
        request: SourceRequest,
        why: String,
    },
    /// A `path` of a downloaded Twin leads out of its repository or archive.
    OutsideDownload(PathBuf),
    MissingFolder(PathBuf),
    NotATwin(PathBuf),
    Unreadable {
        folder: PathBuf,
        error: String,
    },
    WrongUuid {
        folder: PathBuf,
        /// Name of the Twin in `folder`.
        twin: String,
        expected: Uuid,
        actual: Option<Uuid>,
    },
    /// The entry leads back to a Twin that is using it; the names on the way.
    Cycle(Vec<String>),
    /// The same Twin is already used from another folder.
    OtherFolder {
        twin: String,
        folder: PathBuf,
        used: PathBuf,
    },
    /// An override names nothing that this Twin uses.
    OverrideUnused,
    /// The project settings that hold the overrides cannot be read.
    OverridesUnreadable(String),
    /// `twin.lock` cannot be read.
    LockUnreadable(String),
}

impl TwinDependencyProblem {
    /// Stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self.reason {
            TwinDependencyReason::InvalidName => "twin-dependency-name-invalid",
            TwinDependencyReason::DuplicateName => "twin-dependency-name-duplicate",
            TwinDependencyReason::InvalidSource(_) => "twin-dependency-source-invalid",
            TwinDependencyReason::NotLocked(_) => "twin-dependency-not-locked",
            TwinDependencyReason::NotDownloaded(_) => "twin-dependency-not-downloaded",
            TwinDependencyReason::NotInDownload { .. } => "twin-dependency-not-in-download",
            TwinDependencyReason::OutsideDownload(_) => "twin-dependency-outside-download",
            TwinDependencyReason::MissingFolder(_) => "twin-dependency-missing",
            TwinDependencyReason::NotATwin(_) => "twin-dependency-not-a-twin",
            TwinDependencyReason::Unreadable { .. } => "twin-dependency-unreadable",
            TwinDependencyReason::WrongUuid { .. } => "twin-dependency-wrong-uuid",
            TwinDependencyReason::Cycle(_) => "twin-dependency-cycle",
            TwinDependencyReason::OtherFolder { .. } => "twin-dependency-two-folders",
            TwinDependencyReason::OverrideUnused => "twin-dependency-override-unused",
            TwinDependencyReason::OverridesUnreadable(_) => "twin-dependency-overrides-unreadable",
            TwinDependencyReason::LockUnreadable(_) => "twin-lock-unreadable",
        }
    }

    /// What is wrong and how to correct it, without the entry it is about.
    pub fn detail(&self) -> String {
        let overridden = self.overridden_by.is_some();
        // An override is corrected by its own command, see `message`.
        let correct = |fix: &str| {
            if overridden {
                String::new()
            } else {
                format!(". {fix}")
            }
        };
        match &self.reason {
            TwinDependencyReason::InvalidName => "this name cannot be used. Use letters, digits, \
                 `-` and `_`, and start with a letter or digit"
                .to_owned(),
            TwinDependencyReason::DuplicateName => {
                "another entry has this name already. Give one of them another `name`".to_owned()
            }
            TwinDependencyReason::InvalidSource(why) => why.clone(),
            TwinDependencyReason::NotLocked(request) => format!(
                "{LOCK_FILENAME} does not have {request} yet. Run `luncosim twin fetch` in the \
                 folder of the opened Twin"
            ),
            TwinDependencyReason::NotDownloaded(request) => format!(
                "{request} is not downloaded on this computer. Run `luncosim twin fetch` in the \
                 folder of the opened Twin"
            ),
            TwinDependencyReason::NotInDownload { request, why } => format!("{request}: {why}"),
            TwinDependencyReason::OutsideDownload(folder) => format!(
                "`path` leads to {}, outside what was downloaded. Its owner has to declare that \
                 Twin with `git` or `zip`",
                folder.display()
            ),
            TwinDependencyReason::MissingFolder(folder) => format!(
                "there is no folder {}{}",
                folder.display(),
                correct("Correct `path`")
            ),
            TwinDependencyReason::NotATwin(folder) => format!(
                "the folder {} is not a Twin: it has no {MANIFEST_FILENAME}{}",
                folder.display(),
                correct("Correct `path`")
            ),
            TwinDependencyReason::Unreadable { folder, error } => {
                format!("the Twin in {} cannot be read: {error}", folder.display())
            }
            TwinDependencyReason::WrongUuid {
                folder,
                twin,
                expected,
                actual,
            } => {
                let actual = actual.map_or_else(
                    || "which has no UUID".to_owned(),
                    |actual| format!("UUID {actual}"),
                );
                format!(
                    "the folder {} holds another Twin, `{twin}` ({actual}); the expected Twin has \
                     UUID {expected}{}",
                    folder.display(),
                    correct("Correct `path`, or `uuid` if this is the right Twin")
                )
            }
            TwinDependencyReason::Cycle(names) => format!(
                "it leads back to a Twin that uses it ({}). Twins cannot depend on each other; \
                 remove one of these entries",
                names.join(" → ")
            ),
            TwinDependencyReason::OtherFolder { twin, folder, used }
                if source_id(folder).is_some() && source_id(used).is_some() =>
            {
                format!(
                    "two versions of the Twin `{twin}` are wanted, {} and {}. Only \
                     one can be used: ask for the same one in both entries, or choose a folder \
                     for it with `luncosim twin override`",
                    source_id(used).unwrap_or_default(),
                    source_id(folder).unwrap_or_default()
                )
            }
            TwinDependencyReason::OtherFolder { twin, folder, used } => format!(
                "the Twin `{twin}` is used from two folders, {} and {}. Use one of them for both",
                used.display(),
                folder.display()
            ),
            TwinDependencyReason::OverrideUnused => "this Twin uses nothing with this name or \
                 UUID. `luncosim twin status` lists the names"
                .to_owned(),
            TwinDependencyReason::OverridesUnreadable(error) => format!(
                "The overrides cannot be read, so no other Twin is available: {error}. Correct the \
                 file, or start with {} to ignore them",
                overrides::NO_OVERRIDES_FLAG
            ),
            TwinDependencyReason::LockUnreadable(error) => format!(
                "The lock file cannot be read, so no other Twin is available: {error}. Restore \
                 it, or delete it and run `luncosim twin fetch`"
            ),
        }
    }

    /// Which entry does not work, why, and what to do.
    pub fn message(&self) -> String {
        let name = &self.dependency;
        let detail = self.detail();
        if matches!(
            self.reason,
            TwinDependencyReason::OverridesUnreadable(_) | TwinDependencyReason::LockUnreadable(_)
        ) {
            return format!("{detail}.");
        }
        match &self.overridden_by {
            None => format!(
                "`{name}` cannot be used ([[dependencies]] in the {MANIFEST_FILENAME} of `{}`): \
                 {detail}.",
                self.owner
            ),
            Some(used) => {
                let fix = match used.source {
                    OverrideSource::ProjectSettings => format!(
                        "Choose another folder with `luncosim twin override {0} FOLDER`, or go \
                         back to the declared one with `luncosim twin override {0} --remove`",
                        used.key
                    ),
                    OverrideSource::CommandLine => format!(
                        "Correct or leave out {} {}=…",
                        overrides::OVERRIDE_FLAG,
                        used.key
                    ),
                };
                format!(
                    "`{name}` cannot be used (override of `{}`, {}): {detail}. {fix}.",
                    used.key,
                    used.source.as_str()
                )
            }
        }
    }
}

impl TwinDependencies {
    /// Read the manifests of every Twin that the Twin in `root` uses, directly
    /// or through another one, with the overrides of this computer. `root` is
    /// canonical.
    pub fn resolve(root: &Path, manifest: &TwinManifest) -> Self {
        match overrides::active(root) {
            Ok(active) => Self::resolve_with(root, manifest, &active),
            // Without its overrides the Twin would silently use other folders.
            Err(error) => Self::unavailable(
                manifest,
                overrides::DEPENDENCY_OVERRIDES_FIELD,
                TwinDependencyReason::OverridesUnreadable(error),
            ),
        }
    }

    /// [`Self::resolve`] with exactly these overrides.
    pub fn resolve_with(
        root: &Path,
        manifest: &TwinManifest,
        active: &DependencyOverrides,
    ) -> Self {
        match TwinLock::read(root) {
            Ok(lock) => {
                Self::resolve_locked(root, manifest, active, &lock, &lunco_storage::cache_dir())
            }
            Err(error) => Self::unavailable(
                manifest,
                LOCK_FILENAME,
                TwinDependencyReason::LockUnreadable(error),
            ),
        }
    }

    /// A graph without any other Twin, for one reason.
    fn unavailable(manifest: &TwinManifest, what: &str, reason: TwinDependencyReason) -> Self {
        Self {
            name: Some(manifest.name.clone()),
            problems: vec![TwinDependencyProblem {
                owner: manifest.name.clone(),
                dependency: what.to_owned(),
                reason,
                overridden_by: None,
            }],
            ..Self::default()
        }
    }

    /// [`Self::resolve_with`] exactly this lock, and downloads in `cache`.
    pub fn resolve_locked(
        root: &Path,
        manifest: &TwinManifest,
        active: &DependencyOverrides,
        lock: &TwinLock,
        cache: &Path,
    ) -> Self {
        let store = Store { lock, cache };
        let mut graph = Self {
            name: Some(manifest.name.clone()),
            root: root.to_path_buf(),
            ..Self::default()
        };
        let replacements = active
            .iter()
            .map(|(key, replacement)| {
                let target = override_target(root, manifest, active, key, store);
                Replacement {
                    key,
                    replacement,
                    uuid: match &target {
                        Some((_, entry)) => entry.uuid,
                        None => Uuid::parse_str(key).ok(),
                    },
                    declared: target
                        .as_ref()
                        .and_then(|(root, entry)| store.folder(root, entry).ok()),
                    entry: target.map(|(root, entry)| (root, entry.name)),
                    used: std::cell::Cell::new(false),
                }
            })
            .collect::<Vec<_>>();
        let mut using = vec![(root.to_path_buf(), manifest.name.clone())];
        graph.names = graph.resolve_names(root, manifest, &mut using, &replacements, store);
        for unused in replacements.iter().filter(|entry| !entry.used.get()) {
            graph.problems.push(TwinDependencyProblem {
                owner: manifest.name.clone(),
                dependency: unused.key.clone(),
                reason: TwinDependencyReason::OverrideUnused,
                overridden_by: Some(unused.as_used()),
            });
        }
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

    /// The name of the declaring Twin, which its own files may also use.
    pub fn own_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Every download that the graph asks for, there or not.
    pub fn requests(&self) -> &BTreeSet<SourceRequest> {
        &self.requests
    }

    /// What the entry at the end of a chain of names asks for, when it comes from
    /// a repository or archive.
    pub fn request_of(&self, names: &[&str]) -> Option<&SourceRequest> {
        let (name, parents) = names.split_last()?;
        let owner = match parents {
            [] => &self.root,
            _ => self.folder(parents.iter().copied())?,
        };
        self.from_source
            .get(&(owner.to_path_buf(), (*name).to_owned()))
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

    /// Every entry of the graph, each below the one that leads to it, then the
    /// problems that belong to no entry. `owner` is the Twin's own name.
    pub fn status(&self, owner: &str) -> Vec<DependencyStatus> {
        let mut rows = Vec::new();
        let mut reported = vec![false; self.problems.len()];
        self.status_of(
            (owner, &self.root),
            "",
            &self.names,
            &mut reported,
            &mut rows,
        );
        for (problem, _) in self
            .problems
            .iter()
            .zip(&reported)
            .filter(|(_, reported)| !**reported)
        {
            rows.push(DependencyStatus::unusable(problem, ""));
        }
        rows
    }

    fn status_of(
        &self,
        (owner, root): (&str, &Path),
        parent: &str,
        names: &BTreeMap<String, PathBuf>,
        reported: &mut [bool],
        rows: &mut Vec<DependencyStatus>,
    ) {
        for (name, folder) in names {
            let Some(twin) = self.twins.get(folder) else {
                continue;
            };
            let address = format!("{parent}{name}");
            rows.push(DependencyStatus {
                address: address.clone(),
                name: name.clone(),
                owner: owner.to_owned(),
                twin: Some(twin.manifest.name.clone()),
                version: Some(twin.manifest.version.clone()),
                uuid: twin.manifest.uuid,
                folder: Some(folder.clone()),
                overridden_by: self
                    .overridden
                    .get(&(root.to_path_buf(), name.clone()))
                    .map(|source| source.as_str()),
                source: self
                    .from_source
                    .get(&(root.to_path_buf(), name.clone()))
                    .map(ToString::to_string),
                revision: source_id(folder).map(str::to_owned),
                problem: None,
                message: None,
            });
            let parent = format!("{address}{}", lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR);
            self.status_of(
                (&twin.manifest.name, folder),
                &parent,
                &twin.names,
                reported,
                rows,
            );
        }
        for (index, problem) in self.problems.iter().enumerate() {
            if problem.owner == owner && !std::mem::replace(&mut reported[index], true) {
                rows.push(DependencyStatus::unusable(problem, parent));
            }
        }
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
        replacements: &[Replacement<'_>],
        store: Store<'_>,
    ) -> BTreeMap<String, PathBuf> {
        let mut names = BTreeMap::new();
        for (index, entry) in manifest.dependencies.iter().enumerate() {
            let replacement = replacements
                .iter()
                .find(|replacement| replacement.applies(root, entry, store))
                .inspect(|replacement| replacement.used.set(true));
            let result = if !lunco_assets_path::is_twin_dependency_name(&entry.name) {
                Err(TwinDependencyReason::InvalidName)
            } else if manifest.dependencies[..index]
                .iter()
                .any(|earlier| earlier.name == entry.name)
            {
                Err(TwinDependencyReason::DuplicateName)
            } else {
                let folder = replacement.map(|replacement| &replacement.replacement.folder);
                self.resolve_entry(root, entry, folder, using, replacements, store)
            };
            match result {
                Ok(folder) => {
                    if let Some(replacement) = replacement {
                        let entry = (root.to_path_buf(), entry.name.clone());
                        self.overridden
                            .insert(entry, replacement.replacement.source);
                    }
                    names.insert(entry.name.clone(), folder);
                }
                Err(reason) => self.problems.push(TwinDependencyProblem {
                    owner: manifest.name.clone(),
                    dependency: entry.name.clone(),
                    reason,
                    overridden_by: replacement.map(Replacement::as_used),
                }),
            }
        }
        names
    }

    fn resolve_entry(
        &mut self,
        root: &Path,
        entry: &crate::TwinDependencyRef,
        replacement: Option<&PathBuf>,
        using: &mut Vec<(PathBuf, String)>,
        replacements: &[Replacement<'_>],
        store: Store<'_>,
    ) -> Result<PathBuf, TwinDependencyReason> {
        let folder = match replacement {
            Some(folder) => existing_folder(folder)?,
            None => {
                if let Ok(TwinDependencySource::Download { request, .. }) = entry.source() {
                    self.from_source
                        .insert((root.to_path_buf(), entry.name.clone()), request.clone());
                    self.requests.insert(request);
                }
                store.folder(root, entry)?
            }
        };
        if let Some(start) = using.iter().position(|(used, _)| *used == folder) {
            let mut names = using[start..]
                .iter()
                .map(|(_, name)| name.clone())
                .collect::<Vec<_>>();
            names.push(using[start].1.clone());
            return Err(TwinDependencyReason::Cycle(names));
        }
        let check_uuid = |found: &TwinManifest| match entry.uuid {
            Some(expected) if found.uuid != Some(expected) => {
                Err(TwinDependencyReason::WrongUuid {
                    folder: folder.clone(),
                    twin: found.name.clone(),
                    expected,
                    actual: found.uuid,
                })
            }
            _ => Ok(()),
        };
        // A Twin that several others use is read once.
        if let Some(known) = self.twins.get(&folder) {
            check_uuid(&known.manifest)?;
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
        check_uuid(&manifest)?;
        // One identity cannot be served from two folders.
        if let Some((used, _)) = self
            .twins
            .iter()
            .find(|(_, twin)| identity(&twin.manifest) == identity(&manifest))
        {
            return Err(TwinDependencyReason::OtherFolder {
                twin: manifest.name.clone(),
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
        let names = self.resolve_names(&folder, &manifest, using, replacements, store);
        using.pop();
        if let Some(twin) = self.twins.get_mut(&folder) {
            twin.names = names;
        }
        Ok(folder)
    }
}

/// What `twin.lock` and the downloads of this computer say.
#[derive(Clone, Copy)]
struct Store<'a> {
    lock: &'a TwinLock,
    cache: &'a Path,
}

impl Store<'_> {
    /// The folder that `entry` of the Twin in `root` declares.
    fn folder(
        &self,
        root: &Path,
        entry: &crate::TwinDependencyRef,
    ) -> Result<PathBuf, TwinDependencyReason> {
        match entry
            .source()
            .map_err(TwinDependencyReason::InvalidSource)?
        {
            TwinDependencySource::Folder(path) => {
                let folder = lunco_assets_path::normalize(&root.join(path));
                // A repository or archive comes alone, so what lies around it
                // on the computer of its owner is not here.
                match downloads::downloaded_source(root) {
                    Some((top, _)) if !folder.starts_with(&top) => {
                        Err(TwinDependencyReason::OutsideDownload(path.to_path_buf()))
                    }
                    _ => existing_folder(&folder),
                }
            }
            TwinDependencySource::Download { request, subdir } => {
                let Some(locked) = self.lock.sources.get(&request) else {
                    return Err(TwinDependencyReason::NotLocked(request));
                };
                let top = downloads::source_folder(self.cache, &locked.id);
                let Ok(top) = existing_folder(&top) else {
                    return Err(TwinDependencyReason::NotDownloaded(request));
                };
                twin_in_download(&top, entry.uuid, subdir)
                    .map_err(|why| TwinDependencyReason::NotInDownload { request, why })
            }
        }
    }
}

/// The folder of the Twin in the downloaded files `top`.
fn twin_in_download(
    top: &Path,
    uuid: Option<Uuid>,
    subdir: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(subdir) = subdir {
        let folder = lunco_assets_path::normalize(&top.join(subdir));
        if !folder.starts_with(top) || !folder.join(MANIFEST_FILENAME).is_file() {
            return Err(format!(
                "its folder {} is not a Twin. Correct `subdir`",
                subdir.display()
            ));
        }
        return Ok(folder);
    }
    let mut twins = walkdir::WalkDir::new(top)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
        .filter(|file| file.file_type().is_file() && file.file_name() == MANIFEST_FILENAME)
        .filter_map(|file| file.path().parent().map(Path::to_path_buf))
        .collect::<Vec<_>>();
    if let Some(uuid) = uuid {
        // A manifest that cannot be read is not the Twin that is looked for.
        twins.retain(|folder| {
            TwinManifest::read(&folder.join(MANIFEST_FILENAME))
                .is_ok_and(|manifest| manifest.uuid == Some(uuid))
        });
    } else if twins.iter().any(|folder| folder == top) {
        return Ok(top.to_path_buf());
    }
    let folders = twins
        .iter()
        .filter_map(|folder| folder.strip_prefix(top).ok())
        .map(lunco_assets_path::slashed)
        .collect::<Vec<_>>()
        .join(", ");
    match (twins.as_slice(), uuid) {
        ([folder], _) => Ok(folder.clone()),
        ([], Some(uuid)) => Err(format!(
            "it holds no Twin with UUID {uuid}. Correct `uuid`, or ask for another version of it"
        )),
        ([], None) => Err(format!(
            "it holds no Twin: no folder has a {MANIFEST_FILENAME}"
        )),
        _ => Err(format!(
            "it holds several Twins, in {folders}. Name one with `subdir`"
        )),
    }
}

fn existing_folder(folder: &Path) -> Result<PathBuf, TwinDependencyReason> {
    let folder = lunco_assets_path::normalize(folder);
    match lunco_storage::canonicalize_file_path(&folder) {
        Ok(folder) if folder.is_dir() => Ok(folder),
        Err(lunco_storage::StorageError::Io(error))
            if error.kind() != std::io::ErrorKind::NotFound =>
        {
            Err(TwinDependencyReason::Unreadable {
                folder,
                error: error.to_string(),
            })
        }
        Ok(folder) => Err(TwinDependencyReason::MissingFolder(folder)),
        Err(_) => Err(TwinDependencyReason::MissingFolder(folder)),
    }
}

fn source_id(folder: &Path) -> Option<&str> {
    downloads::downloaded_source(folder).map(|(_, id)| id)
}

/// The entry that an override names, and the root of the Twin that declares it.
/// `key` is a name in the open Twin, or an address as [`DependencyStatus`] gives
/// it (`griffin+engine`) for a Twin used further down.
fn override_target(
    root: &Path,
    manifest: &TwinManifest,
    active: &DependencyOverrides,
    key: &str,
    store: Store<'_>,
) -> Option<(PathBuf, crate::TwinDependencyRef)> {
    let mut root = root.to_path_buf();
    let mut manifest = manifest.clone();
    let mut address = String::new();
    let mut names = key
        .split(lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR)
        .peekable();
    while let Some(name) = names.next() {
        address.push_str(name);
        let entry = manifest
            .dependencies
            .iter()
            .find(|entry| entry.name == name)?
            .clone();
        if names.peek().is_none() {
            return Some((root, entry));
        }
        root = match active.get(&address) {
            Some(replacement) => existing_folder(&replacement.folder).ok()?,
            None => store.folder(&root, &entry).ok()?,
        };
        manifest = TwinManifest::read(&root.join(MANIFEST_FILENAME)).ok()?;
        address.push(lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR);
    }
    None
}

/// An override and the declared Twin it stands for.
struct Replacement<'a> {
    key: &'a String,
    replacement: &'a DependencyOverride,
    /// The entry that `key` names: the root of its Twin, and its name.
    entry: Option<(PathBuf, String)>,
    uuid: Option<Uuid>,
    /// The folder that entry declares; it identifies a Twin without a UUID.
    declared: Option<PathBuf>,
    used: std::cell::Cell<bool>,
}

impl Replacement<'_> {
    /// Whether `entry` of the Twin in `root` names the replaced Twin.
    fn applies(&self, root: &Path, entry: &crate::TwinDependencyRef, store: Store<'_>) -> bool {
        self.entry
            .as_ref()
            .is_some_and(|(owner, name)| owner == root && *name == entry.name)
            || (self.uuid.is_some() && entry.uuid == self.uuid)
            || (self.declared.is_some() && store.folder(root, entry).ok() == self.declared)
    }

    fn as_used(&self) -> UsedOverride {
        UsedOverride {
            key: self.key.clone(),
            source: self.replacement.source,
        }
    }
}

impl DependencyStatus {
    fn unusable(problem: &TwinDependencyProblem, parent: &str) -> Self {
        Self {
            address: format!("{parent}{}", problem.dependency),
            name: problem.dependency.clone(),
            owner: problem.owner.clone(),
            twin: None,
            version: None,
            uuid: None,
            folder: None,
            overridden_by: problem
                .overridden_by
                .as_ref()
                .map(|used| used.source.as_str()),
            source: None,
            revision: None,
            problem: Some(problem.code()),
            message: Some(problem.message()),
        }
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
    fn an_override_replaces_the_twin_in_the_whole_chain() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let uuid = "3b7c1d0e-52a8-4f6c-9e1a-b4d28f60c735";
        let motor = format!("name='motor'\nuuid='{uuid}'\nversion='1.0.0'\n");
        write(
            root,
            "site",
            &format!(
                "name='site'\nversion='1.0.0'\n\
                 [[dependencies]]\nname='lander'\npath='../griffin'\n\
                 [[dependencies]]\nname='engine'\nuuid='{uuid}'\npath='../motor'\n"
            ),
        );
        write(
            root,
            "griffin",
            &format!(
                "name='griffin'\nversion='1.0.0'\n\
                 [[dependencies]]\nname='drive'\nuuid='{uuid}'\npath='../motor'\n"
            ),
        );
        write(root, "motor", &motor);
        write(root, "motor-dev", &motor);
        write(root, "other", "name='other'\nversion='1.0.0'\n");
        let site = lunco_storage::canonicalize_file_path(&root.join("site")).unwrap();
        let manifest = TwinManifest::read(&site.join(MANIFEST_FILENAME)).unwrap();
        let resolve = |key: &str, folder: &str| {
            TwinDependencies::resolve_with(
                &site,
                &manifest,
                &DependencyOverrides::from([(
                    key.to_owned(),
                    DependencyOverride {
                        folder: root.join(folder),
                        source: OverrideSource::ProjectSettings,
                    },
                )]),
            )
        };
        let dev = lunco_storage::canonicalize_file_path(&root.join("motor-dev")).unwrap();
        for key in ["engine", "lander+drive", uuid] {
            let graph = resolve(key, "motor-dev");
            assert!(graph.problems().is_empty(), "{:?}", graph.problems());
            assert_eq!(graph.folder(["engine"]), Some(dev.as_path()));
            assert_eq!(graph.folder(["lander", "drive"]), Some(dev.as_path()));
            assert_eq!(
                graph
                    .status("site")
                    .iter()
                    .map(|row| (row.address.as_str(), row.overridden_by.is_some()))
                    .collect::<Vec<_>>(),
                [("engine", true), ("lander", false), ("lander+drive", true)]
            );
        }
        for (key, folder, code) in [
            ("engine", "gone", "twin-dependency-missing"),
            ("engine", "other", "twin-dependency-wrong-uuid"),
            ("drive", "motor-dev", "twin-dependency-override-unused"),
            (
                "lander+gone",
                "motor-dev",
                "twin-dependency-override-unused",
            ),
        ] {
            let graph = resolve(key, folder);
            assert_eq!(graph.problems()[0].code(), code);
            let remove = format!("luncosim twin override {key} --remove");
            assert!(graph.problems()[0].message().contains(&remove));
            assert_eq!(graph.folder(["engine"]).is_none(), key == "engine");
            assert!(
                graph
                    .status("site")
                    .iter()
                    .any(|row| row.problem == Some(code))
            );
        }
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
