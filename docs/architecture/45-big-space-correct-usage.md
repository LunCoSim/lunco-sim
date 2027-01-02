# 45 — BigSpace and reference-frame contract

> Status: Active · Audience: contributors touching coordinates, cameras,
> physics, celestial placement, or terrain.

This contract covers the `LunCoSim/big_space` fork pinned in the root
`Cargo.toml`. `big_space` is the precision representation; it is not the
semantic reference-frame model.

## Semantic frames

`lunco-celestial::ReferenceFrame` is the only semantic frame tag used by the
runtime. `lunco-celestial-spatial` is the runtime package that projects those
semantics into the Bevy/BigSpace scene hierarchy. The lightweight
`lunco-celestial-spatial-core` package owns the shared frame and surface
coordinate contracts used by consumers that do not install that runtime:

- `World` — the persistent scene/world frame.
- `EclipticJ2000 { center }` — non-rotating axes centred on a named NAIF body.
- `BodyFixed { body }` — IAU/WGCCRE rotating axes for a named body.

`lunco-celestial-spatial-core::ReferenceFrameIndex` resolves each declaration to exactly one `Grid`. Missing
or duplicate declarations return `None`; callers never choose the first grid,
infer a frame from entity order, or silently substitute identity.

Analytical conversions use the typed f64 frame tree. Projection between live
BigSpace grids uses the core package's `transform_pose_between_reference_frames`. The caller
declares source and target semantics; it never handles `CellCoord` directly.

## One precision hierarchy

`lunco_spatial::ensure_world_root` creates or returns the one persistent shell:

```text
WorldRoot (BigSpace + Grid)
└── WorldGrid (canonical scene mount)
    └── … the grid the viewing camera stands in, often WorldGrid itself
        └── OriginAnchor (grid-direct frame at the viewing camera)
            └── RenderOrigin (the one FloatingOrigin, at the anchor's centre)
```

Celestial projection adds named nested grids under that shell. A body-fixed
grid rotates with its body; its body entity remains an identity child. The
matching inertial grid is a sibling and does not spin. A mounted site has its
own nested scene Grid below the body-fixed surface Grid:

```text
body-fixed surface Grid
└── Site/Scene Grid (UsdSceneRoot)
    ├── terrain
    ├── rover or lander root
    └── surface camera roots
```

Terrain and vehicles are siblings under that site/scene frame. A vehicle is
never parented to a terrain mesh: terrain owns the authored ground surface,
while the vehicle root owns its identity, physics body, and visual subtree.
Every top-level USD prim below the scene Grid is a direct Grid child with its
own `CellCoord`; descendants below that prim remain ordinary children rooted
in `LowPrecisionRoot`. Inertial cameras and inertial trajectories use the
non-rotating grid.

There is one `FloatingOrigin` per `BigSpace` root. It sits permanently at the
centre of the grid-direct `OriginAnchor`. BigSpace renders relative to the cell
centre of the marked entity and ignores its translation, so a marker directly in
the camera's grid would put the camera up to a cell from the render origin. Near a
spacecraft that crosses a cell per frame, f32 rounding at such an offset shakes
the picture. The anchor holds still while the camera is within
`RENDER_ORIGIN_REACH_M` of it. The viewport reconciler hangs the anchor in the
camera's own grid, composes the selected camera's authoritative f64 pose there and
updates the anchor's `(CellCoord, Transform)` split, so rendering recenters on the
view without moving the semantic world root, site frame, camera hierarchy, or
avatar identity.

The grid of the anchor decides what moves in the picture. A site turns and
travels with its body through `WorldGrid`. From an origin in `WorldGrid` every
object on the site would get a new `GlobalTransform` with each celestial step,
rounded differently each time, and would be culled, extracted and shadowed anew.
From an origin in the site's grid it keeps its `GlobalTransform`, and only the sky
moves. Render axes are therefore the axes of the camera's grid: take a direction
from a `GlobalTransform` or from the local origin of its grid, never from
`WorldGrid` axes. Without a camera the anchor rests at the centre of the
`ActivePhysicsFrame`. When its grid is despawned, the shell puts a new anchor into
`WorldGrid`.

The same camera owner publishes `RenderOriginController` on the anchor, binding
its camera and `WorldGrid`. Near-ground draw admission uses the spatial owner's
`RenderPrecisionQuery` with that exact lease. Its coordinate certificate includes
the native maximum origin remainder, nested-grid narrowing and GPU affine
arithmetic on both sides of a possible cell change. A small camera displacement
does not imply a small render-origin displacement. Shared ancestor rounding is a
common translation; differing grid branches contribute relative error. Unknown
controller motion or an unsupported hierarchy remains unavailable to admission.

The world shell validates this ownership and archetype contract every frame.
It also requires exactly one valid `WorldRoot` and exactly one direct-child
`WorldGrid`; an absent, duplicate, malformed, or misparented singleton is
published as a structured `world-shell` runtime error. `ensure_world_root`
fails fast if duplicate `WorldGrid` state already exists, so no consumer can
bind the first matching entity. The shell does not repair invalid origin or
world topology.

The world-grid precision parameters are set before the shell is created:
`WorldGridConfig::cell_edge_length` and `switching_threshold`. The latter is
a precision/hysteresis value, not a world-extent setting. A configuration
change does not mutate an existing `Grid`; restart the world shell to apply a
different grid definition. Non-finite or non-positive edge length, or a
negative threshold, is rejected at shell creation and published as a
`world-config` owner diagnostic if a live resource is later corrupted.

## Precision boundary

All authoritative positions, velocities, rotations, frame transforms, and
physics values are f64. The only final representation step is:

```text
semantic f64 pose → target Grid::translation_to_grid → (CellCoord, Transform)
```

`Transform` is cell-local render/bridge state. `GlobalTransform` is derived
and camera-relative; it is never an ephemeris, telemetry, network, or physics
source of truth. Physical runtime reads use
`lunco-physics::SimulationPoseQuery` or `SimulationPoseReadState`. Both share
one bounded ownership walk. The physics gate initializes immutable API reads
with World-owned `SystemState<SimulationPoseQuery>` metadata. Each
`SimulationPoseReadState` borrows that exact World and a non-blocking metadata
lease; `pose(entity)` and `position(entity)` read its current components.
Unavailable or contended metadata is a query miss, reported by the calling API.
Only component/archetype access metadata survives a lease, so scene replacement
does not retain poses or entity identities. The nearest rigid body supplies its seeded native
f64 pose, and a mounted descendant composes only its local chain below that
body. An unseeded body makes its mounts unavailable too. Entities without a
native or prescribed ancestor use the BigSpace hierarchy. Analytical providers
publish `PrescribedSimulationPose` at communication boundaries in the active
frame; pending, stale, invalid or ambiguous ownership is unavailable. Spatial
placement reads use
`ActiveFramePoseQuery`, `grid_relative_pose`, or the typed frame conversion
helpers.

### Writing live poses

A body has two poses. `Position`/`Rotation` hold the pose physics has solved.
`Transform` holds, outside the fixed step, the interpolated pose being drawn,
which trails it by up to one step. A write expressed against one while its value
was read from the other leaves that difference behind as an error that changes
every drawn frame. So:

| Write | Owner |
|---|---|
| Active-frame pose of an existing entity | `SimulationPoseQuery::child_storage` (or `to_local` for an arbitrary parent) |
| Active-frame pose of a new child of a `Grid` | `pose_in_grid_to_child_storage` |
| Orientation of a mounted part relative to its parent | `RotateEntityLocal` / `set_local_rotation`, which reads no pose |

The `Transform`-walking converter accepts only a `Grid` parent, so a moving
parent cannot be passed to it; spawns under a plain scene root convert with
`SimulationPoseQuery::to_local`. A pose command writes a physics body's
translation and rotation together, both from the physics pose, and publishes the
same pose to `Position`/`Rotation`: the bridge reads an external `Transform`
write as the body's whole pose.

### Drawing live poses between ticks

A window draws between two simulation ticks. A live pose of an entity that is no
rigid body travels to the window with the tick it was written in
(`presentation_world/live_poses.rs`) and is eased over that tick at the drawn
moment, like a rigid body's snapshot pose.

A drawn position is `(CellCoord, Transform.translation)`, and the pair is one
value. The same place has many such pairs, and BigSpace may replace one by
another on any frame. So an eased position keeps both ends as offsets in the
cell of the newer pose, converts the older end by whole cells
(`(old_cell - new_cell) * cell_edge_length`, in f64), and writes the cell
together with the offset on every eased frame. Taking a tick changes the pair
and never the picture. A spacecraft that crosses a cell on every tick, and two
vehicles that cross a border on different ticks, are eased like any other
motion. Code that eases or blends a position on a grid follows the same rule:
never compare or interpolate offsets of different cells.

Environment direction projections follow the same boundary. A source id names
one finite target entity or one explicitly framed infinite ray; the resolver
converts that source to each `EnvironmentProbe` frame through the shared
simulation-pose reader and constructs a `UnitDirection3` once. It does not read
`GlobalTransform` for simulation inputs. Generic Modelica consumers expose
`target_mount_x/y/z`; changing the source wire changes the target without
changing the model or adding an Earth/Sun/Moon conversion path. Render
projection may read a finalized `GlobalTransform` only after BigSpace
propagation, for presentation and shadow consumers.

`lunco-physics::body_mass::with_geometry_preparation` configures Avian's native
collider backend and mass plugin on `PhysicsGeometryPreparation`. The spatial
bridge supplies rootless `ColliderTransform` values before native scale cooking,
mass recomputation and the body-owned collider reduction. That one preparation
schedule runs during `PreUpdate` admission and before each fixed solver step;
its ordered passes use Bevy's native single-thread executor on the invoking
thread, and it never advances time. Initial attached-collider poses and native tree bounds
are published afterward, in `PhysicsGeometryAdmission`. USD dynamic admission
orders after that set before publishing `PhysicsStateReady`. Consumers therefore
observe prepared geometry and COM before the first simulation tick. Collider
insertion is provisional; presentation `GlobalTransform` is not the admitted
source of collider scale.
`PhysicsHierarchy` in `lunco-usd-avian-core` records which bodies and colliders hang
below each node, so neither the pose pass nor the collider pass searches the scene for
them. Observers on the components that decide the answer, including `Disabled`, are its
only writers. A removed parent invalidates the relative collider transform even when its
local transform stays unchanged: the collider is placed again and recomposed in the
next preparation pass, before native collision and mass consumers run. A node between
a body and its collider passes on its whole transform; the body and the nodes above it
pass on only their scale, so moving them recomposes nothing. A new pass that needs the
physics below a node reads this index.

Within one preparation invocation, colliders share validated hierarchy prefixes:
the composed native transform and complete depth from the root. The queries supplying those facts remain immutable during propagation.
The depth of a cached prefix still counts toward the hierarchy limit, and each
new node's rotation is validated before its result can be shared. Prefix entries
are cleared between invocations; only allocation capacity is retained. Plain
leaves without a collider transform cannot invalidate a collider hierarchy.

The shared application composition also uses Bevy's native single-thread
executor for `FixedPostUpdate`, which wraps the ordered physical pose admission,
geometry preparation, native solver and writeback chain. Avian retains ownership
of its inner schedules and parallel queries; Modelica keeps its worker pool.

Pose invalidation stops at the active physics frame: ancestors above that
boundary change its render representation, not a body's local physics pose.
Changed plain leaves cannot invalidate another body's pose. The bridge still
captures their exact representation history so later child insertion uses
current state. Physical ancestor changes below the frame retain the ordinary
pose refresh path, including validation and velocity transport.

Presentation systems that solve a pose repeatedly must compare each derived
`Transform` and `CellCoord` value before mutating it. Bevy change detection is
the input to BigSpace's dirty-subtree pruning; assigning an equal value still
marks the component changed and turns an otherwise stationary hierarchy into
real propagation work. This is an idempotence requirement, not a workaround or
a replacement for fixing a genuinely dirty producer.

Entities whose high-precision placement is immutable for their whole lifetime
should carry BigSpace's existing `Stationary` component. Streamed globe and
terrain visual tiles follow this contract: LOD changes replace entities rather
than moving their `(CellCoord, Transform)`, while visibility and material
intent remain independent presentation state. `Stationary` still receives the
initial propagation and floating-origin updates. It must not be used on
physics tiles, cameras, avatars, or any entity whose transform/cell/parent can
change; those entities remain on BigSpace's normal update path.

This applies to every camera pose owner, not only avatar modes: the shared
interaction interpolator, mounted USD cameras, cinematic path cameras, and the
persistent `OriginAnchor` all commit through value-based writes. Camera mode
selection and pose production remain application-owned; BigSpace only consumes
the resulting `(CellCoord, Transform)` state and propagates its derived
`GlobalTransform`.

An entity migration is one atomic `(ChildOf, CellCoord, Transform)` operation
through `lunco_spatial::attach::migrate_to_grid`. Compute the complete f64 pose in
the destination frame first, then write the destination representation. Do
not reparent first and repair the pose next frame.

### Terrain-attached render coordinates

Rasterisation correctly consumes floating-origin `GlobalTransform` values, but
periodic geometry that is authored in the terrain's Cartesian frame must restore
the stable authored frame before evaluating its coordinates.
`lunco-render-bevy` owns this bridge through the `blueprint_origin`,
`site_frame_origin`, and `site_frame_rotation` engine shader
parameters. The blueprint shader performs that conversion before computing grid
coordinates. When a scene has an `ActivePhysicsFrame`, the bridge reads that
frame's finalized render `GlobalTransform` for both origin and inverse rotation;
it does not re-project the semantic f64 pose through `WorldGrid`, because that
would round a nested hierarchy a second, different way. The bridge is projected
in `PostUpdate` after BigSpace's `PropagateLowPrecision` phase, so its frame
parameters and mesh transforms use the same finalized floating-origin state.
Semantic pose and physics continue to use the f64 hierarchy; this is a render
projection only. Do not use a render-relative global X/Z directly for an
authored site grid, and do not move the terrain or physics frame to compensate
for a visual pattern.

The same render boundary applies to terrain sun consumers. The shared direction
resolver supplies the render light's semantic orientation; `SunState` carries
irradiance only. The light-local pose is projected before BigSpace propagation,
and `SunRenderState` is published from the finalized scene-sun
`GlobalTransform` afterward. Every consumer that
converts that direction through a terrain `GlobalTransform` runs after
`PropagateLowPrecision`. This includes static terrain material wiring,
horizon-cache bake decisions, and streamed-tile cache validity. Streamed-tile
shadow intent is then bound through `TerrainSurfaceSet::RenderShadowBinding`, so
the tile material never combines a finalized mesh transform with a
previous-frame terrain-local sun direction. The projection is change-gated by
the semantic source revision, active frame identity, the exact BigSpace
ancestor chains, and the light's authored local transform; unchanged frames do
not rebuild f64 world poses. The finalizer rejects a light/frame disagreement;
there is one projection boundary and no render-frame correction or offset.

## Physics boundary

`ActivePhysicsFrame` identifies the single local frame used by Avian for the
currently mounted physical scene. `lunco-usd-avian-core::BigSpacePhysicsBridgePlugin` owns the f64
`Position`/`Rotation` ↔ BigSpace representation and collider propagation.
The persistent `WorldRoot`/`WorldGrid` shell does not install this resource;
the application binds `WorldGrid` explicitly for a flat scene, and scene
mounting replaces it with the authored site grid when that contract resolves.
Avian must not derive authority from camera-relative `GlobalTransform`.

Celestial ancestors may translate or rotate while the rover remains stable:
the bridge converts into the active body-fixed frame before physics and writes
the solved pose back through the same frame. Every physical body and collider
must belong to that active frame or be rejected by the bridge. The bridge
publishes an owning `usd-avian/physics-frame` diagnostic and raises the shared
`PhysicsHolds::FRAME_CONTRACT` hold for a missing, invalid, or disconnected
binding. The Avian `StepSimulation` set and bridge sync passes are directly
gated on the same contract, so no solver tick or force accumulation occurs
while the diagnostic is present.
`lunco-usd-avian-core` invalidates its shared frame-contract result through
native component lifecycle observers for physical membership, Grid/CellCoord
presence and immutable ChildOf insertion/removal. Admission and fixed-frame
consumers independently observe the same resource change ticks; neither clears
the other's notification. Ordinary Transform and CellCoord value updates do
not invalidate connectivity. Active-frame changes, including removal, also
invalidate the result. The complete validation remains at its existing
admission and fixed-frame boundaries, with the same diagnostic and solver hold.
When the selected site Grid itself is atomically reparented during scene
mounting, bodies below it are reseeded from their new site-local hierarchy;
their authored initial velocity vectors retain those local axes until the first
native solver writeback. `BridgeShadow` records that writeback separately from
admission seeding, and disabled bodies do not establish simulated state. Bodies
that have already integrated transport their velocity vectors into the new axes.
A normal active-frame switch without frame reparenting transports the complete
existing physics pose.
During admission across a frame switch, fresh bodies are seeded directly in the
selected frame so readiness never waits for a fixed step that admission itself
has blocked. Any simulated body still carrying the previous frame remains
there until the next fixed boundary; the bridge transports only those bodies,
then advances the recorded frame. This keeps the solver from seeing a mixed
frame state and avoids deadlocking scene readiness on the physics clock.
The production `authored_initial_velocity` gate checks ascent, descent, lateral
motion, joint-connected motion and USD angular-velocity units through site
admission. `planetary_flight_surface` covers subsequent integration across cells
and the globe/terrain contact boundary.

The shared backend admission contract lives in `lunco-physics::avian_backend`.
In this f64-physics build Avian's OBVHS spatial-query and collider-tree
boundaries narrow points and AABBs to f32, so finite f64 values outside that
range are not valid backend state. The BigSpace bridge owns lifecycle admission:
before a physics step it validates changed body poses, effective child-collider
poses/scales, tight AABBs, and the exact grown bounds used by Avian. An invalid
value raises the scene-scoped `RuntimeFaults` record and
`PhysicsHolds::SAFETY_FAILURE`; every nested physics phase is gated for that
same invocation. `GridSpatialQuery` reuses the point contract after every frame
conversion. USD mesh and compound-collider projection uses fallible geometry
construction, reuses the shape/AABB contract, and rejects composite children
before Avian's flat `Compound` constructor or collider insertion observer can
see them. These are admission boundaries, not per-query workarounds or
lint-only warnings. During scene replacement, the existing `SceneMountState`
and runtime-fault gates also prevent outgoing entities from producing new ray
observations.

There are three intentionally distinct rejection layers. The USD projection
plan rejects malformed composed transforms before ECS materialization; the
bridge validator covers finite-but-unrepresentable or newly changed runtime
poses and collider bounds; and the public `Raycast`/`GroundHeight` adapters
return no hit for an invalid query point rather than passing it to OBVHS.
Query-input rejection is not a simulation fault: only invalid engine state
raises `RuntimeFaults` and the safety hold. The bridge regression
`backend_validation_holds_unrepresentable_body_before_avian` proves the
runtime-state path, while the production
`authored_runtime_contracts_negative` scene proves the public query path.
Scene teardown clears the fault and safety hold together, so a valid
replacement scene can be admitted by the existing lifecycle owner.

Initial spatial-query readiness includes attached collider poses and native
tree bounds. After seeding a body, the bridge initializes each new child
collider from that native pose and its `ColliderTransform`, validates the
backend state, and calls Avian's maintained AABB/tree update. This preparation
does not advance physics time. It runs for newly admitted poses and shapes;
Avian retains subsequent fixed-step collider propagation. The authored
`authored_runtime_contracts` gate observes ground, attached payload and
standalone obstacle heights on the first tick, before any solver step can
conceal an incomplete initial query state.

Native fixed-step propagation retains a child collider's pose change ticks
when its computed position and rotation bits are unchanged. Avian's existing
tree update can then skip stationary bounds. Pose calculation, normalization,
signed-zero representation and non-finite diagnostics retain their owners.

The local avatar is a kinematic camera embodiment, not an authored rigid body.
Its keyboard and wheel movement uses checked Avian sphere casts and native
multi-plane slide projection against standard prop colliders from composed USD.
The sphere includes the camera near-plane footprint. The full-source terrain
sweep excludes native DEM realizations, and the retained draw-geometry query
checks presentation independently of physical support residency.
The controller converts the avatar pose and requested displacement from its
source Grid into `ActivePhysicsFrame` with
`grid_transform_between_grids`, performs the shape move there, then converts
the solved position back through `Grid::translation_to_grid`. This keeps camera
movement on the same f64 frame and collision ownership as the physics scene;
it does not change Avian's fixed-tick or substep configuration. The existing
physical collision-layer contract excludes authored non-physical layers such as
triggers and celestial helpers. Missing preparation holds the requested movement;
invalid state or exhausted capacity produces a diagnostic. Lateral input never
creates an automatic upward step.

Collision is enabled by default. The only opt-out is the explicit Twin-scoped
boolean setting `avatar.allow_through_soil`, read directly from the active
Twin manifest through the existing generic `SetTwinSetting` path. No active
Twin or a malformed value remains visible and fail-closed. Because the policy
is not cached, closing or replacing a Twin cannot carry its opt-out into the
next scene. A plain avatar USD prim therefore needs no custom collider schema;
the runtime controller reuses standard `UsdPhysics` collider facts.

## Placement and view rules

- A scene author supplies a geodetic/body anchor or another physical placement
  fact. The engine resolves the body-fixed frame and performs the mount.
- Site placement mounts only the authored site root. As soon as its `SiteAnchor`
  is projected, the root itself becomes the nested site `Grid` and the explicit
  `ActivePhysicsFrame`. It owns top-level terrain and vehicle siblings; when
  the matching body surface grid is staged, the same root is atomically migrated
  beneath it without changing the active frame.
  The avatar subsystem owns the event-driven capture and startup handoff from
  the loader's world shell into that site Grid; celestial placement does not
  query, bind, or migrate avatars.
- A camera request names a target and semantic frame. The camera system resolves
  the target grid and uses the atomic mount operation.
- A trajectory declares its reference frame. Its samples are converted once
  into the selected grid and rendered from cell-local segments.
- Surface mode uses the body-fixed frame and gravity-derived up. Moon/Earth
  view uses the corresponding inertial frame. Switching modes changes the
  camera's frame; it does not rotate or translate the entire world hierarchy.

## Invariants enforced in review and tests

1. No second `BigSpace` root or guessed `Grid` parent.
2. No raw f32 astronomical or physics position.
3. No site-pinning writer on the inertial solar hierarchy.
4. No duplicate semantic frame declaration.
5. No direct `GlobalTransform` read for authoritative state.
6. No per-frame repair, fallback frame, or next-frame reparent correction.
7. Celestial placement never reads or writes avatar/camera state; the camera
   subsystem is the sole owner of camera frame migrations.
8. No physical entity outside `ActivePhysicsFrame`.
9. Scene replacement invalidates old roots before deferred despawns.
10. Terrain is never a vehicle parent; both are owned by the site/scene Grid.
11. Every scene/Grid-direct top-level prim carries a `CellCoord`; its nested
    visual and collision descendants use the low-precision subtree.

Celestial globe/site overlap is a surface-ownership problem, not a cell-size
problem. A site scene designates its finite ground owner through the USD
terrain contract; the globe LOD clips that authored footprint through
`GlobeHandoff`. No cell-size increase, depth bias, or camera-relative offset can
resolve two coincident render surfaces honestly.

### Planetary flight and physical surface coverage

Cell recentering is representation transport, not a physical escape. BigSpace
splits a Grid-direct entity into `CellCoord` and a small `Transform` remainder;
the native bridge retains the f64 `Position`, velocity, joints and contact
ownership across that split. A real frame change instead uses the shared
atomic grid migration path. Do not create a new physics world for every cell.

A projected `SiteAnchor` marks its active site grid with
`lunco_physics::UnboundedPhysicsDomain`. `WorldBounds` must not turn the union
of currently resident static terrain into a flight ceiling or a horizontal
flight fence. Finite-world escape containment is disabled by default because
static collider coverage does not always define a vehicle's valid flight
volume. It can be enabled at system, project, or Twin scope; Twin overrides
project, and project overrides system. When enabled, ordinary bounded scenes
pause a dynamic articulated object after it leaves bounds derived from static
colliders. Non-finite state and the shared backend admission contract remain
active at every scope and in both bounded and unbounded domains. Removing the
site anchor withdraws its domain declaration.

`lunco-celestial-spatial::globe_collision` owns planetary contact residency.
Seeded dynamic bodies demand a closed, balanced cube-sphere cover through
their `GravityBody` association, current surface projection and velocity
lookahead. The cover compares each seeded body's current and predicted positions
with its last admitted demand using the rigid-body entity as the key. An ECS
query reorder therefore preserves the cover. The camera does not select physical coverage. Collision geometry
comes from `lunco-terrain-globe::GlobeSurfaceGeometry` in f64; only its rendering
adapter narrows vertices for the GPU. The exact DEM crop remains owned by its
terrain collider ring, and the shared `GlobeHandoff` supplies the physical and
visible cutout, datum and collar. The celestial picking sphere stays pick-only.
Only the finest tiles and the collar carry the edge normals of
`FIX_INTERNAL_EDGES`: every tile near a demand has the finest level, and a
coarser tile serves rays only.

Collider cooking runs asynchronously with a bounded admission budget. Results
publish in source-key order; replacement native AABBs must be live before old
cover retires. The committed resident map then owns the exact selected keys.
Near contact its collider bounds are checked on every preparation update,
including during steady flight. A new selection reopens replacement admission.
The `globe-collision-ready` hold and the typed
`GlobeColliderAdmission` progress owner keep physics at the preparation boundary
until support exists. Scene teardown retires generated entities, tasks and that
progress lease. Invalid settings or native geometry raise structured faults.
The authored `planetary_flight_surface` scene covers cell-crossing attached
flight, a fast off-crop drop and contact at a below-datum terrain/globe seam;
`escape_containment` retains the bounded-scene negative case.

### One body-fixed surface and globe grid

Each body has one authoritative body-fixed grid, exposed as
`GlobeLod.surface_grid`. It owns streamed globe tiles, terrain, site content,
physics, and surface cameras. There is no second globe frame or render-only
body hierarchy. This keeps every visible and physical child attached to the
same BigSpace frame.
Visual globe LOD reads the explicit `SceneViewport.active_camera` binding for
both window and image outputs. It does not select a camera implicitly or infer
presentation ownership from `RenderTarget::Window`; offscreen scene captures
must include the same planetary surface.

From a lunar surface, Earth stays near one sky position because the Moon is
tidally locked; the center moves mainly through lunar libration. At 100,000×,
the 27.3-day lunar month takes about 24 seconds, so that smaller motion becomes
visible over time. Earth's day/night cycle comes from its IAU axial rotation.
`CelestialTime` drives both the Earth's ephemeris position and the body's
rotation on its single body-fixed grid; BigSpace propagates the changed
cell/transform into `GlobalTransform` before rendering. Do not force the Earth
center to sweep across a lunar sky to show its day/night cycle.

`CelestialTime` is an affine child of `WorldTime`, so pause and deterministic
replay propagate through the one clock tree. Its rate scales the shared
celestial mapping. Physical provider poses and irradiance evaluate it at each
communication boundary through `CelestialClock`; rendering samples it through
`CelestialTime` for body placement, rotation, lighting and shadows. Avian keeps
its existing fixed
physics schedule; it does not run 100,000 catch-up steps. During ordinary
`FixedUpdate`, the environment resolves each probe's Sun and each sight line's
relationship target into the probe's own mount frame and writes the fixed
direction outputs to the publishing `SimComponent` before cosim propagation. Modelica consumes the generic
`target_mount_x/y/z` input at its usual communication points. A missing,
coincident, ambiguous, or unresolvable target removes the sample; once a
consumer is running, a terminal runtime fault stops simulation instead of
propagating an accumulator zero. No per-body direction cache, second model
clock, or faster physics loop is involved.

The shared celestial cadence commits the `CelestialTime` sample captured in
`PreUpdate`. One epoch/revision cursor gates rendered body placement, rotation,
illuminance and dependent projections together; a newer sample is not marked solved
until those consumers process it.

The ordinary render interpolation sample drives authored USD animation. A
surface station and its marker stay on the same physical body-fixed grid, which
already follows `CelestialTime`; do not mirror it under another frame.
Celestial body shader looks retain installed dataset albedo unless USD authors
an explicit albedo map. The generic direction resolver feeds the scene light,
shadow map, terrain shadow, horizon cache, and mount-local Modelica inputs.
Each consumer reaches its source through a probe's fixed Sun outputs or a sight
line's relationship, and uses the same BigSpace conversion. Celestial sources are positioned and rotated from the
`CelestialTime` child of `WorldTime`; no consumer selects a separate solar
time.

A sight line names its target prim by relationship; a celestial declaration
resolves through its `PhysicalPresence` link to the ephemeris body entity.

The procedural Sun disc uses the finalized world-space to-Sun direction.
Each camera reconstructs its own world-space ray; changing one camera cannot
change the shared sky material or another view's Sun position.

Focused regression coverage includes
`lunco-celestial-spatial/tests/celestial_integration.rs`, which exercises the
single Earth body grid, IAU spin, and BigSpace global propagation. Rhai scene
tests exercise the production solar and clock contracts. Other
frame/placement, bridge, and lifecycle coverage lives beside its owner.

### Quaternion continuity at the physics bridge

Pose refresh preserves the hemisphere of the current Avian `Rotation`. Matrix
decomposition or reference rebranching can produce `-q` for the same attitude;
that representation change must not undo a locked joint's admitted quaternion
sign. Avian's XPBD fixed-angle correction uses the quaternion vector part. The
bridge regression exercises a sign-changing pose refresh and verifies native
constraint feedback remains in the positive hemisphere.

### Propagation cost

BigSpace treats every written `Transform` as a move, and so does every other
reader. The easing plugin writes the `Transform` of every body that has easing
endpoints, so `rest_unmoved_bodies` releases the endpoints of each body that ends
the fixed step where it started: static ground, terrain tiles and parked bodies
cost no propagation. Both Worlds run it in `FixedLast`. `EasedRecenterPlugin`
splits an eased entity before BigSpace does and moves its endpoints into the new
cell with the sample.

BigSpace's propagation systems start from the entities that changed and handle
small amounts of work on the calling thread, so the application runs them without
its own condition. It gates only the origin computation, on origin and hierarchy
changes. `LocalFloatingOrigin::is_local_origin_unchanged` describes the result of its last
computation, not a persistent dirty state. After an origin change the
origin-computation set must run once more on the next stable update to report the
settled relationship; the application records whether that follow-up is pending. Test the
shift, settle and stable-frame sequence at the application schedule boundary.

## Diagnosing jitter or a wrong pose

When a camera, body, rover, trajectory, or line jitters or sits in the wrong
place:

1. Name its semantic `ReferenceFrame` and its owning `Grid`. The frame index must
   hold exactly one declaration.
2. Check that the producer computed an f64 pose in that frame, and that
   `translation_to_grid` of the destination grid split it exactly once.
3. Check that it was attached atomically and has one transform writer. Camera
   pose owners include the interaction easing, mounted and path cameras, and the
   `OriginAnchor`.
4. Physics: check that `ActivePhysicsFrame` is bound to the intended `WorldGrid`
   or site grid, and that the bridge's frame diagnostic and
   `PhysicsHolds::FRAME_CONTRACT` are clear. Read the bridge pose, not
   `GlobalTransform`.
5. Mounted scene: the scene root is a nested `Grid`; top-level terrain and
   vehicle roots are siblings with their own `CellCoord`; their descendants are
   not extra grids.
6. Terrain-attached rendering: the shader receives the frame's render origin and
   inverse rotation, and every terrain-local Sun direction, horizon-cache bake
   and tile shadow binding runs after `BigSpaceSystems::PropagateLowPrecision`.
7. Site lighting and solar poses: there is at most one `SiteAnchor`; ambiguous
   authoring gives a diagnostic and no selected site frame.
8. Repeated presentation solves: equal `Transform` and `CellCoord` results are
   not assigned.
9. Flight that leaves the resident terrain: tell cell recentering from
   `physics-body-escaped`. A site grid carries `UnboundedPhysicsDomain`; resident
   static AABBs are prepared contacts, not the flight domain.
10. Landing off the crop: check the body-demanded planetary collision cover and
    its `globe-collision-ready` lease apart from camera LOD. Never enable the
    mean-radius celestial picking sphere as ground: it would obstruct terrain
    below the datum.
11. Support placement before the broad phase is built: a one-shot raycast uses
    Avian's exact collider geometry, and rigid-support admission uses
    `collision::collider::contact_query::contact`. A support AABB's maximum height
    would turn a rotated collider's envelope into a false surface.

Do not add a guard that corrects an invalid pose afterwards. Fix the producer,
the frame declaration, or the owner that made the invalid state possible.
