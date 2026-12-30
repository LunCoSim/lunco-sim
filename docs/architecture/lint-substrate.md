# Lint substrate — facts in Rust, rules in policy

> Status: Active · Audience: contributors adding lint facts or authoring lint rules

Lint finds authoring that is wrong but shows no symptom in the simulation. Example: a motor with `PhysicsRigidBodyAPI`
under a chassis and no joint falls out of the vehicle on the first step, while the vehicle still drives and every
parity test passes.

## The split

| Layer | Where |
|---|---|
| **Facts** | Rust, in the crate that owns the subject. Each owner supplies the fields that its runtime reader really uses |
| **Rules** | Rhai policy, `assets/scripting/policy/lint_<domain>.rhai`, editable against a running simulator |
| **Findings** | `lunco_lint::LintReport` for mounted stages and Twins; `DocumentDiagnostics` for documents |

`lunco-lint` knows only what a finding is. `lunco_lint::run_lint(hooks, domain, facts)` calls the hook `lint.<domain>`. Domains:
`usd`, `rhai`, `modelica`, `sysml`, `twin`, `physics`, `runtime_ui`. Without a policy there are no findings.

`ModelicaLintPlugin` is separate: it runs Rumoca's own source linter for open documents and does not replace `ValidateAsset`.

### The policy contract

```rhai
fn lint_usd(facts) -> [ #{ rule, severity, subject, message }, … ]
```

`severity` is `"error"`, `"warn"` or `"info"`; anything else reads as `warn`. A policy fault or a wrong result shape is an error
finding, so a failed lint never looks clean. A finding does not stop a scene from loading.

**Write a rule as a method of the facts**: `fn my_rule() { for b in this.bodies … }`, called as `facts.my_rule()`. Rhai copies
function arguments but passes `this` by reference, and copying the facts of a large scene takes tens of milliseconds. Look a prim
up with `this.prim_at[path]` (`()` when absent), not with a loop.

The head comment of each policy file lists its facts. For USD, `facts.prims[]` is the generic projection (path, type, parent,
schemas, attributes, connections, `reals`) of prims with a schema or a connection, so a rule about a new schema often needs no Rust.
Read `facts.stage` for the step rate and substeps; do not hardcode them. `facts.runtime_connections` and
`facts.runtime_port_collisions` exist only in a live `RunLint`.

## Entry points

| Command | Subject |
|---|---|
| `RunLint` | every loaded stage, runtime spawns included. With `doc_id`, one open document. With `scope: "twin"`, the active Twin. With `domain: "physics"`, the live solver |
| `ValidateAsset`, `luncosim --validate <path>` | one file, as part of the Twin with the nearest `twin.toml` |
| `ValidateTwin`, `luncosim --validate <twin>` | a Twin folder: namespaces, manifests, and every scene matched by `[usd] default_scene` and `scenes` |

```rhai
cmd("RunLint", #{});
query("GetDiagnostics", #{ scope: "loaded_stages" });  // { complete, ok, errors, warnings, diagnostics[] }
```

- Lint runs only when asked. Nothing lints on load, per tick or in the background; only the physics-solver checks below react to events.
- `complete: false` means still running. Only a completed `ok: true` report is clean. Scopes are `loaded_stages`, `twin` and `physics`.
- `ValidateAsset` also reports what the loader would refuse. Its domain facts are merged at the top level: nested facts would make
  every rule match nothing.
- `ValidateAsset` cannot see runtime port owners. Accept a scene with a live `RunLint`.
- `bind_policy("lint.usd", "lint_usd", source)` replaces the rules; the next `RunLint` uses them.
- A static lint cannot certify an assembled mechanism as stable. Contact and topology need a behavioral test.

### Queries prepare in the background

`ValidateAsset`, `ValidateTwin`, `ValidateSysml` and single-file `AnalyzeSysml` answer `pending` with an `operation_id`. Poll the same
query with only that id. `ready` and `failed` are returned once; an unknown or consumed id is refused.
`lunco://scripting/tools/asset_preflight` does this for a scenario. Work is bounded by `QueryPreparationLimits`, and a result
is dropped when its Twin, mount, policy or document changed meanwhile. Browser preparation runs cooperatively on the page's executor.

A mounted `AnalyzeSysml` reads the ready source-set snapshot and reports `pending`, `ready`, `failed` or `unprepared`. Run
`ValidateSysml` after `ready`. USD crate (binary) files fail the text dependency inspector explicitly.

## USD rules

`assets/scripting/policy/lint_usd.rhai` is the list of rules and messages. The parts that are easy to misread:

- **A joint endpoint resolves upward.** UsdPhysics resolves an endpoint that is not a body to its nearest ancestor body. A mounted
  component names its own root and knows nothing of its host. `joint-target-not-a-body` means that it resolves to *no* body.
- **A declared connector is an interface, not a wire.** A part may declare `connectors:p` without knowing who wires it. Only an
  authored `.connect` outside every component network is an error.
- **Hierarchy is namespace; a joint is attachment.** An internal part is mass and geometry without a body. A part that moves needs a
  body and a joint together.
- **Vehicle geometry needs an explicit collision answer**: an enabled `PhysicsCollisionAPI` shape, an owning
  `PhysxVehicleWheelAPI`, or explicit visual-only intent (`collisionEnabled = false`, `purpose = "guide"`, or a `proxy` shape).
- **Mass**: UsdPhysics counts only enabled colliders toward a body's mass. A `LunCoMassContributionAPI` point mass must hold none.
- **Connections have two checks.** Authored facts prove source paths and types. A runtime provider (body, joint, raycast, compiled
  model) is checked against the live `PortRegistry`: `connection-source-runtime-port-missing` is an error, and `-pending` means run
  the lint again after projection.
- **`port-owner-collision`**: two runtime owners expose one public port name. Rename or remove one in the authoring; do not add a retry
  or an input handler.
- Omitted drive force limits are unlimited, as in USD.

## Twin rules

The Twin inspector scopes names to their resolver: Modelica classes to the source root, Rhai tools to the tool registry, WESL modules to
their folder. Only the same namespace, name and scope collide. An unreadable source is an error. Collisions warn by default; pass
`policy: "error"` in CI.

The Twin's `runtime_ui` manifest is checked for missing files, invalid templates, a binding to an undeclared property and a `{name}`
without a declaration. Whether a namespace is published is known only at runtime; see
[surface diagnostics](runtime-authored-ui.md#surface-diagnostics).

For a `.css` file, `ValidateAsset` pairs it with the `runtime_surfaces.json` beside it. `scale-over-text` warns when `scale` applies
to text: glyphs are rasterized at the authored size and stretch. Use `--font-*` and `rem`.

## Live physics checks

`lunco-scene-validation::physics_lint` calls `lint.physics` when the owner publishes a change. It alters no solver state.

- **Substeps.** A live count above the scene's own (default 8, range 1–64, `lunco:physics:substeps`) gives
  `physics-substeps-above-standard`, an advisory about cost. It clears when the count returns. Gate:
  `scripts/api/test_physics_solver_profile.py`.
- **Contact penetration.** After each step the deepest point of every touching pair with a dynamic body is compared with its limit. The
  default is 5 mm. Set `lunco:contact:maxPenetration` with `LunCoContactLimitAPI` on an object or a scene root; the nearest ancestor
  applies, and the stricter of two bodies wins. A discrete solver cannot stay below about one substep of travel, so depth up to
  `max(limit, 1.5 × approach_speed × substep)` is information about the impact, and deeper is a warning. A contact clears at 80 %
  of its limit. Gate: `assets/scenes/tests/contact_penetration_lint.usda`.

## Adding a rule

1. Add it only when the mistake is always wrong, invisible at runtime and decidable from the authored stage. Noise kills linters.
2. Fire on the claim, not on the words it is written in.
3. Add a negative fixture. `assets/scenes/tests/lint_selftest.usda` covers the whole chain, including a correct body that must stay
   silent. `connection_preflight.usda` covers connections, and `parts_attached.usda` is the physical counterpart.
4. Build findings field by field with `finding()` and messages with `+=`. Rhai's expression-complexity limit makes a large nested map
   literal fail to compile, and then the whole policy registers nothing.
