# Scene environment and clock

Read this for gravity at a site or in orbit, step rate, substeps, teardown and
clock faults.

## Gravity edits

A live magnitude or direction edit takes effect without a reload. An invalid
value reports `usd-physics-gravity-invalid` in Recent Events and holds physics
with the last valid environment. Gate: `simulation_core_fifth_gravity.rhai`.

## Gravity at an anchored site

`SiteAnchor` selects surface gravity but does not load the celestial body. Three
things must exist:

1. `GeodeticAnchor.body` matches the composed body's `CelestialBody.ephemeris_id`.
2. That body has a `GravityProvider`.
3. Each dynamic body has its `GravityBody` link.

Until then physics is held under `site-gravity-source`
(`clock_snapshot().physics_hold_reasons`) and `GetReadiness` is not ready. The
flat `PhysicsScene` vector is not a fallback. A loaded scene that cannot supply
the body reports `site-anchor-celestial-body-missing` in `RuntimeDiagnostics`;
lint reports the same rule, and `site-anchor-body-invalid` for a zero or
malformed ID. Treat it as a scene or readiness error, never as zero gravity or a
drivetrain defect, and fix it before tuning forces.

## Step rate

```usda
def PhysicsScene "Physics"
{
    custom uint physxScene:timeStepsPerSecond = 1000
}
```

Fixed ticks per simulated second: default 60, admitted `1..=10000`. Raise it for
stiff joints or fast control loops. Physics, Modelica communication periods
(whole ticks), FMUs, telemetry and Rhai `dt()` follow it. It is selected once at
load; a live edit does not change a running scene. Every `PhysicsScene` that
authors it must agree, otherwise the load faults with `simulation-rate-invalid`
(lint: `physics-scene-step-rate-invalid`). Gates: `simulation_rate`,
`simulation_rate_invalid`.

## Substeps

`uint lunco:physics:substeps` on the `PhysicsScene`, with `LunCoPhysicsSceneAPI`
applied, splits each tick into 1 to 64 solver substeps; the standard is 8. More
help stiff joints and long chains, cost proportionally more, and do not change
the tick that controllers and Modelica see. A live edit applies from the next
tick; teardown restores the standard. Values must agree; an invalid one is not
applied (`physics-scene-substeps-invalid`). Gate: `physics_substeps`.
`clock_snapshot().physics_substep_dt_s` reads the result.

## Admission before the first step

Joints, bodies, mass and inertia are prepared while the fixed clock is held. Check
their initial values without advancing the clock. Never prime a physics tick to
make a body ready.

## Teardown and the clock

- Teardown clears physics holds, manual step control, the rate (back to 1×), the
  leftover fixed time and scene-keyed input state.
- `SimTick` and elapsed fixed time continue across scenes; the new mission epoch
  starts at the current tick, and cycles wait until the new scene is ready.
- Do not add an asset-local pause flag. The incoming scene owns its readiness.
- Order and scope:
  [scene lifecycle](../../../docs/architecture/61-scene-lifecycle-and-teardown.md).

## Clock divergence after a scene change

Inspect the previous scene's **first** runtime fault and the last native step. A
rejected co-simulation input can stop a fixed cycle before the solver runs.

```bash
python3 scripts/api/test_connection_transaction.py --port <free-port>
python3 scripts/api/test_simulation_core_sixth_pass.py --case numeric-overflow --port <free-port>
```

The first checks that the stopped world keeps its last completed time and the new
world steps normally. The second checks a rejection inside the solver, where
finite forces and gravity overflow together.

## Drawn poses

The window draws the last completed pose, interpolated between two steps. Do not
judge solver state from a frame; read the ports.
