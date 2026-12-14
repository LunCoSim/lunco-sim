//! Transform gizmo integration.
//!
//! Uses `transform-gizmo-bevy` for render-space picking and manipulation. The
//! gizmo never owns a scene transform: this module translates its proxy pose
//! through the authoritative owner boundary. Live entities use the active
//! BigSpace frame and scene command; isolated USD previews use their composed
//! Bevy hierarchy and `ApplyUsdOps`. It also handles:
//! - Making bodies kinematic during gizmo drag
//! - Holding physics integration during manual dragging
//! - Disabling physics interpolation during manual dragging
//! - Restoring dynamic bodies when drag ends
//!
//! **Architectural Note**: a drag is a transaction over one semantic f64 pose.
//! Render `Transform` values are only a frontend representation; BigSpace cell
//! storage and Avian pose state remain owned by their existing adapters.

use std::collections::HashSet;

use avian3d::prelude::{
    AngularVelocity, CustomPositionIntegration, LinearVelocity, RigidBody, RotationInterpolation,
    TranslationInterpolation,
};
use bevy::camera::RenderTarget;
use bevy::math::{DVec3, Rect};
use bevy::picking::{hover::HoverMap, pointer::PointerId};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use lunco_doc::DocumentId;
use lunco_scene_command_contracts::TransformEntity;
use lunco_usd_bevy_scene::{UsdPrimPath, is_preview_entity};
use lunco_usd_document::document::LayerId;
use lunco_usd_viewport_core::{UsdPreviewId, UsdViewportState};
use lunco_usd_viewport_runtime::{USD_PREVIEW_VIEW_PANEL_ID, USD_VIEWPORT_PANEL_ID};
use lunco_viewport_core::PanelRect;
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::scene_pick::ScenePickGate;
use lunco_workbench_core::viewport::PanelRects;
use transform_gizmo_bevy::{
    GizmoCamera, GizmoDragStarted, GizmoDragging, GizmoMode, GizmoOptions, GizmoTarget,
};

const SCALE_MODES: [GizmoMode; 7] = [
    GizmoMode::ScaleX,
    GizmoMode::ScaleY,
    GizmoMode::ScaleZ,
    GizmoMode::ScaleUniform,
    GizmoMode::ScaleXY,
    GizmoMode::ScaleXZ,
    GizmoMode::ScaleYZ,
];

fn is_scale_mode(mode: GizmoMode) -> bool {
    SCALE_MODES.contains(&mode)
}

/// Configure the standard transform-gizmo frontend for the live-scene
/// contract. USD preview capability is enabled by [`sync_gizmo_camera`] only
/// when the focused presentation owner is an isolated preview.
fn configure_gizmo_modes(mut options: ResMut<GizmoOptions>) {
    for mode in SCALE_MODES {
        options.gizmo_modes.remove(mode);
    }
}

/// Saves the user's gizmo configuration while orbital presentation owns the
/// live viewport and the transform frontend is disabled there.
#[derive(Resource, Default)]
struct GizmoVisibilityState {
    saved_options: Option<GizmoOptions>,
}

/// The authoritative lifecycle of a gizmo edit.
///
/// Bevy command insertion is deferred, so a component query is not a drag
/// session. Keeping the captured entities here makes capture/restore idempotent
/// across frames and scene reloads. BigSpace origin ownership remains with the
/// persistent `OriginAnchor`; a gizmo drag never changes that hierarchy owner.
#[derive(Resource, Default)]
struct GizmoDragSession {
    /// Real entities whose pre-drag state is owned by this session.
    targets: HashSet<Entity>,
}

/// Owns a primary-pointer gesture that began on a gizmo proxy.
///
/// The proxy is selected from Bevy's current occlusion-aware hover map on the
/// press frame. Keeping the capture until release prevents preview panning from
/// taking over when the pointer leaves the image. A cancelled preview gesture
/// continues blocking pan until release so ownership never transfers midway.
#[derive(Resource, Default)]
pub struct GizmoPointerCapture {
    proxy: Option<Entity>,
    preview: bool,
    cancelled: bool,
}

impl GizmoPointerCapture {
    /// Whether a gizmo handle owns the primary button: from the press that
    /// grabbed it until release or cancellation.
    pub fn captured(&self) -> bool {
        self.proxy.is_some()
    }
}

lunco_hooks::declare_hook! {
    id: "scene.gizmo.commit", owner: "lunco-luncosim-edit-gizmo-ui",
    description: "Choose whether a finished gizmo drag of a live scene entity stays live (`Interactive`) or is authored into its document (`Persistent`).",
    signature: [facts: Map], output: String, deterministic: false, required: false, installable: true,
}

/// Ask the `scene.gizmo.commit` policy how a finished live drag commits.
///
/// Facts: `entity_id`, `path` (the USD prim path, empty when the entity has
/// none), `translation` and `rotation` (`[x, y, z, w]`). With no policy
/// installed a drag stays live, the documented default intent of an edit. A
/// failing or invalid policy keeps the drag live too and reports
/// `gizmo.commit-policy-failed`, so the user's move is never undone by it.
fn gizmo_commit_intent(
    entity_id: u64,
    path: &str,
    translation: DVec3,
    rotation: bevy::math::DQuat,
    commands: &mut Commands,
) -> lunco_core::EditIntent {
    use lunco_hooks::{
        HookValue, RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeRoute,
    };
    let facts = HookValue::map([
        ("entity_id", HookValue::UInt(entity_id)),
        ("path", HookValue::str(path)),
        (
            "translation",
            HookValue::Array(translation.to_array().map(HookValue::Float).to_vec()),
        ),
        (
            "rotation",
            HookValue::Array(rotation.to_array().map(HookValue::Float).to_vec()),
        ),
    ]);
    let context = RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(RuntimeRoute::application(RuntimeCycle::Interaction)),
        phase: RuntimePhase::Event,
        clock: RuntimeClock::None,
        time_seconds: None,
        delta_seconds: None,
        sequence: None,
        producer: None,
    };
    let failure = match lunco_hooks::invoke_with_context("scene.gizmo.commit", &[facts], context) {
        None => return lunco_core::EditIntent::Interactive,
        Some(Ok(HookValue::Str(intent))) if intent == "Interactive" => {
            return lunco_core::EditIntent::Interactive;
        }
        Some(Ok(HookValue::Str(intent))) if intent == "Persistent" => {
            return lunco_core::EditIntent::Persistent;
        }
        Some(Ok(other)) => {
            format!("returned {other:?}; expected \"Interactive\" or \"Persistent\"")
        }
        Some(Err(error)) => error.to_string(),
    };
    commands.trigger(lunco_telemetry_core::OrderedTelemetryEvent(
        lunco_telemetry_core::TelemetryEvent {
            name: "gizmo.commit-policy-failed".to_owned(),
            source: entity_id,
            severity: lunco_telemetry_core::Severity::Warning,
            data: lunco_telemetry_core::TelemetryValue::String(format!(
                "Gizmo commit policy for {path} {failure}; the move stays live and unsaved"
            )),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        },
    ));
    lunco_core::EditIntent::Interactive
}

/// The authoritative owner of a gizmo transaction.
///
/// Live scene entities use the existing BigSpace/Avian pose and restoration
/// contract. Isolated USD previews use their explicit document lease and
/// parent-local Bevy transform; they never enter the live physics path.
#[derive(Clone, Debug)]
enum GizmoDragOwner {
    Live {
        active_frame: Entity,
        original_body: Option<RigidBody>,
        original_drive: Option<lunco_physics::KinematicDrive>,
        had_custom_position_integration: bool,
        had_translation_interpolation: bool,
        had_rotation_interpolation: bool,
    },
    UsdPreview {
        preview: UsdPreviewId,
        doc: DocumentId,
        edit_target: LayerId,
        generation: u64,
        path: String,
    },
}

/// Captures the pre-drag pose and its authoritative owner.
#[derive(Component)]
struct GizmoDragState {
    /// The pose before the drag. Live poses are in `owner`'s active frame;
    /// preview poses are local to the selected USD prim's Bevy parent.
    pub owner: GizmoDragOwner,
    pub original_position: DVec3,
    pub original_rotation: bevy::math::DQuat,
    /// Preview-local scale before the drag. `None` for live entities because
    /// the live physics contract does not expose scale editing.
    pub original_scale: Option<DVec3>,
    /// The latest valid pose proposed by the gizmo in the same space as the
    /// original pose.
    pub current_position: DVec3,
    pub current_rotation: bevy::math::DQuat,
    /// Latest preview-local scale proposed by the gizmo, when scale editing is
    /// owned by the USD preview transaction.
    pub current_scale: Option<DVec3>,
}

/// Marks an entity as selected for gizmo editing. The `GizmoTarget` the gizmo
/// crate actually drives lives on a [`GizmoProxy`], never here — see
/// [`spawn_gizmo_proxies`].
#[derive(Component)]
pub struct GizmoSelected;

/// A render-frame stand-in that carries the `GizmoTarget` for one real entity.
///
/// **Why.** `transform-gizmo-bevy::update_gizmos` builds its view matrix from the
/// camera's `GlobalTransform` (render frame) but reads each target's pose from
/// `&Transform` (`lib.rs:496`/`:521`). Those coincide only in a world without
/// big_space. In the moonbase twin they differ by `(cell - origin_cell) *
/// cell_edge`: measured at exactly 1999.9985 m — the rover at cell.y=0/local
/// y=1946.5, the origin anchor at cell.y=1. The handles were drawn a
/// whole cell off-screen. The selection AABB reads `GlobalTransform`, so it kept
/// landing correctly and made this look gizmo-specific. It works in the luncosim
/// scene only because everything there sits in the origin cell, where the two
/// frames are the same.
///
/// **Why a proxy rather than swapping the real entity into the render frame.**
/// Any system that mutates the real `Transform` conflicts with `update_gizmos`
/// (`&mut Transform`), which is a private fn — so Bevy orders them arbitrarily
/// and there is nothing to `.before()`. The swap is unorderable by construction,
/// and when it loses the race a render-frame value propagates and teleports the
/// object a cell away. A proxy removes the conflict: the crate only ever touches
/// the proxy, we only ever touch the real entity, and a failure can't move
/// anything because the real `Transform` is written only while a drag is active.
///
/// The proxy is unparented and has no `CellCoord`, so its `Transform` *is* its
/// render-frame pose — exactly the frame the gizmo assumes.
#[derive(Component)]
struct GizmoProxy {
    /// The real entity this proxy edits.
    pub target: Entity,
}

/// Marker so a selection can't spawn two proxies.
#[derive(Component)]
struct HasGizmoProxy;

/// Spawns a [`GizmoProxy`] for each newly selected entity.
fn spawn_gizmo_proxies(
    q_new: Query<(Entity, &GlobalTransform), (With<GizmoSelected>, Without<HasGizmoProxy>)>,
    mut commands: Commands,
) {
    for (target, global) in &q_new {
        let (scale, rotation, translation) = global.to_scale_rotation_translation();
        commands.spawn((
            Name::new("GizmoProxy"),
            Transform::from_translation(translation)
                .with_rotation(rotation)
                .with_scale(scale),
            GlobalTransform::default(),
            GizmoTarget::default(),
            GizmoProxy { target },
        ));
        commands.entity(target).try_insert(HasGizmoProxy);
    }
}

/// Despawns proxies whose target was deselected or despawned.
fn despawn_gizmo_proxies(
    q_proxies: Query<(Entity, &GizmoProxy)>,
    q_selected: Query<(), With<GizmoSelected>>,
    mut commands: Commands,
) {
    for (proxy, link) in &q_proxies {
        if q_selected.get(link.target).is_err() {
            commands.entity(proxy).try_despawn();
            commands.entity(link.target).try_remove::<HasGizmoProxy>();
        }
    }
}

/// Parks each proxy on the pose owned by its current side of the transaction.
///
/// Idle proxies use the target's propagated render pose. During a drag the
/// Live transactions own an active-frame f64 pose, which is projected back
/// through BigSpace every frame. Preview transactions own a parent-local pose
/// and are refreshed by ordinary Bevy hierarchy propagation.
///
/// Runs after `TransformSystems::Propagate` (big_space's propagation is in that
/// set), so the `GlobalTransform` read here is this frame's.
fn sync_gizmo_proxies(
    mut q_proxies: Query<(&mut Transform, &GizmoProxy, &GizmoTarget)>,
    q_targets: Query<&GlobalTransform, Without<GizmoProxy>>,
    q_drag: Query<&GizmoDragState, Without<GizmoProxy>>,
    q_grids: Query<&big_space::prelude::Grid>,
) {
    for (mut tf, link, _gizmo_target) in &mut q_proxies {
        if let Ok(state) = q_drag.get(link.target) {
            if let GizmoDragOwner::Live { active_frame, .. } = &state.owner {
                let Ok(grid) = q_grids.get(*active_frame) else {
                    continue;
                };
                let (render_position, render_rotation) =
                    lunco_spatial::coords::grid_absolute_pose_to_render(
                        grid,
                        lunco_spatial::coords::GridPos(state.current_position),
                        lunco_spatial::coords::GridRot(state.current_rotation),
                    );
                tf.translation = render_position.0.as_vec3();
                tf.rotation = render_rotation.0.as_quat();
                tf.scale = Vec3::ONE;
                continue;
            }
        }
        let Ok(global) = q_targets.get(link.target) else {
            continue;
        };
        let (scale, rotation, translation) = global.to_scale_rotation_translation();
        tf.translation = translation;
        tf.rotation = rotation;
        tf.scale = scale;
    }
}

/// Convert the gizmo frontend's render-space pose into the active semantic
/// frame. Both the live drag and the release edge use this exact conversion;
/// keeping it here prevents the release edge from falling back to a stale
/// cached pose or inventing a second frame convention.
fn proxy_pose_to_active_frame(
    grid: &big_space::prelude::Grid,
    tf: &Transform,
) -> Option<(DVec3, bevy::math::DQuat)> {
    if !tf.translation.is_finite()
        || !tf.rotation.is_finite()
        || tf.rotation.length_squared() < 1.0e-12
        || !tf.scale.is_finite()
    {
        return None;
    }

    let (position, rotation) = lunco_spatial::coords::render_pose_to_grid_absolute(
        grid,
        lunco_spatial::coords::RenderPos::from_render_f32(tf.translation),
        lunco_spatial::coords::GridRot::from_render_rotation(tf.rotation),
    );
    if !position.0.is_finite() || !rotation.0.is_finite() {
        return None;
    }
    Some((position.0, rotation.0))
}

/// Convert the gizmo frontend's render-space pose into a preview prim's local
/// transform using Bevy's authoritative hierarchy transform operation.
///
/// Preview entities are ordinary USD projections, not BigSpace bodies. Their
/// authored transform is local to the composed USD parent, so the render-space
/// proxy must be reparented through the current parent `GlobalTransform` before
/// it can be written to the projection or authored as the typed
/// `SetTranslate`/`SetRotate`/`SetScale` operations.
fn proxy_transform_to_preview_local(
    entity: Entity,
    tf: &Transform,
    q_parents: &Query<&ChildOf>,
    q_globals: &Query<&GlobalTransform, Without<GizmoProxy>>,
) -> Option<Transform> {
    let parent = match q_parents.get(entity) {
        Ok(parent) => Some(q_globals.get(parent.parent()).ok()?),
        Err(_) => None,
    };
    preview_global_to_local_transform(tf, parent)
}

fn preview_global_to_local_transform(
    tf: &Transform,
    parent: Option<&GlobalTransform>,
) -> Option<Transform> {
    let local = match parent {
        Some(parent) => GlobalTransform::from(*tf).reparented_to(parent),
        None => *tf,
    };
    if !local.translation.is_finite()
        || !local.rotation.is_finite()
        || local.rotation.length_squared() < 1.0e-12
        || !local.scale.is_finite()
    {
        return None;
    }
    Some(local)
}

fn local_transform_pose(tf: &Transform) -> Option<(DVec3, bevy::math::DQuat)> {
    if !tf.translation.is_finite()
        || !tf.rotation.is_finite()
        || tf.rotation.length_squared() < 1.0e-12
        || !tf.scale.is_finite()
    {
        return None;
    }
    Some((tf.translation.as_dvec3(), tf.rotation.as_dquat()))
}

/// Transfers the proxy's complete render pose into the real entity.
///
/// This is deliberately an absolute conversion, never a render-space delta:
/// render → active-frame f64 → actual parent-local `(CellCoord, Transform)`.
/// Live poses also drive Avian through `KinematicDrive`; the BigSpace physics
/// bridge remains the sole live Position/Rotation adapter. Preview poses stay
/// outside that path and update only their projected local `Transform`.
fn apply_gizmo_proxy_drag(
    q_proxies: Query<(&Transform, &GizmoProxy, &GizmoTarget)>,
    mut world: ParamSet<(
        (
            lunco_physics::SimulationPoseQuery<Without<GizmoProxy>>,
            Query<Option<&big_space::prelude::CellCoord>, Without<GizmoProxy>>,
        ),
        Query<&mut Transform, Without<GizmoProxy>>,
        Query<&mut lunco_physics::KinematicDrive, (With<GizmoDragState>, Without<GizmoProxy>)>,
        Query<&mut GizmoDragState, Without<GizmoProxy>>,
    )>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    q_grids: Query<&big_space::prelude::Grid>,
    q_parents: Query<&ChildOf>,
    q_globals: Query<&GlobalTransform, Without<GizmoProxy>>,
    mut commands: Commands,
) {
    for (tf, link, gizmo_target) in &q_proxies {
        if !gizmo_target.is_active() {
            continue;
        }
        let Ok(owner) = world.p3().get(link.target).map(|state| state.owner.clone()) else {
            continue;
        };
        if let GizmoDragOwner::UsdPreview { .. } = owner {
            let Some(local) =
                proxy_transform_to_preview_local(link.target, tf, &q_parents, &q_globals)
            else {
                continue;
            };
            if let Ok(mut target_tf) = world.p1().get_mut(link.target) {
                *target_tf = local;
            } else {
                continue;
            }
            let Some((position, rotation)) = local_transform_pose(&local) else {
                continue;
            };
            if let Ok(mut state) = world.p3().get_mut(link.target) {
                state.current_position = position;
                state.current_rotation = rotation;
                state.current_scale = Some(local.scale.as_dvec3());
            }
            continue;
        }
        let GizmoDragOwner::Live {
            active_frame: drag_frame,
            ..
        } = owner
        else {
            continue;
        };
        // A BigSpace handoff invalidates the transaction. Do not reinterpret a
        // proxy pose captured in the old semantic frame through the new frame
        // for even one interaction update; Last-stage cleanup will discard it.
        if drag_frame != active_frame.0 {
            continue;
        }
        let Ok(grid) = q_grids.get(drag_frame) else {
            continue;
        };
        let Some((position, rotation)) = proxy_pose_to_active_frame(grid, tf) else {
            continue;
        };

        let (old_cell, new_cell, new_translation, new_rotation) = {
            let (poses, cells) = world.p0();
            let Ok(old_cell) = cells.get(link.target) else {
                continue;
            };
            let Some((new_cell, new_translation, new_rotation)) = poses.child_storage(
                link.target,
                lunco_spatial::coords::GridPos(position),
                lunco_spatial::coords::GridRot(rotation),
            ) else {
                continue;
            };
            (old_cell.copied(), new_cell, new_translation, new_rotation)
        };

        if let Ok(mut target_tf) = world.p1().get_mut(link.target) {
            target_tf.translation = new_translation;
            target_tf.rotation = new_rotation;
        } else {
            continue;
        }
        match (new_cell, old_cell) {
            (Some(cell), _) => {
                commands.entity(link.target).try_insert(cell);
            }
            (None, Some(_)) => {
                commands
                    .entity(link.target)
                    .try_remove::<big_space::prelude::CellCoord>();
            }
            (None, None) => {}
        }
        if let Ok(mut drive) = world.p2().get_mut(link.target) {
            drive.set_pose(position, rotation);
        }
        if let Ok(mut state) = world.p3().get_mut(link.target) {
            state.current_position = position;
            state.current_rotation = rotation;
        }
    }
}

/// Snapshot the render-space proxy after the gizmo frontend writes it.
///
/// `transform-gizmo-bevy::update_gizmos` runs in `Last`, after the unpausable
/// interaction schedule that normally transfers active drags. This snapshot
/// keeps the transaction current with that later write and preserves the
/// release-frame pose after the frontend clears its transient active flag. It
/// does not write the real entity or compete with the proxy transform writer.
fn capture_final_gizmo_pose(
    q_proxies: Query<(&Transform, &GizmoProxy)>,
    mut q_drag: Query<&mut GizmoDragState, Without<GizmoProxy>>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    q_grids: Query<&big_space::prelude::Grid>,
    q_parents: Query<&ChildOf>,
    q_globals: Query<&GlobalTransform, Without<GizmoProxy>>,
    session: Res<GizmoDragSession>,
) {
    for (proxy_tf, link) in &q_proxies {
        if !session.targets.contains(&link.target) {
            continue;
        }
        let Ok(mut drag) = q_drag.get_mut(link.target) else {
            continue;
        };
        let resolved = match &drag.owner {
            GizmoDragOwner::Live {
                active_frame: drag_frame,
                ..
            } => {
                if *drag_frame != active_frame.0 {
                    continue;
                }
                let Ok(grid) = q_grids.get(*drag_frame) else {
                    continue;
                };
                proxy_pose_to_active_frame(grid, proxy_tf).map(|pose| (pose, None))
            }
            GizmoDragOwner::UsdPreview { .. } => {
                let parent = q_parents
                    .get(link.target)
                    .ok()
                    .and_then(|parent| q_globals.get(parent.parent()).ok());
                preview_global_to_local_transform(proxy_tf, parent).and_then(|local| {
                    let scale = local.scale.as_dvec3();
                    local_transform_pose(&local).map(|pose| (pose, Some(scale)))
                })
            }
        };
        let Some(((position, rotation), preview_scale)) = resolved else {
            continue;
        };
        drag.current_position = position;
        drag.current_rotation = rotation;
        if let Some(scale) = preview_scale {
            drag.current_scale = Some(scale);
        }
    }
}

/// Mirrors each `GizmoTarget`'s active state onto the core
/// [`lunco_interaction_core::GizmoDragging`] marker, so render/sim crates (e.g. the avatar
/// camera-follow systems) can react to a drag **without** depending on
/// `transform-gizmo-bevy`. This is the only place the marker is written.
fn sync_gizmo_dragging_marker(
    mut commands: Commands,
    q: Query<(&GizmoProxy, &GizmoTarget)>,
    mut drag_mode: ResMut<lunco_interaction_core::DragModeActive>,
) {
    let mut any_active = false;
    for (link, gt) in &q {
        let e = link.target;
        if gt.is_active() {
            any_active = true;
            // `try_*`: a `GizmoTarget` entity can be despawned (scene reset,
            // deselect-then-despawn) between this query read and command apply.
            // The plain `insert`/`remove` then error on the dead entity; the
            // fallible variants no-op instead.
            commands
                .entity(e)
                .try_insert(lunco_interaction_core::GizmoDragging);
        } else {
            commands
                .entity(e)
                .try_remove::<lunco_interaction_core::GizmoDragging>();
        }
    }
    // Single writer of `DragModeActive`: possession is blocked only while a
    // gizmo handle is actively dragged, not merely because something is
    // selected. Selection modifiers are handled by the click observer.
    drag_mode.active = any_active;
}

/// Resolve an active gizmo target to the focused USD preview lease.
///
/// The stage handle and exact preview hierarchy are both required. The handle
/// alone is insufficient because the same composed stage can be projected into
/// the live scene and more than one isolated preview at once.
fn preview_drag_owner(
    entity: Entity,
    viewport: Option<&UsdViewportState>,
    q_paths: &Query<&UsdPrimPath>,
    q_parents: &Query<&ChildOf>,
) -> Option<GizmoDragOwner> {
    let session = viewport?.focused_session()?;
    if !session.projection_ready() {
        return None;
    }
    let prim = q_paths.get(entity).ok()?;
    if prim.stage_handle.id() != session.stage_handle()?.id()
        || prim.path.is_empty()
        || !is_preview_entity(entity, session.scene_root(), q_parents)
    {
        return None;
    }
    Some(GizmoDragOwner::UsdPreview {
        preview: session.id(),
        doc: session.doc(),
        edit_target: session.edit_target().clone(),
        generation: session.projected_generation(),
        path: prim.path.clone(),
    })
}

/// Makes the selected entity kinematic and freezes the coordinate system when gizmo drag starts.
fn capture_gizmo_start(
    gizmo_targets: Query<(Entity, &GizmoProxy)>,
    pointer_capture: Res<GizmoPointerCapture>,
    gizmo_options: Res<GizmoOptions>,
    viewport: Option<Res<UsdViewportState>>,
    q_paths: Query<&UsdPrimPath>,
    q_parents: Query<&ChildOf>,
    preview_roots: Query<(), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
    q_transforms: Query<&Transform, Without<GizmoProxy>>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    simulation_pose: lunco_physics::SimulationPoseQuery,
    q_rigid_bodies: Query<&RigidBody>,
    q_kinematic_state: Query<(
        Has<CustomPositionIntegration>,
        Option<&lunco_physics::KinematicDrive>,
    )>,
    q_interpolation: Query<(Has<TranslationInterpolation>, Has<RotationInterpolation>)>,
    mut session: ResMut<GizmoDragSession>,
    mut simulation_progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) {
    let Some(captured_proxy) = pointer_capture.proxy else {
        return;
    };
    let mut captured_live_any = false;
    for (proxy, link) in gizmo_targets.iter() {
        if !gizmo_options.group_targets && proxy != captured_proxy {
            continue;
        }
        let entity = link.target;
        // `GizmoDragState` is inserted through deferred commands. The session is
        // the synchronous guard against duplicate capture within this schedule.
        if session.targets.contains(&entity) {
            continue;
        }

        let is_preview = lunco_usd_bevy_scene::is_preview_only(entity, &q_parents, &preview_roots);
        if is_preview != pointer_capture.preview {
            continue;
        }
        if is_preview {
            let Some(owner) = preview_drag_owner(entity, viewport.as_deref(), &q_paths, &q_parents)
            else {
                continue;
            };
            let Ok(local) = q_transforms.get(entity) else {
                continue;
            };
            let Some((position, rotation)) = local_transform_pose(local) else {
                continue;
            };
            let scale = local.scale.as_dvec3();
            session.targets.insert(entity);
            info!(
                "GIZMO: USD preview drag started for {:?}, local_pos={:?}",
                entity, position
            );
            commands.entity(entity).try_insert(GizmoDragState {
                owner,
                original_position: position,
                original_rotation: rotation,
                original_scale: Some(scale),
                current_position: position,
                current_rotation: rotation,
                current_scale: Some(scale),
            });
            continue;
        }

        let original_body = q_rigid_bodies.get(entity).copied().ok();
        let (had_custom_position_integration, original_drive) = q_kinematic_state
            .get(entity)
            .map_or((false, None), |(had_custom, drive)| {
                (had_custom, drive.copied())
            });

        // Physical entities come from Avian's exact f64 pose; nonphysical
        // entities come from the active-frame BigSpace hierarchy.
        let Some((position, rotation)) = simulation_pose.pose(entity) else {
            continue;
        };

        // Disable interpolation only after the authoritative pose has been
        // captured. A failed pose lookup leaves the entity untouched.
        let (had_translation, had_rotation) = q_interpolation.get(entity).unwrap_or((false, false));
        if had_translation {
            commands.entity(entity).remove::<TranslationInterpolation>();
        }
        if had_rotation {
            commands.entity(entity).remove::<RotationInterpolation>();
        }

        captured_live_any = true;
        session.targets.insert(entity);

        info!(
            "GIZMO: drag started for {:?}, global_pos={:?}",
            entity, position.0
        );

        commands
            .entity(entity)
            .try_insert(RigidBody::Kinematic)
            .try_insert((
                CustomPositionIntegration,
                lunco_physics::KinematicDrive::new(position.0, rotation.0),
                GizmoDragState {
                    owner: GizmoDragOwner::Live {
                        active_frame: active_frame.0,
                        original_body,
                        original_drive,
                        had_custom_position_integration,
                        had_translation_interpolation: had_translation,
                        had_rotation_interpolation: had_rotation,
                    },
                    original_position: position.0,
                    original_rotation: rotation.0,
                    original_scale: None,
                    current_position: position.0,
                    current_rotation: rotation.0,
                    current_scale: None,
                },
            ));
    }

    if captured_live_any {
        simulation_progress.acquire(
            lunco_core_runtime::SimulationProgressKey::scene_interaction(),
            "Scene editing owns an uncommitted physical pose",
        );
    }
}

/// Finish or cancel the active gizmo transactions and restore their pre-drag
/// state. Live transactions emit the existing
/// [`TransformEntity`] command; USD preview
/// transactions emit one existing [`lunco_usd_core::commands::ApplyUsdOps`]
/// change set. Each owner keeps its authoritative persistence boundary.
fn restore_gizmo_dynamic(
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    viewport: Option<Res<UsdViewportState>>,
    stage_sources: (
        Option<NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>>,
        Option<Res<Assets<lunco_usd_bevy_stage::UsdStageAsset>>>,
    ),
    targets: Query<(&UsdPrimPath, Option<&lunco_usd_bevy_scene::UsdAnimated>)>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    q_drag: Query<(Entity, &GizmoDragState)>,
    mut q_vel: Query<(Option<&mut LinearVelocity>, Option<&mut AngularVelocity>)>,
    q_gid: Query<&lunco_core::GlobalEntityId>,
    mut spatial: ParamSet<(
        (
            lunco_physics::SimulationPoseQuery,
            Query<Option<&big_space::prelude::CellCoord>>,
        ),
        Query<&mut Transform>,
    )>,
    mut session: ResMut<GizmoDragSession>,
    pointer_capture: Option<Res<GizmoPointerCapture>>,
    mut simulation_progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) {
    let mut restored_entities = Vec::new();
    let released = mouse
        .as_deref()
        .is_some_and(|buttons| buttons.just_released(MouseButton::Left));
    let cancelled = keys
        .as_deref()
        .is_some_and(|buttons| buttons.just_pressed(KeyCode::Escape))
        || pointer_capture
            .as_deref()
            .is_some_and(|capture| capture.cancelled);
    for (entity, drag) in q_drag.iter() {
        if !session.targets.contains(&entity) {
            continue;
        }
        // Pointer capture owns every target in this transaction, independently
        // of the gizmo frontend's `Last`-stage active-state update.
        let active = pointer_capture
            .as_deref()
            .is_some_and(|capture| capture.proxy.is_some());
        if active && !released && !cancelled {
            continue;
        }

        let (frame_changed, stale_preview) = match &drag.owner {
            GizmoDragOwner::Live {
                active_frame: drag_frame,
                ..
            } => (active_frame.0 != *drag_frame, false),
            GizmoDragOwner::UsdPreview {
                preview,
                doc,
                generation,
                ..
            } => {
                let current = viewport
                    .as_deref()
                    .and_then(|state| state.session(*preview));
                let stale = current.is_none_or(|session| {
                    session.doc() != *doc || session.projected_generation() != *generation
                });
                (false, stale)
            }
        };
        let cancel_transaction = cancelled || frame_changed || stale_preview;

        info!(
            "GIZMO: drag ended for {:?}, from {:?} to {:?}, restoring coordinate systems",
            entity, drag.original_position, drag.current_position,
        );

        if matches!(&drag.owner, GizmoDragOwner::UsdPreview { .. }) {
            // A document revision or preview close invalidates the captured
            // local pose. The USD projector owns the newer state, so never
            // write the stale snapshot back over it. Escape on an unchanged
            // preview is the ordinary local transaction rollback.
            if cancel_transaction && !stale_preview {
                if let Ok(mut tf) = spatial.p1().get_mut(entity) {
                    tf.translation = drag.original_position.as_vec3();
                    tf.rotation = drag.original_rotation.as_quat();
                    if let Some(scale) = drag.original_scale {
                        tf.scale = scale.as_vec3();
                    }
                }
            }

            if !cancel_transaction {
                if let GizmoDragOwner::UsdPreview {
                    doc,
                    edit_target,
                    generation,
                    path,
                    ..
                } = &drag.owner
                {
                    let result = targets
                        .get(entity)
                        .map_err(|error| error.to_string())
                        .and_then(|(prim, animation)| {
                            let stage_id = prim.stage_handle.id();
                            let (stages, asset) = stage_sources
                                .0
                                .as_deref()
                                .zip(
                                    stage_sources
                                        .1
                                        .as_deref()
                                        .and_then(|assets| assets.get(stage_id)),
                                )
                                .ok_or("USD preview has no composed stage")?;
                            let (reader, _) = stages.reader_for_composed_query(
                                stage_id,
                                asset,
                                lunco_usd_bevy_stage::canonical::ComposedReadRequirement::Native,
                            );
                            let time_code =
                                animation.map_or(0.0, |animation| animation.pose_time_code);
                            let (authored_scale, authored_rotation, authored_translation) =
                                lunco_usd_bevy_stage::local_pose_matrix(&reader, path, time_code)?
                                    .to_scale_rotation_translation();
                            let delta = drag.current_position - drag.original_position;
                            let position = (delta.length_squared() > 1.0e-12)
                                .then_some(authored_translation + delta);
                            let rotation =
                                (drag.current_rotation.dot(drag.original_rotation).abs()
                                    < 1.0 - 1.0e-12)
                                    .then(|| {
                                        (drag.current_rotation
                                            * drag.original_rotation.inverse()
                                            * authored_rotation)
                                            .normalize()
                                    });
                            let scale = drag.current_scale.zip(drag.original_scale).and_then(
                                |(current, original)| {
                                    ((current - original).length_squared() > 1.0e-12)
                                        .then(|| authored_scale * (current / original))
                                },
                            );
                            lunco_scene_authoring::local_pose::local_pose_ops(
                                &reader,
                                edit_target,
                                path,
                                time_code,
                                position,
                                rotation,
                                scale,
                            )
                        });
                    let ops = match result {
                        Ok(ops) => ops,
                        Err(error) => {
                            if let Ok(mut tf) = spatial.p1().get_mut(entity) {
                                tf.translation = drag.original_position.as_vec3();
                                tf.rotation = drag.original_rotation.as_quat();
                                if let Some(scale) = drag.original_scale {
                                    tf.scale = scale.as_vec3();
                                }
                            }
                            commands.trigger(lunco_core::RuntimeError {
                                name: "usd-pose-edit-rejected".into(),
                                message: error,
                            });
                            Vec::new()
                        }
                    };
                    if !ops.is_empty() {
                        commands.trigger(lunco_usd_core::commands::ApplyUsdOps {
                            doc_id: *doc,
                            parent_gen: Some(*generation),
                            label: "Edit USD transform".to_string(),
                            ops,
                        });
                    }
                }
            }
            commands.entity(entity).try_remove::<GizmoDragState>();
            restored_entities.push(entity);
            continue;
        }

        if cancel_transaction && !frame_changed {
            let rollback = {
                let (poses, cells) = spatial.p0();
                cells.get(entity).ok().and_then(|old_cell| {
                    let GizmoDragOwner::Live { .. } = &drag.owner else {
                        return None;
                    };
                    let (new_cell, new_translation, new_rotation) = poses.child_storage(
                        entity,
                        lunco_spatial::coords::GridPos(drag.original_position),
                        lunco_spatial::coords::GridRot(drag.original_rotation),
                    )?;
                    Some((old_cell.copied(), new_cell, new_translation, new_rotation))
                })
            };
            if let Some((old_cell, new_cell, new_translation, new_rotation)) = rollback {
                if let Ok(mut tf) = spatial.p1().get_mut(entity) {
                    tf.translation = new_translation;
                    tf.rotation = new_rotation;
                    match (new_cell, old_cell) {
                        (Some(cell), _) => {
                            commands.entity(entity).try_insert(cell);
                        }
                        (None, Some(_)) => {
                            commands
                                .entity(entity)
                                .try_remove::<big_space::prelude::CellCoord>();
                        }
                        (None, None) => {}
                    }
                }
            } else {
                let GizmoDragOwner::Live { active_frame, .. } = &drag.owner else {
                    unreachable!("USD preview gizmo transactions are handled above");
                };
                warn!(
                    ?entity,
                    active_frame = ?active_frame,
                    "GIZMO: could not restore cancelled pose; completing physics cleanup without reinterpretation"
                );
            }
        }

        let GizmoDragOwner::Live {
            original_body,
            original_drive,
            had_custom_position_integration,
            had_translation_interpolation,
            had_rotation_interpolation,
            ..
        } = &drag.owner
        else {
            unreachable!("USD preview gizmo transactions are handled above");
        };

        // 2. RESTORE INTERPOLATION
        if *had_translation_interpolation {
            commands.entity(entity).try_insert(TranslationInterpolation);
        }
        if *had_rotation_interpolation {
            commands.entity(entity).try_insert(RotationInterpolation);
        }

        if let Ok((linear, angular)) = q_vel.get_mut(entity) {
            if let Some(mut linear) = linear {
                linear.0 = Vec3::ZERO;
            }
            if let Some(mut angular) = angular {
                angular.0 = Vec3::ZERO;
            }
        }

        // Hand the pre-drag body kind back. An entity that had NO `RigidBody`
        // gets the drag's Kinematic taken away again rather than being handed a
        // fabricated `Dynamic` — see `GizmoDragState::original_body`.
        match *original_body {
            Some(body) => {
                commands.entity(entity).try_insert(body);
            }
            None => {
                commands.entity(entity).try_remove::<RigidBody>();
            }
        }
        match *original_drive {
            Some(drive) => {
                commands.entity(entity).try_insert(drive);
            }
            None => {
                commands
                    .entity(entity)
                    .try_remove::<lunco_physics::KinematicDrive>();
            }
        }
        if *had_custom_position_integration {
            commands
                .entity(entity)
                .try_insert(CustomPositionIntegration);
        } else {
            commands
                .entity(entity)
                .try_remove::<CustomPositionIntegration>();
        }
        commands.entity(entity).try_remove::<GizmoDragState>();

        // The active frame can change during a scene handoff. The old pose is
        // then intentionally not reinterpreted in the new frame; dropping the
        // transaction is safer than inventing a cross-frame restore.
        //
        // Queue the commit after the original body/drive state above. When the
        // deferred commands flush, TransformEntity must see the pre-drag body
        // kind so its JustMovedKinematic marker preserves the same one-tick
        // restoration contract as TransformEntity.
        if !cancel_transaction {
            if let Ok(gid) = q_gid.get(entity) {
                let path = targets
                    .get(entity)
                    .map_or("", |(prim, _)| prim.path.as_str());
                let intent = gizmo_commit_intent(
                    gid.get(),
                    path,
                    drag.current_position,
                    drag.current_rotation,
                    &mut commands,
                );
                commands.trigger(TransformEntity {
                    entity_id: gid.get(),
                    translation: drag.current_position.to_array(),
                    rotation: drag.current_rotation.to_array(),
                    intent,
                });
            }
        }

        restored_entities.push(entity);
    }

    for entity in restored_entities {
        session.targets.remove(&entity);
    }
    // A scene reload can despawn a target before the deferred restore runs. Do
    // not leave a dead entity holding the physics transaction open forever.
    session.targets.retain(|entity| q_drag.get(*entity).is_ok());
    let session_empty = session.targets.is_empty();

    // Resume only after every released drag has seated its live pose and
    // its velocity was zeroed. This keeps a jointed lander from taking one fixed
    // step against a half-restored articulation.
    if session_empty {
        simulation_progress.release(lunco_core_runtime::SimulationProgressKey::scene_interaction());
    }
}

fn retire_gizmo_admission(
    mut session: ResMut<GizmoDragSession>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
) {
    session.targets.clear();
    progress.release(lunco_core_runtime::SimulationProgressKey::scene_interaction());
}

/// App-owned replacement for transform-gizmo-bevy's default `mouse_interaction`
/// driver (disabled via Cargo features). Handle capture starts from the current
/// occlusion-aware hit map rather than `GizmoTarget::is_focused`, which the
/// frontend updates later in `Last`. The capture then remains owned through
/// release or cancellation, including when the cursor leaves a USD preview.
fn drive_gizmo_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    mut gate: Option<ResMut<ScenePickGate>>,
    hover_map: Res<HoverMap>,
    windows: Query<&Window, With<PrimaryWindow>>,
    pointer: lunco_interaction_core::PrimaryMousePointer,
    viewport: Option<Res<UsdViewportState>>,
    panel_rects: Option<Res<PanelRects>>,
    q_proxies: Query<(), With<GizmoProxy>>,
    mut capture: ResMut<GizmoPointerCapture>,
    mut drag_started: MessageWriter<GizmoDragStarted>,
    mut dragging: MessageWriter<GizmoDragging>,
) {
    let window = windows.single().ok();
    let scale_factor = window.map(Window::scale_factor).unwrap_or(1.0);
    let preview_pointer = pointer
        .position()
        .zip(focused_preview_rect(
            viewport.as_deref(),
            panel_rects.as_deref(),
        ))
        .is_some_and(|(cursor, rect)| rect_to_logical(rect, scale_factor).contains(cursor));
    let modifier_held = keys.any_pressed([
        KeyCode::ShiftLeft,
        KeyCode::ShiftRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    capture.cancelled = false;

    let released = mouse.just_released(MouseButton::Left);
    let pressed = mouse.pressed(MouseButton::Left);
    let mut owns_preview_pan = capture.preview;
    let mut send_drag = false;
    let mut send_drag_started = false;

    if let Some(proxy) = capture.proxy {
        if released {
            capture.proxy = None;
            capture.preview = false;
        } else if keys.just_pressed(KeyCode::Escape)
            || (!pressed && !released)
            || q_proxies.get(proxy).is_err()
        {
            // Treat focus loss or a disappearing proxy as cancellation. Keep
            // the preview pan lock while the button remains held so ownership
            // cannot jump from a gizmo into the camera halfway through input.
            capture.cancelled = true;
            capture.proxy = None;
            if !pressed {
                capture.preview = false;
            }
        } else {
            send_drag = true;
        }
    } else if capture.preview {
        // A cancelled preview drag remains consumed until its matching release.
        if released || (!pressed && !released) {
            capture.preview = false;
        }
    } else if mouse.just_pressed(MouseButton::Left) && !modifier_held {
        let pointer_owner_allowed = if preview_pointer {
            true
        } else {
            !egui_focus.wants_pointer
        };
        if pointer_owner_allowed {
            let proxy = hover_map
                .get(&PointerId::Mouse)
                .into_iter()
                .flat_map(|hits| hits.iter())
                .filter_map(|(entity, hit)| {
                    (hit.depth.is_finite() && q_proxies.get(*entity).is_ok())
                        .then_some((*entity, hit.depth))
                })
                .min_by(|(entity_a, depth_a), (entity_b, depth_b)| {
                    depth_a
                        .total_cmp(depth_b)
                        .then_with(|| entity_a.to_bits().cmp(&entity_b.to_bits()))
                })
                .map(|(entity, _)| entity);
            if let Some(proxy) = proxy {
                capture.proxy = Some(proxy);
                capture.preview = preview_pointer;
                owns_preview_pan = preview_pointer;
                send_drag_started = true;
                send_drag = pressed;
            }
        }
    }

    // The gate is reset before the egui viewport pass each frame. Preserve the
    // preview capture on the release/cancel frame so egui cannot apply the
    // accumulated primary drag delta as a camera pan.
    owns_preview_pan |= capture.preview;
    if let Some(gate) = gate.as_deref_mut() {
        gate.set_tool_pointer_capture(owns_preview_pan);
    }

    if send_drag_started {
        drag_started.write_default();
    }
    if send_drag {
        dragging.write_default();
    }
}

/// Keeps `GizmoCamera` on the presentation camera that owns the focused editor.
///
/// The gizmo renders/interacts through whichever camera carries `GizmoCamera`.
/// A focused USD preview owns an offscreen camera and supplies the panel's
/// screen rectangle through `GizmoOptions::viewport_rect`; otherwise
/// `SceneViewport::active_camera` owns the standard full-window presentation.
/// This is the same frontend and the same proxy target set in both editors.
fn sync_gizmo_camera(
    viewport: Res<SceneViewport>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_cameras: Query<(Entity, &Camera, &RenderTarget), With<Camera3d>>,
    q_tagged: Query<Entity, With<GizmoCamera>>,
    usd_viewport: Option<Res<UsdViewportState>>,
    panel_rects: Option<Res<PanelRects>>,
    orbital_pin: Option<Res<lunco_celestial_spatial_core::OrbitalViewPin>>,
    mut options: ResMut<GizmoOptions>,
    mut visibility: ResMut<GizmoVisibilityState>,
    mut commands: Commands,
) {
    let preview_candidate =
        focused_preview_camera(usd_viewport.as_deref(), panel_rects.as_deref(), &q_cameras);
    // The orbital presentation lock belongs to the live scene camera. An
    // isolated USD editor has its own camera and must remain editable while a
    // mounted simulation happens to use an orbital view.
    let orbital_active =
        preview_candidate.is_none() && orbital_pin.as_ref().is_some_and(|pin| pin.active);
    if orbital_active {
        if visibility.saved_options.is_none() {
            visibility.saved_options = Some(*options);
        }
        options.gizmo_modes.clear();
        options.mode_override = None;
    } else if let Some(saved_options) = visibility.saved_options.take() {
        *options = saved_options;
    }

    let live = viewport.exposed_camera().and_then(|requested| {
        q_cameras
            .get(requested)
            .ok()
            .and_then(|(entity, camera, target)| {
                (camera.is_active && matches!(target, RenderTarget::Window(_))).then_some(entity)
            })
    });
    let preview = preview_candidate.filter(|_| !orbital_active);
    if preview.is_some() {
        // Scale is an authored USD transform channel. It is available only
        // while the isolated preview owns the gizmo, never on live physics
        // entities whose scale has no solver/topology contract.
        for mode in SCALE_MODES {
            options.gizmo_modes.insert(mode);
        }
    } else {
        for mode in SCALE_MODES {
            options.gizmo_modes.remove(mode);
        }
        if options.mode_override.is_some_and(is_scale_mode) {
            options.mode_override = None;
        }
    }
    let active = preview.map(|(entity, _)| entity).or(live);
    options.viewport_rect = preview.map(|(_, rect)| {
        rect_to_logical(
            rect,
            windows.single().map(Window::scale_factor).unwrap_or(1.0),
        )
    });
    // Untag any camera that is no longer the active presentation view. FALLIBLE: a scene
    // clear (LoadScene) despawns the scene's cameras, and this system's queries were
    // built before that despawn flushed — so `tagged`/`active` can already be dead by
    // the time these commands apply. A plain `remove`/`insert` panics on that
    // ("Entity despawned: ID … is invalid", from `apply_deferred`) and takes the app
    // down mid-reload; the `try_` forms just no-op on a dead entity.
    for tagged in q_tagged.iter() {
        if Some(tagged) != active {
            commands.entity(tagged).try_remove::<GizmoCamera>();
        }
    }
    // Tag the active window camera (idempotent).
    if let Some(active) = active {
        if !q_tagged.contains(active) {
            commands.entity(active).try_insert(GizmoCamera);
        }
    }
}

/// Return the focused preview's exact image footprint in physical pixels.
///
/// `PanelRects` is cleared and repopulated by the active workbench pass, so a
/// rectangle exists only while the focused singleton or an opened view tab is
/// actually visible. The USD view stores the image rect measured inside that
/// panel; the panel rect remains a first-frame fallback until the image has
/// painted once.
fn focused_preview_rect(
    viewport: Option<&UsdViewportState>,
    panel_rects: Option<&PanelRects>,
) -> Option<PanelRect> {
    let view = viewport?.focused_view()?;
    let rects = panel_rects?;
    let panel_rect = rects
        .get(USD_VIEWPORT_PANEL_ID)
        .or_else(|| rects.get_instance(USD_PREVIEW_VIEW_PANEL_ID, view.id().0))?;
    Some(view.interactive_rect().unwrap_or(panel_rect))
}

fn focused_preview_camera(
    viewport: Option<&UsdViewportState>,
    panel_rects: Option<&PanelRects>,
    q_cameras: &Query<(Entity, &Camera, &RenderTarget), With<Camera3d>>,
) -> Option<(Entity, PanelRect)> {
    let view = viewport?.focused_view()?;
    let rect = focused_preview_rect(viewport, panel_rects)?;
    let (entity, _camera, target) = q_cameras.get(view.camera()).ok()?;
    // Preview visibility is actuated by the USD panel measurement later in the
    // frame. At this reconciliation point `reset_preview_view_visibility` has
    // already parked every camera, so the focused view and its measured rect
    // are the authoritative presentation binding; requiring `is_active` here
    // would make the binding miss every visible preview.
    matches!(target, RenderTarget::Image(_)).then_some((entity, rect))
}

/// `Window::cursor_position` is logical, while the workbench records panel
/// geometry in physical pixels for camera/image sizing. The gizmo frontend's
/// custom viewport is also logical, so use the window's scale factor at this
/// single boundary rather than duplicating DPI conversion in each consumer.
fn rect_to_logical(rect: PanelRect, scale_factor: f32) -> Rect {
    let scale = scale_factor.max(f32::EPSILON);
    Rect::from_corners(
        Vec2::new(rect.origin.x as f32 / scale, rect.origin.y as f32 / scale),
        Vec2::new(
            rect.origin.x.saturating_add(rect.size.x) as f32 / scale,
            rect.origin.y.saturating_add(rect.size.y) as f32 / scale,
        ),
    )
}

/// Installs the transform-gizmo frontend and its editor transaction lifecycle.
///
/// The plugin owns only the render-space proxy and the conversion to the
/// existing scene/USD command boundaries. Selection, panels, and scene tools
/// remain in their respective editor packages.
pub struct SceneEditGizmoPlugin;

impl Plugin for SceneEditGizmoPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(transform_gizmo_bevy::TransformGizmoPlugin)
            .init_resource::<GizmoDragSession>()
            .init_resource::<GizmoPointerCapture>()
            .init_resource::<GizmoVisibilityState>();

        app.init_resource::<lunco_core_runtime::SimulationProgress>();
        app.add_systems(Startup, configure_gizmo_modes);
        app.add_systems(lunco_core::SceneTeardown, retire_gizmo_admission);
        app.add_systems(
            Last,
            (capture_final_gizmo_pose, restore_gizmo_dynamic).chain(),
        );
        app.add_systems(
            lunco_time::InteractionSchedule,
            (
                apply_gizmo_proxy_drag.after(lunco_time::InteractionRestoreSet),
                lunco_physics::apply_kinematic_drives
                    .after(apply_gizmo_proxy_drag)
                    .before(lunco_time::InteractionRecordSet),
            ),
        );
        app.add_systems(
            PostUpdate,
            sync_gizmo_camera
                .after(lunco_viewport_core::SceneViewportSet::Reconcile)
                .before(bevy::camera::CameraUpdateSystems),
        );
        app.add_systems(
            PostUpdate,
            (spawn_gizmo_proxies, despawn_gizmo_proxies)
                .chain()
                .after(bevy::transform::TransformSystems::Propagate),
        );
        app.add_systems(
            PostUpdate,
            sync_gizmo_proxies
                .after(bevy::transform::TransformSystems::Propagate)
                .after(despawn_gizmo_proxies),
        );
        app.add_systems(
            Update,
            (
                drive_gizmo_drag,
                capture_gizmo_start.after(drive_gizmo_drag),
            )
                .chain(),
        );
        app.add_systems(Update, sync_gizmo_dragging_marker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_control_core::ControlLink;
    use lunco_render::SceneCamera;

    #[test]
    fn preview_panel_rect_uses_window_logical_coordinates() {
        let rect = rect_to_logical(
            PanelRect {
                origin: UVec2::new(150, 75),
                size: UVec2::new(900, 600),
            },
            1.5,
        );

        assert_eq!(rect.min, Vec2::new(100.0, 50.0));
        assert_eq!(rect.max, Vec2::new(700.0, 450.0));
        assert!(rect.contains(Vec2::new(400.0, 250.0)));
        assert!(!rect.contains(Vec2::new(701.0, 250.0)));
    }

    #[test]
    fn proxy_reconciliation_presents_only_the_current_selection() {
        let mut app = App::new();
        let first = app
            .world_mut()
            .spawn((
                GizmoSelected,
                Transform::from_translation(Vec3::new(1.0, 2.0, 3.0)),
                GlobalTransform::IDENTITY,
            ))
            .id();
        let second = app
            .world_mut()
            .spawn((
                Transform::from_translation(Vec3::new(4.0, 5.0, 6.0)),
                GlobalTransform::IDENTITY,
            ))
            .id();
        app.add_systems(
            PostUpdate,
            (spawn_gizmo_proxies, despawn_gizmo_proxies).chain(),
        );

        app.update();
        let proxies = {
            let world = app.world_mut();
            let mut query = world.query::<&GizmoProxy>();
            query
                .iter(world)
                .map(|proxy| proxy.target)
                .collect::<Vec<_>>()
        };
        assert_eq!(proxies, vec![first]);

        app.world_mut().entity_mut(first).remove::<GizmoSelected>();
        app.world_mut().entity_mut(second).insert(GizmoSelected);
        app.update();

        let proxies = {
            let world = app.world_mut();
            let mut query = world.query::<&GizmoProxy>();
            query
                .iter(world)
                .map(|proxy| proxy.target)
                .collect::<Vec<_>>()
        };
        assert_eq!(proxies, vec![second]);
    }

    #[test]
    fn gizmo_camera_follows_the_viewport_binding() {
        let mut app = App::new();
        app.init_resource::<SceneViewport>()
            .init_resource::<GizmoOptions>()
            .init_resource::<GizmoVisibilityState>();
        let first = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Camera {
                    is_active: true,
                    ..default()
                },
                RenderTarget::Window(bevy::window::WindowRef::Primary),
                SceneCamera::default(),
                GizmoCamera,
            ))
            .id();
        let second = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Camera {
                    is_active: true,
                    ..default()
                },
                RenderTarget::Window(bevy::window::WindowRef::Primary),
                SceneCamera::default(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<SceneViewport>()
            .active_camera = Some(second);
        app.add_systems(Update, sync_gizmo_camera);

        app.update();

        assert!(app.world().get::<GizmoCamera>(second).is_some());
        assert!(app.world().get::<GizmoCamera>(first).is_none());
    }

    #[test]
    fn captures_final_proxy_pose_before_release_cleanup() {
        let mut app = App::new();
        app.init_resource::<GizmoDragSession>();

        let active_frame = app
            .world_mut()
            .spawn(big_space::prelude::Grid::new(2_000.0, 100.0))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(active_frame));

        let wanted_position = DVec3::new(1234.5, -22.25, 78.5);
        let wanted_rotation =
            bevy::math::DQuat::from_rotation_y(0.37) * bevy::math::DQuat::from_rotation_x(-0.19);
        let (render_position, render_rotation) = {
            let grid = app
                .world()
                .get::<big_space::prelude::Grid>(active_frame)
                .unwrap();
            lunco_spatial::coords::grid_absolute_pose_to_render(
                grid,
                lunco_spatial::coords::GridPos(wanted_position),
                lunco_spatial::coords::GridRot(wanted_rotation),
            )
        };

        let target = app
            .world_mut()
            .spawn(GizmoDragState {
                owner: GizmoDragOwner::Live {
                    active_frame,
                    original_body: None,
                    original_drive: None,
                    had_custom_position_integration: false,
                    had_translation_interpolation: false,
                    had_rotation_interpolation: false,
                },
                original_position: DVec3::ZERO,
                original_rotation: bevy::math::DQuat::IDENTITY,
                original_scale: None,
                current_position: DVec3::ZERO,
                current_rotation: bevy::math::DQuat::IDENTITY,
                current_scale: None,
            })
            .id();
        app.world_mut()
            .resource_mut::<GizmoDragSession>()
            .targets
            .insert(target);
        app.world_mut().spawn((
            Transform::from_translation(render_position.0.as_vec3())
                .with_rotation(render_rotation.0.as_quat()),
            GizmoProxy { target },
            GizmoTarget::default(),
        ));
        app.add_systems(Update, capture_final_gizmo_pose);

        app.update();

        let drag = app.world().get::<GizmoDragState>(target).unwrap();
        assert!((drag.current_position - wanted_position).length() < 1.0e-3);
        assert!(drag.current_rotation.dot(wanted_rotation).abs() > 1.0 - 1.0e-6);
    }

    #[test]
    fn preview_proxy_pose_uses_bevy_parent_local_transform() {
        let parent_transform =
            Transform::from_xyz(10.0, 2.0, -4.0).with_rotation(Quat::from_rotation_y(0.7));
        let local = Transform::from_xyz(1.25, -0.5, 3.0)
            .with_rotation(Quat::from_rotation_x(-0.3) * Quat::from_rotation_z(0.2));
        let proxy = (GlobalTransform::from(parent_transform) * local).compute_transform();

        let local = preview_global_to_local_transform(
            &proxy,
            Some(&GlobalTransform::from(parent_transform)),
        )
        .expect("a preview parent must provide a valid local transform");
        let (position, rotation) =
            local_transform_pose(&local).expect("reparented preview pose must be readable");

        assert!((position - local.translation.as_dvec3()).length() < 1.0e-5);
        assert!(rotation.dot(local.rotation.as_dquat()).abs() > 1.0 - 1.0e-5);
    }

    #[test]
    fn preview_proxy_pose_rejects_an_invalid_rotation() {
        let proxy = Transform {
            rotation: Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0),
            ..Transform::IDENTITY
        };

        assert!(
            preview_global_to_local_transform(&proxy, None)
                .and_then(|local| local_transform_pose(&local))
                .is_none()
        );
    }

    #[test]
    fn test_possessed_entity_gizmo_restoration() {
        use lunco_scene_selection::SelectedEntities;

        let mut app = App::new();
        app.init_resource::<SelectedEntities>();
        // The drag lifecycle releases its own shared admission key.
        app.init_resource::<lunco_core_runtime::SimulationProgress>();
        app.init_resource::<GizmoDragSession>();
        let active_frame = app
            .world_mut()
            .spawn(big_space::prelude::Grid::new(2_000.0, 100.0))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(active_frame));
        app.add_systems(Update, restore_gizmo_dynamic);

        let vessel = app
            .world_mut()
            .spawn((
                Transform::from_translation(Vec3::ZERO),
                RigidBody::Kinematic,
                CustomPositionIntegration,
                lunco_physics::KinematicDrive::new(DVec3::ZERO, bevy::math::DQuat::IDENTITY),
                GizmoTarget::default(),
                GizmoDragState {
                    owner: GizmoDragOwner::Live {
                        active_frame,
                        original_body: Some(RigidBody::Dynamic),
                        original_drive: None,
                        had_custom_position_integration: false,
                        had_translation_interpolation: false,
                        had_rotation_interpolation: false,
                    },
                    original_position: DVec3::ZERO,
                    original_rotation: bevy::math::DQuat::IDENTITY,
                    original_scale: None,
                    current_position: DVec3::ZERO,
                    current_rotation: bevy::math::DQuat::IDENTITY,
                    current_scale: None,
                },
                LinearVelocity(Vec3::new(4.0, 5.0, 6.0)),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GizmoDragSession>()
            .targets
            .insert(vessel);

        app.world_mut().spawn(ControlLink { target: vessel });
        app.world_mut()
            .resource_mut::<SelectedEntities>()
            .entities
            .push(vessel);

        app.update();

        assert_eq!(
            app.world().get::<RigidBody>(vessel),
            Some(&RigidBody::Dynamic)
        );
        assert!(app.world().get::<GizmoDragState>(vessel).is_none());
        assert!(
            app.world()
                .get::<lunco_physics::KinematicDrive>(vessel)
                .is_none()
        );
        assert_eq!(
            app.world().get::<LinearVelocity>(vessel).unwrap().0,
            Vec3::ZERO
        );
        assert!(
            app.world()
                .get::<CustomPositionIntegration>(vessel)
                .is_none()
        );
    }

    /// Dragging a prop that was never a rigid body must not MAKE it one.
    ///
    /// The drag itself inserts `RigidBody::Kinematic` so the gizmo can move the
    /// thing without avian fighting it. Restore then has to put back what was
    /// there before — and for plain scene geometry that is *nothing*.
    /// `original_body` used to be a bare `RigidBody`, so the capture had to
    /// invent a value for the had-no-body case and restore fabricated a
    /// `RigidBody::Dynamic` on a mass-less entity. Avian then logged
    /// "Dynamic rigid body … has no mass or inertia" every frame for an entity
    /// the user had merely nudged. Hence `Option`: `None` means remove.
    #[test]
    fn dragging_a_non_body_leaves_it_a_non_body() {
        use lunco_scene_selection::SelectedEntities;

        let mut app = App::new();
        app.init_resource::<SelectedEntities>();
        // The drag lifecycle releases its own shared admission key.
        app.init_resource::<lunco_core_runtime::SimulationProgress>();
        app.init_resource::<GizmoDragSession>();
        let active_frame = app
            .world_mut()
            .spawn(big_space::prelude::Grid::new(2_000.0, 100.0))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(active_frame));
        app.add_systems(Update, restore_gizmo_dynamic);

        let prop = app
            .world_mut()
            .spawn((
                Transform::from_translation(Vec3::ZERO),
                // What the drag put on it — not what it started with.
                RigidBody::Kinematic,
                CustomPositionIntegration,
                lunco_physics::KinematicDrive::new(DVec3::ZERO, bevy::math::DQuat::IDENTITY),
                GizmoTarget::default(),
                GizmoDragState {
                    owner: GizmoDragOwner::Live {
                        active_frame,
                        original_body: None,
                        original_drive: None,
                        had_custom_position_integration: false,
                        had_translation_interpolation: false,
                        had_rotation_interpolation: false,
                    },
                    original_position: DVec3::ZERO,
                    original_rotation: bevy::math::DQuat::IDENTITY,
                    original_scale: None,
                    current_position: DVec3::ZERO,
                    current_rotation: bevy::math::DQuat::IDENTITY,
                    current_scale: None,
                },
                LinearVelocity::default(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GizmoDragSession>()
            .targets
            .insert(prop);
        app.world_mut()
            .resource_mut::<SelectedEntities>()
            .entities
            .push(prop);

        app.update();

        assert!(
            app.world().get::<RigidBody>(prop).is_none(),
            "restore must REMOVE the drag's kinematic body, not swap in a \
             fabricated Dynamic one — a mass-less Dynamic body makes avian \
             log 'has no mass or inertia' forever"
        );
        assert!(app.world().get::<GizmoDragState>(prop).is_none());
        assert!(
            app.world()
                .get::<lunco_physics::KinematicDrive>(prop)
                .is_none()
        );
        assert!(app.world().get::<CustomPositionIntegration>(prop).is_none());
    }
}
