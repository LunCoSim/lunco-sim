#!/usr/bin/env python3
"""Run one authored editor scene through a ready, windowed production app."""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path

from runtime import POLL_INTERVAL_S, ProductionSession, ROOT, get_json, wait_for_ready


def tail(path: Path, lines: int = 20) -> str:
    try:
        return "\n".join(path.read_text(encoding="utf-8", errors="replace").splitlines()[-lines:])
    except OSError:
        return ""


def wait_for_scene(session: ProductionSession, scene: str, timeout: float) -> None:
    """Require the requested fixture root in the mounted live USD stage."""
    deadline = time.monotonic() + timeout
    scene_path = Path(scene)
    if not scene_path.is_absolute():
        scene_path = ROOT / "assets" / scene_path
    expected_path = scene_path.resolve()
    path = "<unresolved defaultPrim>"
    last_error = "no query result"
    while time.monotonic() < deadline:
        try:
            documents = session.post({
                "type": "ExecuteCommand",
                "command": "ListOpenDocuments",
                "params": {},
            })
            if documents.get("error"):
                last_error = str(documents["error"])
            else:
                open_documents = documents.get("data", {}).get("open_documents", [])
                fixture_doc_id = None
                for document in open_documents:
                    origin = document.get("origin", {})
                    if (
                        document.get("kind") != "usd"
                        or origin.get("kind") != "file"
                        or not Path(origin.get("path", "")).samefile(expected_path)
                    ):
                        continue
                    fixture_doc_id = int(document["doc_id"])
                    break
                if fixture_doc_id is None:
                    last_error = f"fixture document is not open: {expected_path}"
                else:
                    inspection = session.post({
                        "type": "ExecuteCommand",
                        "command": "InspectUsdDocument",
                        "params": {"doc_id": fixture_doc_id},
                    })
                    if inspection.get("error"):
                        raise RuntimeError(str(inspection["error"]))
                    metadata = inspection["data"]["metadata"]["defaultPrim"]["composed"]
                    root = metadata.get("value")
                    if not metadata.get("present") or not isinstance(root, str) or not root:
                        raise RuntimeError(f"fixture has no valid composed defaultPrim: {metadata!r}")
                    path = f"/{root}"
                    response = session.post({
                        "type": "ExecuteCommand",
                        "command": "QueryUsdPrim",
                        "params": {"doc_id": fixture_doc_id, "path": path},
                    })
                    if response.get("error"):
                        last_error = str(response["error"])
                    else:
                        data = response.get("data")
                        if (
                            isinstance(data, dict)
                            and data.get("path") == path
                            and int(data.get("doc_id", -1)) == fixture_doc_id
                        ):
                            return
                        last_error = f"unexpected live QueryUsdPrim result: {data!r}"
        except (KeyError, TypeError, ValueError, RuntimeError, OSError) as error:
            last_error = str(error)
        if session.process is None or session.process.poll() is not None:
            raise RuntimeError(f"production editor exited before mounting {path}: {last_error}")
        time.sleep(POLL_INTERVAL_S)
    raise RuntimeError(
        f"production host reported ready without mounting {expected_path} at {path}; "
        f"last query: {last_error}"
    )


def wait_for_scene_time_selection(
    session: ProductionSession, log_path: Path, timeout: float
) -> None:
    """Wait until the scene owner has committed its epoch."""
    deadline = time.monotonic() + timeout
    marker = "[time] scene epoch "
    while time.monotonic() < deadline:
        if marker in tail(log_path, lines=10000):
            return
        if session.process is None or session.process.poll() is not None:
            raise RuntimeError("production editor exited before scene time selection committed")
        time.sleep(POLL_INTERVAL_S)
    raise RuntimeError(
        f"scene time selection did not commit within {timeout:g}s; log={log_path}"
    )


def run(port: int, timeout: float, scene: str, log_path: Path, scenario: str | None = None,
        rate: float = 64.0) -> int:
    # A scene test neither reads nor writes the user's settings.
    os.environ["LUNCOSIM_EPHEMERAL_SETTINGS"] = "1"
    verdict = ""
    error = ""
    try:
        with ProductionSession(
            port,
            extra_args=("--no-throttle", "--scene", scene),
            log_path=log_path,
            windowed=True,
            require_readiness=False,
        ) as session:
            pid = session.process.pid
            print(f"OWNED pid={pid} port={port} cwd={ROOT}", flush=True)
            # A scene may test how a failed program is handled.
            wait_for_ready(port, timeout, allow_failed_programs=True, process=session.process)
            wait_for_scene(session, scene, min(timeout, 45.0))
            # Wait for the scene-time selection boundary before issuing this
            # test's transport command while asynchronous scene preparation is
            # still settling.
            wait_for_scene_time_selection(session, log_path, timeout)
            # Editor acceptance observers advance through on_tick, but a
            # freshly opened editor scene can retain a paused live transport.
            # Resume it in this isolated test process after scene time settles.
            transport = session.post({
                "type": "ExecuteCommand",
                "command": "SetTimeTransport",
                # Simulated-time waits finish as fast as the machine steps; a
                # test that measures real time sets its own rate.
                "params": {"playing": True, "rate": rate},
            })
            if transport.get("error") or transport.get("data", {}).get("accepted") is not True:
                raise RuntimeError(f"could not start the editor test simulation: {transport!r}")
            offset = 0
            if scenario:
                log_path.with_suffix(".schema.json").write_text(
                    json.dumps(get_json(port, "/api/commands/schema")), encoding="utf-8"
                )
                offset = log_path.stat().st_size
                library = session.post({"type": "ExecuteCommand", "command": "GetToolLibrary",
                                        "params": {"name": "runtime_ui"}})
                launch = {"source_asset": scenario}
                # A scene in a plain folder has no Twin; the scenario then
                # belongs to the scene.
                owner = library.get("data", {}).get("active_twin")
                if owner is not None:
                    launch["owner_twin_id"] = owner
                attached = session.post({"type": "ExecuteCommand", "command": "RunScenarioAsset",
                                         "params": launch})
                if attached.get("error"):
                    raise RuntimeError(f"could not attach authored scenario: {attached!r}")
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if session.process is None or session.process.poll() is not None:
                    break
                with log_path.open(encoding="utf-8", errors="replace") as log:
                    log.seek(offset)
                    output = log.read()
                if "[rhai] TESTS_FAIL" in output:
                    verdict = "FAIL"
                    break
                if "[rhai] TESTS_OK" in output:
                    verdict = "PASS"
                    break
                time.sleep(POLL_INTERVAL_S)
            if not verdict:
                if time.monotonic() >= deadline:
                    error = f"no authored verdict within {timeout:g}s"
                else:
                    error = "production editor exited before an authored verdict"
            if session.process.poll() is None:
                # This private fixture owns its edits. Discard them before the
                # normal editor Exit opens the interactive save dialog.
                documents = session.post({"type": "ExecuteCommand", "command": "ListOpenDocuments", "params": {}})
                for document in documents["data"]["open_documents"]:
                    if document["dirty"]:
                        closed = session.post({"type": "ExecuteCommand", "command": "CloseDocument",
                                               "params": {"doc_id": document["doc_id"]}})
                        if closed.get("error"):
                            raise RuntimeError(f"could not close fixture document: {closed}")
    except Exception as exc:
        error = str(exc)

    if error or verdict != "PASS":
        detail = error or "authored editor scene reported TESTS_FAIL"
        print(f"FAIL — {detail}; log={log_path}", file=sys.stderr)
        for line in tail(log_path).splitlines():
            print(f"    | {line}", file=sys.stderr)
        return 1
    print(f"PASS — ready windowed production app; API Exit and port release verified; log={log_path}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    parser.add_argument("--scene", required=True)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--scenario", help="root-qualified Rhai asset attached after the fixture settles")
    parser.add_argument("--rate", type=float, default=64.0, help="requested multiple of real time")
    args = parser.parse_args()
    if args.port < 1 or args.port > 65535:
        parser.error("--port must be a valid TCP port")
    if args.timeout <= 0:
        parser.error("--timeout must be positive")
    return run(args.port, args.timeout, args.scene, args.log, args.scenario, args.rate)


if __name__ == "__main__":
    raise SystemExit(main())
