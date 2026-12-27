# 39 — Migration Plan: USD-Native Core

> Status: Design · Audience: engineers working the USD-native migration
>
> An **active** plan — delete this doc when the last phase lands. It sequences
the remaining USD-native work defined by doc **38** (domains-as-packages /
standards / naming), which carries the thesis.
Constraint: **no legacy to preserve** — every step is a clean cutover-with-verify, one canonical form, no
back-compat shims.

> **Thesis (doc 38 §12):** `core = openusd (structure, mostly already there) + projection (USD→ECS) +
> runtime (solvers + PortRegistry value plane)`. This plan deletes the bespoke *middle* (parallel
> wiring/port/identity conventions) and moves the structure plane onto USD-native mechanisms the
> `openusd` crate already implements. The 60 Hz co-sim exchange loop is **never** in a diff.

## How to read this

Phases are **dependency-ordered**; within a phase, PRs are independent unless noted. Source-of-truth
sections in doc 38 are cited. Legend: 🟢 low risk / no behavior change · 🟡 behavior change,
verifiable · 🔴 needs an `openusd` contribution. Items already in place are marked **[in place]** with a
one-line statement of what exists; everything else is remaining work.

**Foundation already in place.** The canonical-stage substrate this plan targets has landed: a live
`CanonicalStage` reads the composed `openusd::Stage` directly through a generic `UsdRead` seam
(`lunco-usd-bevy-core/{canonical,read,view}.rs`), and both readers surface `connectionPaths`. The journal /
sync / hooks / RBAC / ports substrate Phases 2/5 build on also exists in the base: domain-scoped op replay
(`journal_plane::domain_ops_after`), the scripted merge-policy hook, machine-unique `AuthorTag` authors,
`ApplyUsdOp`→journal `EntryKind::Op{domain:Usd}`, `SetPorts`, `lunco-hash`. So the migration is now the
encoding switch + moving derivation onto the reconcile, not a reader rewrite.

---

## Phase 0 — Warm-ups (independent, parallel, ~no behavior change) 🟢

Prove the "adopt USD-standard spelling" muscle on the safest items. All tier-1 promotions (doc 38 §14.7).

- **P0.1 — `lunco:name`/`description` → `displayName` + `UsdUISceneGraphPrimAPI`.** `openusd` already has
  `SceneGraphPrimAPI` (`ui:displayName`/`ui:displayGroup`) + prim `displayName` metadata. *Verify:* names
  still render in browser/inspector. *Unblocks:* nothing; pure win.
- **P0.2 — `lunco:layer`/render-selection → `UsdCollectionAPI` + `UsdGeomImageable.purpose`/`visibility`.**
  `openusd` has `usd/collection.rs`. *Verify:* grouping/visibility behavior unchanged.
- **P0.3 — Author `kind` as a model hierarchy.** `kind="assembly"` on a composed vehicle, structure or scene
  root; `kind="component"` on the root of a reusable part file (doc 38 §8.4/§A6). USD counts these prims as
  models only when every ancestor is a `group` or an `assembly`, so an assembly that holds components needs
  the chain between them:
  - a prim that only groups models (a mount, a rocker, a route) authors `kind="group"`;
  - a part referenced inside a `component` is a `subcomponent`: the referencing prim authors
    `kind="subcomponent"`, which is stronger than the `component` of the part file;
  - a prim that holds no model needs no `kind`.

  The lint rule `kind-outside-model-hierarchy` reports each prim that breaks the chain. The shipped layers
  have 303 such prims in 126 layers, counted by the strongest layer that authors the prim (148 without a
  kind, 117 of kind `component`, 38 of kind `subcomponent`); 81 of the layers are test scenes and fixtures.
  Repair the part files and rovers first, because their scenes repeat the finding.
  `kind` starts no behaviour, but three readers use it: the kind that entity queries report, the explode
  preview (needs `assembly`) and `vehicle-part-collision-contract` (an `assembly` that is a rigid body). Keep
  `assembly` on vehicle roots. *Verify:* the lint rule is silent on the repaired layer.
- **P0.4 [in place] — Rename `lunco:scale` → `lunco:factor`** (SSP term; doc 38 §14.1). The shipped
  assets and reader use `lunco:factor` with no legacy `lunco:scale` path; `lunco:offset` remains. Wiring
  math is covered by the factor/offset derivation tests. *Unblocks:* Phase 1 naming.
- **P0.5 — No shape under a shape.** New parts put their shapes side by side under one `Xform`; the lint rule
  `shape-under-shape` reports the others. A wheel prim is the recorded deviation (doc 21, *Standard schema
  support boundaries*): it stays a `Cylinder` until `authored_wheel_collider` reads the collider from a child.
  Moving the shipped parts changes prim paths, so it is one change per part with the references, overs,
  material bindings, joint relationships and Rhai paths that name it. *Verify:* the lint rule and the stock
  OpenUSD check are silent, and the part's own scene test passes.

**Phase 0 done when:** five PRs merged, no behavior delta, team has seen a standard-schema adoption land.

---

## Phase 1 — The connections cutover (the crux; doc 38 §13) 🔴🟡

USD is the main representation, so three hard requirements shape P1: **(1) full migration, no legacy** —
`connectionPaths` becomes the *only* wiring encoding; **(2) the migrated code must be fast** — the hot loop
stays by-slot and the projection must be change-driven, never a rescan; **(3) every sim change is journaled
+ distributed** — the *only* way a connection changes is a `UsdOp` that rides the journal to all peers.
These three collapse into one pipeline rather than a bolt-on projector.

**The one pipeline (nothing else may mutate wiring):**

```
edit ─► UsdOp::SetConnection            ◄─ the ONLY authoring path (no ECS-side wiring)
     ─► journal EntryKind::Op{Usd} ─► networking domain_ops_after ─► every peer applies
     ─► CanonicalStage openusd sink ─► RawStageChange { resynced, info_changed }
     ─► project_stage_changes (live_consume.rs) drains ─► reconcile:
            • structural (resynced)      : spawn/despawn prim entities        [exists]
            • connections (info_changed) : re-derive SimConnection edges       [NEW — P1.3]
     ─► RebuildOnChange<SimConnection, CompiledWiring> ─► ResolvedPort slots  [unchanged]
     ─► propagate_connections — by-slot hot loop                              [unchanged]
```

**Representation invariant:** USD `connectionPaths` is the **sole authored truth**. `SimConnection` and
`CompiledWiring` become **pure derived caches**, rebuilt incrementally from the change stream — *never*
authored directly. That is "USD is the main representation" made real for wiring, and it is what makes the
system deterministic across peers: replaying the same journaled op on any peer re-fires the same sink →
same reconcile → same `SimConnection` → same `CompiledWiring`. The current design (an ECS marker-query that
spawns `SimConnection` directly from parsed attrs at load) **bypasses the journal — that is exactly the
legacy to delete**, not merely the string encodings.

Read-source migration is already in place: runtime producers use the shared composed-reader contract, with
the worker-produced `UsdStageProjectionPlan` for initial materialisation and the live `StageView` only after
an authored generation exists. `read.rs` folds relationship targets and `.connect` connections into
`rel_target()`. The reconcile therefore reads one authoritative surface in both phases without opening a
live stage on the UI thread.

- **P1.0 [in place] — `UsdOp::SetConnection`, the sole authoring op.** Variant
  `SetConnection { edit_target, path, name, type_name, sources: Vec<String> }` in `lunco-usd-document`;
  apply = `require_prim_anywhere` → parse `sources`→`SdfPath` → `stage.create_attribute(path.name, type_name)`
  → `set_connections(...)` (explicit `connectionPaths` list-op; **empty `sources` = clear**).
  `ApplyUsdOp{doc_id,parent_gen,op:UsdOp}` is generic → auto-dispatches via API/MCP/rhai, records as `EntryKind::Op{domain:Usd}`
  → journaled and distributed. Satisfies requirement (3) at the authoring end.
- **P1.1 [in place] — Connections survive composition + read through the shared composed reader.**
  `StageView::rel_target` folds relationship targets and `.connect` uniformly; both the live `StageView`
  and worker-produced `UsdStageProjectionPlan` surface the same composed connections.
- **P1.1b [in place] — `UsdRead::connections(prim, name) -> Vec<String>` (all sources).** `rel_target()`
  returns only the first target; the derivation needs **every** source on a fan-in `inputs:` attr, so
  `connections()` returns the full list on both impls (`StageView`: `prim.attribute(name).connections()`;
  `sdf::Data`: the `connectionPaths` `PathListOp` items).
- **P1.2 🟡 — Ports become `inputs:`/`outputs:` attributes** on component prims. Attr base name = the
  `PortRegistry`/Modelica-output/avian-input name (one name, two planes) — already true for `netForce`,
  `force_y`. *Verify:* `PortRegistry` resolves the same names.
- **P1.2b [in place] — Transform metadata (SSP `LinearTransformation`).** `connectionPaths` carries the edge,
  not its factor/offset, so `rewire_usd_connections` reads `lunco:factor:<port>` (default 1.0) +
  `lunco:offset:<port>` (default 0.0) on the **sink** prim, keyed by the consuming port — each input owns its
  own scaling. The derived `SimConnection` takes `scale`/`offset` from these; the hot loop propagates
  `src*factor+offset` unchanged. Sibling-attr encoding (not attribute metadata) so it reads through the
  precision-tolerant `UsdRead::real`; this also completes the `lunco:scale`→`lunco:factor` rename. Covered by
  `rewire_applies_factor_and_offset` (double-authored) and `rewire_reads_float_authored_transform` (the
  float-authored case a strict `double` read would silently drop). *Fan-in note:* factor is per-input, so a
  multi-source input shares one transform — per-source factors would need per-list-element metadata (deferred;
  no current asset needs it, all migrated wires are identity).
- **P1.3 [in place] — cached connection derivation and differential reconciliation.** `rewire_usd_connections`
  reconciles the derived `SimConnection` set from native `connectionPaths` on endpoint-contract/identity
  observer invalidation or a live edit (`UsdWiringDirty`). Its run condition reads that latch rather than
  polling the endpoint population with `Added<T>` filters. Immutable endpoint facts and Modelica
  membership are cached by stage, canonical generation, and instance identity; a live edit selects its
  new canonical generation. Each reconciliation checks current endpoint availability, but unchanged edges
  retain their entity and binding state; only changed or removed edges are replaced through normal
  lifecycle observers. Fan-in remains one runtime edge per resolved source, and `propagate` sums them.
  Scene teardown clears the cache. The hot loop (`RebuildOnChange` → `CompiledWiring` →
  `propagate_connections` by-slot) and `SimConnection` shape are unchanged.
  `usd_connection_mechanics.rs` covers load derivation, clear, affine factors, and retention of an unchanged
  bound edge when an unrelated endpoint arrives. Production Rhai scenarios exercise asset-specific authored
  edges through `QueryUsdPrim` and `GeneratedModelicaSource`.
- **P1.4 🟡 — Every asset authors its wiring as `connectionPaths`** (via `SetConnection`, so the authoring is
  journaled), and **no code path spawns a `SimConnection` outside the reconcile** (the bypass of requirement 3).
  One canonical form, no shim.
- **P1.5 [in place] — `PortType` / `port_type` / `classify` deleted entirely.** The tag was cosmetic: it fed
  only the port API's `"kind"` field, which had **zero** programmatic consumers (no UI, rhai, MCP, or
  connection-validation branch read it), and it was not even reliable — `classify(name)`, a lossy name
  heuristic, disagreed with the explicit const-table tags in 5 groups. So the whole taxonomy is gone: the
  `port_type` field is removed from `PortRef`/`SimPort`/`AvianPort` (and its const-table literals), `classify()`
  is deleted, and `port_to_json` no longer emits `"kind"`. Adding a new domain needs no core edit. If a real
  consumer ever needs a port's domain, it should be an authored USD attribute/token, not a name heuristic or a
  closed enum. (Kept: the unrelated Modelica connector-type `ComponentPort.port_type`, which carries
  "Pin"/"Flange" for diagram rendering.)

**Phase 1 done when:** `connectionPaths` is the *only* wiring encoding; a connection changes **only** via
`UsdOp::SetConnection` → journal → networking → reconcile (no ECS-side authoring survives); `SimConnection` and
`CompiledWiring` are derived-only, rebuilt incrementally; `propagate.rs`/`CompiledWiring`/`ResolvedPort` and the
by-slot hot loop are untouched; two peers converge on identical wiring from replayed ops.

---

## Phase 2 — Identity becomes real & standard (doc 38 §A5, §14.2, §14.7) 🔴🟡

- **P2.1 🔴 — Promote `LunCo*API` to real codeless applied schemas.** Collapse the four dead role-APIs
  (`LunCoPowerComponentAPI`/`PowerDistributionAPI`/`ActuatorAPI`/`MobilityComponentAPI`) into **domain**
  schemas `LunCoElectricalAPI`/`ThermalAPI`/`CommsAPI` (**multi-apply**), with component **role** as an
  attribute/`kind`, not a schema-per-role (doc 38 §14.7). The native schema
  registry registers standard and generated project declarations.
  *Verify:* `has_api_schema` gates dispatch.
- **P2.2 🟡 — Gate on applied schema, never a heuristic** (`cosim.rs`). Identity = "this prim binds a program
  and declares ports" — read off `LunCoProgramAPI`/the prim's `info:*` properties and the domain schema, not off the shape of
  an attribute value.
- **P2.3 🟡 — Keep the binding neutral:** a program names its source (`info:sourceAsset`, plus
  `:subIdentifier` when the file holds several definitions) and the engine follows the extension —
  `modelica|python|rhai|fmu` is never a second attribute, because role is not declarable (the same `.py` is a
  plant on one prim and a script on the next). This is a **SysML allocation** and the USD+FMI convergence hook
  (doc 38 §14.2, §14.5, §A10). *Verify:* the binding resolves identically across every backend.

**Phase 2 done when:** domain identity is a load-bearing applied schema; the binding is one neutral
`info:*` allocation.

---

## Phase 3 — Domain params & standard-schema adoption (doc 38 §14.3, §14.7) 🟡

Mostly independent of Phases 1–2; can interleave.

- **P3.1 — Fold EPS/motor params into model parameters.** `lunco:voltage`/`capacity`/`resistance`/
  `torqueConstant`/… are the bound program's parameters (FMI parameter / SysML attribute): a parameter is an
  `inputs:` port with a constant instead of a connection (`double inputs:R = 1.2`). Use the MSL class's own name
  where it exists (`R`, …). Drop bespoke duplicates.
- **P3.2 — Camera → `UsdGeomCamera`; lights → `UsdLux`; sensors → mirror Isaac shapes** (doc 38 §8.5).
  Keep camera behavior in Rhai over the generic command surface; do not add a
  USD camera-mode field. *Verify:* camera/light/sensor behavior unchanged.
- **P3.4 — Lean placeholder/asset resolution on USD payloads + Ar;** `assetMode` and the authored
  `payload`/`references` arc
  shrink to a thin runtime cache (doc 38 §14.7).

**Phase 3 done when:** params are typed attributes/model parameters; camera/light/sensor use standard (or
Isaac-mirrored) schemas.

---

## Phase 4 — Generic graph editor over USD (doc 38 §4, §A4, §A7) 🟡

Depends on Phase 1 (connections exist to edit).

- **P4.1 — `DomainDescriptor` trait + open `DomainRegistry`** (model on `DocumentKindRegistry`);
  **re-express the existing Modelica editor as the first descriptor** — pure refactor of the four
  Modelica-locked canvas free-functions (palette, `project→Scene`, `SceneEvent→ops`, connection-rule) into
  descriptor slots. *Verify:* Modelica canvas behaves identically.
- **P4.2 — USD-graph canvas adapter:** `USD stage → Scene` (prims→nodes, `inputs:`/`outputs:`→ports,
  connections→edges) + `SceneEvent → Vec<UsdOp>` (`EdgeCreated`→author connection, `NodeMoved`→
  `ui:nodegraph:node:pos` via `UsdUINodeGraphNodeAPI`), through journaled `ApplyUsdOp`. *Verify:* editing a
  USD electrical graph round-trips to the stage.
- **P4.3 🔴 — `ConnectableAPIBehavior` per domain** for connection legality (fills the canvas greenfield,
  `tool.rs:14`). *Risk:* `openusd` lacks the behavior-plugin registry — implement a lightweight per-domain
  rule hook (rhai/descriptor) instead of the full pxr plugin.

**Phase 4 done when:** one canvas edits Modelica *and* USD domain graphs, driven by descriptors; layout in
`NodeGraphNodeAPI`.

---

## Phase 5 — Model synthesis (doc 37) 🟡

Depends on Phase 1 (the connection graph is the synthesizer's input) + Phase 2 (domain identity). **The
runtime substrate this phase assumes is already in the `usd` base** (doc 37 §8): `journal_plane`
domain-op selection + scripted merge-policy hook + machine-unique `AuthorTag` + `ApplyUsdOp`→journal — so
"synthesis rides the journal + `AuthorTag::for_tool("synth")` + `rbac.authorize`" needs no new plumbing.

- **P5.1 — Spike:** author one real `connect()`-based generated network (battery + bus + 2 loads),
  `compile_str` → confirm it steps to correct bus voltage/currents (doc 37 §7, §6 caveat: no test proves
  MSL-electrical numeric sim yet). Decide MSL-import vs self-contained on cold-compile feel.
- **P5.2 [in place] — Netlist-from-USD synthesizer + `SynthesizerRegistry`** (rhai policy + Rust
  primitives + hooks; doc 37 §3, §8): `DomainSynthesizer` implementations are selected by the authored
  `lunco:synthesizer` token, the default acausal network and actuator-wrench implementations are registered,
  and `register_hook_synthesizer` provides the authored-policy seam without replacing an existing typed
  domain owner. A hook receives Rust-owned composed network facts and returns the generated Modelica
  source, its explicit unit merge, and diagram placements; it never re-reads USD. The result is validated
  against the composed member set and public boundary before projection.
- **P5.3 [in place] — Enforce the two-level rule** (doc 37 §1): acausal within a `.mo`, causal across via
  connections. The registered acausal synthesizer emits disconnected graph units below one runtime root;
  the unit boundary does not create a second ECS participant or a second wiring path.

**Phase 5 status:** the runtime registry, composed-graph reader, deterministic unit partition, and
hook-backed authored synthesizer are in place. The remaining P5.1 item is a fresh production numeric
acceptance of an MSL electrical network and its cold-compile budget; that is validation, not another
projection architecture.

---

## Phase 6 — Connectivity rides on top (doc 49) 🟢 / Sky (doc 36 §2) 🟡

Depends on Phases 1–2 (ports/connections/identity) + optionally 5 (electrical draw).

- **P6.1–P6.3 — DONE, but not as a comms feature.** There is no comms crate, no comms component and no
  comms vocabulary: connectivity landed as a **generic link kernel** in `lunco-celestial-spatial`
  (the render-independent `LinkNode`/`LinkState` contracts live in
  `lunco-celestial-spatial-core`; the runtime owns cadence-gated geometry: range + elevation + body
  occlusion + terrain LOS),
  with the verdict behind the language-neutral `link.connected` hook and routing authored in rhai over
  the `query("Links")` snapshot. The USD vocabulary is `lunco:linkNode` / `lunco:link:*`. See
  `49-connectivity-link-kernel.md`. A comms *domain* (link budget, `CommsLink.mo`, margin validation) is
  authored content on top of that kernel — the domain-package shape of doc 38 — and remains open work.
- **P6.4 — Sky:** author a procedural camera background as an `Xform` with
  `LunCoProceduralSkyAPI` and a standard `UsdShade` material binding;
  project it to the render-free `ProceduralSkybox` intent and draw it through
  the fullscreen background pass. Use `UsdLuxDomeLight` separately for
  textured environment lighting.

---

## Cross-cutting: `openusd` contributions (the only work that leaves our repo) 🔴

The right home for standard-shaped library gaps (doc 38 §12.4). In dependency order:
1. **`connectionPaths` through flatten** — **in place**; no longer a required contribution.
2. **`UsdOp::SetConnection`** (P1.0) — **in place, in our repo** (`lunco-usd-core`), not `openusd`: a typed
   journal op so connection edits replicate finely instead of via `ReplaceSource`.
3. **Codeless applied-schema registry** (P2.1) — **in place** through `openusd-build` and the native registry.
4. **`ConnectableAPIBehavior` mechanism** (P4.3) — optional; rhai rules suffice interim.

Everything else our adopt-plan needs (attr connections + `ConnectionGraph`, UsdShade `Connectable`,
`kind`, `NodeGraphNodeAPI`, collections, apiSchemas author/read/multi-apply, `UsdPhysics`) **already works
in `openusd` 0.8** (doc 38 §12.2) — adoption is deletion on our side, not implementation.

---

## Federation seams (track, don't build now; doc 38 §11)

- **SPICE → USD xforms** — already done (`lunco-celestial` semantics with the
  `lunco-celestial-spatial` scene adapter); carry NAIF ids as prim metadata.
- **USD+FMI** — the one live convergence; `info:*` (P2.3) is the hook. Track AOUSD; doc 37 already
  implements the pattern (candidate to contribute).
- **SysML v2 API → USD projection** — future; the naming (part/port/connection/flow/allocation, doc 38 §14.5)
  makes it near-mechanical when built.
- **XTCE/PUS** — telemetry refs as port metadata, not USD-owned.

---

## Sequencing summary & critical path

```
CanonicalStage + connectionPaths + P1.0 SetConnection  [in place]
P0 (warm-ups, parallel) ───────────────────────────────────────► P1 (connections cutover) ─┬─► P4 (graph editor)
                          P2 (identity) ─────────────────────────────────────────────────────┼─► P5 ─► P6 (comms)
                          P3 (params/schemas, parallel) ─────────────────────────────────────┘
```

- **Critical path:** the remaining P1 work is **P1.2 (ports as `inputs:`/`outputs:` attrs)** → **P1.4 (asset
  migration + legacy deletes)**; the reader, `SetConnection` op, and derivation-on-reconcile (P1.0/P1.1/P1.3)
  are already in place and use the prepared/live reader selected by the canonical generation.
- **Parallelizable now:** P0 and P3 run independently of the P1 tail.
- **Guardrail:** the co-sim `propagate.rs` hot loop must not appear in any Phase-1 diff (doc 38 §13.2) —
  if it does, the PR is wrong.

## Definition of done (whole migration)

Wiring/ports/identity/layout expressed in USD-native mechanisms; the bespoke middle deleted (three wiring
encodings, `PortType`, dead `LunCo*API` roles, `lunco:` duplicates); `lunco:` reduced to genuine glue
(behavior binding, comms/celestial/net/scenario/render); one generic descriptor-driven editor; the core is
`openusd (structure) + projection + runtime (solvers + PortRegistry)`. Standards federated across clean
seams; nothing invented where USD, FMI/SSP, or SysML v2 already has the name.
