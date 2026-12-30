# Propulsion plume model and rendering

> Status: Active · Audience: contributors on propulsion models, plume rendering and lander assets

`LunCo.Propulsion.computeFreeJetProfile` is a reduced model of a supersonic jet: an
ideal-gas stream tube. `computePlumePhotometry` estimates the light of one nozzle.
`PlumePhotometry` and `RCSJet` give both to USD as ports. Modelica owns all the
mathematics, USD connects it, and generic shader ports carry it to the GPU. No Rust is
specific to plumes.

The chamber burns the limiting reactant: reacting fuel is
`min(fuel_flow, oxidizer_flow/O_F)`, and only reacting fuel gives heat. O/F is a
diagnostic, never a feedback variable. Off-design results are a study model, not
equilibrium chemistry.

## Gas model

Inputs: delivered thrust F, mass flow mdot, exit radius r_e, exit Mach M_e, gamma, gas
constant R and ambient pressure p_a. `BellNozzle` and the plume share
`supersonicExitMach`, the inverse of the
[area-Mach relation](https://www.grc.nasa.gov/WWW/BGH/isentrop.html). The nozzle contour
gives the wall angle at the exit. The effective Isp velocity includes pressure thrust, so
never use it as the gas speed.

`computeFreeJetGeometry` gives the station radii and Mach numbers. `PlumePhotometry`
samples them at 60 Hz, so a changed geometry input acts at the next sample; thrust, flow
and temperature act at once.

```
A_e = pi*r_e^2
u_e = (F + p_a*A_e) / (mdot*(1 + 1/(gamma*M_e^2)))
T_e = u_e^2/(gamma*R*M_e^2)
p_e = mdot*u_e/(A_e*gamma*M_e^2)
T0  = T_e*(1 + (gamma-1)*M_e^2/2)
h0  = u_e^2/2 + gamma*R*T_e/(gamma-1)
```

The jet widens by thermal spread and by the wall angle:

```
r(z) = sqrt(r_e^2 + 2*(z/(sqrt(gamma)*M_e))^2) + z*tan(lip_angle)
```

This is an engineering closure, not a CFD or Prandtl-Meyer solution. Five stations at
z/L = [0, 1/16, 4/16, 9/16, 1] hold radius, density, temperature and speed. Constant
stagnation enthalpy gives T and u, and `rho = mdot/(pi*r^2*u)` closes mass. Residuals of
mass, energy and thrust are outputs.

### In air

With an ambient pressure the jet cannot widen without end. `computeAdaptedJet`
gives the jet that the pressure allows, the "fully expanded jet" of
[Tam and Tanna (1982)](https://doi.org/10.1016/0022-460X(82)90244-9): the same
gas taken without loss from the exit to the ambient pressure.

```
1 + (gamma-1)/2*M_j^2 = (1 + (gamma-1)/2*M_e^2) * (p_e/p_a)^((gamma-1)/gamma)
r_j = r_e * sqrt( areaMach(M_j) / areaMach(M_e) )
L_cell = 1.306*sqrt(M_j^2-1)*2*r_j        shock cell, Prandtl (1904), Pack (1950)
x_c    = (4.2 + 1.1*M_j^2)*2*r_j          potential core, Lau, Morris and Fisher (1979)
```

`computeFreeJetGeometry` takes `p_a/p_e` and bounds the vacuum shape with it:

| Nozzle | Radius along the jet |
|---|---|
| Underexpanded, `p_e > p_a` | `r_e + (g^-4 + c^-4)^(-1/4)`, with `g` the vacuum widening `r(z) - r_e` and `c = r_j - r_e`: as in vacuum near the nozzle, held at `r_j` further out |
| Matched, `p_e = p_a` | `r_e` |
| Overexpanded, `p_e < p_a` | `r_e + (r_j - r_e)*(1 - exp(-z/L_cell))`: narrowed to `r_j` within about one shock cell |

As `p_a` falls, `r_j` grows without bound and the vacuum shape returns; the two
branches meet at matched pressure. `p_a/p_e = 0` selects the vacuum shape
itself. `PlumePhotometry` takes the ratio from the delivered thrust and flow at
each geometry sample, `RCSJet` from its nominal thrust, both through
`freeJetExitState`, which is also where the profile takes `u_e` and `p_e`.

Still air mixes into the jet after the potential core. The stations stay the
exhaust stream tube, so mass, energy and thrust residuals are unchanged; mixing
changes only where the jet shines. The emission weight of a station is
`(rho*f)^2` with the exhaust fraction on the axis `f = min(1, x_c/z)`.

Where this stops being valid:

- The shock cells themselves are not resolved: the radius is the mean jet, and
  the narrowing length is one cell of a slightly mismatched jet.
- Below `p_e` of about 0.4 `p_a` the flow separates from the nozzle wall
  (Summerfield criterion, see
  [MIT 16.512, lecture 3](https://ocw.mit.edu/courses/16-512-rocket-propulsion-fall-2005/));
  the adapted jet is then only an estimate of the jet that leaves.
- At very low flow no supersonic jet leaves the nozzle. `M_j` is held at 1.02
  so that an engine can start and stop in air; the shape there is not physics.
- The core length comes from air jets at Mach 0.28 to 1.37 and at ambient
  temperature. Hot exhaust and higher Mach numbers are an extrapolation, and
  the ambient density is not an input.
- Afterburning of fuel-rich exhaust in air is not modelled.

Gate: `plume_dense_air`, with `Propulsion.Examples.JetFromDenseAirToVacuum`.

### Limits of the gas model

L is the length that is drawn, 20 exit radii by default; real exhaust in vacuum does not
stop there. Invalid gas or nozzle values, and thrust without flow, are rejected. Zero
thrust gives no hot gas. Not modelled: rarefied backflow, chemistry, shocks, mixed air,
jets that meet, and
[plume-surface interaction](https://www.nasa.gov/plume-surface-interaction/).

## Optical approximation and GPU boundary

Radiated power is `P_rad = eta_rad*mdot*h0`. Emission is weighted by density squared and
normalized to P_rad. The gas does not lose this energy, so the model requires
eta_rad <= 0.01.

The defaults are **uncalibrated study assumptions**: eta_rad 0.0002 (main) and 0.00005
(RCS), efficacy 200 lm/W, R = 300 J/(kg K), and the colours of the fuel family. They are
not measurements of any engine.

**Volume.** USD connects the outputs to a unit `Cylinder` and to `plume.wesl` on the
material's `outputs:volume`. The nozzle is at local y = −0.5. The cylinder only bounds
the drawing; it is never a collider or a force frame. Keep an RCS actuator on its mount
and put the visual volume in a child, so that scaling cannot move the force.

**Shader.** The shader adds light and has no extinction. `core_fraction` and `core_width`
split the light between core and outer jet. `fade_start` is the share of the length
after which the light fades, 0.85 by default. Noise and fade reduce the shown light, so
the picture does not conserve P_rad exactly.

**Path tracer.** It reads the same `plume_emission` function
([Media given as functions](50-usd-driven-visuals.md#media-given-as-functions)), so
mirrors show the flame and surfaces are lit by it. The rasterizer cannot light surfaces
with a volume, so `PlumeLight` adds a lamp there. Author `rel lunco:light:standsFor` on
every such lamp, naming its flame: the path tracer then leaves the lamp out.
`VolumeLightAPI` on the flame removes most of the noise.

**`seed`.** Author a different `Shader.inputs:seed` for each emitter, zero by default. An
unconnected `Gprim.inputs:seed` does nothing.

**`steps`.** The most samples per ray, 16 to 512; the shared material asks for 128.
Compare with a higher value in close, end-on and side views before changing it.

**Movement.** The phase comes from Modelica as a sine and cosine pair, so the plume
follows simulation time and pause.

The stock lander's model is `/DescentLander/PlumePhotometry`, apart from geometry and
main propulsion. The `engine_exhaust` helper wires one volume and one lamp. The lamp is
fixed at the nozzle exit, whatever the length of the plume. Light on the ground is an
approximation.

## Exit filling and hot nozzle walls

The light fills the whole exit disk and blends into the downstream profile over four exit
radii. This changes only the distribution of light. Do not make a plume look denser by
adding propellant.

`NozzleWallThermal` estimates throat, middle and exit wall temperatures. Heat transfer
follows Bartz' area dependence `(Ae/A)^0.9` from an authored exit coefficient; it is not
the full correlation. Heat flows between the zones, and the outer surface radiates. Total
heating is limited to an authored share of jet power. The wall does not cool the chamber
gas. Its heat capacity, areas and coefficients are study assumptions.

`thermal_metal.wesl` interpolates the three temperatures and converts them with
`blackbody_radiance.wesl`, Planck's law on the CIE 1931 observer
([CIE 2019 data](https://doi.org/10.25039/CIE.DS.xvudnb9b)). That file is generated by
`scripts/render/generate_blackbody_radiance.py`; do not edit it. Its error is below 0.02%
from 256 K to 1e9 K, and it is zero below 256 K. `wall_temperature_k` is a mean, not the
hottest zone. Hot metal can glow after the engine stops.

## Opaque occlusion

`plume.wesl` is a [volume shader](50-usd-driven-visuals.md#what-a-volume-shader-is). It
draws the far side of the cylinder without a depth test and stops each ray at the first
solid surface, for each MSAA sample. Do not test the cylinder's own faces against depth:
the front face lets the ray continue behind a leg, and the far face hides gas in front of
one.

Clipping works against opaque and alpha-masked geometry, not transparent surfaces. No
volume is drawn before the depth pass exists. Bloom can still cross a silhouette.

## Acceptance

| Run | Covers |
|---|---|
| `rocket_engine_plume_defaults.usda` | mass, energy, thrust, emission budget, scaling, darkness at zero flow |
| `lander_plume_activity.usda` | real valve, feed and shader ports |
| `rcs_feed_starvation.usda` | loss of either reactant |
| `nozzle_wall_thermal.usda` | warm-up, cooling, power limits, stored energy |
| `scripts/api/test_plume_depth.py --output <dir> --quality high`, then `low` | occluders and a camera inside the plume |
| `scripts/api/test_plume_field_contract.py --output <dir>` | GPU field, with a control that must fail |
| `python3 scripts/render/generate_blackbody_radiance.py` | generated file against the reference |

Also look at main and RCS plumes at full, partial and zero thrust, and at a cooling
nozzle, in a window. Numbers alone do not prove the picture or flight accuracy.
