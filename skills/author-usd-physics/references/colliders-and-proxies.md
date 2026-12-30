# Colliders, filtering and proxies

Read this for compound bodies, terrain contact, collision filtering, thin or
fast contact, NURBS and derived proxies, and contact evidence.

## What a body collects

- The body prim may itself carry a shape. It and every eligible descendant shape
  belong to that body as separate source colliders; nested bodies keep their own.
- `physics:collisionEnabled` omitted means true. `false` admits no shape; on a
  rigid body it suppresses only the body's own geometry and leaves enabled
  children. A wrong value type faults projection. Gates: `collision_enabled`,
  `collision_enabled_invalid`.
- `physics:collisionEnabled = true` without `PhysicsCollisionAPI` is an error
  (`collision-enabled-without-api`). `LunCoTerrainAPI` is the only exception.
- `QueryPhysicsState.collider_source_paths` on the owner proves admission;
  authored geometry does not.
- After a live edit or scene clear, check that the retired colliders, bodies,
  joints and contacts are gone.

## Round colliders keep a uniform scale

UsdPhysics defines Sphere, Cylinder, Cone and Capsule colliders only under a
uniform scale, ancestors included. State the true `radius` and `height`. LunCoSim
collides an unevenly scaled one as a convex hull with coarser faces than the
drawn shape, and cannot shear a shape turned by less than a quarter under an
uneven scale.

A flattened sphere stays the drawn shape without `PhysicsCollisionAPI`. Beside
it reference `lunco://components/collision/ellipsoid_hull.usda`, copy the
translation and rotation, and author the semi-axes as `xformOp:scale`. A mesh
collider may have a non-uniform scale.

## Terrain

- `lunco:assetMode = "mesh"` waits for the USD mesh collider. `"dem"` and
  `"layered"` use the terrain surface's own collider: never author a second mesh
  collider over DEM terrain.
- Outside the crop, the globe cover provides contact. The celestial picking
  sphere is not ground. Check `globe-collision-ready` through readiness before a
  drop. Gate: `planetary_flight_surface`.
- A saved pose that overlaps the terrain after a rebake is held as an authored
  error. Repair it with `TransformEntity` or `DeleteEntity`; never clear the
  pending marker or move the body silently.
- A raycast wheel's support footprint is checked against the composed colliders
  and the hit normal before the first cycle.

## Collision filtering

A joint disables collision only between the bodies it names. For more pairs use
`PhysicsFilteredPairsAPI`; for many-to-many sets use `PhysicsCollisionGroup` with
its collection. Do not assume vehicle-wide self-exclusion: mechanisms often need
selected internal contacts.

- Filtering is symmetric. A target may be a body or a collider under it. Invalid
  targets and same-body pairs are reported (`filtered-pair-*`,
  `collision-group-*`).
- For overlapping comparison copies, put each whole vehicle in its own group and
  filter the groups against each other. Keep the environment outside. Verify zero
  cross-copy contact **and** loaded wheel contact with the ground.
- Verify contact itself, not only the motion after it. Gates:
  `scenes/tests/filtered_pairs.usda`, `collision_groups.usda`.

## Thin and fast contact

Continuous collision is resolved per body, in this order:

1. `physxRigidBody:enableCCD` (swept, against every body) and
   `physxRigidBody:enableSpeculativeCCD`. An authored `false` turns it off.
2. The scene's `lunco:physics:speculativeByDefault` (speculative only).
3. The simulator setting: speculative on, swept off.

`physxScene:enableCCD = false` turns sweeping off for every body. Author
`enableCCD = true` on thin or fast bodies; the physical wheel already does.
Rotating and offset compound shapes need the nonlinear sweep: a translation-only
mode does not cover them. Verify each case in a scene.

## Derived proxies

`assembly_builder::collision_proxy_plan(doc, edit_target, source, proxy)` copies
a Cube or Cylinder sibling in the same parent frame into an invisible
`purpose = proxy` collider with `LunCoDerivedGeometryAPI` and one
`lunco:derived:source`. Unsupported stacks or shapes are refused, and so is a
target with its own rigid body.

- Commit geometry edits first, then derive the proxy from the settled revision.
  The reader rejects a proxy whose dimension, axis or transform has drifted.
- Put moving members below their own body and fixed hardware below the parent
  body.

**NURBS.** Use the read-only `PlanNurbsCollisionProxy` query and the shared
`nurbs.rhai` proposal with `max_refinement_delta_m` in metres. That value bounds
the change between two tessellation levels; it is not a distance to the exact
surface or a CAD tolerance. The result is an invisible, source-linked mesh.
Projection rebuilds it from the source and rejects a stale or edited one. Never
write the approximation by hand.

`QueryUsdPrim { collision_geometry: true }` returns the shape Avian will receive
from the composed USD. Authored sizes, `geometry_bounds` and `collision_bounds`
answer other questions. It does not prove that the live entity is projected or in
contact.

## Poses and faults

World and authored values are `f64`; the solver is `f32` behind an explicit
conversion ([data precision](../../../docs/principles.md#data-precision)).

- A non-unit rotation or failed pose raises `avian-backend-pose-invalid` and
  holds physics. Fix the source; never normalize it silently, and never loosen
  admission to hide a render extrapolation. Gate: `invalid_physics_rotation`.
- A collider ancestry failure raises `avian-collider-topology-invalid` and
  changes nothing.

The local avatar is a runtime camera body that uses the scene's colliders. Do not
author a collider for it; see
[BigSpace physics boundary](../../../docs/architecture/45-big-space-correct-usage.md#physics-boundary).

## Contact evidence

`contact_debug(leg, rover)` gives narrow-phase evidence limited to one rover's
hierarchy. Read `total_normal_impulse` and `parts[].source1`, `.source2`,
`.normal_impulse`. Subshape indices do not identify a USD source, and an
aggregate body impulse cannot name one.

Sample every physics tick. Assert penetration against the authored tolerance,
require a real impulse on the exact pair, and require every supporting leg to
touch terrain after settling.

## Declare every part's physicality

`assembly_audit::physicality_report(doc, manifest)` takes one decision per part:
`physical` (with its body, joint, collider and mass fields) or `visual-only`
(with a reason and no collision envelope). Unknown roles, duplicates, missing
prims and incomplete coverage are errors. Pass the exact document id; `()` means
the mounted live scene, not the focused preview. The tool never infers a body
from a name.

`physics_proposal::plan(doc, edit_target, #{ path, density_kg_m3, length_unit })`
plans collider, mass, centre and inertia for one closed Mesh, Cube or Cylinder
below an Xform. Review `ops`, then send them through `assembly_edit::propose`. It
refuses without density or length unit, and for open meshes, scaled parents,
existing bodies, and meshes above 2000 points or face corners. Other planners are
in [`edit-usd-assembly`](../../edit-usd-assembly/references/planning-helpers.md).
