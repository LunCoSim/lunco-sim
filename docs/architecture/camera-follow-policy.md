# Live vessel following

> Status: Active · Audience: contributors and Twin authors tuning the follow camera
>
> The follow camera is a spring arm on the avatar. USD chooses the first view, the optional
> `camera.follow` Rhai policy tunes it, and Rust keeps it clear of terrain and props.

## First view

The authored `CameraFollow` picks `Heading`, `Orbit` or `Chase`. Distance, height and zoom range
scale with the visible parts of the subject; hidden colliders do not count. A subject on an orbit is
aimed at its centre unless its follow height is authored.

`SetCameraFollow` changes distance, height, yaw, pitch, mode and damping on the live camera without
releasing control. Omitted fields stay. An invalid request changes nothing.

## The `camera.follow(ctx: Map) -> Map` policy

It runs once per presented frame, also while the simulation is paused. A Twin replaces it in its
policy manifest. No vessel type is known to Rust.

Facts: `subject_id`, `subject_name`, `subject_follow`, `subject_forward` and `subject_up` in
`subject_grid`, `body_velocity` and `body_angular_velocity` in the body frame, `delta_seconds`,
`collision_available`, `obstruction_distance` and `settings`. Unavailable values are `()`.

The answer may contain any of these fields:

| Field | Meaning |
|---|---|
| `distance` | arm length in metres, positive |
| `yaw`, `pitch` | radians; pitch strictly between −π/2 and π/2 |
| `height` | aim offset along surface up |
| `focus_x`, `focus_z` | aim offset along surface east and south, or grid X and Z |
| `attitude` | `world`, `heading` or `body` |
| `track_heading` | whether `heading` follows the subject's heading |
| `rotation_alpha`, `position_alpha` | easing weight for this frame, 0 to 1 |

For easing that does not depend on the frame rate use `1-exp(-rate*dt)` with `delta_seconds`.

A policy returns decisions; it never writes a pose. Without a policy the authored view stays. A
fault, unknown field, bad mode or bad number holds the camera and publishes the `camera-follow`
diagnostic until the next valid answer. Read it with `RuntimeDiagnostics`.

## Clearance

- A sphere around the lens, large enough for the near plane, is swept along the arm and the real
  movement, against props and the full terrain source. The followed vehicle is excluded.
- The nearest contact shortens the arm at once; it eases out again.
- The arm never gets so short that the camera enters the subject. An obstacle closer than that, such as
  a post the vehicle touches or a low gate, is passed while at least half of six sight lines from the
  camera to the subject stay clear. A wall that hides the subject, and terrain, are not passed: the arm
  rises, or drops under a roof, to the first free elevation (`lunco-avatar-camera/src/arm.rs`).
- The camera's own movement stops at every obstacle, so it never enters one.
- A camera whose sphere already overlaps an obstacle, such as one placed beside a wall with a 1 m near
  plane, moves along it or away from it, never deeper. However small the part of a step that leads into
  the obstacle, only that part is lost (`slide_along` in `locomotion.rs`), so the arm grows back to its
  full length beside a wall.
- The drawn terrain is checked too. Terrain that is still coarse holds the pose and asks for detail; it
  never pushes the camera up. A policy cannot switch this off.
- Too much requested terrain is refused and reported.

Gates: the scenes `follow_camera_vehicle_overlap`, `follow_camera_default_near` (no authored near plane) and
`follow_camera_large_near` (a near plane of 1 m), `camera_rebase_terrain`, and the scenarios
`camera_terrain_follow`, `camera_rapid_terrain_motion` and `camera_terrain_policy`. Ridges, steep slopes and near-plane clearance still
need a look at real pictures.

## Orbiting subjects

A camera that follows a spacecraft in orbit rides in its own grid, exactly on the spacecraft with the
planet grid's axes (`lunco-avatar-camera/src/ride.rs`). In the planet's grid, rounding inside a 2 km
cell moves both by about 0.06 mm per frame, and thin edges and shadows tremble.

## Changing the camera by key

- `UserIntent::SwitchMode` (V) cycles the views of the controlled vehicle: the follow camera and every
  camera under its prim. Without a vehicle it cycles all window cameras.
- `UserIntent::CycleWorldCamera` (Shift+V) cycles all window cameras.

Both send `CycleCamera` with a `CameraCycleScope`. Rebind them in the input settings.
