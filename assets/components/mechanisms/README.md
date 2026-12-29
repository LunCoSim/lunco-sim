# Mechanisms

Parts that a motor moves. Each is referenced by a vehicle, which sets its size,
load and speed; bodies, joints, motor, brake and load cell come with the part.

| Part | Set in the vehicle | Command |
|---|---|---|
| `cargo_hoist.usda` | `GantryJoint` body0 and anchor; `GantryMotor`, `HoistMotor` | both motors' `command` |
| `sliding_door.usda` | `Joint` body0 and anchor; `Motor`; variant `track`: straight or curved | `Motor.command` |
| `telescopic_mast.usda` | joint anchors and limits; masses of `Stage2` to `Stage5`; `Motor` | `Motor.command` |
| `folding_ramp.usda` | `Hinge` body1 and anchor; `Motor` | `Motor.command` |

Variant `shape = "none"` leaves drawing and contact shapes to the vehicle, which
adds them below the part's bodies with `over`.

The motor is `LunCo.Mechanisms.MotorTravel`. It follows a speed profile, reads
the force or torque that the joint measures, and gives `reached`, `overload` and
`margin`. The margin is that of NASA-STD-5017B, equation 4-1: rated effort over
3 x friction + 1.5 x weight + 1.25 x inertia x acceleration, less 1. When the
measured effort passes `rated` for `trip_s`, the motor stops and the brake, the
drive's `maxForce`, holds. Give `weight`, `friction` and `inertia` of the real
load; the values in the parts are examples and are marked as assumptions there.

Wait for `Motor.reached`, not for a time: a heavier load takes longer. It is 0 until
the motor stands at the end it was commanded to; `home` is 1 back at the start. Each part
has a scene test of its name with a good load and one that is too heavy.
