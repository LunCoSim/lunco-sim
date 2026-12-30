# 29 — Rumoca runtime contracts

> Status: Active · Audience: contributors to the Modelica compiler, solver, cache and source tools

[Rumoca](https://github.com/CogniPilot/rumoca) parses, compiles, initializes and
integrates Modelica. LunCoSim uses its public API and adds source admission, artifact
caching, metadata, output grids and session lifecycle. This document states who owns
what. The [Modelica domain](20-domain-modelica.md) describes documents, commands and
the editor.

## Ownership review

All Rumoca packages pin one commit of upstream `main` in the workspace `Cargo.toml`
and `Cargo.lock`. A bare call into `rumoca-compile` from another place is caught by
the test `rumoca_chokepoints.rs`.

| Mechanism | Owner | LunCoSim's part |
|---|---|---|
| Parsing, names, inheritance, types | Rumoca session and `StoredDefinition` queries | Ask; never re-implement scope rules |
| Declaration spans | Rumoca parser (`ClassDef.location`, including qualifiers and the semicolon) | Slice the original source. Use name tokens only for renaming |
| Expression text, string escapes | Rumoca's expression display and escaping | Use both; join description strings without adding spaces |
| Checked equations, initialization, parameters | Rumoca compiler and `SimulationSession` | Supply the complete source set and admitted inputs |
| Numerical integration | Rumoca | Select the solver, output grid, budget and cancellation points |
| Elementary Real functions | `rumoca-core::real_math` | Nothing: one owner gives the same bits on every computer ([62](62-deterministic-runtime-and-async-boundaries.md)) |
| Scalar metadata and bounds of a session | `lunco-modelica-compiler`, from the checked equations | Project once per session |
| Units and descriptions of a stored run | Rumoca's `variable_meta` | Store with the run |
| Source edits, diagrams | `lunco-modelica-document`, `-ast`, `-index` | [20](20-domain-modelica.md#5-document-system-integration) |

## Compilation and source identity

- Source enters unchanged, with the exact text that parser spans address. This holds
  for virtual Twin URIs and for the packaged library too.
- Compile identity covers the selected class, the document URI, the bytes of the
  primary and sibling sources, the admitted source roots, the exact bits of structural
  parameters, the Rumoca build, and the platform. An edit of an unrelated source in the
  same root can therefore cause a recompile; it can never cause a wrong reuse.
- Native absolute paths, including Windows drive and UNC forms, serve diagnostics and
  resources. Logical identities use `/` and contain no machine path.
- Compile, Run and status queries read one captured source snapshot. The compile waits
  until the primary and every sibling have current syntax.
- A model that fails the compiler's checks stops there. Unchecked equations never run.
- `within` places a class in its namespace. It needs no registered library of that
  name.

**Which libraries load.** `source_dependencies::required_source_roots` finds the
external packages from imports, base classes, component types and the targets of dotted
function calls. Compilation and the diagram use the same result. Batch runs load
through the same ordered channel; an unknown or failed root rejects the run before it is
registered. Limits for authors are in
[run-modelica](../../skills/run-modelica/SKILL.md#which-library-packages-load).

**Which class runs.** A file with only packages, types or functions has no target. A
missing target is rejected before a worker is asked, and the diagnostic stays on the
port surface. Gates: `modelica_source_target.usda`, `modelica_class_compile.rhai`.

**The packaged library.** The indexer parses each file once and writes a source bundle
and an editor index. Any read or parse error aborts the packaging; decoders accept only
a complete record. The library is usable as soon as the sources are parsed or the bundle
is read (`LibraryLoadState`). Writing the bundle and building the editor index follow in
the background with their own state (`LibraryEditorIndexState`), and a failure there does
not fail the library. Up to four Rumoca sessions, on at most half of the processors,
resolve the index; its order follows the class names, not completion. Each file moves into
place when complete, so an interrupted preparation is repeated at the next start.

## Declaration dimensions and connector presentation

`DescribeModel`, run setup, parameter rows, lint and the diagram read types from
Rumoca's session. A missing or cyclic type is an error, never a guess from a name.

- `DescribeModel` shows the `start` value when no binding is authored. That is a guess
  for the solver, not a causal input value; admission and lint keep the difference. A
  binding that is not a literal stays unresolved.
- Numeric fields accept only finite scalars. Empty text means no override. A rejected
  value keeps the dialog and the text.
- A diagram captures one immutable `DiagramSnapshot`. It asks for `ComponentGraph`; the
  library indexer asks for `ClassInterface`, which leaves out internals.
- Wires come from the class's own equations, and their routes from the annotation on
  `connect`. A conditional component is marked, even with `if true`: only the compiler
  evaluates the condition.
- A dynamic icon value reads the component's qualified path only. A missing value never
  falls back to a root variable with a similar name.
- A class without a placement gets a deterministic grid position. This is presentation
  and hides no missing fact.

## Compiled artifacts and simulation sessions

- Workers share the checked equations. Each participant and each run has its own
  `SimulationSession`.
- The disk cache holds only checked artifacts and rebuilds them through the checked
  constructor. It cannot bypass source admission.
- Machine code is reused inside the process only. LunCoSim does not use Rumoca's code
  store, which would serialize function compilation.
- Values enter only as checked `SimOptions` or session inputs. Reset builds a new
  session from the same equations with the current inputs.
- Metadata of a running model (`SnapshotVariables.metadata`, telemetry units, input
  bounds) comes from its compiled equations. An undocumented variable stays
  undocumented. Gates: `modelica_compiled_metadata.rhai`, `modelica_run_metadata.rhai`.
- A failed input, step or observation publishes nothing and reports
  `modelica-step-failed`. Gate: `modelica_observation_failure.usda`.

## Solvers and clocks

`solver_backends` registers the solvers; [28](28-modelica-realtime-physics.md#solver-selection)
says which one is chosen. An unknown solver name is an error. BDF is for offline runs
and is the one solver that is *not* deterministic across computers.

A live session has no stop time. Its communication points come from the master clock
([22](22-domain-cosim.md#the-macro-step-contract-what-step-6-actually-promises)), and
the worker returns the time that the solver really reached. A batch run uses its
[admitted bounds](25-experiments.md#bounds-admission) and `RunResultLimits`, which are
checked before memory is allocated. Rumoca has no cancellation inside a compile or a
numerical kernel, so a cancel takes effect between operations.

Rumoca also offers trajectory sensitivities, objective gradients and A/B/C/D
linearization. Use those instead of writing numerical analysis.

## Parameter authoring and session replacement

`SetModelicaParameter { entity, key, value }` edits the declaration in the document and
rebuilds that participant's session. Inspector, Rhai and API share it.

- It requires the exact compiled class, a changeable and non-final parameter, a finite
  scalar within bounds, and no step in flight. Otherwise nothing changes.
- A participant without an editable document rejects it. For a USD participant, edit
  the USD value.
- The edit is committed first. If the worker is gone, the edit stays, the session is
  unchanged and the command fails.
- The new session keeps current inputs and all other overrides. It starts at its
  initial state; continuous state is not transferred.
- The reply arrives when that exact session is installed or rejected.

Pause and Resume replace the run intent, also before a compile finishes. A step in
flight still blocks the shared clock until it returns. Run and Restart report the
result of the installation to the original caller. Gates:
`modelica_parameter_contracts.rhai`, `simulation_core_fourth_modelica.rhai`,
`simulation_core_fifth_modelica.rhai`; they need a windowed session, because the
workbench's `CompileModel` creates their participants.

A failed save keeps the document's origin and dirty state and reports
`modelica-save-failed`. With a file picker the first reply says `picker_requested:
true`; the save that follows reports the result.

## Source-preserving editing and lint

Edits splice authored spans and keep every other byte. Replace the complete expression
span that Rumoca gives: a token location is an anchor, not a range. Lint jobs carry the
source generation, and an old result is dropped. The `lint.modelica` policy reports
declaration conflicts; conditions and events are compiler matters and are not blanket
errors.

`authoring_session::checkpoint` of the `modelica_editor` tool requires a ready compiled
model before it reports success. Gate: `modelica_editor_checkpoint.rhai`.

### Bound numerical publication

Names are bound to slots once, at session installation
([22](22-domain-cosim.md#names-bindings-and-numerical-exchange)). Scripts may read these
owner-kept values but not replace them
([12](12-api.md#owner-maintained-reflected-state)).
