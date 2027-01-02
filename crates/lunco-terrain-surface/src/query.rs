//! Terrain spatial-query providers — expose the analytic DEM height field to the
//! API / scripting surface as generic geometry queries: `query("TerrainHeight",
//! #{x, z})` (one point), `query("TerrainHeights", #{points})` (a bounded batch),
//! `query("TerrainField", #{field, x, z, half})` (a raster
//! region) and `query("TerrainRaycast", #{origin, ...})` (does relief block a ray).
//!
//! These are the read-side twin of the `#[Command]` bus, registered into
//! `lunco_api`'s [`ApiQueryRegistry`] the same way `lunco-mobility` registers its
//! physics-backed `Raycast`/`GroundHeight` providers. A rhai scenario reaches them
//! generically via `query("TerrainHeight", #{x: 12.0, z: -8.0})`; HTTP/MCP callers
//! via an `ExecuteCommand` named `TerrainHeight`.
//!
//! `TerrainRaycast` is deliberately **domain-free** (docs 10/11): it answers
//! "does relief block this ray?" over the retained surface oracle. Its
//! conservative raster-cell query is also used by viewport picking and camera
//! clearance, so all three are independent of collider and visual-LOD residency.
//! The scheduled comms pair sweep uses the generic sampled `HeightSource` kernel
//! to bound work across endpoint pairs.
//!
//! **Why a dedicated provider instead of `GroundHeight`.** `GroundHeight` casts a
//! ray straight down against avian colliders — so it only answers once the
//! physics collider for that spot has been built/streamed, and it pays a raycast.
//! This provider reads the authoritative [`HeightSource`] (the retained DEM grid)
//! *directly*: it works before any collider streams in, returns the analytic
//! normal + slope in one call, and is avian-free. The terrain grid is a pure
//! function of position, so the answer is deterministic across peers.

use std::borrow::Cow;
use std::sync::Arc;

use bevy::ecs::query::QueryState;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_api::queries::{
    ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_array,
    api_param_f64, api_param_str, api_param_u64,
};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_core::GlobalEntityIndex;
use lunco_spatial::coords::GridPos;
use lunco_terrain_core::{
    AspectField, ElevationField, HeightSource, SlopeField, Square, SurfaceField, field_map,
};

use crate::oracle::DemHeightField;
use crate::oracle::SurfaceOracle;
use crate::stream_viz::{TerrainDetailDemands, TerrainStreamStatus};
use crate::surface_query::{PosedTerrain, TerrainPoseInPhysicsFrame};

/// Largest raster a single `TerrainField` query may materialise per side (256×256 =
/// 65 k texels). A deliberate readback for a tool/analyst, not a streaming path — the
/// cap just bounds one response payload; larger coverage is a tiled/streamed concern.
const FIELD_MAX_RES: usize = 256;
/// Maximum points returned by one analytic terrain sample request.
const HEIGHTS_MAX_POINTS: usize = 4096;

/// One analytic terrain with its committed pose in the active physics frame.
struct PlacedTerrain {
    entity: Entity,
    oracle: Arc<SurfaceOracle>,
    position: DVec3,
    rotation: DQuat,
}

impl PlacedTerrain {
    fn new((entity, field, pose): (Entity, &DemHeightField, &TerrainPoseInPhysicsFrame)) -> Self {
        Self {
            entity,
            oracle: field.0.clone(),
            position: pose.position,
            rotation: pose.rotation,
        }
    }

    fn posed(&self) -> PosedTerrain<'_> {
        PosedTerrain {
            oracle: self.oracle.as_ref(),
            position: self.position,
            rotation: self.rotation,
        }
    }
}

/// The analytic DEM terrains of a World at one moment. Every query that reports
/// the height of the ground samples it here.
///
/// A terrain counts from the moment its pose in the active physics frame is
/// published. Until then it is still loading, and no place on it is known.
pub struct TerrainHeightSampler {
    terrains: Vec<PlacedTerrain>,
    /// Central-difference step for normals, metres; the DEM sample spacing when
    /// the caller names none.
    eps: Option<f64>,
}

/// The ground at one grid-absolute `(x, z)`.
#[derive(Clone, Copy, Debug)]
pub struct TerrainHeightSample {
    /// The terrain that covers the point.
    pub terrain: Entity,
    /// Grid-absolute height, metres.
    pub height: f64,
    /// Unit surface normal.
    pub normal: [f64; 3],
    /// Angle of the normal from vertical, radians.
    pub slope: f64,
}

impl TerrainHeightSampler {
    /// Take the terrains of `world`, with the optional `eps` of `params`.
    /// `query_name` names the caller in errors.
    pub fn new(world: &World, params: &ApiValue, query_name: &str) -> Result<Self, ApiQueryError> {
        Ok(Self {
            eps: optional_height_eps(params, query_name)?,
            terrains: placed_terrains(world, query_name)?,
        })
    }

    /// Take terrains that a system has already queried, with the DEM sample
    /// spacing as the step for normals.
    pub fn of_terrains<'a>(
        terrains: impl IntoIterator<Item = (Entity, &'a DemHeightField, &'a TerrainPoseInPhysicsFrame)>,
    ) -> Self {
        Self {
            eps: None,
            terrains: terrains.into_iter().map(PlacedTerrain::new).collect(),
        }
    }

    /// The ground at grid-absolute `(x, z)`, or `None` when no DEM covers it.
    pub fn sample(&self, x: f64, z: f64) -> Option<TerrainHeightSample> {
        self.terrains.iter().find_map(|terrain| {
            let posed = terrain.posed();
            let local = posed.local_at(x, z)?;
            let eps = self
                .eps
                .unwrap_or_else(|| f64::from(terrain.oracle.spacing()));
            let normal = posed.normal(local, eps);
            Some(TerrainHeightSample {
                terrain: terrain.entity,
                height: posed.frame_height(local),
                normal: normal.to_array(),
                slope: libm::acos(normal.y.clamp(-1.0, 1.0)),
            })
        })
    }
}

impl TerrainHeightSample {
    /// The terrain's public API id, or `None` when it is not registered.
    pub fn api_id(&self, world: &World) -> Option<u64> {
        world
            .get_resource::<GlobalEntityIndex>()
            .and_then(|registry| registry.id_of(self.terrain))
            .map(|global_id| global_id.get())
    }

    fn to_api(self, world: &World) -> ApiValue {
        api_value!({
            "found": true,
            "height": self.height,
            "normal": api_value!([self.normal[0], self.normal[1], self.normal[2]]),
            "slope": self.slope,
            "entity": self.api_id(world),
        })
    }
}

fn placed_terrains(world: &World, query_name: &str) -> Result<Vec<PlacedTerrain>, ApiQueryError> {
    let Some(mut query) =
        QueryState::<(Entity, &DemHeightField, &TerrainPoseInPhysicsFrame)>::try_new(world)
    else {
        return Err(ApiQueryError::new(
            ApiErrorCode::InternalError,
            format!("{query_name}: DEM query is unavailable"),
        ));
    };
    Ok(query.iter(world).map(PlacedTerrain::new).collect())
}

fn optional_height_eps(params: &ApiValue, query_name: &str) -> Result<Option<f64>, ApiQueryError> {
    let Some(value) = params.get("eps") else {
        return Ok(None);
    };
    let eps = value.as_f64().ok_or_else(|| {
        ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            format!("{query_name}: `eps` must be a number"),
        )
    })?;
    if !eps.is_finite() || eps <= 0.0 {
        return Err(ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            format!("{query_name}: `eps` must be finite and positive"),
        ));
    }
    Ok(Some(eps))
}

/// Resolve a field id (the stable [`SurfaceField::id`]) to a boxed instance. The set
/// mirrors `lunco_terrain_core`'s geometric fields; a caller naming an unknown field
/// gets an error rather than a silent empty raster.
fn field_by_id(id: &str) -> Option<Box<dyn SurfaceField>> {
    match id {
        "slope" => Some(Box::new(SlopeField)),
        "aspect" => Some(Box::new(AspectField)),
        "elevation" => Some(Box::new(ElevationField)),
        _ => None,
    }
}

/// `TerrainHeight` — analytic elevation / normal / slope at a world `(x, z)`,
/// read straight from the DEM height field (no physics raycast).
///
/// params: `{ x: f64, z: f64, eps?: f64 }` — `eps` is the central-difference step
/// (metres) for the normal/slope; defaults to the DEM sample spacing.
///
/// returns: `{ found, height, normal:[x,y,z], slope, entity }` where `slope` is
/// the angle from vertical in radians and `entity` is the terrain's API id (or
/// `null` if unregistered). `{ found: false }` when no DEM terrain covers the
/// point.
pub struct TerrainHeightProvider;

impl ApiQueryProvider for TerrainHeightProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "TerrainHeight"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let (Some(x), Some(z)) = (api_param_f64(params, "x"), api_param_f64(params, "z")) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainHeight: `x` and `z` required",
            ));
        };
        if !x.is_finite() || !z.is_finite() {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainHeight: `x` and `z` must be finite",
            ));
        }
        let ground = TerrainHeightSampler::new(world, params, "TerrainHeight")?;
        Ok(Some(ground.sample(x, z).map_or_else(
            || api_value!({ "found": false }),
            |sample| sample.to_api(world),
        )))
    }
}

/// `TerrainHeights` — evaluate many independent world `(x, z)` points against
/// one snapshot of the analytic DEM providers.
///
/// params: `{ points: [[x, z], ...], eps?: f64 }`, capped at 4096 points.
/// Returns an array with the same order and one `TerrainHeight` result shape per
/// input point. This avoids rebuilding the ECS query and crossing the Rhai/API
/// boundary once per ribbon vertex.
pub struct TerrainHeightsProvider;

impl ApiQueryProvider for TerrainHeightsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "TerrainHeights"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let points = api_param_array(params, "points").ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainHeights: `points` must be an array of [x, z] pairs",
            )
        })?;
        if points.len() > HEIGHTS_MAX_POINTS {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!(
                    "TerrainHeights: {} points exceeds the limit of {HEIGHTS_MAX_POINTS}",
                    points.len()
                ),
            ));
        }
        let mut coordinates = Vec::with_capacity(points.len());
        for (index, value) in points.iter().enumerate() {
            let ApiValue::Array(pair) = value else {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    format!("TerrainHeights: points[{index}] must be an [x, z] pair"),
                ));
            };
            if pair.len() != 2 {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    format!("TerrainHeights: points[{index}] must contain exactly two values"),
                ));
            }
            let (Some(x), Some(z)) = (pair[0].as_f64(), pair[1].as_f64()) else {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    format!("TerrainHeights: points[{index}] values must be numbers"),
                ));
            };
            if !x.is_finite() || !z.is_finite() {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    format!("TerrainHeights: points[{index}] values must be finite"),
                ));
            }
            coordinates.push((x, z));
        }
        let ground = TerrainHeightSampler::new(world, params, "TerrainHeights")?;
        let results = coordinates
            .into_iter()
            .map(|(x, z)| {
                ground.sample(x, z).map_or_else(
                    || api_value!({ "found": false }),
                    |sample| sample.to_api(world),
                )
            })
            .collect();
        Ok(Some(ApiValue::Array(results)))
    }
}

/// `TerrainField` — materialise a [`SurfaceField`] (slope / aspect / elevation) to a
/// row-major `res × res` raster over a world-space square, read straight from the DEM
/// height field. The **headless, tool-facing** twin of `TerrainHeight`: where that
/// answers one point, this answers a region, so a rover planner / GIS export / the
/// render VIEW all read the SAME derived numbers (fields are data; render is one
/// consumer — see `docs/architecture/terrain-layered-rendering.md`).
///
/// params: `{ field: "slope"|"aspect"|"elevation", x: f64, z: f64, half: f64,
/// res?: usize }` — `(x, z)` is the region centre (world), `half` its half side
/// (metres), `res` the per-side texel count (default 64, capped at
/// [`FIELD_MAX_RES`]). The finite-difference step is the field raster's own cell size
/// ([`field_map`]), matching the derived-map / tile-UV convention.
///
/// returns: `{ found, field, res, half, center:[x,z], min, max, data:[f32; res*res] }`
/// where `data` is row-major (row `iz` outer, `ix` inner), texel `(ix,iz)` sampled at
/// the texel centre. `{ found: false }` when the complete requested square is not
/// covered by one DEM. A finite footprint is required so a field never silently
/// turns an outside region into repeated edge terrain.
pub struct TerrainFieldProvider;

impl ApiQueryProvider for TerrainFieldProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "TerrainField"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let field_id = match params.get("field") {
            None => "slope",
            Some(_) => api_param_str(params, "field").ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainField: `field` must be a string",
                )
            })?,
        };
        let Some(field) = field_by_id(field_id) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("TerrainField: unknown field `{field_id}` (slope|aspect|elevation)"),
            ));
        };
        let (Some(x), Some(z), Some(half)) = (
            api_param_f64(params, "x"),
            api_param_f64(params, "z"),
            api_param_f64(params, "half"),
        ) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainField: `x`, `z`, `half` required",
            ));
        };
        if half.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainField: `half` must be > 0",
            ));
        }
        if !x.is_finite() || !z.is_finite() || !half.is_finite() {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainField: `x`, `z`, and `half` must be finite",
            ));
        }
        let res = match params.get("res") {
            None => 64,
            Some(_) => api_param_u64(params, "res")
                .map(|r| r.clamp(1, FIELD_MAX_RES as u64) as usize)
                .ok_or_else(|| {
                    ApiQueryError::new(
                        ApiErrorCode::DeserializationError,
                        "TerrainField: `res` must be an unsigned integer",
                    )
                })?,
        };
        // The first terrain that covers the whole region wins. The raster is
        // sampled in the active physics frame, so its elevation, slope and aspect
        // are those of the ground where it stands.
        for terrain in placed_terrains(world, "TerrainField")? {
            let posed = terrain.posed();
            let covered = [(-half, -half), (-half, half), (half, -half), (half, half)]
                .into_iter()
                .all(|(dx, dz)| posed.local_at(x + dx, z + dz).is_some());
            if !covered {
                continue;
            }
            let region = Square {
                center: [x, z],
                half,
            };
            let data = field_map(field.as_ref(), &posed, &region, res);
            let (mut min, mut max) = (f32::INFINITY, f32::NEG_INFINITY);
            for &v in &data {
                min = min.min(v);
                max = max.max(v);
            }
            return Ok(Some(api_value!({
                "found": true,
                "field": field_id,
                "res": res,
                "half": half,
                "center": api_value!([x, z]),
                "min": min,
                "max": max,
                "data": data,
            })));
        }

        Ok(Some(api_value!({ "found": false })))
    }
}

/// Read a `[x,y,z]` array or `{x,y,z}` map into a bare [`DVec3`] — for typed
/// values that are frame-free vectors (`dir`). `None` if malformed.
fn parse_vec3(v: Option<&ApiValue>) -> Option<DVec3> {
    let v = v?;
    if let ApiValue::Array(arr) = v {
        if arr.len() != 3 {
            return None;
        }
        let value = DVec3::new(arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?);
        return value.is_finite().then_some(value);
    }
    let value = DVec3::new(
        v.get("x")?.as_f64()?,
        v.get("y")?.as_f64()?,
        v.get("z")?.as_f64()?,
    );
    value.is_finite().then_some(value)
}

/// Read a typed API value as a GRID-ABSOLUTE point (`origin`/`target`).
fn parse_point(v: Option<&ApiValue>) -> Option<GridPos> {
    parse_vec3(v).map(GridPos)
}

/// `TerrainRaycast` — does terrain relief block a ray? Resolves the composed DEM
/// oracle at the terrain's pose in the grid-absolute frame; generic geometry, no physics, no domain.
///
/// params: `{ origin:[x,y,z], target:[x,y,z] }` **or** `{ origin, dir:[x,y,z],
/// max?:f64 }`. `origin`/`target`/`dir` also accept `{x,y,z}` maps. `max`
/// defaults to 1e6 m when only a `dir` is given.
///
/// returns: `{ hit }`, plus `{ distance, point:[x,y,z], entity }` on a hit —
/// `distance` in metres along the ray, `point` the world-space intercept. A
/// small vertical margin keeps an endpoint sitting ON the surface from
/// occluding itself (mirrors `segment_hits_sphere`). `{ hit:false }` when the
/// ray clears all relief or never crosses a DEM footprint. A modifier without
/// conservative height bounds produces a query error rather than `{ hit:false }`.
pub struct TerrainRaycastProvider;

impl ApiQueryProvider for TerrainRaycastProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "TerrainRaycast"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(origin) = parse_point(params.get("origin")) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainRaycast: `origin` [x,y,z] required",
            ));
        };
        if params.get("target").is_some()
            && (params.get("dir").is_some() || params.get("max").is_some())
        {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainRaycast: use either `target` or `dir` with optional `max`, not both forms",
            ));
        }
        // Direction is either implied by `target` (segment form, exact range) or
        // an explicit `dir` + `max` (ray form, for sensors/AI).
        let (dir, max) = if params.get("target").is_some() {
            let Some(target) = parse_point(params.get("target")) else {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainRaycast: `target` must be a [x,y,z] point",
                ));
            };
            let d = target - origin;
            let len = d.length();
            if !len.is_finite() {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainRaycast: `target` must be a finite distance from `origin`",
                ));
            }
            if len < 1e-6 {
                return Ok(Some(api_value!({ "hit": false })));
            }
            (d / len, len)
        } else if params.get("dir").is_some() {
            let Some(dir) = parse_vec3(params.get("dir")) else {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainRaycast: `dir` must be a [x,y,z] vector",
                ));
            };
            let d = dir.normalize_or_zero();
            if d.length_squared() < 0.5 {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainRaycast: `dir` must be non-zero",
                ));
            }
            let max = match params.get("max") {
                None => 1.0e6,
                Some(_) => api_param_f64(params, "max").ok_or_else(|| {
                    ApiQueryError::new(
                        ApiErrorCode::DeserializationError,
                        "TerrainRaycast: `max` must be a number",
                    )
                })?,
            };
            if !max.is_finite() || max <= 0.0 {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainRaycast: `max` must be finite and positive",
                ));
            }
            (d, max)
        } else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "TerrainRaycast: give `target` [x,y,z] or `dir` + `max`",
            ));
        };

        // Use the same composed-surface ray query as cursor picking. A bounded
        // failure is a query error, never an apparent clear ray.
        let mut best: Option<(f64, GridPos, Entity)> = None;
        for terrain in placed_terrains(world, "TerrainRaycast")? {
            let entity = terrain.entity;
            let inverse = terrain.rotation.inverse();
            let hit = crate::oracle::raycast_surface_distance(
                terrain.oracle.as_ref(),
                inverse * (origin.0 - terrain.position),
                inverse * dir,
                max,
                0.05,
            )
            .map_err(|error| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    format!("TerrainRaycast could not certify the surface: {error}"),
                )
            })?;
            if let Some(t) = hit {
                if best.is_none_or(|(bt, _, _)| t < bt) {
                    best = Some((t, origin + dir * t, entity));
                }
            }
        }

        match best {
            Some((dist, p, entity)) => {
                let api_entity = world
                    .get_resource::<GlobalEntityIndex>()
                    .and_then(|reg| reg.id_of(entity))
                    .map(|g| g.get());
                Ok(Some(api_value!({
                    "hit": true,
                    "distance": dist,
                    "point": api_value!([p.0.x, p.0.y, p.0.z]),
                    "entity": api_entity,
                })))
            }
            None => Ok(Some(api_value!({ "hit": false }))),
        }
    }
}

/// `TerrainLodStatus` — the live inputs and fulfilment state of the visual
/// terrain streamer. It reports the already-composed camera demands and the
/// selected-cover progress; it does not calculate coordinates or change LOD.
/// Camera `ready` requires the latest finalized demand to be settled and every
/// selected leaf to be current-generation and drawn. `presented_ready` describes
/// the retained drawable partition independently of that latest-demand fence.
///
/// The vertex arrays that a geometry query reads.
struct GeometryArrays<'a> {
    positions: Option<Cow<'a, [[f32; 3]]>>,
    morph: Option<Cow<'a, [[f32; 3]]>>,
    uvs: Option<Cow<'a, [[f32; 2]]>>,
    indices: Option<Vec<usize>>,
}

impl<'a> GeometryArrays<'a> {
    fn of_tile(surface: &crate::tile_surface::TileSurface) -> Self {
        let points = (0..surface.len()).filter_map(|index| surface.point(index));
        let (positions, morph): (Vec<_>, Vec<_>) =
            points.map(|[position, target]| (position, target)).unzip();
        let uvs = (0..surface.len()).filter_map(|index| surface.uv(index));
        Self {
            positions: Some(positions.into()),
            morph: Some(morph.into()),
            uvs: Some(uvs.collect()),
            indices: Some(
                (surface.topology.indices.iter())
                    .map(|&index| index as usize)
                    .collect(),
            ),
        }
    }

    fn of_mesh(mesh: &'a Mesh) -> Self {
        let vectors = |attribute| {
            mesh.try_attribute(attribute)
                .ok()
                .and_then(|values| values.as_float3())
                .map(Cow::Borrowed)
        };
        Self {
            positions: vectors(Mesh::ATTRIBUTE_POSITION),
            morph: vectors(lunco_materials::ATTRIBUTE_MORPH_TARGET),
            uvs: match mesh.try_attribute(Mesh::ATTRIBUTE_UV_0) {
                Ok(bevy::mesh::VertexAttributeValues::Float32x2(values)) => {
                    Some(values.as_slice().into())
                }
                _ => None,
            },
            indices: mesh.try_indices().ok().map(|i| i.iter().collect()),
        }
    }
}

/// This makes a visual LOD report testable through the same API session that
/// renders it. In particular, a mounted avatar camera must appear here at its
/// full grid-absolute pose, never at its rig-local transform offset.
/// `stream.pending` includes cover preparation, off-thread tile bakes, and mesh
/// entities waiting for `ShaderLookReady` (including the root fallback), so a
/// `selection_pending` also includes latest-demand work awaiting queue admission,
/// so zero pending cannot describe only an older fully resident cover.
/// `derived` reads the same optional-map lifecycle mirrored by the status bar;
/// performance measurements can wait for it without holding simulation time.
pub struct TerrainLodStatusProvider;

impl ApiQueryProvider for TerrainLodStatusProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "TerrainLodStatus"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let include_geometry =
            params.get("include_geometry").and_then(ApiValue::as_bool) == Some(true);
        let include_draw_cover =
            params.get("include_draw_cover").and_then(ApiValue::as_bool) == Some(true);
        let range = |offset_name: &str,
                     limit_name: &str,
                     maximum: usize|
         -> Result<(usize, usize), ApiQueryError> {
            let read = |name: &str, default: usize| -> Result<usize, ApiQueryError> {
                if params.get(name).is_none() {
                    return Ok(default);
                }
                api_param_u64(params, name)
                    .and_then(|value| usize::try_from(value).ok())
                    .ok_or_else(|| {
                        ApiQueryError::new(
                            ApiErrorCode::DeserializationError,
                            format!("TerrainLodStatus: {name} must be an unsigned integer"),
                        )
                    })
            };
            let offset = read(offset_name, 0)?;
            let limit = read(limit_name, maximum)?;
            if limit == 0 || limit > maximum {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    format!("TerrainLodStatus: {limit_name} must be in 1..={maximum}"),
                ));
            }
            Ok((offset, limit))
        };
        let (vertex_offset, vertex_limit) = range("vertex_offset", "vertex_limit", 4096)?;
        let (index_offset, index_limit) = range("index_offset", "index_limit", 12288)?;
        let Some(status) = world.get_resource::<TerrainStreamStatus>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "TerrainLodStatus: terrain streaming is unavailable",
            ));
        };
        let Some(derived) = world.get_resource::<crate::TerrainDerivedStatus>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "TerrainLodStatus: terrain visual preparation is unavailable",
            ));
        };
        let Some(settings) = world.get_resource::<lunco_render::RenderingQualitySettings>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "TerrainLodStatus: rendering quality settings are unavailable",
            ));
        };
        let profile = match settings.validated_profile() {
            Ok(profile) => profile,
            Err(reason) => {
                return Err(ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    format!("TerrainLodStatus: rendering quality settings are invalid: {reason}"),
                ));
            }
        };
        let Some(demands) = world.get_resource::<TerrainDetailDemands>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "TerrainLodStatus: terrain detail demands are unavailable",
            ));
        };
        let visual_foci = demands
            .visual_focus_snapshot()
            .into_iter()
            .map(|(entity, position, forward, screen_height_px, fov_y_rad)| {
                let (projection, orthographic_area_m, pixels_per_metre) =
                    match demands.camera_projection(Entity::from_bits(entity)) {
                        Some(crate::stream_viz::TerrainProjection::Perspective { .. }) => {
                            ("perspective", None, None)
                        }
                        Some(crate::stream_viz::TerrainProjection::Orthographic {
                            area,
                            pixels_per_metre,
                            ..
                        }) => ("orthographic", Some(area), Some(pixels_per_metre)),
                        None => unreachable!("snapshot camera must retain its admitted projection"),
                    };
                api_value!({
                    "entity": entity,
                    "position": position,
                    "forward": forward,
                    "screen_height_px": screen_height_px,
                    "fov_y_rad": fov_y_rad,
                    "projection": projection,
                    "orthographic_area_m": orthographic_area_m,
                    "pixels_per_metre": pixels_per_metre,
                })
            })
            .collect::<Vec<_>>();
        let Some(mut continuation_query) = QueryState::<(
            Entity,
            &crate::stream_viz::TerrainVisualContinuation,
            Option<&lunco_materials::ShaderLook>,
            Option<&Visibility>,
            Has<lunco_materials::ShaderLookReady>,
            Option<&Mesh3d>,
        )>::try_new(world) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "TerrainLodStatus: continuation diagnostics are unavailable",
            ));
        };
        let mut poses =
            lunco_physics::SimulationPoseReadState::try_new(world).ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "TerrainLodStatus: active physics frame is unavailable",
                )
            })?;
        let shadow_meshes = if params
            .get("include_shadow_meshes")
            .and_then(ApiValue::as_bool)
            == Some(true)
        {
            let Some(mut query) = QueryState::<(
                Entity,
                &Mesh3d,
                Option<&Name>,
                &Visibility,
                Has<bevy::light::NotShadowCaster>,
                Option<&crate::stream_viz::LodTileOf>,
            )>::try_new(world) else {
                return Err(ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "TerrainLodStatus: shadow mesh diagnostics are unavailable",
                ));
            };
            Some(query.iter(world).filter(|(_, _, _, visibility, disabled, _)| **visibility != Visibility::Hidden && !disabled)
                .map(|(entity, _, name, _, _, tile)| {
                    let pose = poses.pose(entity);
                    api_value!({"entity": entity.to_bits(), "name": name.map(Name::as_str), "terrain_source": tile.map(|tile| tile.0.to_bits()), "position": pose.map(|(position, _)| position.0.to_array())})
                }).collect::<Vec<_>>())
        } else {
            None
        };
        let boundary_only = params.get("boundary_only").and_then(ApiValue::as_bool) == Some(true);
        let geometry_page = |arrays: GeometryArrays, pose: Option<(DVec3, bevy::math::DQuat)>| {
            let GeometryArrays {
                positions,
                morph,
                uvs,
                indices,
            } = arrays;
            let selected = positions.as_ref().map(|positions| {
                (0..positions.len())
                    .filter(|&i| {
                        if !boundary_only {
                            return true;
                        }
                        uvs.as_ref().and_then(|uvs| uvs.get(i)).is_some_and(|uv| {
                            let on_edge = |v: f32| v.abs() < 1e-6 || (v - 1.0).abs() < 1e-6;
                            (on_edge(uv[0]) && (0.0..=1.0).contains(&uv[1]))
                                || (on_edge(uv[1]) && (0.0..=1.0).contains(&uv[0]))
                        })
                    })
                    .collect::<Vec<_>>()
            });
            let page = selected.as_ref().map(|indices| {
                indices
                    .iter()
                    .skip(vertex_offset)
                    .take(vertex_limit)
                    .copied()
                    .collect::<Vec<_>>()
            });
            let physical = |p: [f32; 3]| {
                pose.map(|(position, rotation)| {
                    (position + rotation * DVec3::from_array(p.map(f64::from))).to_array()
                })
            };
            api_value!({
                "vertex_count": selected.as_ref().map(|p| p.len()),
                "vertex_indices": page.clone(),
                "vertex_offset": vertex_offset,
                "positions": positions.as_ref().zip(page.as_ref()).map(|(p, indices)| indices.iter().map(|&i| p[i]).collect::<Vec<_>>()),
                "physical_positions": positions.as_ref().zip(page.as_ref()).map(|(p, indices)| indices.iter().map(|&i| physical(p[i])).collect::<Vec<_>>()),
                "physical_morph_positions": morph.as_ref().zip(page.as_ref()).map(|(p, indices)| indices.iter().map(|&i| p.get(i).copied().and_then(physical)).collect::<Vec<_>>()),
                "index_offset": index_offset,
                "index_count": indices.as_ref().map(|i| i.len()),
                "indices": indices.map(|i| i.into_iter().skip(index_offset).take(index_limit).collect::<Vec<_>>()),
            })
        };
        let mesh_entity = if params.get("mesh_entity").is_some() {
            Some(api_param_u64(params, "mesh_entity").ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainLodStatus: mesh_entity must be an unsigned integer",
                )
            })?)
        } else {
            None
        };
        let tiles = if include_geometry {
            QueryState::<(Entity, &crate::stream_viz::LodTileOf, &crate::stream_viz::TerrainTileGeometry, Option<&Visibility>)>::try_new(world).map(|mut query| {
                query.iter(world).filter(|(entity, _, _, visibility)|
                    mesh_entity.is_none_or(|wanted| wanted == entity.to_bits())
                    && !visibility.is_some_and(|v| *v == Visibility::Hidden))
                    .map(|(entity, owner, geometry, _)| {
                        let surface = geometry.surface.as_ref();
                        let pose = poses.pose(entity).map(|(p,r)| (p.0,r.0));
                        api_value!({"entity": entity.to_bits(), "source": owner.0.to_bits(),
                            "camera": world.get::<lunco_render::camera::SceneViewGeometry>(entity).map(|view| view.camera.to_bits()),
                            "vertex_count": surface.len(), "boundary_inspectable": true,
                            "geometry": mesh_entity.map(|_| geometry_page(GeometryArrays::of_tile(surface), pose))})
                    }).collect::<Vec<_>>()
            })
        } else {
            None
        };
        let shadow_caches = QueryState::<(Entity, &lunco_environment::HorizonShadowCache, Option<&crate::stream_viz::TileShadowCache>)>::try_new(world)
            .map(|mut query| query.iter(world).map(|(entity, cache, bound)| {
                api_value!({ "source": entity.to_bits(), "image": format!("{:?}", cache.image.id()),
                    "sampled_sun_local": cache.sampled_sun_local().to_array(), "bound": bound.map(|cache| cache.on),
                    "requested": cache.revision(), "drawn": cache.drawn_revision() })
            }).collect::<Vec<_>>());
        let camera_cover =
            QueryState::<(Entity, &DemHeightField, &crate::stream_viz::LodTiles)>::try_new(world)
                .map(|mut query| {
                    let mut rows = Vec::new();
                    for (terrain, field, tiles) in query.iter(world) {
                        for (raw, _, _, _, _) in demands.visual_focus_snapshot() {
                            let camera = Entity::from_bits(raw);
                            let Some((local, forward)) = demands.terrain_pose_snapshot(camera, terrain) else { continue; };
                            let approach = demands.approach(camera, terrain);
                            let leaf = tiles.focus_tile(camera, [local.x, local.z]);
                            let Some(view) = tiles.view_status(camera) else { continue; };
                            let height = field.0.height_at(local.x, local.z);
                            let envelope = world.get::<lunco_camera_core::CameraCollisionEnvelope>(camera);
                            // Read the published draw partition, not the desired selection.
                            // These bounded rows do not need CPU mesh payloads or GPU readback.
                            let draw_cover = if include_draw_cover {
                                tiles.draw_tiles(camera).map(|draw| {
                                    let mut nodes: Vec<_> = draw.filter_map(|(coord, entity, morph_floor, stitches)| {
                                        let (resolution, half, current) = tiles.draw_lattice(camera, coord)?;
                                        let morph = tiles.draw_morph_band(camera, coord)?;
                                        let region = lunco_terrain_core::quadtree::Quadtree::new(half, coord.depth, 1.0, half).region(coord);
                                        Some((coord, api_value!({
                                            "entity": entity.to_bits(), "depth": coord.depth, "x": coord.x, "z": coord.z,
                                            "center_m": region.center, "half_extent_m": region.half,
                                            "spacing_m": region.side() / (resolution - 1) as f64,
                                            "current_lattice": current, "morph_band_m": morph,
                                            "morph_floor": morph_floor,
                                            "stitch_edges": stitches,
                                        })))
                                    }).collect();
                                    nodes.sort_unstable_by_key(|(coord, _)| (coord.depth, coord.x, coord.z));
                                    nodes.into_iter().map(|(_, value)| value).collect::<Vec<_>>()
                                })
                            } else { None };
                            let relief = world.get_resource::<crate::relief_pages::TerrainReliefPages>()
                                .and_then(|pages| pages.status(terrain, camera))
                                .map(|relief| {
                                    let uploaded = relief.atlas.and_then(|id| world.get_resource::<lunco_render::data_texture::DataTextureUpdates>()?.uploaded.get(&id));
                                    api_value!({
                                        "current": relief.current,
                                        "center_m": relief.page.map(|p| p.0),
                                        "half_extent_m": relief.page.map(|p| p.1),
                                        "texel_m": relief.page.map(|p| p.2),
                                        "atlas": relief.atlas.map(|id| format!("{id:?}")),
                                        "chunks_reused": relief.reused,
                                        "chunks_updated": relief.updated,
                                        "prepared_bytes": relief.bytes,
                                        "uploaded_patch_bytes": uploaded.map(|s| s.last_patch_bytes),
                                        "patch_batches": uploaded.map(|s| s.batches),
                                    })
                                });
                            rows.push(api_value!({
                                "source": terrain.to_bits(), "camera": raw,
                                "position_local_m": local.to_array(), "forward_local": forward.to_array(), "clearance_m": local.y-height,
                                "approach_local_m": approach.map(|approach| approach.to_array()),
                                "draw_revision": tiles.draw_revision(camera),
                                "depth": leaf.map(|leaf| leaf.0),
                                "ready": view.ready,
                                "selection_current": view.selection_current,
                                "initial_near_cover_ready": view.initial_near_cover_ready,
                                "cover_preparation_pending": view.cover_preparation_pending,
                                "presented_ready": view.presented_ready,
                                "presentation_pending": view.presentation_pending,
                                "presentation_reason": view.presentation_reason,
                                "focus_ready": view.selection_current && leaf.is_some_and(|leaf| leaf.1),
                                "pinned": leaf.is_some_and(|leaf| leaf.2),
                                "collision_radius_m": envelope.map(|envelope| envelope.radius_m),
                                "collision_skin_m": envelope.map(|envelope| envelope.skin_m),
                                "wanted": view.wanted, "resident": view.resident, "drawn": view.drawn,
                                "budget_refused": view.budget_refused, "effective_max_depth": view.effective_max_depth,
                                "draw_cover": draw_cover,
                                "relief": relief,
                                "spacing_m": leaf.map(|leaf| 2.0 * f64::from(field.0.domain_half_extent()) / f64::from(1u32 << leaf.0) / view.resolution.saturating_sub(1).max(1) as f64),
                            }));
                        }
                    }
                    rows
                });
        let mut continuations: Vec<_> = continuation_query.iter(world).map(|(entity, continuation, look, visibility, ready, mesh)| {
            let source = world.get::<lunco_materials::ShaderLook>(continuation.source);
            let source_reflection = world.get::<lunco_materials::ShaderLookSourceInterface>(continuation.source);
            let parameters = look.map(|look| look.values().iter().map(|(name, value)| {
                api_value!({"name": name, "values": value.as_floats()})
            }).collect::<Vec<_>>());
            let vertex_count = mesh.and_then(|mesh| world.get_resource::<Assets<Mesh>>()?.get(&mesh.0)).map(|mesh| mesh.count_vertices());
            let oracle = world.get::<DemHeightField>(continuation.source).map(|field| field.0.as_ref());
            let pose = poses.pose(entity);
            let inner_corners = mesh.and_then(|mesh| world.get_resource::<Assets<Mesh>>()?.get(&mesh.0))
                .and_then(|mesh| mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok())
                .and_then(|positions| positions.as_float3())
                .map(|positions| positions.iter().filter(|p| {
                    let half = continuation.half_extent_m;
                    ((p[0] as f64).abs() - half).abs() < half * 1e-6
                    && ((p[2] as f64).abs() - half).abs() < half * 1e-6
                }).map(|p| {
                    let local = DVec3::from_array(p.map(f64::from));
                    let physical = pose.map(|(position, rotation)| (position.0 + rotation.0 * local).to_array());
                    api_value!({"local": *p, "physical": physical})
                }).collect::<Vec<_>>());
            let geometry = if include_geometry {
                mesh.and_then(|mesh| world.get_resource::<Assets<Mesh>>()?.get(&mesh.0))
                    .map(|mesh| geometry_page(GeometryArrays::of_mesh(mesh), pose.map(|(p,r)| (p.0,r.0))))
            } else { None };
            let corner_spokes = mesh.and_then(|mesh| world.get_resource::<Assets<Mesh>>()?.get(&mesh.0))
                .and_then(|mesh| mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok())
                .and_then(|positions| positions.as_float3())
                .map(|positions| positions.iter().filter(|p| {
                    let half = continuation.half_extent_m;
                    let widths = continuation.collar_widths_m;
                    let tx = ((p[0] as f64).abs() - half) / widths[if p[0] < 0.0 { 0 } else { 1 }];
                    let tz = ((p[2] as f64).abs() - half) / widths[if p[2] < 0.0 { 3 } else { 2 }];
                    tx >= -1e-6 && tz >= -1e-6 && (tx - tz).abs() < 1e-6
                }).map(|p| {
                    let local = DVec3::from_array(p.map(f64::from));
                    let physical = pose.map(|(position, rotation)| (position.0 + rotation.0 * local).to_array());
                    api_value!({"local": *p, "physical": physical})
                }).collect::<Vec<_>>());
            api_value!({
                "entity": entity.to_bits(),
                "source": continuation.source.to_bits(),
                "surface_shader": continuation.surface_look.shader.as_str(),
                "authored_look_source": continuation.authored_look_source.map(|source| source.to_bits()),
                "half_extent_m": continuation.half_extent_m,
                "widths_m": continuation.collar_widths_m,
                "shader": look.map(|look| look.shader.as_str()),
                "source_shader": source.map(|look| look.shader.as_str()),
                "source_reflected": source_reflection.is_some(),
                "source_valid": source_reflection.map(|source| source.source_valid),
                "ready": ready,
                "hidden": visibility.is_some_and(|visibility| *visibility == Visibility::Hidden),
                "vertex_count": vertex_count,
                "source_resolution": oracle.map(|oracle| oracle.grid().res),
                "source_datum_m": oracle.map(|oracle| oracle.grid().border_datum()),
                "position_frame": "active_physics",
                "inner_corners": inner_corners,
                "corner_spokes": corner_spokes,
                "geometry": geometry,
                "parameters": parameters,
            })
        }).collect();
        continuations.sort_by_key(|row| row.get("entity").and_then(ApiValue::as_u64));
        let raster_rows = QueryState::<(
            Entity,
            &DemHeightField,
            Option<&crate::TerrainDerivedMaps>,
            Option<&crate::terrain::DemVisualTargetRes>,
            Has<crate::stream_viz::TerrainLodViz>,
        )>::try_new(world)
        .map(|mut query| {
            query
                .iter(world)
                .map(|(entity, field, maps, target, streamed)| {
                    let desired = crate::derived_layers::profile_for_terrain(
                        profile,
                        field.0.grid().res,
                        target.map(|t| t.0),
                        streamed,
                    );
                    let requested_key = crate::derived_layers::derived_key(&field.0, desired);
                    api_value!({"source": entity.to_bits(),
                    "published_resolution": maps.map(|maps| maps.res),
                    "requested_resolution": desired.terrain_derived_map_resolution,
                    "current": maps.is_some_and(|maps| maps.bake_key == requested_key)})
                })
                .collect::<Vec<_>>()
        });
        Ok(Some(api_value!({
            "config": {
                "pixel_error": profile.terrain_lod_pixel_error,
                "max_depth": profile.terrain_lod_max_depth,
                "bakes_per_frame": profile.terrain_lod_bakes_per_frame,
                "max_inflight_bakes": profile.terrain_lod_max_inflight_bakes,
                "tile_budget": profile.terrain_lod_tile_budget,
                "cover_edits_per_frame": profile.terrain_lod_cover_edits_per_frame,
                "hysteresis_ratio": profile.terrain_lod_hysteresis_ratio,
                "morph_start_ratio": profile.terrain_lod_morph_start_ratio,
                "tile_resolution": profile.terrain_lod_tile_resolution,
                "cinematic_resolution": profile.terrain_lod_cinematic_resolution,
                "probe_resolution": profile.terrain_lod_probe_resolution,
            },
            "stream": {
                "wanted": status.wanted,
                "resident": status.resident,
                "pending": status.pending,
                "selection_pending": status.selection_pending,
                "presentation_pending": status.presentation_pending,
                "relief_pending": status.relief_pending,
                "standby": status.standby,
                "standby_pending": status.standby_pending + status.standby_relief_pending,
                "stale_cancelled": status.stale_cancelled,
                "budget_refused": status.budget_refused,
                "focus_wanted": status.focus_wanted,
                "focus_resident": status.focus_resident,
                "mesh_accounted_bytes": status.mesh_accounted_bytes,
                "mesh_cpu_bytes": status.mesh_cpu_bytes,
                "mesh_resident_bytes": status.mesh_resident_bytes,
                "mesh_cached_bytes": status.mesh_cached_bytes,
                "mesh_retired_bytes": status.mesh_retired_bytes,
                "mesh_byte_limit": status.mesh_byte_limit,
                "mesh_upload_refused": status.mesh_upload_refused,
                "failed": status.failed,
                "mesh_upload_required_bytes": status.mesh_upload_required_bytes,
                "mesh_transition_required_bytes": status.mesh_transition_required_bytes,
                "draw_revision_exhausted": status.draw_revision_exhausted,
                "preparation_refused": status.preparation_refused,
            },
            "derived": {
                "active": derived.active,
                "ready": derived.ready,
                "total": derived.total,
                "pending": derived.pending,
                "failed": derived.failed,
                "rasters": raster_rows,
            },
            "viewport_camera": world
                .get_resource::<lunco_viewport_core::SceneViewport>()
                .and_then(|viewport| viewport.active_camera)
                .map(|entity| entity.to_bits()),
            "exposed_viewport_camera": world
                .get_resource::<lunco_viewport_core::SceneViewport>()
                .and_then(|viewport| viewport.exposed_camera())
                .filter(|entity| world.get::<bevy::camera::Camera>(*entity).is_some_and(|camera| camera.is_active))
                .map(|entity| entity.to_bits()),
            "visual_foci": visual_foci,
            "camera_cover": camera_cover,
            "continuations": continuations,
            "shadow_meshes": shadow_meshes,
            "shadow_caches": shadow_caches,
            "tiles": tiles,
        })))
    }
}

/// `TerrainContacts` — the terrain tiles that physics holds as colliders.
///
/// `tiles` has one row for each tile a body needs: the `terrain` it belongs to,
/// its `depth`, `x` and `z` in the terrain's quadtree, its lattice `resolution`,
/// the shortest surface wave it keeps, and `ready` when its collider is current
/// and enabled. The simulation answers this; `TerrainLodStatus` describes only
/// what the window draws.
pub struct TerrainContactsProvider;

impl ApiQueryProvider for TerrainContactsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "TerrainContacts"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let mut rows = Vec::new();
        if let Some(mut terrains) = QueryState::<(
            &DemHeightField,
            &crate::collider_ring::TerrainColliderRing,
            &crate::collider_ring::ColliderTiles,
            Option<&lunco_core::GlobalEntityId>,
        )>::try_new(world)
        {
            for (field, ring, physical, id) in terrains.iter(world) {
                for coord in physical.contact_nodes() {
                    let enabled = physical.map.get(coord).is_some_and(|entity| {
                        world.get::<avian3d::prelude::Collider>(*entity).is_some()
                            && world
                                .get::<avian3d::prelude::ColliderDisabled>(*entity)
                                .is_none()
                    });
                    rows.push((
                        (id.map(|id| id.get()), coord.depth, coord.x, coord.z),
                        api_value!({
                            "terrain": id.map(|id| id.get()),
                            "depth": coord.depth, "x": coord.x, "z": coord.z,
                            "resolution": ring.res,
                            "min_wavelength_m": ring.physics_band.min_wavelength,
                            "ready": enabled
                                && physical.support_ready(*coord, field.0.surface_key()),
                        }),
                    ));
                }
            }
        }
        rows.sort_by_key(|(key, _)| *key);
        let tiles: Vec<_> = rows.into_iter().map(|(_, row)| row).collect();
        Ok(Some(api_value!({ "tiles": tiles })))
    }
}

/// Register the terrain query providers into the [`ApiQueryRegistry`]. Init-if-
/// absent so plugin ordering vs. `LunCoApiPlugin` doesn't matter (mirrors
/// `lunco_mobility::sensing::register_physics_queries`).
pub fn register_terrain_queries(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    let mut reg = app.world_mut().resource_mut::<ApiQueryRegistry>();
    reg.register(TerrainHeightProvider);
    reg.register(TerrainHeightsProvider);
    reg.register(TerrainFieldProvider);
    reg.register(TerrainRaycastProvider);
    reg.register(TerrainContactsProvider);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3×3 grid spanning ±10 m, tilted along +X so height = 0.1·x and the
    /// gradient (hence slope) is constant and known.
    fn tilted_terrain(world: &mut World) -> Entity {
        // sample x at ix 0,1,2 = -10, 0, 10 → height -1, 0, 1, every row.
        let heights = vec![-1.0, 0.0, 1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0];
        let grid = lunco_obstacle_field::field::HeightGrid {
            res: 3,
            half_extent: 10.0,
            heights,
        };
        let oracle = Arc::new(SurfaceOracle::bare(Arc::new(grid)));
        world
            .spawn((DemHeightField(oracle), pose(DVec3::ZERO, DQuat::IDENTITY)))
            .id()
    }

    fn pose(position: DVec3, rotation: DQuat) -> TerrainPoseInPhysicsFrame {
        TerrainPoseInPhysicsFrame {
            frame: Entity::PLACEHOLDER,
            position,
            rotation,
        }
    }

    /// The tilted terrain is a plane, so every answer has a closed form at any
    /// pose: `n · (p − c) = 0` with the plane's turned normal `n`.
    #[test]
    fn every_query_answers_where_the_terrain_stands() {
        let position = DVec3::new(300.0, 500.0, -40.0);
        for rotation in [
            DQuat::IDENTITY,
            DQuat::from_rotation_y(0.7),
            DQuat::from_rotation_y(-1.1) * DQuat::from_rotation_z(0.35),
        ] {
            let mut world = World::new();
            let terrain = tilted_terrain(&mut world);
            world.entity_mut(terrain).insert(pose(position, rotation));
            let normal = rotation * DVec3::new(-0.1, 1.0, 0.0).normalize();
            let ground = |x: f64, z: f64| {
                position.y - (normal.x * (x - 300.0) + normal.z * (z + 40.0)) / normal.y
            };
            let (x, z) = (302.0, -43.0);
            let d = ok_data(
                TerrainHeightProvider.execute(&world, &api_value!({"x": x, "z": z, "eps": 1.0})),
            );
            assert_eq!(field(&d, "found").as_bool(), Some(true), "{rotation:?}");
            assert!(
                (number(field(&d, "height")) - ground(x, z)).abs() < 1e-6,
                "{d:?}"
            );
            for (axis, value) in array(field(&d, "normal")).iter().enumerate() {
                assert!((number(value) - normal[axis]).abs() < 1e-6, "{d:?}");
            }
            assert!(
                (number(field(&d, "slope")) - normal.y.acos()).abs() < 1e-6,
                "{d:?}"
            );

            let d = ok_data(TerrainFieldProvider.execute(
                &world,
                &api_value!({"field": "elevation", "x": x, "z": z, "half": 2.0, "res": 2}),
            ));
            let corner = number(&array(field(&d, "data"))[0]);
            assert!((corner - ground(x - 1.0, z - 1.0)).abs() < 1e-3, "{d:?}");

            let d = ok_data(TerrainRaycastProvider.execute(
                &world,
                &api_value!({"origin": [x, 520.0, z], "dir": [0.0, -1.0, 0.0]}),
            ));
            let hit = number(&array(field(&d, "point"))[1]);
            // The query lifts nothing: its margin lowers the surface by 5 cm.
            assert!((hit - ground(x, z)).abs() < 0.06, "{d:?}");

            // No terrain stands around the frame origin.
            let d =
                ok_data(TerrainHeightProvider.execute(&world, &api_value!({"x": 5.0, "z": 0.0})));
            assert_eq!(field(&d, "found").as_bool(), Some(false));
        }
    }

    #[test]
    fn a_terrain_without_a_published_pose_is_not_ground_yet() {
        let mut world = World::new();
        let terrain = tilted_terrain(&mut world);
        world
            .entity_mut(terrain)
            .remove::<TerrainPoseInPhysicsFrame>();
        let d = ok_data(TerrainHeightProvider.execute(&world, &api_value!({"x": 5.0, "z": 0.0})));
        assert_eq!(field(&d, "found").as_bool(), Some(false));
    }

    fn ok_data(result: ApiQueryResult) -> ApiValue {
        result.expect("query succeeds").expect("query returns data")
    }

    fn field<'a>(value: &'a ApiValue, name: &str) -> &'a ApiValue {
        value
            .get(name)
            .unwrap_or_else(|| panic!("missing field `{name}`"))
    }

    fn array(value: &ApiValue) -> &[ApiValue] {
        let ApiValue::Array(values) = value else {
            panic!("expected array, got {value:?}");
        };
        values
    }

    fn number(value: &ApiValue) -> f64 {
        value
            .as_f64()
            .unwrap_or_else(|| panic!("expected number, got {value:?}"))
    }

    #[test]
    fn samples_height_and_slope_inside_footprint() {
        let mut world = World::new();
        tilted_terrain(&mut world);

        // Mid-slope: x=5 bilinearly between height(0)=0 and height(10)=1 → 0.5.
        // Small `eps` keeps the central difference inside the linear region (the
        // default eps = sample spacing = 10 m would clamp at the ±10 m edge).
        let d = ok_data(
            TerrainHeightProvider.execute(&world, &api_value!({"x": 5.0, "z": 0.0, "eps": 1.0})),
        );
        assert_eq!(field(&d, "found").as_bool(), Some(true));
        assert!(
            (number(field(&d, "height")) - 0.5).abs() < 1e-4,
            "height {d:?}"
        );
        // slope = atan(0.1) ≈ 0.0997 rad from the constant 0.1 gradient.
        assert!(
            (number(field(&d, "slope")) - 0.1f64.atan()).abs() < 1e-3,
            "slope {d:?}"
        );
        // Up-normal tilts away from the climb (−x), still mostly +Y.
        let n = array(field(&d, "normal"));
        assert!(number(&n[0]) < 0.0 && number(&n[1]) > 0.9);
    }

    /// **The query must answer in the grid frame, not the render frame.**
    /// Regression for the collider-ring class of bug: the footprint test used to
    /// go through `GlobalTransform.affine().inverse()`, so a floating-origin XZ
    /// shift (the terrain's render GT picking up a cell offset) silently moved
    /// the footprint and mis-answered. A grid-absolute read is untouched by
    /// wherever the render origin sits — assert that an offset GT changes nothing.
    #[test]
    fn query_ignores_the_render_transform() {
        let mut world = World::new();
        let terrain = tilted_terrain(&mut world);
        // The render origin lands a whole cell away in XZ (moonbase-scale).
        world
            .entity_mut(terrain)
            .insert(GlobalTransform::from_translation(Vec3::new(
                -2000.0, 1945.0, 2000.0,
            )));

        let d = ok_data(
            TerrainHeightProvider.execute(&world, &api_value!({"x": 5.0, "z": 0.0, "eps": 1.0})),
        );
        assert_eq!(field(&d, "found").as_bool(), Some(true), "{d:?}");
        assert!(
            (number(field(&d, "height")) - 0.5).abs() < 1e-4,
            "height {d:?}"
        );
    }

    #[test]
    fn reports_not_found_outside_footprint() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        let d = ok_data(TerrainHeightProvider.execute(&world, &api_value!({"x": 100.0, "z": 0.0})));
        assert_eq!(field(&d, "found").as_bool(), Some(false));
    }

    #[test]
    fn missing_params_error() {
        let world = World::new();
        let result = TerrainHeightProvider.execute(&world, &api_value!({"x": 1.0}));
        assert!(matches!(result, Err(ApiQueryError { .. })));
    }

    // ── TerrainField ─────────────────────────────────────────────────────────

    #[test]
    fn field_raster_is_constant_slope_over_a_tilt() {
        let mut world = World::new();
        tilted_terrain(&mut world); // height = 0.1·x → slope atan(0.1) everywhere
        let d = ok_data(TerrainFieldProvider.execute(
            &world,
            // ±5 m region well inside the ±10 m footprint, so every texel-centred
            // finite difference stays in the linear region.
            &api_value!({"field": "slope", "x": 0.0, "z": 0.0, "half": 5.0, "res": 4}),
        ));
        assert_eq!(field(&d, "found").as_bool(), Some(true));
        assert_eq!(field(&d, "res").as_u64(), Some(4));
        let want = 0.1f64.atan();
        assert!((number(field(&d, "min")) - want).abs() < 1e-3, "min {d:?}");
        assert!((number(field(&d, "max")) - want).abs() < 1e-3, "max {d:?}");
        let data = array(field(&d, "data"));
        assert_eq!(data.len(), 16); // res*res
        assert!(data.iter().all(|v| (number(v) - want).abs() < 1e-3));
    }

    #[test]
    fn field_reports_not_found_outside_footprint() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        let d = ok_data(TerrainFieldProvider.execute(
            &world,
            &api_value!({"field": "slope", "x": 100.0, "z": 0.0, "half": 5.0}),
        ));
        assert_eq!(field(&d, "found").as_bool(), Some(false));
    }

    #[test]
    fn field_reports_not_found_when_region_crosses_footprint() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        let d = ok_data(TerrainFieldProvider.execute(
            &world,
            &api_value!({"field": "elevation", "x": 8.0, "z": 0.0, "half": 5.0}),
        ));
        assert_eq!(field(&d, "found").as_bool(), Some(false));
    }

    #[test]
    fn field_unknown_id_and_bad_half_error() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        let bad_field = TerrainFieldProvider.execute(
            &world,
            &api_value!({"field": "mineral", "x": 0.0, "z": 0.0, "half": 5.0}),
        );
        assert!(matches!(bad_field, Err(ApiQueryError { .. })));
        let bad_half = TerrainFieldProvider.execute(
            &world,
            &api_value!({"field": "slope", "x": 0.0, "z": 0.0, "half": 0.0}),
        );
        assert!(matches!(bad_half, Err(ApiQueryError { .. })));
    }

    #[test]
    fn field_res_is_capped() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        let d = ok_data(TerrainFieldProvider.execute(
            &world,
            &api_value!({"field": "elevation", "x": 0.0, "z": 0.0, "half": 5.0, "res": 100000}),
        ));
        assert_eq!(field(&d, "res").as_u64(), Some(FIELD_MAX_RES as u64));
    }

    // ── TerrainRaycast ───────────────────────────────────────────────────────
    // Reuses `tilted_terrain`: height = 0.1·x over x∈[−10,10], flat in z.

    #[test]
    fn raycast_ray_into_the_slope_hits() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        // From (0, 2, 0) toward (10, 0.5, 0): y(x)=2−0.15x, terrain=0.1x; the ray
        // dips below the surface past x≈8 → a hit near there.
        let d = ok_data(TerrainRaycastProvider.execute(
            &world,
            &api_value!({ "origin": [0.0, 2.0, 0.0], "target": [10.0, 0.5, 0.0] }),
        ));
        assert_eq!(field(&d, "hit").as_bool(), Some(true), "{d:?}");
        let p = array(field(&d, "point"));
        assert!((number(&p[0]) - 8.0).abs() < 0.5, "intercept x {d:?}");
        let dist = number(field(&d, "distance"));
        assert!(dist > 6.0 && dist < 9.0, "distance {d:?}");
    }

    #[test]
    fn raycast_ray_above_relief_clears() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        // Horizontal ray well above the highest terrain (max height 1.0 at x=10).
        let d = ok_data(TerrainRaycastProvider.execute(
            &world,
            &api_value!({ "origin": [-10.0, 100.0, 0.0], "dir": [1.0, 0.0, 0.0], "max": 20.0 }),
        ));
        assert_eq!(field(&d, "hit").as_bool(), Some(false), "{d:?}");
    }

    #[test]
    fn raycast_outside_footprint_no_hit() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        let d = ok_data(TerrainRaycastProvider.execute(
            &world,
            &api_value!({ "origin": [200.0, 5.0, 0.0], "target": [210.0, 5.0, 0.0] }),
        ));
        assert_eq!(field(&d, "hit").as_bool(), Some(false), "{d:?}");
    }

    #[test]
    fn raycast_accepts_object_points_and_needs_origin() {
        let mut world = World::new();
        tilted_terrain(&mut world);
        // {x,y,z} map form parses the same as the array form.
        let origin = ApiValue::map([
            ("x", api_value!(0.0)),
            ("y", api_value!(2.0)),
            ("z", api_value!(0.0)),
        ]);
        let target = ApiValue::map([
            ("x", api_value!(10.0)),
            ("y", api_value!(0.5)),
            ("z", api_value!(0.0)),
        ]);
        let params = ApiValue::map([("origin", origin), ("target", target)]);
        let d = ok_data(TerrainRaycastProvider.execute(&world, &params));
        assert_eq!(field(&d, "hit").as_bool(), Some(true), "{d:?}");
        // No origin → error.
        assert!(matches!(
            TerrainRaycastProvider.execute(&world, &api_value!({ "dir": [1.0, 0.0, 0.0] })),
            Err(ApiQueryError { .. })
        ));
    }
}
