//! Cross-target source-library storage and bundle contracts.
//!
//! A source library can be materialised on the host filesystem or kept as an
//! in-memory tree on wasm. Consumers use the same read and membership methods
//! for both backends; library-specific loaders own fetching, parsing, and
//! presentation.
//!
//! This module deliberately does not identify a particular Modelica library.
//! It owns only the reusable source-store and bundle-envelope mechanisms. The
//! Modelica integration supplies the library identity and decides when to load
//! it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Where a source library is materialised on the current target.
///
/// Construct one and install it during application setup. Readers use the
/// methods on this type instead of branching on the target or backend.
#[derive(Clone, Debug)]
pub enum LibrarySource {
    /// The library is materialised on the local filesystem at this root.
    Filesystem(Arc<FilesystemLibrary>),
    /// The library has been fetched and decompressed into memory.
    InMemory(Arc<InMemoryLibrary>),
}

/// Immutable native source inventory. Construction belongs to preparation,
/// before publishing a store to consumers; membership never performs I/O.
#[derive(Debug)]
pub struct FilesystemLibrary {
    root: PathBuf,
    files: std::collections::BTreeSet<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    reader: lunco_assets_core::NativeAssetReader,
}

impl FilesystemLibrary {
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
}

/// Decompressed source-library tree held entirely in memory.
#[derive(Debug)]
pub struct InMemoryLibrary {
    /// Files keyed by library-relative path.
    pub files: HashMap<PathBuf, Vec<u8>>,
}

impl InMemoryLibrary {
    /// Number of files in the tree.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Total size of the decompressed files.
    pub fn total_bytes(&self) -> u64 {
        self.files.values().map(|v| v.len() as u64).sum()
    }
}

/// Process-wide source roots and the configured library root, when present.
///
/// This is installed once during boot. The source list may contain multiple
/// libraries and may mix filesystem and in-memory backends. The Modelica
/// loader owns the admission policy; this store only provides read-side
/// access to the installed roots.
#[derive(Clone)]
struct InstalledLibrarySources {
    sources: Vec<LibrarySource>,
    primary_filesystem_root: Option<PathBuf>,
}

/// The installed store. A computer without the downloadable library starts with
/// the engine's own sources; the library is added once when it is installed.
/// Sources already published keep their index and their identity.
struct LibraryStore {
    without_library: OnceLock<InstalledLibrarySources>,
    with_library: OnceLock<InstalledLibrarySources>,
}

impl LibraryStore {
    const fn new() -> Self {
        Self {
            without_library: OnceLock::new(),
            with_library: OnceLock::new(),
        }
    }

    fn get(&self) -> Option<&InstalledLibrarySources> {
        self.with_library
            .get()
            .or_else(|| self.without_library.get())
    }
}

static GLOBAL_LIBRARY_SOURCES: LibraryStore = LibraryStore::new();

/// Install source roots and identify the configured library root, if present.
/// The primary root must be one of the installed filesystem sources. A store
/// installed without a library accepts one later, after its first sources.
pub fn install_global_library_sources(
    sources: Vec<LibrarySource>,
    primary_filesystem_root: Option<PathBuf>,
) -> std::io::Result<()> {
    install_sources(&GLOBAL_LIBRARY_SOURCES, sources, primary_filesystem_root)
}

fn install_sources(
    store: &LibraryStore,
    sources: Vec<LibrarySource>,
    primary_filesystem_root: Option<PathBuf>,
) -> std::io::Result<()> {
    let sources = admit_sources(sources)?;
    if primary_filesystem_root.as_ref().is_some_and(|primary| {
        !sources.iter().any(
            |source| matches!(source, LibrarySource::Filesystem(root) if root.root() == primary),
        )
    }) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "primary source-library root must be an installed filesystem source",
        ));
    }
    let candidate = InstalledLibrarySources {
        sources,
        primary_filesystem_root,
    };
    let slot = if candidate.primary_filesystem_root.is_some() {
        if let Some(earlier) = store.without_library.get()
            && !starts_with(&candidate.sources, &earlier.sources)
        {
            return Err(identity_change());
        }
        &store.with_library
    } else if store.with_library.get().is_some() {
        return Err(identity_change());
    } else {
        &store.without_library
    };
    let installed = slot.get_or_init(|| candidate.clone());
    if installed.primary_filesystem_root == candidate.primary_filesystem_root
        && installed.sources.len() == candidate.sources.len()
        && starts_with(&installed.sources, &candidate.sources)
    {
        Ok(())
    } else {
        Err(identity_change())
    }
}

fn identity_change() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "installed source-library identities are immutable; restart to select another store",
    )
}

/// Whether `sources` begins with exactly the stores of `prefix`.
fn starts_with(sources: &[LibrarySource], prefix: &[LibrarySource]) -> bool {
    sources.len() >= prefix.len()
        && sources
            .iter()
            .zip(prefix)
            .all(|(left, right)| match (left, right) {
                (LibrarySource::Filesystem(left), LibrarySource::Filesystem(right)) => {
                    left.root == right.root
                }
                (LibrarySource::InMemory(left), LibrarySource::InMemory(right)) => {
                    Arc::ptr_eq(left, right)
                }
                _ => false,
            })
}

fn admit_sources(sources: Vec<LibrarySource>) -> std::io::Result<Vec<LibrarySource>> {
    sources
        .into_iter()
        .map(|source| match source {
            LibrarySource::Filesystem(store) => Ok(LibrarySource::Filesystem(store)),
            LibrarySource::InMemory(tree) => {
                for path in tree.files.keys() {
                    if path.is_absolute() || path.to_str().is_none() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "in-memory library members require relative UTF-8 identities",
                        ));
                    }
                    validate_request(path)?;
                }
                Ok(LibrarySource::InMemory(tree))
            }
        })
        .collect()
}

/// Return the process-wide ordered source-library roots.
pub fn global_library_sources() -> &'static [LibrarySource] {
    GLOBAL_LIBRARY_SOURCES
        .get()
        .map(|installed| installed.sources.as_slice())
        .unwrap_or(&[])
}

/// Return whether at least one source-library root is installed.
pub fn has_library_source() -> bool {
    !global_library_sources().is_empty()
}

/// Return whether `path` belongs to a read-only Modelica source library.
#[cfg(not(target_arch = "wasm32"))]
pub fn owns_filesystem_path(path: &std::path::Path) -> bool {
    global_library_sources().iter().any(
        |source| matches!(source, LibrarySource::Filesystem(root) if path.starts_with(root.root())),
    )
}

/// wasm has no filesystem-backed Modelica sources.
#[cfg(target_arch = "wasm32")]
pub fn owns_filesystem_path(_path: &std::path::Path) -> bool {
    false
}

/// Read from the first owning source. Only absence advances to the next root;
/// invalid paths, containment failures and I/O errors terminate the request.
/// Absolute native paths are accepted only by their owning filesystem source.
pub fn library_read(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    read_sources(global_library_sources(), path)
}

fn read_sources(
    sources: &[LibrarySource],
    path: &std::path::Path,
) -> std::io::Result<Option<Vec<u8>>> {
    validate_request(path)?;
    for source in sources {
        if let Some(bytes) = source.read(path)? {
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

fn validate_request(path: &std::path::Path) -> std::io::Result<()> {
    if !path.is_absolute() && !lunco_assets_path::is_safe_relative_components(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unsafe library path `{}`", path.display()),
        ));
    }
    Ok(())
}

/// Open an owned file for streaming. Resolution uses the same containment and
/// ordered error contract as byte reads.
#[cfg(not(target_arch = "wasm32"))]
pub fn library_open(path: &std::path::Path) -> std::io::Result<Option<(PathBuf, std::fs::File)>> {
    validate_request(path)?;
    for source in global_library_sources() {
        if let LibrarySource::Filesystem(root) = source {
            if let Some(resolved) = owned_path(root.root(), path)? {
                let file = lunco_storage::FileStorage::open_regular_file(&resolved)
                    .map_err(std::io::Error::other)?;
                return Ok(Some((resolved, file)));
            }
        }
    }
    Ok(None)
}

#[cfg(not(target_arch = "wasm32"))]
fn owned_path(root: &std::path::Path, path: &std::path::Path) -> std::io::Result<Option<PathBuf>> {
    let relative = if path.is_absolute() {
        // Other absolute files retain their document-admission owner; the
        // application library must never read or reclassify them.
        let Ok(relative) = path.strip_prefix(root) else {
            return Ok(None);
        };
        relative
    } else {
        path
    };
    lunco_assets_core::existing_path_within_root(root, relative)
}

/// Return whether an installed source is in memory.
pub fn has_in_memory_library() -> bool {
    global_library_sources()
        .iter()
        .any(|source| matches!(source, LibrarySource::InMemory(_)))
}

/// Return the configured source-library filesystem root, if one is installed.
pub fn primary_filesystem_library_root() -> Option<&'static std::path::Path> {
    GLOBAL_LIBRARY_SOURCES
        .get()
        .and_then(|installed| installed.primary_filesystem_root.as_deref())
}

/// The library-relative identity, with `/` separators, of a file in the
/// configured library. A parsed library names its files this way, so it stays
/// valid when its folder moves.
pub fn library_file_uri(path: &std::path::Path) -> Option<String> {
    if has_in_memory_library() {
        return path.to_str().map(str::to_owned);
    }
    relative_uri(primary_filesystem_library_root()?, path)
}

/// `path` relative to `root`, with `/` separators on every platform.
pub fn relative_uri(root: &std::path::Path, path: &std::path::Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?.to_str()?;
    Some(lunco_assets_path::slashed(relative))
}

impl LibrarySource {
    /// Prepare a complete, language-neutral inventory. Run on a preparation
    /// worker when installing a store after the UI has started.
    pub fn filesystem(root: PathBuf) -> std::io::Result<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let root = lunco_assets_core::canonical_directory_root(&root)?;
            let (paths, diagnostics) = lunco_assets_core::inventory_files(&root);
            if !diagnostics.is_empty() {
                return Err(std::io::Error::other(diagnostics.join("\n")));
            }
            let files = paths
                .into_iter()
                .map(|path| {
                    path.strip_prefix(&root)
                        .map(std::path::Path::to_path_buf)
                        .map_err(std::io::Error::other)
                })
                .collect::<std::io::Result<_>>()?;
            Ok(Self::Filesystem(Arc::new(FilesystemLibrary {
                reader: lunco_assets_core::NativeAssetReader::new(vec![root.clone()]),
                root,
                files,
            })))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = root;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "filesystem source libraries require a native host",
            ))
        }
    }

    /// Resident library-relative file identities, independent of language.
    pub fn files(&self) -> Box<dyn Iterator<Item = &std::path::Path> + '_> {
        match self {
            Self::Filesystem(store) => Box::new(store.files.iter().map(PathBuf::as_path)),
            Self::InMemory(tree) => Box::new(tree.files.keys().map(PathBuf::as_path)),
        }
    }

    /// Read an owned file through the common asset containment boundary.
    pub fn read(&self, path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
        validate_request(path)?;
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Filesystem(root) => owned_path(root.root(), path)?
                .map(|resolved| lunco_assets_core::read_asset_file_bytes(&resolved))
                .transpose(),
            #[cfg(target_arch = "wasm32")]
            Self::Filesystem(_) => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "filesystem source libraries require a native host",
            )),
            Self::InMemory(inner) => Ok((!path.is_absolute())
                .then(|| inner.files.get(path).cloned())
                .flatten()),
        }
    }

    /// Base path used to construct candidate paths for this backend.
    pub fn base(&self) -> &std::path::Path {
        match self {
            Self::Filesystem(root) => root.root(),
            Self::InMemory(_) => std::path::Path::new(""),
        }
    }

    /// Return whether this source contains an already-joined candidate path.
    ///
    /// Filesystem membership uses one resident path set rather than a `stat`
    /// per candidate. Candidates use this source's admitted [`Self::base`],
    /// including its native namespace. In-memory membership is a map lookup.
    pub fn contains(&self, candidate: &std::path::Path) -> bool {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Filesystem(root) => candidate
                .strip_prefix(root.root())
                .is_ok_and(|relative| root.files.contains(relative)),
            #[cfg(target_arch = "wasm32")]
            Self::Filesystem(_) => false,
            Self::InMemory(inner) => inner.files.contains_key(candidate),
        }
    }
}

/// Load state for a source-library installation.
#[derive(Resource, Debug, Clone, Default)]
pub enum LibraryLoadState {
    /// No load has been requested.
    #[default]
    NotStarted,
    /// The source or compiled artifact is being loaded.
    Loading {
        /// Current loading phase.
        phase: LibraryLoadPhase,
        /// Completed work. The meaning is phase-specific.
        bytes_done: u64,
        /// Total work, or zero when unknown.
        bytes_total: u64,
    },
    /// The source library is resident and usable.
    Ready {
        /// Number of source files made available.
        file_count: usize,
        /// Compressed artifact size, when applicable.
        compressed_bytes: u64,
        /// Decompressed source size, when applicable.
        uncompressed_bytes: u64,
    },
    /// Installation failed and requires visible user action.
    Failed(String),
}

impl LibraryLoadState {
    /// Return whether the library is ready for use.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// Return whether loading has not reached a terminal state.
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::NotStarted | Self::Loading { .. })
    }
}

/// Phases used by a remote source-library loader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryLoadPhase {
    /// Fetching the bundle manifest.
    FetchingManifest,
    /// Fetching the source or parsed bundle.
    FetchingBundle,
    /// Loading a bundle from browser cache.
    LoadingCache,
    /// Decompressing a downloaded bundle.
    Decompressing,
    /// Parsing source or decoding a parsed artifact.
    Parsing,
}

impl LibraryLoadPhase {
    /// Human-readable status label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FetchingManifest => "fetching manifest",
            Self::FetchingBundle => "downloading library",
            Self::LoadingCache => "loading library from cache",
            Self::Decompressing => "decompressing",
            Self::Parsing => "parsing library",
        }
    }
}

/// Artifact codec/version tag shared by the Modelica library packager and
/// runtime. A mismatch is a packaging error, not a request to use an older
/// decoder.
pub const EXPECTED_RUMOCA_ARTIFACT_TAG: &str =
    "rumoca-0.10.4-cognipilot-488d6d5+luncosim-source-snapshot-v1";

/// Manifest for a source-library bundle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryManifest {
    /// Manifest schema version.
    pub schema_version: u32,
    /// Compressed source archive metadata.
    pub sources: LibraryBundleEntry,
    /// Optional pre-parsed source artifact metadata.
    pub parsed: LibraryBundleEntry,
    /// Tag identifying the parser/codec that produced `parsed`.
    pub rumoca_artifact_tag: String,
}

/// Metadata for one bundle member.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryBundleEntry {
    /// Bundle filename.
    pub filename: String,
    /// SHA-256 digest of the bundle.
    pub sha256: String,
    /// Uncompressed size.
    pub uncompressed_bytes: u64,
    /// Compressed size.
    pub compressed_bytes: u64,
    /// Number of files in the bundle.
    pub file_count: usize,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod resolution_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn asset_resolution_contract() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("library");
        std::fs::create_dir(&root).unwrap();
        let literal = Path::new("literal # %.bin");
        std::fs::write(root.join(literal), b"inside").unwrap();
        let outside = folder.path().join("outside.bin");
        std::fs::write(&outside, b"outside").unwrap();
        let native = LibrarySource::filesystem(root.clone()).unwrap();
        let root = native.base().to_path_buf();
        assert!(native.contains(&root.join(literal)));
        assert!(LibrarySource::filesystem(PathBuf::from("relative")).is_err());
        assert!(LibrarySource::filesystem(outside.clone()).is_err());
        let invalid = LibrarySource::InMemory(Arc::new(InMemoryLibrary {
            files: HashMap::from([(PathBuf::from("../escape"), vec![])]),
        }));
        assert!(admit_sources(vec![invalid]).is_err());
        #[cfg(any(unix, windows))]
        {
            #[cfg(unix)]
            use std::os::unix::ffi::OsStringExt;
            #[cfg(windows)]
            use std::os::windows::ffi::OsStringExt;
            #[cfg(unix)]
            let invalid_name = std::ffi::OsString::from_vec(b"invalid\xff.mo".to_vec());
            #[cfg(windows)]
            let invalid_name = std::ffi::OsString::from_wide(&[0xd800, 0x2e, 0x6d, 0x6f]);
            let invalid = LibrarySource::InMemory(Arc::new(InMemoryLibrary {
                files: HashMap::from([(PathBuf::from(invalid_name), vec![])]),
            }));
            let error = admit_sources(vec![invalid]).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("relative UTF-8 identities"));
        }
        let memory = LibrarySource::InMemory(Arc::new(InMemoryLibrary {
            files: HashMap::from([(literal.to_path_buf(), b"inside".to_vec())]),
        }));
        assert!(memory.contains(literal));
        // Source stores inventory arbitrary assets; language and directory
        // names do not change membership between native and memory backends.
        for relative in ["test/Probe.mo", "Resources/data.bin", "Images/icon.png"] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"resident").unwrap();
        }
        let catalog = LibrarySource::filesystem(root.clone()).unwrap();
        let parity = LibrarySource::InMemory(Arc::new(InMemoryLibrary {
            files: ["test/Probe.mo", "Resources/data.bin", "Images/icon.png"]
                .into_iter()
                .map(|path| (PathBuf::from(path), b"resident".to_vec()))
                .collect(),
        }));
        for path in parity.files() {
            assert!(catalog.contains(&root.join(path)));
            assert_eq!(catalog.read(path).unwrap(), parity.read(path).unwrap());
        }
        let slot = LibraryStore::new();
        install_sources(&slot, vec![native.clone()], Some(root.clone())).unwrap();
        install_sources(&slot, vec![native.clone()], Some(root.clone())).unwrap();
        assert_eq!(
            slot.get().unwrap().primary_filesystem_root.as_deref(),
            Some(root.as_path())
        );
        assert!(install_sources(&slot, vec![native.clone()], None).is_err());
        assert!(install_sources(&slot, vec![memory.clone()], None).is_err());
        assert!(
            install_sources(
                &LibraryStore::new(),
                vec![native.clone()],
                Some(outside.clone())
            )
            .is_err()
        );

        let additional_source = LibraryStore::new();
        install_sources(&additional_source, vec![native.clone()], None).unwrap();
        assert!(
            additional_source
                .get()
                .unwrap()
                .primary_filesystem_root
                .is_none()
        );
        // A library installed later joins after the sources already published.
        let library_root = folder.path().join("downloaded");
        std::fs::create_dir_all(library_root.join("Modelica")).unwrap();
        std::fs::write(library_root.join("Modelica/package.mo"), b"x").unwrap();
        let library = LibrarySource::filesystem(library_root).unwrap();
        let library_root = library.base().to_path_buf();
        let reordered = vec![library.clone(), native.clone()];
        assert!(
            install_sources(&additional_source, reordered, Some(library_root.clone())).is_err()
        );
        let extended = vec![native.clone(), library.clone()];
        install_sources(
            &additional_source,
            extended.clone(),
            Some(library_root.clone()),
        )
        .unwrap();
        install_sources(&additional_source, extended, Some(library_root.clone())).unwrap();
        let current = additional_source.get().unwrap();
        assert_eq!(current.sources.len(), 2);
        assert_eq!(
            current.primary_filesystem_root.as_deref(),
            Some(library_root.as_path())
        );
        assert!(install_sources(&additional_source, vec![native.clone()], None).is_err());
        assert_eq!(
            relative_uri(&library_root, &library_root.join("Modelica/package.mo")).as_deref(),
            Some("Modelica/package.mo")
        );
        for source in [&native, &memory] {
            assert_eq!(source.read(literal).unwrap(), Some(b"inside".to_vec()));
            assert!(source.read(Path::new("../outside.bin")).is_err());
            assert!(source.read(&outside).unwrap().is_none());
            assert!(source.read(Path::new("missing.bin")).unwrap().is_none());
        }
        assert_eq!(
            native.read(&root.join(literal)).unwrap(),
            Some(b"inside".to_vec())
        );
        std::fs::create_dir(root.join("directory")).unwrap();
        let later = LibrarySource::InMemory(Arc::new(InMemoryLibrary {
            files: HashMap::from([(PathBuf::from("directory"), b"wrong owner".to_vec())]),
        }));
        assert!(read_sources(&[native.clone(), later], Path::new("directory")).is_err());
        #[cfg(unix)]
        {
            let alias = folder.path().join("alias");
            std::os::unix::fs::symlink(&root, &alias).unwrap();
            let alias = LibrarySource::filesystem(alias).unwrap();
            assert_eq!(
                alias.read(&root.join(literal)).unwrap(),
                Some(b"inside".to_vec())
            );
            std::os::unix::fs::symlink(&outside, root.join("escape.bin")).unwrap();
            assert_eq!(
                native.read(Path::new("escape.bin")).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
    }
}

/// Asset-source identity for the installed source-library store. Language URIs
/// resolve to this identity; readers never expose the store's cache location.
pub use lunco_assets_path::LIBRARY_SCHEME;

struct LibraryReader;

impl bevy::asset::io::AssetReader for LibraryReader {
    async fn read<'a>(
        &'a self,
        path: &'a std::path::Path,
    ) -> Result<impl bevy::asset::io::Reader + 'a, bevy::asset::io::AssetReaderError> {
        use bevy::asset::io::{AssetReaderError, Reader, SliceReader};
        let (source, relative) = source_request(path)?;
        match source {
            #[cfg(not(target_arch = "wasm32"))]
            LibrarySource::Filesystem(library) => {
                Ok(Box::new(library.reader.read(relative).await?) as Box<dyn Reader + 'a>)
            }
            LibrarySource::InMemory(tree) => {
                let bytes = tree
                    .files
                    .get(relative)
                    .ok_or_else(|| AssetReaderError::NotFound(path.to_path_buf()))?;
                Ok(Box::new(SliceReader::new(bytes)) as Box<dyn Reader + 'a>)
            }
            #[cfg(target_arch = "wasm32")]
            LibrarySource::Filesystem(_) => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "filesystem source libraries require a native host",
            )
            .into()),
        }
    }

    async fn read_meta<'a>(
        &'a self,
        path: &'a std::path::Path,
    ) -> Result<impl bevy::asset::io::Reader + 'a, bevy::asset::io::AssetReaderError> {
        Err::<bevy::asset::io::VecReader, _>(bevy::asset::io::AssetReaderError::NotFound(
            path.to_path_buf(),
        ))
    }

    async fn read_directory<'a>(
        &'a self,
        _path: &'a std::path::Path,
    ) -> Result<Box<bevy::asset::io::PathStream>, bevy::asset::io::AssetReaderError> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "source-library enumeration uses its admitted catalog",
        )
        .into())
    }

    async fn is_directory<'a>(
        &'a self,
        path: &'a std::path::Path,
    ) -> Result<bool, bevy::asset::io::AssetReaderError> {
        let (source, relative) = source_request(path)?;
        match source {
            #[cfg(not(target_arch = "wasm32"))]
            LibrarySource::Filesystem(root) => {
                if let Some(path) = owned_path(root.root(), &relative)? {
                    return Ok(path.is_dir());
                }
            }
            LibrarySource::InMemory(tree) => {
                return Ok(tree
                    .files
                    .keys()
                    .any(|file| file != &relative && file.starts_with(&relative)));
            }
            #[cfg(target_arch = "wasm32")]
            LibrarySource::Filesystem(_) => {}
        }
        Ok(false)
    }
}

pub(crate) fn library_asset_source() -> bevy::asset::io::AssetSourceBuilder {
    bevy::asset::io::AssetSourceBuilder::new(|| Box::new(LibraryReader))
}

fn source_request(
    path: &std::path::Path,
) -> std::io::Result<(&'static LibrarySource, &std::path::Path)> {
    validate_request(path)?;
    let mut components = path.components();
    let index = components
        .next()
        .and_then(|part| part.as_os_str().to_str())
        .and_then(|index| index.parse::<usize>().ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid source-library authority",
            )
        })?;
    let source = global_library_sources().get(index).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unknown source-library authority",
        )
    })?;
    let relative = components.as_path();
    if relative.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "absolute source-library address",
        ));
    }
    validate_request(&relative)?;
    Ok((source, relative))
}

/// Address a resource beside an already selected source file. The authority
/// pins the exact installed source, so another library cannot supply its bytes.
pub fn library_resource_path(
    source_file: &std::path::Path,
    relative: &std::path::Path,
) -> std::io::Result<bevy::asset::AssetPath<'static>> {
    validate_request(relative)?;
    if relative.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "absolute library resource",
        ));
    }
    for (index, source) in global_library_sources().iter().enumerate() {
        if !source.contains(source_file) {
            continue;
        }
        let source_relative = match source {
            LibrarySource::Filesystem(root) => source_file
                .strip_prefix(root.root())
                .map_err(std::io::Error::other)?,
            LibrarySource::InMemory(_) => source_file,
        };
        let parent = source_relative
            .parent()
            .ok_or_else(|| std::io::Error::other("source file has no directory"))?;
        let resource = PathBuf::from(index.to_string()).join(parent).join(relative);
        return Ok(bevy::asset::AssetPath::from_path_buf(resource).with_source(LIBRARY_SCHEME));
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "selected source file has no installed library owner",
    ))
}

/// Native read-side mirror of the registered source-library reader.
pub fn library_resource_local_path(path: &std::path::Path) -> std::io::Result<Option<PathBuf>> {
    let (source, _relative) = source_request(path)?;
    match source {
        #[cfg(not(target_arch = "wasm32"))]
        LibrarySource::Filesystem(root) => owned_path(root.root(), &_relative),
        _ => Ok(None),
    }
}
