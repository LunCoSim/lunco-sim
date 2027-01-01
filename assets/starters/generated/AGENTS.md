# Agent guide for this Twin

This Twin was created from the LunCoSim `generated` starter.

| Part | File |
|---|---|
| Shapes, places and scenes | `tools/build/scenes.rhai` |
| Scenes (generated) | every `.usda` in `scenes/` |
| Verification | `twin.toml`, `scenarios/tests/` |

- **Never edit a file in `scenes/`.** Change `tools/build/scenes.rhai`, run `sh build.sh`, and commit both.
- `LUNCOSIM` names the program for `build.sh` and `test.sh`; without it they use `luncosim` from the `PATH`.
- Keep build scripts in `tools/build/`. A `.rhai` file directly in `tools/` is a library of the running simulation.
- Continuous dynamics belong to Modelica, sequences to Rhai, parts and wires to USD.
- Every change keeps `sh test.sh` passing, and the negative case stays meaningful.
