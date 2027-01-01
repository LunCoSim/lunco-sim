//! Cross-thread Modelica worker transport for wasm32-unknown-unknown.
//!
//! Why this module exists
//! ----------------------
//! On native, `lunco_modelica_worker::worker::modelica_worker` runs on its own OS thread and exchanges
//! `ModelicaCommand` / `ModelicaWorkerResponse` over typed channels with the Bevy
//! main loop. The blocking compile / step work never blocks the UI.
//!
//! On wasm32-unknown-unknown there are no OS threads. Modelica work therefore
//! runs in a Web Worker carrying a second wasm instance
//! (`bin/lunica_worker.rs`). Bevy systems still see the same crossbeam
//! channels — only the bridge between them and the worker changes.
//!
//! Wire format
//! ----------
//! Commands and results round-trip through Bincode's serde codec with
//! `bincode::config::standard()`. Native and browser workers publish the same current
//! observations through ordered result messages. The response owner validates
//! them before the shared telemetry registry retains history.
//! The names of a model's outputs cross once; later steps send the values alone
//! ([`crate::observation_names`]).
//!
//! Lifecycle
//! ---------
//! 1. The main wasm instance constructs a `web_sys::Worker` from the worker
//!    bundle URL and stores it via [`install_worker`] together with the
//!    `ModelicaResponseSender` routing boundary. JS-side, the
//!    worker's `onmessage` is wired to a wasm-bindgen-exported callback that
//!    pushes deserialized results into that sender.
//! 2. A Bevy system [`pump_commands_to_worker`] drains the existing
//!    `ModelicaChannels.rx_cmd`, bincode-encodes each command, and calls
//!    `Worker::post_message(Uint8Array)`.
//! 3. The worker bundle (`bin/lunica_worker.rs`) decodes the bytes, runs
//!    `lunco_modelica_worker::worker::process_worker_command` against its local `ModelicaWorkerState`,
//!    and posts each `ModelicaWorkerResponse` back the same way.
//!
//! All wasm-only — `cfg(target_arch = "wasm32")` at the module level.

#![cfg(target_arch = "wasm32")]

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use bevy::prelude::*;
use crossbeam_channel::Sender;
use js_sys::Uint8Array;
use lunco_worker_transport::{Callbacks, WorkerPool as WorkerTransport};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::model_homes::ModelHomes;
use crate::observation_names::{ReceivedNames, WireObservation};
use lunco_core_runtime::LockExt;
use lunco_modelica_library::worker_bridge::{WorkerParseDone, WorkerParseFailed};
use lunco_modelica_runtime::{
    ModelicaChannels, ModelicaCommand, ModelicaPreparationId, ModelicaPreparationResult,
    ModelicaResponseSender, ModelicaResult, ModelicaWorkerResponse,
};

/// Wire-format envelope for the postMessage transport.
///
/// We can't use the bare `ModelicaCommand` enum for everything because the
/// worker also needs out-of-band setup (notably source library handoff: the main app
/// fetches and decodes the parsed source library bundle, then ships the resulting
/// `Vec<ParsedSourceDocument>` to the worker so the worker's
/// `GLOBAL_PARSED_SOURCE_BUNDLE` is populated before any compile arrives — without
/// this the worker's compiles would fail with `unresolved reference
/// Modelica.*`).
///
/// Keeping a single envelope means one bincode codec on each end and one
/// postMessage queue for the entire transport; the alternative
/// (multiplexing on a magic-byte prefix) is uglier and harder to extend.
#[derive(serde::Serialize, serde::Deserialize)]
pub enum WireMessage {
    ArtifactWriteTransferred {
        token: u64,
        path: std::path::PathBuf,
        header: lunco_experiments::artifact::RunArtifactHeader,
        limits: lunco_experiments::RunResultLimits,
    },
    ExperimentArtifact(lunco_experiments::artifact::ArtifactRequest),
    /// Required immutable cache configuration, posted first to every worker.
    ConfigureCacheLimits(lunco_modelica_runtime::ModelicaCacheLimits),
    /// Forward a Bevy-side `ModelicaCommand` to the worker for processing.
    /// 99 %+ of traffic is this variant.
    Command(ModelicaCommand),
    /// Install the source library bundle as the raw **compressed** `parsed-*.bin.zst`
    /// bytes (zstd-wrapped bincode of `Vec<ParsedSourceDocument>`). The
    /// worker decompresses + bincode-decodes off the main thread, then signals
    /// readiness with [`WireResult::LibraryReady`].
    ///
    /// This is the boot path: shipping the ~19 MB compressed blob (vs the
    /// ~173 MB decoded representation) avoids decompression on the main thread.
    /// The worker decompresses once, then — *if* `provide_to_main` — ships the
    /// decoded bincode bytes back to the main thread as a transferred
    /// `ArrayBuffer`, so the main thread's resolution/autocomplete heap is filled
    /// by *deserialize only* (see
    /// `source_library::ingest_worker_decoded_library`).
    ///
    /// With a worker pool, only the **primary** (worker 0) gets
    /// `provide_to_main = true` — the main thread needs exactly one decoded copy,
    /// so the other workers decode for their own compiles but skip the ~173 MB
    /// transfer the main thread would just dedupe away.
    InstallParsedLibraryCompressed {
        bytes: Vec<u8>,
        provide_to_main: bool,
    },
    /// A source-root change for a worker that holds live models beside the
    /// primary. The primary answers it; this worker reports only a failure.
    ReplicateSourceRoot(ModelicaCommand),
    /// Decode the generated editor index from the retained source bundle.
    /// The worker sends the result back in bounded chunks so the browser UI
    /// never parses the 20 MB JSON artifact in one main-thread turn.
    InstallLibraryIndexFromSource {
        bytes: Vec<u8>,
    },
    /// Diagnostic round-trip — worker echoes back as a `WireResult::Log`.
    /// Used by the test bridge (`window.__lc_test_worker_ping`) to confirm
    /// the worker is alive and responding without sending an actual
    /// Modelica command.
    Ping(String),
    /// Parse a single document's source off the main thread.
    /// `engine_resource::drive_engine_sync` posts this when an open
    /// doc's source advances; the worker runs `parse_source_to_ast`
    /// in its own wasm instance and returns the resulting AST as a
    /// [`WireResult::ParseDocumentDone`]. UI thread receives it and
    /// installs into the engine session via `upsert_document_with_ast`.
    /// Eliminates the ~5 s rumoca freeze on AnnotatedRocketStage.
    ParseDocument {
        doc_id: lunco_doc::DocumentId,
        generation: u64,
        uri: String,
        source: String,
    },
    /// Fast Run request: compile (with overrides) + simulate end-to-end.
    /// Worker posts back a `WireResult::RunUpdate` stream tagged with
    /// `run_id`. See `lunco_modelica_runner` and
    /// `docs/architecture/25-experiments.md`.
    RunFast {
        run_id: lunco_experiments::ExperimentId,
        model_name: String,
        source: String,
        filename: String,
        extras: Vec<(String, String)>,
        overrides:
            std::collections::BTreeMap<lunco_experiments::ParamPath, lunco_experiments::ParamValue>,
        #[serde(default)]
        inputs:
            std::collections::BTreeMap<lunco_experiments::ParamPath, lunco_experiments::ParamValue>,
        bounds: lunco_experiments::RunBounds,
        result_limits: lunco_experiments::RunResultLimits,
    },
    /// Best-effort cancel of an in-flight Fast Run. Worker observes
    /// the flag between solver steps. v1: cancel granularity is
    /// "between steps in the worker's run loop".
    CancelRun {
        run_id: lunco_experiments::ExperimentId,
    },
}

/// Wire-format envelope from worker → main. Same multiplexing principle as
/// `WireMessage`: lets the worker emit out-of-band log lines that surface
/// in the main page's console (Web Workers have a separate console context
/// that's invisible to the page DevTools, so without this any worker
/// panic/error is silent).
#[derive(serde::Serialize, serde::Deserialize)]
pub enum WireResult {
    ExperimentArtifact(lunco_experiments::artifact::ArtifactResponse),
    /// A typed worker reply carrying either participant or preparation identity.
    Result {
        response: ModelicaWorkerResponse,
        /// The participant's outputs, which `response` leaves empty.
        observation: Option<WireObservation>,
    },
    /// The worker holds this model no more; no observation of it follows.
    ObservationNamesRetired {
        entity: Entity,
    },
    /// The worker could not follow a [`WireMessage::ReplicateSourceRoot`].
    SourceRootReplicaFailed {
        error: String,
    },
    /// The worker finished decoding the compressed source library bundle (from
    /// [`WireMessage::InstallParsedLibraryCompressed`]) into its own
    /// `GLOBAL_PARSED_SOURCE_BUNDLE`, and is ready to resolve `Modelica.*` references.
    /// The main thread opens the compile gate (drains queued compiles/parses/
    /// Fast Runs) on receipt. `docs` is the decoded class count, for logging.
    LibraryReady {
        docs: usize,
    },
    /// A bounded part of the generated editor index decoded by the worker.
    /// `done` closes the current assembly on the main side.
    LibraryIndexChunk {
        components: Vec<lunco_modelica_index::index::ClassEntry>,
        bundled: Vec<lunco_modelica_index::package_tree::types::PackageNode>,
        done: bool,
    },
    /// The required source library runtime artifact could not be decoded. This is a
    /// terminal packaging/runtime error; no source reparse path exists.
    LibraryFailed {
        error: String,
    },
    /// The generated editor index could not be decoded. This is a terminal
    /// metadata error; source readiness is reported independently.
    LibraryIndexFailed {
        error: String,
    },
    /// Free-form diagnostic line — surfaced as `bevy::log::info!` on main.
    /// Used by the worker to expose its progress (which command arrived,
    /// how long it took, panic/recover) since the worker's own console is
    /// inaccessible from the page.
    Log(String),
    /// Parsed-AST result for a previously-sent
    /// [`WireMessage::ParseDocument`] request.
    ///
    /// `ast` is the lenient parser's best-effort result (always
    /// produced, even on broken sources). `errors` is the diagnostic
    /// list emitted by rumoca's recovery — empty when the source is
    /// well-formed. `generation` is the doc's generation at parse-spawn time
    /// so main can drop stale results.
    ///
    /// Both fields together replace the previous strict-style
    /// `Option<AST>`; merging them lets the receiver reconstruct the
    /// dual-cache state (now collapsed into a single `SyntaxCache`)
    /// in one shot.
    ParseDocumentDone {
        doc_id: lunco_doc::DocumentId,
        generation: u64,
        ast: rumoca_compile::parsing::StoredDefinition,
        errors: Vec<lunco_doc::Diagnostic>,
    },
    /// Terminal failure for a document parse. The main thread records the
    /// diagnostic and clears the document's in-flight slot; it does not invent
    /// an AST or retry a failed worker dispatch indefinitely.
    ParseDocumentFailed {
        doc_id: lunco_doc::DocumentId,
        generation: u64,
        error: String,
    },
    /// Lifecycle update for a Fast Run started via
    /// `WireMessage::RunFast`. The `run_id` lets the main thread
    /// demux to the right `RunHandle` receiver.
    RunUpdate {
        run_id: lunco_experiments::ExperimentId,
        update: lunco_experiments::RunUpdate,
    },
    /// The worker is reporting that its own wasm linear memory has grown past
    /// the recycle watermark (`payload` = current size in MB). wasm linear
    /// memory is GROW-ONLY — it never shrinks back, so a heavy run's footprint
    /// persists and accumulates across runs until the next one OOM-traps. The
    /// only way to reclaim it is to discard the whole worker instance, so the
    /// main thread respawns this worker once it's idle (see `handle_worker_error`
    /// / `respawn_worker`). Sent by the worker after a run completes.
    RecycleRequest {
        mem_mb: u32,
    },
}

// The pooled `Worker`s live in a `lunco_worker_transport::WorkerPool` (composed
// into `WorkerPool::inner` below); that generic crate owns the spawn /
// boot-handshake / byte + Transferable post / crash-respawn plumbing and the
// `unsafe impl Send + Sync` that lets the pool sit in a static `Mutex` on
// single-threaded wasm. This file keeps only the Modelica-specific state
// (per-worker Fast-Run occupancy, run→worker routing, source library readiness) on top.

/// Process-wide pool of Modelica workers (step 3 of the parallel-experiments
/// plan, `docs/architecture/25-experiments.md`).
///
/// Worker 0 is the *primary*: it decodes the source library and answers for
/// every source root. Live models are spread over the pool ([`ModelHomes`]);
/// the workers that hold them load the same source roots as the primary. Every
/// worker can run a Fast Run, so a parameter sweep fans out across the pool.
/// [`dispatch_run_fast`] prefers a free worker that holds no live model, since
/// a run stalls the models of its worker.
///
/// Pool size is fixed at [`install_worker`] from the persisted
/// `experiments.max_parallel` setting (auto = 1 on wasm); each extra worker
/// is a full wasm instance with its own source library copy, so it's clamped hard.
struct WorkerPool {
    /// Snapshot supplied by the execution host before any worker is spawned.
    cache_limits: Option<lunco_modelica_runtime::ModelicaCacheLimits>,
    /// The host App's engine, whose pending markers a worker crash clears.
    engine: Option<lunco_modelica_core::engine_resource::ModelicaEngineHandle>,
    /// The generic Web Worker pool (spawn / handshake / post / respawn). `None`
    /// until [`install_worker`] builds it; `Some` once the pool is up.
    inner: Option<WorkerTransport>,
    /// The worker that holds each live model.
    models: ModelHomes,
    /// Per-worker Fast Run occupant (`None` = free for a Fast Run). Live
    /// models and parses do NOT mark a worker occupied here.
    running: Vec<Option<lunco_experiments::ExperimentId>>,
    /// `run_id → worker index`, for cancel routing. Set on every dispatch
    /// (including the fall-back-to-0 case, where `running` isn't reassigned),
    /// cleared on the run's terminal update.
    run_to_worker: HashMap<lunco_experiments::ExperimentId, usize>,
    /// Per-worker source library-bundle state. The boot source library decode is shipped to worker 0
    /// *only* (so the rest stay free to parse — broadcasting it saturates the
    /// whole pool and starves the parse, the reported boot bug); the
    /// secondaries are seeded once worker 0 is ready. A worker can only run a
    /// compile/Fast Run once its state is `Ready`; parsing needs no source library and
    /// runs on any non-`Decoding` worker.
    library: Vec<LibraryState>,
}

/// Per-worker source library-bundle readiness. `Absent` → never seeded; `Decoding` → the
/// compressed bundle was posted and the worker is decompressing+deserializing
/// it off-thread (a multi-second job — keep parses off it); `Ready` → the
/// worker has source library in its session and can compile / run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LibraryState {
    Absent,
    Decoding,
    Ready,
}

impl LibraryState {
    /// Whether a worker in this state can compile, given that the page has
    /// (`retained`) or has not fetched the library.
    fn compiles(self, retained: bool) -> bool {
        self == Self::Ready || !retained
    }
}

/// Hard ceiling on pool size. Each worker is a full wasm instance + ~source library
/// copy, so a runaway `max_parallel` setting can't exhaust browser memory.
const MAX_WORKERS: usize = 8;

static POOL: OnceLock<Mutex<WorkerPool>> = OnceLock::new();

/// The worker script URL, retained so a crashed worker can be respawned
/// in place (see [`respawn_worker`]). Set once at [`install_worker`].
static WORKER_URL: OnceLock<String> = OnceLock::new();

/// Whether to seed the secondary Fast-Run workers with the source library at
/// boot. Off unless the page asks for it — see the rationale in
/// [`seed_secondary_workers`].
static PRELOAD_WORKERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// The serialized source library-install wire bytes, retained so a worker can be (re)seeded
// without re-fetching/parsing the bundle. Reused for crash-respawn re-seed
// (`pump_worker_respawns`) and secondary-worker boot seeding
// (`seed_secondary_workers`). It contains an
// `InstallParsedLibraryCompressed { provide_to_main: false }` envelope.
thread_local! {
    /// Current compressed source library install envelope. It is replaced by an explicit
    /// reinstall so a worker respawn can never receive bytes from an older
    /// artifact generation.
    static SOURCE_BUNDLE_WIRE: std::cell::RefCell<Option<Vec<u8>>> =
        const { std::cell::RefCell::new(None) };
    /// Names of the observations each worker sends as values. A respawned
    /// worker sends the names of its models again before their first values.
    static OBSERVATION_NAMES: std::cell::RefCell<ReceivedNames> = Default::default();
}

/// Respawned workers awaiting source library re-seed, with the instant they respawned.
/// The source library bundle (~165 MB) is deliberately NOT re-allocated on the crash
/// stack: right after a worker OOM the renderer is memory-starved and the
/// allocation throws `RangeError: Array buffer allocation failed`. We defer
/// it here and let [`pump_worker_respawns`] post it once the dead worker's
/// memory has been reclaimed (after a short settle delay).
static PENDING_RESEED: OnceLock<Mutex<Vec<(usize, web_time::Instant)>>> = OnceLock::new();

fn pending_reseed() -> &'static Mutex<Vec<(usize, web_time::Instant)>> {
    PENDING_RESEED.get_or_init(|| Mutex::new(Vec::new()))
}

/// True while worker `idx` has been respawned but not yet re-seeded with source library.
/// Such a worker can't compile (its source library index is empty), so the Fast Run
/// dispatcher skips it until `pump_worker_respawns` re-seeds it. A different
/// mutex from `pool()`, so it's safe to call while holding the pool lock.
fn is_reseed_pending(idx: usize) -> bool {
    pending_reseed()
        .lock()
        .map(|q| q.iter().any(|(i, _)| *i == idx))
        .unwrap_or(false)
}

fn pool() -> &'static Mutex<WorkerPool> {
    POOL.get_or_init(|| {
        Mutex::new(WorkerPool {
            cache_limits: None,
            engine: None,
            inner: None,
            models: ModelHomes::default(),
            running: Vec::new(),
            run_to_worker: HashMap::new(),
            library: Vec::new(),
        })
    })
}

impl WorkerPool {
    /// Number of spawned workers (0 before `install_worker`).
    fn worker_count(&self) -> usize {
        self.inner.as_ref().map(|p| p.len()).unwrap_or(0)
    }

    /// Whether the pool is up (≥1 worker spawned).
    fn is_active(&self) -> bool {
        self.inner.as_ref().is_some_and(|p| !p.is_empty())
    }
}

/// Post raw `bytes` (a fresh `Uint8Array` copy) to worker `idx`. No-op (with a
/// warning) if the pool isn't up or the index is out of range. Caller must NOT
/// hold the pool lock (this takes it).
fn post_bytes_to(idx: usize, bytes: &[u8], label: &str) -> Result<(), String> {
    let p = pool().lock_or_recover();
    let Some(inner) = p.inner.as_ref() else {
        let error = format!("{label}: worker pool not installed");
        bevy::log::warn!("[worker_transport] {error}");
        return Err(error);
    };
    inner.post(idx, bytes).map_err(|e| {
        let error = format!("{label}: post to worker {idx} failed: {e:?}");
        bevy::log::error!("[worker_transport] {error}");
        error
    })
}

/// Wire-protocol fingerprint baked in by `build.rs` (hash of the workspace
/// `Cargo.lock` + this crate's `src/`). The `lunica_worker` binary links this
/// same crate, so a worker built from identical source carries an identical id.
/// A stale worker carries a different one — caught by the boot handshake below.
pub const WIRE_BUILD_ID: &str = WIRE_ANNOUNCEMENT.split_at(WIRE_HANDSHAKE_PREFIX.len()).1;

/// Prefix of [`WIRE_ANNOUNCEMENT`].
pub const WIRE_HANDSHAKE_PREFIX: &str = "LUNCO_WIRE:";

/// The plain-string message the worker posts once on boot. Deliberately NOT
/// bincode: its framing must survive the exact `WireMessage` layout drift it
/// exists to detect. One literal, so `scripts/build_web.sh` can read the id in
/// both binaries and refuse to ship a mismatched pair.
pub const WIRE_ANNOUNCEMENT: &str = concat!("LUNCO_WIRE:", env!("LUNCO_WIRE_BUILD_ID"));

thread_local! {
    /// Set true if any worker announced a `WIRE_BUILD_ID` that disagrees with
    /// ours — i.e. the shipped worker wasm is stale. Surfaced loudly; the
    /// worker pool is useless in this state (every bincode message mis-decodes).
    static WIRE_MISMATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True once a stale-worker wire mismatch has been detected this session.
pub fn wire_protocol_mismatch() -> bool {
    WIRE_MISMATCH.with(|c| c.get())
}

/// Serialize and post a `WireMessage` to worker `idx`.
fn post_msg_to(idx: usize, msg: &WireMessage, label: &str) -> Result<(), String> {
    let bytes = encode_message(msg, label)?;
    post_bytes_to(idx, &bytes, label)
}

fn encode_message(msg: &WireMessage, label: &str) -> Result<Vec<u8>, String> {
    bincode::serde::encode_to_vec(msg, bincode::config::standard()).map_err(|e| {
        let error = format!("{label}: serialize failed: {e}");
        bevy::log::error!("[worker_transport] {error}");
        error
    })
}

fn cache_configuration_bytes(
    limits: Option<lunco_modelica_runtime::ModelicaCacheLimits>,
) -> Result<Vec<u8>, String> {
    let limits =
        limits.ok_or_else(|| "Modelica worker cache limits have not been configured".to_owned())?;
    encode_message(
        &WireMessage::ConfigureCacheLimits(limits),
        "worker cache configuration",
    )
}

fn fail_worker_startup(error: String) {
    bevy::log::error!("[worker_transport] {error}");
    fail_worker_pipeline(error.clone());
    if let Some(sender) = RESULT_TX.get() {
        let _ = sender.send(ModelicaResult::worker_failure(error));
    }
}

/// Attach the host App's Modelica engine. The browser runs one App per page.
pub fn configure_engine(engine: lunco_modelica_core::engine_resource::ModelicaEngineHandle) {
    pool().lock_or_recover().engine = Some(engine);
}

/// Admit one immutable host snapshot before initial spawn or any respawn.
pub fn configure_cache_limits(
    limits: lunco_modelica_runtime::ModelicaCacheLimits,
) -> Result<(), String> {
    limits.validate()?;
    let mut pool = pool().lock_or_recover();
    if let Some(admitted) = pool.cache_limits {
        if admitted != limits {
            return Err("Modelica worker cache limits are immutable after host admission".into());
        }
    }
    pool.cache_limits = Some(limits);
    Ok(())
}

/// Process-wide reply router. Participant responses reach the runtime bridge;
/// initialization responses reach their scene-owned preparation coordinator.
static RESULT_TX: OnceLock<ModelicaResponseSender> = OnceLock::new();
/// Process-wide sender for `ModelicaCommand`s — same handle the Bevy
/// systems write to via `ModelicaChannels.tx`. Used by the
/// `__lc_test_dispatch_compile` JS bridge to fire commands without going
/// through the UI (for autonomous test loops).
static COMMAND_TX: OnceLock<crossbeam_channel::Sender<ModelicaCommand>> = OnceLock::new();

/// Process-wide channel carrying parse-done results back from the
/// worker into the main thread. The JS `onmessage` handler decodes
/// [`WireResult::ParseDocumentDone`] and pushes here; the Bevy system
/// `drain_worker_parse_results` (engine_resource.rs) drains each tick
/// and installs the AST into the engine session.
///
/// Crossbeam unbounded — parse-completion rate is well below tab-open
/// rate so it never grows.
pub type ParseDoneEnvelope = WorkerParseDone;
pub type ParseFailedEnvelope = WorkerParseFailed;
static PARSE_DONE_TX: OnceLock<crossbeam_channel::Sender<ParseDoneEnvelope>> = OnceLock::new();
static PARSE_DONE_RX: OnceLock<crossbeam_channel::Receiver<ParseDoneEnvelope>> = OnceLock::new();
static PARSE_FAILED_TX: OnceLock<crossbeam_channel::Sender<ParseFailedEnvelope>> = OnceLock::new();
static PARSE_FAILED_RX: OnceLock<crossbeam_channel::Receiver<ParseFailedEnvelope>> =
    OnceLock::new();

/// Per-run sender table for RunUpdate demux.
///
/// `WireResult::RunUpdate { run_id, update }` arrives at the JS
/// `onmessage` boundary; we look up the sender registered when
/// `dispatch_run_fast` was called and forward the update so the
/// `RunHandle.progress_rx` consumer (the experiments runner)
/// receives it transparently.
static RUN_SENDERS: OnceLock<
    std::sync::Mutex<
        std::collections::HashMap<
            lunco_experiments::ExperimentId,
            (
                crossbeam_channel::Sender<lunco_experiments::RunUpdate>,
                lunco_workspace::DocumentRuntimeOwner,
            ),
        >,
    >,
> = OnceLock::new();

fn run_senders() -> &'static std::sync::Mutex<
    std::collections::HashMap<
        lunco_experiments::ExperimentId,
        (
            crossbeam_channel::Sender<lunco_experiments::RunUpdate>,
            lunco_workspace::DocumentRuntimeOwner,
        ),
    >,
> {
    RUN_SENDERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Register a sender for a Fast Run. Called by `ModelicaRunner`
/// before posting `WireMessage::RunFast` so the result demux can
/// route updates to the matching `RunHandle.progress_rx`.
pub fn register_run_sender(
    run_id: lunco_experiments::ExperimentId,
    tx: crossbeam_channel::Sender<lunco_experiments::RunUpdate>,
    runtime: lunco_workspace::DocumentRuntimeOwner,
) {
    if let Ok(mut map) = run_senders().lock() {
        map.insert(run_id, (tx, runtime));
    }
}

fn forward_run_update(
    run_id: lunco_experiments::ExperimentId,
    update: lunco_experiments::RunUpdate,
) {
    let tx = match run_senders()
        .lock()
        .ok()
        .and_then(|m| m.get(&run_id).map(|(sender, _)| sender.clone()))
    {
        Some(tx) => tx,
        None => {
            bevy::log::warn!("[worker_transport] RunUpdate for unknown run_id");
            return;
        }
    };
    let terminal = matches!(
        update,
        lunco_experiments::RunUpdate::Completed(_)
            | lunco_experiments::RunUpdate::Failed { .. }
            | lunco_experiments::RunUpdate::Cancelled
    );
    let _ = tx.send(update);
    if terminal {
        if let Ok(mut map) = run_senders().lock() {
            map.remove(&run_id);
        }
        // Free the worker that ran this Fast Run so the next queued run can
        // be dispatched to it. (For the fall-back-to-0 case `running[idx]`
        // holds a different run, so only clear it when it matches.)
        if let Ok(mut p) = pool().lock() {
            if let Some(idx) = p.run_to_worker.remove(&run_id) {
                if p.running.get(idx).copied().flatten() == Some(run_id) {
                    p.running[idx] = None;
                }
            }
        }
    }
}

fn ensure_parse_done_channel() -> &'static crossbeam_channel::Sender<ParseDoneEnvelope> {
    PARSE_DONE_TX.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded();
        let _ = PARSE_DONE_RX.set(rx);
        tx
    })
}

/// Drain a single completed parse result, if any. Bevy system on the
/// main thread polls this each tick; returns `None` when the queue
/// is empty.
pub fn try_recv_parse_done() -> Option<WorkerParseDone> {
    let _ = ensure_parse_done_channel();
    PARSE_DONE_RX.get()?.try_recv().ok()
}

fn ensure_parse_failed_channel() -> &'static crossbeam_channel::Sender<ParseFailedEnvelope> {
    PARSE_FAILED_TX.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded();
        let _ = PARSE_FAILED_RX.set(rx);
        tx
    })
}

pub fn try_recv_parse_failed() -> Option<WorkerParseFailed> {
    let _ = ensure_parse_failed_channel();
    PARSE_FAILED_RX.get()?.try_recv().ok()
}

fn queue_parse_failure(doc_id: lunco_doc::DocumentId, generation: u64, error: impl Into<String>) {
    let _ = ensure_parse_failed_channel().send(ParseFailedEnvelope {
        doc_id,
        generation,
        error: error.into(),
    });
}

/// Stash the result-side sender so the JS `onmessage` callback can push
/// decoded responses into their typed participant or initialization channel.
/// Called by the
/// `ModelicaExecutionPlugin` setup; returns false if a sender is already installed.
pub fn register_result_sender(tx_res: ModelicaResponseSender) -> bool {
    RESULT_TX.set(tx_res).is_ok()
}

/// Stash the command-side sender so the dev-test JS bridge can post
/// commands directly without going through the UI. Same handle as
/// `ModelicaChannels.tx`. Idempotent.
pub fn register_command_sender(tx_cmd: crossbeam_channel::Sender<ModelicaCommand>) -> bool {
    COMMAND_TX.set(tx_cmd).is_ok()
}

/// `true` once a JS Worker has been attached via [`install_worker`].
pub fn is_worker_active() -> bool {
    pool().lock().map(|p| p.is_active()).unwrap_or(false)
}

/// Wire up the JS Worker to the Rust result channel.
///
/// `worker_url` is the absolute or origin-relative URL to the worker JS
/// module (typically `./worker/lunica_worker.js`, generated by `wasm-bindgen
/// --target web`). The module is started as `type=module` so it can `import`
/// the worker wasm and run `wasm_bindgen(start)`.
///
/// Call exactly once on startup, after `register_result_sender` (which
/// `ModelicaExecutionPlugin::build` does for you), and before any commands fire.
///
/// Creates a pool of workers sized from the persisted
/// `experiments.max_parallel` setting (auto = 1 on wasm), clamped to
/// [`MAX_WORKERS`]. All workers share one set of result channels — each
/// worker's `onmessage` routes through the same global handlers, demuxing
/// Fast Runs by `run_id`. Tolerant of partial failure: as long as worker 0
/// starts it returns `Ok`; a later worker failing just shrinks the pool.
pub fn install_worker(worker_url: &str) -> Result<(), JsValue> {
    let want = lunco_settings::load_section_from_disk::<lunco_experiments::ExperimentSettings>()
        .resolved_max_parallel()
        .clamp(1, MAX_WORKERS);

    let n = {
        let mut p = pool().lock_or_recover();
        if p.is_active() {
            // Already installed — keep the existing pool (idempotent).
            return Ok(());
        }
        let config =
            cache_configuration_bytes(p.cache_limits).map_err(|error| JsValue::from_str(&error))?;
        // Build the generic pool with the Modelica handlers + boot-handshake wire
        // id, then spawn `want` workers (worker 0 fatal, later failures cap it).
        let mut inner = WorkerTransport::new(
            worker_url,
            Some(WIRE_BUILD_ID.to_string()),
            WIRE_HANDSHAKE_PREFIX,
            worker_callbacks(),
        );
        inner.ensure(want)?;
        let n = inner.len();
        for idx in 0..n {
            if let Err(error) = inner.post(idx, &config) {
                for spawned in 0..n {
                    if let Some(worker) = inner.worker(spawned) {
                        worker.terminate();
                    }
                }
                return Err(error);
            }
        }
        p.models = ModelHomes::new(n);
        p.running = vec![None; n];
        p.library = vec![LibraryState::Absent; n];
        p.inner = Some(inner);
        n
    };
    // Retain the script URL so a crashed worker can be respawned in place.
    let _ = WORKER_URL.set(worker_url.to_string());

    if n < want {
        bevy::log::warn!("[worker_transport] requested {want} workers but only {n} started");
    }
    bevy::log::info!("[worker_transport] worker pool installed: {n} worker(s) at {worker_url}");
    Ok(())
}

/// The Modelica handlers wired into every worker of the [`WorkerTransport`] pool.
/// `on_message` routes each non-handshake message (a `WireResult` `Uint8Array`, or
/// the transferred decoded-source library `ArrayBuffer`); `on_error` fails the worker's run +
/// respawns it; `on_wire_mismatch` flags a stale worker wasm; `on_ready` logs the
/// successful boot handshake.
fn worker_callbacks() -> Callbacks {
    Callbacks {
        on_message: Rc::new(|idx, data| route_wire_result(idx, data)),
        on_ready: Rc::new(|idx| {
            bevy::log::info!("[worker_transport] worker {idx} wire handshake OK ({WIRE_BUILD_ID})");
        }),
        on_error: Rc::new(|idx| handle_worker_error(idx)),
        on_wire_mismatch: Rc::new(|idx, got| {
            WIRE_MISMATCH.with(|c| c.set(true));
            let error = format!(
                "worker {idx} wire id {got} does not match main {WIRE_BUILD_ID}; rebuild the browser worker bundle in lockstep"
            );
            bevy::log::error!(
                "[worker_transport] STALE WORKER: worker {idx} wire id {got} != main \
                 {WIRE_BUILD_ID}. The shipped lunica_worker wasm was built from different \
                 source than this bundle — Modelica compile/run is BROKEN until it is rebuilt \
                 in lockstep. Run `WORKER_REBUILD=force ./scripts/build_web.sh sandbox`."
            );
            fail_worker_pipeline(error);
        }),
    }
}

/// Route one non-handshake worker message into the Modelica pipeline. The only bare
/// `ArrayBuffer` in the protocol is the worker shipping decompressed source library bincode
/// back (transferred zero-copy); every other message is a `Uint8Array` of a bincode
/// [`WireResult`].
fn route_wire_result(idx: usize, data: JsValue) {
    if data.is_instance_of::<js_sys::ArrayBuffer>() {
        let buf: js_sys::ArrayBuffer = data.unchecked_into();
        let decoded = Uint8Array::new(&buf).to_vec();
        lunco_modelica_library::source_library::ingest_worker_decoded_library(decoded);
        return;
    }
    let bytes: Vec<u8> = match Uint8Array::new(&data).to_vec() {
        v if !v.is_empty() => v,
        _ => return,
    };
    match bincode::serde::decode_from_slice::<WireResult, _>(&bytes, bincode::config::standard())
        .map(|(m, _)| m)
    {
        Ok(WireResult::ExperimentArtifact(response)) => {
            if let Ok(mut senders) = artifact_senders().lock() {
                if let Some((sender, _)) = senders.remove(&response.token) {
                    let _ = sender.try_send(response);
                }
            }
        }
        Ok(WireResult::Result {
            response: mut result,
            observation,
        }) => {
            if let Some(observation) = observation
                && let Err(error) = OBSERVATION_NAMES
                    .with(|names| names.borrow_mut().unpack(idx, observation, &mut result))
            {
                fail_worker_pipeline(error);
                return;
            }
            if let ModelicaWorkerResponse::Preparation(preparation) = &result
                && !PREPARATION_REQUESTS.with(|requests| {
                    requests
                        .borrow_mut()
                        .remove(&preparation.request_id)
                        .is_some()
                })
            {
                return;
            }
            if let ModelicaWorkerResponse::Participant(participant) = &result
                && let Some(error) = &participant.worker_failure
            {
                fail_worker_pipeline(error.clone());
            }
            if let Some(tx) = RESULT_TX.get() {
                let _ = tx.send(result);
            }
        }
        Ok(WireResult::ObservationNamesRetired { entity }) => {
            OBSERVATION_NAMES.with(|names| names.borrow_mut().retire(idx, entity));
        }
        Ok(WireResult::SourceRootReplicaFailed { error }) => {
            // The primary answers for the source root itself.
            bevy::log::error!("[worker_transport] worker {idx} takes no more models: {error}");
            pool().lock_or_recover().models.retire_replica(idx);
        }
        Ok(WireResult::LibraryReady { docs }) => {
            if PIPELINE_FAILURE.with(|failure| failure.borrow().is_some()) {
                return;
            }
            // The worker decoded the compressed bundle off-thread and now has source library in
            // its own session. Open the compile gate and drain everything queued
            // behind it. (Idempotent — a respawned worker re-seeded posts this again.)
            bevy::log::info!(
                "[worker_transport] worker {idx} reports source library ready: {docs} docs"
            );
            mark_worker_library_ready(idx);
            // Worker 0 just finished the boot decode → seed the secondary workers now.
            if idx == 0 {
                seed_secondary_workers();
            }
            flush_pending_commands();
            flush_pending_run_fast();
        }
        Ok(WireResult::LibraryIndexChunk {
            components,
            bundled,
            done,
        }) => {
            lunco_modelica_library::source_library::ingest_worker_library_index_chunk(
                components, bundled, done,
            );
        }
        Ok(WireResult::LibraryIndexFailed { error }) => {
            lunco_modelica_library::source_library::fail_worker_library_index(error);
        }
        Ok(WireResult::LibraryFailed { error }) => {
            fail_worker_pipeline(error.clone());
            lunco_modelica_library::source_library::fail_worker_library(error);
        }
        Ok(WireResult::ParseDocumentDone {
            doc_id,
            generation,
            ast,
            errors,
        }) => {
            let tx = ensure_parse_done_channel();
            let _ = tx.send(ParseDoneEnvelope {
                doc_id,
                generation,
                ast,
                errors,
            });
        }
        Ok(WireResult::ParseDocumentFailed {
            doc_id,
            generation,
            error,
        }) => {
            queue_parse_failure(doc_id, generation, error);
        }
        Ok(WireResult::RunUpdate { run_id, update }) => {
            if let lunco_experiments::RunUpdate::Completed(result) = &update {
                if let Some(lunco_experiments::SourceContentIdentity::Available { cid }) =
                    &result.meta.source_content
                {
                    let runtime = run_senders().lock().ok().and_then(|senders| {
                        senders.get(&run_id).map(|(_, runtime)| runtime.clone())
                    });
                    if let Some(runtime) = runtime.filter(|runtime| {
                        matches!(
                            runtime,
                            lunco_workspace::DocumentRuntimeOwner::LocalTwin(_)
                                | lunco_workspace::DocumentRuntimeOwner::Replicated(
                                    lunco_workspace::ReplicationOwner::Twin { .. }
                                )
                        )
                    }) {
                        ARTIFACT_LEASES.with(|leases| {
                            let mut leases = leases.borrow_mut();
                            if leases.len() >= lunco_experiments::REGISTRY_CAP_PER_TWIN {
                                bevy::log::warn!("[experiment] completed codec lease was not admitted: retained-buffer cap reached");
                            } else {
                                leases.insert(run_id, ArtifactCodecLease { runtime, cid:cid.to_string(), data:Uint8Array::new(&data), worker:idx });
                            }
                        });
                    }
                }
            }
            forward_run_update(run_id, update);
        }
        Ok(WireResult::Log(line)) => {
            // Surface worker-side diagnostics in the main page's Console panel — the
            // worker has its own console context page DevTools can't see.
            bevy::log::info!("[worker] {line}");
        }
        Ok(WireResult::RecycleRequest { mem_mb }) => {
            if pool().lock_or_recover().models.hosts_models(idx) {
                // Its live models would be lost.
                return;
            }
            // The worker's grow-only wasm memory climbed past the watermark. It's idle
            // now (this arrives after the run's terminal update), so retire + respawn
            // it to reset its linear memory. `respawn_worker` defers the source library re-seed.
            bevy::log::info!(
                "[worker_transport] worker {idx} requested recycle at {mem_mb} MB — respawning"
            );
            respawn_worker(idx);
        }
        Err(e) => {
            bevy::log::error!("[worker_transport] failed to decode result: {e}");
            if idx == 0 || pool().lock_or_recover().models.hosts_models(idx) {
                fail_worker_pipeline(format!("cannot decode Modelica worker result: {e}"));
            }
        }
    }
}

/// Register the worker-script URL for later lazy spawning, WITHOUT starting any
/// worker. Called once at boot. The pool itself is spawned on first demand by
/// [`ensure_pool_spawned`] — see its doc for why the diagram must not wait on
/// the pool's startup.
///
/// Call it on the page: `window.__lc_worker_preload`, which a deploy sets before
/// it boots, says whether every worker gets the source library at once.
pub fn register_worker_url(worker_url: &str) {
    let preload = web_sys::window()
        .and_then(|page| js_sys::Reflect::get(&page, &"__lc_worker_preload".into()).ok())
        .is_some_and(|preload| preload.is_truthy());
    PRELOAD_WORKERS.store(preload, std::sync::atomic::Ordering::Relaxed);
    let _ = WORKER_URL.set(worker_url.to_string());
}

/// Spawn the worker pool on first demand (a parse, compile, or Fast Run) if it isn't up
/// yet, and seed it with source library. The pool is deliberately NOT spawned at boot:
/// parsing-for-diagram uses the same worker boundary as compile/run, so the
/// diagram never performs source parsing on the main thread. Worker startup is
/// asynchronous; the caller keeps the document pending until the worker is
/// ready. No-op once the pool is up.
pub fn ensure_pool_spawned() {
    if is_worker_active() {
        return;
    }
    let Some(url) = WORKER_URL.get() else {
        bevy::log::warn!("[worker_transport] ensure_pool_spawned: no worker URL registered");
        return;
    };
    if let Err(e) = install_worker(url) {
        fail_worker_startup(format!("Modelica worker pool startup failed: {e:?}"));
        return;
    }
    // Seed the freshly-spawned pool when the generated source library envelope is already
    // retained. Otherwise the source library loader owns the first handoff once its fetch
    // completes. Worker 0 receives the main-copy transfer and later seeds any
    // configured secondary workers.
    let seeded = SOURCE_BUNDLE_WIRE.with(|wire| {
        let wire = wire.borrow();
        let Some(env) = wire.as_deref() else {
            return false;
        };
        let mut p = pool().lock_or_recover();
        let posted = match p.inner.as_ref() {
            Some(inner) => inner.post(0, env),
            None => Err(JsValue::from_str("pool not installed")),
        };
        match posted {
            Ok(()) => {
                p.library[0] = LibraryState::Decoding;
                true
            }
            Err(e) => {
                bevy::log::error!(
                    "[worker_transport] lazy source library seed to worker 0 failed: {e:?}"
                );
                false
            }
        }
    });
    bevy::log::info!(
        "[worker_transport] lazy worker pool spawned (library_seeded={seeded}) — for compile/run"
    );
}

/// Spawn the pool when a scene starts to load, so its workers are up when the
/// composed scene asks for its models.
pub fn start_pool_for_scene(scenes: Option<Res<lunco_core::SceneTransitionCoordinator>>) {
    if !is_worker_active()
        && pipeline_failure().is_none()
        && scenes.is_some_and(|scenes| {
            matches!(
                scenes.active(),
                Some(lunco_core::SceneTransition::Load { .. })
            )
        })
    {
        ensure_pool_spawned();
    }
}

/// Pre-warm the worker pool the moment source library is resident, so the user's FIRST
/// compile/run doesn't pay the full lazy cold start. Profiling (2026-06-24)
/// showed a first compile taking ~46 s wall-clock of which only ~4.5 s was the
/// actual compile — the rest was this pool's cold start (4× ~58 MB worker wasm
/// instantiate + worker-0 source library decode) happening *after* the user clicked. The
/// diagram is rendered on the main thread and is already up by the time source library is
/// ready, so warming the pool here overlaps that startup with the user reading
/// the diagram instead of blocking their first compile. The heavy work runs in
/// the worker threads; the main-thread cost here is just posting the seed.
///
/// SAFETY: only acts when the source library seed envelope (`SOURCE_BUNDLE_WIRE`) is already
/// retained. If it isn't, this is a no-op and the normal lazy path on the first
/// compile still applies — so this can never spawn an unseeded worker 0 that
/// would then never become `Ready` (which would hang every compile). Idempotent
/// via `ensure_pool_spawned`'s `is_worker_active` guard.
pub fn prewarm_pool_on_source_bundle_ready() {
    let has_wire = SOURCE_BUNDLE_WIRE.with(|wire| wire.borrow().is_some());
    if !has_wire {
        // Seed not retained yet — leave it to the lazy first-compile path,
        // which seeds worker 0 itself. Never spawn an unseeded pool here.
        return;
    }
    ensure_pool_spawned();
}

/// Recover from a worker crash without ever wedging the main thread. Called
/// from the worker's `onerror` handler (so the calculation never affects main
/// code beyond this controlled recovery):
///   1. Fail the run that worker was executing — synthesize a terminal
///      `RunUpdate::Failed`, which frees the run sender and the pool slot via
///      the normal terminal path. Without this the run would hang "running"
///      forever, since a dead worker never posts its own terminal update.
///   2. Respawn a fresh worker in that slot and re-seed it with source library, so pool
///      capacity self-heals (critical for the wasm default single-worker pool).
fn handle_worker_error(idx: usize) {
    ARTIFACT_LEASES.with(|leases| leases.borrow_mut().retain(|_, lease| lease.worker != idx));
    if idx == 0 {
        fail_artifact_requests("artifact worker disconnected");
    }
    fail_preparation_requests_of(idx, "Modelica preparation worker disconnected");
    let engine = pool().lock_or_recover().engine.clone();
    if let Some(engine) = engine {
        engine.clear_all_pending();
    }
    let crashed_run = {
        let p = pool().lock_or_recover();
        p.running.get(idx).copied().flatten()
    };
    if let Some(run_id) = crashed_run {
        bevy::log::warn!("[worker_transport] failing run {run_id:?} after worker {idx} crash");
        forward_run_update(
            run_id,
            lunco_experiments::RunUpdate::Failed {
                error: "simulation worker crashed — likely out of memory or a solver \
                        abort. The model is too heavy for the browser; try a shorter \
                        StopTime or a looser Tolerance."
                    .to_string(),
            },
        );
    }
    // `forward_run_update` already cleared `running[idx]`/`run_to_worker` for
    // the failed run; the respawn below resets the slot regardless.
    respawn_worker(idx);
}

/// Replace the dead worker and admit the same immutable configuration before re-seeding.
/// A failed replacement terminates the pipeline so queued work cannot wait on a dead slot.
fn respawn_worker(idx: usize) {
    fail_preparation_requests_of(idx, "Modelica preparation worker retired");
    {
        let mut p = pool().lock_or_recover();
        // The fresh worker has no source root.
        p.models.retire_replica(idx);
        let config = match cache_configuration_bytes(p.cache_limits) {
            Ok(config) => config,
            Err(error) => {
                drop(p);
                fail_worker_startup(error);
                return;
            }
        };
        let Some(inner) = p.inner.as_mut() else {
            drop(p);
            fail_worker_startup(format!(
                "cannot respawn Modelica worker {idx}: pool not installed"
            ));
            return;
        };
        if let Err(e) = inner.respawn(idx) {
            drop(p);
            fail_worker_startup(format!("Modelica worker {idx} respawn failed: {e:?}"));
            return;
        }
        if let Err(error) = inner.post(idx, &config) {
            if let Some(worker) = inner.worker(idx) {
                worker.terminate();
            }
            drop(p);
            fail_worker_startup(format!(
                "worker {idx} cache configuration could not be posted: {error:?}"
            ));
            return;
        }
        if let Some(r) = p.running.get_mut(idx) {
            *r = None;
        }
        // The fresh worker has no source library until `pump_worker_respawns` re-seeds it;
        // run dispatch skips non-`Ready` workers, so it won't be handed a run
        // before its `LibraryReady` arrives.
        if let Some(s) = p.library.get_mut(idx) {
            *s = LibraryState::Absent;
        }
    }
    // Defer the source library re-seed. Re-allocating the ~165 MB bundle right now —
    // on the crash stack, microseconds after a worker exhausted ~4 GB —
    // throws `RangeError: Array buffer allocation failed` because the dead
    // worker's linear memory hasn't been reclaimed yet. `pump_worker_respawns`
    // posts it on a later frame, after a settle delay.
    if let Ok(mut q) = pending_reseed().lock() {
        q.push((idx, web_time::Instant::now()));
    }
    bevy::log::info!("[worker_transport] respawned worker {idx}; source library re-seed deferred");
}

/// Re-seed source library into respawned workers, deferred off the crash stack. Posts at
/// most one worker's source library per call, and only after a short settle delay so the
/// crashed worker's ~4 GB linear memory has been reclaimed first — allocating
/// the ~165 MB bundle too soon throws `RangeError: Array buffer allocation
/// failed`. Bevy `Update` system (wasm only); a cheap no-op when nothing is
/// pending (the overwhelmingly common case).
pub fn pump_worker_respawns() {
    let Some(bytes) = SOURCE_BUNDLE_WIRE.with(|wire| wire.borrow().clone()) else {
        return;
    };
    const SETTLE: core::time::Duration = core::time::Duration::from_millis(1500);
    let ready = {
        let mut q = match pending_reseed().lock() {
            Ok(q) => q,
            Err(_) => return,
        };
        match q.iter().position(|(_, t)| t.elapsed() >= SETTLE) {
            Some(pos) => Some(q.remove(pos).0),
            None => None,
        }
    };
    if let Some(idx) = ready {
        if let Err(error) =
            post_bytes_to(idx, &bytes, "respawn source library reinstall (deferred)")
        {
            fail_worker_startup(error);
            return;
        }
        // The re-seed envelope is `provide_to_main = false` (main already holds
        // the decoded bundle), and its `LibraryReady` flips this worker back to
        // `Ready`.
        if let Ok(mut p) = pool().lock() {
            if let Some(s) = p.library.get_mut(idx) {
                *s = LibraryState::Decoding;
            }
        }
        bevy::log::info!("[worker_transport] re-seeded source library into respawned worker {idx}");
    }
}

/// Drain `ModelicaChannels.rx_cmd` and ship each command to the JS worker.
///
/// Bevy system. Runs every `Update` and right after a fixed cycle queued its
/// steps. Cheap when the queue is empty; when it
/// isn't, each command is bincode-encoded and posted as a `Uint8Array`. The
/// worker's `process_worker_command` runs off the UI thread and posts results
/// back asynchronously via `onmessage` (see [`install_worker`]).
pub fn pump_commands_to_worker(channels: Res<ModelicaChannels>) {
    if channels.rx_cmd.is_empty() {
        return;
    }
    if let Some(error) = pipeline_failure() {
        while let Ok(cmd) = channels.rx_cmd.try_recv() {
            send_command_failure(&cmd, &format!("Modelica worker pipeline failed: {error}"));
        }
        return;
    }
    ensure_pool_spawned();
    if !is_worker_active() {
        let error = "Modelica Web Worker is unavailable; rebuild the browser worker bundle";
        while let Ok(cmd) = channels.rx_cmd.try_recv() {
            send_command_failure(&cmd, error);
        }
        return;
    }
    while let Ok(cmd) = channels.rx_cmd.try_recv() {
        post_command_or_queue(cmd);
    }
}

/// Post a command to the worker that holds its model, or keep it until that
/// worker can serve it.
///
/// A compile places its model ([`ModelHomes::place`]); every later command of
/// the entity follows it there. Source roots go to every worker that takes
/// models, and only the primary answers. Everything else goes to the primary.
///
/// The gate is the [`LibraryState`] of the primary, mirroring the Fast Run
/// dispatch in [`assign_and_post_run_fast`]: once the page has fetched the
/// source library, a compile is placed only on a worker that has it in its
/// session, so a crash-respawn cannot expose an empty session to one. Until
/// then the library is not needed and nothing waits. Commands that compile
/// nothing pass while the worker is healthy.
///
/// Kept commands leave on the next `LibraryReady` event; this cannot recurse
/// because [`flush_pending_commands`] iterates a drained snapshot.
fn post_command_or_queue(cmd: ModelicaCommand) {
    if let ModelicaCommand::CancelPreparation { request_id } = &cmd {
        PENDING_COMMANDS.with(|pending| {
            pending
                .borrow_mut()
                .retain(|command| preparation_request_id(command) != Some(*request_id))
        });
        // A worker serves its messages in order, so by the time it could read
        // a cancellation the preparation has returned.
        finish_preparation_request(*request_id, "preparation cancelled by its owner");
        return;
    }
    if let Some(request_id) = preparation_request_id(&cmd) {
        PREPARATION_REQUESTS.with(|requests| requests.borrow_mut().insert(request_id, 0));
    }
    if let Some(error) = pipeline_failure() {
        send_command_failure(&cmd, &format!("Modelica worker pipeline failed: {error}"));
        return;
    }
    let needs_primary = |cmd: &ModelicaCommand| {
        command_needs_library(cmd)
            && !matches!(cmd, ModelicaCommand::UpdateParameters { entity, .. }
                if pool().lock_or_recover().models.of(*entity) != 0)
    };
    if needs_primary(&cmd) && !primary_can_compile() {
        bevy::log::debug!(
            "[worker_transport] primary worker source library not Ready — queued compile-path command"
        );
        PENDING_COMMANDS.with(|q| q.borrow_mut().push(cmd));
        return;
    }
    let replicated = matches!(
        cmd,
        ModelicaCommand::LoadSourceRoot { .. } | ModelicaCommand::UnloadSourceRoot { .. }
    );
    let worker = route_command(&cmd);
    if let Some(request_id) = preparation_request_id(&cmd) {
        PREPARATION_REQUESTS.with(|requests| requests.borrow_mut().insert(request_id, worker));
    }
    let cmd = if replicated {
        replicate_source_root(cmd)
    } else {
        cmd
    };
    let message = WireMessage::Command(cmd);
    if let Err(error) = post_msg_to(worker, &message, "command") {
        if let WireMessage::Command(cmd) = message {
            send_command_failure(
                &cmd,
                &format!("failed to dispatch Modelica command: {error}"),
            );
        }
    }
}

/// The worker that serves a command. A model that moves is forgotten where it
/// was.
fn route_command(cmd: &ModelicaCommand) -> usize {
    let (entity, source_bytes) = match cmd {
        // The model it takes over from runs there.
        ModelicaCommand::Compile {
            entity,
            take_over_at: Some(_),
            ..
        } => return pool().lock_or_recover().models.of(*entity),
        ModelicaCommand::PrepareInterface {
            entity,
            source,
            extra_sources,
            ..
        }
        | ModelicaCommand::Compile {
            entity,
            source,
            extra_sources,
            ..
        } => (
            *entity,
            source.len()
                + extra_sources
                    .iter()
                    .map(|(_, text)| text.len())
                    .sum::<usize>(),
        ),
        ModelicaCommand::Step { entity, .. }
        | ModelicaCommand::Reset { entity, .. }
        | ModelicaCommand::UpdateParameters { entity, .. } => {
            return pool().lock_or_recover().models.of(*entity);
        }
        ModelicaCommand::Despawn { entity } => {
            let mut p = pool().lock_or_recover();
            let worker = p.models.of(*entity);
            p.models.forget(*entity);
            return worker;
        }
        ModelicaCommand::Initialize { .. }
        | ModelicaCommand::CancelPreparation { .. }
        | ModelicaCommand::LoadSourceRoot { .. }
        | ModelicaCommand::UnloadSourceRoot { .. } => return 0,
    };
    let retained = library_retained();
    let placement = {
        let mut p = pool().lock_or_recover();
        let WorkerPool {
            models, library, ..
        } = &mut *p;
        models.place(entity, source_bytes, |worker| {
            library
                .get(worker)
                .is_some_and(|library| library.compiles(retained))
        })
    };
    if let Some(left) = placement.left {
        let _ = post_msg_to(
            left,
            &WireMessage::Command(ModelicaCommand::Despawn { entity }),
            "moved model",
        );
    }
    placement.worker
}

/// Send a source-root change to every other worker that takes models, and
/// return the command for the primary. A worker that cannot follow takes no
/// more models.
fn replicate_source_root(cmd: ModelicaCommand) -> ModelicaCommand {
    let replicas = pool().lock_or_recover().models.replicas().to_vec();
    if replicas.is_empty() {
        return cmd;
    }
    let from_library = matches!(
        cmd,
        ModelicaCommand::LoadSourceRoot {
            payload: lunco_modelica_runtime::LoadSourceRootPayload::SourceLibrary,
            ..
        }
    );
    let message = WireMessage::ReplicateSourceRoot(cmd);
    let bytes = encode_message(&message, "source root");
    for worker in replicas {
        let has_library = pool()
            .lock_or_recover()
            .library
            .get(worker)
            .is_some_and(|library| *library == LibraryState::Ready);
        let followed = (!from_library || has_library)
            && bytes
                .as_ref()
                .is_ok_and(|bytes| post_bytes_to(worker, bytes, "source root").is_ok());
        if !followed {
            pool().lock_or_recover().models.retire_replica(worker);
        }
    }
    match message {
        WireMessage::ReplicateSourceRoot(cmd) => cmd,
        _ => unreachable!("the message was built from the command above"),
    }
}

/// Whether the page has fetched the source library, which every worker that
/// compiles then needs in its session. Without it the source-root registry has
/// admitted only models that use none of its packages.
fn library_retained() -> bool {
    SOURCE_BUNDLE_WIRE.with(|wire| wire.borrow().is_some())
}

/// Whether worker 0, which can take any model, can compile *right now*.
fn primary_can_compile() -> bool {
    let retained = library_retained();
    let p = pool().lock_or_recover();
    p.worker_count() > 0
        && p.library
            .first()
            .is_some_and(|library| library.compiles(retained))
}

/// Post a Fast Run request to the pool. Like a compile it waits for the source
/// library once the page has fetched it. The run is assigned to
/// a free worker (see [`assign_and_post_run_fast`]).
pub fn dispatch_run_fast(
    run_id: lunco_experiments::ExperimentId,
    model_name: String,
    source: String,
    filename: String,
    extras: Vec<(String, String)>,
    overrides: std::collections::BTreeMap<
        lunco_experiments::ParamPath,
        lunco_experiments::ParamValue,
    >,
    inputs: std::collections::BTreeMap<lunco_experiments::ParamPath, lunco_experiments::ParamValue>,
    bounds: lunco_experiments::RunBounds,
    result_limits: lunco_experiments::RunResultLimits,
) -> bool {
    if let Some(error) = pipeline_failure() {
        send_run_failure(run_id, format!("Modelica worker pipeline failed: {error}"));
        return true;
    }
    // A Fast Run is the heavy work the worker pool exists for — spawn it now if
    // it isn't up yet. The run then queues behind source library installation below.
    ensure_pool_spawned();
    if !is_worker_active() {
        send_run_failure(
            run_id,
            "Modelica Web Worker is unavailable; rebuild the browser worker bundle",
        );
        return true;
    }
    let msg = WireMessage::RunFast {
        run_id,
        model_name,
        source,
        filename,
        extras,
        overrides,
        inputs,
        bounds,
        result_limits,
    };
    if !primary_can_compile() {
        // Queue whole-message; worker assignment happens at flush time.
        PENDING_RUN_FAST.with(|q| q.borrow_mut().push(msg));
        return true;
    }
    assign_and_post_run_fast(run_id, msg);
    true
}

/// Pick a worker for `run_id` and post the (already-built) RunFast message
/// to it. Prefers a free worker, and among those one that holds no live model
/// and is not the primary; when every worker is busy the run waits behind the
/// current work of one. Records the `run_id → worker` mapping for
/// cancel routing; the slot is freed in [`forward_run_update`] on terminal.
fn assign_and_post_run_fast(run_id: lunco_experiments::ExperimentId, msg: WireMessage) {
    let bytes = match bincode::serde::encode_to_vec(&msg, bincode::config::standard()) {
        Ok(b) => b,
        Err(e) => {
            bevy::log::error!("[worker_transport] run_fast: serialize failed: {e}");
            send_run_failure(run_id, format!("failed to serialize Modelica run: {e}"));
            return;
        }
    };
    let retained = library_retained();
    let mut p = pool().lock_or_recover();
    let n = p.worker_count();
    if n == 0 {
        drop(p);
        send_run_failure(run_id, "Modelica Web Worker pool is unavailable");
        return;
    }
    // Workers without live models come first, and the primary last. Once the page has the library, a worker is eligible only when
    // its own copy is `Ready`: that skips
    // `Absent`/`Decoding` secondaries (seeded only after worker 0 finishes the
    // boot decode — until then their session is empty and a compile/run would
    // fail with unresolved `Modelica.*`) AND recycle-respawn re-seeds (a
    // reseed-pending worker is Absent/Decoding, never Ready — so no separate
    // `is_reseed_pending` check is needed). If every Ready worker is busy,
    // serialize behind a Ready one (incl. the primary).
    let chosen = (0..n)
        .filter(|&i| p.library[i].compiles(retained))
        .min_by_key(|&i| {
            (
                p.running[i].is_some(),
                p.models.hosts_models(i),
                (i + n - 1) % n,
            )
        });
    let Some(idx) = chosen else {
        // No source library-`Ready` worker right now — e.g. worker 0 mid-recycle re-decode.
        // Dispatching to a
        // non-Ready worker would compile against an empty session and fail with
        // unresolved `Modelica.*`. Re-queue instead; the next worker's
        // `LibraryReady` re-runs `flush_pending_run_fast`. (Cannot recurse: flush
        // iterates a drained snapshot, so a re-queued run waits for the next
        // readiness event.)
        drop(p);
        PENDING_RUN_FAST.with(|q| q.borrow_mut().push(msg));
        bevy::log::info!(
            "[worker_transport] run_fast: no source library-Ready worker yet — re-queued run {run_id:?}"
        );
        return;
    };
    if p.running[idx].is_none() {
        p.running[idx] = Some(run_id);
    }
    p.run_to_worker.insert(run_id, idx);
    // Post inside the lock — wasm is single-threaded, so there's no
    // re-entrancy and no other code can observe a half-updated pool.
    let post_error = p
        .inner
        .as_ref()
        .ok_or_else(|| "worker pool disappeared".to_string())
        .and_then(|inner| inner.post(idx, &bytes).map_err(|e| format!("{e:?}")))
        .err();
    if let Some(error) = post_error {
        bevy::log::error!("[worker_transport] run_fast: post to worker {idx} failed: {error}");
        p.run_to_worker.remove(&run_id);
        if p.running.get(idx).copied().flatten() == Some(run_id) {
            p.running[idx] = None;
        }
        drop(p);
        send_run_failure(run_id, format!("failed to dispatch Modelica run: {error}"));
    }
}

/// Cancel an in-flight Fast Run. Best-effort; latency depends on the
/// worker's poll cadence. Routed to the worker that owns the run; if the
/// mapping is unknown (e.g. still queued behind source library install) it broadcasts
/// to every worker (a no-op in the ones not running it).
pub fn dispatch_cancel_run(run_id: lunco_experiments::ExperimentId) {
    let (target, n) = {
        let p = pool().lock_or_recover();
        (p.run_to_worker.get(&run_id).copied(), p.worker_count())
    };
    if n == 0 {
        return;
    }
    match target {
        Some(idx) => {
            let _ = post_msg_to(idx, &WireMessage::CancelRun { run_id }, "cancel_run");
        }
        None => {
            for i in 0..n {
                let _ = post_msg_to(i, &WireMessage::CancelRun { run_id }, "cancel_run(bcast)");
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static PENDING_RUN_FAST: std::cell::RefCell<Vec<WireMessage>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(target_arch = "wasm32")]
fn flush_pending_run_fast() {
    let drained: Vec<WireMessage> = PENDING_RUN_FAST.with(|q| q.borrow_mut().drain(..).collect());
    if drained.is_empty() {
        return;
    }
    bevy::log::info!(
        "[worker_transport] flushing {} RunFast request(s) queued during source library install",
        drained.len()
    );
    for msg in drained {
        if let WireMessage::RunFast { run_id, .. } = &msg {
            let run_id = *run_id;
            assign_and_post_run_fast(run_id, msg);
        }
    }
}

/// Drain any compile-path commands queued by `pump_commands_to_worker`
/// while the source library install was still pending. Called from
/// the worker reports source library ready.
#[cfg(target_arch = "wasm32")]
fn flush_pending_commands() {
    let drained: Vec<ModelicaCommand> =
        PENDING_COMMANDS.with(|q| q.borrow_mut().drain(..).collect());
    if drained.is_empty() {
        return;
    }
    bevy::log::info!(
        "[worker_transport] flushing {} compile-path command(s) queued during source library install",
        drained.len()
    );
    for cmd in drained {
        // Same readiness gate as the live path: a flush triggered by a
        // secondary's `LibraryReady` says nothing about worker 0, so a command can
        // legitimately go straight back on the queue.
        post_command_or_queue(cmd);
    }
}

/// Serialize and post a `WireMessage` to the primary worker (0).
fn post_to_worker(msg: &WireMessage, label: &str) {
    let _ = post_msg_to(0, msg, label);
}

/// JS-callable bridge for the dev test loop. Sends a `WireMessage::Ping`
/// to the worker and expects a `[worker] pong` line on the main page
/// console. Use from DevTools: `await window.__lc_test_worker_ping('hi')`.
#[wasm_bindgen]
pub fn __lc_test_worker_ping(tag: &str) {
    bevy::log::info!("[worker_transport] sending ping: {tag}");
    post_to_worker(&WireMessage::Ping(tag.to_string()), "ping");
}

// ── Boot-race gate for parse requests ──
//
// Empirically the worker can be bootstrapped (the generated JS module has loaded
// and we can `postMessage` to it) seconds before its WASM module is
// initialised AND seconds before the source library bundle has landed. A parse
// request that arrives during that window is delivered to the worker
// in *some* order — sometimes ahead of the source library install, sometimes
// after — and either way we've seen the request silently dropped /
// produce no `ParseDocumentDone` reply. The user-visible symptom is
// "Loading resource…" forever for whichever doc was unlucky enough
// to fire on the boot frame (most often the first restored autosave
// doc).
//
// `wasm32-unknown-unknown` is single-threaded so a `RefCell` in a
// `thread_local!` is enough — no `Mutex` needed.
#[cfg(target_arch = "wasm32")]
thread_local! {
    /// The host owns terminal receipts even while a request waits for source
    /// roots or its browser worker is no longer available.
    /// Each names the worker that prepares it.
    static PREPARATION_REQUESTS: std::cell::RefCell<std::collections::BTreeMap<ModelicaPreparationId, usize>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
    /// Terminal source library failure for this app lifetime. Generated source library artifacts are
    /// part of the runtime contract; once they fail, requests complete with a
    /// visible error instead of being retried or silently reparsed.
    static PIPELINE_FAILURE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    // Compile-path commands queue until the primary worker has the source
    // library the page fetched.
    static PENDING_COMMANDS: std::cell::RefCell<Vec<ModelicaCommand>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn preparation_request_id(command: &ModelicaCommand) -> Option<ModelicaPreparationId> {
    match command {
        ModelicaCommand::Initialize { request_id, .. }
        | ModelicaCommand::PrepareInterface { request_id, .. } => Some(*request_id),
        _ => None,
    }
}

fn finish_preparation_request(request_id: ModelicaPreparationId, error: &str) {
    if PREPARATION_REQUESTS
        .with(|requests| requests.borrow_mut().remove(&request_id))
        .is_none()
    {
        return;
    }
    if let Some(tx) = RESULT_TX.get() {
        let _ = tx.send(ModelicaPreparationResult {
            request_id,
            outcome: Err(error.into()),
        });
    }
}

/// Fail the preparations a lost worker held.
fn fail_preparation_requests_of(worker: usize, error: &str) {
    let lost: Vec<ModelicaPreparationId> = PREPARATION_REQUESTS.with(|requests| {
        requests
            .borrow()
            .iter()
            .filter(|(_, held_by)| **held_by == worker)
            .map(|(request_id, _)| *request_id)
            .collect()
    });
    PENDING_COMMANDS.with(|pending| {
        pending.borrow_mut().retain(|command| {
            preparation_request_id(command).is_none_or(|request_id| !lost.contains(&request_id))
        })
    });
    for request_id in lost {
        finish_preparation_request(request_id, error);
    }
}

fn fail_preparation_requests(error: &str) {
    let requests =
        PREPARATION_REQUESTS.with(|requests| std::mem::take(&mut *requests.borrow_mut()));
    PENDING_COMMANDS.with(|pending| {
        pending
            .borrow_mut()
            .retain(|command| preparation_request_id(command).is_none())
    });
    if let Some(tx) = RESULT_TX.get() {
        for request_id in requests.into_keys() {
            let _ = tx.send(ModelicaPreparationResult {
                request_id,
                outcome: Err(error.into()),
            });
        }
    }
}

/// Compile-path commands, which read the source library in the worker's session.
/// A page that fetched it holds them until the worker reports it ready.
fn command_needs_library(cmd: &ModelicaCommand) -> bool {
    matches!(
        cmd,
        ModelicaCommand::Compile { .. }
            | ModelicaCommand::UpdateParameters { .. }
            | ModelicaCommand::Initialize { .. }
            | ModelicaCommand::PrepareInterface { .. }
    )
}

#[cfg(target_arch = "wasm32")]
fn pipeline_failure() -> Option<String> {
    PIPELINE_FAILURE.with(|failure| failure.borrow().clone())
}

#[cfg(target_arch = "wasm32")]
fn send_command_failure(cmd: &ModelicaCommand, error: &str) {
    if let Some(request_id) = preparation_request_id(cmd) {
        PREPARATION_REQUESTS.with(|requests| requests.borrow_mut().remove(&request_id));
    } else if matches!(cmd, ModelicaCommand::CancelPreparation { .. }) {
        return;
    }
    if let Some(tx) = RESULT_TX.get() {
        let _ = tx.send(lunco_modelica_worker::worker::failed_result_for_command(
            cmd, error,
        ));
    }
}

#[cfg(target_arch = "wasm32")]
fn send_run_failure(run_id: lunco_experiments::ExperimentId, error: impl Into<String>) {
    forward_run_update(
        run_id,
        lunco_experiments::RunUpdate::Failed {
            error: error.into(),
        },
    );
}

/// Fail the source library pipeline and every request waiting for it. This is the single
/// terminal owner for worker-side artifact failures; no caller may fall back to
/// source reparsing or leave a request pending forever.
#[cfg(target_arch = "wasm32")]
pub fn fail_worker_pipeline(error: String) {
    ARTIFACT_LEASES.with(|leases| leases.borrow_mut().clear());
    fail_artifact_requests(&error);
    let is_new = PIPELINE_FAILURE.with(|failure| {
        let mut failure = failure.borrow_mut();
        if failure.is_some() {
            false
        } else {
            *failure = Some(error.clone());
            true
        }
    });
    if !is_new {
        return;
    }

    let pending_commands = PENDING_COMMANDS.with(|q| q.borrow_mut().drain(..).collect::<Vec<_>>());
    for cmd in pending_commands {
        send_command_failure(&cmd, &error);
    }
    fail_preparation_requests(&error);
    let pending_runs = PENDING_RUN_FAST.with(|q| q.borrow_mut().drain(..).collect::<Vec<_>>());
    for msg in pending_runs {
        if let WireMessage::RunFast { run_id, .. } = msg {
            send_run_failure(run_id, format!("Modelica worker pipeline failed: {error}"));
        }
    }
}

/// Start a new explicit source library installation attempt after the user requests a
/// reinstall. The next artifact handoff replaces the retained worker envelope
/// and returns every worker to the pre-install state.
#[cfg(target_arch = "wasm32")]
pub fn reset_worker_pipeline() {
    PIPELINE_FAILURE.with(|failure| *failure.borrow_mut() = None);
    if let Ok(mut pool) = pool().lock() {
        for state in &mut pool.library {
            *state = LibraryState::Absent;
        }
    }
    SOURCE_BUNDLE_WIRE.with(|wire| *wire.borrow_mut() = None);
}

// Send a doc to the worker for off-thread parsing. Used by
// `engine_resource::drive_engine_sync` on wasm in place of the
// main-thread parse spawn. The result lands via the parse-done
// channel ([`try_recv_parse_done`]). Source parsing is never performed on
// the UI thread.
thread_local! {
    static NEXT_PARSE_WORKER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn dispatch_parse_to_worker(
    doc_id: lunco_doc::DocumentId,
    generation: u64,
    uri: String,
    source: String,
) -> Result<(), String> {
    if let Some(error) = pipeline_failure() {
        return Err(format!("Modelica worker unavailable: {error}"));
    }
    ensure_pool_spawned();
    if !is_worker_active() {
        return Err("Modelica Web Worker is unavailable; rebuild the browser worker bundle".into());
    }
    // Parsing is independent of the source library session, so it may be queued behind
    // worker startup or a compile. Posting to the worker preserves ordering
    // and keeps every parser invocation off the UI thread.
    let idx = {
        let p = pool().lock_or_recover();
        let n = p.worker_count();
        if n == 0 {
            return Err("Modelica Web Worker pool has no active workers".into());
        }
        let start = NEXT_PARSE_WORKER.with(|c| {
            let s = c.get();
            c.set((s + 1) % n);
            s % n
        });
        (0..n)
            .map(|k| (start + k) % n)
            .find(|&i| p.library[i] != LibraryState::Decoding && p.running[i].is_none())
            .unwrap_or(0)
    };
    let message = WireMessage::ParseDocument {
        doc_id,
        generation,
        uri,
        source,
    };
    post_msg_to(idx, &message, "parse")
        .map_err(|error| format!("failed to dispatch Modelica parse: {error}"))
}

/// JS-callable bridge that synthesizes a `ModelicaCommand::Compile` and
/// pushes it through the same channel the UI uses. Bypasses the canvas
/// click pathway — synthetic mouse events don't reach egui reliably from
/// the page, so this is the autonomous test path.
///
/// Uses `Entity::PLACEHOLDER` so the result stream lands on no model entity
/// — the result still surfaces in console via `[worker] done:` so we know
/// compile finished + how long it took.
#[wasm_bindgen]
pub fn __lc_test_dispatch_compile(model_name: &str, source: &str) {
    let Some(tx) = COMMAND_TX.get() else {
        bevy::log::error!("[worker_transport] dispatch_compile: command sender not registered");
        return;
    };
    bevy::log::info!(
        "[worker_transport] dispatching test Compile: model={model_name} src={}B",
        source.len()
    );
    let cmd = ModelicaCommand::Compile {
        execution_domain: lunco_modelica_runtime::ModelicaExecutionDomain::Document,
        entity: bevy::prelude::Entity::PLACEHOLDER,
        session_id: 1,
        model_name: model_name.to_string(),
        source: source.to_string(),
        doc_uri: "model.mo".to_string(),
        extra_sources: Vec::new(),
        parameter_overrides: Vec::new(),
        authored_bindings: Default::default(),
        expected_library_revision: None,
        initial_inputs: Vec::new(),
        initial_state_values: None,
        take_over_at: None,
        // A transport smoke-test compile drives no predicted body.
        live_solver: Default::default(),
    };
    if let Err(e) = tx.send(cmd) {
        bevy::log::error!("[worker_transport] dispatch_compile: send failed: {e}");
    }
}

/// Ship the source library bundle to the worker(s) as the raw **compressed**
/// `parsed-*.bin.zst` bytes. The worker decompresses + bincode-decodes off the
/// main thread and replies with [`WireResult::LibraryReady`], which opens the
/// compile gate (see the `onmessage` handler in [`make_worker`]).
///
/// This is the boot install path. It does not open the gate here — the worker
/// hasn't decoded yet, so compiles must keep
/// queuing until `LibraryReady` arrives. The retained `SOURCE_BUNDLE_WIRE` bytes (used to
/// re-seed a respawned worker) are now the ~19 MB compressed envelope rather
/// than the ~165 MB decoded one, so the post-OOM re-seed is far lighter too.
///
/// Returns the number of workers the bundle was shipped to. A zero result is a
/// terminal transport failure; the caller must surface it instead of decoding
/// the artifact on the main thread.
pub fn install_library_compressed_in_worker(compressed: &[u8]) -> usize {
    // The generated source library artifact is installed only after a real worker exists.
    // Its decompression and deserialization are owned by that worker, never by
    // the UI thread.
    ensure_pool_spawned();
    // Serialize an envelope for one worker. Only the primary (worker 0) is asked
    // to ship the decoded bytes back to main (`provide_to_main`); the rest decode
    // for their own compiles and skip the transfer the main thread would dedupe.
    let encode = |provide_to_main: bool| -> Option<Vec<u8>> {
        match bincode::serde::encode_to_vec(
            &WireMessage::InstallParsedLibraryCompressed {
                bytes: compressed.to_vec(),
                provide_to_main,
            },
            bincode::config::standard(),
        ) {
            Ok(b) => Some(b),
            Err(e) => {
                bevy::log::error!(
                    "[worker_transport] encode compressed source library install failed: {e}"
                );
                None
            }
        }
    };

    // Retain ONE `provide_to_main = false` envelope (~16 MB), reused for both
    // secondary seeding (`seed_secondary_workers`) and crash-respawn re-seed
    // (`pump_worker_respawns`). `false` is correct for every (re)seed: main gets
    // the decoded bundle from worker 0's boot ship below, so no (re)seeded
    // worker needs to re-ship ~165 MB to main. Pre-serialized once here so the seed path doesn't
    // clone+serialize the bundle on the `LibraryReady` callback.
    let Some(reseed_wire) = encode(false) else {
        fail_worker_pipeline(
            "failed to serialize the generated source library artifact".to_string(),
        );
        return 0;
    };
    SOURCE_BUNDLE_WIRE.with(|wire| *wire.borrow_mut() = Some(reseed_wire));

    // Ship to worker 0 ONLY. Broadcasting this multi-second decode to every
    // worker saturates the whole pool and starves the freshly-opened model's
    // parse — the reported "no diagram until source library downloads" bug. Worker 0
    // decodes alone (a full
    // core, so faster) and ships the decoded bytes back to main; the
    // secondaries stay free to parse and are seeded later, once worker 0
    // reports `LibraryReady`. Zero-copy transfer (single recipient, so detaching
    // the buffer is safe).
    let Some(bytes) = encode(true) else { return 0 };
    let posted = {
        let mut p = pool().lock_or_recover();
        if !p.is_active() {
            return 0;
        }
        let array = Uint8Array::new_with_length(bytes.len() as u32);
        array.copy_from(&bytes);
        let transfer = js_sys::Array::new();
        transfer.push(&array.buffer());
        let res = p
            .inner
            .as_ref()
            .unwrap()
            .post_transfer(0, &array, &transfer);
        match res {
            Ok(()) => {
                p.library[0] = LibraryState::Decoding;
                true
            }
            Err(e) => {
                bevy::log::error!(
                    "[worker_transport] compressed source library install to worker 0 failed: {e:?}"
                );
                false
            }
        }
    };
    if !posted {
        return 0;
    }
    bevy::log::info!(
        "[worker_transport] shipped compressed source library to worker 0 only (~{} bytes, zero-copy \
         transfer); secondaries seed after worker 0 is ready — awaiting off-thread decode \
         (gate opens on LibraryReady)",
        bytes.len()
    );
    1
}

/// Ask worker 0 to decode the generated editor index from the retained source
/// bundle. This is used by the pre-parsed fast path, where source bytes are
/// otherwise kept only for lazy drill-in.
pub fn load_library_index_in_worker(compressed: &[u8]) -> usize {
    let bytes = match bincode::serde::encode_to_vec(
        &WireMessage::InstallLibraryIndexFromSource {
            bytes: compressed.to_vec(),
        },
        bincode::config::standard(),
    ) {
        Ok(b) => b,
        Err(e) => {
            bevy::log::error!("[worker_transport] encode source library index request failed: {e}");
            return 0;
        }
    };
    let posted = {
        let p = pool().lock_or_recover();
        if !p.is_active() {
            return 0;
        }
        let array = Uint8Array::new_with_length(bytes.len() as u32);
        array.copy_from(&bytes);
        let transfer = js_sys::Array::new();
        transfer.push(&array.buffer());
        p.inner
            .as_ref()
            .unwrap()
            .post_transfer(0, &array, &transfer)
            .map(|()| 1usize)
            .unwrap_or_else(|e| {
                bevy::log::error!(
                    "[worker_transport] source library index request to worker 0 failed: {e:?}"
                );
                0
            })
    };
    if posted > 0 {
        bevy::log::info!(
            "[worker_transport] shipped compressed source library editor index source to worker 0 (~{} bytes)",
            compressed.len()
        );
    }
    posted
}

/// Seed the secondary workers (`1..n`) with the retained `SOURCE_BUNDLE_WIRE` envelope
/// (`provide_to_main = false` — worker 0 already gave the decoded bytes to
/// main). Called from worker 0's `LibraryReady` so the pool ramps up to full
/// Fast-Run parallelism *after* boot, without having saturated the pool while
/// the freshly-opened model was parsing. Idempotent — only seeds workers still
/// in `Absent` state. Copies the pre-serialized envelope directly (no
/// clone+serialize on this callback).
fn seed_secondary_workers() {
    // OPT-IN preload. Seeding the full parsed source library (~140 MB) into every secondary
    // worker at boot is what gives Fast-Run its parallelism — but cloning it N×
    // via `postMessage` costs hundreds of MB and OOMs a memory-constrained tab
    // (e.g. the web sandbox showing a heavy 3D twin: "secondary source library seed to
    // worker 3 failed: out of memory"). So it is OFF by default: only worker 0 is
    // seeded (single compiles/runs work; `dispatch_run_fast` just serializes Fast
    // Runs on worker 0 instead of fanning out). Turn it back on for full parallel
    // Fast-Run by setting `window.__lc_worker_preload = true` before the app boots
    // (see index.html). Crash-respawn re-seed of an already-Ready worker is a
    // separate path (`pump_worker_respawns`) and is unaffected.
    if !PRELOAD_WORKERS.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut seeded = 0usize;
    SOURCE_BUNDLE_WIRE.with(|wire| {
        let wire = wire.borrow();
        let Some(env) = wire.as_deref() else {
            return;
        };
        let mut p = pool().lock_or_recover();
        let n = p.worker_count();
        for i in 1..n {
            if p.library[i] != LibraryState::Absent || is_reseed_pending(i) {
                continue;
            }
            let res = p.inner.as_ref().unwrap().post(i, env);
            match res {
                Ok(()) => {
                    p.library[i] = LibraryState::Decoding;
                    seeded += 1;
                }
                Err(e) => bevy::log::error!(
                    "[worker_transport] secondary source library seed to worker {i} failed: {e:?}"
                ),
            }
        }
    });
    if seeded > 0 {
        bevy::log::info!(
            "[worker_transport] seeding source library into {seeded} secondary worker(s) for Fast-Run \
             parallelism"
        );
    }
}

/// Mark worker `idx` source library-`Ready` (it can now compile / run a Fast Run).
fn mark_worker_library_ready(idx: usize) {
    if let Ok(mut p) = pool().lock() {
        if let Some(s) = p.library.get_mut(idx) {
            *s = LibraryState::Ready;
        }
    }
}

fn artifact_senders() -> &'static Mutex<
    HashMap<
        u64,
        (
            Sender<lunco_experiments::artifact::ArtifactResponse>,
            lunco_workspace::DocumentRuntimeOwner,
        ),
    >,
> {
    static SENDERS: OnceLock<
        Mutex<
            HashMap<
                u64,
                (
                    Sender<lunco_experiments::artifact::ArtifactResponse>,
                    lunco_workspace::DocumentRuntimeOwner,
                ),
            >,
        >,
    > = OnceLock::new();
    SENDERS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn fail_artifact_requests(error: &str) {
    if let Ok(mut senders) = artifact_senders().lock() {
        for (token, (sender, _)) in senders.drain() {
            let _ = sender.try_send(lunco_experiments::artifact::ArtifactResponse {
                token,
                result: Err(error.into()),
            });
        }
    }
}
struct ArtifactCodecLease {
    runtime: lunco_workspace::DocumentRuntimeOwner,
    cid: String,
    data: Uint8Array,
    worker: usize,
}
thread_local! { static ARTIFACT_LEASES: std::cell::RefCell<HashMap<lunco_experiments::ExperimentId,ArtifactCodecLease>> = std::cell::RefCell::new(HashMap::new()); }
pub fn discard_artifact_lease(id: lunco_experiments::ExperimentId) {
    ARTIFACT_LEASES.with(|leases| {
        leases.borrow_mut().remove(&id);
    });
}
pub fn retire_artifact_leases(runtime: &lunco_workspace::DocumentRuntimeOwner) {
    ARTIFACT_LEASES.with(|leases| {
        leases
            .borrow_mut()
            .retain(|_, lease| &lease.runtime != runtime)
    });
    if let Ok(mut routes) = artifact_senders().lock() {
        routes.retain(|_, (_, owner)| owner != runtime);
    }
}
pub fn clear_artifact_leases() {
    ARTIFACT_LEASES.with(|leases| leases.borrow_mut().clear());
    fail_artifact_requests("artifact transport dropped");
}
pub fn dispatch_artifact(
    request: lunco_experiments::artifact::ArtifactRequest,
    runtime: lunco_workspace::DocumentRuntimeOwner,
    sender: Sender<lunco_experiments::artifact::ArtifactResponse>,
) -> Result<(), String> {
    if let Some(error) = pipeline_failure() {
        return Err(error);
    }
    ensure_pool_spawned();
    if !is_worker_active() {
        return Err("experiment artifact Web Worker is unavailable".into());
    }
    let token = request.token;
    let mut senders = artifact_senders()
        .lock()
        .map_err(|_| "artifact callback registry poisoned")?;
    if senders.len() >= lunco_experiments::REGISTRY_CAP_PER_TWIN {
        return Err("artifact Web Worker admission is full".into());
    }
    if senders.contains_key(&token) {
        return Err("duplicate artifact operation token".into());
    }
    senders.insert(token, (sender, runtime.clone()));
    drop(senders);
    let posted = (|| match request.operation {
        lunco_experiments::artifact::ArtifactOperation::Write {
            path,
            artifact,
            limits,
        } => {
            let header = lunco_experiments::artifact::RunArtifactHeader::from_artifact(&artifact)?;
            let lease = ARTIFACT_LEASES
                .with(|leases| leases.borrow_mut().remove(&artifact.experiment_id))
                .ok_or("completed transferable codec lease is unavailable")?;
            if lease.runtime != runtime || artifact.result.meta.source_content.as_ref().is_none_or(|identity| !matches!(identity,lunco_experiments::SourceContentIdentity::Available {cid} if cid.to_string()==lease.cid)) { return Err("artifact codec lease owner/source CID does not match admission".into()); }
            let bytes = bincode::serde::encode_to_vec(
                WireMessage::ArtifactWriteTransferred {
                    token,
                    path,
                    header,
                    limits,
                },
                bincode::config::standard(),
            )
            .map_err(|error| error.to_string())?;
            let header = Uint8Array::new_with_length(
                u32::try_from(bytes.len())
                    .map_err(|_| "artifact header exceeds browser transfer range")?,
            );
            header.copy_from(&bytes);
            let payload = js_sys::Array::of2(&header, &lease.data);
            let transfer = js_sys::Array::of2(&header.buffer(), &lease.data.buffer());
            pool()
                .lock()
                .map_err(|_| "worker pool poisoned")?
                .inner
                .as_ref()
                .ok_or("worker pool disappeared")?
                .post_transfer(0, &payload, &transfer)
                .map_err(|error| format!("artifact transfer failed: {error:?}"))
        }
        operation => post_msg_to(
            0,
            &WireMessage::ExperimentArtifact(lunco_experiments::artifact::ArtifactRequest {
                token,
                operation,
            }),
            "experiment artifact",
        )
        .map_err(|error| format!("artifact worker dispatch failed: {error}")),
    })();
    if posted.is_err() {
        if let Ok(mut senders) = artifact_senders().lock() {
            senders.remove(&token);
        }
    }
    posted
}
