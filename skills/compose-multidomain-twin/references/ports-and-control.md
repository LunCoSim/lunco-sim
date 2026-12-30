# Ports and control

Read this when several writers drive one port, a command seems to have no effect, control changes
hands, or an external program sends input. The owner contract is
[co-simulation](../../../docs/architecture/22-domain-cosim.md).

## One write path

`PortRegistry` owns every live input. `SetModelInput`, `SetPorts`, Rhai `set(id, name, v)`, Python
and wires all reach the same owner.

| Writer | Admission |
|---|---|
| API, direct typed caller, Rhai without an actor | Next fixed tick; needs a stable nonzero `producer_id` |
| Twin Rhai at lifecycle | Next fixed tick, identified by its route and actor; leave `producer_id` out |
| Simulation-clock Rhai | Applied in its own evaluation pass; deterministic, no stamp |
| Local window controls | Fixed tick with the local session id |

- A generated root with `InputPorts` uses that component as the public boundary for the names it
  declares, and the bridge copies accepted values into the model. Other inputs stay in
  `SimComponent.inputs`. A model open only in the editor keeps `ModelicaModel.inputs`.
- Controller holds win over program setpoints while they are active. The setpoints stay underneath
  and return after release.

## Held and discrete intents

- `SimulateIntent` holds a control. `SimulateIntentEdge`, or Rhai `intent_pulse`, sends one discrete
  transition as one `intent.edge` event. Do not imitate an edge with two held commands or a
  vehicle-specific Rust write. Rhai decides the action; Modelica keeps the state.
- Releasing one producer does not release another.

## Release

- `ReleasePort` and `ReleaseControl` clear holds and write no replacement value.
- When authority changes or a controller disconnects, `ReleaseControlInputs` clears controller holds
  and held intents at a fixed tick. Authored setpoints and physics remain.
- The [`control.input.release`](../../../docs/architecture/hook-policies.md#control-release) policy
  then chooses the safe setpoints.

## Trace a command

Keep the edge result's `id` and ask:

```rhai
query("CausalTrace", #{target: target, correlation_id: edge.id})
```

The answer joins control binding, ports, USD connections, joint admission and signals, and names each
missing or pending stage. External edges also show scene generation, tick and sequence. It is a
diagnostic, not a replay log.

## Compile and participants

- The complete parsed wrapper interface, with its member aliases, is published before USD telemetry
  declarations. Live values come only from `SimComponent.outputs`.
- A participant keeps the class its USD owner chose. A document view may compile or run that class
  again; another class is rejected without touching the session. Reset and Restart are rejected,
  because the participant runs on the scene clock.
- `Battery.mo` ends at its authored 0.1% reserve. Do not replace that boundary with a Rust policy or a
  solver epsilon.
