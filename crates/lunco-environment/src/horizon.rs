//! Heightfield-ray-marched terrain sun shadows — the long-range half of the
//! two-system shadow design.
//!
//! Native cascades render mesh and object shadows near the viewer. The shared
//! heightfield march supplies distant terrain self-shadow, with penumbra width
//! derived from the UsdLux light's `inputs:angle`. The render crate draws its
//! result into an R8 visibility image whenever the Sun has moved. Physical solar
//! queries use their independent f64 oracle.
//!
//! ## What lives here, and what does not
//!
//! **This module is render-free**: the heightfield, its bake, the R32Float
//! `Image`, and the decision which Sun the visibility image must show are all
//! `bevy_mesh` / `bevy_image` / `bevy_light` — no `bevy_pbr`, no wgpu.
//!
//! The half that draws the visibility image is `lunco-render-bevy::horizon_cache`.
//! The half that writes textures and uniforms INTO a concrete material —
//! `wire_terrain_materials` — lives in
//! **`lunco-render-bevy::horizon_shade`**. It is a per-frame *uniform feed*,
//! not appearance intent, so `PbrLook`/`ShaderLook` cannot express it; the
//! binder crate (the only one allowed to name a material) hosts it instead —
//! the same render-boundary split used by terrain map source reconciliation. See
//! `docs/architecture/render-decoupling.md`.
//!
//! ## Pipeline
//!
//! 1. **Bake** (per source mesh and resolution, async): rasterize the terrain
//!    `Mesh3d` into a heightmap over its local XZ bounds. The heightmap is
//!    geometry, not lighting — it changes only with its source. Terrains opt in
//!    via the [`HorizonShadowTerrain`] marker (USD:
//!    `custom bool lunco:terrain:horizonShadows`).
//! 2. **Material wiring** (idempotent, RENDER-SIDE): the heightfield
//!    (R32Float texture) and sun uniforms are written into an already-bound
//!    terrain `ShaderMaterial`. Its appearance comes from the standard USD
//!    `UsdShade` network or an explicit command-owned look; missing material
//!    intent remains unbound. The mesh gets planar UVs (done here, in
//!    [`install_horizon_map`]) so shaders can address the heightfield.
//!
//!    The terrain stays a **CSM caster**: within the sun's cascade range the
//!    shadow map renders the actual mesh, giving mesh-accurate self-shadow
//!    and contact shadows. The horizon takes over within the final tenth of forward cascade depth
//!    (`csm_far` carries the CSM far bound), so its heightfield-texel-quantized
//!    edges never show up close and near pixels skip the march entirely.
//! 2b. **Shadow cache** (sun-driven, on the GPU): the per-pixel march is
//!     expensive, so its result is drawn once per heightfield texel into an
//!     `R8Unorm` visibility texture ([`HorizonShadowCache`]) that every terrain
//!     fragment then reads with a single `textureSampleLevel` (guarded by the
//!     `shadow_cache_on` uniform). [`refresh_shadow_caches`] asks for a new
//!     drawing when the sun's terrain-local direction has rotated past
//!     [`HorizonShadowCacheConfig::sun_threshold_deg`]. The drawing runs before
//!     the cameras of the same frame, so shadows follow the Sun at every
//!     celestial rate and a slow Sun costs nothing.
//! 3. **Object shadows**: Bevy's native directional-light shadow pass handles
//!    all dynamic PBR objects. Streamed terrain tiles are CSM receivers, so the
//!    same Sun shadow map carries rover, rock, and equipment shadows onto the
//!    ground; the DEM horizon cache remains the terrain self-shadow owner.
//!
//! ## Limits
//!
//! - Heights are sampled at the entity's ground cell; a hovering object
//!   uses the ground-level result under it.
//! - The requested heightfield resolution is used on every target; wasm bakes
//!   the heightfield inline because it has no worker thread pool.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::SunRenderState;
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::image::ImageSampler;
use bevy::light::CascadeShadowConfig;
use bevy::math::Affine3A;
use bevy::mesh::{Indices, VertexAttributeValues};
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use lunco_core::{HorizonShadowTerrain, SunAngularDiameter};
// The POD texture descriptors `bevy_image` itself takes from `wgpu-types`.
// `bevy::render::render_resource` only RE-EXPORTS them, and importing THAT would
// drag wgpu + naga into this crate. `wgpu-types` is not `wgpu`.
use wgpu_types::{Extent3d, TextureDimension, TextureFormat, TextureUsages};

/// Tan of the sun's angular radius for a diameter given in degrees.
fn tan_sun_radius(diameter_deg: f32) -> f32 {
    // Angular projection is the explicit GPU boundary; f64 keeps the 180-degree
    // schema endpoint on the positive side of the tangent singularity.
    ((f64::from(diameter_deg).to_radians() * 0.5).tan()) as f32
}

/// Resolve the standard UsdLux angular-size fallback without turning an
/// explicitly malformed component into an omitted attribute. Zero is valid:
/// it represents a point-like distant source and the march's texel floor keeps
/// that hard-shadow case finite. Shared by rendering and by the physical ray
/// a directional light registers as an environment direction source.
pub fn authored_angular_diameter_deg(angle: Option<&SunAngularDiameter>) -> Option<f32> {
    match angle {
        None => Some(lunco_core::SOLAR_ANGULAR_DIAMETER_DEG),
        Some(SunAngularDiameter(diameter))
            if diameter.is_finite() && (0.0..=180.0).contains(diameter) =>
        {
            Some(*diameter)
        }
        Some(_) => None,
    }
}

/// The baked terrain heightfield. Cheap to clone (`Arc`). The GPU sees the same
/// data as an R32Float texture.
#[derive(Clone)]
pub struct HeightField {
    resolution: u32,
    /// Terrain-local XZ bounds the grid covers.
    min: Vec2,
    size: Vec2,
    /// `resolution²` world-space heights, row-major over (x, z).
    heights: Arc<Vec<f32>>,
}

impl HeightField {
    /// Build a heightfield directly from a sampled grid — the mesh-less path
    /// for STREAMED terrains, whose ground truth is an analytic height oracle
    /// rather than a single `Mesh3d` (the caller samples the oracle row-major
    /// over (x, z)). `min`/`size` are the terrain-local XZ bounds the grid
    /// covers, exactly like the mesh-bake path derives from vertex bounds.
    pub fn from_grid(resolution: u32, min: Vec2, size: Vec2, heights: Arc<Vec<f32>>) -> Self {
        debug_assert_eq!(heights.len(), (resolution * resolution) as usize);
        Self {
            resolution,
            min,
            size: size.max(Vec2::splat(f32::EPSILON)),
            heights,
        }
    }

    /// Side length of the heightfield grid (texels per edge).
    pub fn resolution(&self) -> u32 {
        self.resolution
    }

    /// Terrain-local XZ extent the grid covers (metres). Read by the render-side
    /// material wiring to pack the `hf_size` shader uniform.
    pub fn size(&self) -> Vec2 {
        self.size
    }

    /// Terrain-local XZ origin of the grid (metres).
    pub fn min(&self) -> Vec2 {
        self.min
    }
}

/// Site march contract of the terrain shaders and the cache pass: step count, receiver
/// lift in metres, step growth, and additive advance in heightfield texels.
pub fn horizon_march_parameters(steps: usize) -> Vec4 {
    Vec4::new(steps as f32, 0.35, 1.18, 0.5)
}

/// Fraction of a uniform circular disc lying above a straight horizontal edge.
///
/// `x` is the disc centre's height above the edge in units of the disc radius:
/// `1` places the edge at the lower limb (whole disc visible), `-1` at the upper
/// limb (none visible). Values outside that range clamp to the limbs. The
/// physical solar probe uses it; `solar_disc.wesl` states the same law for the
/// rendered terrain.
pub fn disc_fraction_above_edge(x: f64) -> f64 {
    let x = x.clamp(-1.0, 1.0);
    ((-x).acos() + x * (1.0 - x * x).max(0.0).sqrt()) / std::f64::consts::PI
}

/// Baked heightfield living on the terrain entity, with the GPU texture that
/// the shadow cache pass and the terrain material read.
///
/// The R32Float `image` is uploaded here (render-free — an `Image` asset is
/// `bevy_image`); it is *bound* into the terrain's `ShaderMaterial` by
/// `lunco-render-bevy::horizon_shade`, the only crate allowed to name a material.
#[derive(Component)]
pub struct HorizonMap {
    pub field: HeightField,
    /// The heightfield as an R32Float texture (shader binding). Public so the
    /// render-side wiring can bind it without owning the bake.
    pub image: Handle<Image>,
}

/// In-flight async bake for a terrain entity.
#[derive(Component)]
pub struct HorizonBakeTask {
    task: Task<BakeResult>,
    source: StaticHorizonSource,
}

/// The exact mesh and authored resolution of the native static producer.
#[derive(Clone, Copy, PartialEq, Eq)]
struct StaticHorizonSource {
    mesh: AssetId<Mesh>,
    resolution: u32,
}

/// A published static product owns only the heightfield image it installed.
#[derive(Component)]
struct StaticHorizonProduct {
    source: StaticHorizonSource,
    image: AssetId<Image>,
}

fn reconcile_static_horizon_source(
    mut commands: Commands,
    terrains: Query<
        (
            Entity,
            Option<&HorizonShadowTerrain>,
            Option<&Mesh3d>,
            Has<RenderLayers>,
            Option<&HorizonMap>,
            Option<&StaticHorizonProduct>,
            Option<&HorizonBakeTask>,
        ),
        Or<(With<StaticHorizonProduct>, With<HorizonBakeTask>)>,
    >,
) {
    for (entity, config, mesh, scoped, map, published, task) in &terrains {
        let current = config
            .zip(mesh)
            .filter(|(config, _)| !scoped && config.resolution >= 2)
            .map(|(config, mesh)| StaticHorizonSource {
                mesh: mesh.0.id(),
                resolution: config.resolution,
            });
        if let Some(product) = published {
            if Some(product.source) != current
                || map.is_none_or(|map| map.image.id() != product.image)
            {
                retire_horizon_map(&mut commands, entity, product.image);
                commands.entity(entity).try_remove::<StaticHorizonProduct>();
            }
        }
        if task.is_some_and(|task| Some(task.source) != current || map.is_some()) {
            commands.entity(entity).try_remove::<HorizonBakeTask>();
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────
// 1b. Horizon shadow cache — the ray-march drawn into an R8Unorm texture
// ─────────────────────────────────────────────────────────────────────────

/// Runtime-tunable knobs for the **horizon shadow cache** (see module docs §2b).
/// The cache replaces the per-pixel configured heightfield ray-march in the
/// terrain fragment shader with a single `textureSampleLevel` of an `R8Unorm`
/// visibility texture, drawn again only when the sun's terrain-local direction
/// moves past [`sun_threshold_deg`](Self::sun_threshold_deg). Tune live through
/// the Graphics settings.
#[derive(Resource, Clone, Copy, Reflect)]
#[reflect(Resource)]
pub struct HorizonShadowCacheConfig {
    /// Master switch. `false` → the fragment shader ray-marches per pixel.
    /// `true` → the cache image is drawn and sampled instead.
    pub enabled: bool,
    /// Draw the cache again when the sun's terrain-local direction has rotated
    /// more than this many degrees from the direction it shows. It is the size
    /// of the step a slow shadow makes; a Sun that turns further than this in
    /// one frame is drawn in every frame.
    pub sun_threshold_deg: f32,
    /// Maximum iterations of the horizon ray march.
    pub march_steps: usize,
    /// Cache supersamples per axis.
    pub samples_per_axis: usize,
}

impl Default for HorizonShadowCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sun_threshold_deg: 0.01,
            march_steps: 48,
            samples_per_axis: 2,
        }
    }
}

impl HorizonShadowCacheConfig {
    /// Whether the cache quality inputs are usable without normalization.
    pub fn quality_is_valid(&self) -> bool {
        self.sun_threshold_deg.is_finite()
            && self.sun_threshold_deg > 0.0
            && self.sun_threshold_deg < 180.0
            && self.march_steps > 0
            && self.samples_per_axis > 0
    }
    /// Whether this configured cache has a meaningful terrain visibility sample
    /// for the given terrain-local sun. A fully set disc needs no terrain map.
    pub fn requires_sample(&self, sun_local: Vec3, tan_radius: f32) -> bool {
        self.enabled
            && self.quality_is_valid()
            && sun_local.y.atan2(sun_local.xz().length()) + tan_radius.atan() > 0.0
    }
}

/// Marks an app whose renderer draws [`HorizonShadowCache`] images. Without it
/// no terrain gets a cache, and none waits for one.
#[derive(Resource, Default)]
pub struct HorizonShadowCacheRenderer;

/// The sun-visibility cache of a terrain entity: an `R8Unorm` texture (0..1
/// terrain transmission over the heightfield footprint) and the drawing it must
/// show. [`refresh_shadow_caches`] writes the request, the render crate draws it
/// before the cameras of the same frame and leaves the receipt. The terrain
/// shader reads the image with one `textureSampleLevel`.
#[derive(Component)]
pub struct HorizonShadowCache {
    /// The GPU visibility texture (binding 10). It keeps its identity while the
    /// heightfield lives, so no drawing rebinds a material.
    pub image: Handle<Image>,
    /// The heightfield it is drawn from.
    pub height_map: Handle<Image>,
    sample: ShadowCacheSample,
    revision: u64,
    drawn: Arc<AtomicU64>,
}

/// Everything a drawing depends on besides the heightfield.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowCacheSample {
    /// Terrain-local to-sun direction.
    pub sun_local: Vec3,
    /// Tangent of the Sun's angular radius.
    pub tan_radius: f32,
    pub march_steps: usize,
    pub samples_per_axis: usize,
}

/// One requested drawing, as the renderer takes it out of the main world.
#[derive(Clone)]
pub struct ShadowCacheDrawing {
    pub image: AssetId<Image>,
    pub height_map: AssetId<Image>,
    pub sample: ShadowCacheSample,
    pub revision: u64,
    drawn: Arc<AtomicU64>,
}

impl ShadowCacheDrawing {
    /// The renderer has submitted this drawing.
    pub fn mark_drawn(&self) {
        self.drawn.store(self.revision, Ordering::Release);
    }
}

impl HorizonShadowCache {
    /// A cache that asks for its first drawing.
    pub fn new(image: Handle<Image>, height_map: Handle<Image>, sample: ShadowCacheSample) -> Self {
        Self {
            image,
            height_map,
            sample,
            revision: 1,
            drawn: Arc::default(),
        }
    }

    /// The drawing the image must show.
    pub fn drawing(&self) -> ShadowCacheDrawing {
        ShadowCacheDrawing {
            image: self.image.id(),
            height_map: self.height_map.id(),
            sample: self.sample,
            revision: self.revision,
            drawn: self.drawn.clone(),
        }
    }

    /// The number of the drawing that was asked for last.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The number of the last drawing the renderer submitted; zero before the
    /// first one. The render world runs after the main world, so it trails
    /// [`revision`](Self::revision) by a frame while the Sun moves.
    pub fn drawn_revision(&self) -> u64 {
        self.drawn.load(Ordering::Acquire)
    }

    /// Whether the image holds a drawing at all. Before that the terrain
    /// shader marches live.
    pub fn is_drawn(&self) -> bool {
        self.drawn_revision() > 0
    }

    /// Whether the cache was asked for with the requested shadow quality.
    pub fn matches_quality(&self, config: &HorizonShadowCacheConfig, tan_radius: f32) -> bool {
        self.sample
            == ShadowCacheSample {
                sun_local: self.sample.sun_local,
                tan_radius,
                march_steps: config.march_steps,
                samples_per_axis: config.samples_per_axis,
            }
    }

    /// Terrain-local direction to the Sun that the cache shows.
    pub fn sampled_sun_local(&self) -> Vec3 {
        self.sample.sun_local
    }

    /// Whether the current Sun lies within the configured angular tolerance.
    pub fn is_valid_for_sun(&self, sun_local: Vec3, threshold_deg: f32) -> bool {
        if !threshold_deg.is_finite() || threshold_deg <= 0.0 || threshold_deg >= 180.0 {
            return false;
        }
        let sun_local = sun_local.normalize_or_zero();
        // Chord length retains small angular differences without cos(theta)
        // rounding to one at the rendering precision boundary.
        let chord = 2.0 * (threshold_deg.to_radians() * 0.5).sin();
        self.sample.sun_local.distance_squared(sun_local) <= chord * chord
    }
}

/// Change-gated world-to-terrain sun projection shared by cache and material
/// consumers. BigSpace's finalized `GlobalTransform` and the render sun
/// revision are the only inputs that can invalidate a terrain-local direction;
/// stationary terrain and sun therefore do no per-frame reprojection.
#[derive(Default)]
pub struct TerrainSunProjectionCache {
    entries: HashMap<Entity, TerrainSunProjection>,
}

struct TerrainSunProjection {
    inverse: Affine3A,
    sun_world: Vec3,
    sun_local: Vec3,
    sun_revision: u64,
}

impl TerrainSunProjectionCache {
    /// Remove projection state for a terrain that left the world.
    pub fn remove(&mut self, entity: Entity) {
        self.entries.remove(&entity);
    }

    /// Project the render sun through a finalized terrain transform, reusing
    /// the previous result until one of the projection inputs changes.
    pub fn project_sun_local(
        &mut self,
        entity: Entity,
        terrain_gt: &Ref<GlobalTransform>,
        sun_world: Vec3,
        sun_revision: u64,
    ) -> Vec3 {
        let transform_changed = terrain_gt.is_changed();
        match self.entries.entry(entity) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let projection = entry.get_mut();
                if transform_changed {
                    projection.inverse = terrain_gt.affine().inverse();
                }
                if transform_changed
                    || projection.sun_revision != sun_revision
                    || projection.sun_world != sun_world
                {
                    projection.sun_world = sun_world;
                    projection.sun_local = projection
                        .inverse
                        .transform_vector3(sun_world)
                        .normalize_or_zero();
                    projection.sun_revision = sun_revision;
                }
                projection.sun_local
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let inverse = terrain_gt.affine().inverse();
                let sun_local = inverse.transform_vector3(sun_world).normalize_or_zero();
                entry
                    .insert(TerrainSunProjection {
                        inverse,
                        sun_world,
                        sun_local,
                        sun_revision,
                    })
                    .sun_local
            }
        }
    }
}

struct BakeResult {
    field: HeightField,
    millis: u128,
}

// ─────────────────────────────────────────────────────────────────────────
// 1. Bake — DEM mesh → heightfield
// ─────────────────────────────────────────────────────────────────────────

/// Kicks off an async heightfield bake for every opted-in terrain whose
/// mesh has loaded. Steady-state cost: the query is empty once every
/// terrain carries a `HorizonMap`.
pub fn start_horizon_bakes(
    mut commands: Commands,
    #[cfg(not(target_arch = "wasm32"))] meshes: Res<Assets<Mesh>>,
    #[cfg(target_arch = "wasm32")] mut meshes: ResMut<Assets<Mesh>>,
    #[cfg(target_arch = "wasm32")] mut images: ResMut<Assets<Image>>,
    q: Query<
        (
            Entity,
            &HorizonShadowTerrain,
            &Mesh3d,
            Has<lunco_render::SharedMeshAsset>,
        ),
        // `Without<RenderLayers>` mirrors `pick_sun`: terrain spawned under the
        // RTT preview `scene_root` carries a RenderLayers and must NOT bake into
        // the main scene (ARC-1 — cross-scene contamination + wasted bake).
        (
            Without<HorizonMap>,
            Without<HorizonBakeTask>,
            Without<RenderLayers>,
        ),
    >,
) {
    for (entity, cfg, mesh3d, shared) in &q {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = shared;
        if cfg.resolution < 2 {
            warn!(
                "[horizon] terrain {entity:?} has invalid resolution {}; removing horizon-shadow opt-in",
                cfg.resolution
            );
            commands.entity(entity).remove::<HorizonShadowTerrain>();
            continue;
        }
        let Some(mesh) = meshes.get(&mesh3d.0) else {
            continue;
        }; // not loaded yet
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            warn!("[horizon] terrain {entity:?} mesh has no Float32x3 positions; skipping");
            commands.entity(entity).remove::<HorizonShadowTerrain>();
            continue;
        };
        let positions = positions.clone();
        let indices: Vec<u32> = match mesh.indices() {
            Some(Indices::U32(v)) => v.clone(),
            Some(Indices::U16(v)) => v.iter().map(|&i| i as u32).collect(),
            None => (0..positions.len() as u32).collect(),
        };

        #[cfg(not(target_arch = "wasm32"))]
        {
            let resolution = cfg.resolution;
            info!(
                "[horizon] baking {resolution}² heightfield for {entity:?} ({} verts) \
                 in background…",
                positions.len()
            );
            let task = AsyncComputeTaskPool::get()
                .spawn(async move { bake_heightfield(&positions, &indices, resolution) });
            commands.entity(entity).try_insert(HorizonBakeTask {
                task,
                source: StaticHorizonSource {
                    mesh: mesh3d.0.id(),
                    resolution,
                },
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            // No worker threads on wasm (AsyncComputeTaskPool runs on the main
            // thread), so bake INLINE at the explicitly authored resolution.
            // This is a one-time load cost, never a per-frame stall.
            let resolution = cfg.resolution;
            info!(
                "[horizon] baking {resolution}² heightfield inline for {entity:?} \
                 ({} verts) on wasm…",
                positions.len()
            );
            let result = bake_heightfield(&positions, &indices, resolution);
            install_horizon_map(
                &mut commands,
                &mut meshes,
                &mut images,
                entity,
                mesh3d,
                shared,
                result.field,
                result.millis,
            );
        }
    }
}

/// Pure CPU bake: rasterize the DEM triangles into a max-height grid.
// `Instant` is `bevy::platform::time::Instant` — portable (std on native,
// web-time on wasm). clippy's `disallowed_methods` ban targets the wasm-panicking
// `std::time::Instant`, but on the *native* target bevy's re-export resolves to
// the same `DefId`, so it fires on correct code. Documented false positive; see
// clippy.toml's Time section.
#[allow(clippy::disallowed_methods)]
fn bake_heightfield(positions: &[[f32; 3]], indices: &[u32], resolution: u32) -> BakeResult {
    let start = Instant::now();
    let r = resolution as usize;

    let (mut min, mut max) = (Vec2::MAX, Vec2::MIN);
    for p in positions {
        min = min.min(Vec2::new(p[0], p[2]));
        max = max.max(Vec2::new(p[0], p[2]));
    }
    let size = (max - min).max(Vec2::splat(f32::EPSILON));
    let to_grid = (resolution - 1) as f32 / size;

    let mut heights = vec![f32::NEG_INFINITY; r * r];
    for tri in indices.chunks_exact(3) {
        let p: [Vec3; 3] = [
            Vec3::from(positions[tri[0] as usize]),
            Vec3::from(positions[tri[1] as usize]),
            Vec3::from(positions[tri[2] as usize]),
        ];
        let g: [Vec2; 3] = [0, 1, 2].map(|i| (Vec2::new(p[i].x, p[i].z) - min) * to_grid);
        let (lo_x, hi_x) = (
            g.iter()
                .map(|v| v.x)
                .fold(f32::MAX, f32::min)
                .floor()
                .max(0.0) as usize,
            (g.iter().map(|v| v.x).fold(f32::MIN, f32::max).ceil() as usize).min(r - 1),
        );
        let (lo_y, hi_y) = (
            g.iter()
                .map(|v| v.y)
                .fold(f32::MAX, f32::min)
                .floor()
                .max(0.0) as usize,
            (g.iter().map(|v| v.y).fold(f32::MIN, f32::max).ceil() as usize).min(r - 1),
        );
        let d = (g[1] - g[0]).perp_dot(g[2] - g[0]);
        if d.abs() < 1e-12 {
            continue;
        }
        for iy in lo_y..=hi_y {
            for ix in lo_x..=hi_x {
                let q = Vec2::new(ix as f32, iy as f32);
                let w0 = (g[1] - q).perp_dot(g[2] - q) / d;
                let w1 = (g[2] - q).perp_dot(g[0] - q) / d;
                let w2 = 1.0 - w0 - w1;
                if w0 >= -1e-4 && w1 >= -1e-4 && w2 >= -1e-4 {
                    let h = w0 * p[0].y + w1 * p[1].y + w2 * p[2].y;
                    let cell = &mut heights[iy * r + ix];
                    *cell = cell.max(h);
                }
            }
        }
    }
    // Cells no triangle covered: lowest terrain, so they never fabricate
    // obstructions.
    let floor = heights
        .iter()
        .copied()
        .filter(|h| h.is_finite())
        .fold(f32::MAX, f32::min);
    for h in &mut heights {
        if !h.is_finite() {
            *h = floor;
        }
    }

    BakeResult {
        field: HeightField {
            resolution,
            min,
            size,
            heights: Arc::new(heights),
        },
        millis: start.elapsed().as_millis(),
    }
}

/// Collects finished bakes: installs the `HorizonMap` (CPU field + R32Float
/// GPU texture) and gives the mesh planar UVs (how shaders address the
/// heightfield). A static terrain remains in the native directional-shadow
/// caster/receiver set: CSM owns the mesh-accurate near field and shadows cast
/// by dynamic objects, while the heightfield path takes over beyond the CSM
/// range. Material wiring happens render-side
/// (`lunco-render-bevy::horizon_shade::wire_terrain_materials`).
pub fn finish_horizon_bakes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut q: Query<
        (
            Entity,
            &mut HorizonBakeTask,
            &Mesh3d,
            &HorizonShadowTerrain,
            Has<lunco_render::SharedMeshAsset>,
        ),
        Without<RenderLayers>,
    >,
) {
    use bevy::tasks::futures_lite::future;
    for (entity, mut task, mesh3d, config, shared) in &mut q {
        if task.source
            != (StaticHorizonSource {
                mesh: mesh3d.0.id(),
                resolution: config.resolution,
            })
        {
            commands.entity(entity).try_remove::<HorizonBakeTask>();
            continue;
        }
        let Some(result) = future::block_on(future::poll_once(&mut task.task)) else {
            continue;
        };
        install_horizon_map(
            &mut commands,
            &mut meshes,
            &mut images,
            entity,
            mesh3d,
            shared,
            result.field,
            result.millis,
        );
    }
}

/// Installs a finished bake on the terrain entity: gives the mesh planar UVs
/// (`(local.xz - field.min) / field.size`, the exact inverse of the shader's
/// `uv * size` heightfield addressing — so `#ifdef VERTEX_UVS_A` lights up and
/// the march samples the right texels), uploads the R32Float heightfield
/// texture, and inserts the `HorizonMap`. Shared by the native async finish
/// and the wasm inline bake so the two paths can never drift.
fn install_horizon_map(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    entity: Entity,
    mesh3d: &Mesh3d,
    shared: bool,
    field: HeightField,
    millis: u128,
) {
    let private;
    let target = if shared {
        let Some(mesh) = meshes.get(&mesh3d.0).cloned() else {
            warn!(
                "[horizon] shared mesh for {entity:?} disappeared before UV installation; retiring its bake"
            );
            commands
                .entity(entity)
                .try_remove::<HorizonBakeTask>()
                .try_remove::<HorizonShadowTerrain>();
            return;
        };
        private = meshes.add(mesh);
        commands
            .entity(entity)
            .try_insert(Mesh3d(private.clone()))
            .try_remove::<lunco_render::SharedMeshAsset>();
        &private
    } else {
        &mesh3d.0
    };
    if let Some(mut mesh) = meshes.get_mut(target) {
        if let Some(VertexAttributeValues::Float32x3(pos)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        {
            let uvs: Vec<[f32; 2]> = pos
                .iter()
                .map(|p| {
                    let uv = (Vec2::new(p[0], p[2]) - field.min) / field.size;
                    [uv.x, uv.y]
                })
                .collect();
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        }
    }
    // This static mesh uses native CSM for the near field and dynamic-object
    // shadows. Remove a stale engine marker if this entity is reused after an
    // older horizon binding; the shader's csm_far handoff prevents the horizon
    // visibility term from double-darkening the same terrain pixels.
    commands
        .entity(entity)
        .try_remove::<bevy::light::NotShadowReceiver>()
        .try_remove::<HorizonBakeTask>();
    let source = StaticHorizonSource {
        mesh: target.id(),
        resolution: field.resolution,
    };
    let image = install_horizon_map_from_field(commands, images, entity, field, millis);
    commands
        .entity(entity)
        .try_insert(StaticHorizonProduct { source, image });
}

/// Retire a published heightfield only if the retiring producer still owns
/// the current image at the command commit boundary. Its shadow cache belongs to
/// that same image.
pub fn retire_horizon_map(commands: &mut Commands, entity: Entity, image: AssetId<Image>) {
    commands.queue(move |world: &mut World| {
        if world
            .get::<HorizonMap>(entity)
            .is_some_and(|map| map.image.id() == image)
        {
            world
                .entity_mut(entity)
                .remove::<(HorizonMap, HorizonShadowCache)>();
        }
    });
}

/// Mesh-less install: uploads the R32Float heightfield texture and inserts the
/// `HorizonMap`, WITHOUT touching any mesh UVs. Public for the streamed-terrain
/// path (LOD tiles already carry DEM-global planar UVs matching the field's
/// `min`/`size` addressing) — the shadow cache then runs
/// off this map exactly as they do for a static-mesh terrain.
pub fn install_horizon_map_from_field(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    entity: Entity,
    field: HeightField,
    millis: u128,
) -> AssetId<Image> {
    let bytes: Vec<u8> = field.heights.iter().flat_map(|h| h.to_le_bytes()).collect();
    let image = images.add(Image::new(
        Extent3d {
            width: field.resolution,
            height: field.resolution,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bytes,
        TextureFormat::R32Float,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    ));

    debug!(
        "[horizon] heightfield installed for {entity:?}: {}² in {} ms — far-field \
         ray-march shadows active (near field stays on CSM)",
        field.resolution, millis
    );
    let id = image.id();
    commands
        .entity(entity)
        .try_remove::<HorizonShadowCache>()
        .try_insert(HorizonMap { field, image });
    id
}

// ─────────────────────────────────────────────────────────────────────────
// 2b. Shadow cache — which Sun the renderer must draw
// ─────────────────────────────────────────────────────────────────────────

/// The `R8Unorm` texture the renderer draws into. Linear filtering, so the
/// terrain shader interpolates between heightfield nodes.
fn make_shadow_cache_image(res: u32) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: res,
            height: res,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage =
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
    image.sampler = ImageSampler::linear();
    image
}

/// Ask for a new drawing of every horizon terrain whose Sun has turned past the
/// configured threshold, or whose shadow quality has changed.
///
/// Below-horizon Sun needs no drawing: the shader evaluates its current local
/// direction before reading the cache and returns zero visibility. The cache
/// stays bound overnight.
#[allow(clippy::type_complexity)]
pub fn refresh_shadow_caches(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    cfg: Res<HorizonShadowCacheConfig>,
    sun: SunQuery,
    render_sun: Option<Res<SunRenderState>>,
    terrains: Query<
        (
            Entity,
            Ref<GlobalTransform>,
            &HorizonMap,
            Option<&mut HorizonShadowCache>,
        ),
        Without<RenderLayers>,
    >,
    mut sun_projection_cache: Local<TerrainSunProjectionCache>,
    mut removed_maps: RemovedComponents<HorizonMap>,
) {
    for entity in removed_maps.read() {
        sun_projection_cache.remove(entity);
    }
    if !cfg.enabled {
        return;
    }
    if !cfg.quality_is_valid() {
        warn!(
            "[horizon] invalid cache quality settings: threshold_deg={}, march_steps={}, samples_per_axis={}; the shadow cache is not drawn",
            cfg.sun_threshold_deg, cfg.march_steps, cfg.samples_per_axis
        );
        return;
    }
    let Some((_, tan_radius, _csm_far)) = pick_sun(&sun) else {
        return;
    };
    let Some((to_sun_world, sun_revision)) = render_sun
        .as_deref()
        .and_then(|state| Some((state.direction_to_sun_world?, state.revision)))
    else {
        return;
    };

    for (entity, terrain_gt, map, cache) in terrains {
        if map.field.resolution() < 2 {
            warn!(
                "[horizon] terrain {entity:?} has an invalid heightfield resolution; it gets no shadow cache"
            );
            continue;
        }
        let sun_local =
            sun_projection_cache.project_sun_local(entity, &terrain_gt, to_sun_world, sun_revision);
        // The shader resolves a fully set solar disc without a terrain sample.
        if !cfg.requires_sample(sun_local, tan_radius) {
            continue;
        }
        let sample = ShadowCacheSample {
            sun_local,
            tan_radius,
            march_steps: cfg.march_steps,
            samples_per_axis: cfg.samples_per_axis,
        };
        let Some(mut cache) = cache else {
            let image = images.add(make_shadow_cache_image(map.field.resolution()));
            commands.entity(entity).try_insert(HorizonShadowCache::new(
                image,
                map.image.clone(),
                sample,
            ));
            continue;
        };
        if cache.matches_quality(&cfg, tan_radius)
            && cache.is_valid_for_sun(sun_local, cfg.sun_threshold_deg)
        {
            continue;
        }
        cache.sample = sample;
        cache.revision += 1;
    }
}

// ─────────────────────────────────────────────────────────────────────────
// 2. The canonical sun — shared by the bakes (here) and the render-side
//    material wiring (`lunco-render-bevy::horizon_shade`)
// ─────────────────────────────────────────────────────────────────────────

/// The sun query every horizon system agrees on. Named so the render-side
/// wiring declares the exact same one and reuses [`pick_sun`] instead of
/// re-implementing the pick — two implementations disagreeing on which light is
/// "the sun" is precisely what shows up as flickering half-shaded objects.
///
/// The filters are STRUCTURAL, not a guess about brightness:
///
/// * `Without<Earthshine>` — a body's reflected fill is authored as a
///   `DistantLight` CHILD of the body prim it comes from
///   (`lunco://lighting/earthshine.usda` under the Earth prim), and
///   `lunco-usd-sim` stamps [`crate::Earthshine`] from exactly that namespace
///   nesting. The scene's key light is the top-level `DistantLight`. That is a
///   fact about where each prim sits in the stage, so the query states it.
/// * `Without<RenderLayers>` — preview-viewport suns are scoped to their own
///   layer and are not the scene's sun.
///
/// All components are render-FREE: `DirectionalLight` / `CascadeShadowConfig`
/// are `bevy_light`, `RenderLayers` is `bevy_camera`.
pub type SunQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static DirectionalLight,
        Option<&'static SunAngularDiameter>,
        Option<&'static CascadeShadowConfig>,
    ),
    (Without<RenderLayers>, Without<crate::Earthshine>),
>;

/// Resolve the unique scene Sun used by the horizon cache, sky and material lighting.
/// Return its entity, tangent of its angular radius, and farthest native shadow depth
/// in metres. A zero depth gives the horizon renderer the entire view.
pub fn pick_sun(sun: &SunQuery) -> Option<(Entity, f32, f32)> {
    let mut it = sun.iter();
    let first = it.next()?;
    if it.next().is_some() {
        warn_once!(
            "[environment] {} scene suns: more than one authored `DistantLight` is lit and \
             unscoped, so which one lights the scene is ambiguous. Author ONE sun \
             (see `lunco://lighting/sun.usda`); the others should be scoped to a \
             `RenderLayers` preview or removed.",
            sun.iter().count()
        );
        return None;
    }
    let (entity, light, ang, csm) = first;
    let csm_far = if light.shadow_maps_enabled {
        csm.and_then(|c| c.bounds.last().copied()).unwrap_or(0.0)
    } else {
        0.0
    };
    let Some(diameter_deg) = authored_angular_diameter_deg(ang) else {
        warn_once!(
            "[environment] authored `SunAngularDiameter` is invalid; refusing the sun until it is finite and in [0, 180] degrees"
        );
        return None;
    };
    Some((entity, tan_sun_radius(diameter_deg), csm_far))
}

// ─────────────────────────────────────────────────────────────────────────
// Plugin
// ─────────────────────────────────────────────────────────────────────────

/// Registers the heightfield-shadow **bake** pipeline (render-free). Added by
/// [`EnvironmentPlugin`](crate::EnvironmentPlugin) — binaries need no extra
/// wiring; terrains opt in via the [`HorizonShadowTerrain`] marker (stamped by
/// the USD loader).
///
/// The material half (`wire_terrain_materials`) is added by
/// `lunco_render_bevy::LuncoRenderPlugin`. Cache completion remains in Update;
/// material and terrain-local frame projection consume the completed cache and
/// finalized BigSpace render transforms in PostUpdate. Headless simply never
/// adds the material system: heightfields and caches are still baked (they are
/// simulation-visible data — a shadow query, a solar-power model), they just
/// never reach a GPU material.
pub struct HorizonShadowPlugin;

/// The `PostUpdate` step that decides which Sun each shadow cache shows. The
/// material feeds run after it, so image and uniforms describe one Sun.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct HorizonShadowCacheSet;

impl Plugin for HorizonShadowPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<HorizonShadowTerrain>();
        app.register_type::<HorizonShadowCacheConfig>();
        app.init_resource::<HorizonShadowCacheConfig>();
        // Every system here needs the asset stores (`Assets<Mesh>`/`Assets<Image>`).
        // Gate the chain on those existing so an app with no AssetPlugin (cosim
        // integration tests) cleanly skips it instead of panicking on a missing
        // `ResMut<Assets<…>>`. The real app always has them, so this is a no-op there.
        app.add_systems(
            Update,
            (
                reconcile_static_horizon_source,
                start_horizon_bakes,
                finish_horizon_bakes,
            )
                .chain()
                .run_if(resource_exists::<Assets<Image>>.and_then(resource_exists::<Assets<Mesh>>)),
        );
        // The cache's sun direction is terrain-local, so its decision must use
        // the same finalized floating-origin transform that the renderer sees.
        // BigSpace updates GlobalTransform in PostUpdate.
        app.add_systems(
            PostUpdate,
            refresh_shadow_caches
                .in_set(HorizonShadowCacheSet)
                .after(big_space::prelude::BigSpaceSystems::PropagateLowPrecision)
                .after(crate::finalize_sun_render_state)
                .run_if(
                    resource_exists::<Assets<Image>>
                        .and_then(resource_exists::<HorizonShadowCacheRenderer>),
                ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource)]
    struct HorizonInstallTarget(Entity);

    fn install_horizon_fixture(
        mut commands: Commands,
        mut meshes: ResMut<Assets<Mesh>>,
        mut images: ResMut<Assets<Image>>,
        target: Res<HorizonInstallTarget>,
        mesh_query: Query<(&Mesh3d, Has<lunco_render::SharedMeshAsset>)>,
    ) {
        let entity = target.0;
        let (mesh, shared) = mesh_query
            .get(entity)
            .expect("the horizon fixture must keep its mesh");
        install_horizon_map(
            &mut commands,
            &mut meshes,
            &mut images,
            entity,
            mesh,
            shared,
            make_field(2, Vec2::ZERO, Vec2::ONE, vec![0.0; 4]),
            0,
        );
        commands.remove_resource::<HorizonInstallTarget>();
    }

    fn make_field(res: u32, min: Vec2, size: Vec2, heights: Vec<f32>) -> HeightField {
        assert_eq!(heights.len(), (res * res) as usize);
        HeightField {
            resolution: res,
            min,
            size,
            heights: Arc::new(heights),
        }
    }

    #[test]
    fn static_horizon_retires_map_when_resolution_or_mesh_changes() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .add_systems(Update, reconcile_static_horizon_source);
        let mesh = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .reserve_handle();
        let replacement = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .reserve_handle();
        let source = StaticHorizonSource {
            mesh: mesh.id(),
            resolution: 2,
        };
        let image = Handle::<Image>::default();
        let entity = app
            .world_mut()
            .spawn((
                Mesh3d(mesh),
                HorizonShadowTerrain { resolution: 2 },
                StaticHorizonProduct {
                    source,
                    image: image.id(),
                },
                HorizonMap {
                    field: make_field(2, Vec2::ZERO, Vec2::ONE, vec![0.0; 4]),
                    image: image.clone(),
                },
            ))
            .id();
        app.update();
        assert!(app.world().get::<HorizonMap>(entity).is_some());
        app.world_mut()
            .get_mut::<HorizonShadowTerrain>(entity)
            .unwrap()
            .resolution = 4;
        app.update();
        assert!(app.world().get::<HorizonMap>(entity).is_none());
        app.world_mut().entity_mut(entity).insert((
            HorizonMap {
                field: make_field(4, Vec2::ZERO, Vec2::ONE, vec![0.0; 16]),
                image: image.clone(),
            },
            StaticHorizonProduct {
                source: StaticHorizonSource {
                    resolution: 4,
                    ..source
                },
                image: image.id(),
            },
        ));
        app.world_mut()
            .entity_mut(entity)
            .insert(Mesh3d(replacement));
        app.update();
        assert!(app.world().get::<HorizonMap>(entity).is_none());
    }

    #[test]
    fn static_horizon_retirement_preserves_a_replacement_producers_image() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .add_systems(Update, reconcile_static_horizon_source);
        let mesh = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .reserve_handle();
        let replacement = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .reserve_handle();
        let retired = Handle::<Image>::default();
        let entity = app
            .world_mut()
            .spawn((
                StaticHorizonProduct {
                    source: StaticHorizonSource {
                        mesh: mesh.id(),
                        resolution: 2,
                    },
                    image: retired.id(),
                },
                HorizonMap {
                    field: make_field(2, Vec2::ZERO, Vec2::ONE, vec![0.0; 4]),
                    image: replacement.clone(),
                },
            ))
            .id();
        app.update();
        assert!(app.world().get::<StaticHorizonProduct>(entity).is_none());
        assert_eq!(
            app.world().get::<HorizonMap>(entity).unwrap().image,
            replacement
        );
    }

    #[test]
    fn sun_angle_uses_schema_default_only_when_omitted() {
        assert_eq!(
            authored_angular_diameter_deg(None),
            Some(lunco_core::SOLAR_ANGULAR_DIAMETER_DEG)
        );
        assert_eq!(
            authored_angular_diameter_deg(Some(&SunAngularDiameter(0.0))),
            Some(0.0)
        );
        assert_eq!(
            authored_angular_diameter_deg(Some(&SunAngularDiameter(0.53))),
            Some(0.53)
        );
        assert_eq!(
            authored_angular_diameter_deg(Some(&SunAngularDiameter(-1.0))),
            None
        );
        assert_eq!(
            authored_angular_diameter_deg(Some(&SunAngularDiameter(f32::NAN))),
            None
        );
        assert_eq!(
            authored_angular_diameter_deg(Some(&SunAngularDiameter(181.0))),
            None
        );
    }

    #[test]
    fn horizon_install_preserves_shared_meshes_and_native_shadow_reception() {
        for shared in [false, true] {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins)
                .add_plugins(bevy::asset::AssetPlugin::default())
                .init_asset::<Image>()
                .init_asset::<Mesh>();

            let mesh = Mesh::new(
                bevy::mesh::PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_POSITION,
                vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[9.0, 9.0]; 3])
            .with_inserted_indices(Indices::U32(vec![0, 1, 2]));
            let mesh_handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
            let entity = app
                .world_mut()
                .spawn((Mesh3d(mesh_handle.clone()), bevy::light::NotShadowReceiver))
                .id();
            if shared {
                app.world_mut()
                    .entity_mut(entity)
                    .insert(lunco_render::SharedMeshAsset);
            }
            app.insert_resource(HorizonInstallTarget(entity));
            app.add_systems(Update, install_horizon_fixture);

            app.update();

            assert!(app.world().entity(entity).contains::<HorizonMap>());
            assert!(
                !app.world()
                    .entity(entity)
                    .contains::<bevy::light::NotShadowReceiver>(),
                "static horizon terrain must receive native CSM and dynamic-object shadows"
            );
            let installed = &app.world().entity(entity).get::<Mesh3d>().unwrap().0;
            let meshes = app.world().resource::<Assets<Mesh>>();
            assert_eq!(
                meshes
                    .get(installed)
                    .unwrap()
                    .attribute(Mesh::ATTRIBUTE_UV_0),
                Some(&VertexAttributeValues::Float32x2(vec![
                    [0.0, 0.0],
                    [1.0, 0.0],
                    [0.0, 1.0]
                ]))
            );
            if shared {
                assert_ne!(installed.id(), mesh_handle.id());
                assert!(
                    !app.world()
                        .entity(entity)
                        .contains::<lunco_render::SharedMeshAsset>()
                );
                assert_eq!(
                    meshes
                        .get(&mesh_handle)
                        .unwrap()
                        .attribute(Mesh::ATTRIBUTE_UV_0),
                    Some(&VertexAttributeValues::Float32x2(vec![[9.0, 9.0]; 3]))
                );
            } else {
                assert_eq!(installed.id(), mesh_handle.id());
            }
        }
    }

    #[test]
    fn shadow_cache_reports_angular_freshness_for_scheduling() {
        let cache = HorizonShadowCache::new(
            Handle::default(),
            Handle::default(),
            ShadowCacheSample {
                sun_local: Vec3::Y,
                tan_radius: 0.0046,
                march_steps: 48,
                samples_per_axis: 2,
            },
        );
        assert!(!cache.is_drawn());
        cache.drawing().mark_drawn();
        assert!(cache.is_drawn());

        assert!(cache.is_valid_for_sun(Vec3::Y, 0.05));
        assert!(cache.is_valid_for_sun(
            Quat::from_rotation_z(0.0005_f32.to_radians()) * Vec3::Y,
            0.05
        ));
        assert!(!cache.is_valid_for_sun(Vec3::NEG_Y, 0.05));
        assert!(!cache.is_valid_for_sun(
            Quat::from_rotation_z(0.0002_f32.to_radians()) * Vec3::Y,
            0.0001
        ));
        assert_eq!(tan_sun_radius(0.0), 0.0);
        assert!(tan_sun_radius(180.0).is_finite() && tan_sun_radius(180.0) > 0.0);
    }

    #[test]
    fn invalid_cache_quality_is_rejected_without_normalization() {
        let mut cfg = HorizonShadowCacheConfig::default();
        assert!(cfg.quality_is_valid());

        cfg.march_steps = 0;
        assert!(!cfg.quality_is_valid());
        cfg.march_steps = 48;
        cfg.sun_threshold_deg = f32::NAN;
        assert!(!cfg.quality_is_valid());
    }
}
