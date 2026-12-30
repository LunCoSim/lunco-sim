# Wheels and drivetrain

Read this for wheel realizations, suspension, axle inertia, overload protection,
drive laws or live tuning. Contact, tire and soil rules:
[Wheels and contact](../../author-usd-physics/references/wheels-and-contact.md).

## The mechanical network

`DCMotor.mo` solves winding current, back-EMF, torque and heat. Its torque crosses
`torque.usda` into `GearRatio.mo` and `AvianShaft.mo`. A physical wheel applies it
across its hinge; a raycast wheel uses it in the contact-plane spin equation:

```
F_long = clamp(k_slip · (ω · radius − v_forward), −μN, +μN)
ω̇ = (τ_motor + τ_brake − F_long · radius − c_bearing · ω) / I
```

There is no motor curve in Rust and no copied speed limit.

- `physxVehicleWheel:dampingRate` (bearing and rolling drag) is a property of the
  hub and must be authored.
- `physxVehicleWheel:moi` is the inertia of the whole tire and drivetrain assembly.
  Omitted, it is ½·m·r².
- A locked wheel holds its contact patch within grip and brake torque; see
  [`ParkingHold`](../../../crates/lunco-mobility/README.md#drivetrain-ownership).

## Smallest axle inertia

Motor and physics exchange values once per step, so a light axle overshoots. With
the motor and gearbox `inputs:` and step `dt` in seconds:

    c = ratio² · stall_torque / (no_load_speed · resistance_scale · eta)

`physxVehicleWheel:moi` must exceed `c·dt` on a raycast wheel and `c·dt / 0.618` on
a physical one. It does not ring from `4·c·dt` and `6.75·c·dt`. The shipped 0.9 N m,
2400 rad/s, 200:1, 85 % drivetrain at 60 steps per second has `c·dt` = 0.294 kg m²,
so the limits are 0.294 and 0.476. `--validate` reports `axle-inertia-too-small` with
the minimum.

## Suspension

A raycast suspension needs `physxVehicleSuspension:travelDistance` beside spring,
damper and `lunco:suspension:restLength`. Travel is the maximum compression from the
uncompressed hub, in `[0, restLength]`. The native solver enforces the stop.

- Never add a wheel collider or clamp the drawn hub to hide overtravel.
- After changing a suspension test nominal support, impact travel, contact loss and
  coupled pause.
- A stop needs a solver island on one endpoint. A disabled rigid body is static
  collision geometry, which wheels can still stand on. Gate: `static_wheel_contact`.
- Changes to the shared stop itself must keep its energy and reaction regression:
  late contact, off-centre load, and static, dynamic and moving supports. A moving
  support does real work; test energy in its frame. Contact load is impulse divided
  by the master interval; never scale it by substeps or passes.
- Struts carry `lunco:suspensionVisual:role` parts (Casing, Piston, Spring). The
  rigid suspension has a static casing only.

## Tires and wheel looks

`tire` = `regolith` (default), `hard`, `cleated`, `worn`, `bald`: grip and look in
one part. Values are in the
[rover README](../../../assets/vessels/rovers/README.md).

To replace the drawn wheel, set the referenced render child `active = false` and add
one centred child with `purpose = render`; group detail under it. It gets the
measured roll in both realizations. Do not put the axle into the mesh orientation.
`wheel-visual-contract` reports overlaps, several roots and off-centre roots. Reload
the whole scene after changing that structure; parameter edits update in place.

## Drive laws

Each is referenced on the vehicle root and owns the whole command mapping. A partial
controller is an error, never completed by a second one.

- **`modelica_skid.usda`**: per-side lag; publishes `drive_left` and `drive_right`.
  Guidance accepts signed cruise, limits yaw rate and aligns before it travels. Wire
  chassis `velocity_x/z` into `autopilot_velocity_x/z`, or the rover rolls downhill
  while it turns. `guidance_travel_throttle` leaves that hold correction out.
  Measure the error after the turn and the drift after braking.
- **`modelica_ackermann.usda`**: `max_heading` limits the inner steering knuckle.
  Test full left and right against the joint limits.
- **`modelica_six_independent.usda`**: the same per-side law with outputs
  `drive_w0..w2` (left) and `drive_w3..w5` (right).

Command authority is authored once in `RoverCommandAuthority.mo`. `drive` and `brake`
select direct control; `modelica_waypoint` selects guidance. Verify mode changes with
`modelica_drive_law` and real travel with a drivetrain scene.

A continuous demand belongs on a port connection or inside the Modelica model. Rhai
control edges must not be the sampling clock of an analog steering demand.

## Overload protection

`GearRatio` publishes `overload_ratio`: 0 within `max_output_torque`, torque over
rating above it.

1. Expose it on the root as `outputs:gear_overload_<wheel>`.
2. Reference `lunco://components/mobility/drivetrain_protection.usda`.
3. Add one `LunCoEvent` named `drivetrain_overload` per gearbox to that scope.

`drivetrain_overload.rhai` then pauses the overloaded vehicle with
`PauseSimulationObject`, connected models included, and the rest of the scene goes
on. Put the measured value and the limit in `detail`. After correcting the source use
`RestartScene`; for a deliberate retry use `ResetSceneRuntime`. Example:
`skid_rover.usda`. Gates: `drivetrain_overload`, `paused_wheel_effort`.

## Tune live

Select the rover, then **Alt+Shift+click** the wheel: that opens this wheel in the
Inspector. Plain Shift+click only extends the selection. Wheel parameters have
sliders from the schema.

Wheel, suspension, tire and control edits go through the document and update the live
components in place, without a respawn. Other edits to a body, collider or joint
reset the stage.
