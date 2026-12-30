//! The threads on which Rumoca compiles.
//!
//! Rumoca runs its parallel stages on Rayon's one global pool, which the
//! physics engine's contact solver also uses. Whoever uses the pool first
//! decides its stack size, and only Rumoca starts it with the 16 MB stacks that
//! deep library classes need. An application therefore starts the pool while it
//! installs Modelica, before its first physics step, and a new compiler starts
//! it for every other program.

use std::num::NonZeroUsize;
use std::sync::Once;

/// Threads for a computer with `processors` logical processors: two stay free
/// for the application, and a small computer still compiles on two.
fn compiler_threads(processors: usize) -> NonZeroUsize {
    const LEAST: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);
    NonZeroUsize::new(processors.saturating_sub(2)).map_or(LEAST, |threads| threads.max(LEAST))
}

/// Start the compiler's threads. Later calls do nothing.
pub fn start_compiler_threads() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let processors = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let threads = compiler_threads(processors);
        match rumoca_compile::parallelism::start_worker_pool(threads) {
            Ok(()) => log::info!("[modelica] Rumoca compiles on {threads} threads"),
            Err(error) => log::warn!("[modelica] {error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_processors_stay_free_and_two_threads_are_the_least() {
        for (processors, threads) in [(1, 2), (2, 2), (4, 2), (5, 3), (16, 14)] {
            assert_eq!(compiler_threads(processors).get(), threads);
        }
    }

    #[test]
    fn the_shared_pool_has_the_stacks_that_deep_classes_need() {
        /// Uses 4 to 12 kB of stack for each level.
        #[inline(never)]
        fn descend(levels: usize) -> usize {
            let frame = std::hint::black_box([0_u8; 4096]);
            if levels == 0 {
                return 0;
            }
            1 + descend(levels - 1) + usize::from(std::hint::black_box(&frame)[0])
        }
        start_compiler_threads();
        start_compiler_threads();
        // At least 3 MB: more than the 2 MB that Rayon gives a thread by itself.
        let depths = rayon::broadcast(|_| descend(700));
        assert!(depths.iter().all(|depth| *depth == 700));
    }
}
