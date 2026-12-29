//! Composable **terrain layer stack**.
//!
//! A DEM terrain is built from a *stack of layers*, authored as composable USD child
//! prims (`lunco:layer = "dem" | "craters" | "rocks" | …`). Each non-ground
//! layer contributes in one of these ways:
//! - **height_modifier** — an ANALYTIC [`HeightModifier`](lunco_terrain_core::HeightModifier)
//!   folded into the terrain's [`SurfaceOracle`](crate::oracle::SurfaceOracle)
//!   (craters, runtime edits). Sampled by the tile baker AND the collider at their
//!   own resolution, so feature crispness is unbounded by any grid;
//! - **stamp** height deltas into the working raster `HeightGrid` — only for layers
//!   that genuinely rasterise; prefer `height_modifier`;
//! - **scatter** entities onto the built surface (rocks, props, …) — main thread;
//!
//! The build / scatter / regenerate systems iterate the per-terrain [`TerrainLayerStack`]
//! uniformly, so **adding a new layer type needs no changes to them**: drop a new file
//! next to [`craters`] / [`rocks`], implement [`TerrainLayer`], write a
//! `fn(&dyn LayerAttrSource)` parser, and register it under a `lunco:layer` type with
//! [`TerrainLayerAppExt::add_terrain_layer`]. One layer = one file.
//!
//! Parsing is USD-free here (the USD bridge in `lunco-luncosim` wraps a prim reader as
//! a [`LayerAttrSource`]), so this crate stays composition-engine-only. Layers are
//! deterministic from a seed and held as `Arc<dyn TerrainLayer>` (`Send + Sync`) so a
//! stamp layer can be moved into the off-thread bake task.

mod craters;
mod edits;
mod fine_craters;
mod overzoom;
mod rocks;

use std::collections::HashMap;
use std::sync::Arc;

use avian3d::prelude::{Collider, RigidBody};
use bevy::prelude::*;
use lunco_obstacle_field::field::HeightGrid;
use lunco_obstacle_field::spec::{CraterLayer, RockLayer};
use lunco_terrain_core::Overzoom;

use crate::oracle::DemHeightField;

pub use craters::{crater_layer, make_crater_layer};
pub use edits::{EditKind, EditsLayer, edit_attr_writes, parse_edit};
pub(crate) use rocks::{
    PendingTerrainRockAdmission, ProceduralRock, admit_pending_terrain_rocks,
    clear_pending_terrain_rocks,
};
pub use rocks::{TerrainRock, rock_instance_layer, rock_layer};

/// Parameters decoded from one built-in USD-free terrain layer.
///
/// Disabled layers are still represented so an editor can preserve their
/// authored settings while toggling visibility; the runtime parser decides
/// whether the decoded layer contributes.
pub enum TerrainLayerParams {
    Craters {
        layer: CraterLayer,
        seed: u64,
    },
    Overzoom {
        enabled: bool,
        spec: Overzoom,
    },
    Rocks {
        layer: RockLayer,
        region_half_extent: f32,
        seed: u64,
    },
}

/// Rebuild the `craters`/`rocks` layers of `stack` from a typed [`ObstacleFieldSpec`]
/// (the Inspector's editable model), preserving every other layer (the surface
/// material intent, the ground `dem`, …). Mutating the stack through this trips
/// `Changed<TerrainLayerStack>`, so the terrain's off-thread `start_dem_restamp`
/// re-bakes — NO full scene reload, so the live world is never duplicated. This is
/// how the obstacle-field Inspector panel drives the composable USD-layer terrain.
pub fn apply_obstacle_spec_to_stack(
    stack: &mut TerrainLayerStack,
    spec: &lunco_obstacle_field::spec::ObstacleFieldSpec,
) {
    // The Inspector owns a single crater/rock config, so this path legitimately
    // replaces them by kind (multiple same-kind layers come from USD prims, which
    // build a fresh stack and are addressed by their `LayerId` prim path instead).
    stack
        .0
        .retain(|e| !matches!(e.layer.id(), "craters" | "rocks"));
    if spec.craters.enabled && spec.craters.density > 0.0 {
        stack.push_layer("craters", crater_layer(spec.craters, spec.seed));
    }
    if spec.rocks.enabled && spec.rocks.density > 0.0 {
        // Rocks scatter across the WHOLE DEM (`regionM = 0` resolves to the oracle's
        // half-extent), not just the ±region centre — capped to a sane total in the
        // layer so a 16 km map doesn't try to spawn hundreds of thousands of entities.
        //
        // FORCE Uniform sampling here (ignore `spec.pattern`): Poisson-disk fills the
        // ENTIRE region at `min_spacing` (a ~14 M-cell background grid + millions of
        // candidate points over an 8 km map) before subsetting — a ~12 s MAIN-THREAD
        // freeze. Blue-noise spacing is meaningless at full-map scale anyway; Uniform
        // is O(count). Poisson stays available for the small standalone arena path.
        stack.push_layer(
            "rocks",
            rock_layer(
                spec.rocks,
                0.0,
                lunco_obstacle_field::spec::Pattern::Uniform,
                spec.seed,
            ),
        );
    }
}

/// Stable identity of a **layer instance** (distinct from its `kind`). For a layer
/// authored in USD this is its **prim path** — unique, stable, hierarchical, already
/// in hand at the parse walk. For a runtime tool edit it is an **explicit handle**
/// (`edit/brush#3`), which becomes a real prim path once edits are authored as prims.
/// Never a synthesised heuristic: the path or an explicit id, nothing guessed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayerId(pub String);

impl LayerId {
    pub fn new(s: impl Into<String>) -> Self {
        LayerId(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for LayerId {
    fn from(s: &str) -> Self {
        LayerId(s.to_string())
    }
}

impl From<String> for LayerId {
    fn from(s: String) -> Self {
        LayerId(s)
    }
}

/// A layer paired with its stable [`LayerId`], in fold order.
#[derive(Clone)]
pub struct LayerEntry {
    pub id: LayerId,
    pub layer: Arc<dyn TerrainLayer>,
}

/// Kind + stack-id of the single consolidated runtime-edits layer (see [`edits`]).
/// All live tool edits fold into this one layer instead of one-per-stroke.
pub const EDITS_LAYER_ID: &str = "edits";

/// The composed, ordered layers of a DEM terrain (the non-ground stamp / scatter /
/// scatter layers; the `dem` ground layer drives the build itself). Authored as USD
/// child prims; consumed by the build/scatter/regenerate systems. Each entry carries
/// a stable [`LayerId`] so a specific layer can be addressed (edited / removed /
/// reordered) — several same-kind layers coexist.
#[derive(Component, Clone, Default)]
pub struct TerrainLayerStack(pub Vec<LayerEntry>);

impl TerrainLayerStack {
    /// Append a layer under an explicit identity.
    pub fn push_layer(&mut self, id: impl Into<LayerId>, layer: Arc<dyn TerrainLayer>) {
        self.0.push(LayerEntry {
            id: id.into(),
            layer,
        });
    }

    /// Remove the layer with this identity; returns whether one was removed.
    pub fn remove_layer(&mut self, id: &LayerId) -> bool {
        let before = self.0.len();
        self.0.retain(|e| &e.id != id);
        self.0.len() != before
    }

    /// Fold of every scattering layer's [`scatter_fingerprint`] (with its stack
    /// id), in stack order — the stack-level half of the idempotent-swap check
    /// (`finish_dem_restamp`). Layers that spawn nothing contribute nothing, so
    /// height-only param edits don't disturb the scatter key.
    ///
    /// [`scatter_fingerprint`]: TerrainLayer::scatter_fingerprint
    pub fn scatter_fingerprint(&self) -> u64 {
        let mut h = lunco_precompute::Fnv1a::new();
        for e in &self.0 {
            if let Some(f) = e.layer.scatter_fingerprint() {
                h.write_bytes(e.id.0.as_bytes());
                // Keep adjacent (id, fingerprint) pairs unambiguous when one
                // layer id is a prefix of another.
                h.write_u64(0);
                h.write_u64(f);
            }
        }
        h.finish()
    }

    /// Predict the composed surface key without constructing a [`SurfaceOracle`].
    ///
    /// This is the cheap classification path used by live layer edits. A stack
    /// containing a raster stamp returns `None`: a stamp changes the retained
    /// raster base and therefore must go through the normal off-thread compose.
    /// Analytic layers already expose the same content keys consumed by
    /// `SurfaceOracle::surface_key`, so a rocks-only edit can be identified before
    /// any oracle, tile, mesh, or collider work starts.
    pub fn analytic_surface_key(
        &self,
        base_key: u64,
        half_extent: f32,
        base_datum: f64,
        curvature_radius: Option<f64>,
    ) -> Option<u64> {
        let mut content = lunco_precompute::Fnv1a::new();
        let mut has_contributions = false;
        for entry in &self.0 {
            if entry.layer.stamps() {
                return None;
            }
            if let Some(contribution) = entry.layer.height_modifier(half_extent) {
                content.write_u64(contribution.content_key);
                has_contributions = true;
            }
        }
        if let Some(radius) = curvature_radius {
            let contribution = crate::oracle::curvature_contribution(radius, base_datum);
            content.write_u64(contribution.content_key);
            has_contributions = true;
        }
        let content_key = if has_contributions {
            content.finish()
        } else {
            0
        };
        let mut surface = lunco_precompute::Fnv1a::new();
        surface.write_u64(base_key);
        surface.write_u64(content_key);
        Some(surface.finish())
    }

    /// The current consolidated edits layer (a clone), or an empty one.
    fn edits_layer(&self) -> edits::EditsLayer {
        self.0
            .iter()
            .find(|e| e.layer.id() == EDITS_LAYER_ID)
            .and_then(|e| e.layer.as_any())
            .and_then(|a| a.downcast_ref::<edits::EditsLayer>())
            .cloned()
            .unwrap_or_default()
    }

    /// Replace the edits layer entry (dropped when empty). Always placed last so edits
    /// fold on top of the authored layers.
    fn set_edits_layer(&mut self, edits: edits::EditsLayer) {
        self.0.retain(|e| e.layer.id() != EDITS_LAYER_ID);
        if !edits.is_empty() {
            self.push_layer(EDITS_LAYER_ID, Arc::new(edits));
        }
    }

    /// Fold one edit into the single edits layer under a stable id.
    pub fn add_edit(&mut self, id: impl Into<LayerId>, kind: edits::EditKind) {
        let updated = self.edits_layer().with_edit(id.into(), kind);
        self.set_edits_layer(updated);
    }

    /// World footprint `[min_x, min_z, max_x, max_z]` of the edit identified by `id`,
    /// or `None` if it isn't an edit in this stack (e.g. it's a whole layer). Lets an
    /// undo/remove scope its re-bake to only the tiles the edit touched.
    pub fn edit_bounds(&self, id: &LayerId) -> Option<[f64; 4]> {
        self.edits_layer().edit_bounds(id)
    }

    /// Remove an edit (by its id) from the edits layer; returns whether one was removed.
    pub fn remove_edit(&mut self, id: &LayerId) -> bool {
        match self.edits_layer().without(id) {
            Some(updated) => {
                self.set_edits_layer(updated);
                true
            }
            None => false,
        }
    }
}

/// Marker: this terrain's scatter/material layers have been applied (one-shot until a
/// regenerate removes it). Stamp layers run in the DEM build; this gates the rest.
#[derive(Component)]
pub struct TerrainLayersApplied;

/// Scatter was requested, but generated rock bodies or visuals have not all
/// crossed their bounded ECS admission batches yet.
#[derive(Component)]
pub(crate) struct TerrainLayersPending;

/// The admitted [`TerrainLayerStack::scatter_fingerprint`], published when the
/// field enters its ordered admission queue. Completion is tracked separately
/// by [`TerrainLayersPending`] and [`TerrainLayersApplied`]. Recomposition must
/// compare content identity throughout admission, including partially shown fields.
#[derive(Component)]
pub struct TerrainScatterContent(pub u64);

/// Requests a scatter refresh while retaining the current terrain oracle and all
/// derived height products. This is the fast path for a scatter-only USD/spec edit.
#[derive(Component)]
pub(crate) struct TerrainScatterRefresh;

/// What a presentation World needs to scatter a terrain the simulation
/// scattered: its layer stack, physics identity and scatter fingerprint. The
/// placements are deterministic in these and the mirrored oracle, so the
/// presentation World draws the rocks the simulation collides with.
#[derive(Clone)]
pub struct TerrainScatterSource {
    fingerprint: u64,
    stack: TerrainLayerStack,
    order_key: lunco_physics::PhysicsOrderKey,
}

impl PartialEq for TerrainScatterSource {
    /// Equal fingerprints scatter the same content.
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint && self.order_key.0 == other.order_key.0
    }
}

impl TerrainScatterSource {
    /// The scatter source of a terrain the simulation scattered.
    pub fn of(content: &TerrainScatterContent, terrain: EntityRef) -> Self {
        Self {
            fingerprint: content.0,
            stack: terrain
                .get::<TerrainLayerStack>()
                .cloned()
                .unwrap_or_default(),
            order_key: terrain
                .get::<lunco_physics::PhysicsOrderKey>()
                .cloned()
                .unwrap_or_else(|| lunco_physics::PhysicsOrderKey(String::new())),
        }
    }

    /// Install `source` on a presentation terrain and request its scatter. The
    /// simulation retracts its scatter content while it rescatters; the
    /// presentation keeps its rocks until the new source arrives.
    pub fn apply(terrain: &mut EntityWorldMut, source: Option<Self>) {
        let Some(source) = source else {
            return;
        };
        terrain.insert((source.stack, source.order_key, TerrainScatterRefresh));
    }
}

/// Marker on every entity a scatter layer spawns, so a regenerate can despawn the
/// whole set generically (independent of which layer produced it).
#[derive(Component)]
pub struct TerrainScatterEntity;

/// Authoritative terrain owner for an entity spawned by a scatter layer.
///
/// Scatter entities may be reparented by presentation or selection systems, so
/// hierarchy is not an ownership contract. Native cleanup and pooling use this
/// component instead. Every layer that inserts [`TerrainScatterEntity`] must
/// insert this component with the terrain entity that owns the scatter.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainScatterOwner(pub Entity);

/// Retire one scatter entity before a layer refresh.
///
/// Procedural rocks remain as inert pooled entities; authored scatter keeps its
/// normal despawn lifecycle. Keeping this transition in one function prevents
/// the fast refresh and full re-stamp paths from drifting apart.
pub(crate) fn retire_scatter_entity(
    commands: &mut Commands,
    entity: Entity,
    procedural: bool,
    mut rock_pool: Option<&mut Vec<Entity>>,
) {
    if procedural {
        if let Some(pool) = rock_pool.take() {
            pool.push(entity);
        }
        commands.entity(entity).try_insert(Visibility::Hidden);
        commands
            .entity(entity)
            .try_remove::<(Collider, RigidBody)>();
    } else {
        commands.entity(entity).try_despawn();
    }
}

/// USD-free attribute getter handed to a layer parser. The USD bridge implements this
/// over a prim reader so layer parsers (and 3rd-party ones) need no USD dependency.
pub trait LayerAttrSource {
    fn get_f32(&self, name: &str) -> Option<f32>;
    /// Full precision — terrain-local metres, where `f32` would quantise a centre.
    fn get_f64(&self, name: &str) -> Option<f64>;
    fn get_i64(&self, name: &str) -> Option<i64>;
    /// A `string`- or `token`-typed textual value. NOT for a
    /// file reference — a DEM/asset path is `asset`-typed, read via [`Self::get_asset`].
    fn get_string(&self, name: &str) -> Option<String>;
    /// The authored path of an `asset`-typed reference (`lunco:layer:demSource`), as a
    /// plain string. Distinct from [`Self::get_string`]: an `asset` is its own USD value
    /// type, visible to the resolver and to layer-dependency walks; a path smuggled in a
    /// `string` is invisible to both. Mirrors `UsdRead::asset`.
    fn get_asset(&self, name: &str) -> Option<String>;
    fn get_bool(&self, name: &str) -> Option<bool>;
    /// A 2-vector (USD `double2`) — an edit's centre in terrain-local XZ.
    fn get_vec2(&self, name: &str) -> Option<[f64; 2]>;
}

/// Context handed to [`TerrainLayer::scatter`]: the terrain entity, its composed
/// surface oracle (base + analytic craters/edits, so scatter sits correctly
/// in/around craters), and the command + asset handles to spawn children. Assets
/// are `None` headless (server builds colliders only; visuals are client-side).
pub struct LayerScatterCx<'a, 'w, 's> {
    pub terrain: Entity,
    /// Spawn the static bodies of scattered content ([`TerrainScatterProducts`]).
    pub bodies: bool,
    /// Terrain and current layer identity used for stable generated-body admission.
    pub physics_identity: String,
    /// Authoritative Graphics quality for generated visual geometry.
    pub quality: lunco_render::RenderQualityProfile,
    /// The composed surface (rocks resolve ground height off this).
    pub oracle: &'a crate::oracle::SurfaceOracle,
    pub commands: &'a mut Commands<'w, 's>,
    /// `None` headless — and "are we a render build?" is now exactly "is this
    /// `Some`?". Terrain appearance is owned by the streamed terrain material;
    /// this context is only for terrain layer scattering.
    pub meshes: Option<&'a mut Assets<Mesh>>,
    pub asset_server: &'a AssetServer,
    /// Boulder meshes shared across ALL rock layers on ALL terrains — a handful of
    /// meshes instead of one per placed rock. See [`SharedRockAssets`].
    pub rock_assets: &'a mut SharedRockAssets,
    /// Reusable generated-rock entities owned by this terrain. Authored/placed
    /// rocks never enter this pool; their entity identity is part of the authored
    /// scene and must keep the normal rebuild lifecycle.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) rock_pool: &'a mut Vec<Entity>,
    /// Generated rocks cross the ECS boundary in bounded, ordered batches.
    pub(crate) pending_rock_admission: &'a mut PendingTerrainRockAdmission,
}

/// The shared boulder assets every rock layer draws with.
///
/// `PlaceRock` (the hand-placed instance layer) used to allocate a NEW `Mesh` per
/// rock — a permanent extra draw call each. Bucketing them into a resource means
/// every rock, placed or scattered, batches: ~6 draws for thousands of boulders.
///
/// The material half of this used to live here too (one shared
/// `Handle<StandardMaterial>`, hand-threaded through the scatter loop). It is gone:
/// rocks carry [`rocks::ROCK_LOOK`](super::terrain_layers::rocks) — one `PbrLook`
/// value — and `lunco-render-bevy` caches by its key, so the single shared material
/// is now a consequence of the data instead of something a caller can forget.
#[derive(Resource, Default)]
pub struct SharedRockAssets {
    /// Bucketed boulder meshes, keyed by the quantised radius bucket (see
    /// `rocks::size_bucket`).
    pub meshes: std::collections::HashMap<u32, Handle<Mesh>>,
    /// Deterministic CPU placements, keyed by the complete rock-field content
    /// key. Keeping placements separate from ECS entities lets an off/on toggle
    /// reuse the same field without rerunning the sampler.
    pub placements:
        std::collections::HashMap<u64, std::sync::Arc<[lunco_obstacle_field::sampler::Placement]>>,
}

/// Rock-specific Graphics inputs that require existing scatter entities and
/// shared meshes to be rebuilt. Other quality edits leave terrain layers alone.
#[derive(Resource, Default)]
pub(crate) struct TerrainScatterQualitySignature(Option<(usize, usize, usize, u32, u32)>);

fn terrain_scatter_quality_signature(
    profile: lunco_render::RenderQualityProfile,
) -> (usize, usize, usize, u32, u32) {
    (
        profile.terrain_rock_max_instances,
        profile.terrain_rock_mesh_buckets,
        profile.terrain_rock_mesh_cube_count,
        profile.terrain_rock_lod_start_distance.to_bits(),
        profile.terrain_rock_lod_fade_distance.to_bits(),
    )
}

/// Reapply authored rock layers when their Graphics geometry policy changes.
/// Existing entities are recycled by the ordinary scatter path, and the shared
/// mesh cache is keyed to the new geometry policy rather than serving stale
/// meshes built with the previous cube count.
pub(crate) fn mark_terrain_scatter_quality_changed(
    mut commands: Commands,
    quality: Res<lunco_render::RenderingQualitySettings>,
    mut signature: ResMut<TerrainScatterQualitySignature>,
    mut rock_assets: ResMut<SharedRockAssets>,
    terrains: Query<Entity, With<TerrainLayerStack>>,
) {
    let Ok(profile) = quality.validated_profile() else {
        return;
    };
    let next = terrain_scatter_quality_signature(profile);
    if signature.0 == Some(next) {
        return;
    }
    signature.0 = Some(next);
    rock_assets.meshes.clear();
    for entity in &terrains {
        commands.entity(entity).try_insert(TerrainScatterRefresh);
    }
}

/// A geometry/material layer on a DEM terrain. Implement + register a parser (in its
/// own file) to add a composable layer type with no changes to the build/scatter/
/// regenerate systems.
pub trait TerrainLayer: Send + Sync + 'static {
    /// Layer **kind** (`"craters"`, `"rocks"`, …) — selects behaviour via the parser
    /// registry; NOT an instance identity (every crater layer returns `"craters"`).
    ///
    // TODO(identity→USD): a layer's *identity* is its source USD prim path, not this
    // kind string. Carry the `SdfPath` from the parser through the projection so a
    // specific layer can be addressed / edited / removed / reordered (a `UsdOp` on that
    // path). This unblocks several same-kind layers (see `retain` in
    // `apply_obstacle_spec_to_stack`, which nukes ALL "craters" to replace one), dynamic
    // tool edits, and the schema-derived inspector. Do NOT synthesise a Rust-side id —
    // the prim path already is unique/stable/dynamic. Post-networking the canonical
    // StageSink projects per-prim by path, so this folds in for free.
    // See docs/architecture/terrain-substrate.md → "Dynamic modification".
    fn id(&self) -> &'static str;
    /// Runtime fingerprint of the params that change what
    /// [`scatter`](Self::scatter) spawns; `None` = this layer spawns nothing.
    /// Compared across recomposes to make the restamp swap idempotent
    /// (`finish_dem_restamp`). Never persisted — within-run comparison only.
    /// A layer that overrides `scatter` MUST override this too, or edits to its
    /// params will be treated as no-ops.
    fn scatter_fingerprint(&self) -> Option<u64> {
        None
    }
    /// The layer's **analytic** height contribution: a
    /// [`HeightModifier`](lunco_terrain_core::HeightModifier) folded into the
    /// terrain's [`SurfaceOracle`](crate::oracle::SurfaceOracle), sampled by the
    /// tile baker + collider at their own resolution (crispness unbounded by any
    /// grid). `half_extent` is the terrain's half side (metres) — deterministic
    /// placement generators derive their footprint from it. Default: none.
    fn height_modifier(&self, _half_extent: f32) -> Option<crate::oracle::HeightContribution> {
        None
    }
    /// Values this layer gives to the terrain's material, for relief that its shader draws itself. Default: none.
    fn look_params(&self) -> Vec<(&'static str, lunco_materials::ParamValue)> {
        Vec::new()
    }
    /// Radii `[from, below]` (m) that are drawn and large enough for a wheel to feel, but that contacts sampled every
    /// `step` metres leave out or flatten. Default: none.
    fn missed_by_contacts(&self, _step: f64) -> Option<[f64; 2]> {
        None
    }
    /// Stamp height deltas into the working raster grid (off-thread in the DEM
    /// build). Only for layers that genuinely rasterise — prefer
    /// [`height_modifier`](Self::height_modifier). Default: contributes no height.
    /// A layer that overrides this MUST also override [`stamps`](Self::stamps).
    fn stamp(&self, _grid: &mut HeightGrid) {}
    /// Whether [`stamp`](Self::stamp) actually writes the grid. The restamp path
    /// clones the whole base grid ONLY when some layer stamps — with today's
    /// all-analytic layers (craters/edits/over-zoom are oracle modifiers) that
    /// clone is skipped entirely, which is what makes live edits cheap on big
    /// maps. Keep in sync with [`stamp`](Self::stamp).
    fn stamps(&self) -> bool {
        false
    }
    /// The **serializable** form of this layer's stamp, when it has one — so the SAME
    /// stamp drives the wasm DEM Web Worker (which can't hold a `dyn TerrainLayer`) AND
    /// the native bake, deterministic from the seed. A stamp layer overrides this to
    /// return its spec; non-stamp (scatter) layers keep the `None` default and
    /// simply aren't applied in the off-thread bake. Keep in sync with [`Self::stamp`].
    fn stamp_spec(&self) -> Option<lunco_terrain_bake::StampSpec> {
        None
    }
    /// Scatter entities onto the built surface. Default: scatters nothing.
    fn scatter(&self, _cx: &mut LayerScatterCx) {}
    /// Downcast hook — `Some(self)` for layers whose concrete type a caller needs to
    /// read back (e.g. the consolidated [`EditsLayer`]). Default: opaque.
    fn as_any(&self) -> Option<&dyn core::any::Any> {
        None
    }
}

/// Give the terrain's material the values of layers that its shader draws itself.
pub(crate) fn publish_layer_looks(
    mut terrains: Query<
        (&TerrainLayerStack, &mut lunco_materials::ShaderLook),
        Or<(
            Changed<TerrainLayerStack>,
            Changed<lunco_materials::ShaderLook>,
        )>,
    >,
) {
    for (stack, mut look) in &mut terrains {
        let mut values: Vec<_> = stack.0.iter().flat_map(|e| e.layer.look_params()).collect();
        // A layer that was taken away must also leave the picture.
        if values.is_empty() && look.values().contains_key(FINE_CRATERS_PARAM) {
            values.push((
                FINE_CRATERS_PARAM,
                lunco_materials::ParamValue::Vec4([0.0; 4]),
            ));
        }
        values.retain(|(name, value)| look.values().get(*name) != Some(value));
        for (name, value) in values {
            look.set_value(name, value);
        }
    }
}

/// Warn when contacts are too coarse for what is drawn: a rover would cross a crater as if the ground were flat.
pub(crate) fn warn_of_unfelt_relief(
    terrains: Query<
        (
            &TerrainLayerStack,
            &crate::collider_ring::TerrainColliderRing,
        ),
        Or<(
            Changed<TerrainLayerStack>,
            Changed<crate::collider_ring::TerrainColliderRing>,
        )>,
    >,
) {
    for (stack, ring) in &terrains {
        // The physics band keeps two samples per wave.
        let step = 0.5 * ring.physics_band.min_wavelength;
        for [from, below] in stack
            .0
            .iter()
            .filter_map(|e| e.layer.missed_by_contacts(step))
        {
            warn!(
                "[terrain] craters of {from:.2} to {below:.2} m radius are drawn, but contacts sampled every {step:.3} m \
                 leave them out or flatten them: wheels cross them as if the ground were flat. Raise \
                 lunco:layer:colliderDepth by {} on the dem layer, or raise minFeature.",
                libm::log2(below / from).ceil().max(1.0)
            );
        }
    }
}

const FINE_CRATERS_PARAM: &str = "fine_craters";

/// Parses a `lunco:layer` child prim into a layer instance. Returns `None` if the prim
/// disables the layer (e.g. density 0). USD-free via [`LayerAttrSource`].
pub type TerrainLayerParser = fn(&dyn LayerAttrSource) -> Option<Arc<dyn TerrainLayer>>;

/// Decode parameters for a built-in terrain layer.
///
/// The decoder owns the built-in defaults and validity rules. Callers that need
/// a runtime layer should use [`TerrainLayerParserRegistry::parse`]; callers
/// that need authored values (for example an Inspector projection) use this API
/// instead of duplicating the layer parsers' defaults.
pub fn terrain_layer_params(
    layer_type: &str,
    attrs: &dyn LayerAttrSource,
) -> Option<TerrainLayerParams> {
    match layer_type {
        "craters" => {
            let (layer, seed) = craters::params(attrs);
            Some(TerrainLayerParams::Craters { layer, seed })
        }
        "overzoom" => {
            let (enabled, spec) = overzoom::params(attrs);
            Some(TerrainLayerParams::Overzoom { enabled, spec })
        }
        "rocks" => {
            let (layer, region_half_extent, seed) = rocks::params(attrs);
            Some(TerrainLayerParams::Rocks {
                layer,
                region_half_extent,
                seed,
            })
        }
        _ => None,
    }
}

/// Maps a `lunco:layer` type string → its parser. The USD bridge looks up each child
/// layer prim's type here. Defaults to the built-ins (`craters`, `rocks`);
/// register more with [`TerrainLayerAppExt::add_terrain_layer`].
#[derive(Resource, Clone)]
pub struct TerrainLayerParserRegistry {
    parsers: HashMap<String, TerrainLayerParser>,
}

impl Default for TerrainLayerParserRegistry {
    fn default() -> Self {
        let mut parsers = HashMap::new();
        parsers.insert(
            "craters".to_string(),
            craters::parse_crater_layer as TerrainLayerParser,
        );
        parsers.insert(
            "fine_craters".to_string(),
            fine_craters::parse_fine_craters_layer as TerrainLayerParser,
        );
        parsers.insert(
            "overzoom".to_string(),
            overzoom::parse_overzoom_layer as TerrainLayerParser,
        );
        parsers.insert(
            "rocks".to_string(),
            rocks::parse_rock_layer as TerrainLayerParser,
        );
        parsers.insert(
            "rock".to_string(),
            rocks::parse_rock_instance as TerrainLayerParser,
        );
        Self { parsers }
    }
}

impl TerrainLayerParserRegistry {
    /// Parse one child layer prim of the given `lunco:layer` type. `None` if the type
    /// is unknown or the layer is disabled.
    pub fn parse(
        &self,
        layer_type: &str,
        attrs: &dyn LayerAttrSource,
    ) -> Option<Arc<dyn TerrainLayer>> {
        self.parsers.get(layer_type).and_then(|p| p(attrs))
    }

    /// True if a parser is registered for this `lunco:layer` type.
    pub fn knows(&self, layer_type: &str) -> bool {
        self.parsers.contains_key(layer_type)
    }
}

/// App extension: register a parser for a new composable terrain layer type.
pub trait TerrainLayerAppExt {
    fn add_terrain_layer(&mut self, layer_type: &str, parser: TerrainLayerParser) -> &mut Self;
}

impl TerrainLayerAppExt for App {
    fn add_terrain_layer(&mut self, layer_type: &str, parser: TerrainLayerParser) -> &mut Self {
        self.init_resource::<TerrainLayerParserRegistry>();
        self.world_mut()
            .resource_mut::<TerrainLayerParserRegistry>()
            .parsers
            .insert(layer_type.to_string(), parser);
        self
    }
}

/// What this World's terrain scatter spawns. The World that simulates the
/// terrain spawns the scattered bodies; a presentation World that mirrors the
/// simulation spawns only their visuals, from the same deterministic placements.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainScatterProducts {
    /// Static bodies, and visuals when render assets exist.
    BodiesAndVisuals,
    /// Visuals only.
    Visuals,
}

/// Apply the stack's scatter + material layers onto each DEM terrain whose height
/// field is built but not yet applied. Bodies spawn as [`TerrainScatterProducts`]
/// selects; visual meshes only when render assets exist.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scatter_terrain_layers(
    mut commands: Commands,
    meshes: Option<ResMut<Assets<Mesh>>>,
    asset_server: Res<AssetServer>,
    mut rock_assets: ResMut<SharedRockAssets>,
    mut pending_rock_admission: ResMut<PendingTerrainRockAdmission>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    products: Res<TerrainScatterProducts>,
    q: Query<
        (
            Entity,
            &DemHeightField,
            &TerrainLayerStack,
            &lunco_physics::PhysicsOrderKey,
        ),
        Or<(
            (Without<TerrainLayersApplied>, Without<TerrainLayersPending>),
            With<TerrainScatterRefresh>,
        )>,
    >,
    scattered: Query<
        (Entity, &TerrainScatterOwner, Option<&ProceduralRock>),
        With<TerrainScatterEntity>,
    >,
) {
    if q.is_empty() {
        return;
    }
    let quality = match quality.validated_profile() {
        Ok(quality) => quality,
        Err(reason) => {
            warn!("[terrain-layer] invalid Graphics quality; retaining current scatter: {reason}");
            return;
        }
    };
    let mut meshes = meshes;
    for (entity, dem, stack, order_key) in &q {
        // A scatter refresh deliberately keeps the height products alive. Generated
        // Procedural rocks are recycled in-place; authored scene children remain
        // untouched because they do not carry the runtime scatter marker. Authored
        // layer instances carry the marker and retain their normal despawn lifecycle.
        pending_rock_admission.cancel_terrain(entity);
        let mut rock_pool = Vec::new();
        for (scatter_entity, owner, procedural) in &scattered {
            if owner.0 == entity {
                retire_scatter_entity(
                    &mut commands,
                    scatter_entity,
                    procedural.is_some(),
                    Some(&mut rock_pool),
                );
            }
        }
        // `try_insert`: a doc-backed scene reload (E1b) can despawn + re-instantiate
        // this terrain in the same frame, so the entity may be gone by the time
        // these deferred commands apply — skip silently rather than panic.
        commands.entity(entity).try_remove::<(
            TerrainLayersApplied,
            TerrainLayersPending,
            TerrainScatterContent,
        )>();
        commands
            .entity(entity)
            .try_remove::<TerrainScatterRefresh>();
        // Scatter layers spawn their entities after the terrain oracle is ready.
        let mut cx = LayerScatterCx {
            terrain: entity,
            bodies: *products == TerrainScatterProducts::BodiesAndVisuals,
            physics_identity: order_key.0.clone(),
            quality,
            oracle: &dem.0,
            commands: &mut commands,
            meshes: meshes.as_deref_mut(),
            asset_server: &asset_server,
            rock_assets: &mut rock_assets,
            #[cfg(not(target_arch = "wasm32"))]
            rock_pool: &mut rock_pool,
            pending_rock_admission: &mut pending_rock_admission,
        };
        for entry in &stack.0 {
            cx.physics_identity = format!("{}|{}", order_key.0, entry.id.as_str());
            entry.layer.scatter(&mut cx);
        }
        let fingerprint = stack.scatter_fingerprint();
        commands
            .entity(entity)
            .try_insert(TerrainScatterContent(fingerprint));
        if pending_rock_admission.has_terrain_work(entity) {
            commands.entity(entity).try_insert(TerrainLayersPending);
        } else {
            commands.entity(entity).try_insert(TerrainLayersApplied);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytic_surface_key_matches_composed_oracle() {
        let base = Arc::new(HeightGrid {
            res: 9,
            half_extent: 32.0,
            heights: vec![0.0; 81],
        });
        let base_key = lunco_terrain_bake::grid_content_key(&base);
        let mut stack = TerrainLayerStack::default();
        stack.push_layer(
            "craters",
            crater_layer(
                lunco_obstacle_field::spec::CraterLayer {
                    enabled: true,
                    density: 100.0,
                    size: lunco_obstacle_field::spec::SizeDist::new(2.0, 4.0, 8.0, 0.7),
                    depth_ratio: 0.3,
                    rim_height_ratio: 0.18,
                },
                42,
            ),
        );
        let mut contributions: Vec<_> = stack
            .0
            .iter()
            .filter_map(|entry| entry.layer.height_modifier(base.half_extent))
            .collect();
        contributions.push(crate::oracle::curvature_contribution(
            100_000.0,
            base.border_datum(),
        ));
        let oracle =
            crate::oracle::SurfaceOracle::new_with_base_key(base.clone(), contributions, base_key);

        assert_eq!(
            stack.analytic_surface_key(
                base_key,
                base.half_extent,
                base.border_datum(),
                Some(100_000.0),
            ),
            Some(oracle.surface_key())
        );
    }
}
