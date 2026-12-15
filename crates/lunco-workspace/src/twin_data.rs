//! Small JSON documents a Twin's scripts keep on this computer.
//!
//! `SaveTwinData` writes `<twin>/.lunco/data/<name>.json`; `LoadTwinData`
//! answers with a `twin.data` event. A script picks a name, never a path, so it
//! cannot reach outside that folder. `.lunco` is local state: a Twin keeps it
//! out of version control, and nothing here sends it anywhere.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

use crate::WorkspaceResource;

/// Largest document a script may keep.
const MAX_BYTES: usize = 1 << 20;

/// Replace the Twin's local data document `name` with `json`.
#[Command(default, simulation)]
pub struct SaveTwinData {
    /// Letters, digits, `-` and `_`.
    pub name: String,
    pub json: String,
}

/// Ask for the data document `name`; the answer is a `twin.data` event.
#[Command(default, simulation)]
pub struct LoadTwinData {
    pub name: String,
}

fn data_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || name.len() > 64 || !name.chars().all(plain) {
        return Err("A data name is 1 to 64 letters, digits, '-' or '_'".into());
    }
    Ok(root
        .join(".lunco")
        .join("data")
        .join(format!("{name}.json")))
}

fn active_root(workspace: &WorkspaceResource) -> Result<PathBuf, String> {
    workspace
        .active_twin
        .and_then(|id| workspace.twin(id))
        .map(|twin| twin.root.clone())
        .ok_or_else(|| "Twin data needs an open Twin".to_owned())
}

fn save(root: &Path, name: &str, json: &str) -> Result<(), String> {
    let path = data_path(root, name)?;
    if json.len() > MAX_BYTES {
        return Err("Twin data is limited to 1 MiB".into());
    }
    serde_json::from_str::<serde_json::Value>(json).map_err(|e| format!("Not JSON: {e}"))?;
    // Write beside the document and rename, so a crash never leaves half a file.
    let staged = path.with_extension("json.tmp");
    lunco_storage::write_file_sync(&staged, json.as_bytes()).map_err(|e| e.to_string())?;
    std::fs::rename(&staged, &path).map_err(|e| e.to_string())
}

/// The stored document, or `None` when nothing was saved under this name.
fn load(root: &Path, name: &str) -> Result<Option<serde_json::Value>, String> {
    let path = data_path(root, name)?;
    if !path.exists() {
        return Ok(None);
    }
    let text = lunco_storage::read_text_file_sync(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn value(json: serde_json::Value) -> TelemetryValue {
    use serde_json::Value;
    match json {
        // Telemetry has no null; an empty string reads as "nothing" in a script.
        Value::Null => TelemetryValue::String(String::new()),
        Value::Bool(b) => TelemetryValue::Bool(b),
        Value::Number(n) => n
            .as_i64()
            .map(TelemetryValue::I64)
            .unwrap_or_else(|| TelemetryValue::F64(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => TelemetryValue::String(s),
        Value::Array(a) => TelemetryValue::Array(a.into_iter().map(value).collect()),
        Value::Object(o) => {
            TelemetryValue::Map(o.into_iter().map(|(k, v)| (k, value(v))).collect())
        }
    }
}

#[on_command(SaveTwinData)]
fn on_save_twin_data(
    trigger: On<SaveTwinData>,
    workspace: Res<WorkspaceResource>,
) -> Result<Ack, String> {
    let event = trigger.event();
    save(&active_root(&workspace)?, &event.name, &event.json)?;
    Ok(Ack::new(OpId::new()))
}

#[on_command(LoadTwinData)]
fn on_load_twin_data(
    trigger: On<LoadTwinData>,
    workspace: Res<WorkspaceResource>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let name = trigger.event().name.clone();
    let stored = load(&active_root(&workspace)?, &name)?;
    let data = BTreeMap::from([
        ("name".to_owned(), TelemetryValue::String(name)),
        ("found".to_owned(), TelemetryValue::Bool(stored.is_some())),
        (
            "data".to_owned(),
            stored
                .map(value)
                .unwrap_or_else(|| TelemetryValue::Map(BTreeMap::new())),
        ),
    ]);
    commands.trigger(TelemetryEvent {
        name: "twin.data".to_owned(),
        source: 0,
        severity: Severity::Info,
        data: TelemetryValue::Map(data),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_save_twin_data, on_load_twin_data);

pub(crate) fn build(app: &mut App) {
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_document_inside_the_twin_and_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(load(root, "farm-log"), Ok(None));
        save(root, "farm-log", r#"{"entries":[{"kg":4.5}]}"#).unwrap();
        assert_eq!(
            load(root, "farm-log").unwrap().unwrap()["entries"][0]["kg"],
            4.5
        );
        assert!(root.join(".lunco/data/farm-log.json").is_file());
        for name in ["", "../escape", "a/b", ".hidden"] {
            assert!(save(root, name, "{}").is_err(), "{name}");
        }
        assert!(save(root, "farm-log", "not json").is_err());
        assert!(load(root, "farm-log").unwrap().is_some());
    }
}
