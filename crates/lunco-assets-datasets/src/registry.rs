//! Shared dataset identity, state, and Bevy-facing lifecycle events.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use lunco_core::Command;

use crate::{AssetCatalog, AssetEntry, dataset_cache_root, entry_dest_path, process_output_path};
#[cfg(not(target_arch = "wasm32"))]
use crate::{installed_destination_present, processed_output_present};

/// What a declared dataset is currently doing.
#[derive(Debug, Clone, PartialEq)]
pub enum DatasetState {
    /// Declared, not on disk.
    Missing,
    /// Explicitly requested and waiting for a bounded worker slot.
    Queued,
    /// A user-requested download is running.
    Downloading {
        /// Human-readable file currently being transferred.
        source: String,
        /// Bytes received so far.
        bytes_done: u64,
        /// Expected bytes, or zero when unknown.
        bytes_total: u64,
        /// Measured transfer throughput, zero when no sample exists.
        bytes_per_second: u64,
        /// Discrete connection, retry, verification or publication phase.
        detail: Option<String>,
    },
    /// A manifest-declared local processing pipeline is running.
    Processing {
        /// Manifest-declared processing pipeline.
        kind: String,
    },
    /// Cancellation was requested and the worker is unwinding.
    Cancelling,
    /// The delivered artifact is complete.
    Installed,
    /// The owned operation completed after cancellation.
    Cancelled,
    /// The last operation failed.
    Failed(String),
}

impl DatasetState {
    /// Stable lifecycle phase shared by queries, policies, and diagnostics.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Queued => "queued",
            Self::Downloading { .. } => "downloading",
            Self::Processing { .. } => "processing",
            Self::Cancelling => "cancelling",
            Self::Installed => "installed",
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "failed",
        }
    }

    /// Whether the delivered artifact is available.
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed)
    }

    /// Whether nothing is working on the dataset, so only a new request can
    /// deliver it.
    pub fn needs_request(&self) -> bool {
        matches!(self, Self::Missing | Self::Cancelled | Self::Failed(_))
    }
}

/// Scope that owns a dataset declaration and its cache.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DatasetScope {
    /// An engine manifest using the shared cache.
    Engine,
    /// A Twin manifest and its absolute root.
    Twin {
        /// Stable source identity used for dataset IDs across mount lifetimes.
        source_identity: String,
        /// Live `twin://` authority. Offline verification has no runtime address.
        authority: Option<String>,
        /// Human-readable manifest or folder label.
        display_name: String,
        /// Absolute Twin root.
        root: PathBuf,
    },
}

impl DatasetScope {
    /// Resolve a composed or runtime asset URI to its exact dataset scope and
    /// relative path. Stable Twin references bind to the current mount.
    pub fn for_asset_uri(
        uri: &str,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<Option<(Self, PathBuf)>, String> {
        let (scope, relative) = if let Some(relative) = lunco_assets_core::parse_lunco_uri(uri) {
            (Self::Engine, relative)
        } else if let Some((address, relative)) = lunco_assets_core::parse_twin_uri(uri) {
            let roots = roots.ok_or("Twin asset registry is unavailable")?;
            let authority = roots
                .authority_for_address(address)
                .map_err(|error| error.to_string())?
                .ok_or("Referenced Twin source is not mounted")?;
            let root = roots
                .root_for(&authority)
                .map_err(|error| error.to_string())?
                .ok_or("Referenced Twin source is not mounted")?;
            let source_identity = roots
                .logical_identity_for_authority(&authority)
                .map_err(|error| error.to_string())?;
            let display_name = roots
                .display_name_for_authority(&authority)
                .map_err(|error| error.to_string())?;
            (
                Self::Twin {
                    source_identity,
                    authority: Some(authority),
                    display_name,
                    root,
                },
                relative,
            )
        } else {
            return Ok(None);
        };
        let relative = lunco_assets_path::relative_path(relative)
            .ok_or_else(|| format!("Unsafe asset URI: {uri}"))?;
        Ok(Some((scope, relative)))
    }

    /// Asset reader URI for a relative path in this resolved scope.
    pub fn mounted_uri(&self, relative: &Path) -> Option<String> {
        match self {
            Self::Engine => Some(lunco_assets_path::uri(
                lunco_assets_core::LUNCO_SCHEME,
                &lunco_assets_path::slashed(relative),
            )),
            Self::Twin { authority, .. } => authority
                .as_ref()
                .map(|authority| lunco_assets_core::twin_uri(authority, relative)),
        }
    }

    /// Whether this exact scope still owns its runtime asset address.
    pub(crate) fn is_live(
        &self,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<bool, String> {
        match self {
            Self::Engine => Ok(true),
            Self::Twin {
                authority, root, ..
            } => match (authority, roots) {
                (Some(authority), Some(roots)) => roots
                    .root_for(authority)
                    .map(|current| current.as_ref() == Some(root))
                    .map_err(|error| error.to_string()),
                _ => Ok(false),
            },
        }
    }

    /// Transport aliases of the same admitted canonical root share one store.
    pub fn same_storage(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Engine, Self::Engine) => true,
            (Self::Twin { root: left, .. }, Self::Twin { root: right, .. }) => left == right,
            _ => false,
        }
    }
    /// Stable command/query identity, distinct from the mount and display names.
    pub fn id(&self) -> String {
        match self {
            Self::Engine => "engine".to_owned(),
            Self::Twin {
                source_identity, ..
            } => format!("twin:{source_identity}"),
        }
    }

    /// Local cache base for this scope before a declaration selects shared storage.
    pub fn local_cache_root(&self) -> PathBuf {
        match self {
            Self::Engine => lunco_assets_core::cache_dir(),
            Self::Twin { root, .. } => lunco_assets_core::twin_cache_dir(root),
        }
    }

    /// Cache that owns the downloaded and derived artifacts.
    pub fn cache_root(&self, shared: bool) -> PathBuf {
        dataset_cache_root(&self.local_cache_root(), shared)
    }

    /// Human-readable grouping label.
    pub fn label(&self) -> &str {
        match self {
            Self::Engine => "engine",
            Self::Twin { display_name, .. } => display_name,
        }
    }
}

/// Verified availability of one declared source, captured on an I/O worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatasetInputState {
    /// The source has not been installed.
    Missing,
    /// The source satisfies its declared integrity contract.
    Ready,
    /// A present source or its address fails validation.
    Invalid(String),
}

impl DatasetInputState {
    /// Stable availability token for language-neutral consumers.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Ready => "ready",
            Self::Invalid(_) => "invalid",
        }
    }
    /// The owner's validation failure, when present.
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Invalid(detail) => Some(detail),
            _ => None,
        }
    }
}

/// Source identity and availability, independent of processing lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetInput {
    /// Stable input name within the declaration.
    pub id: String,
    /// Human-readable source name.
    pub name: String,
    /// Authored download URL.
    pub url: String,
    /// Stable storage-owner token selected by this input's manifest entry.
    pub storage_owner: &'static str,
    /// Path relative to `storage_owner` selected by this manifest entry.
    pub relative_path: String,
    /// Last verified source availability.
    pub state: DatasetInputState,
}

/// One declared dataset, its artifact identity, and its live state.
#[derive(Debug, Clone)]
pub struct DatasetEntry {
    /// Globally unique dataset id.
    pub id: String,
    /// Manifest key.
    pub key: String,
    /// Manifest group.
    pub group: String,
    /// Declaration scope.
    pub scope: DatasetScope,
    /// Human-readable name.
    pub name: String,
    /// Whether onboarding should recommend it.
    pub recommended: bool,
    /// Download destination.
    pub path: PathBuf,
    /// Scope-relative delivered artifact path.
    pub artifact_rel: String,
    /// Exact physical artifact path selected by the manifest's storage owner.
    pub artifact_path: PathBuf,
    /// Live lifecycle state.
    pub state: DatasetState,
    /// A verified delivered artifact remains available independently of an active rebuild.
    available: bool,
    /// Source facts captured at admission and preparation boundaries.
    pub inputs: Vec<DatasetInput>,
    /// Full declaration, including domain metadata.
    pub spec: AssetEntry,
    sources: Vec<(PathBuf, lunco_storage::FilePathIdentity)>,
    output: Option<(PathBuf, lunco_storage::FilePathIdentity)>,
}

fn artifact_present(spec: &AssetEntry, path: &Path, source_path: Option<&Path>) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (spec, path, source_path);
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        match &spec.process {
            Some(process) => processed_output_present(path, process, source_path),
            None => installed_destination_present(spec, path),
        }
    }
}

fn cache_storage_owner(scope: &DatasetScope, shared: bool) -> &'static str {
    if matches!(scope, DatasetScope::Twin { .. }) && !shared {
        "twin-cache"
    } else {
        "shared-cache"
    }
}

fn source_state(spec: &AssetEntry, root: &Path) -> DatasetInputState {
    #[cfg(not(target_arch = "wasm32"))]
    match crate::source_cache_path(spec, root) {
        Ok(_) => DatasetInputState::Ready,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DatasetInputState::Missing,
        Err(error) => DatasetInputState::Invalid(error.to_string()),
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (spec, root);
        DatasetInputState::Missing
    }
}

// Scan-local cache: identical source identities are verified once, even when
// several recipes consume the same large raster. Never survives the scan.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ScanSourceIdentity {
    destination: PathBuf,
    url: String,
    version: Option<String>,
    sha256: Option<String>,
    extract: Option<String>,
}
impl ScanSourceIdentity {
    fn new(spec: &AssetEntry, root: &Path) -> Result<Self, String> {
        Ok(Self {
            destination: entry_dest_path(spec, Some(root)).map_err(|error| error.to_string())?,
            url: spec.url.clone(),
            version: spec.version.clone(),
            sha256: spec
                .sha256
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(str::to_ascii_lowercase),
            extract: spec.extract.clone(),
        })
    }
}

impl DatasetEntry {
    /// Whether an installed download has outlived its `refresh_hours`.
    pub fn is_stale(&self) -> bool {
        self.spec.is_stale(&self.path)
    }

    /// Whether an authoritative verified artifact is available to consumers.
    pub fn available(&self) -> bool {
        self.available
    }

    /// The prepared files of an available dataset that lie outside the folder of
    /// its Twin: the address of each inside the Twin and the file on this
    /// computer. Plain downloads are left out, because whoever needs one can get
    /// it from its publisher.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepared_files(&self) -> Vec<(PathBuf, PathBuf)> {
        let Some(process) = self.spec.process.as_ref().filter(|_| self.available) else {
            return Vec::new();
        };
        if let DatasetScope::Twin { root, .. } = &self.scope
            && process.output_root == "twin"
            && self.artifact_path.starts_with(root)
        {
            return Vec::new();
        }
        let relative = PathBuf::from(&self.artifact_rel);
        match &process.pipeline {
            Some(pipeline) => pipeline
                .artifacts
                .iter()
                .map(|artifact| {
                    (
                        relative.join(&artifact.path),
                        self.artifact_path.join(&artifact.path),
                    )
                })
                .collect(),
            None if self.artifact_path.is_file() => vec![(relative, self.artifact_path.clone())],
            None => Vec::new(),
        }
    }

    /// Resolve an exact source ID from the admitted declaration.
    pub fn source_spec(&self, id: &str) -> Option<&AssetEntry> {
        if id == "source" {
            Some(&self.spec)
        } else {
            self.spec
                .process
                .as_ref()?
                .pipeline
                .as_ref()?
                .sources
                .get(id)
        }
    }

    /// Whether the dataset may start without a user request: every input that is not
    /// on this computer has a checksum and comes over `https`.
    pub fn may_start_unasked(&self) -> bool {
        if self.spec.process.is_some() && self.inputs_ready() {
            return true;
        }
        self.spec.is_pinned()
            && self
                .inputs
                .iter()
                .filter(|input| input.state != DatasetInputState::Ready)
                .all(|input| {
                    self.source_spec(&input.id)
                        .is_some_and(AssetEntry::is_pinned)
                })
    }

    /// Physical cache destination of this input, selected by the manifest owner.
    pub fn source_destination(&self, id: &str) -> Option<PathBuf> {
        entry_dest_path(self.source_spec(id)?, Some(&self.scope.local_cache_root())).ok()
    }

    /// Whether every declared download has passed integrity verification.
    pub fn inputs_ready(&self) -> bool {
        !self.inputs.is_empty()
            && self
                .inputs
                .iter()
                .all(|input| input.state == DatasetInputState::Ready)
    }

    /// Stable storage-owner token for the delivered artifact.
    pub fn artifact_storage_owner(&self) -> Result<&'static str, String> {
        let Some(process) = &self.spec.process else {
            return Ok(cache_storage_owner(&self.scope, self.spec.shared));
        };
        match process.output_root.as_str() {
            "assets" => Ok("engine-assets"),
            "twin" => Ok("twin"),
            "cache" => Ok(cache_storage_owner(&self.scope, self.spec.shared)),
            other => Err(format!(
                "dataset '{}' has invalid artifact owner '{other}'",
                self.key
            )),
        }
    }

    /// Inspect all declared downloads on the owning I/O worker.
    pub fn inspect_inputs(&self) -> Result<Vec<DatasetInput>, String> {
        self.inspect_inputs_with(|spec, root| Ok(source_state(spec, root)))
    }

    fn inspect_inputs_with(
        &self,
        mut verify: impl FnMut(&AssetEntry, &Path) -> Result<DatasetInputState, String>,
    ) -> Result<Vec<DatasetInput>, String> {
        let mut declarations = vec![("source", &self.spec)];
        if let Some(pipeline) = self.spec.process.as_ref().and_then(|p| p.pipeline.as_ref()) {
            declarations.extend(
                pipeline
                    .sources
                    .iter()
                    .map(|(id, spec)| (id.as_str(), spec)),
            );
        }
        declarations
            .into_iter()
            .map(|(id, spec)| {
                let relative_path = crate::manifest::entry_relative_path(spec)
                    .map_err(|error| error.to_string())?;
                let state = verify(spec, &self.scope.local_cache_root())?;
                Ok(DatasetInput {
                    id: id.to_owned(),
                    name: spec.name.clone(),
                    url: spec.url.clone(),
                    storage_owner: cache_storage_owner(&self.scope, spec.shared),
                    relative_path: lunco_assets_path::slashed(relative_path),
                    state,
                })
            })
            .collect()
    }

    /// Explain why the manifest-selected artifact cannot be consumed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn delivery_error(&self) -> String {
        let artifact = if self.spec.process.is_some() {
            "Prepared artifact"
        } else {
            "Downloaded asset"
        };
        let action = if self.spec.process.is_some() {
            "prepare"
        } else {
            "download"
        };
        match std::fs::symlink_metadata(&self.artifact_path) {
            Ok(_) => format!(
                "{artifact} '{}' is incomplete, invalid, or out of date. Check the declared artifacts and input integrity, then {action} again.",
                self.artifact_path.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => format!(
                "{artifact} '{}' is missing. {action} this dataset before loading it.",
                self.artifact_path.display()
            ),
            Err(error) => format!(
                "Could not inspect {artifact} '{}': {error}",
                self.artifact_path.display()
            ),
        }
    }

    /// The settings that differ when the artifact is there but was prepared
    /// from another declaration than the manifest has now. The list is empty
    /// when the artifact does not record them.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn changed_settings(&self) -> Option<Vec<crate::pipeline::SettingChange>> {
        let process = self.spec.process.as_ref()?;
        let artifact = self.resolve_artifact_path().ok()??;
        crate::manifest::changed_settings(&artifact, process)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn resolve_artifact_path(&self) -> Result<Option<PathBuf>, String> {
        let relative = lunco_assets_path::relative_path(&self.artifact_rel)
            .ok_or_else(|| format!("unsafe artifact path `{}`", self.artifact_rel))?;
        let roots = match &self.scope {
            DatasetScope::Engine => lunco_assets_core::engine_asset_read_roots(
                &lunco_assets_core::assets_dir_abs().map_err(|error| error.to_string())?,
            ),
            DatasetScope::Twin { root, .. } => {
                match self.spec.process.as_ref().map(|p| p.output_root.as_str()) {
                    Some("twin") => vec![root.clone()],
                    Some("cache") | None => vec![self.scope.cache_root(self.spec.shared)],
                    Some(other) => {
                        return Err(format!(
                            "dataset '{}' has invalid Twin artifact owner '{other}'",
                            self.key
                        ));
                    }
                }
            }
        };
        lunco_assets_core::resolve_native_asset(&roots, &relative, None)
            .map(|resolved| resolved.map(|(_, path)| path))
            .map_err(|error| error.to_string())
    }

    /// Validate the first artifact selected by the runtime reader, including
    /// its receipt and current inputs. Run on a scan/preparation worker.
    pub fn installed_artifact(&self) -> Result<Option<PathBuf>, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(path) = self.resolve_artifact_path()? else {
                return Ok(None);
            };
            let process = self.spec.process.as_ref();
            let owner = match &self.scope {
                DatasetScope::Twin { root, .. } => Some(root.as_path()),
                DatasetScope::Engine => None,
            };
            if let Some(process) = process {
                if process.pipeline.is_some() {
                    if !artifact_present(&self.spec, &path, None)
                        || !crate::pipeline::prepared_inputs_match(&path, &self.spec, owner)
                    {
                        return Ok(None);
                    }
                } else {
                    let pinned =
                        crate::prepared_source_matches(&path, process, self.spec.sha256.as_deref());
                    let source = if pinned {
                        None
                    } else {
                        match crate::source_cache_path(&self.spec, &self.scope.local_cache_root()) {
                            Ok(source) => Some(source),
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                                ) =>
                            {
                                return Ok(None);
                            }
                            Err(error) => return Err(error.to_string()),
                        }
                    };
                    if !artifact_present(&self.spec, &path, source.as_deref()) {
                        return Ok(None);
                    }
                }
            } else if !artifact_present(&self.spec, &path, None) {
                return Ok(None);
            }
            Ok(Some(path))
        }
        #[cfg(target_arch = "wasm32")]
        Ok(None)
    }

    /// Resolve the consumer-facing asset URI using the stable source identity.
    /// Offline verification has no live Twin scope and cannot produce an address.
    pub fn artifact_uri(&self) -> Option<String> {
        match &self.scope {
            DatasetScope::Engine => Some(lunco_assets_path::uri(
                lunco_assets_core::LUNCO_SCHEME,
                &self.artifact_rel,
            )),
            DatasetScope::Twin {
                source_identity,
                authority,
                ..
            } => authority.as_ref().map(|_| {
                lunco_assets_path::uri(
                    lunco_assets_core::TWIN_SCHEME,
                    &format!("{source_identity}/{}", self.artifact_rel),
                )
            }),
        }
    }

    /// Address to use with the live asset reader for this declaration.
    /// Public artifact URIs identify the source across mount lifetimes.
    pub fn mounted_artifact_uri(
        &self,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<String, String> {
        if !self.scope.is_live(roots)? {
            return Err(format!("Dataset '{}' has no live asset mount", self.name));
        }
        self.scope
            .mounted_uri(Path::new(&self.artifact_rel))
            .ok_or_else(|| format!("Dataset '{}' has no live asset mount", self.name))
    }
}

fn artifact_rel_of(
    entry: &AssetEntry,
    scope: &DatasetScope,
    destination: &Path,
) -> Result<String, std::io::Error> {
    if let Some(process) = &entry.process {
        let twin_root = match scope {
            DatasetScope::Twin { root, .. } => Some(root.as_path()),
            DatasetScope::Engine => None,
        };
        let cache_root = scope.cache_root(entry.shared);
        let absolute = process_output_path(process, Some(&cache_root), twin_root)?;
        if process.output_root == "assets" {
            if matches!(scope, DatasetScope::Twin { .. }) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "process output_root=\"assets\" is engine-owned and cannot deliver a Twin artifact",
                ));
            }
            return Ok(process.output.clone());
        }
        if process.output_root == "twin" && !matches!(scope, DatasetScope::Twin { .. }) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "process output_root=\"twin\" requires a Twin-scoped dataset",
            ));
        }
        if process.output_root == "twin" {
            return Ok(process.output.clone());
        }
        return absolute
            .strip_prefix(&cache_root)
            .map(lunco_assets_path::slashed)
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "processed cache output {} is outside its owning cache {}",
                        absolute.display(),
                        cache_root.display()
                    ),
                )
            });
    }
    destination
        .strip_prefix(scope.cache_root(entry.shared))
        .map(lunco_assets_path::slashed)
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "download output {} is outside its owning cache for scope {}",
                    destination.display(),
                    scope.label()
                ),
            )
        })
}

/// User-visible telemetry name for dataset declaration/provision failures.
pub const DATASET_FAILED: &str = "DATASET_FAILED";

/// Create the canonical dataset failure telemetry event.
pub fn dataset_failed(detail: impl Into<String>) -> lunco_telemetry_core::TelemetryEvent {
    lunco_telemetry_core::TelemetryEvent {
        name: DATASET_FAILED.into(),
        source: 0,
        severity: lunco_telemetry_core::Severity::Error,
        data: lunco_telemetry_core::TelemetryValue::String(detail.into()),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

/// Report a discrete provisioning phase through the shared diagnostic stream.
/// Byte samples remain registry facts; they do not create one log row per chunk.
pub fn dataset_state_changed(
    id: &str,
    name: &str,
    state: &DatasetState,
) -> lunco_telemetry_core::TelemetryEvent {
    let detail = match state {
        DatasetState::Failed(error) => return dataset_failed(format!("{name} ({id}): {error}")),
        DatasetState::Processing { kind } => format!("{name}: preparing {kind}"),
        DatasetState::Downloading { source, detail, .. } => format!(
            "{name}: {}",
            detail
                .clone()
                .unwrap_or_else(|| format!("downloading {source}"))
        ),
        DatasetState::Queued => format!("{name}: queued for preparation"),
        DatasetState::Installed => format!("{name}: data ready"),
        DatasetState::Cancelled => {
            format!("{name}: cancelled; resume in Settings > Data & libraries")
        }
        _ => format!("{name} ({id}): {}", state.kind()),
    };
    lunco_telemetry_core::TelemetryEvent {
        name: format!("DATASET_{}", state.kind().to_ascii_uppercase()),
        source: 0,
        severity: lunco_telemetry_core::Severity::Info,
        data: lunco_telemetry_core::TelemetryValue::String(detail),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

/// Group of the datasets a Twin script declares while it runs.
pub const RUNTIME_GROUP: &str = "runtime";

/// Registry of all declared engine and Twin datasets.
#[derive(Resource, Default, Clone)]
pub struct DatasetRegistry {
    entries: Vec<DatasetEntry>,
    scanned_scopes: Vec<DatasetScope>,
    twin_routes: HashMap<DatasetScope, Result<Vec<lunco_assets_core::TwinAssetRoute>, String>>,
    pending_failures: Vec<String>,
}

impl DatasetRegistry {
    /// Register an engine-scoped typed catalog.
    pub fn register(&mut self, catalog: AssetCatalog, group: &str) -> usize {
        self.register_scoped(catalog, group, DatasetScope::Engine)
    }

    /// Register a typed catalog under an explicit scope on the owning I/O worker.
    pub fn register_scoped(
        &mut self,
        catalog: AssetCatalog,
        group: &str,
        scope: DatasetScope,
    ) -> usize {
        if let Err(error) = catalog.validate() {
            if matches!(&scope, DatasetScope::Twin { .. }) {
                self.twin_routes.insert(scope, Err(error.to_string()));
            }
            self.record_failure(format!("{group}: invalid catalog: {error}"));
            return 0;
        }
        if matches!(&scope, DatasetScope::Twin { .. }) {
            let routes = Self::catalog_asset_routes(&catalog, &scope);
            self.twin_routes.insert(scope.clone(), routes);
        }
        self.register_catalog_scoped(catalog, group, scope)
    }

    fn register_catalog_scoped(
        &mut self,
        manifest: AssetCatalog,
        group: &str,
        scope: DatasetScope,
    ) -> usize {
        let mut added = 0;
        let mut inspected: HashMap<ScanSourceIdentity, DatasetInputState> = HashMap::new();
        for (key, spec) in manifest.assets {
            if spec.package_only {
                continue;
            }
            let id = dataset_id(&scope, group, &key);
            if self.entries.iter().any(|entry| entry.id == id) {
                self.record_failure(format!(
                    "duplicate dataset key '{key}' within scope '{}' — ignored",
                    scope.label()
                ));
                continue;
            }
            let local_cache_root = scope.local_cache_root();
            let owner_cache_root = scope.cache_root(spec.shared);
            let path = match entry_dest_path(&spec, Some(&local_cache_root)) {
                Ok(path) => path,
                Err(error) => {
                    self.record_failure(format!(
                        "dataset '{key}' in scope '{}' has an invalid destination: {error}",
                        scope.label()
                    ));
                    continue;
                }
            };
            let artifact_rel = match artifact_rel_of(&spec, &scope, &path) {
                Ok(relative) => relative,
                Err(error) => {
                    self.record_failure(format!(
                        "dataset '{key}' in scope '{}' has an invalid processed output: {error}",
                        scope.label()
                    ));
                    continue;
                }
            };
            let output_path = if let Some(process) = &spec.process {
                let twin_root = match &scope {
                    DatasetScope::Twin { root, .. } => Some(root.as_path()),
                    DatasetScope::Engine => None,
                };
                let output_path = match process_output_path(
                    process,
                    Some(&owner_cache_root),
                    twin_root,
                ) {
                    Ok(path) => path,
                    Err(error) => {
                        self.record_failure(format!(
                            "dataset '{key}' in scope '{}' has an invalid processed output: {error}",
                            scope.label()
                        ));
                        continue;
                    }
                };
                Some(output_path)
            } else {
                None
            };
            let identities = (|| -> Result<_, lunco_storage::StorageError> {
                let mut sources = vec![(
                    path.clone(),
                    lunco_storage::FilePathIdentity::prepare(&path)?,
                )];
                if let Some(pipeline) = spec
                    .process
                    .as_ref()
                    .and_then(|process| process.pipeline.as_ref())
                {
                    for source in pipeline.sources.values() {
                        let input = entry_dest_path(source, Some(&local_cache_root))
                            .map_err(lunco_storage::StorageError::Io)?;
                        sources.push((
                            input.clone(),
                            lunco_storage::FilePathIdentity::prepare(&input)?,
                        ));
                    }
                }
                let output = output_path
                    .map(|path| {
                        lunco_storage::FilePathIdentity::prepare(&path)
                            .map(|identity| (path, identity))
                    })
                    .transpose()?;
                Ok((sources, output))
            })();
            let (sources, output) = match identities {
                Ok(identities) => identities,
                Err(error) => {
                    self.record_failure(format!(
                        "dataset '{key}' destination identity failed: {error}"
                    ));
                    continue;
                }
            };
            let artifact_path = output
                .as_ref()
                .map(|(path, _)| path.clone())
                .unwrap_or_else(|| path.clone());
            if let Err(conflict) =
                self.process_output_conflict(&key, &spec, &sources, output.as_ref())
            {
                self.record_failure(conflict);
                continue;
            }
            let mut entry = DatasetEntry {
                id,
                key: key.clone(),
                group: group.to_owned(),
                scope: scope.clone(),
                name: spec.name.clone(),
                recommended: spec.recommended,
                path,
                artifact_rel,
                artifact_path,
                state: DatasetState::Missing,
                available: false,
                inputs: Vec::new(),
                spec,
                sources,
                output,
            };
            entry.inputs = match entry.inspect_inputs_with(|spec, root| {
                let identity = ScanSourceIdentity::new(spec, root)?;
                Ok(inspected
                    .entry(identity)
                    .or_insert_with(|| source_state(spec, root))
                    .clone())
            }) {
                Ok(inputs) => inputs,
                Err(error) => {
                    self.record_failure(format!(
                        "dataset '{key}' source destination is invalid: {error}"
                    ));
                    continue;
                }
            };
            entry.state = match entry.installed_artifact() {
                Ok(Some(_)) => {
                    entry.available = true;
                    DatasetState::Installed
                }
                Ok(None) => DatasetState::Missing,
                Err(error) => DatasetState::Failed(error),
            };
            self.entries.push(entry);
            added += 1;
        }
        added
    }

    /// Merge a registry prepared on a worker while preserving conflicts with
    /// declarations that were admitted on the main thread in the meantime.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn merge_prepared(&mut self, mut prepared: Self) -> usize {
        self.pending_failures.append(&mut prepared.pending_failures);
        self.twin_routes.extend(prepared.twin_routes.drain());
        for scope in prepared.scanned_scopes.drain(..) {
            if !self.is_scope_scanned(&scope) {
                self.scanned_scopes.push(scope);
            }
        }
        let mut added = 0;
        for entry in prepared.entries.drain(..) {
            if self.entries.iter().any(|current| current.id == entry.id) {
                self.record_failure(format!(
                    "duplicate dataset key '{}' within scope '{}' — ignored",
                    entry.key,
                    entry.scope.label()
                ));
                continue;
            }
            if let Err(conflict) = self.process_output_conflict(
                &entry.key,
                &entry.spec,
                &entry.sources,
                entry.output.as_ref(),
            ) {
                self.record_failure(conflict);
                continue;
            }
            self.entries.push(entry);
            added += 1;
        }
        added
    }

    fn process_output_conflict(
        &self,
        key: &str,
        spec: &AssetEntry,
        sources: &[(PathBuf, lunco_storage::FilePathIdentity)],
        output: Option<&(PathBuf, lunco_storage::FilePathIdentity)>,
    ) -> Result<(), String> {
        let overlaps = |a: &lunco_storage::FilePathIdentity,
                        b: &lunco_storage::FilePathIdentity| {
            a.overlaps(b).map_err(|e| {
                format!("dataset '{key}' output ownership could not be established: {e}")
            })
        };
        let source_specs = raw_source_specs(spec);
        let check_source = |left: &(PathBuf, lunco_storage::FilePathIdentity),
                            a: &AssetEntry,
                            right: &(PathBuf, lunco_storage::FilePathIdentity),
                            b: &AssetEntry|
         -> Result<(), String> {
            if overlaps(&left.1, &right.1)?
                && !(left.1.same_location(&right.1).map_err(|e| e.to_string())?
                    && same_raw_source(a, b))
            {
                return Err(format!(
                    "dataset '{key}' declares conflicting sources '{}' and '{}'",
                    left.0.display(),
                    right.0.display()
                ));
            }
            Ok(())
        };
        for (index, left) in sources.iter().enumerate() {
            for (other, right) in sources.iter().enumerate().skip(index + 1) {
                check_source(left, source_specs[index], right, source_specs[other])?;
            }
            for entry in &self.entries {
                for (right, other) in entry.sources.iter().zip(raw_source_specs(&entry.spec)) {
                    check_source(left, source_specs[index], right, other)?;
                }
            }
        }
        if let Some((path, identity)) = output {
            for (source, source_identity) in sources {
                if overlaps(identity, source_identity)? {
                    return Err(format!(
                        "dataset '{key}' process output {} overlaps its downloaded source {}",
                        path.display(),
                        source.display()
                    ));
                }
            }
        }
        for entry in &self.entries {
            if let Some((path, identity)) = output {
                for (source, source_identity) in &entry.sources {
                    if overlaps(identity, source_identity)? {
                        return Err(format!(
                            "dataset '{key}' process output {} overlaps dataset '{}' source {}",
                            path.display(),
                            entry.key,
                            source.display()
                        ));
                    }
                }
                if let Some((other, other_identity)) = &entry.output {
                    if overlaps(identity, other_identity)? {
                        return Err(format!(
                            "dataset '{key}' process output {} overlaps dataset '{}' process output {}",
                            path.display(),
                            entry.key,
                            other.display()
                        ));
                    }
                }
            }
            if let Some((path, identity)) = &entry.output {
                for (source, source_identity) in sources {
                    if overlaps(identity, source_identity)? {
                        return Err(format!(
                            "dataset '{key}' source {} overlaps dataset '{}' process output {}",
                            source.display(),
                            entry.key,
                            path.display()
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Admit a completed policy discovery result. An empty catalog is a
    /// completed scan; a failed scan retains the authoritative diagnostic.
    pub fn register_discovered_scope(
        &mut self,
        scope: DatasetScope,
        result: Result<Vec<(String, Result<AssetCatalog, String>)>, String>,
    ) -> usize {
        self.forget_scope(&scope);
        self.mark_scope_scanned(scope.clone());
        match result {
            Ok(catalogs) => {
                if matches!(&scope, DatasetScope::Twin { .. }) {
                    self.twin_routes.insert(scope.clone(), Ok(Vec::new()));
                }
                let mut added = 0;
                for (group, catalog) in catalogs {
                    match catalog {
                        Ok(catalog) => {
                            added += self.register_scoped(catalog, &group, scope.clone())
                        }
                        Err(error) => {
                            let error = format!("{group}: {error}");
                            if matches!(&scope, DatasetScope::Twin { .. }) {
                                self.twin_routes.insert(scope.clone(), Err(error.clone()));
                            }
                            self.record_failure(error);
                        }
                    }
                }
                added
            }
            Err(error) => {
                if matches!(&scope, DatasetScope::Twin { .. }) {
                    self.twin_routes.insert(scope, Err(error.clone()));
                }
                self.record_failure(error);
                0
            }
        }
    }

    /// Declare or replace one dataset of a discovered Twin scope while it runs,
    /// with the fields an `Assets.toml` entry has. It is registered in the
    /// `runtime` group, writes only to the Twin's own cache and lasts until the
    /// scope is retired. A key the Twin's manifests declare, or one whose
    /// operation is running, is refused. Returns the dataset id and the scope's
    /// asset routes, which the caller installs for the Twin's mount.
    pub fn declare_runtime(
        &mut self,
        scope: &DatasetScope,
        key: &str,
        spec: AssetEntry,
    ) -> Result<(String, Vec<lunco_assets_core::TwinAssetRoute>), String> {
        if !matches!(scope, DatasetScope::Twin { .. }) {
            return Err("only a Twin can declare a dataset at runtime".into());
        }
        if !self.is_scope_scanned(scope) {
            return Err(format!(
                "the datasets of '{}' are still being discovered",
                scope.label()
            ));
        }
        if let Some(Err(error)) = self.twin_routes.get(scope) {
            return Err(format!(
                "the datasets of '{}' failed to load: {error}",
                scope.label()
            ));
        }
        if spec.shared {
            return Err(format!(
                "dataset '{key}': a runtime dataset writes only to its Twin's cache, not the shared cache"
            ));
        }
        if spec.package_only {
            return Err(format!(
                "dataset '{key}': a runtime dataset cannot be package-only"
            ));
        }
        if spec
            .process
            .as_ref()
            .is_some_and(|process| process.output_root != "cache")
        {
            return Err(format!(
                "dataset '{key}': a runtime dataset writes its processed output to the cache (output_root = \"cache\")"
            ));
        }
        let id = dataset_id(scope, RUNTIME_GROUP, key);
        let previous = self.entries.iter().position(|entry| entry.id == id);
        if let Some(index) = previous {
            let current = &self.entries[index];
            if current.group != RUNTIME_GROUP {
                return Err(format!(
                    "dataset '{key}' is declared by the Twin's {} manifest",
                    current.group
                ));
            }
            if matches!(
                current.state,
                DatasetState::Queued
                    | DatasetState::Downloading { .. }
                    | DatasetState::Processing { .. }
                    | DatasetState::Cancelling
            ) {
                return Err(format!(
                    "dataset '{key}' is {}; cancel it before declaring it again",
                    current.state.kind()
                ));
            }
        }
        let catalog = AssetCatalog {
            assets: std::collections::BTreeMap::from([(key.to_owned(), spec)]),
        };
        catalog
            .validate()
            .map_err(|error| format!("dataset '{key}': {error}"))?;
        let mut prepared = Self::default();
        if prepared.register_catalog_scoped(catalog, RUNTIME_GROUP, scope.clone()) == 0 {
            return Err(prepared.pending_failures.join("; "));
        }
        let entry = prepared.entries.pop().expect("one entry was registered");
        let replaced = previous.map(|index| self.entries.remove(index));
        let restore = |registry: &mut Self, error: String| {
            registry.entries.retain(|entry| entry.id != id);
            if let Some(replaced) = replaced.clone() {
                registry.entries.push(replaced);
            }
            Err(error)
        };
        if let Err(conflict) = self.process_output_conflict(
            &entry.key,
            &entry.spec,
            &entry.sources,
            entry.output.as_ref(),
        ) {
            return restore(self, conflict);
        }
        self.entries.push(entry);
        let cached = self.twin_routes.remove(scope);
        let routes = match self.twin_asset_routes(scope) {
            Ok(routes) => routes,
            Err(error) => {
                if let Some(cached) = cached {
                    self.twin_routes.insert(scope.clone(), cached);
                }
                return restore(self, format!("dataset '{key}': {error}"));
            }
        };
        self.twin_routes.insert(scope.clone(), Ok(routes.clone()));
        Ok((id, routes))
    }

    /// Record a registry-owned failure for the runtime telemetry drain.
    pub fn record_failure(&mut self, detail: impl Into<String>) {
        self.pending_failures.push(detail.into());
    }

    /// Drain failures raised by registration or discovery.
    pub fn take_pending_failures(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_failures)
    }

    /// Remove all declarations for one scope.
    pub fn forget_scope(&mut self, scope: &DatasetScope) {
        self.entries.retain(|entry| &entry.scope != scope);
        self.scanned_scopes.retain(|known| known != scope);
        self.twin_routes.remove(scope);
    }

    /// Find all Twin scopes backed by one root, including empty scanned scopes.
    pub fn scopes_for_root(&self, root: &Path) -> Vec<DatasetScope> {
        let mut scopes = Vec::new();
        for scope in self
            .entries
            .iter()
            .map(|entry| &entry.scope)
            .chain(self.scanned_scopes.iter())
        {
            if matches!(scope, DatasetScope::Twin { root: scope_root, .. } if scope_root == root)
                && !scopes.contains(scope)
            {
                scopes.push(scope.clone());
            }
        }
        scopes
    }

    /// Every declared dataset, in registration order.
    pub fn entries(&self) -> &[DatasetEntry] {
        &self.entries
    }

    /// Scopes whose manifests completed discovery.
    pub fn scanned_scopes(&self) -> &[DatasetScope] {
        &self.scanned_scopes
    }

    /// Whether a scope completed discovery.
    pub fn is_scope_scanned(&self, scope: &DatasetScope) -> bool {
        self.scanned_scopes
            .iter()
            .any(|scanned| scanned.same_storage(scope))
    }

    /// Mark discovery complete even when a scope declares no downloads.
    pub fn mark_scope_scanned(&mut self, scope: DatasetScope) {
        if !self.is_scope_scanned(&scope) {
            self.scanned_scopes.push(scope);
        }
    }

    /// Resolve a consumed logical URI through the same scope/artifact matcher.
    /// This is a read-side operation over admitted mount metadata; it performs no I/O.
    pub fn declared_uri<'a>(
        &'a self,
        uri: &str,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<Option<&'a DatasetEntry>, String> {
        let Some((scope, relative)) = DatasetScope::for_asset_uri(uri, roots)? else {
            return Ok(None);
        };
        Ok(self.declared_artifact(&scope, &relative))
    }

    /// Find the declaration delivering a file or an explicit bundle member.
    pub fn declared_artifact(
        &self,
        scope: &DatasetScope,
        relative: &Path,
    ) -> Option<&DatasetEntry> {
        let relative = lunco_assets_path::slashed(relative)
            .trim_start_matches('/')
            .to_owned();
        self.entries.iter().find(|entry| {
            if !entry.scope.same_storage(scope) {
                return false;
            }
            if entry.artifact_rel == relative {
                return true;
            }
            let Some(member) = Path::new(&relative).strip_prefix(&entry.artifact_rel).ok() else {
                return false;
            };
            if let Some(pipeline) = entry
                .spec
                .process
                .as_ref()
                .and_then(|process| process.pipeline.as_ref())
            {
                return pipeline
                    .artifacts
                    .iter()
                    .any(|artifact| Path::new(&artifact.path) == member);
            }
            entry.spec.process.is_none() && crate::archive_extension(&entry.spec.url).is_some()
        })
    }

    /// Build the explicit Twin URI routes owned by this scope's asset manifest.
    /// Undeclared Twin addresses remain rooted in the authored Twin directory.
    pub fn twin_asset_routes(
        &self,
        scope: &DatasetScope,
    ) -> Result<Vec<lunco_assets_core::TwinAssetRoute>, String> {
        if !matches!(scope, DatasetScope::Twin { .. }) {
            return Ok(Vec::new());
        }
        if let Some(routes) = self.twin_routes.get(scope) {
            return routes.clone();
        }
        let mut routes = std::collections::BTreeMap::new();
        for entry in self
            .entries
            .iter()
            .filter(|entry| entry.scope.same_storage(scope))
        {
            Self::add_spec_asset_routes(
                &mut routes,
                &entry.key,
                &entry.spec,
                Path::new(&entry.artifact_rel),
            )?;
        }
        Ok(routes.into_values().collect())
    }

    /// Validate and lower typed catalog entries into exact logical asset routes.
    pub fn catalog_asset_routes(
        manifest: &AssetCatalog,
        scope: &DatasetScope,
    ) -> Result<Vec<lunco_assets_core::TwinAssetRoute>, String> {
        let DatasetScope::Twin { .. } = scope else {
            return Ok(Vec::new());
        };
        let local_cache_root = scope.local_cache_root();
        let mut routes = std::collections::BTreeMap::new();
        for (key, spec) in &manifest.assets {
            if spec.package_only {
                continue;
            }
            let destination = entry_dest_path(spec, Some(&local_cache_root))
                .map_err(|error| format!("dataset '{key}' has an invalid destination: {error}"))?;
            let artifact_rel = artifact_rel_of(spec, scope, &destination)
                .map_err(|error| format!("dataset '{key}' has an invalid output: {error}"))?;
            Self::add_spec_asset_routes(&mut routes, key, spec, Path::new(&artifact_rel))?;
        }
        Ok(routes.into_values().collect())
    }

    fn add_spec_asset_routes(
        routes: &mut std::collections::BTreeMap<PathBuf, lunco_assets_core::TwinAssetRoute>,
        key: &str,
        spec: &AssetEntry,
        artifact_rel: &Path,
    ) -> Result<(), String> {
        let source_path = crate::manifest::entry_relative_path(spec)
            .map_err(|error| format!("dataset '{key}' has an invalid source path: {error}"))?;
        Self::insert_asset_route(
            routes,
            source_path.clone(),
            if spec.shared {
                lunco_assets_core::TwinAssetStorage::SharedCache
            } else {
                lunco_assets_core::TwinAssetStorage::TwinCache
            },
            source_path,
        )?;
        if let Some(pipeline) = spec
            .process
            .as_ref()
            .and_then(|process| process.pipeline.as_ref())
        {
            for source in pipeline.sources.values() {
                let path = crate::manifest::entry_relative_path(source).map_err(|error| {
                    format!("dataset '{key}' has an invalid pipeline source: {error}")
                })?;
                Self::insert_asset_route(
                    routes,
                    path.clone(),
                    if source.shared {
                        lunco_assets_core::TwinAssetStorage::SharedCache
                    } else {
                        lunco_assets_core::TwinAssetStorage::TwinCache
                    },
                    path,
                )?;
            }
        }
        if let Some(process) = &spec.process {
            let (storage, storage_path) = match process.output_root.as_str() {
                "twin" => (
                    lunco_assets_core::TwinAssetStorage::Twin,
                    PathBuf::from(&process.output),
                ),
                "cache" if spec.shared => (
                    lunco_assets_core::TwinAssetStorage::SharedCache,
                    PathBuf::from(&process.output),
                ),
                "cache" => (
                    lunco_assets_core::TwinAssetStorage::TwinCache,
                    PathBuf::from(&process.output),
                ),
                "assets" => {
                    return Err(format!(
                        "Twin dataset '{key}' cannot route an engine-owned asset output"
                    ));
                }
                other => {
                    return Err(format!(
                        "Twin dataset '{key}' has unsupported output owner '{other}'"
                    ));
                }
            };
            Self::insert_asset_route(routes, artifact_rel.to_path_buf(), storage, storage_path)?;
        }
        Ok(())
    }

    fn insert_asset_route(
        routes: &mut std::collections::BTreeMap<PathBuf, lunco_assets_core::TwinAssetRoute>,
        logical_path: PathBuf,
        storage: lunco_assets_core::TwinAssetStorage,
        storage_path: PathBuf,
    ) -> Result<(), String> {
        let route = lunco_assets_core::TwinAssetRoute::new(&logical_path, storage, &storage_path)
            .map_err(|error| error.to_string())?;
        if let Some(existing) = routes.get(&logical_path) {
            if existing != &route {
                return Err(format!(
                    "Twin asset path '{}' has conflicting manifest storage owners",
                    logical_path.display()
                ));
            }
            return Ok(());
        }
        routes.insert(logical_path, route);
        Ok(())
    }

    /// Look up one dataset's state.
    pub fn state(&self, id: &str) -> Option<&DatasetState> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| &entry.state)
    }

    /// Find an installed dataset by id.
    pub fn installed(&self, id: &str) -> Option<&DatasetEntry> {
        self.entries
            .iter()
            .find(|entry| entry.id == id && entry.available())
    }

    /// Iterate over entries that may be requested.
    pub fn missing(&self) -> impl Iterator<Item = &DatasetEntry> {
        self.entries.iter().filter(|entry| {
            matches!(
                entry.state,
                DatasetState::Missing | DatasetState::Failed(_) | DatasetState::Cancelled
            )
        })
    }

    /// Look up one complete entry for a provisioning worker.
    pub fn entry(&self, id: &str) -> Option<&DatasetEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Mark an explicit request as in flight.
    pub fn request(&mut self, id: &str) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        let stale = entry.is_stale();
        if (entry.available() && !stale)
            || (matches!(entry.state, DatasetState::Installed) && !stale)
            || matches!(
                entry.state,
                DatasetState::Queued
                    | DatasetState::Downloading { .. }
                    | DatasetState::Processing { .. }
                    | DatasetState::Cancelling
            )
        {
            return false;
        }
        entry.state = DatasetState::Downloading {
            source: entry.name.clone(),
            bytes_done: 0,
            bytes_total: 0,
            bytes_per_second: 0,
            detail: None,
        };
        true
    }

    /// Mark a manifest-declared processing pipeline as in flight without
    /// downloading its source again. Installed datasets may be processed again;
    /// the processor's bake key decides whether any work is needed.
    pub fn process(&mut self, id: &str) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        let Some(process) = &entry.spec.process else {
            return false;
        };
        if matches!(
            entry.state,
            DatasetState::Queued
                | DatasetState::Downloading { .. }
                | DatasetState::Processing { .. }
                | DatasetState::Cancelling
        ) {
            return false;
        }
        entry.state = DatasetState::Processing {
            kind: process.kind.clone(),
        };
        true
    }

    /// Mark an explicit cancellation request as unwinding.
    pub fn cancel(&mut self, id: &str) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        if !matches!(
            entry.state,
            DatasetState::Queued
                | DatasetState::Downloading { .. }
                | DatasetState::Processing { .. }
        ) {
            return false;
        }
        entry.state = DatasetState::Cancelling;
        true
    }

    /// Apply a worker state if the entry is still part of this lifecycle.
    pub fn set_state(&mut self, id: &str, state: DatasetState) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        if entry.state == state {
            return false;
        }
        // Once cancellation is accepted, an already queued progress sample
        // cannot make the operation look active again. Only its terminal
        // worker result may complete this transition.
        if entry.state == DatasetState::Cancelling
            && matches!(
                state,
                DatasetState::Queued
                    | DatasetState::Downloading { .. }
                    | DatasetState::Processing { .. }
            )
        {
            return false;
        }
        if state.is_installed() {
            entry.available = true;
        }
        entry.state = state;
        true
    }

    /// Publish independently verified availability from the owning worker.
    pub fn set_available(&mut self, id: &str, available: bool) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.available = available;
        }
    }

    /// Commit input facts prepared by the current scope's I/O worker.
    pub fn set_inputs(&mut self, id: &str, inputs: Vec<DatasetInput>) {
        let Some(source) = self.entry(id) else {
            return;
        };
        // Publish one verified source fact to other declarations of the same
        // representation, not just the recipe that performed the transfer.
        let ready: Vec<_> = inputs
            .iter()
            .filter(|input| input.state == DatasetInputState::Ready)
            .filter_map(|input| {
                Some((
                    source.source_destination(&input.id)?,
                    source.source_spec(&input.id)?.clone(),
                ))
            })
            .collect();
        for entry in &mut self.entries {
            if entry.id == id {
                entry.inputs = inputs.clone();
                continue;
            }
            let matched: Vec<_> = entry
                .inputs
                .iter()
                .filter_map(|input| {
                    let path = entry.source_destination(&input.id)?;
                    let spec = entry.source_spec(&input.id)?;
                    ready
                        .iter()
                        .any(|(destination, other)| {
                            *destination == path && same_raw_source(spec, other)
                        })
                        .then(|| input.id.clone())
                })
                .collect();
            for input in &mut entry.inputs {
                if matched.contains(&input.id) {
                    input.state = DatasetInputState::Ready;
                }
            }
        }
    }
}

fn raw_source_specs(spec: &AssetEntry) -> Vec<&AssetEntry> {
    let mut sources = vec![spec];
    if let Some(pipeline) = spec.process.as_ref().and_then(|p| p.pipeline.as_ref()) {
        sources.extend(pipeline.sources.values());
    }
    sources
}

/// Whether two source declarations identify the same downloaded representation.
pub fn same_raw_source(a: &AssetEntry, b: &AssetEntry) -> bool {
    let pinned = |entry: &AssetEntry| {
        entry
            .sha256
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase)
    };
    a.url == b.url && pinned(a) == pinned(b) && a.version == b.version && a.extract == b.extract
}

/// Build the stable registry id for a scoped manifest entry.
pub fn dataset_id(scope: &DatasetScope, group: &str, key: &str) -> String {
    match scope {
        DatasetScope::Engine => format!("engine/{group}/{key}"),
        DatasetScope::Twin {
            source_identity, ..
        } => format!("twin/{source_identity}/{key}"),
    }
}

/// User intent to start one dataset operation.
#[Command(simulation)]
pub struct RequestDataset {
    /// Globally unique dataset id.
    pub id: String,
}

/// Process one declared dataset's available source without requesting a download.
///
/// The manifest supplies both the source identity and processing configuration;
/// this command only selects the declared dataset. The native processor checks
/// the content bake key and skips work when the output is already current.
#[Command(simulation)]
pub struct ProcessDataset {
    /// Globally unique dataset id.
    pub id: String,
    /// Rerun all steps even when the published bake key matches. Defaults to false.
    #[serde(default)]
    #[reflect(default)]
    pub force: bool,
}

/// User intent to cancel one dataset operation.
#[Command(simulation)]
pub struct CancelDataset {
    /// Globally unique dataset id.
    pub id: String,
}

/// A dataset scope completed discovery.
#[derive(Event, Clone, Debug)]
pub struct DatasetScopeReady {
    /// Discovered scope.
    pub scope: DatasetScope,
}

/// A Twin scope was removed after its workers were retired.
#[derive(Event, Clone, Debug)]
pub struct DatasetScopeRemoved {
    /// Removed scope.
    pub scope: DatasetScope,
}

/// A delivered dataset artifact became ready.
#[derive(Event, Clone, Debug)]
pub struct DatasetInstalled {
    /// Globally unique dataset id.
    pub id: String,
    /// Owning scope.
    pub scope: DatasetScope,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn only_idle_missing_or_failed_states_are_requestable() {
        assert!(DatasetState::Missing.needs_request());
        assert!(DatasetState::Cancelled.needs_request());
        assert!(DatasetState::Failed("fixture failure".to_owned()).needs_request());
        assert!(!DatasetState::Installed.needs_request());
        assert!(!DatasetState::Queued.needs_request());
        assert!(
            !DatasetState::Downloading {
                source: "Fixture".to_owned(),
                bytes_done: 1,
                bytes_total: 2,
                bytes_per_second: 0,
                detail: None,
            }
            .needs_request()
        );
        assert!(
            !DatasetState::Processing {
                kind: "fixture".to_owned(),
            }
            .needs_request()
        );
        assert!(!DatasetState::Cancelling.needs_request());
    }

    const MANIFEST: &str = r#"
[demo_vectors]
name = "Demo vectors"
url = "https://example.invalid/vectors.csv"
dest = "data/demo.csv"
"#;

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn bundled_engine_artifact_is_admitted_without_a_warm_cache() {
        const CHILD: &str = "LUNCO_BUNDLED_ENGINE_ARTIFACT_CHILD";
        const BUNDLE: &str = r#"
[fixture]
name = "Extracted package asset"
url = "https://example.invalid/fixture.tar.gz"
extract = "asset.bin"
dest = "data/asset.bin"
sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
bundle = ["desktop"]
"#;
        if std::env::var_os(CHILD).is_some() {
            let asset_root = lunco_assets_core::assets_dir_abs().unwrap();
            let packaged = asset_root.join("data/asset.bin");
            let cached = lunco_assets_core::cache_dir().join("data/asset.bin");
            let spec = toml::from_str::<AssetCatalog>(BUNDLE)
                .unwrap()
                .assets
                .remove("fixture")
                .unwrap();
            let write_artifact = |path: &Path| {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"fixture artifact").unwrap();
                std::fs::write(
                    crate::extracted_file_integrity_marker(&spec, path).unwrap(),
                    spec.sha256.as_ref().unwrap(),
                )
                .unwrap();
            };
            write_artifact(&packaged);
            let inspect = || {
                let mut registry = DatasetRegistry::default();
                assert_eq!(
                    registry.register(toml::from_str(BUNDLE).unwrap(), "bundle"),
                    1
                );
                let entry = &registry.entries()[0];
                (entry.state.clone(), entry.installed_artifact().unwrap())
            };
            assert!(!cached.exists());
            let resolved = lunco_assets_core::engine_asset_local_path("data/asset.bin").unwrap();
            assert_eq!(inspect(), (DatasetState::Installed, resolved));

            // A valid shared copy must not mask an invalid packaged artifact.
            write_artifact(&cached);
            std::fs::remove_file(crate::extracted_file_integrity_marker(&spec, &packaged).unwrap())
                .unwrap();
            assert_eq!(inspect(), (DatasetState::Missing, None));

            // Only absence of the packaged payload admits the shared copy.
            std::fs::remove_file(&packaged).unwrap();
            let resolved = lunco_assets_core::engine_asset_local_path("data/asset.bin").unwrap();
            assert_eq!(inspect(), (DatasetState::Installed, resolved));
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let assets = root.path().join("assets");
        let cache = root.path().join("cache");
        std::fs::create_dir(&assets).unwrap();
        std::fs::create_dir(&cache).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::bundled_engine_artifact_is_admitted_without_a_warm_cache",
            ])
            .env(CHILD, "1")
            .env(lunco_assets_core::ASSET_ROOT_ENV, assets)
            .env("LUNCOSIM_CACHE", cache)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn authored_twin_source_resolves_to_current_mount_without_reviving_retired_leases() {
        let root = tempfile::tempdir().expect("temporary Twin root");
        let roots = lunco_assets_core::TwinRoots::default();
        let first = roots
            .register_authority("stable-source", root.path())
            .expect("first mount");
        let resolve = |address: &str| {
            DatasetScope::for_asset_uri(
                &lunco_assets_core::twin_uri(address, "terrain/asset.png"),
                Some(&roots),
            )
            .map(|scope| scope.and_then(|(scope, relative)| scope.mounted_uri(&relative)))
        };
        assert_eq!(
            resolve("stable-source"),
            Ok(Some(lunco_assets_core::twin_uri(
                &first,
                "terrain/asset.png"
            )))
        );
        assert_eq!(resolve(&first), resolve("stable-source"));

        roots
            .unregister_authority(&first)
            .expect("retire first mount");
        assert!(resolve("stable-source").is_err());
        assert!(resolve(&first).is_err());

        let second = roots
            .register_authority("stable-source", root.path())
            .expect("remount");
        assert_ne!(first, second);
        assert_eq!(
            resolve("stable-source"),
            Ok(Some(lunco_assets_core::twin_uri(
                &second,
                "terrain/asset.png"
            )))
        );
        assert!(resolve(&first).is_err());
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn default_dataset_uses_only_its_declared_cache_artifact() {
        let root = tempfile::tempdir().unwrap();
        let authored = root.path().join("data/demo.csv");
        let cached = lunco_assets_core::twin_cache_dir(root.path()).join("data/demo.csv");
        std::fs::create_dir_all(authored.parent().unwrap()).unwrap();
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&authored, b"stale Twin copy").unwrap();
        std::fs::write(&cached, b"valid cached artifact").unwrap();
        let roots = lunco_assets_core::TwinRoots::default();
        let authority = roots
            .register_authority("fixture", root.path())
            .expect("mount Twin");
        let scope = DatasetScope::Twin {
            source_identity: "fixture".into(),
            authority: Some(authority.clone()),
            display_name: "fixture".into(),
            root: root.path().to_path_buf(),
        };
        let mut registry = DatasetRegistry::default();
        assert_eq!(
            registry.register_scoped(toml::from_str(MANIFEST).unwrap(), "fixture", scope.clone()),
            1
        );
        assert_eq!(
            registry.entries()[0].state,
            DatasetState::Installed,
            "an unselected Twin-local file cannot hide the declared cache artifact"
        );
        assert_eq!(
            registry.entries()[0].installed_artifact().unwrap(),
            Some(std::fs::canonicalize(&cached).unwrap())
        );
        let routes =
            DatasetRegistry::catalog_asset_routes(&toml::from_str(MANIFEST).unwrap(), &scope)
                .unwrap();
        assert_eq!(routes, registry.twin_asset_routes(&scope).unwrap());
        roots
            .replace_asset_routes(&authority, routes)
            .expect("install manifest asset routes");
        assert_eq!(
            roots.resolve_file(&authority, Path::new("data/demo.csv")),
            Ok(Some(std::fs::canonicalize(cached).unwrap())),
            "runtime Twin reads use the same exact cache owner as dataset validation"
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn explicit_twin_output_route_uses_the_authored_path() {
        const MANIFEST: &str = r#"
[prepared]
name = "Prepared file"
url = "https://example.invalid/source.csv"
dest = "sources/source.csv"

[prepared.process]
kind = "map"
output = "terrain/prepared.png"
output_root = "twin"
"#;
        let root = tempfile::tempdir().unwrap();
        let cache = lunco_assets_core::twin_cache_dir(root.path());
        let source = cache.join("sources/source.csv");
        let output = root.path().join("terrain/prepared.png");
        let cache_copy = cache.join("terrain/prepared.png");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::create_dir_all(cache_copy.parent().unwrap()).unwrap();
        std::fs::write(&source, b"source bytes").unwrap();
        std::fs::write(&output, b"Twin-shared artifact").unwrap();
        std::fs::write(&cache_copy, b"different cache artifact").unwrap();
        let process = toml::from_str::<AssetCatalog>(MANIFEST).unwrap().assets["prepared"]
            .process
            .clone()
            .unwrap();
        crate::write_leaf_receipt(
            &output,
            &process,
            &crate::bake_identity(&source, &process).unwrap(),
        )
        .unwrap();

        let roots = lunco_assets_core::TwinRoots::default();
        let authority = roots
            .register_authority("fixture", root.path())
            .expect("mount Twin");
        let scope = DatasetScope::Twin {
            source_identity: "fixture".into(),
            authority: Some(authority.clone()),
            display_name: "fixture".into(),
            root: root.path().to_path_buf(),
        };
        let mut registry = DatasetRegistry::default();
        assert_eq!(
            registry.register_scoped(toml::from_str(MANIFEST).unwrap(), "fixture", scope.clone()),
            1
        );
        assert_eq!(registry.entries()[0].state, DatasetState::Installed);
        assert_eq!(registry.entries()[0].artifact_path, output);
        let routes =
            DatasetRegistry::catalog_asset_routes(&toml::from_str(MANIFEST).unwrap(), &scope)
                .unwrap();
        assert_eq!(routes, registry.twin_asset_routes(&scope).unwrap());
        roots
            .replace_asset_routes(&authority, routes)
            .expect("install manifest asset routes");
        assert_eq!(
            roots.resolve_file(&authority, Path::new("terrain/prepared.png")),
            Ok(Some(std::fs::canonicalize(output).unwrap())),
            "output_root = twin explicitly selects the Twin-owned artifact"
        );
    }

    #[test]
    fn registration_is_local_and_scoped() {
        let mut registry = DatasetRegistry::default();
        assert_eq!(
            registry.register(toml::from_str(MANIFEST).unwrap(), "demo"),
            1
        );
        let entry = &registry.entries()[0];
        assert_eq!(entry.id, "engine/demo/demo_vectors");
        assert_eq!(entry.state, DatasetState::Missing);
        assert_eq!(entry.scope.id(), "engine");
        assert_eq!(
            DatasetScope::Twin {
                source_identity: "stable-fixture".into(),
                authority: Some("opaque-authority".into()),
                display_name: "Named fixture".into(),
                root: PathBuf::from("/fixture"),
            }
            .id(),
            "twin:stable-fixture"
        );
        assert_eq!(
            entry.artifact_uri().as_deref(),
            Some("lunco://data/demo.csv")
        );

        let offline_scope = DatasetScope::Twin {
            source_identity: "stable-fixture".into(),
            authority: None,
            display_name: "Named fixture".into(),
            root: PathBuf::from("/fixture"),
        };
        let mut offline_registry = DatasetRegistry::default();
        assert_eq!(
            offline_registry.register_scoped(
                toml::from_str(MANIFEST).unwrap(),
                "Named fixture",
                offline_scope
            ),
            1
        );
        let offline_entry = &offline_registry.entries()[0];
        assert_eq!(offline_entry.id, "twin/stable-fixture/demo_vectors");
        assert_eq!(offline_entry.scope.id(), "twin:stable-fixture");
        assert_eq!(offline_entry.scope.label(), "Named fixture");
        assert_eq!(offline_entry.artifact_uri(), None);
        assert_eq!(
            dataset_id(
                &DatasetScope::Twin {
                    source_identity: "stable-fixture".into(),
                    authority: Some("fresh-authority".into()),
                    display_name: "Renamed presentation label".into(),
                    root: PathBuf::from("/fixture"),
                },
                "ignored-group",
                "demo_vectors"
            ),
            offline_entry.id
        );
    }

    #[test]
    fn duplicate_ids_and_catalog_discovery_failures_are_visible() {
        let mut registry = DatasetRegistry::default();
        assert_eq!(
            registry.register(toml::from_str(MANIFEST).unwrap(), "demo"),
            1
        );
        assert_eq!(
            registry.register(toml::from_str(MANIFEST).unwrap(), "demo"),
            0
        );
        assert_eq!(registry.entries().len(), 1);
        assert_eq!(registry.take_pending_failures().len(), 1);

        // One malformed engine document is reported for its group alone.
        let mut registry = DatasetRegistry::default();
        let added = registry.register_discovered_scope(
            DatasetScope::Engine,
            Ok(vec![
                ("broken".into(), Err("invalid TOML".into())),
                ("demo".into(), Ok(toml::from_str(MANIFEST).unwrap())),
            ]),
        );
        assert_eq!(added, 1);
        assert_eq!(registry.entries().len(), 1);
        assert_eq!(
            registry.take_pending_failures(),
            vec!["broken: invalid TOML".to_owned()]
        );
        assert!(registry.is_scope_scanned(&DatasetScope::Engine));
    }

    #[test]
    fn lifecycle_requests_only_change_state() {
        let mut registry = DatasetRegistry::default();
        registry.register(toml::from_str(MANIFEST).unwrap(), "demo");
        let id = registry.entries()[0].id.clone();
        assert!(registry.request(&id));
        assert!(matches!(
            registry.state(&id),
            Some(DatasetState::Downloading { .. })
        ));
        assert!(registry.cancel(&id));
        assert_eq!(registry.state(&id), Some(&DatasetState::Cancelling));
        assert!(!registry.set_state(
            &id,
            DatasetState::Downloading {
                source: "Fixture".to_owned(),
                bytes_done: 1,
                bytes_total: 2,
                bytes_per_second: 0,
                detail: None,
            }
        ));
        assert!(!registry.set_state(&id, DatasetState::Processing { kind: "dem".into() }));
        assert_eq!(registry.state(&id), Some(&DatasetState::Cancelling));
        assert!(registry.set_state(&id, DatasetState::Cancelled));
        assert!(registry.request(&id));
    }

    #[test]
    fn delivered_paths_are_scope_relative() {
        let mut registry = DatasetRegistry::default();
        let scope = DatasetScope::Twin {
            source_identity: "school".into(),
            authority: Some("opaque-authority".into()),
            display_name: "School".into(),
            root: PathBuf::from("/twins/school"),
        };
        assert_eq!(
            registry.register_scoped(toml::from_str(MANIFEST).unwrap(), "school", scope.clone()),
            1
        );
        assert!(
            registry
                .declared_artifact(&scope, Path::new("data/demo.csv"))
                .is_some()
        );
    }

    #[test]
    fn overlapping_process_outputs_are_rejected_during_registration() {
        let manifest = r#"
[base_dem]
name = "Base elevation"
url = "https://example.invalid/dem.tif"

[base_dem.process]
kind = "dem"
output_root = "cache"
output = "terrain/site"

[detail_albedo]
name = "Material albedo"
url = "https://example.invalid/albedo.tif"

[detail_albedo.process]
kind = "albedo"
output_root = "cache"
output = "terrain/site/materials/textures/albedo.png"
"#;
        let scope = DatasetScope::Twin {
            source_identity: "school".into(),
            authority: Some("opaque-authority".into()),
            display_name: "School".into(),
            root: PathBuf::from("/twins/school"),
        };
        let mut registry = DatasetRegistry::default();

        assert_eq!(
            registry.register_scoped(toml::from_str(manifest).unwrap(), "school", scope),
            1
        );
        assert_eq!(registry.entries().len(), 1);
        assert_eq!(registry.entries()[0].key, "base_dem");
        let failures = registry.take_pending_failures();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("detail_albedo"));
        assert!(failures[0].contains("overlaps dataset 'base_dem' process output"));
    }
}

/// A mounted storage owner retired or transferred to another live authority.
/// The worker owner must cross its commit barrier before removing declarations.
#[derive(Event, Clone, Debug)]
pub struct RetireDatasetScope {
    /// Exact retiring authority and canonical root.
    pub scope: DatasetScope,
}

/// A runtime owner actually needs a logical asset; this is independent of catalog recommendations.
#[derive(Event, Clone, Debug)]
pub struct AssetRequired {
    /// Exact admitted scene lease. Retired scene completions cannot add requirements.
    pub scene: Entity,
    /// Canonical URI used by the real loader.
    pub uri: String,
}

/// Assets consumed dynamically during this admitted scene. Cleared by scene teardown.
#[derive(Resource, Default)]
pub struct RuntimeAssetRequirements {
    /// Exact scene lease.
    pub scene: Option<Entity>,
    /// Actual runtime use, rather than a separately authored importance list.
    pub uris: std::collections::BTreeSet<String>,
}
impl lunco_core::SceneResource for RuntimeAssetRequirements {}

/// Declare a concrete runtime asset dependency without initiating a network request.
/// Missing declared data holds simulation and opens the shared preparation window.
#[Command(simulation)]
pub struct RequireAsset {
    /// Logical asset URI consumed by the caller, normally twin:// or lunco://.
    pub uri: String,
}
