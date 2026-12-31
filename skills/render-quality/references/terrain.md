# Terrain detail and LOD

Contract: [layered terrain](../../../docs/architecture/terrain-layered-rendering.md).
`TerrainLodStatus` is the main instrument; `include_draw_cover: true` adds the drawn tiles, morph bands and
stitched edges, `include_geometry: true` pages of mesh.

## Detail is missing or arrives late

1. Is the camera inside the DEM? Compare its terrain-local position with the authored window. Outside, a fully
   resident cover still cannot refine the view.
2. `camera_cover[]` of the camera in question: `ready`, `wanted`, `drawn`, `budget_refused`, `spacing_m`,
   effective maximum depth. A refused split is a missing quality request, not finished detail.
3. Late while moving: `approach_local_m` (the predicted movement), then `mesh_cached_bytes` against
   `mesh_byte_limit`, then frame time. Gate: `terrain_look_ahead`.
4. Selection uses the 3D distance to each tile's height range, not the clearance under the camera. Perspective
   detail follows distance, field of view and pixels; orthographic detail follows zoom and pixels, not
   the distance along the view.
5. Status is not a picture. Tile-shaped holes with a complete cover point to GPU buffer layout (shader
   stride), not to lighting.

## Pops, cracks, patches

- Check morph targets at interior vertices against the parent's indexed triangles:
  `morphed_child_matches_every_parent_triangle` in `lunco-terrain-surface`. A change of bake math also needs a new
  `CACHE_FORMAT_VERSION` in `crates/lunco-terrain-surface/src/tile_cache.rs`.
- Look at `morph_floor` of tiles through splits and merges. One still image cannot verify a transition.
- Posting counts per tile side must be odd so parent grids nest.
- Patchy crater density: inspect the drawn cover, moving and at rest. Turning the camera must not change
  near tiles. Drivers: `scripts/api/test_terrain_rotation_cover.py` (offscreen by default, `--windowed` for a
  desktop), scenario `terrain_stationary_cover.rhai` after pausing.
- Overzoom keeps craters by diameter for the eye and by radius for contacts. Do not enlarge craters or change
  the collider lattice for looks. Density 0 leaves only relief.

## Normals, albedo, close ground

- `camera_cover[].relief` reports the normal clipmap that restores detail finer than the mesh. It changes no height,
  silhouette or cast shadow.
- An authored normal map fades out where the mesh is finer than its texels and back in with distance. A weight of 1
  must not flatten crater rims.
- Noise octaves fade one by one between two and four pixels per period, and lost slope goes to roughness. A cutoff for
  the whole stack hides grain and leaves blobs.
- Regular ripples: DEM UVs must use `terrain_half_extent`, not `hf_size` of the shadow heightfield.
- World-to-local normals use the transpose of the local-to-world linear part, not its inverse.
- Fine ground needs `regolith_detail_on = 1` in the bound material. Black close ground with bright speckle under a low Sun:
  lower `inputs:regolith_detail_strength` on the Shader prim (try it live with `SetObjectProperty`). It does not affect an
  authored detail scan, which has its own `detail_*` weights. Look for the 8 m repeat near and far.
- A crater that stays irregular with shadows off has bad albedo or source heights. Missing photo coverage often sits over
  stereo voids; repair the DEM with [geo-assets](../../geo-assets/SKILL.md), not with bias.

## Several views, start and replacement

- Each camera has its own cover. Test the main view, a mounted camera and a visible feed together. A closed output must
  withdraw its demand: `scripts/api/test_camera_terrain_views.py`.
- Cold start: `scripts/api/test_terrain_progressive_startup.py --require-progressive` with its own cache. Check
  `selection_current`, `initial_near_cover_ready` and `cover_preparation_pending` separately.
- Windowless recording: `scripts/api/test_offscreen_terrain_recording.py`. If it stays armed, read `startup_blocker` and
  `camera_cover[].presentation_reason`.
- Upload fault: `stream.mesh_transition_required_bytes` against the byte ceiling.
- Wheels: `TerrainContacts` reports the physical lattice. Compare contacts with `TerrainHeight` at triangle
  interiors, rims and seams. It needs no visual tiles, and physics never waits for them.
- Live digs: a consumer may reuse data only when its source key equals the change record's previous key.
- Diagnostic overlays use the same morph law: `scripts/api/test_terrain_overlay_prepasses.py --output <dir>`.
- Solar traversal failures: run the scene test `celestial_terrain_clock`. Do not raise quotas or invent sunlight.
