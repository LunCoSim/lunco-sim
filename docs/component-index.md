# LunCoSim Reusable Component & Model Index

This document is the canonical reference index for all reusable **Modelica physics models** (`assets/models/LunCo/`) and **USD component assets** (`assets/components/`) in LunCoSim.

---

## 1. Modelica Physics Package (`LunCo.*`)

All physical equations, conservation laws, and component dynamics live in `assets/models/LunCo/`.

### 1.1 Electrical Power Subsystem (`LunCo.Electrical`)
- **[Pin.mo](../assets/models/LunCo/Electrical/Pin.mo)**: Acausal electrical pin connector (`Real v; flow Real i;`, enforcing Kirchhoff's Current Law $\sum i = 0$).
- **[Battery.mo](../assets/models/LunCo/Electrical/Battery.mo)**: Pack capacity, fixed authored initial state, bounded State-of-Charge integration, internal-resistance voltage sag ($V = V_{\text{nom}} + I R$ with the signed pin-current convention), and a 0.1% usable-storage reserve signal for the empty-boundary event.
- **[SolarPanel.mo](../assets/models/LunCo/Electrical/SolarPanel.mo)**: Solar array generation from collecting area, efficiency, irradiance, and incidence; a finite nameplate rating caps output while the default infinite rating leaves generic arrays uncapped.
- **[DCMotor.mo](../assets/models/LunCo/Electrical/DCMotor.mo)**: Conservative electrical/thermal facet of a USD/Avian hub drive. Equal SI torque and back-EMF constants preserve shaft/electrical power balance; stall torque and no-load speed determine winding resistance. The continuous power rating is nameplate metadata, not stall power. USD/Avian owns physical shaft/contact motion.
- **[OnboardComputer.mo](../assets/models/LunCo/Electrical/OnboardComputer.mo)**: Flight computer baseline power draw ($P_{\text{base}} = 12\text{ W}$) + active GNC processing load ($P_{\text{gnc}} = 8\text{ W}$).
- **[CameraPayload.mo](../assets/models/LunCo/Electrical/CameraPayload.mo)**: Active camera capture streaming power draw ($4.5\text{ W}$) and data output rate ($15\text{ Mbps}$).
- **[HeadlightController.mo](../assets/models/LunCo/Electrical/HeadlightController.mo)**: Rhai-commanded enable clamp, USD-facing luminous output, and solved electrical load for a reusable vehicle headlight.

- **[RegulatedLoad.mo](../assets/models/LunCo/Electrical/RegulatedLoad.mo)**: Shared partial converter model with actual terminal power, UVLO and restart hysteresis. Device thresholds require authored specifications.

### 1.2 Thermal Control Subsystem (`LunCo.Thermal`)
- **[HeatPort.mo](../assets/models/LunCo/Thermal/HeatPort.mo)**: Acausal thermal connector (`Real T; flow Real Q;`, enforcing $\sum Q = 0$).
- **[ThermalMass.mo](../assets/models/LunCo/Thermal/ThermalMass.mo)**: Structural lumped thermal capacity ($C_{\text{th}} \frac{dT}{dt} = \sum Q$).
- **[Radiator.mo](../assets/models/LunCo/Thermal/Radiator.mo)**: Vacuum radiative heat rejection ($Q_{\text{rad}} = \sigma \epsilon A (T^4 - T_{\text{sink}}^4)$); `sink_temperature_k` is an input, 3 K unless wired to a sink model.
- **[LunarRadiativeSink.mo](../assets/models/LunCo/Thermal/LunarRadiativeSink.mo)**: Effective radiative sink for a surface radiator: regolith at its Sun-elevation equilibrium temperature (392 K subsolar, 95 K night) over the ground view factor and 3 K sky over the rest. Wrapped as `LunarRadiativeSink` in `components/thermal/motor_thermal.usda`.
- **[ThermalConductor.mo](../assets/models/LunCo/Thermal/ThermalConductor.mo)**: Linear thermal conduction ($Q = G (T_1 - T_2)$).
- **[ThermostatHeater.mo](../assets/models/LunCo/Thermal/ThermostatHeater.mo)**: Thermo-electrical survival heater converting actual terminal power to heat; an unpowered bus supplies no heat ($T < 263\text{ K}$).

### 1.3 Sensor & Instrument Subsystem (`LunCo.Sensors`)
- **[IMUSensor.mo](../assets/models/LunCo/Sensors/IMUSensor.mo)**: 3-axis accelerometer bias ($\mathbf{b}_a$), gyro drift ($\mathbf{b}_\omega$), scale factor error, and health status flag.
- **[ThermalSensor.mo](../assets/models/LunCo/Sensors/ThermalSensor.mo)**: Non-loading thermal probe (`port.Q = 0`) with response lag ($\tau = 2\text{ s}$), calibration offset ($\Delta T_{\text{cal}}$), and 12-bit ADC counts ($0..4095$).
- **[ElectricalSensor.mo](../assets/models/LunCo/Sensors/ElectricalSensor.mo)**: Ideal series bus monitor: connect upstream `p` and downstream `n`. Equal terminal voltage and conserved current measure the branch without absorbing power. Authored measurement ranges set the 12-bit ADC counts.
- **[StarTracker.mo](../assets/models/LunCo/Sensors/StarTracker.mo)**: Boresight attitude determination, Sun exclusion mask angle ($\ge 30^\circ$), rate blinding, and attitude lock flag.
- **[Altimeter.mo](../assets/models/LunCo/Sensors/Altimeter.mo)**: Altimeter radar/laser rangefinder, mount offset ($1.2\text{ m}$), max range mask ($2500\text{ m}$), and out-of-range flag.
- **[EncoderSensor.mo](../assets/models/LunCo/Sensors/EncoderSensor.mo)**: Rotary encoder pulses per revolution (4096 PPR), zero-point offset, and digital telemetry output.
- **[TouchdownSensor.mo](../assets/models/LunCo/Sensors/TouchdownSensor.mo)**: Landing leg strut reaction force threshold switch ($F_{\text{thresh}} = 200\text{ N}$) triggering engine cutoff on touchdown.

### 1.4 Guidance, Navigation & Control (`LunCo.GNC`)
- **[PoweredDescentGuidance.mo](../assets/models/LunCo/GNC/PoweredDescentGuidance.mo)**: Apollo P63/P64 E-Guidance algorithm for precision powered landing trajectory generation.
- **[GravityTurnGuidance.mo](../assets/models/LunCo/GNC/GravityTurnGuidance.mo)**: Retrograde velocity vector alignment for high-speed atmospheric/orbital braking.
- **[ThrusterMapper.mo](../assets/models/LunCo/GNC/ThrusterMapper.mo)**: RCS thruster command allocation matrix translating 3D torque/force demands into PWM duty cycles.
- **[LanderPID.mo](../assets/models/LunCo/GNC/LanderPID.mo)**: Continuous attitude rate and vertical descent PID feedback controller in Modelica.
- **[PropellantLimitedHop.mo](../assets/models/LunCo/GNC/PropellantLimitedHop.mo)**: Vertical hop guidance. It burns the ascent until the Tsiolkovsky delta-v above a landing reserve only just covers a free fall from the predicted apex plus a constant-deceleration braking burn, then flies that braking profile to the surface with a feed-forward of the profile deceleration.

### 1.5 Propulsion & Pointing (`LunCo.Propulsion` / `LunCo.Pointing`)
- **[RCSThruster.mo](../assets/models/LunCo/Propulsion/RCSThruster.mo)**: RCS attitude pulse thruster ($F = u \cdot F_{\text{nom}}$, mass flow rate $\dot{m} = \frac{F}{I_{\text{sp}} g_0}$).
- **[BellNozzle.mo](../assets/models/LunCo/Propulsion/BellNozzle.mo)**: Main lander descent engine thrust and mass flow dynamics.
- **[ReactionWheel.mo](../assets/models/LunCo/Pointing/ReactionWheel.mo)**: Reaction wheel angular momentum storage ($h = I \omega$), reaction torque, and electrical power draw.

### 1.6 Storage Subsystem (`LunCo.Storage`)
- **[CryoTank.mo](../assets/models/LunCo/Storage/CryoTank.mo)**: Prescribed-temperature phase-change tank requiring an authored positive `saturation_temperature_k`; it does not predict pressure or saturation temperature. Boil-off rate $\dot{m}_{\text{boil}} = \frac{Q_{\text{in}}}{h_{\text{fg}}}$ and mass output `mass_kg` for downstream mass accounting.
- **[MassMemory.mo](../assets/models/LunCo/Storage/MassMemory.mo)**: Finite nonvolatile science queue with powered accepted-write/delivered-read service, explicit rejected/unserved requests, and dissipated power.

### 1.7 Communications Subsystem (`LunCo.Comms`)
- **[Transmitter.mo](../assets/models/LunCo/Comms/Transmitter.mo)**: Voltage-qualified on-state RF capability, duty-averaged radiated output, terminal input power and amplifier heat.
- **[DataBuffer.mo](../assets/models/LunCo/Comms/DataBuffer.mo)**: Finite telemetry queue with accepted/delivered and dropped/unserved data accounting (decimal MB/kbps).

- **[BoundedDataStore.mo](../assets/models/LunCo/Comms/BoundedDataStore.mo)**: Shared finite fluid queue in bits and bits/s.
- **[CommsLink.mo](../assets/models/LunCo/Comms/CommsLink.mo)**: Friis/noise/Shannon capacity and bounded telemetry service; available carrier power is a live input.

---

### 1.8 Flight, Atmosphere and Aerodynamics (`LunCo.Flight`, `LunCo.Atmosphere`, `LunCo.Aerodynamics`)
- **[PlanetFixedFlight.mo](../assets/models/LunCo/Flight/PlanetFixedFlight.mo)**: Point mass in axes that turn with the planet (+Z pole, +X prime meridian): gravity with J2, centrifugal and Coriolis terms, and one applied acceleration for thrust, drag and lift. Outputs height, latitude, longitude, velocity east/north/up and the state in axes that do not turn. The planet is set by parameters, the Earth by default; [LowLunarOrbit.mo](../assets/models/LunCo/Flight/Examples/LowLunarOrbit.mo) is the Moon.
- **[standardAtmosphere1976.mo](../assets/models/LunCo/Atmosphere/standardAtmosphere1976.mo)**, **[speedOfSound1976.mo](../assets/models/LunCo/Atmosphere/speedOfSound1976.mo)**: Temperature, pressure, density and speed of sound of the U.S. Standard Atmosphere 1976 by geometric height, from -5 km to 120 km. A height outside the range stops the run.
- **[marsAtmosphere.mo](../assets/models/LunCo/Atmosphere/marsAtmosphere.mo)**, **[marsSpeedOfSound.mo](../assets/models/LunCo/Atmosphere/marsSpeedOfSound.mo)**: Mean air of Mars by height, NASA Glenn's curve fit, from 0 to 60 km. A height outside the range stops the run.
- **[windPowerLaw.mo](../assets/models/LunCo/Atmosphere/windPowerLaw.mo)**: Growth of wind with height near the ground, the power law of ASCE/SEI 7-16.
- **[SlenderBodyDrag.mo](../assets/models/LunCo/Aerodynamics/SlenderBodyDrag.mo)**: Drag of a long body at any angle to the flow: a table over Mach number along it, cross-flow drag across it. Takes air density, speed of sound, wind, and the rigid body's `quat_*` and `velocity_*`; gives `force_x/y/z` and `torque_x/y/z` in world axes for the rigid body's ports. The nose is +Y.
- **[tableValue.mo](../assets/models/LunCo/Aerodynamics/tableValue.mo)**: A table read with straight lines between its rows and the end values outside.
- **[gravity.mo](../assets/models/LunCo/Orbits/gravity.mo)**, **[elementsFromState.mo](../assets/models/LunCo/Orbits/elementsFromState.mo)**: The gravity of an oblate body, shared by `LunCo.Orbits` and `LunCo.Flight`, and the elements of the closed orbit through one state.

### 1.9 Effects (`LunCo.Effects`)
The state that the shared volume shaders draw. No model here puts a force on anything.
- **[EntryShockLayer.mo](../assets/models/LunCo/Effects/EntryShockLayer.mo)**: Stagnation heating (Sutton and Graves), the air stream in the vehicle's axes, and the luminance, thickness and wake length of the hot air. Takes air density, the velocity through the air and `quat_*`.
- **[HeatShieldTile.mo](../assets/models/LunCo/Effects/HeatShieldTile.mo)**: Temperature through one LI-900 tile and the steel behind it. The coefficients of its conductivity curve, [tileConductivity.mo](../assets/models/LunCo/Effects/tileConductivity.mo): assumption, no source.
- **[GroundCloud.mo](../assets/models/LunCo/Effects/GroundCloud.mo)**: Dust and steam a jet raises from the ground, in air: amount, drift with the wind, radius of the jet and of the flame on the ground.
- **[VentPuff.mo](../assets/models/LunCo/Effects/VentPuff.mo)**: The cloud at an open vent, from its flow.
- **[ColdWallFog.mo](../assets/models/LunCo/Effects/ColdWallFog.mo)**: Fog of damp air on a cold tank wall, from wall and air temperature, humidity, pressure, speed and wind.

## 2. USD Reusable Component Assets (`assets/components/`)

This is the shipped tree. A Modelica class in section 1 is not automatically a
USD component: it becomes placeable/composable only when a file below projects
its program, ports, mass/geometry and mounting contract. Do not infer a wrapper
from the existence of a `.mo` file.

```
assets/components/
├── avionics/
│   ├── obc.usda
│   └── obc_lander.usda
├── cameras/
│   ├── lunar_surface_camera.usda
│   ├── rover_front_camera.usda
│   └── visual_review_camera.usda
├── collision/
│   └── ellipsoid_hull.usda
├── comms/
│   ├── antenna.usda
│   ├── antenna_tracking.usda
│   ├── ground_station.usda
│   ├── link_beam.usda
│   ├── radio.usda
│   ├── transmitter_power.usda
│   └── wifi_radio.usda
├── environment/
│   ├── entry_glow.usda
│   ├── ground_cloud.usda
│   ├── probe.usda
│   ├── starfield_sky.usda
│   ├── tank_fog.usda
│   └── vent_puff.usda
├── interfaces/
│   ├── double_precision.usda
│   └── single_precision.usda
├── gnc/
│   ├── descent_guidance.usda
│   ├── landing_target.usda
│   ├── position_pid_guidance.usda
│   └── propellant_limited_hop.usda
├── lights/
│   ├── headlight.usda
│   └── headlight_controller.usda
├── mobility/
│   ├── chassis/box_chassis.usda
│   ├── drive_laws/{modelica_ackermann,modelica_six_independent,modelica_skid}.usda
│   ├── gearbox.usda
│   ├── motor.usda
│   ├── motors/{fast,lunokhod,standard,torque}.usda
│   ├── physical_drivetrain.usda
│   ├── suspensions/{rigid,rocker,standard}.usda
│   ├── tires/{bald,cleated,hard,regolith,worn}.usda
│   └── wheel.usda
├── mounting/
│   └── demo_probe.usda
├── payload/
│   └── science_camera.usda
├── power/
│   ├── battery.usda
│   ├── ideal_voltage_source.usda
│   ├── power_bus.usda
│   └── solar_panel.usda
├── terrain/
│   └── rocker_bogie_articulation_course.usda
├── thermal/
│   └── motor_thermal.usda
```

`environment/starfield_sky.usda` is a reusable procedural camera-background
component. Its `Xform` applies `LunCoProceduralSkyAPI` and binds an ordinary
`UsdShade.Material`; USD projection stamps `ProceduralSkybox` and does not
project geometry for that owner. The renderer draws it with a fullscreen pass,
so it does not contain scene geometry or provide ambient lighting. Its shader
inputs are intentionally un-authored: WESL defaults are shared with
`sandbox_scene.usda`.

`lunco://lighting/earth_sky.usda` is the sky of the Earth: a `DomeLight` with
`LunCoAtmosphereAPI` that both renderers show and light the scene with. See
[the sky of a body with air](architecture/50-usd-driven-visuals.md#the-sky-of-a-body-with-air).

`power_bus.usda` is a passive USD bus/membership node. `descent_guidance.usda` is the shipped powered-descent
guidance overlay; there is no duplicate `powered_descent_guidance.usda` spelling.
`interfaces/single_precision.usda` and `interfaces/double_precision.usda` wrap
`LunCo.Interfaces.PrecisionBoundary`. They are the explicit boundary between
`double` and `float` scalar ports: the wrapper declares each side's type, the
values pass unchanged, and a value outside the single-precision range stops the
simulation with the channel named.

`propellant_limited_hop.usda` is the `LunCo.GNC.PropellantLimitedHop` program
prim. A scene references it under the vehicle and connects every input over
USD: an altimeter at the footpad soles, body velocity, mass and contact, environment
gravity, and the propulsion owner's propellant, exhaust velocity and thrust.
Crater Cup's Kestrel is the production consumer.

The following library models currently have no standalone USD component wrapper:
`LunCo.Thermal.Radiator`, `LunCo.Thermal.ThermostatHeater`,
`LunCo.Storage.CryoTank`, `LunCo.Storage.MassMemory`,
`LunCo.Comms.Transmitter`, `LunCo.Pointing.ReactionWheel`, and
`LunCo.Propulsion.RCSThruster`. Some are instantiated inside larger authored
assemblies. They must not be advertised as independently placeable parts until
their USD mounting, network membership, physics projection and production
verdicts exist.

`mobility/gearbox.usda` exposes `speed_a`, signed `power_a_w`/`power_b_w`,
and dissipated `heat`. Its torque rating is checked, not a saturating clutch.
Connect `heat` to the existing `LunCo.Thermal.HeatLoad` through the assembly's
thermal collection. `LunCo.Mechanics.BearingFriction` exposes viscous heat but
has no independently placeable USD wrapper; native wheels already own their
bearing damping. See `scripts/api/test_mechanical_losses.py` for the composed
power/heat contract.

The shared wheel surface additionally publishes `bearing_heat`, `brake_heat`,
`tire_heat` in W and `contact` as 0/1 for the raycast/shared-tire realization.
Reuse `HeatLoad`, `ThermalMass`, `ThermalConductor` and `Radiator` to consume
those physical losses. `ThermalConductor.conductance_scale` defaults to 1;
connecting support opens the wheel/ground conductance while airborne. Direct
native-material tangent contacts do not expose shared-tire thermal measurements.
