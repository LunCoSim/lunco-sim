# Hooks, cycles and publication

Read this when you add or place a hook, a native provider, a cross-cutting
system, telemetry, or a value that several consumers read. To write the Rhai side
of a hook, use [`author-hook-policy`](../../author-hook-policy/SKILL.md).

## Scope, cycle and context

`lunco_runtime_context::RuntimeScope` (`Core`, `Application`, `Twin`, `Scene`)
says who owns the work; `Scene` is a loaded scene that no open Twin owns. `lunco_core::RuntimeCycleSet` (`Lifecycle`, `Simulation`,
`Interaction`, `Command`, `Repl`, `Telemetry`, `Ui`, `Presentation`,
`Visualization`) says its cadence. These are ordering labels and route metadata.
They create no clock, CPU isolation or event bus; Bevy's owning schedule does the
work. Add a schedule driver only for independent cadence or overload handling.

- A hook call carries `HookInvocation` with a typed `RuntimeExecutionContext`. A
  nested `invoke_hook` forwards it; isolated Rhai reads `runtime_context`. Async
  dispatch captures it first and passes it on unchanged.
- The registry rejects a clock that does not belong to its cycle, a missing or
  invalid sample, and a nonzero Core or Application generation. A caller without
  an owner uses the explicit unclassified entry point; do not invent an owner.
- `sim_tick()`, `dt()` and `elapsed_seconds()` fail outside the simulation cycle.
- When you give a hook a context, guard it in the policy and test both the
  scheduled call and an off-cycle call.
- Twin-scoped results, discovery and diagnostics hide workspace selectors and
  mount authorities. Commands bind the Twin id in Rust.
- Keep a stateful scenario on its Simulation lane. For a stateless decision at
  another cadence, call a hook with typed facts; `this` never moves between cycles.

Contexts of existing owners:

| Hook owner | Context |
|---|---|
| `twin.lifecycle` | `Twin/Lifecycle`, generation zero, `Start`/`Event`/`Stop`, no elapsed clock |
| `scene.time.select` | `Twin/Lifecycle/Preparation`, keyed by `SceneTransitionId` |
| Modelica synthesis, `usd.component_refresh` (mounted Twin) | `Twin/Lifecycle/Preparation` with the scene generation |
| `usd.component_refresh` (preview only) | `Application/Lifecycle/Preparation` |
| Physics escape, `readiness.action` | `Core/Simulation/Behavior` |
| Initial camera, render quality, shadow warnings | `Application/Presentation`, `Time<Real>` |
| Runtime UI surface and recording policies | `Application/Ui/Preparation` |
| `RunRhai` | `Application/Repl` |
| Typed UI tool callbacks | `Application/Ui` |

## Hook providers

- `lunco-hooks` is the one reflected contract and invocation owner.
  `lunco-hooks-rhai` is the Rhai adapter. `lunco-hooks-plugin-api` is the stable
  ABI v2; `lunco-hooks-native` owns library loading and teardown.
- A native provider needs an application composition feature and a Twin-relative
  `[[native_plugins]]` manifest entry. Rooted, traversing and alternate-stream
  paths are rejected. USD and Rhai never load a shared library. Native code is
  trusted process code.
- A provider implements an existing installable hook and returns typed data or an
  action plan. It never mutates ECS or USD. The owner validates the result.
- A manifest may mark an optional hook `skip_when_hook_unavailable`; it then shows
  in `policy_status().unavailable`, while compile failures stay in `failed`.
- Expensive terrain providers attach at the `lunco-terrain-bake` kernel. Keep
  `lunco-terrain-core` free of projection.

See [native hook providers](../../../docs/architecture/native-hook-providers.md).

## Rhai sources and one-shot calls

- The asset loader parses file-backed Rhai and publishes id, text, AST and imports
  together. Activation commits the whole dependency graph first. Do not compile a
  loaded tool or prelude synchronously at registration.
- Retire a source on `AssetEvent::Removed`, not `Unused`. A stale removal must not
  delete a replacement with the same URI.
- One-shot Rhai is serial, because its verbs use the live World: a FIFO of 64, one
  per `Update`, 100,000 operations each. Overflow is a terminal command error.
- Scripts choose a peer role with `@peer host|client|both`; cycle and clock come
  from the Rust owner. An unknown directive disables only that scenario.
- Read command and REPL cadence from `ApplicationCadence` (`application-cadence`).

## Publish a fact once

| Fact | Boundary |
|---|---|
| Scalar co-simulation endpoint | `PortRegistry`, declared through `declare_ports` |
| Presentation-ready value | `EngineExposures` |
| Lifecycle occurrence | Typed event or revisioned resource |

Status bars, HUDs, telemetry, API readers and recorders consume these. They do not
scan diagnostics, query a physics owner or add a widget registry.

- Live writes validate metadata, precedence, revision and slot before committing.
  `ScalarPortMap::upsert_samples` hints validate every name; map order is not
  identity.
- Observe expensive fingerprints through `PortTopologyState::observe_if_changed`.
  A publication cache never replaces the backend's live validation.
- Repeated solvers are value-idempotent: compare `Transform` and `CellCoord`
  before writing, because Bevy marks an equal write as changed and BigSpace
  propagates it. This applies to every camera pose owner.
- Stable projections use an owner-local revision or cursor. It suppresses work and
  is never a second data source.

## Telemetry

Events that Rhai uses keep their producer tick and deterministic order.
Continuous samples are bounded observations: captured at the fixed boundary into a
small record, delivered in the bounded `Telemetry` cycle. Logging, subscriptions,
formatting, persistence and plot decimation never run inside fixed physics. Report
queue loss through the telemetry status query.

Scenario telemetry is collected only while `ScenarioExecutionGate` is open, after
all initial scene holds. Later holds idle only the scenarios in the held subtree.

`CosimStatus` gives solver-step time, dispatch latency and pending tasks. Pass
`include_values: false` for a fleet view, `include_entities: false` for aggregates.
Latency includes queueing, transport and response handling. The browser worker does
not expose its queue depth.
