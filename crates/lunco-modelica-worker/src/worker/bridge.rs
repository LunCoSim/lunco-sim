use super::*;

struct DeferredSourceRootResult {
    result: ModelicaResult,
    lease: Option<lunco_modelica_core::engine_resource::SourceRootOperationLease>,
    update: lunco_modelica_core::engine_resource::SourceRootMirrorUpdate,
    capacity_revision: u64,
    operation_revision: u64,
    wait_for_capacity: bool,
}

/// Holds one worker response while its authoring mirror waits for shared
/// admission or a nonblocking source-operation lease. It stays ahead of later
/// worker results until its exact mirror update can proceed.
#[derive(Resource, Default)]
pub struct ModelicaResponseBacklog {
    pending_source_root: Option<DeferredSourceRootResult>,
    /// Results of steps whose interval is still running, in arrival order.
    early_steps: Vec<ModelicaResult>,
}

fn source_root_result_is_stale(
    result: &ModelicaResult,
    roots: Option<&lunco_modelica_source_roots::SourceRootRegistry>,
) -> bool {
    if let (Some(root_id), Some(operation_id)) = (
        result.loaded_source_root_id.as_ref(),
        result.source_root_operation_id,
    ) {
        return !roots.is_some_and(|roots| {
            roots
                .roots
                .get(root_id)
                .is_some_and(|root| root.operation_id == operation_id)
        });
    }
    if let (Some(root_id), Some(operation_id)) = (
        result.unloaded_source_root_id.as_ref(),
        result.source_root_operation_id,
    ) {
        return roots
            .and_then(|roots| roots.roots.get(root_id))
            .is_some_and(|root| root.operation_id > operation_id);
    }
    false
}

fn loaded_source_root_mirror_update(
    result: &mut ModelicaResult,
) -> lunco_modelica_core::engine_resource::SourceRootMirrorUpdate {
    match result.error.clone() {
        Some(error) => lunco_modelica_core::engine_resource::SourceRootMirrorUpdate::Fail(error),
        None => lunco_modelica_core::engine_resource::SourceRootMirrorUpdate::Install(
            std::sync::Arc::new(std::mem::take(&mut result.loaded_source_root_documents)),
        ),
    }
}

fn reserve_source_root_operation_with_revision(
    handle: &lunco_modelica_core::engine_resource::ModelicaEngineHandle,
    root: &str,
    operation: u64,
) -> (
    u64,
    Result<
        lunco_modelica_core::engine_resource::SourceRootOperationLease,
        lunco_modelica_core::engine_resource::SourceRootOperationReservationError,
    >,
) {
    // Sampling first ensures a release between this read and a Busy result is
    // visible when the deferred response compares revisions on its next run.
    let revision = handle.source_operation_revision();
    let reservation = handle.reserve_source_root_operation(root, operation);
    (revision, reservation)
}

fn release_source_root_operation_with_revision(
    handle: &lunco_modelica_core::engine_resource::ModelicaEngineHandle,
    lease: &lunco_modelica_core::engine_resource::SourceRootOperationLease,
) -> (
    u64,
    Result<(), lunco_modelica_core::engine_resource::SourceRootOperationReservationError>,
) {
    // Keep the pre-attempt revision with Busy so a gate release cannot be
    // missed between the nonblocking lock attempt and response deferral.
    let revision = handle.source_operation_revision();
    let release = handle.try_release_source_root_operation(lease);
    (revision, release)
}

/// Tears the model down on the worker when its `ModelicaModel` component goes away, so a
/// despawned entity does not leave a `SimulationSession` alive in the worker thread.
/// Registered in `lib.rs` (`.add_observer(worker::on_remove_modelica)`).
pub fn on_remove_modelica(
    trigger: On<Remove<ModelicaModel>>,
    channels: Res<ModelicaChannels>,
    models: Query<(
        &ModelicaModel,
        Option<&lunco_modelica_runtime::ModelicaSessionEpoch>,
    )>,
    mut variables: Query<&mut ModelicaVariables>,
    step_diagnostics: Option<ResMut<lunco_modelica_runtime::ModelicaStepDiagnostics>>,
    mut commands: Commands,
) {
    let entity = trigger.entity;
    if let Ok(mut variables) = variables.get_mut(entity) {
        variables.clear();
    }
    commands.queue(move |world: &mut World| {
        if let Ok(mut owner) = world.get_entity_mut(entity) {
            if !owner.contains::<ModelicaModel>() {
                owner.remove::<(
                    ModelicaVariables,
                    super::compile::PendingLifecycleCompletion,
                )>();
            }
        }
    });
    if let Ok((model, epoch)) = models.get(entity) {
        let retained = model
            .session_id
            .max(epoch.map(|epoch| epoch.0).unwrap_or(0));
        commands.queue(move |world: &mut World| {
            if let Ok(mut entity) = world.get_entity_mut(entity) {
                let current = entity
                    .get::<lunco_modelica_runtime::ModelicaSessionEpoch>()
                    .map_or(0, |epoch| epoch.0);
                entity.insert(lunco_modelica_runtime::ModelicaSessionEpoch(
                    retained.max(current),
                ));
            }
        });
    }
    if let Some(mut diagnostics) = step_diagnostics {
        diagnostics.remove(entity);
    }
    // Scene teardown can remove `ModelicaModel` as part of despawning the
    // entity. `try_remove` makes the ownership transition safe in both cases:
    // explicit component removal and an entity that has already gone away.
    commands
        .entity(entity)
        .try_remove::<lunco_signal::SignalSource>();
    let _ = channels.tx.send(ModelicaCommand::Despawn { entity });
    info!(
        "[modelica] observer: sent Despawn to Modelica for entity {:?}",
        entity
    );
}

fn reject_modelica_observation(
    entity: Entity,
    model: &mut ModelicaModel,
    faults: Option<&mut lunco_core::RuntimeFaults>,
    condition: &'static str,
    detail: String,
) {
    let first_report = model.last_error.as_deref() != Some(detail.as_str());
    if !first_report {
        return;
    }
    model.paused = true;
    model.is_compiling = false;
    model.is_compiled = false;
    model.is_stepping = false;
    model.in_flight_step = None;
    model.pending_step_inputs = None;
    model.last_accepted_step = None;
    model.resume_after_compile = false;
    model.live_solver_snapshot = None;
    model.variable_metadata = None;
    model.last_error = Some(detail.clone());
    if let Some(faults) = faults {
        faults.raise(
            condition,
            Some(entity),
            model.model_name.clone(),
            detail.clone(),
        );
    }
    error!("[modelica] {detail}");
}

/// Fault live participants whose required output state was removed. Despawned
/// participants never match this query; ordinary teardown remains a close edge.
pub fn validate_modelica_variable_ownership(
    mut models: Query<
        (
            Entity,
            &mut ModelicaModel,
            Option<&lunco_core::GlobalEntityId>,
        ),
        Without<ModelicaVariables>,
    >,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    let mut missing: Vec<_> = models.iter_mut().collect();
    missing.sort_unstable_by_key(|(entity, _, gid)| {
        (gid.map(lunco_core::GlobalEntityId::get), entity.to_bits())
    });
    for (entity, mut model, _) in missing {
        reject_modelica_observation(
            entity,
            &mut model,
            faults.as_deref_mut(),
            "modelica-variables-missing",
            "required ModelicaVariables state is absent".to_owned(),
        );
    }
}

/// Admit first-compile intent from the application lifecycle cycle.
///
/// Compilation can take place while scene admission holds `Time<Virtual>`, so
/// compile intent cannot depend on a fixed simulation tick. Solver steps remain
/// in [`spawn_modelica_requests`] and are admitted only after the simulation
/// clock resumes.
pub fn request_modelica_compiles(
    mut compile_requests: MessageWriter<CompileRequested>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut notices: MessageWriter<ModelicaNotice>,
    mut commands: Commands,
    models: Query<(
        Entity,
        &ModelicaModel,
        Option<&lunco_core::GlobalEntityId>,
        Option<&lunco_workspace::PinnedDocumentRuntimeOwner>,
    )>,
) {
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let mut models: Vec<_> = models.iter().collect();
    models.sort_unstable_by_key(|(entity, _, global_id, _)| {
        (
            global_id.map(lunco_core::GlobalEntityId::get),
            entity.to_bits(),
        )
    });

    for (entity, model, _, pinned) in models {
        if model.paused
            || model.is_compiled
            || model.is_compiling
            || model.is_stepping
            || model.document.is_unassigned()
            || model.communication_period_secs.is_some_and(|period| {
                lunco_modelica_runtime::validate_communication_period_secs(period).is_err()
            })
        {
            continue;
        }

        let admission = pinned.cloned().map_or_else(|| lunco_workspace::PinnedDocumentRuntimeOwner::for_document(model.document, workspace.as_deref().map(|workspace| &workspace.0)), |source| {
            if source.document == model.document && source.is_current(workspace.as_deref().map(|workspace| &workspace.0), replication.as_ref()) { Ok(source) }
            else { Err("automatic compile participant belongs to a retired or changed document runtime".to_owned()) }
        });
        let source = match admission {
            Ok(source)
                if source.is_current(
                    workspace.as_deref().map(|workspace| &workspace.0),
                    replication.as_ref(),
                ) =>
            {
                source
            }
            Ok(_) => {
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Error,
                    text: "automatic compile source runtime has retired".into(),
                });
                continue;
            }
            Err(error) => {
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Error,
                    text: error.clone(),
                });
                commands.queue(move |world: &mut World| {
                    if let Some(mut model) = world.get_mut::<ModelicaModel>(entity) {
                        model.last_error = Some(error);
                        model.paused = true;
                    }
                });
                continue;
            }
        };
        compile_requests.write(CompileRequested {
            completions: Vec::new(),
            source,
            entity: Some(entity),
            class: if model.model_name.is_empty() {
                None
            } else {
                Some(model.model_name.clone())
            },
            force: false,
            // This request is emitted only for an unpaused model. Preserve that
            // run intent while compilation temporarily pauses stepping.
            resume_after_compile: true,
        });
    }
}

/// Hold the causal simulation while an active Modelica participant is not
/// compiled for its current session and has not failed terminally.
///
/// Runs in the lifecycle cycle before the time spine. The worker compile path
/// remains live while `Time<Virtual>` is held; a successful compile result is
/// committed in `Update`, and this system releases the exact participant hold
/// on the next lifecycle pass. A terminal Modelica error releases the
/// preparation hold; the readiness owner continues to report the failure.
/// Intentionally paused models do not gate world time. Every projected active
/// model must finish preparation before consuming physics time. A page that
/// follows a host waits for no model here either
/// ([`ModelResultAdmission::WhenArrived`]): the host already runs the scene.
pub fn reconcile_modelica_preparation_progress(
    models: Query<(
        Entity,
        &ModelicaModel,
        Option<&ModelicaVariables>,
        Option<&lunco_core::GlobalEntityId>,
        Option<&lunco_cosim_core::initialization::InitialInputWait>,
    )>,
    names: Query<&Name>,
    mut removed_models: RemovedComponents<ModelicaModel>,
    participants: Option<Res<lunco_core_runtime::SimulationBarrierParticipants>>,
    result_admission: Option<Res<ModelResultAdmission>>,
    progress: Option<ResMut<lunco_core_runtime::SimulationProgress>>,
) {
    let Some(mut progress) = progress else {
        return;
    };
    let waits_for_models =
        result_admission.is_none_or(|admission| *admission == ModelResultAdmission::BeforeNextStep);
    let mut models: Vec<_> = models.iter().collect();
    models.sort_unstable_by_key(|(entity, _, _, global_id, _)| {
        (
            global_id.map(lunco_core::GlobalEntityId::get),
            entity.to_bits(),
        )
    });

    for (entity, model, variables, _, wait) in models {
        let key = lunco_core_runtime::SimulationProgressKey::modelica_participant(entity);
        let causal_participant = participants.as_deref().is_some_and(|participants| {
            participants.modelica_entities.contains(&entity)
                && participants.requires_barrier(entity)
        });
        let run_requested = !model.paused || model.resume_after_compile;
        let preparation_pending = model.last_error.is_none()
            && (!model.is_compiled
                || model.is_compiling
                || (!model.paused
                    && variables.is_none_or(|variables| variables.values().is_empty())));

        if waits_for_models && causal_participant && run_requested && preparation_pending {
            // Name what initialization is waiting for, so a stuck load states
            // its cause instead of an unexplained "preparing".
            let reason = match wait {
                Some(wait) => {
                    let source = names
                        .get(wait.source)
                        .map(|name| name.as_str().to_owned())
                        .unwrap_or_else(|_| format!("{:?}", wait.source));
                    format!(
                        "Preparing Modelica participant `{}`: input `{}` waits for `{}.{}` ({})",
                        model.model_name, wait.input, source, wait.source_port, wait.reason
                    )
                }
                None => format!("Preparing Modelica participant `{}`", model.model_name),
            };
            if !progress.acquire(key, reason.clone()) {
                progress.update_reason(key, reason);
            }
        } else {
            progress.release(key);
        }
    }

    for entity in removed_models.read() {
        progress.release(lunco_core_runtime::SimulationProgressKey::modelica_participant(entity));
    }
}

#[cfg(test)]
mod compile_admission_tests {
    use super::*;
    use bevy::platform::collections::HashMap;

    #[derive(Resource, Default)]
    struct CapturedCompileRequests(Vec<CompileRequested>);

    fn capture_compile_requests(
        mut requests: MessageReader<CompileRequested>,
        mut captured: ResMut<CapturedCompileRequests>,
    ) {
        captured.0.extend(requests.read().cloned());
    }

    #[test]
    fn compile_intent_is_admitted_while_virtual_time_is_paused() {
        let mut app = App::new();
        app.add_message::<CompileRequested>()
            .add_message::<ModelicaNotice>()
            .init_resource::<CapturedCompileRequests>()
            .init_resource::<Time<Virtual>>()
            .add_systems(
                Update,
                (request_modelica_compiles, capture_compile_requests).chain(),
            );

        let mut model = ModelicaModel::default();
        model.document = lunco_doc::DocumentId::new(7);
        model.model_name = "RoverPlant".to_owned();
        let entity = app.world_mut().spawn(model).id();
        app.world_mut().resource_mut::<Time<Virtual>>().pause();

        app.world_mut().run_schedule(Update);

        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        let requests = &app.world().resource::<CapturedCompileRequests>().0;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].source.document, lunco_doc::DocumentId::new(7));
        assert_eq!(requests[0].entity, Some(entity));
        assert_eq!(requests[0].class.as_deref(), Some("RoverPlant"));
        assert!(requests[0].resume_after_compile);
    }

    #[test]
    fn modelica_step_inputs_use_stable_name_order() {
        let inputs = HashMap::from([
            ("throttle".to_owned(), 0.75),
            ("altitude".to_owned(), 12.0),
            ("temperature".to_owned(), 280.0),
        ]);

        assert_eq!(
            ordered_modelica_inputs(&inputs),
            vec![
                ("altitude".to_owned(), 12.0),
                ("temperature".to_owned(), 280.0),
                ("throttle".to_owned(), 0.75),
            ]
        );
    }

    #[test]
    fn a_page_that_follows_a_host_runs_while_its_models_compile() {
        use lunco_core_runtime::{SimulationBarrierParticipants, SimulationProgress};

        let mut app = App::new();
        app.init_resource::<SimulationProgress>()
            .init_resource::<SimulationBarrierParticipants>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(PreUpdate, reconcile_modelica_preparation_progress);
        let model = ModelicaModel {
            paused: false,
            ..Default::default()
        };
        let model = app.world_mut().spawn(model).id();
        let mut participants = app
            .world_mut()
            .resource_mut::<SimulationBarrierParticipants>();
        participants.replace([model]);
        participants.replace_modelica_entities([model]);

        app.world_mut().run_schedule(PreUpdate);
        assert!(app.world().resource::<SimulationProgress>().is_held());

        app.insert_resource(ModelResultAdmission::WhenArrived);
        app.world_mut().run_schedule(PreUpdate);
        assert!(!app.world().resource::<SimulationProgress>().is_held());
    }

    #[test]
    fn modelica_preparation_holds_active_projected_participants() {
        use lunco_core_runtime::{SimulationProgress, SimulationProgressOwner};

        let mut app = App::new();
        app.init_resource::<SimulationProgress>()
            .init_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
            .add_systems(PreUpdate, reconcile_modelica_preparation_progress);

        let active = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "ActivePlant".to_owned(),
                paused: false,
                is_compiled: false,
                ..Default::default()
            })
            .id();
        let paused = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "PausedPlant".to_owned(),
                paused: true,
                is_compiled: false,
                ..Default::default()
            })
            .id();
        let unprojected = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "UnprojectedPlant".to_owned(),
                paused: false,
                is_compiled: false,
                ..Default::default()
            })
            .id();

        let mut participants = app
            .world_mut()
            .resource_mut::<lunco_core_runtime::SimulationBarrierParticipants>();
        participants.replace([active, paused]);
        participants.replace_modelica_entities([active, paused]);
        assert!(!participants.requires_barrier(unprojected));
        drop(participants);

        app.world_mut().run_schedule(PreUpdate);

        let progress = app.world().resource::<SimulationProgress>();
        assert!(progress.is_held());
        let blockers: Vec<_> = progress.blockers().collect();
        assert_eq!(blockers.len(), 1);
        assert_eq!(
            blockers[0].key,
            lunco_core_runtime::SimulationProgressKey::modelica_participant(active)
        );
        assert_eq!(
            blockers[0].key.owner,
            SimulationProgressOwner::ModelicaPreparation
        );

        app.world_mut()
            .get_mut::<ModelicaModel>(active)
            .unwrap()
            .is_compiled = true;
        app.world_mut().run_schedule(PreUpdate);
        assert!(app.world().resource::<SimulationProgress>().is_held());

        app.world_mut()
            .get_mut::<ModelicaVariables>(active)
            .unwrap()
            .insert_named("x".to_owned(), 1.0)
            .expect("finite admitted observation");
        app.world_mut().run_schedule(PreUpdate);
        assert!(!app.world().resource::<SimulationProgress>().is_held());
    }
}

pub(super) fn ordered_modelica_inputs(
    inputs: &bevy::platform::collections::HashMap<String, f64>,
) -> Vec<(String, f64)> {
    let mut ordered = inputs
        .iter()
        .map(|(name, value)| (name.clone(), *value))
        .collect::<Vec<_>>();
    ordered.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    ordered
}

/// Locate a differing ordered sample without formatting every solver variable.
/// Full sample traces remain necessary to identify the differing values.
fn scalar_sample_fingerprint<'a>(values: impl ExactSizeIterator<Item = (&'a str, f64)>) -> u64 {
    let mut hash = lunco_hash::Fnv1a::new();
    hash.write_u64(values.len() as u64);
    for (name, value) in values {
        hash.write_u64(name.len() as u64)
            .write_bytes(name.as_bytes())
            .write_u64(value.to_bits());
    }
    hash.finish()
}

/// Browser page: wait for model results unless the page follows a host.
pub fn select_model_result_admission(
    role: Option<Res<lunco_core_session::NetworkRole>>,
    mut admission: ResMut<ModelResultAdmission>,
) {
    admission.set_if_neq(match role.as_deref() {
        Some(lunco_core_session::NetworkRole::Client) => ModelResultAdmission::WhenArrived,
        _ => ModelResultAdmission::BeforeNextStep,
    });
}

/// On a page that follows a host, the shortest time between two steps of a model
/// whose object this page does not simulate. The host moves that object, so the
/// model here only feeds what is shown. Each step costs messages and bookkeeping
/// whatever time it covers.
const SHOWN_MODEL_PERIOD_SECS: f64 = 0.1;

/// Sends `Step` commands for each active model — **the co-simulation master's
/// macro-step dispatch**.
///
/// Runs in [`FixedPostUpdate`] before the host integrates the same tick, so the
/// worker wave overlaps native physics. Each live model's clock is driven toward
/// `target_time`, projected from admitted integer physics ticks. Model time is
/// therefore a pure function of the master clock: it does
/// not depend on the render frame rate, on GPU load, or on window focus.
///
/// Also measures the model-vs-world lag and publishes it to [`CosimLag`] — the
/// only thing in the system that compares the two clocks at all.
pub fn spawn_modelica_requests(
    channels: Res<ModelicaChannels>,
    master_tick: Res<lunco_core_runtime::SimTick>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    result_admission: Res<ModelResultAdmission>,
    mut q_models: Query<(
        Entity,
        &mut ModelicaModel,
        Option<&ModelicaVariables>,
        Option<&lunco_core::GlobalEntityId>,
    )>,
    suspended: Query<(), With<lunco_core::SimulationObjectPaused>>,
    simulated_here: Query<
        (),
        Or<(
            With<lunco_core_session::OwnedLocally>,
            With<lunco_core_session::PredictedDynamic>,
        )>,
    >,
    parents: Query<&ChildOf>,
    mut lag: ResMut<CosimLag>,
    participants: Option<Res<lunco_core_runtime::SimulationBarrierParticipants>>,
    coupling: Option<ResMut<lunco_core_runtime::SimulationBarrier>>,
    faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    // A fault raised earlier in this fixed transaction must prevent the
    // solver from advancing with withdrawn or stale physical inputs.
    if faults
        .as_deref()
        .is_some_and(lunco_core::RuntimeFaults::active)
    {
        return;
    }
    let awaits_results = *result_admission == ModelResultAdmission::BeforeNextStep;
    let mut worst_secs = 0.0_f64;
    let mut worst_entity = None;
    let mut live_models = 0usize;
    let mut shared_clock_models = 0usize;
    let mut coupling_held = false;
    let mut faults = faults;

    // The worker owns one serialized command stream. Stable identity ordering
    // makes compile/step service order independent of ECS archetype layout.
    // Unaddressable local models use their world-local entity key only as a
    // tie-breaker; networked/authored participants carry GlobalEntityId.
    let mut models: Vec<_> = q_models.iter_mut().collect();
    models.sort_unstable_by_key(|(entity, _, _, global_id)| {
        (
            global_id.map(lunco_core::GlobalEntityId::get),
            entity.to_bits(),
        )
    });

    for (entity, mut model, variables, _) in models {
        if suspended.contains(entity) {
            model.paused = true;
            model.resume_after_compile = false;
        }
        if variables.is_none() {
            reject_modelica_observation(
                entity,
                &mut model,
                faults.as_deref_mut(),
                "modelica-variables-missing",
                "required ModelicaVariables state is absent".to_owned(),
            );
            continue;
        }
        let shared_clock_participant = awaits_results
            && participants
                .as_deref()
                .is_none_or(|participants| participants.requires_barrier(entity));

        if let Err(error) = model.validated_communication_period_secs() {
            let first_report = model.last_error.as_deref() != Some(error.as_str());
            model.paused = true;
            model.is_compiled = false;
            model.is_stepping = false;
            model.live_solver_snapshot = None;
            model.variable_metadata = None;
            model.last_error = Some(error.clone());
            if first_report {
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "invalid-modelica-communication-period",
                        Some(entity),
                        model.model_name.clone(),
                        error.clone(),
                    );
                }
                error!("[modelica] {error} for `{}`", model.model_name);
            }
            continue;
        }

        // Worker completion never decides how much physical time elapsed.
        // The shared barrier prevents another master interval while a step is
        // pending; participant pause/preparation alone freezes its child clock.
        let active = !model.paused && model.is_compiled && !model.is_compiling;
        if let Err(error) = model.observe_master_tick(*master_tick, active, &timeline) {
            model.paused = true;
            model.last_error = Some(error.clone());
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "modelica-master-clock-invalid",
                    Some(entity),
                    model.model_name.clone(),
                    error,
                );
            }
            continue;
        }

        if model.take_over.is_some() {
            coupling_held |= shared_clock_participant;
        }
        // The running model finishes the tick of its selection; a tick that
        // waits for no model may also pass while its successor starts.
        if matches!(
            model.take_over,
            Some(lunco_modelica_runtime::ModelicaTakeOver::Started { .. })
        ) {
            live_models += 1;
            continue;
        }

        if model.is_stepping
            && (model.in_flight_step.is_some() || (!model.paused && model.is_compiled))
        {
            // The solver works while the interval's ticks run; only the tick that
            // closes the interval waits for it.
            model.refit_in_flight_step();
            coupling_held |= shared_clock_participant && model.in_flight_step_is_due();
            shared_clock_models += usize::from(shared_clock_participant);
            live_models += 1;
            let lag_secs = (model.target_time - model.current_time).abs();
            if lag_secs > worst_secs {
                worst_secs = lag_secs;
                worst_entity = Some(entity);
            }
            continue;
        }

        if model.paused {
            // A paused model's clock is frozen WITH the world's: the target does
            // not advance, so unpausing does not trigger a catch-up burst for
            // time the model was never supposed to simulate.
            continue;
        }

        // Compile intent is admitted in the application lifecycle cycle. This
        // fixed-step path only waits for the prepared stepper; it never starts
        // compilation as a side effect of consuming simulation time.
        if !model.is_compiled || model.is_compiling {
            // Don't ship a Step this tick either way — let the
            // compile flow run. The model isn't running yet, so its target
            // clock stays put (no phantom catch-up debt accrues while the
            // compile is in flight).
            continue;
        }

        // Every admitted participant synchronizes at its own communication
        // points. A slower exchange period changes those points, never the
        // authoritative clock or the requirement to commit the result first.
        // Inputs belong to the interval's start coordinate, including for a
        // subrate participant. Later native ticks may update `model.inputs`,
        // but cannot rewrite the sample that this interval integrates.
        if model.pending_step_inputs.is_none() {
            model.pending_step_inputs = Some(ordered_modelica_inputs(&model.inputs));
        }

        // ── Lag measurement (A3.2) ─────────────────────────────────────────
        live_models += 1;
        if shared_clock_participant {
            shared_clock_models += 1;
        }
        let lag_secs = (model.target_time - model.current_time).abs();
        if lag_secs > worst_secs {
            worst_secs = lag_secs;
            worst_entity = Some(entity);
        }

        // ── Macro step to the next declared communication point ─────────────
        let stop_tick = if awaits_results {
            model.next_communication_tick(&timeline)
        } else {
            model.latest_communication_tick(&timeline)
        };
        let stop_tick = match stop_tick {
            Ok(tick) => tick,
            Err(error) => {
                model.paused = true;
                model.last_error = Some(error.clone());
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "modelica-master-clock-invalid",
                        Some(entity),
                        model.model_name.clone(),
                        error,
                    );
                }
                continue;
            }
        };
        if !awaits_results && model.master_clock.elapsed_ticks() < stop_tick {
            continue;
        }
        if !awaits_results
            && model
                .master_clock
                .seconds_at(model.master_clock.elapsed_ticks())
                - model.master_clock.seconds_at(model.communication_tick)
                < SHOWN_MODEL_PERIOD_SECS
            && !simulated_here.contains(entity)
            && !parents
                .iter_ancestors(entity)
                .any(|owner| simulated_here.contains(owner))
        {
            continue;
        }
        let start_time = model.next_step_start_secs();
        let stop_time = model.master_clock.seconds_at(stop_tick);
        let dt = stop_time - start_time;

        let sampled_inputs = model
            .pending_step_inputs
            .take()
            .expect("the current communication interval owns its latched input sample");

        let Some(next_step_id) = model.next_step_id.checked_add(1) else {
            let error = format!(
                "Modelica communication-point sequence exhausted for `{}`",
                model.model_name
            );
            model.paused = true;
            model.is_compiled = false;
            model.live_solver_snapshot = None;
            model.variable_metadata = None;
            model.last_error = Some(error.clone());
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "modelica-step-sequence-exhausted",
                    Some(entity),
                    model.model_name.clone(),
                    error,
                );
            }
            continue;
        };
        let step_id = model.next_step_id;
        let _dispatch = bevy::log::info_span!("modelica_dispatch_step", ?entity).entered();
        let sent = channels.tx.send(ModelicaCommand::Step {
            entity,
            session_id: model.session_id,
            step_id,
            start_time,
            stop_time,
            model_name: model.model_name.clone(),
            inputs: sampled_inputs.clone(),
            dt,
        });
        if sent.is_ok() {
            model.next_step_id = next_step_id;
            model.in_flight_step = Some(InFlightModelicaStep {
                step_id,
                stop_tick,
                start_time,
                stop_time,
                sampled_inputs,
                submitted_at: web_time::Instant::now(),
            });
            model.is_stepping = true;
            coupling_held |= shared_clock_participant && model.in_flight_step_is_due();
        } else {
            model.paused = true;
            model.is_compiled = false;
            model.live_solver_snapshot = None;
            model.variable_metadata = None;
            model.last_error = Some("Modelica worker channel closed".to_string());
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "modelica-worker-unavailable",
                    Some(entity),
                    model.model_name.clone(),
                    "the Modelica worker channel closed while dispatching a fixed-step request",
                );
            }
            error!(
                "[modelica] worker channel closed while dispatching a step for `{}`",
                model.model_name
            );
        }
    }

    lag.worst_secs = worst_secs;
    lag.worst_entity = worst_entity;
    lag.models = live_models;

    if let Some(mut coupling) = coupling {
        if faults
            .as_deref()
            .is_some_and(lunco_core::RuntimeFaults::active)
        {
            coupling_held = true;
        }
        coupling.held = coupling_held;
        coupling.active_participants = live_models;
        coupling.shared_clock_participants = shared_clock_models;
        coupling.worst_lag_secs = worst_secs;
        coupling.worst_entity = worst_entity;
    }

    // Solver latency is measured in wall time, but it never grants a second
    // simulation clock or permits crossing an unfinished communication point.
    if lag.cooldown > 0 {
        lag.cooldown -= 1;
    } else if awaits_results && worst_secs > LAG_WARN_SECS {
        warn!(
            "[cosim] Modelica participant is {:.3}s behind its communication point \
             (entity {:?}, {} live model(s)); the shared simulation waits \
             for the result.",
            worst_secs, worst_entity, live_models,
        );
        lag.cooldown = LAG_WARN_COOLDOWN_TICKS;
    }
}

/// Describes values that were not produced by a failed live Modelica step.
///
/// The worker reports the solver cause; the main-thread model still owns the
/// last accepted output sample. Sorting keeps the diagnostic order independent
/// of the admitted observation order.
fn failed_modelica_step_detail(
    model: &ModelicaModel,
    target_time: Option<f64>,
    variables: &ModelicaVariables,
    error: &str,
) -> String {
    let mut values = variables.values().iter().collect::<Vec<_>>();
    values.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));

    let mut detail = format!(
        "{error}\n\nValues not produced by the failed Modelica step (communication target t={} s; last accepted sample t={} s):",
        target_time.map_or_else(|| "unknown".to_owned(), |time| time.to_string()),
        model.current_time
    );
    if values.is_empty() {
        detail.push_str("\n  No previously calculated Modelica values are available.");
    } else {
        for (name, value) in values {
            detail.push_str(&format!("\n  {name} = {value} (last accepted value)"));
        }
    }
    detail
}

fn include_compile_explanation(diagnostics: &mut [lunco_doc::Diagnostic], error: &str) {
    let Some((_, explanation)) = error.split_once("Why simulation did not start:") else {
        return;
    };
    let index = diagnostics
        .iter()
        .position(|diagnostic| diagnostic.severity == lunco_doc::DiagnosticSeverity::Error)
        .or_else(|| (!diagnostics.is_empty()).then_some(0));
    if let Some(diagnostic) = index.and_then(|index| diagnostics.get_mut(index)) {
        if !diagnostic.message.contains("Why simulation did not start:") {
            diagnostic
                .message
                .push_str("\n\nWhy simulation did not start: ");
            diagnostic.message.push_str(explanation);
        }
    }
}

/// System that processes results from the background worker.
///
/// Updates `ModelicaModel` components with fresh simulation outputs, handles
/// session fencing to ignore stale results. On `is_new_model`, clears old data
/// and unpauses the simulation.
pub fn handle_modelica_responses(
    (channels, timeline, result_admission): (
        Res<ModelicaChannels>,
        Res<lunco_core_runtime::SimulationTimeline>,
        Res<ModelResultAdmission>,
    ),
    inactive: Query<
        (),
        Or<(
            With<lunco_cosim_core::initialization::CoupledInitializationPending>,
            With<lunco_core::SimulationObjectPaused>,
        )>,
    >,
    mut worker_failure: Option<ResMut<lunco_modelica_runtime::ModelicaWorkerFailure>>,
    mut q_models: Query<(
        Entity,
        &mut ModelicaModel,
        Option<&mut ModelicaVariables>,
        Option<&lunco_workspace::PinnedDocumentRuntimeOwner>,
        Option<&lunco_modelica_runtime::ModelicaSessionEpoch>,
        Option<&lunco_core::GlobalEntityId>,
        Option<&mut lunco_cosim_core::SimComponent>,
        Option<&mut super::compile::PendingLifecycleCompletion>,
    )>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    // Core compile-state (UI-agnostic). Optional so headless cosim tests run
    // without it.
    compile_states: Option<ResMut<lunco_doc_bevy::DocumentDiagnostics>>,
    // Generated USD networks establish their document before dispatch. Keep
    // the registry available as the authoritative generation source for a
    // late-linked model too; a successful compile must never be marked stale
    // merely because its document generation was assigned after dispatch.
    documents: Option<
        Res<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>,
    >,
    // Lifecycle messages leave as core events; the reactive UI console observer
    // projects them. Core no longer references the console panel.
    mut notices: MessageWriter<ModelicaNotice>,
    // Presentation retires actor-scoped plot bindings after a checked session
    // installation; retained state stays owned by shared telemetry.
    mut session_starts: MessageWriter<ModelicaSessionStarted>,
    source_context: (
        MessageWriter<lunco_modelica_runtime::ModelicaTakeOverFinished>,
        ResMut<ModelicaResponseBacklog>,
        Option<ResMut<lunco_core_runtime::AsyncWorkAdmission>>,
        Option<ResMut<lunco_modelica_source_roots::SourceRootRegistry>>,
        Option<Res<lunco_modelica_core::engine_resource::ModelicaEngineHandle>>,
    ),
    participants: Option<Res<lunco_core_runtime::SimulationBarrierParticipants>>,
    step_diagnostics: Option<ResMut<lunco_modelica_runtime::ModelicaStepDiagnostics>>,
    coupling: Option<ResMut<lunco_core_runtime::SimulationBarrier>>,
    faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    let (mut take_overs, mut response_backlog, mut admission, source_roots, authoring) =
        source_context;
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let mut compile_states = compile_states;
    let mut source_roots = source_roots;
    let mut faults = faults;
    let mut step_diagnostics = step_diagnostics;
    let mut transport_failure = None;
    let mut deferred_result = response_backlog.pending_source_root.take();
    let mut held_steps = response_backlog.early_steps.len();
    loop {
        let (mut result, mut mirror_lease, mut mirror_update) = if let Some(deferred) =
            deferred_result.take()
        {
            if source_root_result_is_stale(&deferred.result, source_roots.as_deref()) {
                if let (Some(handle), Some(lease)) = (authoring.as_deref(), deferred.lease.as_ref())
                {
                    let (operation_revision, release) =
                        release_source_root_operation_with_revision(handle, lease);
                    if release.is_err() {
                        let capacity_revision = admission
                            .as_deref()
                            .map_or(deferred.capacity_revision, |admission| {
                                admission.capacity_revision()
                            });
                        response_backlog.pending_source_root = Some(DeferredSourceRootResult {
                            capacity_revision,
                            operation_revision,
                            wait_for_capacity: false,
                            ..deferred
                        });
                        return;
                    }
                }
                bevy::log::debug!(
                    "[source-roots] discarded deferred stale source-root result operation={:?}",
                    deferred.result.source_root_operation_id,
                );
                continue;
            }
            let capacity_changed = admission
                .as_deref()
                .map_or(deferred.wait_for_capacity, |admission| {
                    admission.capacity_revision() != deferred.capacity_revision
                });
            let operation_changed = authoring.as_deref().is_some_and(|handle| {
                handle.source_operation_revision() != deferred.operation_revision
            });
            if !capacity_changed && !operation_changed {
                response_backlog.pending_source_root = Some(deferred);
                return;
            }
            (deferred.result, deferred.lease, Some(deferred.update))
        } else {
            let received = if held_steps > 0 {
                held_steps -= 1;
                Ok(response_backlog.early_steps.remove(0))
            } else {
                channels.rx.try_recv()
            };
            let result = match received {
                Ok(result) => {
                    // A result of a running interval waits for the interval's end.
                    if *result_admission == ModelResultAdmission::BeforeNextStep
                        && result.step_id.is_some()
                        && q_models.get(result.entity).is_ok_and(|(_, model, ..)| {
                            result.session_id == model.session_id
                                && model
                                    .in_flight_step
                                    .as_ref()
                                    .is_some_and(|step| result.step_id == Some(step.step_id))
                                && !model.in_flight_step_is_due()
                        })
                    {
                        response_backlog.early_steps.push(result);
                        continue;
                    }
                    result
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    if worker_failure
                        .as_ref()
                        .is_some_and(|failure| failure.0.is_none())
                    {
                        transport_failure =
                            Some("Modelica worker result channel disconnected".to_owned());
                    }
                    break;
                }
            };
            (result, None, None)
        };
        if let Some(error) = result.worker_failure.take() {
            transport_failure = Some(error);
            break;
        }
        if worker_failure
            .as_ref()
            .is_some_and(|failure| failure.0.is_some())
        {
            continue;
        }
        let source_root_id = result
            .loaded_source_root_id
            .as_deref()
            .or(result.unloaded_source_root_id.as_deref());
        let invalid_source_root_response = if let Some(root_id) = source_root_id {
            if result.source_root_operation_id.is_none() {
                Some(format!(
                    "Modelica source-root response for `{root_id}` omitted its operation identity"
                ))
            } else if source_roots.is_none() {
                Some(format!(
                    "Modelica source-root response for `{root_id}` arrived without its registry owner"
                ))
            } else {
                None
            }
        } else {
            None
        };
        if let Some(detail) = invalid_source_root_response {
            bevy::log::error!("[source-roots] {detail}");
            notices.write(ModelicaNotice {
                level: NoticeLevel::Error,
                text: detail.clone(),
            });
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "modelica-source-root-response-invalid",
                    None,
                    "Modelica source-root worker",
                    detail,
                );
            }
            continue;
        }
        if let Some(root_id) = result.unloaded_source_root_id.clone() {
            if source_root_result_is_stale(&result, source_roots.as_deref()) {
                bevy::log::debug!(
                    "[source-roots] discarded stale unload result `{root_id}` operation={:?}",
                    result.source_root_operation_id
                );
                continue;
            }
            if let (Some(handle), Some(operation), Some(admission)) = (
                authoring.as_deref(),
                result.source_root_operation_id,
                admission.as_deref_mut(),
            ) {
                let update = mirror_update.take().unwrap_or(
                    lunco_modelica_core::engine_resource::SourceRootMirrorUpdate::Retire,
                );
                let capacity_revision = admission.capacity_revision();
                let lease = match mirror_lease.take() {
                    Some(lease) => Some(lease),
                    None => {
                        let (operation_revision, reservation) =
                            reserve_source_root_operation_with_revision(
                                handle, &root_id, operation,
                            );
                        match reservation {
                            Ok(lease) => Some(lease),
                            Err(
                                lunco_modelica_core::engine_resource::SourceRootOperationReservationError::Busy,
                            ) => {
                                response_backlog.pending_source_root = Some(DeferredSourceRootResult {
                                    result,
                                    lease: None,
                                    update,
                                    capacity_revision,
                                    operation_revision,
                                    wait_for_capacity: false,
                                });
                                break;
                            }
                            Err(
                                lunco_modelica_core::engine_resource::SourceRootOperationReservationError::Stale,
                            ) => None,
                        }
                    }
                };
                if let Some(lease) = lease {
                    if let Err(error) = handle.update_admitted_source_root_async(
                        lease.clone(),
                        update.clone(),
                        admission,
                    ) {
                        if error == lunco_core_runtime::AsyncWorkRejection::QueueFull {
                            response_backlog.pending_source_root = Some(DeferredSourceRootResult {
                                result,
                                lease: Some(lease),
                                update,
                                capacity_revision,
                                operation_revision: handle.source_operation_revision(),
                                wait_for_capacity: true,
                            });
                            break;
                        }
                        let detail = format!(
                            "Modelica source-root mirror retirement for `{root_id}` was not admitted: {error:?}"
                        );
                        handle.fail_admitted_source_root(&lease, detail.clone());
                        bevy::log::error!("[source-roots] {detail}");
                        notices.write(ModelicaNotice {
                            level: NoticeLevel::Error,
                            text: detail.clone(),
                        });
                        if let Some(faults) = faults.as_deref_mut() {
                            faults.raise(
                                "modelica-source-root-mirror-retirement-failed",
                                None,
                                "Modelica source-root registry",
                                detail,
                            );
                        }
                    }
                }
            } else if let Some(handle) = authoring.as_deref() {
                let detail =
                    "shared Modelica async admission is unavailable during source-root retirement";
                if let Some(operation) = result.source_root_operation_id {
                    let update = mirror_update.take().unwrap_or(
                        lunco_modelica_core::engine_resource::SourceRootMirrorUpdate::Retire,
                    );
                    let lease = match mirror_lease.take() {
                        Some(lease) => Some(lease),
                        None => {
                            let (operation_revision, reservation) =
                                reserve_source_root_operation_with_revision(
                                    handle, &root_id, operation,
                                );
                            match reservation {
                                Ok(lease) => Some(lease),
                                Err(
                                    lunco_modelica_core::engine_resource::SourceRootOperationReservationError::Busy,
                                ) => {
                                    response_backlog.pending_source_root = Some(DeferredSourceRootResult {
                                        result,
                                        lease: None,
                                        update,
                                        capacity_revision: 0,
                                        operation_revision,
                                        wait_for_capacity: false,
                                    });
                                    break;
                                }
                                Err(
                                    lunco_modelica_core::engine_resource::SourceRootOperationReservationError::Stale,
                                ) => None,
                            }
                        }
                    };
                    if let Some(lease) = lease {
                        handle.fail_admitted_source_root(&lease, detail.to_owned());
                    }
                }
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "modelica-source-root-mirror-retirement-failed",
                        None,
                        "Modelica source-root registry",
                        detail,
                    );
                }
            }
            if let Some(error) = result.error.as_ref() {
                let detail = format!(
                    "Modelica source root `{root_id}` unload operation {:?} failed: {error}",
                    result.source_root_operation_id
                );
                bevy::log::error!("[source-roots] {detail}");
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Error,
                    text: detail.clone(),
                });
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "modelica-source-root-unload-failed",
                        None,
                        "Modelica source-root registry",
                        detail,
                    );
                }
            }
            continue;
        }
        // Source-root load ack: route to the registry and short-
        // circuit before any of the sim-result handling below
        // (which keys on `result.entity` — LoadSourceRoot uses
        // `Entity::PLACEHOLDER`).
        if let Some(root_id) = result.loaded_source_root_id.clone() {
            if let Some(roots) = source_roots.as_deref_mut() {
                if let Some(operation_id) = result.source_root_operation_id {
                    let current_operation = roots
                        .roots
                        .get(&root_id)
                        .is_some_and(|root| root.operation_id == operation_id);
                    if !current_operation {
                        if let (Some(handle), Some(lease)) =
                            (authoring.as_deref(), mirror_lease.as_ref())
                        {
                            let (operation_revision, release) =
                                release_source_root_operation_with_revision(handle, lease);
                            let capacity_revision = admission
                                .as_deref()
                                .map_or(0, |admission| admission.capacity_revision());
                            if release.is_err() {
                                let update = mirror_update.take().unwrap_or_else(|| {
                                    loaded_source_root_mirror_update(&mut result)
                                });
                                response_backlog.pending_source_root =
                                    Some(DeferredSourceRootResult {
                                        result,
                                        lease: mirror_lease,
                                        update,
                                        capacity_revision,
                                        operation_revision,
                                        wait_for_capacity: false,
                                    });
                                break;
                            }
                        }
                        bevy::log::debug!(
                            "[source-roots] ignored stale `{root_id}` load result operation={operation_id}"
                        );
                        continue;
                    }
                    if let Some(handle) = authoring.as_deref() {
                        let update = mirror_update
                            .take()
                            .unwrap_or_else(|| loaded_source_root_mirror_update(&mut result));
                        let capacity_revision = admission
                            .as_deref()
                            .map_or(0, |admission| admission.capacity_revision());
                        let lease = match mirror_lease.take() {
                            Some(lease) => Some(lease),
                            None => {
                                let (operation_revision, reservation) =
                                    reserve_source_root_operation_with_revision(
                                        handle,
                                        &root_id,
                                        operation_id,
                                    );
                                match reservation {
                                    Ok(lease) => Some(lease),
                                    Err(
                                        lunco_modelica_core::engine_resource::SourceRootOperationReservationError::Busy,
                                    ) => {
                                        response_backlog.pending_source_root = Some(DeferredSourceRootResult {
                                            result,
                                            lease: None,
                                            update,
                                            capacity_revision,
                                            operation_revision,
                                            wait_for_capacity: false,
                                        });
                                        break;
                                    }
                                    Err(
                                        lunco_modelica_core::engine_resource::SourceRootOperationReservationError::Stale,
                                    ) => None,
                                }
                            }
                        };
                        let Some(lease) = lease else {
                            bevy::log::debug!(
                                "[source-roots] ignored stale authoring mirror `{root_id}` operation={operation_id}"
                            );
                            continue;
                        };
                        let admitted = admission.as_deref_mut().map(|admission| {
                            handle.update_admitted_source_root_async(
                                lease.clone(),
                                update.clone(),
                                admission,
                            )
                        });
                        if admitted == Some(Err(lunco_core_runtime::AsyncWorkRejection::QueueFull))
                        {
                            response_backlog.pending_source_root = Some(DeferredSourceRootResult {
                                result,
                                lease: Some(lease),
                                update,
                                capacity_revision,
                                operation_revision: handle.source_operation_revision(),
                                wait_for_capacity: true,
                            });
                            break;
                        }
                        let refusal = match admitted {
                            Some(Ok(())) => None,
                            Some(Err(error)) => Some(format!("{error:?}")),
                            None => Some("shared async admission is unavailable".to_owned()),
                        };
                        if let Some(refusal) = refusal {
                            let detail = format!(
                                "Modelica authoring source mirror `{root_id}` was not admitted: {refusal}"
                            );
                            result.error = Some(detail.clone());
                            handle.fail_admitted_source_root(&lease, detail.clone());
                            bevy::log::error!("[source-roots] {detail}");
                            notices.write(ModelicaNotice {
                                level: NoticeLevel::Error,
                                text: detail.clone(),
                            });
                        }
                    }
                    if roots.complete_load(
                        &root_id,
                        operation_id,
                        result.loaded_source_root_namespaces.clone(),
                        result.loaded_source_root_sources.clone(),
                        result.error.clone(),
                    ) {
                        match roots.state(&root_id) {
                            Some(lunco_modelica_source_roots::LoadState::Ready) => {
                                bevy::log::info!(
                                    "[source-roots] `{}` is now Ready namespaces={:?}",
                                    root_id,
                                    result.loaded_source_root_namespaces
                                );
                            }
                            Some(lunco_modelica_source_roots::LoadState::Failed(error)) => {
                                bevy::log::warn!(
                                    "[source-roots] `{}` load failed: {}",
                                    root_id,
                                    error
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
            // Status-bar projection of this load result is handled by the
            // reactive UI observer of `SourceRootRegistry` — core only sets the
            // registry state above.
            continue;
        }

        if result.entity == Entity::PLACEHOLDER {
            let msg = "Simulation worker crashed and restarted.";
            warn!("{msg}");
            notices.write(ModelicaNotice {
                level: NoticeLevel::Error,
                text: msg.to_string(),
            });
            continue;
        }

        let lifecycle_result = result.is_new_model || result.is_parameter_update || result.is_reset;
        // Restoring a component cannot revive a faulted participant through an
        // already queued worker result. Scene teardown retires this fault.
        if faults
            .as_deref()
            .and_then(|faults| faults.first.as_ref())
            .is_some_and(|fault| {
                fault.kind == "modelica-variables-missing" && fault.entity == Some(result.entity)
            })
        {
            if let Ok((_, _, _, _, _, _, _, Some(mut completion))) = q_models.get_mut(result.entity)
            {
                completion.complete(Err("Modelica participant variable state is faulted".into()));
            }
            continue;
        }
        if let Ok((_, mut model, variables, source, epoch, global_id, component, mut completion)) =
            q_models.get_mut(result.entity)
        {
            if let Some(completion) = completion.as_deref_mut()
                && completion.session_id != model.session_id
            {
                completion.complete(Err("Modelica lifecycle session was superseded".into()));
            }
            // Terminal participants have no pending lifecycle operation. This
            // also protects participants beyond the first recorded scene fault.
            if lifecycle_result
                && model.last_error.is_some()
                && !model.is_compiling
                && !model.is_stepping
            {
                if let Some(completion) = completion.as_deref_mut() {
                    completion.complete(Err(model
                        .last_error
                        .clone()
                        .expect("terminal error checked")));
                }
                continue;
            }
            if source.is_some_and(|source| {
                !source.is_current(
                    workspace.as_deref().map(|workspace| &workspace.0),
                    replication.as_ref(),
                )
            }) {
                if let Some(completion) = completion.as_deref_mut() {
                    completion.complete(Err("Modelica lifecycle source owner retired".into()));
                }
                continue;
            }
            if epoch.is_some_and(|epoch| result.session_id < epoch.0) {
                if let Some(completion) = completion.as_deref_mut()
                    && epoch.is_some_and(|epoch| completion.session_id < epoch.0)
                {
                    completion.complete(Err("Modelica lifecycle session was retired".into()));
                }
                continue;
            }
            // ALWAYS check session ID before resetting is_stepping
            // Stale results must NOT reset the flag.
            if result.session_id < model.session_id {
                if lifecycle_result {
                    warn!(
                        "[Modelica] ignoring stale lifecycle result for `{}`: result session {} < model session {}",
                        model.model_name, result.session_id, model.session_id
                    );
                }
                continue;
            }
            let Some(mut variables) = variables else {
                reject_modelica_observation(
                    result.entity,
                    &mut model,
                    faults.as_deref_mut(),
                    "modelica-variables-missing",
                    "required ModelicaVariables state is absent".to_owned(),
                );
                if let Some(completion) = completion.as_deref_mut() {
                    completion.complete(Err("Modelica participant has no variable state".into()));
                }
                continue;
            };
            let mut variables_changed = false;
            if result.session_id > model.session_id {
                let detail = format!(
                    "Modelica worker returned future session {} for `{}` (current session {})",
                    result.session_id, model.model_name, model.session_id
                );
                warn!("[Modelica] protocol violation: {detail}");
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "modelica-session-protocol-violation",
                        Some(result.entity),
                        model.model_name.clone(),
                        detail.clone(),
                    );
                }
                model.in_flight_step = None;
                model.pending_step_inputs = None;
                model.is_stepping = false;
                model.paused = true;
                model.is_compiled = false;
                model.live_solver_snapshot = None;
                model.variable_metadata = None;
                if let Some(completion) = completion.as_deref_mut() {
                    completion.complete(Err(detail.clone()));
                }
                model.last_error = Some(detail);
                continue;
            }

            // A session fences worker commands, while the document generation
            // fences the source snapshot that produced a compile artifact. A
            // user can edit the document while Rumoca is compiling; accepting
            // that older stepper would let a later FixedUpdate advance against
            // equations that no longer match the authoritative document.
            if (result.is_new_model || result.is_parameter_update)
                && model.pending_generation != 0
                && !model.document.is_unassigned()
            {
                let current_generation = documents
                    .as_ref()
                    .and_then(|registry| registry.host(model.document))
                    .map(|host| host.document().generation_owned());
                let Some(current_generation) = current_generation else {
                    let detail = format!(
                        "Modelica source document {} closed before compile session {} completed",
                        model.document, model.session_id
                    );
                    warn!("[Modelica] {detail}");
                    notices.write(ModelicaNotice {
                        level: NoticeLevel::Error,
                        text: detail.clone(),
                    });
                    if let Some(cs) = compile_states.as_mut() {
                        cs.mark_finished(model.document, lunco_doc::CompileState::Error);
                        cs.set_error_message(model.document, detail.clone());
                    }
                    let active = model.resume_after_compile
                        || participants.as_deref().is_some_and(|participants| {
                            participants.requires_barrier(result.entity)
                        });
                    if active {
                        if let Some(faults) = faults.as_deref_mut() {
                            faults.raise(
                                "modelica-compile-source-closed",
                                Some(result.entity),
                                model.model_name.clone(),
                                detail.clone(),
                            );
                        }
                    }
                    model.in_flight_step = None;
                    model.pending_step_inputs = None;
                    model.is_stepping = false;
                    model.is_compiling = false;
                    model.is_compiled = false;
                    model.paused = true;
                    model.resume_after_compile = false;
                    if let Some(completion) = completion.as_deref_mut() {
                        completion.complete(Err(detail.clone()));
                    }
                    model.last_error = Some(detail);
                    continue;
                };
                if current_generation != model.pending_generation {
                    let active = model.resume_after_compile;
                    let detail = format!(
                        "discarded stale Modelica compile for `{}` (compiled generation {}, current generation {})",
                        model.model_name, model.pending_generation, current_generation,
                    );
                    warn!("[Modelica] {detail}");
                    if let Some(completion) = completion.as_deref_mut() {
                        completion.complete(Err(detail.clone()));
                    }
                    notices.write(ModelicaNotice {
                        level: NoticeLevel::Warn,
                        text: detail,
                    });
                    if let Some(cs) = compile_states.as_mut() {
                        cs.mark_finished(model.document, lunco_doc::CompileState::Idle);
                        cs.clear_error(model.document);
                    }
                    model.in_flight_step = None;
                    model.pending_step_inputs = None;
                    model.is_stepping = false;
                    model.is_compiling = false;
                    model.is_compiled = false;
                    model.last_error = None;
                    // Preserve the user's run intent. The lifecycle admission
                    // pass will request the now-current revision; paused,
                    // manually compiled models remain paused and await an
                    // explicit compile request.
                    model.paused = !active;
                    continue;
                }
            }

            if let Some(phase) = result.preparation_phase.as_ref() {
                if model.pending_generation != 0
                    && !model.document.is_unassigned()
                    && documents
                        .as_ref()
                        .and_then(|registry| registry.host(model.document))
                        .map(|host| host.document().generation_owned())
                        != Some(model.pending_generation)
                {
                    continue;
                }
                use lunco_modelica_runtime::ModelicaPreparationPhase;
                let detail = match phase {
                    ModelicaPreparationPhase::QueuedForCompilation => {
                        model.construction_profile = None;
                        "queued for compilation".to_owned()
                    }
                    ModelicaPreparationPhase::ConstructingSession => {
                        "constructing Rumoca simulation session".to_owned()
                    }
                    ModelicaPreparationPhase::LiveSolverConstructed(profile) => {
                        model.construction_profile = Some(*profile);
                        bevy::log::info!(model = %model.model_name,
                            queue_wait_ns = ?profile.queue_wait_ns,
                            session_ns = profile.session_ns,
                            metadata_ns = profile.metadata_ns,
                            initial_observation_ns = profile.initial_observation_ns,
                            "[modelica-runtime] live solver construction phases completed");
                        format!(
                            "live initialization finished: solver {:.1} ms, metadata {:.1} ms, initial observation {:.1} ms",
                            profile.session_ns as f64 / 1e6,
                            profile.metadata_ns as f64 / 1e6,
                            profile.initial_observation_ns as f64 / 1e6
                        )
                    }
                };
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Info,
                    text: format!("[{}] {detail}", model.model_name),
                });
                continue;
            }

            if (result.is_new_model || result.is_parameter_update)
                && result.error.is_none()
                && let Some(snapshot) = model.source_snapshot.as_ref()
            {
                let staleness = match documents.as_deref().zip(source) {
                    Some((documents, primary)) => lunco_modelica_core::source_snapshot::staleness(
                        snapshot,
                        documents,
                        primary,
                        workspace.as_deref().map(|workspace| &workspace.0),
                        replication.as_ref(),
                        source_roots.as_deref(),
                    ),
                    None => Err("its source document or runtime owner is gone".to_owned()),
                };
                if let Err(change) = staleness {
                    result.error = Some(format!(
                        "Modelica source closure changed before session installation ({change}); compile the current sources"
                    ));
                    result.detected_symbols.clear();
                    result.outputs.clear();
                }
            }

            if lifecycle_result && result.error.is_none() && result.variable_metadata.is_none() {
                result.error = Some(
                    "Modelica worker omitted the checked scalar metadata inventory".to_owned(),
                );
                result.detected_symbols.clear();
                result.outputs.clear();
            }
            if lifecycle_result && result.error.is_none() {
                if result.checked_interface.is_none() {
                    result.error =
                        Some("Modelica worker omitted its checked parameter interface".into());
                } else if result.is_reset
                    && result
                        .checked_interface
                        .as_ref()
                        .is_some_and(|interface| interface.model_name != model.model_name)
                {
                    result.error =
                        Some("Modelica reset returned a different compiled source target".into());
                } else if let Some(missing) = result.detected_parameter_names.iter().find(|name| {
                    !result
                        .detected_symbols
                        .iter()
                        .any(|(symbol, value)| symbol == *name && value.is_finite())
                }) {
                    result.error = Some(format!(
                        "Modelica worker omitted initialized parameter '{missing}'"
                    ));
                }
                if result.error.is_some() {
                    result.detected_symbols.clear();
                    result.outputs.clear();
                }
            }

            // Retain the worker's resolved plan only after session fencing.
            // Compile results also pass the source-generation check above;
            // step-transaction failures below clear the snapshot before this
            // system returns. Failures cannot leave facts for a dead stepper.
            let take_over = if lifecycle_result {
                model.take_over.take()
            } else {
                None
            };
            if take_over.is_some()
                && let Some(error) = result.error.take()
            {
                // The worker still runs the previous model, under this session.
                take_overs.write(lunco_modelica_runtime::ModelicaTakeOverFinished {
                    entity: result.entity,
                    result: Err(error),
                });
                continue;
            }
            let taken_over = take_over.is_some();
            if let Some(lunco_modelica_runtime::ModelicaTakeOver::Started {
                model_name,
                source_uri,
            }) = take_over
            {
                model.model_name = model_name;
                model.source_uri = source_uri;
                model.resume_after_compile = !model.paused;
            }

            if result.error.is_some() {
                model.live_solver_snapshot = None;
                model.checked_interface = None;
                model.construction_profile = None;
                model.variable_metadata = None;
            } else if lifecycle_result {
                model.live_solver_snapshot = result.live_solver_snapshot.clone();
                model.checked_interface = result.checked_interface.clone();
            } else if let Some(snapshot) = result.live_solver_snapshot.as_ref() {
                model.live_solver_snapshot = Some(snapshot.clone());
            }

            // A plain result is a response to exactly one master-issued Step.
            // Validate its sequence and communication point before clearing the
            // in-flight flag or touching the model clock. This is the local
            // equivalent of an FMI master's `doStep` transaction fence.
            let _admission = (!lifecycle_result).then(|| {
                bevy::log::info_span!("modelica_admit_step_result", entity = ?result.entity)
                    .entered()
            });
            let mut failed_step_target = None;
            let accepted_step = if !lifecycle_result {
                let Some(in_flight) = model.in_flight_step.as_ref() else {
                    let detail = format!(
                        "Modelica worker returned step {} for `{}` without an in-flight request",
                        result
                            .step_id
                            .map_or_else(|| "<missing>".to_string(), |id| id.to_string()),
                        model.model_name
                    );
                    warn!("[Modelica] protocol violation: {detail}");
                    if let Some(faults) = faults.as_deref_mut() {
                        faults.raise(
                            "modelica-step-protocol-violation",
                            Some(result.entity),
                            model.model_name.clone(),
                            detail.clone(),
                        );
                    }
                    model.is_stepping = false;
                    model.paused = true;
                    model.is_compiled = false;
                    model.live_solver_snapshot = None;
                    model.variable_metadata = None;
                    model.last_error = Some(detail);
                    continue;
                };
                let identity_matches = result.step_id == Some(in_flight.step_id);
                let endpoint_matches = result.error.is_some()
                    || (result.new_time.is_finite()
                        && communication_times_close(result.new_time, in_flight.stop_time));
                if !identity_matches || !endpoint_matches {
                    let detail = format!(
                        "Modelica worker returned invalid step transaction for `{}`: step_id={:?}, expected {}, new_time={:.12}, expected_stop={:.12}",
                        model.model_name,
                        result.step_id,
                        in_flight.step_id,
                        result.new_time,
                        in_flight.stop_time,
                    );
                    warn!("[Modelica] protocol violation: {detail}");
                    if let Some(faults) = faults.as_deref_mut() {
                        faults.raise(
                            "modelica-step-protocol-violation",
                            Some(result.entity),
                            model.model_name.clone(),
                            detail.clone(),
                        );
                    }
                    model.in_flight_step = None;
                    model.pending_step_inputs = None;
                    model.is_stepping = false;
                    model.paused = true;
                    model.is_compiled = false;
                    model.live_solver_snapshot = None;
                    model.variable_metadata = None;
                    model.last_error = Some(detail);
                    continue;
                }
                if let (Some(diagnostics), Some(worker_duration_ns)) = (
                    step_diagnostics.as_deref_mut(),
                    result.worker_step_duration_ns,
                ) {
                    diagnostics.record_step(
                        result.entity,
                        result.session_id,
                        worker_duration_ns,
                        in_flight.submitted_at.elapsed().as_nanos() as u64,
                        result.worker_backlog_count,
                    );
                }
                let in_flight = model
                    .in_flight_step
                    .take()
                    .expect("the validated step transaction remains live through admission");
                if result.error.is_some() {
                    failed_step_target = Some(in_flight.stop_time);
                }
                result.error.is_none().then_some(in_flight)
            } else {
                // A lifecycle transition supersedes any older transaction only
                // after its session has advanced. It starts a fresh sequence.
                if let Some(diagnostics) = step_diagnostics.as_deref_mut() {
                    diagnostics.begin_session(result.entity, result.session_id);
                }
                model.in_flight_step = None;
                // A take-over happens at a communication point: the input
                // sample latched there belongs to the interval that follows.
                if !taken_over {
                    model.pending_step_inputs = None;
                }
                model.last_accepted_step = None;
                model.next_step_id = 1;
                None
            };

            if result.error.is_none()
                && let Some(metadata) = result.variable_metadata
            {
                model.variable_metadata = Some(std::sync::Arc::new(metadata));
            }

            let outputs = result.outputs;

            if lifecycle_result {
                info!(
                    "[Modelica] applying lifecycle result for `{}`: result session {} model session {} new={} update={} reset={} error={}",
                    model.model_name,
                    result.session_id,
                    model.session_id,
                    result.is_new_model,
                    result.is_parameter_update,
                    result.is_reset,
                    result.error.is_some()
                );
            }

            model.is_stepping = false;
            // Compile-shaped results (new model / parameter update /
            // reset) close out the corresponding `is_compiling` window
            // the execution dispatcher opened for the worker operation. Step results don't
            // touch this flag — they were never compile-flagged.
            if result.is_new_model || result.is_parameter_update || result.is_reset {
                model.is_compiling = false;
            }

            // Forward log messages to console via bevy_workbench's console system
            if let Some(msg) = &result.log_message {
                debug!("[Modelica] {msg}");
                // Only forward lifecycle notes (compile / reset / param
                // update). Skip the per-Step logs so the console doesn't
                // flood at 60 Hz.
                if result.is_new_model || result.is_reset || result.is_parameter_update {
                    notices.write(ModelicaNotice {
                        level: NoticeLevel::Info,
                        text: format!("[{}] {msg}", model.model_name),
                    });
                }
            }

            // Transition compile state for this entity's document, but only on
            // compile-shaped lifecycle results (new-model / parameter-update /
            // reset) — the same grouping the `is_compiling` and log blocks above
            // use. Plain Step results arrive continuously and must not clobber
            // Ready/Error classifications. `is_reset` MUST be included: a
            // successful reset means the model re-initialised healthy, so it has
            // to reconcile `state` back to `Ready`. Without it, the success
            // branch below still clears the diagnostics list while `state` stays
            // `Error`, leaving the UI stuck on a red "compilation failed" chip
            // with no underlying message.
            let is_compile_result =
                result.is_new_model || result.is_parameter_update || result.is_reset;
            if is_compile_result && !model.document.is_unassigned() {
                let new_state = if result.error.is_some() {
                    lunco_doc::CompileState::Error
                } else {
                    lunco_doc::CompileState::Ready
                };
                if let Some(cs) = compile_states.as_mut() {
                    let elapsed = cs.mark_finished(model.document, new_state);
                    if let Some(dur) = elapsed {
                        let ms = dur.as_secs_f64() * 1000.0;
                        let human = if ms >= 1000.0 {
                            format!("{:.2} s", ms / 1000.0)
                        } else {
                            format!("{:.0} ms", ms)
                        };
                        match new_state {
                            lunco_doc::CompileState::Error => {
                                warn!(
                                    "[Modelica] Compile finished with error for `{}` in {}",
                                    model.model_name, human
                                );
                                notices.write(ModelicaNotice {
                                    level: NoticeLevel::Error,
                                    text: format!(
                                        "⏹ Compile FAILED: '{}' in {}",
                                        model.model_name, human
                                    ),
                                });
                            }
                            lunco_doc::CompileState::Ready => {
                                debug!(
                                    "[Modelica] Compile finished for `{}` in {}",
                                    model.model_name, human
                                );
                                notices.write(ModelicaNotice {
                                    level: NoticeLevel::Info,
                                    text: format!(
                                        "✓ Compile finished: '{}' in {}",
                                        model.model_name, human
                                    ),
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }

            if let Some(err) = &result.error {
                if let Some(cs) = compile_states.as_mut() {
                    // Carry structured located diagnostics when the worker
                    // shipped them (compile failures) so the panel can
                    // render click-to-source rows; empty for solver/reset
                    // errors falls back to the flat `err` string.
                    let mut diags = if result.compile_diagnostics.is_empty() {
                        vec![lunco_doc::Diagnostic::message_only(err.clone())]
                    } else {
                        result.compile_diagnostics.clone()
                    };
                    include_compile_explanation(&mut diags, err);
                    cs.set_error(model.document, diags);
                }
                if result.is_new_model
                    && model.resume_after_compile
                    && participants
                        .as_deref()
                        .is_some_and(|participants| participants.requires_barrier(result.entity))
                {
                    if let Some(faults) = faults.as_deref_mut() {
                        faults.raise(
                            "modelica-compile-failed",
                            Some(result.entity),
                            model.model_name.clone(),
                            err.clone(),
                        );
                    }
                }
                warn!("[Modelica] {err}");
                // Starting a model includes compilation, solver construction
                // and its initial observation. Keep that failure distinct from
                // a failed step of an already-running model in Recent Events.
                let prefix = if result.is_new_model {
                    "Model startup failed"
                } else if result.is_parameter_update {
                    "Parameter update error"
                } else if result.is_reset {
                    "Reset error"
                } else {
                    "Solver error"
                };
                let detail = if result.step_id.is_some() {
                    failed_modelica_step_detail(&model, failed_step_target, &variables, err)
                } else {
                    err.clone()
                };
                notices.write(ModelicaNotice {
                    level: NoticeLevel::Error,
                    text: format!("[{}] {prefix}: {detail}", model.model_name),
                });
                // A failed in-flight solver step has no valid replacement
                // state. It is a terminal shared-simulation fault, not a
                // reason to release the barrier and let Avian/Rhai continue
                // against stale Modelica outputs. Compile/reset/parameter
                // diagnostics remain scoped to their document lifecycle; only
                // an error on an already-running step reaches this terminal
                // runtime boundary.
                if !lifecycle_result {
                    if let Some(faults) = faults.as_deref_mut() {
                        faults.raise(
                            "modelica-step-failed",
                            Some(result.entity),
                            model.model_name.clone(),
                            detail.clone(),
                        );
                    }
                }
                model.paused = true;
                // A failed Compile/Step must not silently auto-play on a
                // later, unrelated successful compile: clear the resume
                // intent that an earlier `RunActiveModel` may have set.
                model.resume_after_compile = false;
                // Solver errors destroy the stepper in the worker
                // (lib.rs ~1176 removes it). Clear the flag so the
                // next Run after the user fixes things triggers a
                // fresh Compile rather than a doomed Step. Compile
                // errors flip this in the `is_new_model` block below.
                model.is_compiled = false;
                model.last_error = Some(detail);
            } else {
                model.last_error = None;
                if let Some(cs) = compile_states.as_mut()
                    && cs
                        .get(model.document)
                        .is_some_and(|entry| !entry.diagnostics.is_empty())
                {
                    cs.clear_error(model.document);
                }
            }

            if lifecycle_result {
                let inputs = if result.is_new_model {
                    result.detected_input_names.iter().cloned().collect()
                } else {
                    model.compiled_variables.inputs().clone()
                };
                model.compiled_variables =
                    std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                        inputs,
                        result.detected_parameter_names.iter().cloned().collect(),
                    ));
                model.parameters = result
                    .detected_symbols
                    .iter()
                    .filter(|(name, _)| model.compiled_variables.parameters().contains(name))
                    .cloned()
                    .collect();
            }
            if result.is_new_model || result.is_parameter_update {
                variables_changed |= !variables.values().is_empty();
                variables.bypass_change_detection().clear();
                // A successful Compile leaves the model PAUSED/ready — we do
                // NOT auto-start a live realtime sim. The one exception is
                // `RunActiveModel`, which set `resume_after_compile = true`
                // before triggering the compile; in that case we unpause here
                // so the user-requested play begins as soon as the stepper is
                // installed. `is_compiled = true` records that the worker
                // installed a stepper. We promote `pending_generation` (the
                // generation captured at dispatch) to `compiled_generation` so
                // staleness checks see the model as up to date.
                if result.error.is_none() {
                    model.compiled_generation = if model.pending_generation != 0 {
                        model.pending_generation
                    } else if !model.document.is_unassigned() {
                        documents
                            .as_ref()
                            .and_then(|registry| registry.host(model.document))
                            .map(|host| host.document().generation_owned())
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    model.paused = inactive.contains(result.entity) || !model.resume_after_compile;
                    model.resume_after_compile = false;
                    // Worker has installed a stepper for this entity.
                    // `spawn_modelica_requests` now admits its next fixed step.
                    model.is_compiled = true;
                } else {
                    model.is_compiled = false;
                }

                // Preserve explicit authored values, then seed omitted inputs
                // from the worker's initialized solver observation. Library
                // member defaults are already applied there; inventing zeros
                // here would overwrite them on the first simulation step.
                let ui_inputs = std::mem::take(&mut model.inputs);
                if result.error.is_none()
                    && let Some(mut component) = component
                {
                    component.parameters = model
                        .parameters
                        .iter()
                        .map(|(name, value)| (name.clone(), *value))
                        .collect();
                }
                for name in &result.detected_input_names {
                    if let Some(value) = ui_inputs.get(name).copied().or_else(|| {
                        result
                            .detected_symbols
                            .iter()
                            .find(|(symbol, _)| symbol == name)
                            .map(|(_, value)| *value)
                    }) {
                        model.inputs.insert(name.clone(), value);
                    }
                }
                for (name, val) in ui_inputs {
                    model.inputs.entry(name).or_insert(val);
                }

                if !taken_over {
                    model.clear_clock();
                }

                info!(
                    "[Modelica] lifecycle state for `{}`: compiled={} compiling={} stepping={} paused={}",
                    model.model_name,
                    model.is_compiled,
                    model.is_compiling,
                    model.is_stepping,
                    model.paused
                );
            } else if result.is_reset {
                model.clear_clock();
                if result.error.is_none() {
                    model.paused = inactive.contains(result.entity) || !model.resume_after_compile;
                    model.resume_after_compile = false;
                }
                variables_changed |= !variables.values().is_empty();
                variables.bypass_change_detection().clear();
                // Inputs retain their admitted owner; parameters above come
                // from this reset's initialized observation.
            }

            let admitted = {
                let snapshot = variables.bypass_change_detection();
                if result.detected_symbols.is_empty() {
                    snapshot.admit_observation(&model.compiled_variables, &outputs)
                } else {
                    // Initialization and step rows have distinct ordered layouts.
                    // Prove both complete batches finite before committing either.
                    let initial = result
                        .detected_symbols
                        .iter()
                        .map(|(name, value)| (rumoca_core::VarName::intern(name), *value))
                        .collect::<Vec<_>>();
                    if let Some((name, value)) =
                        outputs.iter().find(|(_, value)| !value.is_finite())
                    {
                        Err(format!("non-finite Modelica observation '{name}': {value}"))
                    } else {
                        snapshot
                            .admit_observation(&model.compiled_variables, &initial)
                            .and_then(|changed| {
                                snapshot
                                    .admit_observation(&model.compiled_variables, &outputs)
                                    .map(|published| changed || published)
                            })
                    }
                }
            };
            match admitted {
                Ok(changed) => variables_changed |= changed,
                Err(detail) => {
                    reject_modelica_observation(
                        result.entity,
                        &mut model,
                        faults.as_deref_mut(),
                        "invalid-modelica-observation",
                        detail,
                    );
                    continue;
                }
            }
            if variables_changed {
                variables.set_changed();
            }

            // CQ-524: only advance the model clock on a genuine step or
            // compile/reset result. Pure acks (LoadSourceRoot → carries
            // `loaded_source_root_id`; worker-panic/error reports → carry
            // `error`) all set `new_time = 0.0`; assigning that would
            // momentarily zero a running sim's clock. An errored step also
            // didn't progress, so leave the clock where it was.
            if result.error.is_none() && result.loaded_source_root_id.is_none() {
                if let Some(in_flight) = &accepted_step {
                    model.communication_tick = in_flight.stop_tick;
                }
                model.current_time = result.new_time;
                model.last_step_time = result.new_time;
                if let Err(error) = model.reset_communication_schedule(&timeline) {
                    model.paused = true;
                    model.is_compiled = false;
                    model.live_solver_snapshot = None;
                    model.variable_metadata = None;
                    model.last_error = Some(error.clone());
                    if let Some(faults) = faults.as_deref_mut() {
                        faults.raise(
                            "invalid-modelica-communication-period",
                            Some(result.entity),
                            model.model_name.clone(),
                            error,
                        );
                    }
                }
            }
            if let Some(in_flight) = accepted_step {
                let sample = lunco_modelica_runtime::ModelicaStepSample {
                    session_id: model.session_id,
                    step_id: in_flight.step_id,
                    input_time_s: in_flight.start_time,
                    output_time_s: result.new_time,
                    inputs: in_flight.sampled_inputs,
                    outputs,
                };
                debug!(
                    target: "lunco_modelica_worker::step_audit",
                    entity = ?result.entity,
                    api_id = ?global_id.map(lunco_core::GlobalEntityId::get),
                    model = %model.model_name,
                    session_id = sample.session_id,
                    step_id = sample.step_id,
                    input_time_s = sample.input_time_s,
                    output_time_s = sample.output_time_s,
                    input_fingerprint = %format_args!("{:016x}", scalar_sample_fingerprint(sample.inputs.iter().map(|(name, value)| (name.as_str(), *value)))),
                    output_fingerprint = %format_args!("{:016x}", scalar_sample_fingerprint(sample.outputs.iter().map(|(name, value)| (name.as_str(), *value)))),
                    "accepted Modelica communication sample"
                );
                bevy::log::trace!(
                    target: "lunco_modelica_worker::step_audit",
                    entity = ?result.entity,
                    api_id = ?global_id.map(lunco_core::GlobalEntityId::get),
                    model = %model.model_name,
                    sample = ?sample,
                    "accepted Modelica communication values"
                );
                model.last_accepted_step = Some(sample);
            }
            if (result.is_new_model || result.is_reset)
                && let Some(completion) = completion.as_deref_mut()
                && completion.session_id == result.session_id
            {
                let outcome = match model.last_error.as_ref() {
                    Some(error) => Err(error.clone()),
                    None if model.is_compiled => {
                        Ok(lunco_modelica_runtime::ModelicaLifecycleReceipt {
                            entity: result.entity,
                            session_id: model.session_id,
                            generation: model.compiled_generation,
                        })
                    }
                    None => Err("Modelica compile did not install a checked session".into()),
                };
                completion.complete(outcome);
            }
            if (result.is_new_model || result.is_parameter_update)
                && result.error.is_none()
                && model.is_compiled
            {
                if taken_over {
                    take_overs.write(lunco_modelica_runtime::ModelicaTakeOverFinished {
                        entity: result.entity,
                        result: Ok(()),
                    });
                } else {
                    session_starts.write(ModelicaSessionStarted {
                        entity: result.entity,
                        session_id: model.session_id,
                    });
                }
            }
        } else if lifecycle_result {
            warn!(
                "[Modelica] dropped lifecycle result for missing entity {:?}: session {} new={} update={} reset={}",
                result.entity,
                result.session_id,
                result.is_new_model,
                result.is_parameter_update,
                result.is_reset
            );
        }
    }

    if let Some(error) = transport_failure {
        let first = worker_failure.as_deref_mut().is_none_or(|failure| {
            if failure.0.is_some() {
                false
            } else {
                failure.0 = Some(error.clone());
                true
            }
        });
        if first {
            bevy::log::error!("[Modelica] {error}");
            notices.write(ModelicaNotice {
                level: NoticeLevel::Error,
                text: error.clone(),
            });
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "modelica-worker-failed",
                    None,
                    "Modelica worker",
                    error.clone(),
                );
            }
            for (entity, mut model, _, _, _, _, _, completion) in &mut q_models {
                if let Some(mut completion) = completion {
                    completion.complete(Err(error.clone()));
                }
                model.paused = true;
                model.is_compiling = false;
                model.is_compiled = false;
                model.is_stepping = false;
                model.in_flight_step = None;
                model.pending_step_inputs = None;
                model.resume_after_compile = false;
                model.live_solver_snapshot = None;
                model.variable_metadata = None;
                model.last_error = Some(error.clone());
                if let Some(states) = compile_states.as_deref_mut() {
                    states.set_error_message(model.document, error.clone());
                }
                if let Some(diagnostics) = step_diagnostics.as_deref_mut() {
                    diagnostics.remove(entity);
                }
            }
            if let Some(roots) = source_roots.as_deref_mut() {
                for root in roots.roots.values_mut() {
                    if matches!(
                        root.state,
                        lunco_modelica_source_roots::LoadState::Loading { .. }
                            | lunco_modelica_source_roots::LoadState::Ready
                    ) {
                        root.state = lunco_modelica_source_roots::LoadState::Failed(error.clone());
                    }
                }
            }
        }
    }

    // A result landing is the only release edge for the coupling barrier.
    // Admission precedes clock projection; outstanding participants keep it held.
    if let Some(mut coupling) = coupling {
        coupling.held = q_models.iter().any(|(entity, model, _, _, _, _, _, _)| {
            let shared_clock_participant = participants
                .as_deref()
                .is_none_or(|participants| participants.requires_barrier(entity));
            *result_admission == ModelResultAdmission::BeforeNextStep
                && shared_clock_participant
                && ((model.in_flight_step.is_some() && model.in_flight_step_is_due())
                    || model.take_over.is_some()
                    || (!model.paused
                        && model.is_compiled
                        && model.is_stepping
                        && model.in_flight_step.is_none()))
        });
        if faults
            .as_deref()
            .is_some_and(lunco_core::RuntimeFaults::active)
        {
            coupling.held = true;
        }
    }
}

#[cfg(test)]
mod compile_fault_tests {
    use super::*;

    #[test]
    fn a_page_that_follows_a_host_steps_on_without_its_model_results() {
        use lunco_core_runtime::{SimTick, SimulationBarrier};
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<SimulationBarrier>()
            .init_resource::<SimTick>()
            .init_resource::<CosimLag>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .insert_resource(lunco_core_session::NetworkRole::Client)
            .add_systems(PreUpdate, select_model_result_admission)
            .add_systems(First, handle_modelica_responses)
            .add_systems(FixedLast, spawn_modelica_requests);
        let (tx_result, rx_result) = crossbeam_channel::unbounded();
        let (tx_command, commands) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: tx_command,
            rx: rx_result,
        });
        let entity = app
            .world_mut()
            .spawn((
                ModelicaModel {
                    session_id: 1,
                    next_step_id: 1,
                    is_compiled: true,
                    paused: false,
                    ..Default::default()
                },
                ModelicaVariables::default(),
                lunco_core_session::OwnedLocally,
            ))
            .id();
        app.world_mut().run_schedule(PreUpdate);
        let step_to = |app: &mut App, tick: u64| {
            app.world_mut().resource_mut::<SimTick>().0 = tick;
            app.world_mut().run_schedule(FixedLast);
            assert!(!app.world().resource::<SimulationBarrier>().held);
        };
        // One step is under way while the page goes on for three more ticks.
        for tick in 1..=4 {
            step_to(&mut app, tick);
        }
        let ModelicaCommand::Step {
            step_id, stop_time, ..
        } = commands.try_recv().unwrap()
        else {
            panic!("the first command is a step");
        };
        assert!(commands.try_recv().is_err(), "one step at a time");
        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(step_id),
                new_time: stop_time,
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        assert!(!app.world().resource::<SimulationBarrier>().held);
        step_to(&mut app, 5);
        let ModelicaCommand::Step { start_time, dt, .. } = commands.try_recv().unwrap() else {
            panic!("the second command is a step");
        };
        let secs_per_tick = stop_time;
        assert_eq!(start_time, stop_time);
        assert!((dt - 4.0 * secs_per_tick).abs() < 1e-9, "{dt}");

        // The host takes the object over: the model now only feeds the picture.
        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(step_id + 1),
                new_time: start_time + dt,
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        app.world_mut()
            .entity_mut(entity)
            .remove::<lunco_core_session::OwnedLocally>();
        let mut tick = 5;
        let shown = loop {
            tick += 1;
            step_to(&mut app, tick);
            if let Ok(ModelicaCommand::Step { dt, .. }) = commands.try_recv() {
                break dt;
            }
            assert!(tick < 100, "a shown model still advances");
        };
        assert!(shown >= SHOWN_MODEL_PERIOD_SECS, "{shown}");
        assert!(
            shown < SHOWN_MODEL_PERIOD_SECS + 2.0 * secs_per_tick,
            "{shown}"
        );
    }

    /// A world with one running model that exchanges every `period` ticks.
    fn world_with_slow_model(
        period: f64,
    ) -> (
        App,
        Entity,
        crossbeam_channel::Receiver<ModelicaCommand>,
        crossbeam_channel::Sender<ModelicaResult>,
    ) {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .init_resource::<lunco_core_runtime::SimTick>()
            .init_resource::<CosimLag>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses)
            .add_systems(FixedLast, spawn_modelica_requests);
        let (results, received) = crossbeam_channel::unbounded();
        let (commands, requests) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: commands,
            rx: received,
        });
        let secs_per_tick = app
            .world()
            .resource::<lunco_core_runtime::SimulationTimeline>()
            .secs_per_tick();
        let entity = app
            .world_mut()
            .spawn((
                ModelicaModel {
                    session_id: 1,
                    next_step_id: 1,
                    is_compiled: true,
                    communication_period_secs: Some(period * secs_per_tick),
                    ..Default::default()
                },
                ModelicaVariables::default(),
            ))
            .id();
        (app, entity, requests, results)
    }

    fn run_tick(app: &mut App, tick: u64) -> bool {
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimTick>()
            .0 = tick;
        app.world_mut().run_schedule(FixedLast);
        app.world()
            .resource::<lunco_core_runtime::SimulationBarrier>()
            .held
    }

    #[test]
    fn a_slow_model_is_solved_while_its_interval_runs() {
        let (mut app, entity, requests, results) = world_with_slow_model(4.0);
        let time = |app: &App| {
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .current_time
        };
        assert!(!run_tick(&mut app, 1), "only the end of the interval waits");
        let Ok(ModelicaCommand::Step {
            step_id, stop_time, ..
        }) = requests.try_recv()
        else {
            panic!("the step leaves with the interval's first tick");
        };
        // The solver is early: the state must not show it before the fourth tick.
        results
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(step_id),
                new_time: stop_time,
                ..Default::default()
            })
            .unwrap();
        for tick in 2..=3 {
            app.world_mut().run_schedule(First);
            assert_eq!(time(&app), 0.0);
            assert!(!run_tick(&mut app, tick));
        }
        app.world_mut().run_schedule(First);
        assert!(run_tick(&mut app, 4), "the fourth tick closes the interval");
        assert_eq!(time(&app), 0.0);
        app.world_mut().run_schedule(First);
        assert_eq!(time(&app), stop_time);
        assert!(
            !app.world()
                .resource::<lunco_core_runtime::SimulationBarrier>()
                .held
        );
        assert!(requests.try_recv().is_err(), "one step for each interval");

        // A late solver: the end of the next interval waits for it.
        for tick in 5..=7 {
            assert!(!run_tick(&mut app, tick));
        }
        assert!(run_tick(&mut app, 8));
        app.world_mut().run_schedule(First);
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationBarrier>()
                .held
        );
        let Ok(ModelicaCommand::Step { start_time, dt, .. }) = requests.try_recv() else {
            panic!("the second interval has its own step");
        };
        assert_eq!(start_time, stop_time);
        assert!((dt - stop_time).abs() < 1e-12);
    }

    #[test]
    fn a_pause_inside_an_interval_lets_the_result_in() {
        let (mut app, entity, requests, results) = world_with_slow_model(4.0);
        run_tick(&mut app, 1);
        let Ok(ModelicaCommand::Step {
            step_id, stop_time, ..
        }) = requests.try_recv()
        else {
            panic!("a step is under way");
        };
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .paused = true;
        results
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(step_id),
                new_time: stop_time,
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        assert!(model.in_flight_step.is_none() && !model.is_stepping);
    }

    #[test]
    fn a_rate_change_inside_an_interval_moves_its_end() {
        let (mut app, entity, requests, results) = world_with_slow_model(4.0);
        run_tick(&mut app, 1);
        let Ok(ModelicaCommand::Step {
            step_id, stop_time, ..
        }) = requests.try_recv()
        else {
            panic!("a step is under way");
        };
        // Twice as many ticks a second: three ticks of time are six ticks now.
        let hz = app
            .world()
            .resource::<lunco_core_runtime::SimulationTimeline>()
            .hz();
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationTimeline>()
            .change_rate(lunco_core_runtime::SimTick(1), hz * 2.0)
            .unwrap();
        for tick in 2..=6 {
            assert!(!run_tick(&mut app, tick), "tick {tick}");
        }
        assert!(run_tick(&mut app, 7));
        results
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(step_id),
                new_time: stop_time,
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        assert_eq!(model.current_time, stop_time);
        assert_eq!(model.communication_tick, 7);
    }

    #[test]
    fn paused_in_flight_step_holds_until_its_exact_result_is_admitted() {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);
        let (results, received) = crossbeam_channel::unbounded();
        let (commands, _requests) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: commands,
            rx: received,
        });
        let entity = app
            .world_mut()
            .spawn((
                ModelicaModel {
                    model_name: "Plant".into(),
                    session_id: 1,
                    paused: true,
                    is_compiled: true,
                    is_stepping: true,
                    in_flight_step: Some(InFlightModelicaStep {
                        step_id: 1,
                        start_time: 0.0,
                        stop_time: 0.05,
                        stop_tick: 3,
                        sampled_inputs: Vec::new(),
                        submitted_at: web_time::Instant::now(),
                    }),
                    ..Default::default()
                },
                ModelicaVariables::default(),
            ))
            .id();
        app.world_mut().run_schedule(First);
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationBarrier>()
                .held
        );
        results
            .send(ModelicaResult {
                entity,
                session_id: 0,
                step_id: Some(1),
                new_time: 0.05,
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationBarrier>()
                .held
        );
        assert!(
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .in_flight_step
                .is_some()
        );
        results
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(1),
                new_time: 0.05,
                outputs: vec![("x".into(), 1.0)],
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        assert!(model.paused && !model.is_stepping && model.in_flight_step.is_none());
        assert_eq!(model.current_time, 0.05);
        assert_eq!(
            app.world()
                .get::<ModelicaVariables>(entity)
                .unwrap()
                .values()["x"],
            1.0
        );
        assert!(
            !app.world()
                .resource::<lunco_core_runtime::SimulationBarrier>()
                .held
        );
    }

    #[test]
    fn shared_output_labels_keep_textual_worker_wire_values() {
        // This is the external worker serialization boundary.
        let packet = ModelicaResult {
            outputs: vec![
                (
                    rumoca_core::VarName::from("nozzle.wall[2].T"),
                    1.2345678901234567,
                ),
                (rumoca_core::VarName::from("command"), -0.0),
            ],
            ..Default::default()
        };
        let wire = serde_json::to_value(&packet).unwrap();
        assert_eq!(
            wire["outputs"],
            serde_json::json!([["nozzle.wall[2].T", 1.2345678901234567], ["command", -0.0]])
        );
        let text_rows = packet
            .outputs
            .iter()
            .map(|(name, value)| (name.to_string(), *value))
            .collect::<Vec<_>>();
        assert_eq!(
            bincode::serde::encode_to_vec(&packet.outputs, bincode::config::standard()).unwrap(),
            bincode::serde::encode_to_vec(&text_rows, bincode::config::standard()).unwrap()
        );
        let encoded = bincode::serde::encode_to_vec(&packet, bincode::config::standard()).unwrap();
        let (decoded, consumed): (ModelicaResult, usize) =
            bincode::serde::decode_from_slice(&encoded, bincode::config::standard()).unwrap();
        assert_eq!(consumed, encoded.len());
        for ((name, value), (expected_name, expected_value)) in
            decoded.outputs.iter().zip(&packet.outputs)
        {
            assert_eq!(name, expected_name);
            assert_eq!(value.to_bits(), expected_value.to_bits());
        }
        let mut invalid = wire;
        invalid["outputs"][0][0] = serde_json::json!(42);
        assert!(serde_json::from_value::<ModelicaResult>(invalid).is_err());
    }

    #[test]
    fn communication_sample_fingerprint_retains_names_order_and_float_bits() {
        let sample = vec![("a".to_owned(), 0.0), ("bc".to_owned(), 1.0)];
        let fingerprint =
            scalar_sample_fingerprint(sample.iter().map(|(name, value)| (name.as_str(), *value)));
        for changed in [
            vec![("a".to_owned(), -0.0), ("bc".to_owned(), 1.0)],
            vec![("ab".to_owned(), 0.0), ("c".to_owned(), 1.0)],
            vec![("bc".to_owned(), 1.0), ("a".to_owned(), 0.0)],
            vec![
                ("a".to_owned(), 0.0),
                ("bc".to_owned(), f64::from_bits(1.0_f64.to_bits() + 1)),
            ],
        ] {
            assert_ne!(
                fingerprint,
                scalar_sample_fingerprint(
                    changed.iter().map(|(name, value)| (name.as_str(), *value))
                )
            );
        }
        assert_eq!(
            fingerprint,
            scalar_sample_fingerprint(sample.iter().map(|(name, value)| (name.as_str(), *value)))
        );
    }

    #[derive(Resource, Default)]
    struct CapturedCompileRequests(Vec<CompileRequested>);

    fn test_solver_snapshot() -> Arc<lunco_modelica_runtime::ModelicaLiveSolverSnapshot> {
        Arc::new(lunco_modelica_runtime::ModelicaLiveSolverSnapshot {
            admitted_library_revision: None,
            solver_id: "rk4".to_owned(),
            capabilities: lunco_modelica_runtime::ModelicaSolverCapabilities {
                usable_live: true,
                fixed_step: true,
                deterministic: true,
            },
            profile: lunco_modelica_runtime::ModelicaRuntimeProfile {
                live: true,
                predicted: false,
            },
            parameters: lunco_modelica_runtime::ModelicaSolverParameters {
                atol: 1.0e-8,
                rtol: 1.0e-8,
                h0: Some(1.0 / 60.0),
                t_start: 0.0,
                t_end: lunco_modelica_runtime::LIVE_CONDITION_SCAN_SPAN_SECS,
            },
            parameter_overrides: vec![("mass".to_owned(), 2.0)],
            initial_inputs: Vec::new(),
            initial_state_overrides: Vec::new(),
        })
    }

    fn capture_compile_requests(
        mut requests: MessageReader<CompileRequested>,
        mut captured: ResMut<CapturedCompileRequests>,
    ) {
        captured.0.extend(requests.read().cloned());
    }

    #[test]
    fn worker_failure_and_disconnect_retire_live_work_without_revival() {
        for explicit_failure in [false, true] {
            let mut app = App::new();
            app.add_message::<ModelicaNotice>()
                .add_message::<CompileRequested>()
                .add_message::<ModelicaSessionStarted>()
                .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
                .init_resource::<lunco_modelica_runtime::ModelicaWorkerFailure>()
                .init_resource::<lunco_core::RuntimeFaults>()
                .init_resource::<lunco_doc_bevy::DocumentDiagnostics>()
                .init_resource::<lunco_core_runtime::SimulationBarrier>()
                .init_resource::<ModelicaResponseBacklog>()
                .init_resource::<lunco_core_runtime::SimulationTimeline>()
                .init_resource::<ModelResultAdmission>()
                .add_systems(First, handle_modelica_responses);
            let (tx_result, rx_result) = crossbeam_channel::unbounded();
            let (tx_command, _rx_command) = crossbeam_channel::unbounded();
            app.insert_resource(ModelicaChannels {
                preparation_rx: crossbeam_channel::never(),
                tx: tx_command,
                rx: rx_result,
            });
            let document = lunco_doc::DocumentId::new(1);
            let entity = app
                .world_mut()
                .spawn(ModelicaModel {
                    model_name: "Plant".into(),
                    document,
                    session_id: 4,
                    is_compiling: true,
                    is_stepping: true,
                    is_compiled: true,
                    resume_after_compile: true,
                    live_solver_snapshot: Some(test_solver_snapshot()),
                    ..Default::default()
                })
                .id();
            if explicit_failure {
                tx_result
                    .send(ModelicaResult::worker_failure("thread admission failed"))
                    .unwrap();
                tx_result
                    .send(ModelicaResult {
                        entity,
                        session_id: 4,
                        is_new_model: true,
                        checked_interface: Some(crate::worker::test_checked_interface()),
                        variable_metadata: Some(std::collections::BTreeMap::new()),
                        live_solver_snapshot: Some(test_solver_snapshot()),
                        ..Default::default()
                    })
                    .unwrap();
            }
            drop(tx_result);
            app.world_mut().run_schedule(First);
            let failure = app
                .world()
                .resource::<lunco_modelica_runtime::ModelicaWorkerFailure>()
                .0
                .clone()
                .expect("worker failure retained");
            assert!(app.world().resource::<lunco_core::RuntimeFaults>().active());
            assert!(
                app.world()
                    .resource::<lunco_core_runtime::SimulationBarrier>()
                    .held
            );
            let model = app.world().get::<ModelicaModel>(entity).unwrap();
            assert!(model.paused);
            assert!(
                !model.is_compiling
                    && !model.is_compiled
                    && !model.is_stepping
                    && !model.resume_after_compile
            );
            assert!(model.live_solver_snapshot.is_none());
            assert_eq!(model.last_error.as_deref(), Some(failure.as_str()));
            assert_eq!(app.world().resource::<Messages<ModelicaNotice>>().len(), 1);
            // Scene fault reset cannot re-admit a dead application transport,
            // and a buffered success cannot resurrect its participant.
            app.world_mut()
                .resource_mut::<lunco_core::RuntimeFaults>()
                .clear();
            app.world_mut().run_schedule(First);
            assert!(
                !app.world()
                    .get::<ModelicaModel>(entity)
                    .unwrap()
                    .is_compiled
            );
            assert_eq!(
                app.world()
                    .resource::<lunco_modelica_runtime::ModelicaWorkerFailure>()
                    .0
                    .as_deref(),
                Some(failure.as_str())
            );
            let source = lunco_workspace::PinnedDocumentRuntimeOwner {
                document,
                runtime: lunco_workspace::DocumentRuntimeOwner::Application,
            };
            app.world_mut().write_message(CompileRequested {
                completions: Vec::new(),
                source,
                entity: Some(entity),
                class: Some("Plant".into()),
                force: true,
                resume_after_compile: true,
            });
            app.add_systems(Update, super::dispatch_modelica_compile_requests);
            app.world_mut().run_schedule(Update);
            assert!(
                !app.world()
                    .get::<ModelicaModel>(entity)
                    .unwrap()
                    .is_compiling
            );
            assert!(
                app.world()
                    .get::<ModelicaModel>(entity)
                    .unwrap()
                    .last_error
                    .as_ref()
                    .unwrap()
                    .contains(&failure)
            );
        }
    }

    #[test]
    fn missing_variable_state_rejects_late_lifecycle_results_after_restoration() {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<ModelResultAdmission>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .add_systems(
                First,
                (
                    validate_modelica_variable_ownership,
                    handle_modelica_responses,
                )
                    .chain(),
            );
        let (results, received) = crossbeam_channel::unbounded();
        let (commands, _requests) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: commands,
            rx: received,
        });
        let entities: Vec<_> = [1, u64::MAX]
            .into_iter()
            .map(|session_id| {
                app.world_mut()
                    .spawn(ModelicaModel {
                        model_name: "Plant".to_owned(),
                        session_id,
                        is_compiled: true,
                        ..Default::default()
                    })
                    .id()
            })
            .collect();
        for &entity in &entities {
            app.world_mut()
                .entity_mut(entity)
                .remove::<ModelicaVariables>();
        }
        app.world_mut().run_schedule(First);
        let details: Vec<_> = entities
            .iter()
            .map(|&entity| {
                app.world()
                    .get::<ModelicaModel>(entity)
                    .unwrap()
                    .last_error
                    .clone()
            })
            .collect();
        for &entity in &entities {
            let session_id = app.world().get::<ModelicaModel>(entity).unwrap().session_id;
            app.world_mut()
                .entity_mut(entity)
                .insert(ModelicaVariables::default());
            results
                .send(ModelicaResult {
                    entity,
                    session_id,
                    is_new_model: true,
                    checked_interface: Some(crate::worker::test_checked_interface()),
                    variable_metadata: Some(std::collections::BTreeMap::new()),
                    live_solver_snapshot: Some(test_solver_snapshot()),
                    outputs: vec![(rumoca_core::VarName::from("x"), 1.0)],
                    ..Default::default()
                })
                .unwrap();
        }
        app.world_mut().run_schedule(First);
        for (entity, detail) in entities.into_iter().zip(details) {
            let model = app.world().get::<ModelicaModel>(entity).unwrap();
            assert!(model.paused && !model.is_compiled && !model.is_compiling);
            assert_eq!(model.last_error, detail);
            assert!(model.live_solver_snapshot.is_none());
            assert!(
                app.world()
                    .get::<ModelicaVariables>(entity)
                    .unwrap()
                    .values()
                    .is_empty()
            );
        }
        assert!(
            app.world()
                .resource::<Messages<ModelicaSessionStarted>>()
                .is_empty()
        );
    }

    #[test]
    fn accepted_step_reuses_variable_keys_and_transfers_sample_buffers() {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<lunco_doc_bevy::DocumentDiagnostics>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);
        let document = lunco_doc::DocumentId::new(1);
        app.world_mut()
            .resource_mut::<lunco_doc_bevy::DocumentDiagnostics>()
            .set_ok(document);
        let (results, received) = crossbeam_channel::unbounded();
        let (commands, _requests) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: commands,
            rx: received,
        });
        let inputs = vec![("command".to_owned(), 0.12345678901234567)];
        let input_key = inputs[0].0.as_ptr();
        let entity = app
            .world_mut()
            .spawn((
                ModelicaModel {
                    document,
                    model_name: crate::worker::test_checked_interface().model_name.clone(),
                    session_id: 1,
                    is_compiled: true,
                    is_stepping: true,
                    inputs: [("command".to_owned(), 0.25)].into(),
                    parameters: [("gain".to_owned(), 2.0)].into(),
                    compiled_variables: std::sync::Arc::new(
                        lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                            ["command".into()].into(),
                            ["gain".into()].into(),
                        ),
                    ),
                    in_flight_step: Some(lunco_modelica_runtime::InFlightModelicaStep {
                        step_id: 1,
                        stop_tick: 3,
                        start_time: 0.0,
                        stop_time: 0.05,
                        sampled_inputs: inputs,
                        submitted_at: web_time::Instant::now(),
                    }),
                    ..Default::default()
                },
                ModelicaVariables::from_values([("x".to_owned(), 0.0)].into_iter().collect())
                    .expect("finite admitted observation"),
            ))
            .id();
        // The model's clock has reached every interval end that this test uses.
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        for tick in 1..=100 {
            app.world_mut()
                .get_mut::<ModelicaModel>(entity)
                .unwrap()
                .master_clock
                .observe(lunco_core_runtime::SimTick(tick), true, &timeline)
                .unwrap();
        }
        let variable_key = app
            .world()
            .get::<ModelicaVariables>(entity)
            .unwrap()
            .values()
            .get_key_value("x")
            .unwrap()
            .0
            .as_ptr();
        let outputs = vec![
            (rumoca_core::VarName::from("x"), -0.0),
            (rumoca_core::VarName::from("new"), 1.2345678901234567),
            (rumoca_core::VarName::from("command"), 0.25),
            (rumoca_core::VarName::from("gain"), 2.0),
        ];
        let output_key = outputs[0].0.as_str().as_ptr();
        let expected = outputs.clone();
        results
            .send(ModelicaResult {
                entity,
                session_id: 0,
                step_id: Some(1),
                new_time: 0.05,
                outputs: vec![(rumoca_core::VarName::from("x"), 99.0)],
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        assert!(
            app.world()
                .resource::<Messages<ModelicaSessionStarted>>()
                .is_empty()
        );
        assert_eq!(
            app.world()
                .get::<ModelicaVariables>(entity)
                .unwrap()
                .values()["x"],
            0.0
        );
        results
            .send(ModelicaResult {
                entity,
                session_id: 1,
                step_id: Some(1),
                new_time: 0.05,
                outputs,
                detected_symbols: vec![("x".to_owned(), 8.0)],
                ..Default::default()
            })
            .unwrap();
        app.world_mut().clear_trackers();
        app.world_mut().run_schedule(First);
        assert!(
            !app.world()
                .resource_ref::<lunco_doc_bevy::DocumentDiagnostics>()
                .is_changed(),
            "successful live steps must not invalidate unchanged document diagnostics"
        );
        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        let variables = &app
            .world()
            .get::<ModelicaVariables>(entity)
            .unwrap()
            .values();
        assert_eq!(
            variables.get_key_value("x").unwrap().0.as_ptr(),
            variable_key
        );
        assert_eq!(variables["x"].to_bits(), (-0.0_f64).to_bits());
        assert_eq!(variables["new"].to_bits(), 1.2345678901234567_f64.to_bits());
        assert!(!variables.contains_key("command"));
        assert!(!variables.contains_key("gain"));
        let accepted = model.last_accepted_step.as_ref().unwrap();
        assert_eq!(accepted.inputs[0].0.as_ptr(), input_key);
        assert_eq!(&*accepted.outputs, expected);
        assert!(model.in_flight_step.is_none());
        assert_eq!(accepted.outputs[0].0.as_str().as_ptr(), output_key);
        let retained_outputs = accepted.outputs.clone();
        // Admission follows names across reorders, omitted rows, duplicate
        // writes beyond map width, and changes to live input classification.
        for (index, (outputs, expected)) in [
            (vec![("new", 4.0), ("x", 0.0)], [0.0_f64, 4.0_f64]),
            (
                vec![
                    ("x", 1.0),
                    ("new", 2.0),
                    ("x", 3.0),
                    ("new", 4.0),
                    ("x", -0.0),
                ],
                [-0.0, 4.0],
            ),
            (vec![("x", -0.0)], [-0.0, 4.0]),
            (vec![("extra", 7.0), ("new", 8.0), ("x", 2.0)], [2.0, 8.0]),
            (vec![("new", 999.0), ("x", 3.0)], [3.0, 8.0]),
        ]
        .into_iter()
        .enumerate()
        {
            let step_id = index as u64 + 2;
            let start_time = (step_id - 1) as f64 * 0.05;
            let stop_time = step_id as f64 * 0.05;
            let mut model = app.world_mut().get_mut::<ModelicaModel>(entity).unwrap();
            if index == 4 {
                model.inputs.insert("new".to_owned(), 77.0);
                model.compiled_variables =
                    std::sync::Arc::new(lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                        ["new".into(), "command".into()].into(),
                        ["gain".into()].into(),
                    ));
            }
            model.is_stepping = true;
            model.in_flight_step = Some(lunco_modelica_runtime::InFlightModelicaStep {
                step_id,
                stop_tick: step_id,
                start_time,
                stop_time,
                sampled_inputs: Vec::new(),
                submitted_at: web_time::Instant::now(),
            });
            results
                .send(ModelicaResult {
                    entity,
                    session_id: 1,
                    step_id: Some(step_id),
                    new_time: stop_time,
                    outputs: outputs
                        .into_iter()
                        .map(|(name, value)| (rumoca_core::VarName::from(name), value))
                        .collect(),
                    ..Default::default()
                })
                .unwrap();
            app.world_mut().run_schedule(First);
            let values = &app
                .world()
                .get::<ModelicaVariables>(entity)
                .unwrap()
                .values();
            assert_eq!(values["x"].to_bits(), expected[0].to_bits());
            assert_eq!(values["new"].to_bits(), expected[1].to_bits());
            assert!(!values.contains_key("command"));
            assert!(!values.contains_key("gain"));
        }
        app.world_mut()
            .resource_mut::<lunco_doc_bevy::DocumentDiagnostics>()
            .set_error_message(document, "previous run failed");
        app.world_mut().clear_trackers();
        results
            .send(ModelicaResult {
                entity,
                session_id: 1,
                is_reset: true,
                checked_interface: Some(crate::worker::test_checked_interface()),
                variable_metadata: Some(std::collections::BTreeMap::new()),
                outputs: vec![(rumoca_core::VarName::from("x"), 3.0)],
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        let variables = &app
            .world()
            .get::<ModelicaVariables>(entity)
            .unwrap()
            .values();
        assert_eq!(variables.len(), 1);
        assert_eq!(variables["x"], 3.0);
        assert!(model.last_accepted_step.is_none());
        assert_eq!(&*retained_outputs, expected);
        let diagnostics = app
            .world()
            .resource_ref::<lunco_doc_bevy::DocumentDiagnostics>();
        assert!(diagnostics.is_changed());
        let entry = diagnostics.get(document).unwrap();
        assert_eq!(entry.state, lunco_doc::CompileState::Ready);
        assert!(entry.diagnostics.is_empty());
    }

    /// Measures stable-name publication through real step-transaction fences.
    #[test]
    #[ignore = "manual named-observation admission measurement"]
    fn named_observation_admission_benchmark() {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);
        let (results, received) = crossbeam_channel::unbounded();
        let (commands, _requests) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: commands,
            rx: received,
        });
        let entity = app
            .world_mut()
            .spawn(ModelicaModel {
                document: lunco_doc::DocumentId::new(1),
                session_id: 1,
                is_compiled: true,
                inputs: [("command".to_owned(), 0.25)].into(),
                parameters: [("gain".to_owned(), 2.0)].into(),
                compiled_variables: std::sync::Arc::new(
                    lunco_modelica_runtime::ModelicaVariableDeclarations::new(
                        ["command".into()].into(),
                        ["gain".into()].into(),
                    ),
                ),
                ..Default::default()
            })
            .id();
        let names = (0..2304)
            .map(|index| format!("subsystem.feed.branches[{index}].pressure"))
            .collect::<Vec<_>>();
        let output_names = names
            .iter()
            .map(|name| rumoca_core::VarName::intern(name))
            .collect::<Vec<_>>();
        let command = rumoca_core::VarName::from("command");
        let gain = rumoca_core::VarName::from("gain");
        let began = std::time::Instant::now();
        for step_id in 1..=512 {
            let start_time = (step_id - 1) as f64 / 60.0;
            let stop_time = step_id as f64 / 60.0;
            let mut model = app.world_mut().get_mut::<ModelicaModel>(entity).unwrap();
            model.is_stepping = true;
            model.in_flight_step = Some(lunco_modelica_runtime::InFlightModelicaStep {
                step_id,
                stop_tick: step_id,
                start_time,
                stop_time,
                sampled_inputs: vec![("command".to_owned(), 0.25)],
                submitted_at: web_time::Instant::now(),
            });
            let mut outputs = output_names
                .iter()
                .map(|name| (name.clone(), step_id as f64))
                .collect::<Vec<_>>();
            outputs.extend([(command.clone(), 0.25), (gain.clone(), 2.0)]);
            results
                .send(ModelicaResult {
                    entity,
                    session_id: 1,
                    step_id: Some(step_id),
                    new_time: stop_time,
                    outputs,
                    ..Default::default()
                })
                .unwrap();
            app.world_mut().run_schedule(First);
        }
        let elapsed = began.elapsed();
        let variables = &app
            .world()
            .get::<ModelicaVariables>(entity)
            .unwrap()
            .values();
        assert_eq!(variables.len(), names.len());
        assert!(
            variables
                .values()
                .all(|value| value.to_bits() == 512.0_f64.to_bits())
        );
        assert_eq!(
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .current_time
                .to_bits(),
            (512.0_f64 / 60.0).to_bits()
        );
        println!(
            "NAMED_OBSERVATION_ADMISSION elapsed_ns={} steps=512 variables=2304 final_bits={:016x}",
            elapsed.as_nanos(),
            512.0_f64.to_bits()
        );
    }

    #[test]
    fn checked_solver_facts_are_fenced_and_missing_metadata_is_terminal() {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);

        let (tx_result, rx_result) = crossbeam_channel::unbounded();
        let (tx_command, _rx_command) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: tx_command,
            rx: rx_result,
        });
        let snapshot = test_solver_snapshot();
        let metadata = std::collections::BTreeMap::from([(
            "power".to_owned(),
            lunco_modelica_runtime::ModelicaScalarMetadata {
                unit: Some("W".to_owned()),
                description: Some("Power".to_owned()),
                ..Default::default()
            },
        )]);
        let entity = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "Plant".to_owned(),
                session_id: 1,
                is_compiling: true,
                ..Default::default()
            })
            .id();

        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 1,
                is_new_model: true,
                checked_interface: Some(crate::worker::test_checked_interface()),
                variable_metadata: Some(metadata.clone()),
                live_solver_snapshot: Some(snapshot.clone()),
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        assert_eq!(
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .live_solver_snapshot,
            Some(snapshot.clone())
        );
        let retained = app
            .world()
            .get::<ModelicaModel>(entity)
            .unwrap()
            .live_solver_snapshot
            .as_ref()
            .unwrap();
        assert!(
            std::ptr::eq(snapshot.solver_id.as_ptr(), retained.solver_id.as_ptr()),
            "the accepted lifecycle receipt must share immutable solver facts"
        );

        let admitted = app
            .world()
            .get::<ModelicaModel>(entity)
            .unwrap()
            .variable_metadata
            .clone()
            .unwrap();
        assert_eq!(*admitted, metadata);
        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 0,
                is_new_model: true,
                checked_interface: Some(crate::worker::test_checked_interface()),
                variable_metadata: Some(std::collections::BTreeMap::new()),
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        assert!(std::sync::Arc::ptr_eq(
            &admitted,
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .variable_metadata
                .as_ref()
                .unwrap()
        ));

        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 1,
                is_new_model: true,
                variable_metadata: None,
                ..Default::default()
            })
            .unwrap();
        app.world_mut().run_schedule(First);
        assert_eq!(
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .live_solver_snapshot,
            None
        );
        let failed = app.world().get::<ModelicaModel>(entity).unwrap();
        assert!(failed.variable_metadata.is_none());
        assert!(!failed.is_compiled && failed.paused);
        assert!(
            failed
                .last_error
                .as_deref()
                .unwrap()
                .contains("checked scalar metadata inventory")
        );
    }

    #[test]
    fn active_causal_compile_failure_faults_before_progress_can_resume() {
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);

        let (tx_result, rx_result) = crossbeam_channel::unbounded();
        let (tx_command, _rx_command) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: tx_command,
            rx: rx_result,
        });

        let entity = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "ActivePlant".to_owned(),
                session_id: 4,
                is_compiling: true,
                resume_after_compile: true,
                ..Default::default()
            })
            .id();
        let mut participants = app
            .world_mut()
            .resource_mut::<lunco_core_runtime::SimulationBarrierParticipants>();
        participants.replace([entity]);
        participants.replace_modelica_entities([entity]);
        drop(participants);

        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 4,
                is_new_model: true,
                checked_interface: Some(crate::worker::test_checked_interface()),
                variable_metadata: Some(std::collections::BTreeMap::new()),
                error: Some("authored equation did not compile".to_owned()),
                ..Default::default()
            })
            .unwrap();

        app.world_mut().run_schedule(First);

        let fault = app
            .world()
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("active causal compile failure is terminal");
        assert_eq!(fault.kind, "modelica-compile-failed");
        assert_eq!(fault.entity, Some(entity));
        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        assert!(model.paused);
        assert!(!model.is_compiled);
        assert!(!model.resume_after_compile);
    }

    #[test]
    fn stale_compile_result_keeps_active_model_held_for_current_revision() {
        use lunco_doc::Document;
        use lunco_doc_bevy::DocumentRegistry;
        use lunco_modelica_document::{ModelicaDocument, ModelicaOp};

        let source = "model ActivePlant\n  Real position;\nequation\n  der(position) = 1;\nend ActivePlant;\n";
        let mut documents = DocumentRegistry::<ModelicaDocument>::default();
        let doc = documents.allocate(
            source.to_owned(),
            lunco_doc::PathlessOrigin::untitled("ActivePlant"),
        );
        let host = documents.host_mut(doc).unwrap();
        host.document_mut().refresh_ast_now();
        let compile_generation = host.document().generation_owned();
        host.document_mut()
            .apply(ModelicaOp::ReplaceSource {
                new: source.replace("1;", "2;"),
            })
            .unwrap();
        let current_generation = host.document().generation_owned();
        assert!(current_generation > compile_generation);

        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<CompileRequested>()
            .add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .init_resource::<lunco_doc_bevy::DocumentDiagnostics>()
            .init_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
            .init_resource::<lunco_core_runtime::SimulationBarrier>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<CapturedCompileRequests>()
            .insert_resource(documents);

        let (tx_result, rx_result) = crossbeam_channel::unbounded();
        let (tx_command, rx_command) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            preparation_rx: crossbeam_channel::never(),
            tx: tx_command,
            rx: rx_result,
        });

        let entity = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "ActivePlant".to_owned(),
                document: doc,
                session_id: 4,
                pending_generation: compile_generation,
                is_compiling: true,
                resume_after_compile: true,
                ..Default::default()
            })
            .id();
        let mut participants = app
            .world_mut()
            .resource_mut::<lunco_core_runtime::SimulationBarrierParticipants>();
        participants.replace([entity]);
        participants.replace_modelica_entities([entity]);
        drop(participants);
        app.world_mut()
            .resource_mut::<lunco_doc_bevy::DocumentRegistry<ModelicaDocument>>()
            .link(entity, doc)
            .unwrap();

        tx_result
            .send(ModelicaResult {
                entity,
                session_id: 4,
                is_new_model: true,
                checked_interface: Some(crate::worker::test_checked_interface()),
                variable_metadata: Some(std::collections::BTreeMap::new()),
                live_solver_snapshot: Some(test_solver_snapshot()),
                ..Default::default()
            })
            .unwrap();

        app.init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);
        app.add_systems(
            Update,
            (request_modelica_compiles, capture_compile_requests).chain(),
        );
        app.add_systems(PreUpdate, reconcile_modelica_preparation_progress);
        app.world_mut().run_schedule(First);
        app.world_mut().run_schedule(Update);
        app.world_mut().run_schedule(PreUpdate);

        let model = app.world().get::<ModelicaModel>(entity).unwrap();
        assert!(!model.paused);
        assert!(!model.is_compiled);
        assert!(!model.is_compiling);
        assert!(model.resume_after_compile);
        assert!(model.live_solver_snapshot.is_none());
        assert_eq!(model.pending_generation, compile_generation);
        assert_eq!(
            app.world()
                .resource::<lunco_doc_bevy::DocumentDiagnostics>()
                .state_of(doc),
            lunco_doc::CompileState::Idle
        );
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationProgress>()
                .is_held()
        );

        let requests = &app.world().resource::<CapturedCompileRequests>().0;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].source.document, doc);
        assert_eq!(requests[0].entity, Some(entity));
        assert!(requests[0].resume_after_compile);
        assert!(rx_command.try_recv().is_err());
    }
}

// ===========================================================================
// The macro-step contract
// ===========================================================================

/// Retire only live participation admitted to the exact outgoing Twin.
pub fn retire_closed_twin_models(
    trigger: On<lunco_workspace::TwinClosed>,
    models: Query<
        (
            Entity,
            &lunco_workspace::PinnedDocumentRuntimeOwner,
            Has<lunco_modelica_runtime::EditorModelicaActor>,
        ),
        With<ModelicaModel>,
    >,
    mut commands: Commands,
) {
    retire_models_owned_by(
        &lunco_workspace::DocumentRuntimeOwner::LocalTwin(trigger.event().twin),
        &models,
        &mut commands,
    );
}

/// Release live Modelica participation when its exact remote mount/connection retires.
pub fn retire_replication_models(
    trigger: On<lunco_core_session::ReplicationOwnerRetired>,
    models: Query<
        (
            Entity,
            &lunco_workspace::PinnedDocumentRuntimeOwner,
            Has<lunco_modelica_runtime::EditorModelicaActor>,
        ),
        With<ModelicaModel>,
    >,
    mut commands: Commands,
) {
    retire_models_owned_by(
        &lunco_workspace::DocumentRuntimeOwner::Replicated(trigger.event().owner.clone()),
        &models,
        &mut commands,
    );
}

fn retire_models_owned_by(
    owner: &lunco_workspace::DocumentRuntimeOwner,
    models: &Query<
        (
            Entity,
            &lunco_workspace::PinnedDocumentRuntimeOwner,
            Has<lunco_modelica_runtime::EditorModelicaActor>,
        ),
        With<ModelicaModel>,
    >,
    commands: &mut Commands,
) {
    for (entity, source, editor_actor) in models.iter() {
        if &source.runtime != owner {
            continue;
        }
        lunco_modelica_runtime::retire_modelica_participation(commands, entity, editor_actor);
    }
}

#[cfg(test)]
mod document_runtime_owner_tests {
    use super::*;
    #[derive(Component)]
    struct Geometry;
    #[test]
    fn twin_retirement_preserves_geometry_epoch_and_rejects_previous_session_results() {
        use lunco_workspace::PinnedDocumentRuntimeOwner;
        let a = lunco_workspace::TwinId::new(7);
        let b = lunco_workspace::TwinId::new(8);
        let doc = lunco_doc::DocumentId::new(1);
        let mut app = App::new();
        app.add_message::<ModelicaNotice>()
            .add_message::<ModelicaSessionStarted>()
            .add_message::<lunco_modelica_runtime::ModelicaTakeOverFinished>()
            .add_observer(on_remove_modelica)
            .add_observer(retire_closed_twin_models)
            .init_resource::<ModelicaResponseBacklog>()
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<ModelResultAdmission>()
            .add_systems(First, handle_modelica_responses);
        let (tx, rx) = crossbeam_channel::unbounded();
        let (results, result_rx) = crossbeam_channel::unbounded();
        app.insert_resource(ModelicaChannels {
            tx,
            rx: result_rx,
            preparation_rx: crossbeam_channel::never(),
        });
        let geometry = app
            .world_mut()
            .spawn((
                Geometry,
                ModelicaModel {
                    document: doc,
                    session_id: 1,
                    ..Default::default()
                },
                PinnedDocumentRuntimeOwner {
                    document: doc,
                    runtime: lunco_workspace::DocumentRuntimeOwner::LocalTwin(a),
                },
            ))
            .id();
        let editor = app
            .world_mut()
            .spawn((
                lunco_modelica_runtime::EditorModelicaActor,
                ModelicaModel::default(),
                PinnedDocumentRuntimeOwner {
                    document: doc,
                    runtime: lunco_workspace::DocumentRuntimeOwner::LocalTwin(a),
                },
            ))
            .id();
        let application = app
            .world_mut()
            .spawn((
                ModelicaModel::default(),
                PinnedDocumentRuntimeOwner {
                    document: doc,
                    runtime: lunco_workspace::DocumentRuntimeOwner::Application,
                },
            ))
            .id();
        let other = app
            .world_mut()
            .spawn((
                ModelicaModel::default(),
                PinnedDocumentRuntimeOwner {
                    document: doc,
                    runtime: lunco_workspace::DocumentRuntimeOwner::LocalTwin(b),
                },
            ))
            .id();
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: a,
            root: Default::default(),
            was_active: true,
        });
        app.world_mut().flush();
        assert!(app.world().get_entity(editor).is_err());
        assert!(app.world().get::<Geometry>(geometry).is_some());
        assert!(app.world().get::<ModelicaModel>(geometry).is_none());
        assert_eq!(
            app.world()
                .get::<lunco_modelica_runtime::ModelicaSessionEpoch>(geometry)
                .expect("retained epoch")
                .0,
            1
        );
        assert!(app.world().get::<ModelicaModel>(application).is_some());
        assert!(app.world().get::<ModelicaModel>(other).is_some());
        assert_eq!(
            rx.try_iter()
                .filter(|command| matches!(command, ModelicaCommand::Despawn { .. }))
                .count(),
            2
        );
        app.world_mut().entity_mut(geometry).insert((
            ModelicaModel {
                document: doc,
                session_id: 2,
                is_compiling: true,
                ..Default::default()
            },
            PinnedDocumentRuntimeOwner {
                document: doc,
                runtime: lunco_workspace::DocumentRuntimeOwner::Application,
            },
            lunco_modelica_runtime::ModelicaSessionEpoch(2),
        ));
        results
            .send(ModelicaResult {
                entity: geometry,
                session_id: 1,
                is_new_model: true,
                checked_interface: Some(crate::worker::test_checked_interface()),
                variable_metadata: Some(std::collections::BTreeMap::new()),
                outputs: vec![("x".into(), 99.0)],
                ..Default::default()
            })
            .expect("buffered old result");
        app.update();
        let model = app
            .world()
            .get::<ModelicaModel>(geometry)
            .expect("replacement participant");
        assert!(model.is_compiling);
        assert!(!model.is_compiled);
        assert!(
            app.world()
                .get::<ModelicaVariables>(geometry)
                .unwrap()
                .values()
                .is_empty()
        );
        assert!(
            app.world()
                .resource::<Messages<ModelicaSessionStarted>>()
                .is_empty()
        );
    }
}
