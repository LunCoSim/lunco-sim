# Verification gates

Read this to choose the smallest gate for a change in Modelica code, models or
wiring. Set `LUNCOSIM_BIN` to the production binary and use a free port you own.
Require the authored verdict; an accepted launch is not a pass.

## Scene gates

```bash
"$LUNCOSIM_BIN" test --api 4275 --scene scenes/tests/modelica_initialization_network.usda --max-ticks 300 --readiness-timeout 100
"$LUNCOSIM_BIN" test --api 4275 --scene scenes/tests/modelica_initialization_failure.usda --max-ticks 300 --readiness-timeout 100
"$LUNCOSIM_BIN" test --api 4261 --scene scenes/tests/modelica_observation_failure.usda --max-ticks 120 --threads 1
```

The first needs solved outputs. The other two pass only with their declared terminal
fault and a process that survives.

| Change | Scene in `assets/scenes/tests/` |
|---|---|
| Source selection, replacement, retirement | `modelica_source_target` |
| Mixed rates, pause, speed, explicit steps | `shared_simulation_step`, `modelica_initialization_network` |
| Function-only library reference | `modelica_function_only_dependency` |
| Generated boundary drawing | `generated_boundary_graphics` |
| Plume models | `rcs_feed_starvation`, `rocket_engine_plume_defaults` |
| Camera, transmitter and radio network | `powered_equipment_assembly` |

```bash
python3 scripts/api/run_headless_scene_test.py --port <free-port> --log <log> --timeout 60 -- \
  --scene scenes/tests/powered_equipment_assembly.usda --verdict-channel POWERED_EQUIPMENT \
  --max-ticks 1200 --threads 1
```

## Scenarios on a running host

Attach these with `RunScenarioAsset` from `lunco://scenarios/tests/`, or use the
editor runner:

```bash
LUNCOSIM_EPHEMERAL_SETTINGS=1 LUNCOSIM_ISOLATED_RUN=1 \
python3 scripts/api/run_editor_scene_test.py --port 4261 --timeout 90 \
  --scene scenes/fixtures/usd_query_api/site.usda \
  --scenario lunco://scenarios/tests/modelica_scoped_input_defaults.rhai --log <log>
```

| Change | Scenario |
|---|---|
| Execution in general | `modelica_execution_smoke` |
| Input defaults and isolation | `modelica_scoped_input_defaults` |
| Class names, `within`, targets | `modelica_class_identity`, `modelica_class_compile` |
| Source text and encoding | `modelica_source_encoding` |
| Type aliases, arrays | `modelica_type_prefixes`, `modelica_initialization_arrays` |
| Parameter edits | `modelica_parameter_contracts` (windowed; pass `params.no_document_entity`) |
| Controller inputs, authority | `modelica_controller_inputs` (`params.source`, `params.source_uri`) |
| Units and bounds of runs | `modelica_run_metadata`, `modelica_compiled_metadata` |
| Run bounds, limits, events | `modelica_run_bounds_admission`, `modelica_output_budget`, `modelica_batch_events` |
| Run ownership | `modelica_run_admission_isolation` (two scratch documents, UI host) |
| Saved history | `modelica_artifact_history` (seed session, then a fresh restore session) |
| Duplicate, save scope, checkpoint, lint | `modelica_duplicate_lifecycle`, `modelica_save_all_scope`, `modelica_editor_checkpoint`, `modelica_lint` |

`modelica_duplicate_lifecycle` needs a UI host with Application lifetime. Pass its
fixture as `RunScenarioAsset.scene_asset` and leave `owner_twin_id` out.

For run ownership also replace a Twin with one run active and one queued: both must
end `Cancelled`, the new Twin's plot must receive nothing, and an
application-owned run must survive.

## Drivers in `scripts/api/`

Add `--output <directory>` where shown; the model drivers also take `--headless`.

| Driver | Proves |
|---|---|
| `test_model_physics.py --output` | Energy, PID, connectors, cold package admission |
| `test_mechanical_losses.py --output` | Transmission, bearing and stored heat |
| `test_storage_power.py --output` | Storage, powered equipment, RF, invalid configurations |
| `test_propellant_mass.py --output` | Tank mass properties through uneven depletion |
| `test_lander_power.py --output` | Lander power loss and recovery |
| `test_solar_temperature.py --output` | Panel temperature feedback |
| `test_modelica_initialization_receipt.py --output` | Initialization receipt and its retirement |
| `test_twin_modelica_namespace_startup.py --artifacts <new-dir>` | Twin namespaces at startup |
| `test_simulation_core_second_pass.py --case modelica-lifecycle` | Classes, siblings, typed edits, saves |
| `test_simulation_core_fifth_pass.py --case modelica --port 4943` | Failed and ambiguous runs, pause |
| `test_asset_resource_renames.py` | File and folder renames |

Model checks do not prove vehicle wiring. Run the vehicle's own scene gate too, and
measure solver preparation and step cost separately.
