//! The plot tabs of Modelica: live signals and the curves of finished runs in
//! one chart.
//!
//! A tab shows the plot sheet of `lunco-viz` for its plot. This module adds the
//! runs to that plot as a [`PlotOverlay`], answers the chart's requests for
//! their samples and lists the runs in the plot's options. The canonical Graphs
//! instance is seeded by Analyze and can be opened from any Modelica view;
//! additional plots keep their own signals, variables and runs.

use std::collections::BTreeMap;

use bevy::ecs::change_detection::Tick;
use bevy::prelude::*;
use bevy_egui::egui;
use lunco_experiments::{Experiment, ExperimentId, ExperimentRegistry, TwinId};
use lunco_experiments_ui::{ActivePlot, ExperimentsViewModel, PlotPanelStates};
use lunco_exposure_core::{ChartSeries, ChartSeriesRequest, decimate_chart_samples};
use lunco_modelica_ui_core::MODELICA_PLOT_KIND_ID;
use lunco_ui::property_panel::Rows;
use lunco_ui::{
    RuntimeUiChartFeeds, RuntimeUiChartPicked, RuntimeUiChartSeriesDefinition,
    RuntimeUiChartSignalEdit,
};
use lunco_viz::{PlotOverlay, PlotOverlays, VisualizationRegistry, VizId};
use lunco_workbench_core::{InstancePanel, PanelCtx, PanelId, PanelSlot, WorkbenchSnapshot};

use crate::ui::panels::experiments::palette_color;
use crate::ui::viz::{DEFAULT_MODELICA_GRAPH, ensure_default_modelica_graph};

/// Multi-instance kind id. Each instance is a `VizId.0`.
pub(crate) const MODELICA_PLOT_KIND: PanelId = PanelId(MODELICA_PLOT_KIND_ID);
/// Who publishes the runs in [`PlotOverlays`].
const OWNER: &str = "modelica_runs";
/// Starts the source name of a run in a chart.
const RUN: &str = "run:";
/// The variables a first finished run shows when none were chosen.
const FIRST_VARIABLES: usize = 3;

fn run_source(run: ExperimentId) -> String {
    format!("{RUN}{}", run.as_artifact_stem())
}

fn run_of(source: &str) -> Option<ExperimentId> {
    ExperimentId::from_artifact_stem(source.strip_prefix(RUN)?)
}

/// Export one plot's current curves.
#[derive(Event, Clone, Copy)]
pub(crate) struct ExportGraphRequested {
    pub(crate) viz: VizId,
}

pub(crate) fn on_export_graph_requested(trigger: On<ExportGraphRequested>, mut commands: Commands) {
    let viz = trigger.viz;
    commands.queue(move |world: &mut World| {
        export_graph_to_csv(world, viz);
    });
}

#[derive(Default)]
pub struct ModelicaPlotPanel;

impl InstancePanel for ModelicaPlotPanel {
    fn kind(&self) -> PanelId {
        MODELICA_PLOT_KIND
    }
    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Bottom
    }

    fn menu_entry(&self) -> Option<lunco_workbench_core::InstancePanelMenuEntry> {
        Some(lunco_workbench_core::InstancePanelMenuEntry {
            group: lunco_workbench_core::PanelMenuGroup::Lunica,
            title: "Graphs",
            instance: DEFAULT_MODELICA_GRAPH.0,
            perspective: Some(lunco_workbench_core::PerspectiveId::new("modelica_analyze")),
        })
    }

    fn title(&self, world: &World, instance: u64) -> String {
        let id = VizId(instance);
        if id == DEFAULT_MODELICA_GRAPH {
            return "Graphs".into();
        }
        world
            .get_resource::<VisualizationRegistry>()
            .and_then(|r| r.get(id))
            .map(|cfg| cfg.title.clone())
            .unwrap_or_else(|| format!("Plot #{instance}"))
    }

    fn shows_retained_body(&self, world: &World, instance: u64) -> bool {
        world
            .get_resource::<VisualizationRegistry>()
            .is_some_and(|plots| plots.get(VizId(instance)).is_some())
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx, instance: u64) {
        let plot = VizId(instance);
        let known = ctx
            .resource::<VisualizationRegistry>()
            .is_some_and(|plots| plots.get(plot).is_some());
        if !known && plot == DEFAULT_MODELICA_GRAPH {
            ctx.resource_scope::<VisualizationRegistry, _>(|_, plots| {
                ensure_default_modelica_graph(plots);
            });
        } else if !known {
            // The dock layout may be older than the plots: the registry says
            // which there are.
            ctx.trigger(lunco_workbench_core::commands::CloseTab {
                kind: MODELICA_PLOT_KIND.as_str().to_owned(),
                instance,
            });
            return;
        }
        // The plot under the pointer is the one the Model State panel and the
        // run buttons work on; the first one drawn is, until the pointer says.
        let pointed = ui.rect_contains_pointer(ui.max_rect());
        let active = ctx.resource::<ActivePlot>().copied().unwrap_or_default();
        if active.0.is_none() || (pointed && active.0 != Some(plot)) {
            ctx.resource_scope::<ActivePlot, _>(|_, active| active.0 = Some(plot));
        }
        lunco_viz::host_plot(ui, ctx, plot);
    }
}

/// Give the Modelica plot tabs their sheets and their rows in the plot options.
pub(crate) fn install_plot_tabs(
    mut kinds: ResMut<lunco_viz::PlotTabKinds>,
    mut options: ResMut<lunco_viz::PlotOptionRows>,
) {
    kinds.add(MODELICA_PLOT_KIND);
    options.add(run_option_rows);
}

/// The Twin whose runs the plots draw: the one of the Modelica document the
/// Experiments panel is on.
fn runs_twin(world: &World) -> Option<TwinId> {
    let doc = crate::ui::doc_pin::resolved_experiments_doc(world)?;
    world
        .get_resource::<crate::ui::document_context::ModelicaDocuments>()?
        .host(doc)?;
    Some(lunco_modelica_core::sim_target::twin_id_for_doc(doc))
}

/// The runs of `twin` that this session may show, oldest first.
fn runs<'a>(world: &'a World, twin: &TwinId) -> impl Iterator<Item = &'a Experiment> {
    let registry = world.resource::<ExperimentRegistry>();
    let listed = registry.list_for_twin(twin).iter();
    listed.filter(|run| crate::ui::doc_pin::run_is_in_active_scope(world, run.id))
}

/// The last two parts of a dotted name, which tell nested components apart in
/// a legend without filling it.
fn short_name(variable: &str) -> String {
    let parts: Vec<&str> = variable.split('.').collect();
    match parts.as_slice() {
        [.., parent, leaf] if parts.len() > 2 => format!("…{parent}.{leaf}"),
        _ => variable.to_owned(),
    }
}

/// Show every finished run in the plot once, and with the first of them the
/// variables that change most when the user chose none. A run the user hides
/// afterwards stays hidden.
fn show_finished_runs(
    world: &World,
    states: &mut Mut<PlotPanelStates>,
    plot: VizId,
    twin: &TwinId,
) {
    if states.get(plot).and_then(|state| state.last_twin.as_ref()) != Some(twin) {
        states.sync_twin(plot, twin);
    }
    let shown = states.get(plot).map(|state| &state.auto_shown);
    let finished: Vec<&Experiment> = runs(world, twin)
        .filter(|run| run.result.is_some() && shown.is_none_or(|shown| !shown.contains(&run.id)))
        .collect();
    let Some(newest) = finished.last().and_then(|run| run.result.clone()) else {
        return;
    };
    let state = states.entry(plot);
    for run in finished {
        state.visible_experiments.insert(run.id);
        state.auto_shown.insert(run.id);
    }
    if !state.auto_show_attempted && state.picked_vars.is_empty() {
        let mut spread: Vec<(&String, f64)> = newest
            .series
            .iter()
            .map(|(name, values)| {
                let count = values.len().max(1) as f64;
                let mean = values.iter().sum::<f64>() / count;
                let variance = values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / count;
                (name, variance)
            })
            .filter(|(_, variance)| variance.is_finite() && *variance > 1e-12)
            .collect();
        spread.sort_by(|a, b| b.1.total_cmp(&a.1));
        let chosen = spread.into_iter().take(FIRST_VARIABLES);
        state
            .picked_vars
            .extend(chosen.map(|(name, _)| name.clone()));
    }
    state.auto_show_attempted = true;
}

/// What the runs add to one plot.
fn overlay(
    world: &World,
    states: &PlotPanelStates,
    plot: VizId,
    twin: Option<&TwinId>,
) -> PlotOverlay {
    let state = states.get(plot);
    let mut overlay = PlotOverlay {
        picked: state.and_then(|state| state.scrub_time),
        // The Experiments panel lists the live model as a run of its own, which
        // a plot shows from the moment it is on a Twin.
        signals_hidden: twin.is_some()
            && state.is_some_and(|state| {
                state.last_twin.is_some()
                    && !state.visible_experiments.contains(&ExperimentId::live())
            }),
        ..default()
    };
    let Some(twin) = twin else {
        overlay.note =
            Some("Tick channels in Signals, or open a Modelica model to see its runs.".into());
        return overlay;
    };
    let Some(state) = state else {
        return overlay;
    };
    let curves = world.resource::<ExperimentsViewModel>();
    let mut finished = 0;
    for run in runs(world, twin) {
        let Some(result) = &run.result else {
            continue;
        };
        finished += 1;
        if !state.visible_experiments.contains(&run.id) {
            continue;
        }
        // The picked variables are sorted, so a variable keeps its colour.
        for (index, variable) in state.picked_vars.iter().enumerate() {
            if curves.series_for(run.id, variable).is_none() {
                continue;
            }
            let unit = result.meta.variable_metadata.get(variable);
            let unit = unit.and_then(|meta| meta.unit.as_deref());
            let name = short_name(variable);
            let label = match unit.filter(|unit| !unit.is_empty()) {
                Some(unit) => format!("{} · {name} [{unit}]", run.name),
                None => format!("{} · {name}", run.name),
            };
            // Colour tells the variables apart and a dashed line the later
            // runs, or colour the runs when the user asks for that.
            let (r, g, b) = if state.color_by_run {
                palette_color(run.color_hint)
            } else {
                palette_color(index as u8)
            };
            overlay.series.push(RuntimeUiChartSeriesDefinition {
                prim: run_source(run.id),
                signal: variable.clone(),
                label,
                rgb: Some([r, g, b]),
                dashed: if state.color_by_run {
                    index % 2 == 1
                } else {
                    run.color_hint % 2 == 1
                },
                ends: true,
                ..default()
            });
        }
    }
    // A model that the open Twin does not own keeps its runs out of the Twin.
    let registry = world.resource::<ExperimentRegistry>();
    let kept_out = finished == 0
        && registry
            .list_for_twin(twin)
            .iter()
            .any(|run| run.result.is_some());
    overlay.note = Some(
        if kept_out {
            "The runs of this model are not drawn: the open Twin does not own the model."
        } else if finished == 0 {
            "No runs yet. Use Fast Run in the model toolbar, or tick live channels in Signals."
        } else if state.picked_vars.is_empty() {
            "Tick variables in Model State to plot them."
        } else {
            "The runs shown did not record the ticked variables."
        }
        .into(),
    );
    overlay
}

/// Publish what the runs add to every open plot tab.
pub(crate) fn publish_run_curves(world: &mut World) {
    let layout = world.resource::<WorkbenchSnapshot>();
    let plots = layout.instances_in_order(MODELICA_PLOT_KIND);
    let twin = runs_twin(world);
    let overlays = world.resource_scope(|world, mut states: Mut<PlotPanelStates>| {
        let mut overlays = Vec::with_capacity(plots.len());
        for plot in plots.into_iter().map(VizId) {
            if let Some(twin) = &twin {
                show_finished_runs(world, &mut states, plot, twin);
            }
            overlays.push((plot, overlay(world, &states, plot, twin.as_ref())));
        }
        overlays
    });
    PlotOverlays::publish(world.resource_mut(), OWNER, overlays);
}

#[derive(Default)]
pub(crate) struct RunFeed {
    requests: Option<u64>,
    runs: Option<Tick>,
}

/// Answer the charts' requests for the samples of runs. A run is finished, so
/// its samples are read again only when the charts ask for other spans or the
/// runs change.
pub(crate) fn feed_run_curves(world: &mut World, mut state: Local<RunFeed>) {
    let requests = Some(world.resource::<RuntimeUiChartFeeds>().0.revision());
    let runs = Some(world.resource_ref::<ExperimentsViewModel>().last_changed());
    if (state.requests, state.runs) == (requests, runs) {
        return;
    }
    (state.requests, state.runs) = (requests, runs);
    let curves = world.resource::<ExperimentsViewModel>();
    let registry = world.resource::<ExperimentRegistry>();
    let mut result = BTreeMap::new();
    for request in world.resource::<RuntimeUiChartFeeds>().0.requests() {
        let Some(run) = run_of(&request.prim) else {
            continue;
        };
        result.insert(request.clone(), run_series(curves, registry, run, request));
    }
    let mine = |request: &ChartSeriesRequest| run_of(&request.prim).is_some();
    let mut feeds = world.resource_mut::<RuntimeUiChartFeeds>();
    feeds.0.publish(mine, result);
}

fn run_series(
    curves: &ExperimentsViewModel,
    registry: &ExperimentRegistry,
    run: ExperimentId,
    request: &ChartSeriesRequest,
) -> Result<Option<ChartSeries>, String> {
    if request.x.is_some() {
        return Err("a run is drawn over time".into());
    }
    let Some(samples) = curves.series_for(run, &request.signal) else {
        return Ok(None);
    };
    let Some((first, last)) = samples.first().zip(samples.last()) else {
        return Ok(None);
    };
    let result = registry.get(run).and_then(|run| run.result.as_ref());
    let meta = result.and_then(|result| result.meta.variable_metadata.get(&request.signal));
    Ok(Some(ChartSeries {
        unit: meta.and_then(|meta| meta.unit.clone()),
        history: (first.0, last.0),
        points: decimate_chart_samples(&samples, request.span).into(),
    }))
}

/// The plot of a Modelica tab that a chart draws.
fn tab_plot(world: &World, chart: &str) -> Option<VizId> {
    let plot = lunco_viz::plot_of(chart)?;
    let layout = world.resource::<WorkbenchSnapshot>();
    let open = layout.instances_in_order(MODELICA_PLOT_KIND);
    open.contains(&plot.raw()).then_some(plot)
}

/// A press in a plot sets the time that the plots mark and the diagrams show.
pub(crate) fn on_plot_picked(picked: On<RuntimeUiChartPicked>, mut commands: Commands) {
    let picked = picked.event().clone();
    commands.queue(move |world: &mut World| {
        if let Some(plot) = tab_plot(world, &picked.chart) {
            let mut states = world.resource_mut::<PlotPanelStates>();
            states.set_scrub(plot, Some(picked.time));
        }
    });
}

/// A run's curve taken out of the legend unticks its variable in that plot.
pub(crate) fn on_run_curve_removed(edit: On<RuntimeUiChartSignalEdit>, mut commands: Commands) {
    let edit = edit.event().clone();
    if edit.add || run_of(&edit.signal.prim).is_none() {
        return;
    }
    commands.queue(move |world: &mut World| {
        if let Some(plot) = tab_plot(world, &edit.chart) {
            let mut states = world.resource_mut::<PlotPanelStates>();
            states.set_var(plot, edit.signal.signal.clone(), false);
        }
    });
}

fn edit_state(
    plot: VizId,
    edit: impl Fn(&mut lunco_experiments_ui::PlotPanelState),
) -> impl Fn(&mut PanelCtx) {
    move |ctx| {
        ctx.resource_scope::<PlotPanelStates, _>(|_, states| edit(states.entry(plot)));
    }
}

/// The runs and result variables of a Modelica plot tab, in the plot's options.
fn run_option_rows(rows: &mut Rows, ctx: &mut PanelCtx, plot: VizId) {
    let layout = ctx.resource_expect::<WorkbenchSnapshot>();
    if !layout
        .instances_in_order(MODELICA_PLOT_KIND)
        .contains(&plot.raw())
    {
        return;
    }
    let state = ctx.resource_expect::<PlotPanelStates>().get(plot).cloned();
    let state = state.unwrap_or_default();
    let twin = crate::ui::doc_pin::resolved_experiments_doc_ctx(ctx)
        .map(lunco_modelica_core::sim_target::twin_id_for_doc);
    let finished: Vec<(ExperimentId, String)> = twin
        .iter()
        .flat_map(|twin| {
            ctx.resource_expect::<ExperimentRegistry>()
                .list_for_twin(twin)
        })
        .filter(|run| run.result.is_some())
        .filter(|run| crate::ui::context::run_is_in_active_scope(ctx, run.id))
        .map(|run| (run.id, run.name.clone()))
        .collect();

    if rows.section("runs", &format!("Runs ({})", finished.len()), true) {
        let live = ExperimentId::live();
        let shown = |run: &ExperimentId| state.visible_experiments.contains(run);
        rows.hint("The signals of the running model").flag(
            "live",
            "Live signals",
            shown(&live),
            move |ctx, on| {
                edit_state(plot, |state| {
                    if on {
                        state.visible_experiments.insert(live);
                    } else {
                        state.visible_experiments.remove(&live);
                    }
                })(ctx)
            },
        );
        for (index, (run, name)) in finished.iter().enumerate() {
            let run = *run;
            rows.flag(
                &format!("run-{index}"),
                name,
                shown(&run),
                move |ctx, on| {
                    edit_state(plot, |state| {
                        if on {
                            state.visible_experiments.insert(run);
                        } else {
                            state.visible_experiments.remove(&run);
                        }
                    })(ctx)
                },
            );
        }
        if finished.is_empty() {
            rows.note("No runs yet. Use Fast Run in the model toolbar.");
        }
        rows.hint("Off, colour tells the variables apart and a dashed line the runs.")
            .flag(
                "by_run",
                "Colour by run",
                state.color_by_run,
                move |ctx, on| edit_state(plot, |state| state.color_by_run = on)(ctx),
            );
    }

    let variables = state.picked_vars.len();
    if rows.section(
        "variables",
        &format!("Result variables ({variables})"),
        true,
    ) {
        for (index, variable) in state.picked_vars.iter().enumerate() {
            let name = variable.clone();
            rows.flag(
                &format!("variable-{index}"),
                variable,
                true,
                move |ctx, _| {
                    edit_state(plot, |state| {
                        state.picked_vars.remove(&name);
                    })(ctx)
                },
            );
        }
        rows.note("Tick the variables of a model in Model State.");
        rows.action("choose", "Open Model State", |ctx| {
            ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                id: crate::ui::panels::telemetry::MODEL_STATE.to_owned(),
            });
        });
    }

    if rows.section("tab", "This plot", true) {
        if let Some(time) = state.scrub_time {
            rows.value("cursor", "Time cursor", format!("{time:.3} s"));
            rows.action("cursor_clear", "Clear the time cursor", move |ctx| {
                edit_state(plot, |state| state.scrub_time = None)(ctx)
            });
        }
        rows.action("new", "New plot", |ctx| {
            ctx.trigger(crate::ui::commands::NewPlotPanel::default());
        });
        rows.hint("A new tab with the same signals and variables")
            .action("duplicate", "Duplicate", move |ctx| {
                ctx.trigger(crate::ui::commands::NewPlotPanel {
                    source: plot.raw(),
                    ..default()
                });
            });
        rows.action("csv", "Export CSV", move |ctx| {
            ctx.trigger(ExportGraphRequested { viz: plot });
        });
    }
}

/// Gather the plot's bound signals, pop a native save-file picker,
/// and export exact samples with seconds on the time axis.
fn export_graph_to_csv(world: &mut World, viz_id: VizId) {
    struct Column {
        label: String,
        data: Vec<(f64, f64)>,
    }
    let mut columns: Vec<Column> = Vec::new();

    // 1. Collect live signals from SignalRegistry
    {
        let reg = world.get_resource::<lunco_viz::SignalRegistry>();
        let viz_reg = world.get_resource::<VisualizationRegistry>();
        if let (Some(reg), Some(viz_reg)) = (reg, viz_reg) {
            if let Some(cfg) = viz_reg.get(viz_id) {
                // If "Interactive Live" is hidden in experiments, skip live
                // signals if they are Modelica signals.
                let show_live = world
                    .get_resource::<lunco_experiments_ui::PlotPanelStates>()
                    .map(|s| s.is_visible(viz_id, ExperimentId::live()))
                    .unwrap_or(true);

                if show_live {
                    for binding in &cfg.inputs {
                        if let Some(hist) = reg.scalar_history(&binding.source) {
                            let label = binding.label.clone().unwrap_or_else(|| {
                                let channel = lunco_viz::display_channel_label(
                                    &binding.source.path,
                                    reg.meta(&binding.source)
                                        .and_then(|meta| meta.group_path.as_deref()),
                                    reg.meta(&binding.source)
                                        .and_then(|meta| meta.unit.as_deref()),
                                    world
                                        .get_resource::<lunco_viz::TelemetryDisplaySettings>()
                                        .expect(
                                            "LuncoVizPlugin installs telemetry display settings",
                                        )
                                        .show_generated_names,
                                );
                                format!("Live · {channel}")
                            });
                            let mut data = Vec::new();
                            for s in hist.iter() {
                                data.push((s.time, s.value));
                            }
                            columns.push(Column { label, data });
                        }
                    }
                }
            }
        }
    }

    // 2. Collect visible experiment curves
    {
        let reg = world.get_resource::<ExperimentRegistry>();
        let states = world.get_resource::<lunco_experiments_ui::PlotPanelStates>();
        if let (Some(reg), Some(states)) = (reg, states) {
            let visible = states.visible(viz_id);
            let picked = states.picked(viz_id);
            let doc_id = crate::ui::doc_pin::resolved_experiments_doc(world);
            let twin = doc_id.map(lunco_modelica_core::sim_target::twin_id_for_doc);

            if let Some(twin) = twin {
                for exp in reg.list_for_twin(&twin) {
                    if !visible.contains(&exp.id) {
                        continue;
                    }
                    if let Some(result) = &exp.result {
                        for var in &picked {
                            if let Some(series) = result.series.get(var) {
                                let label = format!("{} · {}", exp.name, var);
                                let mut data = Vec::new();
                                for (i, &t) in result.times.iter().enumerate() {
                                    if let Some(&v) = series.get(i) {
                                        data.push((t, v));
                                    }
                                }
                                columns.push(Column { label, data });
                            }
                        }
                    }
                }
            }
        }
    }

    if columns.is_empty() {
        return;
    }

    let columns: Vec<_> = columns
        .into_iter()
        .map(|column| (column.label, column.data))
        .collect();
    crate::ui::panels::csv_export::export_columns(
        world,
        format!("modelica_plot_{}.csv", viz_id.0),
        columns,
    );
}
