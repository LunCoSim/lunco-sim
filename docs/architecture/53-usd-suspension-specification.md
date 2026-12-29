# 53 — USD Suspension Specification & Alignment

> Status: Active · Audience: contributors on USD loaders, vehicle physics, and rover mobility

This document specifies the canonical USD/Omniverse representation for vehicle wheels and suspensions, and maps them to a unified, non-heuristic Bevy ECS architecture.

---

## 0. Two spring mechanisms — which one to author

The repo has two, and they are not interchangeable. Pick by what the spring carries.

| | **Raycast vehicle suspension** | **Physical prismatic suspension** |
| --- | --- | --- |
| Use for | **raycast wheels** on a reduced vehicle realization | any **physical suspension member** whose load passes through a rigid-body joint: wheels, landing legs, dampers, deployables |
| Authored as | `PhysxVehicleSuspensionAPI` (+ `LunCoSuspensionAPI` for `restLength`), on the wheel prim or on a suspension prim bound from a `PhysxVehicleWheelAttachmentAPI` | `PhysicsPrismaticJoint` with the standard `PhysicsDriveAPI:linear`; the joint owns axis, anchors, limits, and rotational lock, and the drive owns the axial spring-damper |
| Parameters | `physxVehicleSuspension:springStrength` / `:springDamperRate`, `lunco:suspension:restLength`, `physxVehicleSuspension:travelDistance` | standard `drive:linear:physics:{targetPosition,targetVelocity,stiffness,damping,maxForce,type}`; `physics:lowerLimit` / `:upperLimit` own the stroke |
| Ground contact | the tire's **outline**, swept from the attachment along the suspension, finds the ground; no wheel collider carries the load | ordinary rigid-body **contacts** between the foot/pad collider and the ground |
| Who integrates the spring | `lunco-mobility`'s `apply_wheel_suspension`, analytically (§3.3) | Avian's native prismatic joint drive in the existing substep solver |
| Stroke and reaction read from | the `WheelRaycast` / `Suspension` components | the joint's own cosim ports, `displacement` (m, signed) and `force` (N) — `lunco-cosim`'s `JOINT_DISPLACEMENT_PORT` / `JOINT_FORCE_PORT` |

Both are legitimate realizations of the same authored wheel contract; neither is
inferred from names or selected by a Rust special case. A raycast wheel has no
wheel rigid body or authored prismatic joint. Its compliant load and hard-stop
reaction are combined at the wheel contact; an authored joint force port does not
represent that reduced suspension. A physical wheel has a rigid carrier and a
revolute wheel joint, so its load and wheel torque pass through the authored
rigid-body topology.

Sections 1–5 below specify the **raycast** mechanism and its shared authoring
contracts. A physical member is a `PhysicsPrismaticJoint` with the standard
`PhysicsDriveAPI:linear`: `physics:lowerLimit` / `:upperLimit` bound the stroke,
`physics:localRot0/1` carry the authored frame. Each `physics:localPos0/1`
defaults independently to zero in its relationship target's frame; body
placement does not author a joint frame. Author the intended rest anchors
explicitly when the endpoint origins differ. The standard drive
is the sole axial spring-damper and its output-only `force` port is the runtime
load readback. A world endpoint uses a scene-owned static helper seated at the
active physics frame origin; it participates in the same frame and teardown
boundaries as the constrained bodies.
`assets/vessels/landers/descent_lander.usda` uses this boundary.

### Stage units and tire slip

The composed wheel reader converts standard dimensional attributes into SI
before either wheel realization consumes them. Radius, width, suspension travel,
tire longitudinal stiffness, lateral graph plateau and rest load scale with
`metersPerUnit`; wheel inertia, rotational damping and brake torque scale with
its square. Suspension spring strength and damping have no length dimension.
Custom `lunco:suspension:restLength` and `lunco:tire:minValidatedSpeed` explicitly
use SI and are not converted again.

The shared tire-patch law interprets longitudinal stiffness as force per
dimensionless slip, as specified by the
[PhysX tire schema](https://docs.omniverse.nvidia.com/kit/docs/omni_usd_schema_physics/latest/physxschema/class_physx_schema_physx_vehicle_tire_a_p_i.html).
Both realizations normalize `omega * radius - hub_longitudinal_speed` by
`max(abs(hub_longitudinal_speed), abs(omega * radius), vehicle_minimum)`.
The enclosing vehicle context supplies standard `PhysxVehicleAPI`
`physxVehicle:minActiveLongitudinalSlipDenominator` under drive/brake torque and
`physxVehicle:minPassiveLongitudinalSlipDenominator` otherwise, and the slip
angle on rigid supports uses `physxVehicle:minLateralSlipDenominator` as its
floor. Positive authored
speeds convert from stage distance units/s. Their zero/omitted sentinels resolve
to the documented SI defaults 0.1, 4 and 1 m/s; a deprecated
`physxVehicle:minLongitudinalSlipDenominator` opinion is rejected with replacement
guidance. See the [PhysX vehicle schema](https://docs.omniverse.nvidia.com/kit/docs/omni_usd_schema_physics/latest/physxschema/class_physx_schema_physx_vehicle_a_p_i.html).
Initial projection, validation and live ancestor-parameter edits use the same
wheel reader and existing wheel resynchronization owner. Reusable parameter
fragments without an enclosing vehicle use those omitted-input defaults; native
wheel admission still requires a real vehicle mount owner. `minValidatedSpeed`
is the measured speed of the tire's soil side-force curve. Only the soil
contact reads it; it regularizes neither longitudinal slip nor the rigid-support
slip angle. A zero contact-torque bound reduces the axle balance to a
direct linear solve, including subnormal shaft speeds. A loaded axle first
tries the speed predicted from its rest contact torque and checks the actual
contact law at that speed. It bisects the remaining representable speeds when
needed and certifies a finite, scaled torque-balance residual; an interval
narrowing around a discontinuity fails visibly. At adjacent speeds, both
endpoints are evaluated and the admissible one with the smaller residual is
selected. Both wheel realizations use the same contact-specific evaluation
error bound; the residual bound also includes the finite torque resolution of
one speed ULP even when the contact-torque bound is subnormal. The wheel fault
records the mechanical inputs of the rejected step for numerical reproduction.
The solver retains the rounding remainder from the inertial product, drive and
braking until it subtracts the trial contact torque. The convergence tolerance
uses the resulting net balance, so matched drive and traction preserve even
a tiny incoming shaft speed. When forming the inertial torque would lose
subnormal precision, it adds the scaled torque terms before dividing for the
shaft speed. Brake reversals compare
signs without multiplying speeds. A positive stopping
duration below floating-point resolution contributes no representable work and
the remainder is advanced from rest.
Jointed contact patches share the tire's force budget by normal-load fractions.
The existing combined Coulomb cone bounds the longitudinal and lateral result.
Contact load is valid when finite and positive; spin, traction and parking use
the same predicate without an absolute force cutoff. Shared jointed tire forces
retain the native support body and apply equal and opposite tangential forces
at the same world contact point when that support is dynamic. Static and
kinematic supports exchange momentum with their prescribed external constraint.
The parking force and its anchor follow [`ParkingHold`](../../crates/lunco-mobility/README.md#drivetrain-ownership).
Raycast spring, tire and parking forces use the same support-body resolution
as the native travel stop: a child collider resolves through `ColliderOf`, and
a standalone collider uses its native body. Damping and tire slip are measured
from carrier point velocity minus support point velocity at the shared world
contact point. A common translation of both bodies creates no slip or damping.
Each force has an equal and opposite contribution on an admitted dynamic
support; static and kinematic supports retain prescribed motion. A retired
support supplies no contact force. Scoped object pause and a disabled carrier
stop raycast axle integration and preserve angle, speed and published shaft/heat
samples. Unrelated live objects do not release that scoped mechanical boundary.

Both wheel realizations stage their ordered native force batches before
application. The physics-owned `prepare_force_batch` validates mass/inertia
scaling, point moments and accumulated native increments for every receiver.
Only an admitted complete batch reaches `apply_force_batch`; failure raises a
structured wheel-force error and physics hold. Reusable owner scratch retains
capacity without retaining permission for a later write.

`simulation_core_fifth_tires.rhai` observes combined dynamic-deck momentum,
co-moving support slip/spin, and a stationary-support drive control through
the public physics/port surface. Its driver authors temporary native initial
velocity and topology through typed `ApplyUsdOps` without saving the source.

Run `scripts/api/test_simulation_core_third_pass.py --case physics --case mounts
--case slip-invalid --case mount-invalid --case torque-z --case allocator` with `LUNCOSIM_BIN` set
to the built production binary. The authored gates cover centimetre coefficients,
world/descendant frames, live relative mounts and generated solver replacement.
Negative wheel/mount cases require both a physics hold and a detailed Error event
through the same telemetry surface used by Recent Events.

### 0.3 Schema reuse decision

The standard schemas were checked before retaining the narrow raycast-only
extensions. The ownership boundary is:

| Physical fact | Existing owner | LunCo addition |
| --- | --- | --- |
| Rigid-body topology, prismatic axis, frames, limits | `PhysicsPrismaticJoint` / `PhysicsLimitAPI` | none |
| Rest target, stiffness, damping, and maximum force | `PhysicsDriveAPI:linear` | none; do not duplicate these under `lunco:*` |
| Contact friction and restitution | `PhysicsMaterialAPI` | none |
| Raycast-wheel spring, damper, and travel | `PhysxVehicleSuspensionAPI` | `LunCoSuspensionAPI` only supplies the missing raycast `restLength` |
| Elastic/damped axial response on a rigid-body joint | `PhysicsDriveAPI:linear` | none |

`PhysicsLimitAPI` constrains travel but does not define a material reaction;
`PhysicsDriveAPI:linear` supplies that reaction for a physical prismatic member.
`PhysxVehicleSuspensionAPI` belongs to the PhysX wheel/raycast attachment model
and is not a substitute for a physical prismatic landing member. The lander
contract does not require permanent plastic crush, so the standard schemas cover
the complete authored mechanism without a LunCo-specific prismatic API.

### 0.1 A prismatic strut is only as good as its foot

The two mechanisms fail differently, and this is the difference that matters.

A raycast wheel's spring is fed by a **query**, so it is immune to what the rest of
the vehicle touches: nothing else can intercept the load. A prismatic strut is
fed by **ordinary contacts**, so it competes with every other collider on the leg.
Give the leg a second way to reach the ground and that path takes the load, because
it is rigid and the spring is not — and it latches on the first frame it grazes.

Consequences that are properties of the mechanism, not of any one asset:

- **The foot must be the leg's only ground contact, by a margin no small rotation
  can close.** A raked box strut's bottom corner hangs `half_thickness · sin(rake)`
  below its tip, so a foot centred on that tip clears it by almost nothing. Size
  the foot to hang below the strut, not to straddle it.
- **Half-measures invert.** Deepening a foot that stays centred on the tip makes it
  worse: reaching the ground then demands a larger leg rotation, which brings the
  strut down faster than the foot drops.
- **A prismatic carries moment**, so a leg denied its axial DOF absorbs the landing
  by bending its angular lock instead. The vehicle ends up level, at a plausible
  height, at rest — and the spring reads nothing.

### 0.2 Author the leg as a frame

A strut's clearance is a relationship between two parts, so author it as one. Make
the leg body an `Xform` **frame** — origin at its chassis anchor, local −Y down the
leg — and put the strut mesh and the foot inside it as children, placed by how far
down the leg they sit. "The foot is below the strut's tip" is then a fact a reader
can see and a linter can compute. Placed in vehicle coordinates instead, the same
geometry is written twice in two frames, and the copies drift silently.

Two things this depends on:

- **The body cannot also be the mesh.** A prim that is both carries the shaping
  transform, and every child inherits it. Splitting the geometry into a child frees
  the frame — which is what makes the foot placeable in it at all.
- **Author dimensions, not scale.** `UsdGeomCube` has only a uniform `size`, so a
  real box needs a non-uniform `xformOp:scale` that then belongs to the prim rather
  than the shape. `Cylinder`/`Capsule` carry `radius`/`height` directly. This is not
  only tidiness: a box has corners, and a raked box's corner hangs
  `half_thickness · sin(rake)` below its tip — which is the part that reaches the
  ground first. Re-authoring one lander's struts as cylinders took its legs from
  0.07 m of travel under 170 N to 0.22 m under 900 N, the load they were sized for,
  and settled footpads that had been hunting a 5–24° band indefinitely.

Ownership then follows the hierarchy, stopping at every body boundary in both
directions: a nested body's collider is that body's, never the parent's compound,
and a nested body is attached by a **joint** or it falls off.

The observable contract, and what `landing_legs_test` asserts: struts **compress**
— negative `displacement`, since the axis points chassis→foot — by a comparable
amount on every leg, and the welded pads remain part of the leg body rather than
introducing an unconstrained rotational state.
Height and tilt distinguish nothing: a gear that absorbed a landing and one that
bent under it both sit level at a plausible height.

Sharing is judged on **stroke**, not on the `force` port. The load a spring carries
is `k·x`; the port reports the whole drive law `k·x + c·v`, and with a stiff damper
a few tenths of a m/s of contact jitter swamps the carried load. Stroke is the
state, and a dead strut still reads ~0.

The joint's angular-lock residual — `joint_lock_error_deg` in the rhai prelude,
computed from the two bodies' orientations independently so it cannot share a bug
with the port it checks — is worth **logging** but not asserting: an XPBD joint is
elastic, so the bend tracks load. A bypassed leg bends ~2° carrying nothing and a
healthy one bends ~2° carrying 900 N. The signal is the conjunction, bending while
the spring reads nothing, and stroke already carries that half.

---

## 1. The Omniverse/PhysX Vehicle Schema Specification

In the NVIDIA Omniverse / PhysX 5 Vehicle SDK, a wheel assembly is represented by three core API schemas:
1. **`PhysxVehicleWheelAttachmentAPI`**: Serves as the primary connector and attachment point of the wheel/suspension assembly to the parent chassis.
2. **`PhysxVehicleWheelAPI`**: Defines wheel physical dimensions and dynamics (radius, width, mass, moment of inertia, damping rate).
3. **`PhysxVehicleSuspensionAPI`**: Defines suspension compliance (`springStrength`, `springDamperRate`, `travelDistance`, `sprungMass`). Note: there is **no `restLength`** on this API — PhysX models travel as `travelDistance` + `sprungMass`. LunCo's raycast model needs a rest length, so it is authored as a LunCo extension (`lunco:suspension:restLength`).

### LunCo extension APIs
The concepts the vehicle schemas do not model live in `luncoSchema`
(`crates/lunco-usd-authoring/schema/schema.usda`), each as an applied API on its owning
prim:

| API | Property | Applied to | Why it is not PhysX |
| --- | --- | --- | --- |
| `LunCoSuspensionAPI` | `float lunco:suspension:restLength` | suspension prim, beside `PhysxVehicleSuspensionAPI` | PhysX has no `restLength` (`travelDistance` + `sprungMass` instead) |
| `LunCoSuspensionVisualAPI` | `uniform token lunco:suspensionVisual:role` | a strut's moving visual parts | the PhysX vehicle schema is physics-only |
| `LunCoMassContributionAPI` | standard `PhysicsMassAPI` values | a physical child represented as a reduced-realization contribution | standard USD does not declare how a realization folds a child mass into a reduced body |

`restLength` is `float` to match the `physxVehicleSuspension:*` attrs it sits beside — and the `travelDistance` it stands in for.

### Canonical Relationship Model
The specification decouples these schemas to allow physical and compliance properties to be shared or configured independently. Rather than relying on scene-graph hierarchy or naming conventions (heuristics), they are bound explicitly via **USD Relationships** (`rel`) defined on the attachment prim:

```usd
def Xform "WheelAttachment_FL" (
    prepend apiSchemas = ["PhysxVehicleWheelAttachmentAPI"]
)
{
    # Explicit USD Relationships linking to property prims
    rel physxVehicleWheelAttachment:wheel = </Rover/Wheel_FL>
    rel physxVehicleWheelAttachment:suspension = </Rover/Suspension_FL>
    
    # Attachment geometry relative to the chassis. `point3f` — NOT `double3`: the
    # frame attrs are the ones assets most often author at the wrong precision, so
    # `native_definitions_supply_units_and_project_inspector_hints` pins them.
    point3f physxVehicleWheelAttachment:suspensionFramePosition = (-1.0, -0.15, -1.225)
}
```

---

## 2. Our Current Rovers Analysis

Our rover assets use the compact composition supported by the standard schemas: the
wheel prim carries `PhysxVehicleWheelAttachmentAPI`, `PhysxVehicleWheelAPI`, and
`PhysxVehicleSuspensionAPI` through the component references. The attachment index
and each causal drive/steer connection are authored on the wheel prim:

```usd
# From ackermann_rover.usda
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

When wheel and suspension properties are composed onto the same prim, the standard
attachment schema permits the direct self-composition. A separate attachment prim
may instead author the standard `wheel` and `suspension` relationships; neither
case requires a LunCo-specific index or a Rust-side topology guess.

**The APIs are owned at the topology boundary.** `wheel.usda`'s raycast `Wheel` applies `LunCoWheelAPI`; a physical wheel variant additionally authors `PhysicsRigidBodyAPI` and `PhysicsCollisionAPI` on its explicit collision geometry. Each `suspensions/*.usda`'s `Suspension` applies `PhysxVehicleSuspensionAPI` + `LunCoSuspensionAPI`, and each vehicle wheel instance applies `PhysxVehicleWheelAttachmentAPI` + `PhysxVehicleWheelAPI` because it owns the selected wheel, suspension, tire, and attachment index. Motor, gearbox, and shaft equations are authored Modelica components in one containing `CollectionAPI:components` electrical/mechanical network; the wheel consumes only the solved shaft boundary. `apiSchemas` composes across reference arcs, while the vehicle owns the standard attachment contract. A rover authors values and connections, never a private index or fallback rule.

---

## 3. Bevy ECS Integration Architecture

To support both the nested Omniverse relationship model and our flat rover composition without duplicating data, the mapping pipeline aligns as follows:

```
[ USD Layer ]                                   [ Bevy ECS Layer ]
WheelAttachment (PhysxVehicleWheelAttachmentAPI) ───► Wheel Entity
     ├── rel:wheel ─────────────────────────────► WheelRaycast component
     └── rel:suspension ────────────────────────► Suspension component
```

### 3.1. Unified Components (Single Source of Truth)
We remove duplicate suspension fields (`rest_length`, `spring_k`, `damping_c`) from `WheelRaycast` and rely entirely on the unified `Suspension` component (`crates/lunco-mobility/src/lib.rs`):

```rust
// Unified Suspension component for both joint-based and raycast wheels
#[derive(Component, Debug, Clone, Reflect)]
pub struct Suspension {
    pub rest_length: f64,
    pub travel_distance: f64,
    pub spring_k: f64,
    pub damping_c: f64,
    pub local_axis: DVec3,
}
```

### 3.2. USD Loading Resolution (`lunco-usd-sim`)

**Detection is by applied schema, never by attribute presence.** A prim is a
wheel because it applies `PhysxVehicleWheelAPI` (`reader.has_api_schema`), and
the vehicle context is identified by `PhysxVehicleContextAPI`; a prim is a
strut visual because it applies `LunCoSuspensionVisualAPI`. Applying the API is
the claim; the attributes are its parameters. Sniffing for an attribute instead
conflates "declares itself a wheel" with "happens to carry a wheel-ish attr",
and silently makes the schema optional.

The loader then resolves a wheel's suspension via `resolve_suspension_params`, a two-step path:
1. **Canonical (Relationship-based):** Pass 1 (`collect_joint_scan_read`) records every `PhysxVehicleWheelAttachmentAPI` prim's `physxVehicleWheelAttachment:wheel` → `:suspension` binding into a `wheel_attachment_targets` map, keyed by `(stage, wheel path)` — a prim path is unique only within its stage, so the same rover loaded twice repeats `/Rover/Wheel_FL`. When the wheel prim is processed in Pass 2, the resolver follows that binding and reads the suspension attrs off the referenced suspension prim.
2. **Direct self-composition:** If no attachment targets this wheel, the attrs are read directly off the wheel prim. This is LunCo's compact composition, where the wheel references the suspension file directly and the attrs compose onto the wheel prim itself. Both forms are explicit USD topology; the runtime does not select a compatibility path.
3. **Strict validation (§4):** If neither path yields all required parameters, the resolver returns `None` and the raycast-wheel branch refuses to spawn (no silent defaults).

The same rule applies to standard `Physics*Joint` projection: a prim that
declares a joint but has malformed or unresolved body/frame/drive authoring is
reported as `usd-physics-joint-invalid` and raises the shared physics safety
hold. It is not silently omitted and therefore cannot become an unconstrained
mechanism.

**Attribute names read:** `physxVehicleSuspension:springStrength`, `physxVehicleSuspension:springDamperRate` (NVIDIA canonical), `physxVehicleSuspension:travelDistance`, and `lunco:suspension:restLength` (LunCo extension — PhysX has no equivalent). The canonical names are defined in the reconstructed `crates/lunco-usd-authoring/schema/core/physxSchema.usda` and pinned by the `native_definitions_supply_units_and_project_inspector_hints` drift test.

### 3.2.1. Generic support and activation transaction

A raycast wheel has support geometry but no Avian collider. The mobility producer
publishes the authored probe footprint as `lunco_physics::PhysicsSupportFootprint`;
terrain consumes that shared contract and does not inspect wheel or drivetrain
components. `WheelBodyMount` resolves its carrier by stage, composed prim path,
and instance-root identity, excluding `UsdPreviewOnly` descendants; an ambiguous
owner is refused instead of selecting whichever same-path entity ECS returned
first. This keeps a document preview from detaching a live wheel's ray and force
from its chassis. The contract is ordered by the shared `PhysicsSupportSet`: `Publish`
creates the footprint, `Apply` flushes its deferred ECS insertion, and `Consume`
performs support-cache projection and one-time initial placement. This is a runtime
transaction, not a per-frame reseat or an overturn recovery mechanism.

The mobility publisher rebuilds the whole vehicle footprint when a raycast wheel
is projected or its authored wheel parameters are resynchronized. It consumes a
`RaycastSupportGeometryDirty` source marker only after resolving the owning
`MobilityRoot`, so later wheel projections replace an earlier partial footprint.
When projection switches a wheel to the collider-backed realization, the same
invalidation removes the obsolete raycast footprint; terrain then uses the
collider AABBs. Geometry contacts are sorted by their body-local values before
publication, so support consumers see a stable sequence independent of ECS
query iteration order. Partial object/reference reload is not supported; a full
scene transition tears down the source and its footprint together.

The physical wheel is the opposite realization: its wheel prim must author both
`PhysicsRigidBodyAPI` and `PhysicsCollisionAPI` on explicit USD collision geometry.
The USD-to-Avian projection lowers that authored geometry into the backend collider;
it never constructs a cylinder from `physxVehicleWheel:radius` or `:width`. A missing,
disabled, malformed, or unsupported collision description is a terminal authored-state
error for that wheel. The wheel's standard `physxVehicleWheel:mass` and `:moi` remain
independent dynamics properties, so changing the collision shape cannot silently
change the authored body mass or inertia.

Ordinary rigid bodies use their Avian collider bounds directly. Both paths use the
live spatial support surface for placement: a DEM uses the resident collider ring,
while a flat authored scene uses its static/kinematic colliders and the local
gravity axis. Missing support is consumed as an unsupported physical state; it is
never converted into a permanent activation hold or a guessed world-up placement.

### 3.3. Physics & Visual Updates (`lunco-mobility`)
* **`apply_wheel_suspension`:** Uses the composed `WheelBodyMount`, swept ground contact and shared read-only force state to solve Hooke's spring-damper equations from contact-relative motion. The ground reaction and its dynamic-support opposite act at the same contact point, retaining the physical lever arm and load-transfer moment.

`sweep_wheel_ground_contacts` moves the outline of the tire, its radius and full
width, along the suspension and reports the first surface it touches as the
wheel's one hit. The distance runs to the tire's lowest point, and
`WheelRaycast::contact_point` gives the touched point, which lies ahead of or
behind the hub on an edge. A step or a gap is therefore crossed over the arc of
the tire. A surface touched above the hub is a wall and gives no support.

The reduced wheel cast follows the solved hub frame, including the mounted
strut orientation and current steering heading. Its local origin is the
strut-top offset and its direction is local `-Y`; Avian transforms both by
the authoritative hub rotation. The suspension force lever and wheel
compression presentation use that same line. A tilted chassis must not cast
vertically in world space while displaying travel along its mounted strut:
those two lines can strike different sides of a narrow ramp track.
* **`wheel_axle::pose_wheel_parts`:** Poses the children of a raycast wheel from its published `PhysicsWheelAxle`, in the simulation and in the window. A child is part of the hub: it rolls about the axle and rises with the travel, as it would on a physical wheel's body. `LunCoSuspensionVisualAPI` excepts strut parts: a `piston` rises and does not roll, a `spring` spans the hub and the strut top, and a `casing` stays on the mount. `lunco_usd_sim::wheel_parts` reads the role. The editor scene test `wheel_parts` checks the built-in rovers.

The authored `physxVehicleSuspension:travelDistance` bounds compression from the
uncompressed hub. It must be finite, nonnegative and no greater than `restLength`.
`raycast_travel` installs a unilateral stop through Avian's joint graph and
`ContactNormalPart` solver. It joins the carrier to the actual ray-hit support
body, using contact-normal effective mass and inertia. Speculative normal
impulses, the shared contact softness, substep warm starting and unbiased
velocity relaxation enforce the limit. Penetration is not projected into a
body displacement and then converted into separating velocity: that would
turn a late ray contact into an energy-producing rebound. There is
no wheel collider or extra wheel mass. The stop reaction participates in the tire
load budget, and losing contact retires its cached constraint and reaction.
These transient support edges are excluded from the wheel's own assembly filter.

Wheel rays extend beyond rest length by the hub's swept distance over one master
step, including carrier angular velocity and constant linear acceleration. This
admits the speculative stop before a fast landing crosses the travel limit.
The stop preserves the signed free-travel gap; spring load and physical contact
still require a hit within rest length. A distant speculative hit is not a
compressed spring or a tire contact.

The [impact-energy review](../reviews/raycast-stop-energy-2026-10-25.md)
records the shared ownership and regressions across vehicle masses, off-centre
contacts and static/dynamic/kinematic supports. A moving support may supply real
work; energy checks use its translating frame, and dynamic pairs preserve total
momentum. These invariants belong in the shared mobility tests, independently of
any Twin's jump controls.

Hub presentation reads the fresh completed-pose raycast after physics. Compression
is displayed as solved; a visual clamp must never conceal travel failure. Physics
admission at zero elapsed time does not publish a force sample.

### 3.4. Live Tuning & Property Updates (`lunco-scene-commands`)
* The `SetObjectProperty` live mutation system queries the `Suspension` component directly when setting suspension properties (`spring_k`, `damping_c`, `rest_length`).
* This enables live CLI suspension tuning to work uniformly across both **joint-based** and **raycast** vehicles.

### 3.5. Physical prismatic drive projection (`lunco-usd-avian` + `lunco-cosim`)

A physical member is projected from the standard `PhysicsPrismaticJoint` and
`PhysicsDriveAPI:linear` schemas. The drive's target, type, stiffness, damping,
and force capacity are read once through the composed `StageView` and lowered to
Avian's native implicit spring-damper motor. The native prismatic joint remains
responsible for anchors, alignment, rotation lock, limits, and the drive
reaction. Native fixed, prismatic and revolute hard degrees of freedom also project the
relative velocity through their constrained effective mass. Contact relaxation
and these projections alternate sixteen times per substep, leaving the joint
velocity consistent with its pose and transmitting the load to contact friction.
The coupled loop runs only for awake dynamic joint endpoints and relaxes only
contacts in their native islands. Unrelated islands keep their ordinary solver
passes. Its matrix
factorization is reused while the Jacobian and inertia are unchanged; preparation
invalidates it before a new physics frame. The solver owns this numerical loop,
not vehicle policy or an application pose correction.

The default eight substeps remain unchanged. Native joint frames, mass, inertia,
compliance and limits use the active BigSpace physics frame, never render
`GlobalTransform`. `StageView` remains the sole composed-USD reader upstream.

---

## 4. Strict Validation: Handling Missing Suspension (No Fallbacks)

Silently inserting default values for missing suspension schemas is forbidden because it hides configuration bugs (e.g. an artist forgetting to add a suspension reference). We enforce a strict, fallback-free validation contract:

### 4.1. Compliant Raycast Wheels (Requires Suspension)
A raycast wheel uses an analytical spring-damper model:

$$F = k \cdot (\text{rest\_length} - \text{distance}) + c \cdot v$$

It **cannot function** without suspension compliance parameters ($k, c, \text{rest\_length}$). 
* If a wheel prim is parsed for raycasting (`PhysxVehicleWheelAPI`) but lacks a resolved `PhysxVehicleSuspensionAPI` (neither on the prim nor referenced via relationships), the loader **fails validation loudly**.
* It logs a compilation error and **refuses to map or spawn the wheel** in the simulation, exposing the asset composition bug immediately.

### 4.2. Zero-travel and physical wheel topology
A wheel with no travel is still authored explicitly — "no suspension" is never
spelled as "omit the schema", which §4.1 rejects. Two authored realizations are
valid:
* **Raycast, zero travel** — reference `components/mobility/suspensions/rigid.usda`, which applies `PhysxVehicleSuspensionAPI` + `LunCoSuspensionAPI` with `restLength = 0` and a stiff, damped spring. The wheel remains on the raycast path. Its strut top is the tire's contact patch, so the support ray starts at the hub, which keeps the ground in view while the tire is loaded. Contact distances are still measured from the strut top: a loaded rigid wheel reports a small negative distance, and the travel stop carries most of its load.
* **Physical wheel** — author a rigid suspension carrier with `PhysicsRigidBodyAPI`, connect the chassis to that carrier with a `PhysicsPrismaticJoint`, and connect the wheel body to the carrier with a `PhysicsRevoluteJoint`. The carrier may carry `PhysicsDriveAPI:linear`; zero travel is expressed by the prismatic limits, not by bypassing the carrier or attaching the wheel directly to the chassis.

The reusable `physical_drivetrain.usda` is this second form. The rover owns the
carrier placement; the shared drivetrain owns the joint graph; and the reduced
raycast realization folds the carrier's explicitly applied
`LunCoMassContributionAPI` into its resolved rigid-body owner. Reduced children
require explicit mass, principal inertia and centre of mass; their principal
frame and body-local rotation remain part of the physical tensor. The shared
carrier authors its origin COM explicitly. Full tensor reduction, native
validation and the supported stage mass units follow the canonical
[physical mass contract](41-axes-and-units.md#physical-mounts-and-reduced-mass).
In-place wheel parameter edits invalidate the admitted source contribution;
carrier mass and tensor are recomputed from an independent baseline.

---

## 5. Suspension Compliance (`PhysxVehicleSuspensionComplianceAPI`) — PLANNED

> **Status: Not yet implemented in the loader or mobility systems.** The schema
> is registered in `core/physxSchema.usda` (with canonical attr types pinned by
> the drift test), and this section specifies the intended ECS mapping. It is
> visual-only for now — see the PhysX caveat below.

High-fidelity vehicle modeling requires simulating how wheel alignment changes dynamically as the suspension travels (e.g., changes in camber and toe under load).

NVIDIA PhysX defines this via the **`PhysxVehicleSuspensionComplianceAPI`** applied to the wheel attachment.

### 5.1. Compliance Attributes in the PhysX Spec
Each attribute is a **graph**: an array of up to 3 points, each pairing a normalized jounce with a value. **Jounce convention:** `0` = max droop (fully elongated), `1` = max compression. The jounce sequence must be monotonically increasing; one point = constant; empty = 0.0.
* **`float2[] physxVehicleSuspensionCompliance:wheelCamberAngle`**: `(jounce, camber)` pairs, radians.
* **`float2[] physxVehicleSuspensionCompliance:wheelToeAngle`**: `(jounce, toe)` pairs, radians.
* **`float4[] physxVehicleSuspensionCompliance:suspensionForceAppPoint`**: `(jounce, x, y, z)` offsets.
* **`float4[] physxVehicleSuspensionCompliance:tireForceAppPoint`**: `(jounce, x, y, z)` offsets.

> Note the array element types: `float2[]` / `float4[]`, **not** `float[]` / `float3[]` — the jounce is packed as the first component. This is the single most common reconstruction/authoring mistake.

### 5.2. Compliance Component Definition (Planned)
A 2-point linear subset of the PhysX graph — endpoints only, linearly interpolated. Field names follow the jounce convention (jounce 0 = max droop, jounce 1 = max compression), not "rest" (which is ambiguous):

```rust
/// Tracks dynamic wheel alignment changes under suspension compression.
/// A 2-point linear subset of PhysX's compliance graph.
#[derive(Component, Debug, Clone, Reflect)]
pub struct SuspensionCompliance {
    /// Camber angle at max droop, jounce = 0 (radians).
    pub camber_at_max_droop: f64,
    /// Camber angle at max compression, jounce = 1 (radians).
    pub camber_at_max_compression: f64,
    /// Toe angle at max droop, jounce = 0 (radians).
    pub toe_at_max_droop: f64,
    /// Toe angle at max compression, jounce = 1 (radians).
    pub toe_at_max_compression: f64,
}
```

> **PhysX caveat — visual-only for now.** In PhysX, camber/toe compliance feeds the
> **tire-force computation** (camber thrust, slip projection), not just the visual
> wheel orientation. This LunCo mapping applies it to `pose_wheel_parts`
> only. Wiring compliance into the tire-force model is future work; until then a
> LunCo vehicle with compliance authored will *look* right but its tire forces
> will not reflect the camber/toe change.

### 5.3. Dynamic Alignment Application
In the `pose_wheel_parts` system, when we calculate the suspension compression ratio:

$$\text{ratio} = \frac{\text{rest\_length} - \text{current\_distance}}{\text{rest\_length}}$$

If a `SuspensionCompliance` component is present on the wheel, we interpolate the toe and camber and apply the corresponding rotations to the visual wheel entity:

```rust
// In pose_wheel_parts
if let Some(compliance) = compliance_opt {
    let camber = compliance.camber_at_max_droop
        + (compliance.camber_at_max_compression - compliance.camber_at_max_droop) * ratio;
    let toe = compliance.toe_at_max_droop
        + (compliance.toe_at_max_compression - compliance.toe_at_max_droop) * ratio;

    // Combine camber/toe with rolling spin_angle to form the visual rotation
    let alignment_rot = Quat::from_rotation_y(toe as f32) * Quat::from_rotation_z(camber as f32);
    visual_tf.rotation = wheel_rotation * alignment_rot * Quat::from_rotation_x(wheel.spin_angle as f32);
}
```

This design keeps the compliance properties fully isolated and modular, allowing the loader to attach them only when authored, without adding complexity to the core physics or standard visual updates.

## Rolling curves and wheel-soil contact

A jointed tire evaluates its standard stiffness graph at the whole wheel's normal
load. Each contact receives a share proportional to its normal reaction. Its
tangent basis, slip, force application point and opposite support reaction remain
local. Raycast and jointed wheels use the same force law for axle balance and
applied force.

A tire can author `lunco:tire:soilSideForceCurve` as angle in degrees and
dimensionless side force per unit normal load. A `LunCoSoilAPI` surface supplies
pressure gradient (Pa/m), cohesion (Pa), friction angle (degrees), unit weight
(N/m³) and shear displacement scale (m). Streamed colliders resolve the material
from their terrain owner. Rigid surfaces use the standard tire graph with the
slip angle `atan2(-v_lat, max(|v_long|, |omega*r|, lateral_min))`, where
`lateral_min` is the vehicle's standard `physxVehicle:minLateralSlipDenominator`
(default 1 m/s). The floor keeps a parked or creeping wheel's side force a
bounded damper instead of a sign-switching Coulomb force.

`assets/components/terrain/soils/lunar_regolith.usda` is the shared lunar soil:
the WES rigid-wheel strength calibration (980 kPa/m, 760 Pa, 38.5°, 25 mm) with
Carrier's density profile under lunar gravity. The lunar scene and tutorial
grounds reference it, and the standard regolith tire (with its worn, cleated
and bald variants) authors the measured WES side-force curve with
`minValidatedSpeed = 1.07` m/s. `rover_lateral_grip` checks Ackermann rovers on
that soil: sinkage, rear-axle side slip and yaw rate in a slow full-lock turn,
against a jointed control rover on a rigid slab that must report no sinkage.

The curve describes the measured total lateral force during rolling at
geometric wheel yaw. `LunCo.Mobility.RegolithWheelContact` is the Modelica
owner of the soil constitutive equations. It uses the relative hub velocity
and trial tread velocity. Janosi shear mobilizes on the resultant slip
displacement and acts along the slip-velocity vector, so a spinning wheel that
also slides sideways (a skid-steer pivot) turns its shear toward traction
instead of keeping full side resistance; traction and the tread lateral
contribution share one Coulomb limit. The
portion of the measured lateral resistance above the tread shear limit
remains a passive soil reaction. At low carriage speed, a quasi-steady
shallow-footprint model supplies mobilized shear and passive side pressure.

The native mobility owner prepares the algebraic Modelica kernel once per
app when a calibrated wheel first reaches authored soil. Every trial
evaluation writes all inputs and refreshes the algebraic values from the
prepared model. It does not advance a participant clock or change soil
history. The same evaluator supplies the accepted force and rolling moment.
The latter represents compaction work from the pressure-depth relation
and enters the axle torque residual, the applied wheel/support wrench and
the dissipated work. An authored rigid support uses the standard tire
response without this soil moment.

Normal force remains the native contact constraint. Sinkage is estimated
from wheel load for the force calculation, so this model does not deform
the terrain or represent cumulative rut development.

Sinkage follows Bekker's rigid-wheel result for a linear pressure law with
front-arc contact, W = (2√2/3)·k·b·√r·z^1.5, and the shear and passive
terms use the front-arc length √(2rz). The earlier closed form applied the
peak pressure k·z over the whole chord, which carried three times the load
at a given sinkage, so the same `pressureGradient` now yields about 2.1×
the sinkage and 4.3× the compaction moment b·k·z²/2. Lateral forces above
`minValidatedSpeed` remain set by the measured curve.

`LunCoSoilAPI` may also author `surfaceUnitWeight` and
`densityTransitionDepth`, together. Unit weight then follows Carrier's
hyperbolic profile γ(z) = γd·(z+a)/(z+b), a = b·γs/γd, where γd is
`unitWeight`. Measured lunar regolith fits 1.30 g/cm³ at the surface,
1.92 g/cm³ at depth and b = 0.18 m. The passive side pressure uses the
depth integral of this profile. Authoring only one of the two attributes is
rejected.

`LunCo.Mobility.RegolithFootpadContact` is the matching constitutive law for
a circular landing footpad: linear plate sinkage, capped by the Terzaghi
bearing capacity of a circular footing on the same profile, with a stiff
unloading branch that leaves the imprint. It is a Modelica component only;
a lander must still route its pad penetration and velocity to it and apply
its `normal_force_n` through a compliant pad joint. The calibration
curves and quasi-steady soil parameters bound physical predictive validity.

Jointed wheels publish `WheelForceSample` for the last master step,
including total normal load, applied longitudinal/lateral force, slip,
effective sinkage, drive torque and lateral dissipative power.
