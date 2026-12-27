//! CLI tool for managing LunCoSim assets.
//!
//! Reads the engine's manifests from `assets/manifests/*.toml` (one file per
//! GROUP, named for it) and handles download, verification, and listing. A
//! Twin's own `Assets.toml` is reached with `-t <DIR>` instead.
//!
//! Usage:
//!   cargo run -p lunco-assets -- download            # download every group
//!   cargo run -p lunco-assets -- download -g modelica  # download one group
//!   cargo run -p lunco-assets -- download --bundle lunica-native
//!   cargo run -p lunco-assets -- process             # process all downloaded assets
//!   cargo run -p lunco-assets -- process -g celestial  # process one group
//!   cargo run -p lunco-assets -- list                # list every group
//!   cargo run -p lunco-assets -- list -g celestial     # list one group

// Native-only CLI on the documented `clippy.toml` allow-list — owns
// raw `std::fs` access to the on-disk asset cache.
#![cfg_attr(not(target_arch = "wasm32"), allow(clippy::disallowed_methods))]

#[cfg(not(target_arch = "wasm32"))]
use lunco_assets::{
    cli_datasets::verify_twin,
    cli_download as download,
    cli_process::{Quality, process_all_groups, process_for_twin, process_group},
};
#[cfg(not(target_arch = "wasm32"))]
use lunco_assets_datasets::{
    entry_artifact_path, entry_dest_path, extracted_file_integrity_marker,
    installed_destination_present, processed_output_present,
};
#[cfg(not(target_arch = "wasm32"))]
use lunco_settings::DownloadSettings;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();

    if args.is_empty() {
        print_usage();
        return;
    }

    let mut group: Option<&str> = None;
    let mut action: Option<&str> = None;
    // `-a NAME` / `--asset NAME` — download only one asset by its key
    // (the header in Assets.toml: `[dejavu_sans]` → key "dejavu_sans"),
    // searching every crate's manifest. Saves re-downloading the full
    // workspace asset set just to refresh a single font / texture.
    let mut asset_key: Option<&str> = None;
    // `-t DIR` / `--twin DIR` — target a **Twin folder** instead of the
    // workspace. The folder's `Assets.toml` is read directly (no Cargo
    // workspace membership needed) and each asset's `dest` resolves against
    // the Twin root, so files download *into* the Twin. Lets a standalone
    // project (e.g. a school twin on disk) self-provision its terrain DTM,
    // models, etc. Mutually exclusive with `-p`; composes with `-a KEY` to
    // fetch/process a single Twin asset.
    let mut twin_dir: Option<&str> = None;
    // `--quality coarse|good` (process only) — quick-start knob. `coarse`
    // quarters each entry's `target_resolution` (floor 64) for a fast first
    // bake; `good` (default) bakes as authored. The bake key includes the
    // effective resolution, so switching quality rebakes exactly the
    // affected outputs and nothing silently serves the wrong tier.
    let mut quality = Quality::Good;
    let mut force = false;
    let mut parallel_limit: Option<usize> = None;
    let mut binary: Option<&str> = None;
    let mut stage_cache: Option<&str> = None;
    let mut stage_destination: Option<&str> = None;
    let mut bundle_target: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "download" | "list" | "process" | "stage" | "verify" => action = Some(args[i].as_str()),
            "-g" | "--group" => {
                i += 1;
                group = args.get(i).map(|s| s.as_str());
            }
            "-a" | "--asset" => {
                i += 1;
                asset_key = args.get(i).map(|s| s.as_str());
            }
            "-t" | "--twin" => {
                i += 1;
                twin_dir = args.get(i).map(|s| s.as_str());
            }
            "-j" | "--parallel" => {
                i += 1;
                let Some(value) = args.get(i).and_then(|s| s.parse::<usize>().ok()) else {
                    eprintln!("Error: --parallel expects an integer between 1 and 64");
                    std::process::exit(1);
                };
                if !DownloadSettings::MAX_PARALLEL_DOWNLOADS_RANGE.contains(&value) {
                    eprintln!("Error: --parallel expects an integer between 1 and 64");
                    std::process::exit(1);
                }
                parallel_limit = Some(value);
            }
            "--force" => force = true,
            "--quality" => {
                i += 1;
                match args.get(i).map(|s| s.as_str()) {
                    Some("coarse") => quality = Quality::Coarse,
                    Some("good") => quality = Quality::Good,
                    other => {
                        eprintln!(
                            "Error: --quality expects `coarse` or `good`, got {:?}",
                            other.unwrap_or("<nothing>")
                        );
                        return;
                    }
                }
            }
            "--binary" => {
                i += 1;
                binary = args.get(i).map(|s| s.as_str());
            }
            "--cache" => {
                i += 1;
                stage_cache = args.get(i).map(|s| s.as_str());
            }
            "--destination" => {
                i += 1;
                stage_destination = args.get(i).map(|s| s.as_str());
            }
            "--bundle" => {
                i += 1;
                bundle_target = args.get(i).map(|s| s.as_str());
            }
            "--help" | "-h" => {
                print_usage();
                return;
            }
            _ => {
                eprintln!("Unknown argument: {}", args[i]);
                print_usage();
                return;
            }
        }
        i += 1;
    }

    let Some(action) = action else {
        eprintln!("Error: no action specified");
        print_usage();
        return;
    };

    let settings = lunco_settings::load_section_from_disk::<DownloadSettings>();
    let parallel = parallel_limit.unwrap_or(settings.max_parallel_downloads);

    // `--twin` selects the Twin download/process/list path, which reads the
    // folder's own Assets.toml and resolves dests against the Twin root.
    // `-a KEY` composes with it: a school twin that lists every candidate
    // territory would otherwise pull multiple GB on each provisioning run.
    if let Some(dir) = twin_dir {
        let twin_root = match std::fs::canonicalize(dir) {
            Ok(root) => root,
            Err(error) => {
                eprintln!("Error: Twin root: {error}");
                std::process::exit(1);
            }
        };
        let result = match (action, asset_key) {
            ("download", Some(key)) => {
                download::download_one_for_twin(&twin_root, key, parallel, &settings)
                    .map_err(|e| e.to_string())
            }
            ("download", None) => {
                download::download_all_for_twin_with_limit(&twin_root, parallel, &settings)
                    .map_err(|e| e.to_string())
            }
            ("process", key) => process_for_twin(&twin_root, key, quality, force),
            ("verify", key) => verify_twin(&twin_root, key),
            ("list", _) => download::list_for_twin(&twin_root).map_err(|e| e.to_string()),
            ("stage", _) => Err("stage cannot be used with --twin".to_string()),
            _ => Err("invalid arguments for --twin".to_string()),
        };
        if let Err(e) = result {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    let result = match action {
        "download" => {
            if let Some(bundle) = bundle_target {
                if group.is_some() || asset_key.is_some() {
                    Err("--bundle cannot be combined with --group or --asset".to_string())
                } else {
                    download::download_all_for_bundle_with_limit(bundle, parallel, &settings)
                        .map_err(|e| e.to_string())
                }
            } else if let Some(key) = asset_key {
                // `-a` targets a single asset in any group. Takes precedence
                // over `-g` (one asset is more specific than one group).
                download::download_one_engine(key, parallel, &settings).map_err(|e| e.to_string())
            } else if let Some(g) = group {
                download::download_all_for_group_with_limit(g, parallel, &settings)
                    .map_err(|e| e.to_string())
            } else {
                download::download_all_engine(parallel, &settings).map_err(|e| e.to_string())
            }
        }
        "process" => {
            if let Some(g) = group {
                process_group(g, force)
            } else {
                process_all_groups(force)
            }
        }
        "list" => {
            if let Some(g) = group {
                download::list_group(g).map_err(|e| e.to_string())
            } else {
                list_all_groups()
            }
        }
        "stage" => {
            let binary = binary.ok_or_else(|| "stage requires --binary".to_string());
            let cache = stage_cache
                .map(PathBuf::from)
                .unwrap_or_else(lunco_assets_core::cache_dir);
            let destination = stage_destination
                .map(PathBuf::from)
                .ok_or_else(|| "stage requires --destination".to_string());
            match (binary, destination) {
                (Ok(binary), Ok(destination)) => stage_engine_bundle(binary, &cache, &destination),
                (Err(error), _) | (_, Err(error)) => Err(error),
            }
        }
        _ => Err("invalid arguments".to_string()),
    };

    if let Err(e) = result {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}

/// List every engine manifest group.
#[cfg(not(target_arch = "wasm32"))]
fn list_all_groups() -> Result<(), String> {
    let manifests = lunco_assets_catalog::engine_catalogs().map_err(|error| error.to_string())?;
    for (group, _) in manifests {
        println!();
        download::list_group(&group).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Stage the complete set of manifest-declared artifacts for one binary. The
/// manifest owns both the artifact path and the package target; this command
/// only materialises that declaration into a bundle directory.
#[cfg(not(target_arch = "wasm32"))]
fn stage_engine_bundle(
    binary: &str,
    cache_root: &std::path::Path,
    destination: &std::path::Path,
) -> Result<(), String> {
    let mut staged = std::collections::BTreeSet::new();
    let mut artifacts = 0;
    for (group, path) in lunco_assets_catalog::engine_catalogs().map_err(|e| e.to_string())? {
        let manifest =
            lunco_assets_catalog::load_file(&path).map_err(|e| format!("{group}: {e}"))?;
        for (key, entry) in manifest.assets {
            if !entry.bundled_for(binary) {
                continue;
            }
            let source = entry_dest_path(&entry, Some(cache_root))
                .map_err(|e| format!("{group}/{key}: invalid source path: {e}"))?;
            let artifact = entry_artifact_path(&entry, cache_root, None)
                .map_err(|e| format!("{group}/{key}: invalid artifact path: {e}"))?;
            let complete = match &entry.process {
                Some(process) => processed_output_present(&artifact, process, Some(&source)),
                None => installed_destination_present(&entry, &artifact),
            };
            if !complete {
                return Err(format!(
                    "{group}/{key}: bundled artifact is missing or invalid at {}",
                    artifact.display()
                ));
            }
            let marker = if entry.process.is_none() {
                extracted_file_integrity_marker(&entry, &artifact)
            } else {
                None
            };
            for path in std::iter::once(artifact).chain(marker) {
                let relative = path.strip_prefix(cache_root).map_err(|_| {
                    format!(
                        "{group}/{key}: bundle file {} is outside cache {}",
                        path.display(),
                        cache_root.display()
                    )
                })?;
                let relative = lunco_assets_path::slashed(relative);
                if !staged.insert(relative.clone()) {
                    return Err(format!(
                        "{group}/{key}: bundle file collides with another bundled dataset: {relative}"
                    ));
                }
                copy_bundle_path(&path, &destination.join(&relative))
                    .map_err(|e| format!("{group}/{key}: cannot stage {}: {e}", path.display()))?;
                println!("  staged {relative}");
            }
            artifacts += 1;
        }
    }
    println!("staged {artifacts} artifact(s) for {binary}");
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn copy_bundle_path(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("symlink is not a package artifact: {}", source.display()),
        ));
    }
    if metadata.is_file() {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source, destination)?;
        return Ok(());
    }
    if !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unsupported package artifact: {}", source.display()),
        ));
    }
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        copy_bundle_path(&entry.path(), &destination.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn print_usage() {
    println!("LunCoSim Asset Manager");
    println!();
    println!("Usage:");
    println!("  cargo run -p lunco-assets -- download              Download every declared asset");
    println!("  cargo run -p lunco-assets -- download -g GROUP     Download one manifest group");
    println!("  cargo run -p lunco-assets -- download -a KEY       Download a single asset by key");
    println!(
        "  cargo run -p lunco-assets -- download --bundle TARGET  Download package-declared assets"
    );
    println!(
        "  cargo run -p lunco-assets -- download -t DIR       Download a Twin folder's assets (into the Twin)"
    );
    println!(
        "  cargo run -p lunco-assets -- download -t DIR -a KEY  Download one Twin asset by key (skips the rest)"
    );
    println!(
        "  cargo run -p lunco-assets -- process  -t DIR -a KEY  Process one Twin asset by key"
    );
    println!(
        "  cargo run -p lunco-assets -- process  -t DIR --quality coarse   Quick-start bake (¼ resolution; re-run with `good` for full)"
    );
    println!("  cargo run -p lunco-assets -- process               Process all downloaded assets");
    println!("  cargo run -p lunco-assets -- process -g GROUP      Process one manifest group");
    println!("  cargo run -p lunco-assets -- process  -t DIR       Process a Twin folder's assets");
    println!("  cargo run -p lunco-assets -- list                  List every declared asset");
    println!("  cargo run -p lunco-assets -- list -g GROUP         List one manifest group");
    println!("  cargo run -p lunco-assets -- list -t DIR           List a Twin folder's assets");
    println!(
        "  cargo run -p lunco-assets -- verify -t DIR [-a KEY]  Verify complete required artifacts"
    );
    println!("  cargo run -p lunco-assets -- stage --binary BIN --cache DIR --destination DIR");
    println!();
    println!(
        "  --force with process reruns all steps and retains the last good bundle on failure."
    );
    println!("Process kinds (in an Assets.toml [name.process] section):");
    println!(
        "  kind = \"pipeline\" ordered native/custom steps publishing a validated artifact bundle"
    );
    println!("  kind = \"texture\"  resize/re-encode an image (PNG/JPEG/TIFF/...) [default]");
    println!(
        "  kind = \"gltf\"     normalize Draco geometry in a .glb (WebP extension conversion pending)"
    );
    println!(
        "  kind = \"dem\"      crop a square georeferenced float64 heightmap from a raw DTM (GeoTIFF or PDS3 .IMG)"
    );
    println!(
        "  kind = \"map\"      crop a co-registered ortho/shade/slope raster to the same ROI as an 8-bit PNG layer map"
    );
    println!(
        "  kind = \"albedo\"   bake a stable material albedo from a calibrated raster or illumination-bearing orthophoto"
    );
    println!("  kind = \"normalmap\" derive a world-space normal-map PNG from a DTM crop");
    println!("  kind = \"coverage\" source coverage mask aligned with the DEM node grid");
    println!();
    println!("Examples:");
    println!("  cargo run -p lunco-assets -- download -p lunco-modelica-core");
    println!("  cargo run -p lunco-assets -- download -a dejavu_sans");
    println!("  cargo run -p lunco-assets -- download -t /path/to/my_twin");
    println!("  cargo run -p lunco-assets -- process  -t /path/to/my_twin");
    println!("  cargo run -p lunco-assets -- process -p lunco-celestial");
    println!("  cargo run -p lunco-assets -- list");
}
