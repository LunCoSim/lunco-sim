//! `<chart>` for runtime UI surfaces: recent signal history, declared in the
//! manifest and drawn on the GPU.
//!
//! ```html
//! <chart id="moisture-chart" tag:ui_chart="moisture" />
//! ```
//!
//! The surface's manifest declares the chart `moisture`, or the application
//! publishes it (`chart_published`): up to sixteen series,
//! each a prim path and signal path, a time window, an optional reference line
//! and telemetry event names to mark. The chart asks
//! [`lunco_exposure_core::ChartFeeds`] for the series; the application's
//! feeder decimates their history off the UI thread. The plot is one
//! [`MaterialNode`] whose shader draws the lines, gaps, grid, reference line
//! and markers from normalized points, so it resizes with its node and costs
//! one draw. Axis limits with the unit, the time span and the legend are
//! child text nodes. Colours come from the theme. Classes for the stylesheet:
//! `chart-legend`, `chart-series`, `chart-reference`, `chart-plot` and
//! `chart-axis` (with `chart-axis-max`, `chart-axis-min`, `chart-axis-span` and
//! `chart-axis-latest`).
//! Series and the reference line colour their own legend entries; do not set
//! `color` on `chart-series` or `chart-reference`.
//! The stylesheet lays out the chart itself, normally
//! `chart { flex-direction: column; }` with a size, so the plot fills the
//! space below the legend.
//!
//! A series whose prim or signal is missing raises a `binding-source-missing`
//! diagnostic, and one whose unit differs from the chart's first series a
//! `value-dropped` diagnostic; neither is drawn, and its legend entry has the
//! class `undrawn`. `chart_control` holds zoom, pan, the cursor and dropped
//! signals.

use super::chart_control::*;
use super::chart_published::*;
use super::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use bevy::ui_render::prelude::{MaterialNode, UiMaterial, UiMaterialPlugin};
use lunco_exposure_core::{
    CHART_MAX_POINTS, ChartFeeds, ChartSeries, ChartSeriesRequest, ChartSpan,
    RUNTIME_UI_DIAGNOSTIC_PRODUCER,
};
pub(super) use lunco_viz_core::with_unit;
use lunco_viz_core::{axis_range, format_span, format_value};
use std::collections::BTreeSet;

/// The points of all series fill a 32 KiB uniform; graphics devices guarantee
/// 64 KiB on desktop.
pub(super) const MAX_SERIES: usize = 16;
/// The `y` of a point that is a gap.
const GAP: f32 = -1e30;
const DEFAULT_LINE_WIDTH: f32 = 1.8;
const MAX_MARKERS_DRAWN: usize = 16;
const SHADER: &str = "shaders/runtime_ui_chart.wesl";
pub(super) const COLOR_NAMES: [&str; 11] = [
    "accent",
    "ok",
    "caution",
    "danger",
    "text",
    "muted",
    "input",
    "output",
    "signal",
    "physical",
    "mechanical",
];

/// Normalized chart data for the shader. Points are `(x, y)`, two to a vector,
/// with `x` across the window and `y` up the axis, both in `0..=1`.
#[derive(Clone, Debug, ShaderType)]
struct ChartUniform {
    /// Series count, marker count, reference `y`, reference shown.
    header: Vec4,
    /// Half line width, picked `x` or below 0, one signal over another, unused.
    look: Vec4,
    /// Points per series.
    counts: [Vec4; MAX_SERIES / 4],
    /// 1 for a dashed series.
    dashes: [Vec4; MAX_SERIES / 4],
    colors: [Vec4; MAX_SERIES],
    grid: Vec4,
    reference_color: Vec4,
    marker_color: Vec4,
    /// Marker `x` positions, four per vector.
    markers: [Vec4; MAX_MARKERS_DRAWN / 4],
    points: [Vec4; MAX_SERIES * CHART_MAX_POINTS / 2],
}

impl Default for ChartUniform {
    fn default() -> Self {
        Self {
            header: Vec4::ZERO,
            look: Vec4::new(0.0, -1.0, 0.0, 0.0),
            counts: [Vec4::ZERO; MAX_SERIES / 4],
            dashes: [Vec4::ZERO; MAX_SERIES / 4],
            colors: [Vec4::ZERO; MAX_SERIES],
            grid: Vec4::ZERO,
            reference_color: Vec4::ZERO,
            marker_color: Vec4::ZERO,
            markers: [Vec4::ZERO; MAX_MARKERS_DRAWN / 4],
            points: [Vec4::ZERO; MAX_SERIES * CHART_MAX_POINTS / 2],
        }
    }
}

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone, Default)]
pub(super) struct ChartMaterial {
    #[uniform(0)]
    chart: ChartUniform,
}

impl UiMaterial for ChartMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
}

#[derive(Component)]
pub(super) struct ChartElement;

/// The nodes a chart owns once attached.
#[derive(Component)]
pub(super) struct ChartParts {
    legend: Entity,
    pub(super) plot: Entity,
    axis_max: Entity,
    axis_min: Entity,
    span: Entity,
    latest: Entity,
    material: Handle<ChartMaterial>,
    /// The chart definition the legend was built for, with its added series
    /// and which ones are drawn.
    built_for: Option<(RuntimeUiChartDefinition, Vec<bool>)>,
    /// The last data of the zoomed span of each series, shown until the feed
    /// has read the present span.
    zoomed: HashMap<(String, String), ChartSeries>,
    /// The value axis while the chart follows its newest samples.
    value_axis: lunco_viz_core::SteadyRange,
}

/// What a chart currently shows, for `InspectRuntimeUiCharts`.
#[derive(Component, Default, Clone, Debug)]
pub(super) struct ChartView {
    pub(super) surface: String,
    pub(super) chart: String,
    pub(super) unit: Option<String>,
    pub(super) time: ChartTime,
    range: Option<(f64, f64)>,
    markers: usize,
    /// The time the chart marks, when its owner picked one.
    picked: Option<f64>,
    pub(super) series: Vec<ChartSeriesView>,
    axis: [String; 3],
    latest: String,
    /// One signal is drawn over another instead of over time.
    pub(super) over_signal: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ChartSeriesView {
    pub(super) label: String,
    pub(super) data: Vec<(f64, f64)>,
    added: bool,
    points: usize,
    gaps: usize,
    last: Option<f64>,
    drawn: bool,
}

/// List the charts of mounted surfaces with what each one shows. `surface`
/// limits the list to one surface id; empty lists every chart.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiCharts {
    pub surface: String,
}

/// Validate a surface's chart declarations.
pub(super) fn validate_charts(
    surface: &str,
    interactive: bool,
    charts: &[RuntimeUiChartDefinition],
) -> Result<(), String> {
    let mut ids = HashSet::new();
    let mut axes = HashMap::new();
    for chart in charts {
        let at = format!("chart `{}` on `{surface}`", chart.id);
        if chart.id.trim().is_empty() || !ids.insert(chart.id.as_str()) {
            return Err(format!("{at}: a chart needs a unique, non-empty id"));
        }
        if chart
            .window_s
            .is_some_and(|window| !(window.is_finite() && window > 0.0))
        {
            return Err(format!(
                "{at}: window_s must be a positive number of seconds"
            ));
        }
        if (chart.series.is_empty() && !chart.accepts_signals) || chart.series.len() > MAX_SERIES {
            return Err(format!("{at}: a chart has 1 to {MAX_SERIES} series"));
        }
        if (chart.interactive || chart.accepts_signals) && !interactive {
            return Err(format!(
                "{at}: a chart that takes input needs an interactive surface"
            ));
        }
        if let Some(axis) = &chart.time_axis
            && *axes.entry(axis).or_insert(chart.window_s) != chart.window_s
        {
            return Err(format!(
                "{at}: charts on the time axis `{axis}` need the same window_s"
            ));
        }
        for series in &chart.series {
            if !series.prim.starts_with('/') {
                return Err(format!(
                    "{at}: series prim `{}` must be an absolute path",
                    series.prim
                ));
            }
            if series.signal.trim().is_empty() || series.label.trim().is_empty() {
                return Err(format!("{at}: every series needs a signal and a label"));
            }
            if let Some(color) = &series.color
                && !COLOR_NAMES.contains(&color.as_str())
            {
                return Err(format!(
                    "{at}: series colour `{color}` is not one of {}",
                    COLOR_NAMES.join(", ")
                ));
            }
        }
        if let Some(reference) = &chart.reference
            && !reference.value.is_finite()
        {
            return Err(format!("{at}: the reference value must be finite"));
        }
        if chart.markers.len() > MAX_MARKERS_DRAWN
            || chart.markers.iter().any(|m| m.trim().is_empty())
        {
            return Err(format!(
                "{at}: up to {MAX_MARKERS_DRAWN} non-empty marker event names"
            ));
        }
        if let Some([low, high]) = chart.y_include
            && !(low.is_finite() && high.is_finite() && low <= high)
        {
            return Err(format!("{at}: y_include must be a finite range"));
        }
        if let Some(unit) = &chart.unit
            && !(unit.scale.is_finite() && unit.scale != 0.0 && unit.offset.is_finite())
        {
            return Err(format!("{at}: a unit needs a finite scale other than zero"));
        }
        if chart
            .line_width
            .is_some_and(|width| !(0.5..=20.0).contains(&width))
        {
            return Err(format!("{at}: line_width must be 0.5 to 20"));
        }
        match (chart.y_min, chart.y_max) {
            (Some(min), Some(max)) if !(min.is_finite() && max.is_finite() && min < max) => {
                return Err(format!("{at}: y_min must be below y_max"));
            }
            (Some(limit), None) | (None, Some(limit)) if !limit.is_finite() => {
                return Err(format!("{at}: axis limits must be finite"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn request(
    chart: &RuntimeUiChartDefinition,
    series: &RuntimeUiChartSeriesDefinition,
    span: ChartSpan,
) -> ChartSeriesRequest {
    ChartSeriesRequest {
        prim: series.prim.clone(),
        signal: series.signal.clone(),
        x: chart.x.as_ref().map(|x| (x.prim.clone(), x.signal.clone())),
        span,
    }
}

/// The span a chart shows until the user zooms.
fn live(chart: &RuntimeUiChartDefinition) -> ChartSpan {
    chart
        .window_s
        .map_or(ChartSpan::WHOLE, |window| ChartSpan::new(window, None))
}

fn series_subject(
    chart: &RuntimeUiChartDefinition,
    series: &RuntimeUiChartSeriesDefinition,
) -> String {
    format!("chart:{}:{}", chart.id, series.label)
}

/// Place the requests of every chart and report the declared series that cannot
/// be drawn once the scene has settled.
fn sync_chart_requests(
    charts: AllCharts,
    axes: Res<ChartAxes>,
    feeds: Option<ResMut<ChartFeeds>>,
    mut published: ResMut<RuntimeUiChartFeeds>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    mut settlement: diagnostics::SceneSettlement,
    mut reported: Local<BTreeSet<(String, RuntimeUiDiagnosticKind, String)>>,
    mut was_settled: Local<bool>,
) {
    let Some(mut feeds) = feeds else {
        return;
    };
    let settled = settlement.settled();
    let settled_changed = std::mem::replace(&mut *was_settled, settled) != settled;
    let changed = charts.is_changed() || axes.is_changed();
    if changed {
        let mut asked = [BTreeSet::new(), BTreeSet::new()];
        let mut markers = BTreeSet::new();
        for ChartOf {
            surface,
            declared,
            chart,
        } in charts.iter()
        {
            let requests = &mut asked[usize::from(declared.is_none())];
            for series in axes.series(surface, chart) {
                requests.insert(request(chart, series, live(chart)));
                if let Some(span) = axes.zoom(surface, chart) {
                    requests.insert(request(chart, series, span));
                }
            }
            markers.extend(chart.markers.iter().cloned());
        }
        let [declared, defined] = asked;
        feeds.set_requests(RUNTIME_UI_DIAGNOSTIC_PRODUCER, declared, markers);
        if published.0.requests() != &defined {
            published
                .0
                .set_requests(RUNTIME_UI_DIAGNOSTIC_PRODUCER, defined, BTreeSet::new());
        }
    }
    if !settled && !changed {
        // Until the scene settles, keep what was known.
        return;
    }
    if !(changed || settled_changed || feeds.is_changed()) {
        return;
    }
    let mut current = BTreeSet::new();
    if settled {
        let declared = charts
            .iter()
            .filter_map(|found| Some((found.declared?, found.chart)));
        for (surface, chart) in declared {
            let unit = axes.series(&surface.id, chart).find_map(|series| {
                feeds
                    .series
                    .get(&request(chart, series, live(chart)))
                    .map(|data| data.unit.clone())
            });
            for series in axes.series(&surface.id, chart) {
                let subject = series_subject(chart, series);
                let request = request(chart, series, live(chart));
                let (kind, reason) = if let Some(reason) = feeds.missing.get(&request) {
                    (
                        RuntimeUiDiagnosticKind::BindingSourceMissing,
                        format!(
                            "chart `{}` series `{}` reads signal `{}` of `{}`: {reason}",
                            chart.id, series.label, series.signal, series.prim
                        ),
                    )
                } else if let (Some(data), Some(unit)) = (feeds.series.get(&request), &unit)
                    && data.unit != *unit
                {
                    (
                        RuntimeUiDiagnosticKind::ValueDropped,
                        format!(
                            "chart `{}` series `{}` is in {}, but the chart's axis is in {}",
                            chart.id,
                            series.label,
                            data.unit.as_deref().unwrap_or("no unit"),
                            unit.as_deref().unwrap_or("no unit")
                        ),
                    )
                } else {
                    continue;
                };
                current.insert((surface.id.clone(), kind, subject.clone()));
                diagnostics.report(RuntimeUiDiagnostic {
                    surface: surface.id.clone(),
                    kind,
                    file: surface.source.clone(),
                    subject,
                    reason,
                });
            }
        }
    }
    for (surface, kind, subject) in reported.difference(&current) {
        diagnostics.resolve(surface, *kind, subject);
    }
    *reported = current;
}

fn attach_charts(
    mut commands: Commands,
    mut materials: ResMut<Assets<ChartMaterial>>,
    charts: Query<(Entity, &Tags), (With<ChartElement>, Without<ChartParts>)>,
) {
    for (entity, tags) in &charts {
        if !tags.tags().contains_key("ui_chart") {
            continue;
        }
        let material = materials.add(ChartMaterial::default());
        let legend = commands
            .spawn((
                Node {
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    ..default()
                },
                ClassList::new("chart-legend"),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        let plot = commands
            .spawn((
                Node {
                    flex_grow: 1.0,
                    position_type: PositionType::Relative,
                    ..default()
                },
                MaterialNode(material.clone()),
                ClassList::new("chart-plot"),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        let label = |commands: &mut Commands, classes: &str, node: Node| {
            commands
                .spawn((
                    node,
                    Text::new(""),
                    ClassList::new(classes),
                    Pickable::IGNORE,
                    ChildOf(plot),
                ))
                .id()
        };
        let corner = |top: bool, left: bool| Node {
            position_type: PositionType::Absolute,
            top: if top { Val::Px(0.0) } else { Val::Auto },
            bottom: if top { Val::Auto } else { Val::Px(0.0) },
            left: if left { Val::Px(0.0) } else { Val::Auto },
            right: if left { Val::Auto } else { Val::Px(0.0) },
            ..default()
        };
        let axis_max = label(
            &mut commands,
            "chart-axis chart-axis-max",
            corner(true, true),
        );
        let axis_min = label(
            &mut commands,
            "chart-axis chart-axis-min",
            corner(false, true),
        );
        let span = label(
            &mut commands,
            "chart-axis chart-axis-span",
            corner(false, false),
        );
        let latest = label(
            &mut commands,
            "chart-axis chart-axis-latest",
            corner(true, false),
        );
        commands.entity(entity).insert((
            ChartParts {
                legend,
                plot,
                axis_max,
                axis_min,
                span,
                latest,
                material,
                built_for: None,
                zoomed: HashMap::new(),
                value_axis: default(),
            },
            ChartView::default(),
        ));
    }
}

fn linear(color: egui::Color32) -> Vec4 {
    let color = Color::srgba_u8(color.r(), color.g(), color.b(), color.a()).to_linear();
    Vec4::new(color.red, color.green, color.blue, color.alpha)
}

pub(super) fn theme_color(theme: &lunco_theme::Theme, name: &str) -> egui::Color32 {
    let tokens = &theme.tokens;
    match name {
        "ok" => tokens.success,
        "caution" => tokens.warning,
        "danger" => tokens.error,
        "text" => tokens.text,
        "muted" => tokens.text_subdued,
        "input" => tokens.port_input,
        "output" => tokens.port_output,
        "signal" => theme.schematic.wire_signal,
        "physical" => theme.schematic.wire_unknown,
        "mechanical" => theme.schematic.wire_mechanical,
        _ => tokens.accent,
    }
}

fn series_color(
    theme: &lunco_theme::Theme,
    series: &RuntimeUiChartSeriesDefinition,
    index: usize,
) -> egui::Color32 {
    const FIRST: [&str; 4] = ["accent", "ok", "caution", "danger"];
    if let Some([red, green, blue]) = series.rgb {
        return egui::Color32::from_rgb(red, green, blue);
    }
    if let Some(name) = series.color.as_deref().or(FIRST.get(index).copied()) {
        return theme_color(theme, name);
    }
    // The plot palette, without the colours the first series already have.
    let taken = FIRST.map(|name| theme_color(theme, name));
    let free: Vec<_> = theme
        .plot
        .series
        .iter()
        .filter(|color| !taken.contains(color))
        .collect();
    if free.is_empty() {
        return theme.plot.series_invalid;
    }
    *free[(index - FIRST.len()) % free.len()]
}

/// The values a line shows in a span; those next to it when it has none inside.
fn visible_values(line: &[(f64, f64)], start: f64, end: f64) -> Vec<f64> {
    let inside: Vec<f64> = line
        .iter()
        .filter(|(time, _)| *time >= start && *time <= end)
        .map(|(_, value)| *value)
        .collect();
    if inside.is_empty() {
        line.iter().map(|(_, value)| *value).collect()
    } else {
        inside
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_charts(
    mut commands: Commands,
    defined: AllCharts,
    axes: Res<ChartAxes>,
    feeds: Option<Res<ChartFeeds>>,
    published: Res<RuntimeUiChartFeeds>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut materials: ResMut<Assets<ChartMaterial>>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    mut charts: Query<(Entity, &Tags, &mut ChartParts, &mut ChartView)>,
    mut texts: Query<&mut Text>,
    mut seen: Local<Option<[u64; 2]>>,
) {
    let Some(feeds) = feeds else {
        return;
    };
    let theme_changed = theme.as_ref().is_some_and(|theme| theme.is_changed());
    let fresh = charts.iter_mut().any(|(_, _, parts, _)| parts.is_added());
    let revision = [feeds.data_revision, published.0.data_revision];
    if *seen == Some(revision)
        && !defined.is_changed()
        && !axes.is_changed()
        && !theme_changed
        && !fresh
    {
        return;
    }
    *seen = Some(revision);
    let feeds_of = |found: &ChartOf| match found.declared {
        Some(_) => &*feeds,
        None => &published.0,
    };
    let default_theme;
    let theme = match theme.as_deref() {
        Some(theme) => theme,
        None => {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        }
    };
    // Charts on one time axis end at the newest sample of any of them.
    let mut histories = HashMap::<AxisKey, (f64, f64)>::new();
    for found in defined.iter() {
        let (surface, chart) = (found.surface, found.chart);
        let data: Vec<_> = axes
            .series(surface, chart)
            .filter_map(|series| {
                let request = request(chart, series, live(chart));
                feeds_of(&found).series.get(&request)
            })
            .collect();
        let same = |other: &ChartSeries| chart.mixed_units || other.unit == data[0].unit;
        for data in data.iter().filter(|other| same(other)) {
            let history = histories
                .entry(axis_key(surface, chart))
                .or_insert((f64::INFINITY, f64::NEG_INFINITY));
            history.0 = history.0.min(data.history.0);
            history.1 = history.1.max(data.history.1);
        }
    }
    for (entity, tags, mut parts, mut view) in &mut charts {
        let Some(id) = tags.tags().get("ui_chart") else {
            continue;
        };
        let Some(root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        let Ok((_, surface)) = roots.get(root) else {
            continue;
        };
        let Some(found) = defined.find(&surface.layout_id, id) else {
            warn_once!(
                "[runtime-ui] `<chart tag:ui_chart=\"{id}\">` on surface `{}` names no chart its manifest declares or the application publishes",
                surface.layout_id
            );
            continue;
        };
        let feeds = feeds_of(&found);
        let is_published = found.declared.is_none();
        let chart = found.chart.clone();

        let authored = chart.series.len();
        let mut shown = chart.clone();
        shown.series = axes.series(&surface.layout_id, &chart).cloned().collect();
        let zoom = axes.zoom(&surface.layout_id, &chart);
        if zoom.is_none() {
            parts.zoomed.clear();
        }
        let data: Vec<_> = shown
            .series
            .iter()
            .map(|series| feeds.series.get(&request(&chart, series, live(&chart))))
            .collect();
        let recorded = data
            .iter()
            .flatten()
            .map(|data| data.unit.clone())
            .next()
            .flatten();
        let same_unit = data.iter().flatten().all(|data| data.unit == recorded);
        let drawn: Vec<bool> = data
            .iter()
            .map(|data| data.is_some_and(|data| chart.mixed_units || data.unit == recorded))
            .collect();
        let unit = match &chart.unit {
            Some(unit) => Some(unit.symbol.clone()),
            None => recorded.filter(|_| same_unit || !chart.mixed_units),
        };
        let present = |value: f64| match &chart.unit {
            Some(unit) => value * unit.scale + unit.offset,
            None => value,
        };
        // Where a value is on the axis, whose ends are `low` and `high`.
        let on_axis = |value: f64| match chart.log_y {
            true if value > 0.0 => value.log10(),
            true => f64::NAN,
            false => value,
        };
        let from_axis = |value: f64| {
            if chart.log_y {
                10f64.powf(value)
            } else {
                value
            }
        };
        let built = (shown.clone(), drawn.clone());
        if parts.built_for.as_ref() != Some(&built) || theme_changed {
            commands.entity(parts.legend).despawn_children();
            for (index, series) in shown.series.iter().enumerate() {
                spawn_legend_entry(
                    &mut commands,
                    parts.legend,
                    (index >= authored || is_published && chart.accepts_signals).then(|| {
                        ChartEntry {
                            surface: surface.layout_id.clone(),
                            chart: chart.id.clone(),
                            published: is_published,
                        }
                    }),
                    series,
                    bevy_color(series_color(theme, series, index)),
                    drawn[index],
                );
            }
            if let Some(reference) = &chart.reference {
                commands.spawn((
                    Node::default(),
                    Text::new(format!("- - {}", reference.label)),
                    TextColor(bevy_color(theme.tokens.warning)),
                    ClassList::new("chart-reference"),
                    Pickable::IGNORE,
                    ChildOf(parts.legend),
                ));
            }
            let colors = (0..shown.series.len())
                .map(|index| bevy_color(series_color(theme, &shown.series[index], index)))
                .collect::<Vec<_>>();
            equip_chart(
                &mut commands,
                entity,
                parts.plot,
                &chart,
                is_published,
                &colors,
                theme,
            );
            parts.built_for = Some(built);
        }

        let history = histories
            .get(&axis_key(&surface.layout_id, &chart))
            .copied()
            .filter(|_| drawn.contains(&true));
        let recorded_span = history.map_or(0.0, |(first, latest)| latest - first);
        let base = chart.window_s.unwrap_or(recorded_span.max(1e-3));
        let window = zoom.map_or(base, ChartSpan::window);
        let end = zoom
            .and_then(ChartSpan::end)
            .or(history.map(|history| history.1))
            .unwrap_or(f64::NEG_INFINITY);
        let start = end - window;
        // A zoomed chart draws the samples next to its span too, so that its
        // lines reach the edges.
        let lines: Vec<Vec<(f64, f64)>> = shown
            .series
            .iter()
            .enumerate()
            .map(|(index, series)| {
                let Some(live) = data[index].filter(|_| drawn[index]) else {
                    return Vec::new();
                };
                let shown = |points: &[(f64, f64)], from: f64| {
                    let inside = points.iter().filter(|(time, _)| *time >= from);
                    inside
                        .map(|(time, value)| (*time, present(*value)))
                        .collect()
                };
                if chart.x.is_some() {
                    return shown(&live.points, f64::NEG_INFINITY);
                }
                let Some(zoom) = zoom else {
                    return shown(&live.points, start);
                };
                let key = (series.prim.clone(), series.signal.clone());
                if let Some(data) = feeds.series.get(&request(&chart, series, zoom)) {
                    parts.zoomed.insert(key.clone(), data.clone());
                }
                let data = parts.zoomed.get(&key).unwrap_or(live);
                shown(&data.points, f64::NEG_INFINITY)
            })
            .collect();
        // The horizontal axis: time, or the values of the other signal.
        let across = match &chart.x {
            None => Some((start, end)),
            Some(_) => axis_range(
                lines
                    .iter()
                    .flatten()
                    .map(|(x, _)| *x)
                    .filter(|x| x.is_finite()),
                None,
                [None, None],
                |_| None,
            ),
        };
        let (left, right) = across.unwrap_or((0.0, 1.0));
        let range = axis_range(
            lines
                .iter()
                .flat_map(|line| visible_values(line, left, right))
                .map(on_axis)
                .filter(|value| value.is_finite())
                .chain(
                    chart
                        .y_include
                        .into_iter()
                        .flatten()
                        .map(on_axis)
                        .filter(|value| value.is_finite() && drawn.contains(&true)),
                ),
            chart
                .reference
                .as_ref()
                .map(|reference| on_axis(reference.value))
                .filter(|value| value.is_finite()),
            [chart.y_min, chart.y_max]
                .map(|limit| limit.map(on_axis).filter(|value| value.is_finite())),
            |limits| {
                if zoom.is_some() {
                    return None;
                }
                let filling = chart.window_s.is_none() || recorded_span < window;
                parts.value_axis.update(limits, filling)
            },
        );

        let mut uniform = ChartUniform::default();
        uniform.look.x = chart.line_width.unwrap_or(DEFAULT_LINE_WIDTH) / 2.0;
        uniform.look.z = if chart.x.is_some() { 1.0 } else { 0.0 };
        if let Some(picked) = chart.picked.filter(|_| chart.x.is_none()) {
            let at = (picked - left) / (right - left);
            uniform.look.y = if (0.0..=1.0).contains(&at) {
                at as f32
            } else {
                -1.0
            };
        }
        let tokens = &theme.tokens;
        let mut grid = linear(tokens.text_subdued);
        grid.w *= 0.18;
        uniform.grid = grid;
        uniform.reference_color = linear(tokens.warning);
        let mut marker = linear(tokens.text_subdued);
        marker.w *= 0.7;
        uniform.marker_color = marker;
        let mut series_views = Vec::with_capacity(shown.series.len());
        let mut slot = 0;
        for (index, series) in shown.series.iter().enumerate() {
            let points = &lines[index];
            let gaps = points
                .iter()
                .filter(|(_, value)| !value.is_finite())
                .count();
            series_views.push(ChartSeriesView {
                label: series.label.clone(),
                data: points.clone(),
                added: index >= authored,
                points: points.len(),
                gaps,
                last: points
                    .iter()
                    .rev()
                    .map(|(_, value)| *value)
                    .find(|value| value.is_finite()),
                drawn: drawn[index],
            });
            let Some((low, high)) = range.filter(|_| drawn[index] && !points.is_empty()) else {
                continue;
            };
            uniform.colors[slot] = linear(series_color(theme, series, index));
            let base = slot * CHART_MAX_POINTS;
            let mut count = 0;
            let mut push = |time: f64, value: f64| {
                if count == CHART_MAX_POINTS {
                    return;
                }
                let x = ((time - left) / (right - left)) as f32;
                let value = on_axis(value);
                let y = if value.is_finite() {
                    (((value - low) / (high - low)) as f32).clamp(-1e6, 1e6)
                } else {
                    GAP
                };
                let pair = &mut uniform.points[(base + count) / 2];
                if (base + count) % 2 == 0 {
                    (pair.x, pair.y) = (x, y);
                } else {
                    (pair.z, pair.w) = (x, y);
                }
                count += 1;
            };
            for &(time, value) in points {
                push(time, value);
            }
            // The newest value holds until the chart's newest time.
            let newest = data[index].map_or(f64::INFINITY, |data| data.history.1);
            if let Some(&(time, value)) = points.last()
                && chart.x.is_none()
                && !series.ends
                && time < end
                && time >= newest
                && value.is_finite()
            {
                push(end, value);
            }
            uniform.counts[slot / 4][slot % 4] = count as f32;
            uniform.dashes[slot / 4][slot % 4] = if series.dashed { 1.0 } else { 0.0 };
            slot += 1;
        }
        uniform.header.x = slot as f32;
        let marker_times: Vec<f64> = chart
            .markers
            .iter()
            .flat_map(|name| feeds.markers.get(name).into_iter().flatten().copied())
            .filter(|time| chart.x.is_none() && end.is_finite() && *time >= start && *time <= end)
            .collect();
        for (index, time) in marker_times
            .iter()
            .rev()
            .take(MAX_MARKERS_DRAWN)
            .enumerate()
        {
            uniform.markers[index / 4][index % 4] = ((time - start) / window) as f32;
        }
        uniform.header.y = marker_times.len().min(MAX_MARKERS_DRAWN) as f32;
        if let (Some(reference), Some((low, high))) = (&chart.reference, range) {
            uniform.header.z = ((on_axis(reference.value) - low) / (high - low)) as f32;
            uniform.header.w = 1.0;
        }
        if let Some(mut material) = materials.get_mut(&parts.material) {
            material.chart = uniform;
        }

        let span = match (zoom.and_then(ChartSpan::end), &chart.x) {
            (_, Some(x)) if across.is_some() => format!(
                "{} {} to {}",
                x.label,
                format_value(left),
                format_value(right)
            ),
            (_, Some(x)) => x.label.clone(),
            (Some(_), None) => format!(
                "{} to {}",
                format_time(start, window),
                format_time(end, window)
            ),
            (None, None) if chart.window_s.is_none() && zoom.is_none() => {
                history.map_or(String::new(), |(first, latest)| {
                    format!(
                        "{} to {}",
                        format_time(first, window),
                        format_time(latest, window)
                    )
                })
            }
            (None, None) => format!("last {}", format_span(window)),
        };
        let mut single = series_views.iter().filter(|series| series.drawn);
        let latest = match (single.next(), single.next()) {
            (Some(only), None) if chart.show_latest => only
                .last
                .map_or(String::new(), |value| with_unit(value, unit.as_deref())),
            _ => String::new(),
        };
        let axis = match range {
            Some((low, high)) => [
                with_unit(from_axis(high), unit.as_deref()),
                with_unit(from_axis(low), unit.as_deref()),
                span,
            ],
            None => [String::new(), String::new(), span],
        };
        for (node, text) in [parts.axis_max, parts.axis_min, parts.span, parts.latest]
            .into_iter()
            .zip(axis.iter().chain([&latest]))
        {
            if let Ok(mut current) = texts.get_mut(node)
                && current.0 != *text
            {
                current.0 = text.clone();
            }
        }
        *view = ChartView {
            surface: surface.layout_id.clone(),
            chart: chart.id.clone(),
            unit,
            time: ChartTime {
                axis: Some(axis_key(&surface.layout_id, &chart)),
                base,
                window,
                end,
                live: zoom.is_none_or(|zoom| zoom.end().is_none()),
                history,
            },
            latest,
            over_signal: chart.x.is_some(),
            range,
            markers: marker_times.len(),
            picked: chart.picked.filter(|_| chart.x.is_none()),
            series: series_views,
            axis,
        };
    }
}

#[lunco_core::on_command(InspectRuntimeUiCharts)]
fn on_inspect_runtime_ui_charts(
    trigger: On<InspectRuntimeUiCharts>,
    charts: Query<(&ChartView, &ChartParts, Option<&ChartReadout>)>,
    nodes: Query<&ComputedNode>,
    texts: Query<&Text>,
) -> Result<Ack, String> {
    let wanted = &trigger.event().surface;
    let mut rows: Vec<HookValue> = Vec::new();
    for (view, parts, readout) in &charts {
        if view.chart.is_empty() || (!wanted.is_empty() && view.surface != *wanted) {
            continue;
        }
        let plot = nodes.get(parts.plot).map(|node| {
            let size = node.size() * node.inverse_scale_factor();
            HookValue::Array(vec![
                HookValue::Float(f64::from(size.x)),
                HookValue::Float(f64::from(size.y)),
            ])
        });
        rows.push(HookValue::map([
            ("surface", HookValue::str(view.surface.clone())),
            ("chart", HookValue::str(view.chart.clone())),
            (
                "unit",
                view.unit.clone().map_or(HookValue::Unit, HookValue::str),
            ),
            (
                "range",
                view.range.map_or(HookValue::Unit, |(low, high)| {
                    HookValue::Array(vec![HookValue::Float(low), HookValue::Float(high)])
                }),
            ),
            ("markers", HookValue::Int(view.markers as i64)),
            (
                "picked",
                view.picked.map_or(HookValue::Unit, HookValue::Float),
            ),
            (
                "axis",
                HookValue::Array(
                    view.axis
                        .iter()
                        .map(|text| HookValue::str(text.clone()))
                        .collect(),
                ),
            ),
            ("latest", HookValue::str(view.latest.clone())),
            ("over_signal", HookValue::Bool(view.over_signal)),
            ("plot_size", plot.unwrap_or(HookValue::Unit)),
            (
                "span",
                view.time.history.map_or(HookValue::Unit, |_| {
                    HookValue::Array(vec![
                        HookValue::Float(view.time.end - view.time.window),
                        HookValue::Float(view.time.end),
                    ])
                }),
            ),
            ("live", HookValue::Bool(view.time.live)),
            (
                "cursor",
                HookValue::Array(
                    readout
                        .into_iter()
                        .flat_map(|readout| readout.shown_texts(&texts))
                        .map(HookValue::str)
                        .collect(),
                ),
            ),
            (
                "series",
                HookValue::Array(
                    view.series
                        .iter()
                        .map(|series| {
                            HookValue::map([
                                ("label", HookValue::str(series.label.clone())),
                                ("points", HookValue::Int(series.points as i64)),
                                ("gaps", HookValue::Int(series.gaps as i64)),
                                (
                                    "last",
                                    series.last.map_or(HookValue::Unit, HookValue::Float),
                                ),
                                ("drawn", HookValue::Bool(series.drawn)),
                                ("added", HookValue::Bool(series.added)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]));
    }
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("charts", HookValue::Array(rows))]),
    ))
}

lunco_core::register_commands!(on_inspect_runtime_ui_charts);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    // Without a renderer the plot material is still stored, so charts keep
    // their state and `InspectRuntimeUiCharts` answers; nothing is drawn.
    if app.get_sub_app(bevy::render::RenderApp).is_some() {
        app.add_plugins(UiMaterialPlugin::<ChartMaterial>::default());
    } else {
        app.init_asset::<ChartMaterial>();
    }
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register("chart", |mut entity| {
            entity.insert((
                Node::default(),
                HtmlStyle::default(),
                // Charts compile their tags the way inputs do.
                RuntimeUiHtmlInput,
                ChartElement,
            ));
        });
    app.init_resource::<ChartFeeds>()
        .init_resource::<RuntimeUiCharts>()
        .init_resource::<RuntimeUiChartFeeds>()
        .add_systems(
            Update,
            (
                sync_chart_requests.after(sync_runtime_ui_manifest),
                attach_charts
                    .after(resolve_runtime_ui_html_input_attributes)
                    .before(bevy_hui::HuiSystems::Style),
                draw_charts.after(attach_charts),
            ),
        );
    chart_control::install(app, draw_charts);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart(json: &str) -> RuntimeUiChartDefinition {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn chart_declarations_are_validated() {
        let good = chart(
            r#"{"id":"c","window_s":10,"series":[{"prim":"/A","signal":"position.y","label":"Height"}]}"#,
        );
        assert!(validate_charts("s", false, &[good.clone()]).is_ok());
        let mut bad = good.clone();
        bad.window_s = Some(0.0);
        assert!(validate_charts("s", false, &[bad]).is_err());
        let mut bad = good.clone();
        bad.series[0].prim = "A".into();
        assert!(validate_charts("s", false, &[bad]).is_err());
        let mut bad = good.clone();
        bad.series[0].color = Some("pink".into());
        assert!(validate_charts("s", false, &[bad]).is_err());
        let mut bad = good.clone();
        bad.y_min = Some(2.0);
        bad.y_max = Some(1.0);
        assert!(validate_charts("s", false, &[bad]).is_err());
        assert!(
            validate_charts("s", false, &[good.clone(), good.clone()]).is_err(),
            "ids are unique"
        );
        let mut zoomable = good.clone();
        zoomable.interactive = true;
        assert!(validate_charts("s", false, &[zoomable.clone()]).is_err());
        assert!(validate_charts("s", true, &[zoomable]).is_ok());
        let mut full = good.clone();
        full.series = vec![good.series[0].clone(); MAX_SERIES];
        assert!(validate_charts("s", false, &[full.clone()]).is_ok());
        full.series.push(good.series[0].clone());
        assert!(validate_charts("s", false, &[full]).is_err());
        let mut empty = good.clone();
        empty.series.clear();
        assert!(validate_charts("s", true, &[empty.clone()]).is_err());
        empty.accepts_signals = true;
        assert!(validate_charts("s", true, &[empty]).is_ok());
        let mut first = good.clone();
        first.time_axis = Some("t".into());
        let mut second = first.clone();
        second.id = "d".into();
        assert!(validate_charts("s", false, &[first.clone(), second.clone()]).is_ok());
        second.window_s = Some(5.0);
        assert!(validate_charts("s", false, &[first, second]).is_err());
    }
}
