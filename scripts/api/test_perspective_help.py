#!/usr/bin/env python3
"""Run the perspective-help behavior tree in an owned production GUI session."""
from __future__ import annotations
import argparse
import os
import time
from pathlib import Path
from runtime import BINARY, ROOT, ProductionSession, assert_render_log_clean, wait_for_authored_verdict


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()
    output = ROOT / "target/perspective-help"
    output.mkdir(parents=True, exist_ok=True)
    # Start from the bundled keybinding defaults, not this user's saved settings.
    os.environ.setdefault("LUNCOSIM_CONFIG", str(output / "config"))
    os.environ.setdefault("LUNCOSIM_EPHEMERAL_SETTINGS", "1")
    log = output / "runtime.log"
    with ProductionSession(args.port, windowed=True, log_path=log,
                           extra_args=("--no-throttle", "--scene", "scenes/fixtures/usd_query_api/site.usda")) as session:
        pid = session.process.pid
        if Path(f"/proc/{pid}/cwd").exists() and (
            Path(f"/proc/{pid}/cwd").resolve() != ROOT or Path(f"/proc/{pid}/exe").resolve() != BINARY.resolve()
        ):
            raise RuntimeError("Runtime process does not belong to this checkout")
        print(f"OWNED pid={pid} port={args.port} cwd={ROOT}", flush=True)
        offset = log.stat().st_size
        result = session.post({"type": "ExecuteCommand", "command": "RunScenarioAsset", "params": {
            "source_asset": "lunco://scenarios/tests/workbench_perspective_help.rhai", "reload_policy": "retain",
            "params": {"twin": str(ROOT / "assets/scenes/tests/workbench_perspectives")},
        }})
        if result.get("error"):
            raise RuntimeError(result)
        captured = False
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            text = log.read_text(errors="replace")[offset:]
            if "PERSPECTIVE_HELP_CAPTURE:popup\n" in text and not captured:
                time.sleep(0.2)
                session.capture_screenshot(output / "help-popup.png")
                captured = True
            if "Perspective help: PASS" in text or "TESTS_FAIL" in text:
                break
            if session.process.poll() is not None:
                raise RuntimeError("Owned process exited before its authored verdict")
            time.sleep(0.1)
        wait_for_authored_verdict(session, title="Perspective help", check_count=6, offset=offset, timeout_s=5)
        assert_render_log_clean(log)
    print("Owned process exited and API port released", flush=True)


if __name__ == "__main__":
    main()
