# 30 — Web build and the Modelica Web Worker

> Status: Active · Audience: contributors on the browser build, its Modelica worker and the deploy

In the browser, Modelica compiles and steps in dedicated Web Workers. A worker is a
second wasm module with its own memory. The application uses the same
`ModelicaChannels` as on native; `lunco-modelica-execution::worker_transport` carries
the messages with `postMessage`. No Modelica work runs on the page thread, also when a
worker is missing.

The LunCoSim page also runs the *simulation* on its own thread, in shared memory:
[63](63-simulation-thread-ownership.md). The `lunica` page has no threads.

## Build and run

```bash
rustup target add wasm32-unknown-unknown
./scripts/build_web.sh build lunica      # or: luncosim
./scripts/build_web.sh serve lunica      # http://localhost:8080/index.html
```

The script installs the `wasm-bindgen` version that `Cargo.lock` names into
`.cargo-bin/`. `serve` needs Python 3 and sends the isolation headers. Use the script,
not a manual build: the `luncosim` page needs the shared-memory options and the
`page_thread_waits` step that it adds.

The page needs HTTP (not `file://`), and Chrome or Edge 113+, or Safari 16.4+. WebGPU is
preferred, with WebGL2 as the fallback. Every module uses `simd128`.

```
dist/<app>/
  index.html                 copy of crates/lunco-web/web/index.html
  <app>.js, <app>_bg.wasm
  library/                   manifest.json, sources-<sha>.tar.zst, parsed-<sha>.bin.zst
  worker/lunica_worker.js, lunica_worker_bg.wasm, worker_bootstrap.js
```

`luncosim` also gets the terrain bake worker. `dist/` and `.cargo-bin/` are not in git.

### Bootstrap

`worker_bootstrap.js` is required. `wasm-bindgen --target web` exports `init` and does
not call it, so a worker that loads `lunica_worker.js` directly stays silent and every
command to it waits. The adapter is:

```js
import init from './lunica_worker.js';
await init();
```

## Lifecycle

1. The start of a scene load, or the first compile, parse or fast run, calls
   `ensure_pool_spawned`. The boot loader has already put the worker's wasm into the
   browser cache.
2. Commands are encoded and sent in the application's update. Results come back through
   `onmessage` into the same response path as on native
   ([22](22-domain-cosim.md#the-macro-step-contract-what-step-6-actually-promises)).
3. A live model stays on one worker, its home, because its compiled equations and
   solver are there. `ModelHomes` picks the worker with the least model source. In a
   pool of three or more, the last worker takes no live models, so a fast run stalls
   none. Worker 0 also solves coupled initial equations and answers for source roots.
4. Other workers load the same roots through `ReplicateSourceRoot`. A worker that lacks
   a root or was restarted takes no more models; a model that must move is compiled
   again.
5. If a worker cannot start or refuses a message, each affected command fails with a
   reason. Reload the page.

**Modelica Standard Library.** The page fetches it only when a model or a person asks
for it (`WebLibraryPlugin`; `manifests/modelica.toml` names what it provides). A compile
waits for it only once the fetch has started. Compressed bytes go to the worker, which
unpacks and installs them. The page gets a second decoded copy for its own lookups,
because the two memories are separate; it decodes that in small pieces.

Wire messages are `WireMessage` and `WireResult` in the same module. A worker panic
comes back as a log line, `PANIC during …`.

## Limits

- A compile in flight cannot be cancelled, as on native.
- The authoring session of Rumoca still lives on the page thread; admission limits the
  work but does not move it.
- The page and the worker each keep a copy of the parsed library.
- On `wasm32`, `std::time::Instant::now()` and `std::thread::spawn` compile but panic.
  Use `web_time::Instant` and `AsyncComputeTaskPool`.
- A native check does not prove the browser build. Test the built worker through a real
  page.

## Development helpers

Synthetic mouse events do not reach the application reliably in a browser. `index.html`
puts two functions on `window` for the console:

```js
__lc_test_worker_ping('hello')          // expect "[worker] pong: hello"
__lc_test_dispatch_compile('Osc', src)  // a compile through the real transport
```

Worker logs are repeated in the page log with the prefix `[worker]`, because not every
browser shows a worker's console.

## Size and start time

`[profile.web-release]` takes `opt-level = 3` from `[profile.release]`, with the same
list of packages that are compiled for size. A `wasm-opt -O2` pass makes the file smaller on disk
but larger when compressed. `index.html` streams the download into the compiler.

| `luncosim_bg.wasm`, December 2026 | Size |
|---|---|
| on disk | 172 MB |
| gzip on the wire | 40 MB |
| brotli on the wire | 24 MB |

## Deployment

```bash
./scripts/build_web.sh build luncosim
./scripts/deploy_luncosim_web.sh user@host:/var/www/lunco
BIN=lunica ./scripts/deploy_web.sh user@host:/var/www/lunco
```

`deploy_web.sh` makes `.br` and `.gz` files beside each asset and copies the directory
with rsync. `SSH_PORT` sets the port; `EXTRA_RSYNC="-n"` is a dry run. Without a local
`brotli`, it sends gzip only.

Use `scripts/deploy/nginx-sandbox.lunco.space.conf` as the server configuration. It must
keep:

- `application/wasm` for `.wasm`, or streaming compilation is off;
- `gzip_static on`, and `brotli_static on` with `libnginx-mod-http-brotli-static`;
- `Cross-Origin-Opener-Policy: same-origin` and
  `Cross-Origin-Embedder-Policy: require-corp`. Without them the `luncosim` page has no
  threads. In nginx, a `location` with its own `add_header` drops the inherited ones.

```bash
curl -I -H "Accept-Encoding: br" https://<host>/luncosim_bg.wasm   # Content-Encoding: br
```

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| Compile never ends, no `[worker]` log | the worker did not start | check `worker/worker_bootstrap.js` |
| `time not implemented on this platform` | `std::time::Instant` | `web_time::Instant` |
| `failed to spawn thread` | `std::thread::spawn` | `AsyncComputeTaskPool` |
| Blank canvas | a panic while plugins build | read the console |
| 404 on `<app>.js` | old `dist/` | build again |
| `[source library] failed` | `library/manifest.json` missing or damaged | `cargo run -p lunco-modelica-assets --bin build_modelica_library_assets`, then build again |
| `unresolved type reference: Modelica.*` | the library fetch failed, or the page was built without `library/` | check the fetch in the network panel; build again |
