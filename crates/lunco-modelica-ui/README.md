# lunco-modelica-ui

Modelica workbench UI and `lunica` application facade for LunCoSim.

The document runtime lives in [`lunco-modelica-core`](../lunco-modelica-core/);
[`lunco-modelica-execution`](../lunco-modelica-execution/) installs solver
execution. Hosts install both before adding these UI plugins. LunCoSim does so
in its shared simulation composition; `lunica` does so for both modes.
The reusable Modelica
graphics renderer lives in [`lunco-modelica-icon-ui`](../lunco-modelica-icon-ui/).
The shared render-independent experiment plot state and trajectory cache live
in [`lunco-experiments-ui`](../lunco-experiments-ui/).
This package adds the egui/workbench presentation. The standalone application
composes its execution engine separately from that presentation.

The `ui` feature includes Rhai scripting for task composition. The shared
workbench policy assembles Lunica and Analyze from registered capabilities;
Twins may [ship additional perspectives](../../docs/tutorials/05-twin-perspectives.md).
Headless compiler/execution consumers can omit both `ui` and `scripting`.

## What This Crate Does

- **Workbench UI** — code editor, component diagrams, parameter tuning, time-series plots
- **Presentation facade** — `ModelicaPlugin` and `ModelicaWorkbenchPlugin` add panels and workbench integration to the host's Modelica runtime
- **AST-based editing** — a `ModelicaDocument` whose source is canonical and whose AST is cached + refreshed per op; every editing action (diagram, code editor, parameter inspector) funnels through a typed `ModelicaOp` and a single span-based apply pipeline

> Full architecture (document model, op set, apply pipeline, name
> resolution, diagram ↔ code sync) lives in
> [**`docs/architecture/20-domain-modelica.md`**](../../docs/architecture/20-domain-modelica.md).

## Compile / Run lifecycle

Compiling a model **never** auto-starts a live realtime sim. The
per-doc run-state is a small machine over `ModelicaModel`:

```
Uncompiled/Stale ──[Compile]──▶ Ready (paused) ──[Run]──▶ Running
                                      ▲                      │
                                      └────────[Pause]───────┘
Compile error ─────────────────▶ Blocked (paused)
```

Key rules:

- **Compile never auto-starts a live sim.** A successful compile leaves
  the model paused/ready; you start stepping explicitly with Run.
- **Run = compile-if-stale, then play.** If the model is already
  compiled and clean it just unpauses (no recompile); otherwise it
  compiles and resumes on success.
- **Compiled + clean is never recompiled.** `CompileModel` is idempotent
  — it skips the worker dispatch when `is_compiled && !stale &&
  !is_compiling`. Pass `force: true` to override. Staleness is
  `!is_compiled || compiled_generation != document.generation`.
- **Fast Run is orthogonal.** It runs a batch experiment off-thread and
  never touches the live run-state.

| Verb | Effect |
|---|---|
| `CompileModel` | Compile only, idempotent (skip if compiled & clean unless `force`). Never plays |
| `RunActiveModel` | Compile-if-stale, then play |
| `ResumeActiveModel` | Unpause (no compile) |
| `PauseActiveModel` | Pause |
| `ResetActiveModel` | Reset `t → 0` |
| `RestartActiveModel` | Reset + Run |
| `FastRunActiveModel` | Window verb: resolves the active class and its Simulation Setup draft, then sends an explicit `RunExperiment`. Orthogonal to live run-state |
| `RunExperiment` (`lunco-modelica-api`) | Batch run with **explicit** parameter `overrides` / `inputs` / bounds / `label` — the API path for parameter sweeps (no source mutation, no UI draft) |
| `CancelExperiment` (`lunco-modelica-api`) | Cancel in-flight run(s) (`experiment_id` or `all`) → ends `cancelled` |
| `DeleteExperiment` (`lunco-modelica-api`) | Remove run record(s) from the registry (`experiment_id` / `doc_id` / `all`) |

`FastRunActiveModel` / `RunExperiment` results are read back
programmatically via the `GetExperimentResult` query (`times` + `series`,
optional `variables` filter / `max_points` downsample) — the API
counterpart to the UI's CSV export. `ListRuns` enumerates experiments
with their `overrides` + `bounds` so a sweep's runs are self-describing.
`snapshot_variables` reads the **live** sim only, not batch results.

For parameter sweeps, prefer `RunExperiment` (explicit `overrides`) over
mutating the source — each run becomes a proper `Experiment` with its
override set recorded. A sweep's runs execute **in parallel** and the model
is **compiled once** and shared across runs (see
`lunco-modelica-runner/src/runner.rs`).

## Architecture at a glance

### Source editor preferences

Word wrap is enabled by default. With wrap disabled, long lines extend to the
right inside the editor's horizontal scroll area; the first columns stay at
the panel's left edge. Both scrollbars remain within the editor viewport.

**Text size** in the Modelica settings panel (**Settings → Modelica**, or
`EditModelicaSetting`) changes only source text (50–300%).
While the editor is focused or hovered, Ctrl/Cmd +/− changes text size and
Ctrl/Cmd + 0 resets it. Ctrl/Cmd + mouse wheel and trackpad pinch over the
editor also zoom text; ordinary wheel/two-finger scrolling still scrolls.
Text scale, word wrap and auto indent are application-wide preferences shared
by all Modelica tabs and persisted in the `modelica_code_editor` section of
the application's `settings.json`, independently of models and Twins.

### Document as source of truth

`ModelicaDocument` owns:

- **`source: String`** — canonical text (lossless round-trip of comments + formatting)
- **`ast: Arc<AstCache>`** — parsed AST, refreshed eagerly after every mutation
- **`changes: VecDeque<(u64, ModelicaChange)>`** — structured change ring buffer for consumer polling

Op set: `ReplaceSource`, `EditText`, `AddComponent`,
`RemoveComponent`, `AddConnection`, `RemoveConnection`,
`SetPlacement`, `SetParameter`. Every variant — even the structural
ones — is applied as a span-located text patch, so comments and
formatting outside the edited range stay intact.

See [`lunco-modelica-document/src/document/core.rs`](../lunco-modelica-document/src/document/core.rs) for the full op surface and
[`lunco-modelica-ast/src/pretty.rs`](../lunco-modelica-ast/src/pretty.rs) for the subset pretty-printer used
when emitting new nodes.

### Entity viewer pattern

All UI panels watch a `ModelicaModel` entity (which points at a
document via `DocumentId`) and render from the shared document:

```
              ModelicaDocument  ◀─── AST ops from any panel
                   │                 (diagram, inspector, code edit)
       ┌───────────┼──────────────┐
       ▼           ▼              ▼
  DiagramPanel  CodeEditor    InspectorPanel
  (canvas       (text editor  (params, inputs,
   view over     with debounced  live variables)
   document)     commit → doc)
```

`WorkbenchState.selected_entity` is the selection bridge — any
context (package browser, 3D viewport click) can set
it to open the Modelica editor for any entity.

### Diagram panel

The diagram panel is a **`lunco-canvas` view over the document**:

- When the document generation changes, a background task projects the canvas
  scene from the AST. The panel shows the previous scene until it finishes.
- User actions (drag from palette, draw wire, drag to move, right-click
  delete) emit AST ops. The outer render loop drains them and applies
  to the document.
- Type references in rebuilt source are resolved via MLS §5.3 rules —
  fully-qualified path or import-based scope lookup — see
  [architecture § 5.6](../../docs/architecture/20-domain-modelica.md#56-type-resolution-mls-53).
- The canvas derives generated-network wire colours from resolved connector
  `Icon` metadata and shows an observed-connector legend; hovering a wire
  exposes its connector and live value/flow labels.

### Code editor

Text-backed editor with IDE-standard **debounced commit**:

- Per-keystroke → local buffer only
- ~350 ms idle → `EditText` with the changed range to the document
- The generation bump starts a new diagram projection

### Panel Layout

| Panel | ID | Purpose |
|-------|-----------|---------|
| Model tab | `modelica_model_view` | One open model; hosts the code, diagram, icon and documentation views |
| Code | `modelica_code` | Source editing |
| Diagram | `modelica_diagram` | Component block diagram (`lunco-canvas`) |
| Component palette | `modelica_component_palette` | Components to place in the diagram |
| Diagram inspector | `modelica_diagram_inspector` | The selected diagram component |
| Telemetry | `modelica_inspector` | Parameters, inputs, variable toggles |
| Experiments | `modelica_experiments` | Batch runs and their setup |
| Console | `modelica_console` | Messages of compiling, saving and opening models |
| Diagnostics | `modelica_diagnostics` | Findings of the active model; a press opens the source line |
| Journal | `modelica_journal` | Document changes |

The HTML pages of these panels are declared in
`assets/ui/surfaces/modelica.json`.

Users can drag, split, tab, and float panels freely. Layout persists via `lunco-workbench` persistence.

## Binaries

| Binary | Target | Description |
|--------|--------|-------------|
| `lunica` | Desktop | Full Modelica workbench with all panels |
| `lunica` | wasm32 | Web version (Modelica work in a dedicated Web Worker) |

The headless Modelica tools are split between the compiler host and the native
asset/tool package:

| Binary | Target | Description |
|--------|--------|-------------|
| `modelica_tester` | `lunco-modelica-execution` CLI | Standalone tester for Modelica compilation |
| `modelica_library_indexer` | CLI | `lunco-modelica-assets` tool that builds `library_index.json`; with `--warm` also full-compiles explicitly selected classes so rumoca's semantic-summary cache is hot before the workbench opens |
| `modelica_run` | `lunco-modelica-execution` CLI | Headless: compile a `.mo`, step it for a fixed duration, optionally dump per-step CSV |
| Modelica API | Headless workbench | Compile and run Modelica sources without a window; query experiment results through the API |

### CLI workflow — warm cache, then run headless

```bash
# Warm the library index/cache (optional for correctness).
LUNCOSIM_WARM_DIRS="$(pwd)/assets/models" \
  cargo run --release -p lunco-modelica-assets --bin modelica_library_indexer -- --warm

# Compile and step through the shared Modelica compiler/solver path.
cargo run --release -p lunco-modelica-execution --bin modelica_run -- \
    assets/models/AnnotatedRocketStage.mo \
    AnnotatedRocketStage.RocketStage \
    --duration 10 --input valve_opening=1.0 \
    --record time,engine.thrust,airframe.altitude,airframe.velocity,tank.m \
    --output /tmp/rocket.csv
```

Use the API-enabled workbench instead when a run needs Twin-indexed source
roots, Editor documents, or scene composition.

`modelica_run` flags:
- `<FILE.mo> <CLASS>` — required positional args
- `-d, --duration SECS` (default 10), `-t, --dt SECS` (default 0.01)
- `--output PATH` — write per-step CSV
- `--input N=V` — set runtime input (repeatable; warns on unknown name)
- `--record VAR,VAR` — comma-separated variables to record (default: all observables)
- `-v, --verbose` — per-step logging (otherwise 1-second wall-clock ticks)

`modelica_library_indexer` flags:
- `--warm` — full-compile the explicitly configured warm targets after indexing
- `--warm-only NAME[,NAME…]` — explicit list of qualified names and `.mo` paths
- `LUNCOSIM_WARM_DIRS` — native path-list environment variable (`path1:path2` on Unix, `C:\models;D:\models` on Windows), scans each dir for `.mo` files and warms every top-level model
- `-v, --verbose` — per-file scan logging

## Key Dependencies

- `rumoca-compile`, `rumoca-phase-parse` — Modelica compilation and parsing (upstream Rumoca, pinned by revision in the root `Cargo.toml`)
- `lunco-workbench` — docking, persistence, panel system
- `lunco-canvas` — interactive diagram rendering substrate
- `lunco-viz` — shared line and multi-series trajectory rendering

## See Also

- [**Modelica Domain Architecture**](../../docs/architecture/20-domain-modelica.md) — full design doc: document model, op set, pretty-printer, name resolution (MLS §5.3), diagram ↔ code sync
- [Document System Foundation](../../docs/architecture/10-document-system.md) — shared `Document` / `DocumentOp` / `DocumentHost` trait layer
- [Workbench architecture](../../docs/architecture/11-workbench.md) — current UI and panel-host decisions
- [Modelica Language Specification §5.3](https://specification.modelica.org/maint/3.7/class-predefined-types-and-declarations.html#static-name-lookup) — the static name lookup rules our type resolver follows
- [Modelica Language Specification §18](https://specification.modelica.org/maint/3.7/annotations.html) — `Placement`, `Line`, `Icon` annotation shapes
