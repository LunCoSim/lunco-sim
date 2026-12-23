"""Run independent, seeded LunCoSim scenarios. See docs/architecture/25-experiments.md."""

from __future__ import annotations

import csv
import json
import math
import multiprocessing
import os
import time
from collections.abc import Callable, Sequence
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from random import Random

from .runtime import ProductionSession, assert_render_log_clean

Row = dict[str, int | float | str | bool]


def _validate(row: Row) -> None:
    if not isinstance(row, dict):
        raise ValueError(f"expected a map, got {type(row).__name__}")
    for key, value in row.items():
        if not isinstance(key, str) or not key or type(value) not in (int, float, str, bool):
            raise ValueError(f"expected a named scalar for {key!r}")
        if type(value) is int and not -(2**63) <= value < 2**63:
            raise ValueError(f"{key} exceeds signed 64-bit range")
        if type(value) is float and not math.isfinite(value):
            raise ValueError(f"{key} must be finite")


def _run(session, scene, host, scenario, params, timeout_s):
    def command(name, **args):
        reply = session.post({"type": "ExecuteCommand", "command": name, "params": args})
        if reply.get("error"):
            raise RuntimeError(f"{name} failed: {reply['error']}")
        return reply["data"]

    documents = command("ListOpenDocuments")["open_documents"]
    if not any(d.get("origin", {}).get("path") == str(scene) for d in documents):
        raise RuntimeError(f"requested scene was not opened: {scene}")
    target = int(command("RunRhai", code=f"find_path({json.dumps(host)})")["stdout"])
    if target < 0:
        raise ValueError(f"missing scenario host {host}")
    if command("ScriptInspect", target=target)["scripted"]:
        raise ValueError(f"host already has a scenario: {host}")

    command("RunScenarioAsset", target=target, source_asset=scenario, params=params)
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        ready = command("GetReadiness")
        if ready.get("faulted"):
            raise RuntimeError(f"simulation fault: {ready}")
        script = command("ScriptInspect", target=target)
        if script["scripted"]:
            status = script["status"]
            if status["state"] == "error" or script["paused"]:
                raise RuntimeError(f"scenario stopped: {status}")
            if script.get("started") and status["ok"] and ready["ready"]:
                state = script["state"]
                if "batch_result" in state:
                    result = state["batch_result"]
                    _validate(result)
                    if not result:
                        raise ValueError("empty batch_result")
                    return result
        time.sleep(0.05)
    raise TimeoutError(f"{scenario} did not publish batch_result in {timeout_s}s")


def _trial(port, index, params, scene, host, scenario, directory, timeout_s):
    folder = directory / str(index)
    log = folder / "runtime.log"
    env = dict(os.environ, LUNCOSIM_CONFIG=str(folder / "config"),
               LUNCOSIM_EPHEMERAL_SETTINGS="1", LUNCOSIM_ISOLATED_RUN="1")
    try:
        with ProductionSession(port, extra_args=("--scene", str(scene)),
                               log_path=log, env=env) as session:
            result = _run(session, scene, host, scenario, params, timeout_s)
        assert_render_log_clean(log)
    except Exception as error:
        raise RuntimeError(f"trial {index} on port {port} failed: {error} (log {log})") from error
    return {
        "trial": index, "seed": params["seed"],
        **{f"param.{k}": v for k, v in params.items() if k != "seed"},
        **{f"result.{k}": v for k, v in result.items()},
    }


def run_batch(scene: Path, scenario: str, host: str, *, seed: int, count: int,
              parameters: Callable[[int, Random], Row], ports: Sequence[int],
              directory: Path, timeout_s: float = 120) -> list[Row]:
    """Run a sweep or Monte Carlo ensemble, with one active process per port.

    parameters(index, rng) runs in the caller. The same trial seed initializes
    rng and reaches the scenario as ctx.seed. Each script publishes a flat
    this.batch_result once. timeout_s bounds the wait after scenario admission.
    """
    scene = Path(scene).resolve(strict=True)
    if not host.startswith("/"):
        raise ValueError("use an absolute USD host path")
    if not scene.is_file() or not scenario.startswith(("lunco://", "twin://")):
        raise ValueError("expected a scene file and a root-qualified scenario URI")
    if type(seed) is not int or type(count) is not int or count < 1:
        raise ValueError("expected an integer seed and a positive trial count")
    if not math.isfinite(timeout_s) or timeout_s <= 0:
        raise ValueError("timeout_s must be finite and positive")
    if (not ports or len(set(ports)) != len(ports)
            or any(type(p) is not int or not 1 <= p <= 65535 for p in ports)):
        raise ValueError("supply distinct API ports in 1..65535")

    seeds = Random(seed)
    trials = []
    for i in range(count):
        trial_seed = seeds.getrandbits(63)
        values = parameters(i, Random(trial_seed))
        _validate(values)
        if "seed" in values:
            raise ValueError("seed is reserved for the trial seed")
        trials.append((i, dict(values, seed=trial_seed)))

    directory = Path(directory).resolve()
    directory.mkdir(parents=True, exist_ok=False)
    args = scene, host, scenario, directory, timeout_s
    workers = min(count, len(ports))
    if workers == 1:
        return [_trial(ports[0], i, params, *args) for i, params in trials]

    # Reuse a port only after the previous session has exited. On failure,
    # drain the active group without admitting any later trials.
    rows = []
    with ProcessPoolExecutor(workers, mp_context=multiprocessing.get_context("spawn")) as pool:
        for start in range(0, count, workers):
            group = trials[start:start + workers]
            futures = [pool.submit(_trial, port, i, params, *args)
                       for port, (i, params) in zip(ports, group)]
            rows.extend(future.result() for future in futures)
    return rows


def write_results(rows: Sequence[Row], path: Path) -> None:
    """Save a rectangular table without stringifying numbers for Parquet."""
    path = Path(path)
    if not rows:
        raise ValueError("no trials to write")
    for row in rows:
        _validate(row)
        if row.keys() != rows[0].keys() or any(type(row[k]) is not type(rows[0][k]) for k in row):
            raise ValueError("all trials must have the same columns and scalar types")
    if path.suffix == ".csv":
        with path.open("x", encoding="utf-8", newline="") as stream:
            writer = csv.DictWriter(stream, fieldnames=list(rows[0]))
            writer.writeheader()
            writer.writerows(rows)
    elif path.suffix == ".parquet":
        import pyarrow as pa
        import pyarrow.parquet as pq

        table = pa.Table.from_pylist(list(rows))
        with path.open("xb") as stream:
            pq.write_table(table, stream)
    else:
        raise ValueError("expected .csv or .parquet")
