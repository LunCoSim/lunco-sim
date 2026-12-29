//! What only the page has, for every thread of the module.

use std::cell::OnceCell;
use std::sync::OnceLock;

/// The page's address, kept for the threads it starts.
static PAGE_URL: OnceLock<String> = OnceLock::new();

/// Whether this code runs on the page itself, which has the document, the
/// address and the local storage.
pub fn is_page() -> bool {
    thread_local! {
        static IS_PAGE: OnceCell<bool> = const { OnceCell::new() };
    }
    IS_PAGE.with(|is_page| *is_page.get_or_init(|| web_sys::window().is_some()))
}

/// The address of the page, with its query and fragment.
pub fn page_url() -> Option<String> {
    if let Some(window) = web_sys::window() {
        return window.location().href().ok();
    }
    PAGE_URL.get().cloned()
}

/// Give the page's address to the threads it starts.
#[cfg(target_feature = "atomics")]
pub(crate) fn publish_url() {
    if let Some(url) = page_url() {
        let _ = PAGE_URL.set(url);
    }
}

/// How many logical processors the browser reports, at least one.
pub fn processor_count() -> usize {
    js_sys::Reflect::get(&js_sys::global(), &"navigator".into())
        .and_then(|navigator| js_sys::Reflect::get(&navigator, &"hardwareConcurrency".into()))
        .ok()
        .and_then(|count| count.as_f64())
        .filter(|count| count.is_finite() && *count >= 1.0)
        .map_or(1, |count| count as usize)
}

/// Run `work` on the page: at once when this is the page, otherwise in the
/// page's next turn, in the order of the calls.
pub fn run_on_page(work: impl FnOnce() + Send + 'static) {
    if is_page() {
        work();
        return;
    }
    #[cfg(target_feature = "atomics")]
    crate::thread::post_to_page(Box::new(work));
    // A module of its own (a companion worker) has no page to hand work to.
    #[cfg(not(target_feature = "atomics"))]
    wasm_bindgen::throw_str("a companion worker has no page");
}
