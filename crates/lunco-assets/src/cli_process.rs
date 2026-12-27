//! Command-line preparation of downloaded catalog entries through the shared
//! processing operations.
use lunco_assets_datasets::{AssetEntry, ProcessConfig};
use lunco_assets_processing::process;
use std::path::{Path, PathBuf};

/// Resolution preset of a command-line preparation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// A quarter of each authored resolution (floor 64) for a quick first bake.
    Coarse,
    /// The authored resolution.
    Good,
}

/// Process every `[*.process]` entry in a folder's `Assets.toml`.
///
/// Each entry's *source* is selected from its declared cache destination, so
/// download and processing cannot disagree. `twin_root` is forwarded to
/// `process_asset` so
/// `output_root = "twin"` writes land inside the Twin; `None` for engine groups.
/// `only_key` narrows the run to one entry, so a single territory can be
/// re-baked without touching every other entry's sources.
fn process_filtered(
    manifest_path: &Path,
    twin_root: Option<&Path>,
    only_key: Option<&str>,
    quality: Quality,
    force: bool,
) -> Result<(), String> {
    let manifest = lunco_assets_catalog::load_file(manifest_path)
        .map_err(|e| format!("Failed to read {}: {}", manifest_path.display(), e))?;

    if let Some(key) = only_key {
        if !manifest.assets.contains_key(key) {
            return Err(format!("no asset `{}` in {}", key, manifest_path.display()));
        }
    }

    let decode_budget = decode_budget(twin_root)?;
    let mut processed = 0;
    for (key, entry) in &manifest.assets {
        if only_key.is_some_and(|k| k != key) {
            continue;
        }
        let Some(config) = &entry.process else {
            continue;
        };
        let source_path =
            match lunco_assets_datasets::source_cache_path(entry, &local_cache_root(twin_root)) {
                Ok(path) => path,
                Err(error) if only_key.is_some() => {
                    return Err(format!(
                        "{key}: {error}; request the dataset before processing"
                    ));
                }
                Err(error) => {
                    println!("  skipping {key}: {error}");
                    continue;
                }
            };
        process_entry(
            key,
            entry,
            config,
            &source_path,
            twin_root,
            quality,
            force,
            decode_budget,
        )?;
        processed += 1;
    }

    if processed == 0 {
        println!(
            "  No assets with [process] section in {}",
            manifest_path.display()
        );
    } else {
        println!("  {} asset(s) processed", processed);
    }

    Ok(())
}

/// Prepare one entry's artifact from its verified source.
pub(crate) fn process_entry(
    key: &str,
    entry: &AssetEntry,
    config: &ProcessConfig,
    source_path: &Path,
    twin_root: Option<&Path>,
    quality: Quality,
    force: bool,
    decode_budget: u64,
) -> Result<(), String> {
    println!("  processing {key}...");
    // `Coarse` is a derived config, not an edit: the bake key hashes
    // the EFFECTIVE config, so coarse and good outputs never alias.
    let mut cfg = config.clone();
    if quality == Quality::Coarse {
        if let Some([w, h]) = cfg.target_resolution {
            cfg.target_resolution = Some([(w / 4).max(64), (h / 4).max(64)]);
        }
        if let Some(pipeline) = &mut cfg.pipeline {
            for step in &mut pipeline.steps {
                if let Some(values) = step
                    .parameters
                    .get_mut("target_resolution")
                    .and_then(toml::Value::as_array_mut)
                {
                    for value in values {
                        let n = value
                            .as_integer()
                            .ok_or_else(|| "step resolution must contain integers".to_string())?;
                        *value = (n / 4).max(64).into();
                    }
                }
            }
            for artifact in &mut pipeline.artifacts {
                if let Some([w, h]) = artifact.dimensions {
                    artifact.dimensions = Some([(w / 4).max(64), (h / 4).max(64)]);
                }
            }
        }
    }
    process::process_asset(
        source_path,
        &cfg,
        &lunco_assets_datasets::dataset_cache_root(&local_cache_root(twin_root), entry.shared),
        twin_root,
        &process::ProcessControl::unrestricted()
            .with_force(force)
            .with_texture_decode_budget(decode_budget),
    )
    .map_err(|e| format!("Failed to process {key}: {e}"))
}

/// Largest texture the owner of the entries lets a preparation decode.
pub(crate) fn decode_budget(twin_root: Option<&Path>) -> Result<u64, String> {
    let settings =
        lunco_settings::load_section_from_disk::<lunco_settings::AssetProcessingSettings>();
    let manifest = match twin_root {
        Some(root) => crate::cli_datasets::open_twin(root)?.manifest,
        None => None,
    };
    crate::settings::texture_decode_budget(
        &settings,
        manifest
            .as_ref()
            .and_then(|m| m.setting(crate::settings::TWIN_TEXTURE_DECODE_MAX_BYTES)),
    )
}

fn local_cache_root(twin_root: Option<&Path>) -> PathBuf {
    twin_root
        .map(lunco_assets_core::twin_cache_dir)
        .unwrap_or_else(lunco_assets_core::cache_dir)
}

/// Process one engine manifest group (`assets/manifests/<group>.toml`).
pub fn process_group(group: &str, force: bool) -> Result<(), String> {
    println!("Processing `{group}`...");
    process_filtered(
        &lunco_assets_catalog::engine_catalog_path(group).map_err(|error| error.to_string())?,
        None,
        None,
        Quality::Good,
        force,
    )
}

/// Process every engine manifest group.
pub fn process_all_groups(force: bool) -> Result<(), String> {
    let manifests = lunco_assets_catalog::engine_catalogs().map_err(|error| error.to_string())?;
    for (group, _) in manifests {
        process_group(&group, force)?;
    }
    Ok(())
}

/// Process a Twin folder's `[*.process]` entries: sources and twin-targeted
/// outputs both resolve against the Twin root. `only_key` narrows to one entry.
pub fn process_for_twin(
    twin_root: &Path,
    only_key: Option<&str>,
    quality: Quality,
    force: bool,
) -> Result<(), String> {
    process_filtered(
        &lunco_assets_catalog::twin_catalog_path(twin_root).map_err(|error| error.to_string())?,
        Some(twin_root),
        only_key,
        quality,
        force,
    )
}
