//! Shared web-frontend boot library for LunCoSim wasm apps.
//!
//! Two halves of one concern: one loading screen from the first byte until
//! the user can act in the scene:
//!
//!   - **Browser side** — `web/lunco-boot.{js,css}` (shipped as static
//!     assets, copied into every `dist/<app>/` by `scripts/build_web.sh`).
//!     `lunco-boot.js` exports `boot({ init, wasmUrl, wasmSize, title, start })`:
//!     it shows the loading screen, streams the wasm download with its
//!     progress, forces `Content-Type: application/wasm` for
//!     streaming compile, calls the bundle's `init()`, and shows
//!     errors. `lunco-start.js` opens the first scene and shows its steps. A per-app `index.html` is reduced to a ~15-line config
//!     call. `lunco-boot.css` carries the loader styles, the `#bevy`
//!     focus-ring fix, and the dark backdrop — themeable via the
//!     `--lc-accent` / `--lc-backdrop` CSS variables.
//!     It also exports `mountRhaiTool`, the browser-only HTML/CSS/Rhai tool
//!     host, which routes explicit HTML actions through `lunco_rhai`.
//!   - **Rust side** — [`WebReadyPlugin`] (this file). After Bevy paints
//!     its first egui frame it calls `window.__lc_app_ready()`: the
//!     application answers API requests, so `boot` opens the first scene and
//!     then fades the loading screen out. `picture_resolution` lowers the
//!     resolution of the canvas where that makes slow frames faster.
//!
//! Any LunCoSim wasm binary calls `app.add_plugins(WebReadyPlugin)`. On
//! native the plugin adds nothing, so the same line compiles everywhere.

use bevy::prelude::*;

#[cfg(any(target_arch = "wasm32", test))]
mod picture_resolution;

/// Tells the HTML loading screen that the app answers, by calling
/// the page's `window.__lc_app_ready()` hook (defined in `lunco-boot.js`).
/// No-op on native targets.
pub struct WebReadyPlugin;

impl Plugin for WebReadyPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(target_arch = "wasm32")]
        {
            app.add_systems(Update, signal_ready_once_painted);
            picture_resolution::install(app);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = app;
    }
}

/// Wait two `Update` frames so the first egui frame has been queued and
/// (likely) painted, then call `window.__lc_app_ready()` exactly once.
/// Subsequent frames early-return in O(1).
#[cfg(target_arch = "wasm32")]
fn signal_ready_once_painted(mut frame: Local<u32>) {
    use wasm_bindgen::JsCast;
    *frame += 1;
    if *frame != 2 {
        return;
    }
    let Some(win) = web_sys::window() else { return };
    let Ok(fnval) = js_sys::Reflect::get(&win, &"__lc_app_ready".into()) else {
        return;
    };
    let Ok(func) = fnval.dyn_into::<js_sys::Function>() else {
        return;
    };
    let _ = func.call0(&win.into());
}
