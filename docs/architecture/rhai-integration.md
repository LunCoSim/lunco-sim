# Rhai Integration Design — scripting & scenarios

> Status: Active · Audience: contributors on `lunco-scripting-rhai-runtime` and the scenario runtime
>
> The *how-to* is [`../scripting-guide.md`](../scripting-guide.md); this is the why.

Rhai drives scenarios — *"rover moves along a path via checkpoints, loads next
goals"* — and, more broadly, **manipulates every object in the sim (Twin, USD,
Modelica, cosim, scene, vehicles) from script.** The production application
enables the Rhai runtime by default; the language-neutral host can also be
built script-free, with optional Python, and for `wasm32-unknown-unknown`.

> **Authoring a scenario?** Read the **[Scripting Guide](../scripting-guide.md)** —
> a task-oriented how-to. This document is the architecture + design rationale.

### Capabilities

- **Scenario parameters** — `RunScenario { …, params }` accepts one natural
  typed object and passes it as the explicit `ctx` argument; one source serves
  many independently configured entities.
- **Lifecycle** — `on_stop` teardown hook (hot-reload / detach / despawn) +
  `SetScenarioPaused` / `StopScenario`. The lifecycle lives in a **language-neutral
  driver** (`scenario.rs`, `ScenarioRuntime` trait) over a **native world bridge**
  (`lunco-scripting-bridge-core`, `ValueBuilder` — no JSON on the read path); rhai is one
  backend, Python can implement the same traits.
  Domain-specific verbs are installed by the production spatial, time, and USD
  bridge adapters, keeping their physics/celestial/time-domain and document
  closures out of the neutral mechanism package while preserving the public
  script surface.
- **Introspection** — `ScriptStatus` (compile/runtime health) + `ScriptInspect`
  (live `this` state, defined hooks, generation, running/paused and the admitted
  `access_plan`). `access_plan` is a typed read-only projection of
  `SimulationBarrierParticipants`: global plan revision, declared Modelica
  participants, directional entity reads/writes, and broad query reads. IDs are
  sorted API identities; a missing, failed or retired plan is `null`. Missing
  live identities in an admitted plan produce an inspection diagnostic.
  These grants authorize access; they do not prove an observed signal or force
  transfer. Repeated admission of an existing grant leaves the revision stable;
  replacement, extension and retirement advance it.
- **Authoring catalog** — `ScriptingCatalog` aggregates the full callable surface
  (verbs/hooks/prelude/tools/commands/queries). Rhai callers use bounded
  `ScriptComplete { prefix, limit }` queries over the same owner; a full catalog
  value can exceed the shared sandbox size limit.
- **Browser tool surface** — `lunco-web` exposes `mountRhaiTool`, which mounts a
  trusted HTML fragment and stylesheet and routes explicit `data-rhai` actions
  or `application/rhai` script blocks through the existing `lunco_rhai` bridge.
  HTML/CSS is presentation; Rhai remains policy and the typed command bus remains
  the only engine mutation boundary. Native editor panels remain egui panels.
- **Timeline storage** — `RegisterTimeline` / `RunStoredTimeline` +
  `ListTimelines` / `GetTimeline`; typed step data is persisted as Twin files
  under `<twin>/timelines/*.json`, selected by the active Twin's Rhai loading
  policy, and passed to Rhai through scenario context.
- **USD-embedded scenarios (load)** — a `LunCoProgramAPI` child prim naming a `.rhai`
  (`info:implementationSource = "sourceAsset"` or `"sourceCode"` authored in place)
  auto-attaches + runs on spawn.
- **Execution scope** — host/standalone scenarios run authoritatively. A
  client-targeted scenario may run for local presentation and prediction, but its
  `cmd()` calls are limited to registered client-local commands or
  ownership-gated predictive controls; direct reflected writes, structural
  edits, and policy changes are rejected.

Python currently supports only the optional one-shot `RunPython` command. The
`python` feature gates the PyO3 module, `.py` asset loader, status resource, and
execution systems; a build without it cannot execute or register Python
participants. Python does not implement `ScenarioRuntime` or execute
`ScriptedModel` lifecycle hooks; Python scenario lifecycle support remains
explicitly planned in `lunco-scripting/src/scenario.rs`.
The native shared-library probe is lazy: the scripting plugin keeps Python
`Uninitialized` until a Python command or participant needs the runtime. A
Python participant then resolves availability at the USD bind seam;
an unavailable interpreter is reported as a terminal participant error.

### Unified document authoring

Interactive source/assembly edits use one `lunco-doc` document contract rather
than a separate editor state per format. `authoring_session.rhai` is the
policy-facing facade: it discovers capabilities, validates a pure dry plan,
submits one generation-checked group, and runs a domain checkpoint. USD,
Modelica, SysML/KerML, and Rhai each provide a thin typed adapter for their
parser/projection semantics; the adapters share identity, journaling,
undo/redo, save, and lifecycle commands. This keeps high-level policy and
requirement decisions hot-reloadable in Twin Rhai files while Rust retains the
small invariant kernel (identity, UTF-8/range checks, atomic history and
storage). WESL remains renderer-owned until it receives the same document
adapter; generic tools must not write shader files directly.

`InspectScriptDocument` and `ApplyScriptOps` provide the source-backed Rhai
adapter; `InspectSysmlDocument` and `ApplySysmlOps` provide the corresponding
SysML/KerML adapter. Both accept only explicit document ids and optional
generation cursors, so a script policy cannot accidentally edit the active tab
or apply to a stale snapshot.

### Native math values and boundary lowering

The common Rhai engine registers the simulator's existing `bevy::math` values
directly: `DVec3` is exposed as `Vec3` and `DQuat` as `Quat`. This is a type
registration, not a second tuple/vector implementation. Constructors and math
operations (`vec3`, `quat`, `vadd`, `vsub`, `vscale`, `vcross`, `vdot`, `vlen`,
`norm_squared`, `vnorm`, `qrot`, quaternion multiplication/inversion, and
XYZ-degree Euler conversion) execute in Rust/glam and validate finite,
non-degenerate inputs.
Native values are immutable from Rhai properties; invalid construction or an
overflowing operation is a script error at the call site.

Existing `[x, y, z]` and `[x, y, z, w]` values remain the explicit interchange
form for authored USD literals, JSON command/query parameters, telemetry, and
legacy scenarios. `world_pos3`, `world_forward3`, and
`world_rotation_quat` opt into the native path; `vec3_array` and `quat_array`
perform the one intentional lowering when a value crosses a wire/report
boundary. The bridge recursively lowers these native types to JSON and rejects
unknown custom values instead of converting them to `null` or a display string.

Scalar functions keep Rhai's names (`sin`, `cos`, `exp`, `ln`, `sqrt`,
`atan(x, y)`, `hypot(x, y)`, and related functions).
`lunco_hooks_rhai::register_value_functions` replaces those that would call the
C library of the computer with ones that give the same bits on every computer,
and adds `pow(x, y)`.

**The operators `**` and `**=` are deprecated; write `pow(x, y)`.** Rhai
calculates them itself with the C library and does not look for a registered
function, so their last digit depends on the computer. They still work;
`--validate` reports each use as a warning. `pow` takes integers and decimal
numbers. With two integers the result is an integer; a negative exponent or a
result that does not fit is a script error. Domain-specific checked operations belong in
the shared Rust math surface; sequencing, frame policy, and requirement
decisions remain authored Rhai.

---

## Running scenarios

**Principle:** core = mechanism, rhai = ALL policy (objectives, navigation,
behavior trees, sequencing live in hot-reloadable `.rhai`, never compiled in).

### How to load & run a scenario

A scenario is a `.rhai` program with lifecycle hooks. Attach it to any entity:

- **API / MCP / scripts:** the `RunScenario { target, source }` command
  (`crates/lunco-scripting-rhai-runtime/src/commands.rs`). MCP tool: **`run_scenario`**
  (`mcp/src/index.js`). HTTP: `{"type":"ExecuteCommand","command":"RunScenario","params":{"target":<gid>,"source":"<rhai>"}}`.
  Idempotent + **hot-reload**: re-running on the same entity recompiles in place
  (bumps `ScriptDocument.generation`).
- **One-shot eval (no attach):** the `RunRhai { code }` command — runs with full
  World access in the bounded FIFO `Repl` cycle. At most one request executes
  per `Update`, each invocation is limited to 100,000 Rhai operations, and a
  full 64-request queue rejects new work with a terminal error. Stdout is
  returned in the original deferred response. Admission captures the active
  workspace Twin, including an explicitly empty workspace. Deferred code is
  rejected if that workspace identity changes before evaluation; its execution
  context is `Application/Repl/Evaluation` for external submissions. Nested
  Rhai work retains its caller's complete typed invocation context.
  `command_result(id)` accepts native unsigned command IDs and non-negative
  Rhai integer literals; negative IDs report an evaluation error.
- **Structured UI tools:** `RunRhaiTool { tool, args }` and
  `RunRhaiToolHook { tool, hook, args }` enqueue typed calls in a bounded UI
  queue. The exclusive drain runs after Bevy picking in `PreUpdate`, before
  fixed simulation, and admits a bounded batch per application frame (one by
  default). Its capacity is independent of the REPL queue, so general `RunRhai`
  work cannot delay or consume admission for pointer and menu hooks. These calls
  return `CommandOutcome::Pending` at admission; `command_result(id)` remains
  pending until execution or owner retirement records the terminal outcome.
  A hook that returns a `cmd()` result ends with it: `ok: false` fails the call
  with its `error`, and a pending result keeps the call pending until that
  command has its outcome.
  A `cmd()` of a command the window World owns is also `pending`: the command
  route records the owner's outcome under the same id and announces it with
  the ordered `command_settled` event, whose value is
  `#{ id, command, ok, status, error }` (`error` only for a refusal or
  failure). A scenario keeps the id, subscribes to `command_settled` and
  handles the outcome in `on_event`; `command_result(id)` holds the same
  result, with `data`, from that event on. The route also reports a refusal or
  failure once: a warning and the `routed-command-failed` runtime error, which
  Recent Events shows.
  `RunRhai` uses the same admission/result contract and the dispatcher's deferred
  correlation scope. Admission failures return terminal results before queued
  execution. These calls
  resolve the registered tool and capture its actual `ToolScope` from one
  registry snapshot and pin the committed scene generation. The registry owns
  name-keyed layers, so dispatch resolves only the requested name. Discovery
  traverses those registrations using the same scope precedence. A pending or active
  scene transition rejects interaction admission. Before execution, that exact
  generation must still be current. A Twin registration supplies its stable owner even when
  `owner_twin_id` is omitted. An explicit interaction owner and a typed Twin
  caller must agree with that registration. Before dispatch, the owner must
  still be active and the visible tool must still belong to the admitted scope;
  a lower-scope definition or another Twin's same-name tool cannot receive the
  old request. External application tools use `Application/Ui/Evaluation`;
  an explicit Twin flow uses a Twin route. Nested calls retain the originating
  route, phase, clock samples, sequence, producer stamp, actor, authority and
  client-local restriction through the typed `CommandOrigin::Rhai` and
  `WorldScriptExecution` admission snapshot. Queue placement never reclassifies
  a stop or simulation invocation as UI/REPL evaluation. Synchronous nested
  world evaluation restores the entire caller bridge state on return. A workbench
  menu captures that flow owner at selection time. Twin tool-flow routes use
  the committed scene generation (zero only when no scene has committed).
  Nested Twin-route snippets retain and validate that same generation; scene
  transitions retire them along with queued tools.
  `TwinClosed` removes its queued tool calls and snippets immediately, without
  waiting for Rhai readiness, and completes deferred results as
  `CommandRejected`. Callback invocations carry their `ToolHookBinding`
  value; its scene lifetime, Twin, and tool scope are checked before execution.
  `SceneTeardown` retires queued tools and nested Twin-route snippets through
  the same terminal-result owner. The registration itself keeps its declared
  application or Twin lifetime.
  Drain-time ownership rejection uses the same terminal
  result and a concise warning. Application-owned calls retain their own
  lifetime within their admitted scene. Persistent UI callbacks supply an explicit
  `RunRhaiToolHook.binding` lease (`ToolHookBinding`), carried by value so it
  crosses between Worlds. The publishing surface keeps the lease on its own
  entity and dispatches only while it is live; replacing or tearing down the
  surface despawns it. Admission checks the binding's endpoint, tool scope,
  Twin, and scene lifetime; an omitted request owner is supplied by the
  binding. Execution revalidates the tool scope, Twin, and lifetime. A popup
  selection dispatches an `Invocation` binding selected from its surface
  lease. `SceneTransitionStarted` retires queued tools without waiting for
  interpreter readiness. Ordinary tool calls omit the binding and retain the same
  scene/registration/ownership checks. General
  `RunRhai` remains in the bounded FIFO `Repl` cycle in `Update`. Tool
  arguments use `TelemetryValue` and are
  converted directly to native Rhai values at the backend boundary. Scene click
  contexts include `button` (`primary`, `secondary`, or `middle`) so the Rhai
  tool owns button-specific policy; adapters never build source snippets or
  JSON literals for tool arguments.
  Scene-pointer observers determine ownership from the picked hit and the
  viewport-aware chrome capture. `EguiFocus` is published after picking, so
  its pointer bit can still describe the previous cursor location when the
  cursor first leaves a popup; it must not reject a valid scene hit. A consumer
  that needs the first position sample on scene entry handles `PointerEnter`
  as well as `PointerMove`. Continuous pointer-move hooks are opt-in through
  `SetScenePointerMoveHook { doc_id, interaction_id, tool, hook, context }`:
  one interaction owns a document at a time, `interaction_id` identifies that
  owner during cleanup, and `context` is a typed string map merged with each
  coalesced sample. Scene clicks include the same subscription as
  `active_pointer_move { interaction_id, tool, hook, context }` when their
  document has an active interaction. Policies use this owner context to
  commit placement; idle clicks do not discover interactions by traversing USD.
  `ClearScenePointerMoveHook { doc_id, interaction_id }`
  cannot clear a different interaction. Each subscription owns a scene-bound
  `ToolHookBinding` surface lease and dispatches each sample only while that
  lease is live. Refreshing its context replaces the lease, and clearing or
  retiring the subscription despawns it, so later samples stop. Twin cleanup
  uses the admitted subscription owner even after workspace documents are removed.
  New subscriptions reject during stop hooks or scene transitions; cleanup
  remains idempotent. With no active subscriptions, the
  viewport drops pending samples before resolving scene identity. When another
  document is subscribed, unmatched hits are discarded after the lightweight
  document lookup and before coordinate conversion, terrain raycasting, or
  Rhai. This keeps passive camera and avatar input out of the tool-hook queue
  in every model. The generic UI adapter owns this document-scoped mechanism; authored
  tools choose when to subscribe and what the hook does. Registration rejects
  unopened documents, invalid hook signatures, empty identity, and a competing
  interaction identity or tool/hook. Subscriptions end on owner-matched clear,
  document or Twin close, and scene teardown. The production `route_interaction`
  gate exercises the subscribed preview and verifies that it changes only the
  transient view transform.
  Primary-button drags in the main 3D view go to `scene_interaction::on_drag`
  (`scene_drag.rs`). A press is a drag once it travels the
  `ScenePointerDrag::threshold` (6 logical px); its release is then not a
  scene click. The hook receives `phase` (`start`, `move`, `end`, `cancel`),
  `start`, `position`, `min` and `max` in the viewport coordinates of
  `viewport_position(id)`, `alt`/`shift`/`ctrl`, `pointer_intents` and
  `scene_interaction_mode`; `end` adds `candidates`, every visible
  `SelectableRoot` as `{ entity_id, position, mobility, nested }`. A press is
  never a scene drag when it starts over UI chrome, while a cursor mode or
  pointer-move interaction is active, while a gizmo handle is dragged, or when
  the look button is the primary button; such an owner taking the pointer, or
  Cancel, delivers `cancel`. `SetViewportRect { key, rect }` draws a keyed
  screen rectangle (empty `rect` clears) until scene teardown. The policy owns
  the box: the production `box_select` editor gate checks Replace, Shift
  extend, Ctrl remove and that a drag is not a click.
  `viewport_position(id)` is where the window draws the entity, in logical
  pixels. On a host whose window is another World the call asks the window, so
  it is `()` until the window has drawn a frame for the request: put
  `wait_until(|m| viewport_position(id) != ())` before a one-shot read. It is
  also `()` while the entity is hidden or not in front of the camera; an entity
  outside the viewport keeps its outside coordinates.
- **Direct (code/tests):** insert a `ScriptDocument` into `ScriptRegistry` +
  attach `ScriptedModel { language: Rhai, document_id }`.

### Lifecycle hooks (per-entity runtime, `lunco-scripting-rhai-world/src/world_bridge.rs` `tick_rhai_scenarios`)

```rhai
fn task(me, ctx) { ... }            // builds the native task tree once
fn mission(me, ctx) { ... }         // optional objective declaration
fn on_start(me, ctx) { ... }        // optional setup after (re)compile
fn on_event(me, evt, ctx) { ... }   // optional next-scenario-pass event reaction
fn on_stop(me, ctx) { ... }         // optional teardown
```

Attachment removal stops execution during the removal flush, including API
scripts attached to scene hierarchy entities. During reload this precedes final
scene resource resets. Independent source documents remain open until their
document owner closes them; they do not keep a removed host's program running.

State rule (rhai-specific, important): script `fn`s are **pure** — an indirect
task helper must receive its configuration as arguments. The native task kernel
owns the cursor, dwell timing, and event waits; user policy does not maintain a
second fixed-tick loop or cursor map. The `on_tick` hook is reserved for
authored test scenarios that sample state and publish a bounded verdict; it is
not part of the production mission contract.

### Structural invalidation in authored policy

Policy that reads USD topology on a fixed tick must use the owning document's
generation as its invalidation clock. The native `usd_document_generation(doc_id: u64)`
bridge reads `DocumentHost::generation()` directly; it does not serialize an
`InspectUsdDocument` response or wait for the asynchronous projection. A policy
may cache its route/component/relationship snapshot and refresh it only when
that generation changes. Runtime transforms, sensor values, and actuation stay
on their live per-tick paths because they are state, not structural invalidation.
Structural edits still go through the typed USD owner, which advances the same
generation and makes the cache refresh deterministic.

### Host verbs (the entire Rust-exposed vocabulary — `lunco-scripting-rhai-world/src/world_bridge.rs`)

| verb | channel | purpose |
|------|---------|---------|
| `usd_types_agree(source, sink)` → `bool` | pure | native Sdf attribute type agreement for a USD connection |
| `usd_document_generation(doc_id: u64)` → `u64 | ()` | read | read the authoritative USD generation as a cheap structural invalidation clock; detailed topology queries happen only after it changes |
| `cmd(name, #{params})` → `#{ id: u64, ... }` | write | fire ANY registered `#[Command]` by name (reflect dispatch via `ApiCommandEvent`); behind networking RBAC; host-authoritative. A command the window World owns returns `pending` and settles with the `command_settled` event |
| `command_result(id)` → `#{ id: u64, ... }` | read | read the result for an admitted or deferred command; the shared typed value adapter validates the identifier as `u64`, accepting native unsigned IDs and non-negative integer literals |
| `query(name, #{params})` | read | invoke a read-only structured provider; data is direct, no-data is `()`, errors are `#{ok:false,error}` |
| `query("CausalTrace", #{target: gid, correlation_id: id})` | read | inspect one semantic edge through its authored binding, selected port owner, USD/Avian admission, current measured channels, producer origin, and optional fixed-tick admission stamp |
| `world_pos(id)` → `[x,y,z]` | read | float-origin-correct world position |
| `world_forward(id)` → `[x,y,z]` | read | world heading (only read rhai can't derive itself) |
| `get(id, "Comp.field")` | read | generic reflected component-field read |
| `set(id, "Comp.field", value)` | local write | host-side tuning of a supported reflected field or canonical scalar co-simulation port; not a command-bus hold |
| `get_setting("Res.field")` / `set_setting("Res.field", value)` | read / local write | reflected resource access for host settings/configuration |
| `get_twin_setting("namespace.key")` / `set_twin_setting("namespace.key", value)` | read / persistent write | generic scalar policy in the active Twin manifest; no per-setting Rust binding |
| `get_exposure("namespace", "property")` | read | one raw value from the generic engine exposure registry; Rhai owns presentation policy |
| `find(name)` / `list_entities()` | read | entity lookup by canonical `Name` / enumerate with human-readable presentation labels |
| `sim_tick()` | read | current FixedUpdate tick |
| `emit(name, value)` | event | fire a `TelemetryEvent` on the shared bus |

Reflected `usize` settings retain unsigned integer values at the native value
boundary. A saved value can be passed directly back to `set_setting`, including
from a scenario stop hook; no string parsing or floating-point conversion is
needed. Reflected unsigned writes preserve range checks for narrower fields.

Everything else is **policy in rhai** — see the prelude
`assets/scripting/prelude/` (one file per topic): vector math, `distance`/`arrived`,
`steer_to`/`nav_to` (closed-loop steering), task-tree mission constructors,
`drive`/`brake`/`load_scene` wrappers. The prelude is loaded through the normal
authored asset pipeline (and the storage boundary for native synchronous
helpers). Editing an asset changes the runtime source without a Rust rebuild; a
missing or invalid source is reported and never replaced by stale compiled
policy.
USD scenario asset markers and pending policy sources carry typed Bevy
`AssetPath` values through the load boundary; native source admission follows
the [asset-owner contract](55-scene-addressing-and-roots.md#native-payload-and-source-admission).

`lunco-scripting-rhai-runtime` retires an attached program when a replacement
asset request reaches its host, before the replacement import graph completes.
The serial `PreUpdate` retirement system retains a native Bevy `QueryState`
for pending hosts. Bevy updates its archetype matches as the world changes;
the system reads current membership each pass and collects host identities
before lifecycle teardown mutates the world.
`RunScenarioAsset` rejects empty or whitespace-only source input before URI
conversion, asset loading or pending-host publication. A rejected request leaves
the attached program and its document intact.

NB: `goto` is a reserved word in rhai — the nav helper is `nav_to`.

The shared scene-selection package registers `InspectSelection` as a read-only
query provider for both GUI and headless hosts. It reports selected entity IDs,
the primary selection, stable USD paths, and stale-entry count, so Rhai tools
and GUI acceptance checks read the same selection resource instead of
maintaining a second state. Command-owned selection retains its USD paths
while ECS projections are rebuilt and reconciles them after the next stage
revision; selection is not authored into a transient USD prim.

### Events / pub-sub

`emit()` reuses the **`TelemetryEvent`** bus (observer-dispatched; YAMCS
mnemonic in `name`) — no new event type. External clients receive script events
via `SubscribeTelemetry` (`lunco-api` `executor.rs` + `subscription.rs`). Scripts
receive events via `on_event` on the next scenario pass: a running simulation
releases events whose recorded tick precedes current `SimTick` after
`SimTickSet`; while paused, the next `Update` pass delivers discrete events
without advancing the fixed tick. Inter-script interaction is bus-only
(isolated VMs); see §7f. Events emitted while a pass is delivering its
current batch remain queued for the following pass, so lifecycle hooks can
publish a readiness edge without losing it at the dispatch boundary. Every
event carries the simulator's `sim_secs` and `sim_tick` stamp; the absolute
`timestamp` is only the derived TDB epoch label. While the scene-readiness
lifecycle gate is closed, events are not buffered because no scenario can
consume them and the gated driver cannot drain them. Scene transitions also
clear pending events from the outgoing scene.

Initial scenario admission waits until all world and entity readiness holds
clear because a program can reference entities outside its own hierarchy. After
admission, a later entity hold idles scenarios attached in that subtree and
release resumes them without restarting. Fixed-step hooks run after
`SimTickSet`; event eligibility follows the recorded tick, and paused `Update`
delivery does not advance it.
New or restarted programs do not receive events accumulated before their
`on_start`; startup policy queries current state from its owning subsystem. For
sensors, use `SensorOccupants` in `on_start`.

### Examples

The route-point task in `assets/scenarios/route_follow.rhai` emits checkpoint
events. Under `assets/scripting/examples/`, `mission.rhai` reacts to events,
`mission_plan.rhai` declares a task tree, `robot_mission.rhai` resumes from
saved terminal objectives, and `script_first_robot.rhai` authors USD and
Modelica through explicit document IDs.

### Build notes / gotchas

- `lunco-scripting` is the language-neutral host and defaults to no interpreter;
  `lunco-scripting-rhai-runtime` is the production Rhai package installed by
  application roots. Python remains an independent opt-in backend.
- The scripting crate depends only on the transport-free `lunco-api` contracts;
  application roots add `lunco-api-transport` separately when they expose HTTP
  or the browser bridge.
- wasm needs `--cfg getrandom_backend="wasm_js"` (set by `build_web.sh`).
- A result-returning `#[on_command]` records its declared outcome in
  `CommandResults`: `Result<Ack, Reject>` is `rejected`, while
  `Result<Ack, String>` is `failed`. That resource must exist.

### Deferred (design-only / separate scope)

- ROS2 bridge (needs an `rclrs` transport crate) — seam ready, see §7d.
- Inspector/editor params UI (exposing `ScriptedModel` + doc source).

---

## 0. The key realization — the command bus is already the universal surface

The system already has a single, uniform manipulation API: the typed
`#[Command]` bus. ~90 commands span every subsystem, all are `#[reflect(Event)]`
(auto-discoverable), and **dispatch-by-name already exists** — `api_command_dispatcher`
(`crates/lunco-api/src/executor.rs:90-162`) deserializes JSON params into a
reflected struct and fires it with `ReflectEvent::trigger(world, &dyn Reflect, &type_reg)`.
HTTP and MCP are just two callers of this path.

**Therefore "manipulate everything from rhai" ≠ 90 bindings. It = ONE generic
bridge** (`cmd()` / `query()`) that reuses the reflect-dispatch and read-provider
paths. rhai becomes
a *third transport*. Every existing command — and every future one — is reachable
for free, with the same RBAC/authz gate the API already enforces.

Representative commands already covering the user's surface:

| Subsystem | Commands (file:line) |
|---|---|
| Rover/vehicle | `SetPorts` — writes named input ports (`throttle`/`steer`/`brake`); authored Modelica/Rhai programs publish final drive and wheel-heading outputs through the same generic port graph |
| Camera | `FocusTarget`, `FollowTarget`, `ReturnFromOrbit`, `MoveAvatarToCamera`, `SetCameraInput`, `SetCameraLookAt` (`lunco-camera-core/src/commands.rs`) |
| Control | `AcquireControl`, `ReleaseControlSource` (`lunco-control-core/src/commands.rs`) |
| Scene/USD | `LoadScene`, `ClearScene` (`lunco-usd-bevy-runtime-core/src/scene.rs`) |
| Scene editing | `SpawnEntity` (`lunco-core`); shared `MoveEntity`, `TransformEntity`, and `DeleteEntity` payloads (`lunco-scene-command-contracts`); runtime observers and other scene commands (`lunco-scene-commands`); `SetObjectProperty` (`lunco-scene-authoring/src/properties.rs`); `SelectUsdPrim` (`lunco-luncosim-edit-ui/src/selection.rs`) |
| USD geometry editing | `ApplyUsdOp` with `UsdOp::SetAttribute` (`lunco-usd-commands`) — standard USD attributes such as `point3f[] points`; the `gizmo` and `nurbs` Rhai tools are policy libraries over this typed command |
| Modelica/cosim | `CompileModel`, `SetModelInput`, run/step commands (`lunco-modelica-core/...`, UI adapters in `lunco-modelica-ui/...`) |
| Celestial | `TeleportToSurface`, `LeaveSurface` (`lunco-celestial-spatial/src/commands.rs`) |
| Scripting | `RunRhai`, `RunRhaiTool` (`lunco-scripting-rhai-runtime/src/commands.rs`); `RunPython`, `SetScenarioPaused`, `StopScenario`, and document history commands (`lunco-scripting/src/commands.rs`) |
| Reads | `ListEntities`, `DiscoverSchema`, `ReadPorts`, `CausalTrace`, `ReadExposures`, `GetReadiness`, and domain query providers (all use the tagged `ExecuteCommand` envelope where applicable) |

---

## 1. The capability surface (grounded)

The pieces that make "manipulate everything from rhai" work, and where each lives:

| Capability | Evidence |
|---|---|
| Universal command bus | ~90 `#[Command]`, `lunco-command-macro` |
| Dispatch-by-name (reflect) | `executor.rs:90-162` (`ReflectEvent::trigger`) |
| RBAC/authz on commands | `#[authz_target]` gathers each entity identity once across nested operations. The command owner validates repeated fields or conflicting operations. `SessionRegistry::may_possess` and sender identity govern access. |
| Stable entity ids | `GlobalEntityId(u64)` (`lunco-core/src/lib.rs:121`), `ApiEntityRegistry::resolve` |
| Scene/Twin/Modelica/cosim verbs | LoadScene/Spawn/SetObjectProperty/Compile/... |
| Sandboxed Rhai scenario runtime | `ScenarioDriver` owns the persistent per-entity engine and lifecycle caps |
| rhai → World access | `ScenarioRuntime` exposes host functions to rhai engine |
| Persistent script state across ticks | `this` map persisted on scenario entity across ticks |
| Temporal sequencing (wait/over-time) | Task-tree constructors in `prelude/tasks.rhai` (pure data), ticked NATIVELY on the `lunco-behavior` kernel (`lunco-scripting-rhai-core/src/task_tree.rs`) |
| Navigation: waypoints/goals/arrival/path-follow | `nav_to`, `drive`, task trees in `prelude/nav.rhai` and `prelude/tasks.rhai` |
| Entity identity | `find(name)` is a display-name lookup; `find_path(path)` requires a unique exact live USD-path match; use `find_path_in_stage(source_gid, path)` to resolve a unique entity inside the source entity's exact scene mount, excluding preview projections, before document association, or `find_path_in_document(doc_id, path)` for a unique projection in a document-owned live stage; `usd_path(id)` reads stable projected identity metadata |
| Timer "after N seconds" | `wait(secs)` / `wait_until(cond)` in the native task tree |
| Telemetry subscribe (events to script) | `on_event` hook and task `wait_for` delivery |
| Scene pointer | `scene.pointer` is raw observational picking context; `scene.activate` is emitted by the scene-leased interaction policy for an unclaimed plain simulation gesture after route and possession handling. Scenario interaction actions consume only `scene.activate`, whose context also carries `click_count` (2 for a double click) and `screen_position`. A plain primary drag in the simulation perspective is published as `scene.drag` with `phase` (`start`, `move`, `end`, `cancel`), `start`, `position`, `min` and `max` in viewport coordinates; `viewport_ray([x, y])` turns such a point into `#{origin, direction}` in the active frame, and `pivot_camera()` reads the planner camera (`SetPivotCamera`). Modified drags remain box selection. |

---

## 2. Architecture — two layers

```
┌─────────────────────────────────────────────────────────────┐
│ Layer B — Scenario Runtime (temporal: checkpoints, goals)    │
│   persistent per-scenario rhai (AST+Scope), host lifecycle   │
│   task(me,ctx) / mission(me,ctx) + lifecycle and event hooks    │
├─────────────────────────────────────────────────────────────┤
│ Layer A — Universal Bridge (manipulate everything, one-shot) │
│   cmd(name, #{params})  query(name, #{params})  find(name)   │
│   → ReflectEvent::trigger / ApiRequest, behind RBAC          │
├─────────────────────────────────────────────────────────────┤
│ rhai::Engine (sandboxed) + World access + native primitives  │
└─────────────────────────────────────────────────────────────┘
```

---

## 3. Layer A — the World bridge (manipulate everything)

### 3.1 Giving rhai access to the World
Scenario and command scripts run in an **exclusive system** (`&mut World`) and
expose the scoped world bridge for the evaluation duration. Reads run
synchronously; command writes use the shared reflected command dispatcher, while
host-local tuning writes use the reflected component/resource and port seams.
The scenario driver is the authoritative Rhai lifecycle runtime. `RunRhai` and
`RunRhaiTool` use a prepared companion engine without attaching a persistent
`ScriptedModel`; it shares the driver's authored prelude, source registry,
prepared import modules, tool generation, and live-world bridge. Its lower
operation ceiling is separate from scenario execution. Both engines refresh
together when the tool-library generation changes, and requests do not reread
authored assets or compile a new engine per call. While startup preparation is
pending, queued requests remain queued. A thread-local print destination
captures output for the active request while scenario output continues to use
the application log.

The language-neutral `lunco-scripting` driver shares one World-owned native
Bevy query state for scenario model facts across compilation, startup, fixed
ticks and visualization. It caches archetype matches, never actor membership
or model values. Each pass reads current facts and releases its query borrow
before lifecycle hooks or structural commands run. Native queries admit new
archetypes and read additions, removals, scope markers and authority changes;
the existing stable actor sorting and execution contexts remain authoritative.

The owning system supplies a typed `RuntimeExecutionContext` for each scenario
phase and one-shot REPL or UI-tool evaluation. Rhai reads it with
`execution_context()`; nested functions inherit their caller's phase and clock.
Registered hook functions receive the same context in their immutable
`runtime_context` map. When a Rhai callback invokes another registered hook,
`invoke_hook` forwards the active scope context rather than starting an
unclassified call. The shared hook registry validates the cycle/clock pairing
and time samples before calling a Rhai or native provider; invalid context is a
visible hook error rather than an inferred clock.
`sim_tick()`, `dt()`, and `elapsed_seconds()` reject calls outside the simulation
cycle as a Rhai invocation error. A wrong-cycle call does not fault the
simulation or another runtime cycle.
`dt()` reads the configured physics timestep, including a simulation-cycle
startup call before the first tick; pause and rate changes do not rescale it.
Persistent scenarios may declare
`// @peer host|client|both` and `// @timing simulation|presentation`; omitted
timing is simulation. Both cadences share one lifecycle and task interpreter.
Presentation tasks use their owner-provided frame time for waits, receive an
independent event delivery queue, and submit typed commands rather than direct
world mutations. Simulation helpers retain their simulation-only contract.
These directives select the scenario's execution target and cadence while Rust retains schedule
ownership. Unsupported metadata stops only that scenario and becomes a
source-revision diagnostic. The driver reparses metadata when the document
generation changes, so edits cannot leave stale routing attached to a program.

### 3.2 Exposed verbs (the generic runtime surface)
```rust
cmd(name: &str, params: Map) -> Dynamic       // any registered #[Command]
query(name: &str, params: Map) -> Dynamic     // registered read-only provider
get(id, path) / set(id, path, value)           // reflected fields / scalar ports
get_setting(path) / set_setting(path, value)  // reflected resource fields
find(name) / name(id) / parent(id) / children(id)
list_entities() / world_pos(id) / world_forward(id) / world_rotation(id)
sim_tick() / dt() / elapsed_seconds()
execution_context()
emit(name, value?) / subscribe(name) / subscribe_prefix(prefix)
```
These are the generic Rust-side operations. `cmd()` reaches every registered
public command and `query()` reaches every registered provider; future domain
commands and queries become available through their owning registrations without
new script bindings. `ScriptingCatalog` is the live authoring description of
this surface.
Twin/USD/Modelica/cosim are all just command or provider names.

### 3.3 Ergonomics live in a rhai *prelude*, not Rust
Ship a standard `prelude.rhai` (script, not Rust) wrapping raw `cmd()` into
friendly verbs — so authoring stays nice without per-command Rust code:
```rhai
fn drive(r, fwd, steer) { cmd("SetPorts", #{ target: r, writes: [["throttle", fwd], ["steer", steer]] }); }
fn possess(r)           { cmd("AcquireControl", #{ target: r }); }
// `path` is a root-qualified scene address (`lunco://…` or `twin://…`).
// Use `OpenFile` for a filesystem path so the owning Twin is discovered first.
fn load(path)           { cmd("LoadScene", #{ path: path, root_prim: "" }); }
fn set_prop(id, k, v)   { cmd("SetObjectProperty", #{ entity_id: id, property: k, value: v }); }
```

### 3.4 Security (must-have)
`cmd()` and direct reflected writes MUST pass through the same
authz/RBAC gate as the API
(`#[authz_target]`, `SessionRegistry`, sender identity). A shared/untrusted
scenario script then can't exceed its owner's authority. The luncosim caps
(ops/depth/size) already bound runaway scripts. The exposed verb set = the
entire capability surface — query providers are read-only, while commands carry
the mutation contract and policy. Client-targeted scripts cannot use direct
mutation paths.

---

## 4. Layer B — scenario runtime (the checkpoints/goals problem)

### 4.1 The task-tree contract
rhai is synchronous and a mission must keep its control policy active while it
is running, but `SetPorts` itself persists each accepted named value at the
receiver until replacement or explicit release. The canonical script surface
is a cooperative task tree: `task(me, ctx)` returns pure data once, and the native
behavior kernel advances one deterministic step per fixed tick; lifecycle code
uses `ReleasePort` or `ReleaseControl` when the task yields control.

```rhai
fn task(me, ctx) {
    let goals = [[12.0, 0.0, 0.0], [12.0, 0.0, 25.0]];
    let steps = [];
    for i in 0..goals.len() {
        let goal = goals[i];
        steps.push(step(|m| nav_to(m, goal, 1.0, 2.0),
                        |m| arrived(m, goal, 2.0)));
    }
    steps.push(wait_for("MISSION_RELEASE"));
    seq(steps)
}
```

Task leaves provide drive-until, one-shot, dwell, predicate, and event waits;
composites provide sequence, parallel, repeat, race, retry, and reactive policy.
`mission(me, ctx)` separately declares objective state and completion conditions.
Both are hot-reloadable Rhai policy; Rust supplies only the generic runtime,
command/query bridge, and behavior-kernel mechanism.

For a discrete control transition, use the atomic semantic edge helpers from
`prelude/control.rhai` rather than emulating a pulse with two ordered held
writes:

```rhai
intent_pulse(lander, "release");

fn on_event(me, evt, ctx) {
    if evt.name == "intent.edge" && evt.value["target_gid"] == lander {
        if evt.value["intent"] == "release" && evt.value["edge"] == "pulse" {
            // Twin policy may now latch, detach, or otherwise consume the edge.
        }
    }
}
```

`SimulateIntentEdge` is target-scoped and accepts `pressed`, `released`, or
`pulse`. The controller only validates and publishes the semantic edge;
authored policy owns its meaning and any port writes. Keep `SimulateIntent` or
`SetPorts` for level-triggered and continuous control.

An externally issued `SimulateIntent` for a fixed-simulation target is applied
at its admitted next fixed tick and published as `intent.hold`, carrying the
command correlation id, producer class/id, and input-order stamp. API and direct
typed callers provide a nonzero `producer_id` that stays stable for that
producer's session. Actorless application Rhai provides one; Twin Rhai uses its
stable actor identity. A Rhai Simulation command remains derived behavior in its
current pass.

The exact node contract is documented in
[`rhai-task-tree.md`](rhai-task-tree.md): every node has an explicit `kind`,
including leaves, and the adapter rejects missing, unknown, or cross-kind
fields. The task map is an authoring boundary; runtime execution uses the
typed task-kind parser and the existing `lunco-behavior` composites.

---

## 5. Navigation primitives

`SetPorts` is the high-level actuator surface (writes `throttle`/`steer` inputs →
authored program outputs → port propagation → wheel physics). The generic Rhai
`nav_to` helper composes the reusable navigation calculation with that surface;
continuous control remains in the authored Modelica drivetrain. A scene-level
route program can therefore read any ordered USD point scope and react to
generic sensor events without a native route component or a vessel-owned
waypoint list:

```rhai
let command = nav_command(subject, world_pos(point), 0.6, 2.5);
if command != () { drive(subject, command.throttle, command.steer); }
```

`world_pos`/`world_vector` and the vector helpers handle the floating-origin
(`big_space`) frame correctly — use them instead of reading raw `Transform`.
The navigation calculation keeps position, heading and arrival radius in
double precision. It retains the requested travel authority outside the
horizontal arrival circle, then brakes inside it; reducing demand before that
boundary can balance a grade short of the destination.
Route sequencing, enable/disable state, point edits, and route presentation are
authored Rhai policy over USD queries and typed commands. There is no native
`PathFollower` component and no second Rust autopilot path.

Native window-input automation preserves the two mouse streams: absolute
`PointerMove` positions drive picking and UI, while `MouseMotion` deltas drive
the native camera input map with the configured look button held. The
controller adapter fans each input out to its aggregate `WindowEvent` and
typed Bevy message. Camera policy and angle application remain in the existing input
map and avatar camera owner.

### Coordinate points in Rhai

`[x, y, z]` is a frame-free vector. A position crossing a tool, scene, or
authoring boundary must be a `point3` map:

```rhai
let rover = world_point(find("/Traverse/Rover"));
let offset = point_offset(rover, [1.0, 0.0, 0.0]);
let distance = point_distance(rover, offset);
```

The map contains `kind: "point3"`, `values: [x, y, z]`, and an explicit
`frame`. `world_point` and generic scene-pointer `world_position` use the
`active_physics` frame. Pointer hits also expose `render_position`, tagged
`render`; it is floating-origin presentation data and must never be sent to a
placement or USD authoring command. `pointer_point(context)` returns a
structured `{ ok, point, error }` result and never falls back between frames.
`point_delta`, `point_distance`, and `point_offset` reject malformed or
cross-frame values. The Rust boundary performs the one BigSpace conversion;
Rhai owns policy and frame-safe composition.

### Semantic pointer intents

Scene tools receive the generic `pointer_intents` array in their pointer
context. It is derived from `ActiveInputBindings`, the application/user keymap
composed with the active Twin profile, not from tool code. A binding is an exact button/modifier chord, for example:

```json
{
  "pointer_bindings": {
    "route.add_point": [{"button": "Left", "alt": true}],
    "route.context": [{"button": "Right"}]
  }
}
```

Rhai consumes the semantic surface with `pointer_intent(context, name)`:

```rhai
if pointer_intent(context, "route.add_point") {
    return on_click(context);
}
```

The controller owns only generic chord matching and live settings projection;
the tool owns the meaning of each name. This keeps Alt+click remappable and
lets other authored tools introduce their own pointer intents without adding
Rust branches or a second input map.

### Native UI input automation

Rhai can drive the actual application input path with the generic
`InjectWindowInput` command and the helpers in `prelude/input.rhai`:

```rhai
input_key_press("AltLeft");
input_click("primary", 960.0, 540.0);
input_key_release("AltLeft");
```

The Rust mechanism emits the same aggregate `WindowEvent` and typed
`KeyboardInput`/`CursorMoved`/`MouseButtonInput`/`MouseWheel` messages produced
by the Bevy winit backend. The runtime UI adapter mirrors absolute cursor events
into Window state only during Bevy UI focus, then restores native state before
winit synchronization. Injection does not warp the OS pointer.
Bevy Picking owns mouse location in
`PointerLocation`; cursor-driven tools read the shared
`lunco_interaction_core::PrimaryMousePointer` system parameter, so native and
injected events have one application-level position.
That means egui, picking, focus, input bindings, and scene tools all observe
one canonical path. Rhai owns sequences, chords, drag workflows, and retries;
Rust owns only event validation and fan-out. The command accepts logical window
coordinates and is local to the primary window; it is not a direct scene-edit
or semantic-control shortcut.

`input_click` queues both native button transitions in one input phase. Use it
for ordinary activation after the target has been laid out and hovered. Split
press/release across frames when the held state itself matters, such as drags
or callback-replacement tests. A frame wait is not a gesture-duration guarantee:
slow rendering can stretch a held press beyond egui's click limit.

The input bridge currently targets the primary window. Validate the gesture
lifecycle on Wayland, X11, and Windows before treating cross-platform
automation as a stable contract.

---

## 6. Determinism & networking

Run scenarios **host-authoritative** (server/owner): the scenario emits
`SetPorts`/etc., which already replicate via the `CommandBus` `SyncChannel` and
client prediction (`AppliedInputSeq`, `OwnedInputLog`). This avoids divergence —
clients don't run scenario logic, they receive its command stream. `rand()` uses
deterministic per-hook seeding (`(entity, tick, hook)` triple) — a re-run at the
same tick produces the same sequence. This matches the existing determinism
discipline (port propagation, steering, cosim).

---

## 7. Implementation structure

The system is organized into four layers, each building on the one below:

1. **World bridge + `cmd()`/`query()`/`find()`** — exclusive-system context,
   reflect-dispatch, RBAC gate; `prelude.rhai` provides the core verb table.
2. **Persistent scenario runtime** — `ScenarioRuntime` AST+Scope,
   native task/mission drivers plus `on_start`/`on_event`, hot-reload via
   `ScriptDocument`.
3. **Navigation primitives** — `nav_command`/`nav_to` plus the generic
   `drive`/`brake` surface; the route lifecycle scenario runs add, move, delete,
   enable/disable, ribbon refresh, and sensor-arrival cases end to end.
4. **Authoring polish** — declarative-plan executor, scenario examples,
   editor/Inspector params, telemetry→`on_event` wiring.

---

## 7b. Is the command bus enough? — No: two-channel model

The command bus is the right channel for **writes that must be authoritative,
replicated, RBAC-gated, undoable, and audited**. It is the wrong channel for
**reads** and **fine-grained state** — which task closures need synchronously.
Commands that need a result use the original deferred response
(`executor.rs`); read providers own their result shape and coordinate-frame
semantics — no generic component dump, no guessed render-frame position, and no
implicit compatibility blob. Reflect-dispatch JSON-(de)serializes per call. The
Rhai read bridge is implemented against the live ECS; the Python
`EntityProxy` remains a separate one-shot binding concern.

So tighter integration IS needed, as a **second, complementary channel**:

| | Channel 1 — Commands (write/action) | Channel 2 — Reflection bridge (data plane) |
|---|---|---|
| Direction | writes | reads (+ scoped local writes) |
| Mechanism | `cmd()` → `ReflectEvent::trigger` | `AppTypeRegistry` + `ReflectComponent`/`ReflectResource` plus `PortRegistry` |
| Use for | Domain commands including SetPorts, LoadScene and SetObjectProperty. Explicit persistent property edits enter the USD journal | position, heading, sensors, cosim/Modelica vars, reflected fields/resources, entity iteration |
| Latency | request/response or deferred result | **synchronous** during eval |
| Replicated? | yes (CommandBus SyncChannel) | no (local read) |
| Cost | JSON+reflect+observer per call | direct reflected field access (no JSON) |

**Both run inside the same World-bound exclusive-system context** (§3.1). The
Rhai reflection bridge is implemented against `AppTypeRegistry`,
`ReflectComponent`, and `ReflectResource`; its authoring surface is also
reported by `ScriptingCatalog`, including which reflected fields the native
converter can write. The Python `EntityProxy` remains a separate one-shot
binding concern and is not part of the Rhai runtime contract.

**Default rule — reads direct, mutations explicit:**
- READ arbitrary state → reflection bridge (fast, synchronous, local). `pos(r)`,
  `entity(r).Battery.level`, `cosim_var(m, "height")`.
- WRITE that must replicate / be authoritative / undoable → `cmd()` (bus). Keeps
  determinism + networking intact: clients receive the authoritative command
  stream, they don't run scenario logic (§6).
- Direct reflected writes and canonical port writes are host-side tuning
  surfaces and are authority-gated; a client-targeted script cannot use them
  because they have no prediction/forwarding path. `SetPorts` is the
  persistent-hold control command; `set()` is a raw write.

This makes "manipulate *everything*" real: Channel 1 = every typed command;
Channel 2 = every readable field. Hot per-tick paths can later get typed
accessors generated from reflection if profiling demands it.

## 7c. Critical review — is this standard, and what are we missing?

**Plumbing: correct, for the right reason.** The two-channel split (reflection
reads + command writes) is unusual vs Unity/Godot/Unreal (which read+write objects
directly), but correct for our *category*: a **deterministic networked sim**
(Factorio / RTS lockstep), where mutations must flow through a replicated ordered
command stream and reads are local. Reads-via-reflection and a lifecycle callback
(`task(me, ctx)` plus event hooks) are the production mission surface.

**Scenario layer: implemented.** The current runtime is event-first and keeps
policy out of the Rust engine core:

1. **Sequencing** — `seq`/`par_*`/`repeat`/`wait_*` are data nodes executed by the
   behavior kernel; Rhai authors the policy and callbacks.
2. **Events and Sensors** — `TelemetryEvent` reaches `on_event`; every Avian
   sensor transition publishes `SENSOR_ENTER` / `SENSOR_EXIT`, keyed by sensor
   GID with the moving body's GID as value, once per occupancy edge of that
   identity rather than once per collider. A non-empty `TriggerZone` label also
   publishes `enter:<zone>` / `exit:<zone>` for authored named-geofence policy.
   Rhai maps generic sensor identity to lesson or mission events; the physics
   bridge does not decide that a waypoint was reached.
3. **Task programs** — Rhai owns sequencing, route policy, and callbacks while
   the generic behavior kernel executes the authored task data; USD owns route
   identity and geometry.
4. **Objectives** — declarative Rhai objectives consume real event/state predicates
   and publish completion to the tutorial HUD.
5. **Simulation time** — waits use simulation time and respect pause/transport rate.
6. **Observability** — `ScriptStatus`, `ScriptInspect`, task state, and the
   authored route events expose execution and arrival state.

**Corrected layering — everything above the core line is rhai, not Rust:**
```
┌─ rhai stdlib (hot-reloadable .rhai, moddable, NOT compiled) ──────────┐
│ Objectives / contracts / missions    conditions, completion, branching│
│ Behavior Trees / Sequencer           coroutine substitute (state in Scope)
│ Navigation (goto/arrived/steer)      pure rhai over world_pos + cmd    │
│ Prelude command wrappers                                               │
└───────────────────────────────────────────────────────────────────────┘
══════════════ CORE BOUNDARY (mechanism only) ══════════════════════════
  Scenario VM (AST+Scope, hot-reload) · task/mission/on_start/on_event
  Ch.1 cmd() → reflect+RBAC · Ch.2 reflection reads · world_pos()
  Event bus (emit + deliver; ROS2 bridge seam) · sim_tick()/dt()/elapsed_seconds()
  Events/Triggers from Avian sensors (volumes, not distance polling)
  USD scene/prefab (static authoring)
```
The task tree is **Rhai policy data, not product behavior in the core**. The
generic kernel only lowers and executes explicit task nodes; route topology and
control policy remain authored in USD and Rhai. The engine core provides the
lifecycle, command, observation, and event mechanisms.

Rhai has no native coroutines; the cooperative task tree is the deterministic,
hot-reloadable replacement and does not create a second engine loop.

## 7d. Core/script boundary (mechanism vs policy) + ROS2

**Directive:** objectives, routes, and higher-level behavior policy are authored
in Rhai; Rust retains only the generic task-node lowering and lifecycle seams
that the production runtime needs. ROS2 integration is planned. Resulting split:

**Core exposes only (irreducible mechanism):**
- Persistent scenario VM — `rhai::AST` + `Scope` per scenario, recompiled on
  `ScriptDocument` source change (hot-reload).
- Host→script hooks: native `task(me, ctx)`/`mission(me, ctx)` drivers,
  `on_start(me, ctx)`, `on_event(me, evt, ctx)` for production scenarios;
  authored test scenarios may also
  use `on_tick(me, ctx)` for bounded verdict observation (all sim-time,
  transport-gated via `TimeTransport`).
- Ch.1 write — `cmd(name, #{…})` → `ReflectEvent::trigger`, behind RBAC.
- Ch.2 read/local tuning — reflection and the canonical port bridge
  (`get`/`set`, `get_setting`/`set_setting`, `query()`, `list`, `find`) +
  `world_pos(entity)` (float-origin/big_space correct — the ONE nav read that
  must be native).
- Event bus — `emit(name, data)` + delivery of physics/sensor/timer/**external**
  events to `on_event`. This bus is the ROS2 bridge seam.
- `sim_tick()`, `dt()`, `elapsed_seconds()`, and deterministic seeded `rand()` /
  `rand_range()` / `rand_int()`.
- A serializable **goal/action envelope** `{id, params, status, feedback, result,
  cancel}` mirroring ROS2 action semantics (the only concession for interop).

**rhai stdlib owns (all policy, shipped as hot-reloadable `.rhai`):** sequencer,
behavior trees, objectives/contracts/missions, navigation helpers, command-wrapper
prelude. The "scenario language" lives here.

**ROS2 alignment — the message model already matches.** `SyncChannel {Local |
CommandBus | ControlStream}` (`core/commands.rs:125`) is explicitly the ROS
Service/Topic trichotomy. Mapping:

| ROS2 | lunco |
|---|---|
| Topic (pub/sub) | event bus / `ControlStream` / telemetry |
| Service (req/resp) | command + `Ack` on the original request |
| **Action (goal/feedback/result/cancel)** | **scenario objective/goal** |

Constraints to honor NOW so we don't repaint later:
1. Events & commands stay serializable messages — already `reflect + serde`.
2. Goal/objective = serializable action-shaped envelope (above) → a rhai objective
   can be driven by an external ROS2 action client OR exposed as an action server.
3. The event bus is the bridge seam (names ↔ topics); no script-only event model
   that can't bridge.
4. rhai stays ROS-agnostic — a ROS2 goal arrives as `on_event`, rhai pursues it,
   feedback `emit()`ed, the core bridge translates. rhai never imports ROS.

Payoff: a rhai-authored mission is automatically a ROS2 action server — external
robotics nodes can task the sim, and sim scenarios can task real robots — because
the seam is the message bus, not the scenario logic.

## 7e. Simulation events — REUSE TelemetryEvent (do not invent SimEvent)

Directive: introduce a first-class sim event that "fires" and that
scripts react to — but **reuse existing infrastructure, don't reinvent.** It
already exists in `crates/lunco-telemetry-core/src/telemetry.rs` (XTCE/YAMCS-aligned — bonus
ground-station/ROS interop):

- `TelemetryEvent { name, source, severity: Severity, data: TelemetryValue, timestamp, sim_secs, sim_tick }`
  — a discrete notification of a system state change. `source` is the
  emitter's `GlobalEntityId` (`0` for none). `sim_secs` and `sim_tick` are
  stamped from the shared simulation clock; `timestamp` is the derived TDB
  epoch label.
- `TelemetryValue` (F64/I64/U64/Bool/String/Array/Map, serde) — the typed payload value; structured event parameters do not need string parsing.
- `Severity` (YAMCS 5-tier); `SampledParameter` — continuous data;
  `Parameter { name, unit, description, source, target, rate_hz, enabled, … }` —
  the authored channel declaration that the `lunco-telemetry` sampling engine
  reads.
- timestamp = the `MissionClock` TDB epoch (Julian Date) at `sim_tick` — the
  standard absolute label; use `sim_secs` for differences and plots.
- The module documentation names *"Command Ack"* as an example `TelemetryEvent`.

This gives the third verb with zero new types:

| Verb | Direction | Reused mechanism | ROS2 |
|---|---|---|---|
| read (Ch.2) | pull state | reflection bridge | params/state |
| `cmd()` (Ch.1) | imperative "do this" | reflect command → RBAC, replicated | service / action-request |
| `emit()`/`on_event()` (Ch.3) | "this happened" | **`TelemetryEvent` / `SampledParameter`** | topic / action-feedback |

**Subscription/delivery — one existing path:**
`ApiRequest::SubscribeTelemetry { filter }` + `TelemetryResponse`
(`crates/lunco-api-core/src/schema.rs`) are the pub/sub surface. The executor registers a filtered
subscription, and the same `TelemetryEvent`/`SampledParameter` stream feeds Rhai
scenarios (`on_event`), external API/MCP subscribers, the ROS2 topic bridge, and
the UI. No second event model.

**Rhai event verbs use the shared stamped telemetry bus:**
- `emit(name, value)` publishes a causal event in serial script order.
- `on_event(me, evt, ctx)` receives the subscribed names, prefixes or exact
  source identities; without a subscription it receives every event except those
  of Modelica models the scenario does not declare. Native task waits and mission objectives admit their own
  declared interests. UI and scene gestures are routed by their scene-bound
  tool policies before an unclaimed action is published to the Twin.

**Producers use the same telemetry bus (no parallel event model):** Avian sensor/collision
bridge → `"TRIGGER_ENTER"` (the checkpoint mechanism — volume, not polling);
lifecycle → `"SCENE_LOADED"` etc.; timers → `"TIMER_FIRED"`. **Threshold events
reuse `Parameter` + the lunco-telemetry sampling engine** (compare
`SampledParameter` to bounds → `TelemetryEvent`) rather than new code; or a rhai
objective polls Ch.2 reads and `emit()`s.

**Subject identity — RESOLVED: YAMCS mnemonic, zero schema change.** Encode the
subject in `name` (`"ROVER.ZHURONG.TRIGGER_ENTER"`, `data = I64(zone_id)`).
`TelemetryEvent` is reused unchanged — matches the mission-control convention
already adopted, and dotted mnemonics map straight to ROS2 topic names. Scripts
filter by mnemonic prefix (`"ROVER.ZHURONG.*"`). Entity-id resolution
(mnemonic ↔ `GlobalEntityId`) happens at the bridge edge, not in the event type.

**Checkpoint loop (reusing TelemetryEvent):**
```rhai
fn on_event(e) {                       // e is a TelemetryEvent
  if e.name == "TRIGGER_ENTER" && e.data == goals[i] {   // (a) mnemonic + zone id
    i += 1;
    if i >= goals.len() { emit("OBJECTIVE_COMPLETE", Severity::Info, rover_id); }
    else { cmd("SetPorts", #{ target: rover_id, writes: [["throttle", 1.0]] }); }
  }
}
```

**Determinism:** TelemetryEvents fire host-authoritative → scenarios react on host
→ emit commands → replicate. Clients get the command stream + a replicated event
subset for UI (`SyncChannel::Local` vs `ControlStream`). No client-side divergence.

## 7f. Script topology — attaching to entities & inter-script interaction

**Attach a script to an entity:** reuse `ScriptedModel` (`doc.rs:100`) — the
per-entity hook (`document_id`, `language`, `paused`, `inputs`/`outputs`). Rhai
scenarios use `RhaiScenarioRuntime`; Python has no `ScriptedModel` lifecycle
runtime yet and is currently limited to one-shot `RunPython` evaluation. The
script's `task(me, ctx)` identity is the host entity id; `this` is the persistent
scenario-state map supplied to lifecycle hooks and native task closures.

**Execution model:** one shared scenario `rhai::Engine` and one prepared,
bounded one-shot engine (both with the host bridge registered), plus a
**per-entity `AST` + persistent `Scope`** (compiled once, hot-reloaded on source
change). The same `ScriptDocument` reused on many entities = **prefab scripts** —
10 subjects run `route_follow.rhai`, each with its own `Scope` (independent goal
index/state).

Task leaves accept anonymous closures with one positional host id (`|me| ...`)
or named script callbacks (`Fn("name")`, declared as `fn name(me)`). The task
driver supplies the persistent scenario state map as the bound `this` pointer
for both forms. Rhai map arguments are value/copy-on-write values, so helper
functions do not mutate the caller's persistent state by assigning fields on a
parameter. Stateful helpers return the updated map (and any operation result),
and the lifecycle callback assigns that map back to `this`. This is the single
callback/state-transfer contract at the Rhai-to-kernel boundary.

**Two roles, both just `ScriptedModel`s:** entity-script (autonomy, ~Unity
MonoBehaviour) and scenario-script (orchestration, on a scenario/singleton entity).

**Inter-script interaction — through the World, never directly.** Each script is an
**isolated VM (own AST+Scope); scripts never call each other's closures or share
rhai memory.** They interact through the generic world channels — which preserves
determinism, networking, hot-reload, and the ROS2 boundary:

| Channel | A → B | Analogue |
|---|---|---|
| Events (`TelemetryEvent`) — primary | A `emit(...)` → B `on_event` | Godot signals / ROS2 topics |
| Shared ECS state (reflection) | A writes component → B reads it (World = blackboard) | ECS/BT blackboard |
| Cosim ports (`inputs`/`outputs`) | A output wired to B input | Modelica `SimConnection` |

No direct cross-VM calls are offered — by design.

**Orchestration patterns (same verbs):** *distributed* (each entity runs its own
behavior) vs *centralized* (one scenario `cmd()`s many entities).

**Determinism — pass-delayed actor model:**
1. Iterate `ScriptedModel`s by the source-owned `GlobalEntityId` component,
   rather than the Update-synchronized API lookup index. A local-only host with
   no global identity uses its Bevy entity key only within that running World;
   it has no cross-session replay identity. Cross-peer or replayable actors
   require a stable `GlobalEntityId`.
2. Events emitted in one driver pass are delivered at the start of the next
   driver pass. Each eligible batch is ordered by simulation tick, source,
   event name, severity, time, then a recursive typed payload order; arrival
   order from ECS observers does not select which `on_event` runs first.
   Paused simulations continue discrete delivery from `Update`, while
   fixed-step behavior remains stopped.

## 8. Design decisions

### Resolved
- Sequencing model → **task trees first** (persistent Rhai policy with native
  progression); `on_event` remains the event reaction seam.
- Bridge scope → **all commands, behind RBAC** (generic `cmd()`).
- Integration depth → **two-channel** (commands for writes + reflection bridge for
  reads); finish the `EntityProxy` stub as the read plane.
- Higher-level constructs (objectives, behavior trees, sequencer, navigation) →
  **rhai stdlib, NOT core**. Core ships mechanism only.
- Events → **reuse `TelemetryEvent`/`SampledParameter`** (no new type); the typed
  `SubscribeTelemetry` path is the single pub/sub surface.
- Event subject identity → **YAMCS mnemonic** in `name` (zero schema change).
- ROS2 → events↔topics, commands↔services/actions, objectives↔actions; keep the
  message bus as the bridge seam; rhai stays ROS-agnostic.

Still open:

- **Scenario as a Document?** Store scenario scripts as `ScriptDocument`
  (`language: Rhai`) for hot-reload/versioning/undo — reuse existing substrate. (Rec: yes.)
- **Action-envelope shape** — exact serializable goal/feedback/result/cancel struct
  for ROS2 action interop (defer until ROS2 bridge work starts).

## Scenario-owned public snapshots

`publish_scenario_state(key, value)` publishes a detached typed value from the
currently executing scenario on its host. `scenario_public_state(target, key)`
reads an admitted snapshot without borrowing the scenario driver or mutating
the actor. Simulation reads and writes follow the declared entity access plan.
The host, script instance, Twin and scene lifecycle retire the values. A unit
value removes a key. These are transient read surfaces, not a second state store
or document persistence. The live route policy uses this seam to publish its
acknowledged plan.
