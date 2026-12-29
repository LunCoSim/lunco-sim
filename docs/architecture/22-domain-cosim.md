# 22 — Co-Simulation Domain

> Status: Active · Audience: contributors wiring simulation engines together
>
> Connects multiple simulation engines (Modelica, FMU, GMAT, Avian) in a
> single Bevy world via explicit `SimConnection`s between named ports. Its
> master-side transaction is FMI/SSP-shaped; the current Modelica backend is not
> itself an FMI implementation.

This architecture doc summarizes the high-level model. For in-depth
engineering docs (system ordering, panel registration, convention details),
see **[`../../crates/lunco-cosim/README.md`](../../crates/lunco-cosim/README.md)**.

The backend-neutral contract is in
[`../../crates/lunco-cosim-core/`](../../crates/lunco-cosim-core/): it owns
participants, connections, diagnostics, control holds, generic force/torque
actuator metadata, shared connector contracts, and connection binding state
without depending on Avian. It also owns the backend-neutral
`schedule::{CosimSet, CosimApplySet}` schedule anchors.
`lunco-cosim` owns the Avian port backends, binding transaction, and fixed-step
propagation that realize those contracts.

## Names, bindings and numerical exchange

USD and Rhai use durable named endpoints at authoring, discovery and command
admission. `CompiledWiring` resolves their backend, direction, engineering
contract and process-local slot before numerical exchange. Ordered accumulation
and atomic input transactions consume those bindings; the runtime never changes
Jacobi/ZOH semantics or wire reduction order to optimize lookup.

`ResolvedPort` retains an immutable registry-table lease, exact World/entity, shared
port-topology revision and the contract keys of every precedence candidate through
its owner. Reads and writes reject replaced registries/entities/contracts before
slot access. Registry-table replacement invalidates `CompiledWiring` before
its next exchange; Twin teardown drops its retained bindings. A backend's structural key must include every fact affecting its
names, direction, metadata or permission and exclude live samples. Cached writes
validate the immutable engineering metadata at resolution. Each numerical
write checks its value and live lease. An uninterrupted transaction captures
the World topology revision once and checks each entity's liveness before
sampling its exact owner-precedence keys. These proofs expire before any
commit can mutate the World. Named commands resolve through the same owner.
Duplicate writes are identified by entity, backend and storage slot, so two
aliases cannot modify one physical endpoint in an atomic batch.

`DeclaredOutputPorts` admits its immutable name inventory and structural key
together. Its private storage exposes named inspection and a constant-time key
reader; replacing declarations constructs a new inventory. Backend lease checks
consume that retained key, including before scheduled topology publication, and
never hash the full declaration set per numerical read.

Modelica's numerical inventory is owned by `ModelicaVariables`; consumers receive
an immutable named view or layout-bound read handles. Checked compiler declarations
classify inputs/parameters independently of which live values happen to be present.
Observation admission binds canonical Rumoca `VarName` identities to inventory
indices and reuses that plan while the complete row identity sequence and immutable
declarations match. Layout changes retire consumer handles. Public outputs bind
that inventory to the destination's declared scalar slots; internal observables
remain available to inspection without being published as causal ports. USD
interface admission owns declaration changes; declarations can predate a Modelica
component, so projection prepares its namespace on first binding and destination
layout changes. `invalidate_samples` withdraws values without retiring declared
slots during recompilation. Unsampled ports remain unavailable; interface failure
retires the namespace through its owner.

`ReflectReadOnly` marks owner-maintained snapshots at type registration. Generic
Rhai reflection may inspect them but cannot replace a map or bypass its layout
invariants. Controls retain typed `SetPorts`/parameter commands, actor permissions,
execution context, deterministic admission, holds and release. Names remain text
on portable worker messages; intern IDs, registry leases and local slots are not
wire identities. No new interner or USD property is required.

User pause rejects simulation-target port writes. The process-local
`LocalEmbodiment` remains an interaction-clock endpoint even when it has an
authored USD identity: its camera movement writes bypass fixed simulation-input
admission and remain valid while paused. This exception does not apply to a
possessed vessel or to remote embodiments.

Avian contact ports consume the physics owner's retained-interval interpretation
of its native contact graph. Native normal impulse counts applied warm-start,
incremental solver and restitution impulses once, independently of relaxation
pass count. Contact force is this momentum divided by the completed master
interval; there is no solver-phase scaling in the application.
A coupling hold changes scheduling permission,
without changing the duration or load represented by that completed sample.

Shared physical tires retain the native support-body identity with each
contact. Their tangential force acts on the wheel and, for an admitted dynamic
support, the equal and opposite force acts at the same world contact point.
Both accumulators are checked before either receives force. Static, kinematic
and disabled supports prescribe motion and do not receive a dynamic reaction.
Raycast spin, drive and parking share the finite-positive normal-load boundary
with jointed tire contacts; valid sub-newton loads retain their proportional
traction. `simulation_core_fourth_signals_tires` observes dynamic-deck momentum
and sub-newton raycast traction through the public physics queries.
A locked wheel is held by [`ParkingHold`](../../crates/lunco-mobility/README.md#drivetrain-ownership).

Authored mechanism policy can inspect `joint_drive(id)` and change the native
dimensional law with `set_joint_drive(id, stiffness, damping, max_effort)`.
Both prismatic and revolute joints use the same physics-owned boundary. A
snapshot's `angular` flag selects SI metres/newtons or radians/newton-metres;
angular stiffness and damping are per radian, after the USD reader's degree
conversion. `max_effort` is force or torque accordingly. Zero effort disables
delivered motor force without replacing the joint, resetting its targets, or
removing passive constraints. Positive infinity retains the native unlimited
cap. Invalid coefficients reject before mutation; changed laws wake sleeping
dynamic endpoints. Rhai owns latch sequencing or other application policy.
The production `native_force_drives` gate exercises both coordinate kinds,
zero/restored effort, target retention, rejection and delivered dynamics.

Native external FMI 3 Co-Simulation import belongs to
[`lunco-fmi`](../../crates/lunco-fmi/README.md), installed by the shared
headless/windowed simulation composition. `LoadFmu` admits bounded archives
as scene-owned participants on one native worker. Scalar Float64 samples use
the existing `SimComponent` backend. Integer communication ticks consume the
same master admission as physics and Modelica; native timestamps and exact
communication endpoints are validated before publication through
`SimulationCompletions`. This fixed-tick importer declines FMI Event Mode and
early return, so the FMU handles internal events and an early endpoint request
faults instead of being hidden inside the worker. Inputs are held over each
explicit communication interval. Output dependencies and declared
state-restoration capabilities are retained as facts; they do not constitute
an implicit algebraic-loop solver.
Modelica and external FMUs publish engineering facts through
`lunco-port-core::ScalarPortContracts`. Source admission owns conversion into
that immutable live contract; Modelica provenance remains in
`ModelicaSignalLayout`. The shared backend reads units, bounds and frame from
one component. Topology fingerprints include complete unit definitions and
bounds, update at contract mutation, and exclude changing scalar samples.
`UnitReference` shares its immutable identity and complete definition across
metadata clones. Equality and serialized values retain the full unit contract;
owner replacement creates a distinct reference. `CoordinateFrameId` likewise
shares immutable text across clones while retaining exact text equality, hashing
and string serialization. Empty frame identities are still rejected on input.
Fixed engine endpoint units
come from `lunco-port-core::EngineUnit`, including scene-property metre,
lumen and dimensionless contracts; authored participants retain their own
resolved unit definitions. Owner precedence, group
membership, direction, bounds, frame and topology are still checked live.
FMI unit lowering retains the separate radian exponent and relative-quantity
semantics as required by the [FMI unit contract](https://fmi-standard.org/docs/3.0.2/#_unit_definitions).

## Physical coupling contracts

### Coupled object suspension

`PauseSimulationObject { target, condition, detail }` is owned by `lunco-cosim`.
Rhai chooses the engineering condition and reaction; this command applies the
stop to the complete live coupling graph. Starting from a dynamic body, it
includes active dynamic joint connections, entities owned by each body, and
both ends of every `SimConnection`. A shared connected power source therefore
shares suspension. Static joint anchors terminate mechanical membership.
Nested rigid bodies start their own ownership boundary, so a detached body is
not included merely because it remains a USD child.

The owner validates the complete closure before changing it. A Modelica compile
or in-flight participant step rejects the command with a named boundary error;
no body or model is partially paused and no worker receipt is discarded.
At an accepted boundary, native bodies, colliders and constraints are disabled,
Modelica run intent is cleared, and every member receives the core
`SimulationObjectPaused` component. Modelica, FMI and the shared script driver
enforce that component independently of their ordinary run controls. Modelica
child clocks and continuous state remain at their last accepted observation;
object-owned controllers stop receiving executable callbacks. Raycast axle angle,
speed, shaft samples and heat remain at the accepted boundary, independently of unrelated live physics. Supervisors
outside the graph remain available to report failure or request `RestartScene`.
Restart retires the scene-owned members and their suspension state together.

`QueryPhysicsState` exposes `simulation_object_paused` and
`simulation_object_pause_reason`, including the authored condition and measured
explanation. One sourced `simulation-object-paused` warning feeds Recent Events
with that explanation. Repeating a pause retains the original reason without
another event.
Damage that can continue operating need not invoke this stop: Modelica can
publish its state through an authored `LunCoEvent`, and Rhai can warn, suspend or
restart according to mission policy. Numerical failure remains a distinct
owner diagnostic, never an inferred physical crash.

Production gates: `physics_object_pause` covers rejection before mutation,
connected body containment, retained pose/reason, idempotence and the event;
`paused_wheel_effort` covers both wheel realizations, an externally connected
continuous model, stopped controllers and independent systems that keep running.
Changing simulation models requires a separately validated state/clock handoff;
resuming an individual suspended backend is not such a handoff.

### Mechanical exchange

Rust projections create engineering endpoints with
`Port::with_contract(value, ScalarPortContract)`. This validates the initial
sample and returns the `Port` plus its `ScalarPortContracts` bundle. Direct
scalar access, `PortSurface` aliases and `OutputPorts` aliases read that same
contract. Wheel drive, shaft-speed, heading and heat endpoints declare coherent
SI units and their owner-enforced ranges. Contract mutation invalidates binding
and compiled exchange; changing a numerical sample does not.

`SimConnection::resolved_transform` is the shared connection admission path.
It checks input write authority, units, finite affine coefficients and conflicting declared coordinate
frames before binding, initialization or steady exchange. A scalar affine gain
cannot substitute for a coordinate-frame transform. An omitted frame or unit is
explicitly unspecified; it does not certify a physical power coupling.

Modelica owns motor, gearbox, efficiency, electrical-loss and thermal equations.
`GearRatio.eta` accepts speed/temperature-dependent efficiency and
`DCMotor.resistance_scale` accepts a positive temperature/material law. The
mechanical-loss production gate checks variable laws, energy balance and rejected
operating points without a new Rust motor or thermal model.
`GearRatio.overload_ratio` reports output torque above the rating as a model
output, and the model keeps solving; only invalid parameters or an invalid
efficiency stop it. Vehicle policy decides the reaction, normally
`PauseSimulationObject`.
Avian owns rigid-body motion, contact and joint geometry. The mechanical
projection consumes a solved effort and publishes the conjugate measured rate;
it applies equal and opposite body torques in the joint's coordinate convention.
`JointTorqueActuator::new(torque_endpoint, speed_endpoint, control_entity,
JointCoordinateSign)` creates a checked pair with distinct endpoints. Its typed
sign acts on both torque and speed, preserving power. The runtime requires both
live motion states and coherent SI endpoint contracts (N.m and rad/s) in the
same explicitly declared joint coordinate frame. Optional heat endpoints require
coherent watts; published effort, speed and heat samples must pass their endpoint
bounds and finite-value validation. Wheel frames use the exact
source-stage lease and wheel prim identity; the measured axis comes from the
native joint frame and the same typed sign as the torque projection. The effort
consumer excludes assemblies carrying `PhysicsObjectPaused`, using the same ECS
admission boundary as their native bodies and constraints. A missing or otherwise disabled joint,
a concurrent enabled native motor, malformed mechanics or a retired required
endpoint raises `cosim-joint-coupling-invalid` and holds physics before integration.
The native angle-command port is read-only while external effort owns the
joint. `SetPorts` rejects the command before changing the motor; authored wires
fail binding at the same ownership boundary. `RunLint` reuses connection admission for `connection-engineering-contract-invalid`
and joint admission for `joint-effort-contract-invalid`; Rhai owns diagnostic policy.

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

Each physical inertia has one state owner. A wheel's Avian inertia must not also
be integrated as the same wheel inertia in Modelica. A distinct motor rotor may
have its own inertia only with an explicit mechanical partition. General causal
connections use the existing fixed-tick zero-order hold; they do not provide a
simultaneous constraint solve. A rigid transmission between two independently
imposed motion boundaries requires a well-posed partition or an engine constraint.
Compilation, initialization and energy/step-size qualification must establish
that partition before accepting a new drivetrain.

Native host pacing uses core runtime `SimulationCompletionSources`, registering
each worker's typed result channel and retaining a worker-lifetime lease. The
readiness service never receives results or chooses commit order. Only the
existing `SimulationCompletions` owner systems consume and validate receipts.
At complete fixed-cycle boundaries the runner admits ready receipts for both
the native coupling barrier and owner-neutral progress holds, so another frame
is unnecessary when a ready worker can release the next tick.

A connection lives as long as both of its endpoints. When an endpoint's entity
is removed, for example by `DetachJoint`, `retire_orphaned_connections` removes
its connections before the next binding pass. An input that loses its source
keeps the last value it received. An endpoint that is alive but does not declare
the named port is a contract fault.

Connection arithmetic belongs to `SimConnection::resolved_transform`. It reads
the precedence-winning input/output metadata, checks the declared contracts,
converts compatible resolved base units, then composes the authored SSP gain and
offset in target units. When either base-unit definition is omitted, FMI's raw
value rule applies; unit spellings are never parsed or guessed. Incompatible
dimensions, radian exponents, relative-quantity flags or unrepresentable
coefficients fail at binding through `cosim-connection-contract-invalid` and the
physical safety hold. The compiled fabric caches the result between structural
revisions; ordinary samples do not repeat conversion setup. The port registry
still validates each write against its live owner contract.

`SimConnection::compare_authoritative` orders targets, source identities,
input/output side and authored coefficient bits for binding, initial sampling
and dense-slot compilation. Distinct transforms of the same source cannot use
ECS spawn order as a floating-point summation tie-break. Initial binding samples
all complete fan-ins before writing any target. Solver preparation consumes the
same `connected_initial_inputs` sampler, and asynchronous initialization
certificates fence the effective connection transforms as well as authored
wiring. A target with an unbound or unavailable source retains its previous
input until all contributions are available; explicit holds retain priority. Diagnostics
use an absent `dropped_value` when no numerical write was attempted.
The diagnostic API adapter classifies attempted IEEE values using the
[`GetBrokenConnections` numeric contract](../../crates/lunco-api/README.md),
so a non-finite rejected sum cannot invalidate the JSON response. Simulation
diagnostics and port validation retain their native `f64` values.

Initial handoff and live exchange use `PortRegistry::input_transaction` to
preflight their complete eligible input batch and commit under one exclusive
`World` borrow. Its staging view permits immutable eligibility reads and
named/resolved staging through the live owner validator. An error returned by
the callback commits nothing; explicitly pending endpoints can be excluded.
Accepted targets commit in staged order without a second preflight because the
callback cannot mutate the world. Staging retains the validated commit callback,
entity, name, slot and value; the metadata used for admission is released.
`InputWriteBuffer` retains staging capacity, not write authority. Its Bevy hash
table indexes staged writes and compares the
full entity/name identity without retaining a second copy of each name; table
growth and hash collisions preserve the staged commit order. Independently prepared command batches retain their
`apply_prepared_input_writes` revalidation because their preparation does not
hold that world borrow. No target or successful-publication acknowledgement changes
when another target rejects the communication point. Cached locators keep the
same live-owner and metadata validation as named writes.

The shader backend retains one `Mut<ShaderLook>` through scalar commit. Reading
through its shared dereference preserves unchanged-value tracking; only a changed
live slot uses the mutable dereference and schedules material rebinding. Port
admission, scalar-range validation and topology ownership remain unchanged.

A rejected live input latches `cosim-input-write-rejected` even after earlier
successful exchanges. The co-simulation failure owner retains the actual value
and reason, raises the shared runtime fault and safety hold, and pauses/zeros
native physics time immediately. Exchange runs after `FixedPreUpdate`; deferring
that projection until the next admission pass would integrate a failed point.
Binding contract failures, required-sample loss and rejected prediction loops
use the same stop boundary. The runtime fault remains terminal until scene
retirement. Ordinary rejected user commands keep their command-result contract.

`python3 scripts/api/test_connection_transaction.py --port <free-port>` runs the
eighteen-check authored Modelica-to-native failure gate twice in one process; `--windowed` runs that same
observer in the visible host. It checks master, native and Modelica endpoints after three
successful exchanges, then verifies
mass/centre-of-mass preservation, stopped native integration and stopped
Modelica advancement at the rejected communication point, and the completed master,
fixed, native and mission clocks while the original fault is still active. It also
checks retained parameter and native physics histories. On restart the native
recorder runs at 60 Hz and its final timestamp must be the third completed tick. It restarts the faulted
scene and requires the entire sequence to pass again. The incoming world must
be able to integrate valid points before encountering its own rejected input.

Joint measurements consume the completed native solve: prismatic `force` (N)
and revolute `torque` (N m) are signed on body2 along the positive coordinate
axis. `lunco-physics` retains passive damping impulses alongside constraint and
drive reactions, then publishes one completed-tick average through `JointForces`.
The measured port reads that report rather than reconstructing a spring force
or omitting velocity-only damping. Its native producer is required when the
joint port backend is installed.

`gravity_torque` (N m, revolute) and `gravity_force` (N, prismatic) are the
effort of gravity along the same coordinate, from every body the joint carries.
They come from the current pose, not from the solve: a controller, usually a
Modelica model, compensates gravity with the opposite effort. A joint in a
closed loop has no independent coordinate, so the port has no sample.
`QueryArticulation { id, base, point }` gives scripts the whole chain that
carries one body: its joints from the base outwards, the Jacobian of a point on
the body, the mass matrix and the gravity effort of each joint.
[`lunco_physics::articulation`](../../crates/lunco-physics/src/articulation.rs)
owns both. It ignores contacts, motors, limits and damping, and refuses closed
loops and joints that are not fixed, revolute or prismatic.

The USD-specific boundary is split between
[`lunco-usd-sim-domain`](../../crates/lunco-usd-sim-domain/),
[`lunco-usd-sim-domain-api`](../../crates/lunco-usd-sim-domain-api/),
[`lunco-usd-sim`](../../crates/lunco-usd-sim/),
[`lunco-usd-sim-cosim`](../../crates/lunco-usd-sim-cosim/), and
[`lunco-usd-sim-cosim-api`](../../crates/lunco-usd-sim-cosim-api/): the domain package
owns composed component-network facts, Modelica projection, and authored
synthesizer dispatch; the domain API package owns optional generated-source
queries; the vehicle package owns vehicle realization; and the cosim package
owns participant orchestration, wiring, readiness, and Modelica/script
exchange. The scene runtime owns scene admission and mounting. The
optional [`lunco-usd-sim-cosim-api`](../../crates/lunco-usd-sim-cosim-api/)
package owns the transport-facing cosim queries. Shared USD-simulation markers
and ordering are in the small
`lunco-usd-sim-core` protocol package.

## Core concepts

Defined in [`01-ontology.md`](01-ontology.md) section 4a:

- **`SimComponent`** — wraps a model instance; exposes named inputs / outputs.
  It is the prim's **port interface**, and it is published from the model's
  DECLARATION, not from its solution (see *Interface before solution* below).
- **`SimConnection`** — links a source port to a target port (FMI/SSP Connection)
- **`SimPort`** — metadata for a connectable interface point
- **`PortRegistry`** — the unified scalar-port surface (in `lunco-port-core::ports`) every
  participant reads/writes through; the cosim engine registers the built-in backends.
  `entity_port_infos` adds the same live values with owner-supplied type, unit,
  bounds, source, authority, and writability for `ReadPorts` and the
  Ports panel. `PortMetadata` stores source and authority as `Cow<'static, str>`:
  static backend labels are borrowed and dynamic labels remain owned. Live write
  validation still derives and checks current metadata; borrowing text does not
  cache permissions, bounds, owner identity or topology. API and lint-hook value
  projection own their output strings.
  `Unit` admits only finite conversion coefficients and implements reflexive
  equality. Shared `UnitReference` clones therefore use standard `Arc` identity
  equality; independently allocated definitions compare their complete values.
  This does not cache or bypass the surrounding live metadata checks.
  Live ownership selection retains the winning backend's optional slot from
  that resolution call. Handle creation, write preparation and batch preflight
  consume it within the same immutable World boundary. They do not resolve the
  same winning name twice. This is not a persistent owner cache: precedence,
  declarations, metadata, values, revision and slot identity remain live at each
  admission boundary, with unchanged rejection ordering.
  Avian named discovery derives immutable candidate slots from its authoritative
  `AVIAN` group/port table, retaining declaration order. Resolution, named
  declarations use that index and check matching groups' membership live.
  Metadata consumes the selected table slot under the same immutable World
  borrow. Full inspection enumerates the table directly.
  No entity membership, permissions, bounds or numeric samples are cached by
  this schema index.
  Native joint lower `-infinity` and upper `+infinity` limits map
  to absent port bounds, preserving unbounded travel. Other nonfinite bounds
  remain invalid metadata and reject writes. Map-backed `SimComponent` values
  use `ScalarPortMap`, which
  updates its identity key only when the set of port names changes; live samples
  remain independent of topology invalidation. Hot writers use borrowed-name
  `set`, or strict `set_existing` for declared inputs, and mark the component
  changed only when the sample actually differs. The shared `InputPorts`
  backend follows the same no-op change-detection rule for declared commands.
  At fixed cadence, compiled wires retain process-local backend slots and dense
  target indices; they rebuild on connection or `PortTopologyRevision` changes.
  Dynamic port surfaces use `PortMap<T>`, while names remain the authored and
  command identity. Map-backed Modelica and control ports, link-class outputs,
  shader inputs, and scene-property sinks resolve to owner slots before steady
  propagation. Shader live values retain empty slots for declared drives, so
  the first sample does not change the slot layout; authored-name fingerprints
  are refreshed only by structural setters. Active manual holds map to dense
  targets only when the hold set or compiled wiring changes; physics ticks read
  the retained target-aligned buffer without hashing port names.
  Shader metadata consumes the slot from the live declaration under the same
  immutable World borrow. Only a driven declaration supplies that slot; the
  metadata reader checks its current authored type, or the live type when no
  authored value exists. It does not retain permission across transactions.
  Modelica output snapshots are copied on `ModelicaModel` changes; the last
  admitted values remain the propagation source between solver responses.
  Modelica and scripted output copies use `ScalarPortMap::upsert_samples`.
  The destination retains slot hints aligned to the preceding source iteration,
  checks each live slot's layout and exact name, and resolves changed names
  through its canonical index. The checked mutable slot borrow supplies both
  name validation and the value update without resolving the handle again.
  Stable copies avoid name hashing and allocation;
  source reordering, same-size replacement, clear, clone and compaction cannot
  route a value to another name. Only sample/topology changes mark the component
  changed; hint maintenance does not. Modelica's reflected variable map and the
  completion-admission publication boundary remain the source contract.
  Structural publication uses `PortTopologyState::observe_if_changed` for
  auxiliary declarations and backend-neutral `ScalarPortContracts`. Their fingerprints are
  derived on first observation, their own component changes, and participant
  re-admission; ordinary sample changes reuse the recorded facts. Removal
  observers retire each component's recorded key. Backend reads still derive
  the full live contract before inspection or writes, independently of the
  structural publication pass.
  Binding revisions are raised by topology, endpoint, and Modelica lifecycle
  changes; an open-but-unsettled epoch is checked for readiness without
  repeatedly requesting a full connection and causal-graph reconciliation.
  The `ResMut<BindingRevision>` boundary is touched only when the epoch opens or
  seals, because Bevy observes a mutable dereference as a change even when an
  idempotent transition method leaves the resource's values unchanged.
  The composed Modelica-network membership fact has one shared cache in
  `lunco-usd-bevy-core::program`, keyed by stage asset, generation, and runtime
  instance. Initial program projection and co-simulation wiring reuse the same
  immutable set; generation changes replace stale entries, and scene teardown
  clears the cache.
- **`InputPorts` / `OutputPorts`** — an imperative producer's authored command
  inputs and runtime outputs. `InputPorts` accepts writes; `OutputPorts` is
  read-only and exposes values written by an authored program such as a
  Modelica drivetrain.
  A mobility root is identified separately by `lunco_core::MobilityRoot`;
  `OutputPorts` is never used as a vehicle marker.
  Direct Modelica/Python programs and generated Modelica outputs remain on
  `SimComponent` and are not copied into `OutputPorts`. Mobility output
  preparation classifies the composed program with the shared USD program
  resolver before asynchronous source loading; an invalid selected program
  cannot acquire an imperative output producer while its owner reports the error.
- **`PortSurface`** — a USD component's authored input/output names, directions,
  and scalar runtime endpoints. The component projector publishes the surface;
  the generic port registry validates reads and writes against its direction.
  Source wires retain the authored prim and port identity. The registry selects
  the declared output owner and reads its current sample, including native child
  endpoints. Wiring does not redirect a source around that ownership decision.
  Connection rejections include the source and sink names alongside the invalid
  sample or contract, and hold simulation before the write commits.
  The first-fault status event includes that cause on its visible summary line;
  additional diagnostic lines remain available in the event details. Port
  diagnostics use Rust's compact, lossless float representation for samples and
  bounds, so extreme limits use scientific notation.
- **Avian as a cosim participant** — Avian physics is wired in through a typed-port
  spec table (`AvianGroup`/`AvianPort`) plus a `PendingForces` component, not a
  bespoke `AvianSim` struct.

## The port surface (one telemetry + actuation API)

Native force application is an ordered transaction. `lunco-physics` reads the
actual Avian state through `AvianForceState`, validates a `BodyForce` batch with
`prepare_force_batch`, then applies that same batch through `apply_force_batch`.
Admission checks inverse-mass/inertia products, point-force moments, raw native
accumulator sums, and combined local/world acceleration before any contribution
is written. Reused `ForceBatchScratch` retains allocation capacity. Contact
points use grid-absolute `GridPos`; body-local forces remain local through
Avian's substeps. Avian owns widened `ComputedAngularInertia::tensor_f64()`
inversion and gyroscopic momentum arithmetic; its relative anisotropy selector
retains the same physical method across inertia scales. Application tensor
readers validate this maintained result rather than reconstructing an inverse.
Co-simulation, joint effort, and physical/raycast tire contact
consume this shared boundary. Each consumer owns its structured fault, Recent
Events error, and physics hold; co-simulation uses `cosim-native-force-range`
with the affected body's authored name and rejected numerical state.

After Avian applies constant producers, gravity and timestep scaling, the physics
owner checks final native velocity increments before the substep loop. Invalid
increments raise `physics-native-integration-range`, an Error event and a safety
hold; substeps, restitution, CCD and solver writeback cannot publish that
interval. Canonical body state remains finite and queryable. Post-substep cleanup
still retires transient accumulators. This boundary observes native producer
results instead of predicting a second persistent-force schedule.

`native_force_receiver_can_integrate` owns force eligibility: enabled dynamic
bodies consume physical effort. Held or wired effort retains its input identity
while prescribed/disabled intervals are consumed unused, and never transfers to
an ancestor. Collector and command admission share the same nearest-body resolver,
including deep authored hierarchies. New direct native force/actuator commands to such receivers reject
terminally with their body mode and disabled state. Command admission uses the
actual selected `PreparedPortWrite.backend_id()` and registered Avian backend,
so an unrelated Modelica input with the same name keeps its own contract.

A prim carrying both force and torque actuator APIs has independent
`PendingActuatorCommands.force_n` and `.torque_nm` values. Their ports and
consumers retain separate physical quantities throughout the same batch.
Live mass, inertia, or COM input changes wake a sleeping dynamic island through
Avian's supported wake command only when the admitted native property changes.
An unchanged held input does not prevent sleeping.

Every participant's state is exposed as **named scalar ports** through the shared
**`PortRegistry`** — the single surface wires, the HTTP API (`ListPorts`/`ReadPorts`/
`GetPort`/`SetPorts`), the inspector, rhai, and Python all use. Avian rigid bodies, joints,
and sensors are exposed declaratively via the `AVIAN` spec table (an `AvianGroup`
per kind), not a mirror component. Each group owns its port and metadata contract key
and its lifecycle/structural invalidation hook, including checks for in-place
values that change membership. Live samples are excluded from the key. The
available ports:

The registry resolves each named write from the owners' live declarations.
`PortBackend::declare_ports` receives a `PortDeclarationQuery`: inspection
collects every row or an exact-name selection, while a named query borrows one
exact name and causality side. Each declaration includes its optional
process-local slot; this single query supplies ownership, direction and slot
together. `PortBackend::metadata` receives that live slot as its final argument,
so indexed owners use the declared location without repeating name resolution.
Coalesced owner inspection retains the first declaration's slot while merging
directions; owners with distinct input/output entries select their shared
contract within that declaration's group. Indexed owners query
that name directly; static owners publish borrowed names through the same
boundary. Inspection retains the declared slot in its owner handle. Selected
inspection filters declarations before copying names or sampling metadata and
values. Selections through `declare_map` use `PortMap::slots_for_names`, which
resolves unique names through the existing index and yields opaque handles in
live slot order. Request/hash iteration cannot change the backend's row order. Missing
names are omitted; declared unsampled ports remain selectable. Runtime UI
projection uses the same selection and reads only available samples. The backend
validates each selected entry's optional stored value through the same generic
helper. Runtime output aliases require a live `Port` endpoint; scalar declarations remain visible before their first
sample. Endpoint membership is checked against the current World.
Every declared direction and owner of a selected name remains visible. Named
validation does not materialize or copy the complete surface, and metadata
comes from the selected live owner without another declaration lookup;
a pending topology-publication pass cannot conceal changed bounds, direction,
writability or a removed port.
`write_port`, direction-constrained writes, and `resolve_input` share that
winner; once selected, an owner refusal is terminal and cannot fall through to
a shadowed port. Output-only owners do not shadow input writes. `ReleasePort`
and `ReleaseControl` clear named or all local setpoint holds without writing
values. `PortHolds` retains controller and authored-program setpoints in
separate layers. `SetPorts` and live `SetModelInput` assign Twin-owned
Lifecycle and Simulation Rhai writes to the program layer; lifecycle writes
keep their `RuntimeClock::None` context and enter through the ordered input
queue. Controller, UI, and external command writes use the controller layer.
Controller input takes precedence over authored program guidance, which takes
precedence over the wiring fabric. The input owner resolves this priority before
committing immediate or queued writes, including unwired inputs. It validates
every effective backend write before changing any endpoint or hold layer; a
rejected transaction preserves both. The
`ReleaseControlInputs` lifecycle release clears only controller-owned holds,
so an autopilot's authored program setpoints survive possession release.
Despawn retires holds for that exact entity lease. A deleted endpoint cannot
leave a level for a future entity or fault the surviving exchange; missing
identity on a still-live held endpoint remains an invalid-state failure.
Authored control policy uses named `SetPorts` writes for explicit setpoints.
When a session gives up control, the
[`control.input.release`](hook-policies.md#control-release) hook may return
setpoints for the released vessel's command inputs; the exchange validates them
and writes them as program setpoints.
`lunco-cosim-core::LayeredInputWriter` is the typed callback contract for live
input adapters. `CoSimPlugin` installs its implementation at the existing
transaction owner; Modelica core uses it for both immediate and admitted
fixed-tick input changes, retaining the original command provenance. A live
participant without this owner rejects its input instead of writing around
control priority. Standalone editor models keep their document-owned port
writer and do not require the physics/API orchestration stack.
All `SetPorts` inputs are levels, including body force/torque and generic actuator
commands. The exchange reapplies a held level every fixed cycle even without a
wire. Release removes the requested hold without writing a replacement endpoint
value; an unwired force stops after its last admitted native interval, and a
wired input resumes its authored source. A one-interval force pulse explicitly
sets the level and releases it at the following simulation callback, as in the
`planetary_flight_surface` gate. A force input is not an impulse-valued port.

| Kind | Ports |
|---|---|
| **Rigid body** | out: `position_{x,y,z}`, `velocity_{x,y,z}`, `quat_{w,x,y,z}`, `yaw`/`pitch`/`roll`, `angvel_{x,y,z}`; in: `force_{x,y,z}`, `force_local_{x,y,z}`, `torque_{x,y,z}`, `mass`, `inertia_{xx,yy,zz}`, `com_{x,y,z}` |
| **Revolute joint** | `angle` (out = measured, in = drives `AngularMotor`); out: `angular_velocity`, `torque`, `gravity_torque` |
| **Prismatic joint** | `displacement` (out = slider offset, in = drives `LinearMotor`); out: `velocity`, `force`, `gravity_force` |
| **Avian observations** | Native rigid-body/contact ports plus generic ray ray_distance, ray_hit_valid, hit point/normal, and sample time |
| **Modelica sensor conversions** | IMU, altimeter, attitude estimator, and touchdown models with authored inputs/outputs wires |
| **Modelica / hardware** | model `input`/`output` vars; `value` / `raw` |
| **Imperative producer** | authored `inputs:*` commands and read-only `outputs:*` values through `InputPorts` / `OutputPorts` |
| **USD physical component** | authored component `inputs:*` and `outputs:*` through its direction-aware `PortSurface` |

Full closures plus the group key/invalidation contract live in
[`../../crates/lunco-cosim/README.md`](../../crates/lunco-cosim/README.md). USD
authoring of joints + sensors is in [`21-domain-usd.md`](21-domain-usd.md);
vehicle/lander modeling that builds on this surface is in
[`33-spacecraft-modeling.md`](33-spacecraft-modeling.md).

## Execution pipeline

### One propagation fabric and one reader path

`lunco-cosim::systems::propagate::propagate_connections` is the sole scalar
connection and held-input transaction. It reads source endpoints and writes target endpoints
through the shared `PortRegistry`; it does not query Modelica, Avian, or a
particular vehicle directly. `SimConnection` topology is compiled into one
generation-aware `PropagationCache` and resolved endpoint handles are reused
until the bound connection set, port contracts, or hold membership changes.

Layered `PortHolds` are indexed by entity, then port name. Layer value changes
advance a sample revision; adding or removing a held endpoint also advances a
membership revision. Compiled targets are the union of wired and held inputs,
with shared endpoints interned once. Only membership changes rebuild that union.
Held endpoints require unique nonzero global entity identities; invalid identity
raises `cosim-held-input-identity-invalid` before any exchange write.
Propagation maps active holds to target indices when their sample revision or
the compiled fabric changes, retaining a target-aligned scalar buffer across
physics ticks. It does not clone the hold map, hash names, or rebuild the hold
projection per tick. The flat hold snapshot is reserved for presentation consumers.

External joint-effort application orders all active `JointTorqueActuator`
couplings through `lunco-physics::ordered_physics_entities` using their authored
`PhysicsOrderKey`. Missing, empty, or duplicate keys raise
`cosim-joint-effort-order-invalid` and stop physics before feedback, brake state,
or body force accumulators change. USD's joint projection publishes those keys;
programmatic producers must supply their own stable source identity.

Propagation keeps its accumulator, hold projection, and diagnostic staging
buffers in the shared `PropagationCache`. A target's first successful write in a compiled
fabric records its index and publishes to the scene-owned landed ledger. A dense
publication acknowledgement suppresses further success notifications until
the fabric rebuilds. Every write and failed-write ledger check remains live.
`SceneTeardown` clears the propagation cache together with diagnostics, holds
and binding state, so acknowledgements cannot outlive their ledger. Live
broken/pending snapshots share those
compiled names as `Arc<str>` instead of cloning a `String`; warning keys and
labels are built only on the first terminal fault, not on every failed tick.

CPU trace phases separate `cosim_exchange_topology` (change admission and
rebuild), `cosim_exchange_accumulate` (source reads and affine summation),
`cosim_exchange_holds` (hold projection), `cosim_exchange_write` (live target
validation and application), and `cosim_exchange_diagnostics` (ledger and
snapshot publication). They are nested within the single propagation owner;
their time must not be added to that owner's duration.

Network control frames contain ordered writes or named/all release actions.
`SetPortsBatch` remains an atomic authoritative simulation command. On clients
it is available only when every participant is an existing local embodiment;
shared client targets and authenticated network batches reject before admission
or mutation. It has no wire channel: ordered network controls are single-target
`SetPorts`, `ReleasePort` and `ReleaseControl`, with one sequence per vessel.
Authenticated receipt only buffers an action; it cannot change a persistent
hold. The fixed consumer commits the earliest pending action once per vessel,
in stable target order, through the co-simulation transaction owner. Its sequence
acknowledgement advances after successful application. Local prediction and wire
capture consume `PortControlCommitted` receipts, so rejected or pending commands
cannot be sent ahead of their actual commit. Reliable releases share the same
sequence fence as best-effort writes; delayed older writes cannot reinstall a
released hold. Replay restores the enrolled control surface and controller levels
through this owner, preserving unrelated authoritative physics state. A changed
control surface rejects unsupported history before mutation.

Participant adapters have explicit edges around this transaction: they publish
their outputs before propagation and consume their inputs after propagation.
`PortRegistry` is the only scalar endpoint reader/writer; API, inspector,
telemetry, and scripts use its resolved readers as well. `bind_connections`
remains the topology-admission step and is not a second propagation path.

Spatial transform propagation (BigSpace and Avian collider transforms) is a
different owner: it maintains world-space hierarchy and physics transforms,
not named scalar `SimConnection` wires. Keeping that distinction prevents a
second scalar propagation implementation while preserving the transform
system's own schedule and invalidation rules.

Co-simulation exchange and physics run on the shared fixed timestep. Accepted
Modelica snapshots publish at completion admission, which advances no clock:

```
SimulationCompletions (before clock projection, between pending fixed cycles,
                       and on driver response readiness):
  ModelicaSet::HandleResponses      — validate async results and release completed causal holds
  validate_usd_modelica_port_contracts → sync_modelica_outputs
                                   — initial/later committed snapshots and status → shared ports
First:
  ClockProjectionSet               — project remaining holds before sampling virtual time
FixedUpdate:
  SimTickSet                       — assign the prospective tick for the simulation systems
  1. script/native output sampling — committed physical observations on the shared boundary
  2. CosimSet::Propagate            — propagate_connections: source outputs → target inputs
                                       (force_* → PendingForces; joint angle/displacement → motor)
  3. CosimApplySet::ApplyForces     — apply_pending_forces: drain PendingForces into Avian Forces
  4. sync_inputs_to_modelica        — SimComponent.inputs → ModelicaModel.inputs
FixedPostUpdate:
  5. Modelica dispatch              — submit due steps from the interval-start inputs when
                                       this cycle integrates (physics clock live)
  6. Avian PhysicsSchedule          — integrate_positions, constraint solve, writeback
  7. raw Avian ray observations     — query after writeback; consumed by the next FixedUpdate
                                       (Avian outputs — Position / LinearVelocity — read on demand
                                        via PortRegistry; no separate read_avian_outputs snapshot system)

FixedLast:
  8. FixedCycleVerificationSet      — settle the native solver outcome and verify exact elapsed time
  9. FMI dispatch                   — submit due work for the accepted interval
     numerical telemetry            — sample only accepted intervals
```

The master loop reads outputs, propagates through connections, writes inputs,
then steps all engines — this is the FMI master algorithm.

Running Modelica participants read the admitted communication-point inputs and
hold them over their integration interval. The master validates completed
session/source/step identities before publishing their endpoint outputs. The
shared barrier covers every due Modelica participant; sink reachability does
not exempt a due participant from that barrier. Worker completion order never
chooses which participant value a tick observes. See
[`62-deterministic-runtime-and-async-boundaries.md`](62-deterministic-runtime-and-async-boundaries.md).

One reader of the simulation waits for no model: a browser page that follows a
host (`ModelResultAdmission::WhenArrived`). A page receives its worker's results
only between two frames, so the barrier would limit it to one fixed step per
frame, slower than its host. There a result enters when it arrives, and the
model's next step covers every period that has passed since, up to
`MAX_MACRO_STEP_DT`. The host's state is the authoritative one, and the page
corrects its own to it. A host, a desktop client and a page of its own session
keep the barrier.

## The macro-step contract (what step 6 actually promises)

The ordering above is *within* a tick. The other half of an FMI-CS master is the
**communication step** itself: the requested integration interval and which
completed transactions admit the next fixed tick.

**1. Communication points follow the fixed master clock.** Every model carries a
`communication_period_secs` and `next_communication_time`. The world still
advances on the simulation tick (60 Hz by default), but a Modelica participant is
not a per-tick render callback. Each interval retains the ordered input vector sampled at its
start coordinate; outputs are published at its declared endpoint. Intervening
master ticks cannot overwrite that interval's inputs. The last validated output
is held between endpoints. The USD
`LunCoProgramAPI` property `lunco:program:communicationPeriod` is the source of
truth. When the property is omitted (`communication_period_secs: None`), values
are exchanged on every tick at the live simulation rate. Longer authored periods
explicitly select multirate exchange with held outputs. An authored non-finite,
non-positive or over-sized value is a terminal model-configuration error and is
never replaced by that semantic default. At each communication point the period
must be a whole number of ticks at the rate in force, from one tick through
`MAX_MACRO_STEP_DT`; otherwise the participant faults. This master admits at most one asynchronous participant transaction per
fixed tick, so a sub-tick period is rejected instead of being silently
undersampled. The default exchanges state on every physics tick.
When the simulation rate changes inside an interval, the ticks already taken
keep their step and the interval closes on the last boundary within the period;
the next one is exact again.

**2. The macro step is `communication_point − current_time`, bounded by the
participant contract.**
`current_time` is the model's own clock (`stepper.time()`), reported back by the
worker. A `TimeTransport.rate` burst therefore produces more Avian/Rhai fixed
ticks and proportionally more *declared* Modelica communication points, rather
than multiplying worker callbacks at the render cadence. The requested `dt`
must fit `MAX_MACRO_STEP_DT` (~0.18 s); an oversized request fails before
mutating solver state. Authored communication periods also satisfy the fixed
master-tick lattice. The worker
receives the master's sequence number and `[start_time, stop_time]`, validates
both against its own solver clock, and the main thread accepts only the exact
in-flight response at that endpoint. A worker result is still required before
the shared world crosses the communication point, so no stale value crosses a
causal boundary.

**3. Every active participant synchronizes at its communication points.**
The master dispatches the complete due Modelica set in stable participant order
before Avian integrates the same tick. Exchange is Jacobi: a step reads the
interval-start input sample and physics reads the previous step's committed
outputs, so the worker wave runs beside the native solver without changing
either input. Dispatch happens only when the physics clock projected in
`FixedPreUpdate` is live, which is when the cycle integrates; a held or paused
interval dispatches nothing. A fault raised during integration stops the
simulation, and a step already dispatched for that interval may still commit
its endpoint, as one dispatched before a pause does. FMI dispatch follows native
verification in `FixedLast`. Workers
may solve that set concurrently, but the next complete fixed cycle waits until
every due result is validated and committed. This includes telemetry,
electrical, and supervisory models: the absence of a native force consumer does
not grant a separate clock. A slower authored communication period changes the
due set; its last committed output is held between those points.

`SimulationBarrier` gates `FixedMain`, including SimTick, Rhai, controllers,
connection propagation, Modelica input sampling, and Avian. Results are consumed
by the single `SimulationCompletions` schedule before clock projection. The
fixed runner also services that schedule before checking a held pending cycle,
and the native driver services it on response readiness between app updates.
This admits already completed work without waiting for another render update;
unfinished work yields to the host. Readiness itself never consumes a receipt
or advances a clock. The same
completion boundary validates USD port contracts and publishes accepted Modelica
outputs/status. Initialized participants expose `Idle` and real initial outputs
while held; no physics tick is needed to observe readiness. Fixed propagation
and presentation read that one committed surface. Partial receipts do not require
another complete application update.

While a running solver is pending, elapsed pacing demand remains in the fixed
accumulator. User pause and scene preparation freeze demand. Rate changes alter
the number of fixed ticks admitted per wall second; they do not change the
physics quantum or the Modelica time interval associated with a tick. A step
already dispatched before a pause may commit its existing endpoint, but pause
dispatches no new steps and accrues no demand from paused wall time.

The same input latch serves default and slower communication periods. The
accepted step record contains that retained vector and its start/end coordinates.
Session replacement, reset, and failure retire any pending interval inputs;
user pause preserves a partially accumulated interval.

The composed topology tracks the full Modelica population and separately exposes
the reverse closure of native `CausalStateSink` endpoints for diagnostics.
Scenario dependency plans authorize access independently of clock membership.
Unresolved topology remains fail-closed during admission.

**4. Script participants use the same fixed-step transaction boundary.**
`sync_script_inputs` runs after causal propagation and physics actuation, then
the public `lunco_scripting::ScriptingSet` executes each Python/Rhai participant
once after `SimTickSet`, in `GlobalEntityId` order (local-only hosts use their
world-local entity key as a tie-breaker). Its output is published before the
next propagation phase, so the output is consumed on the following fixed tick.
A fixed-step event is eligible only when its recorded `sim_tick` is older than
current tick after `SimTickSet`; an event stamped at the boundary waits for a
later tick. Eligible events are delivered by a stable typed key, so producer
observer arrival order does not choose state-changing `on_event` order.
While paused, the next `Update` pass delivers discrete events without advancing
`SimTick`. A newly started or restarted scenario reads its current owner state
in `on_start` and does not replay an event batch from before that lifecycle
boundary. These named schedule edges prevent a script/physics algebraic cycle
from depending on incidental system order. Modelica input sampling and script
input sampling therefore occur at fixed schedule edges, not as unsynchronised
per-frame callbacks.

Rhai direct reads and writes require the calling scenario's declared access
plan even when the participant already belongs to the shared clock. The access
and admission contract is specified in
[`62-deterministic-runtime-and-async-boundaries.md`](62-deterministic-runtime-and-async-boundaries.md).

`CosimLag` exposes the communication gap for each live participant. Worker wall
time measures service latency; it never advances simulation time. The production
`modelica_initialization_network` gate checks both default and explicit 30 Hz
participants through 4x, 0.25x, pause, and resume, including Modelica's own `time`
coordinate.

**5. Steps are never coalesced.** A `Step` is an integration, not a setpoint.
The worker retains every ordered transaction with its interval-start input
sample. Parameter deltas coalesce only for the same entity, session and scalar
name; distinct scalars retain their FIFO slots. Compile requests may replace a
matching pending compile, never a `Step`. Backpressure bounds pending work without merging integration intervals
or retiming their inputs.

**6. Numerical backends own internal steps.** The worker asks
`LiveStepper::advance_to` to reach the exact communication point. Adaptive
sessions use Rumoca's maintained Model Exchange driver, including event
handling. Fixed prediction validates the target against its configured lattice
before integrating the same internal RK4 steps. Interval validation precedes
input admission; completion time and finite observations are checked before
publication. The worker does not implement a second numerical step planner.
See [`28-modelica-realtime-physics.md`](28-modelica-realtime-physics.md) §2a.

## FMI boundary and conformance claim

The native transaction boundary validates `stop_time` against the single
addition `start_time + dt`, following the endpoint calculation described for
[`fmi3DoStep`](https://fmi-standard.org/docs/3.0.2/#fmi3DoStep). Request and
completion admission share one finite-time comparison with an allowance of
32 machine epsilons at the timestamp's scale. This allowance covers floating
point representation, not solver error or permission to return stale state.
Non-finite clocks and intervals too small to advance their represented start
time fail before input admission.

The contract above is deliberately an **FMI-CS-shaped master algorithm**, not a
claim that the current Modelica worker is already an FMI implementation. The
native Modelica and FMI 3 Co-Simulation backends share these master invariants:

* one authoritative simulation time and explicit communication points;
* input snapshots at a communication point;
* a positive, bounded communication step;
* zero-order hold of the last validated outputs between points;
* conservative waiting for every due active participant; and
* explicit faulting instead of releasing a failed coupled step as if it had
  completed.

`lunco-fmi` loads and validates `modelDescription.xml`, preserves value
references and scalar engineering contracts, and runs the FMI 3 Co-Simulation
lifecycle on its native worker. The importer declines Event Mode and early
return; FMUs handle internal events. The importer requires `lastSuccessfulTime`
to match the requested communication point within its timestamp tolerance.
FMI permits that value to deviate from the requested endpoint even when
`earlyReturn` is false; the owner faults such a response because the current
master cannot synchronize all participants at the reported time. An early
return or event-handling response also faults because the current master cannot
synchronize participants at an intermediate time. Supporting those FMI
features requires a master-visible
intermediate communication point that reschedules the complete due participant
set. See the [FMI 3.0.2 specification](https://fmi-standard.org/docs/3.0.2/).

The FMU adapter uses the existing port/connection boundary and conservative
scheduler. FMI Model Exchange requires a separate solver integration and is
not admitted as an FMI-CS participant. The native profile supports scalar
Float64 ports. Other types, arrays, Scheduled Execution clocks and externally
hosted FMUs are rejected with owner diagnostics. Unit/range projection is
implemented, and the shared connection fabric compiles compatible unit
conversions. External FMU-to-FMU unit conversion, implicit coupling and broad
FMI conformance require separate qualification.

## Where the master loop fits

The pipeline above is the *body* of the per-tick advance. The layer that
**owns** the pipeline is `Twin` — the Bevy Resource introduced in
[`14-simulation-layers.md`](14-simulation-layers.md). The loop advances
the active `Run`s, which reference `Scenario`s materialised from
`twin.toml` `[scenarios.*]`. Today's implicit "one doc, one model,
steps forever" is the degenerate case: one implicit Twin, one implicit
Run, one participant — same master loop.

## Control plane vs data plane

The master loop is the **data plane**. Its fixed schedules run propagation,
input synchronization, native integration, and participant dispatch directly.
It must **never** be driven through the typed-command pipeline. A command
per tick — minting a request id, dispatching a Reflect event, recording a
`CommandResults` outcome — would put a `HashMap` insert and an envelope in
the hot loop for no benefit. Commands gate the run; the loop then runs free
(the ROS/F′ shape: a Service/Action call activates a node, whose rate group
ticks autonomously thereafter).

The **control plane** is typed commands (see AGENTS.md § 4.2 and
[`12-api.md`](12-api.md)). It owns discrete, occasional intents only:

| Plane | Examples | Mechanism |
|---|---|---|
| **Control** — discrete, occasional | `LoadScene`, `CompileModel`, `RunExperiment`, Pause/Resume/Reset, time-warp | typed `#[Command]` / `TwinCommand`. May return an `Ack` ("launched"); a long-running run then reports **completion/progress via domain state** (`Run.status`, `CompileStatus`, `RunStatus`), not a per-tick result endpoint. |
| **Data** — continuous, per-tick | the FMI master loop, the solver step, `run_scripted_models` | Fixed-schedule systems with typed simulation state. |
| **Live inputs** — high-frequency, latest-wins | joystick/throttle (`SetPorts`) | Named writes use the shared `PortRegistry`. External API, identified direct typed, local port-inspector, and non-Simulation Rhai `SetPorts`, `ReleasePort`, and `ReleaseControl` commands enter the bounded session queue and commit at the next fixed tick. Twin-owned Lifecycle Rhai writes also enter that queue and retain authored-program ownership; Simulation-clock Rhai and fixed-step controller writes stay in their owning pass. Network ControlStream frames keep their per-vessel input path. The receiver latches each named vehicle command until replacement or explicit `ReleasePort`/`ReleaseControl`; release returns it to authored wiring without synthesizing values. |
| **Modelica input injection** — discrete | `SetModelInput` | live API clients select a Modelica participant by `target_gid` from `ListEntities`; workbench clients select an editor document by `doc_id`. Live `SetModelInput` commands and local Modelica canvas writes are admitted to the shared next-fixed-tick queue, captured as typed Modelica changes, and applied through the shared layered input transaction. Twin-owned Lifecycle and Simulation Rhai use the program layer; controller/external input uses the controller layer. Editor-only models keep immediate document-owned writes; Simulation-clock Rhai writes remain derived behavior. |

For a batch `RunExperiment`, the deferred command acknowledgement contains the
exact `experiment_id` after registration; it does not wait for numerical
completion. Retain that identity and query `RunStatus`/`GetExperimentResult`
against the same run. Rhai may poll its deferred command result only to obtain
that acknowledgement, then polls domain state asynchronously. This preserves
the control-plane result correlation without adding per-tick results to the
command store.

Rule of thumb: **commands start/stop/configure a run and one-shot actions;
the simulation runs directly once started; live continuous inputs ride
ControlStream.** The result/request correlation machinery (the original deferred response,
`CommandResults`) stays on the discrete control surface and never enters
the per-tick loop. Async completion of long-running runs is reported via
domain state, so it is an explicit **non-goal** of the command-result store.

A result-returning command puts its command-specific payload in `Ack.data` and
returns it once on the command response (`{ id, ok, data?, error? }`). This is
the general response shape for allocated ids, queued status, generated text,
stdout, and similar request results. It is not a telemetry channel: a value
that changes during the simulation remains an authored `outputs:<name>` port
and is read through the port registry or a USD connection.

For authored simulation signals, use the complementary rule: a command enters
a producer through `inputs:<name>`, and a produced setpoint leaves through
`outputs:<name>`. The USD connection is the topology authority. `OutputPorts`
only stores values for an imperative producer; it is not a second signal graph
and must not shadow a solver-owned output.

### USD telemetry projection lifecycle

USD telemetry declarations and generated Modelica output aliases are projected
into the shared telemetry sampler once per relevant scene state. The projector
owns one initial discovery pass for prims that predate plugin installation;
after that, insert/remove observers for `UsdPrimPath`, generated-source and
signal-layout metadata, `SimComponent`, and ready port surfaces coalesce into a
single invalidation bit. Stage revisions and USD asset changes are checked as
scalar invalidation sources. The first invalidation in a dirty interval clears
stale markers and channels once; further changes coalesce until projection
finishes. The projector waits while prims are awaiting their stage or structural
USD projection, then rebuilds its path/output maps and channels against the
settled scene. Stable updates do not scan the entity population to rediscover
lifecycle changes.

A declaration on a Modelica network member may omit its target relationship.
The projector reuses the composed membership cache keyed by stage generation
and instance to recognize that owner while its generated port surface is pending.
The generated member-output alias map then binds the channel to the wrapper's
canonical output; the member never gains a second solver or sampled surface.
A metadata Scope without its own runtime surface is not a network member and
still requires an explicit measured target. The production
`telemetry_member_target_negative` scene exercises that rejection; the
`generated_member_telemetry.rhai` API check verifies wrapper ownership and live
retention on the Apollo electrical network.

The telemetry index and its emitted channels are derived scene state. Scene
teardown clears the index, and the next initial projection is the only bootstrap
for entities that existed before observer installation. Writers that replace
projection metadata must publish it through ECS insertion/removal lifecycle;
continuous Modelica output values stay outside this invalidation contract.

## Backend registry (dynamic, plugin-driven)

Backends self-register at app boot. Each domain crate ships a Bevy
plugin that inserts itself into `BackendRegistry`:

```rust
// lunco-modelica-core
impl Plugin for ModelicaBackendPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BackendRegistry>();     // idempotent
        app.world_mut().resource_mut::<BackendRegistry>()
            .register(Arc::new(ModelicaBackend));
    }
}
```

Dropping a crate removes its backend. Scenarios referencing missing
backends fail gracefully at load. FMU / Python / GMAT / DCP backends
arrive as separate crates — no core edits.

`Backend` + `Participant` traits live in `lunco-cosim`. See
[`14-simulation-layers.md`](14-simulation-layers.md) for the full
signatures and capability flags.

## Typed connections + island partitioning

Connections carry a kind:

```rust
pub enum ConnectionKind {
    Causal,   // output → input (signal). Our SimConnection today.
    Acausal,  // Modelica connect, FluidPort, Flange, Pin. Kirchhoff-style.
}
```

Acausal connections cannot cross cosim boundaries without losing
accuracy (fake algebraic loops delay one signal by a step). At Run
start, the **IslandPartitioner** (planned for Phase 2/3, not yet implemented) groups participants:

1. Union-find over participants connected by acausal edges.
2. Each island must share a backend that advertises
   `caps.can_absorb_acausal`. Otherwise → scenario-load error.
3. Backend `fuse()` collapses the island into one participant. For
   Modelica this means code-generating a wrapper `.mo` that replicates
   the connections as `connect()` equations and compiling once.
4. Inter-island connections remain as `SimConnection` and are propagated
   by the master each tick (causal only).

Result: three Modelica components wired by `FluidPort`s become one
flattened DAE with one stepper (Dymola's default behaviour). A
Modelica + Python mix becomes two islands bridged by causal signals
(classical cosim). Users can opt out per participant with
`explicit_boundary = true` for debugging.

Balloon case today: Modelica balloon + Avian rigid body, three causal
wires. Two islands, one causal bridge. No acausal edges → no fusion →
identical to today's behaviour. Partitioner lands without regression.

## Dynamic bodies, not Kinematic

Balloon (and other subsystem-driven bodies) are `RigidBody::Dynamic`.
Modelica's `netForce` flows through `SimConnection` into `AvianSim.inputs`,
then `apply_sim_forces` applies it via `Forces::apply_force`. Avian's own
integrator advances velocity and position. Gravity is projected by
[`lunco-environment`](23-domain-environment.md) onto Avian's standard
`ConstantLinearAcceleration` component — Modelica models no longer subtract
weight; they only produce aerodynamic / buoyancy force.

Current invariant: subsystem-driven bodies are Dynamic and receive forces
through the Avian force path. Direct `Position` writes are not a co-simulation
mechanism; this preserves change detection, single integration, and joint
collision response.

## Pause and time warp

Pause / resume / reset / time-warp are all `TwinCommand` variants
dispatched through the Twin resource. The master-loop pipeline reads
`Run.status` and `Run.rate_factor` each tick:

- **Pause** = `Run.status = Paused`. Master loop skips all pipeline
  steps. Wall time continues; sim time frozen. Parameter edits queue as
  `SetParam` TwinCommands and apply on Resume (Tunable semantics).
- **Resume** = `Run.status = Running`. Master loop resumes at the next
  FixedUpdate tick from the same `current_t`.
- **Reset** = bumps session id (existing mechanism), sends
  `ParticipantCommand::Reset` to every island, clears trace +
  input_log, `current_t = t_start`, `status = Idle`.
- **Time warp** = `Run.rate_factor` scales. Per-tick advance =
  `rate_factor × FixedUpdate.dt`. Clocks with different base dt scale
  proportionally. Global slider → same factor applied to every clock's
  rate (see [`15-adaptive-fidelity.md`](15-adaptive-fidelity.md)).

The Run resource is the single source of truth for pause, reset, and rate
changes. Toolbar, API, and scripts dispatch `TwinCommand`; they do not mutate
per-entity pause markers or physics time directly.

## Modelica public ports

External destinations and sources use Modelica `input` and `output` declarations
and matching typed USD ports. See the
[canonical public port contract](../../crates/lunco-cosim/README.md#modelica-public-ports)
for scoped initialization and terminal input/output rejection.

## USD-driven authoring (`lunco_usd_sim_cosim`)

Cosim programs and wires are declared in USD scenes — no per-scene Rust.
A program is a PRIM, with typed ports that CONNECT — the same shape
`UsdShade` gives a shader. The translator (`lunco-usd-sim-cosim`, registered by
`UsdSimCosimPlugin`) reads:

| Property | What it does |
|---|---|
| `uniform token info:implementationSource` | Selects exactly one implementation arm. The selected source asset's extension dispatches to Modelica or Python; a populated non-selected arm is invalid. |
| `uniform asset info:sourceAsset = @models/Balloon.mo@` | Names the program's file. The ENGINE follows from the extension, never from a second attribute: `.mo` opens the source, publishes `ModelicaModel` + `SimComponent` from the PARSE and dispatches `ModelicaCommand::Compile`; `.py` registers a `ScriptDocument` and attaches `ScriptedModel` + `SimComponent`, stepped by `lunco-scripting::run_scripted_models` each `FixedUpdate`. |
| `uniform string info:sourceCode` | The same, for a program authored in place rather than in a file. |
| `uniform bool lunco:program:realtimeSafe` | The author's promise that the program may drive a force on a client-predicted body (see [`28-modelica-realtime-physics.md`](28-modelica-realtime-physics.md)). |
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

A program that is bolted onto a thing — a guidance law, a battery, a supervisory script
— is a a `Scope` applying `LunCoProgramAPI` CHILD prim, so deleting the prim removes the behaviour. A prim
that IS a program — a vessel's own flight-control system, inseparable from the airframe
— authors the `info:*` properties on itself instead.

One projected owner admits one generic executable supervisor (Rhai or a built-in
driver), alongside its continuous Modelica participants. Compose related event
reactions through that supervisor's imports. Multiple generic program candidates
raise `usd-program-activation-failed` through the runtime-fault boundary before
an ambiguous policy can run. `authored_program_ambiguity` exercises a live atomic
edit that creates the invalid topology and expects this terminal diagnostic.

A wire is a native USD connection, authored on the prim that CONSUMES the value. The
same form serves within one prim (a model's output driving the body's force input) and
*between* prims (the target path simply names another one):

```usda
def Scope "Amplifier" (prepend apiSchemas = ["LunCoProgramAPI"]) {
    uniform asset info:sourceAsset = @models/Amplifier.mo@
    double inputs:signal.connect = </Scene/Oscillator.outputs:signal>
}
```

`rewire_usd_connections` resolves each connection to ECS entities and reconciles
one `SimConnection` per resolved edge. Immutable USD facts are cached by stage,
authored generation, and runtime-instance identity; Modelica membership and each
endpoint's connection/default/transform facts are read once per cache key. A
generated domain root's `inputs:` boundary is deferred until projection has
installed its `ModelicaModel`: the model-arrival event rechecks wiring, while
unchanged edge entities and binding state are retained. Changed or removed edges
still pass through the normal lifecycle. Scene teardown clears the stage-fact
cache. The connection system therefore waits for both entities **and** the
target's runtime contract; it never creates an edge merely to discover on a later
fixed tick that the port surface was absent.

Co-simulation owns the `UsdWiringDirty` latch. Endpoint contract and identity observers, removals, authored input and connection changes on admitted simulation endpoints, and authority changes wake
reconciliation; stable updates read the latch without scanning endpoint
entities for `Added<T>` matches.

Editor document previews compose the same stage-relative prim paths but own
render state only. Cosim discovery skips preview-only hierarchies, wiring
excludes preview descendants before indexing endpoints, and simulation owner
lookups match the current runtime instance while rejecting preview entities.
This keeps a preview copy from claiming a mounted scene connection or body.

Cosim prim source discovery and the Python-availability completion check share
one coalesced pending-prim set, implemented with the `PendingEntityWork`
contract from `lunco-usd-sim-core`. `UsdPrimPath` and `UsdSourcedCosim`
lifecycle observers add or retire entity IDs; one initial sweep covers prims
that existed before plugin installation. Both update gates then read the same
pending set, so settled scenes do not query every USD prim each frame. The
vehicle projector owns a separate instance of the same contract, so each
projection domain drains only its own work. Scene teardown clears each
scene-owned set.

Completion markers follow the same ownership split. `UsdSourcedCosim` records
source-facet discovery; only `lunco-usd-sim` publishes `UsdSimProcessed` after
native vehicle/physics projection. Co-simulation discovery, terminal source
errors, and source resets neither set nor clear the native marker. A program
and native facets on the same prim must both project, including mobility-root
identity and the wheel-support footprint consumed by terrain/body admission.
The `native_vehicle_projection` production observer checks native support
geometry and current contact samples alongside an advancing Modelica vehicle.

Modelica wrapper admission has its own owner-scoped set as well. Model and
cosim-owner additions queue an entity that lacks `SimComponent`; removing that
surface reopens wrapping, while removal of either owner component retires its
queued work. One initial discovery covers pre-existing unwrapped models, and
the wrapper's run condition and batch both consume this set rather than polling
the unwrapped population every Update.

Domain source resolution has a separate invalidation path. Each discovered
network root records its Modelica source assets; when a source class settles or
changes, only roots indexed under that asset are queued for synthesis. New USD
path/identity arrivals are discovered individually, and the domain projector is
not entered while its root work set is empty. Candidate roots stay out of the
projection work set until every referenced member source has a terminal class
verdict; asset arrival waves therefore do not repeatedly traverse a partially
resolved network. Invalid source verdicts are terminal and still reach
synthesis so the authored error is reported. A full discovery is reserved for
initial admission. Each canonical sink drain publishes one
`UsdSceneChangeBatch` with its projected generation, resynced paths, and
info-changed owning prim paths. The domain index maps canonical stage/root/member
paths back to their network roots: structural paths invalidate overlapping
network/member scopes, while non-transform info paths invalidate the exact
network root or a member subtree. Transform-only info paths advance the stage
generation without re-reading a network because synthesis does not consume
transforms. Every runtime network remains indexed against its canonical stage.
A changed USD asset requeues
indexed roots on that stage; a missed generation batch does the same as a safety
pass. Neither path scans every USD prim. Initial discovery snapshots the USD
prim entity IDs once, then processes at most 64 sorted candidates per app
update; any remaining work stays queued for the next update. Endpoint lifecycle
continues to requeue only its entity; the broader `UsdWiringDirty` latch is not
a domain-membership signal. Scene teardown clears the reverse index,
stage-generation cursor, and pending discovery/projection candidate sets;
resolved member-class facts remain reusable because they belong to shared
Modelica source assets, not a scene.
The same discovery pass records each root's selected synthesizer from its
already-read member role schemas. Projection reuses that root-scoped selection
until root/member invalidation or source rediscovery, so it does not
walk the component collection and query both role APIs a second time.
Prim arrivals whose stage asset is not ready wait in a stage-keyed set and are
requeued by that asset's readiness event, rather than being retried on stable
frames.

Generated-domain commits keep the authored telemetry index on the same read
surface as synthesis. Generation-zero results use the worker-built cache keyed
by prepared-plan identity, including ordinary stage plans and runtime-instance
plans; later canonical generations use their own generation-keyed index. This
keeps the initial full-stage telemetry scan off the app thread.

Generated Modelica source documents use the same lifecycle discipline: source
insert/replace queues only that wrapper for document synchronization, while a
one-time bootstrap covers pre-existing wrappers. Source insertion/removal and
document-link owners set the generated-metadata dirty flag consumed by the
publisher; plugin startup marks the first publication dirty as well. Solver
output does not invalidate generated source metadata, and no per-update
`Changed<GeneratedModelicaSource>` population scan is required.

The result: a multi-component, multi-language cosim is a USD edit, not
a Rust edit. `assets/scenes/tests/cosim_chain.usda` and its Rhai scenario
exercise the canonical chain (Modelica oscillator → Modelica amplifier → Avian
sphere) through the production runner in every build, beside a body without a
wire as the control. `python_cosim_chain.usda` references that scene and
replaces the amplifier with a Python program; it is the gate of the Python
adapter. Its scenario declares `TEST_REQUIRES = "python"`, so a binary built
without `--features python` skips it.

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

A model's INTERFACE — its `input Real …` and parameters — is a **declaration**
the parse already yields. Only its SOLUTION (`variables`, the outputs) needs the
solver. So `wrap_modelica_into_simcomponent` publishes the `SimComponent` as
soon as `ModelicaModel` exists, carrying the AST's inputs, with
`SimStatus::Compiling` until variables populate (`can_step()` already refuses to
step that state). `modelica_status()` is the single place that decides
Compiling / Running / Paused, so the bind and the per-tick sync cannot disagree.
The presentation bridge waits for that lifecycle to settle across the complete
current participant set and emits one aggregate readiness event per settled
set; it does not use status-message text as a deduplication key.

The fixed-step exchange implementation lives in
[`lunco-usd-sim-cosim::sync`](../../crates/lunco-usd-sim-cosim/src/sync.rs): it
copies Modelica and scripted participant values through the shared
`SimComponent` surface and projects authored event edges. USD participant
discovery and connection derivation remain separate owners in the parent
package. Scene admission and mounting are owned by
`lunco-usd-bevy-runtime-core`.

An initially discovered USD domain network owns a `UsdDomainProjection`
progress key through member-source resolution, synthesis, and generated
`SimComponent` publication. The shared fixed clock cannot advance while a
network's endpoint surface is unknown, and the binding epoch remains open until
that surface is published. Discovery is budgeted per update, so a root can be
classified several frames after its entity appears; the epoch also stays open
while `PendingDomainProjectionCandidates::discovery_open()` reports
unclassified candidates. A wire to a port a root has not yet generated is
therefore pending, while a port still missing after discovery, synthesis, and
compilation are terminal is a terminal authoring fault. The Modelica participant's compile key overlaps the
domain admission boundary before simulation resumes. For live edits, the
installed network remains authoritative while its replacement is prepared and
the new interface is admitted at the ordinary simulation boundary.

`SimComponent` publishes the declared input interface as soon as the parsed
Modelica declaration is available, with `SimStatus::Compiling` until the solver
has produced its initial state. A connection to an endpoint whose interface is
still pending remains pending; once that interface is terminal, an unknown
input is reported against the authored connection.

A **Python** program has the same explicit USD interface contract as a Modelica
program. `lunco-usd-sim` derives the declared scalar ports from the program prim
and the Python runtime consumes those values when the Python feature is enabled.
An asset with no authored `inputs:`/`outputs:` is source-only: it can be attached
and inspected, but it is not a runnable cosim participant and a wire to it must
be rejected as an undeclared port. The author adds the contract through
`AttachProgram` or an authored USD edit; the engine never guesses ports from
Python source.

### Attach a source-backed program

`AttachProgram` is the shared authoring command for Modelica, Python, Rhai, and
behaviour-tree source assets. It validates one explicit `ProgramAttachSpec`,
lowers it to one USD change set, journals it, and lets normal USD projection
create the runtime participant. Its `info:implementationSource = "sourceAsset"`
arm selects the runtime adapter by extension; its declared inputs and outputs
remain USD facts.

Rhai authors can use the `assembly_edit` tool without constructing the map by hand:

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

The palette uses the same command and only offers document-backed scene
primitives. A raw scene has no editable USD document layer, so it must be
promoted to a Twin before authoring. Program edits stay in USD; continuous
control math stays in Modelica or the owning Rust mechanism; Rhai remains
orchestration and test policy.

## Runtime scene control

The `LoadScene` typed command (registered by `UsdSimCosimPlugin`) reloads or
replaces the active scene without restarting the binary:

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"LoadScene","params":{"path":"lunco://scenes/luncosim/sandbox_scene.usda","root_prim":""}}'
```

It despawns every entity carrying `UsdPrimPath`, despawns every
`SimConnection`, force-reads the asset from disk, and spawns a fresh
root directly under the canonical `WorldGrid`. Authoring loop: edit `.usda`, curl, see
the new scene. Invalid or duplicate world-shell state is reported rather than
selecting an arbitrary grid.

`CosimStatus` (`ApiQueryProvider`) returns a snapshot of every
USD-driven cosim entity (`UsdSourcedCosim`) — position, velocity,
Modelica timing, propagated values, and bounded worker diagnostics — for live
introspection without log polling. Set `include_values: false` for a bounded
fleet view that omits input/output maps and verbose model/error details; the
default includes those values and full error reasons. Rhai fleet diagnostics can
set `include_entities: false` to read aggregate counts and Modelica worker
metrics without constructing per-participant rows.

## See also

- [`../../crates/lunco-cosim/README.md`](../../crates/lunco-cosim/README.md) — engineering docs
- [`../../crates/lunco-usd-sim/README.md`](../../crates/lunco-usd-sim/README.md) — vehicle translator details
- [`../../crates/lunco-usd-sim-cosim/`](../../crates/lunco-usd-sim-cosim/) — USD program discovery, wiring, readiness, and participant exchange
- [`../../crates/lunco-usd-bevy-runtime-core/`](../../crates/lunco-usd-bevy-runtime-core/) — scene admission, mounting, and live-stage lifecycle
- [`../../crates/lunco-usd-sim-cosim-api/`](../../crates/lunco-usd-sim-cosim-api/) — optional transport-facing cosimulation query providers
- [`20-domain-modelica.md`](20-domain-modelica.md) — Modelica-specific design
- [`23-domain-environment.md`](23-domain-environment.md) — environment/gravity integration
- `specs/014-modelica-simulation` — detailed Modelica spec

The `InitializationSampling` schedule in `lunco-cosim-core` reuses registered
physical producers before participant initialization. It does not advance clocks,
step models, propagate wires, or apply actuators. Environment and terrain producers
publish their current samples here while the normal fixed clock is held; pending
physical preparation remains at readiness, and invalid authored samples fault at
the producer. The celestial link owner refreshes its authored class catalog here
so nodes created during source projection declare their class ports before
input admission in the same frame. Participant initialization consumes
`lunco_cosim_core::initialization::initialization_inputs`.
This reads the registered causal source backends in propagation order, applies
SSP affine sums and authored hold priority, and admits only finite current samples.
Availability belongs to the selected port backend. Native pose and control ports
can publish while a Modelica participant on the same entity is compiling. The
Modelica backend withholds its own outputs while compiling or failed, through
the same session-state guard for named and resolved reads. Input values and
port topology remain independently available. A failed producer still rejects
initial admission with its error.
A declared scalar port can have no sample. Its stable slot accepts the first
published value without changing port topology; registry reads return unavailable
until then. Both direct USD programs and generated domain networks use this
admission before worker dispatch. The USD dispatcher retains a system-local
`QueryState` for pending sources; Bevy refreshes its archetype cache as new
entities arrive, so settled updates do not rebuild whole-world query metadata.
Pending entities still use the same sampling and ordered admission boundary.
Generated compile intents retain their pinned document owner while waiting and
reject a retired owner before dispatch.
The USD lifecycle publishes Modelica participant surfaces before rebuilding
connections, then admits initial inputs after that wiring transaction commits.
This gives initialization the complete authored connection set in the update
that exposes a generated participant.
When an authored source prim is present but its port surface is preparing,
the wiring owner publishes `PendingInputConnections` on the sink. A native source
also remains pending until its `UsdSimProcessed` projection boundary; identity or
an earlier partial surface does not establish complete native port publication.
That boundary invalidates wiring so endpoint contracts are reconciled.
Initialization waits for those connections unless an authored hold supplies the input. Wiring
clears the pending names when it publishes the actual edges. This preserves the
distinction between an unconnected input and a connection awaiting projection.
A producer preparing its first sample holds initialization at scene readiness;
its missing sample never becomes an initial zero. USD source dispatch combines
these samples with unconnected authored input values and passes the typed
`ModelicaCommand::Compile.initial_inputs` to Rumoca lowering. Declaration defaults
remain owned by the checked DAE. Reset captures current admitted inputs before
rebuilding; source replacements and automatic initialization retain those values.
Prepared graph identity includes exact initial-input bits.
Checked Modelica initialization publishes its t=0 observation through this same
schedule, allowing connected participants to initialize while the fixed clock is
held. A compiled participant is Idle until its first simulation tick.
The coupled coordinator gates sampling and certification on participant outcomes;
its complete [admission contract](20-domain-modelica.md#coupled-initial-admission)
retains source, wiring and physical-sample validation at final admission.

### Contact impact observation

A USD program may share its prim with a rigid body. Its authored native physical
inputs and outputs retain Avian ownership while the continuous model prepares.
USD program projection reads the native rigid-body and collider-contact port
groups and excludes those directions from the participant's declared interface.
There is no second name list. A controller that needs a physical input uses a
distinct model input and an explicit wire. This lets native contact observations
initialize an observer independently of the model on the observed body.

The native `contact_approach_speed` output is the maximum positive closing speed
from Avian's pre-solver contact points, in m/s. It reads the retained contact graph
on demand without allocating a debug snapshot. Separating contacts and no solid
contact have zero closing speed; an unavailable graph supplies no sample. Sensors
do not contribute. Body ports aggregate their attached native shapes. An authored
collision prim observes only its own cooked shapes, through a Bevy relationship
maintained when USD projects the source or recooks its native colliders. Removing
all of a source's shapes retires its native contact port surface; sibling parts do
not inherit that source's contacts. No contact samples are mirrored onto USD
entities. `part_contact_sources` qualifies part isolation, body aggregation and
unavailable observations on disabled shapes, including an authored Modelica
consumer. Co-simulation publishes the ordinary endpoint-ready lifecycle fact
when a source gains its native collider relationship, so USD wiring can admit
these inputs before Modelica compilation. Physical USD edits currently reset
the stage through the existing projection owner; partial body reload is TODO.
Wire this scalar directly into an authored Modelica impact
envelope; Modelica owns mass, energy and absorption capacity, while an authored
event and Rhai policy select the response. Collision event reporting is not
required to consume this physical observation. A connected event retains the
producer's value and tick. Its Rhai consumer runs on a later eligible pass; use
that retained event fact to react to a transient boundary violation instead of
rereading a current output that may already have cleared.

`LunCo.Sensors.ContactSpeedEnvelope` compares this observation with an explicit
positive `maximum_speed_mps`. Its `exceedance_ratio` is zero within the envelope
and the measured speed divided by that limit outside it. Connect that output to
a latched `LunCoEvent`; the retained event ratio and the model's admitted
`speed_limit_mps` explain the violation even after the contact sample clears.
This is an authored model-validity boundary, not an estimate of material damage
or energy absorption. The Twin owns the limit and must state its qualification
scope. A separate absorption model is needed to claim a survivable impact.
Rhai chooses whether the event warns, pauses the coupled object or restarts the
scene. The production `contact_impact_pause` gate uses native contact to compare
a 30 m/s joined-body impact against a 5 m/s test limit, checks the retained
warning and frozen Modelica clock, and keeps a lower-speed independent control
running. No per-frame detector or speed clamp is installed in Rust.
