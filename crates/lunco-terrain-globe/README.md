# lunco-terrain-globe

Geometry of **globe-scale** terrain: the cube-sphere (QuadSphere) tiles that a
whole body is drawn with when seen from orbit.

This crate is a library. `TerrainPlugin` only registers types. The system that
selects, spawns and removes tiles is `update_globe_lod` in
`lunco_celestial_spatial::globe_lod`; it needs the bodies, grids and textures.
The crate has no physics, no collision and no height maps of a site.

| Module | Contents |
|---|---|
| `quad_sphere` | `cube_to_sphere` projection, `subdivide_face` level-of-detail selection, `balance_cube_sphere_lod` |
| `tile` | tile meshes (`create_quadsphere_tile_mesh`), the collar and cutout around a local site (`GlobeHandoff`, `GlobeCutout`) |
| `lib` | `TerrainTile`, `TileCoord` (body, face, level, i, j) |

Tile geometry is a pure function of its coordinate, so every peer builds its own
tiles around its own camera. Terrain is never synchronized.

## Related crates

- [`lunco-terrain-core`](../lunco-terrain-core/) — level-of-detail quadtree,
  planar tile math and the `HeightSource` trait, without rendering or physics.
- [`lunco-terrain-surface`](../lunco-terrain-surface/) — the terrain a rover
  drives on: DEM height source, Avian heightfield colliders, surface detail.

## Handover between globe and site

The local DEM owns its georeferenced square. For rendering, its border datum
sets the globe shell radius; celestial and physics state keep the canonical
body radius. The local surface oracle preserves composed DEM relief across the
complete crop. One asynchronously prepared visual collar starts at the exact
crop boundary, continues its measured edge profile, and reaches the
datum-aligned sphere outside the crop. Physics and terrain queries remain
bounded to the crop. Globe tiles cut out the collar footprint and resume on that
sphere with bounded edge sampling, independent of DEM posting density and
camera-driven globe LOD. The design is in
[`terrain-substrate.md`](../../docs/architecture/terrain-substrate.md).
