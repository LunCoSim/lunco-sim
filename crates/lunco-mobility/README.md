# lunco-mobility

Surface mobility and traction physics for LunCoSim planetary rovers.

## What This Crate Does

This crate implements high-performance physics models for surface vehicles, focusing on stability and realistic ground interaction.

- **Raycast wheel model** — Finds the ground by sweeping the tire's outline along the suspension, with one query per wheel and no wheel body. Traction is decomposed in the **actual contact plane** (the normal at the contact), so leaning single-track vehicles (bikes/motorcycles) get correct lateral grip; the wheel heading axis is configurable (`lunco:wheel:headingAxis`) for raked motorcycle forks.
- **Suspension Physics** — Spring-damper system (Hooke's Law) for realistic vehicle dynamics and oscillation suppression.
- **Traction & Friction** — One authored tire law for longitudinal drive and lateral slip, shared by raycast and jointed wheels.
- **Authored motion realization** — Modelica/Rhai controllers publish final motor
  demands, brake values, and joint headings through generic ports. The physics
  layer realizes those values without knowing whether the vehicle is skid-steer,
  Ackermann, crab, or independently driven.
- **Differential Coupling** — `DifferentialCoupling`, an ideal per-substep holonomic gear that mirrors two rockers' pitch for rocker-bogie suspension (Avian has no gear joint).
- **Joint-Based Suspension** — Prismatic joint support for vehicles with physical collision wheels.

These are **parameterized primitives** — a vehicle is a USD file, not a Rust struct. See [`docs/architecture/33-spacecraft-modeling.md`](../../docs/architecture/33-spacecraft-modeling.md).

## Architecture

Mobility logic runs in the `FixedUpdate` schedule, chain-linking suspension and traction systems.

```
lunco-mobility/
  ├── WheelRaycast         — The core high-performance wheel component (contact-plane traction)
  ├── Suspension           — Spring-damper configuration for joints
  ├── generic ports        — authored controller outputs and physical joint inputs
  └── DifferentialCoupling — Per-substep rocker-bogie gear constraint
```

### Ground contact of a raycast wheel

A raycast wheel has no rigid body and no collider. Once per fixed step,
`sweep_wheel_ground_contacts` moves the outline of the tire, a cylinder with the
wheel's radius and full width, down the suspension from the strut top and takes
the first surface it touches. The wheel therefore climbs a step and crosses a gap
over the arc of its tire, as a circle rolls; a ray through the hub alone would
lift the whole wheel within one step when the hub passes the edge.

The result is one `RayHits` entry. Its distance is measured along the suspension
to the tire's lowest point, so on a flat surface it equals the distance of a ray,
and `WheelRaycast::contact_point` gives the point where the tire touches. The
force, the traction and the wheel's presentation all use that point and the
normal there.

A surface that the tire touches above its hub is a wall, not support: the wheel
then takes the ray through the hub, and the vehicle's own colliders stop it at
the wall.

### Drivetrain ownership

Each moving quantity has one writer. Raycast wheels solve their tyre patch force
in `lunco-mobility`; jointed wheels receive the solved scalar torque through the
generic `lunco_physics::joint::JointTorqueActuator`; and a rocker-bogie differential
projects its gear relation inside Avian's substep solver. Co-simulation does not
position-hold a wheel joint that has a solved torque boundary. Never add a second
damping or drive-force path to "calm" a rover: use the high-speed
`drivetrain_parity` regression to identify the owner that is unstable.

Passive suspension and tire reactions use Avian's non-waking force contract, so
settled contact support does not keep an idle vehicle's dynamic island awake.
`ParkingHold` is the static-friction memory of one locked wheel. Its force
balances the contact's share of gravity, removes the contact slip and returns a
quarter of the anchor offset per fixed step (`PARKING_HOLD_SPRING_PER_STEP`,
critical damping at the fixed step). The correction uses the effective mass at
the contact, `1/(1/m + (r×n)·I⁻¹(r×n))`, of the body the brake stops: the chassis
of a raycast wheel, or a jointed wheel together with its joint's other body, as
if welded. A dynamic support adds its own compliance. The wheels of one body
share its mass by measured load; preload is not mass. The force replaces the
slip-curve force and is capped by one friction cone and the brake torque. The
anchor lives in the support's frame while the patch holds; a slip, a lost
contact, a change of support or a brake release drops it, and so does a
correction that moves the wheel's body (`lunco_core_session::BodyPoseCorrected`,
written by a network client for the vehicle it predicts). With the brake off the
tire law alone acts. `parking_tall_vehicle` holds tall vehicles on a five-degree
slope for one minute.

An authored drive or brake command uses Avian's regular force accumulator and
therefore wakes the island on demand. For jointed wheels the co-simulation axle
owner decides this: an effort that opposes a recently published axle speed, such
as bearing drag or motor back-EMF, does not wake the island, and a sleeping axle
publishes zero speed so any later effort does. This distinction is part of the physics
ownership contract; do not make all per-tick tire forces waking just to preserve
control response.

Raycast mass preparation retains an independent `ReducedMassState` baseline,
using the carrier's explicit or prepared collider-derived mass properties. It
recomputes from that baseline when source mass, mounts or topology change and
restores the original native ownership when the last source disappears. Settled
ticks perform only change/signature checks. Every wheel
and reduced-part identity passes the shared physics ordering validator, including
sources whose carrier has an aggregate or is unavailable. In that stable order,
Parry combines full tensors, principal frames, local centres of mass and
parallel-axis terms. Proxy wheels contribute point mass; their spin inertia
belongs to the wheel integrator. Pending wheel parameters defer folding. The
complete native mass, inertia and centre-of-mass candidate is validated before
publication; invalid physical data faults and holds integration.
Computed co-simulation mass, tensor and COM inputs retain independent complete-body
authority across refolding. They are consumed after source reduction; an explicit
computed total mass is never added as another baseline contribution.

## Usage

```rust
app.add_plugins(LunCoMobilityPlugin);

// Spawning a raycast wheel
commands.spawn((
    WheelRaycast {
        rest_length: 0.5,
        spring_k: 10000.0,
        ..default()
    },
    RayCaster::default(), // From avian3d
));
```

## Suspension reference test

`mod oracle` in `src/lib.rs` compares the fixed-step suspension law
(`suspension_force_mag`) with the same equation integrated by fine-step RK4,
`m·χ̈ = m·g − (k·χ + c·χ̇)`:

1. In the gentle regime the law tracks the reference and settles at `χ_eq = m·g/k`.
2. An under-damped spring decays; it has no limit cycle.
3. A hard landing is capped at `2·k·χ`, so the damper cannot pass an impact spike
   of `c·v`.

The law agrees with the continuous physics in the gentle regime and caps stiff
transients on purpose, to stay stable at a fixed step.

```bash
scripts/run_rust_tests.sh -p lunco-mobility --lib --filter oracle -- --nocapture
```

[`QuarterCar.mo`](../../assets/models/QuarterCar.mo) is the same equation in
Modelica: run it in Lunica (Compile, Fast Run) to compare `f_susp` and `chi`.
`SlidingBlock.mo` and `DrivenChassis.mo` are the matching friction and drive models;
no Rust test compares them.

## See Also

- `lunco-controller` — Translates user input into the shared `SetPorts` inputs consumed here.
- `lunco-hardware` — Provides the physical actuators (motors, brakes) that mobility systems interface with.
- `avian3d` — The underlying physics engine for force integration.
- `docs/architecture/28-modelica-realtime-physics.md` — the realtime physics design.
