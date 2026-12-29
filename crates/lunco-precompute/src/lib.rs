//! Content-addressed precompute disk cache — Substrate B.
//!
//! One place expensive **pure** derivations get computed once and reused: run
//! `bake(input) -> output`, persist the output under a key that is a hash of the
//! *content + parameters*, and on every later run — or every peer — load it back
//! instead of recomputing. This is the tier-3 rung of the derived-data ladder
//! (RAM memo → [`lunco_hash::Fnv1a`] change-compiled resource → **this**).
//!
//! ## Contract
//!
//! - **Pure input → pure output.** The key must capture *everything* the bake
//!   reads. If two inputs hash equal, their outputs must be interchangeable —
//!   that is what makes the entry shareable across runs and peers with zero
//!   coordination (byte-identical bake ⇒ byte-identical key ⇒ cache hit).
//! - **Determinism firewall.** NEVER cache stateful integrator / solver output
//!   or anything clock-dependent — that content isn't a pure function of a
//!   hashable input, so a "hit" would serve stale physics. This tier is for
//!   *structure* (meshes, textures, AO/normal layers, flattened stages,
//!   colliders), never *state*.
//! - **Best-effort persistence.** A cache write that fails only costs a rebake
//!   next time; [`bake_or_load`] never fails because of I/O.
//!
//! ## Keys
//!
//! The key is a `u64` from the fast tier ([`lunco_hash::Fnv1a`]) — cheap enough
//! to fold large buffers (DEM heights, vertex arrays) every call. Fold a
//! **format version first** so a change to the bake math or on-disk layout
//! invalidates every stale entry (content-addressed → no explicit purge). For a
//! blob that must be addressed *cross-peer* (streamed over the wire), also take
//! its [`blob_cid`] (feature `cid`) — the fast key is process-local, the CID is
//! the IPFS-interop identity. See `docs/architecture/efficiency-and-maintainability.md` § Substrate E.
//!
//! ## Layout
//!
//! Entries live at `<root>/<namespace>/<key-hex>/…`, where `root` is the app's
//! machine-global cache directory (`lunco_assets_core::cache_dir()`, passed in so this crate stays
//! runtime-agnostic) and `namespace` is a `/`-separated subpath like
//! `"terrain/derived"`. An entry may hold one or several named blobs. Each blob is
//! one zstd frame with a checksum, so a damaged file reads as a miss.
//!
//! The owner of the namespaces bounds their total size with
//! [`retention::set_cache_limit`].

use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
pub mod retention;

pub use lunco_hash::{Fnv1a, fnv1a64};
pub use lunco_storage::{StorageError, StorageResult};

/// Cross-peer content address of a baked blob (CIDv1 raw + sha2-256). Use for an
/// entry that leaves this process — a scenario-distributed asset — so peers dedup
/// and verify by identity. A purely local cache never needs it (the fast key
/// suffices), which is why it is behind the `cid` feature.
#[cfg(feature = "cid")]
pub use lunco_hash::content::{Cid, cid as blob_cid};

/// A cacheable precompute: a pure `bake` plus how to persist/restore its output.
///
/// Implement this for the *thing being baked* (capturing its input by value or
/// reference), then call [`bake_or_load`]. The three "how to cache" methods are
/// deliberately explicit so a multi-blob artifact (e.g. terrain's surface +
/// normal maps) and a single-blob one share the same orchestration without the
/// crate guessing a serialization format.
pub trait Bake {
    /// The baked artifact returned to the caller (hit or miss alike).
    type Output;

    /// Cache subdir, `/`-separated, e.g. `"terrain/derived"`. Groups an entry
    /// family so they can be reasoned about / evicted together.
    const NAMESPACE: &'static str;

    /// A bake that took less time than this is not stored, because loading it
    /// back would save nothing worth the write and the space. The default stores
    /// every bake. The time decides only whether an entry exists: a hit and a
    /// bake have the same output.
    const WORTH_STORING: std::time::Duration = std::time::Duration::ZERO;

    /// Fold the content + parameters into the entry key via [`Fnv1a`]. MUST
    /// include everything the bake reads, and should fold a format version first
    /// so a bake/layout change invalidates old entries. Cheap by design — it
    /// runs on every call, hit or miss.
    fn key(&self) -> u64;

    /// The expensive pure computation. Runs **only on a cache miss**.
    fn bake(&self) -> Self::Output;

    /// Persist `out` into the entry directory `dir` (already namespaced + keyed)
    /// through the Storage API — typically one or more [`store_blob`] calls.
    /// Best-effort: the returned error is logged/ignored by the orchestrator.
    fn store(dir: &Path, out: &Self::Output) -> StorageResult<()>;

    /// Restore a previously-stored output from `dir`, **validating integrity**
    /// (sizes/shape) so a truncated or partial write is treated as a miss.
    /// `None` → miss/corrupt → the orchestrator rebakes.
    fn load(&self, dir: &Path) -> Option<Self::Output>;
}

/// Load `bake`'s artifact from the content-addressed cache under `root`, or bake
/// it (and write it through) on a miss. The heart of Substrate B.
///
/// `root` is the app's cache root (`lunco_assets_core::cache_dir()`), passed in so
/// this crate needs no bevy/asset dependency. Compute it once before spawning an
/// off-thread bake and move it into the task.
pub fn bake_or_load<B: Bake>(bake: &B, root: &Path) -> B::Output {
    let dir = entry_dir(root, B::NAMESPACE, bake.key());
    if let Some(out) = bake.load(&dir) {
        return out;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let started = std::time::Instant::now();
    let out = bake.bake();
    #[cfg(not(target_arch = "wasm32"))]
    if started.elapsed() < B::WORTH_STORING {
        return out;
    }
    // Best-effort: a failed write just means we rebake next time — never fail the
    // caller for a cache miss we *did* satisfy by baking.
    let _ = B::store(&dir, &out);
    out
}

/// The 16-hex-digit rendering of a `u64` key — the on-disk entry directory name.
pub fn key_hex(key: u64) -> String {
    format!("{key:016x}")
}

/// Resolve an entry directory: `<root>/<namespace segments…>/<key-hex>`.
pub fn entry_dir(root: &Path, namespace: &str, key: u64) -> PathBuf {
    namespace_dir(root, namespace).join(key_hex(key))
}

/// Resolve the directory that holds a namespace's entries.
pub(crate) fn namespace_dir(root: &Path, namespace: &str) -> PathBuf {
    let mut dir = root.to_path_buf();
    dir.extend(namespace.split('/').filter(|s| !s.is_empty()));
    dir
}

/// The zstd level of stored blobs. Terrain tiles gain little from a higher one,
/// and a bake waits for its store.
#[cfg(not(target_arch = "wasm32"))]
const COMPRESSION_LEVEL: i32 = 1;

/// The file of one named blob. The suffix states the encoding.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn blob_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.zst"))
}

#[cfg(not(target_arch = "wasm32"))]
fn compress(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write as _;
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), COMPRESSION_LEVEL)?;
    encoder.include_checksum(true)?;
    encoder.set_pledged_src_size(Some(bytes.len() as u64))?;
    encoder.write_all(bytes)?;
    encoder.finish()
}

/// Write one named blob into an entry directory (through the Storage API, which
/// creates parent dirs). Use from a [`Bake::store`] impl.
///
/// **Native-only tier**: on wasm this is a no-op — `write_file_sync` would
/// route multi-MB blobs into `localStorage`-as-hex (2× size, quota-bound).
/// The wasm cache tier is `lunco_storage::opfs_blob` (async), which consumers
/// integrate at their own async seams; the sync bake APIs can't await OPFS.
pub fn store_blob(dir: &Path, name: &str, bytes: &[u8]) -> StorageResult<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let stored = compress(bytes)?;
        lunco_storage::FileStorage::new().write_cache_file(&blob_path(dir, name), &stored)?;
        retention::note_stored(stored.len() as u64);
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (dir, name, bytes);
        Ok(())
    }
}

/// Read one named blob from an entry directory. `None` on any miss/error → the
/// caller treats it as a cache miss. Use from a [`Bake::load`] impl.
///
/// **Native-only tier** — always `None` (a miss) on wasm; see [`store_blob`].
pub fn load_blob(dir: &Path, name: &str) -> Option<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = blob_path(dir, name);
        let stored = lunco_storage::read_file_sync(&path).ok()?;
        let bytes = zstd::stream::decode_all(stored.as_slice()).ok()?;
        retention::note_used(&path);
        Some(bytes)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (dir, name);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A trivial bake whose output is `[n; 4]`, counting how many times it
    /// actually ran so we can prove the second call hits disk.
    struct Repeat<'a> {
        n: u64,
        bakes: &'a Cell<u32>,
    }

    impl Bake for Repeat<'_> {
        type Output = Vec<u8>;
        const NAMESPACE: &'static str = "test/repeat";
        fn key(&self) -> u64 {
            // Fold a format version first, then the content — the documented idiom.
            let mut h = Fnv1a::new();
            h.write_u64(1).write_u64(self.n);
            h.finish()
        }
        fn bake(&self) -> Vec<u8> {
            self.bakes.set(self.bakes.get() + 1);
            vec![self.n as u8; 4]
        }
        fn store(dir: &Path, out: &Vec<u8>) -> StorageResult<()> {
            store_blob(dir, "data.bin", out)
        }
        fn load(&self, dir: &Path) -> Option<Vec<u8>> {
            load_blob(dir, "data.bin")
        }
    }

    #[test]
    fn entry_dir_is_namespaced_and_keyed() {
        let d = entry_dir(Path::new("/cache"), "terrain/derived", 0xabcd);
        assert_eq!(d, Path::new("/cache/terrain/derived/000000000000abcd"));
    }

    #[test]
    fn only_a_bake_worth_its_storage_is_stored() {
        const WORTH: std::time::Duration = std::time::Duration::from_millis(200);
        struct Timed(std::time::Duration);
        impl Bake for Timed {
            type Output = Vec<u8>;
            const NAMESPACE: &'static str = "test/timed";
            const WORTH_STORING: std::time::Duration = WORTH;
            fn key(&self) -> u64 {
                self.0.as_millis() as u64
            }
            fn bake(&self) -> Vec<u8> {
                std::thread::sleep(self.0);
                vec![1]
            }
            fn store(dir: &Path, out: &Vec<u8>) -> StorageResult<()> {
                store_blob(dir, "x", out)
            }
            fn load(&self, dir: &Path) -> Option<Vec<u8>> {
                load_blob(dir, "x")
            }
        }
        let temp = tempfile::tempdir().expect("precompute test directory");
        for (bake, stored) in [(Timed(WORTH), true), (Timed(Default::default()), false)] {
            assert_eq!(bake_or_load(&bake, temp.path()), vec![1]);
            let dir = entry_dir(temp.path(), Timed::NAMESPACE, bake.key());
            assert_eq!(dir.exists(), stored);
        }
    }

    #[test]
    fn a_damaged_blob_is_a_miss() {
        let temp = tempfile::tempdir().expect("precompute test directory");
        let bytes: Vec<u8> = (0..4096_u32).flat_map(u32::to_le_bytes).collect();
        store_blob(temp.path(), "x", &bytes).unwrap();
        assert_eq!(load_blob(temp.path(), "x"), Some(bytes));
        assert_eq!(load_blob(temp.path(), "y"), None);
        let path = blob_path(temp.path(), "x");
        let stored = std::fs::read(&path).unwrap();
        for position in [stored.len() / 2, stored.len() - 1] {
            let mut damaged = stored.clone();
            damaged[position] ^= 1;
            std::fs::write(&path, damaged).unwrap();
            assert_eq!(load_blob(temp.path(), "x"), None);
        }
        std::fs::write(&path, &stored[..stored.len() - 5]).unwrap();
        assert_eq!(load_blob(temp.path(), "x"), None);
    }

    #[test]
    fn bakes_once_then_hits_cache_across_calls() {
        let temp = tempfile::tempdir().expect("precompute test directory");
        let root = temp.path();

        let bakes = Cell::new(0);
        let first = bake_or_load(
            &Repeat {
                n: 9,
                bakes: &bakes,
            },
            &root,
        );
        let second = bake_or_load(
            &Repeat {
                n: 9,
                bakes: &bakes,
            },
            &root,
        );

        assert_eq!(first, second);
        assert_eq!(first, vec![9u8; 4]);
        assert_eq!(
            bakes.get(),
            1,
            "second call must load from disk, not rebake"
        );

        // A different input is a distinct entry → bakes again.
        let _other = bake_or_load(
            &Repeat {
                n: 10,
                bakes: &bakes,
            },
            &root,
        );
        assert_eq!(bakes.get(), 2);
    }
}
