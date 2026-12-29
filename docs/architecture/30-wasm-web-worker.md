# 30 — Wasm Web Worker (off-thread Modelica)

> Status: Active · Audience: contributors on the web/wasm build, worker runtime, and deploy

How the browser build keeps the UI responsive while rumoca compiles a model.

## Why

A compile takes seconds, so the Modelica worker runs in a dedicated Web Worker.
(The simulation of the LunCoSim page has a thread too, on the page's own memory:
see [63](63-simulation-thread-ownership.md).) Native already
has the same ownership boundary — `lunco_modelica_worker::worker::modelica_worker` on a
`std::thread` exchanging crossbeam messages — and the web transport mirrors
that boundary without nightly Rust, atomics, or `SharedArrayBuffer`.

The chosen approach: a **second wasm bundle running in a Web Worker**.
Same code, separate JS thread, separate wasm linear memory. Bevy systems
keep talking to the same `ModelicaChannels` resource; the only change is
a transport layer that bridges the channels to the worker over
`postMessage`.

## Lifecycle

```
┌─────────────────────────────────────────┐         ┌─────────────────────────────┐
│ Main page (lunica bundle)           │         │ Worker (lunica_worker)      │
│ ─────────────────────────────────────── │         │ ─────────────────────────── │
│ Bevy app, egui UI, source fetcher       │         │ no Bevy app                 │
│ ModelicaChannels (crossbeam)            │         │ ModelicaWorkerState          │
│   tx_cmd ──┐                            │         │ ModelicaCompiler (lazy)      │
│   rx_res ◄─┤                            │         │                             │
│            │                            │         │                             │
│  pump_commands_to_worker  ──postMessage─►  ──────►  onmessage:                  │
│       (Update system)        bincode    │         │   WireMessage::Command   →  │
│                                         │         │     process_worker_command   │
│                              postMessage             ◄── Vec<ModelicaResult>    │
│  worker.onmessage ◄──────────  bincode  │         │   WireMessage::Ping      → │
│      → tx_res.send(result)              │         │     pong via WireResult::Log│
└─────────────────────────────────────────┘         └─────────────────────────────┘
```

1. **Page boot.** Main wasm runs `lunica`'s `wasm_bindgen(start) run()`.
   The Modelica UI facade adds the Modelica document/runtime core and execution
   plugins. The compiler host is shared by the worker package. The
   execution plugin creates two crossbeam channels (cmd, res), stores
   them on `ModelicaChannels`, and registers the `tx_res` / `tx_cmd` handles
   with `lunco_modelica_execution::worker_transport::register_result_sender` /
   `register_command_sender` so JS-side bridges can reach them.
2. **Worker spawn.** The start of a scene load, or the first Modelica compile,
   document parse, or fast run calls `lunco_modelica_execution::worker_transport::ensure_pool_spawned`, which constructs a
   `web_sys::Worker` of `type=module`, attaches an
   `onmessage` closure that decodes `WireResult` and pushes `Result` into
   `tx_res` and `Log` lines into `bevy::log::info!("[worker] …")`, and
   stashes the worker pool in the transport owner. The worker JS
   bundle is loaded via the **bootstrap adapter** (see "Bootstrap" below).
   The page's boot loader fetches the worker's wasm into the browser's cache as
   soon as the application itself has arrived, so the pool does not wait for a
   download.
3. **Worker init.** Inside the Worker, `lunco-modelica-execution/src/bin/lunica_worker.rs::run()` runs
   under `wasm_bindgen(start)`. It installs `self.onmessage`, posts back
   `WireResult::Log("ready")`, and parks.
4. **Source-library handoff.** A page fetches the Modelica Standard Library only
   when a model or a person asks for it (`WebLibraryPlugin` in
   `lunco-modelica-assets`); `manifests/modelica.toml` names what it provides.
   A compile waits for the library only once that fetch has started. The main page's source-library fetcher keeps the downloaded
   `parsed-*.bin.zst` or `sources-*.tar.zst` bytes compressed and gives them to
   `source_library::drain_library_load_slot`. The transport posts the compressed parsed
   bundle to the worker as `InstallParsedLibraryCompressed`; the worker owns
   decompression, bincode deserialization, and installation into its own
   `GLOBAL_PARSED_SOURCE_BUNDLE`. The primary worker transfers raw decoded bincode bytes
   back only so the page can build its separate resolution/autocomplete index
   with chunked deserialization; the page never parses the source archive
   as a runtime substitute.
5. **Compile / Step / etc.** Bevy systems send `ModelicaCommand` via
   `channels.tx` exactly as on native. Each `Update` tick,
   `lunco_modelica_execution::worker_transport::pump_commands_to_worker` drains `channels.rx_cmd`,
   wraps each command in `WireMessage::Command(...)`, bincode-encodes,
   `worker.post_message(...)`. If the worker is unavailable, each command
   receives an explicit lifecycle failure; simulation is never run on the page
   thread and commands never remain queued indefinitely.
   A live model stays in one worker, its home, because its compiled artifact and
   its solver are there. `ModelHomes` places a model on the worker with the
   least model source when it is first prepared or compiled, and every later
   command of the entity goes to that worker. In a pool of three or more the
   last worker takes no live models, so a Fast Run stalls none. Worker 0, the
   primary, solves coupled initial equations and answers for source roots. The
   other hosts load the same roots (`ReplicateSourceRoot`) and report only a
   failure; a worker that lacks a root, or was started again, takes no more
   models, and a model that must move is compiled again on another one.
   `library_revision` is made from the content of the roots, so it is the same
   in every worker.
6. **Worker dispatch.** Worker `onmessage` decodes the envelope:
   - `Command(cmd)` → `lunco_modelica_worker::worker::process_worker_command(state, cmd, |r| post_result(r))`.
     This is the single wasm command-dispatch path.
     `catch_unwind` wraps the call so a panic surfaces as
     `WireResult::Log("PANIC during {label}: {msg}")` instead of silent death.
   - `InstallParsedLibraryCompressed(bytes)` → worker-owned decompress, deserialize,
     and `source_library::install_global_parsed_source_bundle_pub(parsed)`.
   - `InstallLibraryIndexFromSource(bytes)` → worker-owned editor-index decode,
     sent back in bounded metadata chunks.
   - `Ping(tag)` → `WireResult::Log("pong: {tag} (source_docs={})")`.

Source-root preparation and parsing also stay in the Modelica Web Worker. Its
load acknowledgement carries the parsed documents from the exact accepted
snapshot to the authoring mirror, so the page does not parse the same files a
second time. The mirror operation retains a shared admission permit and the
source-root lease. If admission is full or a prior mirror still owns that
root's commit gate, the response remains ordered at the head of the page-side
response backlog until shared capacity or source-operation revisions change;
the operation revision is sampled before each nonblocking lock attempt so a
release between contention and deferral cannot be missed. Gate releases advance
that revision even when an operation is stale or already retired; reservations
also advance it. Response handling never waits for the mirror lock. The
authoring-session commit still runs as a cooperative task on the page thread
because the Rumoca authoring session is page-owned. Moving that session and its
readers to the Modelica Web Worker remains TODO; admission limits concurrent
ownership but does not move this commit off-thread.
7. **Result fan-in.** Worker posts each `WireResult` back. Main's
   `onmessage` decodes:
   - `Result(r)` → `tx_res.send(r)` — picked up by the existing
     `lunco_modelica_worker::worker::handle_modelica_responses` system.
   - `Log(line)` → `bevy::log::info!("[worker] {line}")` — surfaces in
     the page Console panel. Web Workers have a separate console context
     that page DevTools can't see, so without this any worker activity
     would be invisible.

## Wire types (`worker_transport`)

```rust
pub enum WireMessage {
    Command(ModelicaCommand),
    ReplicateSourceRoot(ModelicaCommand),
    InstallParsedLibraryCompressed { bytes: Vec<u8>, provide_to_main: bool },
    InstallLibraryIndexFromSource { bytes: Vec<u8> },
    ParseDocument { /* document identity, generation, URI, source */ },
    RunFast { /* run identity and simulation inputs */ },
    CancelRun { /* run identity */ },
    Ping(String),
}
pub enum WireResult {
    Result(ModelicaResult),
    SourceRootReplicaFailed { error: String },
    LibraryReady { docs: usize },
    LibraryFailed { error: String },
    LibraryIndexChunk { /* bounded metadata */ },
    LibraryIndexFailed { error: String },
    ParseDocumentDone { /* document identity and AST */ },
    RunUpdate { /* run identity and update */ },
    Log(String),
}
```

Document parse envelopes carry the spawn generation, recovered AST, and
located diagnostics. The bridge queues one typed syntax result through the
Modelica engine's FIFO; the shared generation-checked drain installs the
document and emits its class changes. Prepared source-library ASTs use the
same drain. The page still makes the session's owned AST copy at this
transport boundary; native parse workers make that copy off-thread.

`ModelicaCommand` and `ModelicaResult` derive `Serialize`/`Deserialize`.
Native and browser workers return the same ordered per-step observations.
The response owner validates and commits each result before the shared telemetry
projection retains it in `SignalRegistry`'s chunked histories. Worker execution
does not maintain a second plot-history store.

## Cross-platform footprint

Native unchanged. The serde derives are no-ops at runtime.
`lunco-modelica-execution/src/worker_transport.rs` and
`lunco-modelica-execution/src/bin/lunica_worker.rs` are
`#![cfg(target_arch = "wasm32")]` end-to-end. The wasm worker owns the
`ModelicaWorkerState` and dispatches through
`lunco_modelica_worker::worker::process_worker_command`;
`lunco-modelica-runner` receives the worker's Fast Run callbacks through the
typed transport registration installed by the execution host;
there is no main-thread Modelica fallback. The native
`lunco_modelica_worker::worker::modelica_worker` loop
keeps its native dispatch and ownership of `SimulationSession` values.

## Build (`scripts/build_web.sh build lunica`)

The workbench (`lunco-modelica-ui`, features `api,ui`) and its Modelica worker
(`lunco-modelica-execution`, binary `lunica_worker`) use separate Cargo builds
and `wasm-bindgen` passes. LunCoSim selects `api-transport,networking,ui` and
stages the same Modelica worker plus the DEM worker (`lunco-terrain-bake`).
Both browser applications omit native `transport-http`; the target-selected
API bridge supplies browser transport. Desktop file watching is enabled only
in native Bevy dependencies of `lunco-luncosim-ui`.

```
target/wasm32-unknown-unknown/web-release/lunica.wasm
                                        /lunica_worker.wasm

target/web/lunica/{lunica.js, lunica_bg.wasm, …}
target/web/lunica_worker/{lunica_worker.js, lunica_worker_bg.wasm, …}

dist/lunica/
├── index.html             ← imports & calls init('lunica.js')
├── lunica.js, …       ← main bundle
├── library/               ← parsed source-library artefacts
└── worker/
    ├── lunica_worker.js, …  ← worker bundle (wasm-bindgen output)
    └── worker_bootstrap.js  ← `import init; await init();`  ← REQUIRED
```

`RUSTFLAGS='--cfg=web_sys_unstable_apis --cfg=getrandom_backend="wasm_js"'` is used for all browser bins
(wgpu's WebGPU bindings and `web_sys::DedicatedWorkerGlobalScope` are
gated on it).

### Bootstrap

`wasm-bindgen --target web` produces an ES module that *exports* `init`
without auto-running. When the main page does
`new Worker('./worker/lunica_worker.js', { type: 'module' })`, the browser
loads the JS but module-level code only declares imports/exports — `init`
is never called, `wasm_bindgen(start)` never fires, the worker silently
stays without an `onmessage` handler. Every command sent to it queues
forever.

The required entry point is a tiny adapter:

```js
// dist/lunica/worker/worker_bootstrap.js
import init from './lunica_worker.js';
await init();
```

`lunco_modelica_execution::worker_transport::install_worker` points at `worker_bootstrap.js`, not
`lunica_worker.js`. This is the single most important file in the whole
pipeline; without it nothing else works.

## Dev bridges (JS-callable)

`web/index.html` re-exports two `#[wasm_bindgen]` functions on `window`
so DevTools can drive the pipeline without going through canvas clicks
(synthetic mouse events don't reach egui reliably on web — winit listens
for trusted events only):

```js
// In Console:
__lc_test_worker_ping('hello')          // → [worker] pong: hello (source_docs=2670)
__lc_test_dispatch_compile('Osc', src)  // fires ModelicaCommand::Compile
                                        //  with Entity::PLACEHOLDER
```

`__lc_test_dispatch_compile` posts via `COMMAND_TX.send(...)` directly,
so the result still flows through `pump_commands_to_worker → worker →
handle_modelica_responses` like a real UI command. Useful for autonomous
test loops.

## Performance notes

| Phase                                      | Cost (cold)  | Notes                                              |
|--------------------------------------------|--------------|----------------------------------------------------|
| Worker wasm download + instantiate         | ~1–2 s       | parallel with main wasm                            |
| Source bundle post                       | ≈0           | compressed bytes are transferred to the worker    |
| Source decompress + bincode deserialize worker | ~0.5 s  | off-thread, doesn't block UI                      |
| Source chunked deserialize on main       | bounded      | resolution index only; no decompress/untar/parse  |
| Compile `Osc` (no external source)       | 0.07 s       | round-trip including pump + post + decode         |
| Compile `AnnotatedRocketStage` (source dependencies) | ~3.4 s | round-trip; native equivalent ~2 s                 |
| Step                                       | ~50 µs RT    | post + structuredClone of small payload           |

Per-Step roundtrip is dominated by JS event-loop scheduling, not
serde. At 60 Hz that's ~0.3 % main-thread overhead.

## Memory

Two wasm linear memories share the page. The worker bundle is ~13 MB
compressed (28 MB wasm). The worker
owns one installed parsed source bundle. The page also receives the worker's
decoded bincode bytes and incrementally deserializes a separate copy for
resolution/autocomplete, because wasm memories cannot be shared. Compressed
source and parsed bundles remain compressed until the worker takes ownership;
there is no page-thread untar/parse/decompression fallback.

## Failure modes & diagnostics

| Symptom                                     | Cause                                         | Where to look                                                       |
|---------------------------------------------|-----------------------------------------------|---------------------------------------------------------------------|
| Compile spinner forever, no `[worker]` logs | Worker bundle didn't init                     | Missing/broken `worker_bootstrap.js`                                |
| `[worker] PANIC during Compile X: ...`      | rumoca panic inside worker                    | Surfaced via `catch_unwind` + `WireResult::Log`                    |
| `Simulation worker crashed and restarted`   | Result with `Entity::PLACEHOLDER` (test path) | Cosmetic; only fires from `__lc_test_dispatch_compile`              |
| `[worker_transport] post_message failed`    | Worker died, browser refused message          | Browser DevTools → Application → Service Workers / Workers panel    |
| UI stutters during source-library install  | Main-side chunked AST deserialization        | `source_library::drive_library_main_decode`; no page-thread parse/decompress |

The worker's own `web_sys::console::log_1` lines (e.g. `[lunica_worker]
starting`) DO appear in the page console in Chrome — Chrome merges
worker stdout/stderr into the main page Console panel. Other browsers
may not; `WireResult::Log` is the portable channel.

## Worker-unavailable behavior

If `install_worker` fails, or a post to the worker is rejected, the transport
drains the affected command tickets into explicit lifecycle failures. The UI
can report that the Modelica worker is unavailable and the user can reload the
web application. No command is silently retained, and no Modelica compile or
step runs on the page thread.

## What's NOT solved

- **Single-page source clone.** Worker fetches its own source bundle would eliminate
  the main-side serialise + transfer entirely, at the cost of two
  network requests. Worth doing later.
- **Worker lifecycle on page reload.** Browser disposes the worker on
  navigate; we re-init from scratch every load. Could persist via
  `SharedWorker` but YAGNI.
- **Cancel mid-compile.** No way to interrupt a compile in flight. Same
  as native today.
- **Worker bundle size.** The worker is built from `lunco-modelica-execution`,
  which composes the headless compiler and worker without linking the workbench
  UI graph.
  Further size work should target the worker package's actual Rumoca/source
  closure and keep the execution host limited to transport adapters.

## Prerequisites

```bash
# Required: wasm32 target
rustup target add wasm32-unknown-unknown

# The build script installs the wasm-bindgen CLI itself, in .cargo-bin, in the
# version that Cargo.lock names.

# `serve` needs python3. It sends the isolation headers that a page with threads
# needs, as the deploy's nginx does.
```

## Browser clock ownership

Browser timers require a browser-capable monotonic clock such as
`web_time::Instant`; executing `std::time::Instant::now()` on
`wasm32-unknown-unknown` panics even when compilation succeeds. Clock and
source-root loading implementations remain with their maintained owners.
Browser builds consume the pinned Rumoca workspace dependencies and the
single immutable dependency revision selected by the root manifest and lockfile.

## Building & running

```bash
# Build wasm + bindings (writes dist/<bin>/)
./scripts/build_web.sh build lunica

# Serve locally
./scripts/build_web.sh serve lunica
# Open http://localhost:8080/index.html
```

Manual equivalent of the build of `lunica`, which has no threads. The page of
`luncosim` needs the shared-memory options and the `page_thread_waits` step that
`build_web.sh` adds:

```bash
RUSTFLAGS='--cfg=web_sys_unstable_apis --cfg=getrandom_backend="wasm_js"' \
  cargo build -p lunco-modelica-ui --profile web-release \
  --target wasm32-unknown-unknown --bin lunica --no-default-features --features api,ui
wasm-bindgen target/wasm32-unknown-unknown/web-release/lunica.wasm \
    --out-dir dist/lunica --target web
```

`./scripts/build_web.sh` is the supported path. There is no committed
`crates/lunco-modelica-ui/web/pkg/`.

**Browser requirements:** Chrome/Edge 113+ or Safari 16.4+ with WebGPU
(`chrome://gpu`); falls back to WebGL2. Every module uses the vector
instructions of WebAssembly (`simd128`), and the page of `luncosim` shares its
memory with its simulation thread; the browsers above have both. Must be served
over HTTP — `file://` won't load wasm.

### Output layout

```
dist/<binary>/
  lunica.js          # wasm-bindgen JS glue
  lunica_bg.wasm     # the module
  lunica.d.ts        # TypeScript declarations
  index.html         # copy of crates/lunco-web/web/index.html (shared template)
  library/
    manifest.json    # bundle metadata + content hashes
    sources-<sha>.tar.zst   # ~2 MB source bundle
    parsed-<sha>.bin.zst    # ~14 MB pre-parsed StoredDefinitions
  worker/
    lunica_worker.js, lunica_worker_bg.wasm   # separate worker bundle
    worker_bootstrap.js                       # REQUIRED adapter (see Bootstrap)
target/wasm32-unknown-unknown/web-release/<binary>.wasm   # cargo's raw output
target/web/<binary>/                          # wasm-bindgen intermediate
.cargo-bin/                                    # optional local wasm-bindgen install
```

`dist/` and `.cargo-bin/` are git-ignored.

## Performance — time-to-interactive

Three levers, wired into the build + page:

1. **Release profile (build step).** `[profile.web-release]` sets
   `opt-level = "s"` and `panic = "abort"`, and takes `lto = "thin"`,
   `codegen-units = 1` and `strip = true` from `release`. Measured on the
   Crater Cup page in December 2026:
   `opt-level = 3`, for every crate or only for those that work in each frame,
   draws no more pictures per second, and the second adds 3.5 MB to the gzip
   download. In the Modelica worker it adds 2.5 MB and opens the scene no
   sooner. A
   `wasm-opt -O2` pass makes the module 9 % smaller on disk, but 10 % larger
   once it is compressed, and no faster.
2. **Streaming compile (page-side, free).** `crates/lunco-web/web/index.html`
   fetches the wasm via a `TransformStream` and hands the live `Response`
   to `init()`, so the browser pipes it into
   `WebAssembly.instantiateStreaming` — compiling chunks as they download.
3. **Brotli + gzip pre-compression at deploy (~3–4× on the wire).**
   `scripts/deploy_web.sh` emits `.br` (`-q 11 --large_window=24`) and
   `.gz` (`-9`) siblings for code, text and the simulator's own formats (USD,
   Rhai, Modelica, WESL, fonts); already-compressed formats (zstd/png/woff2) are
   skipped. The simulation server packs what it sends a joining page itself
   (`/scenario-assets/`, gzip). `python -m
   http.server` won't serve these — production needs `brotli_static on;
   gzip_static on;`.

| `luncosim_bg.wasm`, December 2026 | size   |
|-----------------------------------|--------|
| on disk                           | 172 MB |
| gzip -9 on the wire               | 40 MB  |
| brotli -q 11 on the wire          | 24 MB  |

Still costs time: Bevy plugin construction at boot (auditing `bevy`
features to drop unused renderers would help but is shared with the
rover/viz bins), and the ~16 MB source-library fetch (non-blocking; status in the
bottom egui bar).

## Rumoca dependency verification

Compilation, tools, and browser simulation consume the same Rumoca revision.
Browser execution uses Rumoca's public `SimulationSession`; source-root loading
uses the maintained compile session. Temporary local dependency paths and
branch-based dependency pins must not enter a release.

```bash
cargo metadata --format-version 1 | jq '.packages[] | select(.name == "rumoca-sim") | .source'
```

See [Rumoca runtime contracts](29-rumoca-runtime-contracts.md) for ownership and
verification. Browser acceptance requires the built worker and its real command
transport; native compile checks alone do not establish it.

## Deployment

`scripts/deploy_web.sh` pre-compresses the bundle (brotli + gzip) and
rsyncs it to a remote host.

**Local setup:** `sudo apt install brotli` (deploy still runs
gzip-only with a warning if brotli is missing).

**Remote (nginx + brotli module):** `sudo apt install nginx
libnginx-mod-http-brotli-static`. Site config:

```nginx
server {
    listen 443 ssl http2;
    server_name lunco.example;
    root /var/www/lunco;

    # application/wasm is required for streaming compile —
    # most nginx installs don't ship it.
    types {
        application/wasm        wasm;
        application/javascript  js mjs;
    }

    brotli_static on;       # drop if the brotli module is absent
    gzip_static   on;

    location ~* \.(?:wasm|js|css|tar\.zst|bin\.zst)$ {
        add_header Cache-Control "public, max-age=31536000, immutable";
    }
    location = /index.html { add_header Cache-Control "no-cache"; }
    index index.html;
}
```

```bash
./scripts/build_web.sh build lunica
./scripts/deploy_web.sh deploy@host:/var/www/lunco
```

`deploy_web.sh` env vars: `BIN` (default `lunica`), `DEPLOY_TARGET`
(rsync dest, overrides positional), `SSH_PORT`, `EXTRA_RSYNC` (e.g. `-n`
for dry-run). Verify on the wire:

```bash
curl -I -H "Accept-Encoding: br"   https://lunco.example/lunica_bg.wasm   # → Content-Encoding: br
curl -I -H "Accept-Encoding: gzip" https://lunco.example/lunica_bg.wasm   # → Content-Encoding: gzip
```

If `br` is missing, `libnginx-mod-http-brotli` isn't loaded — install it
or remove the `brotli_static on;` line and rely on gzip.

## Troubleshooting (build / web)

| Symptom                                     | Cause                                       | Fix                                                       |
|---------------------------------------------|---------------------------------------------|-----------------------------------------------------------|
| `time not implemented on this platform`     | direct `std::time::Instant` usage           | use `web_time::Instant`                                   |
| `thread::spawn` / `failed to spawn thread`  | raw `std::thread::spawn` on wasm            | `AsyncComputeTaskPool::get().spawn(async {…}).detach()`   |
| Blank/dark canvas, no UI                    | wasm loaded, Bevy not painted yet           | check console for plugin-build panics; loader hides on first egui frame |
| 404 on `lunica.js`                          | stale `dist/` after a layout change         | re-run `./scripts/build_web.sh build …`                   |
| `[source library] failed: …` in status bar  | `dist/<bin>/library/manifest.json` missing/corrupt | re-run `cargo run -p lunco-modelica-assets --bin build_modelica_library_assets` |
| Model errors `unresolved type reference: Modelica.*` | the library fetch failed, or the page was built without `library/` | read the library's state in the status bar and the fetch's network response; rebuild with `./scripts/build_web.sh build …` |
| Compile spinner forever, no `[worker]` logs | worker bundle didn't init                   | missing/broken `worker_bootstrap.js` (see Bootstrap)      |
| `br` missing on the wire                    | `libnginx-mod-http-brotli` not loaded       | install it or drop `brotli_static on;`                    |
