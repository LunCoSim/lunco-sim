---
name: luncosim-onboarding
description: >
  Start working with LunCoSim: choose the right skill and file format, set up a
  terminal, tell the installed app, the checkout and the running binary apart, and take
  a change from a worktree through a preview to a draft pull request. Use for "where do
  I start", "what can LunCoSim do", "which format should I use", "which build am I
  running", "invalid asset root", or a first contribution. Not for finding a crate
  (repo-map) or checking whether a feature exists (capability-discovery).
---

# Start with LunCoSim

1. State the outcome and choose one primary skill in [`../README.md`](../README.md).
2. If you do not know whether the feature exists, begin with
   [`capability-discovery`](../capability-discovery/SKILL.md).
3. Choose the format that owns the fact (below).
4. Make the smallest change, validate it, prove it in your own session, and end with
   the [handoff](../README.md#handoff).

For a first Twin, follow [Create your first Twin](../../docs/tutorials/00-create-a-twin.md).

## Which format

| Format | Use it for | Not for |
|---|---|---|
| `twin.toml` | Twin identity, default scene, the other Twins it uses | Equations, policy |
| USD (`.usda`) | Parts, transforms, materials, physics, ports, connections | Equations, sequencing |
| Modelica (`.mo`) | Every model with state or physical units | Scene traversal, policy |
| Rhai (`.rhai`) | Missions, parameters, commands, tools, test verdicts | Models with state between steps |
| SysML/KerML | Requirements, verification cases, system structure | Creating the scene |
| Rust | Generic engine mechanisms | Anything the formats above can express |

Python is optional. You do not need it to use or script LunCoSim.

## From checkout to review: the terminal workflow

### Know what you are looking at

| Thing | Check its revision |
|---|---|
| Installed application (a release you use as a product) | `luncosim -V`; on Windows `& "$env:LOCALAPPDATA\luncosim\current\luncosim.exe" -V` |
| Source checkout or worktree | `git rev-parse --short HEAD` and `git status --short` |
| Running binary | `"$LUNCOSIM_BIN" -V` |
| Asset root: `LUNCO_ASSET_ROOT` when set, otherwise found from the binary or the current directory | `echo "$LUNCO_ASSET_ROOT"` |
| Twin: a folder with `twin.toml`, often its own repository | `git -C <twin> log -1 --oneline` |

`-V` prints the version, commit, a `-dirty` marker, profile and platform. If the commit
differs from the checkout, it is not the same code, whatever the version says.

### Set up the terminal

```bash
export LUNCOSIM_BIN="$PWD/target/debug/luncosim"
export LUNCO_ASSET_ROOT="$PWD/assets"
```

```powershell
$env:LUNCOSIM_BIN     = "$PWD\target\debug\luncosim.exe"
$env:LUNCO_ASSET_ROOT = "$PWD\assets"
```

### Reuse or rebuild

- Same commit and not `-dirty`: reuse the binary.
- Otherwise: `cargo build -p lunco-luncosim --bin luncosim`.
- Only Rhai, USD, Modelica, WESL or HTML/CSS changed: no rebuild. Reload through the API.
- Never test a source change with the installed application.
- The Modelica library changed: run `modelica_library_indexer`
  ([repo-map](../repo-map/SKILL.md)).

### Worktree, preview, pull request

```bash
git worktree add ../my-fix -b my-fix && cd ../my-fix
# set LUNCOSIM_BIN and LUNCO_ASSET_ROOT for this worktree, then build
"$LUNCOSIM_BIN" --validate <file or Twin folder>
"$LUNCOSIM_BIN" --api 4101
curl -s http://127.0.0.1:4101/api/commands -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"CaptureScreenshot","params":{"save_to_file":true,"path":"preview.png"}}'
git diff                    # read all of it
git add <files> && git commit -m "..." && git push -u origin my-fix
gh pr create --draft --fill
```

A maintainer's agent lands verified work on `main` instead of opening a pull request
([`AGENTS.md`](../../AGENTS.md)).

### "invalid asset root"

`LUNCO_ASSET_ROOT` points at a folder that does not exist. Unset it, so that a checkout
binary finds its own `assets/`, or point it at a real asset folder. Do not create an
empty folder there: the application then starts without assets and fails later, far from
the cause.
