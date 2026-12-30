# Hook policies

> Status: Active · Audience: engine, scripting, and Twin authors

A hook is a function-shaped decision seam. The Rust owner supplies facts and a typed contract; an
authored Rhai policy, or a [native provider](native-hook-providers.md), supplies the decision. Rust does
not name a policy file, lesson, model or product choice. To write one, follow the
[`author-hook-policy`](../../skills/author-hook-policy/SKILL.md) skill.

## One declaration at the owner

Place `declare_hook!` beside the seam:

```rust
lunco_hooks::declare_hook! {
    id: DEFAULT_PRESENTATION_HOOK,
    owner: "lunco-camera-core",
    description: "Choose the initial camera presentation action.",
    signature: [ctx: Map],
    output: String,
    deterministic: false,
    required: false,
    installable: true,
}
```

Declarations are collected at link time; no list is kept by hand. The registry checks argument count and
types before the call and the result type after it. A missing implementation is different from a fault in
an installed one. No invalid result becomes a guessed value: an absent optional policy leaves the owner
unconfigured, and a required one reports a structured fault. Document the fields of a `Map` beside the
seam.

The value ABI is `HookValue`. JSON exists only in the outer API. `lunco-hooks-rhai` converts each way in
one traversal and rejects an unknown native type.

## When behavior should be a hook

Use a hook when the choice can vary by application, Twin, scene, deployment, lifecycle state, routing or
user policy. It may return a nested `Map` or `Array<Map>` action plan. The owner validates and applies the
result through its generic mechanism. An output with no consumer is a design error; a notification declares
`Unit`.

Keep continuous equations in Modelica, hot paths, invariants and validation in Rust, and identity and
topology in USD. Each hook records its owner, inputs, output, installation scope, lifecycle, failure
semantics and a production Rhai test.

## Runtime policy selection

Policies form layers. The narrower one wins, and removing it restores the lower one:

| Layer | Source | Lifetime |
|---|---|---|
| Application | the one manifest with `kind = "lunco.policy.v1"` and `scope = "application"`, shipped as `assets/scripting/policy/index.toml` | process |
| Twin | a manifest with `scope = "twin"` under the Twin root | until `TwinClosed` |
| Scene | composed `LunCoPolicy` prims | until scene teardown |

```toml
kind = "lunco.policy.v1"
scope = "twin"

[startup]
source = "startup.rhai"
entry = "install_twin_policies"

[[policies]]
hook = "twin.lifecycle"
source = "lifecycle.rhai"
entry = "twin_lifecycle"
```

- A Twin manifest with records needs its own `[startup]`, which chooses installation order. It lists only
  what it replaces.
- `required = true` blocks the seam when the policy fails. `deterministic = true` must be stated in the
  manifest; an inline binding cannot claim it.
- `skip_when_hook_unavailable = true` skips a policy whose hook owner is not linked, and
  `policy_status().unavailable` lists it. Missing sources, compile errors and faults stay errors.
- A failed replacement is removed. The older implementation does not stay active. A malformed scene
  override blocks its seam and does not fall through.
- Application policies are prepared off-thread and committed in `PreStartup`, before any `Startup` system.
  Twin policies hold `SimulationProgress` until they commit, so the first tick cannot run before them.
- `bind_policy` and `unbind_policy` change the caller's own layer. A Twin caller needs the active Twin and
  committed scene generation. An application caller cannot replace a Twin policy, and a USD policy is edited
  in USD.
- `SetRhaiPolicy` authors the whole policy as one `ApplyUsdOps` intent, so undo covers it all. File-backed
  policies use `info:sourceAsset`, resolved from the layer that authored it.

The required `scripting.source.classify` policy decides which engine-library sources are preludes and tools.

### Twin lifecycle

`twin.lifecycle` runs for `startup`, `assets_mounted`, `reload` and `close`. At `assets_mounted` it receives
the display name, `active`, the parsed `manifest` (or `Unit` for a plain folder), indexed `files`,
`scene_override` and `scene_loading`. It returns an ordered `actions` array of `command` and `params`: the
scene to open, tool libraries, timelines, SysML sources and Modelica roots.

The executor binds the Twin identity, validates the plan and dispatches typed commands. A policy cannot
supply `twin_id` or a mount authority. With an explicit scene the plan must contain exactly one matching
`OpenTwinScene`; with automatic loading off and no explicit scene it cannot open the default. A malformed plan
queues nothing. A rejected action is logged and later ones continue. Gate: `scene_loading_settings.rhai`.

### Tool layers and shutdown

`lunco_tools::ToolRegistry` has the same shape: `standard` (`lunco://` libraries), `core` (native),
`application` and `twin:<id>`. The active Twin wins over application, core and standard. Closing a Twin removes
its layer and reveals the lower ones; nothing is restored from a snapshot.

### Control release

`control.input.release(ctx: Map) -> Map` chooses the setpoints of a vessel when a
session gives up control of it.

| Fact | Contract |
|---|---|
| Owner | `lunco-cosim` |
| Input | `target` (global id), `claimed` (a session owns the target now), `inputs` (present value of each command input), `rest` (its authored rest value) and `program` (setpoints that the vessel's own program keeps, on any of its ports) |
| Output | a map of declared input names to finite setpoints; an empty map writes nothing |
| Consumer | `lunco-cosim` validates the map as a `SetPorts` write and commits it as program setpoints at the release's tick |
| Installation | the application manifest installs `assets/scripting/policy/control_release.rhai`; a mounted Twin may replace it |
| Lifecycle | once per committed control release (a released claim, a possession handoff or a lost connection), after the session's holds are cleared, as core simulation `Behavior`. It does not run on a network client, or for `ReleasePort` and `ReleaseControl`, which only clear holds |
| Failure | optional and deterministic. Without a policy the release only clears holds. A fault, an undeclared input or a value that is not finite raises a runtime error, writes nothing, and the release stands |
| Test | `assets/scenarios/tests/parking_tall_vehicle.rhai`, `tutorial_first_drive.rhai` |

The shipped policy parks every vessel that has a `brake` command input: it sets `brake` to 1.0, and
`throttle` and `steer` to their rest values. It writes nothing when another session has claimed the vessel,
when `autopilot_enable` is above 0.5, or when there is no `brake` input.

## Runtime execution context

The owner passes a typed `RuntimeExecutionContext` with each call; Rhai reads it as `runtime_context`. A policy
that is valid in one cycle should reject the others. Test the production owner path and one off-cycle call.
`invoke_hook` from Rhai forwards the active context. Rules:
[62 §2](62-deterministic-runtime-and-async-boundaries.md#execution-context).

## Seams and what they decide

`list_hooks()` is the live catalog and `assets/scripting/policy/index.toml` lists the shipped policies. These have contracts worth knowing first:

| Hook | Context | Decision and failure |
|---|---|---|
| `physics.initialization` | `Twin/Lifecycle/Preparation` | `accept`, `pause` or `reject` a body before admission. Required and deterministic. The shipped policy accepts support overlap up to 0.05 m and pauses deeper ones; it never moves an authored pose. A failure keeps the body held |
| `physics.body_escape` | core `Simulation/Behavior` | `pause_object` (shipped) or `pause_world` for a body that left the finite world or became non-finite. Required; fails closed. Gate: `escape_containment` |
| `usd.scene_composition` | `Lifecycle/Preparation` | `allow_partial` (shipped) or `reject_scene` when a layer closure has missing dependencies. Complete closures skip it. Rejecting a mounted reference holds the primary scene |
| `usd.component_refresh` | `Lifecycle/Preparation` | refresh of referencing components after a document change |
| `scene.time.select` | `Twin/Lifecycle/Preparation` | the scene's start time |
| `readiness.action` | `Core/Simulation/Behavior` | hold a subject or the world on a failed or open item |
| `camera.default_presentation` | `Application/Presentation/Preparation` | `avatar`, `first` or `none` when no track or explicit selection exists. `camera.scene_avatar` supplies a transient avatar. See [17](17-view-and-intent.md) |
| `render.quality_profile`, `render.default_quality_profile` | `Application/Presentation` | all values of a profile and the initial profile. Required; Rust has no preset table. A valid saved custom setting survives a failed catalog |
| `runtime.ui.surface`, `runtime.ui.recording` | `Application/Ui/Preparation` | visibility and properties in one decision. See [runtime UI](runtime-authored-ui.md) |
| `application.asset.lifecycle` | asset scope events | menus and `dataset_text_artifacts` to read, from the declared JSON documents. An action is enabled only while its tool is registered |
| `application.scenarios.menu` | workbench facts | the Scenarios menu, empty-viewport actions and quick-open. Required; there is no native menu behind it |
| `synth.acausal-network`, `synth.actuator-wrench` | `Twin/Lifecycle/Preparation` | generated Modelica source, on workers from typed facts. A `synth.*` hook changes the policy behind an adapter, not the adapter. Physical edges stay `connect()` equations |

Hooks that run on workers get captured facts only. No live World, USD reader or mutation crosses that boundary.

## Rhai and API surfaces

```rhai
let hooks = list_hooks();
let result = invoke_hook("camera.default_presentation", [#{
    local_avatar_camera_count: 1,
    camera_track_count: 0,
    authored_camera_count: 1,
}]);
```

`list_hooks()` reports parameters, output, owner, determinism, requirement, binding and backend;
`DiscoverSchema.hooks` gives the same to API clients. `bind_policy`, `unbind_policy` and `invoke_hook` return
structured results for denied, rejected, unavailable and faulted. `policy_status()` reports load failures,
unavailable policies, native plugins and the last Twin lifecycle event. Twin-scoped results omit workspace
selector ids.

## Testing boundary

`assets/scripting/tests/test_hook_policies.rhai` covers the catalog, binding, invocation, missing policies and
off-cycle rejection. `runtime_policy_transaction.rhai` covers `SetRhaiPolicy` and its undo. Rust tests cover only
value conversion and the registry.
