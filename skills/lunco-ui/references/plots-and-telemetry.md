# Plots and telemetry

Commands, limits and command fields are in the
[`lunco-viz` README](../../../crates/lunco-viz/README.md) and
[`commands-reference.md`](../../../docs/commands-reference.md). The example and gate
for all of this is `assets/scenes/tests/plot_sheets.usda`.

## Plot sheets

A plot tab, a signal grid tab and a graph HUD are the same HTML plot sheet
(`crates/lunco-viz/src/plot_sheets.rs`). The copies are named `plots-<plot id>`,
`plots-grid<grid id>` and `graph_hud-<hud id>`.

- Read what they draw with `InspectRuntimeUiCharts { surface }`. Press a button with
  `PressRuntimeUiNode`. Open the options with `ShowPlotOptions { plot }` or
  `{ hud }`.
- In Lunica the **Graphs** button opens the plot in a bottom dock. Its options list
  runs, colour by run, ticked variables, new and duplicate plot, and CSV export. A
  press in the plot sets the time cursor that `DynamicSelect` diagrams read.
- Curves in different units share one axis without a unit.

## Compose plots from a script

1. Find channels with `ListTelemetryChannels`. Use real owner ids and exact names.
2. For a grid, send `ConfigureSignalGrid` with source, signal and caption for each
   cell (1 to 64). Open it as instance kind `signal_grid`. Read ids with
   `InspectSignalGrid`.
3. For a HUD, send `SetGraphHud { signals, visible: true }`. Without `hud` it means
   the first HUD. Use `CreateGraphHud` and `RemoveGraphHud` for others and
   `InspectGraphHud` to read them. A HUD shows in View unless it was added in, or
   moved to, another perspective.
4. Style the plot ids with `ConfigureLinePlot`.

A selection is applied completely or rejected. A channel can be plotted before its
first sample; the plot then says it waits for telemetry.

## Units, colour and time

- The caller offers units; the plot does not infer them. Give
  `units:[#{symbol, scale, offset}]` (or `ConfigureLinePlot.y_units`), default
  first. Get the list from `engineering_units::plot_units(unit, display_unit)`, so
  the shared UCUM catalogue stays the only vocabulary. Crater Cup's `plot_units` is
  the example.
- Time axes of a grid are linked, so a late sensor stays aligned. Turn this off with
  `sync_time_axes:false`. Y axes and phase-space X axes are never linked.
- Set `ConfigureLinePlot.series_color` for one quantity, or `ConfigurePlotBinding`
  with `color` for several. An empty array restores automatic colours.
- `line_width` is 0.5 to 8 logical pixels. `show_hover_values:false` hides readouts
  for captured charts. Leave the user's interface scale alone.
- These settings change the presentation only, never samples or units.

## Signals panel

`telemetry_browser` is a tree panel (`crates/lunco-viz/src/telemetry_browser.rs`).

- Read it with `ReadExposures { surface: "telemetry_browser" }`; live values of the
  visible rows are in `notes`.
- Act with `ActOnTreeRow { tree: "telemetry_browser", row, act }`, where `act` is
  `press`, `open`, `drag` or `menu` with `plot` or `hud`. A group key starts with
  `>`; a channel key is `signal:<entity bits>:<path>`.
- `SetTelemetryBrowserView` pins `target_gid`, chooses a `signal` and sets `filter`.
  An empty signal leaves the choice to the user. A missing pinned owner is reported
  in the panel.
- `SetTelemetryDisplay` changes digits, near-zero threshold and which channels show.
  It never changes stored history.

## Performance

- Copy a `SignalRegistry` history only at the chart boundary, behind the history
  fingerprint cache; never on every paint.
- Retry unresolved restored selections when descriptors change, not each frame.
- The status bar shows `engine-health.modelica_worker_ms_per_physics_step`: measured
  worker time in the last second divided by physics steps. Parallel work overlaps.
  There is no value while physics is paused or the scene is cleared. Do not replace
  it with throughput, and do not truncate the line; use the compact text.

## View and demonstration layout

Analyze keeps the live scene in the centre and Graphs below it. A host without a
viewport uses a central graph. Camera and graph windows restore from the active
Twin's `.lunco/workspace.json`; Settings, Project page, has **Save and restore View
layout** and **Reset saved View layout**. Read real window rectangles with
`InspectCameraHudWindows` and `InspectGraphHud`.
