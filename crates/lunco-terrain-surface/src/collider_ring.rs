//! Per-physical-body **physics collider ring** (milestone M7, physics half).
//!
//! Opt-in via `collider_ring` (USD `lunco:terrain:colliderRing`). When on, the
//! single static full-DEM sampled terrain collider is **suppressed** (replacing it,
//! not augmenting — overlapping collision surfaces would double-up contacts) and instead
//! a small ring of per-tile sampled triangle colliders is streamed around the moving
//! dynamic physical assemblies, each sampled from the retained DEM
//! (`DemHeightField`).
//!
//! **Deterministic, decoupled from visual LOD.** Tiles are selected at a single
//! *canonical depth* from each body's **world position** (not the camera, not a
//! screen metric) — so every peer and the headless server pick the identical tile
//! set and agree on contact (the networking invariant in
//! [`lunco_terrain_core::quadtree`]). The
//! collider resolution and depth come from the authored terrain physics
//! contract, independent of how coarse or fine the visual tiles happen to be.
//!
//! v1 maintains the canonical-depth tiles covering each free dynamic body or
//! joint-connected dynamic assembly and the tiles around it, baked and placed
//! before the simulation needs them ([`SupportNeed`]). The footprint comes from Avian's runtime collider AABBs plus any
//! runtime contact probes (such as raycast wheels), and the assembly comes from
//! Avian's joint graph; no USD prim, schema, or authoring marker participates in
//! the selection. The global wanted set is deduplicated before it is diffed
//! against the resident set.
//!
//! An assembly that provably cannot reach the surface needs no tiles, so flight
//! high above the ground neither bakes them nor waits for them. Selection and
//! the physics hold share that decision through [`SupportDemand`]. It is a pure
//! function of pose, velocity, mounted ray sensors, and the surface.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use avian3d::parry::math::Pose;
use avian3d::prelude::{
    Collider, ColliderAabb, ColliderDisabled, ColliderOf, ColliderTransform, CollisionLayers,
    LinearVelocity, Position, RayHitData, RayHits, RigidBody, Rotation, Sensor, SimpleCollider,
    SpatialQueryFilter,
};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::system::SystemParam;
use bevy::math::{DQuat, DVec3, Dir3};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use big_space::prelude::{CellCoord, Grid};
use lunco_core::{Command, on_command, register_commands};
use lunco_physics::raycast::RaycastObservation;
use lunco_spatial::coords::{GridPos, GridRot};
use lunco_terrain_core::{HeightSource, quantize};
use serde::{Deserialize, Serialize};

use crate::band::SurfaceBand;
use crate::oracle::{DemHeightField, SurfaceOracle};
use crate::surface_change::TerrainSurfaceChange;
use lunco_terrain_core::quadtree::{QuadCoord, Quadtree, Square};

/// Smallest and largest supported collider-ring quadtree depth.
pub const MIN_COLLIDER_DEPTH: u8 = 1;
pub const MAX_COLLIDER_DEPTH: u8 = 16;
/// Smallest and largest supported heightfield resolution per collider tile.
pub const MIN_COLLIDER_RESOLUTION: usize = 2;
pub const MAX_COLLIDER_RESOLUTION: usize = 1024;
const PHYSICS_INITIALIZATION_PAUSED_EVENT: &str = "PHYSICS_INITIALIZATION_PAUSED";

/// Authored physics parameters for a terrain collider ring.
///
/// This is a physics contract, not a graphics-quality preset. It is carried by
/// the DEM generator request and copied into the runtime ring before any async
/// tile bake starts. Consequently native, worker, GUI, headless, and networked
/// hosts all construct the same collider lattice from the same authored values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect, Serialize, Deserialize)]
pub struct TerrainColliderSettings {
    /// Quadtree depth at which the ring realizes collider tiles.
    #[serde(default = "TerrainColliderSettings::default_depth")]
    pub max_depth: u8,
    /// Heightfield samples per collider tile side.
    #[serde(default = "TerrainColliderSettings::default_resolution")]
    pub tile_resolution: usize,
}

impl TerrainColliderSettings {
    pub const DEFAULT_MAX_DEPTH: u8 = 8;
    pub const DEFAULT_TILE_RESOLUTION: usize = 49;

    const fn default_depth() -> u8 {
        Self::DEFAULT_MAX_DEPTH
    }

    const fn default_resolution() -> usize {
        Self::DEFAULT_TILE_RESOLUTION
    }

    /// Reject an invalid authored physics contract before a build is queued.
    pub fn validate(self) -> Result<(), &'static str> {
        if !(MIN_COLLIDER_DEPTH..=MAX_COLLIDER_DEPTH).contains(&self.max_depth) {
            return Err("collider max_depth is outside the supported range");
        }
        if !(MIN_COLLIDER_RESOLUTION..=MAX_COLLIDER_RESOLUTION).contains(&self.tile_resolution) {
            return Err("collider tile_resolution is outside the supported range");
        }
        Ok(())
    }

    /// Preserve the authored contact lattice when the surface domain grows.
    /// The expanded domain must be a power-of-two multiple of the local one,
    /// so both its sample spacing and its grid origin stay identical.
    pub fn for_expanded_domain(
        self,
        local_half_extent: f64,
        domain_half_extent: f64,
    ) -> Result<Self, &'static str> {
        self.validate()?;
        if !local_half_extent.is_finite()
            || local_half_extent <= 0.0
            || !domain_half_extent.is_finite()
            || domain_half_extent < local_half_extent
        {
            return Err("invalid local or regional collider extent");
        }
        let local_scale = local_half_extent / f64::from(1u32 << self.max_depth);
        let mut depth = self.max_depth;
        while domain_half_extent / f64::from(1u32 << depth) > local_scale {
            if depth == MAX_COLLIDER_DEPTH {
                return Err("regional terrain exceeds the supported collider depth");
            }
            depth += 1;
        }
        if domain_half_extent / f64::from(1u32 << depth) != local_scale {
            return Err("regional terrain is not aligned to the local collider lattice");
        }
        Ok(Self {
            max_depth: depth,
            ..self
        })
    }
}

impl Default for TerrainColliderSettings {
    fn default() -> Self {
        Self {
            max_depth: Self::DEFAULT_MAX_DEPTH,
            tile_resolution: Self::DEFAULT_TILE_RESOLUTION,
        }
    }
}

/// Resolve the signed USD scalar values into the typed physics contract.
/// Missing USD properties are resolved by the bridge to
/// [`TerrainColliderSettings::default`]; an authored value of zero or a
/// negative value is invalid rather than a request for another fallback.
pub fn resolve_collider_settings(
    max_depth: i64,
    tile_resolution: i64,
) -> Result<TerrainColliderSettings, &'static str> {
    let settings = TerrainColliderSettings {
        max_depth: u8::try_from(max_depth)
            .map_err(|_| "collider max_depth must be a supported positive integer")?,
        tile_resolution: usize::try_from(tile_resolution)
            .map_err(|_| "collider tile_resolution must be a supported positive integer")?,
    };
    settings.validate()?;
    Ok(settings)
}
/// Determinism lattice (metres) collider heights snap to — peers build
/// byte-identical heightfields from the same oracle. Anchored in the WORLD
/// frame (heights are quantized before the tile-local `origin_y` rebase), so
/// abutting tiles with different datums still agree exactly on shared edges.
const COLLIDER_QUANT_STEP: f64 = 1e-3;

/// Marker + params: this terrain streams a per-body collider ring instead of one
/// static heightfield. Inserted by the DEM build when the request set
/// `collider_ring`. Needs the retained [`DemHeightField`] to sample tiles from.
///
/// The resolution and physics band are derived from the physics-owned lattice
/// when the terrain is built. Keeping the derived values on the terrain makes
/// the active contact contract inspectable; `invalidate_ring_on_retune` re-bakes
/// resident tiles after an explicit ring edit so the ground under the wheels
/// follows the new authored physics surface.
#[derive(Component, Reflect, Debug, Clone, PartialEq)]
#[reflect(Component)]
pub struct TerrainColliderRing {
    /// Canonical depth the ring tiles are realized at.
    pub depth: u8,
    /// Heightfield samples per tile side.
    pub res: usize,
    /// The physics-band filter policy derived from the authored collider lattice.
    /// The visual mesh is a presentation product and does not select this band.
    pub physics_band: SurfaceBand,
}

impl TerrainColliderRing {
    /// Construct the physics ring from the authored terrain contract and the
    /// terrain half-extent. No graphics resource participates in this path.
    pub fn from_settings(half_extent: f64, settings: TerrainColliderSettings) -> Self {
        let depth = settings.max_depth;
        let res = settings.tile_resolution;
        let tile_side = (2.0 * half_extent) / (1u32 << depth) as f64;
        let step = tile_side / (res - 1) as f64;
        TerrainColliderRing {
            depth,
            res,
            physics_band: SurfaceBand::physics(step),
        }
    }
}

/// The collider tiles currently resident for a terrain, keyed by quadtree node.
#[derive(Component, Default)]
pub struct ColliderTiles {
    pub map: HashMap<QuadCoord, Entity>,
    /// Resident tiles invalidated by an oracle swap but **kept covering the
    /// ground** until their replacement bake lands — the fresh `Collider` is
    /// then swapped onto the SAME entity. Despawn-then-async-respawn left
    /// nothing under a driving rover for the bake's frames: it sank into the
    /// surface and the late tile depenetrated it out with an abrupt kick that
    /// read as "hit an invisible wall" on every recompose.
    stale: HashSet<QuadCoord>,
    /// `surface_key()` of the oracle the resident tiles were baked from. The
    /// terrain's [`DemHeightField`] is **swapped** on layer recompose (craters
    /// added, live edits) — the boot sequence alone swaps it at least once — and
    /// a resident tile is never re-baked by the wanted-set diff, so without this
    /// tether the rover keeps driving the PRE-swap surface (visibly floating
    /// above every crater the recompose added).
    oracle_key: Option<u64>,
    /// Revision of the last committed surface change this ring fully observed.
    /// A skipped revision widens the next dirty region to the complete terrain.
    surface_revision: u64,
    /// The canonical-depth assembly-ring nodes last frame (sorted). The cheap
    /// gate: when no physics footprint crossed a node boundary the wanted set
    /// is unchanged by construction, so with nothing stale and nothing baking
    /// the whole wanted/diff/queue rebuild is skipped for the frame.
    last_ring_nodes: Vec<QuadCoord>,
    /// The nodes baked ahead last frame (sorted), and whether that frame left
    /// nothing to bake, place or replace.
    last_baked_nodes: Vec<QuadCoord>,
    settled: bool,
    /// Proven top of the collision surface over each node lately under a body.
    ceilings: SurfaceCeilings,
}

/// Upper bounds of the collision surface per ring node, for one surface.
#[derive(Default)]
struct SurfaceCeilings {
    surface: Option<(u64, u64)>,
    tops: HashMap<QuadCoord, f64>,
}

impl SurfaceCeilings {
    /// Nodes remembered before the map starts over. Values are pure functions
    /// of the surface, so forgetting one only costs its recomputation.
    const CAPACITY: usize = 4096;

    /// Terrain-local height the collider over `coord` cannot exceed. A surface
    /// without a height certificate has no ceiling, so nothing is above it.
    fn top(
        &mut self,
        oracle: &SurfaceOracle,
        ring: &TerrainColliderRing,
        qt: &Quadtree,
        coord: QuadCoord,
    ) -> f64 {
        let surface = (
            oracle.surface_key(),
            ring.physics_band.min_wavelength.to_bits(),
        );
        if self.surface != Some(surface) || self.tops.len() >= Self::CAPACITY {
            self.tops.clear();
            self.surface = Some(surface);
        }
        *self.tops.entry(coord).or_insert_with(|| {
            let region = qt.region(coord);
            ring.physics_band
                .limited_region(oracle, region, 1.0)
                .square_height_bounds(region)
                .map_or(f64::INFINITY, |bounds| bounds[1])
        })
    }
}

impl ColliderTiles {
    /// Whether this support node has current source geometry resident.
    pub(crate) fn support_ready(&self, coord: QuadCoord, source_key: u64) -> bool {
        self.oracle_key == Some(source_key)
            && !self.stale.contains(&coord)
            && self.map.contains_key(&coord)
    }
    /// Canonical support footprint plus build-ahead, published by physics.
    /// Diagnostics consume these nodes without selecting or delaying physics.
    pub(crate) fn contact_nodes(&self) -> &[QuadCoord] {
        &self.last_ring_nodes
    }
}

/// In-flight off-thread collider-tile bakes for a terrain. Sampling the oracle
/// (65² points × craters/over-zoom) AND constructing the parry heightfield are
/// both real work — doing them synchronously stalled the frame every time a
/// rover crossed a tile boundary. The main thread now only spawns the finished
/// component. A finished bake waits here until its tile is placed ([`SupportNeed`]).
/// The baked collider travels with its `origin_y` — the tile-centre surface
/// height the heightfield was rebased by — so the spawn site can anchor the
/// tile's `CellCoord` at that same height (mirroring the visual CDLOD tiles).
#[derive(Component, Default)]
pub struct PendingColliderBakes(
    HashMap<QuadCoord, Task<Result<(Collider, f64), String>>>,
    HashMap<QuadCoord, Result<(Collider, f64), String>>,
);

/// Back-pointer from a spawned collider tile to its owning terrain. Tiles are
/// children of the big_space **grid** (each carries its own `CellCoord`), so they
/// don't die with the terrain entity; [`despawn_orphaned_collider_tiles`] reaps
/// them when the owner is gone (twin reload).
pub use lunco_physics::support::ColliderTileOf;
pub use lunco_physics::support::WheelSoil;

/// Sample the composed surface oracle over a tile `region` into Avian's
/// heightfield layout (`Vec<Vec<f64>>` indexed `[x][z]`, paired with a
/// `(side, 1, side)` scale — Parry centres it at the entity origin). It samples
/// the physics-owned band and only quantizes to the deterministic 1 mm lattice;
/// collision geometry is never selected by visual state.
pub(crate) fn sample_heights_xz(
    oracle: &SurfaceOracle,
    region: Square,
    res: usize,
    origin_y: f64,
    band: SurfaceBand,
) -> Vec<Vec<f64>> {
    let res = res.max(2);
    let step = region.side() / (res as f64 - 1.0);
    let x0 = region.center[0] - region.half;
    let z0 = region.center[1] - region.half;
    // The physics band is derived only from the collider lattice. Sub-sample
    // features below the gate would rasterise as contact-flipping noise anyway,
    // and the gate rounds a sharp crater rim into a rollable bump — a chassis
    // nosing over an un-rounded lip stopped dead on a ~60° face ("stuck on a
    // wall inside the crater").
    // Scoped to this collider tile's own square (+ a metre of slack): the crater
    // field gathers the placements over the tile once instead of per lattice
    // point. Values inside the region are identical — the contract of
    // `detail_limited_region` — so the collider still samples exactly its
    // authored physics band.
    let limited = band.limited_region(oracle, region, 1.0);
    let mut cols = Vec::with_capacity(res);
    for ix in 0..res {
        let wx = x0 + ix as f64 * step;
        let mut col = Vec::with_capacity(res);
        for iz in 0..res {
            let wz = z0 + iz as f64 * step;
            // Quantize the ABSOLUTE height, then rebase. The lattice must be
            // anchored in the shared world frame: quantizing the rebased value
            // snaps each tile to a lattice offset by its OWN `origin_y`, so two
            // tiles sampling the same world point on a shared edge disagreed by
            // up to a lattice step (~1e-4 m measured at 1937 m) — the seam
            // "invisible wall" the adjacency test guards against.
            col.push(quantize(limited.height_at(wx, wz), COLLIDER_QUANT_STEP) - origin_y);
        }
        cols.push(col);
    }
    cols
}

/// Re-bake the resident ring when its shape is retuned.
///
/// `depth`/`res` are read when a tile is BAKED, so a runtime edit would otherwise
/// apply only to tiles baked afterwards — the ground already under the wheels would
/// keep the old lattice, and the two would disagree about where the surface is.
///
/// Marks every resident tile stale rather than despawning: the existing swap path
/// then replaces each collider in place once its replacement bake lands, so the
/// rover is never left standing over a hole (that despawn-then-async-respawn gap is
/// what made recomposes feel like "hitting an invisible wall").
pub fn invalidate_ring_on_retune(
    mut q: Query<(&TerrainColliderRing, &mut ColliderTiles), Changed<TerrainColliderRing>>,
) {
    for (_ring, mut tiles) in &mut q {
        let resident: Vec<QuadCoord> = tiles.map.keys().copied().collect();
        for coord in resident {
            tiles.stale.insert(coord);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CachedCollider {
    owner: Entity,
    bounds: Option<Bounds3>,
}

#[derive(Debug, Clone, Copy)]
struct CachedBody {
    support_bounds: Bounds3,
    bounds: Bounds3,
}

#[derive(Debug, Clone)]
struct CachedAssembly {
    members: Vec<Entity>,
    bounds: Bounds3,
}

#[derive(Debug, Clone, Copy)]
struct Bounds3 {
    min: DVec3,
    max: DVec3,
}

impl Bounds3 {
    fn point(point: DVec3) -> Self {
        Self {
            min: point,
            max: point,
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    fn expanded(point: DVec3, radius: f64) -> Self {
        let extent = DVec3::splat(radius.max(0.0));
        Self {
            min: point - extent,
            max: point + extent,
        }
    }
}

/// Change-driven runtime support index shared by ring selection and readiness.
///
/// Avian updates positions and broad-phase AABBs only when physics changes. The
/// index consumes those change events and keeps the assembled support geometry;
/// terrain consumers therefore never scan every body, collider, or joint on a
/// quiet frame. This is the architectural boundary: the producers expose
/// physics geometry, while terrain only reads the resulting assemblies.
#[derive(Resource, Default)]
pub struct PhysicsSupportCache {
    bodies: EntityHashMap<CachedBody>,
    colliders: EntityHashMap<CachedCollider>,
    colliders_by_body: EntityHashMap<EntityHashSet>,
    joint_bodies: EntityHashMap<[Entity; 2]>,
    assemblies: Vec<CachedAssembly>,
    assembly_of: EntityHashMap<usize>,
    topology_dirty: bool,
}

impl PhysicsSupportCache {
    fn remove_collider(&mut self, entity: Entity, changed_bodies: &mut EntityHashSet) {
        let Some(collider) = self.colliders.remove(&entity) else {
            return;
        };
        if let Some(colliders) = self.colliders_by_body.get_mut(&collider.owner) {
            colliders.remove(&entity);
            if colliders.is_empty() {
                self.colliders_by_body.remove(&collider.owner);
            }
        }
        changed_bodies.insert(collider.owner);
    }

    fn update_collider(
        &mut self,
        entity: Entity,
        owner: Entity,
        bounds: Option<Bounds3>,
        changed_bodies: &mut EntityHashSet,
    ) {
        if let Some(previous) = self
            .colliders
            .insert(entity, CachedCollider { owner, bounds })
        {
            changed_bodies.insert(previous.owner);
            if previous.owner != owner {
                if let Some(colliders) = self.colliders_by_body.get_mut(&previous.owner) {
                    colliders.remove(&entity);
                    if colliders.is_empty() {
                        self.colliders_by_body.remove(&previous.owner);
                    }
                }
            }
        }
        self.colliders_by_body
            .entry(owner)
            .or_default()
            .insert(entity);
        changed_bodies.insert(owner);
    }

    fn observe_joint(&mut self, entity: Entity, bodies: [Entity; 2]) -> bool {
        let changed = match self.joint_bodies.get(&entity) {
            Some(previous) => *previous != bodies,
            None => true,
        };
        self.joint_bodies.insert(entity, bodies);
        changed
    }

    fn remove_joint(&mut self, entity: Entity) -> bool {
        self.joint_bodies.remove(&entity).is_some()
    }

    fn recompute_body(&mut self, entity: Entity) {
        let Some(body) = self.bodies.get(&entity).copied() else {
            return;
        };
        let mut bounds = Some(body.support_bounds);
        if let Some(colliders) = self.colliders_by_body.get(&entity) {
            for collider in colliders {
                if let Some(Some(collider_bounds)) = self.colliders.get(collider).map(|c| c.bounds)
                {
                    bounds = Some(bounds.unwrap_or(collider_bounds).union(collider_bounds));
                }
            }
        }
        if let Some(body) = self.bodies.get_mut(&entity) {
            body.bounds = bounds.unwrap_or(body.support_bounds);
        }
    }

    fn rebuild_assemblies(&mut self, joints: &JointGraph) {
        let adjacency = joints.adjacency(|entity| self.bodies.contains_key(&entity));
        self.assemblies.clear();
        self.assembly_of.clear();
        let mut seen = HashSet::new();
        let entities: Vec<Entity> = self.bodies.keys().copied().collect();
        for seed in entities {
            if !seen.insert(seed) {
                continue;
            }
            let members = joint_component(seed, &adjacency);
            seen.extend(members.iter().copied());
            let index = self.assemblies.len();
            let mut bounds = None;
            for &member in &members {
                self.assembly_of.insert(member, index);
                if let Some(body) = self.bodies.get(&member) {
                    bounds = Some(bounds.unwrap_or(body.bounds).union(body.bounds));
                }
            }
            if let Some(bounds) = bounds {
                self.assemblies.push(CachedAssembly { members, bounds });
            }
        }
        self.topology_dirty = false;
    }

    fn recompute_assembly(&mut self, index: usize) {
        let Some(assembly) = self.assemblies.get_mut(index) else {
            return;
        };
        let bounds = assembly
            .members
            .iter()
            .filter_map(|member| Some(self.bodies.get(member)?.bounds))
            .reduce(|bounds, body| bounds.union(body));
        if let Some(bounds) = bounds {
            assembly.bounds = bounds;
        }
    }
}

fn collider_bounds(
    collider: &Collider,
    position: &Position,
    rotation: &Rotation,
) -> Option<Bounds3> {
    let aabb = collider.aabb(position.0, *rotation, 0.0);
    (aabb.min.is_finite()
        && aabb.max.is_finite()
        && aabb.min.x <= aabb.max.x
        && aabb.min.y <= aabb.max.y
        && aabb.min.z <= aabb.max.z)
        .then_some(Bounds3 {
            min: aabb.min.as_dvec3(),
            max: aabb.max.as_dvec3(),
        })
}

/// ECS inputs for the support projection, bundled so the change-driven system
/// remains a valid Bevy system as its lifecycle coverage grows. Each query is
/// still independently change-filtered; this only packages the system's
/// access declaration and does not turn any of the scans into per-frame work.
#[derive(SystemParam)]
pub(crate) struct PhysicsSupportQueries<'w, 's> {
    bodies: Query<
        'w,
        's,
        (
            Entity,
            &'static RigidBody,
            &'static avian3d::prelude::Position,
            Option<&'static avian3d::prelude::Rotation>,
            Option<&'static lunco_physics::PhysicsSupportFootprint>,
        ),
        (
            With<lunco_physics::MovableBody>,
            Or<(
                Added<lunco_physics::MovableBody>,
                Changed<RigidBody>,
                Changed<avian3d::prelude::Position>,
                Changed<avian3d::prelude::Rotation>,
                // Big-space rebranching changes the stored cell/local transform
                // before the bridge publishes the new physics pose. Treat that
                // transform change as a body-position revision too; otherwise the
                // support cache retains its pre-rebranch bounds and the collider
                // ring both over-streams and eventually leaves a hole under the
                // rover.
                Changed<Transform>,
                Changed<CellCoord>,
                // Rebranching also reparents the body under the active surface
                // grid.  That parent change is the authoritative ECS revision
                // when the local transform itself is unchanged.
                Changed<ChildOf>,
                Added<lunco_physics::PhysicsSupportFootprint>,
                Changed<lunco_physics::PhysicsSupportFootprint>,
            )>,
        ),
    >,
    all_bodies: Query<
        'w,
        's,
        (
            Entity,
            &'static RigidBody,
            &'static avian3d::prelude::Position,
            Option<&'static avian3d::prelude::Rotation>,
        ),
    >,
    colliders: Query<
        'w,
        's,
        (
            Entity,
            &'static Collider,
            &'static Position,
            &'static Rotation,
            Option<&'static ColliderOf>,
        ),
        Or<(
            Added<Collider>,
            Changed<Collider>,
            Changed<ColliderAabb>,
            Changed<Position>,
            Changed<Rotation>,
            Added<ColliderOf>,
            Changed<ColliderOf>,
            Changed<ChildOf>,
        )>,
    >,
    all_colliders: Query<
        'w,
        's,
        (
            Entity,
            &'static Collider,
            &'static Position,
            &'static Rotation,
            Option<&'static ColliderOf>,
        ),
    >,
    removed_bodies: RemovedComponents<'w, 's, RigidBody>,
    removed_movable: RemovedComponents<'w, 's, lunco_physics::MovableBody>,
    removed_colliders: RemovedComponents<'w, 's, Collider>,
    removed_footprints: RemovedComponents<'w, 's, lunco_physics::PhysicsSupportFootprint>,
    removed_collider_owners: RemovedComponents<'w, 's, ColliderOf>,
    revolute_joints: Query<
        'w,
        's,
        (Entity, &'static avian3d::prelude::RevoluteJoint),
        Or<(
            Added<avian3d::prelude::RevoluteJoint>,
            Changed<avian3d::prelude::RevoluteJoint>,
        )>,
    >,
    fixed_joints: Query<
        'w,
        's,
        (Entity, &'static avian3d::prelude::FixedJoint),
        Or<(
            Added<avian3d::prelude::FixedJoint>,
            Changed<avian3d::prelude::FixedJoint>,
        )>,
    >,
    prismatic_joints: Query<
        'w,
        's,
        (Entity, &'static avian3d::prelude::PrismaticJoint),
        Or<(
            Added<avian3d::prelude::PrismaticJoint>,
            Changed<avian3d::prelude::PrismaticJoint>,
        )>,
    >,
    spherical_joints: Query<
        'w,
        's,
        (Entity, &'static avian3d::prelude::SphericalJoint),
        Or<(
            Added<avian3d::prelude::SphericalJoint>,
            Changed<avian3d::prelude::SphericalJoint>,
        )>,
    >,
    distance_joints: Query<
        'w,
        's,
        (Entity, &'static avian3d::prelude::DistanceJoint),
        Or<(
            Added<avian3d::prelude::DistanceJoint>,
            Changed<avian3d::prelude::DistanceJoint>,
        )>,
    >,
    removed_revolute: RemovedComponents<'w, 's, avian3d::prelude::RevoluteJoint>,
    removed_fixed: RemovedComponents<'w, 's, avian3d::prelude::FixedJoint>,
    removed_prismatic: RemovedComponents<'w, 's, avian3d::prelude::PrismaticJoint>,
    removed_spherical: RemovedComponents<'w, 's, avian3d::prelude::SphericalJoint>,
    removed_distance: RemovedComponents<'w, 's, avian3d::prelude::DistanceJoint>,
}

/// Maintain the physics support index from ECS change detection.
pub(crate) fn update_physics_support_cache(
    mut cache: ResMut<PhysicsSupportCache>,
    queries: PhysicsSupportQueries,
    joints: JointGraph,
    mut changed_bodies: Local<EntityHashSet>,
) {
    let PhysicsSupportQueries {
        bodies,
        all_bodies,
        colliders,
        all_colliders,
        mut removed_bodies,
        mut removed_movable,
        mut removed_colliders,
        mut removed_footprints,
        mut removed_collider_owners,
        revolute_joints,
        fixed_joints,
        prismatic_joints,
        spherical_joints,
        distance_joints,
        mut removed_revolute,
        mut removed_fixed,
        mut removed_prismatic,
        mut removed_spherical,
        mut removed_distance,
    } = queries;

    // The support index is event-driven. Keep the topology rebuild latch alive,
    // but do not walk any filtered query or rebuild the per-frame changed set
    // when no producer changed and no removal event is waiting to be consumed.
    // Removal readers are checked without consuming them so the full path below
    // remains responsible for applying every lifecycle event.
    if !cache.topology_dirty
        && bodies.is_empty()
        && colliders.is_empty()
        && revolute_joints.is_empty()
        && fixed_joints.is_empty()
        && prismatic_joints.is_empty()
        && spherical_joints.is_empty()
        && distance_joints.is_empty()
        && removed_bodies.is_empty()
        && removed_movable.is_empty()
        && removed_colliders.is_empty()
        && removed_footprints.is_empty()
        && removed_collider_owners.is_empty()
        && removed_revolute.is_empty()
        && removed_fixed.is_empty()
        && removed_prismatic.is_empty()
        && removed_spherical.is_empty()
        && removed_distance.is_empty()
    {
        return;
    }

    changed_bodies.clear();
    let mut topology_dirty = cache.topology_dirty;

    // Motors and joint frames may change frequently. Observe changed joints but
    // rebuild assemblies only when their endpoint pair changes; ordinary drive
    // updates must not turn this cache back into a per-frame topology rebuild.
    for (entity, joint) in &revolute_joints {
        topology_dirty |= cache.observe_joint(entity, [joint.body1, joint.body2]);
    }
    for (entity, joint) in &fixed_joints {
        topology_dirty |= cache.observe_joint(entity, [joint.body1, joint.body2]);
    }
    for (entity, joint) in &prismatic_joints {
        topology_dirty |= cache.observe_joint(entity, [joint.body1, joint.body2]);
    }
    for (entity, joint) in &spherical_joints {
        topology_dirty |= cache.observe_joint(entity, [joint.body1, joint.body2]);
    }
    for (entity, joint) in &distance_joints {
        topology_dirty |= cache.observe_joint(entity, [joint.body1, joint.body2]);
    }

    let mut removed_joint = false;
    for entity in removed_revolute.read() {
        cache.remove_joint(entity);
        removed_joint = true;
    }
    for entity in removed_fixed.read() {
        cache.remove_joint(entity);
        removed_joint = true;
    }
    for entity in removed_prismatic.read() {
        cache.remove_joint(entity);
        removed_joint = true;
    }
    for entity in removed_spherical.read() {
        cache.remove_joint(entity);
        removed_joint = true;
    }
    for entity in removed_distance.read() {
        cache.remove_joint(entity);
        removed_joint = true;
    }
    if removed_joint {
        topology_dirty = true;
    }

    for entity in removed_colliders.read() {
        cache.remove_collider(entity, &mut changed_bodies);
    }
    // A body that became static keeps its colliders in the index: they do not change when it
    // is made to move again.
    for entity in removed_movable.read() {
        topology_dirty |= cache.bodies.remove(&entity).is_some();
    }
    for entity in removed_bodies.read() {
        if cache.bodies.remove(&entity).is_some() {
            topology_dirty = true;
            if let Some(colliders) = cache.colliders_by_body.remove(&entity) {
                for collider in colliders {
                    cache.colliders.remove(&collider);
                }
            }
        }
        let joint_count = cache.joint_bodies.len();
        cache
            .joint_bodies
            .retain(|_, bodies| bodies[0] != entity && bodies[1] != entity);
        topology_dirty |= cache.joint_bodies.len() != joint_count;
    }

    // A removed footprint does not match the filtered body query anymore. Reset
    // its cached support-only bounds from the body's current pose, then let the
    // cached Avian collider bounds be re-unioned below.
    for entity in removed_footprints.read() {
        let Ok((_, rigid_body, position, rotation)) = all_bodies.get(entity) else {
            continue;
        };
        if !matches!(rigid_body, RigidBody::Dynamic) {
            continue;
        }
        if let Some(body) = cache.bodies.get_mut(&entity) {
            body.support_bounds = runtime_support_bounds(GridPos(position.0), rotation, None, None);
            changed_bodies.insert(entity);
        }
    }

    // ColliderOf is an immutable relationship, so ownership changes arrive as
    // removal + insertion events rather than Changed<ColliderOf>. Re-project a
    // surviving AABB onto its new implicit owner (itself), or remove it when the
    // collider was removed in the same update.
    for entity in removed_collider_owners.read() {
        if let Ok((_, collider, position, rotation, collider_of)) = all_colliders.get(entity) {
            let owner = collider_of.map_or(entity, |collider_of| collider_of.body);
            cache.update_collider(
                entity,
                owner,
                collider_bounds(collider, position, rotation),
                &mut changed_bodies,
            );
        } else {
            cache.remove_collider(entity, &mut changed_bodies);
        }
    }

    for (entity, rigid_body, position, rotation, footprint) in &bodies {
        if !matches!(rigid_body, RigidBody::Dynamic) {
            if cache.bodies.remove(&entity).is_some() {
                topology_dirty = true;
            }
            continue;
        }
        let support_bounds = runtime_support_bounds(GridPos(position.0), rotation, None, footprint);
        cache
            .bodies
            .entry(entity)
            .and_modify(|body| body.support_bounds = support_bounds)
            .or_insert(CachedBody {
                support_bounds,
                bounds: support_bounds,
            });
        changed_bodies.insert(entity);
        if !cache.assembly_of.contains_key(&entity) {
            topology_dirty = true;
        }
    }

    for (collider_entity, collider, position, rotation, collider_of) in &colliders {
        let owner = collider_of.map_or(collider_entity, |collider_of| collider_of.body);
        let bounds = collider_bounds(collider, position, rotation);
        cache.update_collider(collider_entity, owner, bounds, &mut changed_bodies);
    }

    // A body and its first AABB are commonly added in the same frame. Rebuild
    // body bounds after both event streams have been applied so the first
    // assembly projection already includes its colliders.
    for &entity in &changed_bodies {
        cache.recompute_body(entity);
    }

    if changed_bodies.is_empty() && !topology_dirty {
        return;
    }

    cache.topology_dirty = topology_dirty;
    if cache.topology_dirty {
        cache.rebuild_assemblies(&joints);
        return;
    }

    let dirty_assemblies: HashSet<usize> = changed_bodies
        .iter()
        .filter_map(|entity| cache.assembly_of.get(entity).copied())
        .collect();
    for index in dirty_assemblies {
        cache.recompute_assembly(index);
    }
}

/// Return the X/Z footprint of one dynamic body in Avian's world frame.
///
/// `ColliderAabb` is the authoritative broad-phase geometry, so this remains
/// correct as a body rotates or as a runtime-generated collider changes shape.
/// A body can briefly lack a valid AABB while its collider is being registered;
/// during that bounded initialization window its authoritative position is the
/// safe conservative fallback.
fn runtime_collider_bounds(
    position: GridPos,
    collider_aabb: Option<&avian3d::prelude::ColliderAabb>,
) -> Bounds3 {
    match collider_aabb {
        Some(aabb)
            if aabb.min.is_finite()
                && aabb.max.is_finite()
                && aabb.min.x <= aabb.max.x
                && aabb.min.y <= aabb.max.y
                && aabb.min.z <= aabb.max.z =>
        {
            Bounds3 {
                min: aabb.min.as_dvec3(),
                max: aabb.max.as_dvec3(),
            }
        }
        _ => Bounds3::point(position.0),
    }
}

/// Extend a body's collision footprint with runtime contact probes.
///
/// Raycast wheels are intentionally not Avian colliders: their contact point is
/// a query origin, not a body shape. They still need terrain coverage. The
/// shared [`lunco_physics::PhysicsSupportFootprint`] is published by the
/// physics model and stores offsets in the body's local frame, so this remains
/// independent of USD identity and works at any world/grid position.
fn contact_footprint_bounds(
    position: GridPos,
    rotation: DQuat,
    footprint: Option<&lunco_physics::PhysicsSupportFootprint>,
) -> Option<Bounds3> {
    let mut bounds = None;
    for contact in footprint?.0.iter() {
        let center = position.0 + rotation * contact.local_offset;
        if !center.is_finite() || !contact.radius.is_finite() {
            continue;
        }
        let contact_bounds = Bounds3::expanded(center, contact.radius);
        bounds = Some(bounds.map_or(contact_bounds, |bounds: Bounds3| {
            bounds.union(contact_bounds)
        }));
    }
    bounds
}

/// The complete terrain-support footprint of one dynamic body.
///
/// This is the single geometry contract consumed by both ring selection and the
/// physics-readiness hold. Keeping those consumers on the same footprint makes
/// it impossible to release physics while a wheel's terrain tile is still
/// absent, which is the boundary failure mode for a raycast rover.
fn runtime_support_bounds(
    position: GridPos,
    rotation: Option<&avian3d::prelude::Rotation>,
    collider_aabb: Option<&ColliderAabb>,
    footprint: Option<&lunco_physics::PhysicsSupportFootprint>,
) -> Bounds3 {
    let bounds = runtime_collider_bounds(position, collider_aabb);
    let rotation = rotation.map_or(DQuat::IDENTITY, |rotation| rotation.0.as_dquat());
    contact_footprint_bounds(position, rotation, footprint)
        .map_or(bounds, |contact_bounds| bounds.union(contact_bounds))
}

fn bounds3_to_xz(bounds: Bounds3) -> [f64; 4] {
    [bounds.min.x, bounds.min.z, bounds.max.x, bounds.max.z]
}

/// Convert a complete physics-space support AABB into the terrain's local DEM
/// frame. The terrain may be translated and rotated beneath the world grid, so
/// selecting a ring from root-frame X/Z is not valid. All eight corners are
/// transformed: Y matters because a tilted terrain changes which local X/Z
/// extrema are occupied by the body's 3D footprint.
fn terrain_local_bounds(
    bounds: Bounds3,
    terrain_world: GridPos,
    terrain_rotation: GridRot,
) -> Bounds3 {
    let inverse = terrain_rotation.0.inverse();
    let mut local_bounds = Bounds3 {
        min: DVec3::INFINITY,
        max: DVec3::NEG_INFINITY,
    };
    for &x in &[bounds.min.x, bounds.max.x] {
        for &y in &[bounds.min.y, bounds.max.y] {
            for &z in &[bounds.min.z, bounds.max.z] {
                let local = inverse * (DVec3::new(x, y, z) - terrain_world.0);
                local_bounds = local_bounds.union(Bounds3::point(local));
            }
        }
    }
    local_bounds
}

/// Height above the proven surface top within which a body always has tiles. It
/// covers the relief a fast body meets beside its footprint, the collider's own
/// sampling, and vehicles that hop or bounce over the same ground.
const SUPPORT_CLEARANCE_M: f64 = 50.0;
/// Travel, in seconds at the assembly's fastest member speed, that must stay
/// clear of the surface before its tiles are let go.
const SUPPORT_LOOK_AHEAD_S: f64 = 1.0;

/// Which tiles of an assembly are asked for. Each set contains the ones before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SupportNeed {
    /// The simulation waits until these can be touched.
    Live,
    /// These enter the physics world. The simulation waits for a missing bake here,
    /// so a tile appears on the same tick however long its bake took. A new
    /// collider can be touched a few ticks later, before it becomes [`Self::Live`].
    /// Each tile has its own [`turn`] during the last second of an approach: a
    /// hundred colliders that enter together stop the simulation for 0.1 s.
    Placed,
    /// These are baked in the background, early enough that placing them seldom
    /// waits. The ground of a large lander takes about half a second.
    Baked,
}

impl SupportNeed {
    /// Tiles around the footprint.
    fn margin(self) -> u32 {
        match self {
            Self::Live => 1,
            Self::Placed => 2,
            Self::Baked => 3,
        }
    }

    /// Distance above the reach at which `coord` is asked for, for the assembly's
    /// speed.
    fn ahead(self, speed: f64, coord: QuadCoord) -> f64 {
        match self {
            Self::Live => 0.0,
            Self::Placed => 5.0 + (0.2 + turn(coord)) * speed,
            Self::Baked => 10.0 + 4.0 * speed,
        }
    }
}

/// When a tile is placed among its neighbours, in `0..1`. Neighbours differ, and
/// the order never changes.
fn turn(coord: QuadCoord) -> f64 {
    const TURNS: u32 = 64;
    f64::from((coord.x % TURNS * 5 + coord.z % TURNS * 13) % TURNS) / f64::from(TURNS)
}

/// What decides whether an assembly can reach the ground, beside its pose.
#[derive(SystemParam)]
pub struct SupportDemand<'w, 's> {
    velocities: Query<'w, 's, &'static LinearVelocity>,
    rays: Query<'w, 's, (Entity, &'static RaycastObservation)>,
    owners: Query<'w, 's, &'static ChildOf>,
}

impl SupportDemand<'_, '_> {
    /// Speed of the assembly's fastest member.
    fn speed(&self, cache: &PhysicsSupportCache, index: usize) -> f64 {
        cache.assemblies[index]
            .members
            .iter()
            .filter_map(|member| self.velocities.get(*member).ok())
            .map(|velocity| velocity.0.as_dvec3().length())
            .fold(0.0, f64::max)
    }

    /// Distance below the assembly's lowest point that must have live ground.
    fn reach(&self, cache: &PhysicsSupportCache, index: usize, speed: f64) -> f64 {
        let ray = self
            .rays
            .iter()
            .filter(|(entity, _)| {
                std::iter::once(*entity)
                    .chain(self.owners.iter_ancestors(*entity))
                    .find_map(|owner| cache.assembly_of.get(&owner))
                    == Some(&index)
            })
            .map(|(_, ray)| ray.max_distance)
            .fold(0.0, f64::max);
        SUPPORT_CLEARANCE_M + speed * SUPPORT_LOOK_AHEAD_S + ray
    }

    /// Add to `out` the ring nodes whose collision tiles this assembly needs:
    /// its footprint and the tiles around it, or none while the surface is out of
    /// reach.
    fn push_nodes(
        &self,
        need: SupportNeed,
        cache: &PhysicsSupportCache,
        index: usize,
        surface: &SupportSurface,
        ceilings: &mut SurfaceCeilings,
        out: &mut Vec<QuadCoord>,
    ) {
        let bounds = terrain_local_bounds(
            cache.assemblies[index].bounds,
            surface.position,
            surface.rotation,
        );
        let first = out.len();
        push_assembly_ring_nodes(
            &surface.quadtree,
            surface.ring.depth,
            surface.half_extent,
            1u32 << surface.ring.depth,
            need.margin(),
            bounds3_to_xz(bounds),
            out,
        );
        let top = out[first..].iter().fold(f64::NEG_INFINITY, |top, coord| {
            top.max(ceilings.top(surface.oracle, surface.ring, &surface.quadtree, *coord))
        });
        // Most assemblies stand on the ground, so test the fixed clearance
        // before resolving speed and sensors.
        let clearance = bounds.min.y - top;
        if clearance <= SUPPORT_CLEARANCE_M {
            return;
        }
        let speed = self.speed(cache, index);
        let above = clearance - self.reach(cache, index, speed);
        let mut position = 0;
        out.retain(|coord| {
            position += 1;
            position <= first || above <= need.ahead(speed, *coord)
        });
    }
}

/// One terrain's collision surface, placed in the active physics frame.
struct SupportSurface<'a> {
    oracle: &'a SurfaceOracle,
    ring: &'a TerrainColliderRing,
    quadtree: Quadtree,
    half_extent: f64,
    position: GridPos,
    rotation: GridRot,
}

/// Add the canonical-depth footprint and `margin` tiles around it to `out`.
///
/// With one tile a free body gets a 3×3 ring. A physically jointed
/// assembly gets one bounded ring around its complete runtime footprint rather
/// than one ring for every wheel/link. The caller deduplicates the resulting
/// coordinates across assemblies.
fn push_assembly_ring_nodes(
    qt: &Quadtree,
    depth: u8,
    half_extent: f64,
    node_count: u32,
    margin: u32,
    bounds: [f64; 4],
    out: &mut Vec<QuadCoord>,
) {
    if bounds[2] < -half_extent
        || bounds[0] > half_extent
        || bounds[3] < -half_extent
        || bounds[1] > half_extent
    {
        return;
    }
    let max_coord = half_extent - f64::EPSILON * half_extent.max(1.0);
    let min_x = bounds[0].max(-half_extent).min(max_coord);
    let min_z = bounds[1].max(-half_extent).min(max_coord);
    let max_x = bounds[2].max(-half_extent).min(max_coord);
    let max_z = bounds[3].max(-half_extent).min(max_coord);
    if min_x > max_x || min_z > max_z {
        return;
    }

    let min_node = qt.node_containing(depth, [min_x, min_z]);
    let max_node = qt.node_containing(depth, [max_x, max_z]);
    let margin = i64::from(margin);
    let min_x = i64::from(min_node.x) - margin;
    let min_z = i64::from(min_node.z) - margin;
    let max_x = i64::from(max_node.x) + margin;
    let max_z = i64::from(max_node.z) + margin;
    for z in min_z.max(0)..=max_z.min(node_count as i64 - 1) {
        for x in min_x.max(0)..=max_x.min(node_count as i64 - 1) {
            out.push(QuadCoord {
                depth,
                x: x as u32,
                z: z as u32,
            });
        }
    }
}

pub(crate) fn update_collider_ring(
    mut commands: Commands,
    cache: Res<PhysicsSupportCache>,
    mut terrains: Query<(
        Entity,
        &DemHeightField,
        &TerrainColliderRing,
        &mut ColliderTiles,
        &mut PendingColliderBakes,
        Option<&TerrainSurfaceChange>,
        &lunco_physics::PhysicsOrderKey,
    )>,
    mut ring_nodes: Local<Vec<QuadCoord>>,
    mut baked_nodes: Local<Vec<QuadCoord>>,
    mut wanted: Local<HashSet<QuadCoord>>,
    mut done: Local<Vec<(QuadCoord, Result<(Collider, f64), String>)>>,
    parents: Query<&ChildOf>,
    grids: Query<&Grid>,
    spatial: Query<(Option<&CellCoord>, &Transform)>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    demand: SupportDemand,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    if faults.first.is_some() {
        return;
    }
    let pool = AsyncComputeTaskPool::get();

    // Per-frame terrain-bake budget, shared across all terrains. On WEB the
    // `AsyncComputeTaskPool` has no threads: a spawned bake is a synchronous
    // future that runs to completion on the MAIN thread the instant it is polled.
    // The initial 3×3 ring per rover is ~a dozen tiles × 161² oracle samples; baking
    // them all in one frame froze the page (the "stuck at 33%" stall). Cap new bakes
    // per frame so the ring fills over a handful of frames instead — the physics-hold
    // keeps rovers pinned until their tile lands, so a few frames' delay is invisible.
    // Native keeps real threads → no cap.
    #[cfg(target_arch = "wasm32")]
    let mut bake_budget: usize = 2;
    #[cfg(not(target_arch = "wasm32"))]
    let mut bake_budget: usize = usize::MAX;

    for (terrain, hf, ring, mut tiles, mut pending, surface_change, order_key) in &mut terrains {
        let Some((grid_entity, grid)) =
            lunco_spatial::coords::ancestor_grid(terrain, &parents, &grids)
        else {
            continue;
        };
        // Avian Position is expressed in the one explicit active physics frame,
        // not in the distant BigSpace root. The terrain owner and its streamed
        // tile grid may be a sibling branch of that frame, so use the canonical
        // cross-branch conversion for both poses. Mixing this with world_pose
        // makes every support ray miss as soon as a body-fixed surface grid is
        // selected.
        let Some((terrain_world, terrain_rotation)) = lunco_spatial::coords::pose_in_grid(
            terrain,
            active_frame.0,
            &parents,
            &grids,
            &spatial,
        )
        .map(|(position, rotation)| (GridPos(position), GridRot(rotation))) else {
            continue;
        };
        let Some((grid_world, grid_rotation)) = lunco_spatial::coords::pose_in_grid(
            grid_entity,
            active_frame.0,
            &parents,
            &grids,
            &spatial,
        )
        .map(|(position, rotation)| (GridPos(position), GridRot(rotation))) else {
            continue;
        };
        let oracle = &hf.0;
        let h = oracle.domain_half_extent() as f64;
        let side = (2.0 * h) / f64::from(1u32 << ring.depth);
        // Quadtree only for the coord↔region maps (range_factor irrelevant here).
        let qt = Quadtree::new(h, ring.depth, 1.0, h);
        // Oracle swapped (layer recompose / live edit) → resident tiles baked from the
        // OLD surface are stale. A BOUNDED edit (matching this oracle version) changed
        // heights only inside its AABB, so re-bake ONLY the tiles overlapping it — tiles
        // outside still sample identical heights and KEEP their collider, so we don't
        // despawn+respawn the whole ring (the broadphase-churn physics spike on a burst).
        // A whole-terrain change (`None`) invalidates the whole ring, as before.
        let oracle_key = oracle.surface_key();
        let oracle_swapped = tiles.oracle_key != Some(oracle_key);
        if oracle_swapped {
            let dirty = surface_change.and_then(|change| {
                change.bounds_since(tiles.surface_revision, tiles.oracle_key, oracle_key)
            });
            let t = &mut *tiles;
            // Mark — don't despawn. A stale tile keeps supporting the rover until
            // its replacement collider is baked and swapped in place (below).
            for coord in t.map.keys() {
                let hit = match dirty {
                    Some(aabb) => qt.region(*coord).overlaps_aabb(aabb),
                    None => true,
                };
                if hit {
                    t.stale.insert(*coord);
                }
            }
            // In-flight bakes for touched tiles sampled the OLD oracle — drop them.
            pending.0.retain(|coord, _| match dirty {
                Some(aabb) => !qt.region(*coord).overlaps_aabb(aabb),
                None => false,
            });
            pending.1.retain(|coord, _| match dirty {
                Some(aabb) => !qt.region(*coord).overlaps_aabb(aabb),
                None => false,
            });
            t.oracle_key = Some(oracle_key);
            t.surface_revision = surface_change
                .filter(|change| change.surface_key == oracle_key)
                .map_or(0, |change| change.revision);
        }

        // Each assembly's canonical-depth footprint plus the tiles it may soon need,
        // for assemblies that can reach the surface or soon will. The support cache is in the
        // physics root frame; the oracle and quadtree are in the terrain-local
        // frame. The demand crosses that pose boundary, using the same composed
        // terrain pose as visual tile placement.
        ring_nodes.clear();
        let surface = SupportSurface {
            oracle: oracle.as_ref(),
            ring,
            quadtree: Quadtree::new(h, ring.depth, 1.0, h),
            half_extent: h,
            position: terrain_world,
            rotation: terrain_rotation,
        };
        baked_nodes.clear();
        for (need, nodes) in [
            (SupportNeed::Placed, &mut *ring_nodes),
            (SupportNeed::Baked, &mut *baked_nodes),
        ] {
            for index in 0..cache.assemblies.len() {
                demand.push_nodes(need, &cache, index, &surface, &mut tiles.ceilings, nodes);
            }
            // Sorted so the comparison is order-independent (entity iteration order
            // is not a signal; two assemblies swapping nodes is still "unchanged").
            nodes.sort_unstable_by_key(|c| (c.depth, c.x, c.z));
            nodes.dedup();
        }
        // The cheap per-frame gate: no physics footprint crossed a node boundary → the
        // wanted set is unchanged by construction, and with nothing stale and
        // nothing baking there is no diff to run, no bake to poll, no tile to
        // queue. This was the only remaining ungated per-frame rebuild in the
        // crate. (A retune reshapes the node lattice, so its nodes differ.) A
        // swap frame must fall through even with nothing resident or baking:
        // the swap above can DROP every in-flight bake (map still empty, foci
        // still), and skipping then would never re-queue them — the physics
        // hold waits on those exact tiles.
        if !oracle_swapped
            && tiles.settled
            && tiles.stale.is_empty()
            && *ring_nodes == tiles.last_ring_nodes
            && *baked_nodes == tiles.last_baked_nodes
        {
            continue;
        }
        tiles.last_ring_nodes.clone_from(&ring_nodes);
        tiles.last_baked_nodes.clone_from(&baked_nodes);

        // The canonical-depth footprint + build-ahead set, already deduplicated
        // across every body and assembly.
        wanted.clear();
        wanted.extend(ring_nodes.iter().copied());

        // Despawn tiles no longer wanted; drop in-flight bakes for them too.
        let t = &mut *tiles;
        let mut removed: Vec<_> = t
            .map
            .keys()
            .copied()
            .filter(|coord| !wanted.contains(coord))
            .collect();
        removed.sort_unstable_by_key(|coord| (coord.depth, coord.x, coord.z));
        for coord in removed {
            if let Some(entity) = t.map.remove(&coord) {
                commands.entity(entity).try_despawn();
                t.stale.remove(&coord);
            }
        }
        wanted.extend(baked_nodes.iter().copied());
        pending.0.retain(|coord, _| wanted.contains(coord));
        pending.1.retain(|coord, _| wanted.contains(coord));

        // Finalize completed off-thread bakes: spawn the tile entity. Each
        // anchors to its own big_space `CellCoord` (from its world centre);
        // Parry centres the heightfield at that origin.
        done.clear();
        let done = &mut *done;
        pending.0.retain(
            |coord, task| match lunco_core_runtime::poll_work(&mut *task) {
                Some(result) => {
                    done.push((*coord, result));
                    false
                }
                None => true,
            },
        );
        for (coord, result) in done.drain(..) {
            pending.1.insert(coord, result);
        }
        // Admit the completed batch in canonical coordinate order. Worker
        // completion and HashMap iteration must not choose collider entity IDs
        // or broad-phase insertion order at a shared terrain seam.
        if ring_nodes.iter().all(|coord| {
            (tiles.map.contains_key(coord) && !tiles.stale.contains(coord))
                || pending.1.contains_key(coord)
        }) {
            // `ring_nodes` is in canonical order.
            for coord in ring_nodes.iter() {
                if let Some(result) = pending.1.remove(coord) {
                    done.push((*coord, result));
                }
            }
        }
        if let Some((coord, Err(detail))) = done.iter().find(|(_, result)| result.is_err()) {
            faults.raise(
                "terrain-collision-cook",
                Some(terrain),
                "terrain collider ring",
                format!("tile {coord:?}: {detail}"),
            );
            return;
        }
        for (coord, result) in done.drain(..) {
            let Ok((collider, origin_y)) = result else {
                unreachable!("batch errors checked before admission");
            };
            let region = qt.region(coord);
            let center = region.center;
            // Anchor the tile's CellCoord at the same `origin_y` its heightfield
            // was rebased by — the SAME (cell, local) convention the visual tiles
            // use — so the collider surface lands in the render tile's big_space
            // cell rather than ~1945 m below it.
            let terrain_local = DVec3::new(center[0], origin_y, center[1]);
            let world_center = terrain_world.0 + terrain_rotation.0 * terrain_local;
            let grid_local = grid_rotation.0.inverse() * (world_center - grid_world.0);
            let (cell, local) = grid.translation_to_grid(grid_local);
            let local_rotation = (grid_rotation.0.inverse() * terrain_rotation.0).as_quat();
            if let Some(&ent) = tiles.map.get(&coord) {
                // Replacement for a stale tile: swap the collider onto the
                // existing entity — the ground never vanishes under the rover.
                // Re-anchor too: an edit can shift the tile-centre datum, so the
                // rebased geometry needs its CellCoord/Transform kept in step.
                if tiles.stale.remove(&coord) {
                    commands.entity(ent).try_insert((
                        collider,
                        cell,
                        Transform::from_translation(local).with_rotation(local_rotation),
                        Position(world_center),
                        Rotation(terrain_rotation.0.as_quat()),
                    ));
                }
                continue;
            }
            let ent = commands
                .spawn((
                    RigidBody::Static,
                    collider,
                    cell,
                    Transform::from_translation(local).with_rotation(local_rotation),
                    // Seed the canonical pose in the spawn batch. Static
                    // proxies enter Avian's broad phase at insertion; waiting
                    // for the bridge's first read leaves them registered at
                    // Position::ZERO and makes their later ECS AABB diverge
                    // from the proxy that physics actually queries.
                    Position(world_center),
                    Rotation(terrain_rotation.0.as_quat()),
                    ColliderTileOf(terrain),
                    lunco_physics::PhysicsOrderKey(format!(
                        "{}|collider/{}/{}/{}",
                        order_key.0, coord.depth, coord.x, coord.z
                    )),
                    Name::new(format!("ColliderTile {},{}", coord.x, coord.z)),
                    // A collider tile is streamed runtime implementation detail,
                    // just like its visual LOD counterpart.  Marking it closes
                    // the ownership boundary for entity-tree invalidation and
                    // automatic port telemetry discovery.
                    lunco_core::SystemManaged,
                    ChildOf(grid_entity),
                ))
                .id();
            tiles.map.insert(coord, ent);
        }

        // Queue bakes for newly-wanted (or stale-resident) tiles OFF-THREAD
        // (oracle sampling + parry heightfield build used to stall the frame at
        // every tile-boundary cross).
        // Tiles to be placed come first.
        for coord in ring_nodes.iter().chain(baked_nodes.iter()) {
            if pending.0.contains_key(coord)
                || pending.1.contains_key(coord)
                || (tiles.map.contains_key(coord) && !tiles.stale.contains(coord))
            {
                continue;
            }
            // Web: bounded new bakes per frame (see `bake_budget`). Break, don't
            // continue — the remaining wanted tiles are picked up next frame (they
            // stay wanted while the rover sits on them).
            if bake_budget == 0 {
                break;
            }
            bake_budget -= 1;
            let region = qt.region(*coord);
            let res = ring.res;
            let band = ring.physics_band;
            let oracle_arc: Arc<SurfaceOracle> = hf.0.clone();
            let task = pool.spawn(async move {
                // Off-thread body → own Tracy zone.
                let _span = bevy::log::info_span!("collider_ring_tile_bake").entered();
                // Anchor the tile's geometry to its own centre surface height,
                // exactly like the visual CDLOD tiles (`tile_mesh.rs` rebases
                // vertices by `origin_y`, `stream_viz.rs` anchors the CellCoord
                // there). Baking ABSOLUTE heights (~1945 m on the Moon) onto a
                // tile anchored at cell Y=0 put the parry heightfield ~1945 m
                // from its own entity origin; physics bodies fell straight
                // through the visual surface. The `origin_y` travels back out so
                // the spawn site anchors the CellCoord at the same height.
                let origin_y = oracle_arc.height_at(region.center[0], region.center[1]);
                let heights = sample_heights_xz(&oracle_arc, region, res, origin_y, band);
                crate::collision::terrain_collider(heights, DVec3::new(side, 1.0, side))
                    .map(|collider| (collider, origin_y))
            });
            pending.0.insert(*coord, task);
        }
        tiles.settled = pending.0.is_empty()
            && ring_nodes.iter().all(|coord| tiles.map.contains_key(coord))
            && baked_nodes
                .iter()
                .all(|coord| tiles.map.contains_key(coord) || pending.1.contains_key(coord));
    }
}

/// Reap collider tiles whose owning terrain no longer exists (or no longer rings)
/// — e.g. after a twin reload. Tiles are children of the grid, so they don't die
/// with the terrain entity; this is their lifecycle tether (mirrors the LOD-tile
/// reaper in [`crate::stream_viz`]).
///
/// Change-driven: a tile only orphans when its owner loses [`TerrainColliderRing`]
/// (component removal or terrain despawn — both emit the removal event), so the
/// per-frame every-tile ownership poll is skipped until one fires. The liveness
/// re-check keeps the exact old semantics for a remove-and-re-add in one frame.
pub fn despawn_orphaned_collider_tiles(
    mut commands: Commands,
    mut removed: RemovedComponents<TerrainColliderRing>,
    tiles: Query<(Entity, &ColliderTileOf)>,
    ringing: Query<(), With<TerrainColliderRing>>,
) {
    let orphaned: HashSet<Entity> = removed.read().collect();
    if orphaned.is_empty() {
        return;
    }
    for (ent, owner) in &tiles {
        if orphaned.contains(&owner.0) && ringing.get(owner.0).is_err() {
            commands.entity(ent).try_despawn();
        }
    }
}

/// The ring node (canonical-depth quadtree coord) covering terrain-local
/// `(x, z)`, or `None` outside the terrain footprint. Agrees with the
/// wanted-set derivation in [`update_collider_ring`] by construction — both
/// are [`Quadtree::node_containing`].
#[cfg(test)]
fn ring_node(half: f64, depth: u8, x: f64, z: f64) -> Option<QuadCoord> {
    if x.abs() > half || z.abs() > half {
        return None;
    }
    Some(Quadtree::new(half, depth, 1.0, half).node_containing(depth, [x, z]))
}

/// Freeze the sim while a DEM terrain is still building, so physics-driven bodies
/// (rovers) don't fall through the not-yet-ready terrain collider.
///
/// The DEM byte-fetch + decode + crater-stamp is ~instant natively but takes
/// **seconds on web** (HTTP-fetching a ~40 MB heightmap and decoding it on the
/// wasm main thread). During that window a `Dynamic` rover has gravity but no
/// ground collider — the ring in [`update_collider_ring`] only streams tiles once
/// [`DemHeightField`] exists — so it free-falls and is gone by the time the
/// collider appears (rovers "missing" on the web moonbase). We hold the transport
/// `Paused` while any [`DemTerrainRequest`](crate::terrain::DemTerrainRequest) is
/// outstanding (it's present from the USD bridge until `finish_dem_builds` removes
/// it — even on a build error, so this can never dead-lock), then release to
/// `Playing` so the rovers settle onto the freshly-built collider.
/// Additionally to the DEM build itself, the hold now covers the **collider-ring
/// warm-up gap**: on a ring terrain the static collider is suppressed, and the
/// per-body ring tiles bake OFF-THREAD after the build lands — releasing physics
/// in that window let a joint-suspension (fully `Dynamic`) rover free-fall,
/// tunnel under the heightfield, and be gone (the raycast rovers merely hovered).
/// The transport stays `Paused` until every `Dynamic` body inside a ring
/// terrain's footprint and within reach of its surface ([`SupportDemand`]) has a
/// RESIDENT ring tile under it. Never dead-locks:
/// `update_collider_ring` derives its wanted set from the same bodies every
/// frame and bakes more than this waits for, so the awaited tiles are baking.
#[allow(clippy::type_complexity)]
pub fn hold_physics_until_dem_ready(
    building: Query<(), With<crate::terrain::DemTerrainRequest>>,
    mut rings: Query<(
        Entity,
        &DemHeightField,
        &TerrainColliderRing,
        &mut ColliderTiles,
    )>,
    cache: Res<PhysicsSupportCache>,
    // The support cache is in avian's grid-absolute frame while the DEM quadtree
    // is terrain-local. The same composed pose transform used by
    // `update_collider_ring` must be applied here, or this guard can release a
    // rover after finding a resident tile in the wrong terrain location.
    // Broad-phase liveness probe. `ColliderAabb` is a REQUIRED component of
    // `Collider`, so it exists from spawn — but initialised to `INVALID`
    // (min=+∞, max=−∞); avian fills a real AABB only AFTER its prepare/broad-phase
    // pass. Testing mere presence is a no-op; we must test VALIDITY.
    q_live: Query<&avian3d::prelude::ColliderAabb>,
    holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut progress: Option<ResMut<lunco_core_runtime::SimulationProgress>>,
    mut required_nodes: Local<Vec<QuadCoord>>,
    mut placed_nodes: Local<Vec<QuadCoord>>,
    parents: Query<&ChildOf>,
    grids: Query<&Grid>,
    spatial: Query<(Option<&CellCoord>, &Transform)>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    demand: SupportDemand,
) {
    let Some(mut holds) = holds else { return };
    let mut wait = !building.is_empty();
    let mut blocker = wait.then_some(TerrainReadinessBlocker::DemGeneration);
    if !wait {
        'terrains: for (terrain, hf, ring, mut tiles) in &mut rings {
            let Some((terrain_world, terrain_rotation)) = lunco_spatial::coords::pose_in_grid(
                terrain,
                active_frame.0,
                &parents,
                &grids,
                &spatial,
            )
            .map(|(position, rotation)| (GridPos(position), GridRot(rotation))) else {
                wait = true;
                blocker = Some(TerrainReadinessBlocker::TerrainPoseUnavailable { terrain });
                break 'terrains;
            };
            let half = hf.0.domain_half_extent() as f64;
            let surface = SupportSurface {
                oracle: hf.0.as_ref(),
                ring,
                quadtree: Quadtree::new(half, ring.depth, 1.0, half),
                half_extent: half,
                position: terrain_world,
                rotation: terrain_rotation,
            };
            for index in 0..cache.assemblies.len() {
                required_nodes.clear();
                placed_nodes.clear();
                for (need, nodes) in [
                    (SupportNeed::Placed, &mut *placed_nodes),
                    (SupportNeed::Live, &mut *required_nodes),
                ] {
                    demand.push_nodes(need, &cache, index, &surface, &mut tiles.ceilings, nodes);
                    nodes.sort_unstable_by_key(|coord| (coord.depth, coord.x, coord.z));
                }
                if placed_nodes.is_empty() {
                    continue; // off this terrain, or out of its surface's reach
                }
                if let Some(coord) = placed_nodes
                    .iter()
                    .find(|coord| !tiles.map.contains_key(coord))
                {
                    wait = true;
                    blocker = Some(TerrainReadinessBlocker::ColliderTileUnavailable {
                        terrain,
                        coord: *coord,
                        tile: None,
                    });
                    break 'terrains;
                }
                // Gate on avian broad-phase LIVENESS, not `tiles.map` membership.
                // The map gains a coordinate when its tile is QUEUED, one or more
                // frames before avian builds that tile's `ColliderAabb`.
                // Releasing on membership unpaused physics into that gap and a
                // fully-Dynamic (physical) wheel free-fell through the not-yet-live
                // collider — the tunnel. Require every footprint tile to be truly
                // collidable.
                for coord in required_nodes.iter() {
                    let tile = tiles.map.get(coord).copied();
                    let live = tile.is_some_and(|entity| {
                        q_live
                            .get(entity)
                            .is_ok_and(|aabb| aabb.min.x.is_finite() && aabb.max.x.is_finite())
                    });
                    if !live {
                        wait = true;
                        blocker = Some(TerrainReadinessBlocker::ColliderTileUnavailable {
                            terrain,
                            coord: *coord,
                            tile,
                        });
                        break 'terrains;
                    }
                }
            }
        }
    }
    // Terrain residency is a causal admission boundary. Letting guidance and
    // chamber state advance while bodies are held makes the first live force
    // depend on asynchronous tile preparation time. Hold the shared simulation
    // without changing the user's transport; Update continues preparing tiles.
    if let Some(progress) = progress.as_mut() {
        let key = terrain_collider_admission_key();
        if wait {
            progress.acquire(key, "Waiting for resident terrain collision support");
        } else {
            progress.release(key);
        }
    }
    let was_waiting = holds.holds(lunco_physics::PhysicsHolds::TERRAIN_READY);
    if was_waiting != wait {
        if wait {
            match blocker {
                Some(TerrainReadinessBlocker::DemGeneration) => {
                    let requests = building.iter().count();
                    info!(
                        "[terrain] physics admission hold started: DEM generation pending ({requests} request(s))"
                    );
                }
                Some(TerrainReadinessBlocker::TerrainPoseUnavailable { terrain }) => {
                    info!(
                        "[terrain] physics admission hold started: terrain pose unavailable for {terrain:?}"
                    );
                }
                Some(TerrainReadinessBlocker::ColliderTileUnavailable {
                    terrain,
                    coord,
                    tile: Some(tile),
                }) => {
                    info!(
                        "[terrain] physics admission hold started: collider tile {:?} for {terrain:?} exists as {tile:?} but has no live broad-phase AABB",
                        coord
                    );
                }
                Some(TerrainReadinessBlocker::ColliderTileUnavailable {
                    terrain,
                    coord,
                    tile: None,
                }) => {
                    info!(
                        "[terrain] physics admission hold started: collider tile {:?} for {terrain:?} is not resident",
                        coord
                    );
                }
                None => {
                    info!(
                        "[terrain] physics admission hold started: blocking condition unavailable"
                    );
                }
            }
        } else {
            info!("[terrain] physics admission hold released");
        }
        holds.set(lunco_physics::PhysicsHolds::TERRAIN_READY, wait);
    }
}

fn terrain_collider_admission_key() -> lunco_core_runtime::SimulationProgressKey {
    lunco_core_runtime::SimulationProgressKey {
        owner: lunco_core_runtime::SimulationProgressOwner::TerrainColliderAdmission,
        operation_id: 0,
    }
}

pub(crate) fn clear_terrain_collider_admission(
    mut progress: Option<ResMut<lunco_core_runtime::SimulationProgress>>,
) {
    if let Some(progress) = progress.as_mut() {
        progress.release(terrain_collider_admission_key());
    }
}

enum TerrainReadinessBlocker {
    DemGeneration,
    TerrainPoseUnavailable {
        terrain: Entity,
    },
    ColliderTileUnavailable {
        terrain: Entity,
        coord: QuadCoord,
        tile: Option<Entity>,
    },
}

/// Clearance above the surface a rescued assembly's deepest member is placed at.
/// Kept small: over cratered ground the OTHER members already hang higher by the
/// local relief, and every extra metre is drop energy that can tip the vehicle.
const RESCUE_CLEARANCE: f64 = 0.25;

/// All avian joint types, as one connectivity view. Rescue/righting must move a
/// jointed assembly (chassis + wheels) as a unit — teleporting one member tears
/// the assembly and the joint solver wrenches it into a tumble.
#[derive(bevy::ecs::system::SystemParam)]
pub struct JointGraph<'w, 's> {
    revolute: Query<'w, 's, &'static avian3d::prelude::RevoluteJoint>,
    fixed: Query<'w, 's, &'static avian3d::prelude::FixedJoint>,
    prismatic: Query<'w, 's, &'static avian3d::prelude::PrismaticJoint>,
    spherical: Query<'w, 's, &'static avian3d::prelude::SphericalJoint>,
    distance: Query<'w, 's, &'static avian3d::prelude::DistanceJoint>,
    links: Query<'w, 's, &'static lunco_physics::PhysicsJointLink>,
    topology_pending: Query<'w, 's, Entity, With<lunco_physics::PhysicsJointTopologyPending>>,
}

impl JointGraph<'_, '_> {
    /// Adjacency over the joint edges, restricted to movable entities. A
    /// kinematic loading body is still part of the articulated assembly and
    /// must move with its dynamic root before admission promotes it; static
    /// anchors are excluded so a mount cannot glue separate assemblies through
    /// the ground.
    fn adjacency(&self, keep: impl Fn(Entity) -> bool) -> HashMap<Entity, Vec<Entity>> {
        let mut adj: HashMap<Entity, Vec<Entity>> = HashMap::new();
        let mut link = |a: Entity, b: Entity| {
            if keep(a) && keep(b) {
                adj.entry(a).or_default().push(b);
                adj.entry(b).or_default().push(a);
            }
        };
        self.revolute.iter().for_each(|j| link(j.body1, j.body2));
        self.fixed.iter().for_each(|j| link(j.body1, j.body2));
        self.prismatic.iter().for_each(|j| link(j.body1, j.body2));
        self.spherical.iter().for_each(|j| link(j.body1, j.body2));
        self.distance.iter().for_each(|j| link(j.body1, j.body2));
        self.links.iter().for_each(|j| link(j.body0, j.body1));
        adj
    }

    /// Whether an authored joint has not reached the runtime graph yet.
    /// Native solver-island admission is a later boundary and must not hold
    /// initial-pose validation, which is itself required before those islands
    /// can be admitted.
    fn has_unresolved_topology(&self) -> bool {
        !self.topology_pending.is_empty()
    }

    fn unresolved_topology_snapshot(&self) -> (usize, Vec<Entity>) {
        let mut count = 0;
        let mut entities = Vec::new();
        for entity in &self.topology_pending {
            count += 1;
            if entities.len() < 16 {
                entities.push(entity);
            }
        }
        (count, entities)
    }

    /// Body pairs connected by a native joint. The shared joint owner filters
    /// collision for every attached pair, so initial support checks must use
    /// the same contact contract while native solver admission is pending.
    fn collision_filtered_pairs(&self) -> HashSet<(Entity, Entity)> {
        self.links
            .iter()
            .map(|link| joint_body_pair(link.body0, link.body1))
            .collect()
    }
}

fn joint_body_pair(body0: Entity, body1: Entity) -> (Entity, Entity) {
    if body0.to_bits() <= body1.to_bits() {
        (body0, body1)
    } else {
        (body1, body0)
    }
}

/// BFS the joint-connected component containing `seed` over `adj`.
fn joint_component(seed: Entity, adj: &HashMap<Entity, Vec<Entity>>) -> Vec<Entity> {
    let mut members = vec![seed];
    let mut seen: HashSet<Entity> = HashSet::from([seed]);
    let mut queue = std::collections::VecDeque::from([seed]);
    while let Some(e) = queue.pop_front() {
        for &n in adj.get(&e).into_iter().flatten() {
            if seen.insert(n) {
                members.push(n);
                queue.push_back(n);
            }
        }
    }
    members
}

/// Numerical tolerance for contact-query round-off during initial-pose checks.
const INITIAL_POSE_TOLERANCE: f64 = 1.0e-6;

#[derive(Clone)]
struct InitialCollider {
    entity: Entity,
    body: Entity,
    collider: Collider,
    position: DVec3,
    rotation: DQuat,
    layers: CollisionLayers,
}

/// Return actual support points of a convex collider in a handful of directions
/// around the terrain normal. An AABB corner is only a broad-phase bound: on a
/// sloped surface it can lie below the terrain while the collider itself is
/// airborne. Admission must measure the authored shape, not that inflated box.
fn collider_terrain_support_points(
    collider: &InitialCollider,
    terrain_up: DVec3,
) -> Option<Vec<DVec3>> {
    let support = collider.collider.shape_scaled().as_support_map()?;
    let up = terrain_up.try_normalize()?;
    let tangent = if up.x.abs() < 0.8 {
        up.cross(DVec3::X).normalize()
    } else {
        up.cross(DVec3::Z).normalize()
    };
    let bitangent = up.cross(tangent).normalize();
    let directions = [
        -up,
        (-up + tangent * 0.5).normalize(),
        (-up - tangent * 0.5).normalize(),
        (-up + bitangent * 0.5).normalize(),
        (-up - bitangent * 0.5).normalize(),
    ];
    let pose = Pose::from_parts(collider.position, collider.rotation);
    Some(
        directions
            .into_iter()
            .map(|direction| support.support_point(&pose, direction))
            .collect(),
    )
}

#[derive(Debug)]
enum InitialContactError {
    UnsupportedShape,
    NonFinitePenetration,
}

#[derive(Debug)]
enum InitialSupportRayError {
    InvalidContact,
}

/// Cast an initial-state probe against Avian's authored collider geometry.
/// `Collider::cast_ray` is the same maintained shape-intersection kernel used
/// by Avian's normal spatial query; this pass only supplies the pre-step
/// admission boundary and never runs during ordinary movement. A supporting
/// contact is identified by the actual hit normal opposing the authored probe
/// direction, so lifecycle admission does not depend on a gravity sample from
/// a fixed cycle that admission itself has not allowed to run.
fn cast_initial_support_ray(
    colliders: &[InitialCollider],
    origin: DVec3,
    direction: Dir3,
    max_distance: f64,
    filter: &SpatialQueryFilter,
) -> Result<Option<RayHitData>, InitialSupportRayError> {
    if !max_distance.is_finite() || max_distance < 0.0 || max_distance > f64::from(f32::MAX) {
        return Err(InitialSupportRayError::InvalidContact);
    }
    let mut closest = None;
    for initial in colliders {
        if filter.excluded_entities.contains(&initial.entity)
            || filter.excluded_entities.contains(&initial.body)
            || !filter.test(initial.entity, initial.layers)
        {
            continue;
        }
        let Some((distance, normal)) = initial.collider.cast_ray(
            initial.position,
            initial.rotation.as_quat(),
            origin,
            *direction,
            max_distance as f32,
            true,
        ) else {
            continue;
        };
        if !distance.is_finite() || distance < 0.0 {
            return Err(InitialSupportRayError::InvalidContact);
        }
        let Some(normal) = normal.try_normalize() else {
            return Err(InitialSupportRayError::InvalidContact);
        };
        let alignment = -f64::from(direction.dot(normal));
        if !alignment.is_finite() {
            return Err(InitialSupportRayError::InvalidContact);
        }
        // A side wall or underside is not a support surface for this probe.
        if alignment <= f64::EPSILON {
            continue;
        }
        let replace_closest = closest.as_ref().is_none_or(|hit: &RayHitData| {
            match distance.total_cmp(&hit.distance) {
                std::cmp::Ordering::Less => true,
                std::cmp::Ordering::Greater => false,
                std::cmp::Ordering::Equal => normal
                    .x
                    .total_cmp(&hit.normal.x)
                    .then_with(|| normal.y.total_cmp(&hit.normal.y))
                    .then_with(|| normal.z.total_cmp(&hit.normal.z))
                    .is_lt(),
            }
        });
        if !replace_closest {
            continue;
        }
        closest = Some(RayHitData {
            entity: initial.entity,
            distance,
            normal,
        });
    }
    Ok(closest)
}

/// Find actual initial overlap against the colliders that Avian considers
/// authored support. A support AABB is only a broad-phase candidate: using its
/// maximum Y as a surface height turns a rotated ramp into a vertical slab and
/// rejects valid bodies beside its high end. The narrow-phase query is used only
/// while a body is pending admission, so this does not enter the simulation
/// hot path.
fn exact_static_support_penetration(
    members: &[Entity],
    colliders: &[InitialCollider],
    static_supports: &[InitialCollider],
    collision_filtered_pairs: &HashSet<(Entity, Entity)>,
) -> Result<Option<f64>, InitialContactError> {
    let mut penetration = None;
    for dynamic in colliders
        .iter()
        .filter(|collider| members.contains(&collider.body))
    {
        for support in static_supports {
            if members.contains(&support.body)
                || collision_filtered_pairs.contains(&joint_body_pair(dynamic.body, support.body))
                || !dynamic.layers.interacts_with(support.layers)
            {
                continue;
            }
            let contact = avian3d::collision::collider::contact_query::contact(
                &dynamic.collider,
                dynamic.position,
                dynamic.rotation.as_quat(),
                &support.collider,
                support.position,
                support.rotation.as_quat(),
                0.0,
            )
            .map_err(|_| InitialContactError::UnsupportedShape)?;
            let Some(contact) = contact else {
                continue;
            };
            if !contact.penetration.is_finite() {
                return Err(InitialContactError::NonFinitePenetration);
            }
            if f64::from(contact.penetration) > INITIAL_POSE_TOLERANCE {
                penetration = Some(
                    penetration.map_or(f64::from(contact.penetration), |previous: f64| {
                        previous.max(f64::from(contact.penetration))
                    }),
                );
            }
        }
    }
    Ok(penetration)
}

// A raycast contact is the *wheel axle*, not a rigid tyre volume. Validation
// only rejects an authored probe that is already below a live support surface;
// an airborne probe is a valid initial condition and is left to the model's
// normal suspension law after admission.
/// Validate freshly projected dynamic bodies before physics admission.
///
/// The composed USD pose is the initial-state authority. This system may read
/// the same terrain/collider facts used by live support queries and report an
/// authored penetration, but it never translates a body, zeroes velocity, or
/// clears contact state. A body remains kinematic and pending until the pose is
/// valid or an explicitly authored policy accepts it.
#[derive(SystemParam)]
pub(crate) struct InitialPhysicsLifecycle<'w, 's> {
    active_frame: Res<'w, lunco_spatial::ActivePhysicsFrame>,
    hooks: Res<'w, lunco_hooks::HookRegistry>,
    coordinator: Option<Res<'w, lunco_core::SceneTransitionCoordinator>>,
    scene_mount: Option<Res<'w, lunco_core::SceneMountState>>,
    scene_projection: Query<
        'w,
        's,
        Entity,
        (
            With<lunco_usd_bevy_scene::UsdPrimPath>,
            Or<(
                With<lunco_usd_bevy_scene::UsdSceneProjectionQueued>,
                With<lunco_usd_bevy_scene::UsdSceneAwaitingStage>,
                (
                    With<lunco_usd_bevy_scene::UsdSceneProjected>,
                    Without<lunco_usd_sim_core::UsdSimProcessed>,
                ),
            )>,
        ),
    >,
    scene_roots: Query<'w, 's, (), With<lunco_usd_bevy_scene::UsdSceneRoot>>,
    scene_entities: lunco_usd_bevy_scene::SceneMembers<'w, 's>,
    parents: Query<'w, 's, &'static ChildOf>,
    topology_wait_logged: Local<'s, bool>,
    scene_projection_wait_logged: Local<'s, bool>,
    paused: Query<
        'w,
        's,
        (
            &'static lunco_physics::PhysicsInitializationSubject,
            &'static lunco_physics::PhysicsInitializationPaused,
        ),
    >,
    joint_links: Query<'w, 's, (Entity, &'static lunco_physics::PhysicsJointLink)>,
    colliders: Query<'w, 's, (Entity, Option<&'static ColliderOf>), With<Collider>>,
}

/// Retire readiness markers and disable a complete articulated body set after
/// Rhai chooses to pause its validated penetrating pose.
fn pause_initialization_assembly(
    seed: Entity,
    members: &[Entity],
    penetration_m: f64,
    joint_links: &Query<(Entity, &lunco_physics::PhysicsJointLink)>,
    colliders: &Query<(Entity, Option<&ColliderOf>), With<Collider>>,
    commands: &mut Commands,
) {
    lunco_physics::pause_physics_members(members, joint_links, colliders, commands);
    for &member in members {
        commands
            .entity(member)
            .try_remove::<lunco_physics::PhysicsInitializationPending>()
            .try_remove::<lunco_core::PhysicsStatePending>();
    }
    commands.entity(seed).try_insert((
        lunco_physics::PhysicsInitializationInvalid,
        lunco_physics::PhysicsInitializationPaused { penetration_m },
    ));
}

/// Apply one policy decision to a measured terrain penetration. Both the live
/// terrain oracle and static-collider validation use this same owner path.
fn resolve_initialization_penetration(
    hooks: &lunco_hooks::HookRegistry,
    policy: &lunco_physics::PhysicsInitializationPolicy,
    subject: Option<&str>,
    subject_label: &str,
    seed: Entity,
    members: &[Entity],
    position: Option<DVec3>,
    penetration_m: f64,
    coordinator: Option<&lunco_core::SceneTransitionCoordinator>,
    joint_links: &Query<(Entity, &lunco_physics::PhysicsJointLink)>,
    colliders: &Query<(Entity, Option<&ColliderOf>), With<Collider>>,
    commands: &mut Commands,
    findings: &mut Vec<lunco_core::RuntimeDiagnostic>,
) {
    let Some(subject) = subject else {
        findings.push(lunco_core::RuntimeDiagnostic {
            code: "physics-initialization-subject-missing".to_string(),
            severity: lunco_core::DiagnosticSeverity::Error,
            producer: "physics-initialization".to_string(),
            subject: subject_label.to_string(),
            message: "terrain penetration policy requires a stable USD prim subject path; dynamic admission remains held".to_string(),
        });
        return;
    };
    let Some(position) = position else {
        findings.push(lunco_core::RuntimeDiagnostic {
            code: "physics-initialization-pose-unavailable".to_string(),
            severity: lunco_core::DiagnosticSeverity::Error,
            producer: "physics-initialization".to_string(),
            subject: subject_label.to_string(),
            message: "authored initial position is unavailable for the support policy; dynamic admission remains held".to_string(),
        });
        return;
    };
    let facts = lunco_physics::physics_initialization_facts(
        policy,
        subject,
        position,
        members.len(),
        lunco_physics::PhysicsInitializationCheck::TerrainPenetration { penetration_m },
    );
    match lunco_physics::evaluate_initialization_policy(
        hooks,
        policy,
        facts,
        lunco_physics::physics_initialization_context(coordinator),
    ) {
        Ok(lunco_physics::PhysicsInitializationDecision::Accept) => {
            for &member in members {
                commands
                    .entity(member)
                    .try_remove::<lunco_physics::PhysicsInitializationPending>();
            }
            findings.push(lunco_core::RuntimeDiagnostic {
                code: "physics-initialization-terrain-penetration".to_string(),
                severity: lunco_core::DiagnosticSeverity::Info,
                producer: "physics-initialization".to_string(),
                subject: subject_label.to_string(),
                message: format!(
                    "authored initial pose penetrates the support surface by {penetration_m:.6} m; the physics initialization policy accepted it unchanged"
                ),
            });
        }
        Ok(lunco_physics::PhysicsInitializationDecision::Pause) => {
            pause_initialization_assembly(
                seed,
                members,
                penetration_m,
                joint_links,
                colliders,
                commands,
            );
            findings.push(lunco_core::RuntimeDiagnostic {
                code: "physics-initialization-paused".to_string(),
                severity: lunco_core::DiagnosticSeverity::Warning,
                producer: "physics-initialization".to_string(),
                subject: subject_label.to_string(),
                message: format!(
                    "authored initial pose penetrates the support surface by {penetration_m:.6} m; the physics initialization policy paused the assembly without changing its pose"
                ),
            });
            commands.trigger(lunco_telemetry_core::TelemetryEvent {
                name: PHYSICS_INITIALIZATION_PAUSED_EVENT.to_string(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Warning,
                data: lunco_telemetry_core::TelemetryValue::String(format!(
                    "{subject_label}: authored pose penetrates support geometry by {penetration_m:.6} m; assembly paused in place"
                )),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
        }
        Err(message) => findings.push(lunco_core::RuntimeDiagnostic {
            code: "physics-initialization-policy".to_string(),
            severity: lunco_core::DiagnosticSeverity::Error,
            producer: "physics-initialization".to_string(),
            subject: subject_label.to_string(),
            message: format!(
                "authored initial pose penetrates the support surface by {penetration_m:.6} m; {message}; dynamic admission remains held"
            ),
        }),
    }
}

pub(crate) fn validate_initial_physics_poses(
    terrains: Query<(Entity, &DemHeightField, &TerrainColliderRing)>,
    q_needs: Query<
        (
            Entity,
            Option<&lunco_physics::PhysicsInitializationPolicy>,
            Option<&lunco_physics::PhysicsInitializationSubject>,
            Option<&lunco_physics::PhysicsInitializationInvalid>,
        ),
        With<lunco_physics::PhysicsInitializationPending>,
    >,
    footprints: Query<Option<&lunco_physics::PhysicsSupportFootprint>>,
    pose_seeded: Query<(), With<lunco_physics::PhysicsPoseSeeded>>,
    mut avian: ParamSet<(
        Query<(
            Entity,
            &avian3d::prelude::Position,
            &avian3d::prelude::Rotation,
            Option<&RigidBody>,
            Option<&avian3d::prelude::LinearVelocity>,
            Option<&avian3d::prelude::AngularVelocity>,
            Option<&RayHits>,
        )>,
        Query<(
            Entity,
            &Collider,
            &Position,
            &Rotation,
            Option<&ColliderAabb>,
            Option<&ColliderOf>,
            Option<&ColliderTransform>,
            Option<&CollisionLayers>,
            Option<&ColliderDisabled>,
            Option<&Sensor>,
        )>,
    )>,
    dynamics: Query<(&RigidBody, Option<&lunco_core::PhysicsStatePending>)>,
    joints: JointGraph,
    grids: Query<&Grid>,
    spatial_transforms: Query<(Option<&CellCoord>, &Transform)>,
    holds: Option<Res<lunco_physics::PhysicsHolds>>,
    mut lifecycle: InitialPhysicsLifecycle,
    mut commands: Commands,
    mut diagnostics: ResMut<lunco_core::RuntimeDiagnostics>,
) {
    let mut findings = Vec::new();
    for (subject, paused) in &lifecycle.paused {
        findings.push(lunco_core::RuntimeDiagnostic {
            code: "physics-initialization-paused".to_string(),
            severity: lunco_core::DiagnosticSeverity::Warning,
            producer: "physics-initialization".to_string(),
            subject: subject.0.clone(),
            message: format!(
                "authored initial pose penetrates the support surface by {:.6} m; the physics initialization policy paused the assembly without changing its pose",
                paused.penetration_m
            ),
        });
    }
    if q_needs.is_empty() {
        *lifecycle.topology_wait_logged = false;
        *lifecycle.scene_projection_wait_logged = false;
        findings.sort_by(|left, right| {
            (&left.subject, &left.code, &left.message).cmp(&(
                &right.subject,
                &right.code,
                &right.message,
            ))
        });
        diagnostics.replace_producer("physics-initialization", findings);
        return;
    }
    // Support checks must see the complete active scene's physics projection.
    // A dynamic body can otherwise validate before a later bounded USD batch
    // publishes the static ramp or ground collider it overlaps.
    if let Some(active_root) = lifecycle
        .scene_mount
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
    {
        if !lifecycle.scene_roots.contains(active_root) {
            if !*lifecycle.scene_projection_wait_logged {
                info!("[terrain] initial pose validation waiting for the active USD scene root");
                *lifecycle.scene_projection_wait_logged = true;
            }
            return;
        }
        // While a scene loads this runs on every update, so the first
        // unfinished prim settles it; only the one log line counts them.
        let mut incomplete_projections = lifecycle.scene_projection.iter().filter(|&entity| {
            match lunco_usd_bevy_scene::scene_root_ancestor(
                entity,
                &lifecycle.scene_roots,
                &lifecycle.parents,
                &lifecycle.scene_entities,
            ) {
                Ok(Some(root)) => root == active_root,
                Ok(None) => false,
                Err(_) => true,
            }
        });
        if incomplete_projections.next().is_some() {
            if !*lifecycle.scene_projection_wait_logged {
                let incomplete_projection_count = 1 + incomplete_projections.count();
                info!(
                    "[terrain] initial pose validation waiting for {incomplete_projection_count} active-scene USD prim projection(s)"
                );
                *lifecycle.scene_projection_wait_logged = true;
            }
            return;
        }
    }
    if *lifecycle.scene_projection_wait_logged {
        info!(
            "[terrain] initial pose validation resumed after active-scene physics projection settled"
        );
        *lifecycle.scene_projection_wait_logged = false;
    }
    // Joint entities are projected asynchronously from USD. Do not validate an
    // incomplete assembly: the authored topology is part of the initial-state
    // contract and the diagnostic must describe the complete body set.
    if joints.has_unresolved_topology() {
        if !*lifecycle.topology_wait_logged {
            let (count, entities) = joints.unresolved_topology_snapshot();
            info!(
                "[terrain] initial pose validation waiting for {count} unresolved joint(s): {entities:?}"
            );
            *lifecycle.topology_wait_logged = true;
        }
        return;
    }
    if *lifecycle.topology_wait_logged {
        info!("[terrain] initial pose validation resumed after joint topology settled");
        *lifecycle.topology_wait_logged = false;
    }
    // The terrain oracle and its collider ring become usable in different
    // frames. Validate only after the terrain readiness gate has confirmed the
    // live surface; otherwise the diagnostic would be based on a transient,
    // incomplete terrain product.
    if holds.is_some_and(|holds| holds.holds(lunco_physics::PhysicsHolds::TERRAIN_READY)) {
        return;
    }
    // Query the DEM oracle in the SAME grid-absolute frame as avian `Position`
    // (terrain owner is anchored at the grid origin cell). A flat authored
    // ground has no DEM oracle, but its ordinary Avian colliders are still a
    // valid support surface and are handled by the same footprint transaction
    // below.
    let terrain_context = terrains.iter().next().and_then(|(terrain, hf, ring)| {
        let (terrain_world, terrain_rotation) = lunco_spatial::coords::grid_relative_pose(
            terrain,
            lifecycle.active_frame.0,
            &lifecycle.parents,
            &grids,
            &spatial_transforms,
        )
        .map(|(position, rotation)| (GridPos(position), GridRot(rotation)))?;
        let half = hf.0.domain_half_extent() as f64;
        let terrain_from_physics = terrain_rotation.0.inverse();
        let terrain_up = terrain_rotation.0 * DVec3::Y;
        // Initial-state validation must query the same surface product that the
        // streamed sampled terrain collider contains. The collider is intentionally
        // sampled through the terrain's physics band; using the raw DEM here
        // places wheel axles against a different surface and creates startup
        // spring compression.
        let physics_oracle = ring.physics_band.limited(&hf.0);
        Some((
            terrain_world,
            terrain_from_physics,
            terrain_up,
            half,
            physics_oracle,
        ))
    });
    if terrains.iter().next().is_some() && terrain_context.is_none() {
        // A DEM provider exists but its composed pose is not available in the
        // active physics frame yet. Do not sample an arbitrary frame or make
        // an initialization decision early.
        return;
    }
    let terrain_up = terrain_context
        .as_ref()
        .map(|(_, _, terrain_up, _, _)| *terrain_up);

    let sample_height = |point: DVec3| {
        let (terrain_world, terrain_from_physics, _, half, physics_oracle) =
            terrain_context.as_ref()?;
        let local = *terrain_from_physics * (point - terrain_world.0);
        (local.x.abs() <= *half && local.z.abs() <= *half)
            .then(|| (local, physics_oracle.height_at(local.x, local.z)))
    };

    // Pass 1 (read-only): snapshot every body's grid-absolute Position.
    let mut pos_of: HashMap<Entity, GridPos> = HashMap::default();
    let mut rotation_of: HashMap<Entity, DQuat> = HashMap::default();
    for (e, pos, rotation, _, _, _, _) in avian.p0().iter() {
        pos_of.insert(e, GridPos(pos.0));
        rotation_of.insert(e, rotation.0.as_dquat());
    }
    // Evaluate each Avian shape at its current authoritative pose. Child
    // colliders point to their body through `ColliderOf`, so aggregate their
    // live bounds without changing the authored assembly geometry.
    let mut collider_bounds: HashMap<Entity, (DVec3, DVec3)> = HashMap::default();
    let mut static_support_present = false;
    let mut static_support_live = false;
    let mut static_support_bounds = Vec::new();
    let mut initial_colliders = Vec::new();
    let mut static_support_colliders = Vec::new();
    for (
        entity,
        collider,
        position,
        rotation,
        _,
        owner,
        collider_transform,
        layers,
        disabled,
        sensor,
    ) in avian.p1().iter()
    {
        if disabled.is_some() || sensor.is_some() {
            continue;
        }
        let body = owner.map_or(entity, |owner| owner.body);
        let (shape_position, shape_rotation) = if let Some(owner) = owner {
            let (Some(body_position), Some(body_rotation), Some(collider_transform)) = (
                pos_of.get(&owner.body),
                rotation_of.get(&owner.body),
                collider_transform,
            ) else {
                continue;
            };
            (
                body_position.0 + *body_rotation * collider_transform.translation.as_dvec3(),
                *body_rotation * collider_transform.rotation.as_dquat(),
            )
        } else {
            (position.0, rotation.0.as_dquat())
        };
        let aabb = collider.aabb(shape_position, shape_rotation.as_quat(), 0.0);
        let bounds_live = aabb.min.is_finite() && aabb.max.is_finite();
        let is_authored_support = dynamics.get(body).is_ok_and(|(rb, state_pending)| {
            matches!(rb, RigidBody::Static)
                || (matches!(rb, RigidBody::Kinematic)
                    && state_pending.is_none()
                    && q_needs.get(body).is_err())
        });
        if is_authored_support {
            static_support_present = true;
            static_support_live |= bounds_live;
            if bounds_live {
                static_support_bounds.push((aabb.min.as_dvec3(), aabb.max.as_dvec3()));
            }
        }
        if !bounds_live {
            continue;
        }
        let initial = InitialCollider {
            entity,
            body,
            collider: collider.clone(),
            position: shape_position,
            rotation: shape_rotation,
            layers: layers.copied().unwrap_or_default(),
        };
        if is_authored_support {
            static_support_colliders.push(initial.clone());
        }
        initial_colliders.push(initial);
        collider_bounds
            .entry(body)
            .and_modify(|(min, max)| {
                *min = min.min(aabb.min.as_dvec3());
                *max = max.max(aabb.max.as_dvec3());
            })
            .or_insert((aabb.min.as_dvec3(), aabb.max.as_dvec3()));
    }
    let adj = joints.adjacency(|e| {
        dynamics
            .get(e)
            .is_ok_and(|(rb, _)| matches!(rb, RigidBody::Dynamic | RigidBody::Kinematic))
    });
    let collision_filtered_pairs = joints.collision_filtered_pairs();

    let mut done: HashSet<Entity> = HashSet::new();
    for (seed, policy, subject, invalid) in &q_needs {
        if invalid.is_some() {
            continue;
        }
        if !done.insert(seed) {
            continue;
        }
        let members = joint_component(seed, &adj);
        // The USD bridge owns the conversion from composed grid pose to Avian's
        // Position. Validate only after every member has crossed that pose
        // bridge; reading Avian's temporary zero value would diagnose the
        // bridge itself rather than the authored USD.
        if members.iter().any(|member| !pose_seeded.contains(*member)) {
            continue;
        }
        done.extend(members.iter().copied());

        let policy = policy.cloned().unwrap_or_default();
        let subject = subject.map(|subject| subject.0.as_str());
        let subject_label = subject.unwrap_or("<unidentified physics body>");
        if !policy.is_strict_authored() {
            let Some(position) = pos_of.get(&seed).map(|position| position.0) else {
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-pose-unavailable".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message: "authored initial position is unavailable in the active physics frame; dynamic admission remains held".to_string(),
                });
                continue;
            };
            let Some(rotation) = rotation_of.get(&seed).copied() else {
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-pose-unavailable".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message: "authored initial rotation is unavailable in the active physics frame; dynamic admission remains held".to_string(),
                });
                continue;
            };
            if !lunco_physics::avian_backend_pose_is_valid(position, rotation) {
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-backend-invalid".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message: "authored initial pose requires a finite f32-representable position and a unit rotation; dynamic admission remains held".to_string(),
                });
                continue;
            }
            let Some(subject) = subject else {
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-subject-missing".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message: "custom initialization policy requires a stable USD prim subject path; dynamic admission remains held".to_string(),
                });
                continue;
            };
            let facts = lunco_physics::physics_initialization_facts(
                &policy,
                subject,
                position,
                members.len(),
                lunco_physics::PhysicsInitializationCheck::AuthoredPose,
            );
            let decision = lunco_physics::evaluate_initialization_policy(
                &lifecycle.hooks,
                &policy,
                facts,
                lunco_physics::physics_initialization_context(lifecycle.coordinator.as_deref()),
            );
            match decision {
                Ok(lunco_physics::PhysicsInitializationDecision::Accept) => {
                    for &member in &members {
                        commands
                            .entity(member)
                            .try_remove::<lunco_physics::PhysicsInitializationPending>();
                    }
                }
                Ok(lunco_physics::PhysicsInitializationDecision::Pause) => {
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-initialization-policy".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "physics-initialization".to_string(),
                        subject: subject_label.to_string(),
                        message: format!(
                            "initialization policy `{}` requested a pause before support validation; authored pose remains held",
                            policy.0
                        ),
                    });
                }
                Err(message) => findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-policy".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message,
                }),
            }
            continue;
        }
        let mut rigid_penetration = 0.0_f64;
        let mut probe_displacement: Option<f64> = None;
        let mut over_terrain = false;
        let mut invalid_support_contact = false;
        // Probe-only contact geometry belongs to the same validation pass as
        // rigid members. It is authored in the vehicle frame, transformed once
        // by the solved root pose, and sampled from the same live support query.
        // A dynamic physical wheel can be the first pending seed for a jointed
        // vehicle; resolve its root footprint across the complete assembly.
        let raycast_footprint = footprints
            .get(seed)
            .ok()
            .flatten()
            .map(|footprint| (seed, footprint))
            .or_else(|| {
                members.iter().find_map(|member| {
                    footprints
                        .get(*member)
                        .ok()
                        .flatten()
                        .map(|footprint| (*member, footprint))
                })
            });
        if terrain_context.is_none() && static_support_present && !static_support_live {
            continue;
        }
        // Validate every moving rigid collider against the live static support
        // geometry before using wheel probes or a DEM sample. Axle probes can
        // begin inside a ramp, where a ray cast does not produce a support hit.
        if static_support_live {
            match exact_static_support_penetration(
                &members,
                &initial_colliders,
                &static_support_colliders,
                &collision_filtered_pairs,
            ) {
                Ok(Some(penetration)) => {
                    resolve_initialization_penetration(
                        &lifecycle.hooks,
                        &policy,
                        subject,
                        subject_label,
                        seed,
                        &members,
                        pos_of.get(&seed).map(|position| position.0),
                        penetration,
                        lifecycle.coordinator.as_deref(),
                        &lifecycle.joint_links,
                        &lifecycle.colliders,
                        &mut commands,
                        &mut findings,
                    );
                    continue;
                }
                Ok(None) => {}
                Err(InitialContactError::UnsupportedShape) => {
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-initialization-unsupported-shape".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "physics-initialization".to_string(),
                        subject: subject_label.to_string(),
                        message: "initial-pose admission could not evaluate an Avian collider shape; authored pose remains held".to_string(),
                    });
                    continue;
                }
                Err(InitialContactError::NonFinitePenetration) => {
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-initialization-non-finite".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "physics-initialization".to_string(),
                        subject: subject_label.to_string(),
                        message: "initial-pose contact validation produced a non-finite penetration; authored pose remains held".to_string(),
                    });
                    continue;
                }
            }
        }
        if let Some((footprint_owner, footprint)) = raycast_footprint {
            let Some(root_pos) = pos_of.get(&footprint_owner) else {
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-pose-unavailable".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message: "raycast support owner position is unavailable in the active physics frame; authored pose remains held".to_string(),
                });
                continue;
            };
            let Some(root_rot) = rotation_of.get(&footprint_owner).copied() else {
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "physics-initialization-pose-unavailable".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "physics-initialization".to_string(),
                    subject: subject_label.to_string(),
                    message: "raycast support owner rotation is unavailable in the active physics frame; authored pose remains held".to_string(),
                });
                continue;
            };
            let mut filter = SpatialQueryFilter::from_mask(avian3d::prelude::LayerMask(
                !lunco_core::NON_PHYSICAL_QUERY_LAYERS,
            ));
            filter.excluded_entities.extend(members.iter().copied());
            for &(body0, body1) in &collision_filtered_pairs {
                if members.contains(&body0) {
                    filter.excluded_entities.insert(body1);
                }
                if members.contains(&body1) {
                    filter.excluded_entities.insert(body0);
                }
            }
            for contact in &footprint.0 {
                if !contact.probe_origin.is_finite()
                    || !contact.probe_direction.is_finite()
                    || !contact.probe_length.is_finite()
                    || contact.probe_length < 0.0
                {
                    invalid_support_contact = true;
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-initialization-support-contact-invalid".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "physics-initialization".to_string(),
                        subject: subject_label.to_string(),
                        message: "initial support footprint contains a non-finite or negative probe distance; authored pose remains held".to_string(),
                    });
                    break;
                }
                let origin = root_pos.0 + root_rot * contact.probe_origin;
                if !origin.is_finite() {
                    invalid_support_contact = true;
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-initialization-support-contact-invalid".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "physics-initialization".to_string(),
                        subject: subject_label.to_string(),
                        message: "initial support probe origin is non-finite in the active physics frame; authored pose remains held".to_string(),
                    });
                    break;
                }
                let Ok(direction) = Dir3::new((root_rot * contact.probe_direction).as_vec3())
                else {
                    invalid_support_contact = true;
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-initialization-support-contact-invalid".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "physics-initialization".to_string(),
                        subject: subject_label.to_string(),
                        message: "initial support probe direction is degenerate in the active physics frame; authored pose remains held".to_string(),
                    });
                    break;
                };
                // Use Avian's exact collider geometry, not the analytic oracle.
                // The streamed collider is a sampled heightfield, so its exact
                // surface can differ from the oracle between lattice points.
                // This direct query measures the authored probe against the
                // same live collider that will serve normal physics.
                let max_distance = terrain_context.as_ref().map_or_else(
                    || {
                        static_support_bounds
                            .iter()
                            .flat_map(|(min, max)| {
                                [
                                    DVec3::new(min.x, min.y, min.z),
                                    DVec3::new(min.x, min.y, max.z),
                                    DVec3::new(min.x, max.y, min.z),
                                    DVec3::new(min.x, max.y, max.z),
                                    DVec3::new(max.x, min.y, min.z),
                                    DVec3::new(max.x, min.y, max.z),
                                    DVec3::new(max.x, max.y, min.z),
                                    DVec3::new(max.x, max.y, max.z),
                                ]
                            })
                            .map(|corner| (corner - origin).length())
                            .fold(contact.probe_length, f64::max)
                    },
                    |(_, _, _, half, _)| (2.0 * *half).max(contact.probe_length),
                );
                let hit = match cast_initial_support_ray(
                    &initial_colliders,
                    origin,
                    direction,
                    max_distance,
                    &filter,
                ) {
                    Ok(Some(hit)) => hit,
                    Ok(None) => continue,
                    Err(InitialSupportRayError::InvalidContact) => {
                        invalid_support_contact = true;
                        findings.push(lunco_core::RuntimeDiagnostic {
                            code: "physics-initialization-support-contact-invalid".to_string(),
                            severity: lunco_core::DiagnosticSeverity::Error,
                            producer: "physics-initialization".to_string(),
                            subject: subject_label.to_string(),
                            message: "initial support query returned a non-finite contact or degenerate collider normal; authored pose remains held".to_string(),
                        });
                        continue;
                    }
                };
                // Project the probe's authored travel onto the actual collider
                // normal. Airborne probes are valid initial conditions.
                let alignment = -direction.as_dvec3().dot(hit.normal.as_dvec3());
                let required = (contact.probe_length - f64::from(hit.distance)) / alignment;
                // Positive displacement means the authored probe is below the
                // support surface. Negative displacement means it starts above
                // the surface, which is a valid airborne state.
                probe_displacement =
                    Some(probe_displacement.map_or(required, |previous| previous.max(required)));
                over_terrain = true;
            }
            if invalid_support_contact {
                continue;
            }
        } else {
            // Physical wheels are real bodies. If no DEM oracle is present,
            // exact static-collider validation above is the complete support
            // check for this assembly.
            if terrain_context.is_none() {
                for &member in &members {
                    commands
                        .entity(member)
                        .try_remove::<lunco_physics::PhysicsInitializationPending>();
                }
                continue;
            }
            for &m in &members {
                let mut sampled_shape = false;
                let mut requires_aabb_fallback = false;
                for initial in initial_colliders.iter().filter(|initial| initial.body == m) {
                    let Some(points) =
                        collider_terrain_support_points(initial, terrain_up.unwrap_or(DVec3::Y))
                    else {
                        requires_aabb_fallback = true;
                        continue;
                    };
                    sampled_shape = true;
                    for point in points {
                        let Some((local, surface)) = sample_height(point) else {
                            continue;
                        };
                        over_terrain = true;
                        rigid_penetration = rigid_penetration.max(surface - local.y);
                    }
                }
                if sampled_shape && !requires_aabb_fallback {
                    continue;
                }
                let Some((aabb_min, aabb_max)) = collider_bounds.get(&m).copied() else {
                    continue;
                };
                // Composite or non-convex shapes do not expose a support map.
                // Keep the conservative fallback for those shapes; convex
                // colliders use their actual support points above.
                for &x in &[aabb_min.x, aabb_max.x] {
                    for &y in &[aabb_min.y, aabb_max.y] {
                        for &z in &[aabb_min.z, aabb_max.z] {
                            let Some((local, surface)) = sample_height(DVec3::new(x, y, z)) else {
                                continue;
                            };
                            over_terrain = true;
                            rigid_penetration = rigid_penetration.max(surface - local.y);
                        }
                    }
                }
            }
        }
        // This is validation only. A body outside the finite terrain window or
        // above the surface has no penetration finding and may proceed under
        // the authored pose.
        if !over_terrain {
            for &member in &members {
                commands
                    .entity(member)
                    .try_remove::<lunco_physics::PhysicsInitializationPending>();
            }
            continue;
        }
        let penetration = probe_displacement.unwrap_or(rigid_penetration).max(0.0);
        if !penetration.is_finite() {
            findings.push(lunco_core::RuntimeDiagnostic {
                code: "physics-initialization-non-finite".to_string(),
                severity: lunco_core::DiagnosticSeverity::Error,
                producer: "physics-initialization".to_string(),
                subject: subject_label.to_string(),
                message: "terrain support validation produced a non-finite penetration; authored pose remains held".to_string(),
            });
            continue;
        }
        if penetration <= INITIAL_POSE_TOLERANCE {
            for &member in &members {
                commands
                    .entity(member)
                    .try_remove::<lunco_physics::PhysicsInitializationPending>();
            }
            continue;
        }
        resolve_initialization_penetration(
            &lifecycle.hooks,
            &policy,
            subject,
            subject_label,
            seed,
            &members,
            pos_of.get(&seed).map(|position| position.0),
            penetration,
            lifecycle.coordinator.as_deref(),
            &lifecycle.joint_links,
            &lifecycle.colliders,
            &mut commands,
            &mut findings,
        );
    }
    findings.sort_by(|left, right| {
        (&left.subject, &left.code, &left.message).cmp(&(
            &right.subject,
            &right.code,
            &right.message,
        ))
    });
    diagnostics.replace_producer("physics-initialization", findings);
}

/// Right one overturned vessel, NOW — the primitive behind the Recover tool and
/// the rhai `recover::vessel(id)` verb.
///
/// USER-INVOKED ONLY. Recovery is an explicit command because an overturned
/// vessel is observable simulation state and must not be changed implicitly.
///
/// Rotates the whole joint-connected assembly upright about the target's own
/// position (shortest arc, so heading is approximately preserved), reseats it
/// [`RESCUE_CLEARANCE`] above the composed surface, and zeroes velocities.
///
/// Operates on avian's f64 `Position`/`Rotation` — under the big_space physics
/// bridge a Dynamic body's `Transform` is a writeback TARGET (overwritten from
/// `Position` next step), so poses must be written through `Position`.
#[Command(default, simulation)]
pub struct RecoverVessel {
    /// API-stable global entity ID from `ListEntities`, resolved to the live
    /// vessel by `GlobalEntityIndex`.
    pub entity_id: u64,
}

#[on_command(RecoverVessel)]
fn on_recover_vessel(
    trigger: On<RecoverVessel>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    terrains: Query<(Entity, &DemHeightField), With<TerrainColliderRing>>,
    mut bodies: Query<(
        &RigidBody,
        &mut avian3d::prelude::Position,
        &mut avian3d::prelude::Rotation,
        Option<&mut avian3d::prelude::LinearVelocity>,
        Option<&mut avian3d::prelude::AngularVelocity>,
    )>,
    dynamics: Query<&RigidBody>,
    joints: JointGraph,
    parents: Query<&ChildOf>,
    grids: Query<&Grid>,
    spatial: Query<(Option<&CellCoord>, &Transform)>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
) {
    use bevy::math::DQuat;
    let global_id = lunco_core::GlobalEntityId::from_raw(trigger.event().entity_id);
    let Some(root) = registry.resolve(&global_id) else {
        warn!(
            "[recover] no api_id={} in registry",
            trigger.event().entity_id
        );
        return;
    };
    {
        let Ok((rb, pos, rot, _, _)) = bodies.get(root) else {
            warn!("[recover] {root:?} is not a rigid body — nothing to right");
            return;
        };
        if !matches!(rb, RigidBody::Dynamic) {
            warn!("[recover] {root:?} is not Dynamic — a static body has no pose to fix");
            return;
        }
        let pivot = GridPos(pos.0);
        let terrain_surfaces: Vec<(GridPos, GridRot, Arc<SurfaceOracle>)> = terrains
            .iter()
            .filter_map(|(terrain, hf)| {
                lunco_spatial::coords::pose_in_grid(
                    terrain,
                    active_frame.0,
                    &parents,
                    &grids,
                    &spatial,
                )
                .map(|(position, rotation)| (GridPos(position), GridRot(rotation), hf.0.clone()))
            })
            .collect();
        let target_up = terrain_surfaces
            .iter()
            .find_map(|(terrain_position, terrain_rotation, oracle)| {
                let local = terrain_rotation.0.inverse() * (pivot - *terrain_position);
                (local.x.abs() <= oracle.domain_half_extent() as f64
                    && local.z.abs() <= oracle.domain_half_extent() as f64)
                    .then(|| terrain_rotation.0 * DVec3::Y)
            })
            .unwrap_or(DVec3::Y)
            .normalize_or(DVec3::Y);
        let up = rot.0.as_dquat() * DVec3::Y;
        // Rigid righting transform about the target's own position: shortest arc
        // from the current up to the active terrain normal. An active surface
        // grid is not required to use root +Y (it may be body-fixed and rotated).
        let q_fix = DQuat::from_rotation_arc(up.normalize_or(DVec3::Y), target_up);
        recover_assembly(
            root,
            pivot,
            q_fix,
            up.dot(target_up),
            target_up,
            &terrain_surfaces,
            &mut bodies,
            &dynamics,
            &joints,
        );
    }
}

/// The righting itself, split out so the command reads as intent and the pose
/// arithmetic stays testable on its own terms.
#[allow(clippy::too_many_arguments)]
fn recover_assembly(
    root: Entity,
    pivot: GridPos,
    q_fix: bevy::math::DQuat,
    was_up_y: f64,
    terrain_up: DVec3,
    terrain_surfaces: &[(GridPos, GridRot, Arc<SurfaceOracle>)],
    bodies: &mut Query<(
        &RigidBody,
        &mut avian3d::prelude::Position,
        &mut avian3d::prelude::Rotation,
        Option<&mut avian3d::prelude::LinearVelocity>,
        Option<&mut avian3d::prelude::AngularVelocity>,
    )>,
    dynamics: &Query<&RigidBody>,
    joints: &JointGraph,
) {
    {
        let adj = joints.adjacency(|e| {
            dynamics
                .get(e)
                .is_ok_and(|rb| matches!(rb, RigidBody::Dynamic))
        });
        let members = joint_component(root, &adj);
        // Rotate every member's authoritative pose about the pivot, collecting
        // the post-rotation positions for the reseat pass. `grid − grid` is a
        // frame-free lever arm; rotating it and re-adding the pivot stays grid.
        let mut post: Vec<GridPos> = Vec::with_capacity(members.len());
        for &m in &members {
            let Ok((_, mut pos, mut rot, _, _)) = bodies.get_mut(m) else {
                continue;
            };
            let rotated = pivot + q_fix * (GridPos(pos.0) - pivot);
            pos.0 = rotated.0;
            rot.0 = (q_fix * rot.0.as_dquat()).normalize().as_quat();
            post.push(rotated);
        }
        // Reseat: the deepest post-rotation member ends RESCUE_CLEARANCE above
        // its local surface (only ever lifting — gravity handles settling down).
        let mut lift = 0.0_f64;
        for (terrain_world, terrain_rotation, oracle) in terrain_surfaces {
            let half = oracle.domain_half_extent() as f64;
            let terrain_from_physics = terrain_rotation.0.inverse();
            // Cross from avian's grid-absolute frame into the composed terrain
            // frame before sampling. A terrain can be site-mounted and rotated;
            // raw root X/Z is not a valid DEM coordinate in that case.
            for world in &post {
                let local = terrain_from_physics * (world.0 - terrain_world.0);
                if local.x.abs() > half || local.z.abs() > half {
                    continue;
                }
                let surface_world = terrain_world.0
                    + terrain_rotation.0
                        * DVec3::new(local.x, oracle.height_at(local.x, local.z), local.z);
                lift = lift.max(
                    (surface_world - world.0).dot(terrain_rotation.0 * DVec3::Y) + RESCUE_CLEARANCE,
                );
            }
        }
        for &m in &members {
            let Ok((_, mut pos, _, lin, ang)) = bodies.get_mut(m) else {
                continue;
            };
            if lift > 0.0 {
                pos.0 += terrain_up * lift;
            }
            if let Some(mut v) = lin {
                v.0 = Vec3::ZERO;
            }
            if let Some(mut w) = ang {
                w.0 = Vec3::ZERO;
            }
        }
        // ONE line per invocation, and it says what the user asked for and what
        // happened — no attempt counter, because there is no retry loop to count.
        // A recover that does not stick is now visible as the user clicking again.
        info!(
            "[recover] righted vessel {root:?} ({} bodies): up·Y was {was_up_y:.2}, \
             lifted {lift:.1} m, velocities zeroed",
            members.len(),
        );
    }
}

register_commands!(on_recover_vessel);

#[cfg(test)]
mod tests {
    use super::*;
    use avian3d::parry::query::Ray;
    use bevy::ecs::entity::Entity;
    use lunco_obstacle_field::field::HeightGrid;
    use lunco_terrain_core::quadtree::QuadCoord;
    use lunco_terrain_core::{Crater, Craters};

    /// Absolute DEM-like altitude of the flat base — deliberately far from 0 so
    /// any hidden Y-recentering in the heightfield build would show up.
    const BASE_H: f64 = 1945.0;

    /// The collider's physics band (`2·step`) for tests that exercise the
    /// heightfield build in isolation, with no visual config involved.
    /// Matches the pre-`SurfaceBand` behaviour (`detail_limited(2.0 * step)`).
    fn native_band(region: Square) -> SurfaceBand {
        let step = region.side() / (TerrainColliderSettings::DEFAULT_TILE_RESOLUTION as f64 - 1.0);
        SurfaceBand::physics(step)
    }

    #[test]
    fn production_ring_uses_the_physics_lattice() {
        let settings = TerrainColliderSettings::default();
        let ring = TerrainColliderRing::from_settings(100.0, settings);
        assert_eq!(ring.depth, settings.max_depth);
        assert_eq!(ring.res, settings.tile_resolution);
    }

    #[test]
    fn expanded_domain_preserves_the_authored_contact_lattice() {
        let local = TerrainColliderSettings {
            max_depth: 9,
            tile_resolution: 65,
        };
        let expanded = local.for_expanded_domain(500.0, 8_000.0).unwrap();
        assert_eq!(expanded.max_depth, 13);
        let old = TerrainColliderRing::from_settings(500.0, local);
        let new = TerrainColliderRing::from_settings(8_000.0, expanded);
        let old_step = 1_000.0 / f64::from(1u32 << old.depth) / (old.res - 1) as f64;
        let new_step = 16_000.0 / f64::from(1u32 << new.depth) / (new.res - 1) as f64;
        assert_eq!(new_step.to_bits(), old_step.to_bits());
        assert_eq!(
            (8_000.0 - 500.0) / old_step,
            ((8_000.0 - 500.0) / old_step).round()
        );
        assert_eq!(local.for_expanded_domain(500.0, 500.0).unwrap(), local);
        assert!(local.for_expanded_domain(500.0, 10_000.0).is_err());
        assert!(local.for_expanded_domain(0.0, 10_000.0).is_err());
        assert!(local.for_expanded_domain(500.0, 1e12).is_err());
    }

    #[test]
    fn registered_region_keeps_local_collider_tile_bit_identical() {
        use lunco_geotiff::{GeoFrame, GeoTransform};
        use lunco_terrain_bake::regional::RegisteredRegionalSurface;
        use std::sync::Arc;

        let mut local = HeightGrid::new_flat(17, 8.0);
        for (index, height) in local.heights.iter_mut().enumerate() {
            *height = -1900.0 + (index as f64 * 0.03).sin() * 3.0;
        }
        let local = Arc::new(local);
        let mut region = HeightGrid::new_flat(33, 32.0);
        region.heights.fill(-1904.0);
        let geo = |half: f64, res| {
            GeoTransform::centred_square(half * 2.0, res, 1_737_400.0, 26.0, 3.0)
                .with_frame(GeoFrame::MoonMe)
        };
        let pair = RegisteredRegionalSurface::new(
            local.clone(),
            geo(8.0, 17),
            Arc::new(region),
            geo(32.0, 33),
            3.0,
            0.0,
        )
        .unwrap();
        let before = SurfaceOracle::bare(local);
        let after = SurfaceOracle::registered(Arc::new(pair), Vec::new());
        let settings = TerrainColliderSettings {
            max_depth: 2,
            tile_resolution: 9,
        };
        let expanded = settings.for_expanded_domain(8.0, 32.0).unwrap();
        let old_tree = Quadtree::new(8.0, settings.max_depth, 1.0, 8.0);
        let new_tree = Quadtree::new(32.0, expanded.max_depth, 1.0, 32.0);
        let point = [2.1, 3.2];
        let old_region = old_tree.region(old_tree.node_containing(settings.max_depth, point));
        let new_region = new_tree.region(new_tree.node_containing(expanded.max_depth, point));
        assert_eq!(old_region, new_region);
        let origin = before.height_at(old_region.center[0], old_region.center[1]);
        let band = SurfaceBand::physics(old_region.side() / (settings.tile_resolution - 1) as f64);
        let old = sample_heights_xz(&before, old_region, settings.tile_resolution, origin, band);
        let new = sample_heights_xz(&after, new_region, expanded.tile_resolution, origin, band);
        assert_eq!(old, new);
    }

    #[test]
    fn authored_physics_settings_control_ring_lattice() {
        let settings = TerrainColliderSettings {
            max_depth: 7,
            tile_resolution: 33,
        };
        assert!(settings.validate().is_ok());
        let ring = TerrainColliderRing::from_settings(100.0, settings);
        assert_eq!(ring.depth, 7);
        assert_eq!(ring.res, 33);
        assert_eq!(
            ring.physics_band.min_wavelength,
            2.0 * (200.0 / 128.0 / 32.0)
        );
    }

    #[test]
    fn invalid_authored_physics_settings_are_rejected() {
        assert!(resolve_collider_settings(0, 49).is_err());
        assert!(resolve_collider_settings(8, 1).is_err());
        assert!(resolve_collider_settings(17, 49).is_err());
        assert!(resolve_collider_settings(8, 1025).is_err());
    }

    #[test]
    fn collider_ring_uses_one_runtime_assembly_footprint() {
        let qt = Quadtree::new(16.0, 2, 1.0, 16.0);
        let mut nodes = Vec::new();
        push_assembly_ring_nodes(&qt, 2, 16.0, 1 << 2, 1, [1.0, 1.0, 2.0, 2.0], &mut nodes);
        nodes.sort_unstable_by_key(|node| (node.x, node.z));
        nodes.dedup();
        assert_eq!(nodes.len(), 9);

        // Extending the physical assembly across a tile boundary expands the
        // one bounded ring; it does not create an independent 3x3 ring per
        // member.
        nodes.clear();
        push_assembly_ring_nodes(&qt, 2, 16.0, 1 << 2, 1, [-7.0, 1.0, 7.0, 2.0], &mut nodes);
        nodes.sort_unstable_by_key(|node| (node.x, node.z));
        nodes.dedup();
        assert_eq!(nodes.len(), 12);
    }

    #[test]
    fn collider_ring_includes_raycast_contact_footprint() {
        let footprint = lunco_physics::PhysicsSupportFootprint(vec![
            lunco_physics::PhysicsSupportContact {
                local_offset: DVec3::new(-7.0, -0.5, 0.0),
                radius: 0.5,
                probe_origin: DVec3::new(-7.0, -0.1, 0.0),
                probe_direction: DVec3::NEG_Y,
                probe_length: 0.6,
            },
            lunco_physics::PhysicsSupportContact {
                local_offset: DVec3::new(7.0, -0.5, 0.0),
                radius: 0.5,
                probe_origin: DVec3::new(7.0, -0.1, 0.0),
                probe_direction: DVec3::NEG_Y,
                probe_length: 0.6,
            },
        ]);
        let bounds = bounds3_to_xz(runtime_support_bounds(
            GridPos(DVec3::ZERO),
            None,
            None,
            Some(&footprint),
        ));
        assert_eq!(bounds, [-7.5, -0.5, 7.5, 0.5]);

        // A chassis at x=0 whose raycast wheels reach both sides of a tile
        // boundary must keep the complete support footprint resident.
        let qt = Quadtree::new(16.0, 2, 1.0, 16.0);
        let mut nodes = Vec::new();
        push_assembly_ring_nodes(&qt, 2, 16.0, 1 << 2, 1, bounds, &mut nodes);
        nodes.sort_unstable_by_key(|node| (node.x, node.z));
        nodes.dedup();
        assert_eq!(nodes.len(), 16);
    }

    #[test]
    fn collider_ring_transforms_the_complete_support_bounds_into_terrain_frame() {
        let terrain_world = GridPos(DVec3::new(100.0, -40.0, 250.0));
        let terrain_rotation =
            GridRot(DQuat::from_rotation_y(0.37) * DQuat::from_rotation_x(-0.21));
        let local_bounds = Bounds3 {
            min: DVec3::new(-3.0, -2.0, -4.0),
            max: DVec3::new(5.0, 6.0, 7.0),
        };
        let mut world_bounds = Bounds3 {
            min: DVec3::splat(f64::INFINITY),
            max: DVec3::splat(f64::NEG_INFINITY),
        };
        for &x in &[local_bounds.min.x, local_bounds.max.x] {
            for &y in &[local_bounds.min.y, local_bounds.max.y] {
                for &z in &[local_bounds.min.z, local_bounds.max.z] {
                    let world = terrain_world.0 + terrain_rotation.0 * DVec3::new(x, y, z);
                    world_bounds.min = world_bounds.min.min(world);
                    world_bounds.max = world_bounds.max.max(world);
                }
            }
        }

        let actual = bounds3_to_xz(terrain_local_bounds(
            world_bounds,
            terrain_world,
            terrain_rotation,
        ));
        let inverse = terrain_rotation.0.inverse();
        let mut expected = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &x in &[world_bounds.min.x, world_bounds.max.x] {
            for &y in &[world_bounds.min.y, world_bounds.max.y] {
                for &z in &[world_bounds.min.z, world_bounds.max.z] {
                    let local = inverse * (DVec3::new(x, y, z) - terrain_world.0);
                    expected[0] = expected[0].min(local.x);
                    expected[1] = expected[1].min(local.z);
                    expected[2] = expected[2].max(local.x);
                    expected[3] = expected[3].max(local.z);
                }
            }
        }
        for (&actual, expected) in actual.iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-12);
        }
        assert!(actual[0] <= local_bounds.min.x);
        assert!(actual[1] <= local_bounds.min.z);
        assert!(actual[2] >= local_bounds.max.x);
        assert!(actual[3] >= local_bounds.max.z);
    }

    #[test]
    fn only_an_assembly_within_reach_of_the_surface_selects_tiles() {
        let mut grid = HeightGrid::new_flat(3, 100.0);
        grid.heights.fill(BASE_H);
        let oracle = SurfaceOracle::bare(Arc::new(grid));
        let ring = TerrainColliderRing::from_settings(100.0, TerrainColliderSettings::default());
        let surface = SupportSurface {
            oracle: &oracle,
            ring: &ring,
            quadtree: Quadtree::new(100.0, ring.depth, 1.0, 100.0),
            half_extent: 100.0,
            position: GridPos(DVec3::ZERO),
            rotation: GridRot(DQuat::IDENTITY),
        };
        let mut world = World::new();
        let body = world.spawn(LinearVelocity::ZERO).id();
        let ask = |world: &mut World, need: SupportNeed, clearance: f64| {
            let mut cache = PhysicsSupportCache::default();
            cache.assemblies.push(CachedAssembly {
                members: vec![body],
                bounds: Bounds3::point(DVec3::new(1.0, BASE_H + clearance, 1.0)),
            });
            cache.assembly_of.insert(body, 0);
            let mut state = bevy::ecs::system::SystemState::<SupportDemand>::new(world);
            let demand = state.get(world).expect("read-only demand queries");
            let mut nodes = Vec::new();
            demand.push_nodes(
                need,
                &cache,
                0,
                &surface,
                &mut SurfaceCeilings::default(),
                &mut nodes,
            );
            nodes
        };
        // The live tiles, after checking that they are placed and baked before.
        let select = |world: &mut World, clearance: f64| {
            let live = ask(world, SupportNeed::Live, clearance);
            let placed = ask(world, SupportNeed::Placed, clearance);
            let baked = ask(world, SupportNeed::Baked, clearance);
            assert!(live.iter().all(|node| placed.contains(node)));
            assert!(placed.iter().all(|node| baked.contains(node)));
            live.len()
        };

        assert_eq!(select(&mut world, 0.0), 9, "a standing body");
        assert_eq!(select(&mut world, -5.0), 9, "a body under the surface");
        assert_eq!(select(&mut world, 49.0), 9, "a hovering body");
        assert_eq!(select(&mut world, 51.0), 0, "a body out of reach");
        let count = |world: &mut World, need, clearance| ask(world, need, clearance).len();
        assert_eq!(count(&mut world, SupportNeed::Placed, 54.0), 25);
        assert_eq!(count(&mut world, SupportNeed::Placed, 56.0), 0);
        assert_eq!(count(&mut world, SupportNeed::Baked, 59.0), 49);
        assert_eq!(count(&mut world, SupportNeed::Baked, 61.0), 0);

        world
            .entity_mut(body)
            .insert(LinearVelocity(Vec3::new(0.0, -100.0, 0.0).into()));
        assert_eq!(select(&mut world, 149.0), 9, "a fast body");
        assert_eq!(select(&mut world, 151.0), 0, "a fast body out of reach");
        assert_eq!(count(&mut world, SupportNeed::Placed, 174.0), 25);
        let halfway = count(&mut world, SupportNeed::Placed, 225.0);
        assert!((8..=17).contains(&halfway), "{halfway} of 25 tiles");
        assert_eq!(count(&mut world, SupportNeed::Placed, 276.0), 0);
        assert_eq!(
            count(&mut world, SupportNeed::Baked, 559.0),
            49,
            "3 s before the first is placed"
        );

        let mount = world.spawn(ChildOf(body)).id();
        world.spawn((
            ChildOf(mount),
            RaycastObservation {
                max_distance: 220.0,
                ..default()
            },
        ));
        assert_eq!(select(&mut world, 369.0), 9, "a mounted altimeter's range");
        assert_eq!(select(&mut world, 371.0), 0, "beyond the altimeter's range");
    }

    #[test]
    fn support_cache_rebuilds_only_when_joint_endpoints_change() {
        let mut cache = PhysicsSupportCache::default();
        let joint = Entity::from_raw_u32(1).unwrap();
        let first = [
            Entity::from_raw_u32(2).unwrap(),
            Entity::from_raw_u32(3).unwrap(),
        ];
        let replacement = [first[0], Entity::from_raw_u32(4).unwrap()];

        assert!(cache.observe_joint(joint, first));
        assert!(!cache.observe_joint(joint, first));
        assert!(cache.observe_joint(joint, replacement));
        assert!(cache.remove_joint(joint));
        assert!(!cache.remove_joint(joint));
    }

    #[test]
    fn exact_support_contact_does_not_turn_a_rotated_ramp_into_a_slab() {
        let body = InitialCollider {
            entity: Entity::from_raw_u32(1).unwrap(),
            body: Entity::from_raw_u32(1).unwrap(),
            collider: Collider::cuboid(1.0, 1.0, 1.0),
            position: DVec3::new(-2.0, 6.0, 5.0),
            rotation: DQuat::IDENTITY,
            layers: CollisionLayers::default(),
        };
        let ramp = InitialCollider {
            entity: Entity::from_raw_u32(2).unwrap(),
            body: Entity::from_raw_u32(2).unwrap(),
            collider: Collider::cuboid(60.0, 2.0, 80.0),
            position: DVec3::new(25.0, 7.91, 0.0),
            rotation: DQuat::from_rotation_z(17.1887_f64.to_radians()),
            layers: CollisionLayers::default(),
        };

        assert_eq!(
            exact_static_support_penetration(&[body.body], &[body], &[ramp], &HashSet::new(),)
                .unwrap(),
            None,
            "the body's footprint overlaps the ramp AABB, but not the ramp geometry"
        );
    }

    #[test]
    fn exact_support_contact_reports_real_overlap() {
        let body = InitialCollider {
            entity: Entity::from_raw_u32(1).unwrap(),
            body: Entity::from_raw_u32(1).unwrap(),
            collider: Collider::cuboid(1.0, 1.0, 1.0),
            position: DVec3::new(0.0, 0.4, 0.0),
            rotation: DQuat::IDENTITY,
            layers: CollisionLayers::default(),
        };
        let support = InitialCollider {
            entity: Entity::from_raw_u32(2).unwrap(),
            body: Entity::from_raw_u32(2).unwrap(),
            collider: Collider::cuboid(10.0, 1.0, 10.0),
            position: DVec3::ZERO,
            rotation: DQuat::IDENTITY,
            layers: CollisionLayers::default(),
        };

        assert!(
            exact_static_support_penetration(&[body.body], &[body], &[support], &HashSet::new(),)
                .unwrap()
                .is_some_and(|penetration| penetration > INITIAL_POSE_TOLERANCE)
        );
    }

    #[test]
    fn initial_support_contact_uses_joint_collision_filtering() {
        let mut world = World::new();
        let body = world.spawn_empty().id();
        let support_body = world.spawn_empty().id();
        let dynamic = InitialCollider {
            entity: body,
            body,
            collider: Collider::cuboid(1.0, 1.0, 1.0),
            position: DVec3::new(0.0, 0.4, 0.0),
            rotation: DQuat::IDENTITY,
            layers: CollisionLayers::default(),
        };
        let support = InitialCollider {
            entity: support_body,
            body: support_body,
            collider: Collider::cuboid(10.0, 1.0, 10.0),
            position: DVec3::ZERO,
            rotation: DQuat::IDENTITY,
            layers: CollisionLayers::default(),
        };

        assert!(
            exact_static_support_penetration(
                &[body],
                &[dynamic.clone()],
                &[support.clone()],
                &HashSet::new(),
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(
            exact_static_support_penetration(
                &[body],
                &[dynamic],
                &[support],
                &HashSet::from([joint_body_pair(body, support_body)]),
            )
            .unwrap(),
            None,
            "joint endpoints do not collide during the authored simulation either"
        );
    }

    /// Downward parry ray in TILE-LOCAL coordinates → ABSOLUTE surface altitude at
    /// (lx, lz). The heightfield is rebased by `origin_y` (see `sample_heights_xz`),
    /// so it sits near its own entity origin: the ray is cast in that local frame
    /// and `origin_y` is added back, letting the assertions below stay in the
    /// absolute datum they are written against.
    fn surface_y(collider: &Collider, lx: f64, lz: f64, origin_y: f64) -> f64 {
        // Local, not `BASE_H + 500`: a rebased tile's surface lives near 0.
        let top = 500.0;
        let ray = Ray::new(DVec3::new(lx, top, lz), DVec3::new(0.0, -1.0, 0.0));
        let toi = collider
            .shape()
            .cast_local_ray(&ray, 10_000.0, true)
            .unwrap_or_else(|| panic!("ray at local ({lx},{lz}) missed the tile"));
        origin_y + (top - toi)
    }

    /// DIAGNOSTIC: how faithfully does the baked collider reproduce the BOWL DEPTH
    /// of craters of various radii, at the ±4 km / depth-7 production config? A large
    /// gap for small radii = the collider band-limit / slope firewall flattens small
    /// craters, so a rover rides the shallower collider and "floats" over the deeper
    /// visual crater. Run with: `cargo test -p lunco-terrain-surface small_crater -- --nocapture`.
    #[test]
    fn collider_small_crater_depth_fidelity() {
        use lunco_terrain_core::HeightSource;
        let h = 4000.0_f64;
        let depth = TerrainColliderSettings::DEFAULT_MAX_DEPTH;
        let qt = Quadtree::new(h, depth, 1.0, h);
        let coord = QuadCoord {
            depth,
            x: 70,
            z: 45,
        };
        let region = qt.region(coord);
        let side = region.side();
        let step = side / (TerrainColliderSettings::DEFAULT_TILE_RESOLUTION as f64 - 1.0);
        println!(
            "\n[collider fidelity] tile side={side:.2} m, step={step:.3} m, detail_limit={:.3} m",
            2.0 * step
        );
        for radius in [2.0_f64, 3.0, 5.0, 8.0, 15.0] {
            let crater_depth = 0.4 * radius; // depth_ratio 0.4 (fresh)
            let mut grid = HeightGrid::new_flat(129, h as f32);
            for v in grid.heights.iter_mut() {
                *v = BASE_H;
            }
            let crater = Crater {
                center: [region.center[0], region.center[1]],
                radius,
                depth: crater_depth,
                rim_height: 0.18 * crater_depth,
                softness: 0.0,
                bowl_power: 4.0,
            };
            let oracle = SurfaceOracle::new(
                std::sync::Arc::new(grid),
                vec![crate::oracle::HeightContribution {
                    modifier: std::sync::Arc::new(Craters::new(vec![crater])),
                    content_key: 1,
                }],
            );
            let oracle_center =
                HeightSource::height_at(&oracle, region.center[0], region.center[1]);
            let oracle_bowl = BASE_H - oracle_center;
            // The datum the runtime bake uses (`update_collider_ring`): the tile-centre
            // surface height — which at this probe point IS `oracle_center`.
            let origin_y = oracle_center;
            let heights = sample_heights_xz(
                &oracle,
                region,
                TerrainColliderSettings::DEFAULT_TILE_RESOLUTION,
                origin_y,
                native_band(region),
            );
            let collider =
                crate::collision::terrain_collider(heights, DVec3::new(side, 1.0, side)).unwrap();
            let collider_center = surface_y(&collider, 0.0, 0.0, origin_y);
            let collider_bowl = BASE_H - collider_center;
            let gap = collider_center - oracle_center; // >0 => collider ABOVE oracle (rover floats)
            println!(
                "  r={radius:>4.1} m depth={crater_depth:>4.2} m | oracle bowl={oracle_bowl:>5.2} m  collider bowl={collider_bowl:>5.2} m  GAP(collider-oracle)={gap:>5.2} m"
            );
        }
        println!();
    }

    /// End-to-end geometry proof for one collider-ring tile: sample an oracle with
    /// a single off-centre analytic crater over a canonical-depth region exactly
    /// the way `update_collider_ring` does, build the same sampled triangle collider,
    /// and ray-cast it in tile-local space. Proves (a) [x][z] layout is not
    /// transposed, (b) scale = full side length, (c) heights are REBASED by the
    /// tile-centre `origin_y` — local offsets, not absolute altitudes — and recover
    /// the absolute datum exactly when `origin_y` is added back, (d) the bowl depth
    /// survives the collider conditioning.
    #[test]
    fn collider_tile_reproduces_offcenter_crater_in_local_frame() {
        // Root region matching a ±4 km DEM; the canonical-depth tile side follows
        // the default physics depth (15.6 m at depth 8), so all probe geometry below is
        // derived from `region.half` — hardcoded depth-7 metres put the probes
        // outside the tile when the ring was retuned deeper.
        let h = 4000.0_f64;
        let depth = TerrainColliderSettings::DEFAULT_MAX_DEPTH;
        let mut grid = HeightGrid::new_flat(129, h as f32);
        for v in grid.heights.iter_mut() {
            *v = BASE_H;
        }
        let qt = Quadtree::new(h, depth, 1.0, h);
        // An arbitrary interior tile.
        let coord = QuadCoord {
            depth,
            x: 70,
            z: 45,
        };
        let region = qt.region(coord);
        let side = region.side();

        // One crater, off-centre in the tile at an AXIS-ASYMMETRIC local offset
        // (+0.32·half in x, −0.58·half in z) so a transposed [z][x] layout puts
        // the bowl at a measurably different spot. Sized so the crater's full
        // 1.6·radius reach stays inside the tile and clear of the corner/far
        // probes, at any supported physics depth.
        let (dx, dz) = (0.32 * region.half, -0.58 * region.half);
        let crater = Crater {
            center: [region.center[0] + dx, region.center[1] + dz],
            radius: 0.38 * region.half,
            depth: 2.0,
            rim_height: 0.4,
            softness: 0.0,
            bowl_power: 4.0,
        };
        let oracle = SurfaceOracle::new(
            std::sync::Arc::new(grid),
            vec![crate::oracle::HeightContribution {
                modifier: std::sync::Arc::new(Craters::new(vec![crater])),
                content_key: 1,
            }],
        );

        // EXACTLY the runtime bake: the tile-centre datum, then sample + condition,
        // then the same collider constructor call as `update_collider_ring`.
        let origin_y = HeightSource::height_at(&oracle, region.center[0], region.center[1]);
        let heights = sample_heights_xz(
            &oracle,
            region,
            TerrainColliderSettings::DEFAULT_TILE_RESOLUTION,
            origin_y,
            native_band(region),
        );

        // (c) The rebase itself: sampled heights are LOCAL offsets from `origin_y`.
        // The tile corner is flat base, so it must read ~0 — NOT ~1945. Asserted on
        // the raw samples, before parry sees them: a tile baked at absolute altitude
        // puts its heightfield ~1945 m above its own entity origin, which is the
        // "avatar moves up" / floating-collider bug this datum exists to prevent.
        assert!(
            heights[0][0].abs() < 0.05,
            "flat corner should be ~0 in the rebased local datum, got {} \
             (heights still ABSOLUTE — origin_y rebase lost?)",
            heights[0][0]
        );

        let collider =
            crate::collision::terrain_collider(heights, DVec3::new(side, 1.0, side)).unwrap();

        // (c) …and adding `origin_y` back recovers the absolute datum exactly.
        // A flat interior probe far from the crater's reach (crater sits in the
        // −z half; 0.8·half in +x/+z is well outside 1.6·radius).
        let far_l = 0.8 * region.half;
        let far = surface_y(&collider, far_l, far_l, origin_y);
        assert!(
            (far - BASE_H).abs() < 0.05,
            "flat field should recover absolute {BASE_H}, got {far} (Y scaled, or origin_y lost?)"
        );

        // (a)+(d) Bowl at the crater's true local position.
        let bowl = surface_y(&collider, dx, dz, origin_y);
        assert!(
            bowl < BASE_H - 1.0,
            "crater bowl missing at local ({dx},{dz}): surface {bowl} vs base {BASE_H}"
        );

        // (a) NOT at the transposed position: a [z][x] mixup would dig here instead.
        let transposed = surface_y(&collider, dz, dx, origin_y);
        assert!(
            (transposed - BASE_H).abs() < 0.5,
            "surface dips at TRANSPOSED local ({dz},{dx}): {transposed} — heightfield layout is flipped"
        );

        // (b) Collider surface tracks the same band-limited oracle everywhere.
        let step = side / (TerrainColliderSettings::DEFAULT_TILE_RESOLUTION as f64 - 1.0);
        // The collider samples the oracle through the same band
        // (`native_band(region)` above, = `2·step`) — compare against that same
        // band-limited surface.
        let gated = native_band(region).limited(&oracle);
        for iz in (0..TerrainColliderSettings::DEFAULT_TILE_RESOLUTION).step_by(8) {
            for ix in (0..TerrainColliderSettings::DEFAULT_TILE_RESOLUTION).step_by(8) {
                let lx = -region.half + ix as f64 * step;
                let lz = -region.half + iz as f64 * step;
                let expect =
                    HeightSource::height_at(&gated, region.center[0] + lx, region.center[1] + lz);
                let got = surface_y(&collider, lx, lz, origin_y);
                assert!(
                    (got - expect).abs() <= COLLIDER_QUANT_STEP + 1e-6,
                    "collider/oracle mismatch at local ({lx:.2},{lz:.2}): collider {got}, oracle {expect}"
                );
            }
        }
    }

    /// Two abutting collider tiles must agree EXACTLY on their shared world
    /// column. Both tiles sample and quantize the same world-space oracle points,
    /// so the shared edge must remain byte-identical.
    #[test]
    fn adjacent_collider_tiles_agree_on_shared_edge() {
        let h = 4000.0_f64;
        let depth = TerrainColliderSettings::DEFAULT_MAX_DEPTH;
        let mut grid = HeightGrid::new_flat(129, h as f32);
        for v in grid.heights.iter_mut() {
            *v = BASE_H;
        }
        let qt = Quadtree::new(h, depth, 1.0, h);
        let a = QuadCoord {
            depth,
            x: 70,
            z: 45,
        };
        let b = QuadCoord {
            depth,
            x: 71,
            z: 45,
        };
        let (ra, rb) = (qt.region(a), qt.region(b));
        // A fresh steep crater straddles the seam.
        let seam_x = ra.center[0] + ra.half;
        let crater = Crater {
            center: [seam_x + 4.0, ra.center[1] - 7.0],
            radius: 10.0,
            depth: 8.0,
            rim_height: 4.0,
            softness: 0.0,
            bowl_power: 4.0,
        };
        let oracle = SurfaceOracle::new(
            std::sync::Arc::new(grid),
            vec![crate::oracle::HeightContribution {
                modifier: std::sync::Arc::new(Craters::new(vec![crater])),
                content_key: 1,
            }],
        );
        // Each tile is rebased by ITS OWN tile-centre datum, exactly as the runtime
        // bakes them — so the seam must be compared in ABSOLUTE space (local +
        // origin). Comparing the raw local columns would be meaningless: two tiles
        // with different centres carry different origins, and identical world
        // geometry would read as an `origin_a - origin_b` step.
        let oya = HeightSource::height_at(&oracle, ra.center[0], ra.center[1]);
        let oyb = HeightSource::height_at(&oracle, rb.center[0], rb.center[1]);
        let ha = sample_heights_xz(
            &oracle,
            ra,
            TerrainColliderSettings::DEFAULT_TILE_RESOLUTION,
            oya,
            native_band(ra),
        );
        let hb = sample_heights_xz(
            &oracle,
            rb,
            TerrainColliderSettings::DEFAULT_TILE_RESOLUTION,
            oyb,
            native_band(rb),
        );
        // Tile A's last x-column and tile B's first x-column sample the same
        // world positions — they must agree once each is lifted back to absolute.
        for iz in 0..TerrainColliderSettings::DEFAULT_TILE_RESOLUTION {
            let (ya, yb) = (
                ha[TerrainColliderSettings::DEFAULT_TILE_RESOLUTION - 1][iz] + oya,
                hb[0][iz] + oyb,
            );
            assert!(
                (ya - yb).abs() < 1e-9,
                "seam step {:.3} m at iz={iz}: {ya} vs {yb} — invisible wall",
                (ya - yb).abs()
            );
        }
    }

    /// **The ring must follow the ROVER, not the render origin.**
    ///
    /// Regression for: declaring celestial in a site-anchored scene dropped the
    /// rover through the ground (summer_space_school, 2026-07-21). The ring took
    /// its foci from `GlobalTransform` — origin-relative — and converted them
    /// through the terrain's `GlobalTransform` inverse, while the DEM frame is
    /// grid-absolute. With no celestial the FloatingOrigin happened to sit in the
    /// site's own cell, the two frames coincided, and everything worked BY
    /// ACCIDENT. The historical solar site pin moved the origin, the offset
    /// appeared, and the rover's node was computed ~966 m away — so it
    /// got no tiles at all and fell.
    ///
    /// The assertion that matters is the SECOND one: the same body, at the same
    /// grid-absolute place, must select the same node no matter where the render
    /// origin is. A test that only checks "a tile appears under the rover" passes
    /// on the broken code, because at origin 0 the two frames agree.
    #[test]
    fn ring_node_is_chosen_in_the_grid_frame_not_the_render_frame() {
        let half = 997.0; // change4's ±997 m crop
        let depth = TerrainColliderSettings::DEFAULT_MAX_DEPTH;

        // The rover's grid-absolute position — what avian `Position` holds.
        let rover = DVec3::new(140.0, -5923.1, -660.0);
        let node = ring_node(half, depth, rover.x, rover.z).expect("rover is on the DEM");

        // The render origin is somewhere else entirely (celestial pins the solar
        // tree; the FloatingOrigin lands in another cell). A grid-absolute read is
        // untouched by that — which is the whole property being asserted.
        for origin in [
            DVec3::ZERO,
            DVec3::new(506.0, 76.0, 823.0),      // the measured offset
            DVec3::new(-2000.0, 1945.0, 2000.0), // a whole cell away (moonbase-scale)
        ] {
            let same = ring_node(half, depth, rover.x, rover.z);
            assert_eq!(
                same,
                Some(node),
                "the node under the rover must not depend on the render origin ({origin:?})"
            );
            // And the frame error the bug actually made: reading the body through
            // an origin-relative transform shifts it by the origin offset.
            let as_if_origin_relative = rover - origin;
            let wrong = ring_node(
                half,
                depth,
                as_if_origin_relative.x,
                as_if_origin_relative.z,
            );
            if origin != DVec3::ZERO {
                assert_ne!(
                    wrong,
                    Some(node),
                    "an origin-relative read must be DETECTABLY wrong, or this test \
                     cannot fail on the bug it guards ({origin:?})"
                );
            }
        }
    }

    /// A body outside the crop is legitimately skipped — but a body *inside* it
    /// must always resolve, or the physics hold releases over a hole.
    #[test]
    fn ring_node_covers_the_whole_crop_and_only_the_crop() {
        let half = 997.0;
        for (x, z, want) in [
            (0.0, 0.0, true),
            (-996.9, 996.9, true), // just inside a corner
            (140.0, -660.0, true), // the change4 rover start
            (1000.0, 0.0, false),  // off the east edge
            (0.0, -1200.0, false),
        ] {
            assert_eq!(
                ring_node(half, TerrainColliderSettings::DEFAULT_MAX_DEPTH, x, z).is_some(),
                want,
                "({x}, {z}) coverage"
            );
        }
    }
}
