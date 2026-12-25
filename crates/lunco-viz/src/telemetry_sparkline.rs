//! A sparkline of a series of values, for the egui status bar.
//!
//! The caller owns the series and passes it each frame; nothing is kept here.

use egui::{Color32, Response, Sense, Stroke, Ui, Vec2};
use lunco_theme::Theme;

use crate::plot_fmt::decimate_min_max;

/// Optional reference line and sizing policy for a sparkline.
#[derive(Clone, Copy, Debug)]
pub struct TelemetrySparklineOptions {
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
            width: 96.0,
            height: 18.0,
            reference_y: None,
            reference_color: None,
            line_color: None,
        }
    }
}

/// Statistics of the values a sparkline shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TelemetrySparklineStats {
    pub min: f64,
    pub max: f64,
    pub p99: f64,
    pub latest: f64,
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
