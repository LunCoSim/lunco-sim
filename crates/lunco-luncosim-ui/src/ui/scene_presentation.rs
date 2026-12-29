//! Cover the main view until its scene is prepared and drawn.
//!
//! The cover has two phases. While the simulation prepares the scene
//! ([`SceneLoading`]) nothing renders, except in a browser
//! ([`DRAWS_WHILE_PREPARING`]). Once it is prepared, the selected camera
//! renders behind the cover until the view has drawn its first complete frame
//! ([`FirstFramePresented`](crate::viewport_readiness::FirstFramePresented)):
//! meshes, textures, terrain cover and pipelines. The cover then lifts and does
//! not return for that scene: the frame is reported once per scene.

use bevy::platform::time::Instant;
use bevy::prelude::*;
use lunco_core::SceneMountState;
use lunco_readiness::SceneLoading;
use lunco_usd_bevy_camera::camera_switch::CameraContractStatus;
use lunco_viewport_core::{SceneViewport, SceneViewportSet};

use crate::viewport_readiness::{FirstFramePresented, expects_frame};

/// Whether the view renders behind the cover as soon as the scene is mounted.
///
/// A desktop leaves the processor to the preparation. A browser compiles each
/// render pipeline on the page's own thread, which the preparation does not
/// use, so both proceed at the same time.
const DRAWS_WHILE_PREPARING: bool = cfg!(target_arch = "wasm32");

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PostUpdate,
        present_scene_cover
            .run_if(cover_inputs_changed)
            .before(SceneViewportSet::Reconcile)
            .before(bevy_egui::EguiPostUpdateSet::EndPass),
    );
}

fn cover_inputs_changed(
    scene: Res<SceneLoading>,
    presented: Res<FirstFramePresented>,
    mount: Res<SceneMountState>,
    viewport: Res<SceneViewport>,
    contract: Res<CameraContractStatus>,
) -> bool {
    scene.is_changed()
        || presented.is_changed()
        || mount.is_changed()
        || viewport.is_changed()
        || contract.is_changed()
}

fn present_scene_cover(
    scene: Res<SceneLoading>,
    mount: Res<SceneMountState>,
    presented: Res<FirstFramePresented>,
    contract: Res<CameraContractStatus>,
    mut viewport: ResMut<SceneViewport>,
) {
    // Only the first complete frame ends the cover, if the view will draw one.
    let drawing = (!scene.loading || DRAWS_WHILE_PREPARING)
        && mount.active_root().is_some()
        && !presented.0
        && expects_frame(&viewport, &contract);
    let covered = scene.loading || drawing;
    if viewport.is_loading() != covered {
        viewport.loading_since = covered.then(Instant::now);
        debug!(
            covered,
            preparing = scene.loading,
            "[scene-presentation] main view cover changed"
        );
    }
    if viewport.rendering_behind_cover != drawing {
        viewport.rendering_behind_cover = drawing;
    }
}
