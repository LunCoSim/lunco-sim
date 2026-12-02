# Rumoca upstream switch — open failures (2026-11-29)

All Rumoca packages pin upstream
[CogniPilot/rumoca](https://github.com/CogniPilot/rumoca)
`c4450c80142209756ac2fd489e57bb408e1ee09f` (0.11.0), replacing the
LunCoSim fork pin `b5403af2a4a9ddae2422d1e215f8ec024a323099`. The workspace
compiles with no API changes.

## Evidence

Every failure below reproduces identically on the previous fork pin, so none
was introduced by the switch:

- Unit tests (`-p` lunco-modelica-{api,assets,ast,compiler,core,document,
  execution,index,runner,runtime,solver,source-roots,telemetry,worker},
  lunco-sysml-modelica, lunco-mobility, lunco-scene-validation): the same 9
  failures on both pins.
- Production scenes (`target/debug/luncosim test --scene … --threads 1
  --jitter 0`): 17 of 30 Modelica-related scenes pass; the same 13 fail on both
  pins with identical verdict details (for example, bit-identical rover
  coordinates in `descent_lander_runtime`).

## TBD — unit tests

| Test | Failure | Owner (preliminary) |
|---|---|---|
| `lunco-modelica-compiler` `checked_interface_owns_conditional_presence_units_bounds_and_state_observables` | ToDae: "DAE provenance references an unknown source" | Rumoca: `Session::set_structural_overrides` keeps the cached planning tree whose source map lacks the override source |
| `lunco-modelica-compiler` `compiled_source_identity_includes_rumoca_structural_override_bytes` | same | same |
| `lunco-modelica-worker` `structural_bindings_compile_before_tunable_lowering_and_keep_cache_variants` | same | same |
| `lunco-modelica-core` `resolve_requested_class_handles_qualified_leaf_unknown_and_ambiguous` | quoted identifier `'A.B'` split at its dot | LunCoSim: uses quote-unaware `rumoca_core` path helpers; `lunco_modelica_ast::modelica_path_parts` is quote-aware |
| `lunco-modelica-core` `inherited_icon_uses_the_declaring_scope` | `extends Base` ignores enclosing `import Base = Imported` | LunCoSim `rumoca_adapter` lexical walk does not ask enclosing scopes (Rumoca answers per class import map) |
| `lunco-modelica-assets` `index_uses_resolved_ports_and_reports_invalid_declarations` | `extends Missing` indexed as Resolved | LunCoSim `rumoca_adapter::component_declarations` accepts members when a base is unresolved |
| `lunco-modelica-core` `snapshot_rejects_invalid_types_and_tracks_session_revision` | asserts `Arc` identity of repeated captures | Test asserts the retired fork query's cached `Arc` |
| `lunco-modelica-worker` test `sim_options_are_built_only_by_the_canonical_builders` | `SimOptions::default()` in `worker/cache/prepared.rs` unit test | LunCoSim test fixture |
| `lunco-scene-validation` `composed_test_sources_use_prepared_asset_context` | fixture writes `assets/.cache/...`; shared cache is `~/.lunco/cache` | LunCoSim test fixture |

The three "DAE provenance references an unknown source" failures were fixed on
2026-12-02 in the LunCoSim Rumoca fork: a strict compile maps the session's
current structural-override sources instead of the planning tree's old map.

## TBD — scene gates

`luncosim test --list` (and therefore `scripts/run_scene_tests.sh`) fails:
`dynamic_reference_composition/initial_allow.usda` references
`twin://dynamic_reference_composition/…`, but its `twin.toml` declares a
`uuid`, so the Twin's logical identity is `uuid-…`.
`initial_usd_composition_default` has the same pattern.

| Scene | Failure |
|---|---|
| `cosim_chain` | Python amplifier did not publish the expected gain-scaled signal |
| `modelica_drive_law` | gate could not acquire manual authority |
| `modelica_source_target` | `SourceLibrary.mo` contains no runnable class (terminal fault) |
| `modelica_telemetry_replacement` | editor test (`TEST_KIND = "editor"`); was run headless, rerun windowed |
| `connection_units`, `modelica_runtime_contracts`, `simulation_core_contracts`, `simulation_core_contracts_z_up`, `simulation_core_third_physics` | no verdict within 36000 ticks |
| `battery_empty_actuator` | Rhai `on_tick`: "Length of string too large" |
| `simulation_core_mass_invalid`, `simulation_core_mass_units_invalid` | fail during scene preparation; confirm whether they are standalone tests or negative fixtures once `--list` works |
| `descent_lander_runtime` | descent/deployment/course did not finish in 480 s |
