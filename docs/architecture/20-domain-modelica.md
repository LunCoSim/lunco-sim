# 20 — Modelica Domain

> Status: Active · Audience: contributors on behavioural modelling and the Modelica workbench

Modelica is the language for every model of the simulated system: electrical,
thermal, fluid, control, anything with state or physical units. Models are `.mo`
files that USD prims reference. The compiler and runtime is upstream
[Rumoca](https://github.com/CogniPilot/rumoca), pinned to one commit.

This document covers packages, live sessions, documents, ports, initialization and
the editor. Compiled artifacts, solvers, source identity and lint are in
[29](29-rumoca-runtime-contracts.md); the exchange with other participants is in
[22](22-domain-cosim.md); batch runs are in [25](25-experiments.md).

## 1. Packages

| Crate | Owns |
|---|---|
| `lunco-modelica-ast` | Parse boundary, AST projections, lint facts, pretty-printer, resource URIs. No Bevy |
| `lunco-modelica-document` | `ModelicaDocument`, operations, source-preserving edits |
| `lunco-modelica-index` | Class index, simulation candidates, diagram snapshot data |
| `lunco-modelica-compiler` | Headless Rumoca session, source admission, checked interface |
| `lunco-modelica-source-roots`, `lunco-modelica-library` | Twin and library source roots; installed-library files |
| `lunco-modelica-core` | Document and engine synchronization, run targets, parameter commands |
| `lunco-modelica-runtime` | Render-free contract: `ModelicaModel`, worker messages, samples, metadata, cache limits |
| `lunco-modelica-worker` | Live sessions, stepping, artifact caches, response bridge |
| `lunco-modelica-execution` | Host plugin, native threads, [browser transport](30-wasm-web-worker.md) |
| `lunco-modelica-runner` | Batch runs |
| `lunco-modelica-api` | Queries, edit commands, run control. No transport |
| `lunco-modelica-ui`, `lunco-modelica-icon-ui` | Panels, the `lunica` application, icon pictures |

Every host (windowed, headless, offscreen) installs `ModelicaCorePlugin` and
`ModelicaExecutionPlugin` once. `ModelicaPlugin` and `ModelicaWorkbenchPlugin` add
only presentation.

## 2. Sources and classes

- Source text is kept byte for byte, including a leading byte-order mark. Rumoca
  owns parsing, class identity, `within`, imports and inheritance. Never split a
  class name on `.`: a quoted identifier such as `'A.B'` contains one. Never match
  a class by leaf name when several can match.
- Run and compile requests resolve through `sim_target::resolve_requested_class`
  ([25](25-experiments.md#which-class-and-which-bounds)).
- Sibling documents of one authored source unit compile together. Two open
  documents that declare the same qualified class are rejected with both document
  ids. A generated network compiles its own document only, so opening an editor
  document cannot change it.
- Bundled and library roots are read-only. `Duplicate` copies a class with its
  `within` scope and renames only the parsed name tokens.
- A document is owned by the Twin or connection that admitted it. A late read, parse
  or compile result of a retired owner is dropped. A pending read cannot overwrite a
  dirty document, or one that another owner installed meanwhile.
- Parsing runs off the UI thread through one bounded queue: documents that a scene
  participant needs first, then the focused editor document, then the rest. Results
  commit only for the source generation they were made from.

`GetFile` acknowledges the admission of a read; its content or error arrives later in
the diagnostic stream. `CreateScratchModelicaDocument` makes an untitled document
without a window, so a script can generate and solve a model headless;
`CloseScratchModelicaDocument` removes it with its runs. `RunModelicaSolve` starts an
asynchronous batch run of an explicit document, class and generation.

## 3. Live sessions

Solvers never run on the app thread. Each participant owns one Rumoca
`SimulationSession` on a worker thread (native) or in a Web Worker (browser).
Compiled equations are shared; solver state never is.

### 3.1 Run state

**Compiling never starts a live run.** A fresh compile is paused.

```
Uncompiled/Stale --Compile--> Ready (paused) --Run--> Running
                                   ^-----Pause-----------'
Compile error ----------------> Blocked (paused)
```

A model is stale when it is not compiled or its `compiled_generation` differs from
the document's generation. An edit during a compile discards that result; a running
participant asks for a compile of the new revision.

| Command | Effect |
|---|---|
| `CompileModel` | Compiles; answers when the exact session is installed or rejected. An unchanged class reuses its session unless `force: true` |
| `RunActiveModel` | Compiles if stale, then runs. An ambiguous document needs an explicit class |
| `ResumeActiveModel`, `PauseActiveModel` | Set the run intent, also while a compile is pending |
| `ResetActiveModel` | New session from the same equations with the current inputs, at time zero |
| `RestartActiveModel` | Reset, then run |
| `FastRunActiveModel` | A batch run ([25](25-experiments.md)); never touches the live state |

- A participant that a scene owns keeps the class its USD prim chose. A document
  command may recompile that class but not change it. Reset and Restart reject a
  scene participant: it runs on the scene clock, so restart the scene.
- The old session, its outputs and its pending step stay until the replacement is
  admitted. A pause does not cancel a step already sent.
- `CompileStatus` reports the run state. `GetDiagnostics { doc_id }` returns the
  findings of all sources of a document, for every document kind; treat "no findings"
  as clean only when `complete` is true.
- A dead worker is an application fault. Later compiles are rejected; a buffered
  success cannot revive it.

### 3.2 Stepping

Results enter in the `SimulationCompletions` schedule, before the clock is projected.
`spawn_modelica_requests` sends due steps in `FixedPostUpdate`, before Avian
integrates the same interval, in stable `GlobalEntityId` order. The solver input
buffer is sampled after the fixed-step script transaction, so an admitted
`SetPorts` reaches the same step; a script *output* wire keeps its one-tick delay.
Order, clocks and rates are owned by
[22](22-domain-cosim.md#the-macro-step-contract-what-step-6-actually-promises).

- Every requested step must reach its exact target time with finite values.
  Otherwise the participant faults and publishes nothing. The fault lists the last
  accepted value of each variable and its time.
- A panic in the worker becomes a solver error of that model. An unstable parameter
  must not end the application.
- `ModelicaVariables` is the only live value map. Its owner alone changes it;
  generic reflection may read it but not write it.
- Units, descriptions and bounds of a running model come from its compiled equations,
  never from the open draft. Nothing derives a unit from a name.

### 3.3 Preparation and caches

`PrepareInterface` compiles the class and returns its exact scalar interface before
any numerical input exists, so wiring can bind ports early. It publishes no samples.

Authored USD values are then sorted by the compiled equations into parameters and
runtime inputs. A name that is neither is rejected, unless another registered port
owner on the same entity owns it. Structural parameters are part of the compiled
artifact; tunable ones are applied for each session. An indexed structural override
(`gains[2]`) is rejected. A `start` value is a guess, never a default for a missing
input or array element.

| Cache | Location | Reuse |
|---|---|---|
| Compiled equations | memory (`ModelicaCacheLimits`) and `compiled-dae-v6` on disk | exact source bytes, structural values, Rumoca build, platform |
| Prepared components | `prepared-fmi-v1` on disk | the above, and exact parameter, input and start values |
| Machine code | memory, 64 MiB default (`native_compilation_bytes`) | function and target |

A Rumoca build with an unknown or dirty identity disables disk reuse. The
`artifact.cache.policy` hook can ask for a rebuild.

**Shipping prebuilt artifacts** with a native Twin release:

```bash
python3 scripts/prebuild_modelica.py <absolute-scene> <new-directory> --port <free-port>
scripts/build_native.sh luncosim --modelica-prebuilt <directory>
```

Set `LUNCOSIM_BIN` to the release executable first, and build for the target system
with the same Rumoca revision. Without the packaging option, put the directory at
`assets/prebuilt/modelica`, or name it in `LUNCOSIM_MODELICA_PREBUILT`; an empty value
turns the lookup off. A Twin cannot name its own trusted directory. The key includes
source paths in some cases, so prebuild at the deployment paths if records miss.
Missing or invalid records are compiled into the writable cache.

`CosimStatus.modelica_construction_profile` reports queue wait, session
construction, metadata and first observation of an installed model. These are wall
times for diagnosis only.

## 5. Document system integration

`ModelicaDocument` implements the [document system](10-document-system.md).

### 5.1 Text is canonical, the AST is a cache

Comments and formatting must survive every edit, and tools edit text ranges. So the
text is the state, and the AST is refreshed from it. Every operation becomes one
text patch: `op_to_patch` locates the source range from parser spans, `apply_patch`
splices it, raises the generation, records the change and returns an inverse with the
exact removed bytes. Bytes outside the range never change. Only new nodes are printed
(`lunco-modelica-ast/src/pretty.rs`; the workbench uses tabs).

### 5.2 Operations and commands

`ModelicaOp` (`lunco-modelica-document/src/document/ops.rs`) covers source text,
components, connections and their lines, placements, parameters, plot nodes, diagram
text, classes, variables, equations, icon and diagram graphics, and the `experiment`
annotation. `class` accepts qualified nested names.

| Command | Use |
|---|---|
| `ApplyModelicaOps { doc_id, ops, parent_generation }` | Any structural edit. The batch is one undo group and one parse. A stale `parent_generation` rejects all of it |
| `SetDocumentSource` | Replace the whole text |
| `AddModelicaComponent`, `RemoveModelicaComponent`, `ConnectComponents`, `DisconnectComponents` | One edit with a name |
| `RenameModelicaClass` | Rename a top-level class and its `end` |
| `SetModelicaParameter` | Edit a declaration of a running participant's class and rebuild its session ([29](29-rumoca-runtime-contracts.md#parameter-authoring-and-session-replacement)) |

Removing a component does not remove its `connect` equations. There is no operation
for renaming a component or port, for imports, `extends` or documentation; replace the
source text.

API edits skip the editor's debounce. File reloads and generated sources use
`reload_external_source`: they raise the generation but do not enter undo or the
journal, because the file or the USD synthesis already owns them.

### 5.5 Change events

`doc.changes_since(generation)` returns the `ModelicaChange`s from a ring of 256, or
`None` when the reader is too far behind and must rebuild from the AST.

### 5.5a Cross-truth rules

The text editor, the diagram and autosave share one document, and each holds state
that the others cannot see. The code and tests cite these rules by number
(`tests/cross_truth_policy.rs`).

- **R1 — an active gesture wins.** While a drag, uncommitted text or a dialog is
  active (`IsGestureActive`), autosave waits. Each source has its own flag, because
  two gestures can overlap.
- **R3 — leaving the text view commits it.** The typed text becomes an `EditText`
  and the diagram projects the next generation. Entering text mode commits nothing.
- **R4 — a removed class closes its tabs.** Otherwise the tab would show an
  unrelated class. A rename rebinds the tabs; the simulation follows the rename in
  its own owner (`lunco-modelica-runner`, `class_rename.rs`).

### 5.6 Type resolution (MLS §5.3)

Rumoca resolves types: lexical scope, imports, inheritance and aliases. The diagram,
Inspector, indexer and compiler read the same session queries
([29](29-rumoca-runtime-contracts.md#declaration-dimensions-and-connector-presentation)).
A missing or cyclic type is a visible rejection. There is no match by short name:
library classes share short names, so a match would take whichever loaded first.

## 6. Modelica public ports

The compiled model's inputs are writable ports. Its observables, outputs and local
states alike, are readable; reading a state does not make it writable. Parameters and
constants are not ports. A USD participant publishes only the outputs that its prim
declares. The full contract is in the
[co-simulation crate](../../crates/lunco-cosim/README.md#modelica-public-ports).

A participant's ports stay pending until its interface is admitted. `CosimStatus`
with values shows `pending_initial_inputs` and `initial_input_sources`, which separate
an unresolved wire from a source that is still preparing and from a missing sample.
An interface error faults the participant.

### Coupled initial admission

`lunco-usd-sim-cosim` admits connected participants at `t = 0`.

1. A participant whose inputs all have finite samples is prepared on its own. A
   missing sample stays pending; it never becomes zero.
2. Participants that depend on each other are solved together. The required
   `synth.coupled-initialization` hook (`synth_acausal_network.rhai`) emits one
   composite Modelica model of those instances with their inputs and probes.
3. The composite compiles and initializes as a job of its own. It installs no live
   session.
4. Each member builds its own session. The solved inputs and free initial states
   enter together, once, as `ConsistentInitialInputs`.
5. All members stay paused until every session agrees with the composite within the
   solver tolerance. Then they are released together.

Rules:

- A result counts only for the captured scene, sources, values, wires and physical
  samples. Any change needs a new solve.
- Extra state constraints work only for continuous Real states whose initialization
  has no events, `pre`, clocks or initialization-owned parameters. Rumoca refuses the
  others by name. Values that already match need no constraint.
- A parameter value travels as a qualified override (`p0.k`), not as edited source.
- The island mass of an assembly enters as an expression over its members' mass
  inputs, not as a sampled number, and includes joints that readiness has disabled.
- Failure raises `modelica-initialization-failed` and holds the participants.
  `CosimStatus.last_coupled_initialization` keeps the receipt of the last success. It
  is no permit for a later graph.
- USD cannot name an indexed scalar port, so arrays are not wired in scenes.

This follows [FMI's initialization mode](https://fmi-standard.org/docs/3.0.2/#algebraicLoops):
loops are solved once before anything advances. It applies to Modelica participants,
not to opaque FMUs. Gates: `modelica_initialization_*.usda`.

### Declaration-scoped input defaults

An input's own default belongs to its declaration at its fully qualified path, for
live, reset and batch runs alike. An unauthored input never takes a default from a
class of the same name. When a parent supplies the value, use a modifier,
`Sensor s(u = x)`: an added equation `s.u = x` does not replace the declaration's
binding and over-determines the model. Gate: `modelica_scoped_input_defaults.rhai`.

## 7. Type and instance

A `.mo` file defines a class. A `ModelicaModel` component on an entity is one
instance. Editing the class changes every instance at its next compile. USD values
change one instance.

The Inspector edits a parameter of a document-backed model in its source. For a
USD-backed model that control is disabled; edit the USD binding. The navigation
identity is the qualified class; the source URI is provenance. "Compiled" does not
mean "running".

## 7a. Document identity

| Identity | Source of truth | Used by |
|---|---|---|
| File | `Document::origin` | save, dirty state, file browser |
| Tab title | derived: first class name, else the file or untitled name (`derive_doc_title`) | tabs, recents |
| Class | the parsed source | compile, references, navigation, journal |

The class is authoritative, as in Dymola and OMEdit. Never set the title directly.
Renaming an untitled document renames its class, and the suggested Save-As name
follows. Renaming a saved `.mo` file renames its class; the reverse does not happen.

A live participant keeps the entity name it was authored with. The class name is
metadata and must not replace a vehicle's name.

Closing a document ends its solver, streams and pending compiles. An entity that the
editor made is removed; a USD prim keeps its geometry and loses only the model.
Removing an entity never closes its document.

## 9. The diagram editor

The surface `modelica_diagram` (`assets/ui/modelica_diagram.{html,css}`) shows a
`lunco-canvas` scene that is projected from the document. The policy
`modelica_diagram_action` in `assets/scripting/tools/runtime_ui.rhai` decides what a
gesture or menu row does.

```
ModelicaDocument -- project --> Scene -- publish --> surface
       ^------ operations <-- commands <-- Rhai policy <--'
```

- Projection runs in the background for each new generation. The canvas keeps the
  last scene and waits for a missing library; an error is shown. No parse or
  inheritance walk may block the interface.
- A gesture becomes a command such as `MoveModelicaDiagramNodes`,
  `ConnectModelicaDiagramPorts` or `BendModelicaDiagramWire`. It names its tab with
  `view_id` and is refused when another tab is shown.
- Icons, connectors, colours, causality and `flow` come from resolved Modelica
  declarations. Never select a colour, domain or connector from a name. A class that
  cannot be resolved shows a diagnostic, not an invented card.
- Only public instances of `connector` classes are terminals. A plain `input` or
  `output` has no icon.
- Moving animates dots on wires with a live, non-zero, declared `flow` value.
- A generated network is read-only, because USD and Rhai own it; use `Duplicate to
  edit`.
- Free inputs of a running model have sliders that send `SetModelInput`.
- Text edits commit after 350 ms without typing, or when the editor loses focus.

`lunco-canvas` exists because schematic diagrams need ports on every side, wires
without direction and grid snapping, which node-graph widgets do not offer. The USD
connection canvas uses it too.

### 9c. Edits from the API

The camera moves to a component that a command added, once its node is in the scene.
Animation is presentation only: the source holds the new placement at once.

## 10. Panels

| Panel | Notes |
|---|---|
| Model view | Diagram, text, icon and documentation of one class; HTML surfaces with one owner tab at a time (`panels/tab_page.rs`) |
| Library and Twin Browser | Library packages, engine models and every indexed `.mo` of the Twin. An unopened Twin file is found by path, not by class |
| Model State | Values, inputs, parameters, plot selection |
| Inspector | The selected component or participant |
| Graphs, Experiments | [25](25-experiments.md) |
| Diagnostics | The same snapshot as `GetDiagnostics` |

## 11. Gaps

- SysML material and finish records do not yet become typed Modelica properties.
  Until they do, do not copy material constants into `.mo` files, and do not read
  engineering properties from a render material.
- Tabs show the first class of a multi-class file, without a breadcrumb.

## External resource addressing

Modelica resources use the common
[asset system](56-asset-resolution-and-cache.md#source-libraries-and-resource-views).
`lunco-modelica-ast::resource_uri` reads `modelica://` URIs as
[MLS 13.5](https://specification.modelica.org/maint/3.6/packages.html#external-resources)
defines them: case-insensitive scheme, qualified package as the authority, percent
encoding, separate fragment. One mapping serves documentation, bitmaps and links.

- In a directory package, a resource path follows the qualified hierarchy, also when
  nested packages are stored in one `.mo` file. A single-file package uses the
  directory of its file.
- A path cannot begin with a class member name. Put that member in the authority.
- A missing or ambiguous package owner is an error; no library of the same name is
  chosen instead.

Panels do not join cache paths or load files; `lunco-modelica-library::package_paths`
owns installed library files. Saving, renaming or closing a package updates its
resource facts and drops older results in flight.
