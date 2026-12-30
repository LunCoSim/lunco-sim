# 23 — Environment Domain

> Status: Active · Audience: contributors on gravity, sunlight and celestial-body providers

Environment is computed for each entity from its place, because a balloon on Mars and a
rover on the Moon can share one simulation. A provider on the celestial body describes
the physics, a `Local*` component caches the value, and consumers read the cache.

```
GravityProvider (body)  ->  LocalGravity (entity)  ->  Avian ConstantLinearAcceleration
                                                   ->  environment probe ports
```

Built: gravity, sunlight with visibility, earthshine, and the light of an atmosphere
(`lunco_environment::air`). Not built: air density and pressure, radiation, magnetic
field, ambient temperature. The [crate README](../../crates/lunco-environment/README.md)
shows how to add one.

`lunco-environment` is render-free and must stay so: gravity, earthshine and the Sun
ports run headless. Code that needs a renderer belongs in `lunco-render-bevy`
([render decoupling](render-decoupling.md)).

This is Modelica's `inner`/`outer` pattern: `GravityProvider` on the body is the `inner
World`, `GravityBody { body_entity }` on a consumer is the `outer World`, and
`LocalGravity::acceleration()` is `world.g`.

## Gravity

- Only bodies linked to a provider get surface gravity, computed in `FixedUpdate` from
  the simulation pose, never from a rendered one.
- `LocalGravity` is applied as an acceleration. A Modelica model must not subtract
  weight.
- A change of the field wakes a sleeping body; a change of place alone does not.
- Keep the `double` type along a gravity wire. A `float` override narrows the sample
  before the model sees it.

## Environment probes and sight lines

A probe is a prim that publishes the environment at its place as fixed ports, so a
reusable vehicle can use them without naming anything in the scene. Models connect them
with ordinary USD wires; nothing is injected into a model's inputs.

| Source | Outputs |
|---|---|
| Probe | `gravity_x/y/z`; `sun_direction_x/y/z` (unit vector in the probe's frame), `sun_angular_radius`, `sun_visibility`, `sun_irradiance_w_m2` |
| `LunCoSightLine`, a child of a probe with `rel lunco:sight:target` | `direction_x/y/z`, `range_m`, `angular_radius`, `visibility` |

- The target of a sight line may be a celestial body, an authored `DistantLight`, or any
  prim with a simulated pose. To aim at something else, edit the relationship.
- A reusable asset leaves the relationship unbound, and the scene that composes it binds
  it with an `over`. There is no default target.
- `sun_irradiance_w_m2` is the unobstructed value. Multiply it by `sun_visibility`.
- Visibility is the smaller of two parts: the share of the disc that other bodies leave
  clear (umbra, penumbra) and the terrain's
  [own sample](terrain-layered-rendering.md). The dimming by air is not in it; the
  [computed sky](50-usd-driven-visuals.md#the-sky-of-a-body-with-air) dims only the
  picture.
- Ports carry units, bounds and frames. A missing, ambiguous or coincident target
  withdraws the sample with a diagnostic, and a running consumer then faults. It never
  receives zero.
- Bodies, orbits and probes are sampled at the same instant and tick.
- A direction has three `double` components from one provider. `lint_usd.rhai` reports
  incomplete or mixed triplets, narrowing, a sight line outside a probe, and an unbound
  target in an assembled scene.
- A spawnable component may leave its `target_mount_x/y/z` inputs unconnected. An
  assembly may expose a member's triplet as `<member>_target_mount_x/y/z`.

`components/comms/antenna.usda` is passive geometry. `antenna_tracking.usda` adds the
moving links, hinges and controller; a scene gives its `inputs:target_mount_*` a sight
line's `outputs:direction_*`.

## Sunlight

`LunarSun` holds the calibration at 1 AU: 1361 W/m², 128 000 lx, and the Sun's angular
diameter. `SunState` keeps physical W/m² apart from the lux of the drawn light. A scene
with celestial bodies scales both by the inverse square of the distance. A scene without
them uses its one authored `DistantLight`.

- Edits of the light in USD update the running light. A live `SetEnvironmentLight` holds
  until the same channel changes in the source or the scene is replaced.
- The ephemeris evaluates each instant once and reuses the exact result. It does not
  round time.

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

### Exposure

The brightness of a pixel is illuminance divided by 2^EV100, so neither number means
anything alone. The lunar pair is 128 000 lx with EV 16, which shows 0.13-albedo soil as
middle grey. An exposure chosen for a dim studio light makes a lunar scene white, and a
dim light under EV 16 looks black. **Raise EV100 to darken.**

`LunarSun` does not carry exposure: it is presentation. In order of priority it comes
from the camera's fixed EV100 in **Image controls…**, then **Settings → General → Fixed
viewport exposure**, then `lunco:env:exposureEv100` of the scene. See
[camera image controls](render-decoupling.md#camera-image-controls). Author cinematic
values in the scene that wants them, not in a shared asset.

### Ambient light is the sum of untextured domes

Uniform fill light is a standard `DomeLight` without a texture. Several add up, as
UsdLux requires. A textured dome gives image-based light instead and adds nothing to
this sum. A star field as camera background gives no light. There is no
`lunco:env:ambientBrightness`.

> [!WARNING]
> The ambient level must have one writer. When two systems assign it, load order decides
> which one wins, and adding a sky can silently delete the fill. A second source must be
> added to the sum, never assigned.

### Earthshine

A `DistantLight` below a prim with `lunco:body` is that body's reflected light, not a
second Sun. Its colour is authored as `inputs:color`. Its brightness has no control: it
is computed every frame as `FULL_EARTH_EARTHSHINE_LUX × (1 + cos α) / 2` from the
geometry. WebGL2 supports one directional light, so the web build leaves earthshine
dark.

### Scene render settings

The `LunCoEnvironment` prim under the default prim carries `lunco:env:exposureEv100` and
`lunco:env:bloomIntensity`. Lights are authored as lights. Photometry comes from the USD
schema defaults, and a malformed value rejects the light. Preview lights have their own
setting, `editor_preview_illuminance`.

## See also

- [22 — Co-simulation](22-domain-cosim.md)
- [`lunco-celestial`](../../crates/lunco-celestial/) and
  [`specs/018-astronomical-environment`](../../specs/018-astronomical-environment)
