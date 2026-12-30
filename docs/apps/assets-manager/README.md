# Assets manager

`lunco-assets` downloads, checks and prepares the external files that LunCoSim
uses: textures, planet data, fonts, Modelica libraries, terrain. It works on
the engine's own manifests or on the datasets of one Twin.

```bash
cargo run -p lunco-assets -- <ACTION> [FLAGS]
```

| Action | What it does |
|---|---|
| `download` | Fetch what is missing and check its SHA-256. |
| `process` | Prepare downloaded files: convert, resize, bake terrain. |
| `list` | Print every entry and its state. |
| `verify --twin DIR` | Check a Twin's prepared datasets as the runtime does. |
| `stage --binary BIN --cache DIR --destination DIR` | Copy the files that a packaged `BIN` ships into a bundle folder. A missing file is an error. The build scripts run it. |

| Flag | Meaning |
|---|---|
| `-g`, `--group NAME` | One engine manifest: the file `assets/manifests/NAME.toml` (`celestial`, `environment`, `fonts`, `modelica`, `terrain`). |
| `-a`, `--asset KEY` | One entry by its key, in any group or in the Twin. For the engine's assets it works with `download` only. |
| `-t`, `--twin DIR` | Use the `Assets.toml` of a Twin folder instead of the engine's manifests. |
| `-j`, `--parallel N` | Downloads at once, 1 to 64. |
| `--bundle BINARY` | `download` only: every file that one packaged binary ships. Not together with `-g` or `-a`. |
| `--quality coarse\|good` | `process --twin` only: `coarse` bakes a quarter of the target resolution, for a first look. |
| `--force` | `process` only: prepare again even when the result is current. |

What an entry may declare, and each kind of preparation, is in
[`crates/lunco-assets/README.md`](../../../crates/lunco-assets/README.md).

## Datasets of a Twin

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

## Where the files go

Engine assets go to the shared cache, one for all checkouts and installed
builds: `~/.cache/lunco` (or `$XDG_CACHE_HOME/lunco`) on Linux,
`~/Library/Caches/lunco` on macOS, `%LOCALAPPDATA%\lunco` on Windows. It can be
deleted and downloaded again.

The number of attempts, the wait between them and the parallel limit are the
`download` section of `lunco/settings.json`, shared with the application. Change
them under **Settings → Data & libraries**.

How the engine loads these files is in
[asset I/O](../../architecture/40-asset-io.md).
