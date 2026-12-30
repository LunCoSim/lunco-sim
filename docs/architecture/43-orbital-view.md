# 43 — Celestial bodies and orbital views

> Status: Active · Audience: contributors adding celestial bodies, sites,
> spacecraft, or body-relative views.

`lunco-celestial` owns natural-body facts, reference frames, and analytic
propagation contracts. `lunco-celestial-ephemeris` supplies the built-in
Sun/Earth/Moon analytic model. `lunco-celestial-spatial` projects those facts
into BigSpace. Reusable frame lookup and surface-coordinate contracts live in
`lunco-celestial-spatial-core`, so camera, avatar, networking, telemetry, and
USD projection consumers do not install terrain/globe/link runtime merely to
read or publish a celestial fact. USD owns scene composition and authored
motion; Rhai owns any scene-specific asset selection.

## Body catalog

`CelestialBodyRegistry` is the single catalog of body facts. Each
`BodyDescriptor` contains:

- human name and canonical NAIF/ephemeris id;
- mean radius, greatest depth of the surface below it, and gravitational
  parameter;
- optional sphere-of-influence and parent id;
- the IAU/WGCCRE rotation model.

Known ids are named in `lunco_celestial::ephemeris_id` (`SUN`, `EARTH`,
`MOON`, and the barycentre ids). Runtime code must use those constants, not
repeat integer literals. A projected `CelestialBody` is created with
`BodyDescriptor::body_component`, so name/id/radius cannot drift between
spawners.

The IAU rotation elements are the only rotation authority. Pole, prime
meridian, spin rate, and body-fixed quaternion are derived from those elements
at the requested epoch. Missing catalog/ephemeris data returns `None`; it is
never replaced with the Sun's centre or identity rotation.

## Orbits owned by a model

A prim with `LunCoOrbitStateAPI` takes its orbital motion from a co-simulation
participant, normally a Modelica model. `lunco:orbit:body` names the central
body. The prim publishes the celestial clock and receives a state:

| Port | Meaning |
| :--- | :--- |
| `outputs:celestial_time_s` | Celestial time at the end of the interval the model is stepped over, seconds since J2000 (TDB) |
| `outputs:celestial_rate` | Celestial seconds per simulation second |
| `inputs:orbit_time_s` | Celestial time the state belongs to |
| `inputs:orbit_position_x/y/z` | Body-centred position, m |
| `inputs:orbit_velocity_x/y/z` | Body-centred velocity, m/s |

Vectors use the frame `lunco:orbit:*` elements are measured in, with +Z along the
pole and axes that do not turn with the body. No engine axis convention reaches
the model.

`orbit_state::apply_orbit_states` converts each state to the osculating
`KeplerOrbit`, so placement, physical poses, solar poses, links and cameras have
one orbit representation. Every state names its own time, and the orbit is
continued from it to the epoch a reader asks for. A model stepped on the fixed
simulation tick therefore stays right at any celestial rate and at any
communication period, and the body keeps moving when the celestial clock is
changed while physics is paused.

`LunCo.Orbits.SecularOrbit` is a function of `celestial_time_s`: use it for fast
clocks and after seeks. `LunCo.Orbits.OrbitDynamics` integrates the equations of
motion at `celestial_rate`, with an applied acceleration for thrust and drag.
Author `lunco:program:solverTolerance` for a run of more than a few orbits: the
live default of 1e-6 is an error of 7 m in a low orbit at every step. A
seek of the celestial clock does not move it, and its solver must resolve the
orbit within one tick.

`LunCo.Orbits.EarthOrbitForces` gives the acceleration from air drag, the Sun and
the Moon; connect it to `OrbitDynamics`. For a satellite of 4 kg at 550 km, drag
moves the position by 16 km in three days, the Sun and the Moon by about 0.3 km
in a week. Next to a flight in NASA's GMAT R2026a with all its forces, the model
stays within 2 km for three days (`Examples.ForcesAgainstGmat`, gated by
`assets/scenes/tests/orbit_forces.usda`). `SecularOrbit` has `decay_m_day` for a
steady fall. What the air really does depends on the Sun's activity, which
`density_factor` stands for: at solar maximum drag can be ten times stronger.

Speed and step are the ordinary controls of any participant, and none of them
changes the orbit:

| Control | Effect |
| :--- | :--- |
| `SetTimeTransport` `rate` | Everything, 0.1 to 64 times real time |
| `SetCelestialClock` `scale` | Sky and orbits only, up to 100 000 times |
| `SetSimulationRate` `hz` | Step of physics and of every model |
| `lunco:program:communicationPeriod` | Longer exchange step of one model, a whole number of ticks |
| `lunco:program:solverTolerance` | Error the solver of one model may make in one step |
| `RunExperiment` `dt`, `solver`, `tolerance` | Batch run without a scene, as fast as possible |

`LunCo.Orbits.Examples.LowEarthOrbit` supplies its own clock, so it runs as a
batch experiment.

A state that is not finite, has no orbital plane, or is on an escape trajectory
raises the fault `orbit-state-invalid`. Ports that no model feeds are reported as
`orbit-state-missing`, and a state more than one orbit away from the clock as
`orbit-state-stale`. The prim must not be a rigid body, because one owner places
it. Handing a body over between orbital motion and Avian near the ground is not
implemented.

## Physical placement

User-facing components describe physical intent:

- `GeodeticAnchor` places a point on a named body's surface;
- `KeplerOrbit` describes a body-centred orbit. It is two-body Keplerian
  motion unless the central body's catalog entry carries a `ZonalJ2`; then the
  node, argument of periapsis and mean anomaly drift at the secular J2 rates,
  so a sun-synchronous Earth orbit precesses at about 0.9856°/day. Earth
  carries J2; the Moon does not, because low lunar orbits are dominated by
  mascons and Earth's pull rather than lunar J2. Short-period terms are not
  modeled, and TLE/SGP4 import is not part of this propagator;
- `OrbitState` takes the same motion from a connected model (see
  [Orbits owned by a model](#orbits-owned-by-a-model));
- `LibrationAnchor` describes an Earth–Moon/Sun–body libration point.

Natural bodies are evaluated from the shared `EphemerisResource`; moving scene
objects use ordinary USD time-sampled transforms. A model's catalog and geometry
do not make it a control target: possession follows its authored control surface,
and camera framing operates on the requested scene entity.

### Authored scene motion

A moving scene object is an ordinary `UsdGeomXformable` prim with a standard
`double3 xformOp:translate` time-sample channel. A long mission path may live in
a separate USD asset referenced by the scene; the referenced prim owns its
samples and remains addressable through normal USD composition.

`UsdAnimationPlugin` samples unbound USD animation from
`SimulationPresentationTime`, derived from completed physical ticks. The
presentation sample stays between completed states and holds when the physical
clock pauses. After the scene and queued projections settle, the scene-time
policy uses the TDB epoch authored on the physical scene root, or current
computer UTC converted to TDB when the root has no epoch. Time-sampled motion
waits for that selection. Author `LunCoEpochAPI` and its non-zero
`lunco:time:epochJd` for a repeatable sample origin. USD time codes map to elapsed
seconds through the stage's `timeCodesPerSecond` metadata (24 when omitted by
USD); authored sample codes are elapsed seconds multiplied by that rate.
Keep source timestamps and state values in USD's native double precision.
For a moving prim directly beneath the world `Grid`, keep translation in a
`double3 xformOp:translate`; the USD projection splits that f64 position into
BigSpace cells before narrowing the cell-local render transform. More complex
double-precision transform stacks that cannot be split without losing their
meaning fail visibly at projection.

`FrameTree` is the f64 hub-and-spoke conversion layer. It converts through the
solar inertial frame and requires the epoch, body registry, and ephemeris.
`pose.rs` resolves these components; placement then converts the complete pose
into the selected destination frame and performs one atomic BigSpace mount.

## Reference-frame hierarchy

The concrete hierarchy is:

```text
WorldRoot / Solar inertial
├── body inertial grid (non-rotating)
│   └── spacecraft and other inertial scene objects
└── body-fixed grid (rotates with IAU body rotation)
    └── surface grid
        └── terrain, ground stations, rovers
```

The body entity is an identity child of its body-fixed grid. The grid, not the
body mesh, carries the rotation. `lunco-celestial-spatial-core::ReferenceFrameIndex` maps each semantic
frame to one unique concrete grid and fails closed for missing/duplicate
declarations.

Surface terrain and rovers use the body's body-fixed frame. A star-fixed
camera or inertially moving scene object uses the body's inertial sibling.
Camera and placement systems resolve the semantic frame and use the common f64
conversion/migration path. Orbital camera views remain avatar presentation
state; moving scene objects use the USD animation path above.

## Orbit line and frame axes

Two applied schemas draw engineering annotations for any prim, in any scene:

| Schema | Draws | Option |
|---|---|---|
| `LunCoOrbitPathAPI` | the orbit the prim is on, one revolution through the prim | `lunco:orbitPath:color` |
| `LunCoFrameAxesAPI` | the prim's local X (red), Y (green) and Z (blue) axes | `lunco:frameAxes:lengthM` |

The line follows an authored orbit and one owned by a model alike, because both
are a `KeplerOrbit`. It is the closed orbit at the current epoch. The half ahead
of the prim is lighter and brightest next to it: the path it will fly. The half
behind has the authored colour and is fainter. The prediction is the osculating
orbit, so it leaves out later perturbations. Points are computed in f64 relative to the prim, so the line
passes through it at any distance from the world origin, and the planet hides
the far side. USD projection stores `OrbitPathLook` and `FrameAxesLook` in
`lunco-render`; only `lunco-render-bevy` draws.

## Following a spacecraft

`FollowTarget` puts the avatar's follow rig on a spacecraft. The rig's external
frame is then the local orbital one: up is away from the planet and yaw 0 looks
along the motion, so the planet stays below all the way round. `SetCameraFollow`
sets distance, yaw and pitch; mode `body` turns with the spacecraft instead.
A follow that cannot start fails the command with its reason: before the scene's
avatar exists, while another presentation mode owns the camera pose, or when the
target cannot be placed. A script that asks while the scene opens reads the
reason from the command result and asks again; nothing waits silently.

The orbit camera (`FocusTarget`) keeps its arm as a state of the rig. Its target
moves kilometres between frames, so an arm measured from the last camera pose
would contain the target's motion.

## A planet's shadow on a spacecraft

The scene has one Sun, and its shadow cascades reach metres to kilometres, so a
planet never falls into them. `lunco-render-bevy` (`planet_shadow.rs`) places a
sheet between the camera and the Sun instead, with its edge on the edge of the
planet's shadow. Only the shadow pass sees it. Whatever is near the camera is
then dark inside the shadow and lit outside it, while the planet's day side keeps
its light. The edge is sharp: there is no penumbra in the picture. The probe's
`sun_visibility` has the penumbra and is the value for models.

The sheet stands only between a point near the camera and the Sun; from the
Sun's own centre everything lies behind it, so the Sun's disc and glare are never
inside the sheet's shadow. The planets' globes do not cast into the Sun's shadow
map at all (`no_shadows`): a body hides the Sun through its `CelestialOccluder`,
and a globe on the line to the Sun, or one still at its grid's centre while its
ephemeris arrives, would otherwise cover the whole shadow map.

## Orbital camera poses

`OrbitCamera` is an avatar-owned presentation mode. `OrbitViewHistory` stores
the last user-controlled pose per stable celestial ephemeris id for explicit
focus changes between bodies. A surface-to-orbit scroll handoff always derives
its arm from the live camera position in the target's inertial frame; saved
orbit history must not move the camera during scroll transit. The history is
transient and is cleared when the active Twin closes or when the avatar is
demoted; it is not a scene-wide celestial fact and is never persisted as USD.

When a body has no saved user pose, `FocusTarget` seeds the orbit direction
from the camera's current region in the target's explicit inertial BigSpace
grid. It does not use a fixed world-axis or Sun-facing arrival. The existing
f64 frame conversion and atomic grid migration remain the only placement path;
the orbit writer consumes the arrival marker once.

The lunar `celestial-view` HUI shows a separate Focus mission site action while
the Moon orbit is active and the scene has a valid lunar site anchor. It
publishes that site's position as a typed f64 vector in the Moon's inertial
frame, independently of rover possession. Rhai computes the orbit angles,
reads the configurable `CameraInputSettings.orbit_direction_animation_duration_s`
(default 0.6 s), and sends `AnimateOrbitCameraDirection`. The generic camera
transition interpolates the direction along the existing orbit at a fixed
radius; it leaves orbital distance and vertical offset unchanged. The orbit
writer stays active and continues publishing the Moon orbital pin. User look
input cancels the transition, and the final direction is retained by the
normal per-body orbit history.

`CameraInputSettings.surface_mode_engage_altitude_m` controls where the camera
enters surface mode and sets the matching orbital zoom floor. It defaults to
1,000 m above sampled local DEM terrain where the active terrain covers the
camera, and uses the body's reference radius outside terrain coverage. The
configurable `surface_mode_disengage_altitude_m` defaults to 2,000 m and
preserves hysteresis under the same clearance rule while returning from
surface mode. Change both through `SetCameraInput` or the Rhai
`set_camera_surface_mode_altitudes(...)` helper.

Orbital look response uses clearance above the body's reference radius. It
starts at `orbit_surface_min_scale` (0.00002 by default), follows the configured
`orbit_look_altitude_curve_exponent` (2.5 by default), and reaches full
response at `orbit_look_full_speed_altitude_m` (1,000,000 m by default). The low
surface response keeps the camera's large body-centred orbit radius from
turning a small angular input into a large ground displacement. These persisted
settings are user camera preferences shared by orbital views; `SetCameraInput`
and Rhai's `set_camera_input(...)` helper can tune them without a Moon-specific
policy.

The `Surface` view action returns to the captured local camera pose over a
1.2 s smooth transition by default. The camera changes into the saved local
grid while preserving its current world pose, then follows a smooth arc around
the body and eases into the saved position and orientation. Its duration is
configurable with `orbit_return_transition_duration_s` in `CameraInputSettings`.

## Coordinate and physics boundary

Ephemeris, anchors, orbits, velocities, and rotations remain f64 until the
destination `Grid::translation_to_grid` split. `CellCoord` and cell-local
`Transform` are storage/render representation only. `GlobalTransform` is not
telemetry or physics authority.

Avian uses the explicitly bound `ActivePhysicsFrame`. The
`BigSpacePhysicsBridgePlugin` owns f64 pose exchange and collider propagation,
so body motion above a lunar surface does not become rover motion. Physical
entities outside the active frame are rejected instead of being silently
reinterpreted.

## Adding a celestial object

1. Add or reuse a `BodyDescriptor`; use a named `ephemeris_id` constant.
2. Author a physical intent component or USD metadata, not a grid/cell.
3. Let `FrameTree` and the placement systems resolve the f64 pose.
4. Attach it atomically to the semantic destination grid.
5. Add a frame round-trip and a real placement/physics regression.

Do not add a second body catalog, cached rotation-rate copy, raw f32 absolute
position, guessed grid parent, or fallback for missing ephemeris data.

The production scene gate exercises authored double-precision USD animation,
its BigSpace cell split, and its physical-clock pause behavior.

## Site frames and terrain ownership

A geodetic site anchor defines a coordinate frame. An orbital scene can use
that frame with the body surface alone. A local DEM or an explicitly authored
`flat-site` surface requests a local-to-globe handoff; no local surface means
no handoff. Multiple local surface owners still produce the structured
`flat-surface-cardinality` diagnostic.
