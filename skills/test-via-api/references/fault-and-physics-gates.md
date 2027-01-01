# Fault, physics and projection gates

## Terminal runtime faults

- `RuntimeFaults` stops `Time<Physics>` and leaves `Time<Virtual>` running for diagnosis.
  The faulty scene never resumes in place.
- `SceneTeardown` clears only that scene's fault and holds. A replacement scene is a new
  transition: submit it and check its admission. A separate process cannot prove recovery
  in the same process.
- The scene runner stops at a terminal fault. `expect_runtime_fault(kind)` declares an
  expected one; any other fails at once.
- An error of a program is not a terminal fault: the scene runs on. The runner still fails
  the test, unless `expect_script_fault(text)` declares it.
- Do not add automatic repair, retry, restart or fault clearing.
- A windowed negative fixture also checks the "Simulation stopped" or "Presentation
  stopped" error in Recent Events with subject, kind and cause. It appears once per scene.
- `ReplaceSource` on a root that cannot compose validates the candidate first. A valid one
  leaves the failed scene stopped until the user chooses Load Scene in Recent Events.

Rust regressions: `terminal_runtime_fault_pauses_physics_until_cleared` (`lunco-physics`)
and `fault_then_scene_reload_can_admit_a_replacement_runtime` (`lunco-usd-sim`).

## Where bad numbers are rejected

- The USD projection rejects a malformed authored transform before ECS.
- The `lunco-usd-avian` bridge rejects a finite pose that f32 cannot hold, with a named
  fault and `PhysicsHolds::SAFETY_FAILURE`.
- A `Raycast` or `GroundHeight` query from such an origin returns `{hit:false}` and is not
  a fault.

Do not repeat these guards in sensors, terrain or vehicles.

## Gates

| Contract | Command |
|---|---|
| Failed Modelica assertion with a fixed step | `scripts/api/test_fixed_step_assertions.py --port <port> --output <dir>` |
| Solver profile advice and restore | `scripts/api/test_physics_solver_profile.py --port <port> --log <path>` |
| Modelica output drives a mobility root; zero inertia refused | `scripts/api/test_vehicle_program_outputs.py --port <port> --output <dir>` |
| Modelica and native vehicle on one prim | `scripts/api/test_native_vehicle_projection.py --port <port> --twin <path> --subject-path <prim> --minimum-support-contacts <n> --output <dir>` |
| Selected-light response in pixels | `scripts/api/test_directional_light_response.py --port <port> --output <dir>` |
| Duplicate port owner lint | `./scripts/run_scene_tests.sh --no-build --exact port_owner_collision` |

- A started model does not prove that the native vehicle was projected: require real
  wheel-support contacts.
- Recompiling a model holds fixed execution, so a simulation observer cannot see the
  output disappear. Assert state revisions and the resulting output.
- Real throughput of the Time menu is measured in
  [`inspect-simulation`](../../inspect-simulation/references/time-rate.md). Repeated API
  requests wake the window and hide the defect.
- The scene runner passes the maintained determinism reference
  (`LUNCOSIM_DETERMINISM_REFERENCE` overrides it). A missing file is a harness error, and a
  mismatch must stay visible. See
  [determinism](../../author-rhai-tests/references/determinism.md).
