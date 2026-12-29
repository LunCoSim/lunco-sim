# 12 — LunCoSim API

> Status: Active · Audience: integrators & tools driving LunCoSim over HTTP
>
> **TL;DR.** A transport-agnostic command/query API: typed commands and state
> reads exposed over HTTP at `/api/commands`. Start any binary with `--api` and
> drive the sim from scripts, agents, or the MCP bridge.

Typed API contracts and ECS runtime for LunCoSim. `lunco-api-core` owns the
lightweight in-process values and request/response types; `lunco-api` owns
ECS execution and discovery; `lunco-api-codec` owns JSON conversion at wire
boundaries; and `lunco-api-transport` exposes HTTP and browser adapters.

Command dispatch looks up the short name in Bevy's type registry. Discovery
and dispatch require a unique registered type with the command marker and
reflected event data. Both apply the caller's visibility policy. Replacing
the registration for one type preserves its identity.

Command admission validates the supplied typed values and their concrete serde
construction before triggering an event. This catches numeric overflow introduced
by narrowing inside tagged enums or opaque native vectors. Every `Entity` input
must resolve through the global registry; unknown IDs reject without falling
through to process-local entity bits. Peer serialization similarly rejects an
entity without a global identity. The explicit `sync_local` role is a peer-wire
rule: `globalize_command_ids_value` sends the placeholder and
`resolve_peer_command_ids_value` receives it, while local callers (API and
script commands) resolve a `sync_local` field like any other entity.

`ScheduleInventory` (owner `lunco-api`) reports the structure of every built
schedule: system count, exclusive and main-thread-only systems by name, deferred
systems, `apply_deferred` sync points, and the components/resources written by
the most systems. A running schedule is checked out of `Schedules`, so the
snapshot is captured in `First` and `Last` and rebuilt only when a schedule's
system count changes. `RenderInventory` (owner `lunco-render-api`, windowed
hosts only) reports entity and mesh counts with current view visibility and
shadow participation, lights by kind with shadow maps, the shadow maps drawn and
kept in the last rendered frame, every camera, and the
scene parts contributing the most mesh entities (`group_depth`, `group_limit`).
`ReadSky` (same owner) reports the computed sky of a scene on a body with air.
Together with `CosimStatus` participant sizes they describe what each frame is
asked to do, separately from how long it takes.

`EnginePerformance` exposes the core runtime's bounded render-frame history,
latest FPS/frame diagnostics, process and GPU memory (`()` when unmeasurable),
retained capacity and process-scoped sample counter.
Use this render-cadence query for frame distributions, including while simulation
is paused. `PhysicsPerformance` reports completed native physics steps;
`SimulationTimingProfile` reports fixed-loop service and retained demand. Their
clocks are distinct. See [telemetry ownership](telemetry-subsystem.md#engine-diagnostics-and-generic-visualization).
Native solver timings are exposed as `solver_swept_ccd_time_ms`,
`solver_prepare_constraints_time_ms`, `solver_solve_constraints_time_ms`, and
`solver_relax_velocities_time_ms`. Collision diagnostics expose
`collision_broad_phase_time_ms`, `collision_narrow_phase_time_ms`,
`collision_contacts`, and `collision_recycled_contacts`. These native phase
measurements complement the complete step duration; nested timings must not be
added as independent work.
The on-demand contact-graph audit reports `contact_graph_pairs` across native
active and sleeping pairs, `contact_graph_pairs_missing_entities` for pairs
with a retired endpoint, and `contact_graph_pairs_without_colliders` for pairs
with an endpoint lacking Avian's `ColliderMarker` (including retired entities).
These counts expose lifecycle failures independently of occupied graph slots;
they do not remove contacts or change solver admission.

## Quick Start

### 1. Start the simulator with API enabled

```bash
# Default port (4101)
target/debug/luncosim --api

# Custom port
target/debug/luncosim --api 8080
```

The `--api` flag enables the HTTP server. Without it, the sim runs normally with no network exposure.
The requested loopback port is claimed before the application starts its
window or simulation loop. If another process already owns that port, startup
fails with a non-zero exit and reports the bind error.

Each native API or asset listener runs on its own OS thread with a
current-thread Tokio runtime. Async requests are still multiplexed while
handlers await the ECS command bridge; each listener avoids creating a second
async worker pool sized to the machine's logical CPUs alongside Bevy's task
pools.

### 2. Test the API

```bash
# Run all tests
./scripts/api/test_api.sh

# Run rover drive demo
./scripts/api/demo_drive_rover.sh
```

### 3. Manual curl commands

```bash
# Health check
curl http://127.0.0.1:4101/api/health

# Discover all available commands
curl http://127.0.0.1:4101/api/commands/schema | jq .

# List all entities  (a POST request — there is no GET entities route)
curl -s http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ListEntities"}' | jq .

# Read selected ports from an entity by its numeric api_id.
# Discover exact names with ListPorts first.
curl -s http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ReadPorts","params":{"api_id":98466552102768,"port_names":["throttle","altitude"]}}' | jq .
```

## Endpoints

Three routes. Everything that acts on the world goes through the **one** command
funnel — entity listing/query included, as `ApiRequest` variants, not as REST
resources.

| Method | Endpoint | Description |
|---|---|---|
| `GET` | `/api/health` | Liveness. Answered by the transport thread; no world access. |
| `GET` | `/api/commands/schema` | The runtime `DiscoverSchema` — every callable command and field type, plus registered query names and their declared input/response contracts. |
| `POST` | `/api/commands` | Execute a tagged command or discovered query (`ListEntities`, `DiscoverSchema`, `SubscribeTelemetry`, `ReadPorts`, `GetReadiness`, and domain providers). |

## API Queries (Data Retrieval)

Queries return structured data from the simulation. They use the same `POST /api/commands` endpoint but do not cause side effects.

### Query Catalog

| Query | Parameters | Description |
|---|---|---|
| `GetDiagnostics` | Exactly one of `{"doc_id": u64}` or `{"scope": "loaded_stages" | "twin"}` | Read the current diagnostics snapshot for an open document or an explicit lint scope. `doc_id: 0` selects the active document when Workspace is installed. The query returns source channels, completion state, severity counts, and standardized diagnostics with stable code, owner, URI, source range, related locations, and remediation guidance. It is listed in `DiscoverSchema` with its parameter and response contract. |
| `GetReadiness` | `{}` | Read whether the scene is ready (`GET /api/ready`): simulation waits, preparation holds, faults, and presentation readiness. See [GetReadiness](#getreadiness). |
| `ListBundled` | `{}` | List the runtime example-model inventory (`bundled://` ids retained for the API contract) and the complete source inventory (`sources[]`) used by authored validation. |
| `ListOpenDocuments` | `{}` | List all documents currently open in the workspace, including origin and dirty state. |
| `ListRecentFiles` | `{}` | List recently opened files and Twins from `recents.json`. |
| `ListTwin` | `{"offset": u64, "limit": u64, "prefix": string}` | List files in the currently active Twin folder; `prefix` keeps Twin-relative paths that start with it (`/` separators, e.g. `workflow/`), so a tool that owns one folder lists only that folder. |
| `ReadActiveWorkspace` | `{}` | Read the active scope (`kind` is `twin` or `ephemeral`), its `scope_id` and root, or `open: false`. An ephemeral scope is not an authored Twin. |
| `ReadTwinDependencies` | `{}` | List every Twin that the active Twin uses, directly or through another one: `address` (`griffin+engine`), `owner`, `twin`, `version`, `uuid`, `folder`, `overridden_by`, `source` (repository or archive) with its `revision`, and `problem` with its `message` for an entry that cannot be used. |
| `ReadActiveTwinContract` | `{}` | Read the active authored Twin contract, or `open: false` when no authored Twin is open. |
| `GetSceneLoadingSettings` | `{}` | Read global, project, Twin and CLI scene-loading values, the effective and admitted source, the session scene override, and project-write status. |
| `GetPhysicsEscapeGuardSettings` | `{}` | Read system, project, and Twin finite-world escape settings and the effective value and source. |
| `GetTelemetryChannelLimitSettings` | `{}` | Read system, project, and Twin telemetry channel limits, the effective limit and source, and the limit the producers apply (`runtime`, `runtime_source`). |
| `ListSpawnCatalog` | `{}` | List authored spawnable USD entries, including their standard `doc` description, provenance, and spawn source. |
| `ListUsdAssetMetadata` | `{prefix?}` | List the scanned USD metadata projection used by the Scenarios menu and scripts. An optional `prefix` keeps only entries whose asset path starts with it; `count` is the returned entry count and `total` counts every scanned entry. `ready` distinguishes an incomplete asynchronous scan from an empty result, while each settled entry reports `read_ok`, `parse_ok`, and any corresponding error. |
| `ListLibrary` | `{"cursor": u64, "limit": u64, "filter": {...}}` | Search and list classes from admitted Modelica source libraries. |
| `ListCompileCandidates` | `{"doc_id": u64}` | List all non-package classes in a document that can be compiled. |
| `QueryExperimentBounds` | `{"doc_id": u64, "class": string?}` | Resolve simulation bounds (start, end, dt) for a class. |
| `CompileStatus` | `{"doc_id": u64}` | Get the current compilation and run state of a document. |
| `RunStatus` | `{"experiment_id": string}` | Get the status of a specific simulation run. |
| `ListRuns` | `{"doc_id": u64?}` | List all simulation runs, optionally filtered by document. |
| `GetExperimentResult` | `{"experiment_id": string, "variables": string[]?, "max_points": u64?}` | Retrieve trajectory samples and exact per-run unit/description metadata, filtered by the same series names. |
| `GetDocumentSource` | `{"doc_id": u64}` | Get the raw source code of a document (Modelica only). |
| `DescribeModel` | `{"doc_id": u64, "class": string?}` | Get structural info (components, pins, parameters) of a class. `generation` is the source generation the parsed syntax describes and can trail `document_generation` while a reparse is pending; compare it with `GetDocumentSource` before caching a description for a source revision. |
| `SnapshotVariables` | `{"doc_id": u64, "names": string[]?}` | Get current values and checked scalar metadata (unit, description, minimum, maximum) for simulation variables/inputs. |
| `FindModel` | `{"query": string, "limit": u64?}` | Fuzzy search across bundled, Twin, admitted source libraries, and open docs. Bundled results remain available in hosts without an active Workspace session; Twin/open-document matches are included when `WorkspacePlugin` is present. |
| `GetShareLink` | `{"doc_id": u64?}` | Generate a sharing URL for the document source. |
| `CosimStatus` | `{"include_values": bool?, "include_entities": bool?}` | List USD-driven cosim entities with live telemetry. Both options default to `true`; `include_values: false` omits input/output maps and verbose model/error details, while `include_entities: false` returns only counts, synchronization state, and an aggregate Modelica step profile. |
| `ReadPorts` | `{"api_id": u64, "port_names": string[], "direction": "in" \| "out"?}` | Read selected exposed ports and their owner-supplied type, unit, range, source, authority, and write contract. `port_names` requires 1–128 distinct names discovered with `ListPorts`. |
| `ReadPortsBatch` | `{"targets": [{"api_id": u64, "port_names": string[], "direction": "in" \| "out"?}, ...]}` | Read selected ports for multiple stable entity identities with one shared simulation tick. The selected result is limited to 128 rows across the batch. |
| `ReadModelicaStepSamples` | `{"targets": [{"api_id": u64, "input_names": string[], "output_names": string[]}, ...]}` | Read selected inputs and outputs from each Modelica participant's last accepted solver step, including session, step, and simulation-time interval. The selected result is limited to 128 rows across the batch. |
| `ReadActuatorStatus` | `{"api_id": u64, "command_port": string, "measured_port": string, "rate_port": string, "tolerance": f64, "rate_tolerance": f64}` | Report target, measured value, error, rate, limits, and whether an actuator is within position and motion tolerances. |
| `InspectVehicleTrail` | `{"id": u64}` | Read bounded solved-wheel contact history and its transient render publication: physical and rendered full widths, current contact, disconnected stroke endpoints, point counts, terrain/contact-mesh projection and terminal publication errors. Registered by the shared visual trail plugin in viewport and GPU recorder hosts. |
| `CausalTrace` | `{"target": u64, "correlation_id": u64?}` | Explain one semantic edge through its authored binding, selected port owner, USD connection/admission state, current measured channels, classified producer origin, and optional fixed-tick admission stamp. |
| `ReadSessionInputStream` | `{}` | Read the bounded in-memory capture of physical frames, admitted held/edge semantic inputs, external device readings and, on a network host, the committed actions of remote controllers, including producer, admission, and typed payload records. |
| `ReadSessionInputArchiveExport` | `{}` | Read the latest durable session-input archive export state, capture/export identities, filename, record and byte counts, and terminal failure. |
| `NetworkStatus` | `{}` | Read this peer's network session: `role`, `endpoint`, `connected`, `peers`, `host_rate_share` (on a client, the share of the requested simulation rate its host achieves while it cannot keep up, else empty), `following` (the session whose view this window shows), `last_error`, `invite_hint`, `local_session`, `scene_admitted` (a client has mounted the host's scene), `sessions` (session, name, authority), `control` (which session controls which endpoint), and on a client `refused_total` and `refused` (the latest commands the host did not apply, each with `command` and `reason`). Available in every build; a build without networking reports `standalone`. |

`ListOpenDocuments`, `ListRecentFiles`, and `ListTwin` are owned by
`lunco-workspace`, so they are available in windowed, headless, and offscreen
hosts whenever the API and Workspace plugins are enabled. Modelica registers
only Modelica-specific queries; a USD document does not depend on the Modelica
UI to appear in `ListOpenDocuments`.

### GetReadiness

`ready` is true only when nothing holds the simulation (`pending`,
`world_hold`, `preparation`), nothing has faulted, and no **required**
presentation item is pending. Presentation items are facts their owners
report into `lunco_readiness::presentation::PresentationReadiness`:

| Kind | Label | Owner | Pending while |
|---|---|---|---|
| `ui_mount` | `runtime UI` | `lunco-ui` | the manifest is being applied, or a surface with a visible exposure is not yet mounted and laid out |
| `first_frame` | `viewport` | `lunco-luncosim-ui` (the World that draws the window) | mesh assets are loading, a surface waits for its textures, a visual subsystem reports work on the status bus, the window's render views have not drawn the scene's mesh items with compiled pipelines, or the active Twin's workbench layout is not restored yet; reported once per scene. The main view stays covered until it resolves |
| `dataset` | the dataset id | `lunco-usd-bevy-runtime-core` | a dataset the composed scene consumes is not installed |

The `readiness.presentation` Rhai policy (`assets/scripting/policy/readiness.rhai`,
entry `presentation_requirement`) answers `required` or `optional` for each
item from `#{kind, label, detail}`. A required item is listed in
`presentation` and keeps `ready` false; a required dataset also holds the
simulation and the scene load. An optional item is listed in `degraded`: the
scene loads and runs without it. The shipped rule requires everything; a Twin
binds its own rule in its policy manifest, and a policy change re-decides
every pending item. The headless host has no viewport item, and the offscreen
recorder keeps its own render gate. The editor scene test
`scenes/tests/presentation_readiness/runner.usda` covers the optional, required
and restored cases, and the download prompt the window shows for each.

### GetDiagnostics

This provider is installed by `ApiQueryRegistryPlugin` and uses the same
`ApiQueryRegistry` as Rhai `query()`. A script reads an open document with:

```rhai
let report = query("GetDiagnostics", #{doc_id: document_id});
// When Workspace is installed, use doc_id: 0 for the active document.
```

An external caller sends the same query name through the existing command
envelope:

```bash
curl -s http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"GetDiagnostics","params":{"doc_id":42}}'
```

Use exactly one of `doc_id` and `scope`. Pass the exact document id returned by
`ListOpenDocuments` or the document open command; `doc_id: 0` selects the active
document when Workspace is installed. Document scope combines the compile
diagnostics with every installed producer channel. Scene scope reads the
current report from `RunLint` and never starts another lint pass. `scope` accepts
`loaded_stages` or `twin`.

Each diagnostic exposes `domain`, `source`, `code`, `severity`, `message`,
`uri`, `line`, `column`, `end_line`, `end_column`, `start_offset`, `end_offset`,
`subject`, `suggestion`, and `related`. Line and column are one-based;
byte-offset ranges are zero-based and half-open. Each source channel exposes
its analyzed `generation`, `revision`, `state`, `message`, and finding `count`.
Document channels can include `modelica.parser`, `modelica.rumoca-lint`,
`sysml.analysis`, and `usd.document-lint`; `diagnostics[]` uses the shared
cross-domain record with stable code, source range, subject, suggestion, and
related locations. The `scope` form reads the report produced by `RunLint`; it
does not start a lint pass. Call `RunLint` first and poll until `complete` is
true. The `loaded_stages` and `twin` scopes have independent status and
revision.
`complete` is true after every installed channel has reached a terminal state;
`ok` is true only for a completed report without errors. A warning-only report
is okay. A failed or unavailable producer stays visible in the channel status.
The document snapshot's top-level `revision` advances whenever its diagnostic
content changes. `DiscoverSchema` lists this contract, including the exactly-
one-of input rule.

`ReadPorts` and `ReadPortsBatch` are read-only projections of the shared `lunco-port-core::ports::PortRegistry`. Both require exact `port_names` discovered with `ListPorts`; names are never treated as filters or inferred from a prefix. The registry samples only selected names.

Each requested name answers with exactly one row, in the order of the request. A
name can be both an input and an output of one entity: the `angle` of a driven
joint is its commanded target and its measured angle. Without `direction` the row
is the output, and the input only when no output has that name, which is the rule
of `port(id, name)` in Rhai. `direction: "in"` reads the input, and `direction:
"out"` accepts outputs only. `ListPorts` lists both sides.
`ReadModelicaStepSamples` reads the exact input vector sent to a Modelica solver and the output vector returned by that same accepted step. Each participant's sample carries its session and step identities plus the input and output times; `sample: ()` means no step has been accepted in the current session. Its `sim_tick` records when the query read the participant snapshots, while the per-participant times identify the solver transaction itself.
Each returned port has `value` (`f64` when sampled, `()` when the declared
owner has no live sample), `metadata.type` (currently `scalar`), optional
typed `unit`, optional `frame`, optional inclusive `range` bounds, the owning
`source`, current control `authority`, and `writable`. Consumers must use
`writable` and the declared bounds before sending `SetPorts`; the command path
remains authoritative and rejects undeclared inputs rather than creating them.
A value that misses a limit only by rounding (at most 10⁻¹² of the larger limit)
is written as that limit; any larger excess is rejected. A limit that only marks
the largest number the solver can hold is no scale for this, so a negative mass
or damping is always rejected.
Input writes and fast-path input locators use the same precedence-winning
declared owner. A selected owner's refusal is terminal; it cannot redirect the
write to a lower-precedence owner. Live `RunLint` reports duplicate public
names as warnings.

`CausalTrace` is the read-only diagnostic path for answering “what happened to
this action?” after a semantic edge. Its bounded edge ledger is keyed by the
target API id and the edge's `correlation_id`; omit the id to select the newest
edge for that target. The response composes the existing owners:

- `control_binding.ports` shows the authored intent-to-port mapping.
- `port_surface[].selected_owner` is the first writable input owner selected
  by `PortRegistry`; `current_input` is a live snapshot, not a claim about a
  historical write.
- `connection_edges` reports the USD-derived edge and `pending`/`bound`/
  `failed` state.
- `joint_admission` reports target-related native joint admission, while
  `measured_channels` reports the latest retained `SignalRegistry` samples and
  provenance metadata. The trace is a read: a native physics channel shows up once
  a first trace or another reader has started its recording.
- `origin` reports API transport or Rhai route, phase, generation, sequence,
  the stable actor id for scenario-owned Rhai calls, and the caller-assigned
  `producer_id` for API, direct typed, or actorless Rhai input.
- `admission` is empty for deterministic Rhai simulation behavior. For an
  external discrete edge it reports the committed scene generation, effective
  `SimTick`, and per-tick sequence assigned before fixed-step delivery.

The `SimulateIntentEdge` command acknowledgement returns the edge's
`correlation_id`, supplied `producer_id`, and, for external submissions, the
same admission stamp. Use that returned id to query this exact edge while the
scene continues emitting later events.

External `SimulateIntent` acknowledgements also return `correlation_id`,
`producer_id`, and an admission stamp. API clients and direct typed producers must
send a nonzero `producer_id` and reuse it for every command from that producer;
actorless Rhai callers follow the same rule. Twin Rhai scenarios use their
stable actor identity and omit the field. The fixed-step commit publishes
`intent.hold` with the same producer id, correlation id, target id, held value,
and stamp. Local-embodiment interaction commands remain on the interaction
cadence and have no fixed-tick admission.

The typed command schema also exposes the source Editor's Twin-file workflow.
Open a Twin-relative buffer with `OpenTwinSource`, then persist the edited text
with `SaveSourceText`; saving is restricted to a registered Twin and a file
already open in that Editor. Set `update = true` to reload the saved asset
through its normal owner. `OpenTwinSource` also supports deliberate source-level
editing of an authored USD layer. This preserves its layer text; ordinary USD
document edits should continue to use typed USD operations and the document
journal.

An absent edge returns an API error. An edge with an incomplete downstream path
returns an empty or explicitly pending/failed stage, so a trace never turns a
missing actuator or measurement into a false success:

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"CausalTrace","params":{"target":1234,"correlation_id":5678}}' | jq
```

---

## Authoring a typed command

**Every user-facing intent is a typed `Command`.** UI clicks, HTTP API calls, MCP tool invocations, scripts, and AI agents all dispatch the *same* typed event; observers in domain code do the work. One input shape, one log line, one place to find every entry point.

The pattern is three macros from `lunco_core` (re-exporting `lunco-command-macro`).

### Defining a command

```rust
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::DocumentId;

/// Open a Modelica file and create a tab for it.
#[Command(default, simulation)]             // ← expands to:
pub struct OpenFile {                       //   Event, Reflect, Clone, Debug, Default + serde
    pub path: String,                       //   ReflectDeserialize + serde(default, deny_unknown_fields)
}
```

Every command names exactly one owner World: `simulation` (bodies, the editable USD stage, scripts, Modelica, co-simulation, time, sessions) or `window` (input capture, panels, cameras, viewports). A missing or doubled owner is a compile error; the reflected `ApiCommandMarker` carries the `WorldOwner`, and every `ApiQueryProvider` implements `owner()` the same way. Omit `default` when the struct can't sensibly default. Use `default` (the common case) so the HTTP API can fill in omitted fields. Empty unit-style commands take an empty named-fields body: `pub struct Ping {}`.

When UI or other producer packages need to emit a command without depending on
its runtime implementation, put the `#[Command]` payload in a focused contract
crate. The handler-owning package imports that type, declares its
`#[on_command]` observer, and lists the observer in its own
`register_commands!` call. That keeps reflection registration with the runtime
behavior while producers depend only on the stable typed event. Do not re-export
the payload through the handler crate.

### Defining the observer

```rust
#[on_command(OpenFile)]                     // ← emits an internal register helper
fn on_open_file(trigger: On<OpenFile>, mut commands: Commands) {
    let path = trigger.event().path.clone();
    /* … */
}
```

The macro keeps `trigger: On<X>` as the synthetic first parameter and binds `cmd = trigger.event()` automatically — bodies that already use `trigger.event()` work unchanged. New observer bodies should prefer `cmd.field`. The generated `__register_*` helper is an internal detail — never call it by hand; list the observer in `register_commands!` (below).

### Result-returning command handlers

Most commands are fire-and-forget (return `()`). A command whose caller needs a
result returns `Result<Ack, String>` for handler failures or
`Result<Ack, Reject>` for validation and state rejections:

```rust
#[on_command(RunPython)]
fn on_run_python(_t: On<RunPython>, backends: Res<ScriptBackends>) -> Result<Ack, String> {
    let out = backends.get(ScriptLanguage::Python)
        .ok_or("python backend not registered")?
        .eval(&cmd.code)?;
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api::api_value!({ "stdout": out }),
    )) // Ok → Succeeded, Err → Failed
}
```

`Reject` preserves the terminal `rejected` outcome for in-process callers and
maps to API `409 CommandRejected`. `String` errors remain `failed` and map to
`500 InternalError`; use them for errors after the command began running.

`Ack.data` is the command's generic response payload. The handler owns its
structured shape through the typed `HookValue` ABI; use it for request results
such as allocated ids, queued status, generated text, or stdout. The API adapter
converts it to the external response representation once. Live simulation
values do not belong in an acknowledgement — expose those as authored USD
`outputs:*` ports instead.

Deferred commands answer on the original request. `RunRhai`, for example,
waits in the bounded FIFO `Repl` cycle and returns its captured stdout or error
in the response body. In-process `cmd()` calls use the internal
`CommandResults` store only while the script is running; it is not an API
endpoint.

Active-document save wrappers pin the document/runtime lease at admission and
retain the original command identity and producer context while delegating to
the shared document-domain save owner. Their transport response follows the
child's terminal result, including queued USD writes. Changing the active tab
does not retarget an admitted command. Only the registry owning that document
may record the shared save command's result.

Modelica compile and Reset share the typed `ModelicaLifecycleCompletion`,
`ModelicaLifecycleReply` and `ModelicaLifecycleReceipt` contract. Success means
the exact initialized worker result was installed. Reset admits only an idle
compiled session, captures its class/library/session identity, and sends before
changing installed state. Its worker rebuild uses the retained immutable FMI
component and admitted solver plan; unrelated compiler/library changes cannot
retarget that factory. Current admitted inputs are refreshed. A retained draft remains visibly stale; Reset does
not silently compile it. Internal outcomes and workbench queries remain
available in the `ui+scripting` profile without the API transport feature.
The production gate `scripts/api/test_simulation_core_third_pass.py --case
modelica` exercises successful and rejected save/compile/reset outcomes, retained
installed state, busy-target rejection and command interleaving.

### Registering inside `Plugin::build`

```rust
// One source-of-truth list at module scope. Alphabetical for diff hygiene.
// Entries may be bare idents or `module::fn` paths — the path form lets
// observers live in split submodules without per-function import boilerplate.
register_commands!(
    on_open_file,
    on_compile_model,
    nav::on_set_view_mode,      // observer in a submodule → path form
    /* … */
);

impl Plugin for ModelicaCommandsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CloseDialogState>();   // resources
        register_all_commands(app);                // observers + reflect-types in one shot
    }
}
```

`register_commands!()` collapses a per-observer `__register_on_X(app)` boilerplate cascade into a single function call. Adding a new typed command is a three-line change: struct + observer + one entry in the list. (A future change to make commands self-register and drop the list entirely is tracked in [*TBD: grouped self-submitting command registration*](#tbd-grouped-self-submitting-command-registration) below.)

### Field types

- **`DocumentId`** is `Reflect`-derived in `lunco-doc` — use the typed `DocumentId` directly in command fields. **Never `u64` shims.** The HTTP-wire `{"doc_id": 1}` auto-converts via reflection.
- New domain identifier types should derive `Reflect` for the same reason. Adding `bevy_reflect = "0.18"` to a leaf crate is cheap (no renderer / ECS deps).

### Anti-patterns (do not do this)

```rust
// ✗ Hand-rolled equivalent of #[Command(default)] — verbose, drifts from canonical form
#[derive(Event, Reflect, Clone, Debug, Default)]
#[reflect(Event, Default)]
pub struct Foo { … }

// ✗ Hand-rolled registration — easy to forget either half, no auto-discovery
app.register_type::<Foo>().add_observer(on_foo);

// ✗ Threading u64 doc-ids through commands to dodge a Reflect requirement
pub struct Foo { pub doc_id: u64 }   // use DocumentId
```

### When NOT to use `#[Command]`

- **Notifications** (system tells the world "X happened"): `DocumentChanged`, `DocumentSaved`, lifecycle events. These are observed *by* domain crates, not invoked by users — hand-rolled `#[derive(Event, Clone, Debug)]` is fine.
- **High-frequency continuous signals** (joystick, drag deltas, telemetry): use the `ControlStream` channel in [`01-ontology.md`](01-ontology.md#controlstream), not the Command Bus.

---

## Command Execution (Side Effects)

Commands are typed — each domain crate defines its own command structs. The API discovers marked reflected commands automatically. Use `GET /api/commands/schema` to see the full list of available commands and their parameters. Application-level callers may select a workspace Twin by its `TwinId`; Twin-scoped Rhai commands receive their target from the typed runtime owner, and the bridge binds it to reflected Twin identity fields inside Rust. Twin-scoped Rhai query, command, hook, and policy-status results omit workspace selector fields recursively. Compound reflected `get()` and `get_setting()` reads follow the same rule, and direct selector-field reads return no value. `get_twin_setting()` and `get_exposure()` project their returned values through the same boundary. Script values and diagnostics translate private mount authorities to stable source identities. Both `ScriptingCatalog` and `ScriptComplete` hide workspace selector parameters from Twin-scoped command and query discovery; query response descriptions are withheld in that scope. Rhai code can select `ScriptingCatalog` sections with `sections: ["commands", "queries"]` to stay within the runtime value limit. Application scripts and external application APIs retain the workspace selector contract; no script scope receives the private mount lease. The registered concrete serde implementation owns omission: command and per-field defaults apply only to omitted values, and omitted optional fields are `None`. Optional wire values are raw values or `null`; enums use their serialized spellings, including declared renames. Supplied malformed values and unknown command fields reject before dispatch. The schema's Rust `Default` flag describes type registration rather than every field's omission rule. For a static, documented catalog generated from that runtime schema, see [`../commands-reference.md`](../commands-reference.md).
Unknown opaque mount tokens in diagnostics are replaced with a generic Twin
source marker when no lease metadata can map them to a stable identity.

### Common Commands

| Domain | Command | Description |
|---|---|---|
| **Control** | `SetPorts` | Write a vessel's named input ports (`throttle`/`steer`/`brake` for a rover; any FSW/Modelica/hardware port for other vessels). External API callers supply a stable nonzero `producer_id`; live writes are admitted for the next fixed tick and the acknowledgement returns the target, producer, correlation, and admission stamp. |
| **Control** | `ReleasePort` / `ReleaseControl` | Release one named hold, or all local input holds, at the admitted fixed tick. Release commands do not write replacement values. Twin policy writes explicit stop setpoints with `SetPorts`. External live API callers supply a stable nonzero `producer_id`; acknowledgements include the fixed-tick admission stamp. |
| **Control** | `ClaimControl` / `ReleaseControlClaim` | Claim or release a stable endpoint for the originating session without binding an avatar camera. |
| **Control** | `SimulateIntentEdge` | Emit one target-scoped semantic `pressed`, `released`, or `pulse` edge for a shared intent; the consuming Rhai/Modelica policy decides its meaning. |
| **Control** | `AcquireControl` | Acquire a target control surface, optionally binding the local presentation rig. |
| **Session** | `StartSessionInputCapture` / `StopSessionInputCapture` | Begin or finish bounded in-memory capture of physical frames and admitted semantic inputs. Stop is rejected while admitted inputs await their fixed-tick commit. |
| **Session** | `ClearSessionInputCapture` | Explicitly discard a stopped or failed in-memory session-input capture. |
| **Camera** | `FollowTarget` | Chase-camera a target through a selected or local camera rig. |
| | `FocusTarget` | Orbit-camera a target through a selected or local camera rig. |
| | `CaptureScreenshot` | Trigger an in-sim screenshot. |
| **USD** | `LoadScene` | Mount or reload a USD stage from `lunco://` or a stable logical-source `twin://` address; internal mount authorities are rejected. |
| **Workspace** | `SetProjectSceneLoading` | Persist or reset the specified open Twin's project-local automatic default-scene setting. The deferred response reports the storage outcome. |
| | `ApplyUsdOp` | Mutate a USD document via an atomic Op. |
| | `ApplyUsdOps` | Apply an ordered multi-op USD intent as one journal/undo change set. |
| | `WriteUsdLayer` | Check a whole USDA layer and write it to a file in one step. |
| | `SetUsdPreviewProjection` | Choose perspective or orthographic presentation for one explicit USD preview view. |
| | `SetUsdPreviewViewMode` | Switch one explicit preview view between the shared Visual and read-only Text presentations. |
| | `SetUsdPreviewTextLayer` | Choose the authored or composed generation-matched USDA snapshot shown by Text mode. |
| | `PanUsdPreviewView` / `ZoomUsdPreviewView` | Navigate one preview view through its presentation projection without mutating authored USD. |
| | `FrameUsdPreviewView` / `ResetUsdPreviewView` | Fit or restore one preview view using its projected bounds. |
| | `ExplodeUsdPreview` | Enable, update, or reset a deterministic transient explode pose for explicit parts of one ready USD preview. |
| | `AttachProgram` | Attach a source-backed program with explicit scalar ports, defaults, and USD connections. |
| **Time** | `ControlAnimation` | Play/pause/scrub/rate the USD animation preview (independent of the physics clock). |
| **Modelica** | `CompileModel` | Compile a specific class in a document. |
| | `SetModelInput` | Select a live Modelica participant with `target_gid` from `ListEntities`, or an editor model with `doc_id`; admit live inputs to the next fixed tick. Live API callers supply a stable nonzero `producer_id`, and the acknowledgement returns its target, correlation, and admission stamp. Editor-only models use their immediate input path. |
| | `RunActiveModel` | Start/Resume simulation of the active model. |
| | `PauseActiveModel` | Pause simulation. |
| | `ResetActiveModel` | Reset simulation to `t=0`. |
| **Workspace** | `OpenFile` | Open a file as a document. For USD, Modelica and SysML the result carries its `doc_id`, or the reason it did not open. |
| | `SaveAll` | Save all dirty documents to disk. |
| | `NewDocument` | Create a new untitled document of a registered kind and return its `doc_id`. |
| | `CreateTwin` | Create a new Twin folder and manifest. |
| | `AddTwin` | Add an existing Twin folder to the workspace. |
| **System** | `SetTheme` | Select one of the themes the `ui.theme.select` policy offers. |
| | `TogglePerfHud` | Show/hide the performance overlay. |
| **Test harness** | `RunPython` | Execute a Python script snippet. |

### Example: Drive a Rover

Control is a single generic command — `SetPorts` writes the vessel's named input
ports. A wheeled rover exposes `throttle`/`steer`/`brake`; each accepted value
persists at the receiver until replacement or an explicit `ReleasePort`/
`ReleaseControl`. A release is an ordered input and applies after earlier
admitted writes; it does not remove them from the input stream. `ReleaseControl`
clears local input holds and returns those inputs to authored wiring without
writing replacement values. External API calls to `SetPorts`, `ReleasePort`, and
`ReleaseControl` include a stable nonzero `producer_id` and are acknowledged
when admitted to the next fixed tick; the response carries the exact admission
stamp. The composed Modelica/Rhai controller reads those inputs and publishes
final motor and wheel-heading outputs through the authored port graph. A
release removes the local hold and returns the input to authored wiring; it
does not synthesize neutral or braking values.

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{
    "type": "ExecuteCommand",
    "command": "SetPorts",
    "params": {
      "target": 1234,
      "producer_id": 4821,
      "writes": [["throttle", 0.8], ["steer", 0.0]]
    }
  }'
```

### Example: Brake a Rover

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{
    "type": "ExecuteCommand",
    "command": "SetPorts",
    "params": {
      "target": 1234,
      "producer_id": 4821,
      "writes": [["brake", 1.0]]
    }
  }'
```

### Example: Emit a Discrete Intent Edge

Use the atomic edge command for a one-shot action such as release. The command
does not write a port; the target's authored policy consumes the resulting
`intent.edge` event.

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{
    "type": "ExecuteCommand",
    "command": "SimulateIntentEdge",
    "params": {
      "target": "01ARZ7NDEKTSV4M9",
      "intent": "release",
      "edge": "pulse",
      "producer_id": 4123
    }
  }'
```

### Example: Spawn an Entity

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{
    "type": "ExecuteCommand",
    "command": "SpawnEntity",
    "params": {
      "target": "01ARZ7NDEKTSV4M9",
      "entry_id": "ball_dynamic",
      "position": { "x": 0.0, "y": 2.0, "z": 0.0 }
    }
  }'
```

### Example: Reload USD scene at runtime

`LoadScene` despawns every entity carrying `UsdPrimPath` plus every
`SimConnection`, force-reads the asset from disk, and spawns a fresh
root parented directly under the canonical `WorldGrid`. Use after editing a `.usda` file to
pick up changes without restarting; malformed world-shell state fails visibly instead of
selecting an arbitrary grid.

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{
    "type": "ExecuteCommand",
    "command": "LoadScene",
    "params": {
      "path": "lunco://scenes/luncosim/sandbox_scene.usda",
      "root_prim": ""
    }
  }'
```

`root_prim` empty reads the stage's authored `defaultPrim` after the USD asset
has loaded. A stage without `defaultPrim` is rejected as an invalid scene mount;
the runtime never mounts `/`.

### Example: Control USD animation playback

`ControlAnimation` drives the animation-preview timeline that authored USD
`timeSamples` play on — **independent of the physics clock** (pausing here freezes
animation while the sim keeps running). Every field is optional, so one command covers
play / pause / scrub / rate.

```bash
# Pause the animation (physics keeps running)
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"ControlAnimation","params":{"playing":false}}'

# Scrub the playhead to 3.0 seconds
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"ControlAnimation","params":{"seek_secs":3.0}}'

# Resume at half speed
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"ControlAnimation","params":{"playing":true,"rate":0.5}}'
```

The same controls are in the Environment panel's **Animation** section. The window
plays authored animation on playheads of its own and follows each accepted command. See
[`19-unified-time-and-clock.md`](19-unified-time-and-clock.md) for the clock model.

### Example: Acquire control / Follow / Focus

The commands use generic producer, camera-rig, and target roles. Omitting
`source` or `camera` selects the local presentation role where the command
supports it:

```bash
# Take direct control (rover, spacecraft)
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"AcquireControl","params":{"target":"01ARZ...","bind_camera":true}}'

# Chase camera only — any SelectableRoot (balloons, props)
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"FollowTarget","params":{"target":"01ARZ..."}}'

# Orbit a celestial body
curl -X POST http://127.0.0.1:4101/api/commands \
  -d '{"type":"ExecuteCommand","command":"FocusTarget","params":{"target":"01ARZ..."}}'
```

Headless controllers can use `ClaimControl` before writing ports and
`ReleaseControlClaim` when the session relinquishes the endpoint. `AcquireControl`
combines the same authority transition with the local avatar's `ControlLink`
and camera binding. Each accepted release clears that controller's held inputs
at the next fixed tick while preserving authored program setpoints and physics
state; it does not write a stop value.

### Example: Live cosim status

`CosimStatus` returns one row per USD-driven cosim entity
(`UsdSourcedCosim`) with position, velocity, Modelica timing, status, and
propagated wire values by default. For fleet diagnostics, pass
`{"include_values":false}` to omit input/output maps and verbose model/error
strings; timing, status, counts, and bounded worker diagnostics remain available.
Compact error status is `Error`; the default full view includes its reason.
Both views retain `modelica_construction_profile` with worker task timings and
the participant's size: `modelica_var_count` (observed variables),
`input_count`, `output_count`, and `modelica_parameter_count`.
Uninstalled values are unavailable. Root `last_coupled_initialization` retains
the current scene's
last successful certification receipt (`scene_generation`, `solver_id`,
`construction_profile`), including after its transient actor
is retired. It clears with scene teardown and does not authorize another graph.
`status` exposes `Unbound`, `Compiling`, `Running`, `Paused`, or `Error` for
source-only and failed participants:

Set `include_entities` to `false` when a Rhai script needs only fleet metrics.
The response then has an empty `entities` array, `entity_count`, and
`modelica_step_profile` aggregates (`participants`, `samples`, mean/max worker
step duration, maximum response latency, and available maximum worker backlog).
This avoids copying per-participant strings into script values.

```bash
curl -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"CosimStatus","params":{}}' | jq
```

```json
{
  "data": {
    "entities": [
      {
        "name": "/SandboxScene/RedBalloon",
        "y": 17.27,
        "vy": 3.04,
        "has_simcomponent": true,
        "modelica_var_count": 7,
        "input_count": 1,
        "output_count": 2,
        "modelica_parameter_count": 4,
        "modelica_current_time": 9.62,
        "netForce": 44.16,
        "force_y_input": 44.16,
        "buoyancy": 71.55
      }
    ]
  }
}
```

## Response Format

### Success

The response to a command that finishes in a later update arrives when it
finishes, with its result or its failure. Commands that return no
command-specific data use the accepted response:

```json
{
  "data": {
    "accepted": true
  }
}
```

When a typed command returns an `Ack` with data, the same envelope carries that
payload:

```json
{
  "data": {
    "document_id": 1099511627776,
    "generation": 3
  }
}
```

Data responses include a `data` envelope. For example, `{"type":"ListEntities"}` returns:
```json
{
  "data": {
    "entities": [{
      "api_id": 98466552102768,
      "name": "Rocker Bogie",
      "type": "component",
      "control_bound": false,
      "celestial_body": false
    }],
    "count": 192
  }
}
```

### Entity presentation and identity

`ListEntities`, `QueryEntity`, and the scripting `list_entities()`/`name()` bridge
return the shared human-readable entity label in `name`. The resolver prefers
authored USD `ui:displayName`, then a catalog identity such as `rocker_bogie`
(`Rocker Bogie`), then the leaf of the projected `Name`. A generated runtime
prim suffix is therefore never an operator label.

The label is presentation only. `api_id`/`GlobalEntityId` is the stable machine
identity, and `QueryEntity` returns the complete `usd_prim_path` for canonical
USD addressing. Clients must use those identity fields for commands, selection,
replication, and diagnostics rather than parsing `name`.

### Error

```json
{
  "error": "Command 'UnknownCommand' not found or not API-accessible",
  "error_code": 400
}
```

`error_code` is the typed `ApiErrorCode`, and the HTTP status line carries the same
value (the wasm/JS bridge, which has no status line, reads `error_code`):

| code | meaning |
|---|---|
| `400` | `CommandNotFound` — no such command, or it is hidden from the API. |
| `404` | `EntityNotFound` — the `api_id` does not resolve. |
| `409` | `CommandRejected` — the command is valid, but the current simulation state cannot apply it. |
| `422` | `DeserializationError` — the command exists, but the `params` don't fit it (unknown field, wrong type, missing required field). Checked **synchronously**, before the command is accepted: a typo'd param is an error, never a `200 OK`. |
| `500` | `InternalError`. |

## Entity IDs

The API uses stable numeric `GlobalEntityId` values. Bevy `Entity` IDs are
process-local and recycled; the authored/runtime identity is the value exposed
as `api_id`.

Entity fields in command params accept numeric `api_id` values:
```json
{ "target": 42 }
```

## Adding the API to a New Binary

1. Add the core and transport dependencies to `Cargo.toml`:
```toml
lunco-api = { path = "../lunco-api" }
lunco-api-transport = { path = "../lunco-api-transport" }
```

2. Add `--api` CLI parsing:
```rust
fn parse_api_port() -> Option<u16> {
    let args: Vec<String> = std::env::args().collect();
    for i in 0..args.len() {
        if args[i] == "--api" {
            if i + 1 < args.len() {
                if let Ok(port) = args[i + 1].parse::<u16>() {
                    return Some(port);
                }
            }
            return Some(4101);
        }
    }
    None
}
```

3. Add the plugin conditionally:
```rust
let mut app = App::new();
// ... your plugins ...

if let Some(port) = parse_api_port() {
    app.add_plugins(lunco_api_transport::LunCoApiPlugin::new(
        lunco_api_transport::LunCoApiConfig {
            http_config: Some(lunco_api_transport::transports::HttpServerConfig { port }),
        },
    ));
    eprintln!("🌐 API server enabled on http://127.0.0.1:{}", port);
}

app.run();
```

## Architecture

There is one response envelope behind `POST /api/commands`. Its `data` is either
the command result or the result of a read-only provider:

1. **Reflect Event commands** — side effects. `OpenFile`,
   `MoveComponent`, `SetPorts`, etc. The executor reflects on the
   type, deserialises params, and triggers the matching `Event` for
   domain observers to handle. A result-returning observer puts its
   command-specific payload in `Ack.data`; a fire-and-forget observer returns
   `{"data":{"accepted":true}}`.

2. **Query providers** — return structured data.
   `ListBundled`, `ListTwin`, `ListLibrary`,
   `ListOpenDocuments` (and future entries from spec 033). Domain
   crates register implementations of `ApiQueryProvider` against the
   `ApiQueryRegistry`; the executor checks the reflected command namespace
   first and only uses the query registry when no reflected command has that
   name. HTTP invokes the provider deferred via `commands.queue` with immutable
   `&World` access; in-process scripting invokes the same read provider directly.
   Both return the resulting `ApiResponse::Ok { data }` to their transport.

The wire format is identical for both — `{"type":"ExecuteCommand","command":"...","params":{...}}` —
so callers don't need to know which path their command takes. The
executor differentiates internally.

`SceneCameraAudit` is owned by `lunco-usd-sim-cosim-api`. Its ordinary request
returns scene-camera identities and presentation roles. The optional boolean
`shadow_inputs: true` adds native main-world directional cascade matrices,
texel sizes, candidate counts and membership/pose/mesh fingerprints. Matrix coefficients
are column-major arrays of the native `f32` values' `u32` bits; there is no
precision conversion. `host_frame` is the optional Bevy main-loop counter,
not an FPS sample or proof of GPU submission. Missing native registrations,
visibility lists, transforms or meshes remain explicit unavailable values/flags.
Light, camera, caster and asset identities are process-scoped. Results are
sorted for comparison; visibility candidates are not draw calls. Non-boolean
requests reject with code 422. The read-only query shares the typed value ABI
with Rhai; JSON is introduced only by the external transport.

Fingerprints stream native fields through `lunco-hash::Fnv1a`, without serializing
the candidate list. They are non-cryptographic diagnostic keys. The optional
`shadow_caster_offset` and `shadow_caster_limit` select an exact raw-pose page
per map, sorted by native entity identity. Both require `shadow_inputs: true`;
the default limit is zero, and the maximum is 64. The response retains total,
offset, limit and completeness; unrequested raw candidates are unit. Negative,
non-integer or oversized pages reject with code 422. Pages from different
host frames must not be assembled into one claimed instantaneous snapshot.
Map camera names, activity and `camera_3d` distinguish native entries from
actual 3D candidates; a native cascade entry alone does not prove GPU work.

This audit supports performance diagnosis, not render-cache admission: it
does not capture material/pipeline revisions, shader uniforms, deformation,
texture/atlas allocation or GPU completion. No hook is required for this
projection of existing owner facts; selection, verdicts and reuse policy remain
with its consumer. `scripts/api/test_shadow_inputs_audit.py` runs the authored
positive and rejection checks through the production renderer.

```
┌────────────────────────────────────────────────────────────┐
│  HTTP Client (curl, Python, MCP, Browser)                  │
└────────────────────┬───────────────────────────────────────┘
                     │ POST /api/commands
                     ▼
┌────────────────────────────────────────────────────────────┐
│  lunco-api-transport                                       │
│  ┌──────────────┐                                         │
│  │ HTTP/Browser │                                         │
│  └──────┬───────┘                                         │
│         │ transport-neutral request/response              │
│         ▼                                                  │
│  lunco-api-codec                                           │
│  JSON ↔ typed values (wire boundary only)                  │
└────────────────────┬───────────────────────────────────────┘
                     │ typed request/response
                     ▼
┌────────────────────────────────────────────────────────────┐
│  lunco-api-core                                            │
│  ApiValue · ApiRequest · ApiResponse · schemas              │
└────────────────────┬───────────────────────────────────────┘
                     │
                     ▼
┌────────────────────────────────────────────────────────────┐
│  lunco-api                                                 │
│  ┌──────────────┐  ┌──────────────────┐  ┌──────────────┐ │
│  │ ApiExecutor  │→ │ ApiQueryRegistry │  │ ApiDiscovery │ │
│  │              │  │ → provider.exec  │  │              │ │
│  └──────────────┘  └─────┬────────────┘  └──────────────┘ │
│                          │ no                              │
│                          ▼                                 │
│                    ┌──────────────────┐                    │
│                    │ ApiCommandEvent  │  (Reflect dispatch)│
│                    └──────────────────┘                    │
└────────────────────┬───────────────────────────────────────┘
                     │ On<ApiCommandEvent>
                     ▼
┌────────────────────────────────────────────────────────────┐
│  Domain Observers (lunco-mobility, lunco-avatar, …)        │
│  Handle the command and mutate simulation state            │
└────────────────────────────────────────────────────────────┘
```

**Adding a new query endpoint** (data-returning): implement
`ApiQueryProvider` in the domain crate that owns the data, register
it in your plugin's `build` via
`app.world_mut().resource_mut::<ApiQueryRegistry>().register(...)`.
See `crates/lunco-modelica-api/src/lib.rs` for examples and
spec [`032-model-source-listing`](../../specs/032-model-source-listing/spec.md)
for the design.

The USD Assembly Editor's `InspectUsdViewport` query follows the same owner
rule. It reports the focused preview/view pair and all explicit USD preview
leases with their document, edit target, projected generation, independent view
ids, each view's mode, text layer, projection/orbit state, and the session's
`projection_ready`/`text_ready` boundaries. Pair it with `ListOpenDocuments`
and a captured screenshot to identify the exact open item before issuing a
typed authoring command.

The UI-owned `InspectUsdSelection` query reports the selection context for the
focused preview, or for an explicit open `preview` lease. Its `selected` and
`inspector_target` records carry exact `doc`/`preview`/prim-path identity,
composed `type_name`/`kind`, parent and assembly paths, and the existing typed
command/Rhai operation families. `selection_mode` is `none`, `single`, or
`multiple`; `requires_single_target`, `stale_selection_count`, and
`ambiguous_paths` make invalid targeting visible. It never exposes a display
name as identity and never mutates selection or authored USD. If the Assembly
Editor has no open preview, including when its viewport is not mounted, it
returns the typed `no_preview` state.

When the selected prim is an authored `Xform` with `kind = "component"`, its
operation families additionally advertise the recipe-driven `UpdateComponent`
workflow. The descriptor points to the Rhai `component_editor::update_plan`
facade, identifies the underlying
`assembly_builder::component_bundle_update_plan`, and states that the caller
must supply an explicit bundle recipe before proposing the returned typed
operations. Assemblies and geometry children do not receive this capability
by inference.

The built-in `ReadExposures` query reads the domain-neutral
`EngineExposures` registry used by runtime HTML/CSS surfaces and other
clients. Its `revision` is the change-detection boundary; callers can poll
without rebuilding unchanged views.

`StartSessionInputCapture`, `StopSessionInputCapture`, and
`ClearSessionInputCapture` control the bounded session-input buffer.
`StopSessionInputCapture` is rejected while an admitted input is still pending;
retry after the fixed-tick owner commits those records.
`ReadSessionInputStream` returns the active/latest capture identity and
physical-frame and semantic-input records with producer class, target identity,
committed scene generation, tick, and input
sequence. Semantic records also include the admitted command correlation id
and stable caller `producer_id`; Rhai records retain their route and actor when
available. API and direct typed callers use nonzero IDs that remain stable for
their session. Native application hosts can persist a completed capture through
`ExportSessionInputCapture`. `ReadSessionInputArchiveExport` reports the latest
capture and export IDs, bounded archive filename, record and byte counts, and
write/read-back result. This archive has no baseline manifest or playback
consumer, so it does not provide whole-session replay.

**Adding a new typed command** (side-effect): follow the existing
pattern in `skills/test-via-api/SKILL.md`.

### Deferred command responses

Commands that require work after dispatch register with
`lunco_core::DeferredCommandAppExt::register_deferred_command`, so an owner
below the transport layer can declare one. Registration uses the command's
Rust type identity. The reflected dispatcher scopes `lunco_core::PendingApiRequest`
around that command's handler, then clears it; concurrently queued requests
cannot share a handoff. Admission failures return a terminal response
immediately. For admitted work, the owner answers the original correlation id
exactly once: through `finish_command_result` or an `ApiResponseEvent` when it
depends on `lunco-api`, or by recording the outcome in `CommandResults` and
triggering `lunco_core::CommandSettled` when it does not. `StepSimulation`
settles that way once its cycles have run.
This is used by `CaptureScreenshot` and `RunRhai`; callers receive the
actual payload or error without a second endpoint or an exposed command id.

```bash
curl -s :4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"RunRhai","params":{"code":"print(2+2)"}}'
# → the response carries the script result, or an error, on this request
```

The response carries the actual payload or an error. Commands that complete
immediately may return their result directly; deferred commands keep this same
request open until their owning handler produces the result.
An admission handler that queues work returns `Result<CommandOutcome, String>`
with `Pending`; it must not record a successful acknowledgement before the
queued invocation executes. The owner completes or retires that pending result
through `finish_command_result`. If the handler instead records a synchronous
admission failure, the API dispatcher returns it on the deferred transport
correlation immediately. No queued operation is required to report that failure.

Long-running lifecycles (queued, progress, cancel) remain domain state, such as
an experiment's `RunStatus`, and are read through the owning query provider.

### TBD: grouped self-submitting command registration

Today each `#[on_command]` generates an internal `__register_*` helper
and the owning plugin enumerates its observers in a
`register_commands!(...)` list (bare idents or `module::fn` paths). The
list is hand-maintained and can drift — a forgotten entry silently
omits the command from the API surface.

**Proposed (Option C):** each `#[on_command(Cmd, group = "x")]`
self-submits its registration thunk into an `inventory` collection
(already a transitive dep via `bevy_reflect`; verified to work on
`wasm32-unknown-unknown` under wasm-bindgen). A plugin then registers
its commands with one call — `register_group(app, "x")` — and **no
list is maintained anywhere**.

The `group` tag is load-bearing: a flat global `register_all` would
register every command in every *linked* crate regardless of which
plugins are added, which breaks feature-gating (a command would become
API-triggerable whenever its crate compiles, not when its plugin is
added) and reintroduces the missing-resource panic class. The group
namespaces registration to the owning plugin, preserving per-plugin
scoping while removing the list.

Scope of the change (orthogonal to dispatch/results — pure
registration polish):
- macro: parse `group =`, emit `inventory::submit!`;
- `lunco-core`: a `CommandReg { group, register: fn(&mut App) }` type +
  `inventory::collect!` + `register_group`, plus an idempotency guard
  (re-running a group must not double-`add_observer`);
- `inventory` becomes a direct dep of `lunco-core`;
- migration: add `group = "…"` to every `#[on_command]` and replace
  each `register_commands!` + `register_all_commands(app)` with one
  `register_group(app, "…")` (~all commands, ~10 crates).

Failure mode shifts from "forgot a list line" to "wrong/missing
`group`" — mitigable by making `group` a const/enum rather than a free
string. Decision pending; current state stays on the explicit-list
form.

### External API visibility (optional)

Domain crates can hide Reflect events from the external API surface
without un-registering them, via the `ApiVisibility` resource (see
`crates/lunco-api/src/queries.rs`). Names pushed into
`hidden_commands` are filtered out of `discover_schema` and rejected
by `execute_command` with `CommandNotFound`. The events remain in the
Bevy type registry — GUI panels, tests, and observers dispatch them
unaffected.

No domain currently uses this; it's available for future surfaces
that want a runtime-toggleable opt-out.

## Binaries with API Support

| Binary | Flag | Default Port |
|---|---|---|
| `luncosim` | `--api [PORT]` | 4101 |
| `lunica` | `--api [PORT]` | 4101 |

## Troubleshooting

| Issue | Solution |
|---|---|
| Connection refused | Make sure sim was started with `--api` flag |
| "Command not found" | Check `/api/commands/schema` for available commands |
| "Entity not found" | `POST /api/commands` with `{"type":"ListEntities"}` for valid numeric api ids — there is no `GET /api/entities` route |
| `lunco_api_transport` not found in `Cargo.toml` | Add `lunco-api` and `lunco-api-transport`; the plugin is owned by the transport package |

### Owner-maintained reflected state

Types carrying `lunco_core::ReflectReadOnly` remain available to generic reflected
reads. Component/resource field writes reject that type before obtaining mutable
reflection. Generic component insertion/replacement through `add` rejects it too.
The same marker on a root field rejects writes through its name or
field index, including replacement of its containing component/resource. The domain's typed commands
remain its mutation boundary. `ModelicaVariables` uses this contract to preserve
its numerical inventory and layout-bound projections. `ModelicaModel` protects
its input/parameter maps through field metadata; source/control edits use
the existing typed Modelica and port commands.

Immutable ECS components with editable reflected fields register
`ReflectReplaceOnWrite` and reflection cloning. After the usual field and
authority checks, `set` edits a clone and inserts the complete component on
success. This lets the USD path index observe identity replacements. A failed
field edit leaves the previous identity intact.

### Twin source identity at presentation boundaries

Asset loading retains an opaque mount lease internally. Public script source
metadata (`InspectScriptDocument.asset_id` and `origin.uri`) uses the canonical
stable source URI; script diagnostic messages pass through the asset owner's
stable text projection. Source contents are returned verbatim. Registry errors
retain private tokens only in structured internal debug data, not Display text.
SysML consumers use `TwinSysmlAnalyses::state_for_source_identity`; mount-keyed
snapshot lookup remains private to the analysis owner. UI source-file matching
uses the same stable identity as analysis facts. Temporary mounts are not
persisted or authored source references. UUID-backed Twin identities survive
renames; the documented encoded-name identity applies to UUID-less sources.

Asset discovery carries `AssetFile.source_uri` as the stable public identity and
`asset_path` as the private native load address. Catalog IDs, program attachments,
source tabs and authored shader references use `source_uri`; readers, metadata
caches and worker leases use the native address. `SpawnSource::UsdFile` keeps
these two facts explicit. Its catalog collision keys use the stable source.

Shader commands resolve public sources through `load_source_uri`; journal edits
and command responses retain stable source URIs. `SaveDocument` and
`SaveAsDocument` inspect native USD dependency paths and reject references to
known current or retired private mounts and unresolved opaque mount tokens before writing. Document-relative
references remain relative. Script document metadata applies the same public
identity conversion at the HTTP query boundary.

`WriteUsdLayer {path, text}` writes a complete text layer without opening a
document. A worker parses the text and composes it at the file's own location,
so relative references resolve before the file exists. A syntax error, a missing
referenced layer, or a missing target prim is refused with its line, and the
file on disk stays as it was. Texture, model and script assets are not checked,
and a problem inside a referenced layer is returned in `warnings`. The answer
arrives after the write and carries `path`, `created`, `warnings`, and `doc_id`
when a document has the file open; that document takes the new text. The write is
refused when the document has unsaved edits or is read-only. Requests run one
after another, so a layer may reference the one written before it. A new file
inside an open Twin joins the Twin's index, so `OpenTwinScene` accepts it at once.

Shader document and undo/recorder state is owned by its admitted Twin root and
retires on `TwinClosed`, including reopening the same stable source. Engine shader
documents have explicit application lifetime. Replay validates the current source
owner before creating or modifying a shader document.


### Captured command contexts

`executor::trigger_command_with_context` dispatches an internal typed command
under its exact `ActiveCommandId` and optional transport correlation, then
restores its caller's context. Reflected dispatch uses the same scope owner.
The dispatcher's required context resources remain installed throughout nested
observer and queued-command delivery; scoping swaps their values in place.
Native UI actions pass no transport correlation; a deferred delegating owner
captures and forwards the original context before queueing work. `SaveScenario`
uses this boundary to return the actual `ApplyUsdOps` terminal acknowledgement.


`InjectWindowInput` also accepts `Focus { focused: bool }`. Its native input
adapter updates Window focus state and emits both aggregate `WindowFocused` and
typed Bevy focus messages. Synthetic typing composes focus, pointer and key
events; this contract is distinct from requesting OS window activation.
