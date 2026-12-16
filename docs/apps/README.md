# Applications & Binaries

Every runnable binary in the workspace, what it is, and how to launch it. This
is the index — each primary app has its own page under `docs/apps/<app>/` with
full CLI flags, controls, and workflows.

> **`cargo run` needs a target.** The workspace `default-members` are
> `lunco-luncosim` and `lunco-modelica-ui`, so a bare `cargo run` is
> ambiguous. Always pass `-p <crate>` and/or `--bin <name>`.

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

Clone the repository and build the production simulator with the repository's
Rust toolchain:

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

All controllable sessions need an explicit free API port. The source commands
below intentionally show the freshly built checkout executable; the skills and
MCP package use `LUNCOSIM_BIN` so the installed/source choice is explicit.

Run from the repository root so the app can find its bundled assets. If 4101 or
the requested API port is already in use, startup fails before the simulator
window and loop are started. For contributor setup and verification rules, read
the [agent and contributor guide](../../AGENTS.md).

The simulator includes the Modelica workbench. To build the standalone
Modelica application, use the `lunica` target in the table below.

## Primary apps

| Binary | Crate | Launch | What it is |
|---|---|---|---|
| `luncosim` | `lunco-luncosim` | `cargo build -p lunco-luncosim --bin luncosim`, then `target/debug/luncosim` | **Ground-physics simulator.** USD scenes, Avian physics, rover/mobility tools, and the embedded Modelica workbench. Windowed or headless (`--no-ui`). See [luncosim](luncosim/README.md). |
| `luncosim-server` | `lunco-luncosim-server` | `cargo build -p lunco-luncosim-server --bin luncosim-server`, then `target/debug/luncosim-server` | **Headless runtime.** Runs `lunco-luncosim-runtime::run_headless()` directly, so the GUI stack (winit/egui) is never linked. Multiplayer hosting requires explicit `--host`; automation may run locally. Deploy guide: [luncosim/OPS.md](luncosim/OPS.md). |
| `lunica` | `lunco-modelica-ui` | `cargo build -p lunco-modelica-ui --bin lunica`, then `target/debug/lunica` | **Modelica engineering workbench.** Author, compile (rumoca), and simulate Modelica models; source-library browser. Windowed, headless (`--no-ui`), or web. Native builds enable the package's `native-allocator` profile; library consumers do not inherit it. See [lunica](lunica/README.md). |
| `lunco-assets` | `lunco-assets` | `cargo run -p lunco-assets --bin lunco-assets -- <download\|list\|process>` | **Assets Manager.** Download / verify (SHA-256) / process external assets (textures, source libraries, models). See [assets-manager](assets-manager/README.md). |

## Utility & dev binaries

| Binary | Crate | Launch | What it is |
|---|---|---|---|
| `modelica_run` | `lunco-modelica-execution` | `cargo run -p lunco-modelica-execution --bin modelica_run` | Headless Modelica CLI — compile a model, step it for a fixed duration, optionally dump per-step variables to CSV. |
| `modelica_library_indexer` | `lunco-modelica-assets` | `cargo run -p lunco-modelica-assets --bin modelica_library_indexer` | Builds the Modelica-library search index. Same entry the workbench drives in-process. Re-run after a source-library rebuild. |
| `lunica_worker` | `lunco-modelica-execution` | (wasm only) | Off-thread rumoca compile worker for the web build. Not run directly — bundled by `scripts/build_web.sh`. |
| `build_modelica_library_assets` | `lunco-modelica-assets` | `cargo run -p lunco-modelica-assets --bin build_modelica_library_assets` | Bundles Modelica-library artifacts into shippable assets. |
| `net_smoke` | `lunco-luncosim` | `scripts/net_smoke.sh` | Networking transport smoke test. |

`lunco-modelica-execution` also carries the headless tester. The native source
library indexer and parse benchmark live in `lunco-modelica-assets` so they do
not enlarge headless compiler builds.

## Web (wasm) builds

The windowed apps (`luncosim`, `lunica`) share one desktop+web
source. Build the web bundle with:

```bash
scripts/build_web.sh build luncosim   # or: lunica
```

`lunco-web`'s `WebReadyPlugin` dismisses the HTML loader once the first frame
paints (no-op on native).

## Common CLI flags

These are honored by the windowed apps that embed the HTTP API bridge
(`luncosim`, `lunica`, and any app that installs `LunCoApiPlugin`):

| Flag | Effect |
|---|---|
| `--api [PORT]` | Enable the HTTP automation API. Omit `PORT` to use the default **4101** (`lunco_api_contracts::DEFAULT_API_PORT`). Without `--api`, no network surface is exposed. |
| `--no-ui` | Run headless — skip the winit window / egui chrome, run the shared sim/physics loop only. |
| `--scene <path>` | (`luncosim`) Load a USD scene on boot. This CLI flag accepts a filesystem path (relative or absolute); startup resolves its owning root and emits the canonical `twin://` scene address before mounting. A path that names no file exits with an error. |
| `--twin <dir>` | (`luncosim`) Open a Twin folder on boot. With `--scene <file>` the scene is a path inside that Twin; without it, the Twin's `[usd] default_scene`. |
| `--console` | (`luncosim`, Windows UI builds) Enable a debug console for this launch. See [Windows startup diagnostics](luncosim/README.md#windows-debug-console) for the persistent restart setting. |

## Talking to a running app — HTTP API & MCP

Launch with `--api` and drive the sim over HTTP (POST to `/api/commands`) or via
the MCP server for AI agents.

- **Command format:** `{"type":"ExecuteCommand","command":"<Name>","params":{...}}`.
  Meta requests use `{"type":"DiscoverSchema"}` and `{"type":"ListEntities"}`.
  Entity state is read through discovered providers such as `ReadPorts`,
  `ReadExposures`, and `GetReadiness`.
- **The command set is discovered, not hard-coded.** New `#[Command]` types
  self-register; enumerate the live surface with `DiscoverSchema` (HTTP) or the
  `discover_schema` MCP tool. Read providers include `ListPorts`, `ReadPorts`,
  `ReadExposures`, `GetReadiness`, and `GetBrokenConnections`, plus domain
  extensions such as `ListBundled`, `ListOpenDocuments`, `ListTwin`, and `ListLibrary`.
- **Full API reference:** [`architecture/12-api.md`](../architecture/12-api.md)
  and [`crates/lunco-api/README.md`](../../crates/lunco-api/README.md).
- **MCP server:** [`mcp/README.md`](../../mcp/README.md) — wraps the HTTP API as
  MCP tools for Claude Desktop / Cline / Windsurf.

> **Port note:** the canonical default is **4101** everywhere (the `--api`
> default, the `scripts/api/*` helpers, and the docs). The bundled MCP config
> (`.mcp.json`, `mcp/mcp.json`) points at the same port via `LUNCO_API_PORT`.
> If you start the sim on a different port, set `LUNCO_API_PORT` to match.

## See also

- [`../crates-index.md`](../crates-index.md) — every library crate and what it owns.
- [`../../scripts/`](../../scripts/) — build, deploy, perf, and API helper scripts.
