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

use async_trait::async_trait;

use crate::shipped_files::{ShippedFiles, shipped_files};
use crate::{Storage, StorageEntryKind, StorageError, StorageHandle, StorageResult};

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

    /// Derive the `localStorage` key for a handle. Only `File` / `Memory`
    /// are addressable on the web today; the remote/FSA variants are
    /// handled by their own backends.
    fn key(handle: &StorageHandle) -> Result<String, StorageError> {
        match handle {
            StorageHandle::File(path) => Ok(format!("lunco-fs:{}", path.display())),
            StorageHandle::Memory(k) => Ok(format!("lunco-mem:{k}")),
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
        let hex = Self::local_storage()?
            .get_item(&key)
            .map_err(|error| {
                StorageError::Io(std::io::Error::other(format!(
                    "localStorage read failed: {error:?}"
                )))
            })?
            .ok_or(StorageError::NotFound)?;
        from_hex_bounded(&hex, max_bytes)
    }
}

#[async_trait]
impl Storage for WebStorage {
    async fn read(&self, handle: &StorageHandle) -> StorageResult<Vec<u8>> {
        self.read_contents(handle, None)
    }

    async fn write(&self, handle: &StorageHandle, bytes: &[u8]) -> StorageResult<()> {
        let key = Self::writable_key(handle)?;
        let ls = Self::local_storage()?;
        ls.set_item(&key, &to_hex(bytes)).map_err(|_| {
            // The common failure is `QuotaExceededError`; localStorage
            // gives us no structured error, so surface a generic I/O.
            StorageError::Io(std::io::Error::other("localStorage write failed (quota?)"))
        })
    }

    async fn delete(&self, handle: &StorageHandle) -> StorageResult<()> {
        let key = Self::writable_key(handle)?;
        let ls = Self::local_storage()?;
        if ls.get_item(&key).ok().flatten().is_none() {
            return Err(StorageError::NotFound);
        }
        ls.remove_item(&key)
            .map_err(|_| StorageError::Io(std::io::Error::other("localStorage remove failed")))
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
        let ls = Self::local_storage()?;
        let Some(value) = ls.get_item(&from_key).ok().flatten() else {
            return Err(StorageError::NotFound);
        };
        ls.set_item(&to_key, &value).map_err(|_| {
            StorageError::Io(std::io::Error::other(
                "localStorage rename destination failed",
            ))
        })?;
        ls.remove_item(&from_key)
            .map_err(|_| StorageError::Io(std::io::Error::other("localStorage rename failed")))
    }

    async fn exists(&self, handle: &StorageHandle) -> bool {
        if Self::shipped_kind(handle).is_some() {
            return true;
        }
        let Ok(key) = Self::key(handle) else {
            return false;
        };
        Self::local_storage()
            .ok()
            .and_then(|ls| ls.get_item(&key).ok().flatten())
            .is_some()
    }

    async fn is_writable(&self, handle: &StorageHandle) -> bool {
        // Anything we can address is writable until the quota is hit
        // (which a real `write` reports), except what the page shipped.
        Self::writable_key(handle).is_ok()
    }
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
        let local = WebStorage::local_storage().expect("owned browser storage");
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
        local.set_item(&key, "zz").expect("corrupt optional record");
        assert!(
            storage
                .read_bounded(&handle, 2)
                .await
                .expect_err("invalid hex")
                .to_string()
                .contains("non-hex")
        );
        local.set_item(&key, "abc").expect("odd optional record");
        assert!(
            storage
                .read_bounded(&handle, 2)
                .await
                .expect_err("odd hex")
                .to_string()
                .contains("odd hex")
        );
        local.remove_item(&key).expect("retire owned fixture");
        assert!(matches!(
            storage.read_bounded(&handle, 3).await,
            Err(StorageError::NotFound)
        ));
    }
}
