//! Projection of authored control and generic-program behavior onto live USD owners.
//!
//! The visual projector only creates scene entities and appearance intent. This
//! module consumes the completed projection and installs the generic runtime
//! surfaces that authored USD exposes: `Controls` becomes a typed
//! [`ControlBinding`] plus [`InputPorts`], while `LunCoProgramAPI` is resolved by
//! the shared program runtime. Keeping this work at the runtime boundary means
//! visual-only consumers do not compile or install control behavior.

use crate::program_runtime::{
    apply_program_owner_projection, modelica_network_members_for_stage, resolve_program_owner,
};
use bevy::asset::{AssetId, Assets};
use std::sync::Arc;
use bevy::prelude::{Add, ChildOf, Commands, Component, Entity, On, Query, With, Without, World};
use lunco_camera_core::{CameraFollow, CameraFollowHeight, parse_camera_follow};
use lunco_control_core::ControlBinding;
use lunco_port_core::InputPorts;
use lunco_usd_bevy_scene::{UsdPreviewOnly, UsdPrimPath, UsdSceneProjected};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, canonical::CanonicalStages};
use openusd::sdf::Path as SdfPath;

/// A control surface prepared from one composed USD owner.
struct AuthoredControlSurface {
    binding: ControlBinding,
    inputs: InputPorts,
    follow: Option<CameraFollow>,
    focus_height: Option<CameraFollowHeight>,
}

/// Marks projected USD owners whose authored runtime surfaces have not yet
/// been resolved. The marker is published by the `UsdSceneProjected` observer
/// so steady-state frames do not poll the complete projected scene.
#[derive(Component)]
pub(crate) struct AuthoredRuntimeProjectionPending;

/// Queue one newly projected authored owner for the shared runtime resolver.
pub(crate) fn queue_authored_runtime_projection(
    trigger: On<Add<UsdSceneProjected>>,
    owners: Query<(), (With<UsdPrimPath>, Without<UsdPreviewOnly>)>,
    child_of: Query<&ChildOf>,
    preview_roots: Query<(), With<UsdPreviewOnly>>,
    mut commands: Commands,
) {
    let entity = trigger.entity;
    if owners.get(entity).is_ok()
        && !lunco_usd_bevy_scene::is_preview_only(entity, &child_of, &preview_roots)
    {
        commands
            .entity(entity)
            .try_insert(AuthoredRuntimeProjectionPending);
    }
}

/// Keep the exclusive resolver dormant when no projected owner is pending.
pub(crate) fn has_pending_authored_runtime_projection(
    pending: Query<(), With<AuthoredRuntimeProjectionPending>>,
) -> bool {
    !pending.is_empty()
}

/// Read the composed `Controls` scope belonging to `owner`.
fn read_control_surface<R: UsdRead>(
    reader: &R,
    owner: &SdfPath,
    owner_children: &[SdfPath],
) -> Option<AuthoredControlSurface> {
    let controls = owner_children
        .iter()
        .find(|child| child.name() == Some("Controls"))?;
    let entries: Vec<(String, String, f64)> = reader
        .children(controls)
        .into_iter()
        .filter_map(|binding| {
            let intent = binding.name()?.to_string();
            let port = reader.scalar::<String>(&binding, "lunco:port")?;
            let factor = reader.real(&binding, "lunco:factor")?;
            Some((intent, port, factor))
        })
        .collect();
    let binding = ControlBinding::from_intent_entries(&entries)?;
    let inputs = InputPorts::with_defaults(binding.ports().map(|port| {
        let value = reader.real(owner, &format!("inputs:{port}")).unwrap_or(0.0);
        (port.to_string(), value)
    }));
    let follow = reader
        .text(&controls, "lunco:cameraFollow")
        .and_then(|token| parse_camera_follow(&token));
    let focus_height = reader
        .real(&controls, "lunco:cameraFollowHeight")
        .filter(|height| height.is_finite() && (*height as f32).is_finite())
        .map(|height| CameraFollowHeight(height as f32));
    Some(AuthoredControlSurface {
        binding,
        inputs,
        follow,
        focus_height,
    })
}

/// Whether `owner` or one of its children applies `LunCoProgramAPI`: the candidates
/// [`resolve_program_owner`] tests against network membership.
fn owner_declares_program(world: &World, stage_id: AssetId<UsdStageAsset>, owner_path: &str) -> bool {
    let (Some(stage_asset), Some(stages), Ok(owner)) = (
        world.get_resource::<Assets<UsdStageAsset>>().and_then(|assets| assets.get(stage_id)),
        world.get_non_send::<CanonicalStages>(),
        SdfPath::new(owner_path),
    ) else {
        // Unavailable here means unavailable for the projection too; let it report.
        return true;
    };
    let (reader, _) = stages.reader_for(stage_id, stage_asset);
    reader.has_api_schema(&owner, "LunCoProgramAPI")
        || reader
            .children(&owner)
            .iter()
            .any(|child| reader.has_api_schema(child, "LunCoProgramAPI"))
}

/// Project authored runtime behavior for owners queued by the
/// `UsdSceneProjected` add observer. The pending marker limits this exclusive
/// pass to new projections, and visual-only preview entities are excluded.
pub(crate) fn project_authored_runtime_components(world: &mut World) {
    let owners: Vec<_> = world
        .query_filtered::<(Entity, &UsdPrimPath), (
            With<AuthoredRuntimeProjectionPending>,
            Without<UsdPreviewOnly>,
        )>()
        .iter(world)
        .map(|(entity, path)| (entity, path.stage_handle.id(), path.path.clone()))
        .collect();
    for (entity, stage_id, owner_path) in owners {
        if let Ok(mut owner) = world.get_entity_mut(entity) {
            owner.remove::<AuthoredRuntimeProjectionPending>();
        }
        if lunco_usd_bevy_scene::is_preview_only_entity(world, entity) {
            continue;
        }
        // Membership is a whole-stage scan, and `resolve_program_owner` consults it only for program
        // candidates: an owner with none (a zone, a mark added by an edit) resolves the same against no members.
        let network_members = if owner_declares_program(world, stage_id, &owner_path) {
            modelica_network_members_for_stage(world, stage_id)
        } else {
            Some(Arc::default())
        };
        let (surface, prepared_program) = {
            let Some(stage_asset) = world
                .get_resource::<Assets<UsdStageAsset>>()
                .and_then(|assets| assets.get(stage_id))
            else {
                bevy::log::warn!(
                    "[usd] stage asset {stage_id:?} is unavailable for projected owner {owner_path}"
                );
                continue;
            };
            let Some(stages) = world.get_non_send::<CanonicalStages>() else {
                bevy::log::warn!(
                    "[usd] canonical stage reader is unavailable for projected owner {owner_path}"
                );
                continue;
            };
            let Ok(owner) = SdfPath::new(&owner_path) else {
                continue;
            };
            let (reader, _) = stages.reader_for(stage_id, stage_asset);
            let owner_children = reader.children(&owner);
            let surface = read_control_surface(&reader, &owner, &owner_children);
            let prepared_program = network_members.as_ref().map(|members| {
                resolve_program_owner(&reader, &owner, &owner_children, members.as_ref())
            });
            (surface, prepared_program)
        };

        let Ok(mut owner) = world.get_entity_mut(entity) else {
            continue;
        };
        owner
            .remove::<ControlBinding>()
            .remove::<InputPorts>()
            .remove::<CameraFollow>()
            .remove::<CameraFollowHeight>();
        if let Some(surface) = surface {
            owner.insert((surface.binding, surface.inputs));
            if let Some(height) = surface.focus_height {
                owner.insert(height);
            }
            if let Some(follow) = surface.follow {
                owner.insert(follow);
            }
        }
        drop(owner);

        if let Some(program) = prepared_program {
            apply_program_owner_projection(world, entity, stage_id, program);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::App;

    #[test]
    fn projected_owner_additions_queue_only_live_owners() {
        let mut app = App::new();
        app.add_observer(queue_authored_runtime_projection);

        let live_owner = app
            .world_mut()
            .spawn((UsdPrimPath::default(), UsdSceneProjected))
            .id();
        let preview_owner = app
            .world_mut()
            .spawn((UsdPrimPath::default(), UsdPreviewOnly, UsdSceneProjected))
            .id();
        app.world_mut().flush();

        assert!(
            app.world()
                .get::<AuthoredRuntimeProjectionPending>(live_owner)
                .is_some()
        );
        assert!(
            app.world()
                .get::<AuthoredRuntimeProjectionPending>(preview_owner)
                .is_none()
        );
    }
}
