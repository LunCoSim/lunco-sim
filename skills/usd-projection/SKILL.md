---
name: usd-projection
description: >
  Extend or diagnose the Rust code that turns USD into ECS entities (the
  `lunco-usd*` crates): support a new prim type or attribute, trace an authored
  field that is ignored, or fix an edit that does not save, undo, replicate or show
  on screen until reload. Also for composed reads, references, transforms, material
  binding, previews and live edit owners. To edit an assembly in the running Editor
  use edit-usd-assembly; to author scenes, build-usd-scene; to decide which layer
  owns a fact, luncosim-architecture.
---

# USD to ECS projection

**USD is the source of truth for authored facts.** ECS owns live simulation and view
state. An authored prim is projected into ECS; a live change never writes back by
itself. Projection is never a second source of truth.

Before you add a field, check the
[standard-schema boundary](../../docs/architecture/clean-architecture-and-usd-standards.md).
The domain contract is [USD domain](../../docs/architecture/21-domain-usd.md).

| Need | Read |
|---|---|
| Transforms, visibility, purpose, materials, curves, assets, relationships | [Native reads](references/native-reads.md) |
| Loading, references, dependent sources, reload, Twin close, generated networks | [Loading and admission](references/loading-and-admission.md) |
| Previews, view tabs, `ResolveUsdTarget`, `SyncUsdDocument`, proposals | [Previews and editor tools](references/previews-and-editor-tools.md) |
| Which gate proves the change | [Verification gates](references/verification-gates.md) |

## Is it an authored edit at all?

| Change | Route |
|---|---|
| Must survive save and reload | `ApplyUsdOp` / `ApplyUsdOps` |
| Rename an authored property | `MoveProperty` op; it keeps metadata, samples and connections |
| Composed opinion for display only | `ApplyUsdTransientOps` (`@view@`; no save, undo or journal) |
| Discrete live pose | `TransformEntity` with live intent (the default) |
| Continuous motion | Declared joint inputs, `SetPortsBatch` |
| Collider on or off | `SetColliderEnabled` |
| Bodies, contacts, occluders and visuals in one transition | `SetSceneParticipation`, all movable bodies of a jointed group in one request |
| A rigid body put at any distance | `SetSceneParticipation`: `active: false` with the pose, then `active: true` |
| A part and what carries it, moved together | `SetSceneParticipation` `poses` in any order; `local: true` gives a pose relative to the parent |
| Visibility, colour, text of admitted geometry | `SetSceneView`: `visibility` with a `Bool` on the subtree root; `material.base_color` or `material.emissive` with `#{LinearRgb:#{value:[r,g,b]}}`; `"Clear"` restores the authored value |
| Generated replay objects, physical groups | `ReplaceRuntimeObjects`, `QueryRuntimeObjects`; physical groups need paused standalone transport |
| Markers and overlap sensors | `SetRuntimeMarker`, `QueryRuntimeMarkers` |
| Route ribbons, edit ghosts | `SetSceneViewObject`, `UpdateUsdCurveView` |

Live commands publish no USD notice and do not advance the document generation. Do not
store interaction state in `@runtime@` or `@view@`. See
[live values and saved settings](../../docs/architecture/50-usd-driven-visuals.md#live-values-and-saved-settings).

## The pipeline

```
UsdOp ──► UsdDocumentRegistry::apply        journals and inverts
            │
            ▼
        CanonicalStage (openusd, NonSend)   StageSink → RawStageChange
            │
            ▼
        project_stage_changes               lunco-usd-bevy-runtime-core/src/live_consume.rs
            ├── resynced   → structural: spawn or despawn prims
            └── info_only  → attribute only: transform, light, claimed owners
            │
            ▼
        UsdSceneProjectionQueued            bounded per-frame queue
            │
            ▼
        UsdProjectionPlugin                 structure and look, every host
        UsdVisualPlugin                     meshes, presentation hosts only
        UsdAnimationPlugin                  timeSamples
        UsdSkelPlugin                       skeletons, blend shapes
```

- On first load a worker composes the layers into an immutable
  `UsdStageProjectionPlan`. The projector reads only that plan: it parses nothing and
  walks no live stage on the UI thread. Later edits use the live `StageView` through
  the same `UsdRead` contract.
- A `--no-ui` host or a headless scene test has no `Mesh3d`. To check structure, wait
  for `QueryUsdPrim` `topology.binding.state == "projected"`. Run mesh assertions in a
  windowed or `--offscreen` session.
- Wait for the outcome, not for frames: `usd.document.projected` for composed reads
  (its `changed_prim_paths` tells you whether your facts changed),
  `usd.projection.visuals_ready` or `usd.projection.visuals_failed` for visuals, and
  `UsdSceneProjectionFailed` for a failed prim.

## Law 1: every authored edit goes through `ApplyUsdOp`

An edit that is not a `UsdOp` is missing from save, journal, undo and replication.

```rust
commands.trigger(ApplyUsdOp { doc_id: doc, parent_gen: None, op });      // one op
commands.trigger(ApplyUsdOps {
    doc_id: doc, parent_gen: None, label: "Edit material".into(), ops,
}); // one atomic edit and one undo step
```

- Use `ApplyUsdOps` when one intent needs several ops. A loop of single ops gives
  several undo steps and leaves the object half-edited after one undo.
- An op that adds a layer dependency answers `pending`. Await `command_result(id)`
  before a dependent command or a verdict.
- Write an ECS component directly only for state that is not in the document, such as
  a hover highlight.
- `AttachProgram { doc_id, spec }` is the one way to attach a program.
- To commit an absolute pose, plan the whole ordered stack with
  `lunco_scene_authoring::local_pose::local_pose_ops`, at the pose time on screen.

## Law 2: ask the scene root, never guess

```rust
roots: Query<&UsdPrimPath, With<lunco_usd_bevy::UsdSceneRoot>>
let doc = lunco_usd_bevy_twin::scene_document_for(&backed, root.stage_handle.id())?;
let parent = &root.path;            // "/SandboxScene", "/World", …
```

- "There is only one document" is false: the registry also holds terrain and scripts.
- Never hardcode `/World`. A prim authored outside the mounted `defaultPrim` subtree
  saves and journals but is never mounted, **and nothing reports it**.
- Editor focus, a file name or an entity order never identifies the target.

## Law 3: spell it as USD spells it

- `inputs:*` belongs on a `Shader` prim, reached through `UsdRead::bound_shader`.
  `float inputs:metallic` on a Sphere is not valid USD. Author materials with
  `lunco_usd_core::material::ensure_preview_surface_ops()`.
- `primvars:displayColor` and `displayOpacity` are the only display attributes of a
  Gprim. Emission needs a material.
- New concepts get the `lunco:` namespace, such as `lunco:dome:skybox`. Do not make a
  second spelling of a USD concept. A procedural camera background is an `Xform` with
  `LunCoProceduralSkyAPI` and a material binding; HDRI light stays `UsdLuxDomeLight`.
- **Never add an alias to make a file load.** A tolerant reader hides a wrong writer
  until the file opens in another tool. Wrong spelling must visibly do nothing.

## Add a prim type or attribute

1. **Read it** through `UsdRead` (`lunco-usd-bevy-stage/src/read.rs`), which both the
   live `StageView` and the prepared plan implement.
   - Floats: `real` or `real_f32`, **never** `scalar::<f64>`, which silently returns
     `None` for a `float` attribute.
   - Asset paths: `UsdRead::asset_identifier`, then
     `lunco_usd_bevy_stage::asset::resolve_stage_asset_path`. Never resolve a child
     layer's path against the scene root.
   - `UsdDataExt` reads one authored layer. Runtime extractors do not use it.
2. **Dispatch it** in the `match` on `reader.type_name(&path)` in
   `instantiate_usd_prim_from_reader`.
3. **Project it.** Keep `bevy_pbr` and `bevy_render` types out of `lunco-usd-bevy`; they
   belong in `lunco-render-bevy`. `cargo tree -p lunco-usd-bevy -i wgpu` must be empty.
4. **Refresh it on edit. This step is often forgotten.** New prims reconcile
   automatically; an attribute-only edit arrives as `info_only`. Transforms and lights
   are handled. For anything else register a `UsdLiveEditOwner` in
   `lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry`. It claims only its attributes
   and refreshes from the composed stage. Without it the edit saves correctly and
   **nothing changes on screen** until reload. Keep `live_consume.rs` generic.
5. **Author it**: a command that lowers to `UsdOp`s, registered with
   `register_commands!`. Otherwise the API, MCP and Rhai cannot reach it.
6. **Test it** with the prepared plan for first load and a live `StageView` for edits.
   Put observable scene behaviour in a Rhai scene test, including a rejected value.

A new `lunco:` property also needs the schema source and its generated files; see
[adding a schema property](../../docs/architecture/50-usd-driven-visuals.md).

Worked example: `crates/lunco-usd-bevy-light/src/dome.rs`. It uses the standard schema,
one `lunco:` fact, one reader (`read_dome_environment`) for load and edit, and a refresh
(`refresh_dome_entity`). Its command is `SetDomeLight` in `lunco-usd-commands`.

## Traps

- `bevy::init_asset::<A>()` wipes an existing `Assets<A>`. Guard it with
  `contains_resource`.
- `CanonicalStage` is `NonSend`. Read it in a short borrow and release it before you
  change the World.
- `reconcile_structural_live` only spawns and despawns. Refreshing an existing entity is
  your work.
- An owner whose topology crosses a subtree promotes a local reset to a stage reset and
  retires its derived state first. A rejection keeps the current projection and faults
  the simulation.
- `UsdSourcedCosim` belongs to source discovery. Only the native projector sets
  `UsdSimProcessed`. A source error must not stop mobility or physics on that prim.
- A program on a mobility root publishes on `SimComponent`; only imperative producers
  allocate `OutputPorts`. Classify with `program::resolve_program`, independent of load
  order, and keep the wire on the prim and named port.
- A relationship to a celestial body names its declaration prim, which is not the
  body's place. Resolve it through `lunco_environment::PhysicalPresence`.
- Terrain is a sibling of vehicles in the scene `Grid`, never their parent. Spawned roots
  enter through the same `CellCoord` placement as authored top-level prims.
- Do not add a per-frame scan, a frame-count timeout, a name-based candidate list or a
  second document registry. Notices, asset events and the `UsdPrimPath` index exist.
