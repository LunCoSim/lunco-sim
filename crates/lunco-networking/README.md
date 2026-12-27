# lunco-networking

Status: Active (shipped — lightyear WebTransport) · Audience: anyone touching networking/replication

Networking layer for LunCoSim — the transparent bridge between simulation state and
sync protocols. **Domain crates never import this crate.** They declare what crosses
the network (replicated components, `#[Command]`s) and the networking layer handles
sync format, authority, and protocol translation silently.

> **Multiplayer Status:** Multiplayer uses **Lightyear 0.31** for transport and messaging
> over **WebTransport** (native host + dedicated server + wasm client), provenance-derived
> entity identity, server-authoritative state replication, client prediction +
> input-replay reconciliation + physics-space smoothing, RBAC command/relay gating, and
> a headless server (`target/debug/luncosim-server`). Snapshot replication and
> physics reconciliation are owned by LunCoSim rather than Lightyear ECS plugins. The
> [Implementation status](#implementation-status) table is the source of truth for
> shipped-versus-planned capability, and [Known gaps](#known-gaps-open) lists what is
> not built.

---

## What's here / where to go

This README is the **overview + as-built record**. Five sibling docs hold the deep
detail; this file links into them rather than duplicating them:

- **[DECISIONS.md](./DECISIONS.md)** — the canonical, dated log of *resolved* decisions
  and their rationale (backend = lightyear, reconciliation model, identity = provenance,
  spawn authority, clock seam, the `networking` Cargo feature, deferred items).
- **[SYNC_ARCHITECTURE.md](./SYNC_ARCHITECTURE.md)** — *how everything stays in sync*: the
  seven mechanisms (M1–M7), the case matrix, the tick pipeline, the convergence argument,
  and the procedure for choosing a mechanism for a new feature. The transport-neutral
  implementation is in `lunco-networking-sync`; as-built prediction lives in §4.1
  (which points back here for the canonical summary).
- **[USD_REPLICATION_POLICY.md](./USD_REPLICATION_POLICY.md)** — the entity/state
  **replication contract**: what bodies replicate, how a USD scene declares it (derived by
  default; `lunco:net:*` overrides), and what the internal markers mean.
- **[DEPLOY.md](./DEPLOY.md)** — deploying `sandbox.lunco.space`: headless server build,
  systemd unit, nginx, TLS cert + auto-renew, and the local self-signed dev-cert path.
- **[ROS2_BRIDGE.md](./ROS2_BRIDGE.md)** — ROS2/DDS integration as a *bridge* (not a new
  sync mechanism), coordinate-frame and time translation, and the Copper (cu29) alternative.

---

## Table of Contents

- [Architecture Overview](#architecture-overview)
- [Transport Abstraction (as-built)](#transport-abstraction-as-built)
- [Authentication & Authorization](#authentication--authorization)
- [ECS Replication Model](#ecs-replication-model)
- [Authority & Possession](#authority--possession)
- [Client-Side Prediction (as-built)](#client-side-prediction-as-built)
- [Entity Identity Mapping (as-built)](#entity-identity-mapping-as-built)
- [What Domain Code Sees](#what-domain-code-sees)
- [Planned subsystems (not built)](#planned-subsystems-not-built)
- [Existing Solutions Evaluated](#existing-solutions-evaluated)
- [Implementation status](#implementation-status)
- [Known gaps (open)](#known-gaps-open)
- [Cargo feature](#cargo-feature)
- [References](#references)

---

## Architecture Overview

Networking is a **Layer 2b** domain plugin — self-contained, headless-compatible,
removable without affecting simulation correctness:

```
Layer 4: UIPlugins            — lunco-workbench, lunco-ui, domain ui/panels
Layer 3: SimulationPlugins    — Rendering, Cameras, Lighting, 3D viewport, Gizmos
Layer 2: DomainPlugins        — Celestial, Embodiment, Mobility, Robotics, OBC, FSW
Layer 2b: NetworkingPlugin    — lunco-networking (transport, auth, bridges)
             Scenario wire     — lunco-networking-scenario (manifest + asset contracts)
             Sync runtime       — lunco-networking-sync (replication, journals, transfer)
Layer 1: SimCore              — MinimalPlugins, ScheduleRunner, big_space, Avian3D
```

Domain code speaks only the semantic API (replicated components, typed commands,
`Port`, `DVec3`) — **no networking types anywhere**. Below the
`Peer { SessionId }` boundary, the networking layer translates to/from the internal game
protocol and (planned) external bridges:

```
┌─── Domain Code (lunco-mobility, lunco-celestial, lunco-hardware) ─┐
│  Port(f64), SimConnection, DVec3, Typed Commands                  │
└──────────────────────┬────────────────────────────────────────────┘
                       │  lunco-networking-core (prediction/session state)
                       │  lunco-networking-sync (transport-neutral replication runtime)
                       │      └── lunco-networking (lightyear transport adapter)
    ┌──────────────────┼──────────────────┐
    ▼                  ▼                  ▼
 Internal game     CCSDS / YAMCS     DDS / ROS2
 protocol          bridge (planned)  bridge (planned)
 (lightyear/WT)    → YAMCS mission   → ROS2 nav/perception
 → LunCo clients     control
```

### Layered auth principle

```
Domain systems react to:  Command (local)  |  Command (remote, verified via policy)
                                       ▲
        Provenance verification ── Auth layer ── Transport layer
```

**Key principle:** Commands stay pure — they never carry origin. Local systems trigger them directly. Remote commands arrive as serialized payloads (`SyncCommand`), get auth-verified via `CommandPolicyRegistry` at the boundary, then execute locally. See [Authentication & Authorization](#authentication--authorization).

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

The transport layer knows **which connection** sent a message (an opaque handle). Domain systems need to know **who** sent it and **what they're allowed to do**, cryptographically verifiable — not a forgeable client-provided field. Three stages bridge the gap:

```
Transport      "message came from connection #47"  → opaque handle, no identity
   ▼
Auth layer     "#47 = session abc123, role Operator" → maps handle → verified Session;
               validates can-this-session-send-this-command; rejects unauthorized/expired
   ▼
Provenance     attaches verified authorship to command execution context (UserId metadata)
   ▼
Domain systems listen to target commands, and the CommandPolicyRegistry checks authorization.
```

**Single Command Path — commands stay clean, never carry origin:**

- Commands are triggered locally via `commands.trigger(MyCommand { ... })`.
- Networked commands arrive as serialized payloads (`SyncCommand`), where the server resolves the connection to a `Session` (establishing the `UserId` author metadata) and performs an RBAC check against the command policy registry.
- Provenance is verified *at the boundary* between the network and the ECS world, so domain observers can attribute edits to a verified, unforgeable session.

**Current boundary:** Command and relay gating is implemented via the
`CommandPolicyRegistry` (open-by-default, with command and relay gates unified).
Verified session identity and per-role ACLs are outside the current transport
contract.

---

## ECS Replication Model

Domain code declares what crosses the network with **zero networking awareness**; the
networking layer reads it at boundary crossings. Single-player adds no replication plugins,
so there is zero networking footprint.

**Dependency direction (no reverse deps, no aggregator crate):**

```
lunco-mobility → lunco-networking (optional, feature: networking)
lunco-networking → lunco-networking-core (only with feature: networking)
lunco-networking → lunco-networking-scenario (only with feature: networking)
lunco-networking → lunco-networking-sync (only with feature: networking)
lunco-networking-core → lunco-core / lunco-core-session (simulation contracts)
lunco-networking-scenario → lunco-hash / lunco-twin-journal / serde (wire contracts)
lunco-networking-sync → semantic simulation/session contracts and scenario transfer
```

**As-built, replication policy is derived from the USD scene, not from a central
`app.replicate::<T>()` registry.** Every non-static rigid body replicates by default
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
has not heard from for `control_silence_secs` (1.5 s) loses its
control while its connection stays open: its vehicle stops and does not drive
on with the last input until the transport times the connection out (5 s). When
that client returns it sees the ownership change and has to ask again.

The timing of a session is the `network_timing` section of the settings file
(`settings.json` in the configuration directory, `LUNCOSIM_CONFIG`), read at
startup. A host or client on a slow link widens it there:

| Setting | Default | Range | Read by | Meaning |
|---|---|---|---|---|
| `control_silence_secs` | 1.5 | 0.5–4.5 | host | Silence after which a client loses the controls it holds. |
| `control_resend_secs` | 0.1 | 0.02–2 | client | Interval at which the newest unacknowledged control action is sent again. |
| `control_resend_window_secs` | 5 | 1–60 | client | Time after which the resend stops and is reported. Longer than the interval. |
| `snapshot_refresh_secs` | 2 | 0.2–60 | host | Time after which a body's unchanged pose is sent again. |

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
    pure decision is `lunco_networking_core::reconcile_decision`. Bounded assembly replay is
    explicitly enabled by `LUNCO_ROLLBACK=1`; ordinary reconciliation is the default.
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
- Replay uses committed control frames from the co-simulation input owner. Writes
  and named/all releases share a per-vessel sequence; ingress only buffers, and
  the host commits one earliest action per fixed tick, at the producer's
  spacing from the action before it. Acknowledged prefixes may
  be retired without losing the sequence high watermark. Replay requires the
  same enrolled control surface and preserves unrelated authoritative state.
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
    glTF/procedural future). `id = hash53(namespace:source:path)`. Spawned **locally** on
    each peer; spawn is **not** replicated, only state is.
  - `Derived { parent, role }` — deterministic sub-part (rover→wheels, runtime-instance
    descendants). `id = hash53(parent_id/role)`; follows the parent.
  - `Authoritative` — born at runtime, not derivable. Id is **server-allocated**; spawn
    **is** replicated to clients.
  - `Local` — camera/gizmo/selection/preview. No global id, never networked.
- **Enforced by design, not convention.** `GlobalEntityId` has no public integer
  constructor — it is minted only by the identity layer from a `Provenance`, or received
  from the authority. A single `on_add` hook is the only assignment point; contradictions
  (Authoritative spawned on a client, Local marked Networked, missing Provenance)
  **debug-panic**. Adding a new content format only registers a new `ContentLoader`
  namespace — the identity machinery is untouched.
- **`hash53`** is a *fixed, specified* hash (never `DefaultHasher`), truncated to **53 bits**
  (JS-safe), over canonicalized bytes so it is byte-identical across desktop/wasm. 53-bit
  collision handling is per [DECISIONS.md D3a](./DECISIONS.md) (debug-time check at load;
  revisit only near ~10⁶ entities).
- USD as-built: `lunco-usd-bevy::instantiate_usd_prim` stamps
  `Provenance::Content { namespace:"usd", source:<stage asset path>, path:<prim path> }`.
  Runtime-spawned instances get an authoritative root id (replicated) and `Derived`
  descendants (per-peer reconstructible) — the USD-standard hierarchical-identity model that
  fixed the instance-collision bug (B.1; see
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

## What Domain Code Sees

```rust
// lunco-mobility/src/lib.rs — ZERO networking awareness
#[derive(Component, Clone, Copy, Reflect)]
#[reflect(Component)]
struct DriveCommand { throttle: Port }

fn apply_drive_commands(mut query: Query<(&DriveCommand, &mut GlobalTransform)>) {
    for (drive, mut transform) in query.iter_mut() {
        transform.translation += DVec3::Z * drive.throttle.value * dt;
    }
}
```

That's it. Transport is handled by `lunco-networking`, transport-neutral replication
by `lunco-networking-sync`, and prediction/reconciliation by
`lunco-networking-core`. The application composes them through the networking feature.

---

## Planned subsystems (not built)

The following capabilities are designed but not implemented. The status table
below is authoritative; the entries here record only the current boundary and
the intended mechanism.

- **Collaborative editing (event sourcing).** Every sandbox edit recorded as a structured
  `EditEvent` (Spawn/Delete/TransformChanged/ParameterChanged/WireConnected/Undo/
  CatalogEntryAdded) in an append-only `EditLog`, ordered by a `LamportClock`, replayable for
  late-join and reversible for networked undo. Conflicts resolve by server-assigned `op_id`
  total order (last-writer-wins per field). An op-log substrate exists today (`Mutation<P>` /
  `OpId`), but `EditLog`/checkpoint/undo are not built. Mechanism = **M3** in
  [SYNC_ARCHITECTURE.md](./SYNC_ARCHITECTURE.md).
- **Yjs for Modelica code collaboration.** Concurrent `.mo` text edits need a CRDT for
  deterministic merge; the plan uses `yrs` (Yjs-Rust) docs synced over a dedicated channel
  plus the awareness protocol for collaborative cursors. No `yrs` dependency yet. Mechanism =
  **M5**.
- **Dynamic USD support.** A file watcher broadcasts `RELOAD_USD_FILE`; the server records
  deletes+spawns as `EditEvent`s and clients converge to the reloaded scene. Runtime catalog
  edits broadcast as `CatalogEntryAdded`. Not built.
- **Compression stack.** Three layers — semantic (position quantization `DVec3`→`u16×3`,
  smallest-three quaternions, delta encoding, dead reckoning, bit-packed bools, varint ids,
  command dictionary; ~5–10x), protocol-level (~2–3x), and LZ4/Zstd with per-channel threshold
  policy (~1.5x). Today snapshots carry absolute f64 position and velocity and the solver's
  f32 rotation in an explicit semantic reference frame, with **no** quantization or LZ4: a
  client that takes a body over starts its own simulation from these values.
- **Interest management.** Distance/possession-tiered subscription (HIGH ±500 m full @60 Hz,
  MEDIUM state-only @10 Hz, LOW aggregates only) to avoid the 1000-entity state explosion.
  Targeted ~33x bandwidth reduction (≈1.5 KB/s per client, ≈15 KB/s server egress for 10
  clients) is a *design estimate*, not measured. Today all clients get all entities.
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
(deterministic system order, single `cargo run` binary, headless `MinimalPlugins`,
WASM/browser support, `f64`/`big_space`, `App::new()`-testable) and communicates with ROS2
nodes / DDS publishers over a transparent bridge. This mirrors NASA VIPER's **cFS (flight) +
ROS2 (autonomy)** hybrid: `lunco-port-core` ports + typed commands ≈ cFS Software Bus,
domain crates such as `lunco-mobility` ≈ ROS2 nodes, networking layer ≈ the bridge. Bridge design
is in **[ROS2_BRIDGE.md](./ROS2_BRIDGE.md)**; the backend choice (lightyear over
renet2/replicon) and its rationale are in **[DECISIONS.md D1](./DECISIONS.md)**.

Standards landscape (all bridge-side, **not built**): CCSDS Space Packets, XTCE
(CCSDS 660.0), PUS (ECSS), DDS (OMG), cFS Software Bus UDP, F Prime serialization, CCSDS
Time, CFDP file delivery.

---

## Implementation status

Current shipped-versus-planned capability status:

| Phase | Status |
|---|---|
| **1. Foundation** (transport, replication, auth, identity) | ✅ **SHIPPED** — lightyear WebTransport + provenance identity + RBAC (not replicon/renet2) |
| **2. Collaborative Editing** (EditLog, Lamport, replay) | ❌ **PLANNED** — op-log substrate exists (`Mutation<P>`/`OpId`); EditLog/checkpoint not built |
| **3. Networked Undo** | ❌ **PLANNED** — not built |
| **4. Client-Side Prediction** | ✅ **SHIPPED** — predict-all-vehicles + input-replay reconciliation + physics-space smoothing (see [Client-Side Prediction](#client-side-prediction-as-built)) |
| **5. Compression** (quantization, delta, dead-reckoning, LZ4) | ❌ **PLANNED** — snapshot carries named-frame f64 position/velocities; no position quantization/LZ4/dead-reckoning |
| **6. Interest Management** | ❌ **PLANNED** — not built (all clients get all entities) |
| **7. Yjs for Modelica Collaboration** | ❌ **PLANNED** — no `yrs` dependency |
| **8. Dynamic USD Support** | ❌ **PLANNED** — not built |
| **9. Space Standards Bridge** (CCSDS/PUS/XTCE/YAMCS) | ❌ **PLANNED** — no code in `src/` |
| **10. ROS/DDS Bridge** | ❌ **PLANNED** — no ros2/dds code in `src/` (design in [ROS2_BRIDGE.md](./ROS2_BRIDGE.md)) |
| **11. UI Plugin** | ⚠️ **PARTIAL** — in-sim Connect panel + presence cursors shipped (`mod ui`); authority/peer-list/interest-debug panels not built |

---

## Known gaps (open)

TODO: the open differences between a client's predicted rover and the host's,
and the opt-in replay are tracked in
[network control correctness](../../docs/reviews/open-network-control-correctness.md).

The current model uses authoritative state replication and local prediction.
Bounded assembly replay is opt-in; this is not a whole-session rollback contract.

- **Per-client BigSpace projection — DONE.** Snapshot batches identify a semantic frame and
  carry f64 Avian position, linear velocity, and angular velocity in that frame. Capture
  converts the host's private `ActivePhysicsFrame` into the semantic frame; apply converts
  that frame into the receiver's private active grid. The Avian bridge alone performs the
  terminal `(CellCoord, Transform)` render split. Private grid topology never crosses peers.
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
single-player compiles it out entirely (see [DECISIONS.md D7](./DECISIONS.md)). As-built the
single transport is WebTransport; prediction runs client-side only (the server is
authoritative and never predicts). The richer per-transport feature matrix
(`transport-udp/-ws/-wt/-server`) was part of the aspirational multi-transport plan and is not
how the crate is gated today.

The optional `layout-sync` feature carries perspective state and typed
perspective commands through `lunco-workbench-core`. It intentionally does not
depend on `lunco-workbench` or `egui_dock`; the concrete shell is only needed
by a rendered host that installs the workbench plugin.

---

## References

- [lightyear](https://github.com/cBournhonesque/lightyear) — **the shipped backend** (0.31): WebTransport, messaging, netcode and connection clock synchronization
- [renet2](https://github.com/UkoeHB/renet2) — *evaluated, not used* — transport abstraction (UDP, WS, WT, Steam)
- [bevy_replicon](https://github.com/simgine/bevy_replicon) — *evaluated, not used* — ECS replication for Bevy
- [bevy_replicon_renet2](https://github.com/simgine/bevy_replicon_renet) — *evaluated, not used* — Renet2 backend for replicon
- [yrs (Yjs Rust)](https://github.com/y-crdt/y-crdt) — CRDT-based collaborative editing (planned)
- [CCSDS 133.0-B-2 Space Packet Protocol](https://ccsds.org/Pubs/133x0b2e2.pdf) — 6-byte primary header standard
- [CCSDS 660.0-B-2 XTCE](https://ccsds.org/Pubs/660x0b2.pdf) — XML Telemetric and Command Exchange
- [YAMCS](https://docs.yamcs.org/) — Mission control system with WebSocket API
- [NASA cFS](https://github.com/nasa/cFS) — core Flight System framework
- [F Prime (JPL)](https://github.com/nasa/fprime) — Flight software framework (Ingenuity helicopter)
- [SpaceROS](https://github.com/space-ros) — Hardened ROS2 for space robotics
- [VIPER Rover Architecture](https://ntrs.nasa.gov/api/citations/20250004148/downloads/viper-2025-04-24.pdf) — cFS + ROS2 hybrid pattern
