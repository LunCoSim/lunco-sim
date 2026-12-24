//! Draws the interface in the scene's image format before a scene has a camera.
//!
//! The interface and the scene share the window's image, so the interface takes
//! over the samples and HDR of each scene camera. A new format needs new render
//! pipelines, and egui draws nothing until its own is compiled. A scene camera
//! first draws in the middle of a load, when the task pool that compiles
//! pipelines is full, so the interface would disappear there. It therefore
//! starts in the format the Graphics settings give a scene camera.

use bevy::camera::Hdr;
use bevy::prelude::*;
use bevy_egui::PrimaryEguiContext;
use lunco_render::{RenderingQualitySettings, SceneCamera, scene_camera_look_with_profile};
use lunco_render_bevy::{RenderProfile, scene_camera_format};
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::SceneOverlayEguiContext;
use lunco_workbench_core::presentation::WorkbenchOverlayCamera;

type InterfaceCamera = (
    Or<(
        With<PrimaryEguiContext>,
        With<SceneOverlayEguiContext>,
        With<WorkbenchOverlayCamera>,
    )>,
    Without<SceneCamera>,
);

/// While a scene camera is bound, the workbench follows that camera instead.
fn take_expected_scene_format(
    settings: Res<RenderingQualitySettings>,
    profile: Res<RenderProfile>,
    viewport: Res<SceneViewport>,
    mut cameras: Query<(Entity, &mut Msaa, Has<Hdr>), InterfaceCamera>,
    mut commands: Commands,
) {
    if viewport.active_camera.is_some() {
        return;
    }
    // The owner of the settings reports the ones it cannot use.
    let Ok(quality) = settings.validated_profile() else {
        return;
    };
    let (look, _) = scene_camera_look_with_profile(None, quality);
    let format = scene_camera_format(&look, *profile);
    for (entity, mut msaa, hdr) in &mut cameras {
        msaa.set_if_neq(format.0);
        if format.1 && !hdr {
            commands.entity(entity).try_insert(Hdr);
        } else if !format.1 && hdr {
            commands.entity(entity).try_remove::<Hdr>();
        }
    }
}

/// Install the interface's starting format in the windowed application.
pub(crate) fn install(app: &mut App) {
    app.add_systems(Update, take_expected_scene_format);
}
