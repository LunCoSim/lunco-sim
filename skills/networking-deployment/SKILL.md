---
name: networking-deployment
description: Run, test, debug or deploy a shared LunCoSim session - host and clients on desktop and in the browser, the headless server, TLS, the web build and server updates. Use for "start a server", "join from another computer", "the client sees no scene", "the rover jumps on the other screen", "control was refused", "TWIN_UUID_MISSING", --host, --connect, JoinServer, NetworkStatus, certificates, firewall or "update the server". Not for driving one local session through its API (use test-via-api), installers (use packaged-builds) or slow frames in one application (use performance-profiling).
---

# Networking and deployment

| Topic | Owner |
|---|---|
| Transport, sessions, settings, open gaps | [`crates/lunco-networking/README.md`](../../crates/lunco-networking/README.md) |
| Replication contract, scene and connection lifetime | [`SYNC_ARCHITECTURE.md`](../../crates/lunco-networking/SYNC_ARCHITECTURE.md) |
| Server setup, TLS, firewall, nginx, service | [`DEPLOY.md`](../../crates/lunco-networking/DEPLOY.md) |
| Sign-in with a wallet, `sign_in` settings | [`lunco-sign-in`](../../crates/lunco-sign-in/README.md) |
| Start and join, flags, troubleshooting | [`OPS.md`](../../docs/apps/luncosim/OPS.md#3-run-the-server) |

Read [references/session-behavior.md](references/session-behavior.md) when two peers show different things, control is
refused, or you change `lunco-networking` or `lunco-networking-sync`.

Networking is a Cargo feature (`networking`) and starts only with `--host`, `--connect` or a join in the window. Never
start a host for a local test, open a port or put the admin API on a public address unless the user asks for it.

## Run a session

1. Build a binary with the feature: the server `lunco-luncosim-server`, or the desktop application with
   `--features networking`.
2. Start the host with its Twin. Without `--twin` or `--scene` there is no scene and clients get none:

   ```bash
   target/debug/luncosim-server --twin DIR --host PORT --api PORT
   ```

3. A host publishes a Twin only if its `twin.toml` has a `uuid`. A headless host refuses to start without one; pass
   `--add-twin-uuid` once. A host that is already running reports `TWIN_UUID_MISSING`; run `AddTwinUuid`.
4. Join: `--connect ADDRESS[:PORT]`, **File → Network**, `JoinServer`, or open the web page of that server.
5. Read `NetworkStatus` on **both** peers: role, endpoint, peers, `last_error`, `scene_admitted`, sessions and what each
   controls. A client also has `refused` and `refused_total`.

A running process does not prove that it listens. A wrong flag, port, certificate or key leaves the application local and
puts the reason in `last_error`; there is no fallback port.

## If it fails

| Symptom | Look at |
|---|---|
| Client connects but has no scene | `scene_admitted` on the client; `uuid` and the manifest error on the host; the HTTP asset port (`LUNCO_ASSET_PORT`, default 5889) |
| The scene downloads very slowly | the host advertises no asset URL, so files use the slow path inside the session |
| Refused at once | different builds: host, desktop and web must be updated together. Then the session key |
| A script runs on the host and fails on a client | `GetDiagnostics scope=runtime` on the client: `script-library-missing` names the script and the library. Clients get the host's files `tools/*.rhai`, not deeper folders |
| Browser refuses the certificate | a self-signed certificate without its digest; use a CA certificate and a host name |
| A vehicle cannot be taken | another session controls it; see `refused` |
| A client's vehicle stops | no packet for `control_silence_secs` (1.5 s) frees its controls; the connection ends after 5 s |
| Everything moves slowly on the clients | the host is below the requested rate: `host_rate_share` |
| "This server does not take wallets yet" | `sign_in.names` in the server's `settings.json` must list the address users dial, with the port |
| Settings have no effect | `network_timing` in `settings.json` is read at startup; one value out of range drops the whole section with a warning |

## Test

Use the narrowest gate. Each one starts and stops its own processes; give it free ports.

| Gate | Proves | Needs |
|---|---|---|
| `scripts/net_smoke.sh [port]` | wire, possession, ordered control, release, late and dropped packets, no scene | builds by itself; uses the UDP port and the next two for the API |
| `python3 scripts/api/test_network_session.py --port PORT` | a real Twin: download, both peers driving, equal final poses, pause and rate, silent and leaving clients, wrong key | `luncosim-server`; four ports |
| `python3 scripts/api/test_network_sign_in.py --port PORT` | a client proves a wallet to the host with a throwaway key; wrong key and wrong server name refused | `luncosim-server`, `openssl`; four ports |
| `python3 scripts/api/test_network_scene_libraries.py --port PORT` | a `@peer both` script uses a library of the host's Twin on a client; libraries leave with the scene; a missing one is named | `luncosim-server`; four ports |
| `python3 scripts/api/test_network_recording_client.py --port PORT` | a client with 200 ms of delay records offline what the host shows; without a host it says what it waits for | also a networking build of `luncosim`, a graphics card; five ports |
| `python3 scripts/api/test_network_window_client.py --port PORT` | a user in a window: join, take with a double click, drive, give back, refused takeover, follow another user, leave | also a networking build of `luncosim`; five ports |
| `python3 scripts/api/test_network_browser_client.py --port PORT` | the web page and a desktop client in one session | also Chrome and `./scripts/build_web.sh build luncosim`; five ports |

- `net_smoke` passes only with both `[test] RESULT: PASS` (client) and `[test] HOST RESULT: PASS`. It has no scene, so it
  does not prove that a Twin reloads.
- `scripts/run_host_client.sh` opens a host and a client side by side on ports 4101 and 4102, to look at. Check first
  that both ports are free, and stop both with `Exit`.
- For flags and addresses, run the Rust tests that start with `network_mode_configuration_`,
  `network_endpoint_configuration_` and `network_endpoint_socket_family_`.
- One process, or a build without errors, proves nothing about multiplayer.

## Deploy and update

Follow [`DEPLOY.md`](../../crates/lunco-networking/DEPLOY.md#quick-path-scripts) for a new server. For one that is set up,
build both release bundles and run:

```bash
scripts/update_server.sh <user@host>
```

- **An update ends every session.** Ask the user before you update or restart a shared server. The script stops when
  somebody is connected; do not add `--force` on your own.
- It restores the previous version if the new one does not become ready. A changed service unit, nginx site or
  certificate hook needs the setup command again.
- A public server needs a CA certificate and a session key that is not the development key. **Connect to the global
  server** uses the published key and pins no digest, so that server must run with that key and a CA certificate.
- The server reads its certificate at startup only; restart it after a renewal.
- Keep `--api` on `127.0.0.1` and reach it through a tunnel.
- Afterwards check the service log, a native client, a browser client and the API.

Do not write addresses, logins or keys into docs, skills, scripts or reports.

## Report

Name the builds of each peer, the ports, the `NetworkStatus` of both, the gate verdicts, and what you tested only on one
computer.
