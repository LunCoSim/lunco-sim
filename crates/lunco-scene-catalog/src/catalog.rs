//! Spawn catalog — the registry of everything spawnable, derived from the USD.
//!
//! Nothing here is hardcoded. A spawnable is any project `*.usda` that says it is
//! one (`bool lunco:spawnable`), and its palette group is its folder. Placement
//! dimensions come from the asset's composed USD collision geometry. Drop a
//! file into `assets/` or an open Twin and it is spawnable, with no Rust change
//! and no rebuild.
//!
//! # The scan is asynchronous, and has to be
//!
//! Two questions, two different costs:
//!
//! - *Which files exist?* — [`lunco_assets_runtime::discovery`], executed on Bevy's
//!   async compute pool on native. The native build walks the directory; the web
//!   build reads a manifest baked at build time, because HTTP has no `readdir`
//!   and a bundle's contents genuinely ARE a build-time fact.
//! - *What does a file say about itself?* — requires **reading it**, which on the
//!   web is an HTTP fetch. That is not a build-time fact: it is the content of a
//!   file we ship, and it can be read from the file we ship.
//!
//! The read is asynchronous on both platforms, and the parse is openusd's. See
//! [`crate::spawn_meta`] for the full account, and [`lunco_assets_runtime::asset_read`]
//! for the bytes.
//!
//! The shape is dispatch/drain: [`dispatch_catalog_listing`] moves one shared
//! USD/WESL/Modelica/Python enumeration off the update schedule, then starts one
//! read per newly-discovered USD asset. [`drain_catalog_listing`] publishes
//! shader names and [`drain_usd_scan`] publishes metadata and spawn entries;
//! the program picker consumes its projection with [`take_program_listing`].
//! Publication is batch-atomic: the palette never exposes a half-scanned USD
//! catalog while the remaining files are still being fetched.

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_api::queries::{ApiQueryProvider, ApiQueryRegistry};
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::ApiErrorCode;
use lunco_api_core::{ApiValue, api_value};
use lunco_core::{Command, on_command};
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_stage::UsdInstanceRoot;

/// Registry of all spawnable object types.
#[derive(Resource, Default)]
pub struct SpawnCatalog {
    entries: Vec<SpawnableEntry>,
    category_indices: BTreeMap<String, Vec<usize>>,
    revision: u64,
}

/// Structured read of the runtime spawn catalog.
///
/// SpawnEntity accepts an entry_id; scripts and remote clients must be able
/// to discover those ids from the same catalog that the command validates.
/// This provider deliberately reports authored/discovered data only.
pub struct SpawnCatalogProvider;

impl ApiQueryProvider for SpawnCatalogProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "ListSpawnCatalog"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let Some(catalog) = world.get_resource::<SpawnCatalog>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ListSpawnCatalog: SpawnCatalog resource is not present",
            ));
        };
        let metadata = world.get_resource::<AssetMetaStore>();
        let mut entries: Vec<_> = catalog.entries.iter().collect();
        entries.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let entries: Vec<_> = entries
            .into_iter()
            .map(|entry| {
                let source = match &entry.source {
                    SpawnSource::UsdFile {
                        source_uri: path, ..
                    } => api_value!({
                        "kind": "usd_file",
                        "path": path.clone(),
                    }),
                };
                api_value!({
                    "entry_id": entry.id.clone(),
                    "name": entry.display_name.clone(),
                    "category": entry.category.clone(),
                    "is_test": entry.is_test,
                    "origin": entry.origin.as_api_value(),
                    "description": match &entry.source {
                        SpawnSource::UsdFile { load_address: path, .. } => metadata
                            .and_then(|store| store.description(path))
                            .map(str::to_string),
                    },
                    "default_transform": {
                        "position": api_value!([
                            entry.default_transform.translation.x,
                            entry.default_transform.translation.y,
                            entry.default_transform.translation.z,
                        ]),
                        "rotation": api_value!([
                            entry.default_transform.rotation.x,
                            entry.default_transform.rotation.y,
                            entry.default_transform.rotation.z,
                            entry.default_transform.rotation.w,
                        ]),
                        "scale": api_value!([
                            entry.default_transform.scale.x,
                            entry.default_transform.scale.y,
                            entry.default_transform.scale.z,
                        ]),
                    },
                    "source": source,
                })
            })
            .collect();
        let count = entries.len();
        Ok(Some(api_value!({
            "entries": entries,
            "count": count,
        })))
    }
}

/// Structured read of the USD metadata catalog.
///
/// The asset scanner already reads every project USD file for spawn discovery
/// and the Scenarios menu. Expose that same result to scripts and API clients
/// instead of making another caller walk `assets/` or parse files itself.
pub struct UsdAssetMetadataProvider;

impl ApiQueryProvider for UsdAssetMetadataProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "ListUsdAssetMetadata"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        // An optional path prefix keeps a script's result within its data
        // limit as the project catalog grows; `total` still counts every entry.
        let prefix = match params.get("prefix") {
            None => None,
            Some(ApiValue::Str(prefix)) => Some(prefix.as_str()),
            Some(_) => {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "ListUsdAssetMetadata: `prefix` must be a string",
                ));
            }
        };
        let Some(manifest) = world.get_resource::<lunco_assets_runtime::discovery::AssetManifest>()
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ListUsdAssetMetadata: AssetManifest resource is not present",
            ));
        };
        let Some(store) = world.get_resource::<AssetMetaStore>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "ListUsdAssetMetadata: AssetMetaStore resource is not present",
            ));
        };

        let mut entries = Vec::new();
        let mut pending = 0;
        for path in manifest
            .rels()
            .iter()
            .filter(|path| path.ends_with(".usda"))
        {
            let Some(meta) = store.get(path) else {
                pending += 1;
                entries.push(api_value!({
                    "path": path.clone(),
                    "read_ok": null,
                    "read_error": null,
                    "parse_ok": null,
                    "parse_error": null,
                    "spawnable": false,
                    "description": null,
                }));
                continue;
            };
            entries.push(api_value!({
                "path": path.clone(),
                "read_ok": meta.read_error.is_none(),
                "read_error": meta.read_error.clone(),
                "parse_ok": meta
                    .read_error
                    .is_none()
                    .then(|| meta.parse_error.is_none())
                    .unwrap_or_default(),
                "parse_error": meta.parse_error.clone(),
                "spawnable": meta.spawnable,
                "description": meta.description.clone(),
            }));
        }

        // Twin assets are not part of the engine manifest, but their metadata
        // is already in the same store. Include them without doing filesystem
        // work in this synchronous query provider.
        for (path, meta) in &store.by_path {
            if manifest.rels().iter().any(|known| known == path) {
                continue;
            }
            entries.push(api_value!({
                "path": path.clone(),
                "read_ok": meta.read_error.is_none(),
                "read_error": meta.read_error.clone(),
                "parse_ok": meta
                    .read_error
                    .is_none()
                    .then(|| meta.parse_error.is_none())
                    .unwrap_or_default(),
                "parse_error": meta.parse_error.clone(),
                "spawnable": meta.spawnable,
                "description": meta.description.clone(),
            }));
        }
        entries.sort_unstable_by(|a, b| {
            a.get("path")
                .and_then(ApiValue::as_str)
                .cmp(&b.get("path").and_then(ApiValue::as_str))
        });

        let total = entries.len();
        if let Some(prefix) = prefix {
            entries.retain(|entry| {
                entry
                    .get("path")
                    .and_then(ApiValue::as_str)
                    .is_some_and(|path| path.starts_with(prefix))
            });
        }
        let count = entries.len();
        Ok(Some(api_value!({
            "ready": manifest.ready() && pending == 0,
            "entries": entries,
            "count": count,
            "total": total,
        })))
    }
}

/// Register the catalog query beside the catalog resource owner.
pub fn register_query(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(SpawnCatalogProvider);
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(UsdAssetMetadataProvider);
}

impl SpawnCatalog {
    /// Monotonic catalog revision for presentation caches.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Read the entries without taking ownership or cloning catalog data.
    pub fn entries(&self) -> &[SpawnableEntry] {
        &self.entries
    }

    /// Clear the published catalog and its indexes.
    pub fn clear(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        self.entries.clear();
        self.category_indices.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    fn push_entry(&mut self, entry: SpawnableEntry) {
        let index = self.entries.len();
        if let Some(indexes) = self.category_indices.get_mut(entry.category.as_str()) {
            indexes.push(index);
        } else {
            self.category_indices
                .insert(entry.category.clone(), vec![index]);
        }
        self.entries.push(entry);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Add `entry` while keeping catalog IDs unique. Re-scanning the same source
    /// is idempotent; two different sources with the same display stem receive a
    /// deterministic source-derived suffix instead of one silently disappearing.
    pub fn add_unique(&mut self, mut entry: SpawnableEntry) -> bool {
        let Some(existing) = self.entries.iter().find(|e| e.id == entry.id) else {
            self.push_entry(entry);
            return true;
        };
        if same_source(existing, &entry) {
            return false;
        }

        let base = entry.id.clone();
        let source_key = match &entry.source {
            SpawnSource::UsdFile { source_uri, .. } => sanitize_id_component(source_uri),
        };
        let mut candidate = format!("{base}__{source_key}");
        let mut suffix = 2;
        loop {
            match self.entries.iter().find(|e| e.id == candidate) {
                None => break,
                Some(existing) if same_source(existing, &entry) => return false,
                Some(_) => {
                    candidate = format!("{base}__{source_key}_{suffix}");
                    suffix += 1;
                }
            }
        }
        entry.id = candidate;
        self.push_entry(entry);
        true
    }

    /// Get an entry by ID.
    pub fn get(&self, id: &str) -> Option<&SpawnableEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Get all entries in a category (matched by its dynamic string label).
    pub fn by_category<'a>(&'a self, cat: &'a str) -> impl Iterator<Item = &'a SpawnableEntry> {
        self.category_indices
            .get(cat)
            .into_iter()
            .flatten()
            .filter_map(|&index| self.entries.get(index))
    }

    /// Distinct sorted categories with the entry indexes already grouped for
    /// the palette. Iteration borrows catalog-owned labels and index slices.
    pub fn category_groups(&self) -> impl Iterator<Item = (&str, &[usize])> {
        self.category_indices
            .iter()
            .map(|(category, indexes)| (category.as_str(), indexes.as_slice()))
    }

    /// Look up a catalog entry by its stable palette index.
    pub fn entry_at(&self, index: usize) -> Option<&SpawnableEntry> {
        self.entries.get(index)
    }
}

fn same_source(a: &SpawnableEntry, b: &SpawnableEntry) -> bool {
    match (&a.source, &b.source) {
        (
            SpawnSource::UsdFile { source_uri: a, .. },
            SpawnSource::UsdFile { source_uri: b, .. },
        ) => a == b,
    }
}

fn sanitize_id_component(source: &str) -> String {
    let mut component = String::new();
    for c in source.chars() {
        if c.is_ascii_alphanumeric() {
            component.push(c.to_ascii_lowercase());
        } else if !component.ends_with('_') {
            component.push('_');
        }
    }
    component.trim_matches('_').to_string()
}

/// A single spawnable thing in the catalog.
#[derive(Clone, Debug)]
pub struct SpawnableEntry {
    /// Unique identifier (e.g., "skid_rover", "ball_dynamic").
    pub id: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Dynamic category label for UI grouping (e.g. "Rovers", "Structures").
    /// Derived from content location, never a hardcoded Rust taxonomy.
    pub category: String,
    /// How this entry is spawned.
    pub source: SpawnSource,
    /// The authoritative owner of the asset discovered by the catalog.
    ///
    /// Discovery supplies the Twin's display metadata separately from its load
    /// authority and source URI.
    pub origin: SpawnOrigin,
    /// Default transform applied at spawn (overridden by click position).
    pub default_transform: Transform,
    /// The asset lives under a `tests/` folder
    /// ([`lunco_assets_runtime::discovery::is_test_asset`]). It stays
    /// spawnable by id; user palettes hide it unless test assets are shown.
    pub is_test: bool,
}

/// How a spawnable entry is created.
#[derive(Clone, Debug)]
pub enum SpawnSource {
    /// Load from a USD file via the asset server. The only spawn source —
    /// every spawnable, including props once built procedurally in Rust, is
    /// now authored as USD and constructed by the USD→Bevy loader.
    UsdFile {
        /// Stable reference for API facts, authored references and catalog identity.
        source_uri: String,
        /// Internal loading address retaining the exact asset mount lease.
        load_address: String,
    },
}

/// Authored provenance for a catalog entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpawnOrigin {
    /// An asset shipped in LunCo's engine library.
    BuiltIn,
    /// Human-readable display name of the Twin that authored the asset.
    Twin(String),
}

impl SpawnOrigin {
    /// Human-readable provenance used by the Spawn palette.
    pub fn label(&self) -> String {
        match self {
            Self::BuiltIn => "Built-in LunCo".to_string(),
            Self::Twin(name) => format!("Active Twin: {name}"),
        }
    }

    /// Stable machine-readable provenance for API consumers.
    pub fn as_api_value(&self) -> ApiValue {
        match self {
            Self::BuiltIn => api_value!({
                "kind": "builtin",
                "label": "Built-in LunCo",
            }),
            Self::Twin(display_name) => api_value!({
                "kind": "twin",
                "display_name": display_name,
                "label": format!("Active Twin: {display_name}"),
            }),
        }
    }
}

/// Result of spawning an entry. Contains the root entity/entities created.
pub struct SpawnResult {
    /// The root entity of the spawned object.
    pub root_entity: Entity,
}

/// The scene root a runtime spawn mounts under — a type, not a bare `Entity`,
/// so a call site cannot pass "some entity" and get a different hierarchy than
/// scene-load produces.
///
/// There is deliberately no second variant. The scene root is itself a nested
/// BigSpace `Grid`, and every spawned top-level prim is a grid-direct child with
/// a `CellCoord`; this keeps runtime and authored scene projections on the same
/// high-precision path. A caller with no scene root must WAIT for one, not
/// invent another frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnAnchor(Entity);

impl SpawnAnchor {
    /// Mount under the scene root. Obtain the entity from a
    /// `Query<Entity, With<UsdSceneRoot>>`; there is no other legal anchor.
    pub fn scene_root(scene_root: Entity) -> Self {
        Self(scene_root)
    }

    /// The entity spawns are parented to.
    pub fn entity(self) -> Entity {
        self.0
    }
}

/// Spawns a USD-based entry at a grid-direct scene position.
///
/// `cell` and `local_pos` are the storage representation produced by
/// `lunco_spatial::coords::pose_in_grid_to_child_storage`; they are not a
/// second semantic coordinate system.
///
/// Returns the root entity that was spawned. The USD asset is loaded
/// asynchronously — the caller should handle the loading state.
///
/// The empty [`UsdPrimPath`] sentinel asks the USD loader to mount the stage's
/// authored `defaultPrim`; the loader writes the resolved path back before the
/// projected subtree is used by runtime consumers.
pub fn spawn_usd_entry(
    commands: &mut Commands,
    asset_server: &AssetServer,
    entry: &SpawnableEntry,
    cell: big_space::prelude::CellCoord,
    local_pos: Vec3,
    rotation: Quat,
    anchor: SpawnAnchor,
) -> Result<SpawnResult, String> {
    let SpawnSource::UsdFile {
        load_address: path, ..
    } = &entry.source;
    let path = lunco_assets_core::asset_path::load_asset_path(path, None, None, None)
        .map_err(|error| format!("catalog asset address is invalid: {error}"))?;
    let handle = asset_server.load(path);

    let mut ent = commands.spawn((
        Name::new(entry.display_name.clone()),
        lunco_core::CatalogEntryId(entry.id.clone()),
        lunco_core::SelectableRoot,
        // Runtime USD instances must suppress content-derived identity on the
        // root and its descendants. The root receives one authoritative id;
        // descendants derive from that root, so repeated waypoint markers and
        // repeated palette spawns cannot collide on the asset's default prim
        // path. Keep this in the shared constructor so every runtime caller
        // has the same identity contract.
        lunco_core_session::SkipContentStamp,
        // Seeds hierarchical instance identity (gap G2/B.1): the USD loader
        // gives this runtime spawn's descendants `Derived` ids off this root's
        // unique id, so two spawns of the same asset don't collide. Atomic with
        // `UsdPrimPath` so the spawn observer sees it.
        UsdInstanceRoot,
        UsdPrimPath {
            stage_handle: handle,
            // Empty path = "mount the stage's `defaultPrim`" sentinel (resolved
            // by the loader, which writes the concrete path back — see
            // `instantiate_usd_prim` in lunco-usd-bevy). USD is the source of
            // truth for the root prim; the asset filename is never used as a
            // path guess.
            path: String::new(),
        },
        Transform {
            translation: local_pos,
            rotation,
            ..default()
        },
        cell,
        Visibility::Visible,
        InheritedVisibility::VISIBLE,
        ViewVisibility::default(),
    ));

    // Grid-direct child of the scene root — the same shape scene-load gives a
    // scene's own top-level prims (see SpawnAnchor). The command boundary has
    // already converted the semantic pose into this grid's cell/local storage.
    ent.try_insert(ChildOf(anchor.entity()));

    Ok(SpawnResult {
        root_entity: ent.id(),
    })
}

/// Derive a dynamic category label from a discovered asset's path — the name
/// of its immediate parent folder, Title-cased (`structures/habitat.usda` →
/// "Structures", `vessels/rovers/x.usda` → "Rovers"). No hardcoded taxonomy:
/// a new content folder simply becomes a new palette group.
fn categorize(rel: &str) -> String {
    rel.rsplit_once('/')
        .map(|(dir, _)| dir.rsplit('/').next().unwrap_or(dir))
        .map(title_case)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Other".to_string())
}

use crate::spawn_meta::{SpawnMeta, parse_spawn_meta};
use lunco_assets_runtime::discovery::AssetFile;

/// What every project `*.usda` says about itself, keyed by its asset path.
///
/// The catalogue's *source*, and the Scenarios menu's tooltip source — one store
/// for one fact. The catalog and Scenarios menu both consume this store, so
/// the same default prim is not parsed again for the standard USD `doc`
/// metadata.
///
/// **Eventually complete.** Filled by the async scan below — on the web each
/// entry costs an HTTP fetch, so it lands over some frames rather than all at
/// once. A UI reading it must tolerate a miss (show no tooltip) rather than
/// treat absence as an answer.
#[derive(Resource, Default)]
pub struct AssetMetaStore {
    by_path: std::collections::HashMap<String, SpawnMeta>,
}

impl AssetMetaStore {
    /// This asset's metadata, or `None` if it has not been read yet.
    pub fn get(&self, asset_path: &str) -> Option<&SpawnMeta> {
        self.by_path.get(asset_path)
    }

    /// This asset's standard USD `doc` metadata — the "what is this" blurb. `None` when
    /// the asset authors none *or* has not been read yet; both mean "no tooltip".
    pub fn description(&self, asset_path: &str) -> Option<&str> {
        self.by_path.get(asset_path)?.description.as_deref()
    }

    /// How many assets have been read. Only useful for logging/tests.
    pub fn len(&self) -> usize {
        self.by_path.len()
    }

    /// Whether nothing has been read yet.
    pub fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }
}

/// One asset's bytes, read and parsed.
struct Scanned {
    generation: u64,
    asset: AssetFile,
    meta: SpawnMeta,
}

/// One completed shared filesystem/manifest listing. A generation identifies
/// the exact manifest/Twin-root snapshot that produced it, so a scan finishing
/// after a Twin closes cannot publish entries from that old authority.
struct CatalogListing {
    generation: u64,
    manifest_ready: bool,
    usd: Option<Result<Vec<AssetFile>, lunco_assets_core::TwinRootsError>>,
    shaders: Option<Result<Vec<AssetFile>, lunco_assets_core::TwinRootsError>>,
    programs: Option<Result<Vec<AssetFile>, lunco_assets_core::TwinRootsError>>,
}

/// The in-flight metadata scan.
///
/// Reading an asset is **async** — on the web it is an HTTP fetch, and there is
/// no honest way to make that synchronous. So the scan is a dispatch/drain pair:
/// the listing drain fires one read per newly-discovered asset, and
/// [`drain_usd_scan`] folds the results into [`AssetMetaStore`] + [`SpawnCatalog`]
/// as they land.
#[derive(Resource)]
pub struct CatalogScan {
    listing_tx: crossbeam_channel::Sender<CatalogListing>,
    listing_rx: crossbeam_channel::Receiver<CatalogListing>,
    listing_generation: u64,
    metadata_generation: u64,
    program_listing: Option<(
        u64,
        bool,
        Result<Vec<AssetFile>, lunco_assets_core::TwinRootsError>,
    )>,
    tx: crossbeam_channel::Sender<Scanned>,
    rx: crossbeam_channel::Receiver<Scanned>,
    /// Asset paths already dispatched. An asset is read ONCE per rescan — the
    /// scan runs on every Twin-set change, and without this it would re-fetch
    /// the entire engine library each time a twin opened.
    dispatched: std::collections::HashSet<String>,
    /// Results are staged until the current dispatch batch is complete.
    staged: Vec<Scanned>,
    batch_remaining: usize,
    replace_on_publish: bool,
}

impl Default for CatalogScan {
    fn default() -> Self {
        let (listing_tx, listing_rx) = crossbeam_channel::unbounded();
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            listing_tx,
            listing_rx,
            listing_generation: 0,
            metadata_generation: 0,
            program_listing: None,
            tx,
            rx,
            dispatched: Default::default(),
            staged: Vec::new(),
            batch_remaining: 0,
            replace_on_publish: false,
        }
    }
}

impl CatalogScan {
    fn begin_usd_snapshot(&mut self, generation: u64) {
        // Reads from the prior asset-root snapshot may still complete, but
        // their generation is rejected by the drain. The new snapshot must
        // reopen its path gate so it owns a complete read set.
        self.dispatched.clear();
        self.metadata_generation = generation;
        self.batch_remaining = 0;
        self.staged.clear();
    }

    /// Forget what has been read, so the next USD listing dispatch re-reads
    /// every asset. Backs the manual `RescanSpawnCatalog` command — the point of
    /// which is to pick up *edits* to files already seen.
    pub fn forget(&mut self) {
        self.dispatched.clear();
        self.replace_on_publish = true;
    }
}

/// Retire closed source entries and invalidate in-flight catalog publication.
/// Root removal and this observer may run in either order at the close edge.
pub(crate) fn retire_catalogs_on_twin_closed(
    trigger: On<lunco_workspace::TwinClosed>,
    roots: Res<lunco_assets_core::TwinRoots>,
    mut scan: ResMut<CatalogScan>,
    mut store: ResMut<AssetMetaStore>,
    mut catalog: ResMut<SpawnCatalog>,
    mut shaders: ResMut<lunco_materials::ShaderCatalog>,
    mut commands: Commands,
) {
    let live = roots.authorities().and_then(|names| {
        names
            .into_iter()
            .try_fold(std::collections::HashSet::new(), |mut live, name| {
                if roots
                    .root_for(&name)?
                    .is_some_and(|root| root != trigger.event().root)
                {
                    live.insert(name);
                }
                Ok(live)
            })
    });
    let live = match live {
        Ok(live) => live,
        Err(error) => {
            lunco_core::trigger_runtime_error(
                &mut commands,
                "catalog-retirement-failed",
                error.to_string(),
            );
            return;
        }
    };
    retain_live_catalog_sources(&live, &mut store, &mut catalog, &mut shaders);
    scan.listing_generation = scan.listing_generation.wrapping_add(1);
    let generation = scan.listing_generation;
    scan.begin_usd_snapshot(generation);
    scan.program_listing = None;
    scan.replace_on_publish = false;
}

fn retain_live_catalog_sources(
    live: &std::collections::HashSet<String>,
    store: &mut AssetMetaStore,
    catalog: &mut SpawnCatalog,
    shaders: &mut lunco_materials::ShaderCatalog,
) {
    let retained = |path: &str| {
        lunco_assets_core::parse_twin_uri(path)
            .is_none_or(|(authority, _)| live.contains(authority))
    };
    store.by_path.retain(|path, _| retained(path));
    shaders.entries.retain(|entry| retained(&entry.path));
    let entries: Vec<_> = catalog
        .entries
        .iter()
        .filter(|entry| {
            let SpawnSource::UsdFile {
                load_address: path, ..
            } = &entry.source;
            retained(path)
        })
        .cloned()
        .collect();
    if entries.len() != catalog.entries.len() {
        catalog.clear();
        for entry in entries {
            catalog.push_entry(entry);
        }
    }
}

/// Move the shared asset enumeration off the frame schedule.
///
/// The include flags select which catalog projections should be published from
/// this listing. Every requested projection is collected by one walk, so
/// opening a Twin never traverses the same root once per catalog. A newer
/// dispatch supersedes an older one; the drain drops stale generations.
pub fn dispatch_catalog_listing(
    manifest: &lunco_assets_runtime::discovery::AssetManifest,
    roots: &lunco_assets_core::twin_source::TwinRoots,
    scan: &mut CatalogScan,
    include_usd: bool,
    include_shaders: bool,
    include_programs: bool,
) -> bool {
    if !include_usd && !include_shaders && !include_programs {
        return false;
    }

    scan.listing_generation = scan.listing_generation.wrapping_add(1);
    let generation = scan.listing_generation;
    if include_usd {
        scan.begin_usd_snapshot(generation);
    }
    let manifest = manifest.clone();
    let roots = roots.clone();
    let tx = scan.listing_tx.clone();
    let extensions: Vec<&'static str> = [
        include_usd.then_some("usda"),
        include_shaders.then_some("wesl"),
        include_programs.then_some("mo"),
        include_programs.then_some("py"),
        include_programs.then_some("rhai"),
    ]
    .into_iter()
    .flatten()
    .collect();

    let fut = async move {
        let listing = match lunco_assets_runtime::discovery::list_assets_with_extensions(
            &manifest,
            &roots,
            &extensions,
        ) {
            Ok(assets) => {
                let (usd, shaders): (Vec<_>, Vec<_>) = assets
                    .into_iter()
                    .partition(|asset| asset.rel.ends_with(".usda"));
                let (shaders, programs): (Vec<_>, Vec<_>) = shaders
                    .into_iter()
                    .partition(|asset| asset.rel.ends_with(".wesl"));
                CatalogListing {
                    generation,
                    manifest_ready: manifest.ready(),
                    usd: include_usd.then_some(Ok(usd)),
                    shaders: include_shaders.then_some(Ok(shaders)),
                    programs: include_programs.then_some(Ok(programs)),
                }
            }
            Err(error) => CatalogListing {
                generation,
                manifest_ready: manifest.ready(),
                usd: include_usd.then_some(Err(error.clone())),
                shaders: include_shaders.then_some(Err(error.clone())),
                programs: include_programs.then_some(Err(error)),
            },
        };
        let _ = tx.send(listing);
    };

    #[cfg(not(target_arch = "wasm32"))]
    bevy::tasks::AsyncComputeTaskPool::get().spawn(fut).detach();
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(fut);
    true
}

/// The single catalog-population system. It re-enumerates when either the
/// engine manifest or the open-Twin set changes; idle frames do no filesystem
/// work.
pub fn maintain_catalogs(
    twin_roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    manifest: Res<lunco_assets_runtime::discovery::AssetManifest>,
    mut scan: ResMut<CatalogScan>,
    mut last_twins: Local<Vec<String>>,
    mut store: ResMut<AssetMetaStore>,
    mut catalog: ResMut<SpawnCatalog>,
    mut shaders: ResMut<lunco_materials::ShaderCatalog>,
) {
    let Some(roots) = twin_roots.as_deref() else {
        return;
    };

    let names = match roots.authorities() {
        Ok(names) => names,
        Err(error) => {
            error!("CATALOG_SCAN: Twin registry unavailable: {error}");
            return;
        }
    };
    let twins_changed = names != *last_twins;
    if !manifest.is_changed() && !twins_changed {
        return;
    }
    if twins_changed {
        // Private document mounts retire without a workspace TwinClosed event.
        // Prune before dispatch so their rows disappear while the new scan runs.
        retain_live_catalog_sources(
            &names.iter().cloned().collect(),
            &mut store,
            &mut catalog,
            &mut shaders,
        );
        scan.program_listing = None;
    }
    *last_twins = names;

    dispatch_catalog_listing(&manifest, roots, &mut scan, true, true, true);
    info!("CATALOG_SCAN: scheduled shared asset listing");
}

/// Force a re-scan of project USD files into the spawn catalog.
#[Command(default, window)]
pub struct RescanSpawnCatalog {}

/// Observer for [`RescanSpawnCatalog`].
#[on_command(RescanSpawnCatalog)]
pub fn on_rescan_spawn_catalog(
    _trigger: On<RescanSpawnCatalog>,
    twin_roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    manifest: Res<lunco_assets_runtime::discovery::AssetManifest>,
    mut scan: ResMut<CatalogScan>,
) {
    if let Some(roots) = twin_roots.as_deref() {
        scan.forget();
        dispatch_catalog_listing(&manifest, roots, &mut scan, true, false, false);
        info!("RESCAN_SPAWN_CATALOG: scheduled USD asset listing");
    }
}

/// Re-read shader file names from the open Twins and engine asset library.
#[Command(default, window)]
pub struct RescanShaders {}

/// Observer for [`RescanShaders`].
#[on_command(RescanShaders)]
pub fn on_rescan_shaders(
    _trigger: On<RescanShaders>,
    twin_roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    manifest: Res<lunco_assets_runtime::discovery::AssetManifest>,
    mut scan: ResMut<CatalogScan>,
) {
    if let Some(roots) = twin_roots.as_deref() {
        dispatch_catalog_listing(&manifest, roots, &mut scan, false, true, false);
        info!("RESCAN_SHADERS: scheduled WESL asset listing");
    }
}

/// Publish completed listings and start the USD metadata reads they describe.
/// This is intentionally separate from `maintain_catalogs`: the latter only
/// compares cheap resource state and dispatches work, while this system is the
/// sole main-thread publication boundary.
pub fn drain_catalog_listing(
    mut scan: ResMut<CatalogScan>,
    settings: Res<lunco_settings::DownloadSettings>,
    roots: Res<lunco_assets_core::TwinRoots>,
    mut shaders: ResMut<lunco_materials::ShaderCatalog>,
) {
    let mut current = None;
    for listing in scan.listing_rx.try_iter() {
        if listing.generation == scan.listing_generation {
            current = Some(listing);
        }
    }
    let Some(listing) = current else {
        return;
    };

    if let Some(usd) = listing.usd {
        match usd {
            Ok(assets) => {
                scan.metadata_generation = listing.generation;
                scan.batch_remaining = 0;
                scan.staged.clear();
                start_usd_reads(&assets, &mut scan, &settings, &roots, listing.generation);
            }
            Err(error) => {
                error!("CATALOG: Twin registry unavailable during USD scan: {error}");
            }
        }
    }
    if let Some(shader_assets) = listing.shaders {
        match shader_assets {
            Ok(assets) => {
                let added = assets
                    .into_iter()
                    .filter(|asset| {
                        shaders.add(lunco_assets_core::engine_asset_uri(&asset.asset_path))
                    })
                    .count();
                if added > 0 {
                    info!("SHADER_CATALOG: published +{added} shader(s)");
                }
            }
            Err(error) => error!("SHADER_CATALOG: Twin registry unavailable: {error}"),
        }
    }
    if let Some(programs) = listing.programs {
        scan.program_listing = Some((listing.generation, listing.manifest_ready, programs));
    }
}

/// Take the current program listing for the UI's source picker. The listing is
/// produced by the same traversal as the other catalogs; only this consumer
/// turns it into `ProgramChoice` values.
pub fn take_program_listing(
    scan: &mut CatalogScan,
) -> Option<Result<(bool, Vec<AssetFile>), lunco_assets_core::TwinRootsError>> {
    let (generation, manifest_ready, result) = scan.program_listing.take()?;
    if generation != scan.listing_generation {
        return None;
    }
    Some(result.map(|assets| (manifest_ready, assets)))
}

/// What the bundle's table says about one engine file.
#[cfg(target_arch = "wasm32")]
fn engine_meta(rel: &str) -> SpawnMeta {
    static TABLE: std::sync::OnceLock<Result<crate::spawn_meta::EngineCatalog, String>> =
        std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let path = std::path::Path::new(lunco_assets_core::ASSETS_DIR_NAME)
            .join(lunco_assets_core::ENGINE_CATALOG_FILE_NAME);
        let table = lunco_storage::read_shipped_file(&path)
            .ok_or_else(|| format!("{} is not in this bundle", path.display()))
            .and_then(|bytes| {
                serde_json::from_slice(bytes)
                    .map_err(|error| format!("{}: {error}", path.display()))
            });
        if let Err(error) = &table {
            error!("CATALOG: no engine part can be offered: {error}");
        }
        table
    });
    let missing = |error: String| SpawnMeta {
        read_error: Some(error),
        ..Default::default()
    };
    match table {
        Ok(table) => table
            .get(rel)
            .cloned()
            .unwrap_or_else(|| missing(format!("{rel} is not in the bundle's scene catalog"))),
        Err(error) => missing(error.clone()),
    }
}

/// Read one discovered asset's metadata. The single read path, both platforms:
/// bytes via [`lunco_assets_runtime::asset_read`], meaning via openusd.
/// A page takes an engine file's metadata from its bundle's table.
///
/// An unreadable asset yields [`SpawnMeta::default`] — *not spawnable*. A file we
/// cannot read has not told us it is a part, and guessing "yes" is how a broken
/// asset would end up in the palette.
pub async fn read_asset_meta(
    asset: &AssetFile,
    settings: &lunco_settings::DownloadSettings,
    roots: &lunco_assets_core::TwinRoots,
) -> SpawnMeta {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = roots;
        if asset.twin_authority.is_none() {
            return engine_meta(&asset.rel);
        }
    }
    match lunco_assets_runtime::asset_read::read_asset_text(asset, settings).await {
        Ok(src) => {
            let mut meta = parse_spawn_meta(&src);
            #[cfg(not(target_arch = "wasm32"))]
            if meta.spawnable {
                let twin_root = asset
                    .twin_authority
                    .as_deref()
                    .map(|name| roots.read_scope(name).map_err(|error| error.to_string()))
                    .transpose();
                let twin_root = match twin_root {
                    Ok(root) => root,
                    Err(error) => {
                        warn!("CATALOG: {}: {error}", asset.source_uri);
                        meta.spawnable = false;
                        meta.read_error = Some(error);
                        return meta;
                    }
                };
                // The metadata parser answers "did this file opt into the
                // palette?". Native loadability pre-flight answers whether the
                // same file will survive the runtime loader. This automatic
                // catalog scan must not run authored lint policies; lint is
                // available through explicit validation commands and CLI/API
                // requests.
                let report = lunco_scene_validation::validate::validate_asset_loadability(
                    &asset.abs_path.to_string_lossy(),
                    twin_root.as_ref(),
                );
                if !report.ok {
                    warn!(
                        "CATALOG: {} is marked spawnable but failed load preflight; hiding it from SpawnCatalog: {}",
                        asset.rel,
                        report.errors.join("; ")
                    );
                    meta.spawnable = false;
                }
            }
            meta
        }
        Err(e) => {
            warn!(
                "CATALOG: {} unreadable, treating as not-spawnable: {e}",
                asset.rel
            );
            SpawnMeta {
                read_error: Some(e.to_string()),
                ..Default::default()
            }
        }
    }
}

/// Fire an async read for every listed project `*.usda` not yet dispatched.
/// Returns how many reads were started.
fn start_usd_reads(
    assets: &[AssetFile],
    scan: &mut CatalogScan,
    settings: &lunco_settings::DownloadSettings,
    roots: &lunco_assets_core::TwinRoots,
    generation: u64,
) -> usize {
    let mut started = 0;
    let settings = settings.clone();
    for asset in assets.iter().filter(|asset| asset.rel.ends_with(".usda")) {
        if !scan.dispatched.insert(asset.asset_path.clone()) {
            continue;
        }
        let asset = asset.clone();
        let tx = scan.tx.clone();
        let settings = settings.clone();
        let roots = roots.clone();
        let fut = async move {
            let meta = read_asset_meta(&asset, &settings, &roots).await;
            // Receiver lives in a resource for the app's lifetime; a send error
            // just means shutdown raced us.
            let _ = tx.send(Scanned {
                generation,
                asset,
                meta,
            });
        };
        // Native: off the main thread. Web: `spawn_local`, because a browser
        // `fetch` future is `!Send` and cannot go on a task pool at all.
        #[cfg(not(target_arch = "wasm32"))]
        bevy::tasks::AsyncComputeTaskPool::get().spawn(fut).detach();
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(fut);
        started += 1;
    }
    scan.batch_remaining = scan.batch_remaining.saturating_add(started);
    started
}

/// Fold completed reads into the metadata store and the spawn catalog. Cheap
/// when idle: an empty channel drains in nothing.
pub fn drain_usd_scan(
    mut scan: ResMut<CatalogScan>,
    mut store: ResMut<AssetMetaStore>,
    mut catalog: ResMut<SpawnCatalog>,
) {
    let completed: Vec<_> = scan.rx.try_iter().collect();
    for result in completed {
        if result.generation != scan.metadata_generation {
            continue;
        }
        scan.staged.push(result);
        scan.batch_remaining = scan.batch_remaining.saturating_sub(1);
    }
    if scan.batch_remaining != 0 {
        return;
    }

    if scan.staged.is_empty() {
        if scan.replace_on_publish {
            store.by_path.clear();
            catalog.clear();
            scan.replace_on_publish = false;
        }
        return;
    }

    if scan.replace_on_publish {
        store.by_path.clear();
        catalog.clear();
        scan.replace_on_publish = false;
    }
    // Completion order is nondeterministic because each asset is read by its
    // own async task. Sort the complete batch by canonical source identity
    // before assigning stem-collision IDs; otherwise the first task to finish
    // would win the unsuffixed ID and the same catalog could differ by run.
    // Keep the default library source ahead of named schemes to preserve the
    // catalog's existing unsuffixed stem IDs for shipped assets.
    scan.staged.sort_unstable_by(|a, b| {
        let a_key = (
            lunco_assets_path::split_scheme(&a.asset.source_uri).is_some(),
            &a.asset.source_uri,
        );
        let b_key = (
            lunco_assets_path::split_scheme(&b.asset.source_uri).is_some(),
            &b.asset.source_uri,
        );
        a_key.cmp(&b_key)
    });
    let mut added = 0;
    for Scanned { asset, meta, .. } in scan.staged.drain(..) {
        if meta.spawnable && catalog.add_unique(entry_for(&asset, &meta)) {
            added += 1;
        }
        store.by_path.insert(asset.asset_path, meta);
    }
    if added > 0 {
        info!("CATALOG_SCAN: published batch with +{added} spawnable(s)");
    }
}

/// The catalogue entry an asset+metadata pair describes. Pure — no I/O, so the
/// mapping from "what the file says" to "what the palette shows" is testable
/// without touching a disk or a network.
pub fn entry_for(asset: &AssetFile, _meta: &SpawnMeta) -> SpawnableEntry {
    SpawnableEntry {
        id: asset.stem.clone(),
        display_name: title_case(&asset.stem),
        category: categorize(&asset.rel),
        source: SpawnSource::UsdFile {
            source_uri: asset.source_uri.clone(),
            load_address: asset.asset_path.clone(),
        },
        origin: asset
            .twin_display_name
            .as_deref()
            .map(|name| SpawnOrigin::Twin(name.to_string()))
            .unwrap_or(SpawnOrigin::BuiltIn),
        default_transform: Transform::default(),
        is_test: lunco_assets_runtime::discovery::is_test_asset(&asset.rel),
    }
}

/// `habitat_fsh` → `Habitat FSH`, `gnc` → `GNC`. Presentable name from a file
/// stem or folder: each word is capitalized, and a word with no vowel is read
/// as an acronym and upper-cased whole.
fn title_case(stem: &str) -> String {
    stem.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|w| {
            if !w.chars().any(|c| "aeiouyAEIOUY".contains(c)) {
                return w.to_uppercase();
            }
            let mut c = w.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().chain(c).collect(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Enumerate, read and populate in one blocking call — the async pipeline above,
/// collapsed.
///
/// **Native only, and only for tests and one-shot tools.** `block_on` is sound
/// here for the reason [`lunco_storage::Storage::read_sync`] documents: the
/// native backend's future wraps synchronous `std::fs` and is already `Ready`.
/// The browser's is not, which is the whole reason the running app uses the
/// dispatch/drain pair instead.
#[cfg(not(target_arch = "wasm32"))]
pub fn scan_usd_into_catalog_blocking(
    manifest: &lunco_assets_runtime::discovery::AssetManifest,
    roots: &lunco_assets_core::twin_source::TwinRoots,
    catalog: &mut SpawnCatalog,
    settings: &lunco_settings::DownloadSettings,
) -> usize {
    let mut added = 0;
    let assets = match lunco_assets_runtime::discovery::list_usd_assets(manifest, roots) {
        Ok(assets) => assets,
        Err(error) => {
            error!("CATALOG: Twin registry unavailable during blocking USD scan: {error}");
            return 0;
        }
    };
    for asset in assets {
        let meta = futures_lite::future::block_on(read_asset_meta(&asset, settings, roots));
        if meta.spawnable && catalog.add_unique(entry_for(&asset, &meta)) {
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod spawn_anchor_tests {
    use super::*;

    #[derive(Resource)]
    struct SpawnArgs {
        entry: SpawnableEntry,
        scene_root: Entity,
    }

    const POS: Vec3 = Vec3::new(1.0, 2.0, 3.0);

    fn spawn_once(mut commands: Commands, assets: Res<AssetServer>, args: Res<SpawnArgs>) {
        spawn_usd_entry(
            &mut commands,
            &assets,
            &args.entry,
            big_space::prelude::CellCoord::default(),
            POS,
            Quat::IDENTITY,
            SpawnAnchor::scene_root(args.scene_root),
        )
        .unwrap();
    }

    /// Drives the REAL spawn through `Commands` + a flush, then returns the world
    /// so assertions see the anchoring as it actually lands (a bare function call
    /// would prove nothing — the components only exist after the queue applies).
    fn spawn() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<lunco_usd_bevy_stage::UsdStageAsset>();

        let scene_root = app
            .world_mut()
            .spawn((
                Name::new("Scene:test"),
                big_space::prelude::Grid::default(),
                big_space::prelude::CellCoord::default(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();

        app.insert_resource(SpawnArgs {
            entry: SpawnableEntry {
                id: "modelica_balloon".into(),
                display_name: "Modelica Balloon".into(),
                category: "Vessels".into(),
                source: SpawnSource::UsdFile {
                    source_uri: "vessels/balloons/modelica_balloon.usda".into(),
                    load_address: "vessels/balloons/modelica_balloon.usda".into(),
                },
                origin: SpawnOrigin::BuiltIn,
                default_transform: Transform::default(),
                is_test: false,
            },
            scene_root,
        });
        app.add_systems(Startup, spawn_once);
        app.update();

        let world = app.world_mut();
        let mut q = world.query_filtered::<Entity, With<UsdInstanceRoot>>();
        let root = q.iter(world).next().expect("spawn produced a root entity");
        (app, root, scene_root)
    }

    /// A runtime spawn must land in the SAME shape scene-load gives a scene's own
    /// top-level prims: a grid-direct child of the `UsdSceneRoot`, carrying its
    /// own `CellCoord`. [`SpawnAnchor`] keeps the runtime and authored paths on
    /// the same nested scene grid.
    #[test]
    fn spawn_is_a_grid_child_of_the_scene_root_with_its_own_cell() {
        let (app, root, scene_root) = spawn();
        let world = app.world();

        assert_eq!(
            world.get::<ChildOf>(root).map(|c| c.parent()),
            Some(scene_root),
            "a runtime spawn must parent to the scene-root grid"
        );
        assert!(
            world.get::<big_space::prelude::CellCoord>(root).is_some(),
            "a spawned top-level prim must carry a CellCoord in the scene-root grid"
        );
        assert!(
            world
                .get::<lunco_core_session::SkipContentStamp>(root)
                .is_some(),
            "every runtime USD instance root must suppress content-derived identity"
        );
        assert!(
            world.get::<lunco_spatial::GridAnchor>(root).is_none(),
            "only the scene-root is the grid anchor; a spawn inherits its frame"
        );
    }

    /// The fixture's active frame and scene root coincide, so anchoring must
    /// leave the requested coordinate intact.
    #[test]
    fn spawn_preserves_the_requested_coordinate() {
        let (app, root, _scene_root) = spawn();
        assert_eq!(
            app.world().get::<Transform>(root).map(|t| t.translation),
            Some(POS),
            "anchoring must not shift the spawn coordinate"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_retirement_removes_closed_sources_and_fences_late_results() {
        let outgoing = tempfile::tempdir().unwrap();
        let surviving = tempfile::tempdir().unwrap();
        let roots = lunco_assets_core::TwinRoots::default();
        let first = roots
            .register_authority("outgoing", outgoing.path())
            .unwrap();
        let second = roots
            .register_authority("surviving", surviving.path())
            .unwrap();
        let mut app = App::new();
        app.insert_resource(roots.clone())
            .init_resource::<CatalogScan>()
            .init_resource::<AssetMetaStore>()
            .init_resource::<SpawnCatalog>()
            .init_resource::<lunco_materials::ShaderCatalog>()
            .add_observer(retire_catalogs_on_twin_closed);
        let asset = |path: String| AssetFile {
            stem: path.clone(),
            rel: path.clone(),
            abs_path: path.clone().into(),
            twin_authority: None,
            twin_display_name: None,
            source_uri: lunco_assets_core::asset_path::source_uri_for_address(&path, Some(&roots))
                .unwrap(),
            asset_path: path,
        };
        let paths = [
            "lunco://parts/shared.node".to_string(),
            lunco_assets_core::twin_uri(&first, "part.node"),
            lunco_assets_core::twin_uri(&second, "part.node"),
        ];
        for path in &paths {
            let meta = SpawnMeta::default();
            app.world_mut()
                .resource_mut::<AssetMetaStore>()
                .by_path
                .insert(path.clone(), meta.clone());
            app.world_mut()
                .resource_mut::<SpawnCatalog>()
                .add_unique(entry_for(&asset(path.clone()), &meta));
            app.world_mut()
                .resource_mut::<lunco_materials::ShaderCatalog>()
                .add(path.clone());
        }
        let tx = app.world().resource::<CatalogScan>().tx.clone();
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(1),
            root: outgoing.path().to_path_buf(),
            was_active: false,
        });
        app.world_mut().flush();
        assert_eq!(app.world().resource::<AssetMetaStore>().len(), 2);
        assert!(
            app.world()
                .resource::<AssetMetaStore>()
                .get(&paths[1])
                .is_none()
        );
        let catalog = app.world().resource::<SpawnCatalog>();
        assert_eq!(catalog.entries().len(), 2);
        for entry in catalog.entries() {
            assert!(
                catalog
                    .by_category(&entry.category)
                    .any(|indexed| indexed.id == entry.id),
                "category indexes follow retirement"
            );
        }
        assert_eq!(
            app.world()
                .resource::<lunco_materials::ShaderCatalog>()
                .entries
                .len(),
            2
        );
        assert_eq!(app.world().resource::<CatalogScan>().metadata_generation, 1);
        tx.send(Scanned {
            generation: 0,
            asset: asset(paths[1].clone()),
            meta: SpawnMeta::default(),
        })
        .unwrap();
        app.add_systems(Update, drain_usd_scan);
        app.update();
        assert!(
            app.world()
                .resource::<AssetMetaStore>()
                .get(&paths[1])
                .is_none()
        );
        // The close edge must also work after the asset owner has unmounted.
        roots.unregister_authority(&second).unwrap();
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(2),
            root: surviving.path().to_path_buf(),
            was_active: true,
        });
        app.world_mut().flush();
        assert_eq!(app.world().resource::<AssetMetaStore>().len(), 1);
        assert_eq!(app.world().resource::<SpawnCatalog>().entries().len(), 1);
        assert_eq!(
            app.world()
                .resource::<lunco_materials::ShaderCatalog>()
                .entries
                .len(),
            1
        );
    }

    #[test]
    fn test_title_case() {
        assert_eq!(title_case("habitat_fsh"), "Habitat FSH");
        assert_eq!(title_case("solar_tower"), "Solar Tower");
        assert_eq!(title_case("gnc"), "GNC");
        assert_eq!(title_case("fly_by"), "Fly By");
    }

    #[test]
    fn test_categorize_from_folder() {
        assert_eq!(categorize("structures/habitat_fsh.usda"), "Structures");
        assert_eq!(categorize("vessels/rovers/skid_rover.usda"), "Rovers");
        assert_eq!(categorize("components/power/solar_panel.usda"), "Power");
        assert_eq!(categorize("bare.usda"), "Other");
    }

    #[test]
    fn entry_for_preserves_discovery_provenance() {
        let asset = |asset_path: &str, twin: Option<&str>| AssetFile {
            asset_path: asset_path.into(),
            source_uri: asset_path.into(),
            stem: "rover".into(),
            rel: "vessels/rovers/rover.usda".into(),
            abs_path: asset_path.into(),
            twin_authority: twin.map(str::to_string),
            twin_display_name: twin.map(str::to_string),
        };

        assert_eq!(
            entry_for(
                &asset("vessels/rovers/rover.usda", None),
                &SpawnMeta::default()
            )
            .origin,
            SpawnOrigin::BuiltIn
        );
        assert_eq!(
            entry_for(
                &asset(
                    "twin://summer-space-school/vessels/rovers/rover.usda",
                    Some("summer-space-school")
                ),
                &SpawnMeta::default()
            )
            .origin,
            SpawnOrigin::Twin("summer-space-school".into())
        );
    }

    #[test]
    fn test_add_unique_dedups() {
        let mut c = SpawnCatalog::default();
        let mk = |id: &str| SpawnableEntry {
            id: id.into(),
            display_name: id.into(),
            category: "Structures".into(),
            source: SpawnSource::UsdFile {
                source_uri: "x.usda".into(),
                load_address: "x.usda".into(),
            },
            origin: SpawnOrigin::BuiltIn,
            default_transform: Transform::default(),
            is_test: false,
        };
        assert!(c.add_unique(mk("a")));
        assert!(!c.add_unique(mk("a")));
        assert_eq!(c.entries.len(), 1);
    }

    #[test]
    fn test_add_unique_disambiguates_different_sources() {
        let mut c = SpawnCatalog::default();
        let entry = |source: &str| SpawnableEntry {
            id: "rover".into(),
            display_name: "Rover".into(),
            category: "Rovers".into(),
            source: SpawnSource::UsdFile {
                source_uri: source.into(),
                load_address: source.into(),
            },
            origin: if source.starts_with("twin://") {
                SpawnOrigin::Twin("moonbase".into())
            } else {
                SpawnOrigin::BuiltIn
            },
            default_transform: Transform::default(),
            is_test: false,
        };

        assert!(c.add_unique(entry("vessels/rovers/rover.usda")));
        assert!(c.add_unique(entry("twin://moonbase/vessels/rovers/rover.usda")));
        assert_eq!(c.entries.len(), 2);
        assert_eq!(c.entries[0].id, "rover");
        assert_eq!(
            c.entries[1].id,
            "rover__twin_moonbase_vessels_rovers_rover_usda"
        );
        let mut remounted = entry("twin://moonbase/vessels/rovers/rover.usda");
        let SpawnSource::UsdFile { load_address, .. } = &mut remounted.source;
        *load_address = "twin://private-new-lease/vessels/rovers/rover.usda".into();
        assert!(!c.add_unique(remounted));
        assert_eq!(c.entries.len(), 2);
    }

    #[test]
    fn drain_assigns_collision_ids_by_source_order_not_completion_order() {
        let scanned = |source: &str| Scanned {
            generation: 0,
            asset: AssetFile {
                asset_path: source.into(),
                source_uri: source.into(),
                stem: "rover".into(),
                rel: "vessels/rovers/rover.usda".into(),
                abs_path: source.into(),
                twin_authority: source
                    .strip_prefix("twin://")
                    .and_then(|path| path.split_once('/'))
                    .map(|(name, _)| name.to_string()),
                twin_display_name: source
                    .strip_prefix("twin://")
                    .and_then(|path| path.split_once('/'))
                    .map(|(name, _)| name.to_string()),
            },
            meta: SpawnMeta {
                read_error: None,
                parse_error: None,
                spawnable: true,
                description: None,
            },
        };
        let scan = CatalogScan {
            batch_remaining: 2,
            ..default()
        };
        // Deliberately deliver the Twin result first, as an async completion
        // race would. The drain's source sort must still give the library
        // source the stable unsuffixed ID.
        scan.tx
            .send(scanned("twin://moonbase/vessels/rovers/rover.usda"))
            .unwrap();
        scan.tx.send(scanned("vessels/rovers/rover.usda")).unwrap();

        let mut app = App::new();
        app.insert_resource(scan);
        app.insert_resource(AssetMetaStore::default());
        app.insert_resource(SpawnCatalog::default());
        app.add_systems(Update, drain_usd_scan);
        app.update();

        let catalog = app.world().resource::<SpawnCatalog>();
        assert_eq!(catalog.entries.len(), 2);
        assert_eq!(catalog.entries[0].id, "rover");
        assert!(matches!(
            &catalog.entries[0].source,
            SpawnSource::UsdFile { load_address: path, .. } if path == "vessels/rovers/rover.usda"
        ));
        assert_eq!(
            catalog.entries[1].id,
            "rover__twin_moonbase_vessels_rovers_rover_usda"
        );
    }

    #[test]
    fn test_default_catalog_is_empty() {
        // Nothing hardcoded — every spawnable is discovered from project USD.
        assert!(SpawnCatalog::default().entries().is_empty());
    }

    #[test]
    fn spawn_catalog_provider_exposes_the_command_authority() {
        let mut world = World::new();
        let mut catalog = SpawnCatalog::default();
        for entry in [
            SpawnableEntry {
                id: "z-last".into(),
                display_name: "Last".into(),
                category: "Other".into(),
                source: SpawnSource::UsdFile {
                    source_uri: "z.usda".into(),
                    load_address: "z.usda".into(),
                },
                origin: SpawnOrigin::Twin("summer-space-school".into()),
                default_transform: Transform::from_xyz(1.0, 2.0, 3.0),
                is_test: false,
            },
            SpawnableEntry {
                id: "a-first".into(),
                display_name: "First".into(),
                category: "Other".into(),
                source: SpawnSource::UsdFile {
                    source_uri: "a.usda".into(),
                    load_address: "a.usda".into(),
                },
                origin: SpawnOrigin::BuiltIn,
                default_transform: Transform::default(),
                is_test: false,
            },
        ] {
            catalog.add_unique(entry);
        }
        world.insert_resource(catalog);
        world.insert_resource(AssetMetaStore {
            by_path: [(
                "a.usda".into(),
                SpawnMeta {
                    read_error: None,
                    parse_error: None,
                    spawnable: true,
                    description: Some("First authored asset".into()),
                },
            )]
            .into_iter()
            .collect(),
        });

        let Ok(Some(data)) = SpawnCatalogProvider.execute(&world, &ApiValue::Unit) else {
            panic!("expected catalog response");
        };
        assert_eq!(data.get("count").and_then(ApiValue::as_u64), Some(2));
        let Some(ApiValue::Array(entries)) = data.get("entries") else {
            panic!("catalog entries must be an array");
        };
        assert_eq!(
            entries[0].get("entry_id").and_then(ApiValue::as_str),
            Some("a-first")
        );
        assert_eq!(
            entries[1].get("entry_id").and_then(ApiValue::as_str),
            Some("z-last")
        );
        assert_eq!(
            entries[0]
                .get("source")
                .and_then(|value| value.get("kind"))
                .and_then(ApiValue::as_str),
            Some("usd_file")
        );
        assert_eq!(
            entries[0]
                .get("origin")
                .and_then(|value| value.get("kind"))
                .and_then(ApiValue::as_str),
            Some("builtin")
        );
        assert_eq!(
            entries[0]
                .get("origin")
                .and_then(|value| value.get("label"))
                .and_then(ApiValue::as_str),
            Some("Built-in LunCo")
        );
        assert_eq!(
            entries[1]
                .get("origin")
                .and_then(|value| value.get("kind"))
                .and_then(ApiValue::as_str),
            Some("twin")
        );
        assert_eq!(
            entries[1]
                .get("origin")
                .and_then(|value| value.get("display_name"))
                .and_then(ApiValue::as_str),
            Some("summer-space-school")
        );
        assert_eq!(
            entries[0].get("description").and_then(ApiValue::as_str),
            Some("First authored asset")
        );
        assert_eq!(entries[1].get("description"), Some(&ApiValue::Unit));
    }

    #[test]
    fn usd_asset_metadata_provider_exposes_pending_and_authored_docs() {
        let mut world = World::new();
        let mut manifest = lunco_assets_runtime::discovery::AssetManifest::default();
        manifest.set(vec![
            "scenes/luncosim/arena.usda".into(),
            "scenes/luncosim/pending.usda".into(),
        ]);
        world.insert_resource(manifest);
        world.insert_resource(AssetMetaStore {
            by_path: [(
                "scenes/luncosim/arena.usda".into(),
                SpawnMeta {
                    read_error: None,
                    parse_error: None,
                    spawnable: false,
                    description: Some("Arena".into()),
                },
            )]
            .into_iter()
            .collect(),
        });

        let Ok(Some(data)) = UsdAssetMetadataProvider.execute(&world, &ApiValue::Unit) else {
            panic!("expected metadata response");
        };
        assert_eq!(data.get("ready"), Some(&ApiValue::Bool(false)));
        assert_eq!(data.get("count").and_then(ApiValue::as_u64), Some(2));
        let Some(ApiValue::Array(entries)) = data.get("entries") else {
            panic!("metadata entries must be an array");
        };
        assert_eq!(
            entries[0].get("description").and_then(ApiValue::as_str),
            Some("Arena")
        );
        assert_eq!(entries[1].get("description"), Some(&ApiValue::Unit));
    }

    #[test]
    fn test_categories_distinct_sorted() {
        let mut c = SpawnCatalog::default();
        let mk = |id: &str, cat: &str| SpawnableEntry {
            id: id.into(),
            display_name: id.into(),
            category: cat.into(),
            source: SpawnSource::UsdFile {
                source_uri: "x.usda".into(),
                load_address: "x.usda".into(),
            },
            origin: SpawnOrigin::BuiltIn,
            default_transform: Transform::default(),
            is_test: false,
        };
        c.add_unique(mk("a", "Rovers"));
        c.add_unique(mk("b", "Structures"));
        c.add_unique(mk("c", "Rovers"));
        assert_eq!(
            c.category_groups()
                .map(|(category, _)| category.to_owned())
                .collect::<Vec<_>>(),
            vec!["Rovers".to_string(), "Structures".to_string()]
        );
        assert_eq!(c.by_category("Rovers").count(), 2);
        let (_, rover_indices) = c.category_groups().next().unwrap();
        assert_eq!(rover_indices.len(), 2);
    }

    /// The store is keyed on `asset_path` (what the catalogue and the UI both
    /// hold), and an unread asset is distinguishable from one that authored
    /// nothing.
    #[test]
    fn test_meta_store_absent_vs_authored_nothing() {
        let mut store = AssetMetaStore::default();
        assert!(store.get("scenes/luncosim/x.usda").is_none());
        store.by_path.insert(
            "scenes/luncosim/x.usda".into(),
            SpawnMeta {
                read_error: None,
                parse_error: None,
                spawnable: false,
                description: None,
            },
        );
        assert!(store.get("scenes/luncosim/x.usda").is_some());
        assert_eq!(store.description("scenes/luncosim/x.usda"), None);
    }

    /// A rescan must re-read files it has already seen — that is what it is FOR
    /// (picking up an edit). Dispatch is deduped, `forget` clears the dedup.
    #[test]
    fn test_scan_dispatch_dedups_until_forgotten() {
        let mut scan = CatalogScan::default();
        assert!(scan.dispatched.insert("a.usda".into()));
        assert!(!scan.dispatched.insert("a.usda".into()));
        scan.forget();
        assert!(scan.dispatched.insert("a.usda".into()));
    }

    #[test]
    fn a_new_usd_listing_restarts_reads_for_its_snapshot() {
        let mut scan = CatalogScan::default();
        scan.dispatched.insert("a.usda".into());
        scan.begin_usd_snapshot(2);
        assert!(scan.dispatched.is_empty());
        assert_eq!(scan.metadata_generation, 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn read_asset_meta_hides_spawnable_assets_that_fail_load_preflight() {
        let temp = tempfile::tempdir().expect("temporary preflight directory");
        let dir = temp.path();
        let path = dir.join("broken_wheel.usda");
        lunco_storage::write_file_sync(
            &path,
            b"#usda 1.0\n( defaultPrim = \"BrokenWheel\" )\n\
def Xform \"BrokenWheel\" (\n\
    prepend apiSchemas = [\"LunCoCatalogAPI\", \"PhysxVehicleWheelAPI\"]\n\
)\n{\n    uniform bool lunco:spawnable = true\n}\n",
        )
        .expect("write malformed spawnable fixture");

        let asset = AssetFile {
            asset_path: path.to_string_lossy().into_owned(),
            source_uri: path.to_string_lossy().into_owned(),
            stem: "broken_wheel".into(),
            rel: "broken_wheel.usda".into(),
            abs_path: path,
            twin_authority: None,
            twin_display_name: None,
        };
        let meta = futures_lite::future::block_on(read_asset_meta(
            &asset,
            &lunco_settings::DownloadSettings::default(),
            &lunco_assets_core::TwinRoots::default(),
        ));

        assert!(
            !meta.spawnable,
            "an asset that the runtime loader rejects must not reach SpawnCatalog"
        );
    }
}
