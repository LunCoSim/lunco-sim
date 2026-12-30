# Shadows

Contracts: [render decoupling](../../../docs/architecture/render-decoupling.md) (reference frames,
retained maps, spot sizes, receiver crop) and
[terrain rendering](../../../docs/architecture/terrain-layered-rendering.md) (self-shadow).

## Who draws which shadow

- Objects on ground and ground on objects: the Sun's cascades.
- Terrain on itself: the heightfield horizon cache. Low turns it off. Cached tiles use `csm_far = 0`.
- Shade on instruments and panels: the `f64` terrain oracle and optical proxies, not the picture. Read
  `sun_visibility`, `sun_irradiance_w_m2` and `available_power_w`; gate `terrain_solar_visibility`. A
  finite DEM says nothing about night on the whole body.
- Globe shells cast and receive no shadow. `ShaderLook` owns the intent and only the material binder writes
  the Bevy markers.

## Symptom to check

| Symptom | Check |
|---|---|
| Shadow separates from ground at an LOD change | The authored vertex stage must run in forward and `PREPASS_PIPELINE`; morph distance in shadow views uses `lod_view_world_position`. Gate `vertex_shadow_alignment` |
| Crater-rim shadow is displaced or jumps with a fast Sun | View lookup must use the retained `MainEntity`. `scripts/api/test_shadow_lod_origin.py --output <dir>`. More resolution cannot repair it |
| Shadows crawl on still ground | Freeze pose and epoch, vary the render origin, and compare the shadow coordinates of the same points; repeat with advancing time |
| Acne, or a gap under a wheel | High uses 0.005 m depth bias and 2 texels normal bias. The normal offset must cover the filter. Test grazing light and thin contacts before changing it; read the live light's bias too |
| Terrain shadow jumps at a high celestial rate | `accelerated_sun_shadows`; compare `requested` and `drawn` in `TerrainLodStatus.shadow_caches` |
| Wrong around sunrise | Keep the committed cache bound across the night: `sunrise_shadow_cache` |
| Material Sun disagrees with the light | `scripts/api/test_sun_material_precision.py --output <dir>`; repeat with `--scene assets/scenes/tests/sun_material_precision_dem.usda` |
| Point or spot shadow missing | `shared_shadow_allocation`; a good Sun shadow does not cover this path |
| Lamp shadow coarse | A spot map is a tile sized by need up to `directional_shadow_map_size`; `point_shadow_map_size` does not apply. See `spot_sizes` in `RenderInventory.shadow_maps` |

- Compare edge width and scalloping with the Sun shadow on, off and on again, on the same ground edge.
  Include a second camera opened after a cell crossing.
- The horizon cache includes its end points: map UVs to texel centres before filtering.

## Shader capabilities

Declare one only when the whole contract holds.

- `//!@capability lunco.shadow-receiver.surface.v1`: the fragment reads the Sun's shadow only at its own
  surface position with the native filter. Unknown shaders get the full map.
- `//!@capability lunco.vertex.lod-morph.v1`: the vertex position depends only on mesh, transform, stitch
  edges, morph floor and camera distance.

Gate for the first: `scripts/api/test_shadow_receiver_crop.py --port <free-port> --output <dir>`. After a
shader reload the crop stays off for that process.
