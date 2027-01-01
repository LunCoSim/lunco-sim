---
name: performance-profiling
description: >
  Measure and improve LunCoSim speed: low FPS, frame hitches, periodic stalls, slow
  physics or Modelica ticks, a simulation that runs below real time, slow scene or Twin
  loading, a slow panel, high GPU or shadow cost, Builder slower than View, or a Tracy
  capture. Use for "why is it slow", "profile this", "it stutters", "make it load
  faster". Fixes remove avoidable work and never lower physics substeps, shadows,
  terrain detail or BigSpace precision. For a wrong picture use render-quality; for a
  slow recording start with record-video.
---

# Performance profiling: measure the owner, then remove avoidable work

An FPS number is a symptom. Find which owner spends the time, prove it with a
measurement, fix that owner, and measure again. If the hot path is not established,
capture a bounded profile; do not optimise from reading code.

Read when needed:

| Topic | File |
|---|---|
| Drivers, their options and receipts | [`scripts/perf/README.md`](../../scripts/perf/README.md) |
| Tracy build, capture, export, CPU samples | [references/tracy.md](references/tracy.md) |
| Slow tick, Modelica, ports, physics, scripts, telemetry | [references/simulation-tick.md](references/simulation-tick.md) |
| Slow scene, Twin or library loading; USD edits and spawns | [references/loading.md](references/loading.md) |
| GPU, shadows, visibility, materials, terrain rendering | [references/rendering.md](references/rendering.md) |
| Panels, menus, trees, plots, runtime UI | [references/interface.md](references/interface.md) |
| Micro-benchmarks beside an owner | [references/owner-benchmarks.md](references/owner-benchmarks.md) |

## 1. Know which thread is slow

The window and the simulation are two Worlds on two threads
([thread ownership](../../docs/architecture/63-simulation-thread-ownership.md)). The
window draws and eases between completed ticks; neither side waits for the other. The
browser page has the same split. So:

- low FPS or a hitch in drawing: window, render thread or GPU;
- motion that jumps while FPS is good, or a rate below the requested one: simulation
  thread, or a Modelica or FMI worker that a tick waits for;
- both slow: shared Compute pool, CPU load from other programs, or a hot GPU.

Headless hosts run everything in one World.

## 2. Read the cheap facts first

These queries need no profiler build. Read them in your own settled session.

| Query | Tells |
|---|---|
| `EnginePerformance` | raw frame history of the window; process and GPU memory |
| `SimulationTimingProfile` | service time of the last 240 ticks and fixed loops, steps per update, pending time, requested and achieved rate |
| `PhysicsPerformance` | `step_time_samples_ms`, one per completed physics step; contact graph audit; solver settings |
| `CosimStatus` | per Modelica participant: `worker_step_mean_ns`, variables, construction profile |
| `RenderInventory` | meshes, shadow casters, lights, cameras, shadow maps drawn and kept; `merging`: parts drawn together and why others are not (`SetPartMerging` compares) |
| `ScheduleInventory` | exclusive, main-thread-only and sync-point systems per schedule, most-written resources |
| `InterfaceTimings` (after `ResetInterfaceTimings`) | window frame work, egui passes, each panel, slowest passes |
| `TerrainLodStatus` | terrain cover, streaming and derived-map preparation |
| `RuntimeDiagnostics`, `GetReadiness` | faults and holds that make a measurement invalid |

How to read them:

- `available: false` in `EnginePerformance` means no diagnostics, not zero FPS. Keep
  windows within `history_capacity` and remove duplicates by `frame_sample_count`.
- `engine.frame_time` in telemetry is sampled on the simulation clock and repeats
  values. Do not use it for frame percentiles.
- Query `PhysicsPerformance` once per window; it counts live topology.
  `contact_graph_pairs_missing_entities` or `..._without_colliders` above zero is a
  lifecycle defect; find its owner before you tune contacts.
- `SimulationTimingProfile.fixed_tick` covers `FixedFirst` to `FixedLast`. It is not the
  full coupled step: solver work outside that interval is missing.
  `max_delta_limited_simulation_secs_total` must stay zero.
- `engine-health.modelica_worker_ms_per_physics_step` is the sum over all participants.
  They overlap, and queue waits are missing, so it is not the latency of a tick.
- Report p50, p95, p99 and maximum, plus steps per update and pending time. A mean hides
  the stall. Never add inclusive parent spans to their children, or overlapping workers.

## 3. Take a valid baseline

Use the driver; it owns the session, checks readiness, camera size and source hashes,
and writes a receipt:

```sh
LUNCOSIM_BIN="$PWD/target/debug/luncosim" python3 scripts/perf/twin_startup.py \
  --port 5410 --twin /abs/model/twins/mission --twin-name mission \
  --source-root /abs/model --body /Mission/Lander \
  --output .cache/perf/mission
```

| Need | Add |
|---|---|
| FPS or frame budget | `--min-fps 150`, `--max-frame-ms 10`, `--measurement-seconds 60` |
| Isolated Linux window of an exact size | `--private-wayland --window-size 2560x1440` |
| Ordinary vsync and focus rules | `--desktop-pacing` |
| Compositor repaint rate (separate diagnostic run) | `--compositor-timing` |
| Pointer must not disturb the window (X11) | `--pointer-passthrough` |
| Loading only; repeat headless | `--startup-only`, `--startup-only --headless` |
| Loading budget; popup phases | `--max-load-seconds 5`; `--loading-progress` |
| Another scene or perspective | `--scene`, `--perspective` (default `sandbox_view`) |

Rate below real time:

```sh
python3 scripts/api/test_simulation_transport_rate.py --twin <root> --participants <n> \
  --sample-seconds 30 --rates 8 --output <path> --port <free-port>
```

`scripts/perf/mission_event_rate.py` measures the speed between two logged mission
events. `scenes/tests/crater_cup_realtime.usda` is the editor gate for real-time speed.

A window counts only when all of this holds:

- Same scene, Twin revision, camera (pose, projection, viewport pixels), quality preset,
  substeps, shadow settings and dependency pins in every run. Binary hashes identify the
  artifact; the checkout HEAD does not.
- Settled: readiness clear, no `RuntimeDiagnostics` error, advancing ticks. For a DEM:
  `stream.wanted == stream.resident`, `stream.pending == 0`, `derived.active == false`,
  `derived.pending == 0`, `derived.ready == derived.total`.
- The picture is right. `presentation-stopped` from producer `render-recovery` rejects the
  run even when FPS still advances. Missing geometry is a failed run, not a fast one.
  Inspect the screenshot.
- The machine is quiet and cool. The receipt's `machine_state` holds GPU clock,
  temperature, power, CPU load and pressure at start and end. A GPU clock far below its
  maximum or foreign load rejects the numbers. Report other sessions; never stop them.
- FPS comes from a build without `tracy`. Physical desktop, Xvfb and private Wayland are
  different cohorts; so are cold and warm caches, and startup and settled windows.
- Physics or drive changes: the authored verdict also passes. A tick count or exit code 0
  is not acceptance.

Use a private Twin copy when the workbench layout matters: tab state is saved beside the
Twin even with `LUNCOSIM_EPHEMERAL_SETTINGS=1`. Alternate baseline and candidate (A/B/A),
from independent copies of the binaries (`cp --reflink=auto`, never hard links, which a
rebuild overwrites).

**Browser:** count `requestAnimationFrame` calls on a page whose computer builds nothing,
and record the graphics chip that the console's `AdapterInfo` line names. Headless Chrome
(`--use-angle=gl-egl`) takes the first EGL driver, often the integrated chip; for NVIDIA
set `__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/10_nvidia.json`. A page
thread that idles below 60 FPS waits for the graphics chip.

## 4. Attribute

1. Separate CPU window, render thread, GPU, simulation tick, workers and UI.
2. Compare Builder and View with everything else equal. A cost only in Builder usually is
   an editor observer, projection or panel.
3. If the queries do not name the owner, capture with Tracy
   ([references/tracy.md](references/tracy.md)) and look at single long events, not only
   averages. Align them with Twin open, readiness and perspective changes.
4. Prove the hypothesis: the suspected span must account for the lost time in the same
   frames or ticks.

Check the build profile first. The dev profile raises named hot crates to
`opt-level = 3` and turns `debug_assertions` off for the libraries, except for Avian,
big_space and egui (`Cargo.toml`, `[profile.dev.package.*]`). Workspace members do not match the dependency
wildcard, and generic kernels take the optimisation level of the crate that instantiates
them. A kernel moved to a new crate needs its own entry.

The checks of wgpu and of the graphics driver are off with them. Set `WGPU_VALIDATION=1` and
`WGPU_DEBUG=1` to look for a rendering fault, never for a measurement.

## 5. Fix at the owner

Look for these causes, most frequent first:

1. **Work every frame that could follow a change.** Use an observer, asset event,
   revision or owner queue. `Changed<T>`/`Added<T>` still scan the population; join
   compatible sources in one `Or` query, and prefer an owner's dirty signal once every
   writer raises it.
2. **False changes.** `ResMut`, `Mut` and `resource_scope` mark a change on mutable
   access, even for an equal value. Compare first; write only a different value.
3. **One invalidation for many things.** Sample values must not wake topology work;
   transform edits must not rebuild structure; readiness must not advance a topology
   revision.
4. **Repeated discovery.** Keep a `QueryState` in the system, never `World::query` per
   call. Share one traversal and one index between consumers. Resolve names once to slots.
5. **Copies.** Borrow or share with `Arc`; project only the fields a consumer reads.
6. **Long main-thread work.** Prepare it through `AsyncWorkAdmission`, bounded, and commit
   at the owner after checking source, revision and scene. Worker order must never choose
   authoritative state.
7. **Deferred commands.** Look at the `system_commands` flush as well as the system. Batch
   equal bundles in stable order, cap items per update, keep the pending marker until the
   last batch commits.

Do not:

- reduce substeps, solver iterations, shadows, terrain detail, resolution or tick rate;
- drop a check (liveness, metadata, bounds, finite values, stale session, atomic commit)
  or cache a live value to make a timing smaller;
- discard queued simulation time, skip a tick, add a timer, a second cache or a fallback;
- move work to another phase and call it a gain: measure the total.

## 6. Verify and report

- Repeat the clean baseline with the changed binary, and one separate Tracy capture if
  you used one.
- Run the production gates of the changed owner (named in the reference files), with the
  negative case. For anything in the tick, require exact state replay against the unchanged
  binary.
- Test invalidation, not only the quiet state: edit, remove, re-add, disable, scene
  replacement, paused edit, teardown with work in flight.
- A micro-benchmark, a removed idle span or a smaller worker time proves only itself. Claim
  a frame or loading gain only from the whole-application measurement.
- Report the clean window, percentiles, scene and settings, startup or settled, capture
  path, concurrent load, the owner changed, and evidence that was not available.

Keep captures under ignored `scripts/perf/captures/`, `.cache/` or `target/perf/`.
