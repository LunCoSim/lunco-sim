# lunco-viz

Plots and telemetry views for any domain. Modelica variables, rigid-body state and events
all go into one `SignalRegistry`; plots read from it and never from a domain crate.

Three things are independent:

- a **signal** is a source and its history (`SignalRef`, `SignalMeta`);
- a **visualization** says how it is shown: `VisualizationConfig` binds signals to the
  roles of a kind;
- a **view** says where. Only `Panel2D` is drawn; `Viewport3D` and `Panel3D` are declared
  and not built.

The only kind is the line plot. Gauges, tables, histograms, 3D arrows and trajectories,
and signals derived in the binding are not built.

Keep these boundaries:

1. A producer publishes samples and knows nothing about plots.
2. A visualization knows signals and no domain. This crate must not depend on a domain
   crate such as Modelica.
3. A view keeps no copy of the data. It reads the registry.
4. `VizId` is stable across sessions. A saved plot finds its signals again by
   `SignalRef`, and a missing signal shows as pending, not as an error.

## Viewport telemetry HUD

Turn on a graph HUD in **View → HUDs → Built-in HUDs → Telemetry graphs** in View. In its title,
**Parameters** opens the options window: tick up to four measured parameters,
found with the search. Each has its own chart, unit and value scale; the charts
share one time axis. No document or dock tab opens.

The HUD is the window surface `graph_hud` (`assets/ui/graph_hud.html`), one
copy per HUD, drawn over the scene. Drag its title to move it and its corner to
size it. The options window offers three sizes, one or two columns and the
history shown. The title's **+** makes another HUD and **×** closes this one. Up
to eight HUDs can coexist. View → HUDs lists their visibility controls, which
keep the selection while hidden.

A Twin uses the same typed command. Omitting `hud` selects the primary HUD
(identity 1), creating it on first use:

```rhai
cmd("SetGraphHud", #{visible: true, signals: [
    #{target_gid: owner, signal: "power.battery_soc", caption: "Battery charge"},
    #{target_gid: owner, signal: "power.battery_net", caption: "Battery power"}
]});
```

Use `CreateGraphHud {}` to allocate another instance; its acknowledgement data
contains `hud`. Pass that identity in `SetGraphHud { hud, ... }`. Explicit
unknown identities reject. `RemoveGraphHud { hud }` closes one instance.
Optional paired `x` and `y` set its logical-pixel position, and `width` and
`height` its size; both are the surface's saved window layout, the same one a
drag changes. Each HUD has independent parameter selection, layout and history
window. A parameter keeps its chosen colour when added to another HUD.
A HUD shows in one perspective only: View, unless it was added from the menu or
a `+` in another one. `perspective` moves it; an unregistered name rejects.

Use actual owners and exact measured names from `ListTelemetryChannels`.
`SetGraphHud` validates the complete selection and dimensions before mutation;
missing, inactive, unsampled, duplicate and over-budget selections reject
without changing existing graphs. Omitted fields preserve state; `signals: []`
clears it. `choices` limits the **Parameters** picker to the given channels, for
example one selected object's; `choices: []` restores the full catalog, and the
limit is not saved with the workspace. Optional `columns`, `width` and `height` control layout. Width and
height must be finite and at least 320 × 240 logical pixels.

`InspectGraphHud` returns a `huds` collection containing instance identity,
parameters, units, native plot ids, appearance, visibility and painted bounds. `ConfigureLinePlot` styles those ids directly;
changing parameters retains the identity and style of channels still selected.
The HUD shares `ConfigureSignalGrid`'s mutation owner, the plot sheet that
draws grids and plot tabs, and `SignalRegistry` history. It records no second
measurement stream. Its grid and plots retire at scene teardown, including
while hidden. The workbench's `HelpAnchors::scene_area` supplies the scene
area a new HUD is placed in.

The scene test `scenes/tests/plot_sheets.usda` covers a grid tab, a plot tab
and a HUD: units, the shared time axis, the buttons, the options window, size,
refused selections and what closing releases.
`scenes/tests/scene_window_perspectives.usda` covers the perspective a HUD
belongs to.

## Plot sheets

A plot tab (`lunco_viz_panel`), a signal grid tab (`signal_grid`) and a graph
HUD are the same thing drawn in three places: a sheet of plots. `plot_sheets`
publishes one copy of the surface `plots` per open tab and of `graph_hud` per
HUD, each with one cell per plot (`assets/ui/plot_cell.html`). `plot_charts`
turns a plot's bindings and `LinePlotStyle` into a chart of `lunco-ui` and
answers the charts' requests from `SignalRegistry` on the compute pool, at most
20 times a second. A chart draws 16 signals; a plot with more says how many it
leaves out. A signal dropped on a chart, or removed in its legend, edits the
plot's bindings. `ShowPlotOptions { plot }` or `{ hud }` opens the options
window, a property panel (`plot_options`); with neither it closes. A sheet
shows in a docked tab and in a floating host that a perspective keeps over the
scene; a tab torn off into another floating window says to dock it.

Another crate's tab can show a plot's sheet: it adds its tab kind to
`PlotTabKinds` and calls `host_plot` in its panel. It adds curves that are no
signals of the scene with `PlotOverlays::publish`, giving each series a source
name of its own and answering the requests for that name in
`RuntimeUiChartFeeds`; `PlotOptionRows` adds its rows to the plot's options.
The Modelica Graphs tabs do this for the runs of an experiment
(`lunco-modelica-ui/src/ui/panels/graphs.rs`).

## Native signal grids

`ConfigureSignalGrid` composes 1–64 active, sampled scalar channels as small
multiples of the ordinary native line plot. Sources may mix Modelica and
physics. Every entry declares `target_gid`, exact `signal`, and a human
`caption`. The command validates the entire selection before changing a view;
missing owners, inactive/unsampled channels, duplicate channels, invalid column
counts and over-budget grids reject without replacing the previous grid.

Example: `{"grid":1,"title":"Stunt measurements","columns":2,"signals":[
{"target_gid":123,"signal":"specific_force","caption":"Accelerometer load"},
{"target_gid":123,"signal":"angular_acceleration","caption":"Angular acceleration"}]}`.
Use actual owner identities and `ListTelemetryChannels` to select available
channels. These example paths only exist when their physics publisher is active.

`InspectSignalGrid` returns each grid's ordered native plot ids. Apply ordinary
`ConfigureLinePlot` settings to those ids before revealing a view. Registered
instance kind `signal_grid`, instance equal to `grid`, opens as a tab, docked
or in a floating host over the scene. The grid keeps each plot's history,
source reconnection and appearance owner. It creates
no measurements and does not derive acceleration in the presentation layer.
Keep a few readable channels for explanation; dense grids are overview views.

## Signals panel and plot appearance

Compound telemetry remains addressable as scalar channels while producers
describe its operator presentation once through `SignalMeta::presentation`.
`SignalPresentation::Component` and `SignalPresentation::Summary` let the
telemetry browser and channel dictionary show vector components with a shared
group and a defined headline formula, without parsing channel names or
duplicating a derived-value registry.

The Signals panel (`telemetry_browser`, `assets/ui/signals.html`) is a tree
panel of `lunco-ui`. Its catalog snapshots channel metadata and the relevant
owner hierarchy when `SignalRegistry::catalog_revision` or `TelemetryFocus`
changes. It sorts and derives the grouped tree on the async-compute pool; sample
updates do not rebuild the catalog, and the panel never waits for a pending
tree. Lowercased filter fields are prepared with the catalog, and descendant
visibility counts are cached until the catalog, focus, filter, scope or
archived-row setting changes.

While the panel is on screen, `publish_signals` gives it rows ten times a
second. The rows are those of the open groups: the groups of the first two
levels start open, a search opens every group, and at most 1000 channels are
listed at once, with a note that says so. The rows are listed again only when the
catalog, the search, the scope, a display setting or an open group changes;
otherwise only the value text of the listed rows is read from the registry.
The search, "Selected only" and "Internal variables" are the form fields
`search`, `selected_only` and `internal` of the form `telemetry_browser`.

The chosen channel is described under the list with its latest value, its
sample time and a chart (`preview`). A double click or "Open as plot tab"
opens it in a plot tab, "Show in HUD" shows it over the scene. A row can be
dragged onto any chart that accepts signals, and onto a Modelica diagram, where
it becomes a plot node: the drag names its signal in
`lunco_ui::RuntimeUiHeldSignal`. `SetTelemetryBrowserView` searches, pins a
source and chooses a channel; `SetTelemetryDisplay` sets the digits, the
near-zero threshold, generated names, archived channels and the chart.
A line plot is drawn as a chart of the runtime UI, see "Plot sheets" above. Its
histories are read at most 20 times per second and reduced on the
async-compute pool; the chart keeps drawing its latest points while that work
runs.

A plot's appearance is its `LinePlotStyle`, which is saved with the plot and
copied when the plot is duplicated. The "Signals and options" button above a
plot opens the options window, and `ShowPlotOptions` opens it for a plot whose
buttons are hidden. Automation sets the same style through
`ConfigureLinePlot`, for example:

```json
{"plot":1,"line_width":4.0,"text_size":28,"show_controls":false,"show_legend":false,"caption":"Air temperature","y_reference_range":[-140,30]}
```

`line_width` (0.5–8 logical pixels, 1.5 when omitted) changes only the curve's
stroke. `show_legend:false` removes curve names when the caption explains a
single trace, and `caption` is the title above the chart; empty removes it.
`y_reference_range` stays visible during autoscaling but does not clip
measurements outside it, so a nearly constant signal does not fill the plot
with its noise; an empty range removes it. `text_size` sets the plot's text in
logical pixels (8–64) and zero restores the theme. `time_window_s: 5` shows the
last five seconds up to the newest sample, and zero shows everything recorded.
`log_y` draws a logarithmic value axis. `x_label` names the horizontal axis of
a plot over a signal. Omitted fields keep the style and the signal bindings,
and an invalid width or range rejects the whole edit. None of this changes
recording or telemetry retention.

Persisted bindings are reconciled from stable `GlobalEntityId` identity only
when the visualization registry or an identity publication changes. Unchanged
scenes do not rebuild entity lookup maps or rewrite plot bindings; missing
identities remain explicitly unresolved until the authoritative scene
projection publishes them.

The sparkline of the egui status bar (`render_values_sparkline`) draws a series
its caller owns and keeps nothing. Layout preferences and visualization
configurations remain application-owned.

## Crate layout

The render-free `VizId` is owned by [`lunco-viz-core`](../lunco-viz-core/).
This crate consumes that identifier and owns the UI/rendering side of the
visualization framework.

| Module              | Role                                                        |
|---------------------|-------------------------------------------------------------|
| `signal`            | `SignalRef`, `SignalType`, `SignalMeta`, `SignalPresentation`, `SignalRegistry` |
| `viz`               | `Visualization` trait (a kind's name, roles and views), `VisualizationConfig`, `VizKindId` |
| `view`              | `ViewTarget`, `ViewKind`, compatibility matrix              |
| `registry`          | `VisualizationRegistry` (Bevy resource)                     |
| `panel`             | `VizPanel`: the tab of a plot, keyed by `VizId`             |
| `kinds::line_plot`  | What a line plot shows: `LinePlotStyle`, `ConfigureLinePlot` |
| `plot_charts`       | A plot as a runtime UI chart, its feed, and `PlotOverlay` for curves of another owner |
| `plot_sheets`       | Plot tabs, grid tabs and graph HUDs as runtime UI surfaces; `PlotTabKinds`, `host_plot` |
| `plot_options`      | The options window of a plot or HUD; `PlotOptionRows` for another owner's rows |

All of these are wired by `LuncoVizPlugin`.

## Modelica samples

`ModelicaExecutionPlugin` installs `ModelicaTelemetryPlugin`. That owner reads
`ModelicaModel` clocks and the required `ModelicaVariables.values` snapshot,
then retains samples through the shared `SignalRegistry` rate, deadband and
channel admission. Visualization panels consume that registry. Do not install
another per-frame Modelica publisher beside the telemetry owner.

Experiment and mixed live/experiment graphs consume the same persisted
`LinePlotStyle`: axis titles, line width, editing-control visibility and
reference Y bounds remain effective when a completed experiment is present.
`NewPlotPanel.signals` initializes both live bindings and experiment-variable
selection in the current document scope.

`show_latest_value:true` adds the last measured value for a single displayed
trace, with its unit, in the chart. It uses the actual series endpoint; multiple
traces omit that readout to avoid assigning one number to several quantities.
For live presentation, combine it with `time_window_s:5`.
