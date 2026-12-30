# Previews and editor tools

Read this when a change touches Editor previews, view tabs, document queries or the
`assembly_edit` library. For an authoring session use
[`edit-usd-assembly`](../../edit-usd-assembly/SKILL.md).

## Sessions and views

- `OpenUsdPreview { preview, doc_id, edit_target }` opens one session with one projected
  stage. `OpenUsdPreviewView { preview, view }` adds a camera over that stage. Address them
  with `FocusUsdPreview`, `CloseUsdPreview`, `FocusUsdPreviewView` and
  `CloseUsdPreviewView`.
- Opening the same file again reuses the document. Use **Open view** for another
  perspective. `OpenUsdSourceDocument` opens a source only for inspection.
- A restored hidden tab has no stage until it becomes visible; its `stage_asset_id` is
  absent. A tab without a session is dropped.
- `UsdPreviewRenderBudget` defaults: 2048 px per axis, 4,194,304 pixels per view,
  8,388,608 visible pixels per frame. Hidden view cameras stay inactive.
- `SetUsdPreviewViewMode` switches Visual and Text, `SetUsdPreviewTextLayer` chooses the
  layer. Text is a read-only snapshot and changes nothing else.
- A preview has its own light and ignores scene-wide `DistantLight` and `DomeLight`; local
  lights stay. Procedural sky and terrain relief are not shown.
- Ready means `projection_ready` in `InspectUsdViewport`. Do not infer it from a generation
  or a camera.

## Keep previews out of the simulation

The preview root has `UsdPreviewOnly`. Every consumer with side effects (controls, programs,
wiring, terrain, physics) checks the bounded `is_preview_only` ancestry helper, never names,
stage handles or missing components. `QueryUsdPrim` without a scope reads the mounted scene;
`source_entity_id` selects an entity's own mounted root.

## Inspect and edit

| Need | Use |
|---|---|
| What the user sees | `InspectUsdViewport` through `this.window_query`, with `CaptureScreenshot` |
| Is this path editable, and where | `ResolveUsdTarget` with document id, path and `@root@` or `@runtime@` |
| Children just authored in a layer | `ResolveUsdTarget` with `authored_children: true` (that layer only) |
| Types, defaults, metadata, reference sites | `InspectUsdDocument` |
| Changes since a generation | `SyncUsdDocument`; use the returned snapshot when the history expired |

- Take `doc_id`, `edit_target` and generation from the query. Never infer identity from a
  tab title, file name, entity order or the current viewport.
- A composed read is not permission to move or remove a referenced or variant prim. Check
  `edit_scope`.
- Both document queries read the current layer stack, so they see a committed edit before
  the preview settles. `document_composition` reports that state.

## `assembly_edit`

This Rhai library is a thin wrapper over the commands above, `ApplyUsdOp(s)` (including
`SetTimeSample` and `RemoveTimeSample`), `AttachComponent`, `DetachComponent`, undo and
redo. Find its functions in the tool catalogue.

- `open` is asynchronous; find the id with `ListOpenDocuments`.
- Pass `parent_gen` to reject a stale write.
- `CreateUsdProposal` needs a generation and a scope: `SourceAsset`, `Assembly` or
  `InstanceOverride`. It changes nothing until `CommitUsdProposal`, which rechecks
  generation, layer, file and scope. After a conflict create a new proposal; there is no
  automatic rebase. Review with `ReviewUsdProposal` and `InspectUsdEditSession`.

## File picks and saving

A file read captures `FileDocumentAdmission` and checks the owner before it publishes, so a
closed Twin cannot install a late source. A browser pick makes a fresh pathless document even
for an equal name. Browser Save As marks the document saved only after the download is
admitted.
