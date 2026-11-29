//! Command-line catalog selection and presentation; transfers use the same single-source primitive as the application.
use lunco_assets_datasets::{
    AssetCatalog, AssetEntry, DatasetRegistry, DatasetScope, entry_dest_path,
    installed_destination_present,
};
use lunco_assets_download::download::{
    DownloadControl, DownloadError, DownloadPhase, download_source,
};
use lunco_settings::DownloadSettings;
use std::path::{Path, PathBuf};

/// CLI acquisition of an explicitly requested declaration and all its inputs.
/// Runtime provisioning instead consumes the authored plan's ordered source IDs.
#[cfg(not(target_arch = "wasm32"))]
fn download_asset(
    entry: &AssetEntry,
    key: &str,
    settings: &DownloadSettings,
    dest_root: Option<&Path>,
    limit: usize,
) -> Result<(), DownloadError> {
    let destination = dest_root.map(Path::to_path_buf);
    download_entries_with_limit(
        key,
        vec![(key.to_owned(), entry.clone())],
        limit,
        settings,
        move |_| destination.clone(),
    )
}

fn acquisition_plan(
    policy: &lunco_hooks::RegisteredHook,
    key: &str,
    entry: &AssetEntry,
) -> Result<Vec<String>, DownloadError> {
    use lunco_hooks::HookValue as V;
    let mut expected = std::collections::BTreeSet::from(["source".to_owned()]);
    if let Some(recipe) = entry.process.as_ref().and_then(|p| p.pipeline.as_ref()) {
        expected.extend(recipe.sources.keys().cloned());
    }
    let facts = V::map([(
        "requests",
        V::Array(vec![V::map([
            ("id", V::str(key)),
            ("required_for_scene", V::Bool(false)),
            ("processed", V::Bool(entry.process.is_some())),
            ("inputs_ready", V::Bool(false)),
            ("intent", V::str("acquire")),
            ("force", V::Bool(false)),
            ("remaining", V::Unit),
            (
                "inputs",
                V::Array(
                    expected
                        .iter()
                        .map(|id| V::map([("id", V::str(id)), ("state", V::str("missing"))]))
                        .collect(),
                ),
            ),
        ])]),
    )]);
    let output = policy
        .invoke(&lunco_hooks::HookInvocation::unclassified(&[facts]))
        .map_err(|error| DownloadError::PolicyInvalid(error.to_string()))?;
    let invalid = || {
        DownloadError::PolicyInvalid(
            "acquisition plan must cover exactly the authorized sources".into(),
        )
    };
    let V::Array(jobs) = output else {
        return Err(invalid());
    };
    let [job] = jobs.as_slice() else {
        return Err(invalid());
    };
    if job.get("id").and_then(V::as_str) != Some(key) {
        return Err(invalid());
    }
    let Some(V::Array(steps)) = job.get("steps") else {
        return Err(invalid());
    };
    let [step] = steps.as_slice() else {
        return Err(invalid());
    };
    if step.get("kind").and_then(V::as_str) != Some("acquire") {
        return Err(invalid());
    }
    let Some(V::Array(ids)) = step.get("sources") else {
        return Err(invalid());
    };
    if ids.len() != expected.len() {
        return Err(invalid());
    }
    let ids = ids
        .iter()
        .map(|value| {
            let id = value.as_str().ok_or_else(invalid)?;
            if expected.remove(id) {
                Ok(id.to_owned())
            } else {
                Err(invalid())
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// Downloads every asset in one engine manifest group with a parallel download limit.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_all_for_group_with_limit(
    group: &str,
    max_parallel: usize,
    settings: &DownloadSettings,
) -> Result<(), DownloadError> {
    let path = lunco_assets_catalog::engine_catalog_path(group)
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
    let manifest = lunco_assets_catalog::load_file(&path)
        .map_err(|e| DownloadError::InvalidDeclaration(e.to_string()))?;

    if manifest.assets.is_empty() {
        println!("No assets declared in {}", path.display());
        return Ok(());
    }

    let entries: Vec<(String, AssetEntry)> = manifest.assets.into_iter().collect();
    download_entries_with_limit(
        &format!("`{group}`"),
        entries,
        max_parallel,
        settings,
        |_| None,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn download_entries_with_limit(
    label: &str,
    entries: Vec<(String, AssetEntry)>,
    max_parallel: usize,
    settings: &DownloadSettings,
    destination_root: impl Fn(&AssetEntry) -> Option<PathBuf> + Sync,
) -> Result<(), DownloadError> {
    let limit = max_parallel.max(1);
    println!("Downloading assets for {label} (parallel limit: {limit})...");

    if entries.is_empty() {
        println!("No assets declared for {label}");
        return Ok(());
    }

    // Resolve the entire selected source set before admitting network work.
    let policy = lunco_assets_catalog::bootstrap_hook(
        "scripting/policy/asset_download_prepare.rhai",
        "asset_download_prepare",
        lunco_assets_download::download::ASSET_DOWNLOAD_PREPARE_HOOK,
    )
    .map_err(|error| DownloadError::PolicyInvalid(error.to_string()))?;
    let planner = lunco_assets_catalog::bootstrap_hook(
        "scripting/policy/dataset_plan.rhai",
        "dataset_plan",
        lunco_assets::datasets::DATASET_PLAN_HOOK,
    )
    .map_err(|error| DownloadError::PolicyInvalid(error.to_string()))?;
    let mut sources: Vec<(
        String,
        AssetEntry,
        Option<PathBuf>,
        lunco_storage::FilePathIdentity,
    )> = Vec::new();
    for (key, entry) in entries {
        let destination = destination_root(&entry);
        for id in acquisition_plan(&planner, &key, &entry)? {
            let source = if id == "source" {
                &entry
            } else {
                entry
                    .process
                    .as_ref()
                    .and_then(|p| p.pipeline.as_ref())
                    .and_then(|p| p.sources.get(&id))
                    .ok_or_else(|| {
                        DownloadError::InvalidDeclaration(format!(
                            "unknown policy-selected source '{id}'"
                        ))
                    })?
            };
            let path = entry_dest_path(source, destination.as_deref())
                .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
            let identity = lunco_storage::FilePathIdentity::prepare(&path)
                .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
            let mut duplicate = false;
            for (existing_key, existing, _, existing_identity) in &sources {
                if identity
                    .overlaps(existing_identity)
                    .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?
                {
                    if identity
                        .same_location(existing_identity)
                        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?
                        && lunco_assets_datasets::same_raw_source(source, existing)
                    {
                        duplicate = true;
                        break;
                    }
                    return Err(DownloadError::InvalidDeclaration(format!(
                        "source '{key}/{id}' conflicts with '{existing_key}' at {}",
                        path.display()
                    )));
                }
            }
            if !duplicate {
                sources.push((
                    format!("{key}/{id}"),
                    source.clone(),
                    destination.clone(),
                    identity,
                ));
            }
        }
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(limit)
        .build()
        .map_err(|e| {
            DownloadError::InvalidDeclaration(format!("Failed to build thread pool: {e}"))
        })?;

    let errors = std::sync::Mutex::new(Vec::new());
    pool.scope(|s| {
        for (key, entry, destination, _) in sources {
            let errors = &errors;
            let policy = policy.clone();
            s.spawn(move |_| {
                let mut last_report = std::time::Instant::now();
                let mut last_bytes = None;
                let control = DownloadControl {
                    policy: Some(policy),
                    phase: Some(Box::new(|name, phase| match phase {
                        DownloadPhase::WaitingForSource => {
                            println!("  {name}: waiting for the shared source")
                        }
                        DownloadPhase::Connecting { attempt, offset } => println!(
                            "  {name}: connecting (attempt {attempt}, resume at {offset} bytes)"
                        ),
                        DownloadPhase::Retrying {
                            attempt,
                            delay,
                            detail,
                        } => println!(
                            "  {name}: attempt {attempt} failed ({detail}); retry in {:.1}s",
                            delay.as_secs_f64()
                        ),
                        DownloadPhase::Verifying => println!("  {name}: verifying SHA-256"),
                        DownloadPhase::Installing => println!("  {name}: publishing verified data"),
                    })),
                    progress: Some(Box::new(move |name, done, total| {
                        let elapsed = last_report.elapsed();
                        if elapsed.as_secs() >= 5 || (total > 0 && done == total) {
                            let rate = last_bytes.map(|previous| {
                                done.saturating_sub(previous) as f64
                                    / elapsed.as_secs_f64().max(0.001)
                                    / 1024.0
                            });
                            let speed = rate.map_or_else(
                                || "measuring rate".to_owned(),
                                |rate| format!("{rate:.1} KiB/s"),
                            );
                            if total > 0 {
                                println!(
                                    "  {name}: {:.1}/{:.1} MiB ({speed})",
                                    done as f64 / 1048576.0,
                                    total as f64 / 1048576.0
                                );
                            } else {
                                println!("  {name}: {:.1} MiB ({speed})", done as f64 / 1048576.0);
                            }
                            last_report = std::time::Instant::now();
                            last_bytes = Some(done);
                        }
                    })),
                    ..Default::default()
                };
                if let Err(error) =
                    download_source(&entry, &key, settings, control, destination.as_deref())
                {
                    record_parallel_download_error(errors, error);
                }
            });
        }
    });

    let errs = finish_parallel_downloads(errors);
    if let Some(err) = errs.into_iter().next() {
        return Err(err);
    }

    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn record_parallel_download_error(
    errors: &std::sync::Mutex<Vec<DownloadError>>,
    error: DownloadError,
) {
    match errors.lock() {
        Ok(mut errors) => errors.push(error),
        Err(poisoned) => {
            let mut errors = poisoned.into_inner();
            errors.push(error);
            errors.push(DownloadError::InvalidDeclaration(
                "parallel download error collector was poisoned".into(),
            ));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn finish_parallel_downloads(errors: std::sync::Mutex<Vec<DownloadError>>) -> Vec<DownloadError> {
    match errors.into_inner() {
        Ok(errors) => errors,
        Err(poisoned) => {
            let mut errors = poisoned.into_inner();
            errors.push(DownloadError::InvalidDeclaration(
                "parallel download error collector was poisoned".into(),
            ));
            errors
        }
    }
}

/// Downloads every engine-manifest entry declared for one package target.
///
/// Package targets are authored in `Assets.toml` beside the dataset. This is
/// the same selection used by the staging command, so a package build cannot
/// download one set of files and stage another set by accident.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_all_for_bundle_with_limit(
    bundle: &str,
    max_parallel: usize,
    settings: &DownloadSettings,
) -> Result<(), DownloadError> {
    let manifests = lunco_assets_catalog::engine_catalogs()
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
    let mut entries = Vec::new();
    for (group, path) in manifests {
        let manifest = lunco_assets_catalog::load_file(&path)
            .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
        entries.extend(
            manifest
                .assets
                .into_iter()
                .filter(|(_, entry)| entry.bundled_for(bundle))
                .map(|(key, entry)| (format!("{group}/{key}"), entry)),
        );
    }
    download_entries_with_limit(
        &format!("bundle `{bundle}`"),
        entries,
        max_parallel,
        settings,
        |_| None,
    )
}

/// Downloads all assets from a Twin folder's `Assets.toml` with a specified parallel limit.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_all_for_twin_with_limit(
    twin_root: &Path,
    max_parallel: usize,
    settings: &DownloadSettings,
) -> Result<(), DownloadError> {
    let manifest = lunco_assets_catalog::load_twin(twin_root)
        .map_err(|e| DownloadError::InvalidDeclaration(e.to_string()))?;

    if manifest.assets.is_empty() {
        println!("No assets declared in {}", twin_root.display());
        return Ok(());
    }
    let entries: Vec<(String, AssetEntry)> = manifest.assets.into_iter().collect();
    let label = format!("twin {}", twin_root.display());
    let local_cache_root = lunco_assets_core::twin_cache_dir(twin_root);
    let destination_root = move |_entry: &AssetEntry| Some(local_cache_root.clone());
    download_entries_with_limit(&label, entries, max_parallel, settings, destination_root)
}

/// Downloads a single asset by key from a **Twin folder's** `Assets.toml` —
/// the `-a KEY` filter composed with `--twin <DIR>`. A twin that manifests
/// every candidate terrain site would otherwise pull multiple GB of DTMs on
/// each provisioning run just to refresh one site.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_one_for_twin(
    twin_root: &Path,
    asset_key: &str,
    limit: usize,
    settings: &DownloadSettings,
) -> Result<(), DownloadError> {
    let manifest = lunco_assets_catalog::load_twin(twin_root)
        .map_err(|e| DownloadError::InvalidDeclaration(e.to_string()))?;
    match manifest.assets.get(asset_key) {
        Some(entry) => {
            let dest_root = lunco_assets_core::twin_cache_dir(twin_root);
            download_asset(entry, asset_key, settings, Some(&dest_root), limit)
        }
        None => Err(DownloadError::InvalidDeclaration(format!(
            "no asset `{}` in {}",
            asset_key,
            twin_root.display()
        ))),
    }
}

/// Downloads a single asset by key, searching every engine manifest group.
/// Returns the first match.
///
/// Use case: `cargo run -p lunco-assets -- download -a dejavu_sans`
/// — pulls only the DejaVu font without refetching 20+ MB of NASA
/// textures from an unrelated group.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_one_engine(
    asset_key: &str,
    limit: usize,
    settings: &DownloadSettings,
) -> Result<(), DownloadError> {
    let manifests = lunco_assets_catalog::engine_catalogs()
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
    for (group, path) in manifests {
        let manifest = lunco_assets_catalog::load_file(&path)
            .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
        if let Some(entry) = manifest.assets.get(asset_key) {
            println!("Downloading `{asset_key}` from `{group}`...");
            return download_asset(entry, asset_key, settings, None, limit);
        }
    }

    Err(DownloadError::InvalidDeclaration(format!(
        "asset `{asset_key}` not declared in any manifest under {}",
        lunco_assets_catalog::engine_catalog_directory()
            .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?
            .display()
    )))
}

/// Downloads every asset declared by every engine manifest group.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_all_engine(
    limit: usize,
    settings: &DownloadSettings,
) -> Result<(), DownloadError> {
    let manifests = lunco_assets_catalog::engine_catalogs()
        .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
    let mut entries = Vec::new();
    for (group, path) in manifests {
        let catalog = lunco_assets_catalog::load_file(&path)
            .map_err(|error| DownloadError::InvalidDeclaration(error.to_string()))?;
        entries.extend(
            catalog
                .assets
                .into_iter()
                .map(|(key, entry)| (format!("{group}/{key}"), entry)),
        );
    }
    download_entries_with_limit("engine", entries, limit, settings, |_| None)
}

/// List the same verified runtime projection used by the workbench.
fn list_catalog(
    catalog: AssetCatalog,
    group: &str,
    scope: DatasetScope,
) -> Result<(), std::io::Error> {
    if catalog.assets.is_empty() {
        println!("No assets declared for {group}");
        return Ok(());
    }
    let package_only: Vec<_> = catalog
        .assets
        .iter()
        .filter(|(_, entry)| entry.package_only)
        .map(|(key, entry)| (key.clone(), entry.clone()))
        .collect();
    let mut registry = DatasetRegistry::default();
    registry.register_scoped(catalog, group, scope.clone());
    let failures = registry.take_pending_failures();
    if !failures.is_empty() {
        return Err(std::io::Error::other(failures.join("\n")));
    }
    println!("Assets for {group}:");
    for entry in registry.entries() {
        let status = if entry.available() {
            "✓ installed"
        } else if entry.inputs_ready() && entry.spec.process.is_some() {
            "⚠ downloaded; needs processing"
        } else {
            "✗ not installed"
        };
        println!(
            "  {} [{}] {} → {}{}",
            entry.key,
            entry.spec.version.as_deref().unwrap_or("latest"),
            entry.name,
            status,
            if entry.spec.process.is_some() {
                " [process]"
            } else {
                ""
            }
        );
    }
    for (key, entry) in package_only {
        let path = entry_dest_path(&entry, Some(&scope.local_cache_root()))?;
        println!(
            "  {} [{}] {} → {} [package input]",
            key,
            entry.version.as_deref().unwrap_or("latest"),
            entry.name,
            if installed_destination_present(&entry, &path) {
                "✓ installed"
            } else {
                "✗ not installed"
            }
        );
    }
    Ok(())
}

/// List the policy-selected Twin catalog.
pub(crate) fn list_for_twin(twin_root: &Path) -> Result<(), std::io::Error> {
    let twin = match lunco_twin::TwinMode::open(twin_root).map_err(std::io::Error::other)? {
        lunco_twin::TwinMode::Twin(twin) | lunco_twin::TwinMode::Folder(twin) => twin,
        lunco_twin::TwinMode::Orphan(path) => {
            return Err(std::io::Error::other(format!(
                "Twin listing requires a folder: {}",
                path.display()
            )));
        }
    };
    let label = twin.display_name();
    let scope = DatasetScope::Twin {
        source_identity: lunco_assets_core::logical_twin_source_identity(&twin),
        authority: None,
        display_name: label.clone(),
        root: twin_root.to_path_buf(),
    };
    list_catalog(lunco_assets_catalog::load_twin(twin_root)?, &label, scope)
}

/// List one engine catalog group.
pub(crate) fn list_group(group: &str) -> Result<(), std::io::Error> {
    list_catalog(
        lunco_assets_catalog::load_file(&lunco_assets_catalog::engine_catalog_path(group)?)?,
        group,
        DatasetScope::Engine,
    )
}
