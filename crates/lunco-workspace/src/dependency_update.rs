//! Change which files of a repository or archive a Twin uses: a new entry, a
//! newer commit, or the commit that a local folder is at. Every change is
//! resolved and downloaded first, and written only when it works.

use crate::dependency_edit::{
    DependencyEditError, canonical_folder, dependency_name, find_twin_root, project_overrides,
    read_text, refused, remove_overrides, with_dependency, with_dependency_source, write_text,
};
use crate::dependency_fetch::{
    Fetched, Trust, compatible_with, git_command, git_not_started, insert, lock_and_download,
    remote_refs, suitable_tags, write_lock,
};
use lunco_twin::downloads::{LOCK_FILENAME, LockedSource, SourceRequest, TwinLock, Wanted};
use lunco_twin::overrides::{DependencyOverride, DependencyOverrides, OverrideSource};
use lunco_twin::{MANIFEST_FILENAME, TwinDependencies, TwinDependencySource, TwinManifest};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

type Fault = DependencyEditError;

/// A Twin to add from an address, as the user gave it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewSource {
    /// A zip archive when its path ends in `.zip`, else a Git repository.
    pub address: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub rev: Option<String>,
    pub branch: Option<String>,
    pub subdir: Option<String>,
}

/// One line of `twin.lock` that an update changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub request: SourceRequest,
    pub before: Option<LockedSource>,
    pub after: Option<LockedSource>,
}

/// What [`update`] did, or would do.
#[derive(Debug, Default)]
pub struct Update {
    pub changes: Vec<Change>,
    /// Why something named or looked at stays as it is.
    pub notes: Vec<String>,
    pub fetched: Fetched,
}

/// What [`pin`] did.
#[derive(Debug)]
pub struct Pinned {
    pub commit: String,
    pub address: String,
    /// The folder that was used on this computer until now.
    pub override_removed: Option<PathBuf>,
    pub fetched: Fetched,
}

/// A Twin with its files as they are before a change.
struct Opened {
    root: PathBuf,
    text: String,
    lock: TwinLock,
    overrides: DependencyOverrides,
}

impl Opened {
    fn read(twin: &Path) -> Result<Self, Fault> {
        let root = find_twin_root(twin)?;
        let overrides = project_overrides(&root)?
            .into_iter()
            .map(|(name, folder)| {
                let source = OverrideSource::ProjectSettings;
                (name, DependencyOverride { folder, source })
            })
            .collect();
        Ok(Self {
            text: read_text(&root.join(MANIFEST_FILENAME))?,
            lock: TwinLock::read(&root).map_err(|error| refused("twin-lock-unreadable", error))?,
            root,
            overrides,
        })
    }

    fn manifest(&self) -> Result<TwinManifest, Fault> {
        parse(&self.text)
    }

    /// The graph that everybody gets, without the overrides of this computer.
    fn declared(&self, cache: &Path) -> Result<TwinDependencies, Fault> {
        let manifest = self.manifest()?;
        Ok(TwinDependencies::resolve_locked(
            &self.root,
            &manifest,
            &DependencyOverrides::new(),
            &self.lock,
            cache,
        ))
    }

    /// Refuse a graph with a problem that this Twin does not have already.
    fn admit(&self, graph: &TwinDependencies, cache: &Path) -> Result<(), Fault> {
        let before = self.declared(cache)?;
        match graph
            .problems()
            .iter()
            .find(|problem| !before.problems().contains(problem))
        {
            Some(problem) => Err(refused(
                problem.code(),
                format!("{} Nothing was changed", problem.message()),
            )),
            None => Ok(()),
        }
    }
}

fn parse(text: &str) -> Result<TwinManifest, Fault> {
    TwinManifest::parse(text).map_err(|error| refused("twin-unreadable", error))
}

/// Declare the Twin at an address as a dependency of the Twin in `twin`, lock
/// and download it. Returns its name. The address itself counts as confirmed;
/// those that it uses in turn need `accept_new`.
pub fn add_source(
    twin: &Path,
    cache: &Path,
    source: &NewSource,
    accept_new: bool,
    starting: impl FnMut(&SourceRequest),
) -> Result<(String, Fetched), Fault> {
    let opened = Opened::read(twin)?;
    let path = source.address.split(['?', '#']).next().unwrap_or_default();
    let is_zip = path.to_ascii_lowercase().ends_with(".zip");
    let fields = [
        (if is_zip { "zip" } else { "git" }, Some(&source.address)),
        ("version", source.version.as_ref()),
        ("rev", source.rev.as_ref()),
        ("branch", source.branch.as_ref()),
        ("subdir", source.subdir.as_ref()),
    ];
    let fields = fields
        .iter()
        .filter_map(|(key, value)| Some((*key, value.as_ref()?.as_str())))
        .collect::<Vec<_>>();
    // The Twin's own name is known once it is here.
    let declared = opened.manifest()?.dependencies;
    let mut name = source.name.clone().unwrap_or_else(|| "new-twin".to_owned());
    while source.name.is_none() && declared.iter().any(|entry| entry.name == name) {
        name.push('-');
        name.push('1');
    }
    let manifest = parse(&with_dependency(&opened.text, &name, None, &fields)?)?;
    let invalid = |error: String| {
        let hint = if is_zip {
            ""
        } else {
            ". Add --version, --rev or --branch; an archive ends in .zip"
        };
        refused("twin-dependency-source-invalid", format!("{error}{hint}"))
    };
    let request = match manifest.dependencies.last().map(|entry| entry.source()) {
        Some(Ok(TwinDependencySource::Download { request, .. })) => request,
        Some(Err(error)) => return Err(invalid(error)),
        _ => return Err(invalid("this is not an address".to_owned())),
    };
    let mut trust = Trust::new(&opened.lock, accept_new);
    trust.add(&request.address);
    let none = DependencyOverrides::new();
    let (lock, mut fetched) = lock_and_download(
        (&opened.root, &manifest),
        opened.lock.clone(),
        &none,
        cache,
        &trust,
        starting,
    )?;
    let used = fetched
        .graph
        .folder([name.as_str()])
        .and_then(|folder| fetched.graph.twins().get(folder));
    let Some(used) = used else {
        opened.admit(&fetched.graph, cache)?;
        return Err(invalid(format!("{request} cannot be used")));
    };
    if source.name.is_none() {
        name = dependency_name(&used.manifest.name);
    }
    let text = with_dependency(&opened.text, &name, used.manifest.uuid, &fields)?;
    fetched.graph =
        TwinDependencies::resolve_locked(&opened.root, &parse(&text)?, &none, &lock, cache);
    opened.admit(&fetched.graph, cache)?;
    write_text(&opened.root.join(MANIFEST_FILENAME), &text)?;
    write_lock(&opened.root, &lock)?;
    fetched.lock_changed = true;
    Ok((name, fetched))
}

/// Move branches to their newest commit, versions to the newest compatible one
/// and archives to what is at their address now. `names` are addresses as
/// `twin status` gives them; without any, everything that is downloaded.
pub fn update(
    twin: &Path,
    cache: &Path,
    names: &[String],
    dry_run: bool,
    accept_new: bool,
    starting: impl FnMut(&SourceRequest),
) -> Result<Update, Fault> {
    let opened = Opened::read(twin)?;
    let graph = opened.declared(cache)?;
    let mut wanted = BTreeSet::new();
    for name in names {
        let parts = name
            .split(lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR)
            .collect::<Vec<_>>();
        let request = graph.request_of(&parts).ok_or_else(|| {
            refused(
                "twin-update-not-a-download",
                format!(
                    "`{name}` is not a Twin that is downloaded for this one. `luncosim twin \
                     status` lists them; a Twin in a folder is always as it is there"
                ),
            )
        })?;
        wanted.insert(request.clone());
    }
    if names.is_empty() {
        wanted.clone_from(graph.requests());
    }
    let mut update = Update::default();
    let mut lock = opened.lock.clone();
    for request in &wanted {
        match &request.wanted {
            Wanted::Branch(branch) => {
                let commit = remote_refs(&request.address, &format!("refs/heads/{branch}"))?
                    .remove(branch)
                    .ok_or_else(|| {
                        refused(
                            "twin-source-not-found",
                            format!("{request}: the repository has no such branch any more"),
                        )
                    })?;
                insert(&mut lock, request, commit, None);
            }
            Wanted::Version(version) => {
                let mut suitable = suitable_tags(&request.address, version)?;
                let Some((newest, commit)) = suitable.pop() else {
                    continue;
                };
                // Compatible requests share one version.
                let sharing = lock
                    .sources
                    .keys()
                    .filter(|other| {
                        other.address == request.address
                            && matches!(&other.wanted, Wanted::Version(other)
                                if compatible_with(other) == compatible_with(version))
                    })
                    .chain([request])
                    .cloned()
                    .collect::<BTreeSet<_>>();
                for request in sharing {
                    insert(&mut lock, &request, commit.clone(), Some(newest.clone()));
                }
            }
            Wanted::Zip if dry_run => update.notes.push(format!(
                "{request}: not looked at. Whether an archive changed is known only after \
                 downloading it"
            )),
            Wanted::Zip => {
                lock.sources.remove(request);
            }
            Wanted::Rev(_) => {
                if !names.is_empty() {
                    update.notes.push(format!(
                        "{request}: a tag or commit stays. To use another one, change `rev` in \
                         the {MANIFEST_FILENAME} that declares it"
                    ));
                }
            }
        }
    }
    if !dry_run && lock != opened.lock {
        let trust = Trust::new(&opened.lock, accept_new);
        let manifest = opened.manifest()?;
        let downloaded = lock_and_download(
            (&opened.root, &manifest),
            lock,
            &opened.overrides,
            cache,
            &trust,
            starting,
        )?;
        (lock, update.fetched) = downloaded;
        let declared = TwinDependencies::resolve_locked(
            &opened.root,
            &manifest,
            &DependencyOverrides::new(),
            &lock,
            cache,
        );
        opened.admit(&declared, cache)?;
        // The same files packed again are not a change.
        for (request, locked) in &mut lock.sources {
            if let Some(before) = opened.lock.sources.get(request)
                && request.wanted == Wanted::Zip
                && before.hash == locked.hash
            {
                locked.clone_from(before);
            }
        }
        if lock != opened.lock {
            write_lock(&opened.root, &lock)?;
            update.fetched.lock_changed = true;
        }
    }
    update.changes = opened
        .lock
        .sources
        .keys()
        .chain(lock.sources.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|request| Change {
            request: request.clone(),
            before: opened.lock.sources.get(request).cloned(),
            after: lock.sources.get(request).cloned(),
        })
        .filter(|change| {
            change.before.as_ref().map(|source| &source.id)
                != change.after.as_ref().map(|source| &source.id)
        })
        .collect();
    Ok(update)
}

/// Declare the commit that the local folder of the dependency `name` is at, and
/// stop using the folder. Everything in that repository must be committed and
/// pushed.
pub fn pin(
    twin: &Path,
    cache: &Path,
    name: &str,
    accept_new: bool,
    starting: impl FnMut(&SourceRequest),
) -> Result<Pinned, Fault> {
    let mut opened = Opened::read(twin)?;
    let entry = opened
        .manifest()?
        .dependencies
        .into_iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| {
            refused(
                "twin-dependency-not-declared",
                format!(
                    "`{name}` is not in the {MANIFEST_FILENAME} of this Twin. Pin a Twin where it \
                     is declared"
                ),
            )
        })?;
    let key = [
        Some(name.to_owned()),
        entry.uuid.map(|uuid| uuid.to_string()),
    ]
    .into_iter()
    .flatten()
    .find(|key| opened.overrides.contains_key(key));
    let replaced = key.as_ref().and_then(|key| opened.overrides.remove(key));
    let folder = match (&replaced, &entry.path) {
        (Some(replaced), _) => canonical_folder(&replaced.folder)?,
        (None, Some(path)) => canonical_folder(&opened.root.join(path))?,
        (None, None) => {
            return Err(refused(
                "twin-pin-no-folder",
                format!(
                    "`{name}` has no local folder here, so it is what {LOCK_FILENAME} says \
                     already. For a newer one run `luncosim twin update {name}`"
                ),
            ));
        }
    };

    let said = |args: &[&str]| git_in(&folder, args);
    let top = said(&["rev-parse", "--show-toplevel"]).map_err(|_| {
        refused(
            "twin-pin-not-a-repository",
            format!("{} is not in a Git repository", folder.display()),
        )
    })?;
    let top = canonical_folder(Path::new(&top))?;
    let changed = said(&["status", "--porcelain"])?;
    if !changed.is_empty() {
        let more = changed.lines().count().saturating_sub(5);
        let mut shown = changed.lines().take(5).collect::<Vec<_>>().join("\n  ");
        if more > 0 {
            shown.push_str(&format!("\n  and {more} more"));
        }
        return Err(refused(
            "twin-pin-not-committed",
            format!(
                "{} has changes that are not committed:\n  {shown}\nCommit and push them, then \
                 pin again. Nothing was changed",
                top.display()
            ),
        ));
    }
    let commit = said(&["rev-parse", "HEAD"])?;
    if said(&["branch", "--remotes", "--contains", "HEAD"])?.is_empty() {
        return Err(refused(
            "twin-pin-not-pushed",
            format!(
                "commit {commit} of {} is not pushed, so nobody else can get it. Run `git push` \
                 there, then pin again. Nothing was changed",
                top.display()
            ),
        ));
    }
    let address = match &entry.git {
        Some(git) => git.clone(),
        None => {
            let remotes = said(&["remote"])?;
            let remote = remotes
                .lines()
                .find(|remote| *remote == "origin")
                .or_else(|| remotes.lines().next())
                .unwrap_or("origin");
            said(&["remote", "get-url", remote])?
        }
    };
    let subdir = folder
        .strip_prefix(&top)
        .map(lunco_assets_path::slashed)
        .unwrap_or_default();
    let mut source = vec![("git", address.as_str()), ("rev", commit.as_str())];
    if !subdir.is_empty() {
        source.push(("subdir", subdir.as_str()));
    }
    let text = with_dependency_source(&opened.text, name, &source)?;
    let manifest = parse(&text)?;
    let request = manifest
        .dependencies
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.source());
    let mut trust = Trust::new(&opened.lock, accept_new);
    match request {
        Some(Ok(TwinDependencySource::Download { request, .. })) => trust.add(&request.address),
        Some(Err(error)) => return Err(refused("twin-dependency-source-invalid", error)),
        _ => {}
    }
    let (lock, mut fetched) = lock_and_download(
        (&opened.root, &manifest),
        opened.lock.clone(),
        &opened.overrides,
        cache,
        &trust,
        starting,
    )?;
    let none = DependencyOverrides::new();
    let declared = TwinDependencies::resolve_locked(&opened.root, &manifest, &none, &lock, cache);
    opened.admit(&declared, cache)?;
    write_text(&opened.root.join(MANIFEST_FILENAME), &text)?;
    write_lock(&opened.root, &lock)?;
    fetched.lock_changed = lock != opened.lock;
    if let Some(key) = &key {
        remove_overrides(&opened.root, Some(key))?;
    }
    Ok(Pinned {
        commit,
        address,
        override_removed: replaced.map(|_| folder),
        fetched,
    })
}

/// What `git` says about the work tree at `folder`.
fn git_in(folder: &Path, args: &[&str]) -> Result<String, Fault> {
    let output = git_command(None, args)
        .current_dir(folder)
        .output()
        .map_err(git_not_started)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned());
    }
    Err(refused(
        "git-failed",
        format!(
            "git {} in {}: {}",
            args.join(" "),
            folder.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dependency_edit::set_override;
    use crate::dependency_fetch::tests::{Place, twin, unzips, uses};

    fn read(place: &Place, file: &str) -> String {
        std::fs::read_to_string(place.path(file)).unwrap()
    }

    fn update_site(place: &Place, names: &[&str], dry_run: bool) -> Result<Update, Fault> {
        let names = names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        let (site, cache) = (place.path("site"), place.path("cache"));
        update(&site, &cache, &names, dry_run, false, |_| {})
    }

    #[test]
    fn an_update_moves_branches_versions_and_archives_only_when_asked() {
        let place = Place::new();
        let motor = twin("motor", "");
        let file = [("twin.toml", motor.as_str())];
        let first = place.commit("motor", "v1.0.0", &file);
        let tank = twin("tank", "");
        place.commit("tank", "v1.0.0", &[("twin.toml", &tank)]);
        let leg = place.pack("leg.zip", &[("twin.toml", &twin("leg", ""))]);
        let (motor, tank) = (place.address("motor"), place.address("tank"));
        let site = [
            uses("m", &motor, "branch='main'"),
            uses("t", &tank, "version='1.0.0'"),
            unzips("l", &leg, ""),
        ];
        place.write("site", &[("twin.toml", &twin("site", &site.concat()))]);
        place.fetch(true).unwrap();
        assert!(update_site(&place, &[], false).unwrap().changes.is_empty());

        let second = place.commit("motor", "later", &[("new.txt", "")]);
        place.commit("tank", "v1.4.0", &[("new.txt", "")]);
        place.commit("tank", "v2.0.0", &[("newer.txt", "")]);
        place.pack("leg.zip", &[("twin.toml", &twin("leg", "")), ("b.txt", "")]);
        let lock = read(&place, "site/twin.lock");
        place.fetch(false).unwrap();
        assert_eq!(read(&place, "site/twin.lock"), lock);

        let dry = update_site(&place, &[], true).unwrap();
        assert_eq!((dry.changes.len(), dry.notes.len()), (2, 1));
        assert_eq!(read(&place, "site/twin.lock"), lock);
        let one = update_site(&place, &["m"], false).unwrap();
        let [change] = one.changes.as_slice() else {
            panic!("{:?}", one.changes)
        };
        assert_eq!(change.before.as_ref().unwrap().id, first);
        assert_eq!(change.after.as_ref().unwrap().id, second);
        let rest = update_site(&place, &[], false).unwrap();
        assert_eq!(rest.changes.len(), 2);
        let graph = place.open();
        assert!(graph.problems().is_empty(), "{:?}", graph.problems());
        assert!(graph.folder(["t"]).unwrap().join("new.txt").is_file());
        assert!(!graph.folder(["t"]).unwrap().join("newer.txt").exists());
        assert!(graph.folder(["l"]).unwrap().join("b.txt").is_file());
        assert_eq!(
            update_site(&place, &["x"], false).unwrap_err().code,
            "twin-update-not-a-download"
        );
    }

    #[test]
    fn an_update_that_breaks_the_twin_changes_nothing() {
        let place = Place::new();
        place.commit("motor", "a", &[("twin.toml", &twin("motor", ""))]);
        let site = twin("site", &uses("m", &place.address("motor"), "branch='main'"));
        place.write("site", &[("twin.toml", &site)]);
        place.fetch(true).unwrap();
        let lock = read(&place, "site/twin.lock");
        let broken = twin("motor", "[[dependencies]]\nname='x'\npath='../gone'\n");
        place.commit("motor", "b", &[("twin.toml", &broken)]);
        assert_eq!(
            update_site(&place, &[], false).unwrap_err().code,
            "twin-dependency-outside-download"
        );
        assert_eq!(read(&place, "site/twin.lock"), lock);
    }

    #[test]
    fn an_address_is_added_with_the_name_and_uuid_of_its_twin() {
        let place = Place::new();
        let uuid = "3b7c1d0e-52a8-4f6c-9e1a-b4d28f60c735";
        let motor = twin("Big Motor", &format!("uuid='{uuid}'\n"));
        place.commit("motor", "v1.0.0", &[("twin.toml", &motor)]);
        let leg = place.pack("leg.zip", &[("leg/twin.toml", &twin("leg", ""))]);
        place.write("site", &[("twin.toml", &twin("site", "# kept\n"))]);
        let add = |source: NewSource| {
            let (site, cache) = (place.path("site"), place.path("cache"));
            add_source(&site, &cache, &source, false, |_| {}).map(|(name, _)| name)
        };
        let git = NewSource {
            address: place.address("motor"),
            version: Some("1.0.0".into()),
            ..Default::default()
        };
        assert_eq!(add(git.clone()).unwrap(), "big-motor");
        let zip = NewSource {
            address: leg,
            ..Default::default()
        };
        assert_eq!(add(zip).unwrap(), "leg");
        let text = read(&place, "site/twin.toml");
        assert!(text.contains("# kept") && text.contains(uuid), "{text}");
        assert!(place.open().problems().is_empty());
        for (source, code) in [
            (git.clone(), "twin-dependency-name-duplicate"),
            (
                NewSource {
                    version: None,
                    ..git
                },
                "twin-dependency-source-invalid",
            ),
        ] {
            assert_eq!(add(source).unwrap_err().code, code);
        }
        assert_eq!(read(&place, "site/twin.toml"), text);
    }

    #[test]
    fn a_pin_needs_pushed_work_and_ends_the_override() {
        let place = Place::new();
        let nested = [("twins/motor/twin.toml", twin("motor", ""))];
        let nested = nested.each_ref().map(|(path, text)| (*path, text.as_str()));
        place.commit("motor", "v1", &nested);
        let shared = place.address("motor");
        place.git("motor", &["config", "receive.denyCurrentBranch", "ignore"]);
        place.git("", &["clone", "--quiet", &shared, "work"]);
        let site = twin("site", &uses("m", &shared, "branch='main'"));
        place.write("site", &[("twin.toml", &site)]);
        place.fetch(true).unwrap();
        let pin = || {
            let (site, cache) = (place.path("site"), place.path("cache"));
            pin(&site, &cache, "m", false, |_| {})
        };
        assert_eq!(pin().unwrap_err().code, "twin-pin-no-folder");
        let work = place.path("work/twins/motor");
        let work = set_override(&place.path("site"), "m", &work).unwrap();

        place.write("work", &[("twins/motor/new.txt", "")]);
        let refused = pin().unwrap_err();
        assert_eq!(refused.code, "twin-pin-not-committed");
        assert!(refused.message.contains("new.txt"), "{}", refused.message);
        place.git("work", &["add", "--all"]);
        place.git("work", &["commit", "--quiet", "--message", "new"]);
        assert_eq!(pin().unwrap_err().code, "twin-pin-not-pushed");
        assert_eq!(read(&place, "site/twin.toml"), site);
        place.git("work", &["push", "--quiet"]);

        let pinned = pin().unwrap();
        assert_eq!(pinned.commit, place.git("work", &["rev-parse", "HEAD"]));
        assert_eq!(pinned.override_removed, Some(work));
        assert!(project_overrides(&place.path("site")).unwrap().is_empty());
        let graph = place.open();
        assert!(graph.problems().is_empty(), "{:?}", graph.problems());
        let folder = graph.folder(["m"]).unwrap();
        assert!(folder.join("new.txt").is_file() && folder.starts_with(place.path("cache")));

        // A declared folder becomes a commit that everybody can get.
        let site = "[[dependencies]]\nname='m'\npath='../work/twins/motor'\n";
        place.write("site", &[("twin.toml", &twin("site", site))]);
        assert_eq!(pin().unwrap().address, shared);
        assert!(!read(&place, "site/twin.toml").contains("path"));
    }
}
