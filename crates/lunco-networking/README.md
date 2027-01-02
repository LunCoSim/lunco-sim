# lunco-networking

> Status: Active · Audience: contributors on networking and replication

Multiplayer for LunCoSim: Lightyear 0.31 over WebTransport, for the native host, the
dedicated server (`luncosim-server`) and the browser client. LunCoSim owns snapshot
replication, prediction and reconciliation; Lightyear's ECS plugins for them are off.
**Domain crates never import this crate.** They use typed `#[Command]`s and components;
this layer handles format, authority and protocol. [Implementation
status](#implementation-status) says what is built and [Known gaps](#known-gaps-open)
what is not.

| Document | Content |
|---|---|
| [DECISIONS.md](./DECISIONS.md) | Decisions and their reasons |
| [SYNC_ARCHITECTURE.md](./SYNC_ARCHITECTURE.md) | The seven mechanisms (M1–M7), the case matrix, the tick pipeline, and how to choose a mechanism for a new feature |
| [USD_REPLICATION_POLICY.md](./USD_REPLICATION_POLICY.md) | Which bodies replicate, and the `lunco:net:*` exceptions |
| [DEPLOY.md](./DEPLOY.md) | The public server: certificates, network, services |
| [ROS2_BRIDGE.md](./ROS2_BRIDGE.md) | Design of a ROS2 bridge; not built |

---

## Table of Contents

- [Architecture Overview](#architecture-overview)
- [Transport Abstraction (as-built)](#transport-abstraction-as-built)
- [Authentication & Authorization](#authentication--authorization)
- [ECS Replication Model](#ecs-replication-model)
- [Authority & Possession](#authority--possession)
- [Client-Side Prediction (as-built)](#client-side-prediction-as-built)
- [Entity Identity Mapping (as-built)](#entity-identity-mapping-as-built)
- [Planned subsystems (not built)](#planned-subsystems-not-built)
- [Existing Solutions Evaluated](#existing-solutions-evaluated)
- [Implementation status](#implementation-status)
- [Known gaps (open)](#known-gaps-open)
- [Cargo feature](#cargo-feature)
- [References](#references)

---

## Architecture Overview

| Crate | Part |
|---|---|
| `lunco-networking-core` | Prediction, reconciliation and session state |
| `lunco-networking-scenario` | Wire contracts of the scenario manifest and its assets |
| `lunco-networking-sync` | Transport-neutral runtime: codec, command capture and apply, snapshots, journals, asset transfer |
| `lunco-networking` | Lightyear transport adapter and connection lifecycle |

Commands never carry their origin. A local system triggers a command directly. A remote
one arrives as a serialized `SyncCommand`; the host resolves the connection to its
session, checks `CommandPolicyRegistry` and then triggers the same command.

---

## Transport Abstraction (as-built)

**SHIPPED.** We picked **one backend — Lightyear 0.31 — and committed to it** (no
runtime backend-swap abstraction; see [DECISIONS.md D1](./DECISIONS.md)). Domain crates
still never import it: they speak only the semantic API, and everything below
`Peer { SessionId }` is transport-erased.

```
  browser client ──WebTransport (hostname URL + CA cert) ──┐
  native client  ──WebTransport (SocketAddr + digest)   ───┤──▶ [accept] ──▶ Peer{SessionId}
  host's own client (listen-server)  ───────────────────────┘    ──▶ replication + commands
                                                                  (transport tag = diagnostics only)
```

The sync runtime is **transport-agnostic** (`lunco-networking-sync`: codec, command
capture/apply, state snapshots, journals, and asset transfer — no lightyear dep).
The reusable manifest and asset wire contracts live in `lunco-networking-scenario`,
so a transport or cache consumer can depend on those contracts without compiling
the state-sync runtime.
The lightyear adapter ferries pre-serialized `sync::SyncEnvelope`s between
`SyncOutbox`/`SyncInbox` and one `Frame` message on three channels: reliable `CmdChannel` commands,
best-effort `SnapChannel` snapshots/continuous input, and reliable `BulkChannel`
asset traffic. Lightyear's optional ECS replication, prediction and interpolation
features are disabled; LunCoSim's typed runtime owns those operations.
Above the `Peer` boundary nothing branches on which transport a client used.

As-built transport is **WebTransport only** (QUIC/TLS, browsers *and* native):

| Profile | Build | Transport role |
|---|---|---|
| Native host (listen-server) | `networking` (+ `ui`) | full client+server WebTransport |
| Dedicated server | `networking`, no `ui` (`target/debug/luncosim-server`) | server WebTransport, headless |
| Browser (wasm) | `networking`, client-only | client WebTransport — `wt_client` dials a **hostname URL** so a real CA cert validates with no digest (lightyear's built-in IO is IP-only) |

Launchers select networking explicitly; headless mode alone stays local. See
the [startup and endpoint admission contract](../../docs/apps/luncosim/OPS.md#3-run-the-server)
for flags, typed endpoint validation and rejection behavior.

---

## Authentication & Authorization

The host maps a connection to an authenticated session (`SessionId`) and never trusts an
identity that a client writes into a message. A peer joins with the `Observer` role; its
profile name is only display data.

`CommandPolicyRegistry` (`lunco-core-session`) decides for each command, and for the
capabilities `JournalEdit` and `AssetOffer`, which role is needed and whether the caller
must own the target. A command without an entry is open to every authenticated peer. A
deployment tightens one with `CommandPolicyRegistry::set_override`, and the Rhai hook
`rbac.authorize` can restrict further but never allow more. It is also asked
when a peer reaches beyond the authored `Controls` of a vehicle: `ControlAnything` for
taking control of an endpoint without them, `WriteAnyPort` for writing a port they do not
name. A public server refuses both. Only declared channel types
are accepted from a peer.

A user can prove that they own a Solana wallet. The host then knows its address for that
session; it gives no role by itself. See [`lunco-sign-in`](../lunco-sign-in/README.md).

The local HTTP API has no user authentication; see
[`open-rbac-not-enforced`](../../docs/reviews/open-rbac-not-enforced.md).

---

## ECS Replication Model

**Replication policy is derived from the USD scene.** Every non-static rigid body replicates by default
(host-authoritative; clients see a smoothly interpolated proxy); articulated rovers
replicate per-link; cosim-driven bodies are marked opaque automatically. Scene authors
hand-author only *exceptions*, via `lunco:net:*` attributes. The complete contract —
default derivation table, override attributes, internal markers (`NetReplicate`,
`NetExcluded`, `ArticulatedVehicle`/`Link`, `NotPredictable`), and the load/membership
pipeline — lives in **[USD_REPLICATION_POLICY.md](./USD_REPLICATION_POLICY.md)**. The
broader command/op vs state-replication split is in
**[SYNC_ARCHITECTURE.md](./SYNC_ARCHITECTURE.md)** (M1–M7).

---

## Authority & Possession

Control authority runs through the server so the host can arbitrate one active
session per endpoint. `SessionRegistry` stores the stable global-id ownership
table. A generic `ClaimControl` or `ReleaseControlClaim` command crosses the
same reflected command path as `AcquireControl`; the host applies the session
transition and broadcasts the resulting ownership snapshot. `AcquireControl`
adds avatar `ControlLink` and camera composition on top of that generic
transition.

A client applies its own commands at once and the host decides. When the host
does not apply a client's command (authorization, a refused claim, a handler
error), it answers that client with `CommandRefused`. The client logs a
warning, shows a notification and lists the refusal in `NetworkStatus`
(`refused`, `refused_total`).

A session's control ends with the session. A client that leaves or exits closes
its connection first, so the host frees its endpoints at once. A client the host
has not heard from for `control_silence_secs` (1.5 s) keeps its control, but
its vehicle stops acting on the last input. So a web page that loads something
for some seconds drives on when it is back. The control ends with the
connection, after 30 s without a message from the client.

The timing of a session is the `network_timing` section of the settings file
(`settings.json` in the configuration directory, `LUNCOSIM_CONFIG`), read at
startup. A host or client on a slow link widens it there:

| Setting | Default | Range | Read by | Meaning |
|---|---|---|---|---|
| `control_silence_secs` | 1.5 | 0.5–4.5 | host | Silence after which the vehicle a client controls stops acting on its last input. |
| `control_resend_secs` | 0.1 | 0.02–2 | client | Interval at which the newest unacknowledged control action is sent again. |
| `control_resend_window_secs` | 5 | 1–60 | client | Time after which the resend stops and is reported. Longer than the interval. |
| `snapshot_refresh_secs` | 2 | 0.2–60 | host | Time after which a body's unchanged pose is sent again. |
| `view_range_m` | 1000 | 100–10 000 000 | host | Distance in metres from what a user sees up to which moving bodies are sent. Farther away a body keeps its last place there and leaps when the view comes near; a world whose users cut between distant places sets it to its own size. |

A section with a value outside its range is refused with a warning, removed
from the file, and the defaults apply.

Ownership/authority is mechanism **M3** (totally-ordered-from-authority) in
[SYNC_ARCHITECTURE.md](./SYNC_ARCHITECTURE.md). Note: *ownership ≠ predictability* — owning
a cosim-driven entity still makes it interpolated (opaque), not predicted.

---

## Client-Side Prediction (as-built)

Client-side prediction is implemented. The mechanism context is
[SYNC_ARCHITECTURE.md §4.1](./SYNC_ARCHITECTURE.md); this section is the
canonical summary of the shipped shape:

- **Predict-all-vehicles membership** — three disjoint, client-only sets:
  - *Owned, actively driven* (`OwnedLocally`): the vehicle this client drives is simulated
    locally as a whole — its root and every jointed link (suspension, knuckles, wheels), with
    the real joints, drive torques and tire contact — so it answers the driver at once instead
    of after the round trip. It stays in this set while a control level is held and the
    vehicle moves faster than 0.1 m/s or 0.1 rad/s, and for four seconds after the last level
    is released or the vehicle slows below that. A parked vehicle therefore follows the host
    again and rests exactly where the host has it. With a control still held it is predicted
    again once the host moves it faster than 0.3 m/s or 0.3 rad/s. Each snapshot carries the input `seq` the host
    last applied and the number of host steps that have integrated it; the client compares
    the snapshot with the state it predicted the same number of steps after it integrated that
    `seq` (the same instant on both timelines, so the latency lead cancels and a held input
    is checked on every snapshot). Inside a dead-zone nothing is corrected: 3 mm at rest plus
    10 mm for each m/s of the host's speed, and 1.1°. A larger error is applied to the present
    pose and velocity and to the recorded history, and the vehicle's links move with it. The
    pure decision is `lunco_networking_core::reconcile_decision`.
  - *Loose props and single-body remote rovers near a body this client drives*
    (`PredictedDynamic`): run local avian `Dynamic`, so they **yield** to a push in the step
    it happens. Each snapshot is compared with the state predicted for the same instant, by
    the driven vehicle's rule. A prop goes back to following the host once it rests on both
    peers, or once this client simulates no vehicle of its own.
  - *Everything else* (interpolated proxies): kinematic, **velocity-driven** toward the
    snapshot curve each tick (not teleported), so motion enters contact resolution.
    Cosim-opaque bodies (`NotPredictable`) are never predicted.
- **Proxy playback instant.** `ProxyPlaybackClock` renders proxies at host time minus a
  delay, advancing at this peer's own fixed rate. Each snapshot arrival measures the
  host-minus-local clock offset; the least-delayed arrival of the recent window stands for
  the host clock, and the worst lateness of the recent arrivals is added to the 0.18 s
  baseline delay (0.5 s at most). A late or early snapshot changes the delay through a
  correction of at most 5 % of real time, so jitter never shows as a speed change.
  The render instant never goes back in time except across a clock snap.
- **Stopped simulation.** The host gathers one more snapshot when its simulation
  stops, so peers hold its final poses. A stopped client takes no fixed tick, so
  `settle_proxies_while_stopped` seats each kinematic proxy on the newest sample
  and moves the render instant there. After a resume the instant waits until the
  playback clock reaches it; a proxy rests for the playback delay and does not
  step back.
- **Correction is physics-space, never render-space.** A diverging reconciler does not touch
  `Transform`; it parks the delta in `PendingCorrection` and `drain_pending_corrections`
  (FixedUpdate, pre-solve) bleeds it into avian `Position`/`Rotation` at a hard cap
  (≤2.5 cm / ≤0.9° per tick, τ≈0.12 s) → smooth, contact-safe slide. Only a gross desync
  (>6 m) seats directly.
- **★ Load-bearing invariant — never write `Transform` from game/netcode.** The client
  enables avian `PhysicsInterpolationPlugin::interpolate_all()`, so
  `bevy_transform_interpolation` owns every `Transform`; any external `Transform` write resets
  that body's easing → client-only jitter. All correction goes through
  `Position`/`Rotation`/velocity. (This is the single most important client-side sync
  invariant.)
- Control frames come from the co-simulation input owner once committed. Writes
  and named/all releases share a per-vessel sequence; ingress only buffers, and
  the host commits one earliest action per fixed tick, at the producer's
  spacing from the action before it. Acknowledged prefixes may
  be retired without losing the sequence high watermark.
- Atomic `SetPortsBatch` is available to authoritative simulation hosts and
  batches consisting exclusively of existing local embodiments. Shared client
  targets reject before mutation, and authenticated peer batches are not a wire
  command. Network port controls use the single-target ordered stream.

---

## Entity Identity Mapping (as-built)

> **The law:** an entity's network identity is a pure function of its **provenance**.
> Deterministic derivation is the default; server allocation is the rare exception for
> entities genuinely born at runtime. If two peers load the same content, they
> independently arrive at the **same ids** with zero coordination.

The problem this solves: Bevy `Entity` ids are process-local (an index into one World's
storage — meaningless across processes, like a file descriptor). `GlobalEntityId` is the
stable cross-process identity, derived as follows:

- **`Provenance`** (in `lunco-core`) is a required component of any networked entity, a
  small closed set:
  - `Content { namespace, source, path }` — instantiated from shared content (USD today;
    glTF/procedural future). The id is a hash of namespace, source and path. Spawned **locally** on
    each peer; spawn is **not** replicated, only state is.
  - `Derived { parent, role }` — deterministic sub-part (rover→wheels, runtime-instance
    descendants). The id is a hash of the parent id and the role; follows the parent.
  - `Authoritative` — born at runtime, not derivable. Id is **server-allocated**; spawn
    **is** replicated to clients.
  - `Local` — camera/gizmo/selection/preview. No global id, never networked.
- **Enforced by design, not convention.** `GlobalEntityId` has no public integer
  constructor — it is minted only by the identity layer from a `Provenance`, or received
  from the authority. A new content format uses its own `Provenance::Content` namespace;
  the identity code stays as it is.
- **The hash** (`lunco-core/src/identity.rs`) is fixed FNV-1a (never `DefaultHasher`), folded to **53 bits**
  (JS-safe), over canonicalized bytes so it is byte-identical across desktop/wasm. 53-bit
  collision handling is per [DECISIONS.md D3a](./DECISIONS.md) (debug-time check at load;
  revisit only near ~10⁶ entities).
- USD as-built: `lunco-usd-bevy::instantiate_usd_prim` stamps
  `Provenance::Content { namespace:"usd", source:<stage asset path>, path:<prim path> }`.
  Runtime-spawned instances get an authoritative root id (replicated) and `Derived`
  descendants (per-peer reconstructible) — the USD-standard hierarchical-identity model (see
  [USD_REPLICATION_POLICY.md](./USD_REPLICATION_POLICY.md) and [DECISIONS.md D3/D4](./DECISIONS.md)).

`OpId` (operation ordering) stays separate from `GlobalEntityId` (entity identity) — don't
conflate them.

**Design rule that still holds: `GlobalEntityId` is a component, never a field type.**
Domain code uses `Entity` everywhere (queries, `Wire.source`, `ControlLink.target`,
`ChildOf`); the networking layer reads `GlobalEntityId` only when crossing boundaries
(serialize, command resolution, edit logging). Putting `GlobalEntityId` in component fields
would force a HashMap lookup into every system iteration — Bevy needs `Entity` for component
access regardless.

---

## Planned subsystems (not built)

- **Merging of concurrent text edits.** Two people who edit the same Modelica text need a
  CRDT; the plan is `yrs` documents on a channel of their own (**M5**). There is no `yrs`
  dependency.
- **Compression stack.** Three layers — semantic (position quantization `DVec3`→`u16×3`,
  smallest-three quaternions, delta encoding, dead reckoning, bit-packed bools, varint ids,
  command dictionary; ~5–10x), protocol-level (~2–3x), and LZ4/Zstd with per-channel threshold
  policy (~1.5x). Today snapshots carry absolute f64 position and velocity and the solver's
  f32 rotation in an explicit semantic reference frame, with **no** quantization or LZ4: a
  client that takes a body over starts its own simulation from these values.
- **Interest tiers.** Each peer gets snapshots only of the bodies near its view
  (`NetworkConfig`: enter at 1000 m, leave at 1500 m, recomputed at 5 Hz; bodies it owns
  or predicts are always included). A body that leaves stays at its last pose on that
  client. Different rates for different distances are not built.
- **Space-standards compatibility (CCSDS / PUS / XTCE / YAMCS).** A three-layer model: the
  internal game protocol (opaque to YAMCS), an XTCE schema auto-generated from Bevy `Reflect`
  types, and a CCSDS packet stream pushed to YAMCS over WebSocket. The structural mapping is the
  durable design artifact:

  | LunCoSim type | XTCE concept | CCSDS field |
  |---|---|---|
  | `Port` (f64) | `FloatParameter` | 64-bit engineering value |
  | `SimConnection` (factor + offset) | `PolynomialCalibrator` | calibration coefficients |
  | Typed Command / type / fields | `MetaCommand` / name / `ArgumentList` | TC packet / APID / data field |
  | `Session` / `AuthRegistry` | PUS User Management | service type 1 |

  A `Port` carries the engineering value in `f64`, and that is what crosses the bridge.
  Narrowing it to a fixed-width raw register (the `IntegerParameter` an XTCE encoding may
  call for) is an **encoding concern of the bridge**, described by the calibrator a
  `SimConnection` maps to — the simulation itself models no register width. No code in
  `src/` yet.

---

## Existing Solutions Evaluated

**Decision: don't replace ROS2/DDS — bridge to it.** LunCoSim stays Bevy ECS internally
(one binary, headless and browser builds, `f64` positions) and communicates with ROS2
nodes / DDS publishers over a transparent bridge. This mirrors NASA VIPER's **cFS (flight) +
ROS2 (autonomy)** hybrid: `lunco-port-core` ports + typed commands ≈ cFS Software Bus,
domain crates such as `lunco-mobility` ≈ ROS2 nodes, networking layer ≈ the bridge. Bridge design
is in **[ROS2_BRIDGE.md](./ROS2_BRIDGE.md)**; the backend choice is in **[DECISIONS.md D1](./DECISIONS.md)**.

Standards landscape (all bridge-side, **not built**): CCSDS Space Packets, XTCE
(CCSDS 660.0), PUS (ECSS), DDS (OMG), cFS Software Bus UDP, F Prime serialization, CCSDS
Time, CFDP file delivery.

---

## Implementation status

| Capability | Status |
|---|---|
| Transport, replication, sessions and command policy, identity | Built |
| Client-side prediction and reconciliation | Built, see [Client-Side Prediction](#client-side-prediction-as-built) |
| Interest management | Built: one radius per peer. Rate tiers are not built |
| Shared document edits | Built: authored entries of the Twin journal go to every peer, and a peer that joins gets the whole journal (`lunco-networking-sync::journal_plane`) |
| Merging of concurrent text edits, networked undo | Not built |
| Compression (quantization, delta, LZ4) | Not built; snapshots carry full-precision state |
| CCSDS/XTCE/YAMCS bridge, ROS2/DDS bridge | Not built; no code |
| User interface | The workbench owns the Network menu, the connection status and the connect-link prompt; this crate has none. There is no peer-list or interest panel |

---

## Known gaps (open)

The current model uses authoritative state replication and local prediction.
No peer re-simulates past steps.

- **Input delivery under loss.** Sequenced host buffering and reliable releases
  are implemented. Continuous writes use an unreliable stream, and the client
  resends each vessel's newest action until a snapshot acknowledges it. A
  release fences late older writes; invalid actions cannot mutate a valid
  prefix or advance the acknowledgement, and end only their own vessel's
  stream. An explicit de-jitter delay remains a delivery improvement. See
  [live session delivery](./SYNC_ARCHITECTURE.md#live-session-delivery).
- **Deferred (acknowledged, not built):** rover↔rover collision under prediction (accept the
  snap for now), server-rewind lag compensation (no shooting → low priority), real input
  validation / anti-cheat (LAN co-op; clamp inputs server-side).

---

## Cargo feature

Networking is an **opt-in Cargo feature** (`networking`) that gates the sync layer only —
single-player compiles it out entirely (see [DECISIONS.md D7](./DECISIONS.md)). The
only transport is WebTransport. Only clients predict.

---

## References

- [lightyear](https://github.com/cBournhonesque/lightyear) — the backend: WebTransport, messaging, netcode and connection clock synchronization
- [yrs (Yjs Rust)](https://github.com/y-crdt/y-crdt) — CRDT-based collaborative editing (planned)
- [CCSDS 133.0-B-2 Space Packet Protocol](https://ccsds.org/Pubs/133x0b2e2.pdf) — 6-byte primary header standard
- [CCSDS 660.0-B-2 XTCE](https://ccsds.org/Pubs/660x0b2.pdf) — XML Telemetric and Command Exchange
- [YAMCS](https://docs.yamcs.org/) — Mission control system with WebSocket API
- [NASA cFS](https://github.com/nasa/cFS) — core Flight System framework
- [F Prime (JPL)](https://github.com/nasa/fprime) — Flight software framework (Ingenuity helicopter)
- [SpaceROS](https://github.com/space-ros) — Hardened ROS2 for space robotics
- [VIPER Rover Architecture](https://ntrs.nasa.gov/api/citations/20250004148/downloads/viper-2025-04-24.pdf) — cFS + ROS2 hybrid pattern
