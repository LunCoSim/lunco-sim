# Assemblies and the Editor

## Which item is on screen

Query `InspectUsdViewport` first and require `projection_ready:true`. Match its
`UsdPreviewId`, `UsdPreviewViewId`, document id, edit target and generation with the
screenshot and `ListOpenDocuments`. Do not identify the target by tab title, file name or
entity name.

Camera presets are view state only: `assembly_edit::save_inspection_preset`,
`apply_inspection_preset`, `delete_inspection_preset` and `inspection_presets`. Check them
with `InspectUsdInspectionPresets`.

## Why is a part visible, solid or attached

`QueryUsdPrim { topology: true }`:

- `topology.parts`: visual and collider flags, purpose, bounds, transforms, source layer
  and material. `topology.joints`: body targets.
- `topology.diagnostics` that is not empty is an authoring or projection problem. Do not
  fill a missing bound with a guess.
- `topology.projection` gives document and stage generation; `topology.binding` gives the
  runtime markers.
- `geometry_bounds` and `collision_bounds` are in stage coordinates. Never compare them
  with a local shape bound.
- Cooked `vertices` are in stage metres. Invert the f64 pose in `local_to_stage` to measure
  the shape in its own frame. A rotated stage box is not the local size.

For a placed rover check the forward axis, the effective rotation op and `xformOpOrder`. Do
not judge heading from a symmetric screenshot.

## Rhai read helpers

```rhai
let context = model_authoring::model_context(doc, root, edit_target);
let ready   = model_authoring::readiness_report(doc, root, edit_target, policy);
let graph   = model_authoring::port_graph(doc, root, edit_target);
let diff     = authoring_inspection::candidate_diff(before_doc, after_doc, affected_paths);
let evidence = authoring_inspection::inspection_snapshot(doc, root, path);
```

They do not change or save the document. `group_diagnostics(findings)` keeps the raw
findings, and `navigate_diagnostic(preview, view, finding)` selects and frames one. A
missing value is evidence; do not invent a bound or a source. The helpers are described in
the [scripting guide](../../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).
