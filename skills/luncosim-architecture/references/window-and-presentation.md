# Window and presentation

Read this when a change adds a command or query, or touches a panel, camera,
viewport, light, annotation, or anything the window World reads from the
simulation. [Architecture 63](../../../docs/architecture/63-simulation-thread-ownership.md)
owns the threading contract.

## Two Worlds

The simulation World owns bodies, the editable USD stage, scripts, Modelica,
co-simulation, time and sessions. The window World owns input devices, panels,
cameras and viewports. A browser page is split the same way
(`lunco-wasm-thread`): JavaScript objects never cross, and the page never waits.

- Every `#[Command]` names `simulation` or `window`; every `ApiQueryProvider`
  implements `owner()`.
- Read body motion and wheel axles (`PhysicsWheelAxle`) from
  `lunco_physics::snapshot::SimSnapshots`, never from Avian components. Each
  snapshot names its `scene_generation`.
- The window never mints a `GlobalEntityId`. It binds the simulation's id by prim
  path, or by content provenance for an entity without a prim.
- Do not read a device in the simulation World. The window sends held intents with
  `PresentLocalIntents` and serves `InjectWindowInput`.

To send a simulation fact to the window, use the ordered feed:

| Fact | Helper |
|---|---|
| `Clone` resource | `mirror_resource_to_presentation` |
| Event | `forward_event_to_presentation` |
| Component | `mirror_component_to_presentation`, `mirror_component_copy_to_presentation` |
| Recorded signals | `mirror_signals_to_presentation`; samples cross only for histories read with `scalar_history` |
| Modelica rows | `mirror_modelica_rows_to_presentation` (inert replicas) |
| Colliders, joints for window casts | `mirror_query_colliders_to_presentation`, `mirror_query_joints_to_presentation` |

USD edits cross as replayed ops. `replays_without_document` returns false for an op whose
projection reads the document layer; the window then takes a replacement stage. Add a new op of
that kind there.

Commands and queries cross through `lunco_api::CommandRoute`:

- Declare the owner in `#[Command(default, window)]`. The window publishes the
  commands and queries it serves by itself; there is no list to maintain.
- A routed command answers `pending`, then settles under the caller's id
  (`command_settled`). The route already reports a refusal once
  (`routed-command-failed`); do not log it again.
- Routed queries are asynchronous: in Rhai `request_query` and `query_answer`. The
  blocking `query()` rejects them.

A plugin whose systems read no simulation input (`CelestialScenePlugin`,
`EnvironmentLightingPlugin`, `UsdShaderPlugin`) runs in the window from replicas;
its simulation half (`CelestialPlugin`, `EnvironmentPlugin`, `ShaderPortsPlugin`)
stays in the simulation.

## Crates

| Crate | Owns |
|---|---|
| `lunco-workbench-core` | Renderer-independent panel, menu and perspective contracts, tab navigation, source-view commands, `WorkbenchSnapshot` |
| `lunco-workbench-widgets` | egui controls that do not need the shell |
| `lunco-workbench` | The concrete shell: docking, viewport, persistence, command observers |
| `lunco-workbench-guided-ui` | Optional Rhai-driven HUD, spotlight and coach marks |
| `lunco-workbench-browser` | Optional Twin browser and its sections |
| `lunco-luncosim-presentation` | Final status, terrain horizon, USD camera and light, capture bridges |
| `lunco-luncosim-ui` | Window and plugin composition |
| `lunco-updater` | Native updater and its surface |

Domain UI crates implement core contracts and read `WorkbenchSnapshot`; the
shell's `WorkbenchLayout` is private. Rename payloads belong to `lunco-doc-bevy`
or `lunco-workspace`, by the identity they address. For panel work use
[`lunco-ui`](../../lunco-ui/SKILL.md).

## Perspectives and viewports

- A perspective that uses the whole window as its 3D view must set
  `Perspective::scene_visible_when_docked()`, or a side panel deactivates the scene
  camera. The workbench never writes `Camera::is_active`; `lunco-usd-bevy` does.
- Task layouts come from the `workbench.perspectives.defaults` and
  `workbench.perspectives.twin` hooks over `InspectWorkbench` facts, through
  `PerspectiveLayoutPlan`. See
  [Twin perspectives](../../../docs/tutorials/05-twin-perspectives.md).
- The Scenarios menu policy gets readiness and errors as typed facts. Do not add a
  chooser fallback in Rust or a UI-only fixture command.
- Editor view models are keyed by `UsdPreviewId`. Views share the projected stage
  and own a camera; hidden view cameras stay inactive; `UsdPreviewRenderBudget`
  bounds targets. Keep selection in editor-owned session state, and carry
  `DocumentId`, `LayerId` and projection generation in every command.
- `FrameUsdPreviewSelection` frames one exact composed path. It never falls back to
  the whole stage. View-only camera presets live in settings, never as USD prims.

## Input

`lunco-control-core` owns the semantic input contract; `lunco-input-core` owns the
persisted device map (`InputBindingsSettings`). The workbench has its own local
intent surface for editor actions; the avatar has another. Neither reads raw keys.
An invalid live binding is rejected, shown in the status bar, and clears every
semantic map; the workbench stays alive. An invalid persisted section is removed
with a warning. The celestial hierarchy never waits for bindings.

The local avatar is a kinematic camera embodiment that moves with Avian's
`MoveAndSlide` against ordinary `UsdPhysics` colliders. A Twin setting may choose a
documented unsafe policy; a missing or malformed setting stays safe.

## Sky, light and shadow

- Physical providers read `lunco-time::CelestialClock` at communication boundaries
  and publish `PrescribedSimulationPose`. Rendering reads the `CelestialTime`
  sample. Terrain, stations and links stay on the one body-fixed grid.
- `SunState` is irradiance, not a direction source. A rate up to 100,000x keeps
  Avian and Modelica at their normal step.
- A celestial root owns its finite body target exclusively. Withdraw a static ray
  that was seeded before classification.
- Ordinary moving objects use USD `timeSamples` through
  `lunco-usd-bevy-animation`, and figures `UsdSkel` through `lunco-usd-bevy-skel`. Do not add a mission trajectory component or clock.
- Read `UsdLuxShadowAPI.inputs:shadow:enable` from the composed stage for every
  light. Possession, settings or budgets never overwrite it; report an unmet budget
  through the Rhai render policy.
- `ClusterConfig::Single` applies only while no point light, spot light, probe or
  clustered decal exists. Activate a new window camera only after its viewport and
  `Clusters` have positive size. Keep an explicit `ClusterConfig`.

## Derived and diagnostic visuals

- A route or annotation resolves from the composed USD route. Durable point edits
  go to `@runtime@`; a graphics host makes a keyed child with
  `SetSceneViewObject`. Stable frames parse nothing, generate no mesh and write no
  marker; only camera-dependent labels run per frame.
- Diagnostic visuals are runtime presentation. Reuse the `Gizmos` systems with
  handles that carry the Twin, root and mount generation. Do not add a diagnostic
  schema, a physics entity, a per-frame USD edit or another toggle API. A missing
  target is a visible error. See
  [temporary diagnostic visuals](../../../docs/architecture/temporary-diagnostic-visuals.md).
