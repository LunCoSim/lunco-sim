# Power, thermal and mounted parts

Read this for the `power`, `generation` and `thermal` variants, a solar deck, or an
antenna, camera or tracker on a vehicle.

## Power

- `battery` references battery and motors and lists the part paths in
  `CollectionAPI:components` on the root. The runtime solves the collection as one
  electrical network, with drive commands as inputs.
- `infinite` replaces the pack with `ideal_voltage_source.usda`, for traction studies.
  Choose it explicitly.
- Brownout and current limits are equations in that network. Rhai must never scale
  drive ports per tick.
- `generation = "solar"` references `components/power/rover_array.usda`: `/SkidArray`
  on the skid rover, `/RoverArray` on the others.

**A fixed solar deck has no controller.** Reference `solar_panel.usda` or
`rover_array.usda` once, and:

1. Size `PanelFrame`, `PanelSurface` and the `Environment` probe points, then set
   `parameters:area` to the cell surface.
2. Place it a few centimetres above the chassis. The normal is +Y.
3. Connect `connectors:p` to the battery and include both in the root collection.
4. Add no second body and no separate drawing.

Check `power_out`, `cos_incidence`, battery current and `soc_out`, not only that the
panel exists. Gate: `battery_mounts` (case size, clearance, area) with
`battery_mounts_negative`.

## Thermal

`thermal = "basic"` adds `Scope "Thermal"` with its own collection, solved separately
from the electrical network and for either `power` choice.

- Each driven motor has one `MotorHeatLoad`; the motor's `outputs:heat` enters as
  `inputs:motor_heat_*`. Outputs: `motor_temp_left`, `motor_temp_right` in K.
- Radiators reject heat to a `LunarRadiativeSink` fed by an environment probe.
- The battery chain publishes `battery_temp`. Its input is connected only by
  `power = "battery"`, so it is 0 W with the ideal source.

Details: [scenario and multidomain](../../../docs/architecture/34-scenario-and-multidomain.md).

## Antenna, camera gimbal, solar tracker

Write down one coordinate contract before you tune: world axes, mount axes, each
joint's positive axis and order, and the physical boresight. Then follow
[A rotating assembly](../../author-usd-physics/SKILL.md#1b-a-rotating-assembly-is-joints-plus-a-controller-never-euler-animation).
Check target vector, setpoint, measured angles and drawn boresight together after a
full scene reload.

The mechanism owns its hinges and is composed onto the vehicle body. Do not author its
hinge again in the rover file. When a socket or plug frame moves, use
`assembly_builder::mount_frame_realignment_plan`.
