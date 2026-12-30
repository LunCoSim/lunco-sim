# Tracy captures

Read when the queries in [SKILL.md](../SKILL.md) do not name the owner.
[`scripts/perf/README.md`](../../../scripts/perf/README.md) owns the driver options, the
sample reader and symbol maps; this page is the short path and its traps.

## Capture

1. Build a diagnostic binary. For readable Rust symbols keep them in a release build:

   ```sh
   cargo rustc --release -p lunco-luncosim --bin luncosim --features tracy -- -C strip=none
   ```

   Check `nm --defined-only`, and keep that exact file with the capture.
2. Create the output folder, start the collector, and check that it still runs. A client
   without a collector stores events in memory without limit.

   ```sh
   ../tracy-0.14.1/capture/build/tracy-capture -o <capture>.tracy -p <port>
   ```

   Bevy 0.20 needs Tracy 0.14.1 tools; older ones cannot read the protocol.
3. Start the app with `TRACY_PORT` and `TRACY_SAMPLING_HZ=1000` (the 10 kHz default adds
   much overhead), or run `twin_startup.py --tracy-port <port> --symbols`.
4. Check with `ss -tnp` that the collector is connected to your process. Another Tracy
   client may hold port 8086 and move yours to the next one.
5. Check free disk space while the app runs, not only after it ends.

Bevy's per-system spans inflate gaps and make small systems look expensive. For
attribution close to the product, keep only schedule and application zones:

```sh
RUST_LOG="info,bevy_ecs::system::function_system=warn,bevy_ecs::schedule::executor=warn"
```

Compare only captures with the same filter, and never take FPS from them.

## Check the capture before you use it

- A zero exit of the collector is not proof. Require a successful CSV export and compare
  the file size with the reported payload plus framing (6-byte header, 4 bytes per block).
- Instrumentation failure, a parser error or a stalled export makes the window unusable.
  Look at a running export before you stop it.

## Read it

- Export with `../tracy-0.14.1/csvexport/build/tracy-csvexport`: `-u` for single events,
  `-e -u` for self times. Rows are grouped by source location; sort by `ns_since_start`.
- Select the settled window by its markers. Exclude screenshots and perspective changes.
- Main-thread schedule self time includes waits for workers. It is not executor overhead.
- Inclusive render and extraction schedules can hold a native `queue_submit` wait. Report
  that separately; it does not name a cause.
- `surface_acquire`, `surface_present` and the render-world handoff are different waits.
  The log names the present mode in use; a requested mode may not be supported.
- For CPU stacks inside one zone use `tracy_samples.cpp` with the zone's exact name and
  thread. Count once per `(tid, sample_index)`. Resolve addresses only against the captured
  ELF and its load map. JIT frames can break the stack, so inclusive counts may be low.
- GPU zones need timestamp support and have a query budget per frame. A missing span is
  missing evidence, not zero cost.

## Adding a span

Use a stable name and bounded fields. Identities, step numbers, times and counts as names
or fields create a new source location each time and ruin the capture; log them instead.

## Spans that exist

Enable `debug` spans only for a diagnostic run, by target.

| Question | Spans | Extra filter |
|---|---|---|
| Port exchange | `cosim_exchange_topology`, `_accumulate`, `_holds`, `_write`, `_diagnostics` | |
| Port write checks | `port_input_transaction_stage`, `_commit` | `lunco_port_core::ports=debug` |
| Modelica step | `modelica_dispatch_step`, `modelica_live_step_job`, `modelica_ordered_step_receipt`, `modelica_admit_step_result`; inside a job `modelica_admit_step_inputs`, `modelica_integrate_macro_step`, `modelica_collect_step_observables` | |
| Modelica construction | `modelica_live_construction_job`, `modelica_compiled_artifact_lookup`, `modelica_initial_observation`, `modelica_live_construction_commit` | |
| Scripts | `rhai_native_task_tick`, `rhai_user_scenario_hook`, `rhai_user_event_hook`, `rhai_mission_event_projection`, `rhai_prelude_scenario_driver`, `rhai_user_visualization_hook` | |
| Terrain sun visibility | `terrain_occlusion_coarse_traversal`, `_refinement`, `_bounds_miss`, `_exact_footprint`, `_point_sample` | `lunco_terrain_surface::occlusion=debug` |
| Celestial | `celestial_ephemeris_position`, `celestial_physical_inputs`, `celestial_physical_endpoint` | |
| Links | `link_collect_endpoints`, `link_snapshot_occlusion_inputs`, `link_evaluate_pair`, `link_terrain_line_of_sight`, `link_verdict_policy` | |
| Telemetry | `physics_telemetry_source_retention`, `physics_telemetry_channel_metadata`, `signal_scalar_history_tail_growth` | `lunco_usd_sim_telemetry=debug,lunco_signal=debug` |
| Async preparation | `async_preparation_job` | `lunco_core_runtime::async_work=debug` |
| USD projection | `usd_projection_plan`, `usd_projection_facts` and its children, `usd_projection_update`, `usd_visual_projection_batch` | `lunco_usd_bevy_stage::projection_plan=debug` |
| Twin and policy startup | `application_policy_*`, `twin_policy_source_prepare_offthread`, `twin_policy_activate` | |
| Scene tree | `entity_tree_gate_named_changes`, `_removals`, `_parent_changes`, `entity_tree_view_derive_worker` | |
| Telemetry catalog | `telemetry_catalog_patch_capture`, `_worker`, `_commit` | |
| Interface | `workbench_ui_pass`, `workbench_shell_render`, `workbench_panel_render`, `runtime_ui_policy_preparation`, `exposure_runtime_surface_facts`, `exposure_runtime_surface_projection` | |
| Shadows | `lunco_shadow_view_work` (CPU); GPU `lunco_shadow_shared_early`/`_late`, `lunco_shadow_camera_early`/`_late`, `lunco_light_depth/<pass>` | render diagnostics (on with `tracy`) |
| Materials | `shader_source_validate`, `shader_source_schema`, `lunco_shader_raster_prepare` | |
| Terrain | `terrain_tile_bake`, `terrain_derived_maps_bake_rows`, `terrain_derived_maps_assemble`, `terrain_restamp`, `globe_tile_mesh` | |

For replay differences use `RUST_LOG=info,lunco_modelica_worker::step_audit=debug`. It logs
the ordered inputs and outputs of each step. Equal hashes locate a difference; they do not
prove equal states. `trace` writes complete samples and can change scheduling.
