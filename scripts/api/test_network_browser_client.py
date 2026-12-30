#!/usr/bin/env python3
"""A page in a browser and a desktop client share one session.

A headless host opens the bundled Twin. A desktop client without a window joins
it, and Chrome opens the web build from a local web server. Python drives them
because an authored Rhai test runs inside one process and cannot observe three.

The gate checks that:

- the page joins the server its deployment names, with no link parameters;
- the page takes the Twin's files from the host and shows the host's scene;
- a user at the page drives a rover, and the host and the desktop client see it;
- a user at the desktop client drives another rover, and the page sees it;
- the page's thread is never held for long, and WebGL accepts every call;
- a page that loses its graphics comes back to the scene, and says so when it
  loses them again;
- closing the page gives its rover back.

Build first: `cargo build -p lunco-luncosim-server` and
`./scripts/build_web.sh build luncosim`.
"""
from __future__ import annotations

import argparse
import base64
import functools
import http.server
import json
import math
import os
import re
import shutil
import signal
import subprocess
import threading
import time
from pathlib import Path

import runtime
import test_network_session as gate
from runtime import ROOT, ProductionSession, wait_for_ready
from test_network_session import execute, network, position, rover_id, wait_until

WORK = ROOT / "target" / "network-browser-test"
SERVER = ROOT / "target" / "debug" / "luncosim-server"
DIST = ROOT / "dist" / "luncosim"
PAGE_ROVER = "Scout"
DESKTOP_ROVER = "Comet"
MOVED_M = 1.0
# Both peers draw a rover that another peer drives a little behind the host.
SAME_PLACE_M = 0.25
# Chrome calls a page unresponsive after some seconds. A busy computer runs this
# gate too, so the limit only refuses work that belongs in a worker.
LONGEST_TASK_MS = 10_000
LONG_TASKS = """window.longestTask = 0; new PerformanceObserver((list) => {
  for (const task of list.getEntries()) window.longestTask = Math.max(window.longestTask, task.duration);
}).observe({ entryTypes: ['longtask'] });"""


class Page(http.server.SimpleHTTPRequestHandler):
    """The web build, with this run's server in place of the deployment's."""

    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map,
                      ".wasm": "application/wasm", ".js": "text/javascript"}
    start: bytes = b"{}"

    def do_GET(self) -> None:
        if self.path.split("?")[0] != "/scenes.json":
            super().do_GET()
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(self.start)))
        self.end_headers()
        self.wfile.write(self.start)

    def end_headers(self) -> None:
        # What the deployment sends: the page shares its memory with its threads.
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()

    def log_message(self, *_args) -> None:
        pass


class Browser:
    """One Chrome page, driven over the DevTools pipe."""

    def __init__(self, url: str, profile: Path, log: Path) -> None:
        self.url, self.profile, self.log = url, profile, log
        self.port = "page"
        self.console: list[str] = []
        self._next = 0
        self._answers: dict[int, dict] = {}
        self._changed = threading.Condition(threading.RLock())

    def __enter__(self) -> "Browser":
        to_chrome, self._write = os.pipe()
        self._read, from_chrome = os.pipe()

        def descriptors() -> None:
            # Chrome reads commands on descriptor 3 and answers on 4.
            first, second = os.dup(to_chrome), os.dup(from_chrome)
            os.dup2(first, 3)
            os.dup2(second, 4)

        self._log = self.log.open("wb")
        self.process = subprocess.Popen(
            [shutil.which("google-chrome") or "chromium", "--headless=new", "--remote-debugging-pipe",
             f"--user-data-dir={self.profile}", "--no-first-run", "--no-default-browser-check",
             "--window-size=1280,720", "--enable-gpu", "--ignore-gpu-blocklist", "--use-angle=gl-egl",
             "about:blank"],
            stdin=subprocess.DEVNULL, stdout=self._log, stderr=subprocess.STDOUT,
            close_fds=False, preexec_fn=descriptors, start_new_session=True)
        os.close(to_chrome)
        os.close(from_chrome)
        threading.Thread(target=self._listen, daemon=True).start()
        target = self.call("Target.createTarget", url="about:blank")["targetId"]
        self.target = self.call("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]
        for domain in ("Runtime", "Log", "Page"):
            self.call(f"{domain}.enable")
        # The page's threads print to consoles of their own.
        self.call("Target.setAutoAttach", autoAttach=True, waitForDebuggerOnStart=False, flatten=True)
        # A panic's caller is deeper than the ten frames Chrome keeps.
        self.call("Page.addScriptToEvaluateOnNewDocument", source=f"Error.stackTraceLimit = 60; {LONG_TASKS}")
        self.call("Page.navigate", url=self.url)
        return self

    def __exit__(self, *_exc) -> None:
        try:
            self.call("Browser.close", timeout_s=10)
        except (RuntimeError, OSError):
            pass
        try:
            self.process.wait(15)
        except subprocess.TimeoutExpired:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait()
        self._log.close()
        self.log.with_name("console.log").write_text("\n".join(self.console), encoding="utf-8")

    def _listen(self) -> None:
        pending = b""
        while chunk := os.read(self._read, 1 << 20):
            *messages, pending = (pending + chunk).split(b"\0")
            for raw in messages:
                message = json.loads(raw)
                with self._changed:
                    if "id" in message:
                        self._answers[message["id"]] = message
                    elif message.get("method") == "Target.attachedToTarget" and hasattr(self, "target"):
                        self._send("Runtime.enable", message["params"]["sessionId"], {})
                    elif message.get("method") == "Runtime.consoleAPICalled":
                        self.console.append(" ".join(
                            str(arg.get("value", arg.get("description", ""))) for arg in message["params"]["args"]))
                    elif message.get("method") == "Runtime.exceptionThrown":
                        self.console.append("EXCEPTION " + json.dumps(message["params"]["exceptionDetails"])[:2000])
                    elif message.get("method") == "Log.entryAdded":
                        entry = message["params"]["entry"]
                        self.console.append(f"{entry['level']}: {entry['text']} {entry.get('url', '')}")
                    self._changed.notify_all()

    def _send(self, method: str, session: str | None, params: dict) -> int:
        """Send one command while holding `_changed`; its answer carries the number."""
        self._next += 1
        message = {"id": self._next, "method": method, "params": params}
        if session:
            message["sessionId"] = session
        os.write(self._write, json.dumps(message).encode() + b"\0")
        return self._next

    def call(self, method: str, timeout_s: float = 60, **params) -> dict:
        with self._changed:
            number = self._send(method, getattr(self, "target", None), params)
            if not self._changed.wait_for(lambda: number in self._answers, timeout_s):
                raise RuntimeError(f"Chrome did not answer {method} within {timeout_s:g}s")
            answer = self._answers.pop(number)
        if "error" in answer:
            raise RuntimeError(f"{method}: {answer['error']}")
        return answer["result"]

    def evaluate(self, code: str):
        result = self.call("Runtime.evaluate", expression=code, awaitPromise=True, returnByValue=True)
        if "exceptionDetails" in result:
            raise RuntimeError(f"the page failed: {json.dumps(result['exceptionDetails'])[:1000]}")
        return result["result"].get("value")

    def post(self, payload: dict) -> dict:
        """The page's own command bridge takes what the HTTP API takes."""
        return json.loads(self.evaluate(f"window.lunco_api({json.dumps(json.dumps(payload))})"))

    def key(self, name: str, down: bool) -> None:
        code = {"w": 87, "Backspace": 8}[name]
        self.call("Input.dispatchKeyEvent", type="keyDown" if down else "keyUp", key=name,
                  code="KeyW" if name == "w" else name, windowsVirtualKeyCode=code)

    def picture(self, path: Path) -> None:
        path.write_bytes(base64.b64decode(self.call("Page.captureScreenshot", format="png")["data"]))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=4661, help="first of five free ports")
    args = parser.parse_args()
    host_api, client_api, session_port, asset_port, page_port = range(args.port, args.port + 5)
    if not (DIST / "luncosim_bg.wasm").is_file():
        raise RuntimeError(f"no web build in {DIST}; run ./scripts/build_web.sh build luncosim")
    shutil.rmtree(WORK, ignore_errors=True)
    cache = WORK / "client-cache"
    cache.mkdir(parents=True)
    gate.WORK = WORK
    runtime.BINARY = SERVER

    host = ProductionSession(
        host_api, extra_args=["--twin", str(gate.TWIN), "--host", str(session_port)], log_path=WORK / "host.log",
        env=gate.peer_env("host", LUNCO_ASSET_PORT=str(asset_port)))
    desktop = ProductionSession(
        client_api, extra_args=["--no-load-default-scene", "--connect", f"127.0.0.1:{session_port}"], log_path=WORK / "desktop.log",
        env=gate.peer_env("desktop", LUNCOSIM_CACHE=str(cache)))
    with host:
        # A browser checks a certificate that no authority signed against the
        # digest in the page's address.
        digest = re.search(r"cert digest: ([0-9a-fA-F:]+)", (WORK / "host.log").read_text(errors="replace"))
        if digest is None:
            raise RuntimeError("the host logged no certificate digest")
        Page.start = json.dumps({"connect": f":{session_port}", "scenes": []}).encode()
        pages = http.server.ThreadingHTTPServer(
            ("127.0.0.1", page_port), functools.partial(Page, directory=str(DIST)))
        threading.Thread(target=pages.serve_forever, daemon=True).start()
        browser = Browser(f"http://127.0.0.1:{page_port}/#{digest[1]}", WORK / "chrome", WORK / "chrome.log")
        with desktop:
            with browser as page:
                try:
                    share_session(host, desktop, page)
                except Exception:
                    page.picture(WORK / "failed.png")
                    raise
            wait_until("the host to count the page as gone",
                       lambda: network(host)["peers"] == 1, 45)
            wait_until("the closed page's rover to be free", lambda: driver(host, rover_id(host, PAGE_ROVER)) is None, 10)
            print("  closing the page gives its rover back")
        pages.shutdown()
    print("PASS")


def driver(host: ProductionSession, entity: int) -> int | None:
    return {row["gid"]: row["session"] for row in network(host)["control"]}.get(entity)


def drive(name: str, host, driving, watching, rover: int, press, release) -> None:
    """One peer takes the rover and drives it; every other peer sees it there."""
    execute(driving, "AcquireControl", target=rover)
    session = network(driving)["local_session"]
    wait_until(f"the host to record the {name} as the driver", lambda: driver(host, rover) == session, 15)
    start = position(host, rover)
    press()
    try:
        wait_until(f"the rover of the {name} to move on the host",
                   lambda: math.dist(start, position(host, rover)) > MOVED_M, 40)
    finally:
        release()

    def apart() -> float:
        return max(math.dist(position(host, rover), position(peer, rover)) for peer in (driving, *watching))

    wait_until(f"every peer to see the rover of the {name} in one place", lambda: apart() < SAME_PLACE_M, 15)
    print(f"  the {name} drives a rover {math.dist(start, position(host, rover)):.1f} m; "
          f"the peers show it within {apart() * 1000:.0f} mm")


def share_session(host: ProductionSession, desktop: ProductionSession, page: Browser) -> None:
    wait_for_ready(desktop.port)
    wait_until("the desktop client's scene", lambda: network(desktop)["scene_admitted"], 120)
    wait_until("the page to show the scene",
               lambda: page.evaluate("!!document.querySelector('#lc-loading.hidden')"), 420, 1.0)
    wait_until("the page to admit the host's scene", lambda: network(page)["scene_admitted"], 240, 1.0)
    ready = {}

    def finished() -> bool:
        ready.update(execute(page, "GetReadiness"))
        if ready.get("faulted"):
            raise RuntimeError(f"the page's scene failed: {ready}")
        return ready["ready"] and not ready["world_hold"]

    try:
        wait_until("the page to finish the scene", finished, 300, 1.0)
    except RuntimeError as error:
        raise RuntimeError(f"{error}; the page reports {ready}") from None
    wait_until("the page to draw the scene",
               lambda: any("drew its first complete frame" in line for line in page.console), 120, 0.5)
    print("  the page joins the server of its deployment and shows its scene")
    page_rover, desktop_rover = rover_id(page, PAGE_ROVER), rover_id(desktop, DESKTOP_ROVER)
    if (page_rover, desktop_rover) != (rover_id(host, PAGE_ROVER), rover_id(host, DESKTOP_ROVER)):
        raise RuntimeError("the peers name the rovers differently")

    drive("page", host, page, (desktop,), page_rover,
          lambda: page.key("w", True), lambda: page.key("w", False))
    page.picture(WORK / "driving.png")

    def throttle(value: float) -> None:
        execute(desktop, "SetPorts", target=desktop_rover, writes=[["throttle", value], ["brake", 0.0 if value else 1.0]],
                producer_id=7101)

    drive("desktop client", host, desktop, (page,), desktop_rover, lambda: throttle(0.6), lambda: throttle(0.0))
    page.picture(WORK / "watching.png")

    longest = page.evaluate("window.longestTask")
    if longest > LONGEST_TASK_MS:
        raise RuntimeError(f"one task held the page for {longest / 1000:.1f} s")
    refused = [line for line in page.console if "GL_INVALID" in line]
    if refused:
        raise RuntimeError(f"WebGL refused {len(refused)} calls, first: {refused[0]}")
    print(f"  the longest task of the page took {longest / 1000:.1f} s; WebGL refused no call")
    lose = "document.querySelector('#bevy').getContext('webgl2').getExtension('WEBGL_lose_context').loseContext()"
    page.evaluate("window.beforeLoss = true")
    page.evaluate(lose)
    wait_until("the page to start again after it lost its graphics",
               lambda: page.evaluate("!window.beforeLoss && !!document.querySelector('#lc-loading.hidden')"), 420, 1.0)
    if not network(page)["scene_admitted"]:
        raise RuntimeError("the page that started again shows no scene")
    print("  a page that loses its graphics comes back to the scene")
    page.evaluate(lose)
    wait_until("the page to say that its graphics keep failing",
               lambda: page.evaluate("!!document.querySelector('#lc-loading.error:not(.hidden) button')"), 15, 0.5)
    print("  a page that loses them again says so and offers to reload")


if __name__ == "__main__":
    main()
