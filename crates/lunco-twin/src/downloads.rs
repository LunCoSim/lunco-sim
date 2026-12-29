//! Twins downloaded from a Git repository or a zip archive, and `twin.lock`,
//! which says which files each request stands for.
//!
//! A download is kept once per computer, in the shared cache. Its id is the
//! commit, or the SHA-256 of the archive:
//!
//! ```text
//! <cache>/twins/source/<id>/…   the downloaded files, never changed
//! <cache>/twins/data/<id>/…     what a Twin in it downloads or generates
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

/// What a `[[dependencies]]` entry asks for at an address.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wanted {
    /// A full commit or the name of a tag.
    Rev(String),
    /// This version or a later compatible one, from the tags.
    Version(semver::Version),
    /// The head of a branch at the time it was locked.
    Branch(String),
    /// The zip archive at the address.
    Zip,
}

impl std::fmt::Display for Wanted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rev(rev) => write!(f, "rev {rev}"),
            Self::Version(version) => write!(f, "version {version}"),
            Self::Branch(branch) => write!(f, "branch {branch}"),
            Self::Zip => write!(f, "zip"),
        }
    }
}

/// An address and what is wanted from it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceRequest {
    pub address: String,
    pub wanted: Wanted,
}

impl std::fmt::Display for SourceRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.address, self.wanted)
    }
}

/// The files that a request stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedSource {
    /// The commit, or the SHA-256 of the archive.
    pub id: String,
    /// Content identity of the files.
    pub hash: String,
    /// The version chosen for a [`Wanted::Version`].
    pub version: Option<semver::Version>,
}

/// `twin.lock` of the opened Twin: every source its dependency graph uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TwinLock {
    pub sources: BTreeMap<SourceRequest, LockedSource>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<semver::Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chosen: Option<semver::Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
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
        let mut sources = BTreeMap::new();
        for entry in file.sources {
            let (request, id) = match (entry.git, entry.zip, entry.commit, entry.sha256) {
                (Some(git), None, Some(commit), None) => (
                    git_request(&git, entry.rev, entry.version, entry.branch)?,
                    commit,
                ),
                (None, Some(zip), None, Some(sha256)) => (zip_request(&zip)?, sha256),
                _ => {
                    return Err("a source has `git` and `commit`, or `zip` and `sha256`".to_owned());
                }
            };
            if !is_source_id(&id) {
                return Err(format!("`{id}` is not a full commit or SHA-256"));
            }
            let locked = LockedSource {
                id,
                hash: entry.hash,
                version: entry.chosen,
            };
            if sources.insert(request.clone(), locked).is_some() {
                return Err(format!("{request} is locked twice"));
            }
        }
        Ok(Self { sources })
    }

    pub fn to_text(&self) -> Result<String, String> {
        let sources = self
            .sources
            .iter()
            .map(|(request, locked)| {
                let (mut rev, mut version, mut branch) = (None, None, None);
                match &request.wanted {
                    Wanted::Rev(value) => rev = Some(value.clone()),
                    Wanted::Version(value) => version = Some(value.clone()),
                    Wanted::Branch(value) => branch = Some(value.clone()),
                    Wanted::Zip => {}
                }
                let is_zip = request.wanted == Wanted::Zip;
                let given = |when: bool, text: &String| when.then(|| text.clone());
                LockEntry {
                    git: given(!is_zip, &request.address),
                    zip: given(is_zip, &request.address),
                    rev,
                    version,
                    branch,
                    chosen: locked.version.clone(),
                    commit: given(!is_zip, &locked.id),
                    sha256: given(is_zip, &locked.id),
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
) -> Result<SourceRequest, String> {
    let wanted = match (rev, version, branch) {
        (Some(rev), None, None) => Wanted::Rev(rev),
        (None, Some(version), None) => Wanted::Version(version),
        (None, None, Some(branch)) => Wanted::Branch(branch),
        _ => return Err("give one of `rev`, `version` and `branch` with `git`".to_owned()),
    };
    if let Wanted::Rev(name) | Wanted::Branch(name) = &wanted
        && (name.is_empty()
            || name.starts_with('-')
            || name
                .contains(|c: char| c.is_whitespace() || c.is_control() || "*?[\\^~:".contains(c)))
    {
        return Err(format!("`{name}` is not a commit, tag or branch name"));
    }
    let git = git.trim_end_matches('/');
    admit_git_address(git)?;
    Ok(SourceRequest {
        address: git.to_owned(),
        wanted,
    })
}

/// The request for the archive at `zip`, or what is wrong with the address.
pub(crate) fn zip_request(zip: &str) -> Result<SourceRequest, String> {
    if holds_user_name(zip) {
        return Err("leave the user name and password out of `zip`".to_owned());
    }
    let rest = zip
        .strip_prefix("https://")
        .or_else(|| zip.strip_prefix("file://"));
    if !rest.is_some_and(is_plain_address) {
        return Err(format!(
            "`{zip}` is not the address of an archive. Write https://host/file.zip or file://…"
        ));
    }
    Ok(SourceRequest {
        address: zip.to_owned(),
        wanted: Wanted::Zip,
    })
}

fn holds_user_name(address: &str) -> bool {
    address
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .is_some_and(|host| host.contains('@'))
}

fn is_plain_address(rest: &str) -> bool {
    !rest.is_empty()
        && !rest.starts_with('-')
        && !rest.contains(|c: char| c.is_whitespace() || c.is_control())
}

fn admit_git_address(git: &str) -> Result<(), String> {
    if holds_user_name(git) {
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
    let rest = ssh
        .or_else(|| git.strip_prefix("https://"))
        .or_else(|| git.strip_prefix("file://"));
    if rest.is_some_and(is_plain_address) {
        Ok(())
    } else {
        Err(format!(
            "`{git}` is not a repository address. Write https://host/owner/repository, \
             git@host:owner/repository, ssh://… or file://…"
        ))
    }
}

/// Whether `text` is a full commit or a SHA-256.
pub fn is_source_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Where the shared cache `cache` keeps the files of the download `id`.
pub fn source_folder(cache: &Path, id: &str) -> PathBuf {
    cache.join(TWINS).join(SOURCE).join(id)
}

/// The download whose files contain `path`: their top folder and its id.
pub fn downloaded_source(path: &Path) -> Option<(PathBuf, &str)> {
    let (top, id, _) = split(path, SOURCE)?;
    Some((top, id))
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
    let (top, id, inside) = split(path, from)?;
    Some(top.parent()?.parent()?.join(to).join(id).join(inside))
}

/// `path` below `…/twins/<kind>/<id>`: that folder, the id and the rest.
fn split<'a>(path: &'a Path, kind: &str) -> Option<(PathBuf, &'a str, PathBuf)> {
    let parts = path.iter().collect::<Vec<_>>();
    let at = parts.windows(3).position(|part| {
        part[0] == OsStr::new(TWINS)
            && part[1] == OsStr::new(kind)
            && part[2].to_str().is_some_and(is_source_id)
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
    const ARCHIVE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_lock_survives_writing_and_reading() {
        let mut lock = TwinLock::default();
        for (wanted, version) in [
            (Wanted::Rev("v2".into()), None),
            (
                Wanted::Version(semver::Version::new(1, 2, 0)),
                Some(semver::Version::new(1, 4, 0)),
            ),
            (Wanted::Branch("main".into()), None),
        ] {
            let request = SourceRequest {
                address: "https://example.org/griffin".into(),
                wanted,
            };
            lock.sources.insert(
                request,
                LockedSource {
                    id: COMMIT.into(),
                    hash: "bafk".into(),
                    version,
                },
            );
        }
        lock.sources.insert(
            zip_request("https://example.org/griffin.zip?v=1").unwrap(),
            LockedSource {
                id: ARCHIVE.into(),
                hash: "bafk".into(),
                version: None,
            },
        );
        let text = lock.to_text().unwrap();
        assert_eq!(TwinLock::parse(&text), Ok(lock));
        assert!(
            TwinLock::parse(&text.replace("format = 1", "format = 9"))
                .unwrap_err()
                .contains("format 9")
        );
        assert!(TwinLock::parse(&text.replace(COMMIT, "0123")).is_err());
        assert!(TwinLock::parse(&text.replace("sha256", "commit")).is_err());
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
        for bad in [
            "https://me:secret@example.org/griffin.zip",
            "http://example.org/griffin.zip",
            "../griffin.zip",
            "https://example.org/my griffin.zip",
        ] {
            assert!(zip_request(bad).is_err(), "{bad}");
        }
        assert!(git_request("https://a/b", None, None, None).is_err());
        assert!(git_request("https://a/b", Some("--all".into()), None, None).is_err());
    }

    #[test]
    fn generated_data_stays_out_of_a_downloaded_twin() {
        let cache = Path::new("/cache/lunco");
        let root = source_folder(cache, COMMIT).join("twins/engine");
        let data = generated_data_folder(&root).unwrap();
        assert_eq!(
            data,
            cache.join("twins/data").join(COMMIT).join("twins/engine")
        );
        assert_eq!(root_of_generated_data(&data), Some(root.clone()));
        assert_eq!(
            downloaded_source(&root),
            Some((source_folder(cache, COMMIT), COMMIT))
        );
        assert_eq!(generated_data_folder(Path::new("/home/me/griffin")), None);
    }
}
