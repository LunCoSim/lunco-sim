//! Whether the simulation is still preparing the scene a viewer waits for.

use bevy::prelude::*;
use lunco_core::{RuntimeFaults, SceneTransitionCoordinator};
use lunco_core_runtime::SimulationProgress;

use crate::{Action, ReadinessRegistry, kinds};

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
/// prepared scene do not start it again; a runtime fault ends it, and so does
/// policy that stops the scene for a failed program. The hold for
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
    let waiting = readiness
        .pending()
        .any(|item| item.kind != kinds::PROGRAM_FAILED);
    // Policy may stop the whole scene for a failed program. Its scenarios then
    // never start, so the hold for their sources is not preparation either.
    let stopped = !waiting
        && readiness
            .pending()
            .any(|item| item.action == Action::HoldWorld);
    let preparing = scene.loading && !stopped && (progress.is_preparing() || waiting);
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
    fn a_scene_stopped_for_a_failed_program_is_not_loading() {
        let mut app = App::new();
        app.init_resource::<SceneTransitionCoordinator>()
            .init_resource::<SimulationProgress>()
            .init_resource::<ReadinessRegistry>()
            .init_resource::<RuntimeFaults>()
            .insert_resource(SceneLoading { loading: true })
            .add_systems(Update, publish_scene_loading);
        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .acquire(
                SimulationProgressKey::scene_datasets(),
                "Loading authored scenario source",
            );
        let mut registry = app.world_mut().resource_mut::<ReadinessRegistry>();
        registry.begin(crate::Subject::World, kinds::PROGRAM_FAILED, "Model failed");
        let compiling = registry.begin(crate::Subject::World, kinds::PROGRAM_COMPILE, "Other");
        for item in registry.items.values_mut() {
            item.action = Action::HoldWorld;
        }
        app.update();
        assert!(loading(&app), "another program may still become ready");

        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(compiling);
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
