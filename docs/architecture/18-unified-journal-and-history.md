# 18 — Unified Edit Journal and Twin History

> Status: Active · Audience: contributors working on document edits, history, undo, and journal sync

The Twin journal is the record of authored document changes across all domains.
The document stays the authoritative state; the journal records the operations
and inverses that produced it. Runtime commands and session input are not in it:
see [`command-journal.md`](command-journal.md).

## Ownership

| Concern | Owner | Contract |
|---|---|---|
| Data model | `lunco-twin-journal` | append-only `Journal` scoped by `TwinId`; author and Lamport identity (`EntryId`), `EntryKind`, `ChangeSet`, reversible payloads |
| ECS access and recording | `lunco-doc-bevy` | `JournalResource` wraps the active journal; `JournalOpRecorder` records each successful apply, undo and redo |
| Undo and redo | `lunco-doc::DocumentHost` | per-document inverse history; the recorder mirrors each edit into the journal |
| Persistence policy | `lunco-twin`, `lunco-workspace` | `[journal] persist = true` in `twin.toml`; the default is session-only |
| Distribution | `lunco-networking-sync` | sends entries and merges them by `EntryId`; `lunco-networking` is the transport |

## What is journaled

- Operations that implement `lunco_twin_journal::OpPayload`: USD, Modelica,
  SysML, scripts, shaders, experiment definitions, obstacle fields, tool
  libraries and timelines.
- Lifecycle events, as `EntryKind::Lifecycle`.

Not journaled: experiment results, telemetry, per-frame controls, runtime caches,
and `#[Command]` execution.

`.lunco/runtime` holds the persisted runtime USD layer; its edits are journaled
typed operations like any other USD edit ([16 § 5](16-document-identity-and-collaboration.md)).

**Two paths change content without an entry:**

- A source refreshed by its external owner (a script changed on disk, USD
  `info:sourceCode`, a generated Modelica network) uses `FileBacked::reload_base`.
  It updates generation, parse state and the clean baseline without a second undo
  or journal entry.
- Disposable USD opinions use `ApplyUsdTransientOps`.

Neither is a way to make a user edit.

## Undo, replay, and sync

`DocumentHost` applies an op and obtains its inverse; the same path records the
pair, also for undo and redo. Remote entries are merged and applied through the
owning registry (`replay_op`) without being recorded again.

A command that lowers to several ops must use one group and one change set, so
undo removes the whole action. `ApplyUsdOps` does this: the full sequence is
validated first, a rejected sequence applies nothing, and a valid one is one undo
step.

A new domain implements `DocumentOp` and `OpPayload`, installs the generic
recorder, and uses the existing journal transport. Do not add a second broadcast.

## Persistence

```toml
[journal]
persist = true
```

With this, `lunco-workspace` loads and saves `<twin-root>/history/journal.json`
through `lunco-storage`. Without it, an opened folder neither loads nor writes a
journal file. The file is a log, not a scene or document asset.

## Related

- [`10-document-system.md`](10-document-system.md) — document hosts and typed ops
- [`13-twin-and-workflow.md`](13-twin-and-workflow.md) — Twin contents
- [`../../crates/lunco-networking/SYNC_ARCHITECTURE.md`](../../crates/lunco-networking/SYNC_ARCHITECTURE.md) — journal sync
