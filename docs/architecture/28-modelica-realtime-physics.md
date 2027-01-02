# 28 — Modelica Realtime Physics

> Status: Active · Audience: contributors who let a Modelica model or another program drive forces, or who choose its solver
>
> Section 5 is a design: `lunco:replication` is not implemented.

Custom physics belongs in Modelica. This document says which programs may drive a
force on a body that a client predicts, which solver they get, and what a step may
cost. It builds on the co-simulation loop ([22](22-domain-cosim.md)) and on client
prediction ([networking sync](../../crates/lunco-networking/SYNC_ARCHITECTURE.md)).

## 1. The tension

An adaptive solver chooses its steps from error estimates, and its cost per
communication step has no bound. Client prediction needs the same steps and the
same bits on every peer. A model that cannot give that produces a different answer
on the client each tick, and the client reconciles for ever.

So the question for each program is: **may it drive a force on a body that the
client predicts?**

Never put an adaptive-solver model inside the prediction loop.

## 2. The realtime-safe promise

A program that drives a `force_*` or `torque_*` port of a client-predicted body
runs on both peers, every tick. Its author promises that it is fast and
deterministic. The engine cannot read this off the source, so it is declared:

```usda
uniform bool lunco:program:realtimeSafe = true
```

| | Realtime-safe | Default |
|---|---|---|
| Examples | flight control, anything the player feels each frame | thermal, power, chemistry, life support, a supervisory script |
| Solver | fixed-step and deterministic | any registered live solver |
| Peers | predicted and reconciled | the server computes; clients do not integrate |

The default is not a lower quality rating. A program that never drives a predicted
body needs no promise.

What enforces it:

- `lunco-usd-sim-cosim` reads the attribute into the `RealtimeSafe` component.
- `rewire_usd_connections` refuses a force or torque edge from a program without
  the promise to a client-predicted `Dynamic` body. It raises
  `cosim-predicted-force-contract` and holds physics.
- `lunco_experiments::solver::resolve` refuses a solver that lacks a required
  capability, when the session is built.

### Solver selection

A caller states where the model runs, not which solver it wants: `live` (stepped in
the fixed-step loop) and `predicted` (made the promise). The registry matches these
to declared capabilities. `ListSolvers` returns the ids, labels, ranks and
capabilities.

| Solver | Live | Fixed step | Same bits on every computer |
|---|---|---|---|
| `fixed-rk4` | yes | yes | yes |
| `rk45` | yes | no | yes |
| `bdf` | no, batch only | no | no |

An unknown or incapable choice is an error; it is never replaced. Do not select a
solver from the presence of algebraic variables: healthy battery networks have
them, and that rule sent live models to an adaptive implicit solver that stalled
the loop. Rumoca decides whether a system can be solved.

The master gives the exact communication target; the solver owns everything
between. `fixed-rk4` uses Rumoca's `SimSolverMode::FixedStep`. Stability at that
step is the model's responsibility. Replay the production scene before you claim
determinism for a model.

## 3. Realtime budget

- Solvers run on worker threads. The app stays responsive while the shared
  simulation waits at one communication point for every due participant.
- `lunco:program:communicationPeriod` sets a slower exchange for a slow domain. It
  is an integer multiple of the physics tick; the default is one tick. Outputs hold
  their last value between points.
- A failed step is a terminal participant fault that holds the simulation. Values
  that other models consume never degrade silently.
- A model with conditions that make events (`soc <= 0.0` without `noEvent`) pays for
  looking for their changes. A live solver looks at least every
  `LIVE_CONDITION_SCAN_SECS`, 1 ms, and then locates a change to roundoff. A change
  that comes and goes in less time can stay unseen.
  A model without continuous states that reads neither the time nor a delayed value
  can change only at its events: it is looked at once in a step.

A realtime-safe program cannot use a slower exchange to hide its cost.

## 4. Battery model

`Battery.mo` tracks charge. Its internal voltage is flat by default;
`ocv_span_fraction` makes it rise linearly with charge. It tapers to zero in the empty
reserve (`soc_empty_threshold`, 0.1 % by default). The curve is normalized so that full
stored energy is `capacity * voltage_nom` Wh for every setting. This is a mission-level approximation: no measured
cell curve, charger or thermal pack. `stored_energy_j`, `stored_power_w` and
`heat_w` close the energy balance, with an explicit ideal shunt for charge that a
full battery rejects. An externally forced reverse bus at empty heats the series
resistor and adds no stored energy. `drained` holds through the reserve.

**One battery on a bus.** The series drop follows the current at once by default, so
the voltage and every load on the bus are solved together, many times in a step.
`parameters:delayed_drop = true` lets the drop build up within `response_time`, 20 ms,
as in a real cell. Each load is then solved alone; the settled voltage is the same.
For a six-wheel rover this halves the solver step. Batteries in parallel share one
voltage and need the default.

```bash
LUNCOSIM_BIN="$PWD/target/debug/luncosim" python3 scripts/api/test_battery_energy.py \
  --port 4193 --output target/battery-energy \
  --scene assets/scenes/tests/thermal_with_battery.usda \
  --battery-path /ThermalWithBatteryTest/Rover/Battery
```

It covers full storage, series loss, the delayed drop, depletion and recharge, the full-charge shunt,
passive loads at empty, motor regeneration and invalid parameters.

## 5. Replication roles (design)

| Role | Duplicated on the client | On the wire |
|---|---|---|
| predicted | the computation | inputs, and authoritative corrections |
| authoritative | the result | output state |
| local | nothing | nothing |

The planned authored form is `token lunco:replication = "local" | "authoritative" |
"predicted"`. No code reads it yet. The rules for it: the role is declared and never
guessed from names or components; unauthored means `local`; and `predicted` without
`realtimeSafe` or a capable solver is rejected at load.

## 6. Other solvers and hardware

The master sees only ports and step results, so each participant may bring its own
integrator. FMI 3 components are supported ([22](22-domain-cosim.md#fmi-boundary-and-conformance-claim)).
A robot controller or a hardware loop would join the same way: a participant that
steps an external loop and maps its ports to wires. A program behind the promise
must still be fixed-step and deterministic, whatever carries it.

## 7. Changing behaviour while running

- **Values.** Write inputs through ports or `SetModelInput`. No compile.
- **Parameters.** `SetModelicaParameter` rebuilds the session from the checked
  equations ([29](29-rumoca-runtime-contracts.md#parameter-authoring-and-session-replacement)).
- **Structure.** Edit the source and compile; the new session replaces the old one
  at admission.
- **Another model.** `SelectProgramModel` changes a program to one of its authored
  models and passes their shared state on
  ([14](14-simulation-layers.md#several-clocks-and-fidelities)).

On a predicted body, a change must reach every peer at the same tick through the
ordered command channel. A local edit makes the peers diverge.

## 8. Modelica as the reference (Step 2)

`assets/models/QuarterCar.mo` states the wheel suspension law as equations. The
tests in `lunco-mobility` compare the production `suspension_force_mag`, stepped as
in the simulation, with a fine reference solution of the same model. Use this
pattern to check a Rust force law against a Modelica reference without running
Modelica in the loop.
