# Lunica

> **Try it live:** [**lunica.lunco.space**](https://lunica.lunco.space) — runs in the browser. Early preview build; expect rough edges.

**Lunica** is the Modelica workbench of LunCoSim as an application of its own: code
editor, schematic diagram, package browser, simulation and plots, without a 3D
world. It runs on the desktop and in the browser and compiles models with
Rumoca. `luncosim` contains the same workbench as its **Lunica** perspective.

## CLI Usage (Desktop)

```bash
cargo run -p lunco-modelica-ui --bin lunica -- [FLAGS]
```

| Flag | Description |
|---|---|
| `--api [PORT]` | Enable the HTTP API server. Default port is 4101. |
| `--no-ui` | Run without a window. Also `LUNCO_NO_UI=1`. |

## Web Usage (Wasm)

Lunica can be served as a web application:

```bash
./scripts/build_web.sh build lunica
./scripts/build_web.sh serve lunica   # http://localhost:8080
```

## Key Workflows

### 1. Modelica source libraries
No external Modelica library is required to launch Lunica. The Twin Browser and
Components palette use the package roots and classes present in the installed
library index, so any installed library can be browsed through the same UI.
Curated Welcome learning paths appear only when all their referenced classes
are present; indexed library examples and bundled LunCoSim demos remain
available when no curated path matches.

On desktop, install a source-library dataset through **Settings → Data &
libraries**, or configure a local source root through **Settings → Modelica…**.
Models can use the library as soon as its sources are parsed. The workbench then
builds the editor index for the palette and the class search in the background;
if that fails, the **Modelica settings** panel shows why and prepares it again. To
build both yourself for a configured source root:

```bash
cargo run --release -p lunco-modelica-assets --bin modelica_library_indexer
```

### 2. Modeling & Simulation

Edit the model as text or as a diagram, compile it, set the experiment bounds and
run it, then plot its variables live or from the results.

The Modelica Workspace remains pinned in the center. Closing the last model
returns to its start actions while the Twin Browser, Components palette and
Inspector remain in their assigned panes.

## See also

- [**Modelica Domain Architecture**](../../architecture/20-domain-modelica.md) — how Lunica handles DAEs and solvers.
- [**Wasm Web Worker & Web Build**](../../architecture/30-wasm-web-worker.md) — the wasm/WebGPU pipeline, build/deploy, and how Lunica stays responsive during compiles on the web.
