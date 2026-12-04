# Rover Dynamic Parameter Tuning Guide

This directory contains the USD definitions for all surface rovers in LunCoSim. Since LunCoSim follows **Article X of the Project Constitution (The Tunability Mandate)**, all vehicle masses, joints, motor torques, and suspension settings are driven directly by attributes authored in these USD files rather than being hardcoded in Rust.

**One parameter set, two wheel kinds.** Raycast and physical (joint) wheels read the SAME attributes through one strict reader (`lunco-usd-sim-authoring`); only force generation differs. Every drivetrain/tire attribute is **required** — a wheel missing any refuses to spawn and the error names all of them. The defaults live in `components/mobility/wheel.usda` (+ tires/suspensions), which every vehicle wheel composes; the vehicle wheel instance also applies the standard wheel/attachment APIs and authors its `physxVehicleWheelAttachment:index`, explicit drive/steer connections, and variants. Composed completeness is pinned by the production `battery_mounts`, `drivetrain_parity`, and `wheel_attachment_contract` Rhai scenarios.

Raycast wheels are query-only: they use an authored support footprint and do not
enter Avian's collision world. Physical wheels must author `PhysicsRigidBodyAPI` and
`PhysicsCollisionAPI` on the wheel geometry; the runtime projects that USD shape and
does not synthesize a collider from the wheel radius or width. Missing or disabled
physical collision authoring is an asset error, not a fallback to a generated shape.

**Live tuning.** All wheel params carry schema-level slider hints: select a rover, Alt+Shift+click a wheel to drill into it, and edit in the Inspector's 🎚 Parameters section. Edits flow `ApplyUsdOp → document → in-place resync` (entities and joints survive). See `skills/build-vehicle/SKILL.md` for the full assembly recipe.

---

## 🛠️ Editing Vehicle Parameters

To tune a rover, edit its corresponding `.usda` file (e.g., [rocker_bogie.usda](file:///home/rod/Documents/luncosim-workspace/main/assets/vessels/rovers/rocker_bogie.usda)). The primary parameters are grouped below:

### 1. Mass & Inertia Properties
These live on the root vehicle or link `Xform` prims:
*   `float physics:mass`: The mass of the link or body (in kg).
    *   *Perseverance-class chassis root:* `720.0` kg; with articulated links,
        wheels, drives, avionics, and camera hardware the composed rover is
        approximately `1,025.0` kg.
    *   *Rockers:* Default is `50.0` kg.
    *   *Bogies:* Default is `30.0` kg.
*   `float physxVehicleWheel:mass`: Standard PhysX wheel mass, default `25.0` kg;
    shared by raycast and physical realizations.
*   `float3 physics:diagonalInertia`: Rotational inertia components $(I_{xx}, I_{yy}, I_{zz})$ about the principal axes. Exposing these ensures correct rotational acceleration and stability during steering.

### 2. Rocker-Bogie Differential Coupling
The differential is a standard `PhysxPhysicsGearJoint` (`Differential`) over the two chassis↔rocker hinges (`physxGearJoint:hinge0 = HingeL`, `hinge1 = HingeR`), coupling `RockerL`/`RockerR` to keep the chassis level. It is softened by the joint's own angular `PhysicsDriveAPI:angular` — a spring-damper, not a rigid gear (which would chatter on terrain). Zero the drive stiffness/damping (via an `over "Differential"`) to disable it.
*   `float drive:angular:physics:stiffness`: Coupling stiffness ($k$, default `15000.0`). Controls how strongly the rockers are forced to mirror each other's pitch.
    > [!WARNING]
    > The gear drive is integrated implicitly at the authoritative physics substep, so there is no asset-specific explicit-penalty limit. Keep stiffness and damping finite and non-negative, author the rocker inertia, and run the USD linter before play.
*   `float drive:angular:physics:damping`: Coupling damping ($c$, default `1500.0`). Prevents the differential from ringing or oscillating.
*   `float drive:angular:physics:targetPosition`: Target for $\theta_{\text{left}} + \theta_{\text{right}}$ (rad, default `0.0`).

### 3. Suspension Parameters (Authored per Wheel)
Even for joint-based physical rovers, the suspension settings are read from standard PhysX/Omniverse schema fields on each `Cylinder` wheel:
*   `float physxVehicleSuspension:springStrength`: Suspension spring constant, N/m. Lower values make the suspension softer.
*   `float physxVehicleSuspension:springDamperRate`: Suspension damper coefficient, N·s/m. Prevents the vehicle from bouncing excessively.
*   `float lunco:suspension:restLength`: Uncompressed suspension length, m.

The values come from the referenced suspension component. `suspensions/standard.usda`
is sized for a 1000–1400 kg rover in lunar gravity (6000 N/m, 1200 N·s/m, 0.7 m):
about 6–7 cm of static sag, a ride frequency near 0.7 Hz and roughly half of
critical damping. `rocker.usda` and `rigid.usda` carry their own values.
Rover bodies author no artificial linear damping and only 0.05 angular damping;
the suspension and tyres, not body drag, settle the vehicle.

### 5. Mounted Battery Geometry

The reusable battery owns the nominal 1.2 m × 0.2 m × 2.0 m case on its `Body`
child, the collision facet, the dark anodised `BatteryCase` material and the
50 kg mass. Each rover owns the mount translation on its `Battery` instance; a
body with a different envelope overrides the scale of `Battery/Body`, never the
instance's `xformOpOrder` (a translate-only order on the instance is harmless,
but an order on `Body` that omits the scale leaves a 1 m cube). A mounted
battery is a child of the rover's single rigid body, so do not add a second
`PhysicsRigidBodyAPI` or a joint for it.

Rovers with a `power` variant select `battery` by default; the ideal bus
(`power = "infinite"`) is an explicit choice for scenes that study traction
without an energy budget. The skid and six-wheel rovers centre the nominal pack
in their chassis. Rocker-bogie uses a `0.8 × 0.3 × 1.2 m` case in its
`1.9 × 0.5 × 1.5 m` body, and the compact Rucheyok (2 × 0.6 × 3 m body on
0.4 m wheels) mounts the nominal pack at `(0, 0.15, 0)`.

A solar rover sizes the shared `solar_panel.usda` to its deck: it overrides
`PanelFrame`/`PanelSurface` scale, the `Environment` probe points and
`parameters:area`, and keeps the panel a few centimetres above the chassis top.
The arrays are strung for direct energy transfer onto the 28 V bus
(`parameters:v_mp = 32`). `scenes/tests/battery_mounts.usda` checks, from
composed collision bounds, the case size, chassis containment, solar clearance
and that the array area matches its cell surface for all four battery-bearing
rovers; `battery_mounts_negative.usda` proves a moved pack and a dropped case
scale are rejected.

### 6. Drivetrain & Motor Network (Authored in USD)
Controlling traction and speed:
*   `inputs:stall_torque`, `inputs:no_load_speed`, `inputs:rated_power`, and
    `inputs:v_rated` are authored on the Modelica motor.
    `inputs:winding_current_limit` (36 A by default, twice the rated current)
    is the drive controller's current limit; the winding voltage never exceeds
    the bus voltage, so a sagging battery also limits torque. The tier
    variants under `variants/` tune this limit (Explorer 60 A) and the tyre. Its measured
    `inputs:speed` comes from the solved wheel speed and `outputs:shaft_torque`
    drives the generic authored `Torque` boundary;
    `inputs:ratio`, `inputs:eta`, and `inputs:max_output_torque` are authored on
    the gearbox. `physxVehicleWheel:moi` is the complete authored tire-and-
    drivetrain assembly inertia. One containing USD network connects motor,
    torque boundary, reduction, and shaft, so both physical and raycast
    realizations consume the solved boundary. See
    `assets/scenarios/tests/drivetrain_parity.rhai`.
*   `float physxVehicleWheel:maxBrakeTorque`: Braking authority (default `1500.0` N·m) to decelerate or lock the wheels.
*   `float physics:dynamicFriction`: standard `UsdPhysicsMaterialAPI` Coulomb coefficient ($\mu$) — authored on the TIRE (`components/mobility/tires/*.usda`), composed onto the wheel by its `tire` variant, and consumed by both wheel realizations. The tyres span measured lunar drawbar-pull ratios: cleated 0.65, regolith (default) 0.6, hard 0.55, worn 0.5, bald 0.4; `atan(μ)` is the slip-limited climb angle.
*   `float physxVehicleTire:longitudinalStiffness`: Longitudinal tire grip stiffness (default `8000.0` N per unit slip).
*   `float2 physxVehicleTire:lateralStiffnessGraph`: Standard PhysX load graph `(minimum normalized load, maximum stiffness)` in `(ratio, N/rad)`.
*   `float physxVehicleTire:restLoad`: Standard PhysX tire reference load in newtons; required by LunCoSim's shared tire projection.

---

## 📐 Coordinate System Reference
When editing coordinates for translations or joint local anchors (`physics:localPos0` / `physics:localPos1`):
*   **X-axis (Lateral):** Positive is **Right**, Negative is **Left**.
*   **Y-axis (Vertical):** Positive is **Up**, Negative is **Down**.
*   **Z-axis (Longitudinal):** Positive is **Backward**, Negative is **Forward**.
