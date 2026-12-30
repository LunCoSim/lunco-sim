# Existing tools for parts, wiring and measurements

Read this before you write a tool that touches geometry, mounts, parameters, connections or dimensions. All of them
return dry plans or reports. Send the operations through `assembly_edit`, which owns proposal, review, commit and
generation checks. Longer explanations:
[model authoring](../../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).

| Task | Call |
|---|---|
| Read one prim before planning: generation, topology, collision envelope, sockets, plug frames | `assembly_builder::authoring_context(doc, path, edit_target)` |
| The same for the Editor's selection | `assembly_builder::selected_authoring_context(selection)`; `selection` is the `InspectUsdSelection` answer read with `this.window_query`. It fails unless exactly one prim is selected |
| Attach a part, or realign a mounted one | `assembly_builder::place_or_attach_plan(doc, edit_target, request)`. `attach_component` gives `.spec` for `assembly_edit::attach_component`; `realign_existing_mount` gives `.ops` |
| List functional frames, align two | `assembly_builder::functional_frame_catalog`, `assembly_builder::align_frames_plan` |
| Change typed parameters | `assembly_builder::parameter_plan(edit_target, path, parameters)`; each is `{ name, type_name, value }` with a USD literal |
| Change a mesh, keep the rest of its contract | `assembly_builder::mesh_points_update_plan`, `assembly_builder::mesh_geometry_update_plan`; keep points as numeric arrays |
| Update a component recipe | `component_editor::update_context` or `selected_update_context`, then `component_editor::update_plan` |
| Read a whole assembly | `model_authoring::model_context(doc, root, edit_target)` |
| Is it ready to use? | `model_authoring::readiness_report(doc, root, edit_target, policy)`; a check you did not ask for is `not_requested`, not passed |
| Build a scene from references, terrain, cameras | `model_authoring::scene_recipe(...)`; routes and programs come back as hand-offs |
| Find ports, connect them | `model_authoring::port_graph`, `model_authoring::wiring_plan` |
| Publish a component file | `model_authoring::publish_component(...)` with `edit_target = "@root@"`; it never saves by itself |
| Check after an edit | `editor_workflow::after_edit(doc)`: inspect, projection, lint, and a save only if the Twin sets `usd.editor_autosave = true` |
| Dimensional requirements | `authoring_measurements::requirement_report(doc, requirements)`; `checks` lists all rules, `findings` the failed or unavailable ones |
| Distance, coplanar, parallel, clearance, symmetry | `mechanical_relations`, with native vectors and an explicit tolerance |
| Contact, settling, joints, handling evidence | `physics_acceptance` |

Rules:

- Treat every returned path and generation as exact. Do not replace one by a display name or guess a socket from a leaf
  name.
- A missing subject, missing collision bounds, an old projection or an unknown unit stays unavailable or failed.
- Keep vehicle recipes, limits and dimensions in the Twin. Do not add a component registry or a vehicle rule to a shared
  tool or to Rust.
- Frame alignment works between prims with the same parent and rigid transforms. Show that limit in your result.
- In the Connections view, `diagram.drop.plan` chooses parent and name from facts. Dropping `.mo` or `.rhai` files from
  the browser does not infer ports; read `InspectConnectionDiagram` and author the ports.
