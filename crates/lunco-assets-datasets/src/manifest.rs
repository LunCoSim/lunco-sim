//! `Assets.toml` declarations and artifact path/integrity contracts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lunco_assets_core::cache_dir;
use serde::{Deserialize, Serialize};

/// A single asset entry from `Assets.toml`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssetEntry {
    /// Human-readable name.
    pub name: String,
    /// Semantic version used by archive installs.
    pub version: Option<String>,
    /// URL to download from.
    pub url: String,
    /// Destination relative to the owning cache, or an URL-keyed source pool
    /// when omitted.
    #[serde(default)]
    pub dest: Option<String>,
    /// Optional archive-internal path to extract into `dest`.
    #[serde(default)]
    pub extract: Option<String>,
    /// Put this download in the global cache instead of a Twin-local cache.
    #[serde(default)]
    pub shared: bool,
    /// Expected SHA-256 hex digest. An empty value means no pinned digest.
    pub sha256: Option<String>,
    /// Offer this dataset during onboarding when it is missing.
    #[serde(default)]
    pub recommended: bool,
    /// Download without being asked when the declaration is discovered and the
    /// artifact is missing, as a browser does for a web font. Honoured only for
    /// an `https` URL with a pinned `sha256` (see [`AssetEntry::fetches_itself`]).
    #[serde(default)]
    pub auto: bool,
    /// Download again once the installed copy is older than this many hours, for
    /// sources that change behind a stable URL. The first download still follows
    /// `auto` or the user's request; the old copy stays until the new one is in.
    /// Leave `sha256` empty: a pinned digest cannot change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_hours: Option<u64>,
    /// Binary names for which the delivered artifact belongs in the package.
    #[serde(default)]
    pub bundle: Vec<String>,
    /// Build-time package input, excluded from the runtime download catalog.
    #[serde(default)]
    pub package_only: bool,
    /// Read only this latitude/longitude box of a cloud-optimized GeoTIFF at
    /// `url`, through HTTP byte ranges, and store it as a GeoTIFF at `dest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<GeoWindow>,
    /// Build the artifact by merging other rasters onto one grid instead of
    /// downloading: `url` stays empty and no network is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composite: Option<CompositeSpec>,
    /// Optional native post-processing declaration.
    #[serde(default)]
    pub process: Option<ProcessConfig>,
    /// Domain-owned metadata carried without interpretation by this crate.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl AssetEntry {
    /// Whether a missing artifact may be downloaded without a user request.
    ///
    /// Opening a Twin must not fetch unverifiable files, so `auto` alone is not
    /// enough: the transport must be `https` and the bytes pinned.
    pub fn fetches_itself(&self) -> bool {
        self.auto && self.is_pinned()
    }

    /// Whether the downloaded bytes can be verified: fetched over `https` and
    /// pinned by a checksum.
    pub fn is_pinned(&self) -> bool {
        self.url.starts_with("https://")
            && self.sha256.as_deref().is_some_and(|hash| hash.len() == 64)
    }

    /// Whether the installed file is due to be downloaded again.
    pub fn is_stale(&self, installed: &Path) -> bool {
        let Some(hours) = self.refresh_hours else {
            return false;
        };
        installed
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age.as_secs() >= hours.saturating_mul(3600))
    }

    /// Whether this entry is bundled for `binary`.
    pub fn bundled_for(&self, binary: &str) -> bool {
        self.bundle.iter().any(|target| target == binary)
    }

    /// Deserialize one domain-owned metadata table, if present.
    pub fn domain<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> Option<Result<T, toml::de::Error>> {
        let raw = self.extra.get(key)?.clone();
        Some(raw.try_into())
    }
}

/// Platform-neutral processing configuration from an `Assets.toml` declaration.
/// Native hosts execute the selected pipeline; all targets parse and preserve
/// the same authored configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProcessConfig {
    /// Pipeline selector. Built-ins include `texture`, `gltf`, `dem`, `map`,
    /// `albedo`, `normalmap`, and `timeseries`; native hosts may register additional kinds.
    pub kind: String,
    /// Ordered artifact recipe when `kind = "pipeline"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<crate::pipeline::PipelineConfig>,
    /// Target dimensions for image-like pipelines.
    #[serde(default)]
    pub target_resolution: Option<[u32; 2]>,
    /// Output path relative to `output_root`.
    pub output: String,
    /// Output owner: `cache`, `assets`, or `twin`.
    #[serde(default = "default_output_root")]
    pub output_root: String,
    /// Center latitude for a geographic crop, in degrees.
    #[serde(default)]
    pub center_lat: Option<f64>,
    /// Center longitude for a geographic crop, in degrees.
    #[serde(default)]
    pub center_lon: Option<f64>,
    /// Side length of a geographic crop in metres.
    #[serde(default)]
    pub window_m: Option<f64>,
    /// Source metres per pixel for extent-based crops. A PDS3 label supplies
    /// an omitted scale, followed by the documented 2 m default. Standard
    /// spherical GeoTIFF crops use their embedded projection and registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_scale_m: Option<f64>,
    /// Source-height units converted to metres.
    #[serde(default = "default_dem_height_scale")]
    pub source_height_scale_m_per_unit: f64,
    /// Height offset applied after the source scale.
    #[serde(default)]
    pub source_height_offset_m: f64,
    /// Minimum source latitude for the geographic affine mapping.
    #[serde(default)]
    pub src_min_lat: Option<f64>,
    /// Maximum source latitude for the geographic affine mapping.
    #[serde(default)]
    pub src_max_lat: Option<f64>,
    /// Minimum source longitude for the geographic affine mapping.
    #[serde(default)]
    pub src_min_lon: Option<f64>,
    /// Maximum source longitude for the geographic affine mapping.
    #[serde(default)]
    pub src_max_lon: Option<f64>,
    /// Optional DEM site identity.
    #[serde(default)]
    pub site_id: Option<String>,
    /// Optional source lunar reference frame.
    #[serde(default)]
    pub frame: Option<String>,
    /// Linear material albedo used by the `albedo` pipeline when the source is
    /// a grayscale orthophoto rather than a calibrated reflectance raster.
    #[serde(default)]
    pub albedo_base_linear: Option<f64>,
    /// Maximum relative albedo variation retained from the source's local
    /// detail. The `albedo` pipeline removes the low-frequency illumination
    /// field before applying this contrast.
    #[serde(default)]
    pub albedo_detail_strength: Option<f64>,
    /// Positive radius of the illumination field removed from an orthophoto, in
    /// metres. Calibrated reflectance should use the `texture` pipeline instead.
    #[serde(default)]
    pub albedo_illumination_radius_m: Option<f64>,
    /// Processor-specific parameters preserved for registered processors.
    /// Keeping these values in the manifest makes the dispatch contract
    /// extensible without adding a shared field for each domain-specific baker.
    #[serde(flatten)]
    #[serde(default)]
    pub parameters: BTreeMap<String, toml::Value>,
}

fn default_output_root() -> String {
    "cache".to_owned()
}

/// Default source pixel scale used when a geographic process omits one and
/// the source container does not provide a scale.
pub fn default_dem_pixel_scale_m() -> f64 {
    2.0
}

fn default_dem_height_scale() -> f64 {
    1.0
}

/// A latitude/longitude box, in degrees, on the source raster's body.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GeoWindow {
    /// Southern edge, degrees north.
    pub min_lat: f64,
    /// Western edge, degrees east.
    pub min_lon: f64,
    /// Northern edge, degrees north.
    pub max_lat: f64,
    /// Eastern edge, degrees east.
    pub max_lon: f64,
}

/// A raster composite: an ordered source list merged onto a WGS84 geographic
/// grid. Each cell takes the first source with a valid value there, so tiles
/// of one acquisition listed together join and cells they leave unseen fall
/// through to the next acquisition. The order and the masks are the caller's
/// policy.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompositeSpec {
    /// Southern edge, degrees north.
    pub min_lat: f64,
    /// Western edge, degrees east.
    pub min_lon: f64,
    /// Northern edge, degrees north.
    pub max_lat: f64,
    /// Eastern edge, degrees east.
    pub max_lon: f64,
    /// Cells per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// `"bilinear"` (default) or `"nearest"` for the band values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Sources, first choice first.
    pub sources: Vec<CompositeSource>,
}

/// One composite source.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompositeSource {
    /// GeoTIFF band: a path in the owning cache, as `dest` is, or
    /// `twin:/<path>` in the declaring Twin.
    pub band: String,
    /// Optional class band (Sentinel-2 SCL) at the same kind of path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classes: Option<String>,
    /// Class values that mark a cell unseen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask_classes: Vec<u32>,
    /// The acquisition this source belongs to (its date), reported back.
    pub label: String,
    /// Credit line of the source data, carried into the composite.
    #[serde(default)]
    pub attribution: String,
}

impl CompositeSpec {
    /// Digest of the declaration; an installed composite is current only
    /// while its marker holds this value.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let text = toml::to_string(self).unwrap_or_default();
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn validate(&self, key: &str, entry: &AssetEntry) -> std::io::Result<()> {
        let invalid = |message: String| {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("dataset '{key}': {message}"),
            ))
        };
        if !entry.url.is_empty()
            || entry.window.is_some()
            || entry.extract.is_some()
            || entry.process.is_some()
        {
            return invalid(
                "a composite is built from its sources: leave `url` empty and declare no window, extract or process".into(),
            );
        }
        if entry.dest.is_none() {
            return invalid("a composite needs a `dest`".into());
        }
        if self.sources.is_empty() {
            return invalid("a composite needs at least one source".into());
        }
        if !matches!(self.filter.as_deref(), None | Some("bilinear" | "nearest")) {
            return invalid("a composite `filter` is `bilinear` or `nearest`".into());
        }
        for (index, source) in self.sources.iter().enumerate() {
            if source.band.trim().is_empty() || source.label.trim().is_empty() {
                return invalid(format!(
                    "composite source {index} needs a `band` and a `label`"
                ));
            }
            if source.mask_classes.is_empty() != source.classes.is_none() {
                return invalid(format!(
                    "composite source {index}: `mask_classes` and `classes` go together"
                ));
            }
        }
        Ok(())
    }
}

/// Typed catalog projection supplied by the application policy.
#[derive(Debug, Clone, Deserialize)]
pub struct AssetCatalog {
    /// Entries keyed by their stable catalog identity.
    #[serde(flatten)]
    pub assets: BTreeMap<String, AssetEntry>,
}

impl AssetCatalog {
    /// Validate native recipe topology before admitting operations.
    pub fn validate(&self) -> std::io::Result<()> {
        for (key, entry) in &self.assets {
            if let Some(composite) = &entry.composite {
                composite.validate(key, entry)?;
            }
            if entry.window.is_some()
                && (entry.extract.is_some() || archive_extension(&entry.url).is_some())
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("dataset '{key}': a window reads a GeoTIFF, not an archive"),
                ));
            }
            if let Some(pipeline) = entry
                .process
                .as_ref()
                .and_then(|process| process.pipeline.as_ref())
            {
                pipeline.validate()?;
            }
        }
        Ok(())
    }
}

/// Select a manifest declaration's cache owner.
///
/// `local_cache_root` is the scope's base: the global cache for engine
/// declarations and the Twin-local cache for Twin declarations. Shared
/// declarations use the global cache in either scope.
pub fn dataset_cache_root(local_cache_root: &Path, shared: bool) -> PathBuf {
    if shared {
        cache_dir()
    } else {
        local_cache_root.to_path_buf()
    }
}

/// Resolve a download destination under its owning cache.
///
/// `dest_root` is the Twin-local cache root; `None` uses the global engine
/// cache. A Twin entry marked `shared` also selects the global cache.
pub fn entry_dest_path(
    entry: &AssetEntry,
    dest_root: Option<&Path>,
) -> Result<PathBuf, std::io::Error> {
    let local_cache_root = dest_root.map(Path::to_path_buf).unwrap_or_else(cache_dir);
    let root = dataset_cache_root(&local_cache_root, entry.shared);
    Ok(root.join(entry_relative_path(entry)?))
}

/// Select and verify one declared download from its owning cache.
/// Call on the existing preparation worker; checksum verification can read large files.
#[cfg(not(target_arch = "wasm32"))]
pub fn source_cache_path(entry: &AssetEntry, local_cache_root: &Path) -> std::io::Result<PathBuf> {
    let relative = entry_relative_path(entry)?;
    let cache_root = dataset_cache_root(local_cache_root, entry.shared);
    let path = lunco_assets_core::resolve_native_asset(&[cache_root], &relative, None)?
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("source {} is unavailable", relative.display()),
            )
        })?
        .1;
    if !installed_destination_present(entry, &path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("source {} fails its integrity contract", relative.display()),
        ));
    }
    Ok(path)
}

/// Resolve the delivered artifact path for a manifest process declaration.
pub fn entry_artifact_path(
    entry: &AssetEntry,
    cache_root: &Path,
    twin_root: Option<&Path>,
) -> Result<PathBuf, std::io::Error> {
    match &entry.process {
        Some(process) => process_output_path(process, Some(cache_root), twin_root),
        None => entry_dest_path(entry, Some(cache_root)),
    }
}

/// Marker beside an installed composite holding its declaration digest.
#[cfg(not(target_arch = "wasm32"))]
pub fn composite_marker_path(destination: &Path) -> PathBuf {
    install_marker_path(destination, false, "composite")
}

/// Path of a version marker stored beside an installed destination.
#[cfg(not(target_arch = "wasm32"))]
pub fn version_marker_path(destination: &Path) -> PathBuf {
    install_marker_path(destination, destination.is_dir(), "version")
}

/// Resolve the marker path associated with an installed destination.
pub fn install_marker_path(destination: &Path, directory: bool, suffix: &str) -> PathBuf {
    if directory {
        return destination.join(format!(".{suffix}"));
    }
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("lunco-dataset");
    destination
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{name}.{suffix}"))
}

#[cfg(not(target_arch = "wasm32"))]
fn integrity_marker_path(destination: &Path) -> PathBuf {
    install_marker_path(destination, destination.is_dir(), "integrity")
}

/// Archive checksum proof required beside a file extracted from a pinned archive.
#[cfg(not(target_arch = "wasm32"))]
pub fn extracted_file_integrity_marker(entry: &AssetEntry, destination: &Path) -> Option<PathBuf> {
    (is_archive_url(&entry.url)
        && entry.extract.is_some()
        && entry.sha256.as_deref().is_some_and(|hash| !hash.is_empty()))
    .then(|| install_marker_path(destination, false, "integrity"))
}

/// Recognize archive suffixes supported by the native downloader.
pub fn archive_extension(url: &str) -> Option<&'static str> {
    if url.ends_with(".tar.gz") {
        Some("tar.gz")
    } else if url.ends_with(".tgz") {
        Some("tgz")
    } else if url.ends_with(".tar.bz2") {
        Some("tar.bz2")
    } else if url.ends_with(".tbz2") {
        Some("tbz2")
    } else if url.ends_with(".tbz") {
        Some("tbz")
    } else {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn is_archive_url(url: &str) -> bool {
    archive_extension(url).is_some()
}

pub(crate) fn entry_relative_path(entry: &AssetEntry) -> std::io::Result<PathBuf> {
    match entry.dest.as_deref() {
        Some(destination) if lunco_assets_path::is_portable_relative_path(destination) => {
            Ok(PathBuf::from(destination))
        }
        Some(destination) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("asset destination {destination:?} must be a portable relative path"),
        )),
        None => source_pool_path(Path::new(""), &entry.url),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn hash_file_into(path: &Path, hasher: &mut sha2::Sha256) -> std::io::Result<()> {
    use sha2::Digest;
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        hasher.update(&buffer[..read]);
    }
}

/// Check a non-processed destination against its manifest integrity contract.
#[cfg(not(target_arch = "wasm32"))]
pub fn installed_destination_present(entry: &AssetEntry, destination: &Path) -> bool {
    if let Some(composite) = &entry.composite {
        return destination.is_file()
            && std::fs::read_to_string(composite_marker_path(destination))
                .is_ok_and(|digest| digest.trim() == composite.digest());
    }
    let expects_directory = is_archive_url(&entry.url) && entry.extract.is_none();
    if expects_directory != destination.is_dir() {
        return false;
    }
    if destination.is_file() {
        if destination
            .metadata()
            .map(|metadata| metadata.len() == 0)
            .unwrap_or(true)
        {
            return false;
        }
        let Some(expected) = entry.sha256.as_deref().filter(|hash| !hash.is_empty()) else {
            return true;
        };
        if let Some(marker) = extracted_file_integrity_marker(entry, destination) {
            return std::fs::read_to_string(marker)
                .is_ok_and(|actual| actual.trim().eq_ignore_ascii_case(expected));
        }
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        if hash_file_into(destination, &mut hasher).is_err() {
            return false;
        }
        let actual: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        return actual.eq_ignore_ascii_case(expected);
    }
    if !destination.is_dir() {
        return false;
    }
    let has_payload = std::fs::read_dir(destination)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|entry| {
            let name = entry.file_name();
            name != ".version" && name != ".integrity"
        });
    if !has_payload {
        return false;
    }
    let version_matches = entry.version.as_deref().is_none_or(|expected| {
        std::fs::read_to_string(version_marker_path(destination))
            .is_ok_and(|actual| actual.trim() == expected.trim())
    });
    let integrity_matches = entry.sha256.as_deref().is_none_or(|expected| {
        expected.is_empty()
            || std::fs::read_to_string(integrity_marker_path(destination))
                .is_ok_and(|actual| actual.trim().eq_ignore_ascii_case(expected))
    });
    version_matches && integrity_matches
}

/// Resolve a URL-keyed source-pool location under `root`.
pub fn source_pool_path(root: &Path, url: &str) -> std::io::Result<PathBuf> {
    use sha2::{Digest, Sha256};

    let hash: String = Sha256::digest(url.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let base = url
        .split(['?', '#'])
        .next()
        .and_then(|url| url.rsplit('/').next())
        .filter(|name| !name.is_empty())
        .unwrap_or("download.bin");
    if !lunco_assets_path::is_portable_relative_path(base) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("URL source filename {base:?} is not portable; declare a portable destination"),
        ));
    }
    Ok(root.join("sources").join(&hash[..16]).join(base))
}

/// Current processing pipeline identity used by bake completion stamps.
pub const PROCESS_PIPELINE_VERSION: u32 = 15;

/// Resolve the output path of a manifest process declaration.
pub fn process_output_path(
    process: &ProcessConfig,
    cache_root: Option<&Path>,
    twin_root: Option<&Path>,
) -> Result<PathBuf, std::io::Error> {
    if !lunco_assets_path::is_portable_relative_path(&process.output) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "process output {:?} must be a portable relative path",
                process.output
            ),
        ));
    }
    match process.output_root.as_str() {
        "assets" => Ok(lunco_assets_core::assets_dir_abs()?.join(&process.output)),
        "twin" => twin_root
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "process output_root=\"twin\" requires an open Twin root",
                )
            })
            .map(|root| root.join(&process.output)),
        "cache" => cache_root
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "process output_root=\"cache\" requires an owning cache root",
                )
            })
            .map(|root| root.join(&process.output)),
        other => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "unknown process output_root `{other}` (expected \"assets\", \"cache\", or \"twin\")"
            ),
        )),
    }
}

/// Path of the completion stamp for a processed artifact.
pub fn bake_stamp_path(output_path: &Path, process: &ProcessConfig) -> PathBuf {
    if process.kind == "pipeline" {
        return output_path.join(crate::pipeline::RECEIPT);
    }
    if process.kind == "dem" || output_path.extension().is_none() {
        return output_path.join(".bakekey");
    }
    let mut name = output_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.push_str(".bakekey");
    output_path.with_file_name(name)
}

#[cfg(not(target_arch = "wasm32"))]
/// Resolve the detached label used by a PDS image.
pub fn pds_detached_label(source: &Path) -> Result<PathBuf, std::io::Error> {
    ["LBL", "lbl"]
        .iter()
        .map(|ext| source.with_extension(ext))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "detached PDS image has no sibling label",
            )
        })
}

#[cfg(not(target_arch = "wasm32"))]
/// Content-address the source, process declaration, and pipeline identity.
pub fn bake_key(source: &Path, config: &ProcessConfig) -> Result<String, std::io::Error> {
    Ok(bake_identity(source, config)?.key)
}

/// Content identity computed in one streaming pass over the source.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct BakeIdentity {
    /// Key of the source and recipe together.
    pub key: String,
    /// Digest of the original payload, distinct from detached metadata.
    pub source_sha256: String,
    /// A separate PDS label is required to validate this source revision.
    pub detached_label: bool,
}

/// Calculate source and recipe identity together, without rereading the source.
#[cfg(not(target_arch = "wasm32"))]
pub fn bake_identity(
    source: &Path,
    config: &ProcessConfig,
) -> Result<BakeIdentity, std::io::Error> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut hasher = Sha256::new();
    let is_pds = source
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("img"));
    let attached_pds_label = if is_pds {
        let mut header = Vec::new();
        std::fs::File::open(source)?
            .take(64 * 1024)
            .read_to_end(&mut header)?;
        String::from_utf8_lossy(&header)
            .trim_start()
            .starts_with("PDS_VERSION_ID")
    } else {
        false
    };
    hash_file_into(source, &mut hasher)?;
    let source_sha256 = hasher
        .clone()
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    // A detached PDS label defines the raster's geometry, scaling and missing
    // values. It is part of the source identity just like the image bytes.
    if is_pds && !attached_pds_label {
        let label = pds_detached_label(source)?;
        hasher.update(b"\0PDS3 detached label\0");
        hash_file_into(&label, &mut hasher)?;
    }
    // TOML is the manifest's canonical serialization format. It is stable for
    // this field-ordered config and avoids pulling JSON into the lightweight
    // registry crate solely for internal change detection.
    let config_toml = toml::to_string(config)
        .map_err(|error| std::io::Error::other(format!("serializing ProcessConfig: {error}")))?;
    hasher.update(config_toml.as_bytes());
    hasher.update(PROCESS_PIPELINE_VERSION.to_le_bytes());
    Ok(BakeIdentity {
        key: hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        source_sha256,
        detached_label: is_pds && !attached_pds_label,
    })
}

/// Verified inventory for a leaf processor. Compound pipelines use their
/// existing declared artifact receipt and step provenance.
#[cfg(not(target_arch = "wasm32"))]
#[derive(serde::Serialize, serde::Deserialize)]
struct LeafReceipt {
    key: String,
    declaration: String,
    source_sha256: String,
    detached_label: bool,
    artifacts: Vec<crate::pipeline::ArtifactDigest>,
}

#[cfg(not(target_arch = "wasm32"))]
fn leaf_receipt(output: &Path, process: &ProcessConfig) -> Option<LeafReceipt> {
    let text = std::fs::read_to_string(bake_stamp_path(output, process)).ok()?;
    toml::from_str(&text).ok()
}

/// Stream a file's integrity digest without collecting its bytes in memory.
#[cfg(not(target_arch = "wasm32"))]
pub fn file_digest(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash_file_into(path, &mut hash)?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Write the receipt for a staging delivery before its atomic publication.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_leaf_receipt(
    output: &Path,
    process: &ProcessConfig,
    identity: &BakeIdentity,
) -> std::io::Result<()> {
    let root = output
        .parent()
        .ok_or_else(|| std::io::Error::other("staged output has no parent"))?;
    let mut pending = vec![root.to_path_buf()];
    let mut artifacts = Vec::new();
    while let Some(dir) = pending.pop() {
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            let kind = item.file_type()?;
            if kind.is_dir() {
                pending.push(item.path());
            } else if kind.is_file() {
                let path = item.path();
                let relative = path.strip_prefix(root).map_err(std::io::Error::other)?;
                artifacts.push(crate::pipeline::ArtifactDigest {
                    path: lunco_assets_path::slashed(relative),
                    sha256: file_digest(&path)?,
                });
            } else {
                return Err(std::io::Error::other(
                    "prepared artifact is not a regular file",
                ));
            }
        }
    }
    artifacts.sort_by(|a, b| a.path.cmp(&b.path));
    if artifacts.is_empty() {
        return Err(std::io::Error::other(
            "prepared artifact inventory is empty",
        ));
    }
    let receipt = LeafReceipt {
        key: identity.key.clone(),
        declaration: crate::pipeline::declaration_key(process)?,
        source_sha256: identity.source_sha256.clone(),
        detached_label: identity.detached_label,
        artifacts,
    };
    std::fs::write(
        bake_stamp_path(output, process),
        toml::to_string(&receipt).map_err(std::io::Error::other)?,
    )
}

/// Read the cache key from the authoritative receipt for the recipe kind.
#[cfg(not(target_arch = "wasm32"))]
pub fn prepared_cache_key(output: &Path, process: &ProcessConfig) -> Option<String> {
    if process.kind == "pipeline" {
        crate::pipeline::read_receipt(output).map(|receipt| receipt.key)
    } else {
        leaf_receipt(output, process).map(|r| r.key)
    }
}

/// How a prepared artifact differs from what its manifest declares now, or
/// `None` when it has no receipt or was prepared from this declaration. The
/// list is empty when the receipt does not tell what changed.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn changed_settings(
    output: &Path,
    process: &ProcessConfig,
) -> Option<Vec<crate::pipeline::SettingChange>> {
    if process.kind == "pipeline" {
        return crate::pipeline::changed_settings(output, process);
    }
    let receipt = leaf_receipt(output, process)?;
    (!crate::pipeline::declaration_matches(process, &receipt.declaration)).then(Vec::new)
}

/// A source-only absence is not an integrity override. A packaged leaf can be
/// independently verified when its manifest pins the original source digest.
#[cfg(not(target_arch = "wasm32"))]
pub fn prepared_source_matches(
    output: &Path,
    process: &ProcessConfig,
    expected: Option<&str>,
) -> bool {
    let Some(expected) = expected.filter(|s| !s.is_empty()) else {
        return false;
    };
    leaf_receipt(output, process)
        .is_some_and(|r| !r.detached_label && r.source_sha256.eq_ignore_ascii_case(expected))
}

#[cfg(not(target_arch = "wasm32"))]
fn leaf_payload_valid(output: &Path, process: &ProcessConfig, receipt: &LeafReceipt) -> bool {
    if !crate::pipeline::declaration_matches(process, &receipt.declaration)
        || receipt.artifacts.is_empty()
    {
        return false;
    }
    let Some(root) = output.parent() else {
        return false;
    };
    let expected = if process.kind == "dem" {
        output.join("materials/textures/heightmap.tif")
    } else {
        output.to_path_buf()
    };
    let Ok(expected) = expected.strip_prefix(root) else {
        return false;
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut has_main = false;
    for artifact in &receipt.artifacts {
        let Some(relative) = lunco_assets_path::relative_path(&artifact.path) else {
            return false;
        };
        if !seen.insert(relative.clone()) {
            return false;
        }
        if relative == expected || (output.is_dir() && relative.starts_with(expected)) {
            has_main = true;
        }
        let Some((_, path)) = lunco_assets_core::resolve_native_asset(
            &[root.to_path_buf()],
            &relative,
            Some(lunco_storage::StorageEntryKind::File),
        )
        .ok()
        .flatten() else {
            return false;
        };
        if std::fs::metadata(&path).is_err()
            || file_digest(&path).ok().as_deref() != Some(artifact.sha256.as_str())
        {
            return false;
        }
    }
    has_main
}

#[cfg(not(target_arch = "wasm32"))]
/// Check that a processed artifact has a valid payload and bake stamp.
pub fn processed_output_present(
    output_path: &Path,
    process: &ProcessConfig,
    source_path: Option<&Path>,
) -> bool {
    let payload_present = match process.kind.as_str() {
        "pipeline" => crate::pipeline::bundle_present(output_path, process),
        "dem" => {
            output_path.is_dir()
                && output_path
                    .join("materials/textures/heightmap.tif")
                    .is_file()
        }
        "map" | "albedo" | "gltf" | "normalmap" | "texture" => output_path.is_file(),
        // Registered extension processors use the same atomic output
        // contract. A file output must be non-directory; a directory output
        // must contain at least one payload besides its bake stamp. The
        // processor registry owns deeper format validation when it runs.
        _ => {
            output_path.is_file()
                || (output_path.is_dir()
                    && std::fs::read_dir(output_path)
                        .ok()
                        .into_iter()
                        .flatten()
                        .any(|entry| {
                            entry
                                .ok()
                                .is_some_and(|entry| entry.file_name() != ".bakekey")
                        }))
        }
    };
    if !payload_present {
        return false;
    }
    if process.kind == "pipeline" {
        return prepared_cache_key(output_path, process).is_some_and(|key| !key.is_empty());
    }
    let Some(receipt) = leaf_receipt(output_path, process) else {
        return false;
    };
    leaf_payload_valid(output_path, process, &receipt)
        && source_path
            .is_none_or(|source| bake_key(source, process).is_ok_and(|key| key == receipt.key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn streamed_file_integrity_rejects_changed_payload() {
        use sha2::Digest;

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        let bytes = vec![42u8; (1 << 20) + 19];
        lunco_storage::write_file_sync(&source, &bytes).unwrap();
        let digest = sha2::Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mut entry: AssetEntry = toml::from_str(&format!(
            "name='source'\nurl='https://example.invalid/source.bin'\nsha256='{digest}'\n"
        ))
        .unwrap();
        assert!(installed_destination_present(&entry, &source));
        entry.sha256 = Some("00".repeat(32));
        assert!(!installed_destination_present(&entry, &source));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn leaf_receipt_rejects_corrupt_output_and_recipe_changes_without_raw_bytes() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.bin");
        let delivery = root.path().join("delivery");
        std::fs::create_dir(&delivery).unwrap();
        let output = delivery.join("map.png");
        std::fs::write(&source, b"original scientific data").unwrap();
        std::fs::write(&output, b"prepared payload").unwrap();
        let mut config: ProcessConfig = toml::from_str("kind='map'\noutput='map.png'").unwrap();
        let identity = bake_identity(&source, &config).unwrap();
        write_leaf_receipt(&output, &config, &identity).unwrap();
        std::fs::remove_file(&source).unwrap();
        assert!(prepared_source_matches(
            &output,
            &config,
            Some(&identity.source_sha256)
        ));
        assert!(processed_output_present(&output, &config, None));
        config.target_resolution = Some([64, 64]);
        assert!(!processed_output_present(&output, &config, None));
        config.target_resolution = None;
        std::fs::write(&output, b"corrupted payload").unwrap();
        assert!(!processed_output_present(&output, &config, None));
    }

    #[test]
    fn pds_bake_identity_tracks_the_authoritative_label() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("regional.IMG");
        let label = dir.path().join("regional.LBL");
        let config: ProcessConfig =
            toml::from_str("kind='dem'\noutput='terrain/example'\n").unwrap();
        lunco_storage::write_file_sync(&source, &[1, 2, 3, 4]).unwrap();
        assert!(bake_key(&source, &config).is_err());
        lunco_storage::write_file_sync(&label, b"first label").unwrap();
        let first = bake_key(&source, &config).unwrap();
        lunco_storage::write_file_sync(&label, b"changed label").unwrap();
        assert_ne!(bake_key(&source, &config).unwrap(), first);
        lunco_storage::write_file_sync(&source, b"PDS_VERSION_ID = PDS3\nEND\n").unwrap();
        let attached = bake_key(&source, &config).unwrap();
        lunco_storage::write_file_sync(&label, b"unused label").unwrap();
        assert_eq!(bake_key(&source, &config).unwrap(), attached);
    }

    #[test]
    fn dataset_cache_root_selects_the_single_shared_or_local_owner() {
        let tree = tempfile::tempdir().unwrap();
        let local = lunco_assets_core::twin_cache_dir(tree.path());

        assert_eq!(dataset_cache_root(&local, false), local);
        assert_eq!(dataset_cache_root(&local, true), cache_dir());
    }

    #[test]
    fn source_pool_names_preserve_literals_and_reject_nonportable_url_names() {
        let root = Path::new("cache");
        let path = source_pool_path(root, "https://example.invalid/Δ file%20.bin?q=1").unwrap();
        assert!(path.starts_with(root.join("sources")));
        assert_eq!(path.file_name().unwrap(), "Δ file%20.bin");
        assert_eq!(
            source_pool_path(root, "https://example.invalid/")
                .unwrap()
                .file_name()
                .unwrap(),
            "download.bin"
        );
        for url in [
            "https://example.invalid/NUL",
            "https://example.invalid/data:stream",
            "https://example.invalid/file.",
        ] {
            assert_eq!(
                source_pool_path(root, url).unwrap_err().kind(),
                std::io::ErrorKind::InvalidInput
            );
        }
    }
}

#[cfg(test)]
mod auto_tests {
    use super::AssetEntry;

    fn entry(toml: &str) -> AssetEntry {
        toml::from_str(toml).unwrap()
    }

    #[test]
    fn only_an_entry_with_a_refresh_interval_goes_stale() {
        let file = std::env::current_exe().unwrap();
        let base = "name = \"f\"\nurl = \"https://example.invalid/f.json\"";
        assert!(!entry(base).is_stale(&file));
        assert!(entry(&format!("{base}\nrefresh_hours = 0")).is_stale(&file));
        assert!(!entry(&format!("{base}\nrefresh_hours = 876000")).is_stale(&file));
    }

    #[test]
    fn only_a_pinned_https_entry_fetches_itself() {
        let pin = "a".repeat(64);
        let base = |auto: bool, url: &str, sha: &str| {
            entry(&format!(
                "name = \"f\"\nurl = \"{url}\"\nauto = {auto}\nsha256 = \"{sha}\""
            ))
            .fetches_itself()
        };
        assert!(base(true, "https://example.invalid/f.ttf", &pin));
        assert!(!base(false, "https://example.invalid/f.ttf", &pin));
        assert!(!base(true, "http://example.invalid/f.ttf", &pin));
        assert!(!base(true, "https://example.invalid/f.ttf", ""));
    }
}
