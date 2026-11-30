#!/usr/bin/env python3
"""Load every scene of a Twin in a fresh production session and explain the outcome.

Each scene is opened in its own `luncosim --api` process, so one scene's state
cannot leak into the next. A scene ends in exactly one of three outcomes:

- ``ready``: the readiness contract reports a ready, unheld world;
- ``faulted``: the runtime raised a terminal fault (its kind and detail are
  reported);
- ``timeout``: neither happened within ``--timeout`` seconds. This is a defect
  in failure detection, not a slow load: the report lists what preparation was
  still waiting on so the owning producer can be found.

For every scene the report records the load time against ``--budget`` and, when
the scene is not ready, the named preparation waits from ``/api/ready`` and the
runtime diagnostics from ``GetDiagnostics`` (``scope: runtime``).

Usage:
    python3 scripts/api/check_twin_scene_loads.py --twin /abs/twins/name \
        [--scene scenes/a.usda ...] [--budget 20] [--timeout 180] \
        [--windowed] [--output .cache/scene-loads/name.json]

Without ``--scene`` the scene list comes from the Twin's ``twin.toml``
``[usd].scenes`` globs. The production binary is ``$LUNCOSIM_BIN`` or
``target/debug/luncosim``; this script never builds it.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import tomllib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from runtime import ProductionSession, get_json, request_json  # noqa: E402


def twin_scenes(twin: Path) -> list[str]:
    manifest = tomllib.loads((twin / "twin.toml").read_text(encoding="utf-8"))
    patterns = manifest.get("usd", {}).get("scenes", [])
    scenes: list[str] = []
    for pattern in patterns:
        scenes.extend(sorted(str(p.relative_to(twin)) for p in twin.glob(pattern)))
    return list(dict.fromkeys(scenes))


def runtime_diagnostics(port: int) -> list[dict]:
    try:
        response = request_json(port, {"type": "ExecuteCommand", "command": "GetDiagnostics",
                                       "params": {"scope": "runtime"}})
    except RuntimeError as error:
        return [{"severity": "error", "source": "check_twin_scene_loads", "message": str(error)}]
    data = response.get("data") or {}
    return [{key: item.get(key) for key in ("severity", "source", "code", "subject", "message")}
            for item in data.get("diagnostics", [])]


def load_scene(twin: Path, scene: str, port: int, timeout_s: float, windowed: bool,
               log_dir: Path) -> dict:
    log_path = log_dir / (scene.replace("/", "__") + ".log")
    started = time.monotonic()
    result: dict = {"scene": scene, "log": str(log_path)}
    with ProductionSession(port, extra_args=["--scene", str(twin / scene)], log_path=log_path,
                           windowed=windowed, require_readiness=False) as session:
        last: dict = {}
        while time.monotonic() - started < timeout_s:
            try:
                last = get_json(port, "/api/ready").get("data") or {}
            except RuntimeError:
                time.sleep(0.25)
                continue
            if last.get("faulted") or (last.get("ready") and not last.get("world_hold")):
                break
            time.sleep(0.25)
        elapsed = time.monotonic() - started
        if last.get("faulted"):
            outcome = "faulted"
        elif last.get("ready") and not last.get("world_hold"):
            outcome = "ready"
        else:
            outcome = "timeout"
        result.update({"outcome": outcome, "seconds": round(elapsed, 2),
                       "fault": last.get("fault")})
        if outcome != "ready":
            result["preparation"] = last.get("preparation", [])
            result["pending"] = [{"kind": p.get("kind"), "label": p.get("label")}
                                 for p in last.get("pending", [])]
            result["diagnostics"] = runtime_diagnostics(port)
        session.close()
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--twin", type=Path, required=True)
    parser.add_argument("--scene", action="append", default=[],
                        help="Twin-relative scene; repeat for several (default: twin.toml scenes)")
    parser.add_argument("--budget", type=float, default=20.0, help="load-time budget in seconds")
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--port", type=int, default=5480)
    parser.add_argument("--windowed", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()

    twin = args.twin.resolve()
    scenes = args.scene or twin_scenes(twin)
    output = (args.output or Path(".cache/scene-loads") / f"{twin.name}.json").resolve()
    log_dir = output.with_suffix("")
    log_dir.mkdir(parents=True, exist_ok=True)

    results = []
    for scene in scenes:
        try:
            result = load_scene(twin, scene, args.port, args.timeout, args.windowed, log_dir)
        except Exception as error:  # report the session failure and continue
            result = {"scene": scene, "outcome": "session-error", "error": str(error)}
        result["within_budget"] = result.get("outcome") == "ready" and result["seconds"] <= args.budget
        results.append(result)
        line = f"{result['outcome']:>13}  {result.get('seconds', '-'):>7}s  {scene}"
        if result.get("fault"):
            fault = result["fault"]
            line += f"\n               fault {fault.get('kind')}: {str(fault.get('detail'))[:240]}"
        for wait in result.get("preparation", [])[:4]:
            line += f"\n               waiting: {wait[:240]}"
        print(line, flush=True)
        output.write_text(json.dumps({"twin": str(twin), "budget_s": args.budget,
                                      "results": results}, indent=1), encoding="utf-8")

    failed = [r for r in results if r["outcome"] != "ready"]
    slow = [r for r in results if r["outcome"] == "ready" and not r["within_budget"]]
    print(f"\n{len(results)} scene(s): {len(results) - len(failed)} ready, {len(failed)} not ready, "
          f"{len(slow)} over the {args.budget:g}s budget. Report: {output}")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
