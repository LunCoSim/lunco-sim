# Lander actuation and Modelica networks

> Status: Active · Audience: contributors on lander propulsion, control and co-simulation

How a powered lander is split between USD, Modelica, Avian and Rhai. General body, joint
and sensor rules are in [33](33-spacecraft-modeling.md).

## Runtime ownership

| Concern | Owner |
|---|---|
| Topology, mounts, thrust directions, limits, wires | USD |
| Sensor conversion, control law, engine and propellant equations | Modelica |
| Which thruster gives which torque | `LunCo.Actuation.WrenchAllocator`, from USD geometry and the live centre of mass |
| Force and torque on the body | Avian, at each actuator's authored mount |
| Flame and glow | USD wires from model outputs ([plume](propulsion-plume.md)) |
| Mission phases | Rhai |

A collection of `LunCoProgramAPI` members is a Modelica network; a collection of
`LunCoForceActuatorAPI` members is an allocator. Mixed members are an error.
`LunCoDomainSynthesisAPI` is needed only to choose another synthesizer. Adding an
actuator needs no Rust.

## Control authority

Selecting the lander does not take control from guidance. The `piloted` output becomes
one when the owning session's first flight input is accepted, stays one while the stick
is neutral, and ends at an explicit release. Airframe, guidance and the AUTO/MANUAL
display read that one output.

`Lander.mo` turns commands into a throttle request and a body-frame torque request. It
knows no world pose, engine, tank or thruster.

- Wire `control_powered` to the flight computer's supply. Zero closes the request;
  valves and chambers still follow their own dynamics. The default, one, means external
  power. Check: `scripts/api/test_lander_power.py`.
- `AttitudeReference` holds the commanded tilt, and a heading when `heading_enable` is
  one. A vertical target has no heading (`heading_valid = 0`). Wire autonomy to
  `heading_enable`, so that a pilot's input releases the hold. Check:
  `scripts/api/test_attitude_heading.py`.
- `PositionPID3D.descent_enable = 0` stops the descent and keeps damping and gravity
  compensation.
- `landing_engine_cutoff` closes the main engine at contact. `landing_handoff` then
  closes throttle and all torque outputs, so a late command cannot restart anything. The
  legs settle by physics alone; never clamp or freeze the body.

## Propulsion network

Each engine references `components/propulsion/pressure_fed_engine.usda`, with a fuel
valve, an oxidizer valve and a chamber. The enclosing `CollectionAPI:components` must
list every valve, chamber, plume and nozzle wall; the engine has no solver of its own.
`pressure_fed_engine::component_plan` authors the component. Install the reference
first, wait for its ports, then wire it.

```text
Lander.throttle ─► network flow_fraction_command ─► every engine
engineNN_enabled (health, default 1) ─────────────► that engine
FuelTank.outlet ─FluidPort─► FuelValve ─► Chamber.fuel_in
OxidizerTank.outlet ─FluidPort─► OxidizerValve ─► Chamber.oxidizer_in
Chamber.thrust_n ─► engineNN_thrust_n ─► that bell's force actuator ─► Avian
Chamber.activity ─► that bell's plume and light
```

Each bell pushes at its own station, so a failed engine also produces the right torque.
There is no total thrust output; add the engine outputs when you need one. One tank may
feed several engines.

## Attitude thrusters

```text
Lander.torque_x/y/z ─► WrenchAllocator ─► valve commands ─► thruster prims ─► Avian
```

The allocator computes torque arms about the live centre of mass and solves for bounded
valve commands. The transforms and directions of the thruster prims are the complete
input; do not author a second matrix. All members must belong to one body. Arrange them
in pairs whose net force cancels. Editing a transform rebuilds the allocator. Gate:
`simulation_core_fifth_allocator.rhai`.

Each actuator names its allocator output with
`rel lunco:forceActuator:commandSource`. This selects the column. The physical signal is
the separate `inputs:force_command` wire to its thrust model.

## Visualization and live state

`LunCo.Propulsion.PropellantStatus` computes the hull's mass, centre of mass and
inertia. Connect its outputs to the body's `inputs:mass`, `inputs:com_x/y/z` and
`inputs:inertia_xx/yy/zz`. The separate `controller_inertia_*` inputs feed only the
control law; they do not change physics.

Legs, ramps and payloads keep their own mass. For guidance, read
`dynamic_joint_island_mass_kg` and its `_valid` port, which cover the whole joined
vehicle. In tests compare model outputs with the solver's body state, not only with
controller telemetry.

The Modelica diagram of a network shows live flow, tank mass and chamber activity.
Wire engine visuals with the `engine_exhaust` library and
`assets/components/propulsion/rocket_engine_visual.usda`
([component contract](../../assets/components/propulsion/README.md)).

## Rules for parameters and models

- A value that an operator changes during a run is an `input Real` in the model. A
  `parameter` is fixed at compile time and must not be shown as a live control. A USD
  `inputs:` constant without a matching model input fails at readiness.
- Author scene values as USD `inputs:*` constants, so that the Inspector shows them. An
  omitted input keeps the model's own default, never zero.
- `LanderNavigation` must expose its integrated position and velocity as states:
  `der(nav_pos) = nav_vel`, `der(nav_vel) = imu_accel`, with `initial equation` values.
  Hidden states with algebraic aliases make the initial system singular as soon as a
  controller reads both.
- `PositionPID3D` uses the limited `PIDAxis.command`. Do not read `raw_command` or add a
  second limiter.
- An unresolved source or unknown synthesizer is an error. No class name is guessed from
  a path. A removed network retires its solver.

Production gate: `assets/scenarios/tests/descent_lander_runtime.rhai`. Also run
`lander_touchdown_dwell` and `lander_contact_contracts` after a change of the landing
sequence.
