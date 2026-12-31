# GPU, shadows, visibility, materials, terrain rendering

Read when the frame is slow and physics is not. Read the active profile first
(`assets/scripting/policy/render_quality_profiles.rhai`): High filters shadows with a 3×3 tent,
Balanced with a Gaussian, Low with hardware 2×2. The mechanisms and their contracts are in
[render decoupling](../../../docs/architecture/render-decoupling.md).

## First facts

- `RenderInventory`: visible meshes, shadow casters, shadowed lights, cameras, and shadow maps
  `drawn` and `kept`.
- Which cameras are active, and their viewport pixels. A preview or a camera feed is another
  complete view.
- Separate `surface_acquire`, `surface_present` and `queue_submit`. A stall in a nested display
  is not a renderer cost.

## Shadows

- `shadow_maps.drawn` above zero in a scene at rest: a caster still moves by a few bits, or its
  material cannot be proven steady (alpha mask, skin, morph targets, own vertex stage without
  the `lunco.vertex.lod-morph.v1` capability). Compare casters and light matrices of two
  frames with `SceneCameraAudit { shadow_inputs: true }`. Equal fingerprints or counts do not
  prove equal inputs, and pages from different host frames are not one state.
- The headlight of a driving vehicle moves in every frame, so its map is drawn in every frame.
- On AMD only a clear of all layers together is fast. Include the clear in the measurement;
  receiver crops limit draws, not the clear.
- `lunco_shadow_view_work` is a CPU snapshot: bins are not draws, and its time is not the pass.
- A reloaded shader loses its crop admission for the life of the process. Restart before a clean
  FPS run after shader edits.
- Shadow A/B in one process: `set_shadow_test_control` in
  `assets/scenarios/tests/shadow_receiver_crop.rhai` turns the crop off through a zero
  `TemporalJitter`. First require equal pixels for on, off, on while paused.
- A light is irrelevant only if no active 3D camera (offscreen ones included) can see its bound
  or their layers do not match. Never change the authored light.

Gates: `shared_shadow_allocation`, `vertex_shadow_alignment`, `shadow_map_retention`,
`shadow_map_terrain`, `scripts/api/test_shadow_lod_origin.py`,
`scripts/api/test_shadow_inputs_audit.py`.

## Visibility and mesh preparation

- Native Bevy work: `check_visibility_cpu_culling`, `check_dir_light_mesh_visibility`,
  `extract_meshes_for_cpu_building`, `prepare_cpu_mesh_uniforms`. Profile extraction,
  preparation and all phases together; one smaller zone may only have moved work.
- The desktop prepares instances on the CPU. The GPU path can be faster in some scenes; compare
  complete scenes. Device support does not prove that the GPU path is active.
- `NoCpuCulling` belongs on an eligible camera, never on a `Mesh3d`: Bevy leaves such meshes out
  of its shadow lists.
- A faster run with missing geometry is a failure even when readiness and FPS are good.
- GPU buffers use the shader stride (`SHADER_SIZE`), not the Rust size.

## Materials, shaders, textures, meshes

- `rebind_changed_shader_look` or shader reflection busy while the camera crosses terrain bands:
  `shader_source_validate` and `shader_source_schema` must run once per loaded source, not per
  tile. Separate reload events from look changes. Gate: `shader_source_lifecycle`.
- Fragment cost: remove groups of shader work in a temporary copy to find the expensive part,
  with the original before and after each variant. Compilers remove dead code, so differences do
  not add up. Such a picture is a diagnostic, never a product optimisation.
- Image filtering runs on the compute pool. Keep complete mip chains, colour space, sampler
  quality and normal identities.
- Equal analytic primitives and equal authored meshes share one mesh. Compare `Mesh3d` identities before you claim
  duplicate work. Gate: `primitive_mesh_sharing`.
- Path tracing builds nothing in raster mode; check late admission and switching back.

## Terrain and globe

- Settle first (conditions in [SKILL.md](../SKILL.md#3-take-a-valid-baseline)). `visual_foci` are
  root coordinates and move with celestial parents; check a surface camera with `world_pos`.
- Cold maps: compare `terrain_derived_maps_bake_rows` and `_assemble` with an empty terrain cache
  and equal resolution, and compare the final pixels.
- Eviction plans are needed only above a budget. Keep mesh, tile and byte limits.
- Rock fields: profile the scatter and its commands. Startup issues one scatter request; an
  unchanged recomposition keeps the field.
- Fewer tiles is a quality change. Use [render-quality](../../render-quality/SKILL.md).
