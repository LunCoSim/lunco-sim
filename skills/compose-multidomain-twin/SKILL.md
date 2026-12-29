---
name: compose-multidomain-twin
description: >
  Compose complete multi-domain LunCoSim Twins: USD structure and wiring,
  Modelica subsystem dynamics, cosimulation, and Rhai mission behavior. Use when
  building a lander, rover, spacecraft, or fleet; wiring a Modelica model to a
  USD body; connecting GNC, propulsion, power, or thermal domains; or packaging
  a scenario as a Twin. Before designing, audit existing capabilities and the
  closest production exemplar. The skill covers Twin manifests, one program
  prim per domain, generated network roots, native USD connections, port wiring,
  scenario orchestration, Twin-owned SysML requirements/verification, and the rule that vehicles are authored USD assets,
  not Rust structs. It also covers PortRegistry ownership and environment-owned
  gravity. See docs/architecture/33-spacecraft-modeling.md and
  docs/architecture/34-scenario-and-multidomain.md.
---

# Composing a multi-domain Twin

A full mission layers cleanly — never blur the layers:

| Layer ("…") | Owns | Lives in |
|---|---|---|
| **Structure + wiring** ("what") | bodies, colliders, mass/inertia, joints, topology, program prims, port connections | **USD** (authored) |
| **System intent + acceptance contract** | parts/ports/connections, requirements, satisfy/verify traceability | **SysML v2** (enabled by default in the production app/core/server) |
| **Subsystem dynamics** ("how a part behaves") | thrust, propellant, battery, thermal, controllers, step-by-step balances | **Modelica** (cosim); Rhai sets its inputs and sequences it |
| **Substrate + behavior library** ("the laws") | solver, force/joint/port plumbing, parameterized wheel/suspension/friction | **Rust** (reusable, never bespoke) |

> **Rust ships parameterized behaviors; it never hardcodes a vehicle.** A 6-wheel
> rover is a USD file, not a Rust struct — the physics/materials philosophy applied
> to whole vehicles.

**Who computes what.** Rust owns rigid-body kinematics and dynamics — bodies,
colliders, contacts, joints. Modelica owns everything else that evolves: thermal,
electrical, propulsion, structural. Modelica reaches physics through cosim ports,
and may also carry GNC or flight-software math (an equation is an equation); what it
must never become is a second physics engine. A model that updates once a step,
hour or day is still Modelica when it carries state or has units; Rhai chooses
its inputs, sequences it and formats its outputs (see
[Models of the simulated system are Modelica](../rust-rhai-modelica-boundary/SKILL.md#models-of-the-simulated-system-are-modelica)).
SysML owns requirement intent and traceability; Rhai observes the composed stage
and emits the executable verdict.
Rhai is the default scenario backend. Python is optional and is not part of the
normal Twin workflow.

For mission-level work, apply the generic
[mission and engineering quality gates](../interactive-component-authoring/references/mission-engineering-quality.md)
before composing domains. Establish the ConOps and operating modes, allocate
requirements and interfaces down the product tree, choose fidelity by intended
use, and define nominal, off-nominal, and recovery scenarios. Verify detached
components before integration, validate the integrated Twin against ConOps, and
baseline the exact sources, clocks, solver settings, and seeds used for each
evidence run.

## Start with a capability and exemplar audit

Before authoring a new vehicle, domain, controller, or Rust mechanism, inspect the
target checkout and the repositories that supplied the request. Separate what is
already implemented from what is merely not yet composed for this mission.

1. Identify the actual runtime checkout and the mission/research repository. Do
   not transfer a gap from one repository to the other without checking the
   target checkout.
2. Inventory `assets/vessels/`, `assets/components/`, `assets/models/`,
   `assets/scenes/`, and `assets/scenarios/` with `rg --files`.
   For a plant, factory or ISRU process, start from `assets/models/LunCo/Process/`
   and [`author-modelica-system`](../author-modelica-system/SKILL.md).
   When another Twin already has the part, use it through
   [`[[dependencies]]`](../../docs/architecture/13-twin-and-workflow.md#twins-use-other-twins)
   instead of copying it.
3. Select the closest **production** exemplar: read its reusable asset, its
   composing scene, and its authored test. A tutorial or demo may explain an
   idea but is not automatically the production contract.
4. Write a small private matrix before editing:

   | Question | Answer |
   |---|---|
   | Generic mechanism already exists? | yes/no + source path |
   | Closest reusable exemplar? | asset + scene + test |
   | Mission-specific authoring missing? | USD/Modelica/Rhai/data |
   | External dependency required? | yes/no + explicit scope |
   | Runtime evidence available? | parse/compile/readiness/behavior/visual |

5. Classify the work as an engine substrate, reusable asset, mission assembly,
   external dependency, or evidence gap. Only an engine-substrate result justifies
   a Rust change. If a generic mechanism and exemplar already exist, compose and
   parameterize them first.

This audit is a decision aid, not a new persistent runtime registry. Keep the
final ownership and parameters in the existing USD, Modelica, Rhai, and Twin
contracts.

### Check Twin-wide names before loading

Run the explicit namespace pre-flight after adding a source root, tool library,
shader, or referenced USD asset:

```rhai
query("ValidateTwin", #{path: "/work/rover-twin", policy: "error"});
```

Retain the returned `operation_id` and poll `ValidateTwin` with only that ID.
Read `ready.report`; `failed.diagnostic` is terminal. `report.scenes` holds
the `ValidateAsset` report of every loadable scene, and a scene error fails the
Twin report. Mounted browser callers
use the current assigned `twin://<authority>` instead of a native folder. See
[validate-assets](../validate-assets/SKILL.md#api--against-a-running-luncosim).

The inspector reports only collisions in the same resolver scope and includes
every owner/source so the repair is made in the authored Twin. `RunLint` can
run the same check against the active Twin with
`cmd("RunLint", #{scope: "twin", policy: "warn"})` on native or a mounted
browser Twin. Retain its queued lint revision and inspect `GetDiagnostics` for
the actual ready/failed scope. Source failures fail that scope regardless of
collision policy, and retirement cancels its exact preparation. Keep resolver policy in
`assets/scripting/policy/lint_twin.rhai`; do not add a Rust-side rename,
silent precedence rule, or duplicate namespace registry.

### Physics ports vs sensors — pick the wrong one and you author a bug

| | Physics ports | Sensors |
|---|---|---|
| There because | the body/collider EXISTS | you AUTHORED an instrument in USD |
| Ports | `position_*`, `velocity_*`, `contact`, `contact_force` | `range`, `accel_*`, `spec_force_*`, `contact` |
| Adds | nothing — ground truth | mount offset, range limits, out-of-range mode, noise, failure |
| Wire to | **physical parts** — struts, dampers, structure | **flight software** — GNC, OBC, autopilot |

A physical part reads PHYSICS: a strut's glow takes the `force` port off its own
prismatic joint, because a leg carries load when the ground pushes on it — not when
an instrument says so. Flight software reads SENSORS, because a computer knows only
what its instruments report: `DescentGuidance` reads the altimeter *with* its mount
offset and `rangeMax`, not the true height.

Backwards costs real bugs. An altimeter's datum sits above the pads, so gating a strut
on it forces a hand-copied constant to restate that offset, and the legs light before
touchdown. **When a constant in a `.mo` exists only to translate between two prims'
positions, the wire is wrong.**

**A real instrument and its simulation share one boundary.** An external
device (an Arduino over serial, a bench rig) writes a Modelica boundary's
inputs through `SetPorts` (for a board that prints text lines, use the
`serial_feed` tool, which needs no external program); its consumers read the boundary's outputs. Put the
simulated instrument chain behind that same boundary and select it with one
authored input, so consumers and the bridge stay unchanged when the source
flips. Keep the bridge transport only: it writes what the device emitted
(raw frames, a frame counter, receipt time), and the boundary's model owns
calibration and feed health for both sources, so the rules exist once.
`LunCo.Sensors.SoilProbe.ProbeFeed` is the worked example: soil, sensing
element, A0 voltage, sketch and serial-bridge layers, with missed/stale fault
inputs and calibration authored as prim parameters, gated by
`assets/scenes/tests/soil_probe_feed.usda`.

**A sprung mechanism belongs to the SOLVER, not to a domain model.** A landing
leg's passive shock absorber is a `PhysicsPrismaticJoint` with standard
`PhysicsDriveAPI:linear` coefficients and the narrow
`PhysicsDriveAPI:linear` coefficients. The native Avian prismatic joint is the
sole axial mechanism in the existing substep solver, and its stroke and
reaction are the joint's own `displacement` and output-only `force` ports. Do
not write a `.mo` for the spring and do not animate it from Rhai: Modelica earns
its keep where a domain equation has no solver already integrating it.

Sign is a property of the joint. `force = stiffness * (targetPosition -
displacement)` makes the reaction opposite in sign to the displacement, so a
compressed strut reads NEGATIVE displacement and POSITIVE force, and the axis
points the way the strut extends. Author it once in `physics:localRot0`; never
correct it downstream in a wire's `lunco:factor:`, which is a unit conversion.

**A sensor reads physics; it never re-derives it.** The touchdown switch and the
collider contact ports share one computation (`avian::contact_of`). Two copies are
free to drift, and nothing in the log says which one you are looking at.

**No per-tick computation.** Prefer an on-demand port read over a mirror component
kept in step by a sync system, and `Changed<T>` over an unfiltered system. Never
per-tick work in rhai — except in a rhai *test*, where stepping is the point.

## Attach a program through the shared contract

Use `AttachProgram { doc_id, spec }` for a new Modelica participant. Python is
an optional `python`-feature integration and should be used only when the Twin
explicitly requires it; it is not the normal scenario backend. For Twin-owned
requirements and verification cases, use
[`sysml-requirements`](../sysml-requirements/SKILL.md) rather than adding
requirement metadata to a program prim.
The command validates the source path and explicit scalar interface, then
authors the `LunCoProgramAPI` child, defaults, and native USD connections as one
journal/undo change set. The Models palette and the `assembly_edit` Rhai tool
call this same command; do not add a marker component or a source-specific Rust
path.

```rhai
assembly_edit::attach_program(doc, #{
    edit_target: "@root@",
    host_path: "/Lander",
    name: "Guidance",
    source_asset: "lunco://models/DescentGuidance.mo",
    inputs: [assembly_edit::program_input_connection("altitude", "/Lander.outputs:position_y")],
    outputs: [assembly_edit::program_output("force_y", ["/Lander.inputs:force_y"])],
    realtime_safe: true,
});
```

Every input has one authored default or one USD connection. Every output names
its consuming USD input properties. An empty contract is source-only and must
be completed before `ListPorts`, `CosimStatus`, or force exchange can prove a
running participant. Use `@root@` for persistent scene content and
`@runtime@` only when a live overlay is the explicit intent.

This skill is the *assembly* layer over the single-domain skills:
[`build-usd-scene`](../build-usd-scene/SKILL.md) (author the scene),
[`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md) (a vessel's GNC),
[`author-scenario`](../author-scenario/SKILL.md) (behaviour),
[`run-modelica`](../run-modelica/SKILL.md) (the `.mo` models),
[`inspect-simulation`](../inspect-simulation/SKILL.md) (verify the chain).
For reusable builders, component lints, and live typed-operation helpers, use
[`author-rhai-tool`](../author-rhai-tool/SKILL.md).
For architecture decisions and standard-schema checks, read
[`luncosim-architecture`](../luncosim-architecture/SKILL.md). It is the gate
against special-case Rust, duplicate USD vocabulary, and compatibility paths.

## Use the generic assembly checkpoint

For a new rover, lander, or multi-domain scene, use the shared Rhai
`model_authoring` facade before composing domain-specific policy:

1. `model_context(doc, root, edit_target)` reads the complete composed tree and
   preserves its generation.
2. `readiness_report(doc, root, edit_target, policy)` combines the explicit
   topology, physicality, mount, connection, control, and runtime checks.
3. `scene_recipe` returns dry references, terrain, camera, initial-state, route,
   and program records.
4. `port_graph` and `wiring_plan` discover and validate standard USD
   `inputs:`/`outputs:`/`connectors:` endpoints before typed `SetConnection` ops
   are reviewed.
5. `publish_component` validates a reusable component and returns an explicit
   Save-As plan.

A connection joins ports of the same declared scalar type. When a `double`
source (rigid-body ports, most program outputs) must feed a reusable component
that declares `float` ports, or the reverse, route it through
`lunco://components/interfaces/single_precision.usda` or
`double_precision.usda` (`LunCo.Interfaces.PrecisionBoundary`, four channels).
The boundary names the precision change in USD and stops the simulation when a
value leaves the single-precision range; never redeclare the consumer's port
type or connect across types. Crater Cup's Kestrel altimeter is the exemplar.

Keep vehicle manifests, limits, and mission thresholds in the Twin's Rhai
package. The facades do not create a Modelica compiler path, a vehicle schema,
or a Rust builder. See the [scripting guide](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai)
for signatures and apply boundaries.

## Componentized vehicle workflow

For inspectable subsystem topology and diagram delivery, read
[Usable USD system models](references/inspectable-usd-systems.md) before choosing
component and solver boundaries. Apply its acceptance evidence to the installed
assembly, not only the reusable parts.

Build a vehicle as a small set of contracts, not one monolithic USD file. Put
each independently reusable, articulated, or domain-owning subsystem in its
own component boundary when it has a local frame, mount interface, mass or
collision owner, parameters, or a useful independent test. Typical boundaries
are an egress mechanism, landing leg, solar array, avionics package, payload
adapter, and propulsion/attitude network. Keep one-off visual trim in the
assembly when splitting it would add no reusable contract.

For each component, define its topology, frame/datum, known requirements and
limits, and Rhai requirement test before composing it. Use the live headful
Editor to author the component with typed USD operations, inspect and
screenshot it, and run its boundary tests in the same runtime session. Then
assemble through explicit references, host joints, collections, and native
connections, and run a second integration suite for counts, placement,
clearance, reference targets, joint endpoints, and cross-domain wires. A
component pass is not an assembly pass.

For a repeated parametric component, use the dynamic
`assembly_builder::component_bundle_facts`/`component_bundle_plan` pair to
keep visual geometry, collision ownership, mass/inertia, dimensions, mount
frames, and actuator endpoints in one validated contract. Keep deployment
policy and mission values in Twin-owned Rhai/USD; the bundle does not create a
Modelica participant, guess a physics joint, or add a vehicle-specific Rust
schema. Add explicit typed body/joint or socket plans at the assembly boundary,
then verify both the component contract and the composed Twin.

Keep the detail level at contract fidelity: standard USD primitives are enough
for silhouettes, mounting envelopes, colliders, and tested interfaces. Add
meshes or parametric detail only when it changes a requirement or the visible
identity. Never flatten a referenced component into the assembly merely to
avoid authoring its own contract. If a typed USD gap prevents creating a
variant set, replacing a reference list, or authoring required metadata,
report the Rust/typed-editor gap instead of using duplicate hidden geometry.

## The Twin (on-disk mission unit)

A **Twin** = a folder + a `twin.toml` manifest that owns a default USD scene:

```toml
name = "luncosim"
version = "0.1.0"
description = "…"
[usd]
default_scene = "crater_cup.usda"   # active stage on open when default-scene loading is enabled
```

Everything the mission needs lives under that folder: the scene, referenced
vehicle assets, `.mo` models, `.rhai` scenarios. Open the Twin and the default
scene loads when the effective default-scene setting is enabled. See
`docs/architecture/13-twin-and-workflow.md` for scoped overrides.

Keep interactive stages in `scenes/` and verdict fixtures in `scenes/tests/`,
paired with `scenarios/tests/` observers. Declare both directories in
`[usd].scenes` (for example `["scenes/*.usda", "scenes/tests/*.usda"]`).
The Rhai-authored Scenarios menu lists interactive scenes under **Library**
and Twin scenes directly under each Twin's name. Twin test scenes stay in that
Twin's **Test Scenes** submenu; **Settings → Sim Core** controls only **Library
tests** through `AssetVisibilitySettings`. Use explicit paths or narrow globs to curate each Twin's scene list.
Update verification registry paths and runners when relocating a fixture,
and preserve its asset dependencies through typed USD document operations.

### Reuse the closest working composition

Copy the *composition shape* through USD references; do not copy a whole example
into a new bespoke implementation. Preserve the exemplar's ownership, network
roots, input/output contract, lifecycle, and test pattern. Override geometry,
parameters, initial conditions, and mission policy in the new asset or scene.

For Modelica, first compose existing component classes through USD and the
generated network wrapper. A new vehicle-level `.mo` is justified only when the
required equations or public interface are absent. Do not create one file per
mission domain merely to rename existing `LunCo.*` classes.

## Decision 1 — a multi-domain vehicle is one program prim per domain + connections (SSP)

A program is a PRIM, not an attribute on the thing it drives — the same reason a
`UsdShade` shader is a prim: it has typed ports, and ports connect. Model each physical
domain as its own a `Scope` applying `LunCoProgramAPI` under the vehicle Xform, each naming its own `.mo`,
wired through the port surface. This *is* FMI/SSP — no new machinery.

```usda
def Xform "Lander" (PhysicsRigidBodyAPI …, CollectionAPI:components) # body + network root
{
    float inputs:force_local_y.connect = </Lander/GNC.outputs:thrust>   # GNC thrust → body force

    def Xform "Battery" (
        prepend references = @lunco://components/power/battery.usda@</Battery>
    ) {}
    uniform token collection:components:expansionRule = "explicitOnly"
    prepend rel collection:components:includes = [</Lander/Battery>]

    def Scope "GNC" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @lunco://models/DescentGuidance.mo@
        uniform bool  lunco:program:realtimeSafe = true                 # it drives a force
        float inputs:altitude.connect     = </Lander.outputs:position_y>
        float inputs:descent_rate.connect = </Lander.outputs:velocity_y>
        # Consume the battery output at its authored USD path.
        double inputs:engine_enable.connect = </Lander/Battery.outputs:soc_out>
        float inputs:g = 1.62                                           # only if the Modelica contract declares a runtime input
    }
    def Scope "Therm" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @lunco://models/LunCo/Thermal/ThermalMass.mo@
    }
}
```

The electrical network is the explicit `CollectionAPI:components` collection on
the assembly root. It does not need a domain-named child or an `inputs:load` wire. `Battery.mo` exposes a
`Pin`, and a pin carries a `flow` variable — the current is the circuit's answer,
not a number anyone writes in. Wire a physical bus by `connect()`-ing pins inside
one Modelica model; only *signals* (a throttle, a setpoint, a temperature reading)
cross as USD port connections. See
[54 — The Electrical Domain](../../docs/architecture/54-electrical-domain-and-modelica-libraries.md).

A wire is a native USD connection, authored on the prim that CONSUMES the value. **Do
not** host N solvers on one entity — that forces `SimComponent` to a multi-instance map
and touches the propagation core. One program prim per domain gives the same composition
with zero core change and clean per-domain telemetry.

For pressure-fed engines, reference
`lunco://components/propulsion/pressure_fed_engine.usda` and explicitly include
its `FuelValve`, `OxidizerValve` and `Chamber` paths in the parent network's
collection. USD owns both tank-to-valve and valve-to-chamber connections;
Modelica owns the component equations. Keep one propulsion solver, bind health
to both valves, and retain chamber-to-actuator/plume/thermal wiring. Verify the
installed topology and the owning Twin's engine-out and propellant-starvation
verdicts through the production runtime.

### Acausal networks and solver boundaries

There are two different meanings of multidomain:

```text
acausal components inside one generated Modelica root       supported
acausal edges between separate runtime solver participants  require fusion
```

One `CollectionAPI:components` root is one generated Modelica participant and
one public boundary. The synthesizer may emit several connected units below
that root; those units are Modelica structure, not extra ECS entities. Keep
`Pin`, `HeatPort`, `FluidPort`, `Flange`, and other conservation connectors
inside the root that solves them.

Generated member diagrams carry each connected port's declared Modelica type
into the Rhai synthesis policy. Use those source types to group and label
electrical, thermal, propellant, and other connector networks. Keep physical
connector edges as Modelica `connect()` equations. Preserve scalar causal
bindings and equality equations, and draw directed orthogonal lines from the
same causal-link facts. Bundle each source/target component pair into one line,
route high-fanout sources and shared external inputs through trunks, and keep
local input captions short. Keep exact variable names in the generated equations. A shared power rail is only
appropriate for an electrical `LunCo.Electrical.Pin` network.

Across separate roots, use typed scalar causal USD connections. A one-step or
macro-step boundary is an explicit coupling choice, not an acausal `connect()`.
If zero-delay bidirectional feedback is physically required, synthesize the
coupled components into one Modelica root and solve one DAE. Do not fake a
cross-root algebraic connection with a Rhai loop, a duplicated state, or a
hidden fallback. Automatic island fusion is a future capability, not a reason
to redesign a working MVP.

### Keep presentation-only programs out of physics networks

Every member of a generated root is evaluated at every integration stage of
that root's solver. A program whose outputs feed only rendering (plume
photometry, nozzle glow, light colour, flow phase) must not be a member of a
physics network: it multiplies the physics solver's cost on the critical path,
and its states join that solver's error control. Author it in its own
`CollectionAPI:components` root beside the physics root, with the USD
hierarchy matching solver ownership (for example `Lander/MainPropulsion` and
`Lander/MainEnginePresentation/EngineNN`). Check the direction first: a
program is presentation-only when no physics member, force actuator, mass
port or control input reads its outputs.

- Give mutually independent presentation groups (one per engine or jet) their
  own roots. The worker solves separate roots in parallel lanes; one large
  presentation root becomes the new critical path.
- A member's causal input from outside its collection must enter through the
  root's `inputs:` boundary; the projector rejects a direct cross-network member
  read. `lunco://scripting/tools/network_boundary` plans that routing:
  `route_external_inputs_plan(doc, edit_target, root, members, boundary_name)`
  authors one root input per distinct producer and retargets the members; the
  caller's closure chooses the boundary names.
- The root input names the real producer. A member output of another generated
  network resolves through that network's wrapper alias, which exists only
  for outputs declared directly by the member's Modelica class. An output
  inherited through `extends` (for example `PressureFedCombustionChamber`'s
  `thrust_n`) has no alias; read the producer network's published root output
  instead. The wiring pass reports such an unaliased read as an error.
- Presentation reads physics with the usual one-communication-step causal
  coupling. That is acceptable only because nothing physical reads it back.

The Griffin Twin's `griffin_propulsion_builder` is the worked example.

A vessel's OWN flight-control system is the one exception to the child prim: it is not
separable from the airframe (its `inputs:` are what the stick talks to), so the vessel
prim applies `LunCoProgramAPI` in place — see
[`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md).

## Decision 2 — the PortRegistry is the ONE input-write path

`SetModelInput` uses the shared `PortRegistry` for a declared live input port;
`SetPorts`, Rhai `set(id,name,v)`, Python, and wires use the same port owner.
External live-session `SetModelInput`, external API/direct/non-Simulation Rhai
`SetPorts`, and live port-inspector writes to stable scene targets enter the
bounded session queue and reach that port at their admitted fixed tick. External `SetPorts` callers
supply a stable producer id; Twin Rhai uses its actor identity. Local Modelica
canvas and port-inspector inputs use the local session id. Simulation-clock
Rhai writes remain derived behavior. Co-simulation retains Twin/Lifecycle and
Twin/Simulation Rhai setpoints separately from controller writes: controller
holds take precedence while active, and authored program setpoints remain
underneath them.
External `ReleasePort` and `ReleaseControl` commands use the same stable
producer and fixed-tick admission contract. `ReleaseControl` clears local
setpoint holds without writing replacement values. `ControlAuthorityChanged`
queues the internal `ReleaseControlInputs` lifecycle event, which clears
controller-owned holds and held semantic intents at its ordered fixed-tick
commit while preserving authored program setpoints and physics state. A
disconnected controller uses the same lifecycle event. After it, the
[`control.input.release`](../../docs/architecture/hook-policies.md#control-release)
policy chooses the safe setpoints. A
bare editor-only model without a live port keeps its `ModelicaModel.inputs`
owner. On a generated Modelica root that also carries
`InputPorts`, `InputPorts` is the authored public command boundary and therefore
wins for names it declares; the generic bridge mirrors those accepted values
into `ModelicaModel.inputs`. Other propagated model inputs remain on
`SimComponent.inputs`. A direct `ModelicaModel.inputs` write is clobbered within
one frame. Twin Lifecycle setpoints enter the ordered fixed-tick queue with
authored-program ownership; Simulation-clock Rhai writes remain derived from
deterministic scenario evaluation and are applied by that evaluation pass.

Use `SimulateIntent` for a held semantic control and
`SimulateIntentEdge`/Rhai `intent_pulse` for a discrete transition. The latter
publishes one target-scoped `intent.edge` event; Rhai owns the action policy and
Modelica owns continuous state, so the edge must not be translated into a
vehicle-specific Rust write or emulated with two ordered held commands.
API and direct typed callers provide a stable nonzero `producer_id`; actorless
Rhai callers provide one too. Twin Rhai uses its route and stable actor id, so
leave `producer_id` out of scenario commands. Releasing one producer does not
release another. This is live control state, not a durable session replay.

For an operator-facing causal check, keep the edge result `id` and call
`query("CausalTrace", #{target: target, correlation_id: edge.id})`. The
read-only response composes the existing `ControlBinding`, `PortRegistry`, USD
connection/native-joint admission, and `SignalRegistry` facts. It reports
missing/pending stages explicitly and never becomes a second control or
telemetry route.
Externally admitted discrete edges also report the committed scene generation,
effective tick, and per-tick sequence; deterministic Rhai simulation edges
carry no external admission stamp.

Battery empty events use the authored 0.1% usable-storage reserve in
`Battery.mo`; do not replace that physical boundary with Rust actuator policy or
a solver-epsilon comparison.

## Decision 3 — the scenario is a first-class USD concept

A *scenario* is the scene that bundles vehicles (referenced assets) + cosim wiring
+ per-vehicle behaviour + **one orchestration script**:

```usda
def Scope "Scenario" ( kind = "component" )
{
    def Scope "Mission" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @scenarios/rover_surface_ops.rhai@
        # Keep production mission logic in the referenced source asset.
    }
}
```

- **Orchestration** (rhai): phases via the sequencer (`descend → touchdown →
  deploy → handover → task_1…`), advancing on **port-read predicates** (altitude,
  joint presence, SoC, distance, temp).
- **Per-vehicle** scripts: a a `Scope` applying `LunCoProgramAPI` child prim on the vehicle for local
  behaviour (flight assist, autonomy helpers) — delete the prim and the behaviour goes
  with it.
- **Objectives / scoring**: rhai predicates over ports — no new engine.

## Recipe

1. **Audit:** inventory the target checkout, choose the closest production
   exemplar, and classify existing capability versus mission authoring.
2. **Twin:** create/pick a folder with `twin.toml` (`[usd] default_scene`).
3. **Reference vehicles:** pull authored assets into the scene (e.g.
   `assets/vessels/rovers/{skid,ackermann}_rover.usda`, a lander) — wheel count,
   params, joints, drive type all come from USD; nothing hardcoded.
4. **Add subsystems per vehicle:** apply `LunCoProgramAPI` to each standalone
   program prim and apply `CollectionAPI:components` to each assembled network
   root. The body carries `PhysicsRigidBodyAPI` plus the force connections. Reuse
   existing component classes and generated-network patterns before adding a new
   `.mo` source.
5. **Wire cross-domain ports** with connections on the consumer
   (`inputs:load.connect = </Lander/GNC.outputs:thrust>`,
   `inputs:engine_enable.connect = </Lander/Battery.outputs:soc_out>`, …).
6. **Add the Scenario prim:** a `LunCoProgramAPI` child naming the orchestration script
   (phases + objectives as port predicates), plus a `LunCoProgramAPI` child on each
   vehicle for its own behaviour.
7. **Open + verify:** load the Twin, then use
   [`inspect-simulation`](../inspect-simulation/SKILL.md) — `cosim_status` to see the
   whole Modelica→physics chain, `read_ports` for specific values, a screenshot to
   confirm motion. Iterate on the `.usda`/`.mo`/`.rhai` (all hot-editable).

Build vertically and keep the last passing stage:

```text
static Twin/readiness
  -> rigid body/contact
  -> one closed control/actuation loop
  -> additional physical networks
  -> deployment/mobility
  -> mission policy and evidence
```

Do not add terrain, several new domains, and a long scenario to an unproven
vehicle at once. At every stage record whether the result is only parsed,
compiled, ready, numerically observed, or visually accepted.

## Drive a scene with reference data

Put weather, soil or other measured data on its own prim with `LunCoDatasetAPI`
and connect its outputs to the models that need them; do not copy values into
`inputs:` or poll a file from Rhai. Prepare the file with a
[`timeseries`](../geo-assets/SKILL.md) entry, name it in
`lunco:dataset:artifact`, and declare one `double outputs:<channel>` per channel
used. For a map, name the `.tif`, declare one output and connect a body's
`outputs:position_x`, `_y` and `_z`, or state a latitude and longitude. For a sensor, set `lunco:dataset:mode = "live"` with
`lunco:dataset:maxAge` and write the values and `sample_time` with `SetPorts`.
Connect or check `outputs:valid` wherever stale data matters. The contract is in
[`22-domain-cosim.md`](../../docs/architecture/22-domain-cosim.md#reference-data-as-a-participant);
the reference scene is `assets/scenes/tests/dataset_participant.usda`.

## Let a model own an orbit

Apply `LunCoOrbitAPI` and `LunCoOrbitStateAPI` to the spacecraft prim and author
`lunco:orbit:body`. Wire `outputs:celestial_time_s` to
`LunCo.Orbits.SecularOrbit`, or also `outputs:celestial_rate` to
`LunCo.Orbits.OrbitDynamics` when thrust or drag acts, and wire the model's
`orbit_time_s`, `position_*` and `velocity_*` back to `inputs:orbit_time_s`,
`inputs:orbit_position_*` and `inputs:orbit_velocity_*`. Do not make the prim a
rigid body or drive `position_*` ports. The contract is in
[`43-orbital-view.md`](../../docs/architecture/43-orbital-view.md); the reference
scene is `assets/scenes/tests/orbit_state.usda`. For power in eclipse, read an
environment probe's `sun_visibility` on the spacecraft. The probe samples the Sun
only while one of its Sun outputs is connected to a consumer.

## Gotchas

- **Don't apply gravity in `.mo`** — `lunco-environment` applies it separately; doing both double-counts.
- **Don't write `ModelicaModel.inputs` directly** — co-simulation sync owns those values each tick. Live `SetModelInput` uses the shared layered-input owner and controller/program precedence.
- **`set_input(me,…)` is not a rhai verb** — inside a scenario use `set(me, "port", v)` (routes through `write_port`).
- **A vehicle is a USD file** — spawn/param it in USD; if you're writing a Rust struct for a specific rover, stop.
- **Unwired algebraic Modelica inputs fold to their default** — see [`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md) for the `der`-feed / wiring fix.
- **Per-domain identity is the point** — one `LunCoProgramAPI` prim per subsystem gives clean per-domain telemetry; don't collapse them onto the body.
- **Do not infer a simulator gap from a mission repository** — check the target
  asset library, source, and production test first.
- **Do not fork a tutorial model as a production controller** — reuse the nearest
  shipped controller and composition scene, then override authored facts.
- **Do not create a monolithic domain model by default** — compose reusable
  Modelica classes through USD and let the generated wrapper own the network.
- **Acausal is not the same as cross-participant** — use `connect()` inside one
  solving root and typed causal signals between roots.
- **Do not add a Rhai sleep after wiring a generated domain island.** USD composition
  defers its boundary edges until the island's `ModelicaModel` publishes the
  runtime contract. Use the readiness query/policy to wait for that stage; a
  compiler-pending endpoint is assembly progress, while an unknown port after the
  contract is terminal is a real authoring failure.

### Declared topology is not a sample

Keep the set of connectable output names separate from the values sampled this
tick. `DeclaredOutputPorts` admits immutable names and a retained structural key
through its constructor; numerical readers consume that key without rehashing
the name inventory. `SimComponent.outputs` records
current samples. An empty codeless `LunCoEnvironmentProbeAPI` asset is valid:
the projection supplies the authoritative environment names, while the
environment domain removes absent samples instead of fabricating zeroes or
retaining stale values. Do not add dummy USD properties or an AntennaTracker
alias to hide a missing declaration. See
[`tutorial-autopilot-and-port-contracts`](../../docs/architecture/tutorial-autopilot-and-port-contracts.md).

For a generated Modelica domain, the complete parsed wrapper output interface—including
topology-derived member aliases selected by the authored synthesizer—is published before USD
telemetry declarations are projected. Keep this lifecycle ordering intact: a compile-pending
wrapper is assembly state, not a missing-port fallback, and live values still come only from
`SimComponent.outputs`. Deferred compile intent coalesces by exact source owner,
participant and class across interleaved participants. A scene participant keeps the class
its USD owner chose: a Compile or Run from a document view may re-apply that class, but a
different class (for example a drilled-in nested network class) is rejected without touching
the running session, and Reset/Restart of a scene participant is rejected because it runs on
the scene clock. Certification still requires the exact admitted construction session.

## Handoff report

When passing a composed Twin to another agent, record the target checkout and
revision, reused exemplar paths, authored files, network roots and boundaries,
assumption status, exact checks, runtime/API evidence, visual evidence, and the
next blocker. State explicitly which claims are source inspection only. Include
the active branch/worktree, preserved dirty changes, production binary and API
port, open document/preview ids, registered tool libraries, exact public
sources, component-to-assembly ownership, the last successful generation, and
the next safe command. Separate preflight, typed projection, runtime, and
visual evidence. Keep the handoff factual and scoped; do not promote
mission-specific assumptions into general skill rules. The handover is not
complete until a new agent can resume without guessing which document, layer,
tool scope, or test runner is authoritative.
