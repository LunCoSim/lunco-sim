# 12 — LunCoSim API

> Status: Active · Audience: integrators and tools driving LunCoSim, and contributors adding commands or queries
>
> One typed command and query layer serves HTTP, MCP, Rhai and the UI. Start an
> application with `--api <port>`. Every command, with its fields, is in the
> generated [command reference](../commands-reference.md).

## Quick start

```bash
target/debug/luncosim --api 4101
curl http://127.0.0.1:4101/api/health
curl http://127.0.0.1:4101/api/commands/schema | jq .
curl -s http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' -d '{"type":"ListEntities"}' | jq .
curl -s http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ReadPorts","params":{"api_id":98466552102768,"port_names":["throttle"]}}' | jq .
```

- `luncosim`, `luncosim-server` and `lunica` take `--api [PORT]`; the default is
  4101. Without the flag there is no server.
- The port is claimed before the window or simulation starts. A port in use stops
  startup with a non-zero exit.
- **The API is a trusted local boundary.** It binds loopback only and has no user
  authentication. Never expose it. Remote users join through the authenticated
  networking path.
- Smoke test: `scripts/api/test_api.sh`. Demo: `scripts/api/demo_drive_rover.sh`.

## Endpoints

| Method | Endpoint | Answer |
|---|---|---|
| `GET` | `/api/health` | the process is alive; no world access |
| `GET` | `/api/ready` | `GetReadiness`; always 200, read `ready` |
| `GET` | `/api/diagnostics` | `GetBrokenConnections`: co-simulation wires that dropped their last write |
| `GET` | `/api/commands/schema` | `DiscoverSchema`: every callable command, field type and query contract |
| `POST` | `/api/commands` | runs a command or query |

There is no route per resource: `GET /api/entities` does not exist.

Request types are `ExecuteCommand`, `ListEntities`, `DiscoverSchema`,
`SubscribeTelemetry` and `UnsubscribeTelemetry`. Queries use `ExecuteCommand` too.

## Responses

| Case | Body |
|---|---|
| command without result data | `{"data": {"accepted": true}}` |
| command or query with data | `{"data": { … }}` |
| failure | `{"error": "…", "error_code": 400}` |

A command that finishes later answers on the same request when it finishes. There
is no command-id polling endpoint. The HTTP status equals `error_code`:

| Code | Meaning |
|---|---|
| 400 | `CommandNotFound`: unknown or hidden command |
| 403 | `Unauthorized`: the caller has no authority over the target |
| 404 | `EntityNotFound`: unknown `api_id` |
| 409 | `CommandRejected`: valid, but the current state refuses it |
| 422 | `DeserializationError`: unknown field, wrong type or missing field; checked before the command runs |
| 500 | `InternalError`: the command ran and failed |

**Omitted fields** take the command's own defaults; an omitted optional field is
none. A supplied malformed value or an unknown field is always rejected. The
schema's Rust `Default` flag does not describe per-field omission.

## Entity IDs

Commands take the numeric `api_id` (`GlobalEntityId`) from `ListEntities`. Bevy
entity ids are local and recycled; an unknown id is refused, never read as one.

`name` is a label for people: USD `ui:displayName`, else the catalog name, else
the prim name. Do not parse it. Use `api_id`, or `usd_prim_path` from `QueryEntity`.

## Driving a vessel

`SetPorts` writes named input ports; find the names with `ListPorts`.

```bash
curl -X POST http://127.0.0.1:4101/api/commands -H 'content-type: application/json' -d '{
  "type": "ExecuteCommand", "command": "SetPorts",
  "params": {"target": 98466552102768, "producer_id": 4821,
             "writes": [["throttle", 0.8], ["steer", 0.0]]}}'
```

- **A value holds until it is replaced or released.** To stop, write the stop value.
- `ReleasePort` and `ReleaseControl` remove your hold and return the input to its
  authored wiring. They do not brake.
- **`producer_id`**: an external caller sends one stable nonzero id with
  `SetPorts`, releases, `SetModelInput`, `SimulateIntent`, `SimulateIntentEdge`
  and `SpawnEntity`. The input is admitted to the next fixed tick, and the answer
  carries the admission stamp ([session input](command-journal.md)).
- Check `writable` and `range` first. An undeclared input is refused. A value that
  misses a limit only by rounding (10⁻¹² of the larger limit) is written as the limit.
- `ClaimControl` takes control without a camera. `AcquireControl` also binds the
  local view.
- `SimulateIntentEdge` sends one `pressed`, `released` or `pulse` edge. It writes no port.

```bash
# Spawn from the catalog (entry ids: ListSpawnCatalog)
-d '{"type":"ExecuteCommand","command":"SpawnEntity","params":{"entry_id":"ball_dynamic","position":[0.0,2.0,0.0],"producer_id":4821}}'
# Load or reload a scene
-d '{"type":"ExecuteCommand","command":"LoadScene","params":{"path":"lunco://scenes/luncosim/sandbox_scene.usda"}}'
# Animation playhead, independent of physics
-d '{"type":"ExecuteCommand","command":"ControlAnimation","params":{"playing":false,"seek_secs":3.0}}'
```

`LoadScene` takes `lunco://…` or a stable `twin://<source-identity>/…` address, not
a file path. An empty `root_prim` uses the stage's `defaultPrim`; a stage without
one is refused.

## Queries

Queries read state and change nothing. `DiscoverSchema` lists all of them with
their contracts. The most used:

| Query | Use |
|---|---|
| `GetReadiness` | is the scene ready, and if not, what holds it |
| `GetDiagnostics` | document, scene or Twin problems |
| `QueryEntity`, `QueryUsdPrim`, `QueryUsdPrims` | one entity; composed USD facts |
| `ListPorts`, `ReadPorts`, `ReadPortsBatch` | port names, values and contracts |
| `CosimStatus` | co-simulated entities, timing and size. `include_values: false` drops port maps; `include_entities: false` returns only totals |
| `ReadModelicaStepSamples` | exact inputs and outputs of the last accepted solver step |
| `CausalTrace` | what one control edge did |
| `ReadActuatorStatus` | target, measured value, error and tolerance |
| `ListTelemetryChannels`, `QueryTelemetryHistory` | recorded signals |
| `RuntimeDiagnostics`, `LoggedWarnings`, `ReadRecentEvents` | faults and warnings |
| `ReadActiveTwinContract`, `ReadTwinDependencies`, `ListTwin` | the open Twin, the Twins it uses, its files |
| `ListOpenDocuments`, `ListRecentFiles` | documents |
| `ListSpawnCatalog`, `ListBundled`, `ListLibrary`, `FindModel` | catalogues and Modelica classes |
| `DescribeModel`, `CompileStatus`, `RunStatus`, `GetExperimentResult` | Modelica work |
| `EnginePerformance`, `PhysicsPerformance`, `SimulationTimingProfile` | frame, physics and fixed-loop cost; three different clocks |
| `ScheduleInventory`, `RenderInventory`, `SceneCameraAudit` | what each frame is asked to do |
| `NetworkStatus` | role, peers, sessions, control, refused commands |
| `InspectUsdViewport`, `InspectUsdSelection`, `InspectWorkbench` | editor state |
| `ReadExposures` | data published to HTML surfaces; `revision` marks changes |

Nested solver timings overlap; do not add them. Domain queries exist only in hosts
that install their plugin. `ListOpenDocuments`, `ListRecentFiles` and `ListTwin`
work headless too.

### GetReadiness

`ready` is true when nothing holds the simulation (`pending`, `world_hold`,
`preparation`), nothing has faulted, and no **required** presentation item is
pending. Owners report presentation items:

| Kind | Pending while |
|---|---|
| `ui_mount` | a visible HTML surface is not mounted and laid out |
| `first_frame` | meshes, textures, pipelines or the workbench layout are not ready |
| `dataset` | a dataset the scene uses is not installed |

The Rhai policy `readiness.presentation`
(`assets/scripting/policy/readiness.rhai`) says whether an item is `required` or
`optional`. The shipped rule requires everything; a Twin can bind its own.
Optional items appear in `degraded`. A required dataset also holds the scene load.
A headless host has no viewport item.

### GetDiagnostics

Pass exactly one of `doc_id` or `scope`:

- `doc_id` reads one open document; `0` is the active document when a Workspace is
  installed.
- `scope` (`loaded_stages` or `twin`) reads the last `RunLint` report. It starts no
  lint: call `RunLint`, then poll until `complete` is true.

`ok` is true only for a complete report without errors; warnings are allowed. A
failed producer stays visible in its channel. Lines and columns are one-based;
byte offsets are zero-based and half-open.

### Reading ports

- Give exact names. Prefixes and filters do not work. A batch returns at most 128 rows.
- One name can be both an input and an output (`angle` of a driven joint). Without
  `direction` you get the output, and the input only if there is no such output.
- `value` is empty when the owner has no live sample. That is not zero.
- When several owners declare a name, the first in precedence wins; its refusal is
  final. `RunLint` warns about duplicates.

### CausalTrace

Send `target` and, optionally, the `correlation_id` that `SimulateIntentEdge`
returned. The answer shows the authored binding, the selected port owner, the USD
wire (`pending`, `bound` or `failed`), the joint admission, the measured channels,
and who sent the edge. A missing stage is empty or pending, never a false success.
`current_input` is the value now, not a historical write.

### SceneCameraAudit and InspectUsdSelection

- `SceneCameraAudit {"shadow_inputs": true}` adds shadow cascade matrices as raw
  `f32` bits, and fingerprints. Page raw casters with `shadow_caster_offset` and
  `shadow_caster_limit` (at most 64). It is a diagnosis aid: candidates are not draw
  calls, and pages from different `host_frame` values are not one snapshot.
  Gate: `scripts/api/test_shadow_inputs_audit.py`.
- `InspectUsdSelection` gives exact document, preview and prim identity. Check
  `requires_single_target`, `stale_selection_count` and `ambiguous_paths` before
  you edit.

### Editing files

- `OpenTwinSource` and `SaveSourceText` edit a Twin text file that is open in the
  editor. `update = true` reloads the asset through its owner.
- `WriteUsdLayer {path, text}` parses and composes a whole layer at its location,
  then writes it. A syntax error, a missing referenced layer or a missing target
  prim is refused with its line, and the file stays as it was. It is also refused
  when the open document has unsaved edits or is read-only. It does not check
  textures, models or scripts.
- Ordinary USD edits use `ApplyUsdOps`.

## Authoring a typed command

**Every user-facing action is a typed `Command`.** UI, HTTP, MCP, scripts and
agents send the same event; observers in domain code do the work.

```rust
use lunco_core::{Command, on_command, register_commands};

/// Open a file and create a tab for it.
#[Command(default, simulation)]
pub struct OpenFile {
    pub path: String,
}

#[on_command(OpenFile)]
fn on_open_file(trigger: On<OpenFile>, mut commands: Commands) {
    let path = cmd.path.clone();   // the macro binds `cmd`
    /* … */
}

register_commands!(on_open_file, nav::on_set_view_mode);

impl Plugin for MyCommandsPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
    }
}
```

- **Name exactly one owner World**: `simulation` (bodies, USD stage, scripts,
  Modelica, time, sessions) or `window` (panels, cameras, input). Queries state it
  with `ApiQueryProvider::owner()`.
- Add `default` so callers can omit fields. Leave it out when no default makes sense.
- **List every observer in `register_commands!`.** A forgotten one does nothing.
- The `///` comment is the public documentation in the command reference.
- Use typed ids such as `DocumentId`, never a bare `u64`. New id types derive `Reflect`.
- If another crate must send the command, put the struct in a contract crate and
  keep the observer in the handler crate. Do not re-export the payload.

### Results

- Return nothing, `Result<Ack, Reject>` (invalid input or state, 409) or
  `Result<Ack, String>` (it ran and failed, 500).
- `Ack::with_data` returns ids or text. Live simulation values belong on ports.
- An `Entity` field resolves through the global registry. A field marked
  `sync_local` is replaced by a placeholder when the command goes to a peer.

### When NOT to use Command

- Notifications such as `DocumentChanged`: use a plain event.
- High-rate continuous signals: use the
  [ControlStream](01-ontology.md#controlstream).

### Deferred command responses

A command that finishes after dispatch registers with
`DeferredCommandAppExt::register_deferred_command`. Its owner answers the original
request exactly once:

- through `finish_command_result` or an `ApiResponseEvent`, or
- without a dependency on `lunco-api`, by recording the outcome in
  `CommandResults` and triggering `CommandSettled`.

An admission handler that queues work returns
`Result<CommandOutcome, String>` with `Pending`. Do not report success before the
work ran. An admission failure answers at once. Long-running work, such as an
experiment, has its own status query.

A command that delegates to another captures the original context and uses
`executor::trigger_command_with_context`. An active-document save keeps the document
it was admitted for, even when the user changes the tab.

### Adding a query

Implement `ApiQueryProvider` in the crate that owns the data and register it in
`ApiQueryRegistry`. See `crates/lunco-modelica-api/src/lib.rs`. A reflected command
with the same name wins over a query. `ApiVisibility` hides a command from external
callers without removing it.

## Architecture

```
HTTP, browser, MCP ─► lunco-api-transport ─► lunco-api-codec ─► lunco-api-core types
                                                                      │
Rhai cmd()/query() ───────────────────────────────────────────────────┤
                                                                      ▼
                                       lunco-api: executor, discovery, query registry
                                          │ reflected event          │ read-only &World
                                          ▼                          ▼
                                    domain observers            query providers
```

- JSON exists only in the codec. Inside the application, values are typed.
- To add the API to an application, install `lunco_api_transport::LunCoApiPlugin`
  with an `HttpServerConfig { port }`.

### Owner-maintained reflected state

- A type marked `lunco_core::ReflectReadOnly` can be read by reflection but not
  written, inserted or replaced. Use the domain's commands. `ModelicaVariables` is
  one; `ModelicaModel` protects its input and parameter maps the same way.
- An immutable component with editable fields registers `ReflectReplaceOnWrite`:
  `set` edits a clone and inserts the whole component. A failed edit changes nothing.

### Twin source identity at presentation boundaries

- Public results name a source by its stable URI. The private mount token used for
  loading never leaves the asset owner; diagnostics translate or mask it.
- `AssetFile.source_uri` is the public identity; `asset_path` is the private load
  address. Catalogues, program attachments and shader references use `source_uri`.
- `SaveDocument` and `SaveAsDocument` refuse a USD file that references a private mount.
- **Twin scripts do not see the workspace selector.** The bridge binds the script's
  own Twin and removes selector fields from schemas and results.
- Shader documents and their undo state belong to a Twin and end with it; engine
  shaders last as long as the application.

### Testing input

`InjectWindowInput` sends pointer, key and `Focus { focused }` events to the window.
It does not ask the operating system to activate it.
