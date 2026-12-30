# 16 — Document Identity, Conflicts, and Collaboration

> Status: Active (§ 7 and the marked parts of § 8 are Design) · Audience: contributors touching documents, registries, assets, or multi-user
>
> Not built: a merge step for a live collaboration layer, the reload prompt, and
> name-addressed ops for Rhai.

[`10-document-system.md`](10-document-system.md) defines what a Document is. This
page says who owns a file, what happens when two writers disagree, and how USD
layers separate the kinds of edit.

## 1. Two kinds of data

| | **Document** | **Asset** |
|---|---|---|
| examples | `.usda`, `.mo`, `.rhai` | DEM `.tif`, `.glb`, textures, HDRI |
| identity | **the path** | **content hash** |
| edited? | yes: typed ops, undo, journal | no: imported or regenerated |
| may differ from disk? | yes, on purpose (dirty) | no |
| sync | op stream | content-addressed fetch |
| stale when | disk changed under a clean document | hash mismatch |

Do not push an asset through a document registry: a heightmap has no ops, undo or
dirty state. Do not treat a `.usda` as a cached blob: it is the user's edit.

`ShaderDocument` is a document without a `DocumentOrigin`; its asset path is its key.

## 2. Identity is the path

**One file ⇒ one document.** Two ids for one path mean two undo stacks, two
journal streams, two tabs and racing saves.

`lunco_doc_bevy::DocumentRegistry<D>` owns the rule for the USD, Modelica and
SysML domains:

```rust
registry.open_file(path, source) -> (DocumentId, OpenOutcome)
```

- `OpenOutcome` is `Allocated | Refreshed | KeptDirty | KeptUnparsable`. The
  caller must handle each one. "Already open" never silently means "keep what is
  in memory".
- **Reusing the identity must not reuse the content.** Pass the bytes you just
  read, also when the file is already open.
- **The registry never reads a file.** The caller decides where bytes come from:
  local disk, or a client's replicated bytes.
- **`allocate` takes a `PathlessOrigin`** (`Untitled | Bundled`), so a
  file-backed document can only be created by `open_file`. Do not widen it.
- **Session restore uses `restore(source, origin)`**, the only path that
  reinstates a stored file origin with possibly dirty content.
- **There is no path-to-id index.** Save As rebinds origins, so an index would
  rot. Origins are the truth; scan them.
- **`DocumentOrigin::canonical_path()` does not canonicalize.** Compare with
  `lunco_doc::same_file`; `==` misses `/a/./b`, `../a/b` and symlinks.
- Check `has_pending_events` through a shared borrow before `drain_pending`.
  Draining an empty queue would trigger ECS change detection.

`DocumentId::fresh` allocates live handles for every domain from one 53-bit
generator, so they fit in JSON numbers. A closed handle is never reused.
`DocumentId::new(raw)` decodes an existing handle; it does not allocate. Session
restore maps stored handles to fresh ones.

## 3. Dirty means "memory won on purpose"

A **clean** document is a cache of the file: never trust it over disk. A **dirty**
document is the truth: the disk copy is stale. Every reload rule follows from this.

## 4. Conflict granularity is op addressing

How an op names its target decides whether two people can edit at once:

| Addressing | Example | Concurrent result |
|---|---|---|
| **name or path** | `/World/Rover` translate, `AddComponent` | merges per property; last writer wins is safe |
| **byte range** | `ModelicaOp::EditText`, `ScriptOp::EditText` | breaks when the base text moves |
| **whole file** | `ScriptOp::SetSource`, `ReplaceSource` | the last writer erases the other |

USD ops are path-addressed. Modelica is mixed. **Rhai source has no
name-addressed op, so treat a script as single-writer.**

## 5. Authored, runtime, and view layers

USD edits are non-destructive. Each edit names its target layer, and composition
resolves the result.

```
strongest
  [ @view@    ] disposable presentation; never saved or journaled
  [ @runtime@ ] local authored edits; persisted separately under .lunco/runtime
  [ @root@    ] source scene; saved to its file on explicit Save
weakest
  (ECS: continuous simulation and editor state; not a USD layer)
```

- **`@runtime@`** holds journaled typed edits, such as route points and gizmo
  transforms, that must not change the source `.usda`. When the Twin enables
  `usd.runtime_persistence`, it is written to `.lunco/runtime/<scene-path>` and
  restored before the next scene mount. Serialization runs asynchronously from
  coalesced snapshots.
- **`@view@`** holds disposable USD opinions. `ApplyUsdOps` rejects this target;
  use `ApplyUsdTransientOps`, which updates the live stage and leaves the
  sidecar, undo and journal alone. Route ribbons and drag previews are ECS
  presentation, not USD.
- The mounted scene input is `@root@` plus `@runtime@`. View operations are
  replayed onto the mounted stage after admission, so an editor preview cannot
  replace a scene recipe with presentation opinions. A restart clears them.

### Stage input and validation

- `StageRecipe` is the immutable input: root bytes, captured dependencies and an
  optional session layer. `lunco-usd-compose::open_recipe` is the one stage
  factory for documents and the runtime. A declared session without bytes is rejected.
- `DocBackedTwinScenes` holds a publication lease for that input. The loader
  rejects a result whose lease revision changed or whose document closed.
  Publishing an identical recipe keeps the current one.
- Preflight and deletion checks read the native composed stage over its admitted
  dependency closure: prim types, applied schemas, relationships, connections
  and transform order. A failed read rejects the edit.
- New references and payloads are loaded before any op of the batch is replayed
  (`UsdOp::composition_dependencies`). An incomplete closure holds that document
  generation, so physics never sees half a topology.
- The composed text preview is a read-only flattened stage. It is never the
  source for a save. A result that does not match the current generation is dropped.

## 5a. Per-tick simulation state stays in the ECS

> **Never author per-tick simulation state as a USD op.** A rover's position each
> frame belongs to Bevy and Avian; Modelica owns continuous equations. A USD
> write costs milliseconds and recomposes the stage.

Four lifetimes stay separate: source USD, journaled runtime-layer edits,
disposable view opinions, and continuous simulation state. They meet only at an
explicit checkpoint.

## 6. Asset transport and resolution

`LuncoUsdResolver` resolves USD dependency identities over the captured closure,
in memory. Bevy's asset loader reads the bytes. Composition therefore never
touches the filesystem, which is what lets it run in the browser. DEMs and meshes
cross the asset boundary ([56](56-asset-resolution-and-cache.md)).

### Dependency closure separates asset traversal from USD interpretation

A document depends on what its `subLayers`, `references`, `payload` and
asset-valued attributes name. There is one filesystem traversal,
`lunco_assets_core::transitive_file_closure*`. It owns the queue, path
normalization, bounded reads and errors, and passes raw bytes to the format
owner. `lunco-usd-compose` supplies the USD facts:

```rust
is_usd_layer(path)
layer_dependency_arcs(bytes)
```

The scenario manifest and the live scene browser call these directly. Networking
does not parse USD. A `.glb`, Modelica model, policy or texture is a leaf of the
closure once USD declares it. Stage pre-fetch is a separate asynchronous
`AssetServer` operation.

Every call takes `FileClosureLimits`: by default 4096 paths, 16 MiB per document
and 64 MiB of document source in total. Limits must be positive. Unreadable
documents, parse failures and budget overflow reject the operation; a missing
non-document leaf stays an explicit path. The limits do not bound binary payload
sizes. A host failure sets `NetStatus.last_error` and raises the
`scenario-manifest-preparation-failed` diagnostic for the still-active Twin.

## 7. Collaboration

**Two planes that must stay separate:**

| Plane | What | Lives in | Replicated by |
|---|---|---|---|
| **authoring** | who moved the rover's spawn point | USD documents | journal entries, merged by identity ([18](18-unified-journal-and-history.md)) |
| **simulation** | where the rover is this tick | ECS | host snapshots and client prediction ([sync architecture](../../crates/lunco-networking/SYNC_ARCHITECTURE.md)) |

Do not unify them as "everything is a USD op". That puts a per-tick write on a
data model whose writes cost milliseconds.

**Target (Design), after Omniverse Nucleus:** session edits land in a live layer,
not in the original; conflicts resolve per property with last writer wins; one
person ends the session and merges the live layer down; presence is a per-user
layer that is never merged. A user can already follow another user's camera with
`FollowUserView`.

## 8. Disk changes and reload policy

A code editor reloads a changed clean file silently. A 3D authoring tool never
does, because a reload restarts composition, selection and running state.

| Situation | Behaviour |
|---|---|
| user opens the file or Twin again, document clean | refresh from disk |
| same, document **dirty** or file unparsable | keep memory; show a status message |
| file changed on disk while open | show a status message; **never auto-reload** |
| client | no file; edits arrive through the journal |

- **Detection is generic, policy is separate.** `DocumentRegistry` records the
  modification time of each file a document watches, its own and its
  dependencies. `stale_docs()` returns documents with a newer file. A vanished
  file is not stale.
- **Call `note_saved(id)` after every save**, or the app's own write looks like
  an outside edit.
- `badge_externally_changed_usd_docs` reports a stale USD document once, and
  again after the file synchronizes and changes again.
- `DiscardDocument` is the explicit "revert to file". It also clears undo history.
  OpenUSD's own `SdfLayer::Reload()` discards unsaved edits, so keeping dirty
  content is LunCoSim policy, not USD behaviour.

**Design:** a *Keep mine / Revert to file* prompt for a dirty re-open; showing
the active edit target and the sidecar's save state beside the active tool.

## 9. Limitations

- Staleness uses file times, not content hashes, so `touch` flags a file. The
  USD resolver has no modification time to report, by design (§ 6). A generic
  registry must never call a USD resolver.
- Pointer gestures have no single owner. The Rhai router arbitrates route editing
  and selection; spawn, terrain, attachment, possession, camera and gizmo tools
  still consume input in the engine.

## 10. Before you add a document type

Ask whether it should be a prim. A prim is selectable, draggable, deletable,
journaled, undoable, persisted and replicated already. Routes are prims for this
reason. A document type gets only what `FileBacked` gives, and it needs an answer
on op addressing (§ 4) before two people can edit it.
