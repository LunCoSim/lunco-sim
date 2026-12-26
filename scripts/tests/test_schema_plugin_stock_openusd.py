# Python because only stock OpenUSD (`usd-core`, module `pxr`) can observe whether the plugin registers, and no Rhai test can import it.
"""Stock OpenUSD registers the shipped LunCo schema plugin.

    python3 scripts/tests/test_schema_plugin_stock_openusd.py

Exit codes: 0 passed, 1 failed, 77 skipped because `pxr` is not importable.

Every probe runs in its own interpreter: OpenUSD's plugin registry and schema
registry are process-wide and keep a plugin once it is registered.
"""

from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PLUGIN_DIR = ROOT / "assets/schemas/lunco"
SCENE = ROOT / "assets/scenes/luncosim/sandbox_scene.usda"
MANIFEST = "plugInfo.json"
SCHEMA_PREFIX = "LunCo"
SKIPPED = 77
HAVE_PXR = importlib.util.find_spec("pxr") is not None
NO_PXR = "stock OpenUSD is not importable as `pxr`; install it with `pip install usd-core`"

# The registry lookup that returns the prim definition of each schema kind.
# The other kinds are abstract or not applied and have no prim definition.
PRIM_DEFINITION_LOOKUP = {
    "singleApplyAPI": "FindAppliedAPIPrimDefinition",
    "multipleApplyAPI": "FindAppliedAPIPrimDefinition",
    "concreteTyped": "FindConcretePrimDefinition",
}


def declared_plugin(plugin_dir: Path) -> dict:
    manifest = json.loads((plugin_dir / MANIFEST).read_text(encoding="utf-8"))
    (plugin,) = manifest["Plugins"]
    return plugin


def probe(plugin_dir: Path, scene: Path | None) -> dict:
    """What stock OpenUSD makes of the plugin in `plugin_dir`, and of `scene`."""
    from pxr import Plug, Tf, Usd

    plugin = declared_plugin(plugin_dir)
    types = plugin["Info"]["Types"]
    result = {"failures": [], "types": len(types), "scene_schemas": []}
    failures = result["failures"]

    registered = [found.name for found in Plug.Registry().RegisterPlugins(str(plugin_dir))]
    if plugin["Name"] not in registered:
        failures.append(f"plugin {plugin['Name']} was not registered from {plugin_dir}")
        return result
    try:
        registry = Usd.SchemaRegistry()
    except Tf.ErrorException as error:
        failures.append(f"the schema registry refused the plugin: {error}")
        return result

    for type_name, info in types.items():
        # Scenes author a schema by its UsdSchemaBase alias; a type that
        # declares none can only be asked for by its type name.
        identifier = info.get("alias", {}).get("UsdSchemaBase", type_name)
        try:
            schema_type = registry.GetTypeFromSchemaTypeName(identifier)
            if schema_type.isUnknown or schema_type != Tf.Type.FindByName(type_name):
                failures.append(f"{identifier}: not the identifier of registered type {type_name}")
                continue
            lookup = PRIM_DEFINITION_LOOKUP.get(info["schemaKind"])
            if lookup and getattr(registry, lookup)(identifier) is None:
                failures.append(f"{identifier}: no {info['schemaKind']} prim definition")
        except Tf.ErrorException as error:
            failures.append(f"{identifier}: {error}")

    if scene is None:
        return result
    stage = Usd.Stage.Open(str(scene))
    if not stage:
        failures.append(f"{scene} did not open")
        return result
    recognised = set()
    for prim in stage.TraverseAll():
        prim_type = prim.GetTypeName()
        if prim_type.startswith(SCHEMA_PREFIX):
            if registry.FindConcretePrimDefinition(prim_type) is None:
                failures.append(f"{prim.GetPath()}: unknown prim type {prim_type}")
            else:
                recognised.add(prim_type)
        applied = prim.GetAppliedSchemas()
        for authored in prim.GetPrimTypeInfo().GetAppliedAPISchemas():
            # A multiple-apply schema is authored as `<identifier>:<instance>`.
            identifier = authored.split(":", 1)[0]
            if not identifier.startswith(SCHEMA_PREFIX):
                continue
            if registry.FindAppliedAPIPrimDefinition(identifier) is None or authored not in applied:
                failures.append(f"{prim.GetPath()}: unknown API schema {authored}")
            else:
                recognised.add(identifier)
    result["scene_schemas"] = sorted(recognised)
    return result


def run_probe(plugin_dir: Path, scene: Path | None = None) -> dict:
    command = [sys.executable, str(Path(__file__).resolve()), "--probe", str(plugin_dir)]
    if scene is not None:
        command.append(str(scene))
    # A plugin path inherited from the caller would register the plugin before
    # the probe does.
    environment = {key: value for key, value in os.environ.items() if key != "PXR_PLUGINPATH_NAME"}
    finished = subprocess.run(command, capture_output=True, text=True, env=environment, check=False)
    if finished.returncode != 0 or not finished.stdout.strip():
        raise RuntimeError(
            f"probe of {plugin_dir} exited with {finished.returncode}\n{finished.stdout}\n{finished.stderr}"
        )
    return json.loads(finished.stdout.strip().splitlines()[-1])


@unittest.skipUnless(HAVE_PXR, NO_PXR)
class SchemaPluginStockOpenUsdTests(unittest.TestCase):
    def test_every_declared_type_registers_and_a_shipped_scene_knows_its_schemas(self) -> None:
        result = run_probe(PLUGIN_DIR, SCENE)
        self.assertEqual(result["failures"], [])
        self.assertGreater(result["types"], 0, "the shipped plugin declares no schema type")
        self.assertTrue(
            result["scene_schemas"],
            f"{SCENE.relative_to(ROOT)} applies no LunCo schema, so it proves nothing",
        )

    def test_a_type_named_by_its_identifier_is_refused(self) -> None:
        plugin = declared_plugin(PLUGIN_DIR)
        types = plugin["Info"]["Types"]
        plugin["Info"]["Types"] = {
            info["alias"]["UsdSchemaBase"]: {key: value for key, value in info.items() if key != "alias"}
            for info in types.values()
        }
        with tempfile.TemporaryDirectory(prefix="lunco-schema-plugin-") as directory:
            copy = Path(directory)
            shutil.copy(PLUGIN_DIR / "generatedSchema.usda", copy)
            (copy / MANIFEST).write_text(json.dumps({"Plugins": [plugin]}), encoding="utf-8")
            result = run_probe(copy)
        self.assertEqual(result["types"], len(types))
        self.assertTrue(
            result["failures"],
            "stock OpenUSD accepted schema types that have no identifier of their own",
        )


if __name__ == "__main__":
    if sys.argv[1:2] == ["--probe"]:
        print(json.dumps(probe(Path(sys.argv[2]), Path(sys.argv[3]) if len(sys.argv) > 3 else None)))
        raise SystemExit(0)
    if not HAVE_PXR:
        print(f"SKIPPED: {NO_PXR}", file=sys.stderr)
        raise SystemExit(SKIPPED)
    unittest.main()
