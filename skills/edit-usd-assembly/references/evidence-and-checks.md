# Evidence and checks

Read this to prove an edit, to audit an assembly, or after changing the Editor
itself. The numeric acceptance of a finished assembly is in
[`assembly-quality`](../../assembly-quality/SKILL.md).

## Document lint

```rhai
cmd("RunLint", #{domain: "usd", doc_id: doc});
query("GetDiagnostics", #{doc_id: doc});
```

Run it when the projection is current and wait for `complete: true`. An
unprojected document stays pending; it is not linted against an old stage. Two
owners of one public port are a finding: give them distinct names.

## What to query

| Question | Read |
|---|---|
| Type, relationships, composed values | `assembly_edit::inspect(doc, path)` |
| Visual and physics facts of one body | `QueryUsdPrim { topology: true }`: parts, owners, frames, materials, joints, `diagnostics` |
| Real collider envelope | `QueryUsdPrim { collision_bounds: true }` |
| What changed between two documents | `authoring_inspection::candidate_diff(before, after, paths)` |
| Everything about one path | `authoring_inspection::inspection_snapshot(doc, root, path)`; absent evidence is `present: false` with a reason |
| Findings by owner; jump to one | `group_diagnostics(findings)`, `navigate_diagnostic(preview, view, finding)` |
| Dimensions against requirements | `authoring_measurements::requirement_report(doc, requirements)` with exact paths and units |
| A read-only checkpoint | `editor_workflow::checkpoint(doc, generation, paths, preview, view)`; it is not a visual or mission PASS |

`authoring_inspection::inspection_mode(doc, root, path, enabled)` shows runtime
diagnostic layers. Nothing here writes USD. Use the same document, preview, view
and generation in every call, and read again after each change.

## Audits (`assembly_audit`)

Pass the exact document id first, then an explicit manifest. `()` means the
mounted live scene, never the focused preview.

- `topology_report`, `mount_contract_report`, `body_joint_coverage_report`,
  `collider_mass_report`.
- `joint_frame_report`: give `axis` only for revolute, prismatic and spherical
  joints (omitted means X). Set `require_positions` or `require_rotations` only
  when the design needs authored frames.
- `physicality_report`: one `physical` or `visual-only` decision per part. See
  [Colliders and proxies](../../author-usd-physics/references/colliders-and-proxies.md#declare-every-parts-physicality).
- `standard_component_report`: exact types, shape, physics, purpose and material
  facts of a generated component.

Do not list raycast wheels as bodies, or invent a joint to make an audit pass.

## Saved component references

1. Open the exact component document, commit and save.
2. Open an assembly that was **not** open and references it.
3. Read the composed children and values through the assembly's document.

`Save-As` to another file leaves the original identity unchanged.
`scripts/api/test_saved_component_reference.py` runs this with explicit
component, assembly, root and probe arguments and restores the fixture.

Also test the **first** edit after a fresh scene load, before any other operation
opened the live stage: the scene must receive it, readiness must clear, and undo
must restore it.

## Tests for changes to the Editor

| Changed | Run |
|---|---|
| Selection, proposals, inspection tools, presets | `selection_ai_workflow` |
| Inspector fields, gizmo, preview pan | `assembly_property_editor` |
| Transforms of referenced children | `referenced_part_edit` |
| Joint audit | `assembly_joint_audit` |
| Preview without running the model | `preview_domain_isolation` |
| Document stage inputs, text and binary | `terrain_document_authoring` |

Read the authored verdict, not only that frames completed. None of these stands
for a person's acceptance of a real design. Stage input and layer rules:
[scene addressing](../../../docs/architecture/55-scene-addressing-and-roots.md#document-source-admission-and-lifetime).
