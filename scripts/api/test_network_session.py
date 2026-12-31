#!/usr/bin/env python3
"""Two-process network session gate for the headless server.

A host and a client run as two `luncosim-server` processes and share the
bundled Twin over the production wire. Python drives them because an authored
Rhai test runs inside one process and cannot observe two.

The gate checks, through each peer's own API:

- the client downloads and admits the host's scene, and both peers stay ready
  and free of runtime faults;
- rovers that nobody drives rest on the client where the host has them, also
  across a refresh of their pose;
- every body of a rover the client follows (chassis, suspension, knuckles and
  wheels) is where the host has it and is not moved by the client's solver,
  before a drive, after the host drove it and after the client parked it, and
  before a drive its chassis is turned exactly as the host's;
- the wheel bodies of a rolling rover the client follows turn as far per metre
  as the host's do;
- a rover driven by the host and a rover driven by the client end at the same
  position on both peers;
- the client simulates the rover it drives itself, so its copy does not trail
  the host's by the playback delay, its copy holds still once the rover
  rests, and a parked rover rests where the host has it;
- a client that freezes for a moment while it holds the throttle is not left
  behind the host;
- a rover its driver leaves is parked on both peers, and a client that takes it
  back with the throttle alone knows that its brake is still on;
- an input the client sends before the host has confirmed its control is refused
  with that reason, or acts; it is never accepted and lost;
- a loose rock the client's rover pushes gives way on the client as it does on
  the host: the rover comes no closer to the rock's centre than on the host,
  both peers have the rover at the same place afterwards, and the client then
  follows the rolling rock again;
- a capture on the host holds the client's committed writes;
- a rover held by one peer cannot be taken by the other, and the client is
  told when the host refuses its request;
- a pause from the host and a resume from the client reach both peers, and the
  paused client shows a moving rover where the host stopped it;
- a rate change and a pause from the client reach both peers;
- while the host simulates slower than real time, the client keeps its pace: it
  says that the host is slow, the rover it drives stays near the host's and is
  not pulled back, and both return to real time together;
- a client that falls silent loses its rover after the silence time of the
  host's settings file, before its connection times out;
- a rover the host pauses while the client drives it is shown as paused on the
  client with the host's reason, holds there where the host has it however the
  client drives, and is shown as paused to a client that joins later;
- a joint that breaks on the host is broken on a connected client and on one
  that joins later, however it was simulated there;
- a program that changes to another of its models on the host does so on a
  connected client and on one that joins later; a client's own choice, its pin
  and its unpin are decided by the host, which tells it why it refuses one;
- a client that exits gives its rover back at once;
- a client that joins while the host is paused shows every rover where the
  host has it;
- a headless host refuses to start with a Twin without a UUID; one that opens
  such a Twin reports it as an error, and a client that is already connected
  receives the scene once `AddTwinUuid` has added the UUID;
- a client with another netcode key is not admitted (the negative fixture).

Build first: `cargo build -p lunco-luncosim-server`.
"""
from __future__ import annotations

import argparse
import contextlib
import json
import math
import os
import shutil
import signal
import subprocess
import socket
import sys
import time

os.environ.setdefault("LUNCOSIM_BIN", "target/debug/luncosim-server")

from runtime import ROOT, ProductionSession, get_json, port_is_open, wait_for_ready  # noqa: E402

TWIN = ROOT / "assets" / "scenes" / "luncosim"
WORK = ROOT / "target" / "network-session-test"
# A scene in which a thrown body tears another off its tether.
BREAKING_SCENE = ROOT / "assets" / "scenes" / "tests" / "structural_limits.usda"
BREAKING_TWIN_MANIFEST = """name = "Network session gate: breaking joint"
version = "0.1.0"
uuid = "3b0f6c0e-52f1-4f0c-9d0e-6a1b7f2c9e14"

[usd]
default_scene = "structural_limits.usda"
"""
MODELS_SCENE = ROOT / "assets" / "scenes" / "tests" / "program_models.usda"
MODELS_TWIN_MANIFEST = """name = "Network session gate: program models"
version = "0.1.0"
uuid = "a41e7a52-0f0b-4f0e-8f5c-2f6f0f5d7c31"

[usd]
default_scene = "program_models.usda"
"""
HOST_ROVER = "Scout"
CLIENT_ROVER = "Comet"
SCRIPTED_ROVER = "Miner"
# A loose sphere, which the host puts this far ahead of the client's rover.
PUSHED_ROCK = "Sample3"
ROCK_AHEAD_M = 3.6
ROCK_PUSHED_M = 0.5
# How much closer the client's rover may come to the centre of the rock it
# pushes than the host's does. A rock that is held back on the client while the
# rover pushes it is 25 to 70 mm inside the rover.
ROCK_INSIDE_M = 0.010
# Positions agree to this distance at the moment the rover rests on both peers.
# The client's prediction is corrected to within 3 mm of the host's at rest:
# 0.8 to 2.2 mm are measured.
POSE_TOLERANCE_M = 0.005
DRIVE_DISTANCE_M = 2.0
# A rover the client only plays back trails the host by the playback delay,
# about half a metre at this speed. One the client simulates itself does not.
OWN_ROVER_LAG_M = 0.15
# How long the driving client is frozen: longer than its virtual clock makes up
# for (0.25 s), shorter than any silence time after which the host takes the rover.
CLIENT_FREEZE_S = 0.7
# How far behind the host the client may be this long after the freeze: two
# steps, against the 0.4 s it lost.
FREEZE_RECOVERY_S = 0.5
FREEZE_LAG_S = 0.035
# A rover its driver has parked rests this close to the host's copy, this long
# after it stopped (the client predicts it for four seconds after it comes to rest).
PARKED_POSE_TOLERANCE_M = 0.005
PARKED_AFTER_S = 6.0
# Fastest the rover a client drove may move on that client once the host has
# it at rest, over this time: a correction towards the host's position stays.
OWN_ROVER_REST_SPEED_MPS = 0.001
OWN_ROVER_REST_WATCH_S = 2.0
# A paused client shows a rover within this distance of where the host stopped it.
PAUSED_POSE_TOLERANCE_M = 0.002
# Furthest a rover at rest may be from the host's position at any moment.
RESTING_POSE_TOLERANCE_M = 0.002
# Longer than the host's refresh period of an unchanged pose.
RESTING_WATCH_S = 5.0
# Every body of a rover the client follows is this close to the host's, and
# moves no faster than this on the client, which does not solve the joints of a
# rover it follows: 0.0 to 0.7 mm are measured, and up to 6 mm/s while a rover
# the host just stopped settles. A suspension the client solves again sits 20
# to 30 mm from the host's and moves at 0.5 m/s.
LINK_POSE_TOLERANCE_M = 0.002
LINK_REST_SPEED_MPS = 0.05
# How long the wheels of a rolling rover are watched, the least they must turn on
# the host in that time, and how far the client's turn per metre may differ from
# the host's, as a fraction: 0.1 to 3.4 % are measured.
WHEEL_WATCH_S = 3.0
WHEEL_TURN_MIN_RAD = 1.0
WHEEL_TURN_TOLERANCE = 0.06
# A followed chassis at rest is turned as the host's is, because a takeover
# starts the client's own simulation from that rotation: 0.00 mrad is measured.
# A rotation quantized on the wire is up to 2 mrad off, which turns a 9 m drive
# 40 mm to the side. A rover that still settles after a stop is shown about one
# snapshot period late and is up to 0.3 mrad off meanwhile.
RESTING_CHASSIS_ROTATION_TOLERANCE_RAD = 1.0e-4
# The host frees a silent client's rover after the `control_silence_secs` of its
# settings file, set here to another value than the default 1.5 s, and an exited
# client's rover at once. Its transport gives a connection up after 5 s.
HOST_CONTROL_SILENCE_S = 2.5
# The host counts the silence from the client's last frame. A client that holds
# an input resends it every `control_resend_secs`, 0.1 s by default, so its last
# frame is up to that old when the gate freezes the client.
CLIENT_CONTROL_RESEND_S = 0.1
SILENCE_RELEASE_LIMIT_S = 4.0
EXIT_RELEASE_LIMIT_S = 2.0
# The gate slows the host below this share of real time. The client may then be
# this much simulated time ahead of the host with the rover it drives, and may
# not be pulled back further than this between two looks at it.
SLOW_HOST_SHARE = 0.6
SLOW_HOST_WATCH_S = 8.0
SLOW_HOST_LEAD_S = 0.5
SLOW_HOST_SETBACK_M = 0.10
OTHER_NETCODE_KEY = "5a" * 32
# The host pauses the client's rover for this reason. Its copy on the client
# stays this close to the host's while the client goes on driving it.
PAUSE_REASON = {"condition": "gate-pause", "detail": "paused by the network session gate"}
PAUSED_ROVER_TOLERANCE_M = 0.005
PAUSED_ROVER_WATCH_S = 2.0


def execute(session: ProductionSession, command: str, /, **params):
    result = session.post({"type": "ExecuteCommand", "command": command, "params": params})
    if result.get("error"):
        raise RuntimeError(f"{command} on port {session.port}: {result}")
    return result.get("data", {})


def network(session: ProductionSession) -> dict:
    return execute(session, "NetworkStatus")


def wait_until(what: str, check, timeout_s: float, interval_s: float = 0.2):
    deadline = time.monotonic() + timeout_s
    last = None
    while time.monotonic() < deadline:
        last = check()
        if last:
            return last
        time.sleep(interval_s)
    raise RuntimeError(f"timed out after {timeout_s:g}s waiting for {what}; last: {last}")


def require_healthy(session: ProductionSession, peer: str) -> None:
    ready = get_json(session.port, "/api/ready")["data"]
    if ready.get("ready") is not True or ready.get("faulted") is not False:
        raise RuntimeError(f"{peer} is not ready and fault-free: {ready}")


def entity_id(session: ProductionSession, name: str, kind: str) -> int:
    entities = session.post({"type": "ListEntities"})["data"]["entities"]
    matches = [e["api_id"] for e in entities if e.get("name") == name and e.get("type") == kind]
    if len(matches) != 1:
        raise RuntimeError(f"expected one {kind} named {name} on port {session.port}, found {matches}")
    return matches[0]


def rover_id(session: ProductionSession, name: str) -> int:
    return entity_id(session, name, "assembly")


def position(session: ProductionSession, entity: int) -> list[float]:
    return execute(session, "QueryEntity", id=entity)["position"]


def rotation_between(first: list[float], second: list[float]) -> float:
    """Angle in radians between two unit quaternions `(x, y, z, w)`."""
    ax, ay, az, aw = first
    bx, by, bz, bw = second
    # The vector part of the relative rotation is the sine of half the angle,
    # which keeps its precision for an angle near zero.
    vector = (
        aw * bx - ax * bw - ay * bz + az * by,
        aw * by + ax * bz - ay * bw - az * bx,
        aw * bz - ax * by + ay * bx - az * bw,
    )
    return 2.0 * math.asin(min(1.0, math.hypot(*vector)))


def drive(driver: ProductionSession, rover: int, producer: int, throttle: float, brake: float) -> None:
    execute(
        driver,
        "SetPorts",
        target=rover,
        writes=[["throttle", throttle], ["brake", brake]],
        producer_id=producer,
    )


def check_host_capture(host: ProductionSession, rover: int, session: int) -> None:
    """The host's capture holds the remote driver's committed writes, in order."""
    capture = execute(host, "ReadSessionInputStream")
    if capture["state"] != "recording":
        raise RuntimeError(f"the host capture is {capture['state']}: {capture.get('failure')}")
    remote = [record for record in capture["records"] if record["producer"]["kind"] == "network"]
    writes = [
        dict(record["payload"]["value"]["writes"])
        for record in remote
        if record["payload"]["kind"] == "port_input_writes"
    ]
    if {"throttle": 0.5, "brake": 0.0} not in writes or writes[-1] != {"throttle": 0.0, "brake": 1.0}:
        raise RuntimeError(f"the host capture does not hold the client's drive and brake: {writes}")
    if any(record["target"] != rover or record["producer"]["value"]["session_id"] != session for record in remote):
        raise RuntimeError(f"a remote record names another rover or session: {remote[0]}")
    print(f"  the host capture holds the client's {len(writes)} writes, the brake last")
    wait_until("the host capture to stop", lambda: stopped(host), 10)
    execute(host, "ClearSessionInputCapture")


def stopped(host: ProductionSession) -> bool:
    """Stop the capture. The host refuses while an admitted input still waits for its tick."""
    try:
        execute(host, "StopSessionInputCapture")
    except RuntimeError:
        return False
    return True


def settled_positions(host: ProductionSession, client: ProductionSession, rover: int):
    """Both peers' positions of `rover` once it rests on both."""

    def resting():
        before = position(host, rover), position(client, rover)
        time.sleep(0.5)
        after = position(host, rover), position(client, rover)
        moved = max(math.dist(a, b) for a, b in zip(before, after))
        return after if moved < 0.002 else None

    return wait_until("the rover to rest on both peers", resting, 30, interval_s=0)


def drive_and_compare(
    driver: ProductionSession, host: ProductionSession, client: ProductionSession,
    rover: int, producer: int, label: str,
) -> None:
    start = position(host, rover)
    drive(driver, rover, producer, 0.5, 0.0)
    wait_until(
        f"{label} to travel {DRIVE_DISTANCE_M:g} m on the host",
        lambda: math.dist(position(host, rover), start) > DRIVE_DISTANCE_M,
        30,
    )
    if driver is client:
        lags = []
        for _ in range(5):
            on_client = position(client, rover)
            lags.append(math.dist(position(host, rover), start) - math.dist(on_client, start))
        lag = sorted(lags)[len(lags) // 2]
        print(f"  {label}: the client's copy trails the host's by {lag * 1000:.0f} mm at speed")
        if lag > OWN_ROVER_LAG_M:
            raise RuntimeError(
                f"{label}: the client's copy trails the host's by {lag:.2f} m, "
                "so the client does not simulate the rover it drives"
            )
    drive(driver, rover, producer, 0.0, 1.0)
    on_host, on_client = settled_positions(host, client, rover)
    apart = math.dist(on_host, on_client)
    travelled = math.dist(on_host, start)
    print(f"  {label}: travelled {travelled:.2f} m, peers {apart * 1000:.1f} mm apart")
    if apart > POSE_TOLERANCE_M:
        raise RuntimeError(f"{label}: host {on_host} and client {on_client} are {apart:.3f} m apart")
    if driver is client:
        # The brake is still held and the client still simulates the rover.
        speeds = []
        until = time.monotonic() + OWN_ROVER_REST_WATCH_S
        while time.monotonic() < until:
            speeds.append(math.hypot(*execute(client, "QueryPhysicsState", id=rover)["linear_velocity_mps"]))
            time.sleep(0.05)
        creep = sorted(speeds)[len(speeds) // 2]
        print(f"  {label}: at rest the client's copy moves at {creep * 1000:.2f} mm/s")
        if creep > OWN_ROVER_REST_SPEED_MPS:
            raise RuntimeError(
                f"{label}: at rest the client's copy moves at {creep * 1000:.1f} mm/s, "
                "so it does not keep the host's correction"
            )
        # The parked rover goes back to following the host.
        time.sleep(PARKED_AFTER_S)
        parked = math.dist(position(host, rover), position(client, rover))
        print(f"  {label}: parked, peers {parked * 1000:.1f} mm apart")
        if parked > PARKED_POSE_TOLERANCE_M:
            raise RuntimeError(f"{label}: the parked rover stays {parked:.3f} m from where the host has it")


def freeze_while_driving(host: ProductionSession, client: ProductionSession, rover: int, producer: int) -> None:
    """The client freezes with the throttle held and catches up with the host."""
    # Back the way the rover came.
    drive(client, rover, producer, -0.35, 0.0)
    time.sleep(1.0)
    client.process.send_signal(signal.SIGSTOP)
    time.sleep(CLIENT_FREEZE_S)
    client.process.send_signal(signal.SIGCONT)
    time.sleep(FREEZE_RECOVERY_S)
    behind = []
    for _ in range(5):
        on_client = position(client, rover)
        velocity = execute(host, "QueryPhysicsState", id=rover)["linear_velocity_mps"]
        on_host = position(host, rover)
        speed = math.hypot(*velocity)
        if speed < 0.3:
            raise RuntimeError(f"the rover only moves at {speed:.2f} m/s after the freeze")
        behind.append(sum((h - c) * v for h, c, v in zip(on_host, on_client, velocity)) / speed**2)
    lag = sorted(behind)[len(behind) // 2]
    drive(client, rover, producer, 0.0, 1.0)
    print(f"  client frozen for {CLIENT_FREEZE_S:g} s at speed: its copy is then {lag * 1000:.0f} ms behind the host's")
    if lag > FREEZE_LAG_S:
        raise RuntimeError(f"a client that froze stays {lag:.2f} s behind the host while it drives")
    on_host, on_client = settled_positions(host, client, rover)
    if math.dist(on_host, on_client) > POSE_TOLERANCE_M:
        raise RuntimeError(f"after the freeze the rover rests at {on_host} on the host and {on_client} on the client")


@contextlib.contextmanager
def slowed(session: ProductionSession, enough):
    """Give a peer too little of one processor, until `enough` says it is slow."""
    pid = session.process.pid
    everywhere = os.sched_getaffinity(pid)
    core = max(everywhere)

    def pin(cores) -> None:
        for thread in os.listdir(f"/proc/{pid}/task"):
            with contextlib.suppress(ProcessLookupError):
                os.sched_setaffinity(int(thread), cores)

    rivals = []
    try:
        pin({core})
        deadline = time.monotonic() + 40
        while not enough():
            if time.monotonic() > deadline:
                raise RuntimeError(f"the host keeps up beside {len(rivals)} busy processes on its processor")
            rivals.append(subprocess.Popen(
                [sys.executable, "-c", f"import os\nos.sched_setaffinity(0, {{{core}}})\nwhile True: pass"]))
            time.sleep(2.5)
        yield len(rivals)
    finally:
        for rival in rivals:
            rival.kill()
            rival.wait()
        pin(everywhere)


def drive_on_slow_host(host: ProductionSession, client: ProductionSession, rover: int, producer: int) -> None:
    """The client keeps the pace of a host that cannot keep real time."""
    share = lambda: network(client)["host_rate_share"]  # noqa: E731
    if share() is not None:
        raise RuntimeError(f"the client calls a host that keeps up slow: {share()}")
    with slowed(host, lambda: (share() or 1.0) < SLOW_HOST_SHARE) as rivals:
        print(f"  the host shares its processor with {rivals} busy processes; the client reports {share():.2f}x")
        # The pace settles within a few seconds of the change.
        time.sleep(4.0)
        drive(client, rover, producer, 0.3, 0.0)
        leads, setback, last, shares = [], 0.0, position(client, rover), []
        until = time.monotonic() + SLOW_HOST_WATCH_S
        while time.monotonic() < until:
            time.sleep(0.1)
            before = position(host, rover)
            here = position(client, rover)
            after = position(host, rover)
            velocity = execute(client, "QueryPhysicsState", id=rover)["linear_velocity_mps"]
            speed = math.hypot(*velocity)
            if speed > 0.2:
                along = [value / speed for value in velocity]
                there = [(a + b) / 2 for a, b in zip(before, after)]
                leads.append(sum((c - h) * v for c, h, v in zip(here, there, along)) / speed)
                setback = max(setback, sum((b - a) * v for a, b, v in zip(here, last, along)))
            last = here
            shares.append(share() or 1.0)
        drive(client, rover, producer, 0.0, 1.0)
        if len(leads) < 5:
            raise RuntimeError("the client's rover did not move on the slow host")
        lead = sorted(leads)[len(leads) // 2]
        print(f"  the client's rover is {lead * 1000:.0f} ms (at most {max(leads) * 1000:.0f} ms) ahead of a host at "
              f"{sum(shares) / len(shares):.2f}x and pulled back by {setback * 1000:.0f} mm at most")
        if lead > SLOW_HOST_LEAD_S or setback > SLOW_HOST_SETBACK_M:
            raise RuntimeError("the client does not keep the pace of its slow host")
    wait_until("the client to see the host keep up again", lambda: share() is None, 20)
    on_host, on_client = settled_positions(host, client, rover)
    print(f"  the host keeps up again; the parked rover is {math.dist(on_host, on_client) * 1000:.1f} mm apart")
    if math.dist(on_host, on_client) > POSE_TOLERANCE_M:
        raise RuntimeError("the peers have the rover at different places after the host was slow")


def command_inputs(session: ProductionSession, rover: int) -> dict[str, float]:
    """The command inputs of a rover, without the ports of its controller."""
    ports = execute(session, "ReadPorts", api_id=rover, port_names=["throttle", "brake"], direction="in")["ports"]
    return {port["name"]: port["value"] for port in ports if port["metadata"]["source"] == "input surface"}


def leave_and_retake(host: ProductionSession, client: ProductionSession, rover: int, producer: int) -> None:
    """The host parks a rover its driver leaves; the client knows its brake is on."""
    drive(client, rover, producer, 0.3, 0.0)
    time.sleep(1.0)
    execute(client, "ReleaseControlClaim", target=rover)
    parked = {"throttle": 0.0, "brake": 1.0}
    for peer, session in (("host", host), ("client", client)):
        wait_until(f"the rover its driver left to be parked on the {peer}",
                   lambda: command_inputs(session, rover) == parked, 5)
    settled_positions(host, client, rover)
    execute(client, "AcquireControl", target=rover, bind_camera=False)
    time.sleep(0.5)
    before = position(client, rover)
    execute(client, "SetPorts", target=rover, writes=[["throttle", 0.3]], producer_id=producer)
    wait_until("the host to have the throttle", lambda: command_inputs(host, rover)["throttle"] == 0.3, 5)
    furthest = 0.0
    until = time.monotonic() + 1.5
    while time.monotonic() < until:
        furthest = max(furthest, math.dist(before, position(client, rover)))
    on_client = command_inputs(client, rover)
    print(f"  retaken with the throttle only: brake {on_client['brake']:g}, the client moves it {furthest * 1000:.1f} mm")
    if on_client != {"throttle": 0.3, "brake": 1.0} or furthest > POSE_TOLERANCE_M:
        raise RuntimeError(f"the client drives a rover whose brake the host holds: {on_client}, {furthest:.3f} m")
    drive(client, rover, producer, 0.0, 1.0)


def distance_between(session: ProductionSession, rover: int, rock: int) -> float:
    """Distance of the two bodies' origins at one simulation tick."""
    names = ["position_x", "position_y", "position_z"]
    batch = execute(
        session, "ReadPortsBatch",
        targets=[{"api_id": body, "port_names": names} for body in (rover, rock)],
    )
    places = {
        entity["api_id"]: [port["value"] for name in names for port in entity["ports"] if port["name"] == name]
        for entity in batch["entities"]
    }
    if any(len(place) != 3 for place in places.values()) or len(places) != 2:
        raise RuntimeError(f"no position of the rover and the rock at one tick: {batch}")
    return math.dist(places[rover], places[rock])


def push_and_compare(host: ProductionSession, client: ProductionSession, rover: int, rock: int, producer: int) -> None:
    """The client's rover pushes a loose rock on both peers."""
    pose = execute(host, "QueryEntity", id=rover)
    x, y, z, w = pose["rotation"]
    # The rover's forward axis is its local -Z.
    forward = (-2 * (x * z + w * y), -(1 - 2 * (x * x + y * y)))
    level = math.hypot(*forward)
    ahead = [
        pose["position"][0] + forward[0] / level * ROCK_AHEAD_M,
        position(host, rock)[1],
        pose["position"][2] + forward[1] / level * ROCK_AHEAD_M,
    ]
    execute(host, "TransformEntity", entity_id=rock, translation=ahead, rotation=[0.0, 0.0, 0.0, 1.0])
    start = wait_until(
        "the rock to rest ahead of the rover on both peers",
        lambda: position(host, rock) if math.dist(position(host, rock), position(client, rock)) < 0.002
        and math.dist(position(host, rock), ahead) < 0.05 else None,
        15,
    )
    closest = {"host": math.inf, "client": math.inf}
    drive(client, rover, producer, 0.5, 0.0)

    def pushed() -> bool:
        for name, peer in (("host", host), ("client", client)):
            closest[name] = min(closest[name], distance_between(peer, rover, rock))
        return math.dist(position(host, rock), start) > ROCK_PUSHED_M

    wait_until("the client's rover to push the rock on the host", pushed, 20, interval_s=0)
    drive(client, rover, producer, 0.0, 1.0)
    inside = closest["host"] - closest["client"]
    print(f"  pushed rock: the client's rover comes {inside * 1000:+.1f} mm closer to it than the host's")
    if inside > ROCK_INSIDE_M:
        raise RuntimeError(f"the rock resists the client's rover, which is {inside:.3f} m further into it than on the host")
    on_host, on_client = settled_positions(host, client, rover)
    apart = math.dist(on_host, on_client)
    print(f"  pushed rock: the rover rests {apart * 1000:.1f} mm apart on the peers")
    if apart > POSE_TOLERANCE_M:
        raise RuntimeError(f"after the push the rover rests {apart:.3f} m apart on the peers")
    wait_until(
        "the client to follow the rock again",
        lambda: execute(client, "QueryPhysicsState", id=rock)["body_mode"] == "kinematic",
        PARKED_AFTER_S,
    )


def pause_reason(session: ProductionSession, rover: int) -> dict | None:
    return execute(session, "QueryPhysicsState", id=rover)["simulation_object_pause_reason"]


def pause_driven_rover(host: ProductionSession, client: ProductionSession, rover: int, producer: int) -> None:
    """The host pauses the rover the client drives."""
    drive(client, rover, producer, 0.2, 0.0)
    wait_until("the client-driven rover to move on the host", lambda: not is_frozen(host, rover), 15, 0)

    def paused() -> bool:
        # The host refuses while one of the rover's models finishes a step.
        try:
            execute(host, "PauseSimulationObject", target=rover, **PAUSE_REASON)
        except RuntimeError:
            return False
        return pause_reason(host, rover) == PAUSE_REASON

    wait_until("the host to pause the rover", paused, 15, 0.05)
    wait_until("the client to show the rover as paused", lambda: pause_reason(client, rover) == PAUSE_REASON, 5)
    drive(client, rover, producer, 0.5, 0.0)

    def stands() -> bool:
        # The copy passes the host's position once on its way from the predicted
        # to the played-back motion, so one match is not enough.
        for _ in range(2):
            if math.dist(position(host, rover), position(client, rover)) > PAUSED_ROVER_TOLERANCE_M:
                return False
            time.sleep(0.3)
        return True

    wait_until("the paused rover to stand on the client where the host has it", stands, 5)
    furthest = 0.0
    until = time.monotonic() + PAUSED_ROVER_WATCH_S
    while time.monotonic() < until:
        furthest = max(furthest, math.dist(position(host, rover), position(client, rover)))
    print(f"  the client shows the paused rover {furthest * 1000:.1f} mm from the host's while it goes on driving")
    if furthest > PAUSED_ROVER_TOLERANCE_M:
        raise RuntimeError(f"the client moves a rover the host has paused by {furthest:.3f} m")


def rover_bodies(session: ProductionSession, rover: int) -> dict[str, int]:
    """The rigid bodies of a rover by USD path: its chassis and every link below it."""
    root = execute(session, "QueryEntity", id=rover)["usd_prim_path"]
    bodies = {}
    for entity in session.post({"type": "ListEntities"})["data"]["entities"]:
        if entity.get("type") == "untyped":
            continue
        state = execute(session, "QueryPhysicsState", id=entity["api_id"])
        path = state.get("usd_prim_path") or ""
        if state.get("body_mode") and (path == root or path.startswith(root + "/")):
            bodies[path] = entity["api_id"]
    if len(bodies) < 2:
        raise RuntimeError(f"{root} has no jointed links: {bodies}")
    return bodies


def check_followed_bodies(
    host: ProductionSession,
    client: ProductionSession,
    bodies: dict[str, int],
    label: str,
    resting: bool = False,
) -> None:
    """Every body of a rover the client follows is where the host has it.

    `resting` says the rover has not moved since the session began, so its
    chassis must also be turned exactly as the host's.
    """
    apart, speed = {}, {}
    for path, body in bodies.items():
        state = execute(client, "QueryPhysicsState", id=body)
        if state.get("usd_prim_path") != path or state.get("body_mode") != "kinematic":
            raise RuntimeError(f"{label}: the client does not follow {path}: {state}")
        apart[path] = math.dist(position(host, body), position(client, body))
        speed[path] = math.hypot(*state["linear_velocity_mps"])
    furthest, fastest = max(apart, key=apart.get), max(speed, key=speed.get)
    chassis = bodies[min(bodies, key=len)]
    turned = rotation_between(
        execute(host, "QueryEntity", id=chassis)["rotation"],
        execute(client, "QueryEntity", id=chassis)["rotation"],
    )
    print(
        f"  {label}: {len(bodies)} bodies at most {apart[furthest] * 1000:.1f} mm from the host's, "
        f"moving at most {speed[fastest] * 1000:.1f} mm/s, the chassis turned {turned * 1000:.2f} mrad"
    )
    if resting and turned > RESTING_CHASSIS_ROTATION_TOLERANCE_RAD:
        raise RuntimeError(
            f"{label}: the chassis is turned {turned * 1000:.2f} mrad from the host's"
        )
    if apart[furthest] > LINK_POSE_TOLERANCE_M:
        raise RuntimeError(
            f"{label}: {furthest} is {apart[furthest] * 1000:.1f} mm from where the host has it"
        )
    if speed[fastest] > LINK_REST_SPEED_MPS:
        raise RuntimeError(
            f"{label}: the client's solver moves {fastest} at {speed[fastest] * 1000:.0f} mm/s"
        )


def check_followed_wheels_turn(host: ProductionSession, client: ProductionSession, bodies: dict[str, int]) -> None:
    """The wheels of a rolling rover the client follows turn as far per metre as the host's.

    The window draws a wheel from its body's pose, so the body itself has to turn.
    The client shows the host a moment late, so over the same time a rover that
    speeds up has turned its wheels less there. Per metre travelled it has not.
    """
    wheels = {path: body for path, body in bodies.items() if path.rsplit("/", 1)[-1].startswith("Wheel_")}
    if not wheels:
        raise RuntimeError(f"no wheel bodies in {sorted(bodies)}")
    peers = {"host": host, "client": client}

    def poses() -> dict[tuple[str, str], dict]:
        return {
            (peer, path): execute(session, "QueryEntity", id=body)
            for path, body in wheels.items()
            for peer, session in peers.items()
        }

    turned = dict.fromkeys(((peer, path) for path in wheels for peer in peers), 0.0)
    travelled = dict(turned)
    before = poses()
    end = time.monotonic() + WHEEL_WATCH_S
    while time.monotonic() < end:
        now = poses()
        for key in turned:
            turned[key] += rotation_between(before[key]["rotation"], now[key]["rotation"])
            travelled[key] += math.dist(before[key]["position"], now[key]["position"])
        before = now
    for path in wheels:
        if turned["host", path] < WHEEL_TURN_MIN_RAD:
            raise RuntimeError(f"{path} does not roll on the host, so this check proves nothing")
        if travelled["client", path] == 0.0:
            raise RuntimeError(f"{path} does not move on the client")
        on_host, on_client = (turned[peer, path] / travelled[peer, path] for peer in peers)
        print(f"  {path} turns {on_host:.3f} rad/m on the host and {on_client:.3f} rad/m on the client")
        if abs(on_client - on_host) > WHEEL_TURN_TOLERANCE * on_host:
            raise RuntimeError(f"{path} turns {on_client:.3f} rad/m on the client, {on_host:.3f} rad/m on the host")


def is_frozen(session: ProductionSession, rover: int) -> bool:
    before = position(session, rover)
    time.sleep(1.0)
    return math.dist(before, position(session, rover)) < 0.001


def resting_gap(host: ProductionSession, client: ProductionSession, rovers) -> float:
    """Furthest any of `rovers` gets from the host's position while watched."""
    furthest = 0.0
    until = time.monotonic() + RESTING_WATCH_S
    while time.monotonic() < until:
        furthest = max(furthest, *(math.dist(position(host, rover), position(client, rover)) for rover in rovers))
        time.sleep(0.2)
    return furthest


def requested_rate(session: ProductionSession) -> float:
    return execute(session, "SimulationTimingProfile")["transport"]["requested_rate"]


def peer_env(name: str, settings: dict | None = None, **extra: str) -> dict[str, str]:
    """This run's environment for one peer, with a configuration of its own."""
    config = WORK / f"{name}-config"
    shutil.rmtree(config, ignore_errors=True)
    config.mkdir(parents=True)
    if settings is not None:
        (config / "settings.json").write_text(json.dumps(settings), encoding="utf-8")
    return {**os.environ, "LUNCOSIM_CONFIG": str(config), "LUNCO_PEER_ID": f"session-test-{name}", **extra}


def require_free(port: int, kind: socket.SocketKind) -> None:
    with socket.socket(socket.AF_INET, kind) as probe:
        probe.bind(("127.0.0.1", port))


def check_breaking_joint(host_api: int, client_api: int, session_port: int, asset_port: int) -> None:
    """A joint breaks on a host with a connected client, then another client joins."""
    twin = WORK / "breaking-twin"
    shutil.rmtree(twin, ignore_errors=True)
    twin.mkdir(parents=True)
    shutil.copy(BREAKING_SCENE, twin)
    (twin / "twin.toml").write_text(BREAKING_TWIN_MANIFEST, encoding="utf-8")
    cache = WORK / "breaking-client-cache"
    shutil.rmtree(cache, ignore_errors=True)
    cache.mkdir(parents=True)

    def broken(session: ProductionSession) -> bool:
        tether = entity_id(session, "Tether", "untyped")
        return execute(session, "QueryPhysicsState", id=tether)["physics_object_paused"]

    def client(name: str) -> ProductionSession:
        return ProductionSession(
            client_api,
            extra_args=["--no-load-default-scene", "--connect", f"127.0.0.1:{session_port}"],
            log_path=WORK / f"{name}.log",
            env=peer_env("client", LUNCOSIM_CACHE=str(cache)),
        )

    def check(host: ProductionSession, peer: ProductionSession, label: str) -> None:
        wait_until(f"the {label} to admit the host's scene", lambda: network(peer)["scene_admitted"], 60)
        wait_for_ready(client_api)
        wait_until("the joint to break on the host", lambda: broken(host), 20)
        wait_until(f"the joint to break on the {label}", lambda: broken(peer), 5)
        require_healthy(peer, label)
        print(f"  the joint that broke on the host is broken on the {label}")

    with ProductionSession(
        host_api,
        extra_args=["--host", str(session_port)],
        log_path=WORK / "breaking-host.log",
        env=peer_env("host", LUNCO_ASSET_PORT=str(asset_port)),
    ) as host:
        with client("breaking-client") as connected:
            wait_until("the client to connect", lambda: network(host)["peers"] == 1, 30)
            execute(host, "OpenTwin", path=str(twin))
            check(host, connected, "connected client")
        wait_until("the client to leave", lambda: network(host)["peers"] == 0, 15)
        with client("breaking-late-client") as late:
            check(host, late, "late client")


def check_program_models(host_api: int, client_api: int, session_port: int, asset_port: int) -> None:
    """A battery changes its model on the host, by the host's and a client's choice."""
    twin = WORK / "models-twin"
    shutil.rmtree(twin, ignore_errors=True)
    twin.mkdir(parents=True)
    shutil.copy(MODELS_SCENE, twin)
    (twin / "twin.toml").write_text(MODELS_TWIN_MANIFEST, encoding="utf-8")
    cache = WORK / "models-client-cache"
    shutil.rmtree(cache, ignore_errors=True)
    cache.mkdir(parents=True)

    def battery(session: ProductionSession) -> int:
        entities = session.post({"type": "ListEntities"})["data"]["entities"]
        return next(e["api_id"] for e in entities if e.get("name") == "Battery")

    def runs(session: ProductionSession, model: str, pinned: bool) -> bool:
        now = execute(session, "ProgramModels", api_id=battery(session))
        return now["running"] == model and now["pinned"] == pinned and now["selected"] is None

    def both_run(host: ProductionSession, peer: ProductionSession, model: str, pinned: bool, label: str) -> None:
        wait_until(f"{model} on the host", lambda: runs(host, model, pinned), 10)
        wait_until(f"{model} on the {label}", lambda: runs(peer, model, pinned), 10)
        require_healthy(host, "host")
        require_healthy(peer, label)

    def client(name: str) -> ProductionSession:
        return ProductionSession(
            client_api,
            extra_args=["--no-load-default-scene", "--connect", f"127.0.0.1:{session_port}"],
            log_path=WORK / f"{name}.log",
            env=peer_env("client", LUNCOSIM_CACHE=str(cache)),
        )

    def keeps_running(peer: ProductionSession, label: str) -> None:
        def clock() -> float:
            entities = execute(peer, "CosimStatus")["entities"]
            return next(e["modelica_current_time"] for e in entities if e["name"] == "/World/Battery")
        before = clock()
        wait_until(f"the changed model to run on the {label}", lambda: clock() > before + 0.5, 10)

    with ProductionSession(
        host_api,
        extra_args=["--twin", str(twin), "--host", str(session_port)],
        log_path=WORK / "models-host.log",
        env=peer_env("host", LUNCO_ASSET_PORT=str(asset_port)),
    ) as host:
        with client("models-client") as peer:
            wait_until("the client to admit the host's scene", lambda: network(peer)["scene_admitted"], 60)
            wait_for_ready(client_api)
            # The scene's own scenario has run when its last refusal is over.
            wait_until("the scenario to end", lambda: get_json(host_api, "/api/ready")["data"]["ready"]
                       and "PROGRAM MODELS: PASS" in (WORK / "models-host.log").read_text(errors="replace"), 60)
            both_run(host, peer, "Detailed", False, "client")
            execute(host, "SelectProgramModel", target=battery(host), model="Simple", pin=False)
            both_run(host, peer, "Simple", False, "client")
            keeps_running(peer, "client")
            print("  a change on the host reaches the client")
            execute(peer, "SelectProgramModel", target=battery(peer), model="Detailed", pin=True)
            both_run(host, peer, "Detailed", True, "client")
            execute(peer, "SelectProgramModel", target=battery(peer), model="Simple", pin=False)
            wait_until("the refusal to reach the client", lambda: "pinned to `Detailed`" in
                       (WORK / "models-client.log").read_text(errors="replace"), 10)
            both_run(host, peer, "Detailed", True, "client")
            print("  a client's pinned choice holds on both peers, and its later request is refused")
            execute(peer, "UnpinProgramModel", target=battery(peer))
            both_run(host, peer, "Detailed", False, "client")
            execute(peer, "SelectProgramModel", target=battery(peer), model="Simple", pin=True)
            both_run(host, peer, "Simple", True, "client")
        wait_until("the client to leave", lambda: network(host)["peers"] == 0, 15)
        with client("models-late-client") as late:
            wait_until("the late client to admit the scene", lambda: network(late)["scene_admitted"], 60)
            wait_for_ready(client_api)
            both_run(host, late, "Simple", True, "late client")
            keeps_running(late, "late client")
            print("  a client that joins later runs the host's model")


def check_twin_without_uuid(host_api: int, client_api: int, session_port: int, asset_port: int) -> None:
    """A Twin without a UUID is refused, reported, and hosted once it has one."""
    twin = WORK / "no-uuid-twin"
    shutil.rmtree(twin, ignore_errors=True)
    twin.mkdir(parents=True)
    shutil.copy(BREAKING_SCENE, twin)
    manifest = "".join(line for line in BREAKING_TWIN_MANIFEST.splitlines(keepends=True)
                       if not line.startswith("uuid"))
    (twin / "twin.toml").write_text(manifest, encoding="utf-8")
    refused = subprocess.run(
        [os.environ["LUNCOSIM_BIN"], "--twin", str(twin), "--host", str(session_port)],
        cwd=ROOT, env=peer_env("host"), capture_output=True, text=True, timeout=60, check=False,
    )
    if refused.returncode != 1 or "has no UUID" not in refused.stderr:
        raise RuntimeError(f"a host with a Twin without a UUID: exit {refused.returncode}, {refused.stderr!r}")
    print("  the headless host refuses to start with it")

    def finding(session: ProductionSession) -> list[str]:
        findings = execute(session, "GetDiagnostics", scope="runtime")["diagnostics"]
        return [entry["severity"] for entry in findings if entry["code"] == "twin-uuid-missing"]

    cache = WORK / "no-uuid-client-cache"
    shutil.rmtree(cache, ignore_errors=True)
    cache.mkdir(parents=True)
    with ProductionSession(
        host_api, extra_args=["--host", str(session_port)], log_path=WORK / "host-no-uuid.log",
        env=peer_env("host", LUNCO_ASSET_PORT=str(asset_port)), require_readiness=False,
    ) as host, ProductionSession(
        client_api, extra_args=["--no-load-default-scene", "--connect", f"127.0.0.1:{session_port}"],
        log_path=WORK / "client-no-uuid.log", env=peer_env("client", LUNCOSIM_CACHE=str(cache)),
        require_readiness=False,
    ) as client:
        wait_until("the client to connect",
                   lambda: port_is_open(host_api) and port_is_open(client_api) and network(client)["connected"], 60)
        execute(host, "OpenTwin", path=str(twin))
        wait_until("the host to report the missing UUID as an error", lambda: finding(host) == ["error"], 30)
        if "no UUID" not in network(host)["last_error"] or network(client)["scene_admitted"]:
            raise RuntimeError(f"a Twin without a UUID is hosted: {network(host)} / {network(client)}")
        execute(host, "AddTwinUuid")
        wait_until("the connected client to admit the scene", lambda: network(client)["scene_admitted"], 60)
        wait_until("the host to withdraw the error",
                   lambda: not finding(host) and not network(host)["last_error"], 10)
    added = (twin / "twin.toml").read_text(encoding="utf-8")
    if "".join(line for line in added.splitlines(keepends=True) if not line.startswith("uuid")) != manifest:
        raise RuntimeError(f"AddTwinUuid changed more than the UUID: {added}")
    print("  reported as an error; the connected client has the scene once the UUID is added")


def early_input_is_refused(client: ProductionSession, rover: int, producer: int) -> None:
    """An input sent before the host has confirmed the control it needs is refused, not lost."""
    answers = []
    for attempt in range(5):
        execute(client, "AcquireControl", target=rover, bind_camera=False)
        try:
            execute(client, "SetPorts", target=rover, writes=[["brake", 0.0], ["throttle", 0.2]], producer_id=producer)
            refused = False
        except RuntimeError as error:
            if "has not confirmed" not in str(error):
                raise RuntimeError("an early input was refused for another reason") from error
            refused = True
        if not refused:
            wait_until("the accepted input to act on the client",
                       lambda: command_inputs(client, rover)["throttle"] == 0.2, 2)
        answers.append("refused" if refused else "acts")
        execute(client, "ReleaseControlClaim", target=rover)
        time.sleep(0.7)
    print(f"  an input sent at once after the request for control: {', '.join(answers)}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=4621,
                        help="host API port; the next three ports serve the client API, the session and the scene files")
    args = parser.parse_args()
    host_api, client_api, session_port, asset_port = (args.port + offset for offset in range(4))
    require_free(session_port, socket.SOCK_DGRAM)
    require_free(asset_port, socket.SOCK_STREAM)

    # A cold scene cache for the client, so every run downloads the Twin.
    client_cache = WORK / "client-cache"
    shutil.rmtree(client_cache, ignore_errors=True)
    client_cache.mkdir(parents=True)

    host_session = ProductionSession(
        host_api,
        extra_args=["--twin", str(TWIN), "--host", str(session_port)],
        log_path=WORK / "host.log",
        env=peer_env(
            "host",
            settings={"network_timing": {"control_silence_secs": HOST_CONTROL_SILENCE_S}},
            LUNCO_ASSET_PORT=str(asset_port),
        ),
    )
    client_args = ["--no-load-default-scene", "--connect", f"127.0.0.1:{session_port}"]
    with host_session as host:
        rover_id(host, HOST_ROVER)
        require_healthy(host, "host")
        if network(host)["role"] != "host":
            raise RuntimeError(f"host reports {network(host)}")
        print("host: Twin open and ready")

        print("negative: a client with another netcode key")
        with ProductionSession(
            client_api, extra_args=client_args, log_path=WORK / "client-wrong-key.log",
            env=peer_env("client", LUNCOSIM_CACHE=str(client_cache), LUNCO_NETCODE_KEY=OTHER_NETCODE_KEY),
        ) as stranger:
            time.sleep(8)
            if network(stranger)["connected"] or network(host)["peers"] != 0:
                raise RuntimeError(f"a client with another key was admitted: {network(stranger)}")
        print("  not admitted")

        with ProductionSession(
            client_api, extra_args=client_args, log_path=WORK / "client.log",
            env=peer_env("client", LUNCOSIM_CACHE=str(client_cache)),
        ) as client:
            joined = time.monotonic()
            wait_until("the client to admit the host's scene", lambda: network(client)["scene_admitted"], 120)
            wait_for_ready(client_api)
            print(f"client: scene admitted and ready {time.monotonic() - joined:.1f} s after start")
            status = network(client)
            me = status["local_session"]
            if len(network(host)["sessions"]) != 2 or len(status["sessions"]) != 2:
                raise RuntimeError(f"both peers must list two sessions: {network(host)} / {status}")

            scout, comet, miner = (rover_id(host, name) for name in (HOST_ROVER, CLIENT_ROVER, SCRIPTED_ROVER))
            if [rover_id(client, name) for name in (HOST_ROVER, CLIENT_ROVER, SCRIPTED_ROVER)] != [scout, comet, miner]:
                raise RuntimeError("the peers disagree on rover identities")

            gaps = []
            wait_until(
                "the undriven rovers to rest on the client where the host has them",
                lambda: gaps.append(resting_gap(host, client, (scout, comet))) or gaps[-1] <= RESTING_POSE_TOLERANCE_M,
                40, 0,
            )
            print(f"rest: undriven rovers stay within {gaps[-1] * 1000:.1f} mm of the host's for {RESTING_WATCH_S:g} s")
            scout_bodies, comet_bodies = rover_bodies(host, scout), rover_bodies(host, comet)
            check_followed_bodies(host, client, scout_bodies, HOST_ROVER, resting=True)
            check_followed_bodies(host, client, comet_bodies, CLIENT_ROVER, resting=True)

            print("drive:")
            execute(host, "AcquireControl", target=scout, bind_camera=False)
            drive_and_compare(host, host, client, scout, 7001, "host-driven rover")
            check_followed_bodies(host, client, scout_bodies, "host-driven rover, stopped")

            execute(client, "AcquireControl", target=comet, bind_camera=False)
            wait_until(
                "the host to record the client's control",
                lambda: {"gid": comet, "session": me} in network(host)["control"],
                10,
            )
            execute(host, "StartSessionInputCapture")
            drive_and_compare(client, host, client, comet, 7002, "client-driven rover")
            check_followed_bodies(host, client, comet_bodies, "client-driven rover, parked")
            check_host_capture(host, comet, me)
            if os.name == "posix":
                freeze_while_driving(host, client, comet, 7006)
            leave_and_retake(host, client, comet, 7008)
            execute(client, "ReleaseControlClaim", target=comet)
            time.sleep(0.5)
            early_input_is_refused(client, comet, 7009)
            execute(client, "AcquireControl", target=comet, bind_camera=False)
            time.sleep(0.5)
            rock = entity_id(host, PUSHED_ROCK, "component")
            push_and_compare(host, client, comet, rock, 7004)

            try:
                execute(host, "AcquireControl", target=comet, bind_camera=False)
            except RuntimeError as refusal:
                print(f"takeover of a held rover refused: {str(refusal)[:90]}")
            else:
                raise RuntimeError("the host took a rover the client holds")
            if {"gid": comet, "session": me} not in network(host)["control"]:
                raise RuntimeError("the client lost its rover to a refused takeover")
            # The client's own API accepts the request at once; the host's answer follows.
            execute(client, "AcquireControl", target=scout, bind_camera=False)
            refused = wait_until(
                "the client to learn that the host refused its request",
                lambda: network(client)["refused"],
                10,
            )
            if refused[-1]["command"] != "AcquireControl" or network(client)["refused_total"] != 1:
                raise RuntimeError(f"the client reports the wrong refusal: {network(client)}")
            if {"gid": scout, "session": 0} not in network(host)["control"]:
                raise RuntimeError("the host lost its rover to a refused request")
            print(f"  the client is told: {refused[-1]['reason'][:80]}")

            print("time:")
            drive(host, scout, 7001, 0.3, 0.0)
            wait_until("the host-driven rover to move on both peers",
                       lambda: not is_frozen(host, scout) and not is_frozen(client, scout), 15, 0)
            check_followed_wheels_turn(host, client, scout_bodies)
            execute(host, "SetTimeTransport", playing=False)
            wait_until("the pause to reach both peers", lambda: is_frozen(host, scout) and is_frozen(client, scout), 15, 0)
            apart = math.dist(position(host, scout), position(client, scout))
            print(f"  pause from the host holds both peers, the moving rover {apart * 1000:.1f} mm apart")
            if apart > PAUSED_POSE_TOLERANCE_M:
                raise RuntimeError(f"the paused client shows the rover {apart:.3f} m from where the host stopped it")
            apart = math.dist(position(host, rock), position(client, rock))
            print(f"  the pushed rock is {apart * 1000:.1f} mm apart on the paused peers")
            if apart > PAUSED_POSE_TOLERANCE_M:
                raise RuntimeError(f"the paused client shows the pushed rock {apart:.3f} m from where the host stopped it")
            execute(client, "SetTimeTransport", playing=True)
            wait_until("the resume to reach both peers",
                       lambda: not is_frozen(host, scout) and not is_frozen(client, scout), 15, 0)
            print("  resume from the client releases both peers")
            execute(client, "SetTimeTransport", rate=2.0)
            wait_until("the client's rate to reach both peers",
                       lambda: requested_rate(host) == 2.0 and requested_rate(client) == 2.0, 15)
            execute(client, "SetTimeTransport", playing=False)
            wait_until("the client's pause to reach both peers",
                       lambda: is_frozen(host, scout) and is_frozen(client, scout), 15, 0)
            execute(host, "SetTimeTransport", playing=True, rate=1.0)
            wait_until("the host's resume to reach both peers",
                       lambda: not is_frozen(host, scout) and not is_frozen(client, scout)
                       and requested_rate(host) == 1.0 and requested_rate(client) == 1.0, 15, 0)
            print("  a rate change and a pause from the client reach both peers")
            drive(host, scout, 7001, 0.0, 1.0)

            if hasattr(os, "sched_setaffinity"):
                print("slow host:")
                drive_on_slow_host(host, client, comet, 7010)

            print("silence:")
            if not hasattr(signal, "SIGSTOP"):
                raise RuntimeError("this gate freezes the client process, which needs POSIX signals")
            # Slowly: the rover drives on until the host releases it, and has
            # to stay on level ground, where a released rover comes to rest.
            drive(client, comet, 7003, 0.1, 0.0)
            wait_until("the client-driven rover to move on the host", lambda: not is_frozen(host, comet), 15, 0)
            client.process.send_signal(signal.SIGSTOP)
            try:
                frozen = time.monotonic()
                wait_until(
                    "the host to release the silent client's rover",
                    lambda: {"gid": comet, "session": me} not in network(host)["control"],
                    SILENCE_RELEASE_LIMIT_S,
                    0.05,
                )
                silent = time.monotonic() - frozen
                print(f"  rover released {silent:.1f} s after the client fell silent "
                      f"(the host's setting is {HOST_CONTROL_SILENCE_S:g} s)")
                if silent < HOST_CONTROL_SILENCE_S - CLIENT_CONTROL_RESEND_S:
                    raise RuntimeError(
                        f"the rover was released after {silent:.2f} s, before the "
                        f"{HOST_CONTROL_SILENCE_S:g} s of the host's settings file"
                    )
                if network(host)["peers"] != 1:
                    raise RuntimeError("the rover was released by the connection timeout, not by the silence rule")
            finally:
                # Before the transport gives the silent connection up.
                client.process.send_signal(signal.SIGCONT)
            # The client is back and no longer holds the rover, so only the
            # host's release can stop it.
            wait_until("the released rover to stop on the host", lambda: is_frozen(host, comet), 20, 0)
            wait_until(
                "the client to learn that it lost its rover",
                lambda: network(client)["connected"] and {"gid": comet, "session": me} not in network(client)["control"],
                15,
            )
            print("  the client is back and knows it lost the rover")

            execute(client, "AcquireControl", target=comet, bind_camera=False)
            wait_until(
                "the host to record the client's control again",
                lambda: {"gid": comet, "session": me} in network(host)["control"],
                10,
            )
            print("object pause:")
            pause_driven_rover(host, client, comet, 7005)
            require_healthy(host, "host")
            require_healthy(client, "client")
            leaving = time.monotonic()
            client.request_exit()
            wait_until(
                "the host to release the departed client's rover",
                lambda: network(host)["peers"] == 0 and network(host)["control"] == [{"gid": scout, "session": 0}],
                EXIT_RELEASE_LIMIT_S,
                0.05,
            )
            print(f"client left: its rover is released {time.monotonic() - leaving:.1f} s after the exit request")

        print("paused join:")
        execute(host, "SetTimeTransport", playing=False)
        wait_until("the paused host's rovers to hold",
                   lambda: all(is_frozen(host, rover) for rover in (scout, comet, miner)), 20, 0)
        with ProductionSession(
            client_api, extra_args=client_args, log_path=WORK / "client-paused-join.log",
            env=peer_env("client", LUNCOSIM_CACHE=str(client_cache)),
        ) as late:
            wait_until("the late client to admit the host's scene", lambda: network(late)["scene_admitted"], 120)
            wait_for_ready(client_api)

            def furthest() -> float:
                return max(math.dist(position(host, rover), position(late, rover)) for rover in (scout, comet, miner))

            wait_until("the late client to show every rover where the paused host has it",
                       lambda: furthest() <= PAUSED_POSE_TOLERANCE_M, 20)
            print(f"  every rover at most {furthest() * 1000:.1f} mm from the paused host's")
            wait_until("the late client to show the rover the host paused as paused",
                       lambda: pause_reason(late, comet) == PAUSE_REASON, 5)
            print("  the late client shows the paused rover with the host's reason")
            execute(host, "SetTimeTransport", playing=True)
            wait_until("the resume to reach the late client",
                       lambda: not is_frozen(host, miner) and not is_frozen(late, miner), 60, 0)
            print("  the scripted rover moves on both peers after the resume")
            require_healthy(late, "late client")
        require_healthy(host, "host")

    print("breaking joint:")
    check_breaking_joint(host_api, client_api, session_port, asset_port)
    print("program models:")
    check_program_models(host_api, client_api, session_port, asset_port)
    print("Twin without a UUID:")
    check_twin_without_uuid(host_api, client_api, session_port, asset_port)
    print("RESULT: PASS")



if __name__ == "__main__":
    main()
