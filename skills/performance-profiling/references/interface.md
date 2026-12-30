# Slow interface

Read when Builder is slower than View, a panel costs too much, or pointer and menu work
stutters. Frame rules: [UI frame discipline](../../../docs/architecture/42-ui-frame-discipline.md).

## Measure

1. `ResetInterfaceTimings`, let the window run, then `InterfaceTimings`.
2. HTML panels appear only in `frame`. Compare the panel shown with a blank panel in the same
   slot, at least 300 frames each. A baseline with a `surface <id>` row still shows the panel.
3. Gate: `scenes/tests/interface_cost/runner.usda`. Run it alone.
4. Record open popups and tabs. Compare settled frames, then one interaction.

## Causes

- `PanelCtx::resource` reads. `resource_scope` removes and reinserts the resource and marks it
  changed, which can wake reconciliation of the whole scene.
- A hidden tab must not build rows: gate its view model on
  `WorkbenchSnapshot::is_panel_visible` and run it after `WorkbenchSnapshotPublishSet`.
- Before you speed up a snapshot, find its reader. Delete a producer that has none.
- Long trees: keep a row index over the cached tree and paint with `ScrollArea::show_rows`.
  Rebuild it for a new revision, filter or opened branch (`tree::branch_header`).
- Format text only for what is visible. Collect menu entries when the popup opens.
- Entity tree: separate change admission, worker derivation and painting. Renames, removals,
  reparenting, a new name on an unnamed ancestor and mutable label edits must still invalidate;
  an equal write or a pending worker must not.
- Telemetry browser: `InspectTelemetryCatalog` counts descriptor work. Selection and new samples
  must cause none. Gate: `scripts/api/test_telemetry_catalog.py`.
- SysML panels: look at the input flags of `sysml_requirements_rebuild`. Workspace focus and USD
  editors are not inputs.
- Plots: `feed_plots` snapshots at most 20 times per second and reduces on a worker, up to
  `CHART_MAX_POINTS` points per series. Keep the extremes of each bucket.
- Runtime UI: the window captures sampled facts, a worker evaluates `runtime.ui.surface`, and one
  job plus one pending snapshot exist per surface. Compare
  `exposure_runtime_surface_facts` with `runtime_ui_policy_preparation`. Equal facts must not
  schedule a new projection.
- Previews: opening one must not add bodies, colliders or joints to the mounted scene.
- `First` to `Last` and the egui pass run single-threaded because their systems are short. Put a
  long system into a parallel query or an async pool.
