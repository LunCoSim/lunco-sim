# 01 — LunCoSim Engineering Ontology

> Status: Active · Audience: all contributors — canonical terminology
>
> The shared vocabulary. Specs, code and docs use these words with these meanings.

## Key concepts

| Term | Meaning | Taken from |
|---|---|---|
| **Space System** | An independent, controllable entity (rover, satellite, ground station, base), as a hierarchy of subsystems and links | XTCE, CCSDS |
| **Link**, **Joint** | A rigid structural part; a movable constraint between two parts | URDF, UsdPhysics |
| **Attribute** | A persistent, authored property of a model or part, such as mass or wheel radius | SysML v2, USD |
| **Port** | A named interface point that holds one `f64` value | SysML v2, F Prime |
| **Connection** | A link that carries a value from one port to another | SysML v2, FMI/SSP, Modelica |
| **Typed Command** | A discrete instruction: a reflected struct declared with `#[Command]` and registered with `register_commands!` | XTCE telecommand |
| **Command result** | The terminal outcome of a command: success, rejection (`Result<Ack, Reject>`: invalid input) or execution failure (`Result<Ack, String>`: it ran and failed) | |
| **ControlStream** | A continuous, latest-value-wins input channel, such as joystick axes | ROS 2 topic |
| **Parameter (TM)** | A sampled telemetry channel (`SampledParameter`) | XTCE, YAMCS |
| **TelemetryEvent** | A discrete, timestamped occurrence with a source, severity and data | YAMCS |
| **User intent** | A semantic input goal (`UserIntent::MoveForward`), independent of the physical key | |
| **Embodiment** | A user's presence in the scene | |
| **Verification case** | A check of simulation state against a requirement, with a recorded verdict | SysML v2 |

Use these words, not their near-synonyms: **Port**, not pin or connector (Modelica's
`connector` keeps its own name inside `.mo` files); **Connection**, not wire,
in contracts; **Attribute**, not property, for authored data.

**Command discovery.** Commands are found by reflection, not from a fixed list:
`GET /api/commands/schema` and the MCP tools publish every registered command,
its fields and its documentation. UI, scripts, agents and tests use the same commands.

## 1. Architectural principles

[`principles.md`](../principles.md) owns the principles. Two shape this vocabulary:

- **Plugin first.** Features are Bevy plugins over a headless core.
- **The simulator is the mechanism; agency is outside it.** The physical plant
  does not know whether a person, an autopilot or an API client commands it.

## 2. Coordinate frames and orientation

LunCoSim uses Bevy's axes in simulation space: **up +Y, forward −Z, right +X**.

| External frame | Mapping |
|---|---|
| **ENU** | East = +X, North = −Z, Up = +Y |
| **NED** | North = −Z, East = +X, Down = −Y |

Forward and reverse resolve to the −Z axis. A USD stage with another up axis or
unit is converted once, at the importer ([41](41-axes-and-units.md)).

## 3. The five control layers

| Layer | Name | Responsibility | Output |
|---|---|---|---|
| **5** | **Intent** | Maps raw input to semantic goals (`IntentState`) | intents |
| **4** | **Controller** | Maps intents to a vessel's command surface through its authored control bindings | `SetPorts` |
| **3** | **FSW** (flight software) | Decides: Rhai programs, behaviour trees, Modelica control laws | port writes |
| **2** | **OBC** (onboard computer) | The interface: the command and telemetry ports that FSW writes and reads | port values |
| **1** | **Plant** | Actuators, sensors, rigid bodies, continuous models | force, torque, state |

The Controller does no wheel mixing and holds no system logic; those belong to
FSW or Modelica. Each layer can be replaced without changing the others.

**Embodiment is not control authority.** `LocalEmbodiment` marks the one
embodiment that may use this process's input and interactive camera.
`RemoteEmbodiment` is another session's presence. A headless client or an
autopilot controls a vessel with no embodiment at all.

## 4. Communication

### Write channels

| Channel | Contract | Examples |
|---|---|---|
| **Command Bus** | discrete, ordered, reliable, acknowledged | `AcquireControl`, `SpawnEntity`, document edits |
| **ControlStream** | continuous, best effort, latest value wins, no acknowledgement | `SetPorts` from a joystick |

Long-running work (drive to a point, dock) is a Rhai task or a behaviour tree
that issues commands and emits events; it is not a third channel
([rhai task tree](rhai-task-tree.md)).

### ControlStream

- Producers publish setpoints. The vessel's own controller closes the loop at
  its fixed rate. Clients never write actuator outputs.
- **A setpoint is latched.** A `SetPorts` value holds until another value or an
  explicit `ReleaseControl` / `ReleasePort`. Silence does not create a neutral value.
- External `SetPorts` and release commands with a stable producer identity are
  admitted at a fixed-tick boundary
  ([command journal](command-journal.md)).
- Who may drive a vessel is decided by a command on the Command Bus
  (`AcquireControl`, `ClaimControl`), where order and acknowledgement matter.

### Network channel

Each command that crosses the network declares its channel once, with
`app.declare_channel::<C>(SyncChannel::…)`:

| `SyncChannel` | Use |
|---|---|
| `Local` | never serialized: camera, selection, view toggles |
| `CommandBus` | discrete commands, reliable and ordered |
| `ControlStream` | continuous setpoints, best effort |
| `BulkData` | large reliable payloads (scenario manifest, asset transfer), on their own lane so they cannot block join traffic |

The channel says how a command travels. Whether a client *may* send it is a
separate authority check on the target. See
[`lunco-networking`](../../crates/lunco-networking/README.md).

### Port

- One type for every layer: one `f64`, in the unit the signal is authored in.
- A change of unit or scale belongs on the Connection (`factor`, `offset`), not on the port.
- An input and an output on one entity may share a name (a joint's commanded and
  measured `angle`), so a read states which side it means.

### Connection

A Bevy entity with [`SimConnection`](../../crates/lunco-cosim-core/src/connection.rs).
It names its endpoints by entity and port name and carries an SSP
`factor`/`offset`. It is authored in USD as `inputs:x.connect = </Path>.outputs:y`.

## 4a. Co-simulation (`lunco-cosim`)

See [22](22-domain-cosim.md).

- **SimComponent**: wraps one model instance (Modelica or FMU) with named
  `inputs`, `outputs` and parameters. Status: `Idle`, `Compiling`, `Running`,
  `Paused` or `Error`.
- **SimConnection**: FMI/SSP pattern `startElement.startConnector → endElement.endConnector`.
- **Avian ports**: a rigid body exposes physics as ports: inputs such as
  `force_x`, outputs such as `position_x` and `velocity_x`.

## 4b. Environment (`lunco-environment`)

See [23](23-domain-environment.md).

- **Provider** (`GravityProvider`): on a body entity; defines how a quantity varies with position.
- **Local value** (`LocalGravity`): on a consumer entity; the provider's result at its position.
- **GravityBody**: names the body that an entity is bound to.

## 4c. Documents (`lunco-doc`, `lunco-doc-bevy`)

See [10](10-document-system.md).

- **Document**: the canonical, persistent form of an editable artifact
  (`UsdDocument`, `ModelicaDocument`, `ScriptDocument`, `SysmlDocument`).
- **DocumentOp**: a typed, serializable change. Applying it returns its inverse.
- **DocumentHost**: owns one document, applies ops and keeps undo and redo history.
- **DocumentRegistry**: owns the open documents of one domain; one file has one document.
- **View**: a surface that shows a document and sends edits as commands. It
  never changes the document directly.

## 4d. Workbench (`lunco-workbench*`)

See [11](11-workbench.md).

| Concept | Term | Where |
|---|---|---|
| Editor shell, docking, panel registry | **Workbench** | `lunco-workbench` |
| Authored guidance: HUD, coach | **Guided UI** | `lunco-workbench-guided-ui` |
| Twin and Files navigation | **Browser** | `lunco-workbench-browser` |
| Open Twins, documents and recents | **Workspace** | `lunco-workspace` |
| A task-specific panel arrangement | **Perspective** | `workbench.perspectives.*` hooks; defaults in `assets/scripting/policy/workbench_perspectives.rhai` |
| A simulation project on disk | **Twin** | `lunco-twin` |

- **Panel**: a dockable surface. It may show a document or be a tool.
- **Perspective**: what Blender calls a workspace and Eclipse a perspective. It is not a Workspace.
- **Viewport**: the central 3D view. Panels are arranged around it.

## 4e. Session (`lunco-workspace`)

The **Workspace** is what is open now: Twins from any location, documents, the
active Twin, document and perspective, and recents. It has its own crate, so
servers and scripts use it without a UI.

- **A Twin is a view over documents, not their container.** All open documents
  live in the Workspace.
- **Association rule**: the deepest registered Twin whose folder contains the
  file owns it. A generated or untitled document is bound by its explicit
  `runtime_context`. A document that matches no Twin is **loose**.
- `TwinId` is the session identity; `0` means unassigned. Use it, not a path.
- `DocumentEntry` holds only metadata (`id`, `kind`, `origin`,
  `runtime_context`, title, dirty state). The domain registry holds the content.
- Recents keep 10 Twin folders and 20 loose files.

## 4f. Storage (`lunco-storage`)

`Storage` is the async I/O trait under every crate that reads or writes user
files. `StorageHandle` is an opaque address: `File(PathBuf)` or `Memory(String)`.
Asset bytes go through `lunco-assets*` instead ([40](40-asset-io.md)).

## 5. Precision

| Layer | Type | Used by |
|---|---|---|
| Simulation state | `f64`; Avian `Position` | physics, FSW, Modelica, network snapshots |
| Floating origin | `big_space` `CellCoord` + `f32` remainder | placement |
| Render transform | `f32` Bevy `Transform`, near the origin | rendering, UI, audio |

- Never write Avian `Position` by hand.
- `Transform.translation` holds only the cell remainder. Convert with
  `lunco-spatial/src/coords.rs`, never by hand.
- Snapshots carry `f64` positions and velocities, and the solver's own `f32`
  rotation, in a named frame. A sender's private cell split never crosses the wire.
- Avian's rigid-body solver works in `f32` internally; see
  [principles](../principles.md#data-precision).

## 6. Propagation

An entity has one propagator by construction; there is no mode component.

| Propagator | Component | Used for |
|---|---|---|
| Rigid-body physics | Avian `RigidBody` | surface and proximity operations |
| Analytical orbit | `KeplerOrbit` | Keplerian motion around a catalogued body, with its secular J2 drift when known |
| Model-owned orbit | `OrbitState` | a connected model supplies the state vector: perturbations, thrust, drag ([43](43-orbital-view.md)) |

There is no runtime switch or blended hand-off between propagators.

## 7. Units and names

- **SI units everywhere**: m, kg, s, N, Pa, K, rad, V, A, W.
- A prim path identifies authored structure. `GlobalEntityId` identifies a live
  entity in commands, logs and the network protocol. A display name identifies nothing.
- The fixed simulation rate is `lunco_core_runtime::DEFAULT_SIMULATION_HZ`;
  scene tests can set `tick_hz` ([19](19-unified-time-and-clock.md)).

## 8. Mapping to industry standards

| LunCoSim | SysML v2 | URDF / ROS 2 | USD | Modelica / FMI | F Prime | XTCE / CCSDS |
|---|---|---|---|---|---|---|
| Space System | `part` | `<robot>` | prim hierarchy | `model` | topology | SpaceSystem |
| Link | `part` | `<link>` | `Xform` + `PhysicsRigidBodyAPI` | body | component | — |
| Joint | `connection` | `<joint>` | `PhysicsJoint` | joint | — | — |
| Port | `port` | hardware interface | `inputs:` / `outputs:` | `connector` / variable | port | — |
| Connection | `connection` | topic | attribute connection | `connect()` / SSP `<Connection>` | connection | — |
| Typed Command | `action` | service | — | — | command | telecommand |
| ControlStream | `flow` | topic | — | real-time `input` | setpoint + rate group | — |
| Parameter (TM) | — | topic | — | `output` | telemetry channel | parameter |
| Attribute | `attribute` | `<inertial>` | attribute | `parameter` | parameter | — |
| Verification case | `verification` | — | — | `assert()` | unit test | — |
