#!/usr/bin/env python3
"""Open the same Twin scenes in consecutive windowed sessions that keep the Twin's saved session.

Python, not Rhai: only separate processes observe what a run does with the session file of the run before it.

Three sessions in a row open the Twin and switch between its scenes. Each one
requires that every scene opens and that one document is open per file, in
`ListOpenDocuments` and in the saved session. A fourth session leaves an unsaved
edit in the saved session. The fifth must list that document as unsaved and
refuse Exit until the document is saved.

The Twin is created with `CreateTwin` over a temporary byte copy of two scenes
of `assets/scenes/tests/write_usd_layer`, beside a temporary configuration
folder, so no Twin or setting of the developer is read or written.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import time
import uuid

from runtime import EXIT_TIMEOUT_S, POLL_INTERVAL_S, ROOT, ProductionSession
from test_scene_loading_settings import execute, prim_present, twin_id, wait_for


FIXTURE = ROOT / "assets/scenes/tests/write_usd_layer"
# Each Twin-relative scene with a prim that only this scene mounts.
SCENES = (("part.usda", "/Part/Ball"), ("user.usda", "/World/Part"))
DEFAULT_SCENE, DEFAULT_SCENE_PRIM = SCENES[1]
UNSAVED_PRIM = "UnsavedEdit"
EXIT_REFUSAL = "[AppClose] unapplied editor changes: Save or explicitly close unsaved document"
# How long a refused Exit must leave the application running.
EXIT_REFUSAL_HOLD_S = 5.0


def usd_documents(session):
    return [row for row in execute(session, "ListOpenDocuments")["open_documents"]
            if row["kind"] == "usd" and row["origin"].get("kind") == "file"]


def documents_of(session, path):
    file = os.path.realpath(path)
    return [row for row in usd_documents(session) if os.path.realpath(row["origin"]["path"]) == file]


def read_state(state_path):
    """The saved session, or None while it is absent or being replaced."""
    try:
        return json.loads(state_path.read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        return None


def saved_usd_documents(state):
    return [document for document in state["documents"]
            if document["kind"] == "usd" and "File" in document["origin"]]


def saved_documents_of(state, path):
    file = os.path.realpath(path)
    return [document for document in saved_usd_documents(state)
            if os.path.realpath(document["origin"]["File"]["path"]) == file]


def require_one_document_per_file(paths, where):
    files = {}
    for path in paths:
        files.setdefault(os.path.realpath(path), []).append(path)
    doubled = {file: spellings for file, spellings in files.items() if len(spellings) > 1}
    if doubled:
        raise RuntimeError(f"{where} holds more than one document for a file: {doubled}")


def require_single_documents(session, state_path, where):
    require_one_document_per_file(
        [row["origin"]["path"] for row in usd_documents(session)], f"ListOpenDocuments {where}")
    state = read_state(state_path)
    if state is None:
        raise RuntimeError(f"no saved session {where}: {state_path}")
    require_one_document_per_file(
        [document["origin"]["File"]["path"] for document in saved_usd_documents(state)],
        f"the saved session {where}")


def wait_scene(session, prim, detail):
    def mounted():
        readiness = execute(session, "GetReadiness")
        if readiness.get("faulted"):
            raise RuntimeError(f"{detail} did not open: {readiness}; log={session.log_path}")
        return (readiness.get("ready") and not readiness.get("world_hold")
                and prim_present(session, prim))

    wait_for(session, mounted, detail)


def open_twin(session, twin_root, *, create):
    if create:
        execute(session, "CreateTwin", path=str(twin_root), name="Session scene reopen",
                default_scene=DEFAULT_SCENE)
    else:
        execute(session, "OpenTwin", path=str(twin_root))
    twin = wait_for(session, lambda: twin_id(session), "active Twin")
    wait_scene(session, DEFAULT_SCENE_PRIM, f"default scene {DEFAULT_SCENE}")
    return twin


def open_scene(session, twin, twin_root, state_path, relative, prim, where):
    scene = twin_root / relative
    execute(session, "OpenTwinScene", twin_id=twin, relative_path=relative)
    wait_scene(session, prim, f"scene {relative} {where}")
    wait_for(session, lambda: documents_of(session, scene), f"open document of {relative} {where}")
    wait_for(session,
             lambda: (state := read_state(state_path)) is not None and saved_documents_of(state, scene),
             f"saved document of {relative} {where}")
    require_single_documents(session, state_path, f"after opening {relative} {where}")


def leave_unsaved_edit(session, scene, state_path):
    """Edit the open scene and end the session without saving it."""
    document = wait_for(session, lambda: documents_of(session, scene), "open scene document")[0]["doc_id"]
    execute(session, "ApplyUsdOp", doc_id=document, op={"AddPrim": {
        "edit_target": "@root@", "parent_path": "/World", "name": UNSAVED_PRIM,
        "type_name": "Xform", "reference": None, "reference_prim_path": None,
    }})
    wait_for(session, lambda: all(row["dirty"] for row in documents_of(session, scene)),
             "unsaved scene document")

    def saved_unsaved():
        state = read_state(state_path)
        saved = saved_documents_of(state, scene) if state is not None else []
        return len(saved) == 1 and saved[0]["dirty"] and UNSAVED_PRIM in saved[0]["source"]

    wait_for(session, saved_unsaved, "saved session holding the unsaved edit")
    # A forced Exit skips the save prompt and keeps the edit in the saved session.
    execute(session, "Exit", force=True)
    session.process.wait(timeout=EXIT_TIMEOUT_S)


def require_exit_refused_until_saved(session, scene, state_path):
    def restored_unsaved():
        documents = documents_of(session, scene)
        return documents if documents and all(row["dirty"] for row in documents) else None

    documents = wait_for(session, restored_unsaved, "restored scene document listed as unsaved")
    if len(documents) != 1:
        raise RuntimeError(f"the restored scene has more than one document: {documents}")
    require_single_documents(session, state_path, "after restoring the unsaved edit")

    offset = session.log_path.stat().st_size
    execute(session, "Exit")
    deadline = time.monotonic() + EXIT_REFUSAL_HOLD_S
    while time.monotonic() < deadline:
        if session.process.poll() is not None:
            raise RuntimeError(
                f"Exit closed the application over an unsaved restored document; log={session.log_path}")
        time.sleep(POLL_INTERVAL_S)
    with session.log_path.open("rb") as log:
        log.seek(offset)
        output = log.read().decode("utf-8", errors="replace")
    if EXIT_REFUSAL not in output:
        raise RuntimeError(f"Exit was held without naming the unsaved document; log={session.log_path}")

    execute(session, "SaveDocument", doc_id=documents[0]["doc_id"])
    wait_for(session,
             lambda: (rows := documents_of(session, scene)) and not any(row["dirty"] for row in rows),
             "saved scene document")
    if UNSAVED_PRIM not in scene.read_text():
        raise RuntimeError(f"saving the restored document did not write its edit: {scene}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()

    evidence = ROOT / "target" / ("session-scene-reopen-" + uuid.uuid4().hex)
    twin_root = evidence / "twin"
    twin_root.mkdir(parents=True)
    config_root = evidence / "config"
    config_root.mkdir()
    for relative, _ in SCENES:
        shutil.copyfile(FIXTURE / relative, twin_root / relative)
    state_path = twin_root / ".lunco/workspace.json"
    default_scene = twin_root / DEFAULT_SCENE
    # A fresh Twin and a fresh config folder isolate the run. It must not set
    # LUNCOSIM_ISOLATED_RUN: an isolated run never loads or saves the Twin's
    # .lunco/workspace.json, which is the persistence under test.
    os.environ["LUNCOSIM_CONFIG"] = str(config_root)
    os.environ.pop("LUNCOSIM_ISOLATED_RUN", None)
    os.environ.pop("LUNCOSIM_EPHEMERAL_SETTINGS", None)
    print(f"Evidence: {evidence}", flush=True)

    for number in (1, 2, 3):
        where = f"in session {number}"
        with ProductionSession(args.port, windowed=True,
                               log_path=evidence / f"session-{number}.log") as session:
            print(f"Session {number}: PID {session.process.pid}, API port {args.port}", flush=True)
            twin = open_twin(session, twin_root, create=number == 1)
            for relative, prim in SCENES:
                open_scene(session, twin, twin_root, state_path, relative, prim, where)
        state = read_state(state_path)
        if state is None:
            raise RuntimeError(f"session {number} left no saved session: {state_path}")
        require_one_document_per_file(
            [document["origin"]["File"]["path"] for document in saved_usd_documents(state)],
            f"the saved session after session {number}")
        print(f"PASS: session {number} opened {len(SCENES)} scenes with one document per file", flush=True)

    with ProductionSession(args.port, windowed=True, log_path=evidence / "session-4-edit.log") as session:
        open_twin(session, twin_root, create=False)
        leave_unsaved_edit(session, default_scene, state_path)
    print("PASS: the saved session holds an unsaved scene document", flush=True)

    with ProductionSession(args.port, windowed=True, log_path=evidence / "session-5-restore.log") as session:
        open_twin(session, twin_root, create=False)
        require_exit_refused_until_saved(session, default_scene, state_path)
    print("PASS: the restored unsaved document is listed as unsaved and holds Exit until saved", flush=True)
    print(f"State: {state_path}", flush=True)


if __name__ == "__main__":
    main()
