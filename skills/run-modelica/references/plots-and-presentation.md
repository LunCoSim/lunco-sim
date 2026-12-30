# Plots and presentation

Read this when a plot or a model diagram is shown to people, recorded, or replayed
from a finished run. Every name below is a command on `POST /api/commands`.

## Which data a plot shows

- `NewPlotPanel.signals` picks the variables. `source` clones another plot; `0`
  starts empty.
- Live bindings use the active or pinned document's simulator, or an explicit
  `target_gid` for a scene participant. A batch-only document has no live source
  and never borrows one from another model.
- `AddSignalToPlot` adds. `SetPlotSignals` replaces the exact selection and retires
  old live bindings and run picks. An empty selection stays empty. An unknown plot
  id is rejected.
- Keep the source clear when old bench results stand beside a different live scene.
  Read the selection back before you record.

## Replay a finished run

`SetPlotScrubTime {plot:1, time_s:0.5}` moves the cursor of recorded samples. Omit
`time_s` for the latest sample. DynamicSelect diagrams read the same sample. The
simulation does not advance and nothing is interpolated. A Rhai presentation can
move the cursor once per captured frame.

## Style

`ConfigureLinePlot` sets the saved style for live signals and runs:

| Field | Use |
|---|---|
| `line_width`, `text_size`, `y_reference_range` | Size and scale |
| `caption` | Quantity title above the chart |
| `show_controls:false`, `show_legend:false`, `show_hover_values:false` | Clean picture; the last also stops zoom and pan |
| `series_color:[r,g,b]` | Colour of a single-quantity plot; an empty list restores automatic colours |
| `time_window_s:5` | Last five seconds; zero shows everything. It is a view setting, not retention |
| `show_latest_value:true` | Last value with unit, for a single trace only |

Give small multiples distinct colours and keep them across views. Labels never
convert units or samples.

## Diagrams

```json
{"type":"ExecuteCommand","command":"ConfigureDiagramPresentation",
 "params":{"show_controls":false,"use_authored_colors":true,"show_hover_values":false}}
```

This hides editing controls and hover cards, and keeps dark icons as drawn. It does
not change topology or values. Presentation programs use this command and never
write the resource directly.

- `FitCanvas` fits the visible diagram, also after it moves to a smaller panel or
  after drill-in.
- `SetZoom` keeps a pending pan or focus, and `PanCanvas` keeps the requested zoom.
  For a repeatable insert: focus the document, wait for opening and projection,
  select the view, then `FocusComponent` and `SetZoom`. Look at the frame.
- An embedded scope is a `PlotNode` record, bare or as `LunCoAnnotations.PlotNode`.

## Review a generated network

In the Twin browser select **Generated Modelica** and click the network. A
single-unit network opens its unit (`network_system`); a multi-unit network opens
the root wrapper. Check that:

- member icons come from their Modelica classes; a made-up card is a defect;
- in a pure electrical network the power bus is labelled and at least one
  `connect()` branch follows the rail; no wire suggests a direct source-to-load
  link that the graph lacks;
- shared sources use labelled trunks with one tap per target, and a boundary input
  with one target is named once, at the boundary;
- non-zero flow moves dots and zero flow is still. If dots are missing, check the
  flow metadata and node-state keys in `canvas_diagram/live.rs` first.

The equations, not the picture, are the authority for bindings. The generated
document is read-only; `Duplicate to edit` gives an editable copy. On an editable
document, drag a component and check that `annotation(Placement(...))` changes and
survives a reload.

The gate for boundary graphics is
`assets/scenes/tests/generated_boundary_graphics.usda`. To review the USD side of
the same assembly, read
[Usable USD system models](../../compose-multidomain-twin/references/inspectable-usd-systems.md).
