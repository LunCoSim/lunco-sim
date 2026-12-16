//! The window's scene camera, sent to a simulation World that shows none.
//!
//! On a split host the window owns the scene camera and the local pivot rig.
//! [`present_scene_camera_to_simulation`] installs the window side, which sends
//! [`PresentSceneCamera`] whenever what it shows changes; the simulation's
//! handler keeps it as [`PresentedSceneCamera`] for scripts' viewport rays and
//! pivot reads.

use bevy::math::{DQuat, DVec3, Mat4, Vec2};
use bevy::prelude::*;
use lunco_camera_core::{
    PivotCamera, PivotRigState, PivotView, PresentSceneCamera, PresentedSceneCamera,
    SceneCameraView,
};
use lunco_command_contracts::Ack;
use lunco_core::on_command;
use lunco_embodiment_core::roles::TheLocalEmbodiment;

fn view_array(view: &PivotView) -> [f64; 6] {
    [
        view.pivot.x,
        view.pivot.y,
        view.pivot.z,
        view.yaw,
        view.pitch,
        view.distance,
    ]
}

fn array_view(values: [f64; 6]) -> Result<PivotView, String> {
    if values.iter().any(|value| !value.is_finite()) || values[5] <= 0.0 {
        return Err("a presented pivot view must be finite with a positive distance".into());
    }
    Ok(PivotView {
        pivot: DVec3::new(values[0], values[1], values[2]),
        yaw: values[3],
        pitch: values[4],
        distance: values[5],
    })
}

/// Keep the window's scene camera in a World that shows none.
#[on_command(PresentSceneCamera)]
pub(crate) fn on_present_scene_camera(
    trigger: On<PresentSceneCamera>,
    presented: Option<Res<PresentedSceneCamera>>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let command = trigger.event();
    let view = if command.shown {
        let matrix: [f32; 16] = command
            .clip_from_view
            .as_slice()
            .try_into()
            .map_err(|_| "clip_from_view must have 16 values".to_string())?;
        let rotation = DQuat::from_array(command.rotation);
        let view = SceneCameraView {
            eye: DVec3::from_array(command.eye),
            rotation,
            viewport_size: Vec2::from_array(command.viewport_size),
            clip_from_view: Mat4::from_cols_array(&matrix),
        };
        if !view.eye.is_finite()
            || !rotation.is_finite()
            || !rotation.is_normalized()
            || !view.viewport_size.is_finite()
            || !view.clip_from_view.is_finite()
        {
            return Err("the presented scene camera must be finite with a unit rotation".into());
        }
        Some(view)
    } else {
        None
    };
    let pivot = match (command.pivot_current, command.pivot_goal) {
        (Some(current), Some(goal)) => Some(PivotRigState {
            current: array_view(current)?,
            goal: array_view(goal)?,
            flying: command.pivot_flying,
        }),
        (None, None) => None,
        _ => return Err("a presented pivot rig needs both its shown and goal views".into()),
    };
    let next = PresentedSceneCamera { view, pivot };
    if presented.as_deref() != Some(&next) {
        commands.insert_resource(next);
    }
    Ok(Ack::default())
}

/// Send the window's scene camera to the simulation whenever it changes.
///
/// Install it only in a window World whose simulation runs in another World.
pub fn present_scene_camera_to_simulation(app: &mut App) {
    app.add_systems(Last, send_presented_scene_camera);
}

fn send_presented_scene_camera(
    scene_viewport: Option<Res<lunco_viewport_core::SceneViewport>>,
    q_cameras: Query<&Camera, (With<Camera3d>, With<lunco_render::SceneCamera>)>,
    poses: lunco_physics::SimulationPoseQuery,
    local: Option<Res<TheLocalEmbodiment>>,
    q_rigs: Query<&PivotCamera>,
    mut sent: Local<Option<PresentedSceneCamera>>,
    mut commands: Commands,
) {
    let view = scene_viewport
        .as_deref()
        .and_then(|viewport| viewport.exposed_camera())
        .and_then(|entity| {
            let camera = q_cameras.get(entity).ok()?;
            if !camera.is_active {
                return None;
            }
            let (eye, rotation) = poses.pose(entity)?;
            Some(SceneCameraView {
                eye: eye.0,
                rotation: rotation.0.normalize(),
                viewport_size: camera.logical_viewport_size()?,
                clip_from_view: camera.clip_from_view(),
            })
        });
    let pivot = local
        .as_deref()
        .and_then(|local| local.0)
        .and_then(|avatar| q_rigs.get(avatar).ok())
        .map(|rig| PivotRigState {
            current: rig.current,
            goal: rig.goal,
            flying: rig.flight.is_some(),
        });
    let next = PresentedSceneCamera { view, pivot };
    if sent.as_ref() == Some(&next) {
        return;
    }
    *sent = Some(next);
    commands.trigger(PresentSceneCamera {
        shown: view.is_some(),
        eye: view.map_or([0.0; 3], |view| view.eye.to_array()),
        rotation: view.map_or([0.0, 0.0, 0.0, 1.0], |view| view.rotation.to_array()),
        viewport_size: view.map_or([0.0; 2], |view| view.viewport_size.to_array()),
        clip_from_view: view.map_or_else(Vec::new, |view| {
            view.clip_from_view.to_cols_array().to_vec()
        }),
        pivot_current: pivot.map(|rig| view_array(&rig.current)),
        pivot_goal: pivot.map(|rig| view_array(&rig.goal)),
        pivot_flying: pivot.is_some_and(|rig| rig.flying),
    });
}
