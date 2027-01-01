#!/usr/bin/env python3
"""A client that records offline joins a host and delivers its pictures.

A headless host opens a Twin with one lit wall. A windowless client connects
with `--record-offline` from its first frame, so the recorder asks for the
simulation clock while the connection is still being made. Python drives them
because an authored Rhai test runs inside one process and cannot observe two.

The gate checks that

- with 200 ms of added delay the client is let in, records the scene of the
  host and ends by itself with every picture, and the wall is lit in them;
- with nobody listening the client takes no picture, says in the log and in its
  status that it waits for the host's scene, and does not repeat it every frame
  (the negative fixture).

It renders, so it needs a graphics card. Build first:
`cargo build -p lunco-luncosim-server` and
`cargo build -p lunco-luncosim --bin luncosim --features networking`.
"""
from __future__ import annotations

import argparse
import shutil
import socket
import time

from PIL import Image

import runtime
from runtime import ROOT, ProductionSession, assert_render_log_clean, port_is_open, wait_for_ready
from test_network_session import execute, peer_env, require_free, wait_until

WORK = ROOT / "target" / "network-recording-client-test"
SERVER = ROOT / "target" / "debug" / "luncosim-server"
WINDOW = ROOT / "target" / "debug" / "luncosim"
SCENE = ROOT / "assets" / "scenes" / "tests" / "capture_not_blank.usda"
MANIFEST = """name = "Network gate: recording client"
version = "0.1.0"
uuid = "e2c9a0b7-4d53-4c1a-b0f8-7a6e1d2f3c33"

[usd]
default_scene = "capture_not_blank.usda"
"""
LATENCY_MS = 200
PICTURES = 3
SIZE = (320, 180)
# Share of full white in the middle of a picture that shows the lit wall.
LIT = 0.3
JOIN_AND_RECORD_S = 240.0
WAIT = "the host's scene has not arrived"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=4651, help="host API port; the next four ports are used too")
    first = parser.parse_args().port
    host_api, client_api, session_port, asset_port, silent_port = (first + offset for offset in range(5))
    for port, kind in ((session_port, socket.SOCK_DGRAM), (asset_port, socket.SOCK_STREAM),
                       (silent_port, socket.SOCK_DGRAM)):
        require_free(port, kind)
    shutil.rmtree(WORK, ignore_errors=True)
    twin = WORK / "twin"
    twin.mkdir(parents=True)
    shutil.copy(SCENE, twin)
    (twin / "twin.toml").write_text(MANIFEST, encoding="utf-8")

    def recorder(name: str, port: int, **env: str) -> ProductionSession:
        runtime.BINARY = WINDOW
        cache = WORK / f"{name}-cache"
        cache.mkdir()
        return ProductionSession(
            client_api, windowed=True, require_readiness=False, log_path=WORK / f"{name}.log",
            extra_args=["--offscreen", "--no-load-default-scene", "--connect", f"127.0.0.1:{port}",
                        "--record-size", f"{SIZE[0]}x{SIZE[1]}", "--record-offline", str(WORK / name),
                        "--record-frames", str(PICTURES)],
            # A take that is stopped before its pictures ends with an error code.
            expected_exit_code=None if name == "silent" else 0,
            env=peer_env(f"recording-{name}", LUNCOSIM_CACHE=str(cache), **env),
        )

    print("negative: a recording client of a server that does not answer")
    with recorder("silent", silent_port) as peer:
        wait_until("the client's API", lambda: port_is_open(client_api), 60)
        log = WORK / "silent.log"
        wait_until("the log to say what the take waits for",
                   lambda: WAIT in log.read_text(encoding="utf-8", errors="replace"), 30)
        status = execute(peer, "GetOfflineRecordingStatus")
        if not status["pending"] or status["frame_index"] or WAIT not in (status["startup_blocker"] or ""):
            raise RuntimeError(f"the take does not wait for the host's scene: {status}")
        time.sleep(3)
        lines = log.read_text(encoding="utf-8", errors="replace").count("no picture yet")
        if lines != 1:
            raise RuntimeError(f"the wait is in the log {lines} times within seconds")
    if list((WORK / "silent").glob("*.png")):
        raise RuntimeError("a client without a host's scene took a picture")
    print("  it takes no picture and says why, once")

    runtime.BINARY = SERVER
    with ProductionSession(
        host_api, extra_args=["--twin", str(twin), "--host", str(session_port)], log_path=WORK / "host.log",
        env=peer_env("recording-host", LUNCO_ASSET_PORT=str(asset_port)), require_readiness=False,
    ):
        wait_for_ready(host_api, allow_failed_programs=True)
        with recorder("take", session_port, LUNCO_SIM_LATENCY_MS=str(LATENCY_MS)) as peer:
            # The client ends by itself after its last picture.
            wait_until("the client to record and exit", lambda: peer.process.poll() is not None, JOIN_AND_RECORD_S, 0.5)
    pictures = sorted((WORK / "take").glob("frame_*.png"))
    if len(pictures) != PICTURES:
        raise RuntimeError(f"expected {PICTURES} pictures, found {pictures}")
    for picture in pictures:
        with Image.open(picture) as image:
            level = image.convert("L").getpixel((SIZE[0] // 2, SIZE[1] // 2)) / 255
        if level < LIT:
            raise RuntimeError(f"{picture} does not show the host's scene: {level:.2f} in the middle")
    assert_render_log_clean(WORK / "take.log")
    print(f"  with {LATENCY_MS} ms of delay the client joined and delivered {len(pictures)} pictures")
    print("PASS: a client records offline what its host shows")


if __name__ == "__main__":
    main()
