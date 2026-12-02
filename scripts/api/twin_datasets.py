#!/usr/bin/env python3
"""List, download and prepare a Twin's declared datasets with a headless engine.

The engine does the work: this tool starts `luncosim --no-ui --datasets` on the
Twin's default scene (or `--scene`), lists datasets with the `ListDatasets`
query, requests each selected one with `RequestDataset` (download, verify and
prepare, exactly as the GUI's Data & libraries panel does), and reports
progress until every request has finished.

Usage:
    python3 scripts/api/twin_datasets.py --twin /abs/twins/name            # list
    python3 scripts/api/twin_datasets.py --twin /abs/twins/name --missing  # fetch all missing
    python3 scripts/api/twin_datasets.py --twin /abs/twins/name --id twin/Name/key [--id ...]

The production binary is `$LUNCOSIM_BIN` or `target/debug/luncosim`. Exit status
is 0 when every requested dataset is installed, 1 otherwise.
"""

from __future__ import annotations

import argparse
import sys
import time
import tomllib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from runtime import ProductionSession, request_json  # noqa: E402

FINISHED = ("installed", "failed", "error", "cancelled")


def call(port: int, name: str, **params):
    response = request_json(port, {"type": "ExecuteCommand", "command": name, "params": params})
    if response.get("error"):
        raise RuntimeError(f"{name}: {response}")
    return response.get("data", response)


def state_kind(entry: dict) -> str:
    state = entry.get("state")
    return state.get("kind", "") if isinstance(state, dict) else str(state)


def default_scene(twin: Path) -> Path:
    manifest = tomllib.loads((twin / "twin.toml").read_text(encoding="utf-8"))
    scene = manifest.get("usd", {}).get("default_scene")
    if not scene:
        raise SystemExit("the Twin declares no [usd].default_scene; pass --scene")
    return twin / scene


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--twin", type=Path, required=True)
    parser.add_argument("--scene", type=Path, help="scene that mounts the Twin (default: its default scene)")
    parser.add_argument("--missing", action="store_true", help="request every missing dataset of this Twin")
    parser.add_argument("--id", action="append", default=[], help="dataset id to request; repeat for several")
    parser.add_argument("--timeout", type=float, default=4 * 3600, help="seconds to wait for requests")
    parser.add_argument("--port", type=int, default=5499)
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()

    twin = args.twin.resolve()
    scene = (args.scene or default_scene(twin)).resolve()
    log = args.log or Path(".cache/twin-datasets") / f"{twin.name}.log"
    with ProductionSession(args.port, extra_args=["--datasets", "--scene", str(scene)],
                           log_path=log.resolve(), require_readiness=False) as session:
        deadline = time.monotonic() + 120
        while True:
            try:
                rows = call(args.port, "ListDatasets")["datasets"]
            except RuntimeError:
                rows = []
            twin_rows = [row for row in rows if row["scope"].startswith("twin:")]
            if twin_rows or time.monotonic() > deadline:
                break
            time.sleep(1)
        for row in rows:
            print(f"{state_kind(row):>12}  {row['id']}  {row['name']}", flush=True)

        wanted = list(args.id)
        if args.missing:
            wanted += [row["id"] for row in twin_rows
                       if state_kind(row) != "installed" and row["id"] not in wanted]
        if not wanted:
            session.close()
            return 0
        for dataset in wanted:
            call(args.port, "RequestDataset", id=dataset)
            print(f"requested {dataset}", flush=True)

        deadline = time.monotonic() + args.timeout
        last = {}
        while True:
            current = {row["id"]: row for row in call(args.port, "ListDatasets")["datasets"]}
            states = {dataset: state_kind(current[dataset]) for dataset in wanted}
            for dataset, kind in states.items():
                if last.get(dataset) != kind:
                    print(f"{time.strftime('%H:%M:%S')}  {kind:>12}  {dataset}", flush=True)
            last = states
            if all(kind in FINISHED for kind in states.values()) or time.monotonic() > deadline:
                break
            time.sleep(10)
        session.close()

    failed = [dataset for dataset, kind in last.items() if kind != "installed"]
    print(f"{len(wanted) - len(failed)} of {len(wanted)} installed"
          + (f"; not installed: {', '.join(failed)}" if failed else ""), flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
