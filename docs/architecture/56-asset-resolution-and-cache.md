# 56 — Asset Resolution and the Cache

> Status: Active · Audience: contributors on asset loading, `lunco://`, and the twin cache

Companion to [`55-scene-addressing-and-roots.md`](55-scene-addressing-and-roots.md)
— same principle (*identity is not location*), applied to referenced assets
rather than scenes.

The implementation is split by change and dependency cost. `lunco-assets-path`
owns URI and relative-path algebra without Bevy or filesystem dependencies. `lunco-assets-core`
owns cache/Twin roots and storage-facing identity/resolution contracts;
`lunco-assets-runtime` owns registered source readers, runtime sources, and
discovery.
`lunco-assets-datasets` owns the typed catalog projection and lifecycle contract.
`lunco-assets-catalog` binds the application Rhai catalog policy before a
live Twin is mounted. Native provisioning is layered on top:
`lunco-assets-transport` owns bounded HTTP methods, streaming transfer and
TLS verification against the operating-system trust store,
`lunco-assets-download` owns single-source verification and atomic installation, `lunco-assets-processing` owns native decode/raster/glTF
baking, and `lunco-assets` composes those workers for the explicit application
boundary and CLI. Runtime readers depend on the core/contract packages;
ordinary readers do not inherit the native baking graph.

The GLB processor uses the pure-Rust `draco-gltf` reader/writer to materialize
`KHR_draco_mesh_compression` into ordinary accessors. It preserves authored
`EXT_texture_webp` semantics and rejects such input until a Rust-owned WebP
conversion can update the image bytes, MIME types, and references together;
discarding only the extension is not a valid normalization.

## The rule

**Authored content names logical identities; only the resolver knows locations.**

This is one asset system, including source libraries. Language consumers may
interpret language syntax and supply an importing source or package identity;
they must not implement their own filesystem search, cache precedence,
containment, transport decoding, or storage reader. USD contributes the
strongest opinion's layer anchor and search-path spelling. Rhai contributes
the importing script identity and its module suffix. Modelica name lookup and
package mapping remain compiler facts; an external resource becomes an asset
address before bytes are requested. UI widgets dispatch those same typed
requests and show their pending, ready, or failed result.

Internal asset-source addresses preserve literal filename characters. Standard
`file:`, HTTP, and Modelica URIs have their specified encoding and fragment
semantics, interpreted once at their boundary. A language adapter must not
decode an internal address as a URL or join an encoded URI onto a filesystem
root. Missing, ambiguous, malformed, out-of-root, and retired-source results
must remain distinct from an ordinary cache miss. Preparation captures source
revision and owning mount; publication validates both before admitting bytes.

Authored forms retain logical identities. Custom schemes require the registered
resolver when another USD tool opens the document:

- `@lunco://components/power/battery.usda@` — the engine asset library
- `@terrain/apollo15@` — search beside the contributing layer, then in its supplied Twin context
- `@./terrain/apollo15@` — strictly relative to the contributing layer

A cache directory is never an address. If authored USDA can name the cache, the
file asserts "this asset lives in my download cache" — an environment fact, not
an identity fact — and stops being portable. This is why there is no `cache://`
scheme: naming the mistake legibly would make it permanent.

## Schemes

| Scheme | Resolves to | For |
|---|---|---|
| `lunco://` | `assets/`, then the shared global cache | the shipped engine library (rovers, parts, shaders, stock textures) |
| `twin://<source-identity>/…` | the current mount resolved from that stable source identity | authored content and canonical scene-command addresses |
| `twin://<name>/…` | a Twin that the authoring Twin declares in `[[dependencies]]` | references to files of other Twins |
| `twin://<authority>/…` | the exact live mount's authored root, with manifest-declared paths routed to one selected owner | internal reads that carry a mount lease |
| (none) | no independent asset identity | derived outputs use their owning `lunco://` or `twin://` identity |

Authored USD asset facts may keep the stable source identity in their composed
dependency list. `SceneDatasetRequirements` resolves that identity to the current
mount before reading Twin scope metadata. It also accepts an exact live authority
for internal asset facts; a retired authority remains invalid and cannot be
reinterpreted as a stable source identity. User scene commands use the same
stable URI, with `asset_path::load_source_uri` resolving it at admission.
Dataset installation and text loading use the dataset registry's exact mounted
artifact address. A URI returned by `ListDatasets` identifies the artifact
independently of the runtime handle used to read it.

Engine assets resolve from `assets/`, then the shared global cache. Twin
addresses outside a manifest route resolve only from the authored Twin root.
Declared source and output paths resolve from the one owner selected in
`Assets.toml`. A downloaded binary is reachable at its logical address without
authored file naming a cache, and copies at unselected locations do not affect
which artifact is delivered.

The same boundary resolves delivered directories. A processed dataset such as
a DEM site may produce a directory containing several runtime products; its
consumer asks `TwinRoots::resolve_directory` (or the corresponding dataset
artifact URI) and never reconstructs a `.cache` path or treats the directory as
a single file.

### Engine and Twin caches

There are two runtime cache owners:

- Engine datasets and Twin entries marked `shared = true` use the global
  cache, shared across worktrees and Twins.
- Twin-owned downloads and derived products use `<twin>/.cache`, so the Twin
  folder can be transferred with its data.

On native platforms, the shared cache defaults to `lunco` in the platform's user
cache directory: `~/.cache/lunco` on Linux (or `$XDG_CACHE_HOME/lunco`), `~/Library/Caches/lunco` on macOS and `%LOCALAPPDATA%\lunco` on Windows. Everything there can be downloaded or regenerated
again; user configuration lives in `lunco_settings::user_config_dir()`. Set `LUNCOSIM_CACHE` to select
another location.

`lunco-assets-core` constructs the global and Twin-local cache paths (`cache_dir()` and `twin_cache_dir()`). `lunco-assets-datasets::dataset_cache_root()` selects each declaration's shared or scope-local cache; the engine scope's local base is the global cache. Twin `Assets.toml` declarations also build explicit `twin://` routes from each logical artifact path to exactly one owner. Callers pass the scope's local cache base to `entry_dest_path()` and dataset processing; they do not construct `.cache` paths or choose shared storage independently.

Packaged files are ordinary files under `assets/`, not a third cache root.
Native and web packers stage manifest-declared artifacts into that asset tree.
When a file comes from a checksum-pinned archive, the packager stages the
integrity marker beside it so the native registry can admit it offline.
Windows Velopack packaging verifies the manifest-selected payload and its
integrity proofs byte-for-byte in the full update archive and the
administratively extracted MSI, including the update repack after signing.
Engine reads use `engine_asset_read_roots()` from `lunco-assets-core`; engine roots retain their packaged-asset and global-cache contract. Twin reads use the admitted authored Twin root unless its `Assets.toml` declares a route for that logical path. A declared route selects exactly one owner: Twin `.cache` by default, the shared cache when `shared = true`, or the authored Twin tree when a process explicitly sets `output_root = "twin"`. Missing or invalid content at that selected owner is terminal; another copy at a different owner is never considered.

Native engine and Twin readers, directory lookup, synchronous byte reads and dataset installation scans share `resolve_native_asset` for containment and entry validation. Engine dataset probes use the same ordered engine read roots as their consumers: a valid packaged artifact is installed even with an empty shared cache, and an invalid packaged artifact cannot select another copy. Twin route selection happens before that contained lookup. Unlisted Twin addresses resolve only in the authored Twin tree; `.cache` and the shared cache are not ambient Twin search roots. For USD search paths, an `Assets.toml` route for the authored dataset path wins before any layer-relative copy is checked; unlisted references keep normal USD layer-relative resolution.

Registered native readers apply the shared relative-address grammar before
lookup, including directory enumeration. Empty reader paths designate the source
root; other paths require exact UTF-8 and normalize authored separators. Invalid
components, including Windows stream syntax, fail before filesystem access.
Strict authored relative paths reuse that grammar and additionally reject
empty/dot segments and backslashes; overlays cannot admit an address that the
registered reader rejects.
Directory predicates return false for files and document overlays while retaining
containment and I/O errors.

Structured Modelica package reads and source-root admission use the same
`discovery::read_files_with_extension` inventory and containment checks.
`models::package_files` only projects native source paths to package-relative
identities; it does not walk directories independently.
Top-level Modelica reads and catalog probes also use the native entry selector.
`models_package_root_path` owns package-name and `package.mo` admission. A present
package's read/inventory failure is terminal in both synchronous and asynchronous
compiler admission; it cannot select another source bundle.

Native manifest, Twin catalog and source-library discovery share one contained
inventory traversal. Catalogs supply extension and private/build-directory
filters; source inventories include every member. Excluded directories are not
descended into. Discovery failures reject the catalog rather than publishing a
partial or fabricated empty listing. `scan_library` returns a `Result`, consumed
by startup admission, the manifest packager and scene-test discovery. Native
filenames convert to logical IDs only after containment; unrepresentable logical
names reject rather than being rewritten into another path.

The Modelica Standard Library is an engine dataset. Its manifest entry lists the
top-level packages it `provides`. A model that uses one of them on a computer
without the library starts the download, with or without a window, and waits for
it to be indexed; so does a model compiled while the library is still loading.
This needs a pinned checksum, like every download that starts without a user
request. If it fails, the model reports why. A library installed while the
application runs joins the store after the engine's own models and needs no
restart. The generated index names files relative to the library folder, so the
cache can be moved.

The Modelica package browser projects the admitted library inventory. Its native
adapter uses the existing Modelica file-layout mapper and `LibrarySource::read`;
the browser adapter projects the admitted parsed bundle. Neither guesses a native
root or walks the filesystem independently. Failed lazy scans retain a visible
diagnostic and stop; an explicit Retry or source reconciliation clears it.

Synchronous USD composition captures a `TwinReadScope` through
`TwinRoots::read_scope`, or admits an explicit standalone source through the
same registry. `read_asset_bytes_in_scope` validates the requested mount or
logical identity before resolving bytes. Native file references in that scope
are canonicalized and confined to the same Twin root. A raw directory cannot stand in for a
Twin's identity. Publication still checks the captured source lease/revision;
a captured directory does not authorize publication into a replacement Twin.

CLI and validation inputs use `resolve_asset_input`. Explicit native paths and
file URIs select exactly that source. Bare relative CLI inputs search the
working directory and then the engine namespace, advancing only on absence.
Storage ancestor admission distinguishes a missing child from a broken link or
a file used as a directory before that namespace transition.
Logical runtime reads do not acquire an ambient working-directory search.

A **downloaded scenario is a Twin root** over its cache directory. Its load
authority is local to the mount, while content provenance uses the shared
logical source identity. The canonical ownership and conversion contract is
[`Source URIs and internal mount leases`](55-scene-addressing-and-roots.md#3-source-uris-and-internal-mount-leases).

## Choosing a form when you author

A scene loaded by **absolute path** is mounted by `load_startup_scene`, which makes the
containing directory a twin root named after it. So a scene may live anywhere on disk —
including outside the engine repo entirely. What matters is not where the scene sits but
**how it names what it references**:

| Target | Author it as |
|---|---|
| Engine asset library (`assets/`) | `@lunco://vessels/rovers/six_wheel_rover.usda@` |
| A file co-located with the scene | `@<relative-path>@` |
| A scene inside `assets/` referencing `assets/` | a plain path from the assets root, e.g. `@scenarios/foo.rhai@` |
| ❌ A relative escape | ~~`@../../vessels/…@`~~ |

`lunco://` exists for exactly this case — so a scene living **outside** the project can
still reference shared parts (`lunco-assets-runtime/src/asset_sources.rs`). This is what removes any
need to symlink external content into the engine tree.

> [!WARNING]
> **A relative `../` path escapes the twin root (or the asset root) and fails to load.**
> `info:sourceAsset` is resolved against the stage's logical asset identity before it
> reaches the scripting loader, so a co-located Twin scenario keeps its Twin source
> instead of silently falling back to the engine library. A failed root or imported
> script is reported by the scenario loader and the program is not attached.

### Rhai imports use the shared asset identity

`RhaiSourceLoader` discovers every literal `import` in the referenced source and
declares it through Bevy's normal nested-asset dependency API. Dependencies may be
top-level or inside a function; they are still loaded before the scenario becomes
executable. The loader canonicalizes each path through
`ScriptSources::canonical_id`, the same `lunco-assets-path` algebra used by the
synchronous module resolver:

```rhai
import "/scripting/lib/shots" as shots;       // assets-root absolute
import "lunco://scripting/lib/shots" as shots; // engine-library URI
import "helpers" as helpers;                  // relative to this script
```

The `RhaiSource` owner converts a resolved default Bevy `AssetPath` to its
explicit `lunco://` identity before publishing source text or its prepared AST.
A Twin's files address their own Twin in one of two forms and never name the
Twin or its mount authority: a path relative to the referencing file
(`./parts/arm.usda`, `../tools/geometry.rhai`) for files that belong together,
or the Twin-root form `twin:/vehicles/griffin_1.usda` (RFC 3986 path-absolute;
`twin:///…` is the same) for anything else in the Twin. `lunco_assets_path::canonicalize`
binds `twin:/` to the mount that owns the referencing layer or script, so
USD references, asset attributes such as `info:sourceAsset`, and Rhai imports
share one rule. A script passing a Twin path to a command outside an authored
layer uses `twin_address("twin:/…")`, which binds the same way to the calling
script's Twin. A file of another Twin is `twin://<name>/…`, with the name this
Twin gives it in [`[[dependencies]]`](13-twin-and-workflow.md#twins-use-other-twins).
`twin://<identity>/…` remains the form for outside callers.

Named sources keep their scheme, including `twin://`. Scenario roots, imports,
the source registry, prepared AST cache, and unload events all use this same
identity, so the text and AST for one file cannot be published under different
keys. `AssetEvent::Removed` retires the canonical source and its prepared AST;
an old asset removal cannot evict a newer registration under the same URI.
Startup tools, Twin tools, and file-backed scenarios commit this complete
loaded graph at their owner boundary before binding or lifecycle activation;
they do not depend on `AssetEvent::Added` being consumed in the same update as
the asset server reports readiness. Later asset events publish revisions and
hot reload through the same cache.

File watching follows the source registration. `lunco://` watches only the
authored `assets/` tree. `twin://` is mounted at runtime, so `TwinRoots` owns
its watchers: when Bevy watching is on (the windowed app with the
`lunco-assets-core/file_watcher` feature; offscreen turns it off), each
admitted mount authority gets a platform watcher on its canonical root, and its
events reach the `twin://` source as `<authority>/<rel>`, the same address the
reader serves. Retiring the mount (`TwinClosed` → `unregister_root`, or
`unregister_authority`) drops that watcher. A watcher that cannot start logs a
warning naming the root; the Twin stays readable without hot reload. Dependencies
are watched like opened Twins, except that a script imported by dependency name
is read again only when the Twin that uses it is opened again.

Engine sources are `AssetManifest::engine_rels`: the library inventory without
the files of any folder that holds a `twin.toml`. Those belong to that Twin and
are read through `twin://` when it is opened, so a test Twin stored under
`assets/` never registers its scripts or JSON documents as engine sources.

There is no global Rhai preload. An unused scenario or library does no I/O, and a
Twin mount does not trigger a project-wide script scan. Scenario preparation
captures the loaded transitive source closure and compiles its ASTs off-thread;
the live resolver evaluates only an owner-committed AST. Non-literal imports are
rejected while loading because an async asset graph cannot make an unknown
runtime path safe or deterministic.

A statically registered tool call such as `waypoint_editor::route_positions(...)`
does not declare an asset dependency. A scenario that needs a source-defined
tool during its first lifecycle hook must use a literal asset import such as
`import "lunco://scripting/tools/waypoint_editor" as waypoint_editor;`. This
keeps the tool source in the scenario's normal asynchronous dependency closure;
the bare tool-registry import form is for composing already registered tools.
A bare import (`import "assembly_edit"`, no folder and no scheme) declares a
source dependency only when a file of that name sits beside the importer;
otherwise the tool registry owns it, so a Twin tool may import an engine tool by
name. A bare name that neither provides fails the importing tool's validation.
A path or URI import always names a file, and a missing one fails the load.

## `lunco-assets-path` owns URI/path algebra; assets core/runtime own resolution

`lunco-assets-path` contains the platform-neutral rules that must be shared by
headless document crates, USD composition, and runtime asset sources. It has no
Bevy or filesystem dependency, so importing the rules does not pull the runtime
asset graph into a document-only package.

`lunco-assets-core` owns roots and logical identity mapping; the runtime package
registers Bevy sources and readers against those contracts. No other crate
re-derives that mapping:

| Concern | Entry point |
|---|---|
| Scheme parsing and URI construction | `lunco-assets-path::{split_scheme, uri}` |
| Canonicalize against a document or root | `lunco-assets-path::{canonicalize, canonicalize_root}` |
| Validate a relative read address | `lunco-assets-path::{is_safe_relative_path, relative_path}` |
| Validate transferable filenames and a materialized tree | `lunco-assets-path::{is_portable_relative_path, PortablePathSet}` |
| Native destination overlap identity | `lunco-storage::FilePathIdentity` (prepare on the scan worker, compare without I/O) |
| Register the sources (one `TwinRoots` per process, shared by its Worlds) | `lunco-assets-runtime::asset_sources::register_lunco_asset_sources` |
| Build a Twin URI | `twin_uri(name, rel)` |
| Parse a Twin URI | `parse_twin_uri` |
| "already addressable?" | `lunco-assets-path::has_scheme` / `is_anchored` |
| Library URI ⇄ relative | `engine_asset_uri` / `engine_asset_rel` |
| Document-root-relative asset URI | `asset_path::source_relative_uri` |
| Engine root precedence and entry selection | `engine_asset_read_roots` / `resolve_native_asset` |
| Twin artifact owner selection | manifest routes installed into `TwinRoots` |
| Bounded native bytes with Twin identity | `TwinRoots::read_scope` / `read_asset_bytes_in_scope` |
| CLI/validation native input admission | `resolve_asset_input` |
| Any URI → local path | `local_path(reference, twins)` |
| Library root | `lunco-assets-core::assets_dir_abs` (`LUNCO_ASSET_ROOT` when set; otherwise executable/package ancestry, then current-directory ancestry) |
| Library root (of a file) | `shipped_asset_root` |
| Scenario staging dir | `scenarios_dir` |

The same document-relative operation is available to authored Rhai as
`asset_source_relative_uri(document, relative)`. It performs URI algebra only
and preserves the document's stable source identity; the production
`scripting_asset_contracts` scene is the acceptance test for that public
surface, while the runtime shader loader calls the Rust owner directly.

`LUNCO_ASSET_ROOT` is an explicit native launch/test boundary. It names the
directory containing the selected `assets/` library. `assets_dir_abs`, derived
library paths, source registration, and application builders return a fallible
result. Invalid overrides, missing discovery, and unreadable roots produce a
terminal startup error; it never silently falls through to the packaged
binary root. This is how a production binary from another worktree can be run
against the current checkout's authored assets while retaining one resolver.

The reason this is a hard rule rather than a preference: a copy of the mapping
drifts from the readers actually registered, and then the *same URI resolves two
ways* depending on which crate asked. A hand-rolled `PathBuf::from("assets")`
join resolved against the caller's CWD while the loader used the absolute
library path — same reference, different file, no error.

**No crate outside `lunco-assets-core` performs filesystem path resolution.** Not a
style rule: a path derived anywhere else is native-only by construction, so it
breaks on web (where bytes live in OPFS) and on any Twin-owned asset (which has
no path under `assets/` at all). If code needs bytes, it goes through the
`AssetServer` or `lunco-storage`; if it needs to know *where* a reference points,
it asks `lunco-assets-core`. Joining `"assets"`, stripping a scheme prefix, or
splitting a `twin://` authority by hand are all the same defect.

What legitimately stays outside: `lunco-usd-compose`'s `canonicalize_at` and
`LuncoUsdResolver`. Those anchor a *relative* reference to its **referencing
layer** and plug into `openusd`'s `ar::Resolver` — USD composition semantics that
must sit next to the `Stage`, not asset-source knowledge.

### USD references stay logical through loading

Native filesystem addresses retain their platform spelling through storage,
source discovery, document facts, renames, and drag payloads. In particular,
Windows canonicalization produces `\\?\` drive or UNC paths; replacing their
backslashes with `/` changes their parsing. `lunco-assets-path::slashed` is
for logical asset paths, not absolute native addresses. Strip an admitted native
root before formatting a relative identity, or use
`lunco-storage::file_path_to_uri` when crossing into a URI contract. That encoder
handles drive/share roots and filename escaping through the maintained `url`
crate. Do not remove verbatim prefixes or lowercase filesystem paths globally.
Windows file-URI decoding returns verbatim native drive/share paths: URI
components are literal names, so trailing dots and spaces must not select another
file through Win32 normalization. Encoding validates the original namespace and
uses `std::path::absolute` for ordinary Windows spelling; explicit verbatim
spelling stays intact. Native CLI inputs retain native semantics and do not
round-trip through URIs. POSIX absolute inputs, including a double leading slash,
are classified as native before foreign Windows authored references.

Native parent traversal must be resolved by filesystem admission before URI
encoding on Unix. Literal verbatim dot-directory components and encoded separators
that introduce dot traversal are rejected when URI conversion cannot preserve
the native meaning. URI algebra never substitutes for filesystem containment.

`SourceDragPayload` carries registered identifiers and native `PathBuf` values
as separate enum variants. Connections encodes native browser/OS drops through
that storage boundary before dispatching `DropConnectionAsset`; encoding errors
remain visible in the canvas and never fall through to another source.

USD asset literals are logical identifiers. They use forward slashes and either
the authored layer's relative namespace or an explicit `lunco://`/`twin://`
source; they never contain a native cache path. Every prefetch and resolver
lookup goes through the same `AssetPath`/`lunco-assets-path` algebra, so a
Windows path separator cannot turn a URI into a default-source filename.

Opening the root layer is terminal when it cannot be read. A missing
transitive sublayer, reference, or payload is different: the loader retains
the available closure, OpenUSD leaves only that arc unresolved, and the runtime
publishes a scene-scoped diagnostic containing the referring layer and logical
dependency. Malformed data, unsafe traversal, permission failures, and closure
resource limits remain terminal at the owning boundary. No missing asset is
silently aliased to another file.
The warning is published from the stage-load event itself, so it remains visible
even when the available root does not yet project a prim; it does not depend on
the missing arc producing a placeholder entity.

Consequently, a stale authored name such as `lunco://vessels/markers/waypoint.usda`
must be corrected in the Twin's USD/library owner (or restored as an actually
shipped asset). It must not be mapped at runtime to a newer name such as
`route_point.usda`: that would hide a broken composition contract and make
different Twins resolve the same authored identifier differently.

## Exporting a scene with local references

Another USD tool has no resolver for `lunco://` and `twin://`. `ExportScene`
(`lunco-usd-commands/src/scene_export.rs`) writes one scene and everything it names into
a zip archive in which every path is relative. The user's side is in
[usd-external-tools.md](../usd-external-tools.md#opening-a-scene-of-a-twin).
`ExportTwin` is the other export: it packs a Twin folder for LunCoSim and
changes no paths.

`lunco_usd_compose::scene_export` does the work and adds no resolver of its own:

- The layers are the closure a stage is composed from
  (`recipe_from_bytes_with_roots`), so sublayers, references, payloads and every
  variant are followed.
- The other files are the asset paths openusd's visitor finds in those layers:
  asset attributes, arrays, time samples, dictionaries and shader sources. A
  bare path is searched as in the running scene (`PreparedAssetPaths`). A
  `<UDIM>` path stands for its tiles 1001 to 1100.
- Bytes come from `read_asset_bytes_in_scope`, which gives library, cache and
  dataset routes their usual owner. Nothing outside the library, the shared
  cache and the Twin is read.

| Source | Place in the archive |
|---|---|
| `twin://<identity>/a/b.usda` | `a/b.usda` |
| `lunco://a/b.usda` | `lunco/a/b.usda` |
| a `file:` address inside the Twin | `files/b.usda` |

If the place is taken by another source, or differs from one only in case, the
file goes to the same path below `1/`, `2/` and so on; the tiles of a UDIM set
move together. No source overwrites another.

In a USDA layer only the text between the `@` signs of a moved path changes;
comments, order and formatting stay. A crate layer is written again by openusd.
Each changed layer is read back, and the export fails if its asset paths are not
the intended ones. The source files are never written.

A file that is absent, not downloaded or unreadable is listed by path in the
result and keeps its authored path. A malformed layer, a reference into another
Twin's layer and an exceeded closure limit fail the export, as they fail loading
the scene.

These are listed, not stored: a folder named by an attribute, such as a terrain
dataset, a path that is a variable expression, a value clip template and a file
inside a `.usdz` package. The companions of a `.gltf` or `.obj` file (buffers,
images, material libraries) are listed too; use `.glb`. Files that only a
program or shader imports are no USD dependency and are neither stored nor
listed. A file the scene names is stored even when the Twin's `.gitignore` lists
it, since downloaded data usually is.

## Industry practice

Every mature system separates *declared identity* from *materialised bytes*:

| System | Declared identity | Materialisation | Cache key |
|---|---|---|---|
| Git LFS | pointer file in repo | smudge filter fetches | content hash |
| Cargo | `Cargo.toml` + lock | `~/.cargo/registry` | name + version + hash |
| Nix / Bazel | derivation / target | local or remote store | content hash |
| **OpenUSD** | asset path in layer | **`ArResolver`** | resolver context |

The USD-native answer is the asset resolver (`Ar` 2.0): layers reference logical
asset paths and a pluggable resolver maps them to bytes — the seam studios use
to attach asset-management systems. We have that seam
(`crates/lunco-usd-compose/src/resolver.rs`); it is extended rather than
supplemented with one Bevy `AssetSource` per storage backend.

`Assets.toml` already carries `url`, `dest`, `sha256`. That is a lockfile.

## Declared datasets: the runtime half of `Assets.toml`

`assets/scripting/policy/dataset_catalog.rhai` defines the application catalog
format, engine groups, Twin document discovery and recipe lowering. The
`lunco-assets-catalog` bootstrap runs it on the owning I/O worker and validates
the returned paths and typed values. The format-independent
`DatasetRegistry` projects declared operations, verified storage and user
requests; native asset readers do not parse the catalog document. `lunco-assets-datasets::DatasetRegistryPlugin`
is the lightweight discovery/read-side plugin. The optional
`lunco-assets::datasets::DatasetProvisioningPlugin` owns worker lifecycle and
composes `lunco-assets-download` and `lunco-assets-processing`; the GUI adds it
explicitly, while headless hosts can install only the registry contract.
Catalog discovery, reads, Rhai decoding and installed-artifact
checks run on a worker during startup. The main thread merges
the prepared typed registry and emits `DatasetScopeReady` only after that scan
finishes. Open Twin manifests use the same worker boundary. Independent scans
can overlap; their typed registry results commit in discovery order, and
`TwinClosed` discards any pending result owned by that root.

**The app requests declared network assets only after an explicit user action.**
Opening a Twin never requests its declared assets automatically. A missing Twin
dataset is presented at Twin open in a consent window with an explicit
selection; the same request remains available in Settings ▸ Data & libraries,
the Twin inspector, and the Files section's Twin assets rows. Those rows are a
read-only projection of the registry: Download, Retry, and Cancel emit the
typed dataset commands, while progress, processing, integrity failure, and
installed state continue to come from `DatasetRegistry`. This is a rule about
trust, not bandwidth: a simulator that phones home when you open a file has to
be *explained* rather than *read*.

Rhai receives independent source facts and authorized intents and returns a
validated acquisition/preparation plan. Verified inputs need not occupy a
transfer slot. Desktop and CLI use a dedicated bounded transport pool; CPU
preparation uses the separate shared async-work admission budget. Transfers
retain durable private prefixes only when the server supplies a strong
representation validator. Header timeouts are separate from idle-read
timeouts, so a steadily arriving large response is not limited to two minutes.
Per-source byte counts, unknown lengths, throughput, retry delays, verification
and publication phases reach the UI; a verified delivered artifact can remain
available while its replacement is running. The captured application hook
registration cannot be replaced by an unrelated active Twin.

Fetching lives in the explicit provisioning package family. Domain crates
consume artifacts delivered by the shared asset runtime and do not choose
network behavior.

| Concern | Owner |
|---|---|
| URI/path algebra and traversal rules | `lunco-assets-path` |
| identity and roots | `lunco-assets-core` |
| registered sources and source readers | `lunco-assets-runtime` |
| typed catalog projection, cache identity and lifecycle state | `lunco-assets-datasets` |
| catalog discovery, schema interpretation and recipe lowering | `dataset_catalog.rhai` through `lunco-assets-catalog` |
| bounded HTTP requests and representation-safe streaming | `lunco-assets-transport` |
| one-source integrity, extraction and atomic installation | `lunco-assets-download` |
| acquisition/preparation selection and priority | application `assets.provision.plan` Rhai policy |
| per-transaction network/cache/replacement/backup decision | captured application `assets.download.prepare` Rhai policy |
| decode, raster math, external glTF processing, and baked sidecars | `lunco-assets-processing` |
| Bevy worker lifecycle and CLI composition | `lunco-assets` |
| selecting scene dataset artifacts | `application.asset.lifecycle` Rhai policy |
| registry-validated asynchronous text artifact reads through canonical asset URIs | `lunco-assets-runtime::DatasetArtifactPlugin` |
| parsing delivered text into domain data | the consuming domain crate |
| listing and requesting | the UI (knows no dataset by name) |
| engine Modelica source URI | `lunco-assets-core::engine_model_asset_uri` |
| engine scene-test root | `lunco-assets-core::engine_scene_tests_root` |
| asset manifest path/URL | `lunco-assets-core::asset_manifest_path` / `asset_manifest_url` |

Scene-test discovery is a scoped consumer of the same asset owners. It opens
the scene's owning Twin/folder through `TwinMode`, registers a local `TwinRoots`
lease, composes the captured recipe and installs `PreparedAssetPaths` before
reading program sources. Test classification reads the resolved source path,
so nested Twin search paths keep layer-first/root-second precedence. Discovery
never borrows a live application's mount or adds a separate file resolver.

Registration follows what is OPEN, not what exists: the runtime asset manifest
describes the delivered library, and a Twin's `Assets.toml` is discovered after that
Twin mounts. Workspace `TwinAdded` announces ownership; `TwinRoots` then emits
the typed `TwinAssetMounted` postcondition after its manifest routes have been
read through platform storage and installed with the exact `twin://` authority.
Native hosts prepare them on an I/O worker; browsers read them asynchronously
from OPFS. Asset-consuming domains use that postcondition rather than depending
on observer registration order; scene reads cannot race a cache-backed route
and select an unrelated Twin-folder copy. `TwinClosed` is the
authoritative retirement edge: it acquires the dataset attempt commit barrier,
cancels and removes that root's dataset scopes, and only then allows a
same-name replacement to be scanned. Download installation and processed
output commits use the same barrier, so an outgoing worker may finish CPU work
but cannot publish a stale artifact after close returns. The update scan
discovers new roots only; it is not the teardown mechanism. A registry lock
failure is reported as an error; it is never treated as a successful mount or
unmount.

Transferable dataset destinations and scenario manifests use portable relative
components: Windows devices, control characters, reserved punctuation, trailing
dots/spaces, absolute paths, and traversal are rejected on every host. Literal
`#`, `%`, spaces and Unicode remain valid filenames. `PortablePathSet` also
rejects duplicate files, file/directory conflicts, and case-alias components
using a conservative Unicode uppercase key. Both server publication and client
admission validate the complete manifest before replacing a mounted scenario.
This portability key is not used for native filesystem identity.

Dataset scan workers prepare native source/output identities through
`FilePathIdentity`: canonical existing ancestors resolve links and Windows
verbatim prefixes; missing descendants inherit the ancestor's native directory
case mode. Windows comparisons use ordinal filesystem-name comparison. macOS
queries the volume format and `_PC_CASE_SENSITIVE` at the admitted ancestor.
APFS uses native canonical Unicode comparison. HFS uses Core Foundation's
filesystem representation and the fixed HFS collation API, preserving HFS's
decomposition exclusions and case-sensitive binary identity. Unrecognized
filename collation is an explicit ownership error. The native identity fixture compares
snapshots of missing destinations against subsequent filesystem lookups and
runs before desktop packaging on each runner, including separate HFS+ and
case-sensitive HFSX test volumes. An
unknown case mode rejects ambiguous ownership visibly. Admission and worker
merge compare the prepared identities without I/O, rejecting outputs that
could replace another output or source. These snapshots do not lock out
external filesystem changes. Each prepared declaration retains its exact source and output paths with the owning cache or Twin identity.

### Where a download lands

| Declaration | Destination |
|---|---|
| `shared = true` | the global pool `<cache>/sources/<url-hash>/<file>` |
| authored `dest` | `<owner cache>/<dest>` |
| neither | `<owner cache>/sources/<url-hash>/<file>` |

*Owner cache* is `<cache>` for a crate manifest and **`<twin>/.cache` for a Twin entry by default**. Twin downloads and generated artifacts select one ownership path from the manifest. Download inputs use the Twin-local cache by default; `shared = true` selects the global cache. The installed Twin asset route reads from that same owner.

`dataset_cache_root` selects the cache owner and `entry_dest_path` resolves the manifest path under that owner. The CLI downloader, runtime registry and processing path use these same functions, so a file fetched from the app and one fetched from a terminal cannot land in different places. Raw source reads use `source_cache_path` with the same selected cache owner and manifest-relative path. They do not inspect the Twin tree for a competing source copy.

A Twin declaration may set `shared = true` for source inputs deliberately reused by multiple Twins. Its prepared output is routed to the global cache unless `output_root = "twin"` explicitly selects the authored Twin tree. Both choices keep the same stable `twin://` identity while changing only its manifest-selected physical owner.

Processing output roots are strict: `cache` requires its owning cache, `twin`
requires the Twin root, `assets` uses the canonical packaged/development assets
resolver, and an unknown root is an error. The processor writes into a unique
sibling staging directory and atomically commits the artifact, bake stamp, and
map sidecar under the attempt barrier. A cancelled or failed bake therefore
cannot leave a new final output with an old completion stamp.

Native HTTP reads have connect, response, and per-read body deadlines. The body
deadline is an inactivity bound, not a total transfer-duration limit, so a
large healthy DEM can continue while a silent peer releases its worker.

Ordered artifact recipes, typed custom stages, integrity receipts and native
source reprojection are specified in [artifact processing](asset-processing.md).
A compound recipe owns one output directory and publishes it through the same
transaction as a leaf processor. Its raw/code dependencies are part of readiness
and bake identity; recipe topology belongs in `Assets.toml`.

### One download policy and resumable recovery

`lunco-settings::DownloadSettings` is the single application-wide transport
policy. It is persisted in `<OS config dir>/lunco/settings.json` and is used by
the CLI, interactive asset registry, scenario HTTP, Modelica source libraries, terrain, browser
Cache Storage fetches, and the desktop updater. `max_attempts` counts the first
request; subsequent waits use exponential backoff with a configured multiplier
and maximum delay. No downloader owns a second retry constant or settings file.

Native file downloads and update ranges retain the received prefix in their
staging file/vector. When the origin honors `Range`, the next attempt requests
only the missing suffix. If an origin ignores the range and returns a complete
`200`, the response is restarted safely; a partial `200` or an invalid
`Content-Range` is rejected. Browser fetches apply the same policy and retain
received chunks across `fetch()` attempts. Final cache publication remains
atomic/content-verified, so partial bytes are never exposed as an asset.

The generic downloader invokes `assets.download.prepare` with typed facts before
using the cache or opening the network. The authored policy returns the closed
decision map (`allow_network`, cache mode, install mode, backup disposition,
and bounded retained-backup count). Rhai owns mode behavior and consent; Rust
only validates that decision and performs safe staging, integrity verification,
atomic commit, rollback, and bounded cleanup under the install-backup prefix.
An absent optional policy uses the downloader's documented generic default; an
installed but malformed policy is a terminal transaction error.

### Dataset meaning and scene selection

Dataset transport facts and domain meaning stay together in the manifest.
`AssetEntry` preserves domain tables and exposes them to the owning Rust
consumer through `AssetEntry::domain::<T>()`; for example,
`lunco-celestial-spatial` reads body imagery metadata. The dataset layer does
not assign importance to scene assets. Composed USD references and actual
runtime consumers determine requirements through the shared registry, as
described in [artifact processing](asset-processing.md#scene-requirements-and-admission).
When a scene needs a declared text artifact, the
authored `application.asset.lifecycle` Rhai policy returns its dataset id in
`dataset_text_artifacts`; the generic asset runtime resolves and reads it.
Missing requested artifacts use the same recoverable scene-data hold and
download window. A scene does not probe for unrelated Twin data during startup.

### Still open

1. present under the owning root (`assets/` or the Twin) → serve it — **done**
2. else present in that owner's cache → serve it — **done**
3. else declared in an `Assets.toml` → offer it; materialise **on request** — **done**
4. else → unresolved: report it on the `StatusBus` — **open for unrequested USD references**

Step 4 still matters for asset references that have no dataset declaration.
Declared datasets selected by scene policy are reported by the generic artifact
reader when unavailable. The resolver offers missing assets for explicit
provisioning. The desktop application also submits requests from its
[startup policy](asset-processing.md#desktop-startup-assets).

Content addressing by `sha256` (rather than URL hash) remains open, and buys
what path-keyed caches cannot: a changed URL with an unchanged hash is a cache
hit, and a truncated download is detected rather than served.

Per-root manifests compose — whichever root owns the reference owns its
manifest, so a Twin cannot be broken by a workspace rename and neither can
shadow the other. The workspace `assets/` dir is just a root with an
`Assets.toml`, exactly like a Twin.

## Bodies and their textures

The Earth and Moon maps are declared in `assets/manifests/celestial.toml`
and listed in Settings ▸ Data & libraries. Each entry names the body it
belongs to in a domain sub-table:

```toml
[earth.process]
target_resolution = [4096, 2048]
output = "textures/earth.png"

[earth.body]
naif_id = 399
```

`imagery::bind_dataset_body_imagery` walks the registry for entries carrying a
`[*.body]` table and binds the installed artifact onto the globe with that NAIF
id. Adding Mars imagery is a manifest entry; deleting a dataset removes the
imagery. A Twin does the same in its own `Assets.toml`: its entry outranks the
engine's for that body, and replaces it when the download is ready, so the body
wears the stock map until then. No crate holds a texture filename, and `registry.rs`'s old
`texture_path` field — which named files the engine did not ship — is gone.

A scene overrides that default by authoring the map on the body prim:

```usda
def Xform "Earth" ( prepend apiSchemas = ["LunCoCelestialBodyAPI"] )
{
    uniform int lunco:body = 399
    asset lunco:body:albedoMap = @twin:/textures/earth_1970.png@
}
```

Three tiers, weakest first, each overwriting the last in the same frame:
manifest default → `lunco:body:albedoMap` → a `UsdShade` Material bound to the
prim (which says strictly more, so it wins). A Twin can therefore dress its own
Earth without touching the engine's manifests.

Three arrival routes, one code path: downloaded now into the global cache,
found there from an earlier run, or supplied by the Twin in its own authored
tree/cache. The desktop startup policy selects the Earth, Moon and star
maps for background download and processing when they are missing. The
Built-in assets card shows progress and recovery actions. A body with no
imagery renders its own colour (ocean blue, regolith grey).

A derived dataset is only ready when its **completed process output** exists,
not its download. The processor's integrity receipt (`.bakekey` for a leaf, `.pipeline.toml` for a recipe) is part of that
contract, including for directory products such as DEM sites; a partial output
directory is still missing. File-based `map` products also require their
normaliser sidecar (`<output>.mean`); RGB maps write the explicit identity value
`1.0`, while measured grayscale maps retain their sampled mean in normalized
linear contrast space (the PNG itself is sRGB-encoded for the runtime loader).
An in-app fetch
therefore runs the `[*.process]` step before reporting installed. Otherwise the
UI says "installed" while every consumer still finds nothing — the CLI's
two-command flow (`download` then `process`) has no equivalent second command in
the app.

`lunco:body:albedoMap` is not a new mechanism — it is the same asset-reference
pattern used by terrain data (`demSource = @terrain/apollo15@`), standard
`UsdShade` material inputs, and HDRI assets (`UsdLuxDomeLight`). It buys: the
texture is a normal USD reference; its `Assets.toml` declaration selects the
cache or authored Twin path that delivers it; a Twin can share its own body map;
third-party tools see a material instead of a Rust constant; and one logical
asset identity reaches genuinely derived outputs.

The stock maps are global-cache datasets, not release payloads. A Twin may read
`lunco://textures/earth.png`, `lunco://textures/moon.png` and
`lunco://textures/stars.png` from that cache
without owning duplicate bytes. `lunar_color` follows the same rule: it is
declared but not downloaded until a consumer needs it.

## Manifest-driven bundle staging

Each `AssetEntry` may declare exact distribution targets in `bundle`. The
`lunco-assets download --bundle TARGET` and `stage --binary TARGET` commands
use that same metadata, so download selection and delivered selection cannot
drift. Native and web targets stage into the packaged `assets/` tree at each
artifact's logical path. Entries with no target remain user-provisioned resources and
never enter a release by accident.

The sandbox's `components/environment/catalogue_sky.usda` samples the prepared
8192 × 4096 [Deep Star Maps](https://svs.gsfc.nasa.gov/3895/) catalogue raster
from NASA/Goddard Space Flight Center Scientific Visualization Studio
([usage terms](https://svs.gsfc.nasa.gov/help/)). The dataset is keyed by
`engine/celestial/stars`. The sky uses a fixed J2000 orientation with north
at +Y. Camera rotation changes the sampling direction. Translation leaves
it unchanged. The solar disc follows the scene light independently. The
cached map has finite resolution and does not track the observer's epoch.

Package-only manifest inputs (`package_only = true`) are fetched and integrity-
checked by the existing CI bundle download/staging commands. They require a
bundle target and cannot be recommended downloads. The runtime registry does
not admit them. DejaVu Sans is a runtime catalog entry, bundled for offline use
by every native and web application target. The egui theme and USD diagnostic
labels wait until the registry reports the font installed, then load it through
`lunco-assets-runtime`. Desktop startup prepares the font with Earth and Moon
imagery, so a source checkout without the bundle fetches it once. Source libraries are provisioned on request.

Target names distinguish delivery profiles where the same binary has different
packaging owners: `lunica-native`, `luncosim-native`, `lunica-web`, and
`luncosim-web`. Browser source-library bundles retain their explicit library
transport through `lunco-modelica-assets`; they are separate from the native
installer payload.

The downloader qualifies bundle keys as `<group>/<key>` for actionable errors,
but leaves those keys out of opaque on-cache scratch filenames. The process ID
and attempt number provide the uniqueness contract without allowing a manifest
separator or platform-reserved character to become a directory or invalid
filename; the final artifact still lands only at the `entry_dest_path` resolved
above.

The manifest keeps package selection explicit. The packaged `lunco://` reader
checks authored and packaged assets, then the shared global cache. Twin reads
select the manifest-declared owner for each dataset path; unlisted Twin paths
stay in the authored Twin folder.

## Source libraries and resource views

`lunco-assets-runtime::library` is the common installed-source store for native
filesystem and in-memory backends. `LibrarySource::filesystem` prepares a complete,
language-neutral resident inventory through `lunco_assets_core::inventory_files`;
source-language consumers filter that inventory themselves. Installation
records the configured source-library filesystem root independently of source
ordering, so additional engine-owned Modelica roots remain readable without
becoming the user's primary library. Source byte reads
revalidate containment after inventory and consume the resolved path. Source membership
never probes storage during painting. Installations after UI startup prepare
the store on a worker before publication. Relative paths use that owner's
shared validation; native reads use `existing_path_within_root`, including symlink
containment. Absolute source-file reads are accepted only by their owning
installed filesystem root. An unowned absolute file remains the document
admission owner's responsibility. Only `Ok(None)` advances an ordered search;
invalid paths and I/O failures terminate it.

The registered `library://<authority>/<relative>` source pins one installed
source. Its authority is process-local, like a Twin mount authority; authored
content uses its language's portable identity. The native scheme-registry mirror
and byte source share the same selection and containment functions. The source
reader streams native files and borrows resident memory bytes, so a bounded
consumer need not materialize the whole payload before checking its budget.

Default, engine-library and installed-library native sources share
`lunco-assets-core::NativeAssetReader`, a containment adapter which reads and
seeks owned storage handles on the asset I/O workers. Each read consumes only
the caller's buffer, without an independent read-ahead allocation. Payloads,
metadata sidecars and directory queries all validate their owning root. A containment or I/O error terminates
the search; only absence permits the next root. Native source roots must be
absolute. `FileStorage::open_regular_file` supplies the shared admission for
payload, sidecar, direct storage and library streaming reads; nonregular entries
are rejected before opening, including FIFOs with no writer. Path and handle
metadata checks are not an atomic guarantee against hostile filesystem replacement.

Twin readers also open streams before the common reader applies its byte limit.
Native handles use the same storage admission; OPFS holds an immutable File
snapshot and sends demand-driven slices of at most 8 KiB through Rust channels.
The browser-local task retains JavaScript values and exits when the reader is
dropped. Seeking after a cancelled read retains response offsets. Resident Twin
overlays share their immutable byte Arc without copying it at open.

`lunco-assets-core::registered_read` owns bounded reads through registered
sources and admitted directories. USD preparation and UI byte loading consume
that owner. `lunco_ui::ResourceAddresses` holds one resolver for each scheme: a
language registers the function that turns its address into an
`AssetReadTarget`, not bytes or another reader. Standard `file:` URIs use
`lunco-storage` decoding, while internal logical addresses retain literal `#`
and `%`. Scheme names normalize to lower case; package names, authorities and
filename case remain unchanged.

Document views of admitted directory sources retain the directory's source-set
identity. Independent document-backed packages have document-scoped registrations;
duplicate namespaces fail with their source paths, rather than replacing another
document. Directory owners retain per-file declaration provenance: fresh document
parses replace that file's facts without removing sibling-file members. Pending
or invalid parses reject resources visibly. Saves commit facts to the existing
owner, including while an older worker admission is in flight. Closing a view
drops its unsaved overlay and preserves saved facts; replacing a Twin retires
that Twin's roots and dependent UI caches.

Native file/directory renames relocate each affected source root, saved file,
package provenance and document overlay together. Pre-rename admission results
are fenced immediately. After the document/class/save transaction, the existing
worker reloads affected disk roots in stable registration order; parsing and I/O
stay off the UI thread. Closed sources follow the same relocation path.

The storage URI boundary accepts RFC 8089's authority form (`file:///path`)
and minimal absolute form (`file:/path`); both use the maintained `url` crate
for native conversion and reject malformed escapes, queries and fragments.

The workbench's `OpenAssetResource` shows the same addresses in the resource
window, the application surface `resource` (`ui/resource.html`). Its owner,
`lunco-workbench/src/resource_preview.rs`, reads the bytes off the main thread
and shows them as text in a read-only `<code>` element or as a picture through
`RuntimeUiImages`. Invalid links handled by a registered scheme remain in-app
with their diagnostic. The shown text is bounded by
`asset_ui.max_text_preview_bytes`; resource reads use
`asset_ui.max_resource_bytes`. The window shows what was read when it opened;
Reload reads it again. Closing the window or the Twin drops its bytes and image.

The path of a long address is cut and shown whole as a hint, and Copy address
copies it. A picture is at most as wide as the window and scrolls when it is
taller. `assets/scenarios/tests/dialogs.rhai` checks a text, a picture, a missing
file and an address of an unknown kind.

TODO — browser HTTP allocation: the registered browser directory source uses
Bevy's `HttpWasmAssetReader`, which buffers the full response before returning a
reader. Its allocation therefore precedes the common consumer budget. Replace
that backend with bounded streaming through the shared transport/asset owner,
and add a browser regression for an oversized HTTP payload. OPFS streaming
coverage does not establish this HTTP contract.

Native source-directory preparation uses the storage owner's ordered listing,
shared root containment and canonical identity checks. Escapes, repeated
files/directories and enumeration failures produce admission diagnostics;
source sets cannot silently include an outside file or a partial traversal.

Native directory identities are admitted by `canonical_directory_root` before
source-store installation. Registered roots are absolute, canonical directories;
symlink/case spellings cannot create another source identity. Installation is
idempotent for the same ordered store and rejects a different store during the
application lifetime. A missing optional cache is `Ok(None)`; an invalid explicit
library override, malformed store or failed canonicalization is an error. Dataset
provisioning cannot replace that rejection with an unrelated cached library.
The settings panel reads the admitted resident root and performs no filesystem
resolution during painting.

Explicit native `file:` views use the storage boundary and its native filename
contract. They do not reinterpret a native filename as a portable asset path.
Language source identities require exact UTF-8; source discovery reports an
unrepresentable path instead of dropping components or replacing bytes. Reloading
an open resource is an explicit typed request which retires its byte/texture
entry and decoder generation before reading again.

Native scene data admission uses the composed USD snapshot and canonical live
asset edits, consumed by the dataset registry's artifact identity matcher.
`SceneDatasetRequirements` supplies the query/UI's `required_for_scene` facts;
recommendations are optional catalog priorities. The native preparation queue
honors the shared download concurrency setting, and the simulation progress
owner keeps scene requirements held through queueing, failure and cancellation.
See [artifact processing](asset-processing.md) for owner/lifecycle details and
[geo-assets](../../skills/geo-assets/SKILL.md) for production verification.

Native asset-backed application entry points run through
`lunco-assets-runtime::run_asset_app`. This owner retains source-event receivers
through native watcher retirement after `App::run` ends. Source identities and
registration still come from the canonical scheme registry; the nameless Bevy
source is included explicitly. See the shutdown contract in
[deterministic runtime boundaries](62-deterministic-runtime-and-async-boundaries.md#gpu-application-shutdown).
