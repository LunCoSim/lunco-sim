---
name: author-rhai-tests
description: >
  Write or review a LunCoSim test as a USD fixture with a Rhai observer and a
  verdict: behaviour, component, mission, HTML panel, pixel, determinism or
  requirement tests. Use for "add a test for this", "write a scene test", "the
  test is flaky", "how do I test a UI panel or a refused command", "check what
  the camera shows", or to decide between a Rhai and a Rust test. Not for
  running an existing check against a live app (test-via-api), parsing files
  (validate-assets), or writing requirements (sysml-requirements).
---

# Write a test with a verdict

## Choose the layer

If a test uses an authored asset or an observable behaviour, write it in Rhai beside
the asset and run it with the production binary. That the implementation is Rust does
not change this.

| Fact or behaviour | Source | Test |
|---|---|---|
| Prims, dimensions, materials, physics schemas | USD | Rhai scene test |
| Requirement, limit, traceability | SysML | Rhai verifier that reads the mounted report |
| Equations and model state | Modelica | Rhai observer on public ports |
| Sequence, policy, visual check | Rhai | Rhai |
| Pure maths, parser, serializer, generic lifecycle seam | Rust crate | Rust test with an inline or temporary fixture |

- Never name a repository or Twin asset in a Rust test.
- Do not copy a limit, path or parameter that SysML or USD already has. Read it, for
  example with `assets/scripting/tools/sysml_requirements.rhai`.
- Python only when Rhai cannot see the contract: a process exit code, packaging, or
  several processes. Say why in the review.

## Steps

1. Test the smallest useful part: one wheel, tank, joint, controller or mission phase.
2. Put the fixture in `assets/scenes/tests/` and the observer in
   `assets/scenarios/tests/`; a Twin keeps both in its own folder. Give each Editor
   fixture its own folder with one scene. `TEST_KIND` selects the runner: headless by
   default, `graphics`, `editor` or `render-contract`.
3. Prove the required result. Then [prove that the observer can fail](#prove-that-the-observer-can-fail).
   Add a refusal case when refusal or safe failure is itself a contract: malformed source,
   non-finite values, wrong units, stale edits, refused commands. Do not test that an old
   name is gone.
4. Order the work with the task tree, not with a numeric `phase` in `on_tick`.
5. Report structured evidence (name, measured value, unit, criterion, pass or fail) and
   exactly one final verdict with `report_verdict` from the `auto_tests.rhai` prelude.
6. Run the narrowest gate.

```bash
"$LUNCOSIM_BIN" test --list                                   # discovery resolves the scene
./scripts/run_scene_tests.sh --no-build --exact <scene>       # -j 1 to look into ordering
./scripts/run_editor_scene_tests.sh --exact <scene>           # window tests
```

A Twin registers its cases in `twin.toml` and runs them with
`"$LUNCOSIM_BIN" test-twin --twin <folder>` (`--case TEXT`, `--jobs N`,
`--case-timeout SECS`, `--logs DIR`). Do not hide a case behind an environment variable.
See [verification cases](../sysml-requirements/SKILL.md#run-every-verification-case-of-a-twin).

### Prove that the observer can fail

A test that sees only good runs may be blind. For each mission verdict (landing, catch,
docking) add one case that breaks the physics on purpose, such as a quarter of the thrust
or engines that do not light:

1. Reference the real scene from a thin test scene and override one parameter there.
2. Run the same observer script, with a parameter that says which outcome to expect.
3. Pass only when the observer reports the failure.

Do not copy the scene or the script.

## Order a test with tasks

Use `seq`, `once`, `wait_until`, `check`, `sel` and named `Fn("callback")` leaves.

- Prefer `wait_for` or `wait_for_from` when the owner publishes an event. `wait` counts
  simulated time.
- For a sequence that can be interrupted, put a cheap guard in `reactive_seq`.
- `task(me, ctx)` only builds the tree and has no `this`. Use `this` in the step closures
  or `on_start`.
- Keep one `on_tick` only as a watchdog that names the condition that timed out.
- **Waiting for worker threads** (terrain, shaders, assets): use `t_progress`, and fail
  only after real time without change. A headless run does not run at real time, so
  simulated seconds can pass before a worker answers. Where nothing reports progress, keep
  `timestamp()` and compare `.elapsed`. In a headless run `wall_elapsed_s` counts
  simulated time. `shape_under_shape_lint.rhai` is the example.

## Traps

- **State maps are copied.** A helper that changes a map must return it, and the caller
  must assign it to `this`. In a script method use `this` and call `this.finish(...)`.
- **One final verdict.** Latch it so stop hooks cannot send a second one, and stop all
  queries after it. A milestone must not send a final PASS.
- `find_path` returns a negative id for a missing prim: wait for `find_path(path) >= 0`,
  not for `()`.
- Keep document, generation and admission ids unsigned. Use `()` for "no document", not a
  negative number, and compare ids exactly.
- **Tick order.** On tick k the scenario runs before physics: the clock reads k·dt, and
  physics state is from (k−1)·dt (`clock_snapshot().physics_elapsed_s`). A port write on
  tick k acts in step k+1 and shows on tick k+2. `physics_clock_alignment.usda` is the gate.
- `on_start` sees tick 0 and the first `on_tick` sees tick 1. Do not subtract a start tick
  or step clocks to prepare a scene.
- **Contacts.** `support_footprint_count` counts declared probes. Use
  `support_contact_count` with `support_sample_tick`; `null` means no evidence. Check
  `collider_present` and `collider_source_paths` for the live body, and
  `contact_debug(body, other).parts` with a real `normal_impulse` for the part that
  touches.
- **Faults.** A terminal fault ends stepping. Declare `expect_runtime_fault(kind)` first.
  To assert after a fault, run a presentation observer with `run_authored_scenario` or
  `wait_for_authored_verdict` from `scripts/api/runtime.py`, and require its verdict and
  assertion count.
- **Programs that fail.** A program of the scene that does not compile, or whose function
  or task leaf ends with an error, fails the test also after PASS. The runner names
  program, line and message. Declare a fault the test causes with
  `expect_script_fault(text)`; a declared fault that never comes fails too. A task tree
  that ends in a plain failure is no fault.
- **Asynchronous facts.** Match the exact generation or revision, never the elapsed time.
  A scenario that needs them to start declares `simulation_dependencies(...).required_inputs`.
- **Declare reads.** Name queried bodies in `entity_reads` and queries in `query_reads`.
- Model variables are read-only. Read `ModelicaVariables.values` and output ports; change
  them with typed commands.
- A bare `scripts/probe.rhai` is searched beside the layer and then in the Twin root;
  `./scripts/probe.rhai` only beside the layer.
- A scene run has its own `LUNCOSIM_CONFIG` and no saved state.

## Useful evidence

```sh
"$LUNCOSIM_BIN" test --scene S --record-signals /World/Rover.position_y,/World/Hoist.force \
  --signals-out run.csv --signals-window 48.5,51
"$LUNCOSIM_BIN" test --scene S --check-overlaps --overlap-allow allowed.txt --overlap-out overlaps.json
```

- **Signals**: one row per fixed step, also when the test fails. A port that does not exist
  ends the run at the start. Recording does not change the verdict.
- **Overlaps**: compares drawn meshes of parts that move against each other and fails above
  5 mm (`--overlap-depth`, `--overlap-every`). In the allow file `/A` leaves out a subtree
  and `/A /B` a pair; write the reason after `#`. Allow only what is built that way. A part
  wholly inside another is not found.
- **Log**: `query("LoggedWarnings", #{ after: cursor })`; also require `dropped == 0`. See
  [logged warnings](../test-via-api/SKILL.md#read-the-logged-warnings-and-errors) and
  `clean_start_warnings.rhai`.

## Review

- Does the test load the real source and read limits from it?
- Does it fail for the right reason, with a named diagnostic and no crash?
- Are units, frame, camera, clock and seed explicit where they matter?
- Is f64 kept, with f32 only at a named render or schema boundary?
- Did the production binary give a real verdict? `--validate` is not one.

## References

- [UI, window and pixel tests](references/ui-and-pixel-tests.md): read when the test looks
  at an HTML surface, a panel, a window command, or rendered pixels.
- [Determinism](references/determinism.md): read when you compare runs, refresh the
  reference, or change stepping.
- [Simulation core gates](references/simulation-core-gates.md): read when you change
  physics input, joints, tires, mass or Modelica exchange in the engine.
