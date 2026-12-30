# lunco-doc

Document System foundation for LunCoSim — `Document`, `DocumentOp`, and
`DocumentHost` with built-in undo/redo. UI-free; headless-capable.

This crate defines the **shape** of canonical, mutable, observable
structured artifacts used throughout LunCoSim (Modelica models, USD
scenes, SysML blocks, missions, connection graphs). Domain crates
provide concrete implementations; apps compose them inside a Twin.

**Dependencies.** Not dependency-free: it uses `lunco-command-contracts`
for the `Mutation` / `Ack` / `Reject` envelope and `lunco-id` for operation
and document identities. It also uses `bevy_reflect` (so `DocumentId`
derives `Reflect`) and `serde` / `serde_json` (stable disk and wire formats:
journal entries, save/restore and API command payloads).
The document engine therefore remains independent from the Bevy ECS/runtime
crate; applications add the runtime integration separately.

**Unix convention.** A Document *is* a file. We do not invent a
container format — `.mo` files, `.usda` stages, `.sysml` sources
are the on-disk form of their respective Documents. Opaque binary
files (PNG, GLB, WAV) are *not* Documents; they're file references
tracked by the Twin and edited externally. See
[`10-document-system.md`](../../docs/architecture/10-document-system.md)
§ 2a for the full Document / file reference / Endpoint distinction.

## Core types

| Type | Role |
|------|------|
| [`DocumentId`] | Stable `u64` identifier for a Document (derives `Reflect`) |
| [`DocumentOp`] | Marker trait of every op type; requires `Serialize` + `DeserializeOwned` |
| [`Document`] | Per-domain trait: `id`, `generation`, `apply(op) -> inverse` |
| [`DocumentHost<D>`] | Wraps a Document + grouped undo/redo history, op-id dedup, recorder |
| [`DocumentError`] | Fallible-apply error type (`ValidationFailed` / `ReadOnly` / `Internal`) |
| [`DocumentOrigin`] | Where a doc came from (`Untitled` / `Bundled` / `File`); drives save + read-only |
| `Mutation` / `Ack` / `Reject` | Re-exported from `lunco-command-contracts` — the apply envelope (op-id, parent-gen, origin) |

### Cross-document + domain machinery

| Type | Role |
|------|------|
| [`SymbolPath`] | Opaque, domain-agnostic path into a Document (`Rocket.engine.thrust`, `/World/Rocket.translate`, …) |
| [`Resolver`] | Trait — resolve a `SymbolPath` to a domain handle inside one doc |
| [`DomainEngine`] | In-process owner of a domain's parser session; projects docs into a UI `Index`. Modelica + USD impl today |
| [`RefIndex`] | Workspace-wide cross-document reference table (defines / dependents) for rename + dangling-ref validation |
| `CompileState` / `Diagnostic` / `DiagnosticSeverity` | Unified diagnostics vocabulary |
| [`DocDiagnostics`] | One doc's compile state + diagnostics (data-only, no Bevy) |
| [`OpRecorder`] | Auto-bridge seam — installed on a host, records every apply/undo/redo `(forward, inverse)` pair into external history (Twin journal) with provenance |

The Bevy `Resource` that stores `DocDiagnostics` per `DocumentId`
(`DocumentDiagnostics`) lives in `lunco-doc-bevy`, not here.

## Minimal usage

```rust
use lunco_doc::{Document, DocumentOp, DocumentHost, DocumentError, DocumentId, Mutation};

struct Counter { id: DocumentId, value: i32, generation: u64 }

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum CounterOp { Inc(i32) }
impl DocumentOp for CounterOp {}

impl Document for Counter {
    type Op = CounterOp;
    fn id(&self) -> DocumentId { self.id }
    fn generation(&self) -> u64 { self.generation }
    fn apply(&mut self, op: CounterOp) -> Result<CounterOp, DocumentError> {
        let CounterOp::Inc(n) = op;
        self.value += n;
        self.generation += 1;
        Ok(CounterOp::Inc(-n))  // inverse op
    }
}

let mut host = DocumentHost::new(Counter {
    id: DocumentId::new(1), value: 0, generation: 0,
});
// `apply` takes a Mutation envelope; a bare op converts to a local one.
host.apply(Mutation::local(CounterOp::Inc(5))).unwrap();
assert_eq!(host.document().value, 5);
host.undo().unwrap();
assert_eq!(host.document().value, 0);
host.redo().unwrap();
assert_eq!(host.document().value, 5);
```

## Design rules for Document implementations

1. **`apply` must be all-or-nothing.** On failure, the document must be
   unchanged and the error returned. On success, mutation and
   generation-bump are atomic.
2. **Return the exact inverse.** Applying the returned op must reverse
   the change. Undo correctness depends on this invariant.
3. **Bump `generation` on every successful `apply`** — including those
   triggered by undo/redo. Views that key on generation get a fresh
   signal every time state changes.
4. **Keep ops small and composable.** Batched edits can be modeled as
   separate ops that apply sequentially; [`DocumentHost::apply_group`] makes a
   validated sequence one undo/redo unit. Large ops are harder to invert
   correctly.
5. **Validate eagerly.** Reject bad ops at `apply` entry; don't partially
   mutate then rollback.

## What this crate does NOT do

- **Bevy integration.** `DocumentHost` is a plain struct, not a `Component`.
  `lunco-doc-bevy` has the resources and events.
- **Change notification beyond generation.** A generation bump is the only
  signal.
- **Transactions across documents.** An op applies to one document.
- **Save / load.** This is the concern of each domain crate.
- **A generic text or binary document.** Domain crates define concrete types
  (`ModelicaDocument`, `UsdDocument`).
- **File references and endpoints.** See `10-document-system.md` § 2a.

Undo is our own because ops are plain data: they are stored, replayed and sent
to peers, and `apply` returns the inverse op as data. The `undo` crate puts
methods on command objects, and `yrs` / `automerge` have no typed domain ops.

## Tests

```bash
cargo test -p lunco-doc
```
