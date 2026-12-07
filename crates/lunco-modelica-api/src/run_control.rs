//! Live Modelica compile and run control: `CompileModel`, `RunActiveModel`,
//! `PauseActiveModel`, `ResumeActiveModel`, `ResetActiveModel` and
//! `RestartActiveModel`.
//!
//! These commands act on the document's pinned runtime owner, so they belong
//! to the simulation World. A view that tracks a drilled-in class or offers a
//! class picker resolves the class itself and passes it explicitly; here an
//! unassigned `doc_id` means the workspace's active document and an omitted
//! class must be unambiguous.

use bevy::prelude::*;
use lunco_api::executor::{DeferredCommandAppExt, PendingApiRequest, finish_command_result};
use lunco_api_core::ApiErrorCode;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{ActiveCommandId, Command, on_command, register_commands};
use lunco_doc::DocumentId;
use lunco_doc_bevy::{DocumentDiagnostics, DocumentRegistry};
use lunco_modelica_document::ModelicaDocument;
use lunco_modelica_runtime::ModelicaModel;
use lunco_workspace::{PinnedDocumentRuntimeOwner, WorkspaceResource};

type ModelicaDocuments = DocumentRegistry<ModelicaDocument>;

/// Compile a document: rumoca front-end → DAE → simulator setup. Idempotent —
/// an already-compiled model with the same current source closure and target
/// skips the worker dispatch unless `force`. A dispatched compile leaves the
/// model paused/ready unless the request carries explicit Run intent;
/// failures use `DocumentDiagnostics`.
#[Command(default, simulation)]
pub struct CompileModel {
    /// The document to compile. Unassigned (`0` over the API) means the
    /// active document.
    pub doc_id: DocumentId,
    /// Target class. `None` takes the document's single preferred or only
    /// simulation candidate and rejects a document with several.
    pub class: Option<String>,
    /// Force a recompile even if the model is already compiled and current.
    pub force: bool,
    /// Unpause the model as soon as its stepper is installed. Set by
    /// `RunActiveModel` so a first compile also starts playing.
    pub resume_after_compile: bool,
}

/// Freeze live stepping without tearing down worker state.
#[Command(default, simulation)]
pub struct PauseActiveModel {
    pub doc_id: DocumentId,
}

/// Thaw a paused live model.
#[Command(default, simulation)]
pub struct ResumeActiveModel {
    pub doc_id: DocumentId,
}

/// Rebuild the stepper from the cached DAE at `t=0` without recompiling.
#[Command(default, simulation)]
pub struct ResetActiveModel {
    pub doc_id: DocumentId,
}

/// Start a live realtime simulation: compile-if-stale, then play.
///
/// If the model is already compiled for the requested class and its admitted
/// source context is current, it unpauses without recompiling. Otherwise it
/// admits [`CompileModel`] with running intent; installation consumes the
/// latest ordered intent, including a later Pause or Resume. Invalid document,
/// parse or class selection rejects before changing run intent.
#[Command(default, simulation)]
pub struct RunActiveModel {
    pub doc_id: DocumentId,
    /// Target class, forwarded to the compile; resolved as in [`CompileModel`].
    pub class: Option<String>,
}

/// Reset the installed instance to `t=0` and resume after its exact checked
/// initialization completes. A later Pause or Resume supersedes this run intent.
#[Command(default, simulation)]
pub struct RestartActiveModel {
    pub doc_id: DocumentId,
}

#[derive(Resource, Default)]
struct PendingLifecycleCommands(Vec<PendingLifecycleCommand>);

struct PendingLifecycleCommand {
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    reply: lunco_modelica_runtime::ModelicaLifecycleReply,
}

fn correlation(pending: Option<&PendingApiRequest>) -> Option<u64> {
    pending
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0)
}

fn finish_modelica_command(
    world: &mut World,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    result: Result<Ack, String>,
) {
    finish_command_result(
        world,
        command_id,
        correlation_id,
        result,
        ApiErrorCode::CommandRejected,
    );
}

fn finish_lifecycle_commands(world: &mut World) {
    let mut completed = Vec::new();
    world
        .resource_mut::<PendingLifecycleCommands>()
        .0
        .retain(|pending| {
            if let Some(result) = pending.reply.try_take() {
                completed.push((pending.command_id, pending.correlation_id, result));
                false
            } else {
                true
            }
        });
    for (command_id, correlation_id, result) in completed {
        finish_modelica_command(
            world,
            command_id,
            correlation_id,
            result.map(|_| Ack::new(OpId::new())),
        );
    }
}

fn document_or_active(
    raw: DocumentId,
    workspace: Option<&WorkspaceResource>,
) -> Result<DocumentId, String> {
    if raw.is_unassigned() {
        workspace
            .and_then(|workspace| workspace.active_document)
            .ok_or_else(|| "No Modelica document selected".to_owned())
    } else {
        Ok(raw)
    }
}

/// The class a compile targets: the requested one, else the document's single
/// preferred or only candidate.
fn compile_class(document: &ModelicaDocument, class: Option<&str>) -> Result<String, String> {
    let candidates = document.index().simulation_candidates();
    if let Some(class) = class {
        return lunco_modelica_core::sim_target::resolve_requested_class(
            class,
            &candidates,
            document.index().within_path.as_deref(),
        )
        .map_err(|error| {
            format!(
                "class `{class}` {error}. Candidates: [{}]",
                candidates.join(", ")
            )
        });
    }
    if document.index().simulation_preferred_count() != 1 && candidates.len() >= 2 {
        return Err(format!(
            "an explicit class is required; choose one of [{}]",
            candidates.join(", ")
        ));
    }
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| "no valid Modelica model declaration".to_owned())
}

#[on_command(CompileModel)]
fn on_compile_model(
    trigger: On<CompileModel>,
    mut requests: MessageWriter<lunco_modelica_runtime::CompileRequested>,
    registry: Res<ModelicaDocuments>,
    mut diagnostics: ResMut<DocumentDiagnostics>,
    workspace: Option<Res<WorkspaceResource>>,
    active: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
    mut pending: ResMut<PendingLifecycleCommands>,
    mut admissions: ResMut<lunco_modelica_execution::PendingCompileAdmissions>,
    mut commands: Commands,
) {
    let request = trigger.event();
    let command_id = active.get();
    let correlation_id = correlation(pending_request.as_deref());
    let mut resolved_doc = None;
    let admission = (|| -> Result<lunco_modelica_runtime::CompileRequested, String> {
        let doc = document_or_active(request.doc_id, workspace.as_deref())
            .map_err(|_| "Compile failed: no active Modelica document".to_owned())?;
        resolved_doc = Some(doc);
        let document = registry
            .host(doc)
            .ok_or_else(|| format!("Compile failed: Modelica document {doc} is not open"))?
            .document();
        if document.syntax_is_stale() || document.ast_is_stale() {
            return Err(format!(
                "Compile rejected: Modelica source analysis for document {doc} is still running"
            ));
        }
        let class = compile_class(document, request.class.as_deref())
            .map_err(|error| format!("Compile failed: {error}"))?;
        let source = PinnedDocumentRuntimeOwner::for_document(
            doc,
            workspace.as_deref().map(|workspace| &workspace.0),
        )?;
        Ok(lunco_modelica_runtime::CompileRequested {
            completions: Vec::new(),
            source,
            entity: None,
            class: Some(class),
            force: request.force,
            resume_after_compile: request.resume_after_compile,
        })
    })();
    match admission {
        Ok(mut request) => {
            admissions.record_run_intent(&request);
            if command_id.is_some() || correlation_id.is_some() {
                let (completion, reply) =
                    lunco_modelica_runtime::ModelicaLifecycleCompletion::channel();
                request.completions.push(completion);
                pending.0.push(PendingLifecycleCommand {
                    command_id,
                    correlation_id,
                    reply,
                });
            }
            requests.write(request);
        }
        Err(error) => {
            if let Some(doc) = resolved_doc {
                diagnostics.set_error_message(doc, error.clone());
            }
            warn!("Modelica compile rejected: {error}");
            commands.trigger(lunco_core::RuntimeError {
                name: "modelica-compile-rejected".into(),
                message: error.clone(),
            });
            commands.queue(move |world: &mut World| {
                finish_modelica_command(world, command_id, correlation_id, Err(error));
            });
        }
    }
}

fn run_control_source(
    raw: DocumentId,
    workspace: Option<&WorkspaceResource>,
) -> Result<PinnedDocumentRuntimeOwner, String> {
    let doc = document_or_active(raw, workspace)?;
    PinnedDocumentRuntimeOwner::for_document(doc, workspace.map(|workspace| &workspace.0))
}

fn validate_run_control_source(
    world: &World,
    source: &PinnedDocumentRuntimeOwner,
) -> Result<(), String> {
    let workspace = world
        .get_resource::<WorkspaceResource>()
        .map(|workspace| &workspace.0);
    let replication = lunco_core_session::current_replication_owner_in(world);
    if !source.is_current(workspace, replication.as_ref()) {
        return Err("Modelica run-control source runtime has retired".into());
    }
    Ok(())
}

fn finish_run_control(
    world: &mut World,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    result: Result<(), String>,
) {
    if let Err(message) = &result {
        warn!("Modelica run control rejected: {message}");
        world.commands().trigger(lunco_core::RuntimeError {
            name: "modelica-run-control-rejected".into(),
            message: message.clone(),
        });
    }
    finish_modelica_command(
        world,
        command_id,
        correlation_id,
        result.map(|()| Ack::new(OpId::new())),
    );
}

/// The command and transport identities a deferred run-control result answers.
struct Caller {
    command_id: Option<u64>,
    correlation_id: Option<u64>,
}

fn caller(active: &ActiveCommandId, pending: Option<&PendingApiRequest>) -> Caller {
    Caller {
        command_id: active.get(),
        correlation_id: correlation(pending),
    }
}

fn queue_run_intent(
    commands: &mut Commands,
    source: Result<PinnedDocumentRuntimeOwner, String>,
    running: bool,
    caller: Caller,
) {
    commands.queue(move |world: &mut World| {
        let result = source.and_then(|source| {
            validate_run_control_source(world, &source)?;
            lunco_modelica_execution::set_modelica_document_run_intent(
                world,
                source.document,
                running,
            )
        });
        finish_run_control(world, caller.command_id, caller.correlation_id, result);
    });
}

fn queue_reset(
    commands: &mut Commands,
    source: Result<PinnedDocumentRuntimeOwner, String>,
    restart: bool,
    caller: Caller,
) {
    commands.queue(move |world: &mut World| {
        let (completion, reply) = lunco_modelica_runtime::ModelicaLifecycleCompletion::channel();
        let result = source.and_then(|source| {
            validate_run_control_source(world, &source)?;
            lunco_modelica_execution::reset_modelica_document(world, source.document, completion)?;
            if restart {
                lunco_modelica_execution::set_modelica_document_run_intent(
                    world,
                    source.document,
                    true,
                )?;
            }
            Ok(())
        });
        match result {
            Ok(()) => world
                .resource_mut::<PendingLifecycleCommands>()
                .0
                .push(PendingLifecycleCommand {
                    command_id: caller.command_id,
                    correlation_id: caller.correlation_id,
                    reply,
                }),
            Err(message) => finish_run_control(
                world,
                caller.command_id,
                caller.correlation_id,
                Err(message),
            ),
        }
    });
}

#[on_command(PauseActiveModel)]
fn on_pause_active_model(
    trigger: On<PauseActiveModel>,
    workspace: Option<Res<WorkspaceResource>>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    queue_run_intent(
        &mut commands,
        source,
        false,
        caller(&active, pending.as_deref()),
    );
}

#[on_command(ResumeActiveModel)]
fn on_resume_active_model(
    trigger: On<ResumeActiveModel>,
    workspace: Option<Res<WorkspaceResource>>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    queue_run_intent(
        &mut commands,
        source,
        true,
        caller(&active, pending.as_deref()),
    );
}

#[on_command(ResetActiveModel)]
fn on_reset_active_model(
    trigger: On<ResetActiveModel>,
    workspace: Option<Res<WorkspaceResource>>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    queue_reset(
        &mut commands,
        source,
        false,
        caller(&active, pending.as_deref()),
    );
}

#[on_command(RestartActiveModel)]
fn on_restart_active_model(
    trigger: On<RestartActiveModel>,
    workspace: Option<Res<WorkspaceResource>>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    queue_reset(
        &mut commands,
        source,
        true,
        caller(&active, pending.as_deref()),
    );
}

#[on_command(RunActiveModel)]
fn on_run_active_model(
    trigger: On<RunActiveModel>,
    workspace: Option<Res<WorkspaceResource>>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    let class = trigger.event().class.clone();
    let context = active.as_ref().clone();
    let caller = caller(&active, pending.as_deref());
    commands.queue(move |world: &mut World| {
        let result = source.and_then(|source| {
            validate_run_control_source(world, &source)?;
            run_active_model(world, source.document, class)
        });
        match result {
            Ok(Some(compile)) => {
                lunco_api::executor::trigger_command_with_context(
                    world,
                    compile,
                    context,
                    caller.correlation_id,
                );
            }
            Ok(None) => finish_run_control(world, caller.command_id, caller.correlation_id, Ok(())),
            Err(error) => finish_run_control(
                world,
                caller.command_id,
                caller.correlation_id,
                Err(error),
            ),
        }
    });
}

/// Validate the document and class before admitting Run intent. Returns the
/// compile to admit, or `None` when the current model only needs to resume.
fn run_active_model(
    world: &mut World,
    doc: DocumentId,
    class: Option<String>,
) -> Result<Option<CompileModel>, String> {
    let document = world
        .resource::<ModelicaDocuments>()
        .host(doc)
        .ok_or("Run source document is closed")?
        .document();
    if document.syntax_is_stale() || document.ast_is_stale() {
        return Err("Run source analysis is pending; wait for its current parse".into());
    }
    if document.strict_ast().is_none() {
        return Err("Run source has no valid parsed definition".into());
    }
    let doc_generation = document.generation_owned();
    let selected_class = compile_class(document, class.as_deref())
        .map_err(|error| format!("Run failed: {error}"))?;
    let compile = CompileModel {
        doc_id: doc,
        class: Some(selected_class.clone()),
        force: false,
        resume_after_compile: true,
    };
    let Some(entity) = world
        .resource::<ModelicaDocuments>()
        .entities_linked_to(doc)
        .into_iter()
        .next()
    else {
        return Ok(Some(compile));
    };
    let model = world
        .get::<ModelicaModel>(entity)
        .ok_or("Run document has no Modelica participant")?;
    let current = model.is_compiled
        && !model.is_compiling
        && model.compiled_generation == doc_generation
        && model.model_name == selected_class
        && lunco_modelica_core::source_snapshot::model_is_current(world, model);
    if current {
        lunco_modelica_execution::set_modelica_document_run_intent(world, doc, true)?;
        return Ok(None);
    }
    Ok(Some(compile))
}

register_commands!(
    on_compile_model,
    on_pause_active_model,
    on_resume_active_model,
    on_reset_active_model,
    on_restart_active_model,
    on_run_active_model,
);

/// Registers the live compile and run-control commands.
pub struct ModelicaRunControlPlugin;

impl Plugin for ModelicaRunControlPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.register_deferred_command::<CompileModel>()
            .register_deferred_command::<RunActiveModel>()
            .register_deferred_command::<PauseActiveModel>()
            .register_deferred_command::<ResumeActiveModel>()
            .register_deferred_command::<ResetActiveModel>()
            .register_deferred_command::<RestartActiveModel>();
        app.init_resource::<DocumentDiagnostics>()
            .init_resource::<PendingLifecycleCommands>()
            .init_resource::<lunco_modelica_execution::PendingCompileAdmissions>()
            .add_systems(Update, finish_lifecycle_commands);
    }
}
