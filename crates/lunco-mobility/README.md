# lunco-mobility

Surface mobility and traction physics for LunCoSim planetary rovers.

## What This Crate Does

This crate implements high-performance physics models for surface vehicles, focusing on stability and realistic ground interaction.

- **Raycast wheel model** — Finds the ground by sweeping the tire's outline along the suspension, with one query per wheel and no wheel body. Traction is decomposed in the **actual contact plane** (the normal at the contact), so leaning single-track vehicles (bikes/motorcycles) get correct lateral grip; the wheel heading axis is configurable (`lunco:wheel:headingAxis`) for raked motorcycle forks.
- **Suspension Physics** — Spring-damper system (Hooke's Law) for realistic vehicle dynamics and oscillation suppression.
- **Traction & Friction** — Coulomb friction model for longitudinal drive and lateral skid/slip behaviors.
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
  ├── DifferentialCoupling — Per-substep rocker-bogie gear constraint
  └── systems.rs           — Ground contact query and force application logic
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

## Wheel-physics oracle (Modelica reference)

The numerically-sensitive force laws (`suspension_force_mag`, `tire_patch_force`,
`longitudinal_tire_step`) are validated against a **continuous, proper-solver reference**
— Step 2 of [`docs/architecture/28-modelica-realtime-physics.md`](../../docs/architecture/28-modelica-realtime-physics.md).

- **Declarative physics:** three companion `.mo` models state the ideal dynamics the
  Rust laws approximate, with the rover's real parameters; an adaptive Modelica solver
  integrates each as ground truth:
  - [`assets/models/QuarterCar.mo`](../../assets/models/QuarterCar.mo) — suspension,
    `m·χ̈ = m·g − (k·χ + c·χ̇)` (`k=8000`, `c=2800`, `m=250`).
  - [`assets/models/SlidingBlock.mo`](../../assets/models/SlidingBlock.mo) — friction,
    a block decelerating to rest under continuous-through-zero contact friction.
  - [`assets/models/DrivenChassis.mo`](../../assets/models/DrivenChassis.mo) — drive,
    a chassis accelerating to a traction-balanced terminal velocity.
- **In-repo oracle:** `#[cfg(test)] mod oracle` integrates the *same* equations with
  fine-step RK4 (≈ the Modelica answer to many digits, this system being non-stiff)
  and compares against the production law stepped semi-implicitly at `dt = 1/60`.
  Run: `scripts/run_rust_tests.sh -p lunco-mobility --lib --filter oracle -- --nocapture`.

It covers all three force laws (9 tests), each against the same continuous
reference:

**Suspension** (`suspension_force_mag`, quarter-car):
1. **Gentle regime** — tracks the continuous reference to sub-cm (≈3 mm) and settles
   at `χ_eq = m·g/k`. Physics + integration validated.
2. **No limit-cycle** — an under-damped config still decays (late ringing < 15 % of
   early). The dead-band / `.max(0)` bugs would ring forever; this is the guard.
3. **The bound is the fix** — on a hard landing the production law caps the force at
   `2·k·χ` (3.2 kN) while the old `.max(0)` cliff passes the full `c·v` impact spike
   (36 kN, the 27 kN-class transient the jitter work removed).

**Friction** (`tire_patch_force`, sliding block → rest):
4. **Smooth stop** — a sliding block tracks the reference (Coulomb→viscous knee) and
   comes to rest with **zero** sign-flips through zero.
5. **Dead-band chatters** — the old slip dead-band sign-flips **149×** near rest (the
   stiction limit-cycle = steering jitter) where the continuous law flips 0. The
   oracle catches that exact regression.
6. **Braking grips harder** — full-cone braking stops the block while weak coasting
   grip is still rolling.

**Drive** (`longitudinal_tire_step`, longitudinal accel):
7. **Terminal velocity** — moderate throttle balances grip at `v_term = drive/k`
   (matches the reference to mm/s).
8. **Reverse mirrors forward** — negative throttle gives the exact mirror (the
   `clamp(0,1)`→`clamp(-1,1)` fix).
9. **Traction limit** — excess throttle breaks the friction cone (wheelspin); net
   accel → `(drive−μN)/m`.

The Rust laws are *stabilised approximations*: they agree with the continuous
physics in the gentle regime and intentionally cap stiff transients / regularise
through zero to stay stable at a fixed step — exactly the gap the oracle measures.

**Live Modelica cross-check (optional):** run any of `QuarterCar.mo` /
`SlidingBlock.mo` / `DrivenChassis.mo` through lunica (open in the workbench,
Compile, FastRun) and compare its trace (`f_susp` / `f_fric` / `f_drive`, `chi` / `v`)
against the matching RK4 reference in the `oracle` module — they integrate identical
equations and should agree to many digits. `DrivenChassis.mo` exposes `throttle` as a
parameter, so the 0.2 / −0.2 / 0.8 oracle scenarios are a parameter scrub.

## See Also

- `lunco-controller` — Translates user input into the shared `SetPorts` inputs consumed here.
- `lunco-hardware` — Provides the physical actuators (motors, brakes) that mobility systems interface with.
- `avian3d` — The underlying physics engine for force integration.
- `docs/architecture/28-modelica-realtime-physics.md` — the realtime/multiplayer physics plan this oracle is Step 2 of.
