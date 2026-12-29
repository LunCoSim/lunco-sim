//! Background work wakes the host that waits for it.
//!
//! A host that must have a result before it can go on, such as an offline
//! recording that waits for terrain, sleeps here instead of running empty app
//! frames until the result is there. The signal only says that some work has
//! finished: the owner of the work still polls, checks and commits its result.

use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::task::{Context, Wake, Waker};
use std::time::Duration;

use bevy::tasks::Task;

/// Counts finished background work. A waiter names the count it saw before it
/// looked for results, so work that finishes between that look and the sleep
/// ends the sleep at once.
#[derive(Default)]
pub struct WorkSignal {
    finished: Mutex<u64>,
    raised: Condvar,
}

impl WorkSignal {
    /// How often the signal was raised. Read it before looking for results.
    pub fn count(&self) -> u64 {
        *self.finished.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Some background work has finished.
    pub fn raise(&self) {
        let mut finished = self.finished.lock().unwrap_or_else(PoisonError::into_inner);
        *finished = finished.wrapping_add(1);
        self.raised.notify_all();
    }

    /// Sleep until the count is no longer `seen`, at most for `limit`. True when
    /// work has finished. A window's event loop must never call this.
    pub fn wait_beyond(&self, seen: u64, limit: Duration) -> bool {
        let finished = self.finished.lock().unwrap_or_else(PoisonError::into_inner);
        let (finished, _) = self
            .raised
            .wait_timeout_while(finished, limit, |finished| *finished == seen)
            .unwrap_or_else(PoisonError::into_inner);
        *finished != seen
    }
}

impl Wake for WorkSignal {
    fn wake(self: Arc<Self>) {
        self.raise();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.raise();
    }
}

/// The signal of this process. The worker pools are process-wide too; a waiter
/// that is woken by work of another application only looks once more.
pub fn work_signal() -> &'static Arc<WorkSignal> {
    static SIGNAL: OnceLock<Arc<WorkSignal>> = OnceLock::new();
    SIGNAL.get_or_init(Arc::default)
}

/// The result of `task` if it has finished; otherwise its end will raise the
/// [`work_signal`].
pub fn poll_work<T>(task: &mut Task<T>) -> Option<T> {
    let waker = Waker::from(work_signal().clone());
    match std::future::Future::poll(std::pin::Pin::new(task), &mut Context::from_waker(&waker)) {
        std::task::Poll::Ready(result) => Some(result),
        std::task::Poll::Pending => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(30);

    #[test]
    fn a_signal_just_before_the_sleep_is_not_lost() {
        let signal = WorkSignal::default();
        let seen = signal.count();
        // The waiter has looked for results and found none; now one arrives.
        signal.raise();
        let began = Instant::now();
        assert!(signal.wait_beyond(seen, LONG));
        assert!(began.elapsed() < LONG / 2);
    }

    #[test]
    fn a_waiter_sleeps_until_the_signal_or_its_limit() {
        let signal = Arc::new(WorkSignal::default());
        let seen = signal.count();
        assert!(!signal.wait_beyond(seen, Duration::from_millis(5)));
        let worker = signal.clone();
        let raised = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            worker.raise();
        });
        assert!(signal.wait_beyond(seen, LONG));
        raised.join().unwrap();
    }

    #[test]
    fn a_task_that_was_polled_raises_the_signal_when_it_ends() {
        let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let (release, released) = crossbeam_channel::bounded::<()>(1);
        let mut task = pool.spawn(async move { released.recv().map(|()| 7) });
        assert!(poll_work(&mut task).is_none());
        let began = Instant::now();
        let mut seen = work_signal().count();
        release.send(()).unwrap();
        let result = loop {
            if let Some(result) = poll_work(&mut task) {
                break result;
            }
            assert!(work_signal().wait_beyond(seen, LONG) && began.elapsed() < LONG);
            seen = work_signal().count();
        };
        assert_eq!(result, Ok(7));
    }
}
