---
name: luncosim-onboarding
description: Help a new LunCoSim user or AI agent choose the right skill, understand the Twin/USD/Modelica/Rhai/SysML/Python boundaries, install or connect MCP, and start a source or installed build. Use for questions like “where do I start”, “what can LunCoSim do”, “how do skills work”, or “which format/tool should I use”.
---

# LunCoSim onboarding and skill routing

Use this auto-discoverable skill as the first stop for an unfamiliar LunCoSim
request. The full cross-host router is [`../START-HERE.md`](../START-HERE.md);
read it before choosing an implementation skill.

1. State the requested outcome and inspect
   [`capability-discovery`](../capability-discovery/SKILL.md) when the feature
   is not already known.
2. Choose exactly one primary runbook from [`../README.md`](../README.md).
   Supporting skills are loaded only when that primary runbook defers to them.
3. Read the owner/source and make the smallest authored change in the format
   that owns the fact: USD for scene identity/topology/materials, Modelica for
   continuous equations, Rhai for policy/sequencing/verdicts, SysML/KerML for
   requirements and verification cases, and Rust for generic engine seams.
4. Validate with the production binary or API surface named by the runbook.
   `python3 scripts/validate_skills.py` checks this catalogue only; Python is
   an optional LunCoSim integration, not a normal runtime requirement.
5. Hand off owner, files, exact checks, runtime/visual evidence, limits, and
   branch/commit. “Not found” must name the searched scope; it is not a claim
   that the capability is impossible.

For MCP, install or run `@lunco/mcp-server` and point it at an already-running
LunCoSim API. The server exposes the packaged skill catalog and Markdown
resources, but it does not silently launch the simulator or replace the
production binary. Set `LUNCOSIM_BIN` when the simulator is installed outside
`PATH`; in a source checkout use the freshly built `target/debug/luncosim`.

## From checkout to review: the terminal workflow

A contributor previews an asset change from the right checkout without touching
the installed app. Follow this when a change needs runtime or visual evidence.

### The five things you may be looking at

| Thing | What it is | Where it lives | Check its revision |
|---|---|---|---|
| Installed application | The packaged release (MSI/pkg/AppImage) you use as a product | Windows MSI payload: `%LOCALAPPDATA%\luncosim\current` (or the MSI-chosen dir, `current\` is live) | `& "$env:LOCALAPPDATA\luncosim\current\luncosim.exe" -V` |
| Source checkout | The git clone or worktree you edit | your checkout, e.g. `C:\Users\salek\source\LunCoSim` | `git -C <checkout> rev-parse --short HEAD` and `git status --short` |
| Running binary | The `luncosim` process you launch for evidence | `$env:LUNCOSIM_BIN` (installed on `PATH`, or `<checkout>\target\debug\luncosim.exe`) | `& $env:LUNCOSIM_BIN -V`; a live app also answers `GET /api/v1/instance` |
| Shared asset root | Where scene, Modelica and UI assets are read from | `$env:LUNCO_ASSET_ROOT` when set, else resolved from the binary/current-directory ancestry (a checkout resolves `<checkout>\assets`); downloaded assets also live in the user cache `%LOCALAPPDATA%\lunco` | `echo $env:LUNCO_ASSET_ROOT`, `Test-Path`, and `ListDatasets` through the API |
| Twin folders / repositories | A Twin is a folder with `twin.toml`, opened with `--twin`; repositories under the LunCoSim organisation hold them | Hyperdrive Twins table lists them; `git -C <twin> log -1 --oneline` where the folder is a repo | `git -C <twin> status --short`, `git -C <twin> log -1 --oneline` |

`-V` prints version, commit, a `-dirty` marker, profile and platform, for example
`luncosim 0.6.0-dev (0a4bf06e-dirty) debug windows/x86_64`. A binary and a
checkout whose commits differ are **not** the same code, whatever the version
prefix says.

### Set the environment once per terminal

```powershell
# PowerShell
$env:LUNCOSIM_BIN     = "C:\Users\salek\source\LunCoSim\target\debug\luncosim.exe"
$env:LUNCO_ASSET_ROOT = "C:\Users\salek\source\LunCoSim\assets"
```

```bash
# bash
export LUNCOSIM_BIN="${LUNCOSIM_BIN:-$PWD/target/debug/luncosim}"
export LUNCO_ASSET_ROOT="$PWD/assets"
```

### Reuse or rebuild?

- `& $env:LUNCOSIM_BIN -V` names the same commit as `git rev-parse --short HEAD`
  and has no `-dirty` marker → **reuse it**.
- A different commit or `-dirty` → **rebuild incrementally**:
  `cargo build -p lunco-luncosim --bin luncosim -j 4`.
- The installed app is for using the product; never test source changes with it.
- Startup fails on assets, or a scene shows stale UI/models → check
  `LUNCO_ASSET_ROOT` before rebuilding. A missing asset is not a code bug.
- After changing the Modelica library, regenerate its index with the
  `modelica_library_indexer` binary (see `repo-map`); that is a generator, not
  part of the runtime.

### Branch or worktree → preview → scoped diff → draft PR

```powershell
cd C:\Users\salek\source\LunCoSim
git worktree add ..\LunCoSim-wt-myfix -b my-fix
cd ..\LunCoSim-wt-myfix
cargo build -p lunco-luncosim --bin luncosim -j 4
$env:LUNCOSIM_BIN     = "$PWD\target\debug\luncosim.exe"
$env:LUNCO_ASSET_ROOT = "$PWD\assets"

# Preview: launch your own session on a free port, then drive it.
& $env:LUNCOSIM_BIN --api 4101
# POST /api/commands with ExecuteCommand; CaptureScreenshot saves a PNG:
# {"type":"ExecuteCommand","command":"CaptureScreenshot","params":{"save_to_file":true,"path":"preview.png"}}
```

`luncosim --validate <path | twin folder>` pre-flight-checks assets without a
window or GPU, so run it before launching.

When the preview looks right:

```powershell
git diff --stat        # the change you mean to review
git diff               # read it once, fully, before committing
git add -A; git commit -m "…"
git push -u origin my-fix
gh pr create --draft --fill
```

The runtime (`luncosim`), optional generators (`modelica_library_indexer`,
`scripts/prebuild_modelica.py`) and the test scripts have separate roles:
`scripts/run_scene_tests.sh` builds the production runner once and runs the
authored scene tests (headless, graphics, editor); `scripts/api/*.py` drive a
real session through `scripts/api/runtime.py`. Read
[`../test-via-api/SKILL.md`](../test-via-api/SKILL.md) before writing an API test.

### When the asset root is missing

A bogus `LUNCO_ASSET_ROOT` fails loudly at startup:

```text
luncosim startup failed: invalid asset root C:\Users\salek\definitely-missing-assets:
io: The system cannot find the file specified. (os error 2)
```

Recover by removing the variable (a checkout binary then resolves its own
`assets/`) or pointing it at a real asset directory:

```powershell
Remove-Item Env:\LUNCO_ASSET_ROOT
# or: $env:LUNCO_ASSET_ROOT = "C:\Users\salek\source\LunCoSim\assets"
```

Never create an empty directory at the wrong path to silence it: the app would
start with no assets and fail later, further from the cause.
