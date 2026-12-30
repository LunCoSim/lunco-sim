# Efficiency and Maintainability

> Status: Active · Audience: all contributors who add derived data, caches, ports or hashes
>
> **Separate structure from state. Put each derived value at the cheapest correct tier.
> Invalidate on change, never on a clock.**

## 1. Choose a tier

| | Changes every tick | Changes on a structure edit | Almost never changes |
|---|---|---|---|
| cheap | compute it | keep it in RAM | compute at load |
| expensive | irreducible simulation | compiled resource, rebuilt on change | content-addressed disk cache |

| Tier | Mechanism | Example |
|---|---|---|
| 1. RAM memo | component or `Local`, refreshed on change | USD animation plan |
| 2. Change-compiled | `RebuildOnChange` in `lunco-core/src/derived.rs` | `CompiledWiring` |
| 3. Disk | `lunco_precompute::bake_or_load` | terrain tiles |

`RebuildOnChange<Source, Value>` also detects changes in exclusive systems, where the normal
change filters do not exist. If a system recomputes structure at every step, use it.

The list of caches, their limits, and what must never be cached are in
[caching and precompute](caching-and-precompute-strategy.md).

## 2. Structure or state

**An input is structure if it is part of the cache key. Everything else is state** and is written
directly to a uniform, transform or port.

- Decide this per artifact. The Sun is state for a panel's glint and structure for a baked
  shadow map.
- Put structural fields in their own component, so `Changed<T>` alone starts the rebuild.
- Quantize a continuous structural input, such as dust, so that the key changes in steps.
- Bake once when an interactive edit settles, not on every slider move.

## 3. Rules for derived artifacts

1. **Store local geometry, never world transforms.** The floating origin moves; place the
   artifact when you apply it.
2. **Physics must not depend on a late or cached artifact.** Hold the simulation until required
   colliders are present. A warm and a cold cache must give the same simulation.
3. **Stamp each request with the source's generation** and drop the result when the source
   changed meanwhile.
4. **Build keys from integers and content**: tile node, level, content after edits, format
   version. World positions as floats give different keys near tile borders.
5. Terrain is not constant. Craters, tools and USD edits change it; use the edited content.
6. Something that depends on time or the Sun has time in its key, quantized.
7. Limit every tier by bytes.
8. In the browser, all queues share the main thread, so the time budget is global.
9. A disk cache helps the second visit, not the first. New terrain needs a budget and
   asynchronous work.
10. Key from authored USD state, not from live simulation values. A generation must pass
    through every level: USD layer, projection, artifact.

There is no generic queue for asynchronous bakes, on purpose; owners use a `Task` component.

---

## Substrate B — `lunco-precompute`, the content-addressed cache (tier 3)

Implement `Bake` (`NAMESPACE`, `key`, `bake`, `store`, `load`) and call
`bake_or_load(&bake, root)`. The same input gives the same key, so a result is found again
without coordination.

- `key()` covers everything that `bake()` reads. Fold a format version first.
- Only pure functions. **Never store solver or integrator output**, or anything that depends on
  a clock.
- A failed write costs only another bake.
- `root` comes from the caller (`lunco_assets_core::cache_dir()`).

---

## Substrate C — `Mobility`, the structure/volatility classifier

`lunco_core::Mobility` (`Static`, `Kinematic`, `Dynamic`) is what a body is **meant** to be.
Avian's `RigidBody` is what it is **now**. They differ while joints settle: a dynamic body starts
as `Kinematic` for a moment.

- Read `Mobility` for intent, such as prediction eligibility. Do not read `RigidBody` for it.
- The USD path (`lunco-usd-avian`) sets both. For a body that only declares `Mobility`,
  `project_mobility_to_rigid_body` adds the `RigidBody`. It never changes a body that has one.
- Changing mobility at runtime is not supported.

---

## Substrate D — Ports: resolve once, exchange by slot

Names are the public identity. The hot path uses slots, like FMI value references.

- `PortRegistry` asks its backends in a fixed order; **the first owner of a name wins, also when it
  has no sample or no slot.** Later backends never hide it, and there is no second lookup when a
  slot fails.
- `CompiledWiring` resolves every endpoint once and rebuilds when a connection or
  `PortTopologyRevision` changes. **A backend must publish each change of its port set** through
  that revision. New values do not change it.
- A source is sampled once per communication point. Contributions add up in authored order, never
  in hash-table order.
- Batch writes are checked completely before anything is written.
- Inputs and outputs with the same name on one entity stay separate. A write-only input exists even
  though it reads nothing.
- Slots are process-local. Never save them or send them.
- Register all backends in plugin `build`, before the first lookup.
- A new backend implements the slot methods of `PortBackend`. Dynamic ports use `PortMap<T>`, which
  never reuses a slot for another name.

The port contract is in [co-simulation](22-domain-cosim.md) and `lunco_port_core::ports`.

---

## Substrate E — `lunco-hash`, one hashing primitive

| Tier | Use for | Do not use for |
|---|---|---|
| `Fnv1a`, `fnv1a64` | change checks, local cache keys, entity identity | content from others; it does not resist collisions |
| `content::cid` (feature `cid`) | bytes that leave the process or are checked by others | per-frame checks; SHA-256 is slow and needs serialized bytes |

- **Do not use `DefaultHasher` for anything that is stored.** Its algorithm may change.
- `write_u64` folds numbers for cache keys. `write_bytes` is byte-wise.
- **`write_bytes` and `fnv1a64` are part of the network identity.** Changing them breaks agreement
  between peers; the reference copy in `crates/lunco-networking/proto-tests` must change with them.
- A CID is CIDv1 raw with SHA-256, the same as `ipfs add --raw-leaves --cid-version 1`.
