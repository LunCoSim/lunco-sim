//! Whether the simulation is still preparing the scene a viewer waits for.

use bevy::prelude::*;
use lunco_core::{RuntimeFaults, SceneMountState, SceneTransitionCoordinator};
use lunco_core_runtime::SimulationProgress;

use crate::{ReadinessRegistry, kinds};

/// Initial preparation of the mounted scene, derived from the simulation's
/// transition, progress, readiness and fault state. A viewer covers its main
/// view while `loading` is set.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct SceneLoading {
    pub loading: bool,
}

/// Loading starts with a scene transition and lasts through the preparation
/// of the new mount: while the simulation holds its progress or a readiness
/// wait other than a failed program is pending. Later edits and waits on a
/// prepared scene do not start it again; a runtime fault ends it.
pub(crate) fn publish_scene_loading(
    transition: Res<SceneTransitionCoordinator>,
    mounts: Res<SceneMountState>,
    progress: Res<SimulationProgress>,
    readiness: Res<ReadinessRegistry>,
    faults: Res<RuntimeFaults>,
    mut scene: ResMut<SceneLoading>,
) {
    let transitioning = transition.active().is_some() || transition.has_admitted();
    let preparing = scene.loading
        && mounts.active_root().is_some()
        && (progress.is_held()
            || readiness
                .pending()
                .any(|item| item.kind != kinds::PROGRAM_FAILED));
    let loading = !faults.active() && (transitioning || preparing);
    if scene.loading != loading {
        scene.loading = loading;
        debug!(loading, "[scene-loading] initial scene loading changed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_core::SceneTransition;
    use lunco_core_runtime::SimulationProgressKey;

    fn loading(app: &App) -> bool {
        app.world().resource::<SceneLoading>().loading
    }

    #[test]
    fn loading_survives_preparation_and_retires_with_readiness_or_fault() {
        let mut app = App::new();
        app.init_resource::<SceneTransitionCoordinator>()
            .init_resource::<SceneMountState>()
            .init_resource::<SimulationProgress>()
            .init_resource::<ReadinessRegistry>()
            .init_resource::<RuntimeFaults>()
            .init_resource::<SceneLoading>()
            .add_systems(Update, publish_scene_loading);

        let id = app
            .world_mut()
            .resource_mut::<SceneTransitionCoordinator>()
            .start(SceneTransition::load("scene.usda", ""));
        app.update();
        assert!(loading(&app));

        let root = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<SceneMountState>()
            .register_root(root, true);
        let key = SimulationProgressKey::scene_datasets();
        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .acquire(key, "Preparing data");
        assert!(
            app.world_mut()
                .resource_mut::<SceneTransitionCoordinator>()
                .complete(id)
        );
        app.update();
        assert!(loading(&app));
        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .update_reason(key, "Preparing models");
        app.update();
        assert!(loading(&app));

        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .release(key);
        app.update();
        assert!(!loading(&app));

        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .acquire(key, "Later edit");
        app.update();
        assert!(!loading(&app));
        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .release(key);

        app.world_mut()
            .resource_mut::<SceneTransitionCoordinator>()
            .start(SceneTransition::Clear);
        app.update();
        assert!(loading(&app));
        app.world_mut()
            .resource_mut::<RuntimeFaults>()
            .raise("test-fault", None, "test", "failed");
        app.update();
        assert!(!loading(&app));
    }
}
