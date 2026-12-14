# Open: manipulator joint accuracy

Status: open, 2026-12-14. Nothing below is fixed. Work is tracked in the
Hyperdrive task
[Act on the arm comparison report](https://hyperdrive.lunco.space/r/ad820251-e563-47f8-a5f5-b6db0a6bc16a)
and its subtasks (team access).

## Problem

An external comparison ran a seven-joint robot arm, placing a payload at lunar
gravity, on the 2026-11-13 nightly. Its observations about LunCoSim:

| Observation | 8 substeps | 64 substeps, reduced drive damping |
|---|---|---|
| Joint 2 sag under load | 113 mrad | 3.55 mrad |
| Gravity torque against the analytic value | 30.4 % off | 12.8 % off |
| Arm placement | not placed | placed, about 1 mm |

It also observed servo overshoot, joint speeds above a commanded rate cap, a
large rebound on a hard landing and slow inverse kinematics in Rhai.

These are indications, not acceptance values. We do not have the comparison's
scene, data or controller, the Avian pin has changed since that nightly, and
none of the figures is reproduced on the current build. Its other engine also
added joint armature, which LunCoSim lacked at the time, so servo behavior was
not compared like for like.

## Current contract

- Avian solves bodies in maximal coordinates. `PhysicsArticulationRootAPI` is
  authored and has no effect on the physics solution
  ([USD domain](../architecture/21-domain-usd.md)).
- The default is 8 solver substeps per 60 Hz fixed tick. Rhai can set 1 to 64
  live with `set_physics_substeps`; a scene cannot author the count.
- A USD drive lowers to Avian's force or acceleration motor model.
- A revolute joint reads `physxJoint:armature` (kg m^2): a rotor geared to the
  hinge, solved in the Avian fork's free-axis velocity row; `joint_armature`
  gates it. No arm Jacobian or mass-matrix query was found in the code.
- The shared Rhai limits are 1,000,000 operations and 10,000 array elements.
- `StepSimulation` holds the simulation and admits an exact number of fixed
  cycles ([time and clock](../architecture/19-unified-time-and-clock.md)). The
  request settles once its cycles complete, so an external controller can run
  in lock-step.

## Hypothesis for the soft joints

Not verified. The motor in the LunCoSim Avian fork (`motor_lagrange`, in
`src/dynamics/solver/xpbd/joints/mod.rs`) sizes each impulse from the two
bodies of its joint. A chain carrying a distal load may then converge poorly,
with less damping and more substeps both helping. Measure one, two and seven
joints before changing the solver.

## Reference method

Exact equations judge the solver where they exist: pendulum, double pendulum,
a seven-link chain, gravity torque.

For the arm, compare with MuJoCo on the public
[MuJoCo Menagerie Franka Panda cube scene](https://github.com/google-deepmind/mujoco_menagerie/tree/main/franka_emika_panda)
(`mjx_single_cube.xml`, Apache-2.0). Both engines get the same joint targets at
the same times, so inverse kinematics does not enter the comparison. Tests:
hold, small step on two joints, move between the `home` and `pickup` poses,
grasp and lift, place. Run at 9.81 and 1.62 m/s², with and without armature.
Compare at 60 Hz control until faster external control is decided.

The standard `panda.xml` in that folder has armature 0.1, joint damping 1,
stiffness 4500/3500/2000, velocity gain 450/350/200 and torque limits of
87 and 12 N·m. Confirm that the MJX variant used by the cube scene matches.

## Plan

1. **Import.** Convert the MuJoCo scene once with
   [`mujoco-usd-converter`](https://github.com/newton-physics/mujoco-usd-converter),
   then complete it with a Rhai tool that authors an override layer through the
   document tools: drives, limits, armature, damping, finger coupling and
   starting pose. The tool reports what it cannot map. Write the skill from the
   verified conversion. The converter is reported to
   [write no drives](https://github.com/newton-physics/newton/issues/4369); we
   have not run it.
2. **Benchmarks.** The exact-answer tests and the five arm tests, as Rhai scene
   tests with negative cases. Python only produces the MuJoCo reference.
3. **Solver.** Armature is authored from `physxJoint:armature`. Find the cause
   of the soft joints and fix it in the Avian fork.
4. **Gate.** Proposed targets at 8 substeps: sag under 2 mrad, gravity torque
   error under 1 %, placement under 1 mm. The baseline comparison confirms or
   revises them.
5. **Articulations, only if the gate is missed.** See below.
6. **Manipulator control.** Typed queries for the Jacobian, mass matrix and
   gravity torque in Rust; damped least-squares inverse kinematics in Modelica
   (`LunCo.Manipulation`), with Rhai sequencing. Rumoca support for the needed
   matrix functions is not checked.
7. **Lock-step external control.** Let an outside controller set targets, step,
   learn that the cycles completed and read that state. Control faster than the
   60 Hz tick needs its own decision.
8. **Mission demo.** A lander placement scene with SysML requirements,
   Modelica power and thermal, and a headless verdict.

## Articulation design direction

Omniverse marks a joint tree with `PhysicsArticulationRootAPI` and PhysX
[solves it in reduced coordinates](https://nvidia-omniverse.github.io/PhysX/physx/5.4.1/docs/Articulations.html).
LunCoSim can keep that authored contract: USD declares the tree and armature,
the reader reports invalid topology, `lunco-physics` owns admission and rebuild
on detach or breakage, the Avian fork solves it in the same contact and friction
solve, and ports stay unchanged.

Prototype a direct tree solver that keeps the current bodies before considering
true reduced coordinates. A second engine sharing the same contacts is
rejected. The
[physics integration review](upstream-only-physics-integration.md) records an
earlier joint solver that failed on cost and on friction solved separately, so
both are acceptance checks.

Some rover assets already carry `PhysicsArticulationRootAPI`. Giving the schema
physical effect requires requalifying them or authoring
`physxArticulation:articulationEnabled = false`.

## Not planned

ROS 2, per-shape contact compliance (revisit after the baseline), replacing
Avian and peg-in-hole benchmarks.

## Closing

Delete this document when the arm benchmarks pass their targets on the
production binary. Move lasting design decisions to the owning architecture
document.
