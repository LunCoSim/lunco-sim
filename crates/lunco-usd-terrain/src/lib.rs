//! USD → terrain projection.
//!
//! Reads authored terrain prims off the live composed stage and projects them into
//! `lunco-terrain-surface`'s domain types — a [`DemTerrainRequest`] (the ground DEM:
//! source, window, resolution, streaming knobs) plus the composable
//! [`TerrainLayerStack`] built from the prim's child LAYER prims (craters / rocks /
//! edits / …). It also carries the authoring tier back: a hand edit (brush,
//! flatten, crater, rock) on a doc-backed terrain becomes USD ops on the document's
//! **runtime** layer — journaled, undoable, non-destructive — and the re-projection
//! is what makes it visible. An edit that does not go through here escapes save,
//! journal, undo, and the network.
//!
//! One crate per USD→domain projection: `lunco-usd-avian` (physics), `lunco-usd-sim`
//! (behaviour), `lunco-usd-bevy` (render), and this one (terrain).
//!
//! Render-free by construction, so a headless server can project a USD terrain — and
//! get its collider for deterministic physics — without linking a UI. The terrain's
//! material is a `UsdShade` binding like any other (`lunco-usd-sim-shader`'s pass), so
//! nothing here names a material. `lunco-terrain-surface` stays USD-free in turn and
//! is read through its [`LayerAttrSource`](lunco_terrain_surface::LayerAttrSource)
//! port, implemented here by [`UsdLayerAttrs`].
//!
//! [`DemTerrainRequest`]: lunco_terrain_surface::DemTerrainRequest
//! [`TerrainLayerStack`]: lunco_terrain_surface::TerrainLayerStack

use bevy::asset::AssetId;
use bevy::prelude::*;
use lunco_terrain_globe::TerrainTile;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
// Runtime projection reads the live stage; authoring reads the current native
// document stack. Raw layer reads are reserved for local authored opinions.
use lunco_usd_bevy_scene::{ShapeDims, UsdGeomAxis, read_shape_dims};
use lunco_usd_bevy_stage::{
    StageView, UsdRead, UsdStageAsset, UsdStageProjectionPlan, read_transform_from_usd,
};

/// Projects authored USD terrain prims into `lunco-terrain-surface`, and authors hand
/// edits back onto the backing document's runtime layer.
///
/// Core (never render-gated): the collider a headless server needs for deterministic
/// physics comes out of this projection.
pub struct UsdTerrainPlugin;

/// The terrain projection's USD vocabulary is a package contract. Keep the
/// required names here so a malformed or stale generated schema becomes an
/// observable startup fault instead of a panic from a reader later in the frame.
const TERRAIN_SCHEMA_PROPERTIES: &[&str] = &[
    "lunco:terrain:surfaceRole",
    "lunco:layer",
    "lunco:layer:demSource",
    "lunco:layer:regionalDemSource",
    "lunco:layer:regionalBlendM",
    "lunco:layer:regionalHeightOffsetM",
    "lunco:layer:localFrame",
    "lunco:layer:windowM",
    "lunco:layer:targetRes",
    "lunco:layer:lodViz",
    "lunco:layer:colliderRing",
    "lunco:layer:x",
    "lunco:layer:z",
    "lunco:layer:size",
    "lunco:layer:seed",
    "lunco:layer:density",
    "lunco:layer:sizeMin",
    "lunco:layer:sizeMax",
    "lunco:layer:sizeMode",
    "lunco:layer:sizeExponent",
    "lunco:layer:enabled",
    "lunco:layer:amplitude",
    "lunco:layer:depthRatio",
    "lunco:layer:rimRatio",
    "lunco:layer:minFeature",
    "lunco:layer:maxFeature",
    "lunco:layer:regionM",
    "lunco:layer:reliefScale",
    "lunco:layer:dynamicFrac",
    "lunco:edit:kind",
    "lunco:edit:center",
    "lunco:edit:radius",
    "lunco:edit:amount",
];

#[derive(Resource, Debug, Clone, Default)]
struct TerrainSchemaStatus {
    /// Schema assets are registered asynchronously by the USD runtime. `false`
    /// means validation has not reached the owning LunCo schema yet, not that
    /// the terrain contract is invalid.
    ready: bool,
    error: Option<String>,
    published: bool,
}

impl TerrainSchemaStatus {
    fn validate_registered_schema(&mut self) {
        let registry = lunco_usd_authoring::schema::SchemaMetadata::global();
        self.ready = true;
        let missing = TERRAIN_SCHEMA_PROPERTIES
            .iter()
            .copied()
            .filter(|name| registry.property(name).is_none())
            .collect::<Vec<_>>();
        self.error = (!missing.is_empty()).then(|| {
            format!(
                "missing {} canonical properties: {}",
                missing.len(),
                missing.join(", ")
            )
        });
    }

    fn is_valid(&self) -> bool {
        self.ready && self.error.is_none()
    }
}

/// Ordered phases of the USD terrain projection.
///
/// The terrain scan runs in `PreUpdate` before [`lunco_time::SimulationAdmissionSet`]. A
/// newly composed DEM therefore declares its exact simulation hold before the
/// next fixed loop can advance.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsdTerrainSet {
    /// Wait for and validate the asynchronously loaded LunCo USD schema.
    Schema,
    /// Examines every USD prim and starts any authored DEM terrain request.
    Bridge,
}

impl Plugin for UsdTerrainPlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(
            PreUpdate,
            UsdTerrainSet::Schema
                .after(lunco_core::RuntimeCycleSet::Lifecycle)
                .before(UsdTerrainSet::Bridge),
        )
        .configure_sets(
            PreUpdate,
            UsdTerrainSet::Bridge.before(lunco_time::SimulationAdmissionSet),
        );
        app.init_resource::<TerrainSchemaStatus>();
        app.add_systems(
            PreUpdate,
            (validate_terrain_schema, publish_terrain_schema_status)
                .chain()
                .in_set(UsdTerrainSet::Schema),
        );
        app.add_systems(
            PreUpdate,
            (
                release_pending_dem_datasets,
                bridge_usd_dem_terrain
                    .run_if(lunco_time::scene_time_ready)
                    .run_if(terrain_schema_is_valid),
            )
                .chain()
                .in_set(UsdTerrainSet::Bridge),
        );
        app.add_systems(
            Update,
            (
                refresh_layered_terrain_layers
                    .run_if(lunco_time::scene_time_ready)
                    .run_if(terrain_schema_is_valid),
                cache_terrain_document,
                refresh_docbacked_terrain_from_doc
                    .run_if(lunco_time::scene_time_ready)
                    .run_if(terrain_schema_is_valid),
            ),
        );
        // Authoring tier: doc-backed terrains route live edits to their USD document's
        // runtime layer (journaled, non-destructive) instead of mutating the runtime
        // layer stack directly. Document-free terrains are handled in lunco-terrain-surface.
        app.init_resource::<TerrainEditPrimSeq>()
            .add_observer(close_terrain_edit_sequence)
            .add_observer(on_brush_terrain_authored)
            .add_observer(on_flatten_terrain_authored)
            .add_observer(on_place_crater_authored)
            .add_observer(on_place_rock_authored)
            .add_observer(on_remove_terrain_edit_authored)
            // Doc-backed crater/rock tuning authors to USD (→ project → regen), instead
            // of the direct stack-mutation path (which handles document-free terrains).
            .add_observer(on_obstacle_spec_authored);
    }
}

fn validate_terrain_schema(mut status: ResMut<TerrainSchemaStatus>) {
    if status.ready {
        return;
    }
    status.validate_registered_schema();
}

/// Publish schema drift through the shared telemetry event lane. The workbench
/// projects Error/Critical telemetry to its status bar, while headless/API users
/// still receive the same event through the normal telemetry stream.
fn publish_terrain_schema_status(mut status: ResMut<TerrainSchemaStatus>, mut commands: Commands) {
    if !status.ready || status.published {
        return;
    }
    status.published = true;
    let Some(error) = status.error.as_deref() else {
        return;
    };
    commands.trigger(lunco_telemetry_core::TelemetryEvent {
        name: "USD_SCHEMA_INVALID".to_owned(),
        source: 0,
        severity: lunco_telemetry_core::Severity::Critical,
        data: lunco_telemetry_core::TelemetryValue::String(format!(
            "Terrain projection schema contract is invalid: {}",
            error
        )),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

fn terrain_schema_is_valid(status: Res<TerrainSchemaStatus>) -> bool {
    status.is_valid()
}

/// Marks a terrain candidate resolved by the DEM bridge until its dataset retry.
#[derive(Component)]
struct DemBridged;

/// Revisit a terrain candidate after its asset or dataset admission fact arrives.
#[derive(Component)]
struct DemBridgeRetry;

#[derive(Default)]
struct DemBridgeCandidateIndex(HashMap<(AssetId<UsdStageAsset>, usize), DemBridgeCandidateSet>);

struct DemBridgeCandidateSet {
    generation: u64,
    plan: Weak<UsdStageProjectionPlan>,
    paths: HashSet<String>,
}

impl DemBridgeCandidateIndex {
    fn paths_for<R: UsdRead>(
        &mut self,
        asset: AssetId<UsdStageAsset>,
        generation: u64,
        plan: &Arc<UsdStageProjectionPlan>,
        reader: &R,
    ) -> &HashSet<String> {
        let key = (asset, Arc::as_ptr(plan) as usize);
        let current = self.0.get(&key).is_some_and(|cached| {
            cached.generation == generation
                && cached
                    .plan
                    .upgrade()
                    .is_some_and(|cached_plan| Arc::ptr_eq(&cached_plan, plan))
        });
        if !current {
            let paths = reader
                .prim_schema_facts_matching(&[], &["LunCoTerrainAPI"], "lunco:")
                .into_iter()
                .map(|facts| facts.path.to_string())
                .collect();
            self.0.insert(
                key,
                DemBridgeCandidateSet {
                    generation,
                    plan: Arc::downgrade(plan),
                    paths,
                },
            );
        }
        &self
            .0
            .get(&key)
            .expect("terrain candidate index is populated before it is read")
            .paths
    }
}

fn is_dem_bridge_candidate<R: UsdRead>(reader: &R, prim: &openusd::sdf::Path) -> bool {
    reader.has_api_schema(prim, "LunCoTerrainAPI")
        || reader.has_authored_attribute(prim, "lunco:assetMode")
        || reader.has_authored_attribute(prim, "lunco:terrain:surfaceRole")
}

/// A DEM prim whose declared delivered artifact is not installed yet.
///
/// The USD projection remains mounted, but it does not create a terrain build
/// request until the dataset registry reports the processed artifact ready.
/// This keeps a user-declined download out of terrain projection work and lets
/// the same authored prim resume through the normal projection path after an
/// explicit download completes.
#[derive(Component)]
pub struct DemDatasetPending {
    dataset_id: String,
}

/// A DEM terrain belongs to a Twin whose dataset manifest scan has not
/// finished. Keep the authored prim eligible for the bridge and its simulation
/// admission hold until the exact scope is known.
#[derive(Component, Debug, Clone)]
pub struct DemDatasetScanPending {
    scope: lunco_assets_datasets::DatasetScope,
}

impl DemDatasetScanPending {
    /// Mark a composed DEM whose Twin manifest scope has not finished scanning.
    pub fn new(scope: lunco_assets_datasets::DatasetScope) -> Self {
        Self { scope }
    }
}

impl DemDatasetPending {
    /// Exact registry identity that must become installed before this DEM can build.
    pub fn dataset_id(&self) -> &str {
        &self.dataset_id
    }

    /// Mark a composed DEM whose delivered artifact must be installed before
    /// the physics world can admit dynamic bodies.
    pub fn new(dataset_id: impl Into<String>) -> Self {
        Self {
            dataset_id: dataset_id.into(),
        }
    }
}

/// USD-backed [`LayerAttrSource`](lunco_terrain_surface::LayerAttrSource): reads a
/// child layer prim's attributes through the selected prepared or live reader, so
/// terrain-surface's layer parsers stay USD-free.
struct UsdLayerAttrs<'a, R: UsdRead> {
    reader: &'a R,
    sdf: openusd::sdf::Path,
    /// The USD namespace the logical names bind into: `lunco:layer:` for a layer
    /// prim's parameters (`LunCoTerrainLayerAPI`), `lunco:edit:` for an edit prim's
    /// (`LunCoTerrainEditAPI`). One adapter, because the two differ ONLY in prefix —
    /// and the prefix is exactly what a USD-free parser must not know.
    ns: &'static str,
}

/// `LunCoTerrainLayerAPI` — a layer prim's parameters.
const NS_LAYER: &str = "lunco:layer:";
/// `LunCoTerrainEditAPI` — one hand edit's parameters.
const NS_EDIT: &str = "lunco:edit:";

/// The USD property name for a layer parameter: `"size"` → `"lunco:layer:size"`
/// (`LunCoTerrainLayerAPI`).
///
/// The one place the mapping lives. Layer parsers speak *logical* names (`x`,
/// `size`, `seed`) — they are USD-free by design — and this adapter is what binds
/// them to USD, so the namespace belongs here rather than smeared across a dozen
/// parsers that would each have to remember it.
///
/// They used to be authored BARE, in the root property namespace, which is how a
/// rock layer's `size` came to collide with `UsdGeomCube`'s real `double size`:
/// two different meanings for one property name on prims that can be both.
fn ns_attr(ns: &str, name: &str) -> String {
    let full = format!("{ns}{name}");
    // The mapping is stringly, so report drift without turning a bad schema asset
    // into a process-wide panic from inside a Bevy system. The canonical names remain
    // the single runtime contract; schema validation is enforced by the USD schema
    // tests and this diagnostic is the production signal if a packaged artifact is
    // stale or malformed.
    if lunco_usd_authoring::schema::SchemaMetadata::global()
        .property(&full)
        .is_none()
    {
        warn_once!("[usd-terrain] canonical property `{full}` is absent from luncoSchema");
    }
    full
}

impl<R: UsdRead> UsdLayerAttrs<'_, R> {
    fn attr(&self, name: &str) -> String {
        ns_attr(self.ns, name)
    }

    /// Read a layer scalar while preserving the distinction between an omitted
    /// schema attribute and an explicitly malformed one. The projection may
    /// use a schema fallback only for the former.
    fn authored_f32(&self, name: &str) -> Result<Option<f32>, String> {
        let full = self.attr(name);
        if !self.reader.has_authored_attribute(&self.sdf, &full) {
            return Ok(None);
        }
        self.reader
            .real_f32(&self.sdf, &full)
            .ok_or_else(|| format!("{full} has an unsupported value type"))
            .map(Some)
    }

    fn authored_i64(&self, name: &str) -> Result<Option<i64>, String> {
        let full = self.attr(name);
        if !self.reader.has_authored_attribute(&self.sdf, &full) {
            return Ok(None);
        }
        self.reader
            .scalar::<i64>(&self.sdf, &full)
            .or_else(|| self.reader.scalar::<i32>(&self.sdf, &full).map(i64::from))
            .ok_or_else(|| format!("{full} has an unsupported value type"))
            .map(Some)
    }

    fn authored_bool(&self, name: &str) -> Result<Option<bool>, String> {
        let full = self.attr(name);
        if !self.reader.has_authored_attribute(&self.sdf, &full) {
            return Ok(None);
        }
        self.reader
            .boolean(&self.sdf, &full)
            .ok_or_else(|| format!("{full} has an unsupported value type"))
            .map(Some)
    }
}

impl<R: UsdRead> lunco_terrain_surface::LayerAttrSource for UsdLayerAttrs<'_, R> {
    fn get_f32(&self, name: &str) -> Option<f32> {
        self.reader.real_f32(&self.sdf, &self.attr(name))
    }
    fn get_f64(&self, name: &str) -> Option<f64> {
        self.reader.real(&self.sdf, &self.attr(name))
    }
    fn get_vec2(&self, name: &str) -> Option<[f64; 2]> {
        self.reader
            .attr_value(&self.sdf, &self.attr(name))
            .and_then(|v| v.try_as_vec_2d())
            .map(|v| [v.x, v.y])
    }
    fn get_i64(&self, name: &str) -> Option<i64> {
        // `TryFrom<Value>` is strict per variant, so probe both authored widths:
        // `int64` (the Inspector authors seeds full-range) and hand-authored `int`.
        let name = self.attr(name);
        self.reader.scalar::<i64>(&self.sdf, &name).or_else(|| {
            self.reader
                .scalar::<i32>(&self.sdf, &name)
                .map(|v| v as i64)
        })
    }
    fn get_string(&self, name: &str) -> Option<String> {
        // Textual USD types only — layer parser strings use the canonical namespace. A file reference
        // (`demSource`) is `asset`-typed and read via `get_asset`, not here.
        // `scalar::<String>` would read only `string`; `text` also reads `token`.
        self.reader.text(&self.sdf, &self.attr(name))
    }
    fn get_asset(&self, name: &str) -> Option<String> {
        // `asset`-typed reference (`lunco:layer:demSource`) — its own `Value::AssetPath`
        // variant, which `text`/`scalar::<String>` do NOT read. Returns the authored path.
        self.reader.asset(&self.sdf, &self.attr(name))
    }
    fn get_bool(&self, name: &str) -> Option<bool> {
        self.reader.boolean(&self.sdf, &self.attr(name))
    }
}

/// The `dem` (ground) child layer prim of a layered terrain, if authored.
fn find_dem_layer<R: UsdRead>(
    reader: &R,
    terrain: &openusd::sdf::Path,
) -> Option<openusd::sdf::Path> {
    sorted_terrain_children(reader, terrain)
        .into_iter()
        .find(|c| reader.text(c, "lunco:layer").as_deref() == Some("dem"))
}

/// Return terrain child prims in the one order used by both the runtime stack and
/// the Inspector projection. `StageView::children` is backed by a map, so relying
/// on its iteration order makes layer precedence and content keys process-dependent.
fn sorted_terrain_children<R: UsdRead>(
    reader: &R,
    terrain: &openusd::sdf::Path,
) -> Vec<openusd::sdf::Path> {
    let mut children = reader.children(terrain).into_iter().collect::<Vec<_>>();
    children.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    children
}

/// Parse the non-ground child layer prims (`craters`/`rocks`/…) into the
/// composable [`TerrainLayerStack`](lunco_terrain_surface::TerrainLayerStack) via the
/// registry. Shared by the bridge (initial build) and the live-edit refresh.
fn parse_terrain_layer_stack<R: UsdRead>(
    reader: &R,
    terrain: &openusd::sdf::Path,
    registry: &lunco_terrain_surface::TerrainLayerParserRegistry,
) -> lunco_terrain_surface::TerrainLayerStack {
    let mut stack = lunco_terrain_surface::TerrainLayerStack::default();
    // Runtime edit prims (`lunco:layer = "edit"`) — one prim per edit — aggregate into
    // the single `EditsLayer` (the runtime projection tier), folded on top at the end.
    let mut edits: Vec<(
        lunco_terrain_surface::LayerId,
        lunco_terrain_surface::EditKind,
    )> = Vec::new();
    // CANONICAL child order. `children()` iterates a hash map, so its order varies
    // per process AND per parse (bridge vs composed re-parse). The stack's fold
    // order feeds `SurfaceOracle::content_key` — unsorted, every launch minted a
    // fresh surface key for identical content, invalidating the entire tile/derived
    // map cache (cold-bake storm on every boot) and reordering non-commutative
    // edits. Sorting by path makes stack order — and thus the key and the composed
    // surface — a pure function of the document.
    for child in sorted_terrain_children(reader, terrain) {
        // An edit prim (`LunCoTerrainEditAPI`)? Aggregate into the single edits layer,
        // keyed by its prim path (its stable identity).
        let edit_attrs = UsdLayerAttrs {
            reader,
            sdf: child.clone(),
            ns: NS_EDIT,
        };
        if let Some(edit) = lunco_terrain_surface::parse_edit(
            lunco_terrain_surface::LayerId::new(child.as_str()),
            &edit_attrs,
        ) {
            edits.push(edit);
            continue;
        }
        let attrs = UsdLayerAttrs {
            reader,
            sdf: child.clone(),
            ns: NS_LAYER,
        };
        // Otherwise a normal composable layer prim (`lunco:layer = …`).
        let Some(layer_type) = reader.text(&child, "lunco:layer") else {
            continue;
        };
        if layer_type == "dem" {
            continue;
        }
        if !registry.knows(&layer_type) {
            warn!("[usd-dem] child layer '{layer_type}' has no registered terrain layer parser");
            continue;
        }
        if let Some(layer) = registry.parse(&layer_type, &attrs) {
            // Identity = the layer prim's path: unique, stable, already in hand. Lets
            // several same-kind layers coexist and be addressed individually.
            stack.push_layer(child.as_str(), layer);
        }
    }
    if !edits.is_empty() {
        stack.push_layer(
            lunco_terrain_surface::EDITS_LAYER_ID,
            std::sync::Arc::new(lunco_terrain_surface::EditsLayer::from_edits(edits)),
        );
    }
    stack
}

/// Seed the shared [`ObstacleFieldSpec`] from the USD-authored `craters`/`overzoom`/
/// `rocks` child layer prims so the Inspector's "Craters & Rocks" panel opens showing
/// the scene's actual values instead of the resource defaults. `overzoom` is the
/// Twin's close-range crater-detail layer, so it participates in the Craters master
/// switch even though it is a different analytic layer from full-size craters.
/// Mirrors the `SizeDist` the layer parsers build — `sizeMin`/`sizeMax` attrs with the
/// parsers' defaults (`craters` → 2/60, `rocks` → 0.2/(mode*4).max(2.5)) and the same
/// min ≤ mode ≤ max clamp — so a subsequent panel edit starts from the authored look
/// rather than jumping. Writes the resource only (no `UpdateObstacleFieldSpec`, no
/// re-stamp — the terrain already built from the same USD stack).
///
/// [`ObstacleFieldSpec`]: lunco_obstacle_field::spec::ObstacleFieldSpec
fn first_layer_path(layers: &[(String, String)], layer_type: &str) -> Option<String> {
    layers
        .iter()
        .find(|(_, ty)| ty == layer_type)
        .map(|(path, _)| path.clone())
}

/// The one enabled-state predicate for overzoom. Keep the parser's semantic
/// defaults authoritative; the bridge must not repeat their numeric defaults.
fn overzoom_layer_is_enabled<R: UsdRead>(reader: &R, path: &str) -> bool {
    let Ok(layer_path) = openusd::sdf::Path::new(path) else {
        return false;
    };
    let attrs = UsdLayerAttrs {
        reader,
        sdf: layer_path,
        ns: NS_LAYER,
    };
    let Some(lunco_terrain_surface::TerrainLayerParams::Overzoom { enabled, spec }) =
        lunco_terrain_surface::terrain_layer_params("overzoom", &attrs)
    else {
        return false;
    };
    enabled && (spec.relief_amp > 0.0 || spec.crater_mean > 0.0)
}

fn sync_obstacle_spec_from_usd<R: UsdRead>(
    reader: &R,
    terrain: &openusd::sdf::Path,
    spec: &mut lunco_obstacle_field::spec::ObstacleFieldSpec,
) {
    let mut has_crater_layer = false;
    let mut has_rocks_layer = false;
    let mut has_enabled_overzoom = false;
    for child in sorted_terrain_children(reader, terrain) {
        // Read through the SAME adapter the layer parsers use, so the `lunco:layer:`
        // namespace is applied in one place ([`ns_attr`]) and this panel cannot
        // drift from the parsers by reading a name they no longer author.
        let a = UsdLayerAttrs {
            reader,
            sdf: child.clone(),
            ns: NS_LAYER,
        };
        match reader.text(&child, "lunco:layer").as_deref() {
            // The Inspector owns one generic crater projection. Read the first
            // deterministic layer only; later same-kind layers remain independent
            // authored stack entries instead of clobbering the projection.
            Some("craters") if !has_crater_layer => {
                if let Some(lunco_terrain_surface::TerrainLayerParams::Craters { layer, seed }) =
                    lunco_terrain_surface::terrain_layer_params("craters", &a)
                {
                    has_crater_layer = true;
                    spec.craters = layer;
                    spec.seed = seed;
                }
            }
            Some("overzoom") => {
                has_enabled_overzoom |= overzoom_layer_is_enabled(reader, child.as_str());
            }
            // As with craters, preserve the first rock layer's projection. A
            // rock-only document still seeds the shared Inspector resource from
            // its authored seed; when craters exist, the crater seed remains the
            // master resource seed and the rock seed stays layer-local in USD.
            Some("rocks") if !has_rocks_layer => {
                if let Some(lunco_terrain_surface::TerrainLayerParams::Rocks {
                    layer, seed, ..
                }) = lunco_terrain_surface::terrain_layer_params("rocks", &a)
                {
                    has_rocks_layer = true;
                    spec.rocks = layer;
                    if !has_crater_layer {
                        spec.seed = seed;
                    }
                }
            }
            _ => {}
        }
    }
    if !has_crater_layer {
        // The panel's Craters checkbox is the master switch for both full-size
        // craters and the Twin's synthetic craterlets. Keep the typed spec's
        // traditional crater parameters untouched; only derive its visibility
        // from the authored overzoom layer when no traditional layer exists.
        spec.craters.enabled = has_enabled_overzoom;
    } else {
        spec.craters.enabled |= has_enabled_overzoom;
    }
    if !has_rocks_layer {
        // An absent generic layer is an explicit off state for the Inspector.
        // The user can turn it on, which authors the layer prim on demand.
        spec.rocks.enabled = false;
    }
}

/// Live-edit: when a stage is modified (a terrain layer prim was edited in the
/// Inspector / via `SetObjectProperty`), re-parse the composable stack of every
/// layered terrain on that stage and re-insert it. The change is picked up by
/// `regenerate_dem_layers` (it re-stamps off the retained base grid + re-scatters —
/// no GeoTIFF re-read), so terrain-layer tuning applies live.
///
/// **Document-free terrains only** (`Without<DocBackedTerrain>`). A doc-backed
/// terrain re-bakes from its registry document instead
/// ([`refresh_docbacked_terrain_from_doc`]) — the source of truth — so it doesn't
/// depend on the twin stage asset being reloaded (its `LiveRebuildExempt` marker
/// deliberately suppresses that reload). Routing exactly one path per terrain
/// avoids a double re-parse.
fn refresh_layered_terrain_layers(
    mut ev: MessageReader<AssetEvent<lunco_usd_bevy_stage::UsdStageAsset>>,
    stages: Res<Assets<lunco_usd_bevy_stage::UsdStageAsset>>,
    registry: Res<lunco_terrain_surface::TerrainLayerParserRegistry>,
    q: Query<
        (Entity, &lunco_usd_bevy_scene::UsdPrimPath),
        (
            With<lunco_terrain_surface::DemTerrainSurface>,
            Without<lunco_terrain_surface::DocBackedTerrain>,
        ),
    >,
    mut canonical: NonSendMut<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    mut commands: Commands,
) {
    let mut modified = std::collections::HashSet::new();
    for e in ev.read() {
        if let AssetEvent::Modified { id } = e {
            modified.insert(*id);
        }
    }
    if modified.is_empty() {
        return;
    }
    for (entity, prim_path) in &q {
        if !modified.contains(&prim_path.stage_handle.id()) {
            continue;
        }
        let Ok(sdf) = openusd::sdf::Path::new(&prim_path.path) else {
            continue;
        };
        // Read the LIVE canonical stage (reflects the in-place edit that raised
        // this Modified event).
        let id = prim_path.stage_handle.id();
        if canonical.get(id).is_none() {
            if let Some(stage_asset) = stages.get(&prim_path.stage_handle) {
                canonical.get_or_build(id, stage_asset);
            }
        }
        let Some(cs) = canonical.get(id) else {
            // No live stage is available and this external asset has no recipe
            // from which the canonical owner can build one — skip this update.
            continue;
        };
        if !project_wheel_soil(&cs.view(), &sdf, entity, prim_path, &mut commands)
            || !project_georef(&cs.view(), &sdf, entity, prim_path, &mut commands)
        {
            continue;
        }
        let stack = parse_terrain_layer_stack(&cs.view(), &sdf, &registry);
        // Despawn-safe: a scene reload can despawn this terrain between queue
        // time and apply_deferred — no-op instead of panicking.
        commands.entity(entity).try_insert(stack);
    }
}

/// Caches the backing USD **document** on a doc-projected DEM terrain: the raw
/// `DocumentId` handle of the live scene the terrain belongs to, plus the
/// [`DocBackedTerrain`](lunco_terrain_surface::DocBackedTerrain) marker. Its presence
/// is the switch that routes live edits to the **authoring tier** (author a USD op →
/// journal → project). Its *absence* means a document-free terrain (quick
/// `SpawnDemTerrain`, headless, tests — those carry no `UsdPrimPath`, so they never
/// match here), whose edits apply **directly** to the runtime layer.
///
/// Resolution is uniform: every doc-backed scene — twin default (`--scene` / workspace
/// Twin) and live-imported (`OpenFile`) alike — is a doc-backed twin scene, so the doc
/// is recovered from
/// [`DocBackedTwinScenes`](lunco_usd_bevy_twin::DocBackedTwinScenes) via the
/// stage's `twin://<authority>/<rel>` asset path. Retries each frame (guarded by
/// `Without<TerrainDocument>`) until the doc mounts; once resolved, it stops.
#[derive(Component)]
struct TerrainDocument {
    /// Raw `DocumentId` of the backing doc (rebuilt as `DocumentId` at the authoring
    /// boundary). The document is the edit authority; edits author there and project in.
    doc: u64,
}

/// Monotonic suffix for authored edit prim names (`edit_<n>` / `rock_<n>`), unique per
/// session so a removed edit's name is never reused. Starts at 0 but is re-seeded past
/// any existing children at every authoring site ([`seed_edit_seq_past_children`]) — a
/// runtime overlay restored from `.lunco/runtime/…` carries last session's prims, and
/// existing names remain reserved across restored and referenced opinions.
#[derive(Resource, Default)]
struct TerrainEditPrimSeq(HashMap<lunco_doc::DocumentId, u64>);

fn close_terrain_edit_sequence(
    event: On<lunco_doc_bevy::DocumentClosed>,
    mut sequences: ResMut<TerrainEditPrimSeq>,
) {
    sequences.0.remove(&event.event().doc);
}

fn terrain_document_stage(
    registry: &lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
    doc: lunco_doc::DocumentId,
    prim: &lunco_usd_bevy_scene::UsdPrimPath,
    stages: &lunco_usd_bevy_stage::canonical::CanonicalStages,
    assets: &Assets<UsdStageAsset>,
) -> Result<openusd::usd::Stage, String> {
    let document = registry
        .host(doc)
        .ok_or_else(|| format!("terrain document {doc} is unavailable"))?
        .document();
    let recipe = stages
        .admitted_recipe_for(prim.stage_handle.id(), assets)
        .map_err(|error| error.to_string())?;
    document
        .open_composed_stage_with_recipe(&recipe)
        .map_err(|error| error.to_string())
}

/// Advance `seq` past every `edit_<n>` / `rock_<n>` child already present under
/// `terrain_path` in the native document stage, so the next authored
/// name can never collide with a restored or historical prim. Runs at authoring time
/// (not doc-mount time) so it cannot race the `DocumentOpened` runtime-overlay
/// restore. Referenced and inactive children also reserve their authored names.
fn seed_edit_seq_past_children(
    stage: &openusd::usd::Stage,
    doc: lunco_doc::DocumentId,
    terrain_path: &str,
    seq: &mut TerrainEditPrimSeq,
) -> Result<(), String> {
    let prim = stage
        .prim(terrain_path)
        .map_err(|error| error.to_string())?;
    if !prim.is_valid().map_err(|error| error.to_string())? {
        return Err(format!(
            "terrain prim is absent from document {doc}: {terrain_path}"
        ));
    }
    let sequence = seq.0.entry(doc).or_default();
    for name in prim.child_names().map_err(|error| error.to_string())? {
        for prefix in ["edit_", "rock_"] {
            if let Some(n) = name
                .as_str()
                .strip_prefix(prefix)
                .and_then(|s| s.parse::<u64>().ok())
            {
                let next = n.checked_add(1).ok_or_else(|| {
                    format!("terrain edit name counter exhausted at {terrain_path}/{name}")
                })?;
                *sequence = (*sequence).max(next);
            }
        }
    }
    Ok(())
}

fn take_terrain_edit_name(
    seq: &mut TerrainEditPrimSeq,
    doc: lunco_doc::DocumentId,
    prefix: &str,
) -> Result<String, String> {
    let sequence = seq.0.entry(doc).or_default();
    let next = sequence
        .checked_add(1)
        .ok_or_else(|| format!("terrain edit name counter exhausted in {doc}"))?;
    let name = format!("{prefix}_{sequence}");
    *sequence = next;
    Ok(name)
}

fn terrain_authoring_outcome(
    outcome: Result<Option<lunco_doc::Ack>, String>,
    active: Option<&lunco_core::ActiveCommandId>,
    results: Option<&mut lunco_core::CommandResults>,
) {
    let result = match outcome {
        Ok(None) => return,
        Ok(Some(ack)) => Ok(ack),
        Err(error) => {
            warn!("[terrain-edit] {error}");
            Err(lunco_doc::Reject::InvalidOp(error))
        }
    };
    if let (Some(id), Some(results)) = (active.and_then(|active| active.get()), results) {
        results.record_handler_result(id, result);
    }
}

fn commit_terrain_group(
    registry: &mut lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
    doc: lunco_doc::DocumentId,
    ops: Vec<lunco_usd_document::document::UsdOp>,
    label: &str,
    journal: Option<&lunco_doc_bevy::JournalResource>,
) -> Result<lunco_doc::Ack, String> {
    let apply = || {
        registry
            .apply_group(doc, ops)
            .map_err(|error| error.to_string())
    };
    match journal {
        Some(journal) => journal.change_set(label, apply),
        None => apply(),
    }
}

/// Author each document-backed terrain edit as one atomic runtime-layer group.
/// The journal records the complete edit; native stage projection supplies the
/// resulting edit facts to the terrain owner. The terrain-surface observer owns
/// document-free terrain edits, so each terrain has one authoring path.
fn author_terrain_edit(
    kind: lunco_terrain_surface::EditKind,
    terrains: &Query<
        (&lunco_usd_bevy_scene::UsdPrimPath, &TerrainDocument),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    registry: &mut lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
    stages: &lunco_usd_bevy_stage::canonical::CanonicalStages,
    assets: &Assets<UsdStageAsset>,
    seq: &mut TerrainEditPrimSeq,
    journal: Option<&lunco_doc_bevy::JournalResource>,
) -> Result<Option<lunco_doc::Ack>, String> {
    let mut ack = None;
    for (prim_path, td) in terrains {
        let doc = lunco_doc::DocumentId::new(td.doc);
        let stage = terrain_document_stage(registry, doc, prim_path, stages, assets)?;
        seed_edit_seq_past_children(&stage, doc, &prim_path.path, seq)?;
        let name = take_terrain_edit_name(seq, doc, "edit")?;
        let edit_prim = format!("{}/{name}", prim_path.path.trim_end_matches('/'));
        // The edit prim + its `LunCoTerrainEditAPI` attributes, on the ephemeral
        // runtime layer (non-destructive), committed as ONE journal change set — so an
        // edit stays a single undo step even though it is now five ops rather than two.
        let mut ops = vec![lunco_usd_document::document::UsdOp::AddPrim {
            edit_target: lunco_usd_document::document::LayerId::runtime(),
            parent_path: prim_path.path.clone(),
            name,
            type_name: None,
            reference: None,
            reference_prim_path: None,
        }];
        // Logical names from the USD-free layer crate; `ns_attr` binds them into
        // `lunco:edit:` — the one place that namespace is applied.
        for (attr, ty, value) in lunco_terrain_surface::edit_attr_writes(&kind) {
            ops.push(lunco_usd_document::document::UsdOp::SetAttribute {
                edit_target: lunco_usd_document::document::LayerId::runtime(),
                path: edit_prim.clone(),
                name: ns_attr(NS_EDIT, attr),
                type_name: ty.to_string(),
                value,
            });
        }

        ack = Some(commit_terrain_group(
            registry,
            doc,
            ops,
            "Terrain edit",
            journal,
        )?);
    }
    Ok(ack)
}

fn on_brush_terrain_authored(
    trigger: On<lunco_terrain_surface::BrushTerrain>,
    status: Res<TerrainSchemaStatus>,
    terrains: Query<
        (&lunco_usd_bevy_scene::UsdPrimPath, &TerrainDocument),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
    stages: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    assets: Res<Assets<UsdStageAsset>>,
    active: Option<Res<lunco_core::ActiveCommandId>>,
    mut results: Option<ResMut<lunco_core::CommandResults>>,
    mut seq: ResMut<TerrainEditPrimSeq>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    if !status.is_valid() {
        return;
    }
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let Some(mut registry) = registry else { return };
    let outcome = author_terrain_edit(
        lunco_terrain_surface::EditKind::Brush {
            center: [ev.x as f64, ev.z as f64],
            radius: ev.radius as f64,
            amplitude: ev.amplitude as f64,
        },
        &terrains,
        &mut registry,
        &stages,
        &assets,
        &mut seq,
        journal.as_deref(),
    );
    terrain_authoring_outcome(outcome, active.as_deref(), results.as_deref_mut());
}

fn on_flatten_terrain_authored(
    trigger: On<lunco_terrain_surface::FlattenTerrain>,
    status: Res<TerrainSchemaStatus>,
    terrains: Query<
        (&lunco_usd_bevy_scene::UsdPrimPath, &TerrainDocument),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
    stages: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    assets: Res<Assets<UsdStageAsset>>,
    active: Option<Res<lunco_core::ActiveCommandId>>,
    mut results: Option<ResMut<lunco_core::CommandResults>>,
    mut seq: ResMut<TerrainEditPrimSeq>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    if !status.is_valid() {
        return;
    }
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let Some(mut registry) = registry else { return };
    let outcome = author_terrain_edit(
        lunco_terrain_surface::EditKind::Flatten {
            center: [ev.x as f64, ev.z as f64],
            radius: ev.radius as f64,
            target_y: ev.target_y as f64,
        },
        &terrains,
        &mut registry,
        &stages,
        &assets,
        &mut seq,
        journal.as_deref(),
    );
    terrain_authoring_outcome(outcome, active.as_deref(), results.as_deref_mut());
}

fn on_place_crater_authored(
    trigger: On<lunco_terrain_surface::PlaceCrater>,
    status: Res<TerrainSchemaStatus>,
    terrains: Query<
        (&lunco_usd_bevy_scene::UsdPrimPath, &TerrainDocument),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
    stages: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    assets: Res<Assets<UsdStageAsset>>,
    active: Option<Res<lunco_core::ActiveCommandId>>,
    mut results: Option<ResMut<lunco_core::CommandResults>>,
    mut seq: ResMut<TerrainEditPrimSeq>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    if !status.is_valid() {
        return;
    }
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let Some(mut registry) = registry else { return };
    let outcome = author_terrain_edit(
        lunco_terrain_surface::EditKind::Crater {
            center: [ev.x as f64, ev.z as f64],
            radius: ev.radius as f64,
            depth: ev.depth_or_default(),
        },
        &terrains,
        &mut registry,
        &stages,
        &assets,
        &mut seq,
        journal.as_deref(),
    );
    terrain_authoring_outcome(outcome, active.as_deref(), results.as_deref_mut());
}

/// Doc-backed manual rock placement: author ONE `lunco:layer = "rock"` child prim
/// (x/z/size/seed attrs) on the runtime layer. The stack re-parse picks it up via
/// the `rock` parser — a single addressable boulder, removable by its prim path.
fn on_place_rock_authored(
    trigger: On<lunco_terrain_surface::PlaceRock>,
    status: Res<TerrainSchemaStatus>,
    terrains: Query<
        (&lunco_usd_bevy_scene::UsdPrimPath, &TerrainDocument),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
    stages: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    assets: Res<Assets<UsdStageAsset>>,
    active: Option<Res<lunco_core::ActiveCommandId>>,
    mut results: Option<ResMut<lunco_core::CommandResults>>,
    mut seq: ResMut<TerrainEditPrimSeq>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    if !status.is_valid() {
        return;
    }
    let ev = trigger.event();
    let Some(mut registry) = registry else { return };
    for (prim_path, td) in &terrains {
        let doc = lunco_doc::DocumentId::new(td.doc);
        let name = terrain_document_stage(&registry, doc, prim_path, &stages, &assets)
            .and_then(|stage| seed_edit_seq_past_children(&stage, doc, &prim_path.path, &mut seq))
            .and_then(|()| take_terrain_edit_name(&mut seq, doc, "rock"));
        let name = match name {
            Ok(name) => name,
            Err(error) => {
                terrain_authoring_outcome(Err(error), active.as_deref(), results.as_deref_mut());
                return;
            }
        };
        let rock_prim = format!("{}/{name}", prim_path.path.trim_end_matches('/'));

        // `LunCoTerrainLayerAPI`. Namespaced, not bare: a bare `size` here is
        // `UsdGeomCube`'s real `double size` under a different meaning. `ns_attr` is
        // the one place the namespace is applied, and it checks the schema declares it.
        let mut ops = vec![lunco_usd_document::document::UsdOp::AddPrim {
            edit_target: lunco_usd_document::document::LayerId::runtime(),
            parent_path: prim_path.path.clone(),
            name,
            type_name: None,
            reference: None,
            reference_prim_path: None,
        }];
        let attrs: [(&str, &str, String); 5] = [
            ("lunco:layer", "token", "\"rock\"".to_string()),
            (&ns_attr(NS_LAYER, "x"), "float", format!("{}", ev.x)),
            (&ns_attr(NS_LAYER, "z"), "float", format!("{}", ev.z)),
            (
                &ns_attr(NS_LAYER, "size"),
                "float",
                format!("{}", ev.size_or_default()),
            ),
            (
                &ns_attr(NS_LAYER, "seed"),
                "int64",
                format!("{}", ev.seed_or_default() as i64),
            ),
        ];
        for (attr, ty, value) in attrs {
            ops.push(lunco_usd_document::document::UsdOp::SetAttribute {
                edit_target: lunco_usd_document::document::LayerId::runtime(),
                path: rock_prim.clone(),
                name: attr.to_string(),
                type_name: ty.to_string(),
                value,
            });
        }

        // Native document group validation commits the complete rock atomically.
        // The enclosing journal change set makes that group one undo step.
        let outcome =
            commit_terrain_group(&mut registry, doc, ops, "Place rock", journal.as_deref());
        let rejected = outcome.is_err();
        terrain_authoring_outcome(outcome.map(Some), active.as_deref(), results.as_deref_mut());
        if rejected {
            return;
        }
    }
}

/// Remove a doc-backed terrain edit by authoring a `RemovePrim` of its edit prim — the
/// removal `id` IS the prim path. Document-free removal is handled directly in
/// lunco-terrain-surface. Applies to the doc that owns the prim; others reject harmlessly.
fn on_remove_terrain_edit_authored(
    trigger: On<lunco_terrain_surface::RemoveTerrainLayer>,
    terrains: Query<&TerrainDocument, With<lunco_terrain_surface::DemTerrainSurface>>,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
) {
    let Some(mut registry) = registry else { return };
    let path = trigger.event().id.clone();
    for td in &terrains {
        let _ = registry.apply(
            lunco_doc::DocumentId::new(td.doc),
            lunco_usd_document::document::UsdOp::RemovePrim {
                edit_target: lunco_usd_document::document::LayerId::runtime(),
                path: path.clone(),
            },
        );
    }
}

fn cache_terrain_document(
    terrains: Query<
        (Entity, &lunco_usd_bevy_scene::UsdPrimPath),
        (
            With<lunco_terrain_surface::DemTerrainSurface>,
            Without<TerrainDocument>,
        ),
    >,
    twin_scenes: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    asset_server: Res<AssetServer>,
    mut commands: Commands,
) {
    for (entity, terrain_path) in &terrains {
        // Recover the backing document from `DocBackedTwinScenes` via the stage's
        // `twin://<authority>/<rel>` asset path. Both Twin default scenes (`--scene` /
        // workspace Twin) and live-imported (`OpenFile`) scenes are doc-backed twin
        // scenes now, so this one path covers both.
        let doc = asset_server
            .get_path(terrain_path.stage_handle.id())
            .and_then(|asset_path| {
                let rel_path = asset_path.path().to_string_lossy();
                let (name, rel) = lunco_assets_core::split_twin_rel(&rel_path)?;
                twin_scenes.doc_for(name, rel)
            });
        let Some(doc) = doc else {
            continue; // not mounted yet (retry next frame), or document-free.
        };
        debug!(
            "[terrain-doc] terrain {entity} → doc {} (DocBackedTerrain attached)",
            doc.0
        );
        // `LiveRebuildExempt`: an authored crater/rock/edit is an attribute-only doc
        // change; without this the twin projection would despawn + re-instantiate the
        // terrain (a full DEM re-read) per edit. The exempt marker suppresses that
        // reload; `refresh_docbacked_terrain_from_doc` re-bakes off the registry doc.
        commands.entity(entity).try_insert((
            TerrainDocument { doc: doc.0 },
            lunco_terrain_surface::DocBackedTerrain,
            lunco_usd_bevy_twin::LiveRebuildExempt,
        ));
    }
}

/// Document generation, as applied to the composed stage, that a doc-backed
/// terrain last read, so [`refresh_docbacked_terrain_from_doc`] re-parses only
/// when the stage moved.
#[derive(Component)]
struct TerrainDocGeneration(u64);

/// Document generation that was applied to the composed stage when
/// [`bridge_usd_dem_terrain`] read this terrain. Edits applied after it, also
/// while the DEM is still building, are not in the built terrain. Absent when
/// the stage had no recorded generation at that time.
#[derive(Component)]
struct TerrainBridgeGeneration(u64);

/// Whether `changed` (a prim path from a [`UsdChange`]) lies on or under
/// `terrain` — the only region whose edits can alter the terrain layer stack.
fn in_terrain_subtree(changed: &str, terrain: &str) -> bool {
    changed == terrain
        || changed
            .strip_prefix(terrain)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether a structural resync at `changed` can affect the terrain prim: the
/// change is inside the terrain subtree, or restructures one of its ancestors
/// (which can move or remove the subtree wholesale). `/` matches everything.
fn resync_touches_terrain(changed: &str, terrain: &str) -> bool {
    changed == "/"
        || in_terrain_subtree(changed, terrain)
        || terrain
            .strip_prefix(changed)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Re-bake a doc-backed DEM terrain from its backing registry document whenever
/// a change lands **on the terrain's subtree** (an authored crater/rock/edit op) —
/// the generation counter alone only gates the cheap early-out; the change ring
/// ([`UsdDocument::changes_since`]) decides whether a re-parse is due. Reads
/// the live composed stage and re-parses the composable `TerrainLayerStack` in place;
/// `regenerate_dem_layers` then re-stamps off the retained base grid (no GeoTIFF
/// re-read, no entity despawn).
///
/// This is the twin-scene counterpart to the asset-event
/// [`refresh_layered_terrain_layers`] (now document-free only): a doc-backed terrain's
/// `LiveRebuildExempt` marker suppresses the twin stage reload, so the document
/// generation applied to the composed stage is the re-bake trigger. The stage receives
/// a document edit in `PreUpdate`, after the edit is authored; the cursor
/// ([`TerrainDocGeneration`]) follows the stage, so an edit is consumed only once it
/// can be read. One re-bake path covers twin default and live-imported (`OpenFile`)
/// scenes alike.
fn refresh_docbacked_terrain_from_doc(
    registry: Option<
        Res<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
    // The live PCP-composed stage. Terrain projection reads the same
    // `CanonicalStage` as every other runtime projector; the stage is the
    // composed document that twin_projection updates for every authored op.
    stages: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    twin_scenes: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    parser: Res<lunco_terrain_surface::TerrainLayerParserRegistry>,
    mut obstacle_spec: ResMut<lunco_obstacle_field::ObstacleFieldSpec>,
    mut terrains: Query<
        (
            Entity,
            &lunco_usd_bevy_scene::UsdPrimPath,
            &TerrainDocument,
            Option<&mut TerrainDocGeneration>,
            Option<&TerrainBridgeGeneration>,
            Has<lunco_terrain_surface::DemBaseGrid>,
        ),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    mut commands: Commands,
) {
    let Some(registry) = registry else { return };
    for (entity, prim_path, td, tracker, bridged, has_base_grid) in &mut terrains {
        let doc = lunco_doc::DocumentId::new(td.doc);
        let Some(host) = registry.host(doc) else {
            continue;
        };
        let stage_id = prim_path.stage_handle.id();
        let Some(applied) = twin_scenes.applied_stage_generation(doc, stage_id) else {
            continue; // the document has not reached this stage yet
        };
        match tracker {
            Some(mut g) => {
                if g.0 == applied {
                    continue; // stage unchanged since our last re-bake
                }
                // The re-stamp needs the retained base grid and the parse needs the
                // live stage. The cursor keeps the edit pending until both exist.
                if !has_base_grid || stages.get(stage_id).is_none() {
                    continue;
                }
                let last = g.0;
                g.0 = applied;
                // Path/kind filter over the change ring: a generation bump alone
                // says nothing about WHERE the edit landed — runtime ops from a
                // spawn or an unrelated attr edit bump it too, and re-inserting
                // the stack on those trips change detection into a whole-terrain
                // re-bake (measured: 791 tile bakes / 9.8 s on an idle scene).
                // Only a change on the terrain subtree (or a structural resync of
                // an ancestor / full reload) re-parses.
                use lunco_usd_document::document::UsdChange;
                let mut touched = false;
                let mut oldest_seen: Option<u64> = None;
                for (r#gen, change) in host.document().changes_since(last) {
                    if oldest_seen.is_none() {
                        oldest_seen = Some(r#gen);
                    }
                    if r#gen > applied {
                        break; // not on the stage yet
                    }
                    let hit = match change {
                        UsdChange::FullReload => true,
                        UsdChange::Resync { path } => resync_touches_terrain(path, &prim_path.path),
                        UsdChange::InfoOnly { path, .. } => {
                            in_terrain_subtree(path, &prim_path.path)
                        }
                    };
                    if hit {
                        touched = true;
                        break;
                    }
                }
                if !touched {
                    // The ring is capped: if the oldest retained entry is newer
                    // than `last + 1`, changes were dropped and the view is
                    // incomplete — re-parse conservatively. A complete view with
                    // no subtree hit is a proven no-op.
                    if oldest_seen.is_some_and(|first| first <= last + 1) {
                        continue;
                    }
                }
                // fall through: re-parse composed + insert stack
            }
            None => {
                // First sight. The initial bridge parse (`bridge_usd_dem_terrain`) read
                // the BASE stage only, so a runtime overlay restored from
                // `.lunco/runtime/…` on `DocumentOpened` (e.g. a crater/rock layer the
                // user disabled last session) is NOT reflected in the just-built terrain.
                // If such an overlay exists we MUST re-bake from the composed (base ⊕
                // runtime) doc — otherwise the persisted disable is silently ignored and
                // the terrain shows the base values on every launch. `start_dem_restamp`
                // needs the retained `DemBaseGrid`, so wait for the async DEM build to
                // deposit it before triggering. With no runtime overlay the bridge parse
                // is authoritative → seed + skip (no wasted startup re-stamp).
                // Only prim specs on the terrain subtree count: any spawned
                // entity leaves prim specs elsewhere in the runtime layer, and
                // treating those as a persisted terrain override forced a
                // startup composed re-bake on scenes whose overlay never
                // touches the terrain.
                let has_runtime_override =
                    host.document().runtime_data().iter().any(|(path, spec)| {
                        spec.ty == openusd::sdf::SpecType::Prim
                            && in_terrain_subtree(path.as_str(), &prim_path.path)
                    });
                // Without a recorded bridge generation, which edits the built terrain
                // contains is unknown, so it is read again as well.
                let built = bridged
                    .filter(|_| !has_runtime_override)
                    .map(|generation| generation.0);
                if built.is_none() && !has_base_grid {
                    continue; // retry next frame, once the base grid is built
                }
                // The cursor starts at the generation the terrain was built from, so
                // an edit applied during the DEM build is still pending.
                commands
                    .entity(entity)
                    .try_insert(TerrainDocGeneration(built.unwrap_or(applied)));
                if built.is_some() {
                    continue; // nothing persisted to re-apply
                }
                // fall through: re-parse composed + insert stack → one startup re-bake
            }
        }
        let Ok(sdf) = openusd::sdf::Path::new(&prim_path.path) else {
            continue;
        };
        let Some(cs) = stages.get(stage_id) else {
            continue;
        };
        let reader = cs.view();
        // The initial bridge seeds the Inspector resource from the base stage.
        // This path is the authority for runtime overlays and later document
        // edits, so keep the projection synchronized with the same composed view
        // that produces the new terrain stack. Bypass change detection: this is a
        // document projection, not a new local spec edit.
        sync_obstacle_spec_from_usd(&reader, &sdf, obstacle_spec.bypass_change_detection());
        if !project_wheel_soil(&reader, &sdf, entity, prim_path, &mut commands)
            || !project_georef(&reader, &sdf, entity, prim_path, &mut commands)
        {
            continue;
        }
        let stack = parse_terrain_layer_stack(&reader, &sdf, &parser);
        // Despawn-safe: a scene reload can despawn this terrain between queue
        // time and apply_deferred — no-op instead of panicking.
        commands.entity(entity).try_insert(stack);
    }
}

/// Queue one logical terrain-layer attribute as its canonical USD namespaced op.
fn push_layer_attr(
    ops: &mut Vec<lunco_usd_document::document::UsdOp>,
    path: &str,
    name: &str,
    type_name: &str,
    value: String,
) {
    ops.push(lunco_usd_document::document::UsdOp::SetAttribute {
        edit_target: lunco_usd_document::document::LayerId::runtime(),
        path: path.to_string(),
        name: ns_attr(NS_LAYER, name),
        type_name: type_name.to_string(),
        value,
    });
}

/// Current layer identities from one native document composition.
fn terrain_layer_paths(
    stage: &openusd::usd::Stage,
    terrain: &openusd::sdf::Path,
) -> Result<Vec<(String, String)>, String> {
    let mut layers = Vec::new();
    for child in stage
        .prim(terrain)
        .map_err(|error| error.to_string())?
        .children()
        .map_err(|error| error.to_string())?
    {
        match child
            .attribute("lunco:layer")
            .get::<openusd::sdf::Value>()
            .map_err(|error| format!("{} lunco:layer: {error}", child.path()))?
        {
            Some(openusd::sdf::Value::Token(kind)) => {
                layers.push((child.path().to_string(), kind.to_string()))
            }
            None => {}
            Some(_) => return Err(format!("{} lunco:layer must be a token", child.path())),
        }
    }
    layers.sort();
    Ok(layers)
}

/// Pick a deterministic free name from the native document's complete children.
fn next_layer_name(
    stage: &openusd::usd::Stage,
    terrain: &openusd::sdf::Path,
    base: &str,
) -> Result<String, String> {
    let names: HashSet<String> = stage
        .prim(terrain)
        .map_err(|error| error.to_string())?
        .child_names()
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|name| name.to_string())
        .collect();
    for suffix in 0..=u64::MAX {
        let name = if suffix == 0 {
            base.to_owned()
        } else {
            format!("{base}_{suffix}")
        };
        if !names.contains(&name) {
            return Ok(name);
        }
    }
    Err(format!("terrain layer name space exhausted at {terrain}"))
}

/// Return the minimal runtime-overlay `AddPrim` operations needed to author below
/// a referenced parent. A Twin wrapper can compose `/Traverse/Terrain` while its
/// authored layer contains none of `/Traverse` or `/Traverse/Terrain`; adding a
/// child directly then fails because USD requires every authored parent spec.
///
/// The operations are returned to the caller's existing `ApplyUsdOps` change set,
/// preserving its all-or-nothing validation and one undo/journal unit.
fn ensure_document_parent_chain_ops(
    registry: &lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
    doc: lunco_doc::DocumentId,
    parent_path: &str,
) -> Option<Vec<lunco_usd_document::document::UsdOp>> {
    let segments: Vec<&str> = parent_path
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let mut current = String::new();
    let mut ops = Vec::new();
    for segment in segments {
        let path = format!("{current}/{segment}");
        let sdf = openusd::sdf::Path::new(&path).ok()?;
        let exists = registry.host(doc).is_some_and(|host| {
            host.document().data().spec(&sdf).is_some()
                || host.document().runtime_data().spec(&sdf).is_some()
        });
        if !exists {
            ops.push(lunco_usd_document::document::UsdOp::AddPrim {
                edit_target: lunco_usd_document::document::LayerId::runtime(),
                parent_path: if current.is_empty() {
                    "/".to_string()
                } else {
                    current.clone()
                },
                name: segment.to_string(),
                type_name: Some("Xform".to_string()),
                reference: None,
                reference_prim_path: None,
            });
        }
        current = path;
    }
    Some(ops)
}

fn author_crater_layer_attrs(
    ops: &mut Vec<lunco_usd_document::document::UsdOp>,
    path: &str,
    spec: &lunco_obstacle_field::spec::ObstacleFieldSpec,
) {
    push_layer_attr(
        ops,
        path,
        "enabled",
        "bool",
        spec.craters.enabled.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "density",
        "float",
        spec.craters.density.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeMode",
        "float",
        spec.craters.size.mode.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeMin",
        "float",
        spec.craters.size.min.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeMax",
        "float",
        spec.craters.size.max.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "depthRatio",
        "float",
        spec.craters.depth_ratio.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "rimRatio",
        "float",
        spec.craters.rim_height_ratio.to_string(),
    );
    // The u64 seed bit-casts through int64; the parser casts it back, so the
    // full Reseed range survives a composed-document round trip.
    push_layer_attr(ops, path, "seed", "int64", (spec.seed as i64).to_string());
}

fn author_rock_layer_attrs(
    ops: &mut Vec<lunco_usd_document::document::UsdOp>,
    path: &str,
    spec: &lunco_obstacle_field::spec::ObstacleFieldSpec,
    seed: u64,
) {
    push_layer_attr(ops, path, "enabled", "bool", spec.rocks.enabled.to_string());
    push_layer_attr(
        ops,
        path,
        "density",
        "float",
        spec.rocks.density.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeMode",
        "float",
        spec.rocks.size.mode.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeMin",
        "float",
        spec.rocks.size.min.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeMax",
        "float",
        spec.rocks.size.max.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "sizeExponent",
        "float",
        spec.rocks.size.exponent.to_string(),
    );
    push_layer_attr(
        ops,
        path,
        "dynamicFrac",
        "float",
        spec.rocks.dynamic_fraction.to_string(),
    );
    // Rock layers have their own authored seed. Preserve it when the singleton
    // Inspector resource is seeded from a crater layer, rather than silently
    // changing an unrelated rock layout on the next UI edit.
    push_layer_attr(ops, path, "seed", "int64", (seed as i64).to_string());
}

/// Commit obstacle parameters as one runtime-layer document group. Native
/// projection supplies the terrain owner with the resulting layer facts and
/// triggers its retained-grid restamp. Document-free terrains use the separate
/// terrain-surface observer. The initiating command receives the group's result.
fn on_obstacle_spec_authored(
    trigger: On<lunco_obstacle_field::plugin::UpdateObstacleFieldSpec>,
    status: Res<TerrainSchemaStatus>,
    terrains: Query<
        (&lunco_usd_bevy_scene::UsdPrimPath, &TerrainDocument),
        With<lunco_terrain_surface::DemTerrainSurface>,
    >,
    stages: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    assets: Res<Assets<UsdStageAsset>>,
    active: Option<Res<lunco_core::ActiveCommandId>>,
    mut results: Option<ResMut<lunco_core::CommandResults>>,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>,
    >,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) {
    if !status.is_valid() {
        return;
    }
    let Some(mut registry) = registry else {
        debug!("[obstacle-usd] spec update ignored: USD document registry is unavailable");
        return;
    };
    let spec = &trigger.event().spec;
    use lunco_terrain_surface::LayerAttrSource;
    debug!(
        "[obstacle-usd] spec update received: {} terrain(s), {} canonical stage(s)",
        terrains.iter().count(),
        stages.len(),
    );
    // Generic layer visibility is authored as an explicit enabled attribute.
    // Density and shape values remain untouched while a layer is off, so the
    // same settings survive a reload and can be enabled again in a later session.
    for (prim_path, td) in &terrains {
        let Ok(sdf) = openusd::sdf::Path::new(&prim_path.path) else {
            continue;
        };
        let doc = lunco_doc::DocumentId::new(td.doc);
        let stage = match terrain_document_stage(&registry, doc, prim_path, &stages, &assets) {
            Ok(stage) => stage,
            Err(error) => {
                terrain_authoring_outcome(Err(error), active.as_deref(), results.as_deref_mut());
                return;
            }
        };
        let reader = StageView::new(&stage);
        let mut layers = match terrain_layer_paths(&stage, &sdf) {
            Ok(layers) => layers,
            Err(error) => {
                terrain_authoring_outcome(Err(error), active.as_deref(), results.as_deref_mut());
                return;
            }
        };
        let mut ops = Vec::new();
        let has_crater_layer = layers.iter().any(|(_, ty)| ty == "craters");
        let has_enabled_overzoom_layer = layers
            .iter()
            .filter(|(_, ty)| ty == "overzoom")
            .any(|(path, _)| overzoom_layer_is_enabled(&reader, path));
        let has_rock_layer = layers.iter().any(|(_, ty)| ty == "rocks");
        let mut parent_chain_added = false;

        // A Twin need not pre-author either generic layer. Enabling the relevant
        // Inspector switch creates the missing prim in the runtime overlay.
        // A Twin that already has enabled overzoom uses that prim for the
        // Craters master switch. An authored-but-disabled overzoom layer does
        // not block adding the regular crater layer when the user enables it.
        for (kind, base_name, should_add) in [
            (
                "craters",
                "Craters",
                !has_crater_layer && !has_enabled_overzoom_layer && spec.craters.enabled,
            ),
            ("rocks", "Rocks", !has_rock_layer && spec.rocks.enabled),
        ] {
            if layers.iter().any(|(_, ty)| ty == kind) {
                continue;
            }
            if should_add {
                if !parent_chain_added {
                    let Some(parent_ops) =
                        ensure_document_parent_chain_ops(&registry, doc, &prim_path.path)
                    else {
                        warn!(
                            "[obstacle-usd] invalid terrain parent path {} in document {doc}",
                            prim_path.path
                        );
                        continue;
                    };
                    ops.extend(parent_ops);
                    parent_chain_added = true;
                }
                let name = match next_layer_name(&stage, &sdf, base_name) {
                    Ok(name) => name,
                    Err(error) => {
                        terrain_authoring_outcome(
                            Err(error),
                            active.as_deref(),
                            results.as_deref_mut(),
                        );
                        return;
                    }
                };
                let path = format!("{}/{}", prim_path.path.trim_end_matches('/'), name);
                ops.push(lunco_usd_document::document::UsdOp::AddPrim {
                    edit_target: lunco_usd_document::document::LayerId::runtime(),
                    parent_path: prim_path.path.clone(),
                    name,
                    type_name: Some("Xform".to_string()),
                    reference: None,
                    reference_prim_path: None,
                });
                ops.push(lunco_usd_document::document::UsdOp::SetAttribute {
                    edit_target: lunco_usd_document::document::LayerId::runtime(),
                    path: path.clone(),
                    name: "lunco:layer".to_string(),
                    type_name: "token".to_string(),
                    value: format!("\"{kind}\""),
                });
                layers.push((path, kind.to_string()));
            }
        }
        debug!(
            "[obstacle-usd] discovered {} composed layer child(ren) for {}",
            layers.len(),
            prim_path.path
        );
        // A singleton Inspector spec can edit one canonical generic layer per
        // kind. Keep all additional same-kind prims intact; they remain distinct
        // stack entries with their own authored parameters and identities.
        let canonical_craters = first_layer_path(&layers, "craters");
        let canonical_overzoom = first_layer_path(&layers, "overzoom");
        let canonical_rocks = first_layer_path(&layers, "rocks");
        for (path, layer_type) in layers {
            let is_canonical = match layer_type.as_str() {
                "craters" => canonical_craters.as_deref() == Some(path.as_str()),
                "overzoom" => canonical_overzoom.as_deref() == Some(path.as_str()),
                "rocks" => canonical_rocks.as_deref() == Some(path.as_str()),
                _ => false,
            };
            if !is_canonical {
                continue;
            }
            match layer_type.as_str() {
                "craters" => {
                    info!(
                        "[obstacle-usd] authoring craters enabled={} density={} sizeMode={} seed={:#x} → {path} (doc {})",
                        spec.craters.enabled,
                        spec.craters.density,
                        spec.craters.size.mode,
                        spec.seed,
                        td.doc
                    );
                    author_crater_layer_attrs(&mut ops, &path, spec);
                }
                "overzoom" => {
                    push_layer_attr(
                        &mut ops,
                        &path,
                        "enabled",
                        "bool",
                        spec.craters.enabled.to_string(),
                    );
                }
                "rocks" => {
                    let rock_seed = openusd::sdf::Path::new(&path)
                        .ok()
                        .map(|layer_path| UsdLayerAttrs {
                            reader: &reader,
                            sdf: layer_path,
                            ns: NS_LAYER,
                        })
                        .and_then(|attrs| attrs.get_i64("seed"))
                        .map(|seed| seed as u64)
                        .unwrap_or(spec.seed);
                    info!(
                        "[obstacle-usd] authoring rocks enabled={} density={} sizeMode={} seed={:#x} → {path} (doc {})",
                        spec.rocks.enabled,
                        spec.rocks.density,
                        spec.rocks.size.mode,
                        rock_seed,
                        td.doc
                    );
                    author_rock_layer_attrs(&mut ops, &path, spec, rock_seed);
                }
                _ => {}
            }
        }
        if !ops.is_empty() {
            let outcome = commit_terrain_group(
                &mut registry,
                doc,
                ops,
                "Terrain obstacle settings",
                journal.as_deref(),
            );
            let rejected = outcome.is_err();
            terrain_authoring_outcome(outcome.map(Some), active.as_deref(), results.as_deref_mut());
            if rejected {
                return;
            }
        }
    }
}

fn bridge_usd_dem_terrain(
    q: Query<
        (
            Entity,
            &lunco_usd_bevy_scene::UsdPrimPath,
            Has<DemBridgeRetry>,
        ),
        (
            Without<DemBridged>,
            Without<DemDatasetPending>,
            Without<DemDatasetScanPending>,
            Or<(
                Changed<lunco_usd_bevy_scene::UsdPrimPath>,
                With<DemBridgeRetry>,
            )>,
        ),
    >,
    // Live terrains already realized from a PRIOR instantiation pass. A stage
    // recompose (runtime-overlay restore, doc-backing) hands every prim a fresh
    // ECS entity; the previous pass's terrain survives long enough to double
    // the DEM build. Two live terrains for one authored prim stream two
    // collider rings from two oracles — the rover rides whichever surface is
    // higher (a stale smooth ring over the cratered fresh one reads as
    // "floating over every crater").
    q_prior_terrains: Query<
        (Entity, &lunco_usd_bevy_scene::UsdPrimPath),
        Or<(
            With<lunco_terrain_surface::DemTerrainRequest>,
            With<lunco_terrain_surface::DemHeightField>,
        )>,
    >,
    parents: Query<&ChildOf>,
    preview_roots: Query<(), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
    stages: Res<Assets<lunco_usd_bevy_stage::UsdStageAsset>>,
    twins: Res<lunco_assets_core::twin_source::TwinRoots>,
    asset_server: Res<AssetServer>,
    datasets: Res<lunco_assets_datasets::DatasetRegistry>,
    registry: Res<lunco_terrain_surface::TerrainLayerParserRegistry>,
    mut obstacle_spec: ResMut<lunco_obstacle_field::ObstacleFieldSpec>,
    canonical: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    twin_scenes: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut candidate_index: Local<DemBridgeCandidateIndex>,
    mut commands: Commands,
) {
    candidate_index
        .0
        .retain(|_, cached| cached.plan.strong_count() > 0);
    for (entity, prim_path, has_retry) in &q {
        // A document preview can compose the same authored paths as the live
        // scene, but it is not a terrain realization. Keep it out of the DEM
        // request, collider-ring, height-query, and global physics-readiness
        // paths. A future preview terrain product needs its own spatial and
        // render-only contract; a mission DEM request cannot serve both roles.
        if lunco_usd_bevy_scene::is_preview_only(entity, &parents, &preview_roots) {
            if has_retry {
                commands.entity(entity).try_remove::<DemBridgeRetry>();
            }
            continue;
        }

        let id = prim_path.stage_handle.id();
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            if !has_retry {
                commands.entity(entity).try_insert(DemBridgeRetry);
            }
            continue;
        };
        // Initial projection reads the worker-prepared plan. Only a later live
        // authored generation selects the canonical OpenUSD stage reader.
        let (reader, generation) = canonical.reader_for(id, stage_asset);
        let Ok(sdf) = openusd::sdf::Path::new(&prim_path.path) else {
            commands.entity(entity).try_insert(DemBridged);
            if has_retry {
                commands.entity(entity).try_remove::<DemBridgeRetry>();
            }
            continue;
        };
        let is_candidate = if generation == 0 {
            let candidate_plan = &stage_asset.projection_plan;
            candidate_index
                .paths_for(id, generation, candidate_plan, &reader)
                .contains(&prim_path.path)
        } else {
            is_dem_bridge_candidate(&reader, &sdf)
        };
        if !is_candidate {
            if has_retry {
                commands.entity(entity).try_remove::<DemBridgeRetry>();
            }
            continue;
        }
        commands.entity(entity).try_insert(DemBridged);
        // Newest pass wins: retire any prior terrain realized for this same
        // authored prim (same path + same stage asset). Its LOD tiles, ring
        // tiles, and scatter are reaped by their respective orphan reapers.
        for (prior, prior_path) in &q_prior_terrains {
            if prior != entity
                && !lunco_usd_bevy_scene::is_preview_only(prior, &parents, &preview_roots)
                && prior_path.path == prim_path.path
                && prior_path.stage_handle.id() == prim_path.stage_handle.id()
            {
                warn!(
                    "[usd-dem] retiring duplicate terrain entity {prior} for {} \
                     (superseded by a re-composed instantiation pass)",
                    prim_path.path
                );
                commands.entity(prior).try_despawn();
            }
        }
        let asset_path = asset_server.get_path(id);
        bridge_dem_prim_read(
            &reader,
            entity,
            prim_path,
            &sdf,
            asset_path.as_ref(),
            &twins,
            &datasets,
            &registry,
            obstacle_spec.bypass_change_detection(),
            &mut commands,
        );
        if let Some(applied) = lunco_usd_bevy_twin::scene_document_for(&twin_scenes, id)
            .and_then(|doc| twin_scenes.applied_stage_generation(doc, id))
        {
            commands
                .entity(entity)
                .try_insert(TerrainBridgeGeneration(applied));
        }
        if has_retry {
            commands.entity(entity).try_remove::<DemBridgeRetry>();
        }
    }
}

/// Read the same surface material on first admission and after document/stage edits.
fn project_wheel_soil<R: UsdRead>(
    reader: &R,
    sdf: &openusd::sdf::Path,
    entity: Entity,
    prim_path: &lunco_usd_bevy_scene::UsdPrimPath,
    commands: &mut Commands,
) -> bool {
    if reader.has_api_schema(sdf, "LunCoSoilAPI") {
        let read = |name| reader.real(sdf, name).filter(|x| x.is_finite());
        // The depth profile is optional, but an authored value must be valid:
        // a typo must not silently fall back to a uniform soil. The schema
        // gives these attributes no fallback, so an absent one reads as None.
        let optional = |name| match reader.real(sdf, name) {
            Some(value) if value.is_finite() => Some(Some(value)),
            Some(_) => None,
            None if reader.has_authored_attribute(sdf, name) => None,
            None => Some(None),
        };
        let soil = (|| {
            let unit_weight = read("lunco:soil:unitWeight")?;
            let surface_unit_weight = optional("lunco:soil:surfaceUnitWeight")?;
            let transition_depth = optional("lunco:soil:densityTransitionDepth")?;
            let (surface_unit_weight, density_transition_depth) =
                match (surface_unit_weight, transition_depth) {
                    (None, None) => (unit_weight, 0.0),
                    (Some(surface), Some(depth)) => (surface, depth),
                    // A profile needs both ends; half of one is an authoring error.
                    _ => return None,
                };
            let soil = lunco_terrain_surface::collider_ring::WheelSoil {
                pressure_gradient: read("lunco:soil:pressureGradient")?,
                cohesion: read("lunco:soil:cohesion")?,
                friction_angle: read("lunco:soil:frictionAngleDeg")?.to_radians(),
                unit_weight,
                shear_length: read("lunco:soil:shearLength")?,
                surface_unit_weight,
                density_transition_depth,
            };
            (soil.pressure_gradient > 0.0
                && soil.cohesion >= 0.0
                && (0.0..std::f64::consts::FRAC_PI_2).contains(&soil.friction_angle)
                && soil.unit_weight > 0.0
                && soil.shear_length > 0.0
                && soil.surface_unit_weight > 0.0
                && soil.surface_unit_weight <= soil.unit_weight
                && soil.density_transition_depth >= 0.0)
                .then_some(soil)
        })();
        let Some(soil) = soil else {
            reject_local_surface(
                commands,
                prim_path,
                "invalid or incomplete LunCoSoilAPI parameters",
            );
            return false;
        };
        commands.entity(entity).try_insert(soil);
    } else {
        commands
            .entity(entity)
            .try_remove::<lunco_terrain_surface::collider_ring::WheelSoil>();
    }
    project_far_horizon(reader, sdf, entity, prim_path, commands)
}

/// The surface's far-field skyline, read with its soil on every admission and
/// edit: `lunco:terrain:farHorizonElevationDeg`, elevations in degrees at equal
/// azimuth steps from terrain-local +X toward +Z.
fn project_far_horizon<R: UsdRead>(
    reader: &R,
    sdf: &openusd::sdf::Path,
    entity: Entity,
    prim_path: &lunco_usd_bevy_scene::UsdPrimPath,
    commands: &mut Commands,
) -> bool {
    const NAME: &str = "lunco:terrain:farHorizonElevationDeg";
    let samples = reader.reals(sdf, NAME);
    if samples.is_empty() {
        if reader.has_authored_attribute(sdf, NAME) {
            reject_local_surface(
                commands,
                prim_path,
                "farHorizonElevationDeg is not a real array",
            );
            return false;
        }
        commands
            .entity(entity)
            .try_remove::<lunco_terrain_surface::FarHorizonProfile>();
        return true;
    }
    let Some(profile) = lunco_terrain_surface::FarHorizonProfile::from_degrees(&samples) else {
        reject_local_surface(
            commands,
            prim_path,
            "farHorizonElevationDeg needs at least four finite elevations within ±90°",
        );
        return false;
    };
    commands.entity(entity).try_insert(profile);
    true
}

/// Project where a DEM terrain sits on its body, on first admission and after
/// document/stage edits.
///
/// A field that the terrain does not author is the one of the site it stands
/// under: the scene root, when that declares a site anchor. A terrain with
/// neither has no georeference. The body's radius becomes the curvature of the
/// surface, so it is read from the document and never from the anchors that
/// happen to be live.
fn project_georef<R: UsdRead>(
    reader: &R,
    sdf: &openusd::sdf::Path,
    entity: Entity,
    prim_path: &lunco_usd_bevy_scene::UsdPrimPath,
    commands: &mut Commands,
) -> bool {
    const FIELDS: [&str; 5] = [
        "lunco:anchor:lat",
        "lunco:anchor:lon",
        "lunco:anchor:height",
        "lunco:anchor:body",
        "lunco:anchor:heightReference",
    ];
    let declares_anchor = |prim: &openusd::sdf::Path| {
        FIELDS
            .iter()
            .any(|field| reader.has_authored_attribute(prim, field))
    };
    let site = reader
        .default_prim()
        .map(|name| format!("/{name}"))
        .filter(|root| {
            prim_path
                .path
                .strip_prefix(root.as_str())
                .is_some_and(|below| below.starts_with('/'))
        })
        .and_then(|root| openusd::sdf::Path::new(&root).ok())
        .filter(|root| declares_anchor(root));
    if site.is_none() && !declares_anchor(sdf) {
        commands
            .entity(entity)
            .try_remove::<lunco_terrain_surface::TerrainGeoref>();
        return true;
    }
    // The prim whose opinion on `field` holds for this terrain.
    let owner = |field: &str| {
        std::iter::once(sdf)
            .chain(site.as_ref())
            .find(|prim| reader.has_authored_attribute(prim, field))
    };
    let coordinate = |field: &str| match owner(field) {
        Some(prim) => reader.real(prim, field).filter(|value| value.is_finite()),
        None => Some(0.0),
    };
    let body = match owner("lunco:anchor:body") {
        Some(prim) => reader
            .scalar::<i32>(prim, "lunco:anchor:body")
            .filter(|body| *body != 0),
        None => Some(lunco_terrain_surface::DEFAULT_ANCHOR_BODY),
    };
    let (Some(body), Some(center_lat_deg), Some(center_lon_deg), Some(anchor_height_m)) = (
        body,
        coordinate("lunco:anchor:lat"),
        coordinate("lunco:anchor:lon"),
        coordinate("lunco:anchor:height"),
    ) else {
        reject_local_surface(
            commands,
            prim_path,
            "invalid `lunco:anchor:*` on the terrain or on its site: the body is a non-zero NAIF id and the coordinates are finite numbers",
        );
        return false;
    };
    let georef = lunco_terrain_surface::TerrainGeoref {
        body,
        center_lat_deg,
        center_lon_deg,
        anchor_height_m,
        meters_per_unit: reader.real(sdf, "metersPerUnit").unwrap_or(1.0),
    };
    commands.entity(entity).try_insert(georef);
    info!(
        "[usd-dem] georef: body {} lat {:.4} lon {:.4} height {:.1} m (mpu {})",
        georef.body,
        georef.center_lat_deg,
        georef.center_lon_deg,
        georef.anchor_height_m,
        georef.meters_per_unit
    );
    true
}

/// The DEM-bridge read body, over the selected composed read surface ([`UsdRead`]) —
/// reads the authored `lunco:assetMode` / child-layer / anchor attributes and
/// attaches the terrain request + composed stack + georef. Split out of
/// `bridge_usd_dem_terrain` so the read body can be driven directly by tests.
#[allow(clippy::too_many_arguments)]
fn bridge_dem_prim_read<R: UsdRead>(
    reader: &R,
    entity: Entity,
    prim_path: &lunco_usd_bevy_scene::UsdPrimPath,
    sdf: &openusd::sdf::Path,
    origin: Option<&bevy::asset::AssetPath<'_>>,
    twins: &lunco_assets_core::twin_source::TwinRoots,
    datasets: &lunco_assets_datasets::DatasetRegistry,
    registry: &lunco_terrain_surface::TerrainLayerParserRegistry,
    obstacle_spec: &mut lunco_obstacle_field::spec::ObstacleFieldSpec,
    commands: &mut Commands,
) {
    commands
        .entity(entity)
        .try_remove::<lunco_terrain_surface::FlatSiteSurface>();

    // A DEM-backed terrain: `lunco:assetMode = "dem"` (or "layered"). Its surface
    // is COMPOSED from child LAYER prims (`lunco:layer = "dem" | "craters" |
    // "rocks" | …`) — add a layer by adding a prim. The `dem` (ground)
    // layer supplies the heightmap source + window; the rest stamp/scatter/shade.
    let asset_mode = reader.text(sdf, "lunco:assetMode");
    let has_terrain_api = reader.has_api_schema(sdf, "LunCoTerrainAPI");
    if !project_wheel_soil(reader, sdf, entity, prim_path, commands) {
        return;
    }
    if has_terrain_api {
        commands.entity(entity).try_insert(TerrainTile);
    }
    match reader.text(sdf, "lunco:terrain:surfaceRole").as_deref() {
        Some("flat-site") if asset_mode.is_none() && has_terrain_api => {
            project_flat_site_surface(reader, entity, prim_path, sdf, commands);
        }
        Some("flat-site") if asset_mode.is_none() => {
            reject_local_surface(commands, prim_path, "flat-site requires LunCoTerrainAPI");
            return;
        }
        Some("flat-site") => {
            reject_local_surface(
                commands,
                prim_path,
                &format!(
                    "flat-site conflicts with assetMode={asset_mode:?}; one terrain source must own the surface"
                ),
            );
            return;
        }
        Some(role) => {
            reject_local_surface(
                commands,
                prim_path,
                &format!("unsupported lunco:terrain:surfaceRole={role:?}; expected flat-site"),
            );
            return;
        }
        None => {}
    }
    if !matches!(asset_mode.as_deref(), Some("dem") | Some("layered")) {
        return;
    }

    // The ground (`dem`) layer + the composable stack (craters/rocks/…),
    // parsed from the child layer prims (helpers shared with the live-edit refresh).
    let dem_layer_sdf = find_dem_layer(reader, sdf);
    let stack = parse_terrain_layer_stack(reader, sdf, registry);
    // Seed the Inspector's shared spec from the authored values so the panel opens
    // showing THIS scene's craters/rocks, not the resource defaults (caller passes
    // `bypass_change_detection` so it doesn't look like a runtime edit).
    sync_obstacle_spec_from_usd(reader, sdf, obstacle_spec);

    // DEM/ground parameters live on the `dem` child LAYER prim, as
    // `LunCoTerrainLayerAPI` (`lunco:layer:*`) — one prim, one name.
    //
    // There used to be a fallback chain: bare names (`windowM`, `demSource`) on the
    // dem prim, else `lunco:terrain:*` on the Terrain prim. Two names for one thing,
    // on two different prims, is not back-compat — it is two ways to be right and
    // several ways to be silently wrong, and the bare half collided with core USD
    // (`size`). The namespace split is now by prim: a LAYER prim carries
    // `lunco:layer:*`, the terrain SURFACE carries `lunco:terrain:*`.
    let dem_attrs = dem_layer_sdf.as_ref().map(|d| UsdLayerAttrs {
        reader,
        sdf: d.clone(),
        ns: NS_LAYER,
    });
    let Some(dem_layer) = dem_layer_sdf.as_ref() else {
        warn!("[usd-dem] prim {} has no DEM layer", prim_path.path);
        return;
    };
    let identifier = match reader.asset_identifier(dem_layer, "lunco:layer:demSource") {
        Ok(Some(identifier)) if !identifier.is_empty() => identifier,
        Ok(_) => {
            warn!(
                "[usd-dem] prim {} has no dem-layer demSource",
                prim_path.path
            );
            return;
        }
        Err(error) => {
            warn!("[usd-dem] source rejected: {error}");
            lunco_core::trigger_runtime_error(
                commands,
                "usd-dem-source-rejected",
                error.to_string(),
            );
            return;
        }
    };
    let region_fields = [
        "lunco:layer:regionalBlendM",
        "lunco:layer:regionalHeightOffsetM",
        "lunco:layer:localFrame",
    ];
    let regional = if reader.has_authored_attribute(dem_layer, "lunco:layer:regionalDemSource") {
        let source = match reader.asset_identifier(dem_layer, "lunco:layer:regionalDemSource") {
            Ok(Some(source)) if !source.is_empty() => source,
            _ => {
                reject_local_surface(
                    commands,
                    prim_path,
                    "regionalDemSource must name a regional DEM asset",
                );
                return;
            }
        };
        let read_required_real = |name: &str| {
            reader
                .has_authored_attribute(dem_layer, name)
                .then(|| reader.real(dem_layer, name))
                .flatten()
                .filter(|value| value.is_finite())
        };
        let Some(blend_m) = read_required_real(region_fields[0]).filter(|value| *value > 0.0)
        else {
            reject_local_surface(
                commands,
                prim_path,
                "regionalBlendM must be an authored positive finite double",
            );
            return;
        };
        let Some(regional_offset_m) = read_required_real(region_fields[1]) else {
            reject_local_surface(
                commands,
                prim_path,
                "regionalHeightOffsetM must be an authored finite double",
            );
            return;
        };
        let local_frame = if reader.has_authored_attribute(dem_layer, region_fields[2]) {
            match reader
                .text(dem_layer, region_fields[2])
                .and_then(|s| lunco_geotiff::GeoFrame::parse(&s))
            {
                Some(frame) => Some(frame),
                None => {
                    reject_local_surface(
                        commands,
                        prim_path,
                        "localFrame must be MOON_ME, MOON_PA, or WGS84",
                    );
                    return;
                }
            }
        } else {
            None
        };
        Some((source, blend_m, regional_offset_m, local_frame))
    } else {
        if region_fields
            .iter()
            .any(|name| reader.has_authored_attribute(dem_layer, name))
        {
            reject_local_surface(
                commands,
                prim_path,
                "regional parameters require regionalDemSource",
            );
            return;
        }
        None
    };
    let mut identifiers = vec![identifier.clone()];
    if let Some((source, _, _, _)) = &regional {
        identifiers.push(source.clone());
    }
    let mut uris = Vec::with_capacity(identifiers.len());
    for identifier in identifiers {
        let address = match lunco_assets_core::asset_path::load_asset_path(
            &identifier,
            origin,
            Some(twins),
            reader.native_asset_paths(),
        ) {
            Ok(address) => address,
            Err(error) => {
                warn!("[usd-dem] source rejected: {error}");
                lunco_core::trigger_runtime_error(
                    commands,
                    "usd-dem-source-rejected",
                    error.to_string(),
                );
                return;
            }
        };
        let address = if address.source() == &bevy::asset::io::AssetSourceId::Default {
            address.with_source(lunco_assets_core::LUNCO_SCHEME)
        } else {
            address
        };
        let uri = address.to_string();
        // A Twin manifest is the authoritative declaration for a downloadable
        // delivered artifact. Wait for its scan before deciding whether this
        // source is available; an unscanned scope means "not known yet", not
        // "missing". Once scanned, a declared-but-uninstalled product becomes a
        // pending projection rather than a fake terrain build with no ready input.
        if let Some((name, relative)) = lunco_assets_core::parse_twin_uri(&uri) {
            let root = match twins.root_for(name) {
                Ok(Some(root)) => root,
                Ok(None) => {
                    warn!("[usd-dem] cannot resolve Twin root for '{name}'");
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-dem-twin-authority-retired",
                        "DEM source uses a retired Twin mount.".to_owned(),
                    );
                    return;
                }
                Err(error) => {
                    error!("[usd-dem] Twin root lookup failed for '{name}': {error}");
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-dem-twin-authority-invalid",
                        error.to_string(),
                    );
                    return;
                }
            };
            let source_identity = match twins.logical_identity_for_authority(name) {
                Ok(identity) => identity,
                Err(error) => {
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-dem-twin-authority-invalid",
                        error.to_string(),
                    );
                    return;
                }
            };
            let display_name = match twins.display_name_for_authority(name) {
                Ok(display_name) => display_name,
                Err(error) => {
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-dem-twin-authority-invalid",
                        error.to_string(),
                    );
                    return;
                }
            };
            let scope = lunco_assets_datasets::DatasetScope::Twin {
                source_identity,
                authority: Some(name.to_owned()),
                display_name,
                root,
            };
            if !datasets.is_scope_scanned(&scope) {
                commands.entity(entity).try_remove::<DemBridged>();
                commands
                    .entity(entity)
                    .try_insert(DemDatasetScanPending::new(scope));
                return;
            }
            if let Some(entry) = datasets.declared_artifact(&scope, std::path::Path::new(relative))
            {
                if !entry.available() {
                    let detail = format!(
                        "Terrain data '{}' is not installed. Open Settings > Data & libraries to download and prepare it. Simulation stays paused.",
                        entry.name
                    );
                    commands
                        .entity(entity)
                        .try_insert(DemDatasetPending::new(entry.id.clone()));
                    commands.trigger(lunco_telemetry_core::TelemetryEvent {
                        name: "DEM_DATASET_REQUIRED".to_owned(),
                        source: 0,
                        severity: lunco_telemetry_core::Severity::Warning,
                        data: lunco_telemetry_core::TelemetryValue::String(detail),
                        timestamp: 0.0,
                        sim_secs: 0.0,
                        sim_tick: 0,
                    });
                    return;
                }
            }
        }

        uris.push(uri);
    }
    let uri = uris.remove(0);
    let regional_request = regional.map(|(_, blend_m, regional_offset_m, local_frame)| {
        lunco_terrain_surface::RegionalDemRequest {
            uri: uris.remove(0),
            blend_m,
            regional_offset_m,
            local_frame,
        }
    });

    // Directory lookup and heightmap reads run in the existing terrain worker.
    // The request retains the canonical contributing-layer address unchanged.
    let window_m = match dem_attrs
        .as_ref()
        .map(|a| a.authored_f32("windowM"))
        .transpose()
    {
        Ok(Some(Some(value))) => value,
        Ok(Some(None) | None) => 0.0,
        Err(reason) => {
            warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
            return;
        }
    };
    let target_res = match dem_attrs
        .as_ref()
        .map(|a| a.authored_i64("targetRes"))
        .transpose()
    {
        Ok(Some(Some(value))) => value,
        Ok(Some(None) | None) => 0,
        Err(reason) => {
            warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
            return;
        }
    };
    let (half_window, target_res) =
        match lunco_terrain_surface::resolve_dem_request_parameters(window_m, target_res) {
            Ok(parameters) => parameters,
            Err(reason) => {
                warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
                return;
            }
        };
    let collider_defaults = lunco_terrain_surface::TerrainColliderSettings::default();
    let collider_depth = match dem_attrs
        .as_ref()
        .map(|a| a.authored_i64("colliderDepth"))
        .transpose()
    {
        Ok(Some(Some(value))) => value,
        Ok(Some(None) | None) => i64::from(collider_defaults.max_depth),
        Err(reason) => {
            warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
            return;
        }
    };
    let collider_resolution = match dem_attrs
        .as_ref()
        .map(|a| a.authored_i64("colliderResolution"))
        .transpose()
    {
        Ok(Some(Some(value))) => value,
        Ok(Some(None) | None) => collider_defaults.tile_resolution as i64,
        Err(reason) => {
            warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
            return;
        }
    };
    let collider =
        match lunco_terrain_surface::resolve_collider_settings(collider_depth, collider_resolution)
        {
            Ok(settings) => settings,
            Err(reason) => {
                warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
                return;
            }
        };
    // `lodViz` = stream CDLOD tiles (default ON) vs one static mesh.
    let lod_viz = match dem_attrs
        .as_ref()
        .map(|a| a.authored_bool("lodViz"))
        .transpose()
    {
        Ok(Some(Some(value))) => value,
        Ok(Some(None) | None) => true,
        Err(reason) => {
            warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
            return;
        }
    };
    // `colliderRing` = stream a per-body collider ring vs one static collider.
    // A static collider cannot represent analytic height layers at the visual
    // tile resolution. That is an explicit scene constraint, not a reason to
    // overwrite the authored choice, so reject the contradictory combination.
    let collider_ring = match dem_attrs
        .as_ref()
        .map(|a| a.authored_bool("colliderRing"))
        .transpose()
    {
        Ok(Some(Some(value))) => value,
        Ok(Some(None) | None) => true,
        Err(reason) => {
            warn!("[usd-dem] prim {} rejected: {reason}", prim_path.path);
            return;
        }
    };
    let has_height_layers = stack
        .0
        .iter()
        .any(|e| matches!(e.layer.id(), "craters" | "edits" | "overzoom"));
    if lod_viz && has_height_layers && !collider_ring {
        warn!(
            "[usd-dem] prim {} rejected: colliderRing=false cannot represent authored analytic height layers while lodViz=true",
            prim_path.path
        );
        return;
    }
    // Craters and edits are analytic modifiers on the surface oracle, sampled
    // at each consumer's own resolution; no separate grid-upsample control is
    // part of the terrain projection contract.

    if !project_georef(reader, sdf, entity, prim_path, commands) {
        return;
    }
    let layer_count = stack.0.len();
    if let Some(regional_request) = regional_request {
        commands.entity(entity).try_insert(regional_request);
    }
    commands.entity(entity).try_insert((
        lunco_terrain_surface::DemTerrainRequest {
            uri,
            half_window,
            target_res,
            lod_viz,
            collider_ring,
            collider,
        },
        stack,
        lunco_terrain_surface::DemTerrainSurface,
    ));
    // `lunco:terrain:lodFrozen` — a scripted shot pins its LOD once loaded rather
    // than re-selecting under a moving camera. On the SURFACE prim, per the
    // namespace split above (`lunco:terrain:*` here, `lunco:layer:*` on layers).
    if reader
        .boolean(sdf, "lunco:terrain:lodFrozen")
        .unwrap_or(false)
    {
        commands
            .entity(entity)
            .try_insert(lunco_terrain_surface::LodFrozen);
        info!(
            "[usd-dem] {} — LOD selection frozen after first load",
            prim_path.path
        );
    }
    // The terrain math is metres; another `metersPerUnit` does not rescale the DEM.
    if let Some(mpu) = reader.real(sdf, "metersPerUnit") {
        if (mpu - 1.0).abs() >= 1e-6 {
            warn!(
                "[usd-dem] prim {} authors metersPerUnit={mpu}; terrain assumes 1 m/unit — \
                 heights/colliders are NOT rescaled",
                prim_path.path
            );
        }
    }
    debug!(
        "[usd-dem] bridged layered terrain prim {} → DEM '{identifier}' (target_res {target_res}, \
         lod_viz {lod_viz}, collider_ring {collider_ring}, {layer_count} composed layer(s))",
        prim_path.path
    );
}

/// Project the standard USD geometry of an explicitly designated flat site
/// surface. This is the only source of the local globe cutout for non-DEM
/// terrain. The role is required because ramps, pads, and test solids can also
/// carry `LunCoTerrainAPI` but are not the scene's terrain datum.
///
/// A flat site is a finite `UsdGeomPlane`, not a box. A box has vertical side
/// faces, so using it as the render surface creates an authored wall at the
/// globe handoff and makes the physical horizon look like a straight tile edge.
/// `UsdGeomPlane` supplies exactly the finite surface that is rendered and the
/// terrain physics bridge gives it the corresponding zero-thickness collider.
fn reject_local_surface(
    commands: &mut Commands,
    prim_path: &lunco_usd_bevy_scene::UsdPrimPath,
    reason: &str,
) {
    let message = format!("{}: {reason}", prim_path.path);
    warn!("[usd-terrain] {message}");
    let subject = prim_path.path.clone();
    let detail = reason.to_owned();
    commands.queue(move |world: &mut World| {
        world
            .get_resource_or_insert_with(lunco_core::RuntimeFaults::default)
            .raise("usd-local-surface-invalid", None, subject, detail);
    });
    lunco_core::trigger_runtime_error(commands, "usd-local-surface-invalid", message);
}

fn project_flat_site_surface<R: UsdRead>(
    reader: &R,
    entity: Entity,
    prim_path: &lunco_usd_bevy_scene::UsdPrimPath,
    sdf: &openusd::sdf::Path,
    commands: &mut Commands,
) {
    let Some(type_name) = reader.type_name(sdf) else {
        reject_local_surface(
            commands,
            prim_path,
            "flat-site has no composed USD typeName",
        );
        return;
    };
    let Some(ShapeDims::Plane {
        width,
        length,
        axis,
    }) = read_shape_dims(reader, sdf, &type_name)
    else {
        reject_local_surface(
            commands,
            prim_path,
            "flat-site must be a valid UsdGeomPlane",
        );
        return;
    };
    let Ok(transform) = read_transform_from_usd(reader, sdf) else {
        reject_local_surface(commands, prim_path, "flat-site has an invalid local xform");
        return;
    };
    let scale = transform.scale;
    if !scale.is_finite() || scale.x <= 0.0 || scale.y <= 0.0 || scale.z <= 0.0 {
        reject_local_surface(
            commands,
            prim_path,
            "flat-site requires finite positive local scale",
        );
        return;
    }
    if axis != UsdGeomAxis::Y {
        reject_local_surface(
            commands,
            prim_path,
            "flat-site must author UsdGeomPlane axis=Y",
        );
        return;
    }
    let east = transform.rotation * bevy::math::Vec3::X;
    let up = transform.rotation * bevy::math::Vec3::Y;
    // The role's frame contract is the scene ENU frame. A yawed or tilted plane
    // is a different authored surface type and must be modelled explicitly,
    // rather than silently changing the globe clip axes.
    if east.dot(bevy::math::Vec3::X) < 1.0 - 1.0e-5 || up.dot(bevy::math::Vec3::Y) < 1.0 - 1.0e-5 {
        reject_local_surface(
            commands,
            prim_path,
            "flat-site must be an ENU-aligned, unrotated Plane",
        );
        return;
    }
    let surface = lunco_terrain_surface::FlatSiteSurface {
        half_extent_x_m: width * 0.5 * scale.x as f64,
        half_extent_z_m: length * 0.5 * scale.z as f64,
        center_x_m: transform.translation.x as f64,
        center_z_m: transform.translation.z as f64,
        top_y_m: transform.translation.y as f64,
    };
    if !surface.is_valid() {
        reject_local_surface(
            commands,
            prim_path,
            "flat-site produced a non-finite or non-positive footprint",
        );
        return;
    }
    commands.entity(entity).try_insert(surface);
    info!(
        "[usd-dem] flat-site {} → authored Plane footprint ±{:.1} x ±{:.1} m at ({:.1}, {:.1}, {:.1})",
        prim_path.path,
        surface.half_extent_x_m,
        surface.half_extent_z_m,
        surface.center_x_m,
        surface.top_y_m,
        surface.center_z_m
    );
}

/// Re-open a DEM projection after its declared delivered artifact becomes
/// installed. The bridge owns the projection marker; the dataset registry owns
/// the download, so this small lifecycle boundary is the only coupling needed
/// between them.
fn release_pending_dem_datasets(
    datasets: Res<lunco_assets_datasets::DatasetRegistry>,
    pending: Query<(Entity, &DemDatasetPending)>,
    scan_pending: Query<(Entity, &DemDatasetScanPending)>,
    mut commands: Commands,
) {
    for (entity, pending) in &scan_pending {
        if datasets.is_scope_scanned(&pending.scope) {
            commands
                .entity(entity)
                .try_remove::<(DemDatasetScanPending, DemBridged)>();
            commands.entity(entity).try_insert(DemBridgeRetry);
        }
    }
    for (entity, pending) in &pending {
        if datasets.installed(&pending.dataset_id).is_some() {
            commands
                .entity(entity)
                .try_remove::<(DemDatasetPending, DemBridged)>();
            commands.entity(entity).try_insert(DemBridgeRetry);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod dem_bridge_tests {
    //! The DEM bridge's authored-attribute contract, exercised through the REAL
    //! read body ([`bridge_dem_prim_read`]) off a live composed stage — the same
    //! path `bridge_usd_dem_terrain` runs, minus the asset-server plumbing a
    //! render-free test cannot (and need not) stand up. Commands are applied to a
    //! real `World`, and the assertions read back the components the projection
    //! actually attached — not intermediate parse values.

    use super::{
        DemDatasetScanPending, bridge_dem_prim_read, ensure_document_parent_chain_ops,
        push_layer_attr,
    };
    use bevy::ecs::world::CommandQueue;
    use bevy::prelude::*;
    use lunco_doc_bevy::DocumentRegistry;
    use lunco_usd_bevy_stage::canonical::CanonicalStage;
    use lunco_usd_compose::recipe::StageRecipe;
    use lunco_usd_document::document::UsdDocument;
    use openusd::sdf::Path as SdfPath;

    /// A minimal layered DEM terrain: `lunco:assetMode = "dem"` + a `dem` ground
    /// child layer carrying the `demSource`. `extra` is spliced into the Terrain
    /// prim's body; `layer_extra` into the ground layer prim's body.
    fn dem_scene(extra: &str, layer_extra: &str) -> String {
        format!(
            "#usda 1.0\n(\n    defaultPrim = \"Terrain\"\n)\n\
             def Xform \"Terrain\"\n{{\n\
             \x20   token lunco:assetMode = \"dem\"\n\
             {extra}\
             \x20   def Xform \"ground\"\n    {{\n\
             \x20       token lunco:layer = \"dem\"\n\
             \x20       asset lunco:layer:demSource = @site@\n\
             {layer_extra}\
             \x20   }}\n}}\n"
        )
    }

    #[test]
    fn obstacle_authoring_uses_the_layer_namespace() {
        let mut ops = Vec::new();
        push_layer_attr(
            &mut ops,
            "/Terrain/craters",
            "density",
            "float",
            "2.5".into(),
        );
        let lunco_usd_document::document::UsdOp::SetAttribute { name, .. } = &ops[0] else {
            panic!("terrain authoring must lower to SetAttribute");
        };
        assert_eq!(name, "lunco:layer:density");
    }

    #[test]
    fn referenced_terrain_parent_chain_is_lowered_before_layer_creation() {
        let mut registry = DocumentRegistry::<UsdDocument>::default();
        let (doc, _) = registry.open_file(
            "parent-chain-test.usda",
            "#usda 1.0\n(
    defaultPrim = \"Traverse\"
)
def Xform \"Traverse\"\n{\n}\n"
                .to_owned(),
        );
        let ops = ensure_document_parent_chain_ops(&registry, doc, "/Traverse/Terrain")
            .expect("valid parent path");
        assert_eq!(ops.len(), 1);
        assert!(matches!(
            &ops[0],
            lunco_usd_document::document::UsdOp::AddPrim {
                parent_path,
                name,
                type_name: Some(type_name),
                ..
            } if parent_path == "/Traverse" && name == "Terrain" && type_name == "Xform"
        ));
    }

    #[test]
    fn same_kind_layers_keep_the_first_projection_without_clobbering_the_stack() {
        let scene = dem_scene(
            "    def Xform \"CratersA\"\n    {\n\
             \x20       token lunco:layer = \"craters\"\n\
             \x20       float lunco:layer:density = 1.0\n\
             \x20       int64 lunco:layer:seed = 11\n\
             \x20   }\n\
             \x20   def Xform \"CratersB\"\n    {\n\
             \x20       token lunco:layer = \"craters\"\n\
             \x20       float lunco:layer:density = 2.0\n\
             \x20       int64 lunco:layer:seed = 22\n\
             \x20   }\n\
             \x20   def Xform \"RocksA\"\n    {\n\
             \x20       token lunco:layer = \"rocks\"\n\
             \x20       float lunco:layer:density = 3.0\n\
             \x20       int64 lunco:layer:seed = 33\n\
             \x20   }\n\
             \x20   def Xform \"RocksB\"\n    {\n\
             \x20       token lunco:layer = \"rocks\"\n\
             \x20       float lunco:layer:density = 4.0\n\
             \x20       int64 lunco:layer:seed = 44\n\
             \x20   }\n",
            "",
        );
        let (world, entity, spec) = bridge_with_spec(&scene);
        assert_eq!(
            spec.seed, 11,
            "the deterministic first crater layer seeds the projection"
        );
        assert_eq!(spec.craters.density, 1.0);
        assert_eq!(spec.rocks.density, 3.0);
        let stack = world
            .get::<lunco_terrain_surface::TerrainLayerStack>(entity)
            .expect("terrain layer stack attached");
        assert_eq!(
            stack.0.len(),
            4,
            "same-kind layers remain separate stack entries"
        );
    }

    #[test]
    fn rock_only_documents_seed_the_inspector_from_the_authored_rock_layer() {
        let scene = dem_scene(
            "    def Xform \"Rocks\"\n    {\n\
             \x20       token lunco:layer = \"rocks\"\n\
             \x20       float lunco:layer:density = 3.0\n\
             \x20       int64 lunco:layer:seed = 1234\n\
             \x20   }\n",
            "",
        );
        let (_, _, spec) = bridge_with_spec(&scene);
        assert_eq!(spec.seed, 1234);
    }

    #[test]
    fn rock_authoring_preserves_a_layer_local_seed() {
        let spec = lunco_obstacle_field::spec::ObstacleFieldSpec {
            seed: 99,
            ..Default::default()
        };
        let mut ops = Vec::new();
        super::author_rock_layer_attrs(&mut ops, "/Terrain/Rocks", &spec, 1234);
        let seed = ops.iter().find_map(|op| match op {
            lunco_usd_document::document::UsdOp::SetAttribute { name, value, .. }
                if name == "lunco:layer:seed" =>
            {
                Some(value.as_str())
            }
            _ => None,
        });
        assert_eq!(seed, Some("1234"));
    }

    #[test]
    fn obstacle_inspector_values_share_parser_defaults_and_clamps() {
        let scene = dem_scene(
            "    def Xform \"Craters\"\n    {\n\
             \x20       token lunco:layer = \"craters\"\n\
             \x20       float lunco:layer:density = 3.0\n\
             \x20       float lunco:layer:sizeMode = 4.0\n\
             \x20       float lunco:layer:sizeMin = 8.0\n\
             \x20       float lunco:layer:sizeMax = 2.0\n\
             \x20       int64 lunco:layer:seed = 42\n\
             \x20   }\n\
             \x20   def Xform \"Rocks\"\n    {\n\
             \x20       token lunco:layer = \"rocks\"\n\
             \x20       float lunco:layer:density = 5.0\n\
             \x20       float lunco:layer:sizeMode = 0.6\n\
             \x20       float lunco:layer:sizeMin = 1.0\n\
             \x20       float lunco:layer:sizeMax = 0.2\n\
             \x20   }\n",
            "",
        );
        let (_, _, spec) = bridge_with_spec(&scene);
        assert_eq!(spec.seed, 42);
        assert_eq!(spec.craters.size.min, 4.0);
        assert_eq!(spec.craters.size.mode, 4.0);
        assert_eq!(spec.craters.size.max, 4.0);
        assert_eq!(spec.rocks.size.min, 0.6);
        assert_eq!(spec.rocks.size.mode, 0.6);
        assert_eq!(spec.rocks.size.max, 0.6);
    }

    /// Run the real bridge body for `/Terrain` on a fresh world; returns the
    /// world + entity so each test reads back exactly the components it pins.
    fn bridge(scene: &str) -> (World, Entity) {
        let (world, entity, _) = bridge_with_spec(scene);
        (world, entity)
    }

    fn bridge_with_spec(
        scene: &str,
    ) -> (World, Entity, lunco_obstacle_field::spec::ObstacleFieldSpec) {
        bridge_at(scene, "/Terrain")
    }

    /// [`bridge_with_spec`] for the terrain prim at `path`.
    fn bridge_at(
        scene: &str,
        path: &str,
    ) -> (World, Entity, lunco_obstacle_field::spec::ObstacleFieldSpec) {
        let cs = CanonicalStage::from_recipe(&StageRecipe::from_source(
            "lunco://fixture/scene.usda",
            scene,
        ))
        .expect("stage builds");
        let view = cs.view();
        let registry = lunco_terrain_surface::TerrainLayerParserRegistry::default();
        let mut spec = lunco_obstacle_field::spec::ObstacleFieldSpec::default();
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let prim_path = lunco_usd_bevy_scene::UsdPrimPath {
            path: path.to_string(),
            ..Default::default()
        };
        let sdf = SdfPath::new(path).unwrap();
        let mut queue = CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, &world);
            bridge_dem_prim_read(
                &view,
                entity,
                &prim_path,
                &sdf,
                None,
                &lunco_assets_core::twin_source::TwinRoots::default(),
                &lunco_assets_datasets::DatasetRegistry::default(),
                &registry,
                &mut spec,
                &mut commands,
            );
        }
        queue.apply(&mut world);
        (world, entity, spec)
    }

    #[test]
    fn twin_dem_remains_scan_pending_until_its_manifest_scope_is_ready() {
        // `./` names a file beside the scene; a bare name is a search path.
        let scene = dem_scene("", "").replace("@site@", "@./site@");
        let twin_roots = lunco_assets_core::twin_source::TwinRoots::default();
        let twin_authority = twin_roots
            .register_authority("manifest-scan-fixture", std::env::temp_dir())
            .expect("temporary root is available");
        let root = lunco_assets_core::twin_uri(&twin_authority, "scene.usda");
        let cs = CanonicalStage::from_recipe(&StageRecipe::from_source(root, &scene))
            .expect("stage builds");
        let view = cs.view();
        let datasets = lunco_assets_datasets::DatasetRegistry::default();
        let registry = lunco_terrain_surface::TerrainLayerParserRegistry::default();
        let mut spec = lunco_obstacle_field::spec::ObstacleFieldSpec::default();
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let prim_path = lunco_usd_bevy_scene::UsdPrimPath {
            path: "/Terrain".to_string(),
            ..Default::default()
        };
        let sdf = SdfPath::new("/Terrain").unwrap();
        let mut queue = CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, &world);
            bridge_dem_prim_read(
                &view,
                entity,
                &prim_path,
                &sdf,
                None,
                &twin_roots,
                &datasets,
                &registry,
                &mut spec,
                &mut commands,
            );
        }
        queue.apply(&mut world);

        assert!(world.get::<DemDatasetScanPending>(entity).is_some());
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(entity)
                .is_none()
        );
    }

    #[test]
    fn lod_frozen_attr_attaches_lodfrozen_component() {
        // `lunco:terrain:lodFrozen = true` on the SURFACE prim (the
        // `lunco:terrain:*` half of the namespace split) must come out as the
        // `LodFrozen` component alongside the terrain request — that component
        // is what the streaming selector gates on for a cinematic shot.
        let scene = dem_scene("    bool lunco:terrain:lodFrozen = true\n", "");
        let (world, e) = bridge(&scene);
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(e)
                .is_some(),
            "dem terrain still projects a DemTerrainRequest"
        );
        assert!(
            world.get::<lunco_terrain_surface::LodFrozen>(e).is_some(),
            "authored lodFrozen=true must attach LodFrozen"
        );
    }

    #[test]
    fn absent_lod_frozen_attr_leaves_lod_live() {
        let scene = dem_scene("", "");
        let (world, e) = bridge(&scene);
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(e)
                .is_some(),
            "the bridge ran (request attached)"
        );
        assert!(
            world.get::<lunco_terrain_surface::LodFrozen>(e).is_none(),
            "no authored lodFrozen ⇒ LOD selection stays live"
        );
    }

    #[test]
    fn lod_frozen_false_is_not_frozen() {
        // An explicit `= false` is the same as absent — only an authored `true`
        // freezes.
        let scene = dem_scene("    bool lunco:terrain:lodFrozen = false\n", "");
        let (world, e) = bridge(&scene);
        assert!(world.get::<lunco_terrain_surface::LodFrozen>(e).is_none());
    }

    #[test]
    fn dem_layer_attrs_project_into_request() {
        // `lunco:layer:*` on the ground layer prim: windowM halves into
        // half_window, targetRes stays visual-only, and the collider lattice
        // projects as an independent physics contract.
        let scene = dem_scene(
            "",
            "        float lunco:layer:windowM = 512\n\
             \x20       int lunco:layer:targetRes = 128\n\
             \x20       int lunco:layer:colliderDepth = 7\n\
             \x20       int lunco:layer:colliderResolution = 33\n",
        );
        let (world, e) = bridge(&scene);
        let req = world
            .get::<lunco_terrain_surface::DemTerrainRequest>(e)
            .expect("request attached");
        assert_eq!(
            req.half_window, 256.0,
            "windowM = side length ⇒ half_window = windowM/2"
        );
        assert_eq!(req.target_res, 128);
        assert_eq!(req.collider.max_depth, 7);
        assert_eq!(req.collider.tile_resolution, 33);
        assert!(
            req.uri == "lunco://fixture/site",
            "demSource retains its composed directory identifier, got `{}`",
            req.uri
        );
        // Defaults: lodViz unauthored ⇒ streaming ON.
        assert!(req.lod_viz, "lodViz defaults to true");
    }

    #[test]
    fn malformed_or_out_of_range_dem_quality_is_rejected() {
        for layer_extra in [
            "        float lunco:layer:windowM = -1\n",
            "        int lunco:layer:targetRes = -1\n",
            "        int64 lunco:layer:targetRes = 8192\n",
            "        int lunco:layer:colliderDepth = 0\n",
            "        int lunco:layer:colliderResolution = 1\n",
            "        int lunco:layer:colliderResolution = 1025\n",
            "        string lunco:layer:lodViz = \"true\"\n",
        ] {
            let scene = dem_scene("", layer_extra);
            let (world, entity) = bridge(&scene);
            assert!(
                world
                    .get::<lunco_terrain_surface::DemTerrainRequest>(entity)
                    .is_none(),
                "invalid DEM quality must not become a different request: {layer_extra:?}"
            );
        }
    }

    #[test]
    fn explicit_static_collider_with_analytic_layers_is_rejected() {
        let scene = dem_scene(
            "    def Xform \"Detail\"\n    {\n\
             \x20       token lunco:layer = \"overzoom\"\n\
             \x20       float lunco:layer:amplitude = 0.08\n\
             \x20   }\n",
            "        bool lunco:layer:colliderRing = false\n",
        );
        let (world, entity) = bridge(&scene);
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(entity)
                .is_none(),
            "the bridge must not override colliderRing=false for analytic layers"
        );
    }

    #[test]
    fn collider_ring_uses_its_schema_default_independently_of_lod_viz() {
        // `colliderRing` is an independent schema property. Its fallback is
        // true even when visual streaming is disabled; the bridge must not
        // invent a dependency on `lodViz`.
        let scene = dem_scene("", "        bool lunco:layer:lodViz = false\n");
        let (world, e) = bridge(&scene);
        let req = world
            .get::<lunco_terrain_surface::DemTerrainRequest>(e)
            .expect("request attached");
        assert!(!req.lod_viz);
        assert!(
            req.collider_ring,
            "unauthored colliderRing uses the schema fallback"
        );
        assert_eq!(
            req.collider,
            lunco_terrain_surface::TerrainColliderSettings::default()
        );
    }

    #[test]
    fn explicit_collider_ring_wins_over_lod_viz_default() {
        let scene = dem_scene(
            "",
            "        bool lunco:layer:lodViz = false\n\
             \x20       bool lunco:layer:colliderRing = true\n",
        );
        let (world, e) = bridge(&scene);
        let req = world
            .get::<lunco_terrain_surface::DemTerrainRequest>(e)
            .expect("request attached");
        assert!(
            req.collider_ring,
            "authored colliderRing=true overrides the lodViz-follow default"
        );
    }

    #[test]
    fn overzoom_is_part_of_the_craters_master_switch() {
        let scene = dem_scene(
            "    def Xform \"Detail\"\n    {\n\
             \x20       token lunco:layer = \"overzoom\"\n\
             \x20       float lunco:layer:amplitude = 0.08\n\
             \x20       float lunco:layer:density = 0.25\n\
             \x20   }\n",
            "",
        );
        let (world, entity, spec) = bridge_with_spec(&scene);
        assert!(
            spec.craters.enabled,
            "an enabled overzoom layer must make the Craters panel switch on"
        );
        let stack = world
            .get::<lunco_terrain_surface::TerrainLayerStack>(entity)
            .expect("terrain layer stack attached");
        assert!(
            stack
                .0
                .iter()
                .any(|entry| entry.id.as_str().ends_with("Detail")),
            "enabled overzoom must remain in the composed stack"
        );
    }

    #[test]
    fn overzoom_enabled_false_preserves_authored_detail_but_removes_layer() {
        let scene = dem_scene(
            "    def Xform \"Detail\"\n    {\n\
             \x20       token lunco:layer = \"overzoom\"\n\
             \x20       bool lunco:layer:enabled = false\n\
             \x20       float lunco:layer:amplitude = 0.42\n\
             \x20       float lunco:layer:density = 0.25\n\
             \x20   }\n",
            "",
        );
        let (world, entity, spec) = bridge_with_spec(&scene);
        assert!(
            !spec.craters.enabled,
            "an explicitly disabled overzoom layer must turn the Craters switch off"
        );
        let stack = world
            .get::<lunco_terrain_surface::TerrainLayerStack>(entity)
            .expect("terrain layer stack attached");
        assert!(
            stack
                .0
                .iter()
                .all(|entry| !entry.id.as_str().ends_with("Detail")),
            "disabled overzoom must not contribute a height layer"
        );
    }

    #[test]
    fn generic_layers_can_be_disabled_without_losing_authored_density() {
        let scene = dem_scene(
            "    def Xform \"Craters\"\n    {\n\
             \x20       token lunco:layer = \"craters\"\n\
             \x20       bool lunco:layer:enabled = false\n\
             \x20       float lunco:layer:density = 4.5\n\
             \x20       float lunco:layer:sizeMode = 18.0\n\
             \x20   }\n\
             \x20   def Xform \"Rocks\"\n    {\n\
             \x20       token lunco:layer = \"rocks\"\n\
             \x20       bool lunco:layer:enabled = false\n\
             \x20       float lunco:layer:density = 32.0\n\
             \x20   }\n",
            "",
        );
        let (world, entity, spec) = bridge_with_spec(&scene);
        assert!(!spec.craters.enabled);
        assert_eq!(spec.craters.density, 4.5);
        assert!(!spec.rocks.enabled);
        assert_eq!(spec.rocks.density, 32.0);
        let stack = world
            .get::<lunco_terrain_surface::TerrainLayerStack>(entity)
            .expect("terrain layer stack attached");
        assert!(
            stack.0.iter().all(|entry| {
                !entry.id.as_str().ends_with("Craters") && !entry.id.as_str().ends_with("Rocks")
            }),
            "disabled generic layers must not contribute runtime layers"
        );
    }

    #[test]
    fn generic_layers_without_enabled_default_to_on() {
        let scene = dem_scene(
            "    def Xform \"Craters\"\n    {\n\
             \x20       token lunco:layer = \"craters\"\n\
             \x20       float lunco:layer:density = 4.5\n\
             \x20   }\n\
             \x20   def Xform \"Rocks\"\n    {\n\
             \x20       token lunco:layer = \"rocks\"\n\
             \x20       float lunco:layer:density = 32.0\n\
             \x20   }\n",
            "",
        );
        let (world, entity, spec) = bridge_with_spec(&scene);
        assert!(spec.craters.enabled);
        assert!(spec.rocks.enabled);
        let stack = world
            .get::<lunco_terrain_surface::TerrainLayerStack>(entity)
            .expect("terrain layer stack attached");
        assert_eq!(stack.0.len(), 2);
    }

    #[test]
    fn streaming_terrain_with_height_layers_rejects_static_collider() {
        // A static full-DEM collider cannot represent sub-DEM height layers.
        // That is an invalid authored combination, not permission for the
        // bridge to rewrite `colliderRing=false` to true.
        let scene = dem_scene(
            "    def Xform \"Detail\"\n    {\n\
             \x20       token lunco:layer = \"overzoom\"\n\
             \x20       float lunco:layer:amplitude = 0.08\n\
             \x20   }\n",
            "        bool lunco:layer:colliderRing = false\n",
        );
        let (world, e) = bridge(&scene);
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(e)
                .is_none(),
            "lodViz + analytic layers + colliderRing=false must be rejected"
        );
    }

    #[test]
    fn anchor_attrs_attach_terrain_georef() {
        let scene = dem_scene(
            "    double lunco:anchor:lat = -26.1332\n\
             \x20   double lunco:anchor:lon = 3.6335\n\
             \x20   double lunco:anchor:height = 1946\n",
            "",
        );
        let (world, e) = bridge(&scene);
        let georef = world
            .get::<lunco_terrain_surface::TerrainGeoref>(e)
            .expect("authored anchor attrs attach TerrainGeoref");
        assert_eq!(georef.center_lat_deg, -26.1332);
        assert_eq!(georef.center_lon_deg, 3.6335);
        assert_eq!(georef.anchor_height_m, 1946.0);
    }

    /// [`dem_scene`]'s terrain below a scene root with its own attributes.
    fn site_scene(root: &str, terrain: &str) -> String {
        format!(
            "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\n\
             def Xform \"World\"\n{{\n{root}\
             \x20   def Xform \"Terrain\"\n    {{\n\
             \x20       token lunco:assetMode = \"dem\"\n{terrain}\
             \x20       def Xform \"ground\"\n        {{\n\
             \x20           token lunco:layer = \"dem\"\n\
             \x20           asset lunco:layer:demSource = @site@\n\
             \x20       }}\n    }}\n}}\n"
        )
    }

    #[test]
    fn terrain_takes_the_anchor_fields_of_its_site() {
        let georef = |root: &str, terrain: &str| {
            let (world, entity, _) = bridge_at(&site_scene(root, terrain), "/World/Terrain");
            world
                .get::<lunco_terrain_surface::TerrainGeoref>(entity)
                .copied()
        };
        let earth = "    int lunco:anchor:body = 399\n    double lunco:anchor:lat = 45.25\n";
        let inherited = georef(earth, "").expect("a terrain on a site is georeferenced");
        assert_eq!((inherited.body, inherited.center_lat_deg), (399, 45.25));
        let own = georef(earth, "        int lunco:anchor:body = 301\n")
            .expect("a terrain with its own body is georeferenced");
        assert_eq!((own.body, own.center_lat_deg), (301, 45.25));
        let site_without_body =
            georef("    double lunco:anchor:lat = 10.0\n", "").expect("the root is a site");
        assert_eq!(
            site_without_body.body,
            lunco_terrain_surface::DEFAULT_ANCHOR_BODY
        );
        assert!(
            georef("", "").is_none(),
            "a scene without a site has no georeference"
        );
        assert!(
            georef(earth, "        int lunco:anchor:body = 0\n").is_none(),
            "an invalid body does not become the site's"
        );
    }

    #[test]
    fn no_anchor_attrs_no_georef() {
        let (world, e) = bridge(&dem_scene("", ""));
        assert!(
            world
                .get::<lunco_terrain_surface::TerrainGeoref>(e)
                .is_none(),
            "no authored anchor ⇒ no TerrainGeoref (the default is absence, not zeros)"
        );
    }

    #[test]
    fn flat_site_plane_projects_standard_geometry_into_surface_footprint() {
        let scene = r#"#usda 1.0
(
    defaultPrim = "Terrain"
    metersPerUnit = 1
)
def Plane "Terrain" (
    prepend apiSchemas = ["LunCoTerrainAPI"]
)
{
    token lunco:terrain:surfaceRole = "flat-site"
    double width = 2.0
    double length = 2.0
    token axis = "Y"
    double3 xformOp:translate = (0, 0, 0)
    double3 xformOp:scale = (50, 1, 50)
    uniform token[] xformOpOrder = ["xformOp:translate", "xformOp:scale"]
}
"#;
        let (world, entity) = bridge(scene);
        let surface = world
            .get::<lunco_terrain_surface::FlatSiteSurface>(entity)
            .expect("flat-site role projects a surface owner");
        assert_eq!(surface.half_extent_x_m, 50.0);
        assert_eq!(surface.half_extent_z_m, 50.0);
        assert_eq!(surface.top_y_m, 0.0);
        assert_eq!(surface.center_x_m, 0.0);
        assert_eq!(surface.center_z_m, 0.0);
    }

    #[test]
    fn non_dem_prim_is_ignored() {
        // No `lunco:assetMode` ⇒ the bridge must not attach anything.
        let scene = "#usda 1.0\n(\n    defaultPrim = \"Terrain\"\n)\n\
                     def Xform \"Terrain\"\n{\n    bool lunco:terrain:lodFrozen = true\n}\n";
        let (world, e) = bridge(scene);
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(e)
                .is_none()
        );
        assert!(
            world.get::<lunco_terrain_surface::LodFrozen>(e).is_none(),
            "lodFrozen on a non-terrain prim must not freeze anything"
        );
    }

    #[test]
    fn dem_terrain_without_dem_source_attaches_nothing() {
        // A dem-mode prim whose ground layer lacks `demSource` warns and bails —
        // no half-built request.
        let scene = "#usda 1.0\n(\n    defaultPrim = \"Terrain\"\n)\n\
                     def Xform \"Terrain\"\n{\n\
                     \x20   token lunco:assetMode = \"dem\"\n\
                     \x20   def Xform \"ground\"\n    {\n\
                     \x20       token lunco:layer = \"dem\"\n    }\n}\n";
        let (world, e) = bridge(scene);
        assert!(
            world
                .get::<lunco_terrain_surface::DemTerrainRequest>(e)
                .is_none()
        );
    }

    /// The change filter that keeps unrelated runtime ops (spawns, attr edits
    /// elsewhere) from re-parsing the terrain stack — see
    /// `refresh_docbacked_terrain_from_doc`.
    #[test]
    fn terrain_subtree_filter() {
        use super::{in_terrain_subtree, resync_touches_terrain};
        let t = "/World/Terrain";
        assert!(in_terrain_subtree("/World/Terrain", t));
        assert!(in_terrain_subtree("/World/Terrain/Layers/crater_1", t));
        assert!(!in_terrain_subtree("/World/TerrainB", t));
        assert!(!in_terrain_subtree("/World/Rover", t));
        assert!(!in_terrain_subtree("/World", t));

        // Resyncs additionally match ancestors (a moved/removed parent takes
        // the subtree with it) and the whole-stage path.
        assert!(resync_touches_terrain("/", t));
        assert!(resync_touches_terrain("/World", t));
        assert!(resync_touches_terrain("/World/Terrain/Layers", t));
        assert!(!resync_touches_terrain("/World/Rover", t));
        assert!(!resync_touches_terrain("/World/TerrainB", t));
    }
}
