# 10 — Document System

> Status: Active · Audience: contributors touching persistence, views, or ECS projection
>
> What a Document is, how edits flow, and how the runtime follows them. Identity,
> conflicts and layers are in [16](16-document-identity-and-collaboration.md);
> the journal is in [18](18-unified-journal-and-history.md).

## 1. Why documents

Users edit, save, version and share scenes, models and scripts. The ECS world
cannot be that artifact: it is transient, and it cannot be compared in git or
opened in Dymola or Blender. So:

**Documents are the durable form of user intent. The ECS world is a projection of
the documents plus simulation state.**

## 2. Concepts

- **`Document`**: structured content of one domain. It has a process-wide
  `DocumentId`, a generation counter, and one mutation path: `apply(op)`.
- **`DocumentOp`**: a typed, serializable change. `apply` validates it, changes
  the document and returns the inverse. An op carries everything it needs.
- **`DocumentHost`**: owns one document with its undo and redo history. It has no
  Bevy, UI or view knowledge.
- **`DocumentRegistry`** (`lunco-doc-bevy`): owns the open documents of one domain.
- **View**: reads the document, compares generations, and sends edits as typed
  commands. There is no view trait. A window may hold a mirrored copy of a
  document (`DocumentHost::mirror`); its history belongs to the owning World, so
  a direct change made in the copy is lost.

Op sets live with their domain: `UsdOp` in `lunco-usd-document`, `ModelicaOp` in
`lunco-modelica-document`, `ScriptOp` in `lunco-scripting`, `SysmlOp` in `lunco-sysml`.

## 2a. Documents, file references, and endpoints

| Kind | Edited in LunCoSim? | Examples |
|---|---|---|
| **Document** | Yes, through typed ops | `.mo`, `.usda`, `.rhai`, `.sysml` |
| **File reference** | No; edited in external tools | `.png`, `.glb`, `.wav`, `.pdf` |
| **Endpoint** | No; live and remote | a Modbus device, a telemetry stream |

`FileKind::classify` in `lunco-twin` classifies files by extension.

**A document is a file in its standard format.** There is no container format.
Every file stays usable in its native tool and in git. A Twin is a folder
([13](13-twin-and-workflow.md)).

## 3. API

[`lunco-doc`](../../crates/lunco-doc/README.md) is the source. The core contract:

```rust
pub trait Document: Send + Sync + 'static {
    type Op: DocumentOp;                 // Clone + Serialize + DeserializeOwned
    fn id(&self) -> DocumentId;
    fn generation(&self) -> u64;
    fn apply(&mut self, op: Self::Op) -> Result<Self::Op, DocumentError>; // returns the inverse
}

impl<D: Document> DocumentHost<D> {
    pub fn apply(&mut self, mutation: impl Into<Mutation<D::Op>>) -> Result<Ack, Reject>;
    pub fn apply_group(&mut self, ops: impl IntoIterator<Item = D::Op>) -> Result<Ack, Reject>;
    pub fn undo(&mut self) -> Result<bool, DocumentError>;
    pub fn redo(&mut self) -> Result<bool, DocumentError>;
}
```

- **Groups are atomic.** `apply_group` prepares a private candidate and commits
  only if every op succeeds. A group of one op avoids the document clone. Domain
  documents share immutable layers between clones, so unchanged layers are not copied.
- **Prepared input.** `PreparedFileBacked` moves an immutable parse result from a
  worker into the registry, so the owner thread does not parse or deep-copy it.
  The registry still decides path identity, dirty policy, history reset and the
  commit point.
- **Fork.** `DocumentHost::fork` copies the authored state and history by value.
  `DocumentRegistry::fork` gives the copy a new id and a recorder on the same Twin
  journal. A fork is untitled until Save As, so it cannot become a second owner of a file.
- `reload_base` adopts content from an external owner without an undo entry; see [18](18-unified-journal-and-history.md).

## 4. Projection to the ECS

- A document change is projected into entities and components by its domain.
- An edit in the 3D view sends an op; the projection then updates the ECS. A live
  interaction that is not authoring uses a runtime command and changes no
  document ([50](50-usd-driven-visuals.md)).
- Lifecycle events (`DocumentOpened`, `DocumentChanged`, `DocumentSaved`,
  `DocumentClosed`) announce changes. Consumers observe them or compare
  generations; they do not poll content.

## 5. Undo and redo

- History is **per document**. Undo in a diagram does not undo a viewport move.
- One gesture is one group: a drag is one undo step.
- A new edit discards the redo branch. History is in memory and ends with the session.
- A multi-op command must use one group, or undo leaves the object half-edited.

## 6. Diagnostics

`Diagnostic` carries severity, stable code, producer, domain, URI, source range,
byte offsets, subject, remediation and related locations. `DocumentDiagnostics`
stores compile and producer channels by `DocumentId`; each channel reports the
generation it analysed.

- `GetDiagnostics {doc_id}` reads one open document. `doc_id: 0` means the active
  document when a Workspace is installed.
- `GetDiagnostics {scope}` reads the last loaded-stage or Twin result of `RunLint`.

## 7. Adding a domain

First ask whether the new thing should be a USD prim instead: a prim already is
selectable, journaled, undoable, persisted and replicated.

1. Wrap the existing parsed representation in a `Document` with a generation counter.
2. Define the smallest op set that covers the user-visible changes. Address by
   name or path, not by byte offset ([16 § 4](16-document-identity-and-collaboration.md)).
3. Validate in `apply`, not in the view or the projection. Return the exact inverse.
4. Implement `FileBacked` (load, save, dirty state) and `OpPayload` (journal).
5. Write the projection.
6. Keep the document and ops in a domain package, and views in a UI package.

## 8. Rules

1. One source of truth per artifact. A diagram is a projection of the `.mo` file.
2. Ops are the only mutation path. If an op is missing, add it.
3. Domains are independent. Cross-domain links are authored USD facts, such as a
   program prim that names a Modelica model.
4. Saving preserves meaning. Equations, parameters and structure must survive;
   formatting and comments may change on a structural rewrite.

## 9. Why our own host, not `undo`, `yrs` or `automerge`

- Ops are plain data: they serialize into the journal and the network protocol.
  `undo` puts methods on command objects.
- One `apply` computes the change and its inverse together, so they cannot drift.
- `apply` can reject. `undo` assumes success.
- `yrs` and `automerge` merge JSON-like data. They could serve text inside one
  document type; they do not replace typed domain ops.

## Open questions

- No transaction spans documents of different domains (a USD prim plus a new Modelica model).
- Mission files (`*.mission.ron`) are classified as documents but have no document type.
