# LunCoSim Avatar Camera System

Avatar owns control authority, scene interaction, and the avatar-side control
transaction over the generic embodiment roles. It emits typed camera
transactions after authority changes; `lunco-avatar-camera` owns subject
binding, follow, focus/return transitions, release restoration, and
interactive-camera initialization. Semantic pointer and keyboard projection
is supplied by `lunco-avatar-input`.
The reusable camera contracts and generic free-flight/surface pose writers are
in `lunco-camera-core` and `lunco-camera-runtime`; celestial ENU frame
resolution is supplied by `lunco-camera-celestial`; avatar orbital placement,
collision-aware local locomotion, surface/orbit lifecycle commands, and
surface/orbit scroll transit are supplied by `lunco-avatar-camera`.

## Architecture Overview

The camera system uses composable behavior components — each camera mode is its own component with a dedicated system:

| Component | Purpose | Reference Frame |
|---|---|---|
| `SpringArmCamera` | Vessel follow — rovers, astronauts, aircraft (via [`FollowAttitude`]) | Heading-lock / world-locked / full-attitude |
| `OrbitCamera` | Celestial bodies, spacecraft | Ecliptic (star-fixed) |
| `FreeFlightCamera` | Spectator / drone view | Absolute solar coordinates |
| `SurfaceCamera` | Local view on a body's surface | Surface (east-north-up) axes |

## Spring arm camera

### Formula

`spring_arm_system` (`lunco-avatar-camera/src/spring_arm.rs`):

```
heading     = atan2(subject_fwd.x, subject_fwd.z)      // f64
desired_rot = from_euler(YXZ, heading + user_yaw, user_pitch, 0)
rotation    = ease_in_frame(rotation, ridden, frame, desired_rot, alpha)
alpha       = 1 - e^(-rate · (1 - damping) · dt)       // camera_decay_alpha
position    = subject + rotation · BACK · arm_length + up · vertical_offset
```

`CameraDefaults` holds the defaults: damping 0.1, `rotation_rate` 60,
`position_rate` 30. The position follows the eased rotation directly; it is not
smoothed a second time. The arm retracts to an obstruction at once and eases only
outward (`resolve_camera_arm_length`). Easing happens inside the frame the camera
rides (surface or orbital axes), so a turning frame does not leave the view behind.

### Avoid

1. **Smoothing the target and the camera.** Two smoothers in series make a
   second-order system that oscillates.
2. **Spring-damper physics** (`F = -kx - cv`) overshoots the target.
3. **Position lerp** amplifies residual jitter from the target.
4. **`look_at`** adds rotation jitter, because the direction changes with every
   position update.
5. **The raw target rotation** in heading mode carries solver jitter in roll and
   pitch; only the heading is stable.

### Physics Integration

Camera systems run in `PostUpdate`, **after** `PhysicsSystems::Writeback` and **before** `TransformSystems::Propagate`. This ensures:
- Transforms are read after physics has updated them
- Camera changes propagate to rendering in the same frame
- With `PhysicsInterpolationPlugin::interpolate_all()`, the rover's Transform is interpolated between physics steps

### Cross-Grid Transitions

When focusing a target on a different grid (e.g., Earth → Moon):
1. The orbit command resolves the target pose through the shared
   `lunco_spatial::coords::grid_relative_pose` frame path.
2. The shared `lunco-spatial` attachment boundary performs the f64-to-cell/local
   split for the destination Grid.
3. If the camera changes Grid, `migrate_to_grid()` commits the parent,
   `CellCoord`, and local `Transform` atomically; same-Grid updates use
   value-gated writes.
4. Orbit entry stores the exact pre-orbit `(ChildOf, CellCoord, Transform)`
   and restores it atomically.
