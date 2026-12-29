//! `GridSurfaceQuery` — the ONE way to ask the analytic terrain where the ground is.
//!
//! # Why this type exists
//!
//! The DEM oracle answers in the terrain owner's **local** frame. Streamed tiles
//! apply that owner's complete pose into its nearest BigSpace grid. This query
//! performs the same conversion into the one [`lunco_spatial::ActivePhysicsFrame`]
//! before exposing a result. Screen tools therefore cannot accidentally use the
//! persistent `WorldGrid` while a site scene lives in a rotating lunar branch.
//!
//! Three call sites had to know that, and each rediscovered it separately:
//!
//! - `query::TerrainHeightProvider` — got it right, after a fix.
//! - `stream_viz::dem_ground_height` — got it right, after a fix, but kept an
//!   ignored `&GlobalTransform` parameter that still advertised the wrong idea.
//! - `lunco-luncosim-edit-core`'s spawn placement — consumes this same grid-space
//!   query, so the placement ghost and terrain edits use the oracle directly.
//!
//! The third one is why a rover placed at Apollo 15 (a real site ~1.9 km below
//! the body datum) got no ghost and no waypoints away from the rover: the
//! analytic surface was computed one whole `big_space` cell underground, so
//! every cursor ray missed it and placement silently fell back to the collider
//! ring — which only exists in a small band around dynamic bodies.
//!
//! # The fix is structural, not documentary
//!
//! This param **does not expose a `GlobalTransform`**. Its query cannot see one.
//! The round-trip that caused the bug is not merely discouraged here, it is
//! unwritable — the same trick [`lunco_spatial::coords`] used to make render-vs-grid
//! mixing a compile error, and [`lunco_physics::GridSpatialQuery`] used to make
//! "raycast in the wrong frame" a thing you have to opt into by name.
//!
//! Everything that needs the analytic surface — placement preview, committed
//! spawn, waypoints, the scripting/HTTP query providers — goes through here.

use bevy::ecs::system::SystemParam;
use bevy::math::{DQuat, DVec3, Dir3};
use bevy::prelude::*;
use lunco_spatial::coords::{GridPos, RenderPos};
use lunco_terrain_core::{HeightSource, normal_at_bounded};
use std::sync::Arc;

use crate::oracle::DemHeightField;

#[path = "camera_sweep.rs"]
mod camera_sweep;
pub(crate) use camera_sweep::clip_to_swept_tube;
pub use camera_sweep::{TerrainSphereHit, TerrainSphereSweep};

/// A strict source-up translation cannot introduce a new height-column contact.
/// The transverse allowance covers the admitted sweep's numerical tolerance.
pub(crate) fn terrain_up_translation(delta: DVec3, tolerance_m: f64) -> bool {
    delta.is_finite()
        && tolerance_m.is_finite()
        && tolerance_m > 0.0
        && delta.y > 0.0
        && delta.x.abs() <= tolerance_m * 1e-3
        && delta.z.abs() <= tolerance_m * 1e-3
}

/// A terrain surface or clearance-surface hit in the active grid frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceHit {
    /// Point on the requested surface in [`Self::frame`].
    pub point: GridPos,
    /// Concrete BigSpace frame in which [`Self::point`] is expressed.
    pub frame: Entity,
    /// Distance from the ray origin to [`Self::point`]. Frame-independent, so it
    /// is directly comparable with a physics [`avian3d`] hit distance.
    pub distance: f64,
    /// Which terrain answered — for diagnostics and for "who owns this ground?".
    pub terrain: Entity,
}

/// A sampled analytic surface point in the active physics/grid frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceSample {
    /// Point on the terrain surface in the active physics/grid frame.
    pub point: GridPos,
    /// Upward surface normal in the active physics/grid frame.
    pub normal: DVec3,
    /// Which terrain answered the query.
    pub terrain: Entity,
}

/// A footprint fitted to the surface: where a body of a given size rests, and
/// how it is oriented by the slope under it.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceFit {
    /// Grid-absolute contact point at the footprint centre (mean corner height).
    pub point: GridPos,
    /// Up vector of the fitted plane.
    pub normal: DVec3,
    /// Orientation with `normal` as up and the requested forward projected onto
    /// the plane.
    pub rotation: Quat,
}

/// Derived rigid pose of one DEM oracle in the active physics frame.
///
/// Published in `PreUpdate` by the terrain plugin. Keeping this frame boundary
/// as data means [`GridSurfaceQuery`] does not need a read of every scene
/// `Transform`; editor systems can therefore move their own preview entities
/// while querying terrain without an ECS aliasing conflict.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct TerrainPoseInPhysicsFrame {
    pub frame: Entity,
    pub position: DVec3,
    pub rotation: DQuat,
}

/// Immutable terrain frame and coverage facts for presentation work off-thread.
/// It owns only shareable oracle snapshots and committed poses; it carries no
/// Bevy `World`, query, or render state.
#[derive(Clone)]
pub struct TerrainSurfaceSnapshot {
    frame: Entity,
    terrains: Vec<TerrainSurfaceSnapshotEntry>,
}

#[derive(Clone)]
struct TerrainSurfaceSnapshotEntry {
    entity: Entity,
    oracle: Arc<crate::oracle::SurfaceOracle>,
    position: DVec3,
    rotation: DQuat,
}

impl TerrainSurfaceSnapshot {
    /// The active physics frame captured with the terrain poses.
    pub fn frame(&self) -> Entity {
        self.frame
    }

    /// Whether two snapshots retain the exact same admitted frame, terrain
    /// identities, composed source keys and source poses. Camera input waits
    /// use this lease to reject work from a replaced scene or source.
    pub fn same_source(&self, other: &Self) -> bool {
        self.frame == other.frame
            && self.terrains.len() == other.terrains.len()
            && self.terrains.iter().all(|entry| {
                other.terrains.iter().any(|candidate| {
                    candidate.entity == entry.entity
                        && candidate.oracle.surface_key() == entry.oracle.surface_key()
                        && candidate.position == entry.position
                        && candidate.rotation == entry.rotation
                })
            })
    }

    /// Match this immutable lease against the complete live source set and
    /// freshly resolved source poses in the active frame. Missing, additional,
    /// disabled or replaced sources retire presentation preparation.
    pub(crate) fn matches_live_sources(
        &self,
        frame: Entity,
        sources: impl IntoIterator<Item = (Entity, u64, Option<(DVec3, DQuat)>)>,
    ) -> bool {
        if self.frame != frame {
            return false;
        }
        let mut count = 0;
        for (entity, key, pose) in sources {
            count += 1;
            let Some((position, rotation)) = pose else {
                return false;
            };
            if !self.terrains.iter().any(|entry| {
                entry.entity == entity
                    && entry.oracle.surface_key() == key
                    && entry.position == position
                    && entry.rotation == rotation
            }) {
                return false;
            }
        }
        count == self.terrains.len()
    }

    /// Resolve a whole sparse stroke into one terrain-local plane. A convex
    /// DEM footprint contains every leg when its endpoints and width fit.
    /// Missing or ambiguous ownership is a terminal surface-contract error.
    pub fn project_curve(
        &self,
        points: &[DVec3],
        width_m: f64,
    ) -> Result<(Entity, Vec<bevy::math::DVec2>), String> {
        let mut owners = Vec::new();
        for terrain in &self.terrains {
            let inverse = terrain.rotation.inverse();
            let local: Vec<_> = points
                .iter()
                .map(|point| inverse * (*point - terrain.position))
                .collect();
            let half = f64::from(terrain.oracle.domain_half_extent()) - width_m * 0.5;
            if local
                .iter()
                .all(|point| point.is_finite() && point.x.abs() <= half && point.z.abs() <= half)
            {
                owners.push((
                    terrain.entity,
                    local
                        .into_iter()
                        .map(|point| bevy::math::DVec2::new(point.x, point.z))
                        .collect(),
                ));
            }
        }
        match owners.len() {
            1 => Ok(owners.remove(0)),
            0 => Err("curve has no complete terrain coverage".into()),
            _ => Err("curve has ambiguous terrain ownership".into()),
        }
    }
}

fn sample_terrain_surface(
    entity: Entity,
    oracle: &crate::oracle::SurfaceOracle,
    position: DVec3,
    rotation: DQuat,
    point: GridPos,
    eps: f64,
) -> Option<SurfaceSample> {
    let local = rotation.inverse() * (point.0 - position);
    let height = height_in_footprint(oracle, GridPos(local))?;
    let normal = rotation
        * DVec3::from_array(normal_at_bounded(
            oracle,
            local.x,
            local.z,
            eps.max(1.0e-6),
            oracle.domain_half_extent() as f64,
        ));
    let normal = normal.normalize_or_zero();
    (normal.is_finite() && normal.length_squared() > 1.0e-12).then_some(SurfaceSample {
        point: GridPos(position + rotation * DVec3::new(local.x, height, local.z)),
        normal,
        terrain: entity,
    })
}

/// One terrain's surface seen from the active physics frame, as a height field
/// over that frame's own `(x, z)`.
///
/// The oracle answers in the terrain's local frame. A lookup by `(x, z)` alone
/// names a vertical line of the active frame, and on a tilted terrain that line
/// is not a vertical of the terrain: the surface point has to be found on it.
pub(crate) struct PosedTerrain<'a> {
    pub oracle: &'a crate::oracle::SurfaceOracle,
    pub position: DVec3,
    pub rotation: DQuat,
}

impl PosedTerrain<'_> {
    /// Terrain-local surface point on the active frame's vertical through
    /// `(x, z)`. Beyond the footprint the rim height continues, so a caller can
    /// take finite differences there; [`Self::contains`] tells the two apart.
    fn local_on_vertical(&self, x: f64, z: f64) -> Option<DVec3> {
        /// Below this sine of the tilt the two verticals are the same line.
        const LEVEL_SINE: f64 = 1.0e-12;
        const TOLERANCE_M: f64 = 1.0e-9;
        const MAX_STEPS: usize = 64;
        let half = f64::from(self.oracle.domain_half_extent());
        let height = |local: DVec3| {
            HeightSource::height_at(
                self.oracle,
                local.x.clamp(-half, half),
                local.z.clamp(-half, half),
            )
        };
        let inverse = self.rotation.inverse();
        let up = inverse * DVec3::Y;
        let base = inverse * (DVec3::new(x, self.position.y, z) - self.position);
        if up.x.abs() <= LEVEL_SINE && up.z.abs() <= LEVEL_SINE && up.y > 0.0 {
            return Some(DVec3::new(base.x, height(base), base.z));
        }
        // Slide along the vertical by the gap to the surface below or above. This
        // converges while the relief is gentler than the tilt leaves room for.
        if up.y > f64::EPSILON {
            let mut along = 0.0;
            for _ in 0..MAX_STEPS {
                let local = base + up * along;
                let gap = local.y - height(local);
                if !gap.is_finite() {
                    return None;
                }
                if gap.abs() <= TOLERANCE_M {
                    return Some(local);
                }
                along -= gap / up.y;
            }
        }
        // Steep relief on a tilted terrain can meet the vertical more than once.
        // The topmost point is the ground; the certified ray finds it.
        let above = half * 4.0 / libm::hypot(up.x, up.z);
        crate::oracle::raycast_surface(self.oracle, base + up * above, -up, f64::INFINITY)
            .ok()
            .flatten()
    }

    fn contains(&self, local: DVec3) -> bool {
        let half = f64::from(self.oracle.domain_half_extent());
        local.x.abs() <= half && local.z.abs() <= half
    }

    /// The terrain-local surface point under the active frame's `(x, z)`, or
    /// `None` when the footprint does not cover it.
    pub(crate) fn local_at(&self, x: f64, z: f64) -> Option<DVec3> {
        self.local_on_vertical(x, z)
            .filter(|local| self.contains(*local))
    }

    /// Height of a terrain-local surface point in the active frame.
    pub(crate) fn frame_height(&self, local: DVec3) -> f64 {
        (self.position + self.rotation * local).y
    }

    /// Unit normal at a terrain-local surface point, in the active frame.
    pub(crate) fn normal(&self, local: DVec3, eps: f64) -> DVec3 {
        let normal = normal_at_bounded(
            self.oracle,
            local.x,
            local.z,
            eps.max(1.0e-6),
            f64::from(self.oracle.domain_half_extent()),
        );
        (self.rotation * DVec3::from_array(normal)).normalize_or_zero()
    }
}

impl HeightSource for PosedTerrain<'_> {
    fn height_at(&self, x: f64, z: f64) -> f64 {
        self.local_on_vertical(x, z)
            .map_or(f64::NAN, |local| self.frame_height(local))
    }
}

/// Project each terrain owner's full hierarchy into the one active physics
/// frame. This is continuous spatial state: a terrain may live in a moving
/// nested grid, so the derived pose is refreshed before input every frame and
/// only written when its value actually changes.
pub fn update_terrain_physics_frame_poses(
    active_frame: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    terrains: Query<(Entity, Option<&TerrainPoseInPhysicsFrame>), With<DemHeightField>>,
    parents: Query<&ChildOf>,
    grids: Query<&big_space::prelude::Grid>,
    spatial: Query<(Option<&big_space::prelude::CellCoord>, &Transform)>,
    mut commands: Commands,
) {
    let Some(frame) = active_frame.as_deref().map(|frame| frame.0) else {
        for (terrain, current) in &terrains {
            if current.is_some() {
                commands
                    .entity(terrain)
                    .try_remove::<TerrainPoseInPhysicsFrame>();
            }
        }
        return;
    };

    for (terrain, current) in &terrains {
        let Some((position, rotation)) =
            lunco_spatial::coords::pose_in_grid(terrain, frame, &parents, &grids, &spatial)
        else {
            if current.is_some() {
                commands
                    .entity(terrain)
                    .try_remove::<TerrainPoseInPhysicsFrame>();
            }
            continue;
        };
        let next = TerrainPoseInPhysicsFrame {
            frame,
            position,
            rotation,
        };
        if current != Some(&next) {
            commands.entity(terrain).try_insert(next);
        }
    }
}

/// Exact identity of all admitted analytic terrain oracles and their poses in
/// the active frame. Used to reuse a certified ray result, never to approximate
/// the current surface or floating-origin transform.
#[derive(Clone, PartialEq)]
pub struct TerrainRaySurfaceKey {
    frame: Entity,
    entries: Vec<(Entity, u64, DVec3, DQuat)>,
}

/// The analytic terrain surface, queried in the grid frame.
///
/// See the module docs: this deliberately holds NO `GlobalTransform`.
#[derive(SystemParam)]
pub struct GridSurfaceQuery<'w, 's> {
    all_terrains: Query<'w, 's, Entity, With<DemHeightField>>,
    native_tiles: Query<'w, 's, Entity, With<crate::collider_ring::ColliderTileOf>>,
    terrains: Query<
        'w,
        's,
        (
            Entity,
            &'static DemHeightField,
            &'static TerrainPoseInPhysicsFrame,
        ),
    >,
    active_frame: Option<Res<'w, lunco_spatial::ActivePhysicsFrame>>,
    grids: Query<'w, 's, &'static big_space::prelude::Grid>,
}

impl GridSurfaceQuery<'_, '_> {
    fn frame(&self) -> Option<(Entity, &big_space::prelude::Grid)> {
        let entity = self.active_frame.as_deref()?.0;
        Some((entity, self.grids.get(entity).ok()?))
    }

    /// Is there any analytic terrain at all? A scene may legitimately have none
    /// (orbital, an empty stage, a pure-prop sandbox) — callers fall back to
    /// physics colliders, but must be able to tell "no terrain here" from "the
    /// terrain said no", which are different bugs.
    pub fn has_terrain(&self) -> bool {
        !self.all_terrains.is_empty()
    }

    /// Identity of the composed analytic surface in the active physics frame.
    ///
    /// Consumers that cache derived geometry must key on this value rather than
    /// merely on `has_terrain()`: a DEM restamp or a live terrain-layer edit can
    /// replace the oracle while terrain remains present in the scene.
    pub fn surface_key(&self) -> Option<(Entity, u64)> {
        let (frame, _) = self.frame()?;
        self.terrains
            .iter()
            .find(|(_, _, pose)| pose.frame == frame)
            .map(|(entity, height_field, _)| (entity, height_field.0.surface_key()))
    }

    /// Return a complete comparison key only when every analytic terrain has
    /// its pose in the active physics frame. Missing or retired poses must go
    /// through the normal ray-query diagnostic path, not a stale cache.
    pub fn ray_surface_key(&self) -> Option<TerrainRaySurfaceKey> {
        let (frame, _) = self.frame()?;
        let entries = self
            .terrains
            .iter()
            .filter(|(_, _, pose)| pose.frame == frame)
            .map(|(entity, height, pose)| {
                (entity, height.0.surface_key(), pose.position, pose.rotation)
            })
            .collect::<Vec<_>>();
        (entries.len() == self.all_terrains.iter().count())
            .then_some(TerrainRaySurfaceKey { frame, entries })
    }

    /// Capture the current immutable terrain oracles and their active-frame
    /// poses for bounded background presentation work.
    pub fn snapshot(&self) -> Option<TerrainSurfaceSnapshot> {
        let (frame, _) = self.frame()?;
        let terrains = self
            .terrains
            .iter()
            .filter(|(_, _, pose)| pose.frame == frame)
            .map(|(entity, height_field, pose)| TerrainSurfaceSnapshotEntry {
                entity,
                oracle: height_field.0.clone(),
                position: pose.position,
                rotation: pose.rotation,
            })
            .collect();
        Some(TerrainSurfaceSnapshot { frame, terrains })
    }

    /// Whether the composed terrain sweep owns this native collider.
    pub fn is_native_terrain_collider(&self, entity: Entity) -> bool {
        self.all_terrains.contains(entity) || self.native_tiles.contains(entity)
    }

    /// Sweep a camera sphere against every composed terrain in the active frame.
    /// Bounds certify the clear prefix. Contact requires an actual solid
    /// witness within `radius_m + tolerance_m` of its admitted endpoint;
    /// `tolerance_m` measures geometric separation, including at grazing angles.
    pub fn sweep_sphere(
        &self,
        start: GridPos,
        end: GridPos,
        radius_m: f64,
        tolerance_m: f64,
        max_work: usize,
    ) -> TerrainSphereSweep {
        let unavailable = |reason: String| TerrainSphereSweep::Unavailable { reason };
        if !start.0.is_finite()
            || !end.0.is_finite()
            || !radius_m.is_finite()
            || radius_m <= 0.0
            || !tolerance_m.is_finite()
            || tolerance_m <= 0.0
            || tolerance_m >= radius_m
        {
            return unavailable("invalid terrain camera sphere sweep".into());
        }
        if !self.has_terrain() {
            return TerrainSphereSweep::Clear;
        }
        if max_work == 0 {
            return unavailable("terrain camera sweep has no work budget".into());
        }
        let Some((frame, _)) = self.frame() else {
            return unavailable("terrain camera sweep has no active frame".into());
        };
        if self
            .terrains
            .iter()
            .filter(|(_, _, pose)| pose.frame == frame)
            .count()
            != self.all_terrains.iter().count()
        {
            return unavailable("terrain camera sweep has unresolved terrain frame".into());
        }
        let mut entries = self.terrains.iter().collect::<Vec<_>>();
        entries.sort_by_key(|(entity, _, _)| entity.to_bits());
        let mut remaining = max_work;
        let mut best: Option<TerrainSphereHit> = None;
        let mut overlap: Option<(TerrainSphereHit, f64)> = None;
        let mut escape_allowed = true;
        for (entity, terrain, pose) in entries {
            let inverse = pose.rotation.inverse();
            let a = inverse * (start.0 - pose.position);
            let b = inverse * (end.0 - pose.position);
            let delta = b - a;
            let local = match camera_sweep::sweep(
                &terrain.0,
                a,
                b,
                radius_m,
                tolerance_m,
                &mut remaining,
            ) {
                Ok(local) => local,
                Err(reason) => {
                    return unavailable(format!(
                        "{reason}; terrain={entity:?}; frame={frame:?}; source_key={:#018x}",
                        terrain.0.surface_key()
                    ));
                }
            };
            let Some(local) = local else { continue };
            let upward = terrain_up_translation(delta, tolerance_m);
            // A requested translation along local terrain up increases the
            // distance to every terrain column. Initial touching can separate
            // without suppressing subsequent prop/other-terrain queries.
            if local.time == 0.0 && local.penetration <= tolerance_m && upward {
                continue;
            }
            let hit = TerrainSphereHit {
                terrain: entity,
                frame,
                source_key: terrain.0.surface_key(),
                time: local.time,
                point: GridPos(pose.position + pose.rotation * local.point),
                normal: pose.rotation * local.normal,
            };
            if local.penetration > tolerance_m {
                escape_allowed &= upward;
                if overlap
                    .as_ref()
                    .is_none_or(|(_, depth)| local.penetration > *depth)
                {
                    overlap = Some((hit, local.penetration));
                }
            } else if best.is_none_or(|previous| hit.time < previous.time) {
                best = Some(hit);
            }
        }
        if let Some((hit, penetration_m)) = overlap {
            // An escape may not cross a second, initially clear terrain.
            escape_allowed &= best.is_none();
            TerrainSphereSweep::InitialOverlap {
                hit,
                penetration_m,
                escape_allowed,
            }
        } else {
            best.map_or(TerrainSphereSweep::Clear, TerrainSphereSweep::Hit)
        }
    }

    /// Interpret an annotation query in its owning terrain's local plane.
    pub fn terrain_local_point(
        &self,
        terrain: Entity,
        point: GridPos,
    ) -> Option<bevy::math::DVec2> {
        let (_, _, pose) = self.terrains.get(terrain).ok()?;
        let (frame, _) = self.frame()?;
        if pose.frame != frame {
            return None;
        }
        let local = pose.rotation.inverse() * (point.0 - pose.position);
        Some(bevy::math::DVec2::new(local.x, local.z))
    }

    /// Convert a render-space point into the grid frame — the boundary crossing
    /// every screen-space tool makes exactly once, at the top.
    pub fn to_grid(&self, render_point: RenderPos) -> Option<GridPos> {
        let (_, grid) = self.frame()?;
        Some(lunco_spatial::coords::render_to_grid_absolute(
            grid,
            render_point,
        ))
    }

    /// Convert a complete render-space ray into the active physics frame.
    ///
    /// A point conversion alone is insufficient: a nested site grid may be
    /// rotated relative to the render frame, so carrying the render direction
    /// across unchanged makes terrain and Avian casts diverge. Screen tools use
    /// this once and keep both values together for every downstream query.
    pub fn ray_to_grid(&self, origin: RenderPos, direction: Dir3) -> Option<(GridPos, Dir3)> {
        let (_, grid) = self.frame()?;
        let origin = lunco_spatial::coords::render_to_grid_absolute(grid, origin);
        let inverse = grid.local_floating_origin().grid_transform().inverse();
        let direction = inverse
            .transform_vector3(direction.as_dvec3())
            .normalize_or_zero();
        Some((origin, Dir3::new(direction.as_vec3()).ok()?))
    }

    /// Surface height (grid-absolute Y) under a grid-absolute point, from
    /// whichever DEM covers it. `None` when no terrain covers this (x, z).
    ///
    /// The point's own Y is ignored: this asks "how high is the ground here?",
    /// not "is this point above it?".
    pub fn height_at(&self, p: GridPos) -> Option<f64> {
        let (frame, _) = self.frame()?;
        self.terrains.iter().find_map(|(_, terrain, pose)| {
            if pose.frame != frame {
                return None;
            }
            let posed = PosedTerrain {
                oracle: terrain.0.as_ref(),
                position: pose.position,
                rotation: pose.rotation,
            };
            Some(posed.frame_height(posed.local_at(p.0.x, p.0.z)?))
        })
    }

    /// Sample the analytic surface point and its frame-correct normal together.
    ///
    /// Consumers that need geometry on the surface must use this method rather
    /// than combining [`Self::height_at`] with a second normal calculation. The
    /// terrain pose is applied to both values here, so a rotated or nested DEM
    /// cannot produce a point in one frame and a normal in another.
    pub fn sample_surface(&self, p: GridPos, eps: f64) -> Option<SurfaceSample> {
        let (frame, _) = self.frame()?;
        self.terrains.iter().find_map(|(entity, terrain, pose)| {
            if pose.frame != frame {
                return None;
            }
            sample_terrain_surface(
                entity,
                terrain.0.as_ref(),
                pose.position,
                pose.rotation,
                p,
                eps,
            )
        })
    }

    /// Terrain-local up in the active physics frame for an identified surface.
    pub fn terrain_up(&self, terrain: Entity) -> Option<DVec3> {
        let (frame, _) = self.frame()?;
        let (_, _, pose) = self.terrains.get(terrain).ok()?;
        (pose.frame == frame).then(|| pose.rotation * DVec3::Y)
    }

    /// Slope angle under a grid-absolute point, in radians.
    ///
    /// This keeps seminar/runtime diagnostics on the same analytic terrain
    /// authority as placement and route planning; render-overlay normals are
    /// view/LOD dependent and are not suitable for a measured grade.
    pub fn slope_at(&self, p: GridPos, eps: f64) -> Option<f64> {
        self.sample_surface(p, eps)
            .map(|sample| libm::acos(sample.normal.dot(DVec3::Y).clamp(-1.0, 1.0)))
    }

    /// [`Self::height_at`] plus which terrain answered.
    pub fn sample(&self, p: GridPos) -> Option<(Entity, f64)> {
        self.sample_surface(p, 1.0)
            .map(|sample| (sample.terrain, sample.point.0.y))
    }

    /// Nearest analytic surface hit along a grid-absolute ray, across all DEMs.
    ///
    /// This — not a physics raycast — is the ground truth for placement UI: the
    /// terrain's colliders exist only in a streamed ring around dynamic bodies
    /// and are band-limited below the drawn micro-relief, so a collider cast over
    /// open ground either misses entirely or reports a surface above the drawn
    /// one. Returns an error when a present terrain has no complete pose in the
    /// active frame or its surface cannot be certified.
    pub fn raycast(
        &self,
        origin: GridPos,
        direction: Dir3,
        max_distance: f64,
    ) -> Result<Option<SurfaceHit>, String> {
        self.raycast_with_clearance(origin, direction, max_distance, 0.0)
    }

    /// Raycast against the surface offset along each terrain's local up axis.
    /// The returned point lies on that offset surface in the active frame.
    pub fn raycast_with_clearance(
        &self,
        origin: GridPos,
        direction: Dir3,
        max_distance: f64,
        clearance: f64,
    ) -> Result<Option<SurfaceHit>, String> {
        if !origin.0.is_finite() || !clearance.is_finite() || clearance < 0.0 {
            return Err("invalid terrain surface ray origin or clearance".into());
        }
        if !max_distance.is_finite() && max_distance != f64::INFINITY || max_distance <= 0.0 {
            return Err(
                "terrain surface ray distance must be positive and finite or unbounded".into(),
            );
        }
        if !self.has_terrain() {
            return Ok(None);
        }
        let (frame, _) = self
            .frame()
            .ok_or("terrain ray has no active physics frame")?;
        let frame_direction = direction.as_dvec3();
        let mut best: Option<SurfaceHit> = None;
        let mut matched = 0usize;
        for (entity, hf, pose) in self.terrains.iter() {
            if pose.frame != frame {
                continue;
            }
            matched += 1;
            let (terrain_position, terrain_rotation) = (pose.position, pose.rotation);
            let inverse = terrain_rotation.inverse();
            let local_origin = inverse * (origin.0 - terrain_position) - DVec3::Y * clearance;
            let local_direction = inverse * frame_direction;
            let Some(local_point) =
                crate::oracle::raycast_surface(&hf.0, local_origin, local_direction, max_distance)?
            else {
                continue;
            };
            let point = terrain_position + terrain_rotation * (local_point + DVec3::Y * clearance);
            let distance = (point - origin.0).length();
            if best.is_none_or(|b| distance < b.distance) {
                best = Some(SurfaceHit {
                    point: GridPos(point),
                    frame,
                    distance,
                    terrain: entity,
                });
            }
        }
        if self.all_terrains.iter().count() != matched {
            return Err("terrain ray has an unresolved terrain in the active frame".into());
        }
        Ok(best)
    }

    /// Ray from a render-space origin (a camera/cursor ray) against the analytic
    /// surface. The origin is converted once, here, so callers never hand-roll
    /// the frame shift.
    pub fn raycast_render(
        &self,
        render_origin: RenderPos,
        direction: Dir3,
        max_distance: f64,
    ) -> Result<Option<SurfaceHit>, String> {
        if !render_origin.0.is_finite() {
            return Err("invalid terrain render-ray origin".into());
        }
        if !max_distance.is_finite() && max_distance != f64::INFINITY || max_distance <= 0.0 {
            return Err(
                "terrain surface ray distance must be positive and finite or unbounded".into(),
            );
        }
        if !self.has_terrain() {
            return Ok(None);
        }
        let (origin, direction) = self
            .ray_to_grid(render_origin, direction)
            .ok_or("terrain ray cannot resolve its active grid frame")?;
        self.raycast(origin, direction, max_distance)
    }

    /// Convert a point returned by [`Self::raycast`] back into the floating-origin
    /// render frame. Picking backends use this for `HitData::position`; keeping the
    /// conversion here prevents a renderer-facing caller from reconstructing the
    /// active grid origin and accidentally placing the hit in the wrong cell.
    pub fn to_render(&self, point: GridPos) -> Option<RenderPos> {
        let (_, grid) = self.frame()?;
        let local_origin = grid.local_floating_origin();
        let grid_relative = point.0 - grid.cell_to_float(&local_origin.cell());
        Some(RenderPos(
            local_origin
                .grid_transform()
                .transform_point3(grid_relative),
        ))
    }

    /// Split a grid-absolute point into the world grid's `(entity, cell, local)`
    /// so it can be spawned as a grid-direct child. The counterpart of
    /// [`Self::to_grid`] for the write side.
    pub fn grid_local(&self, p: GridPos) -> Option<(Entity, big_space::prelude::CellCoord, Vec3)> {
        let (entity, grid) = self.frame()?;
        let (cell, local) = grid.translation_to_grid(p.0);
        Some((entity, cell, local))
    }
}

/// Sample one oracle at a grid-absolute point, or `None` if the point lies
/// outside that DEM's square footprint.
///
/// The ONE place the footprint test and the sample live together. It is a free
/// function so the `&mut World` query providers ([`crate::query`]), which cannot
/// take a `SystemParam`, share this exact code instead of re-deriving the
/// footprint test — the re-derivation is what let two of them drift apart.
pub fn height_in_footprint(oracle: &crate::oracle::SurfaceOracle, p: GridPos) -> Option<f64> {
    let half = oracle.domain_half_extent() as f64;
    // Footprint test in the GRID frame — the oracle's own frame. No transform in
    // between (module docs).
    if p.0.x.abs() > half || p.0.z.abs() > half {
        return None;
    }
    Some(HeightSource::height_at(oracle, p.0.x, p.0.z))
}

/// Fit a rectangular footprint to a surface: probe four corners, average them
/// for the rest height, and derive the slope orientation.
///
/// `sample` returns the ground height under a grid-absolute corner. It is a
/// closure rather than a fixed source because the caller decides the precedence
/// between the analytic surface and physics colliders (over open ground the
/// oracle is exact; standing on a structure, the physics down-ray is what the
/// footprint rests on) — but the geometry below is one implementation, shared by
/// the placement preview and the committed placement, which used to be two
/// copies that could (and did) disagree.
pub fn fit_footprint(
    center: GridPos,
    forward_xz: DVec3,
    half_w: f64,
    half_l: f64,
    sample: impl Fn(DVec3) -> Option<f64>,
) -> Option<SurfaceFit> {
    let forward_xz = {
        let f = DVec3::new(forward_xz.x, 0.0, forward_xz.z);
        if f.length_squared() < 1e-5 {
            DVec3::NEG_Z
        } else {
            f.normalize()
        }
    };
    let right_xz = forward_xz.cross(DVec3::Y).normalize();

    let corners = [
        center.0 + forward_xz * half_l - right_xz * half_w, // FL
        center.0 + forward_xz * half_l + right_xz * half_w, // FR
        center.0 - forward_xz * half_l - right_xz * half_w, // RL
        center.0 - forward_xz * half_l + right_xz * half_w, // RR
    ];
    let heights: Vec<DVec3> = corners
        .iter()
        .map(|c| sample(*c).map(|y| DVec3::new(c.x, y, c.z)))
        .collect::<Option<_>>()?;
    let (fl, fr, rl, rr) = (heights[0], heights[1], heights[2], heights[3]);
    let avg_y = (fl.y + fr.y + rl.y + rr.y) / 4.0;

    let v_forward = ((fl - rl) + (fr - rr)) / 2.0;
    let v_right = ((fr - fl) + (rr - rl)) / 2.0;
    let mut normal = v_forward.cross(v_right);
    normal = if normal.length_squared() > 1e-5 {
        normal.normalize()
    } else {
        DVec3::Y
    };
    if normal.y < 0.0 {
        normal = -normal;
    }

    let mut spawn_forward = forward_xz - normal * forward_xz.dot(normal);
    spawn_forward = if spawn_forward.length_squared() < 1e-5 {
        forward_xz
    } else {
        spawn_forward.normalize()
    };
    let cross = spawn_forward.cross(normal);
    let spawn_right = if cross.length_squared() > 1e-5 {
        cross.normalize()
    } else {
        let mut perp = normal.cross(DVec3::X);
        if perp.length_squared() < 1e-5 {
            perp = normal.cross(DVec3::Z);
        }
        perp.normalize()
    };
    let spawn_backward = spawn_right.cross(normal).normalize();
    let rotation = Quat::from_mat3(&Mat3::from_cols(
        spawn_right.as_vec3(),
        normal.as_vec3(),
        spawn_backward.as_vec3(),
    ));

    Some(SurfaceFit {
        point: GridPos(DVec3::new(center.0.x, avg_y, center.0.z)),
        normal,
        rotation,
    })
}

/// Report a transformed terrain that has no streamed representation.
///
/// Streamed tiles and [`GridSurfaceQuery`] both compose the terrain owner's full
/// pose into its nearest grid. A static legacy mesh is different: its analytic
/// oracle has no independently authored transform contract, so a transformed
/// owner would make placement disagree with that mesh. Reports; never panics.
pub fn report_unreachable_dem_frame(
    added: Query<
        (
            Entity,
            &Transform,
            bevy::ecs::query::Has<crate::stream_viz::TerrainLodViz>,
        ),
        Added<DemHeightField>,
    >,
    names: Query<&Name>,
) {
    for (entity, transform, streams_tiles) in added.iter() {
        if streams_tiles {
            continue;
        }
        let moved = transform.translation.length() > 1e-3 || transform.rotation != Quat::IDENTITY;
        if !moved {
            continue;
        }
        let name = names
            .get(entity)
            .map(|n| n.as_str().to_string())
            .unwrap_or_else(|_| format!("{entity}"));
        warn!(
            "[terrain-frame] static-mesh DEM terrain '{name}' carries a transform \
             (translation {:?}, rotation {:?}) that its surface oracle does not: the \
             static oracle has no authored transform contract, so placement, \
             waypoints and sensors can disagree with the drawn mesh. \
             Enable tile streaming (`lunco:layer:lodViz`) or author the pose into the DEM.",
            transform.translation, transform.rotation,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::SurfaceOracle;
    use lunco_obstacle_field::field::HeightGrid;
    use std::sync::Arc;

    #[test]
    fn terrain_up_certificate_uses_source_axes_and_rejects_invalid_tolerance() {
        let tolerance = 0.0001;
        assert!(terrain_up_translation(DVec3::Y, tolerance));
        assert!(!terrain_up_translation(DVec3::NEG_Y, tolerance));
        assert!(!terrain_up_translation(
            DVec3::new(0.001, 1.0, 0.0),
            tolerance
        ));
        assert!(!terrain_up_translation(DVec3::Y, 0.0));
        assert!(!terrain_up_translation(DVec3::Y, f64::NAN));
        assert!(!terrain_up_translation(
            DVec3::splat(f64::INFINITY),
            tolerance
        ));
        let rotation =
            bevy::math::DQuat::from_rotation_x(0.4) * bevy::math::DQuat::from_rotation_z(-0.3);
        assert!(terrain_up_translation(
            rotation.inverse() * (rotation * DVec3::Y),
            tolerance
        ));
        assert!(!terrain_up_translation(rotation * DVec3::Y, tolerance));
    }

    /// A DEM whose heights are ABSOLUTE body-datum metres — the real shape of a
    /// site like Apollo 15, whose ground sits ~1.9 km below the datum. Every
    /// pre-existing test used a terrain at y ≈ 0, where a frame bug and a correct
    /// implementation give the same answer; that is exactly why this class of bug
    /// survived three separate fixes.
    const SITE_ELEVATION: f64 = -1931.0;

    fn flat_dem_at(elevation: f64, half_extent: f32) -> Arc<SurfaceOracle> {
        let res = 8;
        let grid = HeightGrid {
            res,
            half_extent,
            heights: vec![elevation; res * res],
        };
        Arc::new(SurfaceOracle::bare(Arc::new(grid)))
    }

    fn world_with_oracle(oracle: Arc<SurfaceOracle>) -> (App, Entity) {
        let mut app = App::new();
        let frame = app
            .world_mut()
            .spawn(lunco_spatial::WorldGridConfig::default().grid())
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let terrain = app
            .world_mut()
            .spawn((DemHeightField(oracle), Transform::IDENTITY, ChildOf(frame)))
            .id();
        let project = app
            .world_mut()
            .register_system(update_terrain_physics_frame_poses);
        app.world_mut().run_system(project).unwrap();
        (app, terrain)
    }

    fn world_with_terrain(elevation: f64) -> (App, Entity) {
        world_with_oracle(flat_dem_at(elevation, 500.0))
    }

    #[test]
    fn camera_sphere_reports_rotated_overlap_escape_and_missing_pose() {
        let (mut app, terrain) = world_with_terrain(0.0);
        let rotation = Quat::from_rotation_z(0.4);
        app.world_mut()
            .entity_mut(terrain)
            .insert(Transform::from_rotation(rotation));
        let project = app
            .world_mut()
            .register_system(update_terrain_physics_frame_poses);
        app.world_mut().run_system(project).unwrap();
        let up = rotation.as_dquat() * DVec3::Y;
        let system = app.world_mut().register_system(move |q: GridSurfaceQuery| {
            (
                q.sweep_sphere(GridPos(up * 0.01), GridPos(up), 0.025, 0.0001, 4096),
                q.sweep_sphere(GridPos(up * 0.01), GridPos(up * 0.005), 0.025, 0.0001, 4096),
                q.sweep_sphere(GridPos(up), GridPos(up * 0.01), 0.025, 0.0001, 1),
            )
        });
        let (escape, inward, budget) = app.world_mut().run_system(system).unwrap();
        assert!(matches!(
            escape,
            TerrainSphereSweep::InitialOverlap {
                escape_allowed: true,
                ..
            }
        ));
        assert!(matches!(
            inward,
            TerrainSphereSweep::InitialOverlap {
                escape_allowed: false,
                ..
            }
        ));
        assert!(matches!(budget, TerrainSphereSweep::Unavailable { .. }));
        app.world_mut()
            .spawn(DemHeightField(flat_dem_at(0.0, 10.0)));
        let system = app.world_mut().register_system(|q: GridSurfaceQuery| {
            q.sweep_sphere(
                GridPos(DVec3::Y),
                GridPos(DVec3::Y * 2.0),
                0.025,
                0.0001,
                4096,
            )
        });
        assert!(matches!(
            app.world_mut().run_system(system).unwrap(),
            TerrainSphereSweep::Unavailable { .. }
        ));
    }

    #[test]
    fn camera_sphere_uses_registered_regional_source() {
        use lunco_geotiff::{GeoFrame, GeoTransform};
        use lunco_terrain_bake::regional::RegisteredRegionalSurface;
        let local = Arc::new(HeightGrid::new_flat(9, 2.0));
        let mut regional = HeightGrid::new_flat(17, 8.0);
        regional.heights.fill(3.0);
        let geo = |half: f64, res| {
            GeoTransform::centred_square(half * 2.0, res, 1_737_400.0, 26.0, 3.0)
                .with_frame(GeoFrame::MoonMe)
        };
        let source = RegisteredRegionalSurface::new(
            local,
            geo(2.0, 9),
            Arc::new(regional),
            geo(8.0, 17),
            1.0,
            0.0,
        )
        .unwrap();
        let (mut app, _) = world_with_oracle(Arc::new(SurfaceOracle::registered(
            Arc::new(source),
            Vec::new(),
        )));
        let system = app.world_mut().register_system(|q: GridSurfaceQuery| {
            (
                q.sweep_sphere(
                    GridPos(DVec3::new(5.0, 2.0, 0.0)),
                    GridPos(DVec3::new(7.0, 2.0, 0.0)),
                    0.025,
                    0.0001,
                    8192,
                ),
                q.sweep_sphere(
                    GridPos(DVec3::new(5.0, 8.0, 0.0)),
                    GridPos(DVec3::new(7.0, 8.0, 0.0)),
                    0.025,
                    0.0001,
                    8192,
                ),
            )
        });
        let (inside, above) = app.world_mut().run_system(system).unwrap();
        assert!(matches!(
            inside,
            TerrainSphereSweep::InitialOverlap {
                escape_allowed: false,
                ..
            }
        ));
        assert!(matches!(above, TerrainSphereSweep::Clear));
    }

    #[test]
    fn height_at_returns_absolute_elevation() {
        let (mut app, _) = world_with_terrain(SITE_ELEVATION);
        let sys = app.world_mut().register_system(|q: GridSurfaceQuery| {
            q.height_at(GridPos(DVec3::new(10.0, 0.0, -20.0)))
        });
        let got = app.world_mut().run_system(sys).unwrap();
        assert_eq!(got, Some(SITE_ELEVATION));
    }

    #[test]
    fn slope_at_uses_the_same_grid_absolute_terrain_authority() {
        let (mut app, _) = world_with_terrain(SITE_ELEVATION);
        let sys = app.world_mut().register_system(|q: GridSurfaceQuery| {
            q.slope_at(GridPos(DVec3::new(10.0, 0.0, -20.0)), 1.0)
        });
        let got = app.world_mut().run_system(sys).unwrap();
        assert_eq!(got, Some(0.0));
    }

    #[test]
    fn sample_surface_returns_the_point_and_normal_in_one_active_frame() {
        let res = 9;
        let half_extent = 40.0_f32;
        let spacing = 2.0 * half_extent as f64 / (res as f64 - 1.0);
        let heights = (0..res * res)
            .map(|index| {
                let x = (index % res) as f64 * spacing - half_extent as f64;
                2.0 + 0.5 * x
            })
            .collect();
        let oracle = Arc::new(SurfaceOracle::bare(Arc::new(HeightGrid {
            res,
            half_extent,
            heights,
        })));
        let (mut app, _) = world_with_oracle(oracle);
        let sys = app.world_mut().register_system(|q: GridSurfaceQuery| {
            q.sample_surface(GridPos(DVec3::new(3.0, 999.0, -7.0)), 0.5)
        });
        let sample = app
            .world_mut()
            .run_system(sys)
            .unwrap()
            .expect("the sloped DEM covers the query");

        assert!((sample.point.0.y - 3.5).abs() < 1.0e-6);
        assert!((sample.normal - DVec3::new(-0.5, 1.0, 0.0).normalize()).length() < 1.0e-6);
    }

    #[test]
    fn clearance_cast_uses_the_terrain_local_up_axis() {
        let (mut app, terrain) = world_with_terrain(0.0);
        let rotation = Quat::from_rotation_z(0.4);
        app.world_mut()
            .entity_mut(terrain)
            .insert(Transform::from_rotation(rotation));
        let project = app
            .world_mut()
            .register_system(update_terrain_physics_frame_poses);
        app.world_mut().run_system(project).unwrap();
        let up = rotation.as_dquat() * DVec3::Y;
        let origin = GridPos(up * 10.0);
        let direction = Dir3::new((-up).as_vec3()).unwrap();
        let sys = app.world_mut().register_system(move |q: GridSurfaceQuery| {
            q.raycast_with_clearance(origin, direction, 20.0, 0.5)
        });
        let hit = app
            .world_mut()
            .run_system(sys)
            .unwrap()
            .unwrap()
            .expect("offset terrain hit");
        assert!((hit.distance - 9.5).abs() < 0.001);
        assert!((hit.point.0 - up * 0.5).length() < 0.001);
    }

    #[test]
    fn raycast_from_above_hits_the_absolute_surface() {
        let (mut app, _) = world_with_terrain(SITE_ELEVATION);
        // Origin 100 m above the real ground — not 100 m above y=0, which is
        // 1.9 km up and would still "work" under the old frame confusion.
        let origin = GridPos(DVec3::new(0.0, SITE_ELEVATION + 100.0, 0.0));
        let sys = app
            .world_mut()
            .register_system(move |q: GridSurfaceQuery| q.raycast(origin, Dir3::NEG_Y, 1000.0));
        let hit = app
            .world_mut()
            .run_system(sys)
            .unwrap()
            .unwrap()
            .expect("hit");
        assert!((hit.point.0.y - SITE_ELEVATION).abs() < 0.05, "{hit:?}");
        assert!((hit.distance - 100.0).abs() < 0.05, "{hit:?}");
    }

    /// The regression: a ray aimed at the ground from a realistic altitude must
    /// hit. Under the old spawn-path implementation the ray was pushed through
    /// the terrain's render `GlobalTransform` first, which offset it by the
    /// terrain's world position (~one `big_space` cell at an elevated site) and
    /// this returned `None` — "the ghost never appears".
    #[test]
    fn shallow_ray_over_open_ground_hits() {
        let (mut app, _) = world_with_terrain(SITE_ELEVATION);
        let origin = GridPos(DVec3::new(-300.0, SITE_ELEVATION + 60.0, -300.0));
        let dir = Dir3::new(Vec3::new(0.6, -0.2, 0.77)).unwrap();
        let sys = app
            .world_mut()
            .register_system(move |q: GridSurfaceQuery| q.raycast(origin, dir, f64::INFINITY));
        let hit = app.world_mut().run_system(sys).unwrap().unwrap();
        assert!(hit.is_some(), "shallow cursor ray found no ground");
        assert!((hit.unwrap().point.0.y - SITE_ELEVATION).abs() < 0.05);
    }

    #[test]
    fn no_terrain_is_distinguishable_from_no_hit() {
        let mut app = App::new();
        let sys = app.world_mut().register_system(|q: GridSurfaceQuery| {
            (
                q.has_terrain(),
                q.height_at(GridPos(DVec3::ZERO)),
                q.raycast(GridPos(DVec3::ZERO), Dir3::NEG_Y, 10.0),
                q.raycast_render(RenderPos(DVec3::ZERO), Dir3::NEG_Y, 10.0),
            )
        });
        let (has, height, grid_ray, render_ray) = app.world_mut().run_system(sys).unwrap();
        assert!(!has);
        assert_eq!(height, None);
        assert_eq!(grid_ray.unwrap(), None);
        assert_eq!(render_ray.unwrap(), None);
    }

    #[test]
    fn raycast_refuses_an_unresolved_terrain() {
        let (mut app, _) = world_with_terrain(SITE_ELEVATION);
        app.world_mut()
            .spawn(DemHeightField(flat_dem_at(0.0, 10.0)));
        let system = app.world_mut().register_system(|q: GridSurfaceQuery| {
            q.raycast(
                GridPos(DVec3::new(0.0, SITE_ELEVATION + 100.0, 0.0)),
                Dir3::NEG_Y,
                1000.0,
            )
        });

        let error = app
            .world_mut()
            .run_system(system)
            .unwrap()
            .expect_err("an unprojected DEM must not become a terrain miss");
        assert!(error.contains("unresolved terrain"), "{error}");
    }

    #[test]
    fn surface_key_identifies_the_active_analytic_surface() {
        let (mut app, terrain) = world_with_terrain(SITE_ELEVATION);
        let sys = app
            .world_mut()
            .register_system(|q: GridSurfaceQuery| q.surface_key());
        let key = app
            .world_mut()
            .run_system(sys)
            .unwrap()
            .expect("active terrain must expose a cache identity");

        assert_eq!(key.0, terrain);
    }

    #[test]
    fn ray_surface_identity_requires_current_oracles_and_projected_poses() {
        let (mut app, terrain) = world_with_terrain(SITE_ELEVATION);
        let query = app
            .world_mut()
            .register_system(|q: GridSurfaceQuery| q.ray_surface_key());
        let original = app.world_mut().run_system(query).unwrap().unwrap();
        assert!(app.world_mut().run_system(query).unwrap().as_ref() == Some(&original));
        app.world_mut()
            .entity_mut(terrain)
            .insert(DemHeightField(flat_dem_at(2.0, 500.0)));
        let edited = app.world_mut().run_system(query).unwrap().unwrap();
        assert!(edited != original);
        app.world_mut()
            .entity_mut(terrain)
            .insert(Transform::from_translation(Vec3::Y));
        let project = app
            .world_mut()
            .register_system(update_terrain_physics_frame_poses);
        app.world_mut().run_system(project).unwrap();
        let moved = app.world_mut().run_system(query).unwrap().unwrap();
        assert!(moved != edited);
        app.world_mut()
            .entity_mut(terrain)
            .remove::<TerrainPoseInPhysicsFrame>();
        assert!(app.world_mut().run_system(query).unwrap().is_none());
    }

    #[test]
    fn fit_footprint_rests_on_the_sampled_surface() {
        let center = GridPos(DVec3::new(0.0, 0.0, 0.0));
        let fit = fit_footprint(center, DVec3::NEG_Z, 1.5, 1.5, |_| Some(SITE_ELEVATION));
        let fit = fit.expect("all four corners have a surface sample");
        assert!((fit.point.0.y - SITE_ELEVATION).abs() < 1e-9);
        assert!((fit.normal - DVec3::Y).length() < 1e-9);
    }

    #[test]
    fn fit_footprint_tilts_with_the_slope() {
        let center = GridPos(DVec3::ZERO);
        // Ground rising towards +x at 45°.
        let fit = fit_footprint(center, DVec3::NEG_Z, 1.0, 1.0, |c| Some(c.x));
        let fit = fit.expect("all four corners have a surface sample");
        assert!(fit.normal.y > 0.0);
        assert!(fit.normal.x < 0.0, "normal must lean away from the rise");
    }

    #[test]
    fn fit_footprint_rejects_missing_corner_samples() {
        let fit = fit_footprint(GridPos(DVec3::ZERO), DVec3::NEG_Z, 1.0, 1.0, |corner| {
            (corner.x >= 0.0).then_some(0.0)
        });
        assert!(
            fit.is_none(),
            "missing corner data must not become center height"
        );
    }
}
