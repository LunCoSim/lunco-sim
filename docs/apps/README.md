# Applications & Binaries

Every runnable binary in the workspace and how to launch it. Each primary app
has its own page with its options, controls and workflows.

A bare `cargo run` is ambiguous: always pass `-p <crate> --bin <name>`.

## Build from source

Native `luncosim` and `luncosim-server` builds require **LLVM's libclang**:
the FMI 3 import dependency (`fmi-sys`) uses bindgen to generate Rust bindings
from C headers during compilation. This is a source-build dependency; packaged
LunCoSim users do not need to install LLVM.

On **Windows x64**, install the MSVC C++ Build Tools and Windows SDK, then
install LLVM once from a Windows terminal:

```powershell
winget install --exact --id LLVM.LLVM --architecture x64
```

Then run the build below, or retry your existing build command. Bindgen searches
the standard LLVM installation folder automatically. If it still reports
`Unable to find libclang`, check that LLVM contains `libclang.dll` and that
`LIBCLANG_PATH`, if set, points to its containing directory (usually
`C:\Program Files\LLVM\bin`). See the
[bindgen requirements](https://rust-lang.github.io/rust-bindgen/requirements.html)
for custom installations and other platforms. On Debian/Ubuntu, install
`libclang-dev`; on macOS, the Xcode Command Line Tools provide libclang.

Clone the repository and build the simulator:

```bash
git clone https://github.com/LunCoSim/lunco-sim.git
cd lunco-sim
cargo build -p lunco-luncosim --bin luncosim -j 4
target/debug/luncosim --api 4101
```

For an installed GitHub build, use the installed command instead of the
checkout path:

```bash
export LUNCOSIM_BIN="${LUNCOSIM_BIN:-luncosim}"
"$LUNCOSIM_BIN" --api 4101
```

Run from the repository root so the app finds its assets. If the API port is
already in use, startup fails before the window opens. Contributor rules are in
the [agent and contributor guide](../../AGENTS.md).

The simulator includes the Modelica workbench; `lunica` below is the same
workbench as an application of its own.

## Primary apps

| Binary | Crate | Launch | What it is |
|---|---|---|---|
| `luncosim` | `lunco-luncosim` | `cargo build -p lunco-luncosim --bin luncosim`, then `target/debug/luncosim` | **Ground-physics simulator.** USD scenes, Avian physics, rover/mobility tools, and the embedded Modelica workbench. Windowed or headless (`--no-ui`). See [luncosim](luncosim/README.md). |
| `luncosim-server` | `lunco-luncosim-server` | `cargo build -p lunco-luncosim-server --bin luncosim-server`, then `target/debug/luncosim-server` | **Headless runtime.** Links no GUI stack (winit, egui). It hosts a session only with `--host`. Deploy guide: [luncosim/OPS.md](luncosim/OPS.md). |
| `lunica` | `lunco-modelica-ui` | `cargo build -p lunco-modelica-ui --bin lunica`, then `target/debug/lunica` | **Modelica engineering workbench.** Author, compile (rumoca), and simulate Modelica models; source-library browser. Windowed, headless (`--no-ui`), or web. See [lunica](lunica/README.md). |
| `lunco-assets` | `lunco-assets` | `cargo run -p lunco-assets --bin lunco-assets -- <download\|list\|process\|verify\|stage>` | **Assets manager.** Downloads, verifies and prepares the engine's external assets and a Twin's datasets. See [assets-manager](assets-manager/README.md). |

## Utility & dev binaries

| Binary | Crate | Launch | What it is |
|---|---|---|---|
| `modelica_run` | `lunco-modelica-execution` | `cargo run -p lunco-modelica-execution --bin modelica_run` | Headless Modelica CLI — compile a model, step it for a fixed duration, optionally dump per-step variables to CSV. |
| `modelica_tester` | `lunco-modelica-execution` | `cargo run -p lunco-modelica-execution --bin modelica_tester` | Headless Modelica model tester. |
| `modelica_library_indexer` | `lunco-modelica-assets` | `cargo run -p lunco-modelica-assets --bin modelica_library_indexer` | Builds the Modelica-library search index. The workbench builds the same index itself; run this after a source-library rebuild. |
| `lunica_worker` | `lunco-modelica-execution` | (wasm only) | Off-thread rumoca compile worker for the web build. Not run directly — bundled by `scripts/build_web.sh`. |
| `build_modelica_library_assets` | `lunco-modelica-assets` | `cargo run -p lunco-modelica-assets --bin build_modelica_library_assets` | Bundles Modelica-library artifacts into shippable assets. |
| `net_smoke` | `lunco-luncosim` | `scripts/net_smoke.sh` | Networking transport smoke test. |

The build scripts run a few more binaries themselves: `build_usd_catalog`,
`build_asset_manifest`, `dem_worker` and `page_thread_waits` for the web bundle.

## Web (wasm) builds

`luncosim` and `lunica` build for desktop and web from one source:

```bash
scripts/build_web.sh build luncosim   # or: lunica
```

With `--release`, the script also opens the finished `luncosim` page in Chrome or
Chromium (`scripts/capture_page_shaders.py`) and stores the shaders of its first scene
in `shaders.json`. The page links them while it downloads, so the scene appears sooner.
Without a browser on the build machine the script says so and skips the step.

## Common CLI flags

`luncosim` and `lunica` both take `--api` and `--no-ui`. The other options are
of `luncosim`; its page has [the full list](luncosim/README.md#cli-usage).

| Flag | Effect |
|---|---|
| `--api [PORT]` | Enable the HTTP automation API. Omit `PORT` to use the default **4101**. Without `--api`, no network surface is exposed. |
| `--no-ui` | Run without a window. Also `LUNCO_NO_UI=1`. |
| `--scene <path>` | Load a USD scene at startup. A path that names no file ends the launch with an error. |
| `--twin <dir>` | Open a Twin folder at startup. With `--scene <file>` the scene is a path inside that Twin; without it, the Twin's `[usd] default_scene`. |
| `--console` | Windows desktop builds: open a debug console for this launch. See [Windows debug console](luncosim/README.md#windows-debug-console). |

## Talking to a running app — HTTP API & MCP

Launch with `--api`, then POST to `/api/commands` or use the MCP server.

- **Command format:** `{"type":"ExecuteCommand","command":"<Name>","params":{...}}`.
  Meta requests use `{"type":"DiscoverSchema"}` and `{"type":"ListEntities"}`.
  Entity state is read through discovered providers such as `ReadPorts`,
  `ReadExposures`, and `GetReadiness`.
- **Commands** describe themselves: `DiscoverSchema` over HTTP or the
  `discover_schema` MCP tool lists what the running build has.
  [`commands-reference.md`](../commands-reference.md) is the generated list.
- **API design:** [`architecture/12-api.md`](../architecture/12-api.md)
  and [`crates/lunco-api/README.md`](../../crates/lunco-api/README.md).
- **MCP server:** [`mcp/README.md`](../../mcp/README.md) — the
  HTTP API as MCP tools. `.mcp.json` and `mcp/mcp.json` point it at port 4101;
  set `LUNCO_API_PORT` when the simulator runs on another port.

## See also

- [`../crates-index.md`](../crates-index.md) — every library crate and what it owns.
- [`../../scripts/`](../../scripts/) — build, deploy, perf, and API helper scripts.
