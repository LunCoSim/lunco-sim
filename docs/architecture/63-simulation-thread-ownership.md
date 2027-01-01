# 63 — Simulation Thread Ownership

> Status: Active · Desktop windows and the browser page run the simulation on its own thread; the `--offscreen` recorder and headless hosts use one World. Open work is in §8. · Audience: contributors changing the application hosts, simulation composition, presentation, networking or real-time I/O

[`62`](62-deterministic-runtime-and-async-boundaries.md) owns the determinism
contract. This document owns the threads, the boundary between the two Worlds,
and the rules for moving state across it.

## 1. Decision

The complete authoritative tick runs in its own `App`/`World` on a dedicated
simulation thread. The window `World` stays on the OS main thread, reads
immutable tick-stamped snapshots and sends typed commands. Neither side waits
for the other.

Do not move only Avian. Commands, Rhai, co-simulation and USD admission read and
write the same `World` during a tick, so the window would wait for the solver.

The split removes tick time from the frame, so a slow tick, a catch-up burst or a
high transport rate does not delay input or drawing, and the simulation rate does
not depend on FPS. It does not help a frame that the renderer limits.

## 2. Hosts

| Host | Worlds | Built by |
|---|---|---|
| Desktop window | window `App` + simulation `App` on a thread | `build_split_gui` (`lunco-luncosim-ui/src/application.rs`), `SimulationThread::spawn` (`lunco-luncosim-runtime`) |
| Browser page | the same; the thread is a Web Worker | the same, over `lunco-wasm-thread` |
| Scene-test runner | the simulation on the test thread, plus a presentation World on its own thread (`PresentationThread::spawn`) | `lunco-scene-runner` |
| Headless, server | one World without presentation | `lunco-luncosim-runtime` |
| `--offscreen` recorder | one World that simulates and renders | `run_offscreen` |

The window `App` is built first and owns the logger, the panic hook and the task
pools. The simulation is built on the secondary substrate
(`build_secondary_headless_app`) and uses the production real-time runner. The
simulation serves the API. `Exit` ends the simulation, whose closed feed ends the
window; closing the window stops the simulation.

`SimulationPresentation` states how a host presents a simulation. A windowed
simulation runs its scenarios attended. A host without a window runs them
unattended and acknowledges presentation commands without effect.

## 3. Threads

| Thread | Owns | Waits on |
|---|---|---|
| Main | OS events, egui, cameras, window `World`, extraction | Render handoff only |
| Render | Bevy `RenderApp` and presentation | Extracted frame |
| Simulation | Sim `App`, fixed clock, Avian, co-simulation commit, simulation Rhai, editable USD stage, command admission | Next tick deadline or participant receipt |
| Modelica lanes, FMI worker | Solver sessions | Work lanes |
| Physics crew (`physics-N`) | Mechanisms that share no body, each solved whole by one thread | Next part of the step; sleeps between steps |
| Compute pool | Parallel queries, render preparation, Avian parallel phases | — |
| AsyncCompute and IO pools | Parsing, baking, assets, terrain LOD | — |

Rules:

- Build, run and drop the sim `App` on its own thread. `CanonicalStages` holds an
  `Rc`-backed OpenUSD stage, so the `App` cannot be built elsewhere and moved.
  The Modelica soil contact kernel is per thread: each Compute thread that
  solves wheels prepares its own on first use.
- The physics crew belongs to the Avian fork. A step hands out work many times, and each
  part takes less time than waking a thread, so the crew stays awake while a step runs.
  It has a thread for each independent mechanism, the simulation thread included, and
  never more than the Compute pool. `--threads 1` in a scene test turns it off. A
  mechanism moves bit for bit the same alone, beside others and on any number of threads.
- Bevy's task pools are process-global and the first initializer fixes their
  size. Both Apps share Compute. A thread that waits in a pool scope can receive
  unrelated pool tasks, which can put render work inside a tick. Measure tick p99
  with and without render load before changing a width.
- Budget Modelica lanes and pools together. Preparation lanes use `cores - 2`
  (at most six) and live lanes use every thread past those two.
- Only the sim `App` installs Modelica execution and FMI. A second installation
  duplicates their threads.
- Only the process host installs `LogPlugin`.

### Work placement

The tick thread runs only work that changes authoritative state inside the tick.

| Work | Runs on |
|---|---|
| Avian step, command admission, co-simulation commit | Simulation |
| Simulation-clock Rhai (scenario `task`/`mission`, simulation hooks), behaviour trees | Simulation |
| Modelica and FMI solver steps | Modelica lanes, FMI worker; the tick only commits their receipts |
| UI and presentation Rhai hooks, tool palette, egui | Main; they send commands |
| Visual animation, interpolation, cameras | Main, on presentation time |
| Telemetry encoding, recording, plots, log formatting | Outside the tick, from snapshots and bounded queues |

A slow consumer drops or reports. It never blocks the tick.

Paced runs hold the tick rate. Unpaced runs (batch, scene tests) step ticks back
to back, so tick cost alone sets speed.

## 4. Boundary

```text
window World                                   simulation World
  input, panels, tools --- commands ---------->  admission at a tick boundary
  panels, interpolation <-- tick snapshots ----  one per tick in FixedLast
  acks, events, telemetry <-- ordered feed ----  never blocks the tick
```

`presentation_channel` creates the two ends. The simulation installs its end with
`install_presentation_feed`; the window installs `PresentationPlugin`, which
drains the feed in `First`, mirrors snapshots on fixed steps and reports in
`Last`.

### Transport

- The window applies the ordered messages of one simulation update together, once all
  have arrived. A frame never sees half of an update, such as an open Twin whose
  documents have already closed.
- Ordered messages use an unbounded `crossbeam_channel`. A closed channel is
  reported once and never blocks the simulation.
- Snapshots and status use bounded `ArrayQueue` rings. The writer
  `force_push`es, so a full ring drops its oldest entry. A snapshot crosses as an
  `Arc`; body rows are never copied.
- A snapshot overtakes the live poses and clocks of its tick, which the channel
  carries when the update ends. `TicksComplete` follows them, and the window
  presents no tick before it. Otherwise the sky would move a tick ahead of a
  turned body.

### Snapshot

`lunco_physics::snapshot` publishes `SimSnapshot` in `FixedLast`, only for
integrated cycles. It holds the tick, scene generation, physics time, pause
state, holds, fault state and the active physics frame, and one f64 row per rigid
body with a `GlobalEntityId`: position, rotation, velocities, mass and the
force-integrated velocity increment. It also holds the solved reaction of every
joint with an id and the `PhysicsWheelAxle` state of every raycast wheel.
`PhysicsPerformance` reports its cost as `snapshot_*` fields.

- A snapshot of another scene generation is ignored.
- Bodies without a `GlobalEntityId` (`Provenance::Local`) are absent from the
  snapshot and the wheel-support queue, and cannot be dragged.
- No presentation crate queries Avian per-tick state. Read the snapshot.
- The network `SnapshotMsg` is a different type: 20 Hz by default, packed
  rotation, no links, ports or co-simulation state.

### Presenting ticks

The window presents every tick once, in tick order. Its fixed clock advances at
the measured arrival rate of simulated time and keeps a small queue: one tick,
plus the ticks of the longest recent stretch without a new one. Stretches over
0.1 s are stalls and are capped. The clock never passes the ticks that have
arrived; with none waiting it eases onto the latest tick and waits (an
underrun). After a window stall, a backlog longer than 0.1 s plus that margin is
dropped. `bevy_transform_interpolation` captures the endpoints of a step and
`ease_mirrored_bodies` eases each mirrored body between them. Both Worlds ease on
the calling thread (`ease_on_calling_thread`), because waking the task pool costs
more than visiting every body. A body that moved less than 0.1 mm and turned less than
0.00005 rad keeps its presented pose (`rest_unmoved_bodies`): easing rewrites
`Transform`, which recomputes the positions, visibility and shadows of all parts.

`forward_live_pose_to_presentation` sends a pose that a command or script writes
to an entity the snapshot does not carry, with its tick. The window shows it when
it presents that tick. Shown on arrival it would run ahead of the tick.

The `PresentationWorldStatus` query reports underruns, dropped ticks, the waiting
queue, arrival rate and gaps, easing, posed bodies and their largest error,
transport and presented rate, stage edits, stalls and demanded signals.

### Commands

`#[Command(simulation)]` or `#[Command(window)]` is required, and
`ApiQueryProvider::owner()` has no default. `lunco_api::command_route` creates one
`CommandRoute` end per World.

- The window publishes what it serves once its App is built
  (`publish_window_served`): the window-owned commands that its `#[on_command]`
  handlers record in `HandledCommands`, and its window-owned query providers. A
  window-owned command therefore needs its handler installed in the window App;
  until then the simulation end rejects it. `publish_window_served` fails if the
  window registered a handler for a simulation-owned command before its route.
- The window end routes every simulation-owned command and every query it has no
  provider for. A window system that triggers a simulation-owned command sends it
  through the dispatcher (`LocalCommandRoute`).
- The owner admits a routed command in `First`, which in the simulation is a tick
  boundary, and validates it there. A command never overtakes the state it was
  sent against: the simulation marks messages admissible in
  `CommandRouteSet::Publish`, and the window drains the feed between
  `CommandRouteSet::Receive` and `CommandRouteSet::Admit`.
- A handler that needs the caller's Twin, phase or identity reads
  `ActiveCommandId::origin`. The bridge's `execution_context()` exists only on the
  thread that runs the script.
- The outcome returns under the caller's id: `pending`, then the owner's terminal
  result. An in-process caller also gets the ordered `command_settled` event with
  the map `id`, `command`, `ok`, `status` and, for a refusal, `error`. The route
  reports a refusal once in the caller's World: one warning and the
  `routed-command-failed` `RuntimeError`. Do not report it again at the caller.
- A command forwarded while another is active settles that command too if it is
  still `pending`, so a window handler can delegate to a simulation owner.
- A closed route fails waiting commands and queries and rejects new ones.
- Queries are answered asynchronously. Transports get the answer on their
  correlation; in-process callers use `lunco_api::request_query` and
  `QueryAnswers`; Rhai uses `request_query(name, params)` and `query_answer(id)`,
  announced by the `query_answered` event. The blocking `query()` rejects a routed
  query. `ReadExposures` is the exception: a simulation script's `query` reads the
  simulation's own registry (`scripts_read_own_world`).
- Each World projects the `cmd:` occurrence of the commands it runs, and the
  window sends its occurrences to the simulation, so tours and tutorials see every
  command once.

### Input

The window owns the devices. It serves `InjectWindowInput` (`WindowInputPlugin`),
resolves keys into intents on its `LocalIntentSurface`, and sends the held set
with `PresentLocalIntents` when it changes. The simulation keeps it in
`PresentedLocalIntents`, and the controller samples it for the local embodiment.
Do not read device input in the simulation World. The window's camera locomotion
owns the presented avatar pose. Tool callback leases (`ToolHookBinding`) cross
with `RunRhaiToolHook`; the simulation validates them against its tool registry,
Twin and scene generation.

### Identity

The simulation assigns every `GlobalEntityId`; the window never mints one. The
window binds an id to its own entity by the prim path, or by
`Provenance::Content` for an entity without a prim (the world grid, a celestial
body). Runtime spawns get their id in the simulation. Raw `Entity` values never
cross.

### USD

The simulation owns the editable stage and the documents. The window composes its
own read-only stage from the same admitted source. `StageEditLog` records each op
that the Twin projection applies; ops that satisfy `replays_without_document`
cross as `StageOps`, and any other change crosses as `StageReplaced` with the
simulation's `recipe_snapshot`. Both Worlds use `replay_stage_op`, `replace_stage`
and `UsdStageReplayPlugin`. The window-owned query
`ReadPresentationAttribute { path, name }` reads the window's composed value.

`UsdProjectionPlugin` runs in every host. `UsdVisualPlugin` adds meshes and runs
only where frames are drawn.

A second stage is affordable. The `lunco-usd-bevy-stage` example `stage_cost`
measures it: about 2 MiB for a 36-layer rover scene and 12 MiB for
`multi_rover_stress_20`.

### Spatial queries

Camera arms and placement tools need synchronous casts. The window mirrors
collider shapes and poses without a solver
(`mirror_query_colliders_to_presentation`) and keeps Avian's `ColliderTrees`, so
`SpatialQuery` and `GridSpatialQuery` work there unchanged. The simulation
revalidates a placement before it commits. Inserting or removing a proxy refits
the ancestors of the edited leaf, so refit every AABB moved earlier in the same
pass first.

### Browser

The thread is a Web Worker that runs the page's own wasm module on the page's
memory (`lunco-wasm-thread`), so channels, rings and `Arc`s cross unchanged.

- The page may not sleep. `page_thread_waits` finishes the linked module: a lock
  wait sleeps on a thread and spins on the page. Hold a lock that both sides take
  only for a short time.
- The page cannot wait for the simulation to start. The window `App` runs at once
  and a plugin that is not `ready` holds its first update.
- Receipts, sockets and fetches reach a thread through its event loop, so the
  headless runner is a future there that serves events between two updates
  (`lunco_wasm_thread::pause`).
- Only the page has the address, local storage and the canvas. A thread gets the
  address at its start (`page_url`) and hands storage writes to the page
  (`run_on_page`).
- The page needs cross-origin isolation, which `scripts/build_web.sh serve` and
  the deploy's nginx configuration provide.

Modelica and DEM workers stay modules of their own; the thread that asks for
their work owns them.

The start function of every module calls
`lunco_worker_transport::run_constructors`. Otherwise the linker puts all
constructors in front of each exported function, and a compiled model that calls
the module for a sine repeats the start of the whole module. The browser builds
check this in the linked files (`scripts/check_wasm_exports.py`).

## 5. Which World owns what

| Subject | Simulation | Window |
|---|---|---|
| Scenario scripts, tools, simulation policy | runs them | mirrored script documents and diagnostics |
| Presentation hooks (`camera.scene_avatar`, runtime UI) | — | own `HookRegistry` through `ApplicationPolicyPlugin`, plus the mounted scene's `LunCoPolicy` prims |
| Clocks | `TimeTransport`, `MissionClock`, `SimulationTimeline`, `SceneTimeState`, celestial map | mirrored; derives `WorldTime` and `CelestialTime` from the presented tick |
| Selection, active perspective, editor buffers, pickers, experiment drafts | receives reports | owns |
| Documents, undo, save, experiments, workspace Twins | owns | read-only replicas; sends routed commands |
| Modelica sessions | compiles and steps | inert `ModelicaModel` replicas |
| Ports | owns | replica backend in `PortRegistry`; writes are `SetPorts` and `ReleasePort` |
| Telemetry recorders | owns | catalog plus samples of demanded signals |
| Terrain | bodies, colliders, surface oracle | own visual tiles and rocks from the mirrored oracle |
| Lights, sky, materials | physical sun, live shader values, `LiveLook` | resolves and draws them |
| `engine-health`, `camera-status` exposures | headless and scene-test hosts | windowed hosts (`PresentationExposuresPlugin`) |
| Runtime faults | `RuntimeFaults` | `PresentationFaults`, reported to the simulation with its scene generation |
| User settings | receives input bindings | one shared document (`Settings::shared`), which only the window writes to disk |
| Prims without a body that carry `timeSamples` | — | samples them (`UsdAnimationPlugin`, `UsdSkelPlugin`) |

`PresentationFaults` holds the first render, camera-path, terrain-visual or
runtime-UI fault. It fails recordings and appears as `/api/ready`
`presentation_fault`, and never holds readiness or ticks.

## 6. Moving state across the boundary

Choose the smallest mechanism in `lunco-luncosim-runtime/src/presentation_world.rs`:

| Need | Function |
|---|---|
| A World-portable resource, on change and removal | `mirror_resource_to_presentation` |
| A component, to the entity with the same `GlobalEntityId` | `mirror_component_to_presentation`, `mirror_component_copy_to_presentation` |
| An event in feed order | `forward_event_to_presentation` |
| An event that names entities | `forward_event_projection_to_presentation` |
| A message | `forward_message_to_presentation` |
| A pose the snapshot does not carry | `forward_live_pose_to_presentation` |

Rules for a new mirror:

- Send a row only when the simulation's state changes. The window can rebuild a
  prim while the simulation changes nothing, so the mirror keeps the newest row
  and applies it each time an entity takes the identity
  (`presentation_world/held_rows.rs`). A row can also arrive before its prim is
  projected; hold it.
- Projecting a prim writes its authored transform.
  `pose_projected_mirrored_bodies` poses a mirrored body again in the same frame,
  every frame, because a paused window runs no fixed step.
- Send values on demand. Port values and signal samples cross only for what the
  window reads and are released after `SignalDemandSettings::release_after` (2 s).
  Declarations cross once per topology change. An unsampled value is absent, not
  zero. Use `has_scalar_history` for an existence check: `scalar_history` demands
  the signal.
- `ScalarRecorderId` separates a reused registry slot from its previous recorder.
- The mirrored Avian joint copy is resent only when its value changes, because
  each resend makes the camera rebuild its vessel filter.
- Retire the row at scene teardown. The forwarded `SceneTransitionStarted` retires
  the window's mount through `run_scene_teardown_with_entities`.
- The window reserves a document identity before it asks the simulation to load or
  restore a document. The engine keeps one document per file and answers under the
  identity it chose; the window binds or closes its tab from that answer. A
  session is not persisted over a state file whose restore is unanswered.
- `SetSceneViewObject` keeps its reply until the prims it names are built.

Recording: the window's recorder holds the simulation's clock with
`HoldRecordingClock` and grants `1/fps` per written picture with
`AdvanceRecordingClock`. See [offline recording](../offline-recording.md).

### Simulation rate

`SimulationTimeline` keeps the tick rate as segments, so each boundary keeps its
seconds after a change. `SetSimulationRate { hz }` (1–10000 Hz) takes effect at the
current boundary and each scene starts at 60 Hz. Derive interval seconds from the
timeline or a `TickClock`, never from a constant. An owner that cannot follow a
change holds a lock; a networking build does, because lightyear fixes its tick
duration when the app is built.

### Verification

| Gate | Proves |
|---|---|
| `presentation_world` | routed command and query, stall without slowing ticks, stage edit replay and replacement, scene restart, poses within 1 mm |
| `fast_physics_sync` | 4× rate, stall and pause in the window |
| `crater_cup_realtime` (editor) | real time without skipped ticks |
| `simulation_rate_live` | live rate change and rejected rates |
| `signal_demand_mirroring` | demanded samples only |
| `follow_attached_parts` | joint and collider mirrors |
| `wheel_visual_orientation`, `wheel_parts`, `vehicle_trail_contact` (editor) | drawn wheels and trails |
| `two_apps_in_one_process_keep_separate_policies_and_tools` (`lunco-core-runtime`) | per-App registries |

`StallPresentationWorld { seconds }` holds the window for up to ten seconds. Bound
presentation waits in wall-clock seconds: a manually stepped simulation outruns
the presentation.

## 7. Several worlds, networking, SIL and HIL

- **Several worlds: separate processes.** The headless host and its API give crash
  isolation and separate task pools. Use them for batch runs and sweeps.
- **Network.** One server serves many peers with per-peer interest and diffing,
  inside the simulation World.
- **SIL.** The unpaced driver advances the same ticks in lockstep with FMI or
  controller processes. FMUs share one serial worker, and a hung `fmi3DoStep`
  holds the simulation because the call has no timeout.
- **HIL.** `lunco-hardware` reads devices only: Modbus registers, serial text lines
  and HTTPS JSON (`WatchModbus`, the serial and `WatchJson` commands), each on its
  own threads. A reading is a session input, admitted at the next fixed tick and
  published there as an event. Nothing writes to a device.
- **Real-time limit.** Windows and ordinary Linux give soft real time only. Loops
  that need microsecond guarantees stay on the device or a real-time host and
  exchange at tick boundaries.

## 8. Open work

- A network thread that reads snapshots, so tick time does not depend on peers.
- Several simulation threads in one process.
- A timeout policy and separate lanes for FMUs.
- Device output, and a pacer that accepts an external master clock: inputs latch at
  tick start, outputs release after commit, and late samples follow an authored
  policy.
