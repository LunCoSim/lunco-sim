# One time viewport for related charts

A signal grid can compare a Modelica history retained from time zero with a
body sensor enabled after settling. Drawn alone, each plot fits its window to
its own first sample, so simultaneous events appear at different horizontal
positions although the timestamps are correct.

## Ownership and scope

`lunco-viz` owns this display mechanism. `SignalRegistry` remains the only
history owner. A grid with `sync_time_axes` gives every time-series chart of
its sheet the same `time_axis` name; the charts of `lunco-ui` that share a name
show one span, zoom and pan together and mark the cursor's time in each other.
Nothing copies, resamples, shifts or generates measurements. Y scales and units
remain independent, and a plot over a signal keeps its own X source. A plot in
a tab of its own has an axis of its own.

`ConfigureSignalGrid.sync_time_axes` defaults to true for a new grid; an
omitted value preserves an existing choice. Authored callers can set false.
`InspectSignalGrid` reports the choice and the common time span. Appearance and the time
window still use `ConfigureLinePlot`; there is no second style or telemetry
pipeline.

The grid's composition survives scene replacement through its existing binding
lifecycle. The shared span is derived from the current bindings, so there is no
copied history to retire. This is view math, not scenario policy; the authored
configuration selects whether the axes are linked.

## Verification

`plot_sheets` (scene test) opens a grid and checks that its charts are drawn
from the grid's plots; `a_plot_over_a_signal_has_no_time_axis` and its sibling
unit tests in `plot_charts.rs` check which charts get the shared axis.
