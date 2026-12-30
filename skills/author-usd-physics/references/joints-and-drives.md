# Joints and drives

Read this when a joint is driven, limited, sprung, seated wrongly, or detached.
The two-frame rule is in [the skill, §1](../SKILL.md#1-a-joint-is-two-frames-not-an-axis).

## Frames, endpoints and seating

- Omitted positions default to zero and omitted rotations to identity. A mount
  pose the runtime infers is not a USD fact: author both frames explicitly.
- Express each frame in its relationship target's frame. A target below a rigid
  ancestor keeps its full transform; body scale is baked into the anchor.
- An empty endpoint relationship anchors that side to the world. Either side may
  be the world. The endpoints must resolve to two distinct bodies.
- Seating never moves world, static or kinematic endpoints; it corrects the
  dynamic one. A slider coordinate inside its limits is kept; one outside moves
  only to the nearest limit.
- A distance joint with a positive minimum needs a real initial separation:
  coincident anchors have no direction and are rejected.
- Incompatible prescribed poses report `physics-joint-seating-invalid` in Recent
  Events and hold physics before any pose changes.
- A live edit of a socket's transform or a body's scale refreshes the native
  constraint. Verify the native follower after the edit; a singular frame is
  rejected and the last valid state stays.
- `assets/scenarios/tests/simulation_core_fifth_joints.rhai` covers these rules.

For assets that must also work in Omniverse, a moving body nested under another
body needs `!resetXformStack!` and an explicit initial world pose. State command
ownership explicitly when such a body leaves its vessel's transform subtree.

## Limits

Omitted limits mean unbounded travel. Do not add artificial finite limits to make
an unbounded joint accept a command. Hard stops belong to the native joint; check
measured `displacement` and contact penetration, not drive targets or body
height.

## Drives

For a sprung landing member apply `PhysicsDriveAPI:linear` to a
`PhysicsPrismaticJoint` and author `stiffness`, `damping`, `maxForce` and the
force type. The native joint is the only axial mechanism; never copy these
fields under `lunco:*`.

- Defaults: zero stiffness, zero damping, zero targets, unlimited force. An
  explicit positive infinity also means unlimited. NaN, negative limits and
  non-finite gains or targets are rejected.
- Angular coefficients are authored per degree and converted to per radian.
- `angle` and `displacement` port commands keep the authored drive model and
  force limit: they enable the motor and move its position target with zero
  target velocity. Tune gains on the USD drive, not in the command.
- Read a revolute angle through the joint port. Do not derive a second
  coordinate or narrow it.
- The prismatic `force` port reads the native signed axial reaction.
- **The joint's axis carries the sign.** The drive force is
  `stiffness * (targetPosition - displacement)`. Point the axis the way the
  mechanism extends, so compression reads negative: a landing leg has
  `lowerLimit = -stroke`, `upperLimit = 0` and rests at 0. Fix a wrong sign here,
  never in a consumer.
- The `joint-drive-*` and `joint-effort-contract-invalid` lint rules cover
  invalid authoring. Runtime gates: `native_force_drives`, `prismatic_spring`,
  `differential_rig` scenes.

**Geared rotor inertia** is `float physxJoint:armature` (kg m², reflected to the
joint axis) on a `PhysicsRevoluteJoint`. A torque about the axis then sees
`I + armature`. It adds inertia to neither body and works with or without a
drive. A negative or non-finite value, or an armature on another joint type, is
reported by `joint-armature-invalid` and the runtime rejects the joint. Gate:
`joint_armature`.

**Gears and differentials** keep explicit hinge references and a stable authored
order. The relation runs inside the solver; a missing active solver state faults
and holds physics.

**Convergence checks.** Change resolution live with `set_physics_substeps(n)`
and `set_physics_joint_velocity_iterations(n)` (1..255, throws otherwise). Keep
these numbers separate from friction and brake torque, and check both a loaded
hold and a release at the chosen resolution.

## Modelica on the same prim

When a Modelica program shares a rigid-body prim, native ports stay owned by
Avian during compilation. Give controller inputs distinct names and wire
physical readings explicitly.

An `actuator-wrench` collection has one rigid-body owner. The generated
allocation binds the live `com_*` ports and computes torque about that centre.
Keep desired torques in the same body-local frame; a moving propellant centre
must not regenerate source or use a cached centre. Check the bindings with
`GeneratedModelicaSource` and run `simulation_core_fifth_allocator.rhai`.

Models and physics exchange values once per tick, so a contact force computed in
Modelica answers the pose of one step earlier
([exchange rule](../../../docs/architecture/22-domain-cosim.md)). Keep such a contact
soft and damped, or use a native collider.

## Fasten a vehicle without making it part of its carrier

A wheel ignores the bodies of its own mechanism: everything reached through
joints. For a joint that only fastens two mechanisms (tie-down, docking latch,
tow hitch), author `uniform bool physics:excludeFromArticulation = true`. The
joint holds as before, the wheels carry the vehicle on the deck, and a later
`DetachJoint` leaves the springs as they are. Leave the attribute out for parts
of the vehicle itself.

- Pose the vehicle as it stands under its own weight. Any other pose is a
  preload that the release sets free.
- The wheels now also feel the carrier's other colliders. When the vehicle
  stands inside a coarse shape (a capsule around a hull with a cargo bay),
  author `physics:filteredPairs` between the vehicle and that body.
- Gate: `strapped_vehicle`.

## Detach a live joint

Use `DetachJoint` (`detach_joint(id)` in Rhai). Never write a second detach path
or set `JointDisabled` instead.

- `Interactive` intent is a live transition. `Persistent` submits the removal to
  the joint's USD document.
- The joint retires at `PreUpdate` or `FixedPreUpdate`, so a request from the
  simulation takes effect before the next physics tick, also while paused.
- Its connections go with it: a model that drove it keeps running unwired, an
  input it fed keeps its last value, its own ports read as absent. No unwiring
  is needed first.
- A target without `PhysicsJointLink` is rejected with a warning; repair the
  authored topology.
- The command acknowledgement is not completion. Check that the joint entity is
  gone and both bodies keep finite motion.
  `scripts/api/test_joint_detach_clock.py` covers batched ticks and pause.
