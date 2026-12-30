# Ports, units and co-simulation faults

The exchange rules are in
[co-simulation](../../../docs/architecture/22-domain-cosim.md). The API value format is in
the [`lunco-api` README](../../../crates/lunco-api/README.md).

## Units and connections

- `lunco-port-core::ScalarPortContracts` owns the unit metadata of Modelica and FMU ports.
  Read `dimension_si`, `scale_to_si`, `offset_to_si`, `angle_power` and
  `relative_quantity` through `ReadPorts` or `ListPorts`. An unknown unit does not mean
  scale 1.
- Unit conversion comes before the authored gain and offset.
- Incompatible units give `cosim-connection-contract-invalid` and hold physics.
- A missing source sample stays pending; the target keeps its value until every source is
  there. `dropped_value = ()` means that nothing was written.
- An attempted value is `{ kind, value }`. Read `kind` first: `not_a_number`,
  `positive_infinity` and `negative_infinity` have no finite value.

## Fault codes

| Code | Read |
|---|---|
| `cosim-input-write-rejected` | The wiring report has the value and reason. The batch kept all old values; physics stopped before integration |
| `cosim-held-input-identity-invalid` | A held target has no unique nonzero `GlobalEntityId` |
| `cosim-native-force-range` | Body and rejected product or sum. State before it is unchanged |
| `cosim-joint-effort-order-invalid` | The joint's `PhysicsOrderKey` is missing, empty or duplicate |
| `physics-native-integration-range` | Body diagnostic, `clock_snapshot()`, `CosimStatus` and history: all stay at the last completed step |
| `physics-wheel-step-invalid` | `GetBrokenConnections.runtime_fault`, the carrier's `wheel_contacts`, and each wheel's `drive` and `shaft_speed`. Keep tiny values in scientific notation |
| `usd-rigid-body-mass-invalid` | Prim, property and value |
| `usd-stage-projection-reset` | A live stage unit or axis change; the admitted body is kept |

Scene teardown clears the fault. Presentation stays available for inspection.

## External FMUs

Read a `LoadFmu` participant through the same ports. `FmuParticipant.time_s` is always in
seconds and `communication_ticks` is its interval. `fmu_can_restore_state` is what the FMU
declares, not a qualification. `CosimStatus` lists USD participants only. See
[`lunco-fmi`](../../../crates/lunco-fmi/README.md).

## Check a mechanical change

- Pause: create real shaft motion first, then compare angle, speed and heat while an
  independent object moves. A wheel at rest proves nothing.
- During prescribed motion, existing holds stay but add no effort; new native force
  commands reject.
- On a free dynamic support check the support's reaction and the total momentum, not only
  wheel motion.
- After changing mass, inertia or centre of mass of a sleeping body, require a new
  response. An unchanged held value must still allow sleep.

## Gates

```bash
python3 scripts/api/test_simulation_core_contracts.py        # decoding, mass, priority, admission
python3 scripts/api/test_simulation_core_second_pass.py      # units, inertia, axes, holds, identity
python3 scripts/api/test_connection_nonfinite.py --port <port>   # overflow through Rhai and HTTP
python3 scripts/api/test_connection_transaction.py --port <port> # one stop tick, clean restart
```

The scene gates `authored_initial_velocity`, `planetary_flight_surface` and
`exact_body_position` cover initial motion, frame changes and position precision. The later core passes are listed in
[simulation core gates](../../author-rhai-tests/references/simulation-core-gates.md).
