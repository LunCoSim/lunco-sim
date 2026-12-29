//! Start an application in a page: run what a desktop program has done for it
//! before `main`, and bring the engine's text sources.
//!
//! Policies, tool libraries and the Modelica library are read synchronously
//! while the application is built. A page has no files to read, so it fetches
//! them first and hands them to the storage layer.

use std::collections::BTreeMap;
use std::path::PathBuf;

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// Shows the reason on the page's loading screen (`lunco-boot.js`).
    #[wasm_bindgen(catch, js_namespace = window, js_name = __lc_app_failed)]
    fn show_start_failure(reason: &str) -> Result<(), JsValue>;
}

unsafe extern "C" {
    /// Synthesized by the linker: runs every constructor of the module.
    fn __wasm_call_ctors();
}

/// Fetch the engine's sources, then run the application. When they cannot be
/// fetched the application does not start, and the page says why.
pub fn start_with_engine_sources(run: impl FnOnce() + 'static) {
    // The hook and Twin-setting declarations of every crate register themselves
    // in constructors, which a page runs only when asked.
    // SAFETY: the page starts the module once, before anything reads what the
    // constructors set, and `inventory`'s constructors may run again.
    unsafe { __wasm_call_ctors() };
    wasm_bindgen_futures::spawn_local(async move {
        match install_engine_sources().await {
            Ok(()) => run(),
            Err(reason) => {
                show_failure(&format!("The application files cannot be loaded: {reason}"))
            }
        }
    });
}

/// Show on the page why the application cannot run.
pub fn show_failure(reason: &str) {
    if show_start_failure(reason).is_err() {
        wasm_bindgen::throw_str(reason);
    }
}

async fn install_engine_sources() -> Result<(), String> {
    let url = lunco_assets_core::engine_sources_url();
    let settings = lunco_settings::load_section_from_disk::<lunco_settings::DownloadSettings>();
    let bytes = lunco_assets_core::web_fetch::network_fetch_uncached(&url, &settings).await?;
    let sources: BTreeMap<String, String> =
        serde_json::from_slice(&bytes).map_err(|error| format!("{url}: {error}"))?;
    let root = PathBuf::from(lunco_assets_core::lunco_source::ASSETS_DIR_NAME);
    lunco_storage::install_shipped_files(
        sources
            .into_iter()
            .map(|(path, text)| (root.join(path), text.into_bytes())),
    )
    .map_err(|error| format!("{url}: {error}"))
}
