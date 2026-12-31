# Terrain, contact and wheel marks

## Terrain

Read `TerrainLodStatus`, not the status bar text.

- Geometry has settled when `wanted == resident` and `pending == 0`. With
  `resident == wanted` and `pending > 0`, materials or a later selection are still coming.
- The picture is ready when `camera_cover.ready` is true for the latest generation.
  `presented_ready` describes only what is kept on screen.
- `derived` is the visual map work: ready when `active == false`, `pending == 0` and
  `ready == total`. It does not affect simulation readiness.
- `TerrainContacts` lists the tiles that physics holds as colliders. It and `camera_cover` do not prove each other. Native
  `Raycast` contacts prove physical support.
- Use `include_geometry` and `mesh_entity` to examine one visual mesh.

Check a fixed remote camera together with a moving rover camera:
`scripts/api/test_camera_terrain_views.py`.

## Wheel marks and routes

- `InspectVehicleTrail` shows history and publication; `InspectUsdCurveView` shows the
  annotation texture. For small edits compare `index_patch_bytes` with
  `uploaded_patch_bytes`; `index_full_uploads` must not grow.
  `uploaded_patch_sequence >= index_upload_sequence` means the patch is included.
- These counters do not prove pixels. Capture after a long drive past a waypoint, close up
  and from the route camera.
- A mark is ground colour: it gets dark in a shadow and blends into the soil. An opaque
  painted ribbon is wrong. A route line is an unlit overlay.
- Marks come from solved contacts (`WheelSupportContacts`) of every `PhysicalWheel`. They do
  not need the optional slip-force component.
