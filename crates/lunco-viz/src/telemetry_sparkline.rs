//! Generic retained-telemetry sparkline.
//!
//! Retained telemetry signals and application-owned scalar histories use the
//! same painter. Each caller supplies history from its owning runtime resource;
//! this widget keeps only derived display points and statistics.

use std::sync::Arc;

use egui::{Color32, Id, Response, Sense, Stroke, Ui, Vec2};
use lunco_theme::Theme;

use crate::plot_fmt::decimate_min_max;
use crate::signal::{ScalarHistory, SignalRef, SignalRegistry};

/// Optional reference line and sizing policy for a telemetry sparkline.
#[derive(Clone, Copy, Debug)]
pub struct TelemetrySparklineOptions {
    pub id: Id,
    pub width: f32,
    pub height: f32,
    pub reference_y: Option<f64>,
    /// Omitted, the reference line is subdued.
    pub reference_color: Option<Color32>,
    pub line_color: Option<Color32>,
}

impl Default for TelemetrySparklineOptions {
    fn default() -> Self {
        Self {
            id: Id::new("telemetry_sparkline"),
            width: 96.0,
            height: 18.0,
            reference_y: None,
            reference_color: None,
            line_color: None,
        }
    }
}

/// Retained statistics for a scalar channel's current history window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TelemetrySparklineStats {
    pub min: f64,
    pub max: f64,
    pub p99: f64,
    pub latest: f64,
}

/// Calculate display statistics without changing the retained signal history.
pub fn telemetry_history_stats(history: &ScalarHistory) -> Option<TelemetrySparklineStats> {
    let values = history
        .iter()
        .map(|sample| sample.value)
        .collect::<Vec<_>>();
    telemetry_values_stats(&values)
}

/// Calculate display statistics for an ordered slice of scalar measurements.
pub fn telemetry_values_stats(values: &[f64]) -> Option<TelemetrySparklineStats> {
    let mut finite_values = Vec::with_capacity(values.len());
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut latest = None;
    for value in values.iter().copied().filter(|value| value.is_finite()) {
        min = min.min(value);
        max = max.max(value);
        latest = Some(value);
        finite_values.push(value);
    }
    if finite_values.is_empty() {
        return None;
    }
    finite_values.sort_by(f64::total_cmp);
    let p99 =
        finite_values[((finite_values.len() as f64 * 0.99) as usize).min(finite_values.len() - 1)];
    Some(TelemetrySparklineStats {
        min,
        max,
        p99,
        latest: latest.expect("finite values have a latest sample"),
    })
}

/// Read cached statistics for a retained signal without rebuilding its history.
pub fn cached_telemetry_sparkline_stats(
    ctx: &egui::Context,
    id: Id,
    signal: &SignalRef,
) -> Option<TelemetrySparklineStats> {
    crate::scene_state::scene_data(ctx, |data| {
        data.get_temp::<Arc<CachedSparkline>>(id.with("history"))
            .filter(|cached| cached.signal == *signal)
            .and_then(|cached| cached.stats)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HistoryFingerprint {
    len: usize,
    first_time: u64,
    last_time: u64,
    last_value: u64,
}

fn history_fingerprint(history: &ScalarHistory) -> HistoryFingerprint {
    HistoryFingerprint {
        len: history.len(),
        first_time: history.front().map_or(0, |sample| sample.time.to_bits()),
        last_time: history.back().map_or(0, |sample| sample.time.to_bits()),
        last_value: history.back().map_or(0, |sample| sample.value.to_bits()),
    }
}

#[derive(Clone)]
struct CachedSparkline {
    signal: SignalRef,
    fingerprint: HistoryFingerprint,
    width: u32,
    points: Vec<[f64; 2]>,
    stats: Option<TelemetrySparklineStats>,
}

/// Paint a compact line for one retained scalar telemetry channel.
///
/// The history is copied and decimated only when the channel's retained
/// fingerprint or the pixel width changes. Stable UI frames reuse the cached
/// screen-ready points; the `SignalRegistry` remains the sole sample owner.
pub fn render_telemetry_sparkline(
    ui: &mut Ui,
    registry: Option<&SignalRegistry>,
    signal: &SignalRef,
    theme: &Theme,
    options: TelemetrySparklineOptions,
) -> (Response, Option<TelemetrySparklineStats>) {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(options.width.max(1.0), options.height.max(1.0)),
        Sense::hover(),
    );
    let Some(history) = registry.and_then(|registry| registry.scalar_history(signal)) else {
        return (response, None);
    };
    let fingerprint = history_fingerprint(history);
    let width = rect.width().round().max(1.0) as u32;
    let cache_id = options.id.with("history");
    let cached = crate::scene_state::scene_data(ui.ctx(), |data| {
        data.get_temp::<Arc<CachedSparkline>>(cache_id)
            .filter(|cached| {
                cached.signal == *signal
                    && cached.fingerprint == fingerprint
                    && cached.width == width
            })
    });
    let cached = cached.unwrap_or_else(|| {
        let raw: Vec<[f64; 2]> = history
            .iter()
            .map(|sample| [sample.time, sample.value])
            .collect();
        let points = decimate_min_max(&raw, rect.width(), None).unwrap_or(raw);
        let cached = Arc::new(CachedSparkline {
            signal: signal.clone(),
            fingerprint,
            width,
            points,
            stats: telemetry_history_stats(history),
        });
        crate::scene_state::scene_data(ui.ctx(), |data| data.insert_temp(cache_id, cached.clone()));
        cached
    });

    paint_sparkline(
        ui,
        rect,
        &cached.points,
        cached.stats,
        &signal.path,
        theme,
        options,
        response,
    )
}

/// Render a sparkline from an application-level series retained by its owner.
pub fn render_values_sparkline(
    ui: &mut Ui,
    values: &[f64],
    color_key: &str,
    theme: &Theme,
    options: TelemetrySparklineOptions,
) -> (Response, Option<TelemetrySparklineStats>) {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(options.width.max(1.0), options.height.max(1.0)),
        Sense::hover(),
    );
    let raw = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .enumerate()
        .map(|(index, value)| [index as f64, value])
        .collect::<Vec<_>>();
    let points = decimate_min_max(&raw, rect.width(), None).unwrap_or(raw);
    paint_sparkline(
        ui,
        rect,
        &points,
        telemetry_values_stats(values),
        color_key,
        theme,
        options,
        response,
    )
}

/// Draw `(time, value)` samples in given limits, `[start, end]` and `[low,
/// high]`. A sample that is not finite is a gap in the line.
pub fn render_timed_sparkline(
    ui: &mut Ui,
    points: &[(f64, f64)],
    time: [f64; 2],
    values: [f64; 2],
    theme: &Theme,
    options: TelemetrySparklineOptions,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(options.width.max(1.0), options.height.max(1.0)),
        Sense::hover(),
    );
    let points: Vec<[f64; 2]> = points.iter().map(|&(time, value)| [time, value]).collect();
    let line_color = options.line_color.unwrap_or(theme.tokens.accent);
    paint_line(ui, rect, &points, time, values, line_color, theme, options);
    response
}

fn paint_sparkline(
    ui: &mut Ui,
    rect: egui::Rect,
    points: &[[f64; 2]],
    stats: Option<TelemetrySparklineStats>,
    color_key: &str,
    theme: &Theme,
    options: TelemetrySparklineOptions,
    response: Response,
) -> (Response, Option<TelemetrySparklineStats>) {
    let Some(stats) = stats else {
        return (response, None);
    };
    let mut low = stats.min;
    let mut high = stats.max;
    if let Some(reference) = options.reference_y {
        low = low.min(reference);
        high = high.max(reference);
    }
    let span = (high - low).abs();
    let padding = if span > 0.0 {
        span * 0.08
    } else {
        high.abs().max(1.0) * 0.08
    };
    low -= padding;
    high += padding;
    let x0 = points.first().map_or(0.0, |point| point[0]);
    let x1 = points.last().map_or(1.0, |point| point[0]);
    let line_color = options
        .line_color
        .unwrap_or_else(|| crate::signal::color_for_signal(theme, color_key));
    paint_line(
        ui,
        rect,
        points,
        [x0, x1],
        [low, high],
        line_color,
        theme,
        options,
    );
    (response, Some(stats))
}

#[allow(clippy::too_many_arguments)]
fn paint_line(
    ui: &Ui,
    rect: egui::Rect,
    points: &[[f64; 2]],
    [x0, x1]: [f64; 2],
    [low, high]: [f64; 2],
    line_color: Color32,
    theme: &Theme,
    options: TelemetrySparklineOptions,
) {
    let x_span = x1 - x0;
    let y_span = (high - low).max(f64::EPSILON);
    let painter = ui.painter_at(rect);
    let to_screen = |index: usize, point: [f64; 2]| {
        let x = if x_span > 0.0 {
            (point[0] - x0) / x_span
        } else if points.len() > 1 {
            index as f64 / (points.len() - 1) as f64
        } else {
            0.5
        };
        let y = (point[1] - low) / y_span;
        egui::pos2(
            rect.left() + rect.width() * x as f32,
            rect.bottom() - rect.height() * y as f32,
        )
    };
    let mut previous = None;
    for (index, point) in points.iter().copied().enumerate() {
        if !point[1].is_finite() {
            previous = None;
            continue;
        }
        let current = to_screen(index, point);
        if let Some(previous) = previous {
            painter.line_segment([previous, current], Stroke::new(1.0, line_color));
        } else if points.len() == 1 {
            painter.circle_filled(current, 1.25, line_color);
        }
        previous = Some(current);
    }
    if let Some(reference) = options.reference_y {
        let y = rect.bottom() - rect.height() * ((reference - low) / y_span) as f32;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            options.reference_color.map_or_else(
                || Stroke::new(0.5, theme.tokens.text_subdued.gamma_multiply(0.7)),
                |color| Stroke::new(1.0, color),
            ),
        );
    }
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(0.5, theme.tokens.text_subdued.gamma_multiply(0.55)),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::ScalarSample;

    #[test]
    fn history_stats_are_generic_and_keep_native_values() {
        let mut history = ScalarHistory::new(8);
        for value in [1.0, 2.0, 3.0, 100.0] {
            history.push(ScalarSample { time: value, value });
        }

        let stats = telemetry_history_stats(&history).expect("history statistics");
        assert_eq!(stats.min, 1.0);
        assert_eq!(stats.max, 100.0);
        assert_eq!(stats.latest, 100.0);
        assert_eq!(stats.p99, 100.0);
    }
}
