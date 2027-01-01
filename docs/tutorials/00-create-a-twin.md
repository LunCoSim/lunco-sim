# 00 — Create your first Twin

> **Pair with:** the **Twin** and **USD / Modelica** lessons in the luncosim
> workbench.

A Twin is the project that owns one engineered system. It is not a mesh, a
running process, or a Modelica file. It is a directory whose `twin.toml`
identifies the project and whose documents describe the system:

```text
my-rover-twin/
├── twin.toml                 # project identity and entry point
├── scene.usda                # composed 3-D system description
├── models/
│   └── Drive.mo              # continuous equations and state
└── scenarios/
    └── drive.rhai            # mission/test policy
```

The formats keep their normal responsibilities:

| Layer | Owns | Does not own |
|---|---|---|
| `twin.toml` | project identity and the active stage path | physical equations |
| USD | parts, transforms, variants, materials, topology, typed ports, and connections | Modelica state integration |
| Modelica | every model of the simulated system: continuous equations, step-by-step balances, state, and solved outputs | scene traversal or mission sequencing |
| Rhai | events, commands, parameters, sequencing, display formatting, and authored test verdicts | models with state between steps or physical units |
| SysML/KerML | Twin-owned requirements, verification cases, and system structure | full KerML expression execution or automatic USD projection |
| Rust / Avian | generic projection and engine mechanics | domain-specific names or hidden policy |

Python is an optional integration feature and is not used by the normal
workflow. Use Rhai for scenario and verification policy and Modelica for
continuous models; see [`sysml-requirements`](../../skills/sysml-requirements/SKILL.md)
for the Twin-owned requirements boundary.

## 1. Create the Twin

In the desktop workbench choose **File → New Twin…**, then select or create
the target folder. The command creates `twin.toml` and opens the new Twin.
Headless/API callers can dispatch `CreateTwin { path, name, default_scene }`.

To start from a working application instead of an empty folder, choose
**File → New → Twin from starter `tank`…** (API: `CreateTwin { path, starter:
"tank" }`). It copies the starter: a Modelica tank fed by a recorded inflow,
a dashboard with readouts, a chart and a valve control, and two verification
cases (one negative) that `luncosim test-twin --twin <folder>` runs
(`--jobs N` runs cases side by side, `--case TEXT` selects cases by name,
`--case-timeout SECS` limits each case, `--logs DIR` keeps their logs). Its
`README.md` explains how to replace the model and the inflow source.

For a Twin whose scenes are built from measures or data, choose the starter
`generated`. `sh build.sh` writes its scenes from a Rhai script without a
simulation, and `sh test.sh` runs its cases.

Before sharing, [choose a handoff format](#6-share-your-work). A scene that
uses your checkout's library can open locally and still fail for its recipient.

The resulting manifest has this shape:

```toml
name = "my-rover-twin"
version = "0.1.0"
description = "A minimal rover Twin"

[usd]
default_scene = "scene.usda"
```

With default-scene loading enabled and no scene override, opening this Twin
loads `scene.usda` relative to the Twin root. Other documents can supply
assets to that stage.

## 2. Author the system in USD

USD is the composition and topology layer. A minimal program attachment looks
like this:

```usda
#usda 1.0
(
    defaultPrim = "RoverTwin"
    upAxis = "Y"
    metersPerUnit = 1
)

def Xform "RoverTwin" (
    kind = "assembly"
)
{
    def Scope "Drive" (
        prepend apiSchemas = ["LunCoProgramAPI"]
    )
    {
        # A Twin's own files use twin:/ (from the Twin root) or a relative path.
        uniform asset info:sourceAsset = @twin:/models/Drive.mo@
    }
}
```

For a real vehicle, the same stage would reference authored component assets,
apply standard USD physics schemas, select variants, and connect typed ports:

```usda
double inputs:throttle.connect = </RoverTwin/Drive.outputs:throttle>
```

The connection is a USD fact. The composed stage resolves references, payloads,
variants, and the connection graph; the runtime projects that result. A
composed stage by itself does not execute Modelica, Rhai, physics, or rendering.

## 3. Put continuous behaviour in Modelica

`models/Drive.mo` should contain the equations, not a polling loop. This small
example is intentionally simple: it turns a command into a first-order speed
response and exposes the state as an output.

```modelica
within MyRover;

model Drive
  input Real throttle;
  output Real speed;
  parameter Real timeConstant = 1.0;
initial equation
  speed = 0.0;
equation
  der(speed) = (max(-1.0, min(1.0, throttle)) - speed) / timeConstant;
end Drive;
```

The example shows the ownership boundary. Modelica advances `speed`; it does
not find USD prims or decide when a mission is complete. In a physical Twin,
the same boundary can be an acausal Modelica network: electrical, hydraulic,
thermal, and mechanical domains remain ordinary Modelica components connected
through their declared ports. The runtime mechanism is generic; it does not
infer a domain from a prim name.

## 4. Use Rhai for scenario policy

`scenarios/drive.rhai` is where a mission or test observes the system and sends
semantic commands. It should not reimplement the differential equation:

```rhai
fn on_start(me, ctx) {
    this.elapsed = 0.0;
    print("Drive Twin started");
}

fn on_event(me, evt, ctx) {
    if evt.name == "DriveComplete" {
        print("Drive observation complete");
        this.done = true;
    }
}
```

Production scenarios observe an authoritative port or event and emit an
authored verdict. A timer is not a physical acceptance condition.

## 5. Run and inspect the Twin

Choose either an installed GitHub build or a fresh source-checkout build, then
open the declared stage on an explicit free API port. An installed command on
`PATH` is preferred; a source checkout should point at its freshly built
production executable:

```bash
export LUNCOSIM_BIN="${LUNCOSIM_BIN:-luncosim}"
# Source-checkout alternative:
# export LUNCOSIM_BIN="$PWD/target/debug/luncosim"
"$LUNCOSIM_BIN" --api 4148 --scene /path/to/my-rover-twin/scene.usda
```

The API port is useful for both a UI session and headless inspection:

```bash
curl -s http://127.0.0.1:4148/api/ready | jq
curl -s http://127.0.0.1:4148/api/commands/schema | jq
```

`/api/ready` proves that the world has crossed its authored readiness gates,
including the first complete viewport frame and every dataset the Twin's
`readiness.presentation` policy requires; datasets it marks optional are listed
under `degraded`. It is not a substitute for observing the behaviour. For an authored scenario gate,
use the production test command:

```bash
"$LUNCOSIM_BIN" test \
  --scene /path/to/my-rover-twin/scene.usda \
  --max-ticks 6000
```

Once `/api/ready` is green, the workbench can capture a real frame through the
same typed command surface used by other clients:

```bash
curl -s -X POST http://127.0.0.1:4148/api/commands \
  -H 'content-type: application/json' \
  -d '{
    "type": "ExecuteCommand",
    "command": "CaptureScreenshot",
    "params": {
      "save_to_file": true,
      "path": "twin-first-frame.png",
      "region": []
    }
  }'
```

When finished, send the typed `Exit` command and verify that the process and
port are gone before opening another Twin. This is important because a Twin's
Modelica participants, handles, timelines, and UI state are scoped to its
lifecycle.

## 6. Share your work

Choose by what the recipient needs to do. Each example shows paths under
one root. For a branch, only the changed path is shown.

| Recipient's goal | Send | Minimal example | What the recipient needs |
|---|---|---|---|
| Review and integrate a change | Git branch and PR | `lunco-sim/assets/shaders/rover_hull.wesl` | Repository, base and head commits, diff and focused checks |
| Preview a change against a known library | Changed-file package | `preview/{README.md, assets/shaders/rover_hull.wesl}` | Matching checkout and executable, target scene and overlay instructions |
| Open a project without the sender's checkout | Standalone Twin | `replacement/{twin.toml, replacement.usda}` | Compatible app and all project dependencies inside the folder |
| Reproduce a measurement | Experiment kit | `run/{README.md, twin/twin.toml, twin/scene.usda, twin/check.rhai, inputs.csv, expected.csv}` | Pinned build and inputs, exact command, clock, solver settings, seed if used, units and pass tolerances |

Leave unchanged shared libraries out by default. Trace references from the
entry scene, including `lunco://` assets, models, scripts and data. List each
external source and revision. For every bundled dependency give its path,
origin, version and redistribution terms. If a separate project library is
still required, label the package accordingly. Keep credentials, caches and
local settings out of the delivery.

### Open an exported Twin

Save changes, activate the intended Twin and choose **File → Export Twin…**.
Wait for `twin.exported` in Recent Events and inspect the ZIP. The
[exporter](../architecture/13-twin-and-workflow.md#sharing-a-twin) packs
on-disk files under the Twin root, skips dot entries and root `.gitignore`
matches, and can fill missing `[requires]` versions in the archived manifest.
It does not collect dependencies from outside the root. Version warnings
alone cannot tell you whether all referenced files are present.

Extract into an empty directory. In **File → Open Folder/Twin…** select
the **inner folder containing `twin.toml`**. A plain folder opens a temporary
workspace. The strict `OpenTwin` command requires the manifest with `name`
and `version`. For automatic loading also check `[usd].default_scene` and
enable default-scene loading as in [step 1](#1-create-the-twin). Confirm
the active root, ready state and a known prim in the extracted scene before
calling it standalone.

### Check a changed-file package

Copy the changed files over a **disposable copy** of the base `assets/` folder, at
the revision that the package names, and keep their folders. Then start the
matching executable on that copy:

```bash
LUNCO_ASSET_ROOT="$RUN/assets" "$LUNCOSIM_BIN" --api "$PORT" --scene <scene in the copy>
```

`RUN` is the folder that holds the copy and `PORT` is a free API port. After
[shutdown](#5-run-and-inspect-the-twin), discard only the copy.

### Reusable README and inventory

Use this as a companion `README.md` or PR description. Replace the example
values. Keep the TOML handoff manifest in the README for the recipient.
LunCoSim reads project settings from `twin.toml` separately.

````markdown
# Replacement Twin

Open the extracted project to inspect a single light. Start with a clean
session and default-scene loading enabled. Choose a free PORT and set
LUNCOSIM_BIN to the absolute path of the installed executable. After launch,
POST each command as JSON to `http://127.0.0.1:$PORT/api/commands`. For
example, send `{"type":"ExecuteCommand","command":"ReadActiveWorkspace","params":{}}`.
Wait for the extracted root and readiness before querying the light.

```toml
format = "standalone Twin"
included = ["replacement/twin.toml", "replacement/replacement.usda"]
external = ["LunCoSim <platform> <version> (<commit>)"]
source = "LunCoSim/lunco-sim <commit>, assets/scenes/tests/twin_session_retirement/replacement"
bundled_dependencies = []
working_directory = "replacement/ under the extraction directory"
launch = '"$LUNCOSIM_BIN" --no-ui --api "$PORT"'
commands = [
  'OpenTwin {"path":"<absolute path to replacement>"}',
  'ReadActiveWorkspace {}',
  'GetReadiness {}',
  'QueryUsdPrim {"path":"/World/TestLight"}',
]
expected = "Extracted Twin root, ready without faults, TestLight spawned as DistantLight"
cleanup = "Send Exit to your session, verify the PID and port are gone, then discard the extraction."
```
````

Include the README itself in the inventory if shipped inside the archive.
Record actual versions, commands, results and untested steps alongside the
[handoff report](../../skills/compose-multidomain-twin/SKILL.md#handoff-report).
For experiments, keep the expected outputs separate from the new run.

## What to remember

1. A Twin names the project and its active stage.
2. USD authors the composed system facts and topology once.
3. Modelica owns every model of the system that carries state between steps
   or has physical units, including daily step-by-step models.
4. Rhai owns scenario policy and verdicts.
5. Rust projects generic authored contracts; it does not grow a battery,
   hydraulic, or thermal special case.

Continue with [01 — Lander → Rover mission](01-lander-rover-mission.md) for a
complete multi-domain example, then [03 — Cosim](03-cosim.md) for the live
Modelica/physics communication boundary.
