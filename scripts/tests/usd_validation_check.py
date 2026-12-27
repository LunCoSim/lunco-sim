#!/usr/bin/env python3
# Python because the validators of OpenUSD exist only in `usd-core` (module `pxr`), which neither the app nor a Rhai test can load.
"""Run the validators of stock OpenUSD over every shipped USD layer.

    python3 scripts/tests/usd_validation_check.py            # compare with the accepted findings
    python3 scripts/tests/usd_validation_check.py --write    # store the present findings as accepted

`fixtures/usd_validation_accepted.json` holds the accepted findings. Each rule
has a `status`, a `reason` and its findings as `layer: [paths]`:

    by-design  LunCoSim authors this on purpose
    to-fix     the layer is wrong and is not repaired yet
    open       the team has not decided yet

A finding is named by the layer and path that author it, so a component used by
fifty scenes gives one finding. A finding that is not accepted fails the check.
An accepted finding that is gone is reported and does not fail it. Every run
prints the number of findings of each accepted rule.

`--write` keeps the status and reason of a known rule and leaves those of a new
rule empty; the check refuses an empty one, so fill them in by hand.

Exit codes: 0 passed, 1 failed, 77 skipped because `pxr` is not importable.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
ACCEPTED = ROOT / "scripts/tests/fixtures/usd_validation_accepted.json"
PLUGIN_DIR = ROOT / "assets/schemas/lunco"
USD_SUFFIXES = (".usd", ".usda", ".usdc")
STATUSES = ("by-design", "to-fix", "open")
SKIPPED = 77

# The first three are rules of this script, beside the ones OpenUSD brings.
UNREADABLE = "layer:Unreadable"
NOT_RUN = "validator:NotRun"
UNDECLARED = "lunco:UndeclaredProperty"
UNRESOLVABLE = "usdUtilsValidators:MissingReferenceValidator.UnresolvableDependency"
# The last name of these properties is the author's, so no schema can declare it.
AUTHOR_NAMED = ("lunco:param:", "lunco:factor:", "lunco:offset:")

Finding = tuple[str, str, str]  # rule, layer, path


def shipped_layers() -> list[Path]:
    names = subprocess.check_output(["git", "ls-files", "-z", "assets"], cwd=ROOT, text=True).split("\0")
    return [ROOT / name for name in names if name.endswith(USD_SUFFIXES)]


def layer_name(layer) -> str:
    """The layer's path in the repository; its identifier when it has no file there."""
    if not layer.realPath:
        return layer.identifier
    path = Path(os.path.realpath(layer.realPath))
    return path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else path.as_posix()


def site_of(site, stage) -> tuple[str, str]:
    """The strongest layer and path that author what a validation error points at.

    The path is `/` for the stage itself, and for a validator that names a layer
    without a spec in it: the attribute type check does so for an attribute that
    comes through a reference, and names the spec when it checks that layer.
    """
    for spec in (site.GetPropertySpec(), site.GetPrimSpec()):
        if spec:
            return layer_name(spec.layer), str(spec.path)
    if site.IsProperty():
        stack = site.GetProperty().GetPropertyStack()
    elif site.IsPrim() and not site.GetPrim().IsPseudoRoot():
        stack = site.GetPrim().GetPrimStack()
    else:
        stack = []
    if stack:
        return layer_name(stack[0].layer), str(stack[0].path)
    return layer_name(site.GetLayer() or stage.GetRootLayer()), "/"


class Validator:
    def __init__(self) -> None:
        from pxr import Usd, UsdValidation

        self.context = UsdValidation.ValidationContext
        self.validators = UsdValidation.ValidationRegistry().GetOrLoadAllValidators()
        self.everything = self.context(self.validators)
        registry = Usd.SchemaRegistry()
        self.schema_kinds = (registry.FindConcretePrimDefinition, registry.FindAppliedAPIPrimDefinition)
        self.declared = self.declared_properties()

    def declared_properties(self) -> set[str]:
        """Every `lunco:` property that a type of the shipped plugin declares."""
        (plugin,) = json.loads((PLUGIN_DIR / "plugInfo.json").read_text(encoding="utf-8"))["Plugins"]
        declared = set()
        for type_name, info in plugin["Info"]["Types"].items():
            identifier = info.get("alias", {}).get("UsdSchemaBase", type_name)
            for find in self.schema_kinds:
                definition = find(identifier)
                if definition:
                    declared.update(definition.GetPropertyNames())
        return declared

    def errors(self, stage) -> tuple[list, list[str]]:
        """The errors of `stage`, and the validators that raised instead of answering."""
        from pxr import Tf

        try:
            return self.everything.Validate(stage), []
        except Tf.ErrorException:
            errors, not_run = [], []
            for validator in self.validators:
                try:
                    errors += self.context([validator]).Validate(stage)
                except Tf.ErrorException:
                    not_run.append(validator.GetMetadata().name)
            return errors, not_run

    def findings(self, stage) -> dict[Finding, str]:
        """Each finding of `stage` with the message that explains it."""
        root = layer_name(stage.GetRootLayer())
        found: dict[Finding, str] = {}
        errors, not_run = self.errors(stage)
        for name in not_run:
            found[(NOT_RUN, root, name)] = "the validator raised an error on this stage"
        for error in errors:
            sites = error.GetSites()
            layer, path = site_of(sites[0], stage) if sites else (root, "/")
            rule, message = str(error.GetIdentifier()), error.GetMessage()
            if rule == UNRESOLVABLE:
                # Its site is only the layer; the message quotes the missing address.
                path = message.split("'")[1].replace(f"{ROOT}/", "")
            found.setdefault((rule, layer, path), message)
        for prim in stage.TraverseAll():
            for prop in prim.GetAuthoredPropertiesInNamespace("lunco"):
                name = prop.GetName()
                if name in self.declared or name.startswith(AUTHOR_NAMED):
                    continue
                spec = prop.GetPropertyStack()[0]
                found.setdefault(
                    (UNDECLARED, layer_name(spec.layer), str(spec.path)), f"no LunCo schema declares {name}"
                )
        return found


def check_layers(validator: Validator, layers: list[Path]) -> dict[Finding, str]:
    from pxr import Tf, Usd

    found: dict[Finding, str] = {}
    for path in layers:
        try:
            stage = Usd.Stage.Open(str(path))
        except Tf.ErrorException as error:
            detail = " ".join(str(error).split()).rsplit(f"{path.name}:", 1)[-1]
            found[(UNREADABLE, path.relative_to(ROOT).as_posix(), "/")] = detail
            continue
        for finding, message in validator.findings(stage).items():
            found.setdefault(finding, message)
    return found


def prove_the_check_detects(validator: Validator) -> None:
    """A stage with two known faults gives both findings; otherwise a clean result means nothing."""
    from pxr import Sdf, Usd, UsdGeom

    stage = Usd.Stage.CreateInMemory()
    UsdGeom.Cube.Define(stage, "/Outer")
    inner = UsdGeom.Cube.Define(stage, "/Outer/Inner").GetPrim()
    inner.CreateAttribute("lunco:noSchemaDeclaresThis", Sdf.ValueTypeNames.Double).Set(1.0)
    found = {(rule, path) for rule, _, path in validator.findings(stage)}
    expected = {
        ("usdGeomValidators:EncapsulationChecker.InvalidNestedGprims", "/Outer/Inner"),
        (UNDECLARED, "/Outer/Inner.lunco:noSchemaDeclaresThis"),
    }
    if not expected <= found:
        raise SystemExit(f"FAILED: the check misses known faults: {sorted(expected - found)}")


def read_accepted() -> dict:
    return json.loads(ACCEPTED.read_text(encoding="utf-8"))["rules"] if ACCEPTED.exists() else {}


def write_accepted(found: dict[Finding, str], accepted: dict) -> None:
    rules: dict = {}
    for rule, layer, path in sorted(found):
        known = accepted.get(rule, {})
        entry = rules.setdefault(
            rule, {"status": known.get("status", ""), "reason": known.get("reason", ""), "findings": {}}
        )
        entry["findings"].setdefault(layer, []).append(path)
    ACCEPTED.write_text(json.dumps({"rules": rules}, indent=1) + "\n", encoding="utf-8")
    print(f"{len(found)} findings of {len(rules)} rules written to {ACCEPTED.relative_to(ROOT)}")


def report(found: dict[Finding, str], accepted: dict) -> bool:
    known = {
        (rule, layer, path)
        for rule, entry in accepted.items()
        for layer, paths in entry["findings"].items()
        for path in paths
    }
    print("\nAccepted findings still present:")
    for status in STATUSES:
        for rule, entry in accepted.items():
            if entry["status"] == status:
                count = sum(finding[0] == rule for finding in known & found.keys())
                print(f"  {status:9} {count:4}  {rule}: {entry['reason']}")

    gone = sorted(known - found.keys())
    if gone:
        print(f"\n{len(gone)} accepted findings are gone; remove them with --write:")
        for rule, layer, path in gone:
            print(f"  {rule}  {layer} <{path}>")

    unexplained = [rule for rule, entry in accepted.items()
                   if entry["status"] not in STATUSES or not entry["reason"]]
    for rule in unexplained:
        print(f"\nFAILED: accepted rule {rule} needs a reason and a status of {', '.join(STATUSES)}")

    new = sorted(found.keys() - known)
    if new:
        print(f"\nFAILED: {len(new)} new findings:")
        for finding in new:
            rule, layer, path = finding
            print(f"  {rule}  {layer} <{path}>\n      {found[finding]}")
    return not new and not unexplained


def main() -> int:
    parser = argparse.ArgumentParser(description="Run the validators of stock OpenUSD over assets/.")
    parser.add_argument("--write", action="store_true", help="store the present findings as accepted")
    options = parser.parse_args()
    if importlib.util.find_spec("pxr") is None:
        print("SKIPPED: stock OpenUSD is not importable as `pxr`; install it with `pip install usd-core`",
              file=sys.stderr)
        return SKIPPED

    from pxr import Ar, Plug, Usd

    with tempfile.TemporaryDirectory(prefix="lunco-usd-validation-") as directory:
        # Stock OpenUSD looks an address of an unknown scheme up as a path in its
        # search directories, so a link named `lunco:` resolves `lunco://` addresses.
        (Path(directory) / "lunco:").symlink_to(ROOT / "assets", target_is_directory=True)
        Ar.DefaultResolver.SetDefaultSearchPath([directory])
        Plug.Registry().RegisterPlugins(str(PLUGIN_DIR))
        validator = Validator()
        prove_the_check_detects(validator)
        layers = shipped_layers()
        found = check_layers(validator, layers)

    print(f"OpenUSD {'.'.join(map(str, Usd.GetVersion()[1:]))}, {len(validator.validators)} validators, "
          f"{len(layers)} layers, {len(found)} findings")
    if not layers:
        raise SystemExit("FAILED: no USD layer found under assets/")
    accepted = read_accepted()
    if options.write:
        write_accepted(found, accepted)
        return 0
    return 0 if report(found, accepted) else 1


if __name__ == "__main__":
    raise SystemExit(main())
