# Open: WESL surfaces under the path tracer

The path tracer draws an opaque WESL surface whose shader exports `surface_at` (`assets/shaders/surface.wesl`). The contract
and its limits are in
[Surfaces given as functions](../architecture/50-usd-driven-visuals.md#surfaces-given-as-functions).
`solar_panel.wesl`, `solar_cells.wesl`, `worn_finish.wesl` and `woven_tire.wesl` have it.

## Design to keep

- One pure function serves both renderers. The fragment stage lights its result; the path tracer calls it at a hit.
- Its inputs are the parameter block of the rasterizer, copied into a storage buffer. A changed input compiles nothing.
- Derivatives are refused with file and line. The point has the footprint of a pixel instead, and zero for a ray.
- The tangent frame is the world axes of the geometry: few meshes have tangents.
- Time is an input. A clock in the interface would change a held step.
- The acceleration structure has no holes. A ray that meets one is traced again from there, up to 64 times.
- Wrong values are counted on the graphics card and end the take with the prim path.

## Missing

- **Textures.** A function cannot name a texture, because its material bindings do not exist in the path tracer. It needs a
  table from the texture slots of a surface to the texture array there, and a sampling function that takes a slot and
  the footprint.
- **Globe** (`blueprint.wesl`). It needs textures, a ray mesh with the height applied, and the direction from
  `at.position`. Its horizon dimming and regolith response are not values of a surface, so its light needs a decision.
- **Terrain** (`terrain_layered.wesl`, `regolith.wesl`). It needs textures and its vertex stage.
- **Holes in the shadows and the depth prepass of the rasterizer.** They need a fragment stage in those passes.
- **Emission as a light.** A small bright surface is noisy. Its power must be known on the CPU, declared or measured.
- **More shaders.** `strut_glow`, `thermal_metal`, `rover_hull`, `balloon` and `mli_foil` need the function only. `mli_foil` reads
  derivatives for its footprint.
