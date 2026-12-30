# Twin, scene and document gates

Set `LUNCOSIM_BIN` to this checkout's binary. Every driver starts its own session and
checks Exit and port release.

| Changed | Command |
|---|---|
| Stable scene address, reload, reset, remount | `python3 scripts/api/test_twin_source_uri.py --port <port>` |
| Same, with a referenced script asset | add `--twin assets/scenes/tests/sysml_async_analysis --scene power_budget.usda --root-prim /World` |
| Twin switch, reopen, rejected candidate | `LUNCOSIM_API_PORT=<port> python scripts/api/test_twin_session_retirement.py` |
| Replacement while a scene is pending | `python3 scripts/api/test_twin_loading_replacement.py --port <port>` (`--phase loading` or `late` for one part) |
| Document close, SysML drafts | `"$LUNCOSIM_BIN" test --scene scenes/tests/twin_session_retirement/twin_session_retirement.usda` |
| Modelica runs across a Twin change | `python3 scripts/api/test_modelica_lifecycle.py --port <port>` |
| Start, pause, restart and stop notices | `python3 scripts/api/test_simulation_lifecycle.py --output <dir>` (`--windowed`) |
| The session harness itself | `scripts/api/test_runtime_lifecycle.py` |
| Shader and catalogue identity after remount | `scripts/api/test_stable_asset_references.py --port <port>` |

`test_twin_session_retirement.py` also reads `LUNCOSIM_TEST_TWIN_A`,
`LUNCOSIM_TEST_TWIN_B`, `LUNCOSIM_TEST_SCREENSHOT` and `LUNCOSIM_TEST_RECENT_MENU=1`,
which uses the real Recent menu at default desktop scale. Require its verdicts
`TWIN_BROWSER_RETIREMENT`, `TWIN_MODELICA_RETIREMENT`, `TWIN_CATALOG_RETIREMENT` and
`TWIN_SCRIPT_SOURCE_SCOPE`.

## What must hold

**Replacing a Twin**
- No old document id, preview, tab, catalogue entry or status event survives. Loose and
  library documents close too. Check `ListOpenDocuments` and preview state.
- A rejected path keeps the current documents and scene.
- Late work of the old Twin cannot publish into the new one. A retired compile is dropped
  before it can report a failure.
- Reopening a Twin resolves its own names through the new mount. Requests from the
  retired mount reject.
- `AddTwin` and `AddFolderToWorkspace` keep the active Twin and its documents. A later
  replacement retires the added catalogues too.

**Stable addresses**
- Scene commands use the address made from the source identity. An unknown identity, and a
  live or retired mount address, reject without changing the scene.
- API responses, readiness labels, diagnostics and saved USD never contain a mount lease.
  Twin scripts never see a workspace Twin id: check queries, commands, hooks, `get()`,
  `get_setting()`, `ScriptingCatalog` and `ScriptComplete`.
- A Twin script that queries `ScriptingCatalog` selects `sections`, or the result exceeds
  the shared Rhai value limit.

**Clearing and restarting**
- A cleared scene stays empty and ready when delayed work arrives, and the next Twin loads.
- After a reload require fresh readiness before you inspect terrain or Modelica.
- `PhysicsPerformance` rejects before the first physics step, also in a ready scene.
  Finish one sample before you inject a fault.
- Closing a scratch Modelica document retires its participant, in headless and windowed
  hosts (`modelica_compiled_metadata.rhai`).

**Lifecycle notices**
- The four `SIMULATION_*` channels report real start, user pause, user resume and stop. A
  rejected or repeated request adds no event. Holds are separate facts.

Scene, render and editor runs use a fresh process, keep settings in memory and never read
or write runtime overlays. The runner stops when a file-backed document is already
unsaved before the scenario starts.
