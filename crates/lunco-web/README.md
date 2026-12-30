# lunco-web

Shared **web-frontend boot and tool-host** library for LunCoSim wasm apps.

Two halves of one concern: one loading screen from the first byte until the user
can act in the scene:

- **Browser side** — `web/lunco-boot.{js,css}` (static assets, copied into every
  `dist/<app>/` by `scripts/build_web.sh`). `lunco-boot.js` exports
  `boot({ init, bundleUrl, wasmUrl, wasmSize, early, workerWasmUrl, picture,
  title, start })`: it shows the loading screen, streams the wasm download with its
  progress, forces `Content-Type: application/wasm` for streaming compile and calls
  the bundle's `init()`. The files of `early` download alongside the wasm, because
  the application asks for them first; the worker's wasm downloads once the scene
  is on the screen. `picture` shows the scene behind the steps. The time left is
  that of the download plus the time the last visit took from there to the scene.
  A failure (no WebGL 2, a panic) takes the place of the progress with
  its reason, a button, and details to copy: `lunco-journal.js` keeps the recent
  console messages of the page and its threads, the frame rate, the memory and
  the graphics card. A page that loses its graphics starts again by itself,
  which brings it back to the running simulation of its server; a second loss
  within two minutes is shown as a failure. A per-app `index.html` reduces to a
  ~15-line config call. `lunco-start.js` is the `start` of the shared template: it
  joins the server or loads the scene of `scenes.json` and shows the steps
  (connecting, loading, preparing n of m models, drawing) from `NetworkStatus` and
  `GetReadiness`. `lunco-boot.css` carries the loader styles, the `#bevy`
  focus-ring fix, and the dark backdrop — themeable via `--lc-accent` /
  `--lc-backdrop` CSS variables. `bundleUrl` is the script that the threads of the
  page load too. A page with threads needs cross-origin isolation
  (`Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy:
  require-corp`); without it the loader says so in place of the application.
- **HTML/CSS/Rhai tools** — `mountRhaiTool({ htmlUrl, cssUrl, root })` mounts a
  trusted HTML fragment and binds its explicit `data-rhai` actions or
  `<script type="application/rhai" data-target="...">` blocks to the existing
  `lunco_rhai` wasm bridge. The page remains presentation; command authority
  stays in the typed engine command bus. The generated page exposes this as
  `window.lunco_mount_rhai_tool` after importing the boot module.
- **Rust side** — **`WebReadyPlugin`** (this crate). After Bevy paints its first
  egui frame it calls `window.__lc_app_ready()`: the application answers API
  requests, so `boot` runs `start` and then fades the loading screen out. Then
  `picture_resolution` follows the frame rate: it draws the 3D scene with 100, 85,
  70, 60 or 50% of the screen's pixels per side and enlarges it, while the
  interface keeps the resolution of the screen. A lower step stays only if the
  frames become faster; a higher one that is slow is tried again after two
  minutes, four, eight. A dense screen begins at 70%. `PictureResolutionLimits`
  holds the numbers, and Bevy's `CameraPictureScale` does the drawing.

## Usage

```rust
app.add_plugins(lunco_web::WebReadyPlugin);
```

On native the plugin adds nothing (the `__lc_app_ready` call is a no-op), so the
same line compiles on every target.

## HTML + CSS + Rhai

The browser host can mount a tool bundle after the wasm app is ready:

```js
const tool = await window.lunco_mount_rhai_tool({
    htmlUrl: './tools/rover.html',
    cssUrl: './tools/rover.css',
    root: '#tool-dock',
});
```

The HTML fragment may use a short action attribute:

```html
<button data-rhai="pause()">Pause</button>
<output data-rhai-status></output>
```

For multi-line behavior, use an explicit Rhai script block:

```html
<button id="reset">Reset</button>
<script type="application/rhai" data-target="#reset" data-event="click">
restart_scene()
</script>
```

`mountRhaiTool` returns `dispose()` so a tool can be replaced without leaving
event listeners or styles behind. This surface is browser-only: it is real
HTML in the page. HTML panels that work on desktop and in the browser are runtime
UI surfaces ([`runtime-authored-ui.md`](../../docs/architecture/runtime-authored-ui.md)).
