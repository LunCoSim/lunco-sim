# lunco-environment

Environmental state for each entity, computed from the celestial body it is near and
read by physics, co-simulation and presentation. It is per entity because a balloon on
Mars and a rover on the Moon can share one simulation.

Built: gravity, framed directions to the Sun and other targets, lunar lighting
parameters, terrain self-shadowing from the horizon, and the light of an atmosphere
([`src/air.rs`](src/air.rs) computes it, [`src/sky.rs`](src/sky.rs) holds what the scene
shows now). `SunState` keeps the physical direct-normal irradiance apart from the render
lux. The terrain-surface owner publishes sampled visibility and irradiance; see the
[physical illumination contract](../../docs/architecture/terrain-layered-rendering.md).

Not built: air density and pressure, radiation, magnetic field, ambient temperature, and
eclipses by a whole body beyond the loaded terrain.

The crate is render-free: a headless host runs the same conversion and publication as a
rendered one. The place of this crate in the system is in
[`23-domain-environment.md`](../../docs/architecture/23-domain-environment.md).

## What's implemented

### `LocalGravity`

The field contract belongs to `lunco-physics::kinematics`; environment computes
and publishes it for physics, sensors and telemetry.

Gravity vector at an entity's active physics-frame position, in m/s². Computed in
`FixedUpdate` when gravity, frame, provider, pose, or body-link inputs change.
`lunco-physics::SimulationPoseQuery` supplies both consumer and provider poses
in the active physics frame. Mounted probes inherit the nearest seeded body's
native pose; its presentation transform does not enter the field calculation.
An unavailable frame or native pose withdraws the surface field. Hierarchy
change detection includes ancestor native position/rotation and readiness;
withdrawn readiness invalidates the cache before another value is published.
Parent/native/spatial component removals invalidate linked surface fields;
an entity that loses its own transform also loses its cached field. These
removals do not invalidate position-independent flat fields on other entities.
This is a shared spatial/readiness invariant, not scenario policy or a Rhai hook.
Changed valid values are applied as one deferred batch,
while unresolved surface links remove stale values. In a flat field, steady
motion does not invalidate gravity: an archetypal query admits only spatial
entities missing the cached field. Steady surface work selects linked
consumers and existing fields, excluding unlinked entities with nothing to
produce or remove, including on provider or frame invalidation. Flat-field
global invalidations check all spatial entities. Provider-pose changes also
invalidate linked fields. `LocalGravity::new(acceleration)` supplies an external
field; `LocalGravity::sampled(acceleration, origin)` publishes a computed sample
with explicit `GravityChangeOrigin`, and `change_origin()` reads that provenance.
`acceleration()` reads its exact f64 vector. The sample also retains whether
a changed field came from consumer motion or from its source. The provider-pose
cache compares actual active-frame poses once per system pass; a new prescribed
sample timestamp alone does not imply source motion. The environment owner registers the provider-pose
cache as scene state, so teardown releases its retained samples before replacement.

The Avian projection updates the persistent `ConstantLinearAcceleration` vector
exactly. A position-derived update bypasses the external-force change notification,
including the final movement sample when a body falls asleep. Changed source
fields retain normal wake notifications. External pose edits use native
position/rotation wake detection. Native sleep thresholds, timers and integration
use their standard contracts.
The source is this crate's
[`Gravity`](src/gravity_types.rs) resource:

- **`Gravity::Flat`** — same vector for all entities (sandbox / single-body)
- **`Gravity::Surface`** — per-entity vector via `GravityBody` link to a body
  with a `GravityProvider`

```rust
use lunco_physics::kinematics::LocalGravity;

fn read_gravity(q: Query<&LocalGravity>) {
    for grav in &q {
        println!("g = {} m/s²", grav.magnitude());
        println!("down = {:?}", grav.direction());
    }
}
```

### Solar direction → Modelica

The direction system is universal. A probe publishes the scene Sun through fixed
`sun_direction_x/y/z` and `sun_angular_radius` outputs. Any other
position-bearing USD object, such as a celestial body, spacecraft or moving
vehicle, is reached through a `LunCoSightLine` child of the probe whose
`lunco:sight:target` relationship names it. Before cosim propagation,
`resolve_probe_suns` and `resolve_sight_lines` resolve each target relative to
its probe through `lunco-spatial` BigSpace helpers, normalize the displacement
once into `UnitDirection3`, and publish f64 direction, range and apparent
angular radius (`asin(R/d)` from the target's real size and distance). The same target can
therefore produce different vectors for two observers. A model exposes the
generic `target_mount_x/y/z` input; its wire selects the target, so changing
from Sun to Earth, Moon, or a spacecraft does not change the model equations.
There is no default target. A spawnable component may expose the complete
unconnected target input triplet for its parent assembly to wire; an assembled
consumer without a valid source connection is a lint error. The publisher
never fabricates zero components; an unresolved connected source is diagnosed
and faults a running consumer instead of selecting a guessed celestial body.

Static authored directional lights provide explicitly framed rays through the
same resolver. Celestial body positions come from the one `CelestialTime` child
of `WorldTime`; `SunState` carries irradiance only. Missing, ambiguous,
coincident, or unresolvable sources remove the sample and publish a structured
diagnostic. The authored `lint_usd.rhai` policy checks source identity,
complete double triplets, matching providers, and target cardinality.

### Lighting parameters: `LunarSun`, `FULL_EARTH_EARTHSHINE_LUX`

Physical lighting state of the lunar sky — the lighting analog of gravity. The
`SetEnvironmentLight` command live-tunes the sun, the earthshine fill light
(spawned once at startup, native render only — WebGL2 allows a single
`DirectionalLight`), and bloom. It refuses a Sun direction that celestial bodies
or [the scene's site and epoch](../../docs/architecture/23-domain-environment.md#the-sun-of-a-dated-site)
own.

### `HorizonShadowPlugin` + `HorizonMap`

Horizon-map terrain self-shadowing — the long-range half of the two-system
shadow design. Inert until a terrain carries the (USD-stamped)
`HorizonShadowTerrain` marker. It bakes the height texture and decides which Sun
each terrain's shadow image is for; the renderer that installs
`HorizonShadowCacheRenderer` draws the image.

### `EnvironmentPlugin`

Adds `compute_local_gravity` to `FixedUpdate` in the `EnvironmentSet::Compute`
set, `sync_local_gravity_to_avian`, `inject_local_gravity_into_cosim`, and the
generic demanded-direction publisher in `EnvironmentSet::Apply`, plus the
render-free lighting and horizon state. Add it once during app setup:

```rust
app.add_plugins(lunco_celestial_spatial::GravityPlugin);
app.add_plugins(lunco_environment::EnvironmentPlugin);
```

## How to add an environment domain

Follow gravity:

1. A **provider** component on the celestial body describes the field, as
   `GravityProvider` does.
2. A **`Local*`** component on the entity caches the value at its place, as
   `LocalGravity` does. Compute it once; several consumers read it in each tick.
3. A **compute system** in `EnvironmentSet::Compute` (`FixedUpdate`) reads the provider
   and the simulation pose. Start it from change detection, and compare before writing.
   When the provider or the pose is missing, remove the component. Do not write zero.
4. Register the types and the system in `EnvironmentPlugin`, and publish the value as an
   output of the environment probe.

A model then declares the input it needs and USD wires the probe's output to it. There is
no second path that injects values by input name. A default in the `.mo` file is for the
initialization of the model alone; in a scene the wire is the source, and a missing sample
is diagnosed.

What bodies do (orbits, rotation) belongs to `lunco-celestial`; what an entity feels at
its place belongs here.

## Another way to store the horizon

The horizon march could be replaced by a precomputed horizon map per texel, compressed as
a Fourier series: J. Fritsch et al., "Fast Planetary Shadows using Fourier-Compressed
Horizon Maps", HPG 2025, DOI [10.2312/hpg20251171](https://doi.org/10.2312/hpg20251171).
Nothing of it is built.
