---
name: author-usd-physics
description: >
  Author or diagnose LunCoSim USD physics: rigid bodies, colliders, joints,
  joint frames, drives, gravity, collision filtering, and scene teardown. Use
  for exploding vehicles, wrong hinge or slider motion, detached parts, bad
  contact, or scene-owned physics state. The critical contracts are two joint
  frames, explicit body attachment, standard UsdPhysics fields, and teardown
  for every scene-owned write. Use build-vehicle for mobility assembly.
---

# Authoring physics in USD

Physics is authored in USD and projected onto avian. USD is the source of
truth; the ECS is the projection. Use maintained `UsdPhysics` schemas for
topology, limits, and commandable drives. When USD has no material schema for a
physical concept, use the narrow LunCo applied API that owns that concept. Do
not add a LunCo schema when standard USD already owns the fact.

For wheel geometry, follow the coordinate contract in
[`21-domain-usd.md`](../../docs/architecture/21-domain-usd.md): the mechanical
axle, authored body pose and geometry basis are separate. Read the basis through
`read_geometry_orientation`; mesh points must not receive a cylinder-axis
rotation. Qualify collider bounds and joint axes before comparing a mesh wheel
with an analytic cylinder, and verify both initial projection and live edits.

Mesh wheel colliders remain valid USD authoring. `RunLint` reports
`wheel-mesh-rolling-contact` as a warning for enabled wheel-owned meshes, without
refusing simulation. Prefer analytic cylinders or raycast contact for ordinary
tires; detailed tread meshes should normally be visual-only. Qualify retained
mesh contact through rolling, slip and penetration measurements. The production
`wheel_collider_lint` scene checks the warning, its non-blocking severity and
analytic/raycast/visual-only controls.

Slip-speed regularization belongs to the vehicle's standard `PhysxVehicleAPI`
fields: the active/passive longitudinal denominators and
`minLateralSlipDenominator` (default 1 m/s) for the rigid-support slip angle.
A tire's `minValidatedSpeed` is the measured speed of its `soilSideForceCurve`
and only the soil contact reads it.
Follow the SI/default and live-edit contract in
[the suspension specification](../../docs/architecture/53-usd-suspension-specification.md#stage-units-and-tire-slip).

Lunar ground that rovers drive on references
`lunco://components/terrain/soils/lunar_regolith.usda` from its
`LunCoTerrainAPI` prim. With the standard regolith tire's measured side-force
curve, wheel contact then runs through `LunCo.Mobility.RegolithWheelContact`
(sinkage, compaction resistance, soil shear and passive side pressure).
Structures such as ramps and decks stay rigid supports. `rover_lateral_grip`
verifies the soil contact against a rigid control.

A separate wheel visual uses one centered `purpose=render` child and a hidden
proxy through standard `VisibilityAPI`; see `build-vehicle`. Its geometry rest
basis does not define the mechanical axle. `wheel_render_root` verifies the
shared projection and rejects overlapping or ambiguous render roots in lint.

Initial and live wheel admission validate the complete native mass/inertia
candidate, including finite native inverse inertia. The native owner supplies
`ComputedAngularInertia::tensor_f64()` for observation and gyroscopic integration;
valid tiny anisotropic rotors retain their physical response. The sixth-pass
numeric gates pair isotropic/anisotropic controls at two inertia scales.
Invalid authored values
produce an Error identifying the wheel and field in Recent Events and hold
physics. Validate this with the fourth-pass wheel cases; an accepted document
edit alone does not prove native admission. Bound static/terrain material
rejection must name the material, property and authored value in the collider
fault and Recent Events, with physics held. Use the sixth-pass material gates.
Revolute admission aligns constrained hinge axes while preserving free twist
and axial spin through the `InitialPhysicsVelocity` dynamic-admission handoff;
the sixth-pass hinge gate includes incompatible prescribed
endpoints and both movable endpoint orders.

Joint endpoints depend on their composed socket and body frames. Live socket
translation, rotation or scale and body scale must refresh the affected native
constraint through its admission owner. Verify native follower/anchor state
after the edit, including a singular-frame rejection that preserves the prior
valid body state. Reduced mass contributions use standard scaled COM facts
before rigid reduction into the body frame.

An `actuator-wrench` collection has one rigid-body owner. Generated allocation
binds all three live native `com_*` ports through its typed input bindings and
computes torque about that COM in Modelica. Keep desired torques in the same
body-local COM frame; changing live propellant COM must not regenerate source
or use a cached authored COM. Check the generated bindings with
`GeneratedModelicaSource` and run `simulation_core_fifth_allocator.rhai` for
live COM, mixed/saturated demand and mixed-owner rejection.

For assets intended for Omniverse, independently moving rigid bodies nested
under another body need `!resetXformStack!` and explicit initial world poses.
Author both joint local frames explicitly: portable UsdPhysics defaults are
zero anchors and identity bases; inferred mount poses in a runtime are not USD
scene facts. Bind a `Material` carrying `PhysicsMaterialAPI` through
`material:binding:physics` for rigid surface contact. A PhysX wheel attachment's
`tire` relationship must still resolve to `PhysxVehicleTireAPI`; a physics
material is not a replacement endpoint. A physical wheel with a bound physics
material uses the native contact law; do not add the shared slip-force law on
top of its Coulomb impulses. The raycast realization consumes its vehicle tire
curve independently of collider materials. Command ownership must remain
explicit when a reset-stack body leaves its vessel transform subtree; the
joint actuator stores its authored vehicle command owner.
A geared actuator's rotor inertia is the standard `PhysxJointAPI` attribute
`float physxJoint:armature` (kg m^2, reflected to the joint axis) on a
`PhysicsRevoluteJoint`. The native solver treats it as a rotor turning with the
hinge: a torque about the axis accelerates body and rotor together, so a joint
with inertia `I` about its axis responds as `I + armature`. It adds no inertia to
either body and works with or without a drive. A negative or non-finite value,
or an armature on another joint type, is reported by `joint-armature-invalid`
and the runtime rejects the joint (`usd-physics-joint-armature-invalid`).
`joint_armature` is the production gate.

Physical wheel brakes use a native zero-speed velocity motor with the authored
torque cap. Contact relaxation retains that driven axis and shares one bounded
substep impulse across its passes. Co-simulation publishes solved motor effort
and measured brake heat; it does not apply a second explicit spin-down torque.
For numerical convergence checks, change the scene's count live with `set_physics_substeps(n)` and
`set_physics_joint_velocity_iterations(n)` to select the native resolution
explicitly; the latter accepts 1..255 and throws on invalid values. Read it with
`physics_joint_velocity_iterations()`. The solver fingerprint includes both.
Keep those numerical settings separate from physical friction and brake torque,
and verify both a loaded hold and release under the chosen resolution.

Physical wheel hinges use the ordinary USD joint reader and retain their authored
prim entity, both local frames and limits. Mobility binds the Modelica shaft
ports to that joint. The raycast realization has no wheel hinge; its suspension
and tire contact feed the same authored torque/speed boundary. Verify both
realizations with the production drivetrain gate after changing their shared
projection or coupling.

For a physical landing member, apply `PhysicsDriveAPI:linear` to a
`PhysicsPrismaticJoint`. Author the drive's `stiffness`, `damping`, `maxForce`,
and explicit force type; `targetPosition` and `targetVelocity` retain the
standard USD defaults unless the asset needs to state them explicitly. The
native Avian joint is the sole axial mechanism in the existing substep
schedule. Do not duplicate standard fields under `lunco:*`. Omitted standard
fields retain their USD defaults, including zero drive gains and an unbounded
force cap. Invalid fields fail projection.

Native joint `angle` and `displacement` commands preserve the configured drive
model and force/torque limit. They enable the motor and change its position
target with zero target velocity; author drive gains and limits through the
standard USD drive owner rather than through command-side tuning.
Revolute angle reads share `lunco-physics::joint::revolute_coordinate`, using
both native joint frames and a signed f64 `atan2` coordinate.
Do not derive a second coordinate or narrow physics rotations for telemetry.

Avian 0.8 owns native joint preparation, XPBD constraints, motors, passive
`JointDamping`, contact generation, contact solving, friction, and swept CCD.
The shared headless and graphical compositions install those native plugins.
Application integration owns authored SI conversion, validated admission,
BigSpace frame transport, ordered multi-body gear relations, and typed telemetry.
Contact provenance and impulses come from native `ContactGraph` pairs.
For a part-specific impact envelope, wire `contact_approach_speed` from that
collision prim. A rigid body aggregates all attached shapes; the authored
collision prim observes only its own cooked shapes. `part_contact_sources`
checks sibling isolation, body aggregation and disabled shapes. Removing all
native shapes makes the part's native contact ports unavailable.

When a Modelica program shares a rigid-body prim, authored native physical ports
remain Avian-owned during compilation and initialization. The USD projection
uses the native port groups to split both directions from the program contract.
Use distinct controller input names and explicit wires for physical readings.
`contact_impact_pause` exercises a continuous model on the impacted body beside
its native contact observation and a separate validity observer.
Native 3D slider alignment, orientation and active travel stops are solved
together. Inspect measured `displacement` and contact penetration when checking
a loaded suspension; drive targets and body center height are not substitutes
for those observations. Keep hard-stop enforcement in Avian.
The `native_force_drives`, joint, differential, and continuous-contact production
scenes qualify behavior; compilation alone does not qualify physics.

World positions and authored/domain values retain f64. Avian's internal solver
state uses f32; its explicit conversion boundary and deferred precision work are
documented in [Data precision](../../docs/principles.md#data-precision).

Omitted joint limits retain standard unbounded travel. The native port adapter
maps lower negative infinity and upper positive infinity to absent bounds;
malformed nonfinite limits remain invalid. Do not add artificial finite travel
limits to make a valid unbounded joint accept a command.

Startup joint topology is prepared while the shared fixed clock is held. The
shared USD reader excludes disabled and lint-only joints from both runtime
projection and admission topology; authored lint facts still include them.
BigSpace physics bridge seeds authored body poses in `PreUpdate` and completes
the shared native shape/mass preparation at `PhysicsGeometryAdmission` before
USD publishes `PhysicsStateReady`. Rust hosts compose the Avian group through
`lunco_physics::body_mass::with_geometry_preparation`. Check initial finite
mass/inertia without advancing the clock; never prime a solver tick to make a
body ready. USD joints
are projected in `JointPreparation` during `Update`, after USD simulation
projection and before the generic `JointAdmission` owner. This phase must not
wait for a first physics step to resolve bodies or seat a joint.

Seating preserves prescribed world, static and kinematic endpoint poses and
corrects an eligible dynamic endpoint. Either joint endpoint may reference the
world. A slider's authored coordinate is retained when inside its signed travel
bounds; a distance joint retains any separation inside its radial interval.
Out-of-range coordinates move only to the nearest bound. Keep meaningful initial
separation for a positive-minimum distance joint: coincident anchors do not
define a direction and are rejected. Incompatible prescribed poses likewise
report `physics-joint-seating-invalid` in Recent Events and hold physics before
any pose mutation. Compatible all-static definitions remain native-disabled
without blocking admission. Authored free-axis velocity and live dynamic free
motion are preserved. Qualify these contracts with
`assets/scenarios/tests/simulation_core_fifth_joints.rhai` through the production
scene runner and its typed unsaved document fixture operations.

Initial body admission validates raycast-wheel support footprints against the
composed Avian collider geometry and its hit normal. It does not require a
`LocalGravity` sample from a fixed cycle that has not been admitted yet. Keep
authored-pose validation in lifecycle preparation; the first synchronized
physics cycle begins only after the complete admission set is ready.

For asset-level checks, the authored `assembly_audit` tool can inspect explicit
composed joint body relationships, cardinal axes, optional local frames,
rigid-body/joint coverage, and mass/inertia/collider manifests. Use those
reports to diagnose authored topology before changing solver settings. Pass the
exact Editor document id first to each stage-reading helper; `()` explicitly
selects the mounted live scene, not the focused preview. The
tool does not infer a body from a name, turn a raycast wheel into a rigid body,
or replace the standard USD physics owner.
For a single explicit decision per maintained part, use
`assembly_audit::physicality_report(doc, manifest)`. Entries choose
`physical` or `visual-only`; physical entries reuse the existing body/joint and
collider/mass fields, while visual-only entries require a non-empty reason and
must have no composed collision envelope. Unknown roles, duplicate paths,
missing prims, and incomplete coverage are errors. This is Rhai policy and
orchestration; it does not add a second collider reader or Rust asset rule.

## Fasten a vehicle without making it a part of its carrier

Wheels ignore the bodies of their own mechanism: everything reached through
joints. Author `uniform bool physics:excludeFromArticulation = true` on a joint
that only fastens two mechanisms together (a tie-down, a docking latch, a tow
hitch). The joint holds as before, the wheels carry the vehicle on the deck
below, and a later `DetachJoint` leaves the springs as they are. Pose the
vehicle as it stands under its own weight; any other pose is a preload that the
release sets free. Leave the attribute out for parts of the vehicle itself.

A wheel then also feels the carrier's other colliders. When the vehicle stands
inside a coarse collision shape, such as a capsule around a hull with a cargo
bay, author `physics:filteredPairs` between the vehicle and that body; wheels
obey it like every other part of the vehicle.

## Live joint detachment is one lifecycle

The connections of a joint go with it. A model that drives the joint keeps
running with its output unwired, an input that the joint fed keeps its last
value, and the joint's own ports read as absent. Detaching a driven joint needs
no unwiring first.

`DetachJoint` requires a live joint carrying `PhysicsJointLink`. Interactive
detachment records its endpoint invalidation and requests solver-safe release.
Persistent detachment submits the removal to the joint's USD document. The `lunco-usd-avian-joints::JointAttachPlugin` consumes that marker
through one retirement owner at `PreUpdate` and `FixedPreUpdate`. Both boundaries
are outside native physics execution. `PreUpdate` services commands while paused
or preparing; `FixedPreUpdate` guarantees that a simulation-originated request
retires before the next physics tick even when several ticks share one frame.
The owner performs one transaction in this order:

1. retire the Avian `JointGraph` edge and its `PhysicsIslands` entry;
2. remove the native or pending typed joint and `JointComponentId`;
3. release the transient joint collision filter;
4. despawn the now-disposable joint entity.

The retirement owner only runs when a `PhysicsJointDetachRequested` marker is
present. Idle boundaries skip its exclusive graph transaction and world query.
`scripts/api/test_joint_detach_clock.py` runs the authored batched-tick and
paused-command observers against the existing joint fixture in either host.
Joint admission readiness is also gated by one combined query over the existing
`PendingUsdJoint` and `PendingJointAdmission` markers. The owner rechecks the
scene projection and endpoint readiness before each pending batch is admitted,
while settled updates with no pending joint skip that scan.

Scene teardown and detach both consume `retire_native_joints` at
`lunco-usd-avian-joints`; it retires graph edges and definitions before disabled
markers. This shared owner is what
prevents a component-removal observer and a recursive despawn from unlinking one
island edge twice. A command or Twin script must never implement a second joint
detach path, disable `JointDisabled` as a substitute, or infer joint completion
from the command acknowledgement; verify that the joint entity is gone and both
endpoint bodies continue finite stepping. If a target has joint state but no
`PhysicsJointLink`, the command warns and rejects it; the authored topology
linter is the repair/diagnostic path. Persistent intent journals the typed USD
active-state/remove operation separately, while `Interactive` remains a
throwaway live transition.

When an Editor workflow creates a new moving part, use
`assembly_edit::rigid_body_plan` for the explicit body schema and mass facts,
then add the shape, collider, and local transform in the same proposal. Use
`assembly_edit::revolute_joint_plan` for a rotating part: pass both body paths,
both authored frame anchors and quaternions, the cardinal joint axis, ordered
degree limits, and the collision policy. These helpers return typed operations
for review; they do not infer bodies from hierarchy or drive a mechanism with
Euler poses.
Use `assembly_edit::fixed_joint_plan` for a rigid adapter: it requires the
same explicit two body paths, two local anchors, two local quaternions, and
collision policy, and returns a standard `PhysicsFixedJoint` plan without
mutating the document.

For higher-level construction, use the dynamically reloadable
`assembly_builder` Rhai library. Its `frame_plan`, `cube_plan`,
`cylinder_shape_plan`, `movable_cube_plan`,
`component_bundle_facts`/`component_bundle_plan`,
`existing_rigid_body_plan`, and `hinge_plan` compose the same explicit standard
USD facts for new or referenced parts; it does not promote a completed body or
reuse an occupied standard joint identity, while its placement and cube
edge-alignment plans reject ambiguous parent/frame assumptions before the
proposal reaches the USD owner. Keep the generated plan in one reviewed
change set. A component bundle may author `PhysicsMassAPI` on its root and
collision APIs on its geometry. Under a rigid body, the outermost part prim with
an authored `physics:mass` owns the total mass of the colliders below it
(UsdPhysics "parent overrides child"); the mass is spread by their geometry,
and an authored inertia, principal frame or centre on that part prim is
rejected. A massed part therefore needs at least one enabled collider: UsdPhysics
counts only enabled colliders toward a body's mass, so a massed part without one
contributes nothing, and the `mass-without-collider` lint reports it. An
explicit `LunCoMassContributionAPI` point mass is the opposite case: it must
contain no colliders (`mass-contribution-with-collider`). A
vehicle whose root omits `physics:mass` gets its mass, centre and inertia from
its parts. The bundle does not infer a rigid body or joint;
use the explicit body/joint/mount planners when the part is movable. A
successful Rhai plan is not permission to omit the frame, collider, mass, or
generation contract.

For one shape that has no physics yet, use `physics_proposal`:
`physics_proposal::plan(doc, edit_target, #{ path, density_kg_m3, length_unit })`
plans a collider, mass, centre and principal inertia for one closed Mesh, Cube or
Cylinder below an Xform. It changes nothing; review `ops`, then send them through
`assembly_edit::propose`. It refuses without a density or a length unit, and for
open meshes, scaled parents, existing bodies and meshes above 2000 points or face
corners.

For an existing generic component whose geometry, frames, and mass must change
together, use `component_editor::update_plan` with an explicit bundle recipe.
Its `component_editor::update_context`/`selected_update_context` helpers are
read-only discovery; the returned plan still goes through the normal
proposal/review/commit path. The planner preserves topology and material
ownership and rejects role drift, so it is not a replacement for explicit body
or joint authoring.

For physical placement, use `assembly_builder::place_with_clearance_plan` with
explicit Cube envelopes, or
`assembly_builder::place_with_collision_clearance_plan` with exact moving and
blocker body paths for referenced, Cylinder, Mesh, or compound bodies. The
general tool reads aggregate `QueryUsdPrim { collision_bounds: true }` results
from the shared collision owner and requires a translation-only common parent
chain. Both paths reject overlap, insufficient gap, duplicate blockers, and
ambiguous frame/geometry data before proposal. Do not rely on visual
separation or an unreviewed generated USD transform to establish clearance.
For deterministic mating of non-Cube bodies, use the companion
`align_collision_centers_plan` or `align_collision_edges_plan` with exact
paths and an explicit axis/edge/gap; these plans preserve authored physics
facts and still require review before commit.

For reusable referenced parts, use `assembly_builder::find_compatible_socket`
and `assembly_builder::mount_component`. These helpers select authored socket
relationships and derive the reflected fixed/revolute/prismatic joint; the
existing `AttachComponent` owner remains responsible for plug-frame math,
reference lowering, occupancy, and atomic journalling. Do not copy a reference
and guess a transform when the component already advertises a mount plug.

For a part that is already mounted, use
`assembly_builder::mount_frame_realignment_plan` with the exact host, socket,
part, and recorded-joint paths. It is a dynamic Rhai plan for nested canonical
rigid frame composition and emits the part transform plus both exact joint
anchors as one reviewed operation set. It preserves topology and fails before
proposal on missing/ambiguous relationships, wrong plug/body identity,
unsupported frame stacks, malformed values, or non-unit scale.

When a model is a reusable referenced assembly rather than a socket attachment,
use `assembly_builder::referenced_instance_plan` or
`assembly_builder::referenced_instance_targeted_plan` when the source prim must
be explicit. Then wait for its composed children before using
`assembly_builder::select_variants_plan`. This keeps first-use asset loading
separate from the variant recompose and makes missing parents, occupied
identities, and invalid targets fail in Rhai before review. Parameter edits use
`assembly_builder::parameter_plan`; the resulting typed `SetAttribute` ops go
through the same proposal/journal boundary as every other authored edit.

Mission-level recipes may compose these generic helpers through a Twin-local
tool library. Keep those recipes and their study values in the owning Twin,
not in the core asset library, and keep their output to explicit generic USD
operations. The core should provide only reusable component facts, topology,
placement, and typed-op validation.

## Collision geometry and derived NURBS proxies

`QueryUsdPrim { collision_geometry: true }` reads the composed collider through
the same USD-to-Avian geometry reader used by projection. Use it when a
requirement must compare the backend shape to its visual or design geometry;
authored `radius`/`height`, `geometry_bounds`, and `collision_bounds` answer
different questions. This query predicts the geometry Avian will receive from
the current composed USD. It does not prove that a live ECS entity has completed
projection or is currently contacting the world.

For `UsdGeomNurbsPatch`, use the read-only `PlanNurbsCollisionProxy` query and
the shared `nurbs.rhai` proposal. Pass `max_refinement_delta_m` in canonical
metres. This bounds the sampled change between two successive tessellation
levels; it is a deterministic convergence criterion, not a certified maximum
distance from the exact rational surface. Review the proposal that creates an
invisible, source-linked `UsdGeomMesh` carrying standard mesh-collision APIs.
Projection re-cooks the source and rejects stale or edited derived geometry.
Do not author a separate collider approximation by hand or treat this threshold
as a CAD accuracy guarantee.

The Avian mesh adapter advertises its implemented USD approximation modes via
`AvianMeshCollisionApproximations`: `none`, `convexHull`, and
`convexDecomposition`. `none` is valid only for static or kinematic bodies.
Other standard USD tokens remain valid authored values, but this adapter
rejects them until it can realize their stated semantics; it does not silently
substitute another shape.

The local avatar is a runtime kinematic camera embodiment, not an authored
rigid body. Its `MoveAndSlide` capsule reuses the standard `UsdPhysics`
colliders projected by the Avian bridge in the active BigSpace frame. Do not
add an avatar collider schema or a second collision representation; see the
[BigSpace physics boundary](../../docs/architecture/45-big-space-correct-usage.md#physics-boundary)
for the frame conversion and Twin-scoped traversal policy.

## 1. A joint is TWO FRAMES, not an axis

This is the single most expensive thing to get wrong, and it fails silently.

A `UsdPhysicsJoint` is defined by a frame on **each** body:

| USD | avian | meaning |
|---|---|---|
| `physics:localPos0` / `localPos1` | `JointFrame::anchor` | where the joint attaches, in each body's local space |
| `physics:localRot0` / `localRot1` | `JointFrame::basis` | how the joint frame is ORIENTED, in each body's local space |
| `physics:axis` | `slider_axis` / `hinge_axis` / `twist_axis` | a CARDINAL axis **of the joint frame** — X, Y or Z is the whole vocabulary |

`physics:axis` can only name a cardinal axis. That is exactly why `localRot`
exists: it is how a mechanism that is not axis-aligned — a landing leg raked 25°
off vertical — says where its axis really points.

**Both halves must cross into the engine.** Every avian joint except the
spherical constrains relative ORIENTATION through `basis1`/`basis2`. An identity
basis therefore demands its body sit square to the other body. Carrying the rake
in the axis alone aims the slider correctly and still wrenches the strut 25° out
of true — the constraint is violated from the first step, the solver resolves it
impulsively through the strut's lever arm, and the vehicle disassembles at
kilometres per second.

**The rule when a body rests at an angle:** if body1 is rotated relative to
body0 in the authored rest pose, that rotation lives in the FRAMES. The joint
holds `rot0 · localRot0 == rot1 · localRot1`, so author whichever side is needed
to make that identity true at rest.

```usda
# LegPX is raked +25° about Z (its own xformOp:rotateXYZ).
def PhysicsPrismaticJoint "LegPX_Spring" (
    prepend apiSchemas = ["PhysicsDriveAPI:linear"]
)
{
    rel physics:body0 = </DescentLander>
    rel physics:body1 = </DescentLander/LegPX>
    uniform token physics:axis = "Y"          # cardinal, IN the joint frame
    quatf physics:localRot0 = (-0.216440, 0, 0, 0.976296)   # 205° about Z: +Y down the strut
    quatf physics:localRot1 = (0, 0, 0, 1)                  # the same 180° flip; the leg body
                                                            # already carries the 25°
}
```

Quaternions in USD are `(w, x, y, z)`. Angles — `physics:lowerLimit`,
`upperLimit`, `coneAngle0Limit`, `coneAngle1Limit` — are **degrees**.

### The diagnostic

The loader measures every joint against its authored frames at build and reports
a violation, seating the body only where the constraint determines it uniquely:

```
[usd-avian] joint /…/PadNX_Weld starts violated by 0.000 m / 0.436 rad — seating
`/…/PadNX` onto the authored joint frame. frame0: localPos0=… localRot0=…,
frame1: localPos1=… localRot1=…, body0 at …, body1 at …
```

`0.436 rad` is 25°. **An angular violation on a raked mechanism is almost always
a missing `physics:localRot1`**: body0's frame was authored off-cardinal and
body1's was left at identity, so the joint demands body1 sit square to body0.

Position is checked for every joint type. Orientation is checked and seated only
where all three rotational DOF are locked (fixed, prismatic); a revolute or
spherical joint leaves rotation free by design, so it is reported and left to
the solver.

## 1b. A rotating assembly is joints plus a controller — never Euler animation

An antenna, solar panel, camera gimbal, arm, or other tracking head has two
separate concerns:

1. **Mechanism:** each moving frame applies `PhysicsRigidBodyAPI` and is joined
   to its immediate predecessor with a standard `PhysicsRevoluteJoint`.
2. **Setpoint law:** a Modelica program computes radians and wires them to the
   joint's native `inputs:angle` port. The cosim joint backend owns the position
   motor only while that port is wired.

**The assembly owns its own hinges.** Compose the assembly's root directly onto
the host body and keep its internal joints and controller connections relative
to that root. The host supplies no duplicate attachment joint; it only chooses
to compose the assembly. Keep the visible mechanism under a unique child path.

This is the direction of dependency: a higher-level rover, lander, tower, or
ground station knows it installs an antenna; the antenna knows only its own
frames, joints, ports, and Modelica controller. The lower-level assembly never
names `Rover`, `Lander`, or any other concrete host.

**Never drive a tracking mechanism by `xformOp:rotateXYZ`.** An authored rest
orientation is allowed where it belongs in the joint frames; continuous yaw or
pitch is a joint state. Euler writes bypass contacts, limits, solver state, and
the measurable `angle` output, then race the physics bridge.

### Coordinate contract for direction-tracking mechanisms

Before authoring or changing a tracker, write down and validate the complete
chain: world direction convention, mount-frame conversion, each joint's positive
axis/order, and the physical boresight of the final geometry. Do not assume the
vehicle's conventional `-Z` forward is the antenna or panel boresight: inspect
the composed asset. Derive the Modelica vector-to-angle equations from that
actual geometry, then verify live that the target vector, controller setpoint,
joint angle, and visible boresight agree. A controller's self-error/"locked"
output alone is not evidence of physical pointing; it can validate the same
wrong convention it commanded.

`PhysicsRevoluteJoint` is a generic mechanism, not a wheel marker. Do not infer
vehicle topology from an antenna, solar tracker, or robotic-arm hinge.

## 2. A prismatic joint CARRIES MOMENT

A `PhysicsPrismaticJoint` locks all three rotational DOF. It is a slider, not a
pin. This has a consequence that is easy to miss and impossible to see in a
screenshot:

Because it carries moment, a sprung leg has **two** ways to absorb a landing:
slide along its axis, which is the one you designed, or bend its angular lock,
which you did not. The second is always available, and the solver will take it
whenever a stray contact makes it cheaper.

### The failure: a second contact steals the load path

A suspension has exactly one intended load path — foot → spring → chassis. Give
the leg **any** second way to reach the ground and that path wins, because it is
rigid and the spring is not. A contact that only *sometimes* touches is worse
than one that always does: it latches on the first frame it grazes and never
lets go.

The diagnostic is a conjunction: `displacement` remains zero, the joint `force`
is absent or near zero under load, and the joint's angular lock is non-zero.
Measure the angular error together with the reaction force; angular error alone
is not enough because the joint solver is elastic.

**Ground clearance is a load-path property, not a styling one.** A raked box
strut's bottom corner hangs `half_thickness * sin(rake)` below its tip, so a
footpad centred on that tip clears it by almost nothing. Millimetres of margin on
a metres-long vehicle is zero margin: a fraction of a degree of tip puts the
strut on the ground. Size the foot so it is the *only* thing that can touch, by a
margin no small rotation can close — and beware that half-measures make it worse,
because a deeper foot demands a larger leg rotation to reach the ground, which
brings the strut down faster than the foot drops.

### Diagnosing it

Measure the angular lock directly from the two body orientations. A prismatic
holds `rot0 · localRot0 == rot1 · localRot1`; the angle between the two authored
joint axes is its constraint error. Then isolate contacts and inspect the
composed collider geometry. A raked box can contact the ground with a corner;
prefer a measured primitive or a deliberately authored proxy when the foot must
be the sole load path. Change solver and friction parameters only after the
geometry and contact ownership are verified.

### Where a joint's rest position sits

Author `physics:localPos0/1` in their relationship target frames so the intended
rest frames coincide. Omitted positions independently use the standard zero
default; omitted rotations use identity. A descendant target retains its full
transform when resolved to a rigid ancestor, and body scale is baked into the
native anchor. An empty endpoint relationship anchors that side to the world.
A leg whose authored rest frames coincide and limits are `-0.8 .. 0.0`
therefore rests **on** its upper limit and travels one way only — by design: 0 is
the fully-extended pose the geometry is drawn in, and the ground can only
compress it.

So a stroke pinned at `0.0000` is not evidence the limits are backwards. Check
the load path first. Widening the limit to make a jammed leg move buries the
actual defect under a range the mechanism never needed.

**Anchors are also why you cannot freely move a body to fix clearance.** The
anchor is expressed in the selected endpoint frame; moving that frame without
updating the authored anchor moves the joint's zero and can preload the spring.
Change the part's *extent*, or the mating part, not the sprung body's origin.

## 2b. Author the body as a FRAME, with real dimensions

### Make the body a frame, not a mesh

A prim that is both the rigid body and the geometry cannot host children, because
its shaping transform applies to them too. Give the body its own frame and put the
geometry inside it:

```usda
def Xform "LegPX" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsMassAPI"])
{
    # origin at the hull anchor, local -Y down the leg
    double3 xformOp:translate = (2.519, 1.388, 0)
    double3 xformOp:rotateXYZ = (0, 0, 25.0)
    uniform token[] xformOpOrder = ["xformOp:translate", "xformOp:rotateXYZ"]

    def Cylinder "Strut" (prepend apiSchemas = ["PhysicsCollisionAPI"])
    {
        uniform token axis = "Y"
        double radius = 0.075
        double height = 7.05                       # spans local y 0 .. -7.05
        double3 xformOp:translate = (0, -3.525, 0)
        uniform token[] xformOpOrder = ["xformOp:translate"]
    }
    def Cylinder "PadPX" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsCollisionAPI"])
    {
        double3 xformOp:translate = (0, -7.2, 0)   # 0.15 below the strut's tip
        ...                                        # + a joint, below
    }
}
```

Now every part of the leg is placed by how far down the leg it sits, in ONE frame,
next to its neighbours. "The foot is below the strut's tip" is something a reader
can see and a linter can compute. Place them in world coordinates instead and you
have written the same geometry twice, in two frames — and the copies drift.

### Author DIMENSIONS, not scale

`UsdGeomCube` has only a uniform `size`, so any real box has to be faked with a
non-uniform `xformOp:scale`. That scale then belongs to the prim rather than to
the shape, and everything downstream has to remember it: the frame is unusable for
children, the collider is a scaled shape rather than a measured one, and the part's
true dimensions appear nowhere in the file.

`Cylinder`, `Capsule`, `Cone` and `Sphere` carry `radius` / `height` — the
dimensions themselves, in metres. Prefer them, and prefer a `Mesh` with authored
`extent` to a scaled primitive. A strut is a cylinder; modelling it as a squashed
cube buys nothing and costs the frame.

## 3. Gravity is authored per scene

`UsdPhysicsScene` — the standard prim, `physics:gravityMagnitude` (scene units
per second squared) and `physics:gravityDirection` (a vector in the stage's
frame). Both convert at the boundary like every other authored quantity.

```usda
def PhysicsScene "PhysicsScene"
{
    vector3f physics:gravityDirection = (0, -1, 0)
    float physics:gravityMagnitude = 1.62
}
```

- **This is a lunar simulator.** Scenes are 1.62 unless there is a stated reason
  otherwise. The vehicles' drivetrains, struts and propellant budgets are sized
  for it.
- **ONE per scene.** Two prims that disagree are an authoring error and are
  rejected visibly without replacing the admitted environment.
- USD's sentinels are honoured: a finite NEGATIVE magnitude means "earth gravity", a
  ZERO direction means "the stage's down axis".
- **An orbital scene authors NO `PhysicsScene`.** Gravity there is per-body and
  position-dependent (`Gravity::Surface` + the celestial point-mass model). A
  flat vector would override that and pin every spacecraft to a fictitious
  "down". `assets/scenes/celestial/artemis_2_review.usda` is the worked example.

An anchored surface scene has the same body-gravity dependency even though its
site root can establish a coordinate frame before the celestial hierarchy has
finished projecting. `SiteAnchor` selects `Gravity::Surface`; it does not load
the selected `CelestialBody`, create a `GravityProvider`, or bind physical
consumers to that body. `GeodeticAnchor.body` must match the composed body's
`CelestialBody.ephemeris_id`; that body needs a `GravityProvider`, and each
physical consumer needs its matching `GravityBody` association. While a dynamic
body of the site scene lacks that link, the runtime holds physics under the
reason `site-gravity-source` (`clock_snapshot().physics_hold_reasons`) and
`GetReadiness` is not ready. The stage-frame `PhysicsScene` vector is not a
valid fallback after site alignment. A minimal local flat-gravity scene should
omit `SiteAnchor` entirely.

Treat unresolved site-body binding as a scene-authoring/readiness failure, not
as a zero-gravity configuration or a drivetrain defect. A loading scene is held
without a report. A loaded scene that cannot supply the body is held and
reported in `RuntimeDiagnostics` as `site-anchor-celestial-body-missing`
(producer `site-gravity`), which names the anchored prim and the body ID. The
hold and the report end when the body exists or no dynamic body is left. Verify
the composed body identity and provider before tuning vehicle forces.
`ValidateAsset` and loaded-stage `RunLint` report
`site-anchor-celestial-body-missing` when a scene has a simulated dynamic body
and the explicit root anchor has no matching composed celestial body
declaration. They report `site-anchor-body-invalid` for a malformed or zero
anchor ID. A matching declaration is a necessary authoring check; runtime must
still resolve its surface-gravity provider and bind physical consumers to it.

Edits to an admitted PhysicsScene refresh through the same composed gravity
owner as initial admission. Magnitude/direction changes take effect without
reloading the scene; unchanged settings do not rewrite native acceleration.
Malformed, nonfinite and native-out-of-range values report
`usd-physics-gravity-invalid` in Recent Events and hold physics while retaining
the last valid environment. Preview and retired source leases cannot write
global gravity, and celestial takeover keeps its selected surface model.
Run `simulation_core_fifth_gravity.rhai` to verify typed live magnitude/direction
edits and invalid-value containment in the production runtime.

**The step rate is authored per scene too.** The standard PhysxSceneAPI field
`physxScene:timeStepsPerSecond` on the `PhysicsScene` sets the fixed ticks per
simulated second (default 60, admitted `1..=10000`). Author a higher rate for
stiff joints or fast control loops, for example 1000 for a 1 kHz servo:

```usda
def PhysicsScene "Physics"
{
    custom uint physxScene:timeStepsPerSecond = 1000
}
```

The rate is selected once, when the scene's time is selected at load; a live
edit does not change a running scene's rate. Every PhysicsScene that authors
the field must agree. An out-of-range or disagreeing rate faults the load with
`simulation-rate-invalid`, and lint reports it as
`physics-scene-step-rate-invalid`. Physics, Modelica communication periods
(whole ticks at this rate), FMUs, telemetry and Rhai `dt()` all follow it.
`simulation_rate` and `simulation_rate_invalid` are the gates.

**So are the solver substeps.** `uint lunco:physics:substeps` on the
`PhysicsScene` (with `LunCoPhysicsSceneAPI` applied) splits each fixed tick into
1 to 64 solver substeps; the standard is 8. More substeps help stiff joints and
long chains and cost proportionally more, without changing the tick that
controllers and Modelica see. A live edit applies from the next tick, and scene
teardown restores the standard. Every PhysicsScene that authors the attribute
must agree; an invalid or disagreeing count is not applied, and lint reports it
as `physics-scene-substeps-invalid`. `physics_substeps` is the gate.

**Traction is gravity-dependent, and test thresholds must be too.** At 1.62 a
rover is traction-limited well below its drivetrain's `omega_max * r` ceiling
(measured 2.2–2.4 m/s against 4.8). A kinematic ceiling holds at any gravity — a
driven wheel cannot out-run its no-slip speed — but any floor derived from Earth
traction is simply wrong on the Moon.

## 4. A scene owns more than its entities

Anything a scene load writes belongs to that scene. Unloading despawns the
entities; **`SceneTeardown` unloads everything else.** Register teardown for every
scene-owned resource or override so a new scene starts from its own contract.

Add a reset system beside the code that writes the state:

```rust
app.add_systems(
    lunco_core::SceneTeardown,
    |mut commands: Commands| commands.remove_resource::<MySceneCache>(),
);
```

Which disposition is right depends on who owns the value:

- **REMOVE** state that only means something while a scene is loaded — caches,
  provenance records. Absence is its correct empty state.
- **RESTORE** state the app installs at start-up and a scene merely overrides.
  Gravity is the type case: a scene SHOULD override it, and must not leave the
  override behind. Removing it would leave the world with no value at all.

Initialize scene-derived resources through `AppSceneExt::init_scene_resource`
and implement `SceneResource` at their owner. Initialization installs final
cleanup after shutdown and entity-removal callbacks; detached scene entities use
`SceneOwned`. Keep explicit early shutdown only where a domain must cancel or
release work before entity removal.

The shared physics owner clears `PhysicsHolds`, releases its own shared
admission key and restores a zero-delta `Time<Physics>` at this boundary.
The time owner registers `SimulationStepControl` as scene state so its final
reset retires manual holds and pending cycles after terminal callbacks;
the gizmo owner releases its independent scene-interaction key. The time owner keeps
`SimTick` and completed fixed elapsed time continuous across scene changes; it
reanchors the new mission epoch at the current tick and holds fixed cycles until
the new scene is ready. Teardown resets the rate to 1× and retires the outgoing
fixed overstep and sampled virtual delta. Causal holds within the same scene
retain pending demand. The controller/core owners clear
scene-keyed input and control-path state. Do not add an asset-local pause flag;
readiness and deliberate physics stepping must be owned by the incoming scene.

## 5. Reading the failure modes

For an authored engineering failure, use `PauseSimulationObject` with a dynamic
body, a stable condition name and a measured explanation. Its co-simulation
owner freezes the complete joint/port-connected system, including Modelica and
object-owned controllers; unrelated systems and external supervisors continue.
Invoke it at a completed communication boundary. Busy participant rejection is
terminal and leaves the entire system unchanged. Read
`QueryPhysicsState.simulation_object_pause_reason` and the sourced
`simulation-object-paused` event. Use `RestartScene` for the supported recovery
boundary. A physical damage threshold belongs in Modelica/authored data and its
reaction in Rhai; do not classify a native solver failure as a crash or loosen
nominal driving/landing checks to conceal it. See
[coupled suspension](../../docs/architecture/22-domain-cosim.md#coupled-object-suspension).

For an impact outside a contact model's validity, wire native
`contact_approach_speed` into `LunCo.Sensors.ContactSpeedEnvelope` and author its
positive `maximum_speed_mps` with the study's qualification scope. Its
`exceedance_ratio` drives a latched event. Use the retained event value and
`speed_limit_mps` for the measured explanation, then let Rhai invoke
`PauseSimulationObject`; the accepted pause publishes a Recent Events warning.
Do not substitute a validity speed for an absorption capacity or hardware crash
rating. The production `contact_impact_pause` gate covers the coupled stop and a
lower-speed negative control.

| Symptom | Look at |
|---|---|
| `origin.is_finite()` panic in `obvhs` | a body reached ±inf; a raycast was issued from it. The *cause* is upstream — find the first `body has non-finite state` diagnostic |
| `[physics] body left the world: …` or `body has non-finite state: …` | first escapee names the mechanism that diverged. The required `physics.body_escape` Rhai policy pauses that dynamic joint island when finite-world containment is enabled, including its colliders, while other bodies continue; inspect the first escapee to find the upstream cause. Bodies at the end of a lever arm (pads, wheels) escape first |
| `joint … starts violated by … rad` | a joint frame; see §1 |
| stroke reads exactly `0.0000` in every regime | a second contact carrying the load (§2). Measure the joint's angular-lock error before touching its limits |
| a spring loads the "wrong way" | almost never the joint. A jammed DOF and a reversed one look identical from the port; §2 tells them apart |
| a scene retains another scene's setting | a resource or override missing from `SceneTeardown` (§4) |
| a part is lying on the ground behind the vehicle | it declared its own body and no joint holds it (§6). `--validate` the asset, or `cmd("RunLint", #{})` the scene |

Finite-world escape containment is disabled by default and can be enabled at system, project, or Twin scope. Non-finite physics state is always contained. See the [Twin workflow settings guide](../../docs/architecture/13-twin-and-workflow.md#finite-world-physics-escape-containment).

## 6. A part is not a body

`PhysicsRigidBodyAPI` declares a **body**, and the loader honours it wherever it
appears — ancestry is never consulted, because nesting-plus-joint is exactly how
a wheel is mounted (`Wheel_FL` under the chassis + a `PhysicsRevoluteJoint`).
So a prim that applies it and is jointed to nothing is a **free body inside your
vehicle**, and it leaves:

```usda
def Xform "Rover" (prepend apiSchemas = ["PhysicsRigidBodyAPI"]) {
    def Xform "Motor_FL" (prepend apiSchemas = ["PhysicsRigidBodyAPI"]) { … }   # ❌ falls out
    def Xform "Motor_FL" (prepend apiSchemas = ["PhysicsMassAPI"])      { … }   # ✅ part of the rover
}
```

**The rule.** Hierarchy is namespace; a **joint** is attachment.

Ownership follows from that, and it stops at every body boundary in BOTH
directions — USD and avian agree:

| what you author | what it becomes |
|---|---|
| collider with **no** body ancestor | standalone STATIC geometry |
| collider under a body | a native collider attached to that body through `ColliderOf` |
| collider under a **nested** body | that nested body's piece — never the parent's |
| a nested body | a SEPARATE body; a **joint** attaches it, or it falls off |

The body prim may also carry `PhysicsCollisionAPI`. If it has a collision shape
and descendants, both the body-root shape and every eligible descendant shape
belong to the same body as separate source colliders. The root shape has no
body-local translation; its primitive `axis` still supplies the collider-local
geometry basis. The body's authored pose is independent of that basis. Child
transforms accumulate from the body frame and include their own geometry basis.
This remains true when the
body arrives through a reference or a prepared runtime-instance projection.
Eligible source prims are ordered by composed prim identity before native
admission. Each collider carries one `UsdColliderSource`; a decomposed mesh
may contain multiple native subshapes without losing its owning source.
`RigidBodyColliders` owns membership for contact queries, filtering and mass
reduction. Geometry contributes once per attached collider to automatic mass,
inertia and center fields. Native override preparation and co-simulation own
explicit computed properties through `NoAuto*`; explicit mass rescales only
automatic inertia. Nested bodies contribute
exclusively to their own body.
Native contact and constraint graphs register their public reset operations
through `init_scene_resource_with`, after removal observers. Reload validation
must include clearing the scene and checking that contact nodes and edges,
colliders, bodies and joint edges are all gone.

`physics:collisionEnabled=true` is an opt-in on an already-declared collider;
it does not apply `PhysicsCollisionAPI` by itself. Ordinary vehicle geometry
must carry both. `LunCoTerrainAPI` is the owner-level projector exception.
Raycast `PhysxVehicleWheelAPI` wheels are query-only and must not carry
`PhysicsRigidBodyAPI` or enabled collision. Explicitly disabled collision
metadata can override an inherited collider. Physical wheels are the other
standard realization and must author both APIs on their collision geometry.
The `collision-enabled-without-api`, `raycast-wheel-collision-contract`, and
`physical-wheel-collision-contract` rules are errors, not runtime fallbacks.

Standalone collision prims and collision-only triggers honor standard
`physics:collisionEnabled` before material loading or shape cooking; omission
means true, false admits no native shape, and a wrongly typed value faults
projection. On a rigid body, false suppresses only its own geometry, preserving
enabled child shapes. The `collision_enabled` production scene checks native
admission and probe motion; `collision_enabled_invalid` checks the terminal
owner diagnostic for a malformed flag.
When validating live edits during body admission, include scene retirement
before deferred pose-marker application. The frame bridge must leave retired
colliders absent and seed surviving shapes without a process panic.

Terrain collider ownership is mode-specific: `lunco:assetMode="mesh"` waits for
the USD-to-Avian mesh bridge, while `"dem"` and `"layered"` use the native
`SurfaceOracle` collider from `lunco-terrain-surface`. Do not author or project a
second mesh collider over DEM-backed terrain.
Planetary contact outside that crop is owned by the celestial runtime's
body-demanded globe cover. It consumes the same f64 cutout/collar geometry and
surface datum as rendering; the celestial picking sphere is not a ground
collider. A valid site scene's flight domain is unbounded, independently of its
resident terrain footprint. Diagnose `globe-collision-ready` through readiness
before a drop. A committed globe cover still validates resident native collider
bounds on approach. Reordering bodies in an ECS query must preserve their
individual demand anchors. Use the authored `planetary_flight_surface` gate to exercise
cell-crossing flight plus fast contact outside and at the local crop boundary.

Initial poses are admitted against the live terrain after the USD pose bridge has
seeded every body. Convex colliders use their actual support geometry; composite
and non-convex shapes retain the conservative AABB check. A persisted pose that
overlaps after a terrain rebake is held as an authored error. Repair it with the
typed `TransformEntity` command or remove it with `DeleteEntity`; do not clear the
pending marker or silently translate the body in Rust.

Every renderable gprim under a composed `kind = "assembly"` vehicle must also
state who owns its collision contract. A supported enabled
`PhysicsCollisionAPI` shape is the ordinary owner. A raycast
`PhysxVehicleWheelAPI` prim owns a support query, not a collision shape;
physical wheel realization is selected by a standard revolute joint targeting
the wheel and requires the authored body/collision pair. Intentional decoration must explicitly author
`physics:collisionEnabled = false`, or an inherited `purpose = "guide"` without
`PhysicsCollisionAPI`. When a
body has a `purpose = "proxy"` shape, its `purpose = "render"` geometry is the
visual description and is excluded from collision. Leaving visible vehicle
geometry unannotated is an error reported by `vehicle-part-collision-contract`,
not an invitation for a runtime fallback.

Hierarchy is namespace. **The joint is what attaches** — nesting a body without
one is the motor bug (`nested-body-no-joint`), and nesting one *with* a joint is
how a foot mounts on a leg and a wheel on a chassis. Both directions of that rule
matter: attach a nested body's collider to its parent and one shape has
two owners, the ancestor holding it rigidly while its joint pulls it. They fight
every step until a body leaves the world.


- An internal part (motor, gearbox, battery, panel, lamp) = mass + geometry, **no
  body**. Its colliders attach to the host body, its mass belongs to
  the host.
- A part that must move relative to its host = a body **and** a joint, authored
  together. That is what a mount (`AttachSpec`) writes, and it is why
  `mounting/demo_probe.usda` may keep its body.
- Same answer in every robotics dialect: URDF lumps a fixed-jointed link into its
  parent's inertia, MJCF welds a jointless nested body, and neither has a notion
  of a link inside a link attached to nothing. The complete rotational assembly
  inertia belongs on the moving body's authored inertia contract; a domain
  component that produces torque must not create a second hidden body or
  duplicate shaft state.
- `physics:diagonalInertia` is stated along `physics:principalAxes`: author both
  or neither. Moments along the prim's own axes take
  `quatf physics:principalAxes = (1, 0, 0, 0)`. `luncosim --validate` reports one
  without the other as `inertia-principal-axes-unpaired`.

### Collision filtering

`JointCollisionDisabled` covers only the bodies named by a joint. For additional
contacts, author `PhysicsFilteredPairsAPI` explicitly; for many-to-many sets,
use `PhysicsCollisionGroup` with `UsdCollectionAPI`. Do not infer a vehicle-wide
self-exclusion: articulated mechanisms often need selected internal contacts.

For independent comparison copies, include each complete vehicle subtree in its
own collision group and filter the copy groups against each other. Specialized
physical wheels consume those same group layers. Keep the environment outside
those groups, and verify both zero cross-copy contacts during initial overlap
and loaded wheel contact with the ground. Appearance is independent: use local
USD material/display-opacity opinions on render geometry, preserving collision
proxies and physical properties.

Filtering is symmetric, targets may name a body or a collider under that body,
and invalid targets or same-body pairs must remain visible diagnostics. The
filter is installed during `PhysicsSystems::Prepare`, before contact generation.
Verify contact itself in a scene test such as `scenes/tests/filtered_pairs.usda`
or `collision_groups.usda`, not only by checking subsequent motion.

## 6b. `purpose` — which geometry is the collision geometry

`UsdGeomImageable.purpose` is inherited and separates display geometry from
collision geometry:

| purpose | drawn | collided, with `PhysicsCollisionAPI` applied and enabled |
|---|---|---|
| `default` (nothing authored) | yes | yes, also beside a `proxy` |
| `render` | yes | yes, except in a body that has a `proxy` shape |
| `proxy` | yes | yes |
| `guide` | no, unless `guideVisibility = "visible"` | yes |

`purpose` alone never hides a `proxy`. LunCoSim draws default, render and proxy
together and has no viewport switch per purpose. `purpose` does not replace the
frame contract in §2b; proxy geometry still inherits its authored frame.

A hidden collider beside its render geometry is a `guide`, as OpenUSD
recommends. Where the collider has to replace `render` shapes that collide
themselves, it is `purpose = "proxy"` with `token visibility = "invisible"`, as
`assembly_builder::collision_proxy_plan` authors it. A guide without
`PhysicsCollisionAPI` is annotation.

When the proxy has render children, as a wheel does, `visibility` would hide
them too. Apply `VisibilityAPI` and author
`uniform token proxyVisibility = "invisible"` instead, as
`assets/components/mobility/rover_wheel.usda` does. The nearest
authored `proxyVisibility`, `renderVisibility`, or `guideVisibility` opinion on
the prim or an ancestor decides; the attribute is read only where
`VisibilityAPI` is applied. `visibility = "invisible"` hides every purpose.

### Round colliders keep a uniform scale

UsdPhysics defines a Sphere, Cylinder, Cone or Capsule collider only under a
uniform scale, its ancestors' scale included. State the true `radius` and
`height` and leave the parent unscaled. LunCoSim collides an unevenly scaled one
as a convex hull with coarser faces than the drawn shape, and cannot shear a shape
that is turned by less than a quarter under an uneven scale.

A flattened or stretched sphere stays the drawn shape without
`PhysicsCollisionAPI`. Beside it, reference
`lunco://components/collision/ellipsoid_hull.usda`, copy the translation and
rotation, and author the semi-axes as `xformOp:scale`. A mesh collider may have a
non-uniform scale.

### Validate and run the scene

```bash
"$LUNCOSIM_BIN" --validate assets/vessels/rovers/skid_rover.usda
```

```
[usd/nested-body-no-joint] /SkidRover/Motor_FL — applies PhysicsRigidBodyAPI
inside the body </SkidRover> but no joint names it — …
```

and on the **loaded** scene, run the same rules through the verb:

```rhai
cmd("RunLint", #{}); query("GetDiagnostics", #{scope: "loaded_stages"});
```

The rules are authored in `assets/scripting/policy/lint_usd.rhai` — add one there
rather than in Rust. Pair the lint with a scene test such as
`scenes/tests/parts_attached.usda`, because lint cannot simulate motion. See
[`validate-assets`](../validate-assets/SKILL.md#the-rules-are-authored--the-lint-layer)
and [`docs/architecture/lint-substrate.md`](../../docs/architecture/lint-substrate.md).

### 6b.1 Vehicle-level stability acceptance

Mounted-part linting catches free bodies, but it cannot prove a rover will stay
upright under drive. Add a real flat-ground or production-terrain scene test
that settles the assembled vehicle, drives through its authored control path,
and reports:

- travel and enough fixed-step samples;
- maximum body tilt;
- missing or detached descendants and their worst relative displacement; and
- any domain output that is part of the vehicle acceptance, such as solar power
  and battery state.

On lunar regolith, inspect the force application height and the authored
`physics:centerOfMass` before changing solver parameters. If all driven wheels
reach the friction limit and the centre of mass is high above the contact plane,
the launch pitch moment is physical. Lower or correctly assemble the mass
distribution and rerun the test; do not turn a repeatable tip into a larger tilt
allowance or a rendering filter.

For reusable authored evidence, use
`physics_acceptance::sample`, `contact_report`, and the corresponding
`contact_acceptance`, `joint_distance_acceptance`, `motion_acceptance`, and
`settling_acceptance` helpers. Supply limits from the fixture or Twin model;
the library only reads the production telemetry and diagnostic surfaces. Use
`system_evidence`/`system_acceptance` to keep readiness and binding failures
visible beside physical measurements. Do not add a vehicle-specific acceptance
helper or change the solver to satisfy a threshold.

For vehicle handling, `planar_motion(entity, axle_offset_m)` reads body-frame
forward/lateral speed, yaw rate and the sideslip of a point on the forward
axis; `handling_window`/`handling_add`/`handling_summary` average it into the
yaw ratio against a kinematic rate, mean/max sideslip and the turn's pivot
offset, and `heading_change_deg` measures heading wander. The generic
`lunco://scenarios/tests/vehicle_handling.rhai` scene test runs straight, steady
turn and braking phases on the vehicle named by its program's
`rel inputs:subject`; the program authors the manoeuvre and limits as
`double inputs:` values (`axleOffset`, `wheelbase`, phase throttles and times,
and the `min*`/`max*` limits) and `string[] inputs:expectedFailures` for a
negative case. Measure the subject in open, representative ground, set each
limit from the measurement with margin, and pair the gate with a negative
fixture such as `crater_cup_comet_low_grip`.

## 6c. What this engine does NOT read

Before authoring a schema because a DCC offers it, check that the importer
consumes it. The full table is in
[`docs/architecture/21-domain-usd.md`](../../docs/architecture/21-domain-usd.md).
Commonly mistaken fields include:

- **`PhysicsArticulationRootAPI`** — avian has no reduced-coordinate articulation;
  do not expect it to change this runtime.
- **`UsdGeomPointInstancer`** — the composed visual reader supports static direct
  renderable Gprim prototypes and standard array/mask semantics. Time-sampled
  arrays, animated prototypes, and arbitrary prototype subtrees fail visibly
  because their runtime sampling or visual multi-mesh batching is not yet
  implemented. Native **`instanceable = true`** scenegraph instancing remains
  outside the runtime projection.
- **`proxyPrim`** — not read; `purpose` on a sibling covers the case we have
  (see §6b).

An unconsumed field has no runtime effect. Use a supported schema or implement
the owner and its projection before authoring the field.

## Verify it, headlessly

`luncosim test` runs one authored scene plus its scenario deterministically, and
its exit code comes from a telemetry verdict:

```
"$LUNCOSIM_BIN" test \
    --scene scenes/tests/landing_legs.usda --max-ticks 500
```

A physics change is not done until a scene runs clean: **zero** `left the
world`, **zero** `starts violated`, and the scenario's own verdict PASSing. See
[`author-scenario`](../author-scenario/SKILL.md) for writing the verdict.

For raycast rover wheels, check the Cylinder axle and `lunco:wheel:headingAxis`
together: travel is steering-axis cross axle-axis, transformed by the physical
mount. Collinear axes are invalid. Align front/rear station names and the
Modelica drivetrain `forward_yaw_offset` with that travel direction; native
navigation uses −Z at zero offset, +X uses −π/2. Verify departure physically.

## Thin contacts and source-derived proxies

Keep CCD enabled on bodies whose thin contact surfaces can cross terrain within
one substep. DEM and ring colliders use the terrain owner's sampled triangle
mesh so Avian's nonlinear CCD supports rotating and offset compound bodies.
Changing CCD to a translation-only mode does not preserve rotational sweeps.

Use `assembly_builder::collision_proxy_plan(doc, edit_target, source, proxy)`
for a composed Cube or Cylinder sibling in the same parent frame. It copies
source dimensions and the ordered translate/rotateXYZ/scale stack into an
invisible `purpose=proxy` collider and authors its geometry-source relationship.
Unsupported stacks or shapes reject the plan. Compose geometry edits first,
then derive proxies from that settled revision. Put moving members below their
rigid body and fixed mounting hardware below the parent body; joint-pair
self-collision suppression must not suppress contact with a separate rover.

Native poses require finite backend-representable positions and unit rotations
under Glam's existing tolerance. The USD/Avian bridge validates body and ancestor
transform rotations before spatial composition and collider preparation.
Non-unit rotations and failed bridge pose resolution raise
`avian-backend-pose-invalid` and hold physics;
it must not be repaired through silent normalization. Use the production
`invalid_physics_rotation` gate for the public transform-edit fault boundary.
Collider ancestry failures raise `avian-collider-topology-invalid`; preparation
must leave the collider transform unchanged and refuse the invalid update.
Admission and fixed preparation share the frame diagnostic owner; rejecting a
frame must publish its diagnostic and hold at the boundary that observes it.

The shared simulation uses Avian's native swept CCD and native contact solver.
Continuous collision resolves per body: `physxRigidBody:enableCCD` (swept CCD
against every body) and `physxRigidBody:enableSpeculativeCCD`, then the scene's
`lunco:physics:speculativeByDefault` (speculative only), then the simulator
setting (speculative on, swept off by default). An authored `false` turns the
mechanism off for that body; the scene's standard `physxScene:enableCCD = false`
turns sweeping off for every body. Author `enableCCD = true` on thin or fast bodies;
the physical wheel component already does. Verify thin, rotating and offset
compound contacts through production scenes before accepting behavior. Collider-axis
rotations consume the shared USD geometry orientation in native double
precision; the visual child narrows that same basis at the rendering boundary.
Malformed axes and stage conventions reject projection.
Analytic axial wheel primitives use their geometry-axis basis; Mesh wheel
points remain in their authored local frame. Shaft/inertia axes remain separate
from that render/collision basis, including after wheel-parameter resynchronization.

Generated primitive proxies carry `LunCoDerivedGeometryAPI` and exactly one
`lunco:derived:source` targeting their sibling Cube or Cylinder. The shared
collider reader rejects dimension, axis or transform drift before admission.
Geometry edits inside a rigid body request physics reprojection. Regenerate from
a settled composed revision before running physics. The planner preserves
unrelated applied schemas and rejects a target with its own rigid body.

Verify actual admission through `QueryPhysicsState.collider_source_paths` on
the intended owner; authored collision geometry alone does not prove admission.
Use `contact_debug(leg, rover)` for narrow-phase evidence restricted to the rover
hierarchy, including independently simulated wheels. Sample every physics tick,
assert penetration against the authored numerical tolerance, require a real
collision impulse on the exact pair, and require all supporting legs to contact
terrain after settling.

## Physical render time

The shared application composition uses the native interpolation endpoint
lifecycle with the published `lunco-time::SimulationPresentationTime` sample.
Queued fixed-step demand remains in the pacing clock; rendering holds the latest completed pose
when that demand exceeds one step. Coupling readiness never selects its render
phase; pause/resume cannot rewind the displayed interval. Native FixedFirst
restores solved endpoints before the bridge reads physical motion. Use the public nonlinear-easing
markers for this application integration. Do not normalize a failed render
rotation or loosen physical admission to conceal extrapolation.

## Native drive integration and contact ownership

USD force and acceleration drives map directly to native Avian motor models.
Omitted stiffness and damping retain standard zero defaults; omitted or explicit
positive-infinite force limits mean unlimited. Reject NaN, negative limits and
non-finite targets or gains at the owner. Angular coefficients convert from
per-degree to per-radian; only force-based gains carry squared stage length.
Avian integrates ordinary joint motors and passive `JointDamping`.

Multi-body gear components retain explicit hinge references and stable authored
ordering. `lunco-physics::drive` applies their relation through Avian's native
`SolverBodies` storage and effective inertias. Static and sleeping endpoints use
the documented native zero-mobility state; missing active solver state faults
and holds physics. Joint endpoints must resolve to distinct admitted bodies.

The prismatic force port reads the completed native signed axial reaction.
Contact debug reports `total_normal_impulse` and exact collider/source pairs in
`parts[].source1`, `parts[].source2`, and `parts[].normal_impulse`.
Mesh subshape indices do not determine USD source identity. Use exact pair scope;
an aggregate body impulse cannot identify an individual collision source.

Use the `native_force_drives`, `prismatic_spring`, differential and contact
production gates before claiming correct actuation or reaction telemetry.
`clock_snapshot().physics_substep_dt_s` exposes the native substep duration.

When diagnosing a clock divergence after scene replacement, inspect the previous
scene’s first runtime fault and the last native step. A rejected co-simulation
input can stop an admitted fixed cycle before native integration. Exercise
`scripts/api/test_connection_transaction.py --port <free-port>` to check
that the stopped world retains the last completed master, fixed and native time,
and the replacement world admits valid steps before its own first fault.
Use `scripts/api/test_simulation_core_sixth_pass.py --case numeric-overflow --port <free-port>`
to check the later rejection boundary inside Avian. The gate applies separately
finite forces and gravity whose combined native increment overflows, then checks
the last accepted clocks, Modelica endpoint, and both numerical recorders.
