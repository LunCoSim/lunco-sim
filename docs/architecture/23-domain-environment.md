# 23 — Environment Domain

> Status: Active · Audience: contributors on gravity, atmosphere, and celestial-body providers
>
> Per-entity environmental state (gravity, atmosphere, radiation, ...)
> computed from celestial-body providers. Implements the Modelica
> `inner`/`outer` pattern in ECS terms.

For in-depth engineering docs, see
**[`../../crates/lunco-environment/README.md`](../../crates/lunco-environment/README.md)**.

## Why environment is its own domain

In a space sim, "the environment" varies by location and celestial body:

| Location | g (m/s²) | Atmosphere | Solar flux |
|----------|----------|-----------|-----------|
| Earth surface | 9.81 | 101 kPa, 1.2 kg/m³ | 1361 W/m² |
| Moon surface | 1.62 | vacuum | 1361 W/m² |
| Mars surface | 3.72 | 0.6 kPa | 586 W/m² |
| LEO orbit | ~8.7 | trace | 1361 W/m² |

A global `Gravity` resource can't express "balloon on Mars while rover on
Moon." Environmental state must be **per-entity and position-dependent**.

## The three-layer pattern

```
       PROVIDERS                     COMPUTED                  CONSUMERS
   (on celestial Body)          (on each entity)

   GravityProvider ─────►    LocalGravity ────────► ConstantLinearAcceleration (Avian)
                                                    inject_environment (cosim — planned)
   AtmosphereProvider ──sys►  LocalAtmosphere ────► aerodynamic models, cosim
   RadiationProvider ───►    LocalRadiation ─────► solar panel models, cosim
```

Providers define the physics model (how does gravity vary with altitude,
what's the atmospheric density profile, etc.). `Local*` components cache
the computed value. Surface gravity reads the shared native simulation-pose
boundary and responds to ancestor motion/readiness and body links in
`FixedUpdate`; mounted consumers never use a rendered parent pose. Steady surface work selects linked
consumers and existing fields that may need cleanup; unlinked spatial entities
without a field cannot produce an update. A flat field has no position
dependence: between global invalidations it admits only spatial entities
missing `LocalGravity`, using an archetypal query. Flat-field global
invalidations check all spatial entities; surface invalidations remain
restricted to linked consumers and existing fields. Consumers
read `Local*` rather than recomputing from position.

The reusable IMU accepts the environment probe's `gravity_x/y/z` through
`double inputs:gravity_world_x/y/z`. Referencing vessels and fixtures retain
those double connection types; a float override would narrow the canonical
environment sample before the Modelica conversion. Raw rigid-body ports keep
their separately declared interface types.

`LocalGravity` owns the exact vector and its change provenance. Consumer motion
updates Avian's persistent acceleration without an
external-force wake notification, including the final movement sample at sleep
admission. Changed source fields retain native wake notifications. External
position/rotation edits use native pose wake detection. The provider-pose cache
compares physical poses once per system pass, so a prescribed sample's tick stamp
alone is not source motion. The environment owner registers the provider-pose
cache as scene state, so teardown releases its retained samples before replacement.
Native sleep thresholds and timers remain unchanged. Live integration and rollback
consume the same exact acceleration component.
The celestial site mount writes `GravityBody` only when its body identity differs
or is absent, preserving the link's change tick during ordinary scene updates.

## Lighting — the environmental analog of gravity

`lunco-environment` also owns the **physical lighting parameters of the sky**
(`lighting.rs`: `LunarSun`, `FULL_EARTH_EARTHSHINE_LUX`). Same reasoning as gravity: brightness is
environmental state that varies by body and location, not a render setting. The airless
Moon's surface is lit by exactly two things — the Sun (hard key) and earthshine (faint
cool-blue, shadowless fill).

USD light photometry is resolved by the native schema registry. Intensity,
exposure, colour, temperature controls, dimensions, and normalization are
required composed reads; malformed or unavailable values reject
the light. Graphics does not replace omitted USD photometry. Editor preview
key/fill lights have their own `editor_preview_illuminance` setting and
`EditorPreviewLight` marker, preserving their relative illumination on live
quality updates. `LightRangeAuthorship` retains the separate renderer range
choice, and dome cubemap resolution remains a Graphics setting.

### Exposure is a RATIO — `illuminance / 2^EV100`

Bevy renders physically: final pixel ≈ luminance ÷ 2^`ev100`. **Neither the light's
illuminance nor the camera's EV100 means anything on its own** — only their ratio does.
This is why `LunarSun` carries both as one resource: a scene that dims the sun cannot then
leave a camera under-exposed, because the two move together.

| Context | illuminance | EV100 | ratio | result |
|---|---|---|---|---|
| Studio / editor default | 12 000 lx | 9.7 | 14.4 | legible, intended |
| Studio "corrected" to lunar illuminance only | 128 000 lx | 9.7 | 153.9 | blown white |
| Lunar EV with studio illuminance | 12 000 lx | 16 | 0.183 | 4.1 stops under |
| **Calibrated lunar pair** | **128 000 lx** | **16** | **1.95** | correct |

`LunarSun::default()` is the canonical lunar calibration (128 000 lx / EV 16 / 0.53°
angular diameter); EV 16 lands 0.13-albedo regolith at mid-gray.
**Raise EV100 to darken the image, lower it to brighten.**

**Settings → General → Fixed viewport exposure** (also in Graphics → Camera
look) sets a saved EV100 for the
active scene viewport. A camera's fixed EV100 in **Image controls…** takes
precedence. With both controls off, the viewport uses scene exposure. Camera
feeds have independent exposure controls in **Style**. See
[camera image controls](render-decoupling.md#camera-image-controls).

> A non-lunar scene (the luncosim) deliberately `insert_resource`s its own **studio** values
> before plugins are added, because the calibrated lunar pair crushes an editor's dark
> blueprint ground to black. That is not a bug to "fix at the source" — a shared test scene
> has many consumers. **Author cinematic values in the scene that wants them**, as an
> override on the light prim, not in the shared asset.

The exact mismatch above produced a black viewport in practice: a 10 klx luncosim sun under
a 128 klx-tuned EV16 camera.

### Uniform ambient is the SUM of authored untextured `DomeLight` prims

Uniform environment illumination is standard UsdLux — an untextured `UsdLuxDomeLight` — and
`GlobalAmbientLight` is composed as the **sum** over those domes
(`lunco-usd-bevy-light::light::on_usd_light_added`). Summing is what UsdLux semantics require:
lights add, and one light's presence must never delete another's contribution.

Two consequences that are not obvious:

- **A *textured* dome, or one with `LunCoAtmosphereAPI`, contributes nothing to that sum.** Its texture becomes IBL instead —
  the strictly better version of the same quantity. So adding a starfield sky will not
  darken an authored fill, but replacing a fill dome's texture with one will remove it from
  the sum entirely.
- A procedural starfield camera background is not a `DomeLight` and contributes no
  illumination. Its USD material is rendered as an emissive fullscreen backdrop;
  authored `DomeLight`/earthshine values remain the lighting source.
- **There is no `lunco:env:ambientBrightness`.** It is **deleted, not deprecated**, with
  deliberately **no fallback read**.

> [!WARNING]
> **This is the repo's worked example of the two-writers bug** (see `AGENTS.md` §3, "Do not
> preserve legacy, shims, or fallbacks"). A scene could once author both the custom
> attribute — assigned by the `lunco-luncosim-ui` presentation bridge — and a dome, whose sum was
> assigned by the light loader. Two writers, one field, load order deciding the winner.
> Because a textured dome contributes zero, authoring a starfield sky drove the sum to zero
> and **silently deleted the scene's regolith-bounce fill**; the projector's memoised
> `last` guard meant it never ran again to put it back. The symptom was a scene that
> rendered correctly until someone gave it a sky, and then rendered dark.
>
> If a second independent ambient contributor is ever introduced, this must become a
> composition of tracked contributions rather than an assignment — that is precisely what
> would reintroduce the bug.

### Where the remaining knobs live

The scene-level `LunCoEnvironment` prim (a singleton under the default prim, e.g.
`/World/Environment`) carries the render knobs with no natural light-prim home:
`lunco:env:exposureEv100`, `lunco:env:bloomIntensity`. **Ambient and earthshine are
deliberately not among them** — both are lights, and USD already spells lights. The
ambient slider persists onto a `DomeLight` child of that prim
(`<Environment>/AmbientFill`); earthshine's **tint** persists as `inputs:color` on the
authored `DistantLight` nested under the body it reflects from.

Its **brightness** persists nowhere, because it is not an opinion. `drive_earthshine_from_phase`
recomputes it every frame from the Sun–Earth–site geometry as
`FULL_EARTH_EARTHSHINE_LUX × (1 + cos α) / 2`, so an authored value would be overwritten by
its own driver on the next frame. There is correspondingly no slider — the inspector shows
a readout, and what moves it is the sim clock.

A `DistantLight` whose parent prim carries `lunco:body` is that body's
reflected fill (earthshine at the Moon), not a second Sun. The USD light reader
decides it from the namespace, and the light entity is created with the
`Earthshine` marker in the same command, so no Sun reader ever sees the fill
unmarked. A malformed `lunco:body` refuses the light. The web build leaves such
a fill dark: WebGL2 has one directional light, and a second would cull the Sun.

An environment probe publishes the two facts every scene supplies as fixed,
schema-declared outputs: local gravity and the scene Sun. The Sun outputs are
`sun_direction_x/y/z` (unit direction in the probe mount frame),
`sun_angular_radius`, `sun_visibility` and `sun_irradiance_w_m2`. The Sun is the
ephemeris `sun` body when the scene declares celestial bodies, and otherwise the
ray registered for the scene's authored `DistantLight` (see
[the Sun of a dated site](#the-sun-of-a-dated-site)). Because these are fixed
ports, a reusable vehicle reaches the Sun without naming anything, as it reaches
gravity.

Every other target is reached through a `LunCoSightLine`, a typed prim that is a
child of an environment probe and names its target by USD relationship,
`rel lunco:sight:target`. The target may be a celestial body declaration
(`lunco:body`), an authored `DistantLight`, or any prim with a simulated pose such
as a spacecraft, ground station or vehicle. A sight line publishes fixed outputs:
`direction_x/y/z`, `range_m`, `angular_radius` and `visibility`. Retargeting is an
ordinary relationship edit; nothing is encoded in a port name. Each consumer
exposes a generic `target_mount_x/y/z` vector, so the same solar panel or pointing
controller receives a bearing to the Sun, Earth, a station or another vehicle by
changing only its USD wire.

A USD relationship cannot reach outside the asset that authors it, so a reusable
asset may declare an unbound sight line and leave its target to the composing
scene, which binds it with an `over` setting `lunco:sight:target`. The USD bridge
binds the relationship to live entities through the prim index: the parent probe
is the origin and mount frame, and the target prim's entity is the target. A
celestial declaration carries a `PhysicalPresence` link, maintained by the
celestial bridge, to the ephemeris body entity spawned for it.

`resolve_sight_lines` and `resolve_probe_suns` run before
`CosimSet::Propagate`. Each resolves the probe-to-target displacement through
`SimulationPoseQuery`, normalizes it once into `UnitDirection3`, and publishes the
direction, range and apparent angular radius. Apparent size follows the real
geometry: `asin(R/d)` with `R` the target's `DirectionTargetRadius` (catalog data
for celestial bodies), else the bounding sphere of its admitted collision shapes,
else zero, and `d` the live distance. A ray carries the angle its light authored
(UsdLux `inputs:angle`). The resolved geometry is kept as `ResolvedSight` (and
`ResolvedSun` on a probe) for visibility sampling. A missing, coincident,
ambiguous or unresolvable target withdraws the sample and emits a structured
`RuntimeDiagnostic`; a running consumer of a withdrawn sample faults.

Natural bodies hide targets behind them. The same resolution step computes the
share of the target's disc that each `CelestialOccluder` leaves clear and keeps
the smallest as `ResolvedSight::clear_of_bodies`: zero in a planet's umbra, a
fraction in its penumbra, and one for a target in front of the body. The terrain
owner publishes the smaller of this and its own sample as `sun_visibility` or
`visibility`, so a probe in orbit sees eclipses with no terrain in the scene.
The body is its mean sphere for a probe in orbit. Within `surface_depth_m` of the
mean surface the sphere shrinks with the probe, down to the deepest ground, so
the terrain keeps the local horizon and the body adds only night. Refraction and
the dimming of light through an atmosphere are not part of the probe signals;
the [computed sky](50-usd-driven-visuals.md#the-sky-of-a-body-with-air) dims only
the rendered Sun. The probe origin
stands for all its sampling points. `sun_irradiance_w_m2` stays the unobstructed
value; consumers multiply it by `sun_visibility`.

Every probe and sight-line output carries an engineering contract beside its
declared name, so `ListPorts`/`ReadPorts` report units, bounds and frames: gravity
in `m/s2`, direction components as `1` in `[-1, 1]` in frame
`lunco:environment-probe-mount` (the probe prim's composed transform), angular
radius in `rad`, range in `m`, visibility as `1` in `[0, 1]`, and irradiance in
`W/m2`. Missing physical samples are `RequiredOutputSamples`, so a wired exchange
stops rather than receive a fabricated zero.

Celestial point providers publish `PrescribedSimulationPose` in the active
physics frame, with the admitted cycle tick. Natural bodies and prims on a
`KeplerOrbit` are sampled at the same epoch, so a probe on a spacecraft and the
Sun it looks at never belong to different instants. Pending, stale, conflicting native
and prescribed ownership, invalid rotation, or a different frame makes a pose
unavailable. The publisher withdraws unavailable samples. Native bodies and
mounted probes retain the same shared reader. Solar occlusion resolves its probe
origin, direction and terrain conversion through that reader too.

Static directional lights use the same resolver as explicit framed rays. The
render light consumes the resolved `sun` ray or target for presentation,
`SunRenderState` records its finalized render direction for shadows, and
Modelica reads the probe outputs through ordinary USD connections. A celestial
scene gets finite body positions from the ephemeris driven by the one
`CelestialClock` projection of the same celestial child at each physical
communication boundary; a scene without bodies gets a ray for its one authored
`DistantLight`. Neither choice adds another coordinate or time-conversion path.

### The Sun of a dated site

A scene without celestial bodies whose root authors both a site anchor
(`lunco:anchor:*`) and a valid epoch (`LunCoEpochAPI`, `lunco:time:epochJd`) has
a date and a place, so its Sun ray comes from the ephemeris. The ray follows
`CelestialTime`, in the site's axes: East = +X, Up = +Y, North = −Z. It works
for every body in the catalog that has an ephemeris position, the Earth and the
Moon included. The light keeps its authored illuminance and `inputs:angle`; only
its direction changes, and nothing is written to the stage.

`lunco-usd-sim-celestial::SiteSun` decides whether the scene has such a Sun and
samples it. `AuthoredSunPlugin` publishes the ray once a simulation step, after
the step's own `CelestialTime` and before `EnvironmentSet::Compute`, and once a
frame for the drawn light.

The site and the epoch own the direction: `SetEnvironmentLight` refuses
`sun_yaw` and `sun_pitch` with "The scene's site and epoch own the Sun
direction". It still accepts the illuminance, color and shadow settings. Move
this Sun with `SetCelestialClock`.

A scene with no valid epoch or no root anchor keeps the direction that the
light's transform authors. Lint reports a `LunCoEpochAPI` without a valid epoch
as `epoch-api-missing-time`. An anchor on a body the catalog does not have, or a
date outside the ephemeris, publishes the runtime warning
`site-sun-unavailable` and also keeps the authored direction.
`assets/scenarios/tests/sun_from_site_epoch.rhai` is the gate. To find the epoch
for a date, or to check the Sun over a place, use
[`luncosim sun`](../apps/luncosim/README.md#sun-over-a-place).

The scene-light change gate observes the exact calibrated render illuminance,
named `sun` ray, scene/frame and light/target membership, plus relevant spatial
ancestry changes. It observes the light's exact rotation, illuminance and parent
rather than raw change ticks; equal-value stores and the projection's own
unchanged output do not perpetuate admission. Other named rays and physical
W/m² revisions do not by themselves invalidate the render-light projection. Finite target motion still
updates the light; removal or duplication of either source is observable.

`lunco-celestial-ephemeris` owns exact-epoch analytical reuse. Its provider cache
retains final ecliptic body results, native heliocentric ICRF f64 operands and
the native geocentric Moon sample. VSOP2013 EMB and ELP/MPP02 Moon each evaluate
once at a given Julian-Date bit pattern, including a missing result. Native
`Vsop2013Earth::heliocentric_position_from_samples` composes the checked samples;
the application does not implement the Earth/Moon relation. The native sample
calls own epoch validity; the provider's serialized exact-epoch boundary keeps
their epochs coherent. EMB-only queries retain their independent valid range.
A different epoch clears all samples. Reuse preserves the existing subtraction,
rotation and parent-composition order; it does not quantize time or approximate
positions. The cache belongs to the provider instance and uses its existing
serialized access boundary.

Every composed consumer triplet must be complete and `double`, and its three
axes must come from one provider with matching axes: a probe's
`sun_direction_*`, a sight line's `direction_*`, or one assembly input relay. A
spawnable component may expose the complete unconnected `target_mount_x/y/z`
interface, and may declare unbound sight lines; its parent composition supplies
and validates those wires and targets. A `CollectionAPI:components` assembly may
expose a declared program member's triplet as `<member>_target_mount_x/y/z`;
each assembly triplet still needs a complete connection to one provider. Rhai
policy `lint_usd.rhai` reports a sight line whose parent is not a probe, an
unbound sight line outside a spawnable asset, an ambiguous or missing target,
incomplete or mixed triplets, and precision narrowing before simulation.

There is no implicit target. In an assembled scene, a target triplet without a
valid provider connection is a lint error; the publishers never guess a body or
fabricate zero components.

The passive antenna, `components/comms/antenna.usda`, contains geometry and its
directional endpoint, with no nested rigid bodies, joints or controller. It
follows its parent through the ordinary hierarchy. The articulated
`components/comms/antenna_tracking.usda` references that geometry and owns its
two rigid links, hinge joints, mass properties and `AntennaTrackerController`.
A pointing scene references this component, adds a `LunCoSightLine` under the
antenna's probe targeting the station or body, and connects its
`outputs:direction_*` to the controller's `inputs:target_mount_x/y/z`. Those inputs have no target defaults. The plain
antenna Xform does not duplicate this interface. A passive antenna needs no
station or `SolarSystem`; a target positioned relative to a celestial body
still requires that scene's celestial composition.

## Invariants

**1. Nothing here is gated on rendering.** `lunco-environment` is **render-free** —
it has no `render` feature and must not grow one ([`render-decoupling.md`](render-decoupling.md)).
Gravity, the earthshine fill and **the sun feed** all run headless.

> The `solar` module was once behind `#[cfg(feature = "render")]` despite naming
> nothing render-related. The consequence was silent: **a sun-tracking Modelica model
> running headless received nothing at all** — no error, no warning, just zeros. If a
> module here needs a renderer, it is in the wrong crate; the two things that genuinely
> did (`wire_terrain_materials` / `shade_dynamic_entities`, and the `Bloom` arm of
> `SetEnvironmentLight`) now live in `lunco-render-bevy`.

**2. Direction normalization has one owner.** The generic provider converts
finite position displacement to `UnitDirection3` once. Rigid frame rotations
preserve unit length; downstream Modelica models consume that contract directly.
Authored panel normals remain independently normalized because they are model
parameters, not coordinate-conversion output.

## Modelica `inner`/`outer` analog

Modelica's `inner World world` / `outer World world` pattern, implemented
in ECS:

| Modelica | LunCoSim |
|----------|----------|
| `inner World world` | `GravityProvider` component on the body entity |
| `outer World world` | `GravityBody { body_entity }` component on consumer entities |
| `world.g` | `LocalGravity::acceleration()` cached on consumer entities |

## Status

- **Gravity:** implemented. `LocalGravity`, `compute_local_gravity`,
  `sync_local_gravity_to_avian` (the Avian acceleration projection) all live in
  `lunco-environment`. Replaces the previous standalone `gravity_system`
  in `lunco-celestial`.
- **Light of the atmosphere:** implemented. `lunco_environment::air` owns the
  parameters of a body's air and computes its sky and the sunlight below it.
- **Density and pressure of the atmosphere, radiation, magnetic field, thermal
  ambient:** scaffolded
  in the crate README as templates for future work; no implementations yet.

## Integration with co-simulation

Modelica models declare environmental needs as `input`:

```modelica
model Balloon
  input Real g = 9.81;            // will be injected from LocalGravity
  input Real airDensity = 1.225;  // from LocalAtmosphere (when implemented)
  // ...
end Balloon;
```

`lunco-environment` writes the probe's current gravity samples and requested
direction triplets to its `SimComponent.outputs`. Cosim topology remains an
ordinary USD output-to-input connection, and Modelica consumes the values at
its configured communication points. An absent provider sample is removed and
reported; the bridge does not inject an input-side alias or keep a second
per-body projection cache.

## See also

- [`../../crates/lunco-environment/README.md`](../../crates/lunco-environment/README.md) — engineering docs, how to add a new domain
- [`22-domain-cosim.md`](22-domain-cosim.md) — where the injection happens
- [`../../crates/lunco-celestial/`](../../crates/lunco-celestial/) — celestial bodies and their providers
- `specs/018-astronomical-environment` — detailed environment spec

Physical solar probes, sampling geometry, optical proxy selection, required
co-simulation samples and Modelica consumers are defined in
[the terrain illumination contract](terrain-layered-rendering.md). `SunState`
keeps physical W/m2 separate from render lux. Fixed lighting uses the authored
Sun direction and the one-AU physical calibration; celestial lighting applies
the provider's inverse-square distance at its admitted celestial epoch.

Fixed lighting selects the primary mount’s single unscoped authored
`DistantLight`. Direction comes from the composed transform in the active
physics frame and illuminance comes from the resolved UsdLux photometry.
Changing or undoing either authored channel updates its runtime consumer.
Live controls last until their channel changes in the authored source or the
scene is replaced. The DistantLight projector updates photometry, color, angular
diameter, shadow enablement, and cascade bounds from the exact changed
properties in each native notice. Mounted children keep their identities.
Preview lights and additive mounts have separate identities.

Before co-simulation initialization, `InitializationSampling` reuses the physical
gravity, direction and solar sample producers without advancing the fixed clock.
This lets required Modelica inputs be admitted while scene readiness holds that
clock. Terrain and collider preparation must be admitted before a solar visibility
sample is published; malformed authored sampling still produces a runtime fault.
