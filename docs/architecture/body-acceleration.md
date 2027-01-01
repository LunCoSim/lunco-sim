# Rigid-body acceleration

> Status: Active · Audience: contributors on sensors, telemetry and physics ports

`lunco-physics::kinematics` measures one `SolvedBodyAcceleration` for each `RigidBody`.
Sensors, ports and telemetry all read it. Do not compute acceleration again from
velocity in a consumer.

| Value (`f64`) | Meaning |
|---|---|
| net acceleration | `Δv/Δt` of the centre of mass, physics frame |
| angular acceleration | `Δω/Δt`, physics frame |
| specific force | `f = a − g`, physics and body frame |
| accelerometer curve | magnitude of `f`, m/s² |

A supported body has almost no net acceleration and one local g of specific force. In
free fall it is the reverse. Rotation changes the components, not the magnitude.

- The interval is one physics step, measured after contacts and joints. An impulse
  between steps is included. An impact peak therefore depends on the step length.
- A new body, a clock jump or a change of `ActivePhysicsFrame` starts a new baseline.
  Velocities of different frames are never subtracted.
- `g` is the body's `LocalGravity` plus Avian's global gravity with `GravityScale`.
  Never subtract 9.81 from a magnitude.
- A static body is not sampled in each step. It reads zero acceleration and the support
  load, renewed when its attitude or its field changes. Ask `holds_at(tick)` whether a
  sample is valid for a step; do not compare `tick` yourself.
- Before the first complete interval, or without gravity or a valid attitude, the result
  is not valid. Graphs then record nothing. Raw IMU inputs start at zero, so read
  `acceleration_valid` with them.
- `GravityChangeOrigin` tells a changed source, which wakes sleeping bodies, from a body
  that only moved within the field.

A sensor away from the centre of mass also needs `α × r + ω × (ω × r)` and its own error
model. Both belong to the sensor's model.

Ports: `acceleration_magnitude`, `specific_force_magnitude`,
`specific_force_body_x/y/z` and the validity. Telemetry channels: `linear_acceleration`
and `specific_force`, with optional components.

Gate: `assets/scenes/tests/body_acceleration.usda`, verdict channel
`BODY_ACCELERATION`. It covers support, applied force while turning, free fall and the
invalid first interval.
