# Rhai integration — scripting and scenarios

> Status: Active · Audience: contributors on `lunco-scripting-rhai-runtime` and the scenario runtime
>
> To write a scenario, read the [Scripting Guide](../scripting-guide.md). This document
> explains the runtime behind it.

Core is mechanism and Rhai is policy. Objectives, navigation, sequencing and tool behavior are
hot-reloadable `.rhai` sources. Rust supplies the lifecycle, the command and query bridge, the
event bus, value conversion and the task kernel.

## 1. Packages

| Package | Owns |
|---|---|
| `lunco-scripting` | language-neutral host: `ScenarioDriver`, `ScenarioRuntime` trait, documents, lifecycle commands |
| `lunco-scripting-bridge-core` | world bridge and typed values (`ValueBuilder`) |
| `lunco-scripting-bridge-spatial`, `-time`, `-usd` | domain verbs |
| `lunco-scripting-rhai-core` | task trees, native math values |
| `lunco-scripting-rhai-world` | Rhai world engine, sources, policies, worker jobs |
| `lunco-scripting-rhai-runtime` | commands and the production plugin |
| `lunco-hooks-rhai` | the `HookValue` boundary and portable functions |

`lunco-scripting` has no interpreter by default; application roots install Rhai. It depends only
on the transport-free `lunco-api` contracts. A wasm build needs
`--cfg getrandom_backend="wasm_js"`, which `build_web.sh` sets.

Python is an optional backend behind the `python` feature. It supports only the one-shot
`RunPython` command and has no scenario lifecycle. The interpreter is looked up when first needed;
a missing one is a terminal participant error.

## 2. Two channels and one event bus

`cmd()` reaches every registered `#[Command]` and `query()` every registered provider, by name. A
new command or provider needs no script binding.

| | Commands | Reads and local tuning | Events |
|---|---|---|---|
| Verbs | `cmd`, `command_result` | `query`, `get`, `get_setting`, `world_pos`, `get_exposure` | `emit`, `subscribe`, `on_event` |
| Use for | anything authoritative, replicated, undoable or permission-checked | state that a script needs now | "this happened" |
| Latency | immediate or deferred result | synchronous | next eligible pass |

`set()` and `set_setting()` are host-side writes to a reflected field or port. They are not held and
not replicated, and a client-targeted script cannot use them. `SetPorts` is the held control
command.

`ScriptingCatalog` describes the live surface and `ScriptComplete { prefix, limit }` searches it.
The full catalog can exceed the script size limit, so query in parts.

Common reads that are easy to misuse:

- `find(name)` matches a display name. `find_path(path)` needs one exact live USD path.
  `find_path_in_stage(source_gid, path)` stays inside the source's mount, without previews.
  `find_path_in_document(doc_id, path)` searches a document's live stage.
- `usd_document_generation(doc_id)` is the invalidation clock for USD topology. Cache a route or
  relationship snapshot and refresh it only when this changes. Transforms, sensors and actuation stay
  on live reads.
- `query("CausalTrace", #{target: gid, correlation_id: id})` follows one intent through its binding,
  port owner, admission and measured channels.
- `InspectSelection` reads the selection in every host.
- `viewport_position(id)` is where the window draws the entity, in logical pixels. It is `()` until
  the window has drawn a frame for the request, and while the entity is hidden or behind the camera.
  Use `wait_until(|m| viewport_position(id) != ())` before a one-shot read.

## 3. World bridge

Scripts run in an exclusive system that opens a world scope for the evaluation. There are two
engines: the scenario engine and a prepared one-shot engine for `RunRhai` and `RunRhaiTool`. They
share the prelude, source registry and tools, and refresh together when the tool generation
changes. Each entity has its own AST and persistent scope, so one source can run on many entities.

`execution_context()` returns the caller's scope, cycle, phase and clock; nested functions, hooks
and deferred commands keep it. Its `pictures` is false on a server without pictures, where a program
may leave out what only a viewer sees. Rules are in
[62 §2](62-deterministic-runtime-and-async-boundaries.md#2-cycles-clocks-and-invocation-context).

### 3.4 Security

`cmd()` and reflected writes pass the same permission check as the API (`#[authz_target]`,
`SessionRegistry`, sender identity). A scenario launched by a remote session acts with that
session's authority. Operation, depth and size limits bound a runaway script.

### Values

- `DVec3` is `Vec3` and `DQuat` is `Quat`. They are immutable, and invalid or overflowing math is
  a script error at the call. `[x, y, z]` arrays are the exchange form for USD literals, command
  parameters and telemetry; `vec3_array` and `quat_array` convert once at that boundary. An unknown
  custom value is rejected, not turned into `null` or text.
- `lunco_hooks_rhai::register_value_functions` replaces scalar functions that would call the C
  library, so results have the same bits on every computer. **Write `pow(x, y)`.** The operators
  `**` and `**=` are deprecated because Rhai computes them itself with the C library; they still
  work and `--validate` warns. With two integers `pow` returns an integer; a negative exponent or an
  overflow is an error.
- Unsigned settings and 64-bit ids keep their type. A saved value goes back to `set_setting`
  unchanged.

## Running scenarios

### How to load & run a scenario

| Way | Command |
|---|---|
| Source text on an entity | `RunScenario { target, source, params }`; MCP `run_scenario`. Running again on the same entity hot-reloads it |
| A `.rhai` asset | `RunScenarioAsset`. An empty source is rejected and leaves the running program alone |
| In USD | a `LunCoProgramAPI` child prim with `info:implementationSource` `"sourceAsset"` or `"sourceCode"` |
| One expression | `RunRhai { code }` |
| A tool | `RunRhaiTool { tool, args }`, `RunRhaiToolHook { tool, hook, args }` |
| A data timeline | `RunTimeline`, `RegisterTimeline`, `RunStoredTimeline`, `ListTimelines`, `GetTimeline`; stored in `<twin>/timelines/*.json` |

`params` arrives as the `ctx` argument. A replacement asset request retires the old program before
the new import graph loads.

**`RunRhai`** runs in a FIFO of 64, one request per `Update`, at most 100,000 operations. A full queue
rejects. Output returns with the deferred response. The request captures the active Twin and is
rejected if that changes before it runs.

**Tool calls** use a separate bounded queue that drains after picking in `PreUpdate`, so REPL work
does not delay pointer and menu hooks. They answer `pending`; read `command_result(id)`. A hook that
returns a `cmd()` result ends with that result.

- The registered tool, its scope and the scene generation are captured at admission and checked
  again before the call. A same-name tool of another scope or Twin never receives an old request.
- A pending or active scene transition rejects new calls and retires queued ones. `TwinClosed`
  rejects queued calls of that Twin.
- A persistent UI callback supplies a `ToolHookBinding` lease. The surface that publishes it owns it;
  replacing the surface ends it.

**A command of the window World** answers `pending` and settles with the ordered `command_settled`
event (`id`, `command`, `ok`, `status`, `error`). Subscribe to it, or use `command_result(id)` after
it. The route reports a refusal once; do not log it again. See
[63](63-simulation-thread-ownership.md#commands).

### Lifecycle hooks

```rhai
fn task(me, ctx) { }            // returns the task tree once
fn mission(me, ctx) { }         // optional objectives
fn on_start(me, ctx) { }        // optional setup after each compile
fn on_event(me, evt, ctx) { }   // optional event reaction
fn on_stop(me, ctx) { }         // optional teardown
```

- `this` is the persistent state map. Script functions are pure and maps are passed by value: a
  helper returns the updated map and the hook assigns it to `this`.
- The native kernel owns the task cursor, dwell times and event waits. `on_tick` is for test verdicts
  only. See [task trees](rhai-task-tree.md).
- Removing the program's component stops it at once, before scene resources reset. Its source
  document stays open until its owner closes it.
- `// @peer host|client|both` and `// @timing simulation|presentation` are read from the current
  source. An unsupported value stops only that scenario, with a diagnostic.
- `simulation_dependencies` and `on_visualization` are described in
  [62 §5](62-deterministic-runtime-and-async-boundaries.md#5-rhai-execution-and-safe-parallelism).
- `ScriptStatus` reports compile and runtime health. `ScriptInspect` shows `this`, hooks, generation
  and the admitted `access_plan`. A plan grants access; it does not prove a signal or force.

### Events

`emit()` publishes a `TelemetryEvent` (`lunco-telemetry-core`): `name`, `source` (the emitter's id, 0
for none), `severity`, typed `data`, `sim_secs`, `sim_tick` and `timestamp`, the derived TDB epoch. Use
`sim_secs` for differences. External clients subscribe with `SubscribeTelemetry`. There is no second
event model.

- A script receives the names, prefixes or sources it subscribed to. Without a subscription it
  receives everything except events of Modelica models it did not declare. Task waits and objectives
  subscribe by themselves.
- An event is delivered on a later pass than the one that emitted it. While paused, the next `Update`
  delivers discrete events without advancing the tick.
- Events from before `on_start`, and from the outgoing scene, are not delivered. Read current state in
  `on_start`; for sensors use `SensorOccupants`.
- A sensor publishes `SENSOR_ENTER` and `SENSOR_EXIT` once per occupancy edge of a body. A labelled
  `TriggerZone` also publishes `enter:<zone>` and `exit:<zone>`.
- Order within a batch: tick, source, name, severity, time, payload. Actors run in
  `GlobalEntityId` order.

### Scripts interact through the World

Each script is isolated. Scripts do not call each other or share memory. Use events, ports, reflected
state, or a public snapshot:

`publish_scenario_state(key, value)` publishes a typed value from the running scenario, and
`scenario_public_state(target, key)` reads it without touching the actor. Declare the access in the
plan. The value `()` removes a key. Script, host, Twin and scene end retire the values.

Peers exchange intent with `ask_host`, `refuse_request` and `publish_session_value`; see
[62 §2](62-deterministic-runtime-and-async-boundaries.md#scripts-in-a-network-session). `rand()` is
seeded from the entity, tick and hook, so a replay repeats it.

## Pointer and input tools

### Scene pointer

- `scene.pointer` is raw picking context. `scene.activate` is emitted for a plain click that no route
  or possession claimed; scenario actions consume only this. It carries `click_count` and
  `screen_position`.
- A plain primary drag in the simulation perspective is `scene.drag` with `phase` (`start`, `move`,
  `end`, `cancel`), `start`, `position`, `min` and `max`. `viewport_ray([x, y])` gives
  `#{origin, direction}` and `pivot_camera()` reads the planner camera. Modified drags stay box
  selection.
- Other primary drags reach `scene_interaction::on_drag`. A press becomes a drag after
  `ScenePointerDrag::threshold` (6 logical px) and is then not a click. `end` adds `candidates`.
  Starting over chrome, a cursor mode, a gizmo or the look button never drags; losing the pointer
  delivers `cancel`. `SetViewportRect { key, rect }` draws the box. Gate: `box_select`.
- Pointer-move hooks are opt-in:
  `SetScenePointerMoveHook { doc_id, interaction_id, tool, hook, context }`. One interaction owns a
  document, and only the same `interaction_id` can clear it with `ClearScenePointerMoveHook`. Clicks
  carry it as `active_pointer_move`. Handle `PointerEnter` too if you need the first sample. Gate:
  `route_interaction`.
- Take pointer ownership from the picked hit, not from `EguiFocus`, which is published after picking.

### Coordinate points

`[x, y, z]` has no frame. A position that crosses a tool, scene or authoring boundary is a `point3` map
with `kind`, `values` and `frame`:

```rhai
let rover = world_point(find("/Traverse/Rover"));
let offset = point_offset(rover, [1.0, 0.0, 0.0]);
let distance = point_distance(rover, offset);
```

`world_point` and `world_position` use the `active_physics` frame. `render_position` is
floating-origin display data; never send it to placement or USD authoring. `pointer_point(context)`
returns `{ ok, point, error }`. Mixed frames are errors.

### Semantic intents

Tools read `pointer_intent(context, "route.add_point")`, not buttons. The names come from
`ActiveInputBindings`, so users and Twins can remap them:

```json
{ "pointer_bindings": { "route.add_point": [{"button": "Left", "alt": true}] } }
```

For a discrete control edge call `intent_pulse(vessel, "release")` and react to the `intent.edge`
event (`target_gid`, `intent`, `edge`). Do not imitate a pulse with two held writes. Use
`SimulateIntent` or `SetPorts` for levels.

### Native UI input

`prelude/input.rhai` drives the real window input path through `InjectWindowInput`:

```rhai
input_key_press("AltLeft");
input_click("primary", 960.0, 540.0);
input_key_release("AltLeft");
```

It uses logical coordinates of the primary window and does not move the OS pointer. `input_click` sends
both transitions in one phase. Split them only when the held state matters: a slow frame can stretch a
held press beyond egui's click limit.

## Navigation

`nav_command(subject, target, throttle, radius)` computes a command, and `nav_to` applies it through
`SetPorts`. Continuous control stays in the vehicle's Modelica drivetrain. Demand stays full outside
the arrival circle and brakes inside it, because easing off early can stop a rover short on a grade.
Routes are USD points and Rhai policy (`assets/scenarios/route_follow.rhai`); no native route
component exists. `goto` is a reserved word in Rhai.

## Authoring documents

USD, Modelica, SysML/KerML and Rhai sources share one `lunco-doc` contract for identity, journal, undo
and save. `authoring_session.rhai` is the facade: discover capabilities, validate a dry plan, submit one
generation-checked group, run a checkpoint. `InspectScriptDocument`/`ApplyScriptOps` and
`InspectSysmlDocument`/`ApplySysmlOps` take explicit document ids. WESL has no such adapter; do not write
shader files with generic tools.

`mountRhaiTool` (`lunco-web`) mounts a trusted HTML fragment and routes its `data-rhai` actions through
the `lunco_rhai` bridge.

## Not implemented

- A ROS2 bridge. The event bus is its seam: events map to topics, commands to services, objectives to
  actions. Scripts stay ROS-agnostic.
- An Inspector form for scenario parameters.

## Implementing a command

A result-returning `#[on_command]` records its outcome in `CommandResults`: `Result<Ack, Reject>` is
`rejected` and `Result<Ack, String>` is `failed`.
