# LunCoSim MCP server

Gives an AI agent the commands, queries and skills of LunCoSim as MCP tools, over
stdio. It connects to a running `luncosim --api PORT`; it does not start one.

```bash
npx @lunco/mcp-server
```

| Variable | Default | Description |
|----------|---------|-------------|
| `LUNCO_API_HOST` | `localhost` | Host of the LunCoSim API |
| `LUNCO_API_PORT` | `4101` | Port of the LunCoSim API |

Start one session, check `/api/ready`, then register the server.

- **In this repository**, `.mcp.json` runs `mcp/src/index.js` and installs the
  dependencies on the first start. Hosts that read a project `.mcp.json` ask you once
  to approve it.
- **In any other host**, add:

```json
{
  "mcpServers": {
    "lunco": {
      "command": "npx",
      "args": ["@lunco/mcp-server"],
      "env": { "LUNCO_API_HOST": "localhost", "LUNCO_API_PORT": "4101" }
    }
  }
}
```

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

## Tools

These tools are always there. Their full descriptions and arguments are in the tool
list that the host shows.

| Task | Tools |
|---|---|
| Skills, also without a simulator | `list_skills`, `read_skill` |
| Commands | `discover_schema`, `execute_command` |
| Entities and pictures | `list_entities`, `query_entity`, `capture_screenshot` |
| Ports and telemetry | `read_port`, `read_ports`, `watch_ports`, `list_telemetry_channels`, `query_telemetry_history`, `export_telemetry_recording`, `cosim_status` |
| Find and open documents | `find_model`, `list_bundled`, `list_library`, `list_twin`, `list_open_documents`, `open_uri`, `get_document_source` |
| Modelica | `describe_model`, `list_compile_candidates`, `compile_model`, `compile_status`, `snapshot_variables`, `set_input` |
| Scene and camera | `load_scene`, `run_scenario`, `acquire_control`, `follow_target`, `focus_target` |

- `compile_model` only compiles. It never starts a simulation, and it skips a model
  that is compiled and unchanged unless you pass `force`.
- `snapshot_variables` reads a live simulation. For a batch run, use the
  `GetExperimentResult` command.

When the server is connected to a simulator, each command of its API schema is also a
tool of its own: `SpawnEntity` becomes `spawn_entity`.
[`docs/commands-reference.md`](../docs/commands-reference.md) lists the commands.

### Commands to know

Call these through `execute_command`. An edit made this way is journaled and can be
undone like an edit in the UI.

| Command | Purpose |
|---|---|
| `ApplyModelicaOps` | Apply several edits to a class at once. Each still gets its own undo step |
| `AddModelicaComponent`, `RemoveModelicaComponent`, `ConnectComponents`, `DisconnectComponents` | One edit of a class |
| `SetDocumentSource` | Replace the text of an open document |
| `RunActiveModel`, `RestartActiveModel` | Compile if needed and run live; start again from `t=0` |
| `RunExperiment` | Batch run with `overrides`, `inputs` and time bounds; it does not change the source. Give it a `label` and find its id with `ListRuns` |
| `ListRuns`, `GetExperimentResult` | Runs with their overrides and bounds; `times` and `series` of a finished run, with optional `variables` and `max_points` |
| `CancelExperiment`, `DeleteExperiment` | Stop a run; remove finished runs |

A typical session: `find_model`, `open_uri`, `describe_model`, `RunActiveModel`,
`set_input`, `snapshot_variables`. `tests/api/agent_workflow.sh` runs this against a
workbench started with `--api 4101`.

## Resources and prompts

| Resource | Content |
|---|---|
| `lunco://entities`, `lunco://entities/{id}` | All entities; one entity (JSON) |
| `lunco://skills`, `lunco://skills/{name}` | Skill catalog (JSON); one `SKILL.md` |

The prompts are `rover_status` (argument `target`, an entity id) and
`mission_briefing`.

## Development

```bash
cd mcp
npm install
npm test
npm run dev   # restart on change
```

`npm pack` copies the repository's `skills/` into the package. Check a change to the
skills or the package as [`mcp-integration`](../skills/mcp-integration/SKILL.md) says.
