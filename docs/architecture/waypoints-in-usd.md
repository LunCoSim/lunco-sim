# Routes and route points in USD

> Status: Active · Audience: contributors on routes, scenarios and the route editor

A route is a USD scope with route-point prims and a child Rhai program. A relationship
on the program names the vehicle. A vehicle owns no waypoint list, and Rust knows
neither routes nor autopilots.

## Ownership

| Concern | Owner |
|---|---|
| Route identity, points, trigger radius, look, subject | composed USD |
| Active plan, order, start and stop, mission reactions | Rhai program |
| Generated marker and overlap sensor | native `SetRuntimeMarker` |
| `SENSOR_ENTER` / `SENSOR_EXIT`, `enter:<zone>` / `exit:<zone>` | generic sensor runtime |
| Steering | navigation mechanism and ports |
| Vehicle response | Modelica and Avian |
| Ribbon | route program with `UpdateUsdCurveView` |

## Scene shape

```usda
def Scope "Route"
{
    def Scope "Program" (prepend apiSchemas = ["LunCoProgramAPI"])
    {
        uniform token info:implementationSource = "sourceAsset"
        uniform asset info:sourceAsset = @lunco://scenarios/route_follow.rhai@
        rel inputs:subject = </Traverse/Rover>
    }

    def Xform "P0" (
        prepend references = @lunco://markers/route_point.usda@</RoutePoint>
    )
    {
        over "Trigger" { token lunco:triggerZone = "route_p0" }
    }
}
```

The program reads its parent scope and takes the points in authored order. A child
without `lunco:triggerZone` is not a route point. Point positions include elevation, so
an import that has only horizontal coordinates must resolve the height first.

The vehicle lists its programs:

```usda
rel programs = [
    </Traverse/RouteNorth/Program>,
    </Traverse/RouteSouth/Program>
]
```

With one program, tools use it directly. With several, select one first; the tool does
not guess. The selection belongs to the session, not to the scene.

After a source switch, wait for the event `program.ready` before a one-shot command.

## Live edits and authored edits

| | Live (default in Simulation) | Authored |
|---|---|---|
| Changes | the program's active plan and native markers | the USD definition, in `@runtime@` |
| USD generation | unchanged | advances, with undo and redo |
| How | Alt-click adds; right-click offers **live** actions | **Author** menu actions, the Editor perspective, or `edit_intent: "Persistent"` |
| Lasts | the session | saved with the Twin when `usd.runtime_persistence` is on |

- **Reset live route to authored plan** drops the live changes and stops the route. An
  authored change to the definition also resets a changed live plan, with a notice.
- `waypoint_editor::live_route_snapshot(doc, route)` reads the plan and
  `route_positions(doc, route)` the definition.
- An authored edit changes only its point. It does not rebuild the scene, the subject,
  its physics or its possession.
- Delete removes a runtime-only point and deactivates a point from a base layer or
  reference. A new point never reuses an inactive point's name.
- A read during projection reports a retryable error. Do not guess a path. Reads that
  name an entity need the document too, `find_path_in_document(doc_id, path)`: two open
  documents can hold the same path.
- A point is moved in the document that owns it, not in the active editor tab.

## Progression

- A point counts when the subject, or a collider below it, enters the sensor of the
  **next** unvisited point. An early entry into a later point does not count; the
  vehicle must enter it again.
- A body enters once with its first collider and leaves once with its last.
- At start, only the next point is checked for a vehicle that already stands in it.
- An accepted visit recolours the marker and emits `route_point_reached`. Visits are
  never written to USD.
- Progress is kept per point path across stop and start. Each start resumes at the first
  unvisited point. While the route is off, entering the next point still marks it.
- `inputs:enabled` is the initial state only. F toggles the running program, not USD.
- A missing subject or malformed point is a visible error and leaves the vehicle braked.

**Manual override.** A drive input from the person who possesses the subject stops the
route and its guidance. `Action` is the route toggle. Input from a free avatar has no
effect. Releasing possession does not stop a running route.

## Pointer and menus

`scene_interaction` decides what a click means, with route editing first. Policies read
the names in `context.pointer_intents`, never a mouse button or key. Use
`pointer_point(context)` for the position; `render_position` is for diagnostics only.

- `LunCoPointerInteractionAPI` sets for each button whether a marker blocks, passes
  through or opens a menu. A marker can pass a left click to the ground and still own a
  right click.
- Only a real hit chooses a waypoint, never screen distance.
- The picked entity may be a child, such as a terrain tile. Resolve the nearest ancestor
  with `UsdPrimPath`.
- **Move point** arms a ghost for the next click. The ghost follows the pointer without
  USD edits, and one tool owns the pointer per document. Placing it makes one change.
- Insertion between points uses the midpoint; at an end it extends the last segment by
  five metres. A route with one point offers neither.
- Editing a route does not need possession of the vehicle.

Limit: spawn, terrain, possession, camera and gizmo tools still have their own input
paths. No single owner of a gesture exists, so their modes must exclude each other.

## Presentation

Unvisited points are green and completed ones gray. A constant
`color3f[] primvars:displayColor` on the route colours line and points; on a point it
overrides the route. A completed coloured point dims to 35 percent. Use
**Route color…** and **Point color…**, or plan the edit with
`waypoint_editor::color_plan(edit_target, path, color)` and apply it with
`assembly_edit::batch`; `()` removes the opinion. A wrong colour is reported.

The ribbon joins neighbouring points and is never closed. It needs two points. On
terrain the ground surface draws it
([50](50-usd-driven-visuals.md)); without terrain it is a thin mesh. Missing terrain
coverage or an unsupported shader is a presentation error and does not stop navigation.
A headless host has no ribbon: check `command_available("SetSceneViewObject")`. Find it
with `waypoint_editor::ribbon_entity(doc, route)`.

## Authoring rules

- Keep a reusable or imported route in its own `.usda` file and compose it into the
  scene. The scene owns placement, subject and `programs`; the file owns the points.
- Bind by exact path and relationship, never by display name or a fixed `/Route`.
- Keep route policy in Rhai and control laws in Modelica or the navigation mechanism.
- Extend the marker by composition. Add a schema property only when USD has none.

## Gates

| Test | Covers |
|---|---|
| `route_progress` | real sensor arrival and resume |
| `route_nested_collider` | a child collider reports for the subject |
| `route_lifecycle`, `route_variant_lifecycle` | editing, order, colour, undo and redo; variants |
| `route_authoring_history` | undo and redo of move and delete |
| `route_runtime_persistence`, `scripts/api/test_route_runtime_persistence.py` | sidecar write and restore in a second session |
| `route_interaction` (window) | menu, selection, ghost and placement with injected input |
| `live_route_plan.rhai` | live edits with an unchanged USD generation |
| `route_surface_annotation.rhai` | ribbon on terrain, long routes, missing coverage |
| `waypoint_visual` | marker look |

`route_surface_annotation.rhai` is attached to an existing route. Its terrain must cover
40 m around the first point and a connector 300 m away along +X and +Z. Injected input
does not prove delivery by the operating system or compositor.
