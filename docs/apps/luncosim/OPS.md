# LunCoSim Operations & Deployment Guide

Build, deploy and run the native headless server and the browser client. The
`deploy_*` scripts only copy files to the paths you give; `update_server.sh`
updates a server that runs as a service.

---

## 1. Build

Build both components locally from the repo root before deploying.

### A. Native headless server
```bash
./scripts/build.sh luncosim-server --release
```
*Output → `dist/server/` (binary `luncosim`, `assets/`, `deploy/` and `DEPLOY.md`).*

### B. Web WASM client
```bash
./scripts/build_web.sh build luncosim --release
```
*Output → `dist/luncosim/`.*

---

## 2. Deploy

Copy the bundles to paths you give. A running server is not restarted.

### Both at once
```bash
./scripts/deploy_server.sh "<user>@<server>" \
    --server ~/luncosim-server \
    --web    /var/www/html/sandbox.lunco.space
```
Server-only: drop `--web`. `--dry-run` to preview, `--ssh-port N` for a non-default port.

### Update the public server
```bash
./scripts/update_server.sh "<user>@<server>"
```
Uploads both builds, installs them, restarts the `lunco-server` service, waits
until it is ready, and puts the previous version back if it is not. A restart
ends every session: while users are connected the script stops, unless you give
`--force`. One-time setup:
[`DEPLOY.md`](../../../crates/lunco-networking/DEPLOY.md#quick-path-scripts).

### Separately (lunica-style wrappers)
```bash
./scripts/deploy_luncosim_server.sh "<user>@<server>:~/luncosim-server"                  # binary + assets
./scripts/deploy_luncosim_web.sh    "<user>@<server>:/var/www/html/sandbox.lunco.space"  # wasm (brotli/gzip pre-compressed)
```
A target path is required (in the target or as a trailing arg) — the script fails without one.

---

## 3. Run the server

Copying the binary does not start it. Start it by hand or with a process manager:
```bash
cd ~/luncosim-server
./luncosim --twin assets/scenes/luncosim --host 5888 --api 4101 --cert /etc/letsencrypt/live/sandbox.lunco.space
```
- `--twin DIR` — the Twin the host opens and publishes to clients (its default scene). Without `--twin` or `--scene` the server starts with no scene.
- `--host 5888` — WebTransport host (UDP). `5888` is the default; omit the number to use it.
- `--api 4101` — HTTP admin API on `127.0.0.1`. `4101` is the default; omit the number to use it.

Nothing networks without `--host` or `--connect`. A bad port, a missing address,
a duplicate flag or both flags together leave the simulation running locally and
put the reason in `NetStatus.last_error`; a bad port never falls back to 5888.

`--connect`, the page's `?connect=` and the `JoinServer` command take the same
address: a hostname, an IPv4, or an IPv6 in brackets, with an optional port. No
path, query or credentials.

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
- **Cert specified + valid** → serves it. Logs `TLS: WebTransport using cert from …`.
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
4. A new user begins with the [simple interface](../../architecture/11-workbench.md#the-simple-interface);
   `LC_INTERFACE=full` offers every tool from the start. `LC_PICTURE=<file.webp>`
   is the picture shown while the page opens its scene; a bundle that starts with
   the demo scene has one.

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
