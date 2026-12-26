#!/usr/bin/env python3
"""Measure an owned production Twin load and a source-preserved settled window."""

import argparse
from contextlib import nullcontext
import gzip
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import time

from private_wayland import output_repaints, private_wayland

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "api"))
from runtime import (BINARY, ROOT, ProductionSession, assert_render_log_clean,
                     port_is_open, wait_for_ready)
from run_editor_scene_test import wait_for_scene, wait_for_scene_time_selection


def file_sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def source_snapshot(root):
    names = subprocess.check_output(
        ["git", "-C", str(root), "ls-files", "-co", "--exclude-standard", "-z"]
    ).decode().split("\0")
    suffixes = {".mo", ".rhai", ".usd", ".usda", ".usdc", ".toml", ".sysml",
                ".kerml", ".wesl", ".gltf", ".glb", ".obj", ".png", ".jpg", ".ktx2",
                ".json", ".html", ".css"}
    return {name: file_sha256(root / name)
            for name in sorted(set(names))
            if name and (root / name).is_file() and Path(name).suffix.lower() in suffixes}


def command(session, name, params=None):
    reply = session.post({"type": "ExecuteCommand", "command": name, "params": params or {}})
    if reply.get("error"):
        raise RuntimeError(f"{name}: {reply['error']}")
    return reply["data"]


def check_load_budget(receipt, limit):
    if limit is None:
        return
    seconds = receipt["first_scene_ready_s"]
    receipt["load_budget_passed"] = seconds < limit
    if not receipt["load_budget_passed"]:
        raise RuntimeError(f"Twin load took {seconds:.3f}s; required less than {limit:.3f}s")


def workloads():
    return subprocess.check_output(["ps", "-eo", "pid,pcpu,args", "--sort=-pcpu"], text=True).splitlines()[:12]


UNAVAILABLE = "unavailable"
# Receipt key -> nvidia-smi query field. The name comes last because it is the
# only field that may hold a comma.
NVIDIA_QUERY = {
    "index": "index", "clock_mhz": "clocks.current.graphics", "clock_max_mhz": "clocks.max.graphics",
    "utilization_percent": "utilization.gpu", "temperature_c": "temperature.gpu", "power_w": "power.draw",
    "name": "name",
}


def number(text, scale=1.0):
    try:
        value = float(text) * scale
    except ValueError:
        return UNAVAILABLE
    return value if math.isfinite(value) else UNAVAILABLE


def first_reading(paths, scale=1.0):
    """The first readable number among the given sysfs files, or UNAVAILABLE."""
    for path in paths:
        try:
            value = number(path.read_text().split()[0], scale)
        except (OSError, IndexError):
            continue
        if value != UNAVAILABLE:
            return value
    return UNAVAILABLE


def nvidia_gpus():
    """One row per GPU that nvidia-smi reports, or None where it gives no answer."""
    executable = shutil.which("nvidia-smi")
    if executable is None:
        return None
    try:
        rows = subprocess.run(
            [executable, f"--query-gpu={','.join(NVIDIA_QUERY.values())}", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=10, check=True).stdout.splitlines()
    except (OSError, subprocess.SubprocessError):
        return None
    gpus = []
    for row in filter(None, rows):
        values = [value.strip() for value in row.split(",", len(NVIDIA_QUERY) - 1)]
        if len(values) != len(NVIDIA_QUERY):
            return None
        gpu = dict(zip(NVIDIA_QUERY, values))
        gpus.append({"source": "nvidia-smi", "index": gpu.pop("index"), "name": gpu.pop("name"),
                     **{key: number(value) for key, value in gpu.items()}})
    return gpus


def sysfs_gpu(card, driver):
    """What the kernel driver of one DRM card publishes: amdgpu, i915 and xe files."""
    device = card / "device"
    hwmon = sorted(device.glob("hwmon/hwmon*"))
    try:
        levels = [float(level) for level in re.findall(r":\s*(\d+)\s*Mhz", (device / "pp_dpm_sclk").read_text(), re.I)]
    except OSError:
        levels = []
    frequency = device / "tile0/gt0/freq0"
    # amdgpu publishes the clock in Hz through hwmon; i915 and xe publish MHz.
    clock = first_reading([sensor / "freq1_input" for sensor in hwmon], 1e-6)
    if clock == UNAVAILABLE:
        clock = first_reading([card / "gt_act_freq_mhz", frequency / "act_freq"])
    return {
        "source": "sysfs", "card": card.name, "driver": driver,
        "clock_mhz": clock,
        "clock_max_mhz": max(levels) if levels else first_reading([card / "gt_max_freq_mhz", frequency / "max_freq"]),
        "utilization_percent": first_reading([device / "gpu_busy_percent"]),
        "temperature_c": first_reading([sensor / "temp1_input" for sensor in hwmon], 1e-3),
        "power_w": first_reading([sensor / name for sensor in hwmon for name in ("power1_average", "power1_input")], 1e-6),
    }


def gpu_state():
    nvidia = nvidia_gpus()
    gpus = list(nvidia or [])
    for card in sorted(Path("/sys/class/drm").glob("card[0-9]*")):
        if not card.name.removeprefix("card").isdigit():
            continue
        driver = (card / "device/driver").resolve().name
        # nvidia-smi already answered for the cards of the NVIDIA driver, which
        # publishes no clock or temperature in sysfs.
        if driver == "nvidia" and nvidia:
            continue
        gpus.append(sysfs_gpu(card, driver))
    return gpus or UNAVAILABLE


def pressure(resource):
    """Linux pressure-stall information of one resource, or UNAVAILABLE."""
    try:
        lines = Path(f"/proc/pressure/{resource}").read_text().splitlines()
    except OSError:
        return UNAVAILABLE
    return {scope: {key: number(value) for key, value in (field.split("=") for field in fields)}
            for scope, *fields in (line.split() for line in lines)}


def machine_state():
    """GPU clock, load and temperature, and system load, at one instant."""
    try:
        load = list(os.getloadavg())
    except (AttributeError, OSError):
        load = UNAVAILABLE
    return {"gpus": gpu_state(), "cpu_load_average": load,
            "pressure": {resource: pressure(resource) for resource in ("cpu", "io", "memory")}}


def verify_camera_size(camera, size):
    active = [row for row in camera["candidates"] if row.get("camera_active") and row.get("render_target") == "window"]
    if len(active) != 1 or active[0]["physical_target_size"] != size:
        raise RuntimeError(f"expected one active window camera at {size}, observed {active}")


def capture_symbol_state(pid, output, phase):
    maps_data = Path(f"/proc/{pid}/maps").read_bytes()
    maps_path = output / f"process-maps-{phase}.txt"
    maps_path.write_bytes(maps_data)
    snapshot = {
        "maps_file": str(maps_path),
        "maps_sha256": hashlib.sha256(maps_data).hexdigest(),
        "maps_bytes": len(maps_data),
    }
    # Cranelift 0.125.4 uses PERF_BUILDID_DIR as an enable switch but always
    # writes its JIT map to /tmp, regardless of the variable's value.
    perf_map_source = Path("/tmp") / f"perf-{pid}.map"
    if perf_map_source.is_file():
        perf_map_data = perf_map_source.read_bytes()
        perf_map_path = output / f"perf-{pid}-{phase}.map"
        perf_map_path.write_bytes(perf_map_data)
        snapshot.update(
            perf_map_file=str(perf_map_path),
            perf_map_sha256=hashlib.sha256(perf_map_data).hexdigest(),
            perf_map_bytes=len(perf_map_data),
        )
    else:
        raise RuntimeError(f"Cranelift perf map is missing for owned process {pid}")
    return snapshot


def set_owned_pointer_passthrough(pid, window_id):
    """Set only the owned X11 window's input shape; preserve its visible shape."""
    from Xlib import X
    from Xlib.display import Display
    from Xlib.ext import shape

    display = Display()
    try:
        window = display.create_resource_object("window", window_id)
        owner = window.get_full_property(display.intern_atom("_NET_WM_PID"), 0)
        assert owner is not None and list(owner.value) == [pid], "native window owner changed"
        assert window.get_attributes().map_state == X.IsViewable, "owned window is not viewable"
        if window.shape_get_rectangles(shape.SK.Input).rectangles:
            window.shape_rectangles(shape.SO.Set, shape.SK.Input, X.Unsorted, 0, 0, [])
            display.sync()
        assert not window.shape_get_rectangles(shape.SK.Input).rectangles, "pointer input shape was not cleared"
    finally:
        display.close()


def readiness_probe(twin_name, body_path):
    """Qualify one World snapshot without adding inter-query frame delays."""
    return f"""
let readiness = query("GetReadiness");
let status = "pending";
if readiness.faulted {{
    status = "faulted";
}} else if readiness.ready && !readiness.world_hold {{
    let twin = query("ReadActiveTwinContract");
    if twin.name == {json.dumps(twin_name)} {{
        let body = find_path({json.dumps(body_path)});
        if body >= 0 {{
            let prim = query("QueryUsdPrim", #{{path: {json.dumps(body_path)}}});
            if prim.spawned {{
                let physics = query("QueryPhysicsState", #{{id: body}});
                if physics.simulation_object_paused {{
                    status = "paused " + body;
                }} else if physics.physics_state_ready {{
                    status = "ready " + body;
                }}
            }}
        }}
    }}
}}
print(status);
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--twin", type=Path, required=True)
    parser.add_argument("--twin-name", required=True)
    parser.add_argument("--scene", type=Path,
                        help="explicit Twin-relative scene, opened through OpenFile")
    parser.add_argument("--perspective", default="sandbox_view",
                        help="explicit workbench perspective for the measured scene (default: sandbox_view)")
    parser.add_argument("--source-root", type=Path, required=True)
    parser.add_argument("--body", required=True)
    parser.add_argument("--handoff-property")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--startup-only", action="store_true",
                        help="measure through first physics admission with default window pacing")
    parser.add_argument("--desktop-pacing", action="store_true",
                        help="measure the settled scene with the application's normal window pacing and vsync")
    parser.add_argument("--headless", action="store_true",
                        help="run the startup measurement without presentation")
    parser.add_argument("--loading-progress", action="store_true",
                        help="record changes in the window's loading messages during scene preparation")
    parser.add_argument("--symbols", action="store_true")
    parser.add_argument("--tracy-port", type=int)
    parser.add_argument("--timeout", type=float, default=180)
    parser.add_argument("--max-load-seconds", type=float,
                        help="require scene-open-to-physics readiness strictly below this limit")
    parser.add_argument("--window-size", help="require the active camera target size, e.g. 2560x1440")
    parser.add_argument("--private-wayland", action="store_true",
                        help="own a private Weston GL output at --window-size for native Linux presentation")
    parser.add_argument("--compositor-timing", action="store_true",
                        help="diagnose private Weston output repaint cadence during the settled window")
    parser.add_argument("--pointer-passthrough", action="store_true",
                        help="make the owned X11 window click-through; requires --window-size")
    parser.add_argument("--min-fps", type=float,
                        help="require mean FPS and 95 percent of frame times to meet this budget")
    parser.add_argument("--measurement-seconds", type=float, default=10,
                        help="duration of the sustained qualified frame window (default: 10)")
    parser.add_argument("--max-frame-ms", type=float,
                        help="reject the window if any measured frame exceeds this duration")
    args = parser.parse_args()
    if args.headless and not args.startup_only:
        parser.error("--headless requires --startup-only")
    if args.loading_progress and args.headless:
        parser.error("--loading-progress requires a window")
    if args.desktop_pacing and args.headless:
        parser.error("--desktop-pacing requires a window")
    if args.compositor_timing and (not args.private_wayland or args.startup_only
                                   or args.min_fps is not None or args.max_frame_ms is not None):
        parser.error("--compositor-timing requires a settled --private-wayland diagnostic run without FPS budgets")
    if args.startup_only and any(
            value is not None for value in (args.handoff_property, args.min_fps, args.max_frame_ms)):
        parser.error("mission and frame budgets require the settled measurement window")
    if args.headless and (args.window_size or args.pointer_passthrough):
        parser.error("window sizing and pointer isolation require presentation")
    if args.private_wayland and (not sys.platform.startswith("linux") or not args.window_size
                                 or args.headless or args.pointer_passthrough):
        parser.error("--private-wayland requires Linux, --window-size and a windowed session without X11 pointer isolation")
    if not math.isfinite(args.measurement_seconds) or args.measurement_seconds <= 0:
        parser.error("--measurement-seconds must be finite and greater than zero")
    if args.max_frame_ms is not None and (not math.isfinite(args.max_frame_ms) or args.max_frame_ms <= 0):
        parser.error("--max-frame-ms must be finite and greater than zero")
    if args.pointer_passthrough and args.window_size is None:
        parser.error("--pointer-passthrough requires --window-size")
    if args.max_load_seconds is not None and (
            not math.isfinite(args.max_load_seconds) or args.max_load_seconds <= 0):
        parser.error("--max-load-seconds must be finite and greater than zero")
    if args.min_fps is not None and (not math.isfinite(args.min_fps) or args.min_fps <= 0):
        parser.error("--min-fps must be finite and greater than zero")
    if args.min_fps is not None and args.tracy_port is not None:
        parser.error("FPS acceptance requires a separate run without Tracy")
    if args.max_frame_ms is not None and args.tracy_port is not None:
        parser.error("frame stability acceptance requires a separate run without Tracy")
    window_size = None
    use_x11_resize = False
    if args.window_size is not None:
        try:
            window_size = [int(value) for value in args.window_size.split("x")]
            assert len(window_size) == 2 and all(value > 0 for value in window_size)
        except (ValueError, AssertionError):
            parser.error("--window-size must contain two positive pixel dimensions, e.g. 2560x1440")
        if not sys.platform.startswith("linux"):
            parser.error("--window-size currently supports Linux native windows")
        native_wayland = args.private_wayland or os.environ.get("WAYLAND_DISPLAY") or os.environ.get("WAYLAND_SOCKET")
        use_x11_resize = args.pointer_passthrough or not native_wayland
        if use_x11_resize:
            if not os.environ.get("DISPLAY"):
                parser.error("X11 sizing requires DISPLAY; use --private-wayland for an isolated native output")
            from Xlib.display import Display
    if not os.environ.get("LUNCOSIM_BIN"):
        parser.error("set LUNCOSIM_BIN to the production executable")
    if not BINARY.is_file():
        parser.error(f"production executable is missing: {BINARY}")
    scene = None
    if args.scene is not None:
        scene = (args.twin.resolve() / args.scene).resolve()
        if not scene.is_relative_to(args.twin.resolve()) or not scene.is_file():
            parser.error("--scene must name an existing file inside the Twin")
    open_command = "OpenFile" if scene is not None else "OpenTwin"
    open_path = scene if scene is not None else args.twin.resolve()
    output = args.output.resolve()
    ignored = subprocess.run(["git", "check-ignore", "-q", str(output)], cwd=ROOT)
    if ignored.returncode:
        parser.error("the output directory must be ignored by Git")
    output.mkdir(parents=True, exist_ok=True)
    source_root = args.source_root.resolve()
    os.environ.update(LUNCOSIM_EPHEMERAL_SETTINGS="1", LUNCOSIM_ISOLATED_RUN="1",
                      LUNCOSIM_CONFIG=str(output / "config"))
    if args.symbols:
        os.environ.setdefault("PERF_BUILDID_DIR", "/tmp")
    for flag in ("LUNCO_DIAGNOSTIC_CPU_LIGHT_CLUSTERING", "LUNCO_DIAGNOSTIC_SINGLE_LIGHT_CLUSTER"):
        if os.environ.get(flag):
            parser.error(f"product measurements cannot use {flag}")
    receipt = {
        "binary_sha256": file_sha256(BINARY),
        "driver_sha256": file_sha256(Path(__file__)),
        "application_head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "application_diff_sha256": hashlib.sha256(subprocess.check_output(["git", "diff"])).hexdigest(),
        "model_head": subprocess.check_output(["git", "-C", str(source_root), "rev-parse", "HEAD"], text=True).strip(),
        "source_before": source_snapshot(source_root), "workloads": workloads(),
        "port": args.port, "tracy_port": args.tracy_port, "twin": str(args.twin.resolve()),
        "physical_root": args.body, "samples": [], "readiness_events": [],
        "symbol_snapshots": {},
        "open_command": open_command, "open_path": str(open_path),
        "max_load_seconds": args.max_load_seconds,
        "required_camera_size": window_size, "min_fps": args.min_fps,
        "pointer_passthrough": args.pointer_passthrough,
        "measurement_seconds": args.measurement_seconds,
        "max_frame_ms": args.max_frame_ms,
        "perspective": args.perspective,
        "startup_only": args.startup_only, "headless": args.headless,
    }
    frames = {}
    started = time.monotonic()
    try:
        bootstrap = ROOT / "assets/scenes/tests/twin_session_retirement/replacement/replacement.usda"
        extra_args = ["--scene", str(bootstrap)]
        if not args.startup_only:
            extra_args += ["--render-quality", "high"]
            extra_args += ["--vsync"] if args.desktop_pacing else ["--no-throttle"]
        receipt["launch_args"] = extra_args
        display_context = (private_wayland(window_size, output, receipt, trace_repaints=args.compositor_timing)
                           if args.private_wayland else nullcontext(None))
        if use_x11_resize:
            # X11 input shaping is an explicit request for an X11 client.
            env = os.environ.copy()
            env.pop("WAYLAND_DISPLAY", None)
            env.pop("WAYLAND_SOCKET", None)
            display_context = nullcontext(env)
        with display_context as client_env, ProductionSession(
            args.port, windowed=not args.headless, extra_args=extra_args,
            log_path=output / "runtime.log", env=client_env,
        ) as session:
            pid = session.process.pid
            receipt["pid"] = pid
            assert Path(f"/proc/{pid}/cwd").resolve() == ROOT
            assert Path(f"/proc/{pid}/exe").resolve() == BINARY.resolve()
            if use_x11_resize:
                display = Display()
                try:
                    clients = display.screen().root.get_full_property(display.intern_atom("_NET_CLIENT_LIST"), 0)
                    assert clients is not None, "X11 window manager did not publish its client inventory"
                    windows = []
                    for identity in clients.value:
                        window = display.create_resource_object("window", int(identity))
                        owner = window.get_full_property(display.intern_atom("_NET_WM_PID"), 0)
                        if owner is not None and list(owner.value) == [pid]:
                            windows.append(window)
                    assert len(windows) == 1, f"expected one owned native window: {windows}"
                    windows[0].configure(width=window_size[0], height=window_size[1])
                    display.sync()
                    receipt["native_window"] = windows[0].id
                finally:
                    display.close()
            print("OWNED", pid, args.port, flush=True)
            if args.pointer_passthrough:
                set_owned_pointer_passthrough(pid, receipt["native_window"])
            if args.tracy_port:
                deadline = time.monotonic() + 10
                while True:
                    sockets = subprocess.check_output(["ss", "-tnp"], text=True)
                    owned = [line for line in sockets.splitlines() if f"pid={pid}," in line]
                    if any(f":{args.tracy_port} " in line for line in owned):
                        break
                    if session.process.poll() is not None:
                        raise RuntimeError("owned simulator exited before its Tracy connection opened")
                    if time.monotonic() >= deadline:
                        raise RuntimeError("owned Tracy connection did not open within 10 seconds")
                    time.sleep(0.05)
                receipt["profiler_sockets"] = sockets
            if args.symbols:
                (output / "process-maps.txt").write_text(Path(f"/proc/{pid}/maps").read_text())
                (output / "binary-elf.txt").write_text(subprocess.check_output(["readelf", "-hl", str(BINARY)], text=True))
                with gzip.open(output / "binary-symbols.txt.gz", "wt", compresslevel=1) as symbols:
                    index = subprocess.Popen(["nm", "--numeric-sort", "--defined-only", str(BINARY)], stdout=subprocess.PIPE, text=True)
                    for line in index.stdout:
                        fields = line.split(maxsplit=2)
                        if len(fields) == 3 and fields[1] in ("t", "T"):
                            symbols.write(line)
                    assert index.wait() == 0
            wait_for_scene(session, str(bootstrap), args.timeout)
            wait_for_scene_time_selection(session, output / "runtime.log", args.timeout)
            wait_for_ready(session.port, args.timeout)
            bootstrap_prim = command(session, "QueryUsdPrim", {"path": "/World/TestLight"})
            if not bootstrap_prim.get("spawned"):
                raise RuntimeError("bootstrap readiness did not admit its scene marker")
            receipt["bootstrap_qualification"] = {
                "prim": bootstrap_prim,
                "readiness": command(session, "GetReadiness"),
                "twin": command(session, "ReadActiveTwinContract"),
            }
            receipt["bootstrap_ready_s"] = time.monotonic() - started
            probe = readiness_probe(args.twin_name, args.body)
            assert command(session, "RunRhai", {"code": probe})["stdout"].strip() == "pending", \
                "bootstrap incorrectly qualified as the target Twin"
            receipt["readiness_probe"] = "atomic-world-v1"
            if args.startup_only:
                receipt["machine_state"] = {"start": {"seconds": 0.0, **machine_state()}}
            receipt["load_start_frame"] = command(session, "EnginePerformance")["frame_sample_count"]
            opened = time.monotonic()
            receipt["open_response"] = command(session, open_command, {"path": str(open_path)})
            if args.loading_progress:
                receipt["loading_progress"] = []
            last_readiness = None
            clear_since = measurement = None
            initial_frame = initial_tick = measured_body = None
            while time.monotonic() - opened < args.timeout:
                if args.pointer_passthrough:
                    set_owned_pointer_passthrough(pid, receipt["native_window"])
                if "first_scene_ready_s" not in receipt:
                    status = command(session, "RunRhai", {"code": probe})["stdout"].strip()
                    if status == "pending":
                        if args.loading_progress:
                            messages = command(session, "GetOfflineRecordingStatus")["visual_pending_reasons"]
                            history = receipt["loading_progress"]
                            if not history or messages != history[-1]["messages"]:
                                history.append({"seconds": time.monotonic() - opened, "messages": messages})
                        time.sleep(0.05)
                        continue
                    if status == "faulted":
                        raise RuntimeError(f"runtime fault: {command(session, 'GetReadiness')}")
                    if status.startswith("paused "):
                        body_state = command(session, "QueryPhysicsState", {"id": int(status.split()[1])})
                        raise RuntimeError(f"coupled object paused: {body_state}")
                    if not status.startswith("ready "):
                        raise RuntimeError(f"invalid readiness probe result: {status!r}")
                    receipt["first_scene_ready_s"] = time.monotonic() - opened
                    body = int(status.split()[1])
                    receipt["first_ready_body"] = body
                    print("SCENE_READY", receipt["first_scene_ready_s"], flush=True)
                    receipt["first_ready_workloads"] = workloads()
                    receipt["first_ready_engine"] = command(session, "EnginePerformance")
                    if not args.headless:
                        if not args.startup_only:
                            command(session, "ActivatePerspective", {"id": args.perspective})
                            receipt["workbench"] = command(session, "InspectWorkbench")
                            assert receipt["workbench"]["active_perspective"] == args.perspective, \
                                "requested benchmark perspective did not activate"
                        session.capture_screenshot(output / "first-ready.png")
                        receipt["first_ready_capture_s"] = time.monotonic() - opened
                    if args.startup_only:
                        receipt["machine_state"]["end"] = {"seconds": time.monotonic() - opened, **machine_state()}
                        if window_size is not None:
                            verify_camera_size(command(session, "SceneCameraAudit"), window_size)
                        break
                now = time.monotonic() - opened
                ready = command(session, "GetReadiness")
                qualification = {"readiness": ready}
                state = ready.get("ready"), ready.get("world_hold"), ready.get("faulted")
                if state != last_readiness:
                    receipt["readiness_events"].append({"seconds": now, "readiness": ready})
                    last_readiness = state
                if ready.get("faulted"):
                    raise RuntimeError(f"runtime fault: {ready}")
                eligible = False
                if ready.get("ready") and not ready.get("world_hold"):
                    contract = command(session, "ReadActiveTwinContract")
                    qualification["twin_name"] = contract.get("name")
                    if contract.get("name") == args.twin_name:
                        try:
                            prim = command(session, "QueryUsdPrim", {"path": args.body})
                            if prim.get("spawned"):
                                found = command(session, "RunRhai", {"code": f"print(find_path({json.dumps(args.body)}));"})
                                body = int(found["stdout"].strip())
                                body_state = command(session, "QueryPhysicsState", {"id": body})
                                qualification.update(body=body, body_state=body_state)
                                if body_state.get("simulation_object_paused"):
                                    raise RuntimeError(f"coupled object paused: {body_state.get('simulation_object_pause_reason')}")
                                if body_state.get("physics_state_ready"):
                                    if body != receipt["first_ready_body"]:
                                        raise RuntimeError("qualified body lease changed after first readiness")
                                    physics = command(session, "PhysicsPerformance")
                                    terrain = command(session, "TerrainLodStatus")
                                    qualification["terrain"] = terrain
                                    stream, derived = terrain["stream"], terrain["derived"]
                                    eligible = (physics["step_number"] > 0 and stream["wanted"] == stream["resident"]
                                                and not stream["pending"] and not derived["active"]
                                                and not derived["pending"] and derived["ready"] == derived["total"])
                                    if eligible and args.handoff_property:
                                        signal = command(session, "RunRhai", {"code": f"print(get(find_path({json.dumps(args.body)}),{json.dumps(args.handoff_property)}));"})
                                        qualification["handoff"] = float(signal["stdout"].strip())
                                        eligible = qualification["handoff"] >= 0.5
                        except RuntimeError as error:
                            # Separate requests can straddle initial scene publication.
                            pending = ("no USD stage loaded", "not found in the requested document or live stage",
                                       "no completed Avian steps", "projection is not current",
                                       "exactly one mounted live stage is required")
                            if measurement is not None or not any(text in str(error) for text in pending):
                                raise
                if not eligible:
                    if measurement is not None:
                        receipt["qualification_loss"] = qualification
                        raise RuntimeError("measured scene lost readiness")
                    clear_since = None
                else:
                    if clear_since is None:
                        clear_since = now
                    if measurement is None and now - clear_since >= 5:
                        receipt.update(usable_s=clear_since, qualified_at_s=now,
                                       source_admitted=source_snapshot(source_root), qualified_workloads=workloads())
                        assert receipt["source_before"] == receipt["source_admitted"], "source changed before measurement"
                        if args.symbols:
                            receipt["symbol_snapshots"]["qualified"] = capture_symbol_state(pid, output, "qualified")
                        receipt["machine_state"] = {"start": {"seconds": time.monotonic() - opened, **machine_state()}}
                        measurement = time.monotonic()
                        measured_body = body
                        initial_frame = command(session, "EnginePerformance")["frame_sample_count"]
                        if args.compositor_timing:
                            repaint_log = output / "weston.log"
                            repaint_start = repaint_log.stat().st_size
                        initial_tick = command(session, "SimulationTimingProfile")["fixed_tick"]["ticks_total"]
                        print("QUALIFIED", clear_since, flush=True)
                    if measurement is not None:
                        assert body == measured_body, "measured body lease changed"
                        camera = command(session, "SceneCameraAudit")
                        if window_size is not None:
                            verify_camera_size(camera, window_size)
                        timing = command(session, "SimulationTimingProfile")
                        engine = command(session, "EnginePerformance")
                        if args.compositor_timing:
                            repaint_end = repaint_log.stat().st_size
                        last, history = engine["frame_sample_count"], engine["frame_time_samples_ms"]
                        frames.update({i: value for i, value in enumerate(history, last - len(history) + 1) if i > initial_frame})
                        receipt["samples"].append({"seconds": now, "PhysicsPerformance": physics,
                                                   "SimulationTimingProfile": timing, "EnginePerformance": engine,
                                                   "EngineHealthExposures": command(session, "ReadExposures", {"surface": "engine-health"}),
                                                   "camera": camera,
                                                   "qualification": qualification})
                        if time.monotonic() - measurement >= args.measurement_seconds and timing["fixed_tick"]["ticks_total"] - initial_tick >= 240:
                            if args.compositor_timing:
                                receipt["output_repaints"] = output_repaints(
                                    repaint_log, repaint_start, repaint_end)
                            receipt["machine_state"]["end"] = {"seconds": time.monotonic() - opened, **machine_state()}
                            break
                time.sleep(0.25 if measurement is None else 0.5)
            else:
                detail = "first physics admission" if args.startup_only else "sustained measurement window"
                raise RuntimeError(f"no {detail} before timeout")
            if args.symbols:
                receipt["symbol_snapshots"]["final"] = capture_symbol_state(pid, output, "final")
            receipt["final_cosim"] = command(session, "CosimStatus", {"include_values": False})
            receipt["final_diagnostics"] = command(session, "RuntimeDiagnostics")
            receipt["final_body_state"] = command(session, "QueryPhysicsState", {"id": body})
            assert not receipt["final_diagnostics"]["errors"], receipt["final_diagnostics"]
            if not args.startup_only:
                session.capture_screenshot(output / "final.png")
            if not args.headless:
                assert_render_log_clean(output / "runtime.log")
        receipt["app_closed"] = True
        receipt["source_after"] = source_snapshot(source_root)
        assert receipt["source_before"] == receipt["source_after"], "source changed during run"
        log = (output / "runtime.log").read_text(errors="replace")
        if not args.headless:
            receipt["surface_configurations"] = [
                line.partition("Surface presentation configured: ")[2] for line in log.splitlines()
                if "Surface presentation configured: " in line
            ]
            receipt["render_adapters"] = [
                "AdapterInfo {" + line.partition("AdapterInfo {")[2] for line in log.splitlines()
                if "bevy_render::renderer:" in line and "AdapterInfo {" in line
            ]
            if args.private_wayland and not (receipt["surface_configurations"] and receipt["render_adapters"]):
                raise RuntimeError("private presentation measurement lacks renderer or surface configuration evidence in runtime.log")
            if args.private_wayland and any("device_type: Cpu" in adapter for adapter in receipt["render_adapters"]):
                raise RuntimeError("private presentation measurement selected a CPU rendering adapter")
        if args.pointer_passthrough:
            assert "name=scene.pointer," not in log, "pointer input entered the isolated measurement"
        assert not any(marker in log for marker in ("[rhai] on_tick() failed", "[rhai] on_start() failed", "[rhai] task leaf failed")), "authored script failed"
        if args.startup_only:
            check_load_budget(receipt, args.max_load_seconds)
            print("COMPLETE", receipt["first_scene_ready_s"], "physics admission", flush=True)
            return
        values = sorted(frames.values())
        assert frames and len(frames) == max(frames) - initial_frame, "canonical frame history overran"
        if args.tracy_port is None:
            receipt["frame_summary"] = {"count": len(values), "p50_ms": statistics.median(values),
                                        "p95_ms": values[min(len(values) - 1, int(.95 * len(values)))],
                                        "p99_ms": values[min(len(values) - 1, int(.99 * len(values)))],
                                        "mean_fps": 1000 / statistics.mean(values), "max_ms": max(values)}
        receipt["fixed_tick_summary"] = receipt["samples"][-1]["SimulationTimingProfile"]["fixed_tick"]
        if args.min_fps is not None:
            budget = 1000 / args.min_fps
            receipt["frame_summary"]["within_budget_percent"] = 100 * sum(v <= budget for v in values) / len(values)
            receipt["frame_summary"]["frames_over_budget"] = sum(v > budget for v in values)
            receipt["fps_budget_passed"] = (receipt["frame_summary"]["mean_fps"] >= args.min_fps
                                             and receipt["frame_summary"]["p95_ms"] <= budget)
            if not receipt["fps_budget_passed"]:
                raise RuntimeError(f"FPS budget failed: {receipt['frame_summary']}; required {args.min_fps} FPS")
        check_load_budget(receipt, args.max_load_seconds)
        if args.max_frame_ms is not None:
            receipt["frame_stability_passed"] = receipt["frame_summary"]["max_ms"] <= args.max_frame_ms
            if not receipt["frame_stability_passed"]:
                raise RuntimeError(f"frame stability budget failed: {receipt['frame_summary']}; maximum {args.max_frame_ms} ms")
        if args.tracy_port is None:
            print("COMPLETE", receipt["first_scene_ready_s"], receipt["frame_summary"], receipt["fixed_tick_summary"], flush=True)
        else:
            print("COMPLETE", receipt["first_scene_ready_s"], "Tracy capture qualified", flush=True)
    except Exception as error:
        receipt["error"] = str(error)
        raise
    finally:
        receipt["terminal_process_absent"] = "pid" in receipt and not Path(f"/proc/{receipt['pid']}").exists()
        receipt["terminal_port_released"] = not port_is_open(args.port)
        if "source_after" not in receipt:
            receipt["source_after"] = source_snapshot(source_root)
        (output / "session.json").write_text(json.dumps(receipt, indent=2) + "\n")


if __name__ == "__main__":
    main()
