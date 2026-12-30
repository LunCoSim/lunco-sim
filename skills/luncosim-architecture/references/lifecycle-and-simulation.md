# Lifecycle and simulation admission

Read this when a change adds scene-owned state, async work that affects the
simulation, a tick-ordered system, a Rhai scenario that touches Modelica, or an
external input. The full contracts are
[architecture 61](../../../docs/architecture/61-scene-lifecycle-and-teardown.md) and
[architecture 62](../../../docs/architecture/62-deterministic-runtime-and-async-boundaries.md).

## Scene-owned state

- Register it with `AppSceneExt::init_scene_resource::<R>()` and implement
  `SceneResource` at its owner. The default reset drops caches and tasks. A
  mixed-lifetime store keeps only entries that are explicitly application-owned,
  plus monotonic publication counters.
- Teardown order: domain shutdown, then scene entities and their removal
  callbacks, then registered resources. Clearing a HUD only at the start of a
  transition is too early: a terminal callback can fill it again.
- Tag scene-owned entities outside the scene hierarchy with `SceneOwned`. Derived
  clock entities follow their scene source through ECS ownership;
  `TimeDomain.parent` selects a clock and gives no lifetime.
- For a scene message queue, add `.init_scene_resource::<Messages<M>>()` beside
  Bevy's message registration. Application queues stay unregistered.
- Use `run_scene_teardown_with_entities` to retire a hierarchy and
  `run_scene_teardown` for state only.
- Panel rows, drafts and selections belong in scene resources, not panel fields,
  so hidden panels release them. Parameter drafts pin their preview and document.
- Projection caches and retained source handles are scene resources. Reset their
  previous-source signal and request one refresh. A change-gated producer that
  survives, even paused, wakes once after its cache or namespace is reset.
- `EngineExposures` drops scene namespaces at the final reset; application
  producers declare `retain_across_scenes`. Signals also default to scene life;
  only process-owned ones use `SignalRegistry::retain_across_scenes`.
- Experiment history outlives a scene; its playback maps and entities do not.
- Script backends register `ScenarioDriver::retire_removed_model`. A source
  document's lifetime does not extend the running program's.
- Async results must match their captured source lease (root, stage, document), not
  just a revision that a new source can reuse. Complete retired pending commands
  before dropping their handles: queue admission publishes
  `CommandOutcome::Pending`, and only execution or retirement is terminal.
- A callback command pins its exact `ToolHookBinding`.
  `RuntimeExecutionContext.target_twin_id` keeps the target apart from scope and
  clock. Owner-bound application and Twin UI stays usable during loading.
- Validate the destination archetype in a removal observer before reactivating.
  Despawn or compound removal must not readmit a retiring joint. Include disabled
  entities in teardown ownership queries.
- A native USD resync includes descendants: an ancestor resync invalidates cached
  joint and wheel facts.

Extend the authored Twin retirement gate for observable changes: same-path
reload, rejected replacement, and application state that must survive.

## Source identity across reload

A reopened Twin keeps its logical source identity and gets a fresh load authority.
Resolve authored dependencies with
`lunco-assets-core::asset_path::load_asset_path` and the live origin; a retired
origin fails and never falls through to a same-named source. Present scene paths
through `asset_path::source_uri` or `source_uri_for_address`, and admit user scene
addresses through `load_source_uri`. `LoadScene` rejects internal mount
authorities, even live ones. UI labels show the Twin display name and relative
path; actions keep the stable URI. Check with `scripts/api/test_twin_source_uri.py`.

## Holding simulation time

`lunco-core-runtime::SimulationProgress` decides whether the shared tick may
advance. `PhysicsHolds` and participant readiness are separate local gates.

- Acquire with a typed owner and operation key. Release only after the owning
  terminal result is committed.
- Scene load, restart and clear use `SceneTransitionId`; the coordinator advances
  the shared scene generation and emits `SceneTransitionCommitted`. Do not keep a
  subsystem-local scene counter.
- What holds time: active reference spawns on the primary scene, the terrain
  entity through its committed collider and oracle, a persistent edit of the
  primary USD document until its ECS projection commits, active causal Modelica
  models through compile. Previews, additive mounts, disposable view edits and
  intentionally paused models do not.
- Admit holds in `SimulationProgressAdmissionSet`, before
  `SimulationAdmissionSet` in `PreUpdate`; edits made inside a fixed pass are
  admitted in `FixedLast`. The fixed runner finishes the cycle and keeps its
  overstep until the revision commits. Do not poll documents on steady frames or
  release on a stage-only cursor.
- A terminal primary reference failure keeps its hold and publishes a path
  diagnostic plus `RuntimeFault` until teardown.
- UI and presentation schedules stay live. Show the wait reason on the status bus.

Order in `PreUpdate`: lifecycle projection, stable identity, API and path index,
then admission. A projected reference must resolve by path on the first resumed
tick. Compile intent is admitted by `request_modelica_compiles` in the lifecycle
cycle, because the solver's `FixedUpdate` may be held.

## Async preparation

- Capture inputs by revision, prepare off the UI and fixed schedules, commit at
  the owner's boundary in stable identity order. Completion order never chooses
  state or composition.
- Native immutable work uses `lunco_core_runtime::AsyncWorkAdmission`. Do not add
  a per-crate queue. Priority chooses which job starts, never which result wins.
  A request carries scope generation, owner identity, source revision and
  operation id. A stale running result is discarded at the owner.
- Stateful Modelica and FMI actors keep their own ordered channels. Under queue
  pressure keep the exact worker response and lease, and retry when capacity or
  source-operation revisions change. Use nonblocking locks in response handling.
- Bevy's wasm async-compute pool runs on the thread of its `App`. Expensive web
  work needs an explicit worker transport.
- Policy hooks and physics stay inside their deterministic schedule. Async work
  waits on owner-published dependency states; it does not poll, and it does not
  turn an unresolved input into a terminal error.
- The FMI importer declines Event Mode and early return.

## Tick time and order

- `SimTick` is the integer authority; `TickClock`, Rhai and timers derive seconds
  from it. `SetSimulationRate { hz }` (1 to 10000, default 60, reset per scene,
  held by networking builds) takes effect at the current boundary. Compare
  intervals with `clock_snapshot().simulation_dt_s`; `fixed_*` and `physics_*`
  samples are rounded diagnostics.
- Operations that accumulate into shared bodies use `PhysicsOrderKey` (logical
  stage source, then composed prim path). Joints, motor warm start, tire forces
  and mass folds all consume it. Projection, topology preparation and dynamic
  promotion use the same identity; an ambiguous one faults, stays queued, or stays
  kinematic. Never order by Bevy `Entity`, asset completion or map iteration.
  Serialize a Modelica step's inputs in variable-name order.
- Completed prismatic `force` and revolute `torque` ports include passive damping
  and use body2's positive sign. Do not rebuild a load from configured gains; gate
  with `native_force_drives`.
- Support footprints accept zero rest travel for rigid wheels and reject negative
  or non-finite probe distances at initialization.
- The determinism matrix is `scripts/test-deterministic-physics-profiles.sh`
  (`.ps1` on Windows) over `multi_rover_stress`. It is evidence for that fixture
  only; do not claim whole-simulation replay from it, or from client prediction,
  which reconciles bodies without re-simulating past steps.

## Rhai dependency plan

A scenario that reads or writes Modelica ports or events defines
`simulation_dependencies(me, ctx)`, where `ctx` is the validated parameter map:

```rhai
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["PublicQueryName"],
       required_inputs: [#{ owner: "domain.owner", identity: "stable-key" }] }
}
```

- All five arrays are required, even when empty. Without the hook the scenario
  declares no dependencies.
- `modelica_entities` grants both directions and must name live participants. The
  directional lists take any live entity. An unresolved id fails that source
  revision visibly.
- Every simulation-clock access (`get`, `port`, `ReadPorts`, targeted commands,
  events, reflected reads and writes) must be covered by the scenario's own plan.
  USD wiring or another scenario's plan does not authorize it.
- An entity created later: `track_entity_read(id)` or `track_entity_write(id)`
  before use.
- Broad world queries are declared by provider name in `query_reads`.
  Entity-targeted providers report ids through `simulation_entity_reads`.
- The plan runs before mutable initialization. It may resolve identities; it may
  not read live ports, issue commands, mutate the world or emit events.
- `required_inputs` names producers registered in `SimulationDependencyStates`.
  Activation waits until each is Ready; a missing or Failed producer is terminal.
- Never pass document ids or revisions through floats or use a negative sentinel.
- Modelica event edges are sampled after `SimTickSet` and before Rhai, only while
  the clock advances. A new scenario reads current state in `on_start`; it does
  not get earlier events.

## External input

Every external input reaches the simulation at an admitted fixed tick, stamped
with producer, target `GlobalEntityId`, scene generation, tick and per-tick
sequence from `lunco-control-core::SimulationInputOrderAllocator`:

- API, direct typed and actorless Rhai callers give a stable nonzero
  `producer_id`. Twin Rhai uses its route and actor id. Simulation-clock Rhai
  writes are derived behaviour and are not stamped.
- Device readings (`WatchModbus`, `WatchSerialLines`, `WatchJson`) and live
  `SpawnEntity` use the same queue. A new external source must be admitted this
  way, not triggered as an event from its own system. `intent: "Persistent"`
  authors USD instead.
- The queue holds 4,096 pending records, clears on teardown, and keeps inputs
  while paused. A missing or duplicate order fact is a runtime error; holds stay.
- `ControlAuthorityChanged` queues `ReleaseControlInputs`, which clears controller
  holds and semantic intents but leaves authored setpoints and physics. It writes
  no stop value; Twin policy does.
- `CausalTrace` is a bounded diagnostic, not a replay log.
- From UI use `PanelCtx::trigger_command`, which keeps the local `SessionId`.
