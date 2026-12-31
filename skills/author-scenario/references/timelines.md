# Timelines and camera shots

Read this when a mission is a list of steps, or when a camera follows it. Source:
`assets/scripting/prelude/mission.rhai`, `assets/scripting/lib/shot_list.rhai`.

## Steps

| Operation | Fields |
|---|---|
| `move_to: [x, y, z]` | `speed`, `radius` |
| `move_to_entity: "/path"` | `speed`, `radius`; the target may move |
| `possess: "/path"` | takes control of a vehicle |
| `brake: true` | `secs` |
| `cmd: "Name"` | `params` |
| `emit: "NAME"` | `value` |
| `wait: 5.0` | simulated seconds |
| `wait_event: "NAME"` | |
| `set_ports: "/Prim"` | `ports: #{ name: value }`, written together |
| `wait_ports: [["/Prim.port", ">", 0.5]]` | all must be true (`<`, `<=`, `>`, `>=`); `hold` seconds; `or_ports` is a second list that is enough too |
| `release: "/Path/Joint"` | opens a latch, strap or hitch |

On any step: `name` and `timeout`. On a drive or brake step: `subject: "/path"` to move
another entity. An unknown operation, or two in one step, is refused.

`compile_timeline(steps, "/Prim/Path.port")` also writes the number of the running named
step, from 1, for displays, recordings and other models.

| Event | Meaning |
|---|---|
| `TIMELINE_STEP` | a named step starts |
| `TIMELINE_TIMEOUT` | a step was not done in time; the timeline fails |
| `TIMELINE_REJECTED` | a write or release was refused; the timeline fails |
| `TIMELINE_INVALID_SUBJECT` | `subject` names no entity |

Wait for what the hardware measures: a motor's `reached`, a tank level, a contact. A
heavier load then takes longer without a change to the list. `port_value("/Prim.port")` and
`ports_hold(conditions)` read the same in your own code.

A timeline is plain data: send it with `RunTimeline`, or store it with `RegisterTimeline`
and run it with `RunStoredTimeline { target, name }`. Task closures cannot be stored.

## Camera shots

```rhai
import "lunco://scripting/lib/shot_list.rhai" as shots;
```

- **VIEWS** maps a shot name to its framing: `camera`, then `eye` or `orbit`, `look`,
  `look_on`, `lens`. `shaken_by` names a model of `LunCo.Acoustics` that shakes the camera.
- **CUTS** is a list; the first that fits is on: `view`, `steps` (the `name` of mission
  steps), `from`, `to`, `when` (port conditions).

Aim the camera with `shots::aim(camera, eye, look, above, cut)`, where `cut` is true on the
first picture of a shot. Without it the camera is seen flying there from the shot before.

Call `shots::problems(VIEWS, CUTS)` once at the start; it lists every mistake. See
[camera animation](../../../docs/architecture/35-animate-perspective.md) and
[`record-video`](../../record-video/SKILL.md).

`set_camera("RoverCam")` keeps the view until something changes it. End with a step that
gives the user's camera back.
