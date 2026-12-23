---
name: debug-ui-interactions
description: >
  Reproduce and verify LunCoSim desktop UI workflows as a user would perform
  them, including native key chords, pointer picking, scene selection, HUI
  actions, route editing, and camera controls. Use this for headful UI bugs;
  use test-via-api for headless or command-only verification.
---

# Debug native UI interactions

## Read first

Read [`skills/test-via-api/SKILL.md`](../test-via-api/SKILL.md) for the
production-runtime lifecycle and
[`docs/architecture/rhai-integration.md`](../../docs/architecture/rhai-integration.md)
for the typed input boundary. Use
[`skills/coordinate-frames/SKILL.md`](../coordinate-frames/SKILL.md) when a
screen hit, world position, camera frame, terrain point, or BigSpace grid is
part of the failure.

## Use the real application input path

For a Twin-specific keymap, declare `input_bindings = "<file>.json"` in the
`twin.toml` [documents] table; the file has `kind: "lunco.input-bindings.v1"`
and semantic bindings/chords or `command_bindings`. Settings → Keybindings edits
the global map through typed setters, and its controls are pressed and typed in
with the runtime UI test commands on surface `input_keybindings`. A Twin chord displaces conflicting global
chords only in the effective map; inspect `InspectInputBindings` and Recent Events
for the winning and displaced identities. Command shortcuts use reflected command
dispatch, including terminal rejection reporting.
Normal Twin loading discovers it. `InputBindingsSettings` retains user
preferences; all input consumers and `input_binding(...)` read the composed
`ActiveInputBindings`. The window owns rebinding; the simulation's scripts see it
a few updates after the command succeeds, so wait for the new label. Omitted entries inherit; explicit empty lists unbind.
Verify a fresh direct `OpenTwin` without launcher configuration, actual actuator
response and release, then replacement/restoration of user bindings. Scene
profiles must never be copied into the global settings file.

Launch timed synthetic gestures with `--no-throttle` when the owned window may
be unfocused. Power-save frame pacing can stretch a press/release beyond the
native click-duration limit. For an ordinary click after layout settles, use
`input_click`: its native press/release transitions share one input phase, so
slow frames cannot turn the click into a long hold. Use separate phases for
drags and held-gesture assertions; measure their wall duration when a click is
expected. `InjectWindowInput` exposes the individual transitions directly.

For Time-menu throughput after selection, follow
[`inspect-simulation`](../inspect-simulation/SKILL.md): its ordinary-pacing gate
measures completed simulation time without a forced frame cadence or API wake-ups.

After publishing or switching a surface, capture its rendered layout before
injecting pointer input. A command acknowledgement precedes widget layout and
does not establish a hit target.

For shared resource-window layout, run
`scripts/api/test_resource_preview_layout.py` with `LUNCOSIM_BIN`, an explicit
free `LUNCOSIM_API_PORT`, and a fresh `LUNCOSIM_PREVIEW_TEST_OUTPUT` directory.
Supply `--uri-point X Y` and `--text-point X Y` measured from a current capture,
converting screenshot physical pixels to logical window coordinates with the
window's scale factor. The driver records these points and disables throttling
for its timed gestures. Do not infer widget positions from screenshot dimensions.
Repeat with `--compact` for the 960x540 production window profile. Inspect all
captures: the four colored image corners, title/close controls, long URI hover
text/copy action, text-size notice and image-after-text transition must remain reachable
inside the window. The capture driver's exit status verifies lifecycle and
render-log health; it is not an automatic layout verdict. Browser HTTP byte
allocation remains a separate TODO in the asset-resolution review.

Build or resolve the production binary as `LUNCOSIM_BIN`, launch exactly one
windowed `luncosim` process with an explicit free API port, and wait for
`/api/ready` before injecting input. The `InjectWindowInput` command and
`prelude/input.rhai` helpers enqueue typed Bevy window events and exercise the
application event path after event creation. They bypass the OS device,
compositor, and winit event-delivery path, so they cannot verify that a physical
mouse reaches the app. egui, HUI, picking, focus, input bindings, and authored
Rhai tools process the injected Bevy events. The runtime UI adapter mirrors
cursor events during Bevy UI focus and restores native Window state before
winit synchronization. Injection does not warp the OS pointer.
Bevy Picking's `PointerLocation` is the shared application
cursor state; cursor-driven consumers such as the transform gizmo read it
through `PrimaryMousePointer` in `lunco-interaction-core`.

Editor gesture fixtures activate the `editor` perspective after the scene is
admitted, including when its document preview already exists. A restored
perspective is not evidence that the preview image is displayed.

Authored pointer automation uses `// @timing presentation`, so each gesture
phase occupies a host frame even when one frame admits several simulation
ticks. Use `execution_context().delta_seconds` for its timeouts.

For held-key regressions, inject one `Pressed` event, advance multiple host
frames and fixed ticks, then inject one `Released` event. Do not keep a key alive
with repeat presses. `LunCoControlPlugin` orders the shared input reset before
unification; release and native focus loss still end the physical hold. Capture
semantic edges and actuator response across pause/resume and rate changes.

Check authored avatars while simulation transport is paused as well as playing.
Their `LocalEmbodiment` role keeps camera input on the interaction clock even
when USD supplies a stable entity identity. A possessed vehicle must still obey
simulation pause. Verify movement, release, and the unchanged simulation clock.
For a possession-return report, capture the free avatar’s grid pose and heading
before the first pick. Switch directly to a second subject, release, and compare
the restored pose and navigation behavior. Then possess again, enter orbit,
request an orbital return, and release while `CameraPoseLock` is active.
Check that the old spring arm stays detached and that the restored position,
forward and up vectors match after the transition would have finished. On the open
Crater Cup demo, run `lunco://scenarios/tests/crater_cup_camera.rhai` with
`RunScenarioAsset` owned by the active Twin. Its windowed verdict is `CRATER CAMERA`.
Run `lunco://scenarios/tests/crater_cup_vehicle_controls.rhai` with the same
Twin owner to check PadCam handoffs after an upward avatar look, physical
steering, and return to the saved avatar pose. Its windowed verdict is
`CRATER CUP VEHICLE CONTROLS`.
`lunco://scenarios/tests/crater_cup_mast_keys.rhai` checks that the auxiliary
keys still pan and tilt the possessed Scout's mast after a runtime UI button
press (`CRATER CUP MAST KEYS`): a pointer press focuses a button, and only
text-field or keyboard-navigated focus captures vehicle keys.
`lunco://scenarios/tests/crater_cup_scout_view.rhai` checks V and Shift+V
camera cycling and that the mast camera view presents every tick once
(`CRATER CUP SCOUT VIEW`). It judges smoothness only while the simulation
keeps real time; a simulation that falls behind fails its own check, so run it
on an otherwise idle machine.
For a transient pink flash, record continuous desktop frames through quick
camera turns, translation and camera switches. The Crater Cup haul lanes
make the color change visible when their tire marks enter the frame.

For a modifier gesture, use separate event phases and allow a frame between
them when the result matters:

```rhai
input_key_press("AltLeft");
input_pointer_move(x, y);
input_pointer_press("primary", x, y);
input_pointer_release("primary", x, y);
input_key_release("AltLeft");
```

Use `KeyF` for the default action binding only after checking the active
`input_bindings` setting; authored tests should use the semantic binding or
`input_binding(...)` rather than assuming a physical key. Use a secondary
pointer event for context menus. Do not combine press and release events in
one same-frame script step when testing focus, modifier state, or picking.
Simulation ticks are not rendered frames: pace each phase with the prelude
behavior `next_input_frame()`, which waits for a new `engine-health`
`engine_revision` (declare `ReadExposures` in `query_reads`). Commands are
admitted before paint, so a press, move and release each need their own frame.
A drag owner cancels an in-flight gesture while the window is unfocused, as a
real first click focuses the window; send `input_focus(true)` before the press.
After the menu has been painted, query `InspectSceneContextMenu`, find the
visible action by its label, and inject the click at its reported `center`.
Each item also reports its tool and hook. The center is absent until painted.

A route-point secondary click opens its route context menu without changing
scene selection. Selecting a point is separate from the `Move route point`
action: select enables the generic gizmo, while Move selects its explicit point
and arms click-to-place with a disposable ghost. That selected point remains the
move target until placement or cancellation. Hover alone must not arm movement.
The context gesture itself must not enable the transform gizmo. Ordinary clicks
carry `active_pointer_move { interaction_id, tool, hook, context }` only for
an interaction registered in their document. Placement consumes that context;
an idle click must not discover armed tools or routes by traversing USD. The hover
dispatcher scopes movement from the hit prim's document and carries the
same-document selected/control paths as route context. The hit prim's registered
`LunCoPointerInteractionAPI` must authorize that button as `context`; the generic
viewport adapter applies its per-button blocking behavior before the ordered-hit
pass, and route policy uses canonical hit paths rather than screen proximity.
Picking can target a child collider or terrain LOD entity without `UsdPrimPath`;
resolve the nearest ancestor prim before determining its document, as click
routing does.
The popup host registers the foreground menu rectangle with
`ScenePickGate` as chrome, even when that rectangle lies inside the 3D viewport;
menu clicks must not also start a gizmo drag. A semantic chord alone does not
create a menu. Unarmed route-edit
and selection clicks go through one `scene_interaction` Rhai policy; simulation
possession accepts only an exclusive `selection.replace` intent. Spawn, terrain,
attachment, and camera consumers are not yet under one captured gesture
manager. The editor gizmo has a local captured lifecycle: a same-frame handle
hit owns primary input through release or cancellation and suppresses preview
pan for that gesture. A route fixture passing does not prove global viewport
arbitration.

An authored pass-through hit can still emit its own Bevy pointer event. The
shared scene dispatcher must stop that hit's ancestor propagation before
de-duplicating the gesture, so a lower blocking or context target can receive
it. Disposable scene previews that overlap interactive geometry must author
pass-through behavior for the buttons they should not consume.

The workbench egui host captures chrome using window coordinates. Inspect the
scene camera's pointer ray for world-space hits.

The retained Bevy UI backend shares the window target with scene picking. The
Workbench's UI camera sorts above the scene, so unmarked Bevy UI nodes would
block scene hits even when they are decorative. `RuntimeUiPlugin` requires UI
pick markers and marks only visible authored press controls and draggable
surface content as `Pickable`; keep that explicit target policy when adding UI
nodes. Native pointer routing and tool dispatch run in the application input
schedule before fixed simulation, so route context handling must not wait for a
physics tick. Scene-pointer observers use the picked hit and viewport-aware
chrome capture as the ownership decision. `EguiFocus` is published after
picking and can still describe the old cursor location during the first event
that leaves a menu; do not use that snapshot to reject a valid scene hit.

`RunRhaiTool` and `RunRhaiToolHook` callbacks use a bounded UI queue drained
after picking in `PreUpdate`, before fixed simulation. Keep authored pointer
and menu policy in those tool hooks rather than sending it through the general
REPL queue or a fixed-tick scenario. Heavy synchronous work in an input hook
would still occupy the application thread, so keep the hook bounded and move
preparation or I/O to its owning asynchronous boundary.
Persistent scene popups bind endpoints before publication and scope widget ids
to their popup root. On selection, detach only the selected `Invocation` lease
before despawning the popup; the shared queue owns its terminal cleanup. Use
`python3 scripts/api/test_guided_ui_callbacks.py --port PORT` to check a held
press across replacement, then a fresh click, dismissal, scene teardown and a
replacement Twin. Installed workbench menu endpoints belong to a provider root;
selection creates an owner-bound invocation child. Provider replacement revokes
the child before or after queue admission, while scene reset preserves the
installed endpoint for fresh input. Verify completed deferred stop verdicts as
well as input. Nested commands keep their caller's phase and capabilities;
physical queue placement cannot grant a new authoring context. Its Rhai library
supplies the assertions. The wrapper uses
`--no-throttle` with the default uncapped presentation and rejects gestures that exceed the click-duration
limit, so a stretched gesture cannot produce a false pass.
When a UI hook reads a collection of USD prims, request the member list once
and use `QueryUsdPrims` for their needed attributes, schemas, or relationships;
declare that provider in the caller's `query_reads`. Avoid per-member
`QueryUsdPrim` loops in input policy because every read occupies the same
application thread. Bind scenario queries with `source_entity_id`; pass `position:false` to metadata-only requests and reuse
leaf facts within the interaction, rather than preloading independent caches. Resolve a live USD entity with its owning document identity
when several documents can mount the same authored path. Generic `MoveEntity`
persistence resolves the write document from the moved entity's stage, not the
active editor tab.

A primary drag on the main 3D view becomes `scene_interaction::on_drag` once it
travels 6 logical px, and its release is not a click. Drive one with
`input_pointer_press`, two or more `input_pointer_move` steps and
`input_pointer_release`, each in its own input frame; hold a modifier key
around the whole gesture for Shift extend or Ctrl remove. In the simulation
perspective a plain click possesses or activates, so prove "a drag is not a
click" with a Shift gesture, as `assets/scenarios/tests/box_select.rhai` does.

Scene `PointerMove` and `PointerEnter` observers may collect raw hits, but
the viewport must dispatch movement only for a document with an active typed
`SetScenePointerMoveHook` subscription. Supply a caller-owned `interaction_id`
to both Set and Clear so stale cleanup cannot end a newer interaction.
Coalesce the newest raw hit per pointer and picking frame. With no active
subscriptions, drop samples before resolving scene identity; with subscriptions
on other documents, perform the lightweight document lookup and drop the hit
before coordinate conversion or terrain work. For an active interaction, a
fallback terrain raycast runs at most once per pointer per picking frame;
direct analytic surface hits do not need that fallback. Treat a terrain query
error as unresolved input, not a clear ray: hide stale placement previews,
reject the commit, and report the owning diagnostic. Queue one typed hook
after resolution with the subscription's scene-bound `ToolHookBinding`
lease, dispatched only while it is live. Refreshing context replaces that lease;
clear and teardown despawn it so later samples stop. Do not dispatch retained subscriptions by
tool name alone. New subscriptions reject during stop hooks and scene
transitions. Clear the subscription when the interaction ends; document
close, Twin close, and scene teardown own cleanup.
Enter provides the first sample after a scene hit replaces a popup's
previous-frame capture hit. Bevy can emit move events for both the pass-through
preview and lower hits. Before deduplication, skip the preview event and stop
its ancestor propagation; otherwise the preview can consume the cursor sample
intended for terrain beneath it. Keep the hook presentation-only: update the
live transform of the keyed presentation child through
`SetSceneViewObjectPosition`. The owner validates document ownership and
converts the active-frame position to the child's local frame. Arm, hover
and cancel leave the document generation unchanged. Route edits send the
accepted point snapshot to `UpdateUsdCurveView`, which coalesces requests
and prepares sparse terrain-local strokes.
The terrain shader paints them on its own fragments without changing USD generation.
For a DEM route, require `InspectUsdCurveView.projection = "terrain_surface"`,
a positive `surface_binding_count`, and exactly one segment per authored leg;
the separate mesh stays hidden. Right-click identity comes from a foreground
terrain hit against the published stroke. Use `route_surface_annotation.rhai`
through `RunScenarioAsset` for publication, long-path and missing-coverage evidence.
During pending route edits, require retained `displayed_surface_binding_count`
and `surface_texture`; current-revision bindings may still be pending.
Its positive fixture needs terrain covering a 40 m circle around the first
waypoint and a connector 300 m away along positive X/Z. Pass
its explicit `view_owner` scenario so the gate can isolate and restore that writer. The
next primary click moves the route point in the active live plan unless the
explicit Author move was armed. An Author move journals `@runtime@` and the
projected change updates the ribbon once. Both use the same native curve owner. The
`route_interaction` production gate verifies that Move selects and retains the
target, the live ghost follows a coalesced injected terrain cursor trace, and
document generation stays unchanged during preview. It observes application
frame boundaries and authoritative state through the Rhai behavior tree.
It does not verify OS, compositor, or winit input
delivery; actual headful input remains a separate check. Do not use
simulation-time sleeps or encode progression as numeric phase state.
The repeatable production gate is `assets/scenes/tests/editor/route_interaction/route_interaction.usda`,
run by `scripts/run_editor_scene_tests.sh`, which runs `EDITOR_JOBS` scenes at
once (default 3) and input-injecting or real-time scenes one at a time. Leave
the desktop focus on the test window while those run: losing focus cancels a
drag. The gate uses `InjectWindowInput` to send
typed Bevy window events through picking and verifies the mounted fixture,
waypoint hit, semantic context intent, unchanged pre-menu selection, live scene
selection in the focused editor owner, explicit Move menu action, ghost
placement, and deletion. Ordinary menu clicks use `input_click`; pointer
movement and layout are observed before each click. This gate does not exercise
physical OS mouse input.
Bevy emits one click observer per entity in its previous hover map, whose
iteration order is unspecified. The runtime scene router resolves from that
same event-source map by hit depth and the authored policy for the actual button
before recording one raw pointer observation. The scene-leased policy emits
at most one semantic activation for an unclaimed gesture; route and possession
claims are not Twin activation events. The runner waits for
`/api/ready` and requires the API `Exit` command and port release after every
verdict.

Runtime-authored route edits belong in Twin `@runtime@`. Run
`scripts/run_scene_tests.sh --exact route_runtime_persistence` to exercise a
manifest-backed Twin through two production API sessions: add a point, verify
the `.lunco/runtime` sidecar write, then reopen and require that the point is
present before the scene's initial projection. This test is separate from the
isolated editor fixture gate because the latter intentionally disables
runtime-overlay I/O.

Coordinates are logical primary-window pixels. Obtain them from a current
screenshot and record the window geometry used for the run. For an Editor USD
preview, read `InspectUsdViewport`'s measured `image_rect` and `scale_factor`
to derive coordinates from the exact image area; keep authored fixture geometry
and the screenshot in the test review. A coordinate is test input, not domain
state: never use it to infer a USD position or replace the canonical
BigSpace/frame conversion.

## Verify each observable boundary

For retained panels or duplicated loading cards, compare the scene and UI
cameras' complete Bevy main-texture key: target, texture usages, HDR format and
MSAA. The workbench synchronizes them after renderer binding and viewport
reconciliation. A load-preserving UI camera with a private texture retains old
cards even after the status bus is clear. Repair target sharing and verify raw
images after a real load; do not hide the status indicator or accept the bus
state alone as proof of clean pixels.

For menu availability during scene loading, run
`python3 scripts/api/test_twin_loading_replacement.py --port <free-port>`.
It opens File and selects the second recent Twin while a sandbox load is still
pending. The driver saves `target/twin-loading-menu.png` and
`target/twin-loading-replaced.png`; inspect them and the authored
`TWIN_LOADING_REPLACEMENT` verdict. Its logical pointer coordinates come from
the desktop screenshot; use `--file X Y`, `--recent X Y`, and
`--replacement X Y` for another UI scale. A load that finishes before the
replacement gesture fails the gate and is not cancellation evidence.

After a gesture, check the owning public surface instead of relying on the
absence of a notification:

- `InspectSelection` proves selection; `QueryUsdPrim` proves composed USD
  topology and authored relationships.
- `ScriptInspect` or a focused Rhai query proves program state and event
  delivery; `port(...)`, `owner_of(...)`, and `is_controlled(...)` prove the
  generic control boundary.
- `CaptureScreenshot` or an X11 window capture proves the visual result.
- For route workflows, assert the authored point count/revision, marker or live
  ribbon publication, `program_active`, and a nonzero guidance output after
  selecting the rover and pressing the action binding. Add, move, context-menu
  delete, and undo/redo are separate assertions over the same canonical USD
  document; do not treat a spawned ECS entity as persistence proof.

For repeatable acceptance, put the assertions in
`assets/scenarios/tests/*.rhai` and drive typed Bevy events from the scenario
with `RunScenarioAsset` in the already-running production session. Keep each
phase event-driven or bounded by a timeout, and emit one terminal authored
verdict. This is a headful interaction test, not a Rust test and not a direct
call to `waypoint_editor`.

## HUI boundary

Runtime HUI is the native HTML-like surface documented by
[`skills/runtime-ui/SKILL.md`](../runtime-ui/SKILL.md), not a browser DOM. Use
the generic typed action surface and Rhai-authored labels/options. Do not add
JavaScript, browser automation, or a Rust branch for a domain-specific button.
Runtime surfaces deliver authored `on_press` callbacks from native pointer-press
events through HUI's public function registry. Test both a same-frame click and
a held press: each must dispatch once. UI callbacks validate their owner and optional live scene target through the
UI tool queue independently of simulation readiness. Verify menus and document
controls while a scene is waiting for required data, and reject callbacks after
their exact provider, Twin or scene target retires.

Find, press and type into runtime controls by element id or label with
`InspectRuntimeUiNodes`, `PressRuntimeUiNode` and `TypeRuntimeUiNode`; they
send real pointer and key input at the control's centre and refuse a control
that is `not-found`, `ambiguous`, `hidden`, `disabled` or `unreachable`. The
inspection's `issues` list clipped text, overlapping controls and controls
outside the window. See [`test-via-api`](../test-via-api/SKILL.md#drive-runtime-ui-by-element-id-or-label).

## Modelica diagram source identity

When verifying diagrams that reuse a qualified class name, keep both documents
open. Select the canvas tab by document ID and verify that a component unique
to one revision appears only there. For semantic zoom, inspect the nested
instance path and source there as well. The graph, icons and nested previews
resolve through the selected document's current syntax.

## Display handling

Windowed sessions open as regular windows on the user's desktop. Use the
headless runner for checks that do not require a window. A tiling or
maximizing compositor ignores `SetWindowSize`; a test that needs an exact
window size can run on a non-rootless `Xwayland :<free display> -geometry
2600x1500` with `DISPLAY` set to it and `WAYLAND_DISPLAY`/`WAYLAND_SOCKET`
cleared. Stop that Xwayland process afterwards. For native presentation timing
on Linux, use the GPU-backed Wayland output in the
[performance driver](../../scripts/perf/README.md).

## Stop cleanly

Stop the session with the API `Exit`, then verify both the process and API port
are gone before replacing your own session. Agents may use separate ports; never
control another agent's session, use `pkill`, or
reuse a port owned by another agent. A screenshot, command acknowledgement, or
open TCP socket alone is not a completed UI test; hand off the exact runtime,
input sequence, queries, screenshots, verdict, and any remaining compositor
limit.

## Telemetry catalog updates

Trace `SignalDescriptorsChanged` from `lunco-signal` to the persistent index in
`lunco-viz/src/telemetry_browser.rs`. Samples, API owner association, and selection do not
prepare descriptors. Channel admission, metadata, activity, removal, and changed owner
label/path/parent facts enqueue affected identities. Rewriting unchanged facts must queue no
work; comparison includes facts already captured by an in-flight worker. Each async batch captures and commits
at most 64 descriptors; incoming changes must not restart unrelated work or hide the tree.
Selection only updates focus membership and the visible-row index; cache inputs include
selected entity identities and their current USD paths. The index is prepared after scene
admission while the browser is hidden; opening it must not rescan. Ancestor facts are retained only while
indexed channels depend on them. Scene teardown cancels
workers and clears the outgoing index with a newer presentation key.

Use `InspectTelemetryCatalog` through `ExecuteCommand` to compare `initial_scans`,
`prepared_channels`, pending work, and capture/worker/commit costs before and after changes.
The optional exact `signal` path returns descriptors for all owners. Run
`scripts/api/test_telemetry_catalog.py` with an existing scene, measured entity id, real numeric
source port, and free API port. It owns its windowed production session, measures the startup
index before opening the browser, and invokes the authored Rhai verdict, including the
missing-channel negative case; inspect its admission and settled
screenshots and confirm its session closes.

## Workbench editing and accessibility regression

Editor side tabs must render before any center tool or document is open.
Use `InspectWorkbench.rendered_panels`, not checked menu state or command
admission, to prove the requested panel is visible. Run the maintained
`test_workbench_perspectives.py` driver after shell routing changes; its Rhai
verdict includes empty-Editor Requirements/details and rejected panel admission.
Capture compact layouts after ResetWorkspaceLayout so manually opened audit
tools are not mistaken for defaults.

For Inspector appearance checks, exercise the same surface in the live scene
and its focused USD preview. Live material changes update the rendered surface
with a stable document generation. In the USD preview, change multiple inputs,
discard them, then apply another draft. Verify the selected layer and one
undoable transaction. A draft can only be applied to its originating preview and revision.

Behaviour Editor has separate Run draft and Apply running source to document
actions. File → Save writes the USD document. `InspectBehaviourEditor` exposes
selected document, retained draft count, source, dirty/pending state and admission
errors. Its `applying` field stays true until the USD owner completes the Apply;
repeat submission is disabled during that lease. Verify edit/select/return,
failed compilation, terminal Apply rejection and scene retirement. The
`test_ui_review_followup.py` driver checks shader failures/file collisions and
actual scenario-apply acknowledgements, then requires clean rapid process exits.
Source Viewer must permit copying while rejecting typing. Test authored controls
with Tab, Enter/Space and the View → HUD controls menu, including disabled, hidden and
retired targets; these share the pointer callback's exact lease.

Shortcut validation includes Record, Apply, Unbind and Restore default. Restore
uses the currently admitted `ApplicationInputBindings` asset snapshot. Check
conflict previews before Apply and effective Twin overrides afterward.

On Linux, `scripts/api/test_runtime_accessibility.py --port <free-port>` verifies
actual AT-SPI menu activation and hidden-control withdrawal. It uses an owned
GUI, temporarily enables the accessibility bus, and restores the prior desktop
setting in a finally block. This requires the system Python Gio bindings.

For mount/reference regressions, run
`python3 scripts/api/test_stable_asset_references.py --port <owned-free-port>`.
It remounts script and spawn sources and checks the direct HTTP metadata boundary
and catalog IDs. Public and persisted source references use stable source IDs;
private mount addresses belong only to exact asset-loading leases.
