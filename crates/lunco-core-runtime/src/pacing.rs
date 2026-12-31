//! Frame-pacing intent, shared across crates.
//!
//! Winit's `unfocused_mode` is a single global knob that several subsystems have
//! an opinion about, and the last writer each frame wins. The application pacer
//! re-pegs it from the explicit execution mode and active simulation state, so
//! a background realtime Twin gets a bounded cadence while recording/tests can
//! deliberately request Continuous updates.
//!
//! [`FramePacingDemand`] is how a subsystem states its cadence intent instead of
//! fighting over the knob. Overlapping requests are counted independently; callers
//! release only the cadence token they acquired.
//!
//! It lives in `lunco-core-runtime`, shared by animation/capture requesters and
//! the application pacer, without introducing a dependency between them.

use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Schedule lane for owners that discover newly admitted causal work. In
/// `PreUpdate` it runs after entity indexing and before the time spine; in
/// `FixedLast` it precedes closing the current Bevy fixed-loop burst so a
/// catch-up frame cannot start another tick before the owner prepares it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimulationProgressAdmissionSet;

/// Stable, owner-neutral key for data that a scenario needs before activation.
/// The producer namespace and identity are authored by the domain owner; the
/// runtime only tracks the state published for that exact key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimulationDependencyKey {
    pub owner: String,
    pub identity: String,
}

impl SimulationDependencyKey {
    /// Construct one dependency key, rejecting names that cannot identify an
    /// owner or an owner-scoped input.
    pub fn new(owner: impl Into<String>, identity: impl Into<String>) -> Result<Self, String> {
        let owner = owner.into();
        let identity = identity.into();
        if owner.trim().is_empty() || owner.trim() != owner {
            return Err(
                "simulation dependency owner must be non-empty and have no surrounding whitespace"
                    .to_owned(),
            );
        }
        if identity.trim().is_empty() || identity.trim() != identity {
            return Err(
                "simulation dependency identity must be non-empty and have no surrounding whitespace"
                    .to_owned(),
            );
        }
        Ok(Self { owner, identity })
    }
}

/// Readiness of one owner-published input required by a scenario plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimulationDependencyStatus {
    /// The current owner operation is preparing the requested input.
    Pending { operation_id: u64 },
    /// The owner committed the immutable source revision for this input.
    Ready { source_revision: u64 },
    /// The current owner operation reached a terminal failure.
    Failed {
        operation_id: u64,
        errors: Vec<String>,
    },
}

/// Current readiness facts published by domain owners for scenario admission.
/// This is not a work queue: producers keep their typed jobs and fence results
/// before publishing a terminal state, while scenarios hold their existing
/// preparation boundary until every declared key is ready.
#[derive(Resource, Debug, Default)]
pub struct SimulationDependencyStates {
    owners: BTreeSet<String>,
    states: BTreeMap<SimulationDependencyKey, SimulationDependencyStatus>,
    revision: u64,
}

impl SimulationDependencyStates {
    /// Register a producer namespace. Repeated registration is idempotent.
    pub fn register_owner(&mut self, owner: impl Into<String>) -> Result<bool, String> {
        let owner = owner.into();
        if owner.trim().is_empty() {
            return Err("simulation dependency owner must not be empty".to_owned());
        }
        let inserted = self.owners.insert(owner);
        if inserted {
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(inserted)
    }

    /// Whether an owner namespace has a producer in this application.
    pub fn owner_is_registered(&self, owner: &str) -> bool {
        self.owners.contains(owner)
    }

    /// Publish a state transition. The revision changes only when the visible
    /// state changes, so waiting owners can resume from owner commits without
    /// polling on every simulation tick.
    pub fn publish(
        &mut self,
        key: SimulationDependencyKey,
        status: SimulationDependencyStatus,
    ) -> Result<bool, String> {
        if !self.owners.contains(&key.owner) {
            return Err(format!(
                "simulation dependency owner `{}` is not registered",
                key.owner
            ));
        }
        if self.states.get(&key) == Some(&status) {
            return Ok(false);
        }
        self.states.insert(key, status);
        self.revision = self.revision.wrapping_add(1);
        Ok(true)
    }

    /// Retire one dependency after its producer's identity leaves scope.
    pub fn retire(&mut self, key: &SimulationDependencyKey) -> bool {
        if self.states.remove(key).is_none() {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Read the currently committed state for an exact owner key.
    pub fn status(&self, key: &SimulationDependencyKey) -> Option<&SimulationDependencyStatus> {
        self.states.get(key)
    }

    /// Revision incremented by every visible state publication or retirement.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

/// How the host drives the simulation application.
///
/// This is execution policy, not another simulation clock. `Realtime` lets the
/// host derive virtual time from the wall clock; `MaxSpeed` tells a headless
/// host to feed the fixed lattice explicitly and run the Bevy schedule without
/// a wall-clock wait. The fixed timestep, transport rate, and co-simulation
/// barrier remain the same in both modes.
#[derive(
    Resource,
    Reflect,
    serde::Serialize,
    serde::Deserialize,
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
)]
#[reflect(Resource)]
pub enum SimulationExecutionMode {
    /// Use the host's normal wall-clock pacing.
    #[default]
    Realtime,
    /// Advance one fixed simulation duration per host update, as fast as the
    /// CPU and causal participants permit.
    MaxSpeed,
}

/// Outstanding cadence requests from systems that animate or record frames.
///
/// Realtime requests select the host's bounded fixed-Hz cadence while unfocused.
/// Continuous requests are reserved for explicit max-speed work such as offline
/// frame recording. Focused windows remain paced by the focused update mode.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct FramePacingDemand {
    realtime: u32,
    continuous: u32,
}

impl FramePacingDemand {
    /// Request the bounded realtime cadence until this request is released.
    pub fn acquire_realtime(&mut self) {
        self.realtime = self.realtime.saturating_add(1);
    }

    /// Release one bounded realtime cadence request.
    pub fn release_realtime(&mut self) {
        self.realtime = self.realtime.saturating_sub(1);
    }

    /// Request continuous updates until this request is released.
    pub fn acquire_continuous(&mut self) {
        self.continuous = self.continuous.saturating_add(1);
    }

    /// Release one continuous update request.
    pub fn release_continuous(&mut self) {
        self.continuous = self.continuous.saturating_sub(1);
    }

    /// Whether at least one subsystem needs the bounded realtime cadence.
    pub fn realtime_wanted(&self) -> bool {
        self.realtime > 0
    }

    /// Whether at least one subsystem explicitly needs continuous updates.
    pub fn continuous_wanted(&self) -> bool {
        self.continuous > 0
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FramePacingDemand, SimulationBarrierParticipants, SimulationDependencyKey,
        SimulationDependencyStates, SimulationDependencyStatus,
    };
    use bevy::prelude::Entity;

    #[test]
    fn cadence_requests_are_independent_and_saturating() {
        let mut demand = FramePacingDemand::default();
        demand.acquire_realtime();
        demand.acquire_realtime();
        demand.acquire_continuous();

        assert!(demand.realtime_wanted());
        assert!(demand.continuous_wanted());

        demand.release_realtime();
        assert!(demand.realtime_wanted());
        demand.release_realtime();
        demand.release_realtime();
        assert!(!demand.realtime_wanted());
        assert!(demand.continuous_wanted());
    }

    #[test]
    fn scenario_access_plans_replace_per_owner_without_changing_clock_membership() {
        let scenario_a = Entity::from_raw_u32(1).unwrap();
        let scenario_b = Entity::from_raw_u32(2).unwrap();
        let modelica_a = Entity::from_raw_u32(11).unwrap();
        let modelica_b = Entity::from_raw_u32(12).unwrap();
        let independent = Entity::from_raw_u32(13).unwrap();
        let mut participants = SimulationBarrierParticipants::default();
        participants.replace([modelica_a]);
        participants.replace_modelica_entities([modelica_a, modelica_b]);

        participants.replace_scenario_plan(
            scenario_a,
            [modelica_a],
            [independent],
            [independent],
            ["EntitiesInRadius".to_owned()],
        );
        participants.replace_scenario_plan(
            scenario_b,
            [modelica_b],
            [],
            [],
            std::iter::empty::<String>(),
        );
        assert!(participants.requires_barrier(modelica_a));
        assert!(participants.requires_barrier(modelica_b));
        assert!(!participants.requires_barrier(independent));
        assert!(participants.scenario_declares_read(scenario_a, independent));
        assert!(participants.scenario_declares_write(scenario_a, independent));
        assert!(participants.scenario_declares_query_read(scenario_a, "EntitiesInRadius"));
        assert!(!participants.scenario_declares_query_read(scenario_a, "Raycast"));

        participants.remove_scenario_dependencies(scenario_a);
        assert!(participants.requires_barrier(modelica_a));
        assert!(participants.requires_barrier(modelica_b));
        assert!(!participants.scenario_declares_read(scenario_a, independent));
        assert!(!participants.scenario_declares_query_read(scenario_a, "EntitiesInRadius"));

        participants.remove_scenario_dependencies(scenario_b);
        assert!(participants.requires_barrier(modelica_b));
        assert!(!participants.scenario_declares_dependency(scenario_b, modelica_b));
    }

    #[test]
    fn scenario_runtime_discovered_modelica_access_preserves_shared_clock() {
        let scenario = Entity::from_raw_u32(1).unwrap();
        let modelica = Entity::from_raw_u32(11).unwrap();
        let spawned_modelica = Entity::from_raw_u32(12).unwrap();
        let mut participants = SimulationBarrierParticipants::default();
        participants.replace(std::iter::empty());
        participants.replace_modelica_entities([modelica, spawned_modelica]);
        participants.replace_scenario_plan(
            scenario,
            [modelica],
            [],
            [],
            std::iter::empty::<String>(),
        );

        assert!(participants.requires_barrier(modelica));
        assert!(participants.requires_barrier(spawned_modelica));
        assert_eq!(
            participants.add_scenario_read(scenario, spawned_modelica),
            Some(true)
        );
        assert_eq!(
            participants.add_scenario_write(scenario, spawned_modelica),
            Some(true)
        );
        assert!(participants.scenario_declares_read(scenario, spawned_modelica));
        assert!(participants.scenario_declares_write(scenario, spawned_modelica));
        assert!(participants.requires_barrier(spawned_modelica));

        participants.remove_scenario_dependencies(scenario);
        assert!(participants.requires_barrier(modelica));
        assert!(participants.requires_barrier(spawned_modelica));
    }

    #[test]
    fn participant_clock_membership_does_not_require_a_scenario_plan() {
        let scenario = Entity::from_raw_u32(1).unwrap();
        let modelica_a = Entity::from_raw_u32(11).unwrap();
        let modelica_b = Entity::from_raw_u32(12).unwrap();
        let mut participants = SimulationBarrierParticipants::default();
        participants.replace(std::iter::empty());
        participants.replace_modelica_entities([modelica_a, modelica_b]);

        assert!(participants.requires_barrier(modelica_a));
        assert!(participants.requires_barrier(modelica_b));

        participants.replace_scenario_plan(
            scenario,
            [modelica_b],
            [],
            [],
            std::iter::empty::<String>(),
        );
        assert!(participants.requires_barrier(modelica_a));
        assert!(participants.requires_barrier(modelica_b));
    }

    #[test]
    fn scenario_dependency_revisions_follow_owner_state_changes() {
        let key = SimulationDependencyKey::new("sysml.twin-analysis", "twin://school")
            .expect("stable owner key");
        let other = SimulationDependencyKey::new("sysml.twin-analysis", "twin://other")
            .expect("distinct Twin key");
        let mut states = SimulationDependencyStates::default();

        assert!(states.register_owner("sysml.twin-analysis").unwrap());
        assert!(
            states
                .publish(
                    key.clone(),
                    SimulationDependencyStatus::Pending { operation_id: 7 },
                )
                .unwrap()
        );
        let pending_revision = states.revision();
        assert!(
            !states
                .publish(
                    key.clone(),
                    SimulationDependencyStatus::Pending { operation_id: 7 },
                )
                .unwrap()
        );
        assert_eq!(states.revision(), pending_revision);
        assert!(
            states
                .publish(
                    other.clone(),
                    SimulationDependencyStatus::Ready { source_revision: 9 },
                )
                .unwrap()
        );
        assert_eq!(
            states.status(&key),
            Some(&SimulationDependencyStatus::Pending { operation_id: 7 })
        );
        assert!(
            states
                .publish(
                    key.clone(),
                    SimulationDependencyStatus::Ready {
                        source_revision: 12
                    },
                )
                .unwrap()
        );
        assert_eq!(
            states.status(&key),
            Some(&SimulationDependencyStatus::Ready {
                source_revision: 12
            })
        );
        assert!(states.retire(&key));
        assert_eq!(states.status(&key), None);
        assert!(states.status(&other).is_some());
    }

    #[test]
    fn dependency_owner_registration_is_idempotent_and_revisioned() {
        let mut states = SimulationDependencyStates::default();
        assert!(states.register_owner("sysml.twin-analysis").unwrap());
        let registered_revision = states.revision();
        assert!(!states.register_owner("sysml.twin-analysis").unwrap());
        assert_eq!(states.revision(), registered_revision);
        assert!(states.owner_is_registered("sysml.twin-analysis"));
        assert!(!states.owner_is_registered("sysml.doc-analysis"));
        assert!(states.register_owner("").is_err());
        assert!(SimulationDependencyKey::new(" sysml.twin-analysis", "school").is_err());
        assert!(SimulationDependencyKey::new("sysml.twin-analysis", " ").is_err());
    }
}

/// Fixed-step barrier between live simulation participants.
///
/// A participant may execute its solver off-thread, but the deterministic
/// shared simulation must not advance while the result for its next
/// communication point is in flight. The participant bridge raises `held`
/// before dispatching a step and clears it when the result lands. The time
/// spine gates the next complete fixed cycle, so SimTick, Rhai, controllers,
/// co-simulation propagation, and Avian share one barrier.
///
/// Every active projected participant synchronizes at its declared communication
/// points. The topology starts unresolved and fails closed during projection.
/// The time spine gates fixed execution while retaining elapsed pacing demand;
/// user pause separately freezes that demand.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct SimulationBarrier {
    /// Whether the next shared simulation step must wait for a participant result.
    pub held: bool,
    /// Number of live compiled participants measured on the last fixed tick.
    pub active_participants: usize,
    /// Number of live participants synchronized on the shared clock.
    pub shared_clock_participants: usize,
    /// Largest target/current clock gap on the last fixed tick.
    pub worst_lag_secs: f64,
    /// Participant responsible for `worst_lag_secs`.
    pub worst_entity: Option<Entity>,
}

/// The authoritative set of participants that must synchronize with the
/// shared fixed-step world.
///
/// Every projected Modelica participant synchronizes at its communication
/// points. The reverse causal closure is retained for topology diagnostics;
/// an absent force consumer does not make a participant asynchronous. Scenario
/// access plans authorize reads and writes independently of synchronization.
///
/// `topology_ready == false` means the graph is not trustworthy yet. Consumers
/// must then treat every live Modelica participant as coupled. This avoids
/// releasing the world during scene loading merely because the graph has not
/// been projected yet.
#[derive(Resource, Debug, Clone, Default)]
pub struct SimulationBarrierParticipants {
    pub topology_ready: bool,
    /// Reverse causal closure of native state sinks, for topology diagnostics.
    pub entities: EntityHashSet,
    /// Live Modelica participants, projected by the co-simulation owner. This
    /// lets generic scripting validate a declared dependency without depending
    /// on Modelica types. All members share the fixed-step barrier.
    pub modelica_entities: EntityHashSet,
    /// Modelica and generic entity access sets named by each active scenario's
    /// simulation_dependencies hook. The scenario owner replaces the full plan
    /// on recompile, detach, or despawn.
    scenario_plans: HashMap<Entity, ScenarioEntityAccess>,
    scenario_plan_revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ScenarioEntityAccess {
    modelica: EntityHashSet,
    reads: EntityHashSet,
    writes: EntityHashSet,
    query_reads: BTreeSet<String>,
}

/// Borrowed inspection of one committed scenario authorization plan.
/// These sets describe permitted access, not observed port transfers.
#[derive(Debug, Clone, Copy)]
pub struct ScenarioAccessPlan<'a> {
    /// Declared Modelica entities; each grant authorizes reads and writes.
    pub modelica: &'a EntityHashSet,
    /// Additional directional entity read grants.
    pub reads: &'a EntityHashSet,
    /// Additional directional entity write grants.
    pub writes: &'a EntityHashSet,
    /// Broad query providers explicitly admitted by this plan.
    pub query_reads: &'a BTreeSet<String>,
}

impl ScenarioEntityAccess {
    fn inspect(&self) -> ScenarioAccessPlan<'_> {
        ScenarioAccessPlan {
            modelica: &self.modelica,
            reads: &self.reads,
            writes: &self.writes,
            query_reads: &self.query_reads,
        }
    }
}

/// Owner namespace for an operation that must finish before authoritative
/// simulation time advances. Operation ids are allocated by their owner and
/// remain attached to prepared work through its terminal result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SimulationProgressOwner {
    /// The first scene of the session is chosen but its load has not begun.
    StartScene,
    /// Scene load, restart, or clear lifecycle transaction.
    SceneLifecycle,
    /// Runtime USD reference topology admission.
    SceneReferences,
    /// Live projection of an authored USD document revision.
    UsdDocumentProjection,
    /// Resolve new composition dependencies before an atomic document edit.
    UsdDocumentAuthoring,
    /// Preparation and replacement of an authored dependent USD stage.
    UsdDependentStageProjection,
    /// Native asset address preparation and its exact live USD projection.
    UsdNativeAssetPreparation,
    /// Discovery of the mounted USD stage's Modelica domain roots.
    UsdDomainDiscovery,
    /// Preparation of an authored USD Modelica domain network.
    UsdDomainProjection,
    /// Preparation of current USD simulation topology facts.
    UsdSimulationTopology,
    /// Admission of the mounted scene's physical bodies and joints.
    UsdPhysicsAdmission,
    /// Authored terrain data and collider preparation.
    TerrainPreparation,
    /// Declared data consumed by the current composed scene.
    SceneDatasets,
    /// Resident collision support required by the active physical assemblies.
    TerrainColliderAdmission,
    /// Body-demanded planetary globe/collar collision support.
    GlobeColliderAdmission,
    /// USD document source preparation and revision admission.
    DocumentPreparation,
    /// Modelica source/interface preparation.
    ModelicaPreparation,
    /// External FMI archive/instance preparation and communication transactions.
    FmiExecution,
    /// Rhai parse/import preparation.
    ScriptPreparation,
    /// Authored scenario source and recursive asset-import loading, before
    /// the full startup actor set can be compiled and initialized.
    ScriptSourcePreparation,
    /// Active Twin Rhai policy source preparation.
    TwinPolicyPreparation,
    /// Native physics integration cannot consume this shared cycle.
    PhysicsIntegration,
    /// A scene interaction owns an uncommitted physical edit.
    SceneInteraction,
    /// The window has not drawn the new scene's first complete frame.
    ScenePresentation,
}

/// Stable owner and operation identity for one simulation-progress hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimulationProgressKey {
    pub owner: SimulationProgressOwner,
    pub operation_id: u64,
}

impl SimulationProgressKey {
    /// The selected scene owns one declaration-completeness gate.
    pub const fn scene_datasets() -> Self {
        Self {
            owner: SimulationProgressOwner::SceneDatasets,
            operation_id: 0,
        }
    }

    /// Key native physics admission to this World's single Avian integration owner.
    pub const fn physics_integration() -> Self {
        Self {
            owner: SimulationProgressOwner::PhysicsIntegration,
            operation_id: 0,
        }
    }

    /// Key the application scene interaction's atomic physical edit session.
    pub const fn scene_interaction() -> Self {
        Self {
            owner: SimulationProgressOwner::SceneInteraction,
            operation_id: 0,
        }
    }

    /// Key the wait for the session's first scene. There is one per session.
    pub const fn start_scene() -> Self {
        Self {
            owner: SimulationProgressOwner::StartScene,
            operation_id: 0,
        }
    }

    /// Key the hold to the scene lifecycle transaction that owns preparation.
    pub const fn scene_transition(id: lunco_core::SceneTransitionId) -> Self {
        Self {
            owner: SimulationProgressOwner::SceneLifecycle,
            operation_id: id.get(),
        }
    }

    /// Key the wait for the window's first complete frame to the transaction
    /// that loaded the scene.
    pub const fn scene_presentation(id: lunco_core::SceneTransitionId) -> Self {
        Self {
            owner: SimulationProgressOwner::ScenePresentation,
            operation_id: id.get(),
        }
    }

    /// Key Modelica preparation to the exact live participant entity.
    ///
    /// A participant has at most one active preparation at a time; worker
    /// results are independently fenced by its `session_id` before this hold
    /// can be released. `Entity::to_bits` includes the generation, so a later
    /// entity reusing the same index cannot release this operation.
    pub fn modelica_participant(entity: Entity) -> Self {
        Self {
            owner: SimulationProgressOwner::ModelicaPreparation,
            operation_id: entity.to_bits(),
        }
    }

    /// Key terrain preparation to the exact live terrain entity.
    ///
    /// The terrain owner keeps this hold through asynchronous DEM preparation
    /// and releases it only after the authoritative height field/collider is
    /// committed or the operation reaches a terminal failure. Entity
    /// generation prevents a stale result from releasing a later entity that
    /// reused the same index.
    pub fn terrain_preparation(entity: Entity) -> Self {
        Self {
            owner: SimulationProgressOwner::TerrainPreparation,
            operation_id: entity.to_bits(),
        }
    }

    /// Key the single in-flight projection slot to its stable document id.
    /// The USD owner separately fences release by projected document
    /// generation, so a stale projection cannot release a newer revision.
    pub const fn usd_document_projection(document_id: u64) -> Self {
        Self {
            owner: SimulationProgressOwner::UsdDocumentProjection,
            operation_id: document_id,
        }
    }

    /// Key live USD simulation-topology preparation to its mounted stage root.
    pub const fn usd_simulation_topology(stage_root: Entity) -> Self {
        Self {
            owner: SimulationProgressOwner::UsdSimulationTopology,
            operation_id: stage_root.to_bits(),
        }
    }

    /// Key initial USD Modelica domain projection to its network-root entity.
    pub fn usd_domain_projection(root: Entity) -> Self {
        Self {
            owner: SimulationProgressOwner::UsdDomainProjection,
            operation_id: root.to_bits(),
        }
    }

    /// The domain owner has one discovery queue for the current mounted scene.
    pub const fn usd_domain_discovery() -> Self {
        Self {
            owner: SimulationProgressOwner::UsdDomainDiscovery,
            operation_id: 0,
        }
    }

    /// Key physical admission to the mounted USD scene that owns its bodies.
    pub fn usd_physics_admission(stage_root: Entity) -> Self {
        Self {
            owner: SimulationProgressOwner::UsdPhysicsAdmission,
            operation_id: stage_root.to_bits(),
        }
    }

    /// Key active Twin policy preparation to its owner-allocated operation.
    pub const fn twin_policy_preparation(operation_id: u64) -> Self {
        Self {
            owner: SimulationProgressOwner::TwinPolicyPreparation,
            operation_id,
        }
    }
}

/// User-visible reason why the causal simulation is waiting for preparation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationProgressBlocker {
    pub key: SimulationProgressKey,
    pub reason: String,
}

/// Reason-keyed admission gate for preparation, native readiness and uncommitted
/// scene interactions that change which state exists at a simulation boundary.
///
/// The gate is event driven: each owner acquires one key when its operation is
/// admitted and releases that exact key after a committed or failed terminal
/// result. Duplicate acquisition is idempotent; a stale completion cannot
/// release another operation's hold. Per-step Modelica causality remains in
/// [`SimulationBarrier`], whose worker handshake is a separate fixed-step
/// synchronization contract.
#[derive(Resource, Debug, Default)]
pub struct SimulationProgress {
    blockers: BTreeMap<SimulationProgressKey, SimulationProgressBlocker>,
}

impl SimulationProgress {
    /// Acquire an operation's admission hold. Returns `true` only when the key
    /// is newly admitted, keeping duplicate lifecycle notifications idempotent.
    pub fn acquire(&mut self, key: SimulationProgressKey, reason: impl Into<String>) -> bool {
        if self.blockers.contains_key(&key) {
            return false;
        }
        self.blockers.insert(
            key,
            SimulationProgressBlocker {
                key,
                reason: reason.into(),
            },
        );
        true
    }

    /// Release only the exact operation that reached its terminal result.
    pub fn release(&mut self, key: SimulationProgressKey) -> bool {
        self.blockers.remove(&key).is_some()
    }

    /// Whether the exact operation currently owns a simulation-progress hold.
    pub fn contains(&self, key: SimulationProgressKey) -> bool {
        self.blockers.contains_key(&key)
    }

    /// Update the visible reason while the same operation remains held.
    pub fn update_reason(&mut self, key: SimulationProgressKey, reason: impl Into<String>) -> bool {
        let Some(blocker) = self.blockers.get_mut(&key) else {
            return false;
        };
        let reason = reason.into();
        if blocker.reason == reason {
            return false;
        }
        blocker.reason = reason;
        true
    }

    /// Whether an admitted operation currently prevents authoritative ticks.
    pub fn is_held(&self) -> bool {
        !self.blockers.is_empty()
    }

    /// Whether the simulation itself is still preparing: any hold but the one
    /// for the window's first frame. The window draws that frame only once this
    /// is false, so what it waits for must not include its own wait.
    pub fn is_preparing(&self) -> bool {
        self.blockers
            .keys()
            .any(|key| key.owner != SimulationProgressOwner::ScenePresentation)
    }

    /// Release the first-frame hold of every scene up to `generation`.
    pub fn release_scene_presentation(&mut self, generation: u64) {
        self.blockers.retain(|key, _| {
            key.owner != SimulationProgressOwner::ScenePresentation || key.operation_id > generation
        });
    }

    /// Ordered explanations for UI, status, and diagnostics.
    pub fn blockers(&self) -> impl Iterator<Item = &SimulationProgressBlocker> {
        self.blockers.values()
    }
}

impl SimulationBarrierParticipants {
    /// Changes only when a scenario plan is committed, extended or retired.
    pub fn scenario_plan_revision(&self) -> u64 {
        self.scenario_plan_revision
    }

    /// Inspect an admitted plan. Missing, failed and retired plans return None.
    pub fn scenario_access_plan(&self, scenario: Entity) -> Option<ScenarioAccessPlan<'_>> {
        self.scenario_plans
            .get(&scenario)
            .map(ScenarioEntityAccess::inspect)
    }

    /// Iterate committed plans without copying their access sets.
    /// Presentation consumers choose stable authored identities for ordering.
    pub fn scenario_access_plans(&self) -> impl Iterator<Item = (Entity, ScenarioAccessPlan<'_>)> {
        self.scenario_plans
            .iter()
            .map(|(entity, plan)| (*entity, plan.inspect()))
    }

    #[inline]
    pub fn requires_barrier(&self, entity: Entity) -> bool {
        !self.topology_ready || self.modelica_entities.contains(&entity)
    }

    /// Whether `scenario` declares `participant` in its committed Rhai plan.
    ///
    /// Solver synchronization does not grant a scenario access to a participant.
    pub fn scenario_declares_dependency(&self, scenario: Entity, participant: Entity) -> bool {
        self.scenario_plans.get(&scenario).is_some_and(|plan| {
            plan.modelica.contains(&participant) || plan.reads.contains(&participant)
        })
    }

    /// Whether this scenario placed a Modelica entity in the shared access set.
    pub fn scenario_declares_modelica_dependency(
        &self,
        scenario: Entity,
        participant: Entity,
    ) -> bool {
        self.scenario_plans
            .get(&scenario)
            .is_some_and(|plan| plan.modelica.contains(&participant))
    }

    /// Whether this scenario declared a generic live-entity read.
    pub fn scenario_declares_read(&self, scenario: Entity, entity: Entity) -> bool {
        self.scenario_plans
            .get(&scenario)
            .is_some_and(|plan| plan.reads.contains(&entity))
    }

    /// Whether this scenario declared a generic live-entity write.
    pub fn scenario_declares_write(&self, scenario: Entity, entity: Entity) -> bool {
        self.scenario_plans
            .get(&scenario)
            .is_some_and(|plan| plan.writes.contains(&entity))
    }

    /// Whether this scenario declares a provider that reads a broad owner
    /// snapshot during simulation.
    pub fn scenario_declares_query_read(&self, scenario: Entity, name: &str) -> bool {
        self.scenario_plans
            .get(&scenario)
            .is_some_and(|plan| plan.query_reads.contains(name))
    }

    pub fn replace(&mut self, entities: impl IntoIterator<Item = Entity>) {
        self.entities.clear();
        self.entities.extend(entities);
        self.topology_ready = true;
    }

    /// Replace the current Modelica population while preserving topology
    /// diagnostics and scenario access plans.
    pub fn replace_modelica_entities(&mut self, entities: impl IntoIterator<Item = Entity>) {
        self.modelica_entities.clear();
        self.modelica_entities.extend(entities);
    }

    /// Commit one scenario's resolved access plan. Scenario preparation owns
    /// its separate progress hold until initialization completes.
    pub fn replace_scenario_plan(
        &mut self,
        scenario: Entity,
        modelica: impl IntoIterator<Item = Entity>,
        reads: impl IntoIterator<Item = Entity>,
        writes: impl IntoIterator<Item = Entity>,
        query_reads: impl IntoIterator<Item = String>,
    ) {
        let plan = ScenarioEntityAccess {
            modelica: modelica.into_iter().collect(),
            reads: reads.into_iter().collect(),
            writes: writes.into_iter().collect(),
            query_reads: query_reads.into_iter().collect(),
        };
        if self.scenario_plans.get(&scenario) != Some(&plan) {
            self.scenario_plans.insert(scenario, plan);
            self.scenario_plan_revision = self.scenario_plan_revision.wrapping_add(1);
        }
    }

    /// Add one runtime-discovered read to a committed scenario plan.
    ///
    /// This covers entity identities materialized by an ordered simulation
    /// command after the static dependency plan was resolved.
    pub fn add_scenario_read(&mut self, scenario: Entity, entity: Entity) -> Option<bool> {
        let inserted = self.scenario_plans.get_mut(&scenario)?.reads.insert(entity);
        if inserted {
            self.scenario_plan_revision = self.scenario_plan_revision.wrapping_add(1);
        }
        Some(inserted)
    }

    /// Add one runtime-discovered write to a committed scenario plan.
    pub fn add_scenario_write(&mut self, scenario: Entity, entity: Entity) -> Option<bool> {
        let inserted = self
            .scenario_plans
            .get_mut(&scenario)?
            .writes
            .insert(entity);
        if inserted {
            self.scenario_plan_revision = self.scenario_plan_revision.wrapping_add(1);
        }
        Some(inserted)
    }

    /// Remove one scenario's access plan.
    pub fn remove_scenario_dependencies(&mut self, scenario: Entity) {
        if self.scenario_plans.remove(&scenario).is_some() {
            self.scenario_plan_revision = self.scenario_plan_revision.wrapping_add(1);
        }
    }

    /// Clear all scenario contributions after a shared scripting contract is
    /// replaced. The next lifecycle pass will rebuild them from current source.
    pub fn clear_scenario_dependencies(&mut self) {
        if !self.scenario_plans.is_empty() {
            self.scenario_plans.clear();
            self.scenario_plan_revision = self.scenario_plan_revision.wrapping_add(1);
        }
    }

    /// Whether this entity is a live Modelica participant in the latest
    /// co-simulation projection.
    pub fn is_modelica_participant(&self, entity: Entity) -> bool {
        self.modelica_entities.contains(&entity)
    }
}
