//! Download the Twins that a Twin takes from a Git repository or a zip archive,
//! and write `twin.lock`.
//!
//! A repository is read by the installed `git`, so a private one works with the
//! access the user already has. An archive needs no other program. Opening a Twin never downloads: it
//! reads `twin.lock` and the shared cache, and reports what is not there.

use crate::dependency_edit::{DependencyEditError, find_twin_root, refused};
use lunco_hash::content::ContentHasher;
use lunco_twin::downloads::{
    LOCK_FILENAME, LockedSource, SourceRequest, TwinLock, Wanted, is_source_id, source_folder,
};
use lunco_twin::overrides::DependencyOverrides;
use lunco_twin::{MANIFEST_FILENAME, TwinDependencies, TwinManifest};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// First line of the file that Git LFS keeps in a repository in place of the
/// content.
const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/v1";

type Fault = DependencyEditError;

/// What [`fetch`] did.
#[derive(Debug, Default)]
pub struct Fetched {
    /// The downloads made now.
    pub downloaded: Vec<(SourceRequest, Download)>,
    pub lock_changed: bool,
    pub graph: TwinDependencies,
}

/// One download that is in the cache now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    /// The commit, or the SHA-256 of the archive.
    pub id: String,
    /// Content identity of its files.
    pub hash: String,
    /// Links and submodules, which lead out of the download.
    pub left_out: Vec<String>,
}

/// Lock and download every repository and archive that the Twin in `root` uses,
/// directly or through another Twin. What `twin.lock` names stays. An address
/// that it does not name yet is an error unless `accept_new`. `starting` hears of
/// each download before it begins.
pub fn fetch(
    root: &Path,
    cache: &Path,
    accept_new: bool,
    starting: impl FnMut(&SourceRequest),
) -> Result<Fetched, Fault> {
    let root = find_twin_root(root)?;
    let manifest = TwinManifest::read(&root.join(MANIFEST_FILENAME))
        .map_err(|error| refused("twin-unreadable", error))?;
    let before = TwinLock::read(&root).map_err(|error| refused("twin-lock-unreadable", error))?;
    let active = lunco_twin::overrides::active(&root)
        .map_err(|error| refused("twin-dependency-overrides-unreadable", error))?;
    let trust = Trust::new(&before, accept_new);
    let (lock, mut fetched) = lock_and_download(
        (&root, &manifest),
        before.clone(),
        &active,
        cache,
        &trust,
        starting,
    )?;
    if lock != before {
        write_lock(&root, &lock)?;
        fetched.lock_changed = true;
    }
    Ok(fetched)
}

/// The addresses that may be downloaded from.
pub(crate) struct Trust {
    all: bool,
    addresses: BTreeSet<String>,
}

impl Trust {
    /// The addresses that `lock` names, or `all`.
    pub(crate) fn new(lock: &TwinLock, all: bool) -> Self {
        Self {
            all,
            addresses: lock.sources.keys().map(|key| key.address.clone()).collect(),
        }
    }

    /// Accept an address that the user gave.
    pub(crate) fn add(&mut self, address: &str) {
        self.addresses.insert(address.to_owned());
    }
}

pub(crate) fn write_lock(root: &Path, lock: &TwinLock) -> Result<(), Fault> {
    let failed = |error: String| refused("twin-lock-not-written", error);
    let text = lock.to_text().map_err(failed)?;
    let path = root.join(LOCK_FILENAME);
    lunco_storage::write_file_sync(&path, text.as_bytes())
        .map_err(|error| failed(format!("{}: {error}", path.display())))
}

/// Complete `lock` for the Twin in `root` with `manifest`, and download what is
/// not in the cache. Writes nothing in the Twin.
pub(crate) fn lock_and_download(
    (root, manifest): (&Path, &TwinManifest),
    mut lock: TwinLock,
    active: &DependencyOverrides,
    cache: &Path,
    trust: &Trust,
    mut starting: impl FnMut(&SourceRequest),
) -> Result<(TwinLock, Fetched), Fault> {
    let mut fetched = Fetched::default();
    loop {
        // What everybody else gets, and what this computer uses with its overrides.
        let declared =
            TwinDependencies::resolve_locked(root, manifest, &Default::default(), &lock, cache);
        let graph = TwinDependencies::resolve_locked(root, manifest, active, &lock, cache);
        let requests: BTreeSet<_> = declared
            .requests()
            .iter()
            .chain(graph.requests())
            .cloned()
            .collect();
        let new: BTreeSet<_> = requests
            .iter()
            .map(|request| request.address.as_str())
            .filter(|address| !trust.addresses.contains(*address))
            .collect();
        if !trust.all && !new.is_empty() {
            return Err(refused(
                "twin-source-not-confirmed",
                format!(
                    "this Twin takes files from addresses that are new here:\n  {}\nIf you \
                     trust them, and the Twins they use in turn, run this command again with \
                     --yes. Nothing was downloaded from them, and this Twin is as before",
                    new.into_iter().collect::<Vec<_>>().join("\n  ")
                ),
            ));
        }
        let mut progress = lock_requests(&requests, &mut lock)?;
        for request in &requests {
            let locked = lock.sources.get(request).cloned();
            let there = |locked: &LockedSource| {
                !locked.hash.is_empty() && source_folder(cache, &locked.id).is_dir()
            };
            if locked.as_ref().is_some_and(there) {
                continue;
            }
            starting(request);
            let stored = download(request, locked, cache)?;
            if request.wanted == Wanted::Zip {
                let archive = LockedSource {
                    id: stored.id.clone(),
                    hash: stored.hash.clone(),
                    version: None,
                };
                lock.sources.insert(request.clone(), archive);
            }
            // Another request may stand for the same commit.
            for locked in lock.sources.values_mut() {
                if locked.id == stored.id {
                    locked.hash.clone_from(&stored.hash);
                }
            }
            progress = true;
            fetched.downloaded.push((request.clone(), stored));
        }
        if !progress {
            lock.sources.retain(|request, _| requests.contains(request));
            fetched.graph = graph;
            return Ok((lock, fetched));
        }
    }
}

/// Give every request to a repository a commit. Requests for compatible versions of one
/// repository share the lowest version that satisfies all of them.
fn lock_requests(requests: &BTreeSet<SourceRequest>, lock: &mut TwinLock) -> Result<bool, Fault> {
    let mut changed = false;
    let mut versions: BTreeMap<(&str, (u64, u64)), Vec<(&SourceRequest, &semver::Version)>> =
        BTreeMap::new();
    for request in requests {
        match &request.wanted {
            Wanted::Version(version) => versions
                .entry((&request.address, compatible_with(version)))
                .or_default()
                .push((request, version)),
            // Its download tells what it is.
            Wanted::Zip => {}
            Wanted::Rev(_) | Wanted::Branch(_) if lock.sources.contains_key(request) => {}
            Wanted::Rev(rev) if is_source_id(rev) => {
                insert(lock, request, rev.clone(), None);
                changed = true;
            }
            Wanted::Rev(name) | Wanted::Branch(name) => {
                let kind = match request.wanted {
                    Wanted::Branch(_) => "refs/heads/",
                    _ => "refs/tags/",
                };
                let commit = remote_refs(&request.address, &format!("{kind}{name}"))?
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
            .filter_map(|(request, _)| lock.sources.get(*request))
            .filter_map(|locked| Some((locked.version.clone()?, locked.id.clone())))
            .max();
        let (version, commit) = match locked {
            Some(locked) if locked.0 >= *lowest => locked,
            _ => lowest_tag(git, lowest)?,
        };
        for (request, _) in group {
            if lock
                .sources
                .get(request)
                .is_none_or(|locked| locked.id != commit)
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
pub(crate) fn insert(
    lock: &mut TwinLock,
    request: &SourceRequest,
    commit: String,
    version: Option<semver::Version>,
) {
    let hash = lock
        .sources
        .values()
        .find(|locked| locked.id == commit)
        .map(|locked| locked.hash.clone())
        .unwrap_or_default();
    lock.sources.insert(
        request.clone(),
        LockedSource {
            id: commit,
            hash,
            version,
        },
    );
}

/// Versions with the same key are compatible, as for Cargo.
pub(crate) fn compatible_with(version: &semver::Version) -> (u64, u64) {
    match version.major {
        0 => (0, version.minor),
        major => (major, 0),
    }
}

/// The lowest version tag (`v1.2.0` or `1.2.0`) that satisfies `wanted`.
fn lowest_tag(git: &str, wanted: &semver::Version) -> Result<(semver::Version, String), Fault> {
    let mut suitable = suitable_tags(git, wanted)?;
    Ok(suitable.swap_remove(0))
}

/// The version tags that satisfy `wanted`, the lowest first; at least one.
pub(crate) fn suitable_tags(
    git: &str,
    wanted: &semver::Version,
) -> Result<Vec<(semver::Version, String)>, Fault> {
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
    let suitable = versions
        .iter()
        .filter(|(version, _)| suits(version))
        .map(|(version, commit)| (version.clone(), commit.clone()))
        .collect::<Vec<_>>();
    if !suitable.is_empty() {
        return Ok(suitable);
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
pub(crate) fn remote_refs(git: &str, pattern: &str) -> Result<BTreeMap<String, String>, Fault> {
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
    plain.retain(|_, commit| is_source_id(commit));
    Ok(plain)
}

/// Put the files that `request` stands for in the cache. `locked` says which
/// files those are; an archive that is not locked yet may hold any. The folder in
/// the cache appears only when it is complete.
fn download(
    request: &SourceRequest,
    locked: Option<LockedSource>,
    cache: &Path,
) -> Result<Download, Fault> {
    let work = source_folder(cache, &format!(".partial-{}", std::process::id()));
    remove_download(&work);
    let result = (|| {
        lunco_storage::ensure_directory_sync(&work).map_err(|error| not_stored(request, error))?;
        let unpacked = work.join("files");
        let mut files = Files::new(&unpacked).map_err(|error| not_stored(request, error))?;
        let found = match (&request.wanted, &locked) {
            (Wanted::Zip, _) => unpack_archive(request, &work, &mut files)?,
            (_, Some(locked)) => {
                unpack_commit(request, &locked.id, &work, &mut files)?;
                locked.id.clone()
            }
            (_, None) => return Err(not_stored(request, "no commit is locked for it")),
        };
        let (hash, left_out) = files.finish(request)?;
        if let Some(locked) = &locked
            && !locked.hash.is_empty()
            && locked.hash != hash
        {
            return Err(refused(
                "twin-source-changed",
                format!(
                    "{request}: its files are not the ones that {LOCK_FILENAME} records for {}. \
                     Nothing was kept. If its owner replaced them on purpose and you want the new \
                     ones, run `luncosim twin update`",
                    locked.id
                ),
            ));
        }
        // The same files in an archive that was packed again are still these.
        let id = locked.map_or(found, |locked| locked.id);
        let folder = source_folder(cache, &id);
        // Another process may have finished the same download in the meantime.
        if !folder.is_dir() {
            std::fs::rename(&unpacked, &folder).map_err(|error| not_stored(request, error))?;
        }
        Ok(Download { id, hash, left_out })
    })();
    remove_download(&work);
    result
}

fn not_stored(request: &SourceRequest, error: impl std::fmt::Display) -> Fault {
    refused("twin-source-not-stored", format!("{request}: {error}"))
}

/// The files of one download while they are written.
struct Files {
    folder: PathBuf,
    hasher: ContentHasher,
    pointers: Vec<String>,
    left_out: Vec<String>,
}

impl Files {
    fn new(folder: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        Ok(Self {
            folder: folder.to_path_buf(),
            hasher: ContentHasher::default(),
            pointers: Vec::new(),
            left_out: Vec::new(),
        })
    }

    /// Write one file. The identity depends on the order, so files come sorted by
    /// `path`.
    fn add(&mut self, path: &str, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.starts_with(LFS_POINTER) {
            self.pointers.push(path.to_owned());
        }
        self.hasher.update(path.as_bytes());
        self.hasher.update(&[0]);
        self.hasher.update(&(bytes.len() as u64).to_le_bytes());
        self.hasher.update(bytes);
        let file = self.folder.join(path);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Two names that differ only in case are one file on some computers.
        let mut created = std::fs::File::create_new(&file)?;
        created.write_all(bytes)?;
        let mut permissions = created.metadata()?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions)
    }

    /// The identity of all files, and what was left out.
    fn finish(self, request: &SourceRequest) -> Result<(String, Vec<String>), Fault> {
        if !self.pointers.is_empty() {
            let more = self.pointers.len().saturating_sub(5);
            let mut shown = self.pointers.into_iter().take(5).collect::<Vec<_>>();
            if more > 0 {
                shown.push(format!("and {more} more"));
            }
            return Err(refused(
                "twin-source-uses-lfs",
                format!(
                    "{request} keeps files in Git LFS, so the download holds only pointers to \
                     them: {}. LunCoSim does not download from Git LFS. The owner of that Twin can \
                     commit these files themselves or declare them as datasets in Assets.toml. To \
                     use your own copy, run `luncosim twin override`",
                    shown.join(", ")
                ),
            ));
        }
        Ok((self.hasher.finish().to_string(), self.left_out))
    }
}

/// Whether `path`, with `/` between its parts, names a file below a folder on
/// every system.
fn is_safe_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// Write the files of the archive at the address of `request` and return the
/// SHA-256 of the archive.
fn unpack_archive(
    request: &SourceRequest,
    work: &Path,
    files: &mut Files,
) -> Result<String, Fault> {
    let unreadable = |error: &dyn std::fmt::Display| {
        refused(
            "twin-archive-unreadable",
            format!("{request}: this is not a zip archive that can be used: {error}"),
        )
    };
    let path = work.join("archive.zip");
    let mut archive =
        std::fs::File::create_new(&path).map_err(|error| not_stored(request, error))?;
    match lunco_storage::file_uri_to_path(&request.address) {
        Ok(Some(local)) => {
            let copied = std::fs::File::open(&local)
                .and_then(|mut local| std::io::copy(&mut local, &mut archive));
            copied.map_err(|error| archive_unreachable(request, error))?;
        }
        Ok(None) => {
            let settings =
                lunco_settings::load_section_from_disk::<lunco_settings::DownloadSettings>();
            let options = lunco_assets_transport::TransferOptions {
                retry_delays: (1..settings.max_attempts)
                    .map(|attempt| settings.retry_delay(attempt))
                    .collect(),
                ..Default::default()
            };
            let restart = |file: &mut std::fs::File| {
                file.set_len(0)
                    .and_then(|()| file.rewind())
                    .map_err(|error| error.to_string())
            };
            lunco_assets_transport::download_to_writer(
                &request.address,
                &mut archive,
                restart,
                |_| Ok(()),
                options,
            )
            .map_err(|error| archive_unreachable(request, error))?;
        }
        Err(error) => return Err(archive_unreachable(request, error)),
    }
    drop(archive);
    let archive = std::fs::File::open(&path).map_err(|error| not_stored(request, error))?;
    let id = sha256(&archive).map_err(|error| not_stored(request, error))?;
    let mut archive =
        zip::ZipArchive::new(BufReader::new(archive)).map_err(|error| unreadable(&error))?;

    let mut entries = BTreeMap::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| unreadable(&error))?;
        // Some programs on Windows write `\` between folders.
        let name = entry.name().map_err(|error| unreadable(&error))?;
        let name = name.replace('\\', "/");
        // The Finder of macOS adds this folder for its own use.
        if entry.is_dir() || name.starts_with("__MACOSX/") {
            continue;
        }
        if !is_safe_path(&name) {
            return Err(unreadable(&format!(
                "the file name `{name}` cannot be used"
            )));
        }
        if entries
            .insert(name.clone(), (index, entry.is_symlink()))
            .is_some()
        {
            return Err(unreadable(&format!("it holds `{name}` twice")));
        }
    }
    // An archive often holds one folder with everything in it.
    let top = entries
        .keys()
        .next()
        .and_then(|name| Some(format!("{}/", name.split_once('/')?.0)))
        .filter(|top| entries.keys().all(|name| name.starts_with(top.as_str())))
        .unwrap_or_default();
    for (name, (index, link)) in &entries {
        let path = &name[top.len()..];
        if *link {
            files.left_out.push(path.to_owned());
            continue;
        }
        let entry = archive
            .by_index(*index)
            .map_err(|error| unreadable(&error))?;
        let size = entry.size();
        let mut bytes = Vec::new();
        entry
            .take(size.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| unreadable(&format!("{name}: {error}")))?;
        if bytes.len() as u64 != size {
            return Err(unreadable(&format!(
                "{name} does not have the size it states"
            )));
        }
        files
            .add(path, &bytes)
            .map_err(|error| not_stored(request, format!("{path}: {error}")))?;
    }
    Ok(id)
}

fn archive_unreachable(request: &SourceRequest, error: impl std::fmt::Display) -> Fault {
    refused(
        "twin-source-unreachable",
        format!(
            "{request} could not be downloaded: {error}\nOpen the address in a browser to check \
             it. An archive that needs a login cannot be used; take that Twin from its repository \
             with `git`"
        ),
    )
}

fn sha256(file: &std::fs::File) -> std::io::Result<String> {
    let mut hasher = ContentHasher::default();
    let mut reader = BufReader::new(file);
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        hasher.update(bytes);
        let read = bytes.len();
        reader.consume(read);
    }
    let identity = hasher.finish();
    let digest = identity.hash().digest();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Write every file of `commit`, exactly as committed.
fn unpack_commit(
    request: &SourceRequest,
    commit: &str,
    work: &Path,
    files: &mut Files,
) -> Result<(), Fault> {
    let failed = |error: &dyn std::fmt::Display| not_stored(request, error);
    let git = &request.address;
    let repository = work.join("git");
    lunco_storage::ensure_directory_sync(&repository).map_err(|error| failed(&error))?;
    let inside = Some(repository.as_path());
    run_git(inside, &["init", "--quiet", "--bare"], git)?;
    let fetch = [
        "fetch",
        "--quiet",
        "--depth=1",
        "--no-tags",
        "--",
        git,
        commit,
    ];
    run_git(inside, &fetch, git)?;
    let listing = run_git(inside, &["ls-tree", "-r", "-z", "--full-tree", commit], git)?;
    let mut wanted = Vec::new();
    for entry in listing.split(|byte| *byte == 0).filter(|e| !e.is_empty()) {
        let entry = std::str::from_utf8(entry)
            .map_err(|_| failed(&"a file name in the repository is not UTF-8"))?;
        let (head, path) = entry
            .split_once('\t')
            .ok_or_else(|| failed(&"git gave an unreadable file list"))?;
        let mut head = head.split(' ');
        let (mode, kind, object) = (head.next(), head.next(), head.next());
        if !is_safe_path(path) {
            return Err(failed(&format!("the file name `{path}` cannot be used")));
        }
        match (mode, kind, object) {
            (Some("100644" | "100755"), Some("blob"), Some(object)) => {
                wanted.push((object.to_owned(), path.to_owned()));
            }
            // Links and submodules lead out of the commit.
            _ => files.left_out.push(path.to_owned()),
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
    let mut child = git_command(inside, &["cat-file", "--batch"])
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
    written.map_err(|error| failed(&error))?;
    if !status.success() {
        return Err(failed(&"git could not read the downloaded files"));
    }
    Ok(())
}

/// Read each wanted object from `git cat-file --batch` and write its file.
fn write_objects(
    output: &mut impl BufRead,
    wanted: &[(String, String)],
    files: &mut Files,
) -> std::io::Result<()> {
    let invalid = |message: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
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
        files.add(path, &bytes)?;
    }
    Ok(())
}

/// Remove an unfinished or refused download. What stays is only disk space.
fn remove_download(folder: &Path) {
    let _ = std::fs::remove_dir_all(folder);
}

/// `git` that never asks on the terminal, follows only addresses that
/// `twin.toml` may hold, and runs nothing from the repository.
pub(crate) fn git_command(repository: Option<&Path>, args: &[&str]) -> Command {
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

pub(crate) fn git_not_started(error: std::io::Error) -> Fault {
    if error.kind() == std::io::ErrorKind::NotFound {
        refused(
            "git-not-installed",
            "Twins from a Git repository need the program `git`. Install it from \
             https://git-scm.com and try again. A Twin from a zip archive does not need it",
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
        .filter(|root| lunco_twin::downloads::downloaded_source(root).is_some())
        .cloned()
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const ENGINE: &str = "3b7c1d0e-52a8-4f6c-9e1a-b4d28f60c735";

    /// Repositories, a Twin that uses them, and a cache.
    pub(crate) struct Place(tempfile::TempDir);

    impl Place {
        pub(crate) fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        pub(crate) fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        pub(crate) fn address(&self, repository: &str) -> String {
            format!("file://{}", self.path(repository).display())
        }

        pub(crate) fn git(&self, repository: &str, args: &[&str]) -> String {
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
        pub(crate) fn commit(&self, repository: &str, tag: &str, files: &[(&str, &str)]) -> String {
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

        pub(crate) fn write(&self, folder: &str, files: &[(&str, &str)]) {
            for (file, text) in files {
                let path = self.path(folder).join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
        }

        pub(crate) fn fetch(&self, accept_new: bool) -> Result<Fetched, Fault> {
            fetch(&self.path("site"), &self.path("cache"), accept_new, |_| {})
        }

        /// What opening the Twin sees, with the lock file as it is.
        pub(crate) fn open(&self) -> TwinDependencies {
            let root = find_twin_root(&self.path("site")).unwrap();
            let manifest = TwinManifest::read(&root.join(MANIFEST_FILENAME)).unwrap();
            let lock = TwinLock::read(&root).unwrap();
            let cache = self.path("cache");
            TwinDependencies::resolve_locked(&root, &manifest, &Default::default(), &lock, &cache)
        }
    }

    pub(crate) fn twin(name: &str, rest: &str) -> String {
        format!("name='{name}'\nversion='1.0.0'\n{rest}")
    }

    pub(crate) fn uses(name: &str, git: &str, wanted: &str) -> String {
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
                "twin-dependency-outside-download",
                "../motor",
            ),
            ("two", "rev='v1'", "twin-dependency-not-in-download", "a, b"),
            (
                "two",
                "rev='v1'\nsubdir='c'",
                "twin-dependency-not-in-download",
                "`subdir`",
            ),
            ("two", &other, "twin-dependency-not-in-download", ENGINE),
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
                is_source_id(name.to_str().unwrap()),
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

    impl Place {
        /// Pack `files` as an archive and return its address.
        pub(crate) fn pack(&self, name: &str, files: &[(&str, &str)]) -> String {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(self.path(name)).unwrap());
            for (file, text) in files {
                let options = zip::write::SimpleFileOptions::default();
                zip.start_file(*file, options).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            self.address(name)
        }
    }

    pub(crate) fn unzips(name: &str, zip: &str, rest: &str) -> String {
        format!("[[dependencies]]\nname='{name}'\nzip='{zip}'\n{rest}\n")
    }

    #[test]
    fn archives_are_locked_downloaded_and_open_offline() {
        let place = Place::new();
        let motor = twin("motor", &format!("uuid='{ENGINE}'\n"));
        // Unsorted, and with what the Finder of macOS adds.
        let engines = place.pack(
            "engines.zip",
            &[
                ("twins/motor/twin.toml", &motor),
                ("twins/motor/a.usda", "1"),
                ("README.md", "engines"),
                ("__MACOSX/._README.md", "x"),
            ],
        );
        let engine = unzips("engine", &engines, &format!("uuid='{ENGINE}'"));
        let nozzle = "[[dependencies]]\nname='nozzle'\npath='./parts/nozzle'\n";
        let griffin = twin("griffin", &format!("{engine}{nozzle}"));
        let nozzle = twin("nozzle", "");
        let files = [
            ("griffin-1.0/twin.toml", griffin.as_str()),
            ("griffin-1.0/parts/nozzle/twin.toml", nozzle.as_str()),
        ];
        let lander = place.pack("griffin.zip", &files);
        let site = twin("site", &unzips("lander", &lander, ""));
        place.write("site", &[("twin.toml", &site)]);

        assert_eq!(
            place.fetch(false).unwrap_err().code,
            "twin-source-not-confirmed"
        );
        let fetched = place.fetch(true).unwrap();
        let problems = fetched.graph.problems();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(fetched.downloaded.len(), 2);

        std::fs::rename(place.path("engines.zip"), place.path("away.zip")).unwrap();
        std::fs::remove_file(place.path("griffin.zip")).unwrap();
        let graph = place.open();
        assert!(graph.problems().is_empty(), "{:?}", graph.problems());
        let engine = graph.folder(["lander", "engine"]).unwrap();
        assert!(engine.ends_with("twins/motor"), "{engine:?}");
        assert!(graph.folder(["lander", "nozzle"]).is_some());
        assert!(place.fetch(false).unwrap().downloaded.is_empty());

        // Packed again, the files are the same; other files are not accepted.
        place.pack("griffin.zip", &[files[1], files[0]]);
        std::fs::rename(place.path("away.zip"), place.path("engines.zip")).unwrap();
        std::fs::remove_dir_all(place.path("cache")).unwrap();
        let again = place.fetch(false).unwrap();
        assert!(again.downloaded.len() == 2 && !again.lock_changed);
        place.pack("griffin.zip", &[files[0]]);
        std::fs::remove_dir_all(place.path("cache")).unwrap();
        assert_eq!(place.fetch(false).unwrap_err().code, "twin-source-changed");
    }

    #[test]
    fn a_repository_and_an_archive_of_it_hold_the_same_files() {
        let place = Place::new();
        let motor = twin("motor", "");
        let files = [("a/b.txt", "1"), ("a-b.txt", "2"), ("twin.toml", &motor)];
        place.commit("motor", "v1", &files);
        let zip = place.path("motor.zip");
        let zip = format!("--output={}", zip.display());
        place.git("motor", &["archive", "--prefix=motor-v1/", &zip, "v1"]);
        let hash = |entry: String| {
            place.write("site", &[("twin.toml", &twin("site", &entry))]);
            place.fetch(true).unwrap().downloaded.remove(0).1.hash
        };
        assert_eq!(
            hash(uses("m", &place.address("motor"), "rev='v1'")),
            hash(unzips("m", &place.address("motor.zip"), ""))
        );
    }

    #[test]
    fn an_archive_that_cannot_be_used_says_why() {
        let place = Place::new();
        let motor = twin("motor", "");
        place.pack("outside.zip", &[("../twin.toml", &motor)]);
        place.pack("empty.zip", &[("a.txt", "")]);
        std::fs::write(place.path("page.zip"), "<html>Sign in</html>").unwrap();
        place.pack("locked.zip", &[("twin.toml", &motor)]);
        let mut bytes = std::fs::read(place.path("locked.zip")).unwrap();
        // The flag that says a file is encrypted, in both of its headers.
        for (header, flags) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
            let at = bytes.windows(4).position(|part| part == header).unwrap();
            bytes[at + flags] |= 1;
        }
        std::fs::write(place.path("locked.zip"), bytes).unwrap();
        for (archive, rest, code, says) in [
            ("outside.zip", "", "twin-archive-unreadable", "../twin.toml"),
            ("page.zip", "", "twin-archive-unreadable", "not a zip"),
            ("locked.zip", "", "twin-archive-unreadable", "assword"),
            ("gone.zip", "", "twin-source-unreachable", "browser"),
            (
                "empty.zip",
                "",
                "twin-dependency-not-in-download",
                "no Twin",
            ),
            (
                "empty.zip",
                "rev='v1'",
                "twin-dependency-source-invalid",
                "`rev` belongs to `git`",
            ),
        ] {
            let site = twin("site", &unzips("m", &place.address(archive), rest));
            place.write("site", &[("twin.toml", &site)]);
            let (found, message) = match place.fetch(true) {
                Ok(fetched) => {
                    let problem = &fetched.graph.problems()[0];
                    (problem.code(), problem.message())
                }
                Err(error) => (error.code, error.message),
            };
            assert_eq!(found, code, "{message}");
            assert!(message.contains(says), "{message}");
        }
        assert!(!place.path("twin.toml").exists());
    }
}
