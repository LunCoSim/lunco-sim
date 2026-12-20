//! Batch experiment commands: `RunExperiment`, `CancelExperiment`,
//! `DeleteExperiment` and `RenameExperiment`.
//!
//! They admit runs into, and edit, the simulation's
//! [`ExperimentRegistry`](lunco_experiments::ExperimentRegistry), so they
//! belong to the World that owns the Modelica runner. A run carries its whole
//! definition: a view that offers a class picker or a run-setup draft resolves
//! them and sends the explicit class, overrides, inputs and bounds.

use bevy::prelude::*;
use lunco_api::executor::finish_command_result;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{ActiveCommandId, Command, on_command, register_commands};
use lunco_core::{DeferredCommandAppExt, PendingApiRequest};
use lunco_doc::DocumentId;
use lunco_hooks::HookValue;

/// Bounds fields a command may override on top of the annotation.
/// Each `None` leaves the composed value untouched.
#[derive(Default, Clone)]
struct BoundsOverride {
    t_start: Option<f64>,
    t_end: Option<f64>,
    dt: Option<f64>,
    n_intervals: Option<u32>,
    tolerance: Option<f64>,
    solver: Option<lunco_experiments::SolverId>,
    h0: Option<f64>,
}

/// Parse an API solver string into a registered [`SolverId`](lunco_experiments::SolverId).
///
/// `None`/empty/`"auto"` → `None`, meaning "let `solver::resolve` pick from what
/// the model needs" — which is the normal case, not a fallback.
///
/// An id that is not registered is an ERROR, and the run does not start. Falling
/// back to the resolver's pick would produce numbers under a solver the caller
/// did not ask for and has no way to notice — the same silent-substitution
/// failure [`solver::resolve`](lunco_experiments::solver::resolve) refuses at the
/// other end. Names come from the registry, so this validates against what is
/// actually available instead of a hand-maintained alias table.
///
/// The vocabulary is the registry's, and it is not the old `SolverChoice` enum's:
/// pre-registry spellings such as `"rk_like"` no longer name anything and are
/// rejected here rather than aliased. `ListSolvers` enumerates what is valid.
fn parse_solver_arg(s: Option<&str>) -> Result<Option<lunco_experiments::SolverId>, String> {
    let Some(raw) = s else {
        return Ok(None);
    };
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    lunco_modelica_execution::ensure_builtin_solvers();
    let id = lunco_experiments::SolverId::from(t);
    if lunco_experiments::solver::get(&id).is_some() {
        return Ok(Some(id));
    }
    let known = lunco_experiments::solver::registered()
        .into_iter()
        .map(|s| s.id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "unknown solver `{t}`; registered: {known} (or omit / `auto` to let the \
         resolver pick)"
    ))
}

/// Parse a textual override/input value into a typed `ParamValue`.
/// Mirrors the Simulation-Setup input parser: `true`/`false` → `Bool`,
/// integer-looking → `Int`, otherwise `Real`, else `String`. Empty → `None`
/// (skip the entry). Values are string-injected into source before compile,
/// so the exact variant mostly affects formatting; numeric model parameters
/// accept either `Int` or `Real`.
fn parse_param_value(txt: &str) -> Option<lunco_experiments::ParamValue> {
    use lunco_experiments::ParamValue;
    let t = txt.trim();
    if t.is_empty() {
        return None;
    }
    match t {
        "true" => return Some(ParamValue::Bool(true)),
        "false" => return Some(ParamValue::Bool(false)),
        _ => {}
    }
    let looks_float = t.contains('.') || t.contains('e') || t.contains('E');
    if !looks_float {
        if let Ok(i) = t.parse::<i64>() {
            return Some(ParamValue::Int(i));
        }
    }
    if let Ok(f) = t.parse::<f64>() {
        return Some(ParamValue::Real(f));
    }
    Some(ParamValue::String(t.to_string()))
}

/// The `RunExperiment` text of a run-setup value, which [`parse_param_value`]
/// reads back as the same value. Run setups hold numeric and Boolean
/// scalars; other values have no exact text form and are refused.
pub fn modification_text(value: &lunco_experiments::ParamValue) -> Result<String, String> {
    use lunco_experiments::ParamValue;
    match value {
        // `Debug` keeps the decimal point or exponent that marks a Real.
        ParamValue::Real(x) => Ok(format!("{x:?}")),
        ParamValue::Int(i) => Ok(i.to_string()),
        ParamValue::Bool(b) => Ok(b.to_string()),
        other => Err(format!(
            "run setup value {other:?} is not a numeric or Boolean scalar"
        )),
    }
}

/// Turn API `[{name, value}]` rows into a typed param map (skips empties).
fn param_map_from_mods(
    mods: &[crate::edit::ApiModification],
) -> std::collections::BTreeMap<lunco_experiments::ParamPath, lunco_experiments::ParamValue> {
    let mut map = std::collections::BTreeMap::new();
    for m in mods {
        if let Some(v) = parse_param_value(&m.value) {
            map.insert(lunco_experiments::ParamPath(m.name.clone()), v);
        }
    }
    map
}

/// Admit one batch experiment: resolve the target class, snapshot the source
/// into the runner, compose bounds (fallback → annotation → command), insert
/// the experiment with the command's overrides and inputs, and dispatch it.
///
/// `label`, when set, replaces the auto-generated "Run N" name so sweep rows
/// are identifiable in `ListRuns`. Rejection returns the owning diagnostic before
/// experiment registration or worker admission.
fn dispatch_experiment(
    world: &mut World,
    raw: DocumentId,
    explicit_class: Option<String>,
    cmd_overrides: std::collections::BTreeMap<
        lunco_experiments::ParamPath,
        lunco_experiments::ParamValue,
    >,
    cmd_inputs: std::collections::BTreeMap<
        lunco_experiments::ParamPath,
        lunco_experiments::ParamValue,
    >,
    cmd_bounds: BoundsOverride,
    label: Option<String>,
) -> Result<lunco_experiments::ExperimentId, String> {
    use lunco_experiments::ExperimentRunner;
    let result = (|| {
        let doc = if raw.is_unassigned() {
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .and_then(|workspace| workspace.active_document)
        } else {
            Some(raw)
        };
        let Some(doc) = doc else {
            return Err("no active Modelica document".to_owned());
        };
        let attribution = match lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
            doc,
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
        ) {
            Ok(source) => source,
            Err(message) => return Err(message),
        };
        let replication = lunco_core_session::current_replication_owner_in(world);
        if !attribution.is_current(
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
            replication.as_ref(),
        ) {
            return Err("experiment source runtime has retired".into());
        }

        // Resolve source and the simulation candidates the class is chosen
        // from. Without the candidates, package-wrapped models
        // (AnnotatedRocketStage etc.) fail with "no compilable top-level class".
        let (source, filename, candidates, within, dependency_roots) = {
            let registry = world.resource::<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>();
            let host = match registry.host(doc) {
                Some(h) => h,
                None => {
                    return Err(format!("Modelica document {doc} is not open"));
                }
            };
            let document = host.document();
            if document.syntax_is_stale() || document.ast_is_stale() {
                return Err("experiment requires a current parsed Modelica source snapshot".into());
            }
            // Library classes compile from the loaded session, not a temp
            // overlay — this is what makes a
            // drilled source library example (e.g. `Library.Examples.Sample`)
            // run without a self-duplicate-class collision.
            let source = lunco_modelica_source_roots::compile_overlay_source(document);
            // The document's stable session URI — the SAME canonical identity
            // the interactive `Compile` path passes (file path / bundled name /
            // Untitled-<id>). NOT `display_name()` (a non-unique label) and NOT
            // a class name (a file may declare several classes). Keying both
            // paths identically is what stops the shared per-worker rumoca
            // session from registering this document under two filenames and
            // tripping the duplicate-class merge error.
            let filename = document.origin().session_uri();
            let index = document.index();
            // Tier-ranked candidates (an `experiment(...)`-annotated class
            // sorts first), the SAME ranking the Experiments Setup form and
            // Fast Run popup use — not arbitrary HashMap order. Also filters to
            // genuinely simulatable, non-partial classes. Without this, the
            // sole/ambiguous fallback (`candidates[0]`) could pick a leaf model
            // over the annotated system.
            let candidates: Vec<String> = index.simulation_candidates();
            let ast = document.strict_ast().ok_or_else(|| {
                "experiment requires a current strict Modelica source snapshot".to_owned()
            })?;
            let dependency_roots =
                lunco_modelica_source_roots::compile_dependency_roots(document, &ast);
            (
                source,
                filename,
                candidates,
                index.within_path.clone(),
                dependency_roots,
            )
        };
        // The command's class, else the document's only simulation
        // candidate. A view resolves its drilled-in class or its class
        // picker before sending.
        let requested_class = match explicit_class {
            Some(requested) => requested,
            None if candidates.len() > 1 => {
                return Err("choose an explicit Modelica class before running".to_owned());
            }
            None => candidates
                .first()
                .cloned()
                .ok_or_else(|| format!("Modelica document {doc} has no simulatable class"))?,
        };

        let model_name = lunco_modelica_core::sim_target::resolve_requested_class(
            &requested_class,
            &candidates,
            within.as_deref(),
        )
        .map_err(|error| {
            format!(
                "class `{requested_class}` {error}; candidates: [{}]",
                candidates.join(", ")
            )
        })?;

        // Bundled package source supplies sibling declarations for editable
        // copies that retain its lexical scope. Filesystem libraries enter
        // through the compiler's source-root admission instead.
        let extras: Vec<(String, String)> = match within.as_deref() {
            Some(pkg) => lunco_modelica_core::models::bundled_package_source(pkg)?
                .map(|s| vec![(format!("{pkg}.mo"), s)])
                .unwrap_or_default(),
            None => Vec::new(),
        };

        // Host-authoritative runs: a networked Client never launches sims
        // locally. The RunExperiment / FastRun command replicates to the host,
        // which creates + runs + journals the experiment; the client receives
        // the *definition* via the experiment journal and the *results* via the
        // content plane. Mirrors `scripts_run_here` in lunco-scripting.
        if matches!(
            world.get_resource::<lunco_core_session::NetworkRole>(),
            Some(lunco_core_session::NetworkRole::Client)
        ) {
            return Err("Fast Runs execute on the authoritative host".to_owned());
        }

        let model_ref = lunco_experiments::ModelRef(model_name.clone());

        // Snapshot source into the runner so the worker thread / web
        // worker can compile without touching the live editor state.
        let runner_res = match world.get_resource::<lunco_modelica_runner::ModelicaRunnerResource>()
        {
            Some(r) => r.clone(),
            None => {
                return Err("Modelica runner is not installed".to_owned());
            }
        };
        let source_snapshot = lunco_modelica_runner::ModelSource {
            model_name: model_name.clone(),
            source,
            filename,
            extras,
            runtime: attribution.runtime.clone(),
            result_limits: world
                .resource::<lunco_experiments::ExperimentSettings>()
                .result_limits,
        };

        // Bounds come from the current document AST's `experiment(...)`
        // annotation, then the command's explicit values, without a prior
        // interactive compile.
        let annotation =
            lunco_modelica_runner::run_bounds::bounds_from_annotation(world, doc, &model_ref)
                .map_err(|error| error.to_string())?;
        let mut bounds = lunco_modelica_core::sim_target::resolve_bounds(None, annotation);
        let overrides = cmd_overrides;
        let inputs = cmd_inputs;

        // Command bounds override the annotation.
        if let Some(t) = cmd_bounds.t_start {
            bounds.t_start = t;
        }
        if let Some(t) = cmd_bounds.t_end {
            bounds.t_end = t;
        }
        // A command spacing choice replaces the other draft choice. When both
        // command fields are supplied, the count wins but the interval stays
        // present for validation so an invalid explicit value cannot be hidden.
        if let Some(d) = cmd_bounds.dt {
            bounds.dt = Some(d);
            bounds.n_intervals = None;
        }
        if let Some(n) = cmd_bounds.n_intervals {
            bounds.n_intervals = Some(n);
            bounds.dt = cmd_bounds.dt;
        }
        if let Some(t) = cmd_bounds.tolerance {
            bounds.tolerance = Some(t);
        }
        if let Some(s) = cmd_bounds.solver {
            bounds.solver = Some(s);
        }
        if let Some(h) = cmd_bounds.h0 {
            bounds.h0 = Some(h);
        }

        lunco_modelica_core::sim_target::validate_run_bounds(&bounds)
            .map_err(|error| error.to_string())?;

        if !dependency_roots.is_empty() {
            if !world.contains_resource::<lunco_modelica_source_roots::SourceRootRegistry>() {
                return Err("Modelica source-root registry is not installed".to_owned());
            }
            world.resource_scope(|world, mut roots| {
                let channels = world
                    .get_resource::<lunco_modelica_runtime::ModelicaChannels>()
                    .ok_or_else(|| "Modelica worker channel is not available".to_owned())?;
                lunco_modelica_source_roots::admit_compile_roots(
                    &mut roots,
                    dependency_roots,
                    channels,
                )
            })?;
        }

        // Insert experiment + dispatch run. Scope to the originating
        // doc so multi-tab workflows keep run histories separate
        // (Model A's runs ≠ Model B's runs).
        let twin_id = lunco_modelica_core::sim_target::twin_id_for_doc(doc);
        let origin = lunco_experiments::ExperimentOrigin::LocalDocument(attribution);
        let exp_id = world.resource_scope(
            |world, mut origins: Mut<lunco_experiments::ExperimentOrigins>| {
                let mut reg = world.resource_mut::<lunco_experiments::ExperimentRegistry>();
                let id = origins.insert_new(
                    &mut reg,
                    origin.clone(),
                    twin_id,
                    model_ref,
                    overrides,
                    inputs,
                    bounds,
                );
                // Apply a caller-supplied label so sweep rows are identifiable
                // in ListRuns (e.g. "Isp=300") instead of the auto "Run N".
                if let Some(name) = label {
                    if let Some(e) = reg.get_mut(id) {
                        e.name = name;
                    }
                }
                id
            },
        );
        let exp = world
            .resource::<lunco_experiments::ExperimentRegistry>()
            .get(exp_id)
            .cloned();
        let Some(exp) = exp else {
            return Err("new experiment disappeared before dispatch".to_owned());
        };

        // Journal the experiment *definition* (create) so the setup syncs across
        // peers + persists. Run status/results are NOT journaled — they ride the
        // presence / content planes respectively.
        if let Some(journal) = world
            .get_resource::<lunco_doc_bevy::JournalResource>()
            .cloned()
        {
            lunco_modelica_core::experiment_journal::record_create(&journal, &exp);
        }

        // Freeze the execution definition before admitting its immutable job.
        world
            .resource_mut::<lunco_experiments::ExperimentRegistry>()
            .set_status(exp_id, lunco_experiments::RunStatus::Queued);
        let result_limits = source_snapshot.result_limits;
        let artifact_admission = origin.artifact_admission(
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
            result_limits,
        );
        let handle = runner_res.0.run_fast(&exp, source_snapshot);
        // Store the handle so a draining system can pump updates into
        // registry status.
        world
            .resource_mut::<lunco_modelica_runner::PendingHandles>()
            .0
            .push(lunco_modelica_runner::PendingRun {
                artifact_admission,
                handle,
                origin,
                result_limits,
            });
        bevy::log::info!(
            "[dispatch_experiment] dispatched run {:?} '{}' for class '{}'",
            exp_id,
            exp.name,
            model_name
        );
        world.write_message(lunco_modelica_runtime::ModelicaNotice {
            level: lunco_modelica_runtime::NoticeLevel::Info,
            text: format!(
                "Run: '{}' (t={:.2} to {:.2}s)",
                model_name, exp.bounds.t_start, exp.bounds.t_end
            ),
        });
        Ok(exp_id)
    })();
    if let Err(message) = &result {
        bevy::log::warn!("[dispatch_experiment] {message}");
        world.commands().trigger(lunco_core::RuntimeError {
            name: "experiment-admission-failed".to_owned(),
            message: message.clone(),
        });
        world.write_message(lunco_modelica_runtime::ModelicaNotice {
            level: lunco_modelica_runtime::NoticeLevel::Error,
            text: format!("Run refused: {message}"),
        });
    }
    result
}

/// Define + dispatch a batch experiment with explicit parameter overrides,
/// inputs, and bounds. Fast Run sends it with the class and run setup its
/// view resolved, and an agent can sweep parameters without touching source.
/// API callers receive a deferred acknowledgement containing the exact
/// `experiment_id` once the run has been registered. The numerical solve stays
/// asynchronous; observe it through `RunStatus` and read it with
/// `GetExperimentResult`.
#[Command(default, simulation)]
pub struct RunExperiment {
    /// Target document. Unassigned → the active document.
    pub doc_id: DocumentId,
    /// Target class. `None` → the document's only simulation candidate.
    pub class: Option<String>,
    /// Parameter overrides `[{name, value}]` (e.g. `{name:"Isp", value:"300"}`).
    pub overrides: Vec<crate::edit::ApiModification>,
    /// Runtime input overrides `[{name, value}]`.
    pub inputs: Vec<crate::edit::ApiModification>,
    pub t_start: Option<f64>,
    pub t_end: Option<f64>,
    /// Output step in seconds (Modelica `Interval`). Mutually exclusive with
    /// `n_intervals`.
    pub dt: Option<f64>,
    /// Output point count as a number of intervals (Modelica
    /// `NumberOfIntervals`); takes precedence over `dt` when set.
    pub n_intervals: Option<u32>,
    pub tolerance: Option<f64>,
    /// Pin the solver to a registered id — `ListSolvers` enumerates them and is
    /// the only vocabulary accepted. An unregistered id fails the run rather
    /// than falling back, so a typo cannot silently produce numbers from a
    /// different backend. `None`/`"auto"` lets the resolver pick from where the
    /// run executes.
    pub solver: Option<String>,
    /// Override the solver's initial step (seconds). `None` = the backend's
    /// span-based default. A diagnostic for long-horizon runs that fail at a
    /// stiff transient near `t₀`.
    pub h0: Option<f64>,
    /// Optional run name (shown in ListRuns). Defaults to auto "Run N".
    pub label: Option<String>,
}

#[on_command(RunExperiment)]
pub fn on_run_experiment(
    trigger: On<RunExperiment>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event();
    let raw = command.doc_id;
    let explicit_class = command.class.clone();
    let overrides = param_map_from_mods(&command.overrides);
    let inputs = param_map_from_mods(&command.inputs);
    let solver = parse_solver_arg(command.solver.as_deref());
    let cmd_bounds = BoundsOverride {
        t_start: command.t_start,
        t_end: command.t_end,
        dt: command.dt,
        n_intervals: command.n_intervals,
        tolerance: command.tolerance,
        solver: None,
        h0: command.h0,
    };
    let label = command.label.clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .as_ref()
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);

    commands.queue(move |world: &mut World| {
        let result = solver.and_then(|solver| {
            let bounds = BoundsOverride {
                solver,
                ..cmd_bounds
            };
            let experiment_id =
                dispatch_experiment(world, raw, explicit_class, overrides, inputs, bounds, label)?;

            Ok(Ack::with_data(
                OpId::new(),
                HookValue::map([
                    ("experiment_id", HookValue::Str(experiment_id.0.to_string())),
                    ("state", HookValue::Str("dispatched".to_string())),
                ]),
            ))
        });

        finish_command_result(
            world,
            command_id,
            correlation_id,
            result,
            lunco_api_core::ApiErrorCode::CommandRejected,
        );
    });
}

/// Cancel in-flight batch run(s). Signals the runner's cancel flag, which is
/// honored at compile boundaries and on every solver step; the run then ends
/// `Cancelled`. Target a specific run by `experiment_id`, or set `all`.
#[Command(default, simulation)]
pub struct CancelExperiment {
    /// Cancel one run by id (uuid string). Ignored when `all` is set.
    pub experiment_id: Option<String>,
    /// Cancel every in-flight run.
    pub all: bool,
}

#[on_command(CancelExperiment)]
pub fn on_cancel_experiment(trigger: On<CancelExperiment>, mut commands: Commands) {
    let target = trigger.event().experiment_id.clone();
    let all = trigger.event().all;
    commands.queue(move |world: &mut World| {
        let handles = world.resource::<lunco_modelica_runner::PendingHandles>();
        let mut n = 0u32;
        for h in handles.0.iter() {
            if all || target.as_deref() == Some(h.run_id.0.to_string().as_str()) {
                h.cancel();
                n += 1;
            }
        }
        bevy::log::info!("[CancelExperiment] signalled {n} run(s) (all={all}, id={target:?})");
    });
}

/// Remove experiment record(s) from the registry. Terminal runs only —
/// in-flight runs (via id / `all`) are skipped; cancel them first. Scope by
/// `experiment_id`, `doc` (every run for that doc's twin), or `all`.
#[Command(default, simulation)]
pub struct DeleteExperiment {
    pub experiment_id: Option<String>,
    pub doc_id: Option<DocumentId>,
    pub all: bool,
}

#[on_command(DeleteExperiment)]
pub fn on_delete_experiment(trigger: On<DeleteExperiment>, mut commands: Commands) {
    let target = trigger.event().experiment_id.clone();
    let doc = trigger.event().doc_id;
    let all = trigger.event().all;
    commands.queue(move |world: &mut World| {
        let journal = world
            .get_resource::<lunco_doc_bevy::JournalResource>()
            .cloned();
        let mut reg = world.resource_mut::<lunco_experiments::ExperimentRegistry>();
        // Snapshot ids before deletion so we can compute exactly which runs
        // were removed and journal the exact deletions.
        let before: std::collections::HashSet<lunco_experiments::ExperimentId> =
            reg.iter_all().map(|e| e.id).collect();
        let mut removed = 0usize;
        if all {
            let ids: Vec<_> = before.iter().copied().collect();
            for id in ids {
                if reg.delete(id) {
                    removed += 1;
                }
            }
        } else if let Some(t) = target.as_deref() {
            let id = reg
                .iter_all()
                .find(|e| e.id.0.to_string() == t)
                .map(|e| e.id);
            if let Some(id) = id {
                if reg.delete(id) {
                    removed += 1;
                }
            }
        } else if let Some(doc) = doc {
            let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc);
            removed = reg.delete_for_twin(&twin);
        }
        // Drop the borrow before touching other resources.
        let live: std::collections::HashSet<lunco_experiments::ExperimentId> =
            reg.iter_all().map(|e| e.id).collect();
        let purged: Vec<lunco_experiments::ExperimentId> =
            before.difference(&live).copied().collect();
        // Journal each removal (Delete) so the deletion syncs + persists. Done
        // after the registry mutation, which keeps its counter cleanup.
        if let Some(journal) = &journal {
            for id in &purged {
                lunco_modelica_core::experiment_journal::record_delete(journal, *id);
            }
        }
        bevy::log::info!(
            "[DeleteExperiment] removed {removed} run(s) (all={all}, id={target:?}, doc_id={doc:?})"
        );
    });
}

/// Rename an experiment run in the [`ExperimentRegistry`](lunco_experiments::ExperimentRegistry). Mirrors
/// `DeleteExperiment`'s id-as-string addressing so the same value the UI
/// holds (and API callers pass) resolves the run.
#[Command(default, simulation)]
pub struct RenameExperiment {
    /// Target run id (the `ExperimentId`'s inner value as a string).
    pub experiment_id: String,
    /// New display name.
    pub name: String,
}

#[on_command(RenameExperiment)]
pub fn on_rename_experiment(trigger: On<RenameExperiment>, mut commands: Commands) {
    let target = trigger.event().experiment_id.clone();
    let name = trigger.event().name.clone();
    commands.queue(move |world: &mut World| {
        let journal = world
            .get_resource::<lunco_doc_bevy::JournalResource>()
            .cloned();
        let mut reg = world.resource_mut::<lunco_experiments::ExperimentRegistry>();
        let id = reg
            .iter_all()
            .find(|e| e.id.0.to_string() == target)
            .map(|e| e.id);
        match id {
            Some(id) => {
                // Journal the rename (SetName) so the edit syncs + persists.
                let result = lunco_modelica_core::experiment_journal::apply_and_record(
                    &mut reg,
                    journal.as_ref(),
                    lunco_modelica_core::experiment_journal::ExperimentOp::SetName { id, name },
                );
                drop(reg);
                match result {
                    Ok(()) => bevy::log::info!("[RenameExperiment] {target} → renamed"),
                    Err(message) => {
                        bevy::log::warn!("[RenameExperiment] {message}");
                        world.commands().trigger(lunco_core::RuntimeError {
                            name: "experiment-edit-rejected".to_owned(),
                            message,
                        });
                    }
                }
            }
            None => bevy::log::warn!("[RenameExperiment] no run with id {target}"),
        }
    });
}

register_commands!(
    on_run_experiment,
    on_cancel_experiment,
    on_delete_experiment,
    on_rename_experiment,
);

/// Registers the batch experiment commands.
pub struct ModelicaExperimentCommandsPlugin;

impl Plugin for ModelicaExperimentCommandsPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.register_deferred_command::<RunExperiment>();
    }
}
