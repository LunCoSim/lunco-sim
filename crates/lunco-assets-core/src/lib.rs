//! Lightweight asset identity, resolution, and storage contracts for LunCoSim.
//!
//! This crate is the single source of truth for:
//! - Cache directory resolution (shared across all git worktrees)
//! - Canonical `lunco://`/`twin://` identity and cache/Twin-root resolution
//! - Storage-facing path and byte-resolution contracts used by runtime loaders
//!
//! Bevy source registration, discovery, text/script/library loaders, downloading,
//! dataset orchestration, and offline raster processing live in separate runtime
//! packages so identity-only consumers do not inherit those dependencies.
//!
//! ## Cache Directory Strategy
//!
//! All worktrees share the same machine-global cache directory to avoid
//! redundant downloads and duplicate processed output. Resolution order:
//!
//! 1. `LUNCOSIM_CACHE` environment variable (explicit override for CI/custom installs)
//! 2. `lunco` in the platform's user cache directory: `$XDG_CACHE_HOME/lunco`
//!    or `~/.cache/lunco` on Linux, `~/Library/Caches/lunco` on macOS and
//!    `%LOCALAPPDATA%\lunco` on Windows.
//!
//! Everything here can be downloaded or regenerated again. User configuration
//! lives in the platform config directory (`lunco_settings::user_config_dir`). If neither an explicit override nor a platform cache
//! directory is available, cache resolution fails visibly; it never silently
//! creates a worktree-local cache.
//!
//! ```text
//! ~/.cache/lunco/             # Shared across ALL worktrees and Twins
//! ├── textures/               # Large binaries (earth.jpg, moon.png)
//! ├── remote/                 # HTTP-downloaded assets
//! └── processed/              # AssetProcessor output
//! ```
//!
//! ## Usage
//!
//! ```rust
//! use lunco_assets_core::cache_dir;
//!
//! let dir = cache_dir();  // → ~/.cache/lunco/ on Linux
//! ```

// This crate owns the on-disk asset cache layout, so it legitimately
// uses raw `std::fs` / `std::thread` / `Instant`. The workspace lint
// (`disallowed_methods = "deny"` in the root `Cargo.toml`, symbols
// enumerated in `clippy.toml`) bans those for *domain* crates because
// they break wasm32; lunco-assets-core is on the documented allow-list.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

pub mod asset_path;
/// Authored policy seam for reusing or rebuilding content-addressed artifacts.
pub mod cache_policy;
pub mod closure;
/// `lunco://` asset source — the engine asset *library*. Resolves `assets/`
/// first, then the download cache, so a logical `lunco://` address covers both
/// git-tracked content and externally-fetched binaries without any authored
/// file naming the cache. See `docs/architecture/56-asset-resolution-and-cache.md`.
pub mod lunco_source;
#[cfg(not(target_arch = "wasm32"))]
mod native_reader;
#[cfg(not(target_arch = "wasm32"))]
pub use native_reader::NativeAssetReader;
/// Scheme → local filesystem root, as an open registry — the read-side mirror of
/// [`register_lunco_asset_sources`].
pub mod scheme_registry;
pub mod twin_source;
#[cfg(all(feature = "file_watcher", not(target_arch = "wasm32")))]
mod twin_watch;
/// Browser fetch and Cache Storage primitives shared by all wasm asset clients.
#[cfg(target_arch = "wasm32")]
pub mod web_fetch;

#[cfg(not(target_arch = "wasm32"))]
pub use closure::{
    FileClosureError, FileClosureLimits, transitive_file_closure, transitive_file_closure_with,
};
pub use lunco_source::{ASSETS_DIR_NAME, LUNCO_SCHEME, parse_lunco_uri, shipped_asset_root};
#[cfg(not(target_arch = "wasm32"))]
pub use lunco_source::{
    existing_path_within_root, read_asset_bytes, read_asset_bytes_in_scope, read_asset_file_bytes,
    read_asset_file_string, resolve_native_asset,
};
pub use scheme_registry::{SchemeRegistry, SchemeRegistryError};
pub use twin_source::{
    TWIN_SCHEME, TwinAssetRoute, TwinAssetStorage, TwinDependencyRoutes, TwinReadScope, TwinRoots,
    TwinRootsError, TwinRootsSnapshot, UnmountedDependency, local_reference_file,
    logical_twin_source_identity, parse_twin_root_uri, parse_twin_uri,
    redact_opaque_twin_authorities, split_twin_rel, stable_source_path, twin_source_identity,
    twin_uri,
};

/// Explicit native asset-library root override.
///
/// This is used by cross-worktree production tests and custom installations
/// when the executable's packaged `assets/` directory must not win discovery.
/// The value is the directory containing the asset library, not its parent.
pub const ASSET_ROOT_ENV: &str = "LUNCO_ASSET_ROOT";

// These are engine-library layout primitives, not application paths. Keep the
// spelling here so consumers never reconstruct the shipped library layout from
// their own assumptions. Runtime asset discovery still decides which files are
// actually present.
const ENGINE_MODELS_DIR: &str = "models";
const ENGINE_SCENES_DIR: &str = "scenes";
const ENGINE_SCENE_TESTS_DIR: &str = "scenes/tests";
const ENGINE_SHADERS_DIR: &str = "shaders";
const TWIN_CACHE_DIR_NAME: &str = ".cache";

/// Filename of the runtime asset table of contents.
pub const ASSET_MANIFEST_FILE_NAME: &str = "manifest.json";

/// Filename of the engine's text sources in a web bundle: one JSON object of
/// library-relative path to text, which a page fetches before it starts.
pub const ENGINE_SOURCES_FILE_NAME: &str = "sources.json";

/// Kinds of engine files the program reads synchronously while it starts:
/// scripts, their manifests and the Modelica library.
pub const ENGINE_SOURCE_EXTENSIONS: [&str; 3] = ["mo", "rhai", "toml"];

/// Return the URL path of the engine's text sources.
pub fn engine_sources_url() -> String {
    format!("{ASSETS_DIR_NAME}/{ENGINE_SOURCES_FILE_NAME}")
}

/// Return the runtime asset table-of-contents path below root.
pub fn asset_manifest_path(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join(ASSET_MANIFEST_FILE_NAME)
}

/// Return the URL path of the engine asset table of contents.
pub fn asset_manifest_url() -> String {
    format!("{ASSETS_DIR_NAME}/{ASSET_MANIFEST_FILE_NAME}")
}

// ============================================================================
// Cache Directory Resolution
// ============================================================================

/// Resolves the shared cache directory — ONE location for every worktree
/// and every Twin, holding regenerable artifacts (source library, textures, ephemeris,
/// engine downloads, and Twin declarations marked `shared = true`). Twin
/// declarations with the default ownership write beside the Twin; all Twin
/// readers may still reuse this global pool.
///
/// Resolution:
///
/// 1. `LUNCOSIM_CACHE` env override (CI, moving GBs to another disk).
/// 2. `lunco` in the platform's user cache directory (`~/.cache/lunco` on
///    Linux, `~/Library/Caches/lunco` on macOS, `%LOCALAPPDATA%\lunco` on
///    Windows).
///
/// If no platform cache directory is resolvable, this function panics with an
/// actionable message. A custom `LUNCOSIM_CACHE` remains the explicit override.
/// Engine assets have no workspace-local cache. Twin-owned data uses
/// [`twin_cache_dir`].
///
/// This is the primary way to get the cache path — used by texture processors,
/// ephemeris downloaders, modelica compilers, and any system that reads/writes
/// cached assets.
///
/// # Example
///
/// ```
/// use lunco_assets_core::cache_dir;
/// let textures = cache_dir().join("textures");
/// ```
pub fn cache_dir() -> PathBuf {
    // wasm32-unknown-unknown has no filesystem — `Path::exists` /
    // `read_dir` panic with "no filesystem on this platform". Return
    // a stable nominal path; callers that try to read/write it will
    // get a clean Err instead of crashing the page.
    #[cfg(target_arch = "wasm32")]
    {
        return PathBuf::from(TWIN_CACHE_DIR_NAME);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(path) = std::env::var_os("LUNCOSIM_CACHE") {
            return PathBuf::from(path);
        }
        let platform_cache = dirs::cache_dir().unwrap_or_else(|| {
            panic!("unable to resolve the user cache directory; set LUNCOSIM_CACHE explicitly")
        });
        global_cache_dir(&platform_cache)
    }
}

/// The shared pool inside a platform user cache directory.
fn global_cache_dir(platform_cache: &Path) -> PathBuf {
    platform_cache.join("lunco")
}

/// Cache roots for engine-library references. Bundled files are staged into
/// `assets/`; downloaded and processed artifacts use the shared global pool.
///
/// The ONE place that order is decided. The `lunco://` asset source, the
/// synchronous resolver ([`engine_asset_local_path`]) and any tool probing for
/// bytes all ask here, so a file found by the loader is a file found by the
/// validator.
pub fn cache_roots() -> std::io::Result<Vec<PathBuf>> {
    Ok(engine_asset_read_roots(&assets_dir_abs()?)
        .into_iter()
        .skip(1)
        .collect())
}

/// Read roots for engine-owned assets: shipped/authored files, then the shared
/// global cache. `assets/.cache` is not an engine cache root.
pub fn engine_asset_read_roots(root: &Path) -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        return vec![root.to_path_buf()];
    }
    #[cfg(not(target_arch = "wasm32"))]
    engine_asset_read_roots_with_shared(root, &cache_dir())
}

fn engine_asset_read_roots_with_shared(root: &Path, shared: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(2);
    for root in [root.to_path_buf(), shared.to_path_buf()] {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// Where a Twin-owned download or processed artifact lives by default:
/// `<twin_root>/.cache`.
///
/// Twin `Assets.toml` declarations may select this local cache, the configured
/// shared cache, or (for processed outputs) an explicit Twin-relative path.
/// `TwinRoots` consumes those manifest routes; it does not search these cache
/// locations implicitly.
pub fn twin_cache_dir(twin_root: &std::path::Path) -> PathBuf {
    twin_root.join(TWIN_CACHE_DIR_NAME)
}

/// The Twin root whose default cache is `cache`, the inverse of
/// [`twin_cache_dir`]; `None` for any other directory.
pub fn twin_root_of_cache(cache: &std::path::Path) -> Option<&std::path::Path> {
    (cache.file_name()? == TWIN_CACHE_DIR_NAME).then(|| cache.parent())?
}

/// Cross-platform temp directory for short-lived scratch files (panic
/// logs, intermediate transcode output, extraction staging).
///
/// Resolution: `LUNCOSIM_TEMP` env override → OS temp dir
/// ([`std::env::temp_dir`]) under a `lunco/` subdir so our scratch
/// files don't litter the shared root. Never hardcode `/tmp`: that
/// path doesn't exist on Windows.
///
/// - Linux:   `$TMPDIR`/`/tmp` → `…/lunco/`
/// - macOS:   `$TMPDIR` → `…/lunco/`
/// - Windows: `%TEMP%` → `…\lunco\`
///
/// The directory is created (best-effort) before returning, so callers
/// can `join(name)` and write immediately.
pub fn temp_dir() -> PathBuf {
    // wasm32 has no filesystem; return a nominal path and let any write
    // surface a clean Err rather than panicking in `temp_dir()`.
    #[cfg(target_arch = "wasm32")]
    {
        return PathBuf::from(".tmp");
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let base = std::env::var_os("LUNCOSIM_TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("lunco"));
        let _ = std::fs::create_dir_all(&base);
        base
    }
}

/// Returns the subdirectory within the cache for a specific asset category.
///
/// Creates the directory if it doesn't exist.
///
/// # Categories
/// - `textures` — Generated or downloaded textures (Earth, Moon, terrain maps)
/// - `remote` — HTTP-downloaded assets with integrity hashes
/// - `processed` — Preprocessed asset output (optimized USD, compressed textures)
/// - `modelica` — Modelica compilation output (`<cache>/modelica/`)
/// Source libraries use their manifest-declared cache directory.
pub fn cache_subdir(name: &str) -> PathBuf {
    let dir = cache_dir().join(name);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Returns the `textures` subdirectory within the cache.
///
/// Shorthand for `cache_subdir("textures")`. This is the cache half of
/// `lunco://textures/…`, which the `lunco://` source reaches via its cache
/// fallback — authored content names that address, never this directory.
pub fn textures_dir() -> PathBuf {
    cache_subdir("textures")
}

/// Returns the `remote` subdirectory within the cache.
///
/// Shorthand for `cache_subdir("remote")`. Reserved for HTTP-downloaded
/// assets that should persist across runs.
pub fn remote_dir() -> PathBuf {
    cache_subdir("remote")
}

/// Returns the `processed` subdirectory within the cache.
///
/// Shorthand for `cache_subdir("processed")`. Reserved for preprocessed
/// asset output (e.g., optimized USD files, compressed textures).
pub fn processed_dir() -> PathBuf {
    cache_subdir("processed")
}

/// Returns the `modelica` subdirectory within the cache.
///
/// Shorthand for `cache_subdir("modelica")`. Used by Modelica compilation
/// output for individual entities.
pub fn modelica_dir() -> PathBuf {
    cache_subdir("modelica")
}

/// Return the cache directory assigned to a source library. Asking for it does
/// not create it: its existence says that a library is installed.
pub fn source_library_dir(name: &str) -> PathBuf {
    cache_dir().join(name)
}

/// Returns a materialised filesystem path for a source library when its cache
/// directory exists on this target.
///
/// This is narrower than [`source_library_dir`] because it returns `None` when
/// the requested source tree is absent or when the target has no filesystem.
///
/// # What's at this path
///
/// The returned path is the cache container. A source bundle may contain
/// several top-level packages as siblings; callers derive their root names from
/// the package contents rather than selecting one package by name.
#[cfg(not(target_arch = "wasm32"))]
pub fn source_library_root_path(cache_name: &str) -> std::io::Result<Option<PathBuf>> {
    installed_library_root(&source_library_dir(cache_name))
}

/// The library at `root`, or `None` when the directory is absent or empty. An
/// empty one holds no library: a download may have been cancelled in it.
#[cfg(not(target_arch = "wasm32"))]
fn installed_library_root(root: &Path) -> std::io::Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    let root = canonical_directory_root(root)?;
    if std::fs::read_dir(&root)?.next().is_none() {
        return Ok(None);
    }
    Ok(Some(root))
}

/// Admit one explicit native directory identity. Directory mounts, source
/// stores and configured roots share this boundary rather than retaining a
/// spelling which can change identity with CWD, symlinks or native path case.
#[cfg(not(target_arch = "wasm32"))]
pub fn canonical_directory_root(root: &Path) -> std::io::Result<PathBuf> {
    if !root.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "source directory must be absolute",
        ));
    }
    let canonical = std::fs::canonicalize(root)?;
    if !std::fs::metadata(&canonical)?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("{} is not a directory", root.display()),
        ));
    }
    Ok(canonical)
}

/// Browser source libraries have no native root; their resident store is in memory.
#[cfg(target_arch = "wasm32")]
pub fn source_library_root_path(_cache_name: &str) -> std::io::Result<Option<PathBuf>> {
    Ok(None)
}

// ============================================================================
// Assets Directory (development source)
// ============================================================================

/// Returns the development `assets/` directory relative to the current working
/// directory.
///
/// This is the development source directory for USD scenes, Modelica models,
/// mission JSONs, and shaders. At runtime, the working directory is typically
/// the crate root or workspace root.
///
/// For tests and examples that need a stable path regardless of CWD, prefer
/// passing the asset root explicitly rather than relying on this function.
pub fn assets_dir() -> PathBuf {
    PathBuf::from(lunco_source::ASSETS_DIR_NAME)
}

/// Absolute root of the engine's Modelica library.
///
/// Callers use this only for native operations that require a filesystem path;
/// runtime asset loading uses the corresponding `lunco://` identity.
pub fn engine_models_root() -> std::io::Result<PathBuf> {
    Ok(assets_dir_abs()?.join(ENGINE_MODELS_DIR))
}

/// Logical path of one engine Modelica source below the asset library.
pub fn engine_model_asset_rel(relative: &str) -> String {
    format!("{ENGINE_MODELS_DIR}/{relative}")
}

/// Canonical asset URI of one engine Modelica source.
pub fn engine_model_asset_uri(relative: &str) -> String {
    engine_asset_uri(&engine_model_asset_rel(relative))
}

/// Absolute root of the engine's authored scene-test library.
///
/// The directory is owned by the engine asset library. Keeping this lookup in
/// the asset owner prevents CLI and UI consumers from embedding a second copy
/// of its on-disk layout.
pub fn engine_scene_tests_root() -> std::io::Result<PathBuf> {
    Ok(assets_dir_abs()?.join(ENGINE_SCENE_TESTS_DIR))
}

/// Whether an engine-library relative path belongs to its authored scene tree.
pub fn is_engine_scene_asset(relative: &str) -> bool {
    relative == ENGINE_SCENES_DIR
        || relative
            .strip_prefix(ENGINE_SCENES_DIR)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Logical path of an engine-library shader generated from a safe file stem.
///
/// The caller owns stem validation and this function owns the library's shader
/// directory and extension. The result is suitable for `lunco://` conversion
/// and `AssetServer::load`.
pub fn engine_shader_asset_rel(stem: &str) -> String {
    format!("{ENGINE_SHADERS_DIR}/{stem}.wesl")
}

/// Absolute path of an engine-library shader generated from a safe file stem.
pub fn engine_shader_path(stem: &str) -> std::io::Result<PathBuf> {
    Ok(assets_dir_abs()?.join(engine_shader_asset_rel(stem)))
}

/// Resolves the shipped-library root used by Bevy's `AssetPlugin`.
///
/// Packaged native binaries carry `assets/` beside the executable. Development
/// and test binaries find the nearest `assets/` directory in their executable's
/// ancestry, then the current-directory ancestry. This keeps direct launches
/// and test runners on the same asset root without depending on the process
/// working directory.
///
/// If no root can be discovered, this reports an installation/configuration
/// error. It never returns a guessed path below the current directory.
///
/// On native targets, [`ASSET_ROOT_ENV`] takes precedence. An explicit root is
/// validated and canonicalized here; an invalid override is a startup error and
/// never falls through to another root.
///
/// Anything reaching library bytes off the `AssetServer` must anchor here rather
/// than joining `"assets"` itself: a bare relative join silently follows the CWD
/// of whoever calls it, which is how the same reference resolved two ways.
/// Return a validated root or a terminal installation/configuration error.
#[cfg(not(target_arch = "wasm32"))]
pub fn assets_dir_abs() -> std::io::Result<PathBuf> {
    let configured = std::env::var_os(ASSET_ROOT_ENV).map(PathBuf::from);
    resolve_assets_root(
        configured.as_deref(),
        std::env::current_exe().ok().as_deref(),
        std::env::current_dir().ok().as_deref(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_assets_root(
    configured: Option<&Path>,
    exe: Option<&Path>,
    cwd: Option<&Path>,
) -> std::io::Result<PathBuf> {
    let discovered;
    let root = match configured {
        Some(root) => root,
        None => {
            discovered = exe.and_then(Path::parent).and_then(find_assets_dir)
                .or_else(|| cwd.and_then(find_assets_dir))
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound,
                    format!("could not resolve the LunCoSim asset directory; set {ASSET_ROOT_ENV} to the installed asset library")))?;
            &discovered
        }
    };
    validate_assets_root(root)
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_assets_root(root: &Path) -> std::io::Result<PathBuf> {
    let canonical = lunco_storage::canonicalize_file_path(root).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid asset root {}: {error}", root.display()),
        )
    })?;
    if !canonical.is_dir() || canonical.to_str().is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "asset root {} must be an existing UTF-8 directory",
                root.display()
            ),
        ));
    }
    Ok(canonical)
}

#[cfg(target_arch = "wasm32")]
pub fn assets_dir_abs() -> std::io::Result<PathBuf> {
    Ok(assets_dir())
}

#[cfg(not(target_arch = "wasm32"))]
fn find_assets_dir(base: &Path) -> Option<PathBuf> {
    base.ancestors()
        .map(|parent| parent.join(ASSETS_DIR_NAME))
        .find(|candidate| candidate.is_dir())
}

/// On-disk root of a shipped Modelica package under `assets/models/` — the
/// MODELICAPATH entry for a top-level library name (`"LunCo"` →
/// `<assets>/models/LunCo`). `None` when it is not a structured package here.
///
/// Anchored on [`assets_dir_abs`], the SAME path Bevy's `AssetPlugin.file_path`
/// serves, and that parity is the whole point. A `.mo` named by
/// `info:sourceAsset` reaches the compiler through the AssetServer, so
/// it is read live from disk; loading the library it belongs to out of the
/// second source copy instead would compile an edited member as its
/// last-built self until someone ran `cargo build`. Same tree both ways, or the
/// two disagree silently.
///
/// `package.mo` is the existence marker because that is what makes a directory a
/// STRUCTURED entity in Modelica's file-system mapping, rather than merely a
/// folder that happens to hold `.mo` files.
/// Package names and marker entries use the shared relative grammar and native
/// entry selector. Invalid names, escaped links and storage/kind errors are
/// terminal; only an absent package directory or marker returns `None`.
#[cfg(not(target_arch = "wasm32"))]
pub fn models_package_root_path(package: &str) -> std::io::Result<Option<PathBuf>> {
    if !asset_path::is_safe_relative_path(package) || package.contains('/') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unsafe Modelica package name `{package}`"),
        ));
    }
    let roots = [engine_models_root()?];
    let relative = Path::new(package);
    let Some((_, root)) = resolve_native_asset(
        &roots,
        relative,
        Some(lunco_storage::StorageEntryKind::Directory),
    )?
    else {
        return Ok(None);
    };
    if resolve_native_asset(
        &roots,
        &relative.join("package.mo"),
        Some(lunco_storage::StorageEntryKind::File),
    )?
    .is_none()
    {
        return Ok(None);
    }
    Ok(Some(root))
}

/// A page keeps the library in its shipped files ([`ENGINE_SOURCES_FILE_NAME`]).
#[cfg(target_arch = "wasm32")]
pub fn models_package_root_path(package: &str) -> std::io::Result<Option<PathBuf>> {
    if !asset_path::is_safe_relative_path(package) || package.contains('/') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unsafe Modelica package name `{package}`"),
        ));
    }
    let root = engine_models_root()?.join(package);
    match lunco_storage::entry_kind_file_sync(&root.join("package.mo")) {
        Ok(lunco_storage::StorageEntryKind::File) => Ok(Some(root)),
        Ok(_) | Err(lunco_storage::StorageError::NotFound) => Ok(None),
        Err(error) => Err(std::io::Error::other(error)),
    }
}

/// Cache `scenarios/` directory — where a downloaded scenario's files are
/// materialised, one subdirectory per scenario id. A downloaded scenario is
/// mounted as an ordinary Twin root over that subdirectory, which is why it
/// needs no URI scheme of its own.
///
/// The `<cache>/scenarios/…` layout is a **private** detail of that staging:
/// three crates previously rebuilt the join by hand, so a client probing for
/// cached bytes could look somewhere the writer had never written.
pub fn scenarios_dir() -> PathBuf {
    cache_subdir("scenarios")
}

/// Resolve a built-in engine-library asset reference to a load path that is
/// **independent of the active document's root**.
///
/// A bare, scheme-less path like `shaders/wheel.wesl` (as USD authors it in
/// `info:wesl:sourceAsset`, or as engine code hard-codes it) otherwise loads
/// against Bevy's *default* source — which, once an external Twin is open, is the
/// wrong root: the shipped shader isn't co-located with a user's scene, so the
/// load misses (a ShaderMaterial with an unresolved shader renders as a black
/// hole). Routing it through the `lunco://` source — registered by
/// [`register_lunco_asset_sources`] onto the shipped `assets/` library — makes a
/// built-in asset resolve to the engine library from anywhere, exactly like the
/// scene author writing `@lunco://vessels/rovers/skid_rover.usda@`.
///
/// Whether a reference already names its own asset source (`lunco://`, `twin://`,
/// `http(s)://`, or another registered scheme) and so must be passed through untouched
/// rather than re-anchored against a root.
///
/// The predicate is one line, but it is the same *decision* everywhere it is
/// made — "is this already addressable?" — so it is named once here instead of
/// open-coded as `contains("://")` in every crate that loads an asset.
pub fn has_scheme(reference: impl AsRef<str>) -> bool {
    asset_path::split_scheme(reference.as_ref()).is_some()
}

/// The addressable `lunco://` form of an engine-library reference.
///
/// A reference that ALREADY carries a scheme (`lunco://…`, `twin://…`,
/// `http(s)://…`, or another registered scheme) is returned unchanged — a Twin shipping
/// its OWN shader (`twin://name/shaders/custom.wesl`) must keep resolving against
/// the Twin, and an already-`lunco://` path must not be double-prefixed.
///
/// A leading `assets/` is stripped first: that directory is the *root* the
/// `lunco://` source is mounted on, so `assets/foo.rhai` and `foo.rhai` name one
/// file. Callers used to strip it themselves next to this call, which is the same
/// knowledge in two places — and the literal `"assets"` belongs to
/// [`ASSETS_DIR_NAME`], not to a caller.
pub fn engine_asset_uri(reference: &str) -> String {
    let reference = asset_path::slashed(reference);
    if has_scheme(&reference) {
        return reference;
    }
    let rel = reference
        .strip_prefix(ASSETS_DIR_NAME)
        .and_then(|r| r.strip_prefix('/'))
        .unwrap_or(&reference);
    asset_path::uri(LUNCO_SCHEME, rel)
}

/// The engine-library-relative form of a reference — the path UNDER `assets/`,
/// with the `lunco://` scheme (if any) stripped. Bare and `lunco://` references
/// both collapse to the same relative path (`shaders/wheel.wesl`); a reference
/// carrying ANOTHER scheme (`twin://`, `http…`) is returned untouched, since it
/// does not live in the shipped library. The inverse of [`engine_asset_uri`] for
/// the `lunco://` case — use it before string-matching or comparing a reference
/// so an authored `@lunco://…@` and a bare `@…@` behave identically.
pub fn engine_asset_rel(reference: &str) -> &str {
    parse_lunco_uri(reference).unwrap_or(reference)
}

/// The local filesystem path a reference resolves to *within the shipped
/// `assets/` library*, or `None` when it lives under a different scheme's root
/// (`twin://`, `http…`) and therefore has no engine-library path.
///
/// This is the read-side companion of [`engine_asset_uri`]: it mirrors the
/// `lunco://` → runtime `assets/` mapping that [`register_lunco_asset_sources`]
/// installs, so code that must inspect an asset WITHOUT the `AssetServer` (e.g.
/// the shader `@fragment` pre-validator) resolves a reference exactly as the
/// loader will — whether it was authored bare (`shaders/wheel.wesl`) or schemed
/// (`lunco://shaders/wheel.wesl`).
///
/// It probes the SAME chain the source reads — `assets/`, then the shared pool
/// ([`cache_roots`]) — and returns the first root
/// that holds the entry. Absence returns `None`; a wrong entry kind or
/// containment/storage failure is terminal.
pub fn engine_asset_local_path(reference: &str) -> std::io::Result<Option<PathBuf>> {
    let rel = engine_asset_rel(reference);
    if has_scheme(rel) {
        return Ok(None);
    }
    let relative = asset_path::relative_path(rel).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unsafe library asset `{reference}`"),
        )
    })?;
    #[cfg(not(target_arch = "wasm32"))]
    return lunco_source::resolve_native_asset(
        &engine_asset_read_roots(&assets_dir_abs()?),
        &relative,
        Some(lunco_storage::StorageEntryKind::File),
    )
    .map(|resolved| resolved.map(|(_, path)| path));
    #[cfg(target_arch = "wasm32")]
    {
        let _ = relative;
        Ok(None)
    }
}

/// Admit a file from a CLI/validation input on its existing I/O worker.
/// Explicit native and file-URI inputs never fall through to another source.
/// An unanchored relative input searches CWD, then the engine asset namespace;
/// only an actual absence advances that documented input search.
#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_asset_input(
    reference: &str,
    expected: lunco_storage::StorageEntryKind,
) -> std::io::Result<PathBuf> {
    let storage_error = |error: lunco_storage::StorageError| match error {
        lunco_storage::StorageError::Io(error) => error,
        lunco_storage::StorageError::NotFound => std::io::Error::from(std::io::ErrorKind::NotFound),
        error => std::io::Error::other(error.to_string()),
    };
    let file_uri = lunco_storage::file_uri_to_path(reference).map_err(storage_error)?;
    let native_absolute = Path::new(reference).is_absolute();
    let native = match file_uri {
        Some(path) => Some(path),
        None if native_absolute => Some(PathBuf::from(reference)),
        None => {
            // Reject foreign Windows addresses and per-drive relative paths.
            lunco_storage::windows_file_reference_uri(reference).map_err(storage_error)?;
            None
        }
    };
    let logical = |reference: &str| {
        let relative = parse_lunco_uri(reference)
            .and_then(asset_path::relative_path)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("unsupported or unsafe asset input `{reference}`"),
                )
            })?;
        resolve_native_asset(
            &engine_asset_read_roots(&assets_dir_abs()?),
            &relative,
            Some(expected),
        )?
        .map(|(_, path)| path)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("asset input `{reference}` was not found in its source"),
            )
        })
    };
    if native.is_none() && asset_path::has_scheme(reference) {
        return logical(reference);
    }
    let explicit = native.is_some()
        || Path::new(reference).is_absolute()
        || reference.starts_with(['.', '\\']);
    let path = native.unwrap_or_else(|| PathBuf::from(reference));
    match lunco_storage::entry_kind_no_follow_file_sync(&path) {
        Ok(_) => {
            let path = lunco_storage::canonicalize_file_path(&path).map_err(storage_error)?;
            let kind = lunco_storage::entry_kind_file_sync(&path).map_err(storage_error)?;
            if kind != expected {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} is {kind:?}, expected {expected:?}", path.display()),
                ));
            }
            Ok(path)
        }
        Err(lunco_storage::StorageError::NotFound) if !explicit => {
            // Windows also reports NotFound beneath a file or broken link.
            // Reuse storage's ancestor admission before advancing namespaces.
            lunco_storage::FilePathIdentity::prepare(&path).map_err(storage_error)?;
            logical(&engine_asset_uri(reference))
        }
        Err(error) => Err(storage_error(error)),
    }
}

/// Directory transport selected by the asset owner on the existing I/O worker.
/// A mounted browser Twin stays in OPFS; engine assets use the web library.
#[derive(Debug, Clone)]
pub enum AssetDirectory {
    /// Native filesystem, or the mounted OPFS filesystem on wasm.
    File(PathBuf),
    #[cfg(target_arch = "wasm32")]
    Web(PathBuf),
}

impl AssetDirectory {
    /// Resolve a payload file beneath this directory on the existing I/O worker.
    /// Native canonical containment rejects escaped child symlinks/junctions.
    pub fn file_path_on_worker(&self, relative: &Path) -> Result<PathBuf, TwinRootsError> {
        if !asset_path::is_safe_relative_components(relative) {
            return Err(TwinRootsError::AssetResolution(
                std::io::ErrorKind::InvalidInput,
                format!("unsafe directory payload `{}`", relative.display()),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            resolve_native_asset(
                &[self.path().to_path_buf()],
                relative,
                Some(lunco_storage::StorageEntryKind::File),
            )
            .map_err(|error| TwinRootsError::AssetResolution(error.kind(), error.to_string()))?
            .map(|(_, path)| path)
            .ok_or_else(|| {
                TwinRootsError::AssetResolution(
                    std::io::ErrorKind::NotFound,
                    format!("directory payload `{}` was not found", relative.display()),
                )
            })
        }
        #[cfg(target_arch = "wasm32")]
        Ok(self.path().join(relative))
    }

    pub fn path(&self) -> &Path {
        match self {
            Self::File(path) => path,
            #[cfg(target_arch = "wasm32")]
            Self::Web(path) => path,
        }
    }
}

/// Resolve a canonical directory address inside the existing consumer worker.
/// Native Twin and engine paths use canonical confinement. Browser Twin paths
/// use the mounted OPFS tree and never switch to the engine HTTP source.
pub async fn resolve_asset_directory_on_worker(
    reference: &str,
    roots: Option<&TwinRoots>,
) -> Result<AssetDirectory, TwinRootsError> {
    let invalid =
        |detail: String| TwinRootsError::AssetResolution(std::io::ErrorKind::InvalidInput, detail);
    let missing = || {
        TwinRootsError::AssetResolution(
            std::io::ErrorKind::NotFound,
            format!("asset directory `{reference}` was not found"),
        )
    };
    if let Some((authority, relative)) = parse_twin_uri(reference) {
        let relative = asset_path::relative_path(relative)
            .ok_or_else(|| invalid(format!("unsafe asset directory `{reference}`")))?;
        let roots = roots.ok_or(TwinRootsError::RegistryUnavailable)?;
        #[cfg(not(target_arch = "wasm32"))]
        let root = roots
            .root_for(authority)?
            .ok_or_else(|| TwinRootsError::UnknownAuthority(authority.to_owned()))?;
        #[cfg(target_arch = "wasm32")]
        roots
            .root_for(authority)?
            .ok_or_else(|| TwinRootsError::UnknownAuthority(authority.to_owned()))?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = root;
            let path = roots
                .resolve_directory(authority, &relative)?
                .ok_or_else(missing)?;
            roots
                .root_for(authority)?
                .ok_or_else(|| TwinRootsError::UnknownAuthority(authority.to_owned()))?;
            return Ok(AssetDirectory::File(path));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let storage = lunco_storage::OpfsStorage::new();
            let selected = roots
                .mapped_asset_path(authority, &relative)?
                .ok_or_else(missing)?;
            let path = lunco_storage::canonicalize_file_path(&selected)
                .map_err(|error| invalid(error.to_string()))?;
            match storage
                .read_directory_bounded(&lunco_storage::StorageHandle::File(path.clone()), 0)
                .await
            {
                Ok(_) => {
                    roots
                        .root_for(authority)?
                        .ok_or_else(|| TwinRootsError::UnknownAuthority(authority.to_owned()))?;
                    return Ok(AssetDirectory::File(path));
                }
                Err(lunco_storage::StorageError::NotFound) => return Err(missing()),
                Err(error) => return Err(invalid(error.to_string())),
            }
        }
    }
    if let Some(relative) = parse_lunco_uri(reference) {
        let relative = asset_path::relative_path(relative)
            .ok_or_else(|| invalid(format!("unsafe engine directory `{reference}`")))?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let roots = engine_asset_read_roots(
                &assets_dir_abs().map_err(|error| invalid(error.to_string()))?,
            );
            let path = lunco_source::resolve_native_asset(
                &roots,
                &relative,
                Some(lunco_storage::StorageEntryKind::Directory),
            )
            .map_err(|error| TwinRootsError::AssetResolution(error.kind(), error.to_string()))?
            .map(|(_, path)| path)
            .ok_or_else(missing)?;
            return Ok(AssetDirectory::File(path));
        }
        #[cfg(target_arch = "wasm32")]
        return Ok(AssetDirectory::Web(relative));
    }
    let native =
        lunco_storage::file_uri_to_path(reference).map_err(|error| invalid(error.to_string()))?;
    if native.is_none() && asset_path::has_scheme(reference) {
        return Err(invalid(format!(
            "unsupported asset directory source `{reference}`"
        )));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = native.unwrap_or_else(|| PathBuf::from(reference));
        let path = lunco_storage::canonicalize_file_path(&path)
            .map_err(|error| invalid(error.to_string()))?;
        if !path.is_dir() {
            return Err(missing());
        }
        Ok(AssetDirectory::File(path))
    }
    #[cfg(target_arch = "wasm32")]
    {
        if native.is_some() {
            return Err(invalid(
                "native directory requires a prepared mounted address".to_owned(),
            ));
        }
        let path = asset_path::relative_path(reference)
            .ok_or_else(|| invalid(format!("unsafe web directory `{reference}`")))?;
        Ok(AssetDirectory::Web(path))
    }
}

/// Cache `fonts/` directory — where `lunco-assets -- download`
/// materialises font files declared in per-crate `Assets.toml`. Lives
/// under [`cache_dir`] because these are downloaded artifacts, not
/// authored source. Shared across all worktrees (same as textures,
/// ephemeris) — one `cargo run -p lunco-assets -- download` populates
/// every git worktree at once.
pub fn fonts_dir() -> PathBuf {
    cache_subdir("fonts")
}

/// Full path to the **DejaVu Sans** TTF — the workspace's
/// proportional-text fallback. Picked over Noto because Noto's base
/// Sans and Symbols 2 *together* still leave gaps in the
/// Mathematical Operators block (U+2200-22FF), while DejaVu Sans
/// covers arrows + math operators + misc technical (U+2190-2311)
/// contiguously in one file. Matches the Godot/Blender choice.
///
/// Resolved through the SAME canonical search as every other shipped asset —
/// [`engine_asset_local_path`] / [`cache_roots`]: packaged `assets/fonts/` →
/// shared global cache `<cache_dir>/fonts/`. There is no font-specific path
/// logic: the font is just an engine asset named `fonts/DejaVuSans.ttf`.
///
/// CI populates the pinned package input from `assets/manifests/fonts.toml`
/// with `lunco-assets download --bundle <target>`, then stages that target.
pub fn dejavu_sans_path() -> std::io::Result<PathBuf> {
    engine_asset_local_path("fonts/DejaVuSans.ttf")?.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "font has no engine-library address",
        )
    })
}

/// Constructs a Modelica compilation output path for a given entity.
///
/// Returns a `PathBuf` within [`modelica_dir()`].
/// Each entity gets its own subdirectory for generated FMUs, compiled output, etc.
pub fn modelica_entity_dir(entity_name: &str) -> PathBuf {
    modelica_dir().join(entity_name)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_missing_or_empty_folder_holds_no_library() {
        let cache = tempfile::tempdir().unwrap();
        let library = cache.path().join("library");
        assert_eq!(installed_library_root(&library).unwrap(), None);
        assert!(
            !library.exists(),
            "looking for a library must not create it"
        );
        std::fs::create_dir(&library).unwrap();
        assert_eq!(installed_library_root(&library).unwrap(), None);
        std::fs::write(library.join("Complex.mo"), "").unwrap();
        assert_eq!(
            installed_library_root(&library).unwrap(),
            Some(std::fs::canonicalize(&library).unwrap())
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn asset_root_admission_reports_invalid_overrides_and_discovers_canonical_library() {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path().join("assets");
        std::fs::create_dir(&root).unwrap();
        let exe = tree.path().join("bin/luncosim");
        assert_eq!(
            resolve_assets_root(None, Some(&exe), None).unwrap(),
            root.canonicalize().unwrap()
        );
        assert!(
            resolve_assets_root(
                Some(&tree.path().join("absent")),
                Some(&exe),
                Some(tree.path())
            )
            .is_err()
        );
        assert!(resolve_assets_root(None, None, None).is_err());
        let file = tree.path().join("file");
        std::fs::write(&file, "data").unwrap();
        assert!(resolve_assets_root(Some(&file), Some(&exe), None).is_err());
        let unicode = tree.path().join("Twin Мир # %");
        std::fs::create_dir(&unicode).unwrap();
        assert_eq!(
            resolve_assets_root(Some(&unicode), None, None).unwrap(),
            unicode.canonicalize().unwrap()
        );
    }

    #[test]
    fn global_cache_is_lunco_in_the_platform_cache_directory() {
        assert_eq!(
            global_cache_dir(Path::new("/home/example/.cache")),
            PathBuf::from("/home/example/.cache/lunco")
        );
    }

    #[test]
    fn cache_subdir_creates_directory() {
        let test_subdir = cache_dir().join("test_subdir");
        lunco_storage::ensure_directory_sync(&test_subdir).unwrap();
        assert_eq!(
            lunco_storage::entry_kind_file_sync(&test_subdir).unwrap(),
            lunco_storage::StorageEntryKind::Directory
        );
    }

    /// The two caches, and the rule that keeps a twin portable.
    #[test]
    fn a_twins_cache_sits_beside_it_not_in_the_shared_one() {
        let twin = std::path::Path::new("/tmp/some_twin");
        assert_eq!(twin_cache_dir(twin), twin.join(".cache"));
        assert!(!twin_cache_dir(twin).starts_with(cache_dir()));
    }

    #[test]
    fn engine_local_paths_reject_root_escape() {
        for reference in [
            "../outside.usda",
            "terrain/../../outside.usda",
            "lunco://../outside.usda",
            "lunco://terrain/../../outside.usda",
        ] {
            assert!(
                engine_asset_local_path(reference).is_err(),
                "unsafe engine reference must be rejected: {reference}"
            );
        }
    }

    #[test]
    fn engine_roots_exclude_the_assets_local_cache() {
        let package_assets = Path::new("/package/assets");
        assert_eq!(
            engine_asset_read_roots_with_shared(
                package_assets,
                Path::new("/home/example/.cache/lunco")
            ),
            vec![
                PathBuf::from("/package/assets"),
                PathBuf::from("/home/example/.cache/lunco"),
            ]
        );
    }

    #[test]
    fn engine_asset_uri_normalizes_windows_separators() {
        assert_eq!(
            engine_asset_uri(r"assets\scenes\base\lunar_surface.usda"),
            "lunco://scenes/base/lunar_surface.usda"
        );
        assert_eq!(
            engine_asset_uri(r"lunco://scenes\base\lunar_surface.usda"),
            "lunco://scenes/base/lunar_surface.usda"
        );
    }

    #[test]
    fn engine_layout_helpers_keep_asset_identity_relative() {
        assert_eq!(
            engine_model_asset_rel("LunCo/Test/Sensor.mo"),
            "models/LunCo/Test/Sensor.mo"
        );
        assert_eq!(
            engine_model_asset_uri("LunCo/Test/Sensor.mo"),
            "lunco://models/LunCo/Test/Sensor.mo"
        );
        assert!(is_engine_scene_asset("scenes/luncosim/main.usda"));
        assert!(!is_engine_scene_asset("vessels/rover.usda"));
        assert_eq!(
            asset_manifest_path(Path::new("bundle")),
            Path::new("bundle/manifest.json")
        );
        assert_eq!(asset_manifest_url(), "assets/manifest.json");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod asset_directory_tests {
    use super::*;

    #[test]
    fn directory_worker_preserves_source_and_rejects_retired_mounts() {
        let root = tempfile::tempdir().unwrap();
        let authored = root.path().join("parts/site # % 月");
        let cached = twin_cache_dir(root.path()).join("parts/cached");
        lunco_storage::ensure_directory_sync(&authored).unwrap();
        lunco_storage::ensure_directory_sync(&cached).unwrap();
        let roots = TwinRoots::default();
        let authority = roots.register_authority("fixture", root.path()).unwrap();
        let address = twin_uri(&authority, "parts/site # % 月");
        let origin =
            asset_path::load_asset_path(&twin_uri(&authority, "scene.usda"), None, None, None)
                .unwrap();
        let native_identifier = lunco_storage::file_path_to_uri(&authored).unwrap();
        let prepared = asset_path::PreparedAssetPaths::prepare_on_worker(
            [native_identifier.clone()],
            Some(origin.clone()),
            Some(&roots),
        );
        let admitted = asset_path::load_asset_path(
            &native_identifier,
            Some(&origin),
            Some(&roots),
            Some(&prepared),
        )
        .unwrap();
        assert_eq!(admitted.label(), None);
        let admitted_address = asset_path::anchor_of(&admitted);
        assert_eq!(admitted_address, address);
        let resolve = |source: &str| {
            bevy::tasks::futures_lite::future::block_on(resolve_asset_directory_on_worker(
                source,
                Some(&roots),
            ))
        };
        let directory = resolve(&admitted_address).unwrap();
        assert_eq!(
            directory.path(),
            lunco_storage::canonicalize_file_path(&authored).unwrap()
        );
        let payload = authored.join("image # %.bin");
        lunco_storage::write_file_sync(&payload, b"payload").unwrap();
        assert_eq!(
            directory
                .file_path_on_worker(Path::new("image # %.bin"))
                .unwrap(),
            lunco_storage::canonicalize_file_path(&payload).unwrap()
        );
        assert!(
            directory
                .file_path_on_worker(Path::new("../escape"))
                .is_err()
        );
        #[cfg(unix)]
        {
            let outside = root.path().join("outside.bin");
            lunco_storage::write_file_sync(&outside, b"outside").unwrap();
            std::os::unix::fs::symlink(outside, authored.join("escape.bin")).unwrap();
            assert!(
                directory
                    .file_path_on_worker(Path::new("escape.bin"))
                    .is_err()
            );
        }
        let cached_address = twin_uri(&authority, "parts/cached");
        assert!(matches!(
            resolve(&cached_address),
            Err(TwinRootsError::AssetResolution(
                std::io::ErrorKind::NotFound,
                _
            ))
        ));
        roots
            .replace_asset_routes(
                &authority,
                vec![
                    TwinAssetRoute::new(
                        "parts/cached",
                        TwinAssetStorage::TwinCache,
                        "parts/cached",
                    )
                    .unwrap(),
                ],
            )
            .unwrap();
        assert_eq!(
            resolve(&cached_address).unwrap().path(),
            lunco_storage::canonicalize_file_path(&cached).unwrap()
        );
        assert!(resolve(&twin_uri(&authority, "../escape")).is_err());
        roots.unregister_authority(&authority).unwrap();
        roots.register_authority("fixture", root.path()).unwrap();
        assert!(matches!(
            resolve(&address),
            Err(TwinRootsError::UnknownAuthority(_))
        ));
        assert!(
            asset_path::load_asset_path(
                &native_identifier,
                Some(&origin),
                Some(&roots),
                Some(&prepared)
            )
            .is_err()
        );
    }
}

pub mod registered_read;

/// Inventory every file below a caller-selected native source root.
///
/// Asset consumers use this instead of implementing another recursive
/// filesystem walk. The returned paths are stable and absolute on native so
/// diagnostics retain the same URI that the source-root owner supplied.
/// Traversal and identity failures are reported separately; callers admit the
/// inventory atomically while surfacing every failed path.
#[cfg(not(target_arch = "wasm32"))]
pub fn inventory_files(root: &Path) -> (Vec<std::path::PathBuf>, Vec<String>) {
    inventory_files_with(root, |_, _| true)
}

/// [`inventory_files`] with a filter over each entry's root-relative path and
/// kind; a directory the filter refuses is not entered.
#[cfg(not(target_arch = "wasm32"))]
pub fn inventory_files_with(
    root: &Path,
    include: impl Fn(&Path, Option<lunco_storage::StorageEntryKind>) -> bool,
) -> (Vec<std::path::PathBuf>, Vec<String>) {
    let mut files = Vec::new();
    let mut diagnostics = Vec::new();
    if !root.is_absolute() {
        return (
            files,
            vec![format!(
                "source root must be an admitted absolute directory: {}",
                root.display()
            )],
        );
    }
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let identity = match lunco_storage::canonicalize_file_path(&dir) {
            Ok(identity) => identity,
            Err(error) => {
                diagnostics.push(format!("cannot identify {}: {error}", dir.display()));
                continue;
            }
        };
        if !visited.insert(identity) {
            diagnostics.push(format!(
                "source directory is reachable more than once: {}",
                dir.display()
            ));
            continue;
        }
        let entries = match lunco_storage::read_directory_sync(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                diagnostics.push(format!("cannot read {}: {error}", dir.display()));
                continue;
            }
        };
        for path in entries {
            let relative = match path.strip_prefix(root) {
                Ok(relative) => relative,
                Err(error) => {
                    diagnostics.push(format!(
                        "source entry {} has no owning root: {error}",
                        path.display()
                    ));
                    continue;
                }
            };
            let kind = match lunco_storage::entry_kind_file_sync(&path) {
                Ok(kind) => kind,
                Err(lunco_storage::StorageError::Unsupported(_)) if !include(relative, None) => {
                    continue;
                }
                Err(error) => {
                    diagnostics.push(format!("cannot inspect {}: {error}", path.display()));
                    continue;
                }
            };
            if !include(relative, Some(kind)) {
                continue;
            }
            let resolved = match existing_path_within_root(root, relative) {
                Ok(Some(resolved)) => resolved,
                Ok(None) => {
                    diagnostics.push(format!("source entry disappeared: {}", path.display()));
                    continue;
                }
                Err(error) => {
                    diagnostics.push(format!("cannot resolve {}: {error}", path.display()));
                    continue;
                }
            };
            match kind {
                lunco_storage::StorageEntryKind::Directory => stack.push(path),
                lunco_storage::StorageEntryKind::File => {
                    if !visited.insert(resolved) {
                        diagnostics.push(format!(
                            "source file is reachable more than once: {}",
                            path.display()
                        ));
                        continue;
                    }
                    if path.to_str().is_none() {
                        diagnostics.push(format!(
                            "source path cannot be represented as a UTF-8 identity: {}",
                            path.display()
                        ));
                        continue;
                    }
                    files.push(path);
                }
                _ => {}
            }
        }
    }
    files.sort();
    diagnostics.sort();
    (files, diagnostics)
}
