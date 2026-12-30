# Route editing and pointer tools

Read this when you test or change route points, context menus, pointer-move hooks, placement ghosts or picking.
Contract: [scene pointer](../../../docs/architecture/rhai-integration.md#scene-pointer) and
[semantic intents](../../../docs/architecture/rhai-integration.md#semantic-intents).

## Expected behavior

- A right click on a route point opens its menu. It does not change the selection and does not show the gizmo.
- Selecting a point and **Move route point** are different actions. Select enables the gizmo. Move takes that point,
  shows a ghost, and places it with the next click. The point stays the target until placement or cancel.
- Hover never arms a move. An idle click must not search USD for armed tools.
- A click on a menu over the viewport must not start a gizmo drag below it.
- A modifier chord alone opens no menu.
- Arm, hover and cancel leave the document generation unchanged.
- The next click moves the point in the active live plan, unless **Author move** was armed. An Author move writes
  `@runtime@` once.

## Pointer-move hooks

- Subscribe with `SetScenePointerMoveHook` and clear with `ClearScenePointerMoveHook`, both with your own
  `interaction_id`. A late clear then cannot end a newer interaction. Clear it when the interaction ends.
- Without a subscription for that document, samples are dropped. New subscriptions are refused in stop hooks and scene
  transitions.
- Handle the first sample from Enter: after a menu closes, the previous hover belongs to the menu.
- The preview object lies under the pointer too. Let it pass the buttons it does not use, and skip its own move
  events, or it takes the sample meant for the terrain.
- Keep the hook to presentation: move the ghost with `SetSceneViewObjectPosition`. Send accepted route points to
  `UpdateUsdCurveView`.
- Treat a terrain query error as unresolved input, not as a free ray: hide the ghost, refuse the placement, report it.

## Find the picked object

- Picking can hit a child collider or a terrain tile without `UsdPrimPath`. Use the nearest ancestor prim, then its
  document.
- Bevy sends one click per entity of its hover map in no fixed order. The scene router chooses by hit depth and by the
  authored policy for that button. Route policy uses the hit path, not the distance on screen.
- The prim's `LunCoPointerInteractionAPI` must allow the button as `context`.

## Route line on terrain

`InspectUsdCurveView` must show `projection = "terrain_surface"`, a positive `surface_binding_count` and one segment
per leg. The separate mesh stays hidden; the terrain shader paints the line. During an edit the displayed line stays:
check `displayed_surface_binding_count` and `surface_texture`.

`route_surface_annotation.rhai` checks publication, long routes and missing coverage. Run it with `RunScenarioAsset`
and its explicit `view_owner`. Its terrain must cover a 40 m circle around the first waypoint and a leg that ends
300 m away along +X/+Z.

## Gates

| Gate | Proves |
|---|---|
| `scripts/run_editor_scene_tests.sh route_interaction` | right click, menu, unchanged selection, Move, ghost, placement, deletion |
| `scripts/run_scene_tests.sh --exact route_runtime_persistence` | an added point is in `.lunco/runtime` and returns before the first projection of a second session |
| `assets/scenarios/tests/box_select.rhai` | drags, thresholds, add and remove |

Assert add, move, delete, undo and redo separately on the USD document. For a driven route also assert the point
count, the visible line, `program_active` and a guidance output that is not zero. Do not wait with simulation-time
sleeps.
