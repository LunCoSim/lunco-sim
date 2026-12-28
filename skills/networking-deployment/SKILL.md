---
name: networking-deployment
description: Configure, smoke-test, or deploy LunCoSim networking, the headless server, WebTransport, multiplayer sessions, TLS, or host/client launch. Use for remote simulation, networking feature builds, firewall, service, and deployment questions.
---

# Networking and deployment

Read [`crates/lunco-networking/DEPLOY.md`](../../crates/lunco-networking/DEPLOY.md),
the networking [`README.md`](../../crates/lunco-networking/README.md), and the
[synchronization contract](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#mounted-scene-and-connection-lifetime) before editing. `lunco-networking` owns
transport/session behavior and `lunco-networking-sync` owns the transport-neutral
replication runtime; the deployment guide owns service and TLS facts.

## Local validation

- Build the required production target with the documented `networking` feature
  and use the resulting binary; do not infer network behavior from a GUI-only
  build.
- Preserve the transport-only Lightyear composition in the workspace dependency:
  LunCoSim owns typed snapshots, control-frame replay and interpolation. Do not
  enable Lightyear's optional ECS replication, prediction or interpolation stack
  alongside those owners. Native and browser peers use the same message/channel
  registration contract.
- Networking is explicit on every launcher: use `--host` or `--connect` only
  for an authorized network session. Headless desktop, scene tests and the
  dedicated launcher stay local otherwise. Follow the
  [startup and endpoint admission contract](../../docs/apps/luncosim/OPS.md#3-run-the-server).
  Cover malformed/conflicting CLI flags and browser overrides with the generic
  `network_mode_configuration_`, `network_endpoint_configuration_`, and
  `network_endpoint_socket_family_` tests.
  The Windows nightly job runs the exact network admission regressions,
  including unpaired native argument surrogates and drive/UNC TLS paths.
  Prove public `JoinServer` rejection preserves the prior connection through
  the production command surface; an unresolvable valid hostname is a transport
  failure after admission, rather than a syntax rejection.
- Use [`scripts/net_smoke.sh`](../../scripts/net_smoke.sh) or
  [`scripts/run_host_client.sh`](../../scripts/run_host_client.sh) for the
  narrowest real host/client check. Give every controllable process an explicit
  free API port and clean up through the API `Exit` command.
  The bounded smoke harness reserves its QUIC port and the following two API
  ports, verifies process ownership, and verifies release when both peers exit.
  It covers shared-client batch rejection, undeclared wire-batch refusal, ordered writes and reliable release,
  and delayed/invalid packet refusal.
  The host records a session-input capture for the whole run and must reproduce
  the driven rover's position from its records alone. The run also covers two
  partial writes of one tick, an endpoint deleted with input queued for it
  while another rover keeps being driven, a host takeover without an avatar
  link, a late packet of the client's earlier possession, a host that ticks at
  a third of its client's rate, and a final write whose first send is dropped.
  The client logs `[test] RESULT: PASS` and
  the host `[test] HOST RESULT: PASS`.
  The harness commits an empty scene through the shared Clear lifecycle before
  creating runtime fixtures, so session inputs have a real scene generation.
- [`scripts/api/test_network_session.py`](../../scripts/api/test_network_session.py)
  is the real-scene gate for the headless server: a host and a client process
  share the bundled Twin, and the gate checks scene download and admission,
  fault-free readiness, undriven rovers resting where the host has them,
  host-driven and client-driven rovers ending at one position on both peers,
  the client's copy of its own rover holding still at rest,
  the host capture of the client's writes, refused takeover and the client's
  notice of a refusal, pause, resume and rate changes from either peer with the
  paused pose, a client that keeps the pace of a host starved of processor time,
  release of a silent client's rover and of an exited client's
  rover, a client that joins a paused host, and that a client with another
  netcode key is not admitted. Build
  `lunco-luncosim-server` first; `--port` chooses the four ports it uses.
- [`scripts/api/test_network_window_client.py`](../../scripts/api/test_network_window_client.py)
  is the gate for a user at a client's window: it joins from the running
  application and uses pointer and key input to select a rover, take it with a
  double click, drive it on the host and give it back, and checks a refused
  takeover, a rover sent to a destination and stopped, a second window whose
  view the first one follows, that leaving closes the
  host's scene without an error, and the reason of a failed connection. It needs both
  `luncosim-server` and a networking build of `luncosim`.
- [`scripts/api/test_network_browser_client.py`](../../scripts/api/test_network_browser_client.py)
  is the gate for a page and a desktop client in one session: Chrome opens the
  web build, which joins the server of its deployment and takes the files from
  the host; then each client drives a rover that the other one sees, and closing
  the page frees its rover. It needs `luncosim-server`, Chrome and
  `./scripts/build_web.sh build luncosim`.
- The status bar and **File → Network** show `NetStatus`, which the simulation
  mirrors to the window. **Connect to the global server** dials
  `PUBLIC_SERVER_ADDRESS` with the key published in
  `crates/lunco-networking/keys/public-server.key`. That server must run with
  this key and a CA certificate, because the button pins no digest.
- A host reports ten times a second how far it has simulated and the rate it
  achieves. While that is below the requested rate, its clients step at the pace
  that keeps their distance to it (`lunco_networking_core::host_pace`), and
  `NetworkStatus.host_rate_share`, the status bar and the menu name the slow
  server. The requested rate of the session does not change.
- **File → Network** lists the other users, each with **Follow**
  (`FollowUserView`): the window then shows what that user's camera sees, until
  the user moves, picks another camera, takes a vehicle or stops. Every client
  reports its scene camera for interest management; the host passes it on only
  to the followers of that user (`lunco_networking_sync::user_view`).
- A client binds a vehicle as soon as its user takes it and awaits the host's
  answer: a refusal, or a table that gives the vehicle to another session, ends
  the binding. The host's scene ends with the mount it was downloaded to, so
  leaving, a lost connection or another Twin on the host closes it; a scene the
  user opened from elsewhere stays.
- Start a headless host with its Twin: `luncosim-server --twin DIR --host PORT
  --api PORT`. Without `--twin` or `--scene` the server has no scene and
  clients receive none.
- A host publishes its open Twin only when `twin.toml` carries a `uuid`. With
  `--twin DIR` a headless host without one refuses to start; pass
  `--add-twin-uuid` once to add it. A running host that opens such a Twin raises
  `TWIN_UUID_MISSING` as an error in Recent Events and sets
  `NetStatus.last_error`; `AddTwinUuid` adds the UUID, opens the Twin again and
  publishes it to connected clients. A client mounts the
  published scene read-only without a workspace Twin, so its embedded scripts
  are owned by the scene alone.
- Read either peer with the `NetworkStatus` query: role, endpoint, peers,
  `last_error`, `scene_admitted`, the sessions with their authority, which
  session controls which endpoint, and on a client the commands the host
  refused (`refused`, `refused_total`).
- The host frees a client's endpoints at once when the client leaves or exits,
  and after `control_silence_secs` (1.5 s) without a packet from
  it. The transport drops a silent connection after 5 s.
- Session timing is the `network_timing` section of `settings.json` in the
  configuration directory (`LUNCOSIM_CONFIG`), read at startup:
  `control_silence_secs`, `control_resend_secs`, `control_resend_window_secs`,
  `snapshot_refresh_secs`. The ranges are in
  [`crates/lunco-networking/README.md`](../../crates/lunco-networking/README.md);
  a section with a value outside its range is refused with a warning and the
  defaults apply.
- Scene files reach a client over the host's HTTP asset listener
  (`LUNCO_ASSET_PORT`, default 5889), which every `networking` build with
  `transport-http` starts. The in-session chunk path serves only a host that
  advertises no asset URL, at about 256 KiB/s. An advertised path such as
  `/scenario-assets/` is the HTTPS origin of the host: the browser resolves it
  against its page, a native client against the host name it connected to.
- A client renders remote bodies behind the host by 0.18 s plus the measured
  lateness of the link's snapshots (`ProxyPlaybackClock`). To judge smoothness,
  record one moving body on both peers with wall-clock stamps and compare how
  the client's delay behind the host changes, not the raw distance.
- A client simulates the vehicle it drives itself, root and every jointed
  link, so it answers at once; each snapshot is compared with what the client
  predicted for the same instant and an error above 3 cm is drained in small
  steps. The two-process gate fails when the client's copy of the rover it
  drives trails the host's. To judge it over a real link, record the driven
  rover on both peers: the client's copy stays within a few centimetres of the
  host's path and never steps backward.
- A client takes the host's simulation tick at the handshake and from later
  snapshots; Modelica and FMI participants stay frozen across that move
  (`SimulationTimeline::adopt_tick`).
- The wire handshake carries `WIRE_VERSION` (`lunco-networking-sync`) and the
  session-input archive `ARCHIVE_VERSION`; mismatched versions reject, so the
  host, the desktop apps and the browser build are updated together. Writes and releases use one per-vessel sequence.
  Incoming packets only buffer; the fixed co-simulation owner commits the earliest
  action once and acknowledges after success. Prediction and wire capture consume
  committed receipts. Replay requires the enrolled control surface to match and
  preserves unrelated pose/velocity state. Use the generic control-frame and
  lifecycle tests before the real two-peer gate.
- `SetPortsBatch` is an atomic authoritative simulation operation, with an
  existing local-embodiment exemption only when every client target is local.
  It has no network channel. Shared client and authenticated peer batches reject
  before mutation; use single-target sequenced controls for network input.
- Keep `--api` local unless the deployment contract explicitly requires a
  tunnel or authenticated remote boundary. Never expose the admin API merely
  to make WebTransport work.
- Manifest admission captures indexed paths and `FileClosureLimits`; the
  existing task performs dependency reads, re-rooting and hashing. An exact
  still-active Twin build failure surfaces through `NetStatus.last_error` and
  its runtime diagnostic, without publishing a partial manifest. Cover
  `scenario_manifest_preparation_rejects_missing_documents_and_invalid_limits`
  and the generic asset closure budget/error seam. See the
  [closure contract](../../docs/architecture/16-document-identity-and-collaboration.md#dependency-closure-separates-asset-traversal-from-usd-interpretation).

- Check exact transport and mount admission at both the wire producer and its
  real scene/document consumer. Preserve typed `ReplicationScope` internally;
  use the protocol adapter only at serialization. Application is valid only in
  a scene-free world; missing Twin ownership must reject visibly.
- Cache persistence uses the [storage atomic-write contract](../../crates/lunco-storage/README.md#usage). Cover concurrent replacement at that generic owner before relying on detached cache writes.
- Revision and catalog work follows the [cache owner contract](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#revision-cache-and-catalog). Pass `ScenarioCacheLimits.max_record_bytes` to native/OPFS `read_bounded` before decoding metadata. Cover UUID/revision isolation, conflicting same-name mounts, out-of-order metadata completion, retention, corrupt/oversized records, and the OPFS configuration with generic temp fixtures.
- For lifecycle work, cover old-mount rejection, same-source reopening, exact
  connection replacement, deferred spawn/replay retirement, asynchronous result
  cancellation, and prediction-buffer teardown at their generic owners. The
  scene-free `net_smoke` harness covers Application traffic; it does not prove
  Twin reload behavior. Use an owned host/client session for that acceptance.
  The native client's initial Disconnected component is not a failed attempt:
  the adapter installs its exact attempt lease after spawn and before Connect.
  Cover initial publication, failed attempts, connected drops and replaced-client
  callbacks with `client_attempt_lease_ignores_initial_state_and_retires_only_its_connection`.
- Preserve `SyncInboxEntry` connection provenance through deferral and retry.
  Host journal replay reads `JournalIngressOrigins` rather than guessing an
  owner from retained history. Run status requires the immutable experiment
  origin and current admitted owner. Cover EntryId reuse and exact
  `ReplicationOwnerRetired` teardown at the generic transport seam.

## Production deployment

Host admission validates native TLS paths, PEM/key matching, bind restrictions,
and netcode keys before creating a listener. Invalid explicit configuration
rejects visibly through `NetStatus.last_error`; check listener admission rather
than process liveness alone. `JoinServer` rejects invalid endpoint/key/pin configuration
before replacing the current connection. Pins cross the transport boundary as
validated 32-byte values, and the invite digest belongs to the session status.

Follow the deployment guide's exact binary, asset, cache, service-account,
firewall, TLS, and nginx layout. Use a real non-development netcode key before
binding a public interface. Verify service logs, certificate renewal, client
connection, and the authenticated API path. A successful local compile is not
deployment evidence.

Update a server that is already set up with `scripts/update_server.sh
<user@host>`, after building both release bundles. It needs no root password when
the setup named the login with `--deploy-user`, and restores the previous
version if the new one does not become ready.

Networking policy belongs in the networking/deployment owners and authored
scenario policy remains in Rhai. Do not add a second transport, silently open a
port, or claim multiplayer support from a single-process smoke test.
