//! Line plots as charts of the runtime UI.
//!
//! [`VisualizationConfig`] and [`LinePlotStyle`] say what a plot shows. This
//! module turns one into the chart a surface draws, answers the charts'
//! requests from the [`SignalRegistry`] and applies what the user drops on a
//! chart or removes from it. Another owner adds curves that are no signals of
//! the scene with a [`PlotOverlay`].

use std::collections::BTreeMap;

use bevy::ecs::change_detection::Tick;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures_lite::future};
use lunco_exposure_core::{
    ChartSeries, ChartSeriesRequest, ChartSpan, EXPOSURE_UPDATE_HZ, decimate_chart_samples,
    pair_chart_samples,
};
use lunco_ui::{
    RuntimeUiChartDefinition, RuntimeUiChartFeeds, RuntimeUiChartSeriesDefinition,
    RuntimeUiChartSignalEdit, RuntimeUiChartUnit,
};
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_viz_core::VizId;

use crate::VisualizationRegistry;
use crate::kinds::line_plot::LinePlotStyle;
use crate::signal::{SignalMeta, SignalRef, SignalRegistry};
use crate::telemetry_browser::TelemetryDisplaySettings;
use crate::viz::{SignalBinding, VisualizationConfig};

/// Starts the source name of an entity.
const ENTITY: &str = "entity:";
/// The most series one chart draws.
pub(crate) const MAX_SERIES: usize = 16;

/// Whether a chart's source name stands for an owner of signals in the scene:
/// [`source_name`] or the path of a prim. Any other name belongs to the owner
/// of a [`PlotOverlay`].
pub fn is_scene_source(source: &str) -> bool {
    source.starts_with(ENTITY) || source.starts_with('/')
}

/// Curves another owner adds to a plot: ones that are no signals of the scene,
/// such as the finished runs of an experiment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlotOverlay {
    /// Drawn after the plot's signals. A series' `prim` is a source name of
    /// the owner's own, not a scene source; the owner answers the requests for
    /// it in [`RuntimeUiChartFeeds`].
    pub series: Vec<RuntimeUiChartSeriesDefinition>,
    /// The plot's own signals are left out.
    pub signals_hidden: bool,
    /// Said in place of the curves while the plot has none.
    pub note: Option<String>,
    /// A time to mark with a vertical line.
    pub picked: Option<f64>,
}

/// The overlays of the plots, by the owner that publishes them.
#[derive(Resource, Default)]
pub struct PlotOverlays(BTreeMap<&'static str, BTreeMap<u64, PlotOverlay>>);

impl PlotOverlays {
    /// Replace everything `owner` adds to plots.
    pub fn publish(
        mut this: Mut<Self>,
        owner: &'static str,
        overlays: impl IntoIterator<Item = (VizId, PlotOverlay)>,
    ) {
        let overlays: BTreeMap<u64, PlotOverlay> = overlays
            .into_iter()
            .map(|(plot, overlay)| (plot.raw(), overlay))
            .collect();
        if this.0.get(owner) != Some(&overlays) {
            this.0.insert(owner, overlays);
        }
    }

    /// What is added to `plot`.
    pub fn of(&self, plot: VizId) -> Option<&PlotOverlay> {
        self.0.values().find_map(|plots| plots.get(&plot.raw()))
    }
}

/// The name a chart has for the owner of a signal.
pub(crate) fn source_name(entity: Entity) -> String {
    format!("{ENTITY}{}", entity.to_bits())
}

/// The entity a chart's source name stands for: [`source_name`], or the path of
/// a prim.
pub(crate) fn source_entity(world: &mut World, name: &str) -> Option<Entity> {
    if name.starts_with(ENTITY) {
        return source_entity_of(name);
    }
    let mut prims = world.query::<(Entity, &UsdPrimPath)>();
    let mut found = prims
        .iter(world)
        .filter(|(_, prim)| prim.path == name)
        .map(|(entity, _)| entity);
    let entity = found.next()?;
    // Two loaded stages may hold the same path; then the name says too little.
    found.next().is_none().then_some(entity)
}

/// The entity of a [`source_name`].
pub(crate) fn source_entity_of(name: &str) -> Option<Entity> {
    Entity::try_from_bits(name.strip_prefix(ENTITY)?.parse().ok()?)
}

/// The name of a signal with its owner: `axle_torque` alone does not tell four
/// wheels apart.
pub(crate) fn owned_label(
    owner: &str,
    signal: &SignalRef,
    meta: Option<&SignalMeta>,
    generated_names: bool,
) -> String {
    let group = meta.and_then(|meta| meta.group_path.as_deref());
    let unit = meta.and_then(|meta| meta.unit.as_deref());
    let channel = crate::signal::display_channel_label(&signal.path, group, unit, generated_names);
    if group.is_some() {
        format!("{owner} · {channel}")
    } else {
        format!("[{owner}.{channel}]")
    }
}

/// The name of a signal for a legend or a list.
pub(crate) fn signal_label(world: &World, signal: &SignalRef) -> String {
    let owner = world.get::<Name>(signal.entity).map_or_else(
        || "Unnamed entity".to_owned(),
        |name| {
            lunco_core::entity_display_name(
                Some(name),
                world.get::<lunco_core::markers::Callsign>(signal.entity),
                world.get::<lunco_core::CatalogEntryId>(signal.entity),
            )
        },
    );
    let meta = world.resource::<SignalRegistry>().meta(signal);
    let generated = world
        .resource::<TelemetryDisplaySettings>()
        .show_generated_names;
    owned_label(&owner, signal, meta, generated)
}

/// The legend text of a binding: the label the user gave it or the signal's
/// name, with the unit.
pub(crate) fn binding_label(world: &World, binding: &SignalBinding) -> String {
    let label = binding
        .label
        .clone()
        .unwrap_or_else(|| signal_label(world, &binding.source));
    let meta = world.resource::<SignalRegistry>().meta(&binding.source);
    let unit = meta
        .and_then(|meta| meta.unit.as_deref())
        .filter(|unit| !unit.is_empty() && *unit != "1");
    unit.map_or_else(|| label.clone(), |unit| format!("{label} [{unit}]"))
}

fn series(world: &World, signal: &SignalRef, label: String) -> RuntimeUiChartSeriesDefinition {
    let color = world
        .resource::<lunco_theme::Theme>()
        .plot
        .color_for_path(&signal.path);
    RuntimeUiChartSeriesDefinition {
        prim: source_name(signal.entity),
        signal: signal.path.clone(),
        label,
        rgb: Some([color.r(), color.g(), color.b()]),
        ..default()
    }
}

/// The chart's id for a plot.
pub(crate) fn chart_id(plot: VizId) -> String {
    format!("plot-{}", plot.raw())
}

/// The plot a chart draws.
pub fn plot_of(chart: &str) -> Option<VizId> {
    chart.strip_prefix("plot-")?.parse().ok().map(VizId)
}

/// The signals a plot draws.
pub(crate) fn shown_bindings(config: &VisualizationConfig) -> impl Iterator<Item = &SignalBinding> {
    config
        .inputs
        .iter()
        .filter(|binding| binding.role == "y" && binding.visible)
}

/// The chart of a plot, and how many of its curves do not fit. `time_axis`
/// names the axis the chart shares with others.
pub(crate) fn chart(
    world: &World,
    config: &VisualizationConfig,
    style: &LinePlotStyle,
    time_axis: Option<String>,
    overlay: Option<&PlotOverlay>,
) -> (RuntimeUiChartDefinition, usize) {
    let hidden = overlay.is_some_and(|overlay| overlay.signals_hidden);
    let mut series: Vec<_> = shown_bindings(config)
        .filter(|_| !hidden)
        .map(|binding| {
            let mut series = series(world, &binding.source, binding_label(world, binding));
            if let Some(rgb) = style.series_color {
                series.rgb = Some(rgb);
            }
            if let Some(color) = binding.color {
                series.rgb = Some([color.r(), color.g(), color.b()]);
            }
            series
        })
        .collect();
    if let Some(overlay) = overlay {
        series.extend(overlay.series.iter().cloned());
    }
    let left_out = series.len().saturating_sub(MAX_SERIES);
    series.truncate(MAX_SERIES);
    let x = style.x_signal.as_ref().map(|signal| {
        let label = style.x_label.clone();
        self::series(
            world,
            signal,
            label.unwrap_or_else(|| signal_label(world, signal)),
        )
    });
    let definition = RuntimeUiChartDefinition {
        id: chart_id(config.id),
        window_s: style.time_window_s,
        series,
        interactive: style.show_hover_values && x.is_none(),
        accepts_signals: true,
        time_axis: time_axis.filter(|_| x.is_none()),
        y_include: style.y_reference_range,
        log_y: style.log_y,
        unit: style.presentation_unit().map(|unit| RuntimeUiChartUnit {
            symbol: unit.symbol.clone(),
            scale: unit.scale,
            offset: unit.offset,
        }),
        line_width: Some(style.line_width),
        show_latest: style.show_latest_value,
        mixed_units: true,
        picked: overlay.and_then(|overlay| overlay.picked),
        x,
        ..default()
    };
    (definition, left_out)
}

/// Add a dropped signal to its plot, or take a removed one out.
pub(crate) fn edit_plot_signals(edit: On<RuntimeUiChartSignalEdit>, mut commands: Commands) {
    let edit = edit.event().clone();
    let Some(plot) = plot_of(&edit.chart) else {
        return;
    };
    if !is_scene_source(&edit.signal.prim) {
        return;
    }
    commands.queue(move |world: &mut World| {
        let Some(entity) = source_entity(world, &edit.signal.prim) else {
            warn!(
                "[plot] no single owner of signals is `{}`",
                edit.signal.prim
            );
            return;
        };
        let signal = SignalRef::new(entity, edit.signal.signal.clone());
        let mut plots = world.resource_mut::<VisualizationRegistry>();
        let Some(config) = plots.get_mut(plot) else {
            return;
        };
        if !edit.add {
            config.inputs.retain(|binding| binding.source != signal);
        } else if !config.inputs.iter().any(|binding| binding.source == signal) {
            config.inputs.push(SignalBinding::live(signal, "y"));
        }
    });
}

type FeedResult = BTreeMap<ChartSeriesRequest, Result<Option<ChartSeries>, String>>;

#[derive(Default)]
pub(crate) struct FeedState {
    revision: Option<u64>,
    signals_changed: Option<Tick>,
    started: Option<f64>,
    /// A requested history was not there yet. The window mirrors a history
    /// once it is read, so the next batch asks again.
    waiting: bool,
    task: Option<Task<FeedResult>>,
}

fn chart_series(
    samples: &[(f64, f64)],
    across: Option<&[(f64, f64)]>,
    unit: Option<String>,
    span: ChartSpan,
) -> Option<ChartSeries> {
    let (first, last) = samples.first().zip(samples.last())?;
    let points = match across {
        None => decimate_chart_samples(samples, span),
        Some(across) => pair_chart_samples(across, samples, span),
    };
    Some(ChartSeries {
        unit,
        history: (first.0, last.0),
        points: points.into(),
    })
}

/// Answer the charts' requests for signals. The histories are reduced on the
/// compute pool, one batch at a time and no faster than the charts are drawn.
pub(crate) fn feed_plots(world: &mut World, mut state: Local<FeedState>) {
    if let Some(task) = state.task.as_mut()
        && let Some(result) = future::block_on(future::poll_once(task))
    {
        state.task = None;
        let mut feeds = world.resource_mut::<RuntimeUiChartFeeds>();
        feeds
            .0
            .publish(|request| is_scene_source(&request.prim), result);
    }
    let revision = Some(world.resource::<RuntimeUiChartFeeds>().0.revision());
    let signals_changed = Some(world.resource_ref::<SignalRegistry>().last_changed());
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let due = state
        .started
        .is_none_or(|started| now - started >= 1.0 / f64::from(EXPOSURE_UPDATE_HZ));
    let stale =
        state.waiting || state.revision != revision || state.signals_changed != signals_changed;
    if state.task.is_some() || !stale || !due {
        return;
    }
    (state.revision, state.signals_changed) = (revision, signals_changed);
    state.started = Some(now);
    let feeds = &world.resource::<RuntimeUiChartFeeds>().0;
    let asked = feeds.requests().iter();
    let requests: Vec<_> = asked
        .filter(|request| is_scene_source(&request.prim))
        .cloned()
        .collect();
    state.waiting = false;
    if requests.is_empty() {
        return;
    }
    let mut result = FeedResult::new();
    let mut work = Vec::new();
    for request in requests {
        let entity = source_entity(world, &request.prim);
        let across = request.x.clone();
        let across = across.map(|(prim, signal)| (source_entity(world, &prim), signal));
        let signals = world.resource::<SignalRegistry>();
        let history = |entity: Option<Entity>, signal: &str| {
            let signal = SignalRef::new(entity?, signal.to_owned());
            let unit = signals.meta(&signal).and_then(|meta| meta.unit.clone());
            let history = signals.scalar_history(&signal)?;
            (!history.is_empty()).then(|| (unit, history.snapshot()))
        };
        // A signal that is not there is waited for: a reloaded scene brings it
        // back, and its plot says that it waits.
        let Some((unit, samples)) = history(entity, &request.signal) else {
            state.waiting = true;
            continue;
        };
        let across = match across {
            None => None,
            Some((entity, signal)) => match history(entity, &signal) {
                Some((_, samples)) => Some(samples),
                None => {
                    state.waiting = true;
                    continue;
                }
            },
        };
        work.push((request, unit, samples, across));
    }
    if work.is_empty() {
        return;
    }
    state.task = Some(AsyncComputeTaskPool::get().spawn(async move {
        let read = |snapshot: crate::signal::ScalarHistorySnapshot| -> Vec<(f64, f64)> {
            let samples = snapshot.into_samples().into_iter();
            samples.map(|sample| (sample.time, sample.value)).collect()
        };
        for (request, unit, samples, across) in work {
            let across = across.map(read);
            let series = chart_series(&read(samples), across.as_deref(), unit, request.span);
            result.insert(request, Ok(series));
        }
        result
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LINE_PLOT_KIND, ViewTarget};

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<SignalRegistry>();
        world.init_resource::<TelemetryDisplaySettings>();
        world.insert_resource(lunco_theme::Theme::default());
        world
    }

    fn plot(signals: usize) -> VisualizationConfig {
        let signal = |index| SignalRef::new(Entity::from_raw_u32(7).unwrap(), format!("s{index}"));
        VisualizationConfig {
            id: VizId(3),
            title: "Plot".into(),
            kind: LINE_PLOT_KIND,
            view: ViewTarget::Panel2D,
            inputs: (0..signals)
                .map(|index| SignalBinding::live(signal(index), "y"))
                .collect(),
            style: serde_json::Value::Null,
        }
    }

    #[test]
    fn a_chart_draws_the_first_sixteen_signals_and_counts_the_others() {
        let world = world();
        let style = LinePlotStyle::default();
        let (chart, left_out) = chart(&world, &plot(18), &style, Some("grid".into()), None);
        assert_eq!((chart.series.len(), left_out), (MAX_SERIES, 2));
        assert_eq!(plot_of(&chart.id), Some(VizId(3)));
        assert!(chart.interactive && chart.time_axis.is_some());
    }

    #[test]
    fn a_plot_over_a_signal_has_no_time_axis() {
        let world = world();
        let style = LinePlotStyle {
            x_signal: Some(SignalRef::new(Entity::from_raw_u32(7).unwrap(), "s0")),
            x_label: Some("Angle".into()),
            ..default()
        };
        let (chart, _) = chart(&world, &plot(2), &style, Some("grid".into()), None);
        assert_eq!(chart.x.as_ref().map(|x| x.label.as_str()), Some("Angle"));
        assert!(!chart.interactive && chart.time_axis.is_none());
    }

    #[test]
    fn an_overlay_adds_its_curves_and_can_hide_the_signals() {
        let world = world();
        let style = LinePlotStyle::default();
        let run = RuntimeUiChartSeriesDefinition {
            prim: "run:1".into(),
            signal: "height".into(),
            label: "Run 1 · height".into(),
            ..default()
        };
        let mut overlay = PlotOverlay {
            series: vec![run.clone()],
            picked: Some(2.0),
            ..default()
        };
        let (chart, _) = chart(&world, &plot(2), &style, None, Some(&overlay));
        assert_eq!(chart.series.len(), 3);
        assert_eq!((chart.series.last(), chart.picked), (Some(&run), Some(2.0)));
        overlay.signals_hidden = true;
        let (chart, _) = super::chart(&world, &plot(2), &style, None, Some(&overlay));
        assert_eq!(chart.series, [run]);
        assert!(!is_scene_source("run:1") && is_scene_source("/Rover"));
    }

    #[test]
    fn the_name_of_a_source_leads_back_to_its_entity() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let name = source_name(entity);
        assert_eq!(source_entity(&mut world, &name), Some(entity));
        assert_eq!(source_entity(&mut world, "/Rover/Wheel"), None);
    }

    #[test]
    fn a_series_over_a_signal_pairs_the_samples_by_time() {
        let samples = [(0.0, 1.0), (1.0, 2.0)];
        let across = [(0.0, 10.0), (1.0, 20.0)];
        let series = chart_series(&samples, Some(&across), None, ChartSpan::WHOLE).unwrap();
        assert_eq!(&*series.points, &[(10.0, 1.0), (20.0, 2.0)]);
        assert_eq!(series.history, (0.0, 1.0));
        assert!(chart_series(&[], None, None, ChartSpan::WHOLE).is_none());
    }
}
