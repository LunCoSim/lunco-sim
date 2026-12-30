# Open: manipulator joint accuracy

LunCoSim has no robot-arm benchmark. An external comparison found soft joints and failed arm placement on an old nightly.
The Avian fork has since been corrected, but the arm tests are not built, so nobody has shown that an arm
works. The MuJoCo reference is recorded below. Work is tracked in Hyperdrive:
[Act on the arm comparison report](https://hyperdrive.lunco.space/r/ad820251-e563-47f8-a5f5-b6db0a6bc16a) (team access).

## What the engine does

- Avian solves bodies in maximal coordinates. `PhysicsArticulationRootAPI` has no effect on the solution
  ([USD domain](../architecture/21-domain-usd.md)).
- The default is 8 solver substeps for each 60 Hz tick. A scene authors 1 to 64 with `lunco:physics:substeps`. Rhai can call
  `set_physics_substeps`.
- The Avian fork solves a mechanism with a hinge or slider position drive as one system: joint rows, drives, armatures, effort
  limits and hard stops together. The fork's own tests give the exact sag of chains of 1, 2 and 7 links at 8 and
  at 64 substeps. What sag is left belongs to the authored spring. Raise the gain or add gravity feedforward.
- `physxJoint:armature` (kg m²) is solved on revolute joints. Gate: `joint_armature`.
- `QueryArticulation` gives the Jacobian, mass matrix and gravity effort. The ports `gravity_torque` and `gravity_force` give
  Modelica the gravity effort. Gate: `articulation_dynamics`.
- `StepSimulation` admits an exact number of fixed cycles, so an outside controller can run in lock-step
  ([time and clock](../architecture/19-unified-time-and-clock.md)).

Traps:

- A chain can fall asleep during a swing. Its angle and torque then stay those of that moment. Switch sleeping off to
  measure (`joint_servo_readout`).
- A symmetric hard landing on sprung legs can still drift sideways by some millimetres, because contacts are not solved to
  rounding.

## MuJoCo reference

The [eight MuJoCo runs](panda-mujoco-reference.csv) all lifted the box and
released it onto the floor. All eight open-finger controls failed to lift it.
The table gives ranges across the two armature settings and two control rates.

| Gravity (m/s²) | J2 sag (mrad) | Gripper drop (mm) | Slip (mm) | Placement error (mm) |
|---|---:|---:|---:|---:|
| 9.81 | 40.66 | 43.31 | 2.89–2.92 | 16.38–16.42 |
| 1.62 | 6.58 | 7.16 | 0.22–0.23 | 1.89–1.91 |

Even the lunar runs exceed the proposed targets below. Keep the 60 Hz rows for the first matched LunCoSim comparison.
The 500 Hz rows measure sensitivity to target updates in MuJoCo only.
These results describe this uncompensated controller and scene. They do
not isolate solver error or reproduce the external lander experiment.

### Reproduce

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

### Replay contract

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

## Next steps

1. **Import.** Convert the MuJoCo scene with
   [`mujoco-usd-converter`](https://github.com/newton-physics/mujoco-usd-converter). It is reported to
   [write no drives](https://github.com/newton-physics/newton/issues/4369); we have not run it. A Rhai tool then authors
   drives, limits, armature, damping, finger coupling and starting pose in an override layer, and reports what it cannot map.
2. **Benchmarks.** Write exact-answer tests (pendulum, double pendulum, seven-link chain, gravity torque) and the five arm tests
   as Rhai scene tests with negative cases. Python makes the MuJoCo reference only.
3. **Gate.** Proposed targets at 8 substeps: sag under 2 mrad, gravity torque error under 1 %, placement under 1 mm. The first
   comparison confirms or changes them.
4. **Control.** Damped least-squares inverse kinematics in Modelica with Rhai sequencing. Rumoca support for the matrix
   functions is not checked. Control faster than the 60 Hz tick needs its own decision.
5. **Articulations, only if the gate is missed.** Keep the USD contract: `PhysicsArticulationRootAPI` declares the tree,
   `lunco-physics` owns admission and rebuild, and the Avian fork solves the tree with contact and friction. Try a direct
   tree solver on the current bodies before reduced coordinates. An earlier dense joint and contact solver failed on cost
   and on friction solved separately, so both are acceptance checks. A second engine with the same contacts is rejected. Some
   rovers already author the schema: requalify them, or author `physxArticulation:articulationEnabled = false`.

Not planned: ROS 2, contact compliance per shape, replacing Avian, peg-in-hole benchmarks.

Delete this file and `panda-mujoco-reference.csv` when the arm tests pass on the production binary.
