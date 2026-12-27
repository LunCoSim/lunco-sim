# Telemetry subsystem

> Status: Active · Audience: contributors on telemetry channels, plots, and the status bus
>
> Phases 0–5 are built. This document describes the current ownership and invariants.

The built subsystem provides explicit `ChannelSource` declarations, per-channel rate and
deadband, clock binding via `TimeBinding`, persisted `TelemetrySettings`, retained scalar
history, the query/subscription API, engine diagnostics admitted as channels, and
`SampledParameter::sim_secs`/`source` identity.

Sampling reads remain tick-bound so every value carries its source `sim_tick` and domain
time. The sampler queues immutable samples; bounded subscriber, logging, and history
fan-out runs in the plugin-owned `Telemetry` cycle in `PostUpdate`, after the fixed
simulation. `max_sample_deliveries_per_update` caps observer work per frame. Its queue is
bounded by that budget times the shared maximum fixed-step burst. When sustained load fills
the queue, the oldest non-authoritative samples are dropped, the dropped total is retained,
and one warning is emitted for the overload episode. Scene transitions also discard pending
samples from the outgoing Twin and count them as drops, so delayed delivery cannot leak data
into the next Twin. These boundaries can leave visible gaps in telemetry history while the
physics tick continues independently. The sampler itself still reads live ECS/port state in
an exclusive fixed pass; moving immutable source preparation off-thread does not permit
reading live simulation state asynchronously. An unbound channel uses the mission's
`SimTick` time. A channel with `TimeBinding` samples only when that exact domain is present
in `ResolvedDomains`; the owner reports an unavailable domain and skips the channel rather
than substituting world time.

The one-line thesis: telemetry history is shared, bounded, and policy-driven. Modelica runtime
state is retained by the render-free Modelica projection; authored channels use the same
registry, so inspectors, APIs, recorders, and plots never depend on one another's UI state.

The `SimulationTimingProfile` query is an on-demand, bounded runtime diagnostic
alongside the channel catalog and history API. `lunco-time` records the complete
synchronous `FixedMain` tick and fixed-loop service at monotonic clock boundaries
into preallocated 240-sample rings. Fixed-loop service includes ordinary and
opportunistic completion service, with render-only waiting outside its timer.
The query exposes tick service and rate-derived
service-budget percentiles, fixed steps per app update, requested and achieved
transport rate, and retained pending
simulation duration (`fixed_loop.latest_pending_simulation_secs`, including
whole ticks and fractional overstep). The separate max-delta fields detect
simulation-time demand clipped if a consumer changes virtual-clock admission;
the time owner admits the complete running delta. The achieved rate uses the
same scene-owned one-second completed-tick measurement as the Time menu and
is unavailable while paused, under a manual clock, or before a new window
settles. The query computes
percentiles only when a client asks, emits no per-tick events, and does not feed
these wall-clock observations back into causal state. Use it with the
`engine.frame_time` channel: the profile explains fixed-loop service, while frame
history includes the rest of the app update. Clipped simulation-time demand is
wall time already excluded, distinct from the pending duration that the fixed
owner retains and drains after admission or budget holds.

Simulation start, user pause/unpause and scene stop are discrete time-owner
facts, projected by `lunco-telemetry-core` to stamped Info events rather than
sampled channels. The presentation bridge consumes the typed facts directly
for Recent Events; other high-volume Info telemetry remains outside that
history. See [the time-owner lifecycle contract](19-unified-time-and-clock.md#1-master-time-and-transport)
for admission, teardown and rejection semantics.

### Identity, ownership, and labels

`SignalRef { entity, path }` is the identity used by the registry, history, APIs, and saved
bindings. It is never replaced by a display name. Producers attach `SignalMeta::group_path`
from the composed USD ownership graph, so a generated solver variable can be shown under the
authored prim that owns it without copying or renaming the model's state. `SignalExposure` then
controls the normal operator catalog: canonical network values and authored member outputs are
public, while complete runtime/model state remains available through the explicit model-variable
inspection view. Generated Modelica channels also carry the source asset, fully qualified class,
member variable, and canonical USD-facing name in `SignalMeta`; the browser and
`ListTelemetryChannels` expose those fields rather than asking a consumer to infer a component
from a generated solver spelling. When a member output is also promoted to a network boundary,
the boundary channel is the single public representation; its generated member alias stays
internal so one physical value cannot appear twice. The alias remains retained and queryable for
diagnostics, with the canonical relationship shown in its metadata.

Compound values use the same producer-owned metadata. `SignalMeta::presentation` is
`SignalPresentation::Component { group, component }` for an axis, tensor, or quaternion member,
or `SignalPresentation::Summary { group, label, formula }` for a derived headline such as speed.
The scalar `SignalRef` addresses and histories remain unchanged; the telemetry browser uses the
typed relationship to place components and summaries under one semantic group, while the query
API exposes the metadata for other clients. Producers therefore define the unit, frame, and
summary meaning once, and no UI parses channel names to reconstruct vectors.

Units follow the same rule. `SignalMeta::unit` is the unit the value is computed and stored in;
`SignalMeta::display_unit` is the unit its producer asks presentations to use. Modelica
participants take both from the checked DAE (`unit` and the standard `displayUnit` attribute),
and `ListTelemetryChannels` publishes them as `unit` and `display_unit`. Values are never rescaled
in the registry: a presentation converts at its own boundary through the shared UCUM catalog
(`lunco://scripting/tools/engineering_units`, `convert_ucum`), as the Crater Cup HUD does, and
never infers a unit from a channel name. Plots follow the same boundary: a configurer passes
`engineering_units::plot_units(unit, display_unit)` (display unit first, then every compatible
catalog unit) to `ConfigureSignalGrid`/`ConfigureLinePlot`, and the line plot applies the
selected linear transform on its series worker and offers the others in its unit picker.

Retained history whose publisher has disappeared is not part of the normal live telemetry
tree. The browser defaults to current publishers and exposes archived history only through
an explicit display setting; `ListTelemetryChannels` keeps the `active` field so API clients
can make the same live-versus-history choice without guessing from names.

For a producer with a `GlobalEntityId`, `SignalRegistry` captures that owner when the signal is
first retained. The query and export surfaces use the captured owner before consulting the live
ECS component, so an archived network channel keeps its original `api/<GlobalEntityId>:<name>`
key after the source despawns. Session-local producers remain keyed by their live
`Entity::to_bits()` identity. Producers must associate the owner at the retention boundary;
consumers must not reconstruct archived ownership from a missing entity or a display label.

Modelica runtime telemetry caches each session's `SignalRef` by solver variable name. Its
`record_scalar_at_rate` path borrows that identity for existing channels, so steady samples do
not rebuild or clone an owned signal path. The registry clones the key only when it first
creates the channel. A new solver session archives the prior channel identities.
Variables absent from the replacement remain inactive with their retained history;
returning variables begin a fresh history when their first valid sample is admitted.
Modelica reuses owner publication only for variables that have retained a scalar
sample. Until that first admission, it continues to associate through the registry;
preparing an owner or metadata alone does not establish a retained channel. A session
compares the live `GlobalEntityId` and the registry's catalog revision once per
batch; unchanged admitted channels skip repeated owner-map lookups. New variables,
source-owner changes and catalog edits publish through the registry again. This
includes removal/re-admission: prior scalar retention cannot establish that a
removed wire owner still exists. A changed batch invalidates each channel's
publication flag, including channels skipped for invalid values or capacity.
Only actual owner association acknowledges that channel. Session reset clears
the publication cursor, and absent live ownership preserves the registry's
archived identity.
Rate admission, backwards-time clearing and append share one mutable history lookup.
Rejected samples leave history capacity, publisher activity and catalog revision unchanged;
accepted samples apply retention and reactivate archived publishers at that same boundary.

Modelica and physics channel admission use the registry's live scalar count.
Below the configured limit, append can admit either a new or an existing history; the
producer reads the resulting count after an accepted sample. At the limit,
it checks live history existence so existing channels continue recording while
new channels are rejected. Cached producer identities do not authorize a new
history after removal, and lowering the limit does not evict existing history.

The physics producer separates listing from recording. Every channel of a moving
body or raycast wheel is admitted with its metadata and an empty history, so the
catalog, the browser and `ListTelemetryChannels` show it. Samples are recorded only
for channels somebody reads: the producer turns on
`SignalRegistry::track_history_reads` and takes the reads once per fixed step. A
`QueryTelemetryHistory`, an `ExportTelemetryRecording` and the window's signal
demand are all `scalar_history` reads. The first sample is taken on the step that
sees the read, later ones at the telemetry rate, and the channel stays recorded for
as long as its source lives. A history therefore starts at its first read: to export
a run, read or export its channels before the run. Authored, Modelica and
engine-health channels record without a read.

`ScalarHistory` moves each completed tail into a shared immutable chunk.
The registry slot sets the first chunk length between one and 256 samples.
Synchronous channels therefore reach their subsequent 256-sample boundaries
on different recording ticks. The first allocation holds at most four samples
and grows toward that first boundary as samples arrive. Later tails reserve
one chunk on first use, bounded by logical retention. A fully expired buffer
can become the next tail when no snapshot references it. Snapshots share
completed chunks and copy the open tail. Eviction observes each chunk's actual
length and preserves the original samples in chronological order. Clearing a
history restarts its first chunk.

The telemetry browser owns a persistent presentation index. `SignalRegistryPlugin` publishes
coalesced `SignalDescriptorsChanged` notifications for channel admission, metadata changes,
activation/archive transitions, and removal. Samples and API owner association do not dirty
browser descriptors. Readers consume notifications independently, including while their panels
are hidden. After scene admission the browser enumerates scalar identities once and prepares
the index in the background whether or not its panel is visible, so opening Analyze shows
ready rows without a second scan; subsequent work comes from changed identities and a reverse index of affected owner ancestors. Changes to owner
labels, hierarchy, or USD paths enqueue only dependent channels after comparing consumed
facts against committed and in-flight snapshots; rewriting unchanged facts does no work.

Each worker batch captures at most 64 descriptors and their ancestor facts, then prepares row
lineage and search text on the async-compute pool. The app commits those rows into the existing
tree, updates only affected alias groups and paths, and prunes empty branches. Cached ancestor facts are released when their last dependent
channel leaves the index. A superseded row
is skipped individually; unrelated results still commit. Incoming changes queue another patch
rather than restarting a full catalog build. Unaffected row descriptors and label/value caches
remain retained. View caches compare selected entity identities and their current USD paths.
Selection changes only the view's focus membership and visible-row index;
they do not prepare descriptors or replace the domain tree. Live sample values are read from
`SignalRegistry` for the listed rows, ten times a second while the panel is on screen.

“Preparing telemetry channels” appears only before the first rows are available. Existing rows
remain available throughout descriptor updates. Scene retirement cancels workers, clears the
index and dependency maps, and advances the presentation key so panel caches cannot display
an outgoing scene. The chosen channel and the listed rows live in the registered
`TelemetryBrowserState` resource, so teardown releases them immediately even
while the panel is hidden. Display preferences
retain their application lifetime. `InspectTelemetryCatalog` exposes read-only queue state, indexed/displayed
counts, preparation counters, and capture/worker/commit timings. Its optional `signal` parameter
returns matching descriptors with explicit entity identities, including multiple owners of the
same path. `scripts/api/test_telemetry_catalog.py` drives an owned production session and uses
`assets/scripting/tests/test_telemetry_catalog.rhai` for verdicts on admission, repeated metadata
changes, selection, steady samples, and a missing-channel negative case.

`ScalarHistory` stores completed retention blocks as immutable shared chunks and keeps only a
bounded tail mutable. `snapshot()` shares completed chunks and copies that tail; plot workers
flatten the snapshot and derive their point buffers off the UI frame, including decimation
where the plot needs it. Ring eviction, resize, clear, and ordered iteration remain owned by
`SignalRegistry`. This keeps a history refresh from copying the full retention window
synchronously when Builder plots update.

### Archived history is not automatically stale

An archived row means that its publisher was removed within the current scene;
its samples remain available until that scene ends. The
`SignalRegistry` is an in-memory, bounded mission-history store: it is not persisted across
application restarts, and each row retains its `(entity, path)` identity, metadata, and
sample-capacity boundary. A valid archived history therefore remains queryable for review
after its live publisher is gone, while the normal browser hides it by default.

Scene replacement, clear, restart and active Twin closure retire every scene-owned
history, type, metadata entry and captured wire owner. `SignalRegistryPlugin`
registers this lifetime through `AppSceneExt::init_scene_resource`; producers
default to scene ownership without individual cleanup handlers. Explicit
`retain_across_scenes` registration preserves application channels such as FPS
and frame time. Registry removal notifications update all readers, including
hidden browser indexes, without resetting the catalog revision.
Channel deadlines, port-resolution caches and deadband references reset even
on surviving application declarations, so a replacement clock cannot inherit
an outgoing scene's future sampling deadline. Source removal
inside the same scene marks history inactive; it does not by itself end the
scene's mission record. The production Twin retirement gate checks catalog and
history removal on switching, reopening, scene loading and restart, and checks
preservation after a rejected replacement.
Its application-channel clock checks wait for post-selection sample delivery;
scene projection readiness does not require a fixed sample to have landed yet.

Modelica telemetry retains each channel's typed document owner separately from
its live producer cache. `DocumentClosed` removes exactly that document's signal
references, including archived sources, while unrelated channels remain. This
also covers Twin document closure without a global scene transition. Ordinary
source removal within an open document retains the scene's archived record.
Scene-cache retirement sets a one-shot refresh request: surviving paused editor
solvers republish their current sample and metadata without stepping or resuming.
The refresh request is consumed once, so idle presentation does not poll solvers.

Experiment playback is a separate producer: its entity map is a registered scene
resource and its entities carry `SceneOwned`. Scene reload drops the transient
playback; document closure drops that document's playback signals and entity.
Completed experiment trajectories remain queryable from experiment history.

Scene-derived presentation state lives in registered scene resources, so final
scene-resource retirement drops it even while its panel is hidden; layout
preferences and saved plot configurations retain their application lifetime.

The telemetry browser, plot controls, legends, and exports all label channels through
`lunco_viz::signal::display_channel_label`, which uses the same identifier humanizer and
ownership-relative shortening. Unit metadata removes redundant `_v`, `_a`, `_w`, and `_ah`
suffixes from operator labels, while standard Modelica electrical connector fields are presented
as `pin voltage` and `pin current`; their exact `p.v`/`p.i` identities remain in the tooltip,
API `name`, and model-variable metadata. Generated member variables receive the declaration's
units and descriptions through the existing Modelica source projection before they enter the
shared registry. The generated-name setting only selects the presentation projection; it never
changes identity, history, bindings, or the USD/Modelica model. `SignalExposure` is the
authoritative internal/public distinction: the telemetry browser applies the shared theme's
internal-state styling once in its legend and to internal row labels, without appending a
category suffix to every label. Exact generated names remain available through the existing
detail and generated-name views. A new producer therefore supplies
ownership and source metadata once and does not need a second naming table in those surfaces. A
runtime-authored compact surface may additionally opt a declaration into its
operator summary with the standard USD `ui:displayName`; the USD projector carries that explicit
label through the existing generic `Callsign` marker. This is membership and authoring data, not a
second name heuristic: declarations without it remain in the full telemetry catalog, and the
catalog's labels still use `display_channel_label`.

Browser rows allocate the latest value and unit from the right edge before
the channel name and tree indentation. The value column keeps the theme's
window padding inside the visible clip, including when toolbar controls widen
the scroll content. Each row owns an explicit rectangle so parent justification
cannot widen or shift its cells.
Values stay on one line when the panel narrows; names truncate and indentation
is bounded by the remaining label area. Long units truncate before consuming
the value's measured width.

---

## 0. What is true today (verify before trusting)

| | today |
|---|---|
| Channel declaration | `lunco_telemetry_core::Parameter { name, unit, source, target, rate_hz, enabled, deadband, retention }` — a `Reflect` Component with `ReflectDefault`, so scripts can author it via `add(id, "Parameter", #{…})`; USD uses `LunCoTelemetryAPI`. A declaration on a prim with its own sampled port may omit `lunco:telemetry:target` and self-target; otherwise its optional target relationship names exactly one composed measured prim. Missing, multiple, or unresolved targets are runtime diagnostics and USD lint errors. Referenced component relationships stay on the stable assembly prim, while a variant deactivates an absent realization through standard USD `active` authoring. |
| Sampling | `lunco-telemetry::sample_parameters` — reflection-driven, exclusive `&mut World`, `FixedLast` after fixed-cycle verification |
| **Rate** | Per-channel `rate_hz` in the channel's bound simulation clock; the live simulation rate is the execution ceiling |
| Transport | `SampledParameter` (pull/continuous) and `TelemetryEvent` (push/discrete) — Bevy events; both carry the simulation seconds and fixed tick used to correlate records |
| Subscription | `lunco_api::subscription` with explicit name/severity/rate filtering |
| Retention | `lunco_signal::SignalRegistry` scalar histories, with per-channel retention and deadband |
| Unsubscribe | `UnsubscribeTelemetry` owns subscription lifecycle explicitly |

`TelemetryRetentionPlugin` owns the persisted sampling settings and shared
`SignalRegistryPlugin`. Both the full sampler and Modelica's render-free
projection install this capability once. Standalone Modelica hosts therefore
retain the same histories as the full simulation. Native and browser workers
publish current observations through checked results; UI surfaces read the
registry and do not maintain or write a second live history.

`LunCoTelemetryPlugin` is registered in the shared simulation composition.
Sampling is `run_if`-gated on a `Parameter` existing and runs on the fixed
clock. On a completed interval the exclusive sampler checks one deadline heap per
active clock and pops only due channels. A rejected, unintegrated interval
leaves channel deadlines and numerical history unchanged. It can still produce
discrete fault events. The sampler reads live
ECS/port state only for those channels, then queues immutable, tick-stamped
samples for bounded `PostUpdate` delivery, so retention, subscriber, and logging
observers do not run inline with physics. Plan rebuilds sort declarations by
stable source/channel identity; due records are merged in that same order before
they enter the bounded queue. A backward clock move resets that lane's cadence
and emits at most once for a resolved time snapshot. The fixed pass still visits
active clock lanes, and end-to-end observer throughput and physics tick cost
remain to be measured.

`lunco-telemetry-core` owns the transport-neutral telemetry contracts
(`TelemetryEvent`, `SampledParameter`, `Parameter`, `ChannelSource`, and their
typed values), the shared reflection registrations, and the black-box event
logger. It also projects generic core facts such as command occurrences and
runtime errors into the telemetry bus. `lunco-telemetry` owns sampling cadence,
settings, retention, and query/history integration. The dependency direction is
deliberate: `lunco-core` emits generic facts and does not depend on telemetry;
the telemetry crates consume those facts.

The black-box console logger is a bounded presentation, not the recorder.
Scenarios and API telemetry subscriptions receive every event with its full
typed payload. Recording is opt-in and separate: `blackbox.jsonl` in settings
(default off) makes `lunco-telemetry` write every event's full typed payload as
one compact JSON object per line to `logs/blackbox-<session>.jsonl` under the
user config directory, through `lunco-storage`. It shares no path with the
console: silencing the console does not change the file, and the file never
applies repeat suppression or truncation. Continuous samples are not recorded
(they stay on the bus and the subscription), and the file stops at its
`jsonl_max_bytes` cap rather than filling the disk.

The console gets one line per event under the log target `blackbox::<event name>`:
`[BLACKBOX] EVENT: name=…, severity=…, data=…, sim_secs=…, sim_tick=…`. The
`data` field is a bounded summary: a uniform array prints as `[24× 0]`, a large
map of strings as a value histogram (`{250 keys: running=118 waiting=62 …}`),
and a payload that would make the event line longer than 200 characters ends in
an explicit `…(+N chars)` marker. An event whose emitter repeats the last printed payload is not printed
again; the next change carries `hidden_repeats=N`, and scene teardown reports
repeats still pending. Mechanical events (`cmd:*`, `key:*`, `link.*` and the raw
`scene.pointer` observation) log at debug. Use `RUST_LOG=info,blackbox=warn` to
silence the console stream, `RUST_LOG=info,blackbox=debug` to include
mechanical events, or name one event: `blackbox::site.status=warn` hides it and
`blackbox::scene.pointer=debug` shows it. Read full payloads through an API telemetry subscription.
The console layer omits INFO-level span context, which is kept for Tracy, and
prints a message with line breaks, such as a CSS parser warning, on one line
with `⏎` at each break.

Discrete producers emit `TelemetryEvent`. The telemetry owner stamps a copy
and dispatches `StampedTelemetryEvent`, whose payload cannot be constructed by
subscribers. Rust observers subscribe to that stamped boundary; Rhai and API
consumers still receive the same telemetry payload. This two-stage dispatch
ensures that subscribers registered before the telemetry plugin also see the
authoritative clock. Sibling Bevy observers have no registration-order contract,
so a mutating stamp observer on the subscriber event cannot establish it.

Every event and continuous sample is stamped at the shared `SimTick` boundary
from `MissionClock`. `timestamp` is the derived TDB epoch for calendar labels;
`sim_secs` is the precise plotting/differencing timebase and `sim_tick` is the
integer correlation key. Producers may run in `Update`, `FixedUpdate`, or an
observer, but telemetry never derives time from render cadence or a wall-clock
accumulator. Parameter and native physics collection both run after fixed-cycle
verification. Modelica collection uses the solver's landed simulation time.

### Physics and UI cost contract

`TelemetryEvent` callbacks used by Rhai keep the deterministic producer stamp and
are delivered in the declared simulation event phase. Log formatting, API
subscription fan-out, serialization, and persistence consume an observation copy
outside the fixed physics transaction. Continuous samples capture only channels
due at that channel's resolved clock time; a fixed tick must not scan all
declarations just to discard not-due channels. The capture boundary records the
small typed value and source/tick identity. Retention, API delivery, logs, and
recording use bounded owner queues or in-memory rings and report overload
explicitly; physics never waits on telemetry I/O. UI plots derive decimated
summaries from `SignalRegistry` history revisions instead of rebuilding them on
every repaint. The sampler now indexes deadlines per clock and reads only due
channels; measured physics cost and end-to-end observer throughput remain open.

---

## 1. Reuse map — do NOT rebuild these

The single biggest risk in this subsystem is reinventing something that already ships. Four
ring buffers, a clock tree, and a timeseries type already exist.

| Need | **Already exists** | Verdict |
|---|---|---|
| **Different clocks / cycles** | `lunco-time::domain` — `TimeDomain { parent, offset, scale, regime }` (affine child clock, USD `LayerOffset` semantics), `Playback { head, mode, rate, looping }` (independent playhead), **`TimeBinding { domain: Entity }` — a per-entity component**, `ResolvedDomains` resolved once per frame | **Use as-is.** "Sample this channel on another clock" = give the channel a `TimeBinding`. A missing bound domain is an owner-visible error, never an implicit switch to world time. |
| **Retention / ring buffer** | `lunco_signal::SignalRegistry` — chunked `ScalarHistory` with a bounded mutable tail **per signal**, `push_scalar()` drops non-finite, and `SignalMeta { unit, provenance }` | **Use as-is.** Routing `SampledParameter → push_scalar` keeps retention and plotting on one path; use `snapshot()` when bulk history processing belongs on a worker. |
| **FPS / frame stats** | Bevy diagnostics provide the engine-owned measurements and short diagnostic ring, including process memory (`SystemInformationDiagnosticsPlugin`) and `render/gpu_memory`, which the render backend samples once per second from wgpu's allocator report and hands over during extraction (NaN, read as unavailable, where the backend has no report). The core health publisher exposes the latest facts and a bounded frame-time history in `EngineHealthSnapshot`; `lunco-telemetry` also retains selected samples in the global `SignalRegistry` | **Use typed engine-health facts for app presentation and `EnginePerformance`; use the retained `SignalRegistry` for simulation-clock telemetry plots, queries, and recording.** Do not read `DiagnosticsStore` from a UI surface. |
| **Timeseries / experiments** | `RunResult { times: Vec<f64>, series: BTreeMap<String, Vec<f64>> }` (columnar), `RunUpdate::Progress { t_current }` (lifecycle progress), `RunBounds { dt, n_intervals }` (**the codebase's existing vocabulary for output sample spacing**), `REGISTRY_CAP_PER_TWIN = 20` | Completed dense experiment trajectories use `RunResult`. Telemetry recordings export the retained `SignalRegistry` histories with explicit gaps; they retain their independently sampled time axes. |
| **Physics observations and conversions** | Native Avian ports plus LunCoRaycastAPI raw-query outputs; Modelica IMU/altimeter/attitude conversions are ordinary SimComponent ports | **Use the same telemetry path.** No semantic Rust sensor registry is needed. |
| **Channel address space** | `lunco_port_core::ports` — `PortRegistry`, `PortRef { name, direction, value: f64 }`, and crucially **`ResolvedPort { backend, slot }` — resolve the name ONCE, then read every tick with one call**. Backends: Modelica vars, Avian bodies, joints, FSW signals, USD sensors | The fast path. **Do not re-resolve a name at 60 Hz.** |
| **Command shape** | `ControlAnimation { playing: Option<bool>, seek_secs: Option<f64>, rate: Option<f64> }` — one verb, all-`Option`, each field a distinct control | **Copy this idiom exactly.** One `ControlTelemetry`, not five verbs. |
| **Settings** | `SettingsSection` trait (`const KEY`) → `<OS config dir>/lunco/settings.json` | `TelemetrySettings` owns telemetry defaults; its persisted section must have the current shape. |
| **Journal** | `ExperimentOp` (`experiment_journal.rs`) — journals the *definition*, never the results | Journal channel **definitions** (undo/replay/network-sync). **Never journal samples** — `twin-journal/src/lib.rs:40` says so explicitly. |

---

## 2. The channel

One component owns each channel declaration. `Parameter` is the existing reflected
contract used by USD, scripts, and telemetry commands.

```rust
pub struct Parameter {
    pub name: String,
    pub unit: String,
    pub source: ChannelSource,
    pub rate_hz: Option<f64>,       // None ⇒ TelemetrySettings::default_rate_hz
    pub enabled: bool,
    pub retention: Option<usize>,   // ring-buffer depth; None ⇒ settings default
    // clock comes from the entity's `TimeBinding` — NOT a field here (§4)
}

pub enum ChannelSource {
    /// Fast path. Resolved ONCE to a `ResolvedPort`, then read by slot.
    /// Covers Modelica vars, Avian bodies, joints, FSW signals AND USD sensors uniformly.
    Port(String),
    /// Escape hatch: arbitrary component field by reflection path ("Port.value").
    /// The only source that can carry Bool/String. Slower — exclusive world access.
    Reflect(String),
    /// A Bevy diagnostic path admitted by telemetry policy. f64 only.
    Diagnostic(String),
}
```

**Why three sources and not one.** They are genuinely different address spaces, and collapsing
them would lose something real: `Port` is the fast, uniform, `f64`-only space that already
covers every simulated subsystem; `Reflect` is the only way to reach a non-port field or a
`Bool`/`String`; `Diagnostic` is where the engine's own health already lives with a ring buffer
attached. The alternative — forcing FPS through a port backend — is more code, not less.

`Parameter` remains the explicit history declaration for non-Modelica and mission-semantic
channels. Modelica runtime variables are a separate generic producer: the solver already
publishes its complete current variable map, and the Modelica core projects that map into the
same `SignalRegistry` using `TelemetrySettings`. No USD output attribute, per-variable
`Parameter`, or plot binding is required.

### Engine diagnostics and generic visualization

Bevy's `DiagnosticsStore` and diagnostic rings are an engine-owned measurement source. The core
health publisher reads standard frame diagnostics and publishes them through
`EngineHealthSnapshot`; the telemetry sampler consumes that snapshot for the default FPS and
frame-time channels. No HUD, status widget, plot, or API surface reads the store directly.
Additional diagnostic paths require explicit channel metadata or policy so an internal
diagnostic cannot silently become a public catalog entry.

The core health publisher reads diagnostics once and exposes the latest typed facts plus a
bounded rolling raw frame-time history through `EngineHealthSnapshot`. That history advances
with rendered frames, so the app performance HUD stays useful before a Twin starts or while
simulation time is paused. `lunco-telemetry` retains selected samples as global signals
(`engine.fps`, `engine.frame_time`) in `SignalRegistry` on the simulation clock; that history
remains canonical for telemetry plots, APIs, and recording. The headline frame time is
smoothed, while the retained `engine.frame_time` channel keeps the raw diagnostic value so
short hitches remain visible. `lunco-viz` renders both sources with the same sparkline
presentation and does not create another history.

The `engine-health` namespace publishes Modelica work cost from the execution
owner's existing validated worker receipts. `modelica_worker_ms_per_physics_step`
is the sum of worker service durations admitted during the latest native
wall-clock window, divided by that window's completed `SimTick` intervals.
The status-bar HUD displays this in milliseconds per physics step. Parallel
worker contributions overlap: the figure measures total worker work, not coupled
barrier latency, queue waiting, or rendering. Different Modelica communication
periods contribute only the work actually completed during those physics steps.
The telemetry channel `engine.modelica_worker_ms_per_physics_step` retains the
same measurement on the simulation clock for plots and history queries. No
sample is recorded when the measurement is unavailable.
`engine.physics_fps` is completed Avian steps per wall-clock second, and
`engine.physics_step_time` is the measured Avian step duration. `engine.modelica_fps`
is the slowest participant's completion rate. `engine.fps` and `engine.frame_time`
describe application frames, including graphics presentation; they are not GPU-only timings.
`engine.modelica_worker_step_time` is the largest per-instance mean worker
service duration in the window.

`modelica_sample_physics_steps` retains the exact denominator as a string;
`modelica_sample_wall_secs` and `modelica_participants` describe the window and
cohort. Windows last at least one second. No completed physics steps, an absent
physics clock, or an empty scene means no per-step measurement is published.
The snapshot and window retire with the scene; a changed participant session
starts a fresh window.

The same diagnostic exposure retains `modelica_fps` for completion-throughput
inspection and `modelica_worker_step_ms` for the largest per-instance mean worker
service duration. Completion throughput follows the authored communication
cadence: models synchronized at 60 Hz naturally complete about 60 steps/s at
real time. It does not measure computational cost. The per-instance service
measurement remains available in the status-bar tooltip.

`EnginePerformance` reads the same application-owned frame history on demand through
`lunco-api`. It returns chronological `frame_time_samples_ms`, the retained capacity,
the latest diagnostic values and `frame_sample_count`. The process-scoped counter
advances for each retained raw frame observation and wraps at `u64::MAX`; subtract
the returned history length to identify the observation preceding the first row.
This is the render-cadence path for automated frame distributions, including while
simulation is paused. Simulation-clock telemetry can repeat a diagnostic during
catch-up ticks and must not be treated as one sample per rendered frame. A host
without frame diagnostics reports `available: false`, missing numeric values and
an empty history. It does not synthesize an FPS. The production
`engine_performance.rhai` gate covers a rolling window while paused and the
unavailable headless host.

---

## 3. Per-channel rate — the one genuinely new mechanism

**Do not use bevy's `on_timer` run-condition.** It is wall-clock: it ignores pause, ignores
warp, and would keep firing while the sim is frozen. (Nothing in this repo uses `on_timer`
today, and this is why it shouldn't start.)

Instead: keep each channel's next deadline in its own time domain and index it in a
min-heap for that clock. A fixed pass checks the stable clock lanes and pops only
deadlines that have arrived; it never scans every channel just to reject not-due ones.

```rust
struct ChannelClock { next_due_t: f64 }     // in the channel's domain seconds

// each fixed step, once per active clock lane:
let Some(now) = lane.resolved_time() else {
    // A missing explicit domain holds its channels; it does not use world time.
    continue;
};
let rewound = lane.observe_time(now); // detects a seek/loop once per snapshot
for channel in lane.pop_due(now, rewound) {
    read_and_queue(channel, now);
    channel.next_due_t = if rewound {
        now + 1.0 / channel.rate
    } else {
        (channel.next_due_t + 1.0 / channel.rate).max(now + 1.0 / channel.rate)
    };
    lane.reinsert(channel);
}
```

Due channels from all lanes are merged by stable declaration identity before sampling and
bounded delivery. Forward time jumps do not create catch-up bursts; a backward move samples
at the new playhead once and starts a new cadence there. Unbound channels use the integer
simulation tick through `MissionClock`; explicitly bound channels use the exact resolved
`TimeBinding` domain or remain held.

This inherits pause, warp, `TimeDomain::scale`, and `Playback` seek/loop **for free**, because
those already live in the domain. A channel bound to a `scale = 100` domain samples 100× the
sim-seconds per wall-second — which is exactly what "speed only the factory" means.

Rate ceiling is the live simulation rate (`SimulationTimeline::hz`): you cannot sample
faster than one sample per tick. A requested rate above it is **clamped and warned** at
sampling time, not silently aliased; the stored rate is kept, so a later rate increase
honours it. An omitted rate uses
`TelemetrySettings::default_rate_hz`; an explicit non-positive or non-finite rate is invalid,
warned, and skipped until corrected — it is never replaced by the subsystem default.

The engine's own health channels ask for 60 Hz or the scene's step rate, whichever is
lower, so they never raise that warning; a rate a user sets on one of them is checked
like any other.

---

## 4. Clock binding

No `clock` field on `Parameter`. A channel entity carries `TimeBinding { domain }` — the
component that **already exists** and already governs how everything else reads time. Absent ⇒
the deterministic mission simulation clock. `ControlTelemetry` does not currently set a
binding; a caller that needs another domain authors `TimeBinding` on the channel entity.

This is the whole answer to *"option to run it in different cycles/clock"*, and it costs one
component you already have.

---

## 5. Where samples go

Three lanes, and they are not interchangeable:

1. **Live push → subscribers.** `SampledParameter` → `sampled_param_observer` → API, with
   explicit per-subscription decimation so a 1 Hz dashboard is not forced to eat a 60 Hz
   channel.
2. **Retention → `SignalRegistry::push_scalar`.** Per-channel `ScalarHistory` ring buffer;
   this is what a plot reads, and what "how much history to store" means. **Scalars only** —
   `TelemetryValue::{Bool, String}` cannot enter a `ScalarHistory`.
3. **Discrete/eventful → `TelemetryEvent`.** The existing push bus, with `Severity` and the
   authoritative `sim_secs`/`sim_tick` stamp. Bool and
   String channels belong here, not in the ring buffer. Event payloads preserve signed
   `i64` and unsigned `u64` values as distinct types for scripting and API consumers.
   *(This asymmetry is real and must be stated, not papered over: a `String` channel has no
   plot.)*

### 5b. Model state and explicit channels share one retention plane

`ModelicaModel::parameters` and `inputs`, plus the required
`ModelicaVariables::values` snapshot, are the live model-inspector surface, and
`CosimStatus`/`SnapshotVariables` expose the same state to agents and API clients. After a solver
response lands, `lunco-modelica-telemetry` retains finite `ModelicaVariables::values` in the shared
`SignalRegistry` at `TelemetrySettings::default_rate_hz`, subject to retention
and the active channel cap. Recording retains steady samples independently of
notification deadband. The projection archives a solver session's channels when
the authoritative Modelica `session_id` changes. Returning variables start fresh histories
at admission, so reloads cannot mix time bases. Archived channels retain their bounded
history until document or scene retirement and do not consume live channel admission.
Publisher retirement runs independently of whether recording is enabled.

This is runtime exploration, not authored schema: no USD output attribute and no per-variable
`Parameter` is synthesized. Explicit `Parameter`/`lunco:telemetry` channels remain the right
choice when an author wants a stable mission-facing name, custom rate/unit, or a non-Modelica
source. Both producers write the same signal identity and registry, so the telemetry browser,
API, recorder, and plot surfaces see one catalog. Plot bindings only choose what to display; they
do not decide whether model state exists. The Modelica inspector likewise lists runtime-published
variables, authored inputs, and experiment outputs; it does not infer observable variables from
static component types before a solver publishes them.

The model inspector answers "what is the model doing now?"; the telemetry browser answers "what
channels and history are available?". Notification/display deadband does not
remove elapsed recording samples. Non-finite values are excluded from scalar
history and solver time resets are handled explicitly.

The physics producer treats metadata as catalog state: it publishes metadata on first channel
discovery or when an entity's USD owner path changes, then only records samples on later fixed
steps. This keeps the fixed physics path from rebuilding identical descriptions while the shared
registry remains the single metadata owner.

`SignalRegistry` owns one slot store for identity, metadata, wire owner, active
state and history. Named discovery/inspection resolves through its name index;
continuous Modelica recording uses opaque `ScalarRecordingBinding` capabilities
into the same store. A binding carries its exact slot lease. Archival, removal
and scene retirement revoke it; a reused slot or another registry cannot accept
it. Explicit application-owned slots retain their lease across scene teardown.
Invalid bindings return an owner error and never resolve names or re-admit in
the append loop. Named dynamic producers share the same append mechanism.

Modelica prepares pairs of inventory-issued `ModelicaVariableSlot` and
registry-issued recording bindings at source-layout/admission changes. The
numerical loop visits only admitted pairs, with no text lookup, metadata
construction, or deferred-row retry. Metadata and wire-owner edits refresh
their publication at the catalog boundary. The registry's recording revision
changes for membership/availability, independently of descriptor edits and
ordinary samples. Deferred rows retry only after that revision, channel-limit
settings, or source layout changes. Capacity release wakes a paused source;
scene-cache retirement wakes surviving sources without requiring a solver tick.
New solver sessions explicitly clear a recorder once, including delayed
admission, while absent values retain their archived history.

The Modelica producer adds `SignalSource` when an entity first retains a sample, the
physics producer when it first lists a channel. The marker owns history cleanup on
source removal; later sample batches do not rewrite it. The physics producer keeps one
recorder per source and channel: its registry binding, its demand and its last
published owner. It admits channels and publishes metadata again only when the source's
USD path, identity or available values change, or when recorder membership or the
channel limit changes. The registry owns the descriptions and presentation.

Recorder state is keyed by entity and component family (rigid body or raycast wheel) and
retired through `RemovedComponents`, while the shared registry deliberately keeps the
archived history.

---

## 6. Recording → experiments

A **recording** is a bounded capture of N channels over a time window, exported as a
`RunResult { times, series }` — the type experiments already produce and plots already consume.
Start/stop via `ControlTelemetry`. This is where telemetry and experiments genuinely share
machinery, and it costs almost nothing because the sink type already exists.

The `RunBounds { dt, n_intervals }` vocabulary should be reused for a recording's output grid
rather than inventing a second spelling of "sample spacing".

---

## 7. Commands + API — one verb, not five

Follows the `ControlAnimation` idiom (one command, all-`Option` fields), which is what keeps
this from becoming five new verbs:

```rust
#[Command(default, simulation)]
pub struct ControlTelemetry {
    pub channel:   Option<String>,   // None ⇒ applies to the whole subsystem
    pub enabled:   Option<bool>,
    pub rate_hz:   Option<f64>,
    pub retention: Option<usize>,
    pub clock:     Option<Entity>,   // rebind TimeBinding
    pub record:    Option<bool>,     // start/stop a RunResult capture
}
```

API-side, two changes to existing types — **no new request verbs**:
- `TelemetryFilter { names, min_severity }` gains **`rate_hz: Option<f64>`** — per-subscription
  decimation, independent of the channel's own rate. This is what finally replaces the MCP
  `watch_ports` JS poll loop with a real server push.
- **`UnsubscribeTelemetry`** is the explicit lifecycle operation paired with
  `SubscribeTelemetry`; subscriptions do not rely on process teardown.

---

## 7b. The query surface — OpenMCT (and any ground system) needs THREE things

Subscription is only one of them. A client that can *only* subscribe gets a firehose it cannot
interpret: no way to ask what channels exist, and blind to everything that happened before it
connected — so every plot opens empty and stays that way until new data arrives.

| what a ground system asks for | surface | status |
|---|---|---|
| **dictionary** — what channels exist, names, units | `ListTelemetryChannels` | **built** |
| **history** — channel K between t0 and t1 (plot open, scroll back, zoom) | `QueryTelemetryHistory` | **built** |
| **realtime** — push me new values | `SubscribeTelemetry` | already existed |

Both are `ApiQueryProvider`s — the same extension point Modelica's `SnapshotVariables` uses — so
they are transport-agnostic and already reachable over the API and MCP. **An OpenMCT telemetry
adapter (or a YAMCS bridge) is a thin integration layer over these, not a rewrite**; HTTP/WebSocket streaming
can be layered on later without touching this layer.

`ListTelemetryChannels` accepts an optional exact `name` string. It returns
all owners with that name, keeping their distinct channel keys and metadata;
omitting it returns the complete catalog. An unknown name returns an empty
subset, and a non-string name is a terminal query error. Filtering happens
before metadata materialization, so a one-channel read does not allocate or
transport the full retained catalog. The returned `count` describes the subset.

`ListTelemetryChannels` also returns a `delivery` object with `pending_samples`,
`queue_capacity`, and cumulative `dropped_samples`. This makes overload visible
to a ground client; missing telemetry samples never hold the simulation clock.

Two decisions that make that possible:

- **Channel key = `"<owner>:<name>"`, never the name alone.** Names collide — two rovers both
  report `motor_current`. `owner` is `api/<GlobalEntityId>` for network-addressable model
  entities and `session/<Entity::to_bits()>` for deliberately local physics/model entities.
  The latter is explicit session identity, never the invalid `0` placeholder. The stable API
  owner is captured by `SignalRegistry` while the source is live, so this key remains unchanged
  when an archived network source is gone. The key is the wire form of the same
  `(SignalRef::entity, SignalRef::path)` identity rendered by the native telemetry window.
- **Times are `sim_secs`, not `epoch_jd`.** Julian Date is ~2.46e6, so an `f64` has ~86 µs of
  resolution left there: a plot axis built on it quantises into visible stair-steps and a range
  query is sloppy at its edges. Responses carry `epoch_jd` separately for wall-clock labelling.

## 8. USD authoring

Follows the ordinary USD port convention; raw ray configuration uses
LunCoRaycastAPI and semantic conversion is authored as Modelica:

```usda
bool   lunco:telemetry           = true
token  lunco:telemetry:name      = "motor_current"        # defaults to the port/field name
token  lunco:telemetry:port      = "left_wheel.torque"    # ChannelSource::Port  (preferred)
token  lunco:telemetry:reflect   = "Port.value"   # …or ChannelSource::Reflect
token  lunco:telemetry:unit      = "A"
double lunco:telemetry:rateHz    = 10                     # absent ⇒ settings default
bool   lunco:telemetry:enabled   = true                   # absent ⇒ TRUE (authored = live)
double lunco:telemetry:deadband  = 0.01
int    lunco:telemetry:retention = 2000                   # SAMPLES, not seconds
```

`lunco:telemetry` with neither `:port` nor `:reflect` is a terminal
`usd-telemetry` projection diagnostic and authors no channel — silently
creating a channel with no source would be a channel that can never speak.
When the composed USD stage revision changes, the telemetry projector removes
all previously derived channels and declaration markers before rebuilding the
index. A target that has no projected runtime entity is likewise terminal and
remains visible in the diagnostics/lint surface; it is never retried as a
silent first-pass candidate.

A declaration authored on a Modelica network member can self-target through
its generated wrapper. Composed network membership admits the declaration
while the wrapper is pending; its exact member-output alias then selects the
wrapper's canonical sampled port. A metadata Scope without a port owner still
requires an explicit target. See the
[USD telemetry projection lifecycle](22-domain-cosim.md#usd-telemetry-projection-lifecycle).

`ChannelSource::Diagnostic` is deliberately **not** USD-authorable: a diagnostic is
engine-global, not a property of a prim. `lunco-telemetry` publishes those itself
(`spawn_engine_health_channels`), and only when the diagnostic actually exists — so a
`--no-ui` run, which links `bevy_diagnostic` but never adds `FrameTimeDiagnosticsPlugin`,
publishes no always-silent FPS channel to clutter the catalog.

Avian observations and Modelica conversion outputs already emit ordinary ports,
so tagging one for telemetry is just a lunco:telemetry:port pointing at it.
No separate sensor telemetry machinery exists.

---

## 9. Settings

```rust
struct TelemetrySettings {          // impl SettingsSection, KEY = "telemetry"
    default_rate_hz: f64,           // 5.0 — the semantic default for omitted channel rates
    default_retention: usize,       // 1500 samples — five minutes at 5 Hz
    max_channels: usize,            // 24576 live channels by default; system scope of the limit
    max_sample_deliveries_per_update: usize, // 1024 callbacks per app frame by default
    enabled: bool,
    default_deadband: TelemetryDeadband,
}
```

At the default retention, filling all 24,576 histories costs approximately
563 MiB for scalar samples. Histories grow as samples arrive.

The native physics recorder (`lunco-usd-sim-telemetry`) publishes about 30
kinematic, mass and contact channels per **moving** body: dynamic and
kinematic. A static body publishes none. Its pose is the authored one, it has
no velocity or acceleration, and its contacts appear on the moving body that
touches it. A Twin with hundreds of static colliders (a field, fences, terrain
tiles) therefore adds no channels. A value of a static prim that matters is
declared with `LunCoTelemetryAPI`. The headless scene test
`scenes/tests/static_body_telemetry.usda` checks a dynamic, a kinematic, a
disabled and four standalone static bodies.

`max_channels` is a scoped setting. The user settings value is the system
scope; a project may override it under `telemetry.max_channels` in
`.lunco/settings.json`, and a Twin under `"telemetry.max_channels"` in its
manifest `[settings]`. Precedence is Twin, project, then system, resolved by
the shared `lunco_settings::scoped` inheritance. The workspace publishes the
active Twin's project and Twin values as `TelemetryChannelScope`; the telemetry
owner resolves them into `TelemetryChannelLimit`, which is the only limit the
physics, Modelica and declared-channel producers read. An explicit value at any
scope remains authoritative, including a lower limit.

The resolution rules are deliberately narrow:

- `Parameter.rate_hz = None` selects the configured `default_rate_hz`.
- A rate above the live simulation rate samples at that rate and emits a warning.
- A non-positive or non-finite explicit rate is rejected or skipped; no other rate is
  substituted.
- An explicit channel deadband must be finite and non-negative. Invalid authored or command
  values are rejected or skipped; the subsystem deadband is never substituted.
- `LunCoTelemetryPlugin` installs and owns the unified mission-time spine and telemetry
  settings required by the sampler. A host that calls the internal sampler without that
  plugin is misconfigured; it does not receive guessed settings or a second clock.
- The plugin installs the bounded `Telemetry` delivery cycle automatically. A queue
  overflow drops only old telemetry samples, reports the overload episode, and never holds
  `SimulationProgress` or the fixed physics cycle.
- The query and export providers use the plugin-owned `SignalRegistry`; a missing registry is
  an integration error, not an empty recording.
- A persisted telemetry section must contain the current fields. Missing fields or unknown
  fields invalidate that section and cause the settings owner to install current defaults;
  there is no field-level compatibility reader.

---

## 10. Operational invariants

1. **Explicit history.** Modelica parameters, inputs, and variables are live inspection state;
   only a selected binding or authored `Parameter` is retained.
2. **Bounded history.** Scalar retention is a ring buffer with an authored or configured sample
   capacity. It never grows to preserve an implicit stream.
3. **Fixed-clock sampling.** Sampling stops when the bound simulation clock pauses, which is
   correct; moving it to `Update` would make replay depend on render cadence.
4. **Numerical visibility.** The shared deadband suppresses ordinary jitter, while non-finite
   transitions are always retained so numerical faults remain visible.
5. **Identity.** Channels are keyed by `(measured entity, name)`, not by a name-only lookup.
6. **No invented values.** Missing samples in a multi-rate recording remain empty; history is
   not interpolated to make a slower channel look faster.

---

## 11. Order

- **Phase 0 — DONE.** Plugin wired; `SubscribeTelemetry` can actually deliver.
- **Phase 1 — DONE.** `ChannelSource`, per-channel `rate_hz`, `enabled`, `deadband`, the
  domain accumulator, `TimeBinding`, `TelemetrySettings`. Closes the "60 Hz firehose, one
  global rate" gap. Plus the §10 invariants: `sim_secs`, `(entity, name)` keying, rate
  clamping, and a loud backpressure cap.
- **Phase 2 — DONE.** `SampledParameter → SignalRegistry::push_scalar`, per-channel `retention`,
  history dropped with its entity. Required extracting **`lunco-signal`** (render-free) out of
  `lunco-viz` (which links `bevy_egui → bevy_render`), since a `--no-ui` run needs retention just
  as much as a plot does — same split as `lunco-render` / `lunco-render-bevy`. `lunco-viz`
  re-exports it, so all 15 existing `lunco_viz::SignalRegistry` callers are untouched.
  - **Plot colour now comes from the THEME.** `color_for_signal` had a hardcoded 12-entry Tab10
    palette — the only colours in the app that ignored the active theme. It is now
    `Theme.plot: PlotTokens`, palette-derived via `from_palette` like every other token group.
- **Phase 3 — DONE.** `ControlTelemetry` (one verb, all-`Option`), `TelemetryFilter.rate_hz`,
  `UnsubscribeTelemetry`, plus the **OpenMCT query surface** (below).
  - Decimation caveat, stated rather than hidden: telemetry is ONE shared stream, not a
    per-subscriber fan-out, so a rate cap throttles to the *fastest* matching subscriber. A slow
    dashboard cannot slow down a client that asked for full rate. True per-subscriber fan-out
    needs a routed transport.
  - Still open from this phase: retiring the MCP `watch_ports` JS poll loop
    (`mcp/src/index.js:810`) in favour of the real query surface.
- **Phase 4 — DONE.** `lunco:telemetry:*` USD authoring. Avian observations and
  Modelica conversion outputs are ordinary ports, so tagging one for telemetry
  is just `lunco:telemetry:port` naming it. Recording = `ExportTelemetryRecording`.
- **Phase 5 — DONE.** `ChannelSource::Diagnostic` admits FPS/frame-time as real channels. The
  status bar does not own a diagnostic-specific history: the typed engine-health publisher
  exposes the bounded frame-time history for app presentation, `SignalRegistry` retains the
  canonical simulation-time series for telemetry plots, APIs, and recording, and Bevy's
  diagnostic ring remains the measurement source and smoothing aid.

### There is no separate "recorder"

`ExportTelemetryRecording` reads the existing ring buffers and returns
`{ times, series }` — the shape `lunco_experiments::RunResult` already uses, so an
experiments plot or CSV export consumes a telemetry recording with no second code path.

**The ring buffer IS the recording.** A start/stop recorder with its own buffer would be a
second store of the same samples, with its own retention bug waiting to happen — the exact
duplication this subsystem was built to avoid.

The one subtlety: channels sample at *different rates* (that is the point of Phase 1), so
they share no time axis. The export builds the sorted **union** of sample times and fills a
channel's missing slots with `null`.
**Do not interpolate**: a hole is data the channel genuinely never reported, and inventing a
value would launder a 1 Hz channel into looking like a 60 Hz one.

### A trap found while building Phase 3 — tests were writing the developer's real config

`register_settings_section` **auto-adds `SettingsPlugin`**, which loads the shared LunCoSim settings file
and installs a flush system that writes it back on *any* change to the typed resource. Correct
for the app; actively dangerous in a test — a test app that merely installs a domain plugin
inherits real, persistent, **cross-process** state.

A `lunco-telemetry` test flipped `TelemetrySettings::enabled` to `false`. That `false` landed in
the real user config, and every subsequent test in the process — plus the developer's next run of
the actual application — read it back and sampled nothing. It presented as **a cluster of
unrelated failures whose membership changed with the test-thread count**, because the poison
travelled through the *filesystem* rather than through the code.

Nine crates register settings sections; two isolated their config dir. Rather than patch seven
test suites (which the next new test would forget), the gate now lives at the two I/O sites in
`lunco-settings`: `disk_backed()` makes a **cargo-test binary in-memory-only** — no read, no
write — unless it explicitly names a config dir via `LUNCOSIM_CONFIG` or
`isolate_config_dir_for_tests`. A test binary is detected
by its parent directory being `deps/` (nothing legitimately runs an app from there), and
`a_test_binary_is_detected_as_such` asserts this from *inside* a test binary, so the guard fails
loudly rather than silently opening back up.

**The general rule: auto-persistence and test isolation are in direct conflict, and the default
must be the safe one.** Anything that writes to a user's home directory on a resource change must
prove it isn't a test first.

### The clock contract

Telemetry is a fixed-clock subsystem and therefore requires `lunco_time::TimePlugin`.
`MissionClock(SimTick)` supplies the authoritative epoch and simulation seconds for the
default channel domain; an authored `TimeBinding` reads the same shared resolved domain tree.
A missing time resource is an integration error; falling back to a different clock would make
pause, warp, and replay semantics depend on how the host assembled the app.

Runtime projections use the same contract at their owning boundaries:

- fixed-step physics retains post-step state at `MissionClock::sim_secs(SimTick)`. It does not
  use `Time<Fixed>::elapsed_secs_f64()`, which is only the Bevy fixed-schedule accumulator and
  can repeat a timestamp when several fixed steps execute in one rendered frame;
- Modelica retains a solver result at the solver's landed `current_time`, which is the same
  simulation domain presented by the model participant;
- `WorldTime.epoch_jd` remains the absolute display/correlation timestamp. It is not used for
  finite differences because its large Julian-Date magnitude loses precision.

This gives every producer one semantic time value for history, rate, deadband, and derivatives,
while preserving the absolute epoch as a separate presentation field.

The application presentation bridge also projects the first scene-owned
`RuntimeFaults` entry to an Error in Recent Events: `Simulation stopped`, its
subject and stable fault kind. Full fault facts remain at the runtime-fault
owner. Change detection wakes this bridge; a scene resource suppresses duplicate
publication and resets with status history during teardown. This fixed
projection carries no selection policy and does not change transport state.
