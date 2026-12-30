---
name: repo-map
description: >
  Find your way in the LunCoSim workspace: which binary to run, which crate or folder
  owns something, how to launch with the API, and which kind of run counts as evidence.
  Use for "where is X", "which app do I start", "how do I run it headless", or when a
  bare `cargo run` is ambiguous. Not for checking whether a feature exists
  (capability-discovery).
---

# Repository map

Two indexes are authoritative; if this page disagrees, they win:
[`docs/apps/README.md`](../../docs/apps/README.md) for binaries and flags,
[`docs/crates-index.md`](../../docs/crates-index.md) for crates.

## Folders

| Folder | Contents |
|---|---|
| `crates/` | All Rust code, applications included. There is no `apps/` folder. |
| `assets/` | The shared library: `components/`, `vessels/`, `structures/`, `scenes/`, `models/` (Modelica), `shaders/` (WESL), `scripting/` (Rhai tools, policies), `scenarios/`, `tutorials/`, `ui/`, `schemas/` |
| `docs/` | `architecture/`, `apps/`, `tutorials/`, `reviews/` (open problems), indexes |
| `specs/` | What each feature must do |
| `skills/` | Runbooks |
| `mcp/` | The Node MCP server |
| `scripts/` | Build, test, deploy, `api/` (drivers of a live session), `perf/` |

## Which binary

| I want | Run | Package |
|---|---|---|
| Scenes, vehicles, screenshots, scene tests | `luncosim` | `lunco-luncosim` |
| The same simulation without graphics | `luncosim-server`, or `luncosim --no-ui` | `lunco-luncosim-server` |
| The Modelica workbench alone | `lunica` | `lunco-modelica-ui` |
| Download or process assets | `lunco-assets -- download\|list\|process` | `lunco-assets` |
| One Modelica model to CSV | `modelica_run` | `lunco-modelica-execution` |
| Rebuild the Modelica library index | `modelica_library_indexer` | `lunco-modelica-assets` |

```bash
cargo build -p lunco-luncosim --bin luncosim
export LUNCOSIM_BIN=target/debug/luncosim
"$LUNCOSIM_BIN" --api 4101
```

Installing LLVM/libclang and, on Windows, the C++ Build Tools comes first:
[build from source](../../docs/apps/README.md#build-from-source).

## Launch flags you need most

| Flag | Effect |
|---|---|
| `--api [PORT]` | HTTP API; default port 4101. Without it there is no network surface. |
| `--twin <dir>` | Open a Twin and its default scene |
| `--scene <path>` | Open a scene: a file path, or a path inside the Twin given with `--twin` |
| `--no-ui` | No window |
| `--validate <files>` | Parse and lint, then exit |

## Which run proves what

- **Headless** proves numbers, events and API behavior. It cannot prove a picture.
- **`luncosim`** with graphics proves screenshots, rendering and UI.
- Name the binary, its commit and the kind of evidence in your report.

## Where to look

| Looking for | Go to |
|---|---|
| Design of a subsystem | [`docs/architecture/README.md`](../../docs/architecture/README.md) |
| A command and its parameters | [`docs/commands-reference.md`](../../docs/commands-reference.md), or `DiscoverSchema` live |
| A Modelica model or USD part | [`docs/component-index.md`](../../docs/component-index.md) |
| The skill for a task | [`skills/README.md`](../README.md) |

## Traps

- The package name is not the binary name: `lunco-luncosim` builds `luncosim`.
- `lunica` is the Modelica workbench, not the simulator.
- `cargo run` without a target fails: there are two default members.
- Web builds use their own feature sets; build them with `scripts/build_web.sh` and check
  them with `scripts/check_wasm.sh`.
- The application is composed in layers: `lunco-luncosim-core` (Bevy base), `-simulation`
  (domains, no renderer), `-services` (startup, API, network, persistence), `-runtime`
  (all of these plus scripting), then `lunco-luncosim` with `-ui`, or
  `lunco-luncosim-server` without it. Put a new system in the lowest layer that has what
  it needs.
