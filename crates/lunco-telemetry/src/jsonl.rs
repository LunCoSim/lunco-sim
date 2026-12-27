//! Opt-in lossless JSONL recording of black-box telemetry events.
//!
//! The console logger owned by `lunco-telemetry-core` summarizes each event
//! into one bounded line. This recorder is the opposite trade: when enabled
//! (`"blackbox": {"jsonl": true}` in `settings.json`), every event's full typed
//! payload is written as one compact JSON object per line to
//! `logs/blackbox-<session>.jsonl` under the user config directory, through
//! `lunco-storage`.
//!
//! It is deliberately independent of the console path: silencing the console
//! (`RUST_LOG=info,blackbox=warn`) never changes the file, and the file never
//! applies the console's repeat suppression or truncation. Continuous
//! `SampledParameter` traffic is not recorded - it stays on the bus and the
//! API subscription - because it would swamp the file with per-frame samples.
//!
//! Non-finite floats are not representable in JSON: like the API wire, they
//! serialize as `null`.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use bevy::{log::warn, prelude::*, tasks::IoTaskPool};
use lunco_settings::{AppSettingsExt, SettingsSection, user_config_dir};
use lunco_storage::{FileStorage, Storage, StorageHandle};
use serde::{Deserialize, Serialize};

use lunco_telemetry_core::{EventOrdering, Severity, StampedTelemetryEvent, TelemetryEvent};

/// Buffered bytes that trigger a background flush.
const FLUSH_AT_BYTES: usize = 1 << 20;

/// Persisted debug switch. Stored under the `"blackbox"` key of
/// `settings.json`.
#[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct BlackboxSettings {
    /// Record full-fidelity events to `logs/blackbox-<session>.jsonl`.
    ///
    /// Off by default: this is a debug/forensics aid, not the normal telemetry
    /// path. The console summary and API subscriptions are unaffected either
    /// way.
    pub jsonl: bool,
    /// Stop recording once the file reaches this many bytes, so a forgotten
    /// switch cannot fill the disk. The file is kept; only new events stop.
    pub jsonl_max_bytes: u64,
}

impl Default for BlackboxSettings {
    fn default() -> Self {
        Self {
            jsonl: false,
            jsonl_max_bytes: 64 * 1024 * 1024,
        }
    }
}

impl SettingsSection for BlackboxSettings {
    const KEY: &'static str = "blackbox";

    fn validate_section(&self) -> Result<(), String> {
        if self.jsonl_max_bytes == 0 {
            return Err("jsonl_max_bytes must be greater than zero".to_owned());
        }
        Ok(())
    }
}

/// Installs the JSONL recorder and its persisted switch.
pub struct BlackboxJsonlPlugin;

impl Plugin for BlackboxJsonlPlugin {
    fn build(&self, app: &mut App) {
        app.register_settings_section::<BlackboxSettings>()
            .init_resource::<BlackboxJsonlRecorder>()
            .add_observer(record_telemetry_event)
            .add_systems(
                Last,
                (
                    sync_blackbox_recorder.run_if(resource_changed::<BlackboxSettings>),
                    flush_blackbox_jsonl,
                    flush_blackbox_on_exit,
                )
                    .chain(),
            );
    }
}

/// The recorder's current file, if recording is on.
#[derive(Resource, Default)]
struct BlackboxJsonlRecorder {
    file: Option<Arc<JsonlFile>>,
}

/// One session's append-only JSONL file.
///
/// The ECS side only appends lines to `JsonlState::pending`; the I/O side
/// rewrites the file with the appended content on the [`IoTaskPool`] because
/// `Storage` has no append operation. At most one write runs at a time: a flush
/// requested while one is in flight is skipped and its bytes go out with the
/// next one.
struct JsonlFile {
    handle: StorageHandle,
    state: Mutex<JsonlState>,
    writing: AtomicBool,
}

#[derive(Default)]
struct JsonlState {
    pending: String,
    written: u64,
    stopped: bool,
}

fn lock(state: &Mutex<JsonlState>) -> std::sync::MutexGuard<'_, JsonlState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl JsonlFile {
    /// The session's file under `logs/`, continuing an existing file rather
    /// than truncating it.
    fn start() -> Self {
        let directory = user_config_dir().join("logs");
        let session = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        Self::at(StorageHandle::File(
            directory.join(format!("blackbox-{session}.jsonl")),
        ))
    }

    fn at(handle: StorageHandle) -> Self {
        if let StorageHandle::File(path) = &handle
            && let Some(parent) = path.parent()
            && let Err(error) =
                FileStorage::new().ensure_directory_sync(&StorageHandle::File(parent.to_path_buf()))
        {
            warn!(
                "blackbox jsonl: cannot create {}: {error}",
                parent.display()
            );
        }
        let written = FileStorage::new()
            .read_sync(&handle)
            .map(|bytes| bytes.len() as u64)
            .unwrap_or(0);
        Self {
            handle,
            state: Mutex::new(JsonlState {
                pending: String::new(),
                written,
                stopped: false,
            }),
            writing: AtomicBool::new(false),
        }
    }

    /// Adds one line unless it would pass the byte cap; then recording stops.
    fn push_line(&self, line: &str, max_bytes: u64) {
        let mut state = lock(&self.state);
        if state.stopped {
            return;
        }
        let projected = state.written + state.pending.len() as u64 + line.len() as u64 + 1;
        if projected > max_bytes {
            state.stopped = true;
            warn!(
                "blackbox jsonl: {} reached its {max_bytes}-byte cap; recording stopped",
                self.path_label()
            );
            return;
        }
        state.pending.push_str(line);
        state.pending.push('\n');
    }

    fn flush_if_due(self: &Arc<Self>) {
        let due = {
            let state = lock(&self.state);
            !state.stopped && state.pending.len() >= FLUSH_AT_BYTES
        };
        if due {
            self.spawn_flush();
        }
    }

    /// Writes every pending line now; the caller accepts the wait (app exit,
    /// tests, or a setting turned off).
    fn flush_all_blocking(&self) {
        while self
            .writing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.write_pending();
    }

    fn spawn_flush(self: &Arc<Self>) {
        if self
            .writing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Some(pool) = IoTaskPool::try_get() else {
            self.write_pending();
            return;
        };
        let file = Arc::clone(self);
        pool.spawn(async move {
            file.write_pending();
        })
        .detach();
    }

    /// Appends the pending bytes to the file. Runs on whichever thread holds
    /// the `writing` flag.
    fn write_pending(&self) {
        let storage = FileStorage::new();
        let mut state = lock(&self.state);
        if state.pending.is_empty() {
            self.writing.store(false, Ordering::Release);
            return;
        }
        let mut content = storage.read_sync(&self.handle).unwrap_or_default();
        if content.len() as u64 != state.written {
            warn!(
                "blackbox jsonl: {} changed on disk; appending to what is there",
                self.path_label()
            );
        }
        content.extend_from_slice(state.pending.as_bytes());
        match storage.write_sync(&self.handle, &content) {
            Ok(()) => {
                state.written = content.len() as u64;
                state.pending.clear();
            }
            Err(error) => {
                warn!(
                    "blackbox jsonl: keeping {} buffered bytes after a failed write: {error}",
                    state.pending.len()
                );
            }
        }
        self.writing.store(false, Ordering::Release);
    }

    fn path_label(&self) -> String {
        match &self.handle {
            StorageHandle::File(path) => path.display().to_string(),
            handle => format!("{handle:?}"),
        }
    }
}

fn sync_blackbox_recorder(
    settings: Res<BlackboxSettings>,
    mut recorder: ResMut<BlackboxJsonlRecorder>,
) {
    if settings.jsonl {
        if recorder.file.is_none() {
            recorder.file = Some(Arc::new(JsonlFile::start()));
        }
    } else if let Some(file) = recorder.file.take() {
        file.flush_all_blocking();
    }
}

fn flush_blackbox_jsonl(recorder: Res<BlackboxJsonlRecorder>) {
    if let Some(file) = &recorder.file {
        file.flush_if_due();
    }
}

fn flush_blackbox_on_exit(
    recorder: Res<BlackboxJsonlRecorder>,
    mut exit: MessageReader<bevy::app::AppExit>,
) {
    if exit.read().next().is_none() {
        return;
    }
    if let Some(file) = &recorder.file {
        file.flush_all_blocking();
    }
}

fn record_telemetry_event(
    trigger: On<StampedTelemetryEvent>,
    settings: Res<BlackboxSettings>,
    mut recorder: ResMut<BlackboxJsonlRecorder>,
) {
    if !settings.jsonl {
        return;
    }
    let file = recorder
        .file
        .get_or_insert_with(|| Arc::new(JsonlFile::start()));
    let event = trigger.event();
    let line = event_json(event, event.ordering()).to_string();
    file.push_line(&line, settings.jsonl_max_bytes);
}

/// One event as a JSON object; the test compares these fields directly.
fn event_json(event: &TelemetryEvent, ordering: EventOrdering) -> serde_json::Value {
    serde_json::json!({
        "type": "event",
        "name": &event.name,
        "severity": severity_name(event.severity),
        "source": event.source,
        "ordering": match ordering {
            EventOrdering::Simulation => "simulation",
            EventOrdering::Causal => "causal",
        },
        "timestamp": event.timestamp,
        "sim_secs": event.sim_secs,
        "sim_tick": event.sim_tick,
        "data": &event.data,
    })
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Debug => "debug",
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error => "error",
        Severity::Critical => "critical",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_telemetry_core::TelemetryValue;
    use std::collections::BTreeMap;

    #[test]
    fn settings_are_off_by_default_and_forward_compatible() {
        assert!(!BlackboxSettings::default().jsonl);
        assert_eq!(
            serde_json::from_value::<BlackboxSettings>(serde_json::json!({})).unwrap(),
            BlackboxSettings::default()
        );
        assert!(
            serde_json::from_value::<BlackboxSettings>(serde_json::json!({"jsonl": "yes"}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<BlackboxSettings>(serde_json::json!({"unknown": true}))
                .is_err()
        );
    }

    #[test]
    fn event_lines_are_lossless_json() {
        let status: BTreeMap<String, TelemetryValue> = (0..250)
            .map(|index| {
                (
                    format!("class{index:03}"),
                    TelemetryValue::String(
                        if index % 2 == 0 { "running" } else { "none" }.to_owned(),
                    ),
                )
            })
            .collect();
        let data = TelemetryValue::Map(BTreeMap::from([
            ("status".to_owned(), TelemetryValue::Map(status)),
            (
                "levels".to_owned(),
                TelemetryValue::Array(vec![TelemetryValue::I64(0); 24]),
            ),
        ]));
        let event = TelemetryEvent {
            name: "site.status".to_owned(),
            source: 42,
            severity: Severity::Warning,
            data: data.clone(),
            timestamp: 2_461_344.5,
            sim_secs: 12.25,
            sim_tick: 735,
        };
        let line = event_json(&event, EventOrdering::Simulation).to_string();
        assert!(!line.contains('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["name"], "site.status");
        assert_eq!(parsed["severity"], "warning");
        assert_eq!(parsed["source"], 42);
        assert_eq!(parsed["ordering"], "simulation");
        assert_eq!(parsed["sim_tick"], 735);
        assert_eq!(parsed["data"], serde_json::to_value(&data).unwrap());
    }

    #[test]
    fn recorder_appends_through_storage_and_stops_at_the_cap() {
        let directory = tempfile::tempdir().unwrap();
        let handle = StorageHandle::File(directory.path().join("blackbox-test.jsonl"));
        let file = JsonlFile::at(handle.clone());
        let cap = 1 << 20;
        file.push_line("{\"n\":1}", cap);
        file.push_line("{\"n\":2}", cap);
        file.flush_all_blocking();
        let stored = FileStorage::new().read_sync(&handle).unwrap();
        assert_eq!(String::from_utf8(stored).unwrap(), "{\"n\":1}\n{\"n\":2}\n");

        file.push_line("{\"n\":3}", 10);
        file.flush_all_blocking();
        let stored = FileStorage::new().read_sync(&handle).unwrap();
        assert_eq!(String::from_utf8(stored).unwrap(), "{\"n\":1}\n{\"n\":2}\n");

        let continued = JsonlFile::at(handle.clone());
        continued.push_line("{\"n\":4}", cap);
        continued.flush_all_blocking();
        let stored = FileStorage::new().read_sync(&handle).unwrap();
        assert_eq!(
            String::from_utf8(stored).unwrap(),
            "{\"n\":1}\n{\"n\":2}\n{\"n\":4}\n"
        );
    }
}
