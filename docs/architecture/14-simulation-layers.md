# 14 — Simulation Layers

> Status: Design · Audience: contributors planning scenarios, runs and variable fidelity
>
> The target model is four layers: **Twin, Scenario, Run, Model**. Only the parts in
> "What exists" are built.

## What exists

| Part | Owner |
|---|---|
| Twin: a folder with a manifest, not a runtime object | [`lunco-twin`, `lunco-workspace`](13-twin-and-workflow.md) |
| Control: typed commands from UI, API, Rhai and the network | [API](12-api.md) |
| One live simulation with one transport (pause, rate, step) | [`lunco-time`](19-unified-time-and-clock.md) |
| Batch runs of one Modelica model, with status, bounds and results | `lunco-experiments` |
| Causal wiring between participants | [`lunco-cosim`](22-domain-cosim.md) |
| Acausal networks compiled as one generated Modelica model | [`lunco:synthesizer`](54-electrical-domain-and-modelica-libraries.md) |
| Server-authoritative multiplayer | [networking](../../crates/lunco-networking/README.md) |
| Input capture for replay; no playback yet | [session input](command-journal.md) |

There is no stored scenario graph, run archive, backend trait, or automatic change of
fidelity. The names below are design names; none is a type in the source.

## The four layers

| Layer | Owns | Lifetime |
|---|---|---|
| Twin | documents, scenarios, the archive of runs | on disk |
| Scenario | which participants exist, how they are wired, start state, verdict | read when a run starts |
| Run | one session: seed, rate, inputs, trace, status | from start to stop or failure |
| Model | one compiled stepper per island | until its source changes |

**Scenario and Run stay separate.** One scenario has many runs with other seeds,
parameters or environments. Merging them would mean authoring the graph again for each run.

**The Twin owns both**, so one folder carries the system, its scenarios and its results.

### Runs

A run has a mode. The mode decides only who triggers steps and who gives inputs. The
participants and the step pipeline are the same.

| Mode | Steps | Inputs |
|---|---|---|
| Live | every fixed tick | people, hardware, network |
| Batch | as fast as possible | recorded |
| Stepped | on request | on request |
| Replay | every fixed tick | the stored input log |

Changing the time rate continues the same run. Reset starts from the initial state and
clears trace and input log. An archived run needs its input log, periodic checkpoints and
verdict. Replay must give the same bits.

### Backends

- A backend (Modelica, FMU, Avian, Python) should register itself from its own crate, as
  port backends and document kinds do now.
- Participants stay ECS entities. A backend interface is for discovery and for joining
  islands, not for a call on every step.
- A scenario that needs a missing backend fails at load with a clear error.

### Islands

Participants joined by acausal connections (electrical pins, fluid ports, flanges) must be
solved together. Such a connection cannot cross a participant boundary: that would add a
false algebraic loop. Islands exchange causal signals only. Generated networks already
follow this rule.

## Several clocks and fidelities

**Problem.** One mission can need a 1 kHz control loop, 60 Hz vehicle dynamics and days
of surface operations. At high time rates, full dynamics cannot keep up.

**Design:**

- Each participant follows one named clock. All clocks derive from
  [`SimTick`](19-unified-time-and-clock.md).
- A connection between clocks says how it crosses: **latch** (read the last value, for
  set-points), **accumulate** (sum between ticks, for rates such as kg/s) or **event**.
- A participant can offer several fidelities, for example full wheel dynamics and a rate
  model. They share one declared **state portrait** (position, velocity, charge, mass,
  mode), which passes unchanged through a switch. Internal state of a fidelity is dropped.
- A policy selects the fidelity, a person can pin it, and it stays for a minimum time so
  that it does not flicker.
- A switch is discrete. Blending two fidelities is out of scope.
- **The choice must not depend on measured CPU load, camera or focus of one computer.**
  The simulation must have the same bits everywhere, so a choice that changes state is an
  ordered, recorded input.

**Works now, for a Modelica program** ([`program_models.rs`](../../crates/lunco-usd-sim-cosim/src/program_models.rs)):

- A program prim with `LunCoProgramModelsAPI` lists its other models as child prims with
  `LunCoProgramModelAPI`, and names the shared state in `lunco:programModels:sharedState`.
  The program's own source is the model that starts, and the one a rebuild returns to.
- All models have the same inputs, every output the scene declares and the shared state.
  An authored parameter reaches each model that has a parameter of that name.
- Each model declares the shared state as continuous states with a `start` that is not
  `fixed = true`: a fixed start is an equation and would win over the passed value.
- The other models are compiled and checked while the program runs. One that does not fit
  is refused when it is selected.
- `SelectProgramModel` changes the model after the current tick. The shared clock stands
  until the new model has started from the shared state at the same clock reading. The old
  model stays until then and goes on after a refusal.
- With `pin` the choice is a person's: it does not wait for the minimum time and holds until
  `UnpinProgramModel`.
- In a shared session the host decides. A client's command goes to the host, and each
  client changes the model of its own copy when the host reports the change.
- The events are `PROGRAM_MODEL_CHANGED` and `PROGRAM_MODEL_REFUSED`; the query
  `ProgramModels` reads the names, the running model and the pin.

`BatteryUnit` and `BatteryUnitCharge` in `LunCo.Electrical` are such a pair.
