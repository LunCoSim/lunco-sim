# Assets Manager

The **Assets Manager** (`lunco-assets`) is a command-line tool for managing external assets (textures, source libraries, models) used by LunCoSim. It handles downloading, SHA-256 verification, and processing (resizing/conversion).

## What it does

- **Unified Download**: Reads `Assets.toml` files from all crates and fetches remote assets into a shared cache.
- **Integrity Check**: Verifies downloads against SHA-256 hashes.
- **Texture Processing**: Converts and resizes raw textures (JPEG, TIFF, SVG) into optimized PNGs for the engine.
- **Cache Management**: Ensures all git worktrees share a single cache directory, avoiding redundant downloads.
- **Shared retry policy**: Uses `download` in the one `settings.json` owned by `lunco-settings`; the same total-attempt and exponential-backoff policy is used by the app and updater.

## CLI Usage

```bash
cargo run -p lunco-assets -- <ACTION> [FLAGS]
```

### Actions

| Action | Description |
|---|---|
| `download` | Download all workspace assets. |
| `list` | List all workspace assets and their status. |
| `process` | Process downloaded assets (e.g., texture conversion). |

### Flags

| Flag | Description |
|---|---|
| `-p, --package <NAME>` | Target a specific crate (e.g., `lunco-modelica-core`). |
| `-a, --asset <KEY>` | Download/Process a single asset by its key. |
| `--workspace-root <PATH>` | Override the workspace root directory. |

### Datasets of a Twin

The application prepares the data of a Twin without a window or the API:

```bash
luncosim datasets fetch --twin <DIR>                  # every dataset Assets.toml declares
luncosim datasets fetch --twin <DIR> --dataset <KEY>  # only this one; may be repeated
luncosim datasets list --twin <DIR>
```

`fetch` downloads what is missing, checks the checksums, runs the declared
preparation, and checks each artifact as the runtime does. It exits 0 when every
selected dataset is available, 1 with the reason when a download, a checksum or a
preparation fails, and 2 on wrong arguments. A dataset that is already available
is not downloaded again. It needs a build with the `datasets` feature, which the
`ui` and `server` features select.

## Cache Layout

Engine assets are stored in the shared cache returned by `lunco_assets_core::cache_dir()` (by default `~/.cache/lunco` on Linux (or `$XDG_CACHE_HOME/lunco`), `~/Library/Caches/lunco` on macOS and `%LOCALAPPDATA%\lunco` on Windows):

```
~/.cache/lunco/
├── textures/
│   ├── earth_source.jpg   (raw download)
│   └── earth.png          (processed for engine)
├── library/
│   └── 4.1.0/             (configured source library)
└── models/                (External glTF/USD assets)
```

Retry settings are stored separately from this regenerable cache in
`lunco_settings::settings_path()` (`~/.config/lunco/settings.json` on Linux,
unless `LUNCOSIM_CONFIG` is set). Edit them in Settings → Data & libraries or
let the CLI read the same values; there is no second CLI-specific retry file.

## See also

- [**Asset IO Architecture**](../../architecture/40-asset-io.md) — how the engine loads these assets at runtime.
