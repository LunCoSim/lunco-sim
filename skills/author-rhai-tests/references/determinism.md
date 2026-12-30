# Determinism

One reference holds for every computer:
`scripts/tests/fixtures/deterministic-physics-reference.json`. A difference in the last bit
is a fault. The rule and the owners are in
[deterministic runtime](../../../docs/architecture/62-deterministic-runtime-and-async-boundaries.md).

## When a run differs

1. `scripts/check_portable_math.sh`: a standard-library `sin`, `powf` or `exp` in
   simulation code.
2. A script that uses `**` instead of `pow(x, y)`.
3. A kernel chosen by processor type, or worker completion order that decides state.
4. The BDF solver: it is marked not deterministic.
5. `scripts/check_same_bits.sh` imitates another computer on this one.

## How the comparison works

`"$LUNCOSIM_BIN" test --determinism-reference PATH` serves typed rows to the Rhai test. The
test selects the profile, asks only for the rows it needs, and compares physics, Modelica,
articulated and final checkpoints with `numeric_tolerance=0`. It also changes one row on
purpose and requires a mismatch. Do not collect a state trace, parse logs or compare JSON
outside.

```sh
scripts/test-deterministic-physics-profiles.sh      # every profile; the .ps1 file on Windows
```

- Match subjects by stable USD facts. Leave out entity ids and wall time.
- Vary `--tick-hz` or `--jitter` to test update cadence. `clock_snapshot().fixed_dt_s` is the
  physics step. Also run `modelica_initialization_network` at another cadence.
- Record the pool width from `clock_snapshot().physics_compute_threads` with
  `physics_profile_known=true`. `--threads 0` does not tell you.
- A repeat compares the same evidence, not only a zero exit code.

## Refresh the reference

Only for an intended behaviour change:

1. Show the fault, and trace the difference to authored inputs and equations.
2. Capture with `scripts/capture_deterministic_physics_reference.py` into a separate file.
   Keep profile inputs, ticks, identities, zero tolerance and the mismatch check.
3. Require complete agreement across pool widths and jitter.
4. Replay every profile without instrumentation.
5. Report the change and the binary that was used. Agreement of two runs does not mean that
   the earlier trajectory was kept.

## Stepping and startup

- `shared_simulation_step` covers manual steps: exact cycles, frozen clocks, kept pause and
  rate, and refusal of zero steps or steps while running.
- Startup stays at tick 0, with no elapsed fixed time, until the readiness gate opens. Never
  advance a clock to prime an exchange.
- For the order of several actors, attach scenarios to separate hosts and assert the handoff
  in Rhai.
- World-bound `RunRhai` requests run one per update in order. Test an owner-only hook through
  its real owner, and its refusal from outside.
