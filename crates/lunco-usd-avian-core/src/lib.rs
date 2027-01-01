//! Phase 5 — avian ↔ big_space physics transform domain.
//!
//! Physics must not share `GlobalTransform` with the render world. Doc 45's
//! addendum (2026-07-11) identified avian's `propagate_before_physics` as the
//! third plain-f32 whole-tree `GlobalTransform` writer — it re-propagates the
//! entire hierarchy in absolute convention inside `PhysicsSchedule` on every
//! physics tick, unordered (and unorderable) against big_space's PostUpdate
//! high-precision pass. The bridge removes that competing writer instead of
//! relying on per-frame dirtying to reconcile two transform conventions.
//!
//! This bridge turns ALL of avian's f32 transform sync off
//! (`propagate_before_physics`, `transform_to_position`,
//! `position_to_transform`) and owns the sync itself in the f64 cell-chain
//! domain (`grid_relative_pose` / `pose_in_grid`): render `GlobalTransform`s
//! are big_space's alone. Avian `Position` and `Rotation` are authoritative
//! solved poses after admission; authored or external `(CellCoord, Transform)`
//! changes are consumed only at admission or the fixed physics boundary, then
//! solved poses are written back for presentation. Interpolated render
//! transforms never become physics input. The `Position` frame is the explicit
//! [`lunco_spatial::ActivePhysicsFrame`] selected for the loaded physical site.
//! Every Avian body and collider uses that one frame; sibling BigSpace branches
//! are converted through their nearest shared grid. A body-fixed surface frame
//! therefore keeps Avian local and stationary while the render hierarchy
//! follows the celestial body's rotation.
//!
//! ## Sync rules
//!
//! READ (pose-to-position bridge): scene admission seeds unseen bodies while
//! the shared fixed clock is held. Once the active frame is established,
//! external `(CellCoord, Transform)` changes are consumed at the fixed physics
//! boundary, after render interpolation restores the solved endpoint. Existing
//! body poses are never read during `PreUpdate`, where `Transform` may still be
//! a presentation sample. BigSpace recentring is identified by reproducing its
//! exact cell re-split from the previous representation, not by guessing from
//! Bevy change flags; a real cross-cell teleport therefore cannot be mistaken
//! for internal maintenance. A moved body also re-reads every descendant body,
//! so teleporting a chassis carries its jointed wheels. `hierarchy::PhysicsHierarchy`
//! knows what hangs below each node, so a moved node without physics below it costs no
//! visit to any body. Plain chain motion is
//! probed via `Changed<Transform>`/`Changed<CellCoord>`, with exact previous
//! representations retained on `CellCoord` nodes. Moving a group Xform
//! re-reads the bodies beneath it too. A `Grid` can be either a paired BigSpace
//! representation re-split or a real moving physical frame; only the paired
//! re-split is excluded below. Static bodies at rest are never touched, so
//! steady-state bridge reads do not dirty the contact graph.
//!
//! Standalone colliders (a `Collider` with no rigid-body ancestor, e.g. a
//! world-fixed sensor zone) are covered by the same READ pass.
//! Body-attached child colliders are initialized from the admitted native body
//! and `ColliderTransform`, then keep Avian's fixed-step propagation path.
//! Admission refreshes the maintained native collider-tree bounds too, so a
//! spatial query before the first solver step observes the authored geometry.
//!
//! WRITEBACK (`position_to_pose`, Writeback): Dynamic bodies only — the
//! solver owns their `Position`. The world pose is converted to the parent
//! frame (nearest ancestor body's fresh `Position`, else the ancestor grid's
//! cell-chain pose) and written to `Transform` RELATIVE TO THE CURRENT CELL;
//! the cell itself is never written here — big_space's
//! `recenter_large_transforms` re-splits when the remainder exceeds the
//! grid's threshold, and the resulting external `(cell, Transform)` change
//! round-trips through the READ rule to an identical world pose. Jointed
//! sub-bodies without a `CellCoord` (rover wheels are plain `Transform`
//! children of the chassis) get their local transform relative to the
//! chassis' solved pose, including nested bodies in the active physics frame.

use avian3d::dynamics::solver::xpbd::joints::{
    DistanceJointSolverData, FixedJointSolverData, PrismaticJointSolverData,
    RevoluteJointSolverData, SphericalJointSolverData,
};
use avian3d::physics_transform::{
    PhysicsTransformConfig, PhysicsTransformSystems, Position, Rotation,
};
use avian3d::prelude::*;
use avian3d::schedule::{PhysicsSchedule, PhysicsStepSystems, PhysicsSystems};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::math::DVec3;
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_spatial::coords::{
    GridPos, GridRot, SolvedPoseError, grid_transform_between_grids, placed_pose_in_grid_seeded,
    solved_body_local_pose,
};
use lunco_usd_bevy_scene::UsdPrimPath;

mod hierarchy;
use hierarchy::PhysicsHierarchy;

/// Report an invalid Avian input at the owner that can stop further admission.
/// The shared backend predicate lives in `lunco-physics`; this helper applies
/// the scene lifecycle policy and preserves the first causal subject.
pub fn report_physics_runtime_fault(
    faults: Option<&mut lunco_core::RuntimeFaults>,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    entity: Entity,
    subject: String,
    kind: &'static str,
    detail: String,
) {
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(faults) = faults {
        if faults.raise(kind, Some(entity), subject.clone(), detail.clone()) {
            error!("[physics] runtime physics admission fault on {subject}: {kind}: {detail}");
        }
    }
}

/// The bridge's two passes, as orderable sets.
///
/// These exist because the bridge OWNS `Position` initialisation in this app —
/// avian's `transform_to_position` is switched off below, so
/// `PhysicsTransformSystems::TransformToPosition` is an empty set. Physics
/// schedule consumers order after `Read`; lifecycle consumers read only after
/// the bridge's `PreUpdate` pass and require a seeded `BridgeShadow`.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhysicsBridgeSystems {
    /// READ: `(cell, Transform)` → `Position`/`Rotation`. After this has run,
    /// a body's `Position` is its authored world pose rather than
    /// `RigidBody`'s required-component default of zero.
    Read,
    /// RESET: invalidate Avian solver state that was expressed in the previous
    /// active frame. This runs after READ has transported the body state and
    /// before Avian prepares or solves constraints.
    FrameReset,
    /// VALIDATE: inspect Avian's post-prepare poses, scaled shapes, and AABBs
    /// before its broad phase can update the collider tree.
    Validate,
    /// WRITEBACK: solved `Position`/`Rotation` → `Transform`.
    Writeback,
}

/// Decouple avian from the f32 render transforms entirely; own the f64
/// `Position` ↔ (cell, `Transform`) sync.
pub struct BigSpacePhysicsBridgePlugin;

/// Cached result of the active physics-frame validation for the current fixed
/// frame. Run conditions are evaluated independently by Bevy, so putting the
/// full hierarchy walk directly on each bridge/Avian condition multiplied an
/// O(physical entities × hierarchy depth) check several times per physics
/// frame. The cache is refreshed once before the bridge read pass and every
/// consumer reads this one result.
#[derive(Resource, Debug, Clone, Copy, Default)]
struct PhysicsFrameContractStatus {
    ready: bool,
}

fn physics_frame_contract_ready(
    status: Option<Res<PhysicsFrameContractStatus>>,
    faults: Option<Res<lunco_core::RuntimeFaults>>,
) -> bool {
    status.is_some_and(|status| status.ready) && !faults.is_some_and(|faults| faults.active())
}

fn physics_backend_state_ready(faults: Option<Res<lunco_core::RuntimeFaults>>) -> bool {
    !faults.is_some_and(|faults| faults.active())
}

fn physics_subject(entity: Entity, name: Option<&Name>, prim_path: Option<&UsdPrimPath>) -> String {
    if let Some(prim_path) = prim_path {
        return format!(
            "{} [stage={:?}]",
            prim_path.path,
            prim_path.stage_handle.id()
        );
    }
    name.map(ToString::to_string)
        .unwrap_or_else(|| format!("entity:{entity:?}"))
}

/// Native change ticks let admission and fixed-frame consumers independently
/// observe structural edits without scanning every entity's component ticks.
#[derive(Resource, Default)]
struct PhysicsFrameContractInputs;

fn invalidate_physics_frame_contract<E: bevy::ecs::event::EventPattern>(
    _: On<E>,
    mut inputs: ResMut<PhysicsFrameContractInputs>,
) {
    inputs.set_changed();
}

fn install_physics_frame_contract_tracking(app: &mut App) {
    app.init_resource::<PhysicsFrameContractInputs>()
        .add_observer(
            invalidate_physics_frame_contract::<Add<(RigidBody, Collider, CellCoord, Grid)>>,
        )
        .add_observer(
            invalidate_physics_frame_contract::<
                Remove<(RigidBody, Collider, CellCoord, Grid, ChildOf)>,
            >,
        )
        // Relationships are immutable components: reparenting commits through
        // insertion, so this observes both new and replaced hierarchy edges.
        .add_observer(invalidate_physics_frame_contract::<Insert<ChildOf>>);
}

/// Pose values do not invalidate hierarchy connectivity. Structural lifecycle
/// events and an active-frame change retain the full authoritative walk at the
/// existing admission and fixed-frame boundaries.
fn physics_frame_contract_inputs_changed(
    active: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    inputs: Res<PhysicsFrameContractInputs>,
    mut previous_frame: Local<Option<Entity>>,
) -> bool {
    let frame = active.as_deref().map(|active| active.0);
    let frame_changed =
        *previous_frame != frame || active.is_some_and(|active| active.is_changed());
    *previous_frame = frame;
    frame_changed || inputs.is_changed()
}

/// Validate the frame before Avian's nested schedule reads it. The bridge must
/// stop at this boundary when a physical entity is not connected to the one
/// explicitly bound frame; selecting another grid would create load-order
/// dependent physics and hide the ownership error.
fn validate_physics_frame_contract(
    active: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    q_physical: Query<Entity, Or<(With<RigidBody>, With<Collider>)>>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    q_metadata: Query<(Option<&Name>, Option<&UsdPrimPath>)>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut status: ResMut<PhysicsFrameContractStatus>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    let mut findings = Vec::new();
    if !q_physical.is_empty() {
        let Some(active) = active.as_deref() else {
            status.ready = false;
            findings.push(lunco_core::RuntimeDiagnostic {
                code: "physics-frame".to_string(),
                severity: lunco_core::DiagnosticSeverity::Error,
                producer: "usd-avian".to_string(),
                subject: "physics-world".to_string(),
                message: "physical entities exist but no physics frame is explicitly bound"
                    .to_string(),
            });
            if let Some(mut diagnostics) = diagnostics {
                diagnostics.replace_producer("usd-avian", findings);
            }
            if let Some(holds) = holds.as_deref_mut() {
                holds.set(lunco_physics::PhysicsHolds::FRAME_CONTRACT, true);
            }
            return;
        };
        if q_grids.get(active.0).is_err() {
            findings.push(lunco_core::RuntimeDiagnostic {
                code: "physics-frame".to_string(),
                severity: lunco_core::DiagnosticSeverity::Error,
                producer: "usd-avian".to_string(),
                subject: "physics-world".to_string(),
                message: format!(
                    "explicit physics frame {0:?} is not a live BigSpace Grid",
                    active.0
                ),
            });
        } else {
            for entity in std::iter::once(active.0).chain(q_physical.iter()) {
                if let Err(detail) =
                    validate_physics_render_rotations(entity, None, &q_parents, &q_spatial)
                {
                    let (name, prim_path) = q_metadata.get(entity).unwrap_or((None, None));
                    let subject = physics_subject(entity, name, prim_path);
                    report_physics_runtime_fault(
                        faults.as_deref_mut(),
                        holds.as_deref_mut(),
                        entity,
                        subject.clone(),
                        "avian-backend-pose-invalid",
                        detail.clone(),
                    );
                    findings.push(lunco_core::RuntimeDiagnostic {
                        code: "avian-backend-pose-invalid".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "usd-avian".to_string(),
                        subject,
                        message: detail,
                    });
                }
            }
            if findings.is_empty() {
                for entity in &q_physical {
                    if lunco_spatial::coords::pose_in_grid(
                        entity, active.0, &q_parents, &q_grids, &q_spatial,
                    )
                    .is_none()
                    {
                        let (name, prim_path) = q_metadata.get(entity).unwrap_or((None, None));
                        findings.push(lunco_core::RuntimeDiagnostic {
                        code: "physics-frame".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "usd-avian".to_string(),
                        subject: physics_subject(entity, name, prim_path),
                        message: format!(
                            "physical entity {entity:?} is disconnected from explicitly bound physics frame {0:?}",
                            active.0
                        ),
                    });
                    }
                }
            }
        }
    }
    let frame_contract_invalid = !findings.is_empty();
    status.ready =
        active.is_some_and(|active| q_grids.get(active.0).is_ok() && !frame_contract_invalid);
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.replace_producer("usd-avian", findings);
    }
    if let Some(holds) = holds.as_deref_mut() {
        holds.set(
            lunco_physics::PhysicsHolds::FRAME_CONTRACT,
            frame_contract_invalid,
        );
    }
}

impl Plugin for BigSpacePhysicsBridgePlugin {
    fn build(&self, app: &mut App) {
        assert!(
            app.get_schedule(lunco_physics::body_mass::PhysicsGeometryPreparation)
                .is_some(),
            "compose native physics with with_geometry_preparation before BigSpacePhysicsBridgePlugin"
        );
        // The bridge owns the frame admission contract. The fixed solver set
        // below is gated directly, while PhysicsGatePlugin consumes the same
        // hold to pause Time<Physics> and prevent force accumulation.
        // `transform_to_collider_scale` stays on: collider scale changes are
        // spawn-shaped and scale is big_space-preserved.
        app.insert_resource(PhysicsTransformConfig {
            propagate_before_physics: false,
            transform_to_position: false,
            position_to_transform: false,
            ..default()
        });
        app.init_resource::<lunco_core::RuntimeDiagnostics>();
        lunco_physics::MovableBodyPlugin::require(app);
        app.init_resource::<lunco_physics::PhysicsHolds>();
        app.init_resource::<PhysicsFrameContractStatus>();
        install_physics_frame_contract_tracking(app);
        app.add_systems(
            PreUpdate,
            validate_physics_frame_contract
                .run_if(physics_frame_contract_inputs_changed)
                .before(lunco_physics::apply_physics_holds),
        );
        // Seed uninitialized poses during scene preparation while the shared
        // fixed clock remains held. Already-seeded bodies commit external pose
        // changes at the fixed physics boundary, after presentation easing.
        app.add_systems(
            PreUpdate,
            pose_to_position_admission
                .run_if(physics_frame_contract_ready)
                .in_set(PhysicsBridgeSystems::Read)
                .after(validate_physics_frame_contract)
                .before(lunco_physics::apply_physics_holds),
        );
        // Spatial queries may run before the first fixed physics step. Admit
        // attached collider poses and refresh native tree bounds at that same
        // preparation boundary, rather than exposing their spawn-origin pose.
        app.add_systems(
            PreUpdate,
            (
                prepare_physics_geometry,
                seed_attached_collider_poses,
                validate_physics_backend_state,
                avian3d::collider_tree::update_moved_collider_aabbs::<Collider>
                    .run_if(physics_backend_state_ready),
            )
                .chain()
                .run_if(physics_frame_contract_ready)
                .run_if(physics_query_admission_needed)
                .after(PhysicsBridgeSystems::Read)
                .in_set(lunco_physics::body_mass::PhysicsGeometryAdmission)
                .before(lunco_physics::apply_physics_holds),
        );
        // Update can admit or reparent physical entities after the lifecycle
        // pass. The fixed boundary uses the same diagnostic owner: refusing
        // the frame must publish its hold rather than only close the gate.
        app.add_systems(
            FixedPostUpdate,
            validate_physics_frame_contract
                .run_if(physics_frame_contract_inputs_changed)
                .before(PhysicsBridgeSystems::Read),
        );
        app.configure_sets(
            FixedPostUpdate,
            PhysicsSystems::StepSimulation.run_if(physics_frame_contract_ready),
        );
        // If validation raises a terminal fault, every later nested simulation
        // phase must be skipped in the same invocation; pausing Time<Physics>
        // alone only protects the next invocation.
        app.configure_sets(
            PhysicsSchedule,
            (
                PhysicsStepSystems::First,
                PhysicsStepSystems::BroadPhase,
                PhysicsStepSystems::NarrowPhase,
                PhysicsStepSystems::Solver,
                PhysicsStepSystems::Sleeping,
                PhysicsStepSystems::Finalize,
                PhysicsStepSystems::Last,
            )
                .run_if(physics_backend_state_ready),
        );
        // BVH proxy visitation chooses either collider as the first endpoint.
        // Canonical USD identity must choose that role before Parry creates
        // its oriented manifold/cache, rather than swapping solved contacts.
        app.add_systems(
            PhysicsSchedule,
            canonicalize_contact_pairs
                .after(PhysicsStepSystems::BroadPhase)
                .before(PhysicsStepSystems::NarrowPhase),
        );
        // The escape diagnostic owns Avian's Writeback set. Keep the bridge's
        // Transform writer in its own ordered set after that diagnostic: both
        // publish the same scene-scoped fault/hold resources, and leaving them
        // as peer systems makes schedule initialization ambiguous.
        app.configure_sets(
            PhysicsSchedule,
            PhysicsBridgeSystems::Writeback
                .after(PhysicsSystems::Writeback)
                .before(PhysicsSystems::Last),
        );
        // Every body (and standalone collider) carries the bridge's shadow
        // copy from spawn; the NaN sentinel makes the first READ always fire,
        // which is also what initialises `Position` (avian's own spawn init
        // lived inside the disabled `transform_to_position`).
        app.register_required_components::<RigidBody, BridgeShadow>();
        // Avian's interpolation plugin owns the render-time Transform between
        // fixed steps. `PreUpdate` precedes its FixedFirst endpoint restore, so
        // admission reads only unseen bodies; established poses are read by the
        // fixed-step bridge after interpolation restores the solved endpoint.
        // Keep the default interpolation markers active; disabling them leaves
        // every bridge-owned rigid body visibly stepped at the solver cadence.
        app.register_required_components::<Collider, BridgeShadow>();
        // Plain Grid/CellCoord chain nodes can carry physical descendants. Keep
        // the same exact previous-representation record on them so a BigSpace
        // re-split is distinguishable from a semantic ancestor teleport.
        app.register_required_components::<CellCoord, SpatialBridgeShadow>();
        // The active Avian frame may change after bodies have been seeded (for
        // example when a live scene adopts its authored body-fixed site grid).
        // Admission leaves that transition pending; the fixed-step readers
        // consume it once before solver state is used.
        app.init_resource::<PhysicsFrameTransportState>();
        app.init_resource::<PhysicsHierarchy>();
        app.add_systems(
            PhysicsSchedule,
            pose_to_position_fixed_step
                .run_if(physics_frame_contract_ready)
                .in_set(PhysicsBridgeSystems::Read)
                .in_set(PhysicsSystems::Prepare)
                // Before the physics STEP consumes Position/Rotation. Pinning
                // against PhysicsStepSystems::First (not PhysicsSystems::
                // StepSimulation) is what resolves the schedule-ambiguity
                // panic: the solver systems live in PhysicsStepSystems, a
                // parallel chain.
                .after(PhysicsSystems::First)
                .before(PhysicsStepSystems::First)
                .before(PhysicsTransformSystems::TransformToPosition),
        );
        // Joint construction is also allowed to run while Avian's nested
        // schedule is held for world readiness. This read consumes the shared
        // frame transition and orders pose changes before solver preparation.
        app.add_systems(
            PhysicsSchedule,
            reset_frame_dependent_solver_state
                .run_if(physics_frame_contract_ready)
                .in_set(PhysicsBridgeSystems::FrameReset)
                .after(PhysicsBridgeSystems::Read)
                .before(PhysicsStepSystems::First),
        );
        // Read transforms written inside the preceding fixed cycle before the
        // next nested solver invocation. Lifecycle preparation uses the
        // separate PreUpdate read above; this pass keeps in-cycle pose edits
        // ordered before integration without writing solver state itself.
        app.add_systems(
            FixedPostUpdate,
            pose_to_position_fixed_step
                .run_if(physics_frame_contract_ready)
                .in_set(PhysicsBridgeSystems::Read)
                .in_set(PhysicsSystems::Prepare)
                .before(PhysicsTransformSystems::Propagate)
                .before(PhysicsSystems::StepSimulation),
        );
        app.add_systems(
            PhysicsSchedule,
            validate_physics_backend_state
                .run_if(physics_backend_state_ready)
                .in_set(PhysicsBridgeSystems::Validate)
                .after(PhysicsStepSystems::First)
                .before(PhysicsStepSystems::BroadPhase),
        );
        app.add_systems(
            PhysicsSchedule,
            position_to_pose
                .run_if(physics_frame_contract_ready)
                .in_set(PhysicsBridgeSystems::Writeback)
                .after(PhysicsStepSystems::Last)
                .after(PhysicsTransformSystems::PositionToTransform)
                .before(PhysicsSystems::Last),
        );
        app.add_systems(
            FixedPostUpdate,
            prepare_physics_geometry
                .run_if(physics_frame_contract_ready)
                .in_set(PhysicsSystems::Prepare)
                .after(PhysicsTransformSystems::TransformToPosition)
                .after(PhysicsBridgeSystems::Read)
                .before(PhysicsSystems::StepSimulation),
        );
        // BigSpace's root has no Transform. Supply its collider-relative
        // hierarchy before native scale cooking and mass-property reduction
        // in the same schedule used for time-zero admission.
        app.add_systems(
            lunco_physics::body_mass::PhysicsGeometryPreparation,
            propagate_collider_transforms_rootless
                .run_if(physics_frame_contract_ready)
                .before(PhysicsTransformSystems::TransformToPosition),
        );
    }
}

fn prepare_physics_geometry(world: &mut World) {
    world.run_schedule(lunco_physics::body_mass::PhysicsGeometryPreparation);
}

/// Last active Avian frame observed by the bridge.
///
/// This is provenance, not another pose/velocity store.  It lets the READ pass
/// distinguish a real active-frame handoff from BigSpace's representation-only
/// cell re-split and apply one rigid coordinate conversion to the complete
/// Avian state before the solver sees it.
#[derive(Resource, Debug, Clone, Copy, Default)]
struct PhysicsFrameTransportState {
    frame: Option<Entity>,
    pending_solver_reset: bool,
}

impl PhysicsFrameTransportState {
    fn take_transition(&mut self, current: Entity) -> Option<Entity> {
        let previous = self.frame.filter(|previous| *previous != current);
        self.frame = Some(current);
        previous
    }

    fn request_solver_reset(&mut self) {
        self.pending_solver_reset = true;
    }

    fn take_solver_reset(&mut self) -> bool {
        core::mem::take(&mut self.pending_solver_reset)
    }
}

/// The bridge's copy of the `(CellCoord, Transform)` it last synced for this
/// entity. A mismatch on the READ pass means an external writer moved the
/// entity since — the one signal the bridge acts on. Default is a NaN
/// sentinel so a fresh spawn always mismatches.
///
/// `translation` is the CELL-LOCAL render-frame copy (the raw `Transform`
/// value, not grid-absolute) — deliberately a bare `Vec3`, not a `GridPos`.
#[derive(Component, Clone, Copy, Debug)]
pub struct BridgeShadow {
    cell: Option<CellCoord>,
    translation: Vec3,
    rotation: Quat,
    physics_frame: Entity,
    /// A native physics writeback has established state beyond initialization.
    simulated: bool,
}

impl Default for BridgeShadow {
    fn default() -> Self {
        Self {
            cell: None,
            translation: Vec3::NAN,
            rotation: Quat::NAN,
            physics_frame: Entity::PLACEHOLDER,
            simulated: false,
        }
    }
}

impl BridgeShadow {
    fn capture(&mut self, cell: Option<&CellCoord>, tf: &Transform, physics_frame: Entity) {
        self.cell = cell.copied();
        self.translation = tf.translation;
        self.rotation = tf.rotation;
        self.physics_frame = physics_frame;
    }

    /// Whether the current spatial representation is exactly the one this
    /// bridge last published for the active physics frame.
    ///
    /// `position_to_pose` is the sanctioned `Transform` writer for solved
    /// bodies. Bevy change detection cannot distinguish that write from an
    /// authored teleport, so the shadow is the provenance boundary: an
    /// unchanged shadow means the write came from this bridge and must not be
    /// fed back into Avian as a new pose input.
    fn matches_current_pose(
        &self,
        cell: Option<&CellCoord>,
        tf: &Transform,
        physics_frame: Entity,
    ) -> bool {
        self.is_seeded()
            && self.physics_frame == physics_frame
            && self.cell == cell.copied()
            && self.translation == tf.translation
            && self.rotation == tf.rotation
    }

    /// Whether the current representation is exactly what BigSpace's
    /// `CellCoord::recenter_large_transforms` produces from this shadow.
    ///
    /// This is a semantic/provenance test derived from the owning algorithm:
    /// merely observing that both components changed is insufficient because a
    /// legitimate cross-cell teleport changes the same pair.
    fn is_representation_only(
        &self,
        cell: Option<&CellCoord>,
        tf: &Transform,
        parent_grid: Option<&Grid>,
        physics_frame: Entity,
    ) -> bool {
        if !self.is_seeded() || self.physics_frame != physics_frame || self.rotation != tf.rotation
        {
            return false;
        }
        let (Some(cell), Some(grid)) = (cell, parent_grid) else {
            return false;
        };
        let Some(previous_cell) = self.cell.as_ref() else {
            return false;
        };
        exact_big_space_resplit(grid, previous_cell, self.translation, cell, tf.translation)
    }

    /// Has the pose bridge written a real world pose for this entity yet?
    ///
    /// The bridge owns `Position` initialisation in this app (avian's own
    /// `transform_to_position` is switched OFF above), and the default shadow is
    /// the NaN sentinel that forces the first READ. "No longer NaN" is therefore
    /// exactly the signal that the READ pass has run at least once and `Position`
    /// holds the authored world pose — as opposed to `RigidBody`'s required-
    /// component default of `(0,0,0)`, which is present from the instant the body
    /// spawns and is indistinguishable from a real pose at the origin.
    ///
    /// This exists because consumers that seat against `Position` (the authored
    /// joint path in `build_usd_physics_joints`) have no other way to tell an
    /// uninitialised body from a placed one. `With<Position>` proves only that the
    /// body was admitted to the island graph, never that its pose is real.
    pub fn is_seeded(&self) -> bool {
        self.translation.is_finite() && self.rotation.is_finite()
    }
}

/// Previous raw BigSpace representation for a non-physical chain node.
///
/// A plain Grid/Xform can carry rigid bodies below it, so moving it is a
/// physical teleport. BigSpace also rewrites its `(CellCoord, Transform)` pair
/// when the local remainder crosses a cell. This shadow makes those two cases
/// structurally distinguishable using BigSpace's own re-split operation.
#[derive(Component, Clone, Copy, Debug)]
struct SpatialBridgeShadow {
    cell: Option<CellCoord>,
    translation: Vec3,
    rotation: Quat,
    parent: Entity,
}

impl Default for SpatialBridgeShadow {
    fn default() -> Self {
        Self {
            cell: None,
            translation: Vec3::NAN,
            rotation: Quat::NAN,
            parent: Entity::PLACEHOLDER,
        }
    }
}

impl SpatialBridgeShadow {
    fn is_seeded(&self) -> bool {
        self.translation.is_finite() && self.rotation.is_finite()
    }

    fn is_representation_only(
        &self,
        cell: &CellCoord,
        tf: &Transform,
        parent: Entity,
        grid: &Grid,
    ) -> bool {
        if !self.is_seeded() || self.parent != parent || self.rotation != tf.rotation {
            return false;
        }
        let Some(previous_cell) = self.cell.as_ref() else {
            return false;
        };
        exact_big_space_resplit(grid, previous_cell, self.translation, cell, tf.translation)
    }

    fn capture(&mut self, cell: &CellCoord, tf: &Transform, parent: Entity) {
        self.cell = Some(*cell);
        self.translation = tf.translation;
        self.rotation = tf.rotation;
        self.parent = parent;
    }
}

/// Test the two exact representation-only outcomes of BigSpace's cell split.
/// An epsilon is deliberately not part of this predicate: a close-but-not
/// canonical pair is a semantic motion and must reach Avian.
fn exact_big_space_resplit(
    grid: &Grid,
    old_cell: &CellCoord,
    old_translation: Vec3,
    new_cell: &CellCoord,
    new_translation: Vec3,
) -> bool {
    let old_position = grid.cell_to_float(old_cell) + old_translation.as_dvec3();
    let new_position = grid.cell_to_float(new_cell) + new_translation.as_dvec3();
    if old_position == new_position {
        return true;
    }
    let (delta, expected_translation) = grid.imprecise_translation_to_grid(old_translation);
    delta != CellCoord::ZERO
        && *new_cell == *old_cell + delta
        && new_translation == expected_translation
}

/// Bodies and standalone colliders the bridge syncs. Child colliders of a
/// body (`ColliderOf` present, no own `RigidBody`) are excluded — avian's
/// `update_child_collider_position` derives their pose from the body.
type BridgeSynced = Or<(With<RigidBody>, Without<ColliderOf>)>;

/// Wake spatial preparation only for newly admitted poses or attached shapes.
fn physics_query_admission_needed(
    seeded: Query<(), Added<lunco_physics::PhysicsPoseSeeded>>,
    pending: Query<
        (),
        (
            With<Collider>,
            With<ColliderOf>,
            Without<RigidBody>,
            Without<lunco_physics::PhysicsPoseSeeded>,
        ),
    >,
) -> bool {
    !seeded.is_empty() || !pending.is_empty()
}

/// Initialize a child collider from its admitted body and native local mount.
/// Avian owns subsequent fixed-step propagation; this admission write makes
/// the initial geometry queryable without advancing the physics clock.
fn seed_attached_collider_poses(
    mut commands: Commands,
    bodies: Query<
        (&Position, &Rotation),
        (With<RigidBody>, With<lunco_physics::PhysicsPoseSeeded>),
    >,
    mut colliders: Query<
        (
            Entity,
            &ColliderOf,
            &ColliderTransform,
            &mut Position,
            &mut Rotation,
        ),
        (
            With<Collider>,
            Without<RigidBody>,
            Without<lunco_physics::PhysicsPoseSeeded>,
        ),
    >,
) {
    for (entity, owner, mount, mut position, mut rotation) in &mut colliders {
        let Ok((body_position, body_rotation)) = bodies.get(owner.body) else {
            continue;
        };
        position.0 = body_position.0 + (body_rotation.0 * mount.translation).as_dvec3();
        rotation.0 = (body_rotation.0 * mount.rotation).normalize();
        commands
            .entity(entity)
            .try_insert(lunco_physics::PhysicsPoseSeeded);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoseToPositionPolicy {
    Admission,
    FixedStep,
}

fn is_below_active_frame(
    entity: Entity,
    active_frame: Entity,
    q_parents: &Query<&ChildOf>,
) -> bool {
    let mut current = entity;
    for _ in 0..32 {
        if current == active_frame {
            return true;
        }
        let Ok(child_of) = q_parents.get(current) else {
            return false;
        };
        current = child_of.parent();
    }
    false
}

/// Reject invalid rigid rotations before any spatial pose composition.
fn validate_physics_render_rotations(
    entity: Entity,
    seed_transform: Option<&Transform>,
    q_parents: &Query<&ChildOf>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
) -> Result<(), String> {
    // Validate render rotations before spatial composition normalizes them or
    // uses them as rigid matrices. Normalization must not admit invalid input.
    use lunco_spatial::coords::{CoordinateError, MAX_SPATIAL_HIERARCHY_DEPTH};
    let mut ancestor = Some(entity);
    let mut visited = [Entity::PLACEHOLDER; MAX_SPATIAL_HIERARCHY_DEPTH];
    for depth in 0..MAX_SPATIAL_HIERARCHY_DEPTH {
        let Some(current) = ancestor else {
            break;
        };
        if visited[..depth].contains(&current) {
            return Err(CoordinateError::Cycle { entity: current }.to_string());
        }
        visited[depth] = current;
        let local_transform = if current == entity {
            seed_transform.or_else(|| q_spatial.get(current).ok().map(|(_, transform)| transform))
        } else {
            q_spatial.get(current).ok().map(|(_, transform)| transform)
        };
        if let Some(local_transform) = local_transform {
            if !lunco_physics::avian_backend_rotation_is_valid(local_transform.rotation.as_dquat())
            {
                return Err(format!(
                    "physical hierarchy has a non-unit rotation on {current:?}: {:?}",
                    local_transform.rotation
                ));
            }
        }
        ancestor = q_parents.get(current).ok().map(ChildOf::parent);
    }
    if ancestor.is_some() {
        return Err(CoordinateError::DepthExceeded {
            entity,
            limit: MAX_SPATIAL_HIERARCHY_DEPTH,
        }
        .to_string());
    }
    Ok(())
}

/// Project an authored `(CellCoord, Transform)` into the single Avian frame.
/// This is shared by initial seeding and external-motion transport so those
/// two entry points cannot acquire different moving-grid semantics.
fn seeded_pose_in_active_frame(
    entity: Entity,
    active_frame: Entity,
    cell: Option<&CellCoord>,
    transform: &Transform,
    q_exact: &Query<&lunco_spatial::ExactTranslation>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
) -> Result<(GridPos, GridRot), String> {
    validate_physics_render_rotations(entity, Some(transform), q_parents, q_spatial)?;
    if !is_below_active_frame(entity, active_frame, q_parents) {
        validate_physics_render_rotations(active_frame, None, q_parents, q_spatial)?;
    }
    let pose = placed_pose_in_grid_seeded(
        entity,
        active_frame,
        cell,
        transform,
        q_exact,
        q_parents,
        q_grids,
        q_spatial,
    );
    pose.map(|(position, rotation)| (GridPos(position), GridRot(rotation)))
        .ok_or_else(|| format!(
            "physical entity {entity:?} has no valid BigSpace pose in active PhysicsFrame {active_frame:?}"
        ))
}

/// Validate the state that Avian's collider tree and spatial-query backend
/// will consume before either backend phase runs.
///
/// Avian's public physics coordinates are `f64` in this build, while OBVHS
/// stores query/AABB coordinates as `f32`. The solver can therefore produce a
/// finite value that is still not representable by the backend. The collider
/// tree also grows its AABB with a debug assertion, so its tight and grown
/// bounds are checked without calling the asserting `grow` helper first.
#[allow(clippy::type_complexity)]
fn validate_physics_backend_state(
    q_bodies: Query<(&Position, &Rotation), With<RigidBody>>,
    q_moved_bodies: Query<
        (Entity, &Position, &Rotation, Option<&RigidBodyColliders>),
        (With<RigidBody>, Or<(Changed<Position>, Changed<Rotation>)>),
    >,
    q_changed_colliders: Query<
        Entity,
        (
            With<Collider>,
            Without<ColliderDisabled>,
            Or<(
                Changed<Position>,
                Changed<Rotation>,
                Changed<Collider>,
                Changed<CollisionMargin>,
                Changed<ColliderOf>,
                Changed<ColliderTransform>,
            )>,
        ),
    >,
    q_colliders: Query<
        (
            Entity,
            &Position,
            &Rotation,
            &Collider,
            Option<&CollisionMargin>,
            Option<&ColliderOf>,
            Option<&ColliderTransform>,
            Option<&Name>,
            Option<&UsdPrimPath>,
        ),
        Without<ColliderDisabled>,
    >,
    narrow_phase_config: Res<NarrowPhaseConfig>,
    length_unit: Res<PhysicsLengthUnit>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut changed: Local<Vec<Entity>>,
) {
    changed.clear();
    for (entity, position, rotation, colliders) in &q_moved_bodies {
        changed.extend(colliders.into_iter().flatten());
        if !lunco_physics::avian_backend_pose_is_valid(position.0, rotation.0.as_dquat()) {
            report_physics_runtime_fault(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                entity,
                format!("entity:{entity:?}"),
                "avian-backend-pose-invalid",
                format!(
                    "body pose requires a finite f32-representable position and a unit rotation: position={:?}, rotation={:?}",
                    position.0, rotation.0
                ),
            );
        }
    }

    if narrow_phase_config.is_changed() || length_unit.is_changed() {
        changed.extend(q_colliders.iter().map(|(entity, ..)| entity));
    } else {
        changed.extend(&q_changed_colliders);
    }
    changed.sort_unstable();
    changed.dedup();
    let contact_tolerance = length_unit.0 * narrow_phase_config.contact_tolerance;
    let enlarged_aabb_margin = length_unit.0 * 0.05;

    // A moved body also lists its disabled colliders, which the query leaves out.
    for (
        entity,
        position,
        rotation,
        collider,
        collision_margin,
        collider_of,
        collider_transform,
        name,
        prim_path,
    ) in q_colliders.iter_many(&changed).flatten()
    {
        let (effective_position, effective_rotation, scale) = if let Some(collider_of) = collider_of
        {
            let Ok((body_position, body_rotation)) = q_bodies.get(collider_of.body) else {
                report_physics_runtime_fault(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    physics_subject(entity, name, prim_path),
                    "avian-collider-topology-invalid",
                    format!(
                        "collider points to missing rigid body {:?}",
                        collider_of.body
                    ),
                );
                continue;
            };
            let Some(collider_transform) = collider_transform else {
                report_physics_runtime_fault(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    entity,
                    physics_subject(entity, name, prim_path),
                    "avian-collider-topology-invalid",
                    "body-attached collider has no ColliderTransform".to_string(),
                );
                continue;
            };
            (
                body_position.0 + (body_rotation.0 * collider_transform.translation).as_dvec3(),
                body_rotation.0 * collider_transform.rotation,
                collider_transform.scale,
            )
        } else {
            (position.0, rotation.0, collider.scale())
        };

        let tight_aabb = if !lunco_physics::avian_backend_pose_is_valid(
            effective_position,
            effective_rotation.as_dquat(),
        ) || !lunco_physics::avian_backend_vector_is_valid(scale.as_dvec3())
        {
            None
        } else {
            Some(collider.aabb(effective_position, effective_rotation, 0.0))
        };
        let collision_margin = collision_margin.map_or(0.0, |margin| margin.0);
        let growth = contact_tolerance + collision_margin;
        let total_growth = growth + enlarged_aabb_margin;
        let bounds_valid = tight_aabb.is_some_and(|aabb| {
            growth.is_finite()
                && total_growth.is_finite()
                && lunco_physics::avian_backend_aabb_is_valid(
                    aabb.min.as_dvec3() - DVec3::splat(f64::from(growth)),
                    aabb.max.as_dvec3() + DVec3::splat(f64::from(growth)),
                )
                && lunco_physics::avian_backend_aabb_is_valid(
                    aabb.min.as_dvec3() - DVec3::splat(f64::from(total_growth)),
                    aabb.max.as_dvec3() + DVec3::splat(f64::from(total_growth)),
                )
        });
        if bounds_valid {
            continue;
        }

        let detail = match tight_aabb {
            Some(aabb) => format!(
                "collider bounds are not finite, ordered, or f32-representable: position={effective_position:?}, rotation={effective_rotation:?}, scale={scale:?}, tight_min={:?}, tight_max={:?}, growth={growth:?}",
                aabb.min, aabb.max
            ),
            None => format!(
                "collider pose requires a unit rotation and finite f32-representable position and scale: position={effective_position:?}, rotation={effective_rotation:?}, scale={scale:?}"
            ),
        };
        report_physics_runtime_fault(
            faults.as_deref_mut(),
            holds.as_deref_mut(),
            entity,
            physics_subject(entity, name, prim_path),
            "avian-collider-aabb-invalid",
            detail,
        );
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct PoseToPositionParams<'w, 's> {
    commands: Commands<'w, 's>,
    q_parents: Query<'w, 's, &'static ChildOf>,
    q_grids: Query<'w, 's, &'static Grid>,
    q_spatial: Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>,
    q_exact: Query<'w, 's, &'static lunco_spatial::ExactTranslation>,
    q_frame_boundary_changes: Query<'w, 's, (), Or<(Changed<ChildOf>, Changed<CellCoord>)>>,
    active_frame: Res<'w, lunco_spatial::ActivePhysicsFrame>,
    frame_state: ResMut<'w, PhysicsFrameTransportState>,
    q_sleeping: Query<'w, 's, (), (With<Sleeping>, With<RigidBody>)>,
    q_pose_seeded: Query<'w, 's, (), With<lunco_physics::PhysicsPoseSeeded>>,
    hierarchy: ResMut<'w, PhysicsHierarchy>,
    moved: Local<'s, EntityHashSet>,
    /// The moved entities that are bodies and the bodies below them.
    affected: Local<'s, EntityHashSet>,
    body_entities: Local<'s, Vec<Entity>>,
    // Plain chain nodes have a representation shadow when they carry a
    // CellCoord. Transform-only nodes cannot be recentered and every change is
    // semantic. Either kind can carry physical descendants.
    q_moved_plain: Query<
        'w,
        's,
        (
            Entity,
            Option<&'static CellCoord>,
            &'static Transform,
            Option<&'static mut SpatialBridgeShadow>,
            Option<&'static ChildOf>,
            Has<Children>,
        ),
        (
            Or<(Changed<Transform>, Changed<CellCoord>, Changed<ChildOf>)>,
            Or<(With<Children>, With<CellCoord>)>,
            Without<RigidBody>,
            Without<Collider>,
        ),
    >,
    body_queries: ParamSet<
        'w,
        's,
        (
            Query<
                'w,
                's,
                (
                    Entity,
                    Option<&'static CellCoord>,
                    &'static Transform,
                    &'static BridgeShadow,
                ),
                (
                    BridgeSynced,
                    Without<lunco_core::PhysicsPoseAuthoritative>,
                    Or<(
                        Without<lunco_physics::PhysicsPoseSeeded>,
                        Added<BridgeShadow>,
                        Changed<Transform>,
                        Changed<CellCoord>,
                        Changed<ChildOf>,
                    )>,
                ),
            >,
            Query<
                'w,
                's,
                (
                    Entity,
                    Option<&'static CellCoord>,
                    &'static Transform,
                    &'static mut Position,
                    &'static mut Rotation,
                    &'static mut LinearVelocity,
                    &'static mut AngularVelocity,
                    &'static mut BridgeShadow,
                    Option<&'static lunco_core::PhysicsPoseAuthoritative>,
                ),
                BridgeSynced,
            >,
        ),
    >,
    q_metadata: Query<'w, 's, (Option<&'static Name>, Option<&'static UsdPrimPath>)>,
    faults: Option<ResMut<'w, lunco_core::RuntimeFaults>>,
    holds: Option<ResMut<'w, lunco_physics::PhysicsHolds>>,
}

fn pose_to_position_admission(params: PoseToPositionParams) {
    sync_pose_to_position(params, PoseToPositionPolicy::Admission);
}

fn pose_to_position_fixed_step(params: PoseToPositionParams) {
    sync_pose_to_position(params, PoseToPositionPolicy::FixedStep);
}

/// READ: externally-moved `(cell, Transform)` → native `Position`/`Rotation`,
/// carrying the change to descendant bodies (chassis teleport moves wheels).
///
/// Admission seeds unseen bodies during preparation. Established-body pose
/// changes and frame handoffs are consumed at a fixed physics boundary, after
/// render interpolation has restored the solved endpoint.
#[allow(clippy::type_complexity)]
fn sync_pose_to_position(params: PoseToPositionParams, policy: PoseToPositionPolicy) {
    let PoseToPositionParams {
        mut commands,
        q_parents,
        q_grids,
        q_spatial,
        q_exact,
        q_frame_boundary_changes,
        active_frame,
        mut frame_state,
        q_sleeping,
        q_pose_seeded,
        mut hierarchy,
        mut moved,
        mut affected,
        mut body_entities,
        mut q_moved_plain,
        mut body_queries,
        q_metadata,
        mut faults,
        mut holds,
    } = params;
    let active_frame = active_frame.0;
    if q_grids.get(active_frame).is_err() {
        panic!("ActivePhysicsFrame {active_frame:?} is not a live BigSpace Grid");
    }
    // The first bridge read establishes the active frame. A seeded body at
    // this point would mean a physics pose was written before the bridge had
    // observed the frame, which violates the scene lifecycle ordering. Fail at
    // this owner instead of trying to infer and repair an old coordinate frame.
    let first_read = frame_state.frame.is_none();
    let defer_frame_handoff = policy == PoseToPositionPolicy::Admission
        && requires_fixed_frame_handoff(
            frame_state.frame,
            active_frame,
            body_queries
                .p1()
                .iter()
                .map(|(_, _, _, _, _, _, _, shadow, override_pose)| (shadow, override_pose)),
        );
    // Simulated bodies are transported at the fixed physics boundary. A
    // fresh scene body can still be seeded in its already-selected frame here;
    // leave the old frame recorded so the later fixed pass can transport only
    // bodies whose shadows still identify that old frame.
    let previous_frame = if defer_frame_handoff {
        None
    } else {
        frame_state.take_transition(active_frame)
    };
    // A frame handoff normally transports Avian's existing state into a new
    // set of axes. A site mount is different: the selected frame itself has
    // just moved in the hierarchy, so every body below it has an authoritative
    // local pose in that frame. Read that pose from the live spatial chain;
    // only state already processed by the solver needs a velocity rebase.
    let frame_reanchored = q_frame_boundary_changes.contains(active_frame);
    let handoff = previous_frame.and_then(|previous| {
        // `grid_transform_between_grids(previous, active)` maps a pose in the
        // old Avian frame into the new one.  It is the same typed hierarchy
        // conversion used by placement/networking; no GlobalTransform or
        // guessed cell arithmetic is allowed at this boundary.
        let transform = grid_transform_between_grids(
            previous,
            active_frame,
            &q_parents,
            &q_grids,
            &q_spatial,
        );
        let has_untransportable_old_body = body_queries
            .p1()
            .iter()
            .any(|(_, _, _, _, _, _, _, shadow, pose_override)| {
                pose_override.is_none()
                    && shadow.is_seeded()
                    && shadow.physics_frame == previous
            });
        if transform.is_none() && has_untransportable_old_body {
            panic!(
                "active Avian frame changed from {previous:?} to {active_frame:?}, but the two BigSpace frames have no connected typed transform"
            );
        }
        transform
    });
    if previous_frame.is_some() && handoff.is_some() {
        // Avian's Position/Rotation and velocity components are now in the
        // new frame, but its cached constraint state is still from the old
        // frame. The cache is not physical state: resetting it is required so
        // the next narrow-phase/solver pass derives it from the transported
        // pose, current contacts, and current joint geometry.
        frame_state.request_solver_reset();
    }
    // Pass 1: which entities did an external writer touch?
    moved.clear();
    if policy == PoseToPositionPolicy::FixedStep {
        for (entity, cell, tf, shadow, child_of, has_children) in &mut q_moved_plain {
            let representation_only = match (cell, shadow, child_of) {
                (Some(cell), Some(mut shadow), Some(child_of)) => {
                    let parent = child_of.parent();
                    let representation_only = q_grids
                        .get(parent)
                        .is_ok_and(|grid| shadow.is_representation_only(cell, tf, parent, grid));
                    shadow.capture(cell, tf, parent);
                    representation_only
                }
                _ => false,
            };
            // Leaves cannot move another entity's physics pose. Capture their
            // representation history before they can acquire descendants.
            if !representation_only && has_children {
                moved.insert(entity);
            }
        }
    }
    // A direct body change is only a candidate. `position_to_pose` is the
    // bridge's own Transform writer, and Bevy reports that write through the
    // same Changed<Transform> bit as an authored teleport. Check provenance
    // here before treating it as a semantic physics input. BigSpace can also
    // re-split the same pose into a new `(CellCoord, Transform)` pair; the
    // exact resplit check below handles that representation-only case.
    for (entity, cell, tf, shadow) in body_queries.p0().iter() {
        if defer_frame_handoff && shadow.is_seeded() && shadow.physics_frame != active_frame {
            continue;
        }
        if policy == PoseToPositionPolicy::Admission
            && !first_read
            && shadow.is_seeded()
            && shadow.physics_frame == active_frame
        {
            continue;
        }
        let parent_grid = q_parents
            .get(entity)
            .ok()
            .and_then(|parent| q_grids.get(parent.parent()).ok());
        let bridge_owned = shadow.matches_current_pose(cell, tf, active_frame)
            || shadow.is_representation_only(cell, tf, parent_grid, active_frame);
        if !bridge_owned {
            moved.insert(entity);
        }
    }
    let process_all_bodies = first_read || handoff.is_some();
    if !process_all_bodies && moved.is_empty() {
        return;
    }

    // Pass 2: re-read a body if it moved OR any ancestor inside the physics
    // frame moved. Celestial ancestors above the active frame are left out:
    // moving the reference frame must not become a local Avian displacement.
    // First reads and frame handoffs visit the complete body set because they
    // transport lifecycle/frame state.
    affected.clear();
    {
        let q_bodies = body_queries.p1();
        let below = hierarchy.bodies(active_frame, |entity| q_bodies.contains(entity), &q_parents);
        affected.extend(moved.iter().flat_map(|node| below.of(*node)));
    }
    body_entities.clear();
    if process_all_bodies {
        body_entities.extend(body_queries.p1().iter().map(|(entity, ..)| entity));
    } else {
        body_entities.extend(affected.iter());
        body_entities.sort_unstable();
    }
    let mut q_bodies = body_queries.p1();
    for e in body_entities.iter().copied() {
        let Ok((e, cell, tf, mut pos, mut rot, mut linear, mut angular, mut shadow, pose_override)) =
            q_bodies.get_mut(e)
        else {
            continue;
        };
        if policy == PoseToPositionPolicy::Admission
            && !first_read
            && shadow.is_seeded()
            && shadow.physics_frame == active_frame
        {
            continue;
        }
        if pose_override.is_some() {
            continue;
        }
        if defer_frame_handoff && shadow.is_seeded() && shadow.physics_frame != active_frame {
            continue;
        }

        if first_read && shadow.is_seeded() && shadow.physics_frame != active_frame {
            panic!(
                "body {e:?} was seeded before the BigSpace physics bridge observed the active frame: seeded in {:?}, active is {active_frame:?}; bind ActivePhysicsFrame before the first physics read",
                shadow.physics_frame
            );
        }

        // A semantic frame change transports solved state rigidly. Scene
        // mounting instead establishes the authored local pose before its
        // first solver step; celestial translation is not a local displacement.
        let body_handoff = previous_frame
            .filter(|previous| shadow.is_seeded() && shadow.physics_frame == *previous)
            .and(handoff);
        let hierarchy_reanchored = body_handoff.is_some()
            && frame_reanchored
            && is_below_active_frame(e, active_frame, &q_parents);
        if let Some(frame_transform) = body_handoff {
            // Mounting an unstepped scene establishes its authored local axes.
            // Integrated state and bodies outside that mount require transport
            // from the previous physics frame instead.
            if shadow.simulated || !hierarchy_reanchored {
                let old_linear = linear.0;
                let old_angular = angular.0;
                rot.0 = frame_transform
                    .transform_rotation(rot.0.as_dquat())
                    .as_quat();
                linear.0 = frame_transform
                    .transform_vector(old_linear.as_dvec3())
                    .as_vec3();
                angular.0 = frame_transform
                    .transform_vector(old_angular.as_dvec3())
                    .as_vec3();
                if !hierarchy_reanchored {
                    pos.0 = frame_transform.transform_position(pos.0);
                }
            }
        }
        let parent_grid = q_parents
            .get(e)
            .ok()
            .and_then(|parent| q_grids.get(parent.parent()).ok());
        // BigSpace has re-split the same pose into a new cell/local pair.
        // Refresh only the representation shadow; Avian remains unchanged.
        if shadow.is_representation_only(cell, tf, parent_grid, active_frame) {
            shadow.capture(cell, tf, active_frame);
            continue;
        }
        if !hierarchy_reanchored && !affected.contains(&e) {
            continue;
        }
        // Typed until the component write: the cell chain composes a
        // grid-absolute pose, and avian's `Position`/`Rotation` carry exactly
        // that frame — `.0` at the write IS the frame assertion.
        let pose = seeded_pose_in_active_frame(
            e,
            active_frame,
            cell,
            tf,
            &q_exact,
            &q_parents,
            &q_grids,
            &q_spatial,
        );
        let (p, r) = match pose {
            Ok(pose) => pose,
            Err(detail) => {
                let (name, prim_path) = q_metadata.get(e).unwrap_or((None, None));
                report_physics_runtime_fault(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    e,
                    physics_subject(e, name, prim_path),
                    "avian-backend-pose-invalid",
                    detail,
                );
                continue;
            }
        };
        if !lunco_physics::avian_backend_pose_is_valid(p.0, r.0) {
            let (name, prim_path) = q_metadata.get(e).unwrap_or((None, None));
            report_physics_runtime_fault(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                e,
                physics_subject(e, name, prim_path),
                "avian-backend-pose-invalid",
                format!(
                    "authored pose requires a finite f32-representable position and a unit rotation: position={:?}, rotation={:?}",
                    p.0, r.0
                ),
            );
            continue;
        }
        pos.0 = p.0;
        // Matrix decomposition and reference rebranching may choose -q for the
        // same attitude. Preserve the seated solver hemisphere: Avian's XPBD
        // fixed-angle feedback uses the quaternion vector part, so a sign-only
        // refresh must not reverse its restoring correction.
        let native_rotation = r.0.as_quat();
        rot.0 = if rot.0.dot(native_rotation) < 0.0 {
            -native_rotation
        } else {
            native_rotation
        };
        shadow.capture(cell, tf, active_frame);
        if !q_pose_seeded.contains(e) {
            commands
                .entity(e)
                .try_insert(lunco_physics::PhysicsPoseSeeded);
        }
        // avian's `wake_on_changed` only sees Position writes made OUTSIDE
        // the physics schedule (it compares against `LastPhysicsTick`), so an
        // external Transform teleport applied here would leave a sleeping
        // body hovering. Removing `Sleeping` goes through avian's
        // `wake_on_remove_sleeping` hook — the sanctioned island wake path.
        if q_sleeping.contains(e) {
            commands.entity(e).remove::<Sleeping>();
        }
    }
}

/// Whether admission must defer the active-frame handoff because an ordinary
/// bridge-owned body still carries the previously observed frame.
fn requires_fixed_frame_handoff<'a>(
    previous_frame: Option<Entity>,
    active_frame: Entity,
    bodies: impl Iterator<
        Item = (
            &'a BridgeShadow,
            Option<&'a lunco_core::PhysicsPoseAuthoritative>,
        ),
    >,
) -> bool {
    let Some(previous_frame) = previous_frame.filter(|previous| *previous != active_frame) else {
        return false;
    };
    bodies.into_iter().any(|(shadow, override_pose)| {
        override_pose.is_none()
            && shadow.simulated
            && shadow.is_seeded()
            && shadow.physics_frame == previous_frame
    })
}

/// Invalidate Avian's frame-dependent solver caches after an active-frame
/// handoff.
///
/// XPBD joint multipliers and contact warm-start impulses are solver caches,
/// not state that can be carried across a change of coordinate basis. Avian
/// intentionally keeps them in components/resources for warm starting; the
/// bridge owns the frame boundary and must reset them before Avian prepares
/// the next step. This uses Avian's public component/resource ownership rather
/// than maintaining a parallel cache or applying an approximate impulse
/// transform.
fn reset_frame_dependent_solver_state(
    mut frame_state: ResMut<PhysicsFrameTransportState>,
    mut contact_graph: ResMut<ContactGraph>,
    mut fixed_joints: Query<&mut FixedJointSolverData>,
    mut revolute_joints: Query<&mut RevoluteJointSolverData>,
    mut spherical_joints: Query<&mut SphericalJointSolverData>,
    mut prismatic_joints: Query<&mut PrismaticJointSolverData>,
    mut distance_joints: Query<&mut DistanceJointSolverData>,
) {
    if !frame_state.take_solver_reset() {
        return;
    }

    for mut solver_data in &mut fixed_joints {
        *solver_data = default();
    }
    for mut solver_data in &mut revolute_joints {
        *solver_data = default();
    }
    for mut solver_data in &mut spherical_joints {
        *solver_data = default();
    }
    for mut solver_data in &mut prismatic_joints {
        *solver_data = default();
    }
    for mut solver_data in &mut distance_joints {
        *solver_data = default();
    }

    for pair in contact_graph.iter_active_mut() {
        clear_contact_warm_start(pair);
    }
    for pair in contact_graph.iter_sleeping_mut() {
        clear_contact_warm_start(pair);
    }
}

fn clear_contact_warm_start(pair: &mut ContactPair) {
    for manifold in &mut pair.manifolds {
        for point in &mut manifold.points {
            point.normal_impulse = 0.0;
            point.warm_start_normal_impulse = 0.0;
            point.warm_start_tangent_impulse = default();
        }
    }
}

/// WRITEBACK: native `Position`/`Rotation` → `Transform` relative to the
/// parent frame and the CURRENT cell, for Dynamic bodies. Cells are never
/// written; big_space's recentring owns the re-split.
///
/// This is the ONE sanctioned grid→render `Transform` writer: everything else
/// that wants a solved pose on screen goes through it, never by writing
/// `Transform` from a grid value directly (the `interpolate_all` law — a
/// second writer fights avian's interpolation and big_space's propagation).
#[allow(clippy::type_complexity)]
fn position_to_pose(
    mut commands: Commands,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    // Chain nodes that are not bodies or colliders (grids, plain group
    // nodes). Disjoint from `q_dyn`'s `&mut Transform` via the filters.
    q_plain: Query<(Option<&CellCoord>, &Transform), (Without<RigidBody>, Without<Collider>)>,
    q_poses: Query<
        (Entity, &Position, &Rotation),
        (
            With<RigidBody>,
            Or<(Added<RigidBody>, Changed<Position>, Changed<Rotation>)>,
        ),
    >,
    mut removed_bodies: RemovedComponents<RigidBody>,
    mut q_dyn: Query<
        (
            Entity,
            &Position,
            &Rotation,
            Option<&CellCoord>,
            &mut Transform,
            &mut BridgeShadow,
            Has<RigidBodyDisabled>,
            Option<&lunco_core::PhysicsPoseAuthoritative>,
        ),
        (With<RigidBody>, With<lunco_physics::MovableBody>),
    >,
    q_metadata: Query<(Option<&Name>, Option<&UsdPrimPath>)>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    // PERSISTENT across ticks, not just scratch: entries for bodies the solver
    // did not touch this tick (sleeping, settled statics, idle kinematics) are
    // carried over from the last tick rather than rebuilt — their `Position`
    // is unchanged by definition, so the retained entry IS the current pose.
    // Rebuilding the whole map over ALL rigid bodies every physics tick (even
    // all-sleeping) was a steady-state O(bodies) cost. Despawned bodies are
    // pruned via `RemovedComponents`, so recycled entity ids never inherit a
    // stale pose.
    mut body_poses: Local<EntityHashMap<(GridPos, GridRot)>>,
    // NOTE: `chain` stays bare — its entries are parent-frame OFFSETS paired
    // with LOCAL rotations, not grid-absolute points, so typing them `GridPos`
    // would assert a frame they are not in.
    mut chain: Local<Vec<(DVec3, Quat)>>,
) {
    let active_frame = active_frame.0;
    // Pass A: solved world poses — the parent frames for jointed sub-bodies,
    // fresher than any Transform this tick. avian's `Position` carries the
    // grid-absolute frame; wrap at the read.
    //
    // Only bodies whose `Position`/`Rotation` actually changed since this
    // system's last run are (re)written: the solver writes every awake body
    // each step and skips `Sleeping` ones, so "changed" IS avian's activity
    // state — sleeping bodies keep their retained entry (which a non-sleeping
    // jointed descendant may still demand as its anchor), and settled statics
    // cost nothing. A body that is new here counts as changed.
    for e in removed_bodies.read() {
        body_poses.remove(&e);
    }
    for (e, p, r) in &q_poses {
        body_poses.insert(e, (GridPos(p.0), GridRot(r.0.as_dquat())));
    }

    for (e, pos, rot, cell, mut tf, mut shadow, body_disabled, pose_override) in &mut q_dyn {
        // Sync Position → Transform for every body avian moves via `Position`:
        // `Dynamic` (solver-integrated) AND `Kinematic` (externally seated — the
        // networked client pins replicated proxies `Kinematic` and drives their
        // `Position` in `drive_kinematic_proxies`; a host-side animated platform
        // is the same shape). Only `Static` is left out of `q_dyn` — it never moves via
        // `Position`, so recomputing its Transform is pure churn. This replaces
        // avian's disabled `position_to_transform`, which likewise ran for all
        // non-static bodies; restricting to `Dynamic` froze every kinematic proxy
        // (Transform stuck at spawn) — visible only on a networked client, where
        // kinematic bodies exist.
        if !lunco_physics::avian_backend_pose_is_valid(pos.0, rot.0.as_dquat()) {
            let (name, prim_path) = q_metadata.get(e).unwrap_or((None, None));
            report_physics_runtime_fault(
                faults.as_deref_mut(),
                holds.as_deref_mut(),
                e,
                physics_subject(e, name, prim_path),
                "avian-backend-pose-invalid",
                format!(
                    "solved pose requires a finite f32-representable position and a unit rotation: position={:?}, rotation={:?}",
                    pos.0, rot.0
                ),
            );
            continue;
        }

        // The parent frame is the nearest ancestor body's solved pose (fresher
        // than any Transform this tick), else its Grid's cell-chain pose. An
        // inaccessible intermediate is a malformed physical hierarchy; the
        // bridge reports it rather than leaving a stale Transform that hides
        // the topology defect.
        let local_pose = solved_body_local_pose(
            e,
            pos.0,
            rot.0.as_dquat(),
            cell,
            active_frame,
            |parent| body_poses.get(&parent).map(|(p, r)| (p.0, r.0)),
            &q_parents,
            &q_grids,
            &q_plain,
            &mut chain,
        );
        let (new_t, local_rot) = match local_pose {
            Ok(pose) => pose,
            Err(error) => {
                let (code, detail) = match error {
                    SolvedPoseError::Topology(detail) => {
                        ("avian-coordinate-topology-invalid", detail)
                    }
                    SolvedPoseError::Disconnected { grid } => (
                        "avian-coordinate-frame-disconnected",
                        format!(
                            "writeback body {e:?} has Grid anchor {grid:?} with no connected pose in active PhysicsFrame {active_frame:?}"
                        ),
                    ),
                };
                let (name, prim_path) = q_metadata.get(e).unwrap_or((None, None));
                report_physics_runtime_fault(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    e,
                    physics_subject(e, name, prim_path),
                    code,
                    detail,
                );
                continue;
            }
        };

        // Change-gate: a sleeping body recomputes to identical values — do
        // not dirty `Transform` (that churn is what big_space and the
        // renderer would pay for every tick).
        if tf.translation != new_t || tf.rotation != local_rot {
            tf.translation = new_t;
            tf.rotation = local_rot;
        }
        shadow.capture(cell, &tf, active_frame);
        shadow.simulated |= !body_disabled;
        if pose_override.is_some() {
            commands
                .entity(e)
                .remove::<lunco_core::PhysicsPoseAuthoritative>();
        }
    }
}

/// The transform that a node passes on to the colliders below it.
#[derive(Clone, Copy, Debug, Default)]
struct ColliderHierarchyPrefix {
    transform: ColliderTransform,
    depth: usize,
}

/// The scale of a parent along the axes of a child turned by `rotation`.
///
/// A cylinder along X is a turned Y cylinder: its height takes the parent's X
/// scale. Exact for quarter turns. Any other turn under an uneven scale shears
/// the shape, which no collider can follow; its axes then get their true lengths.
fn scale_in_child_axes(scale: Vec3, rotation: Quat) -> Vec3 {
    let even = scale.x == scale.y && scale.y == scale.z;
    if even || rotation == Quat::IDENTITY {
        return scale;
    }
    let axis = |axis: Vec3| {
        let turned = rotation * axis;
        let scaled = scale * turned;
        scaled.length().copysign(scaled.dot(turned))
    };
    Vec3::new(axis(Vec3::X), axis(Vec3::Y), axis(Vec3::Z))
}

/// Recompute every collider's [`ColliderTransform`] from its entity path,
/// without needing a `Transform` on the tree root (avian's version does).
///
/// Semantics mirror avian's `propagate_collider_transforms` recursion, except
/// that avian multiplies the scales of turned nodes axis by axis:
/// walking the path top-down, a plain node composes translation
/// (`transform_point`), rotation, and scale, the scale turned into the node's
/// own axes ([`scale_in_child_axes`]); a RIGID-BODY node resets
/// translation/rotation and keeps the running scale (the body defines the
/// collider frame; only ancestor scale survives into it). The tree root
/// contributes nothing when it has no `Transform` — identity, exactly what
/// the canonical BigSpace root is. Cell offsets are irrelevant here: nodes
/// between root and body only ever contribute SCALE, and cells do not scale.
///
/// Only the colliders that a changed node reaches are visited, which
/// [`PhysicsHierarchy`] knows. A body passes on nothing but the scale, so one that only
/// moved reaches none. Ancestor prefixes are shared within each invocation.
///
/// The final write stays compare-gated too: values derive from `Transform`s
/// deterministically, so an unchanged chain recomputes bit-identical and
/// dirties nothing.
#[allow(clippy::type_complexity)]
fn propagate_collider_transforms_rootless(
    q_parents: Query<&ChildOf>,
    q_transforms: Query<&Transform>,
    q_rb: Query<(), With<RigidBody>>,
    q_moved_nodes: Query<
        Entity,
        (
            Changed<Transform>,
            Or<(With<Children>, With<ColliderTransform>)>,
        ),
    >,
    mut q_colliders: Query<(&mut ColliderTransform, Option<&Name>, Option<&UsdPrimPath>)>,
    mut hierarchy: ResMut<PhysicsHierarchy>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut path: Local<Vec<Entity>>,
    mut prefixes: Local<EntityHashMap<ColliderHierarchyPrefix>>,
    mut reached: Local<EntityHashSet>,
) {
    prefixes.clear();
    reached.clear();
    for collider in hierarchy.take_changed_colliders() {
        if !q_colliders.contains(collider) {
            hierarchy.place_collider(collider, &[], &[]);
            continue;
        }
        reached.insert(collider);
        if collider_prefix_path(collider, &q_parents, &prefixes, &mut path).is_ok() {
            let body = path.iter().position(|node| q_rb.contains(*node));
            let (inside, outside) = path.split_at(body.unwrap_or(path.len()));
            hierarchy.place_collider(collider, inside, outside);
        } else {
            hierarchy.retry_collider(collider);
        }
    }
    for node in &q_moved_nodes {
        reached.extend(hierarchy.attached.of(node));
        if !hierarchy.scaled.carries(node) {
            continue;
        }
        let prefix = collider_prefix(
            node,
            &q_parents,
            &q_transforms,
            &q_rb,
            &mut prefixes,
            &mut path,
        );
        // The colliders report an invalid prefix.
        if prefix.map_or(true, |prefix| {
            hierarchy.scale_changed(node, prefix.transform.scale)
        }) {
            reached.extend(hierarchy.scaled.of(node));
        }
    }

    for collider in reached.iter().copied() {
        let Ok((mut transform, name, prim_path)) = q_colliders.get_mut(collider) else {
            continue;
        };
        match collider_prefix(
            collider,
            &q_parents,
            &q_transforms,
            &q_rb,
            &mut prefixes,
            &mut path,
        ) {
            Ok(prefix) => {
                transform.set_if_neq(prefix.transform);
            }
            Err(error) => {
                let (kind, detail) = match error {
                    ColliderPrefixError::Topology(error) => {
                        ("avian-collider-topology-invalid", error.to_string())
                    }
                    ColliderPrefixError::Rotation { node, rotation } => (
                        "avian-backend-pose-invalid",
                        format!(
                            "collider hierarchy has a non-unit rotation on {node:?}: {rotation:?}"
                        ),
                    ),
                };
                report_physics_runtime_fault(
                    faults.as_deref_mut(),
                    holds.as_deref_mut(),
                    collider,
                    physics_subject(collider, name, prim_path),
                    kind,
                    detail,
                );
            }
        }
    }
    // Keep allocation capacity, but no scene-derived values between invocations.
    prefixes.clear();
}

/// Why a node has no transform to pass on.
enum ColliderPrefixError {
    Topology(lunco_spatial::coords::CoordinateError),
    Rotation { node: Entity, rotation: Quat },
}

/// Compose what `entity` passes on, from the nearest prefix that is already known.
fn collider_prefix(
    entity: Entity,
    q_parents: &Query<&ChildOf>,
    q_transforms: &Query<&Transform>,
    q_rb: &Query<(), With<RigidBody>>,
    prefixes: &mut EntityHashMap<ColliderHierarchyPrefix>,
    path: &mut Vec<Entity>,
) -> Result<ColliderHierarchyPrefix, ColliderPrefixError> {
    let mut prefix = collider_prefix_path(entity, q_parents, prefixes, path)
        .map_err(ColliderPrefixError::Topology)?;
    for &node in path.iter().rev() {
        let parent = prefix.transform;
        let transform = q_transforms.get(node).ok();
        if let Some(transform) = transform
            && !lunco_physics::avian_backend_rotation_is_valid(transform.rotation.as_dquat())
        {
            return Err(ColliderPrefixError::Rotation {
                node,
                rotation: transform.rotation,
            });
        }
        // An omitted Transform contributes identity; a body still resets the frame.
        let transform = match (transform, q_rb.contains(node)) {
            (None, false) => parent,
            (transform, true) => ColliderTransform {
                translation: Vec3::ZERO,
                rotation: default(),
                scale: transform.map_or(parent.scale, |transform| parent.scale * transform.scale),
            },
            (Some(transform), false) => {
                let own = ColliderTransform::from(*transform);
                ColliderTransform {
                    translation: parent.transform_point(own.translation),
                    rotation: parent.rotation * own.rotation,
                    scale: scale_in_child_axes(parent.scale, transform.rotation) * own.scale,
                }
            }
        };
        prefix = ColliderHierarchyPrefix {
            transform,
            depth: prefix.depth + 1,
        };
        prefixes.insert(node, prefix);
    }
    Ok(prefix)
}

/// Check the unshared ancestry up to a validated prefix or the tree root.
/// Cached depths preserve the full hierarchy bound even when most of a chain
/// has already been checked for another collider in this invocation.
fn collider_prefix_path(
    e: Entity,
    q_parents: &Query<&ChildOf>,
    prefixes: &EntityHashMap<ColliderHierarchyPrefix>,
    path: &mut Vec<Entity>,
) -> Result<ColliderHierarchyPrefix, lunco_spatial::coords::CoordinateError> {
    use lunco_spatial::coords::{CoordinateError, MAX_SPATIAL_HIERARCHY_DEPTH};
    path.clear();
    let mut cur = e;
    for _ in 0..MAX_SPATIAL_HIERARCHY_DEPTH {
        if let Some(prefix) = prefixes.get(&cur) {
            if prefix.depth + path.len() > MAX_SPATIAL_HIERARCHY_DEPTH {
                return Err(CoordinateError::DepthExceeded {
                    entity: e,
                    limit: MAX_SPATIAL_HIERARCHY_DEPTH,
                });
            }
            return Ok(*prefix);
        }
        if path.contains(&cur) {
            return Err(CoordinateError::Cycle { entity: cur });
        }
        path.push(cur);
        match q_parents.get(cur) {
            Ok(co) => {
                cur = co.parent();
            }
            Err(_) => return Ok(ColliderHierarchyPrefix::default()),
        }
    }
    Err(CoordinateError::DepthExceeded {
        entity: e,
        limit: MAX_SPATIAL_HIERARCHY_DEPTH,
    })
}

/// Orient newly discovered collider pairs by their stable physics identity. The graph is undirected; both its edge and pair must agree about
/// endpoint roles before narrow phase generates normals and cache entries.
/// Generated source colliders use the same ordering contract as their bodies.
fn canonicalize_contact_pairs(
    mut contacts: ResMut<ContactGraph>,
    identities: Query<&lunco_physics::PhysicsOrderKey>,
) {
    let reversed = contacts
        .iter_active()
        .filter_map(|pair| {
            if !pair.manifolds.is_empty() {
                return None;
            }
            let left = identities.get(pair.collider1).ok()?;
            let right = identities.get(pair.collider2).ok()?;
            let order = left.0.cmp(&right.0);
            order.is_gt().then_some(pair.contact_id)
        })
        .collect::<Vec<_>>();
    for id in reversed {
        let (edge, pair) = contacts.get_mut_by_id(id).expect("active contact exists");
        std::mem::swap(&mut edge.collider1, &mut edge.collider2);
        std::mem::swap(&mut edge.body1, &mut edge.body2);
        std::mem::swap(&mut pair.collider1, &mut pair.collider2);
        std::mem::swap(&mut pair.body1, &mut pair.body2);
    }
}

#[cfg(test)]
mod tests {
    //! Round-trip proof of the bridge math at astronomical magnitude + with a
    //! rotating ancestor grid: `world_pose(body)` → world (pos, rot); the
    //! writeback conversion (world → parent-grid-local → cell remainder)
    //! must reproduce the original translation.
    use super::*;
    use bevy::ecs::entity_disabling::Disabled;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::ecs::system::SystemState;
    use lunco_spatial::coords::world_pose;

    #[test]
    fn collider_prefix_path_enforces_complete_depth() {
        use lunco_spatial::coords::{CoordinateError, MAX_SPATIAL_HIERARCHY_DEPTH};
        let mut world = World::new();
        let mut parent = world.spawn_empty().id();
        for _ in 1..MAX_SPATIAL_HIERARCHY_DEPTH {
            parent = world.spawn(ChildOf(parent)).id();
        }
        let too_deep = world.spawn(ChildOf(parent)).id();
        let mut state: SystemState<Query<&ChildOf>> = SystemState::new(&mut world);
        let parents = state.get(&world).unwrap();
        let mut prefixes = EntityHashMap::default();
        let mut path = Vec::new();
        assert!(collider_prefix_path(parent, &parents, &prefixes, &mut path).is_ok());
        assert_eq!(path.len(), MAX_SPATIAL_HIERARCHY_DEPTH);
        prefixes.insert(
            parent,
            ColliderHierarchyPrefix {
                depth: MAX_SPATIAL_HIERARCHY_DEPTH,
                ..default()
            },
        );
        assert!(collider_prefix_path(parent, &parents, &prefixes, &mut path).is_ok());
        assert!(path.is_empty());
        assert!(
            matches!(collider_prefix_path(too_deep, &parents, &prefixes, &mut path), Err(CoordinateError::DepthExceeded { entity, limit }) if entity == too_deep && limit == MAX_SPATIAL_HIERARCHY_DEPTH)
        );
    }

    #[test]
    #[ignore = "bounded rootless collider composition timing diagnostic"]
    fn collider_composition_diagnostic() {
        for case in [
            "render_leaf",
            "ancestor_translation",
            "ancestor_rotation",
            "ancestor_scale",
            "physical_parent",
        ] {
            let mut world = World::new();
            let root = world.spawn_empty().id();
            let mut parent = root;
            let mut chain = Vec::new();
            for depth in 0..6 {
                parent = world
                    .spawn((Transform::from_xyz(0.125, 0.0, 0.0), ChildOf(parent)))
                    .id();
                if depth == 2 {
                    world.entity_mut(parent).insert(RigidBody::Dynamic);
                }
                chain.push(parent);
            }
            let colliders = (0..512)
                .map(|index| {
                    world
                        .spawn((
                            Transform::from_xyz(index as f32 * 0.25, 0.0, 0.0),
                            ColliderTransform::default(),
                            ChildOf(parent),
                        ))
                        .id()
                })
                .collect::<Vec<_>>();
            let leaf = world.spawn((Transform::default(), ChildOf(root))).id();
            let changed = match case {
                "render_leaf" => leaf,
                "physical_parent" => parent,
                _ => chain[0],
            };
            world.init_resource::<PhysicsHierarchy>();
            let mut system = IntoSystem::into_system(propagate_collider_transforms_rootless);
            system.initialize(&mut world);
            system.run((), &mut world).unwrap();
            let started = std::time::Instant::now();
            for tick in 0..256 {
                let mut tf = world.get_mut::<Transform>(changed).unwrap();
                match case {
                    "ancestor_rotation" => {
                        tf.rotation = Quat::from_rotation_z((tick % 16) as f32 * 0.125)
                    }
                    "ancestor_scale" => tf.scale = Vec3::splat(1.0 + (tick % 16) as f32 * 0.125),
                    _ => tf.translation.x = 0.125 + (tick % 16) as f32 * 0.25,
                }
                system.run((), &mut world).unwrap();
            }
            let elapsed = started.elapsed().as_nanos();
            let scale = if case == "ancestor_scale" { 2.875 } else { 1.0 };
            let local_offset = if case == "physical_parent" {
                4.125
            } else {
                0.375
            };
            let mut fingerprint = 0_u64;
            for (index, collider) in colliders.iter().copied().enumerate() {
                let ct = world.get::<ColliderTransform>(collider).unwrap();
                assert_eq!(
                    ct.translation,
                    Vec3::X * ((local_offset + index as f32 * 0.25) * scale)
                );
                assert_eq!(ct.rotation, Quat::IDENTITY);
                assert_eq!(ct.scale, Vec3::splat(scale));
                for value in ct
                    .translation
                    .to_array()
                    .into_iter()
                    .chain(ct.rotation.to_array())
                    .chain(ct.scale.to_array())
                {
                    fingerprint = fingerprint
                        .wrapping_mul(1_099_511_628_211)
                        .wrapping_add(u64::from(value.to_bits()));
                }
            }
            eprintln!(
                "collider composition: case={case}, colliders=512, iterations=256, elapsed_ns={elapsed}, fingerprint={fingerprint}"
            );
        }
    }

    #[test]
    #[ignore = "bounded pose-invalidation timing diagnostic"]
    fn pose_invalidation_diagnostic() {
        for case in [
            "render_leaf",
            "render_branch",
            "above_frame",
            "physical_parent",
        ] {
            let mut world = World::new();
            let above = world
                .spawn((Grid::new(1000.0, 0.0), Transform::default()))
                .id();
            let frame = world
                .spawn((
                    Grid::new(1000.0, 0.0),
                    CellCoord::default(),
                    Transform::default(),
                    ChildOf(above),
                ))
                .id();
            world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
            world.insert_resource(PhysicsFrameTransportState {
                frame: Some(frame),
                ..Default::default()
            });
            let mut parent = frame;
            for _ in 0..6 {
                parent = world.spawn((Transform::default(), ChildOf(parent))).id();
            }
            let mut bodies = Vec::new();
            for index in 0..512 {
                let tf = Transform::from_xyz(index as f32 * 0.25, 0.0, 0.0);
                let mut shadow = BridgeShadow::default();
                shadow.capture(None, &tf, frame);
                bodies.push(
                    world
                        .spawn((
                            RigidBody::Dynamic,
                            tf,
                            ChildOf(parent),
                            Position(tf.translation.as_dvec3()),
                            Rotation::default(),
                            LinearVelocity::ZERO,
                            AngularVelocity::ZERO,
                            shadow,
                            lunco_physics::PhysicsPoseSeeded,
                        ))
                        .id(),
                );
            }
            let branch = world.spawn((Transform::default(), ChildOf(frame))).id();
            let leaf = world
                .spawn((
                    Transform::default(),
                    CellCoord::default(),
                    SpatialBridgeShadow::default(),
                    ChildOf(frame),
                ))
                .id();
            for _ in 0..16 {
                world.spawn((Transform::default(), ChildOf(branch)));
            }
            let changed = match case {
                "render_leaf" => leaf,
                "render_branch" => branch,
                "above_frame" => above,
                "physical_parent" => parent,
                _ => unreachable!(),
            };
            world.init_resource::<PhysicsHierarchy>();
            let mut system = IntoSystem::into_system(pose_to_position_fixed_step);
            system.initialize(&mut world);
            system.run((), &mut world).unwrap();
            let started = std::time::Instant::now();
            for tick in 0..256 {
                world.get_mut::<Transform>(changed).unwrap().translation.x =
                    (tick % 16) as f32 * 0.25;
                system.run((), &mut world).unwrap();
            }
            let elapsed = started.elapsed().as_nanos();
            for (index, body) in bodies.iter().copied().enumerate() {
                let expected =
                    index as f64 * 0.25 + if case == "physical_parent" { 3.75 } else { 0.0 };
                assert_eq!(
                    world.get::<Position>(body).unwrap().0,
                    DVec3::new(expected, 0.0, 0.0)
                );
                assert_eq!(world.get::<LinearVelocity>(body).unwrap().0, Vec3::ZERO);
            }
            // A leaf's representation history remains current before it can
            // acquire descendants through a later hierarchy edit.
            if case == "render_leaf" {
                assert_eq!(
                    world
                        .get::<SpatialBridgeShadow>(leaf)
                        .unwrap()
                        .translation
                        .x,
                    3.75
                );
            }
            eprintln!(
                "pose invalidation: case={case}, bodies=512, iterations=256, elapsed_ns={elapsed}"
            );
        }
    }

    #[test]
    fn collider_pose_seeding_survives_retirement_before_command_application() {
        let mut world = World::new();
        let body = world
            .spawn((
                RigidBody::Static,
                Position(DVec3::new(3.0, 0.0, 0.0)),
                Rotation::default(),
                lunco_physics::PhysicsPoseSeeded,
            ))
            .id();
        let mut spawn_collider = || {
            world
                .spawn((
                    Collider::sphere(0.5),
                    ColliderOf { body },
                    ColliderTransform {
                        translation: Vec3::X,
                        ..default()
                    },
                    Position::default(),
                    Rotation::default(),
                ))
                .id()
        };
        let retired = spawn_collider();
        let surviving = spawn_collider();
        let mut seed = IntoSystem::into_system(seed_attached_collider_poses);
        seed.initialize(&mut world);
        seed.run_without_applying_deferred((), &mut world).unwrap();
        assert!(world.despawn(retired));
        seed.apply_deferred(&mut world);
        assert!(world.get_entity(retired).is_err());
        assert!(
            world
                .get::<lunco_physics::PhysicsPoseSeeded>(surviving)
                .is_some()
        );
        assert_eq!(
            world.get::<Position>(surviving).unwrap().0,
            DVec3::new(4.0, 0.0, 0.0)
        );
    }

    #[test]
    fn native_collider_detach_keeps_its_tree_proxy_identity() {
        use avian3d::collider_tree::{ColliderTreeProxyKey, ColliderTreeType, ColliderTrees};
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            PhysicsPlugins::default(),
        ));
        app.init_asset::<Mesh>();
        app.finish();
        app.cleanup();
        let body = app
            .world_mut()
            .spawn((RigidBody::Dynamic, GlobalTransform::default()))
            .id();
        let collider = app
            .world_mut()
            .spawn((
                Collider::sphere(0.5),
                Transform::default(),
                GlobalTransform::default(),
                ChildOf(body),
            ))
            .id();
        app.world_mut().flush();
        assert_eq!(app.world().get::<ColliderOf>(collider).unwrap().body, body);
        app.world_mut().entity_mut(collider).remove::<ColliderOf>();
        app.world_mut().flush();
        let key = *app.world().get::<ColliderTreeProxyKey>(collider).unwrap();
        assert_eq!(key.tree_type(), ColliderTreeType::Standalone);
        let proxy = app
            .world()
            .resource::<ColliderTrees>()
            .get_proxy(key)
            .unwrap();
        assert_eq!(proxy.collider, collider);
        assert_eq!(proxy.body, None);
    }

    #[test]
    fn a_turned_collider_takes_the_scale_of_its_own_axes() {
        let mut app = App::new();
        app.init_resource::<PhysicsHierarchy>();
        app.add_systems(Update, propagate_collider_transforms_rootless);
        let parent = app
            .world_mut()
            .spawn(Transform::from_scale(Vec3::new(4.0, 0.5, 2.0)))
            .id();
        let mut spawn = |rotation: Quat| {
            app.world_mut()
                .spawn((
                    Transform::from_rotation(rotation).with_scale(Vec3::new(1.0, 3.0, 1.0)),
                    ColliderTransform::default(),
                    ChildOf(parent),
                ))
                .id()
        };
        let straight = spawn(Quat::IDENTITY);
        // Y becomes X, as for a cylinder along X
        let along_x = spawn(Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2));
        app.update();
        let scale = |entity| app.world().get::<ColliderTransform>(entity).unwrap().scale;
        assert_eq!(scale(straight), Vec3::new(4.0, 1.5, 2.0));
        assert!(scale(along_x).abs_diff_eq(Vec3::new(0.5, 12.0, 2.0), 1.0e-5));
    }

    /// A small deterministic source of test choices.
    struct Choices(u64);

    impl Choices {
        fn below(&mut self, count: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % count
        }
    }

    /// Edit a hierarchy at random, and hand it to `check` after each round of edits.
    fn edit_hierarchies(check: impl Fn(&mut World, Entity, &[Entity])) {
        for seed in 1..=40 {
            let mut choices = Choices(seed);
            let mut world = World::new();
            world.init_resource::<PhysicsHierarchy>();
            let frame = world.spawn(Transform::default()).id();
            let mut nodes = vec![world.spawn(Transform::default()).id(), frame];
            world.entity_mut(frame).insert(ChildOf(nodes[0]));
            for _ in 0..40 {
                for _ in 0..4 {
                    let node = nodes[choices.below(nodes.len())];
                    let other = nodes[choices.below(nodes.len())];
                    let mut above = std::iter::successors(Some(other), |node| {
                        world.get::<ChildOf>(*node).map(ChildOf::parent)
                    });
                    let makes_cycle = above.any(|above| above == node);
                    let holds_frame = std::iter::successors(Some(frame), |node| {
                        world.get::<ChildOf>(*node).map(ChildOf::parent)
                    })
                    .any(|above| above == node);
                    let mut entity = world.entity_mut(node);
                    match choices.below(10) {
                        0 | 1 => {
                            let child = (Transform::from_xyz(1.0, 0.5, 0.0), ChildOf(other));
                            nodes.push(world.spawn(child).id());
                        }
                        2 if !makes_cycle => {
                            entity.insert(ChildOf(other));
                        }
                        3 if node != frame => {
                            entity.remove::<ChildOf>();
                        }
                        4 if entity.contains::<RigidBody>() => {
                            entity.remove::<(RigidBody, Position, BridgeShadow)>();
                        }
                        4 if node != frame => {
                            entity.insert((
                                RigidBody::Kinematic,
                                Position::default(),
                                BridgeShadow::default(),
                            ));
                        }
                        5 if entity.contains::<ColliderTransform>() => {
                            entity.remove::<ColliderTransform>();
                        }
                        5 | 6 => {
                            entity.insert(ColliderTransform::default());
                        }
                        8 if entity.contains::<Disabled>() => {
                            entity.remove::<Disabled>();
                        }
                        8 if node != frame => {
                            entity.insert(Disabled);
                        }
                        7 if nodes.len() > 12 && !holds_frame => {
                            entity.despawn();
                            nodes.retain(|node| world.get_entity(*node).is_ok());
                        }
                        _ => {
                            let mut transform = entity.get_mut::<Transform>().unwrap();
                            transform.translation.x += 1.0;
                            match choices.below(3) {
                                0 => transform.scale.y += 0.5,
                                1 => transform.rotate_z(0.25),
                                _ => {}
                            }
                        }
                    }
                }
                check(&mut world, frame, &nodes);
            }
        }
    }

    /// Following only what changed must give what composing every collider gives.
    #[test]
    fn collider_transforms_follow_every_kind_of_hierarchy_edit() {
        let checked = std::cell::Cell::new(0);
        edit_hierarchies(|world, _, nodes| {
            let run = |world: &mut World| {
                let mut state = world
                    .remove_resource::<ColliderPass>()
                    .unwrap_or_else(|| ColliderPass(Vec::new()));
                if state.0.is_empty() {
                    let mut system =
                        IntoSystem::into_system(propagate_collider_transforms_rootless);
                    system.initialize(world);
                    state.0.push(Box::new(system));
                }
                state.0[0].run((), world).unwrap();
                world.insert_resource(state);
            };
            run(world);
            let mut parents = SystemState::<(
                Query<&ChildOf>,
                Query<&Transform>,
                Query<(), With<RigidBody>>,
            )>::new(world);
            let (q_parents, q_transforms, q_rb) = parents.get(world).unwrap();
            for node in nodes {
                let Some(followed) = world.get::<ColliderTransform>(*node) else {
                    continue;
                };
                if world.get::<Disabled>(*node).is_some() {
                    continue;
                }
                // A chain that is too deep is reported and has no transform.
                if let Ok(composed) = collider_prefix(
                    *node,
                    &q_parents,
                    &q_transforms,
                    &q_rb,
                    &mut default(),
                    &mut default(),
                ) {
                    assert_eq!(*followed, composed.transform);
                    checked.set(checked.get() + 1);
                }
            }
        });
        assert!(checked.get() > 1000);
    }

    #[derive(Resource)]
    struct ColliderPass(Vec<Box<dyn System<In = (), Out = ()>>>);

    /// The bodies below a node are those that reach it without crossing the frame.
    #[test]
    fn hierarchy_index_knows_the_bodies_below_each_node() {
        let checked = std::cell::Cell::new(0);
        edit_hierarchies(|world, frame, nodes| {
            let mut state = SystemState::<(
                ResMut<PhysicsHierarchy>,
                Query<&ChildOf>,
                Query<(), (With<RigidBody>, With<Position>)>,
            )>::new(world);
            let (mut hierarchy, q_parents, q_bodies) = state.get_mut(world).unwrap();
            let below = hierarchy.bodies(frame, |entity| q_bodies.contains(entity), &q_parents);
            for node in nodes {
                let mut found = below.of(*node).collect::<Vec<_>>();
                let mut expected = nodes
                    .iter()
                    .copied()
                    .filter(|body| q_bodies.contains(*body))
                    .filter(|body| {
                        body == node
                            || q_parents
                                .iter_ancestors(*body)
                                .take_while(|above| *above != frame)
                                .any(|above| above == *node)
                    })
                    .collect::<Vec<_>>();
                found.sort_unstable();
                expected.sort_unstable();
                assert_eq!(found, expected);
                checked.set(checked.get() + expected.len());
            }
        });
        assert!(checked.get() > 1000);
    }

    /// A moved body passes on only its scale, so its colliders are left alone, as are
    /// those below a planet that turns above them.
    #[test]
    fn moving_a_body_or_a_planet_reaches_no_collider() {
        let mut world = World::new();
        world.init_resource::<PhysicsHierarchy>();
        let planet = world.spawn(Transform::default()).id();
        let body = world
            .spawn((RigidBody::Dynamic, Transform::default(), ChildOf(planet)))
            .id();
        let collider = world
            .spawn((
                Transform::from_xyz(1.0, 0.0, 0.0),
                ColliderTransform::default(),
                ChildOf(body),
            ))
            .id();
        let mut pass = IntoSystem::into_system(propagate_collider_transforms_rootless);
        pass.initialize(&mut world);
        pass.run((), &mut world).unwrap();
        // A wrong value stays as long as nothing reaches the collider.
        let wrong = ColliderTransform::from(Transform::from_xyz(9.0, 0.0, 0.0));
        *world.get_mut::<ColliderTransform>(collider).unwrap() = wrong;
        for (node, turn) in [(body, 0.0), (planet, 0.5)] {
            let mut transform = world.get_mut::<Transform>(node).unwrap();
            transform.translation.x = 3.0;
            transform.rotation = Quat::from_rotation_y(turn);
            pass.run((), &mut world).unwrap();
            // The first look at a node takes note of its scale.
            *world.get_mut::<ColliderTransform>(collider).unwrap() = wrong;
            world.get_mut::<Transform>(node).unwrap().translation.x = 4.0;
            pass.run((), &mut world).unwrap();
            assert_eq!(world.get::<ColliderTransform>(collider), Some(&wrong));
        }
        world.get_mut::<Transform>(planet).unwrap().scale = Vec3::splat(2.0);
        pass.run((), &mut world).unwrap();
        let reached = world.get::<ColliderTransform>(collider).unwrap();
        assert_eq!(reached.scale, Vec3::splat(2.0));
        assert_eq!(reached.translation, Vec3::X * 2.0);
    }

    #[test]
    fn rootless_collider_transform_tracks_parent_removal() {
        let mut app = App::new();
        app.init_resource::<PhysicsHierarchy>();
        app.add_systems(Update, propagate_collider_transforms_rootless);
        let parent = app
            .world_mut()
            .spawn(Transform::from_scale(Vec3::splat(2.0)))
            .id();
        let collider = app
            .world_mut()
            .spawn((
                Transform::from_translation(Vec3::X),
                ColliderTransform::default(),
                ChildOf(parent),
            ))
            .id();
        app.update();
        assert_eq!(
            app.world()
                .get::<ColliderTransform>(collider)
                .unwrap()
                .translation,
            Vec3::X * 2.0
        );
        app.world_mut().entity_mut(collider).remove::<ChildOf>();
        app.update();
        let transform = app.world().get::<ColliderTransform>(collider).unwrap();
        assert_eq!(transform.translation, Vec3::X);
        assert_eq!(transform.scale, Vec3::ONE);
    }

    #[test]
    fn collider_preparation_consumes_current_rootless_scale_before_mass_reduction() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            lunco_physics::body_mass::with_geometry_preparation(PhysicsPlugins::default().build()),
            BigSpacePhysicsBridgePlugin,
        ));
        app.init_asset::<Mesh>();
        app.insert_resource(Gravity::ZERO);
        let root = app.world_mut().spawn(Grid::default()).id();
        app.world_mut()
            .insert_resource(lunco_spatial::ActivePhysicsFrame(root));
        let group = app
            .world_mut()
            .spawn((
                CellCoord::ZERO,
                Transform::from_scale(Vec3::splat(2.0)),
                ChildOf(root),
            ))
            .id();
        let mut collider = Collider::cuboid(1.0, 1.0, 1.0);
        collider.set_scale(Vec3::splat(3.0), 10);
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                collider,
                Transform::from_scale(Vec3::splat(3.0)),
                GlobalTransform::from(Transform::from_scale(Vec3::splat(99.0))),
                ChildOf(group),
            ))
            .id();
        app.finish();
        app.cleanup();
        app.world_mut().run_schedule(PreUpdate);
        assert!(app.world().resource::<PhysicsFrameContractStatus>().ready);
        assert_eq!(
            app.world().get::<Collider>(body).unwrap().scale(),
            Vec3::splat(6.0)
        );
        assert_eq!(
            app.world().get::<ComputedMass>(body).unwrap().value(),
            216.0
        );
        assert!(
            app.world()
                .get::<ComputedAngularInertia>(body)
                .unwrap()
                .is_finite()
        );

        app.world_mut().get_mut::<Transform>(group).unwrap().scale = Vec3::splat(4.0);
        app.world_mut().run_schedule(FixedPostUpdate);
        assert_eq!(
            app.world().get::<Collider>(body).unwrap().scale(),
            Vec3::splat(12.0)
        );
        assert_eq!(
            app.world().get::<ComputedMass>(body).unwrap().value(),
            1728.0
        );
    }

    #[test]
    fn frame_contract_lifecycle_ticks_reach_each_consumer_without_pose_invalidation() {
        use bevy::ecs::schedule::ScheduleLabel;
        #[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
        enum Probe {
            Admission,
            Fixed,
        }
        #[derive(Resource, Default)]
        struct Wakes([usize; 2]);
        fn admission(mut wakes: ResMut<Wakes>) {
            wakes.0[0] += 1;
        }
        fn fixed(mut wakes: ResMut<Wakes>) {
            wakes.0[1] += 1;
        }
        fn observe(app: &mut App, expected: usize) {
            app.world_mut().run_schedule(Probe::Admission);
            app.world_mut().run_schedule(Probe::Fixed);
            assert_eq!(app.world().resource::<Wakes>().0, [expected; 2]);
        }
        fn immutable<T: Component<Mutability = bevy::ecs::component::Immutable>>() {}
        immutable::<ChildOf>();
        let mut app = App::new();
        install_physics_frame_contract_tracking(&mut app);
        app.init_resource::<Wakes>()
            .init_schedule(Probe::Admission)
            .init_schedule(Probe::Fixed)
            .add_systems(
                Probe::Admission,
                admission.run_if(physics_frame_contract_inputs_changed),
            )
            .add_systems(
                Probe::Fixed,
                fixed.run_if(physics_frame_contract_inputs_changed),
            );
        observe(&mut app, 1);
        observe(&mut app, 1);
        let first = app.world_mut().spawn_empty().id();
        let second = app.world_mut().spawn_empty().id();
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Collider::sphere(1.0),
                CellCoord::ZERO,
                Transform::default(),
                ChildOf(first),
            ))
            .id();
        observe(&mut app, 2);
        app.world_mut()
            .get_mut::<Transform>(body)
            .unwrap()
            .translation
            .x = 1.0;
        app.world_mut().get_mut::<CellCoord>(body).unwrap().x = 1;
        observe(&mut app, 2);
        app.world_mut().entity_mut(body).insert(ChildOf(second));
        observe(&mut app, 3);
        app.world_mut().entity_mut(body).remove::<ChildOf>();
        observe(&mut app, 4);
        app.world_mut().entity_mut(body).remove::<RigidBody>();
        observe(&mut app, 5);
        app.world_mut().entity_mut(body).remove::<Collider>();
        observe(&mut app, 6);
        app.world_mut().entity_mut(body).remove::<CellCoord>();
        observe(&mut app, 7);
        app.world_mut().entity_mut(first).insert(Grid::default());
        observe(&mut app, 8);
        app.world_mut().entity_mut(first).remove::<Grid>();
        observe(&mut app, 9);
        app.world_mut()
            .insert_resource(lunco_spatial::ActivePhysicsFrame(first));
        observe(&mut app, 10);
        app.world_mut()
            .insert_resource(lunco_spatial::ActivePhysicsFrame(second));
        observe(&mut app, 11);
        app.world_mut()
            .remove_resource::<lunco_spatial::ActivePhysicsFrame>();
        observe(&mut app, 12);
        app.world_mut().entity_mut(body).insert(CellCoord::ZERO);
        // A second mutation between the consumers must remain visible to the
        // fixed consumer even after admission has observed the earlier edit.
        app.world_mut().run_schedule(Probe::Admission);
        app.world_mut().entity_mut(body).insert(RigidBody::Dynamic);
        app.world_mut().run_schedule(Probe::Fixed);
        assert_eq!(app.world().resource::<Wakes>().0, [13; 2]);
        app.world_mut().run_schedule(Probe::Admission);
        app.world_mut().run_schedule(Probe::Fixed);
        assert_eq!(app.world().resource::<Wakes>().0, [14, 13]);
    }

    #[test]
    fn reversed_bvh_discovery_has_the_same_native_contact_trajectory() {
        fn trial(reverse: bool) -> Vec<(DVec3, Quat, Vec3, Vec3)> {
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                AssetPlugin::default(),
                bevy::transform::TransformPlugin,
                PhysicsPlugins::default(),
            ));
            app.init_asset::<Mesh>();
            app.insert_resource(Gravity::ZERO);
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_secs_f64(1.0 / 60.0),
            ));
            app.add_systems(
                PhysicsSchedule,
                canonicalize_contact_pairs
                    .after(PhysicsStepSystems::BroadPhase)
                    .before(PhysicsStepSystems::NarrowPhase),
            );
            let a = app
                .world_mut()
                .spawn((
                    RigidBody::Dynamic,
                    Collider::cuboid(1.2, 0.7, 0.9),
                    Position(DVec3::ZERO),
                    Rotation(Quat::from_rotation_y(0.17)),
                    Transform::default(),
                    lunco_physics::PhysicsOrderKey("/A".into()),
                ))
                .id();
            let b = app
                .world_mut()
                .spawn((
                    RigidBody::Dynamic,
                    Collider::cuboid(0.8, 0.6, 1.1),
                    Position(DVec3::new(0.78, 0.01, 0.02)),
                    Rotation(Quat::from_rotation_x(0.031)),
                    Transform::default(),
                    lunco_physics::PhysicsOrderKey("/B".into()),
                ))
                .id();
            let (first, second) = if reverse { (b, a) } else { (a, b) };
            let mut edge = avian3d::collision::contact_types::ContactEdge::new(first, second);
            edge.body1 = Some(first);
            edge.body2 = Some(second);
            app.world_mut()
                .resource_mut::<ContactGraph>()
                .add_edge_with(edge, |pair| {
                    pair.body1 = Some(first);
                    pair.body2 = Some(second);
                    pair.flags.set(
                        avian3d::collision::contact_types::ContactPairFlags::GENERATE_CONSTRAINTS,
                        true,
                    );
                });
            app.finish();
            app.cleanup();
            let mut samples = Vec::new();
            for _ in 0..40 {
                app.update();
                for e in [a, b] {
                    let w = app.world();
                    samples.push((
                        w.get::<Position>(e).unwrap().0,
                        w.get::<Rotation>(e).unwrap().0,
                        w.get::<LinearVelocity>(e).unwrap().0,
                        w.get::<AngularVelocity>(e).unwrap().0,
                    ));
                }
            }
            assert!(
                samples.iter().any(|s| s.2.length() > 0.0),
                "native contact solver must run"
            );
            samples
        }
        for (index, (left, right)) in trial(false).iter().zip(trial(true)).enumerate() {
            assert_eq!(
                *left, right,
                "contact endpoint roles changed native body sample {index}"
            );
        }
    }

    #[test]
    fn pose_refresh_preserves_the_seated_quaternion_hemisphere() {
        let mut world = World::new();
        let frame = world
            .spawn((Grid::new(1000.0, 0.0), Transform::default()))
            .id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        world.insert_resource(PhysicsFrameTransportState {
            frame: Some(frame),
            ..Default::default()
        });
        let target = Quat::from_rotation_y(-135.0_f32.to_radians());
        let previous = Transform::from_xyz(2.0, 59.0, 2.0).with_rotation(target);
        let mut shadow = BridgeShadow::default();
        shadow.capture(None, &previous, frame);
        let body = world
            .spawn((
                ChildOf(frame),
                Transform::from_xyz(2.0, 60.0, 2.0).with_rotation(-target),
                Position(DVec3::new(2.0, 59.0, 2.0)),
                Rotation(target),
                LinearVelocity::ZERO,
                AngularVelocity::ZERO,
                shadow,
                lunco_physics::PhysicsPoseSeeded,
            ))
            .id();
        world.init_resource::<PhysicsHierarchy>();
        world.run_system_once(pose_to_position_fixed_step).unwrap();
        let refreshed = world.get::<Rotation>(body).unwrap().0;
        assert!(
            refreshed.dot(target) > 0.0,
            "pose refresh changed quaternion sign: {refreshed:?}"
        );
        let basis = Quat::from_rotation_x(0.4);
        let mut constraint =
            avian3d::dynamics::solver::xpbd::joints::FixedAngleConstraintShared::default();
        constraint.prepare(Quat::IDENTITY, refreshed, target * basis, basis);
        assert!(constraint.rotation_difference.w > 0.0);
        assert!(
            (world.get::<Position>(body).unwrap().0 - DVec3::new(2.0, 60.0, 2.0)).length() < 1.0e-5
        );
    }

    #[test]
    fn bridge_owned_writeback_is_not_an_external_pose_change() {
        let frame = Entity::from_bits(7);
        let transform =
            Transform::from_xyz(1.0, 2.0, 3.0).with_rotation(Quat::from_rotation_y(0.25));
        let mut shadow = BridgeShadow::default();
        shadow.capture(None, &transform, frame);

        assert!(shadow.matches_current_pose(None, &transform, frame));

        let moved = Transform::from_xyz(1.0, 2.01, 3.0).with_rotation(Quat::from_rotation_y(0.25));
        assert!(!shadow.matches_current_pose(None, &moved, frame));
        assert!(!shadow.matches_current_pose(None, &transform, Entity::from_bits(8)));
    }

    #[test]
    fn admission_waits_only_for_simulated_bodies_that_still_need_the_old_frame() {
        let old_frame = Entity::from_bits(7);
        let active_frame = Entity::from_bits(8);
        let fresh_transform = Transform::default();
        let fresh = BridgeShadow::default();
        assert!(!requires_fixed_frame_handoff(
            Some(old_frame),
            active_frame,
            [(&fresh, None)].into_iter(),
        ));

        let mut established = BridgeShadow::default();
        established.capture(None, &fresh_transform, old_frame);
        assert!(!requires_fixed_frame_handoff(
            Some(old_frame),
            active_frame,
            [(&established, None)].into_iter(),
        ));
        established.simulated = true;
        assert!(requires_fixed_frame_handoff(
            Some(old_frame),
            active_frame,
            [(&established, None)].into_iter(),
        ));
        assert!(!requires_fixed_frame_handoff(
            Some(old_frame),
            active_frame,
            [(&established, Some(&lunco_core::PhysicsPoseAuthoritative))].into_iter(),
        ));
        assert!(!requires_fixed_frame_handoff(
            Some(active_frame),
            active_frame,
            [(&established, None)].into_iter(),
        ));
    }

    #[test]
    fn disconnected_physics_is_held_before_solver_admission() {
        let mut world = World::new();
        world.init_resource::<lunco_core::RuntimeDiagnostics>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        world.init_resource::<PhysicsFrameContractStatus>();
        world.spawn((RigidBody::Dynamic, Transform::default()));

        world
            .run_system_once(validate_physics_frame_contract)
            .expect("frame validation system runs");

        assert!(
            world
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::FRAME_CONTRACT)
        );
        assert!(
            world
                .resource::<lunco_core::RuntimeDiagnostics>()
                .findings
                .iter()
                .any(|finding| finding.code == "physics-frame")
        );
        assert!(!world.resource::<PhysicsFrameContractStatus>().ready);
    }

    #[test]
    fn seeded_pose_rejects_invalid_rotations_and_disconnected_hierarchy() {
        fn read_pose(
            world: &mut World,
            body: Entity,
            frame: Entity,
        ) -> Result<(GridPos, GridRot), String> {
            let transform = *world.get::<Transform>(body).unwrap();
            let cell = world.get::<CellCoord>(body).copied();
            let mut state: SystemState<(
                Query<&lunco_spatial::ExactTranslation>,
                Query<&ChildOf>,
                Query<&Grid>,
                Query<(Option<&CellCoord>, &Transform)>,
            )> = SystemState::new(world);
            let (exact, parents, grids, spatial) = state.get(world).unwrap();
            seeded_pose_in_active_frame(
                body,
                frame,
                cell.as_ref(),
                &transform,
                &exact,
                &parents,
                &grids,
                &spatial,
            )
        }
        let mut world = World::new();
        let frame = world.spawn(Grid::new(1000.0, 0.0)).id();
        let parent = world
            .spawn((Transform::default(), CellCoord::ZERO, ChildOf(frame)))
            .id();
        let body = world.spawn((Transform::default(), ChildOf(parent))).id();
        assert!(read_pose(&mut world, body, frame).is_ok());

        for target in [body, parent] {
            world.get_mut::<Transform>(target).unwrap().rotation =
                Quat::from_xyzw(0.0, 0.0, 0.0, 2.0);
            let error = read_pose(&mut world, body, frame).unwrap_err();
            assert!(error.contains("non-unit rotation"));
            assert!(error.contains(&format!("{target:?}")));
            world.get_mut::<Transform>(target).unwrap().rotation = Quat::IDENTITY;
        }
        let disconnected = world.spawn(Transform::default()).id();
        assert!(
            read_pose(&mut world, disconnected, frame)
                .unwrap_err()
                .contains("no valid BigSpace pose")
        );
        let mut deepest = parent;
        for _ in 0..lunco_spatial::coords::MAX_SPATIAL_HIERARCHY_DEPTH {
            deepest = world.spawn((Transform::default(), ChildOf(deepest))).id();
        }
        assert_eq!(
            read_pose(&mut world, deepest, frame).unwrap_err(),
            lunco_spatial::coords::CoordinateError::DepthExceeded {
                entity: deepest,
                limit: lunco_spatial::coords::MAX_SPATIAL_HIERARCHY_DEPTH,
            }
            .to_string()
        );
        world.entity_mut(body).insert(RigidBody::Dynamic);
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        world.init_resource::<PhysicsFrameContractStatus>();
        world.init_resource::<lunco_core::RuntimeDiagnostics>();
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        world.get_mut::<Transform>(parent).unwrap().rotation = Quat::from_xyzw(0.0, 0.0, 0.0, 0.0);
        world
            .run_system_once(validate_physics_frame_contract)
            .unwrap();
        assert!(!world.resource::<PhysicsFrameContractStatus>().ready);
        assert_eq!(
            world
                .resource::<lunco_core::RuntimeFaults>()
                .first
                .as_ref()
                .unwrap()
                .kind,
            "avian-backend-pose-invalid"
        );
        assert!(
            world
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
        );
    }

    #[test]
    fn collider_preparation_rejects_invalid_rotation_and_hierarchy() {
        for over_depth in [false, true] {
            let mut world = World::new();
            world.init_resource::<lunco_core::RuntimeFaults>();
            world.init_resource::<lunco_physics::PhysicsHolds>();
            let mut parent = world.spawn(Grid::new(1000.0, 0.0)).id();
            if over_depth {
                for _ in 0..lunco_spatial::coords::MAX_SPATIAL_HIERARCHY_DEPTH {
                    parent = world.spawn((Transform::default(), ChildOf(parent))).id();
                }
            }
            let transform = if over_depth {
                Transform::default()
            } else {
                Transform::from_rotation(Quat::from_xyzw(0.0, 0.0, 0.0, 2.0))
            };
            let collider = world
                .spawn((transform, ColliderTransform::default(), ChildOf(parent)))
                .id();
            world.init_resource::<PhysicsHierarchy>();
            world
                .run_system_once(propagate_collider_transforms_rootless)
                .unwrap();
            assert_eq!(
                world.get::<ColliderTransform>(collider).unwrap(),
                &ColliderTransform::default()
            );
            let fault = world
                .resource::<lunco_core::RuntimeFaults>()
                .first
                .as_ref()
                .unwrap();
            assert_eq!(fault.entity, Some(collider));
            assert_eq!(
                fault.kind,
                if over_depth {
                    "avian-collider-topology-invalid"
                } else {
                    "avian-backend-pose-invalid"
                }
            );
            assert!(
                world
                    .resource::<lunco_physics::PhysicsHolds>()
                    .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
            );
        }
    }

    #[test]
    fn backend_validation_holds_unrepresentable_body_before_avian() {
        let mut world = World::new();
        world.insert_resource(NarrowPhaseConfig::default());
        world.insert_resource(PhysicsLengthUnit(1.0));
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        let entity = world
            .spawn((
                RigidBody::Dynamic,
                Position(DVec3::new(f64::MAX, 0.0, 0.0)),
                Rotation(Quat::IDENTITY),
            ))
            .id();

        world
            .run_system_once(validate_physics_backend_state)
            .expect("backend validation system runs");

        let fault = world
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("unrepresentable body raises a terminal fault");
        assert_eq!(fault.kind, "avian-backend-pose-invalid");
        assert_eq!(fault.entity, Some(entity));
        assert!(
            world
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
        );
    }

    #[test]
    fn backend_validation_holds_unrepresentable_standalone_collider() {
        let mut world = World::new();
        world.insert_resource(NarrowPhaseConfig::default());
        world.insert_resource(PhysicsLengthUnit(1.0));
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        let entity = world
            .spawn((
                Collider::cuboid(1.0, 1.0, 1.0),
                Position(DVec3::new(f64::MAX, 0.0, 0.0)),
                Rotation(Quat::IDENTITY),
            ))
            .id();

        world
            .run_system_once(validate_physics_backend_state)
            .expect("backend validation system runs");

        let fault = world
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("unrepresentable collider raises a terminal fault");
        assert_eq!(fault.kind, "avian-collider-aabb-invalid");
        assert_eq!(fault.entity, Some(entity));
        assert!(
            world
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
        );
    }

    #[test]
    fn world_pose_round_trips_through_cell_remainder() {
        let mut world = World::new();
        // Parent grid at a large heliocentric offset (cell (150_000_000, 0, 0)
        // on a 1 km edge ≈ 1.5e11 m — the 16 km f32 ULP regime), rotated 37°
        // about Y (a non-trivial ancestor rotation, the "spinning grid" case).
        let edge = 1_000.0_f32;
        let grid = Grid::new(edge, 0.0);
        let grid_cell = CellCoord::new(150_000_000, 0, 0);
        let grid_rot = Quat::from_rotation_y(0.6435); // ~37°
        let root_grid = world
            .spawn((
                Grid::new(edge, 0.0),
                CellCoord::ZERO,
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        let grid_e = world
            .spawn((
                grid,
                grid_cell,
                Transform::from_rotation(grid_rot),
                GlobalTransform::default(),
                ChildOf(root_grid),
            ))
            .id();
        let b_cell = CellCoord::new(3, -1, 2);
        let b_tf =
            Transform::from_xyz(120.0, -40.0, 80.0).with_rotation(Quat::from_rotation_y(0.1745));
        let body = world
            .spawn((b_cell, b_tf, GlobalTransform::default(), ChildOf(grid_e)))
            .id();

        let mut state: SystemState<(
            Query<&ChildOf>,
            Query<&Grid>,
            Query<(Option<&CellCoord>, &Transform)>,
        )> = SystemState::new(&mut world);
        let (q_parents, q_grids, q_spatial) = state
            .get(&world)
            .expect("read-only queries always validate");

        // READ direction: body world pose (typed grid-absolute).
        let (p, r) = world_pose(body, &q_parents, &q_grids, &q_spatial).unwrap();
        assert!(
            p.0.length() > 1.0e11,
            "world pose {p:?} not at astronomical scale"
        );

        // WRITEBACK direction: the live writeback conversion, world → parent
        // grid → remainder against the CURRENT cell (the bridge never rewrites
        // the cell itself).
        let (rem, local_rot) = solved_body_local_pose(
            body,
            p.0,
            r.0,
            Some(&b_cell),
            root_grid,
            |_| None,
            &q_parents,
            &q_grids,
            &q_spatial,
            &mut Vec::new(),
        )
        .expect("body remains a direct child of its BigSpace Grid");

        assert!(
            (rem - Vec3::new(120.0, -40.0, 80.0)).length() < 1e-2,
            "remainder {rem:?}"
        );
        let rot_err = local_rot.angle_between(b_tf.rotation).abs();
        assert!(rot_err < 1e-4, "rotation error {rot_err}");
    }

    #[test]
    fn frame_cache_reset_clears_contact_warm_start_state() {
        let mut pair = ContactPair::new(
            Entity::PLACEHOLDER,
            Entity::PLACEHOLDER,
            avian3d::collision::contact_types::ContactId::PLACEHOLDER,
        );
        let mut point = ContactPoint::new(Vec3::ZERO, Vec3::ZERO, DVec3::ZERO, 0.0);
        point.normal_impulse = 4.0;
        point.warm_start_normal_impulse = 3.0;
        point.warm_start_tangent_impulse = Vec2::new(2.0, -1.0);
        pair.manifolds.push(ContactManifold::new([point], Vec3::Y));

        clear_contact_warm_start(&mut pair);

        let point = &pair.manifolds[0].points[0];
        assert_eq!(point.normal_impulse, 0.0);
        assert_eq!(point.warm_start_normal_impulse, 0.0);
        assert_eq!(point.warm_start_tangent_impulse, Vec2::ZERO);
    }
}
