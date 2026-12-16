# Architecture

The design narrative — how LunCoSim fits together, and *why*. Specs
([`../../specs/`](../../specs/)) are contracts; crate READMEs are how-to-use-it;
these are the reasoning.

> **A doc here describes what IS.** No changelogs, no "recently we fixed…". The
> short *why* notes are deliberate — they are what stops someone re-introducing a
> bug that was expensive to find. A doc whose only content is *how we got here*
> (a migration plan, a completed execution checklist, a closed audit) is deleted
> once the work lands; git remembers it.

Every architecture doc (other than this index) opens with a status line:

```
> Status: Active | Design | Draft · Audience: <who should read this>
```

**Active** = as built (the default). **Design** = agreed shape, not fully built —
say what is missing (see [`14-simulation-layers.md`](14-simulation-layers.md) for
the banner pattern). **Draft** = under live review, may be wrong.

## Start here

1. [`00-overview.md`](00-overview.md) — what LunCoSim is, the three-tier model, crate layers
2. [`01-ontology.md`](01-ontology.md) — the vocabulary: Space System, Port, Connection, Command
3. [`10-document-system.md`](10-document-system.md) — the foundational data model: Documents, Ops, Views
4. [`12-api.md`](12-api.md) — the one command funnel every UI, script, agent and test goes through

## Foundation (00–09)

| Doc | What it covers |
|---|---|
| [`00-overview.md`](00-overview.md) | System overview, three-tier model, crate layering |
| [`01-ontology.md`](01-ontology.md) | Terminology: Space System, Port, Connection, Attribute, `ControlStream` |

## Framework (10–19)

| Doc | What it covers |
|---|---|
| [`10-document-system.md`](10-document-system.md) | Documents, `DocumentOp`s, `DocumentView`s |
| [`11-workbench.md`](11-workbench.md) | UI/UX: workspaces, panels, command palette |
| [`12-api.md`](12-api.md) | Transport-agnostic typed commands + queries. **Three HTTP routes**: `POST /api/commands`, `GET /api/commands/schema`, `GET /api/health` |
| [`13-twin-and-workflow.md`](13-twin-and-workflow.md) | What a Twin is; save / load / workflow |
| [`14-simulation-layers.md`](14-simulation-layers.md) | Twin → Scenario → Run; `Backend`/`Participant` traits |
| [`15-adaptive-fidelity.md`](15-adaptive-fidelity.md) | Multi-clock and level-of-detail |
| [`16-document-identity-and-collaboration.md`](16-document-identity-and-collaboration.md) | Documents vs assets; identity = the path; op addressing decides merge; the layer/resolver/live-layer target |
| [`17-view-and-intent.md`](17-view-and-intent.md) | Cameras and the 5-layer control model |
| [`18-unified-journal-and-history.md`](18-unified-journal-and-history.md) | The edit journal and Twin history |
| [`19-unified-time-and-clock.md`](19-unified-time-and-clock.md) | One clock. The fixed-step grid, warp regimes, USD animation |

## Domains (20–29)

| Doc | What it covers |
|---|---|
| [`20-domain-modelica.md`](20-domain-modelica.md) | Modelica / rumoca; the `output` convention |
| [`21-domain-usd.md`](21-domain-usd.md) | USD as the authored scene; op-driven projection |
| [`22-domain-cosim.md`](22-domain-cosim.md) | The FMI-CS master loop, the **macro-step contract**, control-plane vs data-plane |
| [`23-domain-environment.md`](23-domain-environment.md) | Gravity, lighting, the sun feed |
| [`24-domain-sysml.md`](24-domain-sysml.md) | SysML; see the [Griffin SysML/IR migration review](../reviews/open-griffin-sysml-ir-migration.md) for the current model gap and implementation order |
| [`25-experiments.md`](25-experiments.md) · [`27-target-resolution.md`](27-target-resolution.md) | Batch runs, sweeps, and how a run resolves its target |
| [`28-modelica-realtime-physics.md`](28-modelica-realtime-physics.md) | The **realtime-safe** promise: which programs may drive predicted physics |
| [`29-rumoca-runtime-contracts.md`](29-rumoca-runtime-contracts.md) | Rumoca compilation and public simulation sessions, LunCoSim solver clocks and output admission, and checked artifact persistence |

## Infrastructure (30–39)

| Doc | What it covers |
|---|---|
| [`30-wasm-web-worker.md`](30-wasm-web-worker.md) | Off-thread Modelica in the browser |
| [`../../crates/lunco-networking/SYNC_ARCHITECTURE.md`](../../crates/lunco-networking/SYNC_ARCHITECTURE.md) | The replication mechanisms, wire, prediction, and convergence contract |
| [`33-spacecraft-modeling.md`](33-spacecraft-modeling.md) | The lander slice |
| [`lander-actuation-modelica.md`](lander-actuation-modelica.md) | The powered lander actuation boundary: USD topology, Modelica control/fluids, and Avian force application |
| [`body-acceleration.md`](body-acceleration.md) | Physics-owned net acceleration and gravity-removed accelerometer measurements shared by ports, sensors and graphs |
| [`34-scenario-and-multidomain.md`](34-scenario-and-multidomain.md) | Scenarios, multi-domain vehicles |
| [`35-animate-perspective.md`](35-animate-perspective.md) | Timeline / sequence editor |
| [`38-domains-as-packages.md`](38-domains-as-packages.md) | Composition; the domain-neutral-core thesis (absorbs the deleted 36/37 analyses) |
| [`39-usd-native-migration-plan.md`](39-usd-native-migration-plan.md) | The USD-native core migration |

## Subsystems (40–49)

| Doc | What it covers |
|---|---|
| [`40-asset-io.md`](40-asset-io.md) | Asset I/O policy; the wasm-safe I/O layer |
| [`41-axes-and-units.md`](41-axes-and-units.md) | **Convert once, at the importer.** `StageMetrics` / `ConventionTransform` — a Z-up/cm USD stage imports correctly |
| [`42-ui-frame-discipline.md`](42-ui-frame-discipline.md) | Frame discipline for UI |
| [`43-orbital-view.md`](43-orbital-view.md) | Satellites, ground stations, the site frame; the **IAU/WGCCRE rotation model** |
| [`44-surface-orbital-spaces.md`](44-surface-orbital-spaces.md) | The current surface/body-fixed and orbital/inertial reference-frame contract |
| [`45-big-space-correct-usage.md`](45-big-space-correct-usage.md) · [`46-bigspace-deep-analysis.md`](46-bigspace-deep-analysis.md) | Current `big_space` ownership, f64-to-cell projection, physics bridge, and maintenance checklist |
| [`48-assembly-editor.md`](48-assembly-editor.md) | The Assembly editor, including the generic Rhai model-authoring workflow for human and AI assembly creation |
| [`49-control-programs-and-live-rebuild.md`](49-control-programs-and-live-rebuild.md) | Generic control programs, OBC/FSW composition, and live USD rebuild boundaries |
| [`49-connectivity-link-kernel.md`](49-connectivity-link-kernel.md) | The generic link kernel (comms is a domain over it, not a kernel) |
| [`50-usd-driven-visuals.md`](50-usd-driven-visuals.md) | Beams, plumes, ribbons and incremental terrain strokes: geometry+look authored in USD, generic projection in Rust, policy in Rhai, bound by name (`info:id`). **`radius`/`height` bake at instantiation — live size is `xformOp:scale`**; a `lunco:*` property needs THREE files or it is inert |
| [`51-cinematic-camera.md`](51-cinematic-camera.md) | Authored camera paths (`UsdGeomBasisCurves` + a per-object driven clock). **`Ts` splines are SCALAR-ONLY** — no `double3` translate; hold via the clock tree, never `Playback.mode` |
| [`53-usd-suspension-specification.md`](53-usd-suspension-specification.md) | Wheels and suspensions in canonical PhysX names (`springStrength`/`springDamperRate`), the `LunCo*API` extensions PhysX doesn't model, and detection **by applied schema, never by attribute presence**. A raycast wheel with no resolvable suspension refuses to spawn — no silent defaults |
| [`54-electrical-domain-and-modelica-libraries.md`](54-electrical-domain-and-modelica-libraries.md) | USD assembles / Modelica is the maths / rhai is behaviour, worked on EPS. A physical bus is **one acausal circuit** (`Pin` + `flow`, `connect()` → Kirchhoff for free), one `LunCoProgramAPI` under a domain scope. The shipped `LunCo` library loads demand-driven in the compiler; a Twin's declared or indexed Modelica roots use the same `LoadSourceRoot` pipeline |
| [`55-building-vessels-rovers-and-landers.md`](55-building-vessels-rovers-and-landers.md) | The step-by-step architectural guide for a mission-grade rover or lander — which layer owns which decision |
| [`55-scene-addressing-and-roots.md`](55-scene-addressing-and-roots.md) · [`56-asset-resolution-and-cache.md`](56-asset-resolution-and-cache.md) | **Identity is not location.** A scene is addressed by a root-relative source (`twin://`), a referenced asset by a logical identity (`@lunco://models/x.glb@`) — only the resolver knows paths. A bare relative path outside `assets/` is the failure both close |
| [`57-dem-georeferencing.md`](57-dem-georeferencing.md) · [`59-georeferenced-rasters-as-assets.md`](59-georeferenced-rasters-as-assets.md) | **The raster carries its own spatial reference.** Writing it out (a self-describing GeoTIFF, never a sidecar restating the transform) and reading it back in (an external GIS raster enters as an asset, not through an import subsystem) |
| [`58-vessel-envelope-and-routes.md`](58-vessel-envelope-and-routes.md) | Vehicle capability is **derived, not copied** — slip limit is `atan(μ)`, not a constant retyped into six files. HUD derivation and rhai accessors are built; routes and tiers are proposed |
| [`60-curvature-elevation-and-gravity.md`](60-curvature-elevation-and-gravity.md) | Crop-derived site-to-globe handoff using the Twin's DEM edge samples; radial gravity on curved ground remains design-stage |
| [`parametric-geometry-and-constraints.md`](parametric-geometry-and-constraints.md) | Typed f64 profile geometry, SysML-sourced constraint policy, standard USD output, and the staged toolkit gaps |
| [`61-scene-lifecycle-and-teardown.md`](61-scene-lifecycle-and-teardown.md) | **A scene owns more than its entities.** Structural ownership and `SceneOwned` reclaim entities; `init_scene_resource` installs resource cleanup beside its owner. Domain shutdown, entity-removal callbacks, then resource resets share one boundary for replacement and reload. Remove vs restore, and why gravity is the restore case |

## Cross-cutting

Draft proposal: [Simulator conversation panel](simulator-conversation.md) prepares
the bottom-left status/chat experience and future AI boundary; implementation
and authentication are deferred.

| Doc | What it covers |
|---|---|
| [**`engineering-backlog-and-standards.md`**](engineering-backlog-and-standards.md) | The engineering backlog: adopted standards (ANISE, FMI 3.0, ROS 2, AOUSD conformance), architecture debt, testing debt, the measure-first list, the watch list, and **validated non-adoptions** — recorded so they don't get re-litigated. The deliberate exception to "describes what IS", and un-numbered because it spans every range rather than sitting in one |
| [`clean-architecture-and-usd-standards.md`](clean-architecture-and-usd-standards.md) | Ownership boundaries and the standard-schema gate for USD, Modelica, Avian, Rhai, and Rust |
| [`runtime-authored-ui.md`](runtime-authored-ui.md) | Native HTML/CSS-like surfaces, application and workspace ownership, exposure bindings, and hot reload |
| [**`render-decoupling.md`**](render-decoupling.md) | **The material is the boundary.** Domain crates state appearance *intent* (`PbrLook`, `ShaderLook`, `SceneCamera`, `WorldLabel`); only `lunco-render-bevy` names `bevy_pbr`. It also records host-scoped Bevy state/input-focus features. This is why `--no-ui` links no wgpu/`bevy_render`/egui/winit — and why the `cargo tree` guard exists |
| [**`shader-layers-and-params.md`**](shader-layers-and-params.md) | Shader looks: WESL-reflected `dyn_params` and named texture layers. Parameter names, ranges and defaults come from the shader source — **adding a parameter is editing a shader, not editing Rust** |
| [`command-journal.md`](command-journal.md) | One op log for identity, undo and sync. **Document-domain ops are journaled; command/session replay is not built** |
| [`terrain-substrate.md`](terrain-substrate.md) · [`terrain-layered-rendering.md`](terrain-layered-rendering.md) · [`terrain-editor-preview-handoff.md`](terrain-editor-preview-handoff.md) | The height oracle (one `HeightSource` from orbit to rover), the layered Data→Transfer→Blend rendering pipeline, and the Editor-preview terrain integration handoff |
| [`terrain-precompute-plan.md`](terrain-precompute-plan.md) | **Evidence.** Historical dense-pyramid size and coarse mesh bake measurements; the current streamed terrain contract is in terrain-substrate |
| [`native-hook-providers.md`](native-hook-providers.md) | Twin-approved native implementations of reflected hook contracts, typed ABI/lifecycle boundaries, and the consumed terrain-kernel extension point |
| [`telemetry-subsystem.md`](telemetry-subsystem.md) | Channels, rates, clock binding, retention, and the shared signal registry |
| [**`lint-substrate.md`**](lint-substrate.md) | Authoring mistakes that have no runtime symptom. **Facts in Rust, rules in rhai policy** (`lint.<domain>`), one linter per domain, findings in one report. Nothing lints on load or on a physics cadence — `RunLint` is an explicit authoring/preflight verb |
| [`temporary-diagnostic-visuals.md`](temporary-diagnostic-visuals.md) | Temporary camera/collider diagnostics use one Twin-scoped lease and the existing Gizmos path; Rhai chooses targets/policy, Rust owns runtime snapshots and lifecycle, and USD/physics remain untouched |
| [`derive-substrate.md`](derive-substrate.md) | The unified derived-artifact substrate (async compute/bake patterns) |
| [`caching-and-precompute-strategy.md`](caching-and-precompute-strategy.md) · [`scenario-program-cache.md`](scenario-program-cache.md) | Caching strategy; the rhai program cache |
| [`efficiency-and-maintainability.md`](efficiency-and-maintainability.md) | **The North Star + substrates B–E in full**: the one principle, the tier ladder, `lunco-precompute` (B), `Mobility` (C), ports resolve→handle (D), `lunco-hash` (E) |
| [`editor-authoring-capability-gaps.md`](editor-authoring-capability-gaps.md) | Remaining generic capabilities that shorten the live component edit/checkpoint loop without adding a second USD writer |
| [`rhai-integration.md`](rhai-integration.md) | Why rhai, and the as-built scripting surface. The *how-to* is [`../scripting-guide.md`](../scripting-guide.md) |
| [`hook-policies.md`](hook-policies.md) | Function-shaped policy seams: owner-side macro declarations, link-time reflection, dynamic application/Twin policy loading, typed Rhai/API binding, and failure semantics |
| [`63-data-formats-for-scripts.md`](63-data-formats-for-scripts.md) | **Rust reads the bytes, Rhai gives them meaning.** Which formats live where (Twin file reads, CSV, JSON Lines, GeoJSON, STAC, GeoTIFF), the celestial and geodesy functions scripts call, and the shared worker-handle mechanism |
| [`62-deterministic-runtime-and-async-boundaries.md`](62-deterministic-runtime-and-async-boundaries.md) | Cross-domain tick ordering, async preparation and revision admission, causal dependencies, numerical scope, and the remaining deterministic replay contract |
| [`63-simulation-thread-ownership.md`](63-simulation-thread-ownership.md) | Design: dedicated simulation thread, snapshot and command boundary, staged migration, and the path to several worlds, networking, SIL and HIL |
| [`rhai-test-strategy.md`](rhai-test-strategy.md) | Test ownership, the Rust/Rhai boundary, and production verification commands |
| [`waypoints-in-usd.md`](waypoints-in-usd.md) | Routes and waypoints as authored USD, not runtime-only state |
| [`tutorial-autopilot-and-port-contracts.md`](tutorial-autopilot-and-port-contracts.md) | Same control path for human/autopilot tutorial tests; declared cosim topology versus live samples |

## Open issues & posture

- [`../reviews/open-rbac-not-enforced.md`](../reviews/open-rbac-not-enforced.md) — network command/session authorization is enforced; the loopback API remains a trusted local-authoring boundary and must not be exposed publicly
- [`../reviews/`](../reviews/) — standing issues (`open-*.md`) and dated audit reports

## Numbering

| Range | Category |
|---|---|
| `00`–`09` | Foundation |
| `10`–`19` | Framework |
| `20`–`29` | Per-domain design |
| `30`–`39` | Infrastructure & deployment |
| `40`–`49` | Low-level subsystems |
| `50`–`59` | Authoring contracts — what a scene, an asset or a vessel may state, and how it resolves |
| `60`+ | Physical fidelity — planned work on the world model itself |
| un-numbered | Cross-cutting substrates and boundaries |

A number is an ordering hint, not an identifier: docs are linked by filename, so
gaps (`32`, `47`, `52`) and the two `55-*` docs are harmless and are **not**
renumbered — renumbering would break every inbound link for no reader benefit.

Artifact preparation and dynamic processing are specified in
[`asset-processing.md`](asset-processing.md): manifest-owned ordered recipes,
native spherical raster sampling, Rhai/WESL/Modelica/external stages, and atomic
publication of validated cache artifacts.
