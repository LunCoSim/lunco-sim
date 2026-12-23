//! BigSpace realization of the pivot camera for the local avatar.
//!
//! [`lunco_camera_core::pivot`] owns the view math. This adapter turns the
//! operator's pan drag, wheel and movement keys into goal changes, eases the
//! shown view, holds it above the terrain, and writes the avatar pose in the active physics frame, the
//! frame its commands are expressed in. Look input reaches the goal through
//! `lunco-avatar-input`, like every other camera mode.

use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use big_space::prelude::{CellCoord, Grid};
use lunco_camera_core::pivot::{metres_per_pixel, pan_by_keys, pan_by_pointer, ray_plane_y, zoom};
use lunco_camera_core::{
    CameraDefaults, CameraPanInput, CameraPoseLock, CameraZoomInput, FreeFlightCamera, PivotCamera,
    PivotCameraLimits, PivotView, ReleasePivotCamera, RequestLocalEmbodimentView, SetPivotCamera,
    SetPivotCameraLimits,
};
use lunco_command_contracts::Ack;
use lunco_core::{ActiveCommandId, CommandOutcome, CommandResults, on_command};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment, TheLocalEmbodiment};
use lunco_interaction_core::DragModeActive;
use lunco_port_core::InputPorts;
use lunco_spatial::ActivePhysicsFrame;
use lunco_spatial::attach::{local_pose_to_grid_storage, migrate_to_grid};
use lunco_spatial::coords::GridPos;

/// Wheel lines are scaled to match the other camera modes' zoom feel.
const WHEEL_LINES_PER_UNIT: f64 = 1.0;
/// Movement-key commands below this magnitude are treated as released.
const KEY_DEADZONE: f64 = 0.01;
/// Speed multiplier while the boost command is held.
const KEY_BOOST: f64 = 3.0;

/// Apply operator input to the goal, ease the shown view and write the pose.
pub(crate) fn pivot_camera_system(
    time: Res<Time<Real>>,
    active_frame: Option<Res<ActivePhysicsFrame>>,
    mut q_avatar: Query<
        (
            Entity,
            &mut Transform,
            &mut CellCoord,
            &ChildOf,
            &mut PivotCamera,
            &PivotCameraLimits,
            &mut CameraZoomInput,
            &mut CameraPanInput,
            Option<&InputPorts>,
            Option<(&Camera, &Projection)>,
        ),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<CameraPoseLock>,
        ),
    >,
    q_grids: Query<&Grid>,
    terrain: lunco_terrain_surface::GridSurfaceQuery,
    windows: Query<&Window, With<PrimaryWindow>>,
    drag_mode: Option<Res<DragModeActive>>,
    mut commands: Commands,
) {
    let Some(frame) = active_frame.map(|frame| frame.0) else {
        return;
    };
    let Ok(grid) = q_grids.get(frame) else {
        return;
    };
    let dt = time.delta_secs_f64();
    let gizmo_drag = drag_mode.is_some_and(|drag| drag.active);
    let cursor = windows.single().ok().and_then(Window::cursor_position);
    for (
        avatar,
        mut transform,
        mut cell,
        child_of,
        mut rig,
        limits,
        mut wheel,
        mut pan,
        ports,
        camera,
    ) in q_avatar.iter_mut()
    {
        let mut goal = rig.goal;
        let mut operated = false;

        if let Some(ports) = ports.filter(|_| !gizmo_drag) {
            let forward = ports.cmd("forward");
            let side = ports.cmd("side");
            let turn = ports.cmd("up");
            let boost = if ports.cmd("speed_boost") > 0.5 {
                KEY_BOOST
            } else {
                1.0
            };
            if forward.abs() > KEY_DEADZONE || side.abs() > KEY_DEADZONE {
                pan_by_keys(&mut goal, forward, side, limits.key_pan_speed * boost, dt);
                operated = true;
            }
            if turn.abs() > KEY_DEADZONE {
                goal.yaw -= turn * limits.key_rotate_speed * dt;
                operated = true;
            }
        }

        let perspective = camera.and_then(|(camera, projection)| match projection {
            Projection::Perspective(perspective) => Some((camera, f64::from(perspective.fov))),
            _ => None,
        });

        if pan.delta != Vec2::ZERO {
            if let Some(height) = perspective
                .and_then(|(camera, _)| camera.logical_viewport_size())
                .map(|size| f64::from(size.y))
            {
                let fov = perspective.map_or(0.0, |(_, fov)| fov);
                let scale = metres_per_pixel(goal.distance, fov, height);
                pan_by_pointer(&mut goal, pan.delta, scale);
                operated = true;
            }
            pan.delta = Vec2::ZERO;
        }

        if wheel.delta != 0.0 {
            let lines = f64::from(wheel.delta) * WHEEL_LINES_PER_UNIT;
            wheel.delta = 0.0;
            let toward = if limits.zoom_to_cursor {
                cursor.zip(perspective).and_then(|(cursor, (camera, _))| {
                    cursor_on_pivot_plane(camera, &rig.shown, cursor, goal.pivot.y)
                })
            } else {
                None
            };
            zoom(&mut goal, lines, limits, toward);
            operated = true;
        }

        if operated {
            rig.cancel_flight();
        }
        if operated || goal != rig.goal {
            rig.goal = limits.clamp(goal);
        }
        rig.advance(dt, limits.response_hz);

        if !rig.current.is_valid() {
            let view = rig.current;
            warn!("PIVOT CAMERA: non-finite view {view:?}; holding the last pose");
            continue;
        }
        let view = match ground_under(&terrain, rig.current.eye(), limits.ground_clearance) {
            Some(ground) => rig.current.raised_to(ground + limits.ground_clearance),
            None => rig.current,
        };
        if rig.shown != view {
            rig.shown = view;
        }
        let (next_cell, next_transform) =
            local_pose_to_grid_storage(grid, view.eye(), view.rotation());
        if child_of.parent() != frame {
            migrate_to_grid(&mut commands, avatar, frame, next_cell, next_transform);
            continue;
        }
        cell.set_if_neq(next_cell);
        if transform.translation != next_transform.translation {
            transform.translation = next_transform.translation;
        }
        if transform.rotation != next_transform.rotation {
            transform.rotation = next_transform.rotation;
        }
    }
}

/// Highest terrain within `reach` of `eye`, so that a slope beside the camera
/// keeps its distance too. `None` where no terrain lies under the camera.
fn ground_under(
    terrain: &lunco_terrain_surface::GridSurfaceQuery,
    eye: DVec3,
    reach: f64,
) -> Option<f64> {
    [
        DVec3::ZERO,
        DVec3::X * reach,
        DVec3::NEG_X * reach,
        DVec3::Z * reach,
        DVec3::NEG_Z * reach,
    ]
    .into_iter()
    .filter_map(|offset| terrain.height_at(GridPos(eye + offset)))
    .filter(|height| height.is_finite())
    .reduce(f64::max)
}

/// The point under the cursor on the horizontal plane through the pivot.
fn cursor_on_pivot_plane(
    camera: &Camera,
    view: &PivotView,
    cursor: Vec2,
    height: f64,
) -> Option<DVec3> {
    // Only the camera's orientation is needed: the ray leaves from the eye.
    let orientation = GlobalTransform::from(Transform::from_rotation(view.rotation().as_quat()));
    let ray = camera.viewport_to_world(&orientation, cursor).ok()?;
    ray_plane_y(view.eye(), Vec3::from(ray.direction).as_dvec3(), height)
}

/// Pivot commands for the local avatar that arrived before the scene's avatar
/// could be posed.
///
/// A Twin program starts its plan view when the scene starts, while the window
/// is still provisioning the scene's avatar camera. Such a command stays
/// `Pending` under its request id; [`replay_held_pivot_commands`] runs it, in
/// arrival order, once the avatar has a pose in the active frame, and its real
/// outcome is recorded then. A scene that closes first fails what it held.
#[derive(Resource, Default)]
pub(crate) struct HeldPivotCommands(Vec<(HeldPivotCommand, ActiveCommandId)>);

#[derive(Clone)]
pub(crate) enum HeldPivotCommand {
    Set(SetPivotCamera),
    Limits(SetPivotCameraLimits),
}

/// Whether the local avatar can take a pivot command now.
fn local_avatar_posable(
    local: Option<&TheLocalEmbodiment>,
    active_frame: Option<&ActivePhysicsFrame>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
) -> bool {
    let (Some(avatar), Some(frame)) = (local.and_then(|slot| slot.0), active_frame) else {
        return false;
    };
    avatar_pose_in_frame(avatar, frame.0, q_parents, q_grids, q_spatial).is_some()
}

/// Hold a command addressed to the local avatar while that avatar cannot be
/// posed, or while earlier ones wait, so they keep their order.
fn hold_until_avatar(
    held: &mut HeldPivotCommands,
    explicit_camera: bool,
    posable: bool,
    command: HeldPivotCommand,
    active: &ActiveCommandId,
) -> bool {
    if explicit_camera || (posable && held.0.is_empty()) {
        return false;
    }
    held.0.push((command, active.clone()));
    true
}

/// Run the held pivot commands once the local avatar can be posed.
pub(crate) fn replay_held_pivot_commands(world: &mut World) {
    if world.resource::<HeldPivotCommands>().0.is_empty() {
        return;
    }
    let ready = world.run_system_cached(
        |local: Option<Res<TheLocalEmbodiment>>,
         active_frame: Option<Res<ActivePhysicsFrame>>,
         q_parents: Query<&ChildOf>,
         q_grids: Query<&Grid>,
         q_spatial: Query<(Option<&CellCoord>, &Transform)>| {
            local_avatar_posable(
                local.as_deref(),
                active_frame.as_deref(),
                &q_parents,
                &q_grids,
                &q_spatial,
            )
        },
    );
    match ready {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            error!("[pivot] cannot check the local avatar for held pivot commands: {error}");
            return;
        }
    }
    let held = std::mem::take(&mut world.resource_mut::<HeldPivotCommands>().0);
    for (command, active) in held {
        let previous = std::mem::replace(&mut *world.resource_mut::<ActiveCommandId>(), active);
        match command {
            HeldPivotCommand::Set(command) => world.trigger(command),
            HeldPivotCommand::Limits(command) => world.trigger(command),
        }
        world.flush();
        *world.resource_mut::<ActiveCommandId>() = previous;
    }
}

/// Fail the pivot commands a closing scene still held.
pub(crate) fn fail_held_pivot_commands(
    mut held: ResMut<HeldPivotCommands>,
    mut results: ResMut<CommandResults>,
) {
    for (_, active) in held.0.drain(..) {
        if let Some(id) = active.get() {
            results.insert(
                id,
                CommandOutcome::Failed(
                    "the scene closed before its avatar camera could take the pivot view".into(),
                ),
            );
        }
    }
}

/// The local avatar addressed by a camera command.
fn command_avatar(
    requested: Option<Entity>,
    local: Option<&TheLocalEmbodiment>,
) -> Result<Entity, String> {
    requested
        .or_else(|| local.and_then(|slot| slot.0))
        .ok_or_else(|| "the scene has no local avatar camera".to_string())
}

/// The avatar's current eye position and orientation in the active frame.
fn avatar_pose_in_frame(
    avatar: Entity,
    frame: Entity,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform)>,
) -> Option<(DVec3, DQuat)> {
    lunco_spatial::coords::pose_in_grid(avatar, frame, q_parents, q_grids, q_spatial)
}

#[on_command(SetPivotCamera)]
pub(crate) fn on_set_pivot_camera(
    trigger: On<SetPivotCamera>,
    local: Option<Res<TheLocalEmbodiment>>,
    active_frame: Option<Res<ActivePhysicsFrame>>,
    defaults: Res<CameraDefaults>,
    mut q_rig: Query<
        (
            Option<&mut PivotCamera>,
            Option<&PivotCameraLimits>,
            Has<CameraPoseLock>,
        ),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    mut held: ResMut<HeldPivotCommands>,
    active: Res<ActiveCommandId>,
    mut commands: Commands,
) -> Result<CommandOutcome, String> {
    let command = trigger.event();
    let posable = local_avatar_posable(
        local.as_deref(),
        active_frame.as_deref(),
        &q_parents,
        &q_grids,
        &q_spatial,
    );
    if hold_until_avatar(
        &mut held,
        command.camera.is_some(),
        posable,
        HeldPivotCommand::Set(command.clone()),
        &active,
    ) {
        return Ok(CommandOutcome::Pending);
    }
    let avatar = command_avatar(command.camera, local.as_deref())?;
    let (rig, limits, locked) = q_rig
        .get_mut(avatar)
        .map_err(|_| format!("{avatar:?} is not the local avatar camera"))?;
    if locked {
        return Err("the avatar pose is owned by another camera behavior".into());
    }
    let frame = active_frame
        .as_deref()
        .map(|frame| frame.0)
        .ok_or("the scene has no active physics frame")?;
    let limits = limits.copied().unwrap_or_default();

    let numbers = [
        command.yaw_deg,
        command.pitch_deg,
        command.distance_m,
        command.duration_s,
    ];
    if numbers.iter().flatten().any(|value| !value.is_finite()) {
        return Err("pivot camera values must be finite".into());
    }
    if command.distance_m.is_some_and(|distance| distance <= 0.0) {
        return Err("pivot camera distance must be positive".into());
    }
    if command.duration_s.is_some_and(|duration| duration < 0.0) {
        return Err("pivot camera duration must not be negative".into());
    }
    let pivot = match command.pivot {
        Some(point) => {
            let point = DVec3::from_array(point);
            if !point.is_finite() {
                return Err("pivot camera pivot must be finite".into());
            }
            Some(point)
        }
        None => None,
    };

    // Start from the rig's goal, or from the pose the avatar has now.
    let base = match rig.as_deref() {
        Some(rig) => rig.goal,
        None => {
            let (eye, rotation) =
                avatar_pose_in_frame(avatar, frame, &q_parents, &q_grids, &q_spatial)
                    .ok_or("the avatar has no pose in the active physics frame")?;
            let distance = command.distance_m.unwrap_or(defaults.default_distance);
            let ahead = eye + rotation * DVec3::NEG_Z * distance;
            PivotView::from_eye(eye, ahead).ok_or("the avatar view has no direction")?
        }
    };
    let goal = limits.clamp(PivotView {
        pivot: pivot.unwrap_or(base.pivot),
        yaw: command.yaw_deg.map_or(base.yaw, f64::to_radians),
        pitch: command.pitch_deg.map_or(base.pitch, f64::to_radians),
        distance: command.distance_m.unwrap_or(base.distance),
    });
    let duration = command.duration_s.unwrap_or(0.0);
    match rig {
        Some(mut rig) => rig.go_to(goal, duration),
        None => {
            let mut rig = PivotCamera::at(limits.clamp(base));
            rig.go_to(goal, duration);
            commands.entity(avatar).try_insert(rig);
        }
    }
    commands.trigger(RequestLocalEmbodimentView);
    Ok(CommandOutcome::Succeeded(Ack::default()))
}

#[on_command(SetPivotCameraLimits)]
pub(crate) fn on_set_pivot_camera_limits(
    trigger: On<SetPivotCameraLimits>,
    local: Option<Res<TheLocalEmbodiment>>,
    mut q_rig: Query<
        (Option<&PivotCameraLimits>, Option<&mut PivotCamera>),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    active_frame: Option<Res<ActivePhysicsFrame>>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    mut held: ResMut<HeldPivotCommands>,
    active: Res<ActiveCommandId>,
    mut commands: Commands,
) -> Result<CommandOutcome, String> {
    let command = trigger.event();
    let posable = local_avatar_posable(
        local.as_deref(),
        active_frame.as_deref(),
        &q_parents,
        &q_grids,
        &q_spatial,
    );
    if hold_until_avatar(
        &mut held,
        command.camera.is_some(),
        posable,
        HeldPivotCommand::Limits(command.clone()),
        &active,
    ) {
        return Ok(CommandOutcome::Pending);
    }
    let avatar = command_avatar(command.camera, local.as_deref())?;
    let (current, rig) = q_rig
        .get_mut(avatar)
        .map_err(|_| format!("{avatar:?} is not the local avatar camera"))?;
    let mut limits = current.copied().unwrap_or_default();
    if let Some(value) = command.min_distance_m {
        limits.min_distance = value;
    }
    if let Some(value) = command.max_distance_m {
        limits.max_distance = value;
    }
    if let Some(value) = command.min_pitch_deg {
        limits.min_pitch = value.to_radians();
    }
    if let Some(value) = command.max_pitch_deg {
        limits.max_pitch = value.to_radians();
    }
    if command.clear_bounds {
        if command.bounds_min.is_some() || command.bounds_max.is_some() {
            return Err("pivot camera bounds cannot be set and cleared at once".into());
        }
        limits.bounds_min = None;
        limits.bounds_max = None;
    }
    if let Some(value) = command.bounds_min {
        limits.bounds_min = Some(DVec3::from_array(value));
    }
    if let Some(value) = command.bounds_max {
        limits.bounds_max = Some(DVec3::from_array(value));
    }
    if let Some(value) = command.response_hz {
        limits.response_hz = value;
    }
    if let Some(value) = command.key_pan_speed {
        limits.key_pan_speed = value;
    }
    if let Some(value) = command.key_rotate_deg_s {
        limits.key_rotate_speed = value.to_radians();
    }
    if let Some(value) = command.zoom_step {
        limits.zoom_step = value;
    }
    if let Some(value) = command.zoom_to_cursor {
        limits.zoom_to_cursor = value;
    }
    if let Some(value) = command.ground_clearance_m {
        limits.ground_clearance = value;
    }
    limits.validate()?;
    if let Some(mut rig) = rig {
        let goal = limits.clamp(rig.goal);
        rig.goal = goal;
    }
    commands.entity(avatar).try_insert(limits);
    Ok(CommandOutcome::Succeeded(Ack::default()))
}

#[on_command(ReleasePivotCamera)]
pub(crate) fn on_release_pivot_camera(
    trigger: On<ReleasePivotCamera>,
    local: Option<Res<TheLocalEmbodiment>>,
    q_rig: Query<&PivotCamera, (With<Embodiment>, With<LocalEmbodiment>)>,
    mut held: ResMut<HeldPivotCommands>,
    mut commands: Commands,
) -> Result<Ack, String> {
    // Leaving the pivot view before the avatar took it cancels what was held.
    if trigger.event().camera.is_none() && !held.0.is_empty() {
        let cancelled: Vec<u64> = held
            .0
            .drain(..)
            .filter_map(|(_, active)| active.get())
            .collect();
        commands.queue(move |world: &mut World| {
            let mut results = world.resource_mut::<CommandResults>();
            for id in cancelled {
                results.insert(
                    id,
                    CommandOutcome::Failed(
                        "ReleasePivotCamera cancelled it before the avatar camera could take it"
                            .into(),
                    ),
                );
            }
        });
        return Ok(Ack::default());
    }
    let avatar = command_avatar(trigger.event().camera, local.as_deref())?;
    let rig = q_rig
        .get(avatar)
        .map_err(|_| "the avatar camera is not in the pivot mode".to_string())?;
    // Free flight continues from the view on screen.
    let view = rig.shown;
    commands.entity(avatar).try_insert(FreeFlightCamera {
        yaw: view.yaw as f32,
        pitch: view.pitch as f32,
        damping: None,
    });
    Ok(Ack::default())
}
