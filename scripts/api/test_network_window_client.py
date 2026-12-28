#!/usr/bin/env python3
"""A user at a client's window drives a rover of the host.

A headless host opens the bundled Twin and a client with a window joins it from
the running application, as the Network menu does. Python drives them because
an authored Rhai test runs inside one process and cannot observe two.

The gate checks, with ordinary pointer and key input in the client's window:

- a clicked connect link asks first and can be dismissed;
- a single click in the plan view selects the rover and takes no control;
- a double click takes control of it, and the host records the client as its
  driver;
- the throttle key moves the rover on the host;
- the cancel key gives the rover back;
- a rover the host holds cannot be taken: the client is told and keeps no
  control of it;
- a user follows another one's view: the window shows what the other user's
  camera sees while it moves, until the user moves, takes a rover or the other
  user leaves;
- leaving closes the host's scene without an error;
- joining a port nobody listens on ends in a state that names the
  reason.

Pointer input needs a real window, so the client opens one on the desktop.

Build first: `cargo build -p lunco-luncosim-server` and
`cargo build -p lunco-luncosim --bin luncosim --features networking`.
"""
from __future__ import annotations

import argparse
import math
import shutil
import time

import runtime
import test_network_session as gate
from runtime import ROOT, ProductionSession, wait_for_ready
from test_network_session import execute, network, position, rover_id, wait_until

WORK = ROOT / "target" / "network-window-test"
SERVER = ROOT / "target" / "debug" / "luncosim-server"
WINDOW = ROOT / "target" / "debug" / "luncosim"
ROVER = "Scout"
HELD_ROVER = "Comet"
MOVED_M = 1.0
# The followed camera and the following one, once the followed one rests.
SAME_VIEW_M = 0.05


def camera(session: ProductionSession) -> dict:
    """Where this peer's scene camera is and looks."""
    text = rhai(session, "let ray = viewport_ray([640.0, 360.0]); "
                         "if ray != () { for v in ray.origin { print(v); } for v in ray.direction { print(v); } }")
    values = [float(line) for line in text.splitlines() if line and line != "()"][:6]
    if len(values) < 6:
        raise RuntimeError(f"port {session.port} shows no scene camera: {text}")
    return {"at": values[:3], "to": values[3:]}


def apart(first: dict, second: dict) -> float:
    return max(math.dist(first["at"], second["at"]), math.dist(first["to"], second["to"]))


def rhai(session: ProductionSession, code: str) -> str:
    return execute(session, "RunRhai", code=code)["stdout"].strip()


def inject(session: ProductionSession, **event) -> None:
    execute(session, "InjectWindowInput", event=event)


def key(session: ProductionSession, name: str, state: str) -> None:
    inject(session, Key={"key": name, "state": state, "repeat": False, "text": None})


def show(client: ProductionSession, rover: int) -> tuple[float, float]:
    """Look at the rover from the plan view; its point in the window."""
    execute(client, "SetPivotCamera", pivot=position(client, rover), distance_m=15.0, duration_s=0.0)
    time.sleep(1.0)

    def point():
        text = rhai(client, f"let p = viewport_position({rover}); if p != () {{ print(p[0]); print(p[1]); }}")
        numbers = [line for line in text.splitlines() if line and line != "()"]
        return tuple(float(line) for line in numbers[:2]) if len(numbers) >= 2 else None

    wait_until("the rover to be in view", point, 10)
    time.sleep(0.5)
    return point()


def click(session: ProductionSession, at: tuple[float, float], count: int) -> None:
    x, y = at
    inject(session, PointerMove={"x": x, "y": y})
    time.sleep(0.2)
    for _ in range(count):
        for state in ("Pressed", "Released"):
            inject(session, PointerButton={"button": "Primary", "state": state, "x": x, "y": y})
            time.sleep(0.03)


def check_following(client: ProductionSession, guest_api: int, session_port: int, rover: int) -> None:
    """A user sees through the camera of another one."""
    cache = WORK / "guest-cache"
    cache.mkdir()
    guest = ProductionSession(
        guest_api, windowed=True, require_readiness=False, log_path=WORK / "guest.log",
        extra_args=["--no-load-default-scene", "--connect", f"127.0.0.1:{session_port}"],
        env=gate.peer_env("guest", LUNCOSIM_CACHE=str(cache)))
    with guest:
        wait_until("the guest's API", lambda: runtime.port_is_open(guest_api), 60)
        wait_until("the guest to admit the scene", lambda: network(guest)["scene_admitted"], 120)
        wait_for_ready(guest_api)
        other = network(guest)["local_session"]
        wait_until("the client to list the guest",
                   lambda: any(row["session"] == other and row["name"] for row in network(client)["sessions"]), 10)

        def follow() -> None:
            execute(client, "FollowUserView", session=other)
            wait_until("the client to follow", lambda: network(client)["following"] == other, 5)
            wait_until("both windows to show the same view", lambda: apart(camera(client), camera(guest)) < SAME_VIEW_M, 10)

        def look(yaw: float, seconds: float) -> None:
            execute(guest, "SetPivotCamera", pivot=position(guest, rover), distance_m=12.0,
                    yaw_deg=yaw, pitch_deg=-30.0, duration_s=seconds)

        try:
            execute(client, "FollowUserView", session=network(client)["local_session"])
        except RuntimeError as refusal:
            if "your own view" not in str(refusal):
                raise
        else:
            raise RuntimeError("a user could follow their own view")
        look(20.0, 0.0)
        time.sleep(1.0)
        if apart(camera(client), camera(guest)) < 1.0:
            raise RuntimeError("the two windows show the same view before one follows the other")
        follow()
        client.capture_screenshot(WORK / "following.png")
        guest.capture_screenshot(WORK / "followed.png")
        look(110.0, 3.0)
        behind = []
        until = time.monotonic() + 3.0
        while time.monotonic() < until:
            behind.append(apart(camera(guest), camera(client)))
            time.sleep(0.1)
        wait_until("the windows to agree after the turn", lambda: apart(camera(client), camera(guest)) < SAME_VIEW_M, 5)
        print(f"  the client's window follows the guest's camera, at most {max(behind):.1f} m behind during a turn")

        key(client, "KeyW", "Pressed")
        time.sleep(0.2)
        key(client, "KeyW", "Released")
        wait_until("moving to end the following", lambda: network(client)["following"] is None, 5)
        look(-60.0, 0.0)
        time.sleep(1.5)
        if apart(camera(client), camera(guest)) < 1.0:
            raise RuntimeError("the client's window still follows after the user moved")
        follow()
        execute(client, "AcquireControl", target=rover, bind_camera=True)
        wait_until("taking a rover to end the following", lambda: network(client)["following"] is None, 10)
        execute(client, "ReleaseControlClaim", target=rover)
        print("  moving the camera or taking a rover ends it")
        follow()
    wait_until("the guest's leaving to end the following", lambda: network(client)["following"] is None, 15)
    print("  so does the other user's leaving")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=4651, help="first of five free ports")
    args = parser.parse_args()
    host_api, client_api, session_port, asset_port, guest_api = range(args.port, args.port + 5)
    shutil.rmtree(WORK, ignore_errors=True)
    cache = WORK / "client-cache"
    cache.mkdir(parents=True)
    gate.WORK = WORK

    runtime.BINARY = SERVER
    host = ProductionSession(
        host_api, extra_args=["--twin", str(gate.TWIN), "--host", str(session_port)], log_path=WORK / "host.log",
        env=gate.peer_env("host", LUNCO_ASSET_PORT=str(asset_port)))
    with host:
        runtime.BINARY = WINDOW
        client = ProductionSession(
            client_api, windowed=True, require_readiness=False, log_path=WORK / "client.log",
            extra_args=["--no-load-default-scene", "--window-pos", "1280x720+0+0",
                        f"luncosim://connect?address=127.0.0.1:{session_port}"],
            env=gate.peer_env("client", LUNCOSIM_CACHE=str(cache)))
        with client:
            wait_until("the client's API", lambda: runtime.port_is_open(client_api), 60)
            wait_until("the clicked link to ask", lambda: network(client)["link_request"], 30)
            time.sleep(1.0)
            if network(client)["role"] != "standalone":
                raise RuntimeError("a clicked link joined a server without asking")
            client.capture_screenshot(WORK / "link.png")
            execute(client, "DismissConnectLink")
            wait_until("the link to be dismissed", lambda: not network(client)["link_request"], 5)
            print("  a clicked link asks before it joins, and can be dismissed")
            execute(client, "JoinServer", address=f"127.0.0.1:{session_port}")
            wait_until("the client to admit the scene", lambda: network(client)["scene_admitted"], 120)
            wait_for_ready(client_api)
            session = network(client)["local_session"]
            rover, held = rover_id(client, ROVER), rover_id(client, HELD_ROVER)

            def driver(entity: int) -> int | None:
                return {row["gid"]: row["session"] for row in network(host)["control"]}.get(entity)

            time.sleep(3.0)
            click(client, show(client, rover), 1)
            time.sleep(1.5)
            if driver(rover) is not None:
                raise RuntimeError("a single click in the plan view took the rover")
            click(client, show(client, rover), 2)
            wait_until("the host to record the client as the driver", lambda: driver(rover) == session, 10)
            print("  a double click in the client's window takes the rover")
            failed = [line for line in (WORK / "client.log").read_text(errors="replace").splitlines()
                      if "routed command" in line and " failed: " in line]
            if failed:
                raise RuntimeError("the client's scripts sent commands that failed:\n" + "\n".join(failed))
            time.sleep(1.0)
            client.capture_screenshot(WORK / "driving.png")

            start = position(host, rover)
            key(client, "KeyW", "Pressed")
            try:
                wait_until("the rover to move on the host",
                           lambda: math.dist(start, position(host, rover)) > MOVED_M, 20)
            finally:
                key(client, "KeyW", "Released")
            print(f"  the throttle key moves it on the host: {math.dist(start, position(host, rover)):.1f} m")

            for state in ("Pressed", "Released"):
                key(client, "Backspace", state)
                time.sleep(0.1)
            wait_until("the rover to be given back", lambda: driver(rover) is None, 10)
            print("  the cancel key gives it back")

            def orders(peer: ProductionSession) -> list[dict]:
                return execute(peer, "SessionValue", key="navigation.orders").get("value") or []

            def send(vehicle: int, x: float, z: float) -> None:
                rhai(client, f'emit("runtime.ui.action", #{{action: "navigation.send", '
                             f'parameters: #{{vehicle: {vehicle}, x: {x:.3f}, z: {z:.3f}}}}});')

            start = position(host, rover)
            send(rover, start[0] + 12.0, start[2])
            for name, peer in (("host", host), ("client", client)):
                wait_until(f"the order on the {name}", lambda: [row["vehicle"] for row in orders(peer)] == [rover], 10)
            for name, peer in (("host", host), ("client", client)):
                wait_until(f"the destination post on the {name}",
                           lambda: list(execute(peer, "QueryRuntimeObjects", group="navigation-orders")["entities"])
                           == [str(rover)], 10)
            wait_until("the sent rover to move on the host",
                       lambda: math.dist(start, position(host, rover)) > MOVED_M, 30)
            client.capture_screenshot(WORK / "sent.png")
            rhai(client, 'emit("runtime.ui.action", #{action: "navigation.stop", parameters: #{}});')
            for name, peer in (("host", host), ("client", client)):
                wait_until(f"the stopped order to go on the {name}", lambda: orders(peer) == [], 10)
            print("  the client sends the rover and stops it; both peers list the order")

            execute(host, "ClaimControl", target=held)
            wait_until("the host to hold its rover", lambda: driver(held) is not None, 5)
            refused = network(client)["refused_total"]
            time.sleep(1.0)
            click(client, show(client, held), 2)
            wait_until("the client to be told", lambda: network(client)["refused_total"] > refused, 10)
            if driver(held) == session:
                raise RuntimeError("the client took a rover the host holds")
            print("  a rover the host holds is not taken, and the client is told")
            refused = network(client)["refused_total"]
            at = position(host, held)
            send(held, at[0] + 5.0, at[2])
            wait_until("the refused order to be answered", lambda: network(client)["refused_total"] > refused, 10)
            answer = network(client)["refused"][-1]
            if answer["command"] != "navigation.send" or "being driven" not in answer["reason"] or orders(host):
                raise RuntimeError(f"the host did not explain why it sends no driven rover: {answer}")
            print(f"  an order for it is refused: {answer['reason']}")

            check_following(client, guest_api, session_port, rover)

            execute(client, "LeaveServer")
            wait_until("the client to be local", lambda: network(client)["role"] == "standalone", 10)
            wait_until("the host's scene to close",
                       lambda: not any(row.get("name") == ROVER for row in client.post({"type": "ListEntities"})["data"]["entities"]), 10)
            time.sleep(2.0)
            stopped = [line for line in (WORK / "client.log").read_text(errors="replace").splitlines()
                       if "simulation stopped" in line]
            if stopped:
                raise RuntimeError("leaving stopped the client's simulation:\n" + "\n".join(stopped))
            print("  leaving closes the host's scene without an error")
            execute(client, "JoinServer", address=f"127.0.0.1:{asset_port + 20}")
            wait_until("the failed connection to name its reason",
                       lambda: "did not admit" in network(client)["last_error"], 60)
            print("  a server that does not answer is reported")
            client.capture_screenshot(WORK / "not-connected.png")
    for name in ("host", "client"):
        failed = [line for line in (WORK / f"{name}.log").read_text(errors="replace").splitlines()
                  if " ERROR " in line and "rhai" in line or "refused SetPorts" in line]
        if failed:
            raise RuntimeError(f"errors on the {name}:\n" + "\n".join(failed[:5]))
    print("PASS: a user at a client's window drives a rover of the host")


if __name__ == "__main__":
    main()
