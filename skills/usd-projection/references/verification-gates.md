# Verification gates

Read this to choose the smallest gate. Set `LUNCOSIM_BIN` and use a free port. Require the
authored verdict and, for each gate, its rejected-value case.

| Change | Gate |
|---|---|
| Transform order, suffixes, animation | `native_xform_animation` |
| Skeletons, rigid and bent parts | `skeletal_animation` |
| Reset stack | `native_reset_stack` |
| Visibility | `native_visibility` |
| Purpose and collision | `native_purpose_inheritance` scene |
| Relationships | `native_relationships` |
| Pose commits | `transform_entity.usda` |
| Billboards | `usd_billboard_live.usda` |
| Collision primitive size | `collision_enabled` (headless); `primitive_dimension_mesh` (offscreen) |
| Wheel render child | `wheel_render_root` |
| Several live references, first tick | `route_lifecycle` |
| Activation and deactivation | `python3 scripts/api/test_native_activity.py --port <free-port>` |
| Material terminals, failed texture, repaired binding | `scripts/api/test_native_material_terminals.py` |
| Trim precision | `python3 scripts/api/test_native_trim_precision.py --port <free-port>` |
| Reload and restart of native inputs | `python3 scripts/api/test_native_input_reload.py --port <free-port>` |
| Program outputs, initial mass and inertia | `scripts/api/test_vehicle_program_outputs.py` |
| Vehicle support footprint | `scripts/api/test_native_vehicle_projection.py --twin <path> --subject-path <prim> --minimum-support-contacts <count>` |
| Mount edits, wheel units, ancestor edits | `scripts/api/test_simulation_core_third_pass.py` |
| Cold reference overrides and warm restore | `scripts/api/test_route_runtime_persistence.py`, `route_authoring_history` |

`native_reset_stack`, `native_visibility`, `native_xform_animation`,
`native_material_terminals`, `primitive_mesh_sharing` and the texture and visual-completion
gates assert meshes, so they run with the offscreen renderer (`TEST_KIND = "render-contract"`).

Pure transform-reader tests live in `lunco-usd-bevy-core/src/animation.rs`; animation-system
tests live in `lunco-usd-bevy-animation`. A headless pass does not show a loading-colour or
GPU draw defect: inspect real frames.
