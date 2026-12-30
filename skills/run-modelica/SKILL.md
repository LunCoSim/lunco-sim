---
name: run-modelica
description: >
  Run Modelica models in LunCoSim or the lunica workbench over the HTTP API:
  open and compile a `.mo` file, run it live or as a fast batch, sweep
  parameters, read trajectories, change inputs, plot and compare runs, or find
  out why a model will not compile, start or step. Use for "run this model",
  "sweep this parameter", "RunExperiment", "GetExperimentResult", "why is it
  stuck in Compiling", or "which library is missing". To write a large plant
  model, use author-modelica-system; to wire a model into a vehicle or scene,
  compose-multidomain-twin.
---

# Run Modelica models and experiments

Every action is a `POST /api/commands` request. Use curl: it works in every build
and shows the exact reply. `mcp__lunco__*` tools mirror the API; the batch verbs
(`RunExperiment`, `ListRuns`, `GetExperimentResult`) have no dedicated tool, so
call them through `mcp__lunco__execute_command`.

Read when you need more:

| Need | Read |
|---|---|
| Plots, historical cursor, clean diagrams, screenshots for a human | [Plots and presentation](references/plots-and-presentation.md) |
| A model on a USD prim: ports, initialization, rate, reset, parameter edits | [Scene participants](references/scene-participants.md) |
| A compile, library, class-name or cache problem | [Compilation and sources](references/compilation-and-sources.md) |
| Which gate proves a change | [Verification gates](references/verification-gates.md) |
| Engine contract | [Modelica domain](../../docs/architecture/20-domain-modelica.md), [Rumoca runtime contracts](../../docs/architecture/29-rumoca-runtime-contracts.md), [experiments](../../docs/architecture/25-experiments.md) |

Before you create a `.mo` file, look for an existing class in `assets/models/`, the
Twin, and the closest USD network. A model that compiles alone proves neither its
wiring nor its physics.

## 1. Start an app with the API

The API exists only with `--api <port>`. Default port: 4101. Use your own free port.

| App | Launch | Use for |
|---|---|---|
| `lunica` | `lunica --api 4101` | Pure Modelica work |
| `luncosim` | `"$LUNCOSIM_BIN" --api 4101` | A scene with Modelica in it |
| `luncosim --no-ui` | `"$LUNCOSIM_BIN" --no-ui --api 4101` | Compile, run and sweep without a window |

```bash
API=http://127.0.0.1:4101/api/commands
post(){ curl -s -X POST $API -H "Content-Type: application/json" -d "$1"; }
until post '{"type":"ExecuteCommand","command":"Ping","params":{}}' >/dev/null; do sleep 1; done
# ... work ...
post '{"type":"ExecuteCommand","command":"Exit","params":{}}'
```

In `luncosim` the plot and diagram panels paint only in their perspective.
Commands and results do not need it:

```bash
post '{"type":"ExecuteCommand","command":"ActivatePerspective","params":{"id":"modelica_analyze"}}'
# back to the scene: "sandbox_view"; builder: "rover_build"; repair: ResetWorkspaceLayout
```

One-shot run without the API, with CSV output:

```bash
cargo run -p lunco-modelica-execution --bin modelica_run -- \
  assets/models/AnnotatedRocketStage.mo AnnotatedRocketStage.RocketStage \
  --duration 30 --dt 0.001 --input valve_opening=70 \
  --record altitude,velocity --output <file>.csv
```

It sets inputs, not parameters, and does not see Twin packages or a scene.

## 2. The request and its reply

```json
{"type":"ExecuteCommand","command":"<Name>","params":{}}
```

Always send `params`; without it the request can do nothing silently.

- A **command** answers `{"data":{...}}`. Bad parameters give HTTP 422. A reply can
  be deferred, and an acknowledgement is not always completion:
  `RunExperiment` returns `experiment_id` when the run is registered, while
  `CompileModel` answers when the session is installed or has failed.
- A **query** answers its payload directly.
- `doc_id: 0` means the active document. Use the real id in scripts.
- In Rhai, resolve a pending command with `command_result(id)`.

## 3. Live or batch

| | Live | Batch |
|---|---|---|
| Command | `RunActiveModel` | `RunExperiment` |
| Pace | Simulation clock, no end | As fast as possible, `t_start` to `t_end` |
| Use for | Inspection, physics in the loop | Sweeps, regression, what-if |
| Read | `SnapshotVariables`, `ReadPorts` | `GetExperimentResult` |
| Inputs | `SetModelInput` | `overrides` and `inputs` in the request |

They are different objects: `SnapshotVariables` never reads a stored run.

## 4. Run a model live

```bash
# 1. Open: bundled://Name.mo, a qualified library class, /abs/path.mo or mem://Untitled
post '{"type":"ExecuteCommand","command":"Open","params":{"uri":"bundled://SpringMass.mo"}}'
# 2. Poll until ast_parsed is true, then read findings until complete is true
post '{"type":"ExecuteCommand","command":"CompileStatus","params":{"doc_id":0}}'
post '{"type":"ExecuteCommand","command":"GetDiagnostics","params":{"doc_id":0}}'
# 3. Choose the class, then compile and play
post '{"type":"ExecuteCommand","command":"ListCompileCandidates","params":{"doc_id":0}}'
post '{"type":"ExecuteCommand","command":"RunActiveModel","params":{"doc_id":0,"class":"SpringMass"}}'
# 4. Read values and change an input (admitted for the next fixed tick)
post '{"type":"ExecuteCommand","command":"SnapshotVariables","params":{"doc_id":0,"names":["x","v"]}}'
post '{"type":"ExecuteCommand","command":"SetModelInput","params":{"doc_id":0,"name":"F","value":10.0,"producer_id":4101}}'
# 5. Control
post '{"type":"ExecuteCommand","command":"PauseActiveModel","params":{"doc_id":0}}'
post '{"type":"ExecuteCommand","command":"RestartActiveModel","params":{"doc_id":0}}'
```

- For a scene participant pass its `target_gid` from `ListEntities` and leave
  `doc_id` at 0. Never pass both. Keep `producer_id` nonzero and stable.
- `RunActiveModel` recompiles only when the source context is stale.
  `CompileModel` compiles and stays paused. `ResumeActiveModel` only unpauses.
- Await the terminal outcome of Compile, Run, Pause, Resume, Reset and Restart.
  Pause and Resume also update the intent of a compile in progress. A step already
  sent still finishes, so wait before you assert frozen values.
- Reset and Restart of a scene participant are rejected: it runs on the scene
  clock. Restart the scene. Compile and Run from its view may only re-apply the
  running class.
- A strict compile failure is terminal. Read `GetDiagnostics`, fix the equations,
  then run again. A runtime fault shows in Recent Events and `GetReadiness`.

## 5. Run an experiment

```bash
post '{"type":"ExecuteCommand","command":"RunExperiment","params":{
  "doc_id":<id>, "class":"AnnotatedRocketStage.RocketStage",
  "overrides":[{"name":"dry_mass","value":"1200"}],
  "inputs":[{"name":"valve_opening","value":"100"}],
  "t_start":0, "t_end":30, "n_intervals":300,
  "solver":"rk45", "tolerance":1e-6, "label":"dry_mass=1200"}}'
post '{"type":"ExecuteCommand","command":"RunStatus","params":{"experiment_id":"<id>"}}'
post '{"type":"ExecuteCommand","command":"GetExperimentResult","params":{
  "experiment_id":"<id>", "variables":["altitude","velocity"], "max_points":500}}'
```

Keep the returned `experiment_id`. Poll `RunStatus` until `done`, `failed` or
`cancelled`, and read the trajectory only after `done`. Never identify a run by its
label or by being newest.

- `overrides` are top-level parameters, `inputs` are runtime inputs. Values are
  numbers or Booleans **written as strings**. Other text fails the run; an empty
  value is skipped.
- `n_intervals` gives `n + 1` samples and wins over `dt`. Omitted bounds come from
  the model's `experiment(...)` annotation, then the backend default.
- Bounds must be finite and increasing; `dt`, `tolerance` and `h0` positive; the
  grid at most 200,000 intervals. A rejected request creates no run. Check
  annotation bounds with `QueryExperimentBounds`.
- `solver` is an id from `ListSolvers`; an unknown id fails.

  | Id | Same bits on every computer | Notes |
  |---|---|---|
  | `bdf` | No | Stiff models; batch only. A batch without `solver` takes this one |
  | `rk45` | Yes | Default for live models |
  | `fixed-rk4` | Yes | Fixed step, for client-predicted bodies |

  Compare `bdf` results with a tolerance. Name `rk45` or `fixed-rk4` when results
  must match exactly.
- Without `class`, `RunExperiment` runs the only runnable class and rejects a
  document that has several.
- `RunModelicaSolve` is the strict form: explicit `doc_id`, `class`,
  `source_generation`, bounds, `dt` and `label`, with numeric `inputs` and
  `parameters` maps. It also applies structural (`Evaluate = true`) parameters.
- `FastRunActiveModel` is a window button: it reads the class picker and run setup.
  Scripts use `RunExperiment`.
- Rhai: `modelica_editor::experiment_ticket` and `poll_experiment_ticket` give a
  non-blocking ticket bound to the document and source generation. Keep the ticket
  across ticks.

A run keeps the source, definition and units it was admitted with. To change one,
start a new run. The history holds 20 runs per Twin, and closing a Twin cancels its
unfinished runs. A failed or cancelled run publishes no trajectory. Default result
limits are 8,000,000 values and 256 MiB (`experiments.result_limits`).

```bash
post '{"type":"ExecuteCommand","command":"ListRuns","params":{}}'                     # newest first, optional doc_id
post '{"type":"ExecuteCommand","command":"CancelExperiment","params":{"all":true}}'   # or experiment_id
post '{"type":"ExecuteCommand","command":"DeleteExperiment","params":{"all":true}}'   # finished runs only
post '{"type":"ExecuteCommand","command":"RenameExperiment","params":{"experiment_id":"<id>","name":"baseline"}}'
```

### Worked example: a parameter sweep

The question: how far does the mass of `SpringMass.mo` swing past its rest
position, for four values of the damping `d`? Send every run first, keep each id,
then collect by id. The scheduler runs several at once and queues the rest.

Start your own session (`"$LUNCOSIM_BIN" --no-ui --api 4101`), then from the
repository root:

```bash
PYTHONPATH=scripts/api python3 - <<'PY'
import csv, sys, time
from pathlib import Path
from runtime import request_json

PORT = 4101
VALUES = [0.1, 0.5, 1.0, 2.0]

def api(command, **params):
    reply = request_json(PORT, {"type": "ExecuteCommand", "command": command, "params": params})
    if reply.get("error"):
        raise SystemExit(f"{command}: {reply['error']}")
    return reply["data"]

def wait(what, ready, seconds=120):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = ready()
        if value:
            return value
        time.sleep(0.2)
    raise SystemExit(f"{what}: no answer in {seconds} s")

doc = api("OpenFile", path=str(Path("assets/models/SpringMass.mo").resolve()))["doc_id"]
wait("parse", lambda: api("CompileStatus", doc_id=doc)["ast_parsed"])

# "class" is a Python keyword, so it goes in through a dictionary.
runs = {d: api("RunExperiment", doc_id=doc, t_end=5, n_intervals=500, label=f"d={d}",
               overrides=[{"name": "d", "value": str(d)}],
               **{"class": "SpringMass"})["experiment_id"]
        for d in VALUES}

def finished(run):
    status = api("RunStatus", experiment_id=run)
    return status if status["state"] in ("done", "failed", "cancelled") else None

table = csv.writer(sys.stdout)
table.writerow(["d", "state", "x_end", "x_min"])
for d, run in runs.items():
    status = wait(f"d={d}", lambda: finished(run))
    if status["state"] != "done":
        table.writerow([d, status["state"], status.get("error", ""), ""])
        continue
    x = api("GetExperimentResult", experiment_id=run, variables=["x"])["series"]["x"]
    table.writerow([d, "done", x[-1], min(x)])
PY
```

Check the table: every row is `done`, and `x_min` comes closer to zero as `d`
grows. Equal rows mean that the override did not reach the model.

For two parameters, put both in `overrides` and loop over the pairs. Use one
session, which keeps the loaded libraries, and read each result before the
20-run history drops it. A sweep of a whole scene is not a `RunExperiment`: use
`run_batch` of `scripts/api/batch.py`, described in
[experiments](../../docs/architecture/25-experiments.md#headless-scenario-batches-from-python).

## 6. Compare runs in a plot

One plot draws every visible run for every picked variable. New runs appear as they
finish.

```bash
post '{"type":"ExecuteCommand","command":"NewPlotPanel","params":{"title":"Damping sweep","signals":["x"],"source":0}}'
post '{"type":"ExecuteCommand","command":"AddSignalToPlot","params":{"plot":0,"signal":"v"}}'
curl -s -X POST $API -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"CaptureScreenshot","params":{}}' -o <file>.png
```

For analysis and assertions read `GetExperimentResult`; never read numbers from a
picture. `CaptureScreenshot` needs a window.

## 7. Command and query catalog

Full parameters: [`commands-reference.md`](../../docs/commands-reference.md) and the
live `DiscoverSchema`.

| Name | Parameters | Result |
|---|---|---|
| `ListBundled` | none | `bundled://` examples |
| `FindModel` | `query`, `limit?` | URIs from examples, Twin, libraries, open documents |
| `Open` / `OpenFile` | `uri` / `path` | Opens a tab / a file, with `doc_id` |
| `OpenModelicaSource` | `source`, `class?` | Opens an asset at one exact class |
| `CreateNewScratchModel` | `source?`, `name?` | `doc_id` |
| `ListOpenDocuments` | none | Id, title, kind, origin, dirty, active |
| `DescribeModel` | `doc_id`, `class?` | Components, connections, inputs, parameters, outputs before compile |
| `CompileStatus` | `doc_id` | `state`, `ast_parsed`, `stale`, `candidates` |
| `GetDiagnostics` | `doc_id` or `scope` (`loaded_stages`, `twin`) | Findings; poll `complete` |
| `ListCompileCandidates` | `doc_id` | Runnable classes |
| `CompileModel` | `doc_id`, `class?`, `force?`, `resume_after_compile?` | Terminal result |
| `RunActiveModel` | `doc_id`, `class?` | Compile if stale, then play |
| `PauseActiveModel`, `ResumeActiveModel`, `ResetActiveModel`, `RestartActiveModel` | `doc_id` | Terminal result |
| `SetModelInput` | `doc_id` or `target_gid`, `name`, `value`, `producer_id` | Next fixed tick |
| `SetModelicaParameter` | `entity`, `key`, `value` | Checked edit and new session |
| `SnapshotVariables` | `doc_id`, `names?` | Live time, parameters, inputs, variables, metadata |
| `RunExperiment`, `RunModelicaSolve` | see section 5 | `experiment_id` |
| `RunStatus`, `GetExperimentResult`, `ListRuns` | see section 5 | Run state, `times` and `series` |
| `ListSolvers`, `QueryExperimentBounds` | see `DiscoverSchema` | Solver ids, model bounds |

`metadata` in `SnapshotVariables` and `GetExperimentResult` carries compiled units,
descriptions and bounds. A name such as `p.v` alone implies no unit.

## Which library packages load

The runtime loads a library package for a model when the model, or a class in its
file, names the package in an `import`, an `extends`, a component type or a dotted
function call, such as `LunCo.Atmosphere.standardAtmosphere1976(h)`. Two limits:

- A constant read by its full name does not select its library. Import it.
- A two-segment call, such as `Medium.density(...)`, is read as a relative name and
  selects no library when another file could declare that name: the file has a
  `within` clause, or the class or one around it has an `extends` or an
  `import A.*`. Write three or more segments, or import the function. A call into
  the file's own top-level package counts at any length.

A `within` clause sets the namespace; it does not request a library.

## Omitted library inputs

An omitted input keeps its library default, also for nested components in a
generated network. An authored value wins. Do not copy defaults into a Twin, and
check the value after physics advances, not only after compile.

- A **live** participant initializes from connected samples. One that stays
  `Compiling` without a compiler error usually waits for an input: read
  `CosimStatus.pending_initial_inputs` and `initial_input_sources`. Do not seed a
  value to release it.
- A **batch** needs a declaration default (`input Real u = 1`) or a value in
  `inputs`.

Coupled initialization and its gates are in
[Scene participants](references/scene-participants.md#initialization).

## Gotchas

- **Run before the parse** gives `no compilable top-level class`. Wait for
  `ast_parsed`.
- **Several classes in the file**: pass `class`. A file with only packages,
  records, connectors or functions has nothing to run.
- **A component compiled alone** can miss inputs that its USD network supplies.
  Validate it in its scene. Close acausal parts in a network: an open current,
  torque or heat source need not initialize.
- **Blank plot in `luncosim`**: activate `modelica_analyze`.
- **Two files with the same qualified class**: open the library class by qualified
  name, not by file path.
- **Write powers in Rhai as `pow(x, y)`**; `**` is deprecated. Modelica keeps `^`.
- **Direction to joint controllers**: write down the world direction, inverse mount
  frame, joint axes and order, and the mesh boresight before you change equations.
  A zero error inside the model proves nothing; compare measured joint angles and
  the picture after a scene reload.
- **Do not restart to "start clean".** Add the state you need through the API.
- **A dead worker stays dead.** After a live-worker startup or transport failure, a
  scene reload does not restart it; restart your own app.
