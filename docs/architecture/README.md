# Architecture

How LunCoSim fits together, and why. [Specs](../../specs/) are contracts, crate READMEs say how to use
a crate, [skills](../../skills/README.md) are task runbooks.

> **A doc here describes what IS.** No change history. Keep a short reason where it stops someone from
> bringing back a costly bug. When a plan or audit is done, delete it; git remembers it.

Every doc here, except this index, starts with a status line:

```
> Status: Active | Design | Draft · Audience: <who should read this>
```

**Active**: as built. **Design**: agreed but not fully built; say what is missing, as
[`14-simulation-layers.md`](14-simulation-layers.md) does. **Draft**: a proposal. One doc can have two
states for different parts.

## Start here

1. [Overview](00-overview.md): what LunCoSim is, tiers, crate layers
2. [Vocabulary](01-ontology.md)
3. [Documents](10-document-system.md): how authored content is edited
4. [API](12-api.md): the one command path for UI, scripts, agents and tests
5. [Clean architecture](clean-architecture-and-usd-standards.md): who owns what

## Foundation and framework (00–19)

| Doc | Covers |
|---|---|
| [`00-overview.md`](00-overview.md) | tiers, collaboration, crate layers |
| [`01-ontology.md`](01-ontology.md) | terms: port, connection, participant, `ControlStream` |
| [`10-document-system.md`](10-document-system.md) | documents, operations, undo |
| [`11-workbench.md`](11-workbench.md) | window layout, perspectives, panels, menus, settings |
| [`12-api.md`](12-api.md) | HTTP contract, readiness, diagnostics; writing a command or query |
| [`13-twin-and-workflow.md`](13-twin-and-workflow.md) | Twins, `twin.toml`, dependencies, settings, opening and saving |
| [`14-simulation-layers.md`](14-simulation-layers.md) | design: scenario, run, several clocks and fidelities |
| [`16-document-identity-and-collaboration.md`](16-document-identity-and-collaboration.md) | document identity, merging, layers |
| [`17-view-and-intent.md`](17-view-and-intent.md) | input to intent to port; which camera is shown; control authority |
| [`camera-follow-policy.md`](camera-follow-policy.md) · [`pivot-camera.md`](pivot-camera.md) | the follow camera and its policy; the design-view camera |
| [`18-unified-journal-and-history.md`](18-unified-journal-and-history.md) | the edit journal: undo, history, sync |
| [`command-journal.md`](command-journal.md) | capture and export of simulation input; playback is not built |
| [`19-unified-time-and-clock.md`](19-unified-time-and-clock.md) | tick, transport, step rate, drawn time, celestial time, animation |

## Domains (20–29)

| Doc | Covers |
|---|---|
| [`20-domain-modelica.md`](20-domain-modelica.md) | Modelica documents, compilation and simulation |
| [`21-domain-usd.md`](21-domain-usd.md) | USD as the authored scene; which schemas are read |
| [`22-domain-cosim.md`](22-domain-cosim.md) | ports, connections and the co-simulation step |
| [`23-domain-environment.md`](23-domain-environment.md) | gravity, lighting, Sun |
| [`24-domain-sysml.md`](24-domain-sysml.md) | SysML: supported subset, limits, constraints |
| [`25-experiments.md`](25-experiments.md) | batch runs and sweeps; how a run finds its class and bounds |
| [`28-modelica-realtime-physics.md`](28-modelica-realtime-physics.md) | which programs may drive predicted physics |
| [`29-rumoca-runtime-contracts.md`](29-rumoca-runtime-contracts.md) | the Modelica compiler and solver contract |

## Vehicles, scenarios and platform (30–39)

| Doc | Covers |
|---|---|
| [`30-wasm-web-worker.md`](30-wasm-web-worker.md) | the browser build |
| [`SYNC_ARCHITECTURE.md`](../../crates/lunco-networking/SYNC_ARCHITECTURE.md) | networking: replication and prediction |
| [`33-spacecraft-modeling.md`](33-spacecraft-modeling.md) | modelling a spacecraft |
| [`lander-actuation-modelica.md`](lander-actuation-modelica.md) | from lander control to force |
| [`propulsion-plume.md`](propulsion-plume.md) | the plume model and its rendering |
| [`body-acceleration.md`](body-acceleration.md) | measured acceleration of a body |
| [`34-scenario-and-multidomain.md`](34-scenario-and-multidomain.md) | missions and multi-domain vehicles |
| [`35-animate-perspective.md`](35-animate-perspective.md) | draft: a timeline editor |
| [`38-domains-as-packages.md`](38-domains-as-packages.md) | physical domains as content; the acausal and causal rule |

## Subsystems (40–49)

| Doc | Covers |
|---|---|
| [`40-asset-io.md`](40-asset-io.md) | reading and writing assets |
| [`41-axes-and-units.md`](41-axes-and-units.md) | axes and units: convert once, on import |
| [`42-ui-frame-discipline.md`](42-ui-frame-discipline.md) | what UI may do each frame |
| [`43-orbital-view.md`](43-orbital-view.md) · [`44-surface-orbital-spaces.md`](44-surface-orbital-spaces.md) | bodies, sites and orbits; surface and inertial frames |
| [`45-big-space-correct-usage.md`](45-big-space-correct-usage.md) | large coordinates and the floating origin |
| [`48-assembly-editor.md`](48-assembly-editor.md) · [`editor-authoring-capability-gaps.md`](editor-authoring-capability-gaps.md) | the Assembly editor, and what it still lacks |
| [`49-control-programs-and-live-rebuild.md`](49-control-programs-and-live-rebuild.md) | control programs and rebuilding a live scene |
| [`49-connectivity-link-kernel.md`](49-connectivity-link-kernel.md) | line of sight and links |

## Authoring contracts (50–59)

| Doc | Covers |
|---|---|
| [`50-usd-driven-visuals.md`](50-usd-driven-visuals.md) | beams, plumes, ribbons and strokes driven by simulation |
| [`51-cinematic-camera.md`](51-cinematic-camera.md) | camera paths |
| [`53-usd-suspension-specification.md`](53-usd-suspension-specification.md) | wheels and suspension |
| [`54-electrical-domain-and-modelica-libraries.md`](54-electrical-domain-and-modelica-libraries.md) | electrical networks; Modelica libraries of a Twin |
| [`55-building-vessels-rovers-and-landers.md`](55-building-vessels-rovers-and-landers.md) | step by step: a rover or lander |
| [`55-scene-addressing-and-roots.md`](55-scene-addressing-and-roots.md) · [`56-asset-resolution-and-cache.md`](56-asset-resolution-and-cache.md) | scene and asset addresses; resolution and cache |
| [`asset-processing.md`](asset-processing.md) | recipes that prepare datasets |
| [`57-dem-georeferencing.md`](57-dem-georeferencing.md) | terrain rasters that carry their own georeference |
| [`58-vessel-envelope-and-routes.md`](58-vessel-envelope-and-routes.md) · [`waypoints-in-usd.md`](waypoints-in-usd.md) | vehicle limits derived from the vehicle; routes in USD |
| [`parametric-geometry-and-constraints.md`](parametric-geometry-and-constraints.md) | generated geometry and constraints |

## World and runtime (60+)

| Doc | Covers |
|---|---|
| [`60-curvature-elevation-and-gravity.md`](60-curvature-elevation-and-gravity.md) | terrain on a curved body |
| [`61-scene-lifecycle-and-teardown.md`](61-scene-lifecycle-and-teardown.md) | loading and retiring a scene without leftovers |
| [`62-deterministic-runtime-and-async-boundaries.md`](62-deterministic-runtime-and-async-boundaries.md) | order, clocks and asynchronous work |
| [`63-simulation-thread-ownership.md`](63-simulation-thread-ownership.md) | the simulation thread and the window |
| [`63-data-formats-for-scripts.md`](63-data-formats-for-scripts.md) | file formats that scripts can read |
| [`64-chrono-physics-backend.md`](64-chrono-physics-backend.md) | **Draft.** Chrono as an optional native physics backend: what to measure before it is chosen |

## Cross-cutting

| Doc | Covers |
|---|---|
| [`clean-architecture-and-usd-standards.md`](clean-architecture-and-usd-standards.md) | ownership; when a custom USD schema is allowed |
| [`efficiency-and-maintainability.md`](efficiency-and-maintainability.md) | structure and state; cache tiers, mobility, port slots, hashing |
| [`caching-and-precompute-strategy.md`](caching-and-precompute-strategy.md) · [`scenario-program-cache.md`](scenario-program-cache.md) | existing caches and limits; compiled Rhai programs |
| [`render-decoupling.md`](render-decoupling.md) | domain crates state a look; only the render crate draws |
| [`shader-layers-and-params.md`](shader-layers-and-params.md) | shader looks and their parameters |
| [`terrain-substrate.md`](terrain-substrate.md) · [`terrain-layered-rendering.md`](terrain-layered-rendering.md) | the one height source; terrain drawing |
| [`runtime-authored-ui.md`](runtime-authored-ui.md) | HTML surfaces |
| [`simulator-conversation.md`](simulator-conversation.md) | draft: a conversation panel |
| [`telemetry-subsystem.md`](telemetry-subsystem.md) | channels, events and retention |
| [`temporary-diagnostic-visuals.md`](temporary-diagnostic-visuals.md) | temporary overlays |
| [`rhai-integration.md`](rhai-integration.md) · [`rhai-task-tree.md`](rhai-task-tree.md) | the scripting runtime; the task-tree schema. How-to: [scripting guide](../scripting-guide.md) |
| [`hook-policies.md`](hook-policies.md) · [`native-hook-providers.md`](native-hook-providers.md) | policy hooks in Rhai; native hook providers |
| [`lint-substrate.md`](lint-substrate.md) | lint facts and rules |
| [`rhai-test-strategy.md`](rhai-test-strategy.md) | what to test in Rhai and what in Rust |
| [`tutorial-autopilot-and-port-contracts.md`](tutorial-autopilot-and-port-contracts.md) | tutorials: one control path for people and autopilot |

## Open work

- [Engineering backlog](engineering-backlog-and-standards.md): planned work and rejected standards
- [Reviews](../reviews/README.md): open problems and proposals

## Numbering

A number only suggests an order. Link by filename. Gaps and double numbers are fine; do not
renumber, because that breaks links.
