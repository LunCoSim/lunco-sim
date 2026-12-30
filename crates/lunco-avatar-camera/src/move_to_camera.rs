//! Hand the view from a scene camera over to the local avatar.

use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_avatar_camera_core::OrbitViewReturn;
use lunco_camera_core::{
    CameraPoseLock, CameraPoseMode, MoveAvatarToCamera, RequestLocalEmbodimentView,
};
use lunco_command_contracts::Ack;
use lunco_control_core::commands::ReleaseControlSource;
use lunco_core::on_command;
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_render::SceneCamera;
use lunco_spatial::{attach::migrate_to_grid_local_pose, coords::common_grid_poses};
use lunco_viewport_core::SceneViewport;

use crate::subject::PossessionViewReturn;

/// Place the avatar at the source pose, then let the release path derive the
/// interactive view angles from that pose.
///
/// Saved return poses and easing history describe the previous location, so
/// they are dropped before either can write the old pose back.
#[on_command(MoveAvatarToCamera)]
pub(crate) fn on_move_avatar_to_camera(
    trigger: On<MoveAvatarToCamera>,
    viewport: Res<SceneViewport>,
    q_avatar: Query<
        (Entity, Option<&CameraPoseMode>, Has<CameraPoseLock>),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    q_cameras: Query<(), With<SceneCamera>>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let (avatar, mode, locked) = q_avatar
        .single()
        .map_err(|_| "the scene has no local avatar to move".to_string())?;
    let source = trigger
        .event()
        .camera
        .or(viewport.active_camera)
        .ok_or("no camera is active")?;
    if source == avatar {
        return Err("the avatar camera is already active".into());
    }
    if !q_cameras.contains(source) {
        return Err(format!("{source:?} is not a scene camera"));
    }
    let explicit = mode == Some(&CameraPoseMode::Explicit);
    if matches!(
        mode,
        Some(CameraPoseMode::Mounted | CameraPoseMode::Path | CameraPoseMode::Aimed)
    ) || (locked && !explicit)
    {
        return Err("the avatar pose is owned by another camera behavior".into());
    }
    let (grid, _, _, position, rotation) =
        common_grid_poses(avatar, source, &q_parents, &q_grids, &q_spatial)
            .ok_or("the avatar and the camera share no spatial grid")?;
    let grid_ref = q_grids
        .get(grid)
        .map_err(|_| "the shared spatial grid is not live".to_string())?;

    migrate_to_grid_local_pose(&mut commands, avatar, grid, grid_ref, position, rotation);
    let mut entity = commands.entity(avatar);
    entity.remove::<(
        CameraPoseLock,
        lunco_time::InteractionEased,
        OrbitViewReturn,
        PossessionViewReturn,
    )>();
    if explicit {
        entity.try_insert(CameraPoseMode::Interactive);
    }
    commands.trigger(ReleaseControlSource {
        source: Some(avatar),
    });
    commands.trigger(RequestLocalEmbodimentView);
    Ok(Ack::default())
}
