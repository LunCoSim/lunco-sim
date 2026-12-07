//! Cover the main view while its initial simulation state is prepared.

use bevy::platform::time::Instant;
use bevy::prelude::*;
use lunco_readiness::SceneLoading;
use lunco_viewport_core::{SceneViewport, SceneViewportSet};

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PostUpdate,
        present_scene_loading
            .run_if(resource_exists_and_changed::<SceneLoading>)
            .before(SceneViewportSet::Reconcile)
            .before(bevy_egui::EguiPostUpdateSet::EndPass),
    );
}

/// The main view's loading cover follows the simulation's [`SceneLoading`].
fn present_scene_loading(scene: Res<SceneLoading>, mut viewport: ResMut<SceneViewport>) {
    if viewport.is_loading() != scene.loading {
        viewport.loading_since = scene.loading.then(Instant::now);
        debug!(
            loading = scene.loading,
            "[scene-presentation] initial scene loading changed"
        );
    }
}
