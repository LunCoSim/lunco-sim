//! M3: spawn a static terrain entity from a real DEM asset.
//!
//! Fire the [`SpawnDemTerrain`] command (`uri` = a `lunar_terrain_exporter` site
//! directory). The DEM bytes are read through `lunco-storage` (cross-platform),
//! decoded and cropped **off the main thread**, then a single static entity is
//! spawned with an Avian sampled triangle collider (always) and a Bevy mesh (when
//! render assets exist — the headless server builds colliders only, so physics
//! stays identical server/client). Anchored into the big_space world grid at the
//! origin cell, mirroring `lunco-obstacle-field`.
//!
//! This is the non-streamed spine: one derived visual tile of the whole DEM. Tiled
//! streaming + LOD + a canonical-res collider ring around dynamic physical
//! support footprints come later (M7); the
//! `resample` bridge and this spawn path are what they build on.

use avian3d::prelude::{Collider, RigidBody};
use bevy::math::DVec3;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use big_space::prelude::CellCoord;
use lunco_core::{Command, on_command, register_commands};
use lunco_materials::ShaderLook;
use lunco_obstacle_field::field::{HeightGrid, MeshData};
use lunco_obstacle_field::sampler::{salt, sample_layer};
use lunco_obstacle_field::spec::{CraterLayer, Pattern};

// The pure decode → crop/resample pipeline lives in the bevy/avian-free
// `lunco-terrain-bake` crate, so the wasm Web Worker (`dem_worker`) offloads the
// heavy GeoTIFF decode; the analytic oracle composition + avian collider + Bevy
// mesh derive stay here (on the main thread on web — they're cheap).
use lunco_spatial::{GridAnchor, WorldGrid};
use lunco_terrain_bake::bake::resample;
#[cfg(target_arch = "wasm32")]
use lunco_terrain_bake::{BakedGrid, DemBakeJob};
use lunco_terrain_core::{ANALYTIC_RADIUS_FLOOR_M, MAX_CRATERS_PER_HA};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsCast;

/// Telemetry event name published when a DEM terrain build does not produce a
/// terrain: an unreadable/unfetchable heightmap, a failed worker dispatch, or a
/// failed coarse bake stage before a terrain existed.
/// The payload is a human-readable string naming the site/DEM and the cause.
///
/// Published at [`lunco_telemetry_core::Severity::Error`] so the workbench status bar's
/// error telemetry observer surfaces it. Terrain IS the world here: a `warn!`
/// in a terminal nobody is reading
/// leaves the user staring at an empty scene with a clean status bar, unable to
/// tell "still loading" from "never coming".
pub const DEM_BUILD_FAILED: &str = "DEM_BUILD_FAILED";

/// Telemetry event name published when the optional full-detail DEM
/// refinement fails after the coarse terrain is already active. This is a
/// warning, not a terminal build failure: physics and height queries continue
/// using the coarse product and scene teardown remains the ownership boundary.
pub const DEM_REFINEMENT_FAILED: &str = "DEM_REFINEMENT_FAILED";

/// Structured runtime-fault kind for a DEM build that did not produce ground.
pub const TERRAIN_BUILD_FAULT_KIND: &str = "terrain-build-failed";

/// Construct terrain failure telemetry for the selected lifecycle phase.
/// Keeping the mnemonic and severity decision here prevents native and web
/// paths from disagreeing about whether a coarse or full-stage error is
/// terminal.
fn dem_failure_event(
    detail: impl Into<String>,
    disposition: DemBuildFailureDisposition,
) -> lunco_telemetry_core::TelemetryEvent {
    let (name, severity) = match disposition {
        DemBuildFailureDisposition::Terminal => {
            (DEM_BUILD_FAILED, lunco_telemetry_core::Severity::Error)
        }
        #[cfg(any(target_arch = "wasm32", test))]
        DemBuildFailureDisposition::Refinement => (
            DEM_REFINEMENT_FAILED,
            lunco_telemetry_core::Severity::Warning,
        ),
    };
    lunco_telemetry_core::TelemetryEvent {
        name: name.into(),
        source: 0,
        severity,
        data: lunco_telemetry_core::TelemetryValue::String(detail.into()),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }
}

/// Above this native tile resolution we still build, but warn: a single mesh this
/// large is heavy (e.g. the full 16 km map is 3200² ≈ 10 M verts ≈ 560 MB). Full
/// detail at that scale belongs to tiled streaming (M7), not one mesh.
const HEAVY_TILE_RES: usize = 2048;
/// Largest `window_m` a `SpawnDemTerrain` command may ask for (metres). Bigger
/// than any shipped DEM site (16 km) with headroom; a wild value from the API /
/// rhai would otherwise crop far past the raster for no gain.
const MAX_WINDOW_M: f32 = 64_000.0;
/// Bounds on `SpawnDemTerrain::target_res` (samples per side). The value goes
/// straight into a `res × res` vertex grid, so an unclamped `100000` from a
/// command payload is a 10-billion-vertex allocation — an instant OOM. The crater
/// COUNT is clamped the same way (`crater_placements`, 250 k); this applies the
/// same pattern to the command's own params. `MAX` is 2× `HEAVY_TILE_RES`
/// (4096² ≈ 16.8 M verts) — heavy, warned about, but survivable.
const MIN_TARGET_RES: u32 = 16;
const MAX_TARGET_RES: u32 = 4096;

/// Resolve the command's explicit terrain-quality parameters without changing
/// them into a different request. `0` is the documented semantic value for
/// whole-map/native output; every other value must be valid as authored.
/// Validate the shared DEM request parameters used by command and USD
/// projections. The signed resolution input is intentional: USD's `int`
/// attribute must be rejected when negative rather than cast into a large
/// unsigned value or silently treated as native resolution.
pub fn resolve_dem_request_parameters(
    window_m: f32,
    target_res: i64,
) -> Result<(f64, usize), &'static str> {
    let half_window = if window_m == 0.0 {
        f64::INFINITY
    } else if !window_m.is_finite() || window_m < 0.0 {
        return Err("window_m must be finite and non-negative (0 means the whole map)");
    } else if window_m > MAX_WINDOW_M {
        return Err("window_m exceeds the maximum supported terrain window");
    } else {
        f64::from(window_m) * 0.5
    };

    let target_res = if target_res == 0 {
        0
    } else if !(i64::from(MIN_TARGET_RES)..=i64::from(MAX_TARGET_RES)).contains(&target_res) {
        return Err("target_res must be 0 or between the supported visual-resolution bounds");
    } else {
        target_res as usize
    };

    Ok((half_window, target_res))
}

/// The driveable DEM surface: the bake fills **this** entity with a heightfield
/// collider (+ visual mesh when rendering). Put on a command-spawned entity by
/// [`SpawnDemTerrain`], or on a USD terrain prim by the USD→DEM bridge so the
/// universal USD `UsdShade` binding supplies the material.
#[derive(Component)]
pub struct DemTerrainSurface;

/// Marker: this terrain's authoritative state lives in a **document** — edits are
/// authored there (journaled, undoable, synced) and *project* into the runtime layer,
/// so live-edit commands must NOT mutate the `TerrainLayerStack` directly for it. A
/// terrain WITHOUT this marker is document-free (quick-spawned, headless, tests) and
/// edits apply directly to the runtime layer. The assembly crate that owns the USD
/// document attaches this once it resolves the backing doc; terrain-surface stays
/// USD-agnostic (it only reads the marker, never the document).
#[derive(Component)]
pub struct DocBackedTerrain;

/// The deterministic crater placements for a terrain of the given `half_extent` —
/// the set the craters layer turns into its analytic [`lunco_terrain_core::Craters`]
/// modifier on the surface oracle. **Non-destructive** (the source DEM is never
/// touched) and **deterministic** (the seed drives placement, so every networked
/// peer regenerates identical basins with nothing to transfer).
///
/// Craters fill the WHOLE DEM window (`half_extent`), not the spec's
/// `region_half_extent` (which bounds the near-field rock scatter). Placement is
/// **complete spatial randomness** (unconstrained uniform) — NOT the spec's
/// `pattern` (which tunes rocks) and NOT blue noise: real crater populations are
/// Poisson-distributed, with overlapping pairs, chains, and bare stretches. An
/// enforced min-spacing near the mean spacing packs the field into a near-lattice
/// that reads as a repeating carpet. Overlaps are wanted — additive deltas on a
/// rare coincident pair read as a merged doublet or an extra-deep fresh crater
/// (saturation equilibrium IS overlapping craters), and the collider firewall
/// slope-limits anything extreme. Pure → safe to call off-thread.
pub(crate) fn crater_placements(
    craters: &CraterLayer,
    seed: u64,
    half_extent: f32,
) -> Vec<lunco_obstacle_field::sampler::Placement> {
    if !craters.enabled || craters.density <= 0.0 {
        return Vec::new();
    }
    let side = (2.0 * half_extent) as f64;
    // Authored `density` (per ha) is calibrated to the reference 8 m-radius size
    // floor. The power-law SFD `N(>r) ∝ r^-1.8` says lowering the floor to
    // `size.min` multiplies the population by `(8/min)^1.8` — that growth is the
    // saturation-equilibrium small-crater carpet, not a density change, so scale
    // the count here instead of asking every scene to re-author density.
    //
    // The floor is [`ANALYTIC_RADIUS_FLOOR_M`], shared with the size draw in the
    // craters layer (the two MUST agree or the count stops describing the
    // population it counts). Below it, craters are the over-zoom synthesiser's
    // band: procedural, resolution-free, and with no placement to index. This
    // used to be `0.5` (`1.5` on wasm) and that difference is a ~3.5× population
    // — the single biggest lever on crater cost, spent on relief no LOD past the
    // leaf ring can even represent.
    let rmin = (craters.size.min as f64).max(ANALYTIC_RADIUS_FLOOR_M);
    let sfd_scale = libm::pow(8.0 / rmin, 1.8).max(1.0);
    let hectares = side * side / 10_000.0;
    // Two ceilings: a per-hectare rate (an authored density meant for a sparse
    // field must not become a carpet once the SFD scales it) and an absolute
    // count (a pathological window would otherwise mint millions).
    let per_ha = (craters.density as f64 * sfd_scale).min(MAX_CRATERS_PER_HA);
    let count = (per_ha * hectares).round().clamp(0.0, 250_000.0) as usize;
    if count == 0 {
        return Vec::new();
    }
    sample_layer(
        seed,
        salt::CRATERS,
        Pattern::Uniform,
        half_extent,
        count,
        craters.size,
        0.0,
    )
}

/// A request to build a DEM tile **onto the entity carrying this component**.
/// [`start_dem_builds`] kicks the off-thread bake; [`finish_dem_builds`] inserts
/// `Mesh3d` + `Collider` onto the same entity. Public so the USD→DEM bridge (in
/// `lunco-luncosim`) can place it on an authored terrain prim.
#[derive(Component)]
pub struct DemTerrainRequest {
    /// Canonical asset directory, or an explicit native directory for standalone
    /// commands. Contains `materials/textures/heightmap.tif`.
    pub uri: String,
    /// Half side length (metres) of the centred region to realize at native
    /// resolution. `f64::INFINITY` = the whole DEM.
    pub half_window: f64,
    /// Visual-quality knob: if `> 0` and below the cropped native resolution, the
    /// static visual mesh is resampled (lossy downsample, via
    /// [`lunco_terrain_bake::bake::resample`]) to this many samples per side. `0` = native
    /// visual resolution. The retained oracle and static collider always keep
    /// the complete cropped DEM resolution; this setting cannot change physics
    /// or analytic waypoint heights.
    pub target_res: usize,
    /// Suppress the static visual mesh and instead stream camera-driven CDLOD
    /// tiles using the authored terrain material (see [`crate::stream_viz`]).
    /// The heightfield COLLIDER still spawns, so physics is unchanged. This is the
    /// production visual path (default ON from the USD bridge); `false` = the
    /// single static mesh.
    pub lod_viz: bool,
    /// Opt-in: stream a canonical-res sampled terrain collider ring around runtime
    /// physical support footprints instead of one static full-DEM collider (see
    /// [`crate::collider_ring`]). When `true`
    /// the static collider is **suppressed** (the ring replaces it — overlapping
    /// heightfields would double up contacts). `false` = the single static collider.
    pub collider_ring: bool,
    /// Physics-only collider-ring lattice. This value is authored by the
    /// terrain generator and is independent of every visual-quality setting.
    pub collider: crate::collider_ring::TerrainColliderSettings,
}

/// A required regional DEM and its explicit local-datum registration.
#[derive(Component, Clone)]
pub struct RegionalDemRequest {
    /// Canonical asset directory containing `materials/textures/heightmap.tif`.
    pub uri: String,
    /// Width of the transition outside the measured local footprint, metres.
    pub blend_m: f64,
    /// Offset applied to regional elevations to express the local vertical datum.
    pub regional_offset_m: f64,
    /// Source-proven frame when the retained local artifact does not record it.
    pub local_frame: Option<lunco_geotiff::GeoFrame>,
}

/// Retained on a built DEM terrain so its crater layer can be **re-baked live**
/// (Inspector → `UpdateObstacleFieldSpec`) without re-reading the GeoTIFF: the
/// cropped native grid BEFORE any craters were stamped. [`crate::derived_layers`]'s
/// regenerate path clones this, re-stamps the current [`ObstacleFieldSpec`]
/// craters, and swaps the result into [`crate::oracle::DemHeightField`].
#[derive(Component, Clone)]
pub struct DemBaseGrid(
    pub std::sync::Arc<HeightGrid>,
    /// Cached content key of the base grid (folds the whole raster). Computed once
    /// at build time so a live re-stamp reusing this Arc never re-hashes the
    /// multi-million-point grid — the all-analytic stack (the norm) reuses it.
    pub u64,
    /// Registered continuation retained across local layer recomposition.
    pub Option<std::sync::Arc<lunco_terrain_bake::regional::RegisteredRegionalSurface>>,
);

/// Retained build settings a live re-bake needs (whether the static collider or a
/// streamed collider ring carries physics).
#[derive(Component, Clone, Copy)]
pub struct DemTerrainSource {
    pub collider_ring: bool,
}

/// Live, human-readable progress of DEM terrain generation — the data source for
/// a "Generating terrain…" loading overlay. Kept in this crate (not the UI) so
/// every host app shares one source of truth with no egui dependency here; the
/// sandbox reads it each frame and paints a centered card while `active`.
///
/// Progress is derived from build-component presence each frame ([`update_terrain_gen_status`]),
/// so it needs no plumbing through the async bake tasks. The heavy crater stamp
/// exposes no incremental callback, so `fraction` stays `None` (the UI shows an
/// animated spinner) — `phase` carries the meaningful signal. A queued request is
/// deliberately indeterminate: it is not a measurable percentage and must not be
/// presented as one.
/// The current terrain-build phase — a **typed** signal so the UI caption can't
/// drift from a stringly-matched substring (native "Baking"/"Preparing" silently
/// fell through the old `phase.contains("…")` match to the wrong caption).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TerrainGenPhase {
    /// Queued, no bake started yet.
    #[default]
    Preparing,
    /// Web: fetching the GeoTIFF from the server.
    Downloading,
    /// Web: baking the coarse preview (decode + stamp + collider).
    Building,
    /// Native: the single async decode + crater-stamp bake.
    Baking,
    /// Web: refining the full-resolution grid after the coarse preview.
    Refining,
}

impl TerrainGenPhase {
    /// Short label for the overlay title (e.g. `"Refining terrain"`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Preparing => "Preparing",
            Self::Downloading => "Downloading terrain",
            Self::Building => "Building terrain",
            Self::Baking => "Baking terrain",
            Self::Refining => "Refining terrain",
        }
    }

    /// One-line caption describing what the phase is doing (overlay subtext).
    pub fn caption(self) -> &'static str {
        match self {
            Self::Preparing => "Waiting for the terrain build task to start…",
            Self::Downloading => "Fetching heightmap file from server…",
            // Native "Baking" and web "Building" both decode + stamp + build colliders.
            Self::Building | Self::Baking => {
                "Decoding heightmap, stamping craters, building colliders…"
            }
            Self::Refining => "Refining high-detail meshes and colliders near camera…",
        }
    }
}

#[derive(Resource, Default, Clone)]
pub struct TerrainGenStatus {
    /// A build is in flight — any tile queued, baking (native), or streaming (web).
    pub active: bool,
    /// Site label (last path segment of the DEM uri, e.g. `connecting_ridge`).
    pub site: String,
    /// Current phase (drives the overlay title + caption).
    pub phase: TerrainGenPhase,
    /// `0.0..=1.0` when a real fraction is known; `None` = indeterminate (spinner).
    pub fraction: Option<f32>,
    /// Set while a tile builds one collider of its whole map, which can take
    /// far longer than any other step.
    pub whole_map: Option<WholeMapCollider>,
    /// Set to true if the user dismissed the loading overlay manually.
    pub user_dismissed: bool,
}

impl TerrainGenStatus {
    /// What the build is doing, for the overlay and the status bar. A build of
    /// one collider for the whole map names the setting that asks for it.
    pub fn caption(&self) -> String {
        match &self.whole_map {
            Some(whole_map) if self.phase != TerrainGenPhase::Downloading => {
                format!("Building {whole_map}…")
            }
            _ => self.phase.caption().to_owned(),
        }
    }
}

/// One collider of a whole elevation map: what `lunco:layer:colliderRing =
/// false` asks for. The map's size is known once its raster is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WholeMapCollider {
    /// Height samples per side, when the raster is decoded.
    pub samples: Option<usize>,
}

impl std::fmt::Display for WholeMapCollider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("one collider of the whole map")?;
        if let Some(samples) = self.samples {
            write!(f, " of {samples} x {samples} heights")?;
        }
        f.write_str(" (lunco:layer:colliderRing = false)")
    }
}

/// Mark a DEM build as a terminal scene fault and release the terrain hold
/// immediately. The fault pauses physics through the shared safety gate while
/// leaving the process and Twin manager alive, so a replacement scene can clear
/// it at the normal teardown boundary.
fn mark_dem_build_failed(
    faults: &mut lunco_core::RuntimeFaults,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    entity: Entity,
    detail: impl Into<String>,
) {
    faults.raise(
        TERRAIN_BUILD_FAULT_KIND,
        Some(entity),
        "DEM terrain",
        detail,
    );
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::TERRAIN_READY, false);
    }
}

#[derive(Clone, Copy)]
enum DemBuildFailureDisposition {
    Terminal,
    #[cfg(any(target_arch = "wasm32", test))]
    Refinement,
}

fn report_dem_build_failed(
    commands: &mut Commands,
    faults: &mut lunco_core::RuntimeFaults,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    entity: Option<Entity>,
    detail: impl Into<String>,
    disposition: DemBuildFailureDisposition,
) {
    let detail = detail.into();
    if let (DemBuildFailureDisposition::Terminal, Some(entity)) = (disposition, entity) {
        mark_dem_build_failed(faults, holds, entity, detail.clone());
    }
    commands.trigger(dem_failure_event(detail, disposition));
}

/// Cancel generation owned by the scene being replaced. A build task and its
/// status are scene state; allowing either to survive the teardown boundary
/// makes the next scene inherit an old progress overlay (and, on native, keeps
/// the worker future alive until its old entity is eventually removed).
fn cancel_terrain_generation_on_scene_teardown(
    mut commands: Commands,
    requests: Query<
        Entity,
        Or<(
            With<DemTerrainRequest>,
            With<DemBuildTask>,
            With<DemWorkerJob>,
        )>,
    >,
    mut status: ResMut<TerrainGenStatus>,
    holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
) {
    for entity in &requests {
        commands.entity(entity).try_remove::<(
            DemTerrainRequest,
            RegionalDemRequest,
            DemBuildTask,
            DemWorkerJob,
        )>();
    }
    *status = TerrainGenStatus::default();
    if let Some(mut holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::TERRAIN_READY, false);
    }
}

/// Derive [`TerrainGenStatus`] from the terrain build components each frame. A
/// tile is "generating" while it carries a [`DemTerrainRequest`] (queued or
/// mid-native-bake) or a [`DemWorkerJob`] (web worker decode/stream, after the
/// request is consumed). Runs every frame so the overlay clears the instant the
/// last tile finishes.
///
/// On web the bake is a coarse-preview → full-refine pair, so we map component
/// state to a real fraction: `Preparing` → `Building` (coarse) → `Refining`
/// (full). Native is one async task with no incremental signal → indeterminate.
fn update_terrain_gen_status(
    // `has_request` distinguishes web's two worker phases: the request is dropped
    // once the coarse grid lands, so `job && !request` = refining the full grid.
    requests: Query<(Entity, &DemTerrainRequest, Option<&DemBuildTask>)>,
    worker_jobs: Query<(Entity, Option<&DemTerrainRequest>, &DemWorkerJob)>,
    mut status: ResMut<TerrainGenStatus>,
) {
    let mut baking = false; // native async bake task in flight
    let mut queued = false; // a request exists (queued or mid-bake)
    let mut site: Option<&str> = None;
    let mut whole_map: Option<WholeMapCollider> = None;
    for (_entity, req, task) in &requests {
        queued = true;
        baking |= task.is_some();
        if !req.collider_ring {
            let samples = task.and_then(|task| task.samples.get().copied());
            let largest = whole_map.and_then(|known| known.samples).max(samples);
            whole_map = Some(WholeMapCollider { samples: largest });
        }
        if site.is_none() {
            site = req.uri.rsplit(['/', '\\']).next().filter(|s| !s.is_empty());
        }
    }
    // Web worker phase: coarse still pending (request present) vs full refine.
    #[cfg(target_arch = "wasm32")]
    let mut download_fraction: Option<f32> = None;
    #[cfg(not(target_arch = "wasm32"))]
    let download_fraction: Option<f32> = None;
    let mut streaming_coarse = false;
    let mut refining_full = false;
    for (_entity, req, job) in &worker_jobs {
        let _ = job;
        if req.is_some() {
            streaming_coarse = true;
            #[cfg(target_arch = "wasm32")]
            {
                if let Ok(guard) = job.download_progress.lock() {
                    if let Some((done, total)) = *guard {
                        if total > 0 {
                            download_fraction = Some(done as f32 / total as f32);
                        }
                    }
                }
            }
        } else {
            refining_full = true;
        }
    }
    // Only show the giant centered loader overlay during preparation, download,
    // and coarse build (before the first mesh/collider lands). Background
    // refinement runs silently but remains part of the generation state until
    // its owned task publishes a result or scene teardown cancels the task.
    let overlay_active = queued || streaming_coarse;
    let generation_present = overlay_active || refining_full;

    if !generation_present {
        if status.active || status.user_dismissed {
            *status = TerrainGenStatus::default();
        }
        return;
    }

    if !overlay_active || status.user_dismissed {
        status.active = false;
        return;
    }

    status.active = true;
    if let Some(s) = site {
        status.site = s.to_string();
    }
    // Phase + a coarse→full fraction where the pipeline exposes one. Web streams a
    // coarse preview (physics-ready) then refines to the full grid; native is a
    // single opaque task (indeterminate spinner).
    let (phase, fraction) = if refining_full {
        (TerrainGenPhase::Refining, Some(0.66))
    } else if streaming_coarse {
        if let Some(df) = download_fraction {
            if df < 1.0 {
                (TerrainGenPhase::Downloading, Some(0.1 + df * 0.23))
            } else {
                (TerrainGenPhase::Building, Some(0.33))
            }
        } else {
            (TerrainGenPhase::Building, Some(0.33))
        }
    } else if baking {
        (TerrainGenPhase::Baking, None)
    } else {
        // A request without an admitted task is a scheduler hand-off, not 10% of
        // the bake. Keep it indeterminate until the owning task exists.
        (TerrainGenPhase::Preparing, None)
    };
    status.phase = phase;
    status.fraction = fraction;
    status.whole_map = whole_map;
}

/// Build a DEM terrain from a site directory at **native resolution**. `uri`
/// points at a `lunar_terrain_exporter` output dir; the one file read is
/// `materials/textures/heightmap.tif`, a georeferenced GeoTIFF that states its own
/// extent and projection.
///
/// `window_m` is the side length (metres) of the centred region realized as one
/// full-5 m-resolution tile (mesh + collider). `0` = the whole DEM (heavy — a
/// 16 km map is ~10 M verts; prefer tiled streaming). Detail is **never**
/// decimated.
#[Command(default, simulation)]
pub struct SpawnDemTerrain {
    pub uri: String,
    /// Fragment shader source for the terrain material. The path is resolved by
    /// the normal asset-source rules; it is not selected by the terrain engine.
    pub shader: String,
    /// CDLOD vertex shader source. Required when `lod_viz` is enabled; omitted
    /// for a static mesh that uses the shader's standard Bevy vertex stage.
    pub vertex_shader: Option<String>,
    pub window_m: f32,
    /// Visual-quality downsample target (samples per side). `0` = native (no
    /// decimation). Re-issue the command with a different value to rebuild the
    /// same site at another quality and compare.
    pub target_res: u32,
    /// Stream camera-driven CDLOD tiles using the authored terrain material
    /// instead of one static mesh; collider/physics unchanged. Production visual path.
    pub lod_viz: bool,
    /// Stream a canonical-res collider ring around runtime physical support
    /// footprints instead of one static full-DEM collider (replaces it — physics
    /// rides the streamed tiles).
    pub collider_ring: bool,
    /// Physics-only collider-ring lattice. Omitted command fields use the
    /// documented terrain-physics defaults and never read graphics quality.
    pub collider: crate::collider_ring::TerrainColliderSettings,
    /// Convenience: add a crater layer at this density (craters per hectare). `0`
    /// (default) = no craters. The USD path instead composes layers as child prims
    /// (see [`crate::terrain_layers`]); this is for the quick command path.
    pub crater_density: f32,
}

#[on_command(SpawnDemTerrain)]
fn on_spawn_dem_terrain(
    trigger: On<SpawnDemTerrain>,
    mut admitted: Local<u64>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut holds: ResMut<lunco_physics::PhysicsHolds>,
    grids: Query<Entity, With<WorldGrid>>,
    mut commands: Commands,
) {
    let ev = trigger.event();
    if ev.uri.is_empty() {
        warn!("[dem-terrain] SpawnDemTerrain with empty uri ignored");
        return;
    }
    if ev.shader.trim().is_empty() {
        warn!(
            "[dem-terrain] SpawnDemTerrain for '{}' has no shader source; author a UsdShade material or provide `shader`",
            ev.uri
        );
        return;
    }
    if ev.lod_viz
        && ev
            .vertex_shader
            .as_deref()
            .is_none_or(|source| source.trim().is_empty())
    {
        warn!(
            "[dem-terrain] SpawnDemTerrain for '{}' enables lod_viz without a CDLOD vertex shader source",
            ev.uri
        );
        return;
    }
    // Compose the layer stack: just a crater layer when requested. (The USD path
    // composes richer stacks from child layer prims.)
    let mut stack = crate::terrain_layers::TerrainLayerStack::default();
    if ev.crater_density > 0.0 {
        stack.push_layer(
            "craters",
            crate::terrain_layers::make_crater_layer(ev.crater_density, 22.0, 0.3, 0xC0FFEE),
        );
    }
    let (half_window, target_res) =
        match resolve_dem_request_parameters(ev.window_m, i64::from(ev.target_res)) {
            Ok(parameters) => parameters,
            Err(reason) => {
                warn!(
                    "[dem-terrain] rejected SpawnDemTerrain for '{}': {reason}",
                    ev.uri
                );
                return;
            }
        };
    if let Err(reason) = ev.collider.validate() {
        warn!(
            "[dem-terrain] rejected SpawnDemTerrain for '{}': {reason}",
            ev.uri
        );
        return;
    }
    // Standalone entity, anchored into the world grid at the origin cell (when it
    // exists). The USD path instead places `DemTerrainRequest` on the prim entity,
    // which already carries its USD transform + grid parentage.
    let mut material = ShaderLook::new(lunco_assets_core::engine_asset_uri(&ev.shader));
    material.vertex_shader = ev
        .vertex_shader
        .as_deref()
        .map(lunco_assets_core::engine_asset_uri);
    let Some(ordinal) = admitted.checked_add(1) else {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
        faults.raise(
            "terrain-command-identity-exhausted",
            None,
            ev.uri.clone(),
            "terrain command admission exhausted its stable identity sequence",
        );
        return;
    };
    *admitted = ordinal;
    let mut e = commands.spawn((
        DemTerrainSurface,
        lunco_physics::PhysicsOrderKey(format!("terrain-command:{ordinal:020}:{}", ev.uri)),
        Name::new("DemTerrain"),
        material,
        DemTerrainRequest {
            uri: ev.uri.clone(),
            half_window,
            target_res,
            lod_viz: ev.lod_viz,
            collider_ring: ev.collider_ring,
            collider: ev.collider,
        },
        stack,
        Transform::IDENTITY,
        Visibility::Inherited,
    ));
    if let Ok(grid) = grids.single() {
        e.try_insert((CellCoord::default(), GridAnchor, ChildOf(grid)));
    }
    debug!(
        "[dem-terrain] queued build for {} (window {} m, target_res {})",
        ev.uri, ev.window_m, ev.target_res
    );
}

/// Dig or raise the terrain with a smooth radial brush: `amplitude` metres at the
/// centre — **negative digs, positive raises** — falling to zero at `radius`. `(x, z)`
/// are terrain-local metres. Appends an edit layer to every DEM terrain; the
/// `Changed<TerrainLayerStack>` re-bake lands it in the tiles AND the collider, so the
/// rover drives exactly the hole/berm you see. Reachable from rhai / API / MCP as a
/// command: `cmd("BrushTerrain", #{x, z, radius, amplitude})`.
/// Monotonic per-session counter minting an **explicit** stable id for each runtime
/// edit (`edit/brush#7`) — never reused, so removing one edit can't collide with a
/// later one. This is the runtime stand-in for a USD prim path: once edits are
/// authored as prims, the id becomes the path and this counter goes away.
#[derive(Resource, Default)]
pub struct TerrainEditSeq(pub u64);

impl TerrainEditSeq {
    fn next(&mut self, kind: &str) -> crate::terrain_layers::LayerId {
        let id = crate::terrain_layers::LayerId::new(format!("edit/{kind}#{}", self.0));
        self.0 += 1;
        id
    }
}

/// Resolve the layer id for an edit: caller-supplied when non-empty, else the next
/// monotonic handle. Explicit either way — no synthesised heuristic.
fn edit_id(explicit: &str, kind: &str, seq: &mut TerrainEditSeq) -> crate::terrain_layers::LayerId {
    if explicit.is_empty() {
        seq.next(kind)
    } else {
        crate::terrain_layers::LayerId::new(explicit.to_string())
    }
}

/// Raise or lower terrain with a radial brush, recorded as a named edit layer
/// so it can be removed later. Document-free terrains only — a doc-backed
/// terrain's edits are authored to its USD layer instead.
#[Command(default, simulation)]
pub struct BrushTerrain {
    /// Brush centre, world X.
    pub x: f32,
    /// Brush centre, world Z.
    pub z: f32,
    pub radius: f32,
    pub amplitude: f32,
    /// Optional stable id for the edit (so it can be removed later). Empty = auto.
    pub id: String,
}

#[on_command(BrushTerrain)]
fn on_brush_terrain(
    trigger: On<BrushTerrain>,
    // Document-free terrains only — a doc-backed terrain's edits are authored to its
    // USD document (the authoring tier) and project in, so we must not mutate it here.
    mut terrains: Query<&mut crate::terrain_layers::TerrainLayerStack, Without<DocBackedTerrain>>,
    mut seq: ResMut<TerrainEditSeq>,
) {
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let id = edit_id(&ev.id, "brush", &mut seq);
    let kind = crate::terrain_layers::EditKind::Brush {
        center: [ev.x as f64, ev.z as f64],
        radius: ev.radius as f64,
        amplitude: ev.amplitude as f64,
    };
    // TODO(terrain-as-USD-doc): author this as a USD doc op on the terrain's edits
    // prim (record→journal→project), not a direct ECS mutation. Applies to every
    // terrain for now; scope by the terrain's document/prim path.
    for mut stack in &mut terrains {
        stack.add_edit(id.clone(), kind);
    }
}

/// Flatten the terrain toward `target_y` within `radius`, blending back to the
/// existing surface at the edge — the "level a landing pad" tool. `(x, z)` are
/// terrain-local metres. Reachable as `cmd("FlattenTerrain", #{x, z, radius, target_y})`.
#[Command(default, simulation)]
pub struct FlattenTerrain {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    pub target_y: f32,
    /// Optional stable id for the edit (so it can be removed later). Empty = auto.
    pub id: String,
}

#[on_command(FlattenTerrain)]
fn on_flatten_terrain(
    trigger: On<FlattenTerrain>,
    mut terrains: Query<&mut crate::terrain_layers::TerrainLayerStack, Without<DocBackedTerrain>>,
    mut seq: ResMut<TerrainEditSeq>,
) {
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let id = edit_id(&ev.id, "flatten", &mut seq);
    let kind = crate::terrain_layers::EditKind::Flatten {
        center: [ev.x as f64, ev.z as f64],
        radius: ev.radius as f64,
        target_y: ev.target_y as f64,
    };
    for mut stack in &mut terrains {
        stack.add_edit(id.clone(), kind);
    }
}

/// Place ONE hand-authored impact crater: rim radius `radius` m centred at
/// terrain-local `(x, z)`, bowl `depth` m (0 = realistic default `0.4·radius`,
/// the fresh d/D ≈ 0.2 morphology). Same analytic profile as the procedural
/// field, so it lands in mesh + collider + derived maps alike, and it is an
/// addressable edit — remove it later via `RemoveTerrainLayer{id}`. Reachable
/// as `cmd("PlaceCrater", #{x, z, radius})`.
#[Command(default, simulation)]
pub struct PlaceCrater {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    /// Bowl depth in metres; 0/absent = realistic default (0.4·radius).
    pub depth: f32,
    /// Optional stable id for the edit (so it can be removed later). Empty = auto.
    pub id: String,
}

impl PlaceCrater {
    /// The effective bowl depth: authored, or the fresh-crater default.
    pub fn depth_or_default(&self) -> f64 {
        if self.depth > 0.0 {
            self.depth as f64
        } else {
            0.4 * self.radius as f64
        }
    }
}

#[on_command(PlaceCrater)]
fn on_place_crater(
    trigger: On<PlaceCrater>,
    mut terrains: Query<&mut crate::terrain_layers::TerrainLayerStack, Without<DocBackedTerrain>>,
    mut seq: ResMut<TerrainEditSeq>,
) {
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let id = edit_id(&ev.id, "crater", &mut seq);
    let kind = crate::terrain_layers::EditKind::Crater {
        center: [ev.x as f64, ev.z as f64],
        radius: ev.radius as f64,
        depth: ev.depth_or_default(),
    };
    for mut stack in &mut terrains {
        stack.add_edit(id.clone(), kind);
    }
}

/// Place ONE hand-authored boulder at terrain-local `(x, z)`, radius `size` m —
/// its own addressable layer (removable via `RemoveTerrainLayer{id}`). Same
/// mesh/collider derivation as the procedural rock field, so it looks and
/// drives identically. Reachable as `cmd("PlaceRock", #{x, z, size})`.
#[Command(default, simulation)]
pub struct PlaceRock {
    pub x: f32,
    pub z: f32,
    /// Boulder radius in metres; 0/absent = 0.6 m.
    pub size: f32,
    /// Shape/orientation seed; 0 = derived from position (stable, varied).
    pub seed: u64,
    /// Optional stable id for the layer (so it can be removed later). Empty = auto.
    pub id: String,
}

impl PlaceRock {
    /// Effective boulder radius (default 0.6 m, clamped to sane bounds).
    pub fn size_or_default(&self) -> f32 {
        if self.size > 0.0 {
            self.size.clamp(0.05, 10.0)
        } else {
            0.6
        }
    }

    /// Effective shape seed: authored, or a stable hash of the position so two
    /// placed rocks never share facets/yaw by default.
    pub fn seed_or_default(&self) -> u64 {
        if self.seed != 0 {
            return self.seed;
        }
        let mut h = lunco_precompute::Fnv1a::new();
        h.write_u64((self.x as f64).to_bits());
        h.write_u64((self.z as f64).to_bits());
        h.finish() | 1
    }
}

#[on_command(PlaceRock)]
fn on_place_rock(
    trigger: On<PlaceRock>,
    mut terrains: Query<&mut crate::terrain_layers::TerrainLayerStack, Without<DocBackedTerrain>>,
    mut seq: ResMut<TerrainEditSeq>,
) {
    let ev = trigger.event();
    let id = edit_id(&ev.id, "rock", &mut seq);
    let layer = crate::terrain_layers::rock_instance_layer(
        [ev.x as f64, ev.z as f64],
        ev.size_or_default(),
        ev.seed_or_default(),
    );
    for mut stack in &mut terrains {
        stack.push_layer(id.clone(), layer.clone());
    }
}

/// Remove a terrain layer by its [`LayerId`] — undo a specific dig/flatten (or any
/// addressable layer). Re-bakes via `Changed<TerrainLayerStack>`. Reachable as
/// `cmd("RemoveTerrainLayer", #{id})`.
#[Command(default, simulation)]
pub struct RemoveTerrainLayer {
    pub id: String,
}

#[on_command(RemoveTerrainLayer)]
fn on_remove_terrain_layer(
    trigger: On<RemoveTerrainLayer>,
    mut terrains: Query<&mut crate::terrain_layers::TerrainLayerStack, Without<DocBackedTerrain>>,
) {
    let id = crate::terrain_layers::LayerId::new(trigger.event().id.clone());
    for mut stack in &mut terrains {
        // An edit inside the consolidated layer, or a whole authored layer.
        if !stack.remove_edit(&id) {
            stack.remove_layer(&id);
        }
    }
}

register_commands!(
    on_spawn_dem_terrain,
    on_brush_terrain,
    on_flatten_terrain,
    on_place_crater,
    on_place_rock,
    on_remove_terrain_layer
);

/// What the off-thread build produces, ready to assemble into entities.
struct DemBuild {
    /// The static visual mesh — `None` in `lod_viz` mode (tiles draw instead).
    mesh: Option<MeshData>,
    /// The static sampled terrain collider, **built off-thread** — `None` in
    /// `collider_ring` mode (a streamed collider ring replaces it). Cooking the
    /// collision mesh for a multi-million-point DEM is expensive, so it happens in
    /// the build task; the main thread only inserts the finished component.
    collider: Option<Collider>,
    /// The composed surface oracle (raster base + analytic crater/edit modifiers),
    /// always retained as the ONE `HeightSource` the streaming consumers, the
    /// derived-layer bakes, and the `TerrainHeight` query sample.
    oracle: Option<std::sync::Arc<crate::oracle::SurfaceOracle>>,
    /// The raster base grid BEFORE any layer folded in — retained so a live
    /// layer edit re-composes off it without re-reading the GeoTIFF.
    base_grid: std::sync::Arc<HeightGrid>,
    /// `lunco_terrain_bake::grid_content_key(&base_grid)`, computed where the grid was produced (off-thread
    /// on native) — assembly must never re-fold the multi-million-point raster
    /// on the main thread.
    base_key: u64,
    regional_base: Option<std::sync::Arc<lunco_terrain_bake::regional::RegisteredRegionalSurface>>,
    /// The cropped DEM's own georeferencing, when the raster declares one.
    crop_geo: Option<lunco_geotiff::GeoTransform>,
    half_extent: f32,
    /// Tile resolution actually meshed (= native crop res, or the resample target).
    res: usize,
    /// Native crop resolution before any resample (for honest logging).
    native_res: usize,
    /// Authored visual target; the authoritative oracle/collider remains native.
    visual_target_res: usize,
    site: String,
}

#[derive(Component, Clone, Copy)]
pub(crate) struct DemVisualTargetRes(pub(crate) usize);

/// The products a presentation World needs to draw a terrain the simulation
/// built: the composed surface oracle and its visual settings. A World that
/// renders but builds no DEM installs it on the terrain prim, and
/// [`TerrainSurfaceVisualizationPlugin`](crate::TerrainSurfaceVisualizationPlugin)
/// streams the visual tiles from it, or builds the static visual mesh of a
/// terrain that does not stream.
#[derive(Clone)]
pub struct TerrainVisualSource {
    oracle: std::sync::Arc<crate::oracle::SurfaceOracle>,
    visual_target_res: Option<usize>,
    lod_viz: bool,
}

impl PartialEq for TerrainVisualSource {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.oracle, &other.oracle)
            && self.visual_target_res == other.visual_target_res
            && self.lod_viz == other.lod_viz
    }
}

impl TerrainVisualSource {
    /// The visual source of a built terrain.
    pub fn of(height_field: &crate::oracle::DemHeightField, terrain: EntityRef) -> Self {
        Self {
            oracle: height_field.0.clone(),
            visual_target_res: terrain.get::<DemVisualTargetRes>().map(|res| res.0),
            lod_viz: terrain.contains::<crate::stream_viz::TerrainLodViz>(),
        }
    }

    /// Install `source` on a presentation terrain, or retire the terrain's
    /// visual products when it is `None`. A streaming terrain streams its
    /// tiles; any other builds its static visual mesh off-thread.
    pub fn apply(terrain: &mut EntityWorldMut, source: Option<Self>) {
        let Some(source) = source else {
            terrain.remove::<(
                crate::oracle::DemHeightField,
                DemVisualTargetRes,
                DemTerrainSurface,
                crate::stream_viz::TerrainLodViz,
                TerrainStaticVisual,
                TerrainStaticVisualTask,
                Mesh3d,
            )>();
            return;
        };
        terrain.insert((
            DemTerrainSurface,
            crate::oracle::DemHeightField(source.oracle),
        ));
        if let Some(res) = source.visual_target_res {
            terrain.insert(DemVisualTargetRes(res));
        }
        if !source.lod_viz {
            terrain.insert(TerrainStaticVisual);
            return;
        }
        if !terrain.contains::<crate::stream_viz::TerrainLodViz>() {
            terrain.insert((
                crate::stream_viz::TerrainLodViz,
                crate::stream_viz::LodTiles::default(),
                crate::stream_viz::PendingTileBakes::default(),
                crate::stream_viz::TerrainNodeGeometry::default(),
            ));
        }
    }
}

/// A presentation terrain drawn with one static visual mesh, built from its
/// mirrored oracle.
#[derive(Component)]
pub(crate) struct TerrainStaticVisual;

/// The static visual mesh of a [`TerrainStaticVisual`] terrain, in flight.
#[derive(Component)]
pub(crate) struct TerrainStaticVisualTask(Task<MeshData>);

/// Build the static visual mesh of each presentation terrain whose oracle
/// changed, off-thread; a newer oracle replaces (and cancels) the build.
pub(crate) fn start_static_terrain_visuals(
    mut commands: Commands,
    terrains: Query<
        (
            Entity,
            &crate::oracle::DemHeightField,
            Option<&DemVisualTargetRes>,
        ),
        (
            With<TerrainStaticVisual>,
            Or<(
                Changed<crate::oracle::DemHeightField>,
                Added<TerrainStaticVisual>,
            )>,
        ),
    >,
) {
    for (entity, height_field, target) in &terrains {
        let oracle = height_field.0.clone();
        let target_res = target.map_or(0, |target| target.0);
        let task = AsyncComputeTaskPool::get()
            .spawn(async move { static_visual_mesh(oracle.as_ref(), target_res) });
        commands
            .entity(entity)
            .try_insert(TerrainStaticVisualTask(task));
    }
}

/// Install each finished static visual mesh on its terrain.
pub(crate) fn finish_static_terrain_visuals(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut tasks: Query<(Entity, &mut TerrainStaticVisualTask)>,
) {
    for (entity, mut task) in &mut tasks {
        let Some(MeshData {
            positions,
            normals,
            uvs,
            indices,
        }) = lunco_core_runtime::poll_work(&mut task.0)
        else {
            continue;
        };
        let handle = meshes.add(lunco_obstacle_field::grid_mesh(
            positions,
            normals,
            uvs,
            &indices,
            bevy::asset::RenderAssetUsages::default(),
        ));
        commands
            .entity(entity)
            .try_remove::<TerrainStaticVisualTask>()
            .try_insert(Mesh3d(handle));
    }
}

/// The playable DEM crop's georeferencing: its body sphere, projection, centre
/// and metric lattice, as the raster declared it. Terrain-local `(x, -z)` is the
/// crop's projected `(east, north)`, so georeferenced presentation layers place
/// their samples through this one fact.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct TerrainCropGeoreference(pub lunco_geotiff::GeoTransform);

/// Build the optional static visual product from the composed oracle. The
/// collider and retained base never pass through this function: `targetRes` is
/// deliberately a visual-only projection.
fn static_visual_mesh_from_native(
    oracle: &crate::oracle::SurfaceOracle,
    native: &HeightGrid,
    target_res: usize,
) -> MeshData {
    let grid = if target_res > 0 && target_res < native.res {
        let visual_step = (2.0 * native.half_extent as f64) / (target_res.max(2) as f64 - 1.0);
        let limited = oracle.detail_limited(visual_step);
        resample(&limited, native.half_extent as f64, target_res)
    } else {
        native.clone()
    };
    grid.to_mesh_data()
}

fn static_visual_mesh(oracle: &crate::oracle::SurfaceOracle, target_res: usize) -> MeshData {
    let native = oracle.materialize();
    static_visual_mesh_from_native(oracle, &native, target_res)
}

/// Build the two static products from the one composed terrain oracle.
///
/// Native and web must use the same materialization policy and the same
/// terminal error boundary. Streaming consumers intentionally skip the
/// product they own: collider-ring terrain has no static collider and LOD
/// terrain has no static visual mesh.
fn build_dem_products(
    oracle: &crate::oracle::SurfaceOracle,
    collider_ring: bool,
    lod_viz: bool,
    target_res: usize,
) -> Result<(Option<Collider>, Option<MeshData>), String> {
    let materialized = (!collider_ring || !lod_viz).then(|| oracle.materialize());
    let collider = if collider_ring {
        None
    } else {
        let Some(grid) = materialized.as_ref() else {
            return Err("static collider requested without a materialized terrain grid".into());
        };
        let half_extent = grid.half_extent as f64;
        Some(crate::collision::terrain_collider(
            grid.to_avian_heights(),
            DVec3::new(2.0 * half_extent, 1.0, 2.0 * half_extent),
        )?)
    };
    let mesh = if lod_viz {
        None
    } else {
        let Some(grid) = materialized.as_ref() else {
            return Err("static visual mesh requested without a materialized terrain grid".into());
        };
        Some(static_visual_mesh_from_native(oracle, grid, target_res))
    };
    Ok((collider, mesh))
}

#[derive(Component)]
struct DemBuildTask {
    task: Task<Result<DemBuild, String>>,
    /// Height samples per side of the map, once the task has decoded it.
    samples: std::sync::Arc<std::sync::OnceLock<usize>>,
}

/// WEB: marks a terrain whose bake was dispatched to the off-thread DEM worker
/// (in place of a `DemBuildTask`). Carries the assembly settings the worker's
/// replies need — the request marker is dropped on the coarse reply (to release
/// the physics hold), so these can't be read from it later. `id` (from
/// [`dem_worker_job_id`]) correlates a reply back to this entity.
#[cfg(target_arch = "wasm32")]
#[derive(Component, Clone)]
pub struct DemWorkerJob {
    id: u32,
    source: String,
    collider_ring: bool,
    collider: crate::collider_ring::TerrainColliderSettings,
    lod_viz: bool,
    target_res: usize,
    #[cfg(target_arch = "wasm32")]
    pub download_progress: std::sync::Arc<std::sync::Mutex<Option<(u64, u64)>>>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component, Clone)]
pub struct DemWorkerJob;

/// Wire id for a [`DemWorkerJob`]: the entity's index XOR-folded with its
/// generation. The bare index is NOT an identity — Bevy reuses indices after a
/// despawn, and a stale reply for a mid-bake-despawned terrain must never land
/// on an unrelated entity that inherited its index.
#[cfg(target_arch = "wasm32")]
fn dem_worker_job_id(entity: Entity) -> u32 {
    let bits = entity.to_bits();
    (bits ^ (bits >> 32)) as u32
}

/// Retire a despawned terrain's in-flight worker bake. Without this the id stays
/// in the worker client's in-flight set for the session, and a later
/// worker-crash sweep emits a spurious error reply for an entity long gone.
#[cfg(target_arch = "wasm32")]
fn cancel_worker_job_on_remove(trigger: On<Remove<DemWorkerJob>>, jobs: Query<&DemWorkerJob>) {
    if let Ok(job) = jobs.get(trigger.entity) {
        lunco_terrain_bake::worker_client::cancel(job.id);
    }
}

/// Compose the surface oracle (raster base + the layers' ANALYTIC height modifiers)
/// and derive the avian collider + Bevy `MeshData` a pure [`BakedGrid`] needs into a
/// [`DemBuild`], ready for [`assemble_dem_build`]. Used by the web worker path: the
/// worker offloads the heavy GeoTIFF decode and returns the BARE grid, then this
/// runs on the main thread — the analytic composition is cheap, so web keeps the
/// SAME unbounded crater/edit realism as native. Streaming (`collider_ring` +
/// `lod_viz`) builds neither a static collider nor a static mesh (the ring / tiles
/// sample the oracle directly), so it doesn't even materialize.
#[cfg(target_arch = "wasm32")]
fn dem_build_from_baked(
    baked: BakedGrid,
    collider_ring: bool,
    lod_viz: bool,
    target_res: usize,
    contributions: Vec<crate::oracle::HeightContribution>,
) -> Result<DemBuild, String> {
    let half_extent = baked.grid.half_extent;
    let base_grid = std::sync::Arc::new(baked.base_grid);
    // The worker's `base_grid` IS the (stamped) working grid. Its content key
    // was computed before the reply crossed into the page thread.
    let base_key = baked.base_key;
    let oracle = std::sync::Arc::new(crate::oracle::SurfaceOracle::new_with_base_key(
        std::sync::Arc::new(baked.grid),
        contributions,
        base_key,
    ));
    let (collider, mesh) = build_dem_products(oracle.as_ref(), collider_ring, lod_viz, target_res)?;
    Ok(DemBuild {
        collider,
        mesh,
        oracle: Some(oracle),
        base_grid,
        base_key,
        regional_base: None,
        crop_geo: None,
        half_extent,
        res: baked.res,
        native_res: baked.native_res,
        visual_target_res: target_res,
        site: baked.site,
    })
}

/// The analytic height contributions for a terrain's layer stack — the SAME
/// composition the native build task does inline, factored out so the web worker's
/// replies ([`finish_dem_worker`]) can rebuild the oracle from the entity's stack.
#[cfg(target_arch = "wasm32")]
fn layer_contributions(
    stack: Option<&crate::terrain_layers::TerrainLayerStack>,
    base: &lunco_obstacle_field::field::HeightGrid,
    curvature_radius: Option<f64>,
) -> Vec<crate::oracle::HeightContribution> {
    let half_extent = base.half_extent;
    let mut contributions: Vec<_> = stack
        .map(|s| {
            s.0.iter()
                .filter(|e| e.layer.stamp_spec().is_none())
                .filter_map(|e| e.layer.height_modifier(half_extent))
                .collect()
        })
        .unwrap_or_default();
    if let Some(r) = curvature_radius {
        contributions.push(crate::oracle::curvature_contribution(
            r,
            base.border_datum(),
        ));
    }
    contributions
}

/// Read a DEM file's bytes through the platform's I/O.
///
/// Native reads through `lunco-storage::FileStorage`; wasm fetches same-origin
/// over HTTP (the Twin's terrain folder is staged next to the wasm under
/// `assets/`), cached in a Cache-Storage bucket so the large heightmap
/// re-hydrates instantly next load, with a background *conditional*
/// revalidation so a host-side DEM replacement is picked up on the following
/// reload. Pure I/O (an `await`, not CPU) → safe to run on the main-thread
/// event loop; the heavy decode/stamp is what moves to the worker.
async fn read_bytes(
    directory: &lunco_assets_core::AssetDirectory,
    settings: &lunco_settings::DownloadSettings,
) -> Result<Vec<u8>, String> {
    let path = directory
        .file_path_on_worker(std::path::Path::new("materials/textures/heightmap.tif"))
        .map_err(|error| error.to_string())?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = settings;
        use lunco_storage::{FileStorage, Storage, StorageHandle};
        FileStorage::new()
            .read(&StorageHandle::File(path))
            .await
            .map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    match directory {
        lunco_assets_core::AssetDirectory::File(_) => lunco_storage::OpfsStorage::new()
            .read(&lunco_storage::StorageHandle::File(path))
            .await
            .map_err(|e| e.to_string()),
        lunco_assets_core::AssetDirectory::Web(_) => {
            let url = lunco_assets_core::asset_path::web_url(&path.to_string_lossy());
            lunco_assets_core::web_fetch::fetch_bytes_cached_conditional(
                "lunco-twin-v1",
                &url,
                settings,
            )
            .await
        }
    }
}

/// A DEM that declares its body frame must sit on the body its terrain anchors
/// to: a WGS84 crop on a lunar anchor (or the reverse) would curve and light the
/// ground on the wrong body.
fn dem_frame_matches_anchor(
    frame: Option<lunco_geotiff::GeoFrame>,
    anchor_body: Option<i32>,
) -> Result<(), String> {
    match (frame, anchor_body) {
        (Some(frame), Some(body)) if frame.body_naif() != body => Err(format!(
            "DEM frame {} belongs to body {} but the terrain anchors to body {body}",
            frame.as_str(),
            frame.body_naif()
        )),
        _ => Ok(()),
    }
}

/// Exact mount authorities are never rebound; late DEM work cannot publish for
/// an outgoing source after another Twin acquires the same logical name.
fn validate_dem_source(
    source: &str,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<(), String> {
    if let Some((authority, _)) = lunco_assets_core::parse_twin_uri(source) {
        roots
            .ok_or_else(|| "DEM Twin registry is unavailable".to_owned())?
            .root_for(authority)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "DEM source Twin mount was retired".to_owned())?;
    }
    Ok(())
}

/// A failed web DEM I/O step, as reported by the detached fetch/dispatch task:
/// the [`DemWorkerJob`] id plus a user-facing cause string. The task runs with no
/// `World` access, so the REASON travels with the id and `finish_dem_worker`
/// (the drain, which does have `Commands`) publishes it as
/// [`DEM_BUILD_FAILED`] or [`DEM_REFINEMENT_FAILED`] — the id alone would have
/// made the failure unspeakable.
#[cfg(target_arch = "wasm32")]
type WasmBakeFailure = (u32, String);

#[cfg(target_arch = "wasm32")]
struct WasmBakeFailures {
    tx: std::sync::mpsc::Sender<WasmBakeFailure>,
    rx: std::sync::Mutex<std::sync::mpsc::Receiver<WasmBakeFailure>>,
}

#[cfg(target_arch = "wasm32")]
static WASM_BAKE_FAILURES: std::sync::OnceLock<WasmBakeFailures> = std::sync::OnceLock::new();

#[cfg(target_arch = "wasm32")]
fn wasm_bake_failures() -> &'static WasmBakeFailures {
    WASM_BAKE_FAILURES.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        WasmBakeFailures {
            tx,
            rx: std::sync::Mutex::new(rx),
        }
    })
}

#[cfg(target_arch = "wasm32")]
fn get_wasm_bake_failures_tx() -> &'static std::sync::mpsc::Sender<WasmBakeFailure> {
    &wasm_bake_failures().tx
}

#[cfg(target_arch = "wasm32")]
fn get_wasm_bake_failures_rx()
-> &'static std::sync::Mutex<std::sync::mpsc::Receiver<WasmBakeFailure>> {
    &wasm_bake_failures().rx
}

/// Kick a build for each pending request. On native (and the web fallback if no
/// worker was staged) the shared `bake_grid` runs in an `AsyncComputeTaskPool`
/// task; on web it is dispatched to the off-thread [`dem_worker`] so the decode +
/// crater stamp never freezes the page. Both paths run the SAME bake code.
fn start_dem_builds(
    mut commands: Commands,
    q: Query<
        (
            Entity,
            Ref<DemTerrainRequest>,
            Option<&RegionalDemRequest>,
            Option<&crate::georef::TerrainGeoref>,
            Option<&crate::terrain_layers::TerrainLayerStack>,
        ),
        (Without<DemBuildTask>, Without<DemWorkerJob>),
    >,
    curvature: Option<Res<crate::oracle::TerrainBodyCurvature>>,
    settings: Res<lunco_settings::DownloadSettings>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    #[cfg(target_arch = "wasm32")] mut faults: ResMut<lunco_core::RuntimeFaults>,
    #[cfg(target_arch = "wasm32")] mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
) {
    // Parent-body radius for site-anchored scenes — folded LAST over the layer
    // stack so the tangent-plane DEM hugs the body sphere. Georeferenced
    // requests wait one ECS update below, giving the celestial projection a
    // chance to provide it before the async build captures its inputs.
    let curvature_radius = curvature.map(|c| c.radius_m);
    for (entity, req, regional, georef, stack) in &q {
        // A document-backed terrain and its celestial site anchor are projected in
        // the same deferred ECS turn. Give the celestial bridge one update to publish
        // the terrain's body radius before capturing the composition inputs for this
        // irreversible async build. Without this barrier, the first oracle is flat,
        // then immediately replaced by a curved one — duplicate tile generation and
        // a visible startup LOD transition. Non-georeferenced terrain starts at once;
        // a georeferenced standalone terrain only waits this single update.
        if req.is_added() && georef.is_some() {
            continue;
        }
        let source = req.uri.clone();
        let regional = regional.cloned();
        let anchor_body = georef.map(|georef| georef.body);
        #[cfg(target_arch = "wasm32")]
        if regional.is_some() {
            commands
                .entity(entity)
                .try_remove::<(DemTerrainRequest, RegionalDemRequest)>();
            report_dem_build_failed(
                &mut commands,
                &mut faults,
                holds.as_deref_mut(),
                Some(entity),
                "Regional terrain preparation requires a paired DEM worker on this platform",
                DemBuildFailureDisposition::Terminal,
            );
            continue;
        }
        let source_roots = roots.as_deref().cloned();
        let dir = std::path::PathBuf::from(&source);
        // Site identity = the DEM folder name (`terrain/apollo15/` → "apollo15").
        // This is the ONE fact the raster genuinely does not carry, and the folder
        // already states it — so it needs no sidecar either. It keys the bake cache
        // and the streamed-tile store.
        let site_id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("site")
            .to_string();
        let collider_ring = req.collider_ring;
        let collider = req.collider;
        let lod_viz = req.lod_viz;
        // Captured by-value into the 'static async build task (the query item `req`
        // can't cross the task boundary).
        let half_window = req.half_window;
        let target_res = req.target_res;
        let settings = settings.clone();
        // The terrain's composed layer stack (from its USD child layer prims).
        // Height layers (craters, edits) contribute ANALYTIC modifiers to the
        // surface oracle: composed OFF-THREAD in the native build task below, and
        // on the main thread from the SAME stack after the wasm worker returns its
        // bare grid — so web keeps full analytic realism (see `finish_dem_worker`).
        // Scatter layers (rocks) are no-ops here; they run post-build.
        let layers: Vec<_> = stack
            .map(|s| s.0.iter().map(|e| e.layer.clone()).collect())
            .unwrap_or_default();
        // WASM: the DEM worker offloads GeoTIFF decode + crop + resample + static
        // stamps (craters). Only non-stamped layers (like live drawing) compose
        // analytically on the main thread.
        #[cfg(target_arch = "wasm32")]
        let stamps: Vec<_> = layers.iter().filter_map(|l| l.stamp_spec()).collect();
        #[cfg(target_arch = "wasm32")]
        let job = DemBakeJob {
            half_window: req.half_window,
            stamps,
        };

        // WEB: offload decode + stamp to the DEM Web Worker. A detached I/O task
        // fetches the bytes (an `await`, not a freeze) then hands them to the worker,
        // which streams a coarse preview and then the full grid back to
        // `finish_dem_worker`. The heavy CPU never touches the page's main thread.
        #[cfg(target_arch = "wasm32")]
        if lunco_terrain_bake::worker_client::is_available() {
            let id = dem_worker_job_id(entity);
            let download_progress = std::sync::Arc::new(std::sync::Mutex::new(None));
            commands.entity(entity).insert(DemWorkerJob {
                id,
                source: source.clone(),
                collider_ring,
                collider,
                lod_viz,
                target_res: req.target_res,
                download_progress: download_progress.clone(),
            });
            let job = job.clone();
            AsyncComputeTaskPool::get()
                .spawn(async move {
                    let tx = get_wasm_bake_failures_tx().clone();

                    let directory = match lunco_assets_core::resolve_asset_directory_on_worker(&source, source_roots.as_ref()).await {
                        Ok(directory) => directory,
                        Err(error) => { let _ = tx.send((id, format!("Terrain '{site_id}': directory admission failed: {error}"))); return; }
                    };
                    let tif_path = match directory.file_path_on_worker(std::path::Path::new("materials/textures/heightmap.tif")) {
                        Ok(path) => path,
                        Err(error) => { let _ = tx.send((id, error.to_string())); return; }
                    };
                    let tif = match &directory {
                        lunco_assets_core::AssetDirectory::File(_) => {
                            match lunco_storage::OpfsStorage::new().read(&lunco_storage::StorageHandle::File(tif_path.clone())).await {
                                Ok(bytes) => {
                                    if let Ok(mut progress) = download_progress.lock() { let size = bytes.len() as u64; *progress = Some((size, size)); }
                                    bytes
                                }
                                Err(error) => { let _ = tx.send((id, format!("Terrain '{site_id}': mounted heightmap read failed: {error}"))); return; }
                            }
                        }
                        lunco_assets_core::AssetDirectory::Web(_) => {
                        let url = lunco_assets_core::asset_path::web_url(&tif_path.to_string_lossy());
                        let progress_slot = download_progress.clone();
                        let progress_cb = wasm_bindgen::closure::Closure::<dyn FnMut(f64, f64)>::new(move |done: f64, total: f64| {
                            if let Ok(mut s) = progress_slot.lock() { *s = Some((done as u64, total as u64)); }
                        });
                        // Cached-first with a download bar, plus a background
                        // conditional revalidate: the heightmap URL is mutable (a
                        // host-side twin update replaces it in place), so a changed
                        // DEM is re-cached for the next reload instead of being
                        // served stale forever.
                        let fetched = lunco_assets_core::web_fetch::fetch_cached_with_progress_conditional(
                            "lunco-twin-v1",
                            &url,
                            0,
                            progress_cb.as_ref().unchecked_ref(),
                            &settings,
                        )
                        .await;
                        drop(progress_cb);
                        match fetched {
                            Ok(b) => b,
                            Err(e) => {
                                bevy::log::error!("[dem-terrain] tif fetch failed: {e}");
                                let _ = tx.send((
                                    id,
                                    format!(
                                        "Terrain '{site_id}': could not download the heightmap \
                                         '{url}' — no ground was created. {e}"
                                    ),
                                ));
                                return;
                            }
                        }
                        }
                    };
                    if let Err(error) = validate_dem_source(&source, source_roots.as_ref()) {
                        let _ = tx.send((id, error)); return;
                    }

                    if let Err(e) =
                        lunco_terrain_bake::worker_client::dispatch(id, &job, &site_id, &tif)
                    {
                        bevy::log::error!("[dem-terrain] worker dispatch failed: {e:?}");
                        let _ = tx.send((
                            id,
                            format!(
                                "Terrain '{site_id}': could not start the heightmap bake worker \
                                 — no ground was created. {e:?}"
                            ),
                        ));
                    }
                })
                .detach();
            continue;
        }

        // NATIVE (and web without a staged worker): full bake in an async task — a
        // real thread on native. Decode the DEM and compose the analytic surface
        // oracle here (crater/edit modifiers unbounded by grid res); the avian
        // collider + Bevy mesh derive is added off-thread too.
        let samples = std::sync::Arc::new(std::sync::OnceLock::new());
        let decoded = samples.clone();
        let task = AsyncComputeTaskPool::get().spawn(async move {
            // ONE file. The `metadata.yaml` read that used to precede this is gone:
            // the raster states its own extent and position, so there is no second
            // document to fetch, parse, or disagree with.
            let directory = lunco_assets_core::resolve_asset_directory_on_worker(
                &source,
                source_roots.as_ref(),
            )
            .await
            .map_err(|error| error.to_string())?;
            let tif = read_bytes(&directory, &settings).await?;
            validate_dem_source(&source, source_roots.as_ref())?;
            let (grid, local_geo) = lunco_terrain_bake::dem::height_grid_and_transform(&tif)
                .map_err(|e| e.to_string())?;
            dem_frame_matches_anchor(local_geo.frame, anchor_body)?;

            // Crop the playable region at native resolution. The mesh and collider
            // share this surface so visuals and contact agree.
            let (tile, mut local_geo) = lunco_terrain_bake::bake::crop_centered_with_transform(
                &grid,
                local_geo,
                half_window,
            );
            let native_res = tile.res;
            // Written once, by this task.
            let _ = decoded.set(native_res);
            if !collider_ring {
                info!(
                    "[dem-terrain] '{site_id}': building {}; with the ring only the ground \
                     near a body gets a collider",
                    WholeMapCollider {
                        samples: Some(native_res)
                    }
                );
            }
            // Keep the cropped native grid authoritative. `target_res` is only
            // applied when the static visual mesh is derived below.
            let mut tile = tile;
            let half_extent = tile.half_extent;
            let res = tile.res;
            // Retain the pristine raster base so a live layer edit re-composes off
            // it without re-reading the GeoTIFF. Its content key is folded HERE,
            // off-thread — assembly on the main thread reuses it.
            let base_grid = std::sync::Arc::new(tile.clone());
            let regional_base = if let Some(regional) = &regional {
                if !collider_ring || !lod_viz {
                    return Err(
                        "regional terrain requires streamed visual and collider tiles".into(),
                    );
                }
                if let Some(declared) = regional.local_frame {
                    if local_geo.frame.is_some_and(|actual| actual != declared) {
                        return Err("declared local frame conflicts with its DEM".into());
                    }
                    local_geo.frame = Some(declared);
                    dem_frame_matches_anchor(local_geo.frame, anchor_body)?;
                }
                let regional_directory = lunco_assets_core::resolve_asset_directory_on_worker(
                    &regional.uri,
                    source_roots.as_ref(),
                )
                .await
                .map_err(|error| error.to_string())?;
                let regional_tif = read_bytes(&regional_directory, &settings).await?;
                validate_dem_source(&regional.uri, source_roots.as_ref())?;
                let (regional_grid, regional_geo) =
                    lunco_terrain_bake::dem::height_grid_and_transform(&regional_tif)
                        .map_err(|error| error.to_string())?;
                collider
                    .for_expanded_domain(
                        f64::from(base_grid.half_extent),
                        f64::from(regional_grid.half_extent),
                    )
                    .map_err(str::to_owned)?;
                Some(std::sync::Arc::new(
                    lunco_terrain_bake::regional::RegisteredRegionalSurface::new(
                        base_grid.clone(),
                        local_geo,
                        std::sync::Arc::new(regional_grid),
                        regional_geo,
                        regional.blend_m,
                        regional.regional_offset_m,
                    )
                    .map_err(str::to_owned)?,
                ))
            } else {
                None
            };
            let base_key = regional_base.as_ref().map_or_else(
                || lunco_terrain_bake::grid_content_key(&base_grid),
                |regional| regional.content_key(),
            );
            // Fold any genuinely-rasterising layers into the working grid (most
            // height layers contribute analytically below instead).
            for layer in &layers {
                layer.stamp(&mut tile);
            }
            // Compose the surface oracle: raster base + each layer's ANALYTIC
            // height modifier, in stack (USD prim) order. The tile baker, the
            // collider ring, the derived-layer bakes, and the TerrainHeight query
            // all sample this ONE source — crater rims resolve at each consumer's
            // own sampling density, unbounded by the DEM grid. Deterministic from
            // the spec seeds; the source DEM bytes are never touched.
            let mut contributions: Vec<_> = layers
                .iter()
                .filter_map(|l| l.height_modifier(half_extent))
                .collect();
            if let Some(r) = curvature_radius {
                // Datum from the pristine raster (`base_grid`), before the stamp
                // pass above — see `spawn_restamp_task` for why.
                let datum = base_grid.border_datum();
                contributions.push(crate::oracle::curvature_contribution(r, datum));
            }
            let oracle = if let Some(regional) = &regional_base {
                let source = if layers.iter().any(|layer| layer.stamps()) {
                    std::sync::Arc::new(
                        regional
                            .with_local_grid(std::sync::Arc::new(tile))
                            .map_err(str::to_owned)?,
                    )
                } else {
                    regional.clone()
                };
                crate::oracle::SurfaceOracle::registered(source, contributions)
            } else {
                crate::oracle::SurfaceOracle::new(std::sync::Arc::new(tile), contributions)
            };
            let oracle = std::sync::Arc::new(oracle);
            // Static products are derived by the same helper as the web worker
            // path; this task only owns the native bake and its retained base.
            let (collider, mesh) =
                build_dem_products(oracle.as_ref(), collider_ring, lod_viz, target_res)?;
            Ok(DemBuild {
                collider,
                mesh,
                oracle: Some(oracle),
                base_grid,
                base_key,
                regional_base,
                crop_geo: Some(local_geo),
                half_extent,
                res,
                native_res,
                visual_target_res: target_res,
                site: site_id,
            })
        });
        commands
            .entity(entity)
            .try_insert(DemBuildTask { task, samples });
    }
}

/// Collect finished native builds and fill the requesting entity (shared assembly
/// with the web worker path via [`assemble_dem_build`]).
fn finish_dem_builds(
    mut commands: Commands,
    mut tasks: Query<(
        Entity,
        &mut DemBuildTask,
        &DemTerrainRequest,
        Option<&RegionalDemRequest>,
    )>,
    // Optional so the headless server (no render assets) still builds colliders.
    //
    // There is no material store here: the terrain owner already carries its
    // `ShaderLook` intent and `lunco-render-bevy` performs the GPU bind, so this
    // crate names no concrete material and links no `bevy_pbr`.
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    for (entity, mut task, req, regional) in &mut tasks {
        let Some(result) = lunco_core_runtime::poll_work(&mut task.task) else {
            continue;
        };
        // Request consumed — drop the task + request marker either way.
        commands
            .entity(entity)
            .try_remove::<(DemBuildTask, DemTerrainRequest, RegionalDemRequest)>();

        if let Err(error) = validate_dem_source(&req.uri, roots.as_deref()) {
            warn!("[dem-terrain] discarded retired source result: {error}");
            continue;
        }
        if let Some(regional) = regional {
            if let Err(error) = validate_dem_source(&regional.uri, roots.as_deref()) {
                warn!("[dem-terrain] discarded retired regional source result: {error}");
                continue;
            }
        }
        let built = match result {
            Ok(b) => b,
            Err(err) => {
                warn!("[dem-terrain] build failed: {err}");
                let detail = format!(
                    "Terrain build failed for DEM '{}' — no ground was created. {err}",
                    req.uri
                );
                // The terrain is simply ABSENT from here on — no collider, no
                // mesh, no oracle. Say so where the user is looking.
                report_dem_build_failed(
                    &mut commands,
                    &mut faults,
                    holds.as_deref_mut(),
                    Some(entity),
                    detail,
                    DemBuildFailureDisposition::Terminal,
                );
                continue;
            }
        };
        let collider = if let Some(oracle) = &built.oracle {
            match req.collider.for_expanded_domain(
                f64::from(oracle.half_extent()),
                f64::from(oracle.domain_half_extent()),
            ) {
                Ok(settings) => settings,
                Err(error) => {
                    report_dem_build_failed(
                        &mut commands,
                        &mut faults,
                        holds.as_deref_mut(),
                        Some(entity),
                        format!("Terrain collider admission failed: {error}"),
                        DemBuildFailureDisposition::Terminal,
                    );
                    continue;
                }
            }
        } else {
            req.collider
        };
        assemble_dem_build(
            &mut commands,
            entity,
            req.collider_ring,
            collider,
            req.lod_viz,
            built,
            meshes.as_deref_mut(),
        );
    }
}

/// Fill the terrain entity from a finished [`DemBuild`] — the shared assembly used
/// by BOTH `finish_dem_builds` (native task) and `finish_dem_worker` (web worker
/// coarse reply). Colliders spawn always (headless physics parity); the static
/// visual mesh only when render assets exist and `lod_viz` isn't streaming tiles.
#[allow(clippy::too_many_arguments)]
fn assemble_dem_build(
    commands: &mut Commands,
    entity: Entity,
    collider_ring: bool,
    collider: crate::collider_ring::TerrainColliderSettings,
    lod_viz: bool,
    built: DemBuild,
    meshes: Option<&mut Assets<Mesh>>,
) {
    if built.res > HEAVY_TILE_RES {
        warn!(
            "[dem-terrain] '{}' tile is {}² verts — heavy for a single mesh; \
             tiled streaming + LOD (M7) is the path for full-map detail",
            built.site, built.res,
        );
    }
    let h = built.half_extent as f64;
    {
        let mut e = commands.entity(entity);
        // Static full-DEM collider (`None` when a collider ring streams per-tile
        // colliders instead) — already built (off-thread on native).
        if let Some(collider) = built.collider {
            e.try_insert((RigidBody::Static, collider));
        }
        // Retain the pristine base grid + source settings so the crater layer can be
        // re-baked live from the Inspector (`UpdateObstacleFieldSpec`) without disk I/O.
        e.try_insert((
            DemBaseGrid(built.base_grid, built.base_key, built.regional_base),
            DemTerrainSource { collider_ring },
            DemVisualTargetRes(built.visual_target_res),
        ));
        match built.crop_geo {
            Some(geo) => {
                e.try_insert(TerrainCropGeoreference(geo));
            }
            None => {
                e.try_remove::<TerrainCropGeoreference>();
            }
        }
        // Retain the oracle + mark the streaming mode(s). `lod_viz` streams visual LOD
        // tiles (static mesh suppressed); `collider_ring` streams physics tiles
        // (static collider suppressed above). Both sample the retained `DemHeightField`.
        if let Some(oracle) = built.oracle {
            // Read the half-extent before the Arc moves into `DemHeightField` —
            // the collider ring derives its contact lattice from the physics owner.
            let half_extent = oracle.domain_half_extent() as f64;
            e.try_insert(crate::oracle::DemHeightField(oracle));
            if lod_viz {
                e.try_insert((
                    crate::stream_viz::TerrainLodViz,
                    crate::stream_viz::LodTiles::default(),
                    crate::stream_viz::PendingTileBakes::default(),
                    crate::stream_viz::TerrainNodeGeometry::default(),
                ));
            }
            if collider_ring {
                // A USD terrain prim may already have received its authored
                // placeholder/static collider from lunco-usd-avian. The ring is
                // the authoritative physics surface in streaming mode; keeping
                // the older shape would make the rover rest on one surface while
                // the eye sees another (the classic rover-buried-in-terrain
                // failure). Remove that competing collider before the ring tiles
                // become live.
                e.try_remove::<Collider>();
                // Construct the ring from the authored physics lattice. Visual
                // quality has no read path into this contract.
                let ring =
                    crate::collider_ring::TerrainColliderRing::from_settings(half_extent, collider);
                e.try_insert((
                    ring,
                    crate::collider_ring::ColliderTiles::default(),
                    crate::collider_ring::PendingColliderBakes::default(),
                ));
            }
        }
    }
    if let (Some(meshes), Some(mesh)) = (meshes, built.mesh) {
        let MeshData {
            positions,
            normals,
            uvs,
            indices,
        } = mesh;
        // STATIC mesh: `default()` usages keep the CPU copy — `lunco-environment`'s
        // horizon bake reads its positions back and rewrites its UVs. (The streamed
        // LOD tiles are RENDER_WORLD-only; see `stream_viz`.)
        let handle = meshes.add(lunco_obstacle_field::grid_mesh(
            positions,
            normals,
            uvs,
            &indices,
            bevy::asset::RenderAssetUsages::default(),
        ));
        commands.entity(entity).try_insert(Mesh3d(handle));
        // The request/command path places a `ShaderLook` on the terrain owner before
        // this mesh is assembled. The generic render binder therefore supplies the
        // concrete material; this assembly code never chooses a shader or creates a
        // second material intent.
    }
    let mode = match (lod_viz, collider_ring) {
        (true, true) => " [lod-viz + collider-ring]",
        (true, false) => " [lod-viz: streaming tiles]",
        (false, true) => " [collider-ring: streaming colliders]",
        (false, false) => "",
    };
    if built.res == built.native_res {
        debug!(
            "[dem-terrain] built '{}' ({}² native, ±{:.0} m){}",
            built.site, built.res, h, mode
        );
    } else {
        debug!(
            "[dem-terrain] built '{}' ({}² resampled from {}² native, ±{:.0} m){}",
            built.site, built.res, built.native_res, h, mode
        );
    }
}

/// Remove a USD mesh/placeholder collider that arrives after a streaming DEM
/// ring was installed. The ring's tiles are the sole authoritative collider in
/// this mode; a second collider on the terrain owner would support bodies at a
/// different height than the rendered DEM.
pub(crate) fn remove_late_ring_owner_colliders(
    mut commands: Commands,
    owners: Query<
        Entity,
        (
            With<crate::collider_ring::TerrainColliderRing>,
            Added<Collider>,
        ),
    >,
) {
    for entity in &owners {
        commands.entity(entity).remove::<Collider>();
    }
}

/// WEB: apply the DEM worker's replies. The **coarse** preview assembles the
/// terrain like a native build (terrain + collider ring appear, the physics hold
/// releases, rovers settle); the **full** grid then swaps in via the SAME live
/// re-stamp machinery [`finish_dem_restamp`] uses, so the tiles refine
/// near-camera-first with no despawn flash. Progressive, and no code duplicated.
#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn finish_dem_worker(
    mut commands: Commands,
    jobs: Query<(Entity, &DemWorkerJob)>,
    mut swap_q: Query<(
        &mut crate::oracle::DemHeightField,
        Option<&crate::surface_change::TerrainSurfaceChange>,
        Option<&mut crate::stream_viz::LodTiles>,
        Option<&mut crate::stream_viz::PendingTileBakes>,
        Has<Mesh3d>,
    )>,
    scattered: Query<
        (Entity, &crate::terrain_layers::TerrainScatterOwner),
        With<crate::terrain_layers::TerrainScatterEntity>,
    >,
    // The authored layer stack per terrain — its analytic crater/edit modifiers are
    // re-composed onto the worker's bare grid so web keeps full analytic realism.
    stacks: Query<&crate::terrain_layers::TerrainLayerStack>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut mesh_cache: ResMut<crate::stream_viz::LodMeshCache>,
    // `materials: Assets<StandardMaterial>` is GONE (render decoupling): `assemble_dem_build`
    // no longer binds a material here — the terrain owner carries a `ShaderLook` intent and
    // `lunco-render-bevy` does the GPU bind. `curvature` stays: it is simulation data (the body-curvature "globe
    // punch") that `layer_contributions` composes into the height field.
    curvature: Option<Res<crate::oracle::TerrainBodyCurvature>>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut admission: Option<ResMut<lunco_core_runtime::AsyncWorkAdmission>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    let curvature_radius = curvature.map(|c| c.radius_m);
    // Drain failed wasm bakes:
    if let Ok(rx) = get_wasm_bake_failures_rx().try_lock() {
        while let Ok((failed_id, reason)) = rx.try_recv() {
            let current = jobs.iter().find(|(_, job)| job.id == failed_id);
            if let Some((entity, job)) = current {
                if let Err(error) = validate_dem_source(&job.source, roots.as_deref()) {
                    warn!("[dem-terrain] discarded retired worker failure: {error}");
                    commands
                        .entity(entity)
                        .try_remove::<(DemTerrainRequest, DemWorkerJob)>();
                    continue;
                }
                commands
                    .entity(entity)
                    .remove::<(DemTerrainRequest, DemWorkerJob)>();
                report_dem_build_failed(
                    &mut commands,
                    &mut faults,
                    holds.as_deref_mut(),
                    Some(entity),
                    reason,
                    DemBuildFailureDisposition::Terminal,
                );
            } else {
                bevy::log::debug!(
                    "[dem-terrain] ignoring stale failure for retired worker job {failed_id}: {reason}"
                );
            }
        }
    }

    let mut any_full = false;
    let mut full_terrain_entities = Vec::new();
    let replies = lunco_terrain_bake::worker_client::drain_replies();
    if replies.is_empty() {
        return;
    }
    for reply in replies {
        let Some((entity, job)) = jobs.iter().find(|(_, j)| j.id == reply.id) else {
            continue;
        };
        if let Err(error) = validate_dem_source(&job.source, roots.as_deref()) {
            warn!("[dem-terrain] discarded retired worker source: {error}");
            commands
                .entity(entity)
                .try_remove::<(DemTerrainRequest, DemWorkerJob)>();
            continue;
        }
        match (reply.stage, reply.grid) {
            (lunco_terrain_bake::BakeStage::Coarse, Ok(grid)) => {
                let contributions =
                    layer_contributions(stacks.get(entity).ok(), &grid, curvature_radius);
                let site = reply.site.clone();
                let baked = BakedGrid {
                    base_grid: grid.clone(),
                    grid,
                    site: site.clone(),
                    native_res: reply.native_res,
                    res: reply.res,
                    base_key: reply.grid_key,
                    stage: lunco_terrain_bake::BakeStage::Coarse,
                };
                let built = match dem_build_from_baked(
                    baked,
                    job.collider_ring,
                    job.lod_viz,
                    job.target_res,
                    contributions,
                ) {
                    Ok(built) => built,
                    Err(err) => {
                        let detail = format!(
                            "Terrain '{}': the coarse heightmap assembly failed — no ground was created. {err}",
                            site
                        );
                        commands
                            .entity(entity)
                            .remove::<(DemTerrainRequest, DemWorkerJob)>();
                        report_dem_build_failed(
                            &mut commands,
                            &mut faults,
                            holds.as_deref_mut(),
                            Some(entity),
                            detail,
                            DemBuildFailureDisposition::Terminal,
                        );
                        continue;
                    }
                };
                // Drop the request so the physics hold releases (rovers settle on the
                // coarse collider). Keep DemWorkerJob to receive the full grid.
                commands.entity(entity).remove::<DemTerrainRequest>();
                assemble_dem_build(
                    &mut commands,
                    entity,
                    job.collider_ring,
                    job.collider,
                    job.lod_viz,
                    built,
                    meshes.as_deref_mut(),
                );
            }
            (lunco_terrain_bake::BakeStage::Full, Ok(grid)) => {
                // Re-compose the analytic oracle on the worker's full bare grid.
                let contributions =
                    layer_contributions(stacks.get(entity).ok(), &grid, curvature_radius);
                if let Ok((mut hf, previous_surface_change, tiles, pending, has_static_mesh)) =
                    swap_q.get_mut(entity)
                {
                    let base = std::sync::Arc::new(grid);
                    // D9: the ONLY `DemBaseGrid` insert is `assemble_dem_build`, and on
                    // web that ran for the COARSE preview. Without re-inserting it here
                    // the retained base stays coarse, so the next brush stroke's
                    // `spawn_restamp_task` re-composes from the coarse grid and the
                    // terrain visibly REVERTS to preview heights after sculpting.
                    // The worker calculated this key while producing the grid;
                    // folding the full reply on the page thread would recreate
                    // the cold-load hitch this progressive path is meant to avoid.
                    let base_key = reply.grid_key;
                    commands
                        .entity(entity)
                        .try_insert(DemBaseGrid(base.clone(), base_key, None));
                    let oracle =
                        std::sync::Arc::new(crate::oracle::SurfaceOracle::new_with_base_key(
                            base,
                            contributions,
                            base_key,
                        ));
                    swap_terrain_grid(
                        &mut commands,
                        entity,
                        oracle,
                        &mut hf,
                        previous_surface_change,
                        tiles,
                        pending,
                        admission.as_deref_mut(),
                        &mut mesh_cache,
                        has_static_mesh,
                        job.target_res,
                        meshes.as_deref_mut(),
                    );
                    any_full = true;
                    full_terrain_entities.push(entity);
                } else {
                    // The coarse reply landed THIS frame too, so its `DemHeightField`
                    // insert hasn't flushed yet and there's nothing to swap — assemble
                    // directly from the full grid instead (never drop the refined result).
                    let baked = BakedGrid {
                        base_grid: grid.clone(),
                        grid,
                        site: reply.site.clone(),
                        native_res: reply.native_res,
                        res: reply.res,
                        base_key: reply.grid_key,
                        stage: lunco_terrain_bake::BakeStage::Full,
                    };
                    let built = match dem_build_from_baked(
                        baked,
                        job.collider_ring,
                        job.lod_viz,
                        job.target_res,
                        contributions,
                    ) {
                        Ok(built) => built,
                        Err(err) => {
                            let detail = format!(
                                "Terrain '{}': the full heightmap assembly failed; the coarse preview remains active. {err}",
                                reply.site
                            );
                            commands.entity(entity).remove::<DemWorkerJob>();
                            report_dem_build_failed(
                                &mut commands,
                                &mut faults,
                                holds.as_deref_mut(),
                                Some(entity),
                                detail,
                                DemBuildFailureDisposition::Refinement,
                            );
                            continue;
                        }
                    };
                    commands.entity(entity).remove::<DemTerrainRequest>();
                    assemble_dem_build(
                        &mut commands,
                        entity,
                        job.collider_ring,
                        job.collider,
                        job.lod_viz,
                        built,
                        meshes.as_deref_mut(),
                    );
                    any_full = true;
                    full_terrain_entities.push(entity);
                }
                commands.entity(entity).remove::<DemWorkerJob>();
            }
            (stage, Err(e)) => {
                warn!("[dem-terrain] worker bake {stage:?} failed: {e}");
                // The job's components are dropped just below, so this reply is
                // the LAST trace of it. A Coarse failure means no terrain at all;
                // a Full failure means the coarse preview is all the user will
                // ever get. Both are the user's business, not just the log's.
                let (detail, disposition) = match stage {
                    lunco_terrain_bake::BakeStage::Full => (
                        format!(
                            "Terrain '{}': the full-detail heightmap bake failed — the low-detail \
                             preview is all that will load. {e}",
                            reply.site
                        ),
                        DemBuildFailureDisposition::Refinement,
                    ),
                    lunco_terrain_bake::BakeStage::Coarse => (
                        format!(
                            "Terrain '{}': the heightmap bake failed — no ground was created. {e}",
                            reply.site
                        ),
                        DemBuildFailureDisposition::Terminal,
                    ),
                };
                report_dem_build_failed(
                    &mut commands,
                    &mut faults,
                    holds.as_deref_mut(),
                    Some(entity),
                    detail,
                    disposition,
                );
                if matches!(stage, lunco_terrain_bake::BakeStage::Full) {
                    commands.entity(entity).remove::<DemWorkerJob>();
                } else {
                    commands
                        .entity(entity)
                        .remove::<(DemTerrainRequest, DemWorkerJob)>();
                }
            }
        }
    }
    if any_full {
        // Cached tile meshes are stale now → drop so re-baked tiles pick up the new
        // heights; despawn only each completed terrain's scatter so another
        // concurrent worker terrain is not accidentally cleared.
        commands.insert_resource(crate::stream_viz::LodMeshCache::default());
        for terrain in full_terrain_entities {
            for (scatter_entity, owner) in &scattered {
                if owner.0 == terrain {
                    commands.entity(scatter_entity).try_despawn();
                }
            }
        }
    }
}

/// Swap a freshly (re)baked surface oracle into a live terrain: replace
/// `DemHeightField`, publish the shared change record, rebuild the static mesh if
/// it uses one, and invalidate the visual products. Physics consumers then observe
/// the same record. The web worker's full-grid reply composes the oracle then calls
/// this.
#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)]
fn swap_terrain_grid(
    commands: &mut Commands,
    entity: Entity,
    oracle: std::sync::Arc<crate::oracle::SurfaceOracle>,
    hf: &mut crate::oracle::DemHeightField,
    previous_surface_change: Option<&crate::surface_change::TerrainSurfaceChange>,
    tiles: Option<Mut<crate::stream_viz::LodTiles>>,
    pending: Option<Mut<crate::stream_viz::PendingTileBakes>>,
    admission: Option<&mut lunco_core_runtime::AsyncWorkAdmission>,
    mesh_cache: &mut crate::stream_viz::LodMeshCache,
    has_static_mesh: bool,
    target_res: usize,
    meshes: Option<&mut Assets<Mesh>>,
) {
    let surface_change = crate::surface_change::TerrainSurfaceChange::next(
        previous_surface_change,
        hf.0.surface_key(),
        oracle.surface_key(),
        None,
    );
    let half = oracle.domain_half_extent() as f64;
    commands.entity(entity).try_insert(surface_change);
    if has_static_mesh {
        if let Some(meshes) = meshes {
            let MeshData {
                positions,
                normals,
                uvs,
                indices,
            } = static_visual_mesh(oracle.as_ref(), target_res);
            let handle = meshes.add(lunco_obstacle_field::grid_mesh(
                positions,
                normals,
                uvs,
                &indices,
                bevy::asset::RenderAssetUsages::default(),
            ));
            commands.entity(entity).insert(Mesh3d(handle));
        }
    }
    *hf = crate::oracle::DemHeightField(oracle);
    crate::stream_viz::invalidate_visual_products(
        commands,
        entity,
        surface_change,
        half,
        tiles,
        pending,
        admission,
        mesh_cache,
    );
    // Scatter layers re-run once the applied-marker is gone (next frame).
    commands
        .entity(entity)
        .remove::<crate::terrain_layers::TerrainLayersApplied>();
    commands
        .entity(entity)
        .remove::<crate::terrain_layers::TerrainLayersPending>();
}

/// In-flight off-thread **visual** re-stamp for a terrain: clones the pristine base
/// grid and stamps the layers into it, producing the new working [`HeightGrid`]. This
/// is the FAST path (clone + stamp only); the expensive static-collider rebuild is
/// split off into a separate debounced task ([`DemColliderDirty`]/[`DemColliderTask`])
/// so the visible terrain updates ~immediately and physics catches up after.
/// Carries the static visual `MeshData` alongside the oracle when the terrain uses
/// one (`Some` iff it had a `Mesh3d` at spawn time): rasterising the full DEM
/// (4097² ≈ 16.8 M samples through the whole modifier chain) belongs in the task
/// body, the same split the initial [`DemBuild`] makes — doing it in
/// [`finish_dem_restamp`] froze the frame on every static-mesh re-stamp.
#[derive(Component)]
pub(crate) struct DemRestampTask(
    Task<
        Result<
            (
                std::sync::Arc<crate::oracle::SurfaceOracle>,
                Option<MeshData>,
            ),
            String,
        >,
    >,
);

/// Debounce state for the static collider consumer of [`crate::surface_change::TerrainSurfaceChange`].
/// Once a committed surface settles, the static sampled terrain collider is rebuilt
/// off-thread from the current oracle. Decoupling it from the visual swap means
/// dragging a slider doesn't wait on repeated multi-million-point collider builds.
#[derive(Component)]
struct DemColliderDirty(Timer);

/// In-flight off-thread static-collider rebuild (see [`DemColliderDirty`]).
#[derive(Component)]
struct DemColliderTask(Task<(u64, Result<Collider, String>)>);

/// Settle delay before the (heavy) static collider is rebuilt after the last visual
/// re-stamp. Longer than the restamp debounce so a burst of edits rebuilds the
/// collider just once, after the heights stop changing.
const COLLIDER_DEBOUNCE_SECS: f32 = 0.6;

/// Set when a re-bake is requested while one is already running → coalesce: when the
/// current task finishes, run exactly one more with the latest stack. So dragging a
/// slider streams responsively (first edit starts immediately) and settles on a final
/// re-bake, instead of queueing a full re-stamp every frame of the drag.
#[derive(Component)]
pub(crate) struct DemRestampPending;

/// Debounce armed on each layer-stack change; the re-stamp only kicks off once it
/// elapses with no further change. Re-stamping the *whole* DEM is heavy (clone +
/// tens of thousands of crater stamps + collider build), so coalescing a slider
/// drag's many changes into ONE trailing re-stamp is what keeps live tuning from
/// piling up back-to-back full re-bakes (the "it stuck" when changing repeatedly).
#[derive(Component)]
pub(crate) struct DemRestampDebounce(Timer);

/// Settle delay before a layer edit triggers the off-thread re-stamp. Long enough to
/// swallow a continuous slider drag, short enough to feel responsive on release.
/// (Halved from 0.3 once the all-analytic restamp stopped cloning the base grid —
/// the re-compose itself is now microseconds, so the debounce IS the edit latency.)
const RESTAMP_DEBOUNCE_SECS: f32 = 0.15;

/// Spawn the off-thread **re-compose** task: rebuild the surface oracle from the
/// pristine [`DemBaseGrid`] + the stack's current layers. With analytic height
/// layers this is CHEAP (placement generation, no grid-wide rasterisation) — a
/// raster `stamp` layer still folds into a cloned base first. Just the oracle —
/// the static-collider rebuild is deferred ([`DemColliderDirty`]) so the visuals
/// don't wait on it. `needs_static_mesh` additionally rasterises the composed
/// surface into `MeshData` INSIDE the task (full-DEM, ~16.8 M samples) so
/// [`finish_dem_restamp`] only inserts the finished asset.
fn spawn_restamp_task(
    commands: &mut Commands,
    entity: Entity,
    base: &DemBaseGrid,
    stack: &crate::terrain_layers::TerrainLayerStack,
    curvature_radius: Option<f64>,
    needs_static_mesh: bool,
    visual_target_res: usize,
) {
    let base_grid = base.0.clone();
    let base_key = base.1;
    let regional_base = base.2.clone();
    let layers: Vec<_> = stack.0.iter().map(|e| e.layer.clone()).collect();
    let task = AsyncComputeTaskPool::get().spawn(async move {
        // Off-thread body → own Tracy zone (per-system spans don't reach here).
        let _span = bevy::log::info_span!("terrain_restamp").entered();
        let half_extent = base_grid.half_extent;
        // All-analytic stacks (the norm: craters/edits/over-zoom are oracle
        // modifiers) reuse the base grid Arc directly — cloning + re-stamping
        // the whole raster was a multi-MB memcpy on EVERY brush stroke, for a
        // grid that came out identical.
        let mut contributions: Vec<_> = layers
            .iter()
            .filter_map(|l| l.height_modifier(half_extent))
            .collect();
        if let Some(r) = curvature_radius {
            // The PRISTINE base decides the datum — a stamped pit or a flattened
            // pad must not change the physical site sphere used by the
            // curvature transform.
            let datum = base_grid.border_datum();
            contributions.push(crate::oracle::curvature_contribution(r, datum));
        }
        let oracle = if layers.iter().any(|l| l.stamps()) {
            // A stamp mutates the raster → a genuinely new grid, so its key must be
            // re-folded (no reuse possible).
            let mut grid = (*base_grid).clone();
            for layer in &layers {
                layer.stamp(&mut grid);
            }
            let grid = std::sync::Arc::new(grid);
            if let Some(regional) = regional_base {
                let updated = regional.with_local_grid(grid).map_err(str::to_owned)?;
                crate::oracle::SurfaceOracle::registered(
                    std::sync::Arc::new(updated),
                    contributions,
                )
            } else {
                crate::oracle::SurfaceOracle::new(grid, contributions)
            }
        } else if let Some(regional) = regional_base {
            crate::oracle::SurfaceOracle::registered(regional, contributions)
        } else {
            // Same base Arc → reuse the cached key instead of re-hashing ~10M
            // heights off-thread on every brush stroke.
            crate::oracle::SurfaceOracle::new_with_base_key(base_grid, contributions, base_key)
        };
        let oracle = std::sync::Arc::new(oracle);
        // Static-mesh terrains rasterise the composed surface HERE, off-thread —
        // the same conditional-materialize split the initial build task makes.
        // Streaming terrains skip it (tiles sample the oracle directly).
        let mesh =
            needs_static_mesh.then(|| static_visual_mesh(oracle.as_ref(), visual_target_res));
        Ok((oracle, mesh))
    });
    commands.entity(entity).try_insert(DemRestampTask(task));
}

/// Live **re-bake** of the DEM crater + rock layers when the shared
/// [`ObstacleFieldSpec`] changes (Inspector edit / networked `UpdateObstacleFieldSpec`)
/// or a [`RegenerateTerrainLayers`] force message fires. This is what makes the *one*
/// obstacle-field Inspector drive the DEM: no GeoTIFF re-read — craters re-stamp off
/// the retained [`DemBaseGrid`]. The expensive work runs OFF-THREAD ([`spawn_restamp_task`])
/// so the edit never freezes the frame; [`finish_dem_restamp`] swaps the result in.
#[allow(clippy::type_complexity)]
pub(crate) fn start_dem_restamp(
    mut events: MessageReader<RegenerateTerrainLayers>,
    time: Res<Time>,
    mut commands: Commands,
    mut q: Query<(
        Entity,
        &DemBaseGrid,
        Ref<crate::terrain_layers::TerrainLayerStack>,
        Has<DemRestampTask>,
        Option<&mut DemRestampDebounce>,
        Has<Mesh3d>,
        Option<&DemVisualTargetRes>,
        &crate::oracle::DemHeightField,
        Option<&crate::terrain_layers::TerrainScatterContent>,
        Has<TerrainRescatter>,
    )>,
    curvature: Option<Res<crate::oracle::TerrainBodyCurvature>>,
) {
    let curvature_radius = curvature.map(|c| c.radius_m);
    // Re-bake when the stack CHANGED (a layer prim / the Inspector spec was edited →
    // the stack was re-parsed + re-inserted; change detection avoids the
    // command-ordering races a one-shot message would have), or when forced.
    let forced = !events.is_empty();
    events.clear();
    for (
        entity,
        base,
        stack,
        busy,
        debounce,
        has_static_mesh,
        visual_target,
        height_field,
        scattered_content,
        rescatter,
    ) in &mut q
    {
        if forced || stack.is_changed() {
            // (Re)arm the debounce on every change so a continuous drag keeps
            // pushing the deadline out → exactly one re-stamp once the drag stops.
            match debounce {
                Some(mut d) => {
                    d.0.set_duration(std::time::Duration::from_secs_f32(RESTAMP_DEBOUNCE_SECS));
                    d.0.reset();
                }
                None => {
                    commands
                        .entity(entity)
                        .try_insert(DemRestampDebounce(Timer::from_seconds(
                            RESTAMP_DEBOUNCE_SECS,
                            TimerMode::Once,
                        )));
                }
            }
            continue;
        }
        // No change this frame: tick the pending debounce and fire when it settles.
        let Some(mut d) = debounce else { continue };
        if !d.0.tick(time.delta()).just_finished() {
            continue;
        }
        commands.entity(entity).try_remove::<DemRestampDebounce>();
        if busy {
            // A re-stamp is still running → mark for one coalesced trailing run.
            commands.entity(entity).try_insert(DemRestampPending);
            continue;
        }

        // Classify analytic stacks before creating an oracle. A rocks-only toggle
        // leaves the composed height key unchanged, so rebuilding an oracle here
        // would only discover at finish time what we can prove from layer keys now.
        // Raster-stamp stacks return `None` and take the normal worker path.
        if stack.analytic_surface_key(
            base.1,
            base.0.half_extent,
            base.0.border_datum(),
            curvature_radius,
        ) == Some(height_field.0.surface_key())
        {
            let scatter_key = stack.scatter_fingerprint();
            let scatter_changed = scattered_content.is_none_or(|c| c.0 != scatter_key);
            if scatter_changed || rescatter {
                commands
                    .entity(entity)
                    .try_insert(crate::terrain_layers::TerrainScatterRefresh);
                commands.entity(entity).try_remove::<TerrainRescatter>();
                debug!(
                    "[dem-terrain] scatter-only change; skipped oracle, tile and collider rebuild"
                );
            } else {
                debug!("[dem-terrain] analytic recompose unchanged — skipped terrain rebuild");
            }
            continue;
        }
        spawn_restamp_task(
            &mut commands,
            entity,
            base,
            &stack,
            curvature_radius,
            has_static_mesh,
            visual_target.map_or(0, |target| target.0),
        );
    }
}

/// Collect finished off-thread re-stamps: swap in the new heights + collider, then
/// trigger a **progressive** visual refresh — bump the streaming generation so live
/// tiles go stale and re-bake near-camera-first (covering the surface meanwhile)
/// rather than all being despawned at once. Rocks/overlays re-scatter next frame.
#[inline]
fn scatter_y_after_height_change(old_y: f32, old_surface_y: f64, new_surface_y: f64) -> f32 {
    old_y + (new_surface_y - old_surface_y) as f32
}

/// Move retained scatter instances inside a bounded height edit by the exact
/// oracle delta at their local X/Z. Their colliders live on the same entity, so
/// one transform update keeps render and physics together without respawning the
/// entire scatter field.
fn refresh_scatter_heights(
    scattered: &mut Query<
        (
            Entity,
            &crate::terrain_layers::TerrainScatterOwner,
            Option<&crate::terrain_layers::ProceduralRock>,
            Option<&mut Transform>,
        ),
        With<crate::terrain_layers::TerrainScatterEntity>,
    >,
    terrain: Entity,
    old_oracle: &crate::oracle::SurfaceOracle,
    new_oracle: &crate::oracle::SurfaceOracle,
    bounds: Option<[f64; 4]>,
) {
    use lunco_terrain_core::HeightSource;

    let Some([min_x, min_z, max_x, max_z]) = bounds else {
        return;
    };
    for (_, owner, _, transform) in scattered.iter_mut() {
        if owner.0 != terrain {
            continue;
        }
        let Some(mut transform) = transform else {
            continue;
        };
        let x = transform.translation.x as f64;
        let z = transform.translation.z as f64;
        if x < min_x || x > max_x || z < min_z || z > max_z {
            continue;
        }
        let old_surface_y = old_oracle.height_at(x, z);
        let new_surface_y = new_oracle.height_at(x, z);
        transform.translation.y =
            scatter_y_after_height_change(transform.translation.y, old_surface_y, new_surface_y);
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn finish_dem_restamp(
    mut commands: Commands,
    mut tasks: Query<(
        Entity,
        &mut DemRestampTask,
        &mut crate::oracle::DemHeightField,
        Option<&mut crate::stream_viz::LodTiles>,
        Option<&mut crate::stream_viz::PendingTileBakes>,
        Option<&crate::surface_change::TerrainSurfaceChange>,
        Has<DemRestampPending>,
        Option<&TerrainDirty>,
        Has<TerrainRescatter>,
        &crate::terrain_layers::TerrainLayerStack,
        Option<&crate::terrain_layers::TerrainScatterContent>,
    )>,
    mut scattered: Query<
        (
            Entity,
            &crate::terrain_layers::TerrainScatterOwner,
            Option<&crate::terrain_layers::ProceduralRock>,
            Option<&mut Transform>,
        ),
        With<crate::terrain_layers::TerrainScatterEntity>,
    >,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut mesh_cache: ResMut<crate::stream_viz::LodMeshCache>,
    mut admission: Option<ResMut<lunco_core_runtime::AsyncWorkAdmission>>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
) {
    for (
        entity,
        mut task,
        mut hf,
        tiles,
        pending,
        previous_surface_change,
        was_pending,
        dirty,
        rescatter,
        stack,
        scattered_content,
    ) in &mut tasks
    {
        let Some(result) = lunco_core_runtime::poll_work(&mut task.0) else {
            continue;
        };
        commands.entity(entity).try_remove::<DemRestampTask>();
        let (oracle, mesh_data) = match result {
            Ok(result) => result,
            Err(error) => {
                report_dem_build_failed(
                    &mut commands,
                    &mut faults,
                    holds.as_deref_mut(),
                    Some(entity),
                    format!("Terrain recomposition failed: {error}"),
                    DemBuildFailureDisposition::Terminal,
                );
                continue;
            }
        };

        // The region this re-bake must refresh: `Some` = a bounded edit (only those
        // tiles + no rock re-scatter); `None`/absent = whole terrain.
        let dirty_bounds = dirty.and_then(|d| d.bounds);
        // Consume the mark so the NEXT change starts clean.
        commands.entity(entity).try_remove::<TerrainDirty>();

        // Idempotent, content-addressed swap: a recompose whose height content
        // (`surface_key`) and scatter fingerprint both match the admitted surface is
        // a no-op — swap nothing, invalidate nothing, re-scatter nothing. This
        // is what makes redundant triggers (the startup Added-as-changed stack
        // observation, USD recompose echoes) harmless by design instead of each
        // needing bespoke suppression.
        let same_heights = oracle.surface_key() == hf.0.surface_key();
        let same_scatter = scattered_content.is_some_and(|c| c.0 == stack.scatter_fingerprint());
        if same_heights && same_scatter && !rescatter {
            if was_pending {
                // A further change landed mid-task: let it recompose (and be
                // judged on ITS content) rather than dropping it.
                commands.entity(entity).try_remove::<DemRestampPending>();
                commands
                    .entity(entity)
                    .try_insert(DemRestampDebounce(Timer::from_seconds(
                        RESTAMP_DEBOUNCE_SECS,
                        TimerMode::Once,
                    )));
            }
            debug!("[dem-terrain] recompose produced identical content — no-op");
            continue;
        }

        // A generic rocks toggle changes only scatter content. Do not swap the
        // unchanged oracle, invalidate every streamed tile, or rebuild the
        // collider ring/static collider. The old path treated every obstacle
        // spec edit as a whole terrain edit, making a rocks checkbox look like
        // a slow DEM reload.
        if same_heights && (!same_scatter || rescatter) {
            commands.entity(entity).try_remove::<(
                crate::terrain_layers::TerrainLayersApplied,
                crate::terrain_layers::TerrainLayersPending,
            )>();
            commands.entity(entity).try_remove::<TerrainRescatter>();
            for (scatter_entity, owner, procedural, _) in &mut scattered {
                if owner.0 == entity {
                    crate::terrain_layers::retire_scatter_entity(
                        &mut commands,
                        scatter_entity,
                        procedural.is_some(),
                        None,
                    );
                }
            }
            if was_pending {
                commands.entity(entity).try_remove::<DemRestampPending>();
                commands
                    .entity(entity)
                    .try_insert(DemRestampDebounce(Timer::from_seconds(
                        RESTAMP_DEBOUNCE_SECS,
                        TimerMode::Once,
                    )));
            }
            debug!("[dem-terrain] scatter-only layer change; retained terrain tiles and collider");
            continue;
        }

        let half = oracle.domain_half_extent() as f64;
        let surface_change = crate::surface_change::TerrainSurfaceChange::next(
            previous_surface_change,
            hf.0.surface_key(),
            oracle.surface_key(),
            dirty_bounds,
        );
        let scoped = surface_change.dirty_bounds.is_some();
        commands.entity(entity).try_insert(surface_change);

        // Swap in the static visual mesh, if this terrain uses one (not streaming).
        // The full-DEM rasterisation already happened in the task body
        // (`spawn_restamp_task`) — 16.8 M oracle samples here stalled `Update`.
        if let Some(MeshData {
            positions,
            normals,
            uvs,
            indices,
        }) = mesh_data
        {
            if let Some(meshes) = meshes.as_mut() {
                commands.entity(entity).try_insert(Mesh3d(meshes.add(
                    lunco_obstacle_field::grid_mesh(
                        positions,
                        normals,
                        uvs,
                        &indices,
                        bevy::asset::RenderAssetUsages::default(),
                    ),
                )));
            }
        }
        // A bounded height edit does not rebuild scatter. Move the retained
        // entities by the exact surface delta so their visual sink and collider
        // remain attached to the edited surface.
        if scoped && !rescatter {
            refresh_scatter_heights(
                &mut scattered,
                entity,
                &hf.0,
                &oracle,
                surface_change.dirty_bounds,
            );
        }
        // Swap in the new surface (streaming tiles, collider ring, TerrainHeight query).
        *hf = crate::oracle::DemHeightField(oracle);

        crate::stream_viz::invalidate_visual_products(
            &mut commands,
            entity,
            surface_change,
            half,
            tiles,
            pending,
            admission.as_deref_mut(),
            &mut mesh_cache,
        );

        // A bounded edit leaves the crater/rock fields untouched, so DON'T re-scatter
        // (that despawn+respawn of every rock is a big part of the per-edit cost). A
        // whole-terrain change re-scatters: clear the applied-marker so scatter re-runs.
        // The scatter-only tier (`TerrainRescatter` — e.g. a placed rock) re-scatters
        // too, while keeping the tile re-bake scoped to the marked bounds.
        if !scoped || rescatter {
            commands.entity(entity).try_remove::<(
                crate::terrain_layers::TerrainLayersApplied,
                crate::terrain_layers::TerrainLayersPending,
            )>();
            commands.entity(entity).try_remove::<TerrainRescatter>();
            for (scatter_entity, owner, procedural, _) in &mut scattered {
                if owner.0 == entity {
                    crate::terrain_layers::retire_scatter_entity(
                        &mut commands,
                        scatter_entity,
                        procedural.is_some(),
                        None,
                    );
                }
            }
        }

        // Coalesced trailing re-bake (a change arrived mid-task): re-arm the debounce
        // rather than spawning immediately, so a still-active drag keeps coalescing.
        if was_pending {
            commands.entity(entity).try_remove::<DemRestampPending>();
            commands
                .entity(entity)
                .try_insert(DemRestampDebounce(Timer::from_seconds(
                    RESTAMP_DEBOUNCE_SECS,
                    TimerMode::Once,
                )));
        }
        debug!("[dem-terrain] regenerated terrain layers (±{:.0} m)", half);
    }
}

/// Debounced **static-collider rebuild**, decoupled from the visual re-stamp. A new
/// shared surface revision resets the settle timer; once edits stop, this builds the
/// sampled terrain collider OFF-THREAD from the current oracle. A stale in-flight result
/// is rejected by its oracle key before it can replace the current collider.
fn start_dem_collider(
    time: Res<Time>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &crate::oracle::DemHeightField,
            Has<DemColliderTask>,
            Option<Ref<'_, crate::surface_change::TerrainSurfaceChange>>,
            Option<&mut DemColliderDirty>,
        ),
        Without<crate::collider_ring::TerrainColliderRing>,
    >,
) {
    for (entity, hf, busy, surface_change, dirty) in &mut q {
        if surface_change.is_some_and(|change| change.is_changed()) {
            if let Some(mut dirty) = dirty {
                dirty.0.reset();
            } else {
                commands
                    .entity(entity)
                    .try_insert(DemColliderDirty(Timer::from_seconds(
                        COLLIDER_DEBOUNCE_SECS,
                        TimerMode::Once,
                    )));
            }
            continue;
        }
        let Some(mut dirty) = dirty else { continue };
        if !dirty.0.tick(time.delta()).just_finished() {
            continue;
        }
        commands.entity(entity).try_remove::<DemColliderDirty>();
        if busy {
            // A build is still running with older heights → re-arm so we rebuild once
            // more from the latest grid when it frees up.
            commands
                .entity(entity)
                .try_insert(DemColliderDirty(Timer::from_seconds(
                    COLLIDER_DEBOUNCE_SECS,
                    TimerMode::Once,
                )));
            continue;
        }
        let oracle = hf.0.clone();
        let surface_key = oracle.surface_key();
        let task = AsyncComputeTaskPool::get().spawn(async move {
            // Off-thread body → own Tracy zone.
            let _span = bevy::log::info_span!("terrain_static_collider_bake").entered();
            // Rasterise the composed surface at base resolution for the one static
            // heightfield (streamed rings sample the oracle per-tile instead).
            let grid = oracle.materialize();
            let h = grid.half_extent as f64;
            (
                surface_key,
                crate::collision::terrain_collider(
                    grid.to_avian_heights(),
                    DVec3::new(2.0 * h, 1.0, 2.0 * h),
                ),
            )
        });
        commands.entity(entity).try_insert(DemColliderTask(task));
    }
}

/// Insert finished off-thread static colliders (see [`start_dem_collider`]).
fn finish_dem_collider(
    mut commands: Commands,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut q: Query<(
        Entity,
        &mut DemColliderTask,
        &crate::oracle::DemHeightField,
        Option<&DemColliderDirty>,
    )>,
) {
    for (entity, mut task, height_field, dirty) in &mut q {
        let Some((surface_key, collider)) = lunco_core_runtime::poll_work(&mut task.0) else {
            continue;
        };
        if surface_key != height_field.0.surface_key() {
            let mut entity_commands = commands.entity(entity);
            entity_commands.try_remove::<DemColliderTask>();
            if dirty.is_none() {
                entity_commands.try_insert(DemColliderDirty(Timer::from_seconds(
                    COLLIDER_DEBOUNCE_SECS,
                    TimerMode::Once,
                )));
            }
            continue;
        }
        commands.entity(entity).try_remove::<DemColliderTask>();
        match collider {
            Ok(collider) => {
                commands
                    .entity(entity)
                    .try_insert((RigidBody::Static, collider));
            }
            Err(detail) => {
                faults.raise(
                    "terrain-collision-cook",
                    Some(entity),
                    "static terrain collider",
                    detail,
                );
            }
        }
    }
}

/// Fire to force a re-bake of every layered DEM terrain from its current
/// [`TerrainLayerStack`]. Re-stamps off the retained base grid + re-scatters (no
/// GeoTIFF re-read). The usual live-edit path needs no message: editing a layer prim
/// re-parses + re-inserts the stack, and `start_dem_restamp` picks that up via
/// `Changed<TerrainLayerStack>`. This message is the explicit force path for when the
/// stack content is unchanged but a re-bake is still wanted.
#[derive(Message, Default)]
pub struct RegenerateTerrainLayers;

/// Live terrain tuning from the Inspector's "Craters & Rocks" panel: when the
/// shared [`ObstacleFieldSpec`] is edited (the panel fires
/// [`UpdateObstacleFieldSpec`]), rebuild every **document-free** DEM terrain's
/// crater/rock layers from the new spec. Mutating the stack trips
/// `Changed<TerrainLayerStack>`, so [`start_dem_restamp`] re-bakes OFF-THREAD off the
/// retained base grid and refreshes the tiles progressively — no GeoTIFF re-read.
///
/// **Doc-backed terrains are excluded** (`Without<DocBackedTerrain>`): their crater/
/// rock layers are USD-authored (`lunco:layer` prims) and owned by the projection, so
/// mutating the stack directly would (a) fight the next USD re-projection and (b) run
/// a full re-stamp of a possibly huge terrain (e.g. the ±4 km moonbase — 10 M verts)
/// on every slider tick. Tuning a doc-backed terrain's craters must author to its USD
/// crater prim instead (SetAttribute → project → bounded re-stamp), the same
/// authoring tier the edit commands use — TODO, and it needs bounded re-bake to be
/// cheap on large terrains.
fn on_obstacle_spec_rebuild_layers(
    trigger: On<lunco_obstacle_field::plugin::UpdateObstacleFieldSpec>,
    mut terrains: Query<&mut crate::terrain_layers::TerrainLayerStack, Without<DocBackedTerrain>>,
) {
    let spec = trigger.event().spec.clone();
    for mut stack in &mut terrains {
        crate::terrain_layers::apply_obstacle_spec_to_stack(&mut stack, &spec);
    }
}

// ── Incremental region re-bake ────────────────────────────────────────────────

/// The region a pending re-bake must refresh, accumulated from the edits since the
/// last bake. `Some([min_x, min_z, max_x, max_z])` (terrain-local metres) = a bounded
/// patch (a brush/flatten touches only `center ± radius`): [`finish_dem_restamp`]
/// re-bakes only the tiles overlapping it and leaves the rock scatter alone. `None`
/// — or the component absent — = whole terrain (a spec change / first load).
/// Consumed (removed) by the re-bake. This is what turns an edit into an O(patch)
/// re-bake instead of O(whole map). New layer types get incremental re-bake for free
/// by declaring their footprint here; undo/redo scopes via the removed edit's bounds.
#[derive(Component, Default)]
pub struct TerrainDirty {
    /// Union of dirtied AABBs, or `None` = whole terrain (sticky once whole).
    pub bounds: Option<[f64; 4]>,
}

/// Scatter-only dirty tier: the stack gained/lost a SCATTER layer (e.g. a placed
/// rock) but heights are untouched — the re-bake stays scoped (no tile/mesh-cache
/// invalidation beyond the marked bounds) yet the scatter layers still re-run.
/// Consumed by [`finish_dem_restamp`] alongside [`TerrainDirty`].
#[derive(Component)]
pub struct TerrainRescatter;

impl TerrainDirty {
    /// Grow the dirty region by a bounded edit's AABB. A whole-terrain (`None`) mark
    /// is a superset, so a later bounded patch can never shrink it back.
    fn grow(&mut self, aabb: [f64; 4]) {
        if let Some(b) = &mut self.bounds {
            b[0] = b[0].min(aabb[0]);
            b[1] = b[1].min(aabb[1]);
            b[2] = b[2].max(aabb[2]);
            b[3] = b[3].max(aabb[3]);
        }
    }
}

/// Accumulate `mark` onto every re-stampable DEM terrain (doc-free AND doc-backed —
/// this keys off the edit *command*, not which apply-path ran). `Some(aabb)` grows the
/// patch; `None` marks the whole terrain.
fn accumulate_terrain_dirty(
    commands: &mut Commands,
    q: &mut Query<(Entity, Option<&mut TerrainDirty>), With<DemBaseGrid>>,
    mark: Option<[f64; 4]>,
) {
    for (e, dirty) in q.iter_mut() {
        match (dirty, mark) {
            (Some(mut d), Some(aabb)) => d.grow(aabb),
            (Some(mut d), None) => d.bounds = None, // whole terrain wins (sticky)
            (None, m) => {
                commands.entity(e).try_insert(TerrainDirty { bounds: m });
            }
        }
    }
}

fn edit_command_aabb(x: f32, z: f32, radius: f32) -> [f64; 4] {
    [
        (x - radius) as f64,
        (z - radius) as f64,
        (x + radius) as f64,
        (z + radius) as f64,
    ]
}

/// Mark a brush edit's footprint dirty (see [`TerrainDirty`]). Registered alongside
/// [`on_brush_terrain`] / the doc-backed authoring observer — it only records the
/// region; the apply-path does the height change.
fn on_brush_terrain_dirty(
    trigger: On<BrushTerrain>,
    mut commands: Commands,
    mut q: Query<(Entity, Option<&mut TerrainDirty>), With<DemBaseGrid>>,
) {
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    accumulate_terrain_dirty(
        &mut commands,
        &mut q,
        Some(edit_command_aabb(ev.x, ev.z, ev.radius)),
    );
}

/// Mark a flatten edit's footprint dirty (see [`TerrainDirty`]).
fn on_flatten_terrain_dirty(
    trigger: On<FlattenTerrain>,
    mut commands: Commands,
    mut q: Query<(Entity, Option<&mut TerrainDirty>), With<DemBaseGrid>>,
) {
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    accumulate_terrain_dirty(
        &mut commands,
        &mut q,
        Some(edit_command_aabb(ev.x, ev.z, ev.radius)),
    );
}

/// Mark a placed crater's footprint dirty (see [`TerrainDirty`]) — the ejecta
/// apron reaches past the rim radius, so the footprint uses the crater reach.
fn on_place_crater_dirty(
    trigger: On<PlaceCrater>,
    mut commands: Commands,
    mut q: Query<(Entity, Option<&mut TerrainDirty>), With<DemBaseGrid>>,
) {
    let ev = trigger.event();
    if ev.radius <= 0.0 {
        return;
    }
    let reach = ev.radius * lunco_terrain_core::CRATER_REACH as f32;
    accumulate_terrain_dirty(
        &mut commands,
        &mut q,
        Some(edit_command_aabb(ev.x, ev.z, reach)),
    );
}

/// A placed rock changes no heights: mark its tiny footprint dirty (keeps the
/// tile re-bake scoped ≈ no-op) and arm the scatter-only tier so the rock
/// actually spawns (see [`TerrainRescatter`]).
fn on_place_rock_dirty(
    trigger: On<PlaceRock>,
    mut commands: Commands,
    mut q: Query<(Entity, Option<&mut TerrainDirty>), With<DemBaseGrid>>,
) {
    let ev = trigger.event();
    let size = ev.size_or_default();
    accumulate_terrain_dirty(
        &mut commands,
        &mut q,
        Some(edit_command_aabb(ev.x, ev.z, size)),
    );
    for (e, _) in q.iter() {
        commands.entity(e).try_insert(TerrainRescatter);
    }
}

/// Scope an undo/remove to the removed edit's footprint (see [`TerrainDirty`]). A
/// removed brush/flatten dirties only its own AABB; removing a whole layer (crater/
/// rock) or an unknown id falls back to a whole-terrain re-bake. Reads the stack
/// BEFORE the removal observer runs (registered first), so the edit is still present.
fn on_remove_terrain_layer_dirty(
    trigger: On<RemoveTerrainLayer>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &crate::terrain_layers::TerrainLayerStack,
            Option<&mut TerrainDirty>,
        ),
        With<DemBaseGrid>,
    >,
) {
    let id = crate::terrain_layers::LayerId::new(trigger.event().id.clone());
    for (e, stack, dirty) in q.iter_mut() {
        let mark = stack.edit_bounds(&id); // Some = a bounded edit; None = whole layer / absent
        match (dirty, mark) {
            (Some(mut d), Some(aabb)) => d.grow(aabb),
            (Some(mut d), None) => d.bounds = None,
            (None, m) => {
                commands.entity(e).try_insert(TerrainDirty { bounds: m });
            }
        }
    }
}

/// A live crater/rock spec change re-bakes the WHOLE terrain, so mark it as such.
fn on_obstacle_spec_dirty(
    _trigger: On<lunco_obstacle_field::plugin::UpdateObstacleFieldSpec>,
    mut commands: Commands,
    mut q: Query<(Entity, Option<&mut TerrainDirty>), With<DemBaseGrid>>,
) {
    accumulate_terrain_dirty(&mut commands, &mut q, None);
}

/// Force a whole-oracle re-compose when parent-body curvature changes. Initial
/// georeferenced builds wait for the curvature resource, but this remains the
/// correct path for a later site/body transition and for an old in-flight build
/// that crossed such a transition. Identical composition is content-addressed
/// and therefore leaves live tiles untouched.
fn restamp_on_curvature(
    curvature: Option<Res<crate::oracle::TerrainBodyCurvature>>,
    new_dems: Query<(), Added<crate::oracle::DemHeightField>>,
    mut regen: MessageWriter<RegenerateTerrainLayers>,
    mut had: Local<bool>,
) {
    let Some(c) = curvature else {
        // Resource removed (site anchor gone) → flatten surviving DEMs back.
        if *had {
            *had = false;
            regen.write(RegenerateTerrainLayers);
        }
        return;
    };
    *had = true;
    if c.is_changed() || !new_dems.is_empty() {
        regen.write(RegenerateTerrainLayers);
    }
}

/// Register the DEM-terrain command + spawn systems. Called from
/// [`crate::plugin::TerrainSurfacePlugin`].
pub(crate) fn register(app: &mut App) {
    app.register_type::<SpawnDemTerrain>()
        .init_resource::<TerrainEditSeq>()
        .init_resource::<TerrainGenStatus>()
        .init_resource::<lunco_core::RuntimeFaults>()
        .init_resource::<crate::stream_viz::LodMeshCache>()
        .add_message::<RegenerateTerrainLayers>()
        .add_observer(on_obstacle_spec_rebuild_layers)
        // Dirty-region markers — registered BEFORE the command observers (below) so a
        // remove reads the edit's bounds before the removal applies.
        .add_observer(on_brush_terrain_dirty)
        .add_observer(on_flatten_terrain_dirty)
        .add_observer(on_place_crater_dirty)
        .add_observer(on_place_rock_dirty)
        .add_observer(on_remove_terrain_layer_dirty)
        .add_observer(on_obstacle_spec_dirty)
        .add_systems(
            lunco_core::SceneTeardown,
            cancel_terrain_generation_on_scene_teardown,
        )
        .add_systems(
            Update,
            (
                start_dem_builds,
                finish_dem_builds,
                restamp_on_curvature.before(start_dem_restamp),
                start_dem_restamp,
                finish_dem_restamp,
                start_dem_collider.after(finish_dem_restamp),
                finish_dem_collider.after(start_dem_collider),
                remove_late_ring_owner_colliders,
                update_terrain_gen_status,
            )
                .in_set(crate::plugin::TerrainSurfaceSet::Build),
        );
    // WEB: register the off-thread DEM bake worker URL (staged by build_web.sh next
    // to the wasm) and the reply-draining system that applies the coarse-then-full
    // grids. The worker is spawned lazily on the first bake dispatch.
    #[cfg(target_arch = "wasm32")]
    {
        lunco_terrain_bake::worker_client::set_worker_url("./dem-worker/dem_worker_bootstrap.js");
        app.add_observer(cancel_worker_job_on_remove);
        app.add_systems(Update, finish_dem_worker);
    }
    register_all_commands(app);
}

#[cfg(test)]
mod visual_product_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn unchanged_pending_scatter_survives_recomposition_but_changed_content_refreshes() {
        use crate::terrain_layers::{
            TerrainLayerStack, TerrainLayersPending, TerrainScatterContent, TerrainScatterRefresh,
        };

        let base = Arc::new(HeightGrid {
            res: 3,
            half_extent: 10.0,
            heights: vec![0.0; 9],
        });
        let base_key = lunco_terrain_bake::grid_content_key(&base);
        let oracle = Arc::new(crate::oracle::SurfaceOracle::bare(base.clone()));
        let mut stack = TerrainLayerStack::default();
        stack.push_layer(
            "rocks",
            crate::terrain_layers::rock_layer(
                lunco_obstacle_field::spec::ObstacleFieldSpec::default().rocks,
                10.0,
                Pattern::PoissonDisk { min_spacing: 3.0 },
                42,
            ),
        );
        let fingerprint = stack.scatter_fingerprint();
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_message::<RegenerateTerrainLayers>()
            .add_systems(Update, start_dem_restamp);
        let terrain = app
            .world_mut()
            .spawn((
                DemBaseGrid(base, base_key, None),
                crate::oracle::DemHeightField(oracle.clone()),
                stack,
                TerrainScatterContent(fingerprint),
                TerrainLayersPending,
            ))
            .id();
        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(200));
        app.update();
        assert!(app.world().get::<TerrainLayersPending>(terrain).is_some());
        assert!(app.world().get::<TerrainScatterRefresh>(terrain).is_none());
        assert!(app.world().get::<DemRestampTask>(terrain).is_none());
        assert!(app.world().get::<DemRestampDebounce>(terrain).is_none());
        assert!(Arc::ptr_eq(
            &app.world()
                .get::<crate::oracle::DemHeightField>(terrain)
                .unwrap()
                .0,
            &oracle
        ));

        app.world_mut()
            .get_mut::<TerrainLayerStack>(terrain)
            .unwrap()
            .remove_layer(&"rocks".into());
        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(200));
        app.update();
        assert!(app.world().get::<TerrainScatterRefresh>(terrain).is_some());
        assert!(app.world().get::<DemRestampTask>(terrain).is_none());
        assert_eq!(
            app.world().get::<TerrainScatterContent>(terrain).unwrap().0,
            fingerprint
        );
    }

    #[test]
    fn spawn_dem_parameters_preserve_documented_zero_semantics() {
        assert_eq!(
            resolve_dem_request_parameters(0.0, 0).expect("zero parameters are valid"),
            (f64::INFINITY, 0)
        );
        assert_eq!(
            resolve_dem_request_parameters(512.0, 128).expect("explicit parameters are valid"),
            (256.0, 128)
        );
    }

    #[test]
    fn spawn_dem_parameters_reject_invalid_quality_instead_of_clamping() {
        for window_m in [f32::NAN, f32::INFINITY, -1.0, MAX_WINDOW_M + 1.0] {
            assert!(resolve_dem_request_parameters(window_m, 0).is_err());
        }
        for target_res in [
            -1,
            1,
            i64::from(MIN_TARGET_RES - 1),
            i64::from(MAX_TARGET_RES) + 1,
        ] {
            assert!(resolve_dem_request_parameters(0.0, target_res).is_err());
        }
    }

    #[test]
    fn spawn_dem_command_defaults_keep_physics_parameters_explicit() {
        let command: SpawnDemTerrain = serde_json::from_str(r#"{"uri":"terrain/site"}"#)
            .expect("command defaults deserialize");
        assert_eq!(
            command.collider,
            crate::collider_ring::TerrainColliderSettings::default()
        );
    }

    #[test]
    fn target_resolution_changes_only_the_static_visual_product() {
        let native = HeightGrid {
            res: 9,
            half_extent: 4.0,
            heights: (0..81).map(|i| i as f64).collect(),
        };
        let oracle = crate::oracle::SurfaceOracle::bare(Arc::new(native.clone()));
        let mesh = static_visual_mesh(&oracle, 3);

        assert_eq!(mesh.positions.len(), 9);
        assert_eq!(mesh.indices.len(), 24);
        assert_eq!(oracle.materialize().res, native.res);
        assert_eq!(oracle.materialize().heights, native.heights);
    }

    #[test]
    fn a_whole_map_collider_names_its_setting_and_the_map_size() {
        let mut status = TerrainGenStatus {
            phase: TerrainGenPhase::Baking,
            ..Default::default()
        };
        assert_eq!(status.caption(), TerrainGenPhase::Baking.caption());
        status.whole_map = Some(WholeMapCollider {
            samples: Some(2001),
        });
        assert_eq!(
            status.caption(),
            "Building one collider of the whole map of 2001 x 2001 heights \
             (lunco:layer:colliderRing = false)…"
        );
    }

    #[test]
    fn queued_generation_status_is_indeterminate() {
        let mut app = App::new();
        app.init_resource::<TerrainGenStatus>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .add_systems(Update, update_terrain_gen_status);
        app.world_mut().spawn(DemTerrainRequest {
            uri: "terrain/apollo15".into(),
            half_window: 10.0,
            target_res: 0,
            lod_viz: false,
            collider_ring: false,
            collider: crate::collider_ring::TerrainColliderSettings::default(),
        });

        app.update();

        let status = app.world().resource::<TerrainGenStatus>();
        assert!(status.active);
        assert_eq!(status.phase, TerrainGenPhase::Preparing);
        assert_eq!(status.fraction, None);
    }

    #[test]
    fn bounded_height_refresh_preserves_scatter_sink_offset() {
        assert_eq!(scatter_y_after_height_change(-0.25, 10.0, 12.5), 2.25);
    }

    #[test]
    fn scene_teardown_cancels_generation_and_clears_status() {
        let mut app = App::new();
        app.init_resource::<TerrainGenStatus>();
        app.init_resource::<lunco_physics::PhysicsHolds>();
        app.add_systems(
            lunco_core::SceneTeardown,
            cancel_terrain_generation_on_scene_teardown,
        );
        app.world_mut()
            .resource_mut::<lunco_physics::PhysicsHolds>()
            .set(lunco_physics::PhysicsHolds::TERRAIN_READY, true);
        app.world_mut().resource_mut::<TerrainGenStatus>().active = true;
        app.world_mut().resource_mut::<TerrainGenStatus>().site = "apollo15".into();
        let entity = app
            .world_mut()
            .spawn(DemTerrainRequest {
                uri: "terrain/apollo15".into(),
                half_window: 10.0,
                target_res: 0,
                lod_viz: false,
                collider_ring: false,
                collider: crate::collider_ring::TerrainColliderSettings::default(),
            })
            .id();

        lunco_core::run_scene_teardown(app.world_mut());

        assert!(app.world().get_entity(entity).is_ok());
        assert!(
            app.world()
                .get_entity(entity)
                .is_ok_and(|entity| !entity.contains::<DemTerrainRequest>())
        );
        let status = app.world().resource::<TerrainGenStatus>();
        assert!(!status.active);
        assert!(status.site.is_empty());
        assert!(!status.user_dismissed);
        assert!(
            !app.world()
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::TERRAIN_READY)
        );
    }

    #[test]
    fn terrain_failure_is_terminal_and_releases_only_the_terrain_gate() {
        let entity = Entity::from_raw_u32(1).expect("valid test entity");
        let mut faults = lunco_core::RuntimeFaults::default();
        let mut holds = lunco_physics::PhysicsHolds::default();
        holds.set(lunco_physics::PhysicsHolds::TERRAIN_READY, true);
        holds.set(lunco_physics::PhysicsHolds::READINESS, true);

        mark_dem_build_failed(
            &mut faults,
            Some(&mut holds),
            entity,
            "heightmap decode failed",
        );

        let fault = faults.first.as_ref().expect("terrain fault recorded");
        assert_eq!(fault.kind, TERRAIN_BUILD_FAULT_KIND);
        assert_eq!(fault.entity, Some(entity));
        assert!(!holds.holds(lunco_physics::PhysicsHolds::TERRAIN_READY));
        assert!(holds.holds(lunco_physics::PhysicsHolds::READINESS));
    }

    #[test]
    fn terrain_failure_telemetry_identifies_terminal_vs_refinement() {
        let terminal = dem_failure_event("no ground", DemBuildFailureDisposition::Terminal);
        assert_eq!(terminal.name, DEM_BUILD_FAILED);
        assert_eq!(terminal.severity, lunco_telemetry_core::Severity::Error);

        let refinement = dem_failure_event(
            "coarse terrain remains",
            DemBuildFailureDisposition::Refinement,
        );
        assert_eq!(refinement.name, DEM_REFINEMENT_FAILED);
        assert_eq!(refinement.severity, lunco_telemetry_core::Severity::Warning);
    }
}
