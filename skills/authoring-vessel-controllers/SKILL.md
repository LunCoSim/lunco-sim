---
name: authoring-vessel-controllers
description: >
  Author or debug a vehicle controller in LunCoSim so a lander, spacecraft, rover or
  drone flies, drives, lands, holds attitude or accepts a pilot. Use for autopilot, GNC,
  guidance, waypoint following, thruster response, heading control, "the keyboard does
  nothing", manual takeover, the `piloted` signal, a `Controls` scope, or a controller
  whose input is not connected. For mission phases only use author-scenario; for wiring
  power, thermal or propulsion, compose-multidomain-twin; for wheels and joints,
  build-vehicle.
---

# Author vessel controllers

| Layer | Language | Owns |
|---|---|---|
| Control law | Modelica | All control math: PID, schedules, mixing |
| Sequence | Rhai | Phases, events, reactions. No control loop, no time stepping |
| Structure and authority | USD | Sensors, wires, possession, `Controls` |

## 1. Start from a production exemplar

Search `assets/models/`, `assets/vessels/`, `assets/scenes/` and `assets/scenarios/` for a
controller with its vehicle, scene and test. Read its declared inputs and outputs, its wires and
the test. Reuse its authority, sensor, frame and actuation boundaries, and override vehicle facts
in USD. Write a new `.mo` only when the equations or the interface are insufficient, never to
rename the vehicle. A tutorial model can be too simple for production.

Shipped lander: `assets/models/Lander.mo`, `assets/scenarios/lander_subsystems.rhai`,
`assets/vessels/landers/descent_lander.usda`, used by `assets/scenes/luncosim/lander_ops.usda`.

For a rocket stage that lands on its own, start from the library: `LunCo.GNC.GatedLandingGuidance` (braking burn,
gate, descent, cutoff), `LunCo.Propulsion.GimballedCluster` (its engines) and `LunCo.Aerodynamics.ControlSurfaces`
(fins and flaps in air). `assets/models/LunCo/GNC/Examples/LanderInFlight.mo` wires guidance and engines together.

Before you debug equations, use `model_context`, `readiness_report`, `port_graph` and
`wiring_plan` to check topology and endpoint types
([guide](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai)).

## 2. Write the control law

```modelica
model MyController
  input Real altitude, descent_rate;      // sensed
  input Real piloted = 0.0;               // authority, wired
  input Real external_throttle = 0.0;     // the pilot's stick
  output Real force_y, throttle;
  Real gnc_throttle, cmd;
equation
  gnc_throttle = <your control law>;
  cmd = piloted*external_throttle + (1.0-piloted)*gnc_throttle;
  force_y = cmd * max_thrust;
end MyController;
```

- The vessel prim applies `LunCoProgramAPI` and names the model:
  `uniform asset info:sourceAsset = @models/MyController.mo@`. A bolted-on law is a child `Scope`
  with `LunCoProgramAPI`, so that deleting the prim removes the behaviour.
- A program that drives a client-predicted body needs
  `uniform bool lunco:program:realtimeSafe = true`. Without it the wiring pass refuses `force_*`
  and `torque_*` ports.
- **Keep the autonomous path direct.** A lag there can tumble the vehicle. Put a spool only on the
  pilot's stick.
- Filter in Modelica only when the filter is part of the controller.
- A typed USD constant for a Modelica `parameter` is fixed at compile. An `input` needs a connection
  or a runtime writer. The Modelica declaration decides which it is, not the USD spelling.
- Check authored initial equations and connected t=0 values before motion. A start guess is not an
  initialized state.
- For limits outside the simulator, close the loop in OpenModelica; see
  [models that drive a USD body](../author-modelica-system/SKILL.md#models-that-drive-a-usd-body).

### Mass that changes

Connect mass, body-local centre of mass and diagonal inertia to the body's `inputs:mass`,
`inputs:com_x/y/z` and `inputs:inertia_xx/yy/zz`. `controller_inertia_*` inputs need their own wires
and do not change the body. Scalar inertia needs an axis-aligned tensor; nonzero cross terms are
rejected. Articulated parts stay separate bodies: the joint-island mass is the translational mass,
not the inertia of a rigid assembly. Check with `QueryPhysicsState` during a burn. See
[mass properties](../../docs/architecture/lander-actuation-modelica.md#visualization-and-live-state).

### Heading for a thrust-stabilized vehicle

Reuse `LunCo.Sensors.AttitudeReference`: connect the target direction to `heading_target_body_x/y/z`,
choose the forward face with `heading_forward_body_x/z`, and connect `heading_enable` to the
guidance authority. Thrust tilt keeps priority, and a vertical target gives `heading_valid=0`. Connect
the IMU yaw rate to `heading_rate_body_y` for `heading_ready`. `PositionPID3D.descent_enable` (default
one) can inhibit descent. Run `scripts/api/test_attitude_heading.py --output <dir>`, then the vehicle's
own descent and handoff tests.

### Rovers

- `RoverDrivetrain` and `RoverAckermannDrivetrain` read `parameters:forward_yaw_offset`. Navigation uses
  −Z forward; a body-local +X heading needs −π/2. Take the direction from steering axis × wheel axle and
  keep the parameter when you change the drive law.
- `RoverCommandAuthority.mo` owns authority for both. `drive` and `brake` select direct program control,
  `modelica_waypoint` selects guidance. Raw session `SetPorts` needs possession. Gate:
  `modelica_drive_law`, plus real travel in the drivetrain's scene.
- Keep navigation in double precision. Keep travel authority until the arrival circle is reached: a rover
  that stopped outside it has not arrived. Prove slope arrival with the real sensor event.

## 3. Connect sensors

A controller reads instruments, not the true body pose. Reference them from `assets/vessels/sensors/`:

```usda
def "Altimeter" (prepend references = @../../vessels/sensors/altimeter.usda@</Altimeter>)
{ double3 xformOp:translate = (0, -3.3, 0); uniform token[] xformOpOrder = ["xformOp:translate"] }

# on the consumer
float inputs:altitude.connect = </Lander/Altimeter/Model.outputs:range_m>
```

- Connect native ports directly with their own type (`position_y` is `double`). Do not copy a native
  measurement into a Modelica output.
- Take mass and inertia from ports, never from a typed number.
- Do not add a sensor registry, a world-frame force case or a fallback port.

## 4. Sequence in Rhai

A child `Scope` with `LunCoProgramAPI` names a `.rhai` supervisor:

```rhai
fn on_event(me, evt, ctx) {
    if evt.name == "lander_touchdown" { /* advance the mission */ }
    if evt.name == "lander_low_fuel" { notify_kind("Low fuel", "warn"); }
}
```

- Time phases with `wait`, `wait_for` or `wait_until`, or with a model condition on an event prim:
  `def LunCoEvent "LowFuel" { double inputs:trigger.connect = </Lander.outputs:low_fuel>; uniform token lunco:event:name = "lander_low_fuel"; uniform token lunco:event:severity = "warning" }`.
- If you want to write command ports every tick, the logic belongs in the model or in the wiring.

## 5. Yield to the pilot

Connect `inputs:piloted` to the vessel's own `outputs:piloted`. Do not build another gate or flag.

- `piloted` is 1 when a session owns the vessel **and** a controller input holds a port. Possession alone
  leaves the GNC active. The first bound input takes over, a neutral release keeps manual, and only
  explicit release returns control. Program holds do not count as manual.
- `AcquireControl` and `ReleaseControlSource` own the transaction. Release does not stop an autopilot; the
  [control-release policy](../../docs/architecture/hook-policies.md#control-release) then parks a vessel
  that has a `brake`. When another session owns the target, the first bound intent requests
  `ClaimControl`, and `control.authority.take` decides.
- Scene teardown clears possession of outgoing prims.
- `AcquireControl { bind_camera: true }` hands the local operator a vehicle; with `false` the keyboard does
  not move. `follow(entity)` gives a chase camera without control.

### Route and mission programs

A program publishes guidance through named ports. It never claims a session and never sets `Position`,
`LinearVelocity`, `ModelicaModel.inputs` or a private component.

- `route_follow` stops on a pressed or pulsed non-`Action` `intent.edge` from its possessed subject;
  `Action` toggles the route. Other autopilots should yield to the same event.
- When a mission drives the same subject, retire its driving branch on `route_started` and `route_stopped`.
  Subscribe to the emitting script host (`usd_path(me)`), which can be the parent of the program prim, and
  keep the new program's writes. Test the handoff right after deployment and after a scene reload.
- When you search for programs, pass `attrs: []`: omitted `attrs` reads every attribute. Use bounded
  `QueryUsdPrims` batches, because one CAD level can exceed Rhai's value limit.

## 6. Make it drivable

A drivable vessel needs an **actuation surface** (rover `throttle/steer/brake`, or the model's inputs) and a
**`Controls` scope**. Without `Controls` it can be possessed but **the keyboard does nothing**; the API and
Rhai still work by port name.

```usda
def "Controls" (
    prepend references = @../control_profiles.usda@</RoverControls>   # lander: </LanderControls>
)
{
}
```

- Use a child `references` arc. Root `subLayers` and `inherits` do not survive a spawn.
- Profiles are in `assets/vessels/control_profiles.usda`; the path is relative to the vessel file. The lander
  profile keeps an orbit camera, so the camera never remaps body axes.
- Override one intent by redefining its child:
  `def "action" { uniform string lunco:port = "handbrake" }`. A new scheme is data, not Rust.
- A vessel becomes drivable at runtime when you author `Controls` through document operations.
- Help text reads current bindings; never hardcode keys. Pause (P by default) is the shared `pause` intent,
  not a vehicle port.
- For a discrete action use `intent_pulse(target, "release")` or `intent_edge(target, intent, edge)` and handle
  `intent.edge` in Rhai. Trace it with the returned `id`:
  [Ports and control](../compose-multidomain-twin/references/ports-and-control.md#trace-a-command).
- If keys fail only in the window, click the 3D scene: an active text field keeps the keyboard. Do not read raw
  keys in a controller.

## 7. Verify

1. Without a pilot, or selected without input, the GNC flies.
2. The first pilot input gives `piloted = 1`; releasing the key keeps manual.
3. Explicit release returns control to the GNC.
4. Mass, frames and arrival come from measured ports, in the vehicle's own scene test.
