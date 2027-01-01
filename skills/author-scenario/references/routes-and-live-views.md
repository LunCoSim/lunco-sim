# Routes and live views

Read this for waypoint routes and for things a script draws without saving them. Contract:
[Routes in USD](../../../docs/architecture/waypoints-in-usd.md).

## Routes

- The authored route is `waypoint_editor::route_positions(doc, route)`. The live one is
  `waypoint_editor::live_route_snapshot(doc, route)`.
- Live changes stay out of USD. Pass `edit_intent: "Persistent"` only for an explicit
  authoring action.
- The `route_follow` program owns guidance and progress. Points count in order: an arrival
  at a later point is ignored until the earlier ones are reached.
- `inputs:enabled` is the start value only. The F key changes the running program, not USD.
- Losing or taking control does not restart a route. The route's own policy writes its stop
  command.
- A route menu action must carry document, route and point; do not rely on what the
  viewport selects later.
- Build the ribbon from the matching `usd.document.projected` event. "Not synchronized" is
  a retry, not a reason to guess a point name.

One subject can bind several programs with `rel programs`. Name the active one; never
assume `/Route`. The `program_editor` tool lists, switches and attaches programs.

## Draw without saving

| Need | Command |
|---|---|
| Create a keyed curve or object under a mounted prim | `SetSceneViewObject` |
| Move its curve | `UpdateUsdCurveView` |
| Text, visibility and colour of an owned view | `SetSceneView` |
| Marker or sensor of a live route | `SetRuntimeMarker` |
| Take an object out of the running scene, put it anywhere, let it in again | `SetSceneParticipation` |

Put the view below the scope it belongs to, so it keeps that frame. For a group, target its
root once. Send changed values only.
