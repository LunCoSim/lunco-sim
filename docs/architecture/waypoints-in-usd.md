# Routes and route points in USD

Route geometry and route execution are program-level concerns. A route is an
ordinary USD scope containing reusable route-point prims and a child Rhai
program. The scope may be authored in the scene or in a separate route-plan
USD asset that the scene composes at its canonical path. That definition
initializes the active route program. Terrain clicks, waypoint movement,
insertion, deletion, and palette changes in Simulation change its live,
session-only plan and do not write USD. Explicit **Author** actions, or route
editing in the Editor perspective, journal the requested definition change in
`@runtime@`. Such authored opinions are saved to the Twin's runtime sidecar
when `usd.runtime_persistence` is enabled. The subject is an authored relationship on the program, so a
vehicle does not own a waypoint list and the Rust core does not know about
vehicles or autopilot programs.

## Ownership

| Concern | Owner |
|---|---|
| Route identity, point placement, trigger radius, look, and subject relationship | Composed USD |
| Active route plan, sequencing, enable/disable policy, mission reactions | Rhai program |
| Generated waypoint marker and overlap sensor | Mounted native `SetRuntimeMarker` owner |
| Avian sensor transitions (`SENSOR_ENTER` / `SENSOR_EXIT`) | Generic physics/sensor runtime |
| Optional named geofence events (`enter:<zone>` / `exit:<zone>`) | Generic physics/sensor runtime from `TriggerZone` metadata |
| Steering math and named-port writes | Generic navigation/port mechanisms |
| Equations, actuator dynamics, and contact response | Modelica / Avian |
| Route ribbon presentation | Rhai route policy plus the generic `UpdateUsdCurveView` command and bounded surface-annotation preparation |

USD stays the authoring source; the live scene uses ECS entities for rendering,
sensors, and physics. The live plan uses existing admitted point entities and
adds keyed native markers only for additional points. Live move and delete
commands act on those native identities. For an explicit authored change,
projection is incremental: a move updates
the existing entity transform, a delete despawns that point subtree, and an add
projects only the new point's composed subtree. OpenUSD can include the route
scope as structural context in the sink notice, but an already-live ancestor is
left in place. This path does not reassemble the whole scene.

The standard reusable marker is
[`assets/markers/route_point.usda`](../../assets/markers/route_point.usda).
It contains a visual-only dome and a separate invisible overlap sensor. The
asset uses standard USD geometry/material properties plus the registered
project schemas needed for a trigger zone and billboard presentation. Its
sensor emits generic transitions whether or not it has a zone label. A
non-empty `lunco:triggerZone` adds named geofence events for route policy. It is
a route annotation, not a vessel component.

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

The program reads its own composed USD parent, enumerates point children in
authored order, resolves their poses, and reads `inputs:subject`. It does not
copy coordinates into Rust or into the subject. Multiple paths are ordinary
siblings, for example `/Traverse/RouteNorth/Program` and
`/Traverse/RouteSouth/Program`, or distinct scopes composed from separate
route-plan files. The subject binds every executable with the plain USD
`programs` relationship:

```usda
rel programs = [
    </Traverse/RouteNorth/Program>,
    </Traverse/RouteSouth/Program>
]
```

The program browser selects one canonical program path at a time. That
selection is transient session state, not a scene fact and not a `/Route`
convention; Alt-click, F, and route presentation resolve against it. With one
bound program the tool can use the relationship directly. With several, it
refuses to guess and requires explicit selection. A program emits the generic
typed `program.ready` event after its `on_start` hook has completed. Runtime
controls that send a one-shot gesture or semantic edge after a source switch
wait for that event instead of using a fixed delay or racing the hot-reload
boundary.

Route authoring does not require possession of the route subject. When the
selected prim is a route point, the editor resolves its enclosing route scope
and uses that program's `inputs:subject` binding only to identify the rover;
the selected waypoint is never mistaken for the rover. If several routes are
available, select the intended route program or subject before editing.
Delete accepts a selected route point when the command has no pointer target;
when pointer paths are present, they remain authoritative.

The route program binds its document and paths on the matching
`usd.document.projected` event. Its first binding processes the route snapshot
even when that projection reports no changed prim paths; this is the event that
makes the composed route identity authoritative. A host with curve presentation
refreshes the disposable ribbon at that boundary. Later projection
events refresh the route only when relevant prim paths change. `on_start`
performs occupancy and control setup, then emits `program.ready`; the route task
stays idle until its document binding is available.

When a route plan is stored separately, keep the route scope and its points in
that file and reference or payload the scope into the scene; do not duplicate
points in the scene and the plan. The scene owns subject placement and its
`programs` binding, while the route-plan file owns route topology. A
document-backed authoring action uses the composed canonical path and the
existing USD journal boundary. The route program owns live edits at the
simulation boundary and publishes its acknowledged plan through the scripting
snapshot interface. `waypoint_editor::live_route_snapshot(doc, route)` reads
that plan. `route_positions(doc, route)` reads the composed definition. A
live-route reset restores the current authored definition, discards additional
markers, and stops the active route; editing the definition also resets an
active live plan with a visible notice.

The route tool derives a ribbon from the active plan's ordered points, seeded
from authored waypoint children. The tool first checks
`command_available("SetSceneViewObject")`. Headless hosts run navigation and
sensors without allocating presentation objects. On desktop and offscreen
hosts, two points are sufficient to create a keyed ECS curve beneath the
mounted route. The stable identity derives from that owner and the key
`route.ribbon`. Look it up with `waypoint_editor::ribbon_entity(doc, route)`
or inspect its pointer policy with `InspectSceneViewObject`. The same
entity supplies the material, picking target and terrain annotation. Fewer
than two points hide the existing curve so subsequent edits reuse its identity.
Opening the route, changing its colour and advancing its program preserve the
document generation on every host.

`UpdateUsdCurveView` captures ordered f64
parent-local route points and resolves them into the owning terrain's local
plane. The terrain annotation owner builds a bounded spatial index off-thread;
its production and diagnostic fragments paint the route on their own surface,
including CDLOD morphs and stitched seams. Camera movement and elevation edits
require no route resampling. The separate curve mesh is hidden, while a
foreground terrain hit resolves its annotation identity for authored click
policy. Scenes without declared terrain render the authored 3D curve directly.
The public inspection distinguishes displayed terrain bindings from publication
of the current requested revision. Snapshot replacements keep the displayed
texture until the replacement commits. Missing coverage, unsupported shaders
and exceeded work/precision bounds are terminal presentation errors, independent
of navigation. Removing
the curve entity removes its annotation; source revisions fence background
results. Updating points on an admitted curve preserves the document generation and waypoint topology.
See [USD-driven visuals](50-usd-driven-visuals.md) for the rendering ABI and gate.

The route-following program owns live ribbon refreshes. The waypoint editor
sends a live route request by default; the route actor applies a validated
native operation and publishes one updated plan for both guidance and ribbon.
An explicit authoring action commits only its document operation. `usd.document.projected` is emitted once the
document generation has reached the live stage and every active referenced
subtree from that edit has a live instance projection. The event carries the
union of the reconciled stage paths, so the route policy refreshes from the
settled route topology once. Each live instance projection retains its prepared
source asset handle; later points that reference the same marker reuse the
already-composed asset plan instead of starting another asset load.

Route points remain ordinary selectable USD prims after authoring. The standard
scene gizmo persists translation/rotation through the generic runtime-layer
authoring commands, including local overrides for referenced children. The
standard Delete command removes a runtime-only point and deactivates a
base-authored or referenced point in the runtime layer; it never tries to
remove a spec from a layer that does not own it. Durable changes are journaled
and feed the live ribbon presentation owner. Authored moves, adds, deletes and external document edits refresh through the
route-follow program after the complete projected change event. Live changes
use the same curve owner on the acknowledged route-plan change and do not wait
for document projection. Marker colors synchronize when the visited set or
an authored color changes; progress-only updates do not resubmit ribbon geometry.
Color and topology keys are separate, so recoloring does not retarget guidance.
Runtime-layer snapshots
are serialized and written asynchronously, with newer revisions coalesced
while a write is in flight; no whole-scene serialization or file I/O runs in
the pointer handler. Derived surface annotations are not serialized as document point3f opinions.
For a point below a reference, payload, or selected variant, the canonical
composed path is the edit identity: the stronger local layer authors an `over`
and the transform opinion there, and undo/redo removes or restores only that
local opinion.
The document layer is authoritative during the short interval before the
canonical projection contains a newly authored point. Move and delete resolve
that local target immediately, while a point-name or composed-stage read that
is not synchronized reports a retryable authoring error rather than guessing
or silently reusing an existing path. Once mounted, `QueryUsdPrim` reads the
current canonical stage even at generation zero, so it observes inactive
referenced points at their current composed paths. A document-scoped query can observe an exact generation after it has
reached the mounted stage, even while the ECS projection cursor is catching up;
operations still pending at the stage boundary remain retryable. Synchronous
document preflight composes base, runtime, and view at their actual USD layer
strengths against the loaded dependency closure. It sees children from the
selected variant when validating a move or route `primOrder` edit, including for
document-scoped queries before the canonical live stage mounts by using the
loaded stage recipe. Once the live entity exists, the same canonical path is
used for selection and menu dispatch.

## Progression

Route control and selection identify points through the admitted composed
stage's `lunco:triggerZone` attribute. References and selected variants are
resolved by `QueryUsdPrim`; a missing trigger excludes that child from route
topology. Document edit validation remains owned by the document tools.

Every Avian sensor transition emits `SENSOR_ENTER` or `SENSOR_EXIT`, with the
sensor GID in `TelemetryEvent.source` and the moving body's GID in the event
value. The events are occupancy edges of that identity: a body whose child
colliders are unregistered enters once, when its first collider touches the
sensor, and exits once, when its last collider leaves. Avian's contact graph is
the occupancy owner, so `SensorOccupants` and the events agree. This
identity-based event does not require a `TriggerZone` label. A
non-empty label additionally emits `enter:<zone>` or `exit:<zone>` for authored
geofence policies that use names. The route program matches named events for authored zones and uses the exact
sensor identity for a generated native waypoint. An enter event is accepted
when its payload is the current subject or a registered descendant collider in
that subject's generic parent chain, and the sensor belongs to the next
unvisited point in active route order. An out-of-order enter does not
change visit state or advance the route; the point must be entered again after
its predecessors. At startup, only the first unvisited point can be marked from
`SensorOccupants`, because a simultaneous occupancy snapshot does not establish
arrival order. An accepted visit changes that point's reusable marker to its
visited colour through `SetSceneView`, emits the authored
route-level `route_point_reached` event for mission policy, and advances the
local cursor. Physics reports sensor events; Rhai maps those facts to route
progression.

Route progress is keyed by canonical USD point path and survives disabling and
re-enabling the program. Initial scenario admission waits for all scene
readiness holds because the route program references a separate subject through
`inputs:subject`. Avian's `SensorOccupants` query reads current touching moving
bodies by stable sensor id. At `on_start`, the route checks the next unvisited
point and marks it visited if occupied before autopilot is enabled. Later
`enter:<zone>` events mark only the next unvisited point while the program is
disabled and advance the active cursor when enabled. Each start resumes at the
first unvisited point from the ordered visits, including a contact established
before the script started.
The transient marker state follows those route visits; no visit is authored to
the USD asset.

The route task remains live while the scene is running. Editing point placement,
point order, or the subject relationship is observed through the normal USD
projection path. Those edits update route facts and presentation only; they do
not re-project or recreate the live route owner, subject, physics, Modelica
state, or possession. The program's `this.enabled`, cursor, and current point
are runtime state in the Rhai scenario instance. The authored
`inputs:enabled` value is only the initial scene policy and is never written
back when the operator presses F. If a point edit briefly leaves a target
unprojected, the task waits for the generic projection to settle; it does not
persist runtime state into USD or emit a false stop.
The program retains the last resolved subject entity while a structural USD
edit briefly reprojects its relationship, so a one-shot control edge or
safe-stop action cannot be lost to an unrelated point edit.

## Interaction

For unarmed route editing and ordinary selection, the viewport adapter builds
one typed context and dispatches it to the `scene_interaction` Rhai policy.
That policy gives route editing first refusal, then routes an eligible primary
gesture to the generic selection command. Physical pointer chords are resolved
by the persisted shared `input_bindings.pointer_bindings` settings, which
publish open-ended semantic names in `context.pointer_intents`; authored
policies never hardcode Alt, mouse buttons, or modifier combinations. Rust
resolves the canonical document, prim paths, screen position, raw diagnostic
metadata, semantic intents, and coordinates; it does not decide that a click
means “waypoint”. `world_position` is a typed `point3` map in the
`active_physics` frame; `render_position` is a separate floating-origin point
for presentation diagnostics only. `pointer_point(context)` is the standard
Rhai entry point and returns an explicit error when the active frame is
unavailable. The popup host renders authored menu items and dispatches their
typed tool hooks.

This router is not yet a global gesture manager. Spawn, terrain, attachment,
possession, camera, and gizmo paths still have engine-owned input consumers.
Their active modes must remain mutually exclusive, and headful OS input must
prove which owner received the physical gesture. The windowed production gate
injects typed Bevy events and does not prove OS or compositor delivery. The
target contract is one
captured gesture with one owner, selected by typed Rhai policy and applied by
generic Rust mechanisms; a tool-specific observer must not race selection or
another armed tool.

The USD `LunCoPointerInteractionAPI` is enforced by the generic viewport
adapter per mouse button before Bevy computes ordered hits. This preserves a
primary pass-through marker while making the same visible marker the secondary
context target. Route editing resolves only canonical paths in those hit facts;
screen distance is never used to guess which waypoint was clicked. The adapter
translates authored hit behavior into Bevy's backend contract; it does not
choose a route action or tool owner.

Pass-through hits can still emit their own Bevy pointer event, while the
`Pickable` hit map also includes lower hits. The shared dispatcher stops the
pass-through event's ancestor propagation and returns before click and hover
de-duplication, so the independently emitted lower blocking or context event
can own the gesture or terrain position. The runtime drag root and mesh both ignore picking, so their visual overlap cannot consume
waypoint selection, context clicks, or move-preview terrain samples.

Route-edit hooks run in the bounded UI interaction queue, so each hook keeps
its USD reads bounded: one route-child query is followed by one `QueryUsdPrims`
snapshot for route-point identity, placement, child-program schemas, and subject
relationships. That snapshot validates the route used by the atomic edit, so
the handler does not reopen the child list for a second route-scope check.
Route-scope discovery also batches child schema and subject-relationship reads
instead of querying each child separately. Every calling scenario declares
`QueryUsdPrims` in its `query_reads`. When a live entity is needed, route policy
uses `find_path_in_document(doc_id, path)`; an authored path is unique only
inside its owning composed stage, so a path-only lookup can target an identically
named prim in another open document. Durable edits remain one atomic
`ApplyUsdOps` group. The UI interaction queue submits point edits to the live
mesh owner directly; projected route changes cover external edits and
undo/redo. No route ribbon attributes are authored on an edit.

For `MoveEntity` with `intent: "Persistent"`, the scene command resolves the USD document from
the moved entity's `UsdPrimPath.stage_handle`. The active editor tab may belong
to another open document that composes the same prim path; using that tab as the
write destination would move the wrong route opinion while the live command
targets the correct entity.

A text-only or preparing USD document has no projected selection surface. Live
viewport selection remains active until a focused preview mounts its stage.
The `Move route point` context-menu action selects the point and arms placement
for the next ordinary primary scene hit. While its transient preview exists,
the route tool subscribes that document to the generic pointer-move hook with
the route path as its identity and in a typed string context. Ordinary clicks
receive this subscription in `active_pointer_move`; only that owner may resolve
the preview target and commit placement. Idle primary clicks perform no route
queries, while explicit add-point gestures may discover a subject's route and
context gestures resolve the hit's route ancestry. It clears the
subscription with that identity when placement or cancellation ends the
preview; stale cleanup cannot remove a newer interaction. Document close, Twin
close, and scene teardown also retire subscriptions. Only one tool/hook can
own pointer movement in a document at a time, and conflicting registrations
fail at the adapter. The selected point path remains its identity; the editor
writes a `SetTranslate` opinion to `@runtime@` and leaves the route program and
live subject intact. For active interactions, pointer movement is coalesced per
pointer and picking frame, retaining the newest raw
hit from scene Move or Enter events before resolving its document, coordinates,
or terrain position. A fallback terrain raycast runs only after coalescing, at
most once per pointer per picking frame; direct analytic surface hits avoid
that fallback. When there are no subscriptions, the adapter discards movement
samples before resolving scene identity. If another document is subscribed, a
lightweight document lookup precedes the drop. Both cases discard unmatched
samples before coordinate, terrain, or Rhai resolution, so camera rotation and
avatar movement do not cause route-tool work. The resolved sample then enters
the bounded typed UI-hook queue. Enter supplies the first scene sample when a
cursor leaves a menu and retires the chrome hit from the prior picking frame.
Scene pointer consumers use the picked hit to distinguish scene input from
chrome; they do not gate that hit
with the later-published `EguiFocus` snapshot. Rhai opens a keyed mesh preview with
`SetSceneViewObject`. The preview retains the selected waypoint as its
subject and shares the projected dome mesh and local transform. The command
stays pending while the window still builds the waypoint or its dome. The
`route.drag` key scopes the operation to its mounted route. Hover sends
`SetSceneViewObjectPosition` with the stable preview identity and the
active-frame pointer position. The owner resolves parent coordinates and
updates the live render transform. Cancel retires the preview. Placement
resolves the subject directly from `InspectSceneViewObject` and commits its
position through `MoveEntity` with `intent: "Persistent"`. Selecting a
point alone leaves the drag inactive.

The route ribbon view is prepared asynchronously from a coalesced point
snapshot. Hover changes to the move ghost update only its live transform; they
do not sample terrain, author a USD operation, or wait for a projection. The
ribbon follows a committed route change after its current surface image is published.

The point context menu labels insertion by its placement: interior actions name
the neighboring points and midpoint, while endpoint actions name the point and
the fixed five-meter extension. Each inserts a new ordinary marker and authors
USD `primOrder` from the same settled list of active composed route points in
the runtime operation group, excluding inactive referenced points; new point
names also reserve authored-but-inactive children, so insertion cannot reuse a
path whose inactive opinion would keep the new point out of the composed route.
Existing point paths and route-progress identities do not change. Interior
insertions use the adjacent-point midpoint. Endpoint insertions extend five
meters outward along the neighboring segment's direction. A single-point route
has no direction to infer, so the menu does not offer these actions yet.
Right-clicking the ribbon offers `Add live point at cursor` and `Author point at cursor`; the live
curve supplies its view key, route owner and secondary context policy,
and the action uses the ribbon hit's world position, snapping its height to
terrain when the terrain query has a support point.

Rhai owns the gesture's meaning and returns typed semantic actions. Rust owns
pointer sampling, ordered hit testing, capture, continuous gizmo handle math,
and generic action application. In particular, a gizmo drag can be exposed to
Rhai as a typed lifecycle/policy decision, but its high-frequency ray tests,
transform math, and journaled commit remain engine mechanisms. The current
gizmo path is not yet routed through the global owner/capture policy, so the
route-specific gate proves route editing but not global viewport arbitration.

The `route.context` semantic intent opens the authored waypoint menu only when
the hit prim's registered `LunCoPointerInteractionAPI` marks that button as
`context`. The popup host registers its foreground egui bounds as chrome in
`ScenePickGate`, so menu rows own clicks that overlap transform handles. Only
the explicit “Select route point” action selects the point; “Move point” also
selects its target and arms ghost placement. The native `route.drag` view owns the stable subject identity until placement
or cancellation, independent of later editor or scene selection changes. The
pointer subscription also retains the point key and explicit edit intent. Hover contexts are scoped to
the document of the scene hit and include selection/control paths only when
they belong to that document. Route-bearing hit paths take precedence over a
stale rover selection when opening a context menu. The menu carries the
document, route, and canonical point in its action context, so its callbacks do
not rediscover identity from a later viewport hit.

Picking may target an entity below the USD prim that owns the hit, including a
terrain LOD or collider child. Hover dispatch resolves the nearest ancestor with
`UsdPrimPath` before choosing the document and scene root, matching click
dispatch. Bevy emits click observers for each entity in its previous hover map,
whose entity iteration order is unspecified. The scene router resolves one hit
from that same event source by depth and the authored policy for the actual
button before dispatch. Pass-through markers therefore expose the terrain for
primary placement, while a secondary context hit on the marker wins even if
terrain also appears in the hit set. Requiring a USD path directly on the
picked child silently drops that sample; click telemetry cannot establish that
the separate hover path succeeded.
The windowed `route_interaction` production gate
verifies possessed right-click, selection without accidental move arming,
explicit Move selection in the focused editor owner, live ghost motion from a
coalesced injected cursor trace,
unchanged document generation during preview, terrain placement, and deletion.
It waits for the possession camera's waypoint projection to settle before each
scene gesture, so coordinates match the rendered marker.
The `route_lifecycle` gate covers route selection precedence, insertion order,
and ribbon context policy, including placement from the subject retained by the live preview.

Pointer and menu tool hooks use the bounded UI queue, which runs after Bevy
picking in `PreUpdate` and before fixed simulation. General `RunRhai` requests
stay in the separate `Repl` queue, so unrelated script work cannot delay route
input policy. Arming allocates the mesh preview once. Each coalesced
pointer sample updates its transform on the interaction clock. Placement applies one live waypoint move by default. An explicitly armed
Author move commits one canonical `@runtime@` move. The `route_interaction` gate uses the Rhai behavior
tree vocabulary (`seq`, `once`, `wait_until`, and `step`) to send injected
window input across task ticks and verify that preview motion leaves document
generation unchanged. Its `InjectWindowInput` events exercise Bevy picking but
do not verify OS, compositor, or winit delivery.

In the editor, the runtime edit panel identifies `@runtime@` as the target for
authored route points, persistent spawns, and persistent gizmo edits. Simulation
Alt-click appends a native waypoint. Right-click **Move live point**, **Delete
live point**, and **Live** insertion or color actions alter the active plan.
**Reset live route to authored plan** discards these changes. Select **Author**
for a document edit, or switch to the Editor perspective. For authored tool
calls pass `edit_intent: "Persistent"`; omitted intent is live. Its Twin setting tells the user
whether those authored edits persist across sessions or remain session-only.
The `route_runtime_persistence` production Rhai scene gate uses the existing
Rhai task tree (`seq`, named `once`/`wait_until` callbacks, and `check`/`sel`
branches), with a reactive state guard and a bounded fixed-step watchdog. It
checks runtime-waypoint creation and restoration; `route_authoring_history`
separately exercises public undo/redo for route-point movement and deletion.
The API persistence gate opens a manifest-backed test Twin twice: the first
run adds the route point and waits for the sidecar write, and the second asserts
the point and trigger override were restored before the initial scene
projection. Both persistence runs verify the source scene file is unchanged.
While route autopilot is enabled, releasing rover possession ends only the human
control link: the route remains active and continues publishing guidance. The
rover status view follows the avatar's `ControlLink`, so it reports free flight
after release and driving again after possession.

A pressed or pulsed non-`Action` `intent.edge` from the currently possessed
route subject is a manual override: `route_follow` disables guidance, clears any
pending start, and safe-stops its guidance ports. Input from the free avatar or
another unpossessed control surface leaves the route alone. The shared
controller continues applying the operator's bound port frame on subsequent
input ticks. `Action` remains the explicit route toggle; these rules use
semantic intents and apply to any authored subject profile.

## Presentation

The marker's dome is translucent, unlit, and shadowless. Without a color override,
unvisited points are green and completed points are gray. Author one constant
`color3f[] primvars:displayColor` on the route scope to color its line and points.
A direct point root can override the route color. This changes the marker without scheduling a new ribbon geometry revision. Completed colored points dim
to 35 percent brightness while retaining their hue. The route and point roots own their
persistent palette choices. The route program applies the dome colour
through `SetSceneView` and the curve's emissive colour through
`SetSceneViewObject`. The terrain annotation snapshots the same appearance
as the ordinary ribbon mesh. A visit changes the marker's private render material and preserves the
USD generation.

Right-click a route line or marker and choose **Route color…**; marker menus also
provide **Point color…**. Live palette edits stay in the plan; explicitly authored palette edits use the `@runtime@` journal,
undo/redo, and Twin runtime persistence. **Use route color** clears a point's
local override; **Default color** clears the route override. Arbitrary linear RGB
values in [0, 1] are supported through the pure
`waypoint_editor::color_plan(edit_target, path, color)` planner, applied with
`assembly_edit::batch`; pass `()` to remove the selected-layer opinion. Malformed
colors are reported rather than replaced silently. Existing default routes need
no migration. Standard display-color updates refresh material intent in place,
preserving live sensors, bodies, and programs. The windowed `route_lifecycle`
gate exercises color projection, point inheritance, progress, reset and undo/redo. The unlit
surface bypasses light, normal, and shadow processing, and emits no light. Its
trigger is invisible and has its own authored radius. Billboard text and placement are
read by the generic billboard renderer. The ribbon is a separate, lightweight
world-space annotation. Its stable `BasisCurves` identity uses standard
`wrap = "nonperiodic"` topology, so only adjacent ordered points connect; the
last point never connects back to the first. The surface-annotation contract
above paints those original segments on terrain fragments without extra route
points. Width is measured in the terrain-local horizontal plane.

The visual contract is covered by
[`assets/scenes/tests/waypoint_visual.usda`](../../assets/scenes/tests/waypoint_visual.usda)
and its Rhai observer; DEM surface publication, a five-kilometre presentation
path and missing-coverage rejection are covered by `route_surface_annotation.rhai`
attached to an existing route. Its supplied terrain must cover a 40 m circle
around the first waypoint and a connector 300 m away along positive X/Z.
Real Avian trigger arrival and route resume are covered
by [`route_progress.usda`](../../assets/scenes/tests/route_progress.usda); the
windowed pointer/menu path is covered by
[`route_interaction.usda`](../../assets/scenes/tests/editor/route_interaction/route_interaction.usda).
The scene-attached `live_route_plan.rhai` acceptance observes live additions,
native and authored point movement, deletion, color-only updates and reset
against unchanged USD generation. The manifest-backed authored runtime-layer
write and restore path is covered by
[`route_runtime_persistence.usda`](../../assets/scenes/tests/route_runtime_persistence.usda)
and `scripts/api/test_route_runtime_persistence.py`.
The remaining route/task behavior contract is covered by authored scene
scenarios, including
[`scripting_task_contract.rhai`](../../assets/scenarios/tests/scripting_task_contract.rhai).
Rust tests retain only generic USD projection, sensor, and task-shape
mechanisms that the production scene surface cannot isolate more directly.

## Authoring rules

- Use composed USD queries for runtime scene facts and authored-layer reads only
  for document/edit questions.
- Use exact composed `SdfPath` identity and an authored relationship for the
  subject; do not resolve by display name or query order.
- Bind every executable to its subject through `rel programs`; do not invent a
  root-level `/Route`, vehicle-name lookup, or Rust route registry.
- For more than one program, select the program prim in the generic scene
  selection/program-browser surface before editing or starting it. Selection
  is transient; program and point changes are the journaled authored facts.
- Prefer a separate route-plan USD asset when the route is reusable, imported,
  or edited independently from the physical scene. Compose it into the Twin
  rather than copying its points into every scene.
- Keep route and mission policy in `.rhai`; keep continuous control laws in
  Modelica or the generic navigation mechanism.
- Add a production Rhai scene test for an observable route/policy contract. Do
  not add a Rust fixture that recreates a route, a vehicle, or a mission tree.
- Keep nested-collider event coverage in the production route path: the
  `route_nested_collider` fixture proves that a generic sensor may report a
  child collider while the route subject remains the owning rigid body.
- Keep the marker asset reusable. A new route type needs a composition or
  generic schema extension only when existing USD facts cannot express it.
