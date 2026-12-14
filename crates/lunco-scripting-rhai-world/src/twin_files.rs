//! Reading a text file of the calling Twin from a script.
//!
//! `twin_read(path)` / `twin_read(path, max_bytes)` start a bounded read on a
//! worker and return a handle; `twin_read_result(id)` is unit while pending,
//! then consumes `#{ ok, text, error }`. The path is relative to the Twin root
//! and must stay inside it, symlinks included; the local `.lunco/` state is
//! not readable. Parse the text with `parse_csv`, `parse_jsonl`, `parse_json`
//! or `parse_toml`.
use std::path::{Component, Path, PathBuf};

use lunco_scripting_bridge_core as bridge;
use lunco_storage::{StorageError, StorageHandle};
use lunco_workspace::{TwinId, WorkspaceResource};
use rhai::{Dynamic, Engine, EvalAltResult, Map};

/// Read limit when the script names none.
const DEFAULT_LIMIT: i64 = 4 * 1024 * 1024;
/// Largest read limit a script may ask for.
const MAX_LIMIT: i64 = 16 * 1024 * 1024;

const LIMITS: crate::worker_jobs::JobLimits = crate::worker_jobs::JobLimits {
    noun: "Twin file read",
    thread: "lunco-twin-read",
    outstanding: 32,
    workers: 4,
};

type Reply = Result<String, String>;

/// The Twin-relative path, checked: plain names only, not under `.lunco/`.
fn relative(path: &str) -> Result<PathBuf, String> {
    let relative = PathBuf::from(path);
    let plain = !path.is_empty()
        && relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !plain {
        return Err(format!(
            "`{path}` must be a path inside the Twin, such as `data/field.csv`"
        ));
    }
    if relative.components().next() == Some(Component::Normal(".lunco".as_ref())) {
        return Err(format!("`{path}` is local Twin state, not a Twin file"));
    }
    Ok(relative)
}

fn read(root: &Path, relative: &Path, display: &str, max_bytes: usize) -> Reply {
    let missing = || format!("`{display}` does not exist in the Twin");
    let root = lunco_storage::canonicalize_file_path(root)
        .map_err(|error| format!("the Twin folder cannot be read: {error}"))?;
    let file =
        lunco_storage::canonicalize_file_path(&root.join(relative)).map_err(|_| missing())?;
    if !file.starts_with(&root) {
        return Err(format!("`{display}` leads outside the Twin"));
    }
    let storage = lunco_storage::FileStorage::new();
    let bytes =
        futures_lite::future::block_on(storage.read_bounded(&StorageHandle::File(file), max_bytes))
            .map_err(|error| match error {
                StorageError::NotFound => missing(),
                StorageError::SizeLimitExceeded { max_bytes } => {
                    format!("`{display}` is larger than the {max_bytes}-byte read limit")
                }
                other => format!("`{display}` cannot be read: {other}"),
            })?;
    String::from_utf8(bytes).map_err(|_| format!("`{display}` is not UTF-8 text"))
}

fn start(path: &str, max_bytes: i64) -> Result<i64, Box<EvalAltResult>> {
    let twin = crate::worker_jobs::calling_twin("Reading a Twin file")?;
    if !(1..=MAX_LIMIT).contains(&max_bytes) {
        return Err(
            format!("the read limit must be 1 to {MAX_LIMIT} bytes, not {max_bytes}").into(),
        );
    }
    let relative = relative(path)?;
    let display = path.to_owned();
    bridge::with_world(|w| -> Result<i64, String> {
        let root = w
            .get_resource::<WorkspaceResource>()
            .ok_or("No active workspace")?
            .0
            .twin(TwinId::new(twin))
            .ok_or("The calling Twin is closed")?
            .root
            .clone();
        crate::worker_jobs::start(w, twin, &LIMITS, move || {
            read(&root, &relative, &display, max_bytes as usize)
        })
    })
    .ok_or("No active scripting world")?
    .map_err(Into::into)
}

fn poll(id: i64) -> Result<Dynamic, Box<EvalAltResult>> {
    let twin = crate::worker_jobs::calling_twin("Reading a Twin file")?;
    bridge::with_world(|w| -> Result<Dynamic, String> {
        let Some(reply) = crate::worker_jobs::take::<Reply>(w, twin, id, &LIMITS)? else {
            return Ok(Dynamic::UNIT);
        };
        let mut result = Map::new();
        let (text, error) = match reply {
            Ok(text) => (Dynamic::from(text), Dynamic::UNIT),
            Err(error) => (Dynamic::UNIT, Dynamic::from(error)),
        };
        result.insert("ok".into(), error.is_unit().into());
        result.insert("text".into(), text);
        result.insert("error".into(), error);
        Ok(result.into())
    })
    .ok_or("No active scripting world")?
    .map_err(Into::into)
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("twin_read", |path: &str| start(path, DEFAULT_LIMIT));
    engine.register_fn("twin_read", start);
    engine.register_fn("twin_read_result", poll);
}
