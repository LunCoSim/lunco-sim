//! Whether the simulation is still preparing the scene a viewer waits for.

use bevy::prelude::*;
use lunco_core::{RuntimeFaults, SceneTransitionCoordinator};
use lunco_core_runtime::SimulationProgress;

use crate::{ReadinessRegistry, kinds};

/// Initial preparation of the mounted scene, derived from the simulation's
/// transition, progress, readiness and fault state. A viewer covers its main
/// view while `loading` is set.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct SceneLoading {
    pub loading: bool,
}

/// Loading starts with a request that replaces the mounted scene (a workspace
/// Twin open) or with a scene transition, and lasts through the preparation
/// of the new scene: while the simulation holds its progress or a readiness
/// wait other than a failed program is pending. Later edits and waits on a
/// prepared scene do not start it again; a runtime fault ends it. The hold for
/// the window's first frame does not count: the window draws once loading ends.
pub(crate) fn publish_scene_loading(
    replacement: Option<Res<lunco_core::SceneReplacementPending>>,
    transition: Res<SceneTransitionCoordinator>,
    progress: Res<SimulationProgress>,
    readiness: Res<ReadinessRegistry>,
    faults: Res<RuntimeFaults>,
    mut scene: ResMut<SceneLoading>,
) {
    let transitioning = replacement.is_some_and(|replacement| replacement.0)
        || transition.active().is_some()
        || transition.has_admitted();
    // A Twin scene document prepares between its workspace replacement and
    // its scene transition, before any root is mounted: a hold keeps an
    // ongoing load covered whether or not a root is mounted yet.
    let preparing = scene.loading
        && (progress.is_preparing()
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

    #[test]
    fn a_pending_scene_replacement_loads_before_its_transition() {
        let mut app = App::new();
        app.init_resource::<lunco_core::SceneReplacementPending>()
            .init_resource::<SceneTransitionCoordinator>()
            .init_resource::<SimulationProgress>()
            .init_resource::<ReadinessRegistry>()
            .init_resource::<RuntimeFaults>()
            .init_resource::<SceneLoading>()
            .add_systems(Update, publish_scene_loading);
        app.update();
        assert!(!loading(&app));

        app.world_mut()
            .resource_mut::<lunco_core::SceneReplacementPending>()
            .0 = true;
        app.update();
        assert!(loading(&app), "the Twin scan covers the view");

        // The replacement reaches scene admission: the transition takes over.
        app.world_mut()
            .resource_mut::<SceneTransitionCoordinator>()
            .start(SceneTransition::load("scene.usda", ""));
        app.world_mut()
            .resource_mut::<lunco_core::SceneReplacementPending>()
            .0 = false;
        app.update();
        assert!(loading(&app));
    }
}
