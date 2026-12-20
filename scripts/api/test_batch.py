"""Exercise the multi-process and serialization boundaries of the headless batch API."""

from __future__ import annotations

import argparse
import csv
from pathlib import Path

import pyarrow.parquet as pq

from .batch import run_batch, write_results
from .runtime import ROOT, port_is_open


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ports", type=int, nargs=2, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)

    def run(name, ports, *, seed=41, count=3, sample=None):
        return run_batch(
            ROOT / "assets/scenes/tests/simulation_core_contracts.usda",
            "lunco://scenarios/tests/batch_force.rhai", "/World/ForceBody",
            count=count, seed=seed, ports=ports, directory=args.output / name, timeout_s=10,
            parameters=sample or (lambda i, rng: {"steps": 12 + i, "force_n": rng.uniform(1, 4)}),
        )

    parallel = run("parallel", args.ports)
    serial = run("serial", args.ports[:1])
    assert parallel == serial
    assert [row["trial"] for row in parallel] == [0, 1, 2]
    assert len({row["seed"] for row in parallel}) == len(parallel)
    for row in parallel:
        assert row["seed"] == row["result.seed"]
    other = run("other", args.ports[:1], seed=42, count=1)[0]
    for key in ("seed", "param.force_n", "result.delta_v_mps"):
        assert other[key] != parallel[0][key], key

    csv_path = args.output / "results.csv"
    parquet_path = args.output / "results.parquet"
    write_results(parallel, csv_path)
    write_results(parallel, parquet_path)
    with csv_path.open(encoding="utf-8", newline="") as stream:
        assert list(csv.DictReader(stream)) == [
            {k: str(v) for k, v in row.items()} for row in parallel
        ]
    assert pq.read_table(parquet_path).to_pylist() == parallel

    # The first failing group must release both ports and never launch the next one.
    try:
        run("invalid", args.ports, count=4,
            sample=lambda i, rng: {"steps": 0 if i == 0 else 12, "force_n": 1.0})
    except RuntimeError as error:
        assert "steps must be positive" in str(error), error
    else:
        raise AssertionError("accepted zero steps")
    assert {p.name for p in (args.output / "invalid").iterdir()} == {"0", "1"}

    for name, ports, params, reason in [
        ("duplicate", args.ports[:1] * 2, {}, "distinct API ports"),
        ("nan", args.ports, {"force_n": float("nan")}, "must be finite"),
        ("override", args.ports, {"seed": 0}, "reserved"),
    ]:
        try:
            run(name, ports, count=1, sample=lambda i, rng: params)
        except ValueError as error:
            assert reason in str(error), error
        else:
            raise AssertionError(f"accepted {name}")
    try:
        write_results([parallel[0], {"trial": 1}], args.output / "ragged.parquet")
    except ValueError as error:
        assert "same columns" in str(error), error
    else:
        raise AssertionError("accepted missing columns")
    assert not (args.output / "ragged.parquet").exists()
    assert not any(port_is_open(p) for p in args.ports)
    print("PASS: serial/parallel replay, seed change, CSV/Parquet, rejections and shutdown")


if __name__ == "__main__":
    main()
