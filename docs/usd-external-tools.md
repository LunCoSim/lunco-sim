# LunCo schemas in external USD tools

LunCoSim scenes apply LunCo API schemas (`LunCoProgramAPI`, `LunCoTerrainAPI`,
…) and define LunCo prim types (`LunCoEnvironment`, `LunCoSightLine`, …). The
schema plugin that declares them to OpenUSD ships with LunCoSim. A USD tool
that loads the plugin knows every LunCo schema: its properties, their types,
fallbacks and allowed tokens.

- **Schema source:** [`crates/lunco-usd-authoring/schema/schema.usda`](../crates/lunco-usd-authoring/schema/schema.usda)
- **Shipped plugin:** `assets/schemas/lunco/` (`plugInfo.json` and
  `generatedSchema.usda`), written by
  `cargo run -p lunco-usd-authoring --example gen_schema --`
- **Test:** `scripts/tests/test_schema_plugin_stock_openusd.py`
- **Related:** [architecture/50-usd-driven-visuals.md](architecture/50-usd-driven-visuals.md)
  (adding a schema property)

## The plugin directory

The plugin is codeless: it holds declarations only, and no library to load.

| Build | Directory |
|---|---|
| Source checkout | `<checkout>/assets/schemas/lunco` |
| Installed build | `assets/schemas/lunco` beside the `luncosim` executable |
| Windows MSI | `<installation directory>\current\assets\schemas\lunco` |
| Linux AppImage | the image is read-only: run `LunCoSim-Linux-x86_64.AppImage --appimage-extract`, then use `squashfs-root/usr/bin/assets/schemas/lunco` |
| macOS package | inside `LunCoSim.app`, `assets/schemas/lunco` beside the executable |

## Pointing a tool at it

OpenUSD reads the plugin search path from the environment variable
`PXR_PLUGINPATH_NAME` when the process starts. Set it to the plugin directory
before the tool starts. Several directories are joined with `:` on Linux and
macOS and with `;` on Windows.

```sh
export PXR_PLUGINPATH_NAME="$PWD/assets/schemas/lunco"
usdview assets/scenes/luncosim/sandbox_scene.usda
```

`usdview` comes with a full OpenUSD build. Python with stock OpenUSD
(`pip install usd-core`) uses the same variable, or registers the directory
itself:

```python
from pxr import Plug, Usd

Plug.Registry().RegisterPlugins("/absolute/path/to/assets/schemas/lunco")
definition = Usd.SchemaRegistry().FindAppliedAPIPrimDefinition("LunCoProgramAPI")
print(definition.GetPropertyNames())
```

Blender and Omniverse embed their own OpenUSD build. Where that build keeps the
standard variable, `PXR_PLUGINPATH_NAME` set in the environment that launches
the application loads the plugin the same way. The repository test covers
stock OpenUSD from `usd-core`; it does not run Blender or Omniverse.

## What works

- Every LunCo type in `plugInfo.json` registers. Each entry is keyed by its
  type name, `LunCoSchema<identifier>`, and names the schema identifier that
  scenes author as its `UsdSchemaBase` alias.
- `Usd.SchemaRegistry` returns the prim definition of each applied API schema
  and each concrete prim type by its identifier.
- A prim with LunCo schemas in `apiSchemas` lists them in
  `GetAppliedSchemas()`, and its `lunco:*` properties carry the declared type
  and fallback.

## What does not work yet

- `lunco://` asset paths. LunCoSim resolves them against its asset library; no
  OpenUSD asset resolver for the scheme ships. In an external tool a reference,
  payload, sublayer or asset-valued attribute with a `lunco://` path stays
  unresolved: the tool reports it as a warning and the referenced content is
  absent from the stage. Prims and properties authored in the opened layer
  itself compose normally.

## Verifying

```sh
python3 -m venv /tmp/openusd && /tmp/openusd/bin/pip install usd-core
/tmp/openusd/bin/python scripts/tests/test_schema_plugin_stock_openusd.py
```

The test registers the shipped directory, asks the schema registry for every
declared type, opens `assets/scenes/luncosim/sandbox_scene.usda` and checks
that its LunCo schemas are known. It exits with 77 when `pxr` is not
importable. The nightly workflow runs it in the `schema-plugin` job.

### Every layer in the stock validator

```sh
/tmp/openusd/bin/pip install usd-core==26.11
/tmp/openusd/bin/python scripts/tests/usd_validation_check.py
```

The check opens every tracked USD layer under `assets/` in stock OpenUSD, runs all
`UsdValidation` validators and lists `lunco:` properties that no schema declares.
It resolves `lunco://` paths to `assets/`. It compares the findings with
`scripts/tests/fixtures/usd_validation_accepted.json`, where each rule has a
status (`by-design`, `to-fix` or `open`) and a reason. A finding that is not in the
file fails the check. A listed finding that is gone is reported and does not fail it. The nightly
workflow runs it in the `usd-validation` job.

After a change that removes or accepts findings, run it with `--write` and review
the difference of the file. A rule that is new in the file needs a status and a
reason before the check passes.
