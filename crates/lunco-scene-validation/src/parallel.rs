//! Independent file checks of one Twin, side by side.

use std::num::NonZero;

/// A usual scene takes about 100 MB while it is checked and a scene of a whole
/// settlement about 500 MB, so the count of checks at one time also bounds the
/// memory of a Twin validation.
const MAX_WORKERS: usize = 16;

/// A task pool has small stacks. Composition and the lint policy recurse as deep
/// here as on the main thread.
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// Run `check` for every item and return the results in the order of the items,
/// whichever check finishes first.
pub(crate) fn map<I: Sync, R: Send + 'static>(
    items: &[I],
    check: impl Fn(&I) -> R + Sync,
) -> Vec<R> {
    let processors = std::thread::available_parallelism().map_or(1, NonZero::get);
    let workers = processors.min(MAX_WORKERS).min(items.len());
    if workers < 2 {
        return items.iter().map(check).collect();
    }
    let check = &check;
    bevy::tasks::TaskPoolBuilder::new()
        .num_threads(workers)
        .stack_size(STACK_BYTES)
        .thread_name("validate".to_owned())
        .build()
        .scope(|scope| {
            for item in items {
                scope.spawn(async move { check(item) });
            }
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_keep_the_order_of_the_items() {
        let items = (0..64_u64).collect::<Vec<_>>();
        let results = super::map(&items, |item| {
            std::thread::sleep(std::time::Duration::from_micros((64 - item) * 20));
            item * 2
        });
        assert_eq!(results, (0..64).map(|item| item * 2).collect::<Vec<_>>());
    }
}
