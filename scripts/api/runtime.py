"""Shared production-runtime lifecycle for API acceptance scripts.

The scripts intentionally invoke the already-built production binary directly.
They never hide a Cargo rebuild, and they only consider a session usable after
the runtime readiness contract reports a ready world.
"""

from __future__ import annotations

import ctypes
import json
import os
import signal
import sys
import re
import socket
import subprocess
import time
from pathlib import Path
from typing import Any, Iterable
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[2]
_binary = Path(os.environ.get("LUNCOSIM_BIN", "target/debug/luncosim"))
# Windows executables carry `.exe`. POSIX shells on Windows resolve the bare
# name, but a Python path must name the actual file.
if os.name == "nt" and not _binary.suffix:
    _binary = _binary.with_suffix(".exe")
BINARY = _binary if _binary.is_absolute() else ROOT / _binary
REQUEST_TIMEOUT_S = float(os.environ.get("LUNCOSIM_API_REQUEST_TIMEOUT_S", "10"))
READY_TIMEOUT_S = float(os.environ.get("LUNCOSIM_API_READY_TIMEOUT_S", "120"))
EXIT_TIMEOUT_S = float(os.environ.get("LUNCOSIM_API_EXIT_TIMEOUT_S", "15"))
POLL_INTERVAL_S = float(os.environ.get("LUNCOSIM_API_POLL_INTERVAL_S", "0.25"))


class RuntimeErrorWithLog(RuntimeError):
    """An API lifecycle failure that includes the captured process log path."""


def assert_render_log_clean(path: Path) -> None:
    """GPU callback failures are not part of the domain diagnostics query."""
    text = path.read_text(encoding="utf-8", errors="replace")
    failure = re.search(
        r"wgpu validation error|w?gpu device lost|wgpu out of memory|failed to process shader|"
        r"failed to create shader module|Encountered a panic|thread .*panicked",
        text, re.IGNORECASE,
    )
    if failure:
        raise RuntimeErrorWithLog(f"production render failed: {text[failure.start():failure.start() + 500]}; log={path}")


def _json_response(response: Any) -> dict[str, Any]:
    return json.loads(response.read().decode("utf-8"))


def request_json(port: int, payload: dict[str, Any], timeout_s: float = REQUEST_TIMEOUT_S) -> dict[str, Any]:
    """POST one tagged API request and decode its JSON response."""
    request = Request(
        f"http://127.0.0.1:{port}/api/commands",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urlopen(request, timeout=timeout_s) as response:
            return _json_response(response)
    except HTTPError as error:
        body = error.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"API request returned HTTP {error.code}: {body}") from error
    except (URLError, TimeoutError) as error:
        raise RuntimeError(f"API request failed on port {port}: {error}") from error


def get_json(port: int, path: str, timeout_s: float = REQUEST_TIMEOUT_S) -> dict[str, Any]:
    """GET one API transport endpoint and decode its JSON response."""
    try:
        with urlopen(f"http://127.0.0.1:{port}{path}", timeout=timeout_s) as response:
            return _json_response(response)
    except (HTTPError, URLError, TimeoutError, ConnectionError) as error:
        raise RuntimeError(f"API GET {path} failed on port {port}: {error}") from error


def _readiness_is_clear(response: dict[str, Any]) -> bool:
    data = response.get("data")
    return isinstance(data, dict) and data.get("ready") is True and data.get("world_hold") is False


def _scene_is_settled(response: dict[str, Any]) -> bool:
    """Ready, or complete except for programs that failed and stay held."""
    if _readiness_is_clear(response):
        return True
    data = response.get("data")
    return (
        isinstance(data, dict)
        and data.get("readiness_tracked") is True
        and data.get("world_hold") is False
        and data.get("faulted") is False
        and not data.get("preparation_held")
        and not data.get("presentation")
        and all(item.get("kind") == "program_failed" for item in data.get("pending", []))
    )


def wait_for_ready(
    port: int,
    timeout_s: float = READY_TIMEOUT_S,
    *,
    allow_failed_programs: bool = False,
    process: subprocess.Popen[bytes] | None = None,
) -> dict[str, Any]:
    """Wait until `/api/ready` reports a fully usable world.

    `allow_failed_programs` also accepts a scene that finished loading with
    failed programs in it, for a caller that judges the failure itself.
    `process` ends the wait as soon as that process is gone.
    """
    is_ready = _scene_is_settled if allow_failed_programs else _readiness_is_clear
    deadline = time.monotonic() + timeout_s
    last_response: dict[str, Any] | None = None
    while time.monotonic() < deadline:
        try:
            last_response = get_json(port, "/api/ready")
            if is_ready(last_response):
                return last_response
        except RuntimeError:
            pass
        if process is not None and process.poll() is not None:
            raise RuntimeError(
                f"runtime on port {port} exited with code {process.returncode} before it was ready"
            )
        time.sleep(POLL_INTERVAL_S)
    raise RuntimeError(
        f"runtime on port {port} did not become ready within {timeout_s:g}s; "
        f"last response: {last_response}"
    )


def port_is_open(port: int) -> bool:
    """Return whether the local API port still accepts TCP connections."""
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=REQUEST_TIMEOUT_S):
            return True
    except OSError:
        return False


def run_authored_scenario(
    session: "ProductionSession",
    source_asset: str,
    *,
    title: str,
    check_count: int,
    params: dict[str, Any] | None = None,
    owner_twin_id: int | None = None,
    allow_runtime_fault: bool = False,
    timeout_s: float = 120,
) -> None:
    """Require a retained observer's own verdict, including post-fault checks.

    Retention keeps the observer alive across a scene projection transaction.
    Allowing a fault never counts as success: the observer must still publish
    its named verdict and exact assertion count after admission.
    """
    offset = session.log_path.stat().st_size
    launch = {"source_asset": source_asset, "reload_policy": "retain", "params": params or {}}
    if owner_twin_id is not None:
        launch["owner_twin_id"] = owner_twin_id
    response = session.post({"type": "ExecuteCommand", "command": "RunScenarioAsset", "params": launch})
    if response.get("error"):
        raise RuntimeError(f"scenario admission failed: {response}")
    wait_for_authored_verdict(session, title=title, check_count=check_count, offset=offset,
                              allow_runtime_fault=allow_runtime_fault, timeout_s=timeout_s)


def wait_for_authored_verdict(
    session: "ProductionSession", *, title: str, check_count: int, offset: int = 0,
    allow_runtime_fault: bool = False, timeout_s: float = 120,
) -> None:
    """Require an admitted observer's named, complete verdict before shutdown."""
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        with session.log_path.open("rb") as log:
            log.seek(offset)
            output = log.read().decode("utf-8", errors="replace")
        if any(marker in output for marker in (
            "[rhai] TESTS_FAIL", "failed to load requested scenario asset", "[rhai] task leaf failed:",
        )):
            raise RuntimeErrorWithLog(f"authored scenario failed: {title}; log={session.log_path}")
        if f"[rhai] {title}: PASS" in output and re.search(
            rf"\[rhai\] TESTS_OK {check_count}(?:\r?\n|$)", output
        ):
            print(f"{title}: PASS ({check_count} authored checks)", flush=True)
            return
        readiness = session.post({"type": "ExecuteCommand", "command": "GetReadiness", "params": {}})
        if readiness.get("error"):
            raise RuntimeError(f"scenario readiness failed: {readiness}")
        if readiness.get("data", {}).get("faulted") and not allow_runtime_fault:
            raise RuntimeErrorWithLog(f"scenario runtime fault: {readiness}; log={session.log_path}")
        if session.process is None or session.process.poll() is not None:
            raise RuntimeErrorWithLog(f"runtime exited before authored verdict; log={session.log_path}")
        time.sleep(POLL_INTERVAL_S)
    raise RuntimeErrorWithLog(f"authored scenario timed out: {title}; log={session.log_path}")


def _stop_with_controller() -> None:
    """Child pre-exec hook: receive SIGTERM when the controlling process dies.

    Sessions run in their own process group, so a controller stopped by a
    timeout, an interrupt or SIGKILL never runs ``close()`` and would leave the
    runtime holding its API port. Linux delivers this signal on parent death.
    """
    PR_SET_PDEATHSIG = 1
    ctypes.CDLL(None, use_errno=True).prctl(PR_SET_PDEATHSIG, signal.SIGTERM)


def _windows_image_path(pid: int) -> Path:
    """Executable path of a Windows process, read through its own handle."""
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel32.QueryFullProcessImageNameW.argtypes = (
        wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD),
    )
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        size = wintypes.DWORD(32768)
        buffer = ctypes.create_unicode_buffer(size.value)
        if not kernel32.QueryFullProcessImageNameW(handle, 0, buffer, ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        return Path(buffer.value)
    finally:
        kernel32.CloseHandle(handle)


def verify_owned_process(pid: int) -> None:
    """Require that `pid` runs this checkout's production binary from ROOT.

    Linux reads `/proc`; macOS asks `lsof`. Windows exposes no other process's
    working directory, so it checks the executable image and relies on the
    `cwd=ROOT` this module passes to `Popen` for the working directory.
    """
    expected_binary = BINARY.resolve()
    if sys.platform.startswith("linux"):
        cwd = Path(f"/proc/{pid}/cwd").resolve()
        exe = Path(f"/proc/{pid}/exe").resolve()
    elif sys.platform == "darwin":
        listing = subprocess.run(
            ["lsof", "-a", "-p", str(pid), "-d", "cwd,txt", "-Fn"],
            capture_output=True, text=True, check=True,
        ).stdout.splitlines()
        names = [line[1:] for line in listing if line.startswith("n")]
        if len(names) < 2:
            raise RuntimeErrorWithLog(f"lsof did not report cwd and executable for pid {pid}")
        cwd, exe = Path(names[0]).resolve(), Path(names[1]).resolve()
    elif sys.platform == "win32":
        cwd = ROOT
        exe = _windows_image_path(pid).resolve()
    else:
        raise RuntimeErrorWithLog(f"process identity check is not available on {sys.platform}")
    if cwd != ROOT or exe != expected_binary:
        raise RuntimeErrorWithLog(
            f"pid {pid} runs {exe} from {cwd}; expected {expected_binary} from {ROOT}"
        )


class ProductionSession:
    """Run one production `luncosim` API session with verified ownership and shutdown."""

    def __init__(
        self,
        port: int,
        *,
        extra_args: Iterable[str] = (),
        log_path: Path | None = None,
        windowed: bool = False,
        subcommand: str | None = None,
        require_readiness: bool = True,
        expected_exit_code: int | None = 0,
        env: dict[str, str] | None = None,
    ) -> None:
        self.port = port
        self.extra_args = list(extra_args)
        self.log_path = log_path or Path(f"/tmp/luncosim-api-{port}.log")
        self.windowed = windowed
        self.subcommand = subcommand
        self.require_readiness = require_readiness
        self.expected_exit_code = expected_exit_code
        self.env = env
        self._log = None
        self.process: subprocess.Popen[bytes] | None = None
        self.exit_requested = False

    def __enter__(self) -> "ProductionSession":
        if port_is_open(self.port):
            raise RuntimeErrorWithLog(f"API port {self.port} is already in use")
        if not BINARY.is_file():
            raise RuntimeErrorWithLog(
                f"missing production binary {BINARY}; build it first with "
                "`cargo build -p lunco-luncosim --bin luncosim -j 4`"
            )
        self.log_path.parent.mkdir(parents=True, exist_ok=True)
        self._log = self.log_path.open("wb")
        args = [str(BINARY)]
        if self.subcommand is not None:
            args.append(self.subcommand)
        if not self.windowed:
            args.append("--no-ui")
        args.extend(["--api", str(self.port), *self.extra_args])
        self.exit_requested = False
        self.process = subprocess.Popen(
            args,
            cwd=ROOT,
            stdin=subprocess.DEVNULL,
            stdout=self._log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
            env=self.env,
            preexec_fn=_stop_with_controller if sys.platform.startswith("linux") else None,
        )
        try:
            verify_owned_process(self.process.pid)
            if self.require_readiness:
                wait_for_ready(self.port, process=self.process)
        except Exception as error:
            self._force_reap()
            if self._log is not None:
                self._log.close()
                self._log = None
            raise RuntimeErrorWithLog(f"{error}; process log: {self.log_path}") from error
        return self

    def post(self, payload: dict[str, Any]) -> dict[str, Any]:
        return request_json(self.port, payload)

    def capture_screenshot(self, path: Path, timeout_s: float = 10) -> None:
        """Require a newly published capture before shutting down this session."""
        path = path.resolve()
        path.parent.mkdir(parents=True, exist_ok=True)
        started = time.time_ns()
        response = self.post({"type": "ExecuteCommand", "command": "CaptureScreenshot",
                              "params": {"save_to_file": True, "path": str(path)}})
        if response.get("error"):
            raise RuntimeError(f"CaptureScreenshot: {response}")
        deadline = time.monotonic() + timeout_s
        while time.monotonic() < deadline:
            if path.is_file() and path.stat().st_mtime_ns >= started:
                return
            time.sleep(.05)
        raise RuntimeError(f"Screenshot was not published: {path}")

    def request_exit(self) -> None:
        """Send API `Exit` now; `close` then only waits for the process to end."""
        response = self.post({"type": "ExecuteCommand", "command": "Exit", "params": {}})
        if response.get("error"):
            raise RuntimeError(f"Exit command failed: {response}")
        self.exit_requested = True

    def close(self) -> None:
        if self.process is None:
            return
        error: Exception | None = None
        try:
            if self.process.poll() is None:
                if not self.exit_requested:
                    self.request_exit()
                self.process.wait(timeout=EXIT_TIMEOUT_S)
            if self.process.poll() is None:
                raise RuntimeError(f"process did not exit within {EXIT_TIMEOUT_S:g}s")
            # None: the caller reads and judges the exit code itself.
            if (self.expected_exit_code is not None
                    and self.process.returncode != self.expected_exit_code):
                raise RuntimeError(
                    f"production process exited with code {self.process.returncode}, "
                    f"expected {self.expected_exit_code}"
                )
            deadline = time.monotonic() + EXIT_TIMEOUT_S
            while port_is_open(self.port) and time.monotonic() < deadline:
                time.sleep(POLL_INTERVAL_S)
            if port_is_open(self.port):
                raise RuntimeError(f"API port {self.port} remained open after Exit")
        except Exception as shutdown_error:  # cleanup must not leak a process
            error = shutdown_error
            self._force_reap()
        finally:
            if self._log is not None:
                self._log.close()
                self._log = None
        self.process = None
        if error is not None:
            raise RuntimeErrorWithLog(f"{error}; process log: {self.log_path}") from error

    def _force_reap(self) -> None:
        if self.process is not None and self.process.poll() is None:
            self.process.kill()
            self.process.wait()

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> bool:
        self.close()
        return False
