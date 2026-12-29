# 63 — Simulation Thread Ownership

> Status: Design · Stages 1 to 5 (§6) are implemented, stage 6 runs in the scene-test host, later stages are not · Audience: contributors changing the application hosts, simulation composition, presentation, networking or real-time I/O

[`62`](62-deterministic-runtime-and-async-boundaries.md) owns the determinism
contract and requires the whole causal tick to have one owner. This document
owns the thread topology, the boundary between the two Worlds, and the order in
which the current code can move to it.

## 1. Decision

Run the complete authoritative tick in its own `App`/`World` on a dedicated
simulation thread. The window `World` stays on the OS main thread, reads
immutable tick-stamped snapshots and sends typed commands. Neither side waits
for the other.

Moving only Avian is rejected. Commands, Rhai, co-simulation and USD admission
read and write the same `World` during the tick, so the window would have to
wait for the solver. It would also leave about half the tick where it is (§2).

## 2. What the split buys

Crater Cup, High, 1600×1000, uncapped, GTX 1070 Ti, i7-8700K (6 cores,
12 threads), uninstrumented release builds. Each row pools three 240-frame
histories taken late in one run. Frames are divided at 6.8 ms.

| Run | FPS | Short frames | Long frames | Long share | 60 Hz / FPS |
|---|---:|---:|---:|---:|---:|
| `bench_ab1_sched` | 148.6 | 5.27 ms | 8.87 ms | 40.6% | 40.4% |
| `bench_ab2_sched` | 150.4 | 5.17 ms | 8.86 ms | 40.0% | 39.9% |
| `bench_ab3_sched` | 148.4 | 5.24 ms | 8.94 ms | 40.6% | 40.4% |
| `bench_wk4_wake2` | 157.8 | 5.20 ms | 8.19 ms | 38.1% | 38.0% |

The long-frame share equals the tick rate divided by the frame rate, so a long
frame is a frame that contains a fixed tick. In `wake2` the tick service p50 is
2.85 ms and the gap between frame groups is 2.99 ms. One Avian step in that run
takes about 1.46 ms.

- **Expected ceiling from the split alone: about 190 FPS** (5.2 ms), from about
  150. This is inferred from the short frames. It excludes snapshot cost and
  extra CPU contention, and no prototype has measured it.
- **The larger gain is frame consistency.** The 3–3.7 ms alternation disappears,
  and a slow tick, catch-up burst or time-warp no longer delays input or drawing.
- **Simulation rate stops depending on FPS.** The
  [Griffin profile](../reviews/2026-12-02-griffin-frame-gpu-and-cosim-profile.md)
  records 0.82× speed and a 21 s backlog at 55 FPS under Tracy.
- **Frames beyond that need separate work.** In the Crater Cup Tracy capture
  (instrumented, proportions only) the render thread takes 5.9 ms per frame and
  the main thread's `PostUpdate`, `Update` and `PreUpdate` take 3.6, 2.0 and
  1.6 ms. Simulation admission systems that leave those schedules reduce them
  by an amount nobody has measured.

## 3. Threads

| Thread | Owns | Waits on |
|---|---|---|
| Main | OS events, egui, cameras, window `World`, extraction | Render handoff only |
| Render | Bevy `RenderApp` and presentation (exists) | Extracted frame |
| Simulation, one per live world | Sim `App`, fixed clock, Avian, co-simulation commit, simulation Rhai, USD stage, command admission | Next tick deadline or participant receipt |
| Modelica lanes, FMI worker | Solver sessions (exist) | Work lanes |
| Compute pool | Parallel queries, render preparation, Avian parallel phases | — |
| AsyncCompute and IO pools | Parsing, baking, assets, terrain LOD (exist) | — |
| Network | Transport, per-peer interest, diff and encoding | Snapshots, sockets |
| Device I/O, one per HIL bus | Blocking device calls and timestamps | Device |

Rules:

- Build, run and drop the sim `App` on its own thread. `CanonicalStages` holds an
  `Rc`-backed OpenUSD stage, so the `App` cannot be built elsewhere and moved.
  The Modelica soil contact kernel is per thread: each Compute thread that
  solves wheels prepares its own on first use.
- Bevy's task pools are process-global and the first initializer fixes their
  size. Two Apps share Compute. A thread waiting in a pool scope can be given
  unrelated pool tasks, which would put render work inside a tick. Measure tick
  p99 with and without render load before choosing the sim thread's width.
- On six cores the main, render and sim threads take three. Modelica sizes its
  preparation lanes from `cores - 2` (maximum six) and its live lanes from
  every thread past those two, so budget lanes and pools together.
- Only the sim `App` installs Modelica execution and FMI. A second installation
  duplicates their threads.

### Work placement

The tick thread runs only work that changes authoritative state inside the tick.
Everything else reads snapshots or queues and runs elsewhere.

| Work | Runs on | Reason |
|---|---|---|
| Avian step, command admission, co-simulation commit | Simulation | Causal state of the tick |
| Simulation-clock Rhai (scenario `task`/`mission`, simulation hooks), behaviour trees | Simulation | They read and write tick state |
| Modelica and FMI solver steps | Modelica lanes, FMI worker | Already off the tick; the tick only commits their receipts |
| UI and presentation Rhai lanes, tool palette, egui | Main | They act on the window World and send commands |
| Visual animation, interpolation, cameras | Main | Presentation time, not tick time |
| Telemetry encoding, recording, plots, log formatting | Compute or a telemetry thread | Consume snapshots through bounded queues |
| Network diff, encoding, sockets | Network | Peer count must not change tick time |

A slow consumer drops or reports; it never blocks the tick. Logging on the tick
records structured events into a queue, and formatting happens off the thread.

### Throughput

Paced runs hold the tick rate. Unpaced runs (batch, SIL) step ticks back to back
on the simulation thread, so tick cost alone sets speed once presentation has
left it. Parallelism comes from three levels: inside a tick (Avian parallel
phases, Modelica lanes), across in-process worlds (one simulation thread each,
sharing the Compute pool), and across processes for sweeps. Pick the width of
each level from measured tick p99, not from core count.

## 4. Boundary

```text
window World                                   simulation World
  input, panels, tools --- commands ---------->  admission at a tick boundary
  panels, interpolation <-- tick snapshots ----  one per tick in FixedLast
  acks, events, telemetry <-- bounded queue ---  ordered, never blocks the tick
```

**Snapshot.** One immutable `Arc` per completed tick, handed over as the tick
completes. The window queues them in tick order and eases between consecutive
ticks, one interval plus its small arrival queue behind the simulation.
Contents:

- `SimTick`, scene generation, clocks, transport, holds, readiness and faults;
- f64 position, full-precision rotation and velocities for every moving body,
  articulated link and wheel, keyed by `GlobalEntityId`;
- engine exposures, link state and raycast observations;
- visual properties written by the tick (shader parameters, lights, suspension
  and wheel visuals);
- port and Modelica values only for rows the window subscribed to.

The window presents every tick once, in tick order. Its presentation fixed
clock advances at the measured arrival rate of simulated time and keeps a
small queue waiting: one tick, plus the ticks of the longest recent stretch
without a new one beyond the first, whether the simulation thread delivered
ticks in clumps or the window's own frame was long (stretches over 0.1 s are
stalls and are capped). Uneven arrival between the
two threads then neither repeats a pose nor skips a tick. The clock never
advances past the ticks that have arrived: with none waiting it eases onto
the latest tick and waits (an underrun). A backlog longer than 0.1 s of
arriving ticks plus that margin, after a window stall, is dropped.
`PresentationWorldStatus` reports updates and steps that waited for a tick
(`underruns`), ticks dropped (`dropped_ticks`), and the queue that sizes it
(`waiting_ticks`, `arrival_rate`, `arrival_gap_secs`, `frame_peak_secs`). Acknowledgements,
lifecycle edges and telemetry are ordered and travel separately. A full queue is reported and never stalls a tick.
The network `SnapshotMsg` is not this type: it runs at 20 Hz by default, packs
rotation into 32 bits and omits links, ports and co-simulation state.

**Commands.** Reuse the owned `ApiCommandEvent` with global ids and
`SessionInputRecord` for tick-targeted input. The sim side assigns the tick at
admission, because a record that misses its tick is an error today. Each of the
roughly 300 commands and 100 query providers gets one declared owner: simulation
or window. Those counts come from text search.

**Input.** The window World owns the devices. It serves `InjectWindowInput`
(`WindowInputPlugin`), resolves keys into semantic intents on its
`LocalIntentSurface`, and sends the held set with `PresentLocalIntents`
whenever it changes (`LocalIntentPresenterPlugin`). The simulation stores it
in `PresentedLocalIntents`; the controller samples it for the local
embodiment where it samples that World's own device `ActionState`, so vessel
driving and the free avatar take the same `PhysicalIntentFrame` path in both
hosts. No `Entity` crosses: the target is the simulation's local embodiment.
The window's camera locomotion owns the presented avatar pose: its local
embodiment carries the controller's input state (`LocalControllerStatePlugin`)
for mouse look, and the command ports the simulation resolves for the free
avatar return as `MirroredLocalEmbodimentPorts`.
UI callback leases (`ToolHookBinding`) cross the same way: the window surface
keeps its lease and dispatches `RunRhaiToolHook` with the lease value, which the
simulation validates against its tool registry, Twin and scene generation.

**Identity.** The sim assigns every `GlobalEntityId`; the window never mints
one. The window binds the sim's id to its own entity by a key both Worlds
share: the prim path, or the `Provenance::Content` of an entity both Worlds
build without a prim (the world grid, a celestial body by its ephemeris id).
An entity that outlives a scene is named again by the next generation and
keeps its binding. Runtime spawns exist only in the sim and receive their id
there. Raw `Entity` values never cross.

**USD.** The sim owns the editable stage. The window composes its own read-only
stage from the same admitted source and applies the sim's committed operations
in order. It does not show a snapshot from a scene generation it has not
projected. A second stage is affordable, so the window keeps one instead of
replaying immutable projection plans. The `lunco-usd-bevy-stage` example
`stage_cost` builds the plan and two canonical stages from one layer closure
and counts retained heap:

| Scene | Layers | Projection plan | Each canonical stage |
|---|---|---|---|
| `terrain_only` | 4 | 2.0 MiB, 16 ms | 0.14 MiB, 0.5 ms |
| `solar_rover_demo` | 36 | 3.6 MiB, 129 ms | 2.0 MiB, 10 ms |
| `tutorial_lander_mission` | 43 | 5.9 MiB, 294 ms | 5.7 MiB, 22 ms |
| `multi_rover_stress_20` | 30 | 30.0 MiB, 2.7 s | 11.8 MiB, 126 ms |

The figures cover composition and a full prim traversal; reads that pull
property values later can grow a stage.

**Spatial queries.** Camera arms and placement tools need synchronous casts. The
window mirrors collider shapes and poses with no solver. The sim revalidates any
placement before committing it.

**Browser.** The page draws and the simulation has a thread, as on a desktop:
the thread is a Web Worker that runs the page's own wasm module on the page's
memory (`lunco-wasm-thread`), so the same channels, rings and `Arc`s cross the
boundary. What a browser does differently stays in that crate and in the two
hosts:

- The page may not sleep. `page_thread_waits` finishes the linked module: every
  wait of the standard library's locks goes through `lunco_thread_wait32`,
  which sleeps on a thread and looks again at once on the page. A lock that
  both sides take is held for a short time only.
- The page cannot wait for the simulation to start either. The window `App` runs
  at once, because the renderer needs its canvas, and a plugin that is not
  `ready` holds its first update until the simulation has published.
- Receipts, sockets and fetches reach a thread through its event loop. The
  simulation's headless runner is therefore a future there, which serves events
  between two updates (`lunco_wasm_thread::pause`) and holds the same pacing.
- Only the page has the address, the local storage and the canvas. A thread gets
  the address at its start (`page_url`) and hands storage writes to the page
  (`run_on_page`).

Companion workers (Modelica, DEM) stay modules of their own; the thread that asks
for their work owns them. The page needs cross-origin isolation, which
`build_web.sh serve` and the deploy's nginx configuration provide.

## 5. Blockers found in the current code

| Blocker | Where | Resolution |
|---|---|---|
| `!Send` stage read by simulation and editor | [`canonical.rs`](../../crates/lunco-usd-bevy-stage/src/canonical.rs) | §4 USD |
| One prim is one entity with body and transform; presentation hosts add its mesh | `lunco-usd-bevy`, `lunco-usd-avian` | Run `UsdVisualPlugin` in the window World over the projected structure |
| USD animation samples presentation time, including bodies | `lunco-usd-bevy-animation` | Sample bodies on the tick and visuals in the window |
| UI and presentation Rhai lanes receive the live `World` | `lunco-scripting-rhai-runtime` | Assign each lane a World; crossings become commands |
| Diagnostics read authored joint, collider and mass-property components and `WheelRaycast` loads | `lunco-luncosim-edit-ui` | Projection plugin publishes them to the window World |
| Modelica run and compile handlers live in the UI crate | `lunco-modelica-ui` | Move them beside the execution owner |
| Plugins read process arguments and bind ports | API transport, networking, simulation | Pass composition settings in |
| A second `LogPlugin` cannot install its logger | Bevy | Only the process host installs it |

What already fits: UI time control uses typed commands, `PanelCtx` mostly reads
immutably, and the headless host already runs the simulation plugins without a
window. Its runner already waits on tick deadlines and participant receipts.

## 6. Migration

Each stage keeps the application working. Delete the old path of a subsystem in
the stage that moves it.

1. **World-scoped registries (done).** `HookRegistry`, `ToolRegistry` and
   `ModelicaEngineHandle` are per-App resources installed by
   `LunCoCoreRuntimePlugin` and `ModelicaEnginePlugin`. Systems read them as
   resources; workers, script engines and async tasks capture a clone at spawn.
   Gate: `two_apps_in_one_process_keep_separate_policies_and_tools` in
   `lunco-core-runtime`.
2. **Snapshot and command ownership in one World.** Publish the snapshot after
   `FixedLast`, move readers to it, convert the direct writers in §5, and
   declare an owner for every command and query. Gate: snapshot cost per tick is
   measured and no presentation crate queries a moved simulation type.

   Done:

   - Owners. `#[Command(simulation)]` or `#[Command(window)]` is required; the
     reflected `ApiCommandMarker { owner }` carries `lunco_core::WorldOwner`.
     `ApiQueryProvider::owner()` has no default. The 355 commands split 153
     simulation and 202 window; the 113 query providers split 87 and 26.
   - Snapshot. `lunco_physics::snapshot` publishes `SimSnapshot` in `FixedLast`
     after `FixedCycleVerificationSet`, only for integrated cycles. It holds the
     tick, physics time, pause state, holds, fault state and one f64 row per
     rigid body with a `GlobalEntityId`: position, rotation, linear and
     angular velocity, mass and the force-integrated velocity increment, plus
     the solved reaction of every joint with an id and the axle state of every
     raycast wheel with an id (`PhysicsWheelAxle`: steering heading, roll angle
     and rate, suspension travel), which mobility publishes after each step.
     `SimSnapshots` keeps the previous and latest `Arc` and reuses the retiring
     row allocation when no reader holds it.
   - Cost. `SimSnapshots::cost()` records last, mean and max publication time
     and row count; `PhysicsPerformance` reports them as `snapshot_*` fields and
     the `static_wheel_contact` scene test asserts them.
   - Readers moved. The spring-arm camera, wheel-force, physics-arrow and
     rigid-body force gizmos and the Joint State panel read body motion,
     integrated force and joint reactions from the snapshot. No presentation
     crate queries Avian per-tick state (`Position`, `Rotation`, velocities,
     `VelocityIntegrationData`, `JointForces`, `Collisions`, `RayHits`); the
     remaining reads are authored structure listed in §5.

   - Drag commands. `BeginBodyDrag`, `UpdateBodyDrag` and `EndBodyDrag`
     (simulation owner, `lunco-scene-commands`) capture the body state, hold
     it kinematic, seat active-frame poses, and restore or commit through
     `TransformEntity`. The gizmo only converts its proxy pose and sends them;
     USD preview drags stay in the window.
   - Wheel supports. `lunco-luncosim-simulation` observes each wheel's static
     support per tick and appends a `WheelSupportTick` to the bounded
     `WheelSupportContacts` queue (`lunco-mobility`), only when a consumer
     installed it. With a window on its own thread the presentation feed is
     that consumer: it sends each update's ticks to the window's own queue
     (`send_wheel_supports`). Vehicle trails record a tick from it when the
     window presents that tick, instead of reading ray hits, contact pairs and
     body poses. The editor scene test `vehicle_trail_contact` drives rovers
     and checks the window's trails.
   - Render easing. `FixedLast` validates the completed easing endpoints and
     raises `physics-presentation-state-invalid` at the tick; presentation
     only eases validated endpoints and raises no fault.

   Bodies without a `GlobalEntityId` (`Provenance::Local`) are absent from the
   snapshot and the support queue and cannot be dragged.

3. **Split composition.** Separate authority, projection and presentation
   plugins, and measure a second read-only stage. Gate: headless scene tests pass
   without visual plugins.

   Done:

   - Presentation faults. `lunco_core::PresentationFaults` is the typed,
     first-fault-wins report for render, camera-path, terrain-visual and
     runtime-UI contracts. It fails recordings, appears as `/api/ready`
     `presentation_fault` and as `Presentation stopped` in Recent Events, and
     never holds readiness or simulation ticks. The window reports its first
     fault to the simulation World with the scene generation that raised it;
     a report for a replaced scene is dropped, and scene teardown clears the
     fault in both Worlds. Simulation-owned faults stay in `RuntimeFaults`.
   - Inspector writes. Mass, damping and the joint setpoint are local-user
     `SetPorts` writes to the body's `mass`, `linear_damping`,
     `angular_damping` and the joint's `angle` ports;
     anchor and orbit edits author USD only, and the prim's live re-projection
     updates the celestial components.
   - Projector split. `UsdProjectionPlugin` (every host, via `UsdPlugins`)
     binds identities, transforms, visibility, appearance intent, editable
     NURBS definitions, cameras and lights. `UsdVisualPlugin` adds CPU meshes,
     quality retessellation and live primitive-dimension refresh; only the
     windowed application installs it, together with the render backend and
     `ClearColor`. Its `UsdGeometryPresentation` resource is the projector's
     only geometry switch, so headless and server hosts carry the same
     structure, appearance intent, colliders and simulation state with no
     meshes. Appearance intent stays structural because simulation-clock
     policy writes it (route markers), as §4 lists for snapshot rows.
   - Second stage measured. The `lunco-usd-bevy-stage` `stage_cost` example
     builds the projection plan and two canonical stages from one layer
     closure; the §4 table records the results, and the window keeps its own
     read-only stage.
4. **Live simulation rate.** A simulation-owned rate that a typed command
   changes at a tick boundary, carried by every tick-to-time conversion. Render
   easing already interpolates between completed ticks, so a lower rate trades
   fidelity for frame time without visible stepping. Gate: a Rhai scene test
   changes the rate live, sees time and motion stay continuous, and gets an
   invalid rate rejected; deterministic profiles at the default rate are
   unchanged.

   Done:

   - Rate owner. `lunco_core_runtime::SimulationTimeline` keeps the rate as
     segments, so each boundary keeps its seconds after a change and the
     mission clock needs no re-anchor. `SetSimulationRate { hz }` (1–10000 Hz)
     changes the step for intervals that start at the current boundary and moves
     `Time<Fixed>`; each scene starts at 60 Hz. Owners that cannot follow a
     change hold a lock: a networking build does, because lightyear fixes its
     tick duration when the app is built.
   - Conversions. Mission, world and presentation time, telemetry stamps and
     the sampling ceiling, script `dt()`/`elapsed_seconds()`, readiness
     deadline seconds, contact force, the headless host cadence and the scene
     runner's fixed-clock check (`RateTimeline::fixed_elapsed`) read the
     timeline. `TickClock` records each admitted interval's rate, so Modelica
     and FMI derive interval seconds from their own clocks. A network client
     takes its host's tick through `SimulationTimeline::adopt_tick`; a
     participant clock stays frozen across that move and reports any other
     missed or repeated boundary as a fault. An omitted Modelica
     communication period means every tick; an authored one must be a whole
     number of ticks at the rate in force. FMUs check each interval against a
     declared fixed internal step.
   - Gate. `scenarios/tests/simulation_rate_live.rhai` lifts a box at constant net
     acceleration, drops the rate from 60 to 30 Hz in flight, and checks the
     tick steps, the velocity line and the rejection of 0 and 1000 Hz.
5. **Two Worlds, one thread.** Step them in turn. Gate: deterministic profiles
   match the single-World states byte for byte, and scene load, reload and
   teardown pass.

   Done:

   - Presentation World. `lunco_luncosim_runtime::PresentationWorld` owns a
     second `App` built by `lunco_luncosim_core::build_secondary_core_app`
     (no logger, no panic hook, shared task pools) with
     `UsdProjectionPlugin`. It never reads the simulation `World`:
     `presentation_channel` creates a `PresentationFeed` that the simulation
     `App` installs with `install_presentation_feed`, and a
     `PresentationLink` that `PresentationPlugin` installs into another
     `App`: it drains the feed in `First`, mirrors snapshots on fixed steps
     and reports its status in `Last`. `PresentationWorld` steps such an
     `App` for a host that calls `step` in turn after each simulation update
     or runs it on a thread (stage 6); a windowed host installs the same
     plugin in its own `App`.
   - Feed. `Last` systems publish ordered messages on one channel: each
     committed generation outside a scene transition, with a clone of the
     admitted `UsdStageAsset`; the simulation ids of that stage's prims at
     the commit and whenever an id is assigned or upgraded later; and the
     render-quality catalog and selection, which the presentation World never
     resolves itself. A closed channel is reported once and never blocks the
     simulation.
   - Transport. No side waits or locks. Ordered messages use an unbounded
     `crossbeam_channel`. Snapshots and status use bounded
     `crossbeam_queue::ArrayQueue` rings: the writer `force_push`es, so a
     full ring drops its oldest entry, and the reader drains to the newest.
     A snapshot crosses as an `Arc`, so body rows are never copied. The
     snapshot ring is drained after the channel. A snapshot overtakes the live
     poses and clocks of its tick, which the channel carries when the update
     ends; `TicksComplete` follows them, and the window presents no tick
     before it. Otherwise the sky would move a tick ahead of a turned body.
   - Scene following. The forwarded `SceneTransitionStarted` retires the
     mount through `run_scene_teardown_with_entities`, as does a new
     generation that arrives with a mount still in place; the generation
     then mounts the handed-over stage. The
     presentation World opens its own canonical stage from the same layer
     recipe and announces the stage as loaded, so the projector admits its
     descendants. A cleared scene mounts nothing.
   - Identity. The presentation World never mints a `GlobalEntityId`. It
     binds each simulation id to its own entity with the same prim path or
     content provenance. It keeps the followed stage's ids, so a prim it
     rebuilds takes the same identity again.
   - Mirrored rows. The simulation sends a row only when its own state
     changes, and the presentation World can rebuild a prim without the
     simulation changing anything. A mirror therefore holds the newest row
     for as long as the simulation has it, and applies it each time an entity
     takes an identity the row names (`presentation_world/held_rows.rs` for
     rows that name several). The bound entity also gets its body, wheel and
     frame state from the latest snapshot, which a paused simulation does not
     send again. A new mirror follows the same rule.
   - State. `SimSnapshot::scene_generation` names the scene that owns the
     rows. A snapshot of another generation is ignored; each matching row
     becomes a `MirroredBody` with f64 pose and velocities.
   - Status. The presentation World pushes `PresentationWorldStatus` onto
     the status ring; the feed drains it each simulation update and
     `PresentationFeed::status` serves the newest to simulation readers through the `PresentationWorldStatus` query, which `install_presentation_feed` registers.
   - Gate. The deterministic profiles pass against the single-World
     reference with the presentation World live, and the headless scene
     suite is unchanged.
6. **Simulation thread.** Give the sim App the headless runner and run the
   native GUI as two Worlds. Gate: tick cadence holds while the window is
   stalled, frame times lose the two-group pattern, and the stage 5 states
   are unchanged.

   Done in the scene-test host:

   - Threads. `PresentationThread::spawn` builds the presentation World on
     its own thread and steps it once per manual update interval of
     wall-clock time; dropping the handle stops and joins it. The
     simulation keeps the scene-test thread and never waits for it.
   - Poses. `SimSnapshot::physics_frame` names the active physics frame as
     the `WorldGrid`, a frame with a `GlobalEntityId`, or an unidentified
     frame. A site-anchored celestial scene uses its root prim as the frame;
     that prim has a content-derived `GlobalEntityId`, so the frame is
     identified like any other prim. The presentation World resolves it to its own frame entity, and
     `lunco_spatial::coords::solved_body_local_pose`, the same conversion
     the Avian writeback uses, writes each mirrored body's cell-local
     `Transform` under the same BigSpace plugins
     (`lunco_luncosim_simulation::add_big_space_plugins`). The status
     reports posed bodies, the largest distance between a composed grid pose
     and its mirrored position, and why a frame or body could not be posed.
   - Easing. The presentation World reuses `bevy_transform_interpolation`,
     as the simulation does for its own render easing. Each mirrored body
     carries `TransformInterpolation`. The presentation fixed clock steps at
     the simulation tick interval (`SimSnapshot::step_secs`) and is steered by
     the arrival rate; each fixed step takes the next waiting snapshot in tick
     order and poses it, the plugin captures the easing endpoints around that
     step, and its overstep fraction places presented poses between them. A body
     that moved less than 0.1 mm and turned less than 0.00005 rad, which a parked
     vehicle rocks by, keeps its presented pose and has no endpoints
     (`rest_unmoved_bodies`): easing writes the `Transform` of every body that
     has them, and each write recomputes the positions, visibility and shadows of
     all parts of the body. The status reports the fraction (`ease_alpha`), the
     bodies that ease (`eased_bodies`) and those at rest (`resting_bodies`).
   - Live poses. A command or script may pose an entity the snapshot does not
     carry. `forward_live_pose_to_presentation` sends that pose with its tick;
     the window shows it when it presents the tick and eases it at the phase of
     `SimulationPresentationTime`. The window's clock tree resolves from the
     same sample (`ResolveDrawnTime`) and places the orbits with it. Shown on
     arrival it would run ahead of the presented tick and swing against them.
   - Command routing. `lunco_api::command_route` creates one
     `CommandRoute` end per World; `install_command_route` installs it. The
     window end publishes what its World serves once its App is built
     (`publish_window_served`): the window-owned commands its `#[on_command]`
     handlers record in `HandledCommands` and its window-owned query
     providers. Until then the simulation end rejects window-owned calls.
     The simulation end routes the published names, and the window end
     routes every simulation-owned command. A window-owned command therefore
     needs its handler installed in the window App: `SceneSelectionPlugin`
     installs `SelectEntities` in both. A window-owned command whose
     type only the window World registers is routed by name, and the window
     validates its parameters.
     Every other command runs where it is dispatched, so window
     handlers still installed in the simulation App keep working until they
     move. A routed command crosses with its typed params and origin over an
     unbounded `crossbeam_channel`. The owning World admits it in `First`,
     which in the simulation World is a tick boundary, and validates and runs
     it. A command never overtakes the state it was sent against: the
     simulation end marks its messages as admissible in
     `CommandRouteSet::Publish`, after the feed published that update, and the
     window drains the feed between `CommandRouteSet::Receive` and
     `CommandRouteSet::Admit`. The window can still be projecting what the feed
     brought. `SetSceneViewObject` therefore keeps its reply until the prims
     it names are built, and refuses only once projection has settled. A
     handler that needs the calling script's Twin, phase or identity reads
     it from that origin (`ActiveCommandId::origin`); the script bridge's
     `execution_context()` is set only on the thread that runs the script. The
     outcome returns under the caller's id, so `cmd()` callers and
     transports see `pending` and then the owner's terminal result in their
     own `CommandResults`. For an in-process caller the route then raises the
     ordered `command_settled` event (`COMMAND_SETTLED_EVENT`), whose value is
     the map `id`, `command`, `ok`, `status` and, for a refusal or failure,
     `error`, so a script subscribes instead of polling `command_result`. It
     reports that refusal or failure once in the caller's World: one warning
     and the `routed-command-failed` `RuntimeError`, which Recent Events
     shows. A command a window system forwarded has no caller that holds its
     id and raises no event. The store keeps a bounded number of outcomes, so
     the route takes the owner's record of a routed command when it sends the
     outcome back, and the window records none for a command its own systems
     trigger: a caller held off its clock still finds its outcome after any
     number of presentation commands. A command forwarded while another command is
     active keeps that identity, and its terminal outcome also settles that
     command if it is still `pending`, so a window handler can delegate to a
     simulation owner and wait for it. A closed route fails waiting commands, in
     the order of their ids and each in-process one with its `command_settled`
     event, and rejects new ones; it logs the closure once. The presentation
     World installs the window end and serves `StallPresentationWorld`;
     `install_presentation_feed` installs the simulation end.
   - Query routing. The same route carries queries, and the host's list of
     what the window World serves names queries as well as commands. The
     simulation end routes the listed queries; the window end routes every
     query it has no provider for, since the window World registers only the
     providers it serves. A listed query whose local provider is not
     window-owned is rejected. The serving World runs the provider when it
     admits the message in `First`, and the result crosses back. A transport
     request is answered on its correlation. An in-process caller requests
     with `lunco_api::request_query` and reads `QueryAnswers`, bounded like
     `CommandResults`, under its own id; Rhai uses `request_query(name,
     params)` and `query_answer(id)`, which is `pending` until the answer
     arrives; the `query_answered` event, whose value is the request id,
     announces it, so a script subscribes instead of polling. The blocking
     `query()` rejects a routed query because it cannot wait for the other
     World. A closed route fails waiting queries. A script's `cmd()` of a
     window command the simulation has no type for routes it like an API
     call, and the window validates its parameters.
   - Stall. The window-owned `StallPresentationWorld { seconds }` command
     is handled by the presentation World, which validates it and, at the
     end of that update, holds whichever thread steps it (the GUI main loop
     or the scene-test presentation thread) for up to ten seconds; the
     simulation only routes it. The status reports `stalled` and
     `stalls_completed`. `PresentationPlugin` installs
     `ApiEntityRegistryPlugin`, so every host resolves the identities it
     binds to the mirrored bodies.
   - Stage edits. USD documents stay in the simulation World, which applies
     every committed edit to its own canonical stage. Each op the Twin
     projection applies incrementally is appended to `StageEditLog` when that
     resource exists; `install_presentation_feed` installs it. The reference
     layers the stage admitted for those ops are logged with them, and the
     presentation stage admits the same layers before it replays an op. Each
     update
     the feed takes the followed stage's ops. When every op satisfies
     `replays_without_document`, they cross in order as `StageOps`, and the
     presentation World applies them with `replay_stage_op`, the op-to-stage
     mapping the Twin projection uses. A stage replacement
     (`CanonicalStage::replacements` advanced), an op that projects from the
     authored document layer, or a handed-over stage that already carries
     live edits crosses instead as `StageReplaced` with the simulation stage's
     `recipe_snapshot`; the presentation World encodes and opens it and
     commits it with `replace_stage`, the same replacement the simulation's
     document rebuild uses. Both Worlds install `UsdStageReplayPlugin`, the
     shared drain from committed stage changes to projected entities. The
     status reports `stage_ops_applied`, `stage_replacements` and
     `stage_error`. The window-owned query `ReadPresentationAttribute
     { path, name }`, served by the presentation World, answers with the
     composed real value of the presentation stage and rejects an attribute
     without one.
   - Gate. `scenarios/tests/presentation_world.rhai` follows generation 1,
     checks that the stall command is routed (`pending` in the simulation)
     and that the presentation World rejects a zero stall, stalls the presentation World for
     2 s and checks that 30 simulation ticks complete while its updates and
     mirrored tick stay frozen, and waits for it to catch up. It then sets a
     runtime-layer attribute and reads it back from the presentation stage
     as a replayed op through a routed query, checking that the blocking
     `query()` rejects it and that the first answer is `pending`. It removes
     the attribute and checks that a stage replacement carried the removal,
     and checks that a read of a missing attribute is rejected.
     Finally it restarts the scene and checks that the old mount retired on
     the forwarded start edge, that every forwarded transition completed
     (one that started without completing must fail the check), that the
     lifecycle edge arrived, and that the new generation is mirrored. Every mirrored body must be posed within 1 mm and eased between
     two captured endpoints with a fraction in [0, 1]; a larger error or a
     fraction outside that range must fail the check. Presentation waits are bounded in wall-clock
     seconds because the manually stepped simulation outruns the presentation
     cadence.

   Not yet: the GUI still runs one `World`. It needs the GUI's
   window-owned command handlers and query providers installed in the window
   World, presentation readers moved onto the window World, and then the sim
   `App` on its own thread with the headless runner.

   Measured need. In `multi_rover_stress_20` with the window unthrottled,
   pausing the simulation takes the frame from 33.1 ms to 12.7 ms at the `low`
   render profile, but only from 33.8 ms to 32.4 ms at `high`, where the
   frame is bound by rendering (up to 8 point and 8 spot shadow casters).
   The thread split therefore removes about 20 ms of a 33 ms frame wherever
   the renderer is not the limit. Headless, a tick is simulation work:
   physics 3.5 ms, Modelica about 2.8 ms; presentation systems cost under
   1 ms.

   Window World work, in order. The GUI installs 47 plugin groups beyond the
   headless composition: 16 window-only, 17 that read simulation state for
   display, 4 that write it directly, and 10 that own or edit documents.
   1. Ownership fixes inside one World. Done: `SaveScenario` is a
      simulation command in `lunco-luncosim-runtime`; `AddCameraHere` is a
      window gesture that sends the captured pose to the simulation-owned
      `AddCameraPrim`; `ApplyConnectionBinding` and `DropConnectionAsset` plan
      from the window's canvas view and are window-owned; the live Modelica
      compile and run controls live in `lunco_modelica_api::run_control`,
      every host installs them, and the window-owned `CompileFromView`
      resolves the drilled class or the class picker before sending them.
      `LunarSun` carries only physical sun calibration; camera exposure is
      presentation state that `apply_authored_env` puts on each camera.
   2. Feeds the window reads. Done: `forward_event_to_presentation::<E>`
      observes `E` in the simulation World and sends a clone on the ordered
      feed channel with the update that triggered it, after that update's
      mirrored resources and documents; the presentation World triggers it
      in feed order. A threaded host waits for the simulation's first
      publication (`SimulationReady`) before the window's first update. `install_presentation_feed` forwards
      `SceneTransitionStarted`, `SceneTransitionCompleted`,
      `SceneTransitionFailed` and `SimulationLifecycleChanged`. The
      presentation World retires its mount on the start edge, when the
      simulation begins tearing that scene down, and reports the edges in its
      status. `mirror_exposures_to_presentation` sends each changed
      exposure surface and each withdrawn namespace; the window keeps the
      surfaces its own producers write, one producer per namespace. The
      World that presents frames publishes `engine-health` (its frame health
      with the physics and Modelica health it holds) and `camera-status`
      through `PresentationExposuresPlugin`. The GUI host marks its
      simulation with `PresentationExposuresDelegated`, so the simulation's
      `RuntimeExposuresPlugin` leaves those namespaces to the window, which
      mirrors `PhysicsHealthSnapshot` and `ModelicaHealthSnapshot`. Headless
      hosts and the scene runner present in the simulation World and publish
      both there. `ReadExposures` is window-owned: the GUI window serves it
      with the whole registry, and a simulation script reads the window's
      surfaces with `request_query`; its synchronous `query` reads the
      simulation's own registry
      (`ApiQueryProvider::scripts_read_own_world`). Any other window-owned
      query is answered only through `request_query`.
      The window picks the scene, so the simulation mirrors each prim's
      authored `ScenePointerPolicy`, forwards its `RuntimeError`s into the
      window's Recent events, and names the document behind the followed
      scene (`DocBackedTwinScenes::set_followed_scene`), which scene clicks
      need for document edits.
      Runtime markers and runtime objects are native simulation entities that
      the window draws under the same identities. Scene view objects go the
      other way: the window draws them, derives their identity from owner and
      key, and reports `SceneViewRecords` so a script's
      `query("InspectSceneViewObject")` answers in the simulation. A window
      that rebuilds an owner drops its view objects; the simulation raises
      `scene_view.removed` for each, and the script that declared one declares
      it again.
      `command_available` counts the window commands a script can forward.
      `cmd()` of a window command answers `pending`, which `cmd_refused` tells
      apart from a refusal; `this.window_command` waits for the outcome.
      The window holds `FocusPanel` and `ActivatePerspective` until its first
      views are composed.
      `SelectableRoot` and `MobilityRoot` are copied to the window, which
      picks against them. The selection is the window's: it reports `SelectedEntities` by stable
      identity (`receive_window_reports`), so the simulation's exposures,
      `selection.changed` and `query("InspectSelection")` follow it. A tool
      hook gets the focused USD preview in its click context
      (`editor_preview`, `editor_preview_doc`).
      `SceneLoading` is derived in the simulation from transition, progress,
      readiness and fault state. The window's loading cover follows it, then
      stays up while the window draws the view's first complete frame, which
      the window World reports in its own `PresentationReadiness`.
      `ScenePreparation` (the scene load in flight, the USD projection hold,
      the hold for missing scene data and the first simulation-progress hold) is published beside
      `SceneLoadInFlight` and mirrored, so the window's scene-loading notice
      reads the same fact the single-World host reads.
      The window's `ActivePhysicsFrame` is the presentation entity of the
      snapshot's physics frame, and, as in the simulation, its `WorldGrid`
      while none is mirrored. The first tick waits for the window's first
      complete frame, so the simulation also names the committed scene's
      physics frame in the feed, before any snapshot; the window places its
      camera and terrain in that frame from the start.
      Port declarations cross once per change of an entity's port topology.
      Samples cross only for the entities the window reads, only when a value
      or hold changed, and share the declarations they belong to. The GUI host forwards
      `ScriptInstanceRetired` (the guided HUD, scene views and runtime
      markers retire a script's leases), `SceneSourceRepairReady` and
      `DatasetScopeReady` to their window consumers; a removed
      `ScriptedModel` retires its card through the mirrored component.
      The window edits the user's `InputBindingsSettings` and reports them, so
      the simulation's `input_binding(...)` and `input-binding-collision`
      events follow a rebinding. Both Worlds share one settings document
      (`Settings::shared`), which only the window writes to disk.
      The window also reports what only it knows: the port readouts and chart
      series its runtime UI asks for, the diagnostics of the runtime UI and of
      the camera rigs, the Twin
      setting keys it declares, and the `scene.pointer` and
      `viewport.image.measured`/`failed` events scripts wait on, and the
      documents its editor previews hold. The simulation holds a matching
      preview lease, so edits to a previewed component document reach the
      scenes that compose it. The
      simulation sends back the readouts' missing ports and the chart data.
      The window's status history, which Recent Events reads, appends what the
      simulation records and retires it when the simulation does for a scene
      change. `ReadinessRegistry` is mirrored, and the first mirrored exposures
      mark the window's exposures published, so the runtime UI can judge a
      scene settled. A script's window command stays `pending` until the
      window answers; a command with no result of its own answers success.
      The window also installs the mounted scene's `LunCoPolicy` prims
      (`install_presentation_policy_projection`) from its document replica, so
      a simulation script's `SetRhaiPolicy` reaches presentation seams.
      The window follows the simulation's clocks: `TimeTransport`,
      `MissionClock`, `SimulationTimeline`, `SceneTimeState` and the
      celestial clock's map are mirrored, and its time spine derives
      `WorldTime` and `CelestialTime` from the presented tick. The mirrored
      transport drives the window's virtual clock as it drives the
      simulation's: at any rate the window eases one simulated tick per tick,
      and while paused it holds its poses. The window's play/pause control,
      pause hotkey and rate status read it, and the window measures its own
      `TransportThroughput` from the ticks it presents.
      `PresentationWorldStatus` reports `transport_rate`, `transport_paused`
      and `presented_rate`; the `fast_physics_sync` scene test runs physics
      at 4× and checks that the window keeps up, survives a stall without
      slowing physics, and holds while paused. The `crater_cup_realtime`
      editor scene test checks that Crater Cup keeps real time at its step
      rate without skipping a tick, that an unreachable transport rate is
      reported as a shortfall, and that the Scout's mast camera turns at the
      same rate at a throttled step rate.
      `mirror_modelica_rows_to_presentation` presents each Modelica
      participant to the workbench panels: a `ModelicaModel` replica with
      its facts, clock and inputs, and its `ModelicaVariables`, whose names
      cross once per inventory layout and whose values then cross in order
      (`ModelicaVariables::overwrite_in_order`). A participant without a
      prim, such as an editor-compiled model, gets a window entity with its
      `GlobalEntityId`; a prim participant waits for its projected prim. The
      replica is inert: the window installs no Modelica stepping, and a class
      rename reaches the simulation's participants and experiments through
      `follow_class_renames` in the simulation.
      `mirror_ports_to_presentation` gives the window the ports the
      Inspector, Ports panel and connection canvas read. The window's
      `PortRegistry` holds one replica backend, so those consumers use the
      registry API unchanged. Declarations of identified entities cross when
      port topology changes; values and holds cross only for entities the
      window demands by reading them, released after
      `SignalDemandSettings::release_after`. A value not yet sampled is
      absent. `SimConnection`s cross as inert copies with their binding,
      authored endpoints and terminal failure. Writes stay `SetPorts` and
      `ReleasePort` commands.
      `mirror_query_joints_to_presentation` gives the window the joint
      topology its camera follow walks: each simulation Avian joint whose
      bodies carry a `GlobalEntityId` is copied between the window's
      bodies, on the joint's prim entity (a child of the first body when the
      joint has no identity). Without Avian's joint plugin the copy
      is never solved; a removed joint is removed in the window. A joint
      crosses again only when its value changes, because each resend makes
      the camera rebuild its vessel filter.
      `mirror_query_colliders_to_presentation` serves the window's camera
      and placement casts. The window runs no physics: the simulation sends
      each queryable collider's shape (a shared `Collider`), layers, tree and
      pose, and the window keeps Avian's own
      `ColliderTrees` from them through the tree proxy API, so Avian's
      `SpatialQuery` and `GridSpatialQuery` work there unchanged. Only
      dynamic colliders' poses cross each publication; a shape crosses
      when it appears or changes. A collider with a prim lands on its
      projected prim entity, and a celestial body's picking collider on
      the window's own body entity, both by `GlobalEntityId`. A collider
      part the simulation keeps unregistered (an authored collider child, a
      globe contact tile) stays unregistered, so scripts, sensors and
      contacts still address its body; the mirror names it with an opaque
      part key of its own, and the window gives it an entity under its
      body, so vessel filters that walk the hierarchy exclude it. Avian can
      link a part to its body after the part is first sent; the part is then
      sent again and moves under that body. The `follow_attached_parts` scene
      test covers both mirrors through the follow camera.
   3. Workspace and documents: one `WorkspaceResource` owner with a replica;
      the USD editors and prim tree read the window's read-only stage and
      edit through routed commands; Modelica, Rhai and SysML documents are
      served by routed queries. The Modelica workbench's document commands
      (undo, redo, save, format, diagram edits, scratch and duplicate
      models), Fast Run, experiments and the workbench file commands move
      with their document registries, since each acts on a document and on
      the editor buffer that shows it.
   4. Cutover: the GUI builds the window World with `add_presentation` and
      the window, render and UI plugins, and runs the simulation `App` on its
      own thread with the headless runner.

      Done: every native `luncosim` window builds the window `App` first
      (logger, panic hook and task pools), then `SimulationThread::spawn`
      builds the headless simulation on the secondary substrate with the
      presentation feed and the production realtime runner. The API is
      served by the simulation; `Exit` ends it, the closed feed ends the
      window, and closing the window stops the simulation. The window
      presents the mirrored scene with the render stack and the avatar
      camera stack. `mirror_resource_to_presentation` sends a World-portable
      simulation resource to the window in feed order, on each change and
      on removal; the host mirrors `Gravity`, from which the window's
      `GravityPlugin` derives `LocalGravityField`; `install_presentation_feed`
      mirrors the rendering-quality profiles and settings that the
      simulation's Rhai policy validates.
      The window requires a presentation contract, like the single-World
      GUI. `ApplicationPolicyPlugin` installs the application policy set
      into the window's own `HookRegistry` without the scenario runtime, so
      presentation hooks such as `camera.scene_avatar` run there and
      scenario scripts run only in the simulation. The window installs
      `EngineHealthPlugin` and serves `EnginePerformance` from its own
      frames. `mirror_documents_to_presentation` keeps a read-only replica
      of the simulation's USD documents for the window's panels.

      The window World installs the LunCoSim workbench. Its route end
      installs `LocalCommandRoute`: `#[Command]` declares every command type
      in an inventory, the route end registers and observes each
      simulation-owned one, and a window system that triggers one sends it
      through the dispatcher, so
      it crosses like an API call; `#[on_command]` installs no handler for a
      simulation-owned command there. `publish_window_served` fails if the
      window registered such a handler before its route. It also publishes
      the contracts of the window-owned commands and queries the window
      serves, which the simulation lists with its own in `DiscoverSchema`.
      A command projects its `cmd:` occurrence in the World that runs it; the
      window sends each of its occurrences to the simulation, whose scripts
      (tours, tutorials) sequence on them, so the simulation's bus sees every
      command once. The workspace and document verbs (`RenameOpenDocument`,
      `RenameTwinEntry`, `SaveAll`, `SaveAsTwin`) are
      `DocumentCommandsPlugin`, which the simulation installs; the window
      keeps the pickers. `WorkspacePlugin` resolves the default kind of
      `NewDocument` and refuses an unknown one. A picker seam is a plain window
      observer that answers an empty path the window itself triggers, and
      `ShowSaveAsTwinPicker` asks for the folder `SaveAsTwin` requires. Editor
      buffer and keymap commands (`SaveSourceText`, `InvokeEditorIntent`) and
      guided navigation are window-owned. Scene commands,
      scene cameras and selection are part of `LunCoSimSimulationPlugin`;
      the editor adds cameras and selection only where they are missing.
      Dataset provisioning runs in the simulation; the window's provisioning
      surface reads the mirrored `DatasetRegistry` and the forwarded scope
      edges. `NotificationsPlugin` owns toasts in the World that draws them,
      and the simulation's `notify()` reaches it through the route. The user's
      `ProfileSettings` belong to the simulation: File → Network shows the
      mirrored copy and edits it with `SetUserProfile`.
      `ApplicationPolicyPlugin` composes the Scenarios menu in the World whose
      workbench publishes the scene-catalog facts; the GUI host forwards the
      simulation's `ScriptUiRequest`s (asset-lifecycle menus, script context
      menus) to the window's workbench.

      The Modelica workbench (`ModelicaWorkbenchPlugin`) runs in the window
      over replicas. The simulation mirrors the engine's `ModelicaDocument`
      registry (with each host's undo and redo depths, so a replica offers
      history it cannot apply), `LibraryLoadState`,
      `LibraryEditorIndexState`, the source-root `ResourceContextHandle`,
      `ExperimentRegistry` and `ExperimentOrigins`,
      and forwards `ModelicaSessionStarted`, `ModelicaNotice`, `RunCompleted`,
      `RunFailed`, `RunCancelled`, `ExperimentRemoved`, `DocumentSaved` and
      `DocumentSaveFailed`. The engine owns the document commands
      (`lunco-modelica-api`: undo, redo, format, save, Save-As and the
      experiment verbs); `ExperimentDrafts` is view state, so the window's
      `FastRunActiveModel` resolves class and draft and sends an explicit
      `RunExperiment`. A save without a destination is refused by the engine
      and answered in the window by the shared Save picker.
      `mirror_workspace_to_presentation` sends the engine's
      `WorkspaceResource` (Twins, documents and their runtime owners); the
      window keeps its own active document and perspective. The window
      projects diagrams through the simulation's `ModelicaEngineHandle`, a
      shared engine service that only the simulation syncs. Diagram edits
      are planned from the window's canvas: `MoveComponent`,
      `AutoArrangeDiagram` and every canvas and inspector gesture send their
      operations to the engine as one `ApplyModelicaOps`. The engine's
      `CreateNewScratchModel` (and the Modelica `NewDocument`) allocates the
      untitled document and announces it with `ScratchModelCreated`, which the
      window answers by listing the model and opening its tab. A duplicate
      (`DuplicateModelFromReadOnly`, the class browser's Duplicate) is window
      work: the window rewrites the selected class on the task pool and sends
      the copy as `CreateNewScratchModel`; its tab opens in Canvas view on the
      copied class. Every document load is the engine's
      `LoadModelicaDocument` (a source file, library class slice or bundled
      model) under an identity the window reserved for the tab it opened; the
      engine reuses the resident document of the same file and announces
      `ModelicaDocumentLoaded` or `ModelicaDocumentLoadFailed`, on which the
      window binds or closes that tab. The Modelica `OpenFile` is an engine
      load; a tree id or `mem://` name it receives is sent on as the window's
      `OpenModelicaSource`. Session restore reserves the identity, opens the
      tab and sends the saved buffer as `RestoreModelicaDocument`, admitted
      under the owner of the state file that held it (`RestoredOwner`).

      USD session restore sends `RestoreUsdDocument` under an identity the
      window reserves, and the window opens no document itself. The engine
      keeps one document per file: a file or bundled source that is already
      open keeps its document, which takes the saved buffer only when the
      buffer holds unsaved edits and the open document has none. A restore
      whose owner is no longer current, such as a Twin that closed meanwhile,
      is refused. The engine answers every restore with `UsdDocumentRestored`,
      which the GUI host forwards to the window; on it the window opens the
      saved previews on the document the answer names, or closes their tabs
      and reports the refusal. A preview's lease, its Twin's close and the
      scene load therefore all name one identity per file. While a saved
      document is unanswered or refused, the window's codec reports
      `holds_unrestored` and the session is not persisted over the state file
      that holds its edits; `TwinClosed` drops the restores of the Twin that
      closed.

      The window runs its own clock from the mirrored `SimTick`,
      `TimeTransport`, `MissionClock`, `SimulationTimeline` and
      `SceneTimeState`; the
      simulation also sends the celestial clock's offset, scale and regime.
      `SceneTimeSelectionPlugin` runs only in the simulation. From that
      `CelestialTime` the window places the scene with
      `CelestialScenePlugin`, lights it with `EnvironmentLightingPlugin` and
      `AuthoredSunPlugin`, and keeps its camera tracks. A `SetEnvironmentLight`
      forwarded from the simulation is applied in order; one that writes the
      scene's lights waits in `WindowLightUpdates` until the window has
      projected them, and scene teardown retires it. Site physics binding,
      gravity and sampling stay in `CelestialPlugin` and `EnvironmentPlugin`.
      `mirror_component_to_presentation` sends a World-portable projection of
      a component to the presentation entity with the same `GlobalEntityId`,
      holding rows until the prim is projected there.
      `forward_event_projection_to_presentation` sends an event that names
      entities as a projection carrying their `GlobalEntityId`s. Through the
      component mirror the window
      receives each terrain's `TerrainVisualSource` (the surface oracle and
      its visual settings) and streams its own tiles without a second DEM
      build, each draped entity's runtime imagery, the projected `UsdBillboard` and `ScreenConstantMarker`,
      each program's `ProgramDriverId` and `ScriptParams` with the
      `RaycastObservation` it may read, so the drivers that draw (link beams,
      contact markers, the altimeter's beam) run in the window, and
      each scripted entity's document binding. `mirror_scripts_to_presentation`
      sends the script documents and their diagnostics, so the Behaviour
      Editor presents them and runs or saves a draft with routed commands.
      The window resolves the scene's materials with `UsdShaderPlugin`; the
      simulation's `ShaderPortsPlugin` drives live shader values, which reach
      the window as `MirroredShaderLive` and are written onto its resolved
      looks. The simulation also owns live appearance edits
      (`SetObjectProperty`): it records the edited look as `LiveLook`, the
      window puts the recorded look on its entity, and a look authored later
      retires the record. The simulation holds the source of every shader its
      looks name (`LookShaders`), because it checks a value against the
      shader's declared parameters and has no material that keeps the source
      loaded. The application presentation (`lunco_luncosim_presentation`)
      runs in the window with replicas of the simulation's
      `SceneTransitionCoordinator`, `RuntimeFaults` and `TerrainGenStatus`.
      `mirror_signals_to_presentation` carries the simulation's live scalar
      recorders into the window's `SignalRegistry`, which its plots read.
      Each publication is one batch keyed by the simulation's registry slot.
      Every recorder is described (owner `GlobalEntityId`, path, metadata,
      capacity) when it appears or changes owner, metadata or capacity, so the
      window's catalog lists it. Samples cross only for the slots the window
      demands. The window's registry tracks history reads
      (`SignalRegistry::track_history_reads`): a plot, sparkline or inspector
      that reads `scalar_history` demands that replica, and an existence check
      uses `has_scalar_history`, which demands nothing. Each frame
      `publish_signal_demand` turns the reads into simulation slots and keeps
      each demanded until it goes unread for
      `SignalDemandSettings::release_after` (2 s, longer than the slowest
      interface refresh). It publishes the set, latest wins, only when it
      changes. A newly demanded slot is described again with its whole
      history; afterwards it contributes its new `(slot, sample)` pairs. The
      simulation reads a demanded recorder through `scalar_history`, so a
      native physics channel, which is recorded only when read, starts
      recording with the window's demand
      ([telemetry](telemetry-subsystem.md)). A
      released slot's replica keeps the samples it has, so a plot shown again
      draws its last curve until the whole history replaces it in one step.
      A recorder that stops publishing, as every signal of a restarting model
      does, crosses as inactive and its replica keeps its samples; the window
      drops a channel only when the simulation removes the recorder.
      The simulation scans the
      whole registry only when its `catalog_revision` moves or signal
      owners' identities change; otherwise it visits only the demanded slots,
      so a publication costs the shown signals, not the catalog. In a Twin
      with 16,570 recorders and nothing shown, no samples cross.
      `ScalarRecorderId` tells a reused slot from its previous recorder. The
      window appends through `ScalarRecordingBinding`s and holds a recorder
      whose owner has not bound yet. `PresentationWorldStatus.signals_demanded`
      reports the demand, and the `signal_demand_mirroring` scene test
      exercises it through a graph HUD.
      The host states how it presents a simulation
      (`SimulationPresentation`): the split simulation is presented by a
      window, so its scenarios run attended and their presentation commands
      reach the window; a host without a window, headless or offscreen,
      runs its scenarios unattended and acknowledges those commands without
      effect.

      The window samples USD `timeSamples` animation itself
      (`UsdAnimationPlugin`): visibility, appearance and the transforms of
      prims without a body. A mirrored body carries `UsdPoseExternal`, so the
      sampler leaves its pose to the snapshot. A wheel's or body's pose
      excludes its primitive geometry basis: the projection of either World
      mounts an axial primitive's mesh on a basis child (see
      [21-domain-usd](21-domain-usd.md)). A wheel whose own mesh the
      projection does not mount, such as a `Mesh` wheel, is mounted by the
      simulation's wheel setup, and the window makes the same mount from the
      mirrored `MirroredWheelVisual`. The row can arrive before the
      window projects the wheel prim, so the window keeps it as a component
      and `mount_presented_wheel_visuals` mounts the mesh once the prim is
      projected. Projecting a prim writes its authored transform, so
      `pose_projected_mirrored_bodies` poses a mirrored body again in the
      frame its prim is projected, before the mount (`ProjectedBodyPoses`);
      it runs every frame because a paused window runs no fixed step. The
      editor scene test `wheel_visual_orientation` checks the drawn wheels of
      the Crater Cup mules against their axles. A raycast wheel has no body:
      the window takes the wheel's geometry from the mirrored
      `MirroredRaycastWheelVisual`, `steer_presented_raycast_wheels` turns the
      wheel mount, and `pose_wheel_parts`, the same system the simulation runs,
      poses the wheel's children from the snapshot's `PhysicsWheelAxle` rows.
      The editor scene test `wheel_parts` checks the window's treads, hub
      covers and struts.

      Both Worlds share one Twin mount registry: the window's `TwinRoots`
      passes through `SimulationThread::spawn` into the simulation's asset
      sources, so `twin://` assets the simulation mounts resolve in the
      window. Each watching World's `twin://` source adds its own listener to
      the registry, so both reload an edited Twin file. The simulation's USD projection assigns the avatar role
      (`Embodiment`, `LocalEmbodiment`); the window mirrors it, so its camera
      policy seats the view on the authored avatar camera.
      `lunco-camera-runtime` orders `CameraUpdateSet` between the
      interaction step's restore and record. Scene clicks resolve through the
      `PossessionRole` that the avatar owner derives in the simulation from
      `InputPorts`, `ControlBinding`, `MobilityRoot` and `Embodiment`; the
      window mirrors it with `ControlBinding`. The Command Deck offers
      control from the same role. Possession commits in the
      simulation, and its local `BindCameraTarget` and `ClearCameraBinding`
      cross by subject `GlobalEntityId`, so the window binds its own avatar
      camera and `ControlLink` to the same subject. The window
      installs `TerrainFramePosePlugin` and the occlusion budget through
      `TerrainSurfaceVisualizationPlugin`, so its tile publication and
      terrain picking resolve terrains in the mirrored active frame.

      Terrain scatter is deterministic in the layer stack and the oracle.
      The simulation scatters with bodies
      (`TerrainScatterProducts::BodiesAndVisuals`); the window installs
      `TerrainScatterPlugin` with `TerrainScatterProducts::Visuals` and
      mirrors `TerrainScatterSource` (stack, physics identity and scatter
      fingerprint), so it draws the rocks the simulation collides with. A
      terrain that does not stream visual tiles carries
      `TerrainStaticVisual` in the window, which builds its static mesh from
      the mirrored oracle off-thread.

      One World both simulates and renders in one host only: the windowless
      `--offscreen` recorder, which has no window to keep responsive.

      Recording. `--record-offline` captures in the window World and drives
      the simulation's clock through `lunco-time`'s recording clock. The
      recorder holds it with `HoldRecordingClock` while a take is armed,
      which freezes virtual time and runs the simulation host at maximum
      speed, and grants `1/fps` per landed image with
      `AdvanceRecordingClock`; both commands are simulation-owned, so the
      window's triggers cross the command route in order. The clock applies
      one grant per simulation update and publishes `RecordingClockState`
      (grants applied, seconds advanced, settled, completed tick) in `Last`;
      it is settled once no grant is queued, the fixed cycles it admitted
      have run and no causal participant or progress hold keeps the interval
      open. The presentation feed mirrors that state. While it is held the
      window advances its own virtual time by exactly the seconds the
      simulation advanced, presents the latest snapshot unblended
      (`PresentCompletedTick`) and the recorder captures only a settled
      clock whose tick the window presents. The same commands drive a
      single-World recorder, so both hosts capture identical frame times.

      Collider trees. Inserting or removing a proxy refits the ancestors of
      the edited leaf, which requires every AABB moved earlier in the same
      apply pass to be refit first; the window refits a tree before each
      structural edit in a pass that moved it and rebuilds it once at the
      end.

7. **More consumers.** Network thread, several in-process worlds and device I/O.

The `!Send` stage, the prim projector and Rhai lanes carry the most risk.

## 7. Several worlds, networking, SIL and HIL

- **Several worlds today: separate processes.** The headless host and its API
  already support this, with crash isolation and separate task pools. Use it for
  batch runs and parameter sweeps. Stage 1 gives each in-process world its own
  policies and tools; such worlds still need stage 6 for threads. They suit a few live worlds sharing one
  window.
- **Network connections.** One server already serves many peers with per-peer
  interest and diffing. Moving that work to a network thread that reads
  snapshots makes tick time independent of peer count. Joining clients keep the
  existing protocol.
- **SIL.** The unpaced driver advances the same ticks in lockstep with FMI or
  controller processes. FMUs currently share one serial worker, and a hung
  `fmi3DoStep` holds the simulation because the call has no timeout. Add both a
  timeout policy and per-FMU lanes before relying on this.
- **HIL.** No device I/O exists: `lunco-hardware` is one sensor-to-port system.
  Each bus needs its own I/O thread that timestamps samples. The tick latches
  inputs at its start and releases outputs after commit, giving fixed latency.
  Late or missing samples follow an authored policy (hold, fault or stop) and are
  counted. The pacer must accept an external master clock.
- **Real-time limit.** Windows and ordinary Linux can give measured soft
  real-time only. Loops needing microsecond guarantees stay on the device or an
  RT host, with this simulator exchanging at tick boundaries.

## 8. Evidence limits

Source facts were read at `cc989dc93`. Frame figures come from saved runs under
the performance clone's `target/perf/`; `wake2` includes the parked-vehicle sleep
change that is not in that commit. No application was built or run for this
design. Global state inside OpenUSD, Rumoca and Avian was not audited, nor was
the availability of an in-process lightyear transport.
