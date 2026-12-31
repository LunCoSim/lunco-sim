---
name: author-modelica-system
description: >
  Write or restructure a large Modelica system model in LunCoSim: a lunar factory, ISRU
  or regolith plant, base logistics, a production line, warehouse or crew operations
  that works in steps. Use to add equipment, breakdowns, power limits, stores or people,
  to choose between a Modelica state machine and a Rhai behaviour tree, to check a model
  against OpenModelica, or when Rumoca rejects a discrete model that OpenModelica
  accepts. Covers the LunCo.Process library. To run and sweep a model use run-modelica;
  to wire it to a scene, compose-multidomain-twin.
---

# Author whole-system Modelica models

A plant model is many small units that each decide once a step from the
previous step's facts. Written that way, hundreds of units compile quickly,
contain no algebraic loops, and give the same trajectory in LunCoSim (Rumoca)
as in OpenModelica, so sweeps and scenario comparisons can be trusted.

## Read first

- `assets/models/LunCo/Process/`: the shared engine and units. Start from
  `Examples/RegolithOxygenPlant.mo`: a hauler, a hopper, a batch reactor, an
  oxygen store, a sensor, a solar array with a battery, and a crew, in about 70
  lines.
- [`assets/models/README.md`](../../assets/models/README.md): the Modelica
  subset LunCoSim parses. Use fully qualified names across packages, and import a
  constant that you read from another package. See
  [which library packages load](../run-modelica/SKILL.md#which-library-packages-load).
- Your Twin's existing `.mo` files and `twin.toml` `[modelica] paths`. Extend
  what is there before you add a second engine.

## Decide where each decision lives

| Decision | Owner | Why |
|---|---|---|
| What a machine, vehicle or person does next, when the result must appear in batch runs, sweeps and scenario comparisons | Modelica state machine (`LunCo.Process.StateMachine`) | Same answer in every run, in RunExperiment and in OpenModelica; costs one function call per unit and step |
| Which job a worker or cart takes next, by a fixed rule (urgency, nearest, first in first out) | Modelica function in the owning model (`firstMin`, `pick`) | Part of the plant's behaviour; must be swept with it |
| A goal sent live by a user, an AI planner or a mission script ("take bin 4 to the wrapper", "send the hauler to pit B") | Rhai behaviour tree or scenario writing a scalar Modelica `input` | Swappable controller; the model checks the goal against its limits |
| Breakdowns, absences, a switch between manual and automated | Scalar Modelica `input` (`up`, `staffed`, `automated`) written by Rhai, the UI or a test | The model owns the consequence; the caller only states the fact |
| Continuous motion, energy, heat, flow | Modelica equations | Physics |
| A balance updated once a step, hour or day (water, energy, stock), including a demo approximation | Sampled Modelica model (`when sample(...)`), as in `LunCo.Process.Examples.DailyBucket` | It carries state between steps and has units, so it is a model of the system |
| Parameter values, the order of steps, display formatting and units shown to the user | Rhai | Choices and presentation, not the model |

The rule behind this table is stated once, in
[Models of the simulated system are Modelica](../rust-rhai-modelica-boundary/SKILL.md#models-of-the-simulated-system-are-modelica).

Keep a decision rule in one place. If a Rhai tree and a Modelica rule both
pick the next job, the batch result no longer describes the live scene.

## Shape of a plant

1. **Units** (one class per equipment type): extend `LunCo.Process.StateMachine`
   or compose `Buffer`, `BatchMachine`, `StepLoad`, `SampledSensor`. Every number
   is a parameter with a unit and a description.
2. **Areas** (a hall, a floor, a processing line): component arrays such as
   `Packer packer[7]` and `Batch source[4]`, plus routing tables such as
   `parameter Real feeds[packers,sources]`. Telemetry then names
   `packer[2].hopper` with no extra outputs.
3. **Plant root**: instantiates the areas and couples them through values of
   the previous step (see the rules below). It also sums the electric bus and
   closes the mass balance.
4. **Run variants**: `model DemoHall extends HallLines(step_time=2, ...)`.
   Tuning and scenarios are modifiers, not edited copies.

## The step rules

Every unit follows these. Break one and either Rumoca rejects the model or the
two simulators disagree.

1. **One clock.** All decisions happen in `when sample(step_time, step_time)`.
   Use one `step_time` for the whole plant, passed down by modifier.
2. **Decide from the previous step.** Conditions read `pre(x)`, or inputs that
   other units computed from their own `pre` values. Amounts moved in a step
   (`take_kg`, `give_kg`) are equations of previous values and limits. The
   `when` adds them to the stores.
3. **Assign every discrete variable in the `when`**, from its own `pre` when
   nothing changes. Book side effects by rule number:
   `batches := pre(batches) + (if rule == 4 then 1 else 0)`.
4. **No same-tick discrete loop.** If A's decision feeds B, B's feeds C, and
   C's feeds A, one link must read `pre()`. Rumoca rejects the loop with
   "same-tick discrete producers form an algebraic loop with no
   pre()/previous() boundary". OpenModelica sorts it silently, so an
   OpenModelica pass is not proof. Typical case: the battery sets `powered`,
   the units' load drains the battery, and the units read `powered`. Units must
   read `pre(powered)`.
5. **Couple areas through previous totals.** `Plant.mo` passes each area the
   other's totals from the last step (`{hall.inKg, ...} = pre(toHall)`). A
   direct connection between areas forms an algebraic loop.
6. **Compare with a margin.** Write `>= limit - 1e-6`, not `== limit`.
   Accumulated steps are not exact.
7. **Check the step size.** Before trusting a decision, rerun with a smaller
   `step_time` (5 s against 1 s, 60 s against 10 s). A result that moves is
   resolution, not behaviour.

## A unit with the engine

```modelica
model Packer "Whole packs from a small hopper"
  type State = enumeration(starved, running, blocked);
  extends LunCo.Process.StateMachine;
  parameter Real pack_kg(unit="kg") = 1, packs_per_minute(unit="1/min") = 6;
  input Real supply_kg(unit="kg"), room_kg(unit="kg");
  output Real running = if pre(state) == Integer(State.running) and able then 1 else 0 "1 while it packs";
  output Real take_kg(unit="kg");
  discrete Real packs(start=0, fixed=true), starved_time(unit="s", start=0, fixed=true);
protected
  constant Integer leaves[3] = {Integer(State.starved), Integer(State.running), Integer(State.running)};
  constant Integer enters[3] = {Integer(State.running), Integer(State.starved), Integer(State.blocked)};
equation
  take_kg = running*min(pack_kg*LunCo.Process.whole(packs_per_minute*step_time/60), supply_kg);
algorithm
  when sample(step_time, step_time) then
    (state, timer, rule) := LunCo.Process.nextState(pre(state), pre(timer) + advance, leaves, enters, {
      able and supply_kg >= pack_kg,   // 1 powder arrived
      supply_kg < pack_kg,             // 2 ran dry
      room_kg < pack_kg});             // 3 nowhere to put packs
    packs := pre(packs) + take_kg/pack_kg;
    starved_time := pre(starved_time) + (if pre(state) == Integer(State.starved) then step_time else 0);
  end when;
end Packer;
```

- States live in the unit's own enumeration. Other models read the 0/1
  outputs (`running`, `discharging`), never state numbers, so a unit can gain
  a state without breaking its users.
- The rules are two constant tables and one condition each. The first rule
  that leaves the current state and holds fires. A `blocked` → `running` rule
  is omitted here for brevity.
- `up` (inherited) is 1 while the unit can work. Add `advance` rather than
  `step_time` to the timer, and gate work rules with `able`. A breakdown then
  holds work and its loss emerges from the simulation. Do not subtract a fixed
  penalty.
- Two units that share a resource (two carts in one lane) need a rule owned
  by the model that contains both, such as a `cartMay(state, otherState,
  otherTimer)` function. Pass the other unit's step as an input to it, and
  read it nowhere else.

## Interfaces and data

- **Units and descriptions on everything public.** `unit="kg"` and a
  description string become telemetry units, plot labels and card text. A
  value without them shows as a bare number.
- **Parameters, not literals.** Rates, times, capacities and positions go in
  named parameters or tables, with assumptions said in the description
  ("assumed", "from the data sheet"). `GetDiagnostics` reports Rumoca's
  `magic-number` hints; treat them as a to-do list. Derive related values
  (`discharge_rate = charge_kg*o2_yield/turnaround_seconds`) instead of typing
  a second number.
- **Lookups.** Index arrays with `pick(x, index)` and select with a sum over one
  index. A nested sum over all pairs of two arrays expands into thousands of
  small functions in Rumoca.
- **Integer parts of clocked values** go through a function (`whole`,
  `wrapped`). In an equation between clocked values Rumoca has kept a stale
  integer part of `floor`/`mod`, which once sent vehicles to the wrong rack bay.
- **Live inputs are scalars.** A program attached to a USD prim needs every
  top-level `input` authored as a scalar `inputs:<name>` attribute or
  connection. USD names cannot carry `[i]`, and a missing one leaves the
  coupled initialization unbalanced. Use `unit_up1`, `unit_up2` on live roots.
  Arrays are fine in batch-only roots, which bind the scalars of a live child.
- **Top-level inputs need a declaration default for batch runs:**
  `input Real reactor_up = 1`. With only `start=1`, RunExperiment fails with
  "input has neither a checked default nor a runtime value" unless every
  run passes `inputs`.
- **A port change in the `LunCo` library is a version bump and a note.**
  Adding, removing or renaming a connector, input, output or parameter of a
  `LunCo` class, or changing its meaning or unit, bumps `version` and
  `versionDate` in `assets/models/LunCo/package.mo` and adds an entry to the
  change notes in [`assets/models/README.md`](../../assets/models/README.md)
  in the same commit. The README states which change bumps which part of
  the version. Running scenes, bridges and Twins write those ports by name,
  so an unannounced change breaks them on the next reload. A Twin states the
  library version it was built against in `twin.toml`
  (`[requires] "modelica.LunCo" = "<version>"`); opening it with an older or a
  different-major library raises a `twin-requirement-unmet` warning.

## Ledgers and limits

A plant model is believable when every quantity is accounted for:

- **Every store has a maximum.** A full store stops its producer only, never the
  whole plant. `Buffer` books anything forced past its limits in `spilled_kg`
  and `short_kg`. Both stay at zero in a correct plant; a nonzero value means
  two producers or consumers share a store without a rule.
- **Mass balance as an output:**
  `balance_kg = mined - (in vehicles + in stores + in machines + product + residue + spilled)`.
  Expect about 1e-10 kg. Keep one balance per species when materials mix.
- **Energy per unit.** Give each unit a `StepLoad` (or a `power_kw` output) and
  sum the bus at the root. Book curtailed and unserved energy, not only
  consumption.
- **Loss counters per cause:** `down_time`, `starved_time`, `blocked_time`,
  unstaffed time. Shift results then explain themselves.
- **Unmet demand** (`unmet_o2_kg`) rather than a clamp that hides a shortage.

## Motion inside a stepped plant

Vehicles and people can move continuously while deciding in steps. A
rate-limited axis (`der(p) = v`, with acceleration limited toward a target) is
gated by the unit's state, and the stepped logic reads `p` and `v` at sample
instants. Such a unit needs its own stop for `up`: gate the axis command, or
a broken vehicle keeps driving. When only travel time matters, use
`route_length/speed` in the timer and skip the continuous state.

## Lunar plant specifics

- **Gravity is a parameter** (`gravity = 1.62`), never a typed 9.81 inside an
  equation, so the same unit serves Earth calibration and lunar operation.
- **Day and night:** at an equatorial site the sun returns every 29.53 days,
  and the night lasts about 354 hours. Model solar power from `time`, and size
  storage for the night's survival and standby loads, not for production.
  `RegolithOxygenPlant` with a 600 kWh battery and a 400 kWh reserve makes
  *more* oxygen than with 800/600 kWh, and leaves 213 kWh of survival load
  unmet. Judge scenarios on their ledgers, not on output alone.
- **Power gates work.** Derive `powered` from the battery with hysteresis
  (stop below `reserve`, resume above a higher `resume`). Without the gap
  units start and stop every step. Pass `pre(powered)` into each unit's `up`.
- **Crew time is the scarcest input.** Model people as units with `up` or
  `staffed` inputs and keep person-hours and EVA hours as ledgers. This is what
  a manual versus automated comparison is judged on.
- **Wear and dust.** Abrasive regolith turns mean time between failures and
  repair time into first-order parameters. Drive `up` from a failure schedule
  in a scenario, or from a stepped wear state inside the unit.
- **Consumables close the loop.** Oxygen, water and propellant stores feed
  crew and vehicles. Keep their demand and unmet ledgers, and report reserve
  in crew days.
- **Continuous subsystems from the domain library.** When a battery, thermal
  mass or solar panel needs more than a stepped ledger, use
  `LunCo.Electrical`, `LunCo.Thermal` or `LunCo.Storage` and read their outputs
  at sample instants.

## Verify

Run the checks in this order. Each answers a different question.

1. **Parse and lint:** open the class in LunCoSim (`Open` with the qualified
   name, then `GetDiagnostics`). Expect no errors or warnings. Review the
   hints.
2. **OpenModelica reference:** `loadFile(".../LunCo/package.mo")` and your
   package, then `checkModel` (equations equal variables) and `simulate` with
   CSV output. Check every recorded row: the balance, spill and short ledgers,
   nonnegative stores, and unserved energy. OpenModelica writes a row before
   and after each event at the same time.
3. **LunCoSim batch:** `RunExperiment` over the same horizon (see
   `run-modelica`). Compare each series with OpenModelica's **after-event** row
   at the same time. `RegolithOxygenPlant` agrees to 6e-14 over two lunar days.
   A larger difference at event instants usually means the wrong row was
   compared.
4. **Scenarios:** use RunExperiment `overrides` for parameters and `inputs` for
   breakdowns, one run per case. Report output, the loss counters and every
   ledger. Short horizons mislead while buffers fill and empty, so run past
   the warm-up.
5. **Live:** attach the root to a USD program prim and read its telemetry from
   a Rhai test (see `compose-multidomain-twin`). A batch pass does not prove
   the scalar input surface.

### Models that drive a USD body

Close the loop outside the simulator too. Write a small check model that loads the Twin's own
`.mo` files and adds a rigid body of its own; do not copy equations out of the Twin. Run it in
OpenModelica with the simulator's fixed step, then with a higher-order method: the difference is
the integration error of the step. Then sweep mass, wind, drag and thrust until the vehicle fails,
and write the limits in the Twin's
[`docs/MODEL.md`](../compose-multidomain-twin/SKILL.md#write-down-the-model-docsmodelmd).

## Gotchas

- **OpenModelica passing is not Rumoca passing.** Same-tick discrete loops,
  inputs without a declaration default, and array inputs on live roots all
  pass in OpenModelica and fail in LunCoSim.
- **Opening a library class by file path** can fail at compile with "does
  not declare one unique class" when the asset library provides the same
  qualified name. Open it by qualified name, which gives an editable copy, and
  use the short class name from `ListCompileCandidates`.
- **`delay()` is slow in a live scene**, and slower the longer the scene runs. Sample the
  value into a ring and look it up, as `LunCo.Acoustics.past` does.
- **One `when` per unit.** Several `when sample` blocks in one unit with
  different periods make the order of effects hard to see. Use one clock and
  count steps (as `SampledSensor` does with `age`).
- **A range or rating assert is a level check.** Write
  `assert(noEvent(cond), msg)` when `cond` reads inputs, ratings or other
  values whose violation is not a physical event
  (`PrecisionBoundary`, `RegulatedLoad`, `MassMemory`, `SolarPanel`). It still
  fails at the first evaluated point that violates it. Without `noEvent` the
  relation becomes a monitored zero crossing: every root sample and every
  input write must solve the equations it reads, which can dominate a live
  step. Keep event relations for behaviour that switches, such as a
  `when` latch. When the scene must go on, publish the violation as an output
  with `noEvent(if ... then ... else 0.0)`, as `GearRatio.overload_ratio` does,
  and let vehicle policy react.
- **Do not expose state numbers as the interface.** `step` (state − 1) exists
  for cards and scripts only.
- **A sensor never writes back** into solved state. Compare `reading` with
  `value`. Calibrating a model from readings is a separate, deliberate step.
- **Unresolved:** on one large factory model (hundreds of sampled units),
  RunExperiment failed at about 10 s with "accepted-interval right endpoint
  sampler state", while OpenModelica ran the same model. If you meet it,
  reduce the model until it disappears and report it against Rumoca with that
  model.

## Handoff

```text
Primary skill: author-modelica-system
Supporting skill(s): run-modelica / compose-multidomain-twin as used
Owner/source: <package and classes changed>
Files changed:
Checks: checkModel balance, OpenModelica ledgers over all rows,
        LunCoSim RunExperiment against OpenModelica (max difference), live test if attached
Assumptions: every parameter not taken from a data sheet or a measurement
Known limits or blocker:
Branch/commit and next action:
```
