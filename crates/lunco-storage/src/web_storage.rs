//! Browser `localStorage` backend for wasm builds — the web-side
//! counterpart to [`crate::FileStorage`].
//!
//! `FileStorage`'s `std::fs` paths are `#[cfg(not(wasm32))]`-guarded, so
//! on wasm a `File`/`Memory` handle would otherwise fall through to
//! [`StorageError::Unsupported`]. `WebStorage` gives the wasm build real
//! persistence by mapping each handle onto a `localStorage` key:
//!
//!   * [`StorageHandle::File`]   → key `lunco-fs:<path>`
//!   * [`StorageHandle::Memory`] → key `lunco-mem:<key>`
//!
//! The files the page [shipped](crate::install_shipped_files) come first: they
//! are read from memory and take no writes.
//!
//! Bytes are hex-encoded because `localStorage` only stores DOMStrings.
//! That doubles the on-disk size, so this backend is intended for the
//! document-sized payloads the workbench actually persists (Modelica
//! sources, `.usda` stages, small JSON). Large binary assets (glTF,
//! textures) use the binary OPFS backend.
//!
//! Pickers are not meaningful in a sandboxed browser origin (there is no
//! ambient filesystem); they return [`StorageError::Unsupported`]. The
//! wasm UI drives open/save through the FSA picker in `lunco-workbench`
//! instead, which yields explicit handles.
//!
//! The `_ =>` arms below land the feature-gated `Fsa`/`Idb`/`Opfs`/`Http`
//! variants; with the default feature set they're unreachable, so silence
//! the lint file-wide (same as `file_storage.rs`) rather than cfg-splitting
//! every match.
#![allow(unreachable_patterns)]

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use async_trait::async_trait;

use crate::shipped_files::{ShippedFiles, shipped_files};
use crate::{Storage, StorageEntryKind, StorageError, StorageHandle, StorageResult};

/// The records of this origin as the page read them when it first used its
/// storage, with every change since. Only the page can reach `localStorage`;
/// its threads read and change the records here, and the page saves them.
static RECORDS: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();

const FILE_PREFIX: &str = "lunco-fs:";
const MEMORY_PREFIX: &str = "lunco-mem:";

/// Browser-`localStorage` backend. Zero-sized — all state lives in the
/// origin's `localStorage`, shared across every `WebStorage` instance
/// (unlike `FileStorage::Memory`, which is per-instance).
#[derive(Default)]
pub struct WebStorage;

impl WebStorage {
    /// Construct a fresh backend handle.
    pub fn new() -> Self {
        Self
    }

    /// Grab the origin's `localStorage`, mapping the two failure modes
    /// (no `window`, storage disabled) onto a single `Unsupported`.
    fn local_storage() -> Result<web_sys::Storage, StorageError> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .ok_or_else(|| {
                StorageError::Unsupported("localStorage unavailable in this context".into())
            })
    }

    /// The records, which the page reads on its first use. A page uses its
    /// storage before it starts a thread.
    fn records() -> StorageResult<MutexGuard<'static, BTreeMap<String, String>>> {
        let records = match RECORDS.get() {
            Some(records) => records,
            None => {
                let storage = Self::local_storage()?;
                let mut saved = BTreeMap::new();
                for index in 0..storage.length().map_err(read_failed)? {
                    let Some(key) = storage.key(index).map_err(read_failed)? else {
                        continue;
                    };
                    if !key.starts_with(FILE_PREFIX) && !key.starts_with(MEMORY_PREFIX) {
                        continue;
                    }
                    if let Some(value) = storage.get_item(&key).map_err(read_failed)? {
                        saved.insert(key, value);
                    }
                }
                RECORDS.get_or_init(|| Mutex::new(saved))
            }
        };
        Ok(records.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Change one record and save it; `None` removes it. The page reports
    /// a failed save as the result. A thread has gone on by the time the page
    /// saves, so there a failure is reported in the log.
    fn save(key: String, value: Option<String>) -> StorageResult<()> {
        if lunco_wasm_thread::is_page() {
            save_on_page(&key, value.as_deref())?;
        } else {
            let (key, value) = (key.clone(), value.clone());
            lunco_wasm_thread::run_on_page(move || {
                if let Err(error) = save_on_page(&key, value.as_deref()) {
                    web_sys::console::error_1(&format!("{key} is not saved: {error}").into());
                }
            });
        }
        let mut records = Self::records()?;
        match value {
            Some(value) => records.insert(key, value),
            None => records.remove(&key),
        };
        Ok(())
    }

    /// Derive the `localStorage` key for a handle. Only `File` / `Memory`
    /// are addressable on the web today; the remote/FSA variants are
    /// handled by their own backends.
    fn key(handle: &StorageHandle) -> Result<String, StorageError> {
        match handle {
            StorageHandle::File(path) => Ok(format!("{FILE_PREFIX}{}", path.display())),
            StorageHandle::Memory(k) => Ok(format!("{MEMORY_PREFIX}{k}")),
            _ => Err(StorageError::Unsupported(
                "WebStorage addresses File / Memory handles only".into(),
            )),
        }
    }

    /// Bound the decoded buffer before allocating it. The browser supplies
    /// the encoded DOMString; this budget covers the returned source bytes.
    pub async fn read_bounded(
        &self,
        handle: &StorageHandle,
        max_bytes: usize,
    ) -> StorageResult<Vec<u8>> {
        self.read_contents(handle, Some(max_bytes))
    }

    fn shipped(handle: &StorageHandle) -> Option<(&'static ShippedFiles, &std::path::Path)> {
        Some((shipped_files()?, handle.as_file_path()?))
    }

    fn shipped_kind(handle: &StorageHandle) -> Option<StorageEntryKind> {
        Self::shipped(handle).and_then(|(files, path)| files.kind(path))
    }

    /// The key to change, unless the page shipped the file.
    fn writable_key(handle: &StorageHandle) -> StorageResult<String> {
        if Self::shipped_kind(handle).is_some() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::ReadOnlyFilesystem,
                "the files of the web page are read-only",
            )));
        }
        Self::key(handle)
    }

    fn read_contents(
        &self,
        handle: &StorageHandle,
        max_bytes: Option<usize>,
    ) -> StorageResult<Vec<u8>> {
        if let Some(bytes) = Self::shipped(handle).and_then(|(files, path)| files.read(path)) {
            if max_bytes.is_some_and(|limit| bytes.len() > limit) {
                return Err(StorageError::Io(std::io::Error::other(
                    "shipped source exceeds byte budget",
                )));
            }
            return Ok(bytes.to_vec());
        }
        let key = Self::key(handle)?;
        let records = Self::records()?;
        let hex = records.get(&key).ok_or(StorageError::NotFound)?;
        from_hex_bounded(hex, max_bytes)
    }
}

#[async_trait]
impl Storage for WebStorage {
    async fn read(&self, handle: &StorageHandle) -> StorageResult<Vec<u8>> {
        self.read_contents(handle, None)
    }

    async fn write(&self, handle: &StorageHandle, bytes: &[u8]) -> StorageResult<()> {
        let key = Self::writable_key(handle)?;
        Self::save(key, Some(to_hex(bytes)))
    }

    async fn delete(&self, handle: &StorageHandle) -> StorageResult<()> {
        let key = Self::writable_key(handle)?;
        if !Self::records()?.contains_key(&key) {
            return Err(StorageError::NotFound);
        }
        Self::save(key, None)
    }

    async fn entry_kind(&self, handle: &StorageHandle) -> StorageResult<StorageEntryKind> {
        if let Some(kind) = Self::shipped_kind(handle) {
            return Ok(kind);
        }
        if !self.exists(handle).await {
            return Err(StorageError::NotFound);
        }
        Ok(StorageEntryKind::File)
    }

    async fn ensure_directory(&self, _handle: &StorageHandle) -> StorageResult<()> {
        // localStorage keys have no physical parent directories.
        Ok(())
    }

    async fn read_directory(&self, handle: &StorageHandle) -> StorageResult<Vec<StorageHandle>> {
        let path = handle.as_file_path().ok_or_else(|| {
            StorageError::Unsupported("only a File handle names a directory".into())
        })?;
        Ok(crate::read_directory_sync(path)?
            .into_iter()
            .map(StorageHandle::File)
            .collect())
    }

    async fn rename(&self, from: &StorageHandle, to: &StorageHandle) -> StorageResult<()> {
        let from_key = Self::writable_key(from)?;
        let to_key = Self::writable_key(to)?;
        let value = Self::records()?
            .get(&from_key)
            .cloned()
            .ok_or(StorageError::NotFound)?;
        Self::save(to_key, Some(value))?;
        Self::save(from_key, None)
    }

    async fn exists(&self, handle: &StorageHandle) -> bool {
        if Self::shipped_kind(handle).is_some() {
            return true;
        }
        let Ok(key) = Self::key(handle) else {
            return false;
        };
        Self::records().is_ok_and(|records| records.contains_key(&key))
    }

    async fn is_writable(&self, handle: &StorageHandle) -> bool {
        // Anything we can address is writable until the quota is hit
        // (which a real `write` reports), except what the page shipped.
        Self::writable_key(handle).is_ok()
    }
}

fn read_failed(error: wasm_bindgen::JsValue) -> StorageError {
    StorageError::Io(std::io::Error::other(format!(
        "localStorage read failed: {error:?}"
    )))
}

fn save_on_page(key: &str, value: Option<&str>) -> StorageResult<()> {
    let storage = WebStorage::local_storage()?;
    match value {
        Some(value) => storage.set_item(key, value),
        None => storage.remove_item(key),
    }
    // The common failure is `QuotaExceededError`; localStorage gives us no
    // structured error, so surface a generic I/O.
    .map_err(|_| StorageError::Io(std::io::Error::other("localStorage write failed (quota?)")))
}

/// Lower-case hex encoding. `localStorage` only holds DOMStrings, so
/// arbitrary bytes have to be stringified; hex is round-trip-safe and
/// dependency-free (base64 would need a crate).
fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 0x0f) as u32, 16).unwrap());
    }
    s
}

/// Inverse of [`to_hex`]. Treats odd length or non-hex digits as a
/// corrupt record rather than a missing one.
fn from_hex_bounded(s: &str, max_bytes: Option<usize>) -> StorageResult<Vec<u8>> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(StorageError::Io(std::io::Error::other(
            "corrupt localStorage record (odd hex length)",
        )));
    }
    let len = bytes.len() / 2;
    if max_bytes.is_some_and(|limit| len > limit) {
        return Err(StorageError::Io(std::io::Error::other(
            "localStorage source exceeds byte budget",
        )));
    }
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|error| StorageError::Io(std::io::Error::other(error)))?;
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16);
        let lo = (pair[1] as char).to_digit(16);
        match (hi, lo) {
            (Some(h), Some(l)) => out.push(((h << 4) | l) as u8),
            _ => {
                return Err(StorageError::Io(std::io::Error::other(
                    "corrupt localStorage record (non-hex digit)",
                )));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

    // Codec tests run on any target — no browser needed.
    #[test]
    fn hex_roundtrip() {
        let cases: &[&[u8]] = &[b"", b"hello", &[0x00, 0xff, 0x10, 0xab]];
        for c in cases {
            assert_eq!(from_hex_bounded(&to_hex(c), None).unwrap(), *c);
        }
    }

    #[test]
    fn hex_rejects_odd_and_nonhex() {
        assert!(from_hex_bounded("abc", None).is_err());
        assert!(from_hex_bounded("zz", None).is_err());
    }

    #[wasm_bindgen_test::wasm_bindgen_test(async)]
    async fn bounded_browser_read_preserves_identity_and_rejects_invalid_records() {
        let handle = StorageHandle::File(std::path::PathBuf::from("bounded owner # % Мир.mo"));
        let storage = WebStorage::new();
        let key = WebStorage::key(&handle).expect("owned fixture key");
        storage
            .write(&handle, b"abc")
            .await
            .expect("source fixture");
        assert_eq!(
            storage
                .read_bounded(&handle, 3)
                .await
                .expect("exact budget"),
            b"abc"
        );
        assert!(
            storage
                .read_bounded(&handle, 2)
                .await
                .expect_err("oversized source")
                .to_string()
                .contains("byte budget")
        );
        assert!(storage.read_bounded(&handle, 0).await.is_err());
        WebStorage::save(key.clone(), Some("zz".into())).expect("corrupt optional record");
        assert!(
            storage
                .read_bounded(&handle, 2)
                .await
                .expect_err("invalid hex")
                .to_string()
                .contains("non-hex")
        );
        WebStorage::save(key.clone(), Some("abc".into())).expect("odd optional record");
        assert!(
            storage
                .read_bounded(&handle, 2)
                .await
                .expect_err("odd hex")
                .to_string()
                .contains("odd hex")
        );
        WebStorage::save(key, None).expect("retire owned fixture");
        assert!(matches!(
            storage.read_bounded(&handle, 3).await,
            Err(StorageError::NotFound)
        ));
    }
}
