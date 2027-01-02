# 21 — USD Domain

> Status: Active · Audience: contributors on scene structure, geometry and the 3D world

USD is the source of truth for the scene. A Twin owns USD documents; the live 3D
world is a projection of the composed active stage. You do not load files into the
world: you change the document, and the world follows.

Read [10](10-document-system.md) for documents,
[55](55-scene-addressing-and-roots.md) for addresses and mounts,
[50](50-usd-driven-visuals.md) for live values against authored edits, and
[22](22-domain-cosim.md) for programs and wires.

## Packages

Per-crate detail is in the [crates index](../crates-index.md).

| Area | Crates (`lunco-usd-…`) |
|---|---|
| Documents, operations, history; schema registry and authoring | `document`, `authoring`, `core`, `commands`, `queries` |
| Values, geometry, composition (no ECS) | `data`, `geometry`, `compose` |
| Composed stage and its reader | `bevy-stage` |
| ECS scene identity, Twin leases, loading and live projection | `bevy-scene`, `bevy-twin`, `bevy-core`, `bevy-runtime-core`, `bevy-runtime-persistence`, `bevy-runtime` |
| Visual projection | `bevy`, `bevy-mesh`, `bevy-lathe`, `bevy-light`, `bevy-camera`, `bevy-animation`, `bevy-diagnostics` |
| Authored controls, programs, scene ports | `bevy-authored-runtime`, `bevy-scene-ports` |
| Physics | `avian`, `avian-reader`, `avian-joints`, `avian-filters`, `avian-core`, `avian-contracts`, `avian-lint`, `actuation` |
| Simulation | `sim`, `sim-core`, `sim-authoring`, `sim-domain`, `sim-cosim`, `sim-shader`, `sim-telemetry`, `sim-celestial`, and the `-api` query crates |
| Editor | `viewport-core`, `viewport-runtime`, `viewport-ui`, `prim-tree-ui`, `ui` |

`UsdProjectionPlugin` spawns prims, poses, appearance intent, cameras and lights in
every host. `UsdVisualPlugin` adds meshes only where pictures are drawn.
`UsdAvianPlugin` maps physics, `UsdSimPlugin` vehicles, `UsdSimCosimPlugin` programs
and wires. Domain crates name no render type
([render decoupling](render-decoupling.md)).

## Relationship to the document system

Every edit is a typed `UsdOp` (`lunco-usd-document/src/document.rs`) with an
`edit_target` layer. It covers prims, attributes, relationships, connections, time
samples, transforms, API schemas, references, payloads, variants, activation, order,
stage metadata, profile meshes and whole-layer replacement. Authoring the operation
is also journaling and syncing it.

| Command | Use |
|---|---|
| `ApplyUsdOp`, `ApplyUsdOps { doc_id, parent_gen, label, ops }` | Durable edits. A sequence is atomic: it is validated on a private copy and published as one undo group, or rejected as a whole |
| `ApplyUsdTransientOps` | Disposable `@view@` opinions: no undo, journal or save |
| `AttachProgram` | A source-backed program with its ports and wires ([22](22-domain-cosim.md#attach-a-source-backed-program)) |
| `ResolveUsdTarget` | Whether a prim exists in the current document, its composition arcs and its edit scope |

`AddPrim { reference }` uses the referenced layer's `defaultPrim` unless
`reference_prim_path` names another prim. A root `ReplaceSource` can repair a broken
layer: the replacement is composed and checked first. It repairs the document only;
load the scene again to start it.

Do not use edits as a state bus. Live motion, door state, collider participation and
presentation have runtime owners
([live values and saved settings](50-usd-driven-visuals.md#live-values-and-saved-settings)).

### Layers and the composed stage

| | Holds | Saved | Journaled |
|---|---|---|---|
| `@root@` | the source file | `SaveDocument` | yes |
| `@runtime@` | durable edits kept out of the source file | `.lunco/runtime/<scene>`, only when the Twin sets `[settings] usd.runtime_persistence = true` | yes |
| `@view@` | derived presentation | never | no |

`UsdDocument` holds these layers as plain data that any thread may use.
`CanonicalStage` is the composed `Stage` (`root ⊕ runtime ⊕ view`, with references,
payloads and variants). It is not `Send` and stays on the thread that owns it.
Workers compose their own private stage from an immutable `StageRecipe` and return a
`UsdStageProjectionPlan`; no stage handle crosses a thread.

`UsdRead` (`lunco-usd-bevy-stage/src/read.rs`) is the one reader for the live stage,
the prepared plan and a flattened layer. Use composed reads for runtime behaviour and
authored-layer reads for questions about a document. Failures are errors, not empty
values.

### Projection

```
UsdOp -> UsdDocument (generation++) -> CanonicalStage -> change sink
                                          -> UsdSceneChangeBatch -> ECS reconcile
```

- A property edit updates its consumers in place. A prim edit respawns only that
  subtree. A composition or stage-metric change, a joint-graph change and a
  whole-source replacement rebuild the stage.
- An owner that must rebuild prepares first. If preparation fails, the old projection
  stays and the simulation faults; a partial reset is never committed.
- Physics holds while an accepted edit is between the document and the ECS.
- Consumers check the stage generation. A stale result is discarded; a missed batch
  forces a full read, never a guess.
- Work is bounded per update. `UsdVisualProjectionSettings` allows three times the
  budget while a scene loads. `UsdSimulationProjectionSettings` admits 32 simulation
  prims per update in a stable order. Neither changes physics steps.

`RestartScene` is the full reload. It drops scene state and worker state, clears
`@view@`, and reads the current text of the scene and its referenced documents, also
the unsaved ones. Partial reload of one object is not built. Do not imitate it by
respawning a visual subtree: physics, wires and Modelica sessions would stay stale.

### Queries

`QueryUsdPrim` and `QueryUsdPrims` read the composed scene or a document.

- `doc_id` and `source_entity_id` exclude each other. The second binds the read to the
  exact mounted instance.
- Placement is the default. Pass `position: false` for metadata, which skips transform
  and pose reads. A document read returns the `f64` stage matrix in
  `canonical_stage`; do not send it through a render `Transform`.
- A document edit that the scene has not applied yet is reported as not current.
- `collision_geometry: true` returns the *effective* Avian shape: cooked hulls, not
  the source mesh. `collision_bounds.fidelity` tells an exact box from a
  `conservative_geometry_envelope`.

## Which stage opens

USD has no project entry point; `defaultPrim` works only inside one file. The Twin
manifest fills that gap with `[usd] default_scene`, a path relative to the Twin root.
The active scene is never inferred from a folder of files.

| Opened | Active scene |
|---|---|
| A folder without `twin.toml` | none. Clicking a USD file opens an isolated preview |
| A Twin with `default_scene` | that scene, chosen by the `twin.lifecycle` policy |
| A Twin without it | none, with an explanation |
| A loose USD file | that file, in its owning folder (nearest `twin.toml`, else its parent) |

One scene is active. Loading another replaces it; scenes never stack. The Twin's
other USD files are a library, referenced on demand. Keep the manifest thin: it points
at a root layer, and that layer owns composition. `twin.lifecycle` (Rhai) also selects
tools, timelines, SysML and Modelica roots, and in which order.

| Intent | Command |
|---|---|
| Open a Twin or folder | `OpenTwin`, `OpenFolder` |
| Open a file | `OpenFile` ([route](55-scene-addressing-and-roots.md#4-one-mount-path-always-doc-first)) |
| Replace the running scene | `LoadScene`, `RestartScene` |
| Add a referenced object | `ApplyUsdOp` with `AddPrim { reference }`, or a persistent `SpawnEntity` |
| Save; make a folder a Twin | `SaveDocument`; `SaveAsTwin` |

### Composition closure and partial scene loading

A missing root layer fails the load. A missing sublayer, reference or payload leaves
that arc unresolved, keeps the siblings and records a warning that names both layers.
Then the required `usd.scene_composition` policy decides: the shipped one allows the
partial scene, and a Twin may answer `reject_scene`. Permission and storage errors,
malformed input and exceeded limits are always terminal. The loader never rewrites an
address to another asset: fix the authored path.

Native composition runs on a worker. In a browser it runs on the thread that owns the
scene.

## Projection details

### Primitive axes

A generated Cylinder, Cone, Capsule or Plane runs along +Y; a geometry basis turns it
onto the authored `axis`. A prim with prim children, `PhysicsRigidBodyAPI` or
`PhysxVehicleWheelAPI` shares its frame, so its entity keeps the authored pose and a
child (`UsdVisualMeshTarget`) carries the basis, mesh and look. Any other axial prim
folds the basis into its own pose (`UsdPoseGeometryBasis`), and every later writer of
the authored rotation must apply it. Mesh-local +Y stays the primitive's axis, which
shaders rely on. Authored mesh points already are in the prim frame and get no basis.
Gate: `primitive_axis_frames`.

### Compound collision ownership

Every collision prim below a rigid body becomes a native collider child of that body.
A nested rigid body starts its own ownership. The body prim's own shape sits at
identity in body space; the body's transform owns scale and placement once.

- Mass, inertia and centre of mass are reduced in `f64` from the body's own colliders
  in stable order. An explicit mass rescales only automatic inertia. An authored body
  value overrides its parts.
- When a body has shapes with purpose `proxy`, they are its colliders. A `guide` with
  `PhysicsCollisionAPI` collides and is not drawn. Inactive geometry contributes
  nothing.
- `physics:collisionEnabled` defaults to true. False admits neither collider nor
  implicit static body. A malformed value reports `usd-avian-collider-invalid`.
- A derived collision proxy (`LunCoDerivedGeometryAPI`, `lunco:derived:source`) is
  cooked again and rejected when it no longer matches its source. A Cube or Cylinder
  proxy must be a sibling with the same dimensions, axis and transform stack.

### Wheels

`PhysxVehicleWheelAPI` marks a wheel. A `PhysicsRevoluteJoint` whose `physics:body1`
targets it makes it **physical** (rigid body, collider, joint); without one it is a
**raycast** wheel. There is no wheel-type attribute. A raycast wheel splits into a
physics entity with identity rotation, so that its rays point down, and a visual child.

- The mechanical axle, the geometry basis and the body pose are three separate facts.
  Both kinds roll about the authored mechanical axle.
- Every child of a wheel moves with the hub, except a strut part with
  `LunCoSuspensionVisualAPI`.
- An active child with `purpose = render` is the render root. A vehicle replaces it
  with `active = false` and its own. It must be centred on the axle; put offset meshes
  below it. Two render roots, or visible proxy geometry over a render root, are
  rejected (`wheel-visual-contract`).
- `lunco:wheel:headingAxis` (wheel-local, default +Y) is the steering axis, for
  example a raked fork.
- A mesh collider on a rolling wheel works but `wheel-mesh-rolling-contact` warns.
  Prefer a cylinder or a raycast wheel.

Suspension, contact and slip are in [53](53-usd-suspension-specification.md).
Mount, steering and allocation come from the authored network, not from a vehicle type
in Rust.

### PhysicsScene gravity

Magnitude is in stage units per s², direction in stage axes. An omitted or negative
magnitude is standard Earth gravity; an omitted or zero direction is stage down. A
malformed value, or two scenes that disagree, reports `usd-physics-gravity-invalid`,
holds physics and keeps the previous gravity. With celestial bodies, their surface
gravity takes over ([23](23-domain-environment.md)). Gate:
`simulation_core_fifth_gravity.rhai`.

### PhysicsScene solver and continuous-collision settings

The same admitted `PhysicsScene` carries the scene's solver settings, so a Twin sets
them once in its shared environment layer and a scene or test overrides them there.
A standard PhysX attribute is used wherever one exists; `LunCoPhysicsSceneAPI`
covers the Avian settings that have none. Omitted values keep the engine defaults,
and a malformed value raises `usd-physics-scene-tuning-invalid` and changes nothing.

| Attribute | Avian setting | Engine default |
|---|---|---|
| `lunco:physics:substeps` | `SubstepCount`, 1 to 64; every `PhysicsScene` that authors it must agree | 8 |
| `physxScene:bounceThreshold` | `SolverConfig::restitution_threshold` | Avian's, 1 m/s |
| `lunco:physics:speculativeByDefault` | speculative contacts for bodies that author nothing | simulator setting |
| `physxScene:enableCCD` | false turns swept CCD off for every body, as in PhysX | not restricted |
| `lunco:physics:speculativeMaxDistance` | cap of `SpeculativeCcd::max_distance`, stage units | 1 m |
| `lunco:physics:ccdSweepThreshold` | `SweptCcd::threshold` | 0.5 |
| `lunco:physics:contactFrequencyFactor` | `SolverConfig::contact_frequency_factor` | Avian's, 1.5 |
| `lunco:physics:contactDampingRatio` | `SolverConfig::contact_damping_ratio` | Avian's, 10 |
| `lunco:physics:maxOverlapSolveSpeed` | `SolverConfig::max_overlap_solve_speed`, stage units/s | Avian's, 4 m/s |
| `lunco:physics:crashSpeed` | closing speed above which an unauthored body has crashed, stage units/s; `inf` disables | 10 m/s |

Per body, on `PhysxRigidBodyAPI`:

| Attribute | Effect |
|---|---|
| `physxRigidBody:enableCCD` | swept CCD against every body (`CcdFilter::ALL`), or none when false; omitted follows the scene |
| `physxRigidBody:enableSpeculativeCCD` | speculative contacts on or off; omitted follows the scene |
| `physxRigidBody:maxLinearVelocity` | `MaxLinearSpeed`, stage units/s |
| `physxRigidBody:maxAngularVelocity` | `MaxAngularSpeed`; authored in degrees/s as in PhysX |
| `physxRigidBody:maxContactImpulse` | caps each contact point's impulse per step, N s |
| `PhysxContactReportAPI`, `physxContactReport:threshold` | reports a contact whose normal force exceeds it, N (default 1 N) |

Each mechanism resolves per body: the body's standard flag, then (speculative
contacts only) the scene's `lunco:physics:speculativeByDefault`, then the
simulator's `continuous_collision` setting (`speculative_contacts`, `swept_ccd`),
edited under the system settings in the workbench. An authored `false` turns that
mechanism fully off for the body, and the scene's standard `physxScene:enableCCD =
false` turns sweeping off for every body, as in PhysX.
The simulator ships with speculative contacts on and sweeps off: Avian adds a
speculative contact for a gap the bodies will close within the step, so a fast
body stops at the surface instead of being found inside it, without extra
substeps, while a swept body is also traced along its trajectory once it moves
faster than the sweep threshold. Static and kinematic bodies are neither swept
nor speculative. The physical wheel component authors `enableCCD = true`.
`lunco-physics::scene_tuning` owns the mapping. PhysX has no scene substep
count, because its solver iterations are authored per body, so the count is a
LunCo attribute. A script may change it live with `set_physics_substeps(n)`;
scene teardown restores the engine standard. An invalid or disagreeing count is
not applied and lint reports `physics-scene-substeps-invalid`.

### Contacts with many triangles

The narrow phase makes one contact manifold per touched triangle, and the solver
iterates all of them in every substep. For a collider pair with more than four,
`lunco-physics::contact_reduction` keeps at most 47 contact points: the deepest one, and those that would become the
deepest after a small tilt, turn or shift. They carry the same support polygon and
the same walls, so the solver cost does not depend on how fine the ground is. A
reduced pair gets new contacts whenever the gap at a kept point has changed by 0.25 mm.
The narrow phase still visits every triangle: a body that touches more than
`ContactTriangleLimit` (default 128) is named once per scene, in a warning and in the
event `physics.contact-triangles`. Coarser ground or a smaller foot avoids that cost.
`physxRigidBody:maxContactImpulse` caps each point, so fewer points carry less in total.

### Structural limits and crashes

A rigid-body solver cannot represent an impact beyond what a structure survives:
it either leaves the bodies inside each other or applies an unbounded impulse in
one substep, and a jointed vehicle then gains energy instead of losing it. So
`lunco-physics::structural` judges impacts after the narrow phase and before the
solver, from each contact's closing speed and the gap left to close this step.
Only pairs that generate contact constraints are judged: a sensor or trigger
volume reports overlap but is never solid, so passing through it is not an impact.

An impact beyond the body's limit is a **crash**. The body and every body jointed
to it are carried to the moment of contact, stopped, and kept from bouncing.
`physics.crash` reaches Recent Events with the bodies, the speed, the limit and
the energy lost in the contact, and `lunco-cosim` pauses the
object through `PauseSimulationObject` with condition `structural-crash`. The
crashed object stays visible where it hit while the rest of the scene runs;
restarting the scene is the recovery boundary.

The same limits judge two parts of one jointed object that hit each other, but
such an **internal impact** arrests nothing: forces between the parts of an
object cannot change the motion of the whole. The solver stops the two parts
against each other without a bounce, which keeps the object's momentum, and
`physics.internal-impact` reports the contact once. A loose panel that slaps the
hull of a flying vehicle is therefore an event in the log, not the end of the
flight.

| Rule | Authored with | Applies when |
|---|---|---|
| Impact speed | `LunCoStructuralLimitAPI` `lunco:structure:maxImpactSpeed`; otherwise `lunco:physics:crashSpeed` | the closing speed exceeds it |
| Impact energy | `LunCoStructuralLimitAPI` `lunco:structure:maxImpactEnergy` | ½ μ v² exceeds it, with μ the effective mass of the contact: the resistance of both sides to a push along the normal at the contact point, each jointed object taken as one rigid group and a part of an internal impact taken alone |
| Joint break | `physics:breakForce`, `physics:breakTorque` (UsdPhysics) | the joint's measured reaction (`JointForces`) exceeds it; the joint stays disabled and `physics.joint-broken` is reported |
| Fastening between two mechanisms | `physics:excludeFromArticulation = true` (UsdPhysics) | the joint holds as usual, but wheels feel the body on its other side: a strapped vehicle stands on its carrier with loaded springs |
| Contact impulse cap | `physxRigidBody:maxContactImpulse` (PhysX) | always; the stricter body of a contact sets the cap |
| Contact report | `PhysxContactReportAPI` (PhysX) | the normal force crosses the threshold; `physics.contact-report` once per crossing |

`LunCoStructuralLimitAPI`, like `LunCoContactLimitAPI`, applies to the bodies at
and below the prim, so one limit on a vehicle covers all its parts. The default
crash speed of 10 m/s is above any landing a vehicle is qualified for and below
any collision a rigid model represents faithfully.

### Physics Joints

All USD-authored Avian joints are translated by **`lunco-usd-avian`** from standard `UsdPhysics`
joint prims (`physics:body0/1` rels, `physics:axis` token, `physics:localPos0/1`
anchors, `physics:lowerLimit/upperLimit` or `physics:min/maxDistance`):

| USD prim | Avian joint | Notes |
|---|---|---|
| `PhysicsRevoluteJoint` | `RevoluteJoint` | 1-DOF hinge; exposes measured/commanded `angle` (rad), with authored limits carried by its port metadata and enforced by `SetPorts` |
| `PhysicsPrismaticJoint` | `PrismaticJoint` | 1-DOF slider; exposes `displacement` port |
| `PhysicsFixedJoint` | `FixedJoint` | rigid weld |
| `PhysicsSphericalJoint` | `SphericalJoint` | ball; `physics:coneAngle0/1Limit` → swing, limits → twist |
| `PhysicsDistanceJoint` | `DistanceJoint` | tether within `[minDistance, maxDistance]` |
| `PhysicsD6Joint` / `PhysicsJoint` | reduced | per-DOF `PhysicsLimitAPI` (`low>high`=locked) → the matching primitive; genuinely multi-DOF warns |

**Joint drive (`UsdPhysicsDriveAPI`):** `drive:angular:*` on a revolute or
`drive:linear:*` on a prismatic joint — `physics:targetPosition` (enables the
motor at load, so an Omniverse-authored mechanism seeks its setpoint with no
wire), `physics:targetVelocity`, `physics:maxForce` (motor saturation). A cosim
wire on the joint's `angle`/`displacement` port overrides the target per tick. The
native construction and admission boundary is **`lunco-usd-avian-joints`**.
Physical wheel hinges use the same USD joint reader, authored prim identity,
frames, limits and admission as other joints. The wheel projector binds its
Modelica torque/speed actuator to that authored hinge.

**Seating.** A joint is seated before the solver sees it. The movable endpoint moves,
never the world, a static or a prescribed body; free coordinates and free velocity are
kept, and a coordinate outside its limits moves to the nearest limit. Endpoints that
cannot meet report `physics-joint-seating-invalid` and hold physics. An edit of a
target or frame rebuilds only that joint. Moving a whole assembly rebuilds none.

Limits and alignment belong to the native solver. Do not add a second alignment or
hard-stop pass. Gates: `simulation_core_fourth_physics_joints.rhai`,
`simulation_core_fifth_joints.rhai`, `simulation_core_sixth_hinge.rhai`.

### Collision filtering — which pairs never touch

Two mechanisms, and only one of them is automatic.

**Jointed pairs** are filtered by avian: every joint this loader builds carries
`JointCollisionDisabled` so a body never collides with the
body it is jointed to. That covers parent and child, and stops there.

**Everything else is authored**, through `PhysicsFilteredPairsAPI`:

```usda
def Cube "Pad" ( prepend apiSchemas = [..., "PhysicsFilteredPairsAPI"] )
{
    rel physics:filteredPairs = </Lander/Hull>
}
```

Read by `lunco-usd-avian-filters::filtered_pairs`, which resolves each end to the entity
that owns the named body or exact source collider and hands the pair to
avian's one `CollisionHooks` slot (`UsdCollisionFilter`, installed by
`PhysicsPlugins::with_collision_hooks` in `lunco-luncosim`). Filtering is
symmetric: one opinion is the whole pair. A body endpoint filters every attached
collider; a collider endpoint filters only that authored surface. Native hook
flags propagate to the attached collider proxies before collision detection.
A raycast wheel follows the pairs of its vehicle's body: its suspension ray
passes through what the vehicle is authored not to touch.

Two properties worth knowing:

- **Armed before first contact.** Resolution runs in `PhysicsSystems::Prepare`,
  ahead of the narrow phase, because avian's broad phase skips any pair already
  in the contact graph. A filter applied later does not remove an existing
  contact.
- **Nothing is inferred.** There is no "a vehicle does not collide with itself"
  rule, because *vehicle* is not a thing the physics knows — a rover on a
  lander's deck is one or two depending on the minute, and an arm should collide
  with its own base. MuJoCo, PhysX and URDF/MoveIt each landed in the same
  place: automatic for adjacency, authored beyond it.

**Group-vs-group** filtering, for when pairs stop scaling (twenty parts is O(n²)
rels), is `UsdPhysicsCollisionGroup` — read by `lunco-usd-avian-filters::collision_groups`
and mapped onto avian `CollisionLayers`, one layer bit per group:

```usda
def PhysicsCollisionGroup "Wheels"
{
    prepend rel collection:colliders:includes = </Rover/Wheels>
    prepend rel physics:filteredGroups = </Scene/Groups/Chassis>
}
```

- **Membership is a `UsdCollectionAPI`** (`collection:colliders:includes` /
  `:excludes`) — the schema applies `CollectionAPI:colliders`, and the standard
  `expandPrims` rule applies: an include brings its subtree, a deeper exclude
  takes part of it back out. Same construct as material binding and light
  linking, not a bespoke token.
- **`physics:mergeGroup`** — group prims sharing a non-empty merge key ARE one
  group and share a bit, so two layers can each contribute members without
  knowing about each other.
- **`physics:invertFilteredGroups`** — the listed groups become the only ones the
  group collides with, read literally (a group that inverts and does not list
  itself stops colliding with its own members).
- **Ungrouped bodies keep colliding.** Groups take bits from 1 up, never bit 0
  (avian's default) and never bit 7 (`TRIGGER_COLLISION_LAYER`), so adding a
  group never silently switches off a contact between two parts outside it.
- The table is resolved once per stage (`CollisionGroupTables`, cleared on
  teardown) because membership is a stage-wide question the loader asks one prim
  at a time.
- Group layers apply at the shared USD projection boundary to ordinary bodies,
  compound colliders and specialized physical wheels. An included vehicle
  subtree therefore filters its independently simulated wheels too. Comparison
  copies can exclude each other while retaining contact with ungrouped terrain;
  this does not disable their internal joints, drivetrain or power model.

The two spellings are proven to agree: `scenes/tests/filtered_pairs.usda` and
`scenes/tests/collision_groups.usda` are the same rig, referenced, filtered the
two different ways, sharing one control and one scenario.

### NURBS collision proxies

A `NurbsPatch` is not a collider. `PlanNurbsCollisionProxy` and the `nurbs.rhai` tool
derive an invisible, source-linked mesh with the same cook as the collider.
`max_refinement_delta_m` is the change between two tessellation levels, not a certified
surface error. Supported modes are `none`, `convexHull` and `convexDecomposition`; any
other is rejected, not replaced.

### Standard schema support boundaries

Authoring these looks meaningful but does less than the schema says.

| schema | status | why it is not read |
|---|---|---|
| `PhysicsArticulationRootAPI` | authored, **deliberately** inert | avian has no reduced-coordinate articulation, so there is no honest translation. Authored on `skid_rover`, `rocker_bogie`, `physical_drivetrain` and kept for PhysX round-trip — a tool reading these files back out wants it. |
| `UsdGeomPointInstancer` | composed reader + visual projection | Required arrays, ordered `prototypes`, prototype-root transforms, and `invisibleIds` are read with the OpenUSD contract. Static direct renderable Gprim prototypes share their Bevy mesh/material handles, so Bevy automatic instancing can batch them. Animated arrays/prototypes and arbitrary prototype subtrees fail visibly until their runtime samplers and multi-mesh render batch exist. |
| `instanceable = true` + prototypes | not read | same story one level down: every spawned copy is a full prim tree. |
| `UsdCollectionAPI` | The composed stage reader resolves native collection membership for collision groups, environment probes and Modelica networks. | Readers with a known set of candidate prims can test those prims against the native membership query in candidate order. Modelica enumerates network roots and program prims once per stage revision and tests each network against those programs. |
| `UsdGeomSubset` | not read | per-face material / collider subsets. No use case in the fleet yet. |
| `purpose = "guide"` on a prim with `PhysicsCollisionAPI` | collided, not drawn | As OpenUSD recommends for a collision mesh beside its render mesh. A guide without the schema is annotation. |
| A shape under a shape (`UsdGeomGprim` as a leaf) | drawn and collided: **deviation for a wheel prim only** | A physical wheel's collider is read from the prim that applies `PhysxVehicleWheelAPI` (`authored_wheel_collider`), so that prim is a `Cylinder`; its render root and strut parts are its children, because children of the wheel move with the hub. A physical wheel authored as an `Xform` has no collider and is refused. Every other new part puts its shapes side by side under one `Xform`. The open work is in the [backlog, section 5](engineering-backlog-and-standards.md#5-usd). |
| `proxyPrim` relationship | not read | `purpose` covers the case we have (a proxy SIBLING). The rel names a specific proxy for a specific render prim, which nothing authors. |
| `extentsHint` | not read | model-level bounds cache. `extent` itself IS read (it is what `lunco:occluder` sizes from). |
| `UsdSkel` | read: see [Skeletons](#skeletons) | Not supported, and reported: `dualQuaternion` on a mesh with weights per point, joint influences with time samples, weights per point or blend shapes on a prim that is not a `Mesh`, and a collider bound to a skeleton. |

When an asset authors something the engine ignores, add it here or delete the
authoring.

### Physics observations and sensors

Avian's facts (pose, velocities, mass, contact) are ports because the component exists;
they are not flight sensors. `LunCoRaycastAPI` adds one ray with distance, validity,
hit point, normal, sample time, and the ray's origin and direction in the body frame. A
miss is invalid; it never becomes an ideal altitude. IMU, altimeter, attitude and
touchdown are Modelica programs wired to these ports, so a new sensor is a model and
wires, not Rust.

### Cameras

Scene cameras are **standard `def Camera` (`UsdGeomCamera`) prims** —
`lunco-usd-bevy-camera` projects each to render-free camera intent and `lunco-render-bevy` binds the
complete inactive Bevy `Camera3d` pipeline (see [`17-view-and-intent.md §6`](17-view-and-intent.md)).

| Attribute | Meaning |
|---|---|
| `float focalLength`, `float verticalAperture` | vertical FOV = `2·atan(verticalAperture / (2·focalLength))` |
| `float2 clippingRange` | near / far planes; without it an avatar camera is drawn from at most 0.1 m, other cameras from USD's fallback of 1 unit |
| `token projection` | `perspective` (default) or `orthographic` |
| `float fStop`, `float focusDistance` | depth of field: an `fStop` above 0 opens the lens (0, the schema's fallback, is a pinhole) and `focusDistance` (stage units) is the plane that stays sharp |
| `double3 lunco:cameraLookAt` (`LunCoCameraAPI`) | aim the camera at this point (parent-local); overrides authored rotation |
| `LunCoCameraAPI` / `lunco:cameraRole` | explicit `viewport` or `sensor` runtime role for a participating camera |
| `LunCoCameraAPI` / `lunco:cameraPose` | explicit `authored`, `mounted` or `aimed` sole pose authority |
| `rel lunco:cameraAim:target` | `aimed`: the prim the camera keeps in the picture (required) |
| `float2 lunco:cameraAim:framing` | `aimed`: where the target sits in the picture, in fractions of half its width and height from the centre, `+x` right, `+y` up; default `(0, 0)` |
| `token lunco:cameraAim:up` | `aimed`: up in the picture is `+Y` of the `scene` frame (default), the local `vertical` at the camera (away from the centre of `lunco:cameraAim:body`), or `+Y` of the `target` or of the `anchor` |
| `rel lunco:cameraAim:anchor`, `double3 lunco:cameraAim:offset` | `aimed`: the eye is the anchor's origin plus the offset (stage units), in place of the authored place |
| `bool lunco:cameraAim:focus` | `aimed`: the lens focuses on the target; its distance replaces `focusDistance` every frame |
| `token lunco:cameraAim:offsetAxes` | `aimed`: the offset is along the `scene` frame's axes (default: the camera does not turn with the anchor), the local `vertical` frame of `lunco:cameraAim:body` at the anchor (`+X` east, `+Y` away from the body's centre, `-Z` north), or the `anchor`'s own axes |
| `rel lunco:cameraAim:body` | `aimed`: the body whose centre is down; required when `up` or `offsetAxes` is `vertical` |

- **Placement:** `lunco:cameraPose = "authored"` keeps the camera in its USD
  hierarchy. `lunco:cameraPose = "mounted"` explicitly creates an onboard,
  grid-direct follower with a static local offset; it stays jitter-free while
  the persistent `OriginAnchor` tracks the selected camera. A nested prim alone
  never changes pose authority. Aim either camera at a fixed point with
  `lunco:cameraLookAt`.
- **A camera that follows:** `lunco:cameraPose = "aimed"` keeps a prim in the
  picture without a script. The camera looks at `lunco:cameraAim:target` from
  its authored place (under a moving prim it rides that prim), or from
  `lunco:cameraAim:anchor` plus `lunco:cameraAim:offset`:

  ```usda
  def Camera "Chase" (prepend apiSchemas = ["LunCoCameraAPI"]) {
      uniform token lunco:cameraRole = "viewport"
      uniform token lunco:cameraPose = "aimed"
      rel lunco:cameraAim:target = </Scene/Ship>
      float2 lunco:cameraAim:framing = (0, 0.3)       # the ship sits above the centre
      rel lunco:cameraAim:anchor = </Scene/Ship>
      double3 lunco:cameraAim:offset = (60, 10, 0)    # 60 m beside it, whatever its attitude
  }
  ```

  The target, the anchor and the body are prims with a place in the scene. A
  celestial body declaration (`LunCoCelestialBodyAPI`) stands for the body its
  owner placed from the ephemeris, also when that body is in another grid.
  `scene` up is the local vertical of a scene that stands on the ground. Around
  a planet use `vertical`:

  ```usda
  def Camera "OrbitChase" (prepend apiSchemas = ["LunCoCameraAPI"]) {
      uniform token lunco:cameraRole = "viewport"
      uniform token lunco:cameraPose = "aimed"
      rel lunco:cameraAim:target = </Scene/Ship>
      uniform token lunco:cameraAim:up = "vertical"
      rel lunco:cameraAim:anchor = </Scene/Ship>
      double3 lunco:cameraAim:offset = (0, 20, 90)    # 20 m higher, 90 m south
      uniform token lunco:cameraAim:offsetAxes = "vertical"
      rel lunco:cameraAim:body = </Scene/Moon>
  }
  ```

  The pose is solved in the frame that draws it, after that frame's poses are
  written, so a take needs no settling frame. A target that is not there yet
  holds the rotation. A body that is not there yet holds what depends on it: the
  rotation for `up`, the whole pose for `offsetAxes`. A broken aim (no target,
  an anchor without an offset, `vertical` without a body, a framing outside the
  picture) rejects the camera with the attribute's name. A runtime pose command
  on an aimed camera is refused, as for a mounted one. Scene gate:
  `assets/scenes/tests/camera_aimed.usda`.

- **Depth of field:** a camera with `fStop` above 0 has a lens with an
  opening. Its diameter is the focal length over `fStop`; a point at distance
  `d` spreads over an angle of `diameter · |1/d − 1/focusDistance|`. The path
  tracer sends its camera rays through the opening; the raster renderer blurs
  by depth (Bevy's depth of field, disks up to 64 px). Both read
  `lunco_render::CameraLens`, so one authored lens gives the same blur in both.
  **Units are USD's:** `focalLength` and the apertures are tenths of a stage
  unit, `focusDistance` is in stage units. In a metre stage `focalLength = 35`
  is therefore a 3.5 m focal length, and `fStop = 2.8` an opening of 1.25 m:
  about 16 px of blur on a far background in a 1280 px picture when the lens
  focuses at 70 m. In a centimetre stage the same numbers are millimetres, and
  the blur at these distances is a thousandth of that. Author `fStop` for the
  blur you want; it has no effect on brightness, which `exposure:fStop` owns.
  An open lens without `focusDistance` rejects the camera, unless it is an
  aimed camera with `lunco:cameraAim:focus = true`.

- **Switching:** cameras spawn inactive; make one the active view with
  `set_camera("Name")` (rhai / API `SetActiveCamera`, matches the prim's leaf or
  full path) or the `KeyC` hotkey. Exactly one window camera renders at a time.
- **Invalid authoring:** an authored camera with an invalid USD attribute,
  invalid `LunCoCameraAPI` value, or contradictory pose declaration is marked
  `UsdSceneProjectionFailed` and hidden. The projector does not reinterpret it
  as an omitted camera or choose a previous/heuristic camera; only genuinely
  unauthored USD schema attributes use their standard defaults.
- **First view:** a `CameraTrack` or an explicit choice wins. Otherwise the
  `camera.default_presentation` policy prefers the local avatar's camera, then the first
  camera by USD path. The `camera.scene_avatar` policy adds a transient avatar to a
  windowed scene without one; it is never saved.

### Sun direction

A scene has one Sun, a `DistantLight`. What aims it depends on the composed root:

| The scene has | The Sun's direction |
|---|---|
| celestial bodies (`LunCoCelestialBodyAPI`, normally `solar_system.usda`) | toward the Sun body |
| no bodies, a root site anchor (`lunco:anchor:*`) and a valid root epoch (`LunCoEpochAPI`, `lunco:time:epochJd`) | from the ephemeris for that place, following celestial time |
| anything else | the light's own `xformOp` rotation: the light shines along −Z, so the Sun stands along its +Z |

There are no separate Sun angle attributes. To light a scene as a real date
does, author the anchor and the epoch; to keep a fixed Sun, leave the epoch out.
See [the Sun of a dated site](23-domain-environment.md#the-sun-of-a-dated-site).

### glTF payloads

A `.glb` is not a USD layer, so composition reports the arc as unresolved. The render
adapter reads the authored payload from the prim stack, anchored at the layer that
wrote it, and loads it with Bevy. A `payload = @model.glb@` inside a referenced wrapper
therefore works like one in the scene. A scene may pair a payload with a `def Cube`
placeholder: other tools show the cube, LunCoSim hides it. To compose the payload in
Blender or usdview, install Adobe's
[`USD-Fileformat-plugins`](https://github.com/adobe/USD-Fileformat-plugins) and set
`PXR_PLUGINPATH_NAME`. See also [external tools](../usd-external-tools.md).

### References

`/`-prefixed paths start at the asset root, plain relative paths at the layer's
directory, and `lunco://` or `twin://` go to their asset source.
[56](56-asset-resolution-and-cache.md) says which form to author.

| Scheme | Use |
|---|---|
| none | Files inside the same Twin |
| `lunco://` | The engine library, also from external Twins. Resolved in `assets/`, then the download cache. The cache itself has no address |
| `twin://<source-identity>/…` | A Twin scene for `LoadScene`. Never author it in USD |

> [!WARNING]
> **Never re-author `references =` in an `over` to remove an arc.** References compose;
> they do not overwrite. The asset is added a second time to the same prim, with a
> second body, collider and sensors, which gives a non-finite ray origin and stops the
> load. Deactivate the child instead:
> ```usd
> over "GNC" ( active = false ) { }
> ```

### Editing in the scene

- A persistent `SpawnEntity` authors a referenced prim in the scene's document; a live
  one creates a runtime instance ([command journal](command-journal.md)). The given
  position and rotation replace the asset root's; its scale stays.
- `lunco:spawnable = true` on a prim, also through a reference, makes it the selection
  root, so a click on a deep mesh selects the placed object.
- A gizmo drag ends in one `TransformEntity`: translation and rotation, as one change
  set. Scale works only in the document preview, not on a live simulated body.
- Editor previews project the same prim paths but own render state only. Simulation
  lookups must skip `UsdPreviewOnly` hierarchies.

### Coordinate systems and transforms

A LunCoSim stage and Bevy are both Y-up and right-handed; Bevy's camera looks along −Z.
A stage with another up axis or unit converts once, at the stage reader
([41](41-axes-and-units.md)).

`local_transform_at` evaluates `xformOpOrder` with native USD: every Euler order,
quaternions, inverses, `!resetXformStack!` and time samples. An `xformOp:*` that the
order does not name has no effect. A malformed stack is rejected. An authored stack
replaces the whole pose; a missing one keeps the spawn placement. Matrices stay `f64`
until the render or cell boundary.

### Animation

`timeSamples` drive entities at the physical presentation time
([19](19-unified-time-and-clock.md)). `timeCodesPerSecond` maps seconds to time codes,
and layer offsets apply. Animated are:

- **Transform**, by the same evaluation as the static pose.
- **Visibility**, held between samples.
- **Appearance**: `inputs:diffuseColor`, `inputs:opacity` and `primvars:displayColor`,
  into `PbrLook`. An animated prim carries the `unshared` mark. Without it, the
  content-keyed material cache would make a new material every frame and free none.

An animated rigid body becomes kinematic, so the solver does not fight the sampler. A
prim with `UsdPoseExternal` keeps its owner's pose. A prim without a `TimeBinding`
follows the simulation; the editor's animation preview is another domain, driven by
`ControlAnimation`.

#### Skeletons

`lunco-usd-bevy-skel` plays `UsdSkel`: `SkelRoot`, `Skeleton`, `SkelAnimation`,
`SkelBindingAPI` and `BlendShape`. The queries of OpenUSD resolve bindings, joint orders
and poses. Without an animation, or for a joint the animation leaves out, the rest pose
applies.

| Authored | Becomes |
|---|---|
| Joint influences with `constant` interpolation, on any drawable prim | The transform of that prim. It is drawn as any other prim. Where all shapes directly below an `Xform` follow alike and have no transform of their own, the `Xform` moves once instead: author the influences on it. |
| Joint influences with `vertex` interpolation, on a `Mesh` | A skinned mesh over joint entities (`UsdSkelJoint`) below the `Skeleton`. The four strongest influences of a point count. |
| `skel:blendShapes` with inbetweens, on a `Mesh` | Morph targets of the mesh, at most 256 |

Prefer `constant` influences for a figure made of stiff parts, such as a space suit or a
robot: they need no skinning.

| What a figure plays | How |
|---|---|
| The keys of its bound animation at the time of the scene | nothing; the same clock as `timeSamples` |
| Its bound animation again and again, at its own rate or offset | `LunCoSkelPlaybackAPI` on the `SkelRoot`: `lunco:skel:loop`, `rate`, `offset` |
| Another `SkelAnimation`, a held moment, a change with a fade | `PlaySkelAnimation`, live and without an edit |

`PlaySkelAnimation { target, rate: 0 }` holds a figure, `at_secs` scrubs it, and
`animation` with `blend_secs` changes what it does. The choice is the component
`SkelPlayback`. The pose follows from it and the simulation time alone, never from a
counter that steps each frame, so the simulation and the window agree. A restart of the
mission time plays the last change again. Loading the scene again forgets the choice. A
client of a shared session does not receive it.

Figures that move alike share one `SkelAnimation`: bind or play the same prim, of the
same scene, on each of them. To join short movements into a long one, end each where the
next begins and give each its `start_secs`. A script that does so on every computer shows
the same pose on all of them, and may ask for the next movement before its time.

A skeleton moves pictures, not bodies. A hinge or slide of a machine is a joint with a
controller ([50](50-usd-driven-visuals.md)). Wrong data is reported as
`usd-skel-rejected` with the path of the prim, and that prim stays at rest.

#### Stages of a scene: timed visibility or a variant

USD has two places for "this part exists from phase N on". LunCoSim treats them
differently at run time:

| Mechanism | At run time | Author with | Evidence |
|---|---|---|---|
| Time-sampled `visibility` | Sampled every frame by `sample_usd_animation` (`lunco-usd-bevy-animation`). The token is held between samples: `inherited` shows, `invisible` hides, and a sampled ancestor applies to its descendants. No script takes part. | `UsdOp::SetTimeSample` on `visibility` (type `token`) | `read_token_at_holds_visibility_keyframes` (`lunco-usd-bevy-core`) for the held read across several samples; `assets/scenarios/tests/native_visibility.rhai` for one sample overriding an `invisible` default in a running scene |
| Variant selection | A document operation, not a clock-driven or live-interaction mechanism. `UsdOp::SetVariantSelection` re-composes the prim's subtree, and the projection rebuilds for it. On `@root@` or `@runtime@` it is an authored, journaled edit. On the disposable `@view@` layer it is neither saved nor journaled. | `UsdOp::SetVariantSelection` | `assets/scenarios/tests/usd_variant_connection_plan.rhai` selects and clears a `@view@` variant in a running scene and reads the composed prim with `QueryUsdPrim` |

The time code of a visibility sample is seconds multiplied by the stage's
`timeCodesPerSecond`. For a prim with no `TimeBinding` the seconds are
`SimulationPresentationTime::sim_secs`, the mission simulation seconds, so
pause and rate apply to it. For a prim bound to another domain they are that
domain's resolved time, for example the animation preview that
`ControlAnimation` plays and seeks.

A run-time variant selection replaces the projected geometry. Other prims keep their
identity but can be spawned again: a script calls `track_entity_read` again before it
reads them. Gate: `timed_visibility_and_variant.rhai`.

### Testing

Behaviour of a composed scene is tested by a USD scene and a Rhai observer in
`assets/scenes/tests/` and `assets/scenarios/tests/`, run by the production binary.
Rust tests cover readers, composition and projection seams, with USDA composed in
memory. Start from `usd_query_api`, `usd_compound_edit`, `collision_enabled`,
`filtered_pairs`, `collision_groups`, `point_instancer`, `parametric_surface` and
`saved_reference_reload`.

## See also

- [48 — Assembly editor](48-assembly-editor.md)
- [49 — Control programs and live rebuild](49-control-programs-and-live-rebuild.md)
- [61 — Scene lifecycle and teardown](61-scene-lifecycle-and-teardown.md)
- [`specs/030-usd-scene-integration`](../../specs/030-usd-scene-integration)
