//! Scene-transition and USD scene-mount mechanics.
//!
//! This module owns the scene lifecycle's entity and stage mechanics. The
//! parent plugin composes these systems with participant discovery, wiring, and
//! readiness; callers use the explicit scene API for mounting and teardown.

use bevy::asset::{AssetEvent, AssetLoadFailedEvent, AssetServer, Handle};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{
    Command, SceneTransition, SceneTransitionAdmission, SceneTransitionAdmitted,
    SceneTransitionCompleted, SceneTransitionCoordinator, SceneTransitionFailed,
    SceneTransitionIntent, SceneTransitionRequest, on_command, register_commands,
};
use lunco_cosim_core::SimConnection;
use lunco_hooks::HookValue;
use lunco_spatial::{OriginAnchor, WorldGrid};
use lunco_usd_avian_contracts::ScenePhysicsOwned;
use lunco_usd_bevy_scene::{
    FailedSceneLoad, UsdPrimPath, UsdSceneAwaitingStage, UsdSceneProjectionFailed,
    UsdSceneProjectionQueued, UsdSceneRoot,
};
use lunco_usd_bevy_stage::{UsdInstanceMember, UsdInstanceRoot, UsdStageAsset};

pub(crate) const INCOMPLETE_COMPOSITION_POLICY_HOOK: &str = "usd.scene_composition";

lunco_hooks::declare_hook! {
    id: INCOMPLETE_COMPOSITION_POLICY_HOOK,
    owner: "lunco-usd-bevy-runtime-core",
    description: "Choose whether a scene with unresolved USD composition dependencies may be admitted.",
    signature: [facts: Map],
    output: Map,
    deterministic: true,
    required: true,
    installable: true,
}

/// Reset scene-owned runtime state while keeping the mounted source and Twin open.
#[Command(default, simulation)]
pub struct ResetSceneRuntime {}

#[on_command(ResetSceneRuntime)]
fn on_reset_scene_runtime(
    _trigger: On<ResetSceneRuntime>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
) {
    match coordinator.admit(SceneTransitionRequest::runtime_reset()) {
        SceneTransitionAdmission::AlreadyActive => {
            info!("[scene-runtime-reset] reset is already in progress — no-op");
        }
        SceneTransitionAdmission::Queued => {
            info!("[scene-runtime-reset] queued behind the active scene transaction");
        }
        SceneTransitionAdmission::Admitted => {
            info!("[scene-runtime-reset] admitted for the next scene lifecycle phase");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IncompleteCompositionDecision {
    AllowPartial,
    RejectScene,
}

pub(crate) fn stable_source_address(
    reference: &str,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<String, String> {
    lunco_assets_core::asset_path::source_uri_for_address(reference, roots)
        .map_err(|_| "asset source could not be resolved to its stable URI".to_owned())
}

pub(crate) fn stable_source_detail(
    detail: &str,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> String {
    roots.map_or_else(
        || lunco_assets_core::redact_opaque_twin_authorities(detail),
        |roots| {
            roots
                .stable_source_text(detail)
                .unwrap_or_else(|_| "asset source operation failed".to_owned())
        },
    )
}

fn incomplete_composition_decision(
    value: &HookValue,
) -> Result<IncompleteCompositionDecision, &'static str> {
    let Some(action) = value.get("action").and_then(HookValue::as_str) else {
        return Err("expected map with action=allow_partial|reject_scene");
    };
    match action {
        "allow_partial" => Ok(IncompleteCompositionDecision::AllowPartial),
        "reject_scene" => Ok(IncompleteCompositionDecision::RejectScene),
        _ => Err("unknown action; expected allow_partial|reject_scene"),
    }
}

fn incomplete_composition_runtime_context(
    path: &str,
    coordinator: &SceneTransitionCoordinator,
) -> Result<lunco_core::RuntimeExecutionContext, &'static str> {
    let route = if lunco_assets_core::parse_twin_uri(path).is_some() {
        let generation = coordinator
            .lifecycle_generation()
            .ok_or("the loading Twin has no active lifecycle generation")?;
        lunco_core::RuntimeRoute::twin(lunco_core::RuntimeCycle::Lifecycle, generation)
    } else {
        lunco_core::RuntimeRoute::application(lunco_core::RuntimeCycle::Lifecycle)
    };
    Ok(lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(route),
        phase: lunco_core::RuntimePhase::Preparation,
        clock: lunco_core::RuntimeClock::None,
        time_seconds: None,
        delta_seconds: None,
        sequence: None,
        producer: None,
    })
}

pub(crate) fn evaluate_incomplete_composition_policy(
    hooks: &lunco_hooks::HookRegistry,
    path: &str,
    diagnostics: &[lunco_usd_compose::recipe::StageDependencyDiagnostic],
    coordinator: &SceneTransitionCoordinator,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<IncompleteCompositionDecision, String> {
    let context =
        incomplete_composition_runtime_context(path, coordinator).map_err(str::to_owned)?;
    let missing_dependencies = HookValue::Array(
        diagnostics
            .iter()
            .map(|diagnostic| {
                Ok(HookValue::map([
                    (
                        "referring_layer",
                        HookValue::str(stable_composition_reference(
                            &diagnostic.referring_layer,
                            roots,
                        )?),
                    ),
                    (
                        "dependency",
                        HookValue::str(stable_composition_reference(
                            &diagnostic.dependency,
                            roots,
                        )?),
                    ),
                ]))
            })
            .collect::<Result<Vec<_>, String>>()?,
    );
    let facts = HookValue::map([
        (
            "scene_path",
            HookValue::str(stable_composition_reference(path, roots)?),
        ),
        ("missing_dependencies", missing_dependencies),
    ]);
    let result = hooks
        .invoke_with_context(INCOMPLETE_COMPOSITION_POLICY_HOOK, &[facts], context)
        .ok_or_else(|| "required Rhai policy is unavailable".to_owned())?
        .map_err(|error| stable_source_detail(&error.to_string(), roots))?;
    incomplete_composition_decision(&result)
        .map_err(|error| format!("malformed policy result: {error}"))
}

fn stable_composition_reference(
    reference: &str,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<String, String> {
    if lunco_assets_core::parse_twin_uri(reference).is_some() {
        stable_source_address(reference, roots)
    } else {
        Ok(stable_source_detail(reference, roots))
    }
}

/// Scene transition transaction: set when a scene load is dispatched, cleared
/// once the stage and its queued structural projections have drained. Async
/// mesh construction and other presentation work continue independently.
#[derive(Resource)]
pub struct SceneLoadInFlight {
    /// Identity of the lifecycle transaction that owns this asynchronous load.
    pub transition_id: lunco_core::SceneTransitionId,
    /// Asset-relative path of the in-flight scene.
    pub path: String,
    /// Stage asset id of the in-flight load. Only the matching explicit asset
    /// outcome may close this transaction.
    pub stage_id: bevy::asset::AssetId<UsdStageAsset>,
    /// Whether this load reads the stage asset again under the same handle. The
    /// cached stage is then the outgoing one and must not be projected.
    pub reloads_stage: bool,
}

/// The simulation's preparation of its scene, as a viewer reports it: the
/// scene being loaded, the USD projection and the missing data that hold the
/// simulation, and the first of the operations that hold it. Published by the World that loads the
/// scene; a presentation World reads its mirror, so the scene-loading notice
/// has one reader in every host.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct ScenePreparation {
    /// Asset-relative path of the scene load in flight.
    pub loading_path: Option<String>,
    /// Reason of the USD document projection (or authoring) hold.
    pub projection: Option<String>,
    /// Reason of the hold for the scene's declared data. The load in flight
    /// cannot end before that data is available.
    pub data: Option<String>,
    /// Reason of the first simulation-progress hold, not counting the one for
    /// the window's first frame.
    pub first_blocker: Option<String>,
    /// Number of those holds.
    pub blockers: usize,
}

fn publish_scene_preparation(
    in_flight: Option<Res<SceneLoadInFlight>>,
    progress: Option<Res<lunco_core_runtime::SimulationProgress>>,
    mut preparation: ResMut<ScenePreparation>,
) {
    use lunco_core_runtime::SimulationProgressOwner;
    let blocker = |owner| {
        progress
            .as_deref()?
            .blockers()
            .find(|blocker| blocker.key.owner == owner)
            .map(|blocker| blocker.reason.clone())
    };
    // The window waits for this preparation before it draws the first frame, so
    // the hold for that frame is not part of it.
    let mut preparing = progress
        .as_deref()
        .into_iter()
        .flat_map(|progress| progress.blockers())
        .filter(|blocker| blocker.key.owner != SimulationProgressOwner::ScenePresentation)
        .peekable();
    let next = ScenePreparation {
        loading_path: in_flight.as_deref().map(|load| load.path.clone()),
        projection: blocker(SimulationProgressOwner::UsdDocumentProjection)
            .or_else(|| blocker(SimulationProgressOwner::UsdDocumentAuthoring)),
        data: blocker(SimulationProgressOwner::SceneDatasets),
        first_blocker: preparing.peek().map(|blocker| blocker.reason.clone()),
        blockers: preparing.count(),
    };
    preparation.set_if_neq(next);
}

/// Authoritative terminal asset outcome for a mounted scene stage.
#[derive(Message, Debug, Clone)]
pub enum SceneStageAssetOutcome {
    Loaded {
        transition_id: lunco_core::SceneTransitionId,
        stage_id: bevy::asset::AssetId<UsdStageAsset>,
    },
    Failed {
        transition_id: lunco_core::SceneTransitionId,
        stage_id: bevy::asset::AssetId<UsdStageAsset>,
        error: String,
    },
}

#[derive(Resource, Default)]
struct PendingSceneStageOutcome {
    transition_id: Option<lunco_core::SceneTransitionId>,
    stage_id: Option<bevy::asset::AssetId<UsdStageAsset>>,
    outcome: Option<SceneStageAssetOutcome>,
    /// Late files this load was already built again for, so that a file which
    /// arrives but still cannot be read ends the wait instead of repeating it.
    rebuilt_for: std::collections::BTreeSet<String>,
}

/// Files that the loading scene had to leave out are now installed.
#[derive(Event, Debug, Clone)]
pub(crate) struct SceneSourcesArrived {
    pub id: lunco_core::SceneTransitionId,
    pub names: String,
}

/// Layers that `missing` names and that a declared dataset has delivered since:
/// the layer address with the dataset's name.
fn arrived_layers(
    missing: &[lunco_usd_compose::recipe::StageDependencyDiagnostic],
    registry: &lunco_assets_datasets::DatasetRegistry,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> std::collections::BTreeMap<String, String> {
    missing
        .iter()
        .filter_map(|missing| {
            // An address that belongs to no dataset stays with the composition policy.
            let entry = registry.declared_uri(&missing.dependency, roots).ok()??;
            entry
                .available()
                .then(|| (missing.dependency.clone(), entry.name.clone()))
        })
        .collect()
}

#[derive(bevy::ecs::system::SystemParam)]
struct SceneProjectionOutcomes<'w, 's> {
    failed: Query<
        'w,
        's,
        (
            Entity,
            &'static UsdPrimPath,
            &'static UsdSceneProjectionFailed,
        ),
    >,
    roots: Query<'w, 's, (), With<UsdSceneRoot>>,
    entities: lunco_usd_bevy_scene::SceneMembers<'w, 's>,
    previews: Query<'w, 's, (), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
}

fn publish_loaded_scene_stage_outcomes(
    mut events: MessageReader<AssetEvent<UsdStageAsset>>,
    in_flight: Option<Res<SceneLoadInFlight>>,
    mut outcomes: MessageWriter<SceneStageAssetOutcome>,
    coordinator: Res<SceneTransitionCoordinator>,
    asset_server: Option<Res<AssetServer>>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    mut commands: Commands,
) {
    let Some(in_flight) = in_flight else {
        events.read().for_each(drop);
        return;
    };
    for event in events.read() {
        if let AssetEvent::LoadedWithDependencies { id } = event
            && *id == in_flight.stage_id
        {
            if (in_flight.reloads_stage
                || matches!(
                    coordinator.active(),
                    Some(SceneTransition::RuntimeReset { .. })
                ))
                && let (Some(server), Some(backed)) = (asset_server.as_deref(), backed.as_deref())
                && let Some(path) = server.get_path(*id)
                && let Some((name, rel)) =
                    lunco_assets_core::split_twin_rel(&path.path().to_string_lossy())
                && let Some(doc) = backed.doc_for(name, rel)
                && let Some(generation) = backed.overlay_synced_generation(doc)
            {
                let stage_id = *id;
                let transition_id = in_flight.transition_id;
                commands.queue(move |world: &mut World| {
                    if !world
                        .get_resource::<SceneLoadInFlight>()
                        .is_some_and(|load| {
                            load.transition_id == transition_id && load.stage_id == stage_id
                        })
                    {
                        return;
                    }
                    let mut backed =
                        world.resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
                    backed.mark_applied(doc, stage_id, generation);
                    backed.mark_view_applied(doc, stage_id, generation);
                    crate::live_consume::queue_stage_projection(
                        world,
                        doc,
                        stage_id,
                        generation,
                        Vec::new(),
                    );
                });
            }
            outcomes.write(SceneStageAssetOutcome::Loaded {
                transition_id: in_flight.transition_id,
                stage_id: *id,
            });
        }
    }
}

fn publish_failed_scene_stage_outcomes(
    mut events: MessageReader<AssetLoadFailedEvent<UsdStageAsset>>,
    in_flight: Option<Res<SceneLoadInFlight>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut outcomes: MessageWriter<SceneStageAssetOutcome>,
) {
    let Some(in_flight) = in_flight else {
        events.read().for_each(drop);
        return;
    };
    for event in events.read() {
        if event.id == in_flight.stage_id {
            outcomes.write(SceneStageAssetOutcome::Failed {
                transition_id: in_flight.transition_id,
                stage_id: event.id,
                error: stable_source_detail(&event.error.to_string(), roots.as_deref()),
            });
        }
    }
}

/// Close the scene transaction from one explicit stage outcome.
fn record_scene_load_terminal_outcome(
    mut outcomes: MessageReader<SceneStageAssetOutcome>,
    hooks: Res<lunco_hooks::HookRegistry>,
    in_flight: Option<Res<SceneLoadInFlight>>,
    coordinator: Res<SceneTransitionCoordinator>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    stages: Option<Res<Assets<UsdStageAsset>>>,
    q_awaiting: Query<&UsdPrimPath, With<UsdSceneAwaitingStage>>,
    q_projecting: Query<&UsdPrimPath, With<UsdSceneProjectionQueued>>,
    projection: SceneProjectionOutcomes,
    q_lights: Query<&bevy::light::DirectionalLight>,
    scene_entities: SceneEntities,
    mut mount_state: Option<ResMut<lunco_core::SceneMountState>>,
    mut pending: ResMut<PendingSceneStageOutcome>,
    datasets: (
        Option<Res<lunco_assets_datasets::SceneDatasetRequirements>>,
        Option<Res<lunco_assets_datasets::DatasetRegistry>>,
        Option<Res<crate::scene_runtime::PendingSceneRestart>>,
    ),
    mut commands: Commands,
) {
    let Some(g) = in_flight else {
        outcomes.read().for_each(drop);
        *pending = PendingSceneStageOutcome::default();
        return;
    };
    if pending.transition_id != Some(g.transition_id) || pending.stage_id != Some(g.stage_id) {
        *pending = PendingSceneStageOutcome::default();
    }
    if let Some(matching) = outcomes
        .read()
        .filter(|outcome| match outcome {
            SceneStageAssetOutcome::Loaded {
                transition_id,
                stage_id,
            }
            | SceneStageAssetOutcome::Failed {
                transition_id,
                stage_id,
                ..
            } => *transition_id == g.transition_id && *stage_id == g.stage_id,
        })
        .last()
        .cloned()
    {
        pending.transition_id = Some(g.transition_id);
        pending.stage_id = Some(g.stage_id);
        pending.outcome = Some(matching);
    }
    let Some(outcome) = pending.outcome.clone() else {
        return;
    };
    let Some(transition) = coordinator.active().cloned() else {
        warn!("[scene] ignoring stage outcome without an active scene transaction");
        return;
    };
    let display_path = stable_source_address(&g.path, roots.as_deref())
        .unwrap_or_else(|_| "scene source unavailable".to_owned());
    if coordinator.active_id() != Some(g.transition_id) {
        warn!(
            "[scene] ignoring stale stage outcome for transaction {}",
            g.transition_id.get()
        );
        return;
    }
    if !matches!(
        &transition,
        SceneTransition::Load { .. }
            | SceneTransition::Restart { .. }
            | SceneTransition::RuntimeReset { .. }
    ) {
        let error = "scene load outcome arrived for a non-load transition".to_string();
        warn!("[scene] {error}");
        pending.outcome = None;
        commands.remove_resource::<SceneLoadInFlight>();
        commands.trigger(SceneTransitionFailed {
            id: g.transition_id,
            transition,
            kind: lunco_core::SceneTransitionFailureKind::Error,
            error,
        });
        return;
    }

    let projection_error = projection
        .failed
        .iter()
        .filter(|(entity, prim, _)| {
            prim.stage_handle.id() == g.stage_id
                && !lunco_usd_bevy_scene::is_preview_only(
                    *entity,
                    &scene_entities.parents,
                    &projection.previews,
                )
                && match lunco_usd_bevy_scene::scene_root_ancestor(
                    *entity,
                    &projection.roots,
                    &scene_entities.parents,
                    &projection.entities,
                ) {
                    Ok(Some(root)) => mount_state
                        .as_deref()
                        .is_none_or(|mount| mount.active_root() == Some(root)),
                    // Mounted prims such as cameras may leave the USD hierarchy.
                    Ok(None) | Err(_) => true,
                }
        })
        .min_by(|(_, left, left_error), (_, right, right_error)| {
            left.path
                .cmp(&right.path)
                .then_with(|| left_error.0.cmp(&right_error.0))
        })
        .map(|(_, prim, failure)| {
            format!("scene projection failed at `{}`: {}", prim.path, failure.0)
        });
    let terminal_error = match outcome {
        SceneStageAssetOutcome::Failed { error, .. } => Some(error),
        SceneStageAssetOutcome::Loaded { .. } => projection_error,
    };
    if let Some(error) = terminal_error {
        pending.outcome = None;
        if let Some(state) = mount_state.as_deref_mut() {
            state.begin_replacement();
        }
        clear_scene_entities(&mut commands, &scene_entities);
        commands.remove_resource::<SceneLoadInFlight>();
        commands.remove_resource::<FailedSceneLoad>();
        commands.trigger(SceneTransitionFailed {
            id: g.transition_id,
            transition,
            kind: lunco_core::SceneTransitionFailureKind::Error,
            error,
        });
        return;
    }

    let still_awaiting = q_awaiting
        .iter()
        .any(|prim| prim.stage_handle.id() == g.stage_id);
    let still_projecting = q_projecting
        .iter()
        .any(|prim| prim.stage_handle.id() == g.stage_id);
    if still_awaiting || still_projecting {
        return;
    }
    if datasets
        .2
        .as_deref()
        .is_some_and(|restart| restart.prepares(g.transition_id))
    {
        return;
    }

    if let (Some(requirements), Some(registry)) = (&datasets.0, &datasets.1) {
        let root = mount_state.as_deref().and_then(|mount| mount.active_root());
        // A missing dataset the presentation policy marks optional does not
        // hold the load; the scene runs degraded without it.
        if requirements.scene.is_none()
            || requirements.scene != root
            || !requirements.pending_scopes.is_empty()
            || requirements
                .required()
                .any(|id| registry.installed(id).is_none())
        {
            // Missing data can stay missing for as long as the user likes, so
            // this wait must not keep another scene from opening.
            if coordinator.replacement_pending() {
                pending.outcome = None;
                if let Some(state) = mount_state.as_deref_mut() {
                    state.begin_replacement();
                }
                clear_scene_entities(&mut commands, &scene_entities);
                commands.remove_resource::<SceneLoadInFlight>();
                commands.remove_resource::<FailedSceneLoad>();
                commands.trigger(SceneTransitionFailed {
                    id: g.transition_id,
                    transition,
                    kind: lunco_core::SceneTransitionFailureKind::Superseded,
                    error: format!(
                        "`{display_path}` was waiting for its data when another scene was requested"
                    ),
                });
            }
            return;
        }
    }

    let missing_dependencies = stages
        .as_deref()
        .and_then(|stages| stages.get(g.stage_id))
        .and_then(|stage| stage.recipe.as_deref())
        .map(|recipe| recipe.dependency_diagnostics.as_slice())
        .unwrap_or_default();
    if let Some(registry) = datasets.1.as_deref() {
        let arrived = arrived_layers(missing_dependencies, registry, roots.as_deref());
        if arrived
            .keys()
            .any(|layer| !pending.rebuilt_for.contains(layer))
        {
            let names: std::collections::BTreeSet<_> = arrived.values().cloned().collect();
            pending.rebuilt_for.extend(arrived.into_keys());
            pending.outcome = None;
            commands.trigger(SceneSourcesArrived {
                id: g.transition_id,
                names: names.into_iter().collect::<Vec<_>>().join(", "),
            });
            return;
        }
    }
    if !missing_dependencies.is_empty() {
        let admission_error = match evaluate_incomplete_composition_policy(
            &hooks,
            &g.path,
            missing_dependencies,
            &coordinator,
            roots.as_deref(),
        ) {
            Ok(IncompleteCompositionDecision::AllowPartial) => None,
            Ok(IncompleteCompositionDecision::RejectScene) => {
                let first_missing = missing_dependencies
                    .first()
                    .map(|diagnostic| {
                        stable_source_detail(&diagnostic.to_string(), roots.as_deref())
                    })
                    .unwrap_or_else(|| "no dependency details were supplied".to_owned());
                Some(format!(
                    "scene `{}` was rejected by the `{INCOMPLETE_COMPOSITION_POLICY_HOOK}` policy with {} unresolved USD composition dependencies; first: {first_missing}",
                    display_path,
                    missing_dependencies.len()
                ))
            }
            Err(policy_error) => Some(format!(
                "scene `{}` could not be admitted because `{INCOMPLETE_COMPOSITION_POLICY_HOOK}` failed: {policy_error}",
                display_path
            )),
        };
        if let Some(error) = admission_error {
            warn!("[scene] {error}");
            if let Some(state) = mount_state.as_deref_mut() {
                state.begin_replacement();
            }
            clear_scene_entities(&mut commands, &scene_entities);
            pending.outcome = None;
            commands.remove_resource::<SceneLoadInFlight>();
            commands.remove_resource::<FailedSceneLoad>();
            commands.trigger(SceneTransitionFailed {
                id: g.transition_id,
                transition,
                kind: lunco_core::SceneTransitionFailureKind::Error,
                error,
            });
            return;
        }
    }

    if q_lights.is_empty() {
        error!(
            "[scene] `{}` finished loading with no DirectionalLight — author a \\
             UsdLux DistantLight or a celestial site anchor",
            display_path
        );
    }
    pending.outcome = None;
    commands.remove_resource::<SceneLoadInFlight>();
    commands.remove_resource::<FailedSceneLoad>();
    commands.trigger(SceneTransitionCompleted {
        id: g.transition_id,
        transition,
    });
}

/// Install the generic stage-outcome and transition-dispatch machinery.
pub(crate) fn install_scene_lifecycle(app: &mut App) {
    app.add_message::<AssetEvent<UsdStageAsset>>()
        .add_message::<AssetLoadFailedEvent<UsdStageAsset>>()
        .add_message::<SceneStageAssetOutcome>()
        .init_resource::<PendingSceneStageOutcome>()
        .add_systems(
            Update,
            (
                publish_loaded_scene_stage_outcomes
                    .after(lunco_usd_bevy_scene::UsdSceneSyncSet)
                    .run_if(on_message::<AssetEvent<UsdStageAsset>>),
                publish_failed_scene_stage_outcomes
                    .run_if(on_message::<AssetLoadFailedEvent<UsdStageAsset>>),
            ),
        )
        .add_systems(
            First,
            (
                dispatch_admitted_scene_transition.run_if(has_admitted_scene_transition),
                ApplyDeferred,
            )
                .chain(),
        )
        .init_resource::<ScenePreparation>()
        .add_systems(
            Last,
            (
                record_scene_load_terminal_outcome,
                publish_scene_preparation,
            )
                .chain(),
        );
}

/// Reload (or load) a USD scene at runtime via the API.
///
/// `curl … {"type":"ExecuteCommand","command":"LoadScene","params":{"path":"lunco://scenes/luncosim/sandbox_scene.usda"}}`
///
/// - `path`: root-qualified USD address (`lunco://…` or `twin://…`).
/// - `root_prim`: optional override for the SDF path of the prim to
///   spawn. Empty (default) reads the stage's `defaultPrim` metadata;
///   if absent, the scene load fails visibly; a whole-stage `/` mount is not a
///   valid scene root.
///
/// Despawns every existing entity carrying `UsdPrimPath` plus every
/// `SimConnection` (cosim wires are scene-derived in current code), then
/// reloads the asset from disk and spawns a fresh root entity. Existing
/// pipelines (`sync_usd_visuals`, `process_usd_cosim_prims`, the
/// avian/sim translators) take it from there. The canonical `WorldGrid`
/// is used as the parent — i.e. the `BigSpace` host stays put across
/// reloads. Invalid world-shell topology is reported rather than repaired
/// or resolved by entity order.
///
/// Cleans up worker-side state too: sends `ModelicaCommand::Despawn`
/// for every entity carrying a `ModelicaModel` (the Modelica worker
/// drops its `steppers` / `cached_models` entries). Scene-owned
/// Rhai documents are stopped and closed by the shared `SceneTeardown` owner;
/// independent API/editor documents remain open until their explicit close.
/// Without these ownership boundaries, repeated reloads accumulate stale
/// workers or make an unrelated interactive document disappear.
#[Command(default, simulation)]
pub struct LoadScene {
    /// Root-qualified USD address (`lunco://…` or stable
    /// `twin://<source-identity>/…`). Internal mount authorities are rejected;
    /// filesystem paths are opened through `OpenFile`.
    pub path: String,
    /// Optional override for the prim to spawn. Empty (default) reads
    /// `defaultPrim` from the stage's metadata header. A missing `defaultPrim`
    /// is a visible scene-load error; the runtime never mounts `/`.
    pub root_prim: String,
}

// The `LoadScene` OBSERVER lives in `lunco-usd-bevy-runtime`
// (`commands.rs::on_load_scene`), not here: mounting a scene has to resolve the
// requested path to its DOCUMENT first (a doc-backed scene must mount its
// composed `base ⊕ runtime`, never the base file), and the document registry
// lives one layer up. This crate owns the mount MECHANICS the observer drives —
// [`scene::validate_scene_address`], [`scene::resolve_root_prim`],
// [`scene::clear_scene_entities`], [`scene::spawn_scene_root_world`],
// [`SceneLoadInFlight`] — as its public mount API.

/// Reload the active scene from its authoritative source.
///
/// This operation keeps the active Twin and mount authority. A file-backed Twin
/// document is read and parsed before teardown; a rejected source refresh leaves
/// the current scene mounted. On success, the stage asset is force-reloaded and
/// the same root prim is projected again. Use [`ResetSceneRuntime`] to restart
/// scene-owned runtime state from the already mounted stage without reading disk.
#[Command(default, simulation)]
pub struct RestartScene {
    /// Discard the active file document's authored and runtime layers before
    /// remounting. Callers must obtain explicit user consent first.
    pub reset_document: bool,
}

#[on_command(RestartScene)]
fn on_restart_scene(
    trigger: On<RestartScene>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
) {
    match coordinator.admit(SceneTransitionRequest::restart(
        trigger.event().reset_document,
    )) {
        SceneTransitionAdmission::AlreadyActive => {
            info!("[restart-scene] restart is already in progress — no-op");
        }
        SceneTransitionAdmission::Queued => {
            info!("[restart-scene] queued behind the active scene transaction");
        }
        SceneTransitionAdmission::Admitted => {
            info!("[restart-scene] admitted for the next scene lifecycle phase");
        }
    }
}

pub(crate) fn execute_admitted_runtime_reset(
    trigger: On<SceneTransitionAdmitted>,
    asset_server: Res<AssetServer>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
    mut commands: Commands,
    q_scene_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    scene: SceneEntities,
    mut mount_state: Option<ResMut<lunco_core::SceneMountState>>,
) {
    if trigger.event().request != SceneTransitionRequest::RuntimeReset {
        return;
    }

    let active_root = mount_state
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
        .and_then(|root| q_scene_roots.get(root).ok());
    let Some(prim) = active_root else {
        coordinator.finish_noop();
        lunco_core::trigger_runtime_error(
            &mut commands,
            "scene-runtime-reset-no-active-scene",
            "ResetSceneRuntime requires a committed active scene",
        );
        return;
    };
    let stage_handle = prim.stage_handle.clone();
    let asset_path = match asset_server.get_path(stage_handle.id()) {
        Some(path) => match stable_source_address(&path.to_string(), roots.as_deref()) {
            Ok(path) => path,
            Err(error) => {
                coordinator.finish_noop();
                lunco_core::trigger_runtime_error(
                    &mut commands,
                    "scene-runtime-reset-source-unavailable",
                    error,
                );
                return;
            }
        },
        None => format!("memory-stage:{:?}", stage_handle.id()),
    };
    let root_prim = prim.path.clone();
    let stage_id = stage_handle.id();
    let transition = SceneTransition::RuntimeReset {
        path: asset_path.clone(),
        root_prim: root_prim.clone(),
    };
    let transition_id = coordinator.start(transition.clone());
    if let Some(state) = mount_state.as_deref_mut() {
        state.begin_replacement();
    }
    commands.remove_resource::<SceneLoadInFlight>();
    commands.remove_resource::<FailedSceneLoad>();
    commands.insert_resource(SceneLoadInFlight {
        transition_id,
        path: asset_path.clone(),
        stage_id: stage_handle.id(),
        reloads_stage: false,
    });
    commands.trigger(lunco_core::SceneTransitionStarted {
        id: transition_id,
        transition: transition.clone(),
    });
    clear_scene_entities(&mut commands, &scene);
    commands.queue(move |world: &mut World| {
        spawn_scene_root_with_stage(world, &asset_path, &root_prim, stage_handle);
        world
            .resource_mut::<lunco_usd_bevy_twin::TwinProjectionWake>()
            .wake();
        world.write_message(SceneStageAssetOutcome::Loaded {
            transition_id,
            stage_id,
        });
    });
}

/// Clear the active scene — despawn every USD prim entity + cosim wire
/// and free the worker-side Modelica steppers / Python script docs they
/// referenced, leaving an empty viewport.
///
/// Fired when a Twin / folder opens with nothing to show — no
/// `[usd] default_scene`, or a plain folder with no USD content — so the
/// viewport reflects the newly opened folder instead of keeping the
/// previously loaded scene. (`LoadScene` does this same clear *before*
/// loading its new scene.) Also useful standalone over the API / MCP as
/// a "clear the world" verb.
#[Command(default, simulation)]
pub struct ClearScene {}

#[on_command(ClearScene)]
fn on_clear_scene(
    _trigger: On<ClearScene>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
    mut backed: Option<ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
) -> Result<Ack, String> {
    if let Some(backed) = backed.as_deref_mut() {
        backed.discard_waiting_start_values(None)?;
    }
    match coordinator.admit(SceneTransitionRequest::clear()) {
        SceneTransitionAdmission::AlreadyActive => {
            info!("[clear-scene] clear is already in progress — no-op");
        }
        SceneTransitionAdmission::Queued => {
            info!("[clear-scene] queued behind the active scene transaction");
        }
        SceneTransitionAdmission::Admitted => {
            info!("[clear-scene] admitted for the next scene lifecycle phase");
        }
    }
    Ok(Ack::new(OpId::new()))
}

pub(crate) fn execute_admitted_clear_scene(
    trigger: On<SceneTransitionAdmitted>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
    mut commands: Commands,
    scene: SceneEntities,
    mut mount_state: Option<ResMut<lunco_core::SceneMountState>>,
    mut backed: Option<ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
) {
    if trigger.event().request != SceneTransitionRequest::Clear {
        return;
    }
    if let Some(Err(error)) = backed.as_deref_mut().map(|backed| backed.begin_scene(None)) {
        lunco_core::trigger_runtime_error(&mut commands, "scene-start-values-retirement", error);
    }

    info!("[clear-scene] clearing viewport");
    let transition = SceneTransition::Clear;
    let transition_id = coordinator.start(transition.clone());
    if let Some(state) = mount_state.as_deref_mut() {
        state.begin_replacement();
    }
    commands.trigger(lunco_core::SceneTransitionStarted {
        id: transition_id,
        transition: transition.clone(),
    });
    // A clear invalidates a stage load that may still be waiting on an asset.
    // Without removing this identity, a late outcome from the outgoing stage
    // can close or assert against the replacement transaction.
    commands.remove_resource::<SceneLoadInFlight>();
    commands.remove_resource::<lunco_usd_bevy_scene::FailedSceneLoad>();
    clear_scene_entities(&mut commands, &scene);
    commands.queue(move |world: &mut World| {
        world.trigger(SceneTransitionCompleted {
            id: transition_id,
            transition,
        });
    });
}

/// Route dependency-light scene requests to the typed command that owns each
/// transition. Every caller enters the same transaction
/// coordinator as the public command/API surface.
pub(crate) fn on_scene_transition_intent(
    trigger: On<SceneTransitionIntent>,
    mut commands: Commands,
) {
    match &trigger.event().request {
        SceneTransitionRequest::Load { path, root_prim } => {
            commands.trigger(LoadScene {
                path: path.clone(),
                root_prim: root_prim.clone(),
            });
        }
        SceneTransitionRequest::Clear => commands.trigger(ClearScene {}),
        SceneTransitionRequest::Restart { reset_document } => {
            commands.trigger(RestartScene {
                reset_document: *reset_document,
            });
        }
        SceneTransitionRequest::RuntimeReset => commands.trigger(ResetSceneRuntime {}),
    }
}

pub(crate) fn dispatch_admitted_scene_transition(
    mut coordinator: ResMut<SceneTransitionCoordinator>,
    mut commands: Commands,
) {
    let Some(request) = coordinator.take_admitted() else {
        return;
    };
    commands.trigger(SceneTransitionAdmitted { request });
}

pub(crate) fn has_admitted_scene_transition(coordinator: Res<SceneTransitionCoordinator>) -> bool {
    coordinator.has_admitted()
}

pub(crate) fn on_scene_transition_completed(
    trigger: On<SceneTransitionCompleted>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
    mut commands: Commands,
) {
    let id = trigger.event().id;
    if coordinator.complete(id) {
        commands.trigger(lunco_core::SceneTransitionCommitted { id });
    } else {
        warn!("[scene] ignoring stale completed transition {}", id.get());
    }
}

/// The stable source subject of a scene transition. Mount-local Twin
/// authorities become their source identity; an unresolvable Twin address is
/// reported generically rather than leaking the authority.
pub fn stable_scene_transition_subject(
    transition: &SceneTransition,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> String {
    let internal_subject = match transition {
        SceneTransition::Load { path, .. }
        | SceneTransition::Restart { path, .. }
        | SceneTransition::RuntimeReset { path, .. } => path.clone(),
        transition => format!("{transition:?}"),
    };
    lunco_assets_core::asset_path::source_uri_for_address(&internal_subject, roots).unwrap_or_else(
        |_| {
            if lunco_assets_core::parse_twin_uri(&internal_subject).is_some() {
                "Twin scene".to_owned()
            } else {
                internal_subject
            }
        },
    )
}

/// The stable `(subject, detail)` of a failed scene transition, exactly as the
/// `scene-load-failed` runtime fault reports it. Consumers that match failures
/// against authored addresses use this instead of the mount-local raw event.
pub fn stable_scene_transition_failure(
    transition: &SceneTransition,
    error: &str,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> (String, String) {
    let subject = stable_scene_transition_subject(transition, roots);
    (subject, stable_source_detail(error, roots))
}

pub(crate) fn on_scene_transition_failed(
    trigger: On<SceneTransitionFailed>,
    mut coordinator: ResMut<SceneTransitionCoordinator>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut commands: Commands,
) {
    if coordinator.fail(trigger.event().id) {
        let event = trigger.event();
        let roots = roots.as_deref();
        if event.kind != lunco_core::SceneTransitionFailureKind::Error {
            info!(
                "[scene] transition {} withdrawn: {}",
                event.id.get(),
                event.error
            );
            return;
        }
        let (subject, detail) =
            stable_scene_transition_failure(&event.transition, &event.error, roots);
        faults.raise("scene-load-failed", None, &subject, &detail);
        lunco_core::trigger_runtime_error(
            &mut commands,
            "scene-load-failed",
            format!("Could not load `{subject}`: {detail}"),
        );
        warn!(
            "[scene] transition {} failed: {}",
            trigger.event().id.get(),
            stable_source_detail(&trigger.event().error, roots)
        );
    } else {
        warn!(
            "[scene] ignoring stale failed transition {}",
            trigger.event().id.get()
        );
    }
}

/// Despawn the current scene's USD entities, synthesized physics entities, and
/// cosim wires.
///
/// The shared SceneTeardown schedule runs first. Its subsystem owners stop
/// scenario runtimes, retire Avian graph membership, and reset scene-derived
/// resources while the outgoing entities still exist. The deferred despawns
/// below then reclaim every entity under the same ownership boundary.
///
/// Commands touching this query use fallible forms because several teardown
/// owners may have already reclaimed a target in the same transaction.
/// The scene-owned entities a teardown touches, bundled as one `SystemParam`.
///
/// Every scene-lifecycle observer — `LoadScene` (in `lunco-usd-bevy-runtime`),
/// `ClearScene`, `RestartScene` — needs exactly this set. Bundling keeps the
/// mount API honest: callers drive a teardown without naming the grid, origin,
/// USD, physics, or co-simulation entities that the runtime owns.
#[derive(bevy::ecs::system::SystemParam)]
pub struct SceneEntities<'w, 's> {
    grid: Query<'w, 's, (Entity, &'static Children), With<WorldGrid>>,
    origin: Query<'w, 's, Entity, With<OriginAnchor>>,
    /// Every active scene root identifies the USD stage whose generated prims
    /// belong to that scene.  A camera mount is allowed to move a prim directly
    /// under the persistent grid, so hierarchy alone is not sufficient to find
    /// all of these on teardown.
    scene_roots: Query<'w, 's, &'static UsdPrimPath, With<UsdSceneRoot>>,
    prims: Res<'w, lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    parents: Query<'w, 's, &'static ChildOf>,
    wires: Query<'w, 's, Entity, With<SimConnection>>,
    /// Physics-created joint entities and world-anchor bodies have no USD prim
    /// path, so their explicit scene-ownership marker is the authoritative
    /// reclamation key.
    physics_owned: Query<'w, 's, Entity, With<ScenePhysicsOwned>>,
}

pub fn clear_scene_entities(commands: &mut Commands, scene: &SceneEntities) {
    // The shared owner drains domain shutdown, entity-removal observers, and
    // resource resets before the replacement can publish any state.
    let mut retired_entities = Vec::new();

    let (q_grid, q_origin, q_scene_roots, q_prims, q_wires, q_physics_owned) = (
        &scene.grid,
        &scene.origin,
        &scene.scene_roots,
        &scene.prims,
        &scene.wires,
        &scene.physics_owned,
    );
    let mut despawned = 0usize;

    // Despawn all children of the WorldGrid (recursively), except the persistent OriginAnchor
    let grid_entity = q_grid.single().ok().map(|(entity, _)| entity);
    if let Ok((_, children)) = q_grid.single() {
        for child in children.iter() {
            if !q_origin.contains(child) {
                retired_entities.push(child);
                despawned += 1;
            }
        }
    }

    // Some scene-owned prims intentionally leave their authored hierarchy. In
    // particular, `resolve_camera_mounts` moves a mounted USD camera directly
    // beneath the grid so it can host the floating origin at full precision.
    // It therefore survives a root-only clear and keeps rendering alongside the
    // next scene's avatar.  Reclaim every prim from an active scene-root stage
    // as a second, stage-scoped ownership sweep. Preview stages are not
    // `UsdSceneRoot`s, so editor previews remain outside this lifecycle.
    let active_stage_ids: std::collections::HashSet<_> = q_scene_roots
        .iter()
        .map(|root| root.stage_handle.id())
        .collect();
    let mut stage_prim_despawns = 0usize;
    let stage_prims = active_stage_ids
        .iter()
        .flat_map(|stage| q_prims.stage_prims(*stage));
    for (_, entity) in stage_prims {
        let already_covered_by_grid = grid_entity.is_some_and(|grid| {
            let mut current = entity;
            for _ in 0..1024 {
                if current == grid {
                    return true;
                }
                let Ok(parent) = scene.parents.get(current) else {
                    return false;
                };
                current = parent.parent();
            }
            false
        });
        if !already_covered_by_grid {
            retired_entities.push(entity);
            stage_prim_despawns += 1;
        }
    }

    // Despawn any root-level derived connection wires (which are spawned as root entities)
    for e in q_wires.iter() {
        retired_entities.push(e);
        despawned += 1;
    }

    for e in q_physics_owned.iter() {
        retired_entities.push(e);
        despawned += 1;
    }
    info!(
        "[scene] cleanup: {despawned} grid children and {stage_prim_despawns} stage prims queued for despawn"
    );
    commands.queue(move |world: &mut World| {
        lunco_core::run_scene_teardown_with_entities(world, retired_entities);
    });
}

/// Despawn a single USD prim **subtree** (one runtime prim and its descendants).
///
/// Under Bevy 0.19's relationship system, despawning the root entity recursively
/// despawns all descendants. Component removal triggers (`On<Remove<T>>`) fire automatically,
/// freeing any worker-side state (such as Modelica steppers or Python script documents)
/// via the reactive observers registered in `lunco-modelica-core` and `lunco-scripting`.
pub fn despawn_usd_subtree(world: &mut World, root: Entity) {
    let _span = bevy::log::info_span!("usd_live_subtree_despawn", root = ?root).entered();
    if let Ok(em) = world.get_entity_mut(root) {
        em.despawn();
        debug!("[scene] incremental despawn: entity {:?}", root);
    }
}

/// Spawn one new USD child prim into a live scene, mirroring the child branch of
/// the visual projector's per-prim analogue of a full scene-root mount, used
/// by the USD command runtime's E2 incremental-spawn path
/// when a `Resync` reports a prim added to the composed document.
///
/// The caller resolves the live parent from the canonical stage identity and
/// passes that entity through. This keeps the constructor scoped to the
/// authoritative USD hierarchy instead of making a second world-wide path
/// lookup (which cannot distinguish separate mounts of the same stage).
/// It spawns the stub child for `path` under the already-resolved
/// `parent_entity`, with a pre-read transform `tf`, inheriting grid-anchoring +
/// instance membership from that parent. The `on_usd_prim_added` observer then
/// builds the subtree from the canonical stage.
///
/// The live-stage projection bridge resolves the parent and checks the changed
/// path before calling this function. Passing the entity is intentional: the
/// parent hierarchy is the identity boundary, so this low-level constructor
/// neither resolves a parent by path nor scans the world for an existing child.
/// The stage itself cannot be held across the spawn because it aliases the
/// world; the observer reads it afresh from `CanonicalStages`.
pub fn spawn_usd_child_under_parent(
    world: &mut World,
    parent_entity: Entity,
    path: &str,
    tf: Transform,
) -> Option<Entity> {
    let _spawn_span =
        bevy::log::info_span!("scene_runtime_spawn_commit", prim_path = %path).entered();
    let stage_handle = world
        .get::<UsdPrimPath>(parent_entity)?
        .stage_handle
        .clone();
    let parent_path = world.get::<UsdPrimPath>(parent_entity)?.path.clone();
    let (parent_prefix, _) = path.rsplit_once('/')?;
    let expected_parent_path = if parent_prefix.is_empty() {
        "/"
    } else {
        parent_prefix
    };
    if parent_path != expected_parent_path {
        warn!(
            "[usd-cosim] incremental spawn rejected for {path}: resolved parent is {parent_path}, expected {expected_parent_path}"
        );
        return None;
    }

    // Inherit grid-anchoring + instance membership from the parent exactly as
    // `instantiate_usd_prim` derives them for its children.
    let parent_member = world.get::<UsdInstanceMember>(parent_entity).cloned();
    let parent_is_root = world.get::<UsdInstanceRoot>(parent_entity).is_some();
    let member = parent_member.or_else(|| {
        parent_is_root.then(|| UsdInstanceMember {
            root: parent_entity,
            root_path: parent_path.to_string(),
        })
    });

    let base = (
        Name::new(path.to_string()),
        UsdPrimPath {
            stage_handle,
            path: path.to_string(),
        },
        tf,
        GlobalTransform::default(),
        Visibility::Visible,
        InheritedVisibility::VISIBLE,
        ViewVisibility::default(),
    );
    // Match the initial USD projection's BigSpace contract. A child directly
    // below a Grid stores its authored position as `(CellCoord, Transform)`;
    // a child below a grid-direct USD prim is a low-precision render root and
    // must carry `LowPrecisionRoot` so BigSpace propagates the parent's
    // high-precision transform into its visual subtree. Runtime additions use
    // this same boundary as initial scene materialisation.
    let parent_is_grid = world.get::<Grid>(parent_entity).is_some();
    let parent_is_high_precision = parent_is_grid
        || world
            .get::<big_space::prelude::CellCoord>(parent_entity)
            .is_some();
    let child_is_low_precision_root = parent_is_high_precision && !parent_is_grid;
    let entity = match member {
        Some(m) if parent_is_grid => world
            .spawn((base, ChildOf(parent_entity), m, CellCoord::default()))
            .id(),
        Some(m) => world.spawn((base, ChildOf(parent_entity), m)).id(),
        None if parent_is_grid => world
            .spawn((base, ChildOf(parent_entity), CellCoord::default()))
            .id(),
        None => world.spawn((base, ChildOf(parent_entity))).id(),
    };
    if child_is_low_precision_root {
        world
            .entity_mut(entity)
            .insert(big_space::grid::propagation::LowPrecisionRoot);
    }
    debug!("[scene] incremental spawn: `{}` (entity {})", path, entity);
    Some(entity)
}

/// Validate a scene's address before it enters the shared scene lifecycle.
/// `LoadScene` accepts only the two registered, root-qualified asset schemes:
/// `lunco://` for the shipped library and `twin://` for an opened Twin.
/// Filesystem paths belong to `OpenFile` / startup root discovery and must not
/// be reinterpreted here.
pub fn validate_scene_address(path_in: &str) -> Result<String, String> {
    let valid_lunco = lunco_assets_core::parse_lunco_uri(path_in)
        .is_some_and(lunco_assets_path::is_safe_relative_path);
    let valid_twin = lunco_assets_core::parse_twin_uri(path_in).is_some_and(|(name, rel)| {
        !name.is_empty() && lunco_assets_path::is_safe_relative_path(rel)
    });
    if valid_lunco || valid_twin {
        lunco_assets_core::asset_path::load_asset_path(path_in, None, None, None)
            .map_err(|error| format!("invalid scene address `{path_in}`: {error}"))?;
        return Ok(path_in.to_string());
    }

    Err(format!(
        "[scene] `{path_in}` is not a root-qualified scene address — LoadScene takes \
         `lunco://…` or `twin://…`. Use OpenFile for a filesystem path."
    ))
}

/// Spawn a USD scene root directly under the canonical `WorldGrid` entity.
///
/// Shared by `LoadScene` (after its clear step) and `OpenFile` (additive
/// import). Blender-style no-op when the same `(asset, root_prim)` is
/// already mounted. Returns the spawned entity, or `None` on no-op /
/// missing or invalid `WorldGrid`.
pub fn spawn_scene_root_world(
    world: &mut World,
    path_in: &str,
    root_prim_in: &str,
) -> Option<Entity> {
    let address = match validate_scene_address(path_in) {
        Ok(path) => path,
        Err(error) => {
            warn!("{error}");
            return None;
        }
    };
    let asset_path =
        match lunco_assets_core::asset_path::load_asset_path(&address, None, None, None) {
            Ok(path) => path,
            Err(error) => {
                warn!("invalid USD scene address `{address}`: {error}");
                return None;
            }
        };
    // File-backed source: the AssetServer reads + composes the on-disk
    // stage. The USD command runtime's E1 projection takes the other door
    // ([`spawn_scene_root_with_stage`]) to mount a document's *composed*
    // (base ⊕ runtime) stage instead.
    let handle = world
        .resource::<AssetServer>()
        .load::<UsdStageAsset>(asset_path);
    spawn_scene_root_with_stage(world, &address, root_prim_in, handle)
}

/// The mounted scene root — the entity a scene's whole prim subtree hangs from.
///
/// It is the only entity that knows **both** halves of "where does a scene-level
/// edit go?": its [`UsdPrimPath::stage_handle`] resolves to the editable document
/// (via `lunco_usd_bevy_twin::scene_document_for`), and its
/// [`UsdPrimPath::path`] is the *mounted root prim* — `/SandboxScene`, `/World`,
/// `/HdriTest`, whatever this scene's `defaultPrim` happens to be.
///
/// Before this marker existed, a command that wanted to author a new top-level
/// prim had to guess at both (count the document registry; hardcode `/World`) —
/// and a hardcoded `/World` authors under a parent that does not exist in a scene
/// rooted at `/SandboxScene`, so the prim composes into the layer and is then
/// never mounted. The scene root is the answer to both questions; ask it.
///
/// The preview viewport (`lunco_usd_viewport_ui`) mounts its own private root
/// the same way, so consumers that must act on the *running* scene should scope
/// their query rather than assume a single one exists.
/// Spawn a USD scene root from an **already-built** stage handle.
///
/// The handle-supplying sibling of [`spawn_scene_root_world`]: instead of
/// loading the stage from disk via the `AssetServer`, the caller hands in a
/// `Handle<UsdStageAsset>` it built itself. This is the seam E1 uses — lunco-usd-bevy-runtime
/// passes a handle holding a [`UsdDocument`](lunco_usd_document::document::UsdDocument)'s
/// *composed* (`base ⊕ runtime`) stage, so the live world projects the editable
/// document (with its persisted runtime spawns/moves) rather than the raw file.
///
/// `label` names the root (`Scene:{label}`) and feeds `defaultPrim` resolution;
/// `root_prim_in` empty defers the mount path to the stage's `defaultPrim`
/// (see [`resolve_root_prim`]). Missing `defaultPrim` is a terminal scene
/// error. Blender-style no-op when the same
/// `(handle, root_prim)` is already mounted. Returns the spawned entity, or
/// `None` on no-op.
pub fn spawn_scene_root_with_stage(
    world: &mut World,
    label: &str,
    root_prim_in: &str,
    handle: Handle<UsdStageAsset>,
) -> Option<Entity> {
    let asset_path = label.to_string();
    let display_label =
        stable_source_address(label, world.get_resource::<lunco_assets_core::TwinRoots>())
            .unwrap_or_else(|_| {
                if lunco_assets_core::parse_twin_uri(label).is_some() {
                    "Twin scene".to_owned()
                } else if label.starts_with("memory-stage:") {
                    "In-memory scene".to_owned()
                } else {
                    label.to_owned()
                }
            });
    let root_prim = resolve_root_prim(&asset_path, root_prim_in);
    let new_id = handle.id();

    {
        let mut q = world.query_filtered::<&UsdPrimPath, With<UsdSceneRoot>>();
        if q.iter(world)
            .any(|upp| upp.stage_handle.id() == new_id && upp.path == root_prim)
        {
            info!(
                "[scene] `{}` @ `{}` already loaded — no-op",
                display_label, root_prim
            );
            return None;
        }
    }

    // Mount under the canonical world grid. `ensure_world_root` is create-or-get:
    // it builds the persistent shell (root + WorldGrid + persistent OriginAnchor)
    // the first scene load and returns the same grid on every reload — so the root
    // is never duplicated and never absent. Replaces the old "first `Grid` found"
    // heuristic, which was ambiguous once celestial / preview grids also existed.
    let grid = lunco_spatial::ensure_world_root(world);
    // Scene mounting owns the physics-frame binding. The canonical WorldGrid
    // is the scene frame; WorldRoot is only the persistent BigSpace shell and
    // must never become an implicit Avian frame.
    world.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));

    // The scene root is the frame for its top-level USD prims as well as the
    // scene identity. Making it a nested Grid lets each top-level physical or
    // visual prim carry its own CellCoord, so a vehicle can cross a cell while
    // preserving the authored USD parentage and the same identity path.
    // Descendants remain plain children of their prim and use the low-precision
    // propagation path below that high-precision prim.
    // Register the mount before inserting `UsdPrimPath`. Adding that component
    // synchronously triggers the USD projection observer, which queues child
    // entities behind the scene-ownership fence. If the path were part of this
    // initial bundle, the observer could run before this root entered
    // `SceneMountState` and every queued child would be rejected as stale.
    //
    // The spatial components still land atomically with the root itself:
    // `ChildOf(grid)` + `CellCoord` + `Transform` are the same contract as
    // `migrate_to_grid`, avoiding the observer race that mis-tagged rover
    // chassis as `RigidBody::Static`.
    let scene_grid = world
        .get::<Grid>(grid)
        .cloned()
        .expect("ensure_world_root returned an entity without its Grid");
    let primary = world
        .get_resource::<SceneLoadInFlight>()
        .is_some_and(|load| load.stage_id == new_id && load.path == asset_path);
    let root = world
        .spawn((
            Name::new(format!("Scene:{display_label}")),
            UsdSceneRoot,
            scene_grid,
            Transform::default(),
            GlobalTransform::default(),
            Visibility::Visible,
            InheritedVisibility::default(),
            ViewVisibility::default(),
            CellCoord::default(),
            lunco_spatial::GridAnchor,
            ChildOf(grid),
        ))
        .id();
    if let Some(mut state) = world.get_resource_mut::<lunco_core::SceneMountState>() {
        state.register_root(root, primary);
    }
    // A reload reuses the asset handle while its fresh prepared stage loads.
    // Park the root before its Add observer sees the still-cached old asset;
    // LoadedWithDependencies admits projection of the replacement revision.
    let awaiting_reload = primary
        && world
            .get_resource::<SceneLoadInFlight>()
            .is_some_and(|load| load.reloads_stage)
        && world
            .get_resource::<AssetServer>()
            .and_then(|server| server.get_path(new_id))
            .is_some();
    if awaiting_reload {
        world.entity_mut(root).insert(UsdSceneAwaitingStage);
    }
    world.entity_mut(root).insert(UsdPrimPath {
        stage_handle: handle,
        path: root_prim.clone(),
    });
    info!(
        "[scene] spawned `{}` @ `{}` (entity {})",
        display_label, root_prim, root
    );
    Some(root)
}

/// Resolve the SDF mount path for a scene load.
///
/// Priority:
/// 1. explicit `override_in` (non-empty caller-supplied path) wins.
/// 2. otherwise return the empty *deferred-resolution sentinel* — the
///    scene-root entity is spawned with an empty path, and
///    visual projection resolves it from the
///    stage's `defaultPrim` metadata once the asset has parsed
///    (a missing `defaultPrim` is a terminal scene error).
///
/// The defaultPrim lookup is deliberately deferred rather than read
/// here: this runs synchronously at command time, before the stage
/// asset finishes loading. It is resolved from the parsed canonical `StageView`
/// at instantiate time instead — correct on both native and web, and
/// yielding the defaultPrim subtree rather than a whole-stage `/` mount.
///
/// Per USD spec, `defaultPrim` is only required for files that will be
/// *referenced* by other USD files (composition arcs need a target
/// prim). Opening a stage directly works fine without it.
pub fn resolve_root_prim(_asset_path: &str, override_in: &str) -> String {
    if !override_in.is_empty() {
        return override_in.to_string();
    }
    // Deferred sentinel — resolved against the parsed stage downstream.
    String::new()
}

register_commands!(on_clear_scene, on_restart_scene, on_reset_scene_runtime,);

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_core::{
        RuntimeClock, RuntimeCycle, RuntimePhase, RuntimeScope, SceneTransition,
        SceneTransitionAdmission, SceneTransitionAdmitted, SceneTransitionCompleted,
        SceneTransitionCoordinator, SceneTransitionRequest,
    };
    use lunco_usd_bevy_scene::UsdSceneGeometryPending;

    #[derive(Resource, Default)]
    struct CompletedTransitions(Vec<SceneTransition>);

    #[derive(Resource, Default)]
    struct FailedTransitions(Vec<String>);

    /// The window draws once the preparation is over and the simulation waits
    /// for that frame: counting that wait as preparation stops both for good.
    #[test]
    fn the_wait_for_the_first_frame_is_not_preparation() {
        use lunco_core_runtime::{SimulationProgress, SimulationProgressKey};
        let mut scenes = SceneTransitionCoordinator::default();
        let id = scenes.start(SceneTransition::Clear);
        let mut progress = SimulationProgress::default();
        progress.acquire(SimulationProgressKey::scene_presentation(id), "first frame");
        let mut app = App::new();
        app.insert_resource(progress)
            .init_resource::<ScenePreparation>()
            .add_systems(Update, publish_scene_preparation);
        app.update();
        assert_eq!(
            *app.world().resource::<ScenePreparation>(),
            ScenePreparation::default()
        );

        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .acquire(SimulationProgressKey::scene_transition(id), "loading");
        app.update();
        let preparation = app.world().resource::<ScenePreparation>();
        assert_eq!(preparation.first_blocker.as_deref(), Some("loading"));
        assert_eq!(preparation.blockers, 1);
    }

    #[test]
    fn projection_rejection_fails_the_scene_transaction_and_clears_the_mount() {
        for failed_owner in ["root", "child", "detached", "preview"] {
            let transition = SceneTransition::load("scene.usda", "/World");
            let stage_handle = Handle::<UsdStageAsset>::default();
            let stage_id = stage_handle.id();
            let mut app = App::new();
            app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
            app.init_resource::<SceneTransitionCoordinator>()
                .init_resource::<lunco_hooks::HookRegistry>()
                .init_resource::<lunco_core::RuntimeFaults>()
                .init_resource::<lunco_core::SceneMountState>()
                .init_resource::<CompletedTransitions>()
                .init_resource::<FailedTransitions>()
                .add_observer(on_scene_transition_completed)
                .add_observer(on_scene_transition_failed)
                .add_observer(
                    |event: On<SceneTransitionCompleted>,
                     mut results: ResMut<CompletedTransitions>| {
                        results.0.push(event.event().transition.clone());
                    },
                )
                .add_observer(
                    |event: On<SceneTransitionFailed>, mut results: ResMut<FailedTransitions>| {
                        results.0.push(event.event().error.clone());
                    },
                );
            install_scene_lifecycle(&mut app);
            let transition_id = {
                let mut coordinator = app.world_mut().resource_mut::<SceneTransitionCoordinator>();
                coordinator.admit(SceneTransitionRequest::load("scene.usda", "/World"));
                coordinator.take_admitted().unwrap();
                coordinator.start(transition)
            };
            let root = app
                .world_mut()
                .spawn((
                    UsdSceneRoot,
                    UsdPrimPath {
                        stage_handle: stage_handle.clone(),
                        path: "/World".to_owned(),
                    },
                ))
                .id();
            let failure = UsdSceneProjectionFailed("invalid stage convention".to_owned());
            match failed_owner {
                "root" => {
                    app.world_mut().entity_mut(root).insert(failure);
                }
                "child" => {
                    app.world_mut().spawn((
                        UsdPrimPath {
                            stage_handle: stage_handle.clone(),
                            path: "/World/Child".to_owned(),
                        },
                        failure,
                        ChildOf(root),
                    ));
                }
                "detached" => {
                    app.world_mut().spawn((
                        UsdPrimPath {
                            stage_handle: stage_handle.clone(),
                            path: "/World/Camera".to_owned(),
                        },
                        failure,
                    ));
                }
                "preview" => {
                    app.world_mut().spawn((
                        UsdPrimPath {
                            stage_handle: stage_handle.clone(),
                            path: "/Preview".to_owned(),
                        },
                        failure,
                        lunco_usd_bevy_scene::UsdPreviewOnly,
                    ));
                }
                _ => unreachable!(),
            }
            app.world_mut()
                .resource_mut::<lunco_core::SceneMountState>()
                .register_root(root, true);
            app.insert_resource(SceneLoadInFlight {
                transition_id,
                path: "scene.usda".to_owned(),
                stage_id,
                reloads_stage: false,
            });
            app.world_mut()
                .write_message(SceneStageAssetOutcome::Loaded {
                    transition_id,
                    stage_id,
                });
            app.update();
            assert!(!app.world().contains_resource::<SceneLoadInFlight>());
            if failed_owner == "preview" {
                assert_eq!(app.world().resource::<CompletedTransitions>().0.len(), 1);
                assert!(app.world().resource::<FailedTransitions>().0.is_empty());
                assert!(app.world().get_entity(root).is_ok());
            } else {
                assert!(
                    app.world().resource::<CompletedTransitions>().0.is_empty(),
                    "{failed_owner}"
                );
                assert!(
                    app.world().resource::<FailedTransitions>().0[0]
                        .contains("invalid stage convention")
                );
                assert!(
                    app.world()
                        .resource::<SceneTransitionCoordinator>()
                        .completed_generation()
                        .is_none()
                );
                assert!(
                    app.world()
                        .resource::<lunco_core::SceneMountState>()
                        .active_root()
                        .is_none()
                );
                assert!(app.world().get_entity(root).is_err());
            }
        }
    }

    #[test]
    fn a_failed_twin_scene_reports_its_cause_after_the_twin_is_gone() {
        let error = "USD layer `twin://gone/rover.usda` is invalid";
        let transition = SceneTransition::load("twin://gone/scene.usda", "");
        let roots = lunco_assets_core::TwinRoots::default();
        for roots in [None, Some(&roots)] {
            assert_eq!(
                stable_scene_transition_failure(&transition, error, roots),
                ("Twin scene".to_owned(), error.to_owned())
            );
        }
    }

    /// Missing data may never arrive, so only a request for another scene ends
    /// the wait for it; a restart applies to the waiting scene.
    #[test]
    fn a_load_waiting_for_data_yields_to_another_scene() {
        for (request, yields) in [
            (SceneTransitionRequest::load("other.usda", ""), true),
            (SceneTransitionRequest::clear(), true),
            (SceneTransitionRequest::restart(false), false),
        ] {
            let stage_handle = Handle::<UsdStageAsset>::default();
            let stage_id = stage_handle.id();
            let mut app = App::new();
            app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
            app.init_resource::<SceneTransitionCoordinator>()
                .init_resource::<lunco_hooks::HookRegistry>()
                .init_resource::<lunco_core::RuntimeFaults>()
                .init_resource::<lunco_core::SceneMountState>()
                .init_resource::<lunco_assets_datasets::DatasetRegistry>()
                .add_observer(on_scene_transition_failed);
            install_scene_lifecycle(&mut app);
            let transition_id = app
                .world_mut()
                .resource_mut::<SceneTransitionCoordinator>()
                .start(SceneTransition::load("scene.usda", "/World"));
            let root = app
                .world_mut()
                .spawn((
                    UsdSceneRoot,
                    UsdPrimPath {
                        stage_handle,
                        path: "/World".to_owned(),
                    },
                ))
                .id();
            app.world_mut()
                .resource_mut::<lunco_core::SceneMountState>()
                .register_root(root, true);
            let mut requirements = lunco_assets_datasets::SceneDatasetRequirements {
                scene: Some(root),
                ..default()
            };
            requirements
                .artifacts
                .insert("terrain".to_owned(), Default::default());
            app.insert_resource(requirements)
                .insert_resource(SceneLoadInFlight {
                    transition_id,
                    path: "scene.usda".to_owned(),
                    stage_id,
                    reloads_stage: false,
                });
            app.world_mut()
                .write_message(SceneStageAssetOutcome::Loaded {
                    transition_id,
                    stage_id,
                });
            app.update();
            let active = |app: &App| {
                app.world()
                    .resource::<SceneTransitionCoordinator>()
                    .active_id()
            };
            assert_eq!(active(&app), Some(transition_id), "{request:?}");

            app.world_mut()
                .resource_mut::<SceneTransitionCoordinator>()
                .admit(request.clone());
            app.update();
            assert_eq!(active(&app).is_none(), yields, "{request:?}");
            let coordinator = app.world().resource::<SceneTransitionCoordinator>();
            assert_eq!(coordinator.has_admitted(), yields, "{request:?}");
            assert_eq!(app.world().get_entity(root).is_err(), yields);
            assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
        }
    }

    #[test]
    fn a_load_is_built_again_once_when_a_missing_layer_arrives() {
        use lunco_usd_compose::recipe::{StageDependencyDiagnostic, StageRecipe};
        #[derive(Resource, Default)]
        struct Arrived(Vec<String>);

        let twin = tempfile::tempdir().unwrap();
        std::fs::create_dir(twin.path().join(".cache")).unwrap();
        std::fs::write(twin.path().join(".cache/wheel.usda"), "#usda 1.0\n").unwrap();
        let roots = lunco_assets_core::TwinRoots::default();
        let authority = roots.register_authority("fixture", twin.path()).unwrap();
        let uri = |file: &str| lunco_assets_core::twin_uri(&authority, file);
        let entry = |name: &str, dest: &str| serde_json::json!({ "name": name, "url": "https://example.invalid/f", "dest": dest });
        let catalog = serde_json::from_value(serde_json::json!({
            "wheel": entry("Wheel", "wheel.usda"),
            "absent": entry("Absent", "absent.usda"),
        }))
        .unwrap();
        let mut registry = lunco_assets_datasets::DatasetRegistry::default();
        let (scope, _) =
            lunco_assets_datasets::DatasetScope::for_asset_uri(&uri("wheel.usda"), Some(&roots))
                .unwrap()
                .unwrap();
        registry.register_discovered_scope(scope, Ok(vec![("fixture".to_owned(), Ok(catalog))]));

        let mut recipe = StageRecipe::from_source(
            uri("scene.usda"),
            "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\ndef Xform \"World\" {}\n",
        );
        for file in ["wheel.usda", "absent.usda", "undeclared.usda"] {
            recipe
                .dependency_diagnostics
                .push(StageDependencyDiagnostic::missing(
                    uri("scene.usda"),
                    uri(file),
                ));
        }
        assert_eq!(
            arrived_layers(&recipe.dependency_diagnostics, &registry, Some(&roots))
                .into_iter()
                .collect::<Vec<_>>(),
            [(uri("wheel.usda"), "Wheel".to_owned())]
        );
        recipe.dependency_diagnostics.truncate(1);

        let mut stages = Assets::<UsdStageAsset>::default();
        let stage_id = stages.add(UsdStageAsset::from_recipe(recipe).unwrap()).id();
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.init_resource::<SceneTransitionCoordinator>()
            .init_resource::<lunco_hooks::HookRegistry>()
            .init_resource::<CompletedTransitions>()
            .init_resource::<Arrived>()
            .insert_resource(stages)
            .insert_resource(roots)
            .insert_resource(registry)
            .add_observer(
                |event: On<SceneSourcesArrived>, mut seen: ResMut<Arrived>| {
                    seen.0.push(event.event().names.clone());
                },
            );
        install_scene_lifecycle(&mut app);
        let transition_id = app
            .world_mut()
            .resource_mut::<SceneTransitionCoordinator>()
            .start(SceneTransition::load("scene.usda", "/World"));
        app.insert_resource(SceneLoadInFlight {
            transition_id,
            path: "scene.usda".to_owned(),
            stage_id,
            reloads_stage: false,
        });
        let mut loaded = || {
            app.world_mut()
                .write_message(SceneStageAssetOutcome::Loaded {
                    transition_id,
                    stage_id,
                });
            app.update();
            (
                app.world().resource::<Arrived>().0.clone(),
                app.world().contains_resource::<SceneLoadInFlight>(),
            )
        };
        // The incomplete scene does not commit; its sources are read again.
        assert_eq!(loaded(), (vec!["Wheel".to_owned()], true));
        // Still unreadable after that: the load ends instead of repeating.
        assert_eq!(loaded(), (vec!["Wheel".to_owned()], false));
    }

    #[test]
    fn explicit_stage_outcome_commits_without_readiness_polling() {
        let transition = SceneTransition::load("scene.usda", "/World");
        let stage_id = Handle::<UsdStageAsset>::default().id();
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.init_resource::<SceneTransitionCoordinator>()
            .init_resource::<lunco_hooks::HookRegistry>();
        install_scene_lifecycle(&mut app);
        app.init_resource::<CompletedTransitions>()
            .add_observer(on_scene_transition_completed)
            .add_observer(
                |trigger: On<SceneTransitionCompleted>,
                 mut completed: ResMut<CompletedTransitions>| {
                    completed.0.push(trigger.event().transition.clone());
                },
            );

        let transition_id = {
            let mut coordinator = app.world_mut().resource_mut::<SceneTransitionCoordinator>();
            assert_eq!(
                coordinator.admit(SceneTransitionRequest::load("scene.usda", "/World")),
                SceneTransitionAdmission::Admitted
            );
            assert_eq!(
                coordinator.take_admitted(),
                Some(SceneTransitionRequest::load("scene.usda", "/World"))
            );
            coordinator.start(transition.clone())
        };
        app.insert_resource(SceneLoadInFlight {
            transition_id,
            path: "scene.usda".to_owned(),
            stage_id,
            reloads_stage: false,
        });
        app.world_mut()
            .write_message(SceneStageAssetOutcome::Loaded {
                transition_id,
                stage_id,
            });

        app.update();
        assert!(!app.world().contains_resource::<SceneLoadInFlight>());
        assert_eq!(
            app.world().resource::<CompletedTransitions>().0,
            vec![transition]
        );
        assert!(
            app.world()
                .resource::<SceneTransitionCoordinator>()
                .active()
                .is_none()
        );
    }

    #[test]
    fn loaded_stage_outcome_finishes_structural_projection_while_mesh_streams() {
        let transition = SceneTransition::load("scene.usda", "/World");
        let stage_id = Handle::<UsdStageAsset>::default().id();
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.init_resource::<SceneTransitionCoordinator>()
            .init_resource::<lunco_hooks::HookRegistry>();
        install_scene_lifecycle(&mut app);
        app.init_resource::<CompletedTransitions>()
            .add_observer(on_scene_transition_completed)
            .add_observer(
                |trigger: On<SceneTransitionCompleted>,
                 mut completed: ResMut<CompletedTransitions>| {
                    completed.0.push(trigger.event().transition.clone());
                },
            );

        let transition_id = {
            let mut coordinator = app.world_mut().resource_mut::<SceneTransitionCoordinator>();
            assert_eq!(
                coordinator.admit(SceneTransitionRequest::load("scene.usda", "/World")),
                SceneTransitionAdmission::Admitted
            );
            coordinator
                .take_admitted()
                .expect("the first scene request is admitted");
            coordinator.start(transition.clone())
        };
        app.insert_resource(SceneLoadInFlight {
            transition_id,
            path: "scene.usda".to_owned(),
            stage_id,
            reloads_stage: false,
        });
        app.world_mut()
            .write_message(SceneStageAssetOutcome::Loaded {
                transition_id,
                stage_id,
            });
        let awaiting = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: "/World/HeavyMesh".to_owned(),
                },
                UsdSceneAwaitingStage,
                UsdSceneProjectionQueued,
            ))
            .id();
        let pending_mesh = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: "/World/HeavyMeshMesh".to_owned(),
                },
                UsdSceneGeometryPending,
            ))
            .id();
        app.update();
        assert!(app.world().contains_resource::<SceneLoadInFlight>());
        assert!(app.world().resource::<CompletedTransitions>().0.is_empty());

        app.world_mut()
            .entity_mut(awaiting)
            .remove::<UsdSceneAwaitingStage>();
        app.update();
        assert!(app.world().contains_resource::<SceneLoadInFlight>());
        assert!(app.world().resource::<CompletedTransitions>().0.is_empty());

        app.world_mut()
            .entity_mut(awaiting)
            .remove::<UsdSceneProjectionQueued>();
        app.update();
        assert!(!app.world().contains_resource::<SceneLoadInFlight>());
        assert_eq!(
            app.world().resource::<CompletedTransitions>().0,
            vec![transition]
        );
        assert!(
            app.world()
                .entity(pending_mesh)
                .contains::<UsdSceneGeometryPending>(),
            "presentation mesh work remains pending after authoritative scene admission"
        );
    }

    #[derive(Resource, Default)]
    struct ProjectionFrameQueued(bool);

    #[derive(Resource)]
    struct ProjectionWritesApplied;

    #[derive(Resource, Default)]
    struct AdmittedRequests(Vec<SceneTransitionRequest>);

    #[test]
    fn incomplete_composition_result_accepts_only_declared_actions() {
        assert_eq!(
            incomplete_composition_decision(&HookValue::map([(
                "action",
                HookValue::str("allow_partial"),
            )])),
            Ok(IncompleteCompositionDecision::AllowPartial)
        );
        assert_eq!(
            incomplete_composition_decision(&HookValue::map([(
                "action",
                HookValue::str("reject_scene"),
            )])),
            Ok(IncompleteCompositionDecision::RejectScene)
        );
        assert!(incomplete_composition_decision(&HookValue::Unit).is_err());
        assert!(
            incomplete_composition_decision(&HookValue::map([
                ("action", HookValue::str("guess"),)
            ]))
            .is_err()
        );
    }

    #[test]
    fn incomplete_composition_policy_receives_the_active_scene_lifecycle_route() {
        let mut coordinator = SceneTransitionCoordinator::default();
        let transition = SceneTransition::load("twin://policy-test/scenes/partial.usda", "/World");
        let generation = coordinator.start(transition).get();
        let context = incomplete_composition_runtime_context(
            "twin://policy-test/scenes/partial.usda",
            &coordinator,
        )
        .expect("active Twin load has a lifecycle generation");
        let route = context
            .route
            .expect("the lifecycle owner supplies its route");
        assert_eq!(route.scope, RuntimeScope::Twin);
        assert_eq!(route.cycle, RuntimeCycle::Lifecycle);
        assert_eq!(route.generation, generation);
        assert_eq!(context.phase, RuntimePhase::Preparation);
        assert_eq!(context.clock, RuntimeClock::None);
        assert_eq!(context.time_seconds, None);
        assert_eq!(context.delta_seconds, None);
        assert_eq!(context.sequence, None);
        assert_eq!(context.producer, None);
    }

    #[test]
    fn incomplete_composition_policy_requires_a_lifecycle_generation_for_twins() {
        let coordinator = SceneTransitionCoordinator::default();
        assert!(
            incomplete_composition_runtime_context(
                "twin://policy-test/scenes/partial.usda",
                &coordinator,
            )
            .is_err()
        );
    }

    #[test]
    fn incomplete_composition_policy_routes_engine_assets_to_the_application() {
        let coordinator = SceneTransitionCoordinator::default();
        let context = incomplete_composition_runtime_context(
            "lunco://scenes/tests/partial.usda",
            &coordinator,
        )
        .expect("application-owned scene uses an application lifecycle route");
        let route = context.route.expect("lifecycle context is classified");
        assert_eq!(route.scope, RuntimeScope::Application);
        assert_eq!(route.cycle, RuntimeCycle::Lifecycle);
        assert_eq!(route.generation, 0);
        assert_eq!(context.phase, RuntimePhase::Preparation);
        assert_eq!(context.clock, RuntimeClock::None);
    }

    #[test]
    fn queued_transition_starts_after_the_projection_frame_flushes() {
        let first = SceneTransition::load("first.usda", "/World");
        let first_for_completion = first.clone();
        let first_id = SceneTransitionCoordinator::default().start(first.clone());
        let second = SceneTransitionRequest::load("second.usda", "/World");
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.init_resource::<SceneTransitionCoordinator>()
            .init_resource::<lunco_hooks::HookRegistry>();
        install_scene_lifecycle(&mut app);
        app.init_resource::<ProjectionFrameQueued>()
            .init_resource::<AdmittedRequests>()
            .add_observer(on_scene_transition_completed)
            .add_observer(
                |trigger: On<SceneTransitionAdmitted>,
                 _flushed: Res<ProjectionWritesApplied>,
                 mut admitted: ResMut<AdmittedRequests>| {
                    admitted.0.push(trigger.event().request.clone());
                },
            )
            .add_systems(
                Update,
                |queued: Res<ProjectionFrameQueued>, mut commands: Commands| {
                    if !queued.0 {
                        commands.insert_resource(ProjectionWritesApplied);
                    }
                },
            )
            .add_systems(
                Last,
                move |mut queued: ResMut<ProjectionFrameQueued>, mut commands: Commands| {
                    if !queued.0 {
                        queued.0 = true;
                        commands.trigger(SceneTransitionCompleted {
                            id: first_id,
                            transition: first_for_completion.clone(),
                        });
                    }
                },
            );

        {
            let mut coordinator = app.world_mut().resource_mut::<SceneTransitionCoordinator>();
            assert_eq!(
                coordinator.admit(SceneTransitionRequest::load("first.usda", "/World")),
                SceneTransitionAdmission::Admitted
            );
            assert_eq!(
                coordinator.take_admitted(),
                Some(SceneTransitionRequest::load("first.usda", "/World"))
            );
            let id = coordinator.start(first);
            assert_eq!(id, first_id);
            assert_eq!(
                coordinator.admit(second.clone()),
                SceneTransitionAdmission::Queued
            );
        }

        app.update();
        assert!(app.world().resource::<AdmittedRequests>().0.is_empty());
        app.update();
        assert_eq!(app.world().resource::<AdmittedRequests>().0, vec![second]);
    }

    #[test]
    fn resolve_root_prim_override_wins() {
        assert_eq!(resolve_root_prim("scene.usda", "/Override"), "/Override");
    }

    #[test]
    fn resolve_root_prim_empty_override_defers() {
        assert_eq!(resolve_root_prim("scene.usda", ""), "");
    }

    #[test]
    fn scene_address_requires_a_registered_scheme_before_reload() {
        assert_eq!(
            validate_scene_address("lunco://scenes/luncosim/sandbox_scene.usda"),
            Ok("lunco://scenes/luncosim/sandbox_scene.usda".to_string())
        );
        assert_eq!(
            validate_scene_address("twin://moonbase/scenes/sandbox_scene.usda"),
            Ok("twin://moonbase/scenes/sandbox_scene.usda".to_string())
        );
        for invalid in [
            "scenes/scene.usda",
            "/workspace/assets/scenes/scene.usda",
            r"C:\Twins\scene.usda",
            r"\\server\share\scene.usda",
            "file:///scene.usda",
            "lunco://",
            "lunco://../scene.usda",
            "twin:///scene.usda",
        ] {
            let error = validate_scene_address(invalid).unwrap_err();
            assert!(error.contains("root-qualified scene address"));
            assert!(error.contains("OpenFile"));
        }
    }

    #[test]
    fn incremental_child_below_grid_direct_prim_gets_low_precision_root() {
        let mut world = World::new();
        let grid = world
            .spawn((
                Grid::new(2_000.0, 0.0),
                CellCoord::ZERO,
                Transform::default(),
            ))
            .id();
        let route = world
            .spawn((
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: "/World/Route".to_string(),
                },
                CellCoord::ZERO,
                Transform::default(),
                ChildOf(grid),
            ))
            .id();

        let point = spawn_usd_child_under_parent(
            &mut world,
            route,
            "/World/Route/W0",
            Transform::from_translation(Vec3::new(12.0, 3.0, -8.0)),
        )
        .expect("runtime child is spawned under its live USD parent");

        assert!(
            world
                .get::<big_space::grid::propagation::LowPrecisionRoot>(point)
                .is_some(),
            "runtime children must enter the same low-precision render path as initial USD children"
        );
        assert!(
            world.get::<CellCoord>(point).is_none(),
            "a child below a grid-direct USD prim must not carry CellCoord without a Grid parent"
        );
    }
}
