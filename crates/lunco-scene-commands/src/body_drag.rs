//! Simulation-owned interactive pose drags.
//!
//! An editor drag is a transaction on a live body. [`BeginBodyDrag`] captures
//! the authoritative pose and body state, makes the body kinematic and holds
//! simulation progress; [`UpdateBodyDrag`] moves it in the active physics
//! frame; [`EndBodyDrag`] commits through [`TransformEntity`] or rolls back,
//! then restores the pre-drag body state. Editors send these commands and
//! never write body components themselves.

use std::collections::HashSet;

use avian3d::prelude::{
    AngularVelocity, CustomPositionIntegration, LinearVelocity, RigidBody, RotationInterpolation,
    TranslationInterpolation,
};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_api::executor::CommandReply;
use lunco_command_contracts::{Ack, Reject};
use lunco_core::{CommandOutcome, GlobalEntityId, on_command};
use lunco_core_runtime::{SimulationProgress, SimulationProgressKey};
use lunco_scene_command_contracts::{BeginBodyDrag, EndBodyDrag, TransformEntity, UpdateBodyDrag};

/// Pre-drag state of one dragged entity, owned by the simulation.
#[derive(Component, Clone, Debug)]
struct BodyDrag {
    /// Active physics frame the drag poses are expressed in.
    active_frame: Entity,
    original_body: Option<RigidBody>,
    original_drive: Option<lunco_physics::KinematicDrive>,
    had_custom_position_integration: bool,
    had_translation_interpolation: bool,
    had_rotation_interpolation: bool,
    original_position: DVec3,
    original_rotation: DQuat,
    current_position: DVec3,
    current_rotation: DQuat,
}

/// Entities with an open drag. Command insertion is deferred, so this is the
/// synchronous guard against a second `BeginBodyDrag` before the first flushes.
#[derive(Resource, Default)]
struct BodyDragSession {
    targets: HashSet<Entity>,
}

type SpatialRead<'w, 's> = Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>;
type SpatialWrite<'w, 's> = Query<'w, 's, &'static mut Transform>;

fn resolve(
    registry: &lunco_api::registry::ApiEntityRegistry,
    entity_id: u64,
) -> Result<Entity, Reject> {
    registry
        .resolve(&GlobalEntityId::from_raw(entity_id))
        .ok_or_else(|| Reject::InvalidOp("unknown scene entity".into()))
}

/// Write an active-frame pose into the entity's parent-local cell and
/// transform. Returns `false` when the hierarchy cannot express it.
fn seat_pose(
    entity: Entity,
    frame: Entity,
    position: DVec3,
    rotation: DQuat,
    spatial: &mut ParamSet<(SpatialRead, SpatialWrite)>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    commands: &mut Commands,
) -> bool {
    let seated = {
        let q_spatial = spatial.p0();
        q_spatial.get(entity).ok().and_then(|(old_cell, _)| {
            let (cell, translation) = lunco_spatial::coords::position_in_grid_to_parent_local(
                entity, position, frame, q_parents, q_grids, &q_spatial,
            )?;
            let local_rotation = lunco_spatial::coords::rotation_in_grid_to_parent_local(
                entity, rotation, frame, q_parents, q_grids, &q_spatial,
            )?;
            Some((old_cell.copied(), cell, translation, local_rotation))
        })
    };
    let Some((old_cell, cell, translation, local_rotation)) = seated else {
        return false;
    };
    let mut transforms = spatial.p1();
    let Ok(mut transform) = transforms.get_mut(entity) else {
        return false;
    };
    transform.translation = translation;
    transform.rotation = local_rotation.as_quat();
    match (cell, old_cell) {
        (Some(cell), _) => {
            commands.entity(entity).try_insert(cell);
        }
        (None, Some(_)) => {
            commands.entity(entity).try_remove::<CellCoord>();
        }
        (None, None) => {}
    }
    true
}

#[on_command(BeginBodyDrag)]
fn on_begin_body_drag(
    trigger: On<BeginBodyDrag>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    simulation_pose: lunco_physics::SimulationPoseQuery,
    q_state: Query<(
        Option<&RigidBody>,
        Option<&lunco_physics::KinematicDrive>,
        Has<CustomPositionIntegration>,
        Has<TranslationInterpolation>,
        Has<RotationInterpolation>,
    )>,
    mut session: ResMut<BodyDragSession>,
    mut progress: ResMut<SimulationProgress>,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let entity = resolve(&registry, trigger.event().entity_id)?;
    if session.targets.contains(&entity) {
        return Err(Reject::InvalidOp("entity is already being dragged".into()));
    }
    let (body, drive, had_custom, had_translation, had_rotation) = q_state
        .get(entity)
        .map_err(|_| Reject::InvalidOp("entity is not a live scene entity".into()))?;
    // Physical entities use Avian's exact f64 pose; nonphysical entities use
    // the active-frame BigSpace hierarchy.
    let (position, rotation) = simulation_pose
        .pose(entity)
        .ok_or_else(|| Reject::InvalidOp("entity has no pose in the active frame".into()))?;
    let mut target = commands.entity(entity);
    if had_translation {
        target.remove::<TranslationInterpolation>();
    }
    if had_rotation {
        target.remove::<RotationInterpolation>();
    }
    target.try_insert((
        RigidBody::Kinematic,
        CustomPositionIntegration,
        lunco_physics::KinematicDrive::new(position.0, rotation.0),
        BodyDrag {
            active_frame: active_frame.0,
            original_body: body.copied(),
            original_drive: drive.copied(),
            had_custom_position_integration: had_custom,
            had_translation_interpolation: had_translation,
            had_rotation_interpolation: had_rotation,
            original_position: position.0,
            original_rotation: rotation.0,
            current_position: position.0,
            current_rotation: rotation.0,
        },
    ));
    session.targets.insert(entity);
    progress.acquire(
        SimulationProgressKey::scene_interaction(),
        "Scene editing owns an uncommitted physical pose",
    );
    Ok(reply.complete(&mut commands, Ack::default()))
}

#[on_command(UpdateBodyDrag)]
fn on_update_body_drag(
    trigger: On<UpdateBodyDrag>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    mut q_drag: Query<(&mut BodyDrag, Option<&mut lunco_physics::KinematicDrive>)>,
    mut spatial: ParamSet<(SpatialRead, SpatialWrite)>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let entity = resolve(&registry, cmd.entity_id)?;
    let position = DVec3::from_array(cmd.translation);
    let rotation = DQuat::from_array(cmd.rotation);
    if !position.is_finite() || !rotation.is_finite() || !rotation.is_normalized() {
        return Err(Reject::InvalidOp(
            "drag pose must be finite with a unit rotation".into(),
        ));
    }
    let Ok((mut drag, drive)) = q_drag.get_mut(entity) else {
        return Err(Reject::InvalidOp("entity is not being dragged".into()));
    };
    // A BigSpace handoff invalidates the transaction: never reinterpret a pose
    // from the old frame in the new one.
    if drag.active_frame != active_frame.0 {
        return Err(Reject::InvalidOp(
            "the active physics frame changed during the drag".into(),
        ));
    }
    if !seat_pose(
        entity,
        drag.active_frame,
        position,
        rotation,
        &mut spatial,
        &q_parents,
        &q_grids,
        &mut commands,
    ) {
        return Err(Reject::InvalidOp(
            "drag pose cannot be expressed in the entity hierarchy".into(),
        ));
    }
    if let Some(mut drive) = drive {
        drive.set_pose(position, rotation);
    }
    drag.current_position = position;
    drag.current_rotation = rotation;
    Ok(reply.complete(&mut commands, Ack::default()))
}

#[on_command(EndBodyDrag)]
fn on_end_body_drag(
    trigger: On<EndBodyDrag>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    q_drag: Query<&BodyDrag>,
    mut q_velocity: Query<(Option<&mut LinearVelocity>, Option<&mut AngularVelocity>)>,
    mut spatial: ParamSet<(SpatialRead, SpatialWrite)>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    mut session: ResMut<BodyDragSession>,
    mut progress: ResMut<SimulationProgress>,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let entity = resolve(&registry, cmd.entity_id)?;
    let drag = q_drag
        .get(entity)
        .map_err(|_| Reject::InvalidOp("entity is not being dragged".into()))?
        .clone();
    let frame_changed = drag.active_frame != active_frame.0;
    if !cmd.commit
        && !frame_changed
        && !seat_pose(
            entity,
            drag.active_frame,
            drag.original_position,
            drag.original_rotation,
            &mut spatial,
            &q_parents,
            &q_grids,
            &mut commands,
        )
    {
        warn!(
            ?entity,
            "[body-drag] could not restore the cancelled pose; restoring body state only"
        );
    }

    let mut target = commands.entity(entity);
    if drag.had_translation_interpolation {
        target.try_insert(TranslationInterpolation);
    }
    if drag.had_rotation_interpolation {
        target.try_insert(RotationInterpolation);
    }
    match drag.original_body {
        Some(body) => {
            target.try_insert(body);
        }
        None => {
            target.try_remove::<RigidBody>();
        }
    }
    match drag.original_drive {
        Some(drive) => {
            target.try_insert(drive);
        }
        None => {
            target.try_remove::<lunco_physics::KinematicDrive>();
        }
    }
    if drag.had_custom_position_integration {
        target.try_insert(CustomPositionIntegration);
    } else {
        target.try_remove::<CustomPositionIntegration>();
    }
    target.try_remove::<BodyDrag>();
    if let Ok((linear, angular)) = q_velocity.get_mut(entity) {
        if let Some(mut linear) = linear {
            linear.0 = Vec3::ZERO;
        }
        if let Some(mut angular) = angular {
            angular.0 = Vec3::ZERO;
        }
    }
    // Queue the commit after the restored body state so `TransformEntity`
    // observes the pre-drag body kind. A frame handoff drops the commit
    // instead of inventing a cross-frame pose.
    if cmd.commit && !frame_changed {
        commands.trigger(TransformEntity {
            entity_id: cmd.entity_id,
            translation: drag.current_position.to_array(),
            rotation: drag.current_rotation.to_array(),
            intent: lunco_core::EditIntent::Interactive,
        });
    }
    session.targets.remove(&entity);
    session.targets.retain(|target| q_drag.contains(*target));
    // Resume only after every drag has seated its pose and zeroed its
    // velocity, so an articulation never steps half-restored.
    if session.targets.is_empty() {
        progress.release(SimulationProgressKey::scene_interaction());
    }
    if frame_changed {
        warn!(
            ?entity,
            "[body-drag] the active physics frame changed during the drag; the pose was not committed"
        );
    }
    Ok(reply.complete(&mut commands, Ack::default()))
}

fn retire_body_drags(
    mut session: ResMut<BodyDragSession>,
    mut progress: ResMut<SimulationProgress>,
) {
    session.targets.clear();
    progress.release(SimulationProgressKey::scene_interaction());
}

lunco_core::register_commands!(on_begin_body_drag, on_update_body_drag, on_end_body_drag);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<BodyDragSession>()
        .init_resource::<SimulationProgress>()
        .add_systems(lunco_core::SceneTeardown, retire_body_drags)
        .add_systems(
            lunco_time::InteractionSchedule,
            lunco_physics::apply_kinematic_drives
                .after(lunco_time::InteractionRestoreSet)
                .before(lunco_time::InteractionRecordSet),
        );
    register_all_commands(app);
}
