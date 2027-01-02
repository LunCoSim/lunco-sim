//! Render-free Modelica runtime contracts.
//!
//! This package owns the ECS state and serialized worker protocol shared by
//! the compiler host, USD co-simulation, headless status surfaces, and UI
//! adapters. Rumoca compilation, DAE caching, and worker scheduling remain in
//! `lunco-modelica-worker`; consumers that only exchange runtime state do not
//! depend on that implementation closure.

use bevy::ecs::reflect::ReflectEvent;
use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
use lunco_modelica_ast::ast_extract::ModelicaVariableMetadata;
use lunco_signal::SignalExposure;
use rumoca_core::VarName;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

mod observations;
pub use observations::{
    ModelicaValueLayout, ModelicaVariableDeclarations, ModelicaVariableSlot, ModelicaVariables,
};

pub mod generated_source;
pub mod source_asset;

pub use source_asset::{ModelicaSource, ModelicaSourceAssetPlugin, ModelicaSourceLoader};

/// Edit one mutable scalar parameter in the selected participant's source and
/// install the checked replacement session. The headless Modelica core owns
/// validation, authored mutation and terminal completion in every host.
#[lunco_core::Command(simulation)]
pub struct SetModelicaParameter {
    /// Existing participant selected by its stable API identity over transports.
    #[authz_target]
    pub entity: Entity,
    /// Exact scalar parameter declared by the selected source class.
    pub key: String,
    /// Finite value admitted by the parameter's checked bounds.
    pub value: f64,
}

/// Exact document and admitted library revisions supplied to a live compile.
/// The core document owner captures and validates this lease; solver workers
/// retain the corresponding immutable source bytes independently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelicaSourceSnapshot {
    /// Exact runtime lease, text generation and compiler URI for each source.
    pub documents: Vec<(lunco_workspace::PinnedDocumentRuntimeOwner, u64, String)>,
    pub source_roots: Vec<(String, u64)>,
}

/// Facts for one scalar identity in the installed checked Modelica session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelicaScalarMetadata {
    pub unit: Option<String>,
    /// Declared `displayUnit`, the unit the value is presented in.
    pub display_unit: Option<String>,
    pub description: Option<String>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

/// Fixed internal solver step of a live worker: a third of the default
/// simulation tick, independent of the live simulation rate.
pub const LIVE_INTERNAL_STEP_SECS: f64 = (1.0 / lunco_core_runtime::DEFAULT_SIMULATION_HZ) / 3.0;

/// Longest time between two looks of a live solver for a condition that changed
/// (`soc <= 0.0`), beside those at the end of each internal step. A change that
/// lasts longer than this is always found, and then located to roundoff. Each
/// look evaluates the conditions of the whole model.
pub const LIVE_CONDITION_SCAN_SECS: f64 = 1.0e-3;

/// The time span a live session names to Rumoca, which looks for changed
/// conditions 64 times in it (`RootLocationPlan::STANDARD`). Live sessions have
/// no end; the span means nothing else.
pub const LIVE_CONDITION_SCAN_SPAN_SECS: f64 = LIVE_CONDITION_SCAN_SECS * 64.0;

/// Maximum interval one live worker transaction may integrate: 32 internal steps.
pub const MAX_MACRO_STEP_DT: f64 = LIVE_INTERNAL_STEP_SECS * 32.0;

/// The same span for a model whose conditions only change at events: one look at
/// the end of each step is enough. With the looks of
/// [`LIVE_CONDITION_SCAN_SECS`] a large model that works once a second was
/// evaluated a thousand times a second.
pub const LIVE_SAMPLED_SCAN_SPAN_SECS: f64 = MAX_MACRO_STEP_DT * 64.0;

/// Worker cache budgets. Insert before `ModelicaExecutionPlugin` to configure them.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelicaCacheLimits {
    /// Maximum bytes of relocatable native compiler stencils held in memory.
    #[serde(default = "default_native_compilation_bytes")]
    pub native_compilation_bytes: std::num::NonZeroUsize,
    /// Maximum number of compiled DAE artifacts retained in memory.
    pub compiled_artifact_entries: usize,
}

/// Positive cache capacities admitted before starting Modelica workers.
#[derive(Clone, Copy, Debug)]
pub struct ModelicaCacheCapacities {
    pub compiled_artifacts: std::num::NonZeroUsize,
}

fn default_native_compilation_bytes() -> std::num::NonZeroUsize {
    std::num::NonZeroUsize::new(64 * 1024 * 1024).unwrap()
}

impl Default for ModelicaCacheLimits {
    fn default() -> Self {
        Self {
            compiled_artifact_entries: 64,
            native_compilation_bytes: default_native_compilation_bytes(),
        }
    }
}

impl ModelicaCacheLimits {
    /// Validate the runtime DTO once at admission and return positive capacities.
    pub fn validate(&self) -> Result<ModelicaCacheCapacities, String> {
        let compiled =
            std::num::NonZeroUsize::new(self.compiled_artifact_entries).ok_or_else(|| {
                "Modelica compiled-artifact cache capacity must be positive".to_owned()
            })?;
        Ok(ModelicaCacheCapacities {
            compiled_artifacts: compiled,
        })
    }
}

const COMMUNICATION_EPS: f64 = 1e-9;

/// Validate an authored Modelica communication period. Whether it is a whole
/// number of ticks depends on the live simulation rate; [`communication_ticks`]
/// checks that at each communication point.
pub fn validate_communication_period_secs(value: f64) -> Result<f64, String> {
    if !value.is_finite() || value <= 0.0 || value > MAX_MACRO_STEP_DT {
        return Err(format!(
            "invalid Modelica communication period {value:?}; expected a finite value in (0, {MAX_MACRO_STEP_DT:.9}]s"
        ));
    }
    Ok(value)
}

/// Whether two resolved periods describe the same schedule. An omitted period
/// (every tick) matches only another omitted period.
pub fn same_communication_period(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => (left - right).abs() <= COMMUNICATION_EPS,
        _ => false,
    }
}

/// Master ticks in one communication interval at the current tick duration.
/// An omitted period exchanges on every tick; an authored period must be a
/// whole, positive number of ticks.
pub fn communication_ticks(period_secs: Option<f64>, secs_per_tick: f64) -> Result<u64, String> {
    let Some(period) = period_secs else {
        return Ok(1);
    };
    let period = validate_communication_period_secs(period)?;
    let ticks = (period / secs_per_tick).round();
    if ticks < 1.0 || (ticks * secs_per_tick - period).abs() > COMMUNICATION_EPS {
        return Err(format!(
            "Modelica communication period {period:?}s is not a whole number of simulation ticks of {secs_per_tick:.9}s"
        ));
    }
    Ok(ticks as u64)
}

/// Resolve the authored communication-period opinion shared by USD and the
/// live participant. Omission means every simulation tick (`None`); an
/// explicit malformed value is an authoring error.
pub fn resolve_communication_period_secs(
    authored: bool,
    value: Option<f64>,
) -> Result<Option<f64>, String> {
    if !authored {
        return Ok(None);
    }
    value
        .ok_or_else(|| "not a valid authored real value".to_string())
        .and_then(validate_communication_period_secs)
        .map(Some)
}

/// What an authored program asks of its live solver.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelicaLiveSolverRequest {
    /// The program promised to be fast enough to drive a predicted body.
    pub realtime_safe: bool,
    /// Relative and absolute error per internal step; `None` takes
    /// [`LIVE_TOLERANCE`].
    pub tolerance: Option<f64>,
}

/// Solver tolerance of a live model whose program asks for none.
///
/// Deliberately neither the model's `experiment(Tolerance=…)` annotation nor the
/// batch runner's default: those describe an offline run.
pub const LIVE_TOLERANCE: f64 = 1e-6;

/// Tightest tolerance a live solver accepts. Below it the rounding of `f64`
/// is larger than the error the solver would control.
pub const MIN_LIVE_TOLERANCE: f64 = 1e-13;

/// Resolve the authored solver tolerance of one program. Omission means
/// [`LIVE_TOLERANCE`] (`None`); an explicit malformed value is an authoring error.
pub fn resolve_solver_tolerance(authored: bool, value: Option<f64>) -> Result<Option<f64>, String> {
    if !authored {
        return Ok(None);
    }
    let value = value.ok_or_else(|| "not a valid authored real value".to_string())?;
    if !(MIN_LIVE_TOLERANCE..=1e-2).contains(&value) {
        return Err(format!(
            "invalid Modelica solver tolerance {value:?}; expected a value from {MIN_LIVE_TOLERANCE:?} to 0.01"
        ));
    }
    Ok(Some(value))
}

/// Values exchanged in one accepted Modelica communication transaction.
///
/// Inputs and outputs are retained together so observations can distinguish a
/// consumed input from a newer connected value and identify the exact outputs
/// produced by that input vector.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelicaStepSample {
    pub session_id: u64,
    pub step_id: u64,
    pub input_time_s: f64,
    pub output_time_s: f64,
    pub inputs: Vec<(String, f64)>,
    /// Worker outputs with shared canonical names and native f64 values.
    pub outputs: Vec<(VarName, f64)>,
}

/// One exact communication transaction awaiting a worker result.
#[derive(Debug, Clone, PartialEq)]
pub struct InFlightModelicaStep {
    pub step_id: u64,
    /// Integer endpoint on this participant's master-tick timeline.
    pub stop_tick: u64,
    pub start_time: f64,
    pub stop_time: f64,
    /// The values sent to the solver, in stable name order.
    pub sampled_inputs: Vec<(String, f64)>,
    /// Monotonic owner timestamp used for diagnostic response-latency samples.
    pub submitted_at: web_time::Instant,
}

/// Channels for communicating with the background simulation worker.
#[derive(Resource)]
pub struct ModelicaChannels {
    pub tx: Sender<ModelicaCommand>,
    pub rx: Receiver<ModelicaResult>,
    pub preparation_rx: Receiver<ModelicaPreparationResult>,
    #[cfg(target_arch = "wasm32")]
    pub rx_cmd: Receiver<ModelicaCommand>,
    #[cfg(target_arch = "wasm32")]
    pub tx_res: ModelicaResponseSender,
}

impl ModelicaChannels {
    /// Wake the preparation owner for either a queued reply or a terminal
    /// transport disconnection, without consuming the request's result.
    pub fn preparation_result_ready(&self) -> bool {
        let mut select = crossbeam_channel::Select::new();
        select.recv(&self.preparation_rx);
        select.try_ready().is_ok()
    }
}

/// Identity of one scene-owned preparation request, independent of ECS actors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModelicaPreparationId {
    pub scene_generation: u64,
    pub sequence: u64,
}

#[derive(Serialize, Deserialize)]
pub struct ModelicaInitializationOutcome {
    /// Settled observations in exactly the requested probe order.
    pub values: Vec<f64>,
    /// Settled observations of the original DAE's named state coordinates.
    /// These are joint-solution values, not start guesses or solver-chart slots.
    pub state_values: Vec<(String, f64)>,
    pub solver: Arc<ModelicaLiveSolverSnapshot>,
    pub construction_profile: ModelicaConstructionProfile,
}

/// A source declaration preparation is bound to the exact requesting actor
/// lease. It requires a checked DAE and creates no solver or participant.
#[derive(Clone, Serialize, Deserialize)]
pub struct ModelicaInterfaceOutcome {
    pub entity: Entity,
    pub session_id: u64,
    pub doc_uri: String,
    pub parameter_overrides: Vec<(String, f64)>,
    pub authored_bindings: ModelicaAuthoredBindings,
    pub interface: lunco_modelica_ast::resolved_interface::ResolvedModelicaInterface,
    pub library_revision: u64,
}

/// Source declarations accepted for this actor's exact source lease.
#[derive(Component, Clone)]
pub struct ModelicaResolvedInterface(pub Arc<ModelicaInterfaceOutcome>);

#[derive(Serialize, Deserialize)]
pub enum ModelicaPreparationOutcome {
    Interface(ModelicaInterfaceOutcome),
    Initialization(ModelicaInitializationOutcome),
}

#[derive(Serialize, Deserialize)]
pub struct ModelicaPreparationResult {
    pub request_id: ModelicaPreparationId,
    pub outcome: Result<ModelicaPreparationOutcome, String>,
}

/// Worker replies carry their owning lifecycle across every transport.
#[derive(Serialize, Deserialize)]
pub enum ModelicaWorkerResponse {
    Participant(ModelicaResult),
    Preparation(ModelicaPreparationResult),
}

impl From<ModelicaResult> for ModelicaWorkerResponse {
    fn from(result: ModelicaResult) -> Self {
        Self::Participant(result)
    }
}

impl From<ModelicaPreparationResult> for ModelicaWorkerResponse {
    fn from(result: ModelicaPreparationResult) -> Self {
        Self::Preparation(result)
    }
}

/// Route a worker response directly to its consumer. Native workers and the
/// browser transport use the same typed boundary without a forwarding thread.
#[derive(Clone)]
pub struct ModelicaResponseSender {
    participant: Sender<ModelicaResult>,
    preparation: Sender<ModelicaPreparationResult>,
}

impl ModelicaResponseSender {
    pub fn new(
        participant: Sender<ModelicaResult>,
        preparation: Sender<ModelicaPreparationResult>,
    ) -> Self {
        Self {
            participant,
            preparation,
        }
    }

    pub fn send(
        &self,
        response: impl Into<ModelicaWorkerResponse>,
    ) -> Result<(), crossbeam_channel::SendError<ModelicaWorkerResponse>> {
        match response.into() {
            ModelicaWorkerResponse::Participant(result) => self
                .participant
                .send(result)
                .map_err(|error| crossbeam_channel::SendError(error.0.into())),
            ModelicaWorkerResponse::Preparation(result) => self
                .preparation
                .send(result)
                .map_err(|error| crossbeam_channel::SendError(error.0.into())),
        }
    }
}

/// The admitted actor's execution domain, retained through cached rebuilds.
/// Native document construction must not occupy a scene solver owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelicaExecutionDomain {
    Scene,
    Document,
}

/// Immutable checked batch artifact from the shared native compiler owner.
#[cfg(not(target_arch = "wasm32"))]
pub struct ModelicaBatchArtifact {
    pub dae: std::sync::Arc<rumoca_ir_dae::Dae>,
    pub source_content: lunco_hash::content::Cid,
    /// Requested parameter bindings that Rumoca applied at instantiation
    /// (structural, non-tunable parameters). The run must not pass these to
    /// the solver as tunable overrides again.
    pub structural_overrides: Vec<(String, f64)>,
}

/// Instance bindings awaiting checked compiler classification.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ModelicaAuthoredBindings {
    pub values: Vec<(String, f64)>,
    /// Names proven to have a distinct input owner on the same entity. The
    /// compiler first admits its own declared inputs and parameters; a name
    /// absent from that boundary may then remain with the external owner.
    pub external_inputs: BTreeSet<String>,
}

/// Commands sent to the background simulation worker.
#[derive(Serialize, Deserialize)]
pub enum ModelicaCommand {
    /// Compile the authored parameter intent and expose its checked scalar interface.
    PrepareInterface {
        request_id: ModelicaPreparationId,
        entity: Entity,
        session_id: u64,
        model_name: String,
        source: String,
        doc_uri: String,
        extra_sources: Vec<(String, String)>,
        parameter_overrides: Vec<(String, f64)>,
        authored_bindings: ModelicaAuthoredBindings,
    },
    /// Solve initial equations and observe selected probes without installing
    /// an actor, a live integrator, or any telemetry publication.
    Initialize {
        request_id: ModelicaPreparationId,
        model_name: String,
        source: String,
        doc_uri: String,
        extra_sources: Vec<(String, String)>,
        /// Compiler source-root revision admitted by interface preparation.
        expected_library_revision: Option<u64>,
        parameter_overrides: Vec<(String, f64)>,
        authored_bindings: ModelicaAuthoredBindings,
        initial_inputs: Vec<(String, f64)>,
        probes: Vec<String>,
    },
    CancelPreparation {
        request_id: ModelicaPreparationId,
    },
    Step {
        entity: Entity,
        session_id: u64,
        step_id: u64,
        start_time: f64,
        stop_time: f64,
        model_name: String,
        inputs: Vec<(String, f64)>,
        dt: f64,
    },
    Compile {
        entity: Entity,
        session_id: u64,
        execution_domain: ModelicaExecutionDomain,
        model_name: String,
        source: String,
        live_solver: ModelicaLiveSolverRequest,
        doc_uri: String,
        extra_sources: Vec<(String, String)>,
        /// Compiler source-root revision admitted by interface preparation.
        expected_library_revision: Option<u64>,
        #[serde(default)]
        parameter_overrides: Vec<(String, f64)>,
        /// Authored scalar bindings whose Modelica variability is resolved by
        /// the checked compiler, including inherited declarations.
        authored_bindings: ModelicaAuthoredBindings,
        /// Explicit finite input values admitted before solver initialization.
        initial_inputs: Vec<(String, f64)>,
        /// Named source-state observations from a checked coupled initial
        /// solution. None requests ordinary initialization; Some requires the
        /// owner to validate completeness even when the vector is empty.
        /// Accepted free-state coordinates become exact initialization
        /// constraints, never numerical start guesses.
        initial_state_values: Option<Vec<(String, f64)>>,
        /// Clock reading of the running instance at which this one takes over
        /// from it. The running instance stays installed, under this session,
        /// when the new one is refused. None starts a new instance at zero.
        take_over_at: Option<f64>,
    },
    UpdateParameters {
        entity: Entity,
        session_id: u64,
        model_name: String,
        source: String,
        /// Exact changed scalar; the worker retains all other instance overrides.
        parameter_name: String,
        parameter_value: f64,
        /// Current admitted inputs, including edits made while paused.
        initial_inputs: Vec<(String, f64)>,
    },
    Reset {
        entity: Entity,
        session_id: u64,
        /// Exact installed instance whose cached context may be rebuilt.
        target: ModelicaResetTarget,
        /// Current admitted inputs, including writes made while paused.
        initial_inputs: Vec<(String, f64)>,
    },
    Despawn {
        entity: Entity,
    },
    LoadSourceRoot {
        id: String,
        /// Source-root operation identity assigned by the registry. A newer
        /// load or unload for the same id fences late preparation results.
        operation_id: u64,
        payload: LoadSourceRootPayload,
    },
    UnloadSourceRoot {
        id: String,
        /// Monotonic registry operation identity that fences older loads.
        operation_id: u64,
    },
    /// Native batch preparation shares the admitted source roots and cache.
    /// This typed in-process request never crosses the serialized worker wire.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    CompileBatch {
        model_name: String,
        source: String,
        doc_uri: String,
        extra_sources: Vec<(String, String)>,
        /// Parameter bindings checked against the instance and applied at
        /// translation: structural (`Evaluate = true`) parameters become root
        /// modifications, as `extends <Class>(name = value)` would make them.
        #[serde(default)]
        parameter_overrides: Vec<(String, f64)>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        reply: Sender<Result<ModelicaBatchArtifact, String>>,
    },
}

/// Cached instance authority retained across a reset transaction.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelicaResetTarget {
    pub session_id: u64,
    pub model_name: String,
    pub library_revision: u64,
}

/// Source-root payload carried to the compiler worker.
#[derive(Serialize, Deserialize)]
pub enum LoadSourceRootPayload {
    /// The complete paired source artifact owned by the installed library.
    SourceLibrary,
    Disk {
        root_dir: PathBuf,
    },
    /// One file owned by the bundled Modelica asset library. Native workers
    /// resolve and read the asset during immutable source-root preparation.
    BundledModel {
        filename: String,
    },
    /// A structured package owned by the bundled Modelica asset library.
    BundledPackage {
        root: String,
    },
    /// One workspace file admitted by the workspace document owner.
    WorkspaceFile {
        path: PathBuf,
    },
    InMemory {
        label: String,
        files: Vec<(String, String)>,
    },
}

/// Application-lifetime worker failure. Scene teardown cannot revive a dead
/// transport; subsequent compile requests reject with this exact diagnostic.
#[derive(Resource, Default)]
pub struct ModelicaWorkerFailure(pub Option<String>);

/// Result received from the background simulation worker.
#[derive(Serialize, Deserialize)]
pub struct ModelicaResult {
    /// Worker-wide transport/startup failure, consumed before entity routing.
    #[serde(default)]
    pub worker_failure: Option<String>,
    pub entity: Entity,
    pub session_id: u64,
    /// Presentation-only preparation transition; never a solver transaction.
    #[serde(default)]
    pub preparation_phase: Option<ModelicaPreparationPhase>,
    #[serde(default)]
    pub step_id: Option<u64>,
    pub new_time: f64,
    /// Canonical name handles serialize as text on the external worker wire.
    pub outputs: Vec<(VarName, f64)>,
    pub detected_symbols: Vec<(String, f64)>,
    /// Exact scalar declaration facts from the checked DAE.
    /// Published once when construction installs or replaces a live stepper.
    pub variable_metadata: Option<BTreeMap<String, ModelicaScalarMetadata>>,
    pub error: Option<String>,
    pub log_message: Option<String>,
    pub is_new_model: bool,
    pub is_parameter_update: bool,
    pub is_reset: bool,
    pub detected_input_names: Vec<String>,
    /// Parameter declarations from the checked DAE, independent of whether
    /// their source binding was a literal or an inherited expression.
    pub detected_parameter_names: Vec<String>,
    /// Checked type and source-edit authority for the exact installed instance.
    pub checked_interface:
        Option<Arc<lunco_modelica_ast::resolved_interface::ResolvedModelicaInterface>>,
    #[serde(default)]
    pub experiment_start_time: Option<f64>,
    #[serde(default)]
    pub experiment_stop_time: Option<f64>,
    #[serde(default)]
    pub experiment_tolerance: Option<f64>,
    #[serde(default)]
    pub experiment_interval: Option<f64>,
    #[serde(default)]
    pub experiment_solver: Option<String>,
    #[serde(default)]
    pub compiled_model_name: Option<String>,
    #[serde(default)]
    pub loaded_source_root_id: Option<String>,
    /// Authored top-level namespaces installed by this exact source-set operation.
    #[serde(default)]
    pub loaded_source_root_namespaces: Vec<String>,
    #[serde(default)]
    pub loaded_source_root_sources: Vec<lunco_modelica_ast::resource_uri::SourceFileFacts>,
    /// Parsed documents from the exact source snapshot accepted by the worker.
    /// The authoring mirror consumes these documents without parsing source on
    /// the page thread or repeating worker preparation.
    #[serde(default)]
    pub loaded_source_root_documents: Vec<lunco_modelica_ast::resource_uri::SourceFileSnapshot>,
    /// Source-set unload acknowledgement from the Modelica worker.
    #[serde(default)]
    pub unloaded_source_root_id: Option<String>,
    /// Registry operation identity associated with a source-root result.
    #[serde(default)]
    pub source_root_operation_id: Option<u64>,
    #[serde(default)]
    pub compile_diagnostics: Vec<lunco_doc::Diagnostic>,
    /// Solver execution duration for a completed live worker step, in ns.
    /// Absent when the result did not execute the solver (for example, a
    /// deferred first-step preparation).
    #[serde(default)]
    pub worker_step_duration_ns: Option<u64>,
    /// Number of queued/in-flight worker tasks when this step starts.
    /// Browser worker transports may not expose their internal queue depth.
    #[serde(default)]
    pub worker_backlog_count: Option<u64>,
    /// Resolved live solver and exact backend-neutral settings used by the
    /// worker for this model session. Present on successful compile, reset,
    /// parameter-update, and step results.
    #[serde(default)]
    pub live_solver_snapshot: Option<Arc<ModelicaLiveSolverSnapshot>>,
}

impl ModelicaResult {
    /// A terminal worker-owner diagnostic has no participant identity.
    pub fn worker_failure(error: impl Into<String>) -> Self {
        Self {
            worker_failure: Some(error.into()),
            ..Default::default()
        }
    }
}

impl Default for ModelicaResult {
    fn default() -> Self {
        Self {
            worker_failure: None,
            entity: Entity::PLACEHOLDER,
            session_id: 0,
            preparation_phase: None,
            step_id: None,
            new_time: 0.0,
            outputs: Vec::new(),
            detected_symbols: Vec::new(),
            variable_metadata: None,
            error: None,
            log_message: None,
            is_new_model: false,
            is_parameter_update: false,
            is_reset: false,
            detected_input_names: Vec::new(),
            detected_parameter_names: Vec::new(),
            checked_interface: None,
            experiment_start_time: None,
            experiment_stop_time: None,
            experiment_tolerance: None,
            experiment_interval: None,
            experiment_solver: None,
            compiled_model_name: None,
            loaded_source_root_id: None,
            loaded_source_root_namespaces: Vec::new(),
            loaded_source_root_sources: Vec::new(),
            loaded_source_root_documents: Vec::new(),
            unloaded_source_root_id: None,
            source_root_operation_id: None,
            compile_diagnostics: Vec::new(),
            worker_step_duration_ns: None,
            worker_backlog_count: None,
            live_solver_snapshot: None,
        }
    }
}

/// Owner-reported stages of preparing one live Modelica participant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModelicaPreparationPhase {
    QueuedForCompilation,
    ConstructingSession,
    LiveSolverConstructed(ModelicaConstructionProfile),
}

/// Wall-clock service measurements for one successful live construction.
/// These diagnostics do not participate in solver state or scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelicaConstructionProfile {
    /// Unavailable when the transport does not expose the construction queue.
    pub queue_wait_ns: Option<u64>,
    pub session_ns: u64,
    pub metadata_ns: u64,
    pub initial_observation_ns: u64,
}

/// The registered solver capabilities selected for one live Modelica model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelicaSolverCapabilities {
    /// The backend declares that it is safe inside the frame loop.
    pub usable_live: bool,
    /// The backend declares that it follows the caller's fixed step sequence.
    pub fixed_step: bool,
    /// The backend declares reproducible results for identical inputs.
    pub deterministic: bool,
}

/// Runtime context used to resolve a live Modelica solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelicaRuntimeProfile {
    /// The model is stepped by the live frame-loop co-simulation path.
    pub live: bool,
    /// The model drives a client-predicted body.
    pub predicted: bool,
}

/// Backend-neutral numerical settings passed to the resolved live solver.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelicaSolverParameters {
    /// Absolute error tolerance.
    pub atol: f64,
    /// Relative error tolerance.
    pub rtol: f64,
    /// Initial or maximum internal solver step.
    pub h0: Option<f64>,
    /// Solver time window start.
    pub t_start: f64,
    /// Solver time window end.
    pub t_end: f64,
}

/// Admitted live solver facts retained by a `ModelicaModel`.
///
/// Parameter overrides are sorted by name and retain their native `f64`
/// values. The snapshot is emitted by the same worker plan used to construct
/// the live stepper, so capture cannot recompute a different solver choice.
/// The worker cache, receipts and admitted model share these immutable facts;
/// stepping does not copy parameter names or initial samples.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelicaLiveSolverSnapshot {
    /// Compiler-owned source-root revision captured for this construction.
    /// Absent only when the transport cannot provide that owner identity.
    pub admitted_library_revision: Option<u64>,
    /// Canonical id of the registered backend selected for this model.
    pub solver_id: String,
    /// Capabilities declared by the selected backend.
    pub capabilities: ModelicaSolverCapabilities,
    /// Live and prediction requirements used for resolution.
    pub profile: ModelicaRuntimeProfile,
    /// Numerical settings passed to the backend option translator.
    pub parameters: ModelicaSolverParameters,
    /// Sorted instance overrides passed into DAE lowering.
    pub parameter_overrides: Vec<(String, f64)>,
    /// Sorted finite input samples admitted before initialization.
    pub initial_inputs: Vec<(String, f64)>,
    /// Exact free-state constraints accepted by checked initialization
    /// admission. This contains the applied constraints, not all candidate
    /// source-state observations supplied by a coupled solution.
    pub initial_state_overrides: Vec<(String, f64)>,
}

/// Bounded aggregate diagnostics for the live Modelica step handoff.
///
/// This records one compact sample per completed worker step. It does not
/// retain traces or variable payloads, so `CosimStatus` can expose the worker
/// service cost and response delay without adding per-frame sampling work.
#[derive(Resource, Default)]
pub struct ModelicaStepDiagnostics {
    participants: HashMap<Entity, ModelicaParticipantStepDiagnostics>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelicaParticipantStepDiagnostics {
    pub session_id: u64,
    pub samples: u64,
    pub last_worker_step_duration_ns: u64,
    pub total_worker_step_duration_ns: u64,
    pub max_worker_step_duration_ns: u64,
    pub last_response_latency_ns: u64,
    pub max_response_latency_ns: u64,
    pub last_worker_backlog_count: Option<u64>,
    pub max_worker_backlog_count: Option<u64>,
}

impl ModelicaStepDiagnostics {
    pub fn participant(&self, entity: Entity) -> Option<&ModelicaParticipantStepDiagnostics> {
        self.participants.get(&entity)
    }

    pub fn participants(
        &self,
    ) -> impl Iterator<Item = (Entity, &ModelicaParticipantStepDiagnostics)> {
        self.participants
            .iter()
            .map(|(entity, diagnostics)| (*entity, diagnostics))
    }

    pub fn begin_session(&mut self, entity: Entity, session_id: u64) {
        self.participants.insert(
            entity,
            ModelicaParticipantStepDiagnostics {
                session_id,
                ..Default::default()
            },
        );
    }

    pub fn record_step(
        &mut self,
        entity: Entity,
        session_id: u64,
        worker_step_duration_ns: u64,
        response_latency_ns: u64,
        worker_backlog_count: Option<u64>,
    ) {
        let diagnostics = self.participants.entry(entity).or_default();
        if diagnostics.session_id != session_id {
            *diagnostics = ModelicaParticipantStepDiagnostics {
                session_id,
                ..Default::default()
            };
        }
        diagnostics.samples = diagnostics.samples.saturating_add(1);
        diagnostics.last_worker_step_duration_ns = worker_step_duration_ns;
        diagnostics.total_worker_step_duration_ns = diagnostics
            .total_worker_step_duration_ns
            .saturating_add(worker_step_duration_ns);
        diagnostics.max_worker_step_duration_ns = diagnostics
            .max_worker_step_duration_ns
            .max(worker_step_duration_ns);
        diagnostics.last_response_latency_ns = response_latency_ns;
        diagnostics.max_response_latency_ns =
            diagnostics.max_response_latency_ns.max(response_latency_ns);
        diagnostics.last_worker_backlog_count = worker_backlog_count;
        if let Some(count) = worker_backlog_count {
            diagnostics.max_worker_backlog_count = Some(
                diagnostics
                    .max_worker_backlog_count
                    .map_or(count, |current| current.max(count)),
            );
        }
    }

    pub fn remove(&mut self, entity: Entity) {
        self.participants.remove(&entity);
    }
}

/// Component attached to every live Modelica participant.
#[derive(Component, Reflect)]
#[reflect(Component)]
#[require(ModelicaVariables)]
pub struct ModelicaModel {
    pub model_name: String,
    #[reflect(ignore)]
    pub source_uri: String,
    pub current_time: f64,
    /// Seconds projected from `master_clock`, never an accumulated duration.
    pub target_time: f64,
    /// Authored communication period; `None` exchanges on every tick.
    pub communication_period_secs: Option<f64>,
    /// What the authored program asks of the solver; kept across recompiles.
    #[reflect(ignore)]
    pub live_solver: ModelicaLiveSolverRequest,
    /// Resettable child of the authoritative physics tick.
    #[reflect(ignore)]
    pub master_clock: lunco_core_runtime::TickClock,
    /// Last accepted communication endpoint in master intervals.
    #[reflect(ignore)]
    pub communication_tick: u64,
    /// Next communication point, in seconds of this participant's clock.
    #[reflect(ignore)]
    pub next_communication_time: f64,
    pub last_step_time: f64,
    pub session_id: u64,
    pub paused: bool,
    #[reflect(@lunco_core::ReflectReadOnly)]
    pub parameters: bevy::platform::collections::HashMap<String, f64>,
    #[reflect(@lunco_core::ReflectReadOnly)]
    pub inputs: bevy::platform::collections::HashMap<String, f64>,
    /// Inputs latched at the start of the current communication interval.
    /// Slower participants retain this sample across intervening master ticks.
    #[reflect(ignore)]
    pub pending_step_inputs: Option<Vec<(String, f64)>>,
    #[reflect(ignore)]
    pub compiled_variables: Arc<ModelicaVariableDeclarations>,
    #[reflect(ignore)]
    pub checked_interface:
        Option<Arc<lunco_modelica_ast::resolved_interface::ResolvedModelicaInterface>>,
    #[reflect(ignore)]
    pub last_error: Option<String>,
    #[reflect(ignore)]
    pub document: lunco_doc::DocumentId,
    #[reflect(ignore)]
    pub is_stepping: bool,
    #[reflect(ignore)]
    pub in_flight_step: Option<InFlightModelicaStep>,
    /// Exact input sample that produced the currently published outputs.
    #[reflect(ignore)]
    pub last_accepted_step: Option<ModelicaStepSample>,
    #[reflect(ignore)]
    pub next_step_id: u64,
    #[reflect(ignore)]
    pub is_compiling: bool,
    #[reflect(ignore)]
    pub is_compiled: bool,
    #[reflect(ignore)]
    pub compiled_generation: u64,
    /// Source closure admitted for the pending or installed document session.
    #[reflect(ignore)]
    pub source_snapshot: Option<ModelicaSourceSnapshot>,
    /// Exact live solver plan that produced the installed stepper.
    #[reflect(ignore)]
    pub live_solver_snapshot: Option<Arc<ModelicaLiveSolverSnapshot>>,
    /// Immutable compiled facts admitted with this solver session.
    #[reflect(ignore)]
    pub variable_metadata: Option<Arc<BTreeMap<String, ModelicaScalarMetadata>>>,
    /// Last successful construction for this participant's admitted session.
    #[reflect(ignore)]
    pub construction_profile: Option<ModelicaConstructionProfile>,
    #[reflect(ignore)]
    pub pending_generation: u64,
    #[reflect(ignore)]
    pub resume_after_compile: bool,
    /// Another model of this participant that is about to take over its state.
    /// The shared clock stands until it has, or was refused.
    #[reflect(ignore)]
    pub take_over: Option<ModelicaTakeOver>,
}

/// Progress of a model that takes over from the running one between two steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelicaTakeOver {
    /// Selected at the current tick; the running model first finishes it.
    Due,
    /// Sent to the worker, which keeps the running model until the new one has
    /// started.
    Started {
        model_name: String,
        source_uri: String,
    },
}

/// The outcome of a take-over. After an error the previous model goes on from
/// the state it had.
#[derive(Message, Clone, Debug)]
pub struct ModelicaTakeOverFinished {
    pub entity: Entity,
    pub result: Result<(), String>,
}

impl Default for ModelicaModel {
    fn default() -> Self {
        Self {
            model_name: String::new(),
            source_uri: String::new(),
            current_time: 0.0,
            target_time: 0.0,
            communication_period_secs: None,
            live_solver: ModelicaLiveSolverRequest::default(),
            master_clock: Default::default(),
            communication_tick: 0,
            next_communication_time: 0.0,
            last_step_time: 0.0,
            session_id: 0,
            paused: false,
            parameters: Default::default(),
            inputs: Default::default(),
            pending_step_inputs: None,
            compiled_variables: Arc::default(),
            checked_interface: None,
            last_error: None,
            document: lunco_doc::DocumentId::default(),
            is_stepping: false,
            in_flight_step: None,
            last_accepted_step: None,
            next_step_id: 1,
            is_compiling: false,
            is_compiled: false,
            compiled_generation: 0,
            source_snapshot: None,
            live_solver_snapshot: None,
            variable_metadata: None,
            construction_profile: None,
            pending_generation: 0,
            resume_after_compile: false,
            take_over: None,
        }
    }
}

impl ModelicaModel {
    /// Master ticks in one communication period at the scene's step rate.
    #[inline]
    pub fn validated_communication_period_secs(&self) -> Result<Option<f64>, String> {
        self.communication_period_secs
            .map(validate_communication_period_secs)
            .transpose()
    }

    /// The next communication point, in seconds of this participant's clock.
    #[inline]
    pub fn reset_communication_schedule(
        &mut self,
        timeline: &lunco_core_runtime::SimulationTimeline,
    ) -> Result<(), String> {
        self.next_communication_time = self
            .master_clock
            .seconds_at(self.next_communication_tick(timeline)?);
        Ok(())
    }

    /// Next endpoint, validated before dispatch or publication.
    ///
    /// Ticks already taken in the open interval keep the step they ran with and
    /// the rest run at the live rate. When a rate change leaves no boundary
    /// exactly one period after the start, the interval closes on the last one
    /// within the period.
    pub fn next_communication_tick(
        &self,
        timeline: &lunco_core_runtime::SimulationTimeline,
    ) -> Result<u64, String> {
        let ticks = communication_ticks(self.communication_period_secs, timeline.secs_per_tick())?;
        let start = self.communication_tick;
        let first = start
            .checked_add(1)
            .ok_or("Modelica communication tick range exhausted")?;
        let Some(period) = self.communication_period_secs else {
            return Ok(first);
        };
        let start_secs = self.master_clock.seconds_at(start);
        let open_secs = |tick| self.master_clock.seconds_at(tick) - start_secs;
        let mut end = self.master_clock.elapsed_ticks().max(start);
        let remaining = period - open_secs(end) + COMMUNICATION_EPS;
        if remaining >= 0.0 {
            let more = (remaining / timeline.secs_per_tick()).floor() as u64;
            end = end
                .checked_add(more.min(ticks))
                .ok_or("Modelica communication tick range exhausted")?;
        } else {
            while end > first && open_secs(end) > period + COMMUNICATION_EPS {
                end -= 1;
            }
        }
        Ok(end.max(first))
    }

    /// May the result of the step under way enter the simulation?
    ///
    /// A step is solved while the ticks of its interval run, because its inputs
    /// are latched at the interval's start. Its result belongs to the end: an
    /// early one waits for the tick that closes the interval, so the state never
    /// depends on the speed of the solver. A model whose clock stands, or that
    /// is about to be replaced, gets its result at once: that tick would not come.
    pub fn in_flight_step_is_due(&self) -> bool {
        self.in_flight_step.as_ref().is_none_or(|step| {
            self.paused
                || !self.is_compiled
                || self.is_compiling
                || self.take_over.is_some()
                || self.master_clock.elapsed_ticks() >= step.stop_tick
        })
    }

    /// Keep the end of the step under way on the live clock. After a change of
    /// the simulation rate the interval closes on the last tick that does not
    /// pass the solver's endpoint; the next step starts from that endpoint.
    pub fn refit_in_flight_step(&mut self) {
        let now = self.master_clock.elapsed_ticks();
        let Some(mut step) = self.in_flight_step.take() else {
            return;
        };
        let passes = |tick| self.master_clock.seconds_at(tick) > step.stop_time + COMMUNICATION_EPS;
        if now < step.stop_tick {
            while step.stop_tick > now && passes(step.stop_tick) {
                step.stop_tick -= 1;
            }
            while !passes(step.stop_tick + 1) {
                step.stop_tick += 1;
            }
        }
        self.in_flight_step = Some(step);
    }

    /// Seconds at which the next step starts: the last communication point, or
    /// the solver's own endpoint when a rate change left them less than one
    /// interval apart.
    pub fn next_step_start_secs(&self) -> f64 {
        let point = self.master_clock.seconds_at(self.communication_tick);
        match &self.last_accepted_step {
            Some(_) if (self.current_time - point).abs() > COMMUNICATION_EPS => self.current_time,
            _ => point,
        }
    }

    /// The communication point of a model whose results the simulation does not
    /// wait for ([`ModelResultAdmission::WhenArrived`]): the latest whole number
    /// of its periods that has passed, so one step takes all of them. One step
    /// covers at most [`MAX_MACRO_STEP_DT`]; the rest follows in later steps.
    pub fn latest_communication_tick(
        &self,
        timeline: &lunco_core_runtime::SimulationTimeline,
    ) -> Result<u64, String> {
        let first = self.next_communication_tick(timeline)?;
        let start_secs = self.master_clock.seconds_at(self.communication_tick);
        let open_secs = |tick| self.master_clock.seconds_at(tick) - start_secs;
        let mut end = self.master_clock.elapsed_ticks();
        if end <= first {
            return Ok(first);
        }
        let mut limit = open_secs(end).min(MAX_MACRO_STEP_DT);
        if let Some(period) = self.communication_period_secs {
            limit = ((limit + COMMUNICATION_EPS) / period).floor() * period;
        }
        while end > first && open_secs(end) > limit + COMMUNICATION_EPS {
            end -= 1;
        }
        Ok(end)
    }

    /// Admit a physics boundary, or freeze this child while inactive.
    pub fn observe_master_tick(
        &mut self,
        master: lunco_core_runtime::SimTick,
        active: bool,
        timeline: &lunco_core_runtime::SimulationTimeline,
    ) -> Result<(), String> {
        self.master_clock
            .observe(master, active, timeline)
            .map_err(str::to_owned)?;
        self.target_time = self.master_clock.elapsed_secs();
        Ok(())
    }

    /// Retire the local timeline together with its solver session.
    pub fn clear_clock(&mut self) {
        self.master_clock = Default::default();
        self.communication_tick = 0;
        self.current_time = 0.0;
        self.target_time = 0.0;
        self.last_step_time = 0.0;
    }
}

/// When the results of model steps enter the simulation.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelResultAdmission {
    /// The next fixed step waits for the results of this one, so every run of
    /// the same inputs gives the same states.
    #[default]
    BeforeNextStep,
    /// A fixed step waits for no model. A result enters when it arrives, and
    /// the model's next step covers the time that has passed since.
    ///
    /// For a browser page that follows a host. The page receives its worker's
    /// results only between two frames, so waiting would limit it to one fixed
    /// step per frame, slower than the host it follows. The host's state is the
    /// authoritative one, and the page corrects its own to it.
    WhenArrived,
}

/// UI-agnostic notice emitted by the Modelica runtime.
#[derive(Message, Clone)]
pub struct ModelicaNotice {
    pub level: NoticeLevel,
    pub text: String,
}

/// Severity of a [`ModelicaNotice`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

/// Exact participant installation acknowledged by a document compile or reset.
#[derive(Clone, Debug)]
pub struct ModelicaLifecycleReceipt {
    pub entity: Entity,
    pub session_id: u64,
    pub generation: u64,
}

/// One terminal reply shared by cloned or coalesced lifecycle listeners.
#[derive(Clone)]
pub struct ModelicaLifecycleCompletion(
    Arc<std::sync::Mutex<Option<Sender<Result<ModelicaLifecycleReceipt, String>>>>>,
);

pub struct ModelicaLifecycleReply(Receiver<Result<ModelicaLifecycleReceipt, String>>);

impl ModelicaLifecycleCompletion {
    pub fn channel() -> (Self, ModelicaLifecycleReply) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        (
            Self(Arc::new(std::sync::Mutex::new(Some(tx)))),
            ModelicaLifecycleReply(rx),
        )
    }

    pub fn complete(&self, result: Result<ModelicaLifecycleReceipt, String>) {
        if let Some(sender) = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = sender.send(result);
        }
    }
}

impl ModelicaLifecycleReply {
    /// Retirement of every request owner is a terminal cancellation.
    pub fn try_take(&self) -> Option<Result<ModelicaLifecycleReceipt, String>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => Some(Err(
                "Modelica lifecycle request retired before completion".into(),
            )),
        }
    }
}

/// Core request to compile a Modelica document.
#[derive(Message, Clone)]
pub struct CompileRequested {
    pub completions: Vec<ModelicaLifecycleCompletion>,
    pub source: lunco_workspace::PinnedDocumentRuntimeOwner,
    /// Existing live participant when compilation is part of scene startup;
    /// `None` asks the document owner to reuse or create the document's model.
    pub entity: Option<Entity>,
    pub class: Option<String>,
    pub force: bool,
    pub resume_after_compile: bool,
}

/// A checked live solver session has been installed. Presentation may retire
/// bindings for that exact session without owning sample history.
#[derive(Message, Clone, Copy)]
pub struct ModelicaSessionStarted {
    pub entity: Entity,
    pub session_id: u64,
}

/// System sets for asynchronous worker lifecycle and fixed-step exchange.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelicaSet {
    /// Admit worker completions in `First`, before the virtual clock samples
    /// the causal barrier for this application update.
    HandleResponses,
    /// Admit compile intent independently of the fixed simulation clock.
    AdmitCompileRequests,
    /// Dispatch the next communication point in `FixedPostUpdate`, from the
    /// interval-start input sample, before the host integrates the same tick.
    SpawnRequests,
}

/// Render-free identity of a generated Modelica value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelicaSignalProvenance {
    pub source_asset: Option<String>,
    pub model_class: Option<String>,
    pub model_variable: Option<String>,
    pub canonical_name: Option<String>,
}

/// Authored-structure address map for a generated Modelica participant.
#[derive(Component, Clone, Debug, Default)]
pub struct ModelicaSignalLayout {
    pub exact_paths: BTreeMap<String, String>,
    pub prefixes: Vec<(String, String)>,
    pub exact_provenance: BTreeMap<String, ModelicaSignalProvenance>,
    pub provenance_prefixes: Vec<(String, ModelicaSignalProvenance)>,
    pub public_exact_paths: HashSet<String>,
    pub metadata: BTreeMap<String, ModelicaVariableMetadata>,
    pub root_path: String,
}

impl ModelicaSignalLayout {
    /// Project source-language metadata once at port admission. Live port
    /// consumers use the backend-neutral contract rather than this provenance map.
    pub fn port_contracts(&self) -> Result<lunco_port_core::ScalarPortContracts, String> {
        lunco_port_core::ScalarPortContracts::new(
            self.metadata
                .iter()
                .map(|(name, metadata)| {
                    let unit = metadata
                        .unit
                        .as_deref()
                        .map(lunco_engineering_values::UnitReference::identified)
                        .transpose()
                        .map_err(|error| format!("invalid unit for '{name}': {error}"))?;
                    Ok((
                        name.clone(),
                        lunco_port_core::ScalarPortContract {
                            unit,
                            ..Default::default()
                        },
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?,
        )
    }

    pub fn group_path(&self, variable: &str) -> Option<&str> {
        if let Some(path) = self.exact_paths.get(variable) {
            return Some(path);
        }
        self.prefixes
            .iter()
            .filter(|(prefix, _)| variable.starts_with(prefix))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, path)| path.as_str())
            .or_else(|| (!self.root_path.is_empty()).then_some(self.root_path.as_str()))
    }

    pub fn exposure(&self, variable: &str) -> SignalExposure {
        if self.public_exact_paths.contains(variable) {
            SignalExposure::Public
        } else {
            SignalExposure::Internal
        }
    }

    pub fn provenance(&self, variable: &str) -> Option<ModelicaSignalProvenance> {
        if let Some(identity) = self.exact_provenance.get(variable) {
            return Some(identity.clone());
        }
        self.provenance_prefixes
            .iter()
            .filter(|(prefix, _)| variable.starts_with(prefix))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(prefix, identity)| {
                let mut resolved = identity.clone();
                let suffix = variable.strip_prefix(prefix).unwrap_or_default();
                if !suffix.is_empty() {
                    resolved.model_variable = Some(suffix.to_string());
                }
                resolved
            })
    }
}

/// Marks the transient actor created by editor document compilation.
/// Supplied USD actors retain their geometry when their Modelica participation
/// is retired; only document-created actors are despawned in full.
#[derive(Component)]
pub struct EditorModelicaActor;

/// Retire one entity's Modelica participation. A document-created
/// [`EditorModelicaActor`] is despawned in full; a supplied actor is owned by
/// its scene, so it keeps its geometry and loses only the model and its
/// runtime pin. Scene teardown remains the only owner that despawns it.
pub fn retire_modelica_participation(commands: &mut Commands, entity: Entity, editor_actor: bool) {
    if editor_actor {
        commands.entity(entity).try_despawn();
    } else {
        commands
            .entity(entity)
            .try_remove::<(ModelicaModel, lunco_workspace::PinnedDocumentRuntimeOwner)>();
    }
}

/// Last admitted or retired Modelica session for a reusable ECS actor.
/// Component removal preserves this epoch; entity despawn ends its lifetime.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct ModelicaSessionEpoch(pub u64);
