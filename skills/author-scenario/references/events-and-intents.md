# Events and intents

Read this when a script reacts to something, or presses a vehicle's button.

## Delivery

An event reaches scripts on a later pass than the one that raised it. While paused,
discrete events still arrive. Scripts are isolated: they share events and world state,
never function calls.

Without a subscription a script receives every event, except those of models it did not
declare. In `on_start` you can restrict it: `subscribe(name)`, `subscribe_prefix(prefix)`,
`subscribe_from(name, source)`. After one of these calls only the named events arrive;
`wait_for` and objectives add their own.

| Source | Events |
|---|---|
| Physics | `COLLISION_START`, `COLLISION_END`, `SENSOR_ENTER`, `SENSOR_EXIT` |
| Tasks, missions | `TASK_COMPLETE`, `TASK_FAILED`, `OBJECTIVE_COMPLETE`, `OBJECTIVE_FAILED`, `MISSION_COMPLETE`, `MISSION_FAILED` |
| Commands | `cmd:<Name>`, `command_settled`, `query_answered` |
| Documents, programs | `usd.document.projected`, `program.ready`, `program.selected`, `PROGRAM_FAILED` |
| User | `selection.changed`, `intent.edge`, `runtime.ui.action`, `scene.activate` |
| Simulation | `SIMULATION_STARTED`, `SIMULATION_PAUSED`, `SIMULATION_UNPAUSED`, `SIMULATION_STOPPED` |

- A sensor event may name a nested collider; follow `parent()` to the authored subject.
- For clicks use `scene.activate`, which leaves out gestures that belong to routes and
  possession. `scene.pointer` is raw.
- After a source change wait for `program.ready`, not for a time.

**A condition of the model:** compute it with hysteresis in Modelica as a 0/1 output and
connect it to `LunCoEvent.inputs:trigger`. The event prim gives it a name and severity.
Before a start such an edge can be missed, so read the state in `on_start`.

## Buttons and held inputs

- One press: `intent_pulse(target, intent)` or `intent_edge(target, intent, "pressed")`
  (`"released"`, `"pulse"`). The Twin decides what it means. Never build a press from two
  writes.
- Held or analog: `SimulateIntent`, `SetPorts`. A release clears only the hold of the same
  producer. A Twin scenario leaves `producer_id` out; other callers give a stable nonzero
  one.
- To see what an edge did:

```rhai
let edge = intent_pulse(target, "deploy");
query("CausalTrace", #{ target: target, correlation_id: edge.id })
```

It shows mapping, port, connection and measured channels. A missing or pending stage is
not proof that something moved.
