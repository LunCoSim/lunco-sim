# Propulsion assemblies and presentation

`pressure_fed_engine.usda` references three reusable Modelica program parts:
`FuelValve`, `OxidizerValve`, and `Chamber`. Its USD connections own the internal
fluid topology. Install it under an engine identity and include all three part
paths in the parent `CollectionAPI:components`; the assembly creates no separate
solver. Connect tank outlets to the valve inlets, command and health to both
valves, reservoir mass to each valve, and nozzle-design velocity to the chamber.
Install the reference and wait for its composed ports before applying external
connections. Set valve/chamber parameters from the owning design requirements. Use chamber
outputs for thrust, plume photometry and wall heating.

The `pressure_fed_engine::component_plan` Rhai tool creates this component with
typed USD document operations. Its numerical models retain passive pressure
loss, valve response, mass conservation and chamber performance equations.

## Rocket engine presentation

Reference `rocket_engine_visual.usda` at `/Engine`; position its render-only
`Exhaust` frame at the physical nozzle exit. It provides expanding volume
bounds, materials, and a local light. The engine component supplies its bell.

Connect delivered thrust, flow, effective Isp velocity, nozzle exit radius/area,
Mach, gas gamma and exit wall angle to `LunCo.Propulsion.PlumePhotometry`.
`engine_exhaust::connection_ops` wires its field, bounds, tint, clock and light
to the reusable component. `engine_count` divides aggregate thrust/flow into
identical per-nozzle values; independent engines use their own model, count 1.

Modelica supplies five conservative gas stations and an energy-bounded optical
estimate. WESL integrates emitted light in metres inside a Cylinder and adds
advected detail. Zero delivered flow/thrust is dark. The observation horizon
(default 20 exit radii) is a rendering limit, not a physical end to vacuum
exhaust. Optical defaults and fuel RGB palettes are uncalibrated assumptions.
See the [equations, validity limits and acceptance contract](../../../docs/architecture/propulsion-plume.md).

`connection_ops(edit_target, engine_path, photometry_path, output_names)`
accepts an explicit source-port map. For `RCSJet`, map `intensity` to
`light_intensity` and `radius` to `light_radius`. Keep `render_throttle` as the
plume's delivered-energy output. RCS physical geometry supplies throat, exit
radius, bell length and contour; the same shared equations compute its field.
One additive volume evaluates both normalized optical components. `core_fraction`
partitions their radiative budget; `core_width` sets the downstream core profile.
Stable `Shader.inputs:seed` controls detail, and `steps` caps the entire ray. Axial
displacement preserves cross-section area and stays inside the observation bound;
noise and the tail fade only reduce the displayed estimate.

Connect RCS fuel and oxidizer availability to the owning reservoir outputs.
Feed availability multiplies valve demand before the thruster computes force
and flow. Either missing reactant extinguishes the jet through Modelica.
Standalone default feed inputs support component studies, not vehicle wiring.

Production gates: `rocket_engine_plume_defaults`, `lander_plume_activity`,
`rcs_feed_starvation`, plus the owning Twin's engine-out and depletion cases.
Use windowed views and clean GPU logs to accept appearance.

## Cold gas of a control thruster

Place `cold_gas_jet.usda` at a thruster's nozzle, the jet along its +Y, and connect
`Gas.inputs:open` to the valve. It has thrust and specific impulse as parameters and no
force of its own. The gas shows only in sunlight: a jet in a planet's shadow or behind the
vehicle is dark. Near a planet the bright ground lights it too: set `planet_share` of the Shader,
about 0.6 low over the Earth.

The gas moves: `ColdGasJet` remembers the last six moves of the valve, and the shader draws at
each distance what left the nozzle when the gas there set out. A pulse flies off as a puff and
leaves a gap; a valve that stays open gives a steady fan, so drive it in pulses
(`LunCo.GNC.pulseShare`). Fine grains fly with the gas at some 900 m/s. Larger flakes at a
fifth of that are the puffs that the eye can follow; their share, size and speed are assumed.
`lumps` sets how unevenly the gas comes out, `blur` how soft a puff's ends get, `rays` the
streaks along the jet, and `fine` how small and so how blue the grains are.

Give the cylinder `Bounds`, `bound_m` and `length_m` the size of the picture: the gas fades out
towards them. How much of the gas freezes, and the size of its grains, are assumed.
Gate: `attitude_pilot`.

## Liquid in a tank

`tank_liquid.usda` is the propellant in a round tank whatever the acceleration: afloat as a
film and drops, falling to the end that a push drives it to, sloshing, at rest. Connect
`mass_kg` of `Liquid` to the model that fills and drains the tank, and `accel_x`, `accel_y`,
`accel_z` to what an accelerometer on the tank would read, without gravity. Before a valve
opens, ask `covered`; to feel the liquid, apply `force_x`, `force_y`, `force_z` to the ship.

- One model for each tank, with a dozen states: it runs in real time, many tanks at once.
- `pace` runs it faster for a time-lapse, 0 holds it still. `cut` 1 of the Shader draws the
  half with z < 0, for a tank that is shown open.
- `flow_kgs` is what comes in through the lower end, below 0 what leaves. It makes the liquid
  well up over the inlet or dip over the outlet, and sets it in motion; `port_x` of the Shader
  is where the opening is. `diffuser_m` is the plate that slows the flow: without one, a fast
  jet would cross the whole tank. The shape of the currents is by eye, their strength is the model's.
- Tune `damping` (baffles), `splash`, `settling` and `cover_m`; `density` and
  `surface_tension` choose the propellant. `damping`, `splash` and `rest` are assumptions.
- Settling follows a free fall, sloshing the pendulum of NASA SP-106. Domes, boiling
  and rotation of the tank are left out. Where a single drop floats is by eye.

Gate: `tank_liquid`.

## Exhaust and dust without air

`vacuum_exhaust.usda` and `../environment/vacuum_dust.usda` are for landings on
bodies without air, for one engine or a ring of them at any height on the vehicle.
Connect thrust, exhaust speed and height to the dust's `Soil`; it gives pressure
on the ground, soil lifted, and the sheet that the volume draws. Dust starts when
the pressure passes a threshold, thins with the throttle, and leaves within a
second or two of the engines' stop. `vacuum_dust` in `scenes/tests` checks this
for a lander of 1.6 kN against the onset that NASA's cameras saw under Blue Ghost.
Sources and assumptions are in `LunCo.Effects.VacuumDust`; the mass of soil is
the weakest of them. In air use `rocket_engine_visual.usda` and `ground_cloud.usda`.
