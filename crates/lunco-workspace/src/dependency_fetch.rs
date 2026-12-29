//! Download the Twins that a Twin takes from Git, and write `twin.lock`.
//!
//! Everything goes through the installed `git`, so a private repository works
//! with the access the user already has. Opening a Twin never downloads: it
//! reads `twin.lock` and the shared cache, and reports what is not there.

use crate::dependency_edit::{DependencyEditError, find_twin_root, refused};
use lunco_hash::content::ContentHasher;
use lunco_twin::downloads::{
    GitRequest, GitWanted, LOCK_FILENAME, LockedCommit, TwinLock, commit_folder, is_commit,
};
use lunco_twin::{MANIFEST_FILENAME, TwinDependencies, TwinManifest};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// First line of the file that Git LFS keeps in a repository in place of the
/// content.
const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/v1";

type Fault = DependencyEditError;

/// What [`fetch`] did.
#[derive(Debug, Default)]
pub struct Fetched {
    /// The commits downloaded now, and links that were left out of each.
    pub downloaded: Vec<(GitRequest, String, Vec<String>)>,
    pub lock_changed: bool,
    pub graph: TwinDependencies,
}

/// Lock and download every repository that the Twin in `root` uses, directly or
/// through another Twin. A commit that `twin.lock` names stays. A repository
/// that it does not name yet is an error unless `accept_new`. `starting` hears of
/// each download before it begins.
pub fn fetch(
    root: &Path,
    cache: &Path,
    accept_new: bool,
    mut starting: impl FnMut(&GitRequest),
) -> Result<Fetched, Fault> {
    let root = find_twin_root(root)?;
    let manifest = TwinManifest::read(&root.join(MANIFEST_FILENAME))
        .map_err(|error| refused("twin-unreadable", error))?;
    let before = TwinLock::read(&root).map_err(|error| refused("twin-lock-unreadable", error))?;
    let known: BTreeSet<_> = before.commits.keys().map(|key| key.git.clone()).collect();
    let mut lock = before.clone();
    let mut fetched = Fetched::default();
    loop {
        // What everybody else gets, and what this computer uses with its overrides.
        let declared =
            TwinDependencies::resolve_locked(&root, &manifest, &Default::default(), &lock, cache);
        let active = lunco_twin::overrides::active(&root)
            .map_err(|error| refused("twin-dependency-overrides-unreadable", error))?;
        let graph = TwinDependencies::resolve_locked(&root, &manifest, &active, &lock, cache);
        let requests: BTreeSet<_> = declared
            .git_requests()
            .iter()
            .chain(graph.git_requests())
            .cloned()
            .collect();
        let new: BTreeSet<_> = requests
            .iter()
            .map(|request| request.git.as_str())
            .filter(|git| !known.contains(*git))
            .collect();
        if !accept_new && !new.is_empty() {
            return Err(refused(
                "twin-source-not-confirmed",
                format!(
                    "this Twin takes files from repositories that are new here:\n  {}\nIf you \
                     trust them, and the Twins they use in turn, run `luncosim twin fetch --yes`. \
                     Nothing was downloaded from them",
                    new.into_iter().collect::<Vec<_>>().join("\n  ")
                ),
            ));
        }
        let mut progress = lock_requests(&requests, &mut lock)?;
        for request in &requests {
            let Some(locked) = lock.commits.get_mut(request) else {
                continue;
            };
            let folder = commit_folder(cache, &locked.commit);
            if folder.is_dir() && !locked.hash.is_empty() {
                continue;
            }
            starting(request);
            let (hash, left_out) = download(request, &locked.commit, &folder)?;
            if !locked.hash.is_empty() && locked.hash != hash {
                remove_download(&folder);
                return Err(refused(
                    "twin-source-changed",
                    format!(
                        "{request}: the files of commit {} are not the ones that {LOCK_FILENAME} \
                         records. Nothing was kept",
                        locked.commit
                    ),
                ));
            }
            let commit = locked.commit.clone();
            // Another request may stand for the same commit.
            for locked in lock.commits.values_mut() {
                if locked.commit == commit {
                    locked.hash.clone_from(&hash);
                }
            }
            progress = true;
            fetched.downloaded.push((request.clone(), commit, left_out));
        }
        if !progress {
            lock.commits.retain(|request, _| requests.contains(request));
            fetched.graph = graph;
            break;
        }
    }
    if lock != before {
        let text = lock
            .to_text()
            .map_err(|error| refused("twin-lock-not-written", error))?;
        let path = root.join(LOCK_FILENAME);
        lunco_storage::write_file_sync(&path, text.as_bytes()).map_err(|error| {
            refused(
                "twin-lock-not-written",
                format!("{}: {error}", path.display()),
            )
        })?;
        fetched.lock_changed = true;
    }
    Ok(fetched)
}

/// Give every request a commit. Requests for compatible versions of one
/// repository share the lowest version that satisfies all of them.
fn lock_requests(requests: &BTreeSet<GitRequest>, lock: &mut TwinLock) -> Result<bool, Fault> {
    let mut changed = false;
    let mut versions: BTreeMap<(&str, (u64, u64)), Vec<(&GitRequest, &semver::Version)>> =
        BTreeMap::new();
    for request in requests {
        match &request.wanted {
            GitWanted::Version(version) => versions
                .entry((&request.git, compatible_with(version)))
                .or_default()
                .push((request, version)),
            GitWanted::Rev(_) | GitWanted::Branch(_) if lock.commits.contains_key(request) => {}
            GitWanted::Rev(rev) if is_commit(rev) => {
                insert(lock, request, rev.clone(), None);
                changed = true;
            }
            GitWanted::Rev(name) | GitWanted::Branch(name) => {
                let kind = match request.wanted {
                    GitWanted::Branch(_) => "refs/heads/",
                    _ => "refs/tags/",
                };
                let commit = remote_refs(&request.git, &format!("{kind}{name}"))?
                    .remove(name)
                    .ok_or_else(|| {
                        let hint = if kind == "refs/tags/" {
                            " (`rev` is a tag or a full commit of 40 characters)"
                        } else {
                            ""
                        };
                        refused(
                            "twin-source-not-found",
                            format!(
                                "{request}: the repository has no such {}{hint}",
                                request.wanted
                            ),
                        )
                    })?;
                insert(lock, request, commit, None);
                changed = true;
            }
        }
    }
    for ((git, _), group) in versions {
        let lowest = group.iter().map(|(_, version)| *version).max();
        let Some(lowest) = lowest else { continue };
        // A version once locked is not lowered or raised without need.
        let locked = group
            .iter()
            .filter_map(|(request, _)| lock.commits.get(*request))
            .filter_map(|locked| Some((locked.version.clone()?, locked.commit.clone())))
            .max();
        let (version, commit) = match locked {
            Some(locked) if locked.0 >= *lowest => locked,
            _ => lowest_tag(git, lowest)?,
        };
        for (request, _) in group {
            if lock
                .commits
                .get(request)
                .is_none_or(|locked| locked.commit != commit)
            {
                insert(lock, request, commit.clone(), Some(version.clone()));
                changed = true;
            }
        }
    }
    Ok(changed)
}

/// Record `commit` for `request`. The hash of a commit that is locked already
/// stands for this request too.
fn insert(
    lock: &mut TwinLock,
    request: &GitRequest,
    commit: String,
    version: Option<semver::Version>,
) {
    let hash = lock
        .commits
        .values()
        .find(|locked| locked.commit == commit)
        .map(|locked| locked.hash.clone())
        .unwrap_or_default();
    lock.commits.insert(
        request.clone(),
        LockedCommit {
            commit,
            hash,
            version,
        },
    );
}

/// Versions with the same key are compatible, as for Cargo.
fn compatible_with(version: &semver::Version) -> (u64, u64) {
    match version.major {
        0 => (0, version.minor),
        major => (major, 0),
    }
}

/// The lowest version tag (`v1.2.0` or `1.2.0`) that satisfies `wanted`.
fn lowest_tag(git: &str, wanted: &semver::Version) -> Result<(semver::Version, String), Fault> {
    let versions = remote_refs(git, "refs/tags/*")?
        .into_iter()
        .filter_map(|(tag, commit)| {
            let version = semver::Version::parse(tag.strip_prefix('v').unwrap_or(&tag)).ok()?;
            Some((version, commit))
        })
        .collect::<BTreeMap<_, _>>();
    let suits = |version: &semver::Version| {
        version >= wanted
            && compatible_with(version) == compatible_with(wanted)
            && (version.pre.is_empty() || !wanted.pre.is_empty())
    };
    if let Some((version, commit)) = versions.iter().find(|(version, _)| suits(version)) {
        return Ok((version.clone(), commit.clone()));
    }
    let known = versions.keys().map(ToString::to_string).collect::<Vec<_>>();
    let known = if known.is_empty() {
        "It has no version tags such as v1.0.0; use `rev`".to_owned()
    } else {
        format!("Its versions are {}", known.join(", "))
    };
    Err(refused(
        "twin-version-not-found",
        format!("{git} has no version that satisfies {wanted}. {known}"),
    ))
}

/// The commits of the matching branches or tags by name, without the prefix.
fn remote_refs(git: &str, pattern: &str) -> Result<BTreeMap<String, String>, Fault> {
    // The second pattern asks for the commit that an annotated tag points to.
    let peeled = format!("{pattern}^{{}}");
    let output = run_git(None, &["ls-remote", "--", git, pattern, &peeled], git)?;
    let output = String::from_utf8_lossy(&output);
    let mut plain = BTreeMap::new();
    let mut commits = BTreeMap::new();
    for line in output.lines() {
        let Some((commit, name)) = line.split_once('\t') else {
            continue;
        };
        let name = name
            .strip_prefix("refs/tags/")
            .or_else(|| name.strip_prefix("refs/heads/"))
            .unwrap_or(name);
        match name.strip_suffix("^{}") {
            Some(name) => commits.insert(name.to_owned(), commit.to_owned()),
            None => plain.insert(name.to_owned(), commit.to_owned()),
        };
    }
    plain.extend(commits);
    plain.retain(|_, commit| is_commit(commit));
    Ok(plain)
}

/// Put the files of `commit` in `folder` and return their identity, with the
/// links that were left out. `folder` appears only when it is complete.
fn download(
    request: &GitRequest,
    commit: &str,
    folder: &Path,
) -> Result<(String, Vec<String>), Fault> {
    let failed = |error: &dyn std::fmt::Display| {
        refused(
            "twin-source-not-stored",
            format!("{request}: {}: {error}", folder.display()),
        )
    };
    let parent = folder
        .parent()
        .ok_or_else(|| failed(&"the cache has no folder"))?;
    lunco_storage::ensure_directory_sync(parent).map_err(|error| failed(&error))?;
    let work = parent.join(format!(".partial-{commit}-{}", std::process::id()));
    remove_download(&work);
    let result = (|| {
        let repository = work.join("git");
        let files = work.join("files");
        lunco_storage::ensure_directory_sync(&repository).map_err(|error| failed(&error))?;
        lunco_storage::ensure_directory_sync(&files).map_err(|error| failed(&error))?;
        let inside = Some(repository.as_path());
        run_git(inside, &["init", "--quiet", "--bare"], &request.git)?;
        run_git(
            inside,
            &[
                "fetch",
                "--quiet",
                "--depth=1",
                "--no-tags",
                "--",
                &request.git,
                commit,
            ],
            &request.git,
        )?;
        let unpacked = unpack(request, &repository, commit, &files)?;
        // Another process may have finished the same commit in the meantime.
        if !folder.is_dir() {
            std::fs::rename(&files, folder).map_err(|error| failed(&error))?;
        }
        Ok(unpacked)
    })();
    remove_download(&work);
    result
}

/// Write every file of `commit` below `files`, exactly as committed.
fn unpack(
    request: &GitRequest,
    repository: &Path,
    commit: &str,
    files: &Path,
) -> Result<(String, Vec<String>), Fault> {
    let failed = |error: &dyn std::fmt::Display| {
        refused("twin-source-not-stored", format!("{request}: {error}"))
    };
    let listing = run_git(
        Some(repository),
        &["ls-tree", "-r", "-z", "--full-tree", commit],
        &request.git,
    )?;
    let mut wanted = Vec::new();
    let mut left_out = Vec::new();
    for entry in listing.split(|byte| *byte == 0).filter(|e| !e.is_empty()) {
        let entry = std::str::from_utf8(entry)
            .map_err(|_| failed(&"a file name in the repository is not UTF-8"))?;
        let (head, path) = entry
            .split_once('\t')
            .ok_or_else(|| failed(&"git gave an unreadable file list"))?;
        let mut head = head.split(' ');
        let (mode, kind, object) = (head.next(), head.next(), head.next());
        let safe = !path.contains(['\\', ':'])
            && Path::new(path)
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
        if !safe {
            return Err(failed(&format!("the file name `{path}` cannot be used")));
        }
        match (mode, kind, object) {
            (Some("100644" | "100755"), Some("blob"), Some(object)) => {
                wanted.push((object.to_owned(), path.to_owned()));
            }
            // Links and submodules lead out of the commit.
            _ => left_out.push(path.to_owned()),
        }
    }
    // The object list goes through a file: a pipe on both ends could block.
    let list = repository.join("wanted-objects");
    let objects = wanted
        .iter()
        .map(|(object, _)| format!("{object}\n"))
        .collect::<String>();
    lunco_storage::write_file_sync(&list, objects.as_bytes()).map_err(|error| failed(&error))?;
    let list = std::fs::File::open(&list).map_err(|error| failed(&error))?;
    let mut child = git_command(Some(repository), &["cat-file", "--batch"])
        .stdin(list)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(git_not_started)?;
    let output = child
        .stdout
        .take()
        .ok_or_else(|| failed(&"git gave no output"))?;
    let written = write_objects(&mut BufReader::new(output), &wanted, files);
    if written.is_err() {
        // It would wait for a reader that is gone.
        let _ = child.kill();
    }
    let status = child.wait().map_err(|error| failed(&error))?;
    let (hash, pointers) = written.map_err(|error| failed(&error))?;
    if !status.success() {
        return Err(failed(&"git could not read the downloaded files"));
    }
    if !pointers.is_empty() {
        let more = pointers.len().saturating_sub(5);
        let mut shown = pointers.iter().take(5).cloned().collect::<Vec<_>>();
        if more > 0 {
            shown.push(format!("and {more} more"));
        }
        return Err(refused(
            "twin-source-uses-lfs",
            format!(
                "{request} keeps files in Git LFS, so the repository holds only pointers to them: \
                 {}. LunCoSim does not download from Git LFS. The owner of that Twin can commit \
                 these files themselves or declare them as datasets in Assets.toml. To use your \
                 own copy, run `luncosim twin override`",
                shown.join(", ")
            ),
        ));
    }
    Ok((hash, left_out))
}

/// Read each wanted object from `git cat-file --batch` and write its file.
/// Returns the identity of all files and the Git LFS pointers among them.
fn write_objects(
    output: &mut impl BufRead,
    wanted: &[(String, String)],
    files: &Path,
) -> std::io::Result<(String, Vec<String>)> {
    let invalid = |message: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
    let mut hasher = ContentHasher::default();
    let mut pointers = Vec::new();
    for (object, path) in wanted {
        let mut head = String::new();
        output.read_line(&mut head)?;
        let size = head
            .strip_prefix(object.as_str())
            .and_then(|rest| rest.trim().strip_prefix("blob "))
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or_else(|| invalid("git gave another file than asked for"))?;
        let mut bytes = Vec::new();
        output.by_ref().take(size).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != size {
            return Err(invalid("a file ended early"));
        }
        output.read_exact(&mut [0])?;
        if bytes.starts_with(LFS_POINTER) {
            pointers.push(path.clone());
        }
        hasher.update(path.as_bytes());
        hasher.update(&[0]);
        hasher.update(&size.to_le_bytes());
        hasher.update(&bytes);
        let file = files.join(path);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Two names that differ only in case are one file on some computers.
        let mut created = std::fs::File::create_new(&file)?;
        std::io::Write::write_all(&mut created, &bytes)?;
        let mut permissions = created.metadata()?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions)?;
    }
    Ok((hasher.finish().to_string(), pointers))
}

/// Remove an unfinished or refused download. What stays is only disk space.
fn remove_download(folder: &Path) {
    let _ = std::fs::remove_dir_all(folder);
}

/// `git` that never asks on the terminal, follows only addresses that
/// `twin.toml` may hold, and runs nothing from the repository.
fn git_command(repository: Option<&Path>, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    if let Some(repository) = repository {
        command.arg("--git-dir").arg(repository);
    }
    command
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null());
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        command.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
    }
    command
}

fn run_git(repository: Option<&Path>, args: &[&str], address: &str) -> Result<Vec<u8>, Fault> {
    let output = git_command(repository, args)
        .output()
        .map_err(git_not_started)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(refused(
        "twin-source-unreachable",
        format!(
            "git could not read {address}: {}\nCheck the address, the network and your access \
             with: git ls-remote {address}",
            said.trim()
        ),
    ))
}

fn git_not_started(error: std::io::Error) -> Fault {
    if error.kind() == std::io::ErrorKind::NotFound {
        refused(
            "git-not-installed",
            "Twins from a repository need the program `git`. Install it from \
             https://git-scm.com and try again",
        )
    } else {
        refused("git-not-started", error)
    }
}

/// The folders of the downloaded Twins of `graph`.
pub fn downloaded_twins(graph: &TwinDependencies) -> Vec<PathBuf> {
    graph
        .twins()
        .keys()
        .filter(|root| lunco_twin::downloads::downloaded_commit(root).is_some())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINE: &str = "3b7c1d0e-52a8-4f6c-9e1a-b4d28f60c735";

    /// Repositories, a Twin that uses them, and a cache.
    struct Place(tempfile::TempDir);

    impl Place {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn address(&self, repository: &str) -> String {
            format!("file://{}", self.path(repository).display())
        }

        fn git(&self, repository: &str, args: &[&str]) -> String {
            let output = Command::new("git")
                .current_dir(self.path(repository))
                .args(["-c", "user.name=test", "-c", "user.email=test@example.org"])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        /// Commit `files` to `repository`, tag the commit and return its name.
        fn commit(&self, repository: &str, tag: &str, files: &[(&str, &str)]) -> String {
            let root = self.path(repository);
            if !root.is_dir() {
                std::fs::create_dir_all(&root).unwrap();
                self.git(repository, &["init", "--quiet", "--initial-branch=main"]);
            }
            self.write(repository, files);
            self.git(repository, &["add", "--all"]);
            self.git(repository, &["commit", "--quiet", "--message", tag]);
            self.git(repository, &["tag", "--annotate", tag, "--message", tag]);
            self.git(repository, &["rev-parse", "HEAD"])
        }

        fn write(&self, folder: &str, files: &[(&str, &str)]) {
            for (file, text) in files {
                let path = self.path(folder).join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
        }

        fn fetch(&self, accept_new: bool) -> Result<Fetched, Fault> {
            fetch(&self.path("site"), &self.path("cache"), accept_new, |_| {})
        }

        /// What opening the Twin sees, with the lock file as it is.
        fn open(&self) -> TwinDependencies {
            let root = find_twin_root(&self.path("site")).unwrap();
            let manifest = TwinManifest::read(&root.join(MANIFEST_FILENAME)).unwrap();
            let lock = TwinLock::read(&root).unwrap();
            let cache = self.path("cache");
            TwinDependencies::resolve_locked(&root, &manifest, &Default::default(), &lock, &cache)
        }
    }

    fn twin(name: &str, rest: &str) -> String {
        format!("name='{name}'\nversion='1.0.0'\n{rest}")
    }

    fn uses(name: &str, git: &str, wanted: &str) -> String {
        format!("[[dependencies]]\nname='{name}'\ngit='{git}'\n{wanted}\n")
    }

    #[test]
    fn the_whole_chain_is_locked_downloaded_and_opens_offline() {
        let place = Place::new();
        let motor = twin("motor", &format!("uuid='{ENGINE}'\n"));
        let commit = place.commit(
            "engines",
            "v1.2.0",
            &[
                ("twins/motor/twin.toml", &motor),
                ("twins/motor/a.usda", "1"),
            ],
        );
        let uuid = format!("uuid='{ENGINE}'\nversion='1.2.0'");
        let nozzle = "[[dependencies]]\nname='nozzle'\npath='./parts/nozzle'\n";
        let engine = uses("engine", &place.address("engines"), &uuid);
        let griffin = twin("griffin", &format!("{engine}{nozzle}"));
        let nozzle = twin("nozzle", "");
        place.commit(
            "griffin",
            "v1",
            &[("twin.toml", &griffin), ("parts/nozzle/twin.toml", &nozzle)],
        );
        let site = twin(
            "site",
            &uses("lander", &place.address("griffin"), "rev='v1'"),
        );
        place.write("site", &[("twin.toml", &site)]);

        let codes = |graph: &TwinDependencies| {
            let codes = graph.problems().iter().map(|problem| problem.code());
            codes.collect::<Vec<_>>()
        };
        assert_eq!(codes(&place.open()), ["twin-dependency-not-locked"]);
        let refused = place.fetch(false).unwrap_err();
        assert_eq!(refused.code, "twin-source-not-confirmed");
        assert!(refused.message.contains("/griffin"), "{}", refused.message);
        assert!(!place.path("cache").exists() && !place.path("site/twin.lock").exists());

        let fetched = place.fetch(true).unwrap();
        assert!(
            fetched.graph.problems().is_empty(),
            "{:?}",
            fetched.graph.problems()
        );
        assert_eq!(fetched.downloaded.len(), 2);

        // The repositories are gone, as without a network.
        std::fs::rename(place.path("engines"), place.path("away-1")).unwrap();
        std::fs::rename(place.path("griffin"), place.path("away-2")).unwrap();
        let graph = place.open();
        assert!(graph.problems().is_empty(), "{:?}", graph.problems());
        let engine = graph.folder(["lander", "engine"]).unwrap();
        assert!(
            engine.ends_with(format!("{commit}/twins/motor")),
            "{engine:?}"
        );
        assert!(graph.folder(["lander", "nozzle"]).is_some());
        let file = engine.join("a.usda");
        assert!(std::fs::metadata(file).unwrap().permissions().readonly());
        let again = place.fetch(false).unwrap();
        assert!(again.downloaded.is_empty() && !again.lock_changed);

        // Another computer has the lock file and not the files.
        std::fs::remove_dir_all(place.path("cache")).unwrap();
        assert_eq!(codes(&place.open()), ["twin-dependency-not-downloaded"]);
        assert_eq!(
            place.fetch(false).unwrap_err().code,
            "twin-source-unreachable"
        );
    }

    #[test]
    fn compatible_versions_share_the_lowest_that_satisfies_all() {
        let place = Place::new();
        let mut commits = BTreeMap::new();
        for tag in ["v1.0.0", "v1.2.0", "v1.3.0", "v2.0.0-beta", "v2.0.0"] {
            let motor = twin("motor", &format!("description='{tag}'\n"));
            commits.insert(tag, place.commit("motor", tag, &[("twin.toml", &motor)]));
        }
        let motor = place.address("motor");
        let griffin = |version: &str| twin("griffin", &uses("m", &motor, version));
        let site = twin(
            "site",
            &format!(
                "{}[[dependencies]]\nname='griffin'\npath='../griffin'\n",
                uses("m", &motor, "version='1.0.0'")
            ),
        );
        let used = |place: &Place| {
            let graph = place.fetch(true).unwrap().graph;
            assert!(graph.problems().is_empty(), "{:?}", graph.problems());
            assert_eq!(graph.folder(["m"]), graph.folder(["griffin", "m"]));
            let folder = graph.folder(["m"]).unwrap();
            folder.file_name().unwrap().to_str().unwrap().to_owned()
        };
        place.write("site", &[("twin.toml", &site)]);
        place.write("griffin", &[("twin.toml", &griffin("version='1.1.0'"))]);
        assert_eq!(used(&place), commits["v1.2.0"]);
        // A locked version stays while it satisfies everybody.
        place.write("griffin", &[("twin.toml", &griffin("version='1.0.0'"))]);
        assert_eq!(used(&place), commits["v1.2.0"]);

        place.write("griffin", &[("twin.toml", &griffin("version='2.0.0'"))]);
        let graph = place.fetch(true).unwrap().graph;
        let problem = &graph.problems()[0];
        assert_eq!(problem.code(), "twin-dependency-two-folders");
        let message = problem.message();
        assert!(
            message.contains("two versions of the Twin `motor`"),
            "{message}"
        );
        assert!(message.contains(&commits["v2.0.0"]), "{message}");

        place.write("griffin", &[("twin.toml", &griffin("version='1.9.0'"))]);
        let missing = place.fetch(true).unwrap_err();
        assert_eq!(missing.code, "twin-version-not-found");
        assert!(missing.message.contains("1.3.0"), "{}", missing.message);
    }

    #[test]
    fn a_branch_stays_at_its_locked_commit() {
        let place = Place::new();
        let first = place.commit("motor", "a", &[("twin.toml", &twin("motor", ""))]);
        let site = twin("site", &uses("m", &place.address("motor"), "branch='main'"));
        place.write("site", &[("twin.toml", &site)]);
        place.fetch(true).unwrap();
        place.commit("motor", "b", &[("later.txt", "")]);
        let graph = place.fetch(false).unwrap().graph;
        assert!(graph.folder(["m"]).unwrap().ends_with(first));
    }

    #[test]
    fn a_repository_that_cannot_be_used_says_why() {
        let place = Place::new();
        let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 1\n";
        let motor = twin("motor", "");
        place.commit("lfs", "v1", &[("twin.toml", &motor), ("moon.tif", pointer)]);
        let outside = twin("outside", "[[dependencies]]\nname='x'\npath='../motor'\n");
        place.commit("outside", "v1", &[("twin.toml", &outside)]);
        place.commit(
            "two",
            "v1",
            &[("a/twin.toml", &motor), ("b/twin.toml", &motor)],
        );
        let ask = |repository: &str, wanted: &str| {
            let site = twin("site", &uses("m", &place.address(repository), wanted));
            place.write("site", &[("twin.toml", &site)]);
            match place.fetch(true) {
                Ok(fetched) => {
                    let problem = &fetched.graph.problems()[0];
                    (problem.code(), problem.message())
                }
                Err(error) => (error.code, error.message),
            }
        };
        let other = format!("rev='v1'\nuuid='{ENGINE}'");
        for (repository, wanted, code, says) in [
            ("lfs", "rev='v1'", "twin-source-uses-lfs", "moon.tif"),
            (
                "outside",
                "rev='v1'",
                "twin-dependency-outside-repository",
                "../motor",
            ),
            (
                "two",
                "rev='v1'",
                "twin-dependency-not-in-repository",
                "a, b",
            ),
            (
                "two",
                "rev='v1'\nsubdir='c'",
                "twin-dependency-not-in-repository",
                "`subdir`",
            ),
            ("two", &other, "twin-dependency-not-in-repository", ENGINE),
            ("two", "rev='v9'", "twin-source-not-found", "rev v9"),
            (
                "two",
                "version='1.0.0'",
                "twin-version-not-found",
                "use `rev`",
            ),
            (
                "gone",
                "rev='v1'",
                "twin-source-unreachable",
                "git ls-remote",
            ),
        ] {
            let (found, message) = ask(repository, wanted);
            assert_eq!(found, code, "{message}");
            assert!(message.contains(says), "{message}");
        }
        let partial = std::fs::read_dir(place.path("cache/twins/source")).unwrap();
        for entry in partial {
            let name = entry.unwrap().file_name();
            assert!(
                is_commit(name.to_str().unwrap()),
                "{name:?} was left behind"
            );
        }
    }

    #[test]
    fn files_that_differ_from_the_lock_are_refused() {
        let place = Place::new();
        place.commit("motor", "v1", &[("twin.toml", &twin("motor", ""))]);
        let site = twin("site", &uses("m", &place.address("motor"), "rev='v1'"));
        place.write("site", &[("twin.toml", &site)]);
        place.fetch(true).unwrap();
        let path = place.path("site/twin.lock");
        let lock = std::fs::read_to_string(&path).unwrap();
        let hash = lock.lines().find(|line| line.starts_with("hash")).unwrap();
        std::fs::write(&path, lock.replace(hash, "hash = \"bafkother\"")).unwrap();
        std::fs::remove_dir_all(place.path("cache")).unwrap();
        assert_eq!(place.fetch(false).unwrap_err().code, "twin-source-changed");
        assert_eq!(
            place.open().problems()[0].code(),
            "twin-dependency-not-downloaded"
        );
    }
}
