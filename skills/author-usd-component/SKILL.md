---
name: author-usd-component
description: >
  Author a reusable LunCoSim USD asset from scratch: geometry, materials,
  physics, behavior, parameters, or spawn-catalog metadata. Use for new
  habitats, landers, rover parts, shaders, colliders, or parametric assets.
  `xformOpOrder`, standard USD schemas, array display colors, collider
  approximation, component requirements, and component tests are the key
  contracts. Use build-usd-scene
  for assembling existing assets, use-asset-library for placement/discovery, and
  validate-assets for pre-flight checks.
---

# Author a USD component

USD is the **source of truth**, projected to Bevy ECS. For a live Editor task,
you build a thing through a Rhai typed-operation plan and the document command
owner; the engine then projects the authored stage. Do not hand-edit USDA text,
patch a file behind the open document, or mutate ECS state to force a result.
The resulting component is still a normal `.usda` asset, but its persistent
file is written by the Editor's save operation. Nothing here is a Rust change
unless the typed owner is missing a generic USD capability.

If an existing root source cannot compose, replace it with one root
`ReplaceSource` through the document API. The USD command owner prepares the
replacement's dependency closure and validates its structure and composed stage
before it commits. Then use `SaveDocument` and read the document back; do not
edit the source file behind the open document. The replacement repairs the
document, not the failed scene: it remains stopped until the user chooses the
Load Scene action in Recent Events. That explicit action reloads the accepted
document source and starts a new scene transition.

Frame is fixed: **Y-up, right-handed, −Z-forward, SI metres** (`docs/architecture/41-axes-and-units.md`).
Author in that frame. `upAxis = "Z"` / `metersPerUnit != 1` are converted once at
the shared USD boundary (`crates/lunco-usd-data/src/units.rs`; the runtime
reader adapter is `crates/lunco-usd-bevy-stage/src/units.rs`) — never branch on them.

Background: [`21-domain-usd.md`](../../docs/architecture/21-domain-usd.md),
[`50-usd-driven-visuals.md`](../../docs/architecture/50-usd-driven-visuals.md).
Before adding a schema or property, read
[`clean-architecture-and-usd-standards.md`](../../docs/architecture/clean-architecture-and-usd-standards.md)
and run its standard-schema gate. Use `UsdGeom`, `UsdPhysics`, `UsdShade`, and
`UsdLux` where they own the concept; add a LunCo field only for semantics USD
does not define, then delete any overlapping superseded field and reader in the same
cutover.
Related skills: [`use-asset-library`](../use-asset-library/SKILL.md) (where the
file goes, how it is discovered, the `lunco://` scheme),
[`build-usd-scene`](../build-usd-scene/SKILL.md) (assemble),
[`edit-usd-assembly`](../edit-usd-assembly/SKILL.md) (interactive headful
assembly authoring with screenshot/user-feedback checkpoints),
[`validate-assets`](../validate-assets/SKILL.md) (pre-flight it),
[`test-via-api`](../test-via-api/SKILL.md) (verify), [`compose-multidomain-twin`](../compose-multidomain-twin/SKILL.md).
For creating or hot-registering reusable Rhai builders, lints, and component
tests, read [`author-rhai-tool`](../author-rhai-tool/SKILL.md).
For the agreed live feedback loop and the Blender/FreeCAD/Fusion/SOLIDWORKS/
COMSOL/OpenUSD practice mapping, read
[`interactive-component-authoring`](../interactive-component-authoring/SKILL.md).

## Choose the edit scope

Use the [dependency map](../use-asset-library/SKILL.md#map-dependencies-before-editing-usd)
to decide who should see the change. For example, `skid_rover.usda` already
overrides the accent from `box_chassis.usda`. Changing the weaker color there
would miss First Drive. A scene opinion on
`/FirstDrive/Rover/Chassis/HullLook/Shader.inputs:accent_color` keeps both
library files unchanged. Confirm that all users of that scene want the finish.

| Scope | Who sees it | What to verify |
|---|---|---|
| Library edit | All consumers inheriting that opinion. Editing `box_chassis.usda` reaches beyond `skid_rover.usda`. | Search both layers. Preflight affected roots and exercise raycast and physical consumers including First Drive and Crater Cup. |
| Opt-in visual variant | Instances selecting it, provided the default stays unchanged. Keep appearance independent of `drivetrain`. | Compare the default, explicit selection and a nonparticipant after reopening. Check both sets of dependencies. |
| Scene override | Every lesson loading that scene. For one lesson only, give it a dedicated layer referencing the original and select that layer in its catalog entry. | Check `tutorial_first_drive`, the shared-scene callers including `tutorial_authority_handoff`, and an independent rover. For a new layer, also test the actual catalog route. |

Separate visual subtrees (`Hub`, `Tread`) and visual material inputs from
physics materials and geometry used for collision. `Chassis`, `PanelFrame`
and `PanelSurface` are colliders. Compare these facts before and after the edit.
A child of a wheel prim rolls and travels with the hub on raycast and physical
wheels. Apply `LunCoSuspensionVisualAPI` with a role to a strut part that must
not roll. The `wheel_parts` editor scene test covers both.

- Preserve transforms and `xformOpOrder`, mass and inertia, collision shapes,
  enablement and the physical wheels' `physics:filteredPairs` to the chassis.
- For `Suspension_FL/Wheel_FL` and its peers, keep the X axis, 0.4 m radius,
  0.3 m width, FL/FR/RL/RR indices 0–3, `wheel.usda` and `suspensions/standard.usda`
  references, shaft torque connections and `drive_left`, `drive_right`, `brake`.
- Preserve the solar mount and probe, `Comms` gimbal and `LinkAperture`,
  `WifiRadio`, `FrontCamera` and `Controls`. Check placement and wiring even
  when the new mesh looks correct.

## Component contract before geometry

For a component with multiple physical parts or domain connections, read
[Usable USD system models](../compose-multidomain-twin/references/inspectable-usd-systems.md).
Choose an explicit inspection boundary and preserve installed wiring and numerical
ownership when splitting a reusable assembly.

Treat a component as a lightweight CAD deliverable rather than an isolated
mesh. Before authoring, state its local frame, mount datum, required
topology/types, dimensional envelope, mass/inertia owner, collision policy,
parameters/units, public provenance, and any deployment or operating limits.
Keep public/reference-backed facts separate from Twin study assumptions.
For material-dependent parts, record a typed SysML material reference and the
condition-specific properties required by the analysis; the USD material
assignment/runtime facts remain standard authored USD and must be an explicit
projection of that same selection, not a second manual source. Keep this
distinct from `UsdShade` appearance and `UsdPhysicsMaterialAPI` contact
coefficients.
Use the [SysML material-property gate](../interactive-component-authoring/references/mission-engineering-quality.md#physical-materials-and-engineering-properties)
for the single-source catalogue rule. Do not author `physics:density` expecting
it to affect runtime mass: this component path consumes explicit `physics:mass`.

Before authoring any component, use the repository-wide five-phase workflow in
[`interactive-component-authoring`](../interactive-component-authoring/SKILL.md):
analyse the USD/Rhai/Modelica/Rust seam, split by ownership, record sources and
rationale in SysML, build with typed Editor tools, and run component → assembly
→ whole-system gates. This applies to every mission and model. A missing datum
or unsupported generic operation is an explicit failing report; this skill does
not permit invented dimensions, duplicated requirement literals, or a direct
USDA workaround.

One independently reusable or articulated part gets one explicit component
root and its own USD file under the Twin's `components/` tree. The component's
Rhai tool creates typed USD operations and its requirement/test Rhai reads the
composed stage and checks both normal and boundary cases. The parent assembly
must separately test reference identity, placement, symmetry/clearance, joint
endpoints, variant selection, and cross-component wiring. Do not rely on the
assembly test to prove the component's internal contract, or on a component
test to prove it is correctly mounted.

For live Editor work, create/open the component document, apply the typed
Rhai plan, wait for projection, inspect the exact prims, capture a screenshot,
and only then save. Do not hand-edit or flatten USDA text to accelerate a
component change. Use standard USD variants for genuine configurations; if
the typed editor cannot create the needed variant set/blocks or reference-list
opinion, report the Rust capability gap instead of using hidden duplicate
geometry as a substitute.

When starting from a projected prim, `assembly_edit::document_for_entity(id)`
resolves its exact document through native document-scoped identity. It fails
for a detached library stage or ambiguous ownership. Retain that explicit id;
changing the selected workbench document must not redirect an authored edit.

Keep the component's Rhai source reviewable: pure plan functions,
read-only requirement reports, and runtime test observers are separate
responsibilities. Register Twin-scoped libraries through `RegisterToolLibrary`
and verify a real namespaced call in the same process; `ListToolLibraries` alone
is not invocation proof. See [`author-rhai-tool`](../author-rhai-tool/SKILL.md).

For recurring parametric parts, use the generic
`assembly_builder::component_bundle_facts` and
`assembly_builder::component_bundle_plan` contract instead of adding a
vehicle-specific schema or Rust type. Supply SI-metre dimensions, standard
Cube/Cylinder/Cone geometry, explicit visual/collision roles, existing
material targets, mass/inertia, named attachment or actuator frames, and any
limits. The facts call is the validation boundary; the plan returns typed USD
operations for the normal proposal/review/commit flow. It does not invent a
body, joint, socket occupancy, or material asset. Add those contracts through
their existing explicit builders and test the component's normalized facts
and composed result in Rhai.

When editing an existing component rather than creating it, use the generic
`component_editor::update_context` or
`component_editor::selected_update_context` facade. It combines the exact
document/edit-target/generation checkpoint with the standard property catalog;
`component_editor::update_plan` delegates to the same bundle planner and
returns dry typed ops. Keep the bundle recipe in the owning Twin/model package,
preserve existing topology and material ownership, and commit one reviewed
proposal. Do not infer the recipe from child names or add a Rust registry.

When the component is ready to become a reusable asset, call
`model_authoring::publish_component(doc, root, edit_target, output,
provenance)` with `edit_target = "@root@"`. Publication writes the source
root and rejects runtime/view targets. It checks the top-level component root, standard `kind` and
`defaultPrim`, applied schemas, reference identities, and caller-supplied
provenance, then returns ordinary metadata ops and an explicit `save_as`
command. Review and apply the ops through `assembly_edit`; call
`assembly_edit::save_as_document` explicitly after projection/lint. The helper
does not invent a provenance schema, write USDA directly, or autosave.
See [`scripting-guide.md`](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai)
for the complete facade sequence.

## Skeleton

**One file = one spawnable thing.** The catalog keys off the file, and
`lunco:spawnable` must sit on the stage's `defaultPrim`.

For live authoring, the skeleton below describes the authored result; it is
not permission to paste or rewrite USDA source. Use `assembly_edit::new_document`
or open the exact component document, call the component's Rhai builder, apply
its reviewed typed ops, inspect the projected result, and save through the
document lifecycle.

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

`kind` is **authored but read by nothing** — standard-USD hygiene for DCC
interop, not an engine signal. Use `doc = "..."` prim metadata for descriptions;
`doc` is the standard USD description metadata; do not add a `lunco:description`
attribute (`crates/lunco-scene-catalog/src/spawn_meta.rs`).

## Transforms — the mandatory bit

```usda
double3 xformOp:translate = (0, 1.5, 0)
double3 xformOp:scale = (1, 0.5, 1)
uniform token[] xformOpOrder = ["xformOp:translate", "xformOp:scale"]
```

**Without `xformOpOrder` the prim is at identity and every `xformOp:*` is
ignored, silently.** Treat a missing or incomplete transform order as an authoring
error. This is the single most common way to author a correct-looking file that
does nothing.

Supported: `translate`, `scale`, `orient` (quat, USD `(w,x,y,z)`), `transform`
(matrix4d), `rotateX/Y/Z` (degrees), all six Euler orders, and the `!invert!`
prefix. Ops compose in listed order, so the **last listed applies first** to the
geometry. An op that is listed but unreadable is skipped as identity — silently.

Also: a translation of `(0,0,0)`, an identity rotation, or an all-zero scale will
**not overwrite** an existing spawned transform (`crates/lunco-usd-bevy/src/lib.rs`). Authoring
zero is a no-op, not a reset.

## Geometry

| Type | Attributes (defaults) |
|---|---|
| `Cube` | `size` (**2.0**) — always uniform; use `xformOp:scale` for a box |
| `Sphere` | `radius` (1.0) |
| `Cylinder` / `Cone` | `radius` (1.0), `height` (2.0), `axis` (**"Z"**) |
| `Capsule` | `radius` (0.5), `height` (1.0) — height is the cylindrical section only |
| `Plane` | `width` (2.0), `length` (2.0) |
| `Mesh` | `points`, `faceVertexCounts`, `faceVertexIndices` — all three required |
| `NurbsPatch` | see below |
| `BasisCurves` / `NurbsCurves` | `points`, **`widths` required** |

`axis` defaults to `"Z"`, not Y — a `Cylinder` with no `axis` lies along Z
(`crates/lunco-usd-bevy/src/lib.rs`). `Cube.width/height/depth` do **not** exist.
`extent` is never read.

### Procedural camera backgrounds

Use the reusable `environment/starfield_sky.usda` pattern for a procedural
camera background: author an `Xform` with `MaterialBindingAPI`, bind its
`UsdShade` material, and apply `LunCoProceduralSkyAPI`. This registered API
intent is needed because USD has no standard field for a renderer-specific
procedural camera background. The projection stamps the existing
render-free `ProceduralSkybox` intent and creates no mesh. Use
`UsdLuxDomeLight` when the scene needs a textured environment light; it is a
different USD concept and must not be represented by a skybox marker.

If a referenced component supplies a generic visual proxy but the enclosing
vehicle needs a different authored shape, keep the reference for its ports and
domain facets, set the referencing visual prim's standard `visibility` to
`"invisible"`, and add the replacement as a visual-only child of the same
rigid body. Do not duplicate the electrical/environment component or give the
replacement its own body. This keeps USD topology and runtime ownership intact.

`UsdGeomPointInstancer` is supported for static direct renderable Gprim prototypes:
author the standard `prototypes`, `protoIndices`, `positions`, and optional
`orientations`/`orientationsf`, `scales`, `ids`, and `invisibleIds` properties.
The visual projection shares the prototype mesh/material handles so Bevy can
automatically batch equal instances. Time-sampled instance arrays and animated
prototypes are rejected visibly until runtime sampling is implemented. Arbitrary
prototype subtrees are rejected visibly until the multi-mesh render batch is implemented. Native
`instanceable = true` scenegraph instancing, `Points`, `GeomSubset`, and
`subdivisionScheme` remain unsupported (`catmullClark` renders as its raw
control cage).

### Mesh rules

For Rhai-authored mesh updates, keep `points`, `faceVertexCounts`, and
`faceVertexIndices` as numeric arrays and pass them to
`assembly_builder::mesh_points_update_plan` (points only) or
`assembly_builder::mesh_geometry_update_plan` (points plus topology). Review
and apply the returned operations through `assembly_edit`; do not hand-build
USD array literals in model-specific scripts. These helpers serialize only at
the standard USD attribute boundary and leave material, purpose, and physics
metadata untouched.

For authored shading, pass numeric normals and two-component texture coordinates
to `assembly_builder::mesh_surface_attributes_plan`. Either array can be omitted
with `()`. It rejects zero normals, malformed vectors and non-finite values;
the mesh owner must supply vertex or face-varying cardinality as described below.
Apply these operations with the geometry in the same document batch.

- Output is unindexed triangles; n-gons are **fan-triangulated**, so author
  convex faces or triangulate yourself.
- `orientation = "leftHanded"` flips winding; default is right-handed/CCW.
- Any malformed topology → **no mesh at all**, no fallback primitive.
- **Interpolation is inferred from array length only** — `interpolation`
  metadata is never read. An array matching `points.len()` is
  per-vertex; one matching `faceVertexIndices.len()` is faceVarying; **any other
  length is silently ignored**. So `uniform`/`constant` normals or UVs vanish.
- UVs: **`primvars:st` only**, UV_0 only. Bare `st` and `primvars:st0` are not read.
- UV orientation is USD's: `st = (0, 0)` is the lower-left corner of a picture
  and `t` runs upward, so `t = 1` is the picture's top row. Both renderers read
  a `UsdUVTexture` this way. Do not flip `t` for LunCoSim.
- Normals: authored `normals` used, else flat-computed. No smoothing.

### NurbsPatch

```usda
def NurbsPatch "Wall" {
    int uVertexCount = 9
    int vVertexCount = 2
    int uOrder = 3                      # default is 4 if unauthored
    int vOrder = 2
    double[] uKnots = [0,0,0,1,1,2,2,3,3,4,4,4]
    double[] vKnots = [0,0,1,1]
    point3f[] points = [ ... ]          # v-major: v rows of u points
    double[] pointWeights = [ ... ]     # omit ⇒ all 1 ⇒ POLYNOMIAL, not rational
}
```

- **Point order is `index = iv * uVertexCount + iu`** — v-major rows of u-points.
  `pointWeights` uses the same index.
- **`uRange` / `vRange` are NEVER READ.** The parametric span comes from the
  knots: `[uKnots[uOrder-1], uKnots[uVertexCount]]`. Authoring a range that
  disagrees with the knots does nothing at all.
- **Omitting `pointWeights` silently gives you the wrong shape.** A circle needs
  rational weights `1, cos45, 1, cos45, …`; without them the "circle" is a
  quadratic B-spline through a square control polygon and bulges ~6% at the
  diagonals. Pinned by `nurbs::tests::dropping_weights_visibly_breaks_the_circle`.
- Tessellation is fixed, not adaptive: `clamp(count * 6, 8, 128)` per direction.
- Normals are analytic; a degenerate row (a dome apex) yields `+Y` rather than NaN.

Every rejection path warns with a reason (`crates/lunco-usd-geometry/src/nurbs.rs`).
If a patch is missing from the render, **read the log first** — it will say which
guard fired, and untrimmed patches log their vert count.

### Curves

`widths` is **required** — no widths, no mesh. That gate is what stops a camera
rail becoming a pipe. Note `basis = "bspline"` is approximated as CatmullRom
(interpolating, not hull-approximating).

## Real holes — trim curves

`trimCurve:*` is the standard USD way to put a genuine hole in a surface, and it
is implemented by the importer.

```usda
int[] trimCurve:counts = [1]           # curves per loop
int[] trimCurve:orders = [2]           # 2 = linear = a polyline
int[] trimCurve:vertexCounts = [16]
double[] trimCurve:knots = [0,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,15]
double3[] trimCurve:points = [ (u, v, w), ... ]   # HOMOGENEOUS 2D
```

- Points are **homogeneous**: the position is `(x/w, y/w)`. Skipping the divide
  gives a subtly wrong, plausible-looking loop.
- Coordinates are in the patch's **raw parameter space** (from the knots), not
  normalised, and are deliberately not unit/axis converted.
- **Winding does not matter.** Classification is even-odd with the domain
  rectangle as an implicit outer loop, so USD's unstated keep/discard rule never
  has to be guessed (`crates/lunco-usd-geometry/src/trim.rs`).
- Parameter space is **anisotropic and non-linear**. On a cylinder, u spans
  circumference while v spans height, and a rational arc parameterises
  non-uniformly — at the quarter point of a 90° span the true angle is 21.598°,
  not 22.5°. A circle authored naively renders as a squashed, mis-sized shape.
- **A trim failure renders UNTRIMMED with a warning** — bigger than authored,
  never smaller. A hole that doesn't appear is a log line, not a silent nothing.
- Trim gives you no **reveal**: a trimmed surface has no side walls, so the wall
  thickness at the opening is open. Closing it needs a ruled surface lofted
  between the two loops, authored separately.

## Materials

Bind a `UsdPreviewSurface`; the `Looks` scope is convention only, enforced nowhere.

```usda
def Scope "Looks" {
    def Material "Shell" {
        token outputs:surface.connect = </Widget/Looks/Shell/Shader.outputs:surface>
        def Shader "Shader" {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.42, 0.40, 0.38)
            float inputs:roughness = 0.9
            float inputs:metallic = 0.0
        }
    }
}
```

Read: `diffuseColor`, `emissiveColor`, `metallic`, `roughness`, `normal`,
`occlusion`, `opacity`, `opacityThreshold`, `ior`, `clearcoat`,
`clearcoatRoughness`, `useSpecularWorkflow`, `specularColor`.

- **`MaterialBindingAPI` does NOT need applying.** Resolution uses
  `bound_material` via `::on`, so bindings **inherit down namespace** and
  collection-based bindings work (`crates/lunco-usd-bevy/src/lib.rs`). Applying it is harmless.
- **`primvars:displayColor` must be an ARRAY.** `color3f[] primvars:displayColor
  = [(r,g,b)]`. A scalar `color3f` is silently ignored, and the bare
  `displayColor` alias is not read at all. Same for `float[] primvars:displayOpacity`.
  Values are **linear**, not sRGB.
- **`displayColor` is the ONE place a colour is authored, shader or not.** A WESL
  shader opts in with `//!@engine display_color` and the engine fills that uniform
  from the prim's composed `primvars:displayColor` — so a shader-bound part is
  still painted the ordinary USD way. Don't author a parallel colour input on the
  Shader prim; use `inputs:*` only for what displayColor cannot express (accents,
  panel scale, wear). An explicit `inputs:display_color` overrides the fill.
- **`inputs:*` authored directly on a gprim is not read** — put it on a bound
  Shader.
- `doubleSided` (on the **gprim**, default false) is required for anything you can
  see through — a trimmed surface reads as a hole from one side and nothing from
  the other without it.
- Alpha: `opacity < 1` or a connected `inputs:opacity` → Blend;
  `opacityThreshold > 0` → Mask. For a symbol that must bypass lighting,
  normals, and shadows, apply `LunCoSurfaceAPI` to the gprim and author
  `bool lunco:surface:unlit = true`. This maps to `PbrLook.unlit`; it is not
  emissive radiance and must not be simulated with an emissive-only surface.
- Navigational annotations use the authored opacity appropriate to their visual
  job. The reusable route-point dome is translucent, unlit, and shadowless,
  with a bright green unvisited colour. The generic route policy applies a gray
  transient material-colour override when its sensor event reaches the point.
  Its invisible Trigger remains a separate overlap-only prim.
- For an annotation that is genuinely meant to emit visible radiance, use
  `inputs:emissiveColor`; for one that must not emit light, keep that input black.
  `lunco:surface:additive` is reserved for authored additive glow surfaces and
  is not a substitute for unlit presentation.
- The air of a body comes from its sky (`LunCoAtmosphereAPI`). A WESL volume calls
  `premultiplied_through_air` of `bevy_pbr::air::haze` on its result, as
  `mist.wesl` does, to stand in that air like a mesh.
- Another see-through volume round the camera or other volumes needs
  `token lunco:surface:drawOrder = "behind"`; otherwise it can cover the flames
  inside it. See
  [Order of see-through surfaces](../../docs/architecture/50-usd-driven-visuals.md).
- Textures: `UsdUVTexture` via `inputs:file`, `wrapS`/`wrapT`,
  `inputs:sourceColorSpace`. **There is no UV primvar reader** —
  `UsdPrimvarReader_float2`/`inputs:st` is inert; UVs come from the mesh's own
  `primvars:st`. If distinct metallic and roughness textures are both connected,
  the **metallic one is silently dropped** (one Bevy slot).

Custom WESL is bindable through a standard composed `UsdShade.Material` and
`UsdShade.Shader`, using `uniform asset info:wesl:sourceAsset =
@lunco://shaders/x.wesl@` and typed `inputs:*` parameters on the Shader. The
same material-binding resolution handles inherited and collection bindings.
Binding a library shader with no `@fragment` entry (e.g. `pbr_lit.wesl`) is an
authored render error; bind a complete material shader instead. A fragment
that satisfies the complete
[directional receiver contract](../../docs/architecture/render-decoupling.md#directional-shadow-receiver-raster-bounds)
may declare `//!@capability lunco.shadow-receiver.surface.v1`. This is an explicit
bound on every directional lookup, not an automatic property of a PBR import;
unknown sources retain native full-map rasterization.

## Physics

```usda
def Xform "Body" (prepend apiSchemas = ["PhysicsRigidBodyAPI"]) {
    float physics:mass = 4.5
    def Mesh "Hull" (prepend apiSchemas = ["PhysicsCollisionAPI"]) {
        uniform token physics:approximation = "convexHull"
    }
}
```

Backend is **Avian3D**. One prim with `PhysicsRigidBodyAPI` becomes **one**
rigid body aggregating all descendant colliders into a compound; descendants
carry `PhysicsCollisionAPI` only and get **no** independent body.

> **A mounted component must not apply `PhysicsRigidBodyAPI` as a static child.**
> The loader honors the schema wherever it appears: a nested body is separate
> from its parent and requires a joint. An internal part is **mass + geometry**
> (`PhysicsMassAPI`, `PhysicsCollisionAPI` on its gprims). A part that must move
> relative to its host gets a body and a joint authored together. A reusable
> moving assembly owns every joint in its mechanism, including its host-facing
> hinge. `luncosim --validate` reports an unattached nested body as
> `[usd/nested-body-no-joint]`; see
> [`author-usd-physics`](../author-usd-physics/SKILL.md#6-a-part-is-not-a-body).

- **`physics:approximation` defaults to `trimesh`, and a trimesh cannot be a
  moving rigid body in parry.** A dynamic mesh body must author `"convexHull"` or
  `"convexDecomposition"` or it will not behave.
- **There is no `physics:friction`.** Use `physics:dynamicFriction` /
  `physics:staticFriction` / `physics:restitution` on a material bound through
  `material:binding:physics`.
- `physics:density` is not read anywhere. Author `physics:mass`.
- Author `physics:diagonalInertia` together with `physics:principalAxes`
  (`(1, 0, 0, 0)` for the prim's own axes), or neither.
- `PhysicsScene` gravity attributes are vendored but not consumed.
- Non-cuboid colliders lose exactness under non-uniform scale (tessellated to a
  convex hull); cuboids stay exact.
- Joints: `PhysicsFixedJoint`, `PhysicsRevoluteJoint`, `PhysicsPrismaticJoint`.
  Generic D6 is unsupported and warns.

Render and collision are allowed to differ, and only a cutaway view can tell.
That is a legitimate technique, not a bug — but write down that you did it.

For a fixed component mounted on a rover (battery, solar panel, lamp or
instrument), keep one root component with its visual, mass and collision facets;
do not apply `PhysicsRigidBodyAPI` to the component unless a joint in the same
assembly attaches that body to its host. The host body is the physical owner of
fixed descendants. For a photovoltaic component specifically, expose the
electrical pin and environment inputs on the reusable root, while the enclosing
vehicle owns area, placement and battery wiring (the fixed panel's semantic
normal is +Y unless explicitly overridden). This lets the
same component be visibly and electrically real without creating a free body or
duplicating the panel geometry.

## Behaviour — one binding for every language

There is **one program contract, not a per-language schema**. `LunCoProgramAPI` is
modelled on `UsdShade.Shader`: its implementation is selected with the standard
`info:implementationSource` / `info:id` / `info:sourceAsset` / `info:sourceCode`
vocabulary. `info:implementationSource` selects exactly one implementation arm;
populating another arm is an authoring error. The LunCo runtime dispatches
file-backed programs by their source extension.

Each projected owner admits one generic executable supervisor. Compose related
Rhai reactions through that supervisor's imports; continuous Modelica programs
retain their own participants. Multiple generic candidates raise the named
`usd-program-activation-failed` runtime fault. Check the source owner and its
existing program before adding another policy Scope.

```usda
def Xform "Balloon" (prepend apiSchemas = ["LunCoProgramAPI"]) {
    uniform token info:implementationSource = "sourceAsset"
    uniform asset info:sourceAsset = @lunco://models/Balloon.mo@
    uniform bool lunco:program:realtimeSafe = true

    float inputs:force_y.connect = </Balloon.outputs:netForce>
    float inputs:height.connect  = </Balloon.outputs:position_y>
}
```

`.mo` → Modelica, `.py` → Python, `.rhai` → Rhai.
**Nothing else about the prim changes.**

- **Role is derived, never declared.** A program with `inputs:`/`outputs:` ports
  is a node in the port graph and is stepped; one without them runs for effects
  only. **Parameters are ports** — a gain is `double inputs:kv = 1.2`.
- **A Modelica class output is not an external USD port by itself.** Declare
  each value consumed outside the program as a typed `outputs:<name>` property
  on its `LunCoProgramAPI` prim. Connections must target that declared endpoint;
  check the generated network's public interface and the composed connection
  source before relying on it in a material, light, or another program.
- Apply `LunCoProgramAPI` directly when the program *is* intrinsic to the thing
  (a vessel's flight control); apply it to a child `Scope` for a separable guidance
  law or patrol tree, so deleting that prim deletes the behaviour. Both placements
  have `info:sourceAsset:subIdentifier` for multi-model `.mo` files.
- **`realtimeSafe` defaults to `false`, and the wiring pass will then refuse it a
  force/torque port on a client-predicted body.** A correctly-wired program can do
  nothing until this is authored `true`.
- **`sourceAsset` must be typed `asset`, never `string`** — only an `asset` is
  visible to the resolver, the reference closure, and packaging.
- Programs use standard `info:id` for a registered driver, `info:sourceAsset` for
  authored source, or `info:sourceCode` for live, journalled editing, matching the
  selected `info:implementationSource` arm. Production programs normally use the
  asset form. An unknown or unsupported implementation id is an error with a
  diagnostic; fix the authored source selector instead of adding a fallback.
- Wiring is native USD `connectionPaths`; `SimConnection` is a derived cache, so
  hand-authoring it is pointless.

Task programs follow the ordinary `LunCoProgramAPI` rule — a child `Scope`
(conventionally `Mission` or `Program`) whose `info:sourceAsset` names a
`.rhai` source, exactly as `.mo` selects Modelica. Compose reusable task
constructors and policy in Rhai; do not introduce a second behavior format.

Vehicles are a special case with **no fallbacks**: a wheel missing any required
`LunCoWheelAPI`, `PhysxVehicleTireAPI`, or `PhysicsMaterialAPI` attribute logs an
error and **refuses to spawn**.
Compose `components/mobility/wheel.usda` rather than authoring one.

## Tunable parameters → Inspector sliders

```usda
double radius = 7.345 (
    customData = {
        double min = 3.0
        double max = 12.0
        string unit = "m"
        string type = "double"
    }
)
```

- Keys are exactly **`min`, `max`, `unit`, `type`**. There is **no `doc` key** —
  documentation goes in USD's own `doc = "..."` metadata.
- **Both `min` and `max` are required, and `max > min`**, or the parameter is
  skipped silently.
- `type` drives write-back and **defaults to `"float"`** — set it for a `double`.
- Only scalars readable as `f64`.

The Inspector keeps these values as a local draft while the user edits. Apply
commits all changed properties on the selected prim as one generation-checked
`ApplyUsdOps` journal/undo unit; Cancel does not touch USD. AI/Rhai edits use
`assembly_builder::parameter_plan` plus `assembly_edit::batch` or proposal
review, which reaches the same typed document boundary. Parameter hints describe
the control surface only; they do not replace USD or Modelica validation.

For a live model component, author instance-specific constants as standard
`inputs:*` overrides and leave the source asset unchanged. A live edit advances
the generic `lunco_core::ModelStateRevision`; it is intentionally not a
Modelica-specific compile command. The backend owning the model interprets the
revision and reports its own rebuild/reset/readiness result, so the same
authoring pattern remains usable for Rhai, physics, or later tool backends.

For Modelica, author numeric `inputs:k` values against actual scalar parameters
or runtime inputs. Expression-bound and inherited parameters are supported; a
source parser's literal-default map is not the parameter inventory. The compiler
resolves parameter candidates before strict instantiation, so an authored Integer
dimension can supply a parameter without a source default. Boolean values must be
exactly zero or one and Integer values must be exactly representable integers.
The checked DAE then validates all supplied scalar names and types. An unknown
name is a terminal configuration error unless a distinct registered native input
backend on that entity owns it; a matching output name alone is not proof.

`PrepareInterface` compiles the checked DAE before connected numerical input
admission. It publishes actual scalar inputs, parameters, readable observables,
conditional presence and effective units without constructing a solver or
inventing output samples. Declare USD ports for the intended contract, including
inherited ports and exported local state values; they are validated against this
checked interface and registered native owners. Constants, runtime inputs and parameters do
not become participant outputs; a native output with the same name retains its
registered owner. A local state exported for reading remains owned by its
Modelica equations. Bounds awaiting initialization
remain explicitly unresolved and must not be used as settled physical limits.

Participant construction reuses the same checked DAE when source/root identity,
unindexed root-bound parameter names and checked structural values match. Tunable changes are
applied during solver preparation; changing the set of bound names or a
structural value requires the corresponding variant. Indexed tunable parameter
overlays are checked against actual scalar identities; indexed structural
bindings are rejected. Runtime inputs use the initial-input transaction, and
connected samples take precedence over unconnected authored values.

For coupled initialization, parameter overrides stay on the typed compiler
transaction under qualified participant names. Input arrays use whole-array
modifiers emitted from checked aggregate dimensions and scalar order. An omitted
array element may use only a checked static declaration-binding default; a start
guess or an initialization-dependent value is insufficient. Incomplete groups
and indexed aggregate modifier targets fail explicitly.

The current USD scalar-port authoring API cannot name indexed Modelica scalar
ports. Do not author bracketed `inputs:*` names or infer array wiring support
from the compiler's indexed parameter-overlay capability. The aggregate policy
emitter is tested directly; those tests do not establish indexed USD authoring.

Validate overrides through an authored production scene: observe the resulting
model output, cover an expression-bound and an inherited parameter, and require
an unknown binding to fail without starting the participant. Inspect the admitted
solver snapshot for actual override values rather than treating an Inspector
draft as proof.

USD has **no expressions**. A measured quantity and the transform encoding it are
two authored numbers you must keep consistent by hand. Author both, and write the
invariant in a comment — the measurement is the durable record, the transform is
an encoding of it, and losing the measurement to a scale factor is how a fitted
number quietly becomes a magic constant.

## Spawnable, variants, persistence

**Catalog** is fully derived, nothing hardcoded: `lunco:spawnable = true` on the
`defaultPrim`, `id` = file stem, **`category` = the immediate parent folder,
Title-cased** (`vessels/rovers/x.usda` → "Rovers"). An unreadable file is not
spawnable. `RescanSpawnCatalog` re-reads.

**Variants** — a variant should *choose* a component, not restate one:

```usda
prepend variantSets = "tire"
variants = { string tire = "regolith" }
variantSet "tire" = {
    "regolith" (prepend references = @lunco://components/mobility/tires/regolith.usda@</Tire>) { }
}
```

Switch at runtime with `SetVariantSelection`. **Every variant must author every
property the others do** — a variant that only sets what it needs leaves the
  another variant's opinions standing, so it accumulates rather than switches.

Keep a referenced component with internal relative relationships on the stable
assembly prim, outside the variant. A variant that disables that realization
removes the reference with an authored `delete references` opinion; the variant
that uses it keeps the stable reference. A reference placed only inside a
variant can lose composed relative relationship targets, so verify the target
through `StageView::rel_targets` on the composed stage.

**Persistence:** only **doc-backed twin scenes** keep runtime edits. A scene
opened as a raw file path reloads base bytes and discards every edit on restart.
A twin is a folder with `twin.toml` (`name`, `[usd] default_scene`), addressed as
`twin://<authority>/<rel>`; runtime state lands in `.lunco/runtime/`, journal in
`history/`.

## Adding a new `lunco:*` property — source + regenerate

A new property is **inert** until it reaches the registered layer:

1. Edit `crates/lunco-usd-authoring/schema/schema.usda` — the source, **never read at runtime**
2. Run `cargo run -p lunco-usd-authoring --example gen_schema -j 4 --` — regenerates
   `crates/lunco-usd-authoring/schema/generatedSchema.usda`, the file actually compiled in
   (never hand-edit it)
3. A new CLASS needs nothing more: the same command writes its `plugInfo.json`
   Types entry, keyed `LunCoSchema<identifier>` with the identifier as its
   `UsdSchemaBase` alias, into `crates/lunco-usd-authoring/schema/` and
   `assets/schemas/lunco/`. `scripts/tests/test_schema_plugin_stock_openusd.py`
   checks that stock OpenUSD registers every entry.

Registry tests pin source↔generated class parity and (for the wheel domain)
schema UI hints, so a forgotten regenerate fails loudly.

**Schema-level sliders.** `customData = { double min; double max; string unit }`
on a SCHEMA attribute gives every asset composing that schema a derived
Inspector slider with zero per-asset authoring (`SchemaMetadata::property`,
consumed by `produce_usd_param_view`). Per-asset authored `customData` still
overrides. Hints are UI metadata only — value defaults stay in the component
`.usda` (no-fallback doctrine), e.g. `components/mobility/wheel.usda` for
wheels.

## Verify

Preflight the defining file and scene with `"$LUNCOSIM_BIN" --validate`.
Follow the [document workflow and dependency checks](../validate-assets/SKILL.md#check-usd-dependencies)
in your [own session](../test-via-api/SKILL.md). Save an untitled document
inside its Twin before using Twin-relative dependencies. Reopen the consuming
scene and verify the intended result against the protected facts above.

Check the log before concluding anything about geometry. The reader warns on
every skip path, and "no warning + no geometry" means the prim was never
traversed — a different bug from "patch rejected".

For a placed mechanism, inspect the composed transform as well as the source
file: every authored `xformOp:*` must appear in `xformOpOrder`, and the layer that
owns the final placement must be the one that supplies the effective heading.
An asset-local forward axis and a scene-specific route heading are separate
facts; keep them in separate layers and verify the composed result.

## Anti-patterns

- ❌ `xformOp:*` without `xformOpOrder` — identity, silently.
- ❌ A `NurbsPatch` circle without `pointWeights` — a bulged rounded square.
- ❌ Trusting `uRange`/`vRange` — unread; the knots define the span.
- ❌ Scalar `primvars:displayColor` — must be an array.
- ❌ `inputs:roughness` on the gprim — must be on a bound Shader.
- ❌ A dynamic mesh body without `physics:approximation` — trimesh can't move.
- ❌ `physics:friction` — does not exist.
- ❌ `string doc` inside `customData` — not a key; use prim `doc` metadata.
- ❌ `info:sourceAsset` typed as `string` — must be `asset`.
- ❌ Editing `schema.usda` without running `cargo run -p lunco-usd-authoring --example gen_schema -j 4 --` — the
  runtime reads only the generated layer.
- ❌ Hand-editing `generatedSchema.usda` — the next regenerate erases it.
- ❌ A `component` inside a `component`, or models under a prim with no `kind`.
  USD counts a component, group or assembly as a model only when every ancestor
  is a group or an assembly. Use `subcomponent` for a part inside a component.
  `kind` starts no behaviour. Lint: `kind-outside-model-hierarchy`.
- ❌ A shape as the parent of another shape. Put both under one `Xform`. Lint:
  `shape-under-shape`.
- ❌ A `lunco:` property the schema does not declare. Lint:
  `lunco-property-undeclared`.
- ❌ Inferring geometry from a screenshot when a number would settle it. Trim
  loops, control nets and joints are arithmetic — check the arithmetic. A view
  chosen on a symmetry axis of the hypotheses you are deciding between cannot
  discriminate them, and will confidently confirm whichever you already believe.

### Revolved profile shading

`RevolveProfileMesh.axis` is a required nonzero local direction. Profile heights
follow its normalized direction; the geometry kernel rotates points and normals
together in f64. Use the intended mechanical/component frame directly rather
than adding an entity rotation to compensate for mesh construction. The Rhai
kernel call is `revolve_profile(profile, vec3(0.0, 1.0, 0.0), segments)`.

`RevolveProfileMesh` accepts `normal_crease_angle_deg`: zero preserves flat
shading; a positive angle smooths shared face corners within that crease.
Choose the angle in the owning component recipe/requirements. Geometry,
collision and topology remain unchanged, and profile rims above the threshold
keep sharp normals. The command expands to ordinary USD mesh normals; do not
substitute extra geometry to hide flat shading.

When editing variant-owned connection plans, select the variant in the temporary
`@view@` layer first. Source paths use the composed namespace; operation owners
use variant-qualified Sdf paths. Keep the compound plan atomic and verify its
composed source types.

Use `MoveProperty` to rename a local property spec while preserving metadata
and native connection rewrites. To replace a weaker composed property, use
`CopyProperty` followed by `RemoveAttribute` or `RemoveRelationship` in one
`ApplyUsdOps` compound edit. Copy requires a vacant destination in the selected
layer and preserves the complete property spec. Save and inspect the result.

Use `ApplyUsdOp SetStageDocumentation` for layer `doc` metadata. Open the exact
source and save it through the document owner.

The pinned OpenUSD 0.8.0 text writer cannot publish standard inheritance syntax.
The document owner rejects that serialization; preserve the authored file and
surface the SDK diagnostic. Use native USDC export when a binary destination
is appropriate. Transient
document composition uses native Sdf copying and binary session buffers;
binary document decoding does not require a text representation.
Do not rewrite the output or select another text
writer. See the [native migration review](../../docs/reviews/openusd-0.8-native-cutover.md)
for current evidence and remaining layer-stack work.
