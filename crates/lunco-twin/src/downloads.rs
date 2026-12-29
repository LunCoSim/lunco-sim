//! Twins downloaded from Git, and `twin.lock`, which says which commit of a
//! repository each request stands for.
//!
//! A downloaded commit is kept once per computer, in the shared cache:
//!
//! ```text
//! <cache>/twins/source/<commit>/…   the files of the commit, never changed
//! <cache>/twins/data/<commit>/…     what a Twin in it downloads or generates
//! ```
//!
//! Everything here is a function of the path, so a Twin's root alone says
//! whether it was downloaded.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The lock file, next to `twin.toml`. It belongs in version control.
pub const LOCK_FILENAME: &str = "twin.lock";
const LOCK_FORMAT: u32 = 1;
const LOCK_HEADER: &str = "# Written by `luncosim twin fetch`. Keep it in version control.\n";

const TWINS: &str = "twins";
const SOURCE: &str = "source";
const DATA: &str = "data";

/// Which commit of a repository a `[[dependencies]]` entry asks for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GitWanted {
    /// A full commit or the name of a tag.
    Rev(String),
    /// This version or a later compatible one, from the tags.
    Version(semver::Version),
    /// The head of a branch at the time it was locked.
    Branch(String),
}

impl std::fmt::Display for GitWanted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rev(rev) => write!(f, "rev {rev}"),
            Self::Version(version) => write!(f, "version {version}"),
            Self::Branch(branch) => write!(f, "branch {branch}"),
        }
    }
}

/// A repository and the commit wanted from it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitRequest {
    pub git: String,
    pub wanted: GitWanted,
}

impl std::fmt::Display for GitRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.git, self.wanted)
    }
}

/// The commit that a request stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedCommit {
    pub commit: String,
    /// Content identity of the files of the commit.
    pub hash: String,
    /// The version chosen for a [`GitWanted::Version`].
    pub version: Option<semver::Version>,
}

/// `twin.lock` of the opened Twin: every repository its dependency graph uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TwinLock {
    pub commits: BTreeMap<GitRequest, LockedCommit>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    format: u32,
    #[serde(default, rename = "source", skip_serializing_if = "Vec::is_empty")]
    sources: Vec<LockEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LockEntry {
    git: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<semver::Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chosen: Option<semver::Version>,
    commit: String,
    hash: String,
}

impl TwinLock {
    /// The lock of the Twin in `root`; empty when it has none.
    pub fn read(root: &Path) -> Result<Self, String> {
        let path = root.join(LOCK_FILENAME);
        let text = match lunco_storage::read_text_file_sync(&path) {
            Ok(text) => text,
            Err(lunco_storage::StorageError::NotFound) => return Ok(Self::default()),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        Self::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let file: LockFile = toml::from_str(text).map_err(|error| error.to_string())?;
        if file.format != LOCK_FORMAT {
            return Err(format!(
                "lock format {} is not known to this LunCoSim, which reads format {LOCK_FORMAT}",
                file.format
            ));
        }
        let mut commits = BTreeMap::new();
        for entry in file.sources {
            if !is_commit(&entry.commit) {
                return Err(format!("`{}` is not a full commit", entry.commit));
            }
            let request = git_request(&entry.git, entry.rev, entry.version, entry.branch)?;
            let locked = LockedCommit {
                commit: entry.commit,
                hash: entry.hash,
                version: entry.chosen,
            };
            if commits.insert(request.clone(), locked).is_some() {
                return Err(format!("{request} is locked twice"));
            }
        }
        Ok(Self { commits })
    }

    pub fn to_text(&self) -> Result<String, String> {
        let sources = self
            .commits
            .iter()
            .map(|(request, locked)| {
                let (mut rev, mut version, mut branch) = (None, None, None);
                match &request.wanted {
                    GitWanted::Rev(value) => rev = Some(value.clone()),
                    GitWanted::Version(value) => version = Some(value.clone()),
                    GitWanted::Branch(value) => branch = Some(value.clone()),
                }
                LockEntry {
                    git: request.git.clone(),
                    rev,
                    version,
                    branch,
                    chosen: locked.version.clone(),
                    commit: locked.commit.clone(),
                    hash: locked.hash.clone(),
                }
            })
            .collect();
        let file = LockFile {
            format: LOCK_FORMAT,
            sources,
        };
        let text = toml::to_string(&file).map_err(|error| error.to_string())?;
        Ok(format!("{LOCK_HEADER}{text}"))
    }
}

/// What the entry asks for, or what is wrong with it.
pub(crate) fn git_request(
    git: &str,
    rev: Option<String>,
    version: Option<semver::Version>,
    branch: Option<String>,
) -> Result<GitRequest, String> {
    let wanted = match (rev, version, branch) {
        (Some(rev), None, None) => GitWanted::Rev(rev),
        (None, Some(version), None) => GitWanted::Version(version),
        (None, None, Some(branch)) => GitWanted::Branch(branch),
        _ => return Err("give one of `rev`, `version` and `branch` with `git`".to_owned()),
    };
    if let GitWanted::Rev(name) | GitWanted::Branch(name) = &wanted
        && (name.is_empty()
            || name.starts_with('-')
            || name
                .contains(|c: char| c.is_whitespace() || c.is_control() || "*?[\\^~:".contains(c)))
    {
        return Err(format!("`{name}` is not a commit, tag or branch name"));
    }
    let git = git.trim_end_matches('/');
    admit_git_address(git)?;
    Ok(GitRequest {
        git: git.to_owned(),
        wanted,
    })
}

fn admit_git_address(git: &str) -> Result<(), String> {
    let web = git.strip_prefix("https://");
    if let Some(rest) = web
        && rest
            .split('/')
            .next()
            .is_some_and(|host| host.contains('@'))
    {
        // The address is shared with everyone who gets the Twin.
        return Err(
            "leave the user name and password out of `git`; Git asks its own \
                    credential store"
                .to_owned(),
        );
    }
    let ssh = git
        .strip_prefix("ssh://")
        .or_else(|| git.strip_prefix("git@"));
    let rest = web.or(ssh).or_else(|| git.strip_prefix("file://"));
    let plain = |rest: &str| {
        !rest.is_empty()
            && !rest.starts_with('-')
            && !rest.contains(|c: char| c.is_whitespace() || c.is_control())
    };
    if rest.is_some_and(plain) {
        Ok(())
    } else {
        Err(format!(
            "`{git}` is not a repository address. Write https://host/owner/repository, \
             git@host:owner/repository, ssh://… or file://…"
        ))
    }
}

/// Whether `text` is the full name of a commit.
pub fn is_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Where the shared cache `cache` keeps the files of `commit`.
pub fn commit_folder(cache: &Path, commit: &str) -> PathBuf {
    cache.join(TWINS).join(SOURCE).join(commit)
}

/// The commit whose downloaded files contain `path`, and their top folder.
pub fn downloaded_commit(path: &Path) -> Option<(PathBuf, &str)> {
    let (top, commit, _) = split(path, SOURCE)?;
    Some((top, commit))
}

/// Where a Twin in `root` keeps what it downloads and generates, when `root`
/// itself was downloaded and stays as it is.
pub fn generated_data_folder(root: &Path) -> Option<PathBuf> {
    swap(root, SOURCE, DATA)
}

/// The Twin root whose [`generated_data_folder`] is `folder`.
pub fn root_of_generated_data(folder: &Path) -> Option<PathBuf> {
    swap(folder, DATA, SOURCE)
}

fn swap(path: &Path, from: &str, to: &str) -> Option<PathBuf> {
    let (top, commit, inside) = split(path, from)?;
    Some(top.parent()?.parent()?.join(to).join(commit).join(inside))
}

/// `path` below `…/twins/<kind>/<commit>`: that folder, the commit and the rest.
fn split<'a>(path: &'a Path, kind: &str) -> Option<(PathBuf, &'a str, PathBuf)> {
    let parts = path.iter().collect::<Vec<_>>();
    let at = parts.windows(3).position(|part| {
        part[0] == OsStr::new(TWINS)
            && part[1] == OsStr::new(kind)
            && part[2].to_str().is_some_and(is_commit)
    })?;
    let end = at + 3;
    Some((
        parts[..end].iter().collect(),
        parts[at + 2].to_str()?,
        parts[end..].iter().collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn a_lock_survives_writing_and_reading() {
        let mut lock = TwinLock::default();
        for (wanted, version) in [
            (GitWanted::Rev("v2".into()), None),
            (
                GitWanted::Version(semver::Version::new(1, 2, 0)),
                Some(semver::Version::new(1, 4, 0)),
            ),
            (GitWanted::Branch("main".into()), None),
        ] {
            let request = GitRequest {
                git: "https://example.org/griffin".into(),
                wanted,
            };
            lock.commits.insert(
                request,
                LockedCommit {
                    commit: COMMIT.into(),
                    hash: "bafk".into(),
                    version,
                },
            );
        }
        let text = lock.to_text().unwrap();
        assert_eq!(TwinLock::parse(&text), Ok(lock));
        assert!(
            TwinLock::parse(&text.replace("format = 1", "format = 9"))
                .unwrap_err()
                .contains("format 9")
        );
        assert!(TwinLock::parse(&text.replace(COMMIT, "0123")).is_err());
    }

    #[test]
    fn an_address_is_a_repository_and_holds_no_password() {
        let ask = |git: &str| git_request(git, Some("v1".into()), None, None);
        for good in [
            "https://github.com/LunCoSim/griffin",
            "git@github.com:LunCoSim/griffin.git",
            "ssh://git@example.org/griffin",
            "file:///srv/griffin",
        ] {
            assert!(ask(good).is_ok(), "{good}");
        }
        for bad in [
            "https://me:secret@example.org/griffin",
            "ext::sh -c id",
            "--upload-pack=id",
            "../griffin",
            "http://example.org/griffin",
            "https://",
            "git@-oProxyCommand=id",
        ] {
            assert!(ask(bad).is_err(), "{bad}");
        }
        assert!(git_request("https://a/b", None, None, None).is_err());
        assert!(git_request("https://a/b", Some("--all".into()), None, None).is_err());
    }

    #[test]
    fn generated_data_stays_out_of_a_downloaded_twin() {
        let cache = Path::new("/cache/lunco");
        let root = commit_folder(cache, COMMIT).join("twins/engine");
        let data = generated_data_folder(&root).unwrap();
        assert_eq!(
            data,
            cache.join("twins/data").join(COMMIT).join("twins/engine")
        );
        assert_eq!(root_of_generated_data(&data), Some(root.clone()));
        assert_eq!(
            downloaded_commit(&root),
            Some((commit_folder(cache, COMMIT), COMMIT))
        );
        assert_eq!(generated_data_folder(Path::new("/home/me/griffin")), None);
    }
}
