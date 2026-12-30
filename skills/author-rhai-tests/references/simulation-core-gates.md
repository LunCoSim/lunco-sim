# Simulation core gates

Run the one that covers your change, with `LUNCOSIM_BIN` set to the built binary. Python
only prepares unsaved fixtures and the process; every verdict is Rhai. Fixture files must
stay unchanged. Use `--case` to run one part.

| Script in `scripts/api/` | Covers |
|---|---|
| `test_simulation_core_contracts.py` | Command decoding, mass tensors, mount precision, input priority, parameter replacement, admission errors |
| `test_simulation_core_second_pass.py` | Live stage units, invalid mass and inertia, retired holds, actuator axes, compound transforms, API identities |
| `test_simulation_core_third_pass.py` | Modelica save, compile and reset outcomes, busy targets, interleaved commands |
| `test_simulation_core_fourth_pass.py` | Initialization, run control, input priority, live frames, low loads, precision |
| `test_simulation_core_fifth_pass.py` | Independent actuator quantities, sleeping mass changes, joint seating, live centre of mass, moving supports; `--case tires-subnormal` for tiny drive torques |
| `test_simulation_core_sixth_pass.py` | Accumulated increments, combined force and gravity, material failure, revolute swing and twist, scoped pause, prescribed receivers, Modelica receipts, tiny rotors |

Related scene gates:

- `connection_units`: a refused connection keeps native mass, headless and windowed.
- `connection_transaction`: a refused sample changes no companion target and stops
  integration.
- `modelica_variable_projection`: snapshots stay while paused.
  `modelica_variables_missing`: the expected fault `modelica-variables-missing`.

A negative wheel or joint case must see the owner's structured fault and the Error event
while the application stays available. An authored change of body mode projects again and
retires old input leases, so send a new intent.
