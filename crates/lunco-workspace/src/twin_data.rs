//! Small JSON documents a Twin's scripts keep on this computer.
//!
//! `SaveTwinData` writes into the SQLite file `<twin>/.lunco/data.sqlite`, in the
//! browser into its own storage; `LoadTwinData` answers with a `twin.data` event.
//! A script picks a name, never a path, so it cannot reach outside that file.
//! `.lunco` is local state: a Twin keeps it out of version control, and nothing
//! here sends it anywhere.
//!
//! An event has no form for `()` (JSON `null`), so a document that holds one is
//! refused when it is saved, with the name of the key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

use crate::WorkspaceResource;

/// Largest document a script may keep.
const MAX_BYTES: usize = 1 << 20;

/// Replace the Twin's local data document `name` with `json`. Refused when a
/// value in it is `null`, which a script writes for `()`.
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

fn check_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || name.len() > 64 || !name.chars().all(plain) {
        return Err("A data name is 1 to 64 letters, digits, '-' or '_'".into());
    }
    Ok(())
}

fn active_root(workspace: &WorkspaceResource) -> Result<PathBuf, String> {
    workspace
        .active_twin
        .and_then(|id| workspace.twin(id))
        .map(|twin| twin.root.clone())
        .ok_or_else(|| "Twin data needs an open Twin".to_owned())
}

fn save(root: &Path, name: &str, json: &str) -> Result<(), String> {
    check_name(name)?;
    if json.len() > MAX_BYTES {
        return Err("Twin data is limited to 1 MiB".into());
    }
    let document = serde_json::from_str(json).map_err(|e| format!("Not JSON: {e}"))?;
    if let Some(key) = null_key("", &document) {
        return Err(format!(
            "Twin data `{name}`: {key} is () and would not come back as (); leave it out or save a value"
        ));
    }
    store::write(root, name, json)
}

/// Where the first `null` of `value` stands, such as `yard.slots[2]`.
fn null_key(path: &str, value: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    match value {
        Value::Null if path.is_empty() => Some("the whole document".to_owned()),
        Value::Null => Some(format!("`{path}`")),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(index, item)| null_key(&format!("{path}[{index}]"), item)),
        Value::Object(members) => members.iter().find_map(|(key, member)| {
            let inner = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            null_key(&inner, member)
        }),
        _ => None,
    }
}

/// The stored document, or `None` when nothing was saved under this name.
fn load(root: &Path, name: &str) -> Result<Option<serde_json::Value>, String> {
    check_name(name)?;
    store::read(root, name)?
        .map(|text| serde_json::from_str(&text).map_err(|e| format!("Twin data `{name}`: {e}")))
        .transpose()
}

/// `<twin>/.lunco/data.sqlite`. A Twin without it brings the files
/// `.lunco/data/<name>.json` of earlier versions, which are read once and stay.
#[cfg(not(target_arch = "wasm32"))]
mod store {
    use super::*;
    use lunco_storage::DocumentStore;

    fn open(root: &Path) -> Result<DocumentStore, String> {
        DocumentStore::open(&root.join(".lunco").join("data.sqlite"), || {
            json_files(root)
        })
        .map_err(|e| e.to_string())
    }

    pub(super) fn write(root: &Path, name: &str, json: &str) -> Result<(), String> {
        open(root)?.put(name, json).map_err(|e| e.to_string())
    }

    pub(super) fn read(root: &Path, name: &str) -> Result<Option<String>, String> {
        let path = root.join(".lunco").join("data.sqlite");
        if !path.exists() && json_files(root).is_empty() {
            return Ok(None);
        }
        open(root)?.get(name).map_err(|e| e.to_string())
    }

    fn json_files(root: &Path) -> Vec<(String, String)> {
        let folder = root.join(".lunco").join("data");
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for file in entries.flatten().map(|entry| entry.file_name()) {
            let file = file.to_string_lossy();
            let Some(name) = file.strip_suffix(".json").filter(|n| check_name(n).is_ok()) else {
                continue;
            };
            match lunco_storage::read_text_file_sync(&folder.join(&*file)) {
                Ok(text) => found.push((name.to_owned(), text)),
                Err(error) => warn!("Twin data file {file} could not be taken over: {error}"),
            }
        }
        found
    }
}

/// The browser's own storage.
#[cfg(target_arch = "wasm32")]
mod store {
    use super::*;

    fn path(root: &Path, name: &str) -> PathBuf {
        root.join(".lunco")
            .join("data")
            .join(format!("{name}.json"))
    }

    pub(super) fn write(root: &Path, name: &str, json: &str) -> Result<(), String> {
        lunco_storage::write_file_sync(&path(root, name), json.as_bytes())
            .map_err(|e| e.to_string())
    }

    pub(super) fn read(root: &Path, name: &str) -> Result<Option<String>, String> {
        match lunco_storage::read_text_file_sync(&path(root, name)) {
            Ok(text) => Ok(Some(text)),
            Err(lunco_storage::StorageError::NotFound) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// `json` as an event value, or `None` for `null`, which an event cannot hold.
/// A stored document may hold one in a map, where a script reads the absent
/// member as `()`. In a list it would move the items after it, so it is an error.
fn value(json: serde_json::Value) -> Result<Option<TelemetryValue>, String> {
    use serde_json::Value;
    Ok(Some(match json {
        Value::Null => return Ok(None),
        Value::Bool(b) => TelemetryValue::Bool(b),
        Value::Number(n) => n
            .as_i64()
            .map(TelemetryValue::I64)
            .unwrap_or_else(|| TelemetryValue::F64(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => TelemetryValue::String(s),
        Value::Array(items) => {
            let mut list = Vec::with_capacity(items.len());
            for item in items {
                list.push(value(item)?.ok_or("a list in it holds ()")?);
            }
            TelemetryValue::Array(list)
        }
        Value::Object(members) => {
            let mut map = BTreeMap::new();
            for (key, member) in members {
                if let Some(member) = value(member)? {
                    map.insert(key, member);
                }
            }
            TelemetryValue::Map(map)
        }
    }))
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
    let found = stored.is_some();
    let stored = stored
        .map(value)
        .transpose()
        .map_err(|e| format!("Twin data `{name}`: {e}"))?
        .flatten();
    let data = BTreeMap::from([
        ("name".to_owned(), TelemetryValue::String(name)),
        ("found".to_owned(), TelemetryValue::Bool(found)),
        (
            "data".to_owned(),
            stored.unwrap_or_else(|| TelemetryValue::Map(BTreeMap::new())),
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
        assert!(root.join(".lunco/data.sqlite").is_file());
        for name in ["", "../escape", "a/b", ".hidden"] {
            assert!(save(root, name, "{}").is_err(), "{name}");
        }
        assert!(save(root, "farm-log", "not json").is_err());
        assert!(load(root, "farm-log").unwrap().is_some());
    }

    #[test]
    fn refuses_a_document_with_an_empty_value_and_names_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (json, key) in [
            (r#"{"yard":{"slots":[1,null]}}"#, "`yard.slots[1]`"),
            (r#"{"yard":null}"#, "`yard`"),
            ("null", "the whole document"),
        ] {
            let error = save(root, "farm-log", json).unwrap_err();
            assert!(error.contains(key), "{error}");
        }
        assert_eq!(load(root, "farm-log"), Ok(None), "nothing was written");

        // Documents stored before saving refused them.
        let old = serde_json::json!({ "kept": 1, "empty": null });
        assert_eq!(
            value(old),
            Ok(Some(TelemetryValue::Map(BTreeMap::from([(
                "kept".to_owned(),
                TelemetryValue::I64(1)
            )]))))
        );
        assert!(value(serde_json::json!({ "list": [null, 2] })).is_err());
    }

    #[test]
    fn takes_over_json_files_once_and_leaves_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(load(root, "colony-a"), Ok(None));
        assert!(!root.join(".lunco").exists(), "looking creates nothing");
        let folder = root.join(".lunco/data");
        std::fs::create_dir_all(&folder).unwrap();
        for (file, text) in [
            ("colony-a.json", r#"{"saves":7}"#),
            ("broken.json", "{"),
            ("not a name.json", "{}"),
        ] {
            std::fs::write(folder.join(file), text).unwrap();
        }
        assert_eq!(load(root, "colony-a").unwrap().unwrap()["saves"], 7);
        assert!(load(root, "broken").is_err(), "a damaged document says so");
        save(root, "colony-a", r#"{"saves":8}"#).unwrap();
        assert_eq!(load(root, "colony-a").unwrap().unwrap()["saves"], 8);
        let kept = std::fs::read_to_string(folder.join("colony-a.json")).unwrap();
        assert_eq!(kept, r#"{"saves":7}"#);
    }
}
