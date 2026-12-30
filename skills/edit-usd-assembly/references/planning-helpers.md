# Planning helpers

Read this to choose a planner. All are Rhai functions that return typed `.ops`
and change nothing. Send `.ops` through `assembly_edit::propose` or `batch`. All
are reloadable in `assets/scripting/tools/`. Signatures and a component bundle
example are in the
[scripting guide](../../../docs/scripting-guide.md#semantic-assembly-construction).

Common rules: give exact paths; a planner refuses missing, ambiguous, malformed
or already completed input instead of guessing.

## New parts (`assembly_builder`)

| Need | Planner |
|---|---|
| Reusable parametric part with geometry, mass, frames, actuator endpoints | `component_bundle_facts` (validates), then `component_bundle_plan` |
| Empty frame | `frame_plan` |
| Shape | `cube_plan`, `cylinder_shape_plan`, `mesh_shape_plan` |
| Moving box with body, collider and mass | `movable_cube_plan` |
| Body on an existing referenced Xform | `existing_rigid_body_plan` |
| Hinge | `hinge_plan`, `existing_hinged_body_plan` |
| Hidden collider from a Cube or Cylinder | `collision_proxy_plan` |

Lower-level, in `assembly_edit`: `rigid_body_plan` (mass, centre, diagonal
inertia), `revolute_joint_plan` and `fixed_joint_plan` (two body paths, both
anchors and quaternions, collision policy; the hinge also a cardinal axis and
ordered degree limits). They author no shape, collider or transform: add those to
the same proposal. The bundle infers no body, joint, material or occupied socket.

For programs use `attach_program(doc, spec)` with `program_input_connection`,
`program_input_default` and `program_output`.

## Change an existing component (`component_editor`)

```rhai
let selection = this.window_query("selection", "InspectUsdSelection", #{});
if selection == () { return; }
let context = component_editor::selected_update_context(selection, ());
let plan = component_editor::update_plan(
    context.doc_id, context.edit_target, context.path, bundle, bindings);
```

`bundle` is an explicit recipe from the owning Twin, never inferred from child
names. Use `update_context(doc, edit_target, path, requested)` when you know the
path. It rejects missing children, changed kind, role or material ownership, and
stale generations.

## Properties

- `editable_property_catalog(doc, path, edit_target, requested)` lists editable
  standard fields with owner, type, unit, value, scope and source; `()` lists all.
  `xformOpOrder` and `extent` are read-only there.
- `editable_property_patch_plan(doc, edit_target, path, edits, parent_gen)` takes
  `{ name, value, type_name }` entries. Unchanged values give `no_op` and empty
  `.ops`.
- `parameter_plan` changes scalar parameters.
- For a live model instance author `inputs:*` overrides on the instance and leave
  the source asset alone. The model's owner decides about rebuild or reset; check
  its readiness.
- NURBS points: `nurbs::set_points(doc, path, points, parent_gen)`.

## References and variants

| Need | Planner |
|---|---|
| One referenced instance | `referenced_instance_plan`; `referenced_instance_targeted_plan` when the source prim must be explicit |
| Ordered repeats | `referenced_instance_pattern_plan` with `{ name, translation, rotation, scale }` entries |
| Mirrored instance | `referenced_instance_mirror_plan`. It refuses a source with a non-zero Euler rotation: author the reflected orientation yourself |
| Variants | `select_variants_plan`, as a **second** proposal after the referenced children exist |

## Placement

| Need | Planner |
|---|---|
| Local pose | `place_plan` |
| Two frames onto each other, visual only | `align_frames_plan`. Sibling Xforms, rigid stacks, unit scale |
| Centres or edges of Cubes | `align_centers_plan`, `align_cube_edges_plan` |
| Centres or edges of any bodies | `align_collision_centers_plan`, `align_collision_edges_plan` |
| Clear of Cube blockers | `place_with_clearance_plan` |
| Clear of any body | `place_with_collision_clearance_plan`: exact mover, blockers and minimum gap |

The collision forms read real collider bounds and need a translation-only common
parent chain. Prefer them to a visual gap.

## Mounts

`functional_frame_catalog(doc, edit_target, root)` reads the mount frame through
`lunco:mount:frame`. `find_compatible_socket` and `mount_component` attach a new
part. `mount_frame_realignment_plan` corrects a mounted one: it moves the part and
both joint anchors together. `place_or_attach_plan` takes
`mode: "attach_component"` (review `.spec`, then `attach_component`) or
`"realign_existing_mount"` (review `.ops`). `align_frames_plan` is not a physical
mount.

## Whole models (`model_authoring`)

`model_context` → `readiness_report` with the Twin's policy → `scene_recipe`
(placement, terrain, camera, initial state) → `port_graph` and `wiring_plan` →
`publish_component`. See the
[facade sequence](../../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).

Mission recipes and study values belong in the owning Twin's tool library, built
from these generic plans. To add one, see
[`author-rhai-tool`](../../author-rhai-tool/SKILL.md).
