# Compilation and sources

Read this when a model does not compile, a library or class is not found, a compile
is unexpectedly slow, or you change the compiler, worker, cache or source code. The
owner contract is
[Rumoca runtime contracts](../../../docs/architecture/29-rumoca-runtime-contracts.md).

## Diagnose

| Symptom | Check |
|---|---|
| `Compiling` forever, no compiler error | Producers and inputs, not the compiler: `CosimStatus.pending_initial_inputs`. Then source-root load outcomes |
| Unresolved name | [Which library packages load](../SKILL.md#which-library-packages-load), `[modelica].paths`, `package.mo` and `package.order` |
| "does not declare one unique class" | The asset library has the same qualified name. Open by qualified name |
| Session rejected with changed leases | The message names the document or source root that changed. Compile again |
| Source loaded but no diagram | Read the projection diagnostic; test a fresh open too. A parsed AST does not prove a finished diagram |
| Library-loading phase stays long after parsing | Trace declaration indexing; do not clear the status |
| Changed text of a library class rejected | Update and readmit the source root. An asset compiles as the root's class only with identical bytes |
| Everything fails after a panic | The compiler is poisoned and rejects visibly. Restart your app |

For a cold test, point `library.local_root_override` at a library root you own. Keep
the user's shared source and caches.

## Package roots

- Packages use the standard `package.mo`, `package.order` and `within` layout under
  `assets/models/<Root>/` or in a Twin. `[modelica].paths` in `twin.toml` is
  Twin-relative (`"."` is the root). Without it, roots come from the indexed `.mo`
  files.
- A qualified name resolves by its root segment. Do not add a library-specific load.
- Each live compile admits its roots with `LoadSourceRoot` before `Compile`. The
  worker rejects an unadmitted root. A root with one failed member stays out; a
  nonzero parsed count is not readiness.
- Roots are Application- or Twin-owned. Closing a Twin removes only its own.
- `LUNCOSIM_WARM_DIRS` is an operating-system path list (`:` on Unix, `;` on
  Windows).
- Keep native absolute paths unchanged, including `\\?\` on Windows. Only the
  compiler makes the relative `/` identity.

## Class identity

- Resolve names with `rumoca_adapter::resolve_class_name` and references with
  `resolve_class_in_scope`. An exact top-level class owns its name; any other
  unqualified name must be unique. Never split a name on dots: quoted identifiers
  can contain them.
- **A class name with a dot inside its quotes does not compile** (`'a.b'`). The failure
  says so; rename the class. This is a limit of the compiler
  ([rumoca#1186](https://github.com/CogniPilot/rumoca/issues/1186)).
- `DescribeModel.class_name` is canonical. Duplicate qualified declarations reject
  and name both documents.
- Extract source with `ClassDef.location` against the same parsed bytes. Keep the
  text, line endings and a single leading BOM.
- Types and causality come from checked declarations. A suffix such as `_in` or a
  type's spelling never classifies a port.

## Parameters and cache

- A numeric binding enters before strict instance checking. A structural value uses
  Rumoca's typed root modifier before instantiation. An indexed structural binding
  is rejected. Never drop an override or edit a compiled DAE to avoid a recompile.
- Cache identity covers source bytes, structural values, Rumoca build and platform,
  never solver state. An unknown or dirty compiler build disables disk reuse.
- Defaults: 64 compiled models in memory (`ModelicaCacheLimits`), 128 records and
  256 MiB on disk per family (`ModelicaArtifactDiskLimits`).

## Workers

- One native actor owns the compiler session. Root loads, compiles, resets,
  parameter edits, experiment batches and invalidating steps share its FIFO. Results
  commit in order, after session and library checks. Workbench plugins never start a
  second worker. On the web, compilation lives in the Modelica Web Worker.
- `ModelicaWorkerLimits` is read at startup: `preparation` (at most six),
  `live_execution` (all spare threads), `document_execution` (one); each keeps two
  CPU threads free. Insert it before `ModelicaExecutionPlugin`.
- Cancellation acts between operations; a running kernel returns first. The run's
  slot is always released.
- The JIT uses inline stack probes. Do not replace them with bigger stacks or a
  simpler model. Rust panic handling cannot contain a native access violation.
- After a change to worker transport run the `worker_lifecycle_` tests in a real
  browser; after a heartbeat change run `compile_heartbeat_`.

## Documents

- Opening a `.mo` finishes when the document is installed; its diagram is separate
  work. Test loading with the canvas hidden.
- Await `SaveDocument` and `SaveAsDocument`. `picker_requested: true` only confirms
  the picker. A failed write keeps the old state and reports `modelica-save-failed`.
- Save All checks generated filenames first; reserved device names, trailing dots or
  spaces and forbidden characters reject.
- Closing a Twin closes its documents and cancels their work. Closing the tab of a
  generated model never stops the running network.
- Completed Twin runs persist with their definition and source id (`source_cid`,
  `restored_history`). A restored run never claims the current source. See
  [durable history](../../../docs/architecture/25-experiments.md#durable-completed-history).
- `OpenAssetResource { uri }` shows a documentation image. A successful read does not
  prove that it was drawn; look at the window. A nested package keeps its qualified
  resource directory.
- Lint findings belong to one source generation. A stale channel stays pending.

Projection must never block: no synchronous parse, no engine mutex while painting, no
invented icon for a missing one.
