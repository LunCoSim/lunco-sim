# Deploying `sandbox.lunco.space` (headless server + wasm client)

This kit deploys two things on one Ubuntu box:

| Component | What | Port | Process |
|---|---|---|---|
| **Sim host** | `luncosim-server --twin assets/scenes/luncosim --host 5888 --api 4101` — server-authoritative sim + WebTransport host | **UDP 5888** | `lunco-server.service` |
| **Web client** | the wasm bundle browsers load | **TCP 443** | nginx (static files) |
| Admin API | HTTP command API (loopback only) | TCP 4101 (`127.0.0.1`) | inside the sim host |
| Scene files | HTTP listener that serves the published Twin's files by content id | TCP 5889 (`LUNCO_ASSET_PORT`) | inside the sim host |

Both are served against **one** Let's Encrypt cert for `sandbox.lunco.space`.
Browsers validate the WebTransport host via the normal CA chain — **no cert
digest / URL `#hash`** is needed in production (that dance is localhost-only).

WebTransport is HTTP/3 = QUIC = **UDP**. nginx cannot reverse-proxy it, so the
sim host owns UDP 5888 directly and reads the same cert files.

---

## Quick path (scripts)

The build + deploy is scripted; the manual sections below are what those scripts
do under the hood.

```bash
# Build both artifacts (server binary + wasm client):
./scripts/build.sh luncosim-server --release
./scripts/build_web.sh build luncosim --release

# Upload both to a folder of yours on the server; no root needed:
./scripts/deploy_luncosim_server.sh "<user>@<server>:~/lunco-release"
./scripts/deploy_luncosim_web.sh    "<user>@<server>:~/lunco-release/web"

# On the server, once: set up the service account, the certificate copy, nginx
# and the service, and let your login install updates.
sudo bash ~/lunco-release/deploy/server-bootstrap.sh --src ~/lunco-release --web --public --deploy-user "$USER"
```

Each update after that is one command on your computer, with no password:

```bash
./scripts/update_server.sh "<user>@<server>"
```

It uploads both builds, replaces the server, its assets and the page, and waits
until the server is ready. If it does not become ready, the previous version is
put back. It stops when somebody is connected, unless you add `--force`. A
change to the systemd unit, nginx site or certificate hook needs the setup
command again.

`--deploy-user` lets that login act as the unprivileged `lunco` account and
start, stop and read the log of `lunco-server`. It gives no other root access.

`--public` installs the published session key, so anyone can join. Without it the
server gets a private key of its own. The other options are listed at the top of
[`server-bootstrap.sh`](../../scripts/deploy/server-bootstrap.sh).

---

## 0. Prerequisites (manual reference)

```bash
sudo apt update
# Web tier + tooling:
sudo apt install -y nginx certbot python3-certbot-nginx ufw rsync
# Server binary runtime libs. The headless binary links NO GPU/Vulkan/X11/audio
# (backends:None never loads a graphics driver) — `ldd` shows only these beyond
# libc. `libwayland-client0` is linked by winit but UNUSED (WinitPlugin is
# disabled under --no-ui); it must still be PRESENT or the dynamic loader fails
# at exec. libudev1 ships with systemd. TLS is static rustls — no libssl needed.
sudo apt install -y libwayland-client0 libudev1
# Build host needs the Rust toolchain (rustup) + the repo. The build can run on
# the same box or anywhere x86_64-linux; only the binary + assets get shipped.
```

> **glibc compatibility.** The binary is a glibc-dynamic ELF. If the server's
> Ubuntu is **older** than the build host, it fails at startup with
> `GLIBC_x.xx not found`. Either **build on the server box**, or build in a
> container matching the server's Ubuntu release. (Same glibc-or-newer rule for
> `libwayland-client0`/`libudev1`.) No GPU, Xvfb, or display is needed on the
> server regardless.

DNS: an `A`/`AAAA` record for `sandbox.lunco.space` → this box's public IP.

---

## 1. Build the artifacts

From a checkout of this repo:

```bash
# (a) headless server binary — native release. Runs headless by default (no winit/egui).
#     shipping_cargo.sh runs cargo without the shared feature list of developers'
#     builds, which would link the graphics stack.
crates/workspace-hack/shipping_cargo.sh build --release --bin luncosim-server -p lunco-luncosim-server
#   -> target/release/luncosim-server

# (b) wasm client bundle.
./scripts/build_web.sh build luncosim
#   -> dist/luncosim/  (index.html + *_bg.wasm + js + worker + assets)
```

> The native binary loads assets from `<workdir>/assets`, so the `assets/` tree
> must ship next to the binary (step 3).

---

## 2. Service account + layout

```bash
sudo useradd --system --home /opt/lunco --shell /usr/sbin/nologin lunco
sudo install -d -o lunco -g lunco /opt/lunco /opt/lunco/certs /opt/lunco/.cache/lunco /opt/lunco/.config/lunco /opt/lunco/web
```

Target layout on the box:

```
/opt/lunco/
├── luncosim-server        # the release headless server binary
├── assets/                 # asset tree (scenes/, shaders/, models cache, …)
├── certs/                  # deploy-hook-copied fullchain.pem + privkey.pem
├── .cache/lunco/           # shared engine and Modelica asset cache (service-writable)
├── .config/lunco/          # settings (service-writable)
├── lunco-server.env        # config (TLS paths, RUST_LOG)
└── web/luncosim/           # the wasm bundle nginx serves
```

---

## 3. Ship the files (from the build host)

```bash
DEST="<user>@<server>"         # or your ssh alias
rsync -av target/release/luncosim-server $DEST:/opt/lunco/luncosim-server
rsync -av --delete assets/              $DEST:/opt/lunco/assets/
rsync -av --delete dist/luncosim/       $DEST:/opt/lunco/web/luncosim/
rsync -av scripts/deploy/               $DEST:/opt/lunco/deploy/   # unit, env, hook, nginx conf
rsync -av crates/lunco-networking/DEPLOY.md $DEST:/opt/lunco/deploy/DEPLOY.md  # this runbook, on-box
rsync -av crates/lunco-networking/keys/public-server.key $DEST:/opt/lunco/netcode.key  # the public server's published key

# Fix ownership on the box:
sudo chown -R lunco:lunco /opt/lunco/luncosim-server /opt/lunco/assets
sudo chmod 0755 /opt/lunco/luncosim-server
```

---

## 4. Firewall

```bash
sudo ufw allow 22/tcp           # keep your ssh session alive!
sudo ufw allow 80/tcp           # ACME http-01 challenge + http->https redirect
sudo ufw allow 443/tcp          # wasm bundle (HTTPS)
sudo ufw allow 5888/udp         # WebTransport / QUIC  <-- the easy-to-forget one
sudo ufw enable
```

The admin API (4101) is **not** opened — it binds `127.0.0.1` only. For remote
admin, SSH-tunnel it: `ssh -L 4101:127.0.0.1:4101 $DEST`.

---

## 5. TLS cert + auto-renew hook

Install the deploy hook (copies the cert where `lunco` can read it + restarts
the service on every renewal — the server reads the PEM only at startup):

```bash
sudo install -m 0755 /opt/lunco/deploy/certbot-deploy-hook.sh \
     /etc/letsencrypt/renewal-hooks/deploy/lunco-server.sh
```

Issue the cert (nginx must be installed first — step 6 — or use
`certbot certonly --standalone` with nginx stopped). The `--nginx` plugin also
wires the `ssl_*` lines into the vhost:

```bash
sudo certbot --nginx -d sandbox.lunco.space \
     --deploy-hook /etc/letsencrypt/renewal-hooks/deploy/lunco-server.sh
```

Renewal is automatic (certbot's systemd timer); the deploy hook re-copies the
cert and restarts `lunco-server` each time. Verify the renew path end-to-end:

```bash
sudo certbot renew --dry-run
ls -l /opt/lunco/certs/          # fullchain.pem + privkey.pem, owned by lunco
```

> Either RSA or ECDSA Let's Encrypt certs work (browser does normal chain
> validation). ECDSA is a smaller handshake: add `--key-type ecdsa` to certbot.

---

## 6. nginx (serve the wasm bundle)

```bash
sudo cp /opt/lunco/deploy/nginx-sandbox.lunco.space.conf \
        /etc/nginx/sites-available/sandbox.lunco.space.conf
sudo ln -sf /etc/nginx/sites-available/sandbox.lunco.space.conf \
            /etc/nginx/sites-enabled/sandbox.lunco.space.conf
sudo nginx -t && sudo systemctl reload nginx
```

(If you ran certbot before nginx existed, re-run `sudo certbot --nginx ...` now
so it fills in the `ssl_certificate*` lines, or paste them by hand.)

---

## 7. Configure + start the sim host

```bash
sudo cp /opt/lunco/deploy/lunco-server.env /opt/lunco/lunco-server.env   # edit if needed
sudo chown root:lunco /opt/lunco/lunco-server.env && sudo chmod 0640 /opt/lunco/lunco-server.env

sudo cp /opt/lunco/deploy/lunco-server.service /etc/systemd/system/lunco-server.service
sudo systemctl daemon-reload
sudo systemctl enable --now lunco-server
```

Check it:

```bash
systemctl status lunco-server
journalctl -u lunco-server -f
# Expect:
#   TLS: WebTransport using cert from /opt/lunco/certs/fullchain.pem
#   [net] host listening on 0.0.0.0:5888
#   [net] serving scenario assets over HTTP at /scenario-assets/
#   [net] Twin added; building scenario manifest for "/opt/lunco/assets/scenes/luncosim"
#   [net] scenario manifest built: N assets ...
```

The unit starts the server with `--twin /opt/lunco/assets/scenes/luncosim`, which
opens that Twin and its default scene. A server started without `--twin` or
`--scene` has no scene and clients receive none; `NetworkStatus` on the admin
API then shows the host with a single entity in `ListEntities`. The Twin's
`twin.toml` needs a `uuid` to be published.

An incomplete TLS configuration, unreadable/malformed PEM, mismatched key, or
invalid bind/key rejects host startup before a listener is admitted. The app
remains local and disconnected; `NetStatus.last_error` and the journal's
`host startup rejected` warning report the error. A running systemd process
alone does not prove the host started. Fix the configuration and restart it.

Before a LAN/public start, configure a real shared netcode key in the service
environment. `LUNCO_NETCODE_KEY` is 64 hex characters, or
`LUNCO_NETCODE_KEY_FILE` points at a file containing that value, bounded to
1 KiB including optional surrounding whitespace. Set `LUNCO_NET_BIND=0.0.0.0`
only with that real key. With no key, the host uses a
development key and automatically binds `127.0.0.1`.

`LUNCO_MAX_USERS` is the number of users that the host admits at once, 1 to 256
(the default). Set it on a public server to what the machine can carry; whoever
comes later is refused until somebody leaves.

`sandbox.lunco.space` is the public server: **File → Network → Connect to the
global server** dials it from every LunCoSim, with the key published in
[`keys/public-server.key`](keys/public-server.key) and normal certificate
validation. Run it with `LUNCO_NETCODE_KEY_FILE` pointing at a copy of that
file and with the CA certificate of step 5. The key is public: it protects
nothing, so a private server needs a key of its own. Every LunCoSim without a
configured key dials other computers with the published one, so any server that runs
with it is open to everybody.

---

## 8. Verify from a native client

```bash
luncosim-server --connect sandbox.lunco.space:5888 --api 4102
```

The client needs the host's netcode key. It has the public server's; for any
other host set `LUNCO_NETCODE_KEY_FILE`. `NetworkStatus` on its API reports
`connected` and `scene_admitted`; `/api/ready` reports `ready` without a fault.
The client downloads the scene files from the address the host advertises:
with `LUNCO_ASSET_BASE_URL=/scenario-assets/` that is
`https://sandbox.lunco.space/scenario-assets/` (the nginx proxy of step 6), so
the client must connect by the host name the certificate names. A host without
the proxy leaves `LUNCO_ASSET_BASE_URL` and `LUNCO_ASSET_BIND` unset, advertises
`http://<its address>:5889/scenario-assets/`, and needs TCP 5889 open.

## 9. Verify from a browser

Open `https://sandbox.lunco.space/`. The page joins the server by itself: its
`scenes.json` has `"connect": ":5888"`, a port on the host that serves the page.
The page tries to join up to six times, because a poor connection can lose an attempt.
The scene and its files come from the server through `/scenario-assets/`. The
journal should log `New connection on netcode … sent N-entity state baseline …
client connected`, and the replicated scene appears.

| Address | What the page opens |
|---|---|
| `/` | the server named by `connect` in `scenes.json`; without that entry its `default` scene |
| `/?connect=<host[:port]>` | that server |
| `/?scene=<path>` | that scene, alone |
| `/?scene=none` | nothing |

`scenes.json` can be edited on the box without a rebuild. `LC_CONNECT=<address>`
sets the entry at build time, and `LC_CONNECT=none` leaves it out. The status
bar shows why a connection failed.

The page and the server must be the same build: the handshake refuses another
wire version. Deploy both together.

---

## Appendix — local / self-signed dev cert (WebTransport)

Production uses a real Let's Encrypt CA cert (above), so browsers validate the
WebTransport host via the normal chain — **no digest / URL `#hash`**. On
**localhost / LAN dev** there is no CA, and WebTransport (HTTP/3 = QUIC) **mandates
TLS with no plaintext mode** — `--ignore-certificate-errors` does *not* cover QUIC.
You must use a self-signed cert via Chrome's `serverCertificateHashes` path. Read this
before debugging a handshake in development:

1. **CA trust does NOT help the hash path.** If the wasm client sends a non-empty
   `serverCertificateHashes`, Chrome takes the **hash-only** path and *ignores* CA
   validation — a CA-trusted (long-lived) cert is then *rejected*. For dev you use
   the hash, not `mkcert`/CA. (`mkcert -install` helps `wss://` WebSocket dev, not
   WebTransport.)
2. **`serverCertificateHashes` constraints (all required):** ECDSA **P-256**, X.509
   **v3**, validity **< 14 days**, and `SHA-256(DER cert)` must equal the hash the
   client sends. Use `-days 13` (14 is the boundary — sample certs often ship stale).
3. **The digest reaches the client at runtime.** The browser client reads it from
   the URL hash (`?connect=…#digest`, see `connect_link.rs`), so a new certificate needs
   no wasm rebuild. Native dials by `SocketAddr` + digest; browser dials a hostname
   URL (`wt_client`) so a real CA cert validates with no digest at all.
4. **Background-tab throttling drops WebTransport** (keepalive lapses → server times
   the client out). Keep the tab foregrounded for interactive testing.

For LAN-by-IP dev, generate a fresh short-lived ECDSA P-256 cert, start the host
with it, and pass its SHA-256 digest to the browser client via the connect URL hash.

## Redeploy (new build)

```bash
# rebuild (step 1), then:
rsync -av target/release/luncosim-server $DEST:/opt/lunco/luncosim-server && sudo systemctl restart lunco-server
rsync -av --delete dist/luncosim/ $DEST:/opt/lunco/web/luncosim/   # no restart needed
```

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| Journal reports `host startup rejected`; no network listener | Fix the named TLS/bind/key configuration. Both TLS env paths must be supplied, PEM/key must be valid and match, and the key must be PKCS#8. Restart after fixing it. |
| Service refuses a public bind | The development netcode key is active. Set `LUNCO_NETCODE_KEY` or `LUNCO_NETCODE_KEY_FILE` to a non-zero 32-byte key before setting `LUNCO_NET_BIND`. |
| The page loads but does not connect, or reports a `WebTransport` error | UDP 5888 not open (`ufw allow 5888/udp`), or a NAT/cloud security-group UDP rule missing. |
| `host listening` but baseline is `0-entity` | scene loaded but no dynamic bodies tagged — check the scene actually spawns rovers/props. |
| Cert renewed but browser still sees the old expiry | deploy hook didn't run/restart — check `/etc/letsencrypt/renewal-hooks/deploy/lunco-server.sh` is executable and `journalctl -u lunco-server` shows a restart at renew time. |
| Native client connects but never admits the scene; its log says `giving up on scenario asset` | The advertised scene-file address is not reachable from the client: the nginx `/scenario-assets/` proxy is missing, the client connected by IP while the host advertises a path, or TCP 5889 is closed on a host without the proxy. |
| `wasm` 404 / wrong MIME | `/etc/nginx/mime.types` has no `application/wasm` line, or bundle not under `/opt/lunco/web/luncosim`. |

See also: `src/server.rs` (cert handling),
`../lunco-luncosim/src/bin/luncosim.rs` (`--no-ui` headless wiring).
The deploy config files live in `../../scripts/deploy/`.
