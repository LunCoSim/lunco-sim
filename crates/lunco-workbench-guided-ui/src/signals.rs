//! Charts and gauges on a guided HUD card, bound to recorded signals.
//!
//! A card's signals ask [`ChartFeeds`] for their history, the same feed that
//! runtime UI charts draw. When the feed publishes, [`GuidedHudSignals`] takes
//! what each signal shows. A card writes it as a row: a chart of the runtime UI
//! or a gauge.

use bevy::prelude::*;
use lunco_exposure_core::{ChartFeeds, ChartSeriesRequest, ChartSpan};
use lunco_ui::{RuntimeUiChartDefinition, RuntimeUiChartReference, RuntimeUiChartSeriesDefinition};
use lunco_viz_core::{SteadyRange, axis_range, with_unit};

/// Most signals one card shows.
const MAX_SIGNALS: usize = 6;
/// Seconds of simulation time a chart shows when its `window_s` is omitted.
const DEFAULT_WINDOW_S: f64 = 60.0;
/// A gauge shows the newest sample only, so it asks for a short history.
const GAUGE_WINDOW_S: f64 = 1.0;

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
    /// Samples of the history the signal reads.
    points: usize,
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
            })
            .collect()
    }

    /// What the card writes for each signal.
    pub(crate) fn rows(&self) -> impl Iterator<Item = SignalRow<'_>> {
        self.0.iter().map(CardSignal::row)
    }
}

/// One signal in the `InspectGuidedHud` report.
#[derive(serde::Serialize)]
pub(crate) struct SignalReport<'a> {
    #[serde(flatten)]
    signal: &'a GuidedHudSignal,
    #[serde(flatten)]
    view: &'a SignalView,
}

/// How a card shows one signal.
pub(crate) enum SignalPart {
    /// Nothing records the signal; the note says why.
    Missing,
    /// A chart of the runtime UI.
    Chart,
    /// A bar filled to `fill`, with a tick at `mark`; both from 0 to 1.
    Gauge { fill: f64, mark: Option<f64> },
}

/// One signal as a card writes it.
pub(crate) struct SignalRow<'a> {
    pub(crate) signal: &'a GuidedHudSignal,
    /// The newest value with its unit; empty without one.
    pub(crate) value: String,
    /// The limits of a gauge, or why there is nothing to show.
    pub(crate) note: String,
    pub(crate) part: SignalPart,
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
            points: series.points.len(),
            missing: None,
        };
    }

    fn row(&self) -> SignalRow<'_> {
        let CardSignal { signal, view, .. } = self;
        let unit = view.unit.as_deref();
        let value = view
            .value
            .map_or_else(String::new, |value| with_unit(value, unit));
        if let Some(reason) = &view.missing {
            return SignalRow {
                signal,
                value,
                note: format!("Not available: {reason}"),
                part: SignalPart::Missing,
            };
        }
        if !signal.is_gauge() {
            let note = if view.range.is_some() {
                String::new()
            } else {
                "Waiting for data".to_owned()
            };
            return SignalRow {
                signal,
                value,
                note,
                part: SignalPart::Chart,
            };
        }
        let Some((low, high)) = signal.min.zip(signal.max) else {
            return SignalRow {
                signal,
                value,
                note: "A gauge needs min and max".to_owned(),
                part: SignalPart::Missing,
            };
        };
        let part = |value: f64| ((value - low) / (high - low)).clamp(0.0, 1.0);
        let mut note = format!("{} to {}", with_unit(low, None), with_unit(high, unit));
        if let Some(threshold) = signal.threshold {
            let name = signal.threshold_label.as_deref().unwrap_or("Threshold");
            note += &format!(" · {name} {}", with_unit(threshold, unit));
        }
        SignalRow {
            signal,
            value,
            note,
            part: SignalPart::Gauge {
                fill: view.value.map_or(0.0, part),
                mark: signal.threshold.map(part),
            },
        }
    }
}

impl GuidedHudSignal {
    /// The chart of the runtime UI that draws this signal.
    pub(crate) fn chart(&self, id: String) -> RuntimeUiChartDefinition {
        RuntimeUiChartDefinition {
            id,
            window_s: Some(self.window()),
            series: vec![RuntimeUiChartSeriesDefinition {
                prim: self.prim.clone(),
                signal: self.signal.clone(),
                label: self.label.clone(),
                ..default()
            }],
            reference: self.threshold.map(|value| RuntimeUiChartReference {
                value,
                label: self
                    .threshold_label
                    .clone()
                    .unwrap_or_else(|| "Threshold".to_owned()),
            }),
            y_min: self.min,
            y_max: self.max,
            ..default()
        }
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
