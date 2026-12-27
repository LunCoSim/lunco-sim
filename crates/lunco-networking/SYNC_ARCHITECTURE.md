# Sync architecture — how *everything* stays in sync, by design

The transport-neutral implementation described here lives in
`lunco-networking-sync`. `lunco-networking` only supplies the lightyear transport
adapter and connection lifecycle around it.

Lightyear is composed with transport, messages, netcode and connection clock
synchronization. Its optional ECS replication, prediction and interpolation
features are disabled. LunCoSim's typed snapshot, control-frame, reconciliation
and presentation owners provide those capabilities through the `Frame` message;
there is no parallel Replicon entity stream or native interpolation timeline.

The capstone. The other docs cover pieces (identity, transport, gaps). This one
answers the whole question: **across all possible cases, how is state kept
consistent — derivably, not feature-by-feature?**

> **Thesis:** you never choose a sync mechanism per feature. You classify each
> piece of state along four axes; the axes *determine* the mechanism. There are
> only **seven mechanisms**, and every syncable thing in the system maps to exactly
> one. "Synced by architecture" = the classification is declared (often implied by
> provenance), enforced by design, and the runtime routes accordingly. Nothing is
> hand-wired, and nothing can leak onto — or fall off — the sync layer by accident.

---

## Mounted scene and connection lifetime

`lunco-core-session` owns `ReplicationScope::Application | Twin(TwinId)`, the
exact client transport entity (`ClientConnection`), and the admitted remote
scene (`ReplicatedScene`). The wire adapter serializes an explicit
`Application | Twin { mount_id }` scope. A mount ID is the host's transient
workspace Twin ID, independent of persistent UUID, content revision, mount-local
asset authority, and stable entity provenance. Application replication requires
that neither an active Twin nor a USD scene owns the world; it supports the
scene-free `net_smoke` harness without inventing a Twin.
The harness first commits an explicitly empty scene through the shared Clear
lifecycle, then creates its runtime fixture entities; simulation inputs therefore
retain a real committed scene generation without mounting a USD stage.

The client adapter installs a private attempt lease after the native client's
initial disconnected-state publication and before dispatching Connect. Only a
later disconnection carrying that exact lease retires the selected connection,
session and held control inputs. A retired connection's callback removes its own
lease without clearing the replacement connection or its session.

`LunCoCoreSessionPlugin` initializes the session, RBAC, command-policy and
control-path registries used by the wire authorization gate. Installing a
physical controller is not required to receive commands; controller commands
update the same control-path registry when a mission declares a blackout.

Snapshots, ownership, despawns, catalog spawns, and journal entries retain the
scope captured by their producer. Snapshot assembly checks its captured scope
against the actual live USD root before sending. Despawn capture retains the
owner alongside the entity ID. Clients accept scene mutation only from their
exact current transport and the admitted host mount whose local asset authority
matches the actual USD root. Catalog spawns wait for that root; retirement rejects
late spawns and manifests for the same mount. A despawn cancels only matching
owner work. Reliable journal and ownership envelopes may wait for their matching
root under the codec's bounded byte budget; budget exhaustion disconnects visibly.
The version handshake is admitted before any traffic is consumed on a connection.
The positional codec and ordered-control contract is version 10; peers must match it exactly. Run status carries the producer's
immutable scope alongside its experiment UUID. Its consumer requires the exact
admitted run origin, transport, and live mount before changing a row.

The host pins manifest preparation and connect-time journal replay to the admitted
mount. Twin close, replacement, or role change withdraws the manifest, cancels
preparation and asset jobs, clears the serving index, and sends `ScenarioWithdrawn`.
A failed build cannot retain another mount's published manifest. On the client,
Twin close, disconnect, connection replacement, or role change retires download
admission and replaces all asynchronous result channels. Late completions cannot
mount a scene or publish into the next download status. Downloaded mount aliases
are retired by their owner. Downloaded mounts admit the exact persistent UUID
and content revision cache; a matching logical name alone never admits an
editable checkout. A conflicting live logical name rejects visibly.
Verified cache bytes and the cached-Twin catalog are application resources.

Deferred ownership and document messages retain their exact admitted byte cost.
Each inbox and deferred entry retains its authenticated connection entity;
retry never substitutes the current connection for the captured one.
Retiring one scene removes only its messages and budget. A change to the actual
ready scene scope retries the remaining queue without requiring another network
packet; unchanged waiting scopes do not serialize the queue each frame. Future
Twin traffic remains bounded and cannot apply until that exact scope is ready.

Client Twin merge uses a `ReplicatedJournal` isolated by exact mount and
connection. Independent Twins may reuse journal EntryIds, so their slots cannot
share the local persistent journal. Application traffic uses its explicitly bound
application journal. The host canonicalizes admitted client entries to its own
journal storage identity. `JournalIngressOrigins` pins each accepted EntryId to
its authenticated connection and actual `ReplicationOwner`; canonical history
without that ingress attribution cannot become current remote work. Reusing an
EntryId with another origin rejects before journal mutation. The mirror's owner also governs later projection;
there is one journal reader for each admitted scope and connection.
`lunco-luncosim-services` validates the live root before projecting admitted
entries into USD, Modelica, experiment, shader, or obstacle state. Applied-entry
sets and the host replay base reset when their owner changes. A client starts
its outgoing Twin tail before scene commands at admission rather than relabeling
an existing application journal as the new remote mount. Newly authored tail
entries merge into the same typed mirror before dispatch; Application offline
replay and host-bound journal replay retain their normal semantics. Host Twin journal
traffic requires the actual journal binding to match the active Twin root.
Application journal identity is captured at resource admission in a scene-free
world; closing a Twin cannot reclassify its retained journal as Application.
Stable journal identity alone cannot admit work from a previous mount. Prediction owns the
interpolation, prediction, playback, visual-lead, and divergence buffers;
`PredictionStateLifecycle` clears these on scene teardown and remote owner
retirement while preserving configuration.
`ReplicationOwnerRetired` is emitted by the owning mount, handshake connection,
and host ingress withdrawal seams. It removes only exact-owner transport state
and cancels remote runtime participation; immutable history remains available.

Verification uses generic protocol/queue/admission/teardown tests and the real
host/client harness. Scene-free smoke success proves Application replication;
Twin reload acceptance additionally needs an owned host/client pass with delayed
old-mount traffic and same-source reopening. Desktop builds without the opt-in
`networking` feature do not exercise this contract.


### Revision cache and catalog

`lunco-networking-sync::scenario_sync` owns downloaded bytes under
`scenarios/<uuid-hex>/<revision-hex>/<relative-path>`. UUID and revision are typed
fixed-size byte arrays before path construction. Both HTTP and chunk transfers,
cache probes, scene mounts, menu loads, and promotion use that exact revision.
Native writes use `lunco-storage`'s complete-byte atomic replacement; OPFS writes
publish when their writable stream closes. Detached retired downloads may finish
persisting immutable cache bytes, but cannot change another revision or publish
into its live download state.

`mount_scenario_twin` returns `ScenarioTwinMount` with its stable scene URI,
actual internal authority, root, and ownership. It acquires retirement ownership only for a newly
registered authority; existing exact cache mounts retain their previous owner.
Repeated admission by the same connection and host mount preserves its existing
ownership only when authority and root also match. It reuses only that exact cache
root and logical identity. It never infers scenario identity or content from a name, and cannot
borrow editable bytes without an explicit content proof.

Each manifest admission captures a UTC nanosecond timestamp and an ID from the
shared identity owner. Its immutable `.scenario-<timestamp>-<token>.json` record
stores revision assets and menu metadata. Newest selection uses that captured
(timestamp, token) order, including same-revision metadata changes. It does not
use worker completion order. Boot asynchronously scans those records and merges
with any newer downloads admitted during the scan.

`ScenarioCacheLimits` owns the budgets: 4096 entries per namespace and revision
scan, eight retained admission records per revision, and the wire envelope byte
budget per metadata record. Quota violations and corrupt records warn and hold
the affected catalog admission; the currently admitted manifest still owns live
scene metadata. Retention deletes old catalog records only. Metadata reads pass
`max_record_bytes` to the storage owner's `read_bounded` before decoding;
oversized native files and OPFS snapshots are rejected before full allocation.
Directory listing still materializes the complete list before processing limits
apply; it is not streaming enumeration. OPFS uses the storage owner's
asynchronous `read_directory` parity API. Cached asset
revision eviction is separate from Twin teardown.

## 1. The four classifying axes

Every datum answers four questions. The answers are mostly *forced* by what the
data is, so classification is near-automatic.

1. **Provenance** (see README → *Entity Identity Mapping*): `Content` · `Derived` · `Authoritative` · `Local`.
2. **Temporal character**: `Static` · `Continuous` (high-rate) · `Discrete` (events) · `ConcurrentText`.
3. **Authority**: `Server` · `ClientOwned(+validate)` · `Shared(CRDT)` · `LocalOnly`.
4. **Receiver-computability**: `Reconstructible` (from shared content) · `Predictable` (from local inputs) · `Opaque` (must be received).

These aren't free-floating — they interlock. `Content` ⇒ `Reconstructible`.
`Local` ⇒ `LocalOnly` ⇒ never synced. Server-only cosim forces ⇒ `Opaque` ⇒ can't
be predicted. The classification mostly falls out of provenance + "does it change,
and can the receiver reproduce it?"

---

## 2. The seven mechanisms (the complete set of "how")

| # | Mechanism | Direction / guarantee | Convergence |
|---|---|---|---|
| **M1** | **Content reconstruction** — *not transmitted*; every peer loads the same content-addressed source and derives identical entities, ids, wiring | none (zero bytes) | bit-identical baseline |
| **M2** | **State replication (snapshot)** — server→clients, periodic, last-writer-wins; receiver-role = **Predicted** (autonomous proxy) or **Interpolated** (simulated proxy) | unreliable + delta | LWW convergence |
| **M3** | **Command / op-log** — reliable, ordered `Mutation<P>`; server validates, stamps `OpId`, broadcasts; event-sourced | reliable, total order | convergent replay |
| **M4** | **Input stream** — client→server, high-rate, unreliable, sim-tick-stamped; the newest action per vessel is resent until acknowledged; the basis of prediction | best-effort, newest action resent | (lossy ok) |
| **M5** | **CRDT** — concurrent structured/text docs (yrs/Yjs) | reliable, commutative | CRDT merge |
| **M6** | **Shared clock** — server-authoritative sim-tick + dt + warp/pause; the substrate every other channel is stamped in | reliable + estimated offset | tick alignment |
| **M7** | **Local-only** — never synced; owned/recomputed per peer | — | n/a |

Seven. That's the whole vocabulary. Everything below is *routing*.

---

## 3. The complete case matrix (every syncable thing → one mechanism)

| State | Provenance | Temporal | Computability | Mechanism |
|---|---|---|---|---|
| Entity identity | Content/Derived | Static | Reconstructible | **M1** |
| …of runtime entity | Authoritative | Discrete | Opaque | **M3** (existence) |
| Content entity existence/topology | Content | Static | Reconstructible | **M1** |
| Cosim wiring (`SimConnection`) | Content (USD) | Static | Reconstructible | **M1** |
| Asset files (USD/glTF/meshes) | Content-addressed | Static | Reconstructible (fetch by hash) | **M1** |
| Pose of **rover you drive** (named-frame f64 Avian state) | any | Continuous | **Predictable** (local avian) | **M2-Predicted** |
| Pose of **other** rovers | any | Continuous | partial | **M2-Interpolated** |
| Pose of **cosim-driven** body (balloon) | any | Continuous | **Opaque** (server-only forces) | **M2-Interpolated** |
| Velocities / forces | any | Continuous | predicted only | **M2** |
| Cosim outputs (thermal, buoyancy) | Derived from content model | Continuous-slow | Opaque | **M2** (low-rate) |
| Control intent (throttle/steer) | — | High-rate | — | **M4** |
| Possess / Release | — | Discrete | Opaque | **M3** |
| Scene edit (prim add / reparent / attr) | — | Discrete | Opaque | **M3** (or **M5** if concurrent free-edit) |
| Parameter change (inspector) | — | Discrete | Opaque | **M3** |
| Modelica `.mo` source | Content baseline + live edits | ConcurrentText | — | **M1** baseline + **M5** edits |
| Sim clock / dt / time-warp / pause | — | Continuous tick | — | **M6** |
| Session ownership (`SessionRegistry`) | — | Discrete | Opaque | **M3** (authority command + ownership snapshot) |
| Session / roles / presence | — | Discrete | Opaque | **M3** + presence list via **M2** |
| Awareness (others' cursors/cameras) | — | High-rate, soft | — | **M4**-style ephemeral |
| Edit history / undo log | — | Discrete | — | **M3** (the op-log *is* M3) |
| RNG seed | — | Static | — | **M6/M3** (seed once, then deterministic) |
| Camera / selection / panels / gizmo | Local | — | — | **M7** |
| Meshes/materials/interp buffers | Derived-local | — | Reconstructible (recompute) | **M7** |

This table *is* the completeness claim: enumerate the state, classify, route. There
is no row without a mechanism, and no row needs a *new* mechanism.

---

## 4. The tick pipeline — how the mechanisms compose (this is the "synced" part)

The mechanisms don't run independently; they layer in a fixed per-tick order so the
world stays coherent. Everything is stamped in **M6** sim-ticks, never wall-clock.

**Server tick T:**
1. **M6** advance sim-clock (respect warp/pause).
2. **M4** commit the earliest pending producer tick of authenticated actions once per vessel when it is due, in stable target order, through the co-simulation input/hold owner. A vessel whose queue is past its waiting bound commits further producer ticks in the same fixed tick.
3. **M3** apply + validate authoritative commands for T; assign `OpId`; append to op-log.
4. Step **cosim** (consume async Modelica results) → step **avian** → authoritative state for T.
5. **M2** capture snapshot, emit deltas (predicted-eligible + interpolated) + **M3** acks + **M6** clock beacon.

**Client tick T (running ~RTT/2 + jitter ahead, per M6):**
1. **M6** sync clock to server, adjust local rate.
2. **M4** admit local input atomically; committed receipts retain the sequence and control snapshot for prediction and wire capture.
3. **M2** on snapshot: reconcile predicted state; push interpolated snapshots into their buffer.
4. **M3** apply received commands in `OpId` order (idempotent via `OpId` dedupe); **M5** apply CRDT updates (any time, commutative).
5. **M1** content is loaded at join / on content-edit — *never* per tick.
6. **Render** (decoupled): interpolate **M2-Interpolated** at `now − interp_delay`; draw **M2-Predicted** at `now`; the Avian/BigSpace bridge projects the f64 physics pose into this client's grid/cell/local representation.

M2 never transmits a sender's private BigSpace split. Physics and awareness state
carry an explicit semantic frame. Capture converts from the sender's private
`ActivePhysicsFrame`; apply converts into the receiver's private active frame, and
the local bridge performs the terminal cell/local split. Identity (M1) and
coordinates (M2) remain orthogonal.

### 4.1 M2-Predicted — Client Prediction Status

Ordered network port controls are single-target writes or named/all releases.
`SetPortsBatch` has no wire channel and rejects authenticated peer submission.
It remains atomic on authoritative simulation hosts; a client may use it only
when all participants are existing local embodiments. Shared client batches
reject before local admission, endpoint/hold mutation or prediction logging.

The abstract "reconcile predicted (smooth error-correct, not rollback)" above is
realised on the client as **physics-space error reduction** (Fiedler / Rocket
League model). Canonical as-built summary: README → *Client-Side Prediction*.
Shape:

- **Membership (which bodies predict locally).** Three disjoint sets, all client-only:
  - *Owned, actively driven* (`OwnedLocally`): the whole vehicle this client
    drives (root and every jointed link) runs local physics, and each snapshot
    is compared with the state the client predicted for the same instant: the
    snapshot carries the acknowledged input seq and the number of host steps
    that have integrated it.
    The vehicle joins this set in the fixed step that commits an active input
    for it (`simulate_on_committed_control`, on `PortControlCommitted`), so the
    client's model, links and contacts take the input in the same step of the
    input's life as the host's. It starts from the state the host will have
    when it takes that input (`seat_on_newest_snapshot`). A link with a
    snapshot takes it, advanced along its own motion by the snapshot's age plus
    the `InputLead`: how far ahead the host is when it takes one of this
    client's inputs, measured from the newest acknowledged input frame. The
    host keeps this client's spacing between inputs, so it takes the next one
    as far ahead as the last. Every link also takes the chassis' acceleration
    along its travel over that time, from the chassis' two newest snapshots
    (`travel_acceleration`), so a vehicle that speeds up or slows down starts
    at the host's speed, and the steady turn of its own velocity
    (`crosswise_acceleration`), so a vehicle on a curve or a crest starts in
    the host's direction. A vehicle at rest is seated where it is; one taken
    over while it rolls at 0.25 to 0.65 m/s starts within 1 mm of the host's
    state instead of 12 mm behind it. Until an input has been acknowledged a
    link takes its snapshot as sent. A wheel the host does not replicate keeps
    its place on the link that carries it and turns at the rate the host
    reports, continued by its last change over the same time.
    The states predicted before the seat are dropped, so a snapshot that still
    acknowledges an earlier input is not compared with them.
    `maintain_owned_locally` hands the vehicle back once it has come to rest.
    A client that freezes for longer than the virtual clock's `max_delta` loses
    steps, and the host's snapshots then show steps it has not run. It skips the
    lost ones and seats its vehicle again, as far ahead of the host as before the
    loss (`regain_lost_steps`).
  - *Loose props and single-body remote rovers near a body this client drives*
    (`PredictedDynamic`): run local avian `Dynamic`, so they **yield** to a push
    in the step it happens. `promote_contacting_proxies` adds a body when its
    bounding box meets one of a driven body, before the first contact. The body
    then lives on the driven vehicle's timeline, ahead of the host, so
    `reconcile_predicted_dynamic` compares each snapshot with the state this
    client predicted for the same instant and corrects by the same rule
    (`reconcile_decision`). It has no input seq of its own: the driven vehicle's
    acknowledged input pairs a host time with a local step
    (`PredictionStepClock`). Compared with the host's displayed state instead, a
    prop the host still has at rest would be held against the push.
    A prop goes back to following the host once it rests on both peers
    (`hands_back`), because under way it would fall back by the playback delay
    into the vehicle behind it. It goes back at once when this client simulates
    no vehicle of its own, and so does a remote vehicle that is no longer near.
  - *Everything else* (interpolated proxies): kinematic, **velocity-driven** toward
    the snapshot curve each tick (not teleported), so their motion enters contact
    resolution. Cosim-opaque bodies (`NotPredictable`) are never predicted (Gap C).
    A joint between two bodies this client does not simulate stays out of its
    solver (`hold_followed_joints`), so a followed vehicle's links rest on the
    host's poses, and an unreplicated wheel is placed on the link that carries
    it (`reconstruct_proxy_wheels`) with that link's velocity at the hub and
    the turning the host reports. The solver's step turns the wheel body; the
    placement keeps that roll. A snapshot to the presentation World carries
    body poses, so roll held anywhere else would not be drawn.
- **The host reports how wheels turn.** A wheel that slips, spins free in the air
  or is held by its motor does not roll with the ground, so its turning does not
  follow from the vehicle's pose and velocity. `WheelSpinMsg` carries each wheel
  body's rate about its axle (`WheelAxle`) relative to its carrier, on the
  snapshot channel and by the same rule as poses: when it changed, or when its
  refresh is due (`diff_peer_wheel_spins`). The client shows the rate in force
  at the displayed time (`ReplicatedWheelSpin`) and seats a wheel it takes over
  with the newest one (`lunco-networking-core::wheel_spin`).
- **The host pauses an object, clients show it.** A coupled system the host
  pauses (`PauseSimulationObject`, a crash) stays paused until it is retired.
  `PausedSystemsMsg` carries the whole list of paused systems with condition,
  explanation and members, on every change and to a joining peer.
  `mirror_host_pauses` puts the same `SimulationObjectPaused` on the client's
  members and disables their joints and colliders. Their bodies stay enabled and
  follow the host's snapshots, and the client does not simulate them from its own
  input. The host sends a paused body as at rest, whatever velocity its
  components keep. Crashes are judged by the host only
  (`lunco_physics::JudgesStructure`): the client's own simulation is a prediction,
  and a crash it predicted alone would pause the object for good.
- **The host breaks a joint, clients break it too.** A joint loaded beyond its
  `physics:breakForce` or `physics:breakTorque` breaks on the host only, by the
  same rule, and stays broken. `BrokenJointsMsg` carries the whole list, on every
  change and to a joining peer, and `mirror_host_broken_joints` takes each one
  out of the client's solver. A client that leaves the host's scene drops this
  list and the paused systems (`forget_host_verdicts`).
- **A vessel's command inputs are the host's.** `VesselInputsMsg` carries the
  present value of every command input (`InputPorts`) of each replicated vessel:
  all vessels to a joining peer, then a vessel when one of its inputs changes, at
  most once per snapshot interval. `mirror_host_inputs` writes them on the client,
  except to a port the client holds itself. A vessel its driver has left shows the
  setpoints of the `control.input.release` policy on every peer, and a driver who
  takes it over and presses only the throttle predicts it with the brake still on,
  as the host simulates it.
- **Correction = physics-space, never render-space.** A reconciler that diverges
  does **not** seat the pose or touch `Transform`. It parks the delta in a
  `PendingCorrection` component; `drain_pending_corrections` (FixedUpdate, pre-solve)
  bleeds it into avian `Position`/`Rotation` at a hard cap (≤2.5 cm / ≤0.9° per tick,
  τ≈0.12 s). It flows through solve → writeback → render interpolation = a smooth,
  contact-safe slide. Only a gross desync (>6 m) seats directly (real teleport).
  The links this peer simulates below the corrected body take the same step
  about it, so a vehicle moves as one and its joints do not take the step back.
  The drain announces each body it moved (`BodyPoseCorrected`); the wheel code
  drops the brake's hold anchors of that body's wheels in the same step
  (`ParkingHold`), so a braked vehicle stays where the correction put it.
- **The owned vehicle's tolerance closes with speed.** The reconcile leaves an
  error alone below 3 mm plus 10 mm for each m/s of the host's speed
  (`ReconcileParams::pos_tolerance`). Under way that is two thirds of a fixed
  tick of travel; at rest it is 3 mm, so what gathered during a drive is
  corrected while the vehicle slows. The client applies its own input about two
  ticks before the host does, so at the same wall-clock time its vehicle is
  that much travel ahead of the host's: the comparison is made at the same
  step on both timelines and does not count it.
- **★ LOAD-BEARING CONSTRAINT — never write `Transform` from game code.** The client
  enables avian `PhysicsInterpolationPlugin::interpolate_all()`, so
  `bevy_transform_interpolation` owns every `Transform` at render rate and treats
  any external `Transform` write as a teleport that **resets that body's easing**.
  Writing `Transform` in netcode (reconcile, smoothing, snapshot-apply) silently
  disables render interpolation for that body → raw fixed-rate stepping = jitter
  visible *only on the client* (the host never reconciles). All M2 correction must
  therefore go through `Position`/`Rotation`/velocity, never `Transform`. This cost
  a multi-hour debug; it is the single most important client-side sync invariant.
- **Velocity, not pose, drives proxies.** `drive_kinematic_proxies` sets
  `LinearVelocity`/`AngularVelocity` = curve feed-forward + soft correction (capped),
  never a deadbeat `(target−pos)/h` (that spiked ~50 m/s and tunnelled contacts).

The input queue consumes sequenced writes and named/all releases exactly once.
Arrival does not install a hold, and acknowledgement follows successful owner
commit. The control stream is unordered and the client sends its newest action
again until it is acknowledged, so the queue expects frames it must drop: a
repeat of a committed or waiting sequence, a frame of an earlier possession, a
frame outside the window. It drops them without a log line or a notice to the
client; the client learns what was applied from the acknowledged sequence. An
action the owner cannot commit (an unknown port, for example) ends that
vessel's stream with a `network-control-frame` runtime error on the host and
releases its controller holds; other vessels keep their streams. Releases use the reliable command channel and fence delayed older writes.
Tick-delay scheduling remains separate transport design work.

Each action the host commits for a remote controller is appended to a recording
session-input capture as a `network` producer record: the write or release, the
controller's session, the target and the fixed tick that consumed it, in the
order every producer of that tick shares. The action's sequence in its stream
is the record's correlation id. A refused action is not recorded, so the
capture alone reproduces what remote controllers did to the endpoint.

### Live session delivery

- **Newest control action is resent until acknowledged.** The control stream
  does not retransmit. While a vessel is driven, each tick's action replaces the
  one before it. The last action of a burst has no successor, so the client keeps
  it (`UnackedControl`) and sends the same envelope again every
  `NetworkTimingSettings::control_resend_secs` until a snapshot's `last_input_seq`
  equals its sequence. The host's `SyncDedup` absorbs every copy after the
  first. The resend ends when the client no longer owns the vessel, when the
  connection changes, or after `control_resend_window_secs`, which is reported
  as a warning. Only replicated bodies are tracked, because only they carry an
  acknowledgement.
- **The host keeps the producer's spacing.** An action is due as many host
  ticks after the previous one of its stream as its producer's tick advanced
  between the two (`BufferedClientInputs::due`), so the host runs each input
  for as many steps as the driver's own simulation did. Without that the two
  differ by a tick or more at every changed input, which at 4 m/s is 70 mm.
  The first action of a stream and an action that arrives later than its place
  are committed at once; the following ones keep their spacing from it. An
  action waits at most `BufferedClientInputs::MAX_HOLD_TICKS` (3) ticks, so a
  stream settles up to that many ticks behind the arrival of its actions and
  then absorbs arrival times that differ by less. A peer that misses ticks
  (an overloaded machine) still differs by the travel in the missed ticks, and
  the reconcile corrects it.
- **Host control lag is bounded.** The host commits one producer tick per vessel
  and fixed tick. A host that ticks slower than its producer would let the queue
  grow, so a vessel with more than
  `BufferedClientInputs::MAX_WAITING_PER_TARGET` waiting actions commits further
  producer ticks in the same fixed tick, in order, until it is back at that
  bound. No action is skipped, so releases and fences keep their meaning.
- **A rejected action ends one vessel's stream.** An action the co-simulation
  owner cannot commit (deleted endpoint, lost control, invalid write) drops that
  vessel's waiting actions, fences its producer's earlier sequences, releases its
  controller holds, and emits a `network-control-frame` `RuntimeError`. Other
  vessels and the simulation continue. The producer's next action starts a new
  stream.
- **Unchanged poses are refreshed.** The per-peer snapshot diff sends a body when
  its pose or acknowledgement changed, and again when
  `NetworkTimingSettings::snapshot_refresh_secs` (spread up to half longer per body) has
  passed since that peer was last sent it. This delivers a resting body to a
  peer that lost its sample or dropped it while its scene was not ready. The
  host also runs the diff at the interest rate while it gathers no new
  generation, so a peer that joins a paused host receives its baseline. Interest
  sets are recomputed on real time for the same reason.
- **A snapshot carries state at the solver's precision.** Position and
  velocities are f64 and the rotation is the solver's f32 unit quaternion, in
  the batch's semantic frame. Nothing is quantized, because a client that takes
  a vehicle over starts its own simulation from these values: a rotation that
  is 2 mrad off tilts the vehicle on its wheels and turns a 9 m drive 40 mm to
  the side. `ingest_snapshots` checks every received sample before it buffers
  it: a value that is not finite, or a rotation that is not a unit quaternion,
  raises `network-physics-state-invalid` and holds physics. A batch holds at
  most `MAX_SNAPSHOT_ENTRIES` entries so that it fits one transport fragment.
- **A body at rest is sent as at rest.** A sleeping body keeps its last
  velocity in its components, and the solver does not integrate it. Its snapshot
  carries zero velocity, and the change key (`pose_digest`) includes whether the
  body is at rest, so a body that falls asleep at an unchanged pose is sent once
  more. A client extrapolates the newest sample of a body by that sample's
  velocity; without this it would show a parked rover a few millimetres off and
  step back on every refresh.
- **A stopped client seats proxies on the newest pose.** While the transport is
  paused no fixed tick drives the proxies, so the client writes each proxy's
  newest sample directly. This includes a client that joined a paused host and
  has not run a tick yet. A scene that is still being prepared
  (`SimulationProgress::is_held`) keeps its authored poses until preparation
  ends: its coupled initialization samples them.
- **One transport for the session.** The host's `TimeTransport` (play, pause,
  rate) is the session's. The host sends `SyncEnvelope::TimeTransport` to a
  joining peer and on every change. A client holds
  `lunco_time::TransportAuthority` in its host state from joining to leaving:
  `lunco-time` applies each reported transport once the client's own scene time
  is installed, and treats the client's `SetTimeTransport` as a request. That
  command is declared on the reliable command bus, so the host authorizes it
  through `CommandPolicyRegistry`, applies it, and reports the result to every
  peer. See [DECISIONS.md D5](./DECISIONS.md).
- **What a scene program shares.** The `AskHost` command carries a user's scene
  action to the host on the reliable command bus. The host's program decides and
  publishes results as `SessionValues`; the host sends all of them in one
  `SyncEnvelope::SessionValues` to a joining peer and after each change, so the
  newest message is always complete. Clients never write them. The Rhai side is in
  [62-deterministic-runtime](../../docs/architecture/62-deterministic-runtime-and-async-boundaries.md).
- **An input needs confirmed control.** A client's control request takes a round
  trip. Until the host's answer arrives, `SetPorts` on that endpoint is refused at
  admission with that reason; an accepted input is never dropped later for lack of
  ownership.

---

## 5. Why the whole thing converges (the correctness argument)

The world is consistent because **each channel is individually convergent and they
are layered, not entangled**:

- **M1** → bit-identical baseline (content-addressed; same input ⇒ same entities/ids).
- **M6** → all peers agree on *which tick* a fact belongs to.
- **M3** → discrete changes have a server-assigned **total order** + idempotent
  replay ⇒ eventual consistency on structure/ownership/edits.
- **M2** → continuous state is **last-writer-wins** from the single authority ⇒
  any client error is erased by the next snapshot (prediction only hides latency;
  it never owns truth).
- **M5** → text/structured concurrent edits **commute** ⇒ convergence without locks.
- **M4** → intentionally lossy; redundancy + jitter buffer absorb loss; nothing
  downstream trusts it as truth (server re-derives).
- **M7** → excluded from the sync layer, so it *cannot* cause divergence.

Because M2 is LWW-from-authority and M3 is totally-ordered-from-authority, a missed
M2 packet self-heals next snapshot and a missed M3 packet is retransmitted —
**there is no state that can drift permanently.** A periodic state-hash beacon
(cheap, since content is deterministic) detects any bug-induced divergence.

---

## 6. All the edge cases, slotted (no special architecture needed)

| Case | Handled by |
|---|---|
| **Late join** | M6 clock + M1 reload content by id (derive same entities) + M2 full snapshot + M3 op-log checkpoint + M5 doc state-vector |
| **Reconnect** | Late-join, fast-forwarded from last-acked `OpId`/snapshot tick |
| **Packet loss** | M4 newest-action resend · M2 next snapshot or periodic refresh · M3 retransmit · M5 idempotent |
| **Two users edit same thing** | M3 server total-order (LWW per field) or M5 merge — never a raw race |
| **Own a cosim-driven entity** | computability=Opaque ⇒ M2-Interpolated, not Predicted (ownership ≠ predictability) |
| **Time-warp / pause** | the host reports its transport reliably and every client follows it; a client's `SetTimeTransport` is a request to the host; M2 continues at the warped rate |
| **Host migration** (listen-server host leaves) | world is fully reconstructible from M1 + M3 checkpoint + last M2 ⇒ a new host can resume (hard; deferred, but architecture *permits* it because nothing is unrecoverable) |
| **Desync detection** | periodic M6-stamped state-hash compare |
| **New content format** | new `ContentLoader` namespace → still M1; zero changes elsewhere |
| **New synced component** | declare its `SyncClass` → routed automatically; undeclared ⇒ stays M7 (fail-safe) |

---

## 7. Enforced by design (the same discipline as identity)

Sync class is **declared, never assumed**, and the default is safe:

1. **Local is the default.** A component does *not* cross the sync layer unless it
   declares a `SyncClass`. Forgetting to declare = it stays local (M7) — fail-safe,
   never an accidental leak or accidental authority.
2. **`SyncClass` is derivable from provenance + the four axes**, so most
   declarations are one line and machine-checkable for contradictions (e.g.
   `Local` + `Server` authority = compile/registration error; `Content` +
   `Authoritative` = error).
3. **A single registration point** (mirroring the identity `on_add` hook):
   `app.sync::<T>(SyncClass::…)` routes T to M1/M2/M3/M5; M4/M6 are
   system-provided; M7 needs no registration. Domain crates call only this — they
   never touch a transport or a backend type (the domain-clean invariant).
4. **Contradiction checks panic in debug.** You cannot register state whose axes
   disagree, can't predict an Opaque entity, can't make a Local component
   authoritative.

So "how is everything synced?" has a one-sentence operational answer: **declare
each component's sync class (usually implied by its provenance); the runtime routes
it to one of seven mechanisms; the tick pipeline composes them in fixed order; each
mechanism is independently convergent — therefore the world converges.**

---

## 8. How this maps to the rest of the design
- **M1** ⇐ README → *Entity Identity Mapping* (provenance-derived ids, content loaders).
- **M2/M4** ⇐ LunCoSim's typed snapshots, committed control frames and
  reconciliation owners. **M6** ⇐ Lightyear connection clock synchronization
  and LunCoSim's simulation tick contract. README → *Transport Abstraction*
  describes the channels they use.
- **M2 local write chokepoint** ⇐ `lunco_spatial::attach::migrate_to_grid` (commit
  `7e5fddce`). When an applied snapshot or a reconciled prediction changes *which
  grid* a body belongs to (e.g. an SOI crossing), the local `(ChildOf, CellCoord,
  Transform)` triple must land atomically — splitting the writes lets an observer
  see a half-migrated `(parent, cell, local_tf)` and mis-tag the entity (the bug
  that marked rover chassis `RigidBody::Static`). `migrate_to_grid` is the single
  sanctioned path; the workspace `clippy.toml` bans raw `add_child` /
  `set_parent_in_place` to enforce it. M2 named-frame state is converted before
  this local projection, so replicated position, orientation and velocity axes
  survive grid crossings together; the private split never crosses peers.
- **M3** ⇐ the existing `#[Command]` + `lunco-command-contracts::Mutation<P>` envelope (already
  built — it *is* the op-log).
- **M5** ⇐ the Yjs/yrs plan in the README (Modelica text).
- **M7** ⇐ today's local components (camera, selection) — unchanged.
- The hard project-specific work (the open items in README → *Known gaps*) lives
  inside M1 (identity), M2 (big_space pose,
  cosim-eligibility), and M6 (sim clock) — each has a home.

The architecture is complete: four axes, seven mechanisms, one tick pipeline, one
convergence argument, one enforcement rule. Every case in §3 and §6 lands in it
without invention.

---

## 9. Selecting a mechanism for a NEW feature (the procedure)

The seven mechanisms are not novel — they're the field's established patterns,
renamed and unified: M1 = "load the static world locally, replicate only dynamic
actors" (Unreal/Source); M2 = snapshot interpolation + autonomous/simulated proxy
(Valve/Unreal); M3 = reliable RPCs / op-log / event sourcing; M4 = redundant
tick-stamped input backlog (Source `usercmd`, Overwatch, GGPO); M5 = CRDT
(Yjs/Figma); M6 = clock sync (NTP-style offset, client runs ahead); M7 =
local/cosmetic. **What's ours is the routing discipline (classify → route →
enforce), not the mechanisms.**

### The daily surface

Domain authors touch a tiny API — never a socket, backend, or serializer:

```rust
app.sync::<Transform>(SyncClass::Continuous);                   // → M2 (role decided at runtime)
// Session ownership uses ClaimControl/ReleaseControlClaim on M3 and the
// existing ownership snapshot for peer readback.
app.declare_channel::<SetPorts>(SyncChannel::ControlStream);    // → M4/M3 (reuses #[Command])
app.declare_channel::<ReleaseControl>(SyncChannel::CommandBus); // → M3 lifecycle release
app.declare_channel::<ClaimControl>(SyncChannel::CommandBus); // → M3 authority claim
app.declare_channel::<ReleaseControlClaim>(SyncChannel::CommandBus); // → M3 authority release
commands.spawn((MyBundle, Provenance::Content { namespace:"usd", source, path }));  // → M1
// keep something local: do nothing — Local is the DEFAULT (undeclared never crosses the layer)
```

### The procedure (run per *piece of state* a feature introduces — terminates at one mechanism)

```
Step 0 — Does any other peer need it to be the same?
   NO  → M7 (Local). DONE.  (camera, selection, cosmetics, debug overlays)
   YES → continue.

Step 0.5 — Is it a pure function of already-synced state?
   (computable from content + M6 clock + already-replicated state)
   YES → M7, RECOMPUTE locally. DONE.  (don't sync what you can derive)
   NO  → continue.

Step 1 — Provenance (where does the ENTITY come from)?
   Loaded identically from shared content   → existence/id via M1
   Deterministic sub-part of a parent        → M1 (Derived)
   Born at runtime, not derivable            → existence via M3 (server spawns+replicates)

Step 2 — Temporal character of the changing part:
   Never changes after creation      → M1 (if content-borne) else M3 (one reliable command)
   Changes every tick / analog       → M2          (go to Step 3)
   Discrete events / toggles / edits → M3
   Concurrent free text / co-edit    → M5
   High-rate player intent           → M4

Step 3 — If M2: receiver role by COMPUTABILITY (not ownership!):
   Receiver can reproduce from LOCAL inputs (own avian-driven motion) → M2-Predicted
   Receiver cannot (server-only forces, someone else's entity)        → M2-Interpolated

Step 4 — Authority sanity check (reject contradictions):
   Server source of truth         → M2/M3 (default, OK)
   Client owns it                 → M4 + server validation
   No single owner / concurrent   → M5
   Local + "must be authoritative"→ STOP, reclassify (debug-panics anyway)

Step 5 — Declare: app.sync::<S>(class) / register_command / stamp Provenance.
   (M6 you don't choose — it's the substrate everything is stamped in.)
```

### Rules of thumb (the smells)
- **Low latency on your own action** → M4 + M2-Predicted. *Not* M3 (M3 is
  reliable-but-slow — for *correct/ordered*, not *instant*).
- **Must be correct & ordered, not instant** (spawn, edit, possess) → M3.
- **Bulk / static / world geometry** → M1. Streaming something every tick that
  never changes = wrong pick.
- **Predicting something the client can't compute** → wrong; M2-Interpolated.
- **Two users edit the same thing:** one field → M3 (server LWW); free text → M5.
- **Added a component and nothing syncs** → you didn't declare it; default is M7.

### The biggest bandwidth saver: don't sync derived state (Step 0.5)

> Never replicate what is a deterministic function of already-synced inputs.
> Recompute it locally.

Day/night lighting & sun angle (pure function of M6 clock + ephemeris), meshes /
materials / LODs / animation pose, interpolation buffers & smoothed camera, cosim
*wiring* (derived from USD — only cosim *outputs* ride M2) → all **M7 recompute**,
not M2. This is also a correctness win: derived state computed from synced inputs
*can't* disagree.

### Worked examples

| New feature / state | Mechanism |
|---|---|
| Robotic-arm joint angles (you control) | M1 entity + **M2-Predicted** (Interpolated for others) |
| Sample collected → inventory count | **M3** (runtime, discrete, server-auth) |
| Chat message | **M3** (or M5 if a shared editable doc) |
| Positional voice | **M4**-style (likely out-of-band stream) |
| Terrain dig by rover | **M3** op-log (deterministic replay) — *not* M2 heightmap streaming |
| New telemetry from a new Modelica model | M1 wiring + **M2 low-rate (Interpolated)** |
| Day/night lighting | **M7 recompute** (Step 0.5) |
| Procedural rocks scattered by seed | **M1** (seed shared once via M6/M3) |
| "Highlight selected" outline | **M7** (per-peer view) |

No feature ever needs a new mechanism — if it seems to, the state was misclassified
(re-run Step 0.5 and Step 3 first).
