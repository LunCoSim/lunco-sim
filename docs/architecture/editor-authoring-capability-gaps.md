# Interactive component authoring: capability gaps

> Status: Design · Audience: contributors and agents building USD assemblies in the Editor
>
> What still slows down building a component live. What works is in the
> [Assembly editor](48-assembly-editor.md) and the
> [interactive component runbook](../../skills/interactive-component-authoring/SKILL.md).

In order of value:

1. **Checkpoint with picture and test result.** `editor_workflow::checkpoint(doc,
   expected_generation, affected_paths, preview_id, view_id)` ties a readback and a lint report to one
   document generation. It returns `pending`, `stale`, a failure or `verified`. Screenshots and
   component verdicts are not tied to that generation, so a wrong picture can still be attached.
2. **Replace a primitive in place.** Changing a rough cube into a better shape takes a manual remove,
   add and move. Add `assembly_builder::replace_gprim_plan`: same path and parent, new type, explicit
   geometry, transform, material and collision; refuse undeclared children.
3. **Shape and material recipes.** Cubes, cylinders, meshes and convex extrusions (`extrude_profile`)
   exist. Rounded boxes, rings, brackets and material presets do not. Write them as Rhai plans on
   standard USD.
4. **Measurement report.** List the shapes of a component with SI size and frames, each marked
   authored, composed or unavailable. It helps to write requirements; it must not guess them.
5. **Component test in the open session.** `luncosim test-component --twin <PATH> --component <NAME>`
   starts a separate process. Add a live version with the same Twin resolver, verification list and
   clocks. The separate process stays the gate.
6. **One status for a change.** Command result, saved revision, projected generation and diagnostics
   come from different queries. An accepted command is not yet a saved or visible edit.
7. **Coverage in evidence.** Report `pass`, `fail`, `planned` and `not_run` separately. A report with
   planned checks is not complete acceptance.
8. **Panels for the script-only tools.** `candidate_diff`, `group_diagnostics` and `inspection_mode`
   in `assets/scripting/tools/authoring_inspection.rhai` have no panel.

**Limits.** No Rust builder for one model, no hidden default size, no direct writing of USD files, no
second reload path. People decide whether a component is recognizable.
