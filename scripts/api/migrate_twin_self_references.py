#!/usr/bin/env python3
"""Rewrite a Twin's references to itself so they never name the Twin.

A Twin's files address their own Twin by a path relative to the referencing
file (target in the same folder or below) or by the Twin-root form
`twin:/path` (anything else). Neither names the Twin nor its internal mount
authority. This tool replaces the older `twin://<twin-name>/path` spelling in
the Twin's tracked USD layers.

Each layer is changed through the running engine's document API: OpenFile,
one `ReplaceSource` with the rewritten text (the USD owner validates the
replacement's dependencies and composed stage before committing), SaveDocument
and CloseDocument. The saved file must then equal the rewritten text exactly;
the tool stops at the first layer that does not.

Usage:
    python3 scripts/api/migrate_twin_self_references.py --twin /abs/twins/name \
        --port 4396 [--name twin-name] [--dry-run] [--only path ...]

`--name` defaults to the Twin directory name. A luncosim instance with the
Twin mounted must be listening on `--port` (open any scene of the Twin).
Non-USD files are reported, not changed.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path


def call(port: int, command: str, **params):
    body = json.dumps({"type": "ExecuteCommand", "command": command, "params": params})
    result = subprocess.run(
        ["curl", "-sS", "--max-time", "180", "-X", "POST", f"http://127.0.0.1:{port}/api/commands",
         "-H", "Content-Type: application/json", "--data-binary", "@-"],
        input=body, capture_output=True, text=True)
    response = json.loads(result.stdout)
    if response.get("error"):
        raise RuntimeError(f"{command}: {response}")
    return response.get("data", response)


def rewrite(text: str, referencing: Path, twin: Path, name: str) -> tuple[str, int]:
    """Return the text with every `twin://<name>/path` rewritten, and the count."""
    pattern = re.compile(r"twin://" + re.escape(name) + r"/([^@\"'\s>]*)")
    folder = referencing.parent.relative_to(twin)
    count = 0

    def replace(match: re.Match) -> str:
        nonlocal count
        target = Path(match.group(1))
        count += 1
        try:
            inside = target.relative_to(folder) if str(folder) != "." else target
            return "./" + inside.as_posix()
        except ValueError:
            return "twin:/" + target.as_posix()

    return pattern.sub(replace, text), count


def document_id(port: int, path: str) -> int:
    for _ in range(240):
        for document in call(port, "ListOpenDocuments")["open_documents"]:
            if document["origin"].get("path") == path:
                return document["doc_id"]
        time.sleep(0.25)
    raise RuntimeError(f"document did not open: {path}")


def apply(port: int, path: Path, text: str) -> None:
    call(port, "OpenFile", path=str(path))
    doc = document_id(port, str(path))
    try:
        for attempt in range(40):
            try:
                call(port, "ApplyUsdOps", doc_id=doc, label="Address this Twin without its name",
                     ops=[{"ReplaceSource": {"edit_target": "@root@", "text": text}}])
                break
            except RuntimeError as error:
                if "lease" not in str(error) or attempt == 39:
                    raise
                time.sleep(1.5)
        call(port, "SaveDocument", doc_id=doc)
        for _ in range(120):
            if path.read_text(encoding="utf-8") == text:
                return
            time.sleep(0.25)
        raise RuntimeError(f"saved layer differs from the rewritten text: {path}")
    finally:
        try:
            call(port, "CloseDocument", doc_id=doc)
        except RuntimeError:
            pass


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--twin", type=Path, required=True)
    parser.add_argument("--port", type=int, default=4396)
    parser.add_argument("--name")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--only", action="append", default=[], help="Twin-relative layer")
    args = parser.parse_args()
    twin = args.twin.resolve()
    name = args.name or twin.name
    tracked = subprocess.run(["git", "ls-files"], cwd=twin, capture_output=True, text=True,
                             check=True).stdout.split()
    marker = f"twin://{name}/"
    changed = 0
    for relative in tracked:
        if args.only and relative not in args.only:
            continue
        path = twin / relative
        if not path.is_file():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        if marker not in text:
            continue
        if not relative.endswith(".usda"):
            print(f"report (not changed): {relative}")
            continue
        updated, count = rewrite(text, path, twin, name)
        print(f"{count:4d}  {relative}", flush=True)
        if not args.dry_run:
            apply(args.port, path, updated)
        changed += 1
    print(f"{changed} layer(s) {'would change' if args.dry_run else 'changed'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
