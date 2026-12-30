//! # Telemetry sampling — the producer half of parameter telemetry
//!
//! Samples every entity tagged with a [`lunco_telemetry_core::Parameter`] and emits
//! a [`SampledParameter`](lunco_telemetry_core::SampledParameter) per sample.
//!
//! ## The channel
//!
//! A channel is a named, **rate-limited**, **clock-bound** view of one live value:
//!
//! ```ignore
//! Parameter {
//!     name: "motor_current", unit: "A",
//!     source:   ChannelSource::Port("left_wheel.torque".into()),  // or Reflect(..)
//!     rate_hz:  Some(10.0),      // None ⇒ TelemetrySettings::default_rate_hz
//!     enabled:  true,
//!     deadband: Some(0.01),      // don't emit unless it moved
//! }
//! ```
//!
//! Authoring needs no new API: `Parameter` is `Reflect` + `ReflectDefault`, so a
//! script adds one with `add(id, "Parameter", #{…})`
//! (`lunco_scripting_bridge_core::add_component`).
//!
//! ## Rate is measured on the channel's own clock, NOT the wall clock
//!
//! Each channel keeps its next deadline against the time domain its entity is bound to
//! (`TimeBinding`; absent ⇒ the deterministic mission simulation clock). A bound domain
//! that is not resolved holds its samples until that exact domain becomes available.
//! Channels share a deadline heap per clock, so each fixed pass visits only due channels.
//! Pause, warp, `TimeDomain::scale`, and `Playback` seek/loop follow the selected clock:
//! a channel on a `scale = 100` domain samples 100× the sim-seconds per wall-second, and
//! a paused sim samples nothing.
//!
//! This is deliberately **not** bevy's `on_timer` run-condition. `on_timer` is
//! wall-clock: it would keep firing while the sim is frozen and would ignore warp
//! entirely. That is the same mistake as pacing the co-simulation off the render frame
//! — a sampled signal must ride the clock it is sampling.
//!
//! Sampling runs in `FixedLast` after fixed-cycle verification. An interval
//! rejected before integration leaves numerical history and sampling deadlines
//! unchanged. The sampling ceiling is the live simulation rate.
//!
//! ## Where the samples go — the consumer half was already shipped
//!
//! `SampledParameter` is delivered through a bounded post-simulation queue to
//! `lunco_api::subscription::sampled_param_observer` (the `SubscribeTelemetry`
//! stream), retained history, and `lunco-telemetry-core` logging. The source
//! sample keeps its fixed tick and domain timestamp; external delivery does not
//! run on the physics schedule.
//!
//! Distinct from `TelemetryEvent`, which is the *push* channel (something explicitly
//! emits an event). This is the *pull* channel: it samples state nobody emitted.
//!
//! See `docs/architecture/telemetry-subsystem.md`.

mod api;
#[cfg(not(target_arch = "wasm32"))]
mod jsonl;

#[cfg(not(target_arch = "wasm32"))]
pub use jsonl::{BlackboxJsonlPlugin, BlackboxSettings};

use bevy::prelude::*;
use lunco_core::{AppSceneExt, Command, SceneOwned, SceneResource, on_command, register_commands};
use lunco_port_core::ports::{PortRegistry, ResolvedPort};
use lunco_settings::{AppSettingsExt, SettingsSection};
use lunco_signal::TelemetryDeadband;
use lunco_telemetry_core::{ChannelSource, Parameter, SampledParameter, TelemetryValue};
use lunco_time::{ResolvedDomains, TimeBinding};
use serde::{Deserialize, Serialize};
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

/// Persisted telemetry defaults. Stored under the `"telemetry"` key of
/// `settings.json`.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct TelemetrySettings {
    /// Rate for a channel that doesn't specify one.
    ///
    /// **5 Hz, not 60.** A channel is a network packet per sample per subscriber; the
    /// fixed rate is a ceiling, not a sensible default. Anything that genuinely needs
    /// per-tick fidelity asks for it.
    pub default_rate_hz: f64,
    /// Backpressure guard: refuse to sample beyond this many live channels, and say so
    /// once. A silently-truncated telemetry feed is worse than a loud one.
    ///
    /// This is the system scope. A project or Twin may override it; producers
    /// read the effective [`TelemetryChannelLimit`].
    pub max_channels: usize,
    /// Ring-buffer depth for a channel that doesn't specify one, in SAMPLES.
    ///
    /// **Chosen WITH the rate, never alone**: the pair is what decides how long a
    /// window a plot can show without the buffer wrapping. At the default 5 Hz,
    /// 1500 samples is exactly 5 minutes. Raising the rate without raising this
    /// silently shortens that window instead of costing memory, which is the
    /// failure mode that looks like "the plot keeps eating my history".
    ///
    /// Costs 16 B per sample: 24 KB per channel, ~563 MiB at the default cap.
    pub default_retention: usize,
    /// Maximum number of queued sample notifications delivered during one app frame.
    /// The queue can hold at most this many samples per permitted fixed step.
    #[serde(default = "default_max_sample_deliveries_per_update")]
    pub max_sample_deliveries_per_update: usize,
    /// Master switch.
    pub enabled: bool,
    /// Default numeric visibility policy for channels without an explicit
    /// `Parameter::deadband`.  This is deliberately separate from Modelica's
    /// solver tolerances: it governs operator-facing samples, not convergence.
    pub default_deadband: TelemetryDeadband,
}

impl Default for TelemetrySettings {
    fn default() -> Self {
        Self {
            // 5 Hz for 5 minutes — the default window for an explicit telemetry
            // channel. Model state uses this policy through the Modelica runtime
            // projection; authored channels use it when they omit their own rate.
            default_rate_hz: 5.0,
            // Measured production scenes exceed 8,192 channels; keep twice the
            // previous 12,288 headroom. Histories allocate as samples arrive;
            // the configured cap remains an explicit backpressure guard and
            // persisted user, project and Twin values win.
            max_channels: 24576,
            default_retention: 1500,
            max_sample_deliveries_per_update: default_max_sample_deliveries_per_update(),
            enabled: true,
            default_deadband: TelemetryDeadband::default(),
        }
    }
}

impl SettingsSection for TelemetrySettings {
    const KEY: &'static str = "telemetry";

    fn validate_section(&self) -> Result<(), String> {
        if self.max_sample_deliveries_per_update == 0 {
            return Err("max_sample_deliveries_per_update must be greater than zero".to_owned());
        }
        Ok(())
    }
}

fn default_max_sample_deliveries_per_update() -> usize {
    1024
}

/// Control the telemetry subsystem at runtime.
///
/// **One verb, all-`Option` fields** — the [`ControlAnimation`](lunco_time::ControlAnimation)
/// idiom. `None` means "leave unchanged". Five separate `StartTelemetry` /
/// `SetTelemetryRate` / `SetRetention` / … commands would be five things to discover,
/// document, journal, and keep in sync; this is one.
///
/// `channel: None` addresses the **subsystem** (the master switch). `channel: Some(name)`
/// addresses every channel with that name — names are not unique across entities, and
/// "turn off `motor_current` everywhere" is the useful operation. To address exactly one
/// entity's channel, edit its `Parameter` component directly (the Inspector, a script).
#[Command(default, simulation)]
pub struct ControlTelemetry {
    /// Channel name, or `None` for the whole subsystem.
    pub channel: Option<String>,
    /// **Create** the channel on this entity if it does not exist.
    ///
    /// Without this there was NO way to author a telemetry channel through the API at all —
    /// only from rhai or USD. That left an external client (an agent, OpenMCT, a dashboard)
    /// able to *read* channels but never to *ask for* one, so the only way to watch an
    /// arbitrary port was to poll it from the client. `port` (or `reflect`) names what to
    /// sample; both absent ⇒ this is a retune of an existing channel, not a create.
    #[authz_target]
    pub entity: Option<Entity>,
    /// Source for a created channel: a port name on `entity` (the fast path — this is what
    /// makes any Modelica variable, Avian body value, joint, FSW signal, or USD sensor
    /// watchable without authoring anything in the scene).
    pub port: Option<String>,
    /// Source for a created channel: a reflection path (`"Port.value"`). The escape
    /// hatch, for a field no port exposes.
    pub reflect: Option<String>,
    /// Engineering unit for a created channel.
    pub unit: Option<String>,
    pub enabled: Option<bool>,
    pub rate_hz: Option<f64>,
    pub retention: Option<usize>,
    /// Absolute tolerance for the subsystem default numeric deadband. Applies
    /// only when `channel` is `None`; a named channel uses `deadband` as its
    /// explicit absolute override.
    pub atol: Option<f64>,
    /// Relative tolerance for the subsystem default numeric deadband. Applies
    /// only when `channel` is `None`.
    pub rtol: Option<f64>,
    pub deadband: Option<f64>,
}

#[on_command(ControlTelemetry)]
fn on_control_telemetry(
    trigger: On<ControlTelemetry>,
    mut settings: ResMut<TelemetrySettings>,
    // ONE query: a second `Query<&Parameter>` alongside this `&mut` one is a conflicting
    // access and panics at run time (B0001).
    mut channels: Query<(Entity, &mut Parameter)>,
    mut commands: Commands,
) {
    let cmd = trigger.event().clone();

    // CREATE: an entity + a source + a name ⇒ author the channel (or re-point an existing
    // one on that entity). This is what lets a client say "watch this port at 20 Hz" instead
    // of polling it from outside.
    if let (Some(entity), Some(name)) = (cmd.entity, cmd.channel.clone()) {
        let source = match (&cmd.port, &cmd.reflect) {
            (Some(p), _) => Some(ChannelSource::Port(p.clone())),
            (None, Some(r)) => Some(ChannelSource::Reflect(r.clone())),
            (None, None) => None,
        };
        if let Some(source) = source {
            let rate_hz = match cmd.rate_hz {
                Some(rate) => {
                    let Some(rate) = accepted_command_rate(rate, "new channel") else {
                        return;
                    };
                    Some(rate)
                }
                None => None,
            };
            let deadband = match cmd.deadband {
                Some(deadband) => {
                    let Some(deadband) = accepted_channel_deadband(deadband, "new channel") else {
                        return;
                    };
                    Some(deadband)
                }
                None => None,
            };
            let param = Parameter {
                name,
                unit: cmd.unit.clone().unwrap_or_default(),
                description: None,
                source,
                target: Some(entity),
                rate_hz,
                enabled: cmd.enabled.unwrap_or(true),
                deadband,
                retention: cmd.retention,
            };
            // A DEDICATED channel entity targeting the measured one. Not a component on the
            // rover: `Parameter` is a Component, so putting it there would cap the rover at
            // ONE channel — "watch three ports on this rover" must be representable.
            //
            // Re-point instead of duplicating if a channel of this name already watches this
            // target, and drop the stale `ChannelClock` with it (a cached `ResolvedPort` slot
            // from the previous source would read the wrong value).
            let existing = channels
                .iter()
                .find(|(_, p)| p.name == param.name && p.target == Some(entity))
                .map(|(e, _)| e);
            match existing {
                Some(chan) => {
                    commands
                        .entity(chan)
                        .remove::<ChannelClock>()
                        .try_insert(param);
                }
                None => {
                    commands.spawn((
                        Name::new(format!("telemetry:{}", param.name)),
                        SceneOwned,
                        param,
                    ));
                }
            }
            return;
        }
    }

    let Some(name) = cmd.channel.clone() else {
        // Subsystem-level: the master switch and the defaults.
        if let Some(enabled) = cmd.enabled {
            settings.enabled = enabled;
        }
        if let Some(rate) = cmd.rate_hz {
            if let Some(rate) = accepted_command_rate(rate, "subsystem default") {
                settings.default_rate_hz = rate;
            }
        }
        if let Some(retention) = cmd.retention {
            settings.default_retention = retention;
        }
        if let Some(atol) = cmd.atol {
            if TelemetryDeadband::is_valid_tolerance(atol) {
                settings.default_deadband.atol = atol;
            } else {
                warn!(
                    atol,
                    "telemetry: ignoring invalid default absolute tolerance"
                );
            }
        }
        if let Some(rtol) = cmd.rtol {
            if TelemetryDeadband::is_valid_tolerance(rtol) {
                settings.default_deadband.rtol = rtol;
            } else {
                warn!(
                    rtol,
                    "telemetry: ignoring invalid default relative tolerance"
                );
            }
        }
        return;
    };

    let deadband = match cmd.deadband {
        Some(deadband) => {
            let Some(deadband) = accepted_channel_deadband(deadband, "named channel") else {
                return;
            };
            Some(deadband)
        }
        None => None,
    };

    let rate_hz = match cmd.rate_hz {
        Some(rate) => {
            let Some(rate) = accepted_command_rate(rate, "named channel") else {
                return;
            };
            Some(rate)
        }
        None => None,
    };

    for (_, mut param) in channels.iter_mut().filter(|(_, p)| p.name == name) {
        if let Some(enabled) = cmd.enabled {
            param.enabled = enabled;
        }
        if let Some(rate) = rate_hz {
            param.rate_hz = Some(rate);
        }
        if let Some(retention) = cmd.retention {
            param.retention = Some(retention);
        }
        if let Some(deadband) = deadband {
            param.deadband = Some(deadband);
        }
    }
}

register_commands!(on_control_telemetry);

/// Marks the entity carrying an engine-health channel (FPS, frame time), so the set is
/// identifiable and a second `Startup` never duplicates it.
#[derive(Component, Debug)]
pub struct EngineHealthChannel;

/// Fastest sampling rate of the process-wide engine health channels. They are
/// sampled on every step of a slower scene ([`engine_health_rate`]).
const ENGINE_HEALTH_RATE_HZ: f64 = 60.0;

/// Publish the engine's own health as telemetry channels.
///
/// Frame channels require registered diagnostics; Modelica channels require the
/// execution snapshot. Physics and Modelica values use their shared snapshots.
/// Frame-time history retains raw samples so short hitches remain visible.
fn spawn_engine_health_channels(
    diags: Option<Res<bevy::diagnostic::DiagnosticsStore>>,
    modelica: Option<Res<lunco_core_runtime::ModelicaHealthSnapshot>>,
    physics: Option<Res<lunco_core_runtime::PhysicsHealthSnapshot>>,
    existing: Query<(), With<EngineHealthChannel>>,
    mut signals: ResMut<lunco_signal::SignalRegistry>,
    mut commands: Commands,
) {
    if !existing.is_empty() {
        return;
    }
    for (path, name, unit) in [
        ("fps", "engine.fps", "1/s"),
        ("frame_time", "engine.frame_time", "ms"),
        ("process_memory", "engine.process_memory", "GiB"),
        ("gpu_memory", "engine.gpu_memory", "GiB"),
        ("physics_fps", "engine.physics_fps", "1/s"),
        ("physics_step_ms", "engine.physics_step_time", "ms/step"),
        ("modelica_fps", "engine.modelica_fps", "1/s"),
        (
            "modelica_worker_step_ms",
            "engine.modelica_worker_step_time",
            "ms/step",
        ),
        (
            "modelica_worker_ms_per_physics_step",
            "engine.modelica_worker_ms_per_physics_step",
            "ms/step",
        ),
    ] {
        let available = if path.starts_with("modelica_") {
            modelica.is_some()
        } else if path.starts_with("physics_") {
            physics.is_some()
        } else {
            engine_health_diagnostic(path).is_some_and(|diagnostic| {
                diags
                    .as_ref()
                    .is_some_and(|diags| diags.get(&diagnostic).is_some())
            })
        };
        if !available {
            continue;
        }
        signals.retain_across_scenes(lunco_signal::SignalRef::new(Entity::PLACEHOLDER, name));
        commands.spawn((
            Name::new(name),
            EngineHealthChannel,
            Parameter {
                name: name.to_string(),
                unit: unit.to_string(),
                description: None,
                source: ChannelSource::Diagnostic(path.to_string()),
                // Diagnostics are process-wide facts, not facts owned by the
                // channel entity. Use the global signal identity so every
                // consumer can select the retained series without discovering
                // a synthetic owner entity.
                target: Some(Entity::PLACEHOLDER),
                rate_hz: Some(ENGINE_HEALTH_RATE_HZ),
                enabled: true,
                deadband: None,
                retention: Some(lunco_core_runtime::ENGINE_HEALTH_HISTORY_LEN),
            },
        ));
    }
}

/// The rate an engine health channel is sampled at in a scene stepping at
/// `simulation_hz`. The engine declares its own channels for every scene, so
/// their default rate follows the scene; `None` for a rate set on the channel.
fn engine_health_rate(param: &Parameter, simulation_hz: f64) -> Option<f64> {
    (param.rate_hz == Some(ENGINE_HEALTH_RATE_HZ)).then(|| ENGINE_HEALTH_RATE_HZ.min(simulation_hz))
}

/// Bevy diagnostic whose registration makes a frame or memory channel
/// available; the channel's values come from the engine health snapshot.
fn engine_health_diagnostic(path: &str) -> Option<bevy::diagnostic::DiagnosticPath> {
    use bevy::diagnostic::{FrameTimeDiagnosticsPlugin, SystemInformationDiagnosticsPlugin};
    match path {
        "fps" => Some(FrameTimeDiagnosticsPlugin::FPS),
        "frame_time" => Some(FrameTimeDiagnosticsPlugin::FRAME_TIME),
        "process_memory" => Some(SystemInformationDiagnosticsPlugin::PROCESS_MEM_USAGE),
        "gpu_memory" => Some(lunco_core_runtime::GPU_MEMORY_DIAGNOSTIC),
        _ => None,
    }
}

/// Per-channel sampling state. Added lazily by the sampler — never authored.
#[derive(Component, Debug)]
struct ChannelClock {
    /// Next due time, in the channel's domain seconds.
    next_due_t: f64,
    /// Value at the last operator-notification sample — the deadband reference.
    last_emitted: Option<f64>,
    /// Port handle, resolved once. Resolving by name every sample is exactly what
    /// `ResolvedPort` exists to avoid.
    resolved: Option<ResolvedPort>,
    /// True once we've tried and failed to resolve, so we don't re-scan every backend
    /// at the sample rate for a port that doesn't exist.
    resolve_failed: bool,
}

impl Default for ChannelClock {
    fn default() -> Self {
        Self {
            next_due_t: f64::NEG_INFINITY,
            last_emitted: None,
            resolved: None,
            resolve_failed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SamplingClockKey {
    Simulation,
    Domain(Entity),
}

/// The deadline index stores only channels that may need sampling. `rank` is
/// assigned from stable source identity and channel name when the plan rebuilds;
/// entity bits break ties only for session-local declarations.
#[derive(Debug, Clone, Copy)]
struct ScheduledChannel {
    next_due_t: f64,
    rank: u64,
    entity: Entity,
}

impl PartialEq for ScheduledChannel {
    fn eq(&self, other: &Self) -> bool {
        self.next_due_t.total_cmp(&other.next_due_t) == Ordering::Equal
            && self.rank == other.rank
            && self.entity.to_bits() == other.entity.to_bits()
    }
}

impl Eq for ScheduledChannel {}

impl PartialOrd for ScheduledChannel {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScheduledChannel {
    fn cmp(&self, other: &Self) -> Ordering {
        self.next_due_t
            .total_cmp(&other.next_due_t)
            .then_with(|| self.rank.cmp(&other.rank))
            .then_with(|| self.entity.to_bits().cmp(&other.entity.to_bits()))
    }
}

/// The cached sampling plan. Channel ownership and per-clock deadline heaps
/// rebuild on authoring changes; a steady fixed step checks each clock lane and
/// visits only channels whose deadlines have arrived.
#[derive(Resource, Default)]
struct SamplingPlan {
    /// Unique active declarations in stable identity order.
    channels: Vec<Entity>,
    /// Rank for deterministic ties across independent clock lanes.
    ranks: HashMap<Entity, u64>,
    /// A clock lane owns a min-heap of each channel's next deadline.
    due_by_clock: HashMap<SamplingClockKey, BinaryHeap<Reverse<ScheduledChannel>>>,
    /// Stable lane iteration order, rebuilt with the deadline index.
    clock_lanes: Vec<SamplingClockKey>,
    /// Reused scratch storage for channels popped from the deadline heaps.
    due_work: Vec<DueWork>,
    /// Reused scratch storage for sampled channels' updated clock state.
    clock_writes: Vec<(Entity, ChannelClock)>,
    /// Last time observed for each lane, used to recognize a seek or loop-back
    /// once even when several fixed steps run against the same frame snapshot.
    last_times: HashMap<SamplingClockKey, f64>,
    /// Missing or invalid clock reports are emitted once per bound domain and
    /// cleared when the domain resolves again.
    reported_unavailable_domains: HashSet<Entity>,
    /// Set by [`mark_sampling_plan_dirty`]; consumed by the sampler to rebuild
    /// declarations and deadline heaps.
    dirty: bool,
}

impl SceneResource for SamplingPlan {
    fn clear_scene(&mut self) {
        *self = Self {
            dirty: true,
            ..Default::default()
        };
    }
}

/// Tick-stamped samples waiting for non-authoritative retention and subscribers.
/// Production is fixed-step; delivery runs in its own bounded application cycle.
#[derive(Resource, Default)]
struct SampleDeliveryQueue {
    samples: VecDeque<SampledParameter>,
    dropped_total: u64,
    overloaded: bool,
}

impl SceneResource for SampleDeliveryQueue {}

fn discard_pending_samples_on_scene_transition(
    trigger: On<lunco_core::SceneTransitionStarted>,
    mut queue: ResMut<SampleDeliveryQueue>,
) {
    let dropped = queue.samples.len();
    if dropped == 0 {
        return;
    }
    queue.samples.clear();
    queue.dropped_total = queue.dropped_total.saturating_add(dropped as u64);
    queue.overloaded = false;
    warn!(
        transition = trigger.event().id.get(),
        dropped,
        dropped_total = queue.dropped_total,
        "telemetry discarded pending samples from the outgoing scene at its lifecycle boundary"
    );
}

/// Rebuild the sampling plan from the unique signal identity `(measured entity,
/// channel name)`.  Several projections can observe the same port, but the
/// retained registry uses that pair as its key; sampling the same key twice
/// only duplicates work and makes the channel cap lie about useful data.
///
/// Every channel is an explicit recording declaration. Its `Parameter` owns
/// rate, retention, metadata, and source policy.
fn sampling_identity_order(
    world: &World,
    channel: Entity,
    measured: Entity,
    name: &str,
) -> (Option<u64>, String, Option<u64>, u64) {
    (
        world
            .get::<lunco_core::GlobalEntityId>(measured)
            .map(|identity| identity.get()),
        name.to_owned(),
        world
            .get::<lunco_core::GlobalEntityId>(channel)
            .map(|identity| identity.get()),
        channel.to_bits(),
    )
}

fn sampling_clock_key(world: &World, channel: Entity) -> SamplingClockKey {
    world
        .get::<TimeBinding>(channel)
        .map(|binding| SamplingClockKey::Domain(binding.domain))
        .unwrap_or(SamplingClockKey::Simulation)
}

fn sampling_clock_order(world: &World, key: SamplingClockKey) -> (u8, Option<u64>, u64) {
    match key {
        SamplingClockKey::Simulation => (0, None, 0),
        SamplingClockKey::Domain(domain) => (
            1,
            world
                .get::<lunco_core::GlobalEntityId>(domain)
                .map(|identity| identity.get()),
            domain.to_bits(),
        ),
    }
}

fn observe_clock_time(plan: &mut SamplingPlan, key: SamplingClockKey, now: f64) -> bool {
    let rewound = plan
        .last_times
        .get(&key)
        .is_some_and(|previous| now < *previous);
    plan.last_times.insert(key, now);
    rewound
}

fn rebuild_sampling_plan(world: &mut World, plan: &mut SamplingPlan, max_channels: usize) -> usize {
    let mut candidates = Vec::new();

    for (entity, parameter) in world.query::<(Entity, &Parameter)>().iter(world) {
        if !parameter.enabled || parameter.name.is_empty() {
            continue;
        }
        let measured = parameter.target.unwrap_or(entity);
        candidates.push((
            entity,
            measured,
            parameter.name.clone(),
            sampling_identity_order(world, entity, measured, &parameter.name),
        ));
    }

    candidates.sort_unstable_by(|left, right| left.3.cmp(&right.3));
    let mut identities = HashSet::new();
    plan.channels.clear();
    plan.ranks.clear();
    for (entity, measured, name, _) in &candidates {
        if identities.insert((*measured, name.clone())) {
            let rank = plan.channels.len() as u64;
            plan.channels.push(*entity);
            plan.ranks.insert(*entity, rank);
        }
    }

    plan.due_by_clock.clear();
    for &entity in plan.channels.iter().take(max_channels) {
        let next_due_t = world
            .get::<ChannelClock>(entity)
            .map(|clock| clock.next_due_t)
            .unwrap_or(f64::NEG_INFINITY);
        let scheduled = ScheduledChannel {
            next_due_t,
            rank: plan.ranks[&entity],
            entity,
        };
        plan.due_by_clock
            .entry(sampling_clock_key(world, entity))
            .or_default()
            .push(Reverse(scheduled));
    }
    plan.clock_lanes = plan.due_by_clock.keys().copied().collect();
    plan.clock_lanes
        .sort_unstable_by_key(|key| sampling_clock_order(world, *key));
    plan.last_times
        .retain(|clock, _| plan.due_by_clock.contains_key(clock));
    plan.reported_unavailable_domains.retain(|domain| {
        plan.due_by_clock
            .contains_key(&SamplingClockKey::Domain(*domain))
    });

    candidates.len().saturating_sub(plan.channels.len())
}

#[derive(Debug, Clone, Copy)]
struct DueWork {
    clock: SamplingClockKey,
    time: f64,
    rewound: bool,
    channel: ScheduledChannel,
}

fn pop_due_channels(
    heap: &mut BinaryHeap<Reverse<ScheduledChannel>>,
    clock: SamplingClockKey,
    now: f64,
    rewound: bool,
    due: &mut Vec<DueWork>,
) {
    while heap
        .peek()
        .is_some_and(|Reverse(channel)| rewound || channel.next_due_t <= now)
    {
        if let Some(Reverse(channel)) = heap.pop() {
            due.push(DueWork {
                clock,
                time: now,
                rewound,
                channel,
            });
        }
    }
}

fn schedule_channel(
    plan: &mut SamplingPlan,
    clock: SamplingClockKey,
    entity: Entity,
    rank: u64,
    next_due_t: f64,
) {
    plan.due_by_clock
        .entry(clock)
        .or_default()
        .push(Reverse(ScheduledChannel {
            next_due_t,
            rank,
            entity,
        }));
}

/// Last metadata applied to a retained signal by a telemetry channel.
///
/// Channel policy changes are rare while samples are continuous. Keeping this
/// tiny cache on the channel means [`retain_sample`] can update plot metadata
/// exactly when that policy changes, rather than allocating and replacing the
/// same strings for every sample.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
struct RetainedSignalMeta {
    signal: lunco_signal::SignalMeta,
}

/// Cheap change detector in front of the exclusive sampler: any added/changed/
/// removed `Parameter` or `TimeBinding` invalidates the plan. Runs on normal
/// (parallel) system params — the archetype-level `Changed` check and the
/// removal inboxes are near-free when nothing changed, which is every tick of
/// steady state.
fn mark_sampling_plan_dirty(
    mut clocks: ParamSet<(
        Query<&mut ChannelClock, Changed<Parameter>>,
        Query<&mut ChannelClock, (With<Parameter>, Changed<TimeBinding>)>,
        Query<&mut ChannelClock, With<Parameter>>,
    )>,
    changed: Query<
        (),
        Or<(
            Changed<Parameter>,
            Changed<TimeBinding>,
            Changed<lunco_core::GlobalEntityId>,
        )>,
    >,
    mut removed_params: RemovedComponents<Parameter>,
    mut removed_bindings: RemovedComponents<TimeBinding>,
    settings: Res<TelemetrySettings>,
    limit: Res<TelemetryChannelLimit>,
    mut plan: ResMut<SamplingPlan>,
) {
    // `ChannelClock` caches source resolution, the due time, and the last emitted
    // value used by deadband. Any authored Parameter or clock-binding change makes
    // all of that state belong to the old declaration, so reset it before sampling.
    for mut clock in clocks.p0().iter_mut() {
        *clock = ChannelClock::default();
    }
    for mut clock in clocks.p1().iter_mut() {
        *clock = ChannelClock::default();
    }

    let removed_binding_entities = removed_bindings.read().collect::<Vec<_>>();
    for entity in &removed_binding_entities {
        if let Ok(mut clock) = clocks.p2().get_mut(*entity) {
            *clock = ChannelClock::default();
        }
    }

    let removed_parameter = removed_params.read().next().is_some();
    if removed_parameter
        || !removed_binding_entities.is_empty()
        || !changed.is_empty()
        || settings.is_changed()
        || limit.is_changed()
    {
        plan.dirty = true;
    }
}

/// Project and Twin channel limits of the active Twin, published by the
/// workspace owner. `None` inherits the next lower scope.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Resource)]
pub struct TelemetryChannelScope {
    /// Project-local override.
    pub project: Option<usize>,
    /// Twin manifest override.
    pub twin: Option<usize>,
}

/// Effective live-channel limit read by every telemetry producer.
///
/// Resolved from [`TelemetrySettings::max_channels`] and
/// [`TelemetryChannelScope`] through the shared settings inheritance;
/// producers must not read either input directly.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Resource)]
pub struct TelemetryChannelLimit {
    /// Maximum number of live retained channels.
    pub max_channels: usize,
    /// Scope that supplied `max_channels`.
    pub source: lunco_settings::scoped::SettingScope,
}

impl Default for TelemetryChannelLimit {
    fn default() -> Self {
        Self::resolve(
            &TelemetrySettings::default(),
            &TelemetryChannelScope::default(),
        )
    }
}

impl TelemetryChannelLimit {
    /// Twin, then project, then the application setting.
    pub fn resolve(settings: &TelemetrySettings, scope: &TelemetryChannelScope) -> Self {
        let scoped =
            lunco_settings::scoped::resolve(settings.max_channels, scope.project, scope.twin);
        Self {
            max_channels: scoped.value,
            source: scoped.source,
        }
    }
}

fn resolve_telemetry_channel_limit(
    settings: Res<TelemetrySettings>,
    scope: Res<TelemetryChannelScope>,
    mut limit: ResMut<TelemetryChannelLimit>,
) {
    limit.set_if_neq(TelemetryChannelLimit::resolve(&settings, &scope));
}

pub struct LunCoTelemetryPlugin;

/// Shared retained signal storage and its persisted sampling policy. Producers
/// can use this plane without installing the mission-clock sampler.
pub struct TelemetryRetentionPlugin;

impl Plugin for TelemetryRetentionPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_signal::SignalRegistryPlugin>() {
            app.add_plugins(lunco_signal::SignalRegistryPlugin);
        }
        app.register_settings_section::<TelemetrySettings>();
        app.init_resource::<TelemetryChannelScope>()
            .init_resource::<TelemetryChannelLimit>()
            .register_type::<TelemetryChannelScope>()
            .register_type::<TelemetryChannelLimit>()
            .add_systems(
                First,
                resolve_telemetry_channel_limit.run_if(
                    resource_changed::<TelemetrySettings>
                        .or_else(resource_changed::<TelemetryChannelScope>),
                ),
            );
    }
}

impl Plugin for LunCoTelemetryPlugin {
    fn build(&self, app: &mut App) {
        // Telemetry is a simulation subsystem, so it requires the same unified
        // mission-time spine as every other fixed-clock consumer. Do not let a
        // missing clock turn into a second, implicit time contract.
        if !app.is_plugin_added::<lunco_time::TimePlugin>() {
            app.add_plugins(lunco_time::TimePlugin);
        }
        if !app.is_plugin_added::<TelemetryRetentionPlugin>() {
            app.add_plugins(TelemetryRetentionPlugin);
        }
        // What the user is looking at, so a telemetry surface can narrow to it.
        // Initialised beside the registry (and for the same reason): the resource is
        // render-free intent, written by whichever app owns selection and read by
        // whatever displays channels. Empty here in a headless run — nothing selects.
        app.init_scene_resource::<lunco_signal::TelemetryFocus>();
        app.add_observer(retain_sample);
        app.add_observer(drop_signal_of_removed_channel);
        app.add_observer(discard_pending_samples_on_scene_transition);
        app.add_systems(
            lunco_core::SceneTeardown,
            |mut clocks: Query<&mut ChannelClock>| {
                for mut clock in &mut clocks {
                    *clock = ChannelClock::default();
                }
            },
        );
        // Opt-in lossless JSONL recording of black-box events (default off).
        // Separate from the console summary so the two never interfere.
        #[cfg(not(target_arch = "wasm32"))]
        app.add_plugins(BlackboxJsonlPlugin);
        register_all_commands(app);
        // Engine health (FPS, frame time) as real telemetry channels — see
        // `spawn_engine_health_channels`.
        app.add_systems(Startup, spawn_engine_health_channels);
        // The QUERY surface — channel catalog + history range query. Subscription alone
        // gives a client a firehose it cannot interpret: no way to ask what channels
        // exist, no way to see anything from before it connected. OpenMCT (and any
        // ground-system UI) needs all three. See `api.rs`.
        api::build(app);
        // The plan starts dirty so the first sampler pass builds it.
        app.init_scene_resource::<SamplingPlan>();
        app.insert_resource(SamplingPlan {
            channels: Vec::new(),
            dirty: true,
            ..Default::default()
        })
        .init_scene_resource::<SampleDeliveryQueue>();
        app.add_systems(
            FixedLast,
            (
                // Change-driven plan maintenance — each sampler pass checks the
                // active clock lanes and pops only due declarations.
                mark_sampling_plan_dirty,
                // The sampler is EXCLUSIVE (`&mut World`) — it forces a sync point
                // whenever it runs. Don't run it when there's nothing to sample,
                // which is the overwhelmingly common case: a scene has no channels
                // until one is authored.
                sample_parameters_system.run_if(any_with_component::<Parameter>),
            )
                .chain()
                // Numerical history records integrated intervals. Rejected attempts
                // leave both retained samples and channel deadlines untouched.
                .after(lunco_time::FixedCycleVerificationSet)
                .run_if(lunco_time::fixed_cycle_integrated),
        );
        app.add_systems(
            PostUpdate,
            deliver_sampled_parameters
                .in_set(lunco_core::RuntimeCycleSet::Telemetry)
                .run_if(sample_deliveries_pending),
        );
    }
}

fn sample_deliveries_pending(queue: Res<SampleDeliveryQueue>) -> bool {
    !queue.samples.is_empty()
}

fn deliver_sampled_parameters(world: &mut World) {
    let budget = world
        .resource::<TelemetrySettings>()
        .max_sample_deliveries_per_update;
    if budget == 0 {
        warn_once!("telemetry: sample delivery is disabled because its per-update budget is zero");
        return;
    }
    let capacity = budget.saturating_mul(lunco_time::MAX_FIXED_STEPS_PER_SERVICE as usize);
    let batch = {
        let mut queue = world.resource_mut::<SampleDeliveryQueue>();
        let count = budget.min(queue.samples.len());
        let batch = queue.samples.drain(..count).collect::<Vec<_>>();
        if queue.samples.len() < capacity / 2 {
            queue.overloaded = false;
        }
        batch
    };
    for sample in batch {
        world.trigger(sample);
    }
}

fn sample_parameters_system(world: &mut World) {
    sample_parameters(world);
}

/// Retain every sample in the `SignalRegistry` ring buffer — the plot/plane of record.
///
/// Keyed by `(entity, name)` via `SignalRef`, because parameter names are NOT unique:
/// two rovers both report `"motor_current"`, and folding them into one buffer would
/// interleave two vehicles' data into a single nonsense trace.
///
/// **Scalars only.** `Bool` and `String` samples have no place in an `f64` ring buffer;
/// they are carried by the discrete `TelemetryEvent` lane instead. Silently coercing a
/// bool to 0.0/1.0 here would make a plot that lies about its type.
fn retain_sample(
    trigger: On<SampledParameter>,
    settings: Res<TelemetrySettings>,
    channels: Query<(&Parameter, Option<&RetainedSignalMeta>)>,
    owners: Query<Option<&lunco_core::GlobalEntityId>>,
    mut commands: Commands,
    mut signals: ResMut<lunco_signal::SignalRegistry>,
) {
    let s = trigger.event();
    let Some(value) = numeric_of(&s.value) else {
        return;
    };
    // `SampledParameter` carries the producer's entity.  Looking it up directly
    // keeps the continuous retention path O(1); the old `(source, name)` scan
    // was O(samples × channels), and terrain-created channels made it dominate
    // Traverse's frame time.
    let Ok((channel, applied_meta)) = channels.get(s.channel) else {
        // A channel can be removed between collection and observer dispatch.
        // Its sample is no longer authoritative, so retain neither data nor
        // stale metadata.
        return;
    };
    let retention = channel.retention.unwrap_or(settings.default_retention);
    let signal = lunco_signal::SignalRef::new(s.source, s.name.clone());
    if let Ok(Some(owner)) = owners.get(s.source) {
        signals.associate_global_owner(&signal, *owner);
    }

    signals.push_scalar_with_capacity(
        signal.clone(),
        // `sim_secs`, NOT `timestamp`. The Julian-Date epoch has ~86 µs of f64 resolution
        // left, so a plot axis built from it would quantise into visible stair-steps and
        // any Δt would be garbage.
        s.sim_secs,
        value,
        retention,
    );

    // A USD telemetry declaration is the operator-facing name for a measured
    // Modelica port.  Inherit the producer's authored ownership and Modelica
    // identity so the browser can group it with the same component state as
    // the generated solver channel; do not make the UI reverse-engineer the
    // generated wrapper spelling.
    let producer = match &channel.source {
        ChannelSource::Port(port) => {
            signals.meta(&lunco_signal::SignalRef::new(s.source, port.clone()))
        }
        _ => None,
    };
    let described = ChannelMeta::new(channel, producer);
    if applied_meta.is_some_and(|applied| described.is(&applied.signal)) {
        return;
    }
    let meta = described.to_signal_meta();
    signals.update_meta(signal, meta.clone());
    commands
        .entity(s.channel)
        .try_insert(RetainedSignalMeta { signal: meta });
}

/// What a channel's signal says about itself, borrowed from the declaration and
/// from the port it measures, so that a sample that changes nothing copies
/// nothing.
struct ChannelMeta<'a> {
    description: Option<&'a str>,
    unit: Option<&'a str>,
    display_unit: Option<&'a str>,
    canonical_name: &'a str,
    producer: Option<&'a lunco_signal::SignalMeta>,
}

impl<'a> ChannelMeta<'a> {
    fn new(channel: &'a Parameter, producer: Option<&'a lunco_signal::SignalMeta>) -> Self {
        let unit = (!channel.unit.is_empty())
            .then_some(channel.unit.as_str())
            .or_else(|| producer?.unit.as_deref());
        Self {
            description: channel
                .description
                .as_deref()
                .or_else(|| producer?.description.as_deref()),
            unit,
            // The producer's display unit applies only while the declaration keeps
            // the producer's stored unit; a declared unit of its own presents as
            // itself.
            display_unit: producer
                .filter(|meta| meta.unit.as_deref() == unit)
                .and_then(|meta| meta.display_unit.as_deref()),
            canonical_name: &channel.name,
            producer,
        }
    }

    fn is(&self, meta: &lunco_signal::SignalMeta) -> bool {
        // Every field is named, so a new one cannot be left out here.
        let lunco_signal::SignalMeta {
            description,
            unit,
            display_unit,
            provenance,
            group_path,
            exposure,
            model_class,
            model_variable,
            source_asset,
            canonical_name,
            presentation,
        } = meta;
        let of_producer = |field: fn(&lunco_signal::SignalMeta) -> &Option<String>| {
            self.producer.and_then(|meta| field(meta).as_deref())
        };
        description.as_deref() == self.description
            && unit.as_deref() == self.unit
            && display_unit.as_deref() == self.display_unit
            && provenance.as_deref() == Some(CHANNEL_PROVENANCE)
            && group_path.as_deref() == of_producer(|meta| &meta.group_path)
            && *exposure == lunco_signal::SignalExposure::Public
            && model_class.as_deref() == of_producer(|meta| &meta.model_class)
            && model_variable.as_deref() == of_producer(|meta| &meta.model_variable)
            && source_asset.as_deref() == of_producer(|meta| &meta.source_asset)
            && canonical_name.as_deref() == Some(self.canonical_name)
            && match self.producer {
                Some(producer) => *presentation == producer.presentation,
                None => *presentation == Default::default(),
            }
    }

    fn to_signal_meta(&self) -> lunco_signal::SignalMeta {
        let producer = self.producer.cloned().unwrap_or_default();
        lunco_signal::SignalMeta {
            description: self.description.map(str::to_owned),
            unit: self.unit.map(str::to_owned),
            display_unit: self.display_unit.map(str::to_owned),
            provenance: Some(CHANNEL_PROVENANCE.to_owned()),
            // An explicit telemetry declaration is a public canonical channel,
            // even when its source is an internal Modelica port.
            exposure: lunco_signal::SignalExposure::Public,
            canonical_name: Some(self.canonical_name.to_owned()),
            ..producer
        }
    }
}

const CHANNEL_PROVENANCE: &str = "telemetry";

/// A channel declaration may disappear while its sampled history is still a
/// mission artifact. Mark only this channel inactive; do not erase the trace.
fn drop_signal_of_removed_channel(
    trigger: On<Remove<Parameter>>,
    channels: Query<&Parameter>,
    mut signals: ResMut<lunco_signal::SignalRegistry>,
) {
    let channel_entity = trigger.entity;
    let Ok(param) = channels.get(channel_entity) else {
        return;
    };
    let measured = param.target.unwrap_or(channel_entity);
    signals.deactivate_signal(&lunco_signal::SignalRef::new(measured, param.name.clone()));
}

/// One sampling pass owned by [`LunCoTelemetryPlugin`].
fn sample_parameters(world: &mut World) {
    // These resources are installed by the plugin. A missing one is an integration
    // error, not a reason to invent telemetry settings or a second simulation clock.
    let settings = *world.resource::<TelemetrySettings>();
    let max_channels = world.resource::<TelemetryChannelLimit>().max_channels;
    if !settings.enabled {
        return;
    }
    if settings.max_sample_deliveries_per_update == 0 {
        warn_once!(
            "telemetry: sample capture is disabled because its per-update delivery budget is zero"
        );
        return;
    }

    // Absolute epoch for wall-clock labelling; the per-channel domain gives the
    // precise timebase (see `SampledParameter::sim_secs`). Both come from the
    // unified mission-time spine installed above.
    let sim_tick = world.resource::<lunco_core_runtime::SimTick>().0;
    let mission_clock = *world.resource::<lunco_time::MissionClock>();
    let timeline = world
        .resource::<lunco_core_runtime::SimulationTimeline>()
        .clone();
    let epoch_jd = mission_clock.epoch_jd(sim_tick, &timeline);
    if !epoch_jd.is_finite() {
        warn_once!(
            "telemetry: MissionClock produced a non-finite epoch at SimTick {}; sampling is skipped until the clock is repaired",
            sim_tick
        );
        return;
    }
    // The plan owns per-clock deadline heaps. Take it OUT for the pass so the
    // sampler can read live ECS state without cloning declarations or scanning
    // channels whose deadlines have not arrived.
    let mut plan = world
        .remove_resource::<SamplingPlan>()
        .expect("LunCoTelemetryPlugin requires its SamplingPlan resource");
    if plan.dirty {
        let duplicate_count = rebuild_sampling_plan(world, &mut plan, max_channels);
        if duplicate_count > 0 {
            debug!(
                duplicate_count,
                "telemetry: collapsed duplicate channel declarations"
            );
        }
        plan.dirty = false;
    }

    // The resolver runs once per frame in `Update`. Take the resource OUT for the
    // pass instead of cloning its HashMap every fixed tick; each bound lane reads
    // one resolved clock sample and is reinserted before event delivery.
    let resolved_taken = world
        .remove_resource::<ResolvedDomains>()
        .expect("LunCoTelemetryPlugin requires lunco_time::ResolvedDomains");
    let resolved_domains = &resolved_taken;
    let mut delivery_queue = world
        .remove_resource::<SampleDeliveryQueue>()
        .expect("LunCoTelemetryPlugin requires its SampleDeliveryQueue resource");
    let delivery_budget = settings.max_sample_deliveries_per_update;
    let delivery_capacity =
        delivery_budget.saturating_mul(lunco_time::MAX_FIXED_STEPS_PER_SERVICE as usize);

    if plan.channels.len() > max_channels {
        warn_once!(
            "telemetry: {} channels exceeds max_channels ({}); sampling the first {} \
             and DROPPING the rest — raise the system, project or Twin telemetry.max_channels",
            plan.channels.len(),
            max_channels,
            max_channels
        );
    }

    let mut due_work = std::mem::take(&mut plan.due_work);
    due_work.clear();

    for lane_index in 0..plan.clock_lanes.len() {
        let key = plan.clock_lanes[lane_index];
        let now = match key {
            SamplingClockKey::Simulation => mission_clock.sim_secs(sim_tick, &timeline),
            SamplingClockKey::Domain(domain) => {
                let Some(time) = resolved_domains.get(domain) else {
                    if plan.reported_unavailable_domains.insert(domain) {
                        let channel_name = plan
                            .due_by_clock
                            .get(&key)
                            .and_then(|heap| heap.peek())
                            .and_then(|Reverse(channel)| world.get::<Parameter>(channel.entity))
                            .map(|parameter| parameter.name.as_str())
                            .unwrap_or("<removed>");
                        warn!(
                            channel = channel_name,
                            ?domain,
                            "telemetry channel is bound to an unavailable time domain; its samples are held"
                        );
                    }
                    continue;
                };
                plan.reported_unavailable_domains.remove(&domain);
                time
            }
        };

        if !now.is_finite() {
            match key {
                SamplingClockKey::Simulation => warn_once!(
                    "telemetry: mission simulation time is non-finite; sampling is skipped until the clock is repaired"
                ),
                SamplingClockKey::Domain(domain) => {
                    if plan.reported_unavailable_domains.insert(domain) {
                        warn!(
                            ?domain,
                            "telemetry domain time is non-finite; bound samples are held"
                        );
                    }
                }
            }
            continue;
        }

        let rewound = observe_clock_time(&mut plan, key, now);
        if let Some(heap) = plan.due_by_clock.get_mut(&key) {
            pop_due_channels(heap, key, now, rewound, &mut due_work);
        }
    }

    due_work.sort_unstable_by(|left, right| {
        left.channel.rank.cmp(&right.channel.rank).then_with(|| {
            left.channel
                .entity
                .to_bits()
                .cmp(&right.channel.entity.to_bits())
        })
    });

    let mut clock_writes = std::mem::take(&mut plan.clock_writes);
    clock_writes.clear();
    let mut dropped = 0usize;

    for due in due_work.iter().copied() {
        let entity = due.channel.entity;
        let key = due.clock;
        let t = due.time;
        let rewound = due.rewound;
        let rank = due.channel.rank;

        let Ok(entity_ref) = world.get_entity(entity) else {
            continue;
        };
        let Some(param) = entity_ref.get::<Parameter>() else {
            continue;
        };
        if !param.enabled || param.name.is_empty() {
            continue;
        }
        if let Some(deadband) = param.deadband {
            if !TelemetryDeadband::is_valid_tolerance(deadband) {
                warn_once!(
                    "telemetry: channel '{}' has invalid explicit deadband {}; sampling is skipped until a finite non-negative value is authored",
                    param.name,
                    deadband
                );
                continue;
            }
        } else if !settings.default_deadband.is_valid() {
            warn_once!(
                "telemetry: channel '{}' has no deadband and the subsystem default is invalid; sampling is skipped until the default is corrected",
                param.name
            );
            continue;
        }
        let mut clock = entity_ref
            .get::<ChannelClock>()
            .map(clone_clock)
            .unwrap_or_default();

        let engine_rate = entity_ref
            .contains::<EngineHealthChannel>()
            .then(|| engine_health_rate(param, timeline.hz()))
            .flatten();
        let Some(rate) = engine_rate.or_else(|| effective_rate(param, &settings, timeline.hz()))
        else {
            // An explicit invalid rate is an invalid channel declaration. Do not
            // replace it with the subsystem default: that would hide an authoring
            // error and silently substitute an implicit rate.
            continue;
        };
        let measured = param.target.unwrap_or(entity);
        let Some(value) = read_value(world, measured, param, &mut clock) else {
            // Unreadable (port not resolvable, bad reflect path, unsupported type).
            // Still advance the clock so a broken channel doesn't retry every tick.
            advance(&mut clock, t, rate, rewound);
            schedule_channel(&mut plan, key, entity, rank, clock.next_due_t);
            clock_writes.push((entity, clock));
            continue;
        };

        // An authored absolute deadband is an explicit per-channel override;
        // otherwise use the subsystem's shared absolute/relative policy.
        let numeric = numeric_of(&value);
        let changed = match (param.deadband, numeric, clock.last_emitted) {
            (Some(db), Some(v), Some(last)) => (v - last).abs() > db,
            (None, Some(v), Some(last)) => settings.default_deadband.changed(last, v),
            _ => true,
        };

        if changed {
            if let Some(v) = numeric {
                clock.last_emitted = Some(v);
            }
        }

        // Recording is clock-driven; `changed` is only the operator/API
        // notification decision. Keeping both on the sample prevents a
        // deadband from making a time-series appear frozen.
        let sample = SampledParameter {
            channel: entity,
            name: param.name.clone(),
            value,
            unit: param.unit.clone(),
            timestamp: epoch_jd,
            sim_secs: t,
            sim_tick,
            // The MEASURED entity, not the channel entity — "whose value is this" is what
            // a subscriber needs to tell two rovers' `motor_current` apart.
            source: measured,
            changed,
        };
        if delivery_queue.samples.len() >= delivery_capacity {
            delivery_queue.samples.pop_front();
            dropped = dropped.saturating_add(1);
        }
        delivery_queue.samples.push_back(sample);

        advance(&mut clock, t, rate, rewound);
        schedule_channel(&mut plan, key, entity, rank, clock.next_due_t);
        clock_writes.push((entity, clock));
    }

    plan.due_work = due_work;

    for (entity, clock) in clock_writes.drain(..) {
        if let Ok(mut e) = world.get_entity_mut(entity) {
            e.insert(clock);
        }
    }
    plan.clock_writes = clock_writes;

    world.insert_resource(resolved_taken);
    world.insert_resource(plan);
    world.insert_resource(delivery_queue);

    if dropped > 0 {
        let mut queue = world.resource_mut::<SampleDeliveryQueue>();
        queue.dropped_total = queue.dropped_total.saturating_add(dropped as u64);
        if !queue.overloaded {
            warn!(
                dropped_this_tick = dropped,
                dropped_total = queue.dropped_total,
                capacity = delivery_capacity,
                "telemetry delivery queue is full; oldest tick-stamped samples were dropped to keep simulation progress independent"
            );
            queue.overloaded = true;
        }
    }
}

/// Requested rate, clamped to the live simulation rate `ceiling_hz`.
///
/// You cannot sample faster than the schedule that does the sampling. Asking for more
/// doesn't oversample — it aliases, silently, which is worse than being told.
fn effective_rate(param: &Parameter, settings: &TelemetrySettings, ceiling_hz: f64) -> Option<f64> {
    let requested = param.rate_hz.unwrap_or(settings.default_rate_hz);
    if !requested.is_finite() || requested <= 0.0 {
        if param.rate_hz.is_some() {
            warn_once!(
                "telemetry: channel '{}' has invalid explicit rate {} Hz; sampling is skipped \
                 until a finite positive rate is authored",
                param.name,
                requested
            );
        } else {
            warn_once!(
                "telemetry: channel '{}' has no rate and TelemetrySettings::default_rate_hz \
                 ({}) is invalid; sampling is skipped until the setting is corrected",
                param.name,
                requested
            );
        }
        return None;
    }
    if requested > ceiling_hz {
        warn_once!(
            "telemetry: channel '{}' requested {} Hz but the simulation rate is {} Hz — \n             clamping. A faster rate would alias, not oversample.",
            param.name,
            requested,
            ceiling_hz
        );
        return Some(ceiling_hz);
    }
    Some(requested)
}

/// Validate a rate arriving through the runtime command surface.
///
/// `None` means the command is rejected and the previous setting remains intact.
/// A rate above the live simulation rate is stored as requested; sampling clamps
/// it to the rate in force, which may change.
fn accepted_command_rate(rate: f64, subject: &str) -> Option<f64> {
    if !rate.is_finite() || rate <= 0.0 {
        warn!("telemetry: rejecting {subject} rate {rate} Hz; it must be finite and positive");
        return None;
    }
    Some(rate)
}

/// Validate an absolute deadband arriving through the runtime command surface.
fn accepted_channel_deadband(deadband: f64, subject: &str) -> Option<f64> {
    if !TelemetryDeadband::is_valid_tolerance(deadband) {
        warn!(
            "telemetry: rejecting {subject} deadband {deadband}; it must be finite and non-negative"
        );
        return None;
    }
    Some(deadband)
}

/// Advance one deadline without replaying missed samples after a clock jump.
/// A backward seek or loop resets the cadence from the new playhead.
fn advance(clock: &mut ChannelClock, t: f64, rate: f64, rewound: bool) {
    let period = 1.0 / rate;
    clock.next_due_t = if rewound {
        t + period
    } else {
        (clock.next_due_t + period).max(t + period)
    };
}

fn clone_clock(c: &ChannelClock) -> ChannelClock {
    ChannelClock {
        next_due_t: c.next_due_t,
        last_emitted: c.last_emitted,
        resolved: c.resolved.clone(),
        resolve_failed: c.resolve_failed,
    }
}

fn numeric_of(v: &TelemetryValue) -> Option<f64> {
    match v {
        TelemetryValue::F64(f) => Some(*f),
        TelemetryValue::I64(i) => Some(*i as f64),
        TelemetryValue::U64(i) => Some(*i as f64),
        TelemetryValue::Bool(_)
        | TelemetryValue::String(_)
        | TelemetryValue::Array(_)
        | TelemetryValue::Map(_) => None,
    }
}

fn read_value(
    world: &World,
    entity: Entity,
    param: &Parameter,
    clock: &mut ChannelClock,
) -> Option<TelemetryValue> {
    match &param.source {
        ChannelSource::Port(name) => read_port(world, entity, name, clock),
        ChannelSource::Reflect(path) => read_reflect(world, entity, path),
        ChannelSource::Diagnostic(path) => read_diagnostic(world, path),
    }
}

/// Diagnostic source — the engine's own health (FPS, frame time, entity count) as a
/// telemetry channel.
///
/// Reads the SMOOTHED value: a diagnostic's raw per-frame value is spiky by nature (one
/// slow frame is not a change in frame rate), and a subscriber plotting FPS wants the
/// trend. The core health publisher is the canonical reader for FPS and frame time; other
/// admitted diagnostic paths use the generic store lookup below.
///
/// Not entity-scoped — a diagnostic is global. Diagnostic channels use the global signal
/// identity, so their retained history is not duplicated once per channel-tag entity.
fn read_diagnostic(world: &World, path: &str) -> Option<TelemetryValue> {
    if matches!(path, "physics_fps" | "physics_step_ms") {
        let snapshot = world.get_resource::<lunco_core_runtime::PhysicsHealthSnapshot>()?;
        return match path {
            "physics_fps" => snapshot.fps,
            _ => snapshot.step_time_ms,
        }
        .map(TelemetryValue::F64);
    }
    if matches!(path, "modelica_fps" | "modelica_worker_step_ms") {
        let snapshot = world.get_resource::<lunco_core_runtime::ModelicaHealthSnapshot>()?;
        return match path {
            "modelica_fps" => snapshot.fps,
            _ => snapshot.worker_step_ms,
        }
        .map(TelemetryValue::F64);
    }
    if path == "modelica_worker_ms_per_physics_step" {
        return world
            .get_resource::<lunco_core_runtime::ModelicaHealthSnapshot>()?
            .worker_ms_per_physics_step
            .map(TelemetryValue::F64);
    }
    // Engine health is published once at the runtime boundary. These two
    // canonical paths never fall back to a second diagnostics reader: the
    // snapshot is the owner that HUD, telemetry, and API consumers share.
    if matches!(path, "fps" | "frame_time" | "process_memory" | "gpu_memory") {
        let snapshot = world.get_resource::<lunco_core_runtime::EngineHealthSnapshot>()?;
        let value = match path {
            "fps" => snapshot.fps,
            "frame_time" => snapshot.raw_frame_time_ms,
            "process_memory" => snapshot.process_memory_gib,
            "gpu_memory" => snapshot.gpu_memory_gib,
            _ => unreachable!("matched engine-health paths above"),
        }?;
        return Some(TelemetryValue::F64(value));
    }
    let diags = world.get_resource::<bevy::diagnostic::DiagnosticsStore>()?;
    // Matched by string, so a domain crate can name a diagnostic without depending on
    // whichever crate registered it. `iter()` is over a handful of entries.
    let d = diags.iter().find(|d| d.path().as_str() == path)?;
    d.smoothed().map(TelemetryValue::F64)
}

/// Port source — resolve the name ONCE, then read by slot forever.
fn read_port(
    world: &World,
    entity: Entity,
    name: &str,
    clock: &mut ChannelClock,
) -> Option<TelemetryValue> {
    let registry = world.get_resource::<PortRegistry>()?;

    if let Some(r) = clock.resolved.as_ref() {
        if let Some(v) = registry.read_resolved(world, entity, r) {
            return Some(TelemetryValue::F64(v));
        }
        // The slot went dead (component removed). Fall through and re-resolve once.
        clock.resolved = None;
    }

    if clock.resolve_failed {
        // Already scanned every backend and came up empty — don't do it again at the
        // sample rate. A re-authored `Parameter` (Changed) clears this, since the
        // clock is keyed to the entity and reset when the channel is re-added.
        return registry
            .read_port(world, entity, name)
            .map(TelemetryValue::F64);
    }

    if let Some(r) = registry.resolve_output(world, entity, name) {
        clock.resolved = Some(r.clone());
        return registry
            .read_resolved(world, entity, &r)
            .map(TelemetryValue::F64);
    }

    // Not a resolvable output — it may still be a readable input, or simply absent.
    match registry.read_port(world, entity, name) {
        Some(v) => Some(TelemetryValue::F64(v)),
        None => {
            // A declared Modelica output has an authoritative port identity before
            // its first solver snapshot. `entity_ports` reports that contract, but
            // `read_port` quite correctly has no value to return yet. Do not turn
            // that normal compile-to-first-sample interval into a permanent failed
            // clock: the output will become readable when the worker publishes it.
            if registry.has_output_port(world, entity, name)
                || world
                    .get::<lunco_port_core::PortSurfacePending>(entity)
                    .is_some()
            {
                return None;
            }
            warn_once!("telemetry: port '{name}' not found on {entity} — channel will stay silent");
            clock.resolve_failed = true;
            None
        }
    }
}

/// Reflection source — the escape hatch. Reaches any registered component field, and is
/// the only source that can carry `Bool`/`String`.
fn read_reflect(world: &World, entity: Entity, path: &str) -> Option<TelemetryValue> {
    if path.is_empty() {
        return None;
    }
    let registry = world.get_resource::<AppTypeRegistry>()?.read();

    let mut parts = path.split('.');
    let component_name = parts.next().unwrap_or("");
    let field_path = parts.collect::<Vec<&str>>().join(".");

    let reg = registry.get_with_short_type_path(component_name)?;
    let reflect_component = reg.data::<ReflectComponent>()?;
    let entity_ref = world.get_entity(entity).ok()?;
    let reflect_data = reflect_component.reflect(entity_ref)?;

    let target: &dyn PartialReflect = if field_path.is_empty() {
        reflect_data.as_partial_reflect()
    } else {
        reflect_data.reflect_path(field_path.as_str()).ok()?
    };

    if let Some(v) = target.try_downcast_ref::<f32>() {
        Some(TelemetryValue::F64(*v as f64))
    } else if let Some(v) = target.try_downcast_ref::<f64>() {
        Some(TelemetryValue::F64(*v))
    } else if let Some(v) = target.try_downcast_ref::<i16>() {
        Some(TelemetryValue::I64(*v as i64))
    } else if let Some(v) = target.try_downcast_ref::<i32>() {
        Some(TelemetryValue::I64(*v as i64))
    } else if let Some(v) = target.try_downcast_ref::<i64>() {
        Some(TelemetryValue::I64(*v))
    } else if let Some(v) = target.try_downcast_ref::<bool>() {
        Some(TelemetryValue::Bool(*v))
    } else {
        target
            .try_downcast_ref::<String>()
            .map(|v| TelemetryValue::String(v.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use lunco_port_core::Port;
    use lunco_port_core::ports::PortDirection;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Component)]
    struct TestOutput(f64);

    #[derive(Component)]
    struct TestDeclaredOutput;

    #[derive(Component)]
    struct AdvancesPerFixedStep;

    fn advance_test_ports(mut ports: Query<&mut Port, With<AdvancesPerFixedStep>>) {
        for mut port in &mut ports {
            port.value += 1.0;
        }
    }

    fn list_test_output(
        world: &World,
        entity: Entity,
        out: &mut lunco_port_core::ports::PortDeclarationQuery<'_>,
    ) {
        if world.get::<TestOutput>(entity).is_some() {
            out.declare("value", PortDirection::Out, None);
        }
    }

    fn read_test_output(world: &World, entity: Entity, name: &str) -> Option<f64> {
        (name == "value").then(|| world.get::<TestOutput>(entity).map(|source| source.0))?
    }

    fn test_output_metadata(
        _world: &World,
        _entity: Entity,
        _name: &str,
        direction: PortDirection,
        _slot: Option<u64>,
    ) -> lunco_port_core::ports::PortMetadata {
        lunco_port_core::ports::PortMetadata::scalar(
            direction,
            None,
            None,
            None,
            "telemetry test output",
            "test producer",
            false,
            None,
        )
    }

    const TEST_OUTPUT_BACKEND: lunco_port_core::ports::PortBackend =
        lunco_port_core::ports::PortBackend {
            list_entities: |_world, _out| {},
            topology_key: |_world, _entity| 0,
            declare_ports: list_test_output,
            metadata: test_output_metadata,
            read_output: read_test_output,
            read_input: |_, _, _| None,
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
            write_slot: None,
        };

    fn list_test_declared_output(
        world: &World,
        entity: Entity,
        out: &mut lunco_port_core::ports::PortDeclarationQuery<'_>,
    ) {
        if world.get::<TestDeclaredOutput>(entity).is_some() {
            out.declare("value", PortDirection::Out, None);
        }
    }

    fn read_test_declared_output(world: &World, entity: Entity, name: &str) -> Option<f64> {
        (name == "value")
            .then(|| world.get::<TestOutput>(entity).map(|value| value.0))
            .flatten()
    }

    const TEST_DECLARED_OUTPUT_BACKEND: lunco_port_core::ports::PortBackend =
        lunco_port_core::ports::PortBackend {
            list_entities: |_world, _out| {},
            topology_key: |_world, _entity| 0,
            declare_ports: list_test_declared_output,
            metadata: test_output_metadata,
            read_output: read_test_declared_output,
            read_input: |_, _, _| None,
            initial_expression: None,

            read_slot: None,
            read_input_slot: None,
            write_slot: None,
        };

    /// 20 ms per update against the 64 Hz default fixed step (~15.6 ms).
    const UPDATE_MS: u64 = 20;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            lunco_core_runtime::LunCoCoreRuntimePlugin,
            lunco_telemetry_core::LunCoTelemetryCorePlugin,
            LunCoTelemetryPlugin,
        ));
        lunco_port_core::register_endpoint_types(&mut app);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            UPDATE_MS,
        )));
        // `lunco-settings` refuses disk I/O in a test binary (see its `disk_backed`), so
        // this app's settings are in-memory defaults and CANNOT reach the developer's real
        // the user's settings file. Asserted belt-and-braces: the master-switch test below
        // writes `enabled: false`, and that once escaped into the real config.
        app.insert_resource(TelemetrySettings::default());
        app.add_systems(FixedUpdate, advance_test_ports);
        app
    }

    /// Advance `n` FIXED steps.
    ///
    /// NOT the same as `n` calls to `app.update()`: the fixed accumulator starts empty,
    /// so the first update banks 20 ms without crossing the 15.6 ms boundary and runs
    /// `FixedUpdate` ZERO times. Asserting after one update tests nothing and looks
    /// like a product bug — it isn't.
    fn step_fixed(app: &mut App, n: usize) {
        for _ in 0..=n {
            app.update();
        }
    }

    fn capture(app: &mut App) -> Arc<Mutex<Vec<SampledParameter>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        app.add_observer(move |trigger: On<SampledParameter>| {
            if trigger.event().changed {
                sink.lock().unwrap().push(trigger.event().clone());
            }
        });
        seen
    }

    #[test]
    fn a_channel_is_described_again_only_when_something_about_it_changed() {
        let producer = lunco_signal::SignalMeta {
            description: Some("Current in the winding".to_owned()),
            unit: Some("A".to_owned()),
            display_unit: Some("mA".to_owned()),
            model_class: Some("Motor".to_owned()),
            ..Default::default()
        };
        let channel = Parameter {
            name: "motor_current".to_owned(),
            ..Default::default()
        };
        let described = ChannelMeta::new(&channel, Some(&producer));
        let applied = described.to_signal_meta();
        assert!(described.is(&applied));
        assert_eq!(applied.display_unit.as_deref(), Some("mA"));
        assert_eq!(applied.model_class.as_deref(), Some("Motor"));

        let own_unit = Parameter {
            unit: "kA".to_owned(),
            ..channel.clone()
        };
        let described = ChannelMeta::new(&own_unit, Some(&producer));
        assert!(!described.is(&applied));
        assert_eq!(described.to_signal_meta().display_unit, None);
        assert!(!ChannelMeta::new(&channel, None).is(&applied));
    }

    #[test]
    fn sampled_parameter_fanout_runs_after_fixed_simulation_with_a_frame_budget() {
        let mut app = app();
        let seen = capture(&mut app);
        let fixed_seen = Arc::clone(&seen);
        let first_fixed_pass = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let checked = Arc::clone(&first_fixed_pass);
        app.add_systems(
            FixedLast,
            (move || {
                if !checked.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    assert!(
                        fixed_seen.lock().unwrap().is_empty(),
                        "sample observers must not run on the fixed simulation path"
                    );
                }
            })
            .after(sample_parameters_system),
        );
        app.world_mut()
            .resource_mut::<TelemetrySettings>()
            .max_sample_deliveries_per_update = 1;
        app.world_mut().spawn((
            Port { value: 1.0 },
            Parameter {
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..reflect_channel("first")
            },
        ));
        app.world_mut().spawn((
            Port { value: 2.0 },
            Parameter {
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..reflect_channel("second")
            },
        ));

        step_fixed(&mut app, 1);
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(
            app.world().resource::<SampleDeliveryQueue>().samples.len(),
            1,
            "the remaining sample waits for the next telemetry delivery cycle"
        );
        app.update();
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn scene_transition_discards_queued_samples_from_the_outgoing_twin() {
        let mut app = app();
        app.world_mut()
            .resource_mut::<SampleDeliveryQueue>()
            .samples
            .push_back(SampledParameter {
                channel: Entity::PLACEHOLDER,
                name: "old_scene_value".to_owned(),
                value: TelemetryValue::F64(2.0),
                unit: String::new(),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 1,
                source: Entity::PLACEHOLDER,
                changed: true,
            });
        let transition = lunco_core::SceneTransition::clear();
        let transition_id =
            lunco_core::SceneTransitionCoordinator::default().start(transition.clone());

        app.world_mut().trigger(lunco_core::SceneTransitionStarted {
            id: transition_id,
            transition,
        });

        let queue = app.world().resource::<SampleDeliveryQueue>();
        assert!(queue.samples.is_empty());
        assert_eq!(queue.dropped_total, 1);
    }

    fn reflect_channel(name: &str) -> Parameter {
        Parameter {
            name: name.to_string(),
            unit: "A".to_string(),
            source: ChannelSource::Reflect("Port.value".to_string()),
            ..Default::default()
        }
    }

    /// End to end: a tagged field becomes a `SampledParameter` — exactly what the API's
    /// `SubscribeTelemetry` observer is already wired to receive.
    #[test]
    fn a_parameter_tag_turns_a_live_field_into_telemetry() {
        let mut app = app();
        let seen = capture(&mut app);
        let e = app
            .world_mut()
            .spawn((
                Port { value: 42.0 },
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    ..reflect_channel("motor_current")
                },
            ))
            .id();

        step_fixed(&mut app, 1);

        let seen = seen.lock().unwrap();
        let s = seen
            .first()
            .expect("a tagged parameter must produce a sample");
        assert_eq!(s.name, "motor_current");
        assert_eq!(s.unit, "A");
        assert_eq!(s.value, TelemetryValue::F64(42.0));
        assert_eq!(
            s.source, e,
            "the sample must carry its owning entity — names collide"
        );
    }

    /// `enabled` defaults to TRUE. `ReflectDefault` builds the component from `Default`
    /// and then patches named fields, so a script that omits `enabled` must get a live
    /// channel — not a silently dead one.
    #[test]
    fn a_channel_is_enabled_by_default() {
        assert!(Parameter::default().enabled);
    }

    #[test]
    fn settings_default_channel_cap_covers_the_current_scene_budget() {
        assert_eq!(
            TelemetrySettings::default().max_channels,
            24576,
            "the default must retain a full multi-rover scene with headroom"
        );
    }

    #[test]
    fn a_scoped_channel_limit_overrides_the_app_setting() {
        let mut app = App::new();
        app.add_plugins(TelemetryRetentionPlugin);
        app.world_mut()
            .resource_mut::<TelemetrySettings>()
            .max_channels = 100;
        app.update();
        use lunco_settings::scoped::SettingScope;
        assert_eq!(
            *app.world().resource::<TelemetryChannelLimit>(),
            TelemetryChannelLimit {
                max_channels: 100,
                source: SettingScope::System
            }
        );
        *app.world_mut().resource_mut::<TelemetryChannelScope>() = TelemetryChannelScope {
            project: Some(60),
            twin: Some(40),
        };
        app.update();
        assert_eq!(
            *app.world().resource::<TelemetryChannelLimit>(),
            TelemetryChannelLimit {
                max_channels: 40,
                source: SettingScope::Twin
            }
        );
        *app.world_mut().resource_mut::<TelemetryChannelScope>() = TelemetryChannelScope::default();
        app.update();
        assert_eq!(
            app.world().resource::<TelemetryChannelLimit>().source,
            SettingScope::System
        );
    }

    #[test]
    fn persisted_settings_require_the_current_shape() {
        let value = serde_json::to_value(TelemetrySettings::default()).unwrap();
        assert!(value.get("schema_version").is_none());
        assert!(serde_json::from_value::<TelemetrySettings>(value).is_ok());

        let mut prior_shape = serde_json::to_value(TelemetrySettings::default()).unwrap();
        prior_shape
            .as_object_mut()
            .unwrap()
            .remove("max_sample_deliveries_per_update");
        let restored: TelemetrySettings = serde_json::from_value(prior_shape)
            .expect("the new telemetry delivery budget has a documented default");
        assert_eq!(
            restored.max_sample_deliveries_per_update,
            default_max_sample_deliveries_per_update()
        );

        let mut saved = TelemetrySettings::default();
        saved.max_channels = 8192;
        let mut restored: TelemetrySettings =
            serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
        restored.migrate_persisted();
        assert_eq!(restored.max_channels, 8192);

        let missing_current_deadband = serde_json::json!({
            "default_rate_hz": 5.0,
            "max_channels": 8192,
            "default_retention": 1500,
            "enabled": true
        });
        assert!(
            serde_json::from_value::<TelemetrySettings>(missing_current_deadband).is_err(),
            "a persisted section missing a current field must be rejected, not migrated"
        );

        let invalid_deadband = serde_json::json!({
            "default_rate_hz": 5.0,
            "max_channels": 2048,
            "default_retention": 1500,
            "enabled": true,
            "default_deadband": { "atol": -1.0, "rtol": 0.001 }
        });
        assert!(
            serde_json::from_value::<TelemetrySettings>(invalid_deadband).is_err(),
            "a persisted deadband with an invalid tolerance must be rejected"
        );

        let mut invalid_budget = TelemetrySettings::default();
        invalid_budget.max_sample_deliveries_per_update = 0;
        assert!(invalid_budget.validate_section().is_err());
    }

    #[test]
    fn obsolete_schema_marker_is_rejected() {
        let value = serde_json::json!({
            "default_rate_hz": 10.0,
            "max_channels": 1024,
            "default_retention": 2000,
            "enabled": true,
            "schema_version": 1
        });
        assert!(serde_json::from_value::<TelemetrySettings>(value).is_err());
    }

    #[test]
    fn a_declared_output_waits_for_its_first_sample_without_becoming_failed() {
        let mut app = app();
        let seen = capture(&mut app);
        app.init_resource::<PortRegistry>();
        app.world_mut()
            .resource_mut::<PortRegistry>()
            .register(TEST_DECLARED_OUTPUT_BACKEND);
        let source = app
            .world_mut()
            .spawn((
                TestDeclaredOutput,
                Parameter {
                    name: "fuel".to_string(),
                    source: ChannelSource::Port("value".to_string()),
                    target: None,
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    ..Default::default()
                },
            ))
            .id();

        // The contract exists, but the producer has not published a value yet.
        step_fixed(&mut app, 2);
        assert!(seen.lock().unwrap().is_empty());
        assert!(
            !app.world()
                .entity(source)
                .get::<ChannelClock>()
                .expect("sampling creates a clock")
                .resolve_failed
        );

        // Once the first live value arrives, the same authored channel must
        // sample it; re-authoring the Parameter is not part of the lifecycle.
        app.world_mut().entity_mut(source).insert(TestOutput(3.25));
        step_fixed(&mut app, 2);
        assert_eq!(
            seen.lock().unwrap().last().map(|sample| &sample.value),
            Some(&TelemetryValue::F64(3.25))
        );
    }

    #[test]
    fn no_implicit_port_is_recorded() {
        let mut app = app();
        app.init_resource::<PortRegistry>();
        app.world_mut()
            .resource_mut::<PortRegistry>()
            .register(TEST_OUTPUT_BACKEND);
        let source = app.world_mut().spawn(TestOutput(7.5)).id();

        step_fixed(&mut app, 2);

        let signal = lunco_signal::SignalRef::new(source, "value");
        assert!(
            app.world()
                .resource::<lunco_signal::SignalRegistry>()
                .scalar_history(&signal)
                .is_none(),
            "a port becomes telemetry only after an explicit channel is requested"
        );
    }

    #[test]
    fn duplicate_channel_declarations_are_collapsed() {
        let mut world = World::new();
        let model = world.spawn_empty().id();
        world.spawn(Parameter {
            name: "soc".into(),
            target: Some(model),
            ..Default::default()
        });
        world.spawn(Parameter {
            name: "soc".into(),
            target: Some(model),
            rate_hz: Some(2.0),
            ..Default::default()
        });
        let mut plan = SamplingPlan {
            dirty: true,
            ..Default::default()
        };

        let duplicates = rebuild_sampling_plan(&mut world, &mut plan, usize::MAX);

        assert_eq!(duplicates, 1);
        assert_eq!(plan.channels.len(), 1);
    }

    #[test]
    fn deadline_heap_pops_only_due_channels_in_stable_order() {
        let mut world = World::new();
        let mut heap = BinaryHeap::new();
        for index in 0..8192u64 {
            let entity = world.spawn_empty().id();
            let rank = match index {
                0 => 9,
                1 => 2,
                2 => 5,
                _ => index + 100,
            };
            heap.push(Reverse(ScheduledChannel {
                next_due_t: if index < 3 { 0.5 } else { 2.0 },
                rank,
                entity,
            }));
        }

        let mut due = Vec::new();
        pop_due_channels(
            &mut heap,
            SamplingClockKey::Simulation,
            1.0,
            false,
            &mut due,
        );

        assert_eq!(due.len(), 3, "only the due entries should be visited");
        assert_eq!(
            due.iter()
                .map(|channel| channel.channel.rank)
                .collect::<Vec<_>>(),
            [2, 5, 9],
            "equal-deadline channels must have a stable identity order"
        );
        assert_eq!(heap.len(), 8189);
    }

    #[test]
    fn telemetry_deadlines_do_not_replay_missed_samples_after_clock_jumps() {
        let mut clock = ChannelClock {
            next_due_t: 1.0,
            ..Default::default()
        };

        advance(&mut clock, 10.0, 2.0, false);
        assert_eq!(clock.next_due_t, 10.5);

        advance(&mut clock, 3.0, 2.0, true);
        assert_eq!(clock.next_due_t, 3.5);
    }

    #[test]
    fn a_clock_rewind_is_handled_once_per_resolved_time_snapshot() {
        let mut plan = SamplingPlan::default();
        let clock = SamplingClockKey::Domain(Entity::PLACEHOLDER);

        assert!(!observe_clock_time(&mut plan, clock, 10.0));
        assert!(observe_clock_time(&mut plan, clock, 2.0));
        assert!(
            !observe_clock_time(&mut plan, clock, 2.0),
            "fixed substeps sharing one resolved frame must not repeat rewind samples"
        );
    }

    #[test]
    fn same_port_name_on_different_model_entities_remains_two_channels() {
        let mut world = World::new();
        let left = world.spawn_empty().id();
        let right = world.spawn_empty().id();
        world.spawn(Parameter {
            name: "contact_force".into(),
            target: Some(left),
            ..Default::default()
        });
        world.spawn(Parameter {
            name: "contact_force".into(),
            target: Some(right),
            ..Default::default()
        });
        let mut plan = SamplingPlan {
            dirty: true,
            ..Default::default()
        };

        let duplicates = rebuild_sampling_plan(&mut world, &mut plan, usize::MAX);

        assert_eq!(duplicates, 0);
        assert_eq!(plan.channels.len(), 2);
    }

    /// A sample distinguishes the measured source from the channel that chose
    /// its cadence and retention. The latter lets retention use direct lookup
    /// even when many channel entities target the same rover.
    #[test]
    fn samples_carry_their_producing_channel_entity() {
        let mut app = app();
        let seen = capture(&mut app);
        let rover = app.world_mut().spawn(Port { value: 3.0 }).id();
        let channel = app
            .world_mut()
            .spawn(Parameter {
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                target: Some(rover),
                ..reflect_channel("direct")
            })
            .id();

        step_fixed(&mut app, 1);

        let sample = seen
            .lock()
            .unwrap()
            .first()
            .cloned()
            .expect("the channel must sample its target");
        assert_eq!(sample.source, rover);
        assert_eq!(sample.channel, channel);
    }

    #[test]
    fn a_disabled_channel_emits_nothing() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn((
            Port { value: 1.0 },
            Parameter {
                enabled: false,
                ..reflect_channel("off")
            },
        ));
        step_fixed(&mut app, 8);
        assert!(seen.lock().unwrap().is_empty());
    }

    /// The sampler is exclusive — a scene with no channels must not pay for it.
    #[test]
    fn a_world_with_no_parameters_never_runs_the_sampler() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn(Port { value: 42.0 });
        step_fixed(&mut app, 4);
        assert!(
            seen.lock().unwrap().is_empty(),
            "nothing tagged ⇒ nothing sampled"
        );
    }

    #[test]
    fn a_bound_channel_waits_for_its_clock_domain() {
        let mut app = app();
        let seen = capture(&mut app);
        let domain = app.world_mut().spawn_empty().id();
        let channel = app
            .world_mut()
            .spawn((
                Port { value: 2.5 },
                TimeBinding { domain },
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    ..reflect_channel("bound")
                },
            ))
            .id();

        step_fixed(&mut app, 2);
        assert!(
            seen.lock().unwrap().is_empty(),
            "an unresolved explicit clock must not fall back to world time"
        );
        assert!(
            app.world().entity(channel).get::<ChannelClock>().is_none(),
            "the unresolved channel must not acquire an implicit sampling schedule"
        );

        app.world_mut()
            .entity_mut(domain)
            .insert(lunco_time::TimeDomain::default());
        step_fixed(&mut app, 2);
        let samples = seen.lock().unwrap();
        assert!(matches!(
            samples.last().map(|sample| &sample.value),
            Some(TelemetryValue::F64(value)) if *value == 2.5
        ));
    }

    /// Rate is per channel: a fixed-step channel and a slower channel in the same
    /// world must produce different sample counts.
    #[test]
    fn each_channel_samples_at_its_own_rate() {
        let mut app = app();
        let seen = capture(&mut app);

        app.world_mut().spawn((
            Port { value: 1.0 },
            AdvancesPerFixedStep,
            Parameter {
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..reflect_channel("fast")
            },
        ));
        app.world_mut().spawn((
            Port { value: 1.0 },
            AdvancesPerFixedStep,
            Parameter {
                rate_hz: Some(6.0),
                ..reflect_channel("slow")
            },
        ));

        // ~1 second of sim: 64 fixed steps.
        step_fixed(&mut app, 64);

        let seen = seen.lock().unwrap();
        let fast = seen.iter().filter(|s| s.name == "fast").count();
        let slow = seen.iter().filter(|s| s.name == "slow").count();

        assert!(
            fast > 50,
            "a step-rate channel should sample near every step, got {fast}"
        );
        assert!(
            (4..=9).contains(&slow),
            "a 6 Hz channel should sample ~6× in a sim-second, got {slow}"
        );
        assert!(
            fast > slow * 4,
            "the rates must actually differ: fast={fast} slow={slow}"
        );
    }

    /// A rate above the scene's step rate cannot be honoured — it must clamp, not alias.
    #[test]
    fn a_rate_above_the_fixed_step_is_clamped() {
        let p = Parameter {
            rate_hz: Some(10_000.0),
            ..reflect_channel("greedy")
        };
        let settings = TelemetrySettings::default();
        assert_eq!(effective_rate(&p, &settings, 60.0), Some(60.0));
        assert_eq!(effective_rate(&p, &settings, 1000.0), Some(1000.0));
    }

    /// The engine's own channels ask for a rate the scene has; a rate set on one
    /// of them goes through the check of any authored rate.
    #[test]
    fn an_engine_channel_follows_the_scene_rate() {
        let mut p = Parameter {
            rate_hz: Some(ENGINE_HEALTH_RATE_HZ),
            ..reflect_channel("engine.fps")
        };
        assert_eq!(engine_health_rate(&p, 20.0), Some(20.0));
        assert_eq!(engine_health_rate(&p, 1000.0), Some(ENGINE_HEALTH_RATE_HZ));
        p.rate_hz = Some(100.0);
        assert_eq!(engine_health_rate(&p, 20.0), None);
    }

    /// A non-positive or non-finite explicit rate is rejected rather than silently
    /// replacing an authored value with the subsystem default.
    #[test]
    fn a_nonsense_rate_is_rejected() {
        let s = TelemetrySettings::default();
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            let p = Parameter {
                rate_hz: Some(bad),
                ..reflect_channel("bad")
            };
            assert_eq!(
                effective_rate(&p, &s, 60.0),
                None,
                "rate {bad} must be rejected"
            );
        }
    }

    #[test]
    fn invalid_authored_rate_produces_no_samples() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn((
            Port { value: 1.0 },
            Parameter {
                rate_hz: Some(0.0),
                ..reflect_channel("invalid")
            },
        ));

        step_fixed(&mut app, 4);

        assert!(
            seen.lock().unwrap().is_empty(),
            "an invalid explicit rate must not be replaced by the subsystem default"
        );
    }

    #[test]
    fn invalid_command_rate_does_not_replace_the_existing_setting() {
        let mut app = app();
        app.world_mut().trigger(ControlTelemetry {
            channel: None,
            rate_hz: Some(0.0),
            ..Default::default()
        });
        app.update();

        assert_eq!(
            app.world().resource::<TelemetrySettings>().default_rate_hz,
            TelemetrySettings::default().default_rate_hz
        );
    }

    #[test]
    fn invalid_command_rate_does_not_create_a_channel() {
        let mut app = app();
        let entity = app.world_mut().spawn(Port { value: 1.0 }).id();
        app.world_mut().trigger(ControlTelemetry {
            channel: Some("invalid".to_string()),
            entity: Some(entity),
            reflect: Some("Port.value".to_string()),
            rate_hz: Some(f64::NAN),
            ..Default::default()
        });
        app.update();

        let mut channels = app.world_mut().query::<&Parameter>();
        assert!(
            channels
                .iter(app.world())
                .all(|parameter| parameter.name != "invalid"),
            "an invalid explicit rate must reject channel creation"
        );
    }

    #[test]
    fn invalid_authored_deadband_produces_no_samples() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn((
            Port { value: 1.0 },
            Parameter {
                deadband: Some(-1.0),
                ..reflect_channel("invalid_deadband")
            },
        ));

        step_fixed(&mut app, 4);

        assert!(
            seen.lock().unwrap().is_empty(),
            "an invalid explicit deadband must not be treated as an implicit policy"
        );
    }

    #[test]
    fn invalid_command_deadband_does_not_create_a_channel() {
        let mut app = app();
        let entity = app.world_mut().spawn(Port { value: 1.0 }).id();
        app.world_mut().trigger(ControlTelemetry {
            channel: Some("invalid_deadband".to_string()),
            entity: Some(entity),
            reflect: Some("Port.value".to_string()),
            deadband: Some(f64::NAN),
            ..Default::default()
        });
        app.update();

        let mut channels = app.world_mut().query::<&Parameter>();
        assert!(
            channels
                .iter(app.world())
                .all(|parameter| parameter.name != "invalid_deadband"),
            "an invalid explicit deadband must reject channel creation"
        );
    }

    /// Deadband: a value that isn't moving costs nothing.
    #[test]
    fn a_deadband_suppresses_an_unchanged_value() {
        let mut app = app();
        let seen = capture(&mut app);
        let e = app
            .world_mut()
            .spawn((
                Port { value: 1.0 },
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    deadband: Some(0.5),
                    ..reflect_channel("steady")
                },
            ))
            .id();

        step_fixed(&mut app, 10);
        let after_steady = seen.lock().unwrap().len();
        assert_eq!(
            after_steady, 1,
            "an unchanging value emits ONCE, then goes quiet"
        );

        // Move it past the deadband.
        app.world_mut()
            .entity_mut(e)
            .get_mut::<Port>()
            .unwrap()
            .value = 9.0;
        step_fixed(&mut app, 2);
        assert!(
            seen.lock().unwrap().len() > after_steady,
            "a move beyond the deadband must emit again"
        );
    }

    /// A move SMALLER than the deadband stays suppressed — otherwise the deadband is
    /// just a first-sample filter and buys nothing.
    #[test]
    fn a_move_below_the_deadband_stays_suppressed() {
        let mut app = app();
        let seen = capture(&mut app);
        let e = app
            .world_mut()
            .spawn((
                Port { value: 1.0 },
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    deadband: Some(1.0),
                    ..reflect_channel("jitter")
                },
            ))
            .id();

        step_fixed(&mut app, 4);
        let baseline = seen.lock().unwrap().len();

        app.world_mut()
            .entity_mut(e)
            .get_mut::<Port>()
            .unwrap()
            .value = 1.2;
        step_fixed(&mut app, 4);
        assert_eq!(
            seen.lock().unwrap().len(),
            baseline,
            "a 0.2 move under a 1.0 deadband is noise"
        );
    }

    #[test]
    fn the_default_deadband_suppresses_small_numeric_jitter() {
        let mut app = app();
        let seen = capture(&mut app);
        let e = app
            .world_mut()
            .spawn((
                Port { value: 100.0 },
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    ..reflect_channel("acceleration")
                },
            ))
            .id();

        step_fixed(&mut app, 4);
        let baseline = seen.lock().unwrap().len();

        app.world_mut()
            .entity_mut(e)
            .get_mut::<Port>()
            .unwrap()
            .value = 100.05;
        step_fixed(&mut app, 4);
        assert_eq!(
            seen.lock().unwrap().len(),
            baseline,
            "the shared default must suppress sub-threshold jitter"
        );

        app.world_mut()
            .entity_mut(e)
            .get_mut::<Port>()
            .unwrap()
            .value = 100.2;
        step_fixed(&mut app, 4);
        assert_eq!(
            seen.lock().unwrap().len(),
            baseline + 1,
            "the shared default must retain a meaningful change"
        );
    }

    /// PHASE 2: samples land in the `SignalRegistry` ring buffer — the same store every
    /// plot surface already reads. Retention and plotting come from one wire-up.
    #[test]
    fn samples_are_retained_in_the_signal_ring_buffer() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn((
                Port { value: 3.0 },
                AdvancesPerFixedStep,
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    ..reflect_channel("retained")
                },
            ))
            .id();

        step_fixed(&mut app, 5);

        let signals = app.world().resource::<lunco_signal::SignalRegistry>();
        let sig = lunco_signal::SignalRef::new(e, "retained".to_string());
        let hist = signals
            .scalar_history(&sig)
            .expect("the sample must be retained");
        assert!(
            hist.len() >= 2,
            "several fixed steps ⇒ several retained samples"
        );
        assert!(
            hist.iter().next().unwrap().value >= 3.0,
            "the advancing test source must retain its initial value range"
        );
        // Unit metadata rides along so a plot can label its axis.
        assert_eq!(signals.meta(&sig).unwrap().unit.as_deref(), Some("A"));
    }

    /// Retention is PER CHANNEL and bounds memory: a channel capped at N samples must
    /// never hold more, however long it runs.
    #[test]
    fn retention_bounds_the_ring_buffer() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn((
                Port { value: 1.0 },
                AdvancesPerFixedStep,
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    retention: Some(3),
                    ..reflect_channel("capped")
                },
            ))
            .id();

        step_fixed(&mut app, 20);

        let signals = app.world().resource::<lunco_signal::SignalRegistry>();
        let sig = lunco_signal::SignalRef::new(e, "capped".to_string());
        assert_eq!(
            signals.scalar_history(&sig).unwrap().len(),
            3,
            "a retention of 3 must hold exactly 3, no matter how many steps elapse"
        );
    }

    /// A despawn turns a channel inactive; mission history remains available for
    /// graphing and export after the live source is gone.
    #[test]
    fn despawning_a_channel_retains_inactive_history() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn((
                Port { value: 1.0 },
                Parameter {
                    rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                    ..reflect_channel("doomed")
                },
            ))
            .id();
        step_fixed(&mut app, 3);
        let sig = lunco_signal::SignalRef::new(e, "doomed".to_string());
        assert!(
            app.world()
                .resource::<lunco_signal::SignalRegistry>()
                .scalar_history(&sig)
                .is_some()
        );

        app.world_mut().entity_mut(e).despawn();
        app.update();

        assert!(
            app.world()
                .resource::<lunco_signal::SignalRegistry>()
                .scalar_history(&sig)
                .is_some(),
            "a despawned channel retains its mission history"
        );
        assert!(
            !app.world()
                .resource::<lunco_signal::SignalRegistry>()
                .is_active(&sig),
            "the source must be marked inactive"
        );
    }

    /// PHASE 3: one command controls the subsystem. `None` fields leave things unchanged.
    #[test]
    fn control_telemetry_retunes_a_named_channel() {
        let mut app = app();
        app.world_mut().spawn((
            Port { value: 1.0 },
            Parameter {
                rate_hz: Some(60.0),
                ..reflect_channel("tunable")
            },
        ));
        app.update();

        app.world_mut().trigger(ControlTelemetry {
            channel: Some("tunable".to_string()),
            rate_hz: Some(2.0),
            retention: Some(50),
            ..Default::default()
        });
        app.update();

        let mut q = app.world_mut().query::<&Parameter>();
        let p = q.iter(app.world()).find(|p| p.name == "tunable").unwrap();
        assert_eq!(p.rate_hz, Some(2.0));
        assert_eq!(p.retention, Some(50));
        assert!(p.enabled, "an untouched (None) field must be left alone");
    }

    /// `channel: None` addresses the SUBSYSTEM — the master switch, not a channel.
    #[test]
    fn control_telemetry_with_no_channel_sets_subsystem_defaults() {
        let mut app = app();
        app.update();

        app.world_mut().trigger(ControlTelemetry {
            channel: None,
            enabled: Some(false),
            rate_hz: Some(4.0),
            ..Default::default()
        });
        app.update();

        let s = app.world().resource::<TelemetrySettings>();
        assert!(!s.enabled);
        assert_eq!(s.default_rate_hz, 4.0);
    }

    #[test]
    fn control_telemetry_can_set_the_shared_deadband_defaults() {
        let mut app = app();
        app.world_mut().trigger(ControlTelemetry {
            channel: None,
            atol: Some(0.01),
            rtol: Some(0.02),
            ..Default::default()
        });
        app.update();

        let settings = app.world().resource::<TelemetrySettings>();
        assert_eq!(settings.default_deadband.atol, 0.01);
        assert_eq!(settings.default_deadband.rtol, 0.02);
    }

    /// The master switch actually stops sampling — not just a flag nobody reads.
    #[test]
    fn disabling_the_subsystem_stops_every_channel() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn((
            Port { value: 1.0 },
            Parameter {
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..reflect_channel("live")
            },
        ));
        step_fixed(&mut app, 3);
        assert!(!seen.lock().unwrap().is_empty());

        app.world_mut().resource_mut::<TelemetrySettings>().enabled = false;
        let before = seen.lock().unwrap().len();
        step_fixed(&mut app, 8);
        assert_eq!(
            seen.lock().unwrap().len(),
            before,
            "the master switch must actually stop it"
        );
    }

    /// A client can now AUTHOR a channel through the API — the thing whose absence forced
    /// every external watcher to poll from outside (the MCP `watch_ports` loop).
    #[test]
    fn control_telemetry_can_create_a_channel_on_an_entity() {
        let mut app = app();
        let seen = capture(&mut app);
        let e = app.world_mut().spawn(Port { value: 7.0 }).id();

        app.world_mut().trigger(ControlTelemetry {
            channel: Some("watched".to_string()),
            entity: Some(e),
            reflect: Some("Port.value".to_string()),
            unit: Some("A".to_string()),
            rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
            ..Default::default()
        });
        step_fixed(&mut app, 2);

        // The channel is its OWN entity targeting the rover — not a component on it, because a
        // Component would cap the rover at one channel.
        let mut q = app.world_mut().query::<&Parameter>();
        let p = q
            .iter(app.world())
            .find(|p| p.name == "watched")
            .expect("the channel must be authored");
        assert_eq!(
            p.target,
            Some(e),
            "the channel must point at what it measures"
        );
        assert!(p.enabled, "a channel someone explicitly asked for is live");

        let seen = seen.lock().unwrap();
        let s = seen
            .first()
            .expect("the created channel must actually sample");
        assert_eq!(s.value, TelemetryValue::F64(7.0));
        assert_eq!(s.source, e);
    }

    /// Re-pointing a channel at a different source must NOT inherit the old one's cached
    /// port handle or deadband reference — a stale `ResolvedPort` would read the wrong slot.
    #[test]
    fn recreating_a_channel_drops_its_stale_clock_state() {
        let mut app = app();
        let e = app.world_mut().spawn(Port { value: 1.0 }).id();
        app.world_mut().trigger(ControlTelemetry {
            channel: Some("c".to_string()),
            entity: Some(e),
            reflect: Some("Port.value".to_string()),
            rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
            ..Default::default()
        });
        step_fixed(&mut app, 3);
        let chan = {
            let mut q = app.world_mut().query::<(Entity, &Parameter)>();
            q.iter(app.world())
                .find(|(_, p)| p.name == "c")
                .map(|(e, _)| e)
                .expect("channel entity")
        };
        assert!(app.world().entity(chan).contains::<ChannelClock>());

        // Re-point the SAME channel at a different source.
        app.world_mut().trigger(ControlTelemetry {
            channel: Some("c".to_string()),
            entity: Some(e),
            port: Some("some_port".to_string()),
            ..Default::default()
        });
        app.update();

        let mut q = app.world_mut().query::<(Entity, &Parameter)>();
        let n = q.iter(app.world()).filter(|(_, p)| p.name == "c").count();
        assert_eq!(
            n, 1,
            "a re-point must retune the channel, not spawn a second one"
        );

        // The sampler legitimately re-adds a FRESH clock — what must not survive is the OLD
        // one's state: a `ResolvedPort` pointing at the previous source's slot, and a deadband
        // reference taken from a value this channel no longer reads.
        if let Some(clock) = app.world().entity(chan).get::<ChannelClock>() {
            assert!(
                clock.resolved.is_none(),
                "a stale resolved port slot must not survive a re-point"
            );
            assert!(
                clock.last_emitted.is_none(),
                "a stale deadband reference must not survive a re-point"
            );
        }
        assert!(matches!(
            app.world().entity(chan).get::<Parameter>().unwrap().source,
            ChannelSource::Port(_)
        ));
    }

    #[test]
    fn direct_parameter_changes_reset_sampling_state() {
        let mut app = app();
        let seen = capture(&mut app);
        let channel = app
            .world_mut()
            .spawn((
                Port { value: 1.0 },
                Parameter {
                    deadband: Some(1.0),
                    ..reflect_channel("old_name")
                },
            ))
            .id();

        step_fixed(&mut app, 2);
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|sample| sample.name == "old_name"),
            "the original declaration must sample"
        );

        app.world_mut()
            .entity_mut(channel)
            .get_mut::<Parameter>()
            .expect("channel parameter")
            .name = "new_name".to_string();

        step_fixed(&mut app, 1);

        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|sample| sample.name == "new_name"),
            "a changed declaration must not inherit the old deadband reference"
        );
        let clock = app
            .world()
            .entity(channel)
            .get::<ChannelClock>()
            .expect("the changed channel must receive fresh sampling state");
        assert!(clock.last_emitted.is_some());
    }

    /// THE REASON A CHANNEL CAN TARGET ANOTHER ENTITY. `Parameter` is a Component, so an
    /// entity carries at most ONE — putting the channel on the rover would cap the rover at a
    /// single watched value. "Watch three ports on this rover" must be representable.
    #[test]
    fn one_entity_can_carry_many_channels() {
        let mut app = app();
        let seen = capture(&mut app);
        let rover = app.world_mut().spawn(Port { value: 5.0 }).id();

        for name in ["a", "b", "c"] {
            app.world_mut().trigger(ControlTelemetry {
                channel: Some(name.to_string()),
                entity: Some(rover),
                reflect: Some("Port.value".to_string()),
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..Default::default()
            });
        }
        step_fixed(&mut app, 2);

        let seen = seen.lock().unwrap();
        for name in ["a", "b", "c"] {
            let s = seen
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("channel {name} must sample"));
            assert_eq!(
                s.source, rover,
                "every channel must report the MEASURED entity"
            );
            assert_eq!(s.value, TelemetryValue::F64(5.0));
        }

        // …and each keeps its own ring buffer, keyed by (measured entity, name).
        let signals = app.world().resource::<lunco_signal::SignalRegistry>();
        for name in ["a", "b", "c"] {
            assert!(
                signals
                    .scalar_history(&lunco_signal::SignalRef::new(rover, name.to_string()))
                    .is_some(),
                "channel {name} must retain its own history"
            );
        }
    }

    /// Removing one channel keeps its own history inactive and does not affect
    /// siblings on the same rover.
    #[test]
    fn removing_one_channel_leaves_its_siblings_alone() {
        let mut app = app();
        let rover = app.world_mut().spawn(Port { value: 2.0 }).id();
        for name in ["keep", "drop"] {
            app.world_mut().trigger(ControlTelemetry {
                channel: Some(name.to_string()),
                entity: Some(rover),
                reflect: Some("Port.value".to_string()),
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..Default::default()
            });
        }
        step_fixed(&mut app, 2);

        let doomed = {
            let mut q = app.world_mut().query::<(Entity, &Parameter)>();
            q.iter(app.world())
                .find(|(_, p)| p.name == "drop")
                .map(|(e, _)| e)
                .expect("channel entity")
        };
        app.world_mut().entity_mut(doomed).despawn();
        app.update();

        let signals = app.world().resource::<lunco_signal::SignalRegistry>();
        assert!(
            signals
                .scalar_history(&lunco_signal::SignalRef::new(rover, "keep".to_string()))
                .is_some(),
            "a sibling channel's history must survive — this is why removal is per-signal, not drop_entity"
        );
        assert!(
            signals
                .scalar_history(&lunco_signal::SignalRef::new(rover, "drop".to_string()))
                .is_some(),
            "the removed channel's history remains available"
        );
        assert!(
            !signals.is_active(&lunco_signal::SignalRef::new(rover, "drop".to_string())),
            "the removed channel is inactive rather than erased"
        );
    }

    /// PHASE 5: the shared engine-health publication is a telemetry channel. FPS stops
    /// being a number that can only ever reach a HUD, and becomes subscribable /
    /// retained / plottable / queryable like any other channel.
    #[test]
    fn published_engine_health_can_be_a_telemetry_channel() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut()
            .resource_mut::<lunco_core_runtime::EngineHealthSnapshot>()
            .fps = Some(59.5);
        app.world_mut()
            .resource_mut::<lunco_core_runtime::EngineHealthSnapshot>()
            .raw_frame_time_ms = Some(23.5);
        app.world_mut().spawn((Parameter {
            name: "engine.fps".to_string(),
            unit: "1/s".to_string(),
            source: ChannelSource::Diagnostic("fps".to_string()),
            rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
            target: Some(Entity::PLACEHOLDER),
            ..Default::default()
        },));
        app.world_mut().spawn((Parameter {
            name: "engine.frame_time".to_string(),
            unit: "ms".to_string(),
            source: ChannelSource::Diagnostic("frame_time".to_string()),
            rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
            target: Some(Entity::PLACEHOLDER),
            ..Default::default()
        },));

        step_fixed(&mut app, 2);

        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|sample| {
            sample.name == "engine.fps" && sample.value == TelemetryValue::F64(59.5)
        }));
        assert!(seen.iter().any(|sample| {
            sample.name == "engine.frame_time" && sample.value == TelemetryValue::F64(23.5)
        }));
    }

    /// A diagnostic that doesn't exist must not spam or panic — the channel is simply
    /// silent. (A headless server links `bevy_diagnostic` but nobody adds
    /// `FrameTimeDiagnosticsPlugin` there.)
    #[test]
    fn a_missing_diagnostic_is_silent_not_fatal() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn(Parameter {
            name: "engine.fps".to_string(),
            source: ChannelSource::Diagnostic("fps".to_string()),
            rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
            ..Default::default()
        });
        step_fixed(&mut app, 4);
        assert!(seen.lock().unwrap().is_empty());
    }

    /// A host without frame diagnostics does not advertise frame channels.
    #[test]
    fn engine_health_channels_are_not_published_without_diagnostics() {
        let mut app = app();
        app.update();
        let mut q = app
            .world_mut()
            .query::<(&EngineHealthChannel, &Parameter)>();
        assert!(
            q.iter(app.world())
                .all(|(_, p)| p.name != "engine.fps" && p.name != "engine.frame_time")
        );
    }

    /// Samples carry `sim_secs` — the timebase you can actually difference. `timestamp`
    /// (Julian Date) has ~86 µs of f64 resolution left and must not be used for Δt.
    #[test]
    fn samples_carry_a_precise_simulation_timebase() {
        let mut app = app();
        let seen = capture(&mut app);
        app.world_mut().spawn((
            Port { value: 1.0 },
            AdvancesPerFixedStep,
            Parameter {
                rate_hz: Some(lunco_core_runtime::DEFAULT_SIMULATION_HZ),
                ..reflect_channel("t")
            },
        ));

        step_fixed(&mut app, 6);

        let seen = seen.lock().unwrap();
        assert!(seen.len() >= 2);
        let dt = seen[1].sim_secs - seen[0].sim_secs;
        assert!(
            dt > 0.0 && dt < 1.0,
            "consecutive samples must be separated by a real, positive Δt, got {dt}"
        );
        assert!(seen.windows(2).all(|samples| {
            samples[1].sim_tick > samples[0].sim_tick && samples[1].sim_secs > samples[0].sim_secs
        }));
    }
}
