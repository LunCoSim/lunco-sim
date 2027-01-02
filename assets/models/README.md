# Models

`LunCo/` is the reusable packaged Modelica library, grouped by physical or
engineering domain. Keep every model of the simulated system here, including
step-by-step balances and demo approximations; expose scalar
inputs/outputs and acausal connectors for USD assemblies to compose.

Top-level `.mo` files are standalone demonstrations or focused runtime models.
New reusable production models should normally live in
`LunCo/<Domain>/<Class>.mo` with the matching `package.order` entry.

The runtime parser intentionally supports the project subset of Modelica. Use a
local type name inside the same package and a fully qualified name such as
`LunCo.Electrical.Pin` across packages. Dotted function calls select their
library; `import` a constant that you read from another package. See
[how library packages load](../../skills/run-modelica/SKILL.md#which-library-packages-load).

Do not copy assembly topology into a rover-level model. Reference component
models from component USD assets, then collect and connect those parts in the
vehicle's USD `CollectionAPI:components`.

`LunCo/Process/` holds units that work in steps: the shared state machine
engine, a batch machine, a bounded buffer, an electric load ledger and a
sampled sensor, with `Examples/RegolithOxygenPlant.mo` and the daily balance
`Examples/DailyBucket.mo`. Plant, factory and
logistics models build on it; see
[`author-modelica-system`](../../skills/author-modelica-system/SKILL.md).

`LunCo/Soil/` holds water in the ground. `WaterBucket` (the whole depth as one
store, FAO-56 style) and `LayeredColumn` (layers that drain into each other)
share the inputs and outputs of `PartialSoil`, so one replaces the other
without changing a connection. Rates are in mm/d, stored water in mm, water
content in m3/m3. `DripEmitter` gives the wetted radius and depth under one
dripper, `WateringDose` turns marked watering events into a rate, and
`MoistureSensor` is a probe's sensing element. The layers store and drain
water; they do not predict when a wetting front arrives.
`assets/scenes/tests/soil_water.usda` is the gate.

`LunCo/Sensors/SoilProbe/` simulates an analog soil-moisture probe read by an
Arduino, one class per layer. The soil water and the sensing element come from
`LunCo.Soil`; the package adds the A0 voltage, the `analogRead`/`Serial.println` sketch, and the host serial bridge
(`SerialFeed`: calibration to wetness, sequence, unreadable, out-of-order and
stale frames). `ProbeFeed` is the boundary its consumers read, and its one
`SerialFeed` owns those rules for both sources. Its `inputs:simulated` selects
where frames come from: `0` reads the live device's raw frames (`SetPorts` on
`line_id`, `frame_counts`, `line_frames`, `frame_readable`, `frame_time_s` and
`feed_mode`), `1` reads the simulated sketch with `feed_mode` 1. The Rhai tool
`serial_feed` writes them from the lines a board prints, with no program outside
LunCoSim: declare `#{ prefix, baud, target, mode }`, call `serial_feed::watch` when
the scenario starts, and `serial_feed::apply` on each `serial.lines` event. It is
transport only and never calibrates: each connection writes a new `line_id` and
counts `line_frames` from zero, and a new line restarts frame order, so a replay
may reuse older timestamps. Calibration is authored on the prim as
`parameters:dry_raw` and `parameters:wet_raw`. Silence is measured on the
simulation clock, so a paused simulation does not report a stale feed.
`watering_seq` passes through in both and waters the simulated soil only while
`simulated` is `1`; `fault_missed` and `fault_stale` corrupt the simulated
frames or stop the simulated board from printing. The outputs keep the same
names either way, so a scene flips sources by changing that one authored input.
`assets/scenes/tests/soil_probe_feed.usda` is the gate.

`LunCo/Orbits/` owns spacecraft motion around one central body. `SecularOrbit`
is the closed-form orbit with secular J2 drift, exact at any celestial rate;
`OrbitDynamics` integrates gravity, J2 and an applied acceleration.
`EarthOrbitForces` supplies that acceleration for air drag, the Sun and the Moon.
Both orbits publish a state that names its own celestial time; wire it to a
prim with `LunCoOrbitStateAPI` (see
[`43-orbital-view.md`](../../docs/architecture/43-orbital-view.md)).
`assets/scenes/tests/orbit_state.usda` and `orbit_forces.usda`, beside a flight in
NASA's GMAT, are the gates.
`gravity` is the field both this package and `LunCo.Flight` fall in, and
`elementsFromState` is the inverse of `stateFromElements`.

`LunCo/Flight/` flies a point mass in axes that turn with the planet, where
the ground and the air stand still: launch, entry and landing.
`PlanetFixedFlight` adds the centrifugal and Coriolis terms to the same
gravity, takes thrust, drag and lift as one acceleration, and gives height,
latitude, longitude and the velocity over the ground, east, north and up. It
also gives the state in axes that do not turn, so a flight can hand over to
`LunCo.Orbits` with `elementsFromState`. The planet is a set of parameters with
the Earth's values as defaults; `Examples/LowLunarOrbit.mo` has the Moon's and is
checked against the closed form of a circular orbit
(`assets/scenes/tests/flight_frames_moon.usda`). Limits: the vehicle is a point
without attitude; gravity is a sphere and J2, without higher harmonics or other
bodies, so a low lunar orbit holds for a few turns and does not show its drift over
weeks; the planet turns steadily about a fixed pole; heights are counted from a
smooth ellipsoid along the radius, not from the terrain.

`LunCo/Atmosphere/` has functions of height. `standardAtmosphere1976`
(temperature, pressure, density) and `speedOfSound1976` are the U.S. Standard
Atmosphere 1976 from -5 km to 120 km: its own layers below 86 km, and rows of its
table with a straight line of their logarithms between them above, within 2.5 %.
`marsAtmosphere` and `marsSpeedOfSound` are NASA Glenn's curve fit for Mars, from 0
to 60 km. `windPowerLaw` is the growth of wind with height near the ground
(ASCE/SEI 7-16). A height outside an atmosphere function's range stops the run with
that function's message (`assets/scenes/tests/atmosphere_aero_out_of_range.usda`).
`assets/scenes/tests/flight_frames.usda` is the gate for flight and for the Earth's
air.

`LunCo/Aerodynamics/` has `SlenderBodyDrag`: drag along a long body from a table
over Mach number and cross-flow drag across it, at any angle to the flow. It takes
the air density and speed of sound, the wind, and the rigid body's `quat_*` and
`velocity_*`, and gives `force_x/y/z` and `torque_x/y/z` in world axes, which are the
names and axes of the rigid body's ports. The body's nose is its +Y. With `rate_*`
wired, the air also slows the turning, by an estimate. `ControlSurfaces` gives the
steering torque and force of fins or flaps: wire its `pressure` to the drag model's
`dynamic_pressure_along` for grid fins, or `dynamic_pressure_across` for the flaps of a
stage that falls belly first. Lift of the body, stall, and heating are not modelled.
`assets/scenes/tests/atmosphere_aero.usda` and `stage_parts.usda` are the gates.
`Gusts` is wind that changes, the same on every run.

`LunCo.Propulsion.GimballedCluster` is a stage's engines as one force: groups that start
and stop, throttle floor, gimbal limit, engines that fail, propellant, mass and inertia
(gate: `stage_parts.usda`). `UnsteadyCluster` takes the engines that should burn and their steady
thrust, and says what really comes out: engines light in groups, fast, and burn unevenly. Wire its
`thrust_out_n` and `engines_out` to the sound, to `HullVibration` (with `own_rough` 0) and to the
flame, so that all three flicker together; `out_n` and `lean_x_n` tell a shader what left the
nozzles a moment ago. `grainVeil` is the light that the frozen part of a gas stops far out in
space, one law for gas jets and engines, so that their sizes in a picture follow from their
flows. `ClusterPlume` gives the shape of a cluster's flame from the gas at the nozzles and the
air round it: width, shock diamonds, length, how far it spreads over the ground, and the free
expansion in space. Its defaults are an example; give it your engine. `LunCo.Actuation.WrenchSum`
adds the engines' load in the body's axes and the loads of air and contact in world axes into the
rigid body's `force_*` and `torque_*` ports, and `LunCo.Actuation.AttitudeThrusters` opens the
valves of twelve attitude thrusters to show a torque (gate for these three:
`stage_flame_and_loads.usda`). `LunCo.GNC.GatedLandingGuidance` flies a powered landing from
the braking burn through a gate to cutoff on the ground, and asks for a thrust and a
torque in scene axes. Its defaults fit a lander of 500 kg; the landing point's height is a
parameter, not read from the terrain. `Examples/LanderInFlight.mo` shows both together, and
`gated_landing.usda` is the gate, with a landing that must fail.

`LunCo.GNC.AttitudePilot` turns a hull that has inertia towards the attitude its path asks
for: with flaps in the air, with pulses of cold gas in space, or held by the engines.
Something else decides which of them is in charge; use a behaviour tree. Wire its jet
outputs to `components/propulsion/cold_gas_jet.usda`, which shows the gas where the Sun
lights it (`LunCo.Propulsion.ColdGasJet`). `LunCo.GNC.pulseShare` gives the length of a pulse
from the error, for an autopilot of your own. `attitude_pilot.usda` is the gate.

`LunCo.Storage.TankLiquid` says where the liquid in a tank is without gravity: how much
floats, how much a push has settled, how it sloshes, whether it covers the outlet, the
currents of filling and draining, and the force it puts on the tank. `components/propulsion/tank_liquid.usda` draws it, and
`tank_liquid.usda` in `scenes/tests` is the gate.

`LunCo/Acoustics/` has the sound and the shaking of a rocket, from the thrust, engines,
air and place that the scene's other models give. All of it runs in real time.

- `RocketNoise`: what one listener hears, with travel time, loss in the air and change of
  pitch, and nothing where there is no air. NASA SP-8072's method; for Artemis I it gives
  135 dB at 1.43 km, where 137 +- 2 dB was measured (`Examples/MeasuredLaunch.mo`).
  Its `wave_pa` is the slow pressure itself, from the gas that the engines add to the air and
  the air that the body drives aside. Nothing in it knows of a bang or a boom: engines that
  light change the push at once, which is the ignition bang, and a vehicle that slows down
  through the speed of sound on its way to the listener has the push of a long time arrive in
  one moment, which is the sonic boom. Give the vehicle's `length_m` and `drag_m2`; with a
  length of 0 only the engines are heard. `body_push` is set by the 340 Pa measured 9.7 km from
  the first catch of Super Heavy. `rocket_waves.usda` is the gate.
- `HullVibration`: the shaking of a camera fixed to the hull. `Examples/PublishedLimits.mo`
  compares it with the user guides of Falcon 9 and Starship. The parameter `forward`, the
  share of the jet noise that reaches the hull, is set by hand.
- `GroundShake` and `TripodShake`: ground that a jet presses on, on the Earth or the Moon,
  and a camera that stands there.

All but `wave_pa` are levels, not a waveform. A Modelica `delay()` slows a scene down more
with every second that it runs, so `RocketNoise` adds what is sent to the moments at which it
will arrive, 200 moments of 0.05 s: sound from more than 3.3 km away is not heard. The moments
stand in five short rings (`SoundOnItsWay`), because the simulator's memory grows with the
square of an array's length.
`rocket_shaking.usda` is the gate.

`LunCo/Effects/` has pictures of physical effects: entry shock layer, heat shield
tile, clouds, vent puff, cold-wall fog and dust in vacuum. `LunCo/Mechanisms/` has
`MotorTravel` (runs a joint's motor to its end and back and stops at an overload)
and `RopeLength` (ropes that a platform hangs from).

## Library version and interface changes

`LunCo/package.mo` carries the library `version` and `versionDate`
annotations. The version follows semantic versioning over the public
interface of every class: connectors, inputs, outputs and parameters.

- Major: a port or parameter is removed or renamed, or its meaning or unit
  changes.
- Minor: a port, parameter or class is added.
- Patch: equations change behind an unchanged interface.

Every interface change bumps the version in the same commit and adds a note
below, newest first: the class, what was added, removed or changed, and the
commit.

The engine publishes this version as the component `modelica.LunCo`, which a
Twin's `twin.toml` `[requires]` table is checked against on open (see
`docs/architecture/13-twin-and-workflow.md`).

### 3.5.0 (2027-01-02)

- Added `LunCo.Electrical.ComputeLoad`, servers whose work slows as they heat up,
  and the runnable `LunCo.Electrical.Examples.PolarEdgeDataCenter`.
  `assets/scenarios/tests/polar_edge_data_center.rhai` is the gate.
- `LunCo.Electrical.RegulatedLoad`: a restart on a source with series resistance
  no longer stops the run; the load's own inrush cannot undo the restart.

### 3.4.0 (2027-01-01)

- `LunCo.Storage.TankLiquid`: new input `flow_kgs` and parameters `diffuser_m` and `shown_mps`; new outputs
  `swell_m`, `current` and `current_m`, the swell over an inlet, the dip over an outlet and the currents.
  `covered_m` is less by the dip.

### 3.3.0 (2027-01-01)

- Added `LunCo.Storage.TankLiquid`: liquid that floats, settles and sloshes in a tank without
  gravity, and whether it covers the outlet.

### 3.2.0 (2027-01-01)

- Added `LunCo.Propulsion.ClusterPlume`, `LunCo.Actuation.WrenchSum` and
  `LunCo.Actuation.AttitudeThrusters`.

### 3.1.1 (2027-01-01)

- `LunCo.Acoustics.RocketNoise`: a source that moves or burns as a scene starts is taken to have done so
  before, so the start is no bang; its speed and distance follow a
  line through the last steps, so a scene's ticks and pictures are not heard.

### 3.1.0 (2027-01-01)

- `LunCo.Acoustics.RocketNoise`: a source or a listener that is put elsewhere sends nothing in that
  step, where the way it made was heard as a boom. `Examples.LandingBoom` gained `late_m`.

### 3.0.0 (2026-12-31)

- Removed `LunCo.Acoustics.SonicBoom` and the function `travelTime`. `RocketNoise` gives the boom
  itself: set `length_m` and read `wave_pa` in place of `pressure_pa` of `SonicBoom`, and
  `shaking_pa` in place of its `shaking_pa`.
- `LunCo.Acoustics.RocketNoise`: added `wave_pa`, `shaking_pa`, `gas_push`, `length_m`, `drag_m2`,
  `body_push` and `ground_gain`; `places` now counts the moments in one of five rings. Sound from
  further away than 10 s is not heard, where it came too early.
- Added `LunCo.Acoustics.SoundOnItsWay`, `LunCo.Propulsion.UnsteadyCluster` and the function
  `LunCo.Propulsion.grainVeil`.
- `LunCo.Acoustics.HullVibration`: added `own_rough`.
- `LunCo.Propulsion.ColdGasJet`: smaller defaults for `frozen` and `flakes`, so that a jet is as
  faint beside a rocket engine as its flow makes it.
- `LunCo.Acoustics.Examples.LandingBoom`: engines that light, and `wave_pa` in place of the
  outputs of `SonicBoom`.

### 2.11.0 (2026-12-31)

- `LunCo.Propulsion.ColdGasJet`: the new outputs `age_1` to `age_6`, `jump_1` to `jump_6`,
  `before`, `clock_s`, `lag_s`, `gas_mps`, `flake_mps`, `grain_veil_m` and `flake_veil_m` say
  what left the nozzle when; new parameters for the flakes, and a quicker valve.
- Added the function `LunCo.GNC.pulseShare`. `AttitudePilot` uses it: the jets blow in pulses
  whose length follows the error (`full_deg`, `period_steps`, `least_pulse`, `most_pulse`).

### 2.10.0 (2026-12-31)

- Added the function `LunCo.Acoustics.travelTime`. `RocketNoise` uses it and is silent until
  the boom of a source that comes in faster than sound; `LandingBoom` gained `noise_pa`.

### 2.9.0 (2026-12-31)

- Added `LunCo.Acoustics.SonicBoom`, with the example `LandingBoom`.

### 2.8.0 (2026-12-31)

- Added `LunCo.Effects.VentPlume`: cold gas from a vent, bent and thinned by the passing air.

### 2.7.0 (2026-12-31)

- Added `LunCo.Acoustics` with `RocketNoise`, `HullVibration`, `GroundShake` and
  `TripodShake`, `LunCo.Aerodynamics.Gusts`, `LunCo.GNC.AttitudePilot` and
  `LunCo.Propulsion.ColdGasJet`, with examples.

### 2.6.0 (2026-12-30)

- Added `LunCo.GNC.GatedLandingGuidance`, `LunCo.Propulsion.GimballedCluster` and
  `LunCo.Aerodynamics.ControlSurfaces`, with examples.
- `LunCo.Aerodynamics.SlenderBodyDrag` gained the inputs `rate_x/y/z`, the parameter
  `turning_damping` and the outputs `dynamic_pressure_along` and
  `dynamic_pressure_across`. With the rates left at zero, its forces are unchanged.

### 2.5.0 (2026-12-30)

- `LunCo.Effects.HeatShieldTile` gained the parameter `tile_fitted`: 0 models a place
  where the tile is lost and the steel meets the stream.
- Added `LunCo.Mechanisms` with `MotorTravel` and `RopeLength`, and the model
  `LunCo.Effects.VacuumDust` (`1c586cac7`).

### 2.4.0 (2026-12-27)

- Added `LunCo.Effects`: the models `EntryShockLayer`, `HeatShieldTile`, `CloudGrowth`,
  `GroundCloud`, `VentPuff` and `ColdWallFog` and the function `tileConductivity`.

### 2.3.0 (2026-12-26)

- Added `LunCo.Aerodynamics` with the model `SlenderBodyDrag`, the function
  `tableValue` and the runnable `Examples.DragCases`.
- Added the functions `LunCo.Atmosphere.speedOfSound1976`, `marsAtmosphere`,
  `marsSpeedOfSound` and `windPowerLaw`, and the runnable `Examples.MarsHeights`.
- `LunCo.Atmosphere.standardAtmosphere1976` keeps its interface. It now covers
  -5 km to 120 km and stops the run outside that range, where it gave sea-level air
  below 0 and isothermal air above 86 km. From 86 km to 120 km it follows the
  standard's table.
- `LunCo.Atmosphere.Examples.StandardHeights` gained the parameters `sweep_top` and
  `sweep_time` and the output `sound_speed`; its `height` sweeps from -5 km to
  `sweep_top` and back.
- Added the runnable `LunCo.Flight.Examples.LowLunarOrbit`.
- `LunCo.Mechanics.GearRatio` gained the output `overload_ratio`: 0 within
  `max_output_torque`, output torque over the rating above it. Torque above the
  rating no longer stops the run.

### 2.2.0 (2026-12-24)

- Added `LunCo.Flight` with the model `PlanetFixedFlight` and the runnable
  `Examples.OrbitInBothFrames`.
- Added `LunCo.Atmosphere` with the function `standardAtmosphere1976` and the
  runnable `Examples.StandardHeights`.
- Added the functions `LunCo.Orbits.gravity` and `LunCo.Orbits.elementsFromState`.
  `OrbitDynamics` now takes its gravity from `gravity`; its ports, parameters
  and results are unchanged.
- `LunCo.Propulsion`: engine jets in air. `computeFreeJetGeometry` has a new
  last input, the ratio of ambient to exit pressure (its default, 0, gives the
  vacuum shape as before), and `PlumePhotometry` and `RCSJet` no longer stop when the exit
  pressure is below the ambient pressure. Added the functions
  `computeAdaptedJet` and `freeJetExitState` and the runnable
  `Examples.JetFromDenseAirToVacuum`.

### 2.1.0 (2026-12-23)

- Added `LunCo.Orbits.EarthOrbitForces` (air drag, Sun and Moon), the functions
  `airDensity`, `sunPosition`, `moonPosition` and `tidalPull`, and the runnable
  `Examples.ForcesAgainstGmat`.
- `SecularOrbit` gained the parameter `decay_m_day`, 0 by default.

### 2.0.0 (2026-12-22)

- Added `LunCo.Soil`: the connectors `WaterInlet` and `WaterOutlet`, the models
  `SoilLayer`, `PartialSoil`, `WaterBucket`, `LayeredColumn`, `DripEmitter`,
  `WateringDose` and `MoistureSensor`, and the runnable `Examples.ReferenceDays`
  and `Examples.Season`.
- Removed `LunCo.Sensors.SoilProbe.SoilWaterStore`. Use `LunCo.Soil.LayeredColumn`
  or `LunCo.Soil.WaterBucket`, with `LunCo.Soil.WateringDose` for watering events.
- Moved `LunCo.Sensors.SoilProbe.MoistureSensor` to `LunCo.Soil.MoistureSensor`. Its
  input is now `water_content` in m3/m3 instead of `wetness`, with the parameters
  `dry_content` and `wet_content`.
- `ProbeFeed` keeps its ports and parameters. Its simulated soil now drains to field
  capacity instead of returning to a fixed dry level.

### 1.2.0 (2026-12-20)

- Added `LunCo.Orbits` with the models `SecularOrbit` and `OrbitDynamics` and
  the functions `stateFromElements` and `eccentricAnomaly`, and the runnable
  `Examples.LowEarthOrbit`. `FixedStepOrbit` carries its own integration method
  and step and reports its error against the exact orbit;
  `Examples.IntegratorComparison` runs Euler, symplectic Euler, velocity Verlet
  and Runge-Kutta 4 side by side. To compare solver backends instead, run one
  model through `RunExperiment` with a different `solver` each time.

### 1.1.0 (2026-12-14)

- Added `LunCo.Process.Examples.DailyBucket`, a daily store in `mm` with
  inputs `rain`, `irrigation` and `demand` (`mm/d`) and outputs `storage`,
  `taken`, `drained` and `fill`.

### 1.0.0 (2026-12-13)

First versioned release. It includes this interface change:

- `LunCo.Sensors.SoilProbe.ProbeFeed` takes raw serial frames
  (`985eb0895`). Removed inputs `moisture`, `sample_seq`, `sample_valid` and
  `sample_time_s`, and the live `feed_mode` value `1`. Added inputs
  `frame_counts`, `line_id`, `line_frames`, `frame_readable` and
  `frame_time_s`, parameters `dry_raw` and `wet_raw`, and output
  `frames_seen`. `raw_counts` now reports the last frame on the line for both
  sources. A bridge or scene that wrote the removed inputs must write the raw
  frames instead.
