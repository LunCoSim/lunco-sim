# Slow loading, USD edits and spawns

Read when a scene, Twin or library opens slowly, the app stalls while one opens, or a spawn,
delete or USD edit hitches.

## Measure loading

- Use `twin_startup.py --startup-only`, then repeat with `--headless`. Same binary, Twin
  revision, scene and cache state. Interleave the runs.
- Time to the *requested* Twin with its physical root present. The app reports ready once
  before the Twin is admitted; never filter that with a minimum time.
- Record cold and warm caches apart. For a cold run point `LUNCOSIM_CACHE` at a new empty
  directory; never clear the shared cache. It also hides downloaded datasets.
- Read `GetReadiness` and `CosimStatus` while it loads. A participant with `program_failed` is a
  failed load, not a slow one.
- Record app-thread time as well as worker time. For worker jobs compare queue wait with run
  time, and look for idle gaps while work is queued.
- `AsyncWorkAdmission` has bounded capacity and keeps one slot for required work. The
  `preparation dispatched` and `preparation started` log lines separate admission delay from
  pool delay.

## Modelica construction

- `CosimStatus.modelica_construction_profile` splits queue wait, session, metadata and first
  observation. `last_coupled_initialization` keeps the coupled solve's receipt.
- Caches hold checked compiled DAEs, not solver state. Record memory and disk hits from the
  log. A hit is not a proof of a faster load; deserialisation checks can dominate it.
- Compare an empty cache with and without prebuilt artifacts:
  `scripts/prebuild_modelica.py` writes them and `LUNCOSIM_MODELICA_PREBUILT` selects them.
- `LUNCOSIM_PROFILE_NATIVE_ENTRIES=1` logs the first use of each compiled native function. Use it
  in a separate run; `RUST_LOG` can override it.
- Generated networks must have the same text and source set on each start. An unrelated open
  document must not become a compile sibling.
- Pending inputs are data, not an error: sample providers once per pending batch and return
  before copying sources. Provider errors stay terminal.

Keep: source identity, exact inventories, complete certification with fresh samples at final
admission, prim-path compile order, scene retirement with work in flight. Earlier file reads
must not cause earlier numerical initialisation. Gates: `modelica_initialization_network`,
`modelica_initialization_failure`, `program_attach_command`,
`scripts/api/test_modelica_initialization_receipt.py`,
`scripts/api/test_startup_scene_replacement.py`.

## USD composition and projection

- `usd_projection_facts` includes its children. Moving time into a new child span lowers self
  time only.
- Read-only projectors use `CanonicalStages::reader_for`. Do not call `get_or_build` to read
  startup facts, and do not walk a whole stage in `Update`.
- Use the prepared path and schema indexes. Collect all facts a prim needs in one visit;
  `has_authored_attribute` tests one property without listing all.
- A cap per update limits prim work, not the command flush after the system. Read both. Direct
  children have their own budget. The parent stays pending until its children are queued.
- Initial load uses a larger projection budget than live editing. A per-update item cap below
  the producer's rate can delay cheap discovery for a long time.
- A change batch re-reads only owners whose paths changed. A transform-only change advances the
  generation without a rebuild. A gap in the batches forces a full read.
- Topology refresh of a live stage runs on a worker from a captured recipe. The stage itself
  never leaves its thread. Discard a late result if the generation moved on.
- Animation tracks: `sample_usd_animation` keeps native query handles between frames; stage
  edits invalidate them. Gate: `native_xform_animation`.

Keep: native binding, graph and membership errors, blocked and unset values, stable order,
readiness held until the last batch commits. Gates: `usd_collection_lint`,
`native_relationships`, `scripts/api/test_native_material_terminals.py`,
`scripts/api/test_usd_child_admission.py`. Contracts:
[USD domain](../../../docs/architecture/21-domain-usd.md).

## Edits, spawns, routes

- Measure the first spawn, a warm spawn and a delete apart. Compare
  `scene_spawn_entity_command`, `usd_apply_ops_document`, `usd_document_apply_change_set`,
  `usd_live_structural_reconcile`, `usd_visual_projection_batch`, `scene_runtime_spawn_commit`
  and `usd_live_subtree_despawn`.
- Time until the last descendant appears is not a frame stall. Report both.
- Count operations in a compound edit. `UsdEditSession` shares one authoring stage over an
  ordered sequence; a fast edit still blocks its thread.
- A route drag must not create document edits per movement. Its preview uses
  `UpdateUsdCurveView`; the durable edit is one `ApplyUsdOps`.
- Periodic billboards go through `apply_scene_view`. If `usd_apply_transient_ops` runs
  periodically or the document generation moves, the update uses the wrong path.
- Moving wheels must patch the surface annotation, not upload it whole
  (`index_full_uploads` steady in `InspectUsdCurveView`). Gate: `route_surface_annotation`.

## Twin, policies, libraries, datasets

- File listing, manifest parsing and installed checks belong on workers; results commit in
  discovery order and are dropped when their Twin closes.
- `twin_policy_source_prepare_offthread` may be long; `twin_policy_activate` must be short. The
  first tick waits for activation while the interface continues. The browser reads its storage
  synchronously.
- Library indexing: compare scan, declaration index, bundle writing and publication. Use an
  owned library root without artifacts for a cold run.
- JSON scope: only documents declared in `assets/documents.toml` or the Twin's `[documents]`
  are read. Count those first.
- `publish_dataset_provisioning_surface` must run for real registry changes only. Gate:
  `dataset_provisioning_surface` (window).
- `drive_engine_sync` outliers: compare `modelica_engine_completion_snapshot` with
  `modelica_engine_completion_install`; one large index can exceed the budget.
