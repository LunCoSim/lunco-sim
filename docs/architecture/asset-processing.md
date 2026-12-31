# Artifact processing recipes

> Status: Active · Audience: asset pipeline and Twin authors

`Assets.toml` authors source declarations, processing parameters, dependency
steps and delivered artifacts. The application `dataset_catalog.rhai` policy
discovers and decodes those documents, lowers preparation steps to explicit
native operations and orders their dependencies. The `assets.provision.plan`
policy chooses which sources and recipes to run. `lunco-assets` admits jobs;
`lunco-assets-processing` executes the validated operations. CLI and application commands use
the same processors and publication transaction. No processing view is required.

On Twin admission, route declarations are read through the platform storage
backend and installed before `TwinAssetMounted` is published. Native hosts read
them on an I/O worker; browsers read them asynchronously from OPFS. Scene
consumers therefore resolve every declared output through its selected owner
from their first read.

## Ownership

| Concern | Owner |
| --- | --- |
| Source identity, root order, containment | `lunco-assets-core` and `lunco-storage` |
| Catalog discovery, ordering, parameter inheritance and acquisition plan | Application Rhai (catalog and provision policies) |
| Recipe types, validation, receipts and installed state | `lunco-assets-datasets` |
| Download, integrity, archive install | `lunco-assets-download` |
| Decode, projection, raster math and artifact transaction | `lunco-assets-processing` |
| Source GeoTIFF projection and sample registration | `lunco-geotiff` |
| Custom step selection and parameter decisions | Authored Rhai |
| Custom pixel calculation | Authored WESL |
| Physical calculation | Authored Modelica through the existing compiler/batch runner |
| Craters, overzoom, edits, scatter and composed-surface products | Existing USD terrain layers and terrain owners |

Asset preparation produces the base DEM and source-backed material maps.
Procedural terrain layers stay in USD. The native terrain runtime composes
analytic crater/overzoom contributions with the base in `SurfaceOracle`.
Visual meshes, colliders, queries and geometry-dependent derived maps consume
that composed surface. Rasterizing the worker's crater stamp helper in an
asset recipe does not reproduce the native analytic model. Exporting a complete
composed surface is a separate terrain-owner operation, not an implicit asset bake.

## Manifest contract

A leaf `[asset.process]` selects one registered native processor. A compound
recipe selects `kind = "pipeline"`, one output directory, and a typed
`[asset.process.pipeline]` table:

```toml
[surface]
name = "Prepared study surface"
url = "https://example.org/height.tif"
dest = "sources/height.tif"
sha256 = "<source SHA-256>"
recommended = true

[surface.process]
kind = "pipeline"
output_root = "cache"
output = "terrain/study"
center_lat = -85.0
center_lon = 30.0
window_m = 1024.0
target_resolution = [257, 257]
frame = "MOON_ME"

[surface.process.pipeline]
artifacts = [
  { from = "height", source = "materials/textures/heightmap.tif", path = "materials/textures/heightmap.tif", kind = "dem", dimensions = [257, 257] },
]

[[surface.process.pipeline.steps]]
id = "height"
input = "source"
kind = "dem"
output = "height"
```

The Twin's `Assets.toml` keeps download inputs in `.cache` by default; set
`shared = true` on an entry to use the configured global cache. A processed
output also defaults to that selected cache. Set `output_root = "twin"` to
publish the prepared artifact at the explicit Twin-relative `output` path, so
the Twin carries it as authored content. The runtime follows that same route
for the artifact's `twin://` address and does not inspect other copies.

An entry with `auto = true`, an HTTPS `url` and a 64-character `sha256` is
downloaded as soon as its manifest's scope is ready, also if no scene needs it, so fonts and
similar assets arrive without a request. A shared artifact is then loadable at its `lunco://`
address and is reloaded there when it arrives.

`source` is the entry's primary download. `pipeline.sources.<id>` declares
additional raw `AssetEntry` downloads with their own URL, checksum, destination
and shared-cache choice. One request obtains the complete input set, including
when the primary source is already cached. Nested processing declarations are
rejected: ordered steps express computation within this recipe.

The catalog policy inherits the enclosing process's scalar settings and applies
step overrides before converting to explicit native operation arguments. A DEM and orthophoto therefore share crop coordinates while choosing
different output resolutions. Step inputs name `source`, a declared source/code input, or another step.
The catalog policy chooses stable topological order and rejects cycles or missing inputs. Scratch outputs must be distinct and cannot overlap.
Each artifact names its producing step or a downloaded source, an optional file inside its directory,
the final relative path, format (`dem`, `image`, `timeseries`, `file`) and optional dimensions.
The artifact table is the final consumer contract; a planner cannot replace it.
With `steps = []` a recipe only publishes downloaded files in one directory: use it for a prepared map whose files have several addresses.

### Merging height maps

`dem_merge` fills the voids of one height map from others, for ground that no
single product covers. Prepare each map with its own `dem` step on the same
grid, leave the voids of the better ones open with `voids = "keep"`, and merge:

```toml
[[site.process.pipeline.steps]]
id = "near"
input = "source"                 # 4 m stereo map, a strip through the site
kind = "dem"
output = "near"
voids = "keep"                   # default "fill" interpolates them

[[site.process.pipeline.steps]]
id = "far"
input = "lola"                   # 80 m altimeter map, everywhere
kind = "dem"
output = "far"
filter = "cubic"                 # default "bilinear" shows 80 m cells as facets
source_height_offset_m = -1742587.3

[[site.process.pipeline.steps]]
id = "height"
input = "near"                   # best map
kind = "dem_merge"
fill_from = ["far"]              # maps behind it, best first
feather_m = 100.0
output = "height"
```

`filter` on any projected step chooses how a georeferenced source is read between
its samples. `"cubic"` (Catmull-Rom) has no creases, which matters when a map is
stretched to a much finer grid and lit by a low Sun. It adds no detail, and may
overshoot a little at a cliff.

A measured sample of the best map is kept unchanged, except within `feather_m`
of its last measured sample, where it fades into the map behind it. Omitted or
0, the maps meet in a step. Every map must be on the same grid: equal centre,
`window_m`, `target_resolution`, `output_projection` and `frame`. Vertical
datums are not guessed. The step prints how far the maps lie apart where both
measure; correct a constant difference with that map's `source_height_offset_m`.
Voids that no map fills follow the rule of a single `dem`: up to 5 % are
interpolated, more is an error.

Ground filled from a coarse map lacks the craters that map cannot show, and looks
smooth beside the fine one. `dem_craters` adds invented craters of those sizes,
in the numbers old lunar ground carries. Put it between the coarse `dem` and the
merge; the measured ground laid over it then keeps its real craters only:

```toml
[[site.process.pipeline.steps]]
id = "rough"
input = "far"                    # then merge with fill_from = ["rough"]
kind = "dem_craters"
output = "rough"
crater_radius_m = [14.0, 120.0]  # from two grid steps to half the window
crater_share = 0.2               # of the equilibrium density, about 0.08 / D² per m² wider than D
seed = 11                        # the same seed gives the same craters
```

Most of them are old and shallow. Choose `crater_share` by comparing the relief of
the invented ground with the measured ground beside it: at a lunar site near the
south pole 0.2 matched a 4 m stereo map, and the default 0.5 was too rough.
Say in the Twin's documentation that they are invented. Craters finer than the
grid belong to the scene's `fine_craters` layer. An orthophoto that covers only
part of the window needs `max_void_fraction` on its `albedo` step (default 0.02);
ground without a photo gets the even base tone.

Use this for one surface inside one window. For a wide map around a detailed
one, keep two datasets and join them in the scene with `regionalDemSource`,
`regionalBlendM` and `regionalHeightOffsetM` on the `dem` terrain layer: the
far map can then be coarser. For Earth imagery on a latitude/longitude grid,
use a `composite` entry.

`coverage` emits a node-aligned PNG mask: 255 where source resampling has finite
coverage, 0 where the DEM processor must interpolate or the source is absent.
It describes coverage, not additional measurements. `zero_is_nodata = true`
explicitly selects an orthophoto-style zero mask. DEM, albedo, map and normalmap
operations share projection-aware sampling. Source polar stereographic
(north/south), equirectangular and orthographic GeoTIFFs use their standard spherical CRS,
false origin, scale, tiepoint and area/point registration. Earth GeoTIFFs in
WGS84 geographic coordinates (EPSG:4326) or WGS84 UTM (EPSG:326xx/327xx) are
sampled on the ellipsoid and cropped onto the Earth sphere; their recipe must
declare `frame = "WGS84"`. Other CRSs, and spherical planetary projections on
an ellipsoid, are rejected. See
[DEM georeferencing](57-dem-georeferencing.md#earth-wgs84-sources-on-the-simulation-sphere). PDS `SIMPLE CYLINDRICAL`, `EQUIRECTANGULAR`, and polar stereographic sources with an
explicit spherical radius, east-positive longitude, map scale and line/sample
projection offsets use those pixel-centre coordinates directly. The processor
reads only the required PDS rows and columns. Other plain rasters and PDS
products retain their extent-based processing contract. Output crops default to a centred
equirectangular GeoTIFF; `output_projection = "orthographic"` selects a
tangent-plane crop from a georeferenced source. The processor reads
only source TIFF chunks intersecting requested grayscale DEM, coverage, albedo
or normal-map samples.
DEM artifacts retain f64 values through processing and float64 storage.
The PDS decoder applies the label's sample scale and offset; the DEM recipe
must explicitly convert those decoded values into metres and the intended
vertical datum with `source_height_scale_m_per_unit` and
`source_height_offset_m` when required by the product.
For a source already photometrically normalized to a stated reference geometry,
`kind = "albedo"` with `albedo_input = "normalized_reflectance"` preserves
valid linear samples and writes their coverage into PNG alpha. RGB is
coverage-premultiplied in linear light; consumers divide by filtered alpha and
use it when compositing. An unobserved pixel is not black terrain.
This mode does not turn reference-geometry reflectance into intrinsic albedo.
The bake identity includes a detached PDS label as well as its image, so a label
change invalidates the processed result. Pinned source checksums and bake keys
hash files incrementally rather than loading a large source into memory.

## Time series

`kind = "timeseries"` turns a CSV or JSON table of measurements into one JSON
artifact with UTC times, units and explicit gaps:

```toml
[weather]
name = "Hourly weather"
url = "https://example.org/weather.csv"
dest = "sources/weather.csv"
sha256 = "<source SHA-256>"

[weather.process]
kind = "timeseries"
output = "data/weather.json"

[weather.process.series]
format = "csv"                  # or "json"
source = "Example weather service"
license = "CC BY 4.0"
skip_lines = 3                  # lines before the CSV header
missing = ["-999"]              # texts that mean "no value"
max_gap_s = 3600
gap_policy = "invalid"          # "reject", "invalid" or "hold"
time = { column = "time", format = "iso8601", utc_offset = "+00:00" }
channels = [
  { name = "rain", column = "rain (mm)", unit = "m", scale = 0.001, interpolation = "hold" },
  { name = "temperature", column = "temp (°C)", unit = "K", offset = 273.15, interpolation = "linear" },
]
```

- **Table.** CSV also takes `delimiter`. JSON is an array of objects or an
  object of equally long arrays; `records = "hourly"` names it inside the
  document by a dotted path.
- **Time.** `format` is `iso8601` (when omitted), `unix_s`, `unix_ms` or a
  strftime pattern. A time that does not state its UTC offset needs
  `utc_offset`; without one, preparation fails instead of assuming UTC. A
  fixed offset cannot describe local time with daylight saving. Times must
  increase from row to row.
- **Values.** The stored value is `source * scale + offset`, in `unit`
  (`"1"` for a dimensionless quantity). An empty cell, JSON `null` or a
  `missing` text is no value and is stored as `null`, never as zero. Any other
  text that is not a number fails and names its line.
- **Gaps.** An interval longer than `max_gap_s` between two samples of a
  channel is a gap. `reject` fails preparation and names the first one;
  `invalid` and `hold` record every gap, meaning no value inside it or the last
  sample carried through it.

### Daily and other period totals

`totals` stores the totals of equal UTC periods instead of the samples, for
example daily rain from an hourly gauge:

```toml
max_gap_s = 3600
gap_policy = "invalid"
totals = { boundary_s = 0, duplicates = "first", late = "reject" }
channels = [
  { name = "rain", column = "rain (mm)", unit = "mm", interpolation = "hold", total = "increment" },
  { name = "water", column = "meter (L)", unit = "L", interpolation = "hold", total = "counter" },
]
```

- **Period.** It starts `boundary_s` seconds after 00:00 UTC and lasts
  `period_s`, a day when omitted. A sample at the boundary belongs to the period
  it ends.
- **`total = "increment"`.** A sample is the amount since the sample before it
  and counts at its own time.
- **`total = "counter"`.** A sample is the reading of a counter that only grows.
  The difference between two readings is spread evenly over the time between
  them. A reading lower than the one before is a reset: the amount around it is
  unknown, so it is left out and the period is incomplete.
- **Repeated and late rows.** `duplicates` is `reject`, `first` or `last`;
  `late` is `reject`, `drop` or `sort`. Both must be stated.
- **Coverage.** An interval longer than `max_gap_s`, or one that ends in a
  missing value, is not accounted for. `<name>_coverage` holds the share of each
  period that is. Only a fully covered period without a reset has a total; the
  others have no value, never zero. A gauge that reports only when it rains
  cannot show that it was working, so give it a `max_gap_s` that says how long
  its silence means no rain.

A total is stamped with the end of its period, when it becomes known, and stands
for one period after that. Connected through a dataset prim, yesterday's total
arrives at the boundary, and `valid` is 0 on the day after an incomplete one.

`period_totals(samples, options)` applies the same rules to samples a script has
collected, and also returns the partial amount of an incomplete period.
`assets/scenes/tests/dataset_totals.usda` covers both.

The artifact states `source`, `license`, `source_sha256`, `start_utc`,
`end_utc`, the gap terms, `time_unix_s`, and for each channel its `unit`,
`interpolation`, own coverage, `missing` count, `gaps` and `values`. Its
SHA-256 is in the completion receipt beside it, as for every leaf artifact.
To drive a scene with it, name it on a `LunCoDatasetAPI` prim, which
[publishes its channels as ports](22-domain-cosim.md#reference-data-as-a-participant).
Rust consumers read it with `lunco_assets_datasets::timeseries::TimeSeries`,
which rejects a file whose coverage does not match its samples. Rhai reads it
with `twin_read` and `parse_json`. Once the source file is in the cache,
preparation and loading need no network.

## Dynamic code

### Content-cache policy

Rust owns artifact keys and freshness for processed assets and compiled
Modelica DAEs. The optional deterministic
`artifact.cache.policy(facts: Map) -> Map` hook chooses `action = "reuse"` or
`action = "rebuild"` for one artifact. Facts include the artifact kind, owner
scope, portable logical id, cache key, and whether an exact valid hit exists.
The application policy reuses exact hits. A Twin can replace this hook in its
`scope = "twin"` policy manifest to rebuild selected assets more often, while
the Rust owner still rejects attempts to reuse a missing or stale key. Explicit
`assets::rebuild` always wins over policy. Rebuilt processed assets publish
through the existing atomic transaction, keeping the last good artifact
visible until a replacement succeeds.

For a simple processed dataset with its declared source available, registry
admission checks the leaf `.bakekey` integrity receipt against pinned source
identity (or the current source bytes), its complete artifact inventory and process
declaration. A mismatch reports the artifact as missing; with its inputs
available, the ordinary **Prepare** action dispatches `ProcessDataset` and
recomputes it. **Rebuild** remains the explicit forced action for an installed
artifact.

The same hook is used for the compiled Modelica artifact cache. A `.mo` edit or
changed declared source dependency produces a new content key and recompiles;
the Twin policy can also force regeneration of an exact compiled hit. Modelica
source files remain authored Twin assets, while compiled DAEs remain in the
shared machine cache because they are compiler- and platform-specific outputs.

For example, a Twin may replace the default policy with a targeted rule:

```rhai
fn pad_cache_policy(facts) {
    if facts.scope == "twin"
        && facts.artifact_kind == "processed_asset"
        && facts.logical_id == "cache/textures/landing_pad.png" {
        return #{ action: "rebuild", reason: "refresh the pad presentation bake" };
    }
    if facts.cache_hit {
        return #{ action: "reuse", reason: "content key matches" };
    }
    #{ action: "rebuild", reason: "content key changed" }
}
```

The hook is evaluated by the worker at the cache boundary, outside the
simulation tick. Rebuilds do not block rendering or mutate a live simulation
participant; Modelica source replacement follows its existing compiled-source
admission and lifecycle boundary.

`pipeline.files` maps input names to portable authored paths. These are resolved
through the same owner roots as other assets, read on the worker, hashed and
copied into a per-job snapshot. Code retains its relative directory layout.
Declared raw files that are siblings remain siblings in that snapshot, including
PDS image/label pairs. All dependencies must be declared; no code reader falls
back to the process CWD. A file may use `lunco://` to select reusable engine code.

### Rhai planning hook

`planner = { source = "policy", entry = "plan" }` selects a declared code file.
This is the recipe-local `assets.process.plan(facts: Map) -> Map` seam, compiled
with `lunco-hooks-rhai::RhaiHook` and the existing typed `HookValue` ABI. It does
not install a second application/Twin policy manifest or a live-World engine.
Its scope/lifetime is one immutable asset-preparation attempt, with no simulation
clock. The reflected declaration is non-installable because the recipe owns
the exact source binding. The supplied facts contain `plan`, inherited
`settings`, input hashes and native `processors`. Return the modified `plan`:

```rhai
fn plan(facts) {
    let plan = facts.plan;
    plan.steps[0].source_height_offset_m = -10.0;
    plan
}
```

The owner validates and consumes the returned topology. Input/code ownership
and final artifacts cannot change. No planner means execute the declared plan.
An authored compile error, thrown exception or malformed result is a terminal
job failure. The shared hook interpreter rejects filesystem imports; helper
functions may live in the declared source. Cancellation interrupts evaluation.

### Bounded texture decoding

A `kind = "texture"` recipe may set `max_decode_bytes` to a positive integer
number of bytes. This sets the native image decoder's allocation budget before
decoding the source; it does not reduce the image or change its sample encoding.
Without an asset override, the worker snapshots the owning Twin's
`[settings]."assets.texture_decode_max_bytes"`; when absent it uses the
persistent Settings > Data & libraries > Texture preparation value
(`asset_processing.texture_decode_max_bytes`), whose default is 1 GiB.
The owning Twin is selected by the dataset's root, independently of UI focus.
Both application preparation paths and the CLI use this policy. Changes apply
to the next job, not to an already running decoder. A budget change does not
alter pixels or invalidate a valid cached artifact; Rebuild explicitly reruns
preparation. A source that
exceeds its budget fails preparation with the decoder error; zero, negative and
non-integer values fail configuration. There is no unlimited retry.

Large scientific rasters may need both an output buffer and temporary decoder storage. For
example, a Twin can set `assets.texture_decode_max_bytes = 1073741824` (1 GiB) for a large 16-bit
elevation source, and use `color_space = "linear"` with a `target_resolution` inside the
renderer's texture limit. The budget covers the decoder, not later resampling or other allocations.

### Block-compressed textures

`compression = "bc7"` on a `kind = "texture"` recipe or step writes a KTX2 file
with the complete mip chain in BC7 blocks, and `output` must end in `.ktx2`:

```toml
[earth.process]
kind = "texture"
target_resolution = [4096, 2048]
compression = "bc7"
compression_quality = "fast"     # default; "basic" and "slow" search longer
output = "textures/earth.ktx2"
```

The GPU reads the blocks as they are, so such a map takes a quarter of the
graphics memory of a PNG and loads without decoding. The width and height must be
divisible by 4. Compression loses a little: use it for color maps, and compare the
result before you use it for others. It holds 8 bits a channel, so a 16-bit
`linear` source is refused. For `linear` data the mip chain averages the plain
values. All qualities give files of the same size; the longer ones gain less than
half a decibel on the stock maps.

Like every product, the file lies in the cache and its receipt records the
parameters, so a changed parameter prepares it again. `lunco-texture` owns the
encoder. A shader texture is unpacked while loading for a device that cannot read
BC blocks, such as most phones; a map on a `UsdUVTexture` needs a device that can.

### WESL image steps

The desktop composition (`lunco-luncosim-ui`) enables `shader-processing`;
standalone CLI builds can opt into the same feature. The headless server links
no GPU stack, so a `shader` step fails there and names the missing feature. A `shader` step selects `shader = "kernel"`
from declared WESL/WGSL inputs, `uniforms = [1.0]`, explicit
`input_color_space` / `output_color_space` (`linear` or `srgb`), target dimensions,
and `timeout_s`. The dynamic file supplies:

```wgsl
fn process_pixel(p: vec2<u32>, size: vec2<u32>, color: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(color.rgb * parameter(0u), color.a);
}
```

The engine-owned compute ABI supplies `input_pixel`, `parameter`, image sizes,
dispatch and readback. Declared shader file names are also virtual WESL module
names for imports. Only those captured sources enter compilation. The default
input colour passed to the function uses nearest sample mapping between input
and output dimensions; a kernel can explicitly select other input samples.
The result is an RGBA8 image artifact. Conversion to GPU f32 and image encoding
are explicit rendering boundaries; this stage does not replace canonical f64
DEM preparation. Device limits, compilation, output finiteness and dimensions
are checked. A missing GPU or feature is a visible failure, not a CPU fallback.
GPU artifact bytes are recorded by hash; cross-device bitwise regeneration is
not promised.

### Modelica steps

Desktop composition enables `modelica-processing`; the CLI can enable it too.
A `modelica` step reads a declared `.mo` input, explicit `class`, `bounds`
(`t_start`, `t_end`, optional `dt`, tolerance/solver), finite Real `inputs` and
`overrides`, `timeout_s`, and optional shared `RunResultLimits` in `limits`.
Other declared `.mo` files are the explicit source set. The admitted compiler
does not discover undeclared source libraries. `ModelicaCompiler` and the shared
`drive_run` supply compilation, solver selection, numeric execution, result
budgets and cancellation. The artifact is the typed `RunResult` serialized as
TOML, including f64 time series and metadata. It is suitable for calibration,
lookup tables and physical preprocessing. No second solver is implemented.

### External steps

An `external` step declares `program`, a string-array `args`, positive
`timeout_s`, explicit `tool_version`, and optional string-table `env`.
Whole arguments/environment values `{input}`, `{output}` or the id of a declared input in braces
resolve to snapshot/scratch paths. Arguments are passed literally without a
shell. The child receives only the declared environment; dependencies and tool
version belong to the recipe. Logs are captured and a bounded tail accompanies
failure. Nonzero exit, cancellation, timeout, absent outputs or invalid artifacts
prevent publication. External code is trusted native execution; staging is an
artifact admission boundary, not an operating-system sandbox.

## Publication and readiness

All steps run inside the existing bounded host worker mechanism. The
delivery, scratch files, and rollback backups have separate directories in
private staging on the destination volume. Snapshots and artifacts copy file
contents into preparation-owned files with inherited directory permissions.
Scratch cleanup happens after the publication attempt and logs any failure
with the staging path. Output/source overlap, escaping links, missing/non-finite
DEMs, bad dimensions and incomplete images fail at the owner. Input bytes are
checked again before publication. The existing shared commit barrier prevents
a closed Twin's job from publishing late.

The bundle contains the authoritative `.pipeline.toml` receipt. It records its
effective recipe key and the
declaration hash, hashes of all source/code inputs, resolved executed step
settings and output checksums. The bake key also covers the effective plan and
processor version. The registry reports installed only for a complete bundle
matching the declaration, pinned source identities or current input hashes,
code bytes and output inventory. A prepared bundle with all raw sources pinned
can load without downloading those files again. An incomplete authored
directory continues to shadow its cached counterpart according to the common
resolver; it is reported incomplete rather than silently bypassed. The worker
validates that same consumer-facing selection before reporting installed.
Publication reloads declared bundle members and dynamically consumed archive
members through the shared asset server. Failed handles are requested again
once at publication, synchronously entering Loading before consumers observe
the installed declaration. Loaded handles use ordinary reload. Consumers retain
their original request through source decoding and dependency publication;
a fresh loader failure remains terminal. No timeout, frame delay or repeated
retry substitutes for the asset server's load state.

`RequestDataset`, `ProcessDataset`, `CancelDataset` and `ListDatasets` remain the
public workflow. `ProcessDataset { id, force: true }` and CLI `process --force`
rerun stages even when the receipt is current; normal preparation reuses valid
work. On Windows, publication retries renames that return access denied, a
sharing violation, or a lock violation. It makes up to three retries after a
complete rollback, with bounded delays outside the commit barrier. If rollback
itself fails, the error identifies the operation and the directory holding
recovery files. A separate completion stamp is retired before replacement and
restored only after its payload. Preparation reports the active phase and
includes the failed file operation and paths in its error.
The query's `recipe` field reports declared steps and logical artifact URIs.
`lunco-assets verify
--twin <root> [-a <key>]` uses the same registry checks; without a key it checks
recommended datasets. Packaging must include the cache, receipt and declared
inputs, then verify the extracted Twin. Missing source for an explicitly
selected CLI process is an error.

Validation combines pure projection/parser/transaction tests with authored
Rhai verdicts through the production application, including failed processing,
code changes, artifact integrity and cold-cache terrain admission. The native
shader and Modelica feature paths must be exercised when changing their adapters.

The provisioning dialog presents source verification separately from
artifact preparation. Source facts (`inputs`, `inputs_ready` in `ListDatasets`)
are captured on admission/download/processing workers and committed with the
operation's existing progress channel. UI/query reads never hash files. Rhai
chooses Download, Prepare, Cancel and retry wording from those typed facts;
HTML/CSS shows the source URL, verification count, active operation and full
failure detail. Dataset details show each input's selected cache and
manifest-relative path, plus the prepared output owner and path. `Twin folder`
identifies a deliberately shareable non-cache artifact. The diagnostic names
the single manifest-selected output path; a file at another Twin or cache
location does not override that selection.
The shared `OpenWebUrl` shell command validates absolute HTTP(S) addresses and
uses the existing egui browser adapter; runtime UI forwards a typed URL action.

Settings ▸ Data & libraries groups assets by owner, filters by asset/source name,
and uses the same Rhai row policy for source readiness, processing status, errors
and actions. Source details and transfer tuning are collapsed until requested.
Prepare, Rebuild and Cancel dispatch typed commands through the existing tool.
Rebuilding changes the artifact cache. Reload scene applies rebuilt terrain
through the supported full scene lifecycle, including normal physics admission.
Manifest changes are admitted when the Twin is opened.

The provisioning dialog also consumes typed readiness, runtime-fault, transport
and scene-preparation snapshots. With a window these facts, the dataset registry
and `SceneDatasetRequirements` are the simulation's, mirrored to the window World
that draws the dialog. Required terrain holds ticks through source
preparation, DEM admission and resident collision support. The dialog also reads
the terrain owner's derived-map and camera-cover progress. Once the files are
installed it can show **Building terrain maps** or **Preparing terrain views**
while the simulation is already ready. Closing the dialog leaves transport
alone, including a manual pause.

## Desktop startup assets

`lunco-luncosim-ui` invokes the application-owned `assets.startup.select`
hook once when the desktop engine catalog is published. It sends an
`Array<Map>` of dataset IDs, scope kinds, groups, keys and lifecycle states.
The hook runs in Application/Lifecycle/Start with no simulation clock and
returns an ordered array of declared dataset IDs. The shipped
`startup_assets.rhai` policy selects the Earth and Moon engine declarations
and the DejaVu Sans UI fallback font.
Change that policy to select other resources on the next launch.

Rust validates the complete returned list for unknown or repeated IDs before
queuing work. Missing entries use `RequestDataset`, including existing
verification, processing and cache publication. Installed entries are reused.
An absent policy schedules no work, and an invalid result reports a dataset
diagnostic and queues nothing. The application policy layer owns this call
even if a Twin installs another implementation of the same seam.

The separate, dismissible Built-in assets card projects the same registry
states through the application `assets.provision` policy. Settings ▸ Data &
libraries keeps progress, diagnostics and retry available after dismissal.
When a scene-data notice is open, it takes the foreground and reports that
built-in downloads continue in the background. Dismissing the scene notice
restores the built-in card if it is still open. Both scopes share the
configured transfer limit and keep their own lifecycle.
Startup provisioning adds no simulation hold. A scene that explicitly refers
to any missing declared artifact still uses the scene-readiness contract below.
Browser, server and windowless runs use their regular artifact paths.
The production `test_download_policies.rhai` gate covers startup selection,
Twin exclusion, progress, failure and completion.

## Scene requirements and admission

USD composition owns scene dependency facts. The dataset scope resolver binds
both composed and runtime dependency references to the current asset mount.
The stage projection worker
snapshots active asset values (scalar/array/time sampled) and binary references;
unselected variants and inactive prims are excluded. Live asset edits refresh
only affected properties/subtrees through the canonical stage owner. The native
USD runtime matches logical identities through `DatasetRegistry.declared_artifact`,
including explicit pipeline members and archive directory members, then publishes
scene-scoped `SceneDatasetRequirements`. It waits for manifest discovery before
asserting completeness. A `SceneDatasets` progress hold persists until every
required declaration has a verified artifact available, independently of an
optional rebuild in progress. Teardown releases the exact scene hold and
clears requirements; byte/worker completion never controls transport Play/Pause.

A USD layer that a dataset delivers can be missing when the scene is composed.
The load then waits for it like for other required data, and the loading notice
names the file and the received size. When the layer is installed, the load reads
its sources again and builds the scene a second time before it commits, so no
script or physics step sees the incomplete scene. A layer that arrives but still
cannot be read is tried once; the `usd.scene_composition` policy then decides.

Installation publishes a dataset ID and its exact owning scope after verifying
the committed artifact. The registry resolves that lease to the live asset
reader address and refreshes existing typed handles for the root, declared
pipeline members, and concrete members referenced by scene requirements.
The public artifact URI remains stable across mounts. The registry waits for
any read already in flight at publication, then refreshes the path once under
the same scope lease. A closed mount cannot refresh a replacement Twin.
The text-artifact reader uses the same mounted address and starts a waiting
read on installation.

`ListDatasets.required_for_scene` and the provisioning hook consume that same
resource. Its `optional` set names the datasets the `readiness.presentation`
policy lets the scene run without: they hold nothing and open no prompt.
Recommendations do not define scene requirements. The prompt shows
required data. Settings includes required, built-in, recommended and optional
rows. Closing the prompt keeps a missing scene paused, and the loading notice
then names the missing data under **Scene data** instead of the scene load. Required consent has
no persistent suppression setting.

### What starts by itself

`lunco-assets` asks the application policy `assets.provision.start` which idle datasets
start without a request, each time the registry or the scene's requirements change. A row
gives `id`, `scope`, `group`, `auto`, `required_for_scene`, `downloaded` (all sources are on
this computer and only the preparation is left) and `verifiable` (each missing source has an
HTTPS address and a checksum). The policy returns dataset IDs. `dataset_start.rhai` selects
what is downloaded, and what is verifiable and either required or `auto`.

Only a dataset in state `missing` is offered. Failed and cancelled work waits for the user, so a
download that cannot succeed does not repeat. The host refuses a selected download that is
not verifiable. Each selected ID becomes a `RequestDataset`, with the usual plan, limits and
progress. A scene test run with `--datasets` uses the same path; without it the run ends and
names the missing data. Tests: `test_download_policies.rhai`, the scene
`runtime_dataset/runner.usda`.

Runtime dependencies use this same scene lease and registry. Actual Rhai
scenario and tool-library consumers traverse their loaded source/import graph
before execution; missing declared imports add their concrete URIs to
`RuntimeAssetRequirements`. Literal imports inside functions are included.
Catalog scans and preloads do not create requirements. Timeline text and dataset
text consumers also admit their requested identities. Dataset discovery and
artifact installation remain separate from source parsing and physics readiness.

For a URI selected by running code, `assets::require(uri)` dispatches the typed
`RequireAsset` command. The command resolves the public URI against the current
mount before declaring use. It can do so without starting a download or blocking
the calling Rhai function. Its acknowledgement means the requirement was
accepted, not that the bytes are ready. Event-driven code consumes the artifact
after `DATASET_INSTALLED` using its ordinary loader/ready event; the dataset text
reader retains and resumes its original request automatically. Arbitrary
partially executed scripts are never replayed. File-backed Rhai imports retain
the existing string-literal contract. An undeclared URI is a terminal command
rejection naming `Assets.toml`; malformed downloaded source faults the scene
with the loader diagnostic. New runtime requirements reopen the window even
when the user dismissed an earlier request. Scene teardown retires the exact
requirement set. Browser hosts keep their own fetch transport and reject the
desktop provisioning command explicitly.

Explicit requests enter a FIFO preparation queue limited by
`DownloadSettings.max_parallel_downloads`. Queued jobs can be cancelled without
starting a worker. Closing a Twin removes its queued work and retires active
workers behind the commit barrier. Transfer progress identifies the current
source; its percentage applies to that file. Recent Events records queue,
source and processing-step changes, completion, cancellation and full errors.

Native processing and directory transactions run on Linux, Windows and macOS.
The planner receives `platform.os` and `platform.arch` for explicit authored tool
selection. External programs receive literal arguments and declared environment,
without shell expansion. The native CI matrix exercises publication/replacement,
external processing, transfer cleanup and recovery, including Unicode/spaced
paths. Browser hosts retain their separate asset transport; this native worker
gate is not installed in browser builds.

Mounted preview/document authorities can share one canonical storage root with
an open Twin. Dataset discovery registers one store per root, preferring the
actual Workspace Twin's live authority. Other live asset authorities resolve
requirements to that same store. Retired or transferred scopes emit
`RetireDatasetScope`; the provisioning owner cancels queued work, crosses its
commit barrier, retires active workers, then removes registry/UI rows. A
registry-only host performs the same removal without workers. Late manifest
scans validate the current storage owner before admission. Closing an editor
preview therefore cannot poison a subsequent Twin catalog with stale output
conflicts.
