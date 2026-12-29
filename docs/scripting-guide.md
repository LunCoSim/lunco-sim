# LunCo Scripting Guide

How to write **scenarios** — persistent per-entity programs that sense and drive
the simulation — in LunCoSim.

- **Crates:** [`lunco-scripting-rhai-runtime`](../crates/lunco-scripting-rhai-runtime) (runtime) · [`lunco-scripting`](../crates/lunco-scripting) (language-neutral lifecycle) · **Design rationale:** [rhai-integration.md](./architecture/rhai-integration.md)
- **Examples:** [`assets/scripting/examples/`](../assets/scripting/examples) · **Helper library:** [`assets/scripting/prelude/`](../assets/scripting/prelude)
- **Every command you can call:** [`commands-reference.md`](./commands-reference.md) (auto-generated)

This guide has two parts:

- **Part I — Tutorial** (below): write, run, debug, and persist a scenario from
  zero. Start here if you're new.
- **Part II — Reference** (below): the full verb surface, prelude helpers,
  sequencing, persistence, determinism, and the rest. Jump here once you know the basics.

---

# Part I — Tutorial: your first scenario

The language is **rhai** — a small, sandboxed, pure-Rust language that runs
everywhere the sim does, including the browser (wasm). A **scenario** is a rhai
program attached to an entity. Its `task(me, ctx)` tree is advanced on every fixed
simulation tick by the native behavior kernel; it is not a one-shot snippet.

> **The host (Rust) is mechanism; the script is policy.** Navigation, objectives,
> behaviour trees, sequencing — all live in hot-reloadable `.rhai`, never compiled
> into the engine.

For discrete controls, use `intent_pulse(target, intent)` or
`intent_edge(target, intent, "pressed"|"released"|"pulse")` from the control
prelude. This emits one target-scoped semantic edge and the `intent.edge` event;
the Twin's Rhai/Modelica policy decides whether to latch, release, toggle, or
actuate it. External `SimulateIntent` held changes for fixed-simulation targets
are admitted at the next tick and publish `intent.hold`; Simulation Rhai holds
remain derived behavior. API and direct typed commands supply a nonzero stable
`producer_id`; Twin scenarios use their actor identity, while actorless
application Rhai supplies its own. Keep `SetPorts` for direct continuous
values.

External API and one-shot Rhai `SetPorts`, `ReleasePort`, and `ReleaseControl`
commands to live targets require a stable nonzero `producer_id`; their
acknowledgement carries the target and next-fixed-tick admission stamp. Direct
typed producers that supply an id are captured the same way. Twin scenarios use
their stable actor identity automatically. Simulation-clock Rhai commands remain
in the authored scenario pass.

For windowed app automation, use the injected input helpers from
`prelude/input.rhai`. They compose typed Bevy window events rather than calling
an editor or scene tool directly; this exercises app event handling but does
not test OS or hardware pointer delivery:

```rhai
input_key_press("AltLeft");
input_click("primary", 960.0, 540.0);
input_key_release("AltLeft");
```

The same path drives egui, picking, focus, key bindings, and authored tools.
Use `input_pointer_move`, `input_pointer_press`/`release`, and `input_scroll`
for drag and viewport workflows. Coordinates are logical primary-window pixels;
Rhai owns the gesture sequence and `InjectWindowInput` owns only typed event
validation and delivery. The runtime UI adapter mirrors cursor events during
Bevy UI focus and restores Window state before winit synchronization, without
warping the OS pointer.
Bevy Picking's `PointerLocation` is the shared cursor
position for native and injected events; cursor-driven tools must read that
state instead of writing an injected position into `Window`.

The command result's `id` is also the edge's causal correlation id. Inspect the
current downstream path with:

```rhai
let edge = intent_pulse(target, "release");
let trace = query("CausalTrace", #{
    target: target,
    correlation_id: edge.id,
});
```

`trace.control_binding` shows the authored intent-to-port mapping,
`trace.port_surface` shows the `PortRegistry`-selected owner and current input,
`trace.connection_edges` and `trace.joint_admission` show topology/admission,
and `trace.measured_channels` shows current retained signal samples. An absent
or pending stage is an incomplete path; it is not treated as successful
actuation. Omitting `correlation_id` selects the newest trace for `target`.

A script touches the world through exactly the same **command/query API** the HTTP
API, MCP, and UI use — so it inherits [every command](./commands-reference.md) for
free and stays decoupled from physics. Scripts are **host-authoritative**
([Part II §L](#l-networking--determinism)).

## Model and assembly authoring (human and AI)

For building or reviewing a USD assembly, use the reusable Rhai
`model_authoring` tool library. It is an authoring facade, not a second scene
graph or USD writer. Keep the exact identity tuple from the document read:

```text
document -> root path -> edit target -> generation
```

The normal sequence is:

```rhai
let context = model_authoring::model_context(doc, root, "@root@");
let ready = model_authoring::readiness_report(doc, root, "@root@", policy);
let recipe = model_authoring::scene_recipe(doc, "@root@", scene, context.generation);
let graph = model_authoring::port_graph(doc, root, "@root@");
let wires = model_authoring::wiring_plan(
    doc, "@root@", root, connections, context.generation);
```

`model_context` is one composed, path-addressed read of an assembly: children,
references, variants, component/frame/mount facts, bodies, joints, colliders,
ports, generation, and available actions. `readiness_report` accepts an
explicit Twin policy and returns stable checks for topology, physicality,
mounts, connections, controls, and runtime evidence. An omitted check is
`not_requested`; it is not an implicit pass.

`scene_recipe` returns dry typed USD operations for referenced assemblies,
terrain, cameras, and initial state. It returns routes and program attachments
as explicit hand-offs to `waypoint_editor` and `assembly_edit::attach_program`.
After review, apply USD operations through `assembly_edit::batch` or the normal
proposal/review/commit flow, then re-read the new generation. Do not write
USDA text directly.

Camera creation is authored through the camera entry in that recipe: Rhai
validates the requested role, pose, projection, look-at, and standard
`UsdGeomCamera` intrinsics, then emits a standard `def Camera` with
`LunCoCameraAPI`. Omitted intrinsics use only the defaults defined by the USD
camera schema. The window host's convenience choice is a separate
`camera.default_presentation` policy over derived facts; return exactly
`avatar`, `first`, or `none`. With no CameraTrack or explicit
operator/director selection, the shipped policy prefers the unique
`LocalEmbodiment` camera, then the first active-root camera in stable USD-path
order. Independently, `camera.scene_avatar` supplies a transient local avatar
with policy-authored controls when the viewed scene lacks an authored avatar.
The rig never edits a USD layer and remains available across camera switches. Missing, faulting, or invalid policy or
camera-contract results remain structured diagnostics; the runtime does not
repair malformed authored values. The camera owner keeps one finding set for
the viewport contract and projects it to `RuntimeDiagnostics` and Recent Events.
An unresolved director key is a warning while a valid user-selected camera
owns the viewport; it is an error when director control resumes.

Use `port_graph` to discover standard USD `inputs:`, `outputs:`, and
`connectors:` endpoints. `wiring_plan` validates exact source/sink paths,
direction, and USD type before returning `SetConnection` operations. Modelica
and Rhai are classified from their authored source declarations; no vehicle
specific port vocabulary is required.

For a `LunCoProgramAPI` component, a Modelica class output becomes externally
connectable only when the component prim declares the matching typed
`outputs:<name>` USD property. An `outputs:` path mentioned only as a
connection target is not a public component port. Declare every value consumed
by another component, material, or light, then verify that the generated
network exposes it and the composed source connection resolves to it.

Use `publish_component(doc, root, edit_target, output, provenance)` only after
the component contract passes. It validates a top-level `kind = "component"`
root, `defaultPrim`, applied schemas, references, and caller-supplied
provenance, then returns ordinary metadata operations and an explicit Save-As
command. Review/apply the operations and call
`assembly_edit::save_as_document` explicitly; publication never autosaves.

These tools are generic and hot-reloadable. Put vehicle recipes, limits,
dimensions, and mission policy in the owning Twin's Rhai package. Put
continuous equations in Modelica and keep Rust limited to shared typed engine
mechanisms.

Behavioral and linter regressions use the same authored boundary: keep the
fixture in `assets/scenes/tests/*.usda`, attach an observer in
`assets/scenarios/tests/*.rhai`, and assert the public command/query result.
Do not embed a large USDA string in a Rust test when the behavior can be
observed through the production scene runner. Rust tests remain for low-level
parsing, serialization, lowering, and generic engine seams that Rhai cannot
observe.

You'll need a running app with its API on, e.g. the luncosim:

```sh
target/debug/luncosim --api 4101
```

## 1. Mental model

| You write | The engine does |
|---|---|
| `fn task(me, ctx)` | builds one native task tree; the kernel advances it each fixed step |
| `fn mission(me, ctx)` | declares objective state and completion conditions |
| `fn simulation_dependencies(me, ctx)` | read-only admission plan before per-instance initialization |
| `fn on_visualization(me, ctx)` | one-shot read-only presentation preparation; scene prerequisites apply to scene-dependent programs |
| top-level Rhai statements | one-time initialization after declared inputs are ready |
| `fn on_start(me, ctx)` | one-time ready callback after the owner's declared-input and applicable scene readiness |
| `fn on_event(me, evt, ctx)` | event reaction in the owner's next eligible pass, retaining the producer stamp |
| `fn on_tick(me, ctx)` | test-only callback on the authored simulation or presentation cadence |
| `fn on_stop(me, ctx)` | optional teardown on hot-reload / detach / despawn |

`me` is the host entity's id. Task action and predicate leaves accept anonymous
closures with that one positional argument (`|me| ...`) or named script
functions (`Fn("name")`, declared as `fn name(me)`). Both forms access
persistent task state as the driver-bound `this`. The native task driver owns
task progress, dwell timing, and event waits. You sense with queries/`get` and
act with `cmd`/`set`.

### Scenario execution target and timing

The runtime assigns persistent scenario hooks to the cycles owned by the
selected application plugins. Use `// @peer host|client|both` to choose the
network peer. `host` includes the standalone authoritative process. A program
that serves the user of its own computer (view, selection, driving) is `both`;
on a client it may command that user's window, ask for control of a vehicle and
drive what the session owns, and nothing else. Continuous
behavior uses `// @timing simulation` by default. Explicit
`// @timing presentation` programs run the same task interpreter on application
frames with presentation-clock waits, including during a simulation pause or
manual hold. They submit typed domain commands and cannot perform direct
reflection/structural world writes. A pose that follows a model belongs in a
simulation-timed program: the window draws between two steps and needs the pose
of each one. A program that runs once per frame skips steps when time runs
fast, and the object swings against its orbit. When one script both drives such
a pose and opens panels, split it in two. While a recorder holds a simulated
instant, `on_tick` and the task tree of a presentation script run once for that
instant, however many frames its picture takes; `on_event` is delivered in every
frame. See [Offline recording](offline-recording.md#5-two-invariants-that-fail-silently).
Timing metadata does not install schedules. Neither directive
chooses the script's `Core`, `Application`, or `Twin` owner; Rust assigns that
owner and the schedules that invoke it. A standalone Twin presentation program
can start and handle navigation without a scene. Its exact Twin lease and its
own declared inputs remain mandatory; scene-owned programs retain the scene
readiness gate.
`on_visualization` runs once in `PreUpdate`, after lifecycle, document, and
terrain admission scans and time-spine projection, but before the first fixed
tick. Scene-dependent programs wait for scene, reference, document,
and terrain preparation holds; Modelica holds do not block this visual path.
Independent presentation programs do not require scene admission. Its context
uses presentation time and has no simulation tick, so it can prepare disposable
visual state while Modelica participants are loading. Rhai blocks world writes
and events in this phase. `SetSceneView`, `SetSceneViewObject`,
`SetSceneViewObjectPosition`, and `UpdateUsdCurveView` update runtime presentation
without editing USD. `on_start` and `on_event` inherit the lifecycle or simulation context
of the pass that invokes them, which is available through `execution_context()`.

An unsupported execution target or timing value, or an unknown metadata directive,
disables only that scenario and publishes a document diagnostic for that source
revision. Editing the source reparses its directives before the new program
runs. Runtime errors stay visible through the script diagnostics and do not
become successful no-ops.

`simulation_dependencies` runs before mutable initialization and may use only
stable identities, parameters, and its declared read surface. The top-level
module body then initializes per-instance scope with its stable scenario
identity, so declared `query_reads` work during initialization as well as in
later hooks. It is followed by `on_start` before that activation pass advances
its task or tick hook. `on_start` is the current
ready boundary: it runs after applicable scene admission and required owner inputs are
ready. Scenario events are delivered by the owner's eligible pass; their
producer stamp remains visible, while `execution_context()` describes the
consumer pass. A single script instance must not run mutable `this` state on multiple
cycles; UI, Interaction, and Presentation work needs its own owner and state,
with typed messages across cycles.

Scenario ownership follows its explicit host marker. Twin-owned scenarios keep
their workspace Twin ID in the typed runtime for ownership and command binding,
but Twin-scoped `execution_context()` omits that app-level identity. It exposes
the optional scene generation (zero explicitly denotes no committed scene
generation). Twin-scoped `query()`, command, hook, and policy-status results also
omit workspace Twin selectors, including nested selectors; application-scoped
scripts retain them. Twin-scoped `ScriptingCatalog` and `ScriptComplete` also
hide workspace identity selectors from command and query discovery. Query
response descriptions are withheld in Twin scope. Reflected `get()` and
`get_setting()` reads apply the same rule to compound values and direct selector
fields. `get_twin_setting()` and `get_exposure()` apply the same projection;
direct workspace Twin identity paths return no value. Script values and
diagnostics translate known mount authorities to stable source identities and
redact unknown opaque mount tokens.
Use `command_available("UpdateUsdCurveView")` to check one optional host command before preparing its inputs. The lookup uses the public command registry and visibility policy. Dispatch checks the caller’s authority and target state.
Rhai scripts that query
`ScriptingCatalog` should pass a `sections` array such as
`#{sections: ["commands", "queries"]}`; omitting it returns the full catalog
for application-level discovery. Twin-owned scenarios stop with their source document and asset
handles on `TwinClosed`. Scene-owned programs stop when their USD scene is
replaced; a USD script can carry both markers. Unmarked application scenarios
keep generation zero across Twin reloads, and Core/Application policy engines
remain in their own owner scope.
A committed Clear can carry a lifecycle generation with no mounted payload;
use `InspectWorkbench.scene_mounted` when that distinction matters to UI policy.
Launching a Twin tutorial creates an isolated host, so it cannot replace an
application-owned scenario on `WorldRoot`.
The Scenarios menu binds each launch to the Twin active when the item is
selected; its application tool module remains application-scoped. A guided
scenario launch clears the full guided overlay before a replacement starts.

Static tool-module rebinding refreshes the shared Rhai engine without advancing
the scenario compile revision. A Twin tool-scope change therefore does not
restart Core or Application scenario state. A changed authored prelude still
invalidates compiled scenarios because the prelude is part of their AST.

Keep these lifecycle stages distinct instead of adding overlapping `init` or
`ready` aliases: dependency planning declares what must be admitted, module-body
evaluation constructs per-instance state once those inputs are ready, and
`on_start` runs once at the ready boundary. Dependency planning must not read
facts from its required inputs before admission. For active Twin analysis use
`#{owner: "sysml.twin-analysis", identity: twin_source_identity()}`. Select source-backed
identities after readiness and commit their live access through
`track_entity_read`/`track_entity_write` before accessing them.
`on_stop` owns teardown. `on_event`
is a reaction inside the scenario's eligible pass, not a request to run the
same scenario on the event producer's clock. Today that means fixed Simulation
delivery, or discrete delivery during paused Lifecycle passes. If Rhai later
needs to react on UI, Interaction, or Presentation cycles, each cycle needs its
own owner-scheduled inbox, typed execution context, and isolated state; messages
or typed actions cross between those owners. Never share one mutable `this`
map across cycles or let worker/event arrival order pick an authoritative
simulation tick.

For Rhai behavior outside the scenario Simulation lane, use the existing
owner-scheduled hook registry when the owning subsystem exposes a suitable
typed hook. The owner supplies its facts and `RuntimeExecutionContext`, then
validates and applies the returned decision at that cycle's boundary. These
hooks are stateless policies; they do not share or mutate a scenario's `this`
map. This keeps the authoring split small: scenarios own stateful mission flow,
and registered hooks supply owner-invoked decisions in other cycles. UI,
Interaction, or Presentation events should reach their owning subsystem first;
do not add a family of per-cycle scenario callbacks until a real stateful
cross-cycle behavior requires isolated instances and typed messages.

Connected co-simulation events are edge-detected on admitted simulation ticks,
after `SimTickSet` and the full scripting pass. Scene, solver, terrain, and
physics admission hold the shared fixed clock. Rhai compilation and dependency
planning complete before scenario startup. The production scene-test runner
keeps the shared clock at zero during materialization, compilation, and
admission, then requires `on_start` at global `SimTick=0` and the first
`on_tick` at `SimTick=1`. It does not advance Modelica or physics separately to
prime an exchange. A long-running interactive Twin can activate after the
process-wide clock has advanced; if authored behavior intentionally measures
time from activation, it may record `sim_tick()` in `on_start` for that
mission-local timeline. Tests of startup ordering must inspect global ticks
directly and must not normalize away an admission advance. Events queued before
startup remain available to existing scenarios but are not replayed to a newly
started one; events emitted by `on_start` retain their producer stamp for the
next eligible scenario pass.

## 2. Your first script

Create `assets/scenarios/my_rover_mission.rhai`:

```rhai
fn task(me, ctx) {
    let waypoints = [
        [10.0, 0.0, 0.0],
        [20.0, 0.0, 10.0],
        [0.0, 0.0, 20.0],
    ];
    let steps = [];
    for i in 0..waypoints.len() {
        let target = waypoints[i];
        steps.push(step(
            |m| nav_to(m, target, 0.8, 2.0),
            |m| arrived(m, target, 2.0),
        ));
    }
    steps.push(once(|m| {
        notify("Mission complete! Parking.");
        brake(m);
    }));
    seq(steps)
}
```

`nav_to` and `brake` are [prelude helpers](#b-prelude-helpers) — high-level
verbs built on the raw `cmd`/`get` bridge. No control loops to hand-code.

### Run it

Attach it to a rover. Get the rover's id (`list_entities()` or the UI), then fire
`RunScenario` over the API (the same path MCP and in-app launchers use):

`RunScenario.source` is the Rhai source text. It is not a filesystem path. For a
file-backed script, read the file into the request body; this keeps the command
contract identical for HTTP, MCP, and the in-app editor:

```bash
./scripts/api/run_scenario.sh 4869542932533563 \
  assets/scenarios/my_rover_mission.rhai 4101 '{}'
```

The wrapper is optional; it is equivalent to reading the file with `jq -Rs`
and posting the tagged request directly.

```json
{
  "type": "ExecuteCommand",
  "command": "RunScenario",
  "params": {
    "target": 4869542932533563,
    "source": "<rhai source text>"
  }
}
```

The subject follows the route points. Re-issue `RunScenario` on the same entity to
**hot-reload** after you edit the file by sending the updated contents again —
no rebuild, no restart (the outgoing program's `on_stop` runs first). For a
scene-authored file-backed program, use
`uniform asset info:sourceAsset = @lunco://scenarios/my_rover_mission.rhai@` instead;
the asset pipeline owns loading and hot replacement. Saving a watched file
reloads it: the windowed app watches the engine `assets/` tree and every
mounted Twin root (`twin://`), wherever the Twin folder lives, including its
`.rhai`, HTML, CSS and JSON manifests. A Twin tool under `<twin>/tools/` is
validated again and replaces the installed version. A script that fails to load,
such as one with a syntax error, raises one Recent Events warning naming its
Twin, file and Rhai position; an installed tool keeps its last good version.
Closing the Twin stops its watcher.
Offscreen and headless runs do not watch files; re-issue `RunScenario` or
reload the scene there.

### Run authored tests without rebuilding

Behavior and mission outcomes belong in the production scene gate, not in a
Rust test that supplies a fake rover or spy command. After the first Rust build,
rerun authored scene tests with the existing binary:

```bash
./scripts/run_scene_tests.sh --no-build -j 1 scripting_task_contract
```

The scene runner defaults to four independent headless production processes.
`-j/--jobs N` changes that bound without changing each gate process's
deterministic `--threads 1 --jitter 0`; use `-j 1` when diagnosing ordering or
resource interactions. Graphics assertions remain a separate serial offscreen
pass.

For a standalone Rhai assertion that needs a live USD world, keep one API
session open and run the source through `RunRhai`:

```bash
./scripts/api/run_rhai_test.sh 4101 \
  assets/scripting/tests/test_usd_query.rhai /SandboxScene/Box
```

Both paths avoid a Rust rebuild. The live helper delegates to the native
`luncosim rhai --stdout` client and can be invoked repeatedly after editing the
`.rhai` file; it does not restart the simulator. Use
`RunScenario`/`run_scenario.sh` for a persistent per-entity observer and
`run_rhai_test.sh` for a one-shot verdict.

The terminal frontend and the evaluator are deliberately separate. The
running host's `lunco-scripting-rhai-runtime` package owns the Rhai engine and the reflected
`RunRhai` command. `lunco-rhai-repl` only reads terminal input and formats the
result; `lunco-api-client` only sends the generic API envelope. Terminal
evaluation therefore uses the same API command path as every other external
client, while the optional in-app panel uses that path directly.

### Inspect & debug

- `print(...)` lands in the console.
- `ScriptStatus { target }` reports compile/runtime health (state, errors with
  file/line/column).
- `ScriptInspect { target }` shows the live `this` map, defined hooks, generation,
  paused/running.

Rhai function pointers in live state (including behavior-tree leaf callbacks)
are represented as read-only maps with `kind: "function"`, `name`, `anonymous`,
and `curried_argument_count`. The API exposes their identity for diagnosis; it
does not expose callable function values.

```json
{"type":"ExecuteCommand", "command": "ScriptInspect", "params": { "target": 4869542932533563 } }
```

### Persist it in the scene

So it runs automatically on load, give the prim a program child in your `.usda`. A
program is a prim, not an attribute — delete the prim and the behaviour goes with it:

```usda
def Xform "Rover_01" {
    def Scope "Mission" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @lunco://scenarios/my_rover_mission.rhai@
        # …or author the source in place:
        # uniform token info:implementationSource = "sourceCode"
        # uniform string info:sourceCode = '''<rhai source>'''
    }
}
```

That's the whole loop: **write → run → inspect → persist.** The rest of Part I
fills in the everyday verbs; Part II is the complete reference.

## 3. Lifecycle hooks

```rhai
fn task(me, ctx)          { seq([wait(1.0)]); }               // canonical progression
fn mission(me, ctx)       { [objective("landing", #{})]; }   // optional objectives
fn on_start(me, ctx)      { /* ready-time setup */ }           // once, after admission
fn on_event(me, evt, ctx) { if evt.name == "GO" { /* … */ } } // queued event in its owner pass
fn on_stop(me, ctx)       { brake(me); }                      // teardown: hot-reload / detach / despawn
```

- Define any subset. `on_stop` is where you stop actuators / release claims.
- Use `task` for ordinary fixed-tick behavior and `on_event` for external
  events. Production scenarios must not define `on_tick`; authored test
  scenarios may use it to sample state and publish a bounded verdict.

## 4. The everyday verbs

You'll use these constantly (the complete table is in
[Part II §A](#a-full-verb-surface); every `#[Command]` is in the
[command reference](./commands-reference.md)):

| Verb | Purpose |
|---|---|
| `cmd(name, #{params})` | **WRITE** — fire any command by name (spawn, possess, set input…). Returns `#{ id, ok, data, error }`. |
| `query(name, #{params})` | **READ** — call a read-only query provider (Raycast, Nearest, GroundHeight, `CausalTrace`…). Successful data is returned directly; no-data is `()`; failures return `#{ok:false,error}`. |
| `query("ListSpawnCatalog", #{})` | **READ** — discover the authoritative `entry_id`, name, category, `is_test` (under a `tests/` folder; hidden from the Spawn palette unless test assets are shown), default transform, source, and `origin` (`builtin` or named `twin`) for assets accepted by `cmd("SpawnEntity", ...)`. |
| `query("ValidateTwin", #{path: "/work/rover-twin", policy: "warn"})` | **READ** — admit Twin-wide namespace and loadable-scene preparation; poll with only the returned `operation_id`, consume `ready.report` or terminal `failed.diagnostic`. Collisions default to warnings; `policy: "error"` fails them. |
| `asset_source_relative_uri(document, relative)` | **READ** — resolve a safe document-relative asset while preserving its stable source identity (`twin://…`, `lunco://…`); URI algebra only, with no filesystem read. |
| `get(id, "Comp.field")` / `set(id, "Comp.field", v)` | reflected component read/write (vectors → `[x,y,z]`); scalar co-simulation names use the canonical `PortRegistry` surface. |
| `port(id, "name")` / `input_port(id, "name")` | read one scalar port, `()` when it is absent. `port` reads the output of that name, and the input only when there is no output; `input_port` always reads the input. A driven joint's `angle` is both: `port` gives the measured angle, `input_port` the commanded one. `read_ports(id, names)` and `read_input_ports(id, names)` follow the same rule and return one row for each name, with unit and limits. |
| `find(name)` / `world_pos(id)` | locate an entity; read its f64 active-frame array vector. Use `world_point(id)` when the value crosses a position or authoring boundary. |
| `world_pos3(id)` / `world_forward3(id)` / `world_rotation_quat(id)` | native glam `Vec3`/`Quat` pose for hot loops; use `vec3_array`/`quat_array` when producing a wire/report value. |
| `world_point(id)` / `point3(values, frame)` | read or construct an explicit frame-tagged `point3`; use `point_values`, `point_frame`, `point_delta`, `point_distance`, and `point_offset` for frame-safe position work. |
| `emit(name, value?)` | fire a `TelemetryEvent` (delivered to `on_event` on the next scenario pass); scalar, array, and map payloads keep their typed structure. |
| `notify(msg)` / `notify_kind(msg, kind)` | HUD notification (`kind`: `"info"`/`"warn"`/`"error"`), also kept in Recent Events under the `notification` source. |
| `list_entities()` | every entity (`#{id,name,type,catalog_id,input_surface,control_bound,celestial_body,pos}`) — identity comes from USD/catalog data; filter/select in-script. |

> **`set` vs `cmd`.** Use `set` to tune a reflected value. When `set`
> falls through to a scalar port it is a raw write and has no persistent hold;
> use `cmd("SetPorts", #{target: id, writes: [[name, value]]})` when wiring must
> be overridden until an explicit release; use `cmd("ReleasePort", ... )` for
> one port or `cmd("ReleaseControl", #{target: id})` to return every local
> input hold to authored wiring. Release commands do not write replacement
> values; send named `SetPorts` values for an explicit setpoint. Direct
> writes are host-authoritative and unavailable to client-targeted scripts. Use `cmd`
> for an *operation* with side effects
> beyond a field write (spawning, swapping a material, anything an observer reacts to).
> Twin scenario examples use the scenario actor identity; external one-shot
> callers include their stable `producer_id` and wait for the next fixed tick.

## 5. Making it move: navigation & sensing

The prelude turns raw verbs into rover behaviour (read the topic files for the
authoritative list; highlights in [Part II §B](#b-prelude-helpers)):

- **Drive:** `drive(rover, fwd, steer)`, `brake(rover)`, `nav_to(entity, target, speed, radius)`.
- **Sense:** `velocity3`/`velocity`/`speed`, `raycast`, `obstacle_ahead`, `ground_height`, `nearest`, `entities_in_radius`.
- **Math:** `distance`, `arrived`, `vsub`/`vlen`/`norm_squared`/`vnorm`/`vcross`, `clamp`.
- **Collisions:** `collision_pair`/`entered`/`exited` (parse `COLLISION_START`/`COLLISION_END`).

A reactive mission (avoid obstacles, run a waypoint plan, coordinate between
scripts) is all rhai — see the [examples index](#n-examples-index).

## 6. Where to go next

- **Every command** `cmd()` can fire: [`commands-reference.md`](./commands-reference.md).
- **Deeper topics** (sequencing, tools, policy hooks, vessel controllers, behavior
  trees, determinism): [Part II](#part-ii--reference).
- **Recording deterministic frames** (the offline clock, `shot_*` verbs, `frozen`,
  the `shots.rhai` sequencer): [`offline-recording.md`](./offline-recording.md).
- **Design rationale**: [`architecture/rhai-integration.md`](./architecture/rhai-integration.md).
- **rhai language**: <https://rhai.rs/book/>.

---

# Part II — Reference

## A. Full verb surface

The host exposes a minimal, generic bridge. Everything else is prelude policy.

| Verb | Returns | Purpose |
|---|---|---|
| `cmd(name, #{params})` | `#{ id, ok, data, error }` | **WRITE** — fire any `#[Command]` by name (synchronous; `data` carries command-specific result data such as a spawned gid). The full list is the [command reference](./commands-reference.md). |
| `query(name, #{params})` | value \| `()` \| error map | **READ** — call any query provider (Raycast, Nearest, GroundHeight, `CausalTrace`, …); successful data is direct, successful no-data is `()`, and failures are `#{ok:false,error}` |
| `query("ListSpawnCatalog", #{})` | map | discover the spawn catalog used to validate `SpawnEntity.entry_id`, including each asset's source and authored `origin` |
| `query("ValidateTwin", #{path: "/work/rover-twin", policy: "error"})` | operation envelope | prepare one explicit native folder or current mounted Twin; poll the returned `operation_id` and consume the report once, with the same `lint.twin` policy used by `RunLint { scope: "twin" }` |

Twin `RunLint` returns a queued Ack with its lint revision, then uses the same
bounded async source preparation on native and mounted browser Twins. Follow
that revision with `GetDiagnostics`; its scope becomes ready or failed.
Superseded or retired preparations cannot replace a newer report.
| `asset_source_relative_uri(document, relative)` | string \| error | resolve a safe document-relative asset while preserving its stable source identity; URI algebra only, with no filesystem read |
| `get(id, "Comp.field")` | value \| `()` | reflected component **read** (vectors → `[x,y,z]`, quats → `[x,y,z,w]`, structs → maps) |
| `set(id, "Comp.field", value)` | bool | host-side **tuning write** — reflected component field or canonical scalar co-simulation port; supported field types only; not replicated, undoable, or a persistent port hold; `false` on bad path/type |
| `get_setting("Res.field")` | value \| `()` | reflected **resource read** — global settings/config live in resources, not components |
| `set_setting("Res.field", value)` | bool | host-side **tuning write** to a supported reflected resource field; not replicated or undoable; `false` on bad path/type |
| `get_twin_setting("namespace.key")` | value \| `()` | read a scalar from the active Twin manifest's generic `[settings]` table |
| `twin_source_identity()` | string | stable source component for the active Twin's `twin://` URI, or an empty string when none is active |
| `twin_display_name()` | string | human-readable manifest or folder name for UI and messages; empty when no Twin is active |
| `set_twin_setting("namespace.key", value)` | bool | persist a scalar in the active Twin manifest through the generic `SetTwinSetting` command |
| `get_exposure("namespace", "property")` | value \| `()` | read one raw engine capability value; Rhai owns selection and presentation policy |
| `world_pos(id)` | `[x,y,z]` \| `()` | f64 active-frame position; independent of camera recentering and celestial ancestors |
| `world_pos3(id)` | `Vec3` \| `()` | native glam active-frame position for hot-loop calculations |
| `world_point(id)` | `point3` \| `()` | active-frame position with an explicit `frame: "active_physics"` tag |
| `point3(values, frame)` | `point3` \| `()` | construct a frame-tagged position; rejects missing or non-3D values |
| `world_forward(id)` | `[x,y,z]` \| `()` | active-frame heading |
| `world_forward3(id)` | `Vec3` \| `()` | native glam active-frame heading |
| `world_rotation_quat(id)` | `Quat` \| `()` | native glam active-frame orientation |
| `find(name)` | id (`-1` if none) | entity id by canonical `Name` |
| `name(id)` | string \| `()` | human-readable presentation label; use `QueryEntity` for the canonical USD path |
| `usd_path(id)` | string \| `()` | identity-only lookup of the entity's projected USD prim path; safe during dependency planning, while pose/state queries wait until the plan commits |
| `parent(id)` / `children(id)` | id \| `()` / `[id,…]` | hierarchy traversal |
| `owner_of(id)` | session id \| `()` | which control session owns the entity; `()` if unowned |
| `controller(id)` | string \| `()` | controlling session role, or `()` if unowned |
| `is_controlled(id)` | bool | whether any session currently owns it |
| `list_entities()` | `[#{id,name,type,catalog_id,input_surface,control_bound,celestial_body,pos}]` | every registered entity; `name` is the human-readable presentation label, `type` is the projected USD kind, not a control-component heuristic; `input_surface` is the authoritative `InputPorts` readiness bit |
| `add(id, "Comp", #{fields})` | bool | **structural** — insert/replace a reflected component (built from default + fields); needs `#[reflect(Default)]` |
| `remove(id, "Comp")` | bool | **structural** — strip a reflected component |
| `despawn(id)` | bool | **structural** — despawn an entity (+children); replicates on a host. *Spawn:* use `cmd("SpawnEntity", #{entry_id, position})` (no generic spawn — clients reconstruct from the catalog); actorless Rhai callers of raw-file scenes also pass a stable nonzero `producer_id` |
| `emit(name, value?)` | bool | fire a `TelemetryEvent` (delivered to `on_event` on the next scenario pass) |
| `intent_edge(target, intent, edge)` / `intent_pulse(target, intent)` | command result | emit one target-scoped semantic edge; the runtime publishes it as `intent.edge` with a correlation id usable by `CausalTrace` |
| `sim_tick()` / `dt()` / `elapsed_seconds()` / `utc()` | i64 / f64 / f64 / string | fixed simulation clock; `utc()` is the admitted tick as ISO 8601 UTC from the mission clock (same start time, same sequence on replay); Rhai error outside the simulation cycle |
| `execution_context()` | map | read-only owner scope, cycle, phase, selected clock sample, sequence, and event producer stamp; Twin-scoped maps omit workspace Twin identity fields, while an unclassified route has unit scope, cycle, and generation |
| `rand()` / `rand_range(lo,hi)` / `rand_int(lo,hi)` | f64 / f64 / i64 | **deterministic** RNG — seeded by entity, event producer or cycle sequence, and hook; discrete lifecycle hooks use a stable sequence-free seed |
| `param(id, key, default)` | any | read a `lunco:param:<key>` attribute from a prim (`custom float lunco:param:wmax = 1.05`); returns `default` if it is absent |
| `detach_joint(id)` | bool | release an admitted physics joint through its solver-safe lifecycle |
| `notify(msg)` / `notify_kind(msg, kind)` | () | send a HUD notification; `kind` is `"info"` / `"warn"` / `"error"`; Recent Events keeps it under the `notification` source |

Reflected world state stays native: `get`/`get_setting` build Rhai values
straight from reflect, and `set`/`set_setting` write Rhai values straight back,
with no JSON round-trip on that path. The world-bound runtime and Rhai policy
hooks also register `parse_json(text)` for authored JSON text assets; it returns
native maps, arrays, scalars, or `()` for JSON null, and reports malformed JSON
or integers outside Rhai's signed integer range as errors.

Rhai's standard scalar math (`sin`, `cos`, `exp`, `sqrt`, `atan(x, y)`, and related
functions) is already implemented with Rust `f64` operations; do not shadow it
in a prelude/tool. Native `Vec3`/`Quat` operations are registered by
`lunco-scripting` and reject non-finite values loudly at their owner.

> **`set` vs `cmd`.** Use `set`/`set_setting` for host-side tuning through the
> reflected field surface or the canonical scalar co-simulation port surface.
> This is a raw write, not a persistent hold; use
> `cmd("SetPorts", #{target: id, writes: [[name, value]]})` for a persistent
> command intent, and `cmd("ReleaseControl", #{target: id})` to release all
> local input holds without changing port values. Write any desired safe
> setpoint explicitly with `SetPorts`. External one-shot callers include their stable `producer_id` and wait
> for the next fixed tick; Simulation-clock Rhai keeps its authored pass. Direct
> writes are host-authoritative and unavailable to client-targeted scripts. Use `cmd` for
> an *operation* with side effects beyond a field write (spawning, swapping a
> material, anything an observer must react to). Settings are only reachable if
> their type is `register_type`'d with `#[reflect(Component)]` / `#[reflect(Resource)]`.

## B. Prelude helpers

The [`prelude/`](../assets/scripting/prelude) directory (one `.rhai` per topic —
`nav`, `sensing`, `control`, `tasks`, `mission`, `patrol`, `science`, `links`,
`math`, `select`, `hud`, …) is the hot-reloadable helper library on top of the
verbs — read the topic files for the full, authoritative list. Highlights:

- **Vector math:** `vsub`/`vadd`/`vlen`/`norm_squared`/`vdot`/`vcross`/`vnorm`/`vscale`/`clamp`, `distance`, `arrived`. Use native `Vec3`/`Quat` (`world_pos3`, `world_forward3`, `world_rotation_quat`) in hot loops; arrays are the explicit USD/telemetry interchange form and are lowered with `vec3_array`/`quat_array`. Every function, with an example: [Vector, rotation and celestial functions](#vector-rotation-and-celestial-functions).
- **Rotations:** `quat_from_directions` (nose along the velocity, belly toward the ground), `quat_from_axis_angle`, `quat_from_euler_xyz_deg`, `quat_inverse`, `a * b` and `qrot`. A `Quat` is `[x, y, z, w]` as an array; USD writes `orient` as `(w, x, y, z)`. See the [same reference](#rotations).
- **Cameras that follow something need no script:** author `lunco:cameraPose = "aimed"` with `lunco:cameraAim:target` on the camera (doc 21, "Camera"). The scene then keeps the target in the picture, from a fixed place, from a prim it rides, or from a place beside a moving prim, solved in the frame that draws it. Up can be the scene's, the local vertical of a body, the target's or the anchor's. Reach for `quat_from_directions` and a pose command only for a move the aim attributes cannot say.
- **Navigation:** `drive(rover, fwd, steer)`, `brake(rover)`, `steer_to`, `nav_to(entity, target, speed, radius)`.
- **Discrete controls:** `intent_edge(target, intent, edge)` and `intent_pulse(target, intent)` emit one atomic `pressed`, `released`, or `pulse` edge; handle `intent.edge` in `on_event`.
- **Causal control inspection:** `query("CausalTrace", #{target: id, correlation_id: edge.id})` joins one semantic edge to its binding, selected port owner, USD/Avian admission state, current measurements, producer origin, and optional fixed-tick admission stamp.
- **Sensing:** `velocity`/`speed`, `raycast`, `obstacle_ahead`, `ground_height`, `nearest`, `entities_in_radius`.
- **Connectivity / routing** ([`links.rhai`](../assets/scripting/prelude/links.rhai)): `links()` (the live link graph — `#{nodes, adj, edges, groups}` from `query("Links")`), `reachable(from, to)`, `link_path(from, to)`, `link_path_names(from, to)`, `can_reach(rover, station)`. The Rust kernel computes only link GEOMETRY at a tunable cadence and publishes the graph; **routing is pure rhai policy** — call it at decision time (e.g. in `on_event` on `link.los`), not every tick. Nodes are identified by **GID** — the same id `find()` returns — and every helper takes either a GID (that node) or a `lunco:link:class` string (the GROUP with that role), so `can_reach(find("…/Comms"), "earth")` means "any Earth station" while each station stays separately addressable. A class is a shared role, never an identity: three DSN complexes all author `class = "earth"`. See [doc 49](./architecture/49-connectivity-link-kernel.md).
- **Collision events:** `collision_pair`/`collision_other`/`entered`/`exited` (parse `COLLISION_START`/`COLLISION_END`).
- **Task trees (`task(me, ctx)`):** every constructor emits a node with an explicit `kind`; there is no field-presence inference. Leaves are `step`/`once`/`act_for`/`act_until_event`/`wait`/`wait_until`/`wait_for`/`wait_for_from`/`check`, and action/predicate leaves accept anonymous `|me| ...` closures or named `Fn("name")` callbacks declared as `fn name(me)`. Composites are `seq`/`par_all`/`par_race`/`sel`/`reactive_seq`/`reactive_sel`, and decorators are `repeat`/`forever`/`retry`/`invert`/`force_ok`/`force_fail`. The adapter rejects missing/unknown kinds and cross-kind fields, then compiles once onto the existing `lunco-behavior` kernel. See [`rhai-task-tree.md`](architecture/rhai-task-tree.md). The kernel emits `TASK_COMPLETE` or `TASK_FAILED`.
- **Timeline (Layer 2):** `compile_timeline`, `timeline_step`. A timeline step
  must contain exactly one explicit operation word (`move_to`,
  `move_to_entity`, `possess`, `brake`, `cmd`, `emit`, `wait`, or `wait_event`);
  common fields such as `subject`, `speed`, `radius`, `secs`, `params`, and
  `value` are validated against that operation at the command boundary.
- **Script-first authoring:** the dynamically reloadable `assembly_builder`
  tool provides semantic frame/shape construction, placement, geometry,
  retrofit-body, reference-target, and alignment plans above the
  namespaced `assembly_edit` tool, which owns
  explicit-document USD editing (`add_prim`, `transform`, `attribute`,
  `schema`, `variant`, `relationship`, `connection`, `batch`,
  `assembly_edit::attach_component`, `assembly_edit::detach_component`, and
  `assembly_edit::attach_program`) plus its `rigid_body_plan`,
  `revolute_joint_plan`, `program_input_*`, and `program_output`
  constructors. `modelica_apply` and its
  typed operation constructors remain in
  [`prelude/authoring.rhai`](../assets/scripting/prelude/authoring.rhai).
  These are policy wrappers over the existing journaled command surfaces. The
  attachment and detach helpers require an explicit edit target and exact
  component/joint/socket paths; USD remains the scene/topology authority and
  Modelica remains the equation/graph authority. Obtain document ids from
  `ListOpenDocuments` before authoring.
- **Published scenario state.** `publish_scenario_state(key, value)` publishes a detached typed snapshot from the currently executing scenario. `scenario_public_state(target_gid, key)` reads it (or `()` when absent). Simulation callers declare the actor in the relevant entity read/write sets. Publishing `()` removes the key. The owner retires all snapshots on scenario replacement, stop, host removal or scene teardown. Use it for a route plan, dialog state or another actor-owned read view; it does not persist or let readers mutate the actor.
- **Mission progress.** Objectives are live by default. To resume a mission, declare `fn mission_progress() { #{ id: "survey-v1", save: true, restore: true } }`. The independent flags control saving and restoring terminal objective states. Dwell times, event latches and callbacks always begin fresh. Progress belongs to the current user, owning Twin (when present), scene source, authored host prim and mission ID. Change the ID when objective meanings change. To save a custom phase explicitly, use `mission_checkpoint_write(id, "phase", value)`, `mission_checkpoint_read(id, "phase")` and `mission_checkpoint_clear(id, "phase")`. Reads return `()` for an absent key. The `objective:` prefix belongs to the objective driver. Mission progress never changes the USD document.
- **Selection toolkit:** `all_of_type`, `min_by`/`max_by`, `count_where`, `nearest_where`/`farthest_where`, `has_component`, `kind`.
- **Shared sessions:** `ask_host(action, value)`, `refuse_request(peer, action, reason)`, `publish_session_value(key, value)`, `session_value(key)`: a user on any computer asks, the host's program decides, everyone sees the result. See [who a script serves in a session](architecture/62-deterministic-runtime-and-async-boundaries.md).
- **View / cutscenes:** `set_camera(name)` — cut the scene viewport to a `def Camera` by name (leaf or full USD path); pairs with a timeline for cutscene camera changes. `possess(vessel)`, `notify(msg)`, `photo()` (capture from the active camera). `viewport_position(id)` — `[x, y]` where the window draws the entity, in logical pixels, or `()` while it is hidden, not in front of the camera, or not yet answered: the window answers with a later frame, so wait for the value before using it.
- **Route programs** ([`route_follow.rhai`](../assets/scenarios/route_follow.rhai)): the scene owns an ordered USD route and a sibling `LunCoProgramAPI` program. The program resolves its `inputs:subject` relationship, reads route-point poses, records only the next unvisited point in USD order, and advances an enabled route on the matching named sensor enter event. Generic `SENSOR_ENTER` / `SENSOR_EXIT` events carry sensor and moving-body identity; `TriggerZone` labels additionally provide named geofence events. Out-of-order arrivals do not mark later points. Route points are not stored on or discovered through a vessel-owned list.
- **Route presentation**: the reusable [`route_point.usda`](../assets/markers/route_point.usda) asset owns the standard translucent, unlit, shadowless visual/material and trigger geometry. Its unvisited point is green in standard `primvars:displayColor`/`primvars:displayOpacity`; the generic `route_follow` policy uses `SetSceneView` to turn a visited point gray without changing the authored document. A secondary `route.context` gesture opens the authored menu without selecting the waypoint or showing its gizmo; Select and Move are separate menu actions, and Move arms the disposable click-to-place ghost. A scenario consumes `route_point_reached` for mission policy without recreating distance checks or adding a second marker implementation.
- **Route restart and possession**: `route_follow` keeps visited USD point paths when autopilot is disabled and re-enabled, and selects the first unvisited point. `SensorOccupants` reads Avian's current touching moving bodies by stable sensor id, so only the next unvisited point can be marked from the `on_start` occupancy snapshot; simultaneous contacts cannot establish route order. Later named sensor enters mark only the next point while disabled, and an active route advances on the matching enter event. Releasing manual possession updates session authority and presentation without writing endpoint ports; the enabled route keeps its current target and continues running.
- **Science instruments** ([`science.rhai`](../assets/scripting/prelude/science.rhai)): `photo_from(vessel)` captures from a vessel's mounted camera through the typed `CaptureFromCamera` command. Tool actions are generic task/program data; the engine dispatches only registered executable tools.
- **Tutorial HUD** ([`hud.rhai`](../assets/scripting/prelude/hud.rhai)): `hint(msg)`/`clear_hint()` (sticky instruction), `objectives_hud(list)` (or just declare a `mission(me, ctx)` — it auto-publishes), `guided_hud_actions(tool, hook, actions)`/`clear_guided_hud_actions()` (persistent semantic buttons dispatched through a typed Rhai tool hook), `guided_hud_signals(list)`/`clear_guided_hud_signals()` (small charts and gauges of recorded signals with a threshold line), `spotlight(anchor, caption)`/`clear_spotlight()` (dim + ring a workbench widget by `HelpAnchors` key), `focus_panel(id)` (open a singleton workbench panel on interactive hosts; unattended gates omit this presentation command), and `coach_step(steps, i)` (a guided coach-mark tour step; advance the cursor in `on_event`). This is how tutorials are authored — a tutorial is just a scenario. See [`tutorials/README.md`](../assets/tutorials/README.md).

`coach` only presents a step. Tutorial progression is authored in the lesson's
`on_event`, where it matches raw public event names (`cmd:<Name>`, `key:<Name>`,
and authored simulation events). The value of a `cmd:<Name>` event is a
map: `command` is the name, and `peer` is there only when a user on another
computer sent it, holding that user's session. A lesson or panel that follows its
own user ignores events with a `peer`. Keep lesson-specific runtime checks in Rhai
observers under `assets/scenarios/tests/`; run them through the production
`luncosim test` command so changing a tutorial script does not require
rebuilding Rust.

Add helpers freely — the prelude is loaded **from disk at startup** on native
(`assets/scripting/prelude/*.rhai`): edit a helper, restart the app, no rebuild.
The compiled-in copy is used when the editable directory is absent and is the
source of truth on wasm, so a rebuild still refreshes it for installed/web
builds. Once a native disk source set is selected, a parse error is reported
and the app does not silently run stale embedded helpers.

### Vector, rotation and celestial functions

These are native functions, available in every script without an import. Numbers
are floats: write `2.0`, not `2`. The scene's axes are `+X` east, `+Y` up and
`-Z` north; an entity's forward is its `-Z`.

A `Vec3` or `Quat` stays native through a calculation. The functions marked
"array too" also take `[x, y, z]` (and `qrot` takes `[x, y, z, w]`); with an
array argument a vector result is an array, and an argument that is `()` or
malformed gives `()`. A native call with a value that has no answer, such as
`vnorm` of a zero `Vec3`, is a script error.

#### Vectors

| Function | Returns | Example |
|---|---|---|
| `vec3(x, y, z)` | `Vec3` | `let p = vec3(1.0, 2.0, 3.0);` |
| `v.x`, `v.y`, `v.z` | float | `p.y` is `2.0`; read-only |
| `vec3_from(value)` | `Vec3` | `vec3_from([1.0, 2.0, 3.0])`; also takes a `Vec3` |
| `vec3_array(v)` | `[x, y, z]` | `vec3_array(p)` is `[1.0, 2.0, 3.0]` |
| `vec3_zero()` | `Vec3` | `let sum = vec3_zero();` |
| `vec3_is_finite(value)` | bool | `vec3_is_finite([1.0, 2.0])` is `false` |
| `vec3_is_valid(value)` | bool | `vec3_is_valid(vec3_zero())` is `false`: it has no direction |
| `vec3_is_native(value)` | bool | `vec3_is_native([1.0, 2.0, 3.0])` is `false` |
| `a + b`, `a - b`, `v * k`, `k * v` | `Vec3` | `p + vec3(0.0, 1.0, 0.0) * 2.0`; native only |
| `vadd(a, b)` | vector | `vadd(p, vec3(1.0, 0.0, 0.0))`; array too |
| `vsub(a, b)` | vector | `vsub(target, eye)` points from `eye` to `target`; array too |
| `vscale(v, factor)` | vector | `vscale(p, 2.0)`; array too |
| `vdot(a, b)` | float | `vdot(velocity, forward)` is the speed along `forward`; array too |
| `vcross(a, b)` | vector | `vcross(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0))` is `+Z`; array too |
| `vlen(v)` | float | `vlen(vec3(3.0, 4.0, 0.0))` is `5.0`; array too |
| `norm_squared(v)` | float | `norm_squared(vec3(3.0, 4.0, 0.0))` is `25.0`; array too |
| `vnorm(v)` | vector | `vnorm(vsub(target, eye))` is a unit direction; array too, where a zero array stays zero |
| `vcomponent(v, index)` | float | `vcomponent(p, 2)` is `3.0`; the index is an integer; array too |
| `vcosine(a, b)` | float | `vcosine(up, sun)`, for vectors of any length but zero; array too |
| `vangle_rad(a, b)` | float | `vangle_rad(up, sun)`, unsigned radians, any length but zero; array too |
| `angle_deg(a, b)` | float \| `()` | `angle_deg(world_forward3(me), vnorm(to_target))`, unsigned degrees between unit directions; array too |
| `yaw_delta_deg(before, after)` | float \| `()` | `yaw_delta_deg(this.heading, world_forward3(me))`, signed degrees of one step's turn, positive to the right; array too |
| `clamp(x, low, high)` | float | `clamp(1.4, -1.0, 1.0)` is `1.0` |

`Vec2` has the same form with two components: `vec2(x, y)`, `.x`, `.y`,
`vec2_from([x, y])`, `vec2_array(v)`, `vec2_zero()`, `vec2_is_finite(v)`,
`vec2_is_native(value)`, the operators `a + b`, `a - b`, `v * k`, and
`v2add(a, b)`, `v2sub(a, b)`, `v2scale(v, factor)`, `v2dot(a, b)`, `v2len(v)`,
`v2norm(v)`. For example `v2len(vec2(3.0, 4.0))` is `5.0`.

#### Rotations

The component order is always `x, y, z, w`. USD writes `orient` as
`(w, x, y, z)`: reorder it before `quat_from`. A `Quat` is normalised when it is
made. An entity's `Quat` takes its own axes to the scene's.

| Function | Returns | Example |
|---|---|---|
| `quat(x, y, z, w)` | `Quat` | `quat(0.0, 0.0, 0.0, 1.0)` changes nothing |
| `q.x`, `q.y`, `q.z`, `q.w` | float | `quat_identity().w` is `1.0`; read-only |
| `quat_from(value)` | `Quat` | `quat_from([0.0, 0.0, 0.0, 1.0])`; also takes a `Quat` |
| `quat_array(q)` | `[x, y, z, w]` | `quat_array(quat_identity())` is `[0.0, 0.0, 0.0, 1.0]` |
| `quat_identity()` | `Quat` | `let q = quat_identity();` |
| `quat_is_finite(q)` | bool | `quat_is_finite(world_rotation_quat(me))`; takes a `Quat` only |
| `quat_is_valid(value)` | bool | `quat_is_valid([0.0, 0.0, 0.0, 1.0])` is `false`: true only for a native, finite, non-zero `Quat` |
| `quat_from_axis_angle(axis, radians)` | `Quat` | `quat_from_axis_angle(vec3(0.0, 1.0, 0.0), PI() / 2.0)` turns `-Z` to `-X` (right-handed) |
| `quat_from_euler_xyz_deg(v)` | `Quat` | `quat_from_euler_xyz_deg(vec3(0.0, 90.0, 0.0))`, degrees as in USD `rotateXYZ`: X first, then Y, then Z |
| `quat_to_euler_xyz_deg(q)` | `Vec3` | `quat_to_euler_xyz_deg(world_rotation_quat(me)).y`, degrees |
| `quat_from_directions(axis, onto, second_axis, second_onto)` | `Quat` | `quat_from_directions(vec3(0.0, 1.0, 0.0), velocity, vec3(0.0, 0.0, 1.0), to_ground)`: the body's `+Y` exactly along `velocity`, its `+Z` as near to `to_ground` as that allows; parallel or zero directions are an error |
| `quat_inverse(q)` | `Quat` | `qrot(quat_inverse(q), v)` takes a scene direction into the body's axes |
| `a * b` | `Quat` | `turn * q` applies `q`, then `turn`; native only |
| `qrot(q, v)` | vector | `qrot(world_rotation_quat(me), vec3(0.0, 1.0, 0.0))` is the body's up in the scene; array too |

#### Transforms and named frames

| Function | Returns | Example |
|---|---|---|
| `transform(translation, rotation, scale)` | `Transform` | `let t = transform(vec3(5.0, 0.0, 0.0), quat_identity(), vec3(1.0, 1.0, 1.0));`, with getters `.translation`, `.rotation`, `.scale` |
| `transform_identity()` | `Transform` | `let t = transform_identity();` |
| `transform_is_finite(value)` | bool | `transform_is_finite(t)` |
| `transform_compose(parent, local)` | `Transform` | `transform_compose(rover, mast)` is the mast in the rover's parent frame |
| `transform_apply_point(transform, point)` | `Vec3` | `transform_apply_point(t, vec3(1.0, 0.0, 0.0))` is `(6, 0, 0)`: scale, rotate, then translate |
| `coordinate_transform(source, target, transform)` | `CoordinateTransform` | `let m = coordinate_transform("pad", "site", t);`, rigid only, with getters `.source_frame`, `.target_frame` |
| `framed_position(frame, position)` | `FramedPosition` | `let p = framed_position("pad", vec3(1.0, 0.0, 0.0));`, with getters `.frame`, `.position` |
| `framed_pose(frame, transform)` | `FramedPose` | `framed_pose("pad", t)`, with getters `.frame`, `.pose` |
| `transform_position_between_frames(m, p)` | `FramedPosition` | `transform_position_between_frames(m, p).frame` is `"site"`; another source frame is an error |
| `transform_pose_between_frames(m, pose)` | `FramedPose` | `transform_pose_between_frames(m, framed_pose("pad", t))` |
| `compose_coordinate_transforms(first, next)` | `CoordinateTransform` | `compose_coordinate_transforms(pad_to_site, site_to_body)` goes from pad to body |
| `inverse_coordinate_transform(m)` | `CoordinateTransform` | `inverse_coordinate_transform(m)` goes from site to pad |

#### Celestial bodies, sites and geodesy

A point is `#{ lat, lon, height }` or `[lat, lon]` / `[lat, lon, height]`:
latitude first, degrees, east positive, height in metres and `0` when omitted. A
site position is `[x, y, z]` metres in the scene (east, up, minus north). A
body-fixed position is `[x, y, z]` metres from the body's centre, with `+Y`
the north pole and `+X` at latitude 0, longitude 0.

| Function | Returns | Example |
|---|---|---|
| `celestial_bodies()` | array of maps | `celestial_bodies().map(\|body\| body.name)` |
| `celestial_body(id)` / `celestial_body(name)` | map \| `()` | `celestial_body("Moon").radius_m`, the same body as `celestial_body(301)`; fields `id`, `name`, `radius_m`, `gm`, `soi_radius_m`, `parent_id`, `spins` |
| `site_frame()` | map \| `()` | `site_frame().lat`; fields `body_id`, `body`, `radius_m`, `lat`, `lon`, `height`; `()` unless the scene has exactly one `SiteAnchor` on a known body |
| `site_position(point)` | `[x, y, z]` \| `()` | `site_position([-89.5, 220.0, 0.0])` |
| `site_positions(points)` | array | `site_positions([[-89.5, 220.0], [-89.4, 221.0]])`; an invalid point is an error with its index |
| `site_geolocation(position)` | map \| `()` | `site_geolocation([100.0, 0.0, 0.0]).lon`, 100 m east of the site's origin |
| `site_geolocations(positions)` | array | `site_geolocations([[0.0, 0.0, 0.0], [100.0, 0.0, 0.0]])` |
| `query("GroundAtGeolocation", #{lat, lon})` | map | `query("GroundAtGeolocation", #{lat: 45.25, lon: 20.4}).position`, the point on the DEM ground at that place; fields `found`, `position`, `height`, `normal`, `slope`, `entity` |
| `geolocation(id)` | map \| `()` | `geolocation(me).lat`, where an entity is on the body |
| `geodetic_to_body_fixed(point, radius_m)` | `[x, y, z]` | `geodetic_to_body_fixed([90.0, 0.0], 1737400.0)` is the north pole, `y = 1737400` |
| `body_fixed_to_geodetic(position, radius_m)` | map | `body_fixed_to_geodetic([1738400.0, 0.0, 0.0], 1737400.0).height` is `1000.0` |
| `great_circle_distance(a, b, radius_m)` | metres | `great_circle_distance([0.0, 0.0], [0.0, 1.0], 1737400.0)` is about `30323`; heights are ignored |
| `wrap_lon(degrees)` | degrees | `wrap_lon(350.0)` is `-10.0`: a longitude in (-180, 180] |

`site_position` places a point at the height you give it. `GroundAtGeolocation`
finds the ground: `position` lies on the surface that `TerrainHeight` reports, and
`height` is its site-frame height, not a height above the body's sphere. It
answers `#{ found: false }` where no DEM covers the place, and an error value
(`ok: false`) for an invalid latitude or a scene without a site frame. Declare
`GroundAtGeolocation` in `query_reads`.

A prim that belongs to the scene needs no script: author `LunCoAnchorAPI` with
`lunco:anchor:lat`, `lunco:anchor:lon` and
`token lunco:anchor:heightReference = "terrain"`, and it
[stands on that ground](architecture/57-dem-georeferencing.md#standing-a-prim-on-the-map).

To follow or frame a body or a vehicle with a camera, author an aimed camera
(doc 21, [Cameras](./architecture/21-domain-usd.md#cameras)) instead of computing
its pose with these functions.

## C. Scenario parameters

Reuse one source across entities/missions by passing one natural typed object.
The object belongs to the attached program instance and arrives as the explicit
`ctx` argument; there is no global `params` variable:

```jsonc
RunScenario { target: <gid>, source: "...", params: #{ speed: 1.5 } }
```
```rhai
fn task(me, ctx) {
    let speed = if ctx.speed == () { 0.6 } else { ctx.speed };
    forever(once(|m| drive(m, speed, 0.0)))
}
```

Omitting `params` means `{}`. Rhai owns defaults for individual keys, so a
scenario can choose the right default for its policy. The command boundary
rejects a scalar, array, `null`, non-finite number, or value outside the shared
telemetry range; Rust only validates and transfers the typed map once per
program instance. `param(id, key, default)` remains the separate USD-authored
attribute helper and does not read launch parameters.

## D. Sequencing (missions)

Two script-first layers, both pure rhai (no engine rebuild):

- **Layer 1 — task tree** ([`sequence.rhai`](../assets/scripting/examples/sequence.rhai)): build a step tree with `step`/`once`/`wait`/`wait_until`/`wait_for`; return it from `task(me, ctx)`. The native kernel feeds events and owns the cursor.
- **Layer 2 — declarative timeline** ([`timeline.rhai`](../assets/scripting/examples/timeline.rhai)): a mission as **pure data**. Each step has exactly one operation word (`move_to`, `move_to_entity`, `possess`, `brake`, `cmd`, `emit`, `wait`, or `wait_event`) and only that operation's fields; `compile_timeline` lowers it onto a task tree. Because it's data, a timeline is serialisable — run one inline with `RunTimeline`, or store it (see [§I](#i-persistence)).

Progress is observable on the telemetry bus: `TASK_COMPLETE` or `TASK_FAILED`
for the native task root, plus the mission/objective events emitted by your task
leaves and `mission(me, ctx)` declaration.

## E. Tools (shared libraries)

A **tool library** is a named bundle of reusable policy, callable as
`libname::fn(...)` from any hook. A library may also lazily import another
registered tool with ordinary Rhai syntax (`import "other_tool" as other_tool`);
the tool resolver uses the registry and does not read dependency files. A Twin
tool may import an engine tool this way; a name that no tool provides keeps the
importing tool from loading.
That namespace call does not declare an asset dependency. A scenario that needs
a source-defined tool before its first lifecycle hook should import the explicit
`lunco://` asset URI; see [Rhai asset dependencies](architecture/56-asset-resolution-and-cache.md#rhai-imports-use-the-shared-asset-identity).

- Author one: drop a `.rhai` in [`assets/scripting/tools/`](../assets/scripting/tools), or `RegisterToolLibrary { name, source }` at runtime (hot-reloadable).
- Examples: [`assets.rhai`](../assets/scripting/tools/assets.rhai) (manifest-scoped dataset download and bake orchestration), [`assembly_builder.rhai`](../assets/scripting/tools/assembly_builder.rhai) (generic frame/shape construction, placement, alignment, composed collision-clearance, geometry, parameter, retrofit, and socket mating plans), [`assembly_edit.rhai`](../assets/scripting/tools/assembly_edit.rhai) (explicit USD assembly sessions), [`assembly_ui.rhai`](../assets/scripting/tools/assembly_ui.rhai) (Editor presentation workflows), [`editor_workflow.rhai`](../assets/scripting/tools/editor_workflow.rhai) (explicit inspect/projection/lint checkpoints and opt-in authored autosave), [`modelica_editor.rhai`](../assets/scripting/tools/modelica_editor.rhai) (generation-checked AST/diagram/text batches and compile checkpoints), [`sysml_editor.rhai`](../assets/scripting/tools/sysml_editor.rhai) (source-range edits and semantic checkpoints), [`rhai_editor.rhai`](../assets/scripting/tools/rhai_editor.rhai) (generation-checked script source edits and compile checkpoints), [`authoring_session.rhai`](../assets/scripting/tools/authoring_session.rhai) (cross-domain capability discovery, dry plan, grouped apply, checkpoint, undo, and redo), [`physics_acceptance.rhai`](../assets/scripting/tools/physics_acceptance.rhai) (generic contact, motion, settling, joint, vehicle-handling, and runtime-evidence checks), [`formation.rhai`](../assets/scripting/tools/formation.rhai) (formation flying), [`survey.rhai`](../assets/scripting/tools/survey.rhai) (lawnmower survey pattern).
- Discover: `ListToolLibraries`, `GetToolLibrary { name }`; each result includes
  the winning `standard`, `core`, `application`, or `twin:<id>` scope.
- The engine asset manifest supplies source inventory and the authored
  `scripting.source.classify` hook decides which sources are tools or prelude.
  Source admission tracks both the effective policy revision and whether that
  hook is installed. A Twin policy handoff that temporarily removes the hook
  retires its tools; restoring the hook re-admits them before script execution.
- **Persistence:** registered libraries are mirrored to `<twin>/tools/*.rhai`. On Twin mount, `twin.lifecycle` selects indexed tool files and requests their loading through typed commands.

The shared `assets` library reads declarations through `ListDatasets`.
`assets::request(id)` downloads a declared source,
`assets::bake(id)` sends `ProcessDataset { id }` to run its authored
`Assets.toml` pipeline without another download, and
`assets::bake_scope(scope)` queues all idle processing declarations in one
scope. The native worker owns source resolution, cancellation, bake keys, and
atomic publication; query `ListDatasets` to read each operation's live state.
Scope selectors use `DatasetScope::id()`: `engine` or `twin:<source_identity>`,
matching the query's returned `scope` field. UUID-backed Twins use
`uuid-<simple-uuid>`. Unknown scopes reject explicitly. Use
`assets::request_recommended(scope)` for idle recommendations; active and
installed entries are excluded, and an empty request selection reports an error.

### One editing contract across formats

Use `authoring_session::capabilities(domain)` to discover the common editing
verbs, then `inspect` → `plan` → `apply` → `checkpoint`. The `plan` call is
pure and returns the affected operation kinds, count, label and parent
generation. `apply` sends one reviewed group to the format owner; it never
chooses an active tab or writes a source file directly. `checkpoint` reads the
owner's current generation and diagnostics, and `undo`/`redo` use the same
explicit document id.

```rhai
let state = authoring_session::inspect("sysml", sysml_doc);
let dry = authoring_session::plan("sysml", ops, "update contract", state.generation);
let applied = authoring_session::apply(
    "sysml", sysml_doc, ops, dry.label, dry.parent_generation);
let checked = authoring_session::checkpoint("sysml", sysml_doc);
```

The domain adapters intentionally differ only in their format semantics:
`assembly_edit` sends OpenUSD typed operations/proposals and waits for
projection readiness; `modelica_editor` uses AST/diagram/text operations and
the compiler state; `sysml_editor` edits UTF-8 source ranges and reads the
semantic requirement snapshot; `rhai_editor` uses the same contract for
source-backed Rhai tools and scenarios. Shader source remains renderer-owned
until it receives a document adapter. See the [unified authoring tooling review](reviews/authoring-tooling-review.md)
for the Editor UX and the remaining infrastructure gaps.

### Explicit USD assembly editing

Use `assembly_edit` for agent and editor automation over an open USD document.
It is a thin policy library over the existing typed USD command/query surface;
it does not parse USDA, maintain a second document/session, or write ECS state.
For a collaborative human-and-agent asset edit, follow the
[interactive headful Assembly Editor runbook](../skills/edit-usd-assembly/SKILL.md):
keep the production window visible, apply one coherent typed change at a time,
inspect a screenshot, and get user feedback before the next material edit or
save. The commands below remain the same; the runbook defines the required
interactive operating mode.
Create a new assembly with `assembly_edit::new_document()`, fork an existing
document with `assembly_edit::fork_document(source, name)`, or open a source
with `assembly_edit::open(path)`. These commands acknowledge the normal
asynchronous document lifecycle; discover the resulting explicit `DocumentId`
through `ListOpenDocuments`. Persist or end the session with
`save_document`, `save_as_document`, `close_document`, and `discard_document`;
they route through the same lifecycle commands as the human Editor. All
authored edits require the document, `@root@` or `@runtime@` layer, and the USD
path explicitly:

For repeated edit automation, `editor_workflow::after_edit(doc)` is an explicit
checkpoint helper. Call it after one reviewed apply/commit; it inspects the
document, waits for the current projection, runs document-scoped USD lint, and
returns a structured retryable result while projection is pending. It does not
run in `on_tick` in production and it never saves a stale projection. Authored
autosave is disabled when the Twin omits `usd.editor_autosave` and remains
disabled when the setting is `false`; only an explicit Twin value of `true`
allows the helper to call `SaveDocument`. Runtime overlay persistence is a
separate setting and file path. With the default policy, call
`assembly_edit::save_document(doc)` only after the human or agent approves the
visible result.

Component edits are live by default. The document that owns a component is
updated first; loaded assembly stages that reference its `twin://` layer are
then refreshed automatically in place, with their existing camera and view
state retained. This is dependency-scoped and does not flatten or duplicate
the component. A Twin can override that local presentation policy with the
generic hook registry:

For a deterministic audit, query `InspectUsdViewport` before and after the
edit. Its `stage_asset_path` and sorted `recipe_layers` show the exact layer
closure used by each preview. A file opened from a registered Twin keeps its
stable `twin://` source URI. The asset owner retains the exact mount lease for
the preview; only a file outside a registered Twin receives a synthetic
viewport source identity. This prevents a component preview from silently
becoming a different asset identity than the assembly it is meant to update.

```rhai
bind_policy("usd.component_refresh", "decide_refresh", #"
    fn decide_refresh(facts) {
        // Return #{ action: "propagate" }, "defer", or "reject".
        #{ action: "propagate" }
    }
"#);
```

The hook runs once per dependent stage. A malformed or failing hook is reported
and that dependent remains on its previous projection; unregistering it returns
to automatic propagation. This hook does not change save policy: persistence is
still explicit unless the Twin opts into authored autosave.

```rhai
let checked = editor_workflow::after_edit(doc);
if checked.stage == "projection" {
    // Wait for the projection event, then call the helper again.
} else if checked.ok == true && checked.save_required == true {
    assembly_edit::save_document(doc); // explicit save, default policy
}
```

For a read-only audit of a known visible edit, use
`editor_workflow::checkpoint(doc, expected_generation, affected_paths,
preview_id, view_id)`. It verifies the exact projected generation, focused
view handle, composed path readback, document lint, and a final generation
recheck without saving or changing the camera. Screenshot capture and the
Twin's declared component test are still separate operations; do not call this
checkpoint alone a visual or mission PASS.

### Generic physics acceptance evidence

Use `physics_acceptance` in authored scene tests when a result needs more than
one scalar telemetry value. `sample(entity)` captures the existing world pose,
velocity, contact, and joint-drive surfaces; `contact_acceptance`,
`joint_distance_acceptance`, `motion_acceptance`, and `settling_acceptance`
apply thresholds supplied by the fixture. `system_evidence()` and
`system_acceptance()` preserve readiness, binding, and runtime-diagnostic
evidence in the same verdict. These helpers read the production surfaces and
do not change solver policy, add per-tick control, or encode a vehicle name.

Before editing what is visible, read `InspectUsdViewport` with
`this.window_query` and use
`CaptureScreenshot` with the image viewer. Correlate the returned preview/view
handles with `ListOpenDocuments`; tab titles and filesystem names are not
document identity.

A script runs in the simulation, so `cmd()` of a window command answers
`pending`: test refusal with `cmd_refused(result)`, or use
`this.window_command` to wait for the outcome. A test that waits for the window
bounds the wait with `this.window_overdue(limit)`, which counts the window's
answers; simulation seconds pass faster than real time in the editor gate.

```rhai
let doc = 3;
let before = assembly_edit::describe(doc);
let generation = before.generation;
let changed = assembly_edit::transform(
    doc, "@root@", "/Rover",
    [1.0, 0.0, 0.0], (), (), generation,
);
let metadata = assembly_edit::prim_kind(
    doc, "@root@", "/Rover", "assembly", changed.data.generation,
);
let defaulted = assembly_edit::default_prim(
    doc, "/Rover", metadata.data.generation,
);
```

Use `assembly_edit::references` to edit an existing prim's USD reference list
without flattening it. Entries are `#{ asset_path: "lunco://…" or
"twin://…", prim_path: () }`;
`Prepend`, `Append`, `Add`, and `Delete` retain weaker-layer arcs, while
`Explicit` replaces the selected layer's list and an empty list clears it.
`InspectUsdDocument` exposes `prim.references.authored` and
`prim.references.composed`; resolve the target before submitting so a
composed-only prim fails as read-only.

Use `assembly_edit::default_prim(doc, path, parent_gen)` to set
the root layer's `defaultPrim`; it accepts `/Rover` or `Rover` and takes `()` as
`path` to clear the root selection. Runtime/view defaultPrim requests are rejected. Use
`assembly_edit::prim_kind(doc, edit_target, path, kind, parent_gen)` for the
standard USD prim `kind` token, such as `component`, `assembly`, or `group`;
pass `()` as `kind` to clear that layer's opinion. Both helpers use the typed
`SetDefaultPrim`/`SetPrimKind` operations and trigger a composed projection
resync. `InspectUsdDocument` returns stage metadata at `metadata.defaultPrim`
and prim metadata at `prim.metadata.kind`; each contains `authored.root`,
`authored.runtime`, `composed`, and, when mounted, `canonical_stage` entries
with `present`, `value`, and `source` fields.

`propose` submits a complete typed plan for review without changing the
document. Use `review_session` to inspect its state, `review_proposal` to mute,
unmute, or reject it, and `commit_proposal` to enter the accepted plan as one
ordinary journal/undo change set. The commit rechecks the generation, layer
revision, document origin, external-file watermark, scope, and typed
operations; stale work is reported as a conflict and is not rebased.

Pass `()` for a missing causal predecessor. A generation from `InspectUsdDocument`,
`SyncUsdDocument`, or a command acknowledgement rejects stale writes before any
operation or journal entry is applied. `transform` batches translation and
rotation into one undo unit; `batch` accepts the existing reflected `UsdOp`
variants. `assembly_edit::attach_component` and
`assembly_edit::detach_component` use the existing mount, socket, joint, and
topology validators. `assembly_edit::attach_program(doc,
spec)` passes the complete source, port, connection, and realtime-safety
contract to the typed `AttachProgram` command; build its port maps with the
namespaced `assembly_edit::program_input_connection`,
`assembly_edit::program_input_default`, and `assembly_edit::program_output`
helpers. For a new moving part, `assembly_edit::rigid_body_plan` returns the
explicit body schema, mass, centre-of-mass, and diagonal-inertia operations;
`assembly_edit::revolute_joint_plan` returns a fully framed, bounded joint
with explicit body relationships, axis, degree limits, and collision policy;
`assembly_edit::fixed_joint_plan` returns the equivalent two-frame plan for a
standard fixed joint. Append each plan's `.ops` to one reviewed
`propose`/`batch` change set, then
add the part's shape, collision API, and transform explicitly. Use
`undo`/`redo` on the same explicit document. `keyframe` and `remove_keyframe`
author or remove one USD time sample
through the same journaled operations used by the Editor Inspector; `time` is
a USD time code and `value` is the literal for its explicit `type_name`.
Playback and scrubbing remain the shared `ControlAnimation` transport in the
Environment panel. There is no assembly-specific runtime setter or second
animation clock.

### Semantic assembly construction

Use the dynamically loaded `assembly_builder` library when authoring a model
from parts. It expresses intent above individual USD operations and returns a
typed plan for the same reviewed `assembly_edit::propose`/`batch` boundary:

```rhai
let part = assembly_builder::movable_cube_plan(
    "@root@", "/Assembly", "Panel", 2.0,
    [0.0, 0.0, 0.0], [0.5, 0.75, 0.5],
    1.0, [1.0, 0.0, 0.0], (), [1.0, 0.2, 0.8], true,
);
let proposal = assembly_edit::propose(
    doc, #{ Assembly: () }, "Create panel", part.ops, generation,
);
```

For a reusable parametric component, bundle its geometry and interfaces before
building the reviewed plan. Geometry roles are explicit: `render` controls
visual realization, `collision` controls the standard collision API, and
`material` names an already-authored/composed USD material target.

```rhai
let bundle = #{
    units: "m",
    dimensions: [1.2, 0.8, 0.05],
    geometry: [
        #{ name: "Panel", kind: "Cube", size: 1.0,
           render: true, collision: true,
           material: "/Assembly/Looks/Panel" },
        #{ name: "Drive", kind: "Cylinder", radius: 0.08,
           height: 0.3, axis: "Z", render: true, collision: false },
    ],
    mass: #{ value: 2.0, center_of_mass: [0.0, 0.0, 0.0],
             diagonal_inertia: [0.2, 0.3, 0.4] },
    frames: [
        #{ name: "Mount", role: "attachment", mount_kind: "panel" },
        #{ name: "DriveEnd", role: "actuator" },
    ],
    actuators: [
        #{ name: "deployment", direction: "input", unit: "rad",
           frame: "DriveEnd", default_value: 0.0, limits: [0.0, 1.57] },
    ],
    deployment: #{ state: "stowed", units: "rad", limits: [0.0, 1.57] },
};
let facts = assembly_builder::component_bundle_facts(bundle);
let plan = assembly_builder::component_bundle_plan(
    "@root@", "/Assembly", "Panel", bundle,
);
let proposal = assembly_edit::propose(
    doc, #{ Assembly: () }, "Create panel", plan.ops, generation,
);
```

`component_bundle_facts` is the validation boundary; use its normalized
`contract` for requirement reports. `component_bundle_plan` emits the root,
standard geometry, collision/material bindings, frames, mass facts, and
namespaced actuator properties as one typed plan. Units are currently SI
metres, geometry dimensions must be positive, and attachment/actuator frame
names must be unique. The plan does not guess a body or joint and does not
create a material, so add an explicit reviewed joint/mount plan and author the
material target separately when those contracts are required.

### Native f64 spatial values and parametric profile geometry

The production Rhai engine exposes the same Bevy/glam `DVec2`, `DVec3`,
`DQuat`, and `DTransform` values used by the core, named `Vec2`, `Vec3`,
`Quat`, and `Transform`. Values remain `f64` through SysML projection and
geometry calculations; conversion to the USD schema's narrower point types
belongs only at the USD authoring boundary. Native vectors support typed
arithmetic, finite checks, and direct component access.

`Bounds3` and `OrientedBounds3` provide f64 extents and pose-aware separating
axis checks. `extrude_profile(points, length, plane)` consumes native `Vec2`
values and returns a native `ProfileMesh` with points, face counts/indices,
and one outward face-varying normal per face corner. The current kernel
supports a simple strictly-convex profile and produces a closed prism; it is
not a general BREP system and does not provide Boolean, fillet, or arbitrary
concave-polygon operations.

For a composed `UsdGeomMesh`, keep vertex and topology data as numeric Rhai
arrays until the USD authoring boundary. Use
`assembly_builder::mesh_points_update_plan(edit_target, path, points)` to
replace only control points while retaining existing topology, or
`assembly_builder::mesh_geometry_update_plan(edit_target, path, points,
face_counts, face_indices)` to update all three standard mesh arrays together.
Both return ordinary `SetAttribute` operations for the normal
`assembly_edit::batch` or proposal/review flow, preserve material and physics
metadata, and serialize values only into the canonical USD attribute literal.

The generic `assembly_audit::oriented_box_clearance` helper accepts caller-
supplied centers, dimensions, rotations, and policy clearance. It returns a
structured SAT axis and signed projection margin. The margin is a conservative
clearance bound for these oriented boxes, not an exact closest-point distance;
it must not be mistaken for measured arbitrary-mesh interference.

Run the native geometry contract in the production Rhai runtime with
`scripts/api/run_rhai_test.sh <port> assets/scripting/tests/test_spatial_geometry.rhai`.
This keeps the engine surface, registrations, and authored test in one path
without embedding Twin assets in Rust tests.

`place_plan` handles local translation, Euler XYZ rotation, and scale;
`frame_plan` handles a validated empty Xform frame;
`cube_plan` and `cylinder_shape_plan` handle standard geometry and explicit
collision APIs;
`hinge_plan` handles a fully framed revolute joint; and the alignment plans
use explicit queried prim/shape paths. Center alignment requires one authored
parent. Cube-edge alignment additionally requires axis-aligned cube extents,
explicit edge signs, and a non-negative gap. Unsupported or ambiguous input is
returned as a failed plan before any document mutation. A completed body
contract or standard joint identity is not promoted twice; use an explicit
attribute/transform update plan for an already-authored identity. The
implementation is
ordinary `.rhai` under `assets/scripting/tools/`, so it can be replaced or
registered at runtime without adding a Rust command or a second USD writer.

For reusable referenced models, `referenced_instance_plan` authors one
explicit identity, asset URI, parent, and local placement using the source
layer's `defaultPrim`. `referenced_instance_targeted_plan` accepts an explicit
absolute source prim when the composition asset requires that identity.
Package (`lunco://`) and Twin-local (`twin://`) asset identities use the same
typed path.
First-use reference loading and variant reconfiguration are separate reviewed
plans: wait until the composed instance children are queryable, then use
`select_variants_plan`. Parameter edits use `parameter_plan`, which returns
typed `SetAttribute` operations for the same `ApplyUsdOps`/proposal boundary
used by the Editor. The core tool has no model-specific paths; a Twin-local
recipe supplies those paths and facts.

For a generic Inspector or AI editing loop, first call
`editable_property_catalog(doc, path, edit_target, requested)`. Give it an
explicit field array for a focused view, or `()` to discover supported
standard `UsdGeom`, `UsdPhysics`, `UsdShade`, `kind`, variant, and
`inputs:`/`outputs:` properties. The result includes each field's owner,
type, units, composed value, USDA literal, edit scope, source path, and
`editable`/read-only status. Unknown names, including guessed `lunco:` fields,
are rejected. Structural `xformOpOrder` and derived `extent` are reported but
not editable.

Turn an edit list into a dry plan with
`editable_property_patch_plan(doc, edit_target, path, edits, parent_gen)`:

```rhai
let catalog = assembly_builder::editable_property_catalog(
    doc, "/Rover/Panel", "@root@", (),
);
let plan = assembly_builder::editable_property_patch_plan(
    doc, "@root@", "/Rover/Panel",
    [#{ name: "xformOp:translate", value: [2.0, 0.0, 0.0] },
     #{ name: "inputs:surface_area", type_name: "float", value: 3.5 }],
    catalog.generation,
);
let proposal = assembly_edit::propose(
    doc, #{ Rover: () }, "Edit panel properties", plan.ops, plan.parent_generation,
);
```

The patch planner preserves true no-op edits, validates exact types and target
scope, and returns typed `SetTranslate`/`SetAttribute`/relationship/kind/
variant operations without writing source. Review the proposal before commit;
do not bypass the document journal with a raw USDA rewrite.

For a whole reusable component, use the generic `component_editor` facade. It
is a Rhai tool library, so its dependencies are loaded through ordinary Rhai
imports rather than a Rust registry. `selected_update_context(selection, ())`
reads the exact selected component, generation, topology, and schema-owned
property catalog. A Twin or model package supplies the explicit component
bundle recipe; USD has no standard parametric-recipe schema and the editor
must not infer one from child names or materials:

```rhai
let selection = this.window_query("selection", "InspectUsdSelection", #{});
if selection == () { return; }
let context = component_editor::selected_update_context(selection, ());
let plan = component_editor::update_plan(
    context.doc_id, context.edit_target, context.path, bundle, bindings,
);
let proposal = assembly_edit::propose(
    context.doc_id, #{ Assembly: () }, "Update component", plan.ops,
    context.generation,
);
```

`update_plan` delegates to `assembly_builder::component_bundle_update_plan`.
It updates only existing standard geometry, transforms, mass facts, and
explicit bindings; it rejects topology, kind, collision-role, visibility, and
material drift. Review the proposal and commit it through
`review_session`/`commit_proposal`. An unchanged recipe is a true no-op, and a
failed or stale context produces no journal entry.

`place_with_clearance_plan` is the conservative placement path for parts that
must stay clear of authored geometry. It takes exact moving/blocker frame and
Cube-shape paths under one translation-only parent, checks the composed Cube
envelopes with `assembly_audit::aabb_clearance`, and rejects overlap,
insufficient gap, duplicate blockers, rotated frames, or non-Cube geometry
before the plan reaches proposal. For referenced, Cylinder, Mesh, or compound
bodies, use `place_with_collision_clearance_plan(doc, edit_target, moving_path,
translation, blockers, minimum_gap)`. It reads each aggregate composed
collision envelope through `QueryUsdPrim { collision_bounds: true }`, requires
a shared translation-only parent chain, and rejects missing or malformed
collision data before returning the same reviewable transform plan. The
geometry and transform rules remain in the shared USD owner; Rhai supplies only
the placement policy and exact paths. Use
`align_collision_centers_plan` or `align_collision_edges_plan` for
center/edge snap of those same general bodies; both preserve non-target
translation components and return the same reviewed `SetTranslate` plan.
The resulting operation is still
reviewed and committed through `assembly_edit`, so replacing this Rhai policy
does not create a second USD writer.

For Editor selection diagnostics, add `topology: true` to `QueryUsdPrim`:

```rhai
let selected = query("QueryUsdPrim", #{
    doc_id: doc,
    path: selected_path,
    topology: true,
});
```

When a check needs several existing prims, use `QueryUsdPrims` so the runtime
validates the document/projection once and reads one composed-stage snapshot:

```rhai
let records = query("QueryUsdPrims", #{
    doc_id: doc,
    paths: ["/Assembly/FrameA", "/Assembly/FrameB"],
    attrs: ["xformOp:translate"],
});
```

The provider is strict: an invalid or missing path fails the whole request;
`records` remains in the requested deterministic path order. Use
`QueryUsdPrim` when a rule intentionally probes one path that may be absent and
needs its individual error. Do not recreate a Rhai cache around these reads;
the native provider owns the snapshot boundary and generation check.

For USD mesh collider authoring, query
`AvianMeshCollisionApproximations`. Its `modes` records contain the standard
USD `token`, cooked `geometry` representation, and `body_support` restriction.
For example, `none` produces a triangle mesh and supports only static or
kinematic bodies; convex modes support dynamic bodies. Authoring tools should
use these records instead of maintaining a second token list or duplicating
the runtime body-kind rules. `PlanNurbsCollisionProxy` returns the same mode
records with its geometry proposal. Its required `max_refinement_delta_m`
parameter is a positive canonical-metre threshold for sampled change between
successive tessellations, not a certified bound on exact NURBS surface error.

For numeric authoring evidence, use the built-in `authoring_measurements`
Rhai library. It evaluates explicit requirements over the same composed USD
query and never guesses geometry or selects a document implicitly:

```rhai
let report = authoring_measurements::requirement_report(doc, [
    #{ kind: "distance", from: "/Assembly/FrameA", to: "/Assembly/FrameB",
       units: "mm", expected: 250.0, tolerance: 0.5 },
    #{ kind: "extent", path: "/Assembly/Body", axis: 1,
       units: "m", expected: 1.2, tolerance: 0.01 },
]);
```

Every requirement is evaluated and retained in `report.checks`. The compact
`report.findings` list contains only `failed` or `unavailable` checks, so a
missing prim, missing collision representation, unsupported unit, or stale
document cannot appear as a passing measurement. Results carry the exact
paths, frame, units, tolerance, method, and source for a review panel or
agent to act on.

`selected.topology` is one read-only record. Its `selection.scope` is the
nearest rigid-body ancestor, or the selected prim when no body owns it.
`parts` combines visual and collision facts instead of making callers join two
inventories: each row has `visual`, `collider`, `collision_enabled`,
`body_owner`, inherited `purpose`, canonical local/world `transform`, per-shape
`bounds`, source-layer information, and render/physics material plus resolved
shader paths. `joints` contains standard physics joint body targets in the same
scope. Read `diagnostics` before treating a null bounds/material value as
meaningful; unsupported or malformed authored data remains visible there.
`projection` reports composed document/live-stage generation and `binding`
reports the selected prim's existing visual/physics projection markers. The
topology walk is opt-in and does not mutate selection, USD, or ECS state.

`find_compatible_socket` and `mount_component` are the referenced-part path:
they select a unique authored socket, derive its typed fixed/revolute/prismatic
joint from mount metadata, and delegate plug-frame placement, reference
lowering, occupancy, joint creation, and journalling to the existing
`AttachComponent` owner. They reject missing, occupied, incompatible, and
ambiguous sockets before submission. This lets any assembly script build from
reusable USD components without reproducing USD syntax or frame math in every
scenario.

For an already attached part, use
`assembly_builder::mount_frame_realignment_plan(doc, edit_target, host_path,
socket_path, part_path, joint_path)`. It follows the explicit host socket,
part plug frame, occupancy, attachment-joint, and body relationships, composes
the nested rigid frame chains, and returns one four-operation plan that updates
the part transform and the exact joint anchors without rebuilding topology.
The dynamic policy supports canonical `translate`/`rotateXYZ` frame stacks with
unit scale and rejects missing/ambiguous relationships, unsupported operations,
malformed values, non-rigid scale, and body mismatches before proposal. Capture
the inspected generation, then send the returned `.ops` through the normal
`propose`/`review_session`/`commit_proposal` flow. The
`assembly_mount_frame_realign` production fixture keeps the complete observable
test in Rhai, including nested rotation, topology preservation, and negative
plans; changing this policy does not require a Rust-core rebuild.

For AI-friendly discovery before any edit, use
`assembly_builder::authoring_context(doc, path, edit_target)`. The result keeps
the exact path, parent, document generation, resolved target, composed prim
record, topology/collision facts, authored sockets and occupancy, plug-frame
relationships, and an explicit `actions` affordance list together. It is
read-only and never guesses a target from a name.

Use `assembly_builder::place_or_attach_plan(doc, edit_target, request)` for a
reviewable placement/attachment intent. An `attach_component` request returns
an explicit `spec` for `assembly_edit::attach_component` after selecting one
compatible empty socket; a `realign_existing_mount` request returns the typed
`.ops` from the existing frame planner with `moved` and `fixed` paths. Apply
the reviewed result through the existing typed owner: proposal/review/commit
for `.ops`, or `assembly_edit::attach_component(doc, plan.spec)` for a new
component. This keeps generated authoring and human editing on the same USD
paths and validation boundary without adding a Rust policy layer.

When authoring from the open Editor, use
`assembly_builder::selected_authoring_context(selection)` to turn the current
single selection into that same exact authoring record. `selection` is the
`InspectUsdSelection` answer read with `this.window_query`. It rejects
no-selection, multiple selection, stale entries, and ambiguous projected paths;
it never guesses a document or prim from a tab/name. Treat its selection
identity and generation as a checkpoint before proposing an edit.

Use `assembly_builder::functional_frame_catalog(doc, edit_target, root_path)`
to discover authored datum, attachment, and actuator frames. It follows only
the root's explicit frame relationships and returns exact paths, roles,
mount/actuator facts, local transforms, root-relative transforms, and socket
paths. Use `assembly_builder::align_frames_plan(doc, edit_target,
moving_path, moving_frame_path, target_path, target_frame_path)` for a dry
visual placement plan. The roots must be sibling Xforms and the frame chains
must be rigid `translate`/`rotateXYZ` with unit scale; review the returned two
typed transform operations before sending them to `assembly_edit::propose`.
Use the existing attach/realignment planner when physical joint topology must
change. These helpers are generic Rhai policy over the existing USD query and
journal owners, so a vehicle recipe does not need a new Rust builder.

Mission-specific builders stay in the owning Twin. They should compose the
generic `assembly_builder` plans, keep all paths and study facts explicit, and
submit only typed operations through `assembly_edit`; they do not belong in the
core tool library or require a model-specific Rust writer.

Structural authoring uses the same typed operation surface: `add_prim`,
`remove_prim`, `move_prim`, `payload`, and `active` expose the existing
reversible USD operations. They require an explicit edit target, exact paths,
and the generation returned by inspection; raw layer replacement is not part
of the agent workflow.

### Authored assembly diagnostics

Use the [`assembly_audit`](../assets/scripting/tools/assembly_audit.rhai)
library with an explicit document and composed assembly manifest, for example
`assembly_audit::topology_report(doc, manifest)`. Every stage-reading helper
takes `doc` first; pass `()` only to audit the mounted live scene. A document
query fails until its canonical projection matches the document generation;
it never reads another preview or falls through to the live scene.
`topology_report` checks
prim existence, type, direct children, and caller-supplied relationship targets;
`mount_contract_report` checks the host socket, socket occupancy, component
attachment joint, asset, and joint-kind reciprocity. `joint_frame_report`
checks standard joint types, explicit bodies, schema-specific primary axes,
limits, and optional local frame opinions. See the
[joint diagnostic contract](architecture/48-assembly-editor.md#agent-and-automation-surface)
for axis applicability and defaults. `body_joint_coverage_report` and `collider_mass_report` check that
actual movable rigid bodies have mass/inertia and explicit joint/collider
coverage. Raycast wheels remain outside rigid-body/joint coverage because they
are not jointed bodies.

For one asset-level decision, use
`assembly_audit::physicality_report(doc, manifest)`. Each manifest entry must
declare `path` and `role: "physical"` or `role: "visual-only"`. Physical entries
reuse the existing `mass`, `inertia`, `joints`, and `colliders` fields and
delegate their checks to the two reports above. Visual-only entries require a
non-empty `reason` and are rejected if the composed collision query finds an
envelope. Duplicate paths, unknown roles, missing prims, and incomplete
physical coverage fail closed. The result contains one structured `parts`
record per decision plus exact `errors`, so generated authoring tools can show
the failing part without parsing a diagnostic string.

`explode_plan(parts, axis, spacing)` produces a structured, non-mutating set of
preview deltas. Apply any reviewed edit through `assembly_edit` and its typed
USD journal boundary; the audit library never writes transforms, chooses a
target by name, or creates a parallel topology registry. Tests should include
negative manifests for missing paths or reciprocal relationships when the
asset contract warrants them.

For an open headful Editor preview, use `assembly_edit::preview_explode_enable`
with the explicit `preview`, `doc`, `assembly`, and non-empty `parts` paths.
Use `preview_explode_update` to change axis/spacing and
`preview_explode_reset` to restore the captured local transforms. These
wrappers call the typed `ExplodeUsdPreview` command; they require
`InspectUsdViewport` to report `projection_ready: true` and never author USD.

Use `assembly_ui` for the presentation step after the document and preview
identities are known. `assembly_ui::panel_templates(preview, doc,
edit_target)` returns nine existing Editor surfaces/workflows with explicit
session handles. `assembly_ui::open_session(preview, doc, edit_target)`
activates the existing `editor` perspective, admits/focuses the explicit USD
preview, and focuses its viewport; `focus`, `open_structure`,
`open_inspector`, `open_connections`, `open_animation`, `open_mount`, and
`open_review` foreground existing panels. Animation is an Environment section,
mount and review are Inspector sections, and persistence is the existing
document lifecycle command group rather than a fabricated panel. These
functions do not create a layout, duplicate view-model state, or infer a
document from a name. The returned preview admission is not a substitute for
`InspectUsdDocument`/`InspectUsdViewport` or a runtime screenshot; continue with the headful
checkpoint in the assembly-editor runbook.

Use `assembly_ui` for a focused assembly in Editor and use the `rover_build`
perspective for general live-Twin base composition. Build treats each authored
USD compound root as one selectable element through the existing
`PhysicsRigidBodyAPI`/`SelectableRoot`/`MobilityRoot` projection; there is no
name-based or script-owned group registry. Internal rover or lander parts are
edited by opening that assembly's explicit USD document and preview in Editor.

## F. Policy hooks (decision functions)

See the complete contract in
[`architecture/hook-policies.md`](architecture/hook-policies.md). A policy
hook is a function-shaped seam: the owner declares a typed positional
signature with `lunco_hooks::declare_hook!`, Rust supplies a small fact map,
and an authored Rhai function returns the declared type. The declaration is
collected automatically from the owner; there is no central hook list.

Application policy selection is authored in the uniquely marked
`kind = "lunco.policy.v1"`, `scope = "application"` manifest in the runtime
asset library, shipped in
[`assets/scripting/policy/index.toml`](../assets/scripting/policy/index.toml)
and loaded at simulation startup. Its single `[startup]` function receives the
resolved policy records and installs every `[[policies]]` entry through the
typed bootstrap surface. A Twin may add its own `scope = "twin"` policy
manifest with a separate `[startup]` function; the Twin function receives its
authored entries,
which replace matching application policies when the Twin is active. Use
`list_hooks()` to inspect the reflected
`parameters: [{name, type}]` and `output` contract, `policy_status()` to read
load diagnostics, and `invoke_hook(id, [args])` to call an installed function.
The `scripting.source.classify` policy receives each loaded Rhai asset id and
decides whether it is prelude, a tool library, or unrelated scenario content;
Rust applies that typed decision without encoding a source directory layout.
With native-provider support enabled, `policy_status().native_plugins` reports
loaded provider ids and admission failures through the same status object.

`bind_policy(id, entry, source)` can install a local non-deterministic policy
for an installable seam. `unbind_policy(id)` removes exactly that
implementation; it does not silently restore another implementation. A
deterministic seam must be selected through an authored manifest that explicitly
marks it deterministic. Internal calls use typed `HookValue`, not JSON.

An explicitly approved Twin may also provide a native implementation for an
existing installable hook with `[[native_plugins]]` in `twin.toml`. The native
provider uses the same reflected contract and invocation path as a Rhai policy;
it is suitable for trusted, expensive kernels and returns typed data for the
Rust owner to validate and apply. Native code is not a sandbox and cannot load
from a USD or script-discovered path. See
[`architecture/native-hook-providers.md`](architecture/native-hook-providers.md)
for the provider lifecycle, ABI, diagnostics, and terrain extension boundary.

For example, [`control_authority.rhai`](../assets/scripting/policy/control_authority.rhai)
implements `control.authority.take`: it receives the owner-defined `ctx` map
and returns `bool`. Rust still owns authorization floors, validation, and the
effect of the result; Rhai owns the changeable decision.

When adding behavior, first check whether it is a hook candidate: a
changeable lifecycle rule, routing/selection decision, presentation choice,
permission, or Twin/scenario policy belongs at a typed Rust hook boundary with
its implementation in Rhai. Hooks can return structured nested maps and arrays
when the owner needs a decision or action plan, not only a scalar. The Rust
owner must validate and consume that result through a generic mechanism; do not
add a hook whose result is ignored. Keep continuous math, kinematics,
dynamics, invariants, and other hot-path mechanisms in Rust or Modelica, and
keep USD facts/topology authored in USD. Record the hook's owner, signature,
startup scope, lifecycle, failure semantics, and a production Rhai test.

The lifecycle hook's returned map is retained as the current lifecycle record
and is visible in `policy_status().lifecycle` (and the API status view), so a
structured policy result is observable rather than silently discarded. If a
seam only emits a notification, declare and return `Unit` instead.

## G. Authored controllers & control authority

A vessel that drives itself through an authored program is built in **three layers**: the
control **LAW in Modelica** (`.mo`), high-level **logic/events in rhai** (no per-tick
loops), and **structure/authority in USD**. Full recipe + gotchas:
[`skills/authoring-vessel-controllers`](../skills/authoring-vessel-controllers/SKILL.md).

**Control authority is the wired `piloted` signal.** The GNC is *internal* to the
vessel model. Possession and RBAC authorize external sessions to command it.
The read-only **`piloted`** port becomes `1.0` when an owning session has accepted
controller input in `PortHolds`. Selection alone leaves guidance active; the
first accepted flight input selects the stick. Its neutral release retains
manual authority until explicit control release. Authored program setpoints
do not select manual authority. Wire this signal into the model
(`piloted:piloted`) to select `cmd = piloted ? stick : gnc`. Camera following
through `follow(entity)` does not acquire a command endpoint.

> [!IMPORTANT]
> **`piloted` selects the setpoint SOURCE — it is not a permission gate on attitude.**
> An unpossessed vessel still has full attitude authority via its `guidance_*` wires; what
> it loses is the external stick. So an unpossessed lander does not refuse to fly, it flies
> *itself* — and every `external_*` port write is **silently discarded** while the vehicle
> continues on GNC. A vehicle that "ignores your throttle and just falls" is almost always
> an unclaimed vessel, not a broken command.
>
> Claim it before commanding it:
> ```rhai
> fn on_start(me, ctx) { cmd("AcquireControl", #{ target: me }); }
> ```
> The claim keys on `target`, **not on an avatar**, so this works headless — an unattended
> or server-side run needs no avatar to hold authority.

For a controller that does not need avatar presentation, use the generic
authority commands directly:

```rhai
claim_control(me);
drive(me, 0.5, 0.0);
release_control_claim(me);
```

`ClaimControl` and `ReleaseControlClaim` update the session authority table;
`AcquireControl` composes the same transition with an avatar `ControlLink` and
optional camera binding.

## H. Task programs and the reusable kernel

Layer-1 tasks and Layer-2 timelines are authored in Rhai. Complex reactive
policy is composed from the same generic task tree: selectors, parallel/race
branches, waits, event leaves, and anonymous action/predicate closures.

The `lunco-behavior` crate owns only the reusable cursor, reset, and composite
mechanics. Rhai owns route choice and mission policy; there is no separate
vessel-specific behavior command or JSON behavior specification.

Return a task tree from `task(me, ctx)` and attach it through a scene-level
`LunCoProgramAPI` source:

```rhai
fn task(me, ctx) {
    reactive_sel([
        seq([check(|m| obstacle_ahead(m, 8.0, 50.0)), once(|m| brake(m))]),
        forever(step(|m| nav_to(m, [120.0, 0.0, 50.0], 0.7, 3.0), |m| false)),
    ])
}
```

Available constructors include `seq`, `sel`, `par_all`, `par_race`,
`reactive_seq`, `reactive_sel`, `repeat`, `forever`, `retry`, `check`,
`wait`, `wait_until`, `wait_for`, and `once`/`step` action leaves. The
production contract is exercised by
[`scripting_task_contract`](../assets/scenarios/tests/scripting_task_contract.rhai).

## I. Persistence

- **Per-entity scenarios → USD (load):** a script is a `LunCoProgramAPI` child prim, and it
  auto-attaches and runs when the prim is spawned:
  - `uniform asset info:sourceAsset = @lunco://scenarios/foo.rhai@` — the shipped
    file, resolved through the asset boundary.
  - `uniform string info:sourceCode = '''<rhai>'''` — the source authored in place
    in the USD layer when `info:implementationSource = "sourceCode"`. An edit to it is
    an ordinary attribute edit, so it journals, undoes and replicates like any other.
  - `custom float lunco:param:<key> = <v>` — one typed attribute per per-instance setting,
    read in-script by `param(me, "<key>", default)`.
  The program child is the authored attachment point, but the runtime binds `me` to
  its immediate owning prim. Use `name(me)` for the vessel or mission host that owns
  the program; `parent(me)` refers to the scene hierarchy above that owner and is not
  a replacement for the program host.
- **Tool libraries → files:** `<twin>/tools/*.rhai` (see [§E](#e-tools-shared-libraries)).
- **Timelines → files:** `RegisterTimeline { name, timeline: #{ steps: [...] } }` stores typed step data to `<twin>/timelines/<name>.json`; on Twin mount, `twin.lifecycle` selects indexed timeline files and requests their loading through typed commands. Discover with `ListTimelines`/`GetTimeline`; run a stored one with `RunStoredTimeline { target, name }`. The command passes native structured values to Rhai, not a JSON string.
- **Model events → USD:** express the condition in Modelica as a 0/1 output, then connect
  it to a `def LunCoEvent` prim through `inputs:trigger.connect`. The prim supplies only
  the bus-facing `lunco:event:name` and `lunco:event:severity`; its rising edges are
  sampled on admitted simulation ticks and scripts receive them through `on_event` on a
  later eligible pass. Physical thresholds and hysteresis stay in the model.

## J. Introspection & discovery

| Query | Answers |
|---|---|
| `ScriptStatus { target }` | *Is it healthy?* — compile/runtime diagnostics (state, ok, located errors) |
| `ScriptInspect { target }` | *What is it doing?* — live `this` state, defined hooks, generation, paused/running, plus the status block |
| `ScriptingCatalog` | the full callable surface for external authoring clients; Rhai callers can select sections with `sections: ["commands", "queries"]`, and completion uses bounded `ScriptComplete { prefix, limit }` over the same owner |

## K. Debugging, Diagnostics & Error Handling

Developing scenarios requires quick feedback on compilation and runtime health. The scripting runtime provides several built-in mechanisms for debugging:

### Standard Output & Logging
You can print variables and state information directly to standard output/console using the standard print statement:
```rhai
fn task(me, ctx) {
    seq([once(|m| print("Rover " + name(m) + " position: " + world_pos(m)))])
}
```

### Inspecting Script Status
When a script fails to compile or crashes at runtime, the engine exposes detailed error logs (including file origin, line, and column numbers). You can retrieve this diagnostic information via the `ScriptStatus` API query:
```json
// Query
{"type":"ExecuteCommand","command": "ScriptStatus", "params": {"target": 1234}}

// Response
{
  "ok": false,
  "state": "CompileError",
  "error": "Syntax error: expected ';' (line 12, position 45)"
}
```

### Live Variable Monitoring
You can inspect the live keys and values of the `this` state map attached to any running scenario using `ScriptInspect`:
```json
// Query
{"type":"ExecuteCommand","command": "ScriptInspect", "params": {"target": 1234}}

// Response
{
  "generation": 3,
  "paused": false,
  "state": {
    "count": 142,
    "current_route_point": [10.0, 0.0, 50.0]
  }
}
```

## L. Networking & determinism

Scenarios are **host-authoritative**: they run on the `Host` and in single-player
(`Standalone`), but **not** on a networked `Client`. A client receives scripted
behaviour via replication of the resulting entity state — it does not re-run the
script (which would double-fire `cmd()`/`emit()` and diverge the per-entity
`this`). For deterministic behaviour scripts read the fixed clock (`dt`,
`sim_tick`, `elapsed_seconds`); `rand()` uses **deterministic per-hook
seeding** from the event's producer sequence or the active cycle sequence, so
a re-run with the same inputs produces the same sequence — no explicit seeding
needed. A discrete lifecycle hook with no sequence receives a stable seed
scoped to that hook.

## M. Running a scenario

| Transport | How |
|---|---|
| HTTP API | `{"type":"ExecuteCommand","command":"RunScenario","params":{"target":<gid>,"source":"<rhai>"}}` |
| MCP | the `run_scenario` tool (`mcp/src/index.js`) |
| One-shot eval | `RunRhai { code }` — runs once with full world access; stdout in the original deferred response |
| Structured click tool | `RunRhaiTool { tool, args }` — invokes `on_click(context)` with typed values, pins the committed scene generation and retires queued input on reload; scene contexts include diagnostic `button` (`primary`, `secondary`, or `middle`) and settings-derived semantic `pointer_intents`; authored tools should use `pointer_intent(context, name)` |
| Control | `SetScenarioPaused { target, paused }`, `StopScenario { target }` |

To run one Modelica model for many parameter values, follow the
[worked parameter sweep](../skills/run-modelica/SKILL.md#worked-example-a-parameter-sweep).
To run one scene many times with other start values, use the
[headless scenario batches](architecture/25-experiments.md#headless-scenario-batches-from-python).

## N. Examples index

| File | Shows |
|---|---|
| [`patrol.rhai`](../assets/scripting/examples/patrol.rhai) | a looping task-tree route policy |
| [`mission.rhai`](../assets/scripting/examples/mission.rhai) | event-channel coordination between scripts |
| [`mission_plan.rhai`](../assets/scripting/examples/mission_plan.rhai) | a declarative route plan via the task kernel |
| [`sequence.rhai`](../assets/scripting/examples/sequence.rhai) | a linear task-tree sequence |
| [`timeline.rhai`](../assets/scripting/examples/timeline.rhai) | a Layer-2 mission as data |
| [`robot_mission.rhai`](../assets/scripting/examples/robot_mission.rhai) | task-tree mission that resumes from saved terminal objectives and the default no-`on_tick` style |
| [`script_first_robot.rhai`](../assets/scripting/examples/script_first_robot.rhai) | USD component assembly plus a Modelica control graph batch |
| [`multi_robot_mission_coordinator.rhai`](../assets/scripting/examples/multi_robot_mission_coordinator.rhai) | single-authority event-driven assignment coordinator |
| [`multi_robot_mission_worker.rhai`](../assets/scripting/examples/multi_robot_mission_worker.rhai) | identity-scoped worker that installs a native task tree |
| [`avoid.rhai`](../assets/scripting/examples/avoid.rhai) | sensing + obstacle avoidance |
| [`tools/assembly_builder.rhai`](../assets/scripting/tools/assembly_builder.rhai) | selected-prim authoring context, functional-frame catalog, dry frame alignment, semantic placement, generic component bundles, Cube and composed collision alignment/clearance, referenced component instances, staged variant selection, geometry, socket mating, retrofit, and body/joint plans |
| [`tools/formation.rhai`](../assets/scripting/tools/formation.rhai) | a tool library (formation flying) |
| [`tools/survey.rhai`](../assets/scripting/tools/survey.rhai) | a custom tool library (survey pattern) |

## Links

- [Command reference](./commands-reference.md) — every `#[Command]`, auto-generated
- [lunco-scripting crate README](../crates/lunco-scripting/README.md)
- [Rhai integration design & as-built reference](./architecture/rhai-integration.md)
- [prelude/](../assets/scripting/prelude) — the helper library (one file per topic)
- [Examples directory](../assets/scripting/examples)
- [Crate index](./crates-index.md)
- [rhai language reference](https://rhai.rs/book/)

### Native HTTP tasks

A presentation program can wait for an HTTP request while other scenario tasks and the simulation continue. Compose `http_task` with `seq`, `forever` or `par_all`. Each entry starts one request. Its continuation receives the scenario's usual `this`, the host entity and the terminal response.

```rhai
// @timing presentation
fn received(me, reply) {
    if reply.ok { this.stock = parse_json(reply.text); }
    else { this.error = if reply.error != () {reply.error} else {"HTTP " + reply.status}; }
}
fn task(me, ctx) {
    let url = "https://api.open-meteo.com/v1/forecast?latitude=" + this.lat + "&longitude=" + this.lon;
    http_task(url, (), Fn("received"))
}
```

For another asynchronous operation use `await_task(submit, poll, complete)`. The submission callback receives `me` and returns a handle. Poll receives `(me, handle)`; return unit while pending and a value on completion. The continuation receives `(me, value)` once. A thrown submission or polling error reaches the continuation as a map with `ok=false` and `error`. Each entry into the task starts a fresh operation. Leaving a task discards its continuation. An HTTP request already sent to the server can still finish and its abandoned handle expires. All three callbacks share scenario state through `this`.

A Twin's own data files are read the same way: `twin_read("data/probe.csv")` (or `twin_read(path, max_bytes)`, at most 16 MiB) returns a handle, and `twin_read_result(id)` is unit while pending, then `#{ ok, text, error }`; `await_task(|me| twin_read(path), |me, id| twin_read_result(id), Fn("loaded"))` wraps it. The path is relative to the Twin and cannot leave it or read `.lunco/`. Parse the text with `parse_csv(text)` (an array of maps by header; `#{ delimiter, header }` options), `parse_jsonl(text)`, `parse_json` or `parse_toml`, and write rows with `to_csv(rows, columns)` or `to_jsonl(values)`; a malformed row throws an error naming its line. `period_totals(samples, options)` sums timestamped samples or differences counter readings into UTC days, with the coverage of each ([rules](architecture/asset-processing.md#daily-and-other-period-totals)). `lunco://scripting/lib/geojson.rhai` reads GeoJSON: `geojson::features(text)` validates it, `geojson::to_site(geometry)` places it in the site frame, `geojson::area_m2` and `geojson::length_m` measure it. Celestial data and geodesy are Rust functions, listed with examples under [Celestial bodies, sites and geodesy](#celestial-bodies-sites-and-geodesy). See [architecture 63](architecture/63-data-formats-for-scripts.md).

The script chooses any `http` or `https` URL, query included. `http_request(url)` sends a GET, `http_request(url, body)` a POST (a unit body sends a GET), and `http_request(method, url, body)` any upper-case method, such as `PUT`, `PATCH` or `DELETE`. A string body is sent as `text/plain`, any other Rhai value as JSON, and unit sends no body. A malformed URL, another scheme or a method that is not an upper-case token throws an error naming it. Redirects are disabled. A Twin never carries an account key: the user's `http_credentials` settings section maps a host to the environment variable that holds its bearer token (`{"http_credentials": {"bearer_env": {"api.example.com": "EXAMPLE_TOKEN"}}}` in `settings.json`); a mapped variable that is not set rejects the request with its name.

For interactive controllers, `http_request` returns an integer handle immediately; `http_result(id)` returns unit while pending, then consumes one result with `ok`, `status`, `text` and `error`. HTTP errors retain the status and response body. Transport failures carry a diagnostic. A bounded number of workers share the Rustls HTTP connection pool. Requests have a 20-second network timeout, a 60 KiB request body limit and a 1 MiB response limit. Read a JSON response with `parse_json(reply.text)`. Completed, unconsumed handles can expire after two minutes. Fixed simulation callbacks cannot initiate or consume HTTP.

### Runtime datasets

A presentation or operator callback can declare a dataset of its own Twin while it runs, with the fields of an `Assets.toml` entry, then fetch it through the usual dataset commands:

```rhai
// @timing presentation
let id = declare_dataset("scene_2026_04_02", #{
    name: "Sentinel-2 scene 2026-04-02",
    url: "https://example.org/scenes/2026-04-02/B04.tif",
    dest: "sentinel/2026-04-02/B04.tif",
    sha256: "",
});
cmd("RequestDataset", #{ id: id });
// Later: query("ListDatasets", #{}) gives its state, and CancelDataset stops it.
```

`declare_dataset(key, entry)` returns the dataset id. The entry is in the `runtime` group of `ListDatasets` and its artifact has the Twin's usual `twin://` address. Declaring the key again replaces the entry, unless its operation is still running: cancel it first. It writes only to the Twin's cache: `shared = true` and a processed output with `output_root = "twin"` are refused, as are a key the Twin's `Assets.toml` already declares, a key that is not letters, digits, `_`, `-` and `.`, and a field of the wrong type. A runtime dataset lasts until the Twin closes; its cached files stay, so declaring it again later finds them installed. Fixed simulation callbacks cannot declare datasets.

An entry with `window: #{ min_lat, min_lon, max_lat, max_lon }` reads only that box of a cloud-optimized GeoTIFF through HTTP byte ranges, so a field of a Sentinel-2 band is fetched without the scene. `lunco://scripting/lib/stac.rhai` builds these entries from a STAC search: `stac::search_body(collection, area, first, last, max_cloud_cover, limit)` is the body to POST to `<api>/search` with `http_request`, `stac::items(reply.text)` reads the items oldest first with cloud cover and band reflectance, and `stac::declare_item(item, #{ B04: "red", B08: "nir", SCL: "scl" }, area)` declares one windowed dataset per band, tagged with the `imagery` table that `lunco://scripting/lib/imagery.rhai` selects acquisitions by. Request each returned id with `RequestDataset`, then drape with `imagery::ndvi_request` and `SetTerrainImagery`. A scene without a DEM terrain reads the same bands as values instead: `cmd("LoadRasterLayer", #{ layer: "nir", source: entry.artifact_uri, unit: "DN" })`, then `query("RasterLayer", #{ layer: "nir", points: [[lat, lon], ...] }).values`, with `site_geolocation([x, y, z])` giving the `lat`/`lon` of a site position. To fill gaps (tile edges, clouds) from other dates, declare a `composite` entry listing the bands in order of preference; each cell takes the first source with a valid, unmasked value, and the composite's `metadata` reports how many cells each source filled (see the geo-assets skill).
