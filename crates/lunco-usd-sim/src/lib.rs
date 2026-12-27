//! # LunCoSim USD → Simulation Mapping
//!
//! Detects USD simulation schemas (NVIDIA PhysX Vehicles) and maps them to LunCoSim
//! simulation components. This is the **third** plugin in the USD processing pipeline,
//! running after `UsdProjectionPlugin` and alongside `UsdAvianPlugin`.
//!
//! ## Detected Schemas
//!
//! | USD Schema | LunCoSim Components | Description |
//! |---|---|---|
//! | `PhysxVehicleContextAPI` | `MobilityRoot` + `OutputPorts` | Topology-derived mobility owner plus its runtime actuator output surface |
//! | `PhysxVehicleWheelAPI` | `WheelRaycast` *or* a rigid body plus generic joint ports | Wheel — kind decided by standard joint authoring |
//!
//! ## Wheel kind: discriminated by standard authoring
//!
//! No custom `lunco:` tokens. Each `PhysxVehicleWheelAPI` wheel becomes:
//!
//! - **Joint-based** if any `def PhysicsRevoluteJoint` in the stage targets
//!   it via `rel physics:body1`. Motor torque comes from the authored Modelica
//!   electrical/mechanical network through its solved shaft boundary; the
//!   constraint is built by `lunco-usd-avian`. The wheel becomes a full
//!   rigid body with collider and the generic solved joint torque boundary.
//! - **Raycast** otherwise. The wheel entity is split into a physics
//!   entity (identity rotation, `RayCaster::new(Dir3::NEG_Y)`) plus a
//!   visual child carrying the cylinder rotation.
//!
//! ## Wheel Entity Splitting (Raycast Only)
//!
//! USD defines each wheel as a **single entity** with a mesh and a rotation (90° Z for
//! wheel orientation). However, LunCoSim's raycast wheels need two entities:
//!
//! 1. **Physics entity** — identity rotation so `RayCaster::new(Dir3::NEG_Y)` casts
//!    straight down (local space). If rotated, rays go sideways and hit the chassis.
//! 2. **Visual child entity** — 90° Z rotation + mesh so the cylinder renders as a
//!    rolling wheel (not a flat pancake).
//!
//! The `process_usd_sim_prims` system performs this split at runtime for raycast wheels.
//! Physical wheels keep the USD entity as-is (mesh + rotation are correct for rendering).
//!
//! ## Why Deferred Processing?
//!
//! The `On<Add<UsdPrimPath>>` observer fires when the entity is spawned, but the USD
//! asset may not be loaded yet (async loading). The `process_usd_sim_prims` system runs
//! in the `Update` schedule **after** `sync_usd_visuals` so the canonical stage and
//! render-free simulation intent are available before physics projection. Visual
//! products remain owned by the render pipeline and are not a simulation prerequisite.

use avian3d::prelude::*;
use bevy::ecs::system::SystemParam;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_usd_avian_contracts::{
    InitialPhysicsVelocity, PendingJointAdmission, PendingUsdJoint, ShouldBeDynamic,
};
use lunco_usd_avian_filters::filtered_pairs::SharedTireContact;
use lunco_usd_bevy_core::live_edit::{UsdLiveEditOwner, UsdLiveEditRegistry};
use lunco_usd_bevy_scene::{
    UsdPreviewOnly, UsdPrimPath, UsdSceneChangeBatch, UsdSceneGeometryPending, UsdSceneRoot,
    instance_key, is_preview_only,
};
use lunco_usd_bevy_stage::read::{read_authored_bool_strict, read_vec3_f64};
use lunco_usd_bevy_stage::{
    UsdInstanceRoot, UsdStageAsset, UsdStageProjectionPlan, canonical::CanonicalStages,
};
// Appearance + camera **intent** — this crate must never name `MeshMaterial3d`,
// `StandardMaterial`, `ShaderMaterial` or `Camera3d` (all `bevy_pbr` /
// `bevy_core_pipeline` → wgpu + naga). `lunco-render-bevy` binds these.
// See docs/architecture/render-decoupling.md.
use lunco_core::{AppSceneExt, SceneResource};
use lunco_materials::ShaderLook;
use lunco_mobility::wheel_axle::WheelPartRig;
use lunco_mobility::wheel_kinematics::{body_point_velocity, wheel_roll_rate};
use lunco_mobility::{DifferentialCoupling, JointedWheelTire, Suspension, WheelRaycast};
use lunco_physics::joint::JointTorqueActuator;
use lunco_physics::raycast::RaycastObservation;
use lunco_port_core::ports::PortDirection;
use lunco_port_core::{Port, PortSurface, PortSurfacePort};
use lunco_render::{PbrLook, SceneCamera};
use lunco_spatial::coords::{GridPos, GridRot, VehicleFrame};
use lunco_usd_sim_authoring::{
    GearDriveValues, SuspensionParams, WheelParams, is_gear_drive, read_gear_drive_values,
    read_gear_ratio,
};
use lunco_usd_sim_core::{
    GroundColliderPending, PendingDifferential, PendingEntityWork, PhysicalWheel, UsdSimProcessed,
    UsdSimSet,
};
use openusd::sdf::Path as SdfPath;
use openusd_schemas::physics::tokens as ptok;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};

mod billboard_runtime;
mod mount_runtime;
pub mod wheel_parts;
mod wheel_runtime;

/// Plugin for mapping simulation-specific USD schemas (like NVIDIA PhysX Vehicles)
/// to LunCo's optimized simulation models.
///
/// # Processing Order
///
/// 1. `process_usd_sim_prims` — maps schemas to components after visual projection
/// 2. Generic USD connection derivation — connects authored controller outputs to
///    wheel and joint ports through the common co-simulation fabric
///
/// Lifecycle observers coalesce candidate entity IDs. Processing stays in
/// `process_usd_sim_prims` after visual projection, where canonical stage data
/// and render-free appearance intent are available.
///
/// # Wheel kind dispatch (no custom schemas)
///
/// Each wheel prim with `PhysxVehicleWheelAPI` becomes either a raycast wheel
/// (suspension simulation) or a joint-based wheel (full rigid body + revolute
/// joint), discriminated entirely by **standard OpenUSD authoring**:
///
/// - If any `PhysicsRevoluteJoint` in the stage targets the wheel via its
///   `physics:body1` rel → joint-based path. Motor torque and speed come from
///   the authored Modelica network's solved shaft boundary; the joint
///   constraint itself is built by `lunco-usd-avian`.
/// - Otherwise → raycast path.
///
/// No custom `lunco:` tokens drive this dispatch.
pub struct UsdSimPlugin;

/// Immutable USD topology facts used by the simulation projector for one
/// composed stage revision.  This is deliberately separate from ECS entities:
/// a wheel and its sibling joint can arrive on different frames, while their
/// relationships are already complete in the canonical stage.
#[derive(Default)]
struct StageJointTopology {
    canonical_generation: Option<u64>,
    dirty: bool,
    /// Prim paths whose composed schemas or relationships feed this cache.
    source_paths: HashSet<String>,
    /// Prim paths with authored inputs consumed by this projection owner.
    simulation_candidates: HashSet<String>,
    simulation_candidates_ready: bool,
    /// Prepared vehicle actuator outputs, keyed by the authored mobility root.
    /// Attribute and Modelica collection inspection is done with the immutable
    /// stage plan before per-prim UI projection.
    vehicle_output_ports: HashMap<String, Vec<String>>,
    joint_targets: HashMap<String, String>,
    /// Physical wheel revolute joints and their authored carrier body. The
    /// wheel projector uses this composed relationship instead of assuming a
    /// wheel's immediate parent is the vehicle body.
    physical_wheel_bodies: HashMap<String, String>,
    /// Supported authored joints and their body endpoints. This is a
    /// composition fact, not an ECS observation: the body entities can be
    /// promoted before the joint observer's deferred command has landed.
    authored_joints: HashMap<String, (String, String)>,
    /// The root body of every joint tree that carries a declared vehicle
    /// wheel: the body that no joint of the tree mounts on another body.
    articulation_roots: HashSet<String>,
    /// Every body mounted, directly or through other bodies, on an
    /// articulation root.
    articulation_links: HashSet<String>,
    wheel_attachment_targets: HashMap<String, String>,
    /// Standard attachment tire bindings, keyed by the referenced wheel path.
    /// The tire may be a separate prim named by the attachment relationship or
    /// the attachment itself when the standard direct-API form is authored.
    wheel_attachment_tires: HashMap<String, String>,
    /// Wheels whose attachment topology is malformed or ambiguous. Keeping the
    /// rejection in the composed-stage scan prevents a first-target or
    /// last-attachment heuristic from silently selecting different tire and
    /// suspension data.
    invalid_wheel_attachments: HashSet<String>,
    /// Standard attachment index, keyed by the referenced wheel path. The
    /// index is authored on the attachment prim, never inferred from wheel
    /// order or copied into a wheel-local field.
    wheel_attachment_indices: HashMap<String, i32>,
}

/// Per-canonical-stage cache of immutable wheel/joint topology.
///
/// The canonical stage generation catches live authored changes; stage-asset
/// events retire an entry when the prepared stage is replaced. Scene-entity
/// projection revisions do not change authored topology and must not trigger a
/// new stage-wide scan as each prim materializes.
#[derive(Resource, Default)]
struct JointTopologyIndex {
    by_stage: HashMap<bevy::asset::AssetId<UsdStageAsset>, StageJointTopology>,
    refresh_pending: HashSet<bevy::asset::AssetId<UsdStageAsset>>,
}

impl SceneResource for JointTopologyIndex {}

#[derive(Resource, Default)]
struct PreparedJointTopologyTasks {
    pending: HashMap<bevy::asset::AssetId<UsdStageAsset>, PreparedJointTopologyTask>,
    failed: HashMap<bevy::asset::AssetId<UsdStageAsset>, FailedJointTopologyPreparation>,
    next_operation: u64,
    capacity_wait_revision: Option<u64>,
}

impl SceneResource for PreparedJointTopologyTasks {
    fn clear_scene(&mut self) {
        // Worker keys remain unique while retired in-flight jobs wind down.
        let next_operation = self.next_operation;
        *self = Self {
            next_operation,
            ..Self::default()
        };
    }
}

#[derive(SystemParam)]
struct JointTopologyPreparationParams<'w> {
    index: ResMut<'w, JointTopologyIndex>,
    tasks: ResMut<'w, PreparedJointTopologyTasks>,
    admission: ResMut<'w, lunco_core_runtime::AsyncWorkAdmission>,
}

#[derive(SystemParam)]
struct UsdStageIdentityParams<'w> {
    stages: Res<'w, Assets<UsdStageAsset>>,
    asset_server: Option<Res<'w, AssetServer>>,
}

#[derive(SystemParam)]
struct DynamicBodyAdmissionParams<'w> {
    ground_pending: Res<'w, GroundColliderPending>,
    physics_holds: Option<Res<'w, lunco_physics::PhysicsHolds>>,
}

struct FailedJointTopologyPreparation {
    generation: u64,
    error: String,
}

struct PreparedJointTopologyTask {
    source: PreparedJointTopologySource,
    work_key: Option<lunco_core_runtime::AsyncWorkKey>,
    completion: Arc<Mutex<Option<Result<StageJointTopology, String>>>>,
}

#[derive(Clone)]
enum PreparedJointTopologySource {
    AssetPlan {
        plan: Arc<UsdStageProjectionPlan>,
        generation: u64,
    },
    CanonicalSnapshot {
        asset_plan: Arc<UsdStageProjectionPlan>,
        generation: u64,
    },
}

impl PreparedJointTopologySource {
    fn generation(&self) -> u64 {
        match self {
            Self::AssetPlan { generation, .. } | Self::CanonicalSnapshot { generation, .. } => {
                *generation
            }
        }
    }

    fn asset_plan(&self) -> &Arc<UsdStageProjectionPlan> {
        match self {
            Self::AssetPlan { plan, .. } => plan,
            Self::CanonicalSnapshot { asset_plan, .. } => asset_plan,
        }
    }

    fn is_current(
        &self,
        stage: bevy::asset::AssetId<UsdStageAsset>,
        stage_asset: &UsdStageAsset,
        canonical: &CanonicalStages,
    ) -> bool {
        if self.generation() != canonical.generation_for(stage)
            || !Arc::ptr_eq(self.asset_plan(), &stage_asset.projection_plan)
        {
            return false;
        }
        match self {
            Self::AssetPlan { plan, generation } => {
                *generation == 0 || canonical.projection_plan_is_current(stage, plan)
            }
            Self::CanonicalSnapshot { .. } => true,
        }
    }
}

impl PreparedJointTopologyTasks {
    fn failed_for_generation(
        &self,
        stage: bevy::asset::AssetId<UsdStageAsset>,
        generation: u64,
    ) -> bool {
        self.failed
            .get(&stage)
            .is_some_and(|failure| failure.generation == generation)
    }

    fn allocate_work_key(&mut self, generation: u64) -> Option<lunco_core_runtime::AsyncWorkKey> {
        let operation = self.next_operation;
        self.next_operation = operation.checked_add(1)?;
        Some(lunco_core_runtime::AsyncWorkKey::new(
            lunco_core_runtime::AsyncWorkKind::UsdPreparation,
            0,
            u128::from_be_bytes(*b"usd-sim-topology"),
            generation,
            operation,
        ))
    }
}

// Keep this owner's requests bounded before they enter shared CPU admission.
const MAX_PREPARED_JOINT_TOPOLOGY_TASKS: usize = 4;

/// Lifecycle-queued USD prims awaiting simulation projection.
#[derive(Resource)]
struct PendingUsdSimPrimWork(PendingEntityWork, Vec<lunco_core::RuntimeDiagnostic>);

/// Bounded live-world work for the vehicle projection owner.
#[derive(Resource, Debug, Clone, Copy)]
pub struct UsdSimulationProjectionSettings {
    /// Maximum simulation-bearing prims projected in one Update.
    pub max_simulation_prims_per_update: usize,
    /// Maximum ownerless prims marked processed in one Update.
    pub max_ownerless_prims_per_update: usize,
}

impl Default for UsdSimulationProjectionSettings {
    fn default() -> Self {
        Self {
            max_simulation_prims_per_update: 32,
            max_ownerless_prims_per_update: 128,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StableUsdSimWork<T> {
    stage_source: String,
    prim_path: String,
    item: T,
}

fn compare_stable_usd_sim_work<T>(
    left: &StableUsdSimWork<T>,
    right: &StableUsdSimWork<T>,
) -> std::cmp::Ordering {
    left.stage_source
        .cmp(&right.stage_source)
        .then_with(|| left.prim_path.cmp(&right.prim_path))
}

fn duplicate_nonpreview_usd_sim_work_keys<T>(
    candidates: &[StableUsdSimWork<T>],
    mut entity_of: impl FnMut(&T) -> Entity,
    mut is_preview: impl FnMut(Entity) -> bool,
    preview_cache: &mut HashMap<Entity, bool>,
) -> HashSet<(String, String)> {
    let mut entities_by_key = HashMap::<(String, String), Vec<Entity>>::new();
    for candidate in candidates {
        entities_by_key
            .entry((candidate.stage_source.clone(), candidate.prim_path.clone()))
            .or_default()
            .push(entity_of(&candidate.item));
    }
    let mut duplicates = HashSet::new();
    for (key, entities) in entities_by_key {
        if entities.len() < 2 {
            continue;
        }
        let mut nonpreview_count = 0;
        for entity in entities {
            let preview = is_preview(entity);
            preview_cache.insert(entity, preview);
            if !preview {
                nonpreview_count += 1;
            }
        }
        if nonpreview_count > 1 {
            duplicates.insert(key);
        }
    }
    duplicates
}

fn stable_stage_source(
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    asset: &UsdStageAsset,
    asset_server: Option<&AssetServer>,
) -> Result<String, String> {
    let source = match asset.recipe.as_deref() {
        Some(recipe) if !recipe.root_id.is_empty() => recipe.root_id.clone(),
        Some(_) => return Err("USD stage recipe has an empty root identifier".to_owned()),
        None => asset_server
            .and_then(|server| server.get_path(stage_id))
            .map(|path| path.to_string())
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                "USD stage has neither a recipe root identifier nor an AssetServer source path"
                    .to_owned()
            })?,
    };
    Ok(source)
}

fn append_order_segment(key: &mut String, segment: &str) {
    key.push_str(&segment.len().to_string());
    key.push(':');
    key.push_str(segment);
}

fn stable_usd_physics_order_key(
    stage_source: &str,
    prim_path: &str,
) -> Result<lunco_physics::PhysicsOrderKey, String> {
    if stage_source.is_empty() {
        return Err("USD stage has no stable source identity".to_owned());
    }
    if prim_path.is_empty() {
        return Err("USD prim has no authored path identity".to_owned());
    }
    let mut key = String::new();
    append_order_segment(&mut key, stage_source);
    append_order_segment(&mut key, prim_path);
    Ok(lunco_physics::PhysicsOrderKey(key))
}

/// Find the lowest-ranked simulation rows without charging ownerless rows to the
/// bounded simulation-work prefix.
fn select_bounded_sim_prim_work<T>(
    mut candidates: Vec<T>,
    maximum: usize,
    ownerless_maximum: usize,
    mut entity_of: impl FnMut(&T) -> Entity,
    mut compare: impl FnMut(&T, &T) -> std::cmp::Ordering,
    mut has_no_simulation_owner: impl FnMut(Entity) -> bool,
) -> (Vec<T>, Vec<Entity>, Vec<Entity>) {
    if maximum == 0 || ownerless_maximum == 0 {
        return (
            Vec::new(),
            candidates.iter().map(&mut entity_of).collect(),
            Vec::new(),
        );
    }

    let candidate_count = candidates.len();
    let mut prefix_count = maximum.min(candidate_count);
    // Prefix expansion reuses membership so each candidate's hierarchy is
    // checked at most once.
    let mut checked = HashSet::new();
    let mut ownerless_set = HashSet::new();
    let mut ownerless = Vec::new();
    loop {
        if prefix_count < candidate_count {
            candidates.select_nth_unstable_by(prefix_count, &mut compare);
        }
        let mut eligible_count = 0;
        for candidate in candidates.iter().take(prefix_count) {
            let entity = entity_of(candidate);
            if checked.insert(entity) && has_no_simulation_owner(entity) {
                ownerless_set.insert(entity);
            }
            if !ownerless_set.contains(&entity) {
                eligible_count += 1;
            }
        }
        if eligible_count >= maximum
            || ownerless_set.len() >= ownerless_maximum
            || prefix_count == candidate_count
        {
            break;
        }
        // Earlier authored paths had no simulation owner; widen the window to find the
        // same bounded count of simulation-owned work.
        prefix_count = prefix_count
            .saturating_mul(2)
            .max(prefix_count + 1)
            .min(candidate_count);
    }

    let mut selected = Vec::with_capacity(maximum);
    let mut deferred = Vec::new();
    let mut prefix = candidates.drain(..prefix_count).collect::<Vec<_>>();
    prefix.sort_by(&mut compare);
    for candidate in prefix {
        let entity = entity_of(&candidate);
        if ownerless_set.contains(&entity) {
            if ownerless.len() < ownerless_maximum {
                ownerless.push(entity);
            } else {
                deferred.push(entity);
            }
            continue;
        }
        if selected.len() < maximum {
            selected.push(candidate);
        } else {
            deferred.push(entity);
        }
    }
    deferred.extend(candidates.iter().map(&mut entity_of));
    (selected, deferred, ownerless)
}

impl Default for PendingUsdSimPrimWork {
    fn default() -> Self {
        Self(PendingEntityWork::with_initial_discovery(), Vec::new())
    }
}

impl SceneResource for PendingUsdSimPrimWork {}

impl JointTopologyIndex {
    fn observe_scene_change(
        &mut self,
        change: &UsdSceneChangeBatch,
        reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    ) -> bool {
        let Some(topology) = self.by_stage.get_mut(&change.stage_id) else {
            return false;
        };
        let invalidates = topology_change_affects(change, &topology.source_paths);
        for path in change
            .resynced_prim_paths
            .iter()
            .chain(change.info_prim_paths.iter())
        {
            update_simulation_candidate(reader, path, &mut topology.simulation_candidates);
        }
        if invalidates {
            topology.dirty = true;
            self.refresh_pending.insert(change.stage_id);
        } else if !topology.dirty {
            topology.canonical_generation = Some(change.stage_generation);
        }
        true
    }

    fn is_current(&self, stage: bevy::asset::AssetId<UsdStageAsset>, generation: u64) -> bool {
        self.by_stage.get(&stage).is_some_and(|topology| {
            !topology.dirty
                && topology.simulation_candidates_ready
                && topology.canonical_generation == Some(generation)
        })
    }

    fn has_no_simulation_work(
        &self,
        stage: bevy::asset::AssetId<UsdStageAsset>,
        generation: u64,
        path: &str,
    ) -> bool {
        self.is_current(stage, generation)
            && self
                .by_stage
                .get(&stage)
                .is_some_and(|topology| !topology.simulation_candidates.contains(path))
    }

    fn has_committed(&self, stage: bevy::asset::AssetId<UsdStageAsset>) -> bool {
        self.by_stage.get(&stage).is_some_and(|topology| {
            topology.simulation_candidates_ready && topology.canonical_generation.is_some()
        })
    }

    fn commit_prepared(
        &mut self,
        stage: bevy::asset::AssetId<UsdStageAsset>,
        generation: u64,
        mut topology: StageJointTopology,
    ) {
        topology.canonical_generation = Some(generation);
        topology.dirty = false;
        self.by_stage.insert(stage, topology);
        self.refresh_pending.remove(&stage);
    }

    fn invalidate_stage(&mut self, stage: bevy::asset::AssetId<UsdStageAsset>) {
        self.by_stage.remove(&stage);
        self.refresh_pending.remove(&stage);
    }

    fn mark_stale(&mut self, stage: bevy::asset::AssetId<UsdStageAsset>) {
        self.by_stage.entry(stage).or_default().dirty = true;
        self.refresh_pending.insert(stage);
    }

    fn request_refresh(&mut self, stage: bevy::asset::AssetId<UsdStageAsset>) {
        self.refresh_pending.insert(stage);
    }

    fn stop_refresh(&mut self, stage: bevy::asset::AssetId<UsdStageAsset>) {
        self.refresh_pending.remove(&stage);
    }

    fn get(&self, stage: bevy::asset::AssetId<UsdStageAsset>) -> Option<&StageJointTopology> {
        self.by_stage.get(&stage)
    }
}

fn track_joint_topology_changes(
    mut changes: MessageReader<UsdSceneChangeBatch>,
    mut topology: ResMut<JointTopologyIndex>,
    mut tasks: ResMut<PreparedJointTopologyTasks>,
    mut admission: ResMut<lunco_core_runtime::AsyncWorkAdmission>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
) {
    for change in changes.read() {
        if topology.get(change.stage_id).is_none() {
            continue;
        }
        let Some(stage_asset) = stages.get(change.stage_id) else {
            continue;
        };
        let (reader, _) = canonical.reader_for(change.stage_id, stage_asset);
        topology.observe_scene_change(change, &reader);
        if tasks
            .pending
            .get(&change.stage_id)
            .is_some_and(|pending| pending.source.generation() != change.stage_generation)
        {
            retire_joint_topology_task(change.stage_id, &mut tasks, &mut admission);
        }
    }
}

fn invalidate_joint_topology_on_stage_asset_event(
    mut events: MessageReader<AssetEvent<UsdStageAsset>>,
    mut topology: ResMut<JointTopologyIndex>,
    mut tasks: ResMut<PreparedJointTopologyTasks>,
    mut admission: ResMut<lunco_core_runtime::AsyncWorkAdmission>,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    let mut failures_changed = false;
    for event in events.read() {
        let (stage, invalidate) = match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => (*id, false),
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => (*id, true),
        };
        if invalidate {
            topology.invalidate_stage(stage);
        } else {
            // Keep the last committed facts available to already-admitted
            // simulation while the replacement generation is prepared.
            topology.mark_stale(stage);
        }
        retire_joint_topology_task(stage, &mut tasks, &mut admission);
        failures_changed |= tasks.failed.remove(&stage).is_some();
    }
    if failures_changed && let Some(diagnostics) = diagnostics.as_deref_mut() {
        publish_topology_preparation_diagnostics(&tasks, diagnostics);
    }
}

fn retire_joint_topology_work(
    tasks: Res<PreparedJointTopologyTasks>,
    mut admission: ResMut<lunco_core_runtime::AsyncWorkAdmission>,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut progress: Option<ResMut<lunco_core_runtime::SimulationProgress>>,
) {
    for task in tasks.pending.values() {
        if let Some(key) = task.work_key {
            admission.cancel_queued(key);
        }
    }
    if let Some(diagnostics) = diagnostics.as_deref_mut() {
        diagnostics.replace_producer("usd-sim-topology", std::iter::empty());
    }
    if let Some(progress) = progress.as_deref_mut() {
        release_usd_simulation_topology_progress(progress, None);
    }
}

fn retire_joint_topology_task(
    stage: bevy::asset::AssetId<UsdStageAsset>,
    tasks: &mut PreparedJointTopologyTasks,
    admission: &mut lunco_core_runtime::AsyncWorkAdmission,
) {
    let mut capacity_changed = false;
    if let Some(task) = tasks.pending.remove(&stage)
        && let Some(key) = task.work_key
    {
        capacity_changed = admission.cancel_queued(key);
    }
    if capacity_changed {
        tasks.capacity_wait_revision = None;
    }
}

fn release_usd_simulation_topology_progress(
    progress: &mut lunco_core_runtime::SimulationProgress,
    keep: Option<lunco_core_runtime::SimulationProgressKey>,
) {
    let stale: Vec<_> = progress
        .blockers()
        .filter(|blocker| {
            blocker.key.owner == lunco_core_runtime::SimulationProgressOwner::UsdSimulationTopology
                && Some(blocker.key) != keep
        })
        .map(|blocker| blocker.key)
        .collect();
    for key in stale {
        progress.release(key);
    }
}

fn sync_joint_topology_progress(
    mount: Option<Res<lunco_core::SceneMountState>>,
    primary_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    mut topology: ResMut<JointTopologyIndex>,
    tasks: Res<PreparedJointTopologyTasks>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut previous: Local<Option<(lunco_core_runtime::SimulationProgressKey, &'static str)>>,
) {
    let desired = mount
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
        .and_then(|root| {
            let primary = primary_roots.get(root).ok()?;
            let stage = primary.stage_handle.id();
            let generation = canonical.generation_for(stage);
            let stage_is_loaded = stages.get(&primary.stage_handle).is_some();
            if stage_is_loaded {
                if topology.is_current(stage, generation) {
                    if topology.refresh_pending.contains(&stage) {
                        topology.stop_refresh(stage);
                    }
                    return None;
                }
                if topology.has_committed(stage) {
                    if !topology.refresh_pending.contains(&stage)
                        && !tasks.failed_for_generation(stage, generation)
                    {
                        topology.request_refresh(stage);
                    }
                    return None;
                }
                if tasks.failed_for_generation(stage, generation) {
                    if topology.refresh_pending.contains(&stage) {
                        topology.stop_refresh(stage);
                    }
                } else if !topology.refresh_pending.contains(&stage) {
                    topology.request_refresh(stage);
                }
            } else if !topology.has_committed(stage) {
                if topology.refresh_pending.contains(&stage) {
                    topology.stop_refresh(stage);
                }
            } else {
                return None;
            }
            Some((
                lunco_core_runtime::SimulationProgressKey::usd_simulation_topology(root),
                if !stage_is_loaded {
                    "Waiting for the mounted USD stage needed by simulation topology"
                } else if tasks.failed_for_generation(stage, generation) {
                    "USD simulation topology preparation failed; scene simulation is held"
                } else {
                    "Preparing current USD simulation topology"
                },
            ))
        });
    if *previous != desired || desired.is_some_and(|(key, _)| !progress.contains(key)) {
        if let Some((previous_key, _)) = *previous
            && desired.is_none_or(|(key, _)| key != previous_key)
        {
            progress.release(previous_key);
        }
        if let Some((key, reason)) = desired {
            if progress.contains(key) {
                progress.update_reason(key, reason);
            } else {
                progress.acquire(key, reason);
            }
        }
        *previous = desired;
    }
}

fn submit_joint_topology_preparation(
    stage: bevy::asset::AssetId<UsdStageAsset>,
    source: PreparedJointTopologySource,
    generation: u64,
    priority: lunco_core_runtime::AsyncWorkPriority,
    order: u64,
    work: impl FnOnce() -> Result<StageJointTopology, String> + Send + 'static,
    tasks: &mut PreparedJointTopologyTasks,
    admission: &mut lunco_core_runtime::AsyncWorkAdmission,
) {
    if tasks.pending.contains_key(&stage)
        || tasks.failed_for_generation(stage, generation)
        || tasks.pending.len() >= MAX_PREPARED_JOINT_TOPOLOGY_TASKS
        || tasks.capacity_wait_revision.is_some()
    {
        return;
    }
    let completion = Arc::new(Mutex::new(None));
    let worker_completion = Arc::clone(&completion);
    let job = move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err("USD simulation topology worker panicked".to_owned()));
        *worker_completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(result);
    };
    let capacity_revision = admission.capacity_revision();
    let work_key = tasks.allocate_work_key(generation);
    let mut admitted_key = None;
    if let Some(work_key) = work_key {
        match admission.submit_ordered(priority, work_key, order, job) {
            Ok(()) => admitted_key = Some(work_key),
            Err(lunco_core_runtime::AsyncWorkRejection::QueueFull) => {
                tasks.capacity_wait_revision = Some(capacity_revision);
                return;
            }
            Err(rejection) => {
                let detail = match rejection {
                    lunco_core_runtime::AsyncWorkRejection::DuplicateKey => {
                        "shared USD topology admission rejected a duplicate operation key"
                    }
                    lunco_core_runtime::AsyncWorkRejection::NativeDispatcherUnavailable => {
                        "USD simulation topology preparation requires a native worker transport"
                    }
                    lunco_core_runtime::AsyncWorkRejection::QueueFull => unreachable!(),
                };
                *completion.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(Err(detail.to_owned()));
            }
        }
    } else {
        *completion.lock().unwrap_or_else(PoisonError::into_inner) = Some(Err(
            "USD simulation topology operation id exhausted".to_owned(),
        ));
    }
    tasks.pending.insert(
        stage,
        PreparedJointTopologyTask {
            source,
            work_key: admitted_key,
            completion,
        },
    );
}

fn try_take_topology_completion(
    completion: &Mutex<Option<Result<StageJointTopology, String>>>,
) -> Option<Result<StageJointTopology, String>> {
    match completion.try_lock() {
        Ok(mut completion) => completion.take(),
        Err(TryLockError::Poisoned(error)) => error.into_inner().take(),
        Err(TryLockError::WouldBlock) => None,
    }
}

fn build_joint_topology(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
) -> StageJointTopology {
    let mut topology = StageJointTopology::default();
    let candidates = collect_stage_candidate_paths(reader);
    collect_joint_scan_read(reader, &mut topology, &candidates);
    collect_simulation_candidate_paths(&candidates, &mut topology.simulation_candidates);
    topology.simulation_candidates_ready = true;
    topology
}

fn poll_prepared_joint_topology(
    tasks: &mut PreparedJointTopologyTasks,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
    topology_index: &mut JointTopologyIndex,
    primary_stages: &HashSet<bevy::asset::AssetId<UsdStageAsset>>,
    mut faults: Option<&mut lunco_core::RuntimeFaults>,
    mut holds: Option<&mut lunco_physics::PhysicsHolds>,
    mut diagnostics: Option<&mut lunco_core::RuntimeDiagnostics>,
) {
    let mut completed = Vec::new();
    for (stage, pending) in &tasks.pending {
        if let Some(result) = try_take_topology_completion(&pending.completion) {
            completed.push((*stage, pending.source.clone(), result));
        }
    }

    let mut failures_changed = false;
    for (stage, source, result) in completed {
        tasks.pending.remove(&stage);
        let Some(stage_asset) = stages.get(stage) else {
            continue;
        };
        if !source.is_current(stage, stage_asset, canonical) {
            continue;
        }

        let generation = source.generation();
        if topology_index.is_current(stage, generation) {
            continue;
        }
        match result {
            Ok(prepared) => topology_index.commit_prepared(stage, generation, prepared),
            Err(error) => {
                if tasks
                    .failed
                    .insert(
                        stage,
                        FailedJointTopologyPreparation {
                            generation,
                            error: error.clone(),
                        },
                    )
                    .is_none_or(|previous| previous.generation != generation)
                {
                    failures_changed = true;
                    if primary_stages.contains(&stage) {
                        if let Some(faults) = faults.as_deref_mut() {
                            faults.raise(
                                "usd-sim-topology-preparation",
                                None,
                                format!("{stage:?}"),
                                error,
                            );
                        }
                        if let Some(holds) = holds.as_deref_mut() {
                            holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                        }
                    }
                }
                topology_index.stop_refresh(stage);
            }
        }
    }
    if failures_changed && let Some(diagnostics) = diagnostics.as_deref_mut() {
        publish_topology_preparation_diagnostics(tasks, diagnostics);
    }
}

fn publish_topology_preparation_diagnostics(
    tasks: &PreparedJointTopologyTasks,
    diagnostics: &mut lunco_core::RuntimeDiagnostics,
) {
    diagnostics.replace_producer(
        "usd-sim-topology",
        tasks
            .failed
            .iter()
            .map(|(stage, failure)| lunco_core::RuntimeDiagnostic {
                code: "usd-sim-topology-preparation".to_owned(),
                severity: lunco_core::DiagnosticSeverity::Error,
                producer: "usd-sim-topology".to_owned(),
                subject: format!("{stage:?}"),
                message: failure.error.clone(),
            }),
    );
}

/// Retire authored cameras at the shared scene-teardown boundary. The scene
/// entity despawn and the render-world extraction are not the same instant; a
/// camera left active until the subtree is flushed can render alongside the
/// replacement avatar during RestartScene.
fn retire_scene_cameras(
    mut cameras: Query<(&mut bevy::camera::Camera, Entity), (With<SceneCamera>, With<UsdPrimPath>)>,
    mut commands: Commands,
) {
    for (mut camera, entity) in &mut cameras {
        camera.is_active = false;
        commands.entity(entity).try_remove::<SceneCamera>();
    }
}

/// Reset scene-faulted simulation state before the outgoing entities are
/// reclaimed. A terminal fault deliberately stops physics for the bad scene,
/// but it must not become a process-wide lock that prevents the next scene or
/// scenario from loading. The fault and its safety hold have the same scene
/// ownership, so they are cleared together at the one teardown boundary.
fn reset_scene_runtime_safety(
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
) {
    if let Some(faults) = faults.as_deref_mut() {
        if faults.active() {
            info!("[scene] clearing terminal runtime fault for replacement scene");
            faults.clear();
        }
    }
    if let Some(holds) = holds.as_deref_mut() {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, false);
    }
}

#[cfg(test)]
mod runtime_safety_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[derive(Resource, Debug, PartialEq, Eq)]
    struct LoadedScene(&'static str);

    #[test]
    fn scene_teardown_clears_only_scene_terminal_safety_state() {
        let mut world = World::new();
        let mut faults = lunco_core::RuntimeFaults::default();
        faults.raise("physics-body-escaped", None, "rover", "out of bounds");
        world.insert_resource(faults);

        let mut holds = lunco_physics::PhysicsHolds::default();
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
        holds.set(lunco_physics::PhysicsHolds::TERRAIN_READY, true);
        world.insert_resource(holds);

        world.run_system_once(reset_scene_runtime_safety).unwrap();

        assert!(!world.resource::<lunco_core::RuntimeFaults>().active());
        let holds = world.resource::<lunco_physics::PhysicsHolds>();
        assert!(!holds.holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE));
        assert!(holds.holds(lunco_physics::PhysicsHolds::TERRAIN_READY));
    }

    #[test]
    fn fault_then_scene_reload_can_admit_a_replacement_runtime() {
        let mut app = App::new();
        app.init_resource::<lunco_core::RuntimeFaults>();
        app.init_resource::<lunco_physics::PhysicsHolds>();
        app.insert_resource(LoadedScene("escape-containment"));
        app.add_systems(lunco_core::SceneTeardown, reset_scene_runtime_safety);

        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .raise("physics-body-escaped", None, "escapee", "out of bounds");
        app.world_mut()
            .resource_mut::<lunco_physics::PhysicsHolds>()
            .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);

        // This is the same lifecycle edge used by LoadScene/ClearScene. The
        // replacement is deliberately admitted only after the edge, proving a
        // terminal fault is scoped to the outgoing scene rather than latched in
        // the process.
        lunco_core::run_scene_teardown(app.world_mut());
        assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
        assert!(
            !app.world()
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
        );

        app.insert_resource(LoadedScene("replacement"));
        assert_eq!(
            app.world().resource::<LoadedScene>(),
            &LoadedScene("replacement")
        );
        // A later scene can still raise its own fault and be torn down again;
        // the first scene's record is not reused as a process-wide lock.
        app.world_mut()
            .resource_mut::<lunco_core::RuntimeFaults>()
            .raise("physics-body-escaped", None, "replacement", "out of bounds");
        assert!(app.world().resource::<lunco_core::RuntimeFaults>().active());
        lunco_core::run_scene_teardown(app.world_mut());
        assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
    }
}

impl Plugin for UsdSimPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<PhysicalWheel>();
        app.init_resource::<UsdSimulationProjectionSettings>();
        if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
            app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
        }
        app.init_resource::<UsdLiveEditRegistry>();
        app.world_mut()
            .resource_mut::<UsdLiveEditRegistry>()
            .register(UsdLiveEditOwner::new(
                "usd-sim.wheels",
                wheel_runtime::claims_edit,
                Some(invalidate_usd_sim_projection),
                wheel_runtime::resync_wheels_for_stage,
            ));
        app.world_mut()
            .resource_mut::<UsdLiveEditRegistry>()
            .register(UsdLiveEditOwner::new(
                "usd-sim.billboards",
                billboard_runtime::claims_edit,
                None,
                billboard_runtime::refresh_prims,
            ));
        if !app.is_plugin_added::<lunco_embodiment_core::roles::EmbodimentCorePlugin>() {
            app.add_plugins(lunco_embodiment_core::roles::EmbodimentCorePlugin);
        }
        app.init_resource::<lunco_core::RuntimeFaults>();
        app.init_resource::<lunco_core::RuntimeDiagnostics>();
        app.configure_sets(
            Update,
            (
                UsdSimSet::ProjectionPrepare.before(UsdSimSet::Projection),
                UsdSimSet::Projection.before(lunco_spatial::SceneSpatialHandoffSet),
                UsdSimSet::Projection.before(lunco_usd_avian_joints::JointPreparation),
                lunco_usd_avian_joints::JointAdmission.after(UsdSimSet::Projection),
                UsdSimSet::ActivateDynamicBodies,
            ),
        )
        .configure_sets(PreUpdate, UsdSimSet::ActivateDynamicBodies);
        app.add_systems(lunco_core::SceneTeardown, reset_scene_runtime_safety);
        app.add_systems(lunco_core::SceneTeardown, retire_scene_cameras);
        app.add_systems(
            PreUpdate,
            mount_runtime::refresh_mounted_physics
                .after(lunco_core::RuntimeCycleSet::Lifecycle)
                .before(lunco_physics::body_mass::PhysicsGeometryAdmission)
                .before(lunco_physics::apply_physics_holds),
        );
        app.init_scene_resource::<PendingUsdSimPrimWork>();
        app.add_systems(lunco_core::SceneTeardown, retire_joint_topology_work);
        // Client-only: place a followed vehicle's wheels on their carriers, then
        // derive the displayed roll. Chained so the roll layers on the placed
        // body. Same `relative_speed > 0` gate as raycast wheels.
        app.add_systems(
            FixedUpdate,
            (reconstruct_proxy_wheels, animate_proxy_physical_wheels)
                .chain()
                .run_if(|t: Res<Time<Virtual>>| !t.is_paused() && t.relative_speed_f64() > 0.0),
        )
        .add_observer(queue_added_usd_sim_prim)
        .add_observer(queue_projected_usd_sim_prim)
        .add_observer(forget_removed_usd_sim_prim)
        .add_observer(forget_unprojected_usd_sim_prim)
        .add_observer(queue_invalidated_usd_sim_prim)
        .add_systems(PreUpdate, resolve_differential_coupling)
        .init_scene_resource::<GroundColliderPending>()
        .init_scene_resource::<JointTopologyIndex>()
        .init_scene_resource::<PreparedJointTopologyTasks>()
        .init_resource::<lunco_core_runtime::SimulationProgress>()
        .add_systems(
            PreUpdate,
            (
                invalidate_joint_topology_on_stage_asset_event,
                track_joint_topology_changes,
            )
                .chain()
                .after(lunco_core::RuntimeCycleSet::Lifecycle),
        )
        .add_systems(
            PreUpdate,
            sync_joint_topology_progress
                .after(track_joint_topology_changes)
                .before(lunco_core_runtime::SimulationProgressAdmissionSet),
        )
        .add_systems(
            Update,
            (process_usd_sim_prims
                .run_if(any_pending_usd_sim)
                .after(lunco_usd_bevy_scene::UsdVisualProjectionSet),)
                .in_set(UsdSimSet::Projection),
        )
        .add_systems(
            Update,
            wheel_parts::mark_wheel_parts
                .after(UsdSimSet::Projection)
                .run_if(any_with_component::<WheelPartRig>),
        );
        // Dynamic admission must happen before the fixed loop. The body remains
        // kinematic until the initialization policy has accepted its composed
        // authored state; no terrain system can move it across this boundary.
        app.add_systems(
            PreUpdate,
            activate_dynamic_bodies
                .in_set(UsdSimSet::ActivateDynamicBodies)
                .after(lunco_physics::body_mass::PhysicsGeometryAdmission)
                .before(lunco_physics::apply_physics_holds)
                .run_if(any_match_filter::<DynamicBodyAdmissionFilter>),
        );
        // Bodies and constraints can become admissible on different updates
        // after asynchronous scene projection. Do not let early bodies enter
        // the solver while another part of that authored admission set is
        // still pending. The native hold gates shared simulation admission;
        // preparation, presentation and telemetry delivery continue independently.
        app.add_systems(
            PreUpdate,
            sync_physics_body_admission_hold
                .after(activate_dynamic_bodies)
                .in_set(lunco_core_runtime::SimulationProgressAdmissionSet)
                .before(lunco_physics::apply_physics_holds),
        );
        if !app.is_plugin_added::<ScreenConstantMarkerPlugin>() {
            app.add_plugins(ScreenConstantMarkerPlugin);
        }
        // The authored light's `Transform` is installed during Update, while
        // its composed world rotation is produced by Bevy/big_space transform
        // propagation. Read that world fact only after propagation; sampling it
        // in Update sees the default identity GlobalTransform for a newly
        // admitted light and would publish a horizontal semantic sun on the
        // following frame.
        if !app.is_plugin_added::<AuthoredSunPlugin>() {
            app.add_plugins(AuthoredSunPlugin);
        }
    }
}

/// Scales every [`ScreenConstantMarker`](lunco_render::ScreenConstantMarker)
/// to its authored apparent size from the scene camera. A presentation World
/// installs it to draw the markers the simulation projected.
pub struct ScreenConstantMarkerPlugin;

impl Plugin for ScreenConstantMarkerPlugin {
    fn build(&self, app: &mut App) {
        // After the camera's pose and before propagation: the scale is a function
        // of the camera's position THIS frame, and the markers sit on other
        // bodies' grids, which `place_celestial_bound_entities` may have just
        // re-parented.
        app.add_systems(
            PostUpdate,
            marker::scale_screen_constant_markers
                .in_set(TransformSystems::Propagate)
                .after(lunco_render::SceneCameraPoseSet)
                .before(big_space::prelude::BigSpaceSystems::RecenterLargeTransforms),
        );
    }
}

/// Publishes the semantic sun of a scene without a celestial source from its
/// authored `DistantLight`: the light's illuminance, and its direction in the
/// active physics frame. A scene that authors both an epoch and a site anchor
/// takes the direction from the ephemeris
/// ([`SiteSun`](lunco_usd_sim_celestial::SiteSun)) and it follows celestial time;
/// any other scene takes the light's composed direction. A presentation World
/// installs it beside `lunco_environment::EnvironmentLightingPlugin`, which
/// projects that sun.
pub struct AuthoredSunPlugin;

impl Plugin for AuthoredSunPlugin {
    fn build(&self, app: &mut App) {
        install_authored_sun_projection(app);
    }
}

/// USD-authored screen-constant markers (`lunco:marker:*`) — geometry that
/// subtends a fixed angle so a physically sub-pixel thing still reads on screen.
pub mod marker;
/// Process USD prims for sim mapping AFTER their assets are loaded.
///
/// This is the core system that maps USD schemas to LunCoSim components. It runs in the
/// `Update` schedule **after** `sync_usd_visuals` to ensure meshes and transforms exist.
///
/// # What It Does
///
/// 1. **Detects `PhysxVehicleContextAPI`** → Creates a `MobilityRoot` and an
///    `OutputPorts` surface from the vehicle root's authored numeric `outputs:*`
///    attributes.
/// 2. **Detects vehicle metadata schemas** → leaves their motion law to the
///    authored Modelica/Rhai controller network.
/// 3. **Detects `PhysxVehicleWheelAPI`** → Sets up wheel based on whether an authored
///    `PhysicsRevoluteJoint` targets the wheel:
///    - **Joint-based** (joint authored): `RigidBody`, `Collider`, `JointTorqueActuator` (constraint built by `lunco-usd-avian`; torque/speed come from the authored Modelica network)
///    - **Raycast** (no joint): `WheelRaycast`, `RayCaster` (entity split into physics + visual child)
///
/// The observer-fed set makes settled-scene admission constant-time. The
/// bootstrap flag covers entities that predate plugin installation.
fn any_pending_usd_sim(
    pending: Res<PendingUsdSimPrimWork>,
    topology: Res<JointTopologyIndex>,
) -> bool {
    pending.0.has_work() || !topology.refresh_pending.is_empty()
}

fn process_usd_sim_prims(
    mut commands: Commands,
    // Appearance INTENT, not materials: the wheel split MOVES the `PbrLook` /
    // `ShaderLook` onto the visual child and `lunco-render-bevy` rebinds. Neither
    // component names `bevy_pbr`.
    query: Query<
        (
            Entity,
            &UsdPrimPath,
            Option<&Transform>,
            Option<&Mesh3d>,
            Option<&PbrLook>,
            Option<&ShaderLook>,
            Has<UsdSceneGeometryPending>,
            Has<lunco_usd_bevy_scene::UsdVisualShaderBound>,
            Option<&lunco_usd_bevy_scene::UsdVisualMeshTarget>,
        ),
        (
            With<lunco_usd_bevy_scene::UsdSceneProjected>,
            Without<UsdSimProcessed>,
        ),
    >,
    projection_work: (
        ResMut<PendingUsdSimPrimWork>,
        Res<UsdSimulationProjectionSettings>,
    ),
    all_prims: Query<(Entity, &UsdPrimPath, Option<&Transform>)>,
    grid_components: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    q_child_of: Query<&ChildOf>,
    scene_projection: (
        Query<(), With<UsdPreviewOnly>>,
        Query<&UsdPrimPath, With<lunco_usd_bevy_scene::UsdSceneAwaitingStage>>,
    ),
    primary_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    stage_identity: UsdStageIdentityParams,
    // Initial reads use the worker-produced plan; later authored generations
    // use the live canonical stage selected by the shared reader boundary.
    canonical: NonSend<CanonicalStages>,
    topology_work: JointTopologyPreparationParams,
    mut runtime_faults: ResMut<lunco_core::RuntimeFaults>,
    mut physics_holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut runtime_diagnostics: ResMut<lunco_core::RuntimeDiagnostics>,
) {
    let (mut pending, settings) = projection_work;
    let (q_preview_only, q_structure_pending) = scene_projection;
    let JointTopologyPreparationParams {
        index: mut topology_index,
        tasks: mut topology_tasks,
        admission: mut async_work,
    } = topology_work;
    let UsdStageIdentityParams {
        stages,
        asset_server,
    } = stage_identity;
    if settings.max_simulation_prims_per_update == 0 || settings.max_ownerless_prims_per_update == 0
    {
        runtime_faults.raise(
            "usd-sim-projection-budget",
            None,
            "usd-sim",
            "USD simulation projection requires nonzero simulation and ownerless work limits",
        );
        return;
    }
    let started = web_time::Instant::now();
    let mut processed = 0usize;
    let mut authored_diagnostics = Vec::new();
    let mut topology_failures_changed = false;
    let primary_stages: HashSet<_> = mount
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
        .and_then(|root| primary_roots.get(root).ok())
        .map(|prim| prim.stage_handle.id())
        .into_iter()
        .collect();
    let unprocessed = {
        let _span = bevy::log::info_span!("usd_sim_pending_collect_sort").entered();
        let mut entities = pending.0.take_queued().into_iter().collect::<Vec<_>>();
        if pending.0.take_initial_discovery() {
            // One bootstrap query covers prims that existed before this projector
            // was installed. Normal arrivals are supplied by lifecycle observers.
            entities.extend(query.iter().map(|(entity, ..)| entity));
        }
        entities.sort_unstable();
        entities.dedup();
        let mut candidates = Vec::new();
        let mut unidentified_prims = Vec::new();
        for entity in entities {
            let Ok(item) = query.get(entity) else {
                continue;
            };
            let stage_id = item.1.stage_handle.id();
            let Some(stage_asset) = stages.get(stage_id) else {
                pending.0.queue(entity);
                continue;
            };
            let stage_source = stable_stage_source(stage_id, stage_asset, asset_server.as_deref());
            match stage_source {
                Ok(stage_source) => candidates.push(StableUsdSimWork {
                    stage_source,
                    prim_path: item.1.path.clone(),
                    item,
                }),
                Err(error) => {
                    pending.0.queue(entity);
                    unidentified_prims.push((item.1.path.clone(), error));
                }
            }
        }
        unidentified_prims.sort();
        unidentified_prims.dedup();
        for (prim_path, error) in unidentified_prims {
            let message = format!(
                "USD simulation cannot order prim `{prim_path}` because its stage has no stable identity: {error}"
            );
            runtime_faults.raise(
                "usd-sim-stage-identity",
                None,
                prim_path.clone(),
                message.clone(),
            );
            push_usd_sim_diagnostic(
                &mut authored_diagnostics,
                &prim_path,
                "stage-identity",
                message,
            );
        }
        let mut preview_cache = HashMap::new();
        let duplicate_keys = duplicate_nonpreview_usd_sim_work_keys(
            &candidates,
            |candidate| candidate.0,
            |entity| is_preview_only(entity, &q_child_of, &q_preview_only),
            &mut preview_cache,
        );
        if !duplicate_keys.is_empty() {
            for candidate in &candidates {
                let key = (candidate.stage_source.clone(), candidate.prim_path.clone());
                if duplicate_keys.contains(&key)
                    && !preview_cache
                        .get(&candidate.item.0)
                        .copied()
                        .unwrap_or(false)
                {
                    pending.0.queue(candidate.item.0);
                }
            }
            let mut ordered_duplicate_keys = duplicate_keys.iter().cloned().collect::<Vec<_>>();
            ordered_duplicate_keys.sort();
            for (stage_source, prim_path) in &ordered_duplicate_keys {
                let message = format!(
                    "USD stage `{stage_source}` projects multiple entities for `{prim_path}`; simulation admission requires one stable stage/path identity"
                );
                let mut fault_identity = String::new();
                append_order_segment(&mut fault_identity, stage_source);
                append_order_segment(&mut fault_identity, prim_path);
                runtime_faults.raise(
                    "usd-sim-duplicate-order-identity",
                    None,
                    fault_identity,
                    message.clone(),
                );
                push_usd_sim_diagnostic(
                    &mut authored_diagnostics,
                    prim_path,
                    "duplicate-stage-path",
                    message,
                );
            }
            candidates.retain(|candidate| {
                let key = (candidate.stage_source.clone(), candidate.prim_path.clone());
                !duplicate_keys.contains(&key)
                    || preview_cache
                        .get(&candidate.item.0)
                        .copied()
                        .unwrap_or(false)
            });
        }
        let (unprocessed, deferred, ownerless) = select_bounded_sim_prim_work(
            candidates,
            settings.max_simulation_prims_per_update,
            settings.max_ownerless_prims_per_update,
            |candidate| candidate.item.0,
            compare_stable_usd_sim_work,
            |entity| {
                let preview = preview_cache
                    .get(&entity)
                    .copied()
                    .unwrap_or_else(|| is_preview_only(entity, &q_child_of, &q_preview_only));
                preview
                    || query.get(entity).is_ok_and(|item| {
                        let stage = item.1.stage_handle.id();
                        topology_index.has_no_simulation_work(
                            stage,
                            canonical.generation_for(stage),
                            &item.1.path,
                        )
                    })
            },
        );
        pending.0.extend(deferred);
        // Preview prims and current topology-proven visual-only prims have no
        // simulation work. Publish their marker in stable prefix order without
        // delaying the bounded admission of real simulation participants.
        for entity in ownerless {
            commands.entity(entity).try_insert(UsdSimProcessed);
        }
        unprocessed
    };

    // Initial topology uses the immutable asset plan. For later generations,
    // topology is prepared from a recipe snapshot of the exact canonical stage
    // through shared bounded admission; live OpenUSD traversal stays off Update.
    {
        let _span = bevy::log::info_span!("usd_sim_topology_refresh").entered();
        if topology_tasks
            .capacity_wait_revision
            .is_some_and(|revision| revision != async_work.capacity_revision())
        {
            topology_tasks.capacity_wait_revision = None;
        }
        let mut seen_stages = topology_index.refresh_pending.clone();
        let mut stage_ids: Vec<_> = seen_stages.iter().copied().collect();
        for candidate in &unprocessed {
            let prim_path = &candidate.item.1;
            let id = prim_path.stage_handle.id();
            if seen_stages.insert(id) {
                stage_ids.push(id);
            }
        }
        let mut ordered_stages = Vec::new();
        let mut unidentified_stages = Vec::new();
        for id in stage_ids {
            let Some(stage_asset) = stages.get(id) else {
                continue;
            };
            match stable_stage_source(id, stage_asset, asset_server.as_deref()) {
                Ok(source) => ordered_stages.push((!primary_stages.contains(&id), source, id)),
                Err(error) => unidentified_stages.push(error),
            }
        }
        unidentified_stages.sort();
        unidentified_stages.dedup();
        for error in unidentified_stages {
            let message = format!(
                "USD simulation cannot order one or more stages because they have no stable source identity: {error}"
            );
            runtime_faults.raise(
                "usd-sim-stage-identity",
                None,
                error.clone(),
                message.clone(),
            );
            push_usd_sim_diagnostic(
                &mut authored_diagnostics,
                "usd-stage-identity",
                "stage-identity",
                message,
            );
        }
        ordered_stages.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
        let mut source_counts = HashMap::new();
        for (_, source, _) in &ordered_stages {
            *source_counts.entry(source.clone()).or_insert(0usize) += 1;
        }
        let mut duplicate_sources: Vec<_> = source_counts
            .into_iter()
            .filter_map(|(source, count)| (count > 1).then_some(source))
            .collect();
        duplicate_sources.sort();
        if !duplicate_sources.is_empty() {
            for source in &duplicate_sources {
                let message = format!(
                    "multiple loaded USD stages share stable root identifier `{source}`; simulation admission requires a unique stage source"
                );
                runtime_faults.raise(
                    "usd-sim-duplicate-stage-identity",
                    None,
                    source.clone(),
                    message.clone(),
                );
                push_usd_sim_diagnostic(
                    &mut authored_diagnostics,
                    source,
                    "duplicate-stage-identity",
                    message,
                );
            }
            ordered_stages
                .retain(|(_, source, _)| duplicate_sources.binary_search(source).is_err());
        }
        let stage_ids = ordered_stages
            .iter()
            .map(|(_, _, id)| *id)
            .collect::<Vec<_>>();
        for (stage_rank, (_, _, id)) in ordered_stages.iter().enumerate() {
            let id = *id;
            let Some(stage_asset) = stages.get(id) else {
                continue;
            };
            let generation = canonical.generation_for(id);
            if topology_tasks
                .failed
                .get(&id)
                .is_some_and(|failure| failure.generation != generation)
            {
                topology_tasks.failed.remove(&id);
                topology_failures_changed = true;
            }
            if topology_index.is_current(id, generation)
                || topology_tasks.pending.contains_key(&id)
                || topology_tasks.failed_for_generation(id, generation)
                || topology_tasks.pending.len() >= MAX_PREPARED_JOINT_TOPOLOGY_TASKS
                || topology_tasks.capacity_wait_revision.is_some()
            {
                continue;
            }
            let priority = if primary_stages.contains(&id) {
                lunco_core_runtime::AsyncWorkPriority::SimulationRequired
            } else {
                lunco_core_runtime::AsyncWorkPriority::Interactive
            };
            if generation > 0
                && !canonical.projection_plan_is_current(id, &stage_asset.projection_plan)
            {
                let source = PreparedJointTopologySource::CanonicalSnapshot {
                    asset_plan: stage_asset.projection_plan.clone(),
                    generation,
                };
                let snapshot = if let Some(stage) = canonical.get(id) {
                    {
                        let _span = bevy::log::info_span!(
                            "usd_sim_canonical_topology_snapshot",
                            generation
                        )
                        .entered();
                        stage.recipe_snapshot().map_err(|error| error.to_string())
                    }
                } else {
                    Err(
                        "canonical stage is unavailable for its nonzero topology generation"
                            .to_owned(),
                    )
                };
                submit_joint_topology_preparation(
                    id,
                    source,
                    generation,
                    priority,
                    stage_rank as u64,
                    move || {
                        let _span =
                            bevy::log::info_span!("usd_sim_canonical_topology_prepare", generation)
                                .entered();
                        let snapshot = snapshot.map_err(|error| {
                            format!("cannot snapshot current canonical stage layers: {error}")
                        })?;
                        let recipe = snapshot.into_recipe().map_err(|error| {
                            format!("cannot encode current canonical stage layers: {error}")
                        })?;
                        let (stage, _) =
                            lunco_usd_bevy_stage::compose::build_stage_with_resolver(&recipe)
                                .map_err(|error| {
                                    format!("cannot compose current canonical topology: {error}")
                                })?;
                        Ok(build_joint_topology(&lunco_usd_bevy_stage::StageView::new(
                            &stage,
                        )))
                    },
                    &mut topology_tasks,
                    &mut async_work,
                );
            } else {
                let plan = stage_asset.projection_plan.clone();
                submit_joint_topology_preparation(
                    id,
                    PreparedJointTopologySource::AssetPlan {
                        plan: plan.clone(),
                        generation,
                    },
                    generation,
                    priority,
                    stage_rank as u64,
                    move || Ok(build_joint_topology(plan.as_ref())),
                    &mut topology_tasks,
                    &mut async_work,
                );
            }
        }
        if topology_failures_changed {
            publish_topology_preparation_diagnostics(&topology_tasks, &mut runtime_diagnostics);
        }
        poll_prepared_joint_topology(
            &mut topology_tasks,
            &stages,
            &canonical,
            &mut topology_index,
            &primary_stages,
            Some(&mut runtime_faults),
            physics_holds.as_deref_mut(),
            Some(&mut runtime_diagnostics),
        );
        if unprocessed.iter().any(|candidate| {
            let stage = candidate.item.1.stage_handle.id();
            !stage_ids.contains(&stage)
                || !topology_index.is_current(stage, canonical.generation_for(stage))
        }) {
            for candidate in &unprocessed {
                let entity = candidate.item.0;
                let stage = candidate.item.1.stage_handle.id();
                if !topology_tasks.failed_for_generation(stage, canonical.generation_for(stage)) {
                    pending.0.queue(entity);
                }
            }
            return;
        }
    }

    // --- Pass 2: Process all prims ---
    // Query order and Bevy entity ids are allocation details. Order simulation
    // admission by the stage's stable logical root identifier, authored
    // composed prim path so native reference namespaces do not race for the
    // bounded prefix.
    let projection_prim_count = unprocessed.len();
    let _projection_span = bevy::log::info_span!(
        "usd_sim_prim_projection_batch",
        prim_count = projection_prim_count
    )
    .entered();
    for candidate in unprocessed {
        let stage_source = candidate.stage_source;
        let (
            entity,
            prim_path,
            maybe_tf,
            maybe_mesh,
            maybe_mat,
            maybe_shader_mat,
            mesh_pending,
            shader_bound,
            mounted_visual,
        ) = candidate.item;
        let Ok(sdf_path) = SdfPath::new(&prim_path.path) else {
            let message = format!(
                "USD simulation prim has an invalid path `{}`",
                prim_path.path
            );
            push_usd_sim_diagnostic(
                &mut authored_diagnostics,
                &prim_path.path,
                "prim-path",
                message.clone(),
            );
            warn!("[usd-sim] {message}");
            commands.entity(entity).try_insert(UsdSimProcessed);
            continue;
        };

        let id = prim_path.stage_handle.id();
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            pending.0.queue(entity);
            continue;
        };
        let (reader, generation) = canonical.reader_for(id, stage_asset);
        let Some(topology) = topology_index.get(id) else {
            pending.0.queue(entity);
            continue;
        };
        if topology_index.has_no_simulation_work(id, generation, &prim_path.path) {
            // Keep readiness accounting complete without running USD readers
            // for a prim whose schemas and authored properties have no sim owner.
            commands.entity(entity).try_insert(UsdSimProcessed);
            processed += 1;
            continue;
        }
        // Render identities belong to the complete structural stage generation.
        // A bounded reload can finish a wheel before another queued branch has
        // admitted its referenced render subtree. Keep admission pending until
        // the stage's structural work commits; a missing identity after that
        // fence still faults at the strict wheel owner below.
        if lunco_usd_bevy_stage::UsdRead::has_api_schema(&reader, &sdf_path, VEHICLE_WHEEL_API)
            && q_structure_pending
                .iter()
                .any(|pending_prim| pending_prim.stage_handle.id() == id)
        {
            pending.0.queue(entity);
            continue;
        }
        let _span = bevy::log::info_span!(
            "usd_sim_prim_projection",
            prim_path = %prim_path.path
        )
        .entered();
        process_usd_sim_prim_read(
            &reader,
            entity,
            prim_path,
            sdf_path.clone(),
            maybe_tf,
            maybe_mesh,
            maybe_mat,
            maybe_shader_mat,
            mesh_pending,
            shader_bound,
            mounted_visual.map(|target| target.0),
            topology,
            &all_prims,
            &q_child_of,
            &q_preview_only,
            &stage_source,
            &grid_components,
            &q_spatial,
            &mut commands,
            &mut authored_diagnostics,
            &mut runtime_faults,
        );
        processed += 1;
    }
    pending.1.extend(authored_diagnostics);
    if !pending.0.has_work() {
        runtime_diagnostics.replace_producer("usd-sim", std::mem::take(&mut pending.1));
    }
    if processed > 0 {
        bevy::log::debug!(
            "[usd-sim] processed {processed} prim(s) in {:.2} ms",
            started.elapsed().as_secs_f64() * 1_000.0
        );
    }
}

const JOINT_TOPOLOGY_TYPES: &[&str] = &[
    "PhysicsFixedJoint",
    "PhysicsRevoluteJoint",
    "PhysicsPrismaticJoint",
    "PhysicsSphericalJoint",
    "PhysicsDistanceJoint",
];
const WHEEL_ATTACHMENT_API: &str = "PhysxVehicleWheelAttachmentAPI";
const VEHICLE_CONTEXT_API: &str = "PhysxVehicleContextAPI";
const VEHICLE_WHEEL_API: &str = "PhysxVehicleWheelAPI";
const SIMULATION_CANDIDATE_TYPES: &[&str] = &["PhysxPhysicsGearJoint"];
const SIMULATION_CANDIDATE_APIS: &[&str] = &[
    "LunCoAvatarAPI",
    "LunCoForceActuatorAPI",
    "LunCoMassContributionAPI",
    "LunCoPhysicsInitializationAPI",
    "LunCoRaycastAPI",
    "LunCoSuspensionVisualAPI",
    "LunCoTorqueActuatorAPI",
    "PhysicsArticulationRootAPI",
    "PhysicsRigidBodyAPI",
    "PhysxVehicleContextAPI",
    "PhysxVehicleWheelAPI",
];

fn is_simulation_candidate(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
) -> bool {
    reader
        .type_name(path)
        .is_some_and(|name| SIMULATION_CANDIDATE_TYPES.contains(&name.as_str()))
        || SIMULATION_CANDIDATE_APIS
            .iter()
            .any(|schema| reader.has_api_schema(path, schema))
        || reader.any_attr_with_prefix(path, "lunco:")
}

fn collect_stage_candidate_paths(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
) -> Vec<lunco_usd_bevy_stage::read::UsdReadPrimFacts> {
    let types = JOINT_TOPOLOGY_TYPES
        .iter()
        .chain(SIMULATION_CANDIDATE_TYPES)
        .copied()
        .collect::<Vec<_>>();
    let apis = std::iter::once(WHEEL_ATTACHMENT_API)
        .chain(std::iter::once(VEHICLE_CONTEXT_API))
        .chain(std::iter::once(VEHICLE_WHEEL_API))
        .chain(SIMULATION_CANDIDATE_APIS.iter().copied())
        .collect::<Vec<_>>();
    reader.prim_schema_facts_matching(&types, &apis, "lunco:")
}

fn collect_simulation_candidate_paths(
    stage_candidates: &[lunco_usd_bevy_stage::read::UsdReadPrimFacts],
    candidates: &mut HashSet<String>,
) {
    candidates.extend(
        stage_candidates
            .iter()
            .filter(|candidate| {
                candidate
                    .type_name
                    .as_deref()
                    .is_some_and(|name| SIMULATION_CANDIDATE_TYPES.contains(&name))
                    || candidate
                        .api_schemas
                        .iter()
                        .any(|name| SIMULATION_CANDIDATE_APIS.contains(&name.as_str()))
                    || candidate.has_attr_prefix
            })
            .map(|candidate| candidate.path.as_str().to_owned()),
    );
}

fn update_simulation_candidate(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &str,
    candidates: &mut HashSet<String>,
) {
    let Ok(path_value) = SdfPath::new(path) else {
        candidates.remove(path);
        return;
    };
    if is_simulation_candidate(reader, &path_value) {
        candidates.insert(path.to_owned());
    } else {
        candidates.remove(path);
    }
}

fn topology_change_affects(change: &UsdSceneChangeBatch, source_paths: &HashSet<String>) -> bool {
    // Structural roots can introduce or remove simulation descendants that
    // the previously prepared candidate inventory has never seen.
    !change.resynced_prim_paths.is_empty()
        || change.info_prim_paths.iter().any(|path| {
            source_paths.contains(path) && !change.transform_only_prim_paths.contains(path)
        })
}

fn collect_vehicle_output_ports(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    root: &SdfPath,
) -> (Vec<String>, HashSet<String>) {
    let root_attributes = reader.attr_names(root);
    let network_members = reader
        .collection_members(root, "components")
        .unwrap_or_default();
    let network_boundary = lunco_usd_bevy_core::program::ModelicaNetworkBoundaryIndex::new(
        root,
        &root_attributes,
        &network_members,
    );
    let mut source_paths = HashSet::from([root.as_str().to_owned()]);
    source_paths.extend(
        network_members
            .iter()
            .filter(|path| !path.is_property())
            .map(|path| path.as_str().to_owned()),
    );
    // The composed executor owns its outputs before a live participant exists.
    // Invalid program selection stays with the program diagnostic owner; it
    // cannot create an imperative producer for those same declared outputs.
    if reader.has_api_schema(root, "LunCoProgramAPI") {
        match lunco_usd_bevy_core::program::resolve_program(reader, root) {
            Ok(program)
                if lunco_usd_bevy_core::program::is_generic_program_backend(program.backend) => {}
            _ => return (Vec::new(), source_paths),
        }
    }
    let mut port_names = Vec::new();
    for attr in &root_attributes {
        let Some(name) = attr.strip_prefix("outputs:") else {
            continue;
        };
        // NUMERIC outputs only. `outputs:` is UsdShade's namespace too, so a
        // vessel root that also carries a material network would otherwise
        // mint a phantom actuator port from `token outputs:surface`.
        if reader.real(root, attr).is_none()
            || network_boundary.is_network_boundary_output(reader, attr)
            || port_names.iter().any(|existing| existing == name)
        {
            continue;
        }
        port_names.push(name.to_owned());
    }
    (port_names, source_paths)
}

/// Classify the joint trees that carry a declared vehicle wheel.
///
/// `joint_parents` maps each joint's `body1` to its `body0`. The root of a tree
/// is the body that is no joint's `body1`; every other body of the tree is a
/// link. A wheel may hang under intermediate bodies (a suspension slider, a
/// steering knuckle, a rocker), so the root is found by following the joints,
/// not from the wheel joint alone.
fn classify_vehicle_joint_trees(
    topology: &mut StageJointTopology,
    joint_parents: &HashMap<String, String>,
) {
    let tree_root = |start: &str| {
        let mut body = start;
        // A tree has fewer joints than `joint_parents` has entries, so a longer
        // walk is a closed loop of joints with no root.
        for _ in 0..=joint_parents.len() {
            match joint_parents.get(body) {
                Some(parent) => body = parent,
                None => return Some(body.to_owned()),
            }
        }
        None
    };
    for wheel in topology.joint_targets.keys() {
        match tree_root(wheel) {
            Some(root) if root != *wheel => {
                topology.articulation_roots.insert(root);
            }
            Some(_) => {}
            None => warn!(
                "USD vehicle wheel {wheel} is mounted through a closed loop of joints with no \
                 root body; its vehicle is not classified for network replication"
            ),
        }
    }
    for body in joint_parents.keys() {
        if tree_root(body).is_some_and(|root| topology.articulation_roots.contains(&root)) {
            topology.articulation_links.insert(body.clone());
        }
    }
}

/// Per-stage joint scan (Pass 1), generic over the read source ([`UsdRead`]):
/// collects `PhysicsRevoluteJoint` `body1` targets (wheel dispatch) when `body1`
/// is a declared vehicle wheel, and the joint tree each such wheel belongs to
/// (articulation root and links, see [`classify_vehicle_joint_trees`]).
/// Generic revolute mechanisms must not change a host's vehicle classification.
/// Also collects the canonical
/// `PhysxVehicleWheelAttachmentAPI` wheel→tire/suspension bindings (doc 53 §3.2).
/// Every relationship is required to resolve to at most one target. A USD
/// relationship is a list-op, so taking `rel_target` here would silently turn
/// malformed fan-out authoring into a first-target choice.
fn collect_joint_scan_read(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    topology: &mut StageJointTopology,
    candidates: &[lunco_usd_bevy_stage::read::UsdReadPrimFacts],
) {
    let _joint_span = bevy::log::info_span!("usd_sim_joint_topology_scan").entered();
    let vehicle_wheel_paths = candidates
        .iter()
        .filter(|candidate| {
            candidate
                .api_schemas
                .iter()
                .any(|schema| schema == VEHICLE_WHEEL_API)
        })
        .map(|candidate| candidate.path.as_str().to_owned())
        .collect::<HashSet<_>>();
    let mut attachment_paths = Vec::new();
    let mut joint_parents = HashMap::new();
    for candidate in candidates {
        let path = &candidate.path;
        let joint_type = candidate.type_name.as_deref();
        if candidate
            .api_schemas
            .iter()
            .any(|schema| schema == WHEEL_ATTACHMENT_API)
        {
            attachment_paths.push(path.clone());
        }
        if candidate
            .api_schemas
            .iter()
            .any(|schema| schema == VEHICLE_CONTEXT_API)
        {
            let (ports, source_paths) = collect_vehicle_output_ports(reader, path);
            topology
                .vehicle_output_ports
                .insert(path.as_str().to_owned(), ports);
            topology.source_paths.extend(source_paths);
        }
        let Some(joint_type) = joint_type.filter(|name| JOINT_TOPOLOGY_TYPES.contains(name)) else {
            continue;
        };
        topology.source_paths.insert(path.as_str().to_owned());
        if !lunco_usd_avian_reader::joint::is_runtime_joint_enabled(reader, path) {
            continue;
        }
        let body0_target = reader.rel_target(path, "physics:body0");
        let body1_target = reader.rel_target(path, "physics:body1");
        let resolve_body = |target: Option<&String>| {
            target
                .and_then(|target| {
                    lunco_usd_avian_reader::joint::resolve_joint_body_path(reader, target)
                })
                .unwrap_or_default()
        };
        let body0 = resolve_body(body0_target.as_ref());
        let body1 = resolve_body(body1_target.as_ref());
        if let (Some(parent), Some(child)) = (&body0_target, &body1_target) {
            joint_parents.insert(child.clone(), parent.clone());
        }
        topology.source_paths.extend(
            body0_target
                .iter()
                .cloned()
                .chain(body1_target.iter().cloned()),
        );
        let is_physical_wheel_joint = joint_type == "PhysicsRevoluteJoint"
            && body1_target
                .as_deref()
                .is_some_and(|target| vehicle_wheel_paths.contains(target));
        debug!(
            "USD authored joint topology: {} -> ({}, {})",
            path.as_str(),
            body0,
            body1
        );
        topology
            .authored_joints
            .insert(path.as_str().to_string(), (body0.clone(), body1.clone()));
        if is_physical_wheel_joint && !body0.is_empty() {
            topology.physical_wheel_bodies.insert(body1, body0);
        }
        if joint_type == "PhysicsRevoluteJoint" {
            if let Some(body1) = body1_target {
                topology.source_paths.insert(body1.clone());
                debug!("USD joint dispatch: {} → wheel {}", path.as_str(), body1);
                let is_vehicle_wheel = vehicle_wheel_paths.contains(&body1);
                if is_vehicle_wheel {
                    topology
                        .joint_targets
                        .insert(body1, path.as_str().to_string());
                }
            }
        }
    }
    classify_vehicle_joint_trees(topology, &joint_parents);

    drop(_joint_span);
    let _attachment_span = bevy::log::info_span!("usd_sim_wheel_attachment_scan").entered();
    let attachments = lunco_usd_sim_authoring::collect_wheel_attachment_topology_from_paths(
        reader,
        attachment_paths,
    );
    topology
        .source_paths
        .extend(attachments.source_paths().cloned());
    topology
        .source_paths
        .extend(attachments.invalid_wheels().cloned());
    topology
        .invalid_wheel_attachments
        .extend(attachments.invalid_wheels().cloned());
    for (wheel, binding) in attachments.bindings() {
        debug!(
            "USD wheel attachment: wheel {} → tire {} / suspension {}",
            wheel, binding.tire, binding.suspension
        );
        topology
            .wheel_attachment_targets
            .insert(wheel.clone(), binding.suspension.clone());
        topology
            .wheel_attachment_tires
            .insert(wheel.clone(), binding.tire.clone());
        topology
            .wheel_attachment_indices
            .insert(wheel.clone(), binding.index);
    }
}

/// Per-prim sim-schema extractor (Pass 2) over the live composed [`UsdRead`]
/// surface — maps one composed prim's authored `lunco:*` / PhysX-vehicle
/// schemas to its sim/avatar/wheel components.
fn read_raycast_observation(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
) -> Result<RaycastObservation, ()> {
    let axis = match reader.text(path, "lunco:raycast:axis").as_deref() {
        Some("X") => DVec3::X,
        Some("-X") => DVec3::NEG_X,
        Some("Y") => DVec3::Y,
        Some("-Y") => DVec3::NEG_Y,
        Some("Z") => DVec3::Z,
        Some("-Z") => DVec3::NEG_Z,
        Some(_) | None => return Err(()),
    };
    let max_distance = match reader.real(path, "lunco:raycast:maxDistance") {
        Some(value) if value.is_finite() && value > 0.0 => value,
        Some(_) | None => return Err(()),
    };
    let offset = match read_vec3_f64(reader, path, "lunco:raycast:offset") {
        Some(value) if value.iter().all(|value| value.is_finite()) => {
            DVec3::new(value[0], value[1], value[2])
        }
        Some(_) | None => return Err(()),
    };
    Ok(RaycastObservation {
        offset,
        axis,
        max_distance,
        ..default()
    })
}

fn push_usd_sim_diagnostic(
    findings: &mut Vec<lunco_core::RuntimeDiagnostic>,
    subject: &str,
    code: &str,
    message: impl Into<String>,
) {
    findings.push(lunco_core::RuntimeDiagnostic {
        code: code.to_string(),
        severity: lunco_core::DiagnosticSeverity::Error,
        producer: "usd-sim".to_string(),
        subject: subject.to_string(),
        message: message.into(),
    });
}

#[cfg(test)]
mod raycast_tests {
    use super::read_raycast_observation;
    use lunco_usd_bevy_stage::canonical::CanonicalStage;
    use lunco_usd_compose::recipe::StageRecipe;
    use openusd::sdf::Path as SdfPath;

    fn read(source: &str) -> Result<lunco_physics::raycast::RaycastObservation, ()> {
        let stage = CanonicalStage::from_recipe(&StageRecipe::from_source("ray.usda", source))
            .expect("raycast fixture composes");
        let path = SdfPath::new("/Sensor").expect("raycast path");
        read_raycast_observation(&stage.view(), &path)
    }

    #[test]
    fn malformed_authored_offset_is_rejected() {
        assert!(
            read(
                r#"#usda 1.0
def Xform "Sensor" (prepend apiSchemas = ["LunCoRaycastAPI"])
{
    string lunco:raycast:offset = "bad"
}
"#
            )
            .is_err()
        );
    }

    #[test]
    fn non_positive_authored_distance_is_rejected() {
        assert!(
            read(
                r#"#usda 1.0
def Xform "Sensor" (prepend apiSchemas = ["LunCoRaycastAPI"])
{
    float lunco:raycast:maxDistance = 0.0
}
"#
            )
            .is_err()
        );
    }

    #[test]
    fn standard_defaults_and_authored_values_are_read_together() {
        let observation = read(
            r#"#usda 1.0
def Xform "Sensor" (prepend apiSchemas = ["LunCoRaycastAPI"])
{
    token lunco:raycast:axis = "Z"
    float lunco:raycast:maxDistance = 12.5
    double3 lunco:raycast:offset = (1.0, 2.0, 3.0)
}
"#,
        )
        .expect("valid raycast");
        assert_eq!(observation.axis, bevy::math::DVec3::Z);
        assert_eq!(observation.max_distance, 12.5);
        assert_eq!(observation.offset, bevy::math::DVec3::new(1.0, 2.0, 3.0));
    }
}
fn process_usd_sim_prim_read(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    entity: Entity,
    prim_path: &UsdPrimPath,
    sdf_path: SdfPath,
    maybe_tf: Option<&Transform>,
    maybe_mesh: Option<&Mesh3d>,
    maybe_mat: Option<&PbrLook>,
    maybe_shader_mat: Option<&ShaderLook>,
    mesh_pending: bool,
    shader_bound: bool,
    mounted_visual: Option<Entity>,
    topology: &StageJointTopology,
    all_prims: &Query<(Entity, &UsdPrimPath, Option<&Transform>)>,
    q_child_of: &Query<&ChildOf>,
    q_preview_only: &Query<(), With<UsdPreviewOnly>>,
    stage_source: &str,
    grid_components: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
    commands: &mut Commands,
    diagnostics: &mut Vec<lunco_core::RuntimeDiagnostic>,
    runtime_faults: &mut lunco_core::RuntimeFaults,
) {
    let existing_tf = maybe_tf.cloned().unwrap_or_default();

    // Navigation consumes the authored steering capability, not an asset name
    // or a vehicle-specific branch. Project it on the simulation owner, which
    // is the same entity resolved by the generic pose/navigation bridge.
    // Omitted or invalid capability leaves navigation unavailable and therefore
    // fail-closed; no vehicle class is guessed here.
    match reader.text(&sdf_path, "lunco:steeringGeometry") {
        Some(value) => match lunco_spatial::parse_steering_geometry(&value) {
            Some(geometry) => {
                commands.entity(entity).try_insert(geometry);
            }
            None => {
                warn!(
                    "USD prim {} has invalid `lunco:steeringGeometry` `{}`; navigation capability refused",
                    sdf_path.as_str(),
                    value
                );
                commands
                    .entity(entity)
                    .try_remove::<lunco_spatial::SteeringGeometry>();
            }
        },
        None => {
            commands
                .entity(entity)
                .try_remove::<lunco_spatial::SteeringGeometry>();
        }
    }

    match raycast_mass_contribution_from_usd(
        reader,
        &sdf_path,
        prim_path.stage_handle.id(),
        stage_source,
        all_prims,
        q_child_of,
        q_preview_only,
    ) {
        Ok(Some(contribution)) => {
            commands.entity(entity).try_insert(contribution);
        }
        Ok(None) => {}
        Err(reason) => {
            error!(
                "USD mass contribution {} is invalid — refusing the reduced realization: {}",
                sdf_path.as_str(),
                reason
            );
            push_usd_sim_diagnostic(
                diagnostics,
                &prim_path.path,
                "usd-reduced-mass-invalid",
                &reason,
            );
            runtime_faults.raise(
                "usd-reduced-mass-invalid",
                Some(entity),
                "reduced physical mass",
                format!("{}: {reason}", prim_path.path),
            );
            commands
                .entity(entity)
                .try_remove::<lunco_mobility::RaycastMassContribution>();
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        }
    }
    let is_avatar = if reader.has_api_schema(&sdf_path, "LunCoAvatarAPI") {
        match read_authored_bool_strict(reader, &sdf_path, "lunco:avatar") {
            Ok(Some(value)) => value,
            Ok(None) => false,
            Err(error) => {
                let message = format!(
                    "{} has malformed authored `lunco:avatar`: {error}",
                    sdf_path.as_str()
                );
                push_usd_sim_diagnostic(
                    diagnostics,
                    &prim_path.path,
                    "avatar-attribute",
                    message.clone(),
                );
                warn!("USD prim {message}");
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            }
        }
    } else {
        false
    };

    // --- Network replication policy, derived from USD ---
    // Structure from the joint graph (Pass 1) + `lunco:net:*` overrides. Stamps
    // the structural markers (`ArticulatedVehicle`/`ArticulatedLink`) and any
    // explicit opt-out / opacity override; the DEFAULT "replicate every non-static
    // rigid body" is applied downstream by `apply_net_replication` (it needs the
    // live avian `RigidBody`, which materialises later). Runs once per prim (this
    // pass is gated `Without<UsdSimProcessed>`). Replaces the old runtime `ChildOf`
    // walk + `setup_physical_wheel` side-effect. See USD_REPLICATION_POLICY.md.
    if topology.articulation_roots.contains(&prim_path.path)
        || reader.has_api_schema(&sdf_path, "PhysicsArticulationRootAPI")
    {
        commands
            .entity(entity)
            .try_insert(lunco_core_session::ArticulatedVehicle);
    }
    if topology.articulation_links.contains(&prim_path.path) {
        commands
            .entity(entity)
            .try_insert(lunco_core_session::ArticulatedLink);
    }
    // A client places a followed vehicle's wheel on the body that carries it
    // (`reconstruct_proxy_wheels`), so the wheel body is not replicated.
    if topology.joint_targets.contains_key(&prim_path.path) {
        commands
            .entity(entity)
            .try_insert(lunco_core_session::NetExcluded);
    }
    // Initialization is a pre-admission policy, not an implicit terrain
    // placement algorithm. The default is installed by the USD→Avian body owner.
    // Custom selection is a registered USD API field and dispatches through the
    // one declared physics.initialization Rhai seam. Missing schema or selector
    // state is retained as an error and leaves the body pending.
    if reader.has_api_schema(&sdf_path, "PhysicsRigidBodyAPI") {
        commands
            .entity(entity)
            .try_remove::<lunco_physics::PhysicsInitializationInvalid>();
    }
    if reader.has_api_schema(&sdf_path, "PhysicsRigidBodyAPI") {
        let has_policy_api = reader.has_api_schema(&sdf_path, "LunCoPhysicsInitializationAPI");
        let has_policy_attribute =
            reader.has_authored_attribute(&sdf_path, "lunco:physics:initializationPolicy");
        let policy_result: Result<lunco_physics::PhysicsInitializationPolicy, String> =
            match (has_policy_api, has_policy_attribute) {
            (false, false) => Ok(lunco_physics::PhysicsInitializationPolicy::default()),
            (true, true) => reader
                .text(&sdf_path, "lunco:physics:initializationPolicy")
                .ok_or_else(|| {
                    "LunCoPhysicsInitializationAPI selector is not a token".to_string()
                })
                .and_then(|name| {
                    lunco_physics::PhysicsInitializationPolicy::new(name)
                        .map_err(|error| error.to_string())
                }),
            (true, false) => Err(
                "LunCoPhysicsInitializationAPI requires an authored lunco:physics:initializationPolicy selector".to_string(),
            ),
            (false, true) => Err(
                "lunco:physics:initializationPolicy requires LunCoPhysicsInitializationAPI".to_string(),
            ),
        };
        match policy_result {
            Ok(policy) => {
                commands.entity(entity).try_insert(policy);
            }
            Err(error) => {
                commands
                    .entity(entity)
                    .try_insert(lunco_physics::PhysicsInitializationInvalid);
                push_usd_sim_diagnostic(
                    diagnostics,
                    &prim_path.path,
                    "physics-initialization-policy",
                    &error,
                );
                warn!(
                    "USD prim {} has invalid physics initialization authoring: {}; dynamic admission remains held",
                    prim_path.path, error
                );
            }
        }
    }
    match billboard_runtime::read_billboard(reader, &sdf_path) {
        Ok(Some(billboard)) => {
            commands.entity(entity).try_insert(billboard);
        }
        Ok(None) => {
            commands
                .entity(entity)
                .try_remove::<lunco_usd_bevy_scene::billboard::UsdBillboard>();
        }
        Err((code, message)) => {
            commands
                .entity(entity)
                .try_remove::<lunco_usd_bevy_scene::billboard::UsdBillboard>();
            push_usd_sim_diagnostic(diagnostics, &prim_path.path, code, message);
            warn!(
                "USD prim {} has invalid billboard attributes: {message}",
                prim_path.path
            );
        }
    }
    // Pointer behavior is scene intent, not a picking-backend concern.  The
    // render-free USD projection records it here; the GUI layer later maps the
    // primary-button pass-through part to Bevy's `Pickable` component.  This
    // keeps transparent markers usable by every scene and preserves the same
    // contract for future marker assets.
    if let Some(policy) = lunco_interaction_core::ScenePointerPolicy::from_usd(
        reader.text(&sdf_path, "lunco:interaction:left").as_deref(),
        reader.text(&sdf_path, "lunco:interaction:right").as_deref(),
    ) {
        commands.entity(entity).try_insert(policy);
    }

    // Physical actuators are generic USD descriptions. A force actuator and a
    // torque actuator publish ordinary scalar input ports; the cosim backend
    // later resolves those commands to Avian's force/torque writer. RCS names,
    // reaction-wheel names, and controller ownership do not appear here.
    let force = lunco_usd_actuation::force_actuator_from_usd(reader, &sdf_path);
    let torque = lunco_usd_actuation::torque_actuator_from_usd(reader, &sdf_path);
    if (reader.has_api_schema(&sdf_path, "LunCoForceActuatorAPI") && force.is_none())
        || (reader.has_api_schema(&sdf_path, "LunCoTorqueActuatorAPI") && torque.is_none())
    {
        let reason = "actuator requires a rigid-body ancestor, finite body-local transform/direction and a positive force or torque limit";
        push_usd_sim_diagnostic(
            diagnostics,
            &prim_path.path,
            "usd-physical-mount-invalid",
            reason,
        );
        mount_runtime::report_invalid_mount(
            commands,
            runtime_faults,
            entity,
            &prim_path.path,
            reason,
        );
        commands.entity(entity).try_insert(UsdSimProcessed);
        return;
    }
    if let Some(actuator) = force {
        commands.entity(entity).try_insert(actuator);
    }
    if let Some(actuator) = torque {
        commands.entity(entity).try_insert(actuator);
    }
    // Screen-constant marker, keyed on the size that IS the request: a prim
    // authoring no `angularSizeDeg` is not a half-declared marker, it is simply
    // not one. Same opt-in shape as the billboard above.
    if reader.has_authored_attribute(&sdf_path, "lunco:marker:angularSizeDeg") {
        let default = lunco_render::ScreenConstantMarker::default();
        let marker = (|| {
            let angular_deg = match reader.real_f32(&sdf_path, "lunco:marker:angularSizeDeg") {
                Some(value) if value.is_finite() && value > 0.0 => value,
                _ => return Err(()),
            };
            let show_beyond_m = match reader.real_f32(&sdf_path, "lunco:marker:showBeyondM") {
                Some(value) if value.is_finite() && value >= 0.0 => value,
                None if !reader.has_authored_attribute(&sdf_path, "lunco:marker:showBeyondM") => {
                    default.show_beyond_m
                }
                _ => return Err(()),
            };
            Ok(lunco_render::ScreenConstantMarker {
                angular_deg,
                show_beyond_m,
            })
        })();
        match marker {
            Ok(marker) => {
                commands.entity(entity).try_insert(marker);
            }
            Err(()) => {
                push_usd_sim_diagnostic(
                    diagnostics,
                    &prim_path.path,
                    "screen-marker-contract",
                    "screen marker attributes are malformed or outside their documented range",
                );
                warn!(
                    "USD prim {} has invalid screen marker attributes; marker ignored",
                    prim_path.path
                );
            }
        }
    }

    let net_replicate = reader.boolean(&sdf_path, "lunco:net:replicate");
    let net_authority = reader.text(&sdf_path, "lunco:net:authority");
    let (net_excluded, net_opaque) = net_override_markers(net_replicate, net_authority.as_deref());
    if net_excluded {
        commands
            .entity(entity)
            .try_insert(lunco_core_session::NetExcluded);
    }
    if net_opaque {
        commands
            .entity(entity)
            .try_insert(lunco_core_session::NotPredictable);
    }

    // --- Suspension visual roles: a prim that applies `LunCoSuspensionVisualAPI`
    // declares which part of a strut it is. `wheel_parts` gives a piston or a
    // spring its motion under a raycast wheel, and physical-wheel projection
    // moves every role to the carrier. Gated on the APPLIED schema, not on the
    // attr's presence — the API is the claim, the token is its parameter.
    //
    // The role is an authored attribute and NOT USD `kind` metadata: `kind` is
    // USD's regulated model taxonomy (component/assembly/subcomponent), and
    // "piston"/"spring" are not valid kinds. See
    // `assets/components/mobility/suspensions/standard.usda`.
    if reader.has_api_schema(&sdf_path, "LunCoSuspensionVisualAPI") {
        match reader
            .text(&sdf_path, "lunco:suspensionVisual:role")
            .as_deref()
        {
            Some("casing" | "piston" | "spring") => {}
            // The API's whole purpose is the role; applying it without one (or
            // with a token outside `allowedTokens`) is an authoring mistake.
            other => warn!(
                "USD prim {} applies LunCoSuspensionVisualAPI but its \
                     lunco:suspensionVisual:role is {:?} — expected \"casing\", \
                     \"piston\", or \"spring\"; no visual will be animated.",
                sdf_path.as_str(),
                other.unwrap_or("<unauthored>")
            ),
        }
    }

    // A raw Avian ray query is projected from its generic USD API. IMU,
    // altimeter, and contact conversions are ordinary Modelica/Avian wires;
    // this layer does not identify semantic sensor kinds.
    // A raycast prim is a generic Avian query description. It does not claim
    // that the result is an altimeter, range sensor, or touchdown detector;
    // those conversions are ordinary Modelica scopes authored in USD.
    if reader.has_api_schema(&sdf_path, "LunCoRaycastAPI") {
        match read_raycast_observation(reader, &sdf_path) {
            Ok(observation) => {
                // A raw ray is an Avian-backed output surface, not merely a
                // visual marker. Publish the generic readiness edge so the
                // USD connection projector can bind Modelica (or any other
                // authored consumer) to its ports even though this entity has
                // no SimComponent of its own.
                commands
                    .entity(entity)
                    .try_insert((observation, lunco_port_core::PortSurfaceReady));
            }
            Err(()) => {
                push_usd_sim_diagnostic(
                    diagnostics,
                    &prim_path.path,
                    "raycast-contract",
                    "raycast axis, offset, and maxDistance must be authored with finite valid values",
                );
                warn!(
                    "USD raycast {} has malformed or invalid axis, offset, or maxDistance",
                    sdf_path
                );
            }
        }
    }

    // Link/celestial vocabulary is projected by the independent
    // `lunco-usd-sim-celestial` plugin, not here. Bundling it in this system
    // made a cosim prim, which skips this system, lose its LinkNode.

    // Embodiment camera behavior is a presentation concern. USD simulation only
    // projects the avatar role and spatial identity; `lunco-avatar` realizes
    // the generic movement substrate and Rhai selects camera behavior.
    if is_avatar {
        info!(
            "Detected Embodiment prim at {}, publishing avatar role and spatial identity",
            prim_path.path
        );

        // Embodiment position from the live composed scene hierarchy. The USD
        // transform is local to its authored parent, so resolve the nearest
        // actual Grid in that parent chain and commit the complete spatial
        // handoff through the shared migration boundary.
        let Some((grid_entity, grid)) =
            lunco_spatial::coords::ancestor_grid(entity, q_child_of, grid_components)
        else {
            let message = format!(
                "{} is not below a BigSpace Grid; an explicit spatial frame is required",
                sdf_path.as_str()
            );
            push_usd_sim_diagnostic(
                diagnostics,
                &prim_path.path,
                "avatar-spatial-frame",
                message.clone(),
            );
            warn!("USD avatar {message}");
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        };
        let Some((position, rotation)) = lunco_spatial::coords::grid_relative_pose(
            entity,
            grid_entity,
            q_child_of,
            grid_components,
            q_spatial,
        ) else {
            let message = format!(
                "{} has an invalid spatial chain to Grid {grid_entity:?}",
                sdf_path.as_str()
            );
            push_usd_sim_diagnostic(
                diagnostics,
                &prim_path.path,
                "avatar-spatial-frame",
                message.clone(),
            );
            warn!("USD avatar {message}");
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        };
        let (avatar_cell, translation) = grid.translation_to_grid(position);
        let avatar_tf = Transform::from_translation(translation)
            .with_rotation(rotation.as_quat())
            .with_scale(existing_tf.scale);

        commands.entity(entity).try_insert((
            lunco_embodiment_core::roles::Embodiment,
            lunco_embodiment_core::roles::LocalEmbodiment,
        ));
        lunco_spatial::attach::migrate_to_grid(
            commands,
            entity,
            grid_entity,
            avatar_cell,
            avatar_tf,
        );
    }

    // 1. Detect PhysxVehicleContextAPI (the mobility root)
    // Stamps the generic mobility/selectable boundary from the PhysX schema. Numeric
    // outputs authored on the vehicle root become runtime actuator ports only when
    // they are not owned by a direct solver program or generated Modelica network.
    // Solver observations remain on `SimComponent`. The vehicle's command and
    // drive behaviour remains an authored USD/Modelica contract.
    if reader.has_api_schema(&sdf_path, "PhysxVehicleContextAPI") {
        info!(
            "Intercepted PhysxVehicleContextAPI for {}, initializing vessel control surface",
            prim_path.path
        );

        let mut port_map = HashMap::new();
        let port_names = if let Some(ports) = topology.vehicle_output_ports.get(&prim_path.path) {
            ports.clone()
        } else {
            let message = format!(
                "{} applies PhysxVehicleContextAPI but its prepared actuator outputs are unavailable",
                prim_path.path
            );
            push_usd_sim_diagnostic(
                diagnostics,
                &prim_path.path,
                "vehicle-output-preparation",
                message.clone(),
            );
            warn!("USD vehicle {message}");
            Vec::new()
        };
        // A port is an authored numeric `outputs:` attribute, the same way a
        // command is an `inputs:` attribute. This supports conventional
        // drive_left/drive_right/steering/brake names and arbitrary per-wheel
        // channels without a Rust-side hard-coded vocabulary.
        commands
            .entity(entity)
            .try_insert((lunco_core::SelectableRoot, lunco_core::MobilityRoot))
            .remove::<lunco_port_core::OutputPorts>();

        if port_names.is_empty() {
            debug!(
                "USD vehicle {} has no imperative numeric outputs:* ports",
                prim_path.path
            );
        } else {
            for name in &port_names {
                // `ChildOf(entity)`: the actuator ports are owned by the vehicle so the
                // recursive scene-clear reclaims them with it — no detached-at-root
                // survivors across a scene swap (general lifecycle contract).
                let port_ent = commands
                    .spawn((
                        Port::default(),
                        Name::new(format!("Port_{}", name)),
                        ChildOf(entity),
                    ))
                    .id();
                port_map.insert(name.clone(), port_ent);
            }

            commands
                .entity(entity)
                .try_insert(lunco_port_core::OutputPorts::new(port_map));
        }

        // The input surface is AUTHORED, in the vessel's `Controls` scope: the
        // intents it binds name exactly the ports this vessel accepts.
        // `sync_input_ports` seeds them from the `ControlBinding`, so the
        // vocabulary is never decided here — it used to be the literal
        // `&["throttle", "steer", "brake"]`, which meant the engine decided what
        // could command a vehicle by knowing what kind of vehicle it was.
        //
        // `InputPorts` is seeded EMPTY: the shared input backend is strict, so a
        // vessel whose `Controls` scope is absent accepts nothing and every write is
        // refused. That is how you author a wreck or an un-crewed chassis — by
        // composition, not a check.
        //
        // `MobilityRoot` is stamped here. The `InputPorts` surface is
        // stamped beside the `ControlBinding` (lunco-usd-bevy, the `Controls`
        // branch) — ONE site, because `try_insert` OVERWRITES: stamping a fresh
        // empty surface from two different systems would let a live re-run of
        // either one wipe the keys `sync_input_ports` had already seeded.
        //
        // `OutputPorts`, when authored, is a different thing and is NOT the input surface: it
        // maps ACTUATOR names to their `Port` entities, built above from the
        // vessel prim's authored `outputs:` attributes. The
        // two stay separate components on purpose — both carry a `"brake"`, and
        // they are not the same value (analog command vs discretized gate).
    }

    // 2b. A GEAR JOINT — `PhysxPhysicsGearJoint`, the PhysX schema for two hinges
    // geared to each other. A rocker-bogie's differential is one of these: gear the
    // left and right rocker hinges at −1 and the chassis rides the AVERAGE of them,
    // which is what keeps the body level over rough ground.
    //
    // Nothing here is rocker-bogie code. A gear joint is a gear joint, and any
    // geared linkage authored this way gets the same coupling with no new Rust.
    // The backend implements the standard angular drive on the gear relation;
    // an omitted drive therefore leaves the gear passive instead of inventing a
    // solver stiffness.
    //
    // Defer-resolved once both geared bodies spawn.
    if is_gear_drive(reader, &sdf_path) {
        let hinges = (
            reader.rel_target(&sdf_path, "physxGearJoint:hinge0"),
            reader.rel_target(&sdf_path, "physxGearJoint:hinge1"),
        );
        // The bodies the gear turns are the ones its hinges turn: a hinge's `body1`
        // is the part that moves, `body0` the frame it moves against. So the gear's
        // reaction goes into the hinges' shared frame — the chassis.
        let geared = |hinge: &Option<String>| -> Option<(String, String)> {
            let h = SdfPath::new(hinge.as_deref()?).ok()?;
            Some((
                reader.rel_target(&h, "physics:body1")?,
                reader.rel_target(&h, "physics:body0")?,
            ))
        };
        // A hinge that is absent or inactive never becomes a joint, so the
        // coupling would hold the scene's physics admission forever.
        let missing = [&hinges.0, &hinges.1]
            .into_iter()
            .filter(|hinge| {
                !hinge
                    .as_deref()
                    .and_then(|path| SdfPath::new(path).ok())
                    .is_some_and(|path| {
                        reader.has_prim(&path) && reader.is_active(&path) == Ok(true)
                    })
            })
            .map(|hinge| hinge.as_deref().unwrap_or("<unauthored>"))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let message = format!(
                "gear joint {} couples hinges that are not active prims: {}; coupling ignored",
                prim_path.path,
                missing.join(", ")
            );
            push_usd_sim_diagnostic(
                diagnostics,
                &prim_path.path,
                "gear-joint-hinges",
                message.clone(),
            );
            warn!("USD {message}");
        } else if let (Some((body_a, frame)), Some((body_b, frame_b))) =
            (geared(&hinges.0), geared(&hinges.1))
        {
            if frame != frame_b {
                warn!(
                    "Gear joint {} requires hinges with the same body0 frame",
                    prim_path.path
                );
                return;
            }
            let Ok(order_key) = stable_usd_physics_order_key(stage_source, &prim_path.path) else {
                warn!(
                    "Gear joint {} has no stable source identity",
                    prim_path.path
                );
                return;
            };
            let Some(ratio) = read_gear_ratio(reader, &sdf_path) else {
                warn!(
                    "Gear joint {} has no valid non-zero physxGearJoint:gearRatio; coupling ignored",
                    prim_path.path
                );
                return;
            };
            let Ok(GearDriveValues {
                drive_type,
                rest_offset,
                target_velocity,
                stiffness,
                damping,
                max_force,
            }) = read_gear_drive_values(reader, &sdf_path)
            else {
                warn!(
                    "Gear joint {} has malformed angular PhysicsDriveAPI values; coupling ignored",
                    prim_path.path
                );
                return;
            };
            info!(
                "Gear joint {} couples {} / {} (ratio {}, stiffness {}, damping {})",
                prim_path.path, body_a, body_b, ratio, stiffness, damping,
            );
            commands.entity(entity).try_insert(PendingDifferential {
                hinges: [
                    hinges.0.expect("resolved first hinge"),
                    hinges.1.expect("resolved second hinge"),
                ],
                order_key,
                chassis: frame,
                rocker_a: body_a,
                rocker_b: body_b,
                ratio,
                rest_offset,
                target_velocity,
                stiffness,
                damping,
                max_force,
                drive_type,
            });
        }
    }

    // 3. Detect PhysxVehicleWheelAPI (The Wheel Intercept)
    //
    // By the APPLIED schema, like the vehicle context API here. Applying the
    // API is what makes a prim a wheel; authoring a radius is not. Sniffing for
    // `physxVehicleWheel:radius` conflated "declares itself a wheel" with
    // "happens to carry a wheel-ish attr" — any prim with a stray radius was
    // a wheel, and a wheel could not be authored without one.
    if reader.has_api_schema(&sdf_path, "PhysxVehicleWheelAPI") {
        if topology.invalid_wheel_attachments.contains(&prim_path.path) {
            error!(
                "USD wheel {} has malformed or ambiguous PhysxVehicleWheelAttachmentAPI topology — refusing to spawn",
                prim_path.path
            );
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        }
        // Appearance is render-free intent. The visual extractor and shader
        // projector run before this owner, while headless hosts simply leave
        // the optional visual components absent; neither case is allowed to
        // delay the authoritative physics projection.
        let wants_shader = reader.rel_target(&sdf_path, "material:binding").is_some();
        if wants_shader && maybe_shader_mat.is_none() {
            debug!(
                "Wheel {} has authored shader binding without a projected ShaderLook",
                prim_path.path
            );
        }
        info!("Intercepted PhysxVehicleWheelAPI for {}", prim_path.path);

        // ONE unified read for BOTH wheel kinds (see the authoring reader): every
        // drivetrain/tire/inertia number plus suspension, resolved through the
        // standard attachment relationship or explicit direct wheel/suspension
        // composition. Strict — all missing required attrs are collected and the
        // wheel refuses to spawn; the authored defaults live in
        // components/mobility/wheel.usda, which every wheel composes.
        // Read BEFORE spawning the port entities so an invalid wheel
        // synthesizes nothing.
        let attachment_susp = wheel_runtime::attachment_suspension_path(
            &prim_path.path,
            &topology.wheel_attachment_targets,
        );
        let attachment_tire =
            wheel_runtime::attachment_tire_path(&prim_path.path, &topology.wheel_attachment_tires);
        let (params, wheel_mass_properties) = match WheelParams::read(
            reader,
            &sdf_path,
            attachment_susp.as_ref(),
            attachment_tire.as_ref(),
        )
        .and_then(|params| {
            wheel_runtime::validate_native_parameters(&params)
                .map(|properties| (params, properties))
                .map_err(|detail| vec![detail])
        }) {
            Ok(p) => p,
            Err(missing) => {
                let detail = format!(
                    "{}: invalid wheel parameters: {}",
                    sdf_path,
                    missing.join("; ")
                );
                runtime_faults.raise(
                    "usd-wheel-parameters-invalid",
                    Some(entity),
                    &prim_path.path,
                    &detail,
                );
                lunco_core::trigger_runtime_error(commands, "usd-wheel-parameters-invalid", detail);
                commands.queue(|world: &mut World| {
                    world
                        .resource_mut::<lunco_physics::PhysicsHolds>()
                        .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                });
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            }
        };
        let render_path = match lunco_usd_sim_authoring::wheel_render_root(reader, &sdf_path) {
            Ok(path) => path,
            Err(detail) => {
                runtime_faults.raise(
                    "usd-wheel-visual-invalid",
                    Some(entity),
                    &prim_path.path,
                    &detail,
                );
                lunco_core::trigger_runtime_error(
                    commands,
                    "usd-wheel-visual-invalid",
                    format!("{}: {detail}", prim_path.path),
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            }
        };
        let render_root = if let Some(path) = render_path {
            let Some(visual) = usd_entity_for_path(
                all_prims,
                prim_path.stage_handle.id(),
                path.as_str(),
                q_child_of,
                q_preview_only,
            ) else {
                let count = all_prims
                    .iter()
                    .filter(|(candidate, prim, _)| {
                        prim.stage_handle.id() == prim_path.stage_handle.id()
                            && prim.path == path.as_str()
                            && !is_preview_only(*candidate, q_child_of, q_preview_only)
                    })
                    .count();
                let detail = format!(
                    "expected one live wheel render root `{path}` in `{stage_source}`, found {count}; check the asset hierarchy for missing or duplicate prim projections"
                );
                runtime_faults.raise(
                    "usd-wheel-visual-identity",
                    Some(entity),
                    &prim_path.path,
                    &detail,
                );
                lunco_core::trigger_runtime_error(
                    commands,
                    "usd-wheel-visual-identity",
                    format!("{}: {detail}", prim_path.path),
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            Some(visual)
        } else {
            None
        };
        let visual_basis = match wheel_runtime::visual_basis(reader, &sdf_path) {
            Ok(basis) => basis,
            Err(detail) => {
                runtime_faults.raise(
                    "usd-wheel-visual-invalid",
                    Some(entity),
                    &prim_path.path,
                    &detail,
                );
                lunco_core::trigger_runtime_error(
                    commands,
                    "usd-wheel-visual-invalid",
                    format!("{}: {detail}", prim_path.path),
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            }
        };
        // A physical wheel is a separate body only in the physical realization. Its
        // collision shape is an authored USD geometry prim, not a collider synthesized
        // from wheel dynamics. Validate it before creating any synthesized ports so an
        // invalid authored body leaves no partial runtime projection behind.
        let is_physical = topology.joint_targets.contains_key(&prim_path.path);
        let joint_entity = if let Some(joint_path) = topology.joint_targets.get(&prim_path.path) {
            let Some(joint_entity) = usd_entity_for_path(
                all_prims,
                prim_path.stage_handle.id(),
                joint_path,
                q_child_of,
                q_preview_only,
            ) else {
                lunco_core::trigger_runtime_error(
                    commands,
                    "usd-wheel-joint-identity",
                    format!(
                        "{} requires one projected authored hinge {joint_path}",
                        prim_path.path
                    ),
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            Some(joint_entity)
        } else {
            None
        };
        let authored_collider = if is_physical {
            if !reader.has_api_schema(&sdf_path, ptok::PHYSICS_RIGID_BODY_API) {
                error!(
                    "USD physical wheel {} has no authored PhysicsRigidBodyAPI — refusing to spawn",
                    sdf_path.as_str()
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            }
            let geometry = match authored_wheel_collider(reader, &sdf_path) {
                Ok(collider) => collider,
                Err(error) => {
                    error!(
                        "USD physical wheel {} has invalid authored collision geometry — refusing to spawn: {}",
                        sdf_path.as_str(),
                        error
                    );
                    commands.entity(entity).try_insert(UsdSimProcessed);
                    return;
                }
            };
            Some(geometry)
        } else {
            None
        };

        let native_material = if is_physical {
            match lunco_usd_avian::material::read_physics_material(reader, &sdf_path) {
                Ok(material) => material,
                Err(error) => {
                    error!(
                        "USD physical wheel {} has invalid bound material: {error}",
                        prim_path.path
                    );
                    commands.entity(entity).try_insert(UsdSimProcessed);
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-wheel-material-invalid",
                        format!("{}: {error}", prim_path.path),
                    );
                    return;
                }
            }
        } else {
            None
        };

        // Create the actuator-side ports for drive and heading. Owned by the wheel via
        // `ChildOf` so the single recursive scene-clear reclaims them with the
        // wheel — synthesized backing entities remain in its scene hierarchy.
        let shaft_frame = lunco_engineering_values::CoordinateFrameId::new(format!(
            "lunco:wheel-shaft:{:?}:{}",
            prim_path.stage_handle.id(),
            prim_path.path
        ))
        .expect("a wheel coordinate has a stage and source path");
        let mut scalar_endpoint = |name, unit: lunco_port_core::EngineUnit, min, max, frame| {
            let contract = lunco_port_core::ScalarPortContract {
                unit: Some(unit.reference()),
                min,
                max,
                frame,
            };
            let bundle = Port::with_contract(0.0, contract)
                .expect("engine wheel endpoint contracts admit their initial zero sample");
            commands
                .spawn((bundle, Name::new(name), ChildOf(entity)))
                .id()
        };
        let native_max = f64::from(f32::MAX);
        use lunco_port_core::EngineUnit;
        let p_drive = scalar_endpoint(
            "Port_Drive",
            EngineUnit::NewtonMeter,
            Some(-native_max),
            Some(native_max),
            Some(shaft_frame.clone()),
        );
        let p_heading = scalar_endpoint("Port_Heading", EngineUnit::Radian, None, None, None);
        let p_speed = scalar_endpoint(
            "Port_ShaftSpeed",
            EngineUnit::RadianPerSecond,
            Some(-native_max),
            Some(native_max),
            Some(shaft_frame),
        );
        let p_bearing_heat =
            scalar_endpoint("Port_BearingHeat", EngineUnit::Watt, Some(0.0), None, None);
        let p_brake_heat =
            scalar_endpoint("Port_BrakeHeat", EngineUnit::Watt, Some(0.0), None, None);
        // A wheel-local brake is an additional hold, never a replacement for
        // the vehicle parking brake. Its neutral/default sample is authored.
        let brake_default = if reader.has_authored_attribute(&sdf_path, "inputs:brake") {
            match reader.real(&sdf_path, "inputs:brake") {
                Some(value) if is_physical && value.is_finite() && (0.0..=1.0).contains(&value) => {
                    Some(value)
                }
                _ => {
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-wheel-brake-invalid",
                        format!(
                            "{}: local brake requires a collider-backed wheel and an explicit finite real default in 0..=1",
                            prim_path.path
                        ),
                    );
                    commands.entity(entity).try_insert(UsdSimProcessed);
                    return;
                }
            }
        } else {
            None
        };
        let p_local_brake = brake_default.map(|_| {
            scalar_endpoint(
                "Port_LocalBrake",
                EngineUnit::Dimensionless,
                Some(0.0),
                Some(1.0),
                None,
            )
        });
        // The tire realization owns contact work; native material contact has
        // no separate tire-law heat output.
        let p_tire_heat = (!is_physical || native_material.is_none())
            .then(|| scalar_endpoint("Port_TireHeat", EngineUnit::Watt, Some(0.0), None, None));
        let p_contact = p_tire_heat.map(|_| {
            scalar_endpoint(
                "Port_WheelContact",
                EngineUnit::Dimensionless,
                Some(0.0),
                Some(1.0),
                None,
            )
        });
        let p_fixed_contact = (is_physical && p_contact.is_some()).then(|| {
            scalar_endpoint(
                "Port_FixedWheelContact",
                EngineUnit::Dimensionless,
                Some(0.0),
                Some(1.0),
                None,
            )
        });
        if let (Some(endpoint), Some(value)) = (p_local_brake, brake_default) {
            commands.entity(endpoint).insert(Port { value });
        }
        let heat_ports = lunco_mobility::WheelHeatPorts {
            bearing: p_bearing_heat,
            brake: p_brake_heat,
            tire: p_tire_heat,
            contact: p_contact,
            fixed_contact: p_fixed_contact,
        };
        commands.entity(entity).try_insert(heat_ports);

        // Wheel identity belongs to the standard attachment schema. The index
        // is looked up through the stage-local wheel→attachment map, so the
        // canonical relationship form reads the value from the attachment
        // prim and the direct self-composition form remains explicit. There is
        // no wheel-order or parity fallback.
        let Some(index) = topology
            .wheel_attachment_indices
            .get(&prim_path.path)
            .copied()
        else {
            error!(
                "USD wheel {} has no indexed PhysxVehicleWheelAttachmentAPI binding — refusing to spawn",
                sdf_path.as_str()
            );
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        };
        if index < 0 {
            error!(
                "USD wheel {} has the standard attachment index {} — vehicle wheels must author a non-negative index",
                sdf_path.as_str(),
                index
            );
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        }

        // Optional per-wheel actuator binding, as a USD CONNECTION:
        //   float inputs:drive.connect = </Rover.outputs:drive_left>
        // This keeps the rover's wiring topology in USD, enabling per-wheel drive and
        // non-2×N layouts.
        //
        // A connection, not a name: PCP resolves and PATH-TRANSLATES it through
        // reference arcs, so a wheel that arrives on a `references` arc points at
        // its own instance's port rather than at whatever prim happens to share
        // the name. The port it names is the property, so `outputs:drive_left`
        // resolves to the FSW port `drive_left`.
        let connected_source =
            |attr: &str| -> Option<String> { reader.connection_source(&sdf_path, attr) };
        let Some(_drive_source) = connected_source("inputs:drive") else {
            error!(
                "USD wheel {} has no inputs:drive connection — drive topology must be authored",
                sdf_path.as_str()
            );
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        };
        let mut wheel_surface = HashMap::from([
            (
                "drive".to_owned(),
                PortSurfacePort::new(p_drive, PortDirection::In),
            ),
            (
                "heading".to_owned(),
                PortSurfacePort::new(p_heading, PortDirection::In),
            ),
            (
                "shaft_speed".to_owned(),
                PortSurfacePort::new(p_speed, PortDirection::Out),
            ),
        ]);
        if let Some(endpoint) = p_local_brake {
            wheel_surface.insert(
                "brake".to_owned(),
                PortSurfacePort::new(endpoint, PortDirection::In),
            );
        }
        if let Some(endpoint) = p_fixed_contact {
            wheel_surface.insert(
                "fixed_contact".to_owned(),
                PortSurfacePort::new(endpoint, PortDirection::Out),
            );
        }
        wheel_surface.insert(
            "bearing_heat".to_owned(),
            PortSurfacePort::new(p_bearing_heat, PortDirection::Out),
        );
        wheel_surface.insert(
            "brake_heat".to_owned(),
            PortSurfacePort::new(p_brake_heat, PortDirection::Out),
        );
        if let Some(endpoint) = p_tire_heat {
            wheel_surface.insert(
                "tire_heat".to_owned(),
                PortSurfacePort::new(endpoint, PortDirection::Out),
            );
        }
        if let Some(endpoint) = p_contact {
            // `contact` also exists in Avian's broad touching-pair surface.
            // Give authored safety policy an unambiguous normal-load sample.
            wheel_surface.insert(
                "loaded_contact".to_owned(),
                PortSurfacePort::new(endpoint, PortDirection::Out),
            );
            wheel_surface.insert(
                "contact".to_owned(),
                PortSurfacePort::new(endpoint, PortDirection::Out),
            );
        }
        commands.entity(entity).try_insert((
            PortSurface::new(wheel_surface),
            lunco_port_core::PortSurfaceReady,
        ));

        // A wheel receives only the scalar signals explicitly authored on its
        // own inputs. A connected `inputs:heading` is the final wheel heading;
        // no vehicle class or wheel index is consulted.
        let physical_body_path = if is_physical {
            let Some(path) = topology.physical_wheel_bodies.get(&prim_path.path) else {
                error!(
                    "USD physical wheel {} has no authored revolute body0 owner — refusing to spawn",
                    sdf_path.as_str()
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            Some(path.as_str())
        } else {
            None
        };
        let Some(body_mount) = wheel_body_mount(
            reader,
            &sdf_path,
            physical_body_path,
            prim_path.stage_handle.id(),
            all_prims,
            q_child_of,
            q_preview_only,
        ) else {
            error!(
                "USD wheel {} has no resolved authored rigid-body owner — refusing to spawn",
                sdf_path.as_str()
            );
            commands.entity(entity).try_insert(UsdSimProcessed);
            return;
        };
        let wheel_order_key = match stable_usd_physics_order_key(stage_source, &prim_path.path) {
            Ok(key) => key,
            Err(reason) => {
                error!(
                    "USD wheel {} has no stable physics identity — refusing to spawn: {}",
                    sdf_path.as_str(),
                    reason
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            }
        };
        if is_physical {
            let Some(authored_collider) = authored_collider else {
                error!(
                    "USD physical wheel {} lost its validated authored collider — refusing to spawn",
                    sdf_path.as_str()
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            let Some(vehicle_path) =
                lunco_usd_sim_authoring::wheel_params::vehicle_context_path(reader, &sdf_path)
            else {
                error!(
                    "USD physical wheel {} has no resolved PhysxVehicleContextAPI owner — refusing to spawn",
                    sdf_path.as_str()
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            let Some(control_entity) = usd_entity_for_path(
                all_prims,
                prim_path.stage_handle.id(),
                vehicle_path.as_str(),
                q_child_of,
                q_preview_only,
            ) else {
                error!(
                    "USD physical wheel {} has no unique vehicle command owner",
                    prim_path.path
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            let continuous_collision =
                match read_authored_bool_strict(reader, &sdf_path, "physxRigidBody:enableCCD") {
                    Ok(value) => value,
                    Err(error) => {
                        lunco_core::trigger_runtime_error(
                            commands,
                            "usd-wheel-ccd-invalid",
                            format!(
                                "{} has malformed physxRigidBody:enableCCD: {error}",
                                prim_path.path
                            ),
                        );
                        commands.entity(entity).try_insert(UsdSimProcessed);
                        return;
                    }
                };
            setup_physical_wheel(
                commands,
                entity,
                joint_entity
                    .expect("physical wheel hinge identity was validated before port creation"),
                prim_path,
                wheel_order_key.0.clone(),
                &existing_tf,
                maybe_mesh,
                maybe_mat,
                maybe_shader_mat,
                mesh_pending,
                shader_bound,
                mounted_visual,
                render_root,
                visual_basis,
                physical_suspension_visuals(
                    reader,
                    prim_path,
                    entity,
                    Transform {
                        translation: existing_tf.translation,
                        rotation: Quat::IDENTITY,
                        scale: existing_tf.scale,
                    },
                    all_prims,
                    q_child_of,
                ),
                &params,
                wheel_mass_properties,
                body_mount,
                p_drive,
                p_speed,
                p_local_brake,
                heat_ports,
                authored_collider,
                native_material,
                continuous_collision,
                control_entity,
            );
        } else {
            // Strict validation (doc 53 §4): a raycast wheel uses an
            // analytical spring-damper and CANNOT function without suspension
            // compliance params. No silent defaults — missing suspension is an
            // asset-composition bug, and we expose it loudly rather than
            // spawning a wheel with fabricated k/c/rest values. Joint/rigid
            // wheels took the `setup_physical_wheel` branch above and are
            // unaffected (§4.2).
            let Some(suspension) = params.suspension else {
                error!(
                    "USD raycast wheel {} has no suspension compliance \
                         (neither authored via physxVehicleSuspension:* nor resolvable \
                         via a PhysxVehicleWheelAttachmentAPI:suspension relationship) \
                         — refusing to spawn. Add a suspension reference to the wheel \
                         prim. See doc 53 §4.",
                    sdf_path.as_str()
                );
                commands.entity(entity).try_insert(UsdSimProcessed);
                return;
            };
            setup_raycast_wheel(
                commands,
                entity,
                prim_path,
                wheel_order_key,
                &existing_tf,
                maybe_mesh,
                maybe_mat,
                maybe_shader_mat,
                mesh_pending,
                shader_bound,
                mounted_visual,
                render_root,
                visual_basis,
                &params,
                &suspension,
                body_mount,
                p_drive,
                p_speed,
                p_heading,
            );
        }
    }

    commands.entity(entity).try_insert(UsdSimProcessed);
}

/// Pure mapping of the `lunco:net:*` override attributes to replication markers,
/// factored out so the policy vocabulary is unit-testable without a USD/avian build.
///
/// Returns `(excluded, opaque)`:
/// - `excluded` ⇒ stamp [`lunco_core_session::NetExcluded`] (skip default replication):
///   `lunco:net:replicate = false` OR `lunco:net:authority = "local"`.
/// - `opaque` ⇒ stamp [`lunco_core_session::NotPredictable`] (never client-predicted):
///   `lunco:net:authority = "opaque"`.
///
/// `server`/`predictable`/absent ⇒ the default (replicated, predictable). See
/// `crates/lunco-networking/USD_REPLICATION_POLICY.md`.
fn net_override_markers(replicate: Option<bool>, authority: Option<&str>) -> (bool, bool) {
    let excluded = replicate == Some(false) || authority == Some("local");
    let opaque = authority == Some("opaque");
    (excluded, opaque)
}

/// Find the ECS entity for one exact composed USD prim path in this stage.
/// Entity identity is supplied by USD instantiation; ownership is never
/// inferred from a prim name or from an incidental Bevy parent.
fn usd_entity_for_path(
    all_prims: &Query<(Entity, &UsdPrimPath, Option<&Transform>)>,
    stage: bevy::asset::AssetId<UsdStageAsset>,
    path: &str,
    q_child_of: &Query<&ChildOf>,
    q_preview_only: &Query<(), With<UsdPreviewOnly>>,
) -> Option<Entity> {
    let mut matches = all_prims
        .iter()
        .filter(|(entity, prim, _)| {
            prim.stage_handle.id() == stage
                && prim.path == path
                && !is_preview_only(*entity, q_child_of, q_preview_only)
        })
        .map(|(entity, _, _)| entity);
    let entity = matches.next()?;
    matches.next().is_none().then_some(entity)
}

/// Resolve the nearest authored rigid body above a raycast wheel. The wheel
/// itself is a reusable rigid-body prim for the physical realization, so the
/// raycast realization starts at its parent and walks the composed topology to
/// the enclosing body.
fn raycast_body_path(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    wheel_path: &SdfPath,
) -> Option<SdfPath> {
    let mut path = wheel_path.parent()?;
    loop {
        if reader.has_api_schema(&path, "PhysicsRigidBodyAPI") {
            return Some(path);
        }
        path = path.parent()?;
    }
}

/// Resolve a wheel's body owner and body-local pose from authored USD
/// topology. A wheel may be nested under a non-body carrier, and a physical
/// wheel's owner is the body named by its authored revolute `body0` relation.
fn wheel_body_mount(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    wheel_path: &SdfPath,
    physical_body_path: Option<&str>,
    stage: bevy::asset::AssetId<UsdStageAsset>,
    all_prims: &Query<(Entity, &UsdPrimPath, Option<&Transform>)>,
    q_child_of: &Query<&ChildOf>,
    q_preview_only: &Query<(), With<UsdPreviewOnly>>,
) -> Option<lunco_mobility::WheelBodyMount> {
    let body_path = if let Some(path) = physical_body_path {
        SdfPath::new(path).ok()?
    } else {
        raycast_body_path(reader, wheel_path)?
    };
    let body = usd_entity_for_path(
        all_prims,
        stage,
        body_path.as_str(),
        q_child_of,
        q_preview_only,
    )?;
    let local = lunco_usd_bevy_stage::transform_in_body_frame(reader, &body_path, wheel_path)?;
    Some(lunco_mobility::WheelBodyMount { body, local })
}

/// Project a standard USD child mass into the reduced raycast realization.
/// The explicit applied API is the authoring contract; no asset name or
/// drivetrain string identifies a contribution. A full physical variant keeps
/// the same prim as its own `PhysicsRigidBodyAPI` and therefore does not fold it.
fn raycast_mass_contribution_from_usd(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    prim: &SdfPath,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    stage_source: &str,
    all_prims: &Query<(Entity, &UsdPrimPath, Option<&Transform>)>,
    q_child_of: &Query<&ChildOf>,
    q_preview_only: &Query<(), With<UsdPreviewOnly>>,
) -> Result<Option<lunco_mobility::RaycastMassContribution>, String> {
    if !reader.has_api_schema(prim, "LunCoMassContributionAPI")
        || reader.has_api_schema(prim, "PhysicsRigidBodyAPI")
    {
        return Ok(None);
    }
    let mass = reader
        .real(prim, "physics:mass")
        .ok_or_else(|| "missing `physics:mass`".to_owned())?;
    let inertia = read_vec3_f64(reader, prim, "physics:diagonalInertia")
        .ok_or_else(|| "missing `physics:diagonalInertia`".to_owned())?;
    let center_of_mass = lunco_usd_avian::mass_center_of_mass_from_usd(reader, prim)?
        .ok_or_else(|| "reduced mass requires explicit `physics:centerOfMass`; geometry-derived COM is not available for this realization".to_owned())?;
    let principal_axes =
        lunco_usd_avian_reader::read_authored_quat(reader, prim, "physics:principalAxes")
            .map_err(|_| "malformed `physics:principalAxes`".to_owned())?
            .unwrap_or(DQuat::IDENTITY);
    if !mass.is_finite()
        || mass <= 0.0
        || !inertia
            .iter()
            .all(|value| value.is_finite() && *value > 0.0)
    {
        return Err(format!(
            "invalid mass properties: mass={mass}, diagonalInertia={inertia:?}"
        ));
    }
    let convention = lunco_usd_bevy_stage::stage_convention(reader)
        .map_err(|reason| format!("invalid stage convention: {reason}"))?;
    let meters_per_unit = convention.length(1.0);
    let mut body_path = prim
        .parent()
        .ok_or_else(|| "mass contribution has no parent body".to_owned())?;
    while !body_path.is_empty() {
        if reader.has_api_schema(&body_path, "PhysicsRigidBodyAPI") {
            break;
        }
        body_path = body_path
            .parent()
            .ok_or_else(|| "no enclosing PhysicsRigidBodyAPI owner".to_owned())?;
    }
    if !reader.has_api_schema(&body_path, "PhysicsRigidBodyAPI") {
        return Err("no enclosing PhysicsRigidBodyAPI owner".into());
    }
    let owner = usd_entity_for_path(
        all_prims,
        stage_id,
        body_path.as_str(),
        q_child_of,
        q_preview_only,
    )
    .ok_or_else(|| format!("owner entity {} is not projected", body_path.as_str()))?;
    let local = lunco_usd_bevy_stage::transform_in_body_frame(reader, &body_path, prim)
        .ok_or_else(|| "cannot resolve local transform".to_owned())?;
    let principal = convention
        .dir_d(DVec3::new(inertia[0], inertia[1], inertia[2]))
        .abs()
        * (meters_per_unit * meters_per_unit);
    let principal_axes = convention.rotation_d(principal_axes);
    lunco_physics::body_mass::checked_mass_properties(
        center_of_mass, mass, principal, principal_axes,
    ).map_err(|reason| format!(
        "{reason}; mass_kg={mass}, center_of_mass_m={center_of_mass:?}, principal_kgm2={principal:?}, principal_axes={principal_axes:?}"
    ))?;
    let order_key = stable_usd_physics_order_key(stage_source, prim.as_str())?;
    Ok(Some(lunco_mobility::RaycastMassContribution {
        owner,
        order_key,
        local,
        mass,
        center_of_mass,
        principal,
        principal_axes,
    }))
}

/// Create the render side of a wheel split, including when its CPU mesh is
/// still pending. The USD entity remains the physics owner; the explicit target
/// lets `lunco-usd-bevy` commit the eventual mesh and material to this child.
fn spawn_wheel_visual(
    commands: &mut Commands,
    entity: Entity,
    prim_path: &UsdPrimPath,
    transform: Transform,
    maybe_mesh: Option<&Mesh3d>,
    maybe_mat: Option<&PbrLook>,
    maybe_shader_mat: Option<&ShaderLook>,
    mesh_pending: bool,
    shader_bound: bool,
) -> Option<Entity> {
    if maybe_mesh.is_none() && !mesh_pending {
        return None;
    }

    let mut visual = commands.spawn((
        Name::new(format!(
            "{}_visual",
            prim_path.path.split('/').next_back().unwrap_or("wheel")
        )),
        transform,
        Visibility::Inherited,
        InheritedVisibility::default(),
        ViewVisibility::default(),
        ChildOf(entity),
    ));
    if let Some(mesh) = maybe_mesh.cloned() {
        visual.try_insert(mesh);
    }
    // `ShaderLook` and `PbrLook` are mutually exclusive render intents. The
    // shader path wins, preserving the composed USD material through the split.
    match maybe_shader_mat.cloned() {
        Some(shader) => {
            visual.try_insert(shader);
        }
        _ => match maybe_mat.cloned() {
            Some(material) => {
                visual.try_insert(material);
            }
            _ => {}
        },
    }
    if shader_bound {
        visual.try_insert(lunco_usd_bevy_scene::UsdVisualShaderBound);
    }

    let visual_entity = visual.id();
    commands
        .entity(entity)
        .try_insert(lunco_usd_bevy_scene::UsdVisualMeshTarget(visual_entity));
    commands
        .entity(entity)
        .remove::<Mesh3d>()
        .remove::<PbrLook>()
        .remove::<ShaderLook>()
        .remove::<lunco_usd_bevy_scene::UsdVisualShaderBound>();
    Some(visual_entity)
}

/// Presentation projection of a physical wheel's generated visual.
///
/// The simulation mounts a wheel's own mesh on a child, which rolls apart from
/// the wheel and carries the geometry basis. The projection of either World
/// mounts an axial primitive that way itself; a presentation World makes the
/// same mount for every other wheel mesh and keeps the basis of the child.
///
/// The mirrored row can arrive before the presentation World has projected the
/// wheel prim. The component therefore records the owed mount, and
/// [`mount_presented_wheel_visuals`] performs it once the prim is projected,
/// as the simulation's own wheel setup waits for projection.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct MirroredWheelVisual(Option<Quat>);

impl MirroredWheelVisual {
    /// The geometry basis of a wheel whose visual is its own generated mesh.
    /// An authored render root is projected with its own authored transform.
    pub fn of(wheel: &PhysicalWheel, _: EntityRef) -> Self {
        Self(wheel.generated_visual.then_some(wheel.geometry_basis))
    }

    /// Record the mount the simulation names, which
    /// [`mount_presented_wheel_visuals`] performs. A mounted mesh stays on its
    /// child when the row goes: the wheel's frame never holds the basis.
    pub fn apply(entity: &mut EntityWorldMut, visual: Option<Self>) {
        match visual {
            Some(visual) => {
                entity.insert(visual);
            }
            None => {
                entity.remove::<Self>();
            }
        }
    }
}

/// Mount each presented wheel's mesh on its geometry-basis child once its prim
/// is projected, or update the basis of a mounted child. A projected prim is
/// projected again after a stale mesh build, so the mount is re-checked then.
pub fn mount_presented_wheel_visuals(
    wheels: Query<
        Entity,
        (
            With<MirroredWheelVisual>,
            With<lunco_usd_bevy_scene::UsdSceneProjected>,
            Or<(
                Added<lunco_usd_bevy_scene::UsdSceneProjected>,
                Changed<MirroredWheelVisual>,
            )>,
        ),
    >,
    mut commands: Commands,
) {
    for entity in &wheels {
        commands.queue(move |world: &mut World| {
            let Ok(mut entity) = world.get_entity_mut(entity) else {
                return;
            };
            mount_wheel_visual(&mut entity);
        });
    }
}

fn mount_wheel_visual(entity: &mut EntityWorldMut) {
    let Some(MirroredWheelVisual(Some(basis))) = entity.get::<MirroredWheelVisual>().cloned()
    else {
        return;
    };
    let mut target = entity
        .get::<lunco_usd_bevy_scene::UsdVisualMeshTarget>()
        .map(|target| target.0);
    // Projecting the prim again despawns its children, the mounted visual
    // included, and requests a new mesh; a target that names no live child is
    // no mount, so the new mesh is split again.
    if let Some(child) = target
        && entity.world_scope(|world| world.get_entity(child).is_err())
    {
        entity.remove::<lunco_usd_bevy_scene::UsdVisualMeshTarget>();
        target = None;
    }
    match target {
        Some(child) => entity.world_scope(|world| {
            if let Some(mut transform) = world.get_mut::<Transform>(child) {
                transform.rotation = basis;
            }
        }),
        None => {
            let Some(prim_path) = entity.get::<UsdPrimPath>().cloned() else {
                error!(
                    "[usd-sim] physical wheel {} has no USD identity; its visual stays unmounted",
                    entity.id()
                );
                return;
            };
            let id = entity.id();
            let mesh = entity.get::<Mesh3d>().cloned();
            let look = entity.get::<PbrLook>().cloned();
            let shader = entity.get::<ShaderLook>().cloned();
            let pending = entity.contains::<UsdSceneGeometryPending>();
            let shader_bound = entity.contains::<lunco_usd_bevy_scene::UsdVisualShaderBound>();
            let mounted = entity.world_scope(|world| {
                let mut commands = world.commands();
                let mounted = spawn_wheel_visual(
                    &mut commands,
                    id,
                    &prim_path,
                    Transform::from_rotation(basis),
                    mesh.as_ref(),
                    look.as_ref(),
                    shader.as_ref(),
                    pending,
                    shader_bound,
                );
                world.flush();
                mounted
            });
            if mounted.is_none() {
                error!(
                    "[usd-sim] projected wheel {} has no generated mesh to mount on its geometry basis",
                    prim_path.path
                );
                return;
            }
        }
    }
}

/// Presentation projection of a raycast wheel.
///
/// A raycast wheel has no body, so its roll, steering and suspension travel
/// reach a presentation World as [`lunco_physics::PhysicsWheelAxle`] rows of
/// the simulation snapshot. That World poses the children of its own projected
/// wheel from them, as the simulation does.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct MirroredRaycastWheelVisual {
    rig: WheelPartRig,
    mount_basis: Option<Quat>,
}

impl MirroredRaycastWheelVisual {
    /// The simulation's projection of one raycast wheel.
    pub fn of(wheel: &WheelRaycast, entity: EntityRef) -> Self {
        Self {
            rig: WheelPartRig {
                axle_axis: wheel.axle_axis,
                rest_length: entity
                    .get::<Suspension>()
                    .map_or(0.0, |suspension| suspension.rest_length),
                wheel_radius: wheel.wheel_radius,
            },
            mount_basis: wheel.visual_mount_basis,
        }
    }

    pub fn apply(entity: &mut EntityWorldMut, visual: Option<Self>) {
        match visual {
            Some(visual) => {
                MirroredWheelVisual::apply(entity, Some(MirroredWheelVisual(visual.mount_basis)));
                entity.insert((visual.rig, visual));
            }
            None => {
                MirroredWheelVisual::apply(entity, None);
                entity.remove::<(WheelPartRig, Self)>();
            }
        }
    }
}

/// Steer presented raycast wheels from the axle state of the latest snapshot.
/// [`lunco_mobility::wheel_axle::pose_wheel_parts`] poses their children.
pub fn steer_presented_raycast_wheels(
    mut wheels: Query<
        (&lunco_physics::PhysicsWheelAxle, &mut Transform),
        (
            With<MirroredRaycastWheelVisual>,
            Or<(
                Changed<lunco_physics::PhysicsWheelAxle>,
                Added<MirroredRaycastWheelVisual>,
                Added<lunco_usd_bevy_scene::UsdSceneProjected>,
            )>,
        ),
    >,
) {
    for (axle, mut probe) in &mut wheels {
        let heading = axle.heading.as_quat();
        if probe.rotation != heading {
            probe.rotation = heading;
        }
    }
}

/// Sets up a raycast wheel with entity splitting for correct raycasting.
///
/// The probe retains its mechanical frame; its children own suspension
/// displacement and axle roll as `WheelPart`s.
fn setup_raycast_wheel(
    commands: &mut Commands,
    entity: Entity,
    prim_path: &UsdPrimPath,
    order_key: lunco_physics::PhysicsOrderKey,
    existing_tf: &Transform,
    maybe_mesh: Option<&Mesh3d>,
    maybe_mat: Option<&PbrLook>,
    maybe_shader_mat: Option<&ShaderLook>,
    mesh_pending: bool,
    shader_bound: bool,
    mounted_visual: Option<Entity>,
    render_root: Option<Entity>,
    visual_basis: Quat,
    params: &WheelParams,
    susp: &SuspensionParams,
    body_mount: lunco_mobility::WheelBodyMount,
    p_drive: Entity,
    p_speed: Entity,
    p_heading: Entity,
) {
    info!("Setting up RAYCAST wheel {}", prim_path.path);

    let mut wheel = params.to_wheel_raycast(p_drive, p_speed, p_heading);

    // The probe pose and the visual roll have separate owners. An authored
    // render root is centered on this axle; primitive geometry uses its mesh
    // child.
    if render_root.is_none() {
        wheel.visual_mount_basis = Some(visual_basis);
        if mounted_visual.is_none() {
            spawn_wheel_visual(
                commands,
                entity,
                prim_path,
                Transform {
                    translation: Vec3::ZERO,
                    rotation: visual_basis,
                    scale: existing_tf.scale,
                },
                maybe_mesh,
                maybe_mat,
                maybe_shader_mat,
                mesh_pending,
                shader_bound,
            );
        }
    }
    let rig = WheelPartRig {
        axle_axis: wheel.axle_axis,
        rest_length: susp.rest_length,
        wheel_radius: wheel.wheel_radius,
    };

    // Physics entity: identity rotation, position preserved
    let wheel_tf = Transform {
        translation: existing_tf.translation,
        rotation: Quat::IDENTITY,
        scale: existing_tf.scale,
    };

    // Build the RayCaster with the non-physical layer mask. The mobility owner
    // projects the complete joint-connected assembly into the exclusion set
    // after Avian's runtime joint graph is available; setup cannot infer that
    // topology from one ChildOf edge.
    // THE RAY MEASURES FROM THE STRUT TOP, NOT FROM THE PRIM. The wheel prim is the AXLE —
    // the same point the `physical` realization puts its wheel body at — so casting
    // from the prim itself would hang the hub a whole `rest_length` below the mount
    // and the two realizations would not share a ride height. `strut_offset` derives
    // the strut's rest extent (`rest_length − radius`) from the authored suspension,
    // which is what the drivetrain overlay used to fake with a 0.5 m difference in
    // the authored mount. A strut top below the hub cannot find a surface that the
    // tire has penetrated, so `suspension_ray_origin` then starts the ray at the hub.
    let mut ray_caster = RayCaster::new(
        DVec3::new(
            0.0,
            lunco_mobility::suspension_ray_origin(susp.rest_length, params.radius),
            0.0,
        ),
        Dir3::NEG_Y,
    )
    // Suspension has no use for contacts beyond its authored travel. Avian's
    // default is an infinite ray, which makes an airborne/out-of-world wheel
    // traverse the entire collider tree every physics tick. The suspension
    // solver consumes only the nearest contact, so one bounded hit is the
    // complete physical query and keeps its cost independent of world extent.
    .with_max_distance(lunco_mobility::suspension_ray_max_distance(
        lunco_mobility::suspension_ray_lead_in(susp.rest_length, params.radius) + susp.rest_length,
    ) as f32)
    .with_max_hits(1);
    // Mask out the non-physical layers so suspension rays ignore trigger-zone
    // sensors (else the wheels ride up on an invisible waypoint sphere) and
    // celestial body spheres (a planet-sized collider that CONTAINS the scene
    // returns distance 0 — see `NON_PHYSICAL_QUERY_LAYERS`).
    let filter = avian3d::prelude::SpatialQueryFilter::from_mask(avian3d::prelude::LayerMask(
        !lunco_core::NON_PHYSICAL_QUERY_LAYERS,
    ));
    ray_caster = ray_caster.with_query_filter(filter);

    // avian's `update_ray_caster_positions` derives the ray's global origin from
    // the entity's own `Position`/`Rotation` when present, and ONLY falls back to
    // its `GlobalTransform` when they're absent. Without them the wheel casts from
    // its big_space RENDER-frame `GlobalTransform` (origin-relative, ≈ −53 m at a
    // 1945 m site) while the terrain collider lives in the grid-ABSOLUTE physics
    // frame (≈ +1945 m) — a ~2 km divergence that makes the ray miss the ground,
    // so `last_normal_force` stays 0 and `apply_wheel_drive` bails on its
    // `normal_force < 1.0` gate: the rover rests on its chassis collider but never
    // drives. Near the origin (flat sandbox) the two frames coincide and it works,
    // which is exactly the sandbox-vs-moonbase split. Carrying explicit
    // `Position`/`Rotation` (kept grid-absolute by `sync_raycast_wheel_physics_pose`
    // in `lunco-mobility`) makes the ray originate in the physics frame everywhere.
    // The wheel has no `RigidBody`/`Collider`, so avian's `position_to_transform`
    // never writes them back and the big_space bridge (BridgeShadow-gated) ignores
    // it — the mobility sync is the sole writer.
    commands.entity(entity).try_insert((
        wheel,
        rig,
        order_key,
        body_mount,
        Suspension {
            rest_length: susp.rest_length,
            travel_distance: susp.travel_distance,
            spring_k: susp.spring_k,
            damping_c: susp.damping_c,
            local_axis: DVec3::Y,
        },
        ray_caster,
        RayHits::default(),
        wheel_tf,
        avian3d::prelude::Position::default(),
        avian3d::prelude::Rotation::default(),
    ));
    // Remove any physics components added by the Avian plugin
    // (raycast wheels are not physical rigid bodies)
    commands
        .entity(entity)
        .remove::<Collider>()
        .remove::<RigidBody>()
        .remove::<Mass>();
}

/// Finds suspension visuals that USD authored below a wheel. Physical wheels
/// spin as rigid bodies, so these visuals must be moved to the wheel's carrier
/// before the wheel body is allowed to rotate. Their local transforms are
/// converted from wheel-local to carrier-local while preserving the authored
/// composed stage hierarchy.
fn physical_suspension_visuals(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    wheel_path: &UsdPrimPath,
    wheel_entity: Entity,
    wheel_tf: Transform,
    all_prims: &Query<(Entity, &UsdPrimPath, Option<&Transform>)>,
    q_child_of: &Query<&ChildOf>,
) -> Vec<(Entity, Transform)> {
    let mut visuals = Vec::new();
    for (child, child_path, maybe_child_tf) in all_prims.iter() {
        if child == wheel_entity || child_path.stage_handle != wheel_path.stage_handle {
            continue;
        }
        let Ok(child_of) = q_child_of.get(child) else {
            continue;
        };
        if child_of.parent() != wheel_entity {
            continue;
        }
        let Ok(sdf_child_path) = SdfPath::new(&child_path.path) else {
            continue;
        };
        if !reader.has_api_schema(&sdf_child_path, "LunCoSuspensionVisualAPI") {
            continue;
        }
        let Some(role) = reader.text(&sdf_child_path, "lunco:suspensionVisual:role") else {
            continue;
        };
        if !matches!(role.as_str(), "casing" | "piston" | "spring") {
            continue;
        }
        let Some(child_tf) = maybe_child_tf.copied() else {
            continue;
        };
        visuals.push((child, wheel_tf.mul_transform(child_tf)));
    }
    visuals
}

/// Project a physical wheel body and bind its Modelica effort/motion ports to
/// the authored USD hinge. The standard joint projector owns both joint frames,
/// limits, native construction, collision filtering and admission.
fn setup_physical_wheel(
    commands: &mut Commands,
    entity: Entity,
    joint_entity: Entity,
    prim_path: &UsdPrimPath,
    order_key: String,
    existing_tf: &Transform,
    maybe_mesh: Option<&Mesh3d>,
    maybe_mat: Option<&PbrLook>,
    maybe_shader_mat: Option<&ShaderLook>,
    mesh_pending: bool,
    shader_bound: bool,
    mounted_visual: Option<Entity>,
    render_root: Option<Entity>,
    visual_basis: Quat,
    suspension_visuals: Vec<(Entity, Transform)>,
    params: &WheelParams,
    mass_properties: (avian3d::prelude::Mass, avian3d::prelude::AngularInertia),
    body_mount: lunco_mobility::WheelBodyMount,
    p_drive: Entity,
    p_speed: Entity,
    p_local_brake: Option<Entity>,
    heat_ports: lunco_mobility::WheelHeatPorts,
    authored_collider: Collider,
    native_material: Option<lunco_usd_avian::material::PhysicsMaterial>,
    continuous_collision: Option<bool>,
    control_entity: Entity,
) {
    info!("Setting up PHYSICAL wheel {}", prim_path.path);
    let radius = params.radius as f32;

    // The projection keeps a wheel prim's frame free of its geometry basis, so
    // the authored pose is the body pose.
    let axle_local = params.axle_axis.normalize_or_zero();
    let wheel_axis_rot = Quat::from_rotation_arc(Vec3::Y, axle_local.as_vec3());
    let wheel_tf = Transform {
        translation: existing_tf.translation,
        rotation: existing_tf.rotation,
        scale: existing_tf.scale,
    };

    // The specialized wheel owns the rigid-body realization, but the
    // collision shape remains the one authored on the USD wheel prim. Avian
    // receives this projection from `lunco-usd-avian`; dynamics parameters never
    // become an implicit collision fallback.
    let collider = authored_collider;
    // Visual mesh child id, captured so the client-proxy animator
    // (`animate_proxy_physical_wheels`) can author its rotation directly.
    let visual_id = match render_root.or(mounted_visual) {
        Some(visual) => Some(visual),
        None => spawn_wheel_visual(
            commands,
            entity,
            prim_path,
            Transform::from_rotation(visual_basis),
            maybe_mesh,
            maybe_mat,
            maybe_shader_mat,
            mesh_pending,
            shader_bound,
        ),
    };

    commands
        .entity(entity)
        .remove::<WheelRaycast>()
        .remove::<WheelPartRig>()
        .remove::<RayCaster>()
        .remove::<RayHits>();

    commands.entity(entity).try_insert((
        (
            PhysicalWheel {
                visual_entity: visual_id,
                wheel_radius: radius,
                wheel_width: params.width as f32,
                axis_rot: wheel_axis_rot,
                geometry_basis: visual_basis,
                generated_visual: render_root.is_none(),
                spin_angle: 0.0,
            },
            lunco_physics::PhysicsOrderKey(order_key),
            body_mount,
        ),
        // Rebuild the vehicle support contract after replacing its raycast
        // wheel with this collider-backed realization.
        lunco_mobility::RaycastSupportGeometryDirty,
        // The standard wheel mass is a body mass, independent of the authored
        // collision shape. `NoAutoMass` prevents child/shape changes from
        // silently replacing the USD value during Avian recomputation.
        mass_properties.0,
        avian3d::prelude::NoAutoMass,
        // Publish the complete authored wheel inertia before the rigid-body
        // observer runs, so Avian never derives a transient tensor from the
        // collision shape.
        mass_properties.1,
        avian3d::prelude::NoAutoAngularInertia,
        RigidBody::Kinematic,
        ShouldBeDynamic,
        collider,
        lunco_usd_avian_contracts::UsdColliderSource(prim_path.path.clone()),
        Friction::new(params.friction_mu as f32),
        // Bearing drag belongs to the relative axle/housing coordinate in
        // JointTorqueActuator. World-axis damping would also resist steering
        // and chassis rotation and could not supply the same thermal work.
        AngularDamping(0.0),
        wheel_tf,
    ));

    commands
        .entity(entity)
        .try_insert(lunco_physics::continuous_collision_components(
            continuous_collision,
        ));

    let carrier = body_mount.body;
    for (visual, transform) in suspension_visuals {
        commands
            .entity(visual)
            .try_insert((transform, ChildOf(carrier)));
    }
    let mut coupling = JointTorqueActuator::new(
        p_drive,
        p_speed,
        control_entity,
        lunco_physics::joint::JointCoordinateSign::Negative,
    )
    .expect("newly spawned wheel endpoints are distinct");
    coupling.brake_torque = params.brake_torque_max;
    coupling.brake_input = p_local_brake;
    coupling.bearing_damping = params.bearing_damping;
    coupling.bearing_heat_port = Some(heat_ports.bearing);
    coupling.brake_heat_port = Some(heat_ports.brake);
    coupling.rotational_inertia = params.axle_inertia();
    commands.entity(joint_entity).try_insert(coupling);

    // A bound USD physics material owns rigid contact, including tangential
    // friction. Install a slip-force layer only for the vehicle-tire realization
    // without such a material, so the same contact is never solved twice.
    if let Some(material) = native_material {
        commands
            .entity(entity)
            .remove::<(SharedTireContact, JointedWheelTire)>();
        lunco_usd_avian::insert_physics_material(commands, entity, Some(material));
    } else {
        commands.entity(entity).try_insert((
            SharedTireContact,
            params.jointed_tire(
                joint_entity,
                VehicleFrame::forward(GridRot(body_mount.local.rotation)),
            ),
        ));
    }

    // The wheel's `WheelBodyMount` is the canonical physics ownership boundary.
    // `ChildOf` remains the authored transform/despawn hierarchy; it is not used
    // to infer which body receives wheel torque, suspension, or mass.
}

/// The wheel's authored collision shape on its geometry basis, distinct from
/// the wheel's mechanical axle frame.
pub(crate) fn authored_wheel_collider(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
) -> Result<Collider, lunco_usd_avian_reader::collider::ColliderProjectionError> {
    let collider = lunco_usd_avian_reader::collider::authored_collider_from_usd(reader, path)?;
    let basis = lunco_usd_bevy_scene::read_geometry_orientation(reader, path).ok_or_else(|| {
        lunco_usd_avian_reader::collider::ColliderProjectionError::Backend {
            prim: path.to_string(),
            detail: "invalid authored geometry orientation or stage convention".to_owned(),
        }
    })?;
    Ok(lunco_usd_avian_reader::collider::oriented_collider(
        collider, basis,
    ))
}

#[cfg(test)]
mod physical_wheel_geometry_tests {
    use super::*;

    #[test]
    fn wheel_collider_axis_is_a_unit_native_double_rotation() {
        for axis in [
            DVec3::X,
            DVec3::Y,
            DVec3::Z,
            DVec3::new(0.2, 0.4, 0.8).normalize(),
        ] {
            let collider = lunco_usd_avian_reader::collider::oriented_collider(
                Collider::cylinder(0.34, 0.25),
                DQuat::from_rotation_arc(DVec3::Y, axis),
            );
            let rotation = collider
                .shape_scaled()
                .as_compound()
                .map_or(DQuat::IDENTITY, |shape| shape.shapes()[0].0.rotation);
            assert!((rotation.length_squared() - 1.0).abs() < 1e-14);
            assert!((rotation * DVec3::Y - axis).length() < 1e-14);

            let vertices = [
                DVec3::new(-0.125, -0.34, -0.34),
                DVec3::new(0.125, -0.34, 0.34),
                DVec3::new(-0.125, 0.34, 0.34),
                DVec3::new(0.125, 0.34, -0.34),
            ];
            let mesh = Collider::convex_hull(&vertices).unwrap();
            let bounds = mesh.shape_scaled().compute_local_aabb();
            let oriented =
                lunco_usd_avian_reader::collider::oriented_collider(mesh, DQuat::IDENTITY);
            assert_eq!(oriented.shape_scaled().compute_local_aabb(), bounds);
        }
    }
}

/// World pose of a proxy wheel: the pose of the body that carries it composed
/// with the wheel's authored pose in that body's frame. Returns
/// `(position, rotation)`; the rotation is normalized.
fn proxy_wheel_pose(
    carrier_pos: DVec3,
    carrier_rot: DQuat,
    mount: &lunco_core::DTransform,
) -> (DVec3, DQuat) {
    let pos = carrier_pos + carrier_rot * mount.translation;
    let rot = (carrier_rot * mount.rotation).normalize();
    (pos, rot)
}

/// Rolling rate (rad/s, positive for forward travel) of a followed wheel whose
/// hub is at `hub`, from the motion of the vehicle's chassis that the host
/// sent.
fn proxy_wheel_roll_rate(
    motion: &lunco_core_session::ReplicatedChassisMotion,
    (chassis_pos, chassis_rot, chassis_com): (&Position, &Rotation, &ComputedCenterOfMass),
    hub: DVec3,
    wheel_rot: DQuat,
    radius: f64,
) -> Option<f64> {
    let hub_vel = body_point_velocity(
        motion.lin,
        motion.ang,
        GridPos(hub),
        GridPos(chassis_pos.0),
        GridRot(chassis_rot.0.as_dquat()),
        chassis_com.0.as_dvec3(),
    );
    wheel_roll_rate(hub_vel, VehicleFrame::forward(GridRot(wheel_rot)), radius)
}

/// Angular velocity, relative to the body that carries it, of a wheel that
/// rolls at `roll_rate` (rad/s, positive for forward travel): about `axle`, in
/// the sense that moves the top of the wheel forward. Zero for an axle that
/// lies in the plane of `up` and `forward`, about which nothing can roll.
fn rolling_spin(axle: DVec3, forward: DVec3, up: DVec3, roll_rate: f64) -> DVec3 {
    let sense = axle.dot(up.cross(forward));
    if sense == 0.0 {
        DVec3::ZERO
    } else {
        axle * (roll_rate * sense.signum())
    }
}

/// Client-only: place a followed vehicle's wheels on the bodies that carry them.
///
/// The host does not replicate a wheel body. It replicates the link the wheel
/// is mounted on (a suspension slider, a knuckle, or the chassis itself), and
/// the wheel's pose in that link's frame is authored ([`WheelBodyMount`]). The
/// wheel is therefore a kinematic follower of its carrier: it travels with the
/// suspension and turns with the steering, and its collider is where the host's
/// wheel is. The displayed roll about the axle is
/// `animate_proxy_physical_wheels`'.
///
/// The wheel also gets its own velocity. Its linear velocity is the carrier's
/// at the hub, so the solver's step moves it along with its carrier instead of
/// leaving it one step behind. Its angular velocity is the carrier's plus the
/// roll the host's chassis motion gives, so a client that takes the vehicle
/// over starts with wheels that already turn at the ground's speed. Before
/// the host has sent a chassis motion, the wheel only turns with its carrier.
///
/// Runs only on a **client**, only for wheels of a vehicle whose chassis and
/// carrier are kinematic; the host and the vehicle this client simulates run
/// the wheel as a jointed dynamic body. A kinematic body's pose is not derived
/// from its parent, so it is placed on every step.
///
/// [`WheelBodyMount`]: lunco_mobility::WheelBodyMount
fn reconstruct_proxy_wheels(
    // Optional: with no network context (standalone / a minimal test harness that
    // ticks the fixed schedule without the full core plugin) there are no
    // replicated proxies to reconstruct, so no-op instead of panicking on a missing
    // resource. Only `NetworkRole::Client` does work here anyway.
    role: Option<Res<lunco_core_session::NetworkRole>>,
    q_chassis: Query<
        (
            &RigidBody,
            &Position,
            &Rotation,
            &ComputedCenterOfMass,
            Option<&lunco_core_session::ReplicatedChassisMotion>,
        ),
        (With<lunco_core::MobilityRoot>, Without<PhysicalWheel>),
    >,
    q_bodies: Query<
        (
            &RigidBody,
            &Position,
            &Rotation,
            &LinearVelocity,
            &AngularVelocity,
            &ComputedCenterOfMass,
        ),
        Without<PhysicalWheel>,
    >,
    mut q_wheels: Query<
        (
            Entity,
            &PhysicalWheel,
            &lunco_mobility::WheelBodyMount,
            &RigidBody,
            &mut Position,
            &mut Rotation,
            &mut LinearVelocity,
            &mut AngularVelocity,
        ),
        Without<lunco_core_session::OwnedLocally>,
    >,
    q_parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    let Some(role) = role else { return };
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for (e, wheel, mount, rb, mut pos, mut rot, mut lin, mut ang) in q_wheels.iter_mut() {
        let Ok((carrier_rb, carrier_pos, carrier_rot, carrier_lin, carrier_ang, carrier_com)) =
            q_bodies.get(mount.body)
        else {
            continue;
        };
        if !matches!(carrier_rb, RigidBody::Kinematic) {
            continue; // host / owned rover — real local wheel physics
        }
        let mut cursor = mount.body;
        let root = loop {
            if let Ok(root) = q_chassis.get(cursor) {
                break Some(root);
            }
            let Some(parent) = q_parents.get(cursor).ok().map(ChildOf::parent) else {
                break None;
            };
            cursor = parent;
        };
        let Some((chassis_rb, chassis_pos, chassis_rot, chassis_com, motion)) = root else {
            continue;
        };
        if !matches!(chassis_rb, RigidBody::Kinematic) {
            continue;
        }
        if !matches!(rb, RigidBody::Kinematic) {
            commands.entity(e).try_insert(RigidBody::Kinematic);
        }
        let (p, q) = proxy_wheel_pose(carrier_pos.0, carrier_rot.0.as_dquat(), &mount.local);
        pos.0 = p;
        rot.0 = q.as_quat();
        let carrier_centre = carrier_pos.0 + carrier_rot.0.as_dquat() * carrier_com.0.as_dvec3();
        let carrier_turn = carrier_ang.0.as_dvec3();
        lin.0 = (carrier_lin.0.as_dvec3() + carrier_turn.cross(p - carrier_centre)).as_vec3();
        let roll = motion
            .and_then(|motion| {
                proxy_wheel_roll_rate(
                    motion,
                    (chassis_pos, chassis_rot, chassis_com),
                    p,
                    q,
                    f64::from(wheel.wheel_radius),
                )
            })
            .map_or(DVec3::ZERO, |rate| {
                rolling_spin(
                    q * wheel.axis_rot.as_dquat() * DVec3::Y,
                    VehicleFrame::forward(GridRot(q)),
                    chassis_rot.0.as_dquat() * DVec3::Y,
                    rate,
                )
            });
        ang.0 = (carrier_turn + roll).as_vec3();
    }
}

/// Spin a joint-wheel's visual on a replicated proxy when the wheel body itself
/// is not per-link replicated.
///
/// With full articulated per-link replication
/// (wheels carry `NetReplicate`, applied by `apply_net_replication`) the wheel **body** carries
/// the host's true world rotation and the visual child (`ChildOf(wheel)`) inherits
/// it — so this system would *double-apply* spin. It therefore skips
/// `With<NetReplicate>` wheels (`Without<NetReplicate>` below) and only animates any
/// wheel that lacks per-link replication.
///
/// On a client proxy the chassis is kinematic and the motor is held at zero, so
/// the visual roll is derived from the authoritative [`ReplicatedChassisMotion`]
/// and the wheel's place on the body that carries it.
///
/// Guarded to a **kinematic** chassis so it is a no-op on the host/owned rover and
/// never fights the joint-driven body there.
fn animate_proxy_physical_wheels(
    // `Without<NetReplicate>`: replicated
    // wheels carry their own spin via the body's world rotation, so skip them (see docstring).
    mut q_wheels: Query<
        (
            &mut PhysicalWheel,
            &Rotation,
            &lunco_mobility::WheelBodyMount,
        ),
        Without<lunco_core_session::NetReplicate>,
    >,
    q_chassis: Query<
        (
            &RigidBody,
            &Position,
            &Rotation,
            &ComputedCenterOfMass,
            Option<&lunco_core_session::ReplicatedChassisMotion>,
        ),
        (With<lunco_core::MobilityRoot>, Without<PhysicalWheel>),
    >,
    q_bodies: Query<(&RigidBody, &Position, &Rotation), Without<PhysicalWheel>>,
    q_parents: Query<&ChildOf>,
    mut q_visual: Query<&mut Transform, Without<PhysicalWheel>>,
    time: Res<Time>,
) {
    use std::f64::consts::TAU;
    // Sign mapping rolling speed → roll about the axle so the contact patch
    // tracks the ground (matches the host's solved torque-driven body spin). Mirrors
    // the negative joint-coordinate sign used by `JointTorqueActuator`.
    const ROLL_SIGN: f64 = -1.0;

    let dt = time.delta_secs_f64();
    if dt <= 0.0 {
        return;
    }

    for (mut wheel, wheel_rot, mount) in q_wheels.iter_mut() {
        let Ok((carrier_rb, carrier_pos, carrier_rot)) = q_bodies.get(mount.body) else {
            continue;
        };
        if !matches!(carrier_rb, RigidBody::Kinematic) {
            continue;
        }
        let mut cursor = mount.body;
        let root = loop {
            if let Ok(root) = q_chassis.get(cursor) {
                break Some(root);
            }
            let Some(parent) = q_parents.get(cursor).ok().map(ChildOf::parent) else {
                break None;
            };
            cursor = parent;
        };
        let Some((_body, pos, rot, center_of_mass, motion)) = root else {
            continue;
        };
        // Chassis velocity arrives via the delivered hint (the proxy's avian
        // velocity is force-zeroed). Ground speed of the hub along the wheel's
        // forward axis → rolling rate ω = v_long / r.
        let Some(motion) = motion else {
            // A proxy without a delivered chassis-motion sample has no
            // authoritative rolling input. Leave its visual state untouched
            // until the replication boundary supplies one; inventing a zero
            // velocity here masks a broken transport and can make a stopped
            // wheel look like a valid simulation state.
            continue;
        };
        // The hub in the Avian cell-local frame, where `reconstruct_proxy_wheels`
        // places the wheel body. The chassis velocity is the host's: ground
        // speed of the hub along the wheel's forward axis gives the rolling rate.
        let (hub_pos, _) = proxy_wheel_pose(carrier_pos.0, carrier_rot.0.as_dquat(), &mount.local);
        let Some(w) = proxy_wheel_roll_rate(
            motion,
            (pos, rot, center_of_mass),
            hub_pos,
            wheel_rot.0.as_dquat(),
            f64::from(wheel.wheel_radius),
        ) else {
            continue;
        };

        let angle = (wheel.spin_angle as f64 + ROLL_SIGN * w * dt).rem_euclid(TAU);
        wheel.spin_angle = angle as f32;

        if let Some(visual_entity) = wheel.visual_entity {
            if let Ok(mut visual_tf) = q_visual.get_mut(visual_entity) {
                // Roll about the mechanical axle, then apply the geometry's
                // own basis. Authored mesh points require no primitive basis.
                let axle = (wheel.axis_rot * Vec3::Y).normalize();
                let rotation = (Quat::from_axis_angle(axle, wheel.spin_angle)
                    * wheel.geometry_basis)
                    .normalize();
                if visual_tf.rotation != rotation {
                    visual_tf.rotation = rotation;
                }
            }
        }
    }
}

/// Allow a live prim to be projected again after its composed simulation
/// schemas change.
///
/// A runtime reference can initially arrive as a typeless visual root while
/// its referenced layer closure is still loading.  The sim projector marks
/// that root processed, so a later schema resync must clear the marker before
/// the normal projection pass can publish its authored control surface,
/// wheel wiring, or other simulation components.
fn invalidate_usd_sim_projection(world: &mut World, entity: Entity) -> bool {
    if world.get::<lunco_core::MobilityRoot>(entity).is_some() {
        return false;
    }
    if world.get::<UsdSimProcessed>(entity).is_none() {
        return false;
    }
    let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
        return false;
    };
    entity_mut.remove::<UsdSimProcessed>();
    true
}

fn install_authored_sun_projection(app: &mut App) {
    app.init_scene_resource::<AuthoredSunProjection>()
        .add_systems(
            PostUpdate,
            project_authored_sun_state
                .after(lunco_usd_bevy_scene::UsdAnimationSampleSet)
                .before(lunco_environment::project_environment_sun_to_light),
        )
        .add_systems(
            FixedUpdate,
            step_site_sun_direction
                .in_set(lunco_usd_sim_celestial::SiteSunSet)
                .before(lunco_environment::EnvironmentSet::Compute),
        );
}

/// Avoids marking `EnvironmentDirections` changed on every update when the
/// celestial source already owns the sun direction.
fn clear_authored_sun_direction_if_present(
    directions: &mut ResMut<lunco_environment::EnvironmentDirections>,
) {
    if directions
        .get_named(lunco_environment::SUN_DIRECTION_SOURCE)
        .is_some()
    {
        directions.set_named(lunco_environment::SUN_DIRECTION_SOURCE, None);
    }
}

/// Last admitted source values are distinct from live lighting controls. Only a
/// changed authored channel replaces its corresponding live value.
#[derive(Resource, Default)]
struct AuthoredSunProjection {
    source: Option<Entity>,
    parent: Option<Entity>,
    local_sample: Option<AuthoredSunTransformSample>,
    direction: Option<lunco_environment::FramedDirection>,
    /// The ephemeris, not the light's transform, gave `direction`.
    aimed_by_site: bool,
    /// Why a dated, placed scene has no ephemeris Sun, as last reported.
    site_fault: Option<String>,
    lux: Option<f32>,
}

impl SceneResource for AuthoredSunProjection {}

impl AuthoredSunProjection {
    fn publish_direction(
        &mut self,
        directions: &mut ResMut<lunco_environment::EnvironmentDirections>,
        direction: Option<lunco_environment::FramedDirection>,
    ) {
        if self.direction != direction {
            directions.set_named(lunco_environment::SUN_DIRECTION_SOURCE, direction);
            self.direction = direction;
        }
    }
}

/// The ray of a Sun light whose direction is given in `frame`. The ray carries
/// the disc its light authored (UsdLux `inputs:angle`).
fn sun_ray(
    direction: DVec3,
    frame: Entity,
    emitter: Entity,
    angular_diameter: Option<&lunco_core::SunAngularDiameter>,
) -> Option<lunco_environment::FramedDirection> {
    let direction = lunco_spatial::coords::UnitDirection3::normalized(direction)?;
    let diameter_deg = lunco_environment::authored_angular_diameter_deg(angular_diameter)?;
    Some(lunco_environment::FramedDirection {
        frame,
        direction,
        angular_radius: f64::from(diameter_deg).to_radians() * 0.5,
        emitter,
    })
}

/// Aim the Sun of a dated, placed scene for the step being run. The active
/// physics frame of a scene without celestial bodies has the site's axes.
fn step_site_sun_direction(
    site_sun: lunco_usd_sim_celestial::SiteSun,
    directions: Option<ResMut<lunco_environment::EnvironmentDirections>>,
    mut projection: ResMut<AuthoredSunProjection>,
    active_frame: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    scene_mount: Option<Res<lunco_core::SceneMountState>>,
    lights: Query<
        Option<&lunco_core::SunAngularDiameter>,
        With<lunco_environment::solar::AuthoredDirectionalLight>,
    >,
) {
    let (Some(mut directions), Some(frame), Some(root), Some(light)) = (
        directions,
        active_frame,
        scene_mount.as_deref().and_then(|s| s.active_root()),
        projection.source,
    ) else {
        return;
    };
    let Ok(angular_diameter) = lights.get(light) else {
        return;
    };
    if let lunco_usd_sim_celestial::SiteSunSample::Direction(direction) = site_sun.sample(root) {
        projection.aimed_by_site = true;
        let ray = sun_ray(direction, frame.0, light, angular_diameter);
        projection.publish_direction(&mut directions, ray);
    }
}

struct AuthoredSunTransformSample {
    generation: u64,
    time: f64,
    plan: Arc<UsdStageProjectionPlan>,
    rotation: Option<(DQuat, bool)>,
}

#[derive(SystemParam)]
struct AuthoredSunSource<'w, 's> {
    stages: Option<Res<'w, Assets<UsdStageAsset>>>,
    canonical: Option<NonSend<'w, CanonicalStages>>,
    lights: Query<
        'w,
        's,
        (
            &'static UsdPrimPath,
            Ref<'static, lunco_environment::solar::AuthoredDirectionalLight>,
            Option<&'static lunco_core::SunAngularDiameter>,
            Option<&'static lunco_usd_bevy_scene::UsdAnimated>,
            Has<lunco_usd_bevy_scene::UsdAnimatedTransform>,
            &'static ChildOf,
        ),
    >,
}

fn project_authored_sun_state(
    mut commands: Commands,
    sun_state: Option<ResMut<lunco_environment::SunState>>,
    directions: Option<ResMut<lunco_environment::EnvironmentDirections>>,
    mut projection: ResMut<AuthoredSunProjection>,
    active_frame: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    scene_mount: Option<Res<lunco_core::SceneMountState>>,
    mounted_lights: lunco_environment::solar::MountedDirectionalLights,
    source: AuthoredSunSource,
    site_sun: lunco_usd_sim_celestial::SiteSun,
    poses: lunco_physics::SimulationPoseQuery,
    classifications: Query<
        &lunco_environment::CelestialSourceClassification,
        With<lunco_usd_sim_celestial::CelestialProjected>,
    >,
    q_parents: Query<&ChildOf>,
    changed_spatial: Query<
        (),
        Or<(
            Changed<Transform>,
            Changed<Grid>,
            Changed<CellCoord>,
            Changed<ChildOf>,
            Changed<Position>,
            Changed<Rotation>,
            Changed<lunco_physics::PrescribedSimulationPose>,
        )>,
    >,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    use lunco_usd_sim_celestial::SiteSunSample;

    let (Some(mut sun), Some(mut directions), Some(root)) = (
        sun_state,
        directions,
        scene_mount.as_deref().and_then(|s| s.active_root()),
    ) else {
        return;
    };
    let Ok(classification) = classifications.get(root) else {
        return;
    };
    let light = (!classification.has_source)
        .then(|| mounted_lights.sun().ok())
        .flatten();
    if light != projection.source {
        if projection.lux.is_some()
            && (!classification.has_source || projection.lux == sun.irradiance_lux)
        {
            sun.publish(None);
        }
        if projection.direction.is_some() {
            clear_authored_sun_direction_if_present(&mut directions);
        }
        *projection = AuthoredSunProjection {
            source: light,
            ..default()
        };
        if let Some(diagnostics) = diagnostics.as_deref_mut() {
            diagnostics.replace_producer("usd-authored-sun", std::iter::empty());
            diagnostics.replace_producer("usd-site-sun", std::iter::empty());
        }
    }
    if classification.has_source {
        clear_authored_sun_direction_if_present(&mut directions);
        return;
    }
    let Some(entity) = light else { return };
    let Ok((prim, light, angular_diameter, animation, animated_transform, parent)) =
        source.lights.get(entity)
    else {
        return;
    };

    if light.is_changed() || projection.lux != Some(light.illuminance_lux) {
        sun.publish(Some(light.illuminance_lux));
        projection.lux = Some(light.illuminance_lux);
    }
    let Some(frame) = active_frame else { return };
    let sample = site_sun.sample(root);
    if sample == SiteSunSample::Pending && projection.aimed_by_site {
        return;
    }
    let fault = match &sample {
        SiteSunSample::Unavailable(message) => Some(message.clone()),
        _ => None,
    };
    if projection.site_fault != fault {
        if let Some(diagnostics) = diagnostics.as_deref_mut() {
            diagnostics.replace_producer(
                "usd-site-sun",
                fault.as_ref().map(|message| lunco_core::RuntimeDiagnostic {
                    producer: "usd-site-sun".into(),
                    code: "site-sun-unavailable".into(),
                    subject: prim.path.clone(),
                    severity: lunco_core::DiagnosticSeverity::Warning,
                    message: format!("{message}; the light keeps its authored direction"),
                }),
            );
        }
        projection.site_fault = fault;
    }
    if let SiteSunSample::Direction(direction) = sample {
        projection.aimed_by_site = true;
        commands
            .entity(root)
            .try_insert(lunco_environment::SiteSunDirection);
        let ray = sun_ray(direction, frame.0, entity, angular_diameter);
        projection.publish_direction(&mut directions, ray);
        return;
    }
    if std::mem::take(&mut projection.aimed_by_site) {
        commands
            .entity(root)
            .try_remove::<lunco_environment::SiteSunDirection>();
        // The light's own transform owns the direction again.
        projection.local_sample = None;
    }
    let (Some(stages), Some(canonical)) = (source.stages.as_deref(), source.canonical.as_deref())
    else {
        return;
    };
    let stage = prim.stage_handle.id();
    let Some(asset) = stages.get(stage) else {
        return;
    };
    let generation = canonical.generation_for(stage);
    let time = if animated_transform {
        animation.map(|sample| sample.pose_time_code)
    } else {
        Some(0.0)
    };
    let Some(time) = time else { return };
    let changed = projection.local_sample.as_ref().is_none_or(|sample| {
        sample.generation != generation
            || sample.time != time
            || !Arc::ptr_eq(&sample.plan, &asset.projection_plan)
    });
    if changed {
        let (reader, _) = canonical.reader_for(stage, asset);
        let rotation =
            lunco_usd_bevy_stage::local_pose_matrix(&reader, &prim.path, time).and_then(|matrix| {
                if !matrix.is_finite()
                    || !matrix.determinant().is_finite()
                    || matrix.determinant() == 0.0
                {
                    return Err(format!(
                        "Invalid directional-light transform at {}",
                        prim.path
                    ));
                }
                let (_, rotation, _) = matrix.to_scale_rotation_translation();
                if !rotation.is_finite() || rotation.length_squared() == 0.0 {
                    return Err(format!(
                        "Invalid directional-light orientation at {}",
                        prim.path
                    ));
                }
                let path = SdfPath::new(&prim.path).map_err(|error| error.to_string())?;
                let reset = lunco_usd_bevy_stage::UsdRead::resets_xform_stack(&reader, &path)
                    .map_err(|error| error.to_string())?;
                Ok((rotation.normalize(), reset))
            });
        if let Some(diagnostics) = diagnostics.as_deref_mut() {
            diagnostics.replace_producer(
                "usd-authored-sun",
                rotation
                    .as_ref()
                    .err()
                    .map(|message| lunco_core::RuntimeDiagnostic {
                        producer: "usd-authored-sun".into(),
                        code: "authored-sun-transform".into(),
                        subject: prim.path.clone(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        message: message.clone(),
                    }),
            );
        }
        projection.local_sample = Some(AuthoredSunTransformSample {
            generation,
            time,
            plan: asset.projection_plan.clone(),
            rotation: rotation.ok(),
        });
    }
    let parent = if projection
        .local_sample
        .as_ref()
        .and_then(|sample| sample.rotation)
        .is_some_and(|(_, reset)| reset)
    {
        q_parents.get(root).ok().map(ChildOf::parent)
    } else {
        Some(parent.parent())
    };
    let frame = frame.0;
    if !changed
        && projection.direction.is_some_and(|dir| dir.frame == frame)
        && projection.parent == parent
        && parent.is_some_and(|parent| {
            !lunco_spatial::coords::world_pose_changed(parent, &q_parents, &changed_spatial)
        })
        && !lunco_spatial::coords::world_pose_changed(frame, &q_parents, &changed_spatial)
    {
        return;
    }
    projection.parent = parent;
    let direction = projection
        .local_sample
        .as_ref()
        .and_then(|sample| sample.rotation)
        .and_then(|(local, _)| {
            let parent_rotation = poses.rotation(parent?)?.0;
            sun_ray(
                parent_rotation * local * DVec3::Z,
                frame,
                entity,
                angular_diameter,
            )
        });
    projection.publish_direction(&mut directions, direction);
}

#[cfg(test)]
mod authored_sun_direction_tests {
    use super::*;

    #[derive(Resource, Default)]
    struct DirectionChangeObserved(bool);

    fn clear_authored_sun_direction(
        mut directions: ResMut<lunco_environment::EnvironmentDirections>,
    ) {
        super::clear_authored_sun_direction_if_present(&mut directions);
    }

    fn seed_authored_sun_direction(
        mut directions: ResMut<lunco_environment::EnvironmentDirections>,
    ) {
        let direction = lunco_spatial::coords::UnitDirection3::normalized(bevy::math::DVec3::NEG_Z)
            .expect("negative Z is a valid direction");
        directions.set_named(
            lunco_environment::SUN_DIRECTION_SOURCE,
            Some(lunco_environment::FramedDirection {
                frame: Entity::PLACEHOLDER,
                direction,
                angular_radius: 0.0,
                emitter: Entity::PLACEHOLDER,
            }),
        );
    }

    fn record_direction_change(
        directions: Res<lunco_environment::EnvironmentDirections>,
        mut observed: ResMut<DirectionChangeObserved>,
    ) {
        observed.0 = directions.is_changed();
    }

    #[test]
    fn clearing_an_absent_sun_ray_does_not_mark_directions_changed() {
        let mut app = App::new();
        app.init_resource::<lunco_environment::EnvironmentDirections>()
            .init_resource::<DirectionChangeObserved>()
            .add_systems(
                Update,
                (clear_authored_sun_direction, record_direction_change).chain(),
            );

        app.update();
        app.world_mut().resource_mut::<DirectionChangeObserved>().0 = false;
        app.update();

        assert!(
            app.world()
                .resource::<lunco_environment::EnvironmentDirections>()
                .get_named(lunco_environment::SUN_DIRECTION_SOURCE)
                .is_none()
        );
        assert!(!app.world().resource::<DirectionChangeObserved>().0);
    }

    #[test]
    fn clearing_a_present_sun_ray_removes_it() {
        let mut app = App::new();
        app.init_resource::<lunco_environment::EnvironmentDirections>()
            .init_resource::<DirectionChangeObserved>()
            .add_systems(
                Update,
                (
                    seed_authored_sun_direction,
                    clear_authored_sun_direction,
                    record_direction_change,
                )
                    .chain(),
            );

        app.update();

        assert!(
            app.world()
                .resource::<lunco_environment::EnvironmentDirections>()
                .get_named(lunco_environment::SUN_DIRECTION_SOURCE)
                .is_none()
        );
    }
}

/// Queue prim identity before its render projection becomes available.
fn queue_added_usd_sim_prim(
    trigger: On<Add<UsdPrimPath>>,
    unprocessed: Query<(), Without<UsdSimProcessed>>,
    mut pending: ResMut<PendingUsdSimPrimWork>,
) {
    if unprocessed.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

/// The visual projection marker is the readiness boundary for simulation
/// projection, so its arrival reopens work even if the path arrived earlier.
fn queue_projected_usd_sim_prim(
    trigger: On<Add<lunco_usd_bevy_scene::UsdSceneProjected>>,
    eligible: Query<(), (With<UsdPrimPath>, Without<UsdSimProcessed>)>,
    mut pending: ResMut<PendingUsdSimPrimWork>,
) {
    if eligible.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

fn forget_removed_usd_sim_prim(
    trigger: On<Remove<UsdPrimPath>>,
    mut pending: ResMut<PendingUsdSimPrimWork>,
) {
    pending.0.forget(trigger.entity);
}

fn forget_unprojected_usd_sim_prim(
    trigger: On<Remove<lunco_usd_bevy_scene::UsdSceneProjected>>,
    mut pending: ResMut<PendingUsdSimPrimWork>,
) {
    pending.0.forget(trigger.entity);
}

/// Live USD edits invalidate the processed marker; queue that prim again only
/// while it still has the visual projection required by this owner.
fn queue_invalidated_usd_sim_prim(
    trigger: On<Remove<UsdSimProcessed>>,
    eligible: Query<
        (),
        (
            With<UsdPrimPath>,
            With<lunco_usd_bevy_scene::UsdSceneProjected>,
        ),
    >,
    mut pending: ResMut<PendingUsdSimPrimWork>,
) {
    if eligible.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

#[cfg(test)]
mod pending_sim_work_tests {
    use super::*;

    #[test]
    fn bounded_prefix_orders_equal_prim_paths_by_stable_stage_source() {
        let lower_entity = Entity::from_bits(2);
        let higher_entity = Entity::from_bits(900);
        let first_stage = StableUsdSimWork {
            stage_source: "twin://a/scene.usda".to_owned(),
            prim_path: "/World/Rover".to_owned(),
            item: (higher_entity, "first"),
        };
        let second_stage = StableUsdSimWork {
            stage_source: "twin://b/scene.usda".to_owned(),
            prim_path: "/World/Rover".to_owned(),
            item: (lower_entity, "second"),
        };

        for candidates in [
            vec![first_stage.clone(), second_stage.clone()],
            vec![second_stage.clone(), first_stage.clone()],
        ] {
            let (selected, deferred, _) = select_bounded_sim_prim_work(
                candidates,
                1,
                128,
                |candidate| candidate.item.0,
                compare_stable_usd_sim_work,
                |_| false,
            );
            assert_eq!(selected[0].item.1, "first");
            assert_eq!(deferred, [lower_entity]);
        }
    }

    #[test]
    fn duplicate_stage_and_prim_identity_is_rejected_before_selection() {
        let candidates = [1, 2]
            .into_iter()
            .map(|raw| StableUsdSimWork {
                stage_source: "twin://mission/scene.usda".to_owned(),
                prim_path: "/World/Rover".to_owned(),
                item: Entity::from_bits(raw),
            })
            .collect::<Vec<_>>();

        assert_eq!(
            duplicate_nonpreview_usd_sim_work_keys(
                &candidates,
                |entity| *entity,
                |_| false,
                &mut HashMap::new(),
            ),
            HashSet::from([(
                "twin://mission/scene.usda".to_owned(),
                "/World/Rover".to_owned(),
            )])
        );
    }

    #[test]
    fn matching_preview_paths_do_not_make_the_live_identity_ambiguous() {
        let live = Entity::from_bits(1);
        let preview = Entity::from_bits(2);
        let candidates = [live, preview]
            .into_iter()
            .map(|entity| StableUsdSimWork {
                stage_source: "twin://mission/scene.usda".to_owned(),
                prim_path: "/World/Rover".to_owned(),
                item: entity,
            })
            .collect::<Vec<_>>();
        let mut preview_cache = HashMap::new();

        assert!(
            duplicate_nonpreview_usd_sim_work_keys(
                &candidates,
                |entity| *entity,
                |entity| entity == preview,
                &mut preview_cache,
            )
            .is_empty()
        );
        assert_eq!(preview_cache.get(&live), Some(&false));
        assert_eq!(preview_cache.get(&preview), Some(&true));
    }

    #[test]
    fn composed_namespace_orders_simulation_projection_identity() {
        let first_entity = Entity::from_bits(2);
        let second_entity = Entity::from_bits(900);
        let first_instance = StableUsdSimWork {
            stage_source: "twin://mission/scene.usda".to_owned(),
            prim_path: "/World/Instances/A/Rover".to_owned(),
            item: (first_entity, "first"),
        };
        let second_instance = StableUsdSimWork {
            stage_source: "twin://mission/scene.usda".to_owned(),
            prim_path: "/World/Instances/B/Rover".to_owned(),
            item: (second_entity, "second"),
        };

        let (selected, deferred, _) = select_bounded_sim_prim_work(
            vec![second_instance, first_instance],
            1,
            128,
            |candidate| candidate.item.0,
            compare_stable_usd_sim_work,
            |_| false,
        );

        assert_eq!(selected[0].item.1, "first");
        assert_eq!(deferred, [second_entity]);
    }

    #[test]
    fn different_composed_paths_do_not_share_a_duplicate_simulation_identity() {
        let candidates = [
            (Entity::from_bits(1), "/World/Instances/A"),
            (Entity::from_bits(2), "/World/Instances/B"),
        ]
        .into_iter()
        .map(|(entity, prim_path)| StableUsdSimWork {
            stage_source: "twin://mission/scene.usda".to_owned(),
            prim_path: prim_path.to_owned(),
            item: entity,
        })
        .collect::<Vec<_>>();

        assert!(
            duplicate_nonpreview_usd_sim_work_keys(
                &candidates,
                |entity| *entity,
                |_| false,
                &mut HashMap::new(),
            )
            .is_empty()
        );
    }

    #[test]
    fn physics_order_identity_includes_stage_and_composed_path() {
        let first = stable_usd_physics_order_key("twin://first/scene.usda", "/World/Rover/Wheel")
            .expect("stage-scoped physics key");
        let second = stable_usd_physics_order_key("twin://second/scene.usda", "/World/Rover/Wheel")
            .expect("other stage-scoped physics key");
        let instance = stable_usd_physics_order_key(
            "twin://first/scene.usda",
            "/World/Instances/RoverA/Wheel",
        )
        .expect("instance-scoped physics key");
        assert_ne!(first, second);
        assert_ne!(first, instance);
        assert!(stable_usd_physics_order_key("", "/World/Rover").is_err());
        assert!(stable_usd_physics_order_key("twin://first/scene.usda", "").is_err());
    }

    #[test]
    fn ownerless_admission_requires_current_native_topology() {
        let stage = bevy::asset::AssetId::<UsdStageAsset>::default();
        let mut topology = JointTopologyIndex::default();
        let mut prepared = StageJointTopology::default();
        prepared.simulation_candidates_ready = true;
        prepared.simulation_candidates.insert("/Body".into());
        topology.commit_prepared(stage, 4, prepared);
        assert!(topology.has_no_simulation_work(stage, 4, "/Visual"));
        assert!(!topology.has_no_simulation_work(stage, 4, "/Body"));
        assert!(!topology.has_no_simulation_work(stage, 5, "/Visual"));

        for reverse in [false, true] {
            let mut candidates = (0..40)
                .chain(100..103)
                .map(|rank| {
                    (
                        Entity::from_bits(rank + 1),
                        rank,
                        if rank < 40 { "/Visual" } else { "/Body" },
                    )
                })
                .collect::<Vec<_>>();
            if reverse {
                candidates.reverse();
            }
            let (selected, deferred, ownerless) = select_bounded_sim_prim_work(
                candidates,
                2,
                128,
                |candidate| candidate.0,
                |left, right| left.1.cmp(&right.1),
                |entity| {
                    topology.has_no_simulation_work(
                        stage,
                        4,
                        if entity.to_bits() <= 40 {
                            "/Visual"
                        } else {
                            "/Body"
                        },
                    )
                },
            );
            assert_eq!(
                selected
                    .iter()
                    .map(|candidate| candidate.1)
                    .collect::<Vec<_>>(),
                [100, 101]
            );
            assert_eq!(deferred, [Entity::from_bits(103)]);
            assert_eq!(
                ownerless,
                (1..=40).map(Entity::from_bits).collect::<Vec<_>>()
            );
        }
        let candidates = (1..=20).map(Entity::from_bits).collect::<Vec<_>>();
        let (selected, deferred, ownerless) =
            select_bounded_sim_prim_work(candidates, 2, 4, |entity| *entity, Entity::cmp, |_| true);
        assert!(selected.is_empty());
        assert_eq!(
            ownerless,
            (1..=4).map(Entity::from_bits).collect::<Vec<_>>()
        );
        assert_eq!(deferred.len(), 16);
        topology.mark_stale(stage);
        assert!(!topology.has_no_simulation_work(stage, 4, "/Visual"));
        assert!(!JointTopologyIndex::default().has_no_simulation_work(stage, 4, "/Visual"));
    }

    #[test]
    fn preview_prims_do_not_consume_bounded_simulation_admission() {
        let preview_entities = (0..40)
            .map(|rank| Entity::from_bits(rank + 1))
            .collect::<HashSet<_>>();
        let candidates = (0..40)
            .chain(100..105)
            .map(|rank| (Entity::from_bits(rank + 1), rank as usize))
            .collect();

        let (selected, deferred, preview_only) = select_bounded_sim_prim_work(
            candidates,
            2,
            128,
            |candidate| candidate.0,
            |left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)),
            |entity| preview_entities.contains(&entity),
        );

        assert_eq!(
            selected
                .into_iter()
                .map(|(_, rank)| rank)
                .collect::<Vec<_>>(),
            [100, 101],
        );
        assert_eq!(deferred.len(), 3);
        assert_eq!(preview_only.len(), 40);
    }

    #[test]
    fn bounded_admission_does_not_inspect_preview_rows_after_full_prefix() {
        let preview_entities = (2..42)
            .map(|rank| Entity::from_bits(rank + 1))
            .collect::<HashSet<_>>();
        let candidates = (0..42)
            .map(|rank| (Entity::from_bits(rank + 1), rank as usize))
            .collect();
        let preview_checks = std::cell::Cell::new(0);

        let (selected, deferred, previews) = select_bounded_sim_prim_work(
            candidates,
            2,
            128,
            |candidate| candidate.0,
            |left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)),
            |entity| {
                preview_checks.set(preview_checks.get() + 1);
                preview_entities.contains(&entity)
            },
        );

        assert_eq!(
            selected
                .into_iter()
                .map(|(_, rank)| rank)
                .collect::<Vec<_>>(),
            [0, 1],
        );
        assert_eq!(deferred.len(), 40);
        assert!(previews.is_empty());
        assert_eq!(preview_checks.get(), 2);
    }

    #[test]
    fn simulation_projection_work_tracks_readiness_and_invalidation_edges() {
        let mut app = App::new();
        app.init_resource::<PendingUsdSimPrimWork>();
        app.world_mut()
            .resource_mut::<PendingUsdSimPrimWork>()
            .0
            .take_initial_discovery();
        app.add_observer(queue_added_usd_sim_prim)
            .add_observer(queue_projected_usd_sim_prim)
            .add_observer(forget_removed_usd_sim_prim)
            .add_observer(forget_unprojected_usd_sim_prim)
            .add_observer(queue_invalidated_usd_sim_prim);

        let waiting_for_visuals = app.world_mut().spawn(UsdPrimPath::default()).id();
        assert!(
            app.world()
                .resource::<PendingUsdSimPrimWork>()
                .0
                .contains(waiting_for_visuals)
        );

        // Once a pass finds the path before visual projection, the visual
        // lifecycle edge must enqueue it again when the readiness boundary lands.
        app.world_mut()
            .resource_mut::<PendingUsdSimPrimWork>()
            .0
            .take_queued();
        app.world_mut()
            .entity_mut(waiting_for_visuals)
            .insert(lunco_usd_bevy_scene::UsdSceneProjected);
        assert!(
            app.world()
                .resource::<PendingUsdSimPrimWork>()
                .0
                .contains(waiting_for_visuals)
        );

        app.world_mut()
            .entity_mut(waiting_for_visuals)
            .remove::<UsdPrimPath>();
        assert!(
            !app.world()
                .resource::<PendingUsdSimPrimWork>()
                .0
                .contains(waiting_for_visuals)
        );

        let invalidated = app
            .world_mut()
            .spawn((
                UsdPrimPath::default(),
                lunco_usd_bevy_scene::UsdSceneProjected,
                UsdSimProcessed,
            ))
            .id();
        app.world_mut()
            .entity_mut(invalidated)
            .remove::<UsdSimProcessed>();
        assert!(
            app.world()
                .resource::<PendingUsdSimPrimWork>()
                .0
                .contains(invalidated)
        );
    }

    #[test]
    fn scene_teardown_retires_projection_work_and_rearms_discovery() {
        let mut app = App::new();
        let mut pending = PendingUsdSimPrimWork::default();
        pending.0.queue(Entity::from_bits(1));
        app.init_scene_resource::<PendingUsdSimPrimWork>();
        app.insert_resource(pending);

        lunco_core::run_scene_teardown(app.world_mut());

        assert!(
            !app.world()
                .resource::<PendingUsdSimPrimWork>()
                .0
                .contains(Entity::from_bits(1))
        );
        assert!(app.world().resource::<PendingUsdSimPrimWork>().0.has_work());
    }
}

/// Resolve an authored gear joint into a
/// [`DifferentialCoupling`] once every body it names is spawned and Avian-admitted
/// (the `With<Position>` gate, same as USD joints). Matches the authored prim-path
/// strings against live `UsdPrimPath`s, scoped by stage and instance root, so two
/// copies of the same rover in one scene each gear their OWN rockers.
///
/// The gear prim owns both pending and admitted coupling state. Explicit hinge
/// relationships are resolved in the same stage/instance scope as the bodies.
fn resolve_differential_coupling(
    q_pending: Query<(Entity, &UsdPrimPath, &PendingDifferential)>,
    q_bodies: Query<(Entity, &UsdPrimPath), Or<(With<Position>, With<RevoluteJoint>)>>,
    q_provenance: Query<&lunco_core::Provenance>,
    q_gid: Query<&lunco_core::GlobalEntityId>,
    q_instance_root: Query<(), With<UsdInstanceRoot>>,
    mut commands: Commands,
) {
    for (joint, joint_path, pending) in q_pending.iter() {
        let joint_root = instance_key(joint, &q_provenance, &q_gid, &q_instance_root);
        let find = |target: &str| {
            q_bodies
                .iter()
                .find(|(e, p)| {
                    p.path == target
                        && p.stage_handle == joint_path.stage_handle
                        && instance_key(*e, &q_provenance, &q_gid, &q_instance_root) == joint_root
                })
                .map(|(e, _)| e)
        };
        let (Some(chassis), Some(rocker_a), Some(rocker_b), Some(hinge_a), Some(hinge_b)) = (
            find(&pending.chassis),
            find(&pending.rocker_a),
            find(&pending.rocker_b),
            find(&pending.hinges[0]),
            find(&pending.hinges[1]),
        ) else {
            continue; // a geared body not admitted yet — retry next frame
        };
        commands.entity(joint).try_insert((
            pending.order_key.clone(),
            DifferentialCoupling {
                hinges: [hinge_a, hinge_b],
                chassis,
                rocker_a,
                rocker_b,
                ratio: pending.ratio,
                rest_offset: pending.rest_offset,
                target_velocity: pending.target_velocity,
                stiffness: pending.stiffness,
                damping: pending.damping,
                max_force: pending.max_force,
                drive_type: pending.drive_type,
            },
        ));
        commands.entity(joint).remove::<PendingDifferential>();
        info!(
            "Resolved gear joint {} ({} <-> {})",
            joint_path.path, pending.rocker_a, pending.rocker_b
        );
    }
}

// Share the admission query's archetype eligibility with its schedule gate.
// Paused or invalid assemblies retain their intent marker for owner diagnostics.
type DynamicBodyAdmissionFilter = (
    With<ShouldBeDynamic>,
    With<RigidBody>,
    With<UsdPrimPath>,
    Without<lunco_physics::PhysicsInitializationPending>,
    Without<lunco_physics::PhysicsInitializationInvalid>,
    Without<lunco_physics::PhysicsObjectPaused>,
);

fn activate_dynamic_bodies(
    mut commands: Commands,
    admission: DynamicBodyAdmissionParams,
    stage_identity: UsdStageIdentityParams,
    mut runtime_faults: ResMut<lunco_core::RuntimeFaults>,
    q_pending_bodies: Query<
        (
            Entity,
            &RigidBody,
            &UsdPrimPath,
            Option<&InitialPhysicsVelocity>,
            Option<&avian3d::prelude::RigidBodyDisabled>,
            Has<lunco_core::PhysicsStateReady>,
            Has<lunco_core::PhysicsStatePending>,
        ),
        DynamicBodyAdmissionFilter,
    >,
    q_admitted_bodies: Query<
        (Entity, &UsdPrimPath),
        (With<avian3d::prelude::RigidBody>, Without<ShouldBeDynamic>),
    >,
    q_pending_joints: Query<(Entity, &UsdPrimPath, &PendingUsdJoint), With<PendingUsdJoint>>,
    q_pending_admissions: Query<&PendingJointAdmission>,
    q_joint_states: Query<(
        Entity,
        &UsdPrimPath,
        Option<&PendingUsdJoint>,
        Option<&PendingJointAdmission>,
        Has<RevoluteJoint>,
        Has<PrismaticJoint>,
        Has<FixedJoint>,
        Has<SphericalJoint>,
        Has<DistanceJoint>,
    )>,
    q_pending_diffs: Query<(Entity, &UsdPrimPath), With<PendingDifferential>>,
    q_detached: Query<Option<&lunco_physics::PhysicsJointDetachSet>>,
    q_child_of: Query<&ChildOf>,
    q_preview_only: Query<(), With<UsdPreviewOnly>>,
    topology_index: Res<JointTopologyIndex>,
    mut binding_epoch: ResMut<lunco_cosim_core::BindingEpochDirty>,
) {
    let DynamicBodyAdmissionParams {
        ground_pending,
        physics_holds,
    } = admission;
    let UsdStageIdentityParams {
        stages,
        asset_server,
    } = stage_identity;
    // A joint cannot join Avian's solver graph until its dynamic endpoint has a
    // BodyIslandNode. Stage that body as dynamic only after the shared body
    // admission hold is active, and retain ShouldBeDynamic until every authored
    // joint and differential is installed. The hold prevents a solver tick
    // between those two commits.
    let mut promoted = false;
    // Promotion is the final admission boundary before the first solver tick.
    // Keep it independent of ECS allocation order for the same reason as the
    // projection pass: async layer completion must not choose which rigid body
    // enters the native solver island first.
    let mut pending_bodies = Vec::new();
    let mut unidentified_bodies = Vec::new();
    let mut stage_ids_by_source = HashMap::new();
    let mut duplicate_stage_sources = Vec::new();
    let mut admitted_identities = HashMap::<(String, String), Vec<Entity>>::new();
    for (entity, path) in q_admitted_bodies
        .iter()
        .filter(|(entity, ..)| !is_preview_only(*entity, &q_child_of, &q_preview_only))
    {
        let stage_id = path.stage_handle.id();
        let Some(stage_asset) = stages.get(stage_id) else {
            continue;
        };
        let stage_source = match stable_stage_source(stage_id, stage_asset, asset_server.as_deref())
        {
            Ok(source) => source,
            Err(error) => {
                unidentified_bodies.push((path.path.clone(), error));
                continue;
            }
        };
        if stage_ids_by_source
            .insert(stage_source.clone(), stage_id)
            .is_some_and(|previous| previous != stage_id)
        {
            duplicate_stage_sources.push(stage_source.clone());
        }
        admitted_identities
            .entry((stage_source, path.path.clone()))
            .or_default()
            .push(entity);
    }
    for (
        entity,
        body,
        path,
        initial_velocity,
        body_disabled,
        physics_state_ready,
        physics_state_pending,
    ) in q_pending_bodies
        .iter()
        .filter(|(entity, ..)| !is_preview_only(*entity, &q_child_of, &q_preview_only))
    {
        let stage_id = path.stage_handle.id();
        let Some(stage_asset) = stages.get(stage_id) else {
            // Asset admission is still pending. `sync_physics_body_admission_hold`
            // keeps integration suspended until the stage can be resolved.
            continue;
        };
        let stage_source = match stable_stage_source(stage_id, stage_asset, asset_server.as_deref())
        {
            Ok(source) => source,
            Err(error) => {
                unidentified_bodies.push((path.path.clone(), error));
                continue;
            }
        };
        if stage_ids_by_source
            .insert(stage_source.clone(), stage_id)
            .is_some_and(|previous| previous != stage_id)
        {
            duplicate_stage_sources.push(stage_source.clone());
        }
        pending_bodies.push(StableUsdSimWork {
            stage_source,
            prim_path: path.path.clone(),
            item: (
                entity,
                body,
                path,
                initial_velocity,
                body_disabled,
                physics_state_ready,
                physics_state_pending,
            ),
        });
    }
    unidentified_bodies.sort();
    unidentified_bodies.dedup();
    if let Some((prim_path, error)) = unidentified_bodies.first() {
        runtime_faults.raise(
            "usd-dynamic-admission-stage-identity",
            None,
            prim_path.clone(),
            format!(
                "USD dynamic body `{prim_path}` cannot be admitted because its stage or instance lacks stable identity: {error}"
            ),
        );
        return;
    }
    duplicate_stage_sources.sort();
    duplicate_stage_sources.dedup();
    if let Some(stage_source) = duplicate_stage_sources.first() {
        runtime_faults.raise(
            "usd-dynamic-admission-duplicate-stage",
            None,
            stage_source.clone(),
            format!(
                "multiple loaded USD stages share stable root identifier `{stage_source}`; dynamic body admission requires unique stage sources"
            ),
        );
        return;
    }
    let mut duplicate_paths = duplicate_nonpreview_usd_sim_work_keys(
        &pending_bodies,
        |candidate| candidate.0,
        |_| false,
        &mut HashMap::new(),
    );
    duplicate_paths.extend(
        admitted_identities
            .iter()
            .filter_map(|(identity, bodies)| (bodies.len() > 1).then_some(identity.clone())),
    );
    for candidate in &pending_bodies {
        let identity = (candidate.stage_source.clone(), candidate.prim_path.clone());
        if admitted_identities.contains_key(&identity) {
            duplicate_paths.insert(identity);
        }
    }
    if !duplicate_paths.is_empty() {
        let mut ordered_duplicate_paths = duplicate_paths.into_iter().collect::<Vec<_>>();
        ordered_duplicate_paths.sort();
        let (stage_source, prim_path) = &ordered_duplicate_paths[0];
        let mut identity = String::new();
        append_order_segment(&mut identity, stage_source);
        append_order_segment(&mut identity, prim_path);
        runtime_faults.raise(
            "usd-dynamic-admission-duplicate-body",
            None,
            identity,
            format!(
                "USD stage `{stage_source}` has multiple bodies for `{prim_path}`; dynamic admission requires one stable stage/path identity"
            ),
        );
        return;
    }
    pending_bodies.sort_by(compare_stable_usd_sim_work);
    let body_admission_held = physics_holds
        .as_deref()
        .is_some_and(|holds| holds.holds(lunco_physics::PhysicsHolds::BODY_ADMISSION));
    for candidate in pending_bodies {
        let (
            entity,
            body,
            path,
            initial_velocity,
            body_disabled,
            physics_state_ready,
            physics_state_pending,
        ) = candidate.item;
        let has_pending_joint =
            q_pending_joints
                .iter()
                .any(|(joint_entity, joint_path, pending)| {
                    !is_preview_only(joint_entity, &q_child_of, &q_preview_only)
                        && joint_path.stage_handle == path.stage_handle
                        && (pending.body0_path == path.path || pending.body1_path == path.path)
                });
        let has_pending_admission = q_pending_admissions
            .iter()
            .any(|pending| pending.body0 == entity || pending.body1 == entity);
        let has_unready_authored_joint = topology_index
            .get(path.stage_handle.id())
            .and_then(|topology| {
                topology
                    .authored_joints
                    .iter()
                    .find_map(|(joint_path, (body0, body1))| {
                        if body0 != &path.path && body1 != &path.path {
                            return None;
                        }
                        if q_detached
                            .get(entity)
                            .ok()
                            .flatten()
                            .is_some_and(|detached| detached.contains(joint_path))
                        {
                            // A live DetachJoint deliberately invalidated this
                            // edge. The canonical stage still contains it until
                            // a persistent edit/reload, so it must not hold the
                            // released body at Kinematic forever.
                            return None;
                        }
                        let joint_ready = q_joint_states
                            .iter()
                            .find(|(joint_entity, joint, ..)| {
                                // Preview descendants can share a composed path with the live
                                // stage, but their joints are not part of its physics graph.
                                !is_preview_only(*joint_entity, &q_child_of, &q_preview_only)
                                    && joint.stage_handle == path.stage_handle
                                    && joint.path == *joint_path
                            })
                            .is_some_and(
                                |(
                                    _,
                                    _,
                                    pending_usd,
                                    pending_native,
                                    revolute,
                                    prismatic,
                                    fixed,
                                    spherical,
                                    distance,
                                )| {
                                    pending_usd.is_none()
                                        && pending_native.is_none()
                                        && (revolute || prismatic || fixed || spherical || distance)
                                },
                            );
                        (!joint_ready).then_some(())
                    })
            })
            .is_some();
        let has_pending_diff = q_pending_diffs.iter().any(|(entity, diff_path)| {
            !is_preview_only(entity, &q_child_of, &q_preview_only)
                && diff_path.stage_handle == path.stage_handle
        });
        let constraints_pending = has_pending_joint
            || has_pending_admission
            || has_unready_authored_joint
            || has_pending_diff;
        let admission_boundary_pending = ground_pending.0 || constraints_pending;
        if admission_boundary_pending && body_disabled.is_none() && !body_admission_held {
            continue;
        }

        if *body != RigidBody::Dynamic {
            // Despawn-safe: scene-load churn / doc-backed reload can despawn a
            // ShouldBeDynamic entity between this queue and `apply_deferred`; a plain
            // `insert` then panics on the invalid entity. `try_insert`/`try_remove`
            // no-op at apply time if the entity is gone (a `get_entity` guard here
            // would not help — it only proves validity at queue time, not apply).
            // A kinematic loading body can carry a bridge-generated velocity from
            // the authored-pose/rebranch handoff. That is a render/pose transport
            // value, not a physical initial condition. Seed the dynamic body from
            // the checked initial candidate from USD projection and joint seating;
            // absent an explicit candidate, admission starts at rest.
            let linear = initial_velocity
                .and_then(|velocity| velocity.linear)
                .unwrap_or(DVec3::ZERO);
            let angular = initial_velocity
                .and_then(|velocity| velocity.angular)
                .unwrap_or(DVec3::ZERO);
            commands.entity(entity).try_insert((
                RigidBody::Dynamic,
                LinearVelocity(linear.as_vec3()),
                AngularVelocity(angular.as_vec3()),
            ));
        }

        // A staged dynamic body supplies the island node required by joint
        // admission. An active scoped-readiness freeze may finish the body's
        // own state transition; its frozen components and pending joint markers
        // keep simulation safely held until the dependent owners can proceed.
        let mut entity_commands = commands.entity(entity);
        if !physics_state_ready {
            entity_commands.try_insert(lunco_core::PhysicsStateReady);
        }
        if physics_state_pending {
            entity_commands.try_remove::<lunco_core::PhysicsStatePending>();
        }
        if constraints_pending && body_disabled.is_none() {
            continue;
        }
        // An entity already frozen by a scoped readiness owner may finish its
        // local body-state transition. The subtree stays disabled and the
        // shared body-admission hold still waits for pending constraints.
        if ground_pending.0 {
            continue;
        }

        entity_commands
            .try_remove::<InitialPhysicsVelocity>()
            .try_remove::<ShouldBeDynamic>();
        promoted = true;
    }
    if promoted {
        // Promotion publishes the authored physical initial condition through
        // deferred component insertion. Reopen the co-sim binding epoch so the
        // next sealed pass seeds every already-valid sensor/actuator wire from
        // that finalized state rather than retaining its pre-admission zero.
        binding_epoch.0 = true;
    }
}

fn sync_physics_body_admission_hold(
    pending: Query<
        (Entity, Option<&UsdPrimPath>),
        (
            Or<(
                With<ShouldBeDynamic>,
                With<lunco_core::PhysicsStatePending>,
                With<lunco_physics::PhysicsInitializationPending>,
                With<PendingJointAdmission>,
                With<PendingUsdJoint>,
                With<PendingDifferential>,
                With<lunco_usd_avian_joints::PendingJoint<RevoluteJoint>>,
                With<lunco_usd_avian_joints::PendingJoint<PrismaticJoint>>,
                With<lunco_usd_avian_joints::PendingJoint<FixedJoint>>,
                With<lunco_usd_avian_joints::PendingJoint<SphericalJoint>>,
                With<lunco_usd_avian_joints::PendingJoint<DistanceJoint>>,
            )>,
            Without<lunco_physics::PhysicsObjectPaused>,
        ),
    >,
    parents: Query<&ChildOf>,
    preview_roots: Query<(), With<UsdPreviewOnly>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    primary_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut progress: Option<ResMut<lunco_core_runtime::SimulationProgress>>,
    mut previous_progress_key: Local<Option<lunco_core_runtime::SimulationProgressKey>>,
) {
    // A ready additive document or editor preview must not suspend the running
    // Twin. Only the pending closure below the currently mounted primary root
    // owns this simulation-wide admission boundary. Physics holds protect the
    // solver directly; SimulationProgress keeps every shared fixed-cycle
    // consumer on the same clock while body poses and joint endpoints settle.
    let primary_root = mount
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
        .filter(|root| primary_roots.get(*root).is_ok());
    let primary_path = primary_root.and_then(|root| primary_roots.get(root).ok());
    let pending_admission = primary_path.is_some_and(|primary| {
        pending.iter().any(|(entity, path)| {
            let belongs_to_primary = path.is_some_and(|path| {
                path.stage_handle.id() == primary.stage_handle.id()
                    && (path.path == primary.path
                        || path
                            .path
                            .strip_prefix(&primary.path)
                            .is_some_and(|suffix| suffix.starts_with('/')))
            });
            belongs_to_primary && !is_preview_only(entity, &parents, &preview_roots)
        })
    });

    if let Some(holds) = holds.as_deref_mut()
        && holds.holds(lunco_physics::PhysicsHolds::BODY_ADMISSION) != pending_admission
    {
        holds.set(
            lunco_physics::PhysicsHolds::BODY_ADMISSION,
            pending_admission,
        );
    }

    let desired_key = if pending_admission {
        primary_root.map(lunco_core_runtime::SimulationProgressKey::usd_physics_admission)
    } else {
        None
    };
    if let Some(progress) = progress.as_deref_mut()
        && (*previous_progress_key != desired_key
            || desired_key.is_some_and(|key| !progress.contains(key)))
    {
        if let Some(previous) = *previous_progress_key
            && desired_key != Some(previous)
        {
            progress.release(previous);
        }
        if let Some(key) = desired_key {
            progress.acquire(key, "Preparing physics for this scene (bodies and joints)");
        }
        *previous_progress_key = desired_key;
    }
}

#[cfg(test)]
mod topology_index_tests {
    use super::*;
    use lunco_usd_bevy_stage::canonical::CanonicalStage;
    use lunco_usd_compose::recipe::StageRecipe;

    #[test]
    fn vehicle_output_projection_respects_program_ownership() {
        let stage = CanonicalStage::from_recipe(&StageRecipe::from_source(
            "outputs.usda",
            r#"#usda 1.0
def Xform "Imperative" (prepend apiSchemas = ["PhysxVehicleContextAPI"]) {
    double outputs:sample = 0
}
def Xform "Modelica" (prepend apiSchemas = ["PhysxVehicleContextAPI", "LunCoProgramAPI"]) {
    token info:implementationSource = "sourceAsset"
    asset info:sourceAsset = @program.mo@
    double outputs:sample = 0
}
def Xform "Python" (prepend apiSchemas = ["PhysxVehicleContextAPI", "LunCoProgramAPI"]) {
    token info:implementationSource = "sourceAsset"
    asset info:sourceAsset = @program.py@
    double outputs:sample = 0
}
def Xform "Invalid" (prepend apiSchemas = ["PhysxVehicleContextAPI", "LunCoProgramAPI"]) {
    double outputs:sample = 0
}
"#,
        ))
        .expect("program ownership fixture composes");
        for (path, expected) in [
            ("/Imperative", vec!["sample".to_owned()]),
            ("/Modelica", vec![]),
            ("/Python", vec![]),
            ("/Invalid", vec![]),
        ] {
            let (ports, sources) =
                collect_vehicle_output_ports(&stage.view(), &SdfPath::new(path).unwrap());
            assert_eq!(
                ports, expected,
                "{path} must retain its authoritative output owner"
            );
            assert!(
                sources.contains(path),
                "program changes must invalidate the prepared output fact"
            );
        }
    }

    const WHEEL_STAGE: &str = r#"#usda 1.0
def Xform "Rover" {
    def Xform "Chassis" {}
    def Xform "Wheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI"]) {}
    def PhysicsRevoluteJoint "WheelJoint" {
        rel physics:body0 = </Rover/Chassis>
        rel physics:body1 = </Rover/Wheel>
    }
    def Xform "Attachment" (prepend apiSchemas = ["PhysxVehicleWheelAttachmentAPI"]) {
        rel physxVehicleWheelAttachment:wheel = </Rover/Wheel>
        rel physxVehicleWheelAttachment:tire = </Rover/Tire>
        rel physxVehicleWheelAttachment:suspension = </Rover/Suspension>
        int physxVehicleWheelAttachment:index = 7
    }
    def Xform "Suspension" (prepend apiSchemas = ["PhysxVehicleSuspensionAPI"]) {}
    def Xform "Tire" (prepend apiSchemas = ["PhysxVehicleTireAPI"]) {}
}
"#;

    const SUSPENDED_WHEEL_STAGE: &str = r#"#usda 1.0
def Xform "Rover" {
    def Xform "Suspension" {
        def Xform "Wheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI"]) {}
    }
    def Xform "Mast" {}
    def PhysicsPrismaticJoint "Slider" {
        rel physics:body0 = </Rover>
        rel physics:body1 = </Rover/Suspension>
    }
    def PhysicsRevoluteJoint "Hinge" {
        rel physics:body0 = </Rover/Suspension>
        rel physics:body1 = </Rover/Suspension/Wheel>
    }
    def PhysicsFixedJoint "MastMount" {
        rel physics:body0 = </Rover>
        rel physics:body1 = </Rover/Mast>
    }
}
def Xform "Antenna" {
    def Xform "Dish" {}
    def PhysicsRevoluteJoint "Yaw" {
        rel physics:body0 = </Antenna>
        rel physics:body1 = </Antenna/Dish>
    }
}
"#;

    /// A wheel may hang under a suspension body. The vehicle is the whole joint
    /// tree: its root is the body mounted on nothing, and every body below it is
    /// a link. A joint tree without a declared wheel is not a vehicle.
    #[test]
    fn vehicle_joint_tree_has_one_root_and_every_mounted_body_as_a_link() {
        let stage = CanonicalStage::from_recipe(&StageRecipe::from_source(
            "suspended.usda",
            SUSPENDED_WHEEL_STAGE,
        ))
        .expect("fixture composes");
        let topology = build_joint_topology(&stage.view());
        assert_eq!(
            topology.articulation_roots,
            HashSet::from(["/Rover".to_string()])
        );
        assert_eq!(
            topology.articulation_links,
            HashSet::from([
                "/Rover/Suspension".to_string(),
                "/Rover/Suspension/Wheel".to_string(),
                "/Rover/Mast".to_string(),
            ])
        );
    }

    #[test]
    fn topology_index_builds_stage_local_wheel_facts_once_per_generation() {
        let stage =
            CanonicalStage::from_recipe(&StageRecipe::from_source("topology.usda", WHEEL_STAGE))
                .expect("fixture composes");
        let id = Handle::<UsdStageAsset>::default().id();
        let mut index = JointTopologyIndex::default();

        index.commit_prepared(id, stage.generation(), build_joint_topology(&stage.view()));
        let topology = index.get(id).expect("first generation is indexed");
        assert_eq!(
            topology.joint_targets.get("/Rover/Wheel"),
            Some(&"/Rover/WheelJoint".to_string())
        );
        assert!(topology.articulation_roots.contains("/Rover/Chassis"));
        assert_eq!(
            topology.wheel_attachment_targets.get("/Rover/Wheel"),
            Some(&"/Rover/Suspension".to_string())
        );
        assert_eq!(
            topology.wheel_attachment_tires.get("/Rover/Wheel"),
            Some(&"/Rover/Tire".to_string())
        );
        assert_eq!(
            topology.wheel_attachment_indices.get("/Rover/Wheel"),
            Some(&7),
            "the standard index is read from the attachment, not copied onto the wheel"
        );
        assert!(
            topology.authored_joints.contains_key("/Rover/WheelJoint"),
            "wheel hinges participate in the shared authored-joint admission contract"
        );
        assert_eq!(topology.canonical_generation, Some(stage.generation()));

        // New ECS prims do not change composed topology. Keep the cached scan
        // until the canonical generation changes or the stage asset is replaced.
        index
            .by_stage
            .get_mut(&id)
            .expect("indexed stage")
            .joint_targets
            .clear();
        assert!(index.is_current(id, stage.generation()));
        assert!(
            index
                .get(id)
                .expect("indexed stage")
                .joint_targets
                .is_empty(),
            "an unchanged canonical stage must not rescan for ECS projection changes"
        );

        index.invalidate_stage(id);
        index.commit_prepared(id, stage.generation(), build_joint_topology(&stage.view()));
        assert_eq!(
            index
                .get(id)
                .expect("reindexed stage")
                .joint_targets
                .get("/Rover/Wheel"),
            Some(&"/Rover/WheelJoint".to_string()),
            "stage invalidation must rebuild replacement topology even at generation zero"
        );
    }

    #[test]
    fn topology_index_supports_the_standard_direct_api_attachment_form() {
        let stage = CanonicalStage::from_recipe(&StageRecipe::from_source(
            "direct_attachment.usda",
            r#"#usda 1.0
def Xform "Wheel" (prepend apiSchemas = [
    "PhysxVehicleWheelAttachmentAPI",
    "PhysxVehicleWheelAPI",
    "PhysxVehicleTireAPI",
    "PhysxVehicleSuspensionAPI"
]) {
    int physxVehicleWheelAttachment:index = 2
}
"#,
        ))
        .expect("direct attachment fixture composes");
        let id = Handle::<UsdStageAsset>::default().id();
        let mut index = JointTopologyIndex::default();
        index.commit_prepared(id, stage.generation(), build_joint_topology(&stage.view()));
        let topology = index.get(id).expect("direct attachment is indexed");

        assert_eq!(
            topology.wheel_attachment_targets.get("/Wheel"),
            Some(&"/Wheel".to_string())
        );
        assert_eq!(
            topology.wheel_attachment_tires.get("/Wheel"),
            Some(&"/Wheel".to_string())
        );
        assert_eq!(topology.wheel_attachment_indices.get("/Wheel"), Some(&2));
        assert!(topology.invalid_wheel_attachments.is_empty());
    }

    #[test]
    fn topology_index_rejects_multi_target_tire_relationships() {
        let stage = CanonicalStage::from_recipe(&StageRecipe::from_source(
            "ambiguous_attachment.usda",
            r#"#usda 1.0
def Xform "Wheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI"]) {}
def Xform "Suspension" (prepend apiSchemas = ["PhysxVehicleSuspensionAPI"]) {}
def Xform "TireA" (prepend apiSchemas = ["PhysxVehicleTireAPI"]) {}
def Xform "TireB" (prepend apiSchemas = ["PhysxVehicleTireAPI"]) {}
def Xform "Attachment" (prepend apiSchemas = ["PhysxVehicleWheelAttachmentAPI"]) {
    rel physxVehicleWheelAttachment:wheel = </Wheel>
    rel physxVehicleWheelAttachment:tire = [</TireA>, </TireB>]
    rel physxVehicleWheelAttachment:suspension = </Suspension>
    int physxVehicleWheelAttachment:index = 0
}
"#,
        ))
        .expect("ambiguous attachment fixture composes");
        let id = Handle::<UsdStageAsset>::default().id();
        let mut index = JointTopologyIndex::default();
        index.commit_prepared(id, stage.generation(), build_joint_topology(&stage.view()));
        let topology = index.get(id).expect("ambiguous attachment is indexed");

        assert!(topology.invalid_wheel_attachments.contains("/Wheel"));
        assert!(!topology.wheel_attachment_tires.contains_key("/Wheel"));
    }
}

#[cfg(test)]
mod dynamic_activation_tests {
    use super::*;
    use lunco_usd_compose::recipe::StageRecipe;

    fn activation_app() -> (App, Handle<UsdStageAsset>) {
        let mut app = App::new();
        app.insert_resource(Assets::<UsdStageAsset>::default())
            .init_resource::<GroundColliderPending>()
            .init_resource::<JointTopologyIndex>()
            .init_resource::<lunco_physics::PhysicsHolds>()
            .init_resource::<lunco_cosim_core::BindingEpochDirty>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .add_systems(
                Update,
                activate_dynamic_bodies.run_if(any_match_filter::<DynamicBodyAdmissionFilter>),
            );
        let stage = app.world_mut().resource_mut::<Assets<UsdStageAsset>>().add(
            UsdStageAsset::from_recipe(StageRecipe::from_source(
                "activation-test.usda",
                "#usda 1.0\n",
            ))
            .expect("activation stage asset"),
        );
        (app, stage)
    }

    #[test]
    fn admission_gate_tracks_eligible_archetype_membership() {
        #[derive(Resource, Default)]
        struct Runs(usize);

        fn blocks_until_removed<T: Component>(
            app: &mut App,
            entity: Entity,
            marker: T,
            runs: usize,
        ) {
            app.world_mut().entity_mut(entity).insert(marker);
            app.update();
            assert_eq!(app.world().resource::<Runs>().0, runs);
            app.world_mut().entity_mut(entity).remove::<T>();
            app.update();
            assert_eq!(app.world().resource::<Runs>().0, runs + 1);
        }

        let mut app = App::new();
        app.init_resource::<Runs>().add_systems(
            Update,
            (|mut runs: ResMut<Runs>| runs.0 += 1)
                .run_if(any_match_filter::<DynamicBodyAdmissionFilter>),
        );
        let entity = app.world_mut().spawn(ShouldBeDynamic).id();
        app.update();
        assert_eq!(app.world().resource::<Runs>().0, 0);
        app.world_mut()
            .entity_mut(entity)
            .insert(RigidBody::Kinematic);
        app.update();
        assert_eq!(app.world().resource::<Runs>().0, 0);
        app.world_mut().entity_mut(entity).insert(UsdPrimPath {
            stage_handle: Handle::default(),
            path: "/Body".into(),
        });
        app.update();
        assert_eq!(app.world().resource::<Runs>().0, 1);

        blocks_until_removed(
            &mut app,
            entity,
            lunco_physics::PhysicsInitializationPending,
            1,
        );
        blocks_until_removed(
            &mut app,
            entity,
            lunco_physics::PhysicsInitializationInvalid,
            2,
        );
        blocks_until_removed(&mut app, entity, lunco_physics::PhysicsObjectPaused, 3);
        app.world_mut().despawn(entity);
        app.update();
        assert_eq!(app.world().resource::<Runs>().0, 4);
    }

    #[test]
    fn pending_typed_joint_stages_dynamic_body_inside_admission_hold() {
        let (mut app, stage) = activation_app();
        let body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Rover".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
                lunco_core::PhysicsStatePending,
            ))
            .id();
        let unrelated = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage,
                    path: "/Other".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();
        let admission = app
            .world_mut()
            .spawn(PendingJointAdmission {
                body0: body,
                body1: body,
            })
            .id();

        app.update();
        assert_eq!(
            app.world().get::<RigidBody>(body),
            Some(&RigidBody::Kinematic),
            "do not stage a joint endpoint before the world admission hold is active"
        );
        assert!(app.world().get::<ShouldBeDynamic>(body).is_some());
        assert!(
            app.world()
                .get::<lunco_core::PhysicsStatePending>(body)
                .is_some()
        );
        assert_eq!(
            app.world().get::<RigidBody>(unrelated),
            Some(&RigidBody::Dynamic),
            "an unrelated articulated part must not wait on this joint"
        );

        app.world_mut()
            .resource_mut::<lunco_physics::PhysicsHolds>()
            .set(lunco_physics::PhysicsHolds::BODY_ADMISSION, true);
        app.update();
        assert_eq!(
            app.world().get::<RigidBody>(body),
            Some(&RigidBody::Dynamic)
        );
        assert!(app.world().get::<ShouldBeDynamic>(body).is_some());
        assert!(
            app.world()
                .get::<lunco_core::PhysicsStateReady>(body)
                .is_some()
        );
        assert!(
            app.world()
                .get::<lunco_core::PhysicsStatePending>(body)
                .is_none()
        );

        app.world_mut()
            .entity_mut(admission)
            .remove::<PendingJointAdmission>();
        app.update();

        assert_eq!(
            app.world().get::<RigidBody>(body),
            Some(&RigidBody::Dynamic),
            "dynamic promotion resumes after joint admission"
        );
        assert!(app.world().get::<ShouldBeDynamic>(body).is_none());
        assert!(
            app.world()
                .get::<lunco_core::PhysicsStateReady>(body)
                .is_some()
        );
    }

    #[test]
    fn authored_joint_topology_keeps_admission_pending_until_joint_observer_state_lands() {
        let (mut app, stage) = activation_app();
        app.world_mut()
            .resource_mut::<lunco_physics::PhysicsHolds>()
            .set(lunco_physics::PhysicsHolds::BODY_ADMISSION, true);
        let chassis = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Rover/Chassis".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();
        let link = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Rover/Link".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();
        let joint = app
            .world_mut()
            .spawn(UsdPrimPath {
                stage_handle: stage.clone(),
                path: "/Rover/Joint".into(),
            })
            .id();

        let mut topology = StageJointTopology::default();
        topology.authored_joints.insert(
            "/Rover/Joint".into(),
            ("/Rover/Chassis".into(), "/Rover/Link".into()),
        );
        app.world_mut()
            .resource_mut::<JointTopologyIndex>()
            .by_stage
            .insert(stage.id(), topology);

        // The canonical stage already names the joint, but its observer command
        // has not yet added PendingUsdJoint to the joint entity. Both bodies can
        // stage their solver nodes under the admission hold, while
        // ShouldBeDynamic keeps readiness closed until the constraint is ready.
        app.update();
        assert_eq!(
            app.world().get::<RigidBody>(chassis),
            Some(&RigidBody::Dynamic)
        );
        assert_eq!(
            app.world().get::<RigidBody>(link),
            Some(&RigidBody::Dynamic)
        );
        assert!(app.world().get::<ShouldBeDynamic>(chassis).is_some());
        assert!(app.world().get::<ShouldBeDynamic>(link).is_some());
        assert!(
            app.world()
                .get::<lunco_core::PhysicsStateReady>(chassis)
                .is_some()
        );
        assert!(
            app.world()
                .get::<lunco_core::PhysicsStateReady>(link)
                .is_some()
        );

        // A live detach invalidates only this authored topology edge. The
        // canonical stage generation is intentionally unchanged, so the
        // endpoint marker is the generic handoff that lets admission proceed
        // without waiting for a scene reload.
        app.world_mut()
            .entity_mut(chassis)
            .insert(lunco_physics::PhysicsJointDetachSet {
                joint_paths: vec!["/Rover/Joint".into()],
            });
        app.world_mut()
            .entity_mut(link)
            .insert(lunco_physics::PhysicsJointDetachSet {
                joint_paths: vec!["/Rover/Joint".into()],
            });
        app.update();
        assert_eq!(
            app.world().get::<RigidBody>(chassis),
            Some(&RigidBody::Dynamic),
            "a released authored joint must not hold body0 kinematic"
        );
        assert_eq!(
            app.world().get::<RigidBody>(link),
            Some(&RigidBody::Dynamic),
            "a released authored joint must not hold body1 kinematic"
        );

        app.world_mut()
            .entity_mut(joint)
            .insert(RevoluteJoint::new(chassis, link));
        app.update();
        assert_eq!(
            app.world().get::<RigidBody>(chassis),
            Some(&RigidBody::Dynamic)
        );
        assert_eq!(
            app.world().get::<RigidBody>(link),
            Some(&RigidBody::Dynamic)
        );
    }

    #[test]
    fn duplicate_stage_sources_fault_before_any_dynamic_body_is_admitted() {
        let (mut app, first_stage) = activation_app();
        let second_stage = app.world_mut().resource_mut::<Assets<UsdStageAsset>>().add(
            UsdStageAsset::from_recipe(StageRecipe::from_source(
                "activation-test.usda",
                "#usda 1.0\n",
            ))
            .expect("second activation stage asset"),
        );
        let first_body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: first_stage,
                    path: "/Rover/A".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();
        let second_body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: second_stage,
                    path: "/Rover/B".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<RigidBody>(first_body),
            Some(&RigidBody::Kinematic)
        );
        assert_eq!(
            app.world().get::<RigidBody>(second_body),
            Some(&RigidBody::Kinematic)
        );
        let fault = app
            .world()
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("ambiguous stage source faults the runtime");
        assert_eq!(fault.kind, "usd-dynamic-admission-duplicate-stage");
    }

    #[test]
    fn duplicate_stage_source_against_an_admitted_body_holds_new_body_kinematic() {
        let (mut app, first_stage) = activation_app();
        let second_stage = app.world_mut().resource_mut::<Assets<UsdStageAsset>>().add(
            UsdStageAsset::from_recipe(StageRecipe::from_source(
                "activation-test.usda",
                "#usda 1.0\n",
            ))
            .expect("second activation stage asset"),
        );
        let admitted_body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: first_stage,
                    path: "/Rover/Admitted".into(),
                },
                RigidBody::Dynamic,
            ))
            .id();
        let pending_body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: second_stage,
                    path: "/Rover/Pending".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<RigidBody>(admitted_body),
            Some(&RigidBody::Dynamic)
        );
        assert_eq!(
            app.world().get::<RigidBody>(pending_body),
            Some(&RigidBody::Kinematic)
        );
        let fault = app
            .world()
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("ambiguous source with an admitted body faults the runtime");
        assert_eq!(fault.kind, "usd-dynamic-admission-duplicate-stage");
    }

    #[test]
    fn duplicate_body_identity_against_an_admitted_body_holds_new_body_kinematic() {
        let (mut app, stage) = activation_app();
        let admitted_body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Rover/Body".into(),
                },
                RigidBody::Dynamic,
            ))
            .id();
        let pending_body = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage,
                    path: "/Rover/Body".into(),
                },
                RigidBody::Kinematic,
                ShouldBeDynamic,
            ))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<RigidBody>(admitted_body),
            Some(&RigidBody::Dynamic)
        );
        assert_eq!(
            app.world().get::<RigidBody>(pending_body),
            Some(&RigidBody::Kinematic)
        );
        let fault = app
            .world()
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("ambiguous body identity with an admitted body faults the runtime");
        assert_eq!(fault.kind, "usd-dynamic-admission-duplicate-body");
    }
}

#[cfg(test)]
mod proxy_wheel_tests {
    use super::*;
    use bevy::time::Time;
    use std::time::Duration;

    /// Run `animate_proxy_physical_wheels` one tick against a chassis of the given
    /// body type moving along world −Z, returning the wheel's resulting
    /// `spin_angle` and the visual child's rotation.
    fn run_once(chassis_body: RigidBody) -> (f32, Quat) {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f64(0.1));
        app.insert_resource(time);

        let chassis = app
            .world_mut()
            .spawn((
                chassis_body,
                Position(DVec3::ZERO),
                // avian auto-adds `Rotation` to every RigidBody in the real app; the
                // hand-built test entity must carry it too now that the spin system
                // reconstructs the hub from the chassis pose (CQ-201 fix).
                Rotation::default(),
                ComputedCenterOfMass::default(),
                lunco_core_session::ReplicatedChassisMotion {
                    lin: DVec3::new(0.0, 0.0, -2.0), // 2 m/s along chassis forward (−Z)
                    ang: DVec3::ZERO,
                },
                lunco_core::MobilityRoot,
                lunco_port_core::OutputPorts::default(),
            ))
            .id();
        let visual = app.world_mut().spawn(Transform::default()).id();
        app.world_mut().spawn((
            PhysicalWheel {
                visual_entity: Some(visual),
                wheel_radius: 0.5,
                wheel_width: 0.3,
                axis_rot: Quat::IDENTITY,
                geometry_basis: Quat::IDENTITY,
                generated_visual: true,
                spin_angle: 0.0,
            },
            lunco_mobility::WheelBodyMount {
                body: chassis,
                local: lunco_core::DTransform::IDENTITY,
            },
            GlobalTransform::IDENTITY,
            Rotation::default(),
            ChildOf(chassis),
        ));

        app.add_systems(Update, animate_proxy_physical_wheels);
        app.update();

        let spin = app
            .world_mut()
            .query::<&PhysicalWheel>()
            .iter(app.world())
            .next()
            .unwrap()
            .spin_angle;
        let rot = app
            .world()
            .entity(visual)
            .get::<Transform>()
            .unwrap()
            .rotation;
        (spin, rot)
    }

    #[test]
    fn kinematic_proxy_spins_and_rotates_visual() {
        // v_long = 2 m/s, r = 0.5 → ω = 4 rad/s; one 0.1 s tick ⇒ |Δθ| = 0.4.
        let (spin, rot) = run_once(RigidBody::Kinematic);
        // spin_angle is wrapped to [0, TAU); measure the minimal circular distance.
        let wrapped = spin.rem_euclid(std::f32::consts::TAU);
        let circ = wrapped.min(std::f32::consts::TAU - wrapped);
        assert!(
            (circ - 0.4).abs() < 1e-3,
            "expected |spin|≈0.4, got {spin} (circ {circ})"
        );
        assert!(
            rot.angle_between(Quat::IDENTITY) > 1e-3,
            "visual child should be rotated, got {rot:?}"
        );
    }

    #[test]
    fn host_dynamic_chassis_is_noop() {
        // On the host the joint motor spins the body; this system must not touch
        // the wheel (else the visual double-rotates).
        let (spin, rot) = run_once(RigidBody::Dynamic);
        assert_eq!(spin, 0.0, "host chassis must be a no-op, got spin {spin}");
        assert_eq!(rot, Quat::IDENTITY, "host visual must be untouched");
    }

    #[test]
    fn replicated_wheel_is_noop() {
        // With per-link replication the wheel BODY carries the host's true world
        // rotation and the visual child inherits it; the proxy animator must
        // skip a `NetReplicate` wheel (else the visual spin double-applies).
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f64(0.1));
        app.insert_resource(time);

        let chassis = app
            .world_mut()
            .spawn((
                RigidBody::Kinematic,
                Position(DVec3::ZERO),
                Rotation::default(),
                ComputedCenterOfMass::default(),
                lunco_core_session::ReplicatedChassisMotion {
                    lin: DVec3::new(0.0, 0.0, -2.0),
                    ang: DVec3::ZERO,
                },
                lunco_core::MobilityRoot,
                lunco_port_core::OutputPorts::default(),
            ))
            .id();
        let visual = app.world_mut().spawn(Transform::default()).id();
        app.world_mut().spawn((
            PhysicalWheel {
                visual_entity: Some(visual),
                wheel_radius: 0.5,
                wheel_width: 0.3,
                axis_rot: Quat::IDENTITY,
                geometry_basis: Quat::IDENTITY,
                generated_visual: true,
                spin_angle: 0.0,
            },
            lunco_mobility::WheelBodyMount {
                body: chassis,
                local: lunco_core::DTransform::IDENTITY,
            },
            GlobalTransform::IDENTITY,
            Rotation::default(),
            ChildOf(chassis),
            // The discriminator under test: a per-link-replicated wheel.
            lunco_core_session::NetReplicate,
        ));

        app.add_systems(Update, animate_proxy_physical_wheels);
        app.update();

        let spin = app
            .world_mut()
            .query::<&PhysicalWheel>()
            .iter(app.world())
            .next()
            .unwrap()
            .spin_angle;
        let rot = app
            .world()
            .entity(visual)
            .get::<Transform>()
            .unwrap()
            .rotation;
        assert_eq!(
            spin, 0.0,
            "replicated wheel must be a no-op, got spin {spin}"
        );
        assert_eq!(
            rot,
            Quat::IDENTITY,
            "replicated wheel visual must be untouched"
        );
    }

    /// Run the proxy spin one tick with an explicit chassis angular velocity, a
    /// non-zero wheel mount offset, and an arbitrary wheel `GlobalTransform`
    /// translation — returns the resulting `spin_angle`.
    ///
    /// The carrier pose is read from avian `Position`/`Rotation` (identity here);
    /// the wheel's `GlobalTransform.translation` is what big_space rebases away
    /// from the origin. The hub is the carrier pose composed with the wheel's
    /// body mount (pure avian), so the spin is independent of
    /// `wheel_gtf_translation`.
    fn run_spin_with(ang: DVec3, mount_local: Vec3, wheel_gtf_translation: Vec3) -> f32 {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f64(0.1));
        app.insert_resource(time);

        let chassis = app
            .world_mut()
            .spawn((
                RigidBody::Kinematic,
                Position(DVec3::ZERO),
                Rotation::default(),
                ComputedCenterOfMass::default(),
                lunco_core_session::ReplicatedChassisMotion {
                    lin: DVec3::ZERO,
                    ang,
                },
                lunco_core::MobilityRoot,
                lunco_port_core::OutputPorts::default(),
            ))
            .id();
        let visual = app.world_mut().spawn(Transform::default()).id();
        app.world_mut().spawn((
            PhysicalWheel {
                visual_entity: Some(visual),
                wheel_radius: 0.5,
                wheel_width: 0.3,
                axis_rot: Quat::IDENTITY,
                geometry_basis: Quat::IDENTITY,
                generated_visual: true,
                spin_angle: 0.0,
            },
            lunco_mobility::WheelBodyMount {
                body: chassis,
                local: lunco_core::DTransform::new(
                    mount_local.as_dvec3(),
                    DQuat::IDENTITY,
                    DVec3::ONE,
                )
                .unwrap(),
            },
            GlobalTransform::from(Transform::from_translation(wheel_gtf_translation)),
            Rotation::default(),
            ChildOf(chassis),
        ));

        app.add_systems(Update, animate_proxy_physical_wheels);
        app.update();
        app.world_mut()
            .query::<&PhysicalWheel>()
            .iter(app.world())
            .next()
            .unwrap()
            .spin_angle
    }

    #[test]
    fn proxy_spin_is_floating_origin_invariant() {
        // CQ-201 regression. Chassis yaws about +Y at 1 rad/s; the hub sits 1 m out
        // along +X, so the lever arm feeds the hub velocity (ω × r) and thus the
        // rolling rate. The ONLY difference between the two runs is the wheel's
        // `GlobalTransform` translation — "near origin" (the true world hub pos) vs
        // "≈1 km away" (rebased by a big_space origin offset). A frame-correct
        // integrator must give the SAME spin for both; the old `gtf − pos.0` lever
        // gave wildly different answers (that was the bug, invisible near origin).
        let ang = DVec3::Y; // yaw 1 rad/s about +Y
        let mount = Vec3::new(1.0, 0.0, 0.0);

        let near = run_spin_with(ang, mount, /* true hub world pos */ mount);
        let far = run_spin_with(
            ang,
            mount,
            /* rebased 1 km along the sensitive axis */ mount - Vec3::new(1000.0, 0.0, 0.0),
        );

        assert!(
            (near - far).abs() < 1e-6,
            "spin must be floating-origin invariant: near={near} far={far} (Δ={})",
            (near - far).abs()
        );

        // And it must be the physically-correct value, not just self-consistent:
        // lever=(1,0,0), ω×r=(0,1,0)×(1,0,0)=(0,0,−1) ⇒ v_long=(0,0,−1)·(0,0,−1)=1;
        // rate ω=v_long/r=1/0.5=2; one 0.1 s tick with ROLL_SIGN=−1 ⇒ Δθ=−0.2.
        let wrapped = near.rem_euclid(std::f32::consts::TAU);
        let circ = wrapped.min(std::f32::consts::TAU - wrapped);
        assert!(
            (circ - 0.2).abs() < 1e-3,
            "expected |Δθ|≈0.2, got {near} (circ {circ})"
        );
    }

    #[test]
    fn net_override_vocabulary() {
        // Default / server / predictable: replicated, predictable (no override markers).
        assert_eq!(super::net_override_markers(None, None), (false, false));
        assert_eq!(
            super::net_override_markers(None, Some("server")),
            (false, false)
        );
        assert_eq!(
            super::net_override_markers(None, Some("predictable")),
            (false, false)
        );
        // Opt-out: excluded, not opaque.
        assert_eq!(
            super::net_override_markers(Some(false), None),
            (true, false)
        );
        assert_eq!(
            super::net_override_markers(None, Some("local")),
            (true, false)
        );
        // Opaque: replicated but never predicted.
        assert_eq!(
            super::net_override_markers(None, Some("opaque")),
            (false, true)
        );
        // Explicit include is not an exclusion.
        assert_eq!(
            super::net_override_markers(Some(true), None),
            (false, false)
        );
    }

    #[test]
    fn a_proxy_wheel_at_an_identity_carrier_sits_at_its_mount() {
        let mount = lunco_core::DTransform::new(
            DVec3::new(0.8, -0.3, 1.2),
            DQuat::from_rotation_x(0.2),
            DVec3::ONE,
        )
        .unwrap();
        let (p, q) = super::proxy_wheel_pose(DVec3::ZERO, DQuat::IDENTITY, &mount);
        assert!((p - mount.translation).length() < 1e-12, "p={p:?}");
        assert!(q.angle_between(mount.rotation) < 1e-12, "q={q:?}");
    }

    /// A rolling wheel turns about its axle in the sense that moves its top
    /// forward, whichever way the axle is authored, so the contact point is at
    /// rest on the ground.
    #[test]
    fn a_rolling_wheel_spins_with_its_contact_at_rest() {
        let (forward, up, radius, speed) = (DVec3::NEG_Z, DVec3::Y, 0.4, 2.0);
        for axle in [DVec3::X, DVec3::NEG_X] {
            let spin = super::rolling_spin(axle, forward, up, speed / radius);
            let contact_velocity = forward * speed + spin.cross(-up * radius);
            assert!(
                contact_velocity.length() < 1e-12,
                "{axle}: {contact_velocity}"
            );
        }
        assert_eq!(super::rolling_spin(up, forward, up, 5.0), DVec3::ZERO);
    }

    #[test]
    fn a_proxy_wheel_travels_and_turns_with_its_carrier() {
        // A carrier yawed 90° about +Y at a translated origin: the mount offset is
        // rotated into world space and added to the carrier position. A +90° yaw
        // maps local +Z → world +X (right-handed, Y-up).
        let carrier_pos = DVec3::new(10.0, 0.0, -5.0);
        let carrier_rot = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
        let mount = lunco_core::DTransform::new(
            DVec3::new(0.0, 0.0, 1.0), // 1 m forward in the carrier frame
            DQuat::IDENTITY,
            DVec3::ONE,
        )
        .unwrap();
        let (p, q) = super::proxy_wheel_pose(carrier_pos, carrier_rot, &mount);
        let expected = carrier_pos + DVec3::new(1.0, 0.0, 0.0);
        assert!(
            (p - expected).length() < 1e-9,
            "p={p:?}, expected {expected:?}"
        );
        // A steered carrier turns the wheel with it.
        assert!(q.angle_between(carrier_rot) < 1e-9, "q={q:?}");
    }
}
