# Caching and precompute strategy

> Status: Active · Audience: contributors adding or changing a cache

Compute each deterministic thing at most once: keep it in RAM within a session, and on disk across
sessions when a bake costs more than a load. [`efficiency-and-maintainability.md`](efficiency-and-maintainability.md)
owns the tier ladder, the `lunco-precompute` API (Substrate B), the `Mobility` label (Substrate C)
and the two hash tiers (Substrate E). This page states what may be cached, which caches exist, how
the disk cache is bounded, and what must never be cached.

## 1. When a cache is correct

```
                 inputs change never/rarely      inputs change every tick
 expensive   →   DISK cache (content-addressed)   memoize + dirty flag (RAM)
 cheap       →   compute at load, keep in RAM     just compute it
```

1. The output must be a pure function of its declared inputs. Find the complete input set first.
2. Key the entry on a hash of those inputs. Fold a format version first, and bump it when the
   producer changes.
3. Define the invalidation together with the lookup. A cache that stores a miss (`Option<V>`) needs
   a shared invalidation signal from its owner. Do not add a cache before you can name that signal.
4. Use a fast non-cryptographic hash for change detection and local keys. Use the SHA-256 CID from
   `lunco-hash` only for bytes that leave the process.
5. Store binary artifacts as binary, not JSON.

There is no generic cache crate, on purpose. A `HashMap<K, Task>` cannot represent the entity-keyed
tasks, generation guards and in-flight budgets that the owners need. For asynchronous work use the
ECS idiom: a `Task` component on the entity and `Without<TheTask>` in the query that starts it.

## 2. The caches that exist

| Cache | Owner | Kept in |
|---|---|---|
| Terrain tiles, relief chunks, derived maps, regolith detail | `lunco-terrain-surface` and `lunco-terrain-bake`, through `lunco_precompute::bake_or_load` | Disk; OPFS for the browser's DEM worker |
| Streamed tile meshes and materials | `LodMeshCache` in `lunco-terrain-surface/src/stream_viz.rs` | RAM |
| Shared materials for `PbrLook` and `ShaderLook` | `LookCache` in `lunco-render-bevy/src/look_cache.rs`. The key covers material state only; intent such as `PbrLook.no_shadow_cast` stays in ECS markers | RAM |
| Compiled Modelica DAEs | `lunco-modelica-worker`; see [Modelica architecture](20-domain-modelica.md) for identity and budgets. Each participant still gets its own solver session | RAM, and disk on native |
| Parsed Modelica libraries | `lunco-modelica-library` (`parsed-library-v3.bin`) and Rumoca's parsed-file cache | Disk |
| Memos derived from Modelica source | `SourceMemo` in `lunco-modelica-ast`. `invalidate_source_memos()` drops all of them, negative answers included | RAM |
| Port names resolved to handles | `ResolvedPort` in `lunco-port-core` | RAM |
| Processed assets | `lunco-assets-datasets`; see [artifact processing](asset-processing.md#content-cache-policy) | Disk |
| Downloads and mounted assets | [Asset resolution and cache](56-asset-resolution-and-cache.md) | Disk |
| Scenario revisions from a server | [Revision cache and catalog](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#revision-cache-and-catalog) | Disk or OPFS |

In a browser page the synchronous `lunco_storage::read_file_sync` and `write_file_sync` use
`localStorage`, not OPFS. A cache there must use the asynchronous `lunco_storage::opfs_blob`.
`OpfsStorage` holds values that are not `Send`, so it does not implement the `Storage` trait.

## 3. Size limit and retention (native)

`lunco-precompute`'s `retention` module bounds everything stored through
`bake_or_load`. The owner of the namespaces sets one `CacheLimit` over all of
them; `lunco-terrain-surface` does so for `terrain/tiles`,
`terrain/relief-chunks`, `terrain/derived` and `terrain/regolith` from the user
setting `cache.computed_terrain_max_mib` (4 GiB by default; Settings → Data &
libraries → Disk cache). A new `Bake` namespace must be added to that list.

- **Order.** The least recently used entry goes first. Recency is the newest
  modification time of an entry's files; a load refreshes it when it is more
  than an hour old. Access times are not used: mount options and backups change
  them.
- **When.** On a background thread at start, when the limit changes, and after
  this process stored a sixteenth of the limit. No frame or bake waits for it.
- **How far.** A sweep above the limit removes entries down to 80% of it, so
  sweeps stay rare.
- **Sharing.** One process sweeps at a time under the cache root's
  `.cache-lock`; the others skip. An entry used after it was measured is kept.
  A process that loses an entry computes it again.
- **Scope.** Only directories named by an entry key inside the listed
  namespaces are measured or removed. Downloads in the same tree are not.

**What is stored.** `Bake::WORTH_STORING` leaves out bakes that are as quick as a
load. For tiles it is 4 ms: plain and cratered ground bakes in 1 to 2 ms, a load
takes about 0.7 ms, and synthesized detail or regional terrain takes 6 to 18 ms.
A store does not wait for the disk (`FileStorage::write_cache_file`), because the
finished tile would wait for the flush.

Entries of an older format or key have no reader, so they age out by the same
rule. Blobs are zstd frames with a checksum,
which makes a damaged file a miss.

**Keys cover the whole surface.** A tile key folds `SurfaceOracle::surface_key`,
so an edit gives every tile of that terrain a new key. Keys that cover only a
tile's own inputs would save about 5% of the bytes and would show stale ground if
they missed one input.

## 4. What must not be cached (determinism firewall)

The live simulation feeds client prediction and replication.

- **Do not reorder or defer port reads.** `ControlDacSet` runs before propagation, which prevents a
  one-tick skew between host and client. A cache that changes when a port is read, or lets two
  writers drive one input, brings that skew back.
- **Do not skip a Modelica step because its inputs did not change.** The model integrates: its state
  advances under constant input.
- **Never store integrator or solver output as an artifact.** It is state, not a function of a
  hashable input.
- **Keep simulation math in `f64`.** Quantized positions are a wire format. Do not feed them back
  into a computation.

## 5. Not cached yet

Measure first; these are candidates, not commitments.

- **Horizon height field.** `start_horizon_bakes` in `lunco-environment/src/horizon.rs` bakes it again
  every session. A key needs the mesh or DEM hash and the resolution.
- **USD projection plans.** `lunco-usd-bevy-stage/src/projection_plan.rs` builds them on the loader
  worker. A disk entry would need the content identity of every root and session layer and the schema
  version, and a runtime edit must invalidate it.
- **Obstacle fields.** They follow from the specification and the seed. The seed is what travels to
  clients.
- **Two scenarios with the same file.** Received files are stored by scenario, revision and path, so
  equal bytes are stored twice.
- **Browser store.** The `precompute/` tree in OPFS has no size limit.
