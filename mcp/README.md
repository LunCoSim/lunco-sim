# LunCoSim MCP Server

MCP (Model Context Protocol) server for LunCoSim simulation control.

## Overview

This MCP server exposes LunCoSim simulation commands as MCP tools, enabling AI agents (Claude Desktop, Cline, Windsurf, etc.) to control and inspect the simulation programmatically.

## Features

- **Dynamic tool discovery** - Tools are generated from the simulation's API schema
- **Typed commands** - Each discovered command becomes a typed MCP tool
- **Resources** - Entities and simulation state exposed as MCP resources
- **Static tools** - Always-available tools for schema discovery, entity listing, and screenshots
- **Portable skills** - The validated LunCoSim Markdown skill bundle is included in the npm package and exposed through MCP
- **Screenshot support** - Capture simulation viewport as PNG with proper MCP content types

## Installation

```bash
npm install -g @lunco/mcp-server
```

Or use directly with `npx`:

```bash
npx @lunco/mcp-server
```

## Configuration

Environment variables:

| Variable | Default | Description |
|----------|---------|-------------|
| `LUNCO_API_HOST` | `localhost` | LunCoSim API host |
| `LUNCO_API_PORT` | `4101` | LunCoSim API port (matches the sim's `--api` default) |

Example:

```bash
LUNCO_API_HOST=192.168.1.100 LUNCO_API_PORT=4101 npx @lunco/mcp-server
```

The server connects to an already-running production `luncosim --api PORT`; it
does not launch or rebuild the simulator. Start one session, verify
`/api/ready`, then register this stdio server. The checkout `.mcp.json` is a
development convenience; the published npm package is the portable install
for other hosts.

## Restricted lunar traverse

For a mission agent, register **only** `node mcp/src/mission.js` over stdio.
Use a trusted checkout, its assets and a dedicated headless simulator. The
operator sets `LUNCO_API_HOST=127.0.0.1` and an explicit `LUNCO_API_PORT` on
the server. The mission entry point uses the SDK's JSON Schema validator
(tested with `@modelcontextprotocol/sdk` 1.32.3).

| Tool | Contract |
|---|---|
| `load_scene` | Load `thermal_with_battery.usda` once, resolve its skid rover and hold the simulation. |
| `drive` | Set `throttle` and `steer` in [−1, 1] and boolean `brake`. Use zero on both axes to brake. Inputs persist across steps. |
| `step` | Admit 1–240 integer `ticks`, check the completed tick count and return telemetry. |
| `read_telemetry` | Sample both participants at one tick. X/Z are in metres, velocity in m/s, charge a fraction, power in watts and pack and motor temperatures in kelvin. |
| `forecast_night` | Choose `site` as `current` or `bay`. Solve the packaged parked-rover model with the measured charge and temperature. |

The capability sandbox permits one call at a time, ten tool calls or listings
per rolling second and four forecasts per server process. Invalid tool calls
consume the rate budget. The caller cannot select paths, source, API targets,
raw commands or port names. The server rejects redirects. A failed operation
blocks further simulator calls. The operator should exit the dedicated
simulator and start a fresh session after a fault or disconnect. Keep the
simulator held until exit since the last command can still be active.

The boundary covers the MCP tools. Give an untrusted agent only that stdio
channel. Isolate its network, filesystem and shell separately so it cannot
reach the simulator API, restart the server or use the general development
tools and resources described below.

### Run the planning demo from the checkout

Install dependencies with `npm --prefix mcp install --no-package-lock`.
Set `LUNCOSIM_BIN` to a matching production binary and choose a free port.
From the repository root, start the operator's session in one terminal.

```sh
"$LUNCOSIM_BIN" --no-ui --api 45652 --scene scenes/tests/modelica_runtime_contracts.usda
```

Verify the PID, working directory, binary, port and `/api/ready` before
connecting. In a second terminal at the same root, use the same port.

```sh
LUNCO_API_HOST=127.0.0.1 LUNCO_API_PORT=45652 node mcp/examples/night-traverse.mjs
```

The client starts its own restricted MCP process. It rejects the exposed
stop, evaluates a warm destination, drives, brakes and forecasts again at
the measured arrival position. Expect a nonzero exit on a failed check and
a PASS line only after the arrival forecast succeeds. Send API `Exit` to
your own simulator and verify the process and listener are gone.

The traverse runs in the live scene. For the 354-hour night, `LunarNight.mo`
runs a separate Modelica experiment with the scene's 5 Ah pack and radiator,
no generation and an assumed 0.14 W standby load. An externally heated
shelter is assumed for |X| ≤ 2 m and −9 ≤ Z ≤ −1 m on this test pad. It
provides a 273.15 K radiative environment. Outside it the model uses
`LunarRadiativeSink` in darkness. The shelter is a planning assumption
without scene geometry or a modeled heating supply. All 355 hourly samples
must show powered standby, at least 20% charge and 253.15–323.15 K pack
temperature. These illustrative limits cover the hourly samples only.

## Skills and onboarding

The canonical runbooks live in the repository's `skills/` directory. During
`npm pack` the package copies that validated directory into its payload, so a
GitHub/npm-installed MCP server can provide the same guidance without a
checkout. The MCP surface is available even when the simulation API is not:

| Surface | Purpose |
|---|---|
| `list_skills` | List skill names, trigger descriptions, and `lunco://skills/<name>` URIs |
| `read_skill(name)` | Read one exact `SKILL.md` runbook |
| `lunco://skills` | Read the JSON catalog as an MCP resource |
| `lunco://skills/<name>` | Read one Markdown runbook as an MCP resource |

Use `list_skills` before saying that a capability or workflow is unavailable.
The runbook then routes to the owning source and verification command. Set
`LUNCOSIM_BIN` for the simulator itself when it is installed outside `PATH`;
Python is only an optional LunCoSim integration and is not required for the
normal workflow.

## Static Tools

The general development server always offers these tools.

| Tool | Description |
|------|-------------|
| `discover_schema` | Get all available commands and parameters |
| `list_entities` | List all simulation entities |
| `query_entity` | Get entity details by ID |
| `capture_screenshot` | Capture viewport as PNG (optionally save to file) |
| `execute_command` | Generic command executor |
| `list_skills` | List the portable skill bundle without contacting the simulation API |
| `read_skill` | Read one bundled Markdown skill by exact name |
| `list_bundled` | List embedded `assets/models/*.mo` example models with `bundled://` URIs |
| `list_open_documents` | List every open document (Modelica / USD / SysML / future kinds) with origin + active flag |
| `list_twin` | List files in the open Twin folder, paginated, classified by kind |
| `list_library` | Paginated, filterable enumeration of admitted Modelica source-library classes |
| `open_uri` | Unified scheme-aware open (`bundled://`, `mem://`, qualified source-library class, fs path) |
| `compile_model` | Compile an open document, optionally targeting a specific class (bypasses GUI picker). **Compile-only & idempotent** — never starts a live sim, and skips the build if the model is already compiled & clean (pass `force` to override) |
| `compile_status` | Read per-doc compile state without triggering compile. Now also reports live run-state: `is_compiled`, `is_compiling`, `paused`, `running`, `stale`, `current_time` |
| `list_compile_candidates` | List the non-package classes a multi-class doc would let you compile |
| `get_document_source` | Fetch the in-memory source of an open doc (incl. unsaved edits) |
| `describe_model` | Full structural view of a class: `class_kind`, `extends`, `components`, `connections`, plus typed `inputs / parameters / outputs` with units & bounds |
| `snapshot_variables` | One-shot read of current parameter / input / variable values from a running **live** sim (not FastRun batch results — use `GetExperimentResult` for those) |
| `GetExperimentResult` | Read a completed **FastRun/RunExperiment** trajectory programmatically: returns `times` + `series` (var → values). Target by `experiment_id`, or `doc` for that doc's latest run. Optional `variables` filter and `max_points` strided downsample (last sample always kept). The programmatic counterpart to the UI's CSV export — call via `execute_command` |
| `ListRuns` | List experiments (optionally `doc`-filtered), newest first. Each row is self-describing: `experiment_id`, `name`, `state`, `has_result`, plus **`overrides`** (`{name:value}`) and **`bounds`** (`t_start/t_end/dt/tolerance/solver`) so a sweep's runs map back to their inputs. Call via `execute_command` |
| `set_input` | Set an input by live `target_gid` or editor `doc`; live writes return the fixed-tick correlation and admission stamp |
| `find_model` | Fuzzy search across bundled / Twin / source libraries / open docs. Returns ranked URIs with relevance scores |
| `cosim_status` | Snapshot every USD-driven cosim entity (`UsdSourcedCosim`): position, velocity, Modelica state, propagated `force_y`. Probe-the-running-sim alternative to log polling |
| `load_scene` | Reload (or replace) the active USD scene at runtime. Despawns existing USD prims + cosim wires, force-reads the file from disk, spawns a fresh root. Use after editing a `.usda` to pick up changes without restarting |
| `acquire_control` | Acquire a target control surface, optionally binding the local presentation rig |
| `follow_target` | Chase camera onto any `SelectableRoot` (balloon, prop) without binding controls |
| `focus_target` | Orbit camera at an appropriate distance (celestial bodies, large objects) |
| `run_scenario` | Attach a persistent **rhai** scenario to an entity (`target`, `source`). Registers a `ScriptDocument` + `ScriptedModel{Rhai}` so the per-entity runtime builds a native `task(me)` tree, evaluates optional `mission(me)` objectives, and runs lifecycle/event hooks. Scripts read world state (`world_pos`/`world_forward`/`get`), drive the sim (`cmd(...)` + prelude `nav_to`/`drive`), and `emit`/receive `TelemetryEvent`s. Idempotent + hot-reload (re-run recompiles in place). Returns `{document_id, generation}` |

### Edit API

Mutation commands are reachable via `execute_command`:

| Command | Purpose |
|---|---|
| `SetDocumentSource` | Replace an open document's full source text |
| `AddModelicaComponent` | Add a sub-component to a class (`AddComponent` AST op) |
| `RemoveModelicaComponent` | Remove a sub-component |
| `ConnectComponents` | Add a `connect(a.p, b.q)` equation |
| `DisconnectComponents` | Remove a connect equation |
| `RunActiveModel` | Start a live realtime sim: compile-if-stale, then play. Already-compiled-and-clean models just unpause (no recompile) |
| `RestartActiveModel` | Reset the live sim to `t=0` and run again (= `ResetActiveModel` + `RunActiveModel`) |
| `RunExperiment` | **Batch experiment with explicit parameter overrides** — the programmatic Experiments panel. Fields: `doc`, `class?`, `overrides:[{name,value}]`, `inputs:[{name,value}]`, bounds `t_start?/t_end?/dt?/tolerance?/solver?/h0?`, `label?`. No source mutation, no UI-draft dependency — the verb for parameter sweeps. Discover the new `experiment_id` via `ListRuns` (newest or by `label`), read results with `GetExperimentResult` |
| `CancelExperiment` | Cancel in-flight batch run(s): `{experiment_id?}` or `{all:true}`. Run ends `cancelled` (cancel is honored at compile boundaries + every solver step) |
| `DeleteExperiment` | Remove run record(s) from the registry: `{experiment_id?}`, `{doc?}` (whole twin), or `{all:true}`. Terminal runs only — cancel in-flight first |
| `ApplyModelicaOps` | **Batched** — apply N ops (`Add/RemoveComponent`, `Add/RemoveConnection`, `SetPlacement`, `SetParameter`) in a single observer pass. The same Reflect event the canvas drag-drop pipeline fires — agents and the GUI share one path. Each op still produces an independent undo entry today; transactional grouping is a follow-up. |

Every op flows through the same `ModelicaOp` undo/redo pipeline the
canvas drag-and-drop uses, so mutations are undoable and journaled
identically to UI-driven edits.

The listing tools (`list_*`) are introduced in spec
[`032-model-source-listing`](../specs/032-model-source-listing/spec.md).
They use a generic `ApiQueryProvider` extension point in `lunco-api`, so
domain crates register their own listings without `lunco-api` taking a
direct dep on them.

### Example: end-to-end agent workflow

The combination above is designed so an agent can run:

```
1. find / list                  list_bundled  →  pick "AnnotatedRocketStage.mo"
2. open                         open_uri(uri="bundled://AnnotatedRocketStage.mo")
3. compile + run                execute_command(RunActiveModel, …)
                                (compile-if-stale then play; or
                                 CompileActiveModel to build without running)
4. inspect what's running       list_open_documents
5. tweak a value, observe       (covered by spec 033 — describe_model,
                                 set_input, snapshot_variables)
```

…without touching the GUI.

A runnable smoke test of this exact workflow lives at
`tests/api/agent_workflow.sh` — start the workbench with
`--api 4101` and run the script to verify every endpoint above
end-to-end against AnnotatedRocketStage.

## Resources

These resources provide declarative access to simulation state:

| Resource URI | Description |
|--------------|-------------|
| `lunco://entities` | List of all entities in the simulation (JSON) |
| `lunco://entities/{id}` | Detailed state of a specific entity (JSON) |
| `lunco://skills` | Catalog of the portable skill runbooks (JSON) |
| `lunco://skills/{name}` | One bundled `SKILL.md` runbook (Markdown) |

## Prompts

Predefined prompts to help agents interact with the simulation:

| Prompt Name | Description | Arguments |
|-------------|-------------|-----------|
| `rover_status` | Comprehensive status report for a rover | `target` (entity ID) |
| `mission_briefing` | Summary of the current simulation state | (none) |

## Dynamic Tools

Commands discovered from the simulation's schema are exposed as typed tools:

- `drive_rover` - Drive a rover (target, forward, steer)
- `brake_rover` - Apply brakes (target, intensity)
- `acquire_control` - Acquire a control surface (target, optional source and camera binding)
- `focus_target` - Focus camera on target (target, optional camera)
- `teleport_to_surface` - Teleport to surface (target, body_entity)
- `leave_surface` - Return to orbit (target)
- `spawn_entity` - Spawn from catalog (target, entry_id, position)
- `open_example` - Open a qualified class from an admitted Modelica source library
- `auto_arrange_diagram` - Layout diagram (doc)
- `set_view_mode` - Switch view mode (doc, mode)
- `set_zoom` - Set zoom level (doc, zoom)
- `fit_canvas` - Fit diagram in view (doc)
- `pan_canvas` - Pan viewport (doc, x, y)
- `move_component` - Move component (class, name, x, y, width, height)
- `undo` - Undo last edit (doc)
- `redo` - Redo edit (doc)
- `exit` - Exit simulation
- `get_file` - Read file contents (path)

## IDE Integration

### AI agents (this repo)

This repo ships a project-scoped `.mcp.json` at the workspace root that
runs the server straight from `mcp/src/index.js`. On first launch it
auto-installs dependencies (`npm install` runs only if `mcp/node_modules/`
is missing), then execs the server.

`.mcp.json` is read by any MCP-aware agent that supports project-scoped
config (Claude Code, Cline, Cursor, Windsurf, etc.). The agent will
typically prompt you once to approve the server before it loads.

No global install needed — just open the repo in your agent of choice.

### Claude Desktop

Add to `~/.claude/mcp.json`:

```json
{
  "mcpServers": {
    "lunco": {
      "command": "npx",
      "args": ["@lunco/mcp-server"],
      "env": {
        "LUNCO_API_HOST": "localhost",
        "LUNCO_API_PORT": "4101"
      }
    }
  }
}
```

### Cline

Add to VS Code settings or `.vscode/mcp.json`:

```json
{
  "mcpServers": {
    "lunco": {
      "command": "npx",
      "args": ["@lunco/mcp-server"]
    }
  }
}
```

## Protocol

The server uses stdio transport with the MCP protocol. Communication flow:

```
AI Agent <-> MCP Client <-> lunco-mcp-server <-> LunCoSim API <-> Simulation
```

All API calls go through `POST /api/commands` with a unified request envelope.

## Development

```bash
cd mcp
npm install
npm run dev  # Watch mode
npm start     # Production
```

## License

MIT
