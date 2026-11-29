#!/usr/bin/env python3
"""Exercise the scoped telemetry channel limit in an owned production session.

The system value comes from the user settings, a project may override it in
`.lunco/settings.json`, and a Twin in its manifest `[settings]`. Rhai owns the
observable verdicts; this driver creates the scratch Twin and sequences the
public scope commands, including rejected values.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import time
import uuid

from runtime import BINARY, ROOT, ProductionSession

SOURCE = ROOT / "assets/scenarios/tests/telemetry_channel_limit.rhai"
KEY = "telemetry.max_channels"
SYSTEM_DEFAULT = 24576


def execute(session, command, **params):
    response = session.post({"type": "ExecuteCommand", "command": command, "params": params})
    if response.get("error"):
        raise RuntimeError(f"{command}: {response}")
    return response.get("data", {})


def rejection(session, command, **params):
    try:
        response = session.post({"type": "ExecuteCommand", "command": command, "params": params})
        return str(response.get("error") or "")
    except RuntimeError as error:
        return str(error)


def wait_for(session, predicate, detail, timeout=90):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        if session.process is None or session.process.poll() is not None:
            raise RuntimeError(f"owned process exited waiting for {detail}; log={session.log_path}")
        time.sleep(.15)
    raise RuntimeError(f"timed out waiting for {detail}; log={session.log_path}")


def verdict(session, function, *values):
    code = SOURCE.read_text() + "\n" + function + "(" + ",".join(json.dumps(value) for value in values) + ");"
    output = execute(session, "RunRhai", code=code).get("stdout", "")
    print(output.strip(), flush=True)
    if "TESTS_OK" not in output or "TESTS_FAIL" in output:
        raise RuntimeError(f"Rhai verdict failed: {output}")


def limit(session):
    return execute(session, "GetTelemetryChannelLimitSettings")


def wait_limit(session, expected, source):
    wait_for(session, lambda: (lambda s: s.get("runtime") == expected and s.get("source") == source
                               and s.get("runtime_source") == source and not s.get("project_pending"))(limit(session)),
             f"channel limit {expected} from {source}")


def active_twin(session):
    scope = execute(session, "ReadActiveWorkspace")
    return scope.get("scope_id") if scope.get("open") else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()
    area = ROOT / "target" / ("telemetry-channel-limit-" + uuid.uuid4().hex)
    root = area / "project"
    root.mkdir(parents=True)
    config = area / "config"
    config.mkdir()
    os.environ["LUNCOSIM_CONFIG"] = str(config)
    os.environ["LUNCOSIM_ISOLATED_RUN"] = "1"
    os.environ.pop("LUNCOSIM_EPHEMERAL_SETTINGS", None)
    print(f"Evidence: {area}", flush=True)

    with ProductionSession(args.port, log_path=area / "session.log") as session:
        process = Path("/proc") / str(session.process.pid)
        if process.exists() and ((process / "cwd").resolve() != ROOT or (process / "exe").resolve() != BINARY.resolve()):
            raise RuntimeError("owned session does not match this checkout")
        print(f"Owned PID={session.process.pid}, port={args.port}", flush=True)
        execute(session, "CreateTwin", path=str(root), name="Telemetry channel limit gate", default_scene="")
        current = wait_for(session, lambda: active_twin(session), "created Twin")

        # System scope: the doubled built-in default applies.
        wait_limit(session, SYSTEM_DEFAULT, "system")
        verdict(session, "verify_channel_limit", SYSTEM_DEFAULT, "system", SYSTEM_DEFAULT)

        # Project scope overrides the system value and is persisted locally.
        execute(session, "SetProjectTelemetryChannelLimit", twin=current, value=9000)
        wait_limit(session, 9000, "project")
        stored = json.loads((root / ".lunco/settings.json").read_text())
        if stored.get("telemetry", {}).get("max_channels") != 9000:
            raise RuntimeError(f"project channel limit was not persisted: {stored}")
        verdict(session, "verify_channel_limit", 9000, "project", SYSTEM_DEFAULT)

        # Twin scope overrides the project value.
        execute(session, "SetTwinSetting", key=KEY, value=7000)
        wait_limit(session, 7000, "twin")
        verdict(session, "verify_channel_limit", 7000, "twin", SYSTEM_DEFAULT)

        # Invalid values are rejected at their owners.
        for value in (True, 0, -5, "many"):
            rejected = rejection(session, "SetTwinSetting", key=KEY, value=value)
            if "must be a positive integer" not in rejected:
                raise RuntimeError(f"invalid Twin channel limit {value!r} was accepted: {rejected}")
        rejected = rejection(session, "SetProjectTelemetryChannelLimit", twin=current, value=0)
        if "must be a positive integer" not in rejected:
            raise RuntimeError(f"invalid project channel limit was accepted: {rejected}")
        verdict(session, "verify_rejected_values", 7000, "twin")

        # Removing an override restores inheritance one scope at a time.
        execute(session, "ResetTwinSetting", key=KEY)
        wait_limit(session, 9000, "project")
        verdict(session, "verify_channel_limit", 9000, "project", SYSTEM_DEFAULT)
        execute(session, "SetProjectTelemetryChannelLimit", twin=current, value=None)
        wait_limit(session, SYSTEM_DEFAULT, "system")
        verdict(session, "verify_channel_limit", SYSTEM_DEFAULT, "system", SYSTEM_DEFAULT)

        # A malformed project limit rejects the open and keeps the active Twin.
        bad = area / "invalid"
        (bad / ".lunco").mkdir(parents=True)
        (bad / "twin.toml").write_text('name = "invalid channel limit"\nversion = "0.1.0"\n')
        (bad / ".lunco/settings.json").write_text('{"telemetry":{"max_channels":0}}')
        execute(session, "OpenTwin", path=str(bad))
        wait_for(session, lambda: "must be a positive integer" in session.log_path.read_text(errors="replace"),
                 "invalid project channel limit diagnostic")
        verdict(session, "verify_retained_twin", current, SYSTEM_DEFAULT, "system")
    print("TELEMETRY_CHANNEL_LIMIT_OK", flush=True)


if __name__ == "__main__":
    main()
