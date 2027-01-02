---
name: coordinate-frames
description: >
  Fix or change positions, orientations and reference frames in LunCoSim: a rover, camera,
  terrain tile, trajectory, label or planet that jitters, drifts, jumps at a cell border,
  moves the wrong way, changes height while at rest, or loses its orientation after a view
  switch; a new orbital or body-fixed frame; spawning or moving entities; gizmo and pointer
  coordinates; Sun and target directions. Covers BigSpace, CellCoord, FloatingOrigin,
  ActivePhysicsFrame and SiteAnchor. For shadow or terrain quality use render-quality.
---

# Coordinate frames and BigSpace

Read [the BigSpace contract](../../docs/architecture/45-big-space-correct-usage.md). It owns the design. This page is the
working procedure.

## 1. Name the frame and its owner

- `World`: the persistent scene frame.
- `EclipticJ2000 { center }`: non-rotating, centred on a body.
- `BodyFixed { body }`: rotates with the surface.

Resolve through `ReferenceFrameIndex`. A missing or duplicate declaration is an error (`None`). Never take the first `Grid`,
walk to any parent, or add a frame marker to a precision sub-grid.

| Value | Its owner |
|---|---|
| Physical pose | Avian in `ActivePhysicsFrame`; read it with `SimulationPoseQuery` (API: a short `SimulationPoseReadState` lease) |
| Pose given by a formula | `PrescribedSimulationPose`, stamped with the tick |
| Planet position, rotation, epoch | `CelestialClock::epoch_at_tick` for physics, `CelestialTime` for the picture |
| Drawn pose | `CellCoord`, `Transform`, `GlobalTransform`: private to the picture, never a source |

## 2. Convert once, in f64

1. Read the f64 pose from its owner.
2. Convert between semantic frames with the shared helpers (`grid_transform_between_grids`).
3. Get the target `Grid` from `ReferenceFrameIndex`.
4. Split once with `Grid::translation_to_grid`.
5. Attach with `lunco_spatial::attach::migrate_to_grid`.

| Task | Use |
|---|---|
| Spawn at the top of a scene | `pose_in_grid_to_child_storage`; the entity gets its own `CellCoord`. Never put a rover under a terrain mesh |
| Move an existing entity | `SimulationPoseQuery::child_storage`, never the parent's `Transform`: that is the eased render pose, and the difference shows as jitter |
| Turn a mounted part in Rhai | `set_local_rotation(id, q)`; `set_world_rotation(id, q)` is also safe in any schedule |
| Mount in a body frame | `lunco_core::DTransform` through `transform_in_body_frame`, in f64 up to the native solver |
| Line between two frames | convert both ends into one frame first |
| Authored motion under a grid | USD `double3 xformOp:translate` time samples; no trajectory component or second clock |
| USD transforms | the shared transform decoder, with `xformOpOrder` and scale; not single `xformOp:*` reads |
| Pointer tools | `pointer_point`, `world_point`, `point_delta` and the other point helpers. Never author from `render_position`; a missing hit or frame is an error |
| Gizmo | a render proxy; capture with `SimulationPoseQuery`, commit one `TransformEntity`. No render deltas on a local `Transform`, no editor writes to Avian |
| Target direction for a model | resolve through each `EnvironmentProbe` to `UnitDirection3`; the wire selects the source |

## 3. Scene and physics frames

- A `SiteAnchor` makes the scene root the nested site `Grid` and the `ActivePhysicsFrame`. Site axes are East +X, Up +Y,
  North −Z. Terrain and vehicles are siblings below it.
- `GeodeticAnchor.body` must match a composed `CelestialBody.ephemeris_id`. It does not load a body or gravity. Until the body
  exists, a scene with dynamic bodies is held.
- When the site grid moves under its planet, the bridge carries poses and velocities. Do not add a delayed velocity write.
  Gate: `authored_initial_velocity`.
- The physics bridge alone exchanges Avian poses. An invalid pose or collider box raises a runtime fault and a safety hold. Do
  not add a filter per producer.
- Planetary flight: the site grid is an `UnboundedPhysicsDomain`; terrain bounds are not a ceiling. Off the crop the ground is the
  body-demanded collision cover with its `globe-collision-ready` lease. Never use the picking sphere as ground. Gates:
  `planetary_flight_surface`, `escape_containment`.
- A mount below an unseeded parent has no pose. That is unavailable, not zero.
- The Sun: a scene with a finite celestial Sun uses only that. With a site anchor and an epoch but no bodies, the ray is the
  ephemeris direction for the site (`SiteSun`). `SunState` holds irradiance only.

## 4. Camera and render origin

- The one `FloatingOrigin` is the child of `OriginAnchor`. Cameras never carry it. The anchor follows once the camera is farther than
  `RENDER_ORIGIN_REACH_M`.
- The anchor hangs in the grid of the camera, so render axes are the axes of that grid, not of `WorldGrid`. What stands on a site
  keeps its `GlobalTransform` while the body turns. `RenderInventory` shows under `moved` what does not.
- `Stationary` is for visual tiles that never move. Remove it before you move an entity. Never use it on a camera, avatar or
  physics tile.
- Code that needs the final render direction of the Sun or terrain runs after `BigSpaceSystems::PropagateLowPrecision`. Bind tile shadows
  in `TerrainSurfaceSet::RenderShadowBinding`.
- If you gate propagation, allow one settle pass after the origin moves, then idle. Neither a permanent `false` nor a scan of all grids
  each frame is right.
- Avatar movement and follow booms are swept against terrain and props; see
  [render-quality](../render-quality/references/camera-near-ground.md). Vessel follow is a policy: tune with `SetCameraFollow`
  ([contract](../../docs/architecture/camera-follow-policy.md)).
- Orbit views: `OrbitViewHistory` keeps one pose per body and is used only for an explicit focus change, never for the scroll from surface
  to orbit. Speeds and altitudes are `CameraInputSettings`; change them with `SetCameraInput` or `set_camera_input`.
- Waypoint labels use `lunco:billboard*`. Do not write another overlay or projection.

## 5. Diagnose

First freeze: pause, and compare physics pose, rendered pose and presentation time.

| Symptom | Look at |
|---|---|
| Jitter while the parent moves | a child written from the parent's `Transform` |
| Jump at a cell border | a second split, a second transform writer, or an f32 absolute position |
| A view mounted on a moving body stutters | `PresentationWorldStatus.underruns` and `dropped_ticks` before the camera |
| The scene steps back after a hold | presentation time must never go back |
| Wrong side or drift with a fast clock | physics sampled at the render epoch in place of the tick |
| Earth almost fixed in the Moon's sky | correct: the Moon is tidally locked, with small libration |
| Shadows crawl | compare shadow coordinates of one physical point ([render-quality](../render-quality/references/shadows.md)) |
| Pose right in numbers, wrong on screen | compare local `CellCoord` and `Transform` with the propagated `GlobalTransform` |

The full list is in [the contract](../../docs/architecture/45-big-space-correct-usage.md#diagnosing-jitter-or-a-wrong-pose).

**Do not patch symptoms.** No correction per frame, fallback frame, guessed parent, epoch offset or second writer. They return at the
next cell border.

UTC text needs a full ISO 8601 date and time, such as `2026-10-24T12:30:00.000Z`. A conversion error is reported; never use a Julian date
of another time scale.

## 6. Verify

Test at the owning boundary: missing and duplicate frames are rejected; a pose survives the round trip and a cell crossing; the bridge
gives the same result after a new split and a turning parent; surface to orbit and back keeps target and up direction; view history ends
with its Twin.

```sh
scripts/run_rust_tests.sh -p lunco-spatial --lib
scripts/run_rust_tests.sh -p lunco-celestial-spatial --lib
scripts/run_rust_tests.sh -p lunco-usd-avian-core --lib
```

Run only the crate you changed. Then look at a surface view and an inertial view in the production window, and cross a cell border close to
the ground.
