# Pivot camera

The pivot camera is the interactive mode for design and planning views: the view turns around a point
on the ground, as in a city builder. The Rust core does the per-frame work. Rhai decides where to go
and what the mouse means.

## Core (Rust)

| Piece | Where | What it does |
|---|---|---|
| `PivotView` | `lunco-camera-core/src/pivot.rs` | pivot, yaw, pitch (negative looks down), distance; `eye()`, `from_eye()`, short-way `lerp()` |
| `PivotCamera` | same | goal, eased view, shown view and an optional timed flight; eases to the goal at `response_hz` and lands exactly |
| `PivotCameraLimits` | same | distance, pitch and pivot bounds, easing rate, key speeds, wheel step, zoom toward the pointer, ground clearance |
| `pivot_camera_system` | `lunco-avatar-camera/src/pivot.rs` | pan (`Pan` intent on `pan_button`), turn and tilt (`Look` on `look_button`), wheel zoom toward the point under the pointer, W A S D pan, yaw keys turn; writes the avatar pose in the active physics frame |
| Commands | `SetPivotCamera`, `SetPivotCameraLimits`, `ReleasePivotCamera` | enter or fly (`duration_s`), set limits, return to free flight |

A Twin program that starts with its scene sends these commands before the window has posed the
scene's avatar camera. The window holds such a `SetPivotCamera` or `SetPivotCameraLimits` as pending
(`HeldPivotCommands`) and runs the held commands in order once the avatar can be posed, so the caller's
`command_result` reports their real outcome. `ReleasePivotCamera` cancels held commands; a scene that
closes first fails them. `pivot_camera_at_scene_start.rhai` is the editor gate.

The camera stays at least `ground_clearance_m` (default 0.25 m) above the terrain under it. When the
eased view would be lower, for example a shallow view from the floor of a crater, `pivot_camera_system`
raises the eye and keeps it looking at the pivot. Only the shown view changes: the goal keeps its pitch
and distance, so the view comes back down where the ground allows. `pivot_camera_terrain.rhai` is the
editor gate.

`PivotCamera` is one of the mutually exclusive camera modes on the local avatar. Adding it removes
free flight, orbit, spring arm and surface. Adding any of them removes it, and the avatar
initialiser never gives a pivot avatar free flight. That also holds in the frame an avatar appears:
the initialiser checks for a chosen mode again when its default is applied.

## Rhai

- `pivot_camera()` gives `#{pivot, yaw_deg, pitch_deg, distance, goal, flying}`, or `()` outside the mode.
  The first four fields are the view on screen, raised above the terrain where needed.
- `viewport_ray([x, y])` gives `#{origin, direction}` in the active frame for a viewport point, the
  space of `viewport_position` and of drag contexts. The ray uses the camera of the last frame the
  window reported; `viewport_position(id)` is computed by the window itself, in the frame it draws.
- A plain primary drag in the simulation perspective is published as `scene.drag` (start, move,
  end, cancel). A Twin uses it for its own tools, for example a Move tool for mice without a middle
  button, or drawing zones on the floor. `scene.activate` carries `click_count` for double clicks.
- Input: `pan_button` in `lunco.input-bindings.v1` (default `Middle`) must differ from `look_button`.
  Omitting it leaves pan unbound.
