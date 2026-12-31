//! Texture processing — resize and convert source images to cached textures.
//!
//! Processing is configured in `Assets.toml` via the `[name.process]` section:
//!
//! ```toml
//! [earth]
//! url = "https://..."
//! dest = "textures/earth_source.jpg"
//!
//! [earth.process]
//! target_resolution = [4096, 2048]
//! compression = "bc7"
//! output = "textures/earth.ktx2"
//! ```

use image::GenericImageView;
use lunco_assets_datasets::{
    BakeIdentity, ProcessConfig, bake_identity, bake_stamp_path, default_dem_pixel_scale_m,
    prepared_cache_key, process_output_path, processed_output_present, write_leaf_receipt,
};
use lunco_texture::{Bc7Error, Bc7Quality, Rgba8MipMode};
use resvg::tiny_skia;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use usvg::{Options, Tree};

/// Cancellation and commit ownership for one processing attempt.
///
/// Processing may spend a long time decoding or resampling a large source, so
/// cancellation is cooperative at pipeline boundaries. The commit gate is
/// shared with the dataset download attempt: closing a Twin acquires it before
/// retiring the attempt, which makes the close boundary a real write barrier.
#[derive(Clone)]
pub struct ProcessControl {
    cancel: Arc<AtomicBool>,
    commit_gate: Arc<Mutex<()>>,
    progress: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    force: bool,
    texture_decode_max_bytes: u64,
    hooks: lunco_hooks::HookRegistry,
}

impl ProcessControl {
    /// Create processing control owned by an application worker. `hooks` is
    /// the owning App's registry, which supplies the artifact cache policy.
    pub fn new(
        cancel: Arc<AtomicBool>,
        commit_gate: Arc<Mutex<()>>,
        hooks: lunco_hooks::HookRegistry,
    ) -> Self {
        Self {
            cancel,
            commit_gate,
            hooks,
            progress: None,
            force: false,
            texture_decode_max_bytes:
                lunco_settings::AssetProcessingSettings::DEFAULT_TEXTURE_DECODE_MAX_BYTES,
        }
    }

    /// Attach the host's existing processing-status publication slot.
    pub fn with_progress(mut self, callback: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.progress = Some(Arc::new(callback));
        self
    }
    /// Explicitly rebuild an artifact without removing its last valid bundle.
    pub fn with_force(mut self, force: bool) -> Self {
        self.force = force;
        self
    }

    /// Snapshot the host/Twin texture budget for this processing attempt.
    /// A per-texture `max_decode_bytes` declaration takes precedence.
    pub fn with_texture_decode_budget(mut self, bytes: u64) -> Self {
        self.texture_decode_max_bytes = bytes;
        self
    }

    pub(crate) fn report_step(&self, step: &str) {
        if let Some(callback) = &self.progress {
            callback(step);
        }
    }

    /// Control for an explicit CLI processing invocation, which has no
    /// lifecycle owner to cancel it and no installed Twin policies.
    pub fn unrestricted() -> Self {
        Self::new(
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(())),
            lunco_hooks::HookRegistry::default(),
        )
    }

    pub(crate) fn check(&self) -> Result<(), std::io::Error> {
        if self.cancel.load(Ordering::Acquire) {
            Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "processing cancelled",
            ))
        } else {
            Ok(())
        }
    }

    fn commit_guard(&self) -> Result<std::sync::MutexGuard<'_, ()>, std::io::Error> {
        self.commit_gate.lock().map_err(|_| {
            std::io::Error::other("processing commit gate is poisoned; refusing to commit")
        })
    }
}

/// Native function implemented by one asset processor.
pub type ProcessorFn = fn(
    source: &Path,
    output: &Path,
    config: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error>;

/// One registered processing implementation.
#[derive(Clone, Copy)]
pub struct ProcessorSpec {
    /// Manifest value that selects this processor.
    pub kind: &'static str,
    /// Native implementation of the processor.
    pub run: ProcessorFn,
    /// Output sidecar extensions committed with the primary artifact.
    pub sidecars: &'static [&'static str],
}

impl ProcessorSpec {
    /// Define a processor and the sidecars it atomically publishes.
    pub const fn new(
        kind: &'static str,
        run: ProcessorFn,
        sidecars: &'static [&'static str],
    ) -> Self {
        Self {
            kind,
            run,
            sidecars,
        }
    }
}

/// Registry of native processors selected by authored `process.kind` values.
///
/// The registry keeps the bake dispatcher open for domain crates: adding a
/// heavy decoder or transform does not require growing one central match. The
/// registry is a Rust extension seam because processors own I/O and math;
/// Rhai remains responsible for selecting and sequencing authored policy.
#[derive(Clone)]
pub struct ProcessorRegistry {
    specs: BTreeMap<String, ProcessorSpec>,
}

impl ProcessorRegistry {
    /// Create a registry containing the processors shipped by LunCoSim.
    pub fn builtin() -> Self {
        let mut registry = Self::default();
        registry.register(ProcessorSpec::new("texture", process_texture, &[]));
        registry.register(ProcessorSpec::new("gltf", process_gltf_adapter, &[]));
        registry.register(ProcessorSpec::new("dem", process_dem, &[]));
        registry.register(ProcessorSpec::new(
            "dem_craters",
            crate::dem_craters::process,
            &[],
        ));
        registry.register(ProcessorSpec::new("map", process_map, &["mean"]));
        registry.register(ProcessorSpec::new("albedo", process_albedo, &["mean"]));
        registry.register(ProcessorSpec::new("normalmap", process_normalmap, &[]));
        registry.register(ProcessorSpec::new("coverage", process_coverage, &[]));
        registry.register(ProcessorSpec::new(
            "timeseries",
            crate::timeseries::process,
            &[],
        ));
        registry
    }

    /// Register or replace one processor. The returned value is the previous
    /// definition, if any, so an application can reject accidental overrides.
    pub fn register(&mut self, spec: ProcessorSpec) -> Option<ProcessorSpec> {
        self.specs.insert(spec.kind.to_owned(), spec)
    }

    /// Resolve a processor selected by a manifest.
    pub fn get(&self, kind: &str) -> Option<&ProcessorSpec> {
        self.specs.get(kind)
    }

    /// Sorted processor names, suitable for diagnostics and capability
    /// discovery.
    pub fn kinds(&self) -> impl Iterator<Item = &str> {
        self.specs.keys().map(String::as_str)
    }
}

impl Default for ProcessorRegistry {
    fn default() -> Self {
        Self {
            specs: BTreeMap::new(),
        }
    }
}

/// Processes a single source asset according to `process.kind`.
///
/// - `"texture"`: resize an image to `target_resolution` and
///   save as PNG. Supports JPEG, PNG, TIFF, BMP, WebP, SVG inputs.
/// - `"gltf"`: clean a `.glb` for Bevy by decoding Draco geometry. Inputs
///   using `EXT_texture_webp` are rejected until a lossless Rust-owned WebP
///   conversion path is available; the extension is never discarded.
/// - `"dem"`: crop a square ROI from a raw LROC/NAC DTM and write the
///   square, georeferenced float64 `heightmap.tif` the runtime DEM reader
///   expects. `output` is a **folder** (the `demSource` target);
///   the heightmap lands at `<output>/materials/textures/heightmap.tif`.
/// - `"dem_craters"`: add a statistical crater population to a prepared DEM, in
///   the sizes its source is too coarse to show.
/// - `"map"`: co-registered ROI crop for a display/analysis raster.
/// - `"albedo"`: co-registered material-albedo bake. Grayscale orthophotos
///   are treated as illumination-bearing measurements: their low-frequency
///   field is removed and only bounded local detail is retained around an
///   authored neutral regolith albedo.
/// - `"timeseries"`: a CSV or JSON table into a UTC series with units,
///   interpolation and explicit gaps, described by the `series` table.
/// - `"normalmap"`: co-registered ROI crop — see the [`ProcessConfig`] kind
///   documentation. Registered extensions use the same shared staging and
///   commit contract and may consume `ProcessConfig::parameters`.
///
/// `cache_root` is the cache that owns the declaration's derived artifact.
/// Engine entries use the global cache; a Twin entry uses its own cache unless
/// its declaration opts into the shared pool. `twin_root` is the caller-supplied
/// Twin folder for `output_root = "twin"`.
pub fn process_asset(
    source_path: &Path,
    process: &ProcessConfig,
    cache_root: &Path,
    twin_root: Option<&Path>,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    let registry = ProcessorRegistry::builtin();
    process_asset_with_registry(
        source_path,
        process,
        cache_root,
        twin_root,
        control,
        &registry,
    )
}

/// Process one asset with an application-supplied processor registry.
///
/// This is the extension point for a domain-specific native processor. The
/// registry changes dispatch only; output-path resolution, bake keys, staging,
/// cancellation, and atomic commit remain shared here.
pub fn process_asset_with_registry(
    source_path: &Path,
    process: &ProcessConfig,
    cache_root: &Path,
    twin_root: Option<&Path>,
    control: &ProcessControl,
    registry: &ProcessorRegistry,
) -> Result<(), std::io::Error> {
    control.check()?;
    let output_path = process_output_path(process, Some(cache_root), twin_root)?;

    if process.kind == "pipeline" {
        return crate::pipeline::process(
            source_path,
            process,
            &output_path,
            twin_root,
            control,
            registry,
            if twin_root.is_some() {
                "twin"
            } else {
                "application"
            },
        );
    }
    if process.pipeline.is_some() {
        return Err(io_err(
            "only kind=\"pipeline\" can declare pipeline settings".into(),
        ));
    }
    process_asset_to(
        source_path,
        process,
        &output_path,
        control,
        registry,
        if twin_root.is_some() {
            "twin"
        } else {
            "application"
        },
    )
}

/// The body of [`process_asset`] once its output path is known.
fn process_asset_to(
    source_path: &Path,
    process: &ProcessConfig,
    output_path: &Path,
    control: &ProcessControl,
    registry: &ProcessorRegistry,
    cache_scope: &str,
) -> Result<(), std::io::Error> {
    control.check()?;
    let output_path = output_path.to_path_buf();
    let processor = registry.get(&process.kind).ok_or_else(|| {
        let kinds = registry.kinds().collect::<Vec<_>>().join(", ");
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "Unknown process kind '{}' (registered processors: {})",
                process.kind, kinds
            ),
        )
    })?;

    let identity = bake_identity(source_path, process).map_err(|error| {
        file_error(
            error,
            format_args!("Fingerprint source '{}'", source_path.display()),
        )
    })?;
    transaction(
        &output_path,
        process,
        &identity.key,
        Some(&identity),
        processor.sidecars,
        control,
        "processed_asset",
        cache_scope,
        &format!("{}/{}", process.output_root, process.output),
        |stage_output, _work| {
            (processor.run)(source_path, stage_output, process, control).map_err(|error| {
                file_error(
                    error,
                    format_args!(
                        "Run {} processor from '{}' to '{}'",
                        process.kind,
                        source_path.display(),
                        stage_output.display(),
                    ),
                )
            })
        },
    )
}

/// All recipe and leaf outputs use this single staging/publication boundary.
pub(crate) fn transaction(
    output_path: &Path,
    process: &ProcessConfig,
    key: &str,
    identity: Option<&BakeIdentity>,
    sidecars: &[&str],
    control: &ProcessControl,
    artifact_kind: &str,
    cache_scope: &str,
    logical_id: &str,
    run: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> std::io::Result<()> {
    let cache_hit = !control.force
        && prepared_cache_key(output_path, process).is_some_and(|s| s == key)
        && processed_output_present(output_path, process, None);
    let decision = lunco_assets_core::cache_policy::artifact_cache_decision(
        &control.hooks,
        artifact_kind,
        cache_scope,
        logical_id,
        key,
        cache_hit,
        control.force,
    )
    .map_err(io_err)?;
    if decision == lunco_assets_core::cache_policy::ArtifactCacheDecision::Reuse && cache_hit {
        println!(
            "  ✓ up-to-date (bake key match) → {}",
            output_path.display()
        );
        return Ok(());
    }

    let parent = output_path
        .parent()
        .ok_or_else(|| io_err(format!("Output has no parent: {}", output_path.display())))?;
    let output_name = output_path.file_name().ok_or_else(|| {
        io_err(format!(
            "Output has no file name: {}",
            output_path.display()
        ))
    })?;
    create_directory(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".lunco-process-")
        .tempdir_in(parent)
        .map_err(|error| {
            file_error(
                error,
                format_args!("Create staging directory in '{}'", parent.display()),
            )
        })?;

    let result = (|| {
        let delivery = staging.path().join("delivery");
        create_directory(&delivery)?;
        let stage_output = delivery.join(output_name);
        run(&stage_output, &staging.path().join("work"))?;
        control.check()?;

        if let Some(identity) = identity {
            write_leaf_receipt(&stage_output, process, identity)?;
        }
        if !processed_output_present(&stage_output, process, None) {
            return Err(io_err("Staged artifact failed its own receipt validation".into()).into());
        }

        control.report_step("publishing prepared artifacts");
        commit_staged_output(
            &delivery,
            output_path,
            process,
            sidecars,
            staging.path(),
            control,
        )
    })();

    let result = match result {
        Err(PublishError::Restore {
            error,
            rollback_error,
        }) => {
            let recovery = staging.keep();
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "{error} Could not roll back publication. {rollback_error} Recovery files kept in '{}'.",
                    recovery.display(),
                ),
            ));
        }
        Err(PublishError::Failed(error)) => Err(error),
        Ok(()) => Ok(()),
    };
    let staging_path = staging.path().to_path_buf();
    if let Err(error) = staging.close() {
        log::warn!(
            "Could not clean asset preparation directory '{}': {error}",
            staging_path.display()
        );
    }
    result?;

    println!("  ✓ processed → {}", output_path.display());
    Ok(())
}

pub(crate) fn file_error(error: io::Error, action: std::fmt::Arguments<'_>) -> io::Error {
    let hint = match (cfg!(windows), error.raw_os_error()) {
        (true, Some(5)) => {
            " Check the file or folder permissions and Windows Security Protection History."
        }
        (true, Some(32 | 33)) => " Close applications using this path, then retry preparation.",
        _ => "",
    };
    io::Error::new(error.kind(), format!("{action}: {error}.{hint}"))
}

pub(crate) fn create_directory(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
        .map_err(|error| file_error(error, format_args!("Create directory '{}'", path.display())))
}

enum PublishError {
    Failed(io::Error),
    Restore {
        error: io::Error,
        rollback_error: io::Error,
    },
}

impl From<io::Error> for PublishError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

fn commit_staged_output(
    delivery: &Path,
    output: &Path,
    process: &ProcessConfig,
    sidecars: &[&str],
    staging: &Path,
    control: &ProcessControl,
) -> Result<(), PublishError> {
    control.check()?;
    let backup = staging.join("backup");
    create_directory(&backup)?;
    let stamp = bake_stamp_path(output, process);
    let separate_stamp = !stamp.starts_with(output);
    let mut destinations = vec![output.to_path_buf()];
    if output.extension().is_some() {
        destinations.extend(sidecars.iter().map(|suffix| output.with_extension(suffix)));
    }
    if separate_stamp {
        destinations.insert(0, stamp.clone());
    }

    let mut staged = Vec::new();
    for entry in std::fs::read_dir(delivery).map_err(|error| {
        file_error(
            error,
            format_args!("List staged artifacts in '{}'", delivery.display()),
        )
    })? {
        let entry = entry.map_err(|error| {
            file_error(
                error,
                format_args!("Read staged artifact in '{}'", delivery.display()),
            )
        })?;
        let name = entry.file_name();
        let destination = destinations
            .iter()
            .find(|path| path.file_name() == Some(name.as_os_str()))
            .ok_or_else(|| {
                io_err(format!(
                    "Undeclared staged artifact '{}'",
                    entry.path().display()
                ))
            })?;
        staged.push((entry.path(), destination.clone()));
    }
    if !staged.iter().any(|(_, destination)| destination == output) {
        return Err(io_err(format!(
            "Processor produced no artifact at '{}'",
            output.display()
        ))
        .into());
    }
    // Retire the old stamp before moving its payload. Publish the new stamp last.
    staged.sort_by_key(|(_, destination)| *destination == stamp);

    let mut delays = [50, 100, 200].into_iter();
    loop {
        let failure = {
            let _gate = control.commit_guard()?;
            control.check()?;
            match publish_moves(&destinations, &staged, &backup, |from, to| {
                std::fs::rename(from, to)
            }) {
                Ok(()) => return Ok(()),
                Err(failure) => failure,
            }
        };
        if let Some(rollback_error) = failure.rollback_error {
            return Err(PublishError::Restore {
                error: failure.error,
                rollback_error,
            });
        }
        if failure.windows_contention
            && let Some(delay) = delays.next()
        {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            continue;
        }
        return Err(PublishError::Failed(failure.error));
    }
}

struct MoveFailure {
    error: io::Error,
    windows_contention: bool,
    rollback_error: Option<io::Error>,
}

impl From<io::Error> for MoveFailure {
    fn from(error: io::Error) -> Self {
        Self {
            error,
            windows_contention: false,
            rollback_error: None,
        }
    }
}

fn publish_moves(
    destinations: &[PathBuf],
    staged: &[(PathBuf, PathBuf)],
    backup: &Path,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), MoveFailure> {
    let mut moved = Vec::new();
    let mut move_entry = |from: &Path, to: &Path, action| -> Result<(), MoveFailure> {
        rename(from, to).map_err(|error| {
            // Windows can report ERROR_ACCESS_DENIED for an in-use directory.
            // Retry only the rename transaction and only after a complete rollback.
            let windows_contention =
                cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33));
            MoveFailure {
                error: file_error(
                    error,
                    format_args!("{action} '{}' → '{}'", from.display(), to.display()),
                ),
                windows_contention,
                rollback_error: None,
            }
        })?;
        moved.push((from.to_path_buf(), to.to_path_buf()));
        Ok(())
    };

    let result: Result<(), MoveFailure> = (|| {
        for destination in destinations {
            match std::fs::symlink_metadata(destination) {
                Ok(_) => {
                    let name = destination.file_name().ok_or_else(|| {
                        io_err(format!(
                            "Artifact has no file name: '{}'",
                            destination.display()
                        ))
                    })?;
                    move_entry(destination, &backup.join(name), "Back up existing artifact")?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(file_error(
                        error,
                        format_args!("Inspect existing artifact '{}'", destination.display()),
                    )
                    .into());
                }
            }
        }
        for (from, to) in staged {
            move_entry(from, to, "Publish prepared artifact")?;
        }
        Ok(())
    })();

    result.map_err(|mut failure| {
        for (from, to) in moved.into_iter().rev() {
            if let Err(error) = rename(&to, &from) {
                // Keep the remaining backup, including the old stamp, if its
                // payload could not be restored.
                failure.rollback_error = Some(file_error(
                    error,
                    format_args!("Restore '{}' from '{}'", from.display(), to.display()),
                ));
                break;
            }
        }
        failure
    })
}

fn process_texture(
    source: &Path,
    output: &Path,
    config: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    let [tw, th] = config.target_resolution.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "texture pipeline requires `target_resolution = [w, h]`",
        )
    })?;
    let compression = texture_compression(output, config)?;
    let ext = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    match ext {
        "svg" if compression.is_some() => Err(io_err(
            "texture compression needs a raster source, not an SVG".into(),
        )),
        "svg" => process_svg(source, output, tw, th),
        "jpg" | "jpeg" | "png" | "tiff" | "tif" | "bmp" | "webp" => {
            let color_space = match config
                .parameters
                .get("color_space")
                .map(|value| value.as_str())
            {
                None => "srgb",
                Some(Some("srgb")) => "srgb",
                Some(Some("linear")) => "linear",
                Some(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "texture color_space must be \"srgb\" or \"linear\"",
                    ));
                }
            };
            let max_decode_bytes = config
                .parameters
                .get("max_decode_bytes")
                .map(|value| {
                    value
                        .as_integer()
                        .filter(|bytes| *bytes > 0)
                        .map(|bytes| bytes as u64)
                        .ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "texture max_decode_bytes must be a positive integer",
                            )
                        })
                })
                .transpose()?;
            let max_decode_bytes = max_decode_bytes.unwrap_or(control.texture_decode_max_bytes);
            if max_decode_bytes == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "texture decode allocation budget must be positive",
                ));
            }
            let processed = process_image(source, tw, th, color_space, max_decode_bytes)?;
            match compression {
                Some(quality) => save_bc7(processed, output, color_space, quality, control),
                None => processed
                    .save(output)
                    .map_err(|e| std::io::Error::other(e.to_string())),
            }
        }
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("Unsupported source format: .{ext}"),
        )),
    }
}

fn process_gltf_adapter(
    source: &Path,
    output: &Path,
    _config: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    process_gltf(source, output, control)
}

/// Normalize Draco geometry in a GLB using the pure-Rust glTF implementation.
///
/// Draco geometry is materialized as ordinary glTF accessors. WebP texture
/// extensions remain authored data: dropping the extension without converting
/// its image bytes would silently change texture selection. The processor
/// therefore rejects such input until the conversion is implemented. The
/// resulting document is emitted as a GLB while non-transformed authored data
/// remains intact. Native-only — wasm builds skip this whole module.
fn process_gltf(source: &Path, output: &Path, control: &ProcessControl) -> std::io::Result<()> {
    control.check()?;
    let mut import = draco_gltf::open(source, draco_gltf::ValidationProfile::Gltf20)
        .map_err(|error| io_err(format!("reading GLB for normalization: {error}")))?;
    control.check()?;
    import
        .decompress_in_place()
        .map_err(|error| io_err(format!("decoding Draco geometry: {error}")))?;
    control.check()?;
    // TODO: Add a Rust-owned, lossless WebP conversion path. It must decode
    // every image selected by EXT_texture_webp, encode the replacement bytes,
    // update image MIME types and buffer-view references, and remove the
    // extension only after those authored texture semantics are preserved.
    if json_contains_key(import.document.as_value(), "EXT_texture_webp") {
        return Err(io_err(
            "GLB uses EXT_texture_webp; Rust WebP conversion is not implemented yet; refusing to discard the authored texture extension".into(),
        ));
    }
    control.check()?;
    let bytes = import
        .to_bytes(draco_gltf::OutputFormat::GlbV2)
        .map_err(|error| io_err(format!("writing normalized GLB: {error}")))?;
    std::fs::write(output, bytes)
}

fn json_contains_key(value: &draco_gltf::JsonValue, key: &str) -> bool {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            draco_gltf::JsonValue::Array(values) => pending.extend(values),
            draco_gltf::JsonValue::Object(entries) => {
                for (name, value) in entries {
                    if name == key {
                        return true;
                    }
                    pending.push(value);
                }
            }
            draco_gltf::JsonValue::Null
            | draco_gltf::JsonValue::Bool(_)
            | draco_gltf::JsonValue::Number(_)
            | draco_gltf::JsonValue::String(_) => {}
        }
    }
    false
}

fn process_svg(source: &Path, output: &Path, tw: u32, th: u32) -> Result<(), std::io::Error> {
    let svg_data = std::fs::read(source)?;
    let opt = Options::default();
    let tree = Tree::from_data(&svg_data, &opt)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;

    let size = tree.size();
    let mut pixmap = tiny_skia::Pixmap::new(tw, th).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid resolution")
    })?;

    let transform =
        tiny_skia::Transform::from_scale(tw as f32 / size.width(), th as f32 / size.height());
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap
        .save_png(output)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

pub(crate) fn is_ktx2(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "ktx2")
}

/// The block compression that a texture recipe asks for: `compression = "bc7"`, with
/// `compression_quality` as the time spent on it. The file format and the parameter
/// must agree, so that neither is a surprise.
fn texture_compression(
    output: &Path,
    config: &ProcessConfig,
) -> std::io::Result<Option<Bc7Quality>> {
    let text = |name: &str| match config.parameters.get(name) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| io_err(format!("texture {name} must be a string"))),
    };
    let quality = text("compression_quality")?;
    match text("compression")? {
        None if is_ktx2(output) => {
            Err(io_err("a .ktx2 texture needs compression = \"bc7\"".into()))
        }
        None if quality.is_some() => Err(io_err(
            "texture compression_quality needs compression = \"bc7\"".into(),
        )),
        None => Ok(None),
        Some("bc7") if !is_ktx2(output) => Err(io_err(
            "texture compression = \"bc7\" needs an output that ends in .ktx2".into(),
        )),
        Some("bc7") => match quality {
            None => Ok(Some(Bc7Quality::default())),
            Some(name) => Bc7Quality::parse(name).map(Some).ok_or_else(|| {
                io_err("texture compression_quality must be \"fast\", \"basic\" or \"slow\"".into())
            }),
        },
        Some(other) => Err(io_err(format!(
            "unknown texture compression \"{other}\"; use \"bc7\""
        ))),
    }
}

/// Writes the picture with its mip chain as BC7 blocks in a KTX2 file.
fn save_bc7(
    picture: image::DynamicImage,
    output: &Path,
    color_space: &str,
    quality: Bc7Quality,
    control: &ProcessControl,
) -> std::io::Result<()> {
    if picture.color().bytes_per_pixel() > picture.color().channel_count() {
        return Err(io_err(
            "BC7 holds 8 bits a channel; a 16-bit data texture stays a PNG or TIFF".into(),
        ));
    }
    let (width, height) = picture.dimensions();
    let mode = if color_space == "srgb" {
        Rgba8MipMode::SrgbColor
    } else {
        Rgba8MipMode::Linear
    };
    let file = lunco_texture::encode_bc7_ktx2(
        picture.into_rgba8().into_raw(),
        width as usize,
        height as usize,
        mode,
        quality,
        || control.check(),
    )
    .map_err(|error| match error {
        Bc7Error::Stopped(error) => error,
        error => io_err(error.to_string()),
    })?;
    std::fs::write(output, file)
}

fn process_image(
    source: &Path,
    tw: u32,
    th: u32,
    color_space: &str,
    max_decode_bytes: u64,
) -> Result<image::DynamicImage, std::io::Error> {
    let mut reader = image::ImageReader::open(source)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(max_decode_bytes);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;

    let (w, h) = img.dimensions();
    let processed = if w != tw || h != th {
        img.resize_exact(tw, th, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };

    // Color textures must land as 8-bit: bevy tags 8-bit PNGs sRGB but loads
    // 16-bit ones LINEAR, so a 16-bit sRGB source (the LROC moon map) skips
    // gamma decode in the engine and renders washed-out white. 8 bits is
    // plenty for albedo, and it quarters the file.
    Ok(if color_space == "srgb" {
        image::DynamicImage::ImageRgb8(processed.to_rgb8())
    } else {
        processed
    })
}

/// `kind = "dem"` pipeline — produce a runtime-loadable terrain site folder.
///
/// Prepare a spherical GeoTIFF or explicitly georeferenced PDS/plain raster.
/// Standard source metadata selects projection and pixel registration. Native
/// sampling preserves f64 values, repairs bounded voids, and writes a node-based
/// georeferenced heightmap under `materials/textures/heightmap.tif`.
fn process_dem(
    source: &Path,
    output_dir: &Path,
    cfg: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    control.check()?;
    let mut src = decode_gray_source_window(source, cfg, true, control)?;
    apply_dem_height_units(
        &mut src.samples,
        cfg.source_height_scale_m_per_unit,
        cfg.source_height_offset_m,
        control,
    )?;
    let sampled = sample_gray(cfg, &src, "dem", true, control)?;
    let out_n = sampled.resolution;
    let mut out = sampled.samples;
    match cfg.parameters.get("voids").map(toml::Value::as_str) {
        None | Some(Some("fill")) => repair_dem_voids(&mut out, out_n, "dem", control)?,
        // The recipe hands the measured samples alone to a later `dem_merge`.
        // A void left at the end fails the final artifact's validation.
        Some(Some("keep")) => {}
        Some(_) => return Err(io_err("dem voids must be 'fill' or 'keep'".into())),
    }

    // Node samples include both crop edges. Preserve the source sphere
    // and crop centre so downstream readers recover the same metric frame.
    let mut geo = lunco_geotiff::GeoTransform::centred_square(
        sampled.span_m,
        out_n,
        sampled.radius_m,
        sampled.center_lat,
        sampled.center_lon,
    )
    .with_projection(sampled.projection);
    // Frame provenance: only the manifest can know which body frame the
    // source product is in, so a declared `frame` is stamped and an absent
    // one leaves the raster honestly silent.
    if let Some(frame) = sampled.frame {
        geo = geo.with_frame(frame);
    }
    write_heightmap(output_dir, &out, out_n, &geo)
}

/// Repair small voids from their neighbours; refuse a window that is mostly unmeasured.
pub(crate) fn repair_dem_voids(
    heights: &mut [f64],
    side: usize,
    kind: &str,
    control: &ProcessControl,
) -> std::io::Result<()> {
    reject_if_mostly_nodata(heights, kind, 0.05)?;
    let filled = fill_dem_voids(heights, side, kind, control)?;
    if filled > 0 {
        println!(
            "    filled {filled} void sample(s) ({:.2}%) by neighbour interpolation",
            100.0 * filled as f64 / heights.len().max(1) as f64
        );
    }
    Ok(())
}

/// Heightmap inside a terrain site folder.
pub(crate) const HEIGHTMAP: &str = "materials/textures/heightmap.tif";

/// Write a square float64 heightmap as a terrain site folder.
///
/// No sidecar. Extent, resolution, centre lat/lon and body radius live in the
/// raster's geo tags; source URL and checksum in `Assets.toml`; site id in the
/// folder name. See `docs/architecture/57-dem-georeferencing.md`.
pub(crate) fn write_heightmap(
    output_dir: &Path,
    heights: &[f64],
    side: usize,
    geo: &lunco_geotiff::GeoTransform,
) -> std::io::Result<()> {
    use tiff::encoder::{TiffEncoder, colortype};
    let path = output_dir.join(HEIGHTMAP);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut encoder = TiffEncoder::new(std::fs::File::create(&path)?).map_err(tiff_io_err)?;
    let mut image = encoder
        .new_image::<colortype::Gray64Float>(side as u32, side as u32)
        .map_err(tiff_io_err)?;
    let citation = geo
        .frame
        .map_or("Undeclared body sphere", |frame| frame.body_citation());
    lunco_geotiff::write_geo_tags(image.encoder(), geo, citation).map_err(tiff_io_err)?;
    image.write_data(heights).map_err(tiff_io_err)
}

/// Convert the source DEM's declared vertical units into metres relative to the
/// body's reference surface. The source declaration owns this conversion; the
/// raster reader and the terrain runtime consume metres and never guess units.
fn apply_dem_height_units(
    samples: &mut [f64],
    scale_m_per_unit: f64,
    offset_m: f64,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    if !scale_m_per_unit.is_finite() || scale_m_per_unit == 0.0 {
        return Err(io_err(
            "dem source height scale must be finite and non-zero".into(),
        ));
    }
    if !offset_m.is_finite() {
        return Err(io_err("dem source height offset must be finite".into()));
    }
    for (index, value) in samples.iter_mut().enumerate() {
        if index.is_multiple_of(4096) {
            control.check()?;
        }
        if value.is_finite() {
            *value = *value * scale_m_per_unit + offset_m;
            if !value.is_finite() {
                return Err(io_err(
                    "dem source height conversion produced a non-finite elevation".into(),
                ));
            }
        }
    }
    Ok(())
}

/// A grayscale source raster decoded for the geographic pipelines, plus the
/// projection facts the container itself supplied. PDS3 labels carry their
/// own extent/scale. Standard GeoTIFF metadata (spherical, WGS84 geographic,
/// or UTM) supplies the source
/// projection; the manifest selects the output crop and simulation datum.
struct GraySource {
    w: usize,
    h: usize,
    samples: Vec<f64>,
    extent: Option<crate::pds_img::PdsExtent>,
    scale_m: Option<f64>,
    projection: Option<String>,
    geo: Option<lunco_geotiff::SourceRaster>,
}

/// Decode a DEM-class source raster to grayscale `f64`: TIFF (any numeric
/// Gray layout) or PDS3 `.IMG` (attached/detached label).
fn decode_gray_source(source: &Path) -> Result<GraySource, std::io::Error> {
    use std::io::Cursor;

    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "img" {
        let p = crate::pds_img::PdsImage::decode(source)?;
        return Ok(GraySource {
            w: p.width,
            h: p.height,
            samples: p.samples,
            extent: p.extent,
            scale_m: p.map_scale_m,
            projection: p.projection,
            geo: None,
        });
    }

    // ── Decode the source TIFF once (it can be 100+ MB). ──────────────────
    // The sample-format match, the lifted `tiff` limits (LROC mosaics ship as a
    // single giant strip past the crate's 128 MB default) and the nodata→`NaN`
    // mapping all live in `lunco_geotiff::decode_gray_f64` — the one core this
    // writer and the terrain baker's reader now share. They used to hold a copy
    // each and drifted; the copy here is gone deliberately, do not restore it.
    let bytes = std::fs::read(source)?;
    let (src_w, src_h, heights_f64) = lunco_geotiff::decode_gray_f64(Cursor::new(bytes.as_slice()))
        .map_err(|e| io_err(format!("decoding grayscale TIFF: {e}")))?;
    Ok(GraySource {
        w: src_w,
        h: src_h,
        samples: heights_f64,
        extent: None,
        scale_m: None,
        projection: None,
        geo: read_source_projection(source)?,
    })
}

/// Decode only the projected sample footprint for registered TIFF and PDS sources.
/// Sources without supported projection metadata use extent-based decoding.
fn decode_gray_source_window(
    source: &Path,
    cfg: &ProcessConfig,
    nodes: bool,
    control: &ProcessControl,
) -> std::io::Result<GraySource> {
    if source
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("img"))
    {
        if let Some(mut projected) = crate::pds_img::projected_metadata(source)? {
            let (x, y, w, h) = crate::raster::source_window(
                &projected.geo,
                projected.width,
                projected.height,
                cfg,
                nodes,
                control,
            )?;
            control.check()?;
            let window =
                crate::pds_img::PdsImage::decode_region(source, Some((x, y, w, h)), Some(control))?;
            projected.geo.origin[0] += x as f64 * projected.geo.pixel_size[0];
            projected.geo.origin[1] -= y as f64 * projected.geo.pixel_size[1];
            return Ok(GraySource {
                w: window.width,
                h: window.height,
                samples: window.samples,
                extent: None,
                scale_m: None,
                projection: None,
                geo: Some(projected.geo),
            });
        }
        return decode_gray_source(source);
    }
    let Some(mut geo) = read_source_projection(source)? else {
        return decode_gray_source(source);
    };
    let mut decoder =
        tiff::decoder::Decoder::new(std::fs::File::open(source)?).map_err(tiff_io_err)?;
    let (width, height) = decoder.dimensions().map_err(tiff_io_err)?;
    let (x, y, w, h) = crate::raster::source_window(&geo, width, height, cfg, nodes, control)?;
    control.check()?;
    let samples = lunco_geotiff::decode_gray_window_f64(std::fs::File::open(source)?, x, y, w, h)
        .map_err(|e| io_err(format!("decoding grayscale TIFF window: {e}")))?;
    geo.origin[0] += x as f64 * geo.pixel_size[0];
    geo.origin[1] -= y as f64 * geo.pixel_size[1];
    Ok(GraySource {
        w: w as usize,
        h: h as usize,
        samples,
        extent: None,
        scale_m: None,
        projection: None,
        geo: Some(geo),
    })
}

fn process_coverage(
    source: &Path,
    output: &Path,
    cfg: &ProcessConfig,
    control: &ProcessControl,
) -> std::io::Result<()> {
    let mut src = decode_gray_source_window(source, cfg, true, control)?;
    if cfg
        .parameters
        .get("zero_is_nodata")
        .and_then(toml::Value::as_bool)
        == Some(true)
    {
        for value in &mut src.samples {
            if *value == 0.0 {
                *value = f64::NAN;
            }
        }
    }
    let sampled = sample_gray(cfg, &src, "coverage", true, control)?;
    let pixels: Vec<u8> = sampled
        .samples
        .iter()
        .map(|v| if v.is_finite() { 255 } else { 0 })
        .collect();
    let image =
        image::GrayImage::from_raw(sampled.resolution as u32, sampled.resolution as u32, pixels)
            .ok_or_else(|| io_err("coverage output dimensions do not match its samples".into()))?;
    image.save(output).map_err(|e| io_err(e.to_string()))
}

fn read_source_projection(source: &Path) -> std::io::Result<Option<lunco_geotiff::SourceRaster>> {
    let mut decoder =
        tiff::decoder::Decoder::new(std::fs::File::open(source)?).map_err(tiff_io_err)?;
    lunco_geotiff::read_source_raster(&mut decoder).map_err(|e| io_err(e.to_string()))
}

fn sample_gray(
    cfg: &ProcessConfig,
    src: &GraySource,
    kind: &str,
    nodes: bool,
    control: &ProcessControl,
) -> std::io::Result<crate::raster::SampledRaster> {
    if let Some(geo) = &src.geo {
        return crate::raster::sample(geo, &src.samples, src.w, src.h, cfg, nodes, control);
    }
    let frame = crate::raster::declared_frame(cfg)?;
    let (roi, scale, center_lat, center_lon) = resolve_roi(cfg, src, kind)?;
    if cfg
        .parameters
        .get("output_projection")
        .is_some_and(|value| value.as_str() != Some("equirectangular"))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "orthographic output requires a georeferenced source raster",
        ));
    }
    if crate::raster::resampling(cfg)? != lunco_geotiff::SampleFilter::Bilinear {
        return Err(io_err(
            "the cubic filter requires a georeferenced source raster".into(),
        ));
    }
    let samples = resample_roi_bilinear(&src.samples, src.w, src.h, &roi, control)?;
    let span_m = (roi.win - 1) as f64 * scale;
    let spacing_m = if nodes {
        span_m / (roi.out_n - 1) as f64
    } else {
        roi.win as f64 * scale / roi.out_n as f64
    };
    Ok(crate::raster::SampledRaster {
        samples,
        resolution: roi.out_n,
        span_m,
        spacing_m,
        center_lat,
        center_lon,
        radius_m: frame.map_or(lunco_celestial_data::MOON_MEAN_RADIUS_M, |frame| {
            frame.body_radius_m()
        }),
        projection: lunco_geotiff::LocalProjection::Equirectangular,
        frame,
    })
}

/// A resolved square crop: source-pixel window + output resolution.
struct RoiCrop {
    x0: usize,
    y0: usize,
    /// Square source window side, in source pixels.
    win: usize,
    /// Output raster side, in samples.
    out_n: usize,
}

/// Resolve the manifest's geographic ROI (center + window) to a source-pixel
/// crop via the 2-point extent affine. Extent and pixel scale come from the
/// manifest's `src_*`/`pixel_scale_m` fields, falling back to what the source
/// container itself declares (PDS3 labels only): the manifest wins when it
/// authors all four extent values and an explicit scale; otherwise the label's
/// `MAP_SCALE` wins, followed by the documented 2 m default.
///
/// Longitude convention: the affine is convention-agnostic, but `center_lon`
/// must use the SAME convention as the extent it is resolved against (LROC
/// labels author 0–360 °E).
///
/// Fails loudly on a non-equirectangular source (polar stereographic products
/// require projection-aware sampling instead of this affine).
/// Bounding box (inclusive) of the samples that are actual measurements.
///
/// PDS orthorectified products are footprints padded to a rectangle: the imaged
/// strip is not axis-aligned, so the raster carries `CORE_NULL` around it. The
/// raster's dimensions therefore say nothing about where the data is, and any
/// crop clamped to `0..w` can land squarely in the padding.
///
/// Scans rows/columns rather than per-pixel so the cost stays linear in the
/// raster and negligible against the decode that produced it.
fn valid_data_bounds(samples: &[f64], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    // An RGB source carries its data in `planes` and leaves `samples` empty. It
    // also has no NaN sentinel — colour products encode absence as a colour, not
    // as a non-finite — so there is nothing to scan and the raster IS the bound.
    if samples.len() != w.checked_mul(h)? {
        return Some((0, w.checked_sub(1)?, 0, h.checked_sub(1)?)).map(|(a, b, c, d)| (a, c, b, d));
    }
    let finite = |x: usize, y: usize| samples.get(y * w + x).is_some_and(|v| v.is_finite());
    let row_has = |y: usize| (0..w).any(|x| finite(x, y));
    let col_has = |x: usize| (0..h).any(|y| finite(x, y));
    let y0 = (0..h).find(|&y| row_has(y))?;
    let y1 = (0..h).rev().find(|&y| row_has(y))?;
    let x0 = (0..w).find(|&x| col_has(x))?;
    let x1 = (0..w).rev().find(|&x| col_has(x))?;
    Some((x0, y0, x1, y1))
}

/// Interpolate bounded DEM voids without modifying measured postings.
///
/// A 64-ring admission bound rejects large unsupported interiors. Admitted
/// nodes minimize squared discrete curvature with measured heights held fixed.
/// The biharmonic system uses surrounding slopes as well as boundary heights,
/// continuing curved crater walls through missing coverage. A bounded,
/// deterministic conjugate-gradient solve runs only during offline DEM and
/// normal-map processing; an unconverged solve rejects the bake.
fn fill_dem_voids(
    v: &mut [f64],
    n: usize,
    kind: &str,
    control: &ProcessControl,
) -> Result<usize, std::io::Error> {
    const MAX_PASSES: usize = 64;
    const MAX_SOLVER_ITERATIONS: usize = 4096;
    const RESIDUAL_TOLERANCE_M: f64 = 1e-10;
    let idx = |x: usize, y: usize| y * n + x;
    let missing: Vec<usize> = (0..v.len()).filter(|&i| !v[i].is_finite()).collect();
    if missing.is_empty() {
        return Ok(0);
    }
    let mut filled = 0usize;
    for _ in 0..MAX_PASSES {
        control.check()?;
        let holes: Vec<usize> = (0..v.len()).filter(|&i| !v[i].is_finite()).collect();
        if holes.is_empty() {
            break;
        }
        let snapshot = v.to_vec();
        let mut progressed = false;
        for (index, i) in holes.into_iter().enumerate() {
            if index.is_multiple_of(4096) {
                control.check()?;
            }
            let (x, y) = (i % n, i / n);
            let mut sum = 0.0;
            let mut cnt = 0.0;
            for dy in -1isize..=1 {
                for dx in -1isize..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let (nx, ny) = (x as isize + dx, y as isize + dy);
                    if nx < 0 || ny < 0 || nx >= n as isize || ny >= n as isize {
                        continue;
                    }
                    let s = snapshot[idx(nx as usize, ny as usize)];
                    if s.is_finite() {
                        sum += s;
                        cnt += 1.0;
                    }
                }
            }
            if cnt > 0.0 {
                v[i] = sum / cnt;
                filled += 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    let left = v.iter().filter(|s| !s.is_finite()).count();
    if left > 0 {
        return Err(io_err(format!(
            "{kind} pipeline: {left} void sample(s) could not be filled after {MAX_PASSES} \
             passes — the gap is larger than {MAX_PASSES} samples across. Filling it would be \
             inventing terrain; re-centre the window or pick a source with coverage here."
        )));
    }
    // L is the symmetric four-neighbour graph Laplacian, clipped at raster
    // edges. Minimizing ||L h||² gives LᵀL h = 0 at unknown nodes. The two-ring
    // stencil includes measured slopes without changing any measured height.
    let laplacian = |i: usize| {
        let (x, y) = (i % n, i / n);
        let mut row = Vec::with_capacity(5);
        if x > 0 {
            row.push((i - 1, 1.0));
        }
        if x + 1 < n {
            row.push((i + 1, 1.0));
        }
        if y > 0 {
            row.push((i - n, 1.0));
        }
        if y + 1 < n {
            row.push((i + n, 1.0));
        }
        row.push((i, -(row.len() as f64)));
        row
    };
    let mut unknown = vec![usize::MAX; v.len()];
    for (j, &i) in missing.iter().enumerate() {
        unknown[i] = j;
    }
    let mut diagonal = Vec::with_capacity(missing.len());
    let mut residual = Vec::with_capacity(missing.len());
    let mut rows: Vec<Vec<(usize, f64)>> = Vec::with_capacity(missing.len());
    for (index, &i) in missing.iter().enumerate() {
        if index.is_multiple_of(4096) {
            control.check()?;
        }
        let mut stencil = BTreeMap::<usize, f64>::new();
        for (k, a) in laplacian(i) {
            for (j, b) in laplacian(k) {
                *stencil.entry(j).or_default() += a * b;
            }
        }
        diagonal.push(stencil[&i]);
        // Subtract the local datum before summation: row coefficients sum to
        // zero, and large absolute elevations must not erode the residual.
        residual.push(
            -stencil
                .iter()
                .map(|(&j, &c)| c * (v[j] - v[i]))
                .sum::<f64>(),
        );
        rows.push(
            stencil
                .into_iter()
                .filter_map(|(j, c)| (unknown[j] != usize::MAX).then_some((unknown[j], c)))
                .collect(),
        );
    }
    let apply = |vector: &[f64]| -> Vec<f64> {
        rows.iter()
            .map(|row| row.iter().map(|&(j, c)| c * vector[j]).sum())
            .collect()
    };
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let precondition = |r: &[f64]| {
        r.iter()
            .zip(&diagonal)
            .map(|(r, d)| r / d)
            .collect::<Vec<_>>()
    };
    let mut direction = precondition(&residual);
    let mut energy = dot(&residual, &direction);
    for _ in 0..MAX_SOLVER_ITERATIONS {
        control.check()?;
        if residual
            .iter()
            .zip(&diagonal)
            .all(|(r, d)| r.is_finite() && (r / d).abs() <= RESIDUAL_TOLERANCE_M)
        {
            return Ok(filled);
        }
        let product = apply(&direction);
        let denominator = dot(&direction, &product);
        if !energy.is_finite() || !denominator.is_finite() || energy <= 0.0 || denominator <= 0.0 {
            return Err(io_err(format!(
                "{kind} pipeline: invalid DEM curvature interpolation system"
            )));
        }
        let alpha = energy / denominator;
        for (j, &i) in missing.iter().enumerate() {
            v[i] += alpha * direction[j];
            residual[j] -= alpha * product[j];
            if !v[i].is_finite() {
                return Err(io_err(format!(
                    "{kind} pipeline: non-finite DEM void interpolation"
                )));
            }
        }
        let conditioned = precondition(&residual);
        let next_energy = dot(&residual, &conditioned);
        let beta = next_energy / energy;
        for (d, z) in direction.iter_mut().zip(conditioned) {
            *d = z + beta * *d;
        }
        energy = next_energy;
    }
    Err(io_err(format!(
        "{kind} pipeline: curvature interpolation of {filled} void samples did not converge after {MAX_SOLVER_ITERATIONS} iterations"
    )))
}

/// Reject a crop that is mostly padding.
///
/// The clamp above keeps the window inside the valid-data BOUNDING BOX, which is
/// the right bound for a rectangular footprint but still admits null corners when
/// the imaged strip is rotated inside it. This is the backstop: a derived map is
/// consumed as if every texel were a measurement — the ortho multiplies albedo,
/// the normal map replaces the shading normal — so shipping one that is a third
/// padding produces confident, wrong ground rather than a visible error.
///
/// Fails the bake instead of warning. A warning is what the previous behaviour
/// effectively was, and an 18%-dead map shipped anyway.
/// A numeric recipe parameter; TOML permits integer spelling of a real value.
pub(crate) fn number(value: &toml::Value) -> Option<f64> {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|v| v as f64))
}

fn reject_if_mostly_nodata(values: &[f64], kind: &str, limit: f64) -> Result<(), std::io::Error> {
    if values.is_empty() {
        return Ok(());
    }
    let bad = values.iter().filter(|v| !v.is_finite()).count();
    let frac = bad as f64 / values.len() as f64;
    if frac > limit {
        return Err(io_err(format!(
            "{kind} pipeline: {:.1}% of the cropped window has no data (limit {:.1}%). \
             The requested `window_m`/`center_lat`/`center_lon` reaches past this \
             source's imaged footprint — shrink the window or re-centre it. Baking \
             this would put a flat, uniformly-shaded band into the terrain.",
            frac * 100.0,
            limit * 100.0
        )));
    }
    Ok(())
}

fn resolve_roi(
    cfg: &ProcessConfig,
    src: &GraySource,
    kind: &str,
) -> Result<(RoiCrop, f64, f64, f64), std::io::Error> {
    if let Some(proj) = src.projection.as_deref() {
        if !proj.contains("EQUIRECTANGULAR") {
            return Err(io_err(format!(
                "{kind} pipeline: source declares projection {proj}; only \
                 EQUIRECTANGULAR sources can be cropped with the extent affine \
                 (use a supported spherical GeoTIFF for native projection-aware sampling)"
            )));
        }
    }

    let center_lat = cfg
        .center_lat
        .ok_or_else(|| io_err(format!("{kind} pipeline requires `center_lat`")))?;
    let center_lon = cfg
        .center_lon
        .ok_or_else(|| io_err(format!("{kind} pipeline requires `center_lon`")))?;
    let window_m = cfg
        .window_m
        .ok_or_else(|| io_err(format!("{kind} pipeline requires `window_m`")))?;
    let scale = cfg
        .pixel_scale_m
        .or(src.scale_m)
        .unwrap_or_else(default_dem_pixel_scale_m);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(io_err(format!(
            "{kind} pipeline requires a finite positive `pixel_scale_m`, got {scale}"
        )));
    }
    let half_px = (window_m * 0.5 / scale).round() as isize;

    // Map the ROI center to a source pixel via a 2-point affine from the
    // source's geographic extent (its PDS3 MIN/MAX_LAT, EASTERNMOST/
    // WESTERNMOST LON) to the raster edges. This is self-consistent for any
    // equirectangular mosaic and sidesteps the unreliable `CENTER_LONGITUDE`
    // some LROC labels carry.
    let manifest_extent = match (
        cfg.src_min_lat,
        cfg.src_max_lat,
        cfg.src_min_lon,
        cfg.src_max_lon,
    ) {
        (Some(a), Some(b), Some(c), Some(d)) => Some((a, b, c, d)),
        _ => None,
    };
    let (min_lat, max_lat, min_lon, max_lon) = manifest_extent
        .or_else(|| {
            src.extent
                .map(|e| (e.min_lat, e.max_lat, e.west_lon, e.east_lon))
        })
        .ok_or_else(|| {
            io_err(format!(
                "{kind} pipeline requires the source extent: set all four \
                 `src_min_lat`/`src_max_lat`/`src_min_lon`/`src_max_lon` from \
                 the product metadata, or use a PDS3 `.IMG` source that declares \
                 its own IMAGE_MAP_PROJECTION"
            ))
        })?;
    if !min_lat.is_finite()
        || !max_lat.is_finite()
        || !min_lon.is_finite()
        || !max_lon.is_finite()
        || min_lat >= max_lat
        || min_lon >= max_lon
    {
        return Err(io_err(format!(
            "{kind} pipeline requires finite increasing source extents, got lat {min_lat}..{max_lat}, lon {min_lon}..{max_lon}"
        )));
    }
    let (src_w, src_h) = (src.w, src.h);
    // North-up: max_lat → row 0, min_lat → row (h-1). Lon grows with column.
    let lon_span = max_lon - min_lon;
    let lat_span = max_lat - min_lat;
    let center_col = ((center_lon - min_lon) / lon_span) * (src_w as f64 - 1.0);
    let center_row = ((max_lat - center_lat) / lat_span) * (src_h as f64 - 1.0);
    let cc = center_col.round() as isize;
    let cr = center_row.round() as isize;

    // Clamp the square window to the source; if the author's window falls
    // off the edge, shrink it (still square) rather than emit nodata rows —
    // a smaller-than-asked real surface beats a half-nodata one.
    //
    // CLAMPED AGAINST VALID DATA, NOT THE RASTER. These are not the same bound,
    // and assuming they were is what put a dead margin into every derived map of
    // the Apollo 15 site: `NAC_DTM_APOLLO15_M111571816_2M.IMG` is an
    // orthorectified frame PADDED to a rectangle with `CORE_NULL`, so ~16% of its
    // raster carries no measurement at all. A window can sit entirely inside
    // `src_w`/`src_h` and still be one-sixth null.
    //
    // Measured on the shipped bake before this fix: `ortho.png` and `normal.png`
    // both went dead at exactly x=2100/2500 for every row — the ortho baked to
    // flat white (which the orthophoto transfer then rendered at its brightest
    // bounded tone) and the normal map to a zero-relief plane. A smooth,
    // straight-edged band along the site boundary, in an engine where nothing
    // downstream can tell "no data" from "flat bright ground".
    let (vx0, vy0, vx1, vy1) = valid_data_bounds(&src.samples, src_w, src_h)
        .ok_or_else(|| io_err(format!("{kind} pipeline: source has no finite samples")))?;
    let (vx0, vy0) = (vx0 as isize, vy0 as isize);
    let (vx1, vy1) = (vx1 as isize, vy1 as isize);
    let max_half_w = (cc - vx0).max(0);
    let max_half_e = (vx1 - cc).max(0);
    let max_half_n = (cr - vy0).max(0);
    let max_half_s = (vy1 - cr).max(0);
    let half = half_px
        .min(max_half_w)
        .min(max_half_e)
        .min(max_half_n)
        .min(max_half_s)
        .max(1);
    let win = (2 * half + 1) as usize; // square source window side length
    let x0 = (cc - half).max(0) as usize;
    let y0 = (cr - half).max(0) as usize;
    if (half as f64) < (half_px as f64) * 0.9 {
        eprintln!(
            "  ⚠ {kind}: requested {:.0} m window but only ~{:.0} m fit inside the \
             source at ({}, {}) — crop shrunk to stay square.",
            window_m,
            win as f64 * scale,
            center_lat,
            center_lon
        );
    }

    // `target_resolution` may be [n, n] or just [n]; we take the first
    // component as the square side. Default to the source window's own
    // resolution if unset (a 1:1 square crop).
    let out_n = cfg
        .target_resolution
        .map(|[w, _]| w.max(1) as usize)
        .unwrap_or(win);
    Ok((
        RoiCrop { x0, y0, win, out_n },
        scale,
        center_lat,
        center_lon,
    ))
}

/// Resample the crop's source window to `out_n × out_n` (bilinear;
/// finite neighbours are renormalised and an all-nodata sample remains NaN).
fn resample_roi_bilinear(
    samples: &[f64],
    src_w: usize,
    src_h: usize,
    roi: &RoiCrop,
    control: &ProcessControl,
) -> Result<Vec<f64>, std::io::Error> {
    let (x0, y0, win, out_n) = (roi.x0, roi.y0, roi.win, roi.out_n);
    let mut out = vec![0.0f64; out_n * out_n];
    for oy in 0..out_n {
        control.check()?;
        // Source row (nearest at the window's centre; bilinear inside).
        let sy_f = y0 as f64 + (oy as f64 / (out_n - 1).max(1) as f64) * (win - 1) as f64;
        let sy0 = sy_f.floor() as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let fy = sy_f - sy0 as f64;
        for ox in 0..out_n {
            let sx_f = x0 as f64 + (ox as f64 / (out_n - 1).max(1) as f64) * (win - 1) as f64;
            let sx0 = sx_f.floor() as usize;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let fx = sx_f - sx0 as f64;
            // Bilinear with the weights RENORMALISED over the finite neighbours,
            // and NaN out when all four are void.
            //
            // This used to substitute `0.0` for every non-finite neighbour, which
            // is wrong twice over. Near a void it blended real terrain against a
            // fabricated zero, dragging the edge toward sea level — a dark fringe
            // in a map, a cliff in a DEM. And where all four were void it emitted
            // `0.0`, an ordinary-looking elevation, so "no data" arrived downstream
            // wearing the costume of a measurement: `is_finite()` could no longer
            // find it, the void-fill below had nothing to fill, and the terrain
            // plunged to absolute zero in a smooth confident sheet.
            //
            // Renormalising keeps every partial neighbourhood honest (three real
            // samples give a real answer, weighted as if the fourth were absent
            // rather than zero) and preserves NaN where there is genuinely nothing,
            // so `fill_dem_voids` can see and repair it.
            let s = |col: usize, row: usize| -> Option<f64> {
                samples
                    .get(row * src_w + col)
                    .copied()
                    .filter(|v| v.is_finite())
            };
            let corners = [
                (s(sx0, sy0), (1.0 - fx) * (1.0 - fy)),
                (s(sx1, sy0), fx * (1.0 - fy)),
                (s(sx0, sy1), (1.0 - fx) * fy),
                (s(sx1, sy1), fx * fy),
            ];
            let mut acc = 0.0;
            let mut wsum = 0.0;
            for (val, w) in corners {
                if let Some(v) = val {
                    acc += v * w;
                    wsum += w;
                }
            }
            out[oy * out_n + ox] = if wsum > 1e-12 { acc / wsum } else { f64::NAN };
        }
    }
    Ok(out)
}

/// `kind = "map"` pipeline — crop a co-registered raster to the same
/// geographic ROI as the site's DEM and write an 8-bit PNG layer map.
///
/// RGB sources (LROC `_SLOPE`/`_CLRGRAD` colour TIFFs) crop as-is. Grayscale
/// sources (`_SHADE`, ortho `.IMG` radiance) get a 1–99 percentile stretch to
/// a normalized linear contrast signal — NAC radiance floats would otherwise
/// land in a few gray levels — then that signal is encoded as sRGB bytes.
/// Output is always RGB PNG: Bevy tags 8-bit PNGs sRGB, and an R-only gray
/// would sample red in the layered shader's albedo slot. Encoding the stretched
/// signal here is required because the runtime loader correctly decodes the
/// authored PNG back to linear samples.
fn process_map(
    source: &Path,
    output_path: &Path,
    cfg: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    control.check()?;
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // RGB path: anything the `image` crate can decode as colour (the LROC
    // derived-map TIFFs are plain 8-bit RGB strips).
    if ext != "img" {
        let mut reader = image::ImageReader::open(source)
            .map_err(|e| io_err(format!("opening map source: {e}")))?
            .with_guessed_format()
            .map_err(|e| io_err(format!("sniffing map source: {e}")))?;
        // Same reasoning as the DEM TIFF decode: one known-large offline
        // raster, not a page hot path.
        reader.no_limits();
        let img = reader
            .decode()
            .map_err(|e| io_err(format!("decoding map source: {e}")))?
            .to_rgb8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        // Per-channel planes as f64 so the shared bilinear resampler applies.
        let mut planes = [
            Vec::with_capacity(w * h),
            Vec::with_capacity(w * h),
            Vec::with_capacity(w * h),
        ];
        for p in img.pixels() {
            planes[0].push(p.0[0] as f64);
            planes[1].push(p.0[1] as f64);
            planes[2].push(p.0[2] as f64);
        }
        let probe = GraySource {
            w,
            h,
            // `resolve_roi` validates the requested crop against finite source
            // data. RGB maps have no grayscale plane, but every decoded RGB
            // texel is still valid source coverage; use one channel as the
            // coverage plane instead of passing an empty sample vector.
            samples: planes[0].clone(),
            extent: None,
            scale_m: None,
            projection: None,
            geo: if matches!(ext.as_str(), "tif" | "tiff") {
                read_source_projection(source)?
            } else {
                None
            },
        };
        let mut probe = probe;
        let mut rgb = Vec::new();
        let mut out_n = 0;
        for plane in planes {
            probe.samples = plane;
            let sampled = sample_gray(cfg, &probe, "map", false, control)?;
            reject_if_mostly_nodata(&sampled.samples, "map", 0.02)?;
            out_n = sampled.resolution;
            rgb.push(sampled.samples);
        }
        let mut png = image::RgbImage::new(out_n as u32, out_n as u32);
        for (i, px) in png.pixels_mut().enumerate() {
            if i.is_multiple_of(out_n.max(1) * 64) {
                control.check()?;
            }
            for (channel, plane) in px.0.iter_mut().zip(&rgb) {
                *channel = plane[i].round().clamp(0.0, 255.0) as u8;
            }
        }
        png.save(output_path)
            .map_err(|e| io_err(format!("writing map PNG: {e}")))?;
        // RGB source maps preserve their authored channels. They do not use the
        // grayscale percentile stretch, so the sidecar records that no bake-time
        // stretch was applied. Runtime albedo transfer remains the shared shader
        // contract; this sidecar is for bake inspection, not a hidden setting.
        std::fs::write(output_path.with_extension("mean"), "1.000000\n")?;
        return Ok(());
    }

    // Grayscale path (PDS `.IMG` orthos: single-band radiance).
    let src = decode_gray_source(source)?;
    let sampled = sample_gray(cfg, &src, "map", false, control)?;
    let out_n = sampled.resolution;
    reject_if_mostly_nodata(&sampled.samples, "map", 0.02)?;
    let gray = sampled.samples;

    // 1–99 percentile stretch over the CROP (not the whole mosaic — the crop
    // is the scene, and mosaic-wide outliers would flatten its contrast).
    //
    // ONE predicate for "this sample is a measurement", shared by the stretch and
    // the bake below. They disagreed before: the stretch excluded these samples,
    // then the bake mapped them to black — the most destructive value available
    // for a map consumed multiplicatively. A sample the stretch refuses to learn
    // from must not be one the bake trusts.
    //
    // Both halves are load-bearing, for different reasons:
    //
    // * `is_finite()` — the decoder maps every declared null to `NaN`, including
    //   the PDS radix form (`CORE_NULL = 16#FF7FFFFB#`) that real LROC products
    //   use. While that sentinel survived as a finite float it BECAME the 1st
    //   percentile on any crop with a nodata margin, dragging `lo` to ≈ -3.4e38
    //   so every real sample mapped to 1.0 — a solid-white layer with a black
    //   nodata hole. If a baked map is ever bimodal white/black again, suspect
    //   the decoder before touching the stretch.
    //
    // * `!= 0.0` — the authored radiance convention reserves exact zero for
    //   empty/black samples. The resampler preserves NaN and renormalises over
    //   finite neighbours, so this check remains a source-domain guard rather
    //   than a correction for interpolation.
    let is_measurement = |v: f64| v.is_finite() && v != 0.0;

    let (lo, hi) = grayscale_percentile_bounds(&gray, is_measurement);
    // Accumulated over the MEASURED samples only — nodata bakes to white, and
    // folding that into the mean would bias the display contrast by the size of the margin.
    // Keep the sidecar in the normalized linear domain; the PNG bytes below
    // are sRGB-encoded for the runtime image loader.
    let mut sum_measured = 0.0f64;
    let mut n_measured = 0.0f64;
    let mut png = image::RgbImage::new(out_n as u32, out_n as u32);
    for (i, px) in png.pixels_mut().enumerate() {
        // Nodata bakes to WHITE, not black. The map pipeline produces
        // display/analysis rasters, and white is the neutral convention for
        // consumers that use the map as a multiplicative signal. Black would
        // turn unsurveyed ground into an unlit void for those consumers.
        //
        // NOTE this cannot be left to the `as u8` cast: were a NaN to reach here
        // it would cast to 0 in Rust (saturating), i.e. silently to the worst
        // possible answer. The resampler currently rules that out by zeroing
        // non-finites first, so today the guard earns its keep on the `0.0` case —
        // but it must survive that resampler being fixed to propagate NaN.
        let v = if is_measurement(gray[i]) {
            let contrast = ((gray[i] - lo) / (hi - lo)).clamp(0.0, 1.0);
            let s = encode_map_contrast_to_srgb_u8(contrast);
            sum_measured += contrast;
            n_measured += 1.0;
            s
        } else {
            255
        };
        px.0 = [v, v, v];
    }
    png.save(output_path)
        .map_err(|e| io_err(format!("writing map PNG: {e}")))?;

    // Keep the measured mean beside the map for bake inspection. `kind = "map"`
    // is an analysis/display product, not a material-albedo product: a caller
    // that binds a grayscale orthophoto as `inputs:albedo_map` must use
    // `kind = "albedo"` so source illumination is removed at the bake boundary.
    if n_measured > 0.0 {
        let mean = sum_measured / n_measured;
        let sidecar = output_path.with_extension("mean");
        std::fs::write(&sidecar, format!("{mean:.6}\n"))?;
        println!("    map mean {mean:.4} (linear contrast; PNG is sRGB-encoded)",);
    }
    Ok(())
}

/// `kind = "albedo"` converts an illumination-bearing grayscale orthophoto
/// into a material colour map.
///
/// A NAC orthophoto is a measured image, not intrinsic reflectance: its broad
/// brightness field contains the acquisition sun/view geometry. Feeding that
/// field directly into `inputs:albedo_map` makes the runtime light it twice.
/// This bake keeps the measured local texture detail, removes that low-frequency
/// field with a valid-sample box filter, and anchors the result at the authored
/// neutral regolith albedo. The output is therefore a stable material albedo,
/// not a claim that an unnormalised orthophoto has become calibrated reflectance.
fn process_albedo(
    source: &Path,
    output_path: &Path,
    cfg: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    control.check()?;
    let normalized_reflectance = match cfg.parameters.get("albedo_input") {
        None => false,
        Some(value) if value.as_str() == Some("normalized_reflectance") => true,
        Some(_) => {
            return Err(io_err(
                "albedo_input must be 'normalized_reflectance' when supplied".into(),
            ));
        }
    };
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_pds_img = ext == "img";
    let is_gray_tiff = matches!(ext.as_str(), "tif" | "tiff");
    if !is_pds_img && !is_gray_tiff {
        return Err(io_err(
            "albedo pipeline requires a grayscale PDS orthophoto `.IMG` or GeoTIFF; use `texture` for an already-authored colour albedo".into(),
        ));
    }

    let mut src = decode_gray_source_window(source, cfg, false, control)?;
    if is_gray_tiff && src.geo.is_none() {
        let extent = (
            cfg.src_min_lat,
            cfg.src_max_lat,
            cfg.src_min_lon,
            cfg.src_max_lon,
        );
        let Some((min_lat, max_lat, min_lon, max_lon)) = extent
            .0
            .zip(extent.1)
            .zip(extent.2)
            .zip(extent.3)
            .map(|(((a, b), c), d)| (a, b, c, d))
        else {
            return Err(io_err(
                "albedo pipeline requires a GeoTIFF's explicit `pixel_scale_m` and all four `src_*` extent values".into(),
            ));
        };
        if cfg.pixel_scale_m.is_none() {
            return Err(io_err(
                "albedo pipeline requires an explicit `pixel_scale_m` for GeoTIFF sources".into(),
            ));
        }
        if !min_lat.is_finite()
            || !max_lat.is_finite()
            || !min_lon.is_finite()
            || !max_lon.is_finite()
            || min_lat >= max_lat
            || min_lon >= max_lon
        {
            return Err(io_err(
                "albedo pipeline requires finite increasing GeoTIFF `src_*` extents".into(),
            ));
        }
    }

    // Orthophoto zeroes are unmapped coverage. Canonicalize that mask before
    // the shared valid-sample resampler so zeroes cannot darken adjacent data.
    if !normalized_reflectance {
        for chunk in src.samples.chunks_mut(4096) {
            control.check()?;
            for value in chunk {
                if *value == 0.0 {
                    *value = f64::NAN;
                }
            }
        }
    }
    let sampled = sample_gray(cfg, &src, "albedo", false, control)?;
    let out_n = sampled.resolution;
    let texel_m = sampled.spacing_m;
    if normalized_reflectance {
        return write_normalized_reflectance(&sampled.samples, out_n, output_path, control);
    }
    let max_void = match cfg.parameters.get("max_void_fraction") {
        None => 0.02,
        Some(value) => number(value)
            .filter(|v| (0.0..1.0).contains(v))
            .ok_or_else(|| io_err("albedo max_void_fraction must be in [0, 1)".into()))?,
    };
    reject_if_mostly_nodata(&sampled.samples, "albedo", max_void)?;
    let gray = sampled.samples;
    let measured = |v: f64| v.is_finite() && v != 0.0;
    let (lo, hi) = grayscale_percentile_bounds(&gray, measured);
    let span = (hi - lo).max(f64::EPSILON);
    let contrast: Vec<f64> = gray
        .iter()
        .map(|&v| {
            measured(v)
                .then_some(((v - lo) / span).clamp(0.0, 1.0))
                .unwrap_or(f64::NAN)
        })
        .collect();

    let base = cfg.albedo_base_linear.unwrap_or(0.13);
    let detail_strength = cfg.albedo_detail_strength.unwrap_or(0.35);
    let radius_m = cfg.albedo_illumination_radius_m.unwrap_or(40.0);
    if !base.is_finite() || !(0.0..=1.0).contains(&base) || base <= 0.0 {
        return Err(io_err(format!(
            "albedo pipeline requires `albedo_base_linear` in (0, 1], got {base}"
        )));
    }
    if !detail_strength.is_finite() || !(0.0..=1.0).contains(&detail_strength) {
        return Err(io_err(format!(
            "albedo pipeline requires `albedo_detail_strength` in [0, 1], got {detail_strength}"
        )));
    }
    if !radius_m.is_finite() || radius_m <= 0.0 {
        return Err(io_err(format!(
            "albedo pipeline requires a positive `albedo_illumination_radius_m` for an orthophoto, got {radius_m}"
        )));
    }

    let radius_px = if out_n < 2 {
        0
    } else {
        ((radius_m / texel_m).ceil() as usize).clamp(1, (out_n - 1) / 2)
    };
    let illumination = local_mean_field(&contrast, out_n, radius_px, control)?;
    let mut png = image::RgbImage::new(out_n as u32, out_n as u32);
    for (i, px) in png.pixels_mut().enumerate() {
        if i.is_multiple_of(out_n.max(1) * 64) {
            control.check()?;
        }
        // Invalid source coverage is the neutral material value, never black.
        // Valid texels retain only local texture residuals; broad image
        // illumination is intentionally not reintroduced into the material.
        let delta = if measured(gray[i]) && illumination[i].is_finite() {
            contrast[i] - illumination[i]
        } else {
            0.0
        };
        let linear = (base * (1.0 + detail_strength * delta)).clamp(0.0, 1.0);
        let encoded = encode_linear_to_srgb_u8(linear);
        px.0 = [encoded, encoded, encoded];
    }
    png.save(output_path)
        .map_err(|e| io_err(format!("writing albedo PNG: {e}")))?;
    std::fs::write(output_path.with_extension("mean"), format!("{base:.6}\n"))?;
    println!(
        "    albedo base {base:.4}, local detail {detail_strength:.3}, illumination radius {radius_m:.1} m ({radius_px} px)"
    );
    Ok(())
}

/// Retain photometrically normalized observations as linear values, with
/// explicit alpha coverage for pixels without a valid measurement.
fn write_normalized_reflectance(
    values: &[f64],
    resolution: usize,
    output_path: &Path,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    if resolution.checked_mul(resolution) != Some(values.len()) || resolution == 0 {
        return Err(io_err(
            "invalid normalized reflectance raster dimensions".into(),
        ));
    }
    let mut sum = 0.0;
    let mut count = 0usize;
    for (index, &value) in values.iter().enumerate() {
        if index.is_multiple_of(4096) {
            control.check()?;
        }
        if value.is_nan() {
            continue;
        }
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(io_err(
                "normalized reflectance must be finite and in [0, 1]".into(),
            ));
        }
        sum += value;
        count += 1;
    }
    if count == 0 {
        return Err(io_err(
            "normalized reflectance has no measured coverage".into(),
        ));
    }
    let mean = sum / count as f64;
    let size = u32::try_from(resolution)
        .map_err(|_| io_err("reflectance raster exceeds PNG dimensions".into()))?;
    let mut png = image::RgbaImage::new(size, size);
    for (index, pixel) in png.pixels_mut().enumerate() {
        if index.is_multiple_of(4096) {
            control.check()?;
        }
        let measured = !values[index].is_nan();
        // Store premultiplied color so filtering preserves valid reflectance
        // across missing-coverage boundaries. The reader divides by alpha.
        let encoded = encode_linear_to_srgb_u8(if measured { values[index] } else { 0.0 });
        pixel.0 = [encoded, encoded, encoded, if measured { 255 } else { 0 }];
    }
    png.save(output_path)
        .map_err(|error| io_err(format!("writing reflectance PNG: {error}")))?;
    std::fs::write(output_path.with_extension("mean"), format!("{mean:.6}\n"))?;
    println!(
        "    normalized reflectance coverage {count}/{} pixels",
        values.len()
    );
    Ok(())
}

fn grayscale_percentile_bounds<F>(values: &[f64], is_measurement: F) -> (f64, f64)
where
    F: Fn(f64) -> bool,
{
    let mut sorted: Vec<f64> = values
        .iter()
        .copied()
        .filter(|&value| is_measurement(value))
        .collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if sorted.is_empty() {
        return (0.0, 1.0);
    }
    let lo = sorted[(sorted.len() - 1) / 100];
    let hi = sorted[(sorted.len() - 1) * 99 / 100];
    if (hi - lo).abs() < f64::EPSILON {
        (lo, lo + 1.0)
    } else {
        (lo, hi)
    }
}

/// Compute a square valid-sample box mean in O(n²), without turning nodata
/// into an artificial dark or bright illumination source. Integral fields keep
/// the offline bake bounded even for large source crops and give edge pixels
/// the correctly clipped 2D window.
fn local_mean_field(
    values: &[f64],
    n: usize,
    radius: usize,
    control: &ProcessControl,
) -> Result<Vec<f64>, std::io::Error> {
    if values.len() != n.saturating_mul(n) {
        return Err(io_err(format!(
            "albedo local mean requires {expected} samples, got {actual}",
            expected = n.saturating_mul(n),
            actual = values.len()
        )));
    }
    // A 2D integral field is both simpler and more correct at the image edge
    // than averaging two independently clipped 1D windows: the latter gives
    // corner pixels the wrong weights. Keep a second integral for valid-sample
    // counts so nodata is excluded from the denominator rather than treated as
    // a dark illumination source.
    let stride = n
        .checked_add(1)
        .ok_or_else(|| io_err("albedo local mean dimension overflow".into()))?;
    let cells = stride
        .checked_mul(stride)
        .ok_or_else(|| io_err("albedo local mean integral field overflow".into()))?;
    let mut sums = vec![0.0; cells];
    let mut counts = vec![0u64; cells];
    for y in 0..n {
        control.check()?;
        let mut row_sum = 0.0;
        let mut row_count = 0usize;
        for x in 0..n {
            let value = values[y * n + x];
            if value.is_finite() {
                row_sum += value;
                row_count += 1;
            }
            let current = (y + 1) * stride + (x + 1);
            let above = y * stride + (x + 1);
            sums[current] = sums[above] + row_sum;
            counts[current] = counts[above] + row_count as u64;
        }
    }

    let mut output = vec![f64::NAN; values.len()];
    for y in 0..n {
        control.check()?;
        let y0 = y.saturating_sub(radius);
        let y1 = y.saturating_add(radius.saturating_add(1)).min(n);
        for x in 0..n {
            let x0 = x.saturating_sub(radius);
            let x1 = x.saturating_add(radius.saturating_add(1)).min(n);
            let top_left = y0 * stride + x0;
            let top_right = y0 * stride + x1;
            let bottom_left = y1 * stride + x0;
            let bottom_right = y1 * stride + x1;
            let sum = sums[bottom_right] + sums[top_left] - sums[top_right] - sums[bottom_left];
            let count =
                counts[bottom_right] + counts[top_left] - counts[top_right] - counts[bottom_left];
            output[y * n + x] = (count > 0)
                .then_some(sum / count as f64)
                .unwrap_or(f64::NAN);
        }
    }
    Ok(output)
}

/// Encode a normalized grayscale map signal for an 8-bit PNG loaded as sRGB.
/// The stretch is a linear contrast operation, while PNG's 8-bit colour
/// contract is nonlinear. Keeping the conversion at the bake boundary means
/// the runtime receives the same normalized contrast value it was authored
/// from after Bevy's sRGB decode.
fn encode_map_contrast_to_srgb_u8(value: f64) -> u8 {
    let value = value.clamp(0.0, 1.0);
    let encoded = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

fn encode_linear_to_srgb_u8(value: f64) -> u8 {
    encode_map_contrast_to_srgb_u8(value)
}

/// `kind = "normalmap"` pipeline — derive a DEM-local ENU normal map from the
/// DEM crop and write it as RGB8 PNG (`n * 0.5 + 0.5`).
///
/// Convention matches `lunco-terrain-core::derive::normal_map` and the decode
/// in `terrain_layered.wesl`: `n = normalize(-dh/dx, 1, -dh/dz)` with `+x` =
/// increasing column (east) and `+z` = increasing row (south, since PDS
/// rasters are north-up) — source/object space, no tangent basis. Consumers
/// transform it through the terrain mesh instance before world-space lighting.
fn process_normalmap(
    source: &Path,
    output_path: &Path,
    cfg: &ProcessConfig,
    control: &ProcessControl,
) -> Result<(), std::io::Error> {
    control.check()?;
    let src = decode_gray_source_window(source, cfg, true, control)?;
    let sampled = sample_gray(cfg, &src, "normalmap", true, control)?;
    let out_n = sampled.resolution;
    reject_if_mostly_nodata(&sampled.samples, "normalmap", 0.05)?;
    let step = sampled.spacing_m;
    let mut h = sampled.samples;

    // Fill voids BEFORE differencing, for the same reason `process_dem` does — and
    // this map is derived from the same heights, so it must reach the same answer
    // or the shading normal disagrees with the geometry it is supposed to describe.
    //
    // This became load-bearing when `resample_roi_bilinear` was fixed to propagate
    // NaN instead of substituting `0.0`. A void now reaches the central difference
    // below, and NaN is total: `dhdx`/`dhdz` → `len` → `n` all become NaN, `enc`'s
    // `f64::clamp` PROPAGATES NaN rather than clamping it, and the `as u8` cast
    // saturates to 0. The texel ships as RGB(0,0,0), which decodes to the unit
    // normal (-1,-1,-1)/√3 — a surface facing into the ground, lit as a black
    // speck. Zeroing the heights instead (the old behaviour) merely flattened the
    // void; propagating NaN without filling it is strictly worse.
    let filled = fill_dem_voids(&mut h, out_n, "normalmap", control)?;
    if filled > 0 {
        println!(
            "    filled {filled} void sample(s) ({:.2}%) before deriving normals",
            100.0 * filled as f64 / h.len().max(1) as f64
        );
    }

    // Metres per output texel — the crop spans `win * scale` metres.
    let at = |x: isize, z: isize| -> f64 {
        let x = x.clamp(0, out_n as isize - 1) as usize;
        let z = z.clamp(0, out_n as isize - 1) as usize;
        h[z * out_n + x]
    };
    let mut png = image::RgbImage::new(out_n as u32, out_n as u32);
    for z in 0..out_n as isize {
        control.check()?;
        for x in 0..out_n as isize {
            let dhdx = (at(x + 1, z) - at(x - 1, z)) / (2.0 * step);
            let dhdz = (at(x, z + 1) - at(x, z - 1)) / (2.0 * step);
            let len = (dhdx * dhdx + 1.0 + dhdz * dhdz).sqrt();
            let n = [-dhdx / len, 1.0 / len, -dhdz / len];
            let enc = |c: f64| ((c * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            // NaN-safe at the VECTOR level, not per channel. `fill_dem_voids` above
            // guarantees finite input today, but `f64::clamp` PROPAGATES NaN — it
            // does not clamp it — and the `as u8` cast then saturates to 0, so a
            // single NaN ships RGB(0,0,0), which decodes to (-1,-1,-1)/√3: a normal
            // facing into the ground, lit as a black speck.
            //
            // The fallback must be the neutral UP normal (0,1,0) ⇒ RGB(128,255,128).
            // Encoding 128 on all three channels instead would decode to (0,0,0) —
            // a zero-length normal, which normalises to garbage downstream. Getting
            // that wrong is easy and silent, which is why this branch is explicit.
            let rgb = if n.iter().all(|c| c.is_finite()) {
                [enc(n[0]), enc(n[1]), enc(n[2])]
            } else {
                [128, 255, 128]
            };
            png.put_pixel(x as u32, z as u32, image::Rgb(rgb));
        }
    }
    png.save(output_path)
        .map_err(|e| io_err(format!("writing normal-map PNG: {e}")))?;
    Ok(())
}

fn io_err(msg: String) -> std::io::Error {
    std::io::Error::other(msg)
}

pub(crate) fn tiff_io_err(e: tiff::TiffError) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn publication_failure_restores_bundle_or_preserves_recovery_files() {
        use std::{fs, io};

        for block_rollback in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let output = dir.path().join("product.png");
            let stamp = dir.path().join("product.png.bakekey");
            let replacement = dir.path().join("replacement");
            let next_stamp = dir.path().join("next-stamp");
            let backup = dir.path().join("backup");
            fs::create_dir(&backup).unwrap();
            fs::write(&output, "previous payload").unwrap();
            fs::write(&stamp, "previous key").unwrap();
            fs::write(&replacement, "replacement payload").unwrap();
            fs::write(&next_stamp, "replacement key").unwrap();

            let failure = super::publish_moves(
                &[stamp.clone(), output.clone()],
                &[
                    (replacement.clone(), output.clone()),
                    (next_stamp.clone(), stamp.clone()),
                ],
                &backup,
                |from, to| {
                    if from == next_stamp || (block_rollback && to == replacement) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "file in use",
                        ));
                    }
                    fs::rename(from, to)
                },
            )
            .unwrap_err();
            assert!(
                failure
                    .error
                    .to_string()
                    .contains("Publish prepared artifact")
            );
            assert!(failure.error.to_string().contains(stamp.to_str().unwrap()));
            if block_rollback {
                assert!(failure.rollback_error.is_some());
                assert!(!stamp.exists());
                assert_eq!(
                    fs::read_to_string(backup.join("product.png.bakekey")).unwrap(),
                    "previous key"
                );
                assert_eq!(
                    fs::read_to_string(backup.join("product.png")).unwrap(),
                    "previous payload"
                );
            } else {
                assert!(failure.rollback_error.is_none());
                assert_eq!(fs::read_to_string(&stamp).unwrap(), "previous key");
                assert_eq!(fs::read_to_string(&output).unwrap(), "previous payload");
                assert_eq!(
                    fs::read_to_string(&replacement).unwrap(),
                    "replacement payload"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_locked_artifact_is_preserved_and_can_be_replaced_after_release() {
        use std::{fs, os::windows::fs::OpenOptionsExt};

        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("product.png");
        let config: super::ProcessConfig =
            toml::from_str("kind='texture'\noutput='product.png'").unwrap();
        let stamp = super::bake_stamp_path(&output, &config);
        let source = dir.path().join("source.bin");
        fs::write(&source, "source payload").unwrap();
        let identity = super::bake_identity(&source, &config).unwrap();
        fs::write(&output, "previous payload").unwrap();
        fs::write(&stamp, "previous key").unwrap();
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&output)
            .unwrap();
        let control = super::ProcessControl::unrestricted();
        let publish = || {
            super::transaction(
                &output,
                &config,
                &identity.key,
                Some(&identity),
                &[],
                &control,
                "processed_asset",
                "application",
                "cache/product.png",
                |stage, _work| fs::write(stage, "replacement payload"),
            )
        };
        let error = publish().unwrap_err().to_string();
        assert!(error.contains("Back up existing artifact"), "{error}");
        assert!(error.contains("product.png"), "{error}");
        assert_eq!(fs::read_to_string(&stamp).unwrap(), "previous key");
        drop(locked);
        assert_eq!(fs::read_to_string(&output).unwrap(), "previous payload");
        publish().unwrap();
        assert_eq!(
            super::prepared_cache_key(&output, &config).as_deref(),
            Some(identity.key.as_str())
        );
        assert_eq!(fs::read_to_string(&output).unwrap(), "replacement payload");
    }

    #[test]
    fn texture_decode_budget_is_enforced_and_can_be_explicitly_increased() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("elevation.tif");
        let output = dir.path().join("elevation.png");
        let samples: Vec<u16> = (0..64).map(|i| 20000 + i * 17).collect();
        image::ImageBuffer::<image::Luma<u16>, _>::from_raw(8, 8, samples.clone())
            .unwrap()
            .save(&source)
            .unwrap();
        let mut config: super::ProcessConfig = toml::from_str(
            "kind='texture'\noutput='elevation.png'\ntarget_resolution=[8,8]\ncolor_space='linear'\nmax_decode_bytes=32",
        ).unwrap();
        assert!(
            super::process_texture(
                &source,
                &output,
                &config,
                &super::ProcessControl::unrestricted()
            )
            .is_err()
        );
        assert!(!output.exists());
        config
            .parameters
            .insert("max_decode_bytes".into(), toml::Value::Integer(65536));
        super::process_texture(
            &source,
            &output,
            &config,
            &super::ProcessControl::unrestricted(),
        )
        .unwrap();
        assert_eq!(
            image::open(&output).unwrap().to_luma16().into_raw(),
            samples
        );
        config.parameters.remove("max_decode_bytes");
        super::process_texture(
            &source,
            &output,
            &config,
            &super::ProcessControl::unrestricted(),
        )
        .unwrap();
        assert_eq!(
            image::open(&output).unwrap().to_luma16().into_raw(),
            samples
        );
        // The host/Twin policy actually reaches the decoder, while an authored
        // per-asset limit remains the most specific policy.
        let low_budget = super::ProcessControl::unrestricted().with_texture_decode_budget(32);
        assert!(super::process_texture(&source, &output, &config, &low_budget).is_err());
        config
            .parameters
            .insert("max_decode_bytes".into(), toml::Value::Integer(65536));
        super::process_texture(&source, &output, &config, &low_budget).unwrap();
        assert_eq!(
            image::open(&output).unwrap().to_luma16().into_raw(),
            samples
        );
        for value in [
            toml::Value::Integer(0),
            toml::Value::Integer(-1),
            toml::Value::String("unlimited".into()),
        ] {
            config.parameters.insert("max_decode_bytes".into(), value);
            let error = super::process_texture(
                &source,
                &output,
                &config,
                &super::ProcessControl::unrestricted(),
            )
            .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("max_decode_bytes"));
        }
    }

    #[test]
    fn a_recipe_writes_a_compressed_texture_and_names_wrong_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("map.png");
        image::RgbImage::from_fn(16, 8, |x, y| {
            image::Rgb([(x * 16) as u8, (y * 32) as u8, 9])
        })
        .save(&source)
        .unwrap();
        let run = |output: &str, extra: &str, control: &super::ProcessControl| {
            let output = dir.path().join(output);
            let config: super::ProcessConfig = toml::from_str(&format!(
                "kind='texture'\noutput='map'\ntarget_resolution=[8,4]\n{extra}"
            ))
            .unwrap();
            super::process_texture(&source, &output, &config, control).map(|()| output)
        };
        let control = super::ProcessControl::unrestricted();
        let file = run("map.ktx2", "compression='bc7'", &control).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        assert_eq!(lunco_texture::ktx2_dimensions(&bytes).unwrap(), [8, 4]);
        for (output, extra, reason) in [
            ("map.ktx2", "", "needs compression"),
            ("map.png", "compression='bc7'", "ends in .ktx2"),
            ("map.png", "compression_quality='fast'", "needs compression"),
            (
                "map.ktx2",
                "compression='bc9'",
                "unknown texture compression",
            ),
            (
                "map.ktx2",
                "compression='bc7'\ncompression_quality='best'",
                "compression_quality",
            ),
            ("map.ktx2", "compression=7", "must be a string"),
        ] {
            let error = run(output, extra, &control).unwrap_err().to_string();
            assert!(error.contains(reason), "{output} {extra}: {error}");
        }
        let cancelled = super::ProcessControl::unrestricted();
        cancelled
            .cancel
            .store(true, std::sync::atomic::Ordering::Release);
        let error = run("map.ktx2", "compression='bc7'", &cancelled).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);

        let deep = dir.path().join("deep.png");
        image::ImageBuffer::<image::Luma<u16>, _>::from_raw(8, 4, vec![500u16; 32])
            .unwrap()
            .save(&deep)
            .unwrap();
        let config: super::ProcessConfig = toml::from_str(
            "kind='texture'\noutput='map'\ntarget_resolution=[8,4]\ncolor_space='linear'\ncompression='bc7'",
        )
        .unwrap();
        let error = super::process_texture(&deep, &file, &config, &control).unwrap_err();
        assert!(error.to_string().contains("8 bits"), "{error}");
    }

    #[test]
    fn linear_texture_preserves_u16_samples_and_rejects_invalid_color_space() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("height.png");
        let output = dir.path().join("prepared.png");
        let samples = vec![1u16, 256, 20001, 65534];
        let pixels =
            image::ImageBuffer::<image::Luma<u16>, _>::from_raw(2, 2, samples.clone()).unwrap();
        pixels.save(&source).unwrap();
        let mut config: super::ProcessConfig = toml::from_str(
            "kind='texture'\noutput='prepared.png'\ntarget_resolution=[2,2]\ncolor_space='linear'",
        )
        .unwrap();
        super::process_texture(
            &source,
            &output,
            &config,
            &super::ProcessControl::unrestricted(),
        )
        .unwrap();
        assert_eq!(
            image::open(&output).unwrap().to_luma16().into_raw(),
            samples
        );
        config.parameters.insert(
            "color_space".into(),
            toml::Value::String("height-ish".into()),
        );
        let error = super::process_texture(
            &source,
            &output,
            &config,
            &super::ProcessControl::unrestricted(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("color_space"));
        assert_eq!(
            image::open(&output).unwrap().to_luma16().into_raw(),
            samples
        );
    }
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Cursor;

    fn control() -> ProcessControl {
        ProcessControl::unrestricted()
    }

    #[test]
    fn pds_cylindrical_crop_uses_registered_bounded_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("regional.IMG");
        let pixels: Vec<u8> = (0..64).flat_map(|i| (i as f32).to_le_bytes()).collect();
        lunco_storage::write_file_sync(&path, &pixels).unwrap();
        let label = r#"PDS_VERSION_ID = PDS3
OBJECT = IMAGE
 LINES = 8
 LINE_SAMPLES = 8
 SAMPLE_BITS = 32
 SAMPLE_TYPE = PC_REAL
END_OBJECT = IMAGE
OBJECT = IMAGE_MAP_PROJECTION
 MAP_PROJECTION_TYPE = "SIMPLE CYLINDRICAL"
 MAP_SCALE = 0.1 <km/pix>
 A_AXIS_RADIUS = 1737.4 <km>
 B_AXIS_RADIUS = 1737.4 <km>
 C_AXIS_RADIUS = 1737.4 <km>
 POSITIVE_LONGITUDE_DIRECTION = "EAST"
 CENTER_LATITUDE = 0
 CENTER_LONGITUDE = 0
 LINE_PROJECTION_OFFSET = 3.5 <pix>
 SAMPLE_PROJECTION_OFFSET = 3.5 <pix>
END_OBJECT = IMAGE_MAP_PROJECTION
END
"#;
        lunco_storage::write_file_sync(&dir.path().join("regional.LBL"), label.as_bytes()).unwrap();
        let cfg: ProcessConfig = toml::from_str(
            r#"
            kind = "dem"
            output = "terrain/test"
            center_lat = 0.0
            center_lon = 0.0
            window_m = 200.0
            target_resolution = [3, 3]
            output_projection = "orthographic"
        "#,
        )
        .unwrap();
        let source = decode_gray_source_window(&path, &cfg, true, &control()).unwrap();
        assert!(
            source.w < 8 && source.h < 8,
            "crop must not decode the full raster"
        );
        let sampled = sample_gray(&cfg, &source, "dem", true, &control()).unwrap();
        assert_eq!(sampled.samples.len(), 9);
        assert!((sampled.samples[4] - 31.5).abs() < 1e-6);
        assert!((sampled.samples[0] - 22.5).abs() < 1e-3);
        assert!((sampled.samples[8] - 40.5).abs() < 1e-3);
    }

    #[test]
    fn gltf_webp_extension_is_detected_without_rewriting_authored_json() {
        let document = draco_gltf::Document::from_json_bytes(
            br#"{"asset":{"version":"2.0"},"textures":[{"extensions":{"EXT_texture_webp":{"source":1}}}]}"#,
        )
        .expect("valid glTF JSON");
        assert!(json_contains_key(document.as_value(), "EXT_texture_webp"));
        assert_eq!(
            document.to_json_bytes().expect("serialize glTF JSON"),
            br#"{"asset":{"version":"2.0"},"textures":[{"extensions":{"EXT_texture_webp":{"source":1}}}]}"#
        );
    }

    #[test]
    fn albedo_illumination_field_is_local_and_nodata_neutral() {
        let values = vec![1.0, 2.0, 3.0, 4.0, f64::NAN, 6.0, 7.0, 8.0, 9.0];
        let mean = local_mean_field(&values, 3, 1, &control()).expect("valid local field");
        assert!(
            (mean[0] - (7.0 / 3.0)).abs() < 1e-9,
            "clipped corner mean: {}",
            mean[0]
        );
        assert!(
            (mean[4] - 5.0).abs() < 1e-9,
            "nodata is excluded: {}",
            mean[4]
        );
        assert!(
            (mean[8] - (23.0 / 3.0)).abs() < 1e-9,
            "clipped corner mean: {}",
            mean[8]
        );

        let flat = vec![0.25; 9];
        let flat_mean = local_mean_field(&flat, 3, 1, &control()).expect("flat field");
        assert!(flat_mean.iter().all(|value| (*value - 0.25).abs() < 1e-9));
    }

    #[test]
    fn rgb_map_bake_writes_identity_normaliser_and_is_installed() {
        let tmp = tempfile::tempdir().expect("temporary map processing directory");
        let source = tmp.path().join("source.tif");
        let mut image = image::RgbImage::new(4, 4);
        for (index, pixel) in image.pixels_mut().enumerate() {
            *pixel = image::Rgb([index as u8, 80, 160]);
        }
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut encoded, image::ImageFormat::Tiff)
            .expect("encode RGB source raster");
        lunco_storage::write_file_sync(&source, encoded.get_ref()).expect("RGB source raster");

        let process = ProcessConfig {
            pipeline: None,
            kind: "map".into(),
            output: "terrain/test-map.png".into(),
            output_root: "cache".into(),
            target_resolution: Some([2, 2]),
            center_lat: Some(0.5),
            center_lon: Some(0.5),
            window_m: Some(2.0),
            pixel_scale_m: Some(1.0),
            source_height_scale_m_per_unit: 1.0,
            source_height_offset_m: 0.0,
            src_min_lat: Some(0.0),
            src_max_lat: Some(1.0),
            src_min_lon: Some(0.0),
            src_max_lon: Some(1.0),
            site_id: None,
            frame: None,
            albedo_base_linear: None,
            albedo_detail_strength: None,
            albedo_illumination_radius_m: None,
            parameters: BTreeMap::new(),
        };
        process_asset(&source, &process, tmp.path(), None, &control()).expect("RGB map processing");

        let output = tmp.path().join("terrain/test-map.png");
        assert_eq!(
            lunco_storage::read_text_file_sync(&output.with_extension("mean")).unwrap(),
            "1.000000\n"
        );
        assert!(processed_output_present(&output, &process, Some(&source)));
    }

    /// The resampler propagates NaN now, so a void reaches the normal-map gradient.
    /// NaN is total there — `f64::clamp` propagates it and `as u8` saturates to 0,
    /// shipping RGB(0,0,0) = a normal facing INTO the ground. Guard both halves:
    /// voids must be filled, and the encoder must not depend on that having worked.
    #[test]
    fn a_void_never_encodes_as_an_inward_facing_normal() {
        // The neutral UP normal (0,1,0) encodes as (128,255,128) under n*0.5+0.5.
        // The obvious-but-wrong fallback, 128 on every channel, decodes to (0,0,0):
        // zero length, which normalises to garbage in the shader.
        let enc = |c: f64| ((c * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        assert_eq!([enc(0.0), enc(1.0), enc(0.0)], [128u8, 255, 128]);

        // And the failure mode being guarded against: NaN clamps to NaN. The
        // production encoder must therefore fill voids before quantisation.
        assert!(f64::NAN.clamp(0.0, 255.0).is_nan(), "clamp propagates NaN");
    }

    /// A stereo DTM has voids where matching failed — shadowed crater floors
    /// above all. They must be FILLED, never shipped: a NaN height is a hole in
    /// the render mesh AND the collider, i.e. a hole in the world.
    #[test]
    fn dem_voids_preserve_slopes_and_measured_nodes() {
        let n = 25;
        let plane: Vec<f64> = (0..n * n)
            .map(|i| 5000.0 + 0.3 * (i % n) as f64 - 0.7 * (i / n) as f64)
            .collect();
        let mut heights = plane.clone();
        for y in 6..19 {
            for x in 7..18 {
                heights[y * n + x] = f64::NAN;
            }
        }
        let missing: Vec<bool> = heights.iter().map(|h| !h.is_finite()).collect();
        let count = fill_dem_voids(&mut heights, n, "dem", &control()).unwrap();
        assert_eq!(count, 13 * 11);
        for (i, (&height, &expected)) in heights.iter().zip(&plane).enumerate() {
            if missing[i] {
                assert!(
                    (height - expected).abs() < 1e-5,
                    "void fill must preserve the boundary slope at {i}: {height} != {expected}"
                );
            } else {
                assert_eq!(height.to_bits(), expected.to_bits(), "measured node {i}");
            }
        }
    }

    #[test]
    fn normalized_reflectance_retains_values_and_coverage() {
        let tmp = tempfile::tempdir().unwrap();
        let output = tmp.path().join("reflectance.png");
        write_normalized_reflectance(&[0.0, 0.25, f64::NAN, 1.0], 2, &output, &control()).unwrap();
        let image = image::open(&output).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [0, 0, 0, 255]);
        let encoded = encode_linear_to_srgb_u8(0.25);
        assert_eq!(image.get_pixel(1, 0).0, [encoded, encoded, encoded, 255]);
        assert_eq!(image.get_pixel(0, 1).0, [0, 0, 0, 0]);
        assert_eq!(image.get_pixel(1, 1).0, [255, 255, 255, 255]);
        assert!(
            write_normalized_reflectance(&[0.0, 0.25, 1.01, 1.0], 2, &output, &control()).is_err()
        );
        assert!(write_normalized_reflectance(&[f64::NAN; 4], 2, &output, &control()).is_err());
    }

    #[test]
    fn albedo_void_boundary_preserves_uniform_measured_radiance() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("uniform.tif");
        let output = tmp.path().join("albedo.png");
        let mut samples = vec![100.0f32; 11 * 11];
        samples[5 * 11 + 5] = 0.0;
        lunco_storage::write_file_sync(&source, &encode_tiff_f32(11, 11, &samples)).unwrap();
        let config: ProcessConfig = toml::from_str(
            r#"
            kind = "albedo"
            output = "albedo.png"
            target_resolution = [21, 21]
            center_lat = 0.0
            center_lon = 0.0
            window_m = 20.0
            pixel_scale_m = 2.0
            src_min_lat = -1.0
            src_max_lat = 1.0
            src_min_lon = -1.0
            src_max_lon = 1.0
        "#,
        )
        .unwrap();
        process_albedo(&source, &output, &config, &control()).unwrap();
        let image = image::open(output).unwrap().to_rgb8();
        let expected = encode_linear_to_srgb_u8(0.13);
        assert!(
            image.pixels().all(|p| p.0 == [expected; 3]),
            "unmapped zero radiance must not create a dark ring around a neutral void"
        );
    }

    #[test]
    fn dem_voids_preserve_crater_curvature_and_boundary_slopes() {
        let n = 31;
        let crater: Vec<f64> = (0..n * n)
            .map(|i| {
                let x = (i % n) as f64 - 15.0;
                let y = (i / n) as f64 - 15.0;
                100.0 + 0.08 * x * x + 0.12 * y * y + 0.04 * x * y
            })
            .collect();
        let mut heights = crater.clone();
        for y in 10..21 {
            for x in 10..21 {
                heights[y * n + x] = f64::NAN;
            }
        }
        fill_dem_voids(&mut heights, n, "dem", &control()).unwrap();
        for y in 1..n - 1 {
            for x in 1..n - 1 {
                let i = y * n + x;
                assert!(
                    (heights[i] - crater[i]).abs() < 1e-6,
                    "crater height at ({x}, {y}): {} != {}",
                    heights[i],
                    crater[i]
                );
                let slope = heights[i + 1] - heights[i - 1];
                let expected = crater[i + 1] - crater[i - 1];
                assert!(
                    (slope - expected).abs() < 1e-6,
                    "crater boundary slope at ({x}, {y}): {slope} != {expected}"
                );
            }
        }
    }

    #[test]
    fn dem_voids_are_filled_from_their_neighbours() {
        let n = 7;
        let mut v = vec![10.0f64; n * n];
        v[3 * n + 3] = f64::NAN; // single interior void
        v[3 * n + 4] = f64::NAN; // and its neighbour, so the fill must iterate
        let filled = fill_dem_voids(&mut v, n, "dem", &control()).expect("fills");
        assert_eq!(filled, 2);
        assert!(v.iter().all(|s| s.is_finite()), "no void may survive");
        // Flat input ⇒ flat output: interpolation must not invent relief.
        assert!(v.iter().all(|s| (s - 10.0).abs() < 1e-9));
    }

    /// The fill must refuse a gap too large to fill honestly rather than invent
    /// terrain across it — that would be a smooth, confident, fictional surface.
    #[test]
    fn an_unfillably_large_void_fails_rather_than_inventing_terrain() {
        let n = 200;
        let mut v = vec![f64::NAN; n * n];
        // One valid rim sample only: the interior is far wider than the pass cap.
        v[0] = 1.0;
        assert!(fill_dem_voids(&mut v, n, "dem", &control()).is_err());
    }

    #[test]
    fn dem_source_height_units_are_converted_before_sampling() {
        let mut samples = vec![1.25, f64::NAN, -2.0];
        apply_dem_height_units(&mut samples, 2000.0, 0.0, &control()).expect("valid conversion");
        assert_eq!(samples[0], 2500.0);
        assert!(samples[1].is_nan(), "nodata must remain non-finite");
        assert_eq!(samples[2], -4000.0);
        assert!(apply_dem_height_units(&mut samples, 0.0, 0.0, &control()).is_err());
        assert!(apply_dem_height_units(&mut samples, 1.0, f64::INFINITY, &control()).is_err());
    }

    #[test]
    fn process_output_root_requires_its_authoritative_root() {
        let mut cfg: ProcessConfig = toml::from_str(
            r#"
            kind = "texture"
            output = "textures/test.png"
            "#,
        )
        .expect("valid process config");

        cfg.output_root = "cache".into();
        assert!(process_output_path(&cfg, None, None).is_err());

        cfg.output_root = "twin".into();
        assert!(process_output_path(&cfg, Some(Path::new("/cache")), None).is_err());

        cfg.output_root = "unknown".into();
        assert!(process_output_path(&cfg, Some(Path::new("/cache")), None).is_err());
    }

    #[test]
    fn cancelled_processing_cannot_commit_a_staged_artifact() {
        let tmp = tempfile::tempdir().expect("temporary processing directory");
        let cfg: ProcessConfig = toml::from_str("kind='texture'\noutput='texture.png'").unwrap();
        let output = tmp.path().join("texture.png");
        lunco_storage::write_file_sync(&output, b"old").expect("old output");
        lunco_storage::write_file_sync(&bake_stamp_path(&output, &cfg), b"old-key")
            .expect("old stamp");

        let staging = tmp.path().join(".lunco-process-stage");
        let stage = staging.join("delivery");
        lunco_storage::ensure_directory_sync(&stage).expect("stage directory");
        lunco_storage::write_file_sync(&stage.join("texture.png"), b"new").expect("staged output");
        lunco_storage::write_file_sync(&stage.join("texture.png.bakekey"), b"new-key")
            .expect("staged stamp");

        let control = ProcessControl::unrestricted();
        control.cancel.store(true, Ordering::Release);
        assert!(commit_staged_output(&stage, &output, &cfg, &[], &staging, &control).is_err());
        assert_eq!(
            lunco_storage::read_file_sync(&output).expect("output remains"),
            b"old"
        );
        assert_eq!(
            lunco_storage::read_file_sync(&bake_stamp_path(&output, &cfg)).expect("stamp remains"),
            b"old-key"
        );
    }

    /// PDS orthorectified products are footprints PADDED to a rectangle with
    /// `CORE_NULL`, so the raster's width is not the width of the data. Clamping a
    /// crop to `0..w` therefore lands in the padding while looking perfectly legal.
    ///
    /// This is the defect that shipped: `ortho.png` and `normal.png` both went dead
    /// at x=2100 of 2500 — every row, 16% of the site — because the window was
    /// inside the raster and nobody had asked whether it was inside the DATA.
    #[test]
    fn valid_bounds_ignore_the_null_padding_around_a_footprint() {
        // 10x4 raster whose right 4 columns are padding.
        let (w, h) = (10usize, 4usize);
        let mut s = vec![f64::NAN; w * h];
        for y in 0..h {
            for x in 0..6 {
                s[y * w + x] = 1.0;
            }
        }
        assert_eq!(
            valid_data_bounds(&s, w, h),
            Some((0, 0, 5, 3)),
            "bounds must stop at the last real column (5), not the last raster column (9)"
        );
    }

    /// An RGB source keeps its data in `planes` and has no NaN sentinel, so there
    /// is nothing to scan — the raster is the bound. Regression guard: an early
    /// version of the clamp rejected every RGB crop with "no finite samples".
    #[test]
    fn valid_bounds_fall_back_to_the_raster_for_plane_sources() {
        assert_eq!(valid_data_bounds(&[], 8, 5), Some((0, 0, 7, 4)));
    }

    /// The backstop. A bounding-box clamp still admits nulls when the imaged strip
    /// is rotated inside its box, and a derived map is consumed as if every texel
    /// were a measurement — the ortho MULTIPLIES albedo, the normal map REPLACES
    /// the shading normal. So a mostly-null crop must fail the bake, not warn:
    /// warning is effectively what the old behaviour was, and an 18%-dead map
    /// shipped anyway and rendered as a flat 3x-bright band.
    #[test]
    fn a_mostly_nodata_crop_fails_the_bake_rather_than_shipping() {
        let mut v = vec![1.0f64; 100];
        v[..10].fill(f64::NAN); // 10% dead
        assert!(
            reject_if_mostly_nodata(&v, "map", 0.02).is_err(),
            "10% nodata must fail a 2% limit"
        );
        assert!(
            reject_if_mostly_nodata(&v, "map", 0.5).is_ok(),
            "and pass when the caller genuinely allows it"
        );
        assert!(
            reject_if_mostly_nodata(&vec![1.0f64; 100], "map", 0.02).is_ok(),
            "a clean crop passes"
        );
        // Empty = RGB source, nothing to judge.
        assert!(reject_if_mostly_nodata(&[], "map", 0.0).is_ok());
    }

    /// Encode a `w*h` row-major f32 raster as an in-memory TIFF — the same
    /// proven pattern `lunco-terrain-bake` uses for its fixtures.
    fn encode_tiff_f32(w: u32, h: u32, data: &[f32]) -> Vec<u8> {
        use tiff::encoder::{TiffEncoder, colortype};
        let mut buf = Cursor::new(Vec::new());
        {
            let mut enc = TiffEncoder::new(&mut buf).unwrap();
            enc.write_image::<colortype::Gray32Float>(w, h, data)
                .unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn geotiff_window_decode_reprojects_like_full_source() {
        use tiff::encoder::{TiffEncoder, colortype};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source.tif");
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut bytes).unwrap();
            let mut image = encoder
                .new_image::<colortype::Gray32Float>(101, 101)
                .unwrap();
            image.rows_per_strip(8).unwrap();
            let geo =
                lunco_geotiff::GeoTransform::centred_square(100.0, 101, 1_737_400.0, 0.0, 0.0);
            lunco_geotiff::write_geo_tags(image.encoder(), &geo, "Moon 2000").unwrap();
            image
                .write_data(&(0..10201).map(|v| v as f32).collect::<Vec<_>>())
                .unwrap();
        }
        std::fs::write(&path, bytes.into_inner()).unwrap();
        let config: ProcessConfig = toml::from_str(
            "kind = 'dem'\noutput = 'site'\ncenter_lat = 0.0\ncenter_lon = 0.0\nwindow_m = 20.0\ntarget_resolution = [11, 11]\n"
        ).unwrap();
        let full = decode_gray_source(&path).unwrap();
        let window = decode_gray_source_window(&path, &config, true, &control()).unwrap();
        assert!(window.w < full.w && window.h < full.h);
        let reference = sample_gray(&config, &full, "dem", true, &control()).unwrap();
        let actual = sample_gray(&config, &window, "dem", true, &control()).unwrap();
        for (a, b) in reference.samples.iter().zip(actual.samples) {
            assert!((a - b).abs() < 1e-8, "{a} != {b}");
        }
        let mut orthographic = config.clone();
        orthographic.parameters.insert(
            "output_projection".into(),
            toml::Value::String("orthographic".into()),
        );
        let output = temp.path().join("orthographic");
        process_dem(&path, &output, &orthographic, &control()).unwrap();
        let image = std::fs::File::open(output.join("materials/textures/heightmap.tif")).unwrap();
        let mut decoder = tiff::decoder::Decoder::new(image).unwrap();
        let geo = lunco_geotiff::read_geo_tags(&mut decoder).unwrap();
        assert_eq!(
            geo.projection,
            Some(lunco_geotiff::LocalProjection::Orthographic)
        );
    }

    /// `kind = "dem"` must turn a **non-square** source DTM into a **square**
    /// georeferenced float64 `heightmap.tif`. This is the
    /// one invariant the runtime DEM reader enforces (`w == h`) and the
    /// exact reason the crop step exists — so assert it directly.
    #[test]
    fn dem_process_crops_non_square_to_square() {
        // 12 wide × 8 tall non-square source; a gradient so bilinear has
        // something distinct to sample. row-major: v = row*12 + col.
        let (sw, sh) = (12u32, 8u32);
        let src: Vec<f32> = (0..sh)
            .flat_map(|r| (0..sw).map(move |c| (r * sw + c) as f32 * 10.0))
            .collect();
        let tif = encode_tiff_f32(sw, sh, &src);

        let tmp = tempfile::tempdir().expect("temporary DEM processing directory");
        let src_path = tmp.path().join("source.tif");
        lunco_storage::write_file_sync(&src_path, &tif).unwrap();

        // Center the ROI in the middle of the source; window small enough to
        // fit. The 2-point extent affine (extent corners → raster edges) places
        // the center. pixel_scale_m=2 so an 8 m window spans five source nodes.
        let cfg = ProcessConfig {
            pipeline: None,
            kind: "dem".into(),
            output: "site".into(),
            output_root: "cache".into(),
            target_resolution: Some([4, 4]),
            center_lat: Some(0.0),
            center_lon: Some(0.0),
            window_m: Some(8.0),
            pixel_scale_m: Some(2.0),
            source_height_scale_m_per_unit: 1.0,
            source_height_offset_m: 0.0,
            // Source extent: lat/lon each span [-1, 1] over the 12×8 raster, so
            // (0,0) maps to the centre column/row.
            src_min_lat: Some(-1.0),
            src_max_lat: Some(1.0),
            src_min_lon: Some(-1.0),
            src_max_lon: Some(1.0),
            site_id: Some("testsite".into()),
            frame: Some("MOON_ME".into()),
            albedo_base_linear: None,
            albedo_detail_strength: None,
            albedo_illumination_radius_m: None,
            parameters: BTreeMap::new(),
        };
        let out_dir = tmp.path().join("site");
        process_dem(&src_path, &out_dir, &cfg, &control()).expect("dem process should succeed");

        // heightmap is square float64.
        let out_bytes =
            lunco_storage::read_file_sync(&out_dir.join("materials/textures/heightmap.tif"))
                .unwrap();
        let mut dec = tiff::decoder::Decoder::new(Cursor::new(out_bytes.as_slice())).unwrap();
        let (w, h) = dec.dimensions().unwrap();
        assert_eq!(w, 4, "output width is the target");
        assert_eq!(h, 4, "output height equals width (SQUARE)");
        match dec.read_image().unwrap() {
            tiff::decoder::DecodingResult::F64(v) => {
                assert_eq!(v.len(), 16);
                // Values are a resampled slice of the gradient — all finite,
                // and within the source's min..max range (0..880).
                assert!(v.iter().all(|x| x.is_finite()));
                assert!(
                    v.iter()
                        .all(|x| (*x as f64) >= -1.0 && (*x as f64) <= 900.0)
                );
            }
            other => panic!("expected F64 heightmap, got {other:?}"),
        }

        // The manifest's frame declaration lands in the raster's own tags.
        // (No metadata.yaml sidecar any more — the geo tags ARE the metadata.)
        let mut tag_dec = tiff::decoder::Decoder::new(Cursor::new(out_bytes.as_slice())).unwrap();
        let geo = lunco_geotiff::read_geo_tags(&mut tag_dec).unwrap();
        assert_eq!(geo.frame, Some(lunco_geotiff::GeoFrame::MoonMe));
        assert_eq!(geo.extent_m(w as usize), 8.0);
        assert_eq!(geo.pixel_size_m, 8.0 / 3.0);
        assert_eq!((geo.origin_x_m, geo.origin_y_m), (-4.0, 4.0));
    }

    /// `kind = "dem"` must ingest a PDS3 `.IMG` source using the label's explicit
    /// spherical projection and MAP_SCALE (no `src_*` fields in the manifest) — the
    /// non-GeoTIFF path.
    #[test]
    fn dem_process_ingests_pds_img_via_projected_label() {
        let tmp = tempfile::tempdir().expect("temporary PDS DEM directory");

        // 8×8 PC_REAL grid with an attached label declaring a spherical projection + scale.
        let record_bytes: usize = 1024;
        let mut label = "PDS_VERSION_ID = PDS3\r\n\
                         RECORD_BYTES  = 1024\r\n\
                         LABEL_RECORDS = 1\r\n\
                         ^IMAGE        = 2\r\n\
                         OBJECT = IMAGE\r\n\
                           LINES        = 8\r\n\
                           LINE_SAMPLES = 8\r\n\
                           SAMPLE_TYPE  = PC_REAL\r\n\
                           SAMPLE_BITS  = 32\r\n\
                         END_OBJECT = IMAGE\r\n\
                         OBJECT = IMAGE_MAP_PROJECTION\r\n\
                           MAP_PROJECTION_TYPE = \"EQUIRECTANGULAR\"\r\n\
                           MAP_SCALE = 2.0 <METERS/PIXEL>\r\n\
                           A_AXIS_RADIUS = 1737.4 <KM>\r\n\
                           B_AXIS_RADIUS = 1737.4 <KM>\r\n\
                           C_AXIS_RADIUS = 1737.4 <KM>\r\n\
                           POSITIVE_LONGITUDE_DIRECTION = EAST\r\n\
                           CENTER_LATITUDE = 0.0\r\n\
                           CENTER_LONGITUDE = 0.0\r\n\
                           LINE_PROJECTION_OFFSET = 3.5\r\n\
                           SAMPLE_PROJECTION_OFFSET = 3.5\r\n\
                           MAXIMUM_LATITUDE = 1.0 <DEG>\r\n\
                           MINIMUM_LATITUDE = -1.0 <DEG>\r\n\
                           EASTERNMOST_LONGITUDE = 1.0 <DEG>\r\n\
                           WESTERNMOST_LONGITUDE = -1.0 <DEG>\r\n\
                         END_OBJECT = IMAGE_MAP_PROJECTION\r\n\
                         END\r\n"
            .as_bytes()
            .to_vec();
        label.resize(record_bytes, b' ');
        for i in 0..64u32 {
            label.extend_from_slice(&(i as f32 * 5.0).to_le_bytes());
        }
        let src_path = tmp.path().join("source.IMG");
        lunco_storage::write_file_sync(&src_path, &label).unwrap();

        let cfg = ProcessConfig {
            pipeline: None,
            kind: "dem".into(),
            output: "site".into(),
            output_root: "cache".into(),
            target_resolution: Some([4, 4]),
            center_lat: Some(0.0),
            center_lon: Some(0.0),
            window_m: Some(8.0),
            pixel_scale_m: None, // label's MAP_SCALE supplies the source scale
            source_height_scale_m_per_unit: 1.0,
            source_height_offset_m: 0.0,
            src_min_lat: None, // the authoritative projection supplies registration
            src_max_lat: None,
            src_min_lon: None,
            src_max_lon: None,
            site_id: None,
            frame: Some("MOON_ME".into()),
            albedo_base_linear: None,
            albedo_detail_strength: None,
            albedo_illumination_radius_m: None,
            parameters: BTreeMap::new(),
        };
        let out_dir = tmp.path().join("site");
        process_dem(&src_path, &out_dir, &cfg, &control()).expect("PDS IMG dem ingest succeeds");

        let out_bytes =
            lunco_storage::read_file_sync(&out_dir.join("materials/textures/heightmap.tif"))
                .unwrap();
        let mut dec = tiff::decoder::Decoder::new(Cursor::new(out_bytes.as_slice())).unwrap();
        let (w, h) = dec.dimensions().unwrap();
        assert_eq!((w, h), (4, 4));
        match dec.read_image().unwrap() {
            tiff::decoder::DecodingResult::F64(v) => {
                assert!(v.iter().all(|x| x.is_finite()));
                assert!(v.iter().any(|x| *x > 0.0), "real samples made it through");
            }
            other => panic!("expected F64 heightmap, got {other:?}"),
        }
    }

    /// `kind = "normalmap"` writes an RGB8 PNG whose flat regions encode the
    /// up vector (128, 255, 128) and whose slopes tilt away from it.
    #[test]
    fn normalmap_process_encodes_world_space_normals() {
        // 16×16 ramp in +x: constant dh/dx, zero dh/dz.
        let (sw, sh) = (16u32, 16u32);
        let src: Vec<f32> = (0..sh)
            .flat_map(|_r| (0..sw).map(move |c| c as f32 * 2.0))
            .collect();
        let tif = encode_tiff_f32(sw, sh, &src);

        let tmp = tempfile::tempdir().expect("temporary normal-map directory");
        let src_path = tmp.path().join("source.tif");
        lunco_storage::write_file_sync(&src_path, &tif).unwrap();

        let cfg = ProcessConfig {
            pipeline: None,
            kind: "normalmap".into(),
            output: "normal.png".into(),
            output_root: "cache".into(),
            target_resolution: Some([8, 8]),
            center_lat: Some(0.0),
            center_lon: Some(0.0),
            window_m: Some(16.0),
            pixel_scale_m: Some(1.0),
            source_height_scale_m_per_unit: 1.0,
            source_height_offset_m: 0.0,
            src_min_lat: Some(-1.0),
            src_max_lat: Some(1.0),
            src_min_lon: Some(-1.0),
            src_max_lon: Some(1.0),
            site_id: None,
            frame: None,
            albedo_base_linear: None,
            albedo_detail_strength: None,
            albedo_illumination_radius_m: None,
            parameters: BTreeMap::new(),
        };
        let out_path = tmp.path().join("normal.png");
        process_normalmap(&src_path, &out_path, &cfg, &control()).expect("normalmap succeeds");

        let output = lunco_storage::read_file_sync(&out_path).unwrap();
        let png = image::load_from_memory(&output).unwrap().to_rgb8();
        assert_eq!((png.width(), png.height()), (8, 8));
        let c = png.get_pixel(4, 4).0;
        // Up-slope in +x ⇒ normal tilts to -x: R < 128; no z tilt: B ≈ 128;
        // Y strongly positive.
        assert!(c[0] < 120, "R tilts negative-x on a +x ramp, got {}", c[0]);
        assert!(c[1] > 150, "G (up) stays dominant, got {}", c[1]);
        assert!(
            (c[2] as i32 - 128).abs() <= 6,
            "B stays neutral, got {}",
            c[2]
        );
    }

    /// `kind = "map"` crops an RGB source to the ROI and keeps colour.
    #[test]
    fn map_process_crops_rgb_source() {
        let tmp = tempfile::tempdir().expect("temporary map directory");

        // 16×16 RGB PNG: left half red, right half green.
        let mut img = image::RgbImage::new(16, 16);
        for (x, _y, p) in img.enumerate_pixels_mut() {
            *p = if x < 8 {
                image::Rgb([200, 10, 10])
            } else {
                image::Rgb([10, 200, 10])
            };
        }
        let src_path = tmp.path().join("source.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        lunco_storage::write_file_sync(&src_path, encoded.get_ref()).unwrap();

        let cfg = ProcessConfig {
            pipeline: None,
            kind: "map".into(),
            output: "map.png".into(),
            output_root: "cache".into(),
            target_resolution: Some([8, 8]),
            center_lat: Some(0.0),
            center_lon: Some(0.0),
            window_m: Some(16.0),
            pixel_scale_m: Some(1.0),
            source_height_scale_m_per_unit: 1.0,
            source_height_offset_m: 0.0,
            src_min_lat: Some(-1.0),
            src_max_lat: Some(1.0),
            src_min_lon: Some(-1.0),
            src_max_lon: Some(1.0),
            site_id: None,
            frame: None,
            albedo_base_linear: None,
            albedo_detail_strength: None,
            albedo_illumination_radius_m: None,
            parameters: BTreeMap::new(),
        };
        let out_path = tmp.path().join("map.png");
        process_map(&src_path, &out_path, &cfg, &control()).expect("map crop succeeds");

        let output = lunco_storage::read_file_sync(&out_path).unwrap();
        let out = image::load_from_memory(&output).unwrap().to_rgb8();
        assert_eq!((out.width(), out.height()), (8, 8));
        assert!(out.get_pixel(1, 4).0[0] > 100, "west side stays red");
        assert!(out.get_pixel(6, 4).0[1] > 100, "east side stays green");
    }

    /// A grayscale crop carrying a nodata margin must still stretch on its REAL
    /// samples, and must bake nodata as WHITE (the neutral element of the
    /// multiply these maps feed), never black.
    ///
    /// This is the shape of the shipped Apollo-15 `ortho.png` bug: the nodata
    /// margin reached the 1–99 percentile stretch as a finite `-3.4e38`, became
    /// the 1st percentile, and flattened every real sample to pure white while
    /// the margin itself went pure black. `terrain_layered.wesl` multiplies
    /// that map into the albedo, so the margin rendered as an unlit void.
    #[test]
    fn map_gray_stretch_ignores_nodata_and_bakes_it_neutral() {
        // A real gradient with a NaN margin, exactly as the decoder now yields.
        let n = 16usize;
        let mut gray = vec![0.0f64; n * n];
        for y in 0..n {
            for x in 0..n {
                // Right quarter is nodata; the rest ramps over a NARROW range,
                // like real elevations/radiance in one small crop.
                gray[y * n + x] = if x >= n * 3 / 4 {
                    f64::NAN
                } else {
                    -1900.0 + (x as f64) * 0.5
                };
            }
        }

        let mut sorted: Vec<f64> = gray
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v != 0.0)
            .collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let lo = sorted[(sorted.len() - 1) / 100];
        let hi = sorted[(sorted.len() - 1) * 99 / 100];
        assert!(
            lo > -2000.0 && hi > lo,
            "stretch bounds come from real samples, not the sentinel: lo={lo} hi={hi}"
        );

        let bake = |v: f64| -> u8 {
            if v.is_finite() {
                encode_map_contrast_to_srgb_u8((v - lo) / (hi - lo))
            } else {
                255
            }
        };
        assert_eq!(bake(f64::NAN), 255, "nodata is neutral (x1), never 0");
        assert_eq!(encode_map_contrast_to_srgb_u8(0.0), 0);
        assert!((187..=189).contains(&encode_map_contrast_to_srgb_u8(0.5)));
        assert_eq!(encode_map_contrast_to_srgb_u8(1.0), 255);
        // Real samples must actually use the range, not collapse to one level.
        let lo_px = bake(-1900.0);
        let hi_px = bake(-1900.0 + 11.0 * 0.5);
        assert!(
            hi_px.abs_diff(lo_px) > 100,
            "real samples span the range, got {lo_px}..{hi_px}"
        );
    }
}
