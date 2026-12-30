---
name: test-via-api
description: >
  Drive a running LunCoSim through its HTTP API and prove a change end to end:
  start a session, load a Twin, scene or model, send commands, press UI controls,
  step the simulation, capture a screenshot and read the errors. Use for "verify
  it in the app", "smoke test this command", "check the fix without me clicking",
  "the API returns 422", or an external controller that steps the simulation. Not
  for reading live values only (inspect-simulation), writing a permanent test
  (author-rhai-tests), checking files without a run (validate-assets), or real
  mouse and keyboard bugs (debug-ui-interactions).
---

# Verify a change through the API

Send a command, read the state it should have changed, look at a screenshot, decide.
Do not ask the user to click. An acknowledgement proves that a command was accepted,
not that its effect happened.

Read [`12-api.md`](../../docs/architecture/12-api.md) for the protocol and
[`commands-reference.md`](../../docs/commands-reference.md) for every command. Launch,
port and session rules are in [`AGENTS.md`](../../AGENTS.md) and
[shared conventions](../README.md#shared-conventions).

## Choose the mode

| Work | Mode |
|---|---|
| Scene, Editor, viewport, UI or motion that the user may watch | A window: `"$LUNCOSIM_BIN" --api <port>`. Keep it open while you iterate |
| Numbers only, no visual claim | `--no-ui` or `luncosim-server` |
| Graphics test or requested offscreen recording | `--offscreen` |

If a visual check cannot open a window, report that. Do not switch to headless
silently.

## Run a check

```bash
PORT=<free-port>
"$LUNCOSIM_BIN" --api $PORT          # in a background task

# Wait for readiness, not for an open socket.
until curl -s http://127.0.0.1:$PORT/api/ready | jq -e \
  '.data.ready == true and .data.world_hold == false and .data.pending_count == 0' \
  >/dev/null; do sleep 1; done

api() { curl -s http://127.0.0.1:$PORT/api/commands -H 'content-type: application/json' \
  -d "{\"type\":\"ExecuteCommand\",\"command\":\"$1\",\"params\":${2:-{\}}}"; }

api OpenTwin '{"path":"/path/to/twin"}'
api LoggedWarnings '{}'
api CaptureScreenshot '{}' > "$SCRATCH/view.png"   # raw PNG in the body; read the image
api Exit '{}'                        # then check that the process and port are gone
```

1. Load what you test (next section) and wait for readiness again.
2. Take a baseline value of the state you expect to change.
3. Send the command. Read its result, then the state.
4. For anything visible, capture and look at the image.
5. Read warnings, errors and Recent Events.
6. Exit. Check exit code zero *and* a clean log: a panic during shutdown can leave the
   exit code unchanged.

`ProductionSession` in `scripts/api/runtime.py` does launch, ownership checks and exit
for scripts.

### When a command is finished

- `{"data":{"accepted":true}}` means accepted only. Commands with a result put it in
  `data`.
- A command whose owner finishes later (`OpenFile`, `SaveDocument`, `CompileModel`)
  answers when it is finished. Do not poll after it.
- `RunExperiment` returns an `experiment_id`; follow it with `RunStatus` and
  `GetExperimentResult`. Never find a run by label or order.
- In Rhai, `cmd` may return a pending id; read `command_result(id)`. HTTP has no such
  endpoint.
- Always send `params`, also when empty. Invalid parameters return HTTP 422, a
  rejected state 409, a failed handler 500.

### Load a scene or model

| Command | Takes |
|---|---|
| `OpenTwin` | A folder with `twin.toml`; loads its default scene if the scene-loading setting allows. A `.usda` file is refused |
| `LoadScene` | `lunco://...` or `twin://<source-identity>/...`. Paths and internal mount addresses are refused, and the current scene stays |
| `OpenFile` | A file path or URI, sent to the domain that owns the type |
| `OpenClass` | A Modelica class name; then `FitCanvas` before a diagram screenshot |

- A scene can be ready although its mission script failed. Check `ScriptStatus` too.
- A scene with a failed program never reports `ready: true`.
- While a scene loads, `/api/ready` lists `pending` entries. A `scene_load` label is
  always the stable `twin://` or `lunco://` address.
- For coupled Modelica also check `CosimStatus.last_coupled_initialization` and real
  outputs. A constructed participant is not an initialized one.
- After a replacement that changes `ActivePhysicsFrame`, require
  `physics_pose_seeded == true` from `QueryPhysicsState` for new dynamic bodies.

Modelica compile, run and plot commands are in
[`run-modelica`](../run-modelica/SKILL.md).

### Reload instead of restarting

| Edit | Do |
|---|---|
| Shader | `ReloadShader`; a bare path means `lunco://`, an empty path all loaded shaders. Compiler errors are in the log |
| Rhai on a host | `RunScenario`, or `RunScenarioAsset` for a lesson |
| HTML, CSS, manifest | Save the file ([`runtime-ui`](../runtime-ui/SKILL.md)) |
| Scene USD | `RestartScene`. Reloading one object or reference is not possible |
| Live value or authored opinion | `SetPorts`; `ApplyUsdOp` |
| Rust | Build, `Exit`, start again |

`ResetSceneRuntime` clears simulation state and keeps the Twin and source.
`RestartScene` reloads the source and keeps editable documents. If a test needs a
Twin's tool library, reload the library first and call it once: `ListToolLibraries`
does not prove that the engine rebuilt its modules.

### Read the logged warnings and errors

`LoggedWarnings {after}` returns `cursor`, `warnings`, `errors`, `dropped` and
`entries[]`. Pass `cursor` back as `after` to read later lines only. It keeps the newest
512, so a clean check also needs `dropped == 0`. Lines that the log filter hides are not
recorded.

`ReadRecentEvents {source, after}` returns what the status bar shows. Omit `source` for
all. The window World answers it, so a Twin script uses
`request_query("ReadRecentEvents", params)` and `query_answer(id)`; plain `query()`
rejects.

### Drive runtime UI by element id or label

Never press runtime UI by pixel position.

- `InspectRuntimeUiNodes { surface }` lists nodes with role, label, text, `rect`,
  `visible`, `enabled` and `focused`. Its `issues` name `clipped-text`, `clipped`,
  `overlap` and `outside-window`.
- `PressRuntimeUiNode { id | label, surface? }` and
  `TypeRuntimeUiNode { id | label, text }` queue native input events, one per frame.
  Assert the effect, not the acknowledgement. Do not focus another panel or tab before
  the effect shows: a covered panel never sees the click.
- `RevealRuntimeUiRow { surface, source, key }` scrolls a row into view. Long lists build
  only rows near the view, so reveal a row before you press it or call it missing.
- Refusals start with `not-found`, `ambiguous`, `hidden`, `disabled` or `unreachable`.
- `SetWindowSize { width, height }` sets the size for a layout sweep. A tiling
  compositor keeps its own size, so read `window` back. See
  [display handling](../debug-ui-interactions/SKILL.md#display-handling).

`assets/scenarios/tests/runtime_ui_probe.rhai` is the example, with a sweep of four
sizes.

## Control the simulation in lock step

An external controller holds the simulation, writes inputs, steps and reads:

```bash
api StepSimulation '{"hold":true}'
api SetPorts '{"target":<id>,"writes":[["angle",0.5]]}'
api StepSimulation '{"steps":1}'    # answers after the cycle: cycles, sim_tick, fixed_elapsed_s
api ReadPorts '{"api_id":<id>,"port_names":["angle"]}'
```

`StepSimulation` answers after its cycles, so no sleep is needed. `steps: 0`, and steps
without a hold, reject. Releasing the hold rejects an open request. One cycle is one tick
of the scene rate, `physxScene:timeStepsPerSecond`. The contract is in
[unified time](../../docs/architecture/19-unified-time-and-clock.md); the gates are
`lockstep_control` and `simulation_rate`. How holds and priorities work is in
[`inspect-simulation`](../inspect-simulation/SKILL.md#write-an-input-and-watch-the-effect).

## Run authored tests

```bash
./scripts/run_scene_tests.sh --no-build --exact <scene>      # one scene
./scripts/run_scene_tests.sh --no-build <substring>          # a group; -j 1 for serial
./scripts/api/run_rhai_test.sh <port> <test.rhai> [probe-prim]   # once, in a live session
./scripts/api/run_scenario.sh <target-api-id> <scenario.rhai> [port] [params-json]  # stays attached
```

Do not rebuild for a script or asset change. Parsing or `--validate` is not a runtime
verdict. To validate files or a Twin, use
[`validate-assets`](../validate-assets/SKILL.md). To write the test, use
[`author-rhai-tests`](../author-rhai-tests/SKILL.md).

## Verify a rover

1. After a full reload check the composed transform: every rotation op is in
   `xformOpOrder`, and heading comes from one layer.
2. Require measured movement, not a compile result or two values at rest.
3. Prove in order: raycast drive (`DRIVETRAIN PARITY: PASS`), then the Modelica drive law
   (`MODELICA DRIVE LAW: PASS`), then power, thermal and autonomy. A rover that still uses
   the built-in kernel looks fine in a parked screenshot.
4. A panel mesh is not power: require positive `solar_power` and panel `power_out`, a
   valid incidence, and battery current or a changing `soc`.
5. For a tracker compare target direction in the mount frame, setpoint, measured joint
   angle and rendered boresight. A controller's `locked` can agree with a wrong axis.

## Diagnose

| Symptom | Do |
|---|---|
| "Command 'X' not found or not API-accessible" | Check the name with `{"type":"DiscoverSchema"}`; the observer is missing from `register_commands!` |
| 422 or nothing happens | Check the envelope, `params` and field names |
| Never ready | Read `/api/ready` `pending` and `GetReadiness.fault` |
| Empty diagram after drill-in | `InspectActiveDoc` and the projection diagnostic; the class and its dependencies must be in the session |
| "Projection deadline exceeded" | Source-root admission and engine query time, not the diagram |
| Rebuilt binary has no effect | An old session still owns the port |
| Arguments rejected with exit code 2 | A path is not Unicode; pass a file URI |

A terminal runtime fault shows in `GetReadiness.fault` even when
`RuntimeDiagnostics.errors` is zero. `GetReadiness.presentation_fault` never stops the
simulation, but fails recordings. Waiting longer cannot clear a terminal fault.

## Add a missing command

If the API cannot show what you need, add a query or command to the owning crate instead
of a temporary binary:

```rust
use lunco_core::{Command, on_command, register_commands};

#[Command(default, simulation)]   // owner is required: `simulation` or `window`
pub struct MyCommand { pub foo: String }

#[on_command(MyCommand)]
fn on_my_command(_t: On<MyCommand>, mut commands: Commands) { /* use cmd.foo */ }

register_commands!(on_my_command);
```

Put a payload that several crates send in the contract crate of its domain, such as
`lunco-modelica-ui-core` or `lunco-scene-command-contracts`. Return `Result<Ack, Reject>`
when the caller needs a result. The full pattern is in
[Authoring a typed command](../../docs/architecture/12-api.md#authoring-a-typed-command).

## References

- [Twin, scene and document gates](references/lifecycle-gates.md): read when you change
  opening, replacing, reloading or closing a Twin, scene or document.
- [Input, intents and paths](references/input-and-paths.md): read when you inject input,
  send semantic intents, or handle unusual file names.
- [Fault, physics and projection gates](references/fault-and-physics-gates.md): read when
  you change runtime faults, solver settings, vehicle projection or lighting response.
- [Authoring and editor gates](references/authoring-gates.md): read when you change USD
  edits, previews, model authoring, programs or tutorials.
