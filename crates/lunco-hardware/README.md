# lunco-hardware

Physical actuator and sensor implementations for LunCoSim.

## What This Crate Does

This crate provides generic steering and sensor interfaces between authored
ports and the `avian3d` physics engine. Electrical and mechanical motor
equations are authored in USD/Modelica and their solved torque is projected by
`lunco-cosim`.

- **Brake Actuators** — Emulates frictional braking by applying velocity damping.
- **Sensors** — Measures physical properties (e.g., Angular Velocity) and writes them back to ports for software consumption.
- **External watches** — `WatchModbus`, `WatchSerialLines` and `WatchJson` read
  devices and services outside the simulation on their own threads.
- **Physics Integration** — Directly interfaces with `avian3d` components (`Forces`, `AngularVelocity`, `LinearVelocity`).

## Architecture

The hardware layer operates in the `FixedUpdate` schedule to ensure deterministic physics interaction.

```
lunco-hardware/
  ├── AngularVelocitySensor   — Rotation-measurement component
  ├── external.rs             — Watches of serial devices and JSON services
  └── systems.rs              — Bridge logic between Ports and Avian3D
```

## External watches

A reading is a session input, like an external `SetPorts`. `admit_samples` gives
it the next fixed tick in `PendingSessionInputs`; the commit records it in a
running session capture as `external_event` and publishes the event
(`modbus.snapshot`, `serial.lines` or `fetch.json`) on that tick. Scripts decide
what it means.

While the simulation is paused or no scene is loaded, readings wait, at most 16
for each watch. The readers go on: a later Modbus event carries the newest
registers, and a later line event the last 256 lines, with a gap in the line
numbers if more were printed. A waiting reading is dropped when its watch ends,
so it cannot reach a Twin opened later.

## Usage

```rust
app.add_plugins(LunCoHardwarePlugin);

// Hardware components are generic port/sensor boundaries. A mechanical
// actuator is authored by the connected Modelica/Rhai network.
commands.spawn((AngularVelocitySensor::default(), RigidBody::Dynamic));
```

## See Also

- `lunco-core` — Defines the `Port` primitive.
- `lunco-cosim` — Propagates values between ports along `SimConnection`s, applying the SSP factor/offset.
- `avian3d` — The underlying physics engine.
