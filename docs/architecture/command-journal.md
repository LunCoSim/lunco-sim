# Session Input Capture and Replay

> Status: Active (typed input capture and archive export) · Design (baseline, playback) · Audience: contributors adding domain mutations or session inputs
>
> **Whole-session replay is not built.** Capture covers the inputs listed below;
> there is no baseline manifest and no playback consumer.

Every change that must be reproducible belongs to exactly one record:

| Change | Record | Identity and order |
|---|---|---|
| Authored document edit (USD prim, terrain edit, Modelica source) | Twin journal ([18](18-unified-journal-and-history.md)) | `EntryId`, merged journal order |
| External input during a session (keys, API port writes, live spawn, device reading) | `SessionInputStream` | scene generation, `SimTick`, per-tick sequence |
| Rhai, hook and Modelica output inside the simulation step | none: it is derived and is computed again | deterministic simulation order |
| Telemetry | none: it is output, not input | |

Recording one change in two records applies it twice on replay. Recording every
control sample in the Twin journal would make undo history useless. Worker
completion is never an input; replay the admitted source and commit order.

## Session input admission

`lunco-core-session` owns the queue `PendingSessionInputs` (4,096 records).

1. A producer submits a typed command with a stable producer identity.
2. Admission requires a stable target id, a committed scene generation and the
   fixed clock. It assigns the next tick and a per-tick sequence.
   `SimulationInputOrderAllocator` (`lunco-control-core`) owns the sequence
   across producers and resets on scene teardown.
3. At that tick the owner checks target and generation again, records the input
   when capture is active, and publishes a typed commit event in sequence order.
   The controller, Modelica and scene-command owners apply those events.
4. The command acknowledgement returns `producer_id`, `correlation_id` and the
   admission stamp. `CausalTrace` and `intent.edge` carry the same values.

Invalid admission is a command rejection. State that became stale before commit
raises a structured runtime error. Scene teardown clears pending records.

### Producer identity

| Producer | Identity |
|---|---|
| API, direct typed command, Rhai without an actor | nonzero `producer_id` from the caller; keep it for the session |
| Twin Rhai | route and actor `GlobalEntityId` |
| Local UI | the peer `SessionId`; panels use `PanelCtx::trigger_command` so deferred dispatch keeps it |
| Physical keys and gamepad | the local input `SessionId` |
| Remote client | the network `SessionId` |

- The id is provenance, not a credential.
- A release removes only that producer's hold.
- **A direct `SetPorts`, `ReleasePort` or `ReleaseControl` without an id takes
  the immediate path and is not captured.** Internal fixed-step producers do this
  on purpose, because their source input is already captured.

### What is captured

| Record | Source |
|---|---|
| physical intent frame | keys and gamepad, taken at the controller boundary |
| simulated intent change, semantic edge | `SimulateIntent`, `SimulateIntentEdge` |
| port writes, transactions, releases | `SetPorts`, `SetPortsBatch`, `ReleasePort`, `ReleaseControl`, and the host's commits for remote controllers |
| released control inputs | possession change |
| Modelica input change | `SetModelInput` from API, Rhai or UI, with the exact `f64` value |
| runtime spawn | live `SpawnEntity`: catalog entry, `f64` pose, frame identity, reserved root `GlobalEntityId` |
| source artifact | data files of a dataset participant, with SHA-256 |
| external event | `WatchModbus`, `WatchSerialLines`, `WatchJson` readings, on the tick scripts received them |

Not captured: possession (`AcquireControl`), time transport, terrain commands,
and other command payloads.

- Controller-derived `SetPorts` writes are not recorded; the physical frame is.
- An action the host refuses is not recorded.
- Ordering never falls back to Bevy `Entity` bits. Missing identity holds the
  input with a structured error.
- A persistent `SpawnEntity` lowers to `ApplyUsdOps` and belongs to the Twin
  journal only.

## Capture and export commands

`StartSessionInputCapture`, `StopSessionInputCapture`, `ClearSessionInputCapture`,
`ExportSessionInputCapture`; read with `ReadSessionInputStream` and
`ReadSessionInputArchiveExport`.

- Stop refuses while admitted inputs wait for their commit.
- A malformed record, a full stream or an order violation stops capture visibly
  and keeps the earlier records. Nothing is dropped silently.
- An archive holds at most 65,536 records and 16 MiB. The reader accepts exactly
  its own version (`ARCHIVE_VERSION` in `lunco-core-session/src/archive.rs`).
- Export is native only. It encodes on a background job and writes to
  `<user-config>/session-captures/`, refuses to overwrite, reads the file back
  and compares it before it reports `complete`. A capture exports once; a failed
  export can be retried.

`InputFrame` and `OwnedInputLog` in networking serve prediction rollback for one
vessel. They are not a session log. `CommandOccurred` carries only a name and an
origin, so it cannot drive replay either.

## Design: baseline and playback

A replay needs a baseline taken from the owners that admitted the simulation. Do
not infer it from `ScenarioManifestMsg`: that exists only with networking.

| Baseline part | Owner snapshot today |
|---|---|
| host build | `lunco_core::BuildIdentity` |
| USD closure | `StageRecipe::content_closure()` |
| SysML sources | `SysmlAnalysis::content_closure()` |
| Rhai programs | `RhaiScenarioRuntime::active_content_closure(entity)` |
| Modelica sources and solver | `ModelicaCompiler::source_root_content_closure(id)`, `ModelicaLiveSolverSnapshot` |
| physics profile, fixed clock, seeds, initial state, scene generation | missing |

These snapshots use content hashes and fail explicitly when a source is missing or
ambiguous. Revision counters such as `UsdStageRevision` are invalidation signals,
not identities. No collector joins the snapshots yet.

Requirements for the remaining work:

- If an owner cannot freeze its snapshot, baseline capture fails with that
  owner's diagnostic. It never substitutes a counter, a guessed seed or a partial state.
- Playback submits records through the normal typed owner paths, so Rhai and
  Modelica behaviour is computed once.
- A new external input extends the same admission queue. Observing
  `api_command_dispatcher` alone would miss direct typed events.

## Authored edits: one write path

An authored command records an op, and a projection applies it to the ECS. It
never also mutates the ECS itself; two writes would be two truths.

```
local edit ─► document op ─► Twin journal ─► domain projection ─► ECS
peer's op  ─► journal merge ─────────────┘
```

**Edit at commit granularity.** A drag updates the runtime projection live and
authors one USD op on release. Never author USD per frame: composition is too
expensive. This is the split Omniverse makes between USD and Fabric.

**Terrain edits follow it.** Each committed edit is one small prim (centre,
radius, amplitude) on the runtime layer, addressed by its prim path and undone on
its own. The projection folds all edit prims into one `EditsLayer`. The prims hold
parameters only; the geometry is always derived ([terrain substrate](terrain-substrate.md)).

An op must be self-contained: seeds and parameters are in its payload, so
replaying the journal rebuilds the authored state.

## See also

- [`specs/020-world-state-and-replay`](../../specs/020-world-state-and-replay) — the wider replay contract
- [`62-deterministic-runtime-and-async-boundaries.md`](62-deterministic-runtime-and-async-boundaries.md) — tick order and commit boundaries
