# Loading and admission

Read this when a change touches stage loading, references, document-backed scenes,
reload, Twin close, or generated networks. The transaction contract is
[architecture 61](../../../docs/architecture/61-scene-lifecycle-and-teardown.md); source
identity is
[architecture 55](../../../docs/architecture/55-scene-addressing-and-roots.md#document-source-admission-and-lifetime).

## Scene transaction

- It closes from asset and structural-projection outcomes, never from elapsed frames.
- `UsdSceneProjectionFailed` on the running mount fails and clears the transaction before
  a generation commits. A missing default root and an explicit target that is not a prim
  are failures. Preview errors are owned separately. Test the failure edge too.
- Order: projection, stable identity, API and path index, then the clock. A new
  reference resolves by path on its first resumed tick.
- Closing the active Twin publishes `SceneOwnerRetired`, discards pending admissions,
  fails the active transaction and runs `ClearScene` in the next lifecycle phase. Closing
  an inactive Twin does not touch another Twin's scene.
- `OpenTwinScene` accepts `start_bodies` and `start_parameters` to open from a given state.

## Document-backed scenes

- Load `UsdSourceBytes` through `load_asset_path`. A worker parses the exact revision;
  `DocumentRegistry::open_prepared_file` commits it. Recheck source bytes and generation
  before the overlay is published.
- `sync_twin_overlays` is the one owner of later updates, woken by `DocumentChanged` and
  asset events.
- On first projection the stage already contains base and runtime layers. Replay only the
  document's bounded view operations. If they expired, rebuild from the composed document.
  Never replay the global op ring from generation zero.
- Publication uses the shared `DocumentStageInputs` lease. Keep the exact identity, recipe
  and revision fence on reload.
- Not asynchronous today: the runtime sidecar read and parse, and the first serialization
  of an editor preview. The web build has no worker transport for this path and reports
  that.
- Preparation of a document edit is leased to its document and Twin. Scene teardown
  retires work for that mount only. A newer edit makes an older discard reject without
  touching opinions or history. A cancelled request must reject its receipt, release its
  hold and drop its result slot.

## References

- Prepare the whole layer closure before you author the arc, and author the arc before
  sibling relationships or joints.
- Fetches run in parallel, but on the mounted scene both commits and failures follow
  operation order. A finished later reference waits for earlier ones. Previews do not wait.
- `ReferenceLayerInputs` keeps the source handle for the life of the scene. Recheck stage
  generation, source, operation and mount before publication.
- Find entities through the `UsdPrimPath` index by stage asset and path. The same path is
  valid in several mounts. Transform edits reach every copy; structural reconciliation
  skips previews. Resolve schema by the entity's own stage and prim.
- A body's live scale is unchanged by an edit; scale applies only beneath
  `UsdPreviewOnly`.
- The document-projection hold ends when the active roots that this edit needs are in ECS.
  Unrelated pending references do not extend it.

## Dependent sources

- A bounded edit of a referenced file composes on a worker, then patches only the changed
  specs in one `Stage::batch_edit`. Coarse edits, and updates across several source layers,
  reset the full stage.
- The root scene is projected by its own stage and never refreshes itself as a dependent.
- Merge dictionaries with `sdf::Dictionary::over` and lists with `ListOp::combined_with`.
  An irreducible composition is an error with field and path. Never flatten the stage: that
  consumes composition arcs.
- `author::layer_bytes` rejects formats without edit support, such as USDZ.

## Native asset inputs

`UsdNativeAssetPreparation` is released only when its exact stage revision reaches live
consumption or teardown. Keep edits across superseded jobs, and keep visuals and policies
deferred while it holds.

## Generated Modelica networks

Apply `is_domain_network_root` first, then revisit only roots queued by
`UsdSceneChangeBatch`. The all-prim pass is for first discovery. Publish the source and link
its document; lifecycle admission sends the compile. Do not poll pending sources or give up
after a time: `ModelicaSource` events decide. See
[generated Modelica networks](../../luncosim-architecture/references/generated-modelica-networks.md).
