# 19 — Unified Time, Clocks and Animation

> Status: Active · Audience: contributors working on time, simulation clocks and animation
>
> `lunco-time` owns time. One integer tick, `SimTick`, is the master. Everything else is
> derived from it.

| You want to | Use |
|---|---|
| pause or change speed | `SetTimeTransport` |
| step while held | `StepSimulation` |
| change the step size | `SetSimulationRate`, or the scene's `physxScene:timeStepsPerSecond` |
| set the mission date | `SetMissionEpoch` |
| move only the sky | `SetCelestialClock` |
| scrub an animation | `ControlAnimation` |
| hold, scrub, loop or change a figure | `PlaySkelAnimation` ([21](21-domain-usd.md#skeletons)) |

Invalid requests are refused before anything changes.

## 1. Master time and transport

### Tick and step

- `SimTick` counts fixed steps and never resets, also across scenes.
  `SimulationTimeline` is the only place that converts ticks to seconds.
- Default step rate: 60 per second. A scene authors an integer from 1 to 10000 in
  `physxScene:timeStepsPerSecond`. All `PhysicsScene` prims of a scene must agree. A bad
  value faults with `simulation-rate-invalid` (lint: `physics-scene-step-rate-invalid`).
  Closing the scene restores the default.
- `SetSimulationRate { hz }` changes the step from the current tick on. **A networking
  build fixes the rate**: another rate is refused, and a scene that authors one faults.
- **Do not accumulate seconds.** Read them from the timeline. `fixed_*` and `physics_*`
  durations are for diagnosis only.
- A Modelica communication period must be a whole number of ticks. An omitted period means
  every tick.

### Speed

- `TimeTransport` is the only authority for pause and speed, from 0.1 to 64. The menu offers 0.1, 0.25, 0.5, 1,
  2, 4, 8, 16, 32 and 64. A higher speed runs more ticks; it never changes the step.
- A speed is a target. `SimulationTimingProfile.transport` and the Time menu show what is
  reached.
- A session client follows the host's transport; its `SetTimeTransport` goes to the host.
- `SimulationLifecycleChanged` reports Started, Paused, Unpaused and Stopped, as the
  telemetry events `SIMULATION_STARTED` and so on. Holds and steps do not raise it.

### Admission and debt

One runner executes complete `FixedMain` cycles.

- **Holds** (scene preparation, a participant that is not ready, a manual hold, a runtime
  fault) stop new cycles. A cycle that started finishes.
- Time that could not run stays as debt in `Time<Fixed>::overstep`. There is no second
  debt clock and no skipped tick. A user pause adds no debt.
- One service runs at most 128 cycles (`MAX_FIXED_STEPS_PER_SERVICE`) and about 1/30 s.
  Debt also runs while the previous frame renders.
- A new speed drops whole steps still owed. Closing a scene sets the speed to 1 and clears
  all debt.
- The UI never waits for a solver. A finished solver wakes the host.
- Return from manual to automatic time only through `lunco_time::set_time_update_strategy`.

**A cycle that does not solve is rolled back.** If admission stops a solve, clocks and tick
return to the last completed step. A fault after integration keeps the tick. A faulted
scene stays stopped, because scripts may already have acted.

### Control from outside, step by step

1. `StepSimulation { hold: true }`.
2. Write inputs with `SetPorts`. They act from the first requested cycle.
3. `StepSimulation { steps: N }` and wait for the answer (`cycles`, `sim_tick`,
   `fixed_elapsed_s`).
4. Read the state. Nothing else advances the simulation while it is held.

One request for N steps and N requests for one step give the same state. A request takes
about one host frame, whatever N is. For a decision on every tick of a fast scene, run the
controller inside, as Rhai or Modelica. Releasing the hold refuses open requests. Gates:
`lockstep_control`, `simulation_rate`.

### What a script reads

**A scenario on tick k reads physics of the end of step k−1. A port it writes acts in step
k+1.** Both are intended. Label physics samples with `physics_elapsed_s`, and count this delay
when you compare a controller with another simulator. `physics_clock_alignment.usda` checks it.

- `sim_tick()`, `dt()` and `elapsed_seconds()` fail outside the simulation cycle.
- `clock_snapshot()` also reports the step rate, holds, queued steps and the width of the
  physics thread pool. One thread removes one source of variation; it does not prove
  determinism.
- `Time<Physics>` is zero after a hold until the next solve. Use the fixed step for limits
  on impulses. Contact loads come from `contact_of`, which uses the solved step.
- Physics that disagrees with the fixed clock faults with
  `simulation-physics-clock-diverged`.

### Mission date

The Rhai policy `scene.time.select` runs once after each scene load:

- a valid root `LunCoEpochAPI` value `lunco:time:epochJd` wins;
- otherwise computer UTC, converted to TDB. This makes a run with celestial bodies
  unrepeatable, so lint reports `epoch-api-missing-time`. Author an epoch.

Physics, celestial placement, USD animation and DEM construction wait for the result.
Mission time starts at zero for a new scene; `SimTick` continues. A policy fault holds the
simulation. The policy may only pick one of the offered dates. Enter dates as
`2026-10-24T12:30:00.000Z`; a failed conversion stays an error. A dated site without
celestial bodies also moves its Sun: see
[the Sun of a dated site](23-domain-environment.md#the-sun-of-a-dated-site).

## 2. What is drawn

Rendering shows a moment between the last two completed ticks:
`SimulationPresentationTime` is `n − 1 + overstep fraction`.

- It never passes the last completed tick and never goes back within a mission.
- On pause it goes to the last tick. While a participant is late, it stops there.
- Body easing, follow cameras and USD animation all read it. Drawing never uses up
  simulation time.
- The window World takes no steps. It resolves its clocks for the moment it draws
  (`ResolveDrawnTime`), so an orbit moves together with the bodies.

Gates: `scripts/api/test_physical_presentation_time.py` (add `--windowed` for the native
host) and `scripts/api/test_simulation_transport_rate.py`.

## 3. Clock tree

`local = offset + scale × parent`. There are two roots: `Tick` (stops with the simulation)
and `Wall` (`Time<Real>`, never stops).

| Clock | Parent | For |
|---|---|---|
| `sim` | Tick | simulation |
| `celestial` | `WorldTime` | planets, orbits, sunlight |
| `interaction` | Wall | camera, avatar and UI while paused |
| `real` | Wall | display only |

- A driven clock has `Playback`: its own position, range, rate, loop and pause.
  `TimeBinding` puts an entity on a clock. If that clock is missing, the owner reports it
  and stops; it never switches to another clock.
- **Do not add a private clock or accumulate time in a feature.**

### Celestial time

- `CelestialTime` is `WorldTime` with its own rate, up to 100,000×, and offset. It stops
  when the simulation pauses.
- Drawing refreshes the sky within an angular error (`SetCelestialCadence`).
  **Physics does not use that shortcut**: models and forces evaluate
  `CelestialClock::epoch_at_tick` at their exact tick.
- Each step publishes its own start time first (`StepTimeSet`), so results do not depend on
  how many steps one frame runs.
- A celestial scene takes sunlight direction and illuminance from its ephemeris. An
  authored light is a static Sun only when the scene has no celestial source. A missing
  target faults its running consumer; it does not send a zero vector.

## 4. Animation

USD `timeSamples` are read by one adapter, `lunco-usd-bevy-animation`, in `PostUpdate`. An
unbound prim follows the drawn simulation time. A preview or camera shot binds its prims to
`AnimationPreview` or its own clock. Camera paths:
[cinematic camera](51-cinematic-camera.md).

`DomainRegime` says what a clock may do. `Kinematic` is a pure function of time and may seek.
`Causal` integrates state and may not; never turn a causal participant into playback.

## 5. Pause

A pause stops ticks, physics and the sky. Camera and UI continue. UI data refreshes on real
time. To suspend one body, disable it (`RigidBodyDisabled`, `ColliderDisabled`); there is no
clock per body.

## 6. Network and determinism

Simulation state and host transport are network state. Preview playback is local. The replay
gate needs identical state traces (`numeric_tolerance = 0`) and clock arithmetic within
1e-9 s. Callback scopes and async commits:
[deterministic runtime](62-deterministic-runtime-and-async-boundaries.md).
`SetSimulationExecutionMode` changes only how the host paces; it does not change results.
