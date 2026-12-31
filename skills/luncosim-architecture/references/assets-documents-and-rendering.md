# Assets, documents and rendering

Read this when a change touches document opening or reload, asset discovery,
datasets, a shader pair, textures, or terrain appearance.

## Documents

- Open file-backed documents through `DocumentRegistry::open_prepared_file` with
  `PreparedFileBacked`. The registry owns path identity, dirty documents and
  lifecycle events; the owner fences each result by exact source and revision.
- User edits go through the `DocumentHost` operation path. File, USD-embedded and
  generated refreshes use `FileBacked::reload_base`, which advances the generation
  without a second undo entry. Never replace a host to hot-swap source.
- Fork with `DocumentRegistry::fork` and `ForkableDocument`: a fresh id, copied
  layers and undo history, invalidated derived state, the same Twin journal.
  Save-As is the first path binding.
- `DocBackedTwinScenes` records document-private viewport mounts. Release them at
  `DocumentClosed`, or when the last preview lease ends without a workspace owner.
- An empty `UsdPrimPath` on a scene root means "not parsed yet". Resolve it with
  the shared `defaultPrim` resolver before reading it.

Authoring review is Rhai policy over generic reads:
`assets/scripting/tools/authoring_inspection.rhai` with `QueryUsdPrim`,
`InspectUsdDocument` and `SetDiagnosticLayers`. Missing collision or provenance is
an explicit record, not a default. Composed facts and authored opinions stay
separate.

## Asset addresses and discovery

- `lunco-assets-core::registered_read` owns bounded byte reads. Only absence
  advances the search order; every other I/O error is terminal.
- Languages add only semantics: USD its layer context, Rhai its importer, Modelica
  its package facts. `lunco_ui::ResourceAddresses` names what a scheme's address
  stands for.
- `lunco_assets_runtime::discovery` owns enumeration, listed once by
  `lunco-scene-catalog`. Do not add a second walk or a UI-thread scan. A new
  snapshot advances the generation; late completions of a closed mount are dropped.
- `lunco-assets-datasets` owns declarations and state, `-transport` HTTP retry,
  `-download` verification and installation, `-processing` decode and baking.
  `lunco-assets` is only the worker and CLI. `ProcessorRegistry` selects by
  `ProcessConfig.kind`; do not grow a central match. Runtime readers never depend
  on this stack.
- Twin persistence policy is one namespaced key through `SetTwinSetting`, not a new
  global section or cache.

## Shader pairs

The fragment and vertex sources of a `ShaderLook` read the same `@binding(0)`
block, so their `Material` fields, order and WESL types must agree. `sourceAsset`
needs `@fragment`; `vertex_shader` needs `@vertex`; one combined module serves
both. A missing stage is a diagnostic and an unbound material. Rust installs no
replacement; a recovery look is an explicit Rhai policy. Add a cross-file ABI test
for a multi-stage pair. See
[shader layers and params](../../../docs/architecture/shader-layers-and-params.md).

## Textures and terrain colour

- An orthophoto with illumination is imagery, not reflectance. Bake it with
  `kind = "albedo"`. `kind = "map"` is for analysis and display and must not feed
  `inputs:albedo_map`.
- When `weight_albedo` is authored it owns terrain colour; regolith detail
  modulates around its mean.
- The packed surface map's G channel is ambient occlusion. Send it through
  `terrain_surface_occlusion` to `PbrInput.diffuse_occlusion`. Multiplying it into
  albedo makes false colour patches and darkens direct sun.
- `PreparedShaderImage` prepares mips on a worker: colour in linear light, scalars
  linearly, normals renormalized. CPU consumers or sampler changes need a fresh
  source load. `load_raster` rejects container labels. Load a zero-weight map too,
  because weights are live inputs.
- Terrain strokes use producer-owned segment ids and the `lunco-terrain-surface`
  index, with dirty texels through `lunco-render::data_texture`.
- Analytic primitives and authored `Mesh` prims share content-only meshes through
  `lunco-usd-bevy-mesh::UsdMeshAssets`.
- The GUI installs `TerrainSurfaceVisualizationPlugin`; servers and scene tests
  keep physics and queries without LOD or overlays. A split window installs
  `TerrainScatterPlugin` with `TerrainScatterProducts::Visuals`.
- Tile bakes start nearest first with a stable rank and publish in coordinate
  order within a frame budget.

See [USD-driven visuals](../../../docs/architecture/50-usd-driven-visuals.md) and
[render decoupling](../../../docs/architecture/render-decoupling.md).
