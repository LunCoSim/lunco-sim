# Tests that can fail

Read this when a scenario test compares two rigs, needs a control case, or observes a
tutorial. Method, runner and evidence: [`author-rhai-tests`](../../author-rhai-tests/SKILL.md).

## Checks

Take them from `prelude/auto_tests.rhai`. A check returns `""` or a message; collect all and
report once:

```rhai
let f = [];
f.push(t_range(s.tilt, 0.0, 5.0, "tilt at rest (deg)"));
f.push(t_moved(s.distance, 1.0, "rover travel"));
report_verdict(f, "LANDING LEGS", "LANDING_LEGS");
```

- **Show that something moved** (`t_moved`) and was measured (`t_present`). A vehicle that
  never ran and a hook that never fired look like a clean scene.
- `t_rel(a, b, tol_pct, what)` takes a percentage: `0.2` is 0.2 %.
- `if x != () { check }` hides a missing port. Wait for the port, then check it.
- Arithmetic on `()` throws, and the run ends without a verdict. Format logged numbers
  through a helper that accepts `()`.
- Stop a broken setup at once with `fail_fast`.
- A program that must fail is declared with `expect_script_fault(text)`, where `text` is a
  part of its message.
- For a scene that must fail to load, call `expect_scene_load_failure(path, detail)`
  before `load_scene(path)`, with its stable `twin://` or `lunco://` address.
- Keep `on_tick` short, one helper per phase: Rhai limits expression complexity.

## Two rigs, one contract

Put both in one scene and give them the same commands. Compare size and direction, and add an
independent bound, so that two equally wrong rigs fail. Examples: `drivetrain_parity`,
`ackermann_parity`, `six_independent_parity`.

**"The sides mirror" is also true for a rig at rest.** First assert that the driven side moved.

**Add a control case** with the mechanism off, and require its own expected response:
`rocker_bogie_nodiff`, `differential_rig_nodiff`. Tell the script which case it is
(`lunco:param:coupled`, read with `param`). Do not read it from the stiffness the test is
about. Check that the control changes the quantity that matters.

**Measure what rotation does not change.** `parts_attached` compares the distance of each
part to the vehicle before and after a drive, so wheels may spin, and a part left behind is
found without a list of names. `lint_selftest` is a scene wrong on purpose.

Read a battery's charge from its `soc_out` through an authored connection; do not add a
second state for the test.

## Tutorial observer

Attach it to the scene the lesson uses. Watch `cmd:*` events, the mission verdict and the
resulting motion. Never send the lesson's commands from the observer, and do not accept
`MISSION_COMPLETE` alone. A latched `SetPorts` is sent once; check the motion, not repeats.
