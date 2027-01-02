# Component and model index

What the shipped library holds: Modelica classes in `assets/models/LunCo/` and USD
parts in `assets/components/`. It lists the classes and parts to start from; the
folders hold the rest. Placement rules for the parts are in
[`assets/components/README.md`](../assets/components/README.md); the scope, limits,
gates and version notes of the Modelica packages are in
[`assets/models/README.md`](../assets/models/README.md).

A Modelica class is not a USD part. It becomes placeable only when a USD file
gives it ports, geometry or mass, and a mount.

```sh
rg -n "LunCo[A-Za-z]+API|info:sourceAsset" assets/components   # USD parts by schema or model
rg -n "^ *(model|function|block|connector) " assets/models/LunCo   # Modelica classes
```

## Modelica packages (`LunCo.*`)

| Package | Classes to start from |
|---|---|
| `Actuation` | `WrenchAllocator` splits a body force and torque over any set of bounded actuators; `SignedTorqueAllocator` over paired one-sided ones |
| `Aerodynamics` | `SlenderBodyDrag`: drag of a long body at any angle, from a Mach table and cross-flow, and damping when it turns; `ControlSurfaces`: torque and force of fins or flaps; `tableValue` |
| `Atmosphere` | `standardAtmosphere1976`, `speedOfSound1976` (-5 to 120 km); `marsAtmosphere`, `marsSpeedOfSound` (0 to 60 km); `windPowerLaw`. A height outside the range stops the run |
| `Comms` | `CommsLink` (Friis budget and telemetry queue), `Transmitter`, `AntennaGain`, `BoundedDataStore`, `DataBuffer` |
| `Effects` | State that the volume shaders draw; no force on anything. `EntryShockLayer`, `HeatShieldTile`, `CloudGrowth`, `GroundCloud`, `VentPuff`, `VentPlume`, `ColdWallFog`, `VacuumDust` |
| `Electrical` | `Pin`, `Battery`, `BatteryUnit`, `BatteryUnitCharge`, `SolarPanel`, `SolarChargeController`, `DCMotor`, `RegulatedLoad`, `EquipmentLoad`, `ComputeLoad` (servers that slow as they heat up), `OnboardComputer`, `CameraPayload`, `HeadlightController`, `IdealVoltageSource`; `Examples.PolarEdgeDataCenter` |
| `Flight` | `PlanetFixedFlight`: a point mass in axes that turn with the planet |
| `GNC` | `GatedLandingGuidance` (braking burn, gate, descent, cutoff), `PoweredDescentGuidance`, `GravityTurnGuidance`, `PositionPID3D`, `PropellantLimitedHop`, `LanderNavigation`, `LanderPID`, `ThrusterMapper`; `PIDAxis` and `AccelerationLimiter` as blocks |
| `Geometry` | `Segment3D`, `CoincidentPointTranslation3D`: relations for design constraints |
| `Interfaces` | `PrecisionBoundary` between `double` and `float` ports |
| `Manipulation` | `RoboticHandController` |
| `Mechanics` | Rotational driveline: `Flange`, `Inertia`, `GearRatio`, `BearingFriction`, `Torque`, `AvianShaft` (the boundary to a wheel of the physics engine) |
| `Mechanisms` | `MotorTravel` runs a joint to its end and back, measures the effort and stops at an overload; `RopeLength` draws the ropes of a hanging platform |
| `Mobility` | `RoverDrivetrain` (skid steer), `RoverAckermannDrivetrain`, `RoverAutopilotGuidance`, `RoverCommandAuthority`, `RegolithWheelContact`, `RegolithFootpadContact` |
| `Orbits` | `SecularOrbit` (closed form with J2 drift), `OrbitDynamics` (integrated), `EarthOrbitForces`, `FixedStepOrbit`; `gravity`, `stateFromElements`, `elementsFromState`, `sunPosition`, `moonPosition` |
| `Pointing` | `AntennaTracker`, `SunTracker`, `SunAcquisition`, `DishPattern`, `ReactionWheel`, `ServoAxis`, `RateIntegrator` |
| `Process` | Units that work in steps: `StateMachine`, `BatchMachine`, `Buffer`, `StepLoad`, `SampledSensor`; `Examples.RegolithOxygenPlant` |
| `Propulsion` | `PropellantTank`, `PressureFedValve`, `PressureFedCombustionChamber`, `CombustionChamber`, `GimballedCluster` (a stage's engines as one force), `Turbopump`, `BellNozzle`, `NozzleWallThermal`, `RCSJet`, `RCSThruster`, `RCSFlowAggregator`, `PropellantStatus`; `PlumePhotometry` and `PlumeSurfaceInteraction` for what is seen |
| `Sensors` | `IMUSensor`, `Altimeter`, `AttitudeReference`, `StarTracker`, `SunSensor`, `TouchdownSensor`, `EncoderSensor`, `ThermalSensor`, `ElectricalSensor`, `PowerEnergyMeter`, `FilteredSignal`, `FilteredDerivative`, `FrameVectorTransform`; `SoilProbe` is an Arduino soil probe |
| `Soil` | `WaterBucket` or `LayeredColumn` for stored water, `DripEmitter`, `WateringDose`, `MoistureSensor` |
| `Storage` | `CryoTank`, `MassMemory` |
| `Thermal` | `HeatPort`, `HeatLoad`, `ThermalMass`, `ThermalConductor`, `Radiator`, `LunarRadiativeSink`, `LimitedCoolingSink`, `ThermostatHeater`, `RegolithThermalColumn` |

`Icons` holds the diagram icons.

### Limits to know

- `CryoTank` needs an authored `saturation_temperature_k`. It does not predict
  pressure or saturation temperature.
- `GearRatio` reports torque over its rating; it is not a slipping clutch.
- `DCMotor`'s continuous power rating is nameplate data, not stall power.
- `HeatShieldTile`: the conductivity curve in `tileConductivity` is an assumption
  without a source.
- These classes have no USD part of their own: `Thermal.Radiator`,
  `Thermal.ThermostatHeater`, `Storage.CryoTank`, `Storage.MassMemory`,
  `Comms.Transmitter`, `Pointing.ReactionWheel`, `Propulsion.RCSThruster` and
  `Mechanics.BearingFriction`. Some work inside larger assemblies. Do not offer them
  as parts to place.

## USD parts (`assets/components/`)

| Folder | Parts to start from |
|---|---|
| `avionics/` | `obc.usda` (a rover's command surface), `obc_lander.usda` |
| `cameras/` | `rover_front_camera.usda`, `inspection_head.usda` (stereo housing), `lunar_surface_camera.usda`, `visual_review_camera.usda` |
| `collision/` | `ellipsoid_hull.usda`: hidden collider for a stretched Sphere |
| `comms/` | `antenna.usda` (fixed dish), `antenna_tracking.usda` (two-axis), `radio.usda`, `wifi_radio.usda`, `ground_station.usda`, `link_beam.usda` |
| `environment/` | Sky: `catalogue_sky.usda` (NASA star maps; needs the `engine/celestial/stars` dataset), `starfield_sky.usda` (procedural). Air and dust: `entry_glow.usda`, `ground_cloud.usda`, `vent_puff.usda`, `vent_plume.usda` (a vent in wind or on a flying hull), `tank_fog.usda`, `vacuum_dust.usda` (dust that engines blow off airless ground). Signals: `probe.usda` |
| `gnc/` | `descent_guidance.usda`, `position_pid_guidance.usda`, `propellant_limited_hop.usda`, `landing_target.usda`, `sun_sensor.usda` |
| `interfaces/` | `single_precision.usda`, `double_precision.usda` |
| `lights/` | `headlight.usda` with `headlight_controller.usda` |
| `mechanisms/` | `cargo_hoist.usda`, `sliding_door.usda`, `telescopic_mast.usda`, `folding_ramp.usda`: each with bodies, joint, motor, brake and load cell ([how to attach them](../assets/components/mechanisms/README.md)) |
| `mobility/` | `rover_wheel.usda`, `running_gear.usda`, `chassis/box_chassis.usda`, `motor.usda`, `gearbox.usda`; choices in `drive_laws/`, `motors/`, `suspensions/` and `tires/`. Start from [`build-vehicle`](../skills/build-vehicle/SKILL.md) |
| `mounting/` | `demo_probe.usda`: plug and socket example |
| `payload/` | `science_camera.usda` |
| `power/` | `battery.usda`, `solar_panel.usda`, `rover_array.usda`, `ideal_voltage_source.usda`, `power_bus.usda` (a wiring node without geometry) |
| `propulsion/` | `pressure_fed_engine.usda` (valves and chamber), `rocket_engine_visual.usda` (plume from `PlumePhotometry`), `vacuum_exhaust.usda` (exhaust of one engine or a ring, without air), `cold_gas_jet.usda` (gas of a control thruster in space), `tank_liquid.usda` (propellant that floats, settles and sloshes in a tank) ([wiring](../assets/components/propulsion/README.md)) |
| `terrain/` | `lunar_basin.usda`, `rocker_bogie_articulation_course.usda`, `soils/lunar_regolith.usda` (wheel-soil contact) |
| `thermal/` | `motor_thermal.usda` (heat loads, masses and sinks for a rover), `limited_cooling_sink.usda` |

Finishes that parts share, such as worn paint, solar cells, foil and woven tires, are in the
[material palette](../assets/materials/README.md).

The airless landing effects are drawn by the shaders `assets/shaders/vacuum_exhaust.wesl`
and `assets/shaders/vacuum_dust.wesl`. The Earth's sky and haze need no part: a scene
whose site is on the Earth [has them](architecture/50-usd-driven-visuals.md#the-sky-of-a-body-with-air).

### Wiring notes

- `propellant_limited_hop.usda` needs every input connected: altimeter at the footpad
  soles, body velocity, mass and contact, gravity, and the propellant, exhaust velocity
  and thrust of the propulsion. The Crater Cup scene is the example.
- `interfaces/*` pass values unchanged and stop the simulation, naming the channel, when
  a value does not fit single precision.
- `mobility/gearbox.usda` publishes `heat`. Connect it to a `Thermal.HeatLoad` in the
  assembly's thermal collection.
- A wheel on the shared tire model publishes `bearing_heat`, `brake_heat` and `tire_heat`
  in W, and `contact` as 0 or 1. Connect `contact` to
  `ThermalConductor.conductance_scale` to open the ground path in the air. Wheels on
  direct native contact do not publish these.
