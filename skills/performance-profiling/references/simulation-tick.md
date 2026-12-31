# Slow ticks: Modelica, ports, physics, scripts, telemetry

Read when `SimulationTimingProfile` or `PhysicsPerformance` shows a slow or late tick, or
the achieved rate stays below the requested one. "Keep" lines are contracts that a faster
version must still meet.

## Find the critical path

A tick waits for the slowest participant of its wave plus the host work of the fixed step.

1. `CosimStatus`: compare `worker_step_mean_ns` between participants. The HUD's Modelica
   cost is the sum of all of them, not the wait.
2. On a settled Tracy interval:

   ```sh
   python3 scripts/perf/modelica_tick_latency.py <capture>.tracy <start_s> <end_s> \
     --exporter ../tracy-0.14.1/csvexport/build/tracy-csvexport
   ```

   It names the slowest solver per wave and splits it into input admission, integration and
   observation.
3. `SimulationTimingProfile`: a short service time with growing pending time means the tick
   waits for a worker.

Modelica steps start before the native physics solve of the same tick and run beside it.
A receipt wait at the next cycle boundary is therefore Modelica time that exceeds the
native solve, not barrier overhead.

## Rate and queued time

- One host update runs at most 128 fixed cycles and has a wall-time limit (1/30 s by
  default). A started tick always completes. The rest stays in `Time<Fixed>::overstep` and is
  paid back later; pause keeps it. Never discard it.
- `max_delta_limited_simulation_secs_total` above zero means demand was clipped. That is a
  defect, not recoverable pending time.
- Catch-up may briefly exceed the requested rate. Skip the first seconds after a rate
  change.
- Rendered poses come from completed ticks. Successive sample ticks must not decrease
  within one mission. Gate: `scripts/api/test_physical_presentation_time.py --windowed
  --port <free-port> --output <path>`.
- For frozen captures use `StepSimulation`. A physics hold holds the whole simulation.

Clock rules: [unified time](../../../docs/architecture/19-unified-time-and-clock.md).

## Modelica step

Check in this order:

1. **Build profile.** `debug_assertions` make Rumoca's runtime evaluate kernels a second
   time through reference paths. The root manifest turns them off for the libraries. Compare
   a debug number only with a binary that has the same setting.
2. **Event indicators.** A relation in a stateless algebraic model (`if x > 0.0` as a
   division guard) becomes an event indicator, and every input change pays an event
   iteration. Write a pure guard as `noEvent(...)`.
3. **Presentation members in a physics network.** Move render-only programs to their own
   network; see
   [compose-multidomain-twin](../../compose-multidomain-twin/SKILL.md#keep-presentation-only-programs-out-of-physics-networks).
4. **Worker dispatch.** All steps of one wave must start before the worker blocks on a
   receipt. The sign of a regression: one participant's `wave_to_job` p90 equals another
   participant's solver time.
5. **Pool size.** `ModelicaWorkerLimits` sets separate pools for preparation, scene stepping
   and document runs. The log prints the effective counts.
6. **Wrench allocation.** Look at actuator count and sweep count, not only at retained
   variables. Keep the sweep semantics, iteration count and command limits.

Keep: communication points, solver profile, event handling, finite and completion checks,
session and source identity, order of admission, `f64` bits including signed zero. Validate
an endpoint as `start + dt`; subtracting large timestamps can reject a valid short step. A
solver tolerance never loosens the endpoint check. Do not add a second integration grid or
catch-up planner.

Observations are admitted by identity once (`ModelicaVariables::admit_observation`) and then
written by index. A changed row order, a missing or duplicate row, or a new namespace must
bind again.

Gates: `modelica_variable_projection`, `modelica_variables_missing`,
`modelica_observation_failure`, `modelica_source_target`. Contracts:
[Rumoca runtime](../../../docs/architecture/29-rumoca-runtime-contracts.md),
[co-simulation](../../../docs/architecture/22-domain-cosim.md).

## Port exchange

- Compare the `cosim_exchange_*` phases. `BindingStatus.connections` gives the compiled
  targets; scene and shader inputs count too, so the causal sink count is too low.
- Sample writes must not change `PortTopologyRevision`. Compiled wires rebuild only on that
  revision or on a connection change. A stale slot is never retried by name.
- Use borrowed-name `set` in hot publishers and `set_existing` for declared inputs. Mark a
  component changed only when the value differs.
- `PortHolds` has its own revision; do not test every target against the holds on each tick.
- `ReadPorts` and `ReadPortsBatch` should carry the wanted names into the owner's query.
- Shader ports are written on the fixed tick although the GPU reads them per frame. Do not
  skip writes because the picture is slower.

Keep: live owner and precedence checks, metadata, range and finite checks on every write,
wire summation order, all-or-none commit, a fresh sample per communication point. A retained
preparation is validated again at commit. A cached success never admits a write.

Gates: `lander_plume_activity` (shader delivery and range rejection), and the port-ownership
scene of the changed backend.

## Physics

- Read native solver, broad-phase, narrow-phase and CCD durations from `PhysicsPerformance`
  and compare with the same counts of bodies, colliders and contacts.
- Eight substeps is the standard. `lint.physics` reports a higher count in
  `GetDiagnostics {scope: "physics"}`; it does not clamp. Record substeps and relaxation
  iterations with each measurement.
- Persistent forces such as gravity use the engine's persistent acceleration, which does not
  wake a body. Waking force writes are for drives, brakes and actuators. No sleep timers.
- Do not write an equal pose, force or marker: idle bodies must stay idle. Batch inserts of
  the same bundle in stable order.
- Gravity: a flat field needs no work for motion alone; a surface field does. Keep
  invalidation for provider, frame and link removal, and for a mount moved by its parent.
- `refresh_dynamic_joint_island_masses` rebuilds only when mass or joints change
  (`dynamic_joint_island_mass_rebuild`). Gate: `joint_island_mass`.
- Paused or invalid assemblies keep `ShouldBeDynamic` but must not wake body admission.
  Gate: `sandbox_ramp_placement`.
- A jointed tire's axle balance evaluates its Modelica soil contact several times per step.
  If `crater_cup_realtime` regresses, profile `solve_axle_step_with_roundoff` first.
- Fewer static bodies alone is not a speedup and can change pose or material inheritance.
- Parked vehicles: compare sleep counts with the wheel timers of `QueryPhysicsState`. Gate:
  `mixed_tire_parking`.

Keep: joint order by entity index, contact row order, colours, enhanced determinism.
Collider propagation drains parent, transform and body removals separately. Never prepare
geometry by advancing a solver tick; it changes the initial state. A thread count is not a
correctness result. Gates for contact changes: `static_wheel_contact` and
`scripts/api/test_contact_force_hold.py`.

## Terrain sun visibility and celestial sampling

- Separate traversal, refinement, bounds misses, exact footprints and point samples by span.
  A warm bounds cache can still repeat procedural height samples.
- Keep: exact ray and rectangle bits, conservative bounds, cut order, the interval budget
  (`max_ray_cache_depth`), FIFO eviction, first fault kind. A cache hit must never change a
  decision. Surface replacement, collider membership, shape and pose changes invalidate.
- Gates: `terrain_solar_visibility`, `_night`, `_invalid`, `_invalid_admission`.
- Physical ephemeris is sampled at the tick (`CelestialClock::epoch_at_tick`), never at the
  presentation time. Count exact body and epoch keys before you grow a cache: a larger cache
  cannot save unique samples. Never round an epoch.
- For links, pair spans contain terrain and policy spans; do not add them.

## Scripts

- Compare `rhai_native_task_tick` by actor over the same mission phase. Equal wall time does
  not mean equal mission work.
- If the outer scenario system is slow but its hook spans are short, the time is in the
  driver, not in Rhai.
- Pass a helper only the fields it reads. Do not copy a nested map to count or test one field.
- Use the shared `lunco-hooks-rhai` converter. Do not build a normalised `Dynamic` first, and
  do not write another converter.
- Cost that grows with run time: check that call locals are released on success and on error.
- Metadata queries: `QueryUsdPrims` with `position: false` unless placement is needed;
  `world_pose(id)` when both position and rotation are needed.
- One-shot `RunRhai` and tool calls share a prepared engine. Separate its first start from the
  request.

Callback contract: [Rhai task tree](../../../docs/architecture/rhai-task-tree.md#leaf-callback-contract).

## Telemetry

- Cache the `SignalRef` for the session and borrow it per sample. Create metadata only when it
  is new or changed.
- Retention depth is a limit, not a size to reserve.
- Include first publication and two chunk boundaries when you compare recorders.
- Keep tick timestamps, rate, order, archives and the channel limit. Do not spread one batch
  over several frames. Gate: `telemetry_recording_history`.
