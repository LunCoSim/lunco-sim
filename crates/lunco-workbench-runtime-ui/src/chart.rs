//! `<chart>` for runtime UI surfaces: recent signal history, declared in the
//! manifest and drawn on the GPU.
//!
//! ```html
//! <chart id="moisture-chart" tag:ui_chart="moisture" />
//! ```
//!
//! The surface's manifest declares the chart `moisture`: one to four series,
//! each a prim path and signal path, a time window, an optional reference line
//! and telemetry event names to mark. The chart asks
//! [`lunco_exposure_core::ChartFeeds`] for the series; the application's
//! feeder decimates their history off the UI thread. The plot is one
//! [`MaterialNode`] whose shader draws the lines, gaps, grid, reference line
//! and markers from normalized points, so it resizes with its node and costs
//! one draw. Axis limits with the unit, the time span and the legend are
//! child text nodes. Colours come from the theme. Classes for the stylesheet:
//! `chart-legend`, `chart-series`, `chart-reference`, `chart-plot` and
//! `chart-axis` (with `chart-axis-max`, `chart-axis-min`, `chart-axis-span`).
//! Series and the reference line colour their own legend entries; do not set
//! `color` on `chart-series` or `chart-reference`.
//! The stylesheet lays out the chart itself, normally
//! `chart { flex-direction: column; }` with a size, so the plot fills the
//! space below the legend.
//!
//! A series whose prim or signal is missing raises a `binding-source-missing`
//! diagnostic, and one whose unit differs from the chart's first series a
//! `value-dropped` diagnostic; neither is drawn.

use super::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use bevy::ui_render::prelude::{MaterialNode, UiMaterial, UiMaterialPlugin};
use lunco_exposure_core::{CHART_MAX_POINTS, ChartFeeds, ChartSeriesRequest};
use std::collections::BTreeSet;

const MAX_SERIES: usize = 4;
const MAX_MARKERS_DRAWN: usize = 16;
const SHADER: &str = "shaders/runtime_ui_chart.wesl";
const COLOR_NAMES: [&str; 6] = ["accent", "ok", "caution", "danger", "text", "muted"];

/// Normalized chart data for the shader. Points are `(x, y, valid, 0)` with
/// `x` across the window and `y` up the axis, both in `0..=1`.
#[derive(Clone, Debug, ShaderType)]
struct ChartUniform {
    /// Series count, marker count, reference `y`, reference shown.
    header: Vec4,
    /// Points per series.
    counts: Vec4,
    colors: [Vec4; MAX_SERIES],
    grid: Vec4,
    reference_color: Vec4,
    marker_color: Vec4,
    /// Marker `x` positions, four per vector.
    markers: [Vec4; MAX_MARKERS_DRAWN / 4],
    points: [Vec4; MAX_SERIES * CHART_MAX_POINTS],
}

impl Default for ChartUniform {
    fn default() -> Self {
        Self {
            header: Vec4::ZERO,
            counts: Vec4::ZERO,
            colors: [Vec4::ZERO; MAX_SERIES],
            grid: Vec4::ZERO,
            reference_color: Vec4::ZERO,
            marker_color: Vec4::ZERO,
            markers: [Vec4::ZERO; MAX_MARKERS_DRAWN / 4],
            points: [Vec4::ZERO; MAX_SERIES * CHART_MAX_POINTS],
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
struct ChartElement;

/// The nodes a chart owns once attached.
#[derive(Component)]
struct ChartParts {
    legend: Entity,
    plot: Entity,
    axis_max: Entity,
    axis_min: Entity,
    span: Entity,
    material: Handle<ChartMaterial>,
    /// The chart definition the legend was built for.
    built_for: Option<RuntimeUiChartDefinition>,
}

/// What a chart currently shows, for `InspectRuntimeUiCharts`.
#[derive(Component, Default, Clone, Debug)]
struct ChartView {
    surface: String,
    chart: String,
    unit: Option<String>,
    range: Option<(f64, f64)>,
    markers: usize,
    series: Vec<ChartSeriesView>,
    axis: [String; 3],
}

#[derive(Clone, Debug)]
struct ChartSeriesView {
    label: String,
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
    charts: &[RuntimeUiChartDefinition],
) -> Result<(), String> {
    let mut ids = HashSet::new();
    for chart in charts {
        let at = format!("chart `{}` on `{surface}`", chart.id);
        if chart.id.trim().is_empty() || !ids.insert(chart.id.as_str()) {
            return Err(format!("{at}: a chart needs a unique, non-empty id"));
        }
        if !(chart.window_s.is_finite() && chart.window_s > 0.0) {
            return Err(format!(
                "{at}: window_s must be a positive number of seconds"
            ));
        }
        if chart.series.is_empty() || chart.series.len() > MAX_SERIES {
            return Err(format!("{at}: a chart has 1 to {MAX_SERIES} series"));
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

fn request(series: &RuntimeUiChartSeriesDefinition) -> ChartSeriesRequest {
    ChartSeriesRequest {
        prim: series.prim.clone(),
        signal: series.signal.clone(),
    }
}

fn series_subject(
    chart: &RuntimeUiChartDefinition,
    series: &RuntimeUiChartSeriesDefinition,
) -> String {
    format!("chart:{}:{}", chart.id, series.label)
}

fn charts_of(
    manifest: Option<&RuntimeUiManifest>,
) -> impl Iterator<Item = (&RuntimeUiSurfaceDefinition, &RuntimeUiChartDefinition)> {
    manifest
        .into_iter()
        .flat_map(|manifest| &manifest.surfaces)
        .flat_map(|surface| surface.charts.iter().map(move |chart| (surface, chart)))
}

/// Place the composed manifest's chart requests and report the series that
/// cannot be drawn once the scene has settled.
fn sync_chart_requests(
    manifest_state: Res<RuntimeUiManifestState>,
    feeds: Option<ResMut<ChartFeeds>>,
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
    let manifest = manifest_state.manifest();
    if manifest_state.is_changed() {
        let mut requests = BTreeMap::<ChartSeriesRequest, f64>::new();
        let mut markers = BTreeSet::new();
        for (_, chart) in charts_of(manifest) {
            for series in &chart.series {
                let window = requests.entry(request(series)).or_insert(0.0);
                *window = window.max(chart.window_s);
            }
            markers.extend(chart.markers.iter().cloned());
        }
        feeds.set_requests(requests, markers);
    }
    if !settled && !manifest_state.is_changed() {
        // Until the scene settles, keep what was known.
        return;
    }
    if !(manifest_state.is_changed() || settled_changed || feeds.is_changed()) {
        return;
    }
    let mut current = BTreeSet::new();
    if settled {
        for (surface, chart) in charts_of(manifest) {
            let unit = chart.series.iter().find_map(|series| {
                feeds
                    .series
                    .get(&request(series))
                    .map(|data| data.unit.clone())
            });
            for series in &chart.series {
                let subject = series_subject(chart, series);
                let request = request(series);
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
        commands.entity(entity).insert((
            ChartParts {
                legend,
                plot,
                axis_max,
                axis_min,
                span,
                material,
                built_for: None,
            },
            ChartView::default(),
        ));
    }
}

fn linear(color: egui::Color32) -> Vec4 {
    let color = Color::srgba_u8(color.r(), color.g(), color.b(), color.a()).to_linear();
    Vec4::new(color.red, color.green, color.blue, color.alpha)
}

fn theme_color(theme: &lunco_theme::Theme, name: &str) -> egui::Color32 {
    let tokens = &theme.tokens;
    match name {
        "ok" => tokens.success,
        "caution" => tokens.warning,
        "danger" => tokens.error,
        "text" => tokens.text,
        "muted" => tokens.text_subdued,
        _ => tokens.accent,
    }
}

fn series_color(series: &RuntimeUiChartSeriesDefinition, index: usize) -> &str {
    series
        .color
        .as_deref()
        .unwrap_or(["accent", "ok", "caution", "danger"][index % MAX_SERIES])
}

/// Three significant figures, without a trailing exponent for ordinary values.
fn format_value(value: f64) -> String {
    let magnitude = value.abs();
    if magnitude == 0.0 {
        return "0".to_owned();
    }
    if !(1e-3..1e6).contains(&magnitude) {
        return format!("{value:.2e}");
    }
    let decimals = (2 - magnitude.log10().floor() as i32).max(0) as usize;
    format!("{value:.decimals$}")
}

fn format_span(seconds: f64) -> String {
    let trimmed = |value: f64| {
        let text = format_value(value);
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    if seconds < 120.0 {
        format!("{} s", trimmed(seconds))
    } else if seconds < 7200.0 {
        format!("{} min", trimmed(seconds / 60.0))
    } else {
        format!("{} h", trimmed(seconds / 3600.0))
    }
}

fn with_unit(value: f64, unit: Option<&str>) -> String {
    match unit.filter(|unit| !unit.is_empty() && *unit != "1") {
        Some(unit) => format!("{} {unit}", format_value(value)),
        None => format_value(value),
    }
}

/// Vertical limits: authored ones, else the visible data and reference with a
/// margin; a flat line gets a band around its value.
fn axis_range(
    chart: &RuntimeUiChartDefinition,
    values: impl Iterator<Item = f64>,
) -> Option<(f64, f64)> {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for value in values.chain(chart.reference.as_ref().map(|reference| reference.value)) {
        low = low.min(value);
        high = high.max(value);
    }
    if !low.is_finite() {
        return chart.y_min.zip(chart.y_max);
    }
    if high - low < f64::EPSILON * high.abs().max(1.0) {
        let band = (high.abs() * 0.1).max(1.0);
        low -= band;
        high += band;
    } else {
        let margin = (high - low) * 0.08;
        low -= margin;
        high += margin;
    }
    let low = chart.y_min.unwrap_or(low);
    let high = chart.y_max.unwrap_or(high);
    (low < high).then_some((low, high))
}

#[allow(clippy::too_many_arguments)]
fn draw_charts(
    mut commands: Commands,
    manifest_state: Res<RuntimeUiManifestState>,
    feeds: Option<Res<ChartFeeds>>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut materials: ResMut<Assets<ChartMaterial>>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    mut charts: Query<(Entity, &Tags, &mut ChartParts, &mut ChartView)>,
    mut texts: Query<&mut Text>,
    mut seen: Local<Option<u64>>,
) {
    let Some(feeds) = feeds else {
        return;
    };
    let theme_changed = theme.as_ref().is_some_and(|theme| theme.is_changed());
    let fresh = charts.iter_mut().any(|(_, _, parts, _)| parts.is_added());
    if *seen == Some(feeds.data_revision)
        && !manifest_state.is_changed()
        && !theme_changed
        && !fresh
    {
        return;
    }
    *seen = Some(feeds.data_revision);
    let default_theme;
    let theme = match theme.as_deref() {
        Some(theme) => theme,
        None => {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        }
    };
    let manifest = manifest_state.manifest();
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
        let Some(chart) = charts_of(manifest)
            .find(|(definition, chart)| definition.id == surface.layout_id && chart.id == *id)
            .map(|(_, chart)| chart.clone())
        else {
            warn_once!(
                "[runtime-ui] `<chart tag:ui_chart=\"{id}\">` on surface `{}` names no chart its manifest declares",
                surface.layout_id
            );
            continue;
        };

        if parts.built_for.as_ref() != Some(&chart) || theme_changed {
            commands.entity(parts.legend).despawn_children();
            for (index, series) in chart.series.iter().enumerate() {
                let color = theme_color(theme, series_color(series, index));
                commands.spawn((
                    Node::default(),
                    Text::new(series.label.clone()),
                    TextColor(Color::srgba_u8(color.r(), color.g(), color.b(), color.a())),
                    ClassList::new("chart-series"),
                    Pickable::IGNORE,
                    ChildOf(parts.legend),
                ));
            }
            if let Some(reference) = &chart.reference {
                let color = theme.tokens.warning;
                commands.spawn((
                    Node::default(),
                    Text::new(format!("- - {}", reference.label)),
                    TextColor(Color::srgba_u8(color.r(), color.g(), color.b(), color.a())),
                    ClassList::new("chart-reference"),
                    Pickable::IGNORE,
                    ChildOf(parts.legend),
                ));
            }
            parts.built_for = Some(chart.clone());
        }

        let data: Vec<_> = chart
            .series
            .iter()
            .map(|series| feeds.series.get(&request(series)))
            .collect();
        let unit = data
            .iter()
            .flatten()
            .map(|data| data.unit.clone())
            .next()
            .flatten();
        let drawn: Vec<bool> = data
            .iter()
            .map(|data| data.is_some_and(|data| data.unit == unit))
            .collect();
        let end = data
            .iter()
            .zip(&drawn)
            .filter(|(_, drawn)| **drawn)
            .filter_map(|(data, _)| {
                data.and_then(|data| data.points.last())
                    .map(|(time, _)| *time)
            })
            .fold(f64::NEG_INFINITY, f64::max);
        let start = end - chart.window_s;
        let visible = |data: &lunco_exposure_core::ChartSeries| {
            data.points
                .iter()
                .copied()
                .filter(move |(time, _)| *time >= start)
                .collect::<Vec<_>>()
        };
        let range = axis_range(
            &chart,
            data.iter()
                .zip(&drawn)
                .filter(|(_, drawn)| **drawn)
                .flat_map(|(data, _)| data.map(visible).unwrap_or_default())
                .map(|(_, value)| value)
                .filter(|value| value.is_finite()),
        );

        let mut uniform = ChartUniform::default();
        let tokens = &theme.tokens;
        let mut grid = linear(tokens.text_subdued);
        grid.w *= 0.18;
        uniform.grid = grid;
        uniform.reference_color = linear(tokens.warning);
        let mut marker = linear(tokens.text_subdued);
        marker.w *= 0.7;
        uniform.marker_color = marker;
        let mut series_views = Vec::with_capacity(chart.series.len());
        let mut slot = 0;
        for (index, series) in chart.series.iter().enumerate() {
            let points = data[index]
                .filter(|_| drawn[index])
                .map(visible)
                .unwrap_or_default();
            let gaps = points
                .iter()
                .filter(|(_, value)| !value.is_finite())
                .count();
            series_views.push(ChartSeriesView {
                label: series.label.clone(),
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
            uniform.colors[slot] = linear(theme_color(theme, series_color(series, index)));
            let base = slot * CHART_MAX_POINTS;
            let mut count = 0;
            let mut push = |time: f64, value: f64| {
                if count == CHART_MAX_POINTS {
                    return;
                }
                let x = ((time - start) / chart.window_s) as f32;
                let valid = value.is_finite();
                let y = if valid {
                    ((value - low) / (high - low)) as f32
                } else {
                    0.0
                };
                uniform.points[base + count] = Vec4::new(x, y, if valid { 1.0 } else { 0.0 }, 0.0);
                count += 1;
            };
            for &(time, value) in &points {
                push(time, value);
            }
            // The newest value holds until the chart's newest time.
            if let Some(&(time, value)) = points.last()
                && time < end
                && value.is_finite()
            {
                push(end, value);
            }
            uniform.counts[slot] = count as f32;
            slot += 1;
        }
        uniform.header.x = slot as f32;
        let marker_times: Vec<f64> = chart
            .markers
            .iter()
            .flat_map(|name| feeds.markers.get(name).into_iter().flatten().copied())
            .filter(|time| end.is_finite() && *time >= start && *time <= end)
            .collect();
        for (index, time) in marker_times
            .iter()
            .rev()
            .take(MAX_MARKERS_DRAWN)
            .enumerate()
        {
            uniform.markers[index / 4][index % 4] = ((time - start) / chart.window_s) as f32;
        }
        uniform.header.y = marker_times.len().min(MAX_MARKERS_DRAWN) as f32;
        if let (Some(reference), Some((low, high))) = (&chart.reference, range) {
            uniform.header.z = ((reference.value - low) / (high - low)) as f32;
            uniform.header.w = 1.0;
        }
        if let Some(mut material) = materials.get_mut(&parts.material) {
            material.chart = uniform;
        }

        let axis = match range {
            Some((low, high)) => [
                with_unit(high, unit.as_deref()),
                with_unit(low, unit.as_deref()),
                format!("last {}", format_span(chart.window_s)),
            ],
            None => [
                "".to_owned(),
                "".to_owned(),
                format!("last {}", format_span(chart.window_s)),
            ],
        };
        for (node, text) in [parts.axis_max, parts.axis_min, parts.span]
            .into_iter()
            .zip(&axis)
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
            range,
            markers: marker_times.len(),
            series: series_views,
            axis,
        };
    }
}

#[lunco_core::on_command(InspectRuntimeUiCharts)]
fn on_inspect_runtime_ui_charts(
    trigger: On<InspectRuntimeUiCharts>,
    charts: Query<(&ChartView, &ChartParts)>,
    nodes: Query<&ComputedNode>,
) -> Result<Ack, String> {
    let wanted = &trigger.event().surface;
    let mut rows: Vec<HookValue> = Vec::new();
    for (view, parts) in &charts {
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
                "axis",
                HookValue::Array(
                    view.axis
                        .iter()
                        .map(|text| HookValue::str(text.clone()))
                        .collect(),
                ),
            ),
            ("plot_size", plot.unwrap_or(HookValue::Unit)),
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
    app.init_resource::<ChartFeeds>().add_systems(
        Update,
        (
            sync_chart_requests.after(sync_runtime_ui_manifest),
            attach_charts
                .after(resolve_runtime_ui_html_input_attributes)
                .before(bevy_hui::HuiSystems::Style),
            draw_charts.after(attach_charts),
        ),
    );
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
        assert!(validate_charts("s", &[good.clone()]).is_ok());
        let mut bad = good.clone();
        bad.window_s = 0.0;
        assert!(validate_charts("s", &[bad]).is_err());
        let mut bad = good.clone();
        bad.series[0].prim = "A".into();
        assert!(validate_charts("s", &[bad]).is_err());
        let mut bad = good.clone();
        bad.series[0].color = Some("pink".into());
        assert!(validate_charts("s", &[bad]).is_err());
        let mut bad = good.clone();
        bad.y_min = Some(2.0);
        bad.y_max = Some(1.0);
        assert!(validate_charts("s", &[bad]).is_err());
        assert!(
            validate_charts("s", &[good.clone(), good]).is_err(),
            "ids are unique"
        );
    }

    #[test]
    fn axis_range_includes_the_reference_and_widens_a_flat_line() {
        let mut definition =
            chart(r#"{"id":"c","window_s":10,"series":[{"prim":"/A","signal":"v","label":"V"}]}"#);
        let (low, high) = axis_range(&definition, [2.0, 2.0].into_iter()).unwrap();
        assert!(low < 2.0 && high > 2.0);
        definition.reference = Some(RuntimeUiChartReference {
            value: 10.0,
            label: "max".into(),
        });
        let (_, high) = axis_range(&definition, [0.0, 1.0].into_iter()).unwrap();
        assert!(high > 10.0);
        assert_eq!(format_value(0.012345), "0.0123");
        assert_eq!(format_value(1234.6), "1235");
        assert_eq!(format_span(3600.0), "60 min");
        assert_eq!(format_span(10.0), "10 s");
    }
}
