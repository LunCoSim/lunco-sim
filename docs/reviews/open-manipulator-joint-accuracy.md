# Open: manipulator joint accuracy

Status: open, 2026-12-19. The external reference is measured. Work is tracked in the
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
- The default is 8 solver substeps per 60 Hz fixed tick. A scene authors 1 to 64
  with `lunco:physics:substeps` on its `PhysicsScene`; Rhai can change the count
  live with `set_physics_substeps`.
- A USD drive lowers to Avian's force or acceleration motor model.
- A revolute joint reads `physxJoint:armature` (kg m^2): a rotor geared to the
  hinge, solved in the Avian fork's free-axis velocity row; `joint_armature`
  gates it.
- `QueryArticulation` gives scripts an arm's Jacobian, mass matrix and gravity
  effort; the joint ports `gravity_torque` and `gravity_force` give Modelica the
  gravity effort. `articulation_dynamics` gates both.
- The shared Rhai limits are 1,000,000 operations and 10,000 array elements.
- `StepSimulation` holds the simulation and admits an exact number of fixed
  cycles ([time and clock](../architecture/19-unified-time-and-clock.md)). The
  request settles once its cycles complete, so an external controller can run
  in lock-step.

## Cause of the soft joints

`joint_servo_readout.rhai` separates readout error from solver error on the
`pendulum_reference` chains of one, two and seven links, with sleeping switched
off and the chains at rest. Readouts are sound: `QueryArticulation` and the
`gravity_torque` ports are within 0.04 % of the moment computed from the body
poses, the `torque` ports within 0.06 %. The error is the solver's. With
sleeping on, a chain can fall asleep during a swing. Its angle and torque then
stay those of that moment.

`motor_lagrange` in the Avian fork sizes a position drive from the two bodies of
its joint. The implicit spring-damper then resists a motion that the
joint pins prevent, and a drive at rest holds

`stiffness × angle / (1 + h·w·(damping + h·stiffness))`

with `h` the substep and `w` the inverse inertia of the two bodies about the
hinge axis, each about its own center of mass. The formula gives the measured
root factors within 0.05 %. It has no term for chain length: the chains soften
with length because their authored damping grows with the load they carry.

## Hinge and slider drives

The pinned Avian fork (`2c9271c`) solves every mechanism with a hinge or slider
position drive as one system before positions are integrated, with the hard joint
rows, drives, armatures, effort limits and hard stops together. Measured in the
fork's own tests, on chains with the same parameters:

| Links | Substeps | Two-body sizing | Pinned fork | Exact sag |
|---|---|---|---|---|
| 1 | 8 | 1.242 (35.09 mrad) | 1.000 (28.26 mrad) | 28.26 mrad |
| 1 | 64 | 1.030 (29.11 mrad) | 1.000 (28.26 mrad) | 28.26 mrad |
| 2 | 8 | 1.967 (55.50 mrad) | 1.000 (28.26 mrad) | 28.26 mrad |
| 2 | 64 | 1.120 (31.63 mrad) | 1.000 (28.26 mrad) | 28.26 mrad |
| 7 | 8 | 12.86 (268.7 mrad) | 1.000 (28.15 mrad) | 28.15 mrad |
| 7 | 64 | 2.465 (68.06 mrad) | 1.000 (28.15 mrad) | 28.15 mrad |

The remaining sag is the authored spring's own. An arm meets the 2 mrad target
only if its gains or a gravity feedforward ask for it.

It costs about 45 µs per rover and step. In 55 vehicle and joint scenes run with
both sizings, 36 give identical results and the others move by about 1 %; no
scene changes its verdict.

Slider drives hold their exact stroke too: the factor is 1.000 at 8 and at 64
substeps for an offset sprung slider (1.16 with two-body sizing at 8), for a hinge
drive that rides on it (1.10) and for a sprung strut.

A sprung leg and the ground answer to each other, so such a mechanism and its
contacts are solved in turn until a pass changes no velocity by more than 0.1 mm/s,
at most 32 times. In landings at 1.5 to 7.4 m/s on four sprung legs the summed
energy never rises by more than 0.07 J of 18 to 142 kJ. A symmetric landing at
7.4 m/s still drifts sideways by up to 8 mm at 64 substeps, because the contacts are
not solved to rounding.

A rover on sprung struts with its brakes held falls asleep on an 8° slope. Kept awake,
it creeps by at most 1.1 mm in 10 s at 8 substeps.

## Reference method

Exact equations judge the solver where they exist: pendulum, double pendulum,
a seven-link chain, gravity torque.

### Panda cube reference

The [eight MuJoCo runs](panda-mujoco-reference.csv) all lifted the box and
released it onto the floor. All eight open-finger controls failed to lift it.
The table gives ranges across the two armature settings and two control rates.

| Gravity (m/s²) | J2 sag (mrad) | Gripper drop (mm) | Slip (mm) | Placement error (mm) |
|---|---:|---:|---:|---:|
| 9.81 | 40.66 | 43.31 | 2.89–2.92 | 16.38–16.42 |
| 1.62 | 6.58 | 7.16 | 0.22–0.23 | 1.89–1.91 |

Even the lunar runs exceed the proposed 2 mrad sag and 1 mm placement
targets below. Keep the 60 Hz rows for the first matched LunCoSim comparison.
The 500 Hz rows measure sensitivity to target updates in MuJoCo only.
These results describe this uncompensated controller and scene. They do
not isolate solver error or reproduce the external lander experiment.

#### Reproduce

Use the [pinned Menagerie Panda directory](https://github.com/google-deepmind/mujoco_menagerie/tree/fb36886b3023db08c198264e1e9956ab202c3e3b/franka_emika_panda)
(Apache-2.0), including `assets/`. Set `PANDA` to that directory. Run the
[external reference](../../scripts/panda_mujoco_reference.py) from the
repository root in a disposable Python environment. Set `scratch` to a new
output directory. Python reads MuJoCo's native states and contact
constraints, which Rhai cannot observe. No LunCoSim process is used.

```sh
python -m pip install mujoco==3.10.0 numpy==2.5.5
python scripts/panda_mujoco_reference.py "$PANDA" > "$scratch/panda.csv"
```

Recorded on macOS x86_64 with Python 3.12.13. The script checks the three
MJCF files before compiling `mjx_single_cube.xml`. The scene's 96 g box
measures 40 × 40 × 60 mm. Use the compiled MJX values for the arm below.
The standard `panda.xml` uses different gains, damping and limits.

| Joints | Position gain (N·m/rad) | Velocity gain (N·m·s/rad) | Joint damping (N·m·s/rad) | Torque limit (N·m) |
|---|---:|---:|---:|---:|
| 1–2 | 1000 | 20 | 40 | ±100 |
| 3–4 | 750 | 4 | 40 | ±100 |
| 5–7 | 300 | 2 | 2 | ±12 |

Vary armature on J1–J7 together (0.1 or 0 kg·m²). Leave the coupled
finger slides unchanged. Gravity points along −Z. Keep implicitfast,
Newton, 5 iterations and 8 line-search iterations. Replace the scene's
5 ms timestep with 1/1500 s for both rates. Each 60 or 500 Hz command
then spans exactly 25 or 3 integration steps. Drives act every step.

#### Replay contract

Use identical open-loop targets, without IK. For a move of duration T,
interpolate each arm target with `3u² − 2u³` at `u = k / (rate × T)`,
starting at k = 0. Hold until the next sample and set the endpoint at T.
Constant targets need no resampling.

1. **Hold.** Reset to `home`, including its controls. After 2 s measure
   J2 angle minus target and the drop of the gripper site. Compare actuator
   torque to the negative moment of each distal subtree's weight about its
   hinge at that pose. The CSV gives J2 and the maximum absolute difference
   over all seven joints (at most 0.000011 N·m).
2. **Step.** From separate copies of that hold, add 0.05 rad to J4 or J6
   for 2 s. Overshoot is the peak above the final angle as a percentage of
   0.05 rad. Settling starts at the first sample staying within 0.001 rad
   of that final angle through the end, with at least 200 ms in band.
   Record final angle minus target separately so static bias stays visible.
3. **Track.** From the same hold, move to `pickup.ctrl` over 2 s with open
   fingers. Compare each post-step joint angle to the target held over
   that step. Report RMS across all seven joints and steps, plus peak
   absolute joint speed.
4. **Grasp and lift.** Start a separate trial at `pickup`, including the
   box pose. Command the seven recorded `pickup.qpos` angles and zero finger
   opening for 0.5 s. Require both pad contacts. Move J2 by −0.22 rad over
   1 s and hold 0.5 s. Throughout the final 0.25 s require only the two
   pads in active contact with the box and its center at least 50 mm above its
   initial height. Record world position, quaternion (wxyz) and slip
   (box center displacement in the gripper frame since closure).
5. **Place and release.** From the lift move J1 by +0.30 rad, then restore
   J2, taking 1 s each. Check the lift condition after the turn. Hold 0.5 s
   and confirm both pad contacts before opening to 0.04 m for 0.5 s.
   Retract to the turned lift pose in 1 s and wait 1 s. Require floor-only
   contact. Measure 3D center error against the initial box center rotated
   +0.30 rad about world Z at a resting height of 30 mm. Tilt is the angle
   between box +Z and world +Z. Repeat the manipulation with fingers open
   as a negative control.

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
3. **Solver.** Armature is authored from `physxJoint:armature`, and hinge
   and slider drives hold their exact position.
4. **Gate.** Proposed targets at 8 substeps: sag under 2 mrad, gravity torque
   error under 1 %, placement under 1 mm. The baseline comparison confirms or
   revises them.
5. **Articulations, only if the gate is missed.** See below.
6. **Manipulator control.** Damped least-squares inverse kinematics in Modelica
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
