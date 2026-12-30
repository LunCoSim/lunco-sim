---
name: luncosim-architecture
description: >
  Design or review a LunCoSim engine feature that crosses USD, Modelica, Avian,
  Rust, and Rhai. Use for "where should this live", a new reusable component,
  sensor, actuator, generated Modelica network, USD schema or `lunco:` field,
  scene lifetime and teardown, simulation or window World ownership, async
  preparation, or replacing a legacy path cleanly. To choose only the language
  for one piece of behaviour, use rust-rhai-modelica-boundary; for USD projector
  internals, usd-projection; for assembling a mission from existing parts,
  compose-multidomain-twin.
---

# LunCoSim architecture

Give each concern one owner in its native representation, prove a real consumer
reads it, and delete whatever it replaces.

## 1. Find the owner

| Concern | Owner | Runtime role |
|---|---|---|
| Scene structure, identity, topology, frames, connections, component parameters | USD | Rust projects the composed stage and never invents missing topology |
| Continuous equations, sampled state, control laws, filters, physical networks | Modelica | Rumoca compiles and steps the model |
| Rigid bodies, contacts, forces, torques, joints | Avian, through USD-authored physics | Rust exposes generic mechanics |
| Sequencing, events, policy, objectives, verdicts | Rhai or behaviour trees | `on_tick` only for test verdicts |
| Requirement intent, normative tolerances, verification identity | SysML | Rhai observes and gives evidence |
| Asset address algebra | `lunco-assets-path` | Keeps scheme authority; rejects root escape |
| Asset resolution and bytes | `lunco-assets-core`, `lunco-storage` | Adapters supply only source context |
| Projection, scheduling, hot paths | Rust | Generic; no vehicle or sensor names |

If a report says a capability is missing, run
[`capability-discovery`](../capability-discovery/SKILL.md) first and classify
the gap:

```text
engine substrate | reusable asset | mission assembly | external dependency | evidence gap
```

An absent mission asset is not an absent engine capability. Record the source
path and the strongest state you observed: parsed, composed, contract-ready,
solver-running, numerical behaviour, or visual behaviour. Only an engine gap
that survives an authored fixture justifies Rust.

## 2. Read the contract you will touch

Read only the rows that apply. The references hold the constraints that reviews
most often find broken.

| Change | Read |
|---|---|
| New `lunco:` property, schema, or USD reader | [USD standard map](references/usd-standard-map.md), [clean architecture and USD standards](../../docs/architecture/clean-architecture-and-usd-standards.md) |
| Scene-owned resource, entity, queue, cache; load, reset, Twin close | [Lifecycle and simulation admission](references/lifecycle-and-simulation.md), [architecture 61](../../docs/architecture/61-scene-lifecycle-and-teardown.md) |
| Async work, worker, tick order, Rhai dependency plan, session input | [Lifecycle and simulation admission](references/lifecycle-and-simulation.md), [architecture 62](../../docs/architecture/62-deterministic-runtime-and-async-boundaries.md) |
| Hook, native provider, cadence, telemetry, published value | [Hooks, cycles and publication](references/hooks-cycles-and-publication.md) |
| Command or query owner, panel, camera, viewport, anything the window reads | [Window and presentation](references/window-and-presentation.md), [architecture 63](../../docs/architecture/63-simulation-thread-ownership.md) |
| Document, asset catalog, dataset, shader, texture, terrain | [Assets, documents and rendering](references/assets-documents-and-rendering.md) |
| Generated Modelica network, its diagram or its policy | [Generated Modelica networks](references/generated-modelica-networks.md) |

## 3. Audit the standard schema

Before you create a `LunCo*API` or a `lunco:*` property:

1. Inspect the `openusd-schemas` declarations selected in Cargo and the
   maintained USD or PhysX schema that owns the concept.
2. Use the standard field when it exists: `UsdGeom` for transforms, geometry,
   cameras, visibility and purpose; `UsdShade` for connectable graphs and
   materials; `UsdLux` for lights and shadows; `UsdPhysics` for bodies, mass,
   collision, joints, limits and drives; metadata and `assetInfo` for
   descriptions and asset identity; USD connections for graph edges.
3. Add a LunCo schema only for semantics without a standard owner: mission or
   celestial meaning, engine program allocation, a LunCo sensor configuration,
   terrain generation policy, control-session ownership. Keep it narrow.
4. If a custom field overlaps a standard one, move every reader and asset to the
   standard spelling in one change and delete the custom field. Never read both.

## 4. Build the part

### Component

1. Put reusable geometry, physics, parameters and Modelica source under
   `assets/`. Keep scene-specific opinions in the composing scene layer.
2. Give a component one default prim and `kind = "component"`; give a composed
   vehicle `kind = "assembly"`.
3. Attach with a USD physics joint and its authored frames. Hierarchy is
   namespace. A mounted rigid body without a joint is a free body.
4. Make each actuator or sensor a reusable asset, instantiated and connected in
   USD. The vehicle model consumes local-frame ports and does not know that a
   part is an RCS engine, reaction wheel or altimeter.
5. Let Avian apply force or torque at the authored actuator frame. Do not add an
   emitter for one actuator family, convert to world coordinates in Modelica, or
   keep a parallel actuator registry.
6. Expose physical values as typed USD or Modelica parameters, never hidden in
   Rust, Rhai or a renderer. Named constants are fine for presentation geometry,
   spacing and typography when clearly separate from physics.

### Sensor and controller

1. Rust publishes raw Avian observations through generic ports: distance,
   validity, normal, point, relative velocity. It does not name an "altimeter".
2. USD holds placement, frames, collision filters, parameters and connections.
3. Modelica holds filtering, derivatives, frame conversion, attitude reference,
   PID, thrust mixing, fuel and actuator dynamics, all in local frames.
4. The parsed Modelica contract decides the kind of a name. A `parameter` goes to
   the parameter set; only an `input` enters runtime wiring. A missing required
   port is an authoring error with a diagnostic, never an alternate name or zero.
5. Wire outputs to generic body or actuator ports with native USD connections.
   Autopilot, API and scenario writes use the same path.
6. Manual handoff uses possession and the authored authority signal. Do not add a
   second `manual` flag. See
   [`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md).

### Attached program

`AttachProgram` is the one command that binds a `.mo`, `.py`, `.rhai` or
behaviour-tree source to a USD prim. It lowers a complete `ProgramAttachSpec`
(source, scalar inputs and outputs, defaults, connections, `realtimeSafe`) into
one journalled change set. The Models palette, `assembly_edit::attach_program`,
HTTP and the Assembly Editor all use it. Do not insert an ECS marker or keep a
second program registry. An empty port contract is a valid source-only
attachment, not a running participant.

### Numerical boundary

- Resolve authored names when an interface or connection is admitted, then use
  `PortRegistry` slots in steady exchange. Keep the registry, entity, topology and
  owner leases and the atomic batch validation. Never treat a name as permission,
  reinterpret a stale slot, or persist a local slot; persisted identity is text.
- `ModelicaVariables` owns accepted values; reflection respects
  `ReflectReadOnly`, so edits go through typed domain commands.
- `DeclaredOutputPorts` admits names and their structural key together; readers
  use the retained key and do not rehash.
- Avian admission has one numeric contract, `lunco-physics::avian_backend`. The
  BigSpace bridge checks f64 poses and collider supports before the step, and
  `GridSpatialQuery` and USD projection reuse its predicates. A failed live
  invariant raises the scene fault; do not turn it into a per-query fallback or a
  lint warning.
- Keep native `f64` values in hot loops; arrays are for interchange only. Resolve
  numeric settings once per report or solve. They never replace a SysML tolerance
  and never become a global epsilon.
- `assets/scripting/tools/mechanical_relations.rhai` is the extension point for
  CAD-like predicates. Do not grow a Rust registry of relation names.

### Rhai task callbacks

Task leaves accept closures (`|me| ...`) or named callbacks (`Fn("name")`,
declared `fn name(me)`). `me` is the host entity id; persistent state is the
driver-bound `this`. Rhai map parameters are copies: a helper that changes state
returns the map, and the callback assigns it back to `this`.

## 5. Put it in the right crate

- A domain `CorePlugin` holds headless-safe state, lifecycle, commands and
  mechanisms. Add a UI plugin only for panels and visuals, never to host a query.
- If importing the API crate from a core domain would create a cycle, put the
  provider in a small `*-api` crate that each API-capable composition root
  installs.
- Omit a capability by not installing its plugin. A system behind a server-mode
  `run_if` still sits in the schedule.
- The workbench, presentation and window split is in
  [Window and presentation](references/window-and-presentation.md).
- Update [`crates-index.md`](../../docs/crates-index.md) for crate changes.

## 6. Replace a superseded contract

1. Write a positive test of the replacement first. Add a negative case only when
   rejection is itself a public contract.
2. Update source assets, schema source, reader, projection, commands, docs and
   skills together.
3. Delete the old property, alias, branch, fallback reader and shim.
4. Regenerate `generatedSchema.usda` and `plugInfo.json`; never edit them.
5. Verify parse, composition, contract, projection, solver and the real binary.

A permitted default is one that the USD or Modelica schema declares. A numerical
guard, such as a positive epsilon, is not a fallback; name it as a guard.

## 7. Verify

Run the smallest relevant check, then the production binary:

```bash
cargo run -p lunco-usd-authoring --example gen_schema -j 4 --            # regenerate
cargo run -p lunco-usd-authoring --example gen_schema -j 4 -- --check    # staleness gate
cargo test -p lunco-usd-sim-cosim --test usd_connection_mechanics -j 4   # connection derivation
"$LUNCOSIM_BIN" test --scene scenes/tests/sensor.usda                    # one scene gate
```

Report each level separately: parsed and composed; contract and topology
accepted; solver behaviour observed; visual behaviour observed; warnings that
remain, above all rejected force loops and solver warnings. A source parse or a
unit test never proves that a scene is physically correct.

Keep long USD fixtures and asset assertions in authored `.usda` and Rhai scene
tests. Rust test stages stay minimal and cover only what the production query and
command surface cannot observe.
