//! Atomic runtime participation for admitted simulation and presentation owners.
use avian3d::prelude::RigidBody;
use bevy::prelude::*;
use lunco_celestial_spatial_core::{LinkOccluder, LinkOcclusion};
use lunco_core::{ActiveCommandId, on_command, register_commands};
use lunco_scene_command_contracts::{RuntimePose, SetSceneParticipation};
use std::collections::HashSet;

#[on_command(SetSceneParticipation)]
fn on_set_scene_participation(
    trigger: On<SetSceneParticipation>,
    active: Res<ActiveCommandId>,
    reply: lunco_api::executor::CommandReply,
    mut commands: Commands,
) -> lunco_core::CommandOutcome {
    let command = trigger.event().clone();
    let origin = active.origin();
    reply.queue(&mut commands, move |world| {
        let bodies: Vec<_> = command
            .bodies
            .iter()
            .map(|b| (b.target, b.active))
            .collect();
        let colliders: Vec<_> = command
            .colliders
            .iter()
            .map(|c| (c.target, c.enabled))
            .collect();
        let mounted = world
            .get_resource::<lunco_core::SceneMountState>()
            .ok_or("No mounted scene")?;
        for entity in bodies
            .iter()
            .chain(&colliders)
            .map(|(target, _)| *target)
            .chain(command.occluders.iter().map(|occluder| occluder.target))
            .chain(command.poses.iter().map(|pose| pose.target))
        {
            let root = lunco_usd_bevy_scene::scene_root_in_world(world, entity)
                .map_err(|error| format!("Cannot resolve scene for {entity:?}: {error:?}"))?;
            if !root.is_some_and(|root| mounted.contains_root(root))
                || lunco_usd_bevy_scene::is_preview_only_entity(world, entity)
            {
                return Err(format!("{entity:?} is outside the mounted scene"));
            }
        }
        let mut seen = HashSet::new();
        for blocker in &command.occluders {
            if !seen.insert(blocker.target) {
                return Err(format!("Repeated radio occluder {:?}", blocker.target));
            }
            if world.get::<LinkOccluder>(blocker.target).is_none()
                || world.get::<LinkOcclusion>(blocker.target).is_none()
            {
                return Err(format!(
                    "{:?} has no admitted radio occluder",
                    blocker.target
                ));
            }
        }
        let poses = ancestors_first(world, command.poses)?;
        let leaving: HashSet<Entity> = bodies
            .iter()
            .filter(|(_, active)| !active)
            .map(|(target, _)| *target)
            .collect();
        let poses = if poses.is_empty() {
            Vec::new()
        } else {
            world
                .run_system_cached_with(crate::commands::prepare_runtime_poses, (poses, leaving))
                .map_err(|error| error.to_string())??
        };
        let physics = lunco_physics::participation::prepare(world, &bodies, &colliders)?;
        if !command.views.is_empty() {
            let views = command.views.clone();
            crate::scene_view::apply_writes(world, origin.clone(), command.views)?;
            // The World that presents the scene applies the same writes.
            world.trigger(crate::scene_view::SceneViewsApplied {
                origin,
                batches: views,
            });
        }
        physics.apply(world, |world| {
            for pose in poses {
                pose.apply(world);
            }
        });
        for blocker in command.occluders {
            if let Some(mut state) = world.get_mut::<LinkOcclusion>(blocker.target) {
                state.enabled = blocker.enabled;
            }
        }
        Ok(lunco_command_contracts::Ack::default())
    })
}

/// Order the poses so that a target follows everything above it, whatever order
/// the caller gave. A rigid body below a moved rigid body is refused: the upper
/// body carries the lower one, and physics cannot hold both poses.
fn ancestors_first(world: &World, poses: Vec<RuntimePose>) -> Result<Vec<RuntimePose>, String> {
    let mut targets = HashSet::new();
    for pose in &poses {
        if !targets.insert(pose.target) {
            return Err(format!("Repeated pose target {:?}", pose.target));
        }
    }
    let is_body = |entity: Entity| world.get::<RigidBody>(entity).is_some();
    let mut ordered = Vec::with_capacity(poses.len());
    for pose in poses {
        let mut depth = 0_usize;
        let mut above = world.get::<ChildOf>(pose.target).map(ChildOf::parent);
        while let Some(ancestor) = above {
            if is_body(pose.target) && targets.contains(&ancestor) && is_body(ancestor) {
                return Err(format!(
                    "{} is a rigid body below the rigid body {}, which this command moves too; \
                     the upper body carries the lower one, so give a pose to one of them",
                    name_of(world, pose.target),
                    name_of(world, ancestor)
                ));
            }
            depth += 1;
            above = world.get::<ChildOf>(ancestor).map(ChildOf::parent);
        }
        ordered.push((depth, pose));
    }
    ordered.sort_by_key(|(depth, _)| *depth);
    Ok(ordered.into_iter().map(|(_, pose)| pose).collect())
}

fn name_of(world: &World, entity: Entity) -> String {
    world
        .get::<Name>(entity)
        .map_or_else(|| format!("{entity:?}"), |name| name.as_str().to_owned())
}

register_commands!(on_set_scene_participation);

pub(crate) fn install(app: &mut App) {
    use lunco_core::DeferredCommandAppExt;
    register_all_commands(app);
    app.register_deferred_command::<SetSceneParticipation>();
}
