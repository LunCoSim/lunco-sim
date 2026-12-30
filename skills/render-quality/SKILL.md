---
name: render-quality
description: >
  Diagnose or repair a wrong LunCoSim picture: flat, black, too bright or flickering
  terrain, missing or jumping shadows, wrong albedo or normals, a missing material or
  texture layer, crater detail that pops or never arrives, a seam between a site and the
  globe, wrong sky or haze, poor plume look, or a camera that sinks into the ground. Keeps
  authored quality. For low FPS use performance-profiling, for making the maps use
  geo-assets, for simulated values in a shader use visualize-physics-with-shaders, and for
  positions that jitter use coordinate-frames.
---

# Render quality: find the owner of the wrong pixel

The authored USD Material, its shader and its maps own the visual intent. The renderer only
projects it. Find which input is wrong before you change a shader, and never hide a wrong
input by clamping, brightening or lowering quality.

Read first: [USD-driven visuals](../../docs/architecture/50-usd-driven-visuals.md) and the
target scene's composed USD. Edit scenes and materials only through the USD document tools.

| Read when | File |
|---|---|
| Shadows are missing, offset, jump, shimmer or cost quality | [references/shadows.md](references/shadows.md) |
| Terrain detail, crater, LOD, normal or albedo problems | [references/terrain.md](references/terrain.md) |
| Globe, site-to-globe seam, sky, haze or Sun disc | [references/globe-and-sky.md](references/globe-and-sky.md) |
| The camera enters the ground, stops or drifts near terrain | [references/camera-near-ground.md](references/camera-near-ground.md) |
| Plumes, hot metal, fog, volumes | [references/volumes-and-engines.md](references/volumes-and-engines.md) |

## 1. Make the picture comparable

1. **Presentation works.** `RuntimeDiagnostics` has no `presentation-stopped` or
   `shadow-resource-degraded` from producer `render-recovery`. After a shadow-map
   out-of-memory the renderer uses a smaller map and reports it in Recent Events; the saved
   setting does not change. Compare requested and effective size.
2. **The same quality preset.** Pass `--render-quality low|balanced|high` in every capture. Low
   turns the terrain's own cast shadows off, so dark crater walls are lit. Saved Graphics values
   override changed preset defaults; select the preset again to get them.
3. **Exposure.** *Fixed viewport exposure* (Settings → General, or Graphics → Camera look),
   *Fixed color exposure* in the camera's **Image controls…**, and a feed's own setting in **Style**
   hide the scene's calibration. Turn them off first.
4. **Isolated settings.** Use your own `LUNCOSIM_CONFIG` folder. `LUNCOSIM_EPHEMERAL_SETTINGS=1`
   alone does not stop workbench restoration. Check viewport pixels with `SceneCameraAudit`, and the
   camera pose with `QueryEntity` before and after.
5. **Settled.** `TerrainLodStatus`: `stream.pending == 0`, `stream.wanted == stream.resident`,
   `derived.active == false`, `derived.pending == 0`, `derived.ready == derived.total`. Simulation
   readiness does not cover this. The view's first complete frame is `first_frame`, and
   `exposed_viewport_camera` tells whether the view is shown.
6. **A sequence, not one image.** Look at several settled frames. A capture can also show a
   retained frame after a failed GPU submission, so search the process log for GPU validation errors
   even when `RuntimeDiagnostics` is clear.

## 2. Diagnose in this order

1. **Binding.** In the composed stage check the prim, `material:binding`, the Material's surface
   connection, `info:wesl:sourceAsset`, optional `info:wesl:vertexAsset`, the maps and their weights.
2. **Shader.** Flat magenta, or an object that vanished after an edit, means a rejected shader: read the `shader-render` finding.
   `luncosim --validate <shader or scene>` compiles it and names file, line and reason. The live
   `ValidateAsset` checks syntax only.
3. **Map role and colour space.** A photograph with sunlight in it is not albedo; it needs
   `kind = "albedo"` ([geo-assets](../geo-assets/SKILL.md)). Hillshade, slope and `kind = "map"` images
   are analysis pictures. Elevation, normal and scalar maps are linear.
4. **Light and shadow.** Check the light, `primvars:doNotCastShadows`, and the shadow size before you
   change brightness.
5. **Ambient occlusion.** Packed surface-map AO reduces indirect light only. If broad colour patches
   follow a low-frequency AO map, look at the channel routing, not at the asset.
6. **Changing pixels.** Flicker comes from changing inputs, repeated bakes, or assets that are not
   ready. Find the owner and gate it on a revision. For black flashes while tiles load, check that a
   new material gets its cached shader layout before it is bound
   (`newly_keyed_material_uses_loaded_layout_before_binding` in `lunco-render-bevy`).
7. **Stale after an edit.** A `UsdPreviewSurface` edit refreshes the bound look in place. Inspect that
   path; do not add a scene rebuild.
8. **One edit changes another object.** Analytic primitives share immutable meshes. An edit of one
   entity must detach its mesh first; check a peer.

Isolate causes one at a time: shadows off and on again, procedural relief off, raw albedo, then restore
and compare the original at the same camera. Change shader libraries with `ReloadShader` and an empty
path, so imports and consumers refresh together.

## 3. Fix rules

- Presets live in `assets/scripting/policy/render_quality_profiles.rhai`:

  | | Low | Balanced | High |
  |---|---|---|---|
  | Sun shadow map | 512, 1 cascade | 2048, 3 cascades | 4096, 4 cascades |
  | Filter | hardware 2×2 | Gaussian | 3×3 tent |
  | Terrain tile budget | 256 | 768 | 432 |
  | Vertices per tile side, maximum depth | — | 49, 8 | 65, 9 |

  Read the file for the current values. `budget_refused` in `TerrainLodStatus` says whether detail was
  refused; a resident count near the budget does not.
- Tune terrain through the quality profile. Leave DEM resolution, collider lattice, solar angle,
  BigSpace and physics alone.
- Apply lunar photometry to the direct Sun only. In `base_color` it also changes fill and earthshine.
- Lunar powder is diffuse. A bright sheen at grazing light is a dielectric lobe, not a wrong map; the Moon
  globe's authored `reflectance` must match the site.
- `inputs:roughness` owns the base roughness.
- Light values come from USD. `editor_preview_illuminance` affects editor helper lights only. Ambient light
  is the sum of the composed DomeLights without the runtime fill.
- The editor's object inspection has a neutral studio light of its own. Check front, back and underside;
  do not give it the mission sky.
- Shader rasters are prepared off-thread with complete, role-aware mip chains. Keep 16-bit data at 16 bits.
  A mip level is `max(1, floor(size / 2))` per axis; never round up. `load_raster` takes files, not labels
  inside a container.
- A lamp that blinks in a take: Twins saw this when the lamp's reach did not include the camera. The cause in
  the engine is not confirmed. Give a lamp that must stay lit a reach that includes the camera.
- A missing asset is an error to report, not a reason for a procedural substitute.
- For research on regolith and lunar photometry read
  [lunar surface rendering](../../docs/research/lunar-surface-rendering.md).

## 4. Verify

Run the graphics fixture of the changed owner, then look at the production scene:

| Changed | Fixture |
|---|---|
| Terrain noise and relief filter | `noise_continuity`, `regolith_detail_edges`, `regolith_detail_strength` |
| Normals under scale | `terrain_normal_transform` |
| Morphing and shadow casters | `vertex_shadow_alignment` |
| Point and spot shadows | `shared_shadow_allocation` |
| Horizon shadow cache | `shadow_cache_sampling`, `sunrise_shadow_cache`, `accelerated_sun_shadows` |
| Sun response | `scripts/api/test_directional_light_response.py` |
| Site and globe | `terrain_surface_continuation` |
| Light defaults, ambient | `native_light_schema_defaults`, `scripts/api/test_native_activity.py` |

- In fixtures both positive probes must appear and no red pixel. A missing probe is a failure.
- Test main, depth, normal and motion-vector passes when you change a vertex shader. Motion-vector flags
  also occur on forward pipelines, so previous-position outputs need the prepass guard as well.
- Inspect every captured image. Status fields and a green verdict do not prove a picture.
- Record camera, preset, exposure and scene revision with the images.
