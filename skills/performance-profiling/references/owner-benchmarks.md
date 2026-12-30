# Owner benchmarks

Read when you change one of these kernels. Most are ignored tests, and each measures one owner; a
better number here is not a faster tick, load or frame. Run the test of the owner you
changed:

```sh
scripts/run_rust_tests.sh -p <crate> --lib --release --filter <test> -- --include-ignored --nocapture
```

| Test | Crate | Measures |
|---|---|---|
| `multi_port_transaction_diagnostic` | `lunco-port-core` | atomic batches with 1, 8, 32 inputs per entity |
| `scoped_input_transaction_benchmark`, `live_resolved_input_admission_benchmark` | `lunco-port-core` | input admission |
| `selected_port_inspection_benchmark` | `lunco-port-core` | reads of selected names |
| `resolved_surface_write_benchmark` | `lunco-cosim` | resolved writes with live metadata |
| `settled_diagnostic_publication_benchmark` | `lunco-cosim` | full exchange at several fan-outs |
| `selected_runtime_output_inspection_benchmark` | `lunco-cosim` | reads of selected outputs |
| `named_observation_admission_benchmark` | `lunco-modelica-worker` | observation admission |
| `shader_input_transaction_benchmark` | `lunco-usd-sim-shader` | constant and changing shader inputs |
| `scene_property_metadata_benchmark` | `lunco-usd-bevy-scene-ports` | scene property metadata |
| `pose_invalidation_diagnostic`, `collider_composition_diagnostic` | `lunco-usd-avian-core` | pose bridge, collider propagation |
| `certified_cache_moving_ray_diagnostic` | `lunco-terrain-surface` | terrain sun rays, warm and thrashing cache |
| `crater_sampling_report`, `crater_sampling_breakdown` | `lunco-terrain-core` | procedural craters |
| `native_composition_benchmark` | `lunco-celestial-ephemeris` | body positions |
| `native_projection_snapshot_benchmark` | `lunco-usd-bevy-stage` | USD snapshot, shallow and deep |
| `map_conversion_diagnostic` | `lunco-hooks-rhai` | typed map conversion |
| `settled_retention_benchmark` | `lunco-usd-sim-telemetry` | recorder, with a digest of the histories |
| `bound_recording_diagnostic` | `lunco-signal` | bound appends |
| `settled_entity_tree_change_gate_benchmark` | `lunco-luncosim-edit-ui` | entity tree gate |
| `runtime_output_facts_diagnostic` | `lunco-luncosim-exposures` | exposure capture |

Rules:

- Run independent copies of the baseline and candidate test binaries (`cp --reflink=auto`),
  alternating, with nothing building. Compare hashes before and after.
- Report every case, also those that got slower. Require identical final values.
- Check that the fixture measures what you think: `PortRegistry::default()` installs the generic
  input owner first, so later backends do not precede it.
- Then qualify the production scene and the whole-application window.
