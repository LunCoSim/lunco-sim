# Open: WESL surfaces under the path tracer

The path tracer draws an opaque WESL surface whose shader gives it as a function,
`surface_at` of `assets/shaders/surface.wesl`. The contract and its limits are in
[Surfaces given as functions](../architecture/50-usd-driven-visuals.md#surfaces-given-as-functions).
This page has the design behind it and what is missing.

## Design

| Question | Choice |
|---|---|
| One description for both renderers | the shader exports a pure function; its fragment stage lights the result, and the path tracer calls it at a hit |
| How the path tracer gets it | the generated module of the media (`traced_functions.rs`): one `switch` over the functions of the scene |
| Inputs | the reflected parameter block that the rasterizer binds, copied as bits into one storage buffer. A changed or driven input writes that buffer and compiles nothing |
| Derivatives | refused with file and line. The point has the footprint of a pixel in their place, zero for a ray |
| Tangent frame | the axes of the geometry in the world. Few meshes have tangents, and each renderer would make up its own for the rest |
| Time | an input. A clock in the interface would make a held step change |
| Holes | the acceleration structure has none. A ray that meets a hole is traced again from there with the same origin, up to 64 times |
| Emission | no light sampling: the power is known on the graphics card only |
| Wrong values | counted there. The take ends with the prim path |

## Missing

- **Textures.** A function cannot name a texture, because the bindings of its material do not exist
  in the path tracer. The array of textures there has room. It needs a table from the texture
  slots of a surface to places in that array, and a sampling function in the interface that takes a
  slot and the footprint.
- **The globe** (`blueprint.wesl`). It needs textures (albedo, height and their continuation); a
  mesh for rays with the height applied, because its vertex stage moves the vertices; its direction
  attribute, or the direction from `at.position`; and a decision on its light: it dims the Sun by
  its own horizon and has a regolith response, which are no values of a surface. The path tracer would
  find the first by its rays and lacks the second.
- **Terrain** (`terrain_layered.wesl`, `regolith.wesl`) needs textures and its vertex stage too.
- **Holes in the rasterizer's shadows and depth prepass.** They need a fragment stage in those passes.
- **Emission as a light.** A bright small surface needs its power on the CPU, declared or measured.
- **More shaders.** `strut_glow`, `thermal_metal`, `rover_hull`, `balloon` and `mli_foil` need no more than
  the function. `mli_foil` reads derivatives only for its footprint.
