# Propulsion plume model and rendering

`LunCo.Propulsion.computeFreeJetProfile` owns a reduced, forward, supersonic
ideal-gas streamtube. `computePlumePhotometry` handles per-nozzle normalization
and optical estimates. `PlumePhotometry` and `RCSJet` expose the same field to
USD. Modelica owns all continuous math and transported distance; Rhai authors
connections and supplies test stimuli. Rust's existing Modelica, USD, scalar
port and material mechanisms are sufficient. No plume-specific Rust is needed.

The Twin and shared asset library form one interface revision. Deploy the
updated BellNozzle, plume models, package order, shader and authored connections
together. An older library cannot resolve `gamma_out`/`exit_lip_angle_rad`;
an intermediate Twin using `flow_phase_m` also needs the current phase pair.
Do not add substitute gas values or compatibility outputs to conceal a mixed
deployment.

The upstream chamber uses a limiting-reactant mass balance: reacting fuel is
`min(fuel_flow, oxidizer_flow/O_F)`, and useful mixture fraction is reacting
propellant divided by total delivered flow. Chemical heat uses reacting fuel.
O/F remains a diagnostic, rather than an unbounded feedback variable in the
pressure solve when fuel runs out. The nominal stoichiometric point is
unchanged; off-design performance is a reduced study model, not equilibrium
chemistry. Both reservoir-depletion gates must exercise the coupled feed.

## Gas model

Inputs are delivered thrust F, mass flow mdot, effective Isp velocity, exit radius
r_e, exit Mach M_e, gamma, gas constant R and ambient pressure p_a. BellNozzle
and the plume share `supersonicExitMach`, the bracketed supersonic inverse of
the [isentropic area-Mach relation](https://www.grc.nasa.gov/WWW/BGH/isentrop.html).
Nozzle contour supplies the exit wall tangent. Effective Isp velocity includes
pressure thrust; it must not be substituted for gas speed:

The inverse starts from a near-sonic estimate and applies safeguarded Newton
steps to the logarithmic area residual. It retains the supersonic Mach bracket
and uses bisection when a Newton step would leave that bracket. The area-Mach
relation and supersonic root are unchanged.

Station radii and their Mach roots depend on nozzle geometry and, in air, on
the ratio of ambient to exit pressure (see "In air"). The
`computeFreeJetGeometry` owner computes that ten-value station vector once for
`RCSJet` parameters and at each `PlumePhotometry` 60 Hz geometry sample. The
profile calculation consumes that vector during Modelica residual evaluation;
current thrust, flow, temperature, density and emission still use the current
simulation state. A changed `PlumePhotometry` geometry input therefore takes
effect on the cached station radii and Mach values at the next sample boundary.

```
A_e = pi*r_e^2
u_e = (F + p_a*A_e) / (mdot*(1 + 1/(gamma*M_e^2)))
T_e = u_e^2/(gamma*R*M_e^2)
p_e = mdot*u_e/(A_e*gamma*M_e^2)
T0  = T_e*(1 + (gamma-1)*M_e^2/2)
h0  = u_e^2/2 + gamma*R*T_e/(gamma-1)
```

The opening closure is explicit: a finite exit disk plus transverse thermal
spread (two transverse degrees of freedom, each with assumed variance R*T_e)
and the geometric lip direction:

```
r(z) = sqrt(r_e^2 + 2*(z/(sqrt(gamma)*M_e))^2) + z*tan(lip_angle)
```

This is an engineering spreading closure, not a Prandtl-Meyer or CFD solution.
Five stations at z/L = [0, 1/16, 4/16, 9/16, 1] resolve the near-nozzle gradient.
At each station the supersonic area relation gives M; constant stagnation
enthalpy gives T and u; `rho = mdot/(pi*r^2*u)` closes mass. Outputs include
station radius, density, temperature, speed and engineering residuals. The
thrust residual also compares F against mdot times effective Isp velocity.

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

`Propulsion.Examples.JetFromDenseAirToVacuum` runs one nozzle from two
atmospheres to vacuum and checks that the jet widens without a break; the scene
test `plume_dense_air` runs it in the engine.

L is an explicit rendering observation horizon, default 20 exit radii. Vacuum
exhaust does not physically stop there. The model rejects invalid gas/nozzle
parameters and positive thrust without flow. Zero thrust produces no modeled hot gas, including residual
unburnt feed during shutdown; the propulsion owner still drains that feed.
It does not predict rarefied backflow, chemistry, resolved shocks, the gas
state of the air mixed in, interaction between adjacent jets, or plume-surface
interaction.
NASA's [plume-surface interaction overview](https://www.nasa.gov/plume-surface-interaction/)
illustrates why those are separate physical problems.

## Optical approximation and GPU boundary

The radiative estimate is `P_rad = eta_rad*mdot*h0`. The optically thin emission
profile is weighted by rho squared and normalized to P_rad by eight-point Gauss-Legendre quadrature over the
piecewise-linear radius and log-linear emissivity field. Independent composite
Simpson integration verifies that budget. Positive log interpolation resolves
the steep density-squared falloff without bright axial station bands. Radiation is passive postprocessing
of the gas solution: its small energy loss is neglected in the adiabatic gas
state. The owner requires eta_rad <= 0.01 to bound this neglected term to 1%. Defaults eta_rad = 0.0002 (main), 0.00005 (RCS), efficacy = 200 lm/W,
R = 300 J/(kg K), and the fuel-family RGB palette are **uncalibrated study
assumptions**. They are not a combustion spectrum, blackbody law, or measured
Griffin radiometry. Calibration needs species/temperature/emission data.

USD connects the physical scalar outputs to a unit Cylinder's scale/center and
to `plume.wesl` on the material's `outputs:volume`. The nozzle is at local y=-0.5 after its 180 degree rotation;
exhaust expands downstream. The cylinder is an invertible render bound, never
a collider or force-actuator frame. Keep a shared RCS actuator on its original
mount and put its visual volume in a child, so volume scaling cannot change
force position or direction.

The existing shader-port adapter validates and lowers Modelica f64 values to GPU
f32 uniforms. One Cylinder and one material integrate both optical components.
The shader interpolates the five stations, converts ray length to metres, and
integrates isotropic `j*efficacy/(4*pi)` in cd/m2 with camera exposure. Output is
additive RGB with zero alpha. `core_fraction` partitions the field between the
outer profile and `core_width`; their normalized radial weights have unit
cross-sectional mean. Each component retains its hot/edge colour parameters.
`fade_start` is the share of the length after which the light fades to nothing at the end:
0.85 by default, less for a long soft exhaust.

`plume_emission` in `plume_field.wesl` gives the light of one point, in cd/m2 per
metre. The fragment marches it for the rasterizer. The path tracer reads it through
`medium_at` ([Media given as functions](50-usd-driven-visuals.md#media-given-as-functions)):
the plume emits and has no extinction, so its majorant is zero. A mirror then shows the
flame, and surfaces near it are lit by it. `PlumeLight` gives the same light in the
rasterizer, which does not light surfaces with a volume. It names the flame in
`rel lunco:light:standsFor`, and the path tracer leaves the lamp out while it traces that
flame. Author the relationship on every lamp that represents a plume. `VolumeLightAPI` on the
flame makes the path tracer sample it as a light, which removes most of the noise of its light.

The coherent lateral displacement is a function of axial position and the
Modelica phase only. It translates each cross-section without changing its area.
Its magnitude is bounded by the remaining observation-envelope radius, so the
raster bound encloses the complete emitted support. Three-dimensional noise is
bounded attenuation shared by both components. Attenuation and the explicit
tail fade reduce the displayed radiant estimate; they do not conserve its exact
integral. The underlying unattenuated field remains normalized to Modelica's
radiative estimate. Numerical ray integration has a separate approximation error.

`seed` is an authored, per-emitter scalar with default zero. Vehicle instances
choose stable seeds on the bound `Shader.inputs:seed`; GPU instance allocation
never determines appearance. An unconnected `Gprim.inputs:seed` does not feed
a material uniform. Shared stock RCS tints use small local Material references
with a seed override, so each emitter keeps its identity without copying the
shader or its physical model.
Modelica publishes a bounded sine/cosine phase over a 1024-exit-radius period.
Both axial displacement and 3D attenuation wrap their integer lattices.
Attenuation frequency is rounded to 1/1024 cell per exit radius so the transport
period contains whole cells. Two optical noise bands need two 3D evaluations
per accepted ray sample; neither band crossfades two full noise fields. The
wrapped cubic interpolant joins values and slopes, so pause and transport rate use the simulation clock without a render-clock mirror.

`steps` is a total ray ceiling, clamped to 16--512. The shared visual requests
128. Clip all four station intervals to opaque depth first, estimate sampling
demand from metric path length and core radius, then distribute the available
samples proportionally with a cumulative partition. Every nonempty interval gets
at least one sample; the sum cannot exceed the ceiling. Each interval uses its
actual `ds`. This is a bounded numerical approximation, not an exact power
conservation claim. Compare the selected budget with a higher-budget reference
for close, end-on and side views before changing authored quality.

The reusable stock lander's passive model is `/DescentLander/PlumePhotometry`,
separate from rendered geometry and from the main propulsion model partition.
The `engine_exhaust` authoring helper wires one volume and one local light.

The reusable rocket visual anchors this point-light proxy at the nozzle exit
(the unscaled Exhaust frame), independently of the observation volume. Its world position therefore stays at the nozzle as the
envelope length changes or intersects terrain during landing. Luminous power
still comes from photometry, including extinction at zero delivered energy.
The ground illumination is an approximation, not resolved plume-surface radiation.

## Exit filling and hot nozzle walls

Both optical components start across the physical exit disk. The near-exit radial
distribution is `(45/32)*(1-r^8)^2`, with unit disk mean. Over four exit radii
it blends into the existing normalized downstream core distribution and its
authored width. Advected intermittency develops over that same distance rather
than cutting holes into the exit plane. This changes optical distribution, not
the gas density, mass flow, or available radiant power. Increasing apparent
density by inventing extra propellant is not an optical fix.

`NozzleWallThermal` estimates throat, middle and exit-wall temperatures using
three existing `ThermalMass` components and connected heat-exchange boundaries.
The bell design supplies geometry and gamma. Frustum areas follow its contour;
gas recovery temperatures use local isentropic Mach numbers. Film transfer uses
the Bartz area dependence `(Ae/A)^0.9`, with an authored exit reference
coefficient. This is a reduced axial closure, not the full Bartz correlation.
Axial conduction transfers heat between zones. The exposed outer surface
radiates to the environment; the inner wall is heated by the gas rather than
being counted as a second cold-space radiator. Total heating remains capped
by the same authored fraction of jet power. The observer is passive: it does not yet feed wall heat
loss back into the chamber solution. Its heat capacity, areas, recovery factor,
film coefficient and mounting conductance require hardware calibration; the
defaults are explicitly study assumptions, not measured Griffin properties.

The opaque `thermal_metal.wesl` material interpolates the three wall temperatures
at their actual local axial positions using the same nozzle length. It converts
the resulting temperature to visible
emission through the shared `blackbody_radiance.wesl` approximation of Planck's
law and CIE 1931 quadrature (400--700 nm, 20 nm spacing,
[CIE 2019 data](https://doi.org/10.25039/CIE.DS.xvudnb9b)). The shader interpolates
temperature before the nonlinear conversion and multiplies by emissivity.
`scripts/render/generate_blackbody_radiance.py` owns the spectral data and
reproducibly generates piecewise Chebyshev coefficients for log(XYZ/T) in
reciprocal temperature. The final interval extends to the Rayleigh--Jeans limit.
Its float32 comparison requires relative XYZ error below 0.02% over 256--1e9 K
and across interval boundaries. The explicit cutoff below 256 K omits less than
4e-24 cd/m2 per XYZ component. There is no per-pixel wavelength loop or GPU
lookup-resource lifetime. Temperature and emissivity retain the explicit GPU
narrowing boundary; Modelica thermal state and diagnostics stay double precision.
The reported `wall_temperature_k` is a heat-capacity weighted mean, not the
hot-zone temperature. Cold metal stays dark. Hot metal can remain luminous
after delivered thrust and plume light have reached zero. This is a surface
emission model, not ray-traced indirect lighting or a combustion spectrum.

Run `scenes/tests/nozzle_wall_thermal.usda` for native warm-up, shutdown,
cooling, power bounds, independent stored-energy integration and the real GPU
temperature/emissivity wires. Inspect a powered and cooling vehicle view as
well: this mathematical fixture alone does not establish a convincing nozzle.

## Opaque occlusion

The cylinder is a rasterization bound, not a gas surface. Testing its front face
against the depth buffer does not stop a ray from integrating behind a leg
inside the bound. Conversely, testing an inside-camera exit face can reject
foreground gas because that face lies behind a solid object.

`plume.wesl` is a volume shader ([What a volume shader is](50-usd-driven-visuals.md#what-a-volume-shader-is)).
The renderer enables Bevy's native `DepthPrepass` on 3D views while a volume is drawn, including preview
and alternate cameras. It retires only prepasses it supplied; explicit prepasses stay with their
caller. Live uniform writes do not rescan the scene.

The pipeline draws the far side of the bound, without depth test or depth writes. The shader uses one
centre ray for each fragment. `solid_samples` gives the distance to the solid part for each covered MSAA
sample. Station intervals stop at the farthest covered
exit. Within each integration segment, the shader averages the exact visible
length fractions over covered samples; the rasterizer still applies the
proxy's coverage. The material field is evaluated once, with visibility in
[0,1], rather than once for every sample. This is centre-ray antialiasing with
sample-specific depth limits, not supersampling the gas field.

`sample_index` would force per-sample invocation when its result affects
output ([WGSL built-in contract](https://www.w3.org/TR/WGSL/#sample-index-builtin-value)).
`sample_mask` preserves coverage and also works on backends that supply a
single-bit invocation mask; the performance gain is backend-dependent. The
fixed array covers Bevy's supported 1/2/4/8 sample modes. Reverse-Z clear depth
does not invent an opaque surface. Perspective and orthographic rays use their
native projections. Before the depth pass is available, the engine draws no
volume.

This clips against opaque and alpha-masked geometry in the native prepass. It does not implement
transparent-surface extinction or ordered refractive volumes. Lens bloom can
still spread light across a silhouette after compositing; it is distinct from
integrating hidden gas.

## Acceptance

Run `rocket_engine_plume_defaults.usda` through the production editor scene
runner. Its Rhai observer independently checks mass, stagnation energy,
pressure-thrust separation, emissivity integration, similarity, flow scaling,
transport and zero-flow darkness. Run `lander_plume_activity.usda` for the real
valve/feed and shader-port boundary, `rcs_feed_starvation.usda` for both
reactants, and the owning Twin's engine-out/depletion gates. Inspect powered,
partial and idle main/RCS views in a windowed runtime and check GPU diagnostics.
A numeric gate alone does not establish visual quality or flight accuracy.

Run `scripts/api/test_plume_depth.py --output <directory> --quality high` and
repeat with `--quality low`. The visible graphics fixture verifies front,
embedded and rear occluders and an inside-volume camera in both projections.
It disables bloom only to isolate geometric clipping in its pixel verdicts.

Run `python3 scripts/render/generate_blackbody_radiance.py` to check generated
source and the independent spectral reference, including a perturbed-coefficient
negative control. Run `scripts/api/test_plume_field_contract.py --output <dir>`
for native GPU spectral samples, radial normalization, support, phase wrapping
and total-budget partitioning; it requires green/red/green pixel controls.
