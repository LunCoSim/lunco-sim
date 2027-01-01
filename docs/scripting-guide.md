# LunCo Scripting Guide

> Status: Active · Audience: authors of scenarios, tools and policies

A **scenario** is a Rhai program attached to an entity. It senses and drives the simulation through the same commands and
queries as the HTTP API, MCP and the interface.

| For | See |
|---|---|
| Every command | [`commands-reference.md`](./commands-reference.md) (generated) |
| Helper functions | [`assets/scripting/prelude/`](../assets/scripting/prelude) |
| Examples | [`assets/scripting/examples/`](../assets/scripting/examples) |
| How the runtime works | [rhai-integration.md](./architecture/rhai-integration.md) |
| The language | [rhai.rs/book](https://rhai.rs/book/) |

- **Part I** takes you from zero to a running, saved scenario.
- **Part II** is the reference.

---

# Part I — Tutorial: your first scenario

Rhai is a small, sandboxed language that runs wherever the simulator runs, the browser included. You need a running app with
its API on:

```sh
target/debug/luncosim --api 4101
```

## 1. Mental model

| You write | The engine does |
|---|---|
| `fn task(me, ctx)` | builds one task tree and advances it each fixed step |
| `fn mission(me, ctx)` | tracks objectives |
| `fn on_event(me, evt, ctx)` | calls it for each event you subscribed to |
| `fn on_start(me, ctx)`, `fn on_stop(me, ctx)` | calls them once when ready and once on reload, detach or despawn |
| `fn simulation_dependencies(me, ctx)` | holds the start until the declared inputs are ready |
| `fn on_visualization(me, ctx)` | prepares pictures once, before the first tick; read-only |
| `fn on_tick(me, ctx)` | **tests only** |

`me` is the id of the host entity, `ctx` holds the parameters, and `this` is the state map that persists between calls. Task
steps take a closure `|me| ...` or a named function `Fn("name")`.

- Read with `query` and `get`. Act with `cmd`.
- Continuous control mathematics belongs in Modelica. Rhai sequences and decides.
- Write powers as `pow(x, y)`, not `x ** y`: `pow` gives the same bits on every computer.

### Scenario execution target and timing

Two directives at the top of a script choose where and when it runs:

| Directive | Values |
|---|---|
| `// @peer` | `host` (default, the standalone app included), `client`, `both` |
| `// @timing` | `simulation` (default) or `presentation` |

- Use `both` for a program that serves the user of its own computer. On a client it may command that user's window, ask for
  control of a vehicle and drive what the session owns.
- A `presentation` program runs once per application frame, also while the simulation is paused. It sends commands but cannot write
  components directly.
- **A pose that follows a model belongs in a `simulation` program.** A program that runs once per frame skips steps when time runs
  fast, and the object swings against its orbit. Split a script that drives such a pose and also opens panels.
- While a recorder holds an instant, `on_tick` and the task tree of a presentation script run once for that instant. See
  [offline recording](offline-recording.md#5-two-invariants-that-fail-silently).
- An unknown value or directive disables that scenario with a diagnostic.

**Startup order.** `simulation_dependencies` runs first and may use only stable ids and parameters. Then the top-level statements
run, then `on_start`, then the first task step. `on_start` sees tick 0. A program does not receive events from before its start:
read current state in `on_start`.

A Twin's scenario stops when the Twin closes, and a scene's scenario when the scene is replaced. Do not share `this` between a
simulation program and a presentation program; send events.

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

`nav_to`, `arrived` and `brake` are [prelude helpers](#b-prelude-helpers).

### Run it

Get the rover's id from `list_entities()` or the interface, then attach the script:

```bash
./scripts/api/run_scenario.sh 4869542932533563 \
  assets/scenarios/my_rover_mission.rhai 4101 '{}'
```

The wrapper sends the file's text. `source` is text, not a path:

```json
{
  "type": "ExecuteCommand",
  "command": "RunScenario",
  "params": { "target": 4869542932533563, "source": "<rhai source text>" }
}
```

Run it again on the same entity after an edit to **hot-reload**; `on_stop` of the old program runs first. A script that the scene
names reloads when you save it: the windowed app watches `assets/` and every open Twin. A file that fails to load raises one warning in
Recent Events, and an installed tool keeps its last good version. Offscreen and headless runs do not watch files.

### Inspect & debug

- `print(...)` writes to the console.
- `ScriptStatus { target }` gives compile and runtime errors with line and column.
- `ScriptInspect { target }` shows `this`, the hooks, the generation and whether it is paused.

```json
{"type":"ExecuteCommand", "command": "ScriptInspect", "params": { "target": 4869542932533563 } }
```

### Test without a rebuild

```bash
./scripts/run_scene_tests.sh --no-build --exact scripting_task_contract
./scripts/api/run_rhai_test.sh 4101 assets/scripting/tests/test_usd_query.rhai /SandboxScene/Box
```

The first runs an authored scene test, the second a one-shot check in an open session. To write one, see the
[`author-rhai-tests`](../skills/author-rhai-tests/SKILL.md) skill.

### Persist it in the scene

Give the prim a program child. Delete the child and the behaviour goes with it:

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

Author it through the document tools, not in a text editor. `me` is the owning prim (`Rover_01`), not the program child.

## 3. Lifecycle hooks

```rhai
fn task(me, ctx)          { seq([wait(1.0)]) }
fn mission(me, ctx)       { [objective("landing", #{})] }
fn on_start(me, ctx)      { subscribe("GO"); }
fn on_event(me, evt, ctx) { if evt.name == "GO" { /* … */ } }
fn on_stop(me, ctx)       { brake(me); }
```

Define any subset. Stop actuators and release claims in `on_stop`.

**State is copied.** A helper that changes a map must return it, and the caller assigns it to `this`.

**An error stops the function and is reported** with the program, the line and the message. In a scene test it also fails the test
([`author-rhai-tests`](../skills/author-rhai-tests/SKILL.md)). A program on the simulation clock must name each broad query in
`query_reads`, also those that prelude functions make: `terrain_height` needs `TerrainHeight`, `session_value` needs `SessionValue`
([admission](../skills/author-scenario/references/admission-and-dependencies.md)).

## 4. The everyday verbs

| Verb | Purpose |
|---|---|
| `cmd(name, #{params})` | run any command. Returns `#{ id, ok, data, error }` |
| `query(name, #{params})` | read: data, `()` for no data, or `#{ ok: false, error }`. A query that the program did not declare is an error |
| `get(id, "Comp.field")`, `set(id, "Comp.field", v)` | read or tune a component field |
| `port(id, "name")`, `input_port(id, "name")` | read a scalar port, `()` when absent |
| `find(name)`, `world_pos(id)` | find an entity; read its position |
| `emit(name, value?)` | send an event |
| `notify(msg)` | show a notification |
| `list_entities()` | every entity with id, name and type |

> **`set` or `cmd`?** `set` changes a field once: it is not held, replicated or undoable, and a client script cannot use it. To hold
> a port against its wiring use `cmd("SetPorts", #{ target: id, writes: [[name, value]] })`. `ReleasePort` releases one port and
> `ReleaseControl` all of them; they write no value.

**External callers need a `producer_id`.** `SetPorts`, `ReleasePort` and `ReleaseControl` from the API or a one-shot `RunRhai` need a stable
nonzero `producer_id` and act at the next fixed tick. A scenario uses its own identity.

**A window command answers `pending`**, because the simulation runs in its own thread. Test a refusal with `cmd_refused(result)`, read the
end with `command_result(id)`, or use `this.window_command` and `this.window_query` in a test.

## 5. Making it move: navigation & sensing

- **Drive:** `drive(rover, fwd, steer)`, `brake(rover)`, `nav_to(entity, target, speed, radius)`.
- **Sense:** `velocity`, `speed`, `raycast`, `obstacle_ahead`, `ground_height`, `nearest`, `entities_in_radius`.
- **Math:** `distance`, `arrived`, `clamp` and the [vector functions](#vector-rotation-and-celestial-functions).
- **Collisions:** `entered`, `exited`, `collision_pair`.

For a discrete control use `intent_pulse(target, "release")` and handle `intent.edge` in `on_event`. The vehicle's own model or policy decides
what it does. To see where it went:

```rhai
let edge = intent_pulse(target, "release");
let trace = query("CausalTrace", #{ target: target, correlation_id: edge.id });
```

`control_binding`, `port_surface`, `connection_edges`, `joint_admission` and `measured_channels` show each stage. A missing stage means the
path is incomplete, not that it worked.

## 6. Where to go next

- [Tutorial: lander and rover mission](tutorials/01-lander-rover-mission.md)
- [Recording](offline-recording.md) and [Part II](#part-ii--reference)
- [`author-scenario`](../skills/author-scenario/SKILL.md), the checklist for agents and reviewers

---

# Part II — Reference

## A. Full verb surface

| Verb | Returns | Purpose |
|---|---|---|
| `cmd(name, #{params})` | `#{ id, ok, data, error }` | any command; `data` carries its result, such as a spawned id |
| `command_result(id)` | map \| `()` | the end of a deferred command |
| `command_available(name)` | bool | whether this host offers a command |
| `query(name, #{params})` | value \| `()` \| error map | any query provider |
| `get(id, "Comp.field")` | value \| `()` | vectors are `[x,y,z]`, quaternions `[x,y,z,w]`, structs maps |
| `set(id, "Comp.field", value)` | bool | one write to a field or scalar port |
| `get_setting("Res.field")`, `set_setting("Res.field", value)` | value, bool | application settings |
| `get_twin_setting(key)`, `set_twin_setting(key, value)` | value, bool | `[settings]` of the active Twin's manifest; saved |
| `get_exposure(namespace, property)` | value \| `()` | one published engine value |
| `twin_source_identity()`, `twin_display_name()` | string | the Twin's `twin://` name and its label |
| `asset_source_relative_uri(document, relative)` | string | resolve an asset beside a document |
| `find(name)` | id, `-1` if none | by `Name` |
| `find_path(path)` | id, negative if none | by exact USD path |
| `name(id)`, `usd_path(id)` | string \| `()` | label; prim path |
| `parent(id)`, `children(id)` | id \| `()`, array | hierarchy |
| `owner_of(id)`, `controller(id)`, `is_controlled(id)` | id, string, bool | which session controls it |
| `list_entities()` | array | `id`, `name`, `type`, `catalog_id`, `input_surface`, `control_bound`, `celestial_body`, `pos` |
| `world_pos(id)`, `world_forward(id)` | `[x,y,z]` \| `()` | in the active physics frame |
| `world_pos3(id)`, `world_forward3(id)`, `world_rotation_quat(id)` | `Vec3`, `Quat` | native values for calculation |
| `world_point(id)`, `point3(values, frame)` | `point3` | a position with its frame, for tools and authoring |
| `port`, `input_port`, `port_map(id, names)`, `read_ports(id, names)`, `read_input_ports(id, names)` | value, map or rows | `port` reads the output first. A driven joint's `angle` is both: `port` is measured, `input_port` commanded. `port_map` gives `#{ name: value }`, empty when the read is refused; for several values every tick it is over ten times faster than `read_ports` |
| `add(id, "Comp", #{fields})`, `remove(id, "Comp")`, `despawn(id)` | bool | structural changes. Spawn with `cmd("SpawnEntity", #{ entry_id, position })`; `query("ListSpawnCatalog", #{})` lists entries |
| `emit(name, value?)` | bool | an event, delivered on a later pass |
| `subscribe(name)`, `subscribe_from(name, source)`, `subscribe_prefix(prefix)` | | in `on_start`; without one `on_event` hears almost everything |
| `intent_edge(target, intent, edge)`, `intent_pulse(target, intent)` | result | one semantic control edge |
| `sim_tick()`, `dt()`, `elapsed_seconds()`, `utc()` | number, string | the fixed clock; an error outside a simulation cycle |
| `execution_context()` | map | scope, cycle, phase and clock of this call; `pictures` is false on a server that draws nothing |
| `rand()`, `rand_range(lo, hi)`, `rand_int(lo, hi)` | number | seeded; a replay repeats it |
| `param(id, key, default)` | any | a `lunco:param:<key>` attribute |
| `detach_joint(id)` | bool | release a physics joint safely |
| `notify(msg)`, `notify_kind(msg, kind)` | | `kind`: `info`, `warn`, `error` |
| `parse_json(text)` | value | also `parse_csv`, `parse_toml`; see [§O](#o-http-data-files-and-datasets) |

## B. Prelude helpers

The [`prelude/`](../assets/scripting/prelude) files hold the full list, one file per topic. They load from disk at startup: edit and restart,
without a rebuild. The browser uses the compiled copy.

- **Tasks** ([schema](architecture/rhai-task-tree.md)): leaves `step`, `once`, `act_for`, `act_until_event`, `wait`, `wait_until`, `wait_for`,
  `wait_for_from`, `check`; composites `seq`, `par_all`, `par_race`, `sel`, `reactive_seq`, `reactive_sel`; decorators `repeat`, `forever`, `retry`,
  `invert`, `force_ok`, `force_fail`. The root emits `TASK_COMPLETE` or `TASK_FAILED`.
- **Links** ([kernel](./architecture/49-connectivity-link-kernel.md)): `links()`, `reachable(from, to)`, `link_path(from, to)`,
  `can_reach(rover, station)`. An argument is an entity id or a `lunco:link:class`, which means any node of that class. Ask when you decide, not each
  tick.
- **Selection**: `all_of_type`, `min_by`, `max_by`, `count_where`, `nearest_where`, `farthest_where`, `has_component`, `kind`.
- **View**: `set_camera(name)`, `possess(vessel)`, `photo()`, `viewport_position(id)`. Wait for `viewport_position` before use. **A camera that
  follows something needs no script**: author `lunco:cameraPose = "aimed"` ([cameras](./architecture/21-domain-usd.md#cameras)).
- **Shared state**: `publish_scenario_state(key, value)` and `scenario_public_state(target, key)`. Declare the read in the access plan.
- **Shared sessions**: `ask_host(action, value)`, `refuse_request(peer, action, reason)`, `publish_session_value(key, value)`, `session_value(key)`. A
  user asks, the host decides, everyone sees the result
  ([rules](architecture/62-deterministic-runtime-and-async-boundaries.md#scripts-in-a-network-session)).
  `cmd("SignIn", #{})` lets the user prove a Solana wallet to the host ([sign-in](../crates/lunco-sign-in/README.md)).
- **Mission progress**: `fn mission_progress() { #{ id: "survey-v1", save: true, restore: true } }` keeps finished objectives between runs. Change the id
  when objectives change meaning. `mission_checkpoint_write`, `_read` and `_clear` store a phase of your own.
- **Science**: `photo_from(vessel)`.
- **Tutorial HUD** ([`hud.rhai`](../assets/scripting/prelude/hud.rhai)): `hint`, `objectives_hud`, `guided_hud_actions`, `guided_hud_signals`,
  `spotlight`, `coach_step`, `focus_panel`. `coach_step` only shows a step; `on_event` advances it, on events such as `cmd:<Name>` or a simulation event.
  A `cmd:` event has `peer` only when a user on another computer sent it. Show key names with `input_hint(...)`.
- **Text for a panel** ([`hud.rhai`](../assets/scripting/prelude/hud.rhai)): `fixed_text(1.5, 2)` is "1.50", `mission_clock(3661.0)` is "T+01:01:01". `()` gives "-".
- **Window input** for tests: `input_key_press`, `input_click`, `input_pointer_move`, `input_scroll`, in logical window pixels. They use the app's real event
  path, not the operating system's pointer.

**Routes.** [`route_follow.rhai`](../assets/scenarios/route_follow.rhai) follows an ordered USD route beside it. It visits points in order, on the sensor's enter
event, and keeps its progress when autopilot is switched off and on. React to `route_point_reached`.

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

```jsonc
RunScenario { target: <gid>, source: "...", params: #{ speed: 1.5 } }
```

```rhai
fn task(me, ctx) {
    let speed = if ctx.speed == () { 0.6 } else { ctx.speed };
    forever(once(|m| drive(m, speed, 0.0)))
}
```

`params` is a map and arrives as `ctx`; omitted means `#{}`. Choose defaults in the script. `param(id, key, default)` is different: it reads an attribute from USD.

## D. Sequencing (missions)

- **Task tree** ([`sequence.rhai`](../assets/scripting/examples/sequence.rhai)): return nested steps from `task(me, ctx)`.
- **Timeline** ([`timeline.rhai`](../assets/scripting/examples/timeline.rhai)): the mission as data. Each step has exactly one of `move_to`, `move_to_entity`,
  `possess`, `brake`, `cmd`, `emit`, `wait`, `wait_event`, `set_ports`, `wait_ports` or `release`, and may have a `name` and a `timeout`. Run it with `RunTimeline`, or store it with `RegisterTimeline` and run it with
  `RunStoredTimeline`.

A reactive program:

```rhai
fn task(me, ctx) {
    reactive_sel([
        seq([check(|m| obstacle_ahead(m, 8.0)), once(|m| brake(m))]),
        forever(step(|m| nav_to(m, [120.0, 0.0, 50.0], 0.7, 3.0), |m| false)),
    ])
}
```

## Limits and reserved words

Every script runs under the same limits. They cannot be changed by a setting.

| Limit | Value | Counted over |
|---|---|---|
| Text | 64 KiB (65,536 bytes) | all texts inside one value together. `this` is one value, so the whole state of a program counts |
| List | 10,000 items | all lists inside one value together |
| Operations | 1,000,000 | one call of a hook or of a task leaf; 100,000 for a one-shot snippet on the world |
| Calls | 64 levels | functions that call each other |
| Expression | 64 levels outside, 32 inside a function | nested brackets and operators. Give parts a name |

An error about a limit names the function, the limit and the members of `this` that hold the most. Rhai gives no line for it and `try` cannot catch
it. Keep long texts and tables out of `this`: split a document, or read it again when it is needed.

Rhai reserves some words that it does not use. None can be the name of a variable or a function: `match`, `shared`, `use`, `with`, `is`, `module`,
`package`, `static`, `var`, `new`, `case`, `default`, `void`, `null`, `nil`, `spawn`, `thread`, `go`, `sync`, `async`, `await`, `yield`, `goto`,
`super`, `public`, `protected`.

## E. Tools (shared libraries)

A tool library is a named set of functions, called as `libname::fn(...)`. Put a file in [`assets/scripting/tools/`](../assets/scripting/tools) or in
`<twin>/tools/`, or send `RegisterToolLibrary { name, source }`. A library may `import "other_tool" as other_tool`. A scenario that needs a tool before its first
hook imports the `lunco://` address
([rules](architecture/56-asset-resolution-and-cache.md#rhai-imports-use-the-shared-asset-identity)).

A program and a library must not both define and call a function of the same name and argument count: Rhai may run one for the other. Loading
the program logs a warning that names both. Rename the function in one of them, and give private helpers of a library a prefix.

`ListToolLibraries` and `GetToolLibrary { name }` show what is installed and from which scope. The active Twin wins over the application, and the application over the
engine.

A network client receives the `tools/*.rhai` files of the host's Twin with the scene, checked against the host's list, and they leave with it. While that scene is open they
take the place of the client's own Twin. An import that names neither a file beside the script nor a library is the finding `script-library-missing` in Diagnostics, on every
computer where it happens.

| Library | Use |
|---|---|
| `assets` | `assets::request(id)`, `assets::bake(id)`, `assets::bake_scope(scope)`, `assets::request_recommended(scope)`; state from `ListDatasets` |
| `authoring_session` | [one contract for all formats](#one-editing-contract-across-formats) |
| `assembly_edit`, `assembly_builder`, `component_editor`, `assembly_audit`, `assembly_ui`, `model_authoring` | USD assemblies, below |
| `modelica_editor`, `sysml_editor`, `rhai_editor`, `editor_workflow` | edits and checkpoints of open documents |
| `physics_acceptance` | contact, motion, settling and joint checks for tests |
| `formation`, `survey` | example behaviours |

## Model and assembly authoring (human and AI)

Edit USD only through these libraries. They read composed facts, return typed operations and commit them through the document journal. Always keep the document id,
root path, edit target and generation of the read: a stale generation is refused.

```rhai
let context = model_authoring::model_context(doc, root, "@root@");
let ready = model_authoring::readiness_report(doc, root, "@root@", policy);
let recipe = model_authoring::scene_recipe(doc, "@root@", scene, context.generation);
let graph = model_authoring::port_graph(doc, root, "@root@");
let wires = model_authoring::wiring_plan(doc, "@root@", root, connections, context.generation);
```

- `model_context` reads one assembly: children, references, variants, frames, bodies, joints, ports and available actions.
- `readiness_report` checks it against your Twin's policy. `not_requested` is not a pass.
- `scene_recipe` returns operations for assemblies, terrain, cameras and initial state. Routes and programs come back as hand-offs.
- `wiring_plan` checks paths, direction and type, then returns `SetConnection` operations. A Modelica output is connectable only when the component prim declares the matching
  `outputs:<name>`.
- `publish_component` checks a finished component and returns metadata operations and a Save-As command. It never saves by itself.

Review the operations, apply them, then read the new generation.

### One editing contract across formats

```rhai
let state = authoring_session::inspect("sysml", sysml_doc);
let dry = authoring_session::plan("sysml", ops, "update contract", state.generation);
let applied = authoring_session::apply(
    "sysml", sysml_doc, ops, dry.label, dry.parent_generation);
let checked = authoring_session::checkpoint("sysml", sysml_doc);
```

It is the same for USD, Modelica, SysML and Rhai. `plan` changes nothing. `capabilities(domain)` lists the verbs, and `undo` and `redo` take the same document id. Shaders have no
document adapter.

### Explicit USD assembly editing

To edit with a person watching, follow the [assembly editor runbook](../skills/edit-usd-assembly/SKILL.md).

```rhai
let doc = 3;   // from ListOpenDocuments
let before = assembly_edit::describe(doc);
let changed = assembly_edit::transform(
    doc, "@root@", "/Rover", [1.0, 0.0, 0.0], (), (), before.generation);
let metadata = assembly_edit::prim_kind(
    doc, "@root@", "/Rover", "assembly", changed.data.generation);
```

- `new_document`, `open`, `fork_document`, `save_document`, `save_as_document`, `close_document` and `discard_document` manage documents. They are asynchronous.
- `transform`, `attribute`, `schema`, `variant`, `relationship`, `connection`, `references`, `payload`, `active`, `add_prim`, `remove_prim`, `move_prim`, `default_prim`, `prim_kind` and
  `keyframe` make one change each. `batch` makes one undo step of many.
- `propose` → `review_session` → `review_proposal` or `commit_proposal` is the reviewed path. The commit checks the generation, layer and file again; stale work is a conflict.
- `attach_component`, `detach_component` and `attach_program` change mounts and programs. Hierarchy alone does not attach a moving part: it needs a body and a joint.
- Nothing saves by itself. `editor_workflow::after_edit(doc)` waits for the projection and lints; it saves only when the Twin sets `usd.editor_autosave = true`.
- An edit of a component updates the open assemblies that use it. The `usd.component_refresh` hook can return `propagate`, `defer` or `reject` for each of them:

```rhai
bind_policy("usd.component_refresh", "decide_refresh", #"
    fn decide_refresh(facts) { #{ action: "propagate" } }
"#);
```

### Semantic assembly construction

`assembly_builder` turns intent into operations. All planners are listed in the
[planning helpers](../skills/edit-usd-assembly/references/planning-helpers.md).

```rhai
let bundle = #{
    units: "m",
    dimensions: [1.2, 0.8, 0.05],
    geometry: [
        #{ name: "Panel", kind: "Cube", size: 1.0,
           render: true, collision: true, material: "/Assembly/Looks/Panel" },
    ],
    mass: #{ value: 2.0, center_of_mass: [0.0, 0.0, 0.0], diagonal_inertia: [0.2, 0.3, 0.4] },
    frames: [#{ name: "Mount", role: "attachment", mount_kind: "panel" }],
};
let facts = assembly_builder::component_bundle_facts(bundle);
let plan = assembly_builder::component_bundle_plan("@root@", "/Assembly", "Panel", bundle);
let proposal = assembly_edit::propose(
    doc, #{ Assembly: () }, "Create panel", plan.ops, generation);
```

- Units are metres. A plan never guesses a body, joint, material or socket, and refuses ambiguous input before anything changes.
- Load a reference and change its variants in two proposals: the children must exist first.
- `extrude_profile(points, length, plane)` makes a prism from a strictly convex profile. There are no Booleans, fillets or concave profiles.
- Mission-specific builders belong in the owning Twin.

### Reading and checking an assembly

| Need | Use |
|---|---|
| One prim | `QueryUsdPrim`, with `topology: true` for parts, joints and `diagnostics`, `collision_bounds: true` for the collider envelope |
| Several prims at one generation | `QueryUsdPrims`. One missing path fails the whole request |
| Measured distances and extents | `authoring_measurements::requirement_report(doc, checks)`; `findings` lists failed and unavailable checks |
| Joints, mounts, mass, colliders | `assembly_audit::topology_report`, `mount_contract_report`, `joint_frame_report`, `body_joint_coverage_report`, `collider_mass_report`, `physicality_report`. All take `doc` first; `()` means the live scene |
| Clearance of boxes | `assembly_audit::oriented_box_clearance`: a conservative bound, not a mesh distance |
| Mesh collider modes | the `AvianMeshCollisionApproximations` query. `none` supports only static and kinematic bodies |
| Exploded preview | `assembly_edit::preview_explode_enable`, `_update`, `_reset`; never changes USD |
| What the editor shows | `InspectUsdViewport`, `InspectUsdSelection`, and `assembly_ui` to open panels |

## F. Policy hooks (decision functions)

A hook is a decision that the engine asks a script to make, such as `control.authority.take`. `list_hooks()` shows each one with its parameters and output, and `policy_status()` what
is installed. `bind_policy(id, entry, source)` replaces one for the current session, and a Twin's policy manifest does it permanently. See
[hook policies](architecture/hook-policies.md) and, for trusted native code, [native providers](architecture/native-hook-providers.md).

## G. Authored controllers & control authority

A vessel that flies itself has its control law in Modelica, its events in Rhai and its wiring in USD. Follow
[`authoring-vessel-controllers`](../skills/authoring-vessel-controllers/SKILL.md).

> [!IMPORTANT]
> **Claim a vessel before you command it.** Its `piloted` port selects the source of the setpoint: 0 is its own guidance, 1 your stick. While nobody has claimed it, writes to its
> `external_*` ports are dropped without an error and it follows its guidance. A vehicle that "ignores the throttle" is almost always unclaimed.

```rhai
claim_control(me);          // no camera or avatar needed, also headless
drive(me, 0.5, 0.0);
release_control_claim(me);
```

`cmd("AcquireControl", #{ target: me })` also links the avatar and camera. `piloted` becomes 1 at the first accepted input, and stays so until release. `follow(entity)` moves only the camera.

## I. Persistence

- **Scenario**: a `LunCoProgramAPI` child prim ([example](#persist-it-in-the-scene)). Per-instance settings are `custom float lunco:param:<key>` attributes.
- **Tool libraries**: `<twin>/tools/*.rhai`.
- **Timelines**: `<twin>/timelines/<name>.json`, written by `RegisterTimeline`.
- **Model events**: express the condition as a 0/1 Modelica output and connect it to `inputs:trigger` of a `LunCoEvent` prim with `lunco:event:name`. Thresholds and hysteresis stay in the
  model.

## J. Introspection & discovery

| Query | Answers |
|---|---|
| `ScriptStatus { target }` | is it healthy: state and located errors |
| `ScriptInspect { target }` | what is it doing: `this`, hooks, generation, access plan |
| `ScriptComplete { prefix, limit }` | functions and commands by prefix |
| `ScriptingCatalog` | everything callable; pass `sections: ["commands", "queries"]` from a script |

## L. Networking & determinism

A scenario runs on the host, or in the standalone app, unless it declares `@peer client` or `both`. Clients receive the resulting state. Use `dt`, `sim_tick`, `elapsed_seconds` and `rand()`,
never the computer's clock. Every function that a script can call for simulation gives the same bits on every computer; `**` is the exception.

## M. Running a scenario

| Way | How |
|---|---|
| HTTP | `{"type":"ExecuteCommand","command":"RunScenario","params":{"target":<gid>,"source":"<rhai>"}}` |
| MCP | the `run_scenario` tool |
| A file asset | `RunScenarioAsset` |
| One expression | `RunRhai { code }` |
| A tool function | `RunRhaiTool { tool, args }` |
| Control | `SetScenarioPaused { target, paused }`, `StopScenario { target }` |

Many runs: [a Modelica parameter sweep](../skills/run-modelica/SKILL.md#worked-example-a-parameter-sweep) or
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
| [`tools/assembly_builder.rhai`](../assets/scripting/tools/assembly_builder.rhai) | plans for frames, shapes, bodies, joints, mounts and referenced components |
| [`tools/formation.rhai`](../assets/scripting/tools/formation.rhai) | a tool library (formation flying) |
| [`tools/survey.rhai`](../assets/scripting/tools/survey.rhai) | a custom tool library (survey pattern) |

## O. HTTP, data files and datasets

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

## P. Command-line tools

`luncosim run FILE.rhai [ARGS…]` evaluates one Rhai file from its first line to its last and exits. It starts no
simulation, window or port. Use it for scripts that generate files, above all the scenes of a Twin.

```sh
luncosim run tools/build/scenes.rhai sim/scenes
```

Such a script has the language, the maths, the vectors and the `parse_json` and `parse_toml` of every script. It has no
`cmd`, `query`, hooks or prelude. These functions exist only here:

| Function | Does |
|---|---|
| `args()` | the arguments after the file, as a list of strings |
| `exit()`, `exit(code)` | ends the tool with 0, or with a code from 0 to 255 |
| `read_text(path)` | the UTF-8 text of a file |
| `write_text(path, text)` | writes a file whole or not at all and makes its folders; returns a list of warnings |
| `file_exists(path)` | whether a file or folder exists |
| `list_files(path)` | the sorted names in a folder; the name of a folder ends with `/` |

`print` writes to the standard output. The exit code is 0 at the last line, 1 when the script fails and 2 when the command
line is wrong. An error names its file, line and column, and the calls that led there.

A function sees a top-level `const` of its file by its name. To index a constant list or map, or to call its methods, write `global::`:
`global::SIZE[1]`, not `SIZE[1]`.

**Files.** Paths are relative to the folder of the Twin: the nearest folder above the script with a `twin.toml`, or the
script's own folder when there is none. The current folder of the shell does not matter. Absolute paths, `..`, links that
lead out of that folder, `.lunco/` and `.git/` are refused.

**USD.** `write_text` to a `.usda` or `.usd` file first parses the text and composes it at its place, as `WriteUsdLayer`
does. A syntax error, a missing referenced layer or a missing target prim is an error, and the old file stays. So write
a layer before the one that refers to it. An application that has the file open is not told.

**Imports.** `import "shapes" as shapes;` loads `shapes.rhai` beside the importing file. `twin:/…` starts at the folder of
the Twin and `lunco://…` at the shipped assets. Other Twins and the names of tool libraries are not available.

**Limits.** A tool gets more room than a script of a simulation, but not without end: 5 billion operations, 64 MiB for one
text, 2 million list items and 4 million points of a mesh. The numbers are in `lunco_hooks_rhai::tool_limits`. Rhai
measures a list each time it is changed, so a loop that adds many thousands of points to one list is slow; use the methods
of a mesh, which run in Rust, or several short lists.

**Where to keep them.** Use a folder such as `<twin>/tools/build/`. A `.rhai` file directly in `tools/` is registered as a
[tool library](#e-tools-shared-libraries) of the simulation. `luncosim --validate` checks the syntax of a command-line
tool and warns that the functions of this chapter are unknown.

### Writing scenes

[`lib/usd_write.rhai`](../assets/scripting/lib/usd_write.rhai) writes USD text. Lengths are metres, Y is up:

```rhai
import "lunco://scripting/lib/usd_write.rhai" as usd;

let m = usd::mesh();
m.box([0, 0.5, 0], [1, 1, 1]);
m.lathe([[0.4, 1.0], [0.2, 1.6]], 24);
let body = usd::looks("/Crate", [usd::surface("Steel", [0.6, 0.6, 0.6], 0.8, 0.4)])
    + usd::mesh_prim(m, "Body", "/Crate/Looks/Steel", #{ smooth: true });
write_text("sim/components/crate.usda", usd::layer("Crate", usd::prim("Xform", "Crate", body), "A crate."));
```

| Function | Gives |
|---|---|
| `num(x)`, `exact(x)`, `vec(list)`, `indent(text[, levels])` | a number with five decimals, one with all digits, a tuple, moved text |
| `prim(kind, name, body[, #{ api, refs, over, meta }])` | a prim |
| `xform(#{ t, r, s })`, `bind(material)` | translate, rotateXYZ in degrees and scale; a material binding |
| `layer(root, body, doc)` | a whole layer |
| `mesh()`, `mesh_prim(mesh, name, material[, #{ smooth, collide, extra }])` | an empty mesh; its prim |
| `truss(mesh, corners, y0, y1, step, leg, brace)` | adds a lattice mast to a mesh |
| `surface(name, color[, metallic, rough])`, `emissive(name, color[, glow])` | a material for `looks` |
| `looks(path, materials)` | the scope `Looks` with its materials |
| `lamp(name, at[, #{ lumens, reach, color }])` | a lamp that lights its surroundings |

The head of the file lists the methods of a mesh. A mesh is a handle: a function that gets one adds to the same mesh.
The text of a call never changes without a change of
[`test_usd_write.rhai`](../assets/scripting/tests/command_line/test_usd_write.rhai), so a Twin can compare its generated
files. Start a new Twin with generated scenes from the starter
[`generated`](../assets/starters/generated/README.md): `CreateTwin { path, starter: "generated" }`.
[`examples/summit_line`](../assets/scripting/examples/summit_line/build.rhai) builds three layers of a power line.
