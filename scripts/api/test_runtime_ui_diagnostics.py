#!/usr/bin/env python3
"""Runtime UI surface diagnostics in a windowed production host; Rhai owns verdicts.

Opens a Twin whose surfaces each fail one way (template, stylesheet, dropped
value, nothing publishing the namespace), breaks the projection policy, then
repairs the Twin's files on disk and restores the application policy, and requires every diagnostic
to clear. The Twin lives under `target/`, outside the engine asset tree, so the
repair also exercises `twin://` file watching.
"""
from __future__ import annotations

import argparse
import shutil
import time
from pathlib import Path

from runtime import BINARY, ROOT, ProductionSession, assert_render_log_clean

FIXTURE = ROOT / "assets/scenes/tests/runtime_ui_diagnostics"
VERDICTS = ROOT / "assets/scenarios/tests/runtime_ui_diagnostics.rhai"
INVALID_POLICY = 'fn project(facts) { #{visible: true, properties: "invalid view model"} }'


def materialize(target: Path) -> None:
    shutil.rmtree(target, ignore_errors=True)
    for source in FIXTURE.rglob("*"):
        if source.is_file():
            path = target / source.relative_to(FIXTURE)
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, path)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--timeout", type=float, default=60)
    args = parser.parse_args()
    twin = ROOT / "target" / f"runtime-ui-diagnostics-{args.port}"
    materialize(twin)
    verdicts = VERDICTS.read_text()
    with ProductionSession(args.port, windowed=True, extra_args=("--no-throttle",),
                           log_path=args.log) as session:
        pid = session.process.pid
        assert Path(f"/proc/{pid}/cwd").resolve() == ROOT
        assert Path(f"/proc/{pid}/exe").resolve() == BINARY.resolve()
        print(f"OWNED pid={pid} port={args.port}", flush=True)

        def command(name: str, **params):
            result = session.post({"type": "ExecuteCommand", "command": name, "params": params})
            if result.get("error"):
                raise RuntimeError(result)
            return result.get("data", {})

        def rhai(code: str) -> str:
            return command("RunRhai", code=verdicts + "\n" + code)["stdout"].strip()

        def wait(code: str, expected: str, what: str) -> None:
            deadline = time.monotonic() + args.timeout
            while rhai(code) != expected:
                if time.monotonic() > deadline:
                    raise RuntimeError(f"timed out waiting for {what}: {rhai('ui_findings()')}")
                time.sleep(0.25)

        def verdict(call: str, title: str, count: int) -> None:
            output = rhai(call + ";")
            if f"TESTS_OK {count}" not in output or f"{title}: PASS" not in output:
                raise RuntimeError(f"authored verdict failed: {output}")
            print(f"{title}: PASS ({count})", flush=True)

        previous = command("RunRhai", code="twin_source_identity()")["stdout"]
        command("OpenTwin", path=str(twin))
        deadline = time.monotonic() + args.timeout
        while command("RunRhai", code="twin_source_identity()")["stdout"] == previous:
            if time.monotonic() > deadline:
                raise RuntimeError("the diagnostics Twin did not open")
            time.sleep(0.1)
        # Opening a Twin without a default scene replaces the scene, so load
        # one only after the open completes.
        command("LoadScene", path="lunco://scenes/tests/modelica_runtime_contracts.usda")
        wait("ui_finding_count()", "4", "the four file and binding diagnostics")
        tick = rhai("clock_snapshot().sim_tick")
        # Let the dropped binding see several new values before the verdict.
        time.sleep(2)
        verdict(f"broken({tick})", "RUNTIME UI DIAGNOSTICS BROKEN", 9)

        rhai(f"bind_policy(\"runtime.ui.surface\", \"project\", `{INVALID_POLICY}`)")
        wait('ui_finding("runtime-ui-policy-failed", "camera-status") != ()', "true",
             "the policy diagnostic")
        verdict("policy_failed()", "RUNTIME UI DIAGNOSTICS POLICY", 2)

        ui = twin / "ui"
        shutil.copyfile(ui / "ok.html", ui / "broken.html")
        shutil.copyfile(ui / "ok.css", ui / "broken.css")
        manifest = (ui / "runtime_surfaces.json").read_text()
        manifest = manifest.replace('"never": "unreachable"', '"1": "one"')
        manifest = manifest.replace('"diag-nothing-publishes"', '"application-cadence"', 1)
        (ui / "runtime_surfaces.json").write_text(manifest)
        rhai('unbind_policy("runtime.ui.surface")')
        wait("ui_finding_count()", "0", "every diagnostic to clear")
        verdict("repaired()", "RUNTIME UI DIAGNOSTICS REPAIRED", 2)

        command("Exit", force=True)
        session.process.wait(timeout=20)
    assert_render_log_clean(args.log)
    print("PASS — 13 authored checks; Exit and port release verified")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
