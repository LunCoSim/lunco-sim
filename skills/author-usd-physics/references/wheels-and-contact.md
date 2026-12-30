# Wheels and contact

Read this for tires, soil contact, brakes, wheel visuals and vehicle acceptance.
Wheel parameters and mounting are in
[`build-vehicle`](../../build-vehicle/SKILL.md).

## Two wheel realizations

| | Raycast | Physical |
|---|---|---|
| Owner of ground contact | `PhysxVehicleWheelAPI` support query | a cylinder collider and native contact |
| `PhysicsRigidBodyAPI` | must not be present | required, with a standard revolute joint that targets the wheel |
| Enabled collision | must not be present; an explicit `false` may override an inherited collider | required, both APIs on the collision geometry |
| Grip | the vehicle tire curve, independent of collider materials | native Coulomb contact from the bound physics material |

`raycast-wheel-collision-contract` and `physical-wheel-collision-contract` are
errors. Never add the shared slip force to a physical wheel that has a bound
physics material. Both realizations read the same motor, gearbox and shaft
network, so verify both with the `drivetrain_parity` gate after any change to
their shared projection.

## Axes and geometry

The mechanical axle, the authored body pose and the geometry basis are three
different things ([contract](../../../docs/architecture/21-domain-usd.md)).

- Mesh points stay in their authored frame. They must not get a cylinder-axis
  rotation. Check collider bounds and joint axes before comparing a mesh wheel
  with a cylinder, after load and after a live edit.
- For a raycast wheel, travel is `lunco:wheel:headingAxis` cross the cylinder
  axle, transformed by the mount. Collinear axes are invalid. Align front and
  rear station names and the drivetrain `forward_yaw_offset` with it: navigation
  uses −Z at zero offset, +X is −π/2. Verify departure physically.
- Prefer cylinders or raycast contact for tires and keep tread meshes visual.
  `wheel-mesh-rolling-contact` is a warning only; qualify a retained mesh by
  rolling, slip and penetration. Gate: `wheel_collider_lint`.
- A separate wheel visual is one centred `purpose = render` child and a proxy
  hidden with `proxyVisibility`. Overlapping or ambiguous render roots are
  rejected. Gate: `wheel_render_root`.

## Materials, tires and soil

- For rigid contact bind a `Material` with `PhysicsMaterialAPI` through
  `material:binding:physics`. A wheel attachment's `tire` relationship must
  resolve to `PhysxVehicleTireAPI`; a physics material is not a replacement.
- Low-speed slip regularization uses the standard `PhysxVehicleAPI` fields; see
  [the suspension specification](../../../docs/architecture/53-usd-suspension-specification.md#stage-units-and-tire-slip).
- Lunar ground that rovers drive on references
  `lunco://components/terrain/soils/lunar_regolith.usda` from its
  `LunCoTerrainAPI` prim. With the standard regolith tire, contact then runs
  through `LunCo.Mobility.RegolithWheelContact`. Ramps and decks stay rigid.
  Gate: `rover_lateral_grip`.
- Physical brakes are a native zero-speed motor with the authored torque cap. Do
  not add a second spin-down torque.
- An invalid wheel inertia or material value names the wheel or material and the
  field in Recent Events and holds physics. An accepted document edit does not
  prove native admission.

## Stability acceptance

Lint finds free bodies; it cannot prove that a rover stays upright. Run a scene
that settles the vehicle, drives it through its authored controls and reports
travel, enough samples, maximum tilt, missing or displaced parts, and any domain
output that belongs to the acceptance (solar power, battery).

If all driven wheels reach the friction limit and the centre of mass is high,
the launch pitch is physical. Inspect the force height and
`physics:centerOfMass`, correct the mass distribution and run again. Do not
raise the tilt allowance or change the solver.

`physics_acceptance` has `sample`, `contact_report`, `contact_acceptance`,
`joint_distance_acceptance`, `motion_acceptance`, `settling_acceptance`, and
`system_evidence`/`system_acceptance`, which keep readiness and binding failures
visible beside the measurements. Do not add a vehicle-specific helper.

## Handling

`planar_motion(entity, axle_offset_m)` reads body-frame speeds, yaw rate and the
sideslip of a point on the forward axis.
`handling_window`/`handling_add`/`handling_summary` average them into yaw ratio,
sideslip and pivot offset; `heading_change_deg` measures wander.

`lunco://scenarios/tests/vehicle_handling.rhai` runs straight, steady-turn and
braking phases on the vehicle named by its program's `rel inputs:subject`. The
program authors the manoeuvre and limits as `double inputs:` values
(`axleOffset`, `wheelbase`, phase throttles and times, `min*`/`max*`) and
`string[] inputs:expectedFailures` for a negative case. Measure on open,
representative ground, set limits from the measurement with margin, and pair the
gate with a negative fixture such as `crater_cup_comet_low_grip`.

## Impact outside a contact model's validity

Wire the collision prim's `contact_approach_speed` into
`LunCo.Sensors.ContactSpeedEnvelope` and author its positive
`maximum_speed_mps`. Its `exceedance_ratio` drives a latched event; Rhai then
calls `PauseSimulationObject`. This speed is a validity limit, not a crash rating
or an absorption capacity. Gate: `contact_impact_pause`, with a lower-speed
negative control.

A rigid body aggregates all its shapes; a collision prim reports only its own.
With all native shapes removed, its contact ports are absent. Gate:
`part_contact_sources`.
