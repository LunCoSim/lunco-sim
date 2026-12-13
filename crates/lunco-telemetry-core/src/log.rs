//! Console presentation of black-box telemetry events.
//!
//! Every event stays on the typed bus with its full payload; scenarios and API
//! telemetry subscriptions receive it unchanged. The console gets one bounded,
//! human-readable line per event under the `blackbox` log target, so
//! `RUST_LOG=info,blackbox=warn` silences it and `blackbox=debug` also shows
//! mechanical events. An event whose emitter and payload repeat unchanged is
//! counted rather than printed again.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};

use crate::telemetry::{SampledParameter, TelemetryValue};

/// Log target of every black-box console line.
const BLACKBOX_LOG_TARGET: &str = "blackbox";

/// Longest payload summary printed on the console, in characters.
const MAX_DATA_CHARS: usize = 120;
/// Collection members shown before the remainder is counted.
const MAX_ITEMS: usize = 6;
/// A string map with more entries than this is shown as a value histogram.
const HISTOGRAM_MIN_ENTRIES: usize = 8;

/// Plugin that registers logging observers.
pub struct LunCoLogPlugin;

impl Plugin for LunCoLogPlugin {
    fn build(&self, app: &mut App) {
        app.init_scene_resource::<BlackboxConsoleRepeats>();
        app.add_observer(log_telemetry_events);
        app.add_observer(log_sampled_parameter);
    }
}

/// Last console-printed payload for each `(event name, emitter)` and the
/// number of identical repeats hidden since. Scene-scoped: a new scene starts
/// with every event visible.
#[derive(Resource, Default)]
struct BlackboxConsoleRepeats {
    last: HashMap<(String, u64), LastPrinted>,
}

struct LastPrinted {
    data: TelemetryValue,
    hidden: u64,
}

impl SceneResource for BlackboxConsoleRepeats {
    fn clear_scene(&mut self) {
        let mut hidden: Vec<_> = self
            .last
            .drain()
            .filter(|(_, last)| last.hidden > 0)
            .map(|((name, _), last)| (name, last.hidden))
            .collect();
        hidden.sort();
        for (name, count) in hidden {
            info!(
                target: BLACKBOX_LOG_TARGET,
                "[BLACKBOX] EVENT: name={name}, hidden {count} unchanged repeat(s) before scene teardown"
            );
        }
    }
}

impl BlackboxConsoleRepeats {
    /// Returns `None` when the event repeats the last printed payload of the
    /// same emitter, else the number of repeats hidden before this change.
    fn admit(&mut self, name: &str, source: u64, data: &TelemetryValue) -> Option<u64> {
        let key = (name.to_owned(), source);
        match self.last.get_mut(&key) {
            Some(last) if last.data == *data => {
                last.hidden += 1;
                None
            }
            Some(last) => {
                let hidden = last.hidden;
                last.data = data.clone();
                last.hidden = 0;
                Some(hidden)
            }
            None => {
                self.last.insert(
                    key,
                    LastPrinted {
                        data: data.clone(),
                        hidden: 0,
                    },
                );
                Some(0)
            }
        }
    }
}

fn log_telemetry_events(
    trigger: On<crate::StampedTelemetryEvent>,
    mut repeats: ResMut<BlackboxConsoleRepeats>,
) {
    let evt = trigger.event();
    // `cmd:*` and `key:*` are mechanical: every command the API/UI runs and every
    // key the player taps is republished so scenarios can `wait_for` them, which
    // makes them continuous. `link.*` AOS/LOS chatter and the raw `scene.pointer`
    // observation (followed by its semantic `scene.activate`) are likewise
    // routine. They stay on the bus and appear with `blackbox=debug`.
    let mechanical = evt.name.starts_with("cmd:")
        || evt.name.starts_with("key:")
        || evt.name.starts_with("link.")
        || evt.name == "scene.pointer";
    let enabled = if mechanical {
        bevy::log::tracing::enabled!(target: BLACKBOX_LOG_TARGET, bevy::log::Level::DEBUG)
    } else {
        bevy::log::tracing::enabled!(target: BLACKBOX_LOG_TARGET, bevy::log::Level::INFO)
    };
    if !enabled {
        return;
    }
    let Some(hidden) = repeats.admit(&evt.name, evt.source, &evt.data) else {
        return;
    };
    let mut line = format!(
        "[BLACKBOX] EVENT: name={}, severity={:?}, data={}",
        evt.name,
        evt.severity,
        summarize(&evt.data)
    );
    if hidden > 0 {
        let _ = write!(line, ", hidden_repeats={hidden}");
    }
    let _ = write!(
        line,
        ", sim_secs={:.6}, sim_tick={}",
        evt.sim_secs, evt.sim_tick
    );
    if mechanical {
        debug!(target: BLACKBOX_LOG_TARGET, "{line}");
    } else {
        info!(target: BLACKBOX_LOG_TARGET, "{line}");
    }
}

fn log_sampled_parameter(trigger: On<SampledParameter>) {
    let param = trigger.event();
    if !param.changed {
        return;
    }
    // Samples are continuous telemetry (`engine.fps` every frame), so they are a
    // debug aid only; their record belongs in telemetry channels and recordings.
    debug!(
        target: BLACKBOX_LOG_TARGET,
        "[BLACKBOX] SAMPLE: name={}, value={}, unit={}, sim_secs={:.6}, sim_tick={}",
        param.name,
        summarize(&param.value),
        param.unit,
        param.sim_secs,
        param.sim_tick
    );
}

/// One-line console summary of a payload, at most [`MAX_DATA_CHARS`]
/// characters plus an explicit truncation marker.
fn summarize(value: &TelemetryValue) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    let total = out.chars().count();
    if total <= MAX_DATA_CHARS {
        return out;
    }
    let mut cut: String = out.chars().take(MAX_DATA_CHARS).collect();
    let _ = write!(cut, "…(+{} chars)", total - MAX_DATA_CHARS);
    cut
}

fn write_value(out: &mut String, value: &TelemetryValue) {
    match value {
        TelemetryValue::F64(v) => {
            let _ = write!(out, "{v}");
        }
        TelemetryValue::I64(v) => {
            let _ = write!(out, "{v}");
        }
        TelemetryValue::U64(v) => {
            let _ = write!(out, "{v}");
        }
        TelemetryValue::Bool(v) => {
            let _ = write!(out, "{v}");
        }
        TelemetryValue::String(v) => {
            let _ = write!(out, "{v:?}");
        }
        TelemetryValue::Array(items) => write_array(out, items),
        TelemetryValue::Map(map) => write_map(out, map),
    }
}

fn write_array(out: &mut String, items: &[TelemetryValue]) {
    if items.len() > 1 && items.iter().all(|item| item == &items[0]) {
        let _ = write!(out, "[{}× ", items.len());
        write_value(out, &items[0]);
        out.push(']');
        return;
    }
    out.push('[');
    for (index, item) in items.iter().take(MAX_ITEMS).enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        write_value(out, item);
    }
    if items.len() > MAX_ITEMS {
        let _ = write!(out, ", …(+{} more)", items.len() - MAX_ITEMS);
    }
    out.push(']');
}

fn write_map(out: &mut String, map: &BTreeMap<String, TelemetryValue>) {
    let strings: Option<Vec<&str>> = map
        .values()
        .map(|value| match value {
            TelemetryValue::String(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if let Some(strings) = strings.filter(|_| map.len() > HISTOGRAM_MIN_ENTRIES) {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for text in strings {
            *counts.entry(text).or_default() += 1;
        }
        let mut counts: Vec<_> = counts.into_iter().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let _ = write!(out, "{{{} keys:", map.len());
        for (text, count) in counts.iter().take(MAX_ITEMS) {
            let _ = write!(out, " {text}={count}");
        }
        if counts.len() > MAX_ITEMS {
            let _ = write!(out, " …(+{} values)", counts.len() - MAX_ITEMS);
        }
        out.push('}');
        return;
    }
    out.push('{');
    for (index, (key, value)) in map.iter().take(MAX_ITEMS).enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{key}: ");
        write_value(out, value);
    }
    if map.len() > MAX_ITEMS {
        let _ = write!(out, ", …(+{} more)", map.len() - MAX_ITEMS);
    }
    out.push('}');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> TelemetryValue {
        TelemetryValue::String(value.into())
    }

    #[test]
    fn uniform_arrays_and_string_maps_are_counted() {
        let fill = TelemetryValue::Map(BTreeMap::from([(
            "levels".to_owned(),
            TelemetryValue::Array(vec![TelemetryValue::I64(0); 24]),
        )]));
        assert_eq!(summarize(&fill), "{levels: [24× 0]}");

        let status = TelemetryValue::Map(
            (0..250)
                .map(|index| {
                    let state = match index % 5 {
                        0 | 1 => "running",
                        2 | 3 => "waiting",
                        _ => "none",
                    };
                    (format!("class{index:03}"), text(state))
                })
                .collect(),
        );
        assert_eq!(
            summarize(&status),
            "{250 keys: running=100 waiting=100 none=50}"
        );
    }

    #[test]
    fn long_payloads_are_bounded_with_a_marker() {
        let long = TelemetryValue::Array((0..40).map(|i| text(&"x".repeat(i))).collect());
        let summary = summarize(&long);
        assert!(summary.chars().count() <= MAX_DATA_CHARS + 20, "{summary}");
        assert!(summary.contains("…(+"), "{summary}");
    }

    #[test]
    fn unchanged_repeats_are_hidden_and_counted_per_emitter() {
        let mut repeats = BlackboxConsoleRepeats::default();
        let zero = TelemetryValue::I64(0);
        let one = TelemetryValue::I64(1);
        assert_eq!(repeats.admit("upper.fill", 7, &zero), Some(0));
        assert_eq!(repeats.admit("upper.fill", 7, &zero), None);
        assert_eq!(repeats.admit("upper.fill", 7, &zero), None);
        assert_eq!(repeats.admit("upper.fill", 8, &zero), Some(0));
        assert_eq!(repeats.admit("upper.fill", 7, &one), Some(2));
        repeats.clear_scene();
        assert_eq!(repeats.admit("upper.fill", 7, &one), Some(0));
    }
}
