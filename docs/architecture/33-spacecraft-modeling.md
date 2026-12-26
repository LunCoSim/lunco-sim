# 33 — Modeling Spacecraft (Landers & Rovers) in LunCoSim

> Status: Active · Audience: engineers on vehicle, cosim, and USD-physics subsystems
>
> All Avian joint-building is consolidated in `lunco-usd-avian`. Goals G1–G7
> and G9–G11 are built (G5 on an isolated differential rig); G8
> (determinism/FMI) is partially implemented.

## Goal

1. **Accurate lander** with a Modelica engine model behind the thrust.
2. **Extract rover dynamics from Rust into USD** so vehicle *structure and wiring*
   are authored, not coded — enabling 6-wheel rovers, rocker-bogie suspension,
   etc. without bespoke Rust per vehicle.

This doc establishes the layering, then lists the concrete gaps that block it.

---

## The layering principle

The system already separates concerns well. Make it explicit and finish it:

| Layer | Owns | Lives in |
|---|---|---|
| **Structure + wiring** ("what") | bodies, colliders, mass/inertia, joints, vehicle topology, model bindings, cosim wires | **USD** (authored) |
| **Subsystem dynamics** ("how a part behaves") | engine thrust, propellant, battery, thermal, controllers | **Modelica / rhai** (cosim) |
| **Physics substrate + behavior library** | solver, generic force/joint/port plumbing, *parameterized* primitives (raycast wheel, suspension law, friction circle) | **Rust** (reusable, never bespoke) |

Rule: **Rust ships a library of parameterized physical behaviors; it never hardcodes
a specific vehicle.** A "6-wheel rover" is a USD file, not a Rust struct. This matches
the existing `feedback_no_bespoke_materials_use_shadermaterial` philosophy applied to physics.

---

## What already works (no Rust changes needed)

The earlier assumption "rover is hardcoded in Rust" is **largely false today**:

- **Rover structure is data-driven from USD.** `lunco-usd-sim::process_usd_sim_prims`
  maps NVIDIA PhysX-Vehicle API schemas → ECS. Wheel **count, positions, radii,
  suspension/engine/tire params, drive type (skid vs Ackermann)** all come from USD
  attributes. Two authored examples: `assets/vessels/rovers/{skid,ackermann}_rover.usda`.
- **Joints are USD-authorable.** `lunco-usd-avian` builds Avian `Revolute`,
  `Prismatic`, `Fixed` joints from `Physics*Joint` prims (body refs, axis, anchors, limits).
- **Compound rigid bodies** follow OpenUSD spec: `PhysicsRigidBodyAPI` on parent +
  `PhysicsCollisionAPI` on children → one body, compound collider.
- **Cosim binding is USD-authored.** A program is a prim: `info:sourceAsset =
  @models/Foo.mo@` names the model, and native USD connections
  (`inputs:x.connect = </Body.outputs:y>`) wire its I/O.
  Live example: `assets/vessels/balloons/modelica_balloon.usda`.
- **Force application path exists.** wire → `PendingForces` accumulator →
  `apply_pending_forces` → Avian `Forces`. Gravity applied separately by
  `lunco-environment` (don't double-apply in `.mo`).
- **Engine model exists.** `assets/models/RocketEngine.mo` (throttle→thrust,
  propellant burn). `AnnotatedRocketStage.mo` is a full acausal Tank→Valve→Engine→Airframe.

So both goals are ~70% infrastructure-complete. The work is closing a **small, shared
set of gaps**, most of which serve *both* the lander and the rover.

---

## Gap analysis (prioritized)

### G1 — Body-frame force + torque cosim ports  **[DONE]**
Force ports were **world-space only**. A gimbaled lander thrust, a reaction wheel,
or an RCS thruster all need **body-frame force** and **torque**.
- **Shipped:** `force_local_{x,y,z}` + `torque_{x,y,z}` added to `RIGID_BODY_GROUP`
  (`crates/lunco-cosim/src/avian.rs`). `PendingForces` extended with `f_local` +
  `torque`; `apply_pending_forces` applies via avian `apply_local_force` /
  `apply_torque` (avian does the attitude rotation — no manual quat math).
  `propagate.rs` unchanged. Compiles clean.
- Unlocks gimbaled thrust, thrusters, reaction wheels, any body-frame actuation.
- **Verification:** `Lander.mo` + `lander_ops.usda` exercise body-frame thrust.
  Use the production `luncosim --no-ui --api <free-port>` for headless diagnostics
  and `luncosim test` for authored verdicts.

### G1b — Attitude + body-rate output ports  **[DONE]**
The rigid-body port group exposed only the *translational* half of state
(`position_*`, `velocity_*`). A spacecraft controller is blind without orientation.
- **Shipped:** `quat_w/x/y/z` (canonical attitude), `yaw`/`pitch`/`roll` (euler
  convenience, `YXZ` = yaw-pitch-roll for a Y-up world), and `angvel_x/y/z` (body
  rates) added to `RIGID_BODY_GROUP` as read-only outputs from Avian `Rotation` /
  `AngularVelocity`. Pairs with the `torque_*` inputs to close an attitude loop —
  read attitude+rates → compute corrective torque → write `torque_*`. Compiles clean.

### G2b/G3 — Live mass-properties ports (mass + inertia + COM)  **[DONE]**
The triple moves together (propellant burn lightens mass, shifts COM, shrinks
inertia), so they're exposed as one read+write set on `RIGID_BODY_GROUP`: `mass`,
`inertia_xx/yy/zz`, `com_x/y/z` — reachable by wires, API, rhai, python, inspector
through the unified **`PortRegistry`** (see doc below / `project_port_registry_substrate`).

Reads return the effective native `Computed*` value. The co-simulation mass
property owner validates a complete candidate before writing `ComputedMass`,
`ComputedAngularInertia` or `ComputedCenterOfMass`. It removes the corresponding
authored override and installs `NoAuto*` ownership so collider preparation cannot
clobber a live input. Scalar inertia inputs are body-local tensor diagonal
entries; the shared f64 tensor reader preserves the other admitted entries.
The checked native conversion validates finite values and inverse ranges.

Generated force allocation uses this same live COM. All members of an
`actuator-wrench` collection must belong to one rigid body. Rust supplies the
origin-based body-local geometry and exact native COM source properties; the
`synth.actuator-wrench` Rhai policy chooses its wrapper input names and returns
typed `input_bindings`. `SynthesisPlan` and `GeneratedModelicaSource` retain those
bindings, and the ordinary USD scalar wiring resolver connects them to the
body's `inputs:com_x/y/z` ports in the same stage instance. Bindings participate
in the compilation-plan fingerprint and are inspectable through
`GeneratedModelicaSource`; live COM values do not change that fingerprint.

`LunCo.Actuation.WrenchAllocator` computes each torque column about the current
COM as `torque_origin - COM × force`. Its Gram matrix is a runtime equation,
with bounded coordinate-descent relaxation selected by the policy. Demand
torques are about that COM in body axes, matching the native point-force
boundary. The reusable class's explicit zero COM input defaults select the body
origin; generated wrappers always bind all three native COM inputs. Qualify
live COM, mixed and saturated demands, unchanged source identity, and mixed-body
rejection with `simulation_core_fifth_allocator.rhai` on the contracts fixture.

### G2 (load-time inertia/COM)  **[DONE]**
`lunco-usd-avian` reads standard mass, density, inertia, principal axes and COM
through its composed mass owner. Parry owns geometry mass properties and tensor
reduction; complete f64 candidates cross the shared checked native boundary
before body admission. The standard omitted density is 1000 kg/m³; an empty
body uses the documented no-volume mass/inertia contract rather than a guessed
1000 kg body. `physics:principalAxes` defaults to identity and rotates principal
inertia into the body frame. `gravity_accel` is auto-injected into models.

### G4 — Arbitrary actuator port topology authored in USD  **[wiring DONE; mix = G4b]**
The wheel→actuator **wiring topology** was hardcoded in two Rust spots: the port
*set* (4 fixed names) and `try_wire_wheel`'s `index%2`/`index<2` parity. Both are
now USD-authorable:
- **Per-wheel binding** — a USD **connection** on the wheel prim,
  `double inputs:drive.connect = </Rover.outputs:drive_left>` (and
  `inputs:steer.connect`), names the FSW port it wires to. The reader resolves
  the connection and takes the target property name
  minus its `outputs:` prefix as the port name. Because a connection is
  PCP-resolved and path-translated through reference arcs, a wheel arriving on a
  `references` arc binds to its own instance's port rather than to whatever prim
  shares a name; it is also typed, carries `customData` UI hints, and is visible
  in usdview. So a 6-wheel rover, per-wheel independent drive, or a non-2×N
  layout is declared in USD, not coded. A wheel without the required drive
  connection is rejected as incomplete; there is no parity or front-wheel
  fallback.
- **Extensible port set** — each port is a real numeric attribute on the rover
  root, e.g. `double outputs:drive_w0 = 0.0`. The reader discovers the complete
  authored set and exposes imperative producer values through the generic
  `OutputPorts` surface. Generated Modelica boundary outputs are kept on
  `SimComponent.outputs`; they are never copied into that runtime surface.
  No canonical Rust port vocabulary is required.
- **Proof:** `assets/vessels/rovers/six_wheel_rover.usda` — a self-contained
  6-wheel skid rover whose three-per-side wheels bind explicitly via
  `inputs:drive.connect`; also authors G2 inertia/COM.

**G4b — authored motion program [DONE]:** each rover exposes a generic command
surface (`throttle`/`steer`/`brake`) and authors its final drive and wheel-heading
outputs in Modelica/Rhai. A program may express skid, Ackermann, crab, or
independent-wheel motion by wiring the outputs it needs; no vehicle-specific
allocation component or Rust kernel is required. The same generic graph also
supports physical wheel motor torque and revolute-joint heading targets. Braking
is an authored policy that may suppress drive outputs and assert brake outputs;
the runtime realizes those values without interpreting the vehicle mode.
branches). Proof: `assets/vessels/rovers/six_wheel_independent.usda` — six custom
`drive_w0..w5` ports, each wheel bound to its own, skid-steered through all six
independent channels with no vehicle-type drivetrain API. Parse + projection
unit-tested. Nonlinear and mode-specific mixes are authored programs over the
same generic ports.

### G5 — Differential / coupling constraint for rocker-bogie  **[DONE — verified]**
Rocker-bogie = chassis + rocker + bogie links via revolute joints **plus a
differential** that averages the two rockers' pitch. Avian has no gear/differential
joint, so this is a Rust **soft holonomic coupling**.

- **USD reader** — a standard `PhysxPhysicsGearJoint` over the two chassis↔rocker hinges
  (`physxGearJoint:hinge0/1`) with an angular `PhysicsDriveAPI`
  (`drive:angular:physics:stiffness`/`damping`/`targetPosition`) → `PendingDifferential` →
  `resolve_differential_coupling` (deferred, matches prim-paths → entities, gated
  on `With<Position>`, same pattern as USD joints) → `DifferentialCoupling`
  (`lunco-mobility`). Reads each rocker's native hinge coordinate and applies
  a PD torque enforcing `θ_a + θ_b → rest_sum`, equal on
  each rocker, `−2τ` reaction on the chassis (momentum-conserving). Idle unless a
  `DifferentialCoupling` exists, so it's free for every other vehicle.
  A gear joint whose hinge is absent or inactive is reported as `gear-joint-hinges`
  and couples nothing.
- **Scalar drive math** is unit-tested; hinge coordinates share the native
  signed `atan2` owner with joint motors and co-simulation.
- **Verified live** on `differential_rig.usda` — a fixed base, a front-heavy
  rocker A + a balanced rocker B on lateral revolutes. A/B via the hinge `angle`
  ports: coupling OFF → A free-falls to the pendulum bottom (`+3.06`), B untouched
  (`+0.06`); coupling ON → A held at `+1.72`, B mirrors to `−1.65`, `θ_A+θ_B ≈ 0.07`.
  Textbook differential behaviour.

**Gotchas (both real, both cost a debugging loop):**
- **Stability:** the gear drive is solved implicitly at each authoritative physics
  substep, so it does not impose an asset-specific `stiffness < I/dt²` limit. Keep
  stiffness and damping finite and non-negative, author rocker
  `physics:diagonalInertia` (G2) so the physical response is well-defined, and
  run the USD linter before play; malformed gear authoring is an error rather
  than a runtime fallback.
- **Redundant rigs hide the effect:** a passive two-rocker rover where each rocker is
  pinned by its own two ground feet already self-levels — the coupling has nothing to
  do, so an A/B shows no difference. Demonstrating the differential needs a rig where
  the coupled DOF is otherwise free (the isolated `differential_rig` is that case;
  `rocker_bogie.usda` is the redundant one, kept as a caution).

### G6 — Finish USD-driven dynamics tuning  **[DONE (tuning); maxForce intentionally not honored]**
Every tuning knob of a dynamic vehicle is a USD attribute, read by **one strict
reader** — `lunco_usd_sim_authoring::wheel_params` — that serves **both** wheel realizations
(the analytical `WheelRaycast` and the jointed physical wheel).

- **Required, not defaulted.** Each attribute the reader wants is mandatory; a
  missing one is collected and returned as a missing-attribute error, so an
  under-authored wheel FAILS instead of quietly inheriting a number nobody wrote.
  There are no wheel defaults in Rust — `WheelRaycast::default()` is all zeros and
  exists only as the struct-update base the reader immediately overwrites.
- **One authored network for both realizations.** `DCMotor.mo`, `GearRatio.mo`,
  and `AvianShaft.mo` solve the electrical and rotational state once. `AvianShaft` receives the
  measured wheel speed, `GearRatio` derives the motor-side speed through its authored reduction,
  and both the physical wheel and raycast wheel consume the resulting shaft torque; no Rust motor
  curve or copied speed clamp exists.
- **`physxVehicleWheel:dampingRate` is required.** Bearing/rolling drag is a
  physical property of the hub in its own right; the old derivation from the drive
  torque is deleted.
- **Also read:** `physxVehicleWheel:radius` / `:width` / `:mass` / `:moi` /
  `:maxBrakeTorque`, and the authored motor/gearbox/shaft network,
  `physxVehicleTire:longitudinalStiffness`, `physics:dynamicFriction`,
  `lunco:wheel:headingAxis`; drive torque and shaft speed are solved by the
  authored motor/gearbox/shaft network.
- **The one non-required number is a derivation, not a default:**
  `physxVehicleWheel:moi` unauthored (or 0) means "solid cylinder", i.e. `½·m·r²`
  computed downstream from the authored mass and radius. Nothing is invented.
- **Left as a const (deliberately):** `MAX_SUSPENSION_FORCE_N` (100 kN) is a
  numerical guard-rail (caps a deeply-compressed strut / velocity-spike impulse),
  not a feel knob — documented as such.
- **`drive:angular:physics:maxForce` is still NOT honored**, on purpose: the demo
  scenes author it at 12000, which fed straight into the motor and made the rover
  apply ~30× its lunar weight and wheelie on every input (see
  `project_physical_rover_suspension`). The composed motor stall torque, gearbox
  ratio/efficiency, and gearbox torque rating are the canonical drive authority;
  tune those authored parts instead of a joint saturation limit.

### G9 — Generic joint actuation + USD drive schema  **[DONE]**
Joint **motor drive** used to be revolute-only: a revolute joint auto-exposed an
`angle` port, but a prismatic joint was *built and then undrivable* — no cosim
port, no way to deploy a landing-gear strut, raise an elevator/piston, or extend
an arm stage from a wire/FSW/rhai/Modelica. The `AVIAN` port table was hardcoded
to `[RIGID_BODY_GROUP, REVOLUTE_JOINT_GROUP]` (`lunco-cosim/src/ports.rs`).
- **Prismatic `displacement` port** — `PRISMATIC_JOINT_GROUP` (`lunco-cosim/src/
  joint.rs`), the translational mirror of the revolute `angle` group: `In` drives
  the Avian `LinearMotor` (position control), `Out` measures the signed slider
  offset (anchors projected onto the world axis). One entry in the `AVIAN` table
  carries the group predicate, identity key, and structural invalidation hook, so
  the port surface and its invalidation owner remain one declaration.
- **USD / Omniverse drive schema** — `lunco-usd-avian` now reads the standard
  `UsdPhysicsDriveAPI` at load: the `linear` instance on a prismatic joint, the
  `angular` instance on a revolute one (`drive:{linear,angular}:physics:
  {targetPosition,targetVelocity,maxForce}`). An authored target **enables the
  motor at load**, so an Omniverse-authored mechanism seeks its setpoint with no
  wire; `physics:maxForce` replaces the hardcoded motor saturation. A cosim wire
  on the joint's port overrides the target per tick. The port pair is the runtime
  face of `PhysxJointStateAPI:{linear,angular} physics:position` (out) +
  `PhysicsDriveAPI` `targetPosition` (in).
- **`physics:stiffness`/`physics:damping` retain their authored SI law.**
  Force and acceleration drives keep their dimensional native motor models.
  The pinned Avian solver integrates both implicitly per substep using its
  current coordinate effective inertia, both endpoints, anchor velocities and
  force/torque saturation. It does not warm-start the closed-form motor update
  with a previous tick's physical impulse. Omitted gains have standard USD zero
  defaults; a target without gains does not create an actuator. Native `angle`
  and `displacement` commands preserve gains and limits, including zero force.
  Revolute angle measurements use the native signed `atan2` coordinate in f64;
  the motor, co-simulation, mobility and joint panel share that owner.
  Joint projection and admission topology share the reader's runtime-enabled
  predicate. Disabled and lint-only joints remain authored facts without
  holding dynamic-body admission for a constraint that will not be created.
  The prismatic `force` port reads the completed net native force on body2 along
  the slider axis, including correctly signed drive and travel-stop reactions;
  it does not reconstruct an unsolved spring force. Sleeping islands retain
  their last completed native reaction. The `lunco-physics` measurement owner
  samples active participation at the native pre-substep boundary and captures
  `JointForces` after native solver finalization, before sleep transitions. A
  sleeping island republishes that exact completed report through the same
  component. Disabled joints/endpoints and removed or replaced joint definitions
  invalidate retention; waking resumes native writeback. No force law is
  reconstructed. `prismatic_spring` verifies both load
  retention and disabling.
- **Proof:** `assets/scenes/tests/prismatic_drive.usda` — a standard
  `PhysicsPrismaticJoint` + `PhysicsDriveAPI:linear` elevator (50 kg platform).
  Its production `PRISMATIC_DRIVE` gate checks the authored target and commanded
  displacement under gravity. `native_force_drives.usda` checks the dimensional
  implicit law, both-endpoint inertia, damping, zero caps/gains and stop reactions.
- **Gotcha (cost a debug loop):** UsdPhysics/Omniverse authors physics scalars as
  `float`, so a strict `scalar::<f64>` read silently returns `None` — the drive and
  joint limits fell straight through before this was fixed. This is now handled
  systemically: every real-valued read goes through the precision-tolerant
  `UsdRead::real` / `real_f32` family (`lunco-usd-bevy/read.rs`), which reads a
  value whatever precision it was authored in. Same class as the `localPos`
  "bodies launched into orbit" trap — never read a real scalar with a strict
  single-precision `scalar::<T>`.

### G7 — Extra joint types (spherical / distance)  **[DONE; D6 reduces or warns]**
`lunco-usd-avian::build_usd_physics_joints` now builds two more avian joint kinds
from standard UsdPhysics prims:
- **`PhysicsSphericalJoint`** → avian `SphericalJoint` (ball joint: 3-DOF swing +
  twist). `physics:axis` = twist axis; `physics:coneAngle0/1Limit` → swing cone
  (larger half-angle as a symmetric bound, since avian carries one swing
  `AngleLimit`); `physics:limitLower/Upper` → twist limit. Suspension uprights,
  robotic wrists, gimbals.
- **`PhysicsDistanceJoint`** → avian `DistanceJoint` (tether/strut within
  `[physics:minDistance, physics:maxDistance]`). Cables, fixed-length links.
- **Generic `PhysicsD6Joint`/`PhysicsJoint`** has no avian primitive, so it is
  **reduced** to the joint matching its free DOFs by reading per-DOF
  `PhysicsLimitAPI` (`limit:{transX,…,rotZ}:physics:{low,high}`; `low>high` =
  locked): all-locked→Fixed, 1 free rotation→Revolute, 1 free translation→
  Prismatic, 3 free rotations→Spherical. A genuinely multi-DOF joint with no
  match still warns. Verified: a D6 with only rotZ free logs `Reduced
  PhysicsD6Joint -> PhysicsRevoluteJoint (axis Z)` and builds.
- **Verified live** on `assets/scenes/tests/g7_joints.usda`: both build
  with no "Unsupported" warning; the distance-tethered Weight settles at exactly
  `2.0 m` below its anchor (= `maxDistance`); the ball-jointed arm hangs stable.
  Native joint construction and admission live in `lunco-usd-avian-joints`.
  Physical wheel hinges use the standard USD joint reader, including both
  authored frames and limits; wheel projection binds the Modelica effort/motion
  ports to the authored joint entity.

### G10 — Avian observations and Modelica sensor conversions  **[DONE]**
Flight software is not a Rust semantic-sensor special case.

- Avian rigid-body and collider ports expose native solver facts directly:
  position, velocity, quaternion, angular velocity, mass/inertia, contact, and
  contact force.
- LunCoRaycastAPI is the one generic query description needed because Modelica
  cannot access Avian collision geometry. Rust samples raw distance, validity,
  hit point, hit normal, and physics sample time after Avian writeback.
  Before solver construction, `InitializationSampling` samples the same ray
  against prepared terrain and an admitted body pose without advancing time.
  Unsampled raw ports are unavailable, so causal admission waits rather than
  publishing numeric defaults. A completed miss remains a sampled invalid
  observation; sampled zero values are preserved.
- LunCo.Sensors.IMUSensor converts raw Avian kinematics plus the environment
  gravity vector into local coordinate acceleration, specific force, and gyro
  outputs. Altimeter converts raw ray distance and validity without a miss
  fallback. AttitudeReference estimates upright direction from IMU signals and
  has no body quaternion input.
- USD authors the complete topology. The airframe mounts the Modelica IMU and
  raw ray, the mission connects them to guidance, and environment probes publish
  gravity as ordinary source ports.

There is no semantic Rust sensor registry, no IdealAltitude path, no direct
truth-quaternion edge, and no production Rhai tick computation.

### G11 — Single-track / lean wheel (bikes, motorcycles)  **[DONE]**
The raycast wheel decomposed traction in a flat wheel basis (forward `-Z`/right
`+X`), assuming an upright wheel on a flat patch — a leaning two-wheeler got its
lateral force in the wrong plane. `lunco-mobility::contact_plane_basis` now builds
the traction basis in the **actual contact plane** (the ray hit normal): the wheel
heading projected onto the plane ⟂ to the contact normal, `right = forward ×
normal`. For an upright wheel (normal ≈ wheel up) this is *mathematically identical*
to the old basis — existing rovers are unchanged (unit-tested + live: a six-wheel
rover rests at `speed 0`, no drift). For a leaning bike the basis follows the
cambered contact plane, so drive + lateral grip are computed correctly. Unit-tested
(`force_law_tests::contact_basis_*`). The **raked steering-head axis** is now
USD-authorable too: `lunco:wheel:headingAxis` (float3, wheel-local) sets the
heading rotation axis. The authored Cylinder axle and steering axis define
travel as `headingAxis × axleAxis`; collinear axes are rejected during projection.
Traction uses this basis through the physical wheel mount and contact plane.
Both `RoverDrivetrain` and `RoverAckermannDrivetrain` apply
`forward_yaw_offset` to the native body yaw before waypoint guidance. The
parameter aligns navigation's −Z forward with the authored wheel travel frame
(default zero; body-local +X uses −π/2).
The Twin must keep front/rear stations, wheel axle and this heading consistent.

`RoverCommandAuthority` is the shared Modelica command selector for both drive
laws. Session input acts only while possessed and no authored program is active.
An active program selects either direct throttle/steer or waypoint guidance via
`autopilot_enable`. Rhai `drive` and `brake` select direct program control;
`modelica_waypoint` selects guidance. The controller consumes the same command
surface in every mode. Unowned manual input stays inactive, and releasing port
holds restores authored values. The production `modelica_drive_law` gate covers
unowned rejection, claimed manual actuation, and unpossessed program actuation;
`ackermann_parity` and `six_independent_parity` verify real commanded travel.
The heading axis defaults to `+Y` (flat car steer, identical to the
`from_rotation_y`), a motorcycle fork authors e.g. `(0, 0.91, 0.42)` for a ~25°
rake. **Remaining for full fidelity** (deferred): gyroscopic precession — balance
itself is a *controller* (already expressible via the torque + attitude/rate
ports), not a substrate gap.

### G8 — Determinism / FMI interop  **[PARTIAL — FMI 3 CS import implemented; determinism/replay and export remain open]**
This G-series track is deliberately orthogonal to "author assets in USD".
- **Deterministic ordering** — [doc 62](62-deterministic-runtime-and-async-boundaries.md)
  defines the fixed-tick ordering and admission contract. Whole-simulation
  bitwise reproducibility, cross-platform numerical profiles, and durable replay
  remain open. The runtime has same-host evidence and deterministic scene gates,
  but it does not promise identical floating-point results across architectures
  or compiler versions.
- **FMI import** — native FMI 3 Co-Simulation import is implemented in
  [`lunco-fmi`](../../crates/lunco-fmi/README.md) through `LoadFmu`: unclocked
  scalar Float64 ports, explicit input hold over each communication interval,
  and no implicit coupling. Browser hosts cannot load native FMU binaries.
- **FMI export / SSP** — exporting a Modelica subsystem or an assembled system
  as an FMU/SSP package is not implemented.
Matters for reproducibility and standards interop, not for modeling more assets.

---

## Concrete recipe: the accurate lander

1. **USD prim** `/World/Lander`: `PhysicsRigidBodyAPI`, `physics:mass`,
   `physics:diagonalInertia`, `physics:centerOfMass` (needs G2), collider(s).
2. **Bind the program**: the lander's flight-control law is inseparable from the
   airframe, so author
   `uniform asset info:sourceAsset = @models/Lander.mo@` directly on the prim (extend
   `RocketEngine.mo` with gimbal angles + throttle) plus
   `uniform bool lunco:program:realtimeSafe = true` — it drives a force on a predicted
   body.
3. **Connections** (each authored on the consumer):
   - `inputs:force_local_z.connect = </Lander.outputs:thrust>` (body-frame, needs G1)
   - `inputs:torque_x.connect`, `inputs:torque_y.connect` ← the gimbal torques (needs G1)
   - `inputs:mass.connect` ← the model's burned mass (propellant burn, needs G3)
   - feedback: the body's `height`, `velocity_y` and attitude → the model's `inputs:`
4. **Gravity** stays on Avian. `Lander.mo` exports thrust only (mirror `Balloon.mo:53`).
5. **Guidance/throttle controller**: rhai or a Modelica controller reading
   altitude/velocity → throttle/gimbal commands (closed-loop descent).

**Minimum to fly a lander: G1.** G2/G3 make it *accurate*.

## Concrete recipe: 6-wheel rover / rocker-bogie

1. Author 6 `PhysxVehicleWheelAPI` wheels (count is already data-driven).
2. Rocker + bogie links as bodies joined by `PhysicsRevoluteJoint`s (USD today).
3. Differential coupling the two rockers — **needs G5**.
4. Drive/steer routing — **needs G4** for per-wheel drive or corner steering;
   plain left/right skid works today.
5. Real CG via **G2**.

**Minimum for a working 6-wheel skid rover: nearly today** (author the USD).
Rocker-bogie fidelity needs G4+G5+G2.

---

## Suggested sequencing

1. **G1** (body-frame force + torque) — unblocks the lander and all body-frame
   actuation; smallest, highest leverage.
2. **G2** (inertia/COM) — accuracy multiplier for everything.
3. Lander vertical slice: `Lander.mo` + scene + descent controller.
4. **G4** (actuator topology) — unblocks rover extraction beyond 4-wheel skid.
5. **G3 / G5 / G6** as the lander and rocker-bogie demos demand.

---

## Key file references

- Cosim force path: `crates/lunco-cosim/src/avian.rs:57,143`, `systems/propagate.rs:50`
- Gravity: `crates/lunco-environment/src/lib.rs:167`
- USD physics/joints: `crates/lunco-usd-avian/src/lib.rs` (USD projection); `crates/lunco-usd-avian-joints/src/lib.rs` (native joint construction and admission); `crates/lunco-usd-avian-core/src/lib.rs` (Avian/BigSpace frame bridge)
- USD vehicle/wheel spawn: `crates/lunco-usd-sim/src/lib.rs:335,636,690,1026`
- Wheel physics: `crates/lunco-mobility/src/lib.rs` (raycast), `wheel_spin.rs`
- Model binding (USD→cosim): `crates/lunco-usd-sim-cosim/src/lib.rs`
- Engine models: `assets/models/RocketEngine.mo`, `AnnotatedRocketStage.mo`, `Balloon.mo`

A vessel control profile may author `double lunco:cameraFollowHeight` on
its `Controls` prim. Control acquisition and `FollowTarget` honor that authored
profile. The generic projection supplies the subject camera's
existing vertical focus offset in metres along surface up. Both orbit position
and collision probe start at that raised focus; control/collision exclusions
remain owned by the vessel. Omission preserves the selected follow mode's
existing default. Use the payload/interface datum for a lander deck focus.

Thin dynamic colliders may author `bool physxRigidBody:enableCCD = true` on
their rigid-body owner. The USD bridge installs Avian's nonlinear `SweptCcd`,
which sweeps translation and rotation against collision geometry. An authored
false turns sweeping off; omitted, the simulator default decides (it ships with
sweeps off), and the scene's `physxScene:enableCCD = false` disables every sweep. Disabled and kinematic bodies are
never swept. Malformed flag types reject body projection.
This is numerical collision policy, independent of the body's domain role.

Native joint damping conserves angular momentum through effective inverse
inertia and keeps kinematic velocities immutable. It consumes the runtime's
stable joint order. USD endpoints that alias the same body fail projection and
lint; generic synthesized-joint admission enforces the same invariant.

### Mechanical dissipation and thermal boundaries

`GearRatio` owns bidirectional mesh efficiency. Terminal powers are positive
into the component; `power_a_w + power_b_w = heat`. Torque above
the `max_output_torque` rating is published as `overload_ratio`; a physical
limiter requires a clutch/slip model. Its `eta` input accepts a Modelica law of shaft speed or temperature; no
backlash or static-friction state is implied. `DCMotor.resistance_scale` accepts
a positive temperature/material law relative to its nameplate winding
resistance. Omitted laws use the declared constant efficiency and unit resistance
scale. Electrical power, delivered shaft work and thermal loss retain their
energy balance as these inputs vary; invalid operating points fail the solve.

Native wheel mechanics own bearing, brake and contact forces. `solve_axle_step`
evaluates the final combined friction cone in the axle balance. The same force
pair reaches the chassis; it is not rescaled after solving wheel spin. A brake
stop splits the interval at zero speed, and braking work includes the interval's
angular displacement. A stationary brake holding torque produces no heat.
The locked-patch projection cannot propel existing slip and is bounded by the
remaining authored brake authority. Physical wheels apply bearing torque across
the relative axle/housing coordinate, rather than damping world rotation.
Their passive brake is a capped native zero-speed velocity motor. Its free-axis
row participates in contact/joint relaxation, with one accumulated torque budget
per substep. Native measured motor impulse supplies brake heat; the co-simulation
boundary does not add a second spin-down torque.
The axle owner wakes a sleeping island on a brake transition or delivered drive
torque. Bearing drag and a held brake's tire reactions use Avian's non-waking
force path, including the opposite force on a dynamic support. Avian decides
when the complete contact island has settled.
`physics_joint_velocity_iterations()` and
`set_physics_joint_velocity_iterations(n)` read/write the native relaxation
budget (1..255), independently of `set_physics_substeps(n)`. Authored numerical
experiments opt into these settings explicitly; neither changes physical grip
or brake torque. Both participate in the existing solver fingerprint. The
physics owner validates the budget and the scripting adapter enforces mutation
authority before applying it.

Shared physical tires consume the physics owner's prepared native contact
loads with their exact body/collider provenance, normal and world contact point.
The shared tire owner retains the support identity and applies an equal and
opposite tangential force to dynamic supports at that same point. Both native
accumulators must be available before either side is changed. Static and
kinematic supports retain their prescribed motion.
For a braked, locked physical wheel, the tire owner distributes the current
dynamic joint-island mass over all its loaded external contacts and applies
the Coulomb- and brake-limited static hold using velocity relative to each
support. The normal-load share carries island gravity, while the velocity
correction uses the contacted wheel body's measured mass. Contacts within the
same joint island do not support that island.
The locked-patch force replaces the slip-curve force and supplies its own heat.
The same completed native contact graph supplies generic `contact_force`; there
is one contact impulse owner.
Completed samples survive an admission hold and retire with the scene.

USD wheel surfaces expose physical `bearing_heat`, `brake_heat`, `tire_heat`
(W), plus support `contact` (0/1). Existing child `Port` endpoints and
`PortSurfaceReady` own causal publication and scene retirement; no new global
state, policy hook or duplicate force model is involved. The joint actuator
publishes physical bearing/brake work; the raycast/shared-tire owner publishes
contact work. Bound native `PhysicsMaterial` contacts retain Avian's tangent
solver and do not declare a shared-tire heat/contact endpoint. Wiring an
unsupported endpoint fails binding rather than inventing a zero measurement.
Numerical integration work is not injected into thermal masses as physical heat.

FLIP's thermal collection consumes these signals through existing `HeatLoad`
facets. Motor copper, gearbox mesh, bearing and brake losses enter the drive/hub
banks. Contact heat enters a massless interface, then flows through passive
conductors into wheel and near-contact ground thermal masses. The ground
conductors use the actual support signal as `ThermalConductor.conductance_scale`,
so airborne wheels do not conduct into the ground. Scale 1 retains the ordinary
conductor law; scale 0 opens it. Radiators and wheel-to-hub conductors close the
thermal topology. Capacities, conductances and the spatially averaged ground
reservoir are explicit study assumptions, not calibrated FLIP material data.

Verification: `scripts/api/test_mechanical_losses.py` has 53 authored checks,
including a closed wheel/ground stored-heat balance and airborne isolation;
FLIP's route/brake/thermal gate has 25. `tire_patch_tests` covers the native
force cone, interval work and passivity; `drivetrain_parity` covers both wheel
realizations. Physical brake/contact relaxation uses the pinned Avian correction
published on `fix/flip-native-brake` at `a2ecc37877b1`.

### Conservative route execution

A route program can author `inputs:cruise_throttle` in (0, 1]; omission selects
0.6. `inputs:arrival_radius` selects the positive Modelica arrival distance in
metres; omission selects 2.5. Author the route sensors consistently with that
mission tolerance. Each destination point may author `inputs:drive_direction`
as +1 (default) or -1. The route publishes this sign with the cruise magnitude
and emits `route_leg_started` with the selected point and direction. Signed
cruise selects forward or reverse skid travel; wheel-steered guidance retains
its automatic curvature/recovery direction. Cruise throttle is a normalized
drive limit, not a speed in metres per second.

Skid guidance gates waypoint travel through a continuous heading window and
uses the shared `PIDAxis` for bounded yaw-rate control. During alignment or a
steering-only pivot, a second PI axis requests zero chassis forward velocity.
Native `velocity_x/z` observations supply its measurement. Its bounded common
motor demand resists rolling downhill while differential demand turns the
chassis; it does not freeze or relocate the body. `guidance_travel_throttle`
excludes this pivot-hold correction, while `guidance_throttle` includes it.
Wheel-steered curvature guidance is unchanged. Mission acceptance must still
measure actual speed, stopping distance, position error and parked drift;
reaching a collider overlap sensor alone does not establish a settled arrival
or a solar-facing parking orientation.
