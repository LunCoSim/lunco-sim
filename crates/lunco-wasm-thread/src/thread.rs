//! A Web Worker that runs a closure of this module on this memory.

use std::time::Duration;

use js_sys::{Object, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{ErrorEvent, MessageEvent, Worker, WorkerOptions, WorkerType};
use web_time::Instant;

type Work = Box<dyn FnOnce() + Send>;

/// The script of a thread, beside the page (`crates/lunco-web/web`).
const THREAD_SCRIPT: &str = "./lunco-thread.js";

/// Longest sleep between two turns of a thread's event loop. A browser rounds
/// its timers up to 4 ms, too coarse to pace a simulation step.
const LONGEST_SLEEP: Duration = Duration::from_millis(1);

#[wasm_bindgen(inline_js = "
    const turns = new MessageChannel();
    let resume = null;
    turns.port1.onmessage = () => { const next = resume; resume = null; next(); };
    export function next_turn() {
        return new Promise((resolve) => { resume = resolve; turns.port2.postMessage(0); });
    }
    export function post_work_to_page(work) { self.postMessage({ work }); }
    export function page_bundle() { return window.__lc_bundle_url; }
    export function page_journal() { return window.__lc_journal_page; }
")]
extern "C" {
    /// Resolves after the events that already wait for this thread.
    fn next_turn() -> js_sys::Promise;
    fn post_work_to_page(work: usize);
    /// The address of this module's JavaScript, which `boot` leaves here.
    fn page_bundle() -> JsValue;
    /// The mark under which the page collects the console messages of its threads.
    fn page_journal() -> JsValue;
}

/// A running thread. Dropping it ends the thread wherever it is, without
/// running its destructors.
pub struct Thread {
    worker: Worker,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_error: Closure<dyn FnMut(ErrorEvent)>,
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.worker.set_onmessage(None);
        self.worker.set_onerror(None);
        self.worker.terminate();
    }
}

fn into_address(work: Work) -> usize {
    Box::into_raw(Box::new(work)) as usize
}

/// # Safety
///
/// `address` comes from [`into_address`] and is taken once.
unsafe fn from_address(address: usize) -> Work {
    // SAFETY: the caller's contract.
    *unsafe { Box::from_raw(address as *mut Work) }
}

/// Start a thread named `name` with a stack of `stack_bytes` and run `entry` on
/// it. `entry` returns to the thread's event loop; what must go on later is
/// a future it spawns there. `failed` hears on the page why a thread could not
/// start, or that it stopped with an error.
///
/// Call it on the page.
pub fn spawn(
    name: &str,
    stack_bytes: u32,
    entry: impl FnOnce() + Send + 'static,
    failed: impl Fn(String) + 'static,
) -> Result<Thread, JsValue> {
    crate::page::publish_url();
    let options = WorkerOptions::new();
    options.set_type(WorkerType::Module);
    options.set_name(name);
    let worker = Worker::new_with_options(THREAD_SCRIPT, &options)?;
    let failed = std::rc::Rc::new(failed);

    let on_failed = failed.clone();
    let on_message = Closure::wrap(Box::new(move |event: MessageEvent| {
        let data = event.data();
        let field = |name: &str| Reflect::get(&data, &name.into()).unwrap_or(JsValue::UNDEFINED);
        if let Some(work) = field("work").as_f64() {
            // SAFETY: `post_to_page` made the address and posts it once.
            let work = unsafe { from_address(work as usize) };
            work();
        } else if let Some(reason) = field("failed").as_string() {
            on_failed(reason);
        }
    }) as Box<dyn FnMut(MessageEvent)>);
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    let on_error =
        Closure::wrap(Box::new(move |event: ErrorEvent| failed(event.message()))
            as Box<dyn FnMut(ErrorEvent)>);
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let start = Object::new();
    let set = |name: &str, value: &JsValue| Reflect::set(&start, &name.into(), value);
    set("bundle", &page_bundle())?;
    set("journal", &page_journal())?;
    set("module", &wasm_bindgen::module())?;
    set("memory", &wasm_bindgen::memory())?;
    set("stackBytes", &stack_bytes.into())?;
    let entry = into_address(Box::new(entry));
    set("entry", &entry.into())?;
    if let Err(error) = worker.post_message(&start) {
        // SAFETY: the thread did not get the address.
        drop(unsafe { from_address(entry) });
        return Err(error);
    }
    Ok(Thread {
        worker,
        _on_message: on_message,
        _on_error: on_error,
    })
}

/// The first call of a new thread, from `lunco-thread.js`.
#[wasm_bindgen]
#[allow(unreachable_pub, reason = "wasm-bindgen exports public functions only")]
pub fn lunco_thread_main(entry: usize) {
    crate::wait::allow_sleep();
    // SAFETY: `spawn` made the address and this thread's script passes it once.
    let entry = unsafe { from_address(entry) };
    entry();
}

pub(crate) fn post_to_page(work: Work) {
    post_work_to_page(into_address(work));
}

/// Serve this thread's events until `deadline`, at least once. Between two
/// turns of the event loop the thread sleeps.
pub async fn pause(deadline: Instant) {
    loop {
        // The promise of a turn is always kept.
        let _ = JsFuture::from(next_turn()).await;
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        if !crate::page::is_page() {
            std::thread::park_timeout(left.min(LONGEST_SLEEP));
        }
    }
}
