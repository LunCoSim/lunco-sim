//! Console presentation of black-box telemetry events.
//!
//! Every event stays on the typed bus with its full payload; scenarios and API
//! telemetry subscriptions receive it unchanged. The console gets one bounded,
//! human-readable line per event under the log target `blackbox::<event name>`,
//! so `RUST_LOG=info,blackbox=warn` silences all events, `blackbox=debug` also
//! shows mechanical ones and `blackbox::site.status=warn` hides one. An event whose emitter and payload repeat unchanged is
//! counted rather than printed again.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};

use crate::telemetry::{SampledParameter, TelemetryEvent, TelemetryValue};

/// Log target of the console lines that name no single event, and the prefix
/// of the others.
const BLACKBOX_LOG_TARGET: &str = "blackbox";

/// Longest event line the logger prints, in characters, without the console's
/// own time, level and target and without the truncation marker.
const MAX_LINE_CHARS: usize = 200;
/// Payload characters printed however long the rest of the line is.
const MIN_DATA_CHARS: usize = 40;
/// Longest printed value of a continuous sample, in characters.
const MAX_SAMPLE_CHARS: usize = 120;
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
    // routine, and so is `command_settled`, raised for every routed command; a
    // refused one also raises `routed-command-failed`. They stay on the bus and
    // appear with `blackbox=debug`.
    let mechanical = evt.name.starts_with("cmd:")
        || evt.name.starts_with("key:")
        || evt.name.starts_with("link.")
        || evt.name == "scene.pointer"
        || evt.name == "command_settled";
    let level = if mechanical {
        log::Level::Debug
    } else {
        log::Level::Info
    };
    // `tracing` fixes a target when the code is compiled. The `log` facade,
    // which the log plugin forwards, filters on a target made here. Its macros
    // drop debug lines from a release build, so this calls the logger itself.
    let target = format!("{BLACKBOX_LOG_TARGET}::{}", evt.name);
    let metadata = log::Metadata::builder()
        .level(level)
        .target(&target)
        .build();
    if !log::logger().enabled(&metadata) {
        return;
    }
    let Some(hidden) = repeats.admit(&evt.name, evt.source, &evt.data) else {
        return;
    };
    let line = event_line(evt, hidden);
    log::logger().log(
        &log::Record::builder()
            .metadata(metadata)
            .args(format_args!("{line}"))
            .build(),
    );
}

/// The console line of an event. The payload summary takes what the other
/// fields leave of [`MAX_LINE_CHARS`].
fn event_line(evt: &TelemetryEvent, hidden: u64) -> String {
    let head = format!(
        "[BLACKBOX] EVENT: name={}, severity={:?}, data=",
        evt.name, evt.severity
    );
    let mut tail = String::new();
    if hidden > 0 {
        let _ = write!(tail, ", hidden_repeats={hidden}");
    }
    let _ = write!(
        tail,
        ", sim_secs={:.6}, sim_tick={}",
        evt.sim_secs, evt.sim_tick
    );
    let room = MAX_LINE_CHARS.saturating_sub(head.chars().count() + tail.chars().count());
    format!(
        "{head}{}{tail}",
        summarize(&evt.data, room.max(MIN_DATA_CHARS))
    )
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
        summarize(&param.value, MAX_SAMPLE_CHARS),
        param.unit,
        param.sim_secs,
        param.sim_tick
    );
}

/// One-line console summary of a payload, at most `limit` characters plus an
/// explicit truncation marker.
fn summarize(value: &TelemetryValue, limit: usize) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    let total = out.chars().count();
    if total <= limit {
        return out;
    }
    let mut cut: String = out.chars().take(limit).collect();
    let _ = write!(cut, "…(+{} chars)", total - limit);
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
        assert_eq!(summarize(&fill, 120), "{levels: [24× 0]}");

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
            summarize(&status, 120),
            "{250 keys: running=100 waiting=100 none=50}"
        );
    }

    #[test]
    fn long_payloads_are_bounded_with_a_marker() {
        let long = TelemetryValue::Array((0..40).map(|i| text(&"x".repeat(40 + i))).collect());
        let line = event_line(
            &TelemetryEvent {
                name: "griffin_compact_egress_held".into(),
                source: 0,
                severity: crate::Severity::Info,
                data: long,
                timestamp: 0.0,
                sim_secs: 22.233333,
                sim_tick: 1334,
            },
            12,
        );
        let marker = line.find("…(+").expect("a truncation marker");
        let end = marker + line[marker..].find(')').unwrap() + 1;
        let printed = line.chars().count() - line[marker..end].chars().count();
        assert_eq!(printed, MAX_LINE_CHARS, "{line}");
        assert!(line.ends_with(", hidden_repeats=12, sim_secs=22.233333, sim_tick=1334"));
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
