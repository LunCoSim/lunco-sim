---
name: author-scenario
description: >
  Write or debug a LunCoSim scenario in Rhai: missions, step lists, objectives,
  waypoints, reactions to events, several vehicles, camera shots of a mission. Use
  for "make the rover drive to A and wait", "when X happens do Y", "run this mission",
  "my script never runs", or work with `task`, `mission`, `on_event`,
  `RunScenario`, timelines, `nav_to` or `emit`. Not for continuous control math
  (authoring-vessel-controllers), scene structure and wiring (build-usd-scene),
  reusable Rhai functions (author-rhai-tool), or the test method
  (author-rhai-tests).
---

# Write a scenario

A scenario is a Rhai program attached to an entity. It senses, decides and commands
through the same commands and queries as the UI and the HTTP API. It does not
compute forces.

| Put it in | What |
|---|---|
| Scenario (Rhai) | order of steps, reactions, scoring, mission rules |
| Modelica | PID, mixing, thresholds with hysteresis, anything with state or units |
| USD | bodies, joints, wiring, start values |

Production scenarios have no `on_tick`; it is for test verdicts only.

| Read | When |
|---|---|
| [Timelines and camera shots](references/timelines.md) | a mission as a list of steps; shots that follow it |
| [Admission and dependencies](references/admission-and-dependencies.md) | "not declared" errors, reading ports of a model, scripts that start too early, scene changes, reload |
| [Events and intents](references/events-and-intents.md) | event names, subscriptions, button presses, held inputs |
| [Routes and live views](references/routes-and-live-views.md) | waypoint routes, markers, drawing something that is not saved |
| [Tests that can fail](references/tests-that-can-fail.md) | comparing two rigs, control cases, tutorial observers |
| [Mission quality](../interactive-component-authoring/references/mission-engineering-quality.md) | a mission with modes, budgets, contingencies |

Every verb with its arguments: [scripting guide](../../docs/scripting-guide.md).
Callable surface of the running build: `query("ScriptingCatalog", #{ sections:
["commands", "queries"] })`; the full catalog can exceed the value-size limit.

## 1. Choose the shape

| You need | Use |
|---|---|
| Steps in order, as data | timeline, compiled in `task` |
| Branches, retries, parallel or interruptible work | task tree in `task` |
| Goals with pass or fail | `mission`, beside either |
| A reaction | `on_event` |

```rhai
// @peer host
// @timing simulation

fn simulation_dependencies(me, ctx) {      // return all five lists, also when empty
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn task(me, ctx) {
    seq([
        step(|m| nav_to(m, [12.0, 0.0, 25.0], 0.7, 2.0), |m| arrived(m, [12.0, 0.0, 25.0], 2.0)),
        once(|m| brake(m)),
        once(|m| emit("SURVEY_DONE", true)),
    ])
}

fn on_start(me, ctx)      { this.samples = 0; }
fn on_event(me, evt, ctx) { if evt.name == "GO" { this.samples += 1; } }
fn on_stop(me, ctx)       { brake(me); }
```

Define only the hooks you need. `me` is the entity the program belongs to. `ctx` holds
the parameters of the run and is read-only.

- `// @peer host` (default) runs on the host only. A program that serves the person at
  the computer (camera, selection, clicks) needs `// @peer both`, or nothing happens
  for a user who joined. `is_network_client()` tells the two apart.
- `// @timing presentation` runs on drawn frames, also while the simulation is paused.
  It cannot write the world directly, only send commands. **A pose that follows a model
  belongs in a simulation-timed program**; a frame program skips steps when time runs
  fast.
- A wrong directive disables only that program and says so in its document.

## 2. The state rule

- **Functions do not see top-level `let`.** Keep state in `this`.
- `this` exists in the hooks and in task callbacks: closures `|m| …`, or
  `Fn("name")` for `fn name(me)`. It does **not** exist in a helper they call.
- **Maps are copied.** A helper that changes a map returns it, and the caller assigns it
  back to `this`.
- `task(me, ctx)` only builds the tree and has no `this`.
- A reload runs `on_stop`, then starts new state. Set every field in `on_start`.
- An exception in a callback fails the task and emits `TASK_FAILED` once with the text;
  `retry` and `sel` do not hide it.

## 3. A mission as a list of steps

A step ends when a **measured** port says so, not after a guessed time:

```rhai
fn task(me, ctx) {
    let steps = [
        #{ name: "Doors",  set_ports: "/Ship/Doors", ports: #{ command: 1.0 } },
        #{ name: "Opened", wait_ports: [["/Ship/Doors.reached", ">", 0.5]], hold: 0.5, timeout: 60.0 },
        #{ name: "Drop",   release: "/Ship/PayloadLatch", timeout: 5.0 },
        #{ emit: "DEPLOYED", value: true },
    ];
    seq(compile_timeline(steps))
}
```

Each step has exactly one operation word: `move_to`, `move_to_entity`, `possess`,
`brake`, `cmd`, `emit`, `wait`, `wait_event`, `set_ports`, `wait_ports` or `release`.
Any step may add `name` and `timeout` (simulated seconds). Give every waiting step a
`timeout`: it ends the timeline as failed and names the step.

Keep camera shots in a second list, so that a new camera angle cannot change the mission.
Fields, failure events and shots: [Timelines](references/timelines.md).

## 4. Task trees

`seq`, `par_all`, `par_race`, `repeat`, `forever`; leaves `step`, `once`, `act_for`,
`wait`, `wait_until`, `wait_for`, `wait_for_from`; decisions `check`, `sel`, `retry`,
`invert`, `force_ok`, `force_fail`, `reactive_seq`, `reactive_sel`.

- Prefer `wait_for` when the owner publishes an event, `wait_until` when it does not, and
  `wait(seconds)` for a simulated delay.
- Give every `wait_until` a bound, for example `par_race` with a `wait`.
- To interrupt a running child, put a cheap `check` first in a `reactive_seq`.
- `mission(me, ctx)` returns `objective(...)` entries. To save and resume finished
  objectives declare `mission_progress`; see the
  [scripting guide](../../docs/scripting-guide.md).

Examples: `assets/scripting/examples/` (`sequence`, `timeline`, `mission`, `avoid`,
`patrol`, `multi_robot_mission_coordinator`).

## 5. Read and command

| Verb | Use |
|---|---|
| `cmd(name, #{…})` | any command; returns `#{ id, ok, data, error }` |
| `query(name, #{…})` | any query |
| `find_path(path)`, `find(name)`, `usd_path(id)` | identity. `find_path` returns a negative id when missing or ambiguous |
| `port(id, name)`, `read_ports`, `input_port` | measured value; commanded value. A name that is both reads as the output in `port` |
| `get(id, "Comp.field")`, `set(…)` | component fields, native types |
| `world_pos`, `world_forward`, `world_pos3`, `world_rotation_quat` | poses. Never read a raw `Transform` |
| `drive`, `brake`, `nav_to(entity, target, speed, radius)` | driving; `goto` is a reserved word |
| `emit`, `notify` | event; message to the user |
| `param(me, "speed", 1.0)` | parameter authored on the program prim |
| `rand()`, `rand_range(lo, hi)` | random numbers that repeat |

- **Spawn** with `cmd("SpawnEntity", #{ entry_id, position })`. A script without an actor
  identity adds a stable nonzero `producer_id`; a Twin scenario leaves it out.
- **Vector and angle functions are built in**
  ([list](../../docs/scripting-guide.md#vector-rotation-and-celestial-functions)). Do
  not write your own. They return `()` when there is nothing to measure; check before you
  calculate.
- **Accumulate angles from step to step.** `yaw_delta_deg` stops at 180°, so a start-to-end
  measure folds back.
- Write powers as `pow(x, y)`. `**` is deprecated and `--validate` warns.
- `sim_tick()`, `dt()`, `elapsed_seconds()` and `utc()` work in simulation calls only.
- Check for an optional host feature with `command_available(name)`.
- **Live motion is not USD authoring.** Use ports, `TransformEntity`, `SetColliderEnabled`
  and `SetSceneView`; never toggle an attribute of the document while it runs.

## 6. Run and debug

```jsonc
{"type":"ExecuteCommand","command":"RunScenario","params":{"target":<gid>,"source":"<rhai or path>","params":{"speed":1.5}}}
{"type":"ExecuteCommand","command":"SetScenarioPaused","params":{"target":<gid>,"paused":true}}
{"type":"ExecuteCommand","command":"StopScenario","params":{"target":<gid>}}
```

Running it again replaces the program without a restart. `RunRhai { code }` runs a
snippet once. Send these through your own session
([`test-via-api`](../test-via-api/SKILL.md)).

- `ScriptStatus { target }`: compile and run errors with line numbers.
- `ScriptInspect { target }`: live `this`, hooks, generation, running or paused.
- **Edited modules:** a scenario run from a file (`RunScenarioAsset`) follows edits of the
  modules it imports. Wait for `Reloaded <module>` in the log, then stop and run again. A
  module with a syntax error refuses the run. If the error stays, check that the file is in
  the asset root of this binary and that the run is windowed: headless and offscreen runs
  do not watch files.

| Symptom | Cause |
|---|---|
| Never starts | A required input is pending or failed, or the scene is not ready. Read `ScriptStatus` and the warnings |
| Access refused | The entity or query is missing in `simulation_dependencies` |
| Event not seen | It arrives on the **next** pass; events from before the start are not repeated; a `subscribe` call leaves it out |
| Works on the host, not for a client | `// @peer` |
| Simulation stands still after a scene load | The scene names a program that is missing or malformed. That stops the simulation on purpose; a failed `RunScenarioAsset` only fails the command |

## 7. Save it in the scene

```usda
def Scope "Patrol" (prepend apiSchemas = ["LunCoProgramAPI"])
{
    uniform asset info:sourceAsset = @lunco://scenarios/route_follow.rhai@
    custom float lunco:param:speed = 2.0
}
```

As a child of the entity it runs when the entity spawns, and `me` is that entity. Author
it with `assembly_edit::attach_program`. `RegisterTimeline` stores a timeline in the
Twin's `timelines/` folder.

A function that more than one scenario needs belongs in a tool library
([`author-rhai-tool`](../author-rhai-tool/SKILL.md)), called as `name::function(…)`.
Shared helpers live in `assets/scripting/prelude/`; editing them needs no build.

## 8. Test it

Write a scene test with [`author-rhai-tests`](../author-rhai-tests/SKILL.md) and one case
that breaks the mission on purpose. When the result must be seen, also run it in a window
and look at each phase. Several scenarios run in a fixed order by global id; if one must
see the effect of another in the same step, test that.
