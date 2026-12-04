# lunco-usd-bevy

The core **OpenUSD Hierarchy and Visuals** bridge for Bevy.

## Rationale
This crate provides the foundational integration between OpenUSD and Bevy. It handles the mapping of USD Prims to Bevy Entities and automatically synchronizes visual properties (shapes and transforms) from USDA files. 

By separating visuals into this crate, we keep the core integration lightweight and allow physics (`lunco-usd-avian`), lighting (`lunco-usd-bevy-light`), or simulation metadata (`lunco-usd-sim`) to be added as modular layers. USD composition and default-time projection data are prepared by the async asset loader; the Bevy update schedule only binds that owned snapshot to ECS. The non-`Send` canonical OpenUSD stage is retained for authoring and live edits.

`UsdProjectionPlugin` is the structural projection boundary, installed by
every host. `UsdVisualPlugin` adds render geometry on top of it and is
installed only by presentation hosts. Neither projects
authored controls or executable programs and does not register scene-property
ports. Applications that run a Twin add
`lunco-usd-bevy-runtime-core::UsdSceneRuntimePlugin`, which owns those generic
runtime surfaces and their live refresh path.

## Key Functions & Features

### 1. `UsdProjectionPlugin` and `UsdVisualPlugin`
`UsdProjectionPlugin` registers the `UsdStageAsset` type, the USD asset loader,
and the bounded projection systems that bind identities, transforms,
visibility, appearance intent, editable NURBS definitions, cameras and lights.
`UsdVisualPlugin` adds CPU meshes, quality retessellation and live
primitive-dimension refresh. A host without it projects the same structure and
appearance intent with no meshes, which is how headless and server hosts run.

### 2. Automatic Visual Mapping
Maps standard USD geometry types to Bevy primitives:
*   `Cube` -> `Cuboid`
*   `Sphere` -> `Sphere`
*   `Cylinder` -> `Cylinder`

### 3. Data-Driven Transforms
Automatically synchronizes the following USD attributes to Bevy `Transform`:
*   `xformOp:translate` or `translate`
*   `xformOp:scale` or `scale`

### 4. Color Support
Automatically maps the standard USD `primvars:displayColor` attribute to
render intent consumed by `lunco-render-bevy`.

### 5. Types
*   **`UsdPrimPath`**: Component linking a Bevy entity to its source prim in the USD Stage.
*   **`UsdStageAsset`**: Bevy `Asset` carrying the layer recipe and the worker-produced `UsdStageProjectionPlan` used for initial projection.

## Usage
Register `UsdProjectionPlugin` (plus `UsdVisualPlugin` for rendering), load a `.usda` as a `UsdStageAsset` handle, and spawn
entities tagged with `UsdPrimPath`; the load observer queues them and the
bounded projection pass binds transforms (and, with `UsdVisualPlugin`, meshes
and materials) from the
prepared plan. Later authored edits use the live canonical stage explicitly.
UsdLux lights and textured domes are installed by the sibling
`lunco-usd-bevy-light` package at the `UsdProjectionPlugin` integration boundary.
Generic scene-property ports are installed by the runtime plugin so a
visual-only host can remain free of authored control behavior.

Time-sampled animation is a separate production adapter. Add
`lunco-usd-bevy-animation::UsdAnimationPlugin` after this plugin when the app
needs authored animation playback.
