//! Charts and gauges on a guided HUD card, bound to recorded signals.
//!
//! A card's signals ask [`ChartFeeds`] for their history, the same feed that
//! runtime UI charts draw. When the feed publishes, [`GuidedHudSignals`] takes
//! what each signal shows, so drawing only paints prepared points.

use std::sync::Arc;

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_exposure_core::{ChartFeeds, ChartSeriesRequest, ChartSpan};
use lunco_viz::{TelemetrySparklineOptions, render_timed_sparkline};
use lunco_viz_core::{SteadyRange, axis_range, format_span, with_unit};

/// Most signals one card shows.
const MAX_SIGNALS: usize = 6;
/// Seconds of simulation time a chart shows when its `window_s` is omitted.
const DEFAULT_WINDOW_S: f64 = 60.0;
/// A gauge shows the newest sample only, so it asks for a short history.
const GAUGE_WINDOW_S: f64 = 1.0;
const CHART_HEIGHT: f32 = 56.0;
const GAUGE_HEIGHT: f32 = 10.0;

/// One recorded signal on a guided HUD card, as a small time chart or a gauge.
#[derive(Reflect, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GuidedHudSignal {
    /// `chart` or `gauge`.
    pub kind: String,
    /// USD prim path that owns the signal.
    pub prim: String,
    /// Signal path, as `ListTelemetryChannels` names it.
    pub signal: String,
    /// Name shown beside the value.
    pub label: String,
    /// Seconds of simulation time a chart shows; omitted, 60. A gauge has none.
    #[serde(default)]
    #[reflect(default)]
    pub window_s: Option<f64>,
    /// Value of a line across the chart or a tick on the gauge, in the
    /// signal's unit.
    #[serde(default)]
    #[reflect(default)]
    pub threshold: Option<f64>,
    /// Name of the threshold.
    #[serde(default)]
    #[reflect(default)]
    pub threshold_label: Option<String>,
    /// Lowest value shown. A gauge needs `min` and `max`; a chart without them
    /// follows its data.
    #[serde(default)]
    #[reflect(default)]
    pub min: Option<f64>,
    /// Highest value shown.
    #[serde(default)]
    #[reflect(default)]
    pub max: Option<f64>,
}

impl GuidedHudSignal {
    fn is_gauge(&self) -> bool {
        self.kind == "gauge"
    }

    fn window(&self) -> f64 {
        if self.is_gauge() {
            GAUGE_WINDOW_S
        } else {
            self.window_s.unwrap_or(DEFAULT_WINDOW_S)
        }
    }

    pub(crate) fn request(&self) -> ChartSeriesRequest {
        ChartSeriesRequest {
            x: None,
            prim: self.prim.clone(),
            signal: self.signal.clone(),
            span: ChartSpan::new(self.window(), None),
        }
    }

    fn validate(&self) -> Result<(), String> {
        let at = format!("HUD signal `{}`", self.label);
        if self.label.trim().is_empty() || self.signal.trim().is_empty() {
            return Err("every HUD signal needs a label and a signal".into());
        }
        if !matches!(self.kind.as_str(), "chart" | "gauge") {
            return Err(format!(
                "{at}: kind `{}` is not `chart` or `gauge`",
                self.kind
            ));
        }
        if !self.prim.starts_with('/') {
            return Err(format!(
                "{at}: prim `{}` must be an absolute path",
                self.prim
            ));
        }
        if [self.threshold, self.min, self.max]
            .into_iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err(format!("{at}: threshold, min and max must be finite"));
        }
        if self.min.zip(self.max).is_some_and(|(min, max)| min >= max) {
            return Err(format!("{at}: min must be below max"));
        }
        if self.threshold_label.is_some() && self.threshold.is_none() {
            return Err(format!("{at}: threshold_label needs a threshold"));
        }
        if self.is_gauge() {
            let Some((min, max)) = self.min.zip(self.max) else {
                return Err(format!("{at}: a gauge needs min and max"));
            };
            if self.window_s.is_some() {
                return Err(format!("{at}: a gauge has no window_s"));
            }
            if self
                .threshold
                .is_some_and(|value| !(min..=max).contains(&value))
            {
                return Err(format!("{at}: the threshold is outside min and max"));
            }
        } else if !(self.window().is_finite() && self.window() > 0.0) {
            return Err(format!(
                "{at}: window_s must be a positive number of seconds"
            ));
        }
        Ok(())
    }
}

/// Check a whole set before it replaces the one a card shows.
pub(crate) fn validate(signals: &[GuidedHudSignal]) -> Result<(), String> {
    if signals.len() > MAX_SIGNALS {
        return Err(format!("a HUD card shows up to {MAX_SIGNALS} signals"));
    }
    signals.iter().try_for_each(GuidedHudSignal::validate)
}

/// What a signal shows now.
#[derive(Clone, Debug, Default, serde::Serialize)]
struct SignalView {
    unit: Option<String>,
    /// The newest sample, unless it is not finite.
    value: Option<f64>,
    /// First and last second of simulation time shown.
    time: Option<[f64; 2]>,
    /// Lowest and highest value shown.
    range: Option<[f64; 2]>,
    #[serde(skip)]
    points: Arc<[(f64, f64)]>,
    /// Why the signal cannot be shown.
    missing: Option<String>,
}

#[derive(Clone, Debug)]
struct CardSignal {
    signal: GuidedHudSignal,
    view: SignalView,
    axis: SteadyRange,
}

/// A card's signals with what they show.
#[derive(Clone, Debug, Default)]
pub(crate) struct GuidedHudSignals(Vec<CardSignal>);

impl GuidedHudSignals {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &GuidedHudSignal> {
        self.0.iter().map(|shown| &shown.signal)
    }

    /// Replace the set. A signal that stays keeps what it shows.
    pub(crate) fn replace(&mut self, signals: &[GuidedHudSignal]) {
        let mut old = std::mem::take(&mut self.0);
        self.0 = signals
            .iter()
            .map(
                |signal| match old.iter().position(|shown| shown.signal == *signal) {
                    Some(index) => old.swap_remove(index),
                    None => CardSignal {
                        signal: signal.clone(),
                        view: SignalView::default(),
                        axis: SteadyRange::default(),
                    },
                },
            )
            .collect();
    }

    /// Take what the feed publishes for each signal.
    pub(crate) fn read(&mut self, feeds: &ChartFeeds) {
        for shown in &mut self.0 {
            shown.read(feeds);
        }
    }

    /// The signals that cannot be shown, with the reason.
    pub(crate) fn missing(&self) -> impl Iterator<Item = (&GuidedHudSignal, &str)> {
        self.0
            .iter()
            .filter_map(|shown| Some((&shown.signal, shown.view.missing.as_deref()?)))
    }

    pub(crate) fn report(&self) -> Vec<SignalReport<'_>> {
        self.0
            .iter()
            .map(|shown| SignalReport {
                signal: &shown.signal,
                view: &shown.view,
                points: shown.view.points.len(),
            })
            .collect()
    }

    pub(crate) fn render(&self, ui: &mut egui::Ui, theme: &lunco_theme::Theme, text_scale: f32) {
        for (index, shown) in self.0.iter().enumerate() {
            if index > 0 {
                ui.add_space(theme.spacing.item_spacing);
            }
            shown.render(ui, theme, text_scale);
        }
    }
}

/// One signal in the `InspectGuidedHud` report.
#[derive(serde::Serialize)]
pub(crate) struct SignalReport<'a> {
    #[serde(flatten)]
    signal: &'a GuidedHudSignal,
    #[serde(flatten)]
    view: &'a SignalView,
    points: usize,
}

impl CardSignal {
    fn read(&mut self, feeds: &ChartFeeds) {
        let request = self.signal.request();
        self.view = SignalView {
            missing: feeds.missing.get(&request).cloned(),
            ..default()
        };
        let Some(series) = feeds.series.get(&request) else {
            return;
        };
        let [first, last] = [series.history.0, series.history.1];
        let window = self.signal.window();
        let start = last - window;
        let visible = series
            .points
            .iter()
            .filter(|(time, value)| *time >= start && value.is_finite())
            .map(|(_, value)| *value);
        let axis = &mut self.axis;
        self.view = SignalView {
            unit: series.unit.clone(),
            value: series
                .points
                .last()
                .map(|(_, value)| *value)
                .filter(|value| value.is_finite()),
            time: Some([start, last]),
            range: axis_range(
                visible,
                self.signal.threshold,
                [self.signal.min, self.signal.max],
                |limits| axis.update(limits, last - first < window),
            )
            .map(|(low, high)| [low, high]),
            points: series.points.clone(),
            missing: None,
        };
    }

    fn render(&self, ui: &mut egui::Ui, theme: &lunco_theme::Theme, text_scale: f32) {
        let CardSignal { signal, view, .. } = self;
        let tokens = &theme.tokens;
        let small = |text: String, color| {
            egui::RichText::new(text)
                .color(color)
                .text_style(lunco_theme::TypographyRole::Label.text_style())
        };
        let unit = view.unit.as_deref();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&signal.label).color(tokens.text));
            if let Some(value) = view.value {
                ui.strong(with_unit(value, unit));
            }
        });
        if let Some(reason) = &view.missing {
            ui.label(small(format!("Not available: {reason}"), tokens.error));
            return;
        }
        let (Some(time), Some([low, high])) = (view.time, view.range) else {
            ui.label(small("Waiting for data".into(), tokens.text_subdued));
            return;
        };
        let width = ui.available_width();
        if signal.is_gauge() {
            let part = |value: f64| ((value - low) / (high - low)).clamp(0.0, 1.0) as f32;
            let bar = ui.add(
                egui::ProgressBar::new(view.value.map_or(0.0, part))
                    .desired_width(width)
                    .desired_height(GAUGE_HEIGHT * text_scale)
                    .fill(tokens.accent),
            );
            if let Some(threshold) = signal.threshold {
                let x = egui::lerp(bar.rect.x_range(), part(threshold));
                ui.painter().vline(
                    x,
                    bar.rect.y_range(),
                    egui::Stroke::new(2.0, tokens.warning),
                );
            }
        } else {
            render_timed_sparkline(
                ui,
                &view.points,
                time,
                [low, high],
                theme,
                TelemetrySparklineOptions {
                    width,
                    height: CHART_HEIGHT * text_scale,
                    reference_y: signal.threshold,
                    reference_color: Some(tokens.warning),
                    line_color: Some(tokens.accent),
                    ..default()
                },
            );
        }
        ui.horizontal_wrapped(|ui| {
            let mut limits = format!("{} to {}", with_unit(low, None), with_unit(high, unit));
            if !signal.is_gauge() {
                limits += &format!(" · last {}", format_span(time[1] - time[0]));
            }
            ui.label(small(limits, tokens.text_subdued));
            if let Some(threshold) = signal.threshold {
                let name = signal.threshold_label.as_deref().unwrap_or("Threshold");
                ui.label(small(
                    format!("{name} {}", with_unit(threshold, unit)),
                    tokens.warning,
                ));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauge() -> GuidedHudSignal {
        GuidedHudSignal {
            kind: "gauge".into(),
            prim: "/A".into(),
            signal: "v".into(),
            label: "V".into(),
            window_s: None,
            threshold: Some(4.0),
            threshold_label: None,
            min: Some(0.0),
            max: Some(10.0),
        }
    }

    #[test]
    fn a_kept_signal_keeps_its_reading_and_a_gap_has_no_value() {
        let mut shown = GuidedHudSignals::default();
        shown.replace(&[gauge()]);
        let mut feeds = ChartFeeds::default();
        let mut publish = |value: f64| {
            feeds.series.insert(
                gauge().request(),
                lunco_exposure_core::ChartSeries {
                    unit: Some("m".into()),
                    history: (0.0, 5.0),
                    points: vec![(4.5, 2.0), (5.0, value)].into(),
                },
            );
            feeds.series.clone()
        };
        let mut read = |series| {
            let mut feeds = ChartFeeds::default();
            feeds.series = series;
            shown.read(&feeds);
            shown.replace(&[gauge()]);
            shown.0[0].view.clone()
        };
        let view = read(publish(3.0));
        assert_eq!((view.value, view.range), (Some(3.0), Some([0.0, 10.0])));
        assert_eq!(read(publish(f64::NAN)).value, None);
    }
}
