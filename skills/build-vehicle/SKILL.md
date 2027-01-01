---
name: build-vehicle
description: >
  Build or tune a wheeled vehicle for LunCoSim from the shipped mobility parts:
  running gear, wheels, tires, suspension, chassis, drive law, power and thermal
  variants. Use for "make a rover", "add a six-wheel hauler", "give it different
  tires", "switch to the physical drivetrain", "tune the suspension", "the wheel
  refuses to spawn", "the rover tips or does not move". Not for one reusable part
  (author-usd-component), joint and collider rules (author-usd-physics), placing
  a rover in a scene (build-usd-scene), or guidance and autonomy
  (authoring-vessel-controllers).
---

# Build a vehicle

A vehicle is a thin assembly: a `kind = "assembly"` root that references library
parts and authors only its own choices (poses, scale, paint, wiring). Parts own
their defaults. A variant chooses a part; it never restates one.

Read first:

- [Rover assemblies and tuning](../../assets/vessels/rovers/README.md): running
  gear layouts, parameters and current values.
- [Component library](../../assets/components/README.md): parts, reference roots
  and placement.
- [`edit-usd-assembly`](../edit-usd-assembly/SKILL.md): how to make the edits.

| Read | When |
|---|---|
| [Wheels and drivetrain](references/wheels-and-drivetrain.md) | wheel realizations, suspension stops, axle inertia, overload protection, drive laws, live tuning |
| [Power, thermal and mounted parts](references/power-thermal-and-mounts.md) | battery, solar deck, motor and battery temperature, antenna or camera mounts |

## 1. Start from the nearest shipped vehicle

Read its references, variants, a scene that uses it, and its test. Change only
the facts of your vehicle.

| Rover | Drive law | `drivetrain` | `power` | `generation` | `thermal` |
|---|---|---|---|---|---|
| `skid_rover` | skid | **raycast**, physical | **battery**, infinite | **none**, solar | **none**, basic |
| `ackermann_rover` | ackermann | **raycast**, physical | battery, **infinite** | | |
| `six_wheel_rover` | skid | | **battery**, infinite | **none**, solar | **none**, basic |
| `rocker_bogie` | ackermann | | **battery**, infinite | **none**, solar | **none**, basic |
| `six_wheel_independent` | six independent | | | | |

Bold is the default. An empty cell means the vehicle does not have that axis; a
missing axis is a `variantSet` copied from another rover, not a Rust change.
`tire` is an axis of each wheel. `rucheyok/` is a Z-forward example with rigid
mounts.

**Shortest way to a skid rover:** the `vehicle_template` tool takes wheel count (4
or 6), track, wheelbase and mass. Apply `instance_plan`, read `mass_kg` of the live
rover from `QueryPhysicsState`, then apply `fit_plan`. Wheels, tires and drivetrain
keep their sizes.

Before you call something missing:

```text
existing generic mechanism -> compose or configure it
missing vehicle asset       -> author a USD assembly or part
missing equation            -> extend a Modelica package
missing engine behavior     -> prove it with a small fixture first
missing evidence            -> add an authored test
```

A mission-specific vehicle belongs in its Twin and references the shared parts.

## 2. Compose it

```usda
def Xform "MyRover" (
    kind = "assembly"
    prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysxRigidBodyAPI", "PhysicsMassAPI",
        "PhysxVehicleContextAPI", "LunCoCatalogAPI", "CollectionAPI:components", "PhysxVehicleAPI"]
    prepend references = [
        @lunco://components/mobility/drive_laws/modelica_skid.usda@</DriveLaw>,
        @lunco://components/mobility/running_gear.usda@</FourWheel>]
)
{
    uniform bool lunco:spawnable = true
    uniform token lunco:steeringGeometry = "differential"

    def "Controls" ( prepend references = @lunco://vessels/control_profiles.usda@</RoverControls> ) {}
    def Cube "Chassis" ( prepend references = @lunco://components/mobility/chassis/box_chassis.usda@</Chassis> ) {}

    over "Suspension_FL" { over "Wheel_FL" {
        double inputs:drive.connect = </MyRover/…shaft output…>
    } }
    # … the other stations …
}
```

This shows the shape. Copy the complete wiring (motors, gearboxes, shafts, power
collection) from `skid_rover.usda`.

- The running gear owns stations, wheel indices, suspension and tires. The vehicle
  connects each wheel's `inputs:drive`, and `inputs:heading` where it steers.
  There is no default port by wheel index: an unconnected wheel is not driven.
- `PhysxVehicleContextAPI` on the root makes it a vehicle with a command surface.
- The root's mass, centre and inertia come from its parts when it authors none.
  See [Mass](../author-usd-physics/SKILL.md#6-a-part-is-not-a-body).
- Skid, Ackermann and independent steering are Modelica programs that publish named
  outputs. They are not Rust types.
- Program ports are `double`, and both ends of a connection must agree
  (`connection-source-type-mismatch`).
- The root's `inputs:brake` is on above 0.5. Author `1.0` for a vehicle that starts
  parked. When a session gives up control, the
  [release policy](../../docs/architecture/hook-policies.md#control-release) parks
  it.

**Trap: a wheel prim is a `Cylinder` with children.** That is a deliberate
exception, because its collider is read from the wheel itself. Every other part is
an `Xform` with shapes side by side (`shape-under-shape`).

## Wheel physics: one parameter set, two realizations

Raycast and physical wheels read the same attributes through one strict reader and
the same solved motor network. Only the ground contact differs.

- **raycast**: a support query with spring and traction at the hub. It needs a
  suspension, and must have no rigid body or enabled collision.
- **physical**: a rigid wheel on a `PhysicsRevoluteJoint` that targets it. **That
  joint is the switch**; the `physical` variant references
  `physical_drivetrain.usda`, which brings the joints.

Both cap at motor no-load axle speed × radius, so the choice changes fidelity and
cost, not top speed.

**A wheel that misses an attribute refuses to spawn**, and the error names every
missing one. Compose `wheel.usda` + a tire + (raycast) a suspension; you lost one of
these three. Never author the missing values on the vehicle.

## 3. Build up in stages

Do not combine stages. A failed rover with new terrain, a new model and a new
scenario has too many suspects. Go back to the last stage that passed.

1. Raycast rover with an authored drive law on `lunar_surface`.
2. Gate: `drivetrain_parity` for shared parameters, and a driving test of your
   vehicle. Composing or standing still is not a pass.
3. Terrain, course and cameras.
4. Its own shape or linkage.
5. Its own drive law; model: `scenes/tests/modelica_drive_law.usda`.
6. Battery, solar, thermal; then autonomy and story.

For coupled subsystems read
[Usable USD system models](../compose-multidomain-twin/references/inspectable-usd-systems.md):
the vehicle's internals should be inspectable, not only drivable.

## 4. Paint it

One attribute, with plain materials and with shaders:

```usda
over "Chassis" { color3f[] primvars:displayColor = [(0.30, 0.72, 0.35)] }
```

`rover_hull.wesl` consumes it through `//!@engine display_color`. Use shader
`inputs:` only for `accent_color`, `panel_scale`, `wear` and the like
([shader rules](../use-asset-library/SKILL.md#add-a-shader-wesl)). Tires author
their look in the tire part: a tire that grips differently should look different.

## 5. Verify

1. **Preflight** runs the same strict wheel reader as the spawner:

   ```bash
   "$LUNCOSIM_BIN" --validate assets/vessels/rovers/my_rover.usda
   ```

2. **Parity**, after any change to wheel, tire, motor, gearbox or suspension
   values. It drives two copies of `skid_rover`, one per realization:

   ```bash
   "$LUNCOSIM_BIN" test --scene scenes/tests/drivetrain_parity.usda
   ```

   The exit code follows the `DRIVETRAIN_PARITY` verdict. It compares speed,
   distance, turn direction and size, speed ripple and chassis bob; the limits are
   in `assets/scenarios/tests/drivetrain_parity.rhai`. Two rovers that stand still
   fail.
3. **Drive your own vehicle** in a scene test: throttle moves it, steering turns it
   the right way, the brake holds it. Cover every variant you ship. See
   [stability and handling](../author-usd-physics/references/wheels-and-contact.md#stability-acceptance).
4. **Look at it** with [`assembly-quality`](../assembly-quality/SKILL.md).

## When it misbehaves

| Symptom | Look at |
|---|---|
| Wheel refused | The named attributes; which of the three arcs is missing |
| Tips at launch | Centre of mass height against grip. Fix mass, not the solver or the tilt limit |
| Body and labels jitter together | A transform error, not physics; inspect composed transforms |
| One wheel's load or spring travel, in a wire or every tick | Its ports `wheel_load` and `suspension_compression`; they cost a fraction of the query below |
| Raycast wheel rests on its own chassis | `wheel_contacts` in `QueryPhysicsState` (`fields: ["wheel_contacts"]` every tick): hit, owner, origin, distance |
| Moves, but slower than expected | On the Moon grip limits speed well below the drivetrain's cap |
| Raw `SetPorts` does nothing | It needs possession |
| Component edit not visible | Document and preview generations. Do not restart or respawn as a refresh |

## Do not

- Copy motor or gearbox values onto a wheel. Tune the motor and gearbox parts.
- Restate part defaults in the assembly.
- Write a wheel hinge outside a drivetrain part. Hinges of an antenna or arm are
  fine: their `body1` is not a wheel.
- Write ECS components for live tuning. The document overwrites them.
