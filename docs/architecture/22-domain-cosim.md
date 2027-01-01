# 22 — Co-Simulation Domain

> Status: Active · Audience: contributors wiring simulation engines together

Co-simulation connects Modelica, FMUs, Avian physics, scripts and measured data in one
Bevy world. Every participant exposes named scalar ports. A wire (`SimConnection`)
copies an output into an input once per fixed tick, as an FMI Co-Simulation master
does. Scenes author programs and wires in USD, without Rust.

| Package | Owns |
|---|---|
| `lunco-port-core` | `PortRegistry`, `ScalarPortContract`, engineering units |
| `lunco-cosim-core` | Participants, connections, holds, diagnostics, schedule anchors. No Avian |
| `lunco-cosim` | Avian ports, binding, propagation, holds, object pause |
| `lunco-usd-sim-domain` | Component networks of a USD scene and their generated Modelica |
| `lunco-usd-sim-cosim` | USD programs, wiring, readiness, initial admission, datasets |
| `lunco-fmi` | FMI 3 Co-Simulation import |

Per-group port details are in the [crate README](../../crates/lunco-cosim/README.md).

## Core concepts

The vocabulary is in [01](01-ontology.md) section 4a.

- **`SimComponent`** is a participant's port interface: named inputs and outputs. It
  comes from the model's declaration, not from its solution.
- **`SimConnection`** links a source port to a target port, with an affine transform.
- **`PortRegistry`** is the only reader and writer of scalar ports. Wires, the API, the
  Inspector, telemetry, Rhai and Python all use it.
- **`InputPorts` / `OutputPorts`** hold the commands and results of an imperative
  producer. Neither marks a vehicle: `lunco_core::MobilityRoot` does.
- **`PortSurface`** gives a USD component's authored ports their direction and live
  endpoint.

## Names, bindings and numerical exchange

USD, Rhai and the API use port names. `CompiledWiring` resolves each name to a
backend and slot once, and the exchange uses the slots. Slots and handles are local to
the process; names are the stable identity. A cached handle is checked against the
live registry, entity and contract before each use, so a stale one is refused.

**Contracts.** `ScalarPortContract` states unit, bounds and frame.
`SimConnection::resolved_transform` is the single admission of a wire. It checks write
authority, units, frames and coefficients, converts compatible units, then applies the
authored gain and offset in target units. An omitted unit is unspecified and is passed
through raw; it certifies nothing. Unit spellings are never guessed. A gain cannot
replace a frame transform. A mismatch reports `cosim-connection-contract-invalid` and
holds physics.

**Fan-in.** Several wires into one input add up, in an order fixed by authored
identities, never by spawn order. If any source has no sample yet, the target keeps its
last input.

**Batches are atomic.** All inputs are checked before the first is written. A rejected
live input reports `cosim-input-write-rejected`, faults the simulation and stops
physics at once, because integrating a failed point would corrupt the state. A
rejected user command is only a command result.

**No sample is not zero.** A port that was never written reports "unavailable".

**Holds.** `SetPorts` writes a level, not a pulse: the exchange repeats it every tick
until `ReleasePort` or `ReleaseControl`. A release restores the wire and writes nothing
itself. For a one-tick force, set it and release it in the next simulation callback.
Priority is controller, then authored program (`SetPorts` from Twin-owned lifecycle and
simulation scripts), then wire. `ReleaseControlInputs` clears only controller holds, so
an autopilot keeps its setpoints when a person leaves the vehicle. The
[`control.input.release`](hook-policies.md#control-release) hook may set commands for a
released vessel.

**Pause.** A user pause rejects writes to simulation ports. The camera avatar of this
process still moves; a possessed vessel does not.

When an endpoint is removed, for example by `DetachJoint`, its wires go too and the
input keeps its last value. A live endpoint without the named port is a fault. After a
scene faults, only a restart clears it. `GetBrokenConnections` lists rejected wires.

## The port surface

| Kind | Ports |
|---|---|
| **Rigid body** | out: `position_{x,y,z}`, `velocity_{x,y,z}`, `quat_{w,x,y,z}`, `yaw`/`pitch`/`roll`, `angvel_{x,y,z}`; in: `force_{x,y,z}`, `force_local_{x,y,z}`, `torque_{x,y,z}`, `mass`, `inertia_{xx,yy,zz}`, `com_{x,y,z}` |
| **Revolute joint** | `angle` (out = measured, in = drives `AngularMotor`); out: `angular_velocity`, `torque`, `gravity_torque` |
| **Prismatic joint** | `displacement` (out = slider offset, in = drives `LinearMotor`); out: `velocity`, `force`, `gravity_force` |
| **Wheel suspension** | out, on each raycast wheel: `wheel_load` (N), `suspension_compression` (m); both 0 in the air |
| **Avian observations** | Native rigid-body/contact ports plus generic ray ray_distance, ray_hit_valid, hit point/normal, and sample time |
| **Modelica sensor conversions** | IMU, altimeter, attitude estimator, and touchdown models with authored inputs/outputs wires |
| **Modelica / hardware** | model `input`/`output` vars; `value` / `raw` |
| **Imperative producer** | authored `inputs:*` commands and read-only `outputs:*` values through `InputPorts` / `OutputPorts` |
| **USD physical component** | authored component `inputs:*` and `outputs:*` through its direction-aware `PortSurface` |

- A joint's `force` or `torque` is the average reaction of the last tick on body 2,
  passive damping included. `gravity_torque` and `gravity_force` come from the current
  pose; a controller compensates gravity with the opposite effort. A joint in a closed
  loop has no sample for them.
- An infinite joint limit is shown as no bound.
- `QueryArticulation { id, base, point }` returns the joint chain of a body with the
  Jacobian, the mass matrix and each joint's gravity effort. It ignores contacts,
  motors, limits and damping. It refuses closed loops and joints that are not fixed,
  revolute or prismatic.
- Forces are checked as one batch before any is applied, including the resulting
  acceleration. Failures report `cosim-native-force-range` or
  `physics-native-integration-range` and hold physics.
- Only an enabled dynamic body takes a force. A command to a prescribed or disabled
  body is refused; a held or wired effort is not passed on to its parent.
- Contact force is the solver's impulse divided by the tick. A tire's force acts on the
  wheel, and equally opposed on a dynamic support.
- `joint_drive(id)` and `set_joint_drive(id, stiffness, damping, max_effort)` let a
  script change a joint's drive, for example for a latch. Units are SI, per radian for
  angles. Zero effort stops the motor and keeps the joint.

Author joints and sensors in USD ([21](21-domain-usd.md#physics-joints)). Lander
modelling on this surface is in [33](33-spacecraft-modeling.md).

## Physical coupling contracts

### Coupled object suspension

`PauseSimulationObject { target, condition, detail }` stops one connected physical
object while the rest of the world runs. Rhai chooses the condition; `lunco-cosim`
applies the stop.

The object is everything reached from the target through dynamic joints, entities owned
by the bodies, and both ends of every wire. A shared power source therefore stops too.
A static anchor ends the walk. A nested rigid body is a separate object, so a detached
part is not included only because it is still a USD child.

- The command is refused, with nothing changed, while a member's model compiles or has
  a step in flight.
- Bodies, colliders and joints are disabled, model clocks and wheel state stay at their
  last accepted value, and the object's own scripts get no callbacks. A supervisor
  outside the object keeps running.
- There is no resume for one object. Use `RestartScene`.
- `QueryPhysicsState` returns `simulation_object_paused` and
  `simulation_object_pause_reason`. A repeated pause keeps the first reason.
- Damage that the object can survive needs no pause: publish it through a `LunCoEvent`
  and let Rhai decide. A numerical failure is a different diagnostic.

Gates: `physics_object_pause`, `paused_wheel_effort`.

### Mechanical exchange

Modelica owns motor, gear, efficiency, electrical and thermal equations. Avian owns
body motion, contact and joint geometry. A model gives an effort; Avian returns the
matching rate.

- `JointTorqueActuator` couples a torque and a speed endpoint to a revolute joint and
  applies equal and opposite torques. One sign serves both, so power is conserved. Both
  need SI units and the same joint frame.
- A joint that is missing, disabled or driven by a native motor at the same time
  reports `cosim-joint-coupling-invalid` and holds physics. While a model owns the
  joint, its angle command is read-only. Couplings apply in authored
  `PhysicsOrderKey` order; a missing or duplicate key is a fault.
- **Each inertia has one owner.** A wheel's Avian inertia must not also be integrated in
  Modelica. A separate motor rotor may have its own.
- A wire is a zero-order hold, not a simultaneous solve. Do not join two motions that
  are imposed independently through a rigid transmission; use an engine constraint or
  another partition.
- `GearRatio.overload_ratio` reports overload and keeps solving; policy decides what
  follows. `GearRatio.eta` and `DCMotor.resistance_scale` accept variable laws.

`RunLint` reports the same faults before a run as
`connection-engineering-contract-invalid` and `joint-effort-contract-invalid`.

A Rust projection uses the same contract for both endpoints:

```rust
let frame = CoordinateFrameId::new("assembly:shaft")?;
let endpoint = |unit: EngineUnit| Port::with_contract(0.0, ScalarPortContract {
    unit: Some(unit.reference()),
    frame: Some(frame.clone()),
    ..Default::default()
});
let torque = world.spawn(endpoint(EngineUnit::NewtonMeter)?).id();
let speed = world.spawn(endpoint(EngineUnit::RadianPerSecond)?).id();
let coupling = JointTorqueActuator::new(
    torque, speed, control_entity, JointCoordinateSign::Positive,
)?;
world.entity_mut(revolute_joint_entity).insert(coupling);
```

`Port`, `ScalarPortContract` and `EngineUnit` come from `lunco_port_core`;
`CoordinateFrameId` comes from `lunco_engineering_values`; the joint boundary
and sign come from `lunco_physics::joint`. The projection supplies its actual
source-scoped shaft identity, not a shared constant. Runtime admission validates
the live joint, endpoints, native motor and motion states before integration.

### Contact impact observation

`contact_approach_speed` is the largest closing speed at the contact points before the
solve, in m/s. A body reads all its shapes; a collision prim reads only its own.
Separating or absent contact is zero; an unavailable contact graph is no sample. A
program on the same prim does not take these native ports as its own: give the model a
separate input and wire it.

`LunCo.Sensors.ContactSpeedEnvelope` compares the speed with an authored
`maximum_speed_mps` and outputs `exceedance_ratio`. Connect it to a latched
`LunCoEvent`, and let the script react to the event value: the live port may already
have cleared. The limit marks where the model is valid. It is not an estimate of damage
or absorbed energy. Gates: `contact_impact_pause`, `part_contact_sources`.

## Execution pipeline

`propagate_connections` in `lunco-cosim` is the only exchange of scalar values. A
participant publishes outputs before it and reads inputs after it.

```
SimulationCompletions   accept finished worker results, publish their outputs
First                   project clocks and holds
FixedUpdate   SimTickSet                    assign the tick
              sample script and native outputs
              CosimSet::Propagate           outputs -> inputs
              CosimApplySet::ApplyForces    pending forces -> Avian
              copy inputs into models and scripts; run ScriptingSet
FixedPostUpdate         submit due Modelica steps, then integrate Avian, then rays
FixedLast               verify the elapsed time, submit FMU steps, sample telemetry
```

Spatial transforms (BigSpace, colliders) are not wires and have their own systems.
Profile the exchange with the `cosim_exchange_*` spans; they nest in one owner, so do
not add them to its time.

## The macro-step contract (what step 6 actually promises)

**1. Communication follows the fixed clock.** A participant exchanges every tick, or
every `lunco:program:communicationPeriod` seconds. The period must be a whole number of
ticks at the current rate, at most `MAX_MACRO_STEP_DT`; anything else faults. Inputs are
those at the start of the interval. Outputs appear at its end and are held until the
next.

**2. Every due participant is waited for.** `SimulationBarrier` holds the next fixed
cycle until all due results are accepted, also from telemetry and supervisory models.
Several workers may solve at once; their order never chooses a value. An unfinished
result makes the simulation wait, not the window.

**3. The exchange is Jacobi.** Models and physics advance over the same interval from
the same inputs. Each sees the other's result one tick later.

**4. Scripts run in the same tick** in `GlobalEntityId` order, after the forces. Their
output is used one tick later, and an event reaches a script on a later tick than the
one that raised it. A script that starts reads the current state in `on_start` and
receives no older events. Reads and writes need the declared access plan
([62](62-deterministic-runtime-and-async-boundaries.md)).

**5. Steps are never merged or skipped.** Repeated parameter changes may merge; a step
is an integration. The worker checks sequence number and interval, and a result must
end exactly at the requested time.

**6. The solver owns its internal steps** ([28](28-modelica-realtime-physics.md)).

A rate change alters how many ticks run per second, never the tick length seen by a
running interval. A pause sends no new step, but a step already sent may complete.

**One exception:** a browser page that follows a host uses
`ModelResultAdmission::WhenArrived`. It receives worker results only between frames, so
the barrier would slow it below its host. Its models take results when they arrive and
cover the missed time in the next step. A model whose object the page does not simulate
steps at most ten times a second. The page also runs while its models compile, and
solves their initial values from the samples of one moment. The host's state is
authoritative and corrects the page. A host, a desktop client and a page with its own
session keep the barrier.

Pause and rate are set with `SetTimeTransport`
([19](19-unified-time-and-clock.md)). `CosimLag` and `CosimStatus` show how far a
participant is behind.

## FMI boundary and conformance claim

The master is shaped like FMI Co-Simulation. The Modelica worker is not an FMI
implementation, so do not claim conformance for it.

`LoadFmu` imports an [FMI 3](https://fmi-standard.org/docs/3.0.2/) Co-Simulation
archive as a scene participant, on native hosts only.

- Supported: scalar Float64 ports with their units and ranges.
- The FMU handles its own events. An early return, an event-mode request, or a
  `lastSuccessfulTime` that differs from the requested end is a fault: this master has
  no intermediate communication point.
- Not supported: Model Exchange, arrays, other types, Scheduled Execution, remote FMUs,
  and implicit loops between FMUs. Each is refused with a diagnostic.
- Unit conversion between two external FMUs is not qualified.

## Control plane vs data plane

The exchange runs in fixed schedules and never through commands. Commands start, stop
and configure.

| Plane | Examples | Mechanism |
|---|---|---|
| Control | `LoadScene`, `CompileModel`, `RunExperiment` | Typed command with an `Ack`. Long work then reports through its own state, such as `RunStatus` |
| Live input | `SetPorts`, `ReleasePort`, `SetModelInput` | Queued and committed at the next fixed tick. A simulation script's write commits in its own pass |
| Data | wires, solver steps, scripts | Fixed schedules |

- `Ack.data` carries a one-time answer, such as an `experiment_id`. A value that changes
  during a run is an output port.
- `SetModelInput` selects a running participant by `target_gid`, or an editor document
  by `doc_id`.
- `SetPortsBatch` is atomic and local to the authority; it is not sent over the network.
  Networked control sends ordered single-target commands
  ([command journal](command-journal.md)).

### USD telemetry projection lifecycle

Telemetry declarations become sampler channels once per scene state. The projector
rebuilds when a stage, port surface or generated source changes, and waits until the
scene has settled.

A declaration on a member of a Modelica network may omit its target: the channel uses
the output of the generated model. A Scope without a runtime surface must name its
target. Gates: `telemetry_member_target_negative`, `generated_member_telemetry.rhai`.

## Physical networks

A `SimConnection` is causal and delays a signal by one tick. A physical connection
(pin, flange, fluid port) must not cross participants, because the delay changes the
solution. Author the components as one USD component network: `lunco-usd-sim-domain`
generates one Modelica model with `connect` equations, solved as one participant
([compose a Twin](../../skills/compose-multidomain-twin/SKILL.md)).

## Dynamic bodies, not Kinematic

A body driven by a model is `RigidBody::Dynamic`. The model outputs a force through a
wire and Avian integrates it. Never write `Position` to move it. Gravity is applied by
[`lunco-environment`](23-domain-environment.md), so a model must not subtract weight.

## Modelica public ports

See the [public port contract](../../crates/lunco-cosim/README.md#modelica-public-ports).

## USD-driven authoring

A program is a prim with typed ports that connect, as `UsdShade` does for a shader.

| Property | What it does |
|---|---|
| `uniform token info:implementationSource` | Selects exactly one implementation arm. The selected source asset's extension dispatches to Modelica or Python; a populated non-selected arm is invalid. |
| `uniform asset info:sourceAsset = @models/Balloon.mo@` | Names the program's file. The ENGINE follows from the extension, never from a second attribute: `.mo` opens the source, publishes `ModelicaModel` + `SimComponent` from the PARSE and dispatches `ModelicaCommand::Compile`; `.py` registers a `ScriptDocument` and attaches `ScriptedModel` + `SimComponent`, stepped by `lunco-scripting::run_scripted_models` each `FixedUpdate`. |
| `uniform string info:sourceCode` | The same, for a program authored in place rather than in a file. |
| `uniform bool lunco:program:realtimeSafe` | The author's promise that the program may drive a force on a client-predicted body ([28](28-modelica-realtime-physics.md)). |
| `double inputs:<port>` / `double outputs:<port>` | The program's ports. A `.connect` makes one a wire; a constant makes it a parameter. A prim is stepped iff it BOTH binds a program AND declares ports. |
| `int` / `double` / `bool` / `string parameters:<name>` | A typed parameter modification of a Modelica program's class, compiled like `extends <Class>(name = value)`: structural (`Evaluate = true`) parameters such as array sizes included. Never connectable and never also an `inputs:` name. At admission every name must be a scalar parameter of the compiled class and its USD type must match (`int` for Integer, `double`/`float` or `int` for Real, `bool` for Boolean, `string` for String; a standalone program takes numeric ones only). Anything else fails the program loudly. Changing a `parameters:*` opinion (an edit, a variant switch, a new layer) recompiles and restarts the program; changing only `inputs:*` keeps the live input path. Members of a projected network use the same rules. |

Parameters and inputs on a program prim are ordinary USD opinions, so scenarios
compose onto them: a layer with an `over` of the program prim and variant sets
(one per decision) selects `inputs:*` and `parameters:*` per variant. Variants are
weaker than local opinions of the layer stack that holds the prim, so a scenario
scene brings the prim's base by reference, or the base authors none of the values
the variants set. The same composed prim serves a live run and a batch study: a
batch runner selects variants (e.g. in `@view@` with `ApplyUsdTransientOps`),
reads the composed `inputs:*` / `parameters:*` with `QueryUsdPrim`, and passes them
to `RunModelicaSolve` as `inputs` and `parameters`.

```usda
over "Hall" (variantSets = ["crew"] variants = { string crew = "twoEach" }) {
    variantSet "crew" = {
        "twoEach" (doc = "Model default") { int parameters:binMovers = 2 }
        "oneEach" (doc = "Assumed")       { int parameters:binMovers = 1 }
    }
}
```

- Put a program that is bolted onto a thing (guidance, battery, supervisor) in a child
  `Scope` with `LunCoProgramAPI`, so that deleting the prim removes the behaviour. A
  vessel's own control system may use the properties on the vessel prim.
- One owner takes one supervisor (Rhai or a built-in driver) beside its Modelica
  programs. Combine reactions through imports; two supervisors report
  `usd-program-activation-failed`.
- Inputs and parameters are ordinary USD opinions, so variants can select them. A
  variant is weaker than a local opinion in the same layer stack: bring the base in by
  reference, or leave the varying values out of it. For a batch, select the variant,
  read the values with `QueryUsdPrim`, and pass them to `RunModelicaSolve`.

```usda
over "Hall" (variantSets = ["crew"] variants = { string crew = "twoEach" }) {
    variantSet "crew" = {
        "twoEach" (doc = "Model default") { int parameters:binMovers = 2 }
        "oneEach" (doc = "Assumed")       { int parameters:binMovers = 1 }
    }
}
```

A wire is a USD connection on the prim that *consumes* the value, within one prim or
between prims:

```usda
def Scope "Amplifier" (prepend apiSchemas = ["LunCoProgramAPI"]) {
    uniform asset info:sourceAsset = @models/Amplifier.mo@
    double inputs:signal.connect = </Scene/Oscillator.outputs:signal>
}
```

Wires follow live USD edits. A wire to a port that is still being prepared is pending,
not wrong; it becomes an error once discovery, synthesis and compilation have finished
and the port is still missing. Editor previews never join the simulation. A property
that only moves a prim does not regenerate a network.

Examples: `assets/scenes/tests/cosim_chain.usda` (Modelica to Modelica to a body) and
`python_cosim_chain.usda`, which needs `--features python`.

### Reference data as a participant

A prim with `LunCoDatasetAPI` publishes measured or stated values as ordinary
outputs, so a model, script, display or recording reads weather or soil data the
same way it reads another model. Each authored `double outputs:<name>` is one
value.

```usda
def Scope "Weather" (prepend apiSchemas = ["LunCoDatasetAPI"])
{
    asset lunco:dataset:artifact = @data/weather.json@
    double outputs:temperature = 285.0
}
def Scope "Thermal" (prepend apiSchemas = ["LunCoProgramAPI"])
{
    double inputs:ambient.connect = </World/Weather.outputs:temperature>
}
```

| Source | Authored as | Value of `outputs:<name>` |
|---|---|---|
| Time series | `lunco:dataset:artifact`, a prepared [`timeseries`](asset-processing.md#time-series) file | The channel `<name>` at the simulation's UTC, by its interpolation and gap policy. Every output must be a channel. |
| Raster | `lunco:dataset:artifact`, a georeferenced `.tif`, and inputs that name a place | The first band under that place. One output per prim. |
| Constant | no artifact | The authored value. |
| Live | `lunco:dataset:mode = "live"` and `lunco:dataset:maxAge` | `inputs:<name>`, written with `SetPorts` or connected, once `inputs:sample_time` is set. |

A raster is read at `inputs:latitude` and `inputs:longitude`, in degrees of its
own datum, or at `inputs:position_x`, `inputs:position_y` and
`inputs:position_z` in the scene's site frame, which needs a site anchor. Connect
the position outputs of a body to read what lies beneath it; the value follows
the body by one tick. `lunco:dataset:filter = "nearest"` keeps the values of a
class map; the default blends neighbouring pixels. Use one prim per layer; prims
that name the same file share it.

`outputs:valid` is 1 while every value holds for the current instant and 0 in a
gap, off the raster or over its no-data, before the first sample, after the end of the data, or when the oldest
sample is older than `lunco:dataset:maxAge`. The values then stay at their last
sample; they never become zero. `outputs:age_s` and `outputs:sample_time` (UTC,
POSIX seconds) describe the oldest sample in use. One `valid` covers the whole
prim, so put quantities with different coverage on separate prims.

Before its first sample an output publishes its authored value with `valid = 0`. Without an authored value it has no sample, and a
Modelica model connected to it waits for one before it starts.

Values are published on the fixed tick before the causal exchange. The file is
read in the background; the participant is `Compiling` until then. An artifact
declared in `Assets.toml` is a requirement of the scene. A missing channel, a
corrupt file or a live prim without a maximum age makes the participant fail
with a reason instead of publishing. A live source never holds the simulation.

The unit of an output is the channel's; `lunco:dataset:units` states it for
constants, rasters and live values (`["depth=m"]`). Coherent SI symbols (`m`, `m/s`, `K`,
`W`, …) are checked against the unit of the connected input; any other symbol
is shown but not checked or converted. Scale a wire with `lunco:factor:<input>`
and `lunco:offset:<input>`. Connections can be added, moved and removed while the
simulation runs, with `SetConnection` like any other.

A session capture records `source_artifact`, the file's address and SHA-256, for
every participant that replays one, and the admitted external writes to live
participants, so it states every outside value the run read. Writes a scenario
makes on the simulation clock are part of the scene and are not captured.

`crates/lunco-usd-sim-cosim/src/datasets.rs` owns the participant;
`assets/scenes/tests/dataset_participant.usda`, `dataset_participant_unbound.usda`
and `dataset_raster.usda` test it. To sample many points at once from a script,
use the `RasterLayer` query instead.

### Interface before solution

Ports come from the declaration, so wiring can finish before a solver runs. A new
participant is `Compiling`: its inputs are known and its outputs have no sample. The
clock does not advance while a network's ports are unknown.

A Python program needs authored `inputs:` and `outputs:`. The engine does not guess
ports from Python source; without them the program is only attached, and a wire to it is
rejected.

At `t = 0`, the `InitializationSampling` schedule reads physical producers (poses,
gravity, terrain) without advancing anything. Initial inputs then follow the same wires,
sums and holds as the live exchange. Coupled models are solved together:
[coupled initial admission](20-domain-modelica.md#coupled-initial-admission).

### Attach a source-backed program

`AttachProgram` attaches a Modelica, Python, Rhai or behaviour-tree source to a prim. It
is one undoable USD change; normal projection then starts the participant. In Rhai:

```rhai
assembly_edit::attach_program(doc, #{
    edit_target: "@runtime@",
    host_path: "/Vessel",
    name: "Guidance",
    source_asset: "lunco://models/Guidance.mo",
    inputs: [
        assembly_edit::program_input_connection("altitude", "/Vessel.outputs:position_y"),
        assembly_edit::program_input_default("gravity", 1.62),
    ],
    outputs: [assembly_edit::program_output("thrust", ["/Vessel.inputs:force_y"])],
    realtime_safe: true,
});
```

The palette uses the same command. A raw scene without a document must first become a
Twin.

## Runtime scene control

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"LoadScene","params":{"path":"lunco://scenes/luncosim/sandbox_scene.usda","root_prim":""}}'
```

`LoadScene` replaces the active scene, its wires and its model sessions
([61](61-scene-lifecycle-and-teardown.md)).

`CosimStatus` reports position, velocity, timing, values and diagnostics of each
participant. Use `include_values: false` for a fleet overview and
`include_entities: false` for totals only.

To test that a fault stops physics, models and recording at the same tick, and that a
restart is clean:

```bash
python3 scripts/api/test_connection_transaction.py --port <free-port> [--windowed]
```
