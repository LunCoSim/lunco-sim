# 33 — Modeling Spacecraft (Landers & Rovers) in LunCoSim

> Status: Active · Audience: engineers on vehicles, co-simulation and USD physics

A vehicle is a USD file, never a Rust type. Rust supplies parameterized behaviour that
any vehicle can use.

| Layer | Owns |
|---|---|
| USD | bodies, colliders, mass, joints, topology, wiring, model choice |
| Modelica | engines, propellant, power, thermal, control laws |
| Rust | solver, forces, joints, ports, wheel contact |

Step-by-step guides: [building vehicles](55-building-vessels-rovers-and-landers.md) and
the [`build-vehicle` skill](../../skills/build-vehicle/SKILL.md). Composition of several
domains: [34](34-scenario-and-multidomain.md). Lander propulsion and actuation:
[lander actuation](lander-actuation-modelica.md). Wheels, suspension and slip:
[53](53-usd-suspension-specification.md). Ports: [22](22-domain-cosim.md#the-port-surface).

## Body state and forces

- A body exposes position, velocity, attitude (`quat_*`, and `yaw`, `pitch`, `roll` in
  `YXZ` order) and body rates. It accepts world forces (`force_*`), body-frame forces
  (`force_local_*`), torques, mass, `inertia_xx/yy/zz` and `com_x/y/z`.
- Gravity is applied by the environment. An engine model outputs thrust only.
- Live mass, COM and inertia replace the authored values and stay in force when
  colliders change. Drive them together: burning propellant changes all three. Scalar
  inertia inputs are refused for a body whose tensor has cross terms.
- Without an authored mass, USD's rule applies: density 1000 kg/m³ over the collider
  volume. `physics:principalAxes` rotates the diagonal inertia into the body frame.
- Read a real USD value through `UsdRead::real`. UsdPhysics authors `float`, and a read
  that expects only `double` finds nothing and drops limits and drives.

## Joints

Fixed, revolute, prismatic, spherical and distance joints come from standard USD
physics prims. A `PhysicsD6Joint` is reduced to the joint that matches its free axes; a
combination without a match warns.

- Revolute joints have an `angle` port and prismatic joints a `displacement` port.
  Writing sets the drive target, reading gives the measured value.
- `PhysicsDriveAPI` stiffness, damping, target and `maxForce` keep their physical
  meaning. A target without gains moves nothing.
- `bool physxRigidBody:enableCCD = true` sweeps a thin, fast body. Without it no sweep
  happens; `physxScene:enableCCD = false` disables all.
- Gates: `prismatic_drive`, `prismatic_spring`, `native_force_drives`.

**Rocker-bogie differential.** Use a `PhysxPhysicsGearJoint` over the two rocker hinges
(`physxGearJoint:hinge0/1`) with an angular `PhysicsDriveAPI`. It drives the sum of the
two angles to the target, with the reaction on the chassis. Author the rockers'
`physics:diagonalInertia`. A rover whose rockers each stand on two feet already levels
itself, so the coupling shows no effect there; test it on `differential_rig.usda`.

## Wheels and drivetrain

Every wheel parameter is required. A missing one fails the wheel; Rust has no defaults.
One derived value exists: an omitted `physxVehicleWheel:moi` means a solid cylinder.
Raycast and jointed wheels read the same parameters and the same motor network.

- Each wheel wires its own command on its prim, for example
  `double inputs:drive.connect = </Rover.outputs:drive_left>`. There is no fallback by
  wheel order. The rover root declares its command outputs, so any number of wheels and
  any steering mode is possible.
- Skid, Ackermann, crab or independent steering is an authored program. Examples:
  `six_wheel_rover.usda`, `six_wheel_independent.usda`.
- Drive torque is solved by `DCMotor`, `GearRatio` and `AvianShaft` in Modelica. Tune
  those parts, not a joint's force limit.
- `RoverCommandAuthority` selects the source. The session's input acts only while the
  rover is possessed and no program is active. Gate: `modelica_drive_law`.
- `lunco:wheel:headingAxis` tilts the steering axis for a bike fork. Travel is
  `headingAxis × axleAxis`, so the two must not be parallel. Traction follows the
  contact plane, so a leaning wheel works; balance needs a controller. Gyroscopic
  precession of the wheel is not modelled.
- `forward_yaw_offset` in the drivetrain model aligns navigation's −Z forward with the
  real travel direction (−π/2 for a rover that drives along +X).
- A bound `PhysicsMaterialAPI` on a jointed wheel selects native rigid contact and turns
  the tire curve off. Such a wheel has no tire heat or contact endpoint, and wiring one
  fails.

**Losses and heat.** `GearRatio` loses power in both directions, and
`power_a_w + power_b_w = heat`. A wheel publishes `bearing_heat`, `brake_heat` and
`tire_heat` in W and `contact` (0 or 1). A stationary brake makes no heat. Connect these
to `HeatLoad` parts. Use `contact` as `ThermalConductor.conductance_scale`, so that a
wheel in the air does not heat the ground. Check with
`scripts/api/test_mechanical_losses.py`.

**Brakes.** A brake works across axle and housing within its torque limit, and cannot
move a sliding wheel. `set_physics_substeps(n)` and
`set_physics_joint_velocity_iterations(n)` (1 to 255) change solver effort, not grip.
Neither is needed in a normal scene.

## Sensors

A body's ports are ideal facts. Flight software should read sensors: `LunCoRaycastAPI`
samples one ray, and the Modelica models `IMUSensor`, `Altimeter` and
`AttitudeReference` convert raw motion and gravity into instrument signals. A missed ray
is invalid; it never becomes an altitude. There are no vehicle-specific sensors in Rust.

## Route driving

A route program accepts `inputs:cruise_throttle` in (0, 1], default 0.6, and
`inputs:arrival_radius` in metres, default 2.5. Cruise throttle is a drive limit, not a
speed. A route point may author `inputs:drive_direction` as +1 or −1.

A skid rover turns towards the point before it drives, and holds zero forward speed
while it turns. Reaching a trigger does not prove a settled arrival: a mission must also
measure speed, distance and drift after stopping. See
[waypoints in USD](waypoints-in-usd.md).

## Camera

`double lunco:cameraFollowHeight` on a vessel's `Controls` prim raises the camera focus
in metres, for example to the deck of a lander.

## Limits

- Results are the same on every computer for the deterministic solvers and ordered
  inputs ([62](62-deterministic-runtime-and-async-boundaries.md)).
- FMI 3 Co-Simulation import works on native hosts ([22](22-domain-cosim.md#fmi-boundary-and-conformance-claim)).
  FMU and SSP export are not built.
- A raycast strut force is capped at 100 kN as a numerical guard.
