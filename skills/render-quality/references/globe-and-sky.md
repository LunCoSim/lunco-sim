# Globe, site-to-globe seam, sky

## Globe

- Check that the body imagery is installed, the composed body look, and that `SceneViewport.active_camera` is bound. It
  also drives globe LOD offscreen; without it the site hangs in space as a square.
- A body look may add parameters but keeps the installed albedo unless USD gives an albedo layer or `AuthoredBodyAlbedo`.
- Memory: a Twin sets `"celestial.globe_lod.max_resident_mesh_bytes"` in `[settings]`; the default is 72 MiB. One cover may use
  half. "Globe detail is reduced" in Recent Events means that the limit was reached. An invalid value stops globe LOD and is
  reported. Scene: `scenes/tests/globe_memory_limit/runner.usda`.
- Ground contact comes from the body-driven collision cover with the same geometry; camera LOD cannot remove it.
- All celestial content uses the body's one body-fixed grid and `CelestialTime`. Do not build a second hierarchy.

## The seam between a site and the globe

Geometry contract: [curvature and elevation](../../../docs/architecture/60-curvature-elevation-and-gravity.md). Material contract:
[DEM-to-globe continuation](../../../docs/architecture/terrain-layered-rendering.md#usd-authored-dem-to-globe-continuation).

- The DEM stays exact inside its crop. A collar outside continues the measured edge and fades to the sphere over at least one
  crop width. It is visual closure, not measured terrain, and has no collider. One body can have one built crop.
- The collar takes maps from the DEM prim and the look from the body's USD material. The WESL and the Shader prim must both
  declare `lunco.lunar-surface-continuation.v1`. A mismatch holds the simulation; `RunLint` names it.
- Collar hidden although the terrain is complete: compare source reflection with material readiness, and run
  `shader_source_lifecycle.rhai`.
- Dark rim: check that the slope continues and the width follows the edge relief. Colour seam: compare base colour, raster
  weight and AO transfer on both sides. Stripes outside the edge: the map footprint must grow with distance.
- Look at each corner obliquely with shadows on, and compare edges with `boundary_only: true` pages. Hiding a shadow does not
  prove a closed join. Gate: `terrain_surface_continuation`; registration fixtures are in
  [geo-assets](../../geo-assets/SKILL.md#verify-automatic-lunar-dem-registration).
- Enable depth, normal and motion prepasses with the globe in view; its forward lighting must stay out of prepass builds.
- A site frame without a local surface uses the globe directly: `scenarios/tests/site_frame_without_local_terrain.rhai`.

## Sky, haze, Sun

- On a body with air the sky and haze come from the body. Do not write a sky or haze shader in a Twin. `ReadSky` says why there is
  no sky, or gives height, Sun elevation, luminance and remaining sunlight. By day use EV100 14 to 15. See
  [the sky of a body with air](../../../docs/architecture/50-usd-driven-visuals.md#the-sky-of-a-body-with-air).
- A surface without haze: check `ReadSky`, then its material's `fog_enabled`. The gates `raster_air`, `path_traced_air`,
  `air_sunlight_raster` and `air_sunlight_traced` hold both renderers to the same values.
- A procedural sky gets the live Sun by declaring `sun_dir_world` and `sun_tan_radius`. The radius comes from the light's
  `inputs:angle`. Depth hides the disc behind opaque objects: `sun_disc_occlusion`. Do not compute a second ephemeris.
