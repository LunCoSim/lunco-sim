# Camera near the ground

Applies to avatar movement, scroll travel and follow booms. Mounted cameras keep their authored mount; read their reported
clearance.

## How it must behave

- The camera moves as a sphere against the composed source terrain, props, and the meshes drawn for that camera. It does not need rover
  collider tiles.
- Uncertain or coarse data holds the pose and asks for refinement along the path. It never counts as a hit or as clear space. A pending
  scroll keeps its target and retries; new input, pose, mode, source or frame cancels it.
- Contact slides along the surface, with every projected segment cast again. No automatic lift from sideways input, no depenetration, no
  upward step. A person can always move up out of an initial overlap.
- Below a drawn triangle is not clear just because the sphere does not touch its top.
- A new tile cover is published only when it is safe for the camera. `presentation_pending` delays the view, never physics.

Do not enlarge the skin into a second shell, raise the work budget to hide poor pruning, or use an enclosure height as a contact.

## Check

- Read `CameraCollisionEnvelope.radius_m`, `.skin_m` and `.sweep_tolerance_m` on the camera. Clearance over flat ground is radius plus
  skin.
- The envelope follows the near plane. The shared lunar camera authors 0.01 m through `clippingRange`; a large envelope usually means a
  lens override.
- A refused cover must be visible and keep its exact request until input or capacity changes.

## Gates

Run each with `scripts/run_editor_scene_tests.sh --exact <name>`:

- `camera_freeflight_terrain`, `camera_terrain_follow` and `camera_rapid_terrain_motion` for motion near the ground.
- `camera_terrain_capacity`, `camera_terrain_zoom` and `camera_rebase_terrain` for the ground that is drawn.
- `camera_terrain_policy` for `avatar.allow_through_soil`, `camera_terrain_quality_rejection` for impossible qualities.

Then:

- `scripts/api/test_camera_terrain_views.py` for main, mounted and feed views, on a scene with a rover that you name.
- By hand: steep slopes, ridges off the path, thin features at speed, tile-ring borders, navigation while paused, props.
  Compare poses across frames with the sweep tolerance.
