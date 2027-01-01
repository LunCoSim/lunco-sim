//! Core types and plugins for the LunCo simulation.
//!
//! This crate provides the dependency-light engine substrate: foundational
//! components, resources, typed commands, scene lifecycle, and core plugin
//! registration. BigSpace topology and coordinate conversion live in
//! [`lunco_spatial`], so consumers that need only engine semantics do not
//! compile the spatial implementation.

// The shared `#[Command]` macro addresses this crate through
// `::lunco_core`, including when it expands here. This self-alias keeps core
// commands on exactly the same macro/reflection path as plugin commands.
extern crate self as lunco_core;

pub mod assembly;
/// Stamped product and source identity supplied by an application host.
pub mod build_identity;
/// Runtime command markers, reflection, and result storage.
/// The shape every locally- or remotely-originated mutation flows
/// through.
pub mod commands;
pub mod component_changes;
pub mod cycles;
pub mod derived;
pub mod entity_index;
pub mod faults;
/// M1 — deterministic identity from `Provenance`. The only place network
/// ids are *derived*; the session identity-admission system is the only place they
/// are *minted*.
pub mod identity;
/// Shared semantic labels for UI, API, and scripting presentation.
pub mod labels;
/// Architectural marker components shared by engine subsystems.
pub mod markers;
pub mod math;
pub mod physics_state;
pub mod programs;
/// Typed requests and lifecycle edges for scene ownership and transitions.
pub mod scene;
pub mod scene_lifecycle;

pub mod events;

pub mod mobility;
/// Generic authored-model invalidation shared by all backend adapters.
pub mod model_state;
pub mod tools;

pub use assembly::{
    AssemblyComponent, AssemblyError, AssemblyLink, AssemblyPlan, AssemblyPort, ComponentId,
    ComponentKind, PortId, PortKind,
};
pub use build_identity::BuildIdentity;
pub use commands::{
    ActiveCommandId, ApiCommandMarker, CommandDeclaration, CommandOrigin, CommandOutcome,
    CommandResults, CommandSettled, DeferredCommandAppExt, DeferredCommands, EditIntent,
    HandledCommands, LocalCommandRoute, OwnedCommand, PendingApiRequest, SpawnEntity, WorldOwner,
    observe_command_occurrence, observe_command_route,
};
pub use component_changes::{ComponentChanges, ComponentChangesAppExt};
pub use cycles::{
    RuntimeClock, RuntimeCycle, RuntimeCycleSet, RuntimeExecutionContext,
    RuntimeExecutionContextError, RuntimePhase, RuntimeProducerStamp, RuntimeRoute, RuntimeScope,
    WithoutPictures,
};
pub use derived::RebuildOnChange;
pub use entity_index::{GlobalEntityIndex, SharedEntityId};
pub use events::{CommandOccurred, RuntimeError, SubsystemStateChanged, trigger_runtime_error};
pub use faults::{
    DiagnosticSeverity, PresentationFaults, RuntimeDiagnostic, RuntimeDiagnostics, RuntimeFault,
    RuntimeFaults,
};
pub use identity::Provenance;
pub use labels::{entity_display_name, humanize_identifier};
pub use markers::{
    CELESTIAL_COLLISION_LAYER, CatalogEntryId, EmbeddedScenarioPath, EmbeddedScenarioSource,
    HorizonShadowTerrain, NON_PHYSICAL_QUERY_LAYERS, PhysicsPoseAuthoritative,
    SOLAR_ANGULAR_DIAMETER_DEG, ScenarioProgramPrim, ScriptParams, SunAngularDiameter,
    TRIGGER_COLLISION_LAYER, TriggerZone, UsdPrimKind,
};
pub use markers::{NoSelectionBounds, SimulationObjectPaused};
pub use math::{
    CoordinateTransform, CoordinateTransformError, DTransform, FramedPose, FramedPosition,
};
pub use mobility::Mobility;
pub use model_state::ModelStateRevision;
pub use physics_state::*;
pub use scene::{
    InteractionLifetime, SceneOwnerRetired, SceneReplacementPending, SceneTransition,
    SceneTransitionAdmission, SceneTransitionAdmitted, SceneTransitionCommitted,
    SceneTransitionCompleted, SceneTransitionCoordinator, SceneTransitionFailed,
    SceneTransitionFailureKind, SceneTransitionId, SceneTransitionIntent, SceneTransitionRequest,
    SceneTransitionStarted,
};
pub use scene_lifecycle::{
    AppSceneExt, SceneMountState, SceneOwned, SceneParent, SceneResource, SceneTeardown,
    run_scene_teardown, run_scene_teardown_with_entities,
};

// ── Typed Command Macros ──────────────────────────────────────────────────────
//
// Import these in your crate for clean usage:
//   use lunco_core::{Command, on_command, register_commands};
//
// #[Command]
//   → struct becomes #[derive(Event, Reflect, Clone, Debug)]
//
// #[on_command(StructName)]
//   → fn wrapped with On<T>; emits an internal registration helper
//     (don't call it by hand — list the observer below)
//
// register_commands!(fn_a, mod::fn_b)
//   → generates pub fn register_all_commands(app) that wires every
//     listed observer up. Entries may be bare idents or module paths.

#[doc(hidden)]
pub use inventory as __inventory;
pub use lunco_command_macro::{Command, on_command, register_commands};

/// Re-exported `serde` so the `#[Command]` proc-macro can reference it
/// via an absolute path (`::lunco_core::serde::*`). Crates using
/// `#[Command]` do not need their own `serde` dependency — they get it
/// transitively through `lunco-core`.
pub use serde;

use bevy::prelude::*;

/// Stable identity for entities across the simulation and API.
///
/// A **53-bit** identifier, safe as a raw Number in JavaScript/JSON without
/// precision loss. Ids are no longer minted ad-hoc: the field is **private**
/// and there is no public `new()`/`Default`. An id is produced in exactly one
/// of two ways, both admitted by the session-layer identity system:
/// - **derived** from [`Provenance`] (Content/Derived) — deterministic, same on
///   every peer, no coordination;
/// - **server-allocated** ([`Provenance::Authoritative`]) via `lunco-id`,
///   then replicated down.
///
/// [`from_raw`](Self::from_raw) reconstructs an id from a value already known
/// (the API boundary resolving a wire `u64`, deserialization) — it does not
/// *mint*.
#[derive(
    Component,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Reflect,
    serde::Serialize,
    serde::Deserialize,
)]
#[component(
    immutable,
    on_insert = entity_index::index_id,
    on_discard = entity_index::unindex_id
)]
#[reflect(Component)]
pub struct GlobalEntityId(u64);

impl GlobalEntityId {
    /// Read the raw 53-bit value (e.g. to put on the wire or into JSON).
    pub fn get(&self) -> u64 {
        self.0
    }

    /// Reconstruct an id from a value that already exists — a wire/JSON `u64`
    /// the API layer is resolving back to an [`Entity`], or serde. This is
    /// *reconstruction*, not minting: callers must not pass freshly-invented
    /// numbers here (attach a [`Provenance`] and let the session identity-admission system mint).
    pub fn from_raw(v: u64) -> Self {
        Self(v)
    }

    /// Server-only mint for [`Provenance::Authoritative`] identities. The
    /// `lunco-core-session` owner reserves runtime-command identities and
    /// admits authoritative entities through this boundary.
    pub fn allocate_authoritative() -> Self {
        Self(lunco_id::make_id_53())
    }
}

impl std::fmt::Display for GlobalEntityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Field marker for the wire codec: an `Entity` field tagged with this is a
/// **local-only** reference (e.g. a peer's camera avatar) that must never carry
/// real local entity bits onto the wire — the codec substitutes
/// `Entity::PLACEHOLDER` instead of globalizing it. Attach it on a `#[Command]`
/// field via `#[sync_local]` (sugar that expands to
/// `#[reflect(@::lunco_core::SyncLocal)]`); the codec reads it back with
/// `NamedField::has_attribute::<SyncLocal>()`. Derives `Reflect` because
/// reflect custom-attribute values must be `Reflect + 'static`.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncLocal;

/// Field marker for host authorization: the gid field a networked command is
/// checked for ownership against (e.g. `SetPorts.target`). The wire apply
/// path finds it via `has_attribute::<AuthzTarget>()` to read which global id
/// to authorize, instead of hardcoding a `"target"` field name. Attach via
/// `#[authz_target]` on a `#[Command]` field. Derives `Reflect` because reflect
/// custom-attribute values must be `Reflect + 'static`.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuthzTarget;

impl std::str::FromStr for GlobalEntityId {
    type Err = std::num::ParseIntError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u64>().map(GlobalEntityId)
    }
}

// NOTE: there is intentionally NO `Vessel` / `RoverVessel` / `LanderVessel`
// marker. "Possessable / controllable" is derived from TOPOLOGY: an entity is
// controllable iff it exposes writable control ports — an authored command
// surface, declared by its authored `Controls` scope (→ a control binding),
// or a Modelica `SimComponent`. The components a body already carries ARE its
// definition; possession, control routing, prediction membership, and UI
// labels read those capabilities directly instead of a redundant taxonomy tag.

/// Marker component indicating an entity can be selected as a root object
/// in editing tools (e.g., rover bodies, props, ramps, solar panels).
///
/// Child entities like wheels, colliders, and visuals do NOT have this marker,
/// preventing them from being independently selected. Selection systems should
/// query for this component rather than filtering by name strings.
#[derive(Component, Clone, PartialEq)]
pub struct SelectableRoot;

/// Marks the topology-derived root of a mobility realization.
///
/// This shared capability lets mobility, networking, and USD projection agree
/// on the vehicle owner without overloading an actuator-value registry. It is
/// not a vehicle taxonomy: the applied USD mobility schema is the authority,
/// while produced port values remain a separate surface.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, Reflect)]
#[reflect(Component)]
pub struct MobilityRoot;

/// Marker component for terrain/ground entities that should be excluded
/// from vessel possession and editing interactions.
#[derive(Component)]
pub struct Ground;

/// Marker for entities a *system* owns and churns: streamed terrain LOD tiles,
/// the collider ring, scattered rocks — spawned and despawned continuously as
/// the camera moves, and never authored by a user.
///
/// Author-facing lists (the Entity list, pickers) hide these by default: they
/// are runtime detail, not scene content, and there can be hundreds live at
/// once. Query for this marker rather than matching on generated names
/// (`"LodTile d3 4,7"`) — names are display text and will drift.
#[derive(Component)]
pub struct SystemManaged;

mod reflection;
pub use reflection::{ReflectReadOnly, ReflectReplaceOnWrite};
