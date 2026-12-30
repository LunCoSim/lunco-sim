//! Headless-safe USD scene admission and live projection runtime.
//!
//! This package owns the scene/Twin lifecycle, live document-to-stage
//! projection, and generic USD runtime consumption. Twin-scoped runtime-overlay
//! persistence is composed from `lunco-usd-bevy-runtime-persistence`.
//! Authored controls and executable programs are installed here after visual
//! scene admission, so the visual projector remains a reusable presentation
//! adapter. The Bevy scene-property port backend is a separate package and is
//! composed explicitly by the complete runtime bundle.
//! It does not assemble the complete visual/physics/simulation plugin bundle;
//! that application convenience composition remains in
//! `lunco-usd-bevy-runtime`.
//! Specialized domain plugins register their in-place edit owners through
//! [`lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry`], keeping this
//! generic runtime independent of those domain implementations.

use bevy::prelude::{App, IntoScheduleConfigs, Plugin};

#[cfg(not(target_arch = "wasm32"))]
mod dataset_requirements;
mod live_consume;
pub use live_consume::UsdProjectionVisuals;
mod native_assets;
mod native_references;
pub mod scene;
pub use scene_runtime::SceneSourceRepairReady;
mod scene_runtime;
mod stage_replay;
mod start_values;
mod twin_projection;
pub use stage_replay::{
    StageEditLog, StageEdits, UsdStageChangeProjectionSet, UsdStageReplayPlugin,
    admit_stage_edit_layers, replace_stage, replay_stage_op, replays_without_document,
};
pub use twin_projection::DocumentProjectionScope;

pub use scene_runtime::OpenTwinScene;
pub use start_values::{
    LaunchStartAttributes, SceneStartAttribute, SceneStartBody, SceneStartParameters,
};

/// Install the USD scene admission and live projection systems.
///
/// Document registration and typed authoring commands remain in
/// `lunco-usd-commands`; this plugin owns only the scene/Twin runtime edge.
/// Add [`lunco_usd_commands::UsdCommandsPlugin`] first so the document registry
/// and Twin-document claims used by the runtime are installed.
pub struct UsdSceneRuntimePlugin;

impl Plugin for UsdSceneRuntimePlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
            app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
        }
        app.init_resource::<lunco_core::SceneTransitionCoordinator>();
        app.insert_resource(lunco_usd_commands::UsdFileOpenRoute(
            scene_runtime::open_file,
        ));
        app.init_resource::<scene_runtime::SceneFileOpens>()
            .add_observer(scene_runtime::fail_scene_file_opens_on_scan)
            .add_observer(scene_runtime::fail_scene_file_opens_on_scene)
            .add_systems(
                bevy::prelude::Last,
                scene_runtime::settle_scene_file_opens
                    .run_if(scene_runtime::scene_file_opens_waiting),
            );
        app.init_resource::<lunco_core::RuntimeFaults>();
        app.init_resource::<lunco_usd_core::commands::EmptyViewportReason>();
        scene::install_scene_lifecycle(app);
        app.add_observer(scene::on_scene_transition_intent);
        app.add_observer(scene_runtime::execute_admitted_restart_scene);
        app.add_observer(scene_runtime::rebuild_loading_scene);
        app.add_observer(scene::execute_admitted_runtime_reset);
        app.add_observer(scene::execute_admitted_clear_scene);
        app.add_observer(scene::on_scene_transition_completed);
        app.add_observer(scene::on_scene_transition_failed);
        app.add_observer(scene_runtime::clear_scene_on_twin_closed);
        app.add_observer(scene_runtime::clear_scene_on_replica_retired);
        app.init_resource::<scene_runtime::FailedTwinSceneRequestState>();
        app.add_observer(scene_runtime::remember_failed_twin_scene_request);
        app.add_observer(scene_runtime::clear_failed_twin_scene_request);
        app.add_observer(scene_runtime::announce_repaired_twin_scene);
        app.add_systems(
            lunco_core::SceneTeardown,
            twin_projection::reset_scene_projection_state,
        );
        app.add_observer(scene_runtime::execute_admitted_load_scene);
        app.init_resource::<scene_runtime::PendingSceneRestart>();
        app.add_plugins(lunco_usd_bevy_runtime_persistence::UsdRuntimePersistencePlugin);

        app.init_resource::<twin_projection::PendingTwinDocs>();
        app.init_resource::<twin_projection::PendingDependentStageRefreshes>();
        app.init_resource::<lunco_usd_bevy_twin::TwinProjectionWake>();
        app.add_observer(twin_projection::wake_twin_projection_on_document_changed);
        app.init_resource::<twin_projection::ReferenceLayerInputs>();
        app.init_resource::<twin_projection::PendingDocumentProjectionAdmissions>();
        #[cfg(not(target_arch = "wasm32"))]
        dataset_requirements::install(app);
        app.add_plugins(UsdStageReplayPlugin);
        app.add_systems(
            bevy::prelude::PreUpdate,
            (
                twin_projection::mark_pending_twin_docs,
                twin_projection::drain_pending_twin_docs
                    .run_if(twin_projection::pending_twin_docs_ready),
                twin_projection::wake_twin_projection_on_stage_event,
                twin_projection::sync_twin_overlays.run_if(twin_projection::twin_projection_ready),
                twin_projection::sync_stage_dependency_diagnostics,
                twin_projection::mark_reference_layer_inputs,
                native_references::advance.run_if(twin_projection::native_reference_inputs_ready),
            )
                .chain()
                .before(UsdStageChangeProjectionSet)
                .in_set(lunco_core::RuntimeCycleSet::Lifecycle)
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        bevy::asset::AssetServer,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        bevy::asset::Assets<lunco_usd_bevy_stage::source::UsdSourceBytes>,
                    >,
                ),
        );
        app.add_systems(
            bevy::prelude::PreUpdate,
            scene_runtime::drain_pending_scene_restart
                .after(UsdStageChangeProjectionSet)
                .in_set(lunco_core::RuntimeCycleSet::Lifecycle)
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        bevy::asset::AssetServer,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        bevy::asset::Assets<lunco_usd_bevy_stage::source::UsdSourceBytes>,
                    >,
                ),
        );
        app.add_systems(
            bevy::prelude::PreUpdate,
            twin_projection::admit_pending_primary_document_projection
                .in_set(lunco_core_runtime::SimulationProgressAdmissionSet)
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_changed::<
                        lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        bevy::asset::AssetServer,
                    >,
                )
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_exists::<
                        bevy::asset::Assets<lunco_usd_bevy_stage::source::UsdSourceBytes>,
                    >,
                ),
        );
        app.add_systems(
            bevy::prelude::FixedLast,
            twin_projection::admit_pending_primary_document_projection
                .in_set(lunco_core_runtime::SimulationProgressAdmissionSet)
                .run_if(
                    bevy::ecs::schedule::common_conditions::resource_changed::<
                        lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
                    >,
                ),
        );
        app.add_plugins(lunco_usd_bevy_authored_runtime::UsdAuthoredRuntimePlugin);
        app.register_type::<SceneStartBody>()
            .register_type::<SceneStartParameters>()
            .register_type::<SceneStartAttribute>();
        scene::register_all_commands(app);
        scene_runtime::register_all_commands(app);
    }
}

/// Commits the USD documents that editor previews lease to the stages those
/// previews show, in a World that presents another World's simulation.
///
/// The preview is shown here, so its document is projected here: each new
/// generation of the World's document replica reaches the preview's stage
/// through the same projection owner the simulation runs for its scene, and
/// that owner records the generation it committed in this World's
/// [`lunco_usd_bevy_twin::DocBackedTwinScenes`]. The simulation keeps
/// [`DocumentProjectionScope::Scenes`] and this World
/// [`DocumentProjectionScope::Previews`]. The simulation also holds a lease for
/// each previewed document, so edits to a previewed component reach the scenes
/// that compose it. Add [`UsdStageReplayPlugin`] and the USD projection first.
pub struct UsdPreviewProjectionPlugin;

impl Plugin for UsdPreviewProjectionPlugin {
    fn build(&self, app: &mut App) {
        use bevy::ecs::schedule::common_conditions::resource_exists;
        if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
            app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
        }
        app.insert_resource(DocumentProjectionScope::Previews)
            .init_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .init_resource::<lunco_usd_bevy_twin::TwinProjectionWake>()
            .init_resource::<twin_projection::PendingTwinDocs>()
            .init_resource::<twin_projection::PendingDependentStageRefreshes>()
            .init_resource::<twin_projection::ReferenceLayerInputs>()
            .add_observer(twin_projection::wake_twin_projection_on_document_changed)
            .add_systems(
                bevy::prelude::PreUpdate,
                (
                    twin_projection::wake_twin_projection_on_stage_event,
                    twin_projection::sync_twin_overlays
                        .run_if(twin_projection::twin_projection_ready),
                    twin_projection::mark_reference_layer_inputs,
                    native_references::advance
                        .run_if(twin_projection::native_reference_inputs_ready),
                )
                    .chain()
                    .before(UsdStageChangeProjectionSet)
                    .in_set(lunco_core::RuntimeCycleSet::Lifecycle)
                    .run_if(resource_exists::<bevy::asset::AssetServer>)
                    .run_if(
                        resource_exists::<
                            bevy::asset::Assets<lunco_usd_bevy_stage::source::UsdSourceBytes>,
                        >,
                    )
                    .run_if(
                        resource_exists::<
                            lunco_doc_bevy::DocumentRegistry<
                                lunco_usd_document::document::UsdDocument,
                            >,
                        >,
                    ),
            );
    }
}
