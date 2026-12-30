# 40 — Asset I/O policy

> Status: Active · Audience: contributors writing crates that read or write assets

**TL;DR.** Domain crates read shippable assets through
`bevy::asset::AssetServer`; user-data bytes and mutations go through
`lunco-storage`; platform-neutral URI and relative-path rules belong to
`lunco-assets-path`, while roots and cache identity belong to
`lunco-assets-core`, and registered source readers belong to
`lunco-assets-runtime`. Application Rhai defines catalog discovery and recipe lowering through
`lunco-assets-catalog`. Typed declarations and lifecycle state belong to
`lunco-assets-datasets`; native provisioning is composed by `lunco-assets`
from the transport, download, and processing packages. `lunco-settings::DownloadSettings` supplies the shared network budgets.
Application asset policy lowers its retry settings to explicit delays; the
transport executes the approved schedule, and other native network callers
use the same configured retry mechanism.
`lunco-workbench` may own picker and command routing, but it
must not perform backend I/O itself. Never use `std::fs::read*`,
`std::thread::spawn`, `std::time::Instant`, or `tokio::fs` in a wasm-shipped
path. These are denied by clippy **on the wasm target**, which is the only
place they are actually true (see *Enforcement layers*); a wasm build gate in
CI catches anything that slips through (transitive deps, std API drift).

Native `file:` URI conversion is owned by `lunco-storage::file_uri_to_path`
and `file_path_to_uri`, using `url` for standard parsing, percent encoding,
Windows drives and UNC authorities. Domain openers decode before extension,
ownership, or I/O decisions. Non-file input remains available for raw native
paths or registered asset sources; invalid file URIs fail without a raw-path
fallback. File URI queries/fragments are rejected, and browser builds reject
native file URIs explicitly.

`TwinRoots::register_twin` converts the workspace Twin's display name into one
percent-encoded logical-source URI component. Unreserved ASCII names retain
their spelling; spaces, Unicode, percent and URI/path delimiters are encoded
injectively. Manifest metadata and filesystem folder names remain unchanged.
Low-level `register` consumes source components and still rejects unsafe
unencoded delimiters; consumers use its returned mount authority for loading.
Unmount retires that authority permanently. Reopening assigns a fresh authority
while keeping the authored logical source identity. Diagnostic text translation
also retains retired identity metadata. `TwinRoots::stable_source_text` checks the
registry before projecting text; strings without a possible hexadecimal mount
authority avoid replacement-set construction. Unknown opaque URI authorities are
still redacted, and stable logical identities remain visible.
`load_asset_path` binds authored logical dependencies to current mounts only when
the requesting Twin origin is still live; worker search-path preparation uses the same binding.
A retired origin fails before binding. Origin-free
transport requests retain their exact authority and cannot revive a closed
source. Background file-closure snapshots resolve authored logical names and
publish only against their captured scope and mount revision.

Native synchronous USD composition encodes its resolved root through
`file_path_to_uri`. `lunco-usd-compose::canonicalize_at` returns `Result` and
anchors relative filenames with URL path segments, preserving Windows drive,
UNC and verbatim roots while encoding spaces, Unicode and reserved characters.
`lunco-assets-core::read_asset_bytes_in_scope` uses the storage-owned file-URI
decoder at the native byte boundary and reports malformed URI errors. Twin arcs
require a captured `TwinReadScope`, which checks namespace identity before lookup.
Authored `/…` references retain their asset-root meaning; logical source
identities always use `/` separators. Layer admission validates every authored
composition arc before OpenUSD's infallible identifier callback. That callback
records any rejected identity; stage construction checks its diagnostics before
publishing the stage.

The workspace uses the published native Rust `openusd` 0.8.0 crate.
Asset I/O identities use the contributing spec reported by
`Attribute::resolve_info_at`, including unresolved external assets.
`UsdRead::asset_source_layer` carries that provenance through prepared plans
and live reads; `asset_identifier` applies the asset owner's canonicalization.
Authored/query values retain their original spelling. See the
[composed asset contract](55-scene-addressing-and-roots.md#native-payload-and-source-admission).
Directory payloads use `resolve_asset_directory_on_worker` and its typed
`AssetDirectory` transport in the existing consumer worker. Native containment
and mounted OPFS admission stay at the asset owner; a missing mounted directory
cannot become an engine HTTP lookup. Browser directory presence uses a bounded
listing with zero retained entries; it does not allocate every child path.

Native projection uses the shared worker-prepared `PreparedAssetPaths` table;
see [native admission and revision ownership](55-scene-addressing-and-roots.md#native-payload-and-source-admission).
USD entry, preview, schema and composition readers use `load_asset_path` and
retain its typed address through loading. Logical filename characters are data;
Bevy subasset labels are supplied separately with `with_label`.
Browser HTTP transport encodes literal filename components once through
`asset_path::http_asset_path`, preserving `/` separators and distinguishing
literal `%20` from a space. `web_url` uses that mapper for logical engine paths;
the default and `lunco://` Bevy browser readers install it through the maintained
`HttpWasmAssetReader::with_request_mapper` API before `AssetPlugin` builds.
Explicit HTTP URLs retain their encoded pathname, query and fragment semantics.
Native and mounted OPFS readers retain literal filesystem components.
Native UI builds enable Bevy `file_watcher` only in their native target
dependencies; browser builds use the mapped HTTP readers without OS watchers.
The focused browser owner seam is
`lunco_source::browser_transport_tests::browser_readers_preserve_literal_filename_payloads_and_missing_errors`.
Invoke the built test with `wasm-bindgen-test-runner` directly from a task-owned
working directory; its static server serves that directory. Cargo invokes the
runner from the package directory. Create generic
plaintext fixtures under both `assets/http-path-fixture/default` and
`assets/http-path-fixture/library`:

| Literal filename | Exact ASCII payload, without a trailing newline |
| --- | --- |
| `payload # % 月.txt` | `literal-delimiters` |
| `payload%20one.txt` | `literal-percent20` |
| `payload one.txt` | `literal-space` |

Leave `missing # % 月.txt` absent in both roots. The async test exercises the
actual default/library reader builders, distinct decoded filenames, typed
missing-file errors and the worker fetch transport. These temporary transport
fixtures are neither Twin assets nor authored USD; browser seam evidence is
separate from full app acceptance.

USD composition classifies binary arcs by the full logical filename extension.
Literal `#`, `?` and `%` remain filename data; only explicit HTTP URLs use their
maintained URL pathname, excluding query/fragment fields. A binary-looking
prefix cannot hide a real `.usda` suffix from dependency discovery.
Native USD dependency reads prepare their typed Twin addresses on the loader's
I/O worker. Live reference admission uses the existing bounded reference lane;
the composition owner reanchors the fetched recipe to its authored canonical
identity before publication, while the real source handle retains hot reload.
`ReferenceLayerInputs` retains loaded source handles and canonical recipe/plan
snapshots for the scene lifetime. Its bounded native preparation entries reuse
settled facts only while the source revision, stage identity and live mount
match; scene teardown releases those retained inputs.

The Windows job in `.github/workflows/dev.yml` runs exact native-path and storage
regressions after the desktop release build, using that release profile and
target cache. They cover standard drive/UNC file URIs, encoded filenames,
canonical Twin roots, display-name component encoding, provider manifest
confinement, native asset admission,
retired/foreign mount rejection, case-variant canonical admission, verbatim-root
conversion, and cache-directory locking across independent handles and processes.
The lock tests also verify release and regular-file enumeration. These tests use
ordinary temporary directories; they do not require Windows symlink privileges
or exercise Windows junction escape behavior. Unix test results alone are not
Windows execution evidence.

The native process entry point validates OS arguments before Unicode CLI
dispatch or updater initialization. A non-Unicode argument returns exit code 2
with a diagnostic instead of panicking inside `std::env::args`. Native file
URI decoding remains the storage-owned filesystem boundary.

---

## Why the policy exists

The codebase targets two platforms: native (server / desktop binary) and
wasm32 (browser luncosim). Bevy abstracts rendering and ECS scheduling
across both, but the **standard library does not** — several blocking
APIs return errors or panic on `wasm32-unknown-unknown`. Among them:

| Standard API | wasm behaviour | Domain-code symptom |
|---|---|---|
| `std::fs::read*`, `File::open` | `Err("operation not supported on this platform")` | Asset missing at runtime |
| `std::thread::spawn` | Panic | App boot crash |
| `std::time::Instant::now` | Panic | App boot crash |
| `tokio::fs::*` (default features) | Pulls `mio` → wasm link error | Compile failure |

Failure mode is **wasm-only**. Native `cargo test` passes; the browser
build silently no-ops or crashes. Without a policy, every wasm port
hunts the same class of bug — the day we wrote this doc the team spent
several hours tracing four separate instances (mio in `lunco-api`,
`std::fs` in cosim, `std::fs` in the USD composer's sublayer reads,
`crossbeam-channel` in an earlier scripting transport).

The fix isn't a smarter function; it's a rule that any code reading a
shippable asset goes through one path that works on both targets.

For Twin document and source assets, the Rhai lifecycle policy chooses indexed
files and their load order. Typed domain commands validate Twin ownership and
path safety, then request the selected asset through `AssetServer`; domain
loaders must not scan Twin folders or select manifest paths in Rust. The asset
layer still owns the shared index and `twin://` resolution.

File-backed USD and SysML opens share `Workspace`'s `FileDocumentAdmission::read`
for worker-side identity and storage admission. Runtime ownership is captured
before dispatch and validated before publication; see the
[document source contract](55-scene-addressing-and-roots.md#document-source-admission-and-lifetime).

The indexed Twin policy loader follows the same inventory boundary and uses
bounded worker admission on native. Its activation
and lifecycle hooks remain on the scripting owner's lifecycle lane; see
[`hook-policies.md`](hook-policies.md#runtime-policy-selection) for its close,
switch, and browser behavior.

Known engine layout is owned by `lunco-assets-core` as well. Consumers use its
helpers for Modelica sources, scene tests, shaders, and the runtime manifest
instead of joining `assets`, `models`, `scenes`, `shaders`, or
`manifest.json` themselves. Modelica source-library artifact filenames are
validated before they enter the library URL namespace.

## The one path: `AssetServer::load(...)`

Define an `Asset` + `AssetLoader` per source class once. Domain code
asks for a `Handle<T>`, observes `Assets<T>::get(&handle)` becoming
`Some`, and acts. The handle pattern is async-by-default; native and
wasm look identical at the call site.

```rust
// In a domain crate (e.g. lunco-usd-sim-cosim/src/lib.rs):
let h: Handle<ModelicaSource> = asset_server.load("models/Balloon.mo");
commands.entity(e).insert(PendingModelicaSource(h));

// One drain system, runs every frame:
fn dispatch_when_loaded(
    mut commands: Commands,
    q: Query<(Entity, &PendingModelicaSource)>,
    sources: Res<Assets<ModelicaSource>>,
    channels: Res<ModelicaChannels>,
) {
    for (e, pending) in &q {
        let Some(src) = sources.get(&pending.0) else { continue };
        let _ = channels.tx.send(ModelicaCommand::Compile { /* ... */ });
        commands.entity(e).remove::<PendingModelicaSource>();
    }
}
```

Wins beyond wasm support:
- **Hot reload.** Edit the `.mo` file, AssetServer re-emits, drain re-fires.
- **Change detection.** `AssetEvent<ModelicaSource>` for free.
- **Single resolver.** Asset paths route through the registered
  `AssetSource` (the authored `lunco://` and `twin://` sources, plus future
  `https://`, `lunco://`), so swapping out where the bytes come
  from doesn't ripple into domain code.

## Ownership boundary for files

“File operations” is not one responsibility. Keep the semantic owner and the
backend owner separate:

| Concern | Owner | Workbench role |
|---|---|---|
| URI/path algebra and traversal validation | `lunco-assets-path` | none |
| Asset identity, source resolution, and cache roots | `lunco-assets-core` | none |
| Typed catalog projection, artifact identity, and installed status | `lunco-assets-datasets` | none |
| Application catalog discovery and lowering | `dataset_catalog.rhai` / `lunco-assets-catalog` | none |
| Native HTTP methods, retry/resume and byte transfer | `lunco-assets-transport` | none |
| Single-source verification, extraction, and atomic installation | `lunco-assets-download` | none |
| Native image/DEM/glTF decoding and baking | `lunco-assets-processing` | none |
| Bevy worker lifecycle and CLI composition | `lunco-assets` | none |
| Read/write/rename/delete, entry metadata, directory listing/preparation, and backend selection | `lunco-storage` | dispatch a typed command; never call the backend directly |
| Twin manifest semantics and recursive file index | `lunco-twin` | render the index and send intents |
| Open-root/session policy and async Twin admission | `lunco-workspace` | provide the picker seam only |
| Picker requests and native/wasm dialog backends | `lunco-workbench-file-dialog` | no storage ownership |
| Menus, keybinds, and shell command/API adapters | `lunco-workbench` + `lunco-workbench-file-ops` | compose the file workflow |
| USDA/Modelica serialization and format-specific follow-up edits | the owning domain crate | dispatch the domain command |

Thus `lunco-workbench-file-ops` is a workflow adapter, not an I/O owner. For
example, `RenameTwinEntry` validates the
command and updates workspace state; the actual move and entry inspection use
`lunco-storage`. Screenshot/recording PNGs are encoded in the workbench's
render-bound code, then their bytes are written through the same storage API.
This keeps native filesystem paths and browser storage from becoming two
different loading/saving sequences.

Dataset processing is selected from each entry's `[key.process]` declaration.
The `lunco-assets-processing` crate gates its native processor module once at
the crate boundary; code inside that module does not repeat the same target
guard. `ProcessDataset { id }` asks the native dataset owner to process an
already available declared source through its manifest pipeline. The existing
source resolver, cancellation and Twin-close barrier, bake key, and staged
atomic publication still own the work. Rhai's `assets.bake(id)` and
`assets.bake_scope(scope)` choose and sequence these generic requests, so adding
another dataset or changing its parameters is an `Assets.toml` edit. Rust changes
are needed only when adding a new processing algorithm or owner.

`DatasetScope::id()` owns the scope identity used by `ListDatasets` and download
actions: `engine` or `twin:<source_identity>`. UUID-backed Twins use
`uuid-<simple-uuid>`; display labels are not query selectors.
An unknown or undiscovered scope rejects explicitly; a discovered empty scope
may return no entries. `RequestDataset` and `CancelDataset` return terminal
command results for invalid identities or states.

A Twin script declares a dataset while it runs with Rhai `declare_dataset(key,
entry)`. `lunco_assets_datasets::declare_twin_dataset` resolves the caller's
mounted Twin scope, and `DatasetRegistry::declare_runtime` registers the entry
in the `runtime` group and refreshes the mount's asset routes. Such an entry
writes only to the Twin-local cache, may not reuse a manifest key, replaces an
earlier runtime entry with the same key when no operation is running, and is
forgotten with its scope.

An entry with a `window` (a latitude/longitude box) reads only that part of a
cloud-optimized GeoTIFF. `lunco-assets-transport::RangeReader` gives the
decoder `Read + Seek` over HTTP byte ranges, fetching cached 256 KiB blocks on
demand, and `lunco_geotiff::copy_geographic_window` reads only the TIFF chunks
the box touches and writes them as a GeoTIFF with the source's CRS tags,
nodata and sample type. `lunco-assets-download` installs the result through
the same staging, digest and install path as a whole-file download.

The GUI and a headless process install the same provisioning through
`lunco_luncosim_runtime::install_dataset_provisioning` (the provisioning
plugin plus the application's dataset-plan and download-prepare policy
binding). A headless process opts in with `--datasets` (`luncosim --no-ui`,
`luncosim test` and `luncosim test-twin` take it); a
plain server carries no download or processing workers. A test run has nobody
to answer a download prompt: with the flag it requests the pinned datasets its
scene requires, and without it, or when a dataset cannot be fetched, the run
ends at once with no verdict and names the missing data. With the flag,
`scripts/api/twin_datasets.py --twin <path> --missing` lists a Twin's datasets
and fetches every missing one through `ListDatasets` and `RequestDataset`.

The provisioning worker reports discrete download, preparation, cancellation,
completion, and failure transitions through shared telemetry. The worker also
publishes routine phases to the optional renderer-independent `StatusBus` for
Recent Events; failures use the shared error-telemetry bridge once. Ordinary
informational simulation telemetry remains filtered from status history.
This is generic operation diagnostics, with no Twin-specific selection policy.
Byte progress stays in `DatasetRegistry`, so chunk arrivals do not flood
the event log. Accepted cancellation cannot be overwritten by queued progress;
the worker's terminal result retires the operation. Closing a Twin retains the
same cancellation/commit barrier and rejects late publication.

USD scene admission resolves each distinct composed asset URI against the
current Twin mounts. The scene retains those addresses until its projection,
live asset references, runtime requirements, or mount revision changes.
Dataset registry updates check availability against those resolved addresses.

Required DEM datasets hold the existing `SimulationProgress` terrain key. Its
reason identifies the required dataset and current phase or failure. UI and
presentation continue while authoritative ticks wait. Once the delivered
artifact is installed, the USD terrain bridge retries that exact pending prim
and prepares its collider through the normal owner. This does not reload the
scene, reset authored state, or resume an intentionally paused transport.

Raw source downloads are not processed terrain. A portable Twin must include
its required prepared artifacts or declare a supported processing pipeline for
them. A source-only repository archive cannot promise offline readiness when
its authored terrain is ignored by Git. Griffin's polar source requires the
Twin's prepared release payload; its two raw download entries alone cannot
produce the scene's terrain directory.

The dataset registry rejects process outputs that overlap another process
output or a declared download source, including file paths nested under a
directory output. Directory processors such as `dem` atomically replace their
entire configured output folder, so independent maps and textures must use
disjoint sibling paths rather than live inside that folder.

## Asset loaders we maintain

| Loader | Asset type | Where | Extensions |
|---|---|---|---|
| `UsdLoader` | `UsdStageAsset` | `lunco-usd-bevy-stage` | `.usda` |
| `ModelicaSourceLoader` | `ModelicaSource` | `lunco-modelica-runtime` | `.mo` |
| `PythonSourceLoader` | `PythonSource` | `lunco-scripting` (`python` feature) | `.py` |
| `RhaiSourceLoader` | `RhaiSource` | `lunco-scripting-rhai-runtime` | `.rhai` |

New source classes get their own `Asset` + `AssetLoader` in the owning
domain crate. Loaders are normally dumb (parse to bytes / utf-8 / domain AST);
`RhaiSourceLoader` additionally declares literal `import` paths as Bevy
dependencies before awaiting native AST compilation on the async-compute pool.
This lets independent imports enter Bevy's asset graph while AST compilation
stays off the I/O worker. The wasm asset loader keeps its platform-supported
synchronous compile path. The owning scenario handle is not published to the
runtime until Bevy reports its recursive dependency graph ready, so a referenced
scenario loads only itself and its imports. Scenario workers compile that
revisioned source closure before lifecycle activation, and the live resolver
evaluates only owner-committed ASTs. Application-owned Rhai
sources are discovered from the runtime manifest, then the authored
`scripting.source.classify` startup policy admits only prelude and tool sources
to the built-in runtime. Scenario, test, and other authored sources stay
demand-loaded through an explicit scene/runtime request or the CLI test path.
The source lifecycle is ordered: policy admits candidates, then Bevy loads the
literal dependency graph. A loaded dependency graph can be ready before its
`AssetEvent::Added` messages are consumed, so each activation owner commits the
complete loaded text/AST closure before binding tools or starting a scenario.
The event publisher then advances source revisions and hot reload. If the
required classifier is temporarily unavailable during a policy replacement,
the runtime keeps its current admissions and remains unready until the authored
policy is available again. USD policy projection runs after source publication
and before prelude preparation; projecting an unchanged layer preserves the
active lower-layer hooks instead of briefly removing them from the shared
registry. Rhai source identity promotes the default Bevy asset path to its
`lunco://` URI before publishing text or ASTs; Twin paths retain their
`twin://` identity. See
[`56-asset-resolution-and-cache.md`](56-asset-resolution-and-cache.md) for the
shared import and prepared-AST identity rule.
The publisher retains each loaded `AssetId`'s canonical URI because Bevy may no
longer resolve its path after the last handle is released. It retires the
source and its prepared AST on `AssetEvent::Removed` and ignores the preceding
`Unused` edge; a stale removal cannot retire a newer asset currently registered
under the same URI.

## Allow-list

Three classes of crate legitimately bypass `AssetServer`:

- **Filesystem-owning crates.** `lunco-assets-core` (asset roots and source
  identity), `lunco-assets-runtime` (runtime source access), `lunco-assets-download`
  (download/extract/install), `lunco-assets-processing` (native processing),
  `lunco-assets` (worker lifecycle and CLI composition),
  `lunco-modelica-assets` (native Modelica packaging and indexing tools),
  `lunco-storage`
  (user-data persistence), and `lunco-twin`
  (Twin-folder traversal and manifest semantics). These are the owners of
  their respective filesystem concerns; the workbench and domain consumers
  call their APIs. `lunco-storage` supplies the native backend and the wasm
  backend where the same logical operation exists.
- **Build scripts.** `*-build.rs` runs on the host at compile time.
- **Native-only binaries.** Worker subprocesses like `lunco-modelica-assets`'s
  `build_modelica_library_assets`
  that never compile to wasm32.

To bypass the lint, the crate's `lib.rs` (or binary's `main.rs`) carries
a top-of-file:

```rust
#![allow(clippy::disallowed_methods)]
// Reason: this crate owns the on-disk cache layout for asset resolution;
// domain consumers go through its APIs.
```

Adding new escapes requires PR review — the allow itself is the audit
trail.

## Enforcement layers

**There are two clippy configs, and the split is the whole point.**

| Layer | Catches | Where |
|---|---|---|
| `clippy.toml` at the repo root — **run every night** by the `lints` job of `.github/workflows/tests.yml` through `scripts/check_lints.sh` (`cargo clippy --workspace --all-targets -- -D warnings`) | Everything that is genuinely wrong *on native* too: the `big_space` re-parenting atomicity contract (`add_child` / `set_parent_in_place` → `migrate_to_grid`) and deferred writes to entities that may already be gone | `clippy.toml` |
| `ci/wasm-lint/clippy.toml` — **config only; no workflow invokes it** | The wasm-portability bans — `std::fs::*`, `std::thread::spawn`, `std::time::Instant::now` — for a clippy run with `--target wasm32-unknown-unknown` and `CLIPPY_CONF_DIR=ci/wasm-lint` on the crates that ship to the browser | `ci/wasm-lint/clippy.toml` |
| `scripts/check_wasm.sh` — **run every night** by the `browser-build` job of `.github/workflows/tests.yml` | **Anything** that breaks the wasm *link*, including transitive deps that pull `mio`/`tokio-fs`/`std::thread`. | `scripts/check_wasm.sh` |
| This file | Human awareness | here |

> ### Why the portability bans do NOT run on native
>
> **Native is the one target where they cannot be true**, and enforcing them there
> is what made clippy unusable in this repo:
>
> - **`std::fs` / `std::thread`** — the overwhelming majority of call sites are
>   already inside `#[cfg(not(target_arch = "wasm32"))]`, where using them is
>   *correct*. Native clippy sees that code anyway and flags it.
> - **`std::time::Instant::now`** — worse. `web_time` supplies its native impl via
>   `pub use std::time::*`, so on native `web_time::Instant` **is**
>   `std::time::Instant` — the same DefId. Clippy resolves straight through the
>   re-export and flags every *correct* caller: **73 hits in `lunco-modelica-core`
>   alone, all false, not one true.**
>
> **A lint that is wrong every single time it fires is a lint people silence** —
> and a silenced lint is how the hole stayed open. On `wasm32`, `cfg` strips the
> native-only code before clippy sees it and the two `Instant` types are genuinely
> distinct, so the bans fire **only** on code that will actually break in a browser.
>
> **Do not move these entries back into the root `clippy.toml`.**

**Known debt, counted rather than hidden:** `lunco-modelica-core` has ~16 `std::fs`
calls that *are* reachable on wasm (the package browser and icon loader) — the
 long-standing source-library-on-web gap. The native Modelica indexer now lives
 in `lunco-modelica-assets` and is not part of the wasm package. These sites are **not**
`#[allow]`ed: a non-fatal CI step prints the count and the sites every run, and it
must trend to zero. An `#[allow]` would hide the debt *and* blind the gate to new
wasm bugs in those same files.

The wasm-build step is the killer. Clippy only sees our source; the
linker sees the whole graph. Today's whole adventure (mio, crossbeam,
`std::time::Instant`, `std::fs`) would have failed CI at PR time with
no manual hunt.

## Migration status

| Site | Status |
|---|---|
| `lunco-usd-bevy-stage/UsdLoader` | ✅ Bevy AssetLoader |
| `lunco-usd-bevy-stage/compose.rs` compose (resolver-backed stage, injected fetcher) | ✅ injected fetcher, wasm path pre-fetches via `LoadContext::read_asset_bytes` |
| `lunco-usd-sim-cosim/src/lib.rs` modelica/python source reads | ✅ migrated to AssetServer (see `ModelicaSource` / feature-gated `PythonSource`) |
| `lunco-usd-ui/src/ui/browser_dispatch.rs` twin browser open | ✅ routed through the shared `OpenFile` USD document command |
| `lunco-usd-commands/src/lib.rs` usd document load | ✅ reads through the storage abstraction |
| Modelica source-root admission | ✅ `lunco-modelica-source-roots` owns Application/Twin registration, manifest-aware Twin resolution, ordered `TwinClosed` unloads, and stale-preparation fences; filesystem enumeration is delegated to `lunco-assets-runtime`, and the compiler host installs/removes the returned source sets |
| `lunco-modelica-library/source_library.rs` source-library fetch | ✅ owns source-library admission and browser fetch state; the wasm worker handoff is a typed bridge implemented by `lunco-modelica-execution`, so compiler-only consumers do not own the fetch implementation |
| Files a page is shipped with | ✅ the page starts by reading `assets/sources.json`, which `scripts/build_web.sh` writes: every text of the library, scenes included, up to 2 MB each; `lunco-storage::shipped_files` answers the reads and directory listings of those files, and the asset readers of the page take them from there before they ask the server |
| `lunco-assets-runtime::models` runtime inventory | ✅ reads the authored `assets/models/` tree through `lunco-storage`; no compiled snapshot or embedded fallback |

## Related foot-guns (same rule applies)

- `std::thread::spawn` → on wasm use `AsyncComputeTaskPool` (main-thread,
  yield between items) for in-bundle work, or `lunica_worker`-style Web
  Worker bundle for genuinely concurrent work. See
  `docs/architecture/30-wasm-web-worker.md`.
- `std::time::Instant` → `web_time::Instant` (drop-in;
  `performance.now()` on wasm, real `Instant` on native).
- `tokio::fs::*`, `axum`, `mio` → drag in unsupported syscalls; gate
  behind a non-default feature on the crate exposing them
  (`transport-http` in `lunco-api`).
