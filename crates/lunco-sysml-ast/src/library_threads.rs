//! The threads that analyse sources against the standard SysML library.
//!
//! A resolved library takes tens of megabytes and cannot move between threads,
//! so a thread that analyses owns a copy. One thread keeps its copy for the
//! life of the process. More threads start only while more analyses are waiting
//! than threads are free, and leave with their copies soon after.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Condvar, Mutex, PoisonError, mpsc};
use std::time::Duration;

/// Time an extra thread waits for more work. Sources of one Twin arrive one
/// after another, and a new thread has to resolve the library again.
const LINGER: Duration = Duration::from_secs(2);

type Job = Box<dyn FnOnce() + Send>;

struct State {
    jobs: VecDeque<Job>,
    idle: usize,
    kept: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    jobs: VecDeque::new(),
    idle: 0,
    kept: false,
});
static WORK: Condvar = Condvar::new();

/// Run `job` on a library thread and wait for its result. A panic in `job`
/// continues in the caller.
pub(crate) fn run<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, result) = mpsc::sync_channel(1);
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    state.jobs.push_back(Box::new(move || {
        let _ = send.send(catch_unwind(AssertUnwindSafe(job)));
    }));
    if state.idle >= state.jobs.len() {
        WORK.notify_one();
    } else {
        let keep = !std::mem::replace(&mut state.kept, true);
        std::thread::Builder::new()
            .name("sysml-library".into())
            .spawn(move || serve(keep))
            .expect("a SysML library thread starts");
    }
    drop(state);
    match result.recv().expect("a library thread answers every job") {
        Ok(value) => value,
        Err(panic) => resume_unwind(panic),
    }
}

fn serve(keep: bool) {
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if let Some(job) = state.jobs.pop_front() {
            drop(state);
            job();
            state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        state.idle += 1;
        let expired;
        (state, expired) = if keep {
            let state = WORK.wait(state).unwrap_or_else(PoisonError::into_inner);
            (state, false)
        } else {
            let (state, wait) = WORK
                .wait_timeout(state, LINGER)
                .unwrap_or_else(PoisonError::into_inner);
            (state, wait.timed_out())
        };
        state.idle -= 1;
        if expired && state.jobs.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn waiting_jobs_run_side_by_side_and_a_panic_reaches_its_caller() {
        // Each job waits for the other two, so all three need a thread at once.
        let together = Arc::new(Barrier::new(3));
        let callers: Vec<_> = (0..3)
            .map(|n| {
                let together = together.clone();
                std::thread::spawn(move || {
                    run(move || {
                        together.wait();
                        n
                    })
                })
            })
            .collect();
        let answers: Vec<_> = callers.into_iter().map(|c| c.join().unwrap()).collect();
        assert_eq!(answers, [0, 1, 2]);
        assert!(catch_unwind(|| run(|| panic!("refused"))).is_err());
        assert_eq!(run(|| 7), 7);
    }
}
