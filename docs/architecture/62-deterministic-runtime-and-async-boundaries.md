# 62 — Deterministic Runtime and Async Boundaries

> Status: Active · Contract for ordering, clocks and asynchronous work. Exact replay is proven for the reference scenes in §8, not yet for every simulation; open gaps are in §9. · Audience: contributors changing USD, Modelica, SysML, Rhai, physics or scene lifecycle

This document states where work may run asynchronously and where its result may
change the authoritative simulation. Thread topology belongs to
[63](63-simulation-thread-ownership.md), the exchange phases to
[22](22-domain-cosim.md), and clocks to [19](19-unified-time-and-clock.md).

## 1. The guarantee

For one build, admitted scene revision, initial state and ordered input stream,
each simulation tick applies the same state transitions in the same order. Worker
completion, ECS archetype layout, hash-map iteration, render cadence and UI timing
never choose what an authoritative hook or solver sees.

The results also have the same bits on every computer, for solvers registered as
`deterministic` (§8). Rendering and interpolated presentation are outside
authoritative state.

Rules that follow:

- The runtime is event driven. Do not poll for readiness on each tick and do not
  add a second authoritative time source.
- `SimulationPresentationTime` is the single published sample between completed
  physical states. Animation and physical easing consume that sample. It advances
  monotonically across pause and coupling waits, and a retained backlog never
  becomes an extrapolation fraction.
- The window draws everything in the physics frame at one moment: rigid bodies and
  the poses that scripts set are both placed after the frame's fixed steps. A
  camera placed at the start of the frame trails the body it films by one frame
  time, which changes from frame to frame, and the body jumps about in the picture.
  Poses outside that frame keep the clock tree's moment, with the orbits.
  A camera selected together with a new pose is shown when that pose is
  (`ArrivingCameraPoses`), so a cut never shows its old place.
- Missing resident terrain collision holds shared simulation admission as well as
  physics, so guidance and engine state cannot run ahead of a waiting body. The
  terrain owner evaluates residency after every physics step, so a burst stops at
  the first tick whose footprint reaches a tile that is not live. Tiles are
  baked and placed before that, so the hold is the exception. An assembly that
  provably cannot reach the surface needs no tiles and does not hold; the decision
  uses only its pose, velocity, ray sensors and the surface. Gates:
  `collider_ring_burst_support.usda` and `collider_ring_out_of_reach.rhai`.
- Fixed admission refreshes the physics hold after asynchronous coupling
  completion, so force delivery and integration use the same clock state.
- Avian's native XPBD passes and island sleeping order by ascending live entity
  index. That is stable inside one World and relies on deterministic entity
  creation and topology admission. It is not a source identity.
- World positions and authored values stay f64. Avian's solver uses f32
  internally; see [Data precision](../principles.md#data-precision).

## 2. Cycles, clocks, and invocation context

A **clock** answers which time and delta an operation observes. A **cycle** answers
when and in what order it runs. A Bevy system set does not create a clock, and a
clock domain does not schedule its consumers.

`RuntimeCycleSet` (`lunco-core/src/cycles.rs`) names these cycles:

| Cycle | Work | Clock contract |
|---|---|---|
| `Lifecycle` | scene/Twin admission and teardown | discrete, no elapsed time |
| `IdentityAdmission` | stable ids for projected entities | discrete, after lifecycle |
| `EntityIndex` | API and path lookup indexes | discrete, after identities, before time advances |
| `Simulation` | co-simulation, Rhai behavior, controllers, physics | fixed `SimTick` |
| `Interaction` | avatar and camera | wall-rooted `interaction` domain |
| `Command` / `Repl` | command admission, one-shot script evaluation | application cadence; never advances simulation time |
| `Telemetry` | delivery of fixed-tick samples | bounded frame work; samples keep their source tick |
| `Ui` | workbench, tool and menu hooks | host frame and input |
| `Visualization` / `Presentation` | LOD, render preparation, visual projection | presentation cadence; terrain cover reselection is capped at 30 Hz of `Time<Real>` |

A cycle label gives order and ownership. It does not isolate CPU cost or create a
cadence. Bevy's owning schedule is the execution boundary. Do not build a second
general scheduler; add a dedicated schedule only when a cycle needs its own
cadence, a real skip boundary or its own overload policy.

A host installs only the capabilities it needs. Do not install every system and
hide it behind `run_if`. Headless hosts omit terrain LOD, visual maps and overlays;
terrain physics, height queries and collider admission stay in the shared
simulation composition.

### Order before a tick

`PreUpdate` runs `Lifecycle` → `IdentityAdmission` → `EntityIndex` →
`SimulationAdmissionSet`, so `find_path` sees an admitted reference on the first
resumed tick. `ClockProjectionSet` runs in `First`, before the next virtual delta is
sampled. Solver receipts commit in the `SimulationCompletions` schedule: after
message rotation in `First`, and before each held fixed cycle. No path waits on
unfinished work or reruns the application update.

Any `FixedLast` owner that may find new causal work publishes its hold through
`SimulationProgressAdmissionSet` before the clock closes the burst.

### Fixed-step service

The time owner drains complete `FixedMain` cycles before `Update`: at most
`MAX_FIXED_STEPS_PER_SERVICE` (128) per host update and, for ordinary service, a
1/30 s wall deadline. Transport, scene time, progress and coupling admission are
checked before every cycle. Demand that is left stays in `Time<Fixed>::overstep`.
It is never discarded in a live scene; scene teardown retires it with its world.
Transport rate changes the wall interval between ticks, not the tick.

A fixed step is not a promise of wall-clock service. `SimulationTimingProfile`
reports the last 240 tick service times, the fixed-loop duration, the pending
duration and the achieved rate. It excludes asynchronous Modelica work; measure
that with `CosimStatus` and Tracy. Worker spans overlap, so their sum is not elapsed
step time.

A host without a window (`HostAwaitsReceipts`) awaits receipts within the ordinary
deadline instead of restarting an update for each one. A browser thread cannot wait,
so its runner does the same between two updates: it takes receipts from the event loop
and runs the cycles that are still due until the same deadline. Offline recording and scene
tests use an unpaced driver that advances the same ticks on demand.

### Execution context

Each Rust cycle boundary supplies an immutable `RuntimeExecutionContext`
(`lunco-runtime-context`) to its systems, hooks and scripts:

- owner scope (`Core`, `Application`, `Twin`, or `Scene` for a loaded scene that no
  open Twin owns) and generation, plus an exact `target_twin_id` when it acts on a
  mounted Twin;
- cycle and phase;
- the clock identity and its `{ time, delta }` sample;
- a logical sequence: `SimTick` for simulation, an owner sequence for application
  work, none at a discrete boundary;
- the producer stamp for event-driven calls.

Rules:

- A nested function or hook inherits the caller's context. It cannot choose another
  clock. An event keeps its producer stamp while its consumer has its own cycle.
- `target_twin_id` grants no capability and cannot redirect a Twin-owned caller.
- The hook registry rejects a clock that does not match the cycle, a clocked
  context without a finite sample, a discrete context with elapsed time, and a
  Core/Application route with a generation other than zero.
- A script of a scene reads and drives that scene in the same way with and without an
  owning Twin. A library scene in a web page and the scene of a joined client have none.
  The scene of a joined client brings the `tools/*.rhai` libraries of the host's Twin in
  a scope of its own (`ToolScope::Scene`). No program compiles while a library that it
  names is still loading, and the scope ends with the scene.
- An owner with no classified cycle uses `invoke_unclassified`. Its `scope`, `cycle`
  and `generation` are Rhai unit; no route is invented.
- `sim_tick()`, `dt()` and `elapsed_seconds()` are Rhai errors outside simulation
  execution. `dt()` is the configured fixed step, also at tick zero.
- Rhai reads the context with `execution_context()` and the clocks with
  `clock_snapshot()`. Twin-scoped scripts do not see workspace selector ids or
  private mount authorities.
- `@peer host|client|both` selects the network peer, not the owner scope.
- Deferred calls keep their `CommandOrigin::Rhai`; queue membership does not change
  phase, clock or sequence.

The scene transaction coordinator owns the Twin scene generation. It advances only
after the matching transition succeeds and emits `SceneTransitionCommitted`. Other
Twin-scoped owners read this value and keep no private counters. Discrete Twin
lifecycle callbacks use generation zero until a scene commits.

Physics initialization, generated Modelica synthesis, `scene.time.select` and
`usd.component_refresh` run as `Twin/Lifecycle/Preparation` with the exact
transition generation. A result for a replaced transition is ignored.

### Scenario ownership and lifecycle

- `TwinOwnedScript` carries a stable `TwinId`; `SceneOwnedScript` marks a program
  projected from the current scene. A scenario with neither is application-owned
  and survives Twin transitions. API-launched scenarios use the persistent
  `WorldRoot`.
- A host made by `RunScenarioAsset` carries `Provenance::Authoritative` and gets an
  admitted identity. Without it the `me` id is zero and physics access fails.
- `ScenarioLease` captures the Twin owner and scene revision through compilation.
  Both must still match when the result is consumed.
- Order: `simulation_dependencies` (optional, read-only plan), module initialization
  once, `on_start` once, then `on_event` and tasks. There is no `on_init` or
  `on_ready`.
- `on_start` runs at `SimTick=0` in a fresh process and the first `on_tick`,
  Modelica exchange and physics step run at `SimTick=1`. The tick stays monotonic
  across scene changes.
- Presentation programs of a Twin or the application can start without a scene.
  Scene-bound and simulation programs wait for scene readiness.
- `@timing simulation` is the default. `@timing presentation` uses `Time<Real>`
  frames, has its own bounded event queue and submits typed commands; direct world
  writes are rejected.
- A script with an unknown `@peer`, timing or directive is skipped with a document
  diagnostic. The host and other scripts continue.
- `on_visualization(me, ctx)` runs once per source or scene generation in
  `PreUpdate`, after scene, document and terrain holds clear and before the first
  tick. It may only use `SetSceneView`, `SetSceneViewObject`,
  `SetSceneViewObjectPosition` and `UpdateUsdCurveView`.
- `on_stop` runs with the stored outgoing Twin id before sources are released.

### Scripts in a network session

- **A user's own actions** (clicks, menus, panels, snippets) run on every peer that
  has a user, with that user's authority.
- **A scene program** runs on the host unless it declares `@peer client|both`. On a
  client it may issue window-owned commands, ask for or release control, drive the
  endpoints its session owns, draw runtime objects without colliders, and call
  `ask_host`. Any other command is dropped with a document warning.
- **No script writes a client's world directly.** What a command may do on a client
  follows from its declared owner and `CommandPolicyRegistry`.

A scene action that any user may start and all see runs as one `@peer both`
program:

1. A click calls `ask_host(action, value)`. The host's program gets a `host.request`
   event with `action`, `value` and `peer` (absent on the host's own window).
2. The host's program decides and acts, or calls
   `refuse_request(peer, action, reason)`; that user reads the reason in the status
   bar.
3. The host's program calls `publish_session_value(key, value)`. Every peer, also one
   that joins later, gets a `session.value` event and `session_value(key)`.

The host's program can also know who asks. After a user has signed in with a Solana
wallet (`SignIn`), `query("NetworkStatus", #{})` on the host has the address in
`sessions[].wallet`, and a `session.wallet` event tells of each change
([sign-in](../../crates/lunco-sign-in/README.md)).

Scene end clears the published values. Reference: `twin_navigation.rhai`.

## 3. One authoritative simulation transaction

`lunco-core-runtime` owns the fixed tick, the reason-keyed `SimulationProgress` gate
and the per-step barrier. `SimulationProgress` holds operations that must commit
before authoritative time advances. It is not a readiness bit for everything:
parsing, analysis, editor work, optional LOD and presentation stay outside it.
`TimeTransport` keeps the user's requested mode and rate while the gate holds.
`clock_snapshot().simulation_progress` lists the held owner, operation and reason;
`/api/ready` lists preparation waits.

Every hold has an exact owner key. Only the matching operation releases it, and a
stale completion cannot release a newer hold.

| Hold | From | Until |
|---|---|---|
| `StartScene` | program start with a chosen scene; every web page | the first transition starts, or the page sends `RunWithoutStartScene` |
| Scene lifecycle | transition start, by `SceneTransitionId` | authoritative assets and structural projection settle |
| `UsdDocumentProjection` | a persistent edit to the mounted primary document, or a reference batch | the ECS projection reaches that document generation |
| `UsdSimulationTopology` | mounting a root | its first topology index commits; later generations keep the last index |
| `UsdDomainProjection` | discovery of a USD Modelica network | its `SimComponent` ports are published |
| `ModelicaPreparation` | a causally required participant without a compiled session | compile result or terminal error |
| `ScriptPreparation` | `EmbeddedScenarioPath` is published | `on_start` completes |
| `ScriptSourcePreparation` | `RunScenarioAsset` | the source attaches |
| `TwinPolicyPreparation` | Twin policy read | policy commits |
| Physics body admission (`PhysicsHolds::BODY_ADMISSION`) | dynamic endpoints staged | bodies, joints and differentials admitted |

- An edit issued inside a tick completes that tick, then holds before the next one.
- View-layer edits with an available typed suffix do not hold.
- Preview and additive documents never hold the primary scene.
- A failed primary closure or projection records a `RuntimeFault`, a path-addressed
  diagnostic and a lasting hold; teardown clears them.
- Reference batches wait for their whole admitted closure, then replay in order. A
  worker result cannot publish an intermediate sibling topology.
- Initial-pose support validation waits for structural and USD simulation projection,
  not for Avian island admission, which itself waits for the validated pose. It uses
  the hit collider's normal, not `LocalGravity`, which does not exist before the
  first tick. Measured overlap pauses the assembly and raises
  `PHYSICS_INITIALIZATION_PAUSED`.

### Failures

- A terminal Modelica error releases its preparation key and stays visible as
  `program_failed`. One `PROGRAM_FAILED` event names the prim and the reason. By
  default only the failed subject is held: the scene finishes loading, other
  scenarios start and `GetReadiness.ready` stays false. A `hold_world` answer from
  `readiness.action` stops every scenario. Gate: `failed_program`.
- A failed load, identity or import closure raises `scenario-source-failed` with the
  failing file. It is terminal for that revision and is not retried each frame.
- A source that waits more than 30 seconds for one thing raises
  `scenario-source-waiting`. Slow storage is not a failure, so the hold stays.
- A task callback exception ends that task and emits one `TASK_FAILED`. Selectors and
  retry cannot consume it. The scenario keeps its hooks and may assign a new
  `this.task`.
- Every error of a program, also of its compilation, is announced once as
  `ScenarioFaulted` with program, line and message.
- An overflow of the simulation event inbox is a scene-scoped error that holds event
  delivery until teardown.

### The transaction

1. Capture external commands and events with their tick and a stable producer key.
2. Apply admitted lifecycle and authored changes. Check prepared work against its
   source revision; discard stale results.
3. Read the committed snapshot. Sync Modelica and script inputs and propagate
   `SimConnection`s in stable order.
4. Dispatch participant work with a stable key and an increasing step identity. A
   worker result is data; it never commits itself.
5. Wait for every participant due at this communication point. Validate session,
   source revision, step and endpoint. A slower participant holds its last committed
   output between points.
6. Run stateful Rhai hooks serially by stable actor identity.
7. Integrate physics with the admitted solver profile and close the tick.

### External input

External input for fixed simulation state enters the bounded
`lunco-core-session::PendingSessionInputs` queue: intents, `SetPorts` and releases,
live `SetModelInput`, live `SpawnEntity`, device readings and control releases. The
session owner assigns the next running tick and a shared per-tick sequence. A pause
leaves inputs queued.

- Spawns keep their f64 pose and a reserved root identity. Persistent spawns are
  `ApplyUsdOps` in the Twin journal instead.
- `ControlAuthorityChanged` admits an ordered `ReleaseControlInputs` that clears held
  inputs and simulated intents. It writes no endpoint and no velocity; the
  [`control.input.release`](hook-policies.md#control-release) policy may return
  setpoints for the same tick.
- API and direct typed commands need a nonzero `producer_id`.
- An input without a target, generation, tick or order is a runtime error.

`SessionInputStream` retains the typed records while a capture is active
(`ReadSessionInputStream`, `ExportSessionInputCapture`; at most 65,536 records and
16 MiB). The archive has no baseline manifest and no playback, so it is not a replay.

## 4. Async preparation, priority, and result commit

| Domain | May run async | Must run at the owner boundary |
|---|---|---|
| USD | asset I/O, dependency discovery, immutable parsing and composition, projection plans, topology classification | mutate the thread-affine live stage and publish ECS projection in stable order |
| Modelica | source I/O, interface extraction, parsing, lowering, solver construction, the numerical step | check generation, session and step; publish outputs at the fixed boundary |
| FMI | archive I/O, validation, instance start, each serialized `fmi3DoStep` | check lease and interval; publish through `SimulationCompletions` |
| SysML | source-set I/O, parse, resolve, analysis, reports | publish the current source revision only |
| Rhai | parse and compile sources | commit the source closure; run module bodies, initialization and hooks serially |
| Physics | preparation that touches no live solver state | contacts, integration and authoritative writes |
| Rendering, UI | mesh and shader preparation, editor analysis, persistence I/O | read committed state; never advance or release authoritative time |

A result carries the identity of the work that made it: Twin and scene generation,
owner, source revision and operation or step id. The owner rejects stale or
out-of-order results. It does not poll, substitute a default or infer an identity
from completion time.

`AsyncWorkAdmission` (`lunco-core-runtime/src/async_work.rs`) is the shared bounded
queue for independent preparation. It is not an executor or clock for stateful
participants: Modelica and FMI keep their ordered actor channels.

- Priorities are `SimulationRequired`, `Interactive` and `Background`. A priority
  chooses which queued job starts first and never the order of simulation, events or
  results. Reserved service prevents starvation.
- Four jobs run at once by default, with one slot kept for `SimulationRequired`.
- An owner may cancel queued work. Running work is not preempted, and work that owns
  a hold keeps it until a current result commits or the operation is retired.
- Native jobs run on one process-owned `TaskPool`, separate from Bevy's
  `AsyncComputeTaskPool`. A transport that must wait uses `submit_transport`; one that
  needs a free slot now uses `admit_external`.
- In a browser the queue, priorities and commits are the same, but an `App`'s jobs run
  on its own thread between updates. One long job delays that thread. Modelica
  compiles and steps run in Web Workers.
- Domain owners keep their task handles, payloads and validation.

### Sources and models

- File-backed Rhai is parsed in the Bevy asset loader, which publishes text, AST and
  literal imports together. A module that is absent from the admitted closure fails;
  it is not compiled during a lifecycle call. A module body is world behavior, so it
  runs on the owner's boundary.
- One Rumoca actor owns the compiler session. Source-root installs, unloads and
  compiles share one FIFO; results commit in submission order and are fenced by
  session and library generation. Step-triggered rebuilds, parameter updates and
  resets continue on the same FIFO.
- Lowering and the solve cache run on the bounded preparation pool. Sessions are
  built, stepped and retired on their assigned lane. `ModelicaWorkerLimits` sets
  `preparation`, `live_execution` and one `document_execution` lane; change it before
  installing `ModelicaExecutionPlugin`.
- Compile intent is admitted in the lifecycle cycle, so a model compiles while
  `Time<Virtual>` is held. If the document changed meanwhile, the result is discarded
  and the run intent stays.
- Twin SysML analysis is `Interactive` and holds nothing. A scenario that needs it
  names it in `required_inputs`. `AnalyzeSysml` reports `ready`, `pending`, `failed` or
  `unprepared` and never a fabricated analysis; await `ready` before `ValidateSysml`.
- Dynamic references on the primary stage prepare in parallel and commit in operation
  order. The owner drains only the completed prefix.
- Application policies are prepared as one startup job and committed in authored order
  before `Startup`.

## 5. Rhai execution and safe parallelism

World verbs read and change live state, and a `cmd()` effect is visible to later
actors in the same pass. Stable actor order is therefore a behavior contract, and
stateful hooks stay serial. Parallel execution needs an immutable tick snapshot,
isolated actor state, and buffered typed actions merged by actor identity and
sequence. Pure preparation can already run concurrently.

`simulation_dependencies(me, ctx)` runs once per source and parameter revision, before
module initialization. It returns a map with all five arrays, empty ones included:

```rhai
fn simulation_dependencies(me, ctx) {
    #{
        modelica_entities: [],   // participants whose ports or events are used
        entity_reads: [],        // global entity ids
        entity_writes: [],
        query_reads: [],         // public query names
        required_inputs: [],     // #{ owner: "domain.owner", identity: "stable-key" }
    }
}
```

- An unresolved id or an unregistered `required_inputs` owner is terminal. A pending
  key keeps the scenario's hold; `SimulationDependencyStates` publishes the change.
- The hook derives ids from `me`, parameters, `usd_path(id)` and permitted metadata.
  Commands, writes, events and live reads are rejected there.
- For an entity created later, call `track_entity_read` or `track_entity_write` before
  the first access.

Sequencing belongs in task trees: `wait_for`/`wait_for_from` for events, `wait_until`
for a predicate without an event, `wait(seconds)` on the simulation clock, and
`reactive_seq([check(guard), body])` for a guard that cancels its body. Do not add a
global timer that calls Rhai outside its owning cycle. See
[task trees](rhai-task-tree.md).

World-bound REPL requests use a FIFO of 64, one request per `Update`, and at most
100,000 Rhai operations for each request. Excess requests are rejected visibly.

## 6. Co-simulation and dependency closure

- Every active Modelica participant synchronizes at its declared communication points,
  whether or not USD wiring reaches a force. Different rates change the due set of the
  same master clock.
- The barrier does not grant script access. The scripting owner checks port reads and
  writes, targeted commands and event delivery against the calling scenario's own plan.
  Wiring or another scenario's plan does not grant it.
- An entity-targeted query is checked per id. A broad query needs its public name in
  `query_reads`; an unknown provider counts as broad. A refused read is an error in the
  program, never an answer: as `()` it would look like missing data.
- Participants in one dependency layer may calculate concurrently from one snapshot. A
  dependent layer starts after its inputs commit for the same point. Outputs publish in
  stable participant order.
- A browser page that follows a host does not raise the coupling barrier; see
  `ModelResultAdmission` in [22](22-domain-cosim.md).

`CosimStatus` reports solver step time, dispatch-to-response latency and queue depth.
Use `include_values: false` for a fleet and `include_entities: false` for the aggregate
`modelica_step_profile`. Response latency includes queueing and transport.
`modelica_construction_profile` separates queue wait from solver construction. An
unavailable measurement is reported as unavailable, as is browser queue depth.

## 7. Telemetry and observation work

- A mission event that an authoritative consumer uses keeps its producer tick and
  order key and is delivered in the consumer's deterministic phase. Lost required
  events are a fault.
- A continuous sample is an observation. Its value and tick are captured together, so
  a sample never mixes ticks. One deadline heap per clock visits only due channels.
- Formatting, API fan-out, encoding and I/O run after capture. Overload drops old
  samples with a warning and never pauses physics. A lossless recording must fault.
- Scene transitions clear the outgoing Twin's queue and count those samples as drops.
- USD-connected events are stamped at their exact `SimTick`. Edges before `on_start`
  are not replayed, so `on_start` reads current state from its owner.

See [telemetry](telemetry-subsystem.md).

## 8. Stable ordering and numeric scope

Every observable batch uses a total key owned by its domain:

| Batch | Key |
|---|---|
| scenario actors | `GlobalEntityId`; hosts without one use the entity key inside that World only |
| controller inputs | target `GlobalEntityId`, then `SessionId`; duplicates are rejected |
| telemetry events | tick, source, name, severity, time, typed payload |
| USD-connected events | instance namespace, event prim path, source, name |
| USD projection and body admission | logical stage source, instance root path, prim path; missing or ambiguous identity faults |
| joints, motors, suspension, tires | `PhysicsOrderKey`; missing, duplicate or empty keys fault and hold physics |
| Modelica commands | `GlobalEntityId`, then the local entity key |
| API batches | ascending `GlobalEntityId`; nearest ties use distance, then id |
| connection sums | connection identity, before floating-point addition |

Floating-point addition depends on order. Parallel physics is admissible only with an
order-independent result or a deterministic reduction. A fixed step alone is not
enough.

### Same bits on every computer

- Simulation code calls `libm::sin`, `libm::pow` and the like, never the `f64`/`f32`
  methods, whose last bit depends on the C library. `scripts/check_portable_math.sh`
  enforces this for the crates it lists; add a crate when it starts to compute
  simulation state.
- Compiled Modelica uses the same functions through `rumoca-core::real_math`. Scripts
  get them from `lunco-hooks-rhai`, which replaces Rhai's own functions. Rhai's `**`
  and `**=` cannot be replaced and are deprecated: write `pow(x, y)`.
- Live linear solves use scalar kernels in a fixed order, never ones chosen by the
  processor's vector width.
- `lunco-modelica-solver` states for each solver whether it is `deterministic`. RK45 and
  fixed RK4 are. BDF is not, because no recorded reference covers it, and it is not
  usable live.
- Avian runs with `enhanced-determinism`.

### Proof

`multi_rover_stress.rhai` compares physics, Modelica and articulated state exactly
(`numeric_tolerance=0`) with one reference for every computer,
`scripts/tests/fixtures/deterministic-physics-reference.json`, and rejects an altered
row.

```bash
scripts/test-deterministic-physics-profiles.sh   # .ps1 on Windows
scripts/check_same_bits.sh                       # replay with a C maths library one unit off
scripts/capture_deterministic_physics_reference.py
```

Capture writes a separate candidate and requires exact agreement between two
independent processes per profile. Replace the reference only after that, then replay
the profiles. Never weaken the tolerance or the negative control. Compare
`world_pos`/`world_rotation`, not render `Transform`. `--tick-hz` and `--jitter` change
wall-clock input only, never the step. This proves these scenes, not every simulation.

## 9. Current evidence and open gaps

- **No whole-simulation replay.** Scene lifecycle, unclassified direct port events,
  other authored commands and Rhai/Modelica state have no capture or playback owner.
- **Script writes.** A complete typed action path for every script write is missing, so
  live-world hooks and dependent layers stay serial.
- **Solver profile.** `PhysicsComputeProfile` records the Compute width but selects no
  deterministic Avian profile.
- **UI and LOD cadence.** Both run on host-frame schedules.
- **Async pools.** Some visualization and preparation producers still submit to Bevy
  pools directly, and no cross-owner CPU reservation exists.
- **Browser.** Cover preparation has no worker transport, and the Rumoca authoring
  session stays on the page.
- **Cost evidence.** Cycle duration, queue pressure and overload are not exposed
  together, and capture cost is not measured against physics.

Findings with source locations:
[`open-determinism-sources.md`](../reviews/open-determinism-sources.md).

## 10. Migration order

1. Route every state-changing script write through the typed action path and declare
   every dynamic dependency.
2. Buffer actor effects, merge them by stable identity, then run independent actors in
   parallel.
3. Record all admitted inputs with a baseline and add a replay verdict that spans USD,
   Modelica, Rhai, SysML and Avian state at tick boundaries.
4. Give UI and visualization their own cadence where an owner needs it.
5. Measure one settled and one cold-start scene before changing pool widths or the
   solver profile.

Claim whole-simulation determinism only with that replay evidence.

## Scene-test evidence transport

The scene-test runner prints each typed `_EVIDENCE` event as one
`LUNCO_SCENE_TEST_EVIDENCE` JSON line at the process boundary. An event is at most
64 KiB; a larger or unencodable one reports a diagnostic. Stream large observations as
separate records. Inside the application evidence stays a `TelemetryValue`.

`report_verdict` emits status, check count and failure messages, which the runner prints
and turns into the exit code. A startup fault is terminal: it cannot become a readiness
timeout or stand beside a pass. A test that expects a failed load declares
`expect_scene_load_failure(path, detail_contains)`; unrelated faults still fail it.

A PASS also needs every program of the scene alive: the runner collects each
`ScenarioFaulted` and fails the run on one that no `expect_script_fault(text)` names, and
on a declared one that never came.

### Interaction lifetime and simulation admission

`lunco-core::InteractionLifetime` validates an endpoint or an exact live scene. Loading
that same scene does not retire its input targets. Core, Application and standard tools
use an Application UI route; Twin tools use their registered Twin route. Scene teardown
retires only scene-bound queued calls, and Twin closure or provider replacement revokes
its own calls. Scene context menus pin the live scene.

`GET /api/health` reports service liveness. `GET /api/ready` (`GetReadiness`) reports
`application_available` when the query reaches the application loop and `ready` for
simulation admission. A waiting or faulted simulation does not disable commands or
diagnostics.

## Frame schedule executors

`lunco_luncosim_simulation::install_frame_schedule_executors` runs `First`, `PreUpdate`,
`Update`, `PostUpdate`, `Last` and `InteractionSchedule` single-threaded in every
simulation host; `lunco-luncosim-ui::frame_schedules` does so for the window and adds the
egui pass and the render app's `ExtractSchedule` and `Render`. The
fixed schedules and `SimulationCompletions` are single-threaded too. These schedules hold
hundreds of short systems, so worker dispatch costs more than it returns. System order,
parallel queries, the parallel recording of camera passes in `Core3d` and Modelica
workers are unchanged.

Modelica steps dispatch in `FixedPostUpdate` before Avian integrates the same tick. The
Jacobi exchange makes the step and the solve independent within a tick, so the workers run
beside the solver.

## GPU application shutdown

`lunco-luncosim-ui::render_shutdown` holds `AppExit`, pauses simulation, closes extraction
and render admission, and polls the admitted `PipelineCache` compilations until they
finish, with the windows hidden and their handles alive. The held exit is published only
after the render world is idle. An error exit wins over success. It does not block the UI
thread.

Native entry points use `lunco-assets-runtime::run_asset_app`. It keeps the event receivers
of the asset sources outside `App::run` and drains them until their file watchers close,
because a watcher stops asynchronously and its last callback needs a live receiver.
