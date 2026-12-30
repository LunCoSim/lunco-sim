# Scenario program cache

> Status: Active · Audience: anyone touching `lunco-scripting` or the scenario runtime

A compiled scenario is derived from its source. Structure is cached and shared; state is not. The other caches are in the
[precompute strategy](caching-and-precompute-strategy.md).

| Part | Kind | Cached |
|---|---|---|
| `AST` with the merged prelude | structure | yes, one shared `Arc` |
| Hook mask: which of `on_visualization`, `on_start`, `on_tick`, `on_stop` and `on_event` exist | structure | yes |
| Top-level scope | state | no: it runs once per attached scenario and may touch the world |
| `this` and the event filter | state | no |

Values that a callback defines are released when it ends. Persistent state belongs in `this` or a captured closure.

## Preparation

`RhaiScenarioRuntime` keys programs by a [`lunco-hash`](efficiency-and-maintainability.md#substrate-e--lunco-hash-one-hashing-primitive)
of source bytes, length and asset identity. Identity is in the key because it anchors relative imports.

- A miss is parsed on a worker through bounded admission, with its literal imports. Workers never access the World or run top-level code.
- The owner accepts a result only if scene, document, parameters, runtime and every import are unchanged. It commits the complete set in
  stable actor order, before simulation is admitted.
- Dependency planning, top-level initialization and the first `on_start` hold simulation progress.
- A host with `ScenarioReloadPolicy::Retain` keeps its state and does not run `on_start` again. Its dependency plan is resolved again for
  the new scene; it never keeps access to entities of the old one.
- `on_visualization` runs once, before top-level initialization; see
  [62 §5](62-deterministic-runtime-and-async-boundaries.md#5-rhai-execution-and-safe-parallelism).

| Change | Effect |
|---|---|
| Source edit | a new key; the old entry stays for reuse |
| Imported source, or a missing import that appears | recompiles only scenarios that depend on it |
| Tool library | rebuilds the engine; programs stay valid |
| Prelude | clears the cache, because prelude functions are part of each AST |

Root compile errors are cached and import errors are not. The cache is cleared when it reaches `COMPILED_CACHE_CAP` (512). There is
no disk tier: a Rhai `AST` cannot be serialized.

## Event routing

Two checks run before an event enters the interpreter:

1. **Hook mask.** A program without `on_event` is skipped.
2. **Subscription.** `subscribe("name")`, `subscribe_from("name", source)` and `subscribe_prefix("enter:")` in `on_start` narrow
   delivery. They have no effect elsewhere. Without one, a scenario hears every event except those of Modelica models that it does not
   declare in `simulation_dependencies`. Asking by name for an event of an undeclared model is an error.

Names are never inferred from the source, because a missed computed name would be a silently lost event. The filter affects only
`on_event`; task `wait_for` and missions have their own bounded projection.

- `ScenarioExecutionGate` keeps scenarios and their inbox closed until every world and entity hold clears at the first start. A later
  entity hold idles only the scenarios of that entity or its descendants.
- A fixed step delivers only events of older ticks. A paused `Update` delivers on its next pass.
- A first or restarted `on_start` does not get earlier events. Read current state there.
- When the inbox overflows, `scripting-telemetry/telemetry-event-overflow` is raised, the batch is cleared and delivery stops until the
  next scene transition.

Gates: `rhai_event_delivery`, `rhai_event_delivery_negative`. Add a subscription for speed only when a profile shows that `on_event`
calls dominate.
