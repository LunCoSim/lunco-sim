#!/usr/bin/env python3
"""Two-process gate of the sign-in with a wallet, for the headless server.

A client of a host opens its sign-in page. This gate plays the browser and the
wallet: it reads the page's address from the client, signs with a key that it
makes for this run, and answers a stand-in for the Solana node. It checks that

- the host knows the wallet of the client's session, and that it holds the coin;
- the client knows its own wallet, and is told no session's;
- a signature by another key, or for another server's name, is refused;
- signing out, and leaving, make the host forget the wallet.

It opens no browser, uses no real wallet and contacts nothing outside this
computer. It needs `openssl`.

Build first: `cargo build -p lunco-luncosim-server`.
"""
from __future__ import annotations

import argparse
import http.server
import json
import subprocess
import threading
import urllib.error
import urllib.request

from test_network_session import WORK, execute, network, peer_env, wait_until
from runtime import ProductionSession, port_is_open

MINT = "So11111111111111111111111111111111111111112"
DIGITS = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def base58(data: bytes) -> str:
    number, text = int.from_bytes(data, "big"), ""
    while number:
        number, digit = divmod(number, 58)
        text = DIGITS[digit] + text
    return "1" * (len(data) - len(data.lstrip(b"\0"))) + text


class Wallet:
    """A key that exists for this run only."""

    def __init__(self, name: str) -> None:
        self.key = WORK / f"{name}.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", self.key], check=True)
        public = subprocess.run(
            ["openssl", "pkey", "-in", self.key, "-pubout", "-outform", "DER"], check=True, capture_output=True
        ).stdout
        self.address = base58(public[-32:])

    def sign(self, text: str) -> str:
        message = self.key.with_suffix(".txt")
        message.write_bytes(text.encode())
        signature = subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", self.key, "-in", message],
            check=True, capture_output=True,
        ).stdout
        return base58(signature)


class Node(http.server.BaseHTTPRequestHandler):
    """Answers that every wallet holds 1,000,000 coins."""

    def do_POST(self) -> None:
        owner, mint = json.loads(self.rfile.read(int(self.headers["content-length"])))["params"][:2]
        info = {"owner": owner, "mint": mint["mint"], "tokenAmount": {"amount": "1000000000000", "decimals": 6}}
        body = json.dumps({"result": {"value": [{"account": {"data": {"parsed": {"info": info}}}}]}}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args) -> None:
        pass


def say(page: str, what: str, value: str) -> tuple[int, str]:
    """What the page's script sends, and the answer."""
    origin = "/".join(page.split("/")[:3])
    request = urllib.request.Request(
        page + what, json.dumps({"value": value}).encode(),
        {"content-type": "application/json", "origin": origin},
    )
    try:
        with urllib.request.urlopen(request, timeout=40) as answer:
            return answer.status, answer.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def open_page(peer: ProductionSession) -> str:
    execute(peer, "SignIn")
    return wait_until("the sign-in page", lambda: network(peer)["sign_in_page"], 10)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, required=True, help="UDP port; the next three are used too")
    port = parser.parse_args().port
    host_api, client_api, asset_port = port + 1, port + 2, port + 3
    WORK.mkdir(parents=True, exist_ok=True)
    wallet, stranger = Wallet("wallet"), Wallet("stranger")
    node = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Node)
    threading.Thread(target=node.serve_forever, daemon=True).start()
    coin = {"rpc": f"http://127.0.0.1:{node.server_port}", "mint": MINT, "minimum": 1_000_000}

    def start_host(name: str) -> ProductionSession:
        """A host that goes by `name`."""
        return ProductionSession(
            host_api, extra_args=["--no-load-default-scene", "--host", str(port)], log_path=WORK / "sign-in-host.log",
            env=peer_env("host", settings={"sign_in": {"names": [name], "coin": coin}},
                         LUNCO_ASSET_PORT=str(asset_port), BROWSER="true"),
            require_readiness=False,
        )

    def start_client() -> ProductionSession:
        return ProductionSession(
            client_api, extra_args=["--no-load-default-scene", "--connect", f"127.0.0.1:{port}"],
            log_path=WORK / "sign-in-client.log", env=peer_env("client", BROWSER="true"), require_readiness=False,
        )

    def known() -> dict | None:
        """The host's entry of the one joined session."""
        status = network(host)
        return next((one for one in status["sessions"] if one["session"] != status["local_session"]), None)

    def joined() -> bool:
        return port_is_open(client_api) and network(peer)["connected"] and known() is not None

    with start_host(f"127.0.0.1:{port}") as host:
        wait_until("the host's API", lambda: port_is_open(host_api), 60)

        with start_client() as peer:
            wait_until("the client to connect", joined, 60)
            if known()["wallet"] or network(peer)["wallet"]:
                raise RuntimeError("a wallet is known before anyone signed in")

            page = open_page(peer)
            code, text = say(page, "address", wallet.address)
            if code != 200 or wallet.address not in text or f"127.0.0.1:{port}" not in text:
                raise RuntimeError(f"the text to sign is wrong: {code} {text}")
            code, why = say(page, "signature", stranger.sign(text))
            if code != 422 or known()["wallet"]:
                raise RuntimeError(f"another key's signature was accepted: {code} {why}")
            print("  a signature by another key is refused:", why)

            _, text = say(page, "address", wallet.address)
            code, address = say(page, "signature", wallet.sign(text))
            if (code, address) != (200, wallet.address) or known()["wallet"] != wallet.address:
                raise RuntimeError(f"the wallet was not accepted: {code} {address} / {known()}")
            wait_until("the host to read the coins", lambda: known()["holder"] is True, 20)
            print("  the host knows the wallet of the session, and that it holds the coin")

            seen = network(peer)
            if seen["wallet"] != wallet.address or any(one["wallet"] for one in seen["sessions"]):
                raise RuntimeError(f"the client must know its own wallet and no session's: {seen}")
            wait_until("the page to close", lambda: not network(peer)["sign_in_page"], 15)
            print("  the client knows its own wallet alone, and its page is closed")

            execute(peer, "SignOut")
            wait_until("both to forget", lambda: not known()["wallet"] and not network(peer)["wallet"], 10)
            page = open_page(peer)
            _, text = say(page, "address", wallet.address)
            say(page, "signature", wallet.sign(text))
            wait_until("the second sign-in", lambda: known()["wallet"] == wallet.address, 10)
            print("  signing out and in again works")
        wait_until("the host to forget who left", lambda: known() is None, 15)

    with start_host(f"moon.example:{port}") as host:
        wait_until("the host's API", lambda: port_is_open(host_api), 60)
        with start_client() as peer:
            wait_until("the client to connect", joined, 60)
            code, why = say(open_page(peer), "address", wallet.address)
            if code != 422 or known()["wallet"]:
                raise RuntimeError(f"the host answers to a name that is not its own: {code} {why}")
            print("  a server name that is not the host's is refused:", why)
    print("PASS: sign-in with a wallet")


if __name__ == "__main__":
    main()
