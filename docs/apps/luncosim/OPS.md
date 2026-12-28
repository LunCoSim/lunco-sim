# LunCoSim Operations & Deployment Guide

Build, deploy, and run LunCoSim — the native headless server and the
browser-based WASM client. Deployment is **copy-to-a-path** only: no fixed
install prefix, no systemd service management, no restarts. You pick the paths.

---

## 1. Build

Build both components locally from the repo root before deploying.

### A. Native headless server
```bash
./scripts/build.sh luncosim-server --release
```
*Output → `dist/server/` (binary `luncosim` + `assets/`).*

### B. Web WASM client
```bash
./scripts/build_web.sh build luncosim --release
```
*Output → `dist/luncosim/`.*

---

## 2. Deploy

Just rsync the bundles to paths you give. No default path, no restart.

### Both at once
```bash
./scripts/deploy_server.sh deploy@host \
    --server ~/luncosim-server \
    --web    /var/www/html/sandbox.lunco.space
```
Server-only: drop `--web`. `--dry-run` to preview, `--ssh-port N` for a non-default port.

### Update the public server
```bash
./scripts/update_server.sh deploy@sandbox.lunco.space
```
Uploads both builds, installs them, waits until the server is ready, and puts the
previous version back if it is not. One-time setup:
[`DEPLOY.md`](../../../crates/lunco-networking/DEPLOY.md#quick-path-scripts).

### Separately (lunica-style wrappers)
```bash
./scripts/deploy_luncosim_server.sh deploy@host:~/luncosim-server                  # binary + assets
./scripts/deploy_luncosim_web.sh    deploy@host:/var/www/html/sandbox.lunco.space  # wasm (brotli/gzip pre-compressed)
```
A target path is required (in the target or as a trailing arg) — the script fails without one.

---

## 3. Run the server

Copying the binary does not start it. Run it however you want on the box — by
hand, tmux/nohup, or whatever process manager you already use:
```bash
cd ~/luncosim-server
./luncosim-server --twin assets/scenes/luncosim --host 5888 --api 4101 --cert /etc/letsencrypt/live/sandbox.lunco.space
```
- `--twin DIR` — the Twin the host opens and publishes to clients (its default scene). Without `--twin` or `--scene` the server starts with no scene.
- `--host 5888` — WebTransport host (UDP). `5888` is the default; omit the number to use it.
- `--api 4101` — HTTP admin API on `127.0.0.1`. `4101` is the default; omit the number to use it.

Networking requires one explicit `--host [PORT]` or `--connect ADDRESS` flag.
Headless desktop launches, scene tests, `LUNCO_NO_UI`, and `luncosim-server`
remain local without that flag. Missing connect values, malformed or zero ports,
duplicate flags, and host/connect conflicts reject startup networking visibly
through `NetStatus.last_error`, while the local simulation remains usable.
The optional host port defaults only when omitted; an invalid supplied value
never selects that default.

CLI, browser `?connect=`, and `JoinServer` share the validated `ConnectEndpoint`
owner. It accepts a hostname, IPv4, or bracketed IPv6 with an optional nonzero
port. URL parsing preserves DNS/IDNA hostnames and the exact port, including
explicit HTTPS port 443; credentials, paths, queries, fragments, control
characters, and malformed ports reject before replacing the current client.
The typed endpoint reaches Netcode and WebTransport without reparsing an
address string. A browser override must contain exactly one nonempty `connect`
parameter. Native argument parsing uses `args_os` and rejects non-Unicode
arguments through its typed result, consistent with the application CLI guard.
Native sockets match literal IPv4/IPv6 endpoints; DNS uses wtransport's
dual-stack default. Deep-link argument readers inspect only valid Unicode
candidates without panicking on unrelated non-Unicode arguments.

### TLS certificate

The server picks up a CA cert (Let's Encrypt) one of two ways — **point it at the
cert, it does the rest**:

```bash
# Easiest — point at the certbot live dir; it finds fullchain.pem + privkey.pem:
--cert /etc/letsencrypt/live/<domain>

# Or an explicit cert file (+ --key, else the sibling privkey.pem is assumed):
--cert /path/cert.pem --key /path/key.pem
```
Equivalent env vars (CLI wins if both given): `LUNCO_TLS_CERT` + `LUNCO_TLS_KEY`.

Behaviour:
- **Cert specified + valid** → serves it. Logs `🔐 WebTransport using cert from …`.
- **Cert specified + unreadable/invalid/mismatched key** → host startup rejects
  before opening a listener. The local app remains usable; `NetStatus.last_error`
  and the `host startup rejected` warning identify the error. Check PEM paths,
  permissions, matching certificates, and PKCS#8 private-key encoding, then restart.
- **Nothing specified** → dev **self-signed** cert. Browsers reject it without a
  pinned digest, but a **native client over a bare IP works with no cert at all**
  (see §4).

Re-reads the cert only at startup — restart the process after a renewal.

---

## 4. Client connection

### Browser
1. Open `https://<your-web-host>/` in a WebGPU-capable browser.
2. The page joins the server on port 5888 of the host it came from, and gets
   the scene and its files from that server. `?connect=<server-host>` joins
   another one.
3. `?scene=<path>` opens a scene alone, without a server. A bundle built with
   `LC_CONNECT=none` always starts alone, with its demo scene.

### Native
**File → Network → Connect to the global server** joins `sandbox.lunco.space`;
the server address below it joins any other host. The status bar shows the
connection and, after a failure, its reason. When the connection ends, the
host's scene closes. From a command line:

```bash
# Hostname + CA cert (production): validated via the system root store.
./target/release/luncosim --connect sandbox.lunco.space

# Bare IP (LAN/dev): no cert needed — TLS validation is skipped.
./target/release/luncosim --connect 192.168.1.50
```
- **Hostname** → full CA validation (use this for anything public).
- **Bare IP** → validation skipped, so a self-signed server just works. This is
  **insecure (MITM-able)** and meant for LAN/dev only; the client logs a warning
  on each connect.

---

## 5. Troubleshooting

| Symptom | Probable cause | Resolution |
|---|---|---|
| Connection hangs on WebTransport / Network Error | UDP `5888` blocked | Open UDP `5888` (and TCP `80/443` for the web client) in the firewall/security-group. |
| Blank / dark canvas | WebGPU unsupported or a plugin failed | Check browser console; confirm WebGPU support and compatible hardware. |
| Native client cert error on a **hostname** | Hostname doesn't match the cert (or no CA cert) | Use a hostname the cert covers, or dial the bare **IP** (`--connect <ip>`) to skip validation for LAN/dev. |
