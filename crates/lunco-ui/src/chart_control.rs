//! What the user can do with a `<chart>`: zoom, pan, read values and add
//! signals. Each is allowed per chart in the manifest.
//!
//! With `"interactive": true` the wheel zooms the time axis at the pointer, a
//! drag moves it and a double click shows the newest samples again. With the
//! keyboard on the plot, Left and Right move, Up and Down zoom and Home shows the
//! newest samples. A line follows the pointer, and the time and each series'
//! nearest sample are written in the plot. Charts of a surface with the same
//! `"time_axis"` share all of this.
//!
//! With `"accepts_signals": true` an element with `tag:ui_signal_prim`,
//! `tag:ui_signal` and `tag:ui_signal_label` can be dragged onto the chart. The
//! A drag that begins elsewhere, on a row of a tree say, names its signal in
//! [`RuntimeUiHeldSignal`]. The added series has a legend entry that removes it
//! when pressed.
//! [`SetRuntimeUiChartSignals`] replaces the added series. They last until the
//! scene closes.
//!
//! Classes: `chart-cursor`, `chart-readout`, `chart-readout-time`,
//! `chart-readout-value`, `chart-signal-drag`; `added` on a legend entry; and
//! `drop-target` or `drop-refused` on a chart with a signal held over it.

use super::chart::*;
use super::chart_published::*;
use super::controls::*;
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::FocusedInput;
use bevy::picking::events::{
    PointerClick, PointerDrag, PointerDragDrop, PointerDragEnd, PointerDragEnter, PointerDragLeave,
    PointerDragStart, PointerMove, PointerOut, PointerScroll,
};
use bevy::ui::ComputedUiRenderTargetInfo;
use bevy_ui_widgets::{Activate, Button as ButtonWidget};
use lunco_exposure_core::ChartSpan;

/// The shortest time span a chart can show, in seconds.
const MIN_WINDOW_S: f64 = 0.001;
/// How much one wheel line or key press changes the time span.
const ZOOM_STEP: f64 = 1.25;
/// How far one key press moves, as part of the time span.
const PAN_STEP: f64 = 0.1;
/// Wheel pixels that count as one line.
const PIXELS_PER_LINE: f32 = 40.0;
/// How far the pointer moves, in pixels, before a press becomes a drag.
const DRAG_SLACK: f32 = 4.0;
const SIGNAL_DRAG_Z: i32 = 9500;

/// A surface and one of its time axes.
pub(super) type AxisKey = (String, String);

/// The axis a chart is on: a shared one, or its own.
pub(super) fn axis_key(surface: &str, chart: &RuntimeUiChartDefinition) -> AxisKey {
    let axis = match &chart.time_axis {
        Some(axis) => format!("axis:{axis}"),
        None => format!("chart:{}", chart.id),
    };
    (surface.to_owned(), axis)
}

/// The zoomed time axes and the series the user added.
#[derive(Resource, Default)]
pub(super) struct ChartAxes {
    zooms: HashMap<AxisKey, ChartSpan>,
    added: HashMap<(String, String), Vec<RuntimeUiChartSeriesDefinition>>,
}
impl lunco_core::SceneResource for ChartAxes {}

impl ChartAxes {
    /// The span a zoomed or moved chart shows.
    pub(super) fn zoom(
        &self,
        surface: &str,
        chart: &RuntimeUiChartDefinition,
    ) -> Option<ChartSpan> {
        self.zooms.get(&axis_key(surface, chart)).copied()
    }

    /// The authored series, then the added ones, up to the limit.
    pub(super) fn series<'a>(
        &'a self,
        surface: &str,
        chart: &'a RuntimeUiChartDefinition,
    ) -> impl Iterator<Item = &'a RuntimeUiChartSeriesDefinition> {
        let added = self.added.get(&(surface.to_owned(), chart.id.clone()));
        chart
            .series
            .iter()
            .chain(
                added
                    .filter(|_| chart.accepts_signals)
                    .into_iter()
                    .flatten(),
            )
            .take(MAX_SERIES)
    }

    /// Why a chart cannot take another signal. The owner of a `published` chart
    /// knows other sources than prims.
    fn refusal(
        &self,
        surface: &str,
        chart: &RuntimeUiChartDefinition,
        published: bool,
        signal: &RuntimeUiChartSeriesDefinition,
    ) -> Option<String> {
        if !chart.accepts_signals {
            return Some(format!("chart `{}` does not accept signals", chart.id));
        }
        if !(published || signal.prim.starts_with('/')) || signal.signal.trim().is_empty() {
            return Some("a signal needs an absolute `prim` path and a `signal`".to_owned());
        }
        if self
            .series(surface, chart)
            .any(|other| other.prim == signal.prim && other.signal == signal.signal)
        {
            return Some(format!(
                "chart `{}` already shows `{}` of `{}`",
                chart.id, signal.signal, signal.prim
            ));
        }
        (self.series(surface, chart).count() == MAX_SERIES)
            .then(|| format!("chart `{}` already has {MAX_SERIES} series", chart.id))
    }

    fn add(&mut self, surface: &str, chart: &str, signal: RuntimeUiChartSeriesDefinition) {
        self.added
            .entry((surface.to_owned(), chart.to_owned()))
            .or_default()
            .push(signal);
    }
}

/// Where the pointer is on a time axis, as a part of its span.
#[derive(Resource, Default, PartialEq)]
struct ChartCursor(Option<(AxisKey, f64)>);
impl lunco_core::SceneResource for ChartCursor {}

/// The time a chart shows, in seconds of simulation time.
#[derive(Clone, Debug, Default)]
pub(super) struct ChartTime {
    pub(super) axis: Option<AxisKey>,
    /// The authored window.
    pub(super) base: f64,
    pub(super) window: f64,
    pub(super) end: f64,
    /// The chart follows the newest sample.
    pub(super) live: bool,
    pub(super) history: Option<(f64, f64)>,
}

impl ChartTime {
    /// Show `window` seconds up to `end`, within the recorded history. `None`
    /// is the authored window at the newest sample.
    fn span(&self, window: f64, end: f64) -> Option<ChartSpan> {
        let (oldest, newest) = self.history?;
        let longest = (newest - oldest).max(self.base);
        let window = window.clamp(MIN_WINDOW_S.min(longest), longest);
        let end = end.max(oldest + window).min(newest);
        let live = newest - end <= window * 1e-3;
        if live && (window - self.base).abs() <= self.base * 1e-6 {
            return None;
        }
        Some(ChartSpan::new(window, (!live).then_some(end)))
    }

    /// Scale the span by `factor`, keeping the time at `at` in place.
    fn zoomed(&self, factor: f64, at: f64) -> Option<ChartSpan> {
        let fixed = self.end - self.window * (1.0 - at);
        let window = self.window * factor;
        self.span(window, fixed + window * (1.0 - at))
    }
}

/// The plot of an interactive chart.
#[derive(Component)]
pub(super) struct ChartPlot;

/// A drag of the plot.
#[derive(Component)]
struct ChartPan {
    /// The span end it began with.
    end: f64,
    moved: bool,
}

/// The nodes that show the values at the cursor.
#[derive(Component)]
pub(super) struct ChartReadout {
    line: Entity,
    panel: Entity,
    time: Entity,
    values: Vec<Entity>,
    shown: bool,
}

impl ChartReadout {
    /// The time and values on screen, for `InspectRuntimeUiCharts`.
    pub(super) fn shown_texts(&self, texts: &Query<&Text>) -> Vec<String> {
        std::iter::once(&self.time)
            .chain(&self.values)
            .filter(|_| self.shown)
            .filter_map(|text| Some(texts.get(*text).ok()?.0.clone()))
            .collect()
    }
}

/// An element whose signal can be dragged onto a chart; `None` while its tags
/// name no signal.
#[derive(Component)]
struct SignalSource(Option<RuntimeUiChartSeriesDefinition>);

/// The label that follows a dragged signal.
#[derive(Component)]
struct SignalGhost(Entity);

/// Replace the series that were added to a chart with `accepts_signals`. Each
/// row has a `prim`, a `signal` and optionally a `label`.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiChartSignals {
    pub surface: String,
    pub chart: String,
    pub signals: Vec<BTreeMap<String, String>>,
}

#[lunco_core::on_command(SetRuntimeUiChartSignals)]
fn on_set_runtime_ui_chart_signals(
    trigger: On<SetRuntimeUiChartSignals>,
    charts: AllCharts,
    mut axes: ResMut<ChartAxes>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let chart = charts
        .find(&request.surface, &request.chart)
        .filter(|found| found.declared.is_some())
        .map(|found| found.chart)
        .ok_or_else(|| {
            format!(
                "surface `{}` declares no chart `{}`",
                request.surface, request.chart
            )
        })?;
    let mut next = ChartAxes::default();
    for row in &request.signals {
        let signal = signal_series(|name| row.get(name).cloned())
            .ok_or("a signal needs a `prim` and a `signal`")?;
        if let Some(reason) = next.refusal(&request.surface, chart, false, &signal) {
            return Err(reason);
        }
        next.add(&request.surface, &request.chart, signal);
    }
    let key = (request.surface.clone(), request.chart.clone());
    let added = next.added.remove(&key).unwrap_or_default();
    axes.added.insert(key, added);
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(on_set_runtime_ui_chart_signals);

fn signal_series(field: impl Fn(&str) -> Option<String>) -> Option<RuntimeUiChartSeriesDefinition> {
    let filled = |name| field(name).filter(|text| !text.trim().is_empty());
    let signal = filled("signal")?;
    Some(RuntimeUiChartSeriesDefinition {
        prim: filled("prim")?,
        label: filled("label").unwrap_or_else(|| signal.clone()),
        signal,
        ..default()
    })
}

pub(super) fn install<M>(app: &mut App, draw_charts: impl IntoSystemSet<M>) {
    register_all_commands(app);
    app.init_scene_resource::<ChartAxes>()
        .init_scene_resource::<ChartCursor>()
        .init_resource::<RuntimeUiHeldSignal>()
        .add_systems(Last, forget_held_signal)
        .add_systems(
            Update,
            (
                sync_signal_sources.after(resolve_runtime_ui_html_input_attributes),
                show_chart_cursor.after(draw_charts),
            ),
        );
}

/// Seconds with enough decimals to tell apart a thousandth of `window`.
pub(super) fn format_time(seconds: f64, window: f64) -> String {
    let decimals = (2.0 - window.log10().floor()).clamp(0.0, 6.0) as usize;
    format!("{seconds:.decimals$} s")
}

/// The chart a removable legend entry belongs to.
pub(super) struct ChartEntry {
    pub(super) surface: String,
    pub(super) chart: String,
    pub(super) published: bool,
}

/// One legend entry. A series the user may remove names its chart, and a press
/// removes it.
pub(super) fn spawn_legend_entry(
    commands: &mut Commands,
    legend: Entity,
    added: Option<ChartEntry>,
    series: &RuntimeUiChartSeriesDefinition,
    color: Color,
    drawn: bool,
) {
    let mut classes = String::from("chart-series");
    if added.is_some() {
        classes.push_str(" added");
    }
    if !drawn {
        classes.push_str(" undrawn");
    }
    let text = match added {
        Some(_) => format!("{} \u{00d7}", series.label),
        None => series.label.clone(),
    };
    let mut entry = commands.spawn((
        Node::default(),
        Text::new(text),
        TextColor(color),
        ClassList::new(&classes),
        ChildOf(legend),
    ));
    let Some(chart) = added else {
        entry.insert(Pickable::IGNORE);
        return;
    };
    let label = format!("Remove {}", series.label);
    let mut node = accesskit::Node::new(accesskit::Role::Button);
    node.set_label(label.clone());
    let series = series.clone();
    entry
        .insert((
            ButtonWidget,
            Pickable::default(),
            bevy::a11y::AccessibilityNode(node),
            bevy::input_focus::tab_navigation::TabIndex(0),
            RuntimeUiControl {
                kind: ControlKind::Button,
                text: label.clone(),
                label,
            },
        ))
        .observe(
            move |_: On<Activate>, mut commands: Commands, mut axes: ResMut<ChartAxes>| {
                let key = (chart.surface.clone(), chart.chart.clone());
                if chart.published {
                    commands.trigger(RuntimeUiChartSignalEdit {
                        surface: key.0,
                        chart: key.1,
                        signal: series.clone(),
                        add: false,
                    });
                } else if let Some(added) = axes.added.get_mut(&key) {
                    added
                        .retain(|other| other.prim != series.prim || other.signal != series.signal);
                }
            },
        );
}

/// Give a chart the input and the nodes its manifest entry asks for.
pub(super) fn equip_chart(
    commands: &mut Commands,
    chart: Entity,
    plot: Entity,
    definition: &RuntimeUiChartDefinition,
    published: bool,
    colors: &[Color],
    theme: &lunco_theme::Theme,
) {
    let (definition, colors) = (definition.clone(), colors.to_vec());
    let muted = bevy_color(theme.tokens.text_subdued);
    let raised = bevy_color(theme.tokens.surface_raised);
    commands.queue(move |world: &mut World| {
        if definition.accepts_signals && world.get::<ChartDrop>(chart).is_none() {
            world
                .entity_mut(chart)
                .insert((ChartDrop, Pickable::default()))
                .observe(hold_signal)
                .observe(release_signal)
                .observe(drop_signal);
        }
        // The pointer reads and moves time, which such a chart does not show.
        if !definition.interactive || definition.x.is_some() {
            return;
        }
        if world.get::<ChartPlot>(plot).is_none() {
            let mut node = accesskit::Node::new(accesskit::Role::Figure);
            node.set_label(definition.id.clone());
            let name = world
                .get::<UiId>(chart)
                .map_or_else(|| definition.id.clone(), |id| id.id().clone());
            world
                .entity_mut(plot)
                .insert((
                    ChartPlot,
                    Pickable::default(),
                    RuntimeUiPartName {
                        id: format!("{name}.plot"),
                        label: definition.id.clone(),
                    },
                    RuntimeUiControl {
                        kind: ControlKind::Chart,
                        label: definition.id.clone(),
                        text: String::new(),
                    },
                    bevy::a11y::AccessibilityNode(node),
                    bevy::input_focus::tab_navigation::TabIndex(0),
                ))
                .observe(zoom_chart)
                .observe(begin_chart_pan)
                .observe(pan_chart)
                .observe(end_chart_pan)
                .observe(click_chart)
                .observe(move |event: On<PointerClick>, pick: ChartPick| {
                    if published {
                        pick.press(&event);
                    }
                })
                .observe(move_chart_cursor)
                .observe(leave_chart_cursor)
                .observe(chart_key);
        }
        if let Some(old) = world.entity_mut(chart).take::<ChartReadout>() {
            world.despawn(old.line);
            world.despawn(old.panel);
        }
        let line = world
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    display: Display::None,
                    width: px(1),
                    height: percent(100),
                    ..default()
                },
                BackgroundColor(muted),
                ClassList::new("chart-cursor"),
                Pickable::IGNORE,
                ChildOf(plot),
            ))
            .id();
        let panel = world
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    top: px(0),
                    right: px(0),
                    padding: UiRect::axes(px(6), px(3)),
                    ..default()
                },
                BackgroundColor(raised),
                ClassList::new("chart-readout"),
                Pickable::IGNORE,
                ChildOf(plot),
            ))
            .id();
        let mut text = |color: Color, class: &str| {
            world
                .spawn((
                    Node::default(),
                    Text::new(""),
                    TextLayout::no_wrap(),
                    TextColor(color),
                    ClassList::new(class),
                    Pickable::IGNORE,
                    ChildOf(panel),
                ))
                .id()
        };
        let time = text(muted, "chart-axis chart-readout-time");
        let values = colors
            .iter()
            .map(|color| text(*color, "chart-readout-value"))
            .collect();
        world.entity_mut(chart).insert(ChartReadout {
            line,
            panel,
            time,
            values,
            shown: false,
        });
    });
}

/// The value of the sample nearest to `time`; `None` in a gap or before the
/// first sample. The newest value holds.
fn value_at(points: &[(f64, f64)], time: f64) -> Option<f64> {
    let after = points.partition_point(|(sample, _)| *sample < time);
    let nearest = match (points[..after].last(), points.get(after)) {
        (Some(before), Some(next)) if time - before.0 <= next.0 - time => before,
        (Some(_), Some(next)) => next,
        (Some(before), None) => before,
        (None, Some(next)) if next.0 <= time => next,
        _ => return None,
    };
    nearest.1.is_finite().then_some(nearest.1)
}

fn show_chart_cursor(
    cursor: Res<ChartCursor>,
    mut charts: Query<(Ref<ChartView>, Mut<ChartReadout>)>,
    mut nodes: Query<&mut Node>,
    mut texts: Query<&mut Text>,
) {
    for (view, mut readout) in &mut charts {
        if !cursor.is_changed() && !view.is_changed() && !readout.is_added() {
            continue;
        }
        let at = cursor.0.as_ref().and_then(|(axis, at)| {
            (view.time.axis.as_ref() == Some(axis) && view.time.history.is_some()).then_some(*at)
        });
        if readout.shown != at.is_some() {
            readout.shown = at.is_some();
        }
        for node in [readout.line, readout.panel] {
            if let Ok(mut node) = nodes.get_mut(node) {
                let mut next = node.clone();
                next.display = match at {
                    Some(_) => Display::Flex,
                    None => Display::None,
                };
                node.set_if_neq(next);
            }
        }
        let Some(at) = at else {
            continue;
        };
        if let Ok(mut line) = nodes.get_mut(readout.line) {
            line.left = percent((at * 100.0) as f32);
        }
        let time = view.time.end - view.time.window * (1.0 - at);
        let mut write = |entity: Entity, text: String| {
            if let Ok(mut current) = texts.get_mut(entity) {
                current.set_if_neq(Text::new(text));
            }
        };
        write(readout.time, format_time(time, view.time.window));
        for (entity, series) in readout.values.iter().zip(&view.series) {
            let value = value_at(&series.data, time).map_or("\u{2013}".to_owned(), |value| {
                with_unit(value, view.unit.as_deref())
            });
            write(*entity, format!("{} {value}", series.label));
        }
    }
}

/// Changes the time axis of the chart a plot belongs to.
#[derive(SystemParam)]
struct ChartMover<'w, 's> {
    charts: Query<'w, 's, &'static ChartView>,
    parents: Query<'w, 's, &'static ChildOf>,
    axes: ResMut<'w, ChartAxes>,
    boxes: Query<
        'w,
        's,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static ComputedUiRenderTargetInfo,
        ),
        With<ChartPlot>,
    >,
    ui_scale: Res<'w, UiScale>,
}

impl ChartMover<'_, '_> {
    fn time(&self, plot: Entity) -> Option<ChartTime> {
        let chart = self.parents.get(plot).ok()?.parent();
        let mut time = self.charts.get(chart).ok()?.time.clone();
        // Several inputs may arrive before the chart is drawn again.
        if let Some(span) = self.axes.zooms.get(time.axis.as_ref()?) {
            time.window = span.window();
            time.end = span.end().or(time.history.map(|(_, newest)| newest))?;
        }
        Some(time)
    }

    fn set(&mut self, time: &ChartTime, span: Option<ChartSpan>) {
        let (Some(axis), Some(_)) = (&time.axis, time.history) else {
            return;
        };
        if self.axes.zooms.get(axis) == span.as_ref() {
            return;
        }
        match span {
            Some(span) => self.axes.zooms.insert(axis.clone(), span),
            None => self.axes.zooms.remove(axis),
        };
    }

    /// The pointer as a part of the plot's width.
    fn at(&self, plot: Entity, pointer: Vec2) -> Option<f64> {
        let (node, transform, target) = self.boxes.get(plot).ok()?;
        let at = node.normalize_point(
            *transform,
            pointer * target.scale_factor() / self.ui_scale.0,
        )?;
        Some(f64::from(at.x + 0.5).clamp(0.0, 1.0))
    }
}

fn zoom_chart(mut event: On<PointerScroll>, mut mover: ChartMover) {
    event.propagate(false);
    let lines = match event.unit {
        bevy::input::mouse::MouseScrollUnit::Line => event.y,
        bevy::input::mouse::MouseScrollUnit::Pixel => event.y / PIXELS_PER_LINE,
    };
    if let (Some(time), Some(at)) = (
        mover.time(event.entity),
        mover.at(event.entity, event.pointer.position),
    ) {
        let span = time.zoomed(ZOOM_STEP.powf(-f64::from(lines)), at);
        mover.set(&time, span);
    }
}

fn begin_chart_pan(mut event: On<PointerDragStart>, mut commands: Commands, mover: ChartMover) {
    if event.button != PointerButton::Primary {
        return;
    }
    event.propagate(false);
    if let Some(time) = mover.time(event.entity) {
        commands.entity(event.entity).insert(ChartPan {
            end: time.end,
            moved: false,
        });
    }
}

fn pan_chart(mut event: On<PointerDrag>, mut pans: Query<&mut ChartPan>, mut mover: ChartMover) {
    let Ok(mut pan) = pans.get_mut(event.entity) else {
        return;
    };
    event.propagate(false);
    if !pan.moved {
        if event.distance.x.abs() < DRAG_SLACK {
            return;
        }
        pan.moved = true;
    }
    let Ok((node, _, target)) = mover.boxes.get(event.entity) else {
        return;
    };
    let width = node.size().x * mover.ui_scale.0 / target.scale_factor();
    if let Some(time) = mover.time(event.entity)
        && width > 0.0
    {
        let moved = f64::from(event.distance.x / width) * time.window;
        let span = time.span(time.window, pan.end - moved);
        mover.set(&time, span);
    }
}

fn end_chart_pan(mut event: On<PointerDragEnd>, mut commands: Commands) {
    event.propagate(false);
    commands.entity(event.entity).try_remove::<ChartPan>();
}

/// Tells the owner of a published chart which time was pressed.
#[derive(SystemParam)]
struct ChartPick<'w, 's> {
    commands: Commands<'w, 's>,
    views: Query<'w, 's, &'static ChartView>,
    pans: Query<'w, 's, &'static ChartPan>,
    mover: ChartMover<'w, 's>,
}

impl ChartPick<'_, '_> {
    fn press(mut self, event: &On<PointerClick>) {
        let plot = event.entity;
        if event.button != PointerButton::Primary
            || event.count != 1
            || self.pans.get(plot).is_ok_and(|pan| pan.moved)
        {
            return;
        }
        let view = self
            .mover
            .parents
            .get(plot)
            .and_then(|parent| self.views.get(parent.parent()));
        if let (Ok(view), Some(time), Some(at)) = (
            view,
            self.mover.time(plot),
            self.mover.at(plot, event.pointer.position),
        ) {
            self.commands.trigger(RuntimeUiChartPicked {
                surface: view.surface.clone(),
                chart: view.chart.clone(),
                time: time.end - time.window * (1.0 - at),
            });
        }
    }
}

/// A double click shows the authored window at the newest sample.
fn click_chart(mut event: On<PointerClick>, pans: Query<&ChartPan>, mut mover: ChartMover) {
    if event.button != PointerButton::Primary {
        return;
    }
    event.propagate(false);
    if event.count == 2
        && !pans.get(event.entity).is_ok_and(|pan| pan.moved)
        && let Some(time) = mover.time(event.entity)
    {
        mover.set(&time, None);
    }
}

fn move_chart_cursor(event: On<PointerMove>, mover: ChartMover, mut cursor: ResMut<ChartCursor>) {
    if let (Some(time), Some(at)) = (
        mover.time(event.entity),
        mover.at(event.entity, event.pointer.position),
    ) {
        cursor.set_if_neq(ChartCursor(time.axis.map(|axis| (axis, at))));
    }
}

fn leave_chart_cursor(_: On<PointerOut>, mut cursor: ResMut<ChartCursor>) {
    cursor.set_if_neq(ChartCursor(None));
}

fn chart_key(mut event: On<FocusedInput<KeyboardInput>>, mut mover: ChartMover) {
    if event.input.state != ButtonState::Pressed {
        return;
    }
    let plot = event.focused_entity;
    let Some(time) = mover.time(plot) else {
        return;
    };
    // A chart that follows the newest sample keeps doing so.
    let at = if time.live { 1.0 } else { 0.5 };
    let step = time.window * PAN_STEP;
    let span = match event.input.key_code {
        KeyCode::ArrowLeft => time.span(time.window, time.end - step),
        KeyCode::ArrowRight => time.span(time.window, time.end + step),
        KeyCode::ArrowUp => time.zoomed(1.0 / ZOOM_STEP, at),
        KeyCode::ArrowDown => time.zoomed(ZOOM_STEP, at),
        KeyCode::Home => None,
        _ => return,
    };
    event.propagate(false);
    mover.set(&time, span);
}

/// A chart that takes dropped signals.
#[derive(Component)]
struct ChartDrop;

/// Let the elements that name a signal be dragged.
fn sync_signal_sources(
    mut commands: Commands,
    elements: Query<(Entity, &Tags, Has<SignalSource>), Changed<Tags>>,
) {
    for (entity, tags, known) in &elements {
        if !tags.tags().contains_key("ui_signal") {
            continue;
        }
        let series = signal_series(|name| {
            let tag = match name {
                "signal" => "ui_signal".to_owned(),
                part => format!("ui_signal_{part}"),
            };
            tags.tags().get(&tag).cloned()
        });
        let mut element = commands.entity(entity);
        element.try_insert(SignalSource(series));
        if !known {
            element
                .try_insert(Pickable::default())
                .observe(begin_signal_drag)
                .observe(drag_signal)
                .observe(end_signal_drag);
        }
    }
}

fn begin_signal_drag(
    mut event: On<PointerDragStart>,
    mut commands: Commands,
    sources: Query<&SignalSource>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    let (Ok(SignalSource(Some(series))), Some(root)) = (
        sources.get(event.entity),
        runtime_ui_surface_ancestor(event.entity, &roots, &parents),
    ) else {
        return;
    };
    if event.button != PointerButton::Primary {
        return;
    }
    event.propagate(false);
    let theme = theme.as_deref().cloned().unwrap_or_default();
    let ghost = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                padding: UiRect::axes(px(8), px(4)),
                border_radius: BorderRadius::all(px(theme.rounding.button)),
                ..default()
            },
            Text::new(series.label.clone()),
            TextLayout::no_wrap(),
            TextColor(bevy_color(theme.tokens.text)),
            BackgroundColor(bevy_color(theme.tokens.surface_raised)),
            ClassList::new("chart-signal-drag"),
            GlobalZIndex(SIGNAL_DRAG_Z),
            bevy::ui::OverrideClip,
            Pickable::IGNORE,
            ChildOf(root),
        ))
        .id();
    commands.entity(event.entity).insert(SignalGhost(ghost));
}

fn drag_signal(
    mut event: On<PointerDrag>,
    ghosts: Query<&SignalGhost>,
    parents: Query<&ChildOf>,
    boxes: Query<(
        &ComputedNode,
        &UiGlobalTransform,
        &ComputedUiRenderTargetInfo,
    )>,
    mut nodes: Query<&mut Node>,
    ui_scale: Res<UiScale>,
) {
    let Ok(SignalGhost(ghost)) = ghosts.get(event.entity) else {
        return;
    };
    event.propagate(false);
    let Ok(parent) = parents.get(*ghost) else {
        return;
    };
    let Ok((root, transform, target)) = boxes.get(parent.parent()) else {
        return;
    };
    let corner = (transform.translation - root.size() / 2.0) * root.inverse_scale_factor;
    let pointer =
        event.pointer.position * target.scale_factor() / ui_scale.0 * root.inverse_scale_factor;
    if let Ok(mut node) = nodes.get_mut(*ghost) {
        node.display = Display::Flex;
        node.left = px(pointer.x - corner.x + 12.0);
        node.top = px(pointer.y - corner.y + 12.0);
    }
}

fn end_signal_drag(
    mut event: On<PointerDragEnd>,
    mut commands: Commands,
    ghosts: Query<&SignalGhost>,
) {
    if let Ok(SignalGhost(ghost)) = ghosts.get(event.entity) {
        event.propagate(false);
        commands.entity(*ghost).try_despawn();
        commands.entity(event.entity).try_remove::<SignalGhost>();
    }
}

/// The drag ends with the button's release; the charts saw it before this.
fn forget_held_signal(
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    mut held: ResMut<RuntimeUiHeldSignal>,
) {
    let pressed = buttons.is_some_and(|buttons| buttons.pressed(MouseButton::Left));
    if held.0.is_some() && !pressed {
        held.0 = None;
    }
}

/// The chart and signal of a drag over a chart.
#[derive(SystemParam)]
struct SignalDrop<'w, 's> {
    commands: Commands<'w, 's>,
    sources: Query<'w, 's, &'static SignalSource>,
    held: Res<'w, RuntimeUiHeldSignal>,
    charts: Query<'w, 's, (&'static ChartView, &'static Tags), With<ChartDrop>>,
    defined: AllCharts<'w>,
    axes: ResMut<'w, ChartAxes>,
}

impl SignalDrop<'_, '_> {
    /// The signal that dragging `source` carries.
    fn signal(&self, source: Entity) -> Option<&RuntimeUiChartSeriesDefinition> {
        match self.sources.get(source) {
            Ok(SignalSource(signal)) => signal.as_ref(),
            Err(_) => self.held.0.as_ref(),
        }
    }

    fn refusal(&self, chart: Entity, source: Entity) -> Option<Option<String>> {
        let signal = self.signal(source)?;
        let (view, _) = self.charts.get(chart).ok()?;
        let found = self.defined.find(&view.surface, &view.chart)?;
        let published = found.declared.is_none();
        Some(
            self.axes
                .refusal(&view.surface, found.chart, published, signal),
        )
    }

    fn mark(&mut self, chart: Entity, class: &str) {
        if let Ok((_, tags)) = self.charts.get(chart) {
            let classes = control_classes(tags, class);
            self.commands.entity(chart).insert(classes);
        }
    }
}

fn hold_signal(event: On<PointerDragEnter>, mut drop: SignalDrop) {
    match drop.refusal(event.entity, event.dragged) {
        Some(None) => drop.mark(event.entity, "drop-target"),
        Some(Some(_)) => drop.mark(event.entity, "drop-refused"),
        None => {}
    }
}

fn release_signal(event: On<PointerDragLeave>, mut drop: SignalDrop) {
    if drop.signal(event.dragged).is_some() {
        drop.mark(event.entity, "");
    }
}

fn drop_signal(mut event: On<PointerDragDrop>, mut drop: SignalDrop) {
    let Some(refusal) = drop.refusal(event.entity, event.dropped) else {
        return;
    };
    event.propagate(false);
    drop.mark(event.entity, "");
    if refusal.is_none()
        && let Ok((view, _)) = drop.charts.get(event.entity)
        && let Some(signal) = drop.signal(event.dropped).cloned()
    {
        let (surface, chart) = (&view.surface, &view.chart);
        let published = drop
            .defined
            .find(surface, chart)
            .is_some_and(|found| found.declared.is_none());
        if published {
            drop.commands.trigger(RuntimeUiChartSignalEdit {
                surface: surface.clone(),
                chart: chart.clone(),
                signal,
                add: true,
            });
        } else {
            drop.axes.add(surface, chart, signal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> ChartTime {
        ChartTime {
            axis: Some(("s".into(), "chart:c".into())),
            base: 20.0,
            window: 20.0,
            end: 100.0,
            live: true,
            history: Some((0.0, 100.0)),
        }
    }

    #[test]
    fn zoom_keeps_the_time_under_the_pointer() {
        let span = live().zoomed(0.5, 0.25).unwrap();
        assert_eq!((span.window(), span.end()), (10.0, Some(92.5)));
        let span = live().zoomed(0.5, 1.0).unwrap();
        assert_eq!(span.end(), None, "at the right edge the chart stays live");
    }

    #[test]
    fn the_view_stays_within_the_history() {
        assert_eq!(live().span(20.0, 130.0), None, "the newest samples again");
        assert_eq!(live().span(20.0, 5.0).unwrap().end(), Some(20.0));
        assert_eq!(live().zoomed(100.0, 0.5).unwrap().window(), 100.0);
        assert_eq!(live().zoomed(0.0, 0.5).unwrap().window(), MIN_WINDOW_S);
    }

    #[test]
    fn the_cursor_reads_the_nearest_sample() {
        let points = [(1.0, 10.0), (2.0, f64::NAN), (3.0, 30.0)];
        assert_eq!(value_at(&points, 0.5), None);
        assert_eq!(value_at(&points, 1.4), Some(10.0));
        assert_eq!(value_at(&points, 2.2), None, "a gap has no value");
        assert_eq!(value_at(&points, 9.0), Some(30.0));
    }
}
