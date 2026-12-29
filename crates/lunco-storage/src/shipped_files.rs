//! Files a web page brings along, held in memory for synchronous reads.
//!
//! A browser has no file system to list. The page fetches its text files once,
//! before the application starts, and [`install_shipped_files`] makes them
//! answer the path helpers of this crate as an installed program's files do.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[cfg(target_arch = "wasm32")]
use crate::StorageError;
use crate::{StorageEntryKind, StorageResult, opfs_file_identity};

/// A read-only file tree keyed by canonical path.
#[derive(Debug, Default)]
pub(crate) struct ShippedFiles(BTreeMap<PathBuf, Vec<u8>>);

impl ShippedFiles {
    pub(crate) fn new(files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>) -> StorageResult<Self> {
        files
            .into_iter()
            .map(|(path, bytes)| Ok((opfs_file_identity(&path)?, bytes)))
            .collect::<StorageResult<_>>()
            .map(Self)
    }

    pub(crate) fn read(&self, path: &Path) -> Option<&[u8]> {
        self.0
            .get(&opfs_file_identity(path).ok()?)
            .map(Vec::as_slice)
    }

    pub(crate) fn kind(&self, path: &Path) -> Option<StorageEntryKind> {
        let path = opfs_file_identity(path).ok()?;
        if self.0.contains_key(&path) {
            return Some(StorageEntryKind::File);
        }
        self.below(&path)
            .next()
            .map(|_| StorageEntryKind::Directory)
    }

    /// The direct children of a directory, each once and sorted.
    pub(crate) fn list(&self, directory: &Path) -> Option<Vec<PathBuf>> {
        let directory = opfs_file_identity(directory).ok()?;
        let children: BTreeSet<PathBuf> = self
            .below(&directory)
            .filter_map(|relative| relative.components().next())
            .map(|child| directory.join(child))
            .collect();
        (!children.is_empty()).then(|| children.into_iter().collect())
    }

    fn below<'a>(&'a self, directory: &'a Path) -> impl Iterator<Item = &'a Path> {
        // Paths order by component, so a directory's files are one run.
        self.0
            .range::<Path, _>((
                std::ops::Bound::Excluded(directory),
                std::ops::Bound::Unbounded,
            ))
            .map_while(move |(path, _)| path.strip_prefix(directory).ok())
    }
}

#[cfg(target_arch = "wasm32")]
static SHIPPED: std::sync::OnceLock<ShippedFiles> = std::sync::OnceLock::new();

/// Make `files` readable through the path helpers of this crate for as long as
/// the page lives. They take no writes. A page installs them once.
#[cfg(target_arch = "wasm32")]
pub fn install_shipped_files(
    files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>,
) -> StorageResult<()> {
    SHIPPED
        .set(ShippedFiles::new(files)?)
        .map_err(|_| StorageError::AlreadyExists)
}

/// The bytes of a file the page [shipped](install_shipped_files).
#[cfg(target_arch = "wasm32")]
pub fn read_shipped_file(path: &Path) -> Option<&'static [u8]> {
    shipped_files()?.read(path)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn shipped_files() -> Option<&'static ShippedFiles> {
    SHIPPED.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shipped_tree_reads_and_lists_like_a_directory() {
        let files = ShippedFiles::new([
            (PathBuf::from("assets/a.toml"), b"a".to_vec()),
            (PathBuf::from("assets/a/one.rhai"), b"1".to_vec()),
            (PathBuf::from("assets/a/deep/two.rhai"), b"2".to_vec()),
            (PathBuf::from("other/three.rhai"), b"3".to_vec()),
        ])
        .unwrap();
        assert_eq!(files.read(Path::new("assets/a/one.rhai")), Some(&b"1"[..]));
        assert_eq!(files.read(Path::new("/assets/./a.toml")), Some(&b"a"[..]));
        assert_eq!(files.read(Path::new("assets/a")), None);
        assert_eq!(
            files.kind(Path::new("assets/a")),
            Some(StorageEntryKind::Directory)
        );
        assert_eq!(
            files.kind(Path::new("assets/a.toml")),
            Some(StorageEntryKind::File)
        );
        assert_eq!(files.kind(Path::new("assets/b")), None);
        assert_eq!(
            files.list(Path::new("assets")),
            Some(vec!["assets/a".into(), "assets/a.toml".into()])
        );
        assert_eq!(
            files.list(Path::new("assets/a")),
            Some(vec!["assets/a/deep".into(), "assets/a/one.rhai".into()])
        );
        assert_eq!(files.list(Path::new("assets/a.toml")), None);
        assert!(ShippedFiles::new([(PathBuf::from("../escape"), Vec::new())]).is_err());
    }
}
