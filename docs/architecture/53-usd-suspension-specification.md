# 53 — USD Suspension Specification & Alignment

> Status: Active · Audience: contributors on USD loading, vehicle physics and rover mobility

How wheels and suspensions are authored and what the simulation does with them. The
authoring procedure is in [`build-vehicle`](../../skills/build-vehicle/SKILL.md);
diagnosis is in
[wheels and contact](../../skills/author-usd-physics/references/wheels-and-contact.md).

## 0. Two spring mechanisms — which one to author

| | Raycast suspension | Physical prismatic suspension |
|---|---|---|
| Use for | wheels of a simplified vehicle | any member whose load goes through a joint: physical wheels, landing legs, dampers |
| Author | `PhysxVehicleSuspensionAPI` with `LunCoSuspensionAPI` | `PhysicsPrismaticJoint` with `PhysicsDriveAPI:linear` |
| Spring | `physxVehicleSuspension:springStrength`, `:springDamperRate`, `lunco:suspension:restLength` | `drive:linear:physics:stiffness`, `:damping`, `:targetPosition`, `:maxForce` |
| Travel | `physxVehicleSuspension:travelDistance` | `physics:lowerLimit`, `physics:upperLimit` |
| Ground | the outline of the tire is swept along the suspension; no collider | the collider of the foot or wheel |
| Read | `WheelRaycast` and `Suspension` | joint ports `displacement` (m) and `force` (N) |

The topology chooses the mechanism, never a name. A physical wheel has a rigid carrier
on a prismatic joint and a revolute wheel joint to that carrier
(`physical_drivetrain.usda`). Omitted `physics:localPos0/1` are zero in the frame of
their target, so author the rest anchors when the origins differ.

Do not copy drive values into `lunco:*` properties. The standard schemas cover the
physical mechanism completely.

### 0.1 A prismatic strut is only as good as its foot

A raycast spring is fed by a query, so nothing can take its load. A prismatic strut is
fed by contacts, and any other collider of the leg that touches the ground takes the
load, because it is rigid and the spring is not.

- **The foot must be the only ground contact, with a clear margin.** The bottom corner
  of a tilted box strut hangs `half_thickness · sin(rake)` below its tip. Hang the foot
  below the strut; do not centre it on the tip. Making a centred foot deeper makes it
  worse.
- **A leg that cannot slide bends instead.** The vehicle then stands level and at rest
  while the spring carries nothing.

### 0.2 Author the leg as a frame

Make the leg body an `Xform` with its origin at the chassis anchor and −Y along the leg.
Put strut mesh and foot below it as children.

- A body that is also the mesh passes its scale to every child, so keep them apart.
- Use `Cylinder` or `Capsule` with real dimensions rather than a scaled `Cube`. Boxes
  have corners that touch the ground first.
- A nested body needs a joint, or it falls off.

Test that every leg compresses by a similar stroke (`displacement` is negative in
compression). Height and tilt prove nothing. Compare strokes, not `force`: the damper
part of the force hides the carried load.

### Stage units and tire slip

Radius, width, travel, tire stiffness and rest load scale with `metersPerUnit`; wheel
inertia, rotational damping and brake torque scale with its square. Spring strength and
damping have no length. `lunco:suspension:restLength` and `lunco:tire:minValidatedSpeed`
are SI and are not converted.

Longitudinal stiffness is force per unit of slip, as in the
[PhysX tire schema](https://docs.omniverse.nvidia.com/kit/docs/omni_usd_schema_physics/latest/physxschema/class_physx_schema_physx_vehicle_tire_a_p_i.html).
Slip is `(omega * radius - hub_speed) / max(|hub_speed|, |omega * radius|, minimum)`.
The vehicle's `PhysxVehicleAPI` gives the minimum speeds:

| Property | Default |
|---|---|
| `physxVehicle:minActiveLongitudinalSlipDenominator` (drive or brake torque) | 0.1 m/s |
| `physxVehicle:minPassiveLongitudinalSlipDenominator` | 4 m/s |
| `physxVehicle:minLateralSlipDenominator` (rigid support) | 1 m/s |

The deprecated `physxVehicle:minLongitudinalSlipDenominator` is rejected.

Traction and side force share one Coulomb limit. Slip and damping use the speed relative
to the support, and a dynamic support gets the opposite force. A parked wheel is held by
[`ParkingHold`](../../crates/lunco-mobility/README.md#drivetrain-ownership). Any finite,
positive contact load counts, however small. Gate: `simulation_core_fifth_tires`.

## 1. Schemas

| Schema | Holds |
|---|---|
| `PhysxVehicleContextAPI` | the vehicle |
| `PhysxVehicleWheelAttachmentAPI` | index, and relationships to wheel, suspension and tire |
| `PhysxVehicleWheelAPI` | radius, width, mass, inertia, damping, brake torque |
| `PhysxVehicleSuspensionAPI` | spring, damper, travel |
| `LunCoSuspensionAPI` | `restLength`, which PhysX does not have |
| `LunCoSuspensionVisualAPI` | role of a strut's visual part |
| `LunCoMassContributionAPI` | how a child's mass joins a simplified body |

An applied schema declares a wheel. The loader never infers one from an attribute.

LunCoSim rovers compose wheel and suspension onto one prim:

```usda
def Cylinder "Wheel_FL" (
    prepend references = [
        @../../components/mobility/wheel.usda@</Wheel>,
        @../../components/mobility/suspensions/standard.usda@</Suspension>,
    ]
)
{
    int physxVehicleWheelAttachment:index = 0
    float physxVehicleWheel:radius = 0.4
    double inputs:drive.connect = </Rover.outputs:drive_left>
}
```

A separate attachment prim with `rel physxVehicleWheelAttachment:wheel` and
`:suspension` also works, and is checked first. `suspensionFramePosition` is `point3f`,
not `double3`.

## 2. Validation

- A raycast wheel without complete suspension values is refused with an error. Nothing
  is filled in.
- For no travel, reference `components/mobility/suspensions/rigid.usda`; do not omit the
  schema. A loaded rigid wheel then reports a small negative distance.
- A physical wheel needs `PhysicsRigidBodyAPI` and explicit collision geometry. Its
  collider is never built from `physxVehicleWheel:radius`. Express zero travel with the
  joint limits, and keep the carrier.
- A malformed joint reports `usd-physics-joint-invalid` and holds physics.
- `travelDistance` must be between zero and `restLength`.
- A child that joins a simplified body needs explicit mass, inertia and centre of mass
  ([mass contract](41-axes-and-units.md#physical-mounts-and-reduced-mass)).

## 3. Raycast wheel behaviour

- The sweep uses radius and full width of the tire, so a step or gap is crossed along
  its arc. A surface touched above the hub is a wall and gives no support. The sweep
  follows the mounted strut, not world vertical.
- Compression is limited by a one-sided stop in the native solver, which acts on the
  real support body. A fast landing is caught in advance. Never correct penetration by
  moving the body: that adds energy.
- `F = k · (restLength − distance) + c · v`, applied at the contact point.
- Children of the wheel turn and rise with the hub. A strut part has a role: `piston`
  rises without turning, `spring` spans hub and strut top, `casing` stays on the mount.
  Gate: `wheel_parts`.
- The drawn compression is the solved one. Do not clamp the picture.
- A raycast wheel reserves its support area for terrain placement
  (`PhysicsSupportFootprint`), because it has no collider.
- `SetObjectProperty` changes `spring_k`, `damping_c` and `rest_length` during a run.

## Rolling curves and wheel-soil contact

A rigid surface uses the tire's standard curve. A surface with `LunCoSoilAPI` uses the
soil law, for raycast and jointed wheels alike.

| Author | On |
|---|---|
| `lunco:tire:soilSideForceCurve` (degrees, side force per unit load), `minValidatedSpeed` | tire |
| pressure gradient (Pa/m), cohesion (Pa), friction angle (°), unit weight (N/m³), shear scale (m) | soil |
| `surfaceUnitWeight` and `densityTransitionDepth`, only together | soil, for density that grows with depth |

`LunCo.Mobility.RegolithWheelContact` (Modelica) owns the equations: Bekker sinkage of a
rigid wheel, Janosi shear along the direction of slip, one Coulomb limit for traction
and side force, and passive soil pressure. Rolling costs the work of compaction.

`assets/components/terrain/soils/lunar_regolith.usda` is the shared lunar soil: 980
kPa/m, 760 Pa, 38.5°, 25 mm, with Carrier's density profile under lunar gravity. The
standard regolith tires carry the measured WES side-force curve, valid above 1.07 m/s.
Gate: `rover_lateral_grip`.

Limits: sinkage is an estimate from the load. It does not deform the terrain or build
ruts, and the calibration bounds what may be predicted.

`LunCo.Mobility.RegolithFootpadContact` is the matching law for a landing foot. It is a
model only: the lander must wire penetration and speed into it and apply
`normal_force_n` through a compliant joint.

Open: `RegolithThermalColumn` and `PlumeSurfaceInteraction` are Modelica models that no
scene uses. A terrain has one soil. Sinkage does not depend on slip.

## Not built: suspension compliance

`PhysxVehicleSuspensionComplianceAPI` (camber and toe against travel) is in the schema
but nothing reads it. Its graphs are `float2[]` and `float4[]` with the travel as first
component: 0 is full droop, 1 is full compression. A future reader must feed camber and
toe into the tire force too, not only into the picture.

## Verification

```bash
python3 scripts/api/test_simulation_core_third_pass.py --case physics --case mounts \
  --case slip-invalid --case mount-invalid --case torque-z --case allocator
```

Set `LUNCOSIM_BIN` to the built binary first. The negative cases must hold physics and
raise an Error event.
