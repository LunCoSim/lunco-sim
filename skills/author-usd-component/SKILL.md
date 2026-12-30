---
name: author-usd-component
description: >
  Author a reusable LunCoSim USD asset: geometry, materials, colliders,
  parameters, a bound program, variants, or spawn-catalog metadata. Use for
  "make a new habitat/lander/rover part", "why does my mesh, curve or NURBS
  patch not show", "give it a material", "add an Inspector slider", "make it
  spawnable", or adding a `lunco:*` schema property. Not for placing existing
  assets (build-usd-scene), finding or sharing them (use-asset-library), joints
  and mass behavior (author-usd-physics), or the Editor session itself
  (edit-usd-assembly).
---

# Author a USD component

USD is the source of truth; Bevy ECS is its projection. You build a component
with typed document operations in the Editor, and `SaveDocument` writes the
`.usda` file. The examples below show the **authored result**; do not paste them
into a file. A component needs no Rust change unless a generic USD capability is
missing from the typed owner.

The frame is fixed: **Y-up, right-handed, −Z forward, SI metres**
([axes and units](../../docs/architecture/41-axes-and-units.md)). A stage with
another `upAxis` or `metersPerUnit` is converted once at the USD boundary; never
branch on it.

Read first:

- [`edit-usd-assembly`](../edit-usd-assembly/SKILL.md): how to open, plan,
  propose, review and save in the live Editor.
- [`interactive-component-authoring`](../interactive-component-authoring/SKILL.md):
  decomposition, sources and the component → assembly → system gates.
- [`21-domain-usd.md`](../../docs/architecture/21-domain-usd.md): what the engine
  reads. Before a new schema or property, also the
  [standard-schema gate](../../docs/architecture/clean-architecture-and-usd-standards.md).

| Read | When |
|---|---|
| [Geometry](references/geometry.md) | Mesh, NURBS, trim curves, curves, instancing, revolved profiles |
| [Materials](references/materials.md) | textures, transparency, unlit or additive surfaces, WESL shaders, procedural sky |
| [Programs and parameters](references/programs-and-parameters.md) | `LunCoProgramAPI`, Modelica ports, live overrides, Inspector sliders |

## Steps

1. Choose the edit scope (below).
2. State the contract: local frame, mount datum, envelope, mass and inertia
   owner, collision policy, parameters with units, sources, operating limits. A
   missing datum is a failing report, never an invented number.
3. Create one root prim per independently reusable or articulated part, in its
   own file under the Twin's `components/` tree.
4. Build it with a Rhai plan. For recurring parametric parts use
   `assembly_builder::component_bundle_facts` (validates) and
   `component_bundle_plan` (returns typed operations). It does not invent a body,
   joint, mount or material; add those with their own planners.
5. Apply the reviewed operations, wait for projection, inspect the exact prims,
   capture a view, then save.
6. Verify ([below](#verify)). The component test proves the part; a separate
   assembly test proves reference, placement, joints and wiring.

To change an existing component, use `component_editor::update_context` or
`selected_update_context`, then `update_plan` with an explicit recipe. It keeps
topology and material ownership and refuses role changes. Do not infer a recipe
from child names.

If the root source cannot compose at all, repair it with one root
`ReplaceSource` operation, then `SaveDocument` and read it back. The failed scene
stays stopped until the user chooses Load Scene in Recent Events.

## Choose the edit scope

Use the [dependency map](../use-asset-library/SKILL.md#map-dependencies-before-editing-usd)
to decide who should see the change.

| Scope | Who sees it | What to verify |
|---|---|---|
| Library edit | Every consumer that inherits the opinion | Each affected root, in raycast and physical form |
| Opt-in visual variant | Instances that select it. Keep the default unchanged and appearance independent of `drivetrain` | Default, explicit selection and a non-participant, after reopening |
| Scene override | Every lesson that loads the scene. For one lesson, add a layer that references the original and select it in the catalog entry | The lesson, others that share the scene, an independent vehicle |

Example: `skid_rover.usda` overrides the accent of `box_chassis.usda`, so a
change to the weaker color misses First Drive. An opinion on
`/FirstDrive/Rover/Chassis/HullLook/Shader.inputs:accent_color` in the scene
leaves both library files alone.

A visual edit must not change physics. Compare these before and after:

- transforms and `xformOpOrder`, mass and inertia, collision shapes and
  enablement, `physics:filteredPairs`;
- wheel axis, radius, width, index and references, shaft and command
  connections;
- mounts, antenna gimbal, radio, camera and `Controls`.

`Chassis`, `PanelFrame` and `PanelSurface` of the rovers are colliders. A child
of a wheel prim rolls with the hub; apply `LunCoSuspensionVisualAPI` with a role
to a strut part that must not roll (scene test `wheel_parts`).

## Skeleton

One file is one spawnable thing, on the stage's `defaultPrim`.

```usda
#usda 1.0
(
    defaultPrim = "Widget"
    upAxis = "Y"
    metersPerUnit = 1.0
    doc = """What this is, and where its numbers came from."""
)

def Xform "Widget" (
    kind = "component"
    prepend apiSchemas = ["LunCoCatalogAPI"]
)
{
    uniform bool lunco:spawnable = true

    def Scope "Looks" { def Material "Shell" { ... } }

    def Mesh "Body" (prepend apiSchemas = ["MaterialBindingAPI"]) { ... }
}
```

- `doc` is the description. Do not add a `lunco:description`.
- `kind` starts no runtime behavior, but lint and publication check it. A
  component inside a component is a `subcomponent`
  (`kind-outside-model-hierarchy`).
- **Catalog:** `id` is the file stem, `category` is the parent folder in title
  case (`vessels/rovers/x.usda` → "Rovers"). An unreadable file is not
  spawnable. `RescanSpawnCatalog` reads again.

## Transforms

```usda
double3 xformOp:translate = (0, 1.5, 0)
double3 xformOp:scale = (1, 0.5, 1)
uniform token[] xformOpOrder = ["xformOp:translate", "xformOp:scale"]
```

**Without `xformOpOrder` every `xformOp:*` is ignored, silently.** This is the
most common way to author a correct-looking file that does nothing.

- Supported: `translate`, `scale`, `orient` (`(w, x, y, z)`), `transform`,
  `rotateX/Y/Z` in degrees, all six Euler orders, and `!invert!`.
- The last listed operation applies first to the geometry.
- A malformed operation rejects the prim and hides it, with an error in the log.
- An authored stack owns the whole pose, also when it is zero or identity. The
  root of a spawned or referenced instance takes the place its spawner gives it
  and keeps the asset's scale.

## Geometry

| Type | Attributes (defaults) |
|---|---|
| `Cube` | `size` (**2.0**), uniform; use `xformOp:scale` for a box |
| `Sphere` | `radius` (1.0) |
| `Cylinder` / `Cone` | `radius` (1.0), `height` (2.0), `axis` (**"Z"**) |
| `Capsule` | `radius` (0.5), `height` (1.0, the cylindrical section only) |
| `Plane` | `width` (2.0), `length` (2.0) |
| `Mesh` | `points`, `faceVertexCounts`, `faceVertexIndices`: all three required |
| `NurbsPatch` | [Geometry](references/geometry.md#nurbspatch) |
| `BasisCurves` / `NurbsCurves` | `points`, and **`widths` is required** |

- `axis` defaults to `"Z"`: a `Cylinder` without `axis` lies along Z.
- `Cube.width/height/depth` do not exist.
- A shape must not be the parent of another shape; put both under one `Xform`
  (`shape-under-shape`).

If geometry is missing, read the log first. Every skipped shape gives a reason.
No warning and no geometry means the prim was never reached.

## Materials

```usda
def Material "Shell" {
    token outputs:surface.connect = </Widget/Looks/Shell/Shader.outputs:surface>
    def Shader "Shader" {
        uniform token info:id = "UsdPreviewSurface"
        color3f inputs:diffuseColor = (0.42, 0.40, 0.38)
        float inputs:roughness = 0.9
        float inputs:metallic = 0.0
    }
}
```

- **`primvars:displayColor` is an array** of linear colors:
  `color3f[] primvars:displayColor = [(r, g, b)]`. A scalar and the bare
  `displayColor` are not read. The same holds for `primvars:displayOpacity`.
- `displayColor` is the one place for a part's color, also with a WESL shader
  that declares `//!@engine display_color`. Use `inputs:*` only for what it
  cannot say (accents, wear). An explicit `inputs:display_color` wins.
- Material values belong on the bound `Shader`, not on the gprim.
- Bindings inherit down the namespace, and collection bindings work.
- `doubleSided` on the gprim (default false) is required for anything you can see
  through, such as a trimmed surface.

## Physics facets

```usda
def Xform "Body" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsMassAPI"]) {
    float physics:mass = 4.5
    def Mesh "Hull" (prepend apiSchemas = ["PhysicsCollisionAPI", "PhysicsMeshCollisionAPI"]) {
        uniform token physics:approximation = "convexHull"
    }
}
```

- **A mounted component must not apply `PhysicsRigidBodyAPI`.** It is mass and
  geometry of its host. See
  [A part is not a body](../author-usd-physics/SKILL.md#6-a-part-is-not-a-body).
- **A moving mesh needs `physics:approximation`** `"convexHull"` or
  `"convexDecomposition"`. The default is the exact triangle mesh, which is valid
  only for static or kinematic bodies.
- There is no `physics:friction`. Use `physics:dynamicFriction`,
  `physics:staticFriction` and `physics:restitution` on a material bound through
  `material:binding:physics`.
- Mass: prefer an explicit `physics:mass`. Without one, the collider's volume and
  the nearest authored `physics:density` (then the bound physics material's, then
  1000 kg/m³) decide it.
- Collision may differ from the drawn shape. Write down that it does.
- To replace a referenced part's visual, keep the reference for its ports, set
  its visual prim to `visibility = "invisible"`, and add a visual-only child of
  the same body.
- A solar panel exposes its electrical pin and environment inputs on its root;
  the vehicle owns area, placement and battery wiring. Its normal is +Y unless
  authored otherwise.

## Variants

A variant chooses a component; it does not restate one:

```usda
prepend variantSets = "tire"
variants = { string tire = "regolith" }
variantSet "tire" = {
    "regolith" (prepend references = @lunco://components/mobility/tires/regolith.usda@</Tire>) { }
}
```

- Select with `assembly_edit::variant` (the `SetVariantSelection` document
  operation), not with duplicate hidden geometry.
- **Every variant must author every property the others do.** Otherwise the old
  variant's opinions stay and the switch accumulates.
- A referenced component with internal relative relationships stays on the stable
  prim, outside the variant: relationship targets can be lost inside one. The
  variant that disables it authors `delete references`. Check the composed
  targets.
- For variant-owned connections, select the variant in the temporary `@view@`
  layer first. Sources use the composed path; operation owners use the
  variant-qualified path.

## Editing properties

- Rename a local property with `MoveProperty`; it keeps metadata and rewrites
  connections.
- Replace a weaker composed property with `CopyProperty` plus `RemoveAttribute`
  or `RemoveRelationship` in one `ApplyUsdOps`. The destination must be vacant in
  the chosen layer.
- Set layer `doc` with `ApplyUsdOp` `SetStageDocumentation`.

USD has no expressions. When a measurement and the transform that encodes it are
two numbers, author both and write the relation in a comment.

## Adding a new `lunco:*` property — source + regenerate

First prove that no standard schema owns the fact. A property the schema does not
declare is reported by `lunco-property-undeclared`.

1. Edit `crates/lunco-usd-authoring/schema/schema.usda`, the source. It is never
   read at runtime.
2. Run `cargo run -p lunco-usd-authoring --example gen_schema -j 4 --`. It writes
   `generatedSchema.usda` and `plugInfo.json` there and in
   `assets/schemas/lunco/`. Never edit those by hand. `-- --check` reports a
   stale result.
3. Add its real reader and a test through the production path.

`customData = { double min; double max; string unit }` on a schema attribute
gives every asset with that schema an Inspector slider; an asset's own
`customData` wins. Put every key in **one** `customData` block: a second block on
the same attribute replaces the first.

## Publish

When the component is ready, call
`model_authoring::publish_component(doc, root, "@root@", output, provenance)`. It
checks root, `kind`, `defaultPrim`, schemas, references and provenance, and
returns metadata operations and a `save_as` command. Apply the operations with
`assembly_edit`, lint, then call `assembly_edit::save_as_document`. It never
saves by itself. See the
[facade sequence](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).

Runtime edits persist only in a scene backed by a Twin document. A scene opened
as a raw file path loses them on restart.

## Verify

1. `"$LUNCOSIM_BIN" --validate` on the defining file and on each consumer. See
   [dependency checks](../validate-assets/SKILL.md#check-usd-dependencies). Save
   an untitled document inside its Twin before you use Twin-relative paths.
2. Reopen the consuming scene in your [own session](../test-via-api/SKILL.md) and
   compare the protected facts from [Choose the edit scope](#choose-the-edit-scope).
3. For a placed mechanism, check the composed transform. The layer that owns the
   placement must supply the heading; an asset's forward axis and a scene's
   heading are separate facts.
4. Settle geometry with numbers, not a screenshot. A view along a symmetry axis
   cannot separate two hypotheses and confirms the one you already believe.
5. A part that moves: run its scene once with `--check-overlaps`
   ([how](../author-rhai-tests/SKILL.md)). Allow a pair only with a reason behind `#`.

Keep the component's Rhai in three parts: pure plan functions, read-only
requirement reports, runtime observers. Register a Twin library with
`RegisterToolLibrary` and verify a real call; `ListToolLibraries` alone is no
proof. See [`author-rhai-tool`](../author-rhai-tool/SKILL.md).
