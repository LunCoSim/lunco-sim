---
name: author-usd-physics
description: >
  Author or diagnose LunCoSim USD physics: rigid bodies, colliders, mass,
  joints and joint frames, drives, gravity, step rate, collision filtering and
  proxies, and scene teardown. Use for "the vehicle explodes", "the leg does
  not compress", "the part fell off", "the hinge turns the wrong way", bad or
  missing contact, or state that leaks from one scene to the next. Not for
  assembling a rover (build-vehicle), previewing and committing Editor
  proposals (edit-usd-assembly), or control laws (authoring-vessel-controllers).
---

# Authoring physics in USD

USD is the source of truth; the Avian world is its projection. Use standard
`UsdPhysics` schemas for bodies, colliders, joints, limits and drives. Use a
LunCo applied API only where standard USD has no owner for the fact.

Read first:

- [`21-domain-usd.md`](../../docs/architecture/21-domain-usd.md): which schemas
  and fields the engine reads, and the coordinate contract.
- [`edit-usd-assembly`](../edit-usd-assembly/SKILL.md) when you author through
  the live Editor. Its planning helpers build the operations described here.

Detailed material:

| Read | When |
|---|---|
| [Joints and drives](references/joints-and-drives.md) | driven joints, limits, seating, armature, detaching, tie-downs, reaction ports |
| [Wheels and contact](references/wheels-and-contact.md) | tires, soil, brakes, wheel visuals, stability and handling acceptance |
| [Colliders and proxies](references/colliders-and-proxies.md) | compound bodies, terrain, filtering, CCD, NURBS, derived proxies, contact evidence |
| [Scene environment and clock](references/scene-environment-and-clock.md) | site and orbital gravity, step rate, substeps, teardown, clock faults |

## Steps

1. Decide what moves. A moving part is a body **and** a joint; everything else
   is mass and geometry of its host (§6).
2. Make each body an `Xform` frame with real dimensions below it (§2b).
3. Author both joint frames (§1).
4. Give the body mass, enabled colliders and, if known, inertia (§6).
5. Check that the scene authors gravity once (§3).
6. Validate, then run a scene test with a verdict ([Verify](#verify)).

## 1. A joint is TWO FRAMES, not an axis

This is the most expensive thing to get wrong, and it fails silently.

| USD | avian | meaning |
|---|---|---|
| `physics:localPos0` / `localPos1` | `JointFrame::anchor` | where the joint attaches, in each body's local space |
| `physics:localRot0` / `localRot1` | `JointFrame::basis` | how the joint frame is oriented, in each body's local space |
| `physics:axis` | `slider_axis` / `hinge_axis` / `twist_axis` | a cardinal axis (`X`, `Y`, `Z`) **of the joint frame** |

`physics:axis` can name only a cardinal axis. A mechanism that is not
axis-aligned says where its axis points through `localRot`.

Every joint except the spherical one constrains relative **orientation**
through both frames. The joint holds `rot0 · localRot0 == rot1 · localRot1`, so
author the side that makes this true at rest. If you put a 25° rake only in
body 0's frame, the slider points correctly but body 1 is forced square: the
solver corrects it through the strut's lever arm and the vehicle flies apart.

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

USD quaternions are `(w, x, y, z)`. `physics:lowerLimit`, `upperLimit`,
`coneAngle0Limit` and `coneAngle1Limit` are **degrees**.

The loader measures every joint against its frames:

```
[usd-avian] joint /…/PadNX_Weld starts violated by 0.000 m / 0.436 rad — seating
`/…/PadNX` onto the authored joint frame. frame0: … frame1: …
```

`0.436 rad` is 25°. An angular violation on a raked mechanism is almost always a
missing `physics:localRot1`. Orientation is checked and seated only where all
three rotations are locked (fixed, prismatic); revolute and spherical joints
leave rotation free and are only reported.

**Anchors stop you from moving a sprung body to fix clearance.** Moving a
frame without its anchor moves the joint's zero and can preload the spring.
Change the part's extent or the mating part instead.

## 1b. A rotating assembly is joints plus a controller, never Euler animation

An antenna, solar panel, gimbal or arm has two parts:

1. **Mechanism:** each moving frame applies `PhysicsRigidBodyAPI` and joins its
   predecessor with a `PhysicsRevoluteJoint`.
2. **Setpoint law:** a Modelica program computes radians and wires them to the
   joint's `inputs:angle` port. The joint owns the position motor only while
   that port is wired.

Never drive a mechanism with `xformOp:rotateXYZ`. It bypasses contacts, limits,
solver state and the measured `angle`, and races the physics bridge.

The assembly owns its own hinges. Compose its root onto the host body and keep
its joints and connections relative to that root. The host adds no second
attachment joint, and the assembly never names a concrete host. Do not infer
vehicle topology from a revolute joint: it is not a wheel marker.

Before authoring a tracker, write down the world direction convention, the
mount-frame conversion, each joint's positive axis and order, and the real
boresight of the composed geometry. Do not assume `-Z`. Then check live that
the target vector, setpoint, joint angle and visible boresight agree. A
controller's own "locked" output can confirm the wrong convention it commanded.

## 2. A prismatic joint CARRIES MOMENT

A `PhysicsPrismaticJoint` locks all three rotations. It is a slider, not a pin.
A sprung leg can therefore absorb a load in two ways: slide along its axis (the
one you designed) or bend its angular lock. The solver takes the second one
whenever a stray contact makes it cheaper.

A suspension has exactly one load path: foot → spring → chassis. Any second way
for the leg to reach the ground wins, because it is rigid. A contact that
touches only sometimes is worse: it latches on the first graze.

**Diagnosis is a conjunction:** `displacement` stays zero, the joint `force` is
near zero under load, and the angular lock error is not zero. Measure the angle
between the two joint frames together with the reaction force; angular error
alone is not enough because the joint solver is elastic. Then isolate the
contacts and inspect the composed colliders. Change solver and friction values
only after geometry and contact ownership are verified.

**Ground clearance is a load-path property.** A raked box strut's bottom corner
hangs `half_thickness * sin(rake)` below its tip, so a footpad centred on that
tip clears it by almost nothing. Make the foot the only thing that can touch, by
a margin no small rotation closes. A deeper foot alone makes it worse: it needs
a larger leg rotation to reach the ground, which brings the strut down faster.
Lint reports `sprung-foot-not-lowest` and `sprung-foot-thin-clearance`.

**A stroke pinned at `0.0000` is not evidence that the limits are backwards.** A
leg whose rest frames coincide with limits `-0.8 .. 0.0` rests on its upper
limit by design: 0 is the drawn, fully extended pose. Check the load path first.
Widening the limit buries the real defect.

## 2b. Author the body as a FRAME, with real dimensions

A prim that is both body and geometry cannot host children, because its shaping
transform applies to them. Give the body its own frame:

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
}
```

Every part is now placed in one frame, next to its neighbours. World
coordinates would write the same geometry twice, and the copies drift.

Author dimensions, not scale. `UsdGeomCube` has only a uniform `size`, so a box
needs a non-uniform `xformOp:scale`, which makes the frame unusable for children.
Prefer `Cylinder`, `Capsule`, `Cone`, `Sphere`, or a `Mesh` with `extent`. A
round collider under a non-uniform scale is not a defined UsdPhysics shape; see
[round colliders](references/colliders-and-proxies.md#round-colliders-keep-a-uniform-scale).

## 3. Gravity is authored per scene

```usda
def PhysicsScene "PhysicsScene"
{
    vector3f physics:gravityDirection = (0, -1, 0)
    float physics:gravityMagnitude = 1.62
}
```

- Magnitude is in scene units per second squared, direction in the stage frame.
- Use 1.62 unless there is a stated reason. Drivetrains, struts and propellant
  budgets are sized for it.
- Author one per scene. Two that disagree are rejected.
- A finite negative magnitude means Earth gravity; a zero direction means the
  stage's down axis.
- An orbital scene authors **no** `PhysicsScene`: gravity there is per body.
  Example: `assets/scenes/celestial/artemis_2_review.usda`.
- A scene with a `SiteAnchor` also needs its celestial body. Without it, physics
  is held under `site-gravity-source`. See
  [Scene environment and clock](references/scene-environment-and-clock.md#gravity-at-an-anchored-site).
  A flat local scene omits `SiteAnchor`.

**Traction depends on gravity, so test thresholds must too.** At 1.62 a rover is
traction-limited well below its `omega_max * r` ceiling. That ceiling holds at
any gravity; a floor taken from Earth traction is wrong on the Moon.

## 4. A scene owns more than its entities

Unloading despawns the entities. Everything else a scene load writes must be
torn down at `SceneTeardown`. Remove state that has meaning only while a scene
is loaded (caches, provenance). Restore state the app installs at start-up and a
scene overrides (gravity).

Register scene-derived resources with `AppSceneExt::init_scene_resource`; see
[scene lifecycle](../../docs/architecture/61-scene-lifecycle-and-teardown.md)
and [the clock at teardown](references/scene-environment-and-clock.md#teardown-and-the-clock).

## 5. Reading the failure modes

| Symptom | Look at |
|---|---|
| `origin.is_finite()` panic in `obvhs` | A raycast from a body at ±inf. The cause is upstream: find the first `body has non-finite state` diagnostic |
| `[physics] body left the world: …` / `body has non-finite state: …` | The **first** escapee names the mechanism that diverged. Parts at the end of a lever arm (pads, wheels) escape first |
| `joint … starts violated by … rad` | A joint frame, §1 |
| Stroke is exactly `0.0000` in every regime | A second contact carries the load, §2 |
| A spring loads the "wrong way" | Almost never the joint. A jammed and a reversed one look the same from the port; §2 separates them |
| A setting of the last scene is still active | A resource or override missing from teardown, §4 |
| A part lies on the ground behind the vehicle | It is its own body and no joint holds it, §6 |

Non-finite physics state is always contained: the `physics.body_escape` policy
pauses that joint island and the rest continues. Containment of finite bodies
that leave the world is off by default; see
[the Twin setting](../../docs/architecture/13-twin-and-workflow.md#finite-world-physics-escape-containment).

For an authored engineering failure (overload, crash), use
`PauseSimulationObject` with a dynamic body, a stable condition name and a
measured explanation. It freezes the whole connected system and leaves others
running; a busy participant rejects it and nothing changes. Put the damage
threshold in Modelica or authored data and the reaction in Rhai. Recover with
`RestartScene`. Do not call a native solver failure a crash, and do not loosen
nominal checks to hide it. See
[coupled suspension](../../docs/architecture/22-domain-cosim.md#coupled-object-suspension).

## 6. A part is not a body

`PhysicsRigidBodyAPI` declares a **body** wherever it appears; ancestry is never
consulted. A prim that applies it and has no joint is a free body inside your
vehicle, and it falls out:

```usda
def Xform "Rover" (prepend apiSchemas = ["PhysicsRigidBodyAPI"]) {
    def Xform "Motor_FL" (prepend apiSchemas = ["PhysicsRigidBodyAPI"]) { … }   # ❌ falls out
    def Xform "Motor_FL" (prepend apiSchemas = ["PhysicsMassAPI"])      { … }   # ✅ part of the rover
}
```

**Hierarchy is namespace; a joint is attachment.** Ownership stops at every
body boundary, in both directions:

| you author | it becomes |
|---|---|
| collider with no body ancestor | standalone static geometry |
| collider under a body | that body's collider |
| collider under a nested body | the nested body's collider, never the parent's |
| nested body | a separate body; a joint attaches it, or it falls off |

- An internal part (motor, gearbox, battery, panel, lamp) is mass and geometry,
  no body.
- A part that moves relative to its host is a body and a joint, authored
  together. A mount (`AttachSpec`) writes both.
- Put the full rotational inertia on the moving body. A component that produces
  torque must not create a second hidden body or duplicate the shaft state.

**Mass.** Under a body, the outermost part prim with `physics:mass` owns the
total mass of the colliders below it, spread by their geometry. It needs at
least one **enabled** collider, or it contributes nothing
(`mass-without-collider`), and it may not author inertia, principal axes or a
centre. A `LunCoMassContributionAPI` point mass is the opposite: it must contain
no collider (`mass-contribution-with-collider`). A vehicle root without
`physics:mass` gets mass, centre and inertia from its parts.

**Inertia.** `physics:diagonalInertia` is stated along `physics:principalAxes`.
Author both or neither; for the prim's own axes use
`quatf physics:principalAxes = (1, 0, 0, 0)`
(`inertia-principal-axes-unpaired`).

**Collision contract.** `physics:collisionEnabled = true` does not apply
`PhysicsCollisionAPI`; author both. Under a `kind = "assembly"` vehicle every
renderable gprim must state its collision owner: an enabled collider, a wheel
contract, or decoration with `physics:collisionEnabled = false`
(`vehicle-part-collision-contract`). Raycast and physical wheels differ; see
[Wheels and contact](references/wheels-and-contact.md#two-wheel-realizations).

## 6b. `purpose` says which geometry is the collision geometry

| purpose | drawn | collided, with `PhysicsCollisionAPI` applied and enabled |
|---|---|---|
| `default` (nothing authored) | yes | yes, also beside a `proxy` |
| `render` | yes | yes, except in a body that has a `proxy` shape |
| `proxy` | yes | yes |
| `guide` | no, unless `guideVisibility = "visible"` | yes |

`purpose` is inherited, and it never hides a `proxy`: LunCoSim draws default,
render and proxy together. Proxy geometry still inherits its frame (§2b).

- A hidden collider beside its render geometry is a `guide`.
- A collider that **replaces** `render` shapes that collide themselves is
  `purpose = "proxy"` with `token visibility = "invisible"`.
- When the proxy has render children, as a wheel does, `visibility` hides them
  too. Apply `VisibilityAPI` and author
  `uniform token proxyVisibility = "invisible"`, as
  `assets/components/mobility/rover_wheel.usda` does. The attribute is read only
  where `VisibilityAPI` is applied; the nearest opinion wins.
- A guide without `PhysicsCollisionAPI` is annotation.

## 6c. What this engine does NOT read

Check that the importer consumes a field before you author it. The full table is
in [`21-domain-usd.md`](../../docs/architecture/21-domain-usd.md). Common
mistakes:

- **`PhysicsArticulationRootAPI`**: there is no reduced-coordinate articulation.
- **`UsdGeomPointInstancer`**: only static, directly renderable Gprim
  prototypes. Time-sampled arrays, animated prototypes and prototype subtrees
  fail visibly. `instanceable = true` is not projected.
- **`proxyPrim`**: use `purpose` on a sibling (§6b).
- **Mesh approximations** other than `none`, `convexHull` and
  `convexDecomposition` are rejected, not replaced. `none` is valid only for
  static or kinematic bodies.

## Verify

1. Validate the file, then lint the **loaded** scene:

   ```bash
   "$LUNCOSIM_BIN" --validate assets/vessels/rovers/skid_rover.usda
   ```

   ```rhai
   cmd("RunLint", #{}); query("GetDiagnostics", #{scope: "loaded_stages"});
   ```

   Rules live in `assets/scripting/policy/lint_usd.rhai`; add new ones there.
   See [`validate-assets`](../validate-assets/SKILL.md#the-rules-are-authored--the-lint-layer).

2. Run a scene with a verdict. Lint cannot simulate motion:

   ```bash
   "$LUNCOSIM_BIN" test --scene scenes/tests/landing_legs.usda --max-ticks 500
   ```

   `scenes/tests/parts_attached.usda` is the model for "nothing falls off".

3. A physics change is done when a scene runs with zero `left the world`, zero
   `starts violated`, and its own verdict passes. Pair the gate with a negative
   fixture. See [`author-rhai-tests`](../author-rhai-tests/SKILL.md).

4. Read numbers from the solver, not from pictures: `QueryPhysicsState`
   (`collider_source_paths` proves admission), joint ports, `contact_debug`. The
   `physics_acceptance` library turns them into reports; supply its limits from
   the fixture or Twin model.
