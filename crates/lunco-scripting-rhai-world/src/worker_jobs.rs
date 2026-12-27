//! Script work that runs off the UI thread and is collected by handle.
//!
//! A script starts the work and gets an integer handle at once; a later
//! callback polls the handle, which yields unit while pending and consumes the
//! result once. Each kind of work (`R`) has its own table and limits. A handle
//! belongs to the Twin that started it. Completed results that nobody polled
//! expire after two minutes.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use bevy::platform::time::Instant;
use bevy::prelude::{Resource, World};

/// How long an unpolled result is kept.
const EXPIRY: Duration = Duration::from_secs(120);

/// Limits of one kind of work.
pub(crate) struct JobLimits {
    /// What the work is called in errors, such as "HTTP request".
    pub(crate) noun: &'static str,
    /// The thread name of its workers.
    pub(crate) thread: &'static str,
    /// Most handles held at once, finished or not.
    pub(crate) outstanding: usize,
    /// Most workers running at once.
    pub(crate) workers: usize,
}

struct Job<R> {
    twin: u64,
    started: Instant,
    reply: Arc<Mutex<Option<R>>>,
}

impl<R> Job<R> {
    fn done(&self) -> bool {
        self.reply.lock().is_ok_and(|reply| reply.is_some())
    }
}

#[derive(Resource)]
pub(crate) struct Jobs<R: Send + Sync + 'static> {
    next: i64,
    pending: HashMap<i64, Job<R>>,
}

impl<R: Send + Sync + 'static> Default for Jobs<R> {
    fn default() -> Self {
        Self {
            next: 0,
            pending: HashMap::new(),
        }
    }
}

/// The Twin of the calling script. Worker jobs start and are collected only
/// from Twin-scoped presentation or operator callbacks, never from a fixed
/// simulation callback, whose outcome must not depend on I/O timing.
pub(crate) fn calling_twin(noun: &str) -> Result<u64, String> {
    use lunco_scripting_bridge_core as bridge;
    bridge::ensure_script_effect_allowed()?;
    let ctx = bridge::execution_context();
    if ctx.clock == lunco_core::RuntimeClock::Simulation {
        return Err(format!(
            "{noun} requires a presentation or operator callback"
        ));
    }
    ctx.target_twin()
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{noun} requires a Twin-scoped invocation"))
}

/// Run `work` on a worker thread for `twin` and return its handle. A browser
/// page has no threads to run it on.
#[allow(clippy::disallowed_methods, reason = "a page is refused above")]
pub(crate) fn start<R: Send + Sync + 'static>(
    world: &mut World,
    twin: u64,
    limits: &JobLimits,
    work: impl FnOnce() -> R + Send + 'static,
) -> Result<i64, String> {
    if cfg!(target_arch = "wasm32") {
        return Err(format!("A {} needs the desktop app", limits.noun));
    }
    let mut jobs = world.get_resource_or_init::<Jobs<R>>();
    jobs.pending
        .retain(|_, job| job.started.elapsed() < EXPIRY || !job.done());
    if jobs.pending.len() >= limits.outstanding {
        return Err(format!("Too many outstanding {}s", limits.noun));
    }
    let running = jobs.pending.values().filter(|job| !job.done()).count();
    if running >= limits.workers {
        return Err(format!("{} workers are busy", limits.noun));
    }
    let reply = Arc::new(Mutex::new(None));
    let worker = Arc::clone(&reply);
    std::thread::Builder::new()
        .name(limits.thread.into())
        .spawn(move || {
            let result = work();
            if let Ok(mut slot) = worker.lock() {
                *slot = Some(result);
            }
        })
        .map_err(|_| format!("Could not start a {} worker", limits.noun))?;
    jobs.next += 1;
    let id = jobs.next;
    jobs.pending.insert(
        id,
        Job {
            twin,
            started: Instant::now(),
            reply,
        },
    );
    Ok(id)
}

/// The result of handle `id` of `twin`, consumed: `None` while pending.
pub(crate) fn take<R: Send + Sync + 'static>(
    world: &mut World,
    twin: u64,
    id: i64,
    limits: &JobLimits,
) -> Result<Option<R>, String> {
    let unknown = || format!("Unknown or expired {}", limits.noun);
    let mut jobs = world.get_resource_mut::<Jobs<R>>().ok_or_else(unknown)?;
    let job = jobs
        .pending
        .get(&id)
        .filter(|job| job.twin == twin)
        .ok_or_else(unknown)?;
    let Some(result) = job.reply.lock().ok().and_then(|mut slot| slot.take()) else {
        return Ok(None);
    };
    jobs.pending.remove(&id);
    Ok(Some(result))
}
