//! `luncosim test` — headless, manually stepped scene+scenario runner.
//!
//! ## Why this exists
//!
//! A parity scene is a TEST, but until now the only way to run one was to boot
//! the whole GUI simulator and babysit it:
//!
//! ```text
//! timeout 300 cargo run -q -p lunco-luncosim --bin luncosim -j 2 -- \
//!     --scene scenes/tests/drivetrain_parity.usda
//! ```
//!
//! That opens a window, brings up wgpu, renders every frame, runs in REALTIME
//! (~25 s of wall clock for ~25 s of sim), never self-exits, and reports its
//! verdict only as a line in the log — so the harness needs an external
//! `timeout` and a human (or a grep) to decide pass/fail. It is also the reason
//! this crate grew a drawer of one-off probes: each one hand-built a headless world
//! because there was no way to headlessly run a REAL authored scene.
//!
//! `luncosim test` composes the **same app the server composes**
//! (`lunco-luncosim-runtime::build_headless_app_with_scene` plus
//! `LunCoSimHeadlessPlugin`), steps it by hand as fast as the CPU allows,
//! watches the scenario's telemetry verdict, and exits with a status code.
//!
//! ```text
//! cargo run -q -p lunco-luncosim --bin luncosim -j 4 -- \
//!     test --scene scenes/tests/drivetrain_parity.usda
//! echo $?   # 0 = PASS, 1 = FAIL, 2 = no verdict (hang / load failure)
//! ```
//!
//! ## Manual stepping without wall-clock pacing
//!
//! Two knobs, both essential:
//!
//! 1. **`TimeUpdateStrategy::ManualDuration(dt)`** supplies raw elapsed duration
//!    on each update. The shared transport and admission owners derive virtual
//!    time, which the production `Time<Fixed>` drains into admitted simulation
//!    ticks. `--tick-hz` selects the manual input duration, preserving the
//!    physics timestep installed by the shared runtime. This fixes clock input and
//!    avoids realtime pacing; it does not by itself guarantee identical
//!    authoritative state across runs. The runner advances as fast as the CPU
//!    allows, without sleeping or vsync.
//!
//!    This is a manual stepping mode, independent of the live transport rate.
//!    It avoids realtime pacing and frame-time noise in the step sequence.
//!
//! 2. **A pinned Compute pool.** The default scene-test gate pins the Bevy
//!    `ComputeTaskPool` to one thread to control parallel physics scheduling.
//!    `--threads 0` uses Bevy's default task-pool allocation, matching the pool
//!    policy used by GUI `DefaultPlugins`. Neither setting establishes
//!    whole-simulation repeatability: IO and AsyncCompute remain separate pools,
//!    and GUI schedules, rendering, and input are not part of this headless
//!    runner.
//!
//! Manual stepping also means we do **not** call `App::run()`. The
//! `ScheduleRunnerPlugin` that `LunCoSimHeadlessPlugin` installs simply never
//! gets to drive anything — the loop at the bottom of `main` is the runner.
//!
//! Startup pumps loading, compilation, USD projection, and physical admission
//! with a zero-duration clock. `on_start` is admitted at `SimTick=0`; the first
//! Modelica exchange, physics integration, and scenario behavior enter through
//! the shared fixed tick at `SimTick=1`. Worker latency after that first tick is
//! handled by the normal simulation barrier, with zero-duration updates while
//! the shared clock is held.
//!
//! ## How the verdict is read
//!
//! Via **telemetry**, not by scraping stdout.
//!
//! Scene-test helpers emit a typed telemetry map with the verdict, check count,
//! and authored failure messages; status-only scenarios may emit a status
//! string. SysML verification policies may additionally emit
//! `INCONCLUSIVE`, `ERROR`, or `UNVERIFIED`. Rhai's `emit` fires a real
//! `TelemetryEvent` on the shared bus (`bridge_core::emit` →
//! `world.trigger(TelemetryEvent { .. })`). An observer here catches it — a
//! typed, in-process, order-guaranteed signal. Log scraping would have meant
//! parsing the tracing output of another thread, tolerating format drift, and
//! racing the log writer; there is no reason to do that when the event is
//! already a first-class thing in the World.
//!
//! We match on the payload, not on a hardcoded channel name, because each
//! scene names its own channel
//! (`DRIVETRAIN_PARITY`, `ACKERMANN_CONTROLLER`, `SIX_INDEPENDENT_MOTION`,
//! …). The channel name is reported in the summary so it is
//! never ambiguous WHICH check answered. `--verdict-channel <NAME>` pins it if a
//! scene ever emits two.
//!
//! First verdict wins: an authored early-abort verdict is final for that run.
//!
//! ## Exit codes
//!
//! | code | meaning |
//! |------|---------|
//! | 0    | a verdict arrived and it was `PASS` |
//! | 1    | a non-pass verdict arrived, or the runner rejected the result |
//! | 2    | readiness timed out, `--max-ticks` was exhausted with NO verdict, the app asked to exit before one, or the CLI was malformed |
//!
//! A hang is a FAILURE, not a pass. A scene whose scenario never reaches its
//! verdict (deadlocked wheel build, scene that never loaded, script that threw)
//! must not be able to go green by saying nothing.
//!
//! ## Rust/Rhai boundary
//!
//! This module is intentionally a small Rust harness, not a vehicle-specific
//! test implementation. Rust owns process lifecycle, app construction, asynchronous
//! asset/Modelica readiness, manual clock injection, barrier pumping,
//! telemetry capture, wall-time budgets, and exit codes. Those operations must
//! happen outside the Rhai VM: Rhai is scheduled only after a Bevy world exists,
//! and a script cannot safely construct or replace that world without creating a
//! second runtime owner. Twin-authored Rhai files own the assertions, component
//! decomposition, observations, and verdict payloads. A scene test therefore has
//! one generic Rust runner and many replaceable Rhai contracts; moving this file
//! into Rhai would weaken the fail-closed execution guarantees rather
//! than move runtime policy into the core.
//!
//! ## The 2x2 matrix: `--threads` × `--jitter`
//!
//! The runner exposes two diagnostic knobs: Compute pool width and the fixed
//! versus jittered dt sequence. A four-profile matrix can help isolate their
//! effects when each profile is run separately; the optional `--stress` pass
//! varies both at once and cannot identify which caused a failure. Matching
//! the GUI task-pool policy does not reproduce GUI schedules, rendering, or
//! input behavior.
//!
//! ```text
//!                jitter=0 (fixed dt)      jitter>0 (seeded variable dt)
//!   threads=1    default gate             vary dt only
//!   threads=0    vary pool only           combined stress profile
//! ```
//!
//! A seeded jitter profile repeats its dt sequence for a fixed seed, but does
//! not guarantee identical simulation results. Failures in one controlled
//! profile show sensitivity to that profile; they do not by themselves prove a
//! race or identify a specific subsystem.
//!
//! `--jitter` is a MODEL of realtime pacing, not realtime itself: the clock is
//! still `ManualDuration`, just re-set to a different value before each update,
//! drawn from a **seeded** PRNG (`--seed`). A fixed seed therefore repeats the
//! dt sequence. Other runtime inputs and asynchronous completion order are
//! outside that guarantee; jitter generation does not use wall time or system
//! randomness.
//!
//! Note that under `--jitter` one `app.update()` is no longer necessarily one
//! `FixedUpdate` tick: `Time<Fixed>` accumulates a varying delta and will drain
//! zero, one, or two ticks per update. That is the point — it is precisely the
//! catch-up behaviour a realtime frontend produces, and it is a prime suspect
//! for the blowup. The reported `ticks` counts completed `FixedUpdate` steps;
//! `updates` counts update iterations separately. This distinction is
//! load-bearing when an asynchronous Modelica participant holds the shared
//! barrier: update iterations may continue while simulation time is frozen.

mod overlaps;
mod signals;
mod state_trace;
mod twin_suite;

use std::path::Path;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use lunco_api::{ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_str};
use lunco_api_core::{ApiErrorCode, ApiValue};
use lunco_assets_datasets::{
    DatasetEntry, DatasetProvisioningActive, DatasetRegistry, DatasetScope, DatasetState,
    SceneDatasetRequirements, pipeline::SettingChange,
};
use lunco_cosim_core::UsdSourcedCosim;
use lunco_luncosim_simulation::LunCoSimHeadlessPlugin;
use lunco_modelica_runtime::{ModelicaModel, ModelicaVariables};
use lunco_sysml_ir::VerificationVerdict;
use lunco_telemetry_core::TelemetryValue;
use lunco_usd_document::document::UsdDocument;
use lunco_usd_sim_cosim::PendingModelicaSource;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Safety bound on the manual step loop. 20 000 ticks ≈ 333 s of simulated time
/// at 60 Hz — an order of magnitude more than any current parity scenario needs
/// (~25 s), so hitting it means something is genuinely stuck.
const DEFAULT_MAX_TICKS: u64 = 20_000;

/// Wall-clock budget for scene materialization and asynchronous participant
/// readiness. Modelica source compilation and solver preparation are owned by
/// an async worker, so an update count is not a meaningful startup bound: the
/// same source can complete after different numbers of `app.update()` calls on
/// different machines. This is a liveness budget, not a performance target.
const DEFAULT_READINESS_TIMEOUT_SECS: u64 = 420;

/// Fixed default PRNG seed for `--jitter`. A CONSTANT, never a clock read: the
/// whole value of jitter-mode is that a failure it finds can be replayed.
const DEFAULT_SEED: u64 = 0x5EED_1EAF_C0FF_EE01;

/// Prefix for the versioned process-boundary report consumed by the
/// SysML Requirements panel. The JSON after this prefix is a wire payload;
/// application code consumes the typed report returned by
/// [`parse_scene_test_report`].
pub const SCENE_TEST_REPORT_PREFIX: &str = "LUNCO_SCENE_TEST_REPORT ";

/// One typed evidence event at the external process boundary. Each event is
/// bounded independently so diagnostic captures need not retain the full run.
pub const SCENE_TEST_EVIDENCE_PREFIX: &str = "LUNCO_SCENE_TEST_EVIDENCE ";

/// Typed summary emitted by `luncosim test --verification` after a run.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SceneTestRunReport {
    pub schema_version: u32,
    pub verification: String,
    pub process_exit_code: u8,
    pub process_status: SceneTestProcessStatus,
    pub expected_source_revision: Option<u64>,
    pub source_revision_at_start: Option<u64>,
    pub source_revision_at_end: Option<u64>,
    pub verdict: Option<VerificationVerdict>,
    pub verdict_channel: Option<String>,
    pub evidence: Vec<SceneTestEvidenceEvent>,
    pub non_pass_checks: Vec<SceneTestEvidenceEvent>,
    pub runner_diagnostic: Option<String>,
    pub details_truncated: bool,
}

/// Scene-test completion status, separate from the standard verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneTestProcessStatus {
    VerdictProduced,
    NoVerdict,
    RunnerError,
}

/// Structured verification telemetry retained across the child-process
/// boundary. The typed telemetry value remains intact for the UI adapter.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SceneTestEvidenceEvent {
    pub name: String,
    pub sim_tick: u64,
    pub data: TelemetryValue,
}

/// Reads the last versioned scene-test report from captured stdout.
pub fn parse_scene_test_report(stdout: &str) -> Result<Option<SceneTestRunReport>, String> {
    let Some(line) = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with(SCENE_TEST_REPORT_PREFIX))
    else {
        return Ok(None);
    };
    let payload = line
        .strip_prefix(SCENE_TEST_REPORT_PREFIX)
        .expect("the report line was checked for its prefix");
    serde_json::from_str(payload)
        .map(Some)
        .map_err(|error| format!("invalid scene-test report: {error}"))
}

#[derive(Clone)]
struct Cli {
    /// USD scene path. Accepts an asset-root-relative path such as
    /// `scenes/tests/drivetrain_parity.usda`, a cwd-relative path, or an
    /// absolute path into a custom Twin.
    /// Consumed by the application services, which resolve `--scene` through
    /// the same Twin-opening path as interactive loads. The runner parses it
    /// too so it can require the argument and print it.
    scene: String,
    max_ticks: u64,
    /// Manual update rate; the shared runtime owns the physics timestep.
    tick_hz: f64,
    /// Optional channel-name filter for the verdict (see module docs).
    verdict_channel: Option<String>,
    /// Optional Twin-owned SysML verification key. When set, the selected
    /// scene must be the registry mapping for this qualified name and the
    /// registry's verdict channel is used unless explicitly overridden.
    verification: Option<String>,
    /// Source revision supplied by the requirements UI for this run.
    expected_source_revision: Option<u64>,
    /// Twin root owning the selected verification.
    verification_twin_root: Option<std::path::PathBuf>,
    /// Compute-pool threads. `1` pins one thread, `0` uses Bevy's default
    /// task-pool allocation (the same policy as GUI DefaultPlugins), `n>1` pins n.
    threads: usize,
    /// Fractional dt jitter in `[0, 1)`. `0.0` = the exact fixed step.
    jitter: f64,
    /// Seed for the jitter PRNG. Irrelevant when `jitter == 0.0`.
    seed: u64,
    /// Optional exact-state baseline supplied to the authored Rhai test.
    determinism_reference: Option<std::path::PathBuf>,
    /// Wall-clock budget for scene and participant readiness.
    readiness_timeout: Duration,
    /// Install dataset provisioning, so the run may download missing data.
    datasets: bool,
    /// Port values to write to a file, one row per fixed step.
    signals: Option<signals::SignalRequest>,
    /// Look for drawn parts that pass through each other.
    overlaps: Option<overlaps::OverlapRequest>,
    /// File for a hash of every moving body at each fixed step.
    state_trace: Option<std::path::PathBuf>,
    /// Number the scene's entities in a random order drawn from this seed.
    entity_seed: Option<u64>,
    /// Optional prim path to select and measure selection AABB bounds for.
    #[cfg(feature = "ui")]
    select_prim: Option<String>,
}

/// `xorshift64*` — a seeded, dependency-free PRNG.
///
/// Deliberately NOT `rand`: this needs three lines of arithmetic, and pulling a
/// crate in would mean the dt sequence depends on a version bump. Deliberately
/// not the system RNG or the clock either — see the module docs. The multiplier
/// and shift triple are Vigna's; the statistical quality only has to be good/// enough to look like frame-pacing noise.
struct Xorshift64Star(u64);

impl Xorshift64Star {
    fn new(seed: u64) -> Self {
        // State must never be zero, or the generator is stuck at zero forever.
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    /// Next value in `[0, 1)`, taking the high 53 bits (an f64's mantissa).
    fn next_unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (v >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Next dt, uniform in `[(1-frac)*base, (1+frac)*base]`.
    fn next_dt(&mut self, base: Duration, frac: f64) -> Duration {
        if frac <= 0.0 {
            return base;
        }
        let scale = 1.0 - frac + 2.0 * frac * self.next_unit();
        Duration::from_secs_f64(base.as_secs_f64() * scale)
    }
}

/// The verdict, filled in by the telemetry observer. `None` until a scenario
/// speaks.
#[derive(Resource, Default)]
struct Verdict {
    /// `Some((channel, verdict))` once the first standard verdict lands.
    result: Option<(String, VerificationVerdict)>,
    /// Authored failure messages carried by a structured telemetry verdict.
    failure_details: Vec<String>,
    failure_detail_bytes: usize,
    failure_details_truncated: bool,
    /// Set from the CLI so the observer can filter by channel.
    want_channel: Option<String>,
    /// Set for SysML panel runs so the child returns typed check evidence.
    verification: Option<String>,
    evidence: Vec<SceneTestEvidenceEvent>,
    non_pass_checks: Vec<SceneTestEvidenceEvent>,
    evidence_bytes: usize,
    non_pass_check_bytes: usize,
    details_truncated: bool,
}

const DETERMINISM_REFERENCE_SCHEMA: &str = "luncosim-deterministic-physics-reference-v4";

#[derive(Resource, Deserialize)]
struct DeterminismReference {
    schema: String,
    comparison: DeterminismComparison,
    profiles: BTreeMap<String, DeterminismProfile>,
}

#[derive(Deserialize)]
struct DeterminismComparison {
    final_stage_required: bool,
    numeric_tolerance: f64,
    selected_articulated_checkpoint_ticks: Vec<String>,
    selected_lifecycle_checkpoints: usize,
}

#[derive(Deserialize)]
struct DeterminismProfile {
    parameters: DeterminismParameters,
    effective_compute_width: usize,
    first_behavior_tick: String,
    physics_checkpoints: Vec<PhysicsCheckpoint>,
    modelica_checkpoints: Vec<ModelicaCheckpoint>,
    articulated_checkpoints: Vec<ArticulatedCheckpoint>,
    #[serde(rename = "final")]
    final_state: FinalState,
}

#[derive(Deserialize)]
struct DeterminismParameters {
    jitter: f64,
    rover_count: usize,
    scene: String,
    seed: u64,
    thread_setting: String,
    tick_hz: f64,
}

#[derive(Deserialize)]
struct PhysicsCheckpoint {
    tick: String,
    physics: Vec<String>,
}

#[derive(Deserialize)]
struct ModelicaCheckpoint {
    tick: String,
    systems: Vec<ModelicaSystem>,
}

#[derive(Deserialize)]
struct ModelicaSystem {
    lane_x: String,
    variables: String,
}

#[derive(Deserialize)]
struct ArticulatedCheckpoint {
    tick: String,
    rovers: Vec<ArticulatedRover>,
}

#[derive(Deserialize)]
struct ArticulatedRover {
    rover_path: String,
    bodies: String,
}

#[derive(Deserialize)]
struct FinalState {
    tick: String,
    physics: Vec<String>,
    modelica: Vec<ModelicaSystem>,
    articulated: Vec<ArticulatedRover>,
}

#[derive(Resource)]
struct SceneTestParameters {
    scene: String,
    threads: usize,
    jitter: f64,
    seed: u64,
    tick_hz: f64,
}

fn load_determinism_reference(path: &std::path::Path) -> Result<DeterminismReference, String> {
    let file = std::fs::File::open(path).map_err(|error| {
        format!(
            "could not open determinism reference {}: {error}",
            path.display()
        )
    })?;
    let reference: DeterminismReference = serde_json::from_reader(file).map_err(|error| {
        format!(
            "could not decode determinism reference {}: {error}",
            path.display()
        )
    })?;
    if reference.schema != DETERMINISM_REFERENCE_SCHEMA {
        return Err(format!(
            "unsupported determinism reference schema {:?}; expected {DETERMINISM_REFERENCE_SCHEMA}",
            reference.schema
        ));
    }
    if reference.profiles.is_empty() {
        return Err("determinism reference has no profiles".to_owned());
    }
    Ok(reference)
}

struct SceneTestParametersProvider;

impl ApiQueryProvider for SceneTestParametersProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "SceneTestParameters"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let Some(parameters) = world.get_resource::<SceneTestParameters>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "SceneTestParameters resource is not present",
            ));
        };
        Ok(Some(ApiValue::map([
            ("ok", ApiValue::Bool(true)),
            ("scene", ApiValue::str(parameters.scene.clone())),
            ("threads", ApiValue::UInt(parameters.threads as u64)),
            ("jitter", ApiValue::Float(parameters.jitter)),
            ("seed", ApiValue::UInt(parameters.seed)),
            ("tick_hz", ApiValue::Float(parameters.tick_hz)),
        ])))
    }
}

struct ReadDeterminismReferenceProvider;

impl ApiQueryProvider for ReadDeterminismReferenceProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ReadDeterminismReference"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(reference) = world.get_resource::<DeterminismReference>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "pass --determinism-reference PATH to compare this scene",
            ));
        };
        let profile_key = api_param_str(params, "profile").ok_or_else(|| {
            ApiQueryError::new(ApiErrorCode::DeserializationError, "profile is required")
        })?;
        let kind = api_param_str(params, "kind").ok_or_else(|| {
            ApiQueryError::new(ApiErrorCode::DeserializationError, "kind is required")
        })?;
        let profile = reference.profiles.get(profile_key).ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("determinism profile `{profile_key}` is not present in the reference"),
            )
        })?;

        if kind == "metadata" {
            return Ok(Some(reference_metadata(reference, profile)));
        }

        let tick = api_param_str(params, "tick").ok_or_else(|| {
            ApiQueryError::new(ApiErrorCode::DeserializationError, "tick is required")
        })?;
        let identity = api_param_str(params, "identity").ok_or_else(|| {
            ApiQueryError::new(ApiErrorCode::DeserializationError, "identity is required")
        })?;
        let value = match kind {
            "physics" => profile
                .physics_checkpoints
                .iter()
                .find(|checkpoint| checkpoint.tick == tick)
                .and_then(|checkpoint| {
                    checkpoint
                        .physics
                        .iter()
                        .find(|row| row.split('|').next() == Some(identity))
                }),
            "modelica" => profile
                .modelica_checkpoints
                .iter()
                .find(|checkpoint| checkpoint.tick == tick)
                .and_then(|checkpoint| {
                    checkpoint
                        .systems
                        .iter()
                        .find(|system| system.lane_x == identity)
                })
                .map(|system| &system.variables),
            "articulated" => profile
                .articulated_checkpoints
                .iter()
                .find(|checkpoint| checkpoint.tick == tick)
                .and_then(|checkpoint| {
                    checkpoint
                        .rovers
                        .iter()
                        .find(|rover| rover.rover_path == identity)
                })
                .map(|rover| &rover.bodies),
            "final_physics" if profile.final_state.tick == tick => profile
                .final_state
                .physics
                .iter()
                .find(|row| row.split('|').next() == Some(identity)),
            "final_modelica" if profile.final_state.tick == tick => profile
                .final_state
                .modelica
                .iter()
                .find(|system| system.lane_x == identity)
                .map(|system| &system.variables),
            "final_articulated" if profile.final_state.tick == tick => profile
                .final_state
                .articulated
                .iter()
                .find(|rover| rover.rover_path == identity)
                .map(|rover| &rover.bodies),
            _ => None,
        };
        Ok(Some(ApiValue::map([
            ("ok", ApiValue::Bool(true)),
            ("found", ApiValue::Bool(value.is_some())),
            (
                "value",
                value.map_or(ApiValue::Unit, |value| ApiValue::str(value.clone())),
            ),
        ])))
    }
}

fn reference_metadata(reference: &DeterminismReference, profile: &DeterminismProfile) -> ApiValue {
    ApiValue::map([
        ("ok", ApiValue::Bool(true)),
        (
            "comparison",
            ApiValue::map([
                (
                    "final_stage_required",
                    ApiValue::Bool(reference.comparison.final_stage_required),
                ),
                (
                    "numeric_tolerance",
                    ApiValue::Float(reference.comparison.numeric_tolerance),
                ),
                (
                    "selected_articulated_checkpoint_ticks",
                    ApiValue::Array(
                        reference
                            .comparison
                            .selected_articulated_checkpoint_ticks
                            .iter()
                            .cloned()
                            .map(ApiValue::str)
                            .collect(),
                    ),
                ),
                (
                    "selected_lifecycle_checkpoints",
                    ApiValue::UInt(reference.comparison.selected_lifecycle_checkpoints as u64),
                ),
            ]),
        ),
        (
            "parameters",
            ApiValue::map([
                ("scene", ApiValue::str(profile.parameters.scene.clone())),
                (
                    "rover_count",
                    ApiValue::UInt(profile.parameters.rover_count as u64),
                ),
                (
                    "thread_setting",
                    ApiValue::str(profile.parameters.thread_setting.clone()),
                ),
                ("tick_hz", ApiValue::Float(profile.parameters.tick_hz)),
                ("jitter", ApiValue::Float(profile.parameters.jitter)),
                ("seed", ApiValue::UInt(profile.parameters.seed)),
            ]),
        ),
        (
            "effective_compute_width",
            ApiValue::UInt(profile.effective_compute_width as u64),
        ),
        (
            "first_behavior_tick",
            ApiValue::str(profile.first_behavior_tick.clone()),
        ),
        (
            "final_tick",
            ApiValue::str(profile.final_state.tick.clone()),
        ),
    ])
}

#[derive(Resource, Default)]
struct VerificationSourceRevision {
    at_start: Option<u64>,
}

const MAX_SCENE_TEST_DETAILS: usize = 256;
const MAX_SCENE_TEST_DETAIL_BYTES: usize = 32 * 1024;
const MAX_SCENE_TEST_EVIDENCE_BYTES: usize = 64 * 1024;

fn parse_verdict_payload(payload: &TelemetryValue) -> Option<(VerificationVerdict, Vec<String>)> {
    let (status, details) = match payload {
        TelemetryValue::String(status) => (status.as_str(), Vec::new()),
        TelemetryValue::Map(fields) => {
            let TelemetryValue::String(status) = fields.get("verdict")? else {
                return None;
            };
            let TelemetryValue::Array(details) = fields.get("failures")? else {
                return None;
            };
            match fields.get("check_count")? {
                TelemetryValue::I64(count) if *count >= 0 => {}
                TelemetryValue::U64(_) => {}
                _ => return None,
            }
            let details = details
                .iter()
                .map(|detail| match detail {
                    TelemetryValue::String(detail) => Some(detail.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            (status.as_str(), details)
        }
        _ => return None,
    };
    let verdict = match status {
        "PASS" => VerificationVerdict::Pass,
        "FAIL" => VerificationVerdict::Fail,
        "INCONCLUSIVE" => VerificationVerdict::Inconclusive,
        "ERROR" => VerificationVerdict::Error,
        "UNVERIFIED" => VerificationVerdict::Unverified,
        _ => return None,
    };
    Some((verdict, details))
}

fn capture_scene_test_evidence(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    mut verdict: ResMut<Verdict>,
) {
    let event = trigger.event();
    let is_summary =
        event.name.ends_with("_EVIDENCE") || event.name.ends_with("_EVIDENCE_STREAM_SUMMARY");
    let is_result = event.name.ends_with("_EVIDENCE_RESULT");
    if !is_summary && !is_result {
        return;
    }

    let wire = SceneTestEvidenceEvent {
        name: event.name.clone(),
        sim_tick: event.sim_tick,
        data: event.data.clone(),
    };
    match serde_json::to_string(&wire) {
        Ok(encoded) if encoded.len() <= MAX_SCENE_TEST_EVIDENCE_BYTES => {
            println!("{SCENE_TEST_EVIDENCE_PREFIX}{encoded}");
        }
        Ok(_) => {
            verdict.details_truncated = true;
            eprintln!(
                "scene-test evidence {} exceeded the per-event byte budget",
                event.name
            );
        }
        Err(error) => {
            verdict.details_truncated = true;
            eprintln!(
                "could not encode scene-test evidence {}: {error}",
                event.name
            );
        }
    }
    if verdict.verification.is_none() {
        return;
    }

    if is_result {
        let non_pass = match &event.data {
            TelemetryValue::Map(payload) => match payload.get("result") {
                Some(TelemetryValue::Map(result)) => match result.get("verdict") {
                    Some(TelemetryValue::String(verdict)) => verdict != "pass",
                    _ => !matches!(result.get("ok"), Some(TelemetryValue::Bool(true))),
                },
                _ => false,
            },
            _ => false,
        };
        if !non_pass {
            return;
        }
        let encoded_size = serde_json::to_vec(&event.data).map_or(usize::MAX, |data| data.len());
        if verdict.non_pass_checks.len() == MAX_SCENE_TEST_DETAILS
            || verdict.non_pass_check_bytes.saturating_add(encoded_size)
                > MAX_SCENE_TEST_DETAIL_BYTES
        {
            verdict.details_truncated = true;
            return;
        }
        verdict.non_pass_check_bytes += encoded_size;
        verdict.non_pass_checks.push(SceneTestEvidenceEvent {
            name: event.name.clone(),
            sim_tick: event.sim_tick,
            data: event.data.clone(),
        });
        return;
    }

    let encoded_size = serde_json::to_vec(&event.data).map_or(usize::MAX, |data| data.len());
    if verdict.evidence_bytes.saturating_add(encoded_size) > MAX_SCENE_TEST_EVIDENCE_BYTES {
        verdict.details_truncated = true;
        return;
    }
    verdict.evidence_bytes += encoded_size;
    verdict.evidence.push(SceneTestEvidenceEvent {
        name: event.name.clone(),
        sim_tick: event.sim_tick,
        data: event.data.clone(),
    });
}

fn install_scene_test_queries(
    app: &mut App,
    cli: &Cli,
    reference: Option<DeterminismReference>,
) -> Result<(), String> {
    app.init_resource::<ApiQueryRegistry>();
    app.insert_resource(SceneTestParameters {
        scene: cli.scene.clone(),
        threads: cli.threads,
        jitter: cli.jitter,
        seed: cli.seed,
        tick_hz: cli.tick_hz,
    });
    if let Some(reference) = reference {
        app.insert_resource(reference);
    }

    let mut registry = app.world_mut().resource_mut::<ApiQueryRegistry>();
    for name in ["SceneTestParameters", "ReadDeterminismReference"] {
        if registry.get(name).is_some() {
            return Err(format!("scene-test query `{name}` is already registered"));
        }
    }
    registry.register(SceneTestParametersProvider);
    registry.register(ReadDeterminismReferenceProvider);
    Ok(())
}

fn parse_args() -> Result<Cli, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut scene: Option<String> = None;
    let component_mode = args.iter().any(|argument| argument == "test-component");
    let mut twin: Option<String> = None;
    let mut component: Option<String> = None;
    let mut max_ticks = DEFAULT_MAX_TICKS;
    let mut tick_hz = lunco_core_runtime::DEFAULT_SIMULATION_HZ;
    let mut verdict_channel: Option<String> = None;
    let mut verification: Option<String> = None;
    let mut expected_source_revision: Option<u64> = None;
    let mut threads: usize = 1;
    let mut jitter = 0.0f64;
    let mut seed = DEFAULT_SEED;
    let mut determinism_reference = None;
    let mut readiness_timeout = Duration::from_secs(DEFAULT_READINESS_TIMEOUT_SECS);
    let mut datasets = false;
    let mut record_signals: Option<String> = None;
    let mut signals_out: Option<String> = None;
    let mut signals_window: Option<String> = None;
    let mut state_trace = None;
    let mut entity_seed = None;
    let mut overlap_options = overlaps::OverlapOptions::default();
    #[cfg(feature = "ui")]
    let mut select_prim: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        // Space-separated values, matching the `luncosim` binary's own `--scene`
        // convention (NOT `--key=value` like the ad-hoc probes) so a scene path
        // reads the same in both invocations.
        let need = |i: usize, flag: &str| -> Result<String, String> {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match args[i].as_str() {
            "--twin" => {
                twin = Some(need(i, "--twin")?);
                i += 2;
            }
            "--component" => {
                component = Some(need(i, "--component")?);
                i += 2;
            }
            "--scene" => {
                scene = Some(need(i, "--scene")?);
                i += 2;
            }
            "--max-ticks" => {
                let v = need(i, "--max-ticks")?;
                max_ticks = v
                    .parse()
                    .map_err(|_| format!("--max-ticks expects an integer, got {v:?}"))?;
                i += 2;
            }
            "--tick-hz" => {
                let v = need(i, "--tick-hz")?;
                tick_hz = v
                    .parse()
                    .map_err(|_| format!("--tick-hz expects a number, got {v:?}"))?;
                if tick_hz <= 0.0 || !tick_hz.is_finite() {
                    return Err("--tick-hz must be a positive, finite number".to_string());
                }
                i += 2;
            }
            "--verdict-channel" => {
                verdict_channel = Some(need(i, "--verdict-channel")?);
                i += 2;
            }
            "--verification" => {
                verification = Some(need(i, "--verification")?);
                i += 2;
            }
            "--source-revision" => {
                let value = need(i, "--source-revision")?;
                expected_source_revision = Some(value.parse().map_err(|_| {
                    format!("--source-revision expects an unsigned integer, got {value:?}")
                })?);
                i += 2;
            }
            "--threads" => {
                let v = need(i, "--threads")?;
                threads = v
                    .parse()
                    .map_err(|_| format!("--threads expects a non-negative integer, got {v:?}"))?;
                i += 2;
            }
            "--jitter" => {
                let v = need(i, "--jitter")?;
                jitter = v
                    .parse()
                    .map_err(|_| format!("--jitter expects a number, got {v:?}"))?;
                // >= 1.0 would admit a zero or negative dt, which is not
                // "variable pacing" but a broken clock.
                if !(0.0..1.0).contains(&jitter) {
                    return Err("--jitter must be in [0.0, 1.0)".to_string());
                }
                i += 2;
            }
            "--seed" => {
                let v = need(i, "--seed")?;
                seed = v
                    .parse()
                    .map_err(|_| format!("--seed expects an unsigned integer, got {v:?}"))?;
                i += 2;
            }
            "--record-signals" => {
                record_signals = Some(need(i, "--record-signals")?);
                i += 2;
            }
            "--signals-out" => {
                signals_out = Some(need(i, "--signals-out")?);
                i += 2;
            }
            "--signals-window" => {
                signals_window = Some(need(i, "--signals-window")?);
                i += 2;
            }
            "--state-trace" => {
                state_trace = Some(need(i, "--state-trace")?.into());
                i += 2;
            }
            "--entity-seed" => {
                let v = need(i, "--entity-seed")?;
                entity_seed = Some(v.parse().map_err(|_| {
                    format!("--entity-seed expects an unsigned integer, got {v:?}")
                })?);
                i += 2;
            }
            "--check-overlaps" => {
                overlap_options.enabled = true;
                i += 1;
            }
            "--overlap-depth" => {
                overlap_options.depth = Some(need(i, "--overlap-depth")?);
                i += 2;
            }
            "--overlap-every" => {
                overlap_options.interval = Some(need(i, "--overlap-every")?);
                i += 2;
            }
            "--overlap-allow" => {
                overlap_options.allow = Some(need(i, "--overlap-allow")?);
                i += 2;
            }
            "--overlap-out" => {
                overlap_options.output = Some(need(i, "--overlap-out")?);
                i += 2;
            }
            "--determinism-reference" => {
                determinism_reference = Some(std::path::PathBuf::from(need(
                    i,
                    "--determinism-reference",
                )?));
                i += 2;
            }
            "--readiness-timeout" => {
                let v = need(i, "--readiness-timeout")?;
                let seconds: u64 = v.parse().map_err(|_| {
                    format!(
                        "--readiness-timeout expects a positive integer seconds value, got {v:?}"
                    )
                })?;
                if seconds == 0 {
                    return Err("--readiness-timeout must be greater than zero".to_string());
                }
                readiness_timeout = Duration::from_secs(seconds);
                i += 2;
            }
            "--datasets" => {
                if cfg!(not(feature = "datasets")) {
                    return Err("--datasets needs a build with the `datasets` feature".to_string());
                }
                datasets = true;
                i += 1;
            }
            #[cfg(feature = "ui")]
            "--select-prim" => {
                select_prim = Some(need(i, "--select-prim")?);
                i += 2;
            }
            // Answer help and leave with a SUCCESS code — asking for usage is
            // not a test failure, and a `2` here would poison a wrapper script.
            "-h" | "--help" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            // Unknown args are ignored here because domain plugins parse their
            // own flags from `env::args()` (`--api`, `--host`, …).
            _ => i += 1,
        }
    }

    if component_mode {
        if scene.is_some() {
            return Err(
                "test-component selects the scene from the Twin manifest; omit --scene".to_owned(),
            );
        }
        let twin =
            twin.ok_or_else(|| format!("test-component requires --twin <PATH>\n\n{}", usage()))?;
        let component = component
            .ok_or_else(|| format!("test-component requires --component <NAME>\n\n{}", usage()))?;
        let selected = resolve_component_test(Path::new(&twin), &component)?;
        scene = Some(selected.scene);
        verification = Some(selected.verification);
        if verdict_channel.is_none() {
            verdict_channel = selected.verdict_channel;
        }
    }
    let scene = scene.ok_or_else(|| format!("--scene is required\n\n{}", usage()))?;
    if expected_source_revision.is_some() && verification.is_none() {
        return Err("--source-revision requires --verification".to_owned());
    }
    Ok(Cli {
        scene,
        max_ticks,
        tick_hz,
        verdict_channel,
        verification,
        expected_source_revision,
        verification_twin_root: None,
        threads,
        jitter,
        seed,
        determinism_reference,
        readiness_timeout,
        datasets,
        signals: signals::SignalRequest::from_options(record_signals, signals_out, signals_window)?,
        overlaps: overlaps::OverlapRequest::from_options(overlap_options)?,
        state_trace,
        entity_seed,
        #[cfg(feature = "ui")]
        select_prim,
    })
}

/// Resolve one Twin component to its declared verification harness.
///
/// The manifest is the component index: it names the owned requirement source
/// and qualified verification, while that verification case names the Rhai
/// observer and USD fixture. The runner then executes the same deterministic
/// path as `test --scene`; no component-specific loading or assertion logic is
/// embedded in this CLI resolver.
struct ComponentTestSelection {
    scene: String,
    verification: String,
    verdict_channel: Option<String>,
}

fn resolve_component_test(
    twin_path: &Path,
    component_name: &str,
) -> Result<ComponentTestSelection, String> {
    let mode = lunco_twin::TwinMode::open(twin_path).map_err(|error| {
        format!(
            "cannot open Twin for component `{component_name}` at `{}`: {error}",
            twin_path.display()
        )
    })?;
    let twin = match mode {
        lunco_twin::TwinMode::Twin(twin) | lunco_twin::TwinMode::Folder(twin) => twin,
        lunco_twin::TwinMode::Orphan(path) => {
            return Err(format!(
                "component tests require a Twin folder; `{}` is a standalone file",
                path.display()
            ));
        }
    };
    let selected = twin
        .component_verification(component_name)
        .map_err(|errors| format!("Twin component registry is invalid: {}", errors.join("; ")))?;
    let scene = twin.root.join(&selected.verification.scene);
    if !scene.is_file() {
        return Err(format!(
            "component `{component_name}` verification scene is missing: `{}`",
            scene.display()
        ));
    }
    Ok(ComponentTestSelection {
        scene: scene.to_string_lossy().into_owned(),
        verification: selected.component.verification,
        verdict_channel: selected.verification.verdict_channel,
    })
}

fn usage() -> String {
    format!(
        "\
    luncosim test — run one authored USD scene + its scenario headless with manual time stepping.

USAGE:
    luncosim test --scene <PATH> [--verification QUALIFIED_NAME]
               [--max-ticks N] [--tick-hz HZ] [--verdict-channel NAME]
               [--threads N] [--jitter FRAC] [--seed U64] [--readiness-timeout SECS]
               [--datasets]
    luncosim test-component --twin <PATH> --component <NAME>
               [--max-ticks N] [--tick-hz HZ] [--verdict-channel NAME]
               [--threads N] [--jitter FRAC] [--seed U64] [--readiness-timeout SECS]
               [--datasets]
    luncosim test --list
    luncosim test-twin --twin <PATH> [--case TEXT] [--jobs N] [--case-timeout SECS]
               (preflight plus every [verification] case; see `test-twin --help`)

    --list                   Print the execution kind and every discovered test scene,
                             using the test Rhai program's literal TEST_KIND declaration.
    --scene PATH             REQUIRED. USD scene path. It may be relative to
                             assets/, relative to the current directory, or an
                             absolute path into a custom Twin.
    --max-ticks N            Safety bound on cumulative running fixed steps across scene
                             transitions (default {DEFAULT_MAX_TICKS}).
                             Exhausting it with no verdict exits 2.
    --tick-hz HZ             Manual update rate (default {hz}, the default simulation rate).
                             Selects the clock input duration per update; the
                             scene's physxScene:timeStepsPerSecond selects the
                             simulation timestep, so one update may run several
                             fixed ticks.
    --verdict-channel NAME   Only accept a recognized verdict from this channel.
                             Default: the first PASS/FAIL/INCONCLUSIVE/ERROR payload.
    --verification NAME      Require the scene to match a Twin manifest's
                             qualified SysML verification mapping and use its
                             declared verdict channel by default.
    --twin PATH              Twin folder used by `test-component`.
    --component NAME         Stable `[[components]].name` selected by
                             `test-component`; its manifest verification owns
                             the scene and Rhai observer that are executed.

DIAGNOSTIC AXES (default settings match the gate profile):
    --threads N              Compute-pool threads (default 1).
                               1  pin one Compute thread — the gate profile.
                               0  use Bevy's default task-pool allocation,
                                  also used by GUI DefaultPlugins.
                               N  pin N compute threads.
                             This changes Compute width only; IO and
                             AsyncCompute retain their Bevy assignments.
    --jitter FRAC            Fractional dt jitter in [0.0, 1.0) (default 0.0).
                             0.0 keeps the exact fixed step. Above 0, each
                             update advances by a seeded pseudo-random dt in
                             [(1-FRAC)*base, (1+FRAC)*base], approximating
                             variable frame pacing. This does not reproduce
                             GUI-only behavior or prove a dt-sensitivity root
                             cause by itself. A fixed seed repeats the dt
                             sequence, not necessarily the simulation outcome.
    --seed U64               Seed for the jitter PRNG (default {seed}).
                             Same seed => same jitter dt sequence.
    --determinism-reference PATH
                             Load a typed JSON state reference for Rhai comparisons.
    --record-signals PRIM.PORT,...
                             Write these ports to the --signals-out file, one row
                             per fixed step. A prim or port that the scene does
                             not have ends the run before the scenario starts;
                             the message lists similar names.
    --signals-out FILE       CSV file for --record-signals. It is written when the
                             run ends, also after a failure.
    --signals-window FROM,TO Keep only the steps between these simulated seconds.
    --state-trace FILE       Write a hash of every moving body at each fixed step.
                             `diff` of two traces starts at the first step and
                             body that differ.
    --entity-seed U64        Give the scene's entities numbers in a random order.
                             The state trace must not change.
    --check-overlaps         Look for drawn parts of different bodies that pass
                             through each other while the scene runs. The run
                             fails when it finds one that is not allowed.
    --overlap-allow FILE     One entry per line: `/A` leaves a prim out, `/A /B`
                             allows that pair; `#` starts a comment.
    --overlap-depth M        Allowed depth in metres (default 0.005).
    --overlap-every S        Simulated seconds between two looks (default 0.1).
    --overlap-out FILE       Also write what was found as JSON.
    --datasets               Let the run download missing datasets that declare a
                             checksum: the Modelica library and the data the
                             scene requires. Allow for the download with
                             --readiness-timeout. Without this flag a scene
                             whose data is missing ends at once, no verdict.
    --readiness-timeout SECS Wall-clock budget for scene materialization and
                             asynchronous Modelica/physics readiness (default
                             {readiness_timeout}s). A timeout is a no-verdict
                             failure; it is independent of simulated max-ticks.

EXIT CODES:
    0  scenario emitted PASS
    1  scenario emitted FAIL
    2  no verdict (max ticks exhausted, early app exit, or bad arguments)",
        hz = lunco_core_runtime::DEFAULT_SIMULATION_HZ,
        seed = DEFAULT_SEED,
        readiness_timeout = DEFAULT_READINESS_TIMEOUT_SECS,
    )
}

/// Resolve and validate a Twin-owned verification selection before constructing
/// the application.  The scene runner still executes the authored Rhai
/// observer; this guard proves that the requested qualified SysML case,
/// component ownership, scene/script mapping, and verdict channel agree in
/// the Twin manifest.
fn apply_verification_selection(cli: &mut Cli) -> Result<(), String> {
    let Some(requested) = cli.verification.as_deref() else {
        return Ok(());
    };
    if requested.trim().is_empty() {
        return Err("--verification requires a non-empty qualified SysML name".to_owned());
    }

    let given = Path::new(&cli.scene);
    let absolute = if given.is_absolute() {
        given.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("cannot resolve scene directory: {error}"))?
            .join(given)
    };
    let absolute = absolute
        .canonicalize()
        .map_err(|error| format!("cannot canonicalize scene `{}`: {error}", cli.scene))?;

    let mut candidate = absolute.parent();
    while let Some(root) = candidate {
        if root.join(lunco_twin::MANIFEST_FILENAME).is_file() {
            let mode = lunco_twin::TwinMode::open(root)
                .map_err(|error| format!("cannot open Twin at {}: {error}", root.display()))?;
            let twin = match mode {
                lunco_twin::TwinMode::Twin(twin) | lunco_twin::TwinMode::Folder(twin) => twin,
                lunco_twin::TwinMode::Orphan(_) => {
                    return Err(format!("scene `{}` is not inside a Twin folder", cli.scene));
                }
            };
            let canonical_root = twin
                .root
                .canonicalize()
                .map_err(|error| format!("cannot canonicalize Twin root: {error}"))?;
            let relative = absolute.strip_prefix(&canonical_root).map_err(|_| {
                format!(
                    "scene `{}` is outside Twin root `{}`",
                    cli.scene,
                    canonical_root.display()
                )
            })?;
            let mut structural = twin.verification_registry_errors();
            structural.extend(twin.component_registry_errors());
            if !structural.is_empty() {
                return Err(format!(
                    "Twin verification/component registry is invalid: {}",
                    structural.join("; ")
                ));
            }
            let case = twin.verification_case(requested).ok_or_else(|| {
                format!(
                    "Twin `{}` has no mapping for SysML verification `{requested}`",
                    twin.manifest
                        .as_ref()
                        .map(|manifest| manifest.name.as_str())
                        .unwrap_or("<folder>")
                )
            })?;
            if case.scene != relative {
                return Err(format!(
                    "verification `{requested}` maps to `{}`, not scene `{}`",
                    case.scene.display(),
                    relative.display()
                ));
            }
            if let Some(expected) = case.verdict_channel.as_deref() {
                if let Some(actual) = cli.verdict_channel.as_deref() {
                    if actual != expected {
                        return Err(format!(
                            "verification `{requested}` requires verdict channel `{expected}`, got `{actual}`"
                        ));
                    }
                } else {
                    cli.verdict_channel = Some(expected.to_owned());
                }
            }
            cli.verification_twin_root = Some(canonical_root);
            return Ok(());
        }
        candidate = root.parent();
    }
    Err(format!(
        "--verification requires a Twin manifest enclosing scene `{}`",
        cli.scene
    ))
}

/// Catch the scenario's typed verdict off the shared telemetry bus.
///
/// Test helpers emit a map containing the status, check count, and failure
/// messages. Scenarios with status-only verdicts may emit a status string.
/// Other telemetry events are ignored.
/// Ports the scenario declared it EXPECTS to dangle, via `expect_fault(port)`.
///
/// A fixture scene can be deliberately malformed — `lint_selftest` authors wires that
/// target ports no program declares, because that malformation is the thing the lint
/// policy is being tested against. Without a way to say so, the terminal connection gate reads a
/// fixture exactly like a broken rover.
///
/// This is a two-way assertion, not a mute: an expected fault that never occurs fails the
/// scene too. A fixture that quietly stops being malformed is a broken fixture, and that
/// is precisely the failure a mute would hide.
#[derive(Resource, Default)]
struct ExpectedFaults(std::collections::BTreeSet<String>);

/// Runtime-fault kinds a negative scene explicitly asserts.
#[derive(Resource, Default)]
struct ExpectedRuntimeFaults(std::collections::BTreeSet<String>);

/// Most distinct program faults one run lists; the rest are only counted.
const MAX_SCRIPT_FAULTS: usize = 32;

/// Programs of the scene that did not compile or ended with an error. A document
/// keeps only its newest diagnostics, so the run collects them as they happen.
#[derive(Resource, Default)]
struct ScriptFaults {
    faults: Vec<String>,
    omitted: usize,
}

/// Texts of the program faults a negative scene explicitly asserts.
#[derive(Resource, Default)]
struct ExpectedScriptFaults(std::collections::BTreeSet<String>);

impl ScriptFaults {
    fn record(&mut self, fault: String) {
        if self.faults.contains(&fault) {
            return;
        }
        if self.faults.len() == MAX_SCRIPT_FAULTS {
            self.omitted += 1;
        } else {
            self.faults.push(fault);
        }
    }

    /// What a passing verdict has to answer for: every fault that no declared
    /// text names, and every declared text that no fault has.
    fn problems(&self, expected: &ExpectedScriptFaults) -> Vec<String> {
        let mut problems: Vec<String> = self
            .faults
            .iter()
            .filter(|fault| !expected.0.iter().any(|text| fault.contains(text)))
            .map(|fault| format!("program fault: {fault}"))
            .collect();
        if self.omitted > 0 {
            problems.push(format!("{} more program faults", self.omitted));
        }
        problems.extend(
            expected
                .0
                .iter()
                .filter(|text| !self.faults.iter().any(|fault| fault.contains(*text)))
                .map(|text| {
                    format!(
                        "the scenario declared expect_script_fault(\"{text}\") but no program failed with it"
                    )
                }),
        );
        problems
    }
}

fn capture_script_fault(
    trigger: On<lunco_scripting::scenario::ScenarioFaulted>,
    mut faults: ResMut<ScriptFaults>,
) {
    faults.record(trigger.event().to_string());
}

/// `expect_script_fault(text)` in rhai lands here.
fn catch_expected_script_fault(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    mut expected: ResMut<ExpectedScriptFaults>,
) {
    let evt = trigger.event();
    if evt.name != "EXPECT_SCRIPT_FAULT" {
        return;
    }
    let TelemetryValue::String(text) = &evt.data else {
        return;
    };
    expected.0.insert(text.clone());
}

fn script_fault_problems(world: &World) -> Vec<String> {
    world
        .resource::<ScriptFaults>()
        .problems(world.resource::<ExpectedScriptFaults>())
}

/// Fail a run that would otherwise pass while one of its programs is dead, or
/// while a declared program fault never came.
fn finish_script_faults(app: &App, cli: &Cli, context: &str) -> Option<u8> {
    let problems = script_fault_problems(app.world());
    if problems.is_empty() {
        return None;
    }
    println!("luncosim test FAIL  scene={}  {context}", cli.scene);
    print_details(&problems);
    Some(finish_scene_test(
        app,
        cli,
        1,
        SceneTestProcessStatus::RunnerError,
        Some(problems.join("; ")),
    ))
}

fn print_details(details: &[String]) {
    for detail in details {
        // `test-twin` repeats only lines with this prefix.
        println!("  luncosim test detail: {}", detail.replace('\n', " / "));
    }
}

#[derive(Clone)]
enum SceneLoadTerminalOutcome {
    Completed,
    Failed {
        id: lunco_core::SceneTransitionId,
        error: String,
    },
}

#[derive(Clone)]
struct ExpectedSceneLoadFailure {
    path: String,
    detail_contains: String,
    after_sequence: u64,
    outcome: Option<SceneLoadTerminalOutcome>,
}

/// Test scenarios can remain alive at the process boundary after a scene-load
/// transaction removes their actor, then assert its typed terminal event.
#[derive(Resource, Default, Clone)]
struct ExpectedSceneLoadFailures {
    terminal_sequence: u64,
    expected: Option<ExpectedSceneLoadFailure>,
    invalid: Option<String>,
}

/// `expect_fault(port)` in rhai lands here.
fn catch_expected_fault(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    mut expected: ResMut<ExpectedFaults>,
) {
    let evt = trigger.event();
    if evt.name != "EXPECT_FAULT" {
        return;
    }
    let TelemetryValue::String(port) = &evt.data else {
        return;
    };
    expected.0.insert(port.clone());
}

/// `expect_runtime_fault(kind)` in rhai lands here.
fn catch_expected_runtime_fault(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    mut expected: ResMut<ExpectedRuntimeFaults>,
) {
    let evt = trigger.event();
    if evt.name != "EXPECT_RUNTIME_FAULT" {
        return;
    }
    let TelemetryValue::String(kind) = &evt.data else {
        return;
    };
    expected.0.insert(kind.clone());
}

/// `expect_scene_load_failure(path, detail_contains)` in Rhai declares the
/// exact LoadScene transaction whose failed terminal edge the runner must see.
fn catch_expected_scene_load_failure(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    mut state: ResMut<ExpectedSceneLoadFailures>,
) {
    let event = trigger.event();
    if event.name != "EXPECT_SCENE_LOAD_FAILURE" {
        return;
    }
    if state.expected.is_some() || state.invalid.is_some() {
        state.invalid =
            Some("a scene test declared more than one expected LoadScene failure".into());
        return;
    }
    let TelemetryValue::Map(fields) = &event.data else {
        state.invalid = Some("expected LoadScene failure declaration was not a typed map".into());
        return;
    };
    let (Some(TelemetryValue::String(path)), Some(TelemetryValue::String(detail_contains))) =
        (fields.get("path"), fields.get("detail_contains"))
    else {
        state.invalid = Some(
            "expected LoadScene failure declaration requires string path and detail_contains"
                .into(),
        );
        return;
    };
    if path.trim().is_empty() || detail_contains.trim().is_empty() {
        state.invalid =
            Some("expected LoadScene failure path and detail_contains must be non-empty".into());
        return;
    }
    state.expected = Some(ExpectedSceneLoadFailure {
        path: path.clone(),
        detail_contains: detail_contains.clone(),
        after_sequence: state.terminal_sequence,
        outcome: None,
    });
}

/// Record a terminal LoadScene edge in the stable source vocabulary that Rhai
/// authors and the `scene-load-failed` fault use, never the mount authority.
fn record_scene_load_terminal_outcome(
    state: &mut ExpectedSceneLoadFailures,
    transition: &lunco_core::SceneTransition,
    roots: Option<&lunco_assets_core::TwinRoots>,
    outcome: SceneLoadTerminalOutcome,
) {
    let Some(sequence) = state.terminal_sequence.checked_add(1) else {
        state.invalid = Some("scene transition terminal sequence overflowed".into());
        return;
    };
    state.terminal_sequence = sequence;
    if !matches!(transition, lunco_core::SceneTransition::Load { .. }) {
        return;
    }
    let path =
        lunco_usd_bevy_runtime_core::scene::stable_scene_transition_subject(transition, roots);
    let matches = state
        .expected
        .as_ref()
        .is_some_and(|expected| sequence > expected.after_sequence && path == expected.path);
    if !matches {
        return;
    }
    if state
        .expected
        .as_ref()
        .is_some_and(|expected| expected.outcome.is_some())
    {
        state.invalid = Some(format!(
            "LoadScene `{path}` reached more than one terminal transition edge"
        ));
        return;
    }
    if let Some(expected) = state.expected.as_mut() {
        expected.outcome = Some(outcome);
    }
}

fn capture_scene_load_completed(
    trigger: On<lunco_core::SceneTransitionCompleted>,
    mut state: ResMut<ExpectedSceneLoadFailures>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    record_scene_load_terminal_outcome(
        &mut state,
        &trigger.event().transition,
        roots.as_deref(),
        SceneLoadTerminalOutcome::Completed,
    );
}

fn capture_scene_load_failed(
    trigger: On<lunco_core::SceneTransitionFailed>,
    mut state: ResMut<ExpectedSceneLoadFailures>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    let event = trigger.event();
    let (_, error) = lunco_usd_bevy_runtime_core::scene::stable_scene_transition_failure(
        &event.transition,
        &event.error,
        roots.as_deref(),
    );
    record_scene_load_terminal_outcome(
        &mut state,
        &event.transition,
        roots.as_deref(),
        SceneLoadTerminalOutcome::Failed {
            id: event.id,
            error,
        },
    );
}

fn catch_verdict(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    mut verdict: ResMut<Verdict>,
) {
    if verdict.result.is_some() {
        return; // The first authored verdict is final for this run.
    }
    let evt = trigger.event();
    if let Some(want) = &verdict.want_channel {
        if &evt.name != want {
            return;
        }
    }
    let Some((result, details)) = parse_verdict_payload(&evt.data) else {
        return;
    };
    let name = evt.name.clone();
    let label = match result {
        VerificationVerdict::Pass => "PASS",
        VerificationVerdict::Fail => "FAIL",
        VerificationVerdict::Inconclusive => "INCONCLUSIVE",
        VerificationVerdict::Error => "ERROR",
        VerificationVerdict::Unverified => "UNVERIFIED",
    };
    info!("[luncosim test] verdict received on channel {name}: {label}");
    verdict.result = Some((name, result));
    for detail in details {
        let next_bytes = verdict.failure_detail_bytes.saturating_add(detail.len());
        if verdict.failure_details.len() == MAX_SCENE_TEST_DETAILS
            || next_bytes > MAX_SCENE_TEST_DETAIL_BYTES
        {
            verdict.failure_details_truncated = true;
            verdict.details_truncated = true;
            break;
        }
        verdict.failure_detail_bytes = next_bytes;
        verdict.failure_details.push(detail);
    }
}

fn scene_load_failure_cleanup_problem(
    world: &mut World,
    transition_id: lunco_core::SceneTransitionId,
) -> Option<String> {
    if world
        .get_resource::<lunco_usd_bevy_runtime_core::scene::SceneLoadInFlight>()
        .is_some()
    {
        return Some("the failed scene still has a stage load in flight".into());
    }
    if world
        .get_resource::<lunco_usd_bevy_scene::FailedSceneLoad>()
        .is_some()
    {
        return Some("the failed scene load diagnostic remains after its terminal failure".into());
    }
    let Some(coordinator) = world.get_resource::<lunco_core::SceneTransitionCoordinator>() else {
        return Some("SceneTransitionCoordinator is unavailable after scene failure".into());
    };
    if coordinator.active_id().is_some() {
        return Some("a scene transition remains active after its failure edge".into());
    }
    let Some(mounts) = world.get_resource::<lunco_core::SceneMountState>() else {
        return Some("SceneMountState is unavailable after scene failure".into());
    };
    if mounts.active_root().is_some() {
        return Some("the failed scene still has an active mount root".into());
    }
    let Some(progress) = world.get_resource::<lunco_core_runtime::SimulationProgress>() else {
        return Some("SimulationProgress is unavailable after scene failure".into());
    };
    if progress.contains(lunco_core_runtime::SimulationProgressKey::scene_transition(
        transition_id,
    )) {
        return Some("the failed scene transition still holds simulation admission".into());
    }
    let remaining_prim = {
        let mut query = world.query::<&lunco_usd_bevy_scene::UsdPrimPath>();
        query.iter(world).map(|prim| prim.path.clone()).min()
    };
    remaining_prim.map(|path| format!("rejected scene prim '{path}' remains projected"))
}

/// Finish a scene gate on the runtime owner's terminal fault, including while
/// preparation holds the simulation clock at zero.
fn finish_terminal_runtime_fault(app: &App, cli: &Cli, context: &str) -> Option<u8> {
    let expected_runtime = &app.world().resource::<ExpectedRuntimeFaults>().0;
    let fault = app
        .world()
        .get_resource::<lunco_core::RuntimeFaults>()
        .and_then(|faults| faults.first.as_ref())?;
    if expected_runtime.contains(fault.kind) {
        println!(
            "luncosim test PASS  scene={}  expected terminal runtime fault kind={} subject={}  {context}",
            cli.scene, fault.kind, fault.subject
        );
        return Some(finish_scene_test(
            app,
            cli,
            if cli.verification.is_some() { 2 } else { 0 },
            SceneTestProcessStatus::NoVerdict,
            None,
        ));
    }
    println!("luncosim test FAIL  scene={}  {context}", cli.scene);
    println!(
        "  terminal runtime fault kind={} subject={} detail={}",
        fault.kind, fault.subject, fault.detail
    );
    Some(finish_scene_test(
        app,
        cli,
        1,
        SceneTestProcessStatus::RunnerError,
        Some(format!(
            "Terminal runtime fault kind={} subject={} detail={}",
            fault.kind, fault.subject, fault.detail
        )),
    ))
}

fn finish_scene_test(
    app: &App,
    cli: &Cli,
    mut process_exit_code: u8,
    mut process_status: SceneTestProcessStatus,
    mut runner_diagnostic: Option<String>,
) -> u8 {
    if let Err(error) = signals::write(app.world()).and_then(|()| state_trace::write(app.world())) {
        eprintln!("luncosim test: {error}");
        process_exit_code = 2;
        process_status = SceneTestProcessStatus::RunnerError;
        runner_diagnostic = Some(error);
    }
    match overlaps::report(app.world()) {
        Ok(None) => {}
        Ok(Some(found)) => {
            eprintln!("luncosim test: {found}");
            process_exit_code = process_exit_code.max(1);
            runner_diagnostic.get_or_insert(found);
        }
        Err(error) => {
            eprintln!("luncosim test: {error}");
            process_exit_code = 2;
            process_status = SceneTestProcessStatus::RunnerError;
            runner_diagnostic = Some(error);
        }
    }
    let Some(verification) = cli.verification.as_ref() else {
        return process_exit_code;
    };
    let source_revision_at_start = app
        .world()
        .get_resource::<VerificationSourceRevision>()
        .and_then(|revision| revision.at_start);
    let (source_revision_at_end, source_revision_error) =
        match verification_source_revision(app.world(), cli) {
            Ok(revision) => (revision, None),
            Err(error) => (None, Some(error)),
        };
    let source_problem = source_revision_error
        .map(|error| format!("Could not verify the SysML source revision at run completion: {error}"))
        .or_else(|| match (
            cli.expected_source_revision,
            source_revision_at_start,
            source_revision_at_end,
        ) {
            (Some(expected), Some(start), _) if expected != start => Some(format!(
                "SysML source changed before the run: requested revision {expected}, observed {start}."
            )),
            (_, Some(start), Some(end)) if start != end => Some(format!(
                "SysML source changed during the run: revision {start} at start, revision {end} at completion."
            )),
            (_, Some(_), Some(_)) => None,
            _ => Some("The scene-test process could not bind the run to a ready SysML source revision.".to_owned()),
        });
    if let Some(problem) = source_problem {
        process_exit_code = 1;
        process_status = SceneTestProcessStatus::RunnerError;
        runner_diagnostic = Some(match runner_diagnostic {
            Some(existing) => format!("{existing} {problem}"),
            None => problem,
        });
    }
    let verdict = app.world().resource::<Verdict>();
    let report = SceneTestRunReport {
        schema_version: 2,
        verification: verification.clone(),
        process_exit_code,
        process_status,
        expected_source_revision: cli.expected_source_revision,
        source_revision_at_start,
        source_revision_at_end,
        verdict: verdict.result.as_ref().map(|(_, verdict)| *verdict),
        verdict_channel: verdict.result.as_ref().map(|(channel, _)| channel.clone()),
        evidence: verdict.evidence.clone(),
        non_pass_checks: verdict.non_pass_checks.clone(),
        runner_diagnostic,
        details_truncated: verdict.details_truncated,
    };
    match serde_json::to_string(&report) {
        Ok(encoded) => println!("{SCENE_TEST_REPORT_PREFIX}{encoded}"),
        Err(error) => eprintln!("could not encode structured scene-test report: {error}"),
    }
    process_exit_code
}

#[cfg(feature = "sysml")]
fn verification_source_revision(world: &World, cli: &Cli) -> Result<Option<u64>, String> {
    let Some(root) = cli.verification_twin_root.as_deref() else {
        return Err("the verification Twin root was not resolved".to_owned());
    };
    let workspace = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .ok_or_else(|| "the verification Twin workspace is unavailable".to_owned())?;
    let (twin_id, twin) = workspace
        .twins()
        .find(|(_, twin)| lunco_doc::same_file(&twin.root, root))
        .ok_or_else(|| {
            "the verification Twin is not mounted in the scene-test process".to_owned()
        })?;
    let analyses = world
        .get_resource::<lunco_sysml::TwinSysmlAnalyses>()
        .ok_or_else(|| "SysML analysis is not installed in the scene-test process".to_owned())?;
    let source_identity = lunco_assets_core::logical_twin_source_identity(twin);
    match analyses.state_for_source_identity(&source_identity, twin_id, &twin.root) {
        Some(lunco_sysml::TwinSysmlAnalysisState::Ready(analysis)) => {
            Ok(Some(analysis.source_revision()))
        }
        Some(lunco_sysml::TwinSysmlAnalysisState::Pending) => Ok(None),
        Some(lunco_sysml::TwinSysmlAnalysisState::Failed(errors)) => {
            Err(format!("SysML analysis failed: {}", errors.join("; ")))
        }
        None => Err("SysML analysis is not prepared for this Twin identity".to_owned()),
    }
}

#[cfg(not(feature = "sysml"))]
fn verification_source_revision(_world: &World, _cli: &Cli) -> Result<Option<u64>, String> {
    Err("SysML support is not enabled in the scene-test process".to_owned())
}

/// Whether every Modelica source in the composed scene has reached a terminal
/// compile state. The source marker is included because the `ModelicaModel`
/// component is created only after the async asset has loaded.
fn modelica_sources_terminal(world: &mut World) -> bool {
    let pending = world
        .query_filtered::<(), (With<UsdSourcedCosim>, With<PendingModelicaSource>)>()
        .iter(world)
        .next()
        .is_none();
    if !pending {
        return false;
    }

    let mut q = world.query_filtered::<&ModelicaModel, With<UsdSourcedCosim>>();
    q.iter(world)
        .all(|model| !model.is_compiling && (model.is_compiled || model.last_error.is_some()))
}

fn scene_materialized(world: &mut World) -> bool {
    let load_finished = world
        .get_resource::<lunco_usd_bevy_runtime_core::scene::SceneLoadInFlight>()
        .is_none()
        && world
            .query_filtered::<(), With<lunco_usd_bevy_scene::UsdPrimPath>>()
            .iter(world)
            .next()
            .is_some();
    let all_processed = world
        .query_filtered::<(), (
            With<lunco_usd_bevy_scene::UsdPrimPath>,
            Without<lunco_usd_sim_core::UsdSimProcessed>,
        )>()
        .iter(world)
        .next()
        .is_none();
    let ground_ready = world
        .get_resource::<lunco_usd_sim_core::GroundColliderPending>()
        .is_some_and(|pending| !pending.0);

    load_finished && all_processed && ground_ready && modelica_sources_terminal(world)
}

/// True once every Modelica participant has compiled (or reached a terminal
/// error) and is quiescent at a finite state, and all authored USD joints have
/// crossed both deferred admission stages.
///
/// A terminal Modelica error is not an initialized solver and must keep physics
/// fail-closed in the normal application. The scene-test runner still advances
/// a fixture containing deliberate invalid programs so its scenario can issue
/// the real lint/failure verdict; any non-terminal compile or admission wait
/// continues to block the runner.
fn participants_ready(world: &mut World) -> bool {
    let models_ready = {
        let mut q = world
            .query_filtered::<(&ModelicaModel, Option<&ModelicaVariables>), With<UsdSourcedCosim>>(
            );
        q.iter(world).all(|(model, variables)| {
            model.last_error.is_some()
                || (model.is_compiled
                    && variables.is_some()
                    && !model.is_compiling
                    && !model.is_stepping
                    && (model.paused
                        || (model.current_time.is_finite()
                            && model.current_time >= 0.0
                            && variables.is_some_and(|variables| {
                                !variables.values().is_empty()
                                    && variables.values().values().all(|value| value.is_finite())
                            }))))
        })
    };
    if !models_ready {
        return false;
    }

    let only_terminal_model_failures = only_terminal_model_failures(world);
    if world
        .get_resource::<lunco_readiness::ReadinessState>()
        .is_some_and(|state| {
            (state.world_hold && !only_terminal_model_failures) || !state.held_entities.is_empty()
        })
    {
        return false;
    }

    let mut q_pending = world.query_filtered::<(), Or<(
        With<lunco_usd_avian_contracts::PendingUsdJoint>,
        With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::RevoluteJoint>>,
        With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::PrismaticJoint>>,
        With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::FixedJoint>>,
        With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::SphericalJoint>>,
        With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::DistanceJoint>>,
    )>>();
    q_pending.iter(world).next().is_none()
}

fn only_terminal_model_failures(world: &mut World) -> bool {
    let has_terminal_model_error = {
        let mut q = world.query_filtered::<&ModelicaModel, With<UsdSourcedCosim>>();
        q.iter(world).any(|model| model.last_error.is_some())
    };
    has_terminal_model_error
        && world
            .get_resource::<lunco_readiness::ReadinessRegistry>()
            .is_some_and(|registry| {
                registry
                    .pending()
                    .next()
                    .is_some_and(|first| first.kind == lunco_readiness::kinds::PROGRAM_FAILED)
                    && registry
                        .pending()
                        .all(|item| item.kind == lunco_readiness::kinds::PROGRAM_FAILED)
            })
}

/// Whether the authored physical scene has crossed its deferred admission
/// boundary without consuming a simulation step.
fn physics_admission_ready(world: &mut World) -> bool {
    let readiness_clear = world
        .get_resource::<lunco_readiness::ReadinessState>()
        .is_none_or(|state| !state.world_hold && state.held_entities.is_empty());
    if !readiness_clear && !only_terminal_model_failures(world) {
        return false;
    }

    let mut q_pending = world.query_filtered::<(), (
        Or<(
            With<lunco_usd_avian_contracts::ShouldBeDynamic>,
            With<lunco_core::PhysicsStatePending>,
            With<lunco_usd_avian_contracts::PendingUsdJoint>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::RevoluteJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::PrismaticJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::FixedJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::SphericalJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::DistanceJoint>>,
        )>,
        Without<lunco_physics::PhysicsObjectPaused>,
    )>();
    q_pending.iter(world).next().is_none()
}

/// Explain a bounded readiness failure with the live state that kept the gate
/// closed. A silent no-verdict is not actionable: the scene runner must name
/// the model, terminal error, pause state, and readiness hold that blocked the
/// scenario so the owning subsystem can be fixed.
fn log_participant_readiness_blockers(world: &mut World) {
    let mut models = world.query::<(
        Entity,
        &ModelicaModel,
        Option<&ModelicaVariables>,
        Option<&lunco_cosim_core::SimComponent>,
    )>();
    for (entity, model, variables, component) in models.iter(world) {
        let status = component
            .map(|component| format!("{:?}", component.status))
            .unwrap_or_else(|| "no SimComponent".into());
        warn!(
            "[test] participant blocker entity={entity:?} model={} compiled={} compiling={} paused={} stepping={} current_time={:.6} target_time={:.6} variables={} status={} error={}",
            model.model_name,
            model.is_compiled,
            model.is_compiling,
            model.paused,
            model.is_stepping,
            model.current_time,
            model.target_time,
            variables
                .map(|variables| variables.values().len().to_string())
                .unwrap_or_else(|| "missing".to_owned()),
            status,
            model.last_error.as_deref().unwrap_or("none"),
        );
    }
    if let Some(barrier) = world.get_resource::<lunco_core_runtime::SimulationBarrier>() {
        warn!(
            "[test] simulation barrier held={} active_participants={} shared_clock_participants={} worst_lag_secs={:.6} worst_entity={:?}",
            barrier.held,
            barrier.active_participants,
            barrier.shared_clock_participants,
            barrier.worst_lag_secs,
            barrier.worst_entity,
        );
    }
    if let Some(state) = world.get_resource::<lunco_readiness::ReadinessState>() {
        warn!(
            "[test] readiness blocker world_hold={} held_entities={:?}",
            state.world_hold, state.held_entities
        );
    }
    if let Some(registry) = world.get_resource::<lunco_readiness::ReadinessRegistry>() {
        for item in registry.pending() {
            warn!(
                "[test] readiness pending kind={} subject={:?} label={} elapsed_ticks={} action={:?}",
                item.kind, item.subject, item.label, item.elapsed_ticks, item.action
            );
        }
    }
    let mut pending_joints = world
        .query_filtered::<(Entity, Option<&lunco_usd_bevy_scene::UsdPrimPath>), Or<(
            With<lunco_usd_avian_contracts::PendingUsdJoint>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::RevoluteJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::PrismaticJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::FixedJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::SphericalJoint>>,
            With<lunco_usd_avian_joints::PendingJoint<avian3d::prelude::DistanceJoint>>,
        )>>();
    for (entity, path) in pending_joints.iter(world) {
        warn!(
            "[test] pending joint entity={entity:?} path={}",
            path.map(|path| path.path.as_str())
                .unwrap_or("<no USD path>"),
        );
    }
    let mut pending_usd = world.query_filtered::<
        (Entity, &lunco_usd_avian_contracts::PendingUsdJoint),
        With<lunco_usd_avian_contracts::PendingUsdJoint>,
    >();
    let describe_target = |path: &str| {
        let found = world
            .resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
            .at_path(path)
            .min();
        let Some(entity) = found.map(|entity| world.entity(entity)) else {
            return format!("{path}:<missing>");
        };
        format!(
            "{path}:{:?}(position={},disabled={},shadow_seeded={})",
            entity.id(),
            entity.get::<avian3d::prelude::Position>().is_some(),
            entity
                .get::<avian3d::prelude::RigidBodyDisabled>()
                .is_some(),
            entity
                .get::<lunco_usd_avian_core::BridgeShadow>()
                .is_some_and(|shadow| shadow.is_seeded()),
        )
    };
    for (entity, pending) in pending_usd.iter(world) {
        warn!(
            "[test] unresolved USD joint entity={entity:?} type={} body0={} body1={}",
            pending.joint_type,
            describe_target(&pending.body0_path),
            describe_target(&pending.body1_path),
        );
    }
    let mut pending_admissions = world.query_filtered::<
        (Entity, &lunco_usd_avian_contracts::PendingJointAdmission),
        With<lunco_usd_avian_contracts::PendingJointAdmission>,
    >();
    for (entity, pending) in pending_admissions.iter(world) {
        let describe_body = |body: Entity| {
            format!(
                "{body:?}(rb={:?},island={},disabled={})",
                world.get::<avian3d::prelude::RigidBody>(body),
                world
                    .get::<avian3d::dynamics::solver::islands::BodyIslandNode>(body)
                    .is_some(),
                world
                    .get::<avian3d::prelude::RigidBodyDisabled>(body)
                    .is_some(),
            )
        };
        warn!(
            "[test] joint admission entity={entity:?} body0={} body1={}",
            describe_body(pending.body0),
            describe_body(pending.body1),
        );
    }
}

/// What a test run does about the scene data that nothing is delivering.
#[derive(Debug, PartialEq, Eq)]
enum SceneDatasetAdmission {
    /// Every required dataset is installed, on its way, or still being discovered.
    Wait,
    /// No wait can deliver the data; the reason names each dataset.
    Unavailable(String),
}

/// Decide from the scene's settled requirements. A test run has nobody to
/// answer a download prompt, so data it cannot get ends the run at once. A run that
/// may download gets pinned data as the application does: by itself.
fn scene_dataset_admission(
    requirements: &SceneDatasetRequirements,
    registry: &DatasetRegistry,
    may_download: bool,
) -> SceneDatasetAdmission {
    if requirements.scene.is_none() || !requirements.pending_scopes.is_empty() {
        return SceneDatasetAdmission::Wait;
    }
    let mut unavailable = Vec::new();
    let mut outdated = Vec::new();
    for entry in requirements
        .required()
        .filter_map(|id| registry.entry(id))
        .filter(|entry| !entry.available() && entry.state.needs_request())
    {
        // A run that may ask for the data prepares it again by itself.
        if matches!(entry.state, DatasetState::Missing)
            && !(may_download && entry.spec.is_pinned())
            && let Some(changes) = entry.changed_settings()
        {
            outdated.push(outdated_dataset(entry, &changes));
            continue;
        }
        let reason = match &entry.state {
            DatasetState::Failed(error) => error.as_str(),
            DatasetState::Cancelled => "its download was cancelled",
            _ if !may_download => {
                "it is not on this computer and this run may not download it; \
                 run `luncosim datasets fetch --twin DIR` first, or add --datasets \
                 to allow that"
            }
            _ if !entry.may_start_unasked() => {
                "its download has no checksum, so it must be started by hand"
            }
            _ => continue,
        };
        unavailable.push(format!("'{}' ({}): {reason}", entry.name, entry.id));
    }
    let mut errors = Vec::new();
    if !unavailable.is_empty() {
        errors.push(format!(
            "the scene needs data that is not available: {}",
            unavailable.join("; ")
        ));
    }
    if !outdated.is_empty() {
        errors.push(format!(
            "the scene needs data that was prepared with other settings: {}",
            outdated.join("; ")
        ));
    }
    if errors.is_empty() {
        SceneDatasetAdmission::Wait
    } else {
        SceneDatasetAdmission::Unavailable(errors.join("; "))
    }
}

/// What to tell about data that is on this computer but was prepared with other
/// settings than its manifest declares now.
fn outdated_dataset(entry: &DatasetEntry, changes: &[SettingChange]) -> String {
    let changes = if changes.is_empty() {
        "its recipe or the program that prepares it has changed since".to_owned()
    } else {
        changes
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let command = match &entry.scope {
        DatasetScope::Twin { root, .. } => format!(
            "luncosim datasets fetch --twin \"{}\" --dataset {}",
            root.display(),
            entry.key
        ),
        DatasetScope::Engine => {
            format!("cargo run -p lunco-assets -- process -g {}", entry.group)
        }
    };
    let sources = if entry.inputs_ready() {
        "nothing has to be downloaded, its sources are on this computer"
    } else {
        "its sources are not all on this computer and have to be downloaded"
    };
    // Only a pinned dataset may be prepared without being asked for by hand.
    let allow = if entry.spec.is_pinned() {
        ", or add --datasets to allow that here"
    } else {
        ""
    };
    format!(
        "'{}' ({}): {changes}; run `{command}` to prepare it again{allow} ({sources})",
        entry.name, entry.id
    )
}

/// Fail when the scene needs data that this run cannot get.
fn admit_scene_datasets(app: &App) -> Result<(), String> {
    let world = app.world();
    let (Some(requirements), Some(registry)) = (
        world.get_resource::<SceneDatasetRequirements>(),
        world.get_resource::<DatasetRegistry>(),
    ) else {
        return Ok(());
    };
    let may_download = world.contains_resource::<DatasetProvisioningActive>();
    match scene_dataset_admission(requirements, registry, may_download) {
        SceneDatasetAdmission::Wait => Ok(()),
        SceneDatasetAdmission::Unavailable(error) => Err(error),
    }
}

/// Explain a scene-materialization timeout with the live projection state.
/// The scene gate spans the USD load, structural projection, simulation projection,
/// terrain build, and Modelica source lifecycle; reporting only the final
/// boolean would hide which owner failed to publish its completion marker.
fn log_scene_readiness_blockers(world: &mut World) {
    let load_in_flight = world
        .get_resource::<lunco_usd_bevy_runtime_core::scene::SceneLoadInFlight>()
        .is_some();
    let ground_pending = world
        .get_resource::<lunco_usd_sim_core::GroundColliderPending>()
        .is_some_and(|pending| pending.0);
    let mut prims = world.query::<(
        &lunco_usd_bevy_scene::UsdPrimPath,
        Has<lunco_usd_bevy_scene::UsdSceneProjected>,
        Has<lunco_usd_sim_core::UsdSimProcessed>,
    )>();
    let mut prim_count = 0usize;
    let mut visual_count = 0usize;
    let mut unprocessed = Vec::new();
    for (path, visual_synced, sim_processed) in prims.iter(world) {
        prim_count += 1;
        visual_count += usize::from(visual_synced);
        if !sim_processed && unprocessed.len() < 32 {
            unprocessed.push(format!("{} (visual_synced={visual_synced})", path.path));
        }
    }
    let terrain_requests = world
        .query_filtered::<(), With<lunco_terrain_surface::DemTerrainRequest>>()
        .iter(world)
        .count();
    warn!(
        "[test] scene blocker load_in_flight={} prims={} visual_synced={} unprocessed_sample={:?} ground_pending={} terrain_requests={}",
        load_in_flight, prim_count, visual_count, unprocessed, ground_pending, terrain_requests,
    );
    let pending_sources: Vec<_> = world
        .query::<(
            Entity,
            &PendingModelicaSource,
            Option<&lunco_usd_bevy_scene::UsdPrimPath>,
        )>()
        .iter(world)
        .take(32)
        .map(|(entity, source, path)| {
            format!(
                "{entity:?} path={:?} source={}",
                path.map(|path| path.path.as_str()),
                source.asset_path
            )
        })
        .collect();
    let models: Vec<_> = world
        .query_filtered::<(Entity, &ModelicaModel), With<UsdSourcedCosim>>()
        .iter(world)
        .take(32)
        .map(|(entity, model)| {
            format!(
                "{entity:?} compiled={} compiling={} stepping={} error={:?}",
                model.is_compiled, model.is_compiling, model.is_stepping, model.last_error
            )
        })
        .collect();
    warn!(
        "[test] Modelica materialization blockers pending_sources={pending_sources:?} models={models:?}"
    );
}

fn hold_scenarios_closed(app: &mut App) -> Result<(), &'static str> {
    let Some(mut gate) = app
        .world_mut()
        .get_resource_mut::<lunco_scripting::scenario::ScenarioExecutionGate>()
    else {
        return Err("ScenarioExecutionGate resource is not installed");
    };
    gate.enabled = false;
    let Some(mut arm) = app
        .world_mut()
        .get_resource_mut::<lunco_scripting::scenario::ScenarioReadinessArm>()
    else {
        return Err("ScenarioReadinessArm resource is not installed");
    };
    arm.0 = false;
    Ok(())
}

fn arm_scenarios_after_startup(app: &mut App) -> Result<(), &'static str> {
    let Some(mut arm) = app
        .world_mut()
        .get_resource_mut::<lunco_scripting::scenario::ScenarioReadinessArm>()
    else {
        return Err("ScenarioReadinessArm resource is not installed");
    };
    arm.0 = true;
    Ok(())
}

fn dirty_authored_scene_document(world: &World) -> Option<String> {
    let registry = world.get_resource::<lunco_doc_bevy::DocumentRegistry<UsdDocument>>()?;
    registry.ids().find_map(|doc| {
        let host = registry.host(doc)?;
        let document = host.document();
        if !document.is_dirty() {
            return None;
        }
        let origin = document.origin().canonical_path()?;
        Some(format!(
            "doc={} origin={} generation={} base_revision={} runtime_revision={}",
            doc.raw(),
            origin.display(),
            host.generation(),
            document.base_revision(),
            document.runtime_revision(),
        ))
    })
}

/// Run the production authored-scene command and return its process exit code.
pub fn run() -> u8 {
    if std::env::args().nth(1).as_deref() == Some("test-twin") {
        return twin_suite::run();
    }
    if std::env::args().any(|argument| argument == "--list") {
        return list_scene_tests();
    }

    // Every production scene-test process is throwaway by design. Mark this
    // before app construction so runtime persistence owners cannot restore or
    // write a developer's Twin overlay during the run.
    lunco_twin::request_isolated_run();

    // BEFORE the `App` exists, because building it registers settings sections and
    // that is what loads (and installs the flush for) `settings.json`.
    //
    // A harness must not write the developer's real settings. `is_test_binary()`
    // cannot see this one — a `[[bin]]` lands next to the real app, not in
    // `deps/` — so it says so out loud. The scene-test cadence override must not
    // persist into the developer's later *luncosim* runs, where the normal
    // cadence policy owns the frame cost.
    #[cfg(feature = "ui")]
    lunco_settings::use_ephemeral_settings();

    let mut cli = match parse_args() {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    if let Err(error) = apply_verification_selection(&mut cli) {
        eprintln!("verification selection failed: {error}");
        return 2;
    }
    if let Ok(scene) = std::path::absolute(&cli.scene) {
        twin_suite::print_overrides(&scene);
    }
    let determinism_reference = match cli.determinism_reference.as_deref() {
        Some(path) => match load_determinism_reference(path) {
            Ok(reference) => Some(reference),
            Err(error) => {
                eprintln!("determinism reference failed: {error}");
                return 2;
            }
        },
        None => None,
    };

    let dt = Duration::from_secs_f64(1.0 / cli.tick_hz);

    // The app the GUI and the headless server run, assembled exactly as
    // `lunco_luncosim_runtime::build_headless_app_with_scene` does it — asset sources first
    // (they MUST precede `AssetPlugin`, which snapshots the source registry), then
    // the engine plugin group, then `LunCoSimHeadlessPlugin` from the
    // simulation composition package.
    //
    // The core builder receives the compute-pool override at plugin-group build
    // time, keeping scene tests on the same production composition as the server.
    let mut app = match lunco_luncosim_runtime::build_headless_app_with_scene(
        (cli.threads > 0).then_some(cli.threads),
        Some(cli.scene.clone()),
    ) {
        Ok(app) => app,
        Err(error) => {
            eprintln!("scene-test startup failed: {error}");
            return 2;
        }
    };
    if cli.datasets {
        // Without the feature, `parse_args` refuses the flag.
        #[cfg(feature = "datasets")]
        lunco_luncosim_runtime::install_dataset_provisioning(&mut app);
    }
    app.add_plugins(LunCoSimHeadlessPlugin::default());
    if let Err(error) = install_scene_test_queries(&mut app, &cli, determinism_reference) {
        eprintln!("scene-test query setup failed: {error}");
        return 2;
    }
    // The component runner has already resolved the manifest-selected scene.
    // Re-assert that resolved value at the application boundary immediately
    // before startup schedules are built. This keeps the runner independent of
    // process argv and makes the scene hand-off explicit for every test mode.
    app.insert_resource(lunco_luncosim_services::ScenePath(Some(cli.scene.clone())));

    // The production composition owns the physics quantum and admission.
    // This driver supplies only manual wall-clock input; the retained fixed
    // accumulator decides how many ticks run, as it does in the GUI. Safety
    // bounds below count completed SimTicks independently of update cadence.
    // THE determinism knob: the clock stops reading the wall (see module docs).
    // With `--jitter` this resource is re-set before each update; it is still
    // `ManualDuration`, so the wall clock never enters the run either way.
    app.insert_resource(TimeUpdateStrategy::ManualDuration(dt));
    app.insert_resource(Verdict {
        result: None,
        failure_details: Vec::new(),
        failure_detail_bytes: 0,
        failure_details_truncated: false,
        want_channel: cli.verdict_channel.clone(),
        verification: cli.verification.clone(),
        evidence: Vec::new(),
        non_pass_checks: Vec::new(),
        evidence_bytes: 0,
        non_pass_check_bytes: 0,
        details_truncated: false,
    });
    app.init_resource::<VerificationSourceRevision>();
    if let Some(request) = cli.signals.clone() {
        signals::install(&mut app, request);
    }
    if let Some(request) = cli.overlaps.clone() {
        overlaps::install(&mut app, request);
    }
    if let Some(output) = cli.state_trace.clone() {
        state_trace::install(&mut app, output);
    }
    app.add_observer(catch_verdict);
    app.add_observer(capture_scene_test_evidence);
    app.init_resource::<ExpectedFaults>();
    app.add_observer(catch_expected_fault);
    app.init_resource::<ExpectedRuntimeFaults>();
    app.add_observer(catch_expected_runtime_fault);
    app.init_resource::<ScriptFaults>();
    app.add_observer(capture_script_fault);
    app.init_resource::<ExpectedScriptFaults>();
    app.add_observer(catch_expected_script_fault);
    app.init_resource::<ExpectedSceneLoadFailures>();
    app.add_observer(catch_expected_scene_load_failure);
    app.add_observer(capture_scene_load_completed);
    app.add_observer(capture_scene_load_failed);
    let (feed, link) = lunco_luncosim_runtime::presentation_channel();
    lunco_luncosim_runtime::install_presentation_feed(&mut app, feed);

    app.finish();
    app.cleanup();
    if let Some(seed) = cli.entity_seed {
        state_trace::shuffle_entity_numbers(app.world_mut(), seed);
    }

    // The presentation World runs on its own thread at the manual update
    // cadence in wall-clock time, fed by the simulation through the
    // presentation channel. The simulation never waits for it. It is built
    // after the simulation App, which owns the logger and the task pools,
    // and is stopped and joined before the simulation App drops.
    let _presentation = match lunco_luncosim_runtime::PresentationThread::spawn(
        link,
        dt,
        app.world()
            .resource::<lunco_assets_core::TwinRoots>()
            .clone(),
    ) {
        Ok(presentation) => presentation,
        Err(error) => {
            eprintln!("scene-test presentation World startup failed: {error}");
            return 2;
        }
    };

    if let Err(error) = hold_scenarios_closed(&mut app) {
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error.to_owned()),
        );
    }
    let Some(mut settings) = app
        .world_mut()
        .get_resource_mut::<lunco_readiness::ReadinessSettings>()
    else {
        let error = "ReadinessSettings resource is not installed";
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error.to_owned()),
        );
    };
    // Negative Modelica fixtures still reach the production Rhai linter; active
    // compilation and physical admission remain required before the verdict.
    settings.ignore_failed_models = true;

    // Materialization, physical admission, and solver compilation are
    // preparation and must not consume simulation time.
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
    let readiness_started = Instant::now();
    let load_waits = {
        let mut waits = 0u32;
        let mut signals_checked = cli.signals.is_none();
        while readiness_started.elapsed() < cli.readiness_timeout {
            if let Err(error) = hold_scenarios_closed(&mut app) {
                eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
                return finish_scene_test(
                    &app,
                    &cli,
                    2,
                    SceneTestProcessStatus::RunnerError,
                    Some(error.to_owned()),
                );
            }
            app.update();
            if let Some(result) =
                finish_terminal_runtime_fault(&app, &cli, "during scene preparation")
            {
                return result;
            }
            if let Err(error) = admit_scene_datasets(&app) {
                println!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
                return finish_scene_test(
                    &app,
                    &cli,
                    2,
                    SceneTestProcessStatus::RunnerError,
                    Some(error),
                );
            }
            if !signals_checked && let Some(check) = signals::check_stage(app.world()) {
                signals_checked = true;
                if let Some(error) = check.refused {
                    let error = format!("cannot record signal {error}");
                    eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
                    return finish_scene_test(
                        &app,
                        &cli,
                        2,
                        SceneTestProcessStatus::RunnerError,
                        Some(error),
                    );
                }
            }
            waits += 1;
            std::thread::yield_now();
            if scene_materialized(app.world_mut()) || app.should_exit().is_some() {
                break;
            }
        }
        waits
    };
    let scene_ready = scene_materialized(app.world_mut());
    println!(
        "[test] scene-readiness freeze held {load_waits} updates ({:.1}s wall)",
        readiness_started.elapsed().as_secs_f64()
    );
    if !scene_ready {
        log_scene_readiness_blockers(app.world_mut());
        println!(
            "luncosim test NO-VERDICT  scene={}  — scene materialization did not complete \
             within the {:.1}s timeout",
            cli.scene,
            cli.readiness_timeout.as_secs_f64()
        );
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(format!(
                "Scene materialization did not complete within the {:.1}s timeout.",
                cli.readiness_timeout.as_secs_f64()
            )),
        );
    }
    let startup_tick = app.world().resource::<lunco_core_runtime::SimTick>().0;
    let fixed = app.world().resource::<Time<Fixed>>();
    let fixed_elapsed = fixed.elapsed();
    let fixed_overstep = fixed.overstep();
    if startup_tick != 0 || !fixed_elapsed.is_zero() || !fixed_overstep.is_zero() {
        let error = format!(
            "fixed simulation advanced before scene materialization completed (SimTick={startup_tick}, fixed_elapsed={fixed_elapsed:?}, fixed_overstep={fixed_overstep:?})"
        );
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error),
        );
    }
    let admission_waits = {
        let mut waits = 0u32;
        while readiness_started.elapsed() < cli.readiness_timeout {
            if physics_admission_ready(app.world_mut()) {
                break;
            }
            if let Err(error) = hold_scenarios_closed(&mut app) {
                eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
                return finish_scene_test(
                    &app,
                    &cli,
                    2,
                    SceneTestProcessStatus::RunnerError,
                    Some(error.to_owned()),
                );
            }
            app.update();
            if let Some(result) =
                finish_terminal_runtime_fault(&app, &cli, "during scene preparation")
            {
                return result;
            }
            waits += 1;
            std::thread::yield_now();
            if app.should_exit().is_some() {
                break;
            }
        }
        waits
    };
    let admission_is_ready = physics_admission_ready(app.world_mut());
    println!(
        "[test] physics admission settled in {admission_waits} zero-duration updates ({:.1}s wall)",
        readiness_started.elapsed().as_secs_f64()
    );
    if !admission_is_ready {
        log_participant_readiness_blockers(app.world_mut());
        println!(
            "luncosim test NO-VERDICT  scene={}  — physics admission did not complete \
             before the {:.1}s readiness timeout",
            cli.scene,
            cli.readiness_timeout.as_secs_f64()
        );
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(format!(
                "Physics admission did not complete before the {:.1}s readiness timeout.",
                cli.readiness_timeout.as_secs_f64()
            )),
        );
    }

    // Compilation publishes the solver's initialized t=0 state. That is the
    // admission fact required before start; the first live Modelica exchange
    // belongs to the same first fixed tick as physics and scenario behavior.
    let participant_waits = {
        let mut waits = 0u32;
        while readiness_started.elapsed() < cli.readiness_timeout {
            let verification_source_ready = cli.verification.is_none()
                || matches!(verification_source_revision(app.world(), &cli), Ok(Some(_)));
            if participants_ready(app.world_mut()) && verification_source_ready {
                break;
            }
            if let Err(error) = hold_scenarios_closed(&mut app) {
                eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
                return finish_scene_test(
                    &app,
                    &cli,
                    2,
                    SceneTestProcessStatus::RunnerError,
                    Some(error.to_owned()),
                );
            }
            app.update();
            if let Some(result) =
                finish_terminal_runtime_fault(&app, &cli, "during scene preparation")
            {
                return result;
            }
            waits += 1;
            std::thread::yield_now();
            if app.should_exit().is_some() {
                break;
            }
        }
        waits
    };
    let participants_are_ready = participants_ready(app.world_mut());
    let verification_source_ready = cli.verification.is_none()
        || matches!(verification_source_revision(app.world(), &cli), Ok(Some(_)));
    println!(
        "[test] participant preparation settled in {participant_waits} zero-duration updates after {load_waits} load and {admission_waits} physics-admission updates ({:.1}s wall)",
        readiness_started.elapsed().as_secs_f64()
    );
    if !participants_are_ready {
        log_participant_readiness_blockers(app.world_mut());
        println!(
            "luncosim test NO-VERDICT  scene={}  — participant readiness did not complete \
             before the {:.1}s readiness timeout",
            cli.scene,
            cli.readiness_timeout.as_secs_f64()
        );
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(format!(
                "Participant readiness did not complete within the {:.1}s readiness timeout.",
                cli.readiness_timeout.as_secs_f64()
            )),
        );
    }
    if !verification_source_ready {
        let diagnostic = match verification_source_revision(app.world(), &cli) {
            Ok(None) => format!(
                "SysML analysis did not become ready within the {:.1}s readiness timeout.",
                cli.readiness_timeout.as_secs_f64()
            ),
            Err(error) => error,
            Ok(Some(_)) => unreachable!("verification readiness changed without an update"),
        };
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(diagnostic),
        );
    }

    // Readiness can settle after the startup frame's transport projection.
    lunco_time::project_time_transport(app.world_mut());

    let startup_tick = app.world().resource::<lunco_core_runtime::SimTick>().0;
    let fixed = app.world().resource::<Time<Fixed>>();
    if startup_tick != 0 || !fixed.elapsed().is_zero() || !fixed.overstep().is_zero() {
        let error = format!(
            "simulation clocks advanced before scenario admission (SimTick={startup_tick}, fixed_elapsed={:?}, fixed_overstep={:?})",
            fixed.elapsed(),
            fixed.overstep(),
        );
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error),
        );
    }

    if let Some(dirty) = dirty_authored_scene_document(app.world()) {
        println!(
            "luncosim test FAIL scene={} — authored document was dirty before scenario start: {dirty}",
            cli.scene
        );
        return finish_scene_test(
            &app,
            &cli,
            1,
            SceneTestProcessStatus::RunnerError,
            Some(format!(
                "Authored document was dirty before scenario start: {dirty}"
            )),
        );
    }

    if cli.verification.is_some() {
        let observed = match verification_source_revision(app.world(), &cli) {
            Ok(Some(revision)) => revision,
            Ok(None) => {
                return finish_scene_test(
                    &app,
                    &cli,
                    2,
                    SceneTestProcessStatus::RunnerError,
                    Some(
                        "SysML analysis was not ready when verification was about to start."
                            .to_owned(),
                    ),
                );
            }
            Err(error) => {
                return finish_scene_test(
                    &app,
                    &cli,
                    2,
                    SceneTestProcessStatus::RunnerError,
                    Some(error),
                );
            }
        };
        app.world_mut()
            .resource_mut::<VerificationSourceRevision>()
            .at_start = Some(observed);
        if let Some(expected) = cli.expected_source_revision
            && expected != observed
        {
            return finish_scene_test(
                &app,
                &cli,
                2,
                SceneTestProcessStatus::RunnerError,
                Some(format!(
                    "SysML source changed before the run: requested revision {expected}, observed {observed}."
                )),
            );
        }
    }

    if let Some(error) = signals::missing_signal(app.world()) {
        let error = format!("cannot record signal {error}");
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error),
        );
    }

    // The scene and every simulation-required participant are ready. Apply the
    // readiness arm and let the scripting owner open its lifecycle gate on the
    // next production readiness pass.
    if let Err(error) = arm_scenarios_after_startup(&mut app) {
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error.to_owned()),
        );
    }
    // Apply the exact celestial test cadence and admit the same manual fixed
    // step used by the production scene-test loop.
    app.insert_resource(lunco_celestial_spatial::cadence::CelestialCadenceSettings::EXACT);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(dt));
    // Scene-test preparation leaves the shared clock at zero. Count the
    // authored horizon against global SimTick so startup cannot be normalized
    // away by a relative baseline.
    let armed_tick = app.world().resource::<lunco_core_runtime::SimTick>().0;
    if armed_tick != 0 {
        let error =
            format!("scenario gate armed at SimTick={armed_tick}, expected global SimTick=0");
        eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
        return finish_scene_test(
            &app,
            &cli,
            2,
            SceneTestProcessStatus::RunnerError,
            Some(error),
        );
    }
    let mut ticks = 0u64;
    let mut updates = 0u64;
    let mut early_exit = false;
    let mut sim_seconds = 0.0f64;
    let mut rng = Xorshift64Star::new(cli.seed);
    // A coupled Modelica step is asynchronous by design. Give it bounded
    // update iterations to release the barrier, while keeping `max_ticks` a
    // true fixed-step horizon. This avoids a false NO-VERDICT at the exact
    // moment the final step request is dispatched.
    let max_updates = cli.max_ticks.saturating_mul(32).max(cli.max_ticks).max(1);
    while ticks < cli.max_ticks && updates < max_updates {
        // jitter == 0 short-circuits to `dt` bit-for-bit and never advances the
        // PRNG, so the default path is byte-identical to the pre-jitter runner.
        let step = rng.next_dt(dt, cli.jitter);
        if cli.jitter > 0.0 {
            app.insert_resource(TimeUpdateStrategy::ManualDuration(step));
        }
        app.update();
        updates += 1;
        let sim_tick = app.world().resource::<lunco_core_runtime::SimTick>().0;
        if sim_tick < ticks {
            let error = format!(
                "SimTick moved backwards during the scene test: previous={ticks}, current={sim_tick}"
            );
            eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
            return finish_scene_test(
                &app,
                &cli,
                2,
                SceneTestProcessStatus::RunnerError,
                Some(error),
            );
        }
        ticks = sim_tick;
        let fixed = app.world().resource::<Time<Fixed>>();
        let expected_fixed_elapsed = app
            .world()
            .resource::<lunco_core_runtime::SimulationTimeline>()
            .rates()
            .fixed_elapsed(sim_tick)
            .as_nanos();
        if fixed.elapsed().as_nanos() != expected_fixed_elapsed {
            let world = app.world();
            let virtual_time = world.resource::<Time<Virtual>>();
            let blockers = world
                .get_resource::<lunco_core_runtime::SimulationProgress>()
                .map(|progress| {
                    progress
                        .blockers()
                        .map(|blocker| (blocker.key, blocker.reason.as_str()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let barrier_held = world
                .get_resource::<lunco_core_runtime::SimulationBarrier>()
                .is_some_and(|barrier| barrier.held);
            let scene_time_phase = world
                .get_resource::<lunco_time::SceneTimeState>()
                .map(|state| state.phase);
            let transport = world.get_resource::<lunco_time::TimeTransport>();
            let scenario_gate =
                world.get_resource::<lunco_scripting::scenario::ScenarioExecutionGate>();
            let error = format!(
                "fixed-cycle clocks diverged at SimTick={sim_tick}: Time<Fixed>::elapsed()={:?}, expected {:?}; Time<Virtual>(paused={}, delta={:?}); transport={transport:?}; progress={blockers:?}; barrier_held={barrier_held}; scene_time_phase={scene_time_phase:?}; scenario_gate={scenario_gate:?}",
                fixed.elapsed(),
                expected_fixed_elapsed,
                virtual_time.is_paused(),
                virtual_time.delta()
            );
            eprintln!("luncosim test NO-VERDICT  scene={}  — {error}", cli.scene);
            return finish_scene_test(
                &app,
                &cli,
                2,
                SceneTestProcessStatus::RunnerError,
                Some(error),
            );
        }
        sim_seconds = fixed.elapsed_secs_f64();

        // Let an in-flight Modelica worker make progress before the next
        // zero-delta barrier update. This is a scheduling yield only; no wall
        // duration enters either clock or the authored physics state.
        if app
            .world()
            .get_resource::<lunco_core_runtime::SimulationBarrier>()
            .is_some_and(|barrier| barrier.held)
        {
            std::thread::yield_now();
        }

        // A terminal fault holds simulation time, so further tick-driven
        // verdicts cannot arrive. Stop at that boundary; the result owner below
        // distinguishes declared negative fixtures from unexpected failures.
        if app
            .world()
            .get_resource::<lunco_core::RuntimeFaults>()
            .is_some_and(|faults| faults.active())
        {
            break;
        }

        #[cfg(feature = "ui")]
        if ticks == 10 {
            if let Some(ref target_prim) = cli.select_prim {
                use lunco_luncosim_edit_ui::selection::{Selected, compute_selection_aabb};

                let target_ent = app
                    .world()
                    .resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
                    .at_path(target_prim)
                    .min();

                if let Some(e) = target_ent {
                    app.world_mut().entity_mut(e).insert(Selected);
                    let Some(body_transform) = app.world().get::<GlobalTransform>(e).copied()
                    else {
                        warn!(
                            "[selection-aabb] Prim '{target_prim}' ({e:?}) has no body transform"
                        );
                        continue;
                    };
                    let mut state_aabb =
                        app.world_mut()
                            .query_filtered::<(&GlobalTransform, &bevy::camera::primitives::Aabb), (
                                With<Mesh3d>,
                                Without<lunco_core::programs::ProgramDriverId>,
                                Without<lunco_core::NoSelectionBounds>,
                            )>();
                    let mut state_children = app.world_mut().query::<&Children>();
                    let mut state_skip = app.world_mut().query_filtered::<(), Or<(
                        With<big_space::prelude::Grid>,
                        With<big_space::prelude::CellCoord>,
                        With<lunco_core::programs::ProgramDriverId>,
                        With<lunco_core::NoSelectionBounds>,
                    )>>();
                    let mut queue = Vec::new();
                    if let Some((min, max)) = compute_selection_aabb(
                        e,
                        &body_transform,
                        &state_aabb.query(app.world()),
                        &state_children.query(app.world()),
                        &state_skip.query(app.world()),
                        &mut queue,
                    ) {
                        let size = max - min;
                        let center = (min + max) * 0.5;
                        info!(
                            "[selection-aabb] Prim '{target_prim}' ({e:?}) bounds: min={min} max={max} center={center} size={size} max_extent={:.3}m",
                            size.max_element()
                        );
                    } else {
                        warn!("[selection-aabb] Prim '{target_prim}' ({e:?}) has no mesh AABB");
                    }
                } else {
                    warn!("[selection-aabb] Target prim '{target_prim}' not found in stage");
                }
            }
        }
        let scene_load_expectation = app.world().resource::<ExpectedSceneLoadFailures>();
        if scene_load_expectation.invalid.is_some()
            || scene_load_expectation
                .expected
                .as_ref()
                .is_some_and(|expected| expected.outcome.is_some())
        {
            break;
        }
        if let Some((_, verdict)) = app.world().resource::<Verdict>().result.as_ref()
            && (*verdict != VerificationVerdict::Pass || scene_load_expectation.expected.is_none())
        {
            break;
        }
        // Something asked the app to quit before a verdict — e.g.
        // `startup_scene_failguard` firing because `--scene` never loaded. That
        // is a failure to produce a verdict, not a pass.
        if app.should_exit().is_some() {
            early_exit = true;
            break;
        }
    }

    // The run CONFIGURATION, on the same line as the result. A green line that
    // does not say which threads×jitter profile produced it cannot be
    // attributed, and an unattributable result is not evidence of anything.
    let threads_desc = if cli.threads == 0 {
        "default".to_string()
    } else {
        cli.threads.to_string()
    };
    let cfg = format!(
        "threads={threads_desc}  jitter={:.3}  seed={}  tick_hz={:.4}",
        cli.jitter, cli.seed, cli.tick_hz
    );

    let expected_runtime = app.world().resource::<ExpectedRuntimeFaults>().0.clone();
    let declared_scene_fault = app
        .world()
        .resource::<ExpectedSceneLoadFailures>()
        .expected
        .as_ref()
        .is_some_and(|expected| {
            // The fault carries the stable source form of the transition error,
            // so both sides are matched against the declared detail.
            matches!(&expected.outcome, Some(SceneLoadTerminalOutcome::Failed { error, .. })
                if error.contains(&expected.detail_contains)
                    && app.world().resource::<lunco_core::RuntimeFaults>().first.as_ref()
                        .is_some_and(|fault| fault.kind == "scene-load-failed"
                            && fault.subject == expected.path
                            && fault.detail.contains(&expected.detail_contains)))
        });
    let context = format!("ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}");
    let runtime_fault = app
        .world()
        .get_resource::<lunco_core::RuntimeFaults>()
        .and_then(|faults| faults.first.as_ref());
    let would_pass = match runtime_fault {
        Some(fault) => declared_scene_fault || expected_runtime.contains(fault.kind),
        None => matches!(
            app.world().resource::<Verdict>().result,
            Some((_, VerificationVerdict::Pass))
        ),
    };
    if would_pass {
        if let Some(result) = finish_script_faults(&app, &cli, &context) {
            return result;
        }
    }
    if !declared_scene_fault {
        if let Some(result) = finish_terminal_runtime_fault(&app, &cli, &context) {
            return result;
        }
    }

    if !expected_runtime.is_empty() {
        println!(
            "luncosim test FAIL  scene={}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
            cli.scene
        );
        println!(
            "  the scenario declared expect_runtime_fault({}) but no terminal runtime fault was raised",
            expected_runtime
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
        return finish_scene_test(
            &app,
            &cli,
            1,
            SceneTestProcessStatus::RunnerError,
            Some(format!(
                "The scenario declared expect_runtime_fault({}) but no terminal runtime fault was raised.",
                expected_runtime
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        );
    }

    // The owner retains terminal input rejections until a successful commit
    // or endpoint retirement. A scene verdict must account for those failures,
    // including ones that followed a previously successful exchange.
    let expected = app.world().resource::<ExpectedFaults>().0.clone();
    let faults: Vec<(String, String)> = app
        .world()
        .get_resource::<lunco_cosim_core::CosimDiagnostics>()
        .map(|d| {
            let mut v: Vec<(String, String)> = d
                .fault_entries()
                .map(|b| {
                    (
                        b.port.to_string(),
                        format!("`{}` on {:?}", b.port, b.entity),
                    )
                })
                .collect();
            // A HashMap has no order and the gate's output is compared between runs.
            v.sort();
            v
        })
        .unwrap_or_default();

    let broken: Vec<String> = faults
        .iter()
        // A self-coupled plant (Avian state → Modelica → Avian force) is a
        // valid explicit causal co-simulation topology, not a missing-port
        // fault. Causal exchange is handled by the fixed-step master; acausal
        // equations belong to a backend island.
        .filter(|(port, _)| !expected.contains(port))
        .map(|(_, label)| label.clone())
        .collect();
    // …and a declared fault that never happened fails it too: the fixture stopped
    // reproducing the defect it exists to reproduce.
    let missing: Vec<String> = expected
        .iter()
        .filter(|port| !faults.iter().any(|(p, _)| &p == port))
        .cloned()
        .collect();
    if !missing.is_empty() {
        println!(
            "luncosim test FAIL  scene={}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
            cli.scene
        );
        println!(
            "  the scenario declared expect_fault({}) but no such connection ever \
             dangled — the fixture is no longer reproducing what it asserts",
            missing.join(", ")
        );
        return finish_scene_test(
            &app,
            &cli,
            1,
            SceneTestProcessStatus::RunnerError,
            Some(format!(
                "The scenario declared expect_fault({}) but no such connection ever dangled.",
                missing.join(", ")
            )),
        );
    }

    let scene_load_expectation = app.world().resource::<ExpectedSceneLoadFailures>().clone();
    if let Some(error) = scene_load_expectation.invalid {
        println!(
            "luncosim test FAIL  scene={}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
            cli.scene
        );
        println!("  invalid scene-load expectation: {error}");
        return finish_scene_test(
            &app,
            &cli,
            1,
            SceneTestProcessStatus::RunnerError,
            Some(format!("Invalid scene-load expectation: {error}")),
        );
    }
    if let Some(expected) = scene_load_expectation.expected {
        let terminal = match expected.outcome.as_ref() {
            Some(SceneLoadTerminalOutcome::Failed { id, error }) => {
                if error.contains(&expected.detail_contains) {
                    Ok((*id, error.as_str()))
                } else {
                    Err(format!(
                        "LoadScene '{}' failed with unexpected detail: {error}",
                        expected.path
                    ))
                }
            }
            Some(SceneLoadTerminalOutcome::Completed) => Err(format!(
                "LoadScene '{}' completed, but the Rhai test expected it to fail",
                expected.path
            )),
            None => Err(format!(
                "LoadScene '{}' did not reach a terminal transition edge",
                expected.path
            )),
        };
        let terminal = terminal.and_then(|(id, detail)| {
            scene_load_failure_cleanup_problem(app.world_mut(), id).map_or(Ok((id, detail)), Err)
        });
        let verdict = app.world().resource::<Verdict>().result.clone();
        let authored_channel = match verdict {
            Some((channel, VerificationVerdict::Pass)) => Some(channel),
            Some((channel, result)) => {
                let details = app.world().resource::<Verdict>().failure_details.join("; ");
                let message = format!(
                    "the scene reported {result:?} on {channel} before the expected scene-load failure{}",
                    if details.is_empty() {
                        String::new()
                    } else {
                        format!(": {details}")
                    }
                );
                println!(
                    "luncosim test FAIL  scene={}  channel={channel}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                    cli.scene
                );
                println!("  {message}");
                return finish_scene_test(
                    &app,
                    &cli,
                    1,
                    SceneTestProcessStatus::RunnerError,
                    Some(message),
                );
            }
            None => None,
        };
        let Some(channel) = authored_channel else {
            let message = "no authored Rhai PASS verdict preceded the expected scene-load failure";
            println!(
                "luncosim test FAIL  scene={}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                cli.scene
            );
            println!("  {message}");
            return finish_scene_test(
                &app,
                &cli,
                1,
                SceneTestProcessStatus::RunnerError,
                Some(message.to_owned()),
            );
        };
        match terminal {
            Ok((id, detail)) => {
                println!(
                    "luncosim test PASS  scene={}  channel={channel}  expected scene-load failure path={} transition={} detail={}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                    cli.scene,
                    expected.path,
                    id.get(),
                    detail
                );
                return finish_scene_test(
                    &app,
                    &cli,
                    if cli.verification.is_some() { 2 } else { 0 },
                    SceneTestProcessStatus::VerdictProduced,
                    None,
                );
            }
            Err(error) => {
                println!(
                    "luncosim test FAIL  scene={}  channel={channel}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                    cli.scene
                );
                println!("  {error}");
                return finish_scene_test(
                    &app,
                    &cli,
                    1,
                    SceneTestProcessStatus::RunnerError,
                    Some(error),
                );
            }
        }
    }

    let (process_exit_code, process_status, runner_diagnostic) = match app
        .world()
        .resource::<Verdict>()
        .result
        .clone()
    {
        Some((channel, VerificationVerdict::Pass)) if !broken.is_empty() => {
            println!(
                "luncosim test FAIL  scene={}  channel={channel}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                cli.scene
            );
            println!(
                "  the scenario reported PASS, but {} unresolved terminal connection rejection(s): {}",
                broken.len(),
                broken.join(", ")
            );
            println!(
                "  a wire that targets a port the endpoint does not expose is an authoring \
                 error — the subsystem it feeds is dead, whatever the scenario measured"
            );
            (
                1,
                SceneTestProcessStatus::RunnerError,
                Some(format!(
                    "The scenario reported PASS, but {} unresolved terminal connection rejection(s): {}.",
                    broken.len(),
                    broken.join(", ")
                )),
            )
        }
        Some((channel, VerificationVerdict::Pass)) => {
            println!(
                "luncosim test PASS  scene={}  channel={channel}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                cli.scene
            );
            (0, SceneTestProcessStatus::VerdictProduced, None)
        }
        Some((channel, verdict)) => {
            let (label, diagnostic) = match verdict {
                VerificationVerdict::Fail => (
                    "FAIL",
                    format!("The scenario reported FAIL on channel {channel}."),
                ),
                VerificationVerdict::Inconclusive => (
                    "INCONCLUSIVE",
                    format!("The scenario reported INCONCLUSIVE on channel {channel}."),
                ),
                VerificationVerdict::Error => (
                    "ERROR",
                    format!("The scenario reported ERROR on channel {channel}."),
                ),
                VerificationVerdict::Unverified => (
                    "UNVERIFIED",
                    format!("The scenario reported UNVERIFIED on channel {channel}."),
                ),
                VerificationVerdict::Pass => unreachable!("PASS was handled above"),
            };
            println!(
                "luncosim test {label}  scene={}  channel={channel}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}",
                cli.scene,
            );
            let verdict = app.world().resource::<Verdict>();
            for detail in &verdict.failure_details {
                println!("  luncosim test detail: {detail}");
            }
            if verdict.failure_details_truncated {
                println!("  luncosim test detail: additional failure details were omitted");
            }
            print_details(&script_fault_problems(app.world()));
            (1, SceneTestProcessStatus::VerdictProduced, Some(diagnostic))
        }
        None => {
            let why = if early_exit {
                "app exited before the scenario reported (scene load failure?)"
            } else {
                "max-ticks exhausted with no verdict (scenario never finished — treated as a failure)"
            };
            println!(
                "luncosim test NO-VERDICT  scene={}  ticks={ticks}  updates={updates}  sim={sim_seconds:.2}s  {cfg}  — {why}",
                cli.scene
            );
            print_details(&script_fault_problems(app.world()));
            (
                2,
                SceneTestProcessStatus::NoVerdict,
                Some(if early_exit {
                    "The app exited before the scenario reported a verdict (scene load failure?)."
                        .to_owned()
                } else {
                    "The maximum tick count was exhausted without a scenario verdict.".to_owned()
                }),
            )
        }
    };
    finish_scene_test(
        &app,
        &cli,
        process_exit_code,
        process_status,
        runner_diagnostic,
    )
}

/// The functions that this program offers to authored scripts, for the
/// pre-flight check of their calls. No application is built.
pub fn preflight_script_functions(
    hooks: &lunco_hooks::HookRegistry,
) -> Result<lunco_scene_validation::script_check::ScriptFunctions, String> {
    let engine = lunco_scripting_rhai_world::world_bridge::build_world_engine(
        hooks,
        &lunco_tools::ToolRegistry::default(),
        Default::default(),
    )?;
    Ok(
        lunco_scene_validation::script_check::ScriptFunctions::of_engine(&engine)
            // The startup policy of a Twin runs in the policy host, which adds
            // this function to the common ones.
            .with_function("install_manifest_policy", 6),
    )
}

/// Whether this build draws and its GPU can trace rays.
fn ray_query_available() -> bool {
    #[cfg(feature = "ui")]
    return lunco_render_bevy::hardware_ray_tracing_available();
    #[cfg(not(feature = "ui"))]
    return false;
}

/// Print the authoritative scene-test catalog without constructing Bevy or a
/// renderer. The shell gates consume this as `KIND<TAB>assets-relative-scene`,
/// with a third column naming a required runtime this program cannot provide.
fn list_scene_tests() -> u8 {
    use lunco_scene_validation::test_discovery::SceneTestRequirement;

    let assets_root = match lunco_assets_core::assets_dir_abs() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("scene-test asset root failed: {error}");
            return 2;
        }
    };
    let scenes_dir = match lunco_assets_core::engine_scene_tests_root() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("scene-test catalog root failed: {error}");
            return 2;
        }
    };
    let tests = match lunco_scene_validation::test_discovery::discover_scene_tests(&scenes_dir) {
        Ok(tests) => tests,
        Err(error) => {
            eprintln!("scene test discovery failed: {error}");
            return 2;
        }
    };

    for test in tests {
        let scene = test
            .scene_path
            .strip_prefix(&assets_root)
            .expect("discovered scene is below assets root")
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let missing = test.requires.filter(|requirement| match requirement {
            SceneTestRequirement::Python => !lunco_scripting::python_available(),
            SceneTestRequirement::RayQuery => !ray_query_available(),
        });
        match missing {
            Some(runtime) => println!("{}\t{scene}\t{}", test.kind.as_str(), runtime.as_str()),
            None => println!("{}\t{scene}", test.kind.as_str()),
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::{
        SceneDatasetAdmission, VerificationVerdict, parse_verdict_payload, scene_dataset_admission,
    };
    use lunco_assets_datasets::{
        AssetCatalog, DatasetRegistry, DatasetScope, DatasetState, SceneDatasetRequirements,
    };
    use lunco_telemetry_core::TelemetryValue;
    use std::collections::BTreeMap;

    #[test]
    fn script_faults_are_matched_with_the_declared_texts_both_ways() {
        let mut faults = super::ScriptFaults::default();
        for _ in 0..2 {
            faults.record("main.rhai:7: action rejected".to_owned());
        }
        faults.record("main.rhai:9: unplanned".to_owned());
        let expected = super::ExpectedScriptFaults(
            ["action rejected", "never comes"]
                .map(str::to_owned)
                .into_iter()
                .collect(),
        );
        let problems = faults.problems(&expected);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("main.rhai:9: unplanned"));
        assert!(problems[1].contains("never comes"));
    }

    #[test]
    fn missing_scene_data_is_named_unless_the_run_can_get_it() {
        let catalog: AssetCatalog = serde_json::from_value(serde_json::json!({
            "sky": {
                "name": "Star map",
                "url": "https://example.invalid/sky",
                "dest": "scene-dataset-admission/sky",
                "sha256": "0".repeat(64),
            },
            "loose": {
                "name": "Loose",
                "url": "https://example.invalid/loose",
                "dest": "scene-dataset-admission/loose",
            },
        }))
        .unwrap();
        let mut registry = DatasetRegistry::default();
        registry.register(catalog, "test");
        let needs = |id: &str| {
            let mut requirements = SceneDatasetRequirements {
                scene: Some(bevy::prelude::Entity::PLACEHOLDER),
                ..Default::default()
            };
            requirements
                .artifacts
                .insert(id.to_owned(), Default::default());
            requirements
        };
        let (sky, loose) = ("engine/test/sky", "engine/test/loose");
        let unavailable = |admission| match admission {
            SceneDatasetAdmission::Unavailable(error) => error,
            other => panic!("expected an unavailable dataset, got {other:?}"),
        };

        let error = unavailable(scene_dataset_admission(&needs(sky), &registry, false));
        assert!(
            error.contains("Star map")
                && error.contains("it is not on this computer")
                && !error.contains("other settings")
                && error.contains("--datasets")
                && error.contains("luncosim datasets fetch --twin"),
            "{error}"
        );
        assert_eq!(
            scene_dataset_admission(&needs(sky), &registry, true),
            SceneDatasetAdmission::Wait
        );
        let error = unavailable(scene_dataset_admission(&needs(loose), &registry, true));
        assert!(error.contains("no checksum"), "{error}");

        let mut optional = needs(sky);
        optional.optional.insert(sky.to_owned());
        let mut undiscovered = needs(sky);
        undiscovered.pending_scopes.insert("engine".to_owned());
        for requirements in [&optional, &undiscovered] {
            assert_eq!(
                scene_dataset_admission(requirements, &registry, false),
                SceneDatasetAdmission::Wait
            );
        }

        assert!(registry.request(sky));
        assert_eq!(
            scene_dataset_admission(&needs(sky), &registry, true),
            SceneDatasetAdmission::Wait
        );
        registry.set_state(sky, DatasetState::Failed("host unreachable".into()));
        let error = unavailable(scene_dataset_admission(&needs(sky), &registry, true));
        assert!(error.contains("host unreachable"), "{error}");
    }

    #[test]
    fn data_prepared_with_other_settings_is_not_called_missing() {
        let twin = tempfile::tempdir().unwrap();
        let scope = DatasetScope::Twin {
            source_identity: "site".into(),
            authority: None,
            display_name: "Site".into(),
            root: twin.path().to_path_buf(),
        };
        let cache = scope.local_cache_root();
        let bundle = cache.join("dem.v1");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join(lunco_assets_datasets::pipeline::RECEIPT),
            format!(
                r#"
key = "{0}"
declaration = "{0}"
[inputs]
source = "{0}"
[[steps]]
id = "crop"
input = "source"
[steps.config]
kind = "dem"
output = "crop"
window_m = 4000.0
[[artifacts]]
path = "dem.tif"
sha256 = "{0}"
"#,
                "0".repeat(64)
            ),
        )
        .unwrap();
        let admission = |may_download: bool, pin: Option<String>| {
            let catalog: AssetCatalog = serde_json::from_value(serde_json::json!({
                "dem": {
                    "name": "Height map",
                    "url": "https://example.invalid/dem.tif",
                    "dest": "dem.tif",
                    "sha256": pin,
                    "process": {
                        "kind": "pipeline",
                        "output": "dem.v1",
                        "pipeline": {
                            "steps": [{
                                "id": "crop",
                                "input": "source",
                                "kind": "dem",
                                "output": "crop",
                                "window_m": 6000.0,
                            }],
                            "artifacts": [{"from": "crop", "path": "dem.tif", "kind": "dem"}],
                        },
                    },
                },
            }))
            .unwrap();
            let mut registry = DatasetRegistry::default();
            assert_eq!(registry.register_scoped(catalog, "site", scope.clone()), 1);
            let id = registry.entries()[0].id.clone();
            let mut requirements = SceneDatasetRequirements {
                scene: Some(bevy::prelude::Entity::PLACEHOLDER),
                ..Default::default()
            };
            requirements.artifacts.insert(id, Default::default());
            scene_dataset_admission(&requirements, &registry, may_download)
        };
        let outdated = |admission| match admission {
            SceneDatasetAdmission::Unavailable(error) => {
                assert!(
                    error.contains("prepared with other settings")
                        && error.contains("crop.window_m was 4000.0, now 6000.0")
                        && error.contains("luncosim datasets fetch --twin")
                        && error.contains("--dataset dem")
                        && !error.contains("not on this computer and this run"),
                    "{error}"
                );
                error
            }
            other => panic!("expected outdated data, got {other:?}"),
        };

        let error = outdated(admission(false, None));
        assert!(error.contains("have to be downloaded"), "{error}");
        std::fs::write(cache.join("dem.tif"), b"heights").unwrap();
        let error = outdated(admission(true, None));
        assert!(error.contains("nothing has to be downloaded"), "{error}");
        // A pinned dataset is prepared again by the run itself.
        assert_eq!(
            admission(true, Some("0".repeat(64))),
            SceneDatasetAdmission::Wait
        );
    }

    #[test]
    fn structured_scene_verdict_preserves_authored_failure_details() {
        let payload = TelemetryValue::Map(BTreeMap::from([
            ("verdict".into(), TelemetryValue::String("FAIL".into())),
            ("check_count".into(), TelemetryValue::I64(2)),
            (
                "failures".into(),
                TelemetryValue::Array(vec![TelemetryValue::String(
                    "tick 1 rover /Rovers/Rover_0 position.x expected 1 actual 2".into(),
                )]),
            ),
        ]));

        assert_eq!(
            parse_verdict_payload(&payload),
            Some((
                VerificationVerdict::Fail,
                vec!["tick 1 rover /Rovers/Rover_0 position.x expected 1 actual 2".into()],
            ))
        );
    }

    #[test]
    fn status_only_scene_verdict_has_no_authored_details() {
        assert_eq!(
            parse_verdict_payload(&TelemetryValue::String("PASS".into())),
            Some((VerificationVerdict::Pass, Vec::new()))
        );
    }

    #[test]
    fn malformed_structured_scene_verdict_is_ignored() {
        let payload = TelemetryValue::Map(BTreeMap::from([
            ("verdict".into(), TelemetryValue::String("FAIL".into())),
            ("check_count".into(), TelemetryValue::I64(1)),
            (
                "failures".into(),
                TelemetryValue::Array(vec![TelemetryValue::Bool(true)]),
            ),
        ]));

        assert_eq!(parse_verdict_payload(&payload), None);
    }
}
