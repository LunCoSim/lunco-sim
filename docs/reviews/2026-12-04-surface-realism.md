# Surface realism pass — 2026-12-04

This branch acts on the surface items of the Griffin-1 twin realism review. It
was written without a Rust toolchain or a Modelica run. Nothing here has been
compiled, tested or run, and every number in it is a hand calculation.
Build and run the tests listed at the end before merging.

## Changes

| Area | Change | Wired into the runtime |
| --- | --- | --- |
| Wheel–soil sinkage | `RegolithWheelContact.mo` uses Bekker's front-arc result W = (2√2/3)·k·b·√r·z^1.5 and the front-arc length √(2rz). The old form carried 3× the load at a given sinkage. | Yes |
| Regolith density profile | `LunCoSoilAPI` gains optional `surfaceUnitWeight` and `densityTransitionDepth` (Carrier's hyperbolic profile). The passive side pressure uses its depth integral. | Yes |
| Footpad contact | `LunCo.Mobility.RegolithFootpadContact`: linear plate sinkage capped by circular-footing bearing capacity on the same profile, with a stiff unloading branch. | No: Modelica component only |
| Rock sizes | `SizeDist.exponent` selects a truncated cumulative power law; rock layers read `lunco:layer:sizeExponent`. Zero keeps the log-normal, so existing scenes are unchanged. | Yes |
| Regolith temperature | `LunCo.Thermal.RegolithThermalColumn`: 14-layer column after Hayne et al. (2017). | No: component for a scene to wire to a probe |
| Plume–surface interaction | `LunCo.Propulsion.PlumeSurfaceInteraction`: momentum-bounded erosion and a dust sheet with optical depth and sensor transmission. A study surrogate to calibrate. | No: component for a vehicle to wire |
| Far horizon | `FarHorizonProfile` on a terrain, authored as `lunco:terrain:farHorizonElevationDeg`, blocks physical sight-line rays below the distant skyline. `lunco-terrain-bake`'s `far_horizon` example computes it from a registered regional DEM. | Yes for probes and sight lines; the rendered terrain shadow does not read it |

Not done: per-region soil (one soil per terrain remains), slip-dependent
sinkage (it would change the rolling-moment bound the axle solver certifies),
rock clustering around craters, footpad wiring into the native contact, and the rendered
far-horizon shadow. The terrain crater layer already draws 85% of its
population from a power law (exponent 1.8) with secondary chains, so it was
left as is.

## Behaviour changes to expect

- With the same `pressureGradient`, wheel sinkage rises about 2.1× and the
  compaction moment b·k·z²/2 about 4.3×. At the WES reference load (277 N,
  r = 0.465 m, b = 0.28 m, k = 980 kPa/m) sinkage goes from 6.5 mm to
  13.5 mm and compaction resistance from 5.8 N to 25 N, a rolling-resistance
  coefficient of about 0.09. Lateral force above `minValidatedSpeed` is still
  set by the measured curve. If drive tests regress, refit `pressureGradient`
  to sinkage data rather than restoring the old closed form.
- `SizeDist` has a new serialized field. Bincoded bake jobs change their cache
  keys automatically; the grid-blob layout is unchanged.
- The two `generatedSchema.usda` copies were edited by hand. Run
  `cargo run -p lunco-usd-authoring --example gen_schema` and check they match.

## Checks to run

```
cargo test -p lunco-mobility soil
cargo test -p lunco-obstacle-field
cargo test -p lunco-terrain-surface far_horizon
cargo test -p lunco-usd-terrain
cargo run -p lunco-usd-authoring --example gen_schema -- --check
cargo build -p lunco-terrain-bake --example far_horizon
```

Then compile the three new Modelica models through the library and run the
WES wheel scenarios and `landing_legs.usda`.

## Model notes

- Density profile: γ(z) = γd·(z+a)/(z+b), a = b·γs/γd. Measured lunar
  regolith fits 1.30 g/cm³ at the surface, 1.92 g/cm³ at depth and b = 0.18 m
  (Carrier, Lunar Sourcebook; Connolly & Carrier, LPSC 2023). The effective
  unit weight for passive pressure is γd − (γd−γs)·2b(z − b·ln(1+z/b))/z²,
  checked against numerical integration.
- Thermal column: density, contact conductivity, T³ radiative conductivity,
  quartic heat capacity and incidence-dependent albedo from Hayne et al.
  (2017). A Python transcription of the same equations reaches 385 K at
  equatorial noon and 94 K before dawn, and 162 K peak on flat ground at 85°.
  Start it a few lunar days early so the deep layers settle.
- Plume erosion: default efficiency, critical shear and ejecta speed are
  placeholders that set orders of magnitude only.
- Far horizon: the profile neglects parallax across the site. Prefer an
  orthographic or stereographic regional product for polar sites; a centred
  equirectangular crop distorts strongly over 100 km near the pole.
