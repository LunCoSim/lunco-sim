//! What the interface costs per frame, read from its tracing spans.
//!
//! The workbench marks each egui pass, its shell, its menus and every visible
//! panel with a span, and its frame limiter with another. The HTML layer marks
//! each projection of published values into a surface. [`TimingLayer`] keeps
//! the recent durations of those spans and ignores all others. The query
//! `InterfaceTimings` reports them and `ResetInterfaceTimings` starts a new
//! measurement.
//!
//! `frame` is the time from the end of one frame limiter run to the start of the
//! next: all the work of a frame of this World, HTML and egui interface included,
//! without the limiter's own wait.

use bevy::platform::time::Instant;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bevy::log::tracing::{self, span};
use bevy::log::tracing_subscriber::{Layer, layer::Context, registry::LookupSpan};
use bevy::prelude::*;
use lunco_api::queries::{ApiQueryProvider, ApiQueryResult};
use lunco_api_core::{ApiQuerySchema, ApiValue, api_value};

const PASS: &str = "workbench_ui_pass";
const PANEL: &str = "workbench_panel_render";
const SURFACE: &str = "workbench_surface_apply";
const PACING: &str = "frame_pacing";
/// Durations kept per name.
const SAMPLES: usize = 2048;
/// Slowest egui passes kept with what they drew.
const SLOWEST: usize = 5;

#[derive(Default)]
struct Timings {
    samples: BTreeMap<String, VecDeque<f64>>,
    slowest_passes: Vec<Pass>,
}

struct Pass {
    ms: f64,
    reason: String,
    /// Each span inside the pass with its duration, the longest first.
    parts: Vec<(String, f64)>,
}

static TIMINGS: Mutex<Timings> = Mutex::new(Timings {
    samples: BTreeMap::new(),
    slowest_passes: Vec::new(),
});

fn timings() -> MutexGuard<'static, Timings> {
    TIMINGS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Timings {
    fn record(&mut self, name: &str, ms: f64) {
        if !self.samples.contains_key(name) {
            self.samples.insert(name.to_owned(), VecDeque::new());
        }
        if let Some(samples) = self.samples.get_mut(name) {
            if samples.len() == SAMPLES {
                samples.pop_front();
            }
            samples.push_back(ms);
        }
    }

    fn record_pass(&mut self, mut pass: Pass) {
        let at = self
            .slowest_passes
            .partition_point(|slower| slower.ms >= pass.ms);
        if at < SLOWEST {
            pass.parts.sort_by(|a, b| b.1.total_cmp(&a.1));
            self.slowest_passes.insert(at, pass);
            self.slowest_passes.truncate(SLOWEST);
        }
    }
}

/// The value at `part` of the sorted durations.
fn quantile(sorted: &[f64], part: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * part).round() as usize]
}

/// The tracing layer that fills the timings.
#[derive(Default)]
pub(crate) struct TimingLayer {
    /// When the frame limiter last let a frame start.
    frame_start: Mutex<Option<Instant>>,
}

/// Kept with each measured span while it is open.
struct Measured {
    /// The panel, surface or reason the span names.
    detail: String,
    entered: Option<Instant>,
    total: Duration,
    parts: Vec<(String, f64)>,
}

struct Detail(String);

impl tracing::field::Visit for Detail {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if matches!(field.name(), "panel" | "surface" | "reason") {
            self.0 = value.to_owned();
        } else if field.name() == "cause" && value != "values" {
            self.0 = format!("{} ({value})", self.0);
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if matches!(field.name(), "panel" | "surface" | "reason") {
            self.0 = format!("{value:?}");
        }
    }
}

impl<S> Layer<S> for TimingLayer
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &span::Attributes<'_>, id: &span::Id, ctx: Context<'_, S>) {
        let name = attrs.metadata().name();
        if name != PACING && !name.starts_with("workbench_") {
            return;
        }
        let Some(span) = ctx.span(id) else { return };
        let mut detail = Detail(String::new());
        attrs.record(&mut detail);
        span.extensions_mut().insert(Measured {
            detail: detail.0,
            entered: None,
            total: Duration::ZERO,
            parts: Vec::new(),
        });
    }

    fn on_enter(&self, id: &span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let now = Instant::now();
        if span.name() == PACING {
            let start = *self
                .frame_start
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(start) = start {
                timings().record("frame", (now - start).as_secs_f64() * 1e3);
            }
            return;
        }
        if let Some(measured) = span.extensions_mut().get_mut::<Measured>() {
            measured.entered = Some(now);
        }
    }

    fn on_exit(&self, id: &span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        if span.name() == PACING {
            *self
                .frame_start
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
            return;
        }
        if let Some(measured) = span.extensions_mut().get_mut::<Measured>()
            && let Some(entered) = measured.entered.take()
        {
            measured.total += entered.elapsed();
        }
    }

    fn on_close(&self, id: span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        if span.name() == PACING {
            return;
        }
        let Some(measured) = span.extensions_mut().remove::<Measured>() else {
            return;
        };
        let ms = measured.total.as_secs_f64() * 1e3;
        if span.name() == PASS {
            let mut timings = timings();
            timings.record("pass", ms);
            timings.record_pass(Pass {
                ms,
                reason: measured.detail,
                parts: measured.parts,
            });
            return;
        }
        let part = span.name().trim_start_matches("workbench_");
        let label = if span.name() == PANEL {
            format!("panel {}", measured.detail)
        } else if span.name() == SURFACE {
            format!("surface {}", measured.detail)
        } else {
            part.trim_end_matches("_render").replace('_', " ")
        };
        timings().record(&label, ms);
        if let Some(pass) = span.scope().skip(1).find(|parent| parent.name() == PASS)
            && let Some(pass) = pass.extensions_mut().get_mut::<Measured>()
        {
            pass.parts.push((label, ms));
        }
    }
}

struct InterfaceTimingsProvider;

impl ApiQueryProvider for InterfaceTimingsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "InterfaceTimings"
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some("Read what the interface cost since `ResetInterfaceTimings`: `frame` (all work of a window frame, without the frame limiter's wait), `pass` (one egui pass), `shell`, `custom menus`, and `panel <id>` for each egui dock panel body, which includes the empty body around an HTML panel, and `surface <id>` for each projection of newly published values into an HTML surface, whose `count` is how often its values changed; `surface <id> (<cause>)` is a projection that something else asked for: `visibility`, `placement`, `dock layout`, `gates`, `window layouts`, `workspace` or `theme`. HTML layout and drawing are part of `frame` only.".to_owned()),
            parameters: Some(Vec::new()),
            exactly_one_of: Vec::new(),
            response: Some("{ timings: [{ name: string, count: u64, mean_ms: f64, median_ms: f64, p95_ms: f64, max_ms: f64 }], slowest_passes: [{ ms: f64, reason: string, parts: [{ name: string, ms: f64 }] }] }. The last 2048 durations of each name count.".to_owned()),
        }
    }

    fn execute(&self, _world: &World, _params: &ApiValue) -> ApiQueryResult {
        let timings = timings();
        let rows = timings
            .samples
            .iter()
            .map(|(name, samples)| {
                let mut sorted: Vec<f64> = samples.iter().copied().collect();
                sorted.sort_by(f64::total_cmp);
                api_value!({
                    "name": name,
                    "count": sorted.len(),
                    "mean_ms": sorted.iter().sum::<f64>() / sorted.len() as f64,
                    "median_ms": quantile(&sorted, 0.5),
                    "p95_ms": quantile(&sorted, 0.95),
                    "max_ms": quantile(&sorted, 1.0),
                })
            })
            .collect::<Vec<_>>();
        let slowest = timings
            .slowest_passes
            .iter()
            .map(|pass| {
                let parts = pass
                    .parts
                    .iter()
                    .map(|(name, ms)| api_value!({ "name": name, "ms": *ms }))
                    .collect::<Vec<_>>();
                api_value!({ "ms": pass.ms, "reason": pass.reason.as_str(), "parts": parts })
            })
            .collect::<Vec<_>>();
        Ok(Some(
            api_value!({ "timings": rows, "slowest_passes": slowest }),
        ))
    }
}

/// Start a new measurement for the query `InterfaceTimings`.
#[lunco_core::Command(default, window)]
pub struct ResetInterfaceTimings {}

#[lunco_core::on_command(ResetInterfaceTimings)]
fn on_reset_interface_timings(_trigger: On<ResetInterfaceTimings>) {
    let mut timings = timings();
    timings.samples.clear();
    timings.slowest_passes.clear();
}

lunco_core::register_commands!(on_reset_interface_timings);

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.world_mut()
        .resource_mut::<lunco_api::ApiQueryRegistry>()
        .register(InterfaceTimingsProvider);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slowest_passes_are_kept_in_order() {
        let mut timings = Timings::default();
        for ms in [3.0, 9.0, 1.0, 7.0, 2.0, 8.0, 4.0] {
            timings.record_pass(Pass {
                ms,
                reason: String::new(),
                parts: vec![("a".into(), 1.0), ("b".into(), 2.0)],
            });
        }
        let kept: Vec<f64> = timings.slowest_passes.iter().map(|pass| pass.ms).collect();
        assert_eq!(kept, [9.0, 8.0, 7.0, 4.0, 3.0]);
        assert_eq!(timings.slowest_passes[0].parts[0].0, "b");
    }

    #[test]
    fn samples_are_bounded_and_summarised() {
        let mut timings = Timings::default();
        for ms in 0..SAMPLES + 10 {
            timings.record("frame", ms as f64);
        }
        assert_eq!(timings.samples["frame"].len(), SAMPLES);
        assert_eq!(timings.samples["frame"][0], 10.0);
        assert_eq!(quantile(&[1.0, 2.0, 3.0, 4.0, 5.0], 0.5), 3.0);
    }
}
