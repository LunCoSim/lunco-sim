//! Concrete camera realizations for rendered LunCoSim application surfaces.

use bevy::prelude::{App, Entity, World, error};

/// Install camera adapters needed by a rendered presentation surface.
pub(crate) fn install_camera_realizations(app: &mut App) {
    if !app.is_plugin_added::<lunco_camera_runtime::CameraRuntimePlugin>() {
        app.add_plugins(lunco_camera_runtime::CameraRuntimePlugin);
    }
    if !app.is_plugin_added::<lunco_avatar_camera::AvatarCelestialCameraPlugin>() {
        app.add_plugins(lunco_avatar_camera::AvatarCelestialCameraPlugin);
    }
    app.add_plugins(lunco_camera_celestial::CelestialSurfaceCameraPlugin);
}

/// Install the interactive avatar input projection at the application edge.
pub(crate) fn install_interactive_camera(app: &mut App) {
    install_camera_realizations(app);
    app.add_plugins(lunco_avatar_input::AvatarInputPlugin);
}

/// The local embodiment's camera binding as the simulation commits it.
///
/// Possession runs in the simulation World; this World owns the avatar
/// camera. The binding crosses with the subject's [`GlobalEntityId`], and this
/// World binds its own local embodiment to the same subject, with the same
/// control link its panels and release gesture read.
///
/// [`GlobalEntityId`]: lunco_core::GlobalEntityId
#[derive(Clone, Copy, Debug)]
enum PresentedCameraBinding {
    Bind(lunco_core::GlobalEntityId),
    Clear,
}

impl PresentedCameraBinding {
    fn of_bind(event: &lunco_camera_core::BindCameraTarget, world: &World) -> Option<Self> {
        if !is_local_embodiment(world, event.camera) {
            return None;
        }
        match world.get::<lunco_core::GlobalEntityId>(event.target) {
            Some(id) => Some(Self::Bind(*id)),
            None => {
                error!(
                    "[camera] subject {:?} has no global identity; the window cannot bind its camera to it",
                    event.target
                );
                None
            }
        }
    }

    fn of_clear(event: &lunco_camera_core::ClearCameraBinding, world: &World) -> Option<Self> {
        is_local_embodiment(world, event.camera).then_some(Self::Clear)
    }

    fn apply(world: &mut World, binding: Self) {
        let Some(avatar) = world
            .get_resource::<lunco_embodiment_core::roles::TheLocalEmbodiment>()
            .and_then(|local| local.0)
        else {
            error!(
                "[camera] the window has no local embodiment for the camera binding {binding:?}"
            );
            return;
        };
        match binding {
            Self::Bind(id) => {
                let Some(target) = world
                    .resource::<lunco_core::GlobalEntityIndex>()
                    .resolve(&id)
                else {
                    error!(
                        "[camera] subject {id:?} has no window entity; the camera keeps its view"
                    );
                    return;
                };
                world
                    .entity_mut(avatar)
                    .insert(lunco_control_core::ControlLink { target });
                world.trigger(lunco_camera_core::BindCameraTarget {
                    camera: avatar,
                    target,
                });
            }
            Self::Clear => {
                world
                    .entity_mut(avatar)
                    .remove::<lunco_control_core::ControlLink>();
                world.trigger(lunco_camera_core::ClearCameraBinding { camera: avatar });
            }
        }
    }
}

fn is_local_embodiment(world: &World, camera: Entity) -> bool {
    world
        .get_resource::<lunco_embodiment_core::roles::TheLocalEmbodiment>()
        .and_then(|local| local.0)
        == Some(camera)
}

/// Forward the simulation's local camera bindings to this window World.
/// `simulation` is the simulation App, whose possession commands commit them.
pub(crate) fn present_camera_bindings(simulation: &mut App) {
    lunco_luncosim_runtime::forward_event_projection_to_presentation(
        simulation,
        PresentedCameraBinding::of_bind,
        PresentedCameraBinding::apply,
    );
    lunco_luncosim_runtime::forward_event_projection_to_presentation(
        simulation,
        PresentedCameraBinding::of_clear,
        PresentedCameraBinding::apply,
    );
}
