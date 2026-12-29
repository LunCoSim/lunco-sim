//! The folder of this computer for files that can be made or downloaded again.

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;

/// Resolves the shared cache directory — ONE location for every worktree
/// and every Twin, holding regenerable artifacts (source library, textures, ephemeris,
/// engine downloads, and Twin declarations marked `shared = true`). Twin
/// declarations with the default ownership write beside the Twin; all Twin
/// readers may still reuse this global pool.
///
/// Resolution:
///
/// 1. `LUNCOSIM_CACHE` env override (CI, moving GBs to another disk).
/// 2. `lunco` in the platform's user cache directory (`~/.cache/lunco` on
///    Linux, `~/Library/Caches/lunco` on macOS, `%LOCALAPPDATA%\lunco` on
///    Windows).
///
/// If no platform cache directory is resolvable, this function panics with an
/// actionable message. A custom `LUNCOSIM_CACHE` remains the explicit override.
/// Engine assets have no workspace-local cache. Twin-owned data uses
/// `lunco_assets_core::twin_cache_dir`.
///
/// This is the primary way to get the cache path — used by texture processors,
/// ephemeris downloaders, modelica compilers, and any system that reads/writes
/// cached assets.
///
/// # Example
///
/// ```
/// use lunco_storage::cache_dir;
/// let textures = cache_dir().join("textures");
/// ```
pub fn cache_dir() -> PathBuf {
    // wasm32-unknown-unknown has no filesystem — `Path::exists` /
    // `read_dir` panic with "no filesystem on this platform". Return
    // a stable nominal path; callers that try to read/write it will
    // get a clean Err instead of crashing the page.
    #[cfg(target_arch = "wasm32")]
    {
        return PathBuf::from(".cache");
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(path) = std::env::var_os("LUNCOSIM_CACHE") {
            return PathBuf::from(path);
        }
        let platform_cache = dirs::cache_dir().unwrap_or_else(|| {
            panic!("unable to resolve the user cache directory; set LUNCOSIM_CACHE explicitly")
        });
        global_cache_dir(&platform_cache)
    }
}

/// The shared pool inside a platform user cache directory.
#[cfg(not(target_arch = "wasm32"))]
fn global_cache_dir(platform_cache: &Path) -> PathBuf {
    platform_cache.join("lunco")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn global_cache_is_lunco_in_the_platform_cache_directory() {
        assert_eq!(
            global_cache_dir(Path::new("/home/example/.cache")),
            PathBuf::from("/home/example/.cache/lunco")
        );
    }
}
