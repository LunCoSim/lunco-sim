# Telemetry subsystem

> Status: Active · Audience: contributors on telemetry channels, plots, and the status bus

Telemetry history is shared, bounded and policy-driven. Physics never waits for it: overload drops samples and
reports them.

| Package | Owns |
|---|---|
| `lunco-telemetry-core` | `TelemetryEvent`, `SampledParameter`, `Parameter`, `ChannelSource`, stamping, the console event log |
| `lunco-telemetry` | sampling cadence, `TelemetrySettings`, queries, export, engine channels, the JSONL recorder |
| `lunco-signal` | `SignalRegistry` and `ScalarHistory`, without rendering |
| `lunco-modelica-telemetry` | history of Modelica runtime variables |
| `lunco-usd-sim-telemetry` | history of moving bodies and wheels |
| `lunco-viz` | plots and labels |

## 1. Three lanes

| Lane | Carrier | Use |
|---|---|---|
| Live push | `SampledParameter` → subscribers | dashboards, with a rate cap per subscription |
| History | `SignalRegistry` ring buffers | plots, queries, export. Scalars only |
| Events | `TelemetryEvent` with `Severity` | discrete occurrences, and `Bool` or `String` channels, which have no plot |

There is no separate recorder: the ring buffer is the recording.

## 2. The channel

A `Parameter` component declares a channel: `name`, `unit`, `source`, optional `target`, `rate_hz`, `enabled`,
`deadband` and `retention`. USD, scripts and `ControlTelemetry` all write this one component.

| `ChannelSource` | Reads |
|---|---|
| `Port` | a scalar port, resolved once and then read by slot. Use this first; it covers Modelica, bodies, joints and sensors |
| `Reflect` | any component field by reflection path. The only source for `Bool` and `String`; slower |
| `Diagnostic` | an engine diagnostic. Not authorable in USD |

Modelica runtime variables need no `Parameter`: `lunco-modelica-telemetry` retains every finite variable of the solver's
snapshot at the default rate. Use an explicit channel for a stable mission name, a custom rate or unit, or another source.

**Physics channels are recorded on demand.** Every channel of a moving body or raycast wheel is listed, but samples are
kept only from the first read (`QueryTelemetryHistory`, `ExportTelemetryRecording` or a plot). To export a run, read or
export its channels before the run. Authored, Modelica and engine channels record without a read. A static body publishes
no channels; declare a value of a static prim with `LunCoTelemetryAPI`.

### Identity, ownership, and labels

- `SignalRef { entity, path }` is the identity. A display name never replaces it.
- The channel key on the wire is `<owner>:<name>`: `api/<GlobalEntityId>` for networked entities and `session/<bits>` for
  local ones. Names alone collide. The registry captures the owner, so the key survives the source's despawn.
- `SignalMeta` carries the USD group path, unit, display unit, source class, exposure (public or internal) and the relation of
  vector components and summaries. Producers define these; no UI parses names.
- Values keep the unit they are computed in. A presentation converts at its own boundary through
  `lunco://scripting/tools/engineering_units`.
- Labels come from `lunco_viz::signal::display_channel_label`.

### Engine diagnostics and generic visualization

The core health publisher reads Bevy's `DiagnosticsStore` once and publishes `EngineHealthSnapshot` with a bounded frame-time
history. No HUD, plot or API reads the store directly.

| Channel | Meaning |
|---|---|
| `engine.fps`, `engine.frame_time` | application frames, presentation included; not GPU time. `frame_time` keeps the raw value, so hitches show |
| `engine.physics_fps`, `engine.physics_step_time` | completed Avian steps per wall second; measured step duration |
| `engine.modelica_fps` | the slowest participant's completion rate. It follows the communication cadence and is not a cost |
| `engine.modelica_worker_ms_per_physics_step` | total worker service per completed physics step. Parallel work overlaps, so this is not barrier latency |
| `engine.modelica_worker_step_time` | the largest mean worker time of one instance |

An unavailable measurement publishes nothing. Health channels sample at 60 Hz or the scene step rate, whichever is lower.

- **`EnginePerformance`** returns the raw frame history (`frame_time_samples_ms`) and a process-scoped `frame_sample_count`. It
  works while paused. Use it for frame distributions: simulation-clock telemetry can repeat a value in catch-up ticks. A host
  without frame diagnostics reports `available: false`.
- **`PhysicsPerformance`** explains fixed-loop service: tick service and budget percentiles, steps per update, requested and
  achieved rate, and `latest_pending_simulation_secs`. The achieved rate is unavailable while paused. Queries compute on demand
  and never feed back into simulation.

## 3. Rate and clock

- Sampling runs in the fixed clock after the step is verified. A rejected interval changes no deadline and no history. Sampling
  in `Update` would make a replay depend on the frame rate.
- Each clock has a heap of deadlines, so a tick reads only due channels. Do not use Bevy's `on_timer`: it is wall-clock and
  ignores pause and warp.
- A forward jump causes no burst. A backward jump samples once and restarts the cadence.
- An unbound channel uses the mission `SimTick` time. For another clock put a `TimeBinding` on the channel entity. A missing
  domain holds the channel and is reported; it never falls back to world time.
- `rate_hz = None` uses the default. A rate above the simulation rate is clamped with a warning and kept as stored. A
  non-positive or non-finite rate, or an invalid deadband, skips the channel.
- Samples queue and are delivered in `PostUpdate`, at most `max_sample_deliveries_per_update` per frame. A full queue drops the
  oldest and warns once per episode.

**Use `sim_secs` for plots and differences.** `sim_tick` is the correlation key. `timestamp` is the TDB epoch as a Julian Date;
an `f64` there has a resolution of about 86 µs and must not be a plot axis. A physics producer uses
`MissionClock::sim_secs(SimTick)`, not `Time<Fixed>::elapsed_secs_f64()`, which can repeat when several steps run in one frame.
Modelica uses the solver's landed `current_time`.

A producer emits `TelemetryEvent`; the owner stamps it and dispatches `StampedTelemetryEvent`. Rust observers subscribe to the
stamped one, because sibling observers have no order.

## 4. History and lifetime

`ScalarHistory` keeps immutable shared chunks and a small mutable tail. Use `snapshot()` when a worker processes history. Continuous
producers append through a `ScalarRecordingBinding`, a lease on one slot that archival or scene end revokes.

- A source removed within a scene becomes archived: `active` is false, the samples stay, and the browser hides it by default.
- Scene replacement, clear, restart and `TwinClosed` remove all scene-owned histories. `retain_across_scenes` keeps application
  channels such as FPS. Nothing persists across an application restart.
- `DocumentClosed` removes that document's Modelica channels. A new solver session archives the old ones, so a reload never mixes
  time bases.
- At the channel limit, existing channels keep recording and new ones are refused.
- Non-finite values never enter a history. The deadband affects notifications, not elapsed recording.

The telemetry browser keeps its index up to date from `SignalDescriptorsChanged` in the background, also while hidden.
`InspectTelemetryCatalog` reports its queue, counts and timings. Gate: `scripts/api/test_telemetry_catalog.py`.

## 5. Commands and queries

| Surface | Use |
|---|---|
| `ListTelemetryChannels { name? }` | the catalog, with units and keys. `delivery` reports `pending_samples`, `queue_capacity` and `dropped_samples` |
| `QueryTelemetryHistory` | one channel between two times |
| `ExportTelemetryRecording` | `{ times, series }`, the shape of an experiment `RunResult` |
| `SubscribeTelemetry`, `UnsubscribeTelemetry` | live push with name, severity and `rate_hz` filters |
| `ControlTelemetry` | create or change a channel: `channel`, `entity`, `port` or `reflect`, `unit`, `enabled`, `rate_hz`, `retention`, `atol` |

An export uses the sorted union of sample times and leaves `null` where a channel has no sample. **Do not interpolate**: a hole is
data the channel never reported.

The stream is shared. A rate cap throttles to the fastest matching subscriber, so a slow dashboard may get more than it asked for.
An OpenMCT or YAMCS adapter would be a thin layer over catalog, history and subscription; none is built.

## 6. USD authoring

```usda
bool   lunco:telemetry           = true
string lunco:telemetry:name      = "motor_current"       # empty: the port or field name
string lunco:telemetry:port      = "left_wheel.torque"   # or lunco:telemetry:reflect
string lunco:telemetry:unit      = "A"
double lunco:telemetry:rateHz    = 10                    # 0: settings default
double lunco:telemetry:deadband  = 0.01
int64  lunco:telemetry:retention = 2000                  # samples, not seconds
```

Apply `LunCoTelemetryAPI`. A prim that owns the port needs no `lunco:telemetry:target`; otherwise the relationship names exactly one
composed prim. No source, or a missing, multiple or unprojected target, is a `usd-telemetry` diagnostic and creates no channel.
See the [projection lifecycle](22-domain-cosim.md#usd-telemetry-projection-lifecycle).

## 7. Settings

Section `telemetry` of `settings.json`. A section with missing or unknown fields is replaced by the defaults.

| Field | Default |
|---|---|
| `default_rate_hz` | 5.0 |
| `default_retention` | 1500 samples, five minutes at 5 Hz |
| `max_channels` | 24,576. Full histories at the default retention take about 563 MiB |
| `max_sample_deliveries_per_update` | 1024 |
| `enabled`, `default_deadband` | sampling switch and notification deadband |

`max_channels` can also be set for a project (`telemetry.max_channels` in `.lunco/settings.json`) or a Twin
(`"telemetry.max_channels"` in `[settings]`). Twin wins over project, and project over user.

A cargo test binary does not read or write the settings file unless it names a directory with `LUNCOSIM_CONFIG` or
`isolate_config_dir_for_tests`. Keep it so: a persisted setting would change unrelated tests and the developer's own configuration.

## 8. Event log

The console prints one bounded line per event under the target `blackbox::<event name>`. Repeats of the same payload are hidden and
counted, and long payloads are cut with `…(+N chars)`. `cmd:*`, `key:*`, `link.*` and `scene.pointer` log at debug.

```sh
RUST_LOG=info,blackbox=warn               # silence events
RUST_LOG=info,blackbox::site.status=warn  # silence one event
```

Subscribers and scenarios always get the full payload. To record every event, set `blackbox.jsonl` in settings (off by default): it
writes `logs/blackbox-<session>.jsonl` under the user config directory and stops at `jsonl_max_bytes` (64 MiB). Continuous samples are
not written.
