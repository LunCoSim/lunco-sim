#!/usr/bin/env python3
"""A scene script that uses a library of its Twin runs on the host and on a client.

A host and a client run as two `luncosim-server` processes. Python drives them
because an authored Rhai test runs inside one process and cannot observe two.

The Twin of this run is a folder with one scene, a `@peer both` script and two
libraries in `tools/`, of which one imports the other. The gate checks that

- the script's first hook calls the library on both peers;
- the client has the libraries for the scene of the host alone: they are gone
  after it leaves, and back after it joins again;
- a library that the Twin does not have is named once on the client, with the
  script that imports it, among the diagnostics that the window shows
  (the negative fixture).

Build first: `cargo build -p lunco-luncosim-server`, and run with
`LUNCOSIM_BIN=target/debug/luncosim-server`.
"""
from __future__ import annotations

import argparse
import shutil
import socket
from pathlib import Path

from runtime import ROOT, ProductionSession, port_is_open
from test_network_session import execute, network, peer_env, require_free, require_healthy, wait_until

WORK = ROOT / "target" / "network-scene-libraries-test"
# Any scene that names a script beside itself serves; this gate brings the script.
SCENE = ROOT / "assets" / "scenes" / "tests" / "sysml_async_analysis" / "power_budget.usda"
SCRIPT = "verify_power_budget.rhai"
MANIFEST = """name = "Network gate: scene libraries"
version = "0.1.0"
uuid = "{uuid}"

[usd]
default_scene = "power_budget.usda"
"""
PROGRAM = """// @peer both
import "{library}" as crew;

fn on_start(me, ctx) {{
    print("the library answers " + crew::answer(20));
}}
"""
CREW = """import "gate_numbers" as numbers;

fn answer(x) { numbers::double(x) + 2 }
"""
NUMBERS = "fn double(x) { x * 2 }\n"
ANSWER = "the library answers 42"
MISSING_CODE = "script-library-missing"


def make_twin(name: str, uuid: str, library: str) -> Path:
    twin = WORK / name
    (twin / "tools").mkdir(parents=True)
    shutil.copy(SCENE, twin)
    (twin / "twin.toml").write_text(MANIFEST.format(uuid=uuid), encoding="utf-8")
    (twin / SCRIPT).write_text(PROGRAM.format(library=library), encoding="utf-8")
    (twin / "tools" / "gate_crew.rhai").write_text(CREW, encoding="utf-8")
    (twin / "tools" / "gate_numbers.rhai").write_text(NUMBERS, encoding="utf-8")
    return twin


def log_of(session: ProductionSession) -> str:
    return session.log_path.read_text(encoding="utf-8", errors="replace")


def libraries(session: ProductionSession) -> dict[str, str]:
    """The gate's libraries of this peer, with the scope each one comes from."""
    found = execute(session, "ListToolLibraries")["libraries"]
    return {one["name"]: one["scope"] for one in found if one["name"].startswith("gate_")}


def missing(session: ProductionSession) -> list[dict]:
    findings = execute(session, "GetDiagnostics", scope="runtime")["diagnostics"]
    return [one for one in findings if one["code"] == MISSING_CODE]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=4641, help="host API port; the next three ports are used too")
    host_api, client_api, session_port, asset_port = (parser.parse_args().port + offset for offset in range(4))
    require_free(session_port, socket.SOCK_DGRAM)
    require_free(asset_port, socket.SOCK_STREAM)
    shutil.rmtree(WORK, ignore_errors=True)
    address = f"127.0.0.1:{session_port}"

    def host(twin: Path) -> ProductionSession:
        return ProductionSession(
            host_api, extra_args=["--twin", str(twin), "--host", str(session_port)],
            log_path=WORK / f"{twin.name}-host.log", require_readiness=False,
            env=peer_env("libraries-host", LUNCO_ASSET_PORT=str(asset_port)),
        )

    def client(twin: Path) -> ProductionSession:
        # An empty cache of its own: every file has to come from the host.
        cache = WORK / f"{twin.name}-cache"
        cache.mkdir()
        return ProductionSession(
            client_api, extra_args=["--no-load-default-scene", "--connect", address],
            log_path=WORK / f"{twin.name}-client.log", require_readiness=False,
            env=peer_env("libraries-client", LUNCOSIM_CACHE=str(cache)),
        )

    def joined(peer: ProductionSession) -> None:
        wait_until("the client's API", lambda: port_is_open(client_api), 60)
        wait_until("the client to admit the scene", lambda: network(peer)["scene_admitted"], 60)

    twin = make_twin("uses-library", "6f0b7a52-27c5-4b7e-9a3d-5d1f3c0e8b11", "gate_crew")
    with host(twin) as server:
        wait_until("the script to run on the host", lambda: ANSWER in log_of(server), 60)
        with client(twin) as peer:
            joined(peer)
            wait_until("the script to run on the client", lambda: ANSWER in log_of(peer), 60)
            require_healthy(peer, "client")
            here = libraries(peer)
            if set(here) != {"gate_crew", "gate_numbers"} or not all(one.startswith("scene:") for one in here.values()):
                raise RuntimeError(f"the client's libraries do not belong to the scene: {here}")
            if missing(server) or missing(peer):
                raise RuntimeError(f"a library that is there is reported as missing: {missing(server)} {missing(peer)}")
            print("  the script calls the Twin's library on the host and on the client")

            execute(peer, "LeaveServer")
            wait_until("the libraries to leave with the scene", lambda: not libraries(peer), 20)
            execute(peer, "JoinServer", address=address)
            joined(peer)
            wait_until("the script to run again", lambda: log_of(peer).count(ANSWER) >= 2, 60)
            print("  the libraries leave with the scene and come back with it")

    twin = make_twin("lacks-library", "b1f6c1d4-90a8-4a5e-8f6b-0c2a7e9d4f22", "gate_absent")
    with host(twin) as server:
        wait_until("the host's API", lambda: port_is_open(host_api), 60)
        with client(twin) as peer:
            joined(peer)
            found = wait_until("the client to name the missing library", lambda: missing(peer), 60)
            if len(found) != 1 or "`gate_absent`" not in found[0]["message"] or SCRIPT not in found[0]["message"]:
                raise RuntimeError(f"expected one message with the script and the library: {found}")
            if ANSWER in log_of(peer):
                raise RuntimeError("the script ran without its library")
            print("  negative:", found[0]["message"])
    print("PASS: a scene script uses a library of its Twin on both peers")


if __name__ == "__main__":
    main()
