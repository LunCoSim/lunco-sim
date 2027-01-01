---
name: compose-multidomain-twin
description: >
  Compose a complete LunCoSim Twin from existing parts: a lander, rover, spacecraft
  or mission whose USD structure, Modelica subsystems, sensors, controllers and Rhai
  mission work together. Use for "wire this model to the body", "add power, thermal
  or propulsion to my vehicle", "connect a sensor or an Arduino", `twin.toml`,
  `CollectionAPI:components` networks, or handing a Twin to another agent. For
  equations inside one large model use author-modelica-system; for a vessel's flight
  controller, authoring-vessel-controllers; for scene layout only, build-usd-scene.
---

# Compose a multi-domain Twin

| Layer | Owns | Written in |
|---|---|---|
| Structure and wiring | Bodies, colliders, mass, joints, programs, connections | USD |
| Subsystem dynamics | Thrust, propellant, battery, heat, control, step-by-step balances | Modelica |
| Mission | Sequence, inputs, parameters, verdicts | Rhai |
| Requirements | Intent, limits, traceability | SysML |
| Engine | Solver, joints, ports, wheel and friction behaviour | Rust, never one vehicle |

**A vehicle is a USD file, not a Rust struct.** Modelica owns everything that evolves
except rigid bodies, also when it updates once an hour; see
[Models of the simulated system are Modelica](../rust-rhai-modelica-boundary/SKILL.md#models-of-the-simulated-system-are-modelica).

| Need | Read |
|---|---|
| Who may write a port, holds, release, tracing a command | [Ports and control](references/ports-and-control.md) |
| Subsystem graphs and saved views that people can inspect | [Usable USD system models](references/inspectable-usd-systems.md) |
| Vehicle and scenario contracts | [Spacecraft modelling](../../docs/architecture/33-spacecraft-modeling.md), [scenario and multidomain](../../docs/architecture/34-scenario-and-multidomain.md) |
| ConOps, modes, margins, off-nominal cases | [Mission engineering quality](../interactive-component-authoring/references/mission-engineering-quality.md) |

## Recipe

1. **Audit.** In the target checkout look through `assets/vessels/`,
   `assets/components/`, `assets/models/`, `assets/scenes/` and `assets/scenarios/`.
   Choose the closest production exemplar: its asset, its scene and its test. A
   tutorial is not a production contract. Classify each gap as engine substrate,
   reusable asset, mission assembly, external dependency or missing evidence. Only an
   engine gap justifies Rust.
2. **Twin.** Create the folder and `twin.toml`, or start from a working Twin with
   `CreateTwin { path, starter }`: `tank` has a model and a dashboard, `generated` writes
   its scenes with a Rhai tool.
3. **Vehicles.** Reference authored assets. Reuse the exemplar's shape and override
   geometry, parameters and initial conditions; do not copy the files. Use a part of
   another Twin through
   [`[[dependencies]]`](../../docs/architecture/13-twin-and-workflow.md#twins-use-other-twins).
4. **Subsystems.** Add one program prim per standalone domain, and one
   `CollectionAPI:components` root per physical network. Reuse `LunCo.*` classes first.
5. **Wiring.** Author each connection on the consumer.
6. **Mission.** Add the scenario prim with its orchestration script.
7. **Check names**, open the Twin, and verify with
   [`inspect-simulation`](../inspect-simulation/SKILL.md).

Grow in stages and keep the last stage that passes:

```text
static Twin, ready -> body and contact -> one closed control loop
  -> more physical networks -> deployment, mobility -> mission and evidence
```

Do not add terrain, several domains and a long scenario to an unproven vehicle. Record at
each stage if the result was parsed, compiled, ready, measured or seen.

## The Twin folder

```toml
name = "rover-twin"
version = "0.1.0"
[usd]
default_scene = "scenes/surface.usda"
scenes = ["scenes/*.usda", "scenes/tests/*.usda"]
```

Interactive stages go in `scenes/`, verdict fixtures in `scenes/tests/` with observers in
`scenarios/tests/`. See [Twin and workflow](../../docs/architecture/13-twin-and-workflow.md).

After you add a source root, tool library, shader or referenced asset, check names:

```rhai
query("ValidateTwin", #{path: "/work/rover-twin", policy: "error"});
```

Poll with the returned `operation_id`, then read `ready.report` or `failed.diagnostic`. In
a browser use the mounted `twin://<authority>`. Repair a collision in the authored Twin;
never add a precedence rule. See [validate-assets](../validate-assets/SKILL.md).

To verify the whole Twin, run every `[verification]` case, each in its own process:

```bash
"$LUNCOSIM_BIN" test-twin --twin /work/rover-twin --jobs 3 --case-timeout 900   # --case TEXT selects
```

### Write down the model: `docs/MODEL.md`

Update it in the change that alters the model:

- **Frame**: origin, axes, units.
- **What computes what**: one row per model with its file, inputs and outputs.
- **Picture only**: everything drawn that puts no force, heat or mass on anything.
- **Assumptions**: quantity, value, reason. A number has a source or is in this table.
- **How well it matches**: simulated beside measured. Mark tuned numbers: for those, agreement
  shows consistency, not prediction. Name the weakest number.
- **Where it breaks**: limits found by sweeps.
- **Left out**: what a reader might expect and will not find.

Number the sources in `docs/REFERENCES.md`. Add a short `AGENTS.md` to the Twin: a table of part and
owner file, how to rebuild generated layers, how to run the tests, and the rule that a new number
has a source or is a listed assumption. Do not repeat this repository's rules.

## Components

Give a part its own file when it has a local frame, a mount, a mass or collision owner,
parameters, or a useful separate test: a leg, a solar array, a payload adapter, a
propulsion network. Define topology, datum, limits and a Rhai test first. Test the
component, then test the assembly again for counts, placement, clearance, joint endpoints
and wires: a component pass is not an assembly pass.

- Primitives are enough for envelopes, colliders and interfaces. Add detail only when it
  changes a requirement or how people recognise the part.
- Never flatten a reference to avoid writing a contract. Report a missing typed USD
  operation instead of hiding duplicate geometry.
- For repeated parametric parts use `assembly_builder::component_bundle_facts` and
  `component_bundle_plan`. They do not create a joint or a Modelica participant; plan those
  at the assembly.
- `model_authoring` gives `model_context`, `readiness_report`, `scene_recipe`, `port_graph`,
  `wiring_plan` and `publish_component`. See the
  [scripting guide](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).

## One program prim per domain

A program is a prim with typed ports, not an attribute on the thing it drives:

```usda
def Xform "Lander" (PhysicsRigidBodyAPI …, CollectionAPI:components) # body + network root
{
    float inputs:force_local_y.connect = </Lander/GNC.outputs:thrust>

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
        double inputs:engine_enable.connect = </Lander/Battery.outputs:soc_out>
    }
}
```

- Do not put several solvers on one entity. Separate prims give telemetry per domain.
- A vessel's own flight control is the exception: its program sits on the vessel prim. See
  [`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md).
- Attach through `assembly_edit::attach_program`, which uses `AttachProgram`:

```rhai
assembly_edit::attach_program(doc, #{
    edit_target: "@root@", host_path: "/Lander", name: "Guidance",
    source_asset: "lunco://models/DescentGuidance.mo",
    inputs: [assembly_edit::program_input_connection("altitude", "/Lander.outputs:position_y")],
    outputs: [assembly_edit::program_output("force_y", ["/Lander.inputs:force_y"])],
    realtime_safe: true,
});
```

- Every input has one default or one connection; every output names its consumers. An empty
  contract is source-only and never steps. Use `@runtime@` only for a deliberate live
  overlay.
- A connection joins equal scalar types. Between `double` and `float` insert
  `lunco://components/interfaces/single_precision.usda` or `double_precision.usda`. The
  boundary stops the simulation when a value leaves the range. Do not redeclare a port type.

### Several models of one program

A program can carry a detailed and a simple model and change between them while the scene
runs, for example a simple one on autopilot and the detailed one when a person drives.
Rules and events: [doc 14](../../docs/architecture/14-simulation-layers.md#several-clocks-and-fidelities).

```usda
def Scope "Battery" (prepend apiSchemas = ["LunCoProgramAPI", "LunCoProgramModelsAPI"])
{
    uniform asset info:sourceAsset = @lunco://models/LunCo/Electrical/BatteryUnit.mo@
    uniform token lunco:programModels:ownName = "Detailed"
    uniform token[] lunco:programModels:sharedState = ["soc", "temperature_k"]

    def Scope "Simple" (prepend apiSchemas = ["LunCoProgramModelAPI"])
    {
        uniform asset lunco:programModel:sourceAsset = @lunco://models/LunCo/Electrical/BatteryUnitCharge.mo@
    }
}
```

- Give both models the same inputs, the same scene outputs and the shared states, with
  `start` values that are not `fixed = true`.
- Policy in Rhai: `cmd("SelectProgramModel", #{ target: battery, model: "Simple", pin: false })`.
  Choose from simulation state (who drives, distance), never from frame rate or camera.
- A person's choice passes `pin: true`; `UnpinProgramModel` gives it back to policy.
- An accepted command is a request. Listen for `PROGRAM_MODEL_CHANGED` and
  `PROGRAM_MODEL_REFUSED`, or read `query("ProgramModels", #{ api_id: battery })`.
- Working example: `assets/scenes/tests/program_models.usda`.

## Physical networks

`connect()` works only inside one solver:

| Coupling | Where |
|---|---|
| Pins, heat ports, fluid ports, flanges | Inside one `CollectionAPI:components` root |
| Signals between roots | Typed USD connection, one step late |
| Two-way coupling without delay | Put both parts in one root |

One root is one Modelica participant. Do not replace a physical coupling between roots with a
Rhai loop, duplicate state or a fallback; roots are not fused automatically. Current is a
result of the circuit, not an input you write. See
[the electrical domain](../../docs/architecture/54-electrical-domain-and-modelica-libraries.md).

For a pressure-fed engine reference
`lunco://components/propulsion/pressure_fed_engine.usda` and include its `FuelValve`,
`OxidizerValve` and `Chamber` in the parent's collection. Keep one propulsion solver, connect
health to both valves, and test engine-out and propellant starvation.

A new vehicle-level `.mo` is justified only when equations or an interface are missing, not to
rename `LunCo.*` classes per domain.

### Keep presentation-only programs out of physics networks

The solver evaluates every member of a root at every integration stage. A program that feeds
only rendering (plume photometry, nozzle glow, flow phase) slows the physics solver and joins
its error control. First check that no physics member, actuator, mass port or control reads its
outputs. Then give it its own root, such as `Lander/MainEnginePresentation/EngineNN` beside
`Lander/MainPropulsion`.

- Use one root per independent engine or jet. Roots solve in parallel; one large presentation
  root becomes the new critical path.
- An outside input enters through the root's `inputs:`. The projector rejects a direct read of
  another network's member. `lunco://scripting/tools/network_boundary` plans the routing with
  `route_external_inputs_plan(doc, edit_target, root, members, boundary_name)`.
- A member output of another network is readable only when its class declares it directly. For
  an output inherited through `extends`, such as `thrust_n` of `PressureFedCombustionChamber`,
  read the producer root's published output. Otherwise wiring reports an error.

## Physics ports and sensors

| | Physics ports | Sensors |
|---|---|---|
| Exist because | The body or collider exists | You authored an instrument |
| Ports | `position_*`, `velocity_*`, `acceleration_*`, `contact`, `contact_force` | Altimeter: `range_m`, `range_rate_mps`, `range_valid`. IMU: `specific_force_*`, `gyro_*`, `attitude_quat_*`, `sensor_health` |
| Add | Nothing; they are the true state | Mount offset, range limit, noise, failure |
| Wire to | Struts, dampers, structure | Guidance, autopilot, on-board computer |

- Structure reads physics; flight software reads instruments. An altimeter sits above the pads,
  so a strut gated on it reacts before touchdown. **A constant in a `.mo` that only translates
  between two prims' positions means that the wire is wrong.**
- Sensor assets are in `assets/vessels/sensors/`. A sensor reads physics and never computes it
  again.
- A shock absorber is a `PhysicsPrismaticJoint` with `PhysicsDriveAPI:linear`. Read its
  `displacement` and `force` ports. Do not write a `.mo` spring or animate it from Rhai.
  `force = stiffness * (targetPosition - displacement)`, so a compressed strut has negative
  displacement and positive force. Set the axis in `physics:localRot0`; never repair a sign with
  `lunco:factor:`.
- **A real device and its simulation share one boundary.** The device writes a Modelica boundary's
  inputs with `SetPorts` (a serial board that prints lines uses the `serial_feed` tool). Put the
  simulated chain behind the same boundary and select it with one input. The bridge only carries
  data; the boundary model owns calibration and feed health. Example:
  `LunCo.Sensors.SoilProbe.ProbeFeed`, gate `assets/scenes/tests/soil_probe_feed.usda`.

## Mission script

```usda
def Scope "Scenario" ( kind = "component" )
{
    def Scope "Mission" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @scenarios/rover_surface_ops.rhai@
    }
}
```

One script sequences phases on events and port conditions. Vehicle-local behaviour is a child
`Scope` with `LunCoProgramAPI` on the vehicle. Objectives are conditions over ports. See
[`author-scenario`](../author-scenario/SKILL.md). Requirements and verification cases go through
[`sysml-requirements`](../sysml-requirements/SKILL.md).

**A mission in several scenes.** Give each part its own scene, start state and verification case.
Pass the end state to the next scene with `OpenTwinScene`: `start_bodies` (pose and velocity),
`start_parameters` (Modelica parameters) and `start_attributes`. They apply before the first step and
do not edit the document; a value that does not fit is refused. See
[one transition boundary](../../docs/architecture/61-scene-lifecycle-and-teardown.md) and
`assets/scenarios/tests/open_scene_start_values.rhai`. If a part must also start alone from authored
numbers, add a test that compares them with the end of the part before: place, velocity and mass.

## Reference data and orbits

- **Measured data** (weather, soil, a map): a prim with `LunCoDatasetAPI`, the prepared file in
  `lunco:dataset:artifact`, and one `double outputs:<channel>` per channel. For a map name the
  `.tif` and connect a body's `outputs:position_x/_y/_z`, or give latitude and longitude. For a
  live feed set `lunco:dataset:mode = "live"` with `lunco:dataset:maxAge` and write values and
  `sample_time` with `SetPorts`. Check `outputs:valid` where stale data matters. Do not copy data
  into inputs or poll a file from Rhai. Contract:
  [reference data](../../docs/architecture/22-domain-cosim.md#reference-data-as-a-participant);
  example `assets/scenes/tests/dataset_participant.usda`.
- **Orbit from a model**: apply `LunCoOrbitAPI` and `LunCoOrbitStateAPI` and author
  `lunco:orbit:body`. Wire `outputs:celestial_time_s` to `LunCo.Orbits.SecularOrbit`; with thrust
  or drag use `LunCo.Orbits.OrbitDynamics` and also wire `outputs:celestial_rate`. Return
  `orbit_time_s`, `position_*` and `velocity_*` to `inputs:orbit_time_s`, `inputs:orbit_position_*`
  and `inputs:orbit_velocity_*`. The prim must not be a rigid body. Contract:
  [orbital view](../../docs/architecture/43-orbital-view.md); example
  `assets/scenes/tests/orbit_state.usda`.
- **Eclipse**: read an environment probe's `sun_visibility`. It samples the Sun only while one of
  its Sun outputs has a consumer.

## Traps

- **Gravity is not in the `.mo`.** `lunco-environment` applies it; doing both counts it twice.
- **Never write `ModelicaModel.inputs`.** Synchronization overwrites it. In a scenario use
  `set(me, "port", v)`; `set_input` is not a Rhai verb.
- **An unwired algebraic input folds to its default** at compile; see
  [`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md).
- **Do not add a sleep after wiring a network.** Wait on readiness: an endpoint whose compile is
  pending is progress, an unknown port after a terminal contract is an error.
- **Declared is not sampled.** `DeclaredOutputPorts` holds the names, `SimComponent.outputs` the
  values. An empty `LunCoEnvironmentProbeAPI` asset is valid. Do not add dummy properties or
  aliases. See
  [port contracts](../../docs/architecture/tutorial-autopilot-and-port-contracts.md).
- **A gap in a mission repository is not a gap in the simulator.** Check the target checkout.

## Handoff report

When you pass a Twin to another agent, record:

- checkout, revision, branch and uncommitted changes to keep;
- reused exemplars, authored files, network roots and boundaries, public sources;
- assumptions, and which claims come only from reading source;
- exact checks, separated into preflight, projection, runtime and visual evidence;
- production binary, API port, open document and preview ids, tool libraries, last good
  generation;
- the next blocker and the next safe command.

It is complete when the next agent can resume without guessing which document, layer, tool scope
or runner is authoritative.
