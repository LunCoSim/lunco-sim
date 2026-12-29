//! Size-bounded, least-recently-used retention of computed entries.
//!
//! Every entry can be computed again, so the only cost of removing one is that
//! work. The owner states one [`CacheLimit`] over all its namespaces. The total
//! is checked on a background thread when the limit is set and again each time
//! this process has stored a sixteenth of the limit, so neither a frame nor a
//! bake waits for it. A sweep over the limit removes the entries unused for the
//! longest time until [`LOW_WATER_PERCENT`] of the limit is left, so the next
//! stored entry does not start another one.
//!
//! Recency is the newest modification time of an entry's files: a store sets it
//! and [`load_blob`](crate::load_blob) refreshes it. Access times are not used,
//! because mount options and unrelated readers change what they mean.
//!
//! Several processes share the directory. One sweeps at a time, under a
//! cross-process lock that the others do not wait for. A reader or writer that
//! loses its entry to a sweep sees a miss and computes the entry again.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lunco_storage::{FileStorage, StorageHandle, StorageResult};

/// Share of the limit that a sweep leaves in place.
pub const LOW_WATER_PERCENT: u64 = 80;

/// The part of the limit, as a divisor, that this process may store between checks.
const CHECK_DIVISOR: u64 = 16;

/// The entries one size limit covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheLimit {
    /// The cache root that is passed to [`bake_or_load`](crate::bake_or_load).
    pub root: PathBuf,
    /// Every [`Bake::NAMESPACE`](crate::Bake::NAMESPACE) counted together.
    /// Nothing outside these is measured or removed.
    pub namespaces: Vec<&'static str>,
    pub max_bytes: u64,
}

/// What one sweep found and removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub entries: usize,
    pub bytes: u64,
    pub removed_entries: usize,
    pub removed_bytes: u64,
}

/// Receives the outcome of each background sweep on the sweeping thread.
pub type SweepObserver = fn(StorageResult<SweepReport>);

struct Retention {
    active: Option<(CacheLimit, SweepObserver)>,
    stored_since_check: u64,
    sweeping: bool,
    sweep_again: bool,
}

static RETENTION: Mutex<Retention> = Mutex::new(Retention {
    active: None,
    stored_since_check: 0,
    sweeping: false,
    sweep_again: false,
});

fn retention() -> MutexGuard<'static, Retention> {
    RETENTION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Set this process's limit and check it in the background. Setting the limit
/// that is already active does nothing.
pub fn set_cache_limit(limit: CacheLimit, observer: SweepObserver) {
    let mut state = retention();
    if state
        .active
        .as_ref()
        .is_some_and(|(active, _)| *active == limit)
    {
        return;
    }
    state.active = Some((limit, observer));
    request_sweep(&mut state);
}

/// Count stored bytes towards the next check.
pub(crate) fn note_stored(bytes: u64) {
    let mut state = retention();
    let Some(max_bytes) = state.active.as_ref().map(|(limit, _)| limit.max_bytes) else {
        return;
    };
    state.stored_since_check = state.stored_since_check.saturating_add(bytes);
    if state.stored_since_check >= max_bytes / CHECK_DIVISOR {
        request_sweep(&mut state);
    }
}

fn request_sweep(state: &mut Retention) {
    state.stored_since_check = 0;
    if state.sweeping {
        state.sweep_again = true;
        return;
    }
    let Some((_, observer)) = state.active.as_ref() else {
        return;
    };
    let observer = *observer;
    match std::thread::Builder::new()
        .name("cache-sweep".into())
        .spawn(sweep_until_settled)
    {
        Ok(_) => state.sweeping = true,
        Err(error) => observer(Err(error.into())),
    }
}

fn sweep_until_settled() {
    loop {
        let active = {
            let mut state = retention();
            state.sweep_again = false;
            state.active.clone()
        };
        if let Some((limit, observer)) = active {
            match sweep(&limit) {
                Ok(Some(report)) => observer(Ok(report)),
                Ok(None) => {}
                Err(error) => observer(Err(error)),
            }
        }
        let mut state = retention();
        if !state.sweep_again {
            state.sweeping = false;
            return;
        }
    }
}

/// Bring the entries under `limit` within it now, on the calling thread.
/// `None` when another process is sweeping the same cache.
pub fn sweep(limit: &CacheLimit) -> StorageResult<Option<SweepReport>> {
    let storage = FileStorage::new();
    let Some(_lock) = storage.try_lock_cache_directory(&StorageHandle::File(limit.root.clone()))?
    else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    for namespace in &limit.namespaces {
        storage.cache_entry_directories(
            &crate::namespace_dir(&limit.root, namespace),
            is_entry_name,
            &mut entries,
        )?;
    }
    let mut report = SweepReport {
        entries: entries.len(),
        bytes: entries.iter().map(|entry| entry.bytes).sum(),
        ..Default::default()
    };
    if report.bytes <= limit.max_bytes {
        return Ok(Some(report));
    }
    let target = (u128::from(limit.max_bytes) * u128::from(LOW_WATER_PERCENT) / 100) as u64;
    entries.sort_unstable_by(|a, b| (a.modified, &a.path).cmp(&(b.modified, &b.path)));
    let mut failure = None;
    for entry in &entries {
        if report.bytes - report.removed_bytes <= target {
            break;
        }
        // An entry in use, or one this process may not remove, must not keep
        // the others from being removed.
        match storage.remove_unused_cache_entry(entry) {
            Ok(true) => {
                report.removed_entries += 1;
                report.removed_bytes += entry.bytes;
            }
            Ok(false) => {}
            Err(error) => failure = Some(error),
        }
    }
    match failure {
        Some(error) if report.bytes - report.removed_bytes > limit.max_bytes => Err(error),
        _ => Ok(Some(report)),
    }
}

/// Whether a directory name is one that [`key_hex`](crate::key_hex) makes.
/// Downloads and authored data can live beside the entries and are not ours.
fn is_entry_name(name: &str) -> bool {
    name.len() == 16
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The time within which a repeated use does not refresh an entry again.
/// Recency decides between entries that are days apart, so one write an hour
/// is enough, and a warm load stays a read.
pub(crate) const USE_RESOLUTION: std::time::Duration = std::time::Duration::from_secs(3600);

pub(crate) fn note_used(path: &Path) {
    // Losing a refresh, for example on a read-only cache, only makes this
    // entry look older than it is.
    let _ = FileStorage::new()
        .mark_cache_file_used_after(&StorageHandle::File(path.to_owned()), USE_RESOLUTION);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const NAMESPACE: &str = "test/entries";

    fn limit(root: &Path, max_bytes: u64) -> CacheLimit {
        CacheLimit {
            root: root.to_owned(),
            namespaces: vec![NAMESPACE],
            max_bytes,
        }
    }

    /// An entry of 100 bytes in two files, last used `age` hours ago.
    fn entry(root: &Path, namespace: &str, key: u64, age: u64) -> PathBuf {
        let dir = crate::entry_dir(root, namespace, key);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.bin", "b.bin"] {
            std::fs::write(dir.join(name), [7; 50]).unwrap();
            set_age(&dir.join(name), age);
        }
        dir
    }

    fn set_age(path: &Path, hours: u64) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
            .unwrap();
    }

    #[test]
    fn a_cache_within_its_limit_keeps_everything() {
        let temp = tempfile::tempdir().unwrap();
        let old = entry(temp.path(), NAMESPACE, 1, 10_000);
        let report = sweep(&limit(temp.path(), 100)).unwrap().unwrap();
        assert_eq!((report.entries, report.bytes), (1, 100));
        assert_eq!(report.removed_entries, 0);
        assert!(old.exists());
    }

    #[test]
    fn a_full_cache_loses_the_least_recently_used_down_to_the_low_water_mark() {
        let temp = tempfile::tempdir().unwrap();
        let dirs: Vec<_> = (0..11)
            .map(|key| entry(temp.path(), NAMESPACE, key, 100 - key))
            .collect();
        // One recent file makes the oldest entry a used one.
        set_age(&dirs[0].join("b.bin"), 0);
        let report = sweep(&limit(temp.path(), 1000)).unwrap().unwrap();
        assert_eq!(report.bytes, 1100);
        assert_eq!((report.removed_entries, report.removed_bytes), (3, 300));
        let kept: Vec<_> = dirs.iter().map(|dir| dir.exists()).collect();
        let mut expected = [true; 11];
        expected[1..4].fill(false);
        assert_eq!(kept, expected);
    }

    #[test]
    fn a_sweep_leaves_everything_that_is_not_an_entry() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        entry(root, NAMESPACE, 1, 5);
        let other_namespace = entry(root, "test/other", 2, 5_000);
        let download = root.join("test/entries/apollo15");
        std::fs::create_dir_all(&download).unwrap();
        std::fs::write(download.join("dtm.tif"), [1; 500]).unwrap();
        let loose = root.join("test/entries/00000000000000ff");
        std::fs::write(&loose, [1; 500]).unwrap();
        #[cfg(unix)]
        let link = {
            let link = root.join("test/entries/00000000000000aa");
            std::os::unix::fs::symlink(&download, &link).unwrap();
            link
        };
        let report = sweep(&limit(root, 0)).unwrap().unwrap();
        assert_eq!((report.entries, report.removed_entries), (1, 1));
        assert!(other_namespace.exists());
        assert!(download.join("dtm.tif").exists());
        assert!(loose.exists());
        #[cfg(unix)]
        assert!(link.exists());
    }

    #[test]
    fn a_sweep_yields_to_another_one() {
        let temp = tempfile::tempdir().unwrap();
        let dir = entry(temp.path(), NAMESPACE, 1, 5);
        let storage = FileStorage::new();
        let lock = storage
            .lock_cache_directory(&StorageHandle::File(temp.path().to_owned()))
            .unwrap();
        assert_eq!(sweep(&limit(temp.path(), 0)).unwrap(), None);
        assert!(dir.exists());
        drop(lock);
        assert!(sweep(&limit(temp.path(), 0)).unwrap().is_some());
        assert!(!dir.exists());
    }

    #[test]
    fn an_absent_cache_is_empty() {
        let temp = tempfile::tempdir().unwrap();
        let report = sweep(&limit(&temp.path().join("new"), 0)).unwrap();
        assert_eq!(report, Some(SweepReport::default()));
    }

    #[test]
    fn a_load_refreshes_an_entry_that_was_not_used_for_a_while() {
        let temp = tempfile::tempdir().unwrap();
        crate::store_blob(temp.path(), "x", &[1, 2, 3]).unwrap();
        let path = crate::blob_path(temp.path(), "x");
        let age = || {
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            modified.elapsed().unwrap_or_default()
        };
        set_age(&path, 48);
        assert_eq!(crate::load_blob(temp.path(), "x"), Some(vec![1, 2, 3]));
        assert!(age() < Duration::from_secs(60));
        let recent = SystemTime::now() - Duration::from_secs(600);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(recent).unwrap();
        crate::load_blob(temp.path(), "x").unwrap();
        assert!(
            age() >= Duration::from_secs(590),
            "a repeated use rewrites nothing"
        );
    }

    /// The process-wide limit, exercised by one test because it is shared.
    #[test]
    fn storing_past_the_limit_starts_a_background_sweep() {
        static REPORTS: Mutex<Vec<SweepReport>> = Mutex::new(Vec::new());
        fn observe(outcome: StorageResult<SweepReport>) {
            REPORTS.lock().unwrap().push(outcome.unwrap());
        }
        let wait_for = |done: &dyn Fn(&[SweepReport]) -> bool| {
            let start = std::time::Instant::now();
            while !done(&REPORTS.lock().unwrap()) {
                assert!(start.elapsed() < Duration::from_secs(20), "no sweep");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let temp = tempfile::tempdir().unwrap();
        let stale = entry(temp.path(), NAMESPACE, 1, 5);
        set_cache_limit(limit(temp.path(), 150), observe);
        wait_for(&|reports| !reports.is_empty());
        assert!(stale.exists());
        let fresh = crate::entry_dir(temp.path(), NAMESPACE, 2);
        // Bytes that do not compress, so the stored size passes the limit.
        let mut state = 1_u32;
        let noise: Vec<u8> = (0..100)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        crate::store_blob(&fresh, "x", &noise).unwrap();
        wait_for(&|reports| reports.iter().any(|report| report.removed_entries == 1));
        assert!(!stale.exists());
        assert_eq!(crate::load_blob(&fresh, "x"), Some(noise));
    }
}
