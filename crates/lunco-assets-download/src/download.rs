//! Single-source transfer, integrity verification, extraction and atomic installation.

#[cfg(not(target_arch = "wasm32"))]
use lunco_assets_datasets::{
    AssetEntry, archive_extension, entry_dest_path, install_marker_path,
    installed_destination_present,
};
#[cfg(not(target_arch = "wasm32"))]
use lunco_assets_transport::{
    ResumeCheckpoint, TransferError, TransferEvent, TransferOptions, download_to_writer,
};
use lunco_settings::DownloadSettings;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

/// Authored decision hook for one generic asset transaction.
pub const ASSET_DOWNLOAD_PREPARE_HOOK: &str = "assets.download.prepare";

lunco_hooks::declare_hook! {
    id: ASSET_DOWNLOAD_PREPARE_HOOK,
    owner: "lunco-assets-download",
    description: "Choose safe network, cache, replacement, and backup policy for one asset transaction.",
    signature: [facts: Map],
    output: Map,
    deterministic: false,
    required: true,
    installable: true,
}

#[cfg(not(target_arch = "wasm32"))]
fn scratch_name(process_id: u32, attempt: u64) -> String {
    format!("lunco_{process_id}_{attempt}")
}

/// Acquire exactly one declared source. The caller selects which source to
/// acquire; this owner authenticates its identity, transfer, and publication.
/// No recipe traversal or preparation decision occurs in this primitive.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_source(
    entry: &AssetEntry,
    key: &str,
    settings: &DownloadSettings,
    mut control: DownloadControl<'_>,
    dest_root: Option<&Path>,
) -> Result<(), DownloadError> {
    let dest = entry_dest_path(entry, dest_root)
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;

    // The same physical destination has exactly one writer, including CLI
    // and another running app. Wait before checking the cache, not after the
    // network transfer. Distinct URL-pool files have independent locks.
    let install_parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let filename = dest.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        DownloadError::InvalidDeclaration("invalid source destination filename".into())
    })?;
    let identity = if cfg!(windows) {
        filename.to_lowercase()
    } else {
        filename.to_owned()
    };
    use sha2::{Digest, Sha256};
    let lock_key = hex_digest(&Sha256::digest(identity.as_bytes()));
    let transfer_dir = install_parent.join(".lunco-transfers").join(lock_key);
    let handle = lunco_storage::StorageHandle::File(transfer_dir.clone());
    let storage = lunco_storage::FileStorage::new();
    let cancel = control.cancel.clone();
    let cancelled = || {
        cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
    };
    let mut waiting = false;
    let _source_lease = loop {
        if cancelled() {
            return Err(DownloadError::Cancelled);
        }
        match storage
            .try_lock_cache_directory(&handle)
            .map_err(|e| DownloadError::WriteFailed(transfer_dir.clone(), e.to_string()))?
        {
            Some(lease) => break lease,
            None => {
                if !waiting {
                    if let Some(cb) = control.phase.as_mut() {
                        cb(&entry.name, DownloadPhase::WaitingForSource);
                    }
                    waiting = true;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    };

    let policy = prepare_download_policy(
        entry,
        key,
        &dest,
        dest_root.is_some(),
        settings,
        control.policy.as_deref(),
    )?;

    // Cache hit: a `.version` marker for versioned archives, or the pinned
    // `sha256` (file digest or extracted-file integrity marker).
    let installed = installed_destination_present(entry, &dest) && !entry.is_stale(&dest);
    if installed && policy.install_mode == InstallMode::Reject {
        return Err(DownloadError::PolicyDenied(format!(
            "asset `{key}` is already installed and the download policy rejects replacement"
        )));
    }
    if installed && !policy.cache_refresh && policy.install_mode == InstallMode::KeepExisting {
        let detail = entry
            .version
            .as_deref()
            .map(|version| format!(" v{version}"))
            .unwrap_or_default();
        println!(
            "  ✓ {}{} already installed at {}",
            key,
            detail,
            dest.display()
        );
        return Ok(());
    }

    if let Some(composite) = &entry.composite {
        return build_composite(
            entry,
            composite,
            &dest,
            dest_root,
            &transfer_dir,
            &policy,
            &control,
        );
    }

    if !policy.allow_network {
        return Err(DownloadError::PolicyDenied(format!(
            "asset `{key}` is not installed and the download policy denies network access"
        )));
    }

    if let Some(window) = entry.window {
        return download_window(entry, window, &dest, &transfer_dir, &policy, &mut control);
    }

    // `installed_destination_present` above already accepted a pinned
    // `sha256` match or a `.version` marker; anything else is transferred.
    println!("  ↓ downloading {} ({})...", entry.name, entry.url);

    if cancelled() {
        return Err(DownloadError::Cancelled);
    }

    let attempt = {
        static ATTEMPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        ATTEMPT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    };
    let scratch = scratch_name(std::process::id(), attempt);
    let download_path = transfer_dir.join("payload.part");
    let record_path = transfer_dir.join("checkpoint.toml");
    let mut out = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&download_path)
        .map_err(|e| DownloadError::WriteFailed(download_path.clone(), e.to_string()))?;
    let mut download_stage = StagingPath::file(download_path.clone());
    let mut record_stage = StagingPath::file(record_path.clone());
    // Reuse only bytes with a durable, verified prefix in the same source
    // representation. An interrupted atomic checkpoint write leaves the
    // previous prefix valid; discard the uncommitted suffix on next start.
    let (saved, mut digest) = restore_prefix(entry, &record_path, &mut out)
        .map_err(|error| DownloadError::ReadFailed(error.to_string()))?;
    let mut saved_bytes = saved.as_ref().map_or(0, |r| r.bytes);
    let mut revision = saved.as_ref().map(|r| r.revision.clone());
    let sync_file = out
        .try_clone()
        .map_err(|error| DownloadError::WriteFailed(download_path.clone(), error.to_string()))?;
    let hasher = std::cell::RefCell::new(std::mem::take(&mut digest));
    let last_bytes = std::cell::Cell::new(saved_bytes);
    let stream_result = download_to_writer(
        &entry.url,
        &mut out,
        |out| {
            out.set_len(0).map_err(|error| error.to_string())?;
            out.seek(std::io::SeekFrom::Start(0))
                .map_err(|error| error.to_string())?;
            *hasher.borrow_mut() = Sha256::new();
            last_bytes.set(0);
            Ok(())
        },
        |event| {
            match event {
                TransferEvent::Connecting { attempt, offset } => {
                    if let Some(cb) = control.phase.as_mut() {
                        cb(&entry.name, DownloadPhase::Connecting { attempt, offset });
                    }
                }
                TransferEvent::Retrying {
                    attempt,
                    delay,
                    detail,
                } => {
                    eprintln!(
                        "  {}: retry after attempt {attempt}: {detail}; waiting {delay:?}",
                        entry.name
                    );
                    if let Some(cb) = control.phase.as_mut() {
                        cb(
                            &entry.name,
                            DownloadPhase::Retrying {
                                attempt,
                                delay,
                                detail,
                            },
                        );
                    }
                }
                TransferEvent::Checkpoint(checkpoint) => {
                    revision = checkpoint;
                    saved_bytes = 0;
                    remove_checkpoint(&record_path).map_err(|e| e.to_string())?;
                }
                TransferEvent::Progress { chunk, done, total } => {
                    hasher.borrow_mut().update(chunk);
                    last_bytes.set(done);
                    if let Some(cb) = control.progress.as_mut() {
                        cb(&entry.name, done, total);
                    }
                    if let Some(revision) = &revision {
                        if done.saturating_sub(saved_bytes) >= 8 * 1024 * 1024 {
                            persist_prefix(
                                entry,
                                &record_path,
                                &sync_file,
                                revision,
                                done,
                                &hasher.borrow(),
                            )
                            .map_err(|e| e.to_string())?;
                            saved_bytes = done;
                        }
                    }
                }
            }
            Ok(())
        },
        TransferOptions {
            checkpoint: saved.map(|r| r.revision),
            cancel: cancel.clone(),
            retry_delays: policy.retry_delays.clone(),
        },
    );
    // Keep only a durably verified prefix after recoverable interruption.
    let resumable = matches!(
        &stream_result,
        Ok(_) | Err(TransferError::Cancelled | TransferError::Request(_) | TransferError::Body(_))
    );
    if resumable
        && let Some(revision) = &revision
        && last_bytes.get() > 0
    {
        persist_prefix(
            entry,
            &record_path,
            &sync_file,
            revision,
            last_bytes.get(),
            &hasher.borrow(),
        )
        .map_err(|e| DownloadError::WriteFailed(record_path.clone(), e.to_string()))?;
        if stream_result.is_err() {
            download_stage.disarm();
            record_stage.disarm();
        }
    }
    drop(sync_file);
    drop(out);
    if let Err(error) = stream_result {
        return Err(match error {
            TransferError::Request(error) => {
                DownloadError::DownloadFailed(entry.url.clone(), error)
            }
            TransferError::Body(error) | TransferError::Protocol(error) => {
                DownloadError::ReadFailed(error)
            }
            TransferError::Write(error) => DownloadError::WriteFailed(download_path, error),
            TransferError::Cancelled => DownloadError::Cancelled,
        });
    }
    if last_bytes.get() == 0 {
        return Err(DownloadError::ReadFailed("asset response was empty".into()));
    }
    if let Some(cb) = control.phase.as_mut() {
        cb(&entry.name, DownloadPhase::Verifying);
    }
    let hash = hex_digest(&hasher.into_inner().finalize());

    // Check against expected if provided and non-empty
    if let Some(ref expected) = entry.sha256 {
        if !expected.is_empty() && !hash.eq_ignore_ascii_case(expected) {
            return Err(DownloadError::HashMismatch(expected.clone(), hash));
        }
    }

    // A verified source can be reused if extraction/installation fails. For
    // an unresumable origin, keep no partial checkpoint.
    if revision.is_some() {
        download_stage.disarm();
        record_stage.disarm();
    }

    // Tarball detection — `.tar.gz` / `.tgz` (gzip) and `.tar.bz2` /
    // `.tbz2` / `.tbz` (bzip2) both handled. Added bz2 so the
    // upstream DejaVu release on SourceForge can be pulled directly.
    let archive = archive_extension(&entry.url);
    let is_tar_gz = matches!(archive, Some("tar.gz" | "tgz"));
    let is_tar = archive.is_some();

    if is_tar {
        let temp_dir = install_parent.join(format!(".{scratch}.extract"));
        std::fs::create_dir(&temp_dir)
            .map_err(|e| DownloadError::WriteFailed(temp_dir.clone(), e.to_string()))?;
        let _extract_stage = StagingPath::directory(temp_dir.clone());

        let file = std::fs::File::open(&download_path)
            .map_err(|e| DownloadError::ReadFailed(e.to_string()))?;
        // Dispatch to the right decompressor. Both flate2::GzDecoder
        // and bzip2::read::BzDecoder implement `Read`, so the tar
        // unpacker receives a `Box<dyn Read>` either way.
        let reader: Box<dyn std::io::Read> = if is_tar_gz {
            Box::new(flate2::read::GzDecoder::new(file))
        } else {
            Box::new(bzip2::read::BzDecoder::new(file))
        };
        let mut archive = tar::Archive::new(reader);
        // Initial "0 extracted" tick so callers can flip phase state
        // before the first entry is unpacked.
        if let Some(cb) = control.extracting.as_mut() {
            cb(0);
        }
        let entries_iter = archive
            .entries()
            .map_err(|e| DownloadError::ExtractFailed(e.to_string()))?;
        let mut extracted: u64 = 0;
        for entry in entries_iter {
            if cancelled() {
                return Err(DownloadError::Cancelled);
            }
            let mut entry = entry.map_err(|e| DownloadError::ExtractFailed(e.to_string()))?;
            if !entry
                .unpack_in(&temp_dir)
                .map_err(|e| DownloadError::ExtractFailed(e.to_string()))?
            {
                return Err(DownloadError::ExtractFailed(
                    "archive contains an entry outside the extraction root".into(),
                ));
            }
            extracted += 1;
            if extracted.is_multiple_of(64) {
                if let Some(cb) = control.extracting.as_mut() {
                    cb(extracted);
                }
            }
        }
        if let Some(cb) = control.extracting.as_mut() {
            cb(extracted);
        }

        // Find extracted dir
        let mut entries = Vec::new();
        for item in
            std::fs::read_dir(&temp_dir).map_err(|e| DownloadError::ReadFailed(e.to_string()))?
        {
            let item = item.map_err(|e| DownloadError::ReadFailed(e.to_string()))?;
            if item
                .file_type()
                .map_err(|e| DownloadError::ReadFailed(e.to_string()))?
                .is_dir()
            {
                entries.push(item);
            }
        }

        let source_dir = match entries.as_slice() {
            [] => {
                return Err(DownloadError::ExtractFailed(
                    "archive has no top-level directory".into(),
                ));
            }
            [entry] => entry.path(),
            _ => {
                return Err(DownloadError::ExtractFailed(
                    "archive must contain exactly one top-level directory".into(),
                ));
            }
        };

        if let Some(cb) = control.phase.as_mut() {
            cb(&entry.name, DownloadPhase::Installing);
        }
        if let Some(inner) = entry.extract.as_ref() {
            // Single-file extraction mode: pick just the named file
            // from inside the archive, write it to `dest`, discard
            // the rest. `dest` is interpreted as a file path.
            let relative = lunco_assets_path::relative_path(inner).ok_or_else(|| {
                DownloadError::ExtractFailed(
                    "selected archive entry must be a relative path".into(),
                )
            })?;
            let source_root = lunco_storage::canonicalize_file_path(&source_dir)
                .map_err(|error| DownloadError::ExtractFailed(error.to_string()))?;
            let src_file = lunco_assets_core::resolve_native_asset(
                &[source_root],
                &relative,
                Some(lunco_storage::StorageEntryKind::File),
            )
            .map_err(|error| DownloadError::ExtractFailed(error.to_string()))?
            .map(|(_, path)| path)
            .ok_or_else(|| {
                DownloadError::ExtractFailed(format!("archive does not contain '{inner}'"))
            })?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| DownloadError::WriteFailed(parent.to_path_buf(), e.to_string()))?;
            }
            install_staged_path(
                &src_file,
                &dest,
                entry.version.as_deref(),
                Some(&hash),
                &policy,
                &control,
            )?;
        } else {
            // Whole-archive mode: move the extracted tree into place. The
            // extraction directory and destination share a filesystem, so the
            // lifecycle barrier covers only the directory renames, never a
            // recursive copy or deletion of a multi-gigabyte tree.
            install_staged_path(
                &source_dir,
                &dest,
                entry.version.as_deref(),
                Some(&hash),
                &policy,
                &control,
            )?;
        }
    } else {
        if let Some(cb) = control.phase.as_mut() {
            cb(&entry.name, DownloadPhase::Installing);
        }
        install_staged_path(
            &download_path,
            &dest,
            entry.version.as_deref(),
            None,
            &policy,
            &control,
        )?;
        download_stage.disarm();
    }

    remove_checkpoint(&record_path)
        .map_err(|e| DownloadError::WriteFailed(record_path.clone(), e.to_string()))?;
    if download_path.exists() {
        std::fs::remove_file(&download_path)
            .map_err(|e| DownloadError::WriteFailed(download_path.clone(), e.to_string()))?;
    }
    println!("  ✓ installed at {}", dest.display());
    if entry.sha256.as_deref().unwrap_or("").is_empty() {
        println!("    sha256 = \"{}\"", hash);
        println!("    (pin this digest in the source declaration for integrity verification)");
    }

    Ok(())
}

/// Most bytes a window read may fetch from its source.
#[cfg(not(target_arch = "wasm32"))]
const WINDOW_FETCH_LIMIT: u64 = 256 * 1024 * 1024;
/// Most samples a window may hold: 8192², a 82 km square at 10 m.
#[cfg(not(target_arch = "wasm32"))]
const WINDOW_SAMPLE_LIMIT: u64 = 8192 * 8192;

/// Read the declared box of a cloud-optimized GeoTIFF through byte ranges and
/// install it at `dest` as a GeoTIFF with the source's georeferencing.
#[cfg(not(target_arch = "wasm32"))]
fn download_window(
    entry: &AssetEntry,
    window: lunco_assets_datasets::GeoWindow,
    dest: &Path,
    transfer_dir: &Path,
    policy: &DownloadPolicy,
    control: &mut DownloadControl<'_>,
) -> Result<(), DownloadError> {
    use sha2::{Digest, Sha256};
    println!(
        "  ↓ reading {}..{} N, {}..{} E of {} ({})...",
        window.min_lat, window.max_lat, window.min_lon, window.max_lon, entry.name, entry.url
    );
    if let Some(cb) = control.phase.as_mut() {
        cb(
            &entry.name,
            DownloadPhase::Connecting {
                attempt: 1,
                offset: 0,
            },
        );
    }
    let reader = lunco_assets_transport::RangeReader::open(
        &entry.url,
        WINDOW_FETCH_LIMIT,
        control.cancel.clone(),
    )
    .map_err(|error| {
        if error == "cancelled" {
            DownloadError::Cancelled
        } else {
            DownloadError::DownloadFailed(entry.url.clone(), error)
        }
    })?;
    let area = lunco_geotiff::GeographicBox {
        min_lat: window.min_lat,
        min_lon: window.min_lon,
        max_lat: window.max_lat,
        max_lon: window.max_lon,
    };
    let bytes = lunco_geotiff::copy_geographic_window(reader, &area, WINDOW_SAMPLE_LIMIT).map_err(
        |error| {
            if control
                .cancel
                .as_ref()
                .is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Acquire))
            {
                DownloadError::Cancelled
            } else {
                DownloadError::DownloadFailed(entry.url.clone(), error.to_string())
            }
        },
    )?;
    if let Some(cb) = control.progress.as_mut() {
        cb(&entry.name, bytes.len() as u64, bytes.len() as u64);
    }
    if let Some(cb) = control.phase.as_mut() {
        cb(&entry.name, DownloadPhase::Verifying);
    }
    let hash = hex_digest(&Sha256::digest(&bytes));
    if let Some(expected) = entry.sha256.as_ref().filter(|hash| !hash.is_empty())
        && !hash.eq_ignore_ascii_case(expected)
    {
        return Err(DownloadError::HashMismatch(expected.clone(), hash));
    }
    std::fs::create_dir_all(transfer_dir)
        .map_err(|e| DownloadError::WriteFailed(transfer_dir.to_path_buf(), e.to_string()))?;
    let staged = transfer_dir.join("window.tif");
    std::fs::write(&staged, &bytes)
        .map_err(|e| DownloadError::WriteFailed(staged.clone(), e.to_string()))?;
    let _stage = StagingPath::file(staged.clone());
    if let Some(cb) = control.phase.as_mut() {
        cb(&entry.name, DownloadPhase::Installing);
    }
    install_staged_path(
        &staged,
        dest,
        entry.version.as_deref(),
        None,
        policy,
        control,
    )?;
    println!("  ✓ installed window at {}", dest.display());
    if entry.sha256.as_deref().unwrap_or("").is_empty() {
        println!("    sha256 = \"{hash}\"");
    }
    Ok(())
}

/// Most cells a composite grid may hold, and most samples one source band
/// may hold.
#[cfg(not(target_arch = "wasm32"))]
const COMPOSITE_CELL_LIMIT: u64 = 8192 * 8192;

/// Resolve a composite source path: relative to the owning cache, as `dest`
/// is, or `twin:/<path>` relative to the declaring Twin's root.
#[cfg(not(target_arch = "wasm32"))]
fn composite_source_path(
    entry: &AssetEntry,
    path: &str,
    dest_root: Option<&Path>,
) -> Result<std::path::PathBuf, DownloadError> {
    let invalid = |message: String| DownloadError::InvalidDeclaration(message);
    if let Some(relative) = path.strip_prefix("twin:/") {
        let root = dest_root
            .and_then(lunco_assets_core::twin_root_of_cache)
            .ok_or_else(|| invalid(format!("`{path}` names a Twin file outside a Twin cache")))?;
        let relative = Path::new(relative.trim_start_matches('/'));
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(invalid(format!("`{path}` must stay inside the Twin")));
        }
        return Ok(root.join(relative));
    }
    let mut source = entry.clone();
    source.composite = None;
    source.dest = Some(path.to_owned());
    entry_dest_path(&source, dest_root).map_err(|error| invalid(format!("`{path}`: {error}")))
}

/// Merge the declared sources onto the composite grid and install the
/// GeoTIFF at `dest`, its report as `GDAL_METADATA`, and a marker holding the
/// declaration digest. Needs no network: every source must already be on disk.
#[cfg(not(target_arch = "wasm32"))]
fn build_composite(
    entry: &AssetEntry,
    spec: &lunco_assets_datasets::CompositeSpec,
    dest: &Path,
    dest_root: Option<&Path>,
    transfer_dir: &Path,
    policy: &DownloadPolicy,
    control: &DownloadControl<'_>,
) -> Result<(), DownloadError> {
    println!(
        "  ⧉ compositing {} from {} sources...",
        entry.name,
        spec.sources.len()
    );
    let read = |path: &str| -> Result<lunco_geotiff::GeoRaster, DownloadError> {
        let file = composite_source_path(entry, path, dest_root)?;
        let bytes = std::fs::read(&file).map_err(|error| {
            DownloadError::ReadFailed(format!(
                "composite source `{path}` ({}): {error}",
                file.display()
            ))
        })?;
        lunco_geotiff::GeoRaster::decode(&bytes, COMPOSITE_CELL_LIMIT).map_err(|error| {
            DownloadError::InvalidDeclaration(format!("composite source `{path}`: {error}"))
        })
    };
    let mut bands = Vec::with_capacity(spec.sources.len());
    for source in &spec.sources {
        let classes = source.classes.as_deref().map(read).transpose()?;
        bands.push((read(&source.band)?, classes));
    }
    let inputs: Vec<lunco_geotiff::CompositeInput<'_>> = bands
        .iter()
        .zip(&spec.sources)
        .map(|((band, classes), source)| lunco_geotiff::CompositeInput {
            band,
            classes: classes.as_ref(),
            mask_classes: &source.mask_classes,
        })
        .collect();
    let grid = lunco_geotiff::CompositeGrid {
        min_lat: spec.min_lat,
        min_lon: spec.min_lon,
        max_lat: spec.max_lat,
        max_lon: spec.max_lon,
        width: spec.width,
        height: spec.height,
    };
    let filter = match spec.filter.as_deref() {
        Some("nearest") => lunco_geotiff::SampleFilter::Nearest,
        _ => lunco_geotiff::SampleFilter::Bilinear,
    };
    let merged = lunco_geotiff::composite(&grid, &inputs, filter, COMPOSITE_CELL_LIMIT)
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
    let mut metadata = vec![
        (
            "composite_sources".to_owned(),
            spec.sources.len().to_string(),
        ),
        (
            "composite_cells".to_owned(),
            (u64::from(spec.width) * u64::from(spec.height)).to_string(),
        ),
        (
            "composite_missing_cells".to_owned(),
            merged.missing.to_string(),
        ),
    ];
    let mut credits: Vec<&str> = Vec::new();
    for (index, (source, cells)) in spec.sources.iter().zip(&merged.filled).enumerate() {
        metadata.push((format!("source_{index}_label"), source.label.clone()));
        metadata.push((format!("source_{index}_band"), source.band.clone()));
        metadata.push((format!("source_{index}_cells"), cells.to_string()));
        metadata.push((
            format!("source_{index}_attribution"),
            source.attribution.clone(),
        ));
        if !source.attribution.is_empty() && !credits.contains(&source.attribution.as_str()) {
            credits.push(&source.attribution);
        }
    }
    metadata.push(("attribution".to_owned(), credits.join("; ")));
    let bytes = lunco_geotiff::write_geographic_band(&grid, &merged.samples, &metadata)
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
    std::fs::create_dir_all(transfer_dir)
        .map_err(|e| DownloadError::WriteFailed(transfer_dir.to_path_buf(), e.to_string()))?;
    let staged = transfer_dir.join("composite.tif");
    std::fs::write(&staged, &bytes)
        .map_err(|e| DownloadError::WriteFailed(staged.clone(), e.to_string()))?;
    let _stage = StagingPath::file(staged.clone());
    install_staged_path(&staged, dest, None, None, policy, control)?;
    let marker = lunco_assets_datasets::composite_marker_path(dest);
    std::fs::write(&marker, spec.digest())
        .map_err(|e| DownloadError::WriteFailed(marker.clone(), e.to_string()))?;
    println!(
        "  ✓ installed composite at {} ({} of {} cells missing)",
        dest.display(),
        merged.missing,
        u64::from(spec.width) * u64::from(spec.height)
    );
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(serde::Serialize, serde::Deserialize)]
struct DurablePrefix {
    url: String,
    expected_sha256: Option<String>,
    revision: ResumeCheckpoint,
    bytes: u64,
    sha256: String,
}

#[cfg(not(target_arch = "wasm32"))]
fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn remove_checkpoint(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn restore_prefix(
    entry: &AssetEntry,
    record: &Path,
    file: &mut std::fs::File,
) -> std::io::Result<(Option<DurablePrefix>, sha2::Sha256)> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let saved = match std::fs::read_to_string(record) {
        Ok(text) => match toml::from_str::<DurablePrefix>(&text) {
            Ok(saved) => Some(saved),
            Err(error) => {
                eprintln!(
                    "Ignoring invalid private download checkpoint '{}': {error}",
                    record.display()
                );
                None
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if let Some(saved) = saved.filter(|r| {
        r.url == entry.url
            && r.expected_sha256 == entry.sha256
            && r.bytes > 0
            && r.bytes <= r.revision.total
            && r.revision.etag.starts_with('"')
            && r.revision.etag.ends_with('"')
    }) {
        if file.metadata()?.len() >= saved.bytes {
            file.seek(std::io::SeekFrom::Start(0))?;
            let mut prefix = (&mut *file).take(saved.bytes);
            let mut chunk = [0u8; 64 * 1024];
            loop {
                let n = prefix.read(&mut chunk)?;
                if n == 0 {
                    break;
                }
                digest.update(&chunk[..n]);
            }
            if hex_digest(&digest.clone().finalize()) == saved.sha256 {
                file.set_len(saved.bytes)?;
                file.seek(std::io::SeekFrom::End(0))?;
                return Ok((Some(saved), digest));
            }
            eprintln!(
                "Discarding changed private download prefix '{}'",
                record.display()
            );
        }
    }
    remove_checkpoint(record)?;
    file.set_len(0)?;
    file.seek(std::io::SeekFrom::Start(0))?;
    Ok((None, Sha256::new()))
}

#[cfg(not(target_arch = "wasm32"))]
fn persist_prefix(
    entry: &AssetEntry,
    record: &Path,
    file: &std::fs::File,
    revision: &ResumeCheckpoint,
    bytes: u64,
    digest: &sha2::Sha256,
) -> std::io::Result<()> {
    use sha2::Digest;
    file.sync_data()?;
    let saved = DurablePrefix {
        url: entry.url.clone(),
        expected_sha256: entry.sha256.clone(),
        revision: revision.clone(),
        bytes,
        sha256: hex_digest(&digest.clone().finalize()),
    };
    let text = toml::to_string(&saved).map_err(std::io::Error::other)?;
    lunco_storage::write_file_sync(record, text.as_bytes()).map_err(std::io::Error::other)
}

/// Errors raised while resolving, transferring, extracting, or installing an
/// asset declaration.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    /// The authorized source declaration or one of its paths is invalid.
    #[error("Invalid asset declaration: {0}")]
    InvalidDeclaration(String),
    /// The remote server rejected or could not serve the request.
    #[error("Failed to download {0}: {1}")]
    DownloadFailed(String, String),
    /// The response body could not be read to completion.
    #[error("Failed to read response: {0}")]
    ReadFailed(String),
    /// The staged payload could not be written or installed.
    #[error("Failed to write to {0}: {1}")]
    WriteFailed(PathBuf, String),
    /// An archive could not be safely unpacked.
    #[error("Failed to extract archive: {0}")]
    ExtractFailed(String),
    /// The delivered bytes did not match the authored digest.
    #[error("SHA-256 mismatch: expected {0}, got {1}")]
    HashMismatch(String, String),
    /// The caller cancelled the operation before commit.
    #[error("cancelled by caller")]
    Cancelled,
    /// The installed Rhai policy rejected this transaction.
    #[error("asset download policy denied the transaction: {0}")]
    PolicyDenied(String),
    /// The installed Rhai policy returned a shape outside the closed contract.
    #[error("asset download policy is invalid: {0}")]
    PolicyInvalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallMode {
    Replace,
    KeepExisting,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupDisposition {
    DiscardAfterCommit,
    Retain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DownloadPolicy {
    allow_network: bool,
    cache_refresh: bool,
    install_mode: InstallMode,
    backup: BackupDisposition,
    retain_max_count: usize,
    retry_delays: Vec<std::time::Duration>,
}

#[cfg(test)]
impl Default for DownloadPolicy {
    fn default() -> Self {
        Self {
            allow_network: true,
            cache_refresh: false,
            install_mode: InstallMode::KeepExisting,
            backup: BackupDisposition::DiscardAfterCommit,
            retain_max_count: 0,
            retry_delays: Vec::new(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_download_policy(
    entry: &AssetEntry,
    key: &str,
    destination: &Path,
    twin_scoped: bool,
    settings: &DownloadSettings,
    policy: Option<&lunco_hooks::RegisteredHook>,
) -> Result<DownloadPolicy, DownloadError> {
    use lunco_hooks::HookValue;

    let facts = HookValue::map([
        ("key", HookValue::str(key)),
        ("name", HookValue::str(entry.name.clone())),
        ("url", HookValue::str(entry.url.clone())),
        (
            "destination",
            HookValue::str(
                entry
                    .dest
                    .clone()
                    .unwrap_or_else(|| destination.display().to_string()),
            ),
        ),
        ("twin_scoped", HookValue::Bool(twin_scoped)),
        ("shared_cache", HookValue::Bool(entry.shared)),
        ("destination_exists", HookValue::Bool(destination.exists())),
        (
            "version",
            entry
                .version
                .clone()
                .map_or(HookValue::Unit, HookValue::str),
        ),
        (
            "expected_sha256",
            entry.sha256.clone().map_or(HookValue::Unit, HookValue::str),
        ),
        ("has_process", HookValue::Bool(entry.process.is_some())),
        (
            "retry",
            HookValue::map([
                ("max_attempts", HookValue::Int(settings.max_attempts as i64)),
                (
                    "initial_delay_secs",
                    HookValue::Int(settings.retry_initial_delay_secs as i64),
                ),
                (
                    "multiplier",
                    HookValue::Int(i64::from(settings.retry_backoff_multiplier)),
                ),
                (
                    "max_delay_secs",
                    HookValue::Int(settings.retry_max_delay_secs as i64),
                ),
            ]),
        ),
    ]);

    let policy = policy.ok_or_else(|| {
        DownloadError::PolicyInvalid("application download policy is not installed".into())
    })?;
    let value = policy
        .invoke(&lunco_hooks::HookInvocation::unclassified(&[facts]))
        .map_err(|error| DownloadError::PolicyInvalid(error.to_string()))?;
    parse_download_policy(value)
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_download_policy(value: lunco_hooks::HookValue) -> Result<DownloadPolicy, DownloadError> {
    use lunco_hooks::HookValue;

    let HookValue::Map(fields) = value else {
        return Err(DownloadError::PolicyInvalid("expected a map".to_owned()));
    };
    let allowed = [
        "allow_network",
        "cache",
        "install_mode",
        "backup",
        "retain_max_count",
        "retry_delays_secs",
    ];
    for (name, _) in &fields {
        if !allowed.contains(&name.as_str()) {
            return Err(DownloadError::PolicyInvalid(format!(
                "unknown field `{name}`"
            )));
        }
    }
    if fields.len() != allowed.len()
        || allowed
            .iter()
            .any(|name| fields.iter().filter(|(field, _)| field == name).count() != 1)
    {
        return Err(DownloadError::PolicyInvalid(
            "all decision fields are required exactly once".into(),
        ));
    }
    let get = |name: &str| {
        fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value)
            .expect("required policy field was checked above")
    };
    let allow_network = match get("allow_network") {
        HookValue::Bool(value) => *value,
        value => return Err(policy_type("allow_network", "bool", value)),
    };
    let cache = match get("cache").as_str() {
        Some("use_existing") => false,
        Some("refresh") => true,
        _ => {
            return Err(DownloadError::PolicyInvalid(
                "cache must be `use_existing` or `refresh`".to_owned(),
            ));
        }
    };
    let install_mode = match get("install_mode").as_str() {
        Some("replace") => InstallMode::Replace,
        Some("keep_existing") => InstallMode::KeepExisting,
        Some("reject") => InstallMode::Reject,
        _ => {
            return Err(DownloadError::PolicyInvalid(
                "install_mode must be `replace`, `keep_existing`, or `reject`".to_owned(),
            ));
        }
    };
    let backup = match get("backup").as_str() {
        Some("discard_after_commit") => BackupDisposition::DiscardAfterCommit,
        Some("retain") => BackupDisposition::Retain,
        _ => {
            return Err(DownloadError::PolicyInvalid(
                "backup must be `discard_after_commit` or `retain`".to_owned(),
            ));
        }
    };
    let retain_max_count = match get("retain_max_count") {
        HookValue::Int(value) if (0..=32).contains(value) => *value as usize,
        HookValue::Int(value) => {
            return Err(DownloadError::PolicyInvalid(format!(
                "retain_max_count must be between 0 and 32, got {value}"
            )));
        }
        value => return Err(policy_type("retain_max_count", "int", value)),
    };
    if backup == BackupDisposition::Retain && retain_max_count == 0 {
        return Err(DownloadError::PolicyInvalid(
            "retained backups require retain_max_count > 0".to_owned(),
        ));
    }
    let HookValue::Array(delays) = get("retry_delays_secs") else {
        return Err(DownloadError::PolicyInvalid(
            "retry_delays_secs must be an array".into(),
        ));
    };
    if delays.len() >= *DownloadSettings::MAX_ATTEMPTS_RANGE.end() {
        return Err(DownloadError::PolicyInvalid(
            "retry schedule exceeds attempt budget".into(),
        ));
    }
    let retry_delays = delays
        .iter()
        .map(|value| match value {
            HookValue::Int(seconds) if (0..=86_400).contains(seconds) => {
                Ok(std::time::Duration::from_secs(*seconds as u64))
            }
            _ => Err(DownloadError::PolicyInvalid(
                "retry delay must be an integer between 0 and 86400 seconds".into(),
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DownloadPolicy {
        allow_network,
        cache_refresh: cache,
        install_mode,
        backup,
        retain_max_count,
        retry_delays,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn policy_type(field: &str, expected: &str, actual: &lunco_hooks::HookValue) -> DownloadError {
    DownloadError::PolicyInvalid(format!(
        "field `{field}` must be {expected}, got {}",
        actual.type_name()
    ))
}

/// Observable stages of the native source acquisition.
#[cfg(not(target_arch = "wasm32"))]
pub enum DownloadPhase {
    /// Another cooperating worker owns this source.
    WaitingForSource,
    /// Connecting to the origin or resuming at an offset.
    Connecting {
        /// One-based request attempt.
        attempt: usize,
        /// Received prefix length before requesting more.
        offset: u64,
    },
    /// Transient failure; waiting for another attempt.
    Retrying {
        /// Failed one-based request attempt.
        attempt: usize,
        /// Delay before the next attempt.
        delay: std::time::Duration,
        /// Failure diagnostic.
        detail: String,
    },
    /// Checking the final digest.
    Verifying,
    /// Publishing the verified source.
    Installing,
}

/// Caller-supplied control surface for a download. It carries optional HTTP
/// progress, tar-extraction progress, cancellation, and installation ownership
/// signals. All default to inactive so callers opt in independently.
///
/// - `progress` runs from the read loop on every chunk (~64 KiB) with
///   `(bytes_done, bytes_total)`. `bytes_total = 0` means the server
///   didn't advertise Content-Length.
/// - `extracting` runs from the tar walk every few entries with
///   `entries_done`. Total file count is not known up-front (we
///   stream the archive), so callers should display a count or a
///   spinner rather than a percentage. Fires once with `0` before
///   the first entry so callers can flip phase state.
/// - `cancel` is checked between chunks during download and between
///   entries during extract; flipping it to `true` aborts with
///   [`DownloadError::Cancelled`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct DownloadControl<'a> {
    /// Exact application policy captured for this operation; a Twin cannot
    /// substitute another registration while the transfer is running.
    pub policy: Option<std::sync::Arc<lunco_hooks::RegisteredHook>>,
    /// Discrete transfer phases, including retry diagnostics.
    pub phase: Option<Box<dyn FnMut(&str, DownloadPhase) + Send + 'a>>,
    /// Called as bytes stream in. Keep the closure cheap — it runs on
    /// the read loop's hot path.
    pub progress: Option<Box<dyn FnMut(&str, u64, u64) + Send + 'a>>,
    /// Called while a tarball is being unpacked. Argument is the
    /// running count of unpacked entries.
    pub extracting: Option<Box<dyn FnMut(u64) + Send + 'a>>,
    /// Cancellation flag shared with the caller.
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Shared installation barrier. Dataset-scope teardown acquires the same
    /// barrier before retirement, so no worker can install after close returns.
    pub commit_gate: Option<std::sync::Arc<std::sync::Mutex<()>>>,
}

#[cfg(not(target_arch = "wasm32"))]
fn commit_guard<'a>(
    control: &'a DownloadControl<'_>,
    destination: &Path,
) -> Result<Option<std::sync::MutexGuard<'a, ()>>, DownloadError> {
    control
        .commit_gate
        .as_ref()
        .map(|gate| {
            gate.lock().map_err(|_| {
                DownloadError::WriteFailed(
                    destination.to_path_buf(),
                    "download commit gate is poisoned; refusing to install".into(),
                )
            })
        })
        .transpose()
}

#[cfg(not(target_arch = "wasm32"))]
struct StagingPath {
    path: PathBuf,
    directory: bool,
    armed: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl StagingPath {
    fn file(path: PathBuf) -> Self {
        Self {
            path,
            directory: false,
            armed: true,
        }
    }

    fn directory(path: PathBuf) -> Self {
        Self {
            path,
            directory: true,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for StagingPath {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.directory {
            let _ = std::fs::remove_dir_all(&self.path);
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn install_staged_path(
    staged: &Path,
    destination: &Path,
    version: Option<&str>,
    archive_hash: Option<&str>,
    policy: &DownloadPolicy,
    control: &DownloadControl<'_>,
) -> Result<(), DownloadError> {
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| DownloadError::WriteFailed(parent.to_path_buf(), error.to_string()))?;

    let directory = staged.is_dir();
    let marker_values: Vec<(&str, &str)> = version
        .map(|value| ("version", value))
        .into_iter()
        .chain(
            archive_hash
                .filter(|hash| !hash.is_empty())
                .map(|hash| ("integrity", hash)),
        )
        .collect();
    let marker_paths: Vec<(PathBuf, PathBuf)> = marker_values
        .iter()
        .map(|(suffix, _)| {
            let destination_path = install_marker_path(destination, directory, suffix);
            let staged_path = staged.with_file_name(format!(
                ".{}-{suffix}",
                staged
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("lunco-staged")
            ));
            (destination_path, staged_path)
        })
        .collect();
    let mut marker_stages = Vec::new();
    for ((_, value), (_, path)) in marker_values.iter().zip(&marker_paths) {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| DownloadError::WriteFailed(path.clone(), error.to_string()))?;
        file.write_all(value.as_bytes())
            .map_err(|error| DownloadError::WriteFailed(path.clone(), error.to_string()))?;
        marker_stages.push(StagingPath::file(path.clone()));
    }

    let _gate = commit_guard(control, destination)?;
    if control
        .cancel
        .as_ref()
        .is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Acquire))
    {
        return Err(DownloadError::Cancelled);
    }

    static INSTALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = INSTALL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let backup_root = parent.join(format!(".lunco-install-backup-{}-{id}", std::process::id()));
    std::fs::create_dir(&backup_root)
        .map_err(|error| DownloadError::WriteFailed(backup_root.clone(), error.to_string()))?;
    let mut backup = StagingPath::directory(backup_root.clone());

    let backup_destination = backup_root.join("destination");
    let marker_backups: Vec<PathBuf> = marker_paths
        .iter()
        .enumerate()
        .map(|(index, _)| backup_root.join(format!("marker-{index}")))
        .collect();
    let mut destination_backed_up = false;
    let mut marker_backed_up = vec![false; marker_paths.len()];
    let mut destination_installed = false;
    let mut marker_installed = vec![false; marker_paths.len()];
    let result = (|| {
        if destination.exists() {
            std::fs::rename(destination, &backup_destination).map_err(|error| {
                DownloadError::WriteFailed(destination.to_path_buf(), error.to_string())
            })?;
            destination_backed_up = true;
        }
        for (index, (marker_path, _)) in marker_paths.iter().enumerate() {
            if marker_path.exists() {
                std::fs::rename(marker_path, &marker_backups[index]).map_err(|error| {
                    DownloadError::WriteFailed(marker_path.clone(), error.to_string())
                })?;
                marker_backed_up[index] = true;
            }
        }
        std::fs::rename(staged, destination).map_err(|error| {
            DownloadError::WriteFailed(destination.to_path_buf(), error.to_string())
        })?;
        destination_installed = true;
        for (index, (marker_path, staged_path)) in marker_paths.iter().enumerate() {
            std::fs::rename(staged_path, marker_path).map_err(|error| {
                DownloadError::WriteFailed(marker_path.clone(), error.to_string())
            })?;
            marker_installed[index] = true;
        }
        Ok::<(), DownloadError>(())
    })();

    if let Err(error) = result {
        let mut restoration_failures = Vec::new();
        let mut restore = |from: &Path, to: &Path| {
            if let Err(error) = std::fs::rename(from, to) {
                restoration_failures.push(format!(
                    "restore '{}' to '{}': {error}",
                    from.display(),
                    to.display()
                ));
            }
        };
        if destination_installed {
            restore(destination, &backup_root.join("failed"));
        }
        for (index, (marker_path, _)) in marker_paths.iter().enumerate() {
            if marker_installed[index] {
                restore(
                    marker_path,
                    &backup_root.join(format!("failed-marker-{index}")),
                );
            }
            if marker_backed_up[index] {
                restore(&marker_backups[index], marker_path);
            }
        }
        if destination_backed_up {
            restore(&backup_destination, destination);
        }
        drop(_gate);
        if !restoration_failures.is_empty() {
            backup.disarm();
            return Err(DownloadError::WriteFailed(
                destination.to_path_buf(),
                format!(
                    "{error}; rollback failed: {}. Recovery files kept in '{}'",
                    restoration_failures.join("; "),
                    backup_root.display()
                ),
            ));
        }
        return Err(error);
    }

    drop(_gate);
    let has_retained_state = destination_backed_up || marker_backed_up.iter().any(|backed| *backed);
    if policy.backup == BackupDisposition::Retain
        && has_retained_state
        && policy.retain_max_count > 0
    {
        backup.disarm();
        retain_install_backups(parent, policy.retain_max_count);
    }
    drop(backup);
    drop(marker_stages);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn retain_install_backups(parent: &Path, max_count: usize) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut backups = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(".lunco-install-backup-"))
        })
        .collect::<Vec<_>>();
    backups.sort_by_key(|entry| entry.file_name());
    let keep_from = backups.len().saturating_sub(max_count);
    for entry in backups.into_iter().take(keep_from) {
        // The prefix and directory check above are the complete deletion
        // authority. Policy never supplies a path or a delete operation.
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use lunco_assets_core::{cache_dir, twin_cache_dir};
    use sha2::{Digest, Sha256};

    fn test_control() -> DownloadControl<'static> {
        control_with("use_existing", "keep_existing")
    }

    fn control_with(cache: &'static str, install_mode: &'static str) -> DownloadControl<'static> {
        struct Permit(&'static str, &'static str);
        impl lunco_hooks::ScriptHook for Permit {
            fn invoke(&self, _: &lunco_hooks::HookInvocation<'_>) -> lunco_hooks::HookResult {
                use lunco_hooks::HookValue as V;
                Ok(V::map([
                    ("allow_network", V::Bool(true)),
                    ("cache", V::str(self.0)),
                    ("install_mode", V::str(self.1)),
                    ("backup", V::str("discard_after_commit")),
                    ("retain_max_count", V::Int(0)),
                    ("retry_delays_secs", V::Array(Vec::new())),
                ]))
            }
        }
        DownloadControl {
            policy: Some(std::sync::Arc::new(lunco_hooks::RegisteredHook {
                id: ASSET_DOWNLOAD_PREPARE_HOOK.into(),
                backend: "test".into(),
                deterministic: false,
                hook: std::sync::Arc::new(Permit(cache, install_mode)),
            })),
            ..Default::default()
        }
    }

    #[test]
    fn failed_transfer_closes_staging_and_allows_retry_in_literal_paths() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/input.bin", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for response in [
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut buffer = [0; 4096];
                stream.read(&mut buffer).unwrap();
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        let manifest: lunco_assets_datasets::AssetCatalog = toml::from_str(&format!(
            "[input]\nname='Input'\nurl='{url}'\ndest='подаци with spaces/input.bin'\n"
        ))
        .unwrap();
        let entry = &manifest.assets["input"];
        let root = tempfile::tempdir().unwrap();
        let destination = entry_dest_path(entry, Some(root.path())).unwrap();
        let settings = DownloadSettings {
            max_attempts: 1,
            ..Default::default()
        };
        assert!(
            download_source(entry, "input", &settings, test_control(), Some(root.path())).is_err()
        );
        assert!(!destination.exists());
        let transfers = destination.parent().unwrap().join(".lunco-transfers");
        for directory in std::fs::read_dir(transfers).unwrap() {
            let path = directory.unwrap().path();
            assert!(!path.join("payload.part").exists());
            assert!(!path.join("checkpoint.toml").exists());
        }
        download_source(entry, "input", &settings, test_control(), Some(root.path())).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"data");
        server.join().unwrap();
    }

    /// A server can answer 200 with other bytes: a resized image, or an error
    /// page. Neither may replace the installed file or be resumed later.
    #[test]
    fn unexpected_bytes_never_replace_the_installed_file() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/map.jpg", listener.local_addr().unwrap());
        let replies = [
            ("image/jpeg", "a preview"),
            ("text/html", "<html>Not here</html>"),
            ("image/jpeg", "the map"),
        ];
        let server = std::thread::spawn(move || {
            for (kind, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut request = [0; 4096];
                let count = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
                assert!(!request.contains("range:"), "resumed rejected bytes");
                let length = body.len();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nETag: \"map\"\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        let expected = hex_digest(&Sha256::digest(b"the map"));
        let manifest: lunco_assets_datasets::AssetCatalog = toml::from_str(&format!(
            "[map]\nname='Map'\nurl='{url}'\ndest='map.jpg'\nsha256='{expected}'\n"
        ))
        .unwrap();
        let entry = &manifest.assets["map"];
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("map.jpg");
        std::fs::write(&destination, b"the previous map").unwrap();
        let settings = DownloadSettings {
            max_attempts: 1,
            ..Default::default()
        };
        let download = || {
            let control = control_with("refresh", "replace");
            download_source(entry, "map", &settings, control, Some(root.path()))
        };
        for (_, body) in &replies[..2] {
            let received = hex_digest(&Sha256::digest(body.as_bytes()));
            match download() {
                Err(DownloadError::HashMismatch(want, got)) => {
                    assert_eq!((want, got), (expected.clone(), received));
                }
                other => panic!("accepted {body:?}: {other:?}"),
            }
            assert_eq!(std::fs::read(&destination).unwrap(), b"the previous map");
        }
        download().unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"the map");
        server.join().unwrap();
    }

    #[test]
    fn cancelled_source_resumes_durable_verified_prefix() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (index, response) in [
                b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"source\"\r\nConnection: close\r\n\r\nabc".as_slice(),
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: \"source\"\r\nConnection: close\r\n\r\ndef".as_slice(),
            ].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = [0u8;4096];
                let count=stream.read(&mut request).unwrap();
                if index==1 {
                    let request=String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
                    assert!(request.contains("range: bytes=3-"));
                    assert!(request.contains("if-range: \"source\""));
                }
                stream.write_all(response).unwrap();
            }
        });
        let manifest: lunco_assets_datasets::AssetCatalog = toml::from_str(&format!(
            "[test]\nname='Test'\nurl='{url}'\ndest='input.bin'\n"
        ))
        .unwrap();
        let entry = &manifest.assets["test"];
        let root = tempfile::tempdir().unwrap();
        let settings = DownloadSettings {
            max_attempts: 1,
            ..Default::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let control = DownloadControl {
            cancel: Some(cancel),
            progress: Some(Box::new(move |_, done, _| {
                if done >= 3 {
                    flag.store(true, Ordering::Release);
                }
            })),
            ..test_control()
        };
        assert!(matches!(
            download_source(entry, "test", &settings, control, Some(root.path())),
            Err(DownloadError::Cancelled)
        ));
        assert!(!root.path().join("input.bin").exists());
        download_source(entry, "test", &settings, test_control(), Some(root.path())).unwrap();
        assert_eq!(
            std::fs::read(root.path().join("input.bin")).unwrap(),
            b"abcdef"
        );
        server.join().unwrap();
    }

    #[test]
    fn cooperating_downloads_acquire_one_source_once() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            stream.read(&mut request).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata")
                .unwrap();
        });
        let manifest: lunco_assets_datasets::AssetCatalog = toml::from_str(&format!(
            "[test]\nname='Test'\nurl='{url}'\ndest='input.bin'\n"
        ))
        .unwrap();
        let entry = &manifest.assets["test"];
        let root = tempfile::tempdir().unwrap();
        let settings = DownloadSettings {
            max_attempts: 1,
            ..Default::default()
        };
        std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                download_source(entry, "a", &settings, test_control(), Some(root.path()))
            });
            let b = scope.spawn(|| {
                download_source(entry, "b", &settings, test_control(), Some(root.path()))
            });
            a.join().unwrap().unwrap();
            b.join().unwrap().unwrap();
        });
        assert_eq!(
            std::fs::read(root.path().join("input.bin")).unwrap(),
            b"data"
        );
        server.join().unwrap();
    }

    /// A 20.47 km square of the Moon in 10 m samples (8 MiB), strips of 16
    /// rows, each sample holding its own index.
    fn lunar_band() -> Vec<u8> {
        use tiff::encoder::{TiffEncoder, colortype};
        let mut bytes = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut bytes).unwrap();
            let mut image = encoder.new_image::<colortype::Gray16>(2048, 2048).unwrap();
            image.rows_per_strip(16).unwrap();
            let geo =
                lunco_geotiff::GeoTransform::centred_square(20_470.0, 2048, 1_737_400.0, 0.0, 0.0);
            lunco_geotiff::write_geo_tags(image.encoder(), &geo, "Moon 2000").unwrap();
            let samples: Vec<u16> = (0..2048 * 2048).map(|i| i as u16).collect();
            image.write_data(&samples).unwrap();
        }
        bytes.into_inner()
    }

    /// Serve `body` with byte ranges until the listener is dropped; count the
    /// bytes sent.
    fn serve_ranges(body: Vec<u8>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/band.tif", listener.local_addr().unwrap());
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = sent.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut range = (0, body.len() - 1);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (a, b) = value.trim().split_once('-').unwrap();
                        range = (
                            a.parse().unwrap(),
                            b.parse::<usize>().unwrap().min(body.len() - 1),
                        );
                    }
                }
                let (a, b) = range;
                let mut reply = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\nConnection: close\r\n\r\n",
                    b - a + 1,
                    body.len()
                )
                .into_bytes();
                reply.extend_from_slice(&body[a..=b]);
                counter.fetch_add(b - a + 1, std::sync::atomic::Ordering::Relaxed);
                let _ = stream.write_all(&reply);
            }
        });
        (url, sent)
    }

    #[test]
    fn a_window_reads_part_of_a_remote_geotiff_and_installs_it_georeferenced() {
        let band = lunar_band();
        let (url, sent) = serve_ranges(band.clone());
        let manifest: lunco_assets_datasets::AssetCatalog = toml::from_str(&format!(
            "[field]\nname='Field'\nurl='{url}'\ndest='field/B04.tif'\n\
             window={{min_lat=-0.002, min_lon=-0.002, max_lat=0.002, max_lon=0.002}}\n"
        ))
        .unwrap();
        manifest.validate().unwrap();
        let entry = &manifest.assets["field"];
        let root = tempfile::tempdir().unwrap();
        let settings = DownloadSettings {
            max_attempts: 1,
            ..Default::default()
        };
        download_source(entry, "field", &settings, test_control(), Some(root.path())).unwrap();
        let sent = sent.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            sent < band.len() / 8,
            "fetched {sent} of {} bytes",
            band.len()
        );

        let installed = std::fs::read(root.path().join("field/B04.tif")).unwrap();
        let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(installed)).unwrap();
        let raster = lunco_geotiff::read_source_raster(&mut decoder)
            .unwrap()
            .unwrap();
        let (width, height) = decoder.dimensions().unwrap();
        // ±0.002° on a 1737.4 km sphere is ±61 m: about 12 samples plus margin.
        assert!(
            (12..=20).contains(&width) && (12..=20).contains(&height),
            "{width} x {height}"
        );
        // The window's own coordinates of the centre, against the source's.
        let [x, y] = raster.pixel_at(0.0, 0.0);
        let mut source = tiff::decoder::Decoder::new(std::io::Cursor::new(band)).unwrap();
        let [sx, sy] = lunco_geotiff::read_source_raster(&mut source)
            .unwrap()
            .unwrap()
            .pixel_at(0.0, 0.0);
        let (x0, y0) = (sx - x, sy - y);
        assert!((x0 - x0.round()).abs() < 1e-6 && (y0 - y0.round()).abs() < 1e-6);
        let samples = match decoder.read_image().unwrap() {
            tiff::decoder::DecodingResult::U16(samples) => samples,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            samples[0],
            (y0.round() as usize * 2048 + x0.round() as usize) as u16
        );

        // A window outside the raster is a readable failure.
        let far: lunco_assets_datasets::AssetCatalog = toml::from_str(&format!(
            "[far]\nname='Far'\nurl='{url}'\ndest='far.tif'\n\
             window={{min_lat=10.0, min_lon=10.0, max_lat=10.1, max_lon=10.1}}\n"
        ))
        .unwrap();
        let error = download_source(
            &far.assets["far"],
            "far",
            &settings,
            test_control(),
            Some(root.path()),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("window lies outside the raster"), "{error}");
        // A window over an archive is refused by the catalog.
        let archive: lunco_assets_datasets::AssetCatalog = toml::from_str(
            "[a]\nname='A'\nurl='https://example.invalid/a.tar.gz'\ndest='a'\n\
             window={min_lat=0.0, min_lon=0.0, max_lat=1.0, max_lon=1.0}\n",
        )
        .unwrap();
        assert!(archive.validate().is_err());
    }

    #[test]
    fn scratch_name_is_opaque_and_cross_platform() {
        let scratch = scratch_name(10_737, 0);
        assert_eq!(scratch, "lunco_10737_0");
        assert!(!scratch.contains('/'));
        assert!(!scratch.contains('\\'));
    }

    #[test]
    fn safe_rel_dest_accepts_plain_relative() {
        assert!(lunco_assets_path::is_safe_relative_path(
            "terrain/apollo15/.cache/dtm.tif"
        ));
        assert!(lunco_assets_path::is_safe_relative_path(
            "textures/moon.png"
        ));
        assert!(lunco_assets_path::is_safe_relative_path(
            "fonts/DejaVuSans.ttf"
        ));
    }

    #[test]
    fn safe_rel_dest_rejects_traversal_and_absolute() {
        // Parent escape — the whole point of the guard.
        assert!(!lunco_assets_path::is_safe_relative_path("../escape.tif"));
        assert!(!lunco_assets_path::is_safe_relative_path(
            "terrain/../../escape.tif"
        ));
        assert!(!lunco_assets_path::is_safe_relative_path("a/../b/../../x"));
        // Absolute (Unix + Windows drive).
        assert!(!lunco_assets_path::is_safe_relative_path("/etc/passwd"));
        assert!(!lunco_assets_path::is_safe_relative_path("C:/Users/x"));
        // Backslash is a traversal vector on Windows; reject everywhere.
        assert!(!lunco_assets_path::is_safe_relative_path(r"terrain\..\x"));
        // Empty / leading-slash-adjacent.
        assert!(!lunco_assets_path::is_safe_relative_path(""));
        assert!(!lunco_assets_path::is_safe_relative_path("."));
        assert!(!lunco_assets_path::is_safe_relative_path(".."));
    }

    /// A `dest_root = Some(twin)` download that fails the traversal guard
    /// must error *before* touching the network — the manifest's `url` is a
    /// bogus local string so a real fetch would also fail, but the guard is
    /// the thing under test and it fires first.
    #[test]
    fn twin_download_rejects_unsafe_dest_without_network() {
        let entry = AssetEntry {
            name: "evil".into(),
            version: None,
            url: "http://0.0.0.0:0/never-fetched".into(),
            dest: Some("../escape.tif".into()),
            extract: None,
            shared: false,
            sha256: None,
            recommended: false,
            auto: false,
            refresh_hours: None,
            window: None,
            composite: None,
            process: None,
            bundle: Vec::new(),
            package_only: false,
            extra: Default::default(),
        };
        let err = download_source(
            &entry,
            "evil",
            &DownloadSettings::default(),
            DownloadControl::default(),
            Some(std::path::Path::new("/tmp")),
        )
        .expect_err("traversal must be rejected");
        assert!(matches!(err, DownloadError::InvalidDeclaration(_)));
    }

    #[test]
    fn every_download_scope_rejects_unsafe_dest_before_resolution() {
        let entry = AssetEntry {
            name: "evil".into(),
            version: None,
            url: "https://example.invalid/never-fetched".into(),
            dest: Some("../escape.tif".into()),
            extract: None,
            shared: false,
            sha256: None,
            recommended: false,
            auto: false,
            refresh_hours: None,
            window: None,
            composite: None,
            process: None,
            bundle: Vec::new(),
            package_only: false,
            extra: Default::default(),
        };
        let mut entry = entry;
        for shared in [false, true] {
            entry.shared = shared;
            for destination in [
                "../escape.tif",
                "C:/escape.tif",
                "terrain/NUL.tif",
                "terrain/file:stream",
            ] {
                entry.dest = Some(destination.into());
                for root in [None, Some(Path::new("owned-cache"))] {
                    let error = entry_dest_path(&entry, root)
                        .expect_err("every scope must enforce portable containment");
                    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
                }
            }
        }
    }

    /// The default is the Twin's cache; `shared = true` selects the global
    /// write owner. Both locations remain readable through the Twin URI.
    #[test]
    fn a_twins_download_lands_in_that_twins_cache_unless_it_opts_into_the_shared_pool() {
        let twin_cache = twin_cache_dir(std::path::Path::new("/tmp/twin"));
        let mut entry = AssetEntry {
            name: "dtm".into(),
            version: None,
            url: "https://example.invalid/NAC_DTM.TIF".into(),
            dest: None,
            extract: None,
            shared: false,
            sha256: None,
            recommended: false,
            auto: false,
            refresh_hours: None,
            window: None,
            composite: None,
            process: None,
            bundle: Vec::new(),
            package_only: false,
            extra: Default::default(),
        };

        // Default: Twin-local pool.
        let local = entry_dest_path(&entry, Some(&twin_cache)).expect("safe local destination");
        assert!(
            local.starts_with(&twin_cache),
            "expected the twin cache, got {}",
            local.display()
        );
        assert!(local.ends_with("NAC_DTM.TIF"));

        // Opt-in: the global cache, whatever owner root was offered.
        entry.shared = true;
        let shared = entry_dest_path(&entry, Some(&twin_cache)).expect("shared destination");
        assert!(
            !shared.starts_with(&twin_cache) && shared.starts_with(cache_dir()),
            "shared = true must reach the global pool, got {}",
            shared.display()
        );

        entry.dest = Some("terrain/apollo15/dtm.tif".into());
        assert_eq!(
            entry_dest_path(&entry, Some(&twin_cache)).expect("shared authored destination"),
            cache_dir().join("terrain/apollo15/dtm.tif")
        );

        // An authored `dest` is still twin-relative.
        entry.shared = false;
        entry.dest = Some("terrain/apollo15/dtm.tif".into());
        assert_eq!(
            entry_dest_path(&entry, Some(&twin_cache)).expect("safe authored destination"),
            twin_cache.join("terrain/apollo15/dtm.tif")
        );
    }

    #[test]
    fn staged_install_replaces_a_directory_and_version_as_one_commit() {
        let root = tempfile::tempdir().expect("temporary install root");
        let staged = root.path().join(".download-stage");
        let destination = root.path().join("library");
        lunco_storage::ensure_directory_sync(&staged).expect("create staging directory");
        lunco_storage::write_file_sync(&staged.join("package.mo"), b"new")
            .expect("write staged payload");
        lunco_storage::ensure_directory_sync(&destination).expect("create old destination");
        lunco_storage::write_file_sync(&destination.join("package.mo"), b"old")
            .expect("write old payload");

        install_staged_path(
            &staged,
            &destination,
            Some("4.1.0"),
            None,
            &DownloadPolicy::default(),
            &DownloadControl::default(),
        )
        .expect("install staged directory");

        assert_eq!(
            lunco_storage::read_text_file_sync(&destination.join("package.mo"))
                .expect("read installed"),
            "new"
        );
        assert_eq!(
            lunco_storage::read_text_file_sync(&destination.join(".version"))
                .expect("read version"),
            "4.1.0"
        );
        assert!(
            matches!(
                lunco_storage::entry_kind_file_sync(&staged),
                Err(lunco_storage::StorageError::NotFound)
            ),
            "staging tree must be moved, not copied"
        );
        assert!(
            lunco_storage::read_directory_sync(root.path())
                .expect("list install root")
                .iter()
                .all(|entry| {
                    entry
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_none_or(|name| !name.starts_with(".lunco-install-backup-"))
                })
        );
    }

    #[test]
    fn download_policy_accepts_only_the_closed_typed_decision() {
        let policy = parse_download_policy(lunco_hooks::HookValue::map([
            ("allow_network", lunco_hooks::HookValue::Bool(false)),
            ("cache", lunco_hooks::HookValue::str("refresh")),
            ("install_mode", lunco_hooks::HookValue::str("replace")),
            ("backup", lunco_hooks::HookValue::str("retain")),
            ("retain_max_count", lunco_hooks::HookValue::Int(2)),
            (
                "retry_delays_secs",
                lunco_hooks::HookValue::Array(vec![
                    lunco_hooks::HookValue::Int(1),
                    lunco_hooks::HookValue::Int(2),
                ]),
            ),
        ]))
        .expect("valid policy");
        assert!(!policy.allow_network);
        assert!(policy.cache_refresh);
        assert_eq!(policy.install_mode, InstallMode::Replace);
        assert_eq!(policy.backup, BackupDisposition::Retain);
        assert_eq!(policy.retain_max_count, 2);
    }

    #[test]
    fn download_policy_rejects_unknown_and_unsafe_retention_choices() {
        let unknown = parse_download_policy(lunco_hooks::HookValue::map([
            ("allow_network", lunco_hooks::HookValue::Bool(true)),
            ("cache", lunco_hooks::HookValue::str("use_existing")),
            ("install_mode", lunco_hooks::HookValue::str("keep_existing")),
            (
                "backup",
                lunco_hooks::HookValue::str("discard_after_commit"),
            ),
            ("retain_max_count", lunco_hooks::HookValue::Int(0)),
            (
                "retry_delays_secs",
                lunco_hooks::HookValue::Array(Vec::new()),
            ),
            ("delete_path", lunco_hooks::HookValue::str("/tmp")),
        ]));
        assert!(matches!(unknown, Err(DownloadError::PolicyInvalid(_))));

        let zero_retention = parse_download_policy(lunco_hooks::HookValue::map([
            ("allow_network", lunco_hooks::HookValue::Bool(true)),
            ("cache", lunco_hooks::HookValue::str("use_existing")),
            ("install_mode", lunco_hooks::HookValue::str("replace")),
            ("backup", lunco_hooks::HookValue::str("retain")),
            ("retain_max_count", lunco_hooks::HookValue::Int(0)),
            (
                "retry_delays_secs",
                lunco_hooks::HookValue::Array(Vec::new()),
            ),
        ]));
        assert!(matches!(
            zero_retention,
            Err(DownloadError::PolicyInvalid(_))
        ));
    }

    #[test]
    fn cancelled_staged_install_leaves_the_previous_payload_intact() {
        let root = tempfile::tempdir().expect("temporary install root");
        let staged = root.path().join(".download-stage");
        let destination = root.path().join("asset.bin");
        lunco_storage::write_file_sync(&staged, b"new").expect("write staged payload");
        lunco_storage::write_file_sync(&destination, b"old").expect("write old payload");
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let control = DownloadControl {
            cancel: Some(cancel),
            ..DownloadControl::default()
        };

        assert!(matches!(
            install_staged_path(
                &staged,
                &destination,
                None,
                None,
                &DownloadPolicy::default(),
                &control,
            ),
            Err(DownloadError::Cancelled)
        ));
        assert_eq!(
            lunco_storage::read_text_file_sync(&destination).expect("read old payload"),
            "old"
        );
        assert!(
            lunco_storage::entry_kind_file_sync(&staged).is_ok(),
            "the caller-owned staging guard must retain the cancelled payload until it drops"
        );
    }
}
