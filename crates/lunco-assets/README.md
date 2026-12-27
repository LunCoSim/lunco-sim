# lunco-assets

Application-edge dataset provisioning for LunCoSim. The package is deliberately
small: the manifest/state contract is in
[`lunco-assets-datasets`](../lunco-assets-datasets), byte transport is in
[`lunco-assets-transport`](../lunco-assets-transport), manifest-aware download
and installation is in [`lunco-assets-download`](../lunco-assets-download), and
native raster/glTF baking is in
[`lunco-assets-processing`](../lunco-assets-processing). Lightweight asset
identity, URI, storage, discovery, and embedded-source APIs remain in
[`lunco-assets-core`](../lunco-assets-core).

## What This Crate Does

- **Composes the dataset lifecycle** — user-requested download and processing,
  cancellation, and installed status
- **Provides the Bevy worker boundary** used by the GUI application
- **Provides the `luncosim datasets` command** (`cli_datasets::run`), which
  fetches or lists the datasets of one Twin
- **Provides the `lunco-assets` CLI**, which composes the download and processing
  crates without making ordinary runtime asset readers link them

## Package boundary

Use `lunco-assets-core` for normal runtime asset access:

- canonical `lunco://` and `twin://` identities and readers
- cache and Twin-root resolution
- embedded Modelica, mission, tutorial, and Rhai sources
- discovery/catalog data and the shared asset-source registration plugin

Use `lunco-assets` only where the application explicitly provisions datasets.
Use the smaller packages directly when the owner is narrower:

- `lunco-assets-datasets` for manifests, registry state, artifact identity, and
  typed request/cancel events; it is safe for headless/browser-safe readers.
- `lunco-assets-transport` for shared native HTTP retry/resume primitives.
- `lunco-assets-download` for manifest verification, archive extraction, and
  atomic installation without Bevy.
- `lunco-assets-processing` for native decode, raster math, and baking. Its
  `ProcessorRegistry` is the extension seam for new heavy processors.

This dependency direction keeps HTTP/archive/raster/glTF baking dependencies out
of ordinary runtime readers and makes changes to worker policy, transport, or
manifest state recompile only the affected layer.

## Extensible baking contract

A dataset manifest keeps the shared fields needed for cache identity and atomic
commit (`kind`, `output`, `output_root`) and flattens additional processor
parameters into `process.parameters`. A registered native processor receives
the complete `ProcessConfig`; Rust owns decoding, math, cancellation, staging,
and commit, while Rhai chooses and sequences authored dataset policy. New
processors register a `ProcessorSpec` with the explicit sidecars they publish;
they do not add another central `match`, cache key, or commit path.

Built-in kinds are `texture`, `gltf`, `dem`, `map`, `albedo`, and `normalmap`.
The Rust GLB processor decodes Draco geometry; it rejects `EXT_texture_webp`
until a lossless image conversion path can preserve its authored semantics.
The reusable Rhai policy library is `assets::scripting::tools::assets` and
provides dataset listing, selection, request, cancellation, and recommended
dataset orchestration. It does not perform I/O or duplicate registry state.

## CLI Usage

```bash
# Download every dataset declared in assets/manifests/*.toml
cargo run -p lunco-assets -- download

# Download one group (a manifest's file name)
cargo run -p lunco-assets -- download -g celestial

# Process downloaded sources (resize, convert)
cargo run -p lunco-assets -- process

# List dataset status across all groups
cargo run -p lunco-assets -- list

# Download, verify and prepare every dataset of a Twin with the application;
# exits 0 when all are available, 1 when one is not, 2 on wrong arguments
luncosim datasets fetch --twin <twin-dir>
luncosim datasets fetch --twin <twin-dir> --dataset <key>
luncosim datasets list --twin <twin-dir>

# Use a Twin folder's own Assets.toml instead of the engine manifests
cargo run -p lunco-assets -- download -t <twin-dir>
```

## Manifest format

The engine's datasets are declared in `assets/manifests/<group>.toml`, one file
per group. A Twin declares its own datasets in `Assets.toml` in its folder, in
the same format:

```toml
# assets/manifests/celestial.toml

[earth]
name = "Earth Blue Marble (NASA Next Generation)"
url = "https://assets.science.nasa.gov/content/dam/..."
dest = "textures/earth_source.jpg"
sha256 = "..."  # integrity of the download

[earth.process]
kind = "texture"
target_resolution = [4096, 2048]
output = "textures/earth.png"

[moon]
name = "Moon Color Map (NASA CGI Moon Kit)"
url = "https://assets.science.nasa.gov/content/dam/science/cds/svs/a000000/a004700/a004720/lroc_color_16bit_srgb_4k.tif"
dest = "textures/moon_source.tif"

[moon.process]
kind = "texture"
target_resolution = [4096, 2048]
output = "textures/moon.png"
```

```toml
# assets/manifests/modelica.toml

[library]
name = "Modelica Standard Library"
version = "4.1.0"
url = "https://github.com/modelica/ModelicaStandardLibrary/archive/refs/tags/v4.1.0.tar.gz"
dest = "library"
```

All runtime downloads begin from an explicit request. Build-time bundle targets
are downloaded and staged by the native and web packaging scripts.

## Cache Directory

All worktrees and Twins share the global cache returned by `cache_dir()`:
`~/.cache/lunco` on Linux (or `$XDG_CACHE_HOME/lunco`), `~/Library/Caches/lunco` on macOS and `%LOCALAPPDATA%\lunco` on Windows. User configuration lives in the platform config directory (`~/.config/lunco` on Linux).

```
~/.cache/lunco/
├── textures/               (downloaded and processed)
├── library/                (extracted source library)
└── processed/              (reproducible generated outputs)
```

Twin downloads and derived products use `<twin>/.cache` by default; setting
`shared = true` selects the global cache. A processed output can explicitly
select a Twin-relative authored path with `output_root = "twin"`. The manifest
route controls reads too, so other copies are not searched.

The user configuration path is owned by `lunco-settings`; it is not another
asset-cache path. `settings.json` contains the shared `DownloadSettings`
section. The CLI and every runtime downloader use that section for the same
bounded transport policy: `max_attempts` is the total request count, and
retry delays grow exponentially from the configured initial delay up to the
configured cap. The in-app Data & libraries panel is the settings editor.

## Workflow

```
1. declare → 2. request → 3. download → 4. process → 5. use
   (manifest)    (Rhai/UI/CLI) (download) (processing) (core / Bevy at runtime)
   global cache/           global cache/
   earth_source.jpg        textures/earth.png
   moon_source.tif         textures/moon.png
   library/4.1.0/
```

## Testing

```bash
cargo test -p lunco-assets-transport -p lunco-assets-download \
  -p lunco-assets-processing -p lunco-assets-datasets
```

The application worker composition is checked separately:

```bash
cargo check -p lunco-assets
```

The low-level asset identity and source tests remain in the lightweight package:

```bash
cargo test -p lunco-assets-core
```
