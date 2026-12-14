# 34 — Scenarios & Multi-Domain Vehicles

> Status: Draft · Audience: contributors building the rover-mission scenario
>
> How to compose a vehicle out of several domain models (GNC, power, thermal,
> comms) wired together SSP-style, drive a multi-phase mission from rhai, author
> the whole thing as a USD "scenario", and collapse the input-write paths onto
> one canonical port surface. Extends [22-domain-cosim](22-domain-cosim.md),
> [20-domain-modelica](20-domain-modelica.md), [21-domain-usd](21-domain-usd.md),
> [33-spacecraft-modeling](33-spacecraft-modeling.md).

## The target mission (driving use case)

Animated lander descent → rover deployment (joint detach + fall) → control
hands to the rover → progressively harder player tasks that exercise **energy**,
**bandwidth**, and **thermal** budgets (drive to a rock, take a photo, …).

## What already exists (author-time, not core work)

| Capability | Mechanism | Status |
|---|---|---|
| One program per prim | a `LunCoProgramAPI` prim with one selected `info:*` implementation arm → `SimComponent`; file-backed sources dispatch by extension | ✅ |
| Wiring (SSP Connection) | a native USD connection on the consumer — `inputs:x.connect = </Other.outputs:y>` → `SimConnection`; same form within a prim and across prims | ✅ |
| Gravity from environment | env publishes `gravity_accel` output (`GRAVITY_SOURCE_CONNECTOR`); the model connects `inputs:g` to it | ✅ |
| Many scripts in one world | each owner may have one executable Rhai `LunCoProgramAPI`; different owners remain independent | ✅; duplicate executable programs on one owner are rejected visibly |
| Task state machines | rhai `seq`/`par_all`/`par_race`/`repeat` sequencer + `fn task(me, ctx)` | ✅ |
| Connector/`connect()` Modelica | rumoca flattens `RC_Circuit.mo`, `CascadedRCFilter.mo` | ✅ (verify MSL `LimPID` specifically) |
| Live input retune (no recompile) | port write changes `input Real` next step | ✅ (must be a model **input**, not a `parameter`) |
| Trigger sensor opt-in | apply `LunCoTriggerZoneAPI` to the collider prim | ✅ |
| Generic Avian sensor transitions | `SENSOR_ENTER` / `SENSOR_EXIT`; source is sensor GID, value is moving-body GID | ✅ |
| Named trigger zones (geofence events) | non-empty `lunco:triggerZone="name"` adds `enter:<name>` / `exit:<name>` events | ✅ |
| Model events | Modelica condition output → `LunCoEvent.inputs:trigger.connect` → named telemetry event on its rising edge | ✅ (condition and hysteresis remain solver-owned) |
| Per-instance program config | one typed attribute per key on the program prim — `custom float lunco:param:wmax = 1.05` → rhai `param(me,k,default)` | ✅ (the right answer instead of `name(me)` matching) |
| Emitter identity on events | `TelemetryEvent.source` (sensor/script gid); `wait_for_from(name, src)`, `evt.source` | ✅ |
| On-screen notifications | `ShowNotification` command + rhai `notify`/`notify_kind` + ui overlay | ✅ |
| Native/foreign event → script bus | `App::project_events::<E>(…)`; e.g. keyboard → `key:<KeyCode>` events | ✅ (input wired; network projector pending) |
| Propulsion-derived engine plume | Modelica propulsion/nozzle outputs feed `PlumePhotometry`; USD connects its conservative gas stations, radiative estimate and simulation clock to the WESL volume and local light | ✅ (no script — gas field, light and zero-flow visibility are wired) |

> **Authoring walkthrough:** [`../tutorials/01-lander-rover-mission.md`](../tutorials/01-lander-rover-mission.md)
> builds this entire mission from scratch in USD + rhai + Modelica, exercising
> every mechanism in this table.

For new assemblies, the generic Rhai `model_authoring` facades provide the
authoring checkpoint above this domain composition: call `model_context` for
the exact composed tree, `readiness_report` for an explicit topology/
physicality/mount/connection/control/runtime policy, and `scene_recipe` for
dry placement, terrain, camera, initial-state, route, and program records.
Call `port_graph` before wiring and submit only the typed operations returned by
`wiring_plan`. This keeps Modelica ownership of continuous equations, USD
ownership of structure and connections, and Twin-specific policy in Rhai.
The full call shape is in [`../scripting-guide.md#model-and-assembly-authoring-human-and-ai`](../scripting-guide.md#model-and-assembly-authoring-human-and-ai).

**Conclusion:** "several models / several scripts in the world" needs **no core
change** — it is the SSP one-program-prim-per-domain pattern below. The current
runtime has one `ScriptedModel` slot per ECS owner. If two executable Rhai
program prims target the same owner, USD projection reports the ambiguity and
attaches neither; authors must split ownership or compose the policy into one
program. This prevents order-dependent last-writer-wins behavior.

## Decision 1 — Multi-domain vehicle = one program prim per domain + connections (SSP)

A program is a PRIM with typed ports, and ports connect — the same shape `UsdShade`
gives a shader. Model each physical domain as its **own** `LunCoProgramAPI` under the
vehicle Xform, each naming its own `.mo`, wired through the port surface. This *is* the
FMI/SSP system structure and needs nothing new.

```
def Xform "Lander" (PhysicsRigidBodyAPI …)        # the rigid body (avian ports)
{
    float inputs:force_local_y.connect = </Lander/GNC.outputs:thrust>   # GNC thrust → body

    def Xform "Battery" (
        prepend references = @lunco://components/power/battery.usda@</Battery>
    ) {}

    def Scope "GNC" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @lunco://models/DescentGuidance.mo@
        uniform bool  lunco:program:realtimeSafe = true                 # it drives a force
        float inputs:altitude.connect      = </Lander.outputs:position_y
        float inputs:descent_rate.connect  = </Lander.outputs:velocity_y>
        float inputs:g.connect             = </Environment.outputs:gravity_accel>
        # Consume the battery output at its authored USD path.
        double inputs:engine_enable.connect = </Lander/Battery.outputs:soc_out>
    }
    def Scope "Therm" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @lunco://models/LunCo/Thermal/ThermalMass.mo@
    }
}
```

**Reject "N models on one entity" as the default.** `SimComponent` is one
input/output map; hosting multiple solvers on a single entity would force it to a
keyed multi-instance map and touch the propagation core. One program prim per domain
gives the same composition with zero core change and clean per-domain
identity/telemetry. Revisit only if a need appears that program prims genuinely can't
express.

(The one prim that carries a program *in place*, authoring `info:*` on itself, is a vessel
whose flight-control system is its airframe — its `inputs:` are the control surface the
stick writes.)

### Domain coupling: causal across, acausal within

**One network root per solver graph; cross-domain coupling is causal; acausal
(`connectors:`) stays inside a domain.**

A network root with `CollectionAPI:components` compiles to ONE generated composite
Modelica root. The synthesizer emits one child unit per connected graph component
inside that root. Acausal `connectors:<name>.connect` edges become
`connect(a.<name>, b.<name>)` inside one child unit — they cannot span two generated
units. So a wire between
an electrical `Pin` and a thermal `HeatPort` must never be acausal: it would
either fail to compose (different names) or compile to an invalid
`connect(Pin, HeatPort)`. Cross-domain coupling is therefore always a causal
`inputs:`/`outputs:` wire, routed at runtime as a `SimConnection` — exactly the
FMI/SSP scalar-exchange contract.

This is why the rover's electrical network is owned by the rover root while the thermal domain is a separate scope:
- The rover root — Battery + motors, acausal `connectors:p` (Kirchhoff current)
  solved together. Its members retain ownership of their solved outputs.
- `Scope "Thermal"` — heat loads + masses + radiators, acausal `connectors:port`
  (heat balance) solved together; consumes `inputs:motor_heat_*`. If the authored
  thermal graph has independent banks, the thermal synthesizer emits one composite
  root with one generated unit per bank; the asset does not duplicate Scope shells.
- **The cross-domain wire names the real producer:** Thermal connects each
  `inputs:motor_heat_*` directly to the corresponding motor's `outputs:heat`.
  The generated-network member-output resolver maps that USD address to the
  electrical solver's declared output. A root forward is only appropriate when
  the assembly intentionally publishes a public boundary for scripts or
  external consumers; it must never hide the producer from another solver.

Separate network roots are separate solver participants and run in parallel
worker lanes. Programs whose outputs drive only rendering (plume photometry,
nozzle glow) therefore live in their own presentation roots beside the physics
root they observe, one root per independent group. A presentation root reads
physics through its own `inputs:` boundary with the ordinary one-step causal
coupling, and nothing physical reads it back. The Griffin Twin's
`MainPropulsion` and `MainEnginePresentation/EngineNN` roots follow this rule;
`lunco://scripting/tools/network_boundary` plans the boundary routing.

Connector domains are not inferred from USD property names. The resolved
Modelica connector declarations own their types, flow variables and stream
variables; generated `connect()` equations and the compiler's structural/type
checks reject incompatible or unbalanced units. This avoids duplicating
Modelica semantics in a filename list or a type-specific USD capability. See
`docs/architecture/reviews/2026-07-30-rover-domain-layering.md`.

The one exception is a model that genuinely couples two domains in one DAE
(`ThermostatHeater`, with both `Pin elec_port` and `HeatPort thermal_port`): it
lives in the domain that owns its switching state (electrical — it is a bus load)
and publishes the result causally into the other.

## Decision 2 — One canonical input-write path (collapse API onto ports)

Every public mutation now uses the existing command/port substrate:

- `SetModelInput` is a reflected Modelica command owned by the UI-free core;
  live API callers select a runtime participant by stable `target_gid`, while
  workbench callers select an editor document with `doc_id`. External
  live-session `SetModelInput` commands and local Modelica canvas writes enter
  the bounded session-input queue for the next fixed tick. The ordered
  Modelica commit uses the existing port-first helper; the acknowledgement
  returns the target,
  correlation, producer kind, optional stable producer id, and admission stamp.
  Editor-only models keep immediate writes; Simulation-clock Rhai writes
  remain derived behavior in their authored evaluation pass.
- `SetPorts` / wires / Rhai `write_ports()` → `PortRegistry::write_port` →
  `SimComponent.inputs`. Rhai `set(id, "Component.field", v)` is only the
  separate host-local reflected component/resource tuning surface; it never
  writes a port.

`sync_modelica_inputs` copies `SimComponent.inputs → ModelicaModel.inputs` **every
tick**, so writing `ModelicaModel.inputs` directly is **clobbered** within one
frame on any cosim'd entity. `SetModelInput` and the scalar-port APIs use the
shared port owner instead. The embedded script's `set_input(...)` is not a
registered Rhai verb.

The `PortRegistry` remains the single write surface for cosim entities:

1. Live `SetModelInput` uses the co-simulation layered-input owner before the
   registry commits the effective input. Controller/program precedence follows
   [the shared input contract](22-domain-cosim.md). A standalone document uses
   its registered Modelica input backend, whose state is `ModelicaModel.inputs`.
2. Rhai `set()` uses the same `PortRegistry` for scalar co-simulation names and
   has no second input API. Its reflected component/resource path is explicitly
   host-local tuning, not a competing authoritative input channel.
3. Net: `SetModelInput`, `SetPorts`, scalar-port Rhai `set()`, Python, and wires
   all converge on `SimComponent.inputs` for co-simulated entities → the cosim
   value *is* the value everyone sees → no clobber, one source of truth. The
   MCP `set_input` accepts a live participant's stable `target_gid` or an
   editor document's `doc` and preserves the same admission and validation.

This keeps the cosim propagation core untouched (per "don't rewrite the core") and
matches the existing "one canonical form" principle.

## Decision 3 — Scenario as a first-class USD concept

A *scenario* = a USD scene that bundles: the vehicles (referenced assets), the
cosim wiring, **per-vehicle behavior scripts**, and **one orchestration script**
that runs the mission state machine + objectives.

Introduce a typed scenario root so tooling can recognize it:

```
def Scope "Scenario" ( kind = "component" )
{
    custom string lunco:scenario = "rover-surface-ops"

    def Scope "Mission" (prepend apiSchemas = ["LunCoProgramAPI"]) {                                     # orchestration
        uniform asset info:sourceAsset = @scenarios/rover_surface_ops.rhai@
        # …or author the state machine in place:
        # uniform token info:implementationSource = "sourceCode"
        # uniform string info:sourceCode = """ … """
    }
    # objectives as child prims or typed attributes:
    #   drive_to_rock(target, radius) · capture_photo() · hold_thermal(band) …
}
```

- **Orchestration script** (rhai) owns phases via the sequencer: `descend →
  landing-transition-join → deploy → handover → task_1 … task_n`, advancing on
  authored event projections and port-read predicates (altitude, joint presence,
  battery SoC, distance-to-target, temp). A landing join is explicit: it waits for
  engine cutoff and flight handoff from the GNC plus physical touchdown from the
  airframe, with source-qualified event waits.
- **Per-vehicle scripts** own local behavior (lander manual-flight assist, rover
  autonomy helpers).
- **Objectives / scoring** are rhai predicates over ports — no new engine, reuse
  the sequencing/ConOps direction (timeline + rhai = exec).

## Decision 4 — Lander GNC: reuse MSL `LimPID`, gravity from env, gains live

- Control law: `Modelica.Blocks.Continuous.LimPID` (chosen). Connector flattening
  is proven in-tree; **smoke-test `LimPID` specifically**, keep the flat-equation
  law in `DescentGuidance.mo` as the guaranteed fallback.
- **Gravity is an `input g`** wired `gravity_accel:g` — never hardcode 9.81 (lunar
  g ≈ 1.62). The env feed is position-correct.
- **Gains + set-point are `input Real`** (`kp,ki,kd,target_altitude,manual,
  manual_throttle,engine_enable`) so they retune live via the port (Decision 2).
- **Anti-windup**: integrate only within a band of the set-point and while armed,
  so the 30 m descent error can't wind the integral to garbage.
- **Manual override**: `manual=1` (player holds Space) selects
  `manual_throttle*max_thrust`; release → PID resumes. The descent is auto;
  handover is the same model, no runtime model-swap.

## Resource models for the progressive tasks

All three ship. The remaining work is **wiring them onto a rover in a gameplay
scene** and gating tasks on their ports — not authoring the maths.

| Budget | Model | Wires |
|---|---|---|
| Energy | `LunCo/Electrical/Battery.mo` (+ `SolarPanel`, `SolarChargeController`, `Pin`) — one acausal bus | pins `connect()`-ed inside one model; only signals cross as USD ports |
| Thermal | `LunCo/Thermal/ThermalMass.mo` (+ `ThermalConductor`, `Radiator`, `ThermostatHeater`) | env flux → mass → heater load |
| Bandwidth | `CommsLink.mo` (range → data-rate → buffer) | rover↔lander range → link |

## What remains

- **Wire the resource models onto a rover** as sub-prims and gate progressive
  tasks on their ports. The models exist; no gameplay scene consumes them yet.
- **MSL `LimPID` swap.** The shipped GNC (`DescentGuidance.mo`) is a flat
  velocity-scheduled law. `Modelica.Blocks.Continuous.LimPID` is the intended
  replacement; connector flattening is proven in-tree, but `LimPID` itself needs
  a smoke test first, and the flat law stays as the guaranteed fallback.

## Non-goals / explicitly deferred

- N solvers on one entity (use sub-prims).
- Rewriting the cosim propagation core or rhai port verbs.
- A bespoke objective/scoring engine (rhai predicates suffice).

### Terminal physics faults and loading progress

Terminal native physics faults keep integration held and release the transient
physics-loading progress entry. A fault remains visible through the runtime
fault owner rather than an indefinitely running scene load. The focused
regression is `terminal_fault_retires_physics_loading_progress`.

### Physical wheel material ownership

The shared USD material reader resolves a bound `Material` carrying
`PhysicsMaterialAPI`, retaining static/dynamic friction, restitution and combine
modes. Both initial physical-wheel projection and live resynchronization reuse
that reader and projector. Such a material selects native rigid contact;
`SharedTireContact` and `JointedWheelTire` are absent together. Without a bound
physics material, the physical-wheel realization uses the authored vehicle tire
curve with the suppression marker. Raycast tire forces retain their existing
curve contract. Standard wheel/tire/suspension attachment endpoint validation
is unchanged. This is LunCoSim's realization of the authored USD data, not a
claim to reproduce the NVIDIA vehicle solver.

`QueryPhysicsState` exposes continuous collision activation and each collider's
explicit native body relationship, including whether that body is the queried
body and its USD identity. These read-only facts distinguish shape presence from
ownership through the actual engine relationship.

USD reset-stack detachment runs after child admission within the visual
projection set, before specialized simulation projection can consume a pose.
The physical-wheel split removes only the analytic cylinder's mesh-axis basis
from the body transform, retaining the authored rigid-body orientation. The
visual child carries that geometry basis once. This preserves rotated initial
states and keeps the hinge and collider in the same body frame.

The solved joint torque boundary stores its explicit vehicle command-surface
entity. Brake readers use that owner directly; transform-stack resets may
legitimately detach a wheel or carrier from the vessel's ECS transform tree.
Mechanical or rendering ancestry must not select the command source.
