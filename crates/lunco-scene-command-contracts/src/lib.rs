//! Typed scene-command payloads shared by producers and runtime handlers.
//!
//! Editor packages depend on these stable event contracts without depending
//! on the scene mutation handlers. `lunco-scene-commands` owns observer
//! behavior and registers these types with the runtime command API.

use bevy::prelude::{Entity, Reflect, ReflectDefault, ReflectEvent};
use lunco_core::{Command, EditIntent, serde};

/// A value for a presentation property registered by its runtime owner.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub enum SceneViewValue {
    /// UTF-8 presentation text.
    Text { value: String },
    /// Boolean presentation value.
    Bool { value: bool },
    /// Non-negative linear RGB at the render boundary.
    LinearRgb { value: [f32; 3] },
    /// Withdraw the runtime value and use the authored presentation again.
    Clear,
}

/// One owner-validated property value.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct SceneViewWrite {
    /// Public property registered by its presentation owner.
    pub property: String,
    /// Typed runtime value.
    pub value: SceneViewValue,
}

/// Presentation writes for one live entity.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct SceneViewBatch {
    /// Live target, resolved through the command's entity authority checks.
    #[reflect(@lunco_core::AuthzTarget)]
    pub target: Entity,
    /// Ordered writes to this entity's registered presentation properties.
    pub writes: Vec<SceneViewWrite>,
}

/// Apply a batch of runtime presentation values to the mounted scene.
///
/// The entire batch is validated before publication. Repeated writes to one
/// property on one entity use the last value in the batch.
///
/// It runs in the simulation World, where scripts read the values back; a
/// split host's window applies the same writes to the entities it draws.
#[Command(simulation)]
pub struct SetSceneView {
    /// Batches for distinct live entities, in submission order.
    pub batches: Vec<SceneViewBatch>,
}

/// Move a scene entity to a translation in the active physics frame.
///
/// The runtime resolves the stable API entity id and applies this as an
/// authoritative live update or explicit authored edit. Physics bodies use the scene handler's bounded
/// kinematic move contract; the translation remains f64 across this boundary.
#[Command(default, simulation)]
pub struct MoveEntity {
    /// API-stable global entity ID from `ListEntities`.
    pub entity_id: u64,
    /// Target translation in the active physics frame, in f64 precision.
    pub translation: [f64; 3],
    /// Live by default; Persistent explicitly authors the accepted translation.
    #[serde(default)]
    #[reflect(default)]
    pub intent: EditIntent,
}

/// Set a scene entity's complete pose in the active physics frame.
///
/// Translation and orientation share one live pose mechanism. Persistent intent
/// additionally journals an authored edit; interactive intent never edits USD.
#[Command(default, simulation)]
pub struct TransformEntity {
    /// API-stable global entity ID from `ListEntities`.
    #[reflect(@lunco_core::AuthzTarget)]
    pub entity_id: u64,
    /// Target translation in the active physics frame.
    pub translation: [f64; 3],
    /// Target orientation in the active physics frame, `[x, y, z, w]`.
    pub rotation: [f64; 4],
    /// Interactive (default) changes only the live pose; Persistent authors the accepted pose.
    #[serde(default)]
    #[reflect(default)]
    pub intent: EditIntent,
    /// The entity jumps to this pose, as at a camera cut: no movement from the old pose is drawn.
    #[serde(default)]
    #[reflect(default)]
    pub cut: bool,
}

/// Set the live contact participation of an already admitted native collider.
/// This changes runtime physics state only; the authored shape is unchanged.
#[Command(simulation)]
pub struct SetColliderEnabled {
    /// Exact collider entity, not a source prim that has no native collider.
    #[reflect(@lunco_core::AuthzTarget)]
    pub target: Entity,
    /// Whether the collider participates in live contact detection.
    pub enabled: bool,
}

/// Requested solver and contact participation of one independent body.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct BodyParticipation {
    #[reflect(@lunco_core::AuthzTarget)]
    pub target: Entity,
    pub active: bool,
}

/// Runtime participation of one admitted collider or radio sight-line occluder.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct ParticipationSwitch {
    #[reflect(@lunco_core::AuthzTarget)]
    pub target: Entity,
    pub enabled: bool,
}

/// An exact entity and its complete interactive pose, in the active physics
/// frame or, with `local`, in the axes of its parent.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct RuntimePose {
    #[reflect(@lunco_core::AuthzTarget)]
    pub target: Entity,
    pub translation: [f64; 3],
    pub rotation: [f64; 4],
    /// The pose is relative to the parent, as it is after this command.
    #[serde(default)]
    #[reflect(default)]
    pub local: bool,
}

/// Apply one live scene transition. All destinations and their owners are
/// validated before publishing any pose, physics, radio or presentation changes.
///
/// This is also the way to put a rigid body anywhere. Bodies that leave are
/// taken out first, then the poses are written, then bodies that return are let
/// in. A body that is out of physics has no distance limit and comes back at
/// rest: take it out with `active: false`, and give the pose in the same command
/// or in the one that says `active: true`. A body that stays in physics keeps
/// the 500 m limit of `MoveEntity`.
#[Command(default, simulation)]
pub struct SetSceneParticipation {
    /// Complete live poses, in any order. A target below another target is placed on the new pose of that one. A rigid body below a moved rigid body is refused.
    #[serde(default)]
    #[reflect(default)]
    pub poses: Vec<RuntimePose>,
    /// Bodies with all their attached contact shapes. Bodies that joints tie together are named together, and their joints follow.
    #[serde(default)]
    #[reflect(default)]
    pub bodies: Vec<BodyParticipation>,
    /// Individual admitted shapes outside the requested bodies.
    #[serde(default)]
    #[reflect(default)]
    pub colliders: Vec<ParticipationSwitch>,
    /// Admitted sight-line blockers, independent of contact shapes.
    #[serde(default)]
    #[reflect(default)]
    pub occluders: Vec<ParticipationSwitch>,
    /// Presentation writes to publish with this transition.
    #[serde(default)]
    #[reflect(default)]
    pub views: Vec<SceneViewBatch>,
}

/// One generated cuboid in a scene-scoped runtime object group.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct RuntimeObjectSpec {
    pub key: String,
    /// Position in the active physics frame in metres.
    pub translation: [f64; 3],
    /// Full dimensions in metres.
    pub size: [f64; 3],
    /// Linear render RGB.
    pub color: [f32; 3],
    /// A positive mass creates a dynamic rigid body; omitted means static or visual.
    #[serde(default)]
    #[reflect(default)]
    pub mass: Option<f64>,
    pub collider: bool,
    pub active: bool,
    pub visible: bool,
    /// Optional composed PhysicsMaterialAPI prim in the mounted document.
    #[serde(default)]
    #[reflect(default)]
    pub physics_material: Option<String>,
    /// Optional composed PhysicsCollisionGroup prim in the mounted document.
    #[serde(default)]
    #[reflect(default)]
    pub collision_group: Option<String>,
}

/// Atomically replace a named group of generated native runtime objects in an
/// admitted scene. An empty group retires its existing objects. No USD layer is
/// written. Physical groups are prepared between simulation runs.
#[Command(simulation)]
pub struct ReplaceRuntimeObjects {
    /// The open document whose mounted scene gets the objects. Without one, the
    /// scene mounted now: a scene that a host sent has no open document.
    #[serde(default)]
    #[reflect(default)]
    pub doc_id: Option<u64>,
    pub group: String,
    pub objects: Vec<RuntimeObjectSpec>,
}

/// A live spherical marker in the active physics frame. Dimensions are metres.
#[derive(Clone, Debug, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(crate = "lunco_core::serde")]
pub struct RuntimeMarkerSpec {
    pub center: [f64; 3],
    pub radius: f64,
    /// Linear RGB at the rendering boundary.
    pub color: [f32; 3],
    pub opacity: f32,
    /// Optional radius of a separate Avian overlap sensor.
    #[serde(default)]
    #[reflect(default)]
    pub sensor_radius: Option<f64>,
}

/// Create or update a single live marker, or retire it by supplying a null marker.
#[Command(simulation)]
pub struct SetRuntimeMarker {
    /// Mounted USD prim owning this marker's lifetime.
    #[reflect(@lunco_core::AuthzTarget)]
    pub owner: Entity,
    /// Identity within this owner.
    pub key: String,
    pub marker: Option<RuntimeMarkerSpec>,
}

/// Remove a scene entity, optionally persisting the edit to its USD document.
///
/// Persistent intent authors a journaled, undoable runtime-layer edit. A
/// runtime-only prim is removed; a composed or referenced prim is deactivated
/// in the runtime layer so its source layer remains intact. Interactive intent
/// removes only the live entity and leaves the document unchanged.
#[Command(simulation)]
pub struct DeleteEntity {
    /// Entity to remove.
    pub target: Entity,
    /// `Interactive` (default) is live-only; `Persistent` authors the edit.
    #[serde(default)]
    #[reflect(default)]
    pub intent: EditIntent,
}

/// Begin an interactive pose drag of a live scene entity.
///
/// The simulation captures the entity's authoritative pose and body state,
/// holds it kinematic and holds simulation progress until the drag ends.
/// Producers send poses with [`UpdateBodyDrag`] and finish with
/// [`EndBodyDrag`]; they never write the body directly.
#[Command(default, simulation)]
pub struct BeginBodyDrag {
    /// API-stable global entity ID from `ListEntities`.
    #[reflect(@lunco_core::AuthzTarget)]
    pub entity_id: u64,
}

/// Move a dragged entity to a pose in the active physics frame.
#[Command(default, simulation)]
pub struct UpdateBodyDrag {
    /// API-stable global entity ID of an entity in an active drag.
    #[reflect(@lunco_core::AuthzTarget)]
    pub entity_id: u64,
    /// Target translation in the active physics frame.
    pub translation: [f64; 3],
    /// Target orientation in the active physics frame, `[x, y, z, w]`.
    pub rotation: [f64; 4],
}

/// Finish an interactive pose drag.
///
/// `commit` keeps the last dragged pose through [`TransformEntity`]; otherwise
/// the pre-drag pose is restored. Either way the pre-drag body state returns.
#[Command(default, simulation)]
pub struct EndBodyDrag {
    /// API-stable global entity ID of an entity in an active drag.
    #[reflect(@lunco_core::AuthzTarget)]
    pub entity_id: u64,
    /// Keep the dragged pose (`true`) or roll back (`false`).
    pub commit: bool,
}
