//! Lightweight contracts for declared, downloadable datasets.
//!
//! This package owns the data contract shared by dataset consumers: manifest
//! declarations, scoped identity, lifecycle state, artifact paths, and the
//! Bevy registry/events. The native provisioning implementation remains in
//! [`lunco-assets`], which adds HTTP, archive, image, GeoTIFF, and processing
//! dependencies only at the application boundary that explicitly downloads or
//! processes data.

mod manifest;
pub mod pipeline;
mod plugin;
mod registry;
pub mod timeseries;
pub mod totals;

pub use manifest::{
    AssetCatalog, AssetEntry, CompositeSource, CompositeSpec, GeoWindow, PROCESS_PIPELINE_VERSION,
    ProcessConfig, archive_extension, bake_stamp_path, dataset_cache_root,
    default_dem_pixel_scale_m, entry_artifact_path, entry_dest_path, install_marker_path,
    process_output_path, source_pool_path,
};
#[cfg(not(target_arch = "wasm32"))]
pub use manifest::{
    BakeIdentity, bake_identity, bake_key, composite_marker_path, extracted_file_integrity_marker,
    file_digest, installed_destination_present, pds_detached_label, prepared_cache_key,
    prepared_source_matches, processed_output_present, source_cache_path, version_marker_path,
    write_leaf_receipt,
};
pub use plugin::{
    DatasetCatalogProvider, DatasetProvisioningActive, DatasetRegistryPlugin, declare_twin_dataset,
};
pub use registry::{
    AssetRequired, CancelDataset, DATASET_FAILED, DatasetEntry, DatasetInput, DatasetInputState,
    DatasetInstalled, DatasetRegistry, DatasetScope, DatasetScopeReady, DatasetScopeRemoved,
    DatasetState, ProcessDataset, RUNTIME_GROUP, RequestDataset, RequireAsset, RetireDatasetScope,
    RuntimeAssetRequirements, dataset_failed, dataset_id, dataset_state_changed, same_raw_source,
};

/// Current scene's declared data dependencies. The USD owner supplies composed
/// identities; consumers share these facts without reading files or scanning USD.
#[derive(bevy::prelude::Resource, Default, Clone, Debug, PartialEq, Eq)]
pub struct SceneDatasetRequirements {
    /// Exact mounted scene lease whose dependency discovery has completed.
    pub scene: Option<bevy::prelude::Entity>,
    /// Declared dataset IDs and the live artifact URIs consumed by the scene.
    pub artifacts: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Discovery must finish before absence of a declaration can be established.
    pub pending_scopes: std::collections::BTreeSet<String>,
    /// Those of `artifacts` that the presentation policy lets the scene run
    /// without. An installed dataset keeps the last decision made for it.
    pub optional: std::collections::BTreeSet<String>,
}

impl SceneDatasetRequirements {
    /// Datasets the scene waits for until they are available.
    pub fn required(&self) -> impl Iterator<Item = &String> {
        self.artifacts
            .keys()
            .filter(|id| !self.optional.contains(*id))
    }

    /// Whether the scene waits for `id` until it is available.
    pub fn requires(&self, id: &str) -> bool {
        self.artifacts.contains_key(id) && !self.optional.contains(id)
    }
}
impl lunco_core::SceneResource for SceneDatasetRequirements {}

/// Admit a handle used by a runtime consumer, rather than by catalog discovery.
/// The same typed asset handle remains owned by the caller while data is missing.
/// Returns what the asset still waits for, as text that names it.
pub fn required_asset_data_wait(
    id: impl Into<bevy::asset::UntypedAssetId>,
    server: &bevy::asset::AssetServer,
    registry: Option<&DatasetRegistry>,
    roots: Option<&lunco_assets_core::TwinRoots>,
    scene: Option<bevy::prelude::Entity>,
    commands: &mut bevy::prelude::Commands,
) -> Option<String> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    let (Some(registry), Some(scene)) = (registry, scene) else {
        return None;
    };
    let id = id.into();
    let path = server.get_path(id)?;
    let uri = lunco_assets_core::engine_asset_uri(&lunco_assets_core::asset_path::anchor_of(&path));
    let mut wait = None;
    if let Ok(Some((scope, relative))) = DatasetScope::for_asset_uri(&uri, roots) {
        if !registry.is_scope_scanned(&scope) {
            wait = Some(format!(
                "the `{}` dataset manifests, which are still being read",
                scope.label()
            ));
        }
        if let Some(entry) = registry.declared_artifact(&scope, &relative) {
            if !entry.available() {
                wait = Some(format!(
                    "dataset `{}`, which is not installed yet",
                    entry.id
                ));
            }
            commands.trigger(AssetRequired {
                scene,
                uri: uri.clone(),
            });
        }
    }
    // Publication restarts failed handles synchronously. A parent can still
    // carry an earlier recursive failure while its child loads this revision.
    wait.or_else(|| {
        server
            .load_state(id)
            .is_loading()
            .then(|| format!("`{uri}`, which is still being read"))
    })
}
