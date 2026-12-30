# 25 — Experiments

> Status: Active · Audience: contributors working on batch runs, parameter sweeps, or how a run picks its class and bounds

An experiment is one batch run of a model with its own parameters, bounds and
trajectory. `lunco-experiments` holds the backend-agnostic types and registry;
`lunco-modelica-runner` runs them on Rumoca. Live co-simulation is separate: it
uses persistent participant sessions ([22](22-domain-cosim.md)).

| Crate | Owns |
|---|---|
| `lunco-experiments` | `Experiment`, `RunResult`, `RunBounds`, `ExperimentRegistry`, `ExperimentOrigins`, the `ExperimentRunner` trait, solver registry, settings, artifact envelope. No Modelica or Rumoca dependency |
| `lunco-experiments-ui` | Shared view state: `ExperimentVisibility`, `PlotPanelStates`, `ActivePlot`, trajectory cache |
| `lunco-modelica-runner` | `ModelicaRunner`: bounded scheduling, compile admission, typed run values, run-bound resolution |
| `lunco-modelica-core::sim_target` | Pure rules for class and bounds |
| `lunco-modelica-worker`, `lunco-modelica-execution` | Worker engine; native launch and browser transport |
| `lunco-modelica-ui`, `lunco-viz` | Panels and the shared plot renderer |

## Headless scenario batches from Python

For a complete scene with a Rhai scenario, use
[`scripts.api.batch`](../../scripts/api/batch.py). Each trial starts a fresh
headless simulator through `ProductionSession` with its own configuration and
log. This follows the [separate-world process model](63-simulation-thread-ownership.md#7-several-worlds-networking-sil-and-hil).
For a Modelica parameter sweep on a shared compilation, use the experiment
runner described below.

From the checkout root, set `LUNCOSIM_BIN` to an absolute production binary
path and save this example as a Python file at the root. Use two free API
ports and a new output directory. Parallel runs use Python's spawn start
method, so keep the main guard. CSV uses the standard library. Install
`pyarrow` in your Python environment for Parquet and the integration check.

```python
from pathlib import Path
from scripts.api.batch import run_batch, write_results

if __name__ == "__main__":
    output = Path("target/force-sweep")
    rows = run_batch(
        Path("assets/scenes/tests/simulation_core_contracts.usda"),
        "lunco://scenarios/tests/batch_force.rhai", "/World/ForceBody",
        count=8, seed=41, ports=[45642, 45643], directory=output,
        parameters=lambda i, rng: {"steps": 12 + i, "force_n": rng.uniform(1, 4)},
    )
    write_results(rows, output / "runs.csv")
    write_results(rows, output / "runs.parquet")
```

The example varies both the duration and force on an existing 1 kg body.
The [observer](../../assets/scenarios/tests/batch_force.rhai) checks the
velocity change against the applied impulse over a fixed number of ticks.

- Pass a local USD scene file, a root-qualified `lunco://` or `twin://`
  scenario URI and a host prim path with no script already attached.
  `RunScenarioAsset` delivers the sampled parameters and the reserved
  integer `ctx.seed` to the scenario.
- The caller computes all inputs in index order. Each trial has its own
  `random.Random` initialized with that trial's seed. Use it for every
  dispersion. Changing the worker count preserves the input sequence.
  Replay assumes the same Python version, binary, assets and deterministic
  starting state. The seed controls sampling, without resetting engine RNGs.
- Capture the outcome at a scenario-owned completion point and set
  `this.batch_result` once to a nonempty map. The client reads it via
  `ScriptInspect`. Use flat, named scalars with the same keys and types in
  every row. Supported values are finite floats, signed 64-bit integers,
  booleans and strings. Rows retain `trial`, `seed`, `param.*` and `result.*`
  in trial order. Writers require a new destination file.
- One free port permits one concurrent trial. A failed group closes its
  sessions and prevents later launches. Inspect `<directory>/<trial>/runtime.log`.
  The default result timeout is 120 seconds after admission. Startup and
  HTTP requests use the shared [runtime limits](../../scripts/api/runtime.py).

Run the multi-process check with
`python3 -m scripts.api.test_batch --ports 45642 45643 --output target/batch-check`.

## Which class and which bounds

`sim_target` answers both questions for every surface (Fast Run, the setup
panel, `RunExperiment`, `QueryExperimentBounds`). Call it; do not match class
names or fold bounds at a call site, because copies of these rules drift apart
and run the wrong class.

**Class.** An explicit request goes through `resolve_requested_class`: an exact
qualified or document-relative name, or a bare name that is unique in the
document. Unknown and ambiguous names are errors that carry the matches. Without
a request, the drilled-in class wins; otherwise the candidates of
`ModelicaIndex::simulation_candidates`, best tier first:

| Tier | Class |
|---|---|
| 0 | has an `experiment(...)` annotation |
| 1 | top level: not used as a component elsewhere in the document |
| 2 | used as a component |

Connectors, records, types, functions, packages and `partial` classes are never
candidates. `simulation_preferred_count() == 1` skips the picker; more than one
opens it, or rejects an API request.

**Bounds** belong to the resolved class. `resolve_bounds` takes the draft, then
the current AST's `experiment(...)` annotation (usable only with a `StopTime`),
then `DEFAULT_STOP_TIME` (1 s). `QueryExperimentBounds` reports which one applied:
`draft_override`, `annotation` or `fallback_1s`.

### Bounds admission

`sim_target::validate_run_bounds` checks the output grid before registration,
scheduling and solver allocation, and again at the native/wasm execution boundary.

- The horizon is finite and strictly increasing. Explicit `dt`, `tolerance` and
  `h0` are finite and positive.
- Interval counts are 1 to `SAMPLE_CAP` (200,000 intervals, 200,001 points), and
  an interval must advance time at both endpoints.
- `Interval=0` means omitted. An explicit `Interval` wins over
  `NumberOfIntervals`, whose value is then ignored. With neither, the grid has
  500 intervals.
- Invalid or over-limit values return the owner's diagnostic. The runner never
  substitutes or enlarges an explicit interval. `RunExperiment` then inserts no
  experiment, and a direct runner caller gets a terminal `Failed`.

### Which solver

| Solver | Use |
|---|---|
| `bdf` | default for stiff systems. **Not deterministic**: results can differ between computers, so do not compare them exactly |
| `rk45` | non-stiff systems; the same bits on every computer |

The tolerance is `1e-6` by default. The output interval is independent of the
solver's steps. Read the compiler or solver report before you change the
tolerance: the same failure time in two runs does not prove a defect in either.

## Data and results

- `RunBounds`: `t_start`, `t_end`, `dt`, `n_intervals` (wins over `dt`),
  `tolerance`, `solver` (a registered `SolverId`; refused when it cannot serve
  the model), `h0`.
- `ParamValue`: `Real`, `Int`, `Bool`, `String`, `Enum`, `RealArray`.
  Overrides and inputs are separate `BTreeMap`s, ordered for stable display and
  reproducible hashes.
- `RunStatus`: `Pending`, `Queued`, `Running`, `Done`, `Failed`, `Cancelled`.
- `RunResult`: times, one series per dotted Modelica path, and `RunMeta` with the
  backend's units and descriptions. Readers share one immutable
  `Arc<RunResult>`. Graphs and `GetExperimentResult` read the retained units, so a
  later edit of the source never relabels an old run.

`set_complete_result` admits only a complete trajectory: finite nondecreasing
times (equal event times are valid), matching lengths, finite values, and a value
count within the budget. A failed run publishes its diagnostic without a
trajectory. Pre- and post-event samples at one time are both kept; only a plot
may decimate its own view.

The `experiments` settings section holds `max_parallel` and `result_limits`:
8,000,000 scalar values and 256 MiB of artifact bytes by default. Zero limits and
dimension overflow are errors. A run captures its limits at admission, so a later
settings change does not alter it.

### Registry and origin

`ExperimentRegistry` keeps at most 20 terminal runs per presentation group and
evicts the oldest terminal row; unfinished rows stay. Removal publishes
`ExperimentRemoved`, which retires origin records and plot selections together.

`ExperimentOrigins` records who owns each run: a `PinnedDocumentRuntimeOwner`, or
the exact replicated connection and scene lifetime. Every progress and result
message carries that origin, and consumers check it before they change the
registry, plots or playback. A conflicting origin or definition is rejected before
mutation. An identical `Create` changes nothing. Bounds, overrides, inputs and
class may change only while a row is `Pending` without a result; name and colour
may change at any time. Closing the owner ends unfinished work, and a retained row
never regains runtime ownership.

### Experiments panel

The panel (`modelica_experiments`, `panels/experiment_setup.rs`) is a
[property panel](runtime-authored-ui.md#property-panels) with these sections:

- **Setup of the next run**: the model to run, the Run button, start and end time,
  recorded samples and solver. It edits the model's draft, which Fast Run uses.
- **Inputs**: values for the model's top-level inputs; an empty one keeps the default.
- **Parameter overrides**: every parameter with the value the next run uses. A
  parameter whose type cannot be overridden gives the reason.
- **Runs**: the interactive run and every recorded one. The checkbox shows the run
  in the plot used last, and its colour belongs to the run id. An open run shows its
  name, time, overrides and samples, with Run again, Copy to setup, Export CSV and
  Delete, or Cancel while it is queued or running.

Copying or repeating a run requires its source document and runtime owner to remain
in the active scope; its overrides and bounds apply only to that document's draft.

### Graphs panel

A Graphs tab draws the live signals of its plot and the finished runs in one
chart. Every variable ticked in Model State is drawn once for each run that is
shown in the plot; the legend says `<run name> · <variable>`. Colour tells the
variables apart and a dashed line the runs, or colour the runs when the plot's
options say "Colour by run". A press in the plot sets the plot's time cursor.

The tab is a plot sheet of `lunco-viz`, which draws charts of the runtime UI
and knows nothing of Modelica. `lunco-modelica-ui/src/ui/panels/graphs.rs` adds
the runs to the plot as a `PlotOverlay`, answers the charts' requests for their
samples, and adds the runs and the ticked variables to the plot's options
window. Another experiment or co-simulation backend adds its curves the same
way.

The shared selection state and the cache of the runs' samples live in
`lunco-experiments-ui`. They are separate from the Modelica panels: Model
State, Graphs and canvas snapshots use the same state without making the
reusable package depend on document resolution or Modelica setup. The host
resolves its current document to a `TwinId` and calls the cache producer; the
package never guesses that scope. The cache is rebuilt only when the Twin's
runs change, and a chart asks it for the span it shows.

## Durable completed history

The optional artifact adapter in `lunco-luncosim-services` admits work from
`RunCompleted`, `TwinAdded`, and the actual materialized remote Twin manifest.
A Twin without a results directory has an empty history; one that cannot be read
is logged as a warning.
Each operation captures its exact runtime owner, canonical storage root, result
limits, immutable definition and trajectory. Application runs have no Twin
artifact destination. Closing that owner retires its queued work and callbacks;
late outcomes cannot populate a replacement Twin. A durable write announces a
new manifest only after Storage reports success.

`lunco-experiments` owns the version 2 JSON envelope, decoded scalar validation,
and bounded serializer. Neither raw Workspace Twin IDs nor filesystem roots are
persisted. A compiler-owned CID describes the actual successful strict target
and participating source contributions before user overlays are cleared.
Host paths and mount IDs do not contribute. Parsed library records retain their
exact source text, so participating library bytes contribute to the CID. Unused
libraries do not affect it.

Native codec and Storage work run through bounded background admission. Browser
JSON encoding and decoding run in the existing execution Web Worker. A bounded,
once-consumed lease retains the already received transferable completion buffer;
the UI sends only its small typed header back for encoding. The worker checks
the exact run, source CID, byte budget and scalar budget. Existing typed worker
transport still copies and decodes numerical buffers when receiving a result;
this adapter does not remove that transport cost.
The runner's exact runtime and removed-run retirement also drops these leases
in standalone Modelica hosts that do not compose the artifact writer.

Storage lists at most the registry's 20 retained lexical entries and reads each
candidate under the captured byte cap. Malformed or missing optional history
warns without failing authored loading or a valid run. Rehydration uses the same
bounded registry, an explicit archived runtime origin, and `restored_history`
metadata; it emits no live completion or playback. Same-UUID definition, owner
or compiled-source conflicts reject. Archived history is queryable without
pretending it came from the currently edited document. A remote Application
manifest without an actual admitted Twin mount has no history storage owner.
An existing replicated row must already be terminal before its artifact can
attach. Replaying a historical Create as Pending does not prove execution;
without an admitted terminal status that row remains unavailable as history.
Private runtime-state persistence retains its independent load/save policy.
Native background operations reuse the shared asset root-confinement check for
the directory and file; existing symlinks cannot route optional reads or writes
outside the admitted root. This is a confinement check at preparation, not a
race-free guarantee against concurrent hostile filesystem replacement.

Desktop and server builds enable the same artifact service. Production gate:
`modelica_artifact_history.rhai`, run in two fresh sessions with active Twins.
The first creates a Twin (`CreateTwin`) and seeds a run. Check that its UUID
artifact is on disk before the restart. The second opens it (`OpenTwin`) beside
a corrupt optional neighbour, runs the same class name from changed source, and
compares CIDs and values.

## Parallel execution

**Compile once, run many.** Batch and live compilation share one Rumoca actor,
the admitted source roots and the bounded artifact cache. `admit_compile_roots`
queues the strict AST dependencies before a run is registered. The runner then
applies overrides and inputs through Rumoca simulation options
(`apply_run_values`), without changing the source or compiling again for each
point. Unsupported bindings are run errors.

**One bounded scheduler.** `run_fast` takes an immutable job (source, URI,
siblings, runtime owner), queues it, and `pump_scheduler` starts jobs while fewer
than `max_parallel` run. A terminal update frees the slot. Results are routed by
`run_id` and origin.

| | Native | Browser |
|---|---|---|
| Runs on | one named thread per run | persistent worker pool, at most `MAX_WORKERS` (8) |
| Default cap | processors - 1, clamped to 1..=4 | the same; each worker is a full wasm instance with its own library copy |
| Compile | the Modelica worker's Rumoca actor | the same Web Worker |

In the browser, worker 0 is the primary, and Fast Runs prefer a free worker
without live models ([30](30-wasm-web-worker.md)). A new cap there needs a page
reload to resize the pool.

**Failure and cancellation.** Cancelling withdraws a queued job at once. A running
job checks its flag between solver steps; Rumoca has no cancellation hook inside a
compile or a numerical kernel, so that call returns first. A cancelled run
publishes no result. A worker panic, or a channel that closes without a terminal
result, becomes `Failed` and releases the slot. Poisoned scheduler state rejects
queued and new runs; scheduling does not resume.

**Compiler threads.** Rumoca compiles on the process-wide Rayon pool, which every
compile and the physics contact solver share.
`lunco_modelica_compiler::start_compiler_threads` starts it with processors - 2
threads (at least two) before the first physics step. Whoever uses the pool first
fixes its stack size, and deep library classes need Rumoca's 16 MB stacks.

**Limits.** Two cache-miss runs of one model can compile it twice; this is
harmless. The cap is global, not per model. N concurrent runs hold N result
buffers and N copies of the equations.

## Not built

- A sweep-grid editor, difference metrics (RMS, maximum error), and
  include/exclude of variables.
- Archiving live co-simulation as an experiment.
- Overrides of inherited, expression-bound, array or record parameters.
- A USD scene as a run target of the registry. Use the Python batch above.
- Stop conditions other than time, such as "until landing".
- The resolved class and settings stored as one re-runnable object with the result.
- Named run configurations that are separate from the model.
